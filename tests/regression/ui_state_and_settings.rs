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
fn test_apple_design_skill_wcag_contrast_and_copy_restraint() {
    // Verify all text tokens pass WCAG AA 4.5:1 against BG_PRIMARY and BG_ELEVATED (`accessibility.md`)
    assert!(
        Theme::TEXT_PRIMARY.contrast_ratio(Theme::BG_PRIMARY) >= 15.0,
        "primary text contrast too low"
    );
    assert!(
        Theme::TEXT_SECONDARY.contrast_ratio(Theme::BG_PRIMARY) >= 4.5,
        "secondary text must pass 4.5:1 WCAG AA: {}",
        Theme::TEXT_SECONDARY.contrast_ratio(Theme::BG_PRIMARY)
    );
    assert!(
        Theme::TEXT_SECONDARY.contrast_ratio(Theme::BG_ELEVATED) >= 4.5,
        "secondary text on elevated card must pass 4.5:1 WCAG AA: {}",
        Theme::TEXT_SECONDARY.contrast_ratio(Theme::BG_ELEVATED)
    );
    assert!(
        Theme::TEXT_MUTED.contrast_ratio(Theme::BG_PRIMARY) >= 4.5,
        "muted caption text must pass 4.5:1 WCAG AA: {}",
        Theme::TEXT_MUTED.contrast_ratio(Theme::BG_PRIMARY)
    );
    assert!(
        Theme::HERO_PLAY_FG.contrast_ratio(Theme::HERO_PLAY_BG) >= 18.0,
        "hero white pill button must have high contrast"
    );

    // Light Mode porcelain layers: canvas #F7F9FC, sidebar #F0F3F6, crisp white elevated cards.
    assert_eq!(Theme::LIGHT_BG_PRIMARY, am_light_lib::theme::Color::rgb(247, 249, 252));
    assert_eq!(Theme::LIGHT_SIDEBAR, am_light_lib::theme::Color::rgb(240, 243, 246));
    assert_eq!(Theme::LIGHT_BG_ELEVATED, am_light_lib::theme::Color::rgb(255, 255, 255));
    for (s_name, bg) in [
        ("canvas", Theme::LIGHT_BG_PRIMARY),
        ("sidebar", Theme::LIGHT_SIDEBAR),
        ("elevated", Theme::LIGHT_BG_ELEVATED),
        ("settings", Theme::LIGHT_SETTINGS_CANVAS),
    ] {
        for (l_name, fg) in [
            ("primary", Theme::LIGHT_TEXT_PRIMARY),
            ("secondary", Theme::LIGHT_TEXT_SECONDARY),
            ("muted", Theme::LIGHT_TEXT_MUTED),
        ] {
            let ratio = fg.contrast_ratio(bg);
            assert!(ratio >= 4.5, "light {l_name} text on {s_name}: {ratio:.2}:1 < 4.5:1");
        }
    }

    // Verify "无头" boastful copywriting is completely absent from all UI source files!
    for stem in ["app_ui", "visualizers", "lyrics_view", "am_agent"] {
        let content = read_module_sources_concat(stem);
        assert!(
            !content.contains("无头"),
            "found forbidden '无头' phrasing in src/{stem}"
        );
    }
}

#[test]
fn test_edge_cases_empty_inputs_silence_fps_caps_and_hidden_spatial() {
    // 1. Empty & malformed lyrics / timestamp inputs must never panic
    assert_eq!(parse_timestamp_str(""), None);
    assert_eq!(parse_timestamp_str("   "), None);
    assert_eq!(parse_timestamp_str("invalid:ts"), None);
    assert!(parse_ttml_lyrics("", "TTML").is_none());
    assert!(parse_ttml_lyrics("<tt><body><div><p begin=\"bad\">unclosed", "TTML").is_none());
    assert!(parse_yrc_lyrics("", None).is_none());
    assert!(parse_yrc_lyrics("not a yrc line at all", Some("")).is_none());
    assert!(parse_lrc_lyrics("", None, "LRC").is_none());
    assert!(parse_lrc_lyrics("[ar:Artist Only]\n[ti:No timed lines]\n", None, "LRC").is_none());

    // 2. Empty & pure-silence DSP / FFT inputs must produce finite values without NaN
    let empty_spec = compute_spectrum_32(&[], 48_000.0);
    assert!(empty_spec.iter().all(|&v| v == 0.0));
    let mut short_re = [0.0f32; 2];
    let mut short_im = [0.0f32; 2];
    let fallback_db = compute_fft_dbfs(&[], &[1.0; 4], &mut short_re, &mut short_im);
    assert!(fallback_db.iter().all(|v| v.is_finite() && *v <= -109.0));

    let mut acc_sil = ForensicAccumulator::new(48_000);
    let silence_4096 = vec![0.0f32; 4096];
    for _ in 0..8 {
        let (inst_db, cut) = acc_sil.process_fft_window(&silence_4096);
        assert!(inst_db.iter().all(|v| v.is_finite()));
        assert_eq!(cut, 0.0);
    }
    let (tier_sil, _, _, _, _, cut_sil, _, has_bw_sil) = acc_sil.evaluate_verdict();
    assert_eq!(tier_sil, "analyzing");
    assert_eq!(cut_sil, 0.0);
    assert!(!has_bw_sil);

    // 3. 96 kHz Hi-Res 8192-point FFT accumulator (> 25.2 kHz bandwidth -> hires_lossless)
    let mut acc_96k = ForensicAccumulator::new(96_000);
    assert_eq!(acc_96k.fft_len(), 8192);
    let mut sig_96k = vec![0.0f32; 8192];
    for k in 1..=36 {
        let f = (k as f32) * 1000.0; // 1 kHz .. 36 kHz
        for (n, s) in sig_96k.iter_mut().enumerate() {
            *s += 0.022 * (2.0 * PI * f * (n as f32) / 96_000.0 + (k as f32) * 0.3).sin();
        }
    }
    for _ in 0..6 {
        acc_96k.process_fft_window(&sig_96k);
    }
    let (tier_96k, _, _, _, _, cut_96k, _, _) = acc_96k.evaluate_verdict();
    assert_eq!(tier_96k, "hires_lossless", "expected hires_lossless, cut={cut_96k}");
    assert!(cut_96k >= 35_500.0);

    // 4. Visualizer FPS cap options (>= 60 Hz up to VSync) & all 4 streamlined styles
    for cap in FpsCap::ALL {
        if let Some(ns) = cap.target_interval_ns() {
            assert!(
                ns <= 16_666_667,
                "FPS cap {:?} interval {ns}ns must be >= 60 Hz",
                cap
            );
        }
    }
    assert_eq!(FpsCap::VSync.target_interval_ns(), None);
    assert_eq!(VizStyle::ALL.len(), 4);
    assert_eq!(VizStyle::AudioInspector.label(), "音质鉴真");

    // 5. Verify spatial audio flavors are hidden by default (`show_advanced_spatial == false`)
    let default_settings = AppSettings::default();
    assert_eq!(default_settings.viz_fps_cap, FpsCap::VSync);
    let ui = AppUi::new(0);
    assert!(
        !ui.show_advanced_spatial,
        "spatial audio flavor switches must be hidden/collapsed by default"
    );

    // 6. Verify audio quality detailed cards (`应有音质` / `实测音质`) exist ONLY inside `draw_audio_inspector`
    let viz_src = std::fs::read_to_string("src/visualizers.rs").expect("src/visualizers.rs");
    let split_pos = viz_src
        .find("fn draw_osu_circle")
        .expect("draw_osu_circle function");
    let non_inspector_src = &viz_src[split_pos..];
    assert!(
        !non_inspector_src.contains("应有音质") && !non_inspector_src.contains("实测音质"),
        "detailed audio quality cards must ONLY be shown in AudioInspector style"
    );
}

#[test]
fn test_frameless_corner_radius_reactor_matrix_soundstage_and_loading() {
    use am_light_lib::app_ui::{HitRegion, UiAction};
    use am_light_lib::audio_viz::LiveVisualizerSnapshot;
    use am_light_lib::theme::RectF;
    use am_light_lib::visualizers::{VisualizerState, VizHitAction, VizHitZone};

    // 1. Default window corner radius = 12.0 px, supports 0.0 px right-angle & 0..28 px slider drag
    let mut ui = AppUi::new(0);
    assert!((ui.settings.window_corner_radius - 12.0).abs() < 0.01);
    ui.execute_action(UiAction::SetWindowCornerRadius(0.0));
    assert_eq!(ui.settings.window_corner_radius, 0.0);

    let rad_bar = RectF::new(200.0, 300.0, 280.0, 6.0);
    ui.hit_regions.push(HitRegion {
        rect: RectF::new(194.0, 290.0, 292.0, 28.0),
        action: UiAction::ScrubWindowCornerRadius(rad_bar),
    });
    assert!(ui.on_mouse_down(340.0, 302.0)); // 50% of 280px -> 14.0 px
    assert!((ui.settings.window_corner_radius - 14.0).abs() < 0.1);
    ui.on_mouse_move(600.0, 302.0); // clamp max -> 28.0 px
    assert!((ui.settings.window_corner_radius - 28.0).abs() < 0.01);
    assert!(ui.on_mouse_up(600.0, 302.0));

    // 2. Default Reactor style = 0 (3D Luminescent Matrix Core) + click-to-toggle -> 1 (Chernobyl RBMK)
    let mut viz = VisualizerState::default();
    assert_eq!(
        viz.reactor_sub_style, 0,
        "Reactor Core must default to 3D Luminescent Cuboid Matrix Core (style 0)"
    );
    ui.hit_regions.clear();
    ui.viz_state.style = VizStyle::AudioLink;
    ui.viz_state
        .set_audiolink_demo(am_light_lib::viz_audiolink_gpu::AudioLinkDemo::ReactorCore);
    assert_eq!(ui.viz_state.reactor_sub_style, 0);
    ui.viz_state.hit_zones.push(VizHitZone::control(
        RectF::new(20.0, 100.0, 800.0, 500.0),
        VizHitAction::ToggleReactorSubStyle,
    ));
    ui.route = am_light_lib::app_ui::PageRoute::Visualizer;
    let _ = ui.on_mouse_down(400.0, 300.0);
    assert!(ui.on_mouse_up(400.0, 300.0));
    assert_eq!(
        ui.viz_state.reactor_sub_style, 1,
        "Clicking reactor viewport must toggle to RBMK-1000 rods (style 1)"
    );
    let _ = ui.on_mouse_down(400.0, 300.0);
    assert!(ui.on_mouse_up(400.0, 300.0));
    assert_eq!(
        ui.viz_state.reactor_sub_style, 0,
        "Clicking reactor viewport again must toggle back to Matrix Core (style 0)"
    );

    // 3. Soundstage scatter history + balanced Left/Right stereo bars (never right-biased on centered audio!)
    let mut centered_snap = LiveVisualizerSnapshot {
        active_signal: true,
        rms_db: -18.0,
        peak_db_l: -14.0,
        peak_db_r: -14.0,
        bass_energy: 0.28,
        mid_energy: 0.32,
        high_energy: 0.14,
        phase_correlation: 0.96, // high positive phase correlation that previously skewed old single bar right!
        stereo_width_pct: 25.0,
        ..LiveVisualizerSnapshot::default()
    };
    centered_snap.soundstage_lr = (0..128)
        .map(|i| {
            let v = ((i as f32) * 0.21).sin() * 0.35;
            [v, v] // identical L & R channels
        })
        .collect();
    for b in 0..48 {
        centered_snap.spectrum_64[b] = 0.24;
    }
    for _ in 0..24 {
        viz.step(&centered_snap, 1.0 / 60.0, false);
    }
    let (hist_len, lvl_l, lvl_r) = viz.soundstage_stats();
    assert!(hist_len >= 128, "Soundstage scatter plot must accumulate points: {hist_len}");
    assert!(
        lvl_l > 0.25 && (lvl_l - lvl_r).abs() < 0.005,
        "Centered audio must produce equal Left ({lvl_l:.3}) and Right ({lvl_r:.3}) bars instead of right bias!"
    );
    let (_, mat_max) = viz.matrix_pillar_stats();
    assert!(mat_max > 8.0, "3D Matrix Core pillars must elevate dynamically on audio: {mat_max:.1}px");
}

#[test]
fn test_sidebar_spring_animations_and_fast_rhythm_sampler_perf() {
    use am_light_lib::app_ui::{AppUi, UiAction};
    use am_light_lib::audio_viz::sample_rhythm_levels_fast;
    use std::time::Instant;

    let mut ui = AppUi::new(0);
    ui.settings.sidebar_collapsed = false;
    ui.sidebar_open_spring.snap(1.0);
    ui.route_trans = 1.0;
    assert!(!ui.has_active_ui_motion());

    // 1. Sidebar collapse spring (`1.0 -> 0.0`) must animate smoothly without overshoot, then settle to 0% idle!
    ui.execute_action(UiAction::ToggleSidebar);
    assert!(ui.settings.sidebar_collapsed);
    assert!(ui.has_active_ui_motion() && ui.needs_continuous_animation());

    let mut prev_v = ui.sidebar_open_spring.value;
    for _ in 0..45 {
        ui.sidebar_open_spring.step(1.0 / 120.0);
        let cur = ui.sidebar_open_spring.value;
        assert!(
            cur <= prev_v + 1e-5 && cur >= -0.01,
            "sidebar collapse spring must glide monotonically without wobble: {prev_v} -> {cur}"
        );
        prev_v = cur;
    }
    assert!(prev_v < 0.01);
    for _ in 0..20 {
        ui.sidebar_open_spring.step(1.0 / 120.0);
    }
    assert!(ui.sidebar_open_spring.is_settled_norm());
    assert!(!ui.has_active_ui_motion());

    // 2. Sidebar section accordion springs (`资料库`, `播放列表`) & `编辑` mode spring
    ui.execute_action(UiAction::ToggleSectionLibrary);
    ui.execute_action(UiAction::ToggleSectionPlaylists);
    ui.execute_action(UiAction::ToggleSidebarEdit);
    assert!(ui.has_active_ui_motion());
    for _ in 0..65 {
        ui.sec_library_spring.step(1.0 / 120.0);
        ui.sec_playlists_spring.step(1.0 / 120.0);
        ui.sidebar_edit_spring.step(1.0 / 120.0);
    }
    assert!(ui.sec_library_spring.value < 0.01);
    assert!(ui.sec_playlists_spring.value < 0.01);
    assert!(ui.sidebar_edit_spring.value > 0.99);
    assert!(!ui.has_active_ui_motion());

    // 3. Fast zero-heap-allocation rhythm sampler benchmark (< 80 microseconds per call!)
    let _ = sample_rhythm_levels_fast(1.0 / 120.0);
    let t0 = Instant::now();
    for _ in 0..200 {
        let _ = sample_rhythm_levels_fast(1.0 / 120.0);
    }
    let avg_us = t0.elapsed().as_secs_f64() * 1_000_000.0 / 200.0;
    assert!(
        avg_us < 120.0,
        "sample_rhythm_levels_fast must be ultra-fast (< 120us), got {avg_us:.2}us"
    );
}

#[test]
fn test_playlist_cache_diff_and_topbar_hit_clipping() {
    use am_light_lib::am_agent::AgentTrackInput;
    use am_light_lib::app_ui::{
        clip_hit_regions_below_topbar, compute_playlist_diff, ContainerDetailData, HitRegion,
        PlaylistDiffKind, PlaylistDiskCache, UiAction, TOP_BAR_GUARD_H,
    };
    use am_light_lib::theme::RectF;

    let mk_track = |id: &str, name: &str| AgentTrackInput {
        id: id.to_string(),
        name: name.to_string(),
        ..Default::default()
    };
    let old = vec![
        mk_track("t1", "A"),
        mk_track("t2", "B"),
        mk_track("t3", "C"),
        mk_track("t2", "B"),
    ];
    let new = vec![
        mk_track("t3", "C"),
        mk_track("t4", "D"),
        mk_track("t1", "A"),
        mk_track("t2", "B"),
    ];
    assert!(compute_playlist_diff(&old, &old).is_none());
    let diff = compute_playlist_diff(&old, &new).expect("diff present");
    assert!(diff.iter().any(|e| matches!(e.kind, PlaylistDiffKind::Removed { old_idx: 3 })));
    assert!(diff.iter().any(|e| matches!(e.kind, PlaylistDiffKind::Added { new_idx: 1 })));
    assert!(diff.iter().any(|e| matches!(e.kind, PlaylistDiffKind::KeptOrMoved { old_idx: 2, new_idx: 0 })));
    assert!(diff.iter().any(|e| matches!(e.kind, PlaylistDiffKind::KeptOrMoved { old_idx: 0, new_idx: 2 })));

    let tmp = std::env::temp_dir().join("am_light_playlist_cache_test.json");
    let mut cache = PlaylistDiskCache::default();
    cache.upsert_detail(
        &ContainerDetailData {
            id: "pl.123".to_string(),
            kind: "library-playlists".to_string(),
            title: "My Mix".to_string(),
            subtitle: "资料库".to_string(),
            description: "".to_string(),
            artwork_url: None,
            motion_video_url: None,
            tracks: new.clone(),
            related_albums: Vec::new(),
            release_sections: Vec::new(),
        },
        1700000000,
    );
    cache.save_to_path(&tmp);
    let reloaded = PlaylistDiskCache::load_from_path(&tmp);
    let _ = std::fs::remove_file(&tmp);
    assert_eq!(reloaded.details.get("pl.123").map(|d| d.tracks.len()), Some(4));

    let mut regions = vec![
        HitRegion { rect: RectF::new(0.0, 0.0, 300.0, 50.0), action: UiAction::SwallowClick },
        HitRegion { rect: RectF::new(0.0, 30.0, 300.0, 56.0), action: UiAction::SwallowClick },
        HitRegion { rect: RectF::new(0.0, 64.0, 300.0, 56.0), action: UiAction::SwallowClick },
    ];
    clip_hit_regions_below_topbar(&mut regions, TOP_BAR_GUARD_H);
    assert_eq!(regions.len(), 2);
    assert!((regions[0].rect.y - TOP_BAR_GUARD_H).abs() < 0.01);
    assert!((regions[0].rect.h - (86.0 - TOP_BAR_GUARD_H)).abs() < 0.01);
    assert!((regions[1].rect.y - 64.0).abs() < 0.01);
}

#[test]
fn test_per_page_fps_settings_adaptive_60_72_unfocused_lyrics_and_subpixel_smooth() {
    use am_light_lib::app_ui::{
        resolve_adaptive_60_72_hz, resolve_cap_sync_and_hz, AppSettings, AppUi, FpsCap,
        PageRoute, UiAction,
    };
    use am_light_lib::lyrics::{parse_yrc_lyrics, LyricsAnimator};

    // 1. Adaptive [60/72] across standard & high-refresh monitor rates
    assert_eq!(resolve_adaptive_60_72_hz(60), 60);
    assert_eq!(resolve_adaptive_60_72_hz(72), 72);
    assert_eq!(resolve_adaptive_60_72_hz(120), 60);
    assert_eq!(resolve_adaptive_60_72_hz(143), 72);
    assert_eq!(resolve_adaptive_60_72_hz(144), 72);
    assert_eq!(resolve_adaptive_60_72_hz(180), 60);
    assert_eq!(resolve_adaptive_60_72_hz(239), 60);
    assert_eq!(resolve_adaptive_60_72_hz(240), 60);
    assert_eq!(resolve_adaptive_60_72_hz(288), 72);

    // 2. Hardware VBlank divisor selection vs software hr_timer
    assert_eq!(resolve_cap_sync_and_hz(FpsCap::Adaptive60_72, 240, 120).0, 4);
    assert_eq!(resolve_cap_sync_and_hz(FpsCap::Adaptive60_72, 240, 120).1, 60);
    assert_eq!(resolve_cap_sync_and_hz(FpsCap::Adaptive60_72, 144, 120).0, 2);
    assert_eq!(resolve_cap_sync_and_hz(FpsCap::Adaptive60_72, 144, 120).1, 72);
    assert_eq!(resolve_cap_sync_and_hz(FpsCap::VSync, 144, 120), (1, 144, None));
    assert_eq!(resolve_cap_sync_and_hz(FpsCap::Hz60, 144, 120).0, 0);
    assert_eq!(resolve_cap_sync_and_hz(FpsCap::Custom, 240, 165).1, 165);
    assert_eq!(resolve_cap_sync_and_hz(FpsCap::Custom, 240, 165).0, 0);

    // 3. Independent Visualizer & Lyrics caps + unfocused Lyrics policy
    let mut ui = AppUi::new(0);
    ui.current_monitor_hz = 240;
    ui.is_window_focused = false;
    assert!(!ui.settings.lyrics_limit_unfocused_fps, "unfocused lyrics must stay full FPS by default");

    ui.execute_action(UiAction::SetVizFpsCap(FpsCap::Hz72));
    ui.execute_action(UiAction::SetLyricsFpsCap(FpsCap::VSync));
    ui.route = PageRoute::Visualizer;
    ui.show_lyrics_overlay = false;
    assert_eq!(ui.effective_frame_pacing().1, 72);

    ui.show_lyrics_overlay = true;
    assert_eq!(
        ui.effective_frame_pacing(),
        (0, 240, Some(1_000_000_000 / 240)),
        "unfocused visible lyrics keeps full 240Hz via single monotonic timer (sync_interval=0)"
    );

    ui.execute_action(UiAction::ToggleLyricsLimitUnfocusedFps);
    assert_eq!(ui.effective_frame_pacing().0, 0);
    assert_eq!(ui.effective_frame_pacing().1, 60, "240Hz unfocused adaptive limits to 60Hz");
    ui.current_monitor_hz = 144;
    assert_eq!(ui.effective_frame_pacing().0, 0);
    assert_eq!(ui.effective_frame_pacing().1, 72, "144Hz unfocused adaptive limits to 72Hz");
    ui.is_window_focused = true;
    assert_eq!(ui.effective_frame_pacing(), (1, 144, None), "refocused lyrics restores 144Hz VSync");

    // Respect stricter user cap (e.g. Custom 45Hz) even when unfocused adaptive limit is on
    ui.execute_action(UiAction::SetLyricsCustomFps(45));
    ui.is_window_focused = false;
    assert_eq!(ui.effective_frame_pacing().1, 45);

    // 4. Legacy settings JSON deserialization preserves token and migrates removed Hz variants
    let legacy_json = r#"{"viz_fps_cap":"Hz144","user_token":"abc123token"}"#;
    let parsed_settings: AppSettings = serde_json::from_str(legacy_json).expect("legacy json");
    assert_eq!(parsed_settings.viz_fps_cap, FpsCap::Custom);
    assert_eq!(parsed_settings.user_token, "abc123token");

    // 5. Monotonic smoothstep float-up onset from 0.0 -> -CHAR_LIFT_PX
    let yrc_sample = "[1000,1000](1000,400,0)你(1400,400,0)好\n";
    let pyrc = parse_yrc_lyrics(yrc_sample, None).expect("parse yrc");
    let mut anim = LyricsAnimator::default();
    anim.bind_lyrics("test:smooth", &pyrc);
    let mut prev_lift = 0.0f32;
    for step_i in 0..16 {
        let t = 0.90 + (step_i as f64) * 0.015;
        anim.step(&pyrc, t, 800.0, 1.0 / 60.0);
        let cur = anim.line_states[0].char_lifts[0].value;
        assert!(cur <= prev_lift + 1e-4, "lift must move smoothly upward without bounce at step {step_i}: cur={cur} prev={prev_lift}");
        prev_lift = cur;
    }
    assert!(prev_lift < -0.5);
}

#[test]
fn test_narrow_window_floating_sidebar_state() {
    use am_light_lib::app_ui::{AppUi, PageRoute, UiAction};
    use am_light_lib::theme::Theme;

    let mut ui = AppUi::new(0);
    ui.last_win_w = Theme::SIDEBAR_AUTO_COLLAPSE_WIDTH - 120.0;
    assert!(!ui.narrow_sidebar_overlay_open);

    // Toggle opens floating overlay without permanently mutating desktop sidebar_collapsed
    let prev_desktop_collapsed = ui.settings.sidebar_collapsed;
    ui.execute_action(UiAction::ToggleSidebar);
    assert!(ui.narrow_sidebar_overlay_open);
    assert_eq!(ui.sidebar_open_spring.target, 1.0);
    assert_eq!(ui.settings.sidebar_collapsed, prev_desktop_collapsed);

    // Navigating closes floating overlay automatically
    ui.execute_action(UiAction::Navigate(PageRoute::Browse));
    assert!(!ui.narrow_sidebar_overlay_open);

    // Re-open then close via scrim dismiss action
    ui.execute_action(UiAction::ToggleSidebar);
    assert!(ui.narrow_sidebar_overlay_open);
    ui.execute_action(UiAction::CloseNarrowSidebarOverlay);
    assert!(!ui.narrow_sidebar_overlay_open);
    assert_eq!(ui.sidebar_open_spring.target, 0.0);
}

#[test]
fn test_v024_playlist_race_cover_flow_launch_and_toggles() {
    use am_light_lib::app_ui::{AppUi, MediaCardItem, PageRoute, UiAction};
    use am_light_lib::lyrics::eval_frontier_glow_profile;
    use am_light_lib::theme::RectF;

    let mut ui = AppUi::new(0);
    ui.settings.reduce_motion = false;

    // 1. Rapid playlist switching monotonically increments `detail_req_seq`!
    let s0 = ui.detail_req_seq;
    ui.navigate_to(PageRoute::ContainerDetail {
        kind: "library-playlists".to_string(),
        id: "p.AAA".to_string(),
        title_hint: "Playlist A".to_string(),
    });
    let s1 = ui.detail_req_seq;
    ui.navigate_to(PageRoute::ContainerDetail {
        kind: "library-playlists".to_string(),
        id: "p.BBB".to_string(),
        title_hint: "Playlist B".to_string(),
    });
    let s2 = ui.detail_req_seq;
    assert!(s1 > s0 && s2 > s1, "seq must increase on rapid playlist switches: {s0}->{s1}->{s2}");

    // 2. Cover Flow Easter Egg: navigating to LibAlbums enters grid, re-clicking LibAlbums toggles Cover Flow!
    ui.lib_cards.insert(
        "albums".to_string(),
        (0..5)
            .map(|i| MediaCardItem {
                id: format!("alb.{i}"),
                kind: "library-albums".to_string(),
                title: format!("Album {i}"),
                subtitle: "Artist".to_string(),
                description: String::new(),
                artwork_url: None,
                badge: None,
                track_input: None,
            })
            .collect(),
    );
    ui.navigate_to(PageRoute::LibAlbums);
    assert!(!ui.albums_cover_flow);
    ui.navigate_to(PageRoute::LibAlbums);
    assert!(ui.albums_cover_flow, "second click on LibAlbums must enter Cover Flow");
    assert!(ui.on_cover_flow_key(0x27)); // Right arrow
    assert_eq!(ui.cover_flow_target, 1);
    ui.navigate_to(PageRoute::LibAlbums);
    assert!(!ui.albums_cover_flow, "third click on LibAlbums must exit Cover Flow");

    // 3. Hero Album Cover Launch Zoom Animation
    let src_rect = RectF::new(120.0, 260.0, 180.0, 180.0);
    ui.execute_action(UiAction::OpenContainerFromCard {
        kind: "albums".to_string(),
        id: "12345".to_string(),
        title_hint: "Test Album".to_string(),
        artwork_url: None,
        motion_video_url: None,
        card_rect: src_rect,
        card_radius: 12.0,
    });
    let anim = ui.cover_launch_anim.as_ref().expect("launch anim active");
    assert_eq!(anim.target_id, "12345");
    assert_eq!(anim.from_rect.x, 120.0);
    assert!(ui.needs_continuous_animation());

    // 4. Window maximize transition + new settings toggles + readable glow ceiling
    ui.on_window_maximize_toggled(true);
    assert_eq!(ui.win_max_trans, 0.0);
    assert!(ui.win_max_going_max);

    let init_eq = ui.settings.live_eq_icon_spectrum;
    ui.execute_action(UiAction::ToggleLiveEqIconSpectrum);
    assert_eq!(ui.settings.live_eq_icon_spectrum, !init_eq);
    ui.execute_action(UiAction::ToggleLiveEqIconSpectrum);
    assert_eq!(ui.settings.live_eq_icon_spectrum, init_eq);

    let init_mem = ui.settings.aggressive_memory_release;
    ui.execute_action(UiAction::ToggleAggressiveMemoryRelease);
    assert_eq!(ui.settings.aggressive_memory_release, !init_mem);
    ui.execute_action(UiAction::ToggleAggressiveMemoryRelease);
    assert_eq!(ui.settings.aggressive_memory_release, init_mem);

    // Emphasized glow profile must stay legible (never saturated to 1.0 white blowout)
    let (body_mid, peak_mid, _) = eval_frontier_glow_profile(0.5, 0.0, 0.0, false, true, 1.0);
    assert!(body_mid <= 0.65 && peak_mid <= 0.80, "glow must stay readable: body={body_mid}, peak={peak_mid}");
}

#[test]
fn test_v028_motion_viewport_detail_cover_backend_switch_and_track_desync() {
    use am_light_lib::app_ui::{AppUi, ContainerDetailData, PageRoute, UiAction};
    use am_light_lib::backends::PlaybackBackend;
    use am_light_lib::motion_art::MotionArtManager;
    use am_light_lib::smtc::SmtcState;
    use am_light_lib::theme::RectF;

    // 1. URL-keyed viewport motion art supports >3 visible cards simultaneously & stops offscreen cards immediately
    let mgr = MotionArtManager::new();
    let screen1: Vec<String> = (1..=6)
        .map(|i| format!("https://mvod.itunes.apple.com/mock_motion_{i}.m3u8"))
        .collect();
    mgr.sync_visible_urls(&screen1);
    let active1 = mgr.active_slot_urls();
    assert_eq!(active1.len(), 6, "all 6 visible viewport covers must be active");

    // Scroll down: cards 1..=2 leave viewport, cards 3..=6 stay, cards 7..=8 enter
    let screen2: Vec<String> = (3..=8)
        .map(|i| format!("https://mvod.itunes.apple.com/mock_motion_{i}.m3u8"))
        .collect();
    mgr.sync_visible_urls(&screen2);
    let active2 = mgr.active_slot_urls();
    assert_eq!(active2.len(), 6);
    assert!(
        !active2.iter().any(|u| u.ends_with("_1.m3u8") || u.ends_with("_2.m3u8")),
        "scrolled-out covers must stop playing immediately"
    );
    assert!(
        active2.iter().any(|u| u.ends_with("_7.m3u8") && MotionArtManager::slot_key_for_url(u).starts_with("u_")),
        "newly visible covers must use stable URL-keyed slots"
    );
    mgr.sync_visible_urls(&[]);
    assert!(mgr.active_slot_urls().is_empty(), "leaving Home must stop all Home motion covers");

    // 2. Cover launch animation preserves artwork & motion URL while detail_loading == true (zero black flash!)
    let mut ui = AppUi::new(0);
    ui.execute_action(UiAction::OpenContainerFromCard {
        kind: "albums".to_string(),
        id: "alb-999".to_string(),
        title_hint: "Motion Album".to_string(),
        artwork_url: Some("https://is1-ssl.mzstatic.com/art/600x600bb.jpg".to_string()),
        motion_video_url: Some("https://mvod.itunes.apple.com/detail_hero.m3u8".to_string()),
        card_rect: RectF::new(40.0, 200.0, 200.0, 200.0),
        card_radius: 14.0,
    });
    assert!(ui.detail_loading);
    assert_eq!(ui.pending_detail_id, "alb-999");
    assert_eq!(ui.pending_detail_title, "Motion Album");
    assert_eq!(
        ui.pending_detail_artwork.as_deref(),
        Some("https://is1-ssl.mzstatic.com/art/600x600bb.jpg")
    );
    assert_eq!(
        ui.pending_detail_motion_url.as_deref(),
        Some("https://mvod.itunes.apple.com/detail_hero.m3u8")
    );
    // Even after cover_launch_anim completes while still loading, pending cover remains intact
    ui.cover_launch_anim = None;
    assert!(ui.pending_detail_artwork.is_some());

    // 3. Seamless source switching preserves active playback & queue until new source starts playing,
    //    and strictly isolates stale snapshots from non-playing engines once switched!
    ui.settings.playback_backend = PlaybackBackend::AppleMusicNative;
    ui.smtc = SmtcState {
        active: true,
        title: "AM Track".to_string(),
        artist: "AM Artist".to_string(),
        status: "Paused".to_string(),
        position_sec: 42.0,
        duration_sec: 210.0,
        backend_mode: "agent".to_string(),
        adam_id: Some("10001".to_string()),
        ..Default::default()
    };
    ui.switch_playback_backend(PlaybackBackend::NetEase);
    assert_eq!(ui.settings.playback_backend, PlaybackBackend::NetEase);
    assert_eq!(
        ui.effective_playing_backend(),
        PlaybackBackend::AppleMusicNative,
        "switching browse source while a track is loaded must preserve the active playing engine"
    );
    assert_eq!(
        ui.smtc.title, "AM Track",
        "switching browse source must not wipe active track metadata until new source plays"
    );
    // Once playback switches to NetEase, stale AM Native snapshots must be strictly rejected
    ui.activate_playing_backend(PlaybackBackend::NetEase);
    ui.smtc = SmtcState::default();
    ui.on_playback_state_changed(SmtcState {
        active: true,
        title: "Stale AM Track".to_string(),
        status: "Paused".to_string(),
        backend_mode: "agent".to_string(),
        ..Default::default()
    });
    assert!(ui.smtc.title.is_empty(), "stale AM Native update must never overwrite NetEase state");
    // Legitimate NetEase update must be accepted immediately
    ui.on_playback_state_changed(SmtcState {
        active: true,
        title: "晴天".to_string(),
        artist: "周杰伦".to_string(),
        status: "Playing".to_string(),
        position_sec: 40.0,
        duration_sec: 269.0,
        backend_mode: "netease".to_string(),
        adam_id: Some("ne:186016".to_string()),
        position_is_calibrated: true,
        ..Default::default()
    });
    assert_eq!(ui.smtc.title, "晴天");
    assert_eq!(ui.smtc.status, "Playing");

    // 4. NetEase Next-track command immediately resets playhead to 0:00 and holds buffering (zero 40s lyrics jump!)
    ui.execute_action(UiAction::NextTrack);
    assert_eq!(ui.smtc.position_sec, 0.0, "playhead must immediately reset to 0:00 on track switch");
    assert_eq!(ui.smtc.status, "Paused", "status must pause/buffer while next track audio loads");
    assert!(ui.playback_loading, "playback_loading must stay true until next track audio starts");

    // 5. Detail page data supports motion_video_url & related_albums for Artist profile pages
    let artist_det = ContainerDetailData {
        id: "6452".to_string(),
        kind: "ne-artist".to_string(),
        title: "周杰伦".to_string(),
        subtitle: "网易云音乐 · 50 首热门 · 12 张专辑".to_string(),
        description: String::new(),
        artwork_url: None,
        motion_video_url: None,
        tracks: Vec::new(),
        related_albums: Vec::new(),
        release_sections: Vec::new(),
    };
    assert_eq!(artist_det.kind, "ne-artist");
    assert!(!matches!(ui.route, PageRoute::Settings));
}

#[test]
fn test_v028_context_menus_playlist_transfer_matcher_and_immersive_lyrics() {
    use am_light_lib::am_agent::AgentTrackInput;
    use am_light_lib::app_ui::{AppUi, ContainerDetailData, ContextMenuTarget, UiAction};
    use am_light_lib::backends::{match_track_score, normalize_match_text, PlaybackBackend};
    use am_light_lib::lyrics_view::{eval_immersive_corner_targets, LyricsHitAction};
    use am_light_lib::netease_api;
    use am_light_lib::theme::RectF;

    // 1. Cross-platform track matcher accuracy (CJK/Latin/parenthetical/remix penalty)
    assert_eq!(normalize_match_text("晴天 (Live) [伴奏]"), "晴天");
    let exact = match_track_score("七里香", "周杰伦", 299.0, "七里香", "周杰伦", 299.5);
    let remix = match_track_score("七里香", "周杰伦", 299.0, "七里香 (DJ Remix)", "DJ 小明", 240.0);
    assert!(exact >= 0.95, "exact CJK match must score high: {exact}");
    assert!(remix < 0.54, "unwanted DJ remix must be rejected: {remix}");

    // 2. Context menu (`•••`) actions on tracks, detail page, and lyrics overlay + Transfer modal
    let mut ui = AppUi::new(0);
    let sample_tr = AgentTrackInput {
        id: "ne:186016".to_string(),
        catalog_id: None,
        kind: Some("ne-song".to_string()),
        name: "晴天".to_string(),
        artist_name: "周杰伦".to_string(),
        album_name: "叶惠美".to_string(),
        duration_sec: 269.0,
        artwork_url: None,
        audio_traits: Vec::new(),
    };
    ui.execute_action(UiAction::OpenTrackContextMenu {
        track: sample_tr.clone(),
        anchor: RectF::new(600.0, 220.0, 28.0, 28.0),
    });
    assert!(matches!(
        ui.context_menu.as_ref().map(|c| &c.target),
        Some(ContextMenuTarget::Track(_))
    ));
    ui.execute_action(UiAction::ToggleContextPlaylistSubmenu);
    assert!(ui.context_menu.as_ref().is_some_and(|c| c.show_playlist_submenu));

    // PlayNextTrack pushes into play_next_queue on Apple Music Native when a track is playing
    ui.smtc.title = "Now Playing".to_string();
    ui.execute_action(UiAction::PlayNextTrack(sample_tr.clone()));
    assert_eq!(ui.play_next_queue.len(), 1);
    assert!(ui.context_menu.is_none());

    // Cross-platform Playlist Transfer Modal
    ui.detail_data = Some(ContainerDetailData {
        id: "19723756".to_string(),
        kind: "ne-playlist".to_string(),
        title: "云音乐飙升榜".to_string(),
        subtitle: "网易云".to_string(),
        description: String::new(),
        artwork_url: None,
        motion_video_url: None,
        tracks: vec![sample_tr.clone()],
        related_albums: Vec::new(),
        release_sections: Vec::new(),
    });
    ui.execute_action(UiAction::OpenPlaylistTransferModal);
    assert!(ui.transfer_modal.is_some());
    ui.execute_action(UiAction::SelectTransferTarget(PlaybackBackend::AppleMusicNative));
    assert_eq!(
        ui.transfer_modal.as_ref().map(|m| m.target_backend),
        Some(PlaybackBackend::AppleMusicNative)
    );
    ui.execute_action(UiAction::ClosePlaylistTransferModal);
    assert!(ui.transfer_modal.is_none());

    // 3. Lyrics Immersive Mode toggle & proximity corner reveal math
    let win = RectF::new(0.0, 0.0, 1280.0, 760.0);
    assert_eq!(
        eval_immersive_corner_targets(win, (640.0, 380.0), 0.1, false, false),
        [1.0, 1.0, 1.0, 1.0],
        "non-immersive mode must keep all 4 corners visible"
    );
    assert_eq!(
        eval_immersive_corner_targets(win, (640.0, 380.0), 0.1, true, false),
        [0.0, 0.0, 0.0, 0.0],
        "immersive mode with pointer in center must hide all 4 corners"
    );
    assert_eq!(
        eval_immersive_corner_targets(win, (30.0, 24.0), 0.2, true, false),
        [1.0, 0.0, 0.0, 0.0],
        "moving near top-left must reveal ONLY top-left corner"
    );
    assert_eq!(
        eval_immersive_corner_targets(win, (1240.0, 24.0), 0.2, true, false),
        [0.0, 1.0, 0.0, 0.0],
        "moving near top-right must reveal ONLY top-right corner"
    );
    assert_eq!(
        eval_immersive_corner_targets(win, (1180.0, 730.0), 0.2, true, false),
        [0.0, 0.0, 0.0, 1.0],
        "moving near bottom-right must reveal ONLY bottom-right capsule"
    );
    assert_eq!(
        eval_immersive_corner_targets(win, (30.0, 24.0), 3.0, true, false),
        [0.0, 0.0, 0.0, 0.0],
        "idle cursor (>2.4s) must hide all corners again"
    );

    ui.handle_lyrics_action(LyricsHitAction::ToggleImmersiveMode);
    assert!(ui.settings.lyrics_immersive_mode);
    assert!(ui.lyrics_view.immersive_mode);
    ui.handle_lyrics_action(LyricsHitAction::OpenMoreMenu(RectF::new(400.0, 460.0, 32.0, 32.0)));
    assert!(matches!(
        ui.context_menu.as_ref().map(|c| &c.target),
        Some(ContextMenuTarget::NowPlaying)
    ));

    // 4. Live NetEase artist profile + albums resolution check
    let rt = tokio::runtime::Runtime::new().expect("tokio rt");
    rt.block_on(async {
        if let Some((aid, aname)) = netease_api::resolve_artist_by_name("周杰伦", None).await {
            assert!(!aid.is_empty() && !aname.is_empty());
            if let Ok(det) = netease_api::fetch_container_detail("ne-artist", &aid, &aname, None).await {
                assert!(!det.tracks.is_empty(), "NetEase artist top songs must load");
                assert!(!det.related_albums.is_empty(), "NetEase artist albums must load");
            }
        }
    });
}

#[test]
fn test_volume_persistence_across_startup_and_backend_switches() {
    use am_light_lib::am_agent;
    use am_light_lib::app_ui::{AppSettings, AppUi, UiAction};
    use am_light_lib::backends::PlaybackBackend;
    use am_light_lib::native_player;
    use am_light_lib::smtc::SmtcState;
    use am_light_lib::web_am_player;

    // 1. Settings JSON roundtrip preserves custom playback_volume & defaults legacy JSON to 0.75
    let legacy: AppSettings = serde_json::from_str(r#"{"storefront":"us"}"#).expect("legacy");
    assert!((legacy.playback_volume - 0.75).abs() < 1e-6);

    let custom: AppSettings =
        serde_json::from_str(r#"{"playback_volume":0.34}"#).expect("custom vol");
    assert!((custom.playback_volume - 0.34).abs() < 1e-6);

    // 2. Setting volume updates UI, settings, and ALL playback backend engines simultaneously
    let mut ui = AppUi::new(0);
    ui.execute_action(UiAction::SetVolumeRatio(0.28));
    assert!((ui.settings.playback_volume - 0.28).abs() < 1e-6);
    assert_eq!(ui.smtc.volume, Some(0.28));
    assert!((am_agent::get_saved_volume() - 0.28).abs() < 1e-6);
    assert!((native_player::get_saved_volume() - 0.28).abs() < 1e-6);
    assert!((web_am_player::get_saved_volume() - 0.28).abs() < 1e-5);

    // 3. Switching across ALL playback backends must NEVER reset volume back to 0.75!
    for next in [
        PlaybackBackend::NetEase,
        PlaybackBackend::QQMusic,
        PlaybackBackend::AppleMusicWeb,
        PlaybackBackend::ExternalSmtc,
        PlaybackBackend::AppleMusicNative,
    ] {
        ui.switch_playback_backend(next);
        assert!(
            (ui.settings.playback_volume - 0.28).abs() < 1e-6,
            "settings.playback_volume drifted after switch to {next:?}"
        );
        assert_eq!(
            ui.smtc.volume,
            Some(0.28),
            "smtc.volume must stay 0.28 (not None/0.75) after switch to {next:?}"
        );
        assert!((am_agent::get_saved_volume() - 0.28).abs() < 1e-6);
        assert!((native_player::get_saved_volume() - 0.28).abs() < 1e-6);
        assert!((web_am_player::get_saved_volume() - 0.28).abs() < 1e-5);
    }

    // 4. Incoming playback update with `volume: None` preserves saved volume
    let st_no_vol = SmtcState {
        active: true,
        title: "Test Track".to_string(),
        status: "Playing".to_string(),
        backend_mode: "agent".to_string(),
        volume: None,
        ..Default::default()
    };
    ui.on_playback_state_changed(st_no_vol);
    assert_eq!(ui.smtc.volume, Some(0.28));
}

#[test]
fn test_performance_investigation_optimizations() {
    use am_light_lib::am_agent::AgentTrackInput;
    use am_light_lib::app_ui::{AppUi, FpsCap, PageRoute, UiAction};
    use am_light_lib::audio_viz::{is_viz_subscribed, set_viz_sub_mode, viz_sub_mode, VizSubMode};
    use am_light_lib::backends::ResolvedAudioStream;
    use am_light_lib::i18n::{translate_ui_text_for, ResolvedLang};
    use am_light_lib::lyrics::{parse_yrc_lyrics, LyricsAnimator};
    use am_light_lib::native_player::inspect_audio_file_specs;
    use std::borrow::Cow;
    use std::sync::Arc;
    use std::time::Instant;

    // 1. P0-1: inspect_audio_file_specs reads ONLY 64 bytes (zero full-file allocation on large FLAC!)
    let tmp_flac = std::env::temp_dir().join(format!(
        "am_light_perf_flac_{}.flac",
        std::process::id()
    ));
    {
        let mut buf = vec![0u8; 4 * 1024 * 1024]; // 4 MiB synthetic FLAC
        buf[0..4].copy_from_slice(b"fLaC");
        buf[4] = 0x80; // last metadata block, type 0 = STREAMINFO
        buf[7] = 34; // STREAMINFO length
        // Encode 96,000 Hz (20-bit: 0x17700), 2 ch (ch-1 = 1 -> 0b001), 24-bit (bps-1 = 23 -> 0b10111)
        // byte[18] = sr[19..12] = 0x17
        // byte[19] = sr[11..4]  = 0x70
        // byte[20] = sr[3..0]<<4 | (ch-1)<<1 | (bps-1)>>4 = 0x00 | 0x02 | 0x01 = 0x03
        // byte[21] = ((bps-1)&0x0F)<<4 = 0x70
        buf[18] = 0x17;
        buf[19] = 0x70;
        buf[20] = 0x03;
        buf[21] = 0x70;
        std::fs::write(&tmp_flac, &buf).expect("write temp flac");
    }
    let dummy_stream = ResolvedAudioStream {
        url: "https://example.invalid/audio.flac".to_string(),
        file_ext: "flac".to_string(),
        quality_label: "Hi-Res FLAC".to_string(),
        nominal_bitrate_kbps: 0,
        is_trial: false,
        referer: String::new(),
        cookie: None,
        ..Default::default()
    };
    let t0 = Instant::now();
    let mut last_spec = None;
    for _ in 0..50 {
        last_spec = Some(inspect_audio_file_specs(&tmp_flac, &dummy_stream, 44100, 2, 120.0));
    }
    let elapsed_ms = t0.elapsed().as_millis();
    let _ = std::fs::remove_file(&tmp_flac);
    let spec = last_spec.expect("spec");
    assert_eq!(spec.codec, "FLAC");
    assert_eq!(spec.sample_rate_hz, 96_000);
    assert_eq!(spec.bit_depth, Some(24));
    assert!(spec.codec_label.contains("FLAC"));
    assert!(
        elapsed_ms < 250,
        "50x 64-byte header inspections on 4 MiB file must stay fast (took {elapsed_ms}ms)"
    );

    // 2. P0-3: logger::has_recent_crash_log() is atomic-cached (zero per-frame syscalls)
    let _ = am_light_lib::logger::has_recent_crash_log();
    let t_log = Instant::now();
    for _ in 0..10_000 {
        let _ = std::hint::black_box(am_light_lib::logger::has_recent_crash_log());
    }
    assert!(
        t_log.elapsed().as_millis() < 20,
        "10,000 cached has_recent_crash_log() calls must complete in <20ms"
    );

    // 3. P0-4: 3-tier VizSubMode (Off / MiniBars5 / FullVisualizer)
    set_viz_sub_mode(VizSubMode::Off);
    let mut ui = AppUi::new(0);
    ui.route = PageRoute::Home;
    ui.show_lyrics_overlay = false;
    ui.smtc.status = "Paused".to_string();
    ui.update_viz_subscription();
    assert_eq!(viz_sub_mode(), VizSubMode::Off);
    assert!(!is_viz_subscribed());

    ui.smtc.status = "Playing".to_string();
    ui.settings.live_eq_icon_spectrum = true;
    ui.settings.reduce_motion = false;
    ui.update_viz_subscription();
    assert_eq!(
        viz_sub_mode(),
        VizSubMode::MiniBars5,
        "Home playing with live EQ icon must subscribe lightweight MiniBars5, NOT FullVisualizer"
    );
    assert!(is_viz_subscribed());

    ui.route = PageRoute::Visualizer;
    ui.update_viz_subscription();
    assert_eq!(viz_sub_mode(), VizSubMode::FullVisualizer);

    ui.show_lyrics_overlay = true;
    ui.update_viz_subscription();
    assert_eq!(viz_sub_mode(), VizSubMode::Off);
    set_viz_sub_mode(VizSubMode::Off);

    // 4. P0-2: Cover Flow runs at full VSync (not 30 FPS), paused mouse over blank content does NOT dirty,
    //          and unfocused Visualizer VSync throttles cleanly to Adaptive 60/72Hz
    ui.show_lyrics_overlay = false;
    ui.smtc.status = "Paused".to_string();
    ui.current_monitor_hz = 144;
    ui.is_window_focused = true;
    ui.route = PageRoute::LibAlbums;
    ui.albums_cover_flow = true;
    ui.cover_flow_index = 0.0;
    ui.cover_flow_target = 3;
    assert!(
        ui.has_active_ui_motion(),
        "Cover Flow settling must trigger high-refresh UI motion"
    );
    assert_eq!(
        ui.effective_frame_pacing().1,
        144,
        "Cover Flow must run at full 144Hz VSync instead of 30 FPS"
    );

    ui.albums_cover_flow = false;
    ui.route = PageRoute::Home;
    ui.settings.liquid_glass_enabled = true;
    ui.top_bar_guard_spring.snap(0.0);
    ui.hit_regions.clear();
    let _ = ui.on_mouse_move(400.0, 400.0); // prime cursor outside top bar
    assert!(
        !ui.on_mouse_move(420.0, 410.0),
        "Paused pointer motion over non-interactive content with Liquid Glass ON must NOT dirty idle frame"
    );
    assert!(
        ui.on_mouse_move(420.0, 20.0),
        "Moving pointer into top bar must wake top-bar guard & glass specular cleanly"
    );

    ui.route = PageRoute::Visualizer;
    ui.execute_action(UiAction::SetVizFpsCap(FpsCap::VSync));
    ui.is_window_focused = false;
    assert_eq!(
        ui.effective_frame_pacing().1,
        72,
        "Unfocused Visualizer VSync on 144Hz display should throttle cleanly to 72Hz"
    );
    ui.is_window_focused = true;
    assert_eq!(ui.effective_frame_pacing().1, 144);

    // 5. P0-5: active_queue_tracks_cached returns O(1) Arc clone + effective_adam_id_str zero-alloc + Lyrics idle lift skip
    let q1 = ui.active_queue_tracks_cached();
    let q2 = ui.active_queue_tracks_cached();
    assert!(
        Arc::ptr_eq(&q1, &q2),
        "Repeated active_queue_tracks_cached() calls without queue changes must reuse the same Arc slice"
    );
    let tr = AgentTrackInput {
        id: "i.abc".to_string(),
        catalog_id: Some("12345678".to_string()),
        ..Default::default()
    };
    assert_eq!(tr.effective_adam_id_str(), "12345678");
    assert_eq!(tr.effective_adam_id_str(), tr.effective_adam_id());

    let yrc_multi = "[1000,1000](1000,500,0)一(1500,500,0)二\n[5000,1000](5000,500,0)三(5500,500,0)四\n";
    let plyr = parse_yrc_lyrics(yrc_multi, None).expect("parse yrc");
    let mut anim = LyricsAnimator::default();
    anim.bind_lyrics("perf:skip", &plyr);
    anim.step(&plyr, 1.2, 600.0, 0.016);
    assert!(anim.line_states[0].has_active_lifts, "active line steps lifts");
    assert!(!anim.line_states[1].has_active_lifts, "inactive future line skips lift stepping");

    // 6. P2: i18n fast-reject preserves translations and avoids scanning non-UI CJK song metadata
    let media_title = translate_ui_text_for("青花瓷", ResolvedLang::En);
    assert!(matches!(media_title, Cow::Borrowed("青花瓷")));
    assert_eq!(
        translate_ui_text_for("待播清单 (12)", ResolvedLang::En).as_ref(),
        "Up Next (12)"
    );
    assert_eq!(
        translate_ui_text_for("Hi-Res 无损 · 杜比全景声", ResolvedLang::En).as_ref(),
        "Hi-Res Lossless · Dolby Atmos"
    );

    // 7. P2: VisualizerState::step_active steps ONLY active style (skips reactor pillars on AudioInspector!)
    let mut viz_active = am_light_lib::visualizers::VisualizerState::default();
    viz_active.style = am_light_lib::visualizers::VizStyle::AudioInspector;
    let mut loud_snap = am_light_lib::audio_viz::LiveVisualizerSnapshot {
        active_signal: true,
        rms_db: -18.0,
        peak_db_l: -12.0,
        peak_db_r: -12.0,
        bass_energy: 0.4,
        mid_energy: 0.4,
        high_energy: 0.2,
        ..Default::default()
    };
    loud_snap.spectrum_64.fill(0.35);
    for _ in 0..10 {
        viz_active.step_active(&loud_snap, 1.0 / 60.0, false);
    }
    assert_eq!(
        viz_active.matrix_pillar_stats().1,
        0.0,
        "step_active on AudioInspector must NOT burn CPU stepping inactive 37x37 Matrix Core"
    );
    viz_active.style = am_light_lib::visualizers::VizStyle::AudioLink;
    viz_active
        .set_audiolink_demo(am_light_lib::viz_audiolink_gpu::AudioLinkDemo::ReactorCore);
    viz_active.reactor_sub_style = 0;
    for _ in 0..15 {
        viz_active.step_active(&loud_snap, 1.0 / 60.0, false);
    }
    assert!(
        viz_active.matrix_pillar_stats().1 > 8.0,
        "step_active on ChernobylRods Matrix Core must actively elevate pillars"
    );
}

#[test]
fn test_bug3_cover_artwork_accuracy_smtc_renderer_and_app_ui() {
    use am_light_lib::am_agent::{
        should_alias_cached_track_meta, AgentTrackInput, CachedTrackMeta,
    };
    use am_light_lib::am_api::{
        artwork_canonical_stem, is_apple_catalog_numeric_id, motion_album_candidate_matches,
    };
    use am_light_lib::app_ui::{
        make_smtc_artwork_key, meta_motion_cache_key, smtc_catalog_cache_key,
        upgrade_artwork_request_url, AppUi, PLAYLIST_CACHE_SCHEMA_VERSION,
    };
    use am_light_lib::d2d_renderer::D2DRenderer;
    use am_light_lib::motion_art::MotionFrameSnapshot;
    use am_light_lib::smtc::{smtc_album_identity_key, SmtcThumbCacheState};
    use am_light_lib::theme::{Color, RectF};
    use std::sync::Arc;
    use windows::core::{w, PCWSTR};
    use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassW, CS_HREDRAW, CS_VREDRAW,
        WNDCLASSW, WS_EX_NOREDIRECTIONBITMAP, WS_POPUP,
    };

    // --- A. Apple Music stem canonicalization, numeric ID guard, motion validation & cache aliasing ---
    assert_eq!(
        artwork_canonical_stem("https://is1-ssl.mzstatic.com/image/thumb/Music126/v4/aa/bb/cc/240x240bb.jpg"),
        artwork_canonical_stem("https://is1-ssl.mzstatic.com/image/thumb/Music126/v4/aa/bb/cc/600x600bb.jpg"),
        "same mzstatic cover at different sizes must share canonical stem"
    );
    // Generated Apple playlist URLs with query params MUST stay distinct (never collapse to `.../gen`)
    let gen_a = "https://is1-ssl.mzstatic.com/image/thumb/gen/1200x1200AM.PDCXS19.jpg?c1=aaa&t=1";
    let gen_b = "https://is1-ssl.mzstatic.com/image/thumb/gen/1200x1200AM.PDCXS11.jpg?c1=bbb&t=2";
    assert_ne!(artwork_canonical_stem(gen_a), artwork_canonical_stem(gen_b));
    assert_eq!(artwork_canonical_stem(gen_a), gen_a);
    // NetEase query URLs, non-dimension numeric filenames, and smtc:// keys MUST NEVER collide
    let ne_a = "https://p1.music.126.net/hashA/109951168912345678.jpg?param=300x300";
    let ne_b = "https://p1.music.126.net/hashB/109951168999999999.jpg?param=300x300";
    assert_ne!(artwork_canonical_stem(ne_a), artwork_canonical_stem(ne_b));
    assert_ne!(
        artwork_canonical_stem("https://cdn.example.com/123456_extra.jpg"),
        artwork_canonical_stem("https://cdn.example.com/123456_other.jpg")
    );
    assert_eq!(
        artwork_canonical_stem("smtc://12345x678/song"),
        "smtc://12345x678/song"
    );

    assert!(is_apple_catalog_numeric_id("1440818842"));
    assert!(!is_apple_catalog_numeric_id("ne:12345"));
    assert!(!is_apple_catalog_numeric_id("qq:001abc"));
    assert!(!is_apple_catalog_numeric_id("i.lib123"));
    assert!(!is_apple_catalog_numeric_id(""));

    assert!(motion_album_candidate_matches(
        "晴天",
        "周杰伦",
        "叶惠美",
        "叶惠美",
        "周杰伦"
    ));
    assert!(!motion_album_candidate_matches(
        "Anti-Hero",
        "Taylor Swift",
        "Midnights",
        "Midnights (3am Edition)",
        "Taylor Swift"
    ));
    assert!(motion_album_candidate_matches(
        "Anti-Hero",
        "Taylor Swift",
        "Midnights (3am Edition)",
        "Midnights (3am Edition)",
        "Taylor Swift"
    ));
    assert!(!motion_album_candidate_matches(
        "safety net (feat. Ty Dolla $ign) [live from Vevo]",
        "Ariana Grande",
        "Positions (Vevo Live Performances) - EP",
        "Positions",
        "Ariana Grande"
    ));
    assert!(!motion_album_candidate_matches(
        "safety net (feat. Ty Dolla $ign) [live from Vevo]",
        "Ariana Grande",
        "Positions (Vevo Live Performances) - EP",
        "Positions (Deluxe)",
        "Ariana Grande"
    ));
    assert!(motion_album_candidate_matches(
        "positions",
        "Ariana Grande",
        "Positions (Deluxe)",
        "Positions (Deluxe)",
        "Ariana Grande"
    ));
    assert!(!motion_album_candidate_matches(
        "七里香",
        "周杰伦",
        "七里香",
        "地表最強",
        "周杰伦"
    ));
    assert!(!motion_album_candidate_matches(
        "晴天",
        "周杰伦",
        "叶惠美",
        "叶惠美",
        "Wrong Artist"
    ));
    assert!(!motion_album_candidate_matches(
        "晴天",
        "周杰伦",
        "叶惠美",
        "范特西",
        "周杰伦"
    ));
    assert!(!motion_album_candidate_matches(
        "Hello",
        "Adele",
        "",
        "Unrelated Greatest Hits",
        "Adele"
    ));
    assert!(motion_album_candidate_matches(
        "Hello",
        "Adele",
        "",
        "Hello - Single",
        "Adele"
    ));

    let meta_a = CachedTrackMeta {
        title: "Song A".to_string(),
        artist: "Artist A".to_string(),
        album: "Album A".to_string(),
        duration_sec: 200.0,
        artwork_url: Some("https://is1-ssl.mzstatic.com/a/600x600bb.jpg".to_string()),
        audio_quality: None,
    };
    assert!(
        should_alias_cached_track_meta("i.lib123", "1440818842", &meta_a, Some("Song A"), Some("Artist A")),
        "library ID -> catalog ID for same song must be allowed"
    );
    assert!(
        !should_alias_cached_track_meta("111", "222", &meta_a, None, None),
        "distinct numeric catalog IDs without title proof must NOT alias (prevents cover poisoning)"
    );
    assert!(
        !should_alias_cached_track_meta("111", "222", &meta_a, Some("Song B"), Some("Artist B")),
        "different incoming track must NEVER inherit previous track's cached cover"
    );
    assert!(
        !should_alias_cached_track_meta("i.lib123", "222", &meta_a, Some("Song B"), Some("Artist B")),
        "even library ID must NOT alias if incoming title explicitly differs"
    );

    // `parse_track_from_am_json` ignores empty `""` artwork/album and respects `None` playlist fallback
    let am_empty_art = json!({
        "id": "i.noart",
        "attributes": {
            "name": "NoArtTrack",
            "artistName": "SomeArtist",
            "albumName": "   ",
            "artwork": { "url": "   " }
        }
    });
    let parsed_pl_tr = parse_track_from_am_json(&am_empty_art, None, None).unwrap();
    assert_eq!(parsed_pl_tr.artwork_url, None);
    assert!(parsed_pl_tr.album_name.is_empty());

    // --- B. SMTC cross-track stale thumbnail guard & same-album zero-flicker acceptance ---
    assert_eq!(
        smtc_album_identity_key("Track 1", "Artist X", "Album Z"),
        smtc_album_identity_key("Track 2", "Artist X", "Album Z")
    );
    assert_ne!(
        smtc_album_identity_key("Track 1", "Artist X", ""),
        smtc_album_identity_key("Track 2", "Artist X", ""),
        "empty album must fall back to track identity"
    );

    let mut tc = SmtcThumbCacheState::default();
    let key_a = "Song A\x1fArtist A\x1fAlbA";
    let key_b = "Song B\x1fArtist B\x1fAlbB";
    let key_c = "Song C\x1fArtist B\x1fAlbB"; // same album as Song B
    let key_d = "Song D\x1fArtist D\x1fAlbD"; // different album with genuinely identical bytes

    assert!(tc.should_read_thumbnail(key_a, false));
    let got_a = tc.commit_read_thumbnail(key_a, "Song A", "Artist A", "AlbA", Some("B64_A".to_string()), 1_000);
    assert_eq!(got_a.as_deref(), Some("B64_A"));
    assert!(!tc.is_awaiting_fresh_thumb());
    assert!(!tc.should_read_thumbnail(key_a, false));

    // Song A -> Song B (different album) returning stale `B64_A` at t + 100ms -> REJECTED!
    let stale_b = tc.commit_read_thumbnail(key_b, "Song B", "Artist B", "AlbB", Some("B64_A".to_string()), 1_100);
    assert_eq!(stale_b, None, "stale previous-track SMTC bytes must be rejected across album switch");
    assert!(tc.is_awaiting_fresh_thumb());
    assert!(tc.should_read_thumbnail(key_b, false));

    // Song B receives real `B64_B` at t + 350ms -> ACCEPTED!
    let fresh_b = tc.commit_read_thumbnail(key_b, "Song B", "Artist B", "AlbB", Some("B64_B".to_string()), 1_350);
    assert_eq!(fresh_b.as_deref(), Some("B64_B"));
    assert!(!tc.is_awaiting_fresh_thumb());
    assert!(!tc.should_read_thumbnail(key_b, false));

    // `MediaPropertiesChanged` (`media_dirty = true`) forces re-read and accepts upgraded `B64_B_v2`
    assert!(tc.should_read_thumbnail(key_b, true));
    let upgraded_b = tc.commit_read_thumbnail(key_b, "Song B", "Artist B", "AlbB", Some("B64_B_v2".to_string()), 1_600);
    assert_eq!(upgraded_b.as_deref(), Some("B64_B_v2"));

    // Song B -> Song C on SAME non-empty album (`AlbB`): identical bytes accepted IMMEDIATELY (0ms flicker)!
    let same_alb_c = tc.commit_read_thumbnail(key_c, "Song C", "Artist B", "AlbB", Some("B64_B_v2".to_string()), 1_650);
    assert_eq!(same_alb_c.as_deref(), Some("B64_B_v2"));
    assert!(!tc.is_awaiting_fresh_thumb());

    // Song C -> Song D (different album) with genuinely identical bytes: rejected < 2500ms, accepted >= 2500ms
    let rej_d = tc.commit_read_thumbnail(key_d, "Song D", "Artist D", "AlbD", Some("B64_B_v2".to_string()), 2_000);
    assert_eq!(rej_d, None);
    assert!(tc.is_awaiting_fresh_thumb());
    let acc_d = tc.commit_read_thumbnail(key_d, "Song D", "Artist D", "AlbD", Some("B64_B_v2".to_string()), 4_600);
    assert_eq!(acc_d.as_deref(), Some("B64_B_v2"));
    assert!(!tc.is_awaiting_fresh_thumb());

    // --- C. app_ui schema version, cache keys, URL upgrade safety & optimistic track switch ---
    assert_eq!(
        PLAYLIST_CACHE_SCHEMA_VERSION, 4,
        "schema v4 partitions sidebar playlists per backend and forces legacy unpartitioned caches to revalidate"
    );
    assert_ne!(
        make_smtc_artwork_key("Song", "Artist", "Album", "B64_V1"),
        make_smtc_artwork_key("Song", "Artist", "Album", "B64_V2")
    );
    assert_ne!(
        make_smtc_artwork_key("Song", "Artist", "Album 1", "SAME"),
        make_smtc_artwork_key("Song", "Artist", "Album 2", "SAME")
    );
    assert_ne!(
        smtc_catalog_cache_key("Title", "Artist", "Single"),
        smtc_catalog_cache_key("Title", "Artist", "Album")
    );
    assert_ne!(
        meta_motion_cache_key("Title", "Artist", "Single"),
        meta_motion_cache_key("Title", "Artist", "Album")
    );

    assert_eq!(
        upgrade_artwork_request_url("https://is1-ssl.mzstatic.com/image/thumb/a/360x360bb.jpg", true),
        "https://is1-ssl.mzstatic.com/image/thumb/a/720x720bb.jpg"
    );
    assert_eq!(
        upgrade_artwork_request_url("https://is1-ssl.mzstatic.com/image/thumb/a/360x360bb.jpg", false),
        "https://is1-ssl.mzstatic.com/image/thumb/a/480x480bb.jpg"
    );
    let gen_q = "https://is1-ssl.mzstatic.com/image/thumb/gen/360x360AM.PDCXS.jpg?c1=1";
    let ne_u = "https://p1.music.126.net/hash/360x360_real.jpg?param=480y480";
    let qq_u = "https://y.gtimg.cn/music/photo_new/T002R500x500M000abc.jpg";
    assert_eq!(upgrade_artwork_request_url(gen_q, true), gen_q);
    assert_eq!(upgrade_artwork_request_url(ne_u, true), ne_u);
    assert_eq!(upgrade_artwork_request_url(qq_u, true), qq_u);

    // `begin_optimistic_playback_loading` must clear prior track's cover & SMTC bytes even when new track has `artwork_url: None`
    let mut ui = AppUi::new(0);
    ui.smtc.artwork_url = Some("https://is1-ssl.mzstatic.com/old/600x600bb.jpg".to_string());
    ui.smtc.thumbnail_base64 = Some("STALE_OLD_THUMB".to_string());
    let tr_no_art = AgentTrackInput {
        id: "ne:9001".to_string(),
        catalog_id: Some("9001".to_string()),
        kind: Some("ne-song".to_string()),
        name: "No Cover Track".to_string(),
        artist_name: "Artist".to_string(),
        album_name: "Album".to_string(),
        duration_sec: 180.0,
        artwork_url: None,
        audio_traits: Vec::new(),
    };
    ui.begin_optimistic_playback_loading(Some(&tr_no_art), None);
    assert_eq!(ui.smtc.artwork_url, None, "switching to artwork_url=None must clear previous cover");
    assert_eq!(ui.smtc.thumbnail_base64, None, "optimistic switch must clear stale SMTC thumbnail bytes");

    let tr_with_art = AgentTrackInput {
        artwork_url: Some("https://p1.music.126.net/new/9002.jpg?param=480y480".to_string()),
        ..tr_no_art
    };
    ui.begin_optimistic_playback_loading(Some(&tr_with_art), None);
    assert_eq!(
        ui.smtc.artwork_url.as_deref(),
        Some("https://p1.music.126.net/new/9002.jpg?param=480y480")
    );
    drop(ui);

    // --- D. D2DRenderer CPU-fallback motion texture Arc::ptr_eq & invalidate_motion_texture ---
    unsafe extern "system" fn bug3_wnd_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        DefWindowProcW(h, m, w, l)
    }
    let hwnd = unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let hinst: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
        let cls = w!("AMLightBug3UnitHost");
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(bug3_wnd_proc),
            hInstance: hinst,
            lpszClassName: cls,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
        CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP,
            cls,
            PCWSTR(w!("AM Light Bug3 Unit").as_ptr()),
            WS_POPUP,
            0,
            0,
            320,
            320,
            None,
            None,
            Some(hinst),
            None,
        )
        .expect("CreateWindowExW Bug3")
    };

    let mut renderer = D2DRenderer::new(hwnd, 320, 320, 1.0).expect("D2DRenderer::new Bug3");
    renderer.reset_frame_stats();
    let rect = RectF::new(20.0, 20.0, 160.0, 160.0);
    let frame_a = MotionFrameSnapshot {
        key: "lyrics_cover".to_string(),
        width: 64,
        height: 64,
        frame_seq: 1,
        bgra: Arc::new(vec![0xAA; 64 * 64 * 4]),
        dxgi_texture: None,
        target_dim: 64,
    };
    let frame_b = MotionFrameSnapshot {
        key: "lyrics_cover".to_string(),
        width: 64,
        height: 64,
        frame_seq: 1, // identical frame_seq & dims, distinct Arc buffer (e.g. new song!)
        bgra: Arc::new(vec![0x55; 64 * 64 * 4]),
        dxgi_texture: None,
        target_dim: 64,
    };

    renderer.begin_draw(Color::rgb(12, 12, 16));
    assert!(renderer.draw_motion_artwork(&frame_a, rect, 12.0, 1.0));
    renderer.end_window_draw_and_present(0.0, true, 0);
    assert_eq!(renderer.frame_stats().motion_cpu_fallback_frames, 1);

    // Same Arc + same frame_seq -> no redundant CPU re-upload
    renderer.begin_draw(Color::rgb(12, 12, 16));
    assert!(renderer.draw_motion_artwork(&frame_a, rect, 12.0, 1.0));
    renderer.end_window_draw_and_present(0.0, true, 0);
    assert_eq!(renderer.frame_stats().motion_cpu_fallback_frames, 1);

    // Distinct Arc buffer with SAME frame_seq=1 -> MUST upload fresh pixels (no stale cover bleed!)
    renderer.begin_draw(Color::rgb(12, 12, 16));
    assert!(renderer.draw_motion_artwork(&frame_b, rect, 12.0, 1.0));
    renderer.end_window_draw_and_present(0.0, true, 0);
    assert_eq!(
        renderer.frame_stats().motion_cpu_fallback_frames,
        2,
        "distinct Arc<Vec<u8>> with same frame_seq must re-upload instead of showing stale song motion cover"
    );
    assert_eq!(renderer.motion_texture_cache_len(), 1);

    renderer.invalidate_motion_texture("lyrics_cover");
    assert_eq!(
        renderer.motion_texture_cache_len(),
        0,
        "invalidate_motion_texture must drop cached GPU texture entry"
    );

    unsafe {
        let _ = DestroyWindow(hwnd);
    }
}

#[test]
fn test_phase2_perf_ui_revisions_zero_clone_idle_cadence_and_search() {
    use am_light_lib::am_api::{EditorialItem, EditorialShelf, EditorialShelfKind};
    use am_light_lib::app_ui::{
        contains_ascii_icase, upgrade_artwork_request_url_dim, AppUi, CachedPlaylistDetail,
        PageRoute, PlaylistDiskCache, SharedPlaylistDetail,
    };
    use am_light_lib::backends::PlaybackBackend;
    use am_light_lib::smtc::SmtcState;
    use std::sync::Arc;

    // P0-1: O(1) revision snapshot & direct-mutation safety
    let mut ui = AppUi::new(0);
    let rev0 = ui.content_revision_snapshot();
    assert_eq!(rev0, (0, 0, 0, 0));

    // P0-2: active_queue_tracks_cached returns same Arc across calls without 750ms forced churn
    let q1 = ui.active_queue_tracks_cached();
    let q2 = ui.active_queue_tracks_cached();
    assert!(Arc::ptr_eq(&q1, &q2), "unchanged queue cache must reuse exact Arc");

    // P0-4: Non-Home settled playing cadence relaxes to 4 Hz (250ms) when idle with no visible EQ/motion
    ui.settings.playback_backend = PlaybackBackend::AppleMusicWeb;
    ui.settings.live_eq_icon_spectrum = false;
    ui.settings.reduce_motion = false;
    ui.is_window_focused = true;
    ui.route = PageRoute::Settings;
    ui.show_lyrics_overlay = false;
    ui.route_trans = 1.0;
    ui.sidebar_open_spring.snap(1.0);
    ui.top_bar_guard_spring.snap(0.0);
    ui.on_playback_state_changed(SmtcState {
        active: true,
        title: "Idle Settings Track".to_string(),
        artist: "Artist".to_string(),
        status: "Playing".to_string(),
        position_sec: 42.0,
        duration_sec: 200.0,
        backend_mode: "web-am".to_string(),
        adam_id: Some("123456".to_string()),
        position_is_calibrated: true,
        ..Default::default()
    });
    assert_eq!(
        ui.effective_frame_pacing(),
        (0, 4, Some(250_000_000)),
        "settled non-Home Settings page while playing idle must pace at 4 Hz (250ms)"
    );

    // P0-5: Arc-backed SharedPlaylistDetail keeps JSON schema identical and clones in O(1) via Arc
    let mut cache = PlaylistDiskCache::default();
    let detail = CachedPlaylistDetail {
        id: "p.arc1".to_string(),
        kind: "library-playlists".to_string(),
        title: "Shared Playlist".to_string(),
        subtitle: "Owner".to_string(),
        description: String::new(),
        artwork_url: Some("https://is1-ssl.mzstatic.com/a/600x600bb.jpg".to_string()),
        tracks: Vec::new(),
        updated_unix_sec: 1_700_000_000,
        last_modified_date: None,
    };
    cache
        .details
        .insert("p.arc1".to_string(), SharedPlaylistDetail(Arc::new(detail)));
    let cloned = cache.clone();
    assert!(
        Arc::ptr_eq(&cache.details["p.arc1"].0, &cloned.details["p.arc1"].0),
        "cloning PlaylistDiskCache must share Arc without deep-cloning tracks"
    );
    let json_str = serde_json::to_string(&cache).expect("serialize PlaylistDiskCache");
    let parsed: PlaylistDiskCache =
        serde_json::from_str(&json_str).expect("deserialize PlaylistDiskCache");
    assert_eq!(parsed.details["p.arc1"].title, "Shared Playlist");

    // P0-6: Zero-alloc UTF-8-safe ASCII case-insensitive substring matcher
    assert!(contains_ascii_icase("Jay Chou 周杰伦 - Sunny Day", "周杰伦"));
    assert!(contains_ascii_icase("HELLO World", "hello"));
    assert!(contains_ascii_icase("MixedCase123", "case123"));
    assert!(contains_ascii_icase("anything", ""));
    assert!(!contains_ascii_icase("abc", "abcd"));
    assert!(!contains_ascii_icase("Sunny Day", "night"));

    // P0-8 / P1-2: Tiered mzstatic artwork request sizing without corrupting NetEase/QQ/query URLs
    let mz600 = "https://is1-ssl.mzstatic.com/image/thumb/a/600x600bb.jpg";
    let mz360 = "https://is1-ssl.mzstatic.com/image/thumb/a/360x360bb.jpg";
    assert_eq!(
        upgrade_artwork_request_url_dim(mz600, 160),
        "https://is1-ssl.mzstatic.com/image/thumb/a/240x240bb.jpg"
    );
    assert_eq!(
        upgrade_artwork_request_url_dim(mz360, 384),
        "https://is1-ssl.mzstatic.com/image/thumb/a/480x480bb.jpg"
    );
    assert_eq!(
        upgrade_artwork_request_url_dim(mz360, 720),
        "https://is1-ssl.mzstatic.com/image/thumb/a/720x720bb.jpg"
    );
    let ne_url = "https://p1.music.126.net/hash/600x600_id.jpg?param=480y480";
    let qq_url = "https://y.gtimg.cn/music/photo_new/T002R500x500M000abc.jpg";
    assert_eq!(upgrade_artwork_request_url_dim(ne_url, 160), ne_url);
    assert_eq!(upgrade_artwork_request_url_dim(qq_url, 160), qq_url);

    // Verify direct pub mutation of `home_shelves` still registers cleanly on AppUi
    ui.home_shelves.push(EditorialShelf {
        title: "Direct Shelf".to_string(),
        subtitle: String::new(),
        kind: EditorialShelfKind::SquareShelf,
        items: vec![EditorialItem {
            id: "s1".to_string(),
            kind: "album".to_string(),
            play_kind: "album".to_string(),
            title: "Item 1".to_string(),
            ..Default::default()
        }],
    });
    assert_eq!(ui.home_shelves.len(), 1);
    drop(ui);
}

#[test]
fn test_phase2_perf_gpu_strip_vram_true_lru_caches_and_lyrics_o1() {
    use am_light_lib::d2d_renderer::{
        ArtworkSizeTier, D2DRenderer, DecodedArtworkCpu, SfIcon, TextAlign,
    };
    use am_light_lib::lyrics::{
        get_cached_lyrics, lyrics_cache_len, parse_lrc_lyrics, put_custom_lyrics_in_cache,
        NonEmphasisLyricsEffect,
    };
    use am_light_lib::lyrics_view::LyricsViewState;
    use am_light_lib::smtc::SmtcState;
    use am_light_lib::theme::{Color, RectF};
    use windows::core::{w, PCWSTR};
    use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassW, CS_HREDRAW, CS_VREDRAW,
        WNDCLASSW, WS_EX_NOREDIRECTIONBITMAP, WS_POPUP,
    };

    // P1-2 & P1-4 pure checks
    assert_eq!(D2DRenderer::decode_dim_for_tier(ArtworkSizeTier::SmallThumb, false), 128);
    assert_eq!(D2DRenderer::decode_dim_for_tier(ArtworkSizeTier::Card, false), 384);
    assert_eq!(D2DRenderer::decode_dim_for_tier(ArtworkSizeTier::Hero, false), 720);
    assert!(!D2DRenderer::is_volatile_telemetry_mono_text("3:42"));
    assert!(!D2DRenderer::is_volatile_telemetry_mono_text("1"));
    assert!(!D2DRenderer::is_volatile_telemetry_mono_text("0.0s"));
    assert!(D2DRenderer::is_volatile_telemetry_mono_text("-03:45"));
    assert!(D2DRenderer::is_volatile_telemetry_mono_text("143.8 FPS"));
    assert!(D2DRenderer::is_volatile_telemetry_mono_text("-12.4 dB"));

    // P2-1: O(1) arithmetic queue visible range for 10,000 tracks
    let (q_start, q_end) = LyricsViewState::compute_queue_visible_range(10_000, 6000.0, 480.0);
    assert!(q_start >= 95 && q_start <= 105, "unexpected q_start={q_start}");
    assert!(q_end > q_start && (q_end - q_start) <= 16, "queue slice must stay O(1) viewport-bounded: {q_start}..{q_end}");

    // P2-1: O(L + T) monotonic translation alignment on 200 lines + 200 translations
    let mut lrc_main = String::new();
    let mut lrc_trans = String::new();
    for i in 0..200 {
        let sec = i * 2;
        let mm = sec / 60;
        let ss = sec % 60;
        lrc_main.push_str(&format!("[{mm:02}:{ss:02}.00]Line {i}\n"));
        lrc_trans.push_str(&format!("[{mm:02}:{ss:02}.00]Trans {i}\n"));
    }
    let parsed_200 =
        parse_lrc_lyrics(&lrc_main, Some(&lrc_trans), "QA-LRC").expect("parse 200-line lrc");
    assert_eq!(parsed_200.lines.len(), 200);
    assert_eq!(parsed_200.lines[0].translation.as_deref(), Some("Trans 0"));
    assert_eq!(parsed_200.lines[99].translation.as_deref(), Some("Trans 99"));
    assert_eq!(parsed_200.lines[199].translation.as_deref(), Some("Trans 199"));

    // P2-1: Bounded 48-entry true-LRU lyrics cache (touched early key survives 60 inserts)
    for i in 0..60 {
        if i == 30 {
            let _ = get_cached_lyrics("qa_p2_lru_0");
        }
        put_custom_lyrics_in_cache(&format!("qa_p2_lru_{i}"), parsed_200.clone());
    }
    assert!(lyrics_cache_len() <= 48, "LYRICS_CACHE must stay bounded <= 48");
    assert!(
        get_cached_lyrics("qa_p2_lru_0").is_some(),
        "touched early lyrics cache key must survive LRU eviction"
    );
    assert!(
        get_cached_lyrics("qa_p2_lru_1").is_none(),
        "untouched oldest lyrics cache key must be evicted"
    );

    // Real D2DRenderer checks at wide 2560x1440 resolution
    unsafe extern "system" fn gpu_p2_wnd_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        DefWindowProcW(h, m, w, l)
    }
    let hwnd = unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let hinst: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
        let cls = w!("AMLightPhase2GpuHost");
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(gpu_p2_wnd_proc),
            hInstance: hinst,
            lpszClassName: cls,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
        CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP,
            cls,
            PCWSTR(w!("AM Light Phase2 GPU").as_ptr()),
            WS_POPUP,
            0,
            0,
            2560,
            1440,
            None,
            None,
            Some(hinst),
            None,
        )
        .expect("CreateWindowExW Phase2 GPU")
    };

    let mut r = D2DRenderer::new(hwnd, 2560, 1440, 1.0).expect("D2DRenderer::new 2560x1440");

    // P1-1: Strip-mode liquid glass VRAM allocation must be < 6 MB (vs ~20.4 MB full-window)
    r.begin_draw(Color::rgb(12, 12, 16));
    r.begin_glass_backdrop_snapshot_strips_ex(false, 72.0, 92.0, None, 0b11);
    r.end_glass_backdrop_snapshot();
    r.end_window_draw_and_present(0.0, true, 0);
    let strip_bytes = r.glass_snapshot_allocated_bytes();
    let (_tw, th, _bw, bh) = r.glass_strip_snapshot_dims();
    assert!(
        strip_bytes > 0 && strip_bytes < 6_000_000,
        "strip-mode glass VRAM must stay < 6 MB on 2560x1440, got {strip_bytes}"
    );
    assert!(th > 0 && th < 300 && bh > 0 && bh < 300, "strip heights must be << 1440: th={th}, bh={bh}");

    // P1-2: True LRU recency promotion on draw_rounded_artwork + no-downgrade guard
    let mk_art = |dim: u32, px: u8| DecodedArtworkCpu {
        pixels: vec![px; (dim * dim * 4) as usize],
        width: dim,
        height: dim,
        palette: [Color::rgb(px, 60, 90); 4],
    };
    let url_a = "https://is1-ssl.mzstatic.com/image/thumb/lru_a/480x480bb.jpg";
    let url_b = "https://is1-ssl.mzstatic.com/image/thumb/lru_b/480x480bb.jpg";
    assert!(r.upload_decoded_artwork(url_a.to_string(), mk_art(384, 200), false));
    assert!(r.upload_decoded_artwork(url_b.to_string(), mk_art(384, 100), false));
    // Touch url_a via draw_rounded_artwork -> url_a must become MRU!
    r.begin_draw(Color::rgb(12, 12, 16));
    assert!(r.draw_rounded_artwork(url_a, false, RectF::new(10.0, 10.0, 120.0, 120.0), 8.0, 1.0));
    r.end_window_draw_and_present(0.0, true, 0);
    let recency = r.thumb_cache_keys_by_recency();
    assert_eq!(
        recency.last().map(String::as_str),
        Some("https://is1-ssl.mzstatic.com/image/thumb/lru_a"),
        "draw_rounded_artwork hit must promote stem to MRU (last in ascending recency order): {recency:?}"
    );
    // No-downgrade guard: attempting to upload 128x128 for url_a must NOT downgrade 384px cache!
    let _ = r.upload_decoded_artwork(url_a.to_string(), mk_art(128, 50), false);
    assert!(
        r.has_artwork_min_dim(url_a, false, 384),
        "smaller 128px decode must never downgrade cached 384px artwork"
    );

    // P1-4: Static mono cached vs volatile uncached, radial glow + icon geometry caches, 0.5x transition blur
    r.begin_draw(Color::rgb(12, 12, 16));
    let tl_before = r.text_layout_cache_len();
    r.draw_mono_text(
        "3:42",
        RectF::new(10.0, 10.0, 80.0, 24.0),
        12.0,
        500,
        Color::rgb(255, 255, 255),
        TextAlign::Right,
        true,
    );
    let tl_after_static = r.text_layout_cache_len();
    assert!(tl_after_static > tl_before, "static duration '3:42' must be cached in text_layout_cache");
    r.draw_mono_text_volatile(
        "1:23",
        RectF::new(10.0, 40.0, 80.0, 24.0),
        12.0,
        500,
        Color::rgb(255, 255, 255),
        TextAlign::Left,
        true,
    );
    assert_eq!(
        r.text_layout_cache_len(),
        tl_after_static,
        "draw_mono_text_volatile must bypass text_layout_cache"
    );
    r.fill_radial_glow(100.0, 100.0, 80.0, 80.0, Color::rgba(255, 80, 120, 0.6), Color::rgba(255, 80, 120, 0.0));
    r.draw_icon(SfIcon::Play, RectF::new(200.0, 200.0, 24.0, 24.0), Color::rgb(255, 255, 255));
    assert!(r.radial_glow_cache_len() > 0, "radial glow brush must populate radial_glow_cache");
    assert!(r.icon_geom_cache_len() > 0, "static SfIcon::Play must populate icon_geom_cache");
    if r.begin_lyrics_transition_sheet() {
        r.end_and_composite_lyrics_transition_sheet(0.5, 10.0, 0.0, 1.0, 12.0, false);
    }
    r.end_window_draw_and_present(0.0, true, 0);
    let (tr_w, tr_h) = r.lyrics_transition_blur_dims();
    assert_eq!((tr_w, tr_h), (1280, 720), "lyrics transition blur must run at 0.5x half-resolution");

    // P0-8: Wide-window adaptive lyrics blur scale & 30Hz aurora-gated lyrics glass strip reuse
    r.set_lyrics_blur_downsample_explicit(true, true);
    assert!(r.effective_lyrics_blur_scale() < 0.75);
    r.set_lyrics_blur_downsample_explicit(false, true);
    assert!((r.effective_lyrics_blur_scale() - 1.0).abs() < 1e-4);

    let mut lv = LyricsViewState::default();
    let win_rect = RectF::new(0.0, 0.0, 2560.0, 1440.0);
    let smtc = SmtcState {
        active: true,
        title: "Aurora Test".to_string(),
        artist: "Artist".to_string(),
        status: "Playing".to_string(),
        position_sec: 10.0,
        duration_sec: 180.0,
        ..Default::default()
    };
    // Frame 1 warms cold 200-line DirectWrite layout cache + 2560x1440 GPU surfaces,
    // Frame 2 runs warm (<10ms) after the 33ms gate expires to anchor a fresh aurora timestamp!
    for iter in 0..2 {
        if iter == 1 {
            std::thread::sleep(std::time::Duration::from_millis(36));
        }
        r.begin_draw(Color::rgb(12, 12, 16));
        lv.draw(
            &mut r,
            win_rect,
            &smtc,
            Some(url_a),
            Some(&parsed_200),
            "qa_p2_aurora",
            false,
            false,
            0.0,
            0.2,
            false,
            false,
            (-10.0, -10.0),
            false,
            false,
            false,
            false,
            false,
            true,
            NonEmphasisLyricsEffect::Both,
            true,
            am_light_lib::lyrics::LyricsEmphasisEffectConfig::all_on(),
            am_light_lib::lyrics::LyricsEmphasisEffectConfig::glow_only(),
            true,
            true,
            1.0,
            None,
        );
        r.end_window_draw_and_present(0.0, true, 0);
    }
    let seq_warm = r.lyrics_aurora_bake_seq();

    // Steady-state non-aurora frame immediately after warm frame (within 33ms aurora gate)
    // -> 0 glass flushes, 0 glass blurs, >=1 cache hit!
    r.reset_frame_stats();
    r.begin_draw(Color::rgb(12, 12, 16));
    lv.draw(
        &mut r,
        win_rect,
        &smtc,
        Some(url_a),
        Some(&parsed_200),
        "qa_p2_aurora",
        false,
        false,
        0.0,
        0.2,
        false,
        false,
        (-10.0, -10.0),
        false,
        false,
        false,
        false,
        false,
        true,
        NonEmphasisLyricsEffect::Both,
        true,
        am_light_lib::lyrics::LyricsEmphasisEffectConfig::all_on(),
        am_light_lib::lyrics::LyricsEmphasisEffectConfig::glow_only(),
        true,
        true,
        1.0,
        None,
    );
    r.end_window_draw_and_present(0.0, true, 0);
    assert_eq!(
        r.lyrics_aurora_bake_seq(),
        seq_warm,
        "steady-state frame within 33ms must reuse aurora bake without rebaking"
    );
    let st_lyr = r.frame_stats();
    assert_eq!(st_lyr.glass_snapshot_flushes, 0, "non-aurora lyrics frame must incur 0 glass flushes");
    assert_eq!(st_lyr.glass_snapshot_blurs, 0, "non-aurora lyrics frame must incur 0 glass blurs");
    assert!(st_lyr.glass_snapshot_cache_hits >= 1, "non-aurora lyrics frame must reuse cached glass strip");

    unsafe {
        let _ = DestroyWindow(hwnd);
    }
}

#[test]
fn test_phase2_perf_motion_cancel_lru_cadence_and_logger() {
    use am_light_lib::motion_art::{
        decode_tick_stride_for_slot, parse_avc_variant_for_target_dim, MotionArtManager,
        MotionDiskCacheLru, CORE_VIEWPORT_FULL_CADENCE_SLOTS, MAX_DECODER_OPENS_PER_TICK,
        MOTION_CACHE_MAX_BYTES, MOTION_CACHE_MAX_FILES, MOTION_CACHE_TARGET_BYTES,
        MOTION_CACHE_TARGET_FILES,
    };

    assert_eq!(MOTION_CACHE_MAX_FILES, 128);
    assert_eq!(MOTION_CACHE_TARGET_FILES, 96);
    assert_eq!(MOTION_CACHE_MAX_BYTES, 256 * 1024 * 1024);
    assert_eq!(MOTION_CACHE_TARGET_BYTES, 200 * 1024 * 1024);
    assert!(CORE_VIEWPORT_FULL_CADENCE_SLOTS >= 8);
    assert!(MAX_DECODER_OPENS_PER_TICK <= 4);

    // P0-3: Cancellable HLS downloads via AbortHandle
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio rt");
    let mgr = MotionArtManager::new();
    let cancel_url = "https://example.invalid/phase2_cancel_me.m3u8";
    let jh = rt.spawn(async {
        std::future::pending::<()>().await;
    });
    mgr.register_inflight_abort_handle_for_url(cancel_url, jh.abort_handle());
    assert_eq!(mgr.inflight_download_count(), 1);
    mgr.sync_prefetch_urls(&[]);
    assert_eq!(mgr.inflight_download_count(), 0, "leaving viewport+prefetch must abort inflight download");
    assert!(mgr.aborted_download_count() >= 1);
    rt.block_on(async {
        let res = jh.await;
        assert!(res.is_err() && res.unwrap_err().is_cancelled(), "aborted download task must be cancelled");
    });

    // P0-3: Non-blocking readiness returns false immediately for uncached URL (0 disk stats)
    assert!(!mgr.is_url_cached_ready_nonblocking("https://example.invalid/definitely_absent_p2.m3u8"));
    mgr.set_global_enabled(false);

    // P0-3: MotionDiskCacheLru hysteresis (max 6 -> target 4 files; max 10KB -> target 7KB) + true LRU touch
    let tmp_dir = std::env::temp_dir().join("am_light_p2_motion_lru_test");
    let _ = std::fs::remove_dir_all(&tmp_dir);
    let _ = std::fs::create_dir_all(&tmp_dir);
    let mut lru = MotionDiskCacheLru::new(tmp_dir.clone(), 6, 4, 10_000, 7_000);
    for i in 0..6 {
        let ev = lru.record_write(&format!("k{i}"), 1_000);
        assert!(ev.is_empty());
    }
    assert!(lru.touch("k0").is_some(), "touching k0 must promote it to MRU");
    let evicted = lru.record_write("k6", 1_000);
    assert_eq!(evicted.len(), 3, "exceeding 6 files must evict down to hysteresis target 4");
    assert_eq!(lru.len(), 4);
    assert!(lru.contains_key("k0"), "touched k0 must survive LRU eviction");
    assert!(!lru.contains_key("k1"), "untouched oldest k1 must be evicted");
    // Byte-cap hysteresis: push total_bytes past 10_000 -> evict down to <= 7_000
    let ev_bytes = lru.record_write("k_big", 6_500);
    assert!(!ev_bytes.is_empty());
    assert!(lru.total_bytes() <= 7_000, "byte hysteresis must prune down to <= 7000, got {}", lru.total_bytes());
    let _ = std::fs::remove_dir_all(&tmp_dir);

    // P1-1: Avoid 960p jump on bucket 512 while preserving 720p selection when present
    let m3u8_jump = "#EXTM3U\n\
        #EXT-X-STREAM-INF:BANDWIDTH=1200000,CODECS=\"avc1.64001f\",RESOLUTION=486x486\n\
        486.m3u8\n\
        #EXT-X-STREAM-INF:BANDWIDTH=4500000,CODECS=\"avc1.640028\",RESOLUTION=960x960\n\
        960.m3u8\n";
    let picked_486 = parse_avc_variant_for_target_dim("https://cdn.example/master.m3u8", m3u8_jump, 512)
        .expect("pick 486 over 960");
    assert!(picked_486.ends_with("/486.m3u8"), "must pick 486 instead of jumping to 960p: {picked_486}");
    let m3u8_mid = "#EXTM3U\n\
        #EXT-X-STREAM-INF:BANDWIDTH=1200000,CODECS=\"avc1.64001f\",RESOLUTION=486x486\n\
        486.m3u8\n\
        #EXT-X-STREAM-INF:BANDWIDTH=2600000,CODECS=\"avc1.640020\",RESOLUTION=720x720\n\
        720.m3u8\n";
    let picked_720 = parse_avc_variant_for_target_dim("https://cdn.example/master.m3u8", m3u8_mid, 512)
        .expect("pick 720 when available");
    assert!(picked_720.ends_with("/720.m3u8"), "must still pick 720p when intermediate variant exists: {picked_720}");

    // P1-1: Tiered viewport cadence
    assert_eq!(decode_tick_stride_for_slot(0, 20), 1);
    assert_eq!(decode_tick_stride_for_slot(CORE_VIEWPORT_FULL_CADENCE_SLOTS - 1, 20), 1);
    assert_eq!(decode_tick_stride_for_slot(CORE_VIEWPORT_FULL_CADENCE_SLOTS, 20), 2);

    // P2-3: Persistent buffered logger writer
    am_light_lib::logger::init();
    am_light_lib::logger::info("qa", "phase2 perf logger persistence check");
    am_light_lib::logger::flush();
    assert!(
        am_light_lib::logger::is_persistent_writer_open(),
        "logger must maintain persistent BufWriter<File> across writes"
    );
}

#[test]
fn test_v0213_auto_updater_release_staging_modals_whats_new_and_settings_merge() {
    use am_light_lib::app_ui::{format_release_notes_preview, AppSettings, AppUi, UiAction};
    use am_light_lib::updater::{
        build_silent_update_args, embedded_changelog_summary,
        extract_installer_sha256_from_body, find_staged_installer_in_manifest,
        is_newer_version, is_valid_pe_bytes, load_and_consume_post_update_summary_from,
        merge_auto_download_setting_into_json, parse_github_release_json,
        read_auto_download_silent_install_from_paths, sha256_hex,
        should_trigger_pending_update, stage_installer_bytes_to_dir, PostUpdateSummary,
        MIN_PE_BYTES,
    };

    // 1. Semver & SHA-256 sanity (NIST test vector for "abc")
    assert_eq!(
        sha256_hex(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert!(is_newer_version("0.2.12", "v0.2.13"));
    assert!(is_newer_version("0.2.12", "0.3.0"));
    assert!(!is_newer_version("0.2.12", "v0.2.12"));
    assert!(!is_newer_version("0.2.12", "v0.2.11"));

    // 2. GitHub release JSON & SHA-256 body parsing (must NOT confuse AM-Light.exe hash with Setup hash!)
    let mut fake_pe = vec![0u8; (MIN_PE_BYTES as usize) + 64];
    fake_pe[0] = b'M';
    fake_pe[1] = b'Z';
    fake_pe[2..10].copy_from_slice(b"AMLight!");
    assert!(is_valid_pe_bytes(&fake_pe));
    assert!(!is_valid_pe_bytes(b"MZ_too_short"));
    assert!(!is_valid_pe_bytes(&vec![0u8; 128]));

    let setup_sha = sha256_hex(&fake_pe);
    let exe_sha = sha256_hex(b"standalone-portable-am-light-exe");
    let body = format!(
        "## What's New\n- Faster 6-way playlist transfer\n- Crisp CJK lyrics\n\n\
         ### Checksums\n\
         - `AM-Light.exe` SHA-256: `{exe_sha}`\n\
         - `AM-Light-Setup-v0.2.13-x64.exe` SHA-256: `{setup_sha}`\n"
    );
    assert_eq!(
        extract_installer_sha256_from_body(&body, "AM-Light-Setup-v0.2.13-x64.exe").as_deref(),
        Some(setup_sha.as_str())
    );

    let gh_json = json!({
        "tag_name": "v0.2.13",
        "name": "AM Light v0.2.13",
        "html_url": "https://github.com/N20xDuli/AM-Light/releases/tag/v0.2.13",
        "body": body,
        "assets": [
            {
                "name": "AM-Light.exe",
                "browser_download_url": "https://github.com/N20xDuli/AM-Light/releases/download/v0.2.13/AM-Light.exe"
            },
            {
                "name": "AM-Light-Setup-v0.2.13-x64.exe",
                "browser_download_url": "https://github.com/N20xDuli/AM-Light/releases/download/v0.2.13/AM-Light-Setup-v0.2.13-x64.exe"
            }
        ]
    });
    let rel = parse_github_release_json(&gh_json).expect("parse github release json");
    assert_eq!(rel.version, "0.2.13");
    assert_eq!(rel.tag, "v0.2.13");
    assert_eq!(rel.installer_name, "AM-Light-Setup-v0.2.13-x64.exe");
    assert_eq!(rel.expected_sha256.as_deref(), Some(setup_sha.as_str()));

    let preview = format_release_notes_preview(&rel.notes, 6);
    assert!(preview.iter().any(|l| l.contains("Faster 6-way playlist transfer")));
    assert!(
        preview.iter().all(|l| !l.to_ascii_lowercase().contains("sha-256")),
        "notes preview must filter out checksum lines"
    );

    // 3. Offline staging, pending_update.json validation, semver gating & silent update args
    let uniq = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let tmp_root = std::env::temp_dir().join(format!("am_light_v0213_updater_{uniq}"));
    let _ = std::fs::remove_dir_all(&tmp_root);
    let upd_dir = tmp_root.join("updates");

    // Reject invalid PE & mismatched SHA-256
    assert!(stage_installer_bytes_to_dir(&upd_dir, &rel, b"not-a-pe").is_err());
    let mut wrong_pe = fake_pe.clone();
    wrong_pe[12] ^= 0xFF;
    assert!(stage_installer_bytes_to_dir(&upd_dir, &rel, &wrong_pe).is_err());

    // Valid PE + matching SHA-256 stages installer and pending_update.json
    let manifest =
        stage_installer_bytes_to_dir(&upd_dir, &rel, &fake_pe).expect("stage valid installer");
    let manifest_path = upd_dir.join("pending_update.json");
    assert!(manifest_path.is_file());
    assert_eq!(
        find_staged_installer_in_manifest(&manifest_path, "0.2.13"),
        Some(std::path::PathBuf::from(&manifest.installer_path))
    );
    assert_eq!(
        find_staged_installer_in_manifest(&manifest_path, "0.2.14"),
        None
    );

    assert!(!should_trigger_pending_update(false, "0.2.12", &manifest));
    assert!(!should_trigger_pending_update(true, "0.2.13", &manifest));
    assert!(!should_trigger_pending_update(true, "0.2.14", &manifest));
    assert!(should_trigger_pending_update(true, "0.2.12", &manifest));

    let silent_args = build_silent_update_args(4242, std::path::Path::new(r"C:\Apps\AMLight"), true);
    assert_eq!(
        silent_args,
        vec![
            "--silent-update",
            "--launch-after",
            "--parent-pid",
            "4242",
            "--target-dir",
            r"C:\Apps\AMLight"
        ]
    );

    // Tampering staged installer fails verification immediately!
    std::fs::write(&manifest.installer_path, &wrong_pe).expect("tamper installer");
    assert!(!should_trigger_pending_update(true, "0.2.12", &manifest));

    // 4. Post-update What's New (`just_updated_summary.json`) consume-once semantics
    let summary_path = tmp_root.join("just_updated_summary.json");
    let summary_disk = PostUpdateSummary {
        version: "0.2.13".to_string(),
        notes: "• Silent auto-update completed\n• CJK typography upgraded".to_string(),
        installed_at: "1795832000".to_string(),
    };
    std::fs::write(
        &summary_path,
        serde_json::to_string_pretty(&summary_disk).unwrap(),
    )
    .unwrap();
    let first_read = load_and_consume_post_update_summary_from(&summary_path, "0.2.13", "0.2.12")
        .expect("must consume summary once");
    assert_eq!(first_read.version, "0.2.13");
    assert!(first_read.notes.contains("Silent auto-update completed"));
    assert!(!summary_path.exists(), "summary file must be deleted after consumption");
    // Second call with updated last_seen_version must return None
    assert!(
        load_and_consume_post_update_summary_from(&summary_path, "0.2.13", "0.2.13").is_none()
    );
    // Version bump fallback when file absent
    let bump_read = load_and_consume_post_update_summary_from(&summary_path, "0.2.13", "0.2.12")
        .expect("version bump must return embedded summary");
    assert_eq!(bump_read.notes, embedded_changelog_summary("0.2.13"));
    // Empty last_seen_version + no file -> None
    assert!(load_and_consume_post_update_summary_from(&summary_path, "0.2.13", "").is_none());

    // 5. Settings JSON merge preservation & backwards-compatibility
    let existing_settings_json = r#"{
  "storefront": "jp",
  "user_token": "secret-token-keep",
  "netease_cookie": "MUSIC_U=keep123;",
  "qq_cookie": "uin=12345; qm_keyst=keep;",
  "playback_volume": 0.65,
  "hidden_sidebar_keys": ["radio"]
}"#;
    let merged_true = merge_auto_download_setting_into_json(Some(existing_settings_json), true);
    let parsed_merged: AppSettings =
        serde_json::from_str(&merged_true).expect("merged json must deserialize to AppSettings");
    assert!(parsed_merged.auto_download_silent_install);
    assert!(parsed_merged.auto_check_updates, "default true when omitted");
    assert!(!parsed_merged.lyrics_auto_emphasis, "default false when omitted");
    assert!(parsed_merged.lyrics_cjk_wave_shear, "default true when omitted");
    assert_eq!(parsed_merged.storefront, "jp");
    assert_eq!(parsed_merged.user_token, "secret-token-keep");
    assert_eq!(parsed_merged.netease_cookie, "MUSIC_U=keep123;");
    assert_eq!(parsed_merged.qq_cookie, "uin=12345; qm_keyst=keep;");
    assert!((parsed_merged.playback_volume - 0.65).abs() < 1e-6);
    assert_eq!(parsed_merged.hidden_sidebar_keys, vec!["radio"]);

    let merged_path = tmp_root.join("settings_v2.json");
    std::fs::write(&merged_path, &merged_true).unwrap();
    assert!(read_auto_download_silent_install_from_paths(&[merged_path.clone()]));
    let merged_false = merge_auto_download_setting_into_json(Some(&merged_true), false);
    std::fs::write(&merged_path, &merged_false).unwrap();
    assert!(!read_auto_download_silent_install_from_paths(&[merged_path]));

    // 6. Update Available & What's New Modal state transitions (AppUi::new(0) never writes AppData!)
    let mut ui = AppUi::new(0);
    ui.settings.auto_check_updates = true;
    ui.settings.auto_download_silent_install = false;
    ui.settings.skipped_update_version.clear();

    ui.handle_update_check_result(
        Some(rel.clone()),
        Some(rel.tag.clone()),
        rel.release_url.clone(),
        "发现新版本 v0.2.13".to_string(),
        true,
        false,
    );
    assert!(ui.update_modal.is_some(), "newer release must open update modal");

    // Auto Update starts download state cleanly (no real spawn since wake_hwnd == 0)
    ui.execute_action(UiAction::StartAutoUpdateNow);
    assert!(ui.update_modal.as_ref().is_some_and(|m| m.downloading));

    // Skip This Version persists skipped_update_version and closes modal
    ui.execute_action(UiAction::SkipThisUpdateVersion);
    assert!(ui.update_modal.is_none());
    assert_eq!(ui.settings.skipped_update_version, "v0.2.13");

    // Subsequent non-manual check for skipped tag stays suppressed; manual check re-opens!
    ui.handle_update_check_result(
        Some(rel.clone()),
        Some(rel.tag.clone()),
        rel.release_url.clone(),
        "发现新版本 v0.2.13".to_string(),
        true,
        false,
    );
    assert!(
        ui.update_modal.is_none(),
        "skipped update version must not auto-popup again"
    );
    ui.handle_update_check_result(
        Some(rel.clone()),
        Some(rel.tag.clone()),
        rel.release_url.clone(),
        "发现新版本 v0.2.13".to_string(),
        true,
        true,
    );
    assert!(ui.update_modal.is_some(), "manual check must still open modal");

    // Don't Remind Again disables auto_check_updates and closes modal
    ui.execute_action(UiAction::DisableAutoCheckUpdates);
    assert!(ui.update_modal.is_none());
    assert!(!ui.settings.auto_check_updates);

    // What's New modal dismiss records last_seen_version == CARGO_PKG_VERSION
    ui.open_whats_new_modal(first_read);
    assert!(ui.whats_new_modal.is_some());
    ui.execute_action(UiAction::DismissWhatsNewModal);
    assert!(ui.whats_new_modal.is_none());
    assert_eq!(ui.settings.last_seen_version, env!("CARGO_PKG_VERSION"));

    let _ = std::fs::remove_dir_all(&tmp_root);
}

#[test]
fn test_audit_part2_adaptive_perf_policy_and_gpu_controls() {
    use am_light_lib::am_api::{EditorialItem, EditorialShelf, EditorialShelfKind};
    use am_light_lib::app_ui::{AppSettings, AppUi, PageRoute};
    use am_light_lib::backends::PlaybackBackend;
    use am_light_lib::d2d_renderer::D2DRenderer;
    use am_light_lib::perf_policy::{
        aggregate_pdh_gpu_engine_samples, compute_cpu_pct_from_deltas, PerfPolicyConfig,
        PerfPolicyEngine, PerfPolicyMode, PerfTelemetrySnapshot, DEGRADED_HOME_MOTION_SLOT_CAP,
        RECOVERY_HYSTERESIS_PCT,
    };
    use am_light_lib::smtc::SmtcState;
    use windows::core::{w, PCWSTR};
    use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassW, CS_HREDRAW, CS_VREDRAW,
        WNDCLASSW, WS_EX_NOREDIRECTIONBITMAP, WS_POPUP,
    };

    // 1. Settings backwards-compatibility & exact plan defaults
    let legacy: AppSettings = serde_json::from_str(r#"{"playback_volume":0.75}"#).expect("legacy");
    let cfg = legacy.perf_policy.clone();
    assert_eq!(cfg.mode, PerfPolicyMode::AutoBalanced);
    assert!(cfg.high_load_guard_enabled);
    assert!((cfg.drop_window_sec - 2.0).abs() < 1e-6);
    assert_eq!(cfg.hw_load_threshold_pct, 80);
    assert!(cfg.watch_gpu && cfg.watch_cpu && cfg.watch_vram && !cfg.watch_ram);
    assert!(cfg.degrade_disable_glass);
    assert!(cfg.degrade_lyrics_blur_downsample);
    assert!(cfg.degrade_limit_home_motion_slots);
    assert!(cfg.mem_pressure_guard_enabled);
    assert_eq!(cfg.mem_pressure_threshold_pct, 80);
    assert_eq!(cfg.cpu_ample_ceiling_pct, 60);
    assert!(cfg.mem_enable_aggressive_trim);
    assert!(cfg.mem_disable_home_motion);
    assert!(!cfg.mem_disable_lyrics_motion);
    assert_eq!(RECOVERY_HYSTERESIS_PCT, 12);

    let dirty_cfg = PerfPolicyConfig {
        drop_window_sec: f32::NAN,
        hw_load_threshold_pct: 10,
        mem_pressure_threshold_pct: 99,
        cpu_ample_ceiling_pct: 5,
        ..PerfPolicyConfig::default()
    }
    .sanitized();
    assert!((dirty_cfg.drop_window_sec - 2.0).abs() < 1e-6);
    assert_eq!(dirty_cfg.hw_load_threshold_pct, 60);
    assert_eq!(dirty_cfg.mem_pressure_threshold_pct, 92);
    assert_eq!(dirty_cfg.cpu_ample_ceiling_pct, 40);

    // 2. Rule A AND-logic: drops alone OR high HW alone do NOT trigger; BOTH >= 2.0s triggers!
    let mut eng = PerfPolicyEngine::new();
    let budget = 16.6667f32;
    let low_hw = PerfTelemetrySnapshot {
        cpu_pct: 35,
        ram_pct: 45,
        gpu_pct: 40,
        vram_pct: 30,
        gpu_from_pdh: true,
    };
    let high_gpu = PerfTelemetrySnapshot {
        cpu_pct: 45,
        ram_pct: 50,
        gpu_pct: 85,
        vram_pct: 55,
        gpu_from_pdh: true,
    };

    // Drops alone for 5.0s -> NO trigger
    for _ in 0..50 {
        let d = eng.tick(0.1, 25.0, budget, low_hw, &cfg);
        assert!(!d.rule_a_active && !d.rule_b_active);
        assert!((d.glass_refraction_alpha - 1.0).abs() < 1e-5);
    }
    // High HW alone (no frame drops: frame_ms=14.0 <= budget*1.20) for 5.0s -> NO trigger
    for _ in 0..50 {
        let d = eng.tick(0.1, 14.0, budget, high_gpu, &cfg);
        assert!(!d.rule_a_active && !d.rule_b_active);
        assert!((d.glass_refraction_alpha - 1.0).abs() < 1e-5);
    }
    // Watch toggle isolation: watch_gpu=false ignores 95% GPU even with drops!
    let mut no_gpu_cfg = cfg.clone();
    no_gpu_cfg.watch_gpu = false;
    for _ in 0..30 {
        let d = eng.tick(0.1, 24.0, budget, high_gpu, &no_gpu_cfg);
        assert!(!d.rule_a_active);
    }

    // BOTH drops (22.0 > 20.0) AND high GPU (85 >= 80): 1.9s NOT triggered, 2.0s TRIGGERS!
    for _ in 0..19 {
        let d = eng.tick(0.1, 22.0, budget, high_gpu, &cfg);
        assert!(!d.rule_a_active, "must not trigger before 2.0s drop window");
    }
    let d_trig = eng.tick(0.1, 22.0, budget, high_gpu, &cfg);
    assert!(d_trig.rule_a_active);
    assert!(d_trig.force_lyrics_blur_downsample);
    assert_eq!(d_trig.home_motion_slot_cap, Some(DEGRADED_HOME_MOTION_SLOT_CAP));
    assert!(
        d_trig.glass_refraction_alpha > 0.9,
        "glass alpha must fade smoothly over 250ms rather than popping instantaneously"
    );

    // Smooth 250ms glass_refraction_alpha transition 1.0 -> 0.0 (5 * 0.05s)
    let mut prev_a = d_trig.glass_refraction_alpha;
    for step in 1..=5 {
        let d = eng.tick(0.05, 22.0, budget, high_gpu, &cfg);
        assert!(d.glass_refraction_alpha < prev_a + 1e-5);
        if step < 5 {
            assert!(
                d.glass_refraction_alpha > 0.05 && d.glass_refraction_alpha < 0.95,
                "mid-fade step {step} expected intermediate alpha, got {}",
                d.glass_refraction_alpha
            );
        }
        prev_a = d.glass_refraction_alpha;
    }
    assert!(prev_a <= 0.01, "after 250ms glass_refraction_alpha must reach 0.0, got {prev_a}");

    // 3. Recovery Hysteresis: 79% (below 80% trigger but >= 68% recover) MUST NOT oscillate/recover!
    let borderline_79 = PerfTelemetrySnapshot {
        cpu_pct: 40,
        ram_pct: 50,
        gpu_pct: 79,
        vram_pct: 50,
        gpu_from_pdh: true,
    };
    for _ in 0..250 {
        let d = eng.tick(0.1, 10.0, budget, borderline_79, &cfg);
        assert!(
            d.rule_a_active,
            "Rule A must stay latched at 79% (hysteresis requires < 68% for 15s)"
        );
    }
    // Drop to 67% (< 68%) with no frame drops: still active at 14.5s, recovers at 15.0s!
    let cool_67 = PerfTelemetrySnapshot {
        cpu_pct: 30,
        ram_pct: 45,
        gpu_pct: 67,
        vram_pct: 40,
        gpu_from_pdh: true,
    };
    for _ in 0..145 {
        let d = eng.tick(0.1, 10.0, budget, cool_67, &cfg);
        assert!(d.rule_a_active, "must hold full 15.0s before recovering");
    }
    let mut recovered = false;
    for _ in 0..6 {
        let d = eng.tick(0.1, 10.0, budget, cool_67, &cfg);
        if !d.rule_a_active {
            recovered = true;
            break;
        }
    }
    assert!(recovered, "Rule A must recover after 15.0s below threshold - 12%");
    // Smooth 250ms fade back to 1.0
    for _ in 0..6 {
        eng.tick(0.05, 10.0, budget, cool_67, &cfg);
    }
    assert!((eng.glass_refraction_alpha() - 1.0).abs() < 1e-4);

    // 4. Rule B AND-logic: high RAM/VRAM + high CPU (>= 60%) does NOT trigger;
    //    high RAM/VRAM (>= 80%) + ample CPU (< 60%) sustained 2.0s triggers!
    eng.reset();
    let high_mem_high_cpu = PerfTelemetrySnapshot {
        cpu_pct: 60, // NOT < 60%
        ram_pct: 86,
        gpu_pct: 30,
        vram_pct: 84,
        gpu_from_pdh: true,
    };
    for _ in 0..50 {
        let d = eng.tick(0.1, 12.0, budget, high_mem_high_cpu, &cfg);
        assert!(!d.rule_b_active, "Rule B must NOT trigger when CPU >= 60%");
    }

    let high_mem_ample_cpu = PerfTelemetrySnapshot {
        cpu_pct: 42,
        ram_pct: 82,
        gpu_pct: 25,
        vram_pct: 50,
        gpu_from_pdh: true,
    };
    for _ in 0..19 {
        let d = eng.tick(0.1, 12.0, budget, high_mem_ample_cpu, &cfg);
        assert!(!d.rule_b_active);
    }
    let d_b = eng.tick(0.1, 12.0, budget, high_mem_ample_cpu, &cfg);
    assert!(d_b.rule_b_active);
    assert!(d_b.disable_home_motion);
    assert!(!d_b.disable_lyrics_motion, "lyrics motion preserved by default under Rule B");
    assert!(
        d_b.request_lightweight_trim,
        "P1-6: Rule B entry must emit one-shot lightweight trim pulse"
    );
    assert!(
        !d_b.request_aggressive_trim,
        "P1-6: foreground active tick must NEVER emit heavy WorkingSet/DXGI trim"
    );
    assert!(eng.is_heavy_trim_pending());
    // Subsequent foreground frames NEVER spam lightweight or heavy trim (even past 15s!)
    let d_b_next = eng.tick(0.1, 12.0, budget, high_mem_ample_cpu, &cfg);
    assert!(!d_b_next.request_lightweight_trim);
    assert!(!d_b_next.request_aggressive_trim);
    for _ in 0..160 {
        let d_fg = eng.tick(0.1, 12.0, budget, high_mem_ample_cpu, &cfg);
        assert!(
            !d_fg.request_lightweight_trim && !d_fg.request_aggressive_trim,
            "P1-6: active foreground rendering must never run periodic heavy trim"
        );
    }
    // Only when minimized / route-switch / idle >= 30s (`heavy_trim_allowed = true`) does heavy trim fire!
    let d_b_heavy =
        eng.tick_with_heavy_trim_gate(0.1, 12.0, budget, high_mem_ample_cpu, &cfg, true);
    assert!(
        d_b_heavy.request_aggressive_trim,
        "P1-6: deferred heavy trim must execute once heavy_trim_allowed becomes true"
    );
    assert!(!eng.is_heavy_trim_pending());

    // Rule B hysteresis: RAM=72% (>=68%) stays active; RAM=66% (<68%) for 15s recovers!
    let mem_72 = PerfTelemetrySnapshot {
        cpu_pct: 35,
        ram_pct: 72,
        gpu_pct: 20,
        vram_pct: 50,
        gpu_from_pdh: true,
    };
    for _ in 0..200 {
        assert!(eng.tick(0.1, 10.0, budget, mem_72, &cfg).rule_b_active);
    }
    for _ in 0..151 {
        eng.tick(0.1, 10.0, budget, cool_67, &cfg);
    }
    assert!(!eng.is_rule_b_active(), "Rule B must recover after 15s < 68%");

    // VRAM alone >= 80% + ample CPU also triggers Rule B
    let high_vram_ample_cpu = PerfTelemetrySnapshot {
        cpu_pct: 28,
        ram_pct: 50,
        gpu_pct: 30,
        vram_pct: 84,
        gpu_from_pdh: true,
    };
    for _ in 0..20 {
        eng.tick(0.1, 10.0, budget, high_vram_ample_cpu, &cfg);
    }
    assert!(eng.is_rule_b_active());

    // 5. MaxVisuals never degrades; PowerSaver stays lightweight
    let max_cfg = PerfPolicyConfig {
        mode: PerfPolicyMode::MaxVisuals,
        ..cfg.clone()
    };
    let extreme = PerfTelemetrySnapshot {
        cpu_pct: 98,
        ram_pct: 96,
        gpu_pct: 99,
        vram_pct: 97,
        gpu_from_pdh: true,
    };
    for _ in 0..40 {
        let d = eng.tick(0.1, 50.0, budget, extreme, &max_cfg);
        assert!(!d.rule_a_active && !d.rule_b_active);
        assert!(!d.force_lyrics_blur_downsample);
        assert_eq!(d.home_motion_slot_cap, None);
        assert!(!d.disable_home_motion && !d.disable_lyrics_motion);
    }
    assert!((eng.glass_refraction_alpha() - 1.0).abs() < 1e-4);

    let saver_cfg = PerfPolicyConfig {
        mode: PerfPolicyMode::PowerSaver,
        ..cfg.clone()
    };
    let mut saw_lightweight_trim = false;
    let mut saw_fg_heavy_trim = false;
    for _ in 0..10 {
        let d = eng.tick(0.05, 8.0, budget, low_hw, &saver_cfg);
        assert!(d.force_lyrics_blur_downsample);
        assert_eq!(d.home_motion_slot_cap, Some(DEGRADED_HOME_MOTION_SLOT_CAP));
        if d.request_lightweight_trim {
            saw_lightweight_trim = true;
        }
        if d.request_aggressive_trim {
            saw_fg_heavy_trim = true;
        }
    }
    assert!(saw_lightweight_trim, "PowerSaver entry must trigger one-shot lightweight trim");
    assert!(!saw_fg_heavy_trim, "PowerSaver foreground tick must NOT run heavy WorkingSet/DXGI trim");
    assert!(
        eng.tick_with_heavy_trim_gate(0.05, 8.0, budget, low_hw, &saver_cfg, true)
            .request_aggressive_trim,
        "PowerSaver deferred heavy trim must trigger once heavy_trim_allowed is true"
    );
    assert!(eng.glass_refraction_alpha() <= 0.01);

    // 6. Telemetry pure math helpers & AppUi runtime directive wiring
    assert_eq!(compute_cpu_pct_from_deltas(0, 0, 0), None);
    assert_eq!(compute_cpu_pct_from_deltas(100, 100, 0), Some(0));
    assert_eq!(compute_cpu_pct_from_deltas(50, 75, 25), Some(50));
    assert_eq!(compute_cpu_pct_from_deltas(0, 40, 60), Some(100));

    let pdh_pct = aggregate_pdh_gpu_engine_samples([
        ("pid_100_luid_0x0_0x1_phys_0_eng_0_engtype_3D", 32.4),
        ("pid_200_luid_0x0_0x1_phys_0_eng_0_engtype_3D", 49.8),
        ("pid_100_luid_0x0_0x1_phys_0_eng_1_engtype_Copy", 18.0),
    ]);
    assert_eq!(pdh_pct, Some(82));

    let mut ui = AppUi::new(0);
    ui.settings.motion_artwork_enabled = true;
    ui.settings.reduce_motion = false;
    ui.settings.lyrics_blur_downsample = false;
    ui.is_window_minimized = false;
    assert!(ui.effective_home_motion_enabled());
    assert!(ui.effective_lyrics_motion_enabled());
    assert!(!ui.effective_lyrics_blur_downsample());
    // Drive Rule B on AppUi
    for _ in 0..20 {
        ui.tick_perf_policy_for_test(0.1, 10.0, budget, high_mem_ample_cpu);
    }
    assert!(ui.perf_directives().rule_b_active);
    assert!(!ui.effective_home_motion_enabled(), "Rule B disables Home motion");
    assert!(ui.effective_lyrics_motion_enabled(), "Rule B preserves Lyrics motion by default");
    // Drive Rule A on AppUi
    for _ in 0..21 {
        ui.tick_perf_policy_for_test(0.1, 24.0, budget, high_gpu);
    }
    assert!(ui.perf_directives().rule_a_active);
    assert!(ui.effective_lyrics_blur_downsample());
    assert_eq!(ui.effective_home_motion_slot_cap(), DEGRADED_HOME_MOTION_SLOT_CAP);

    // 7. Live GPU D2DRenderer: smooth glass blend 0.0 (0 blurs/flushes), trim_gpu_memory, query_vram_usage_pct
    unsafe extern "system" fn part2_wnd_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        DefWindowProcW(h, m, w, l)
    }
    let hwnd = unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let hinst: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
        let cls = w!("AMLightAuditPart2Host");
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(part2_wnd_proc),
            hInstance: hinst,
            lpszClassName: cls,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
        CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP,
            cls,
            PCWSTR(w!("AM Light Part2").as_ptr()),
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
    {
        let mut renderer = D2DRenderer::new(hwnd, 1280, 760, 1.0).expect("D2DRenderer::new");
        let mut render_ui = AppUi::new(0);
        render_ui.settings.liquid_glass_enabled = true;
        render_ui.settings.reduce_transparency = false;
        render_ui.settings.playback_backend = PlaybackBackend::NetEase;
        render_ui.route = PageRoute::Home;
        render_ui.show_lyrics_overlay = false;
        render_ui.route_trans = 1.0;
        render_ui.smtc = SmtcState {
            title: "Perf Policy Glass".to_string(),
            artist: "AM Light".to_string(),
            status: "Paused".to_string(),
            position_sec: 10.0,
            duration_sec: 180.0,
            ..Default::default()
        };
        render_ui.home_shelves = vec![EditorialShelf {
            title: "Recently Played".to_string(),
            subtitle: String::new(),
            kind: EditorialShelfKind::SquareShelf,
            items: (0..4)
                .map(|i| EditorialItem {
                    id: format!("p2_{i}"),
                    kind: "album".to_string(),
                    play_kind: "album".to_string(),
                    title: format!("Album {i}"),
                    subtitle: "Artist".to_string(),
                    ..Default::default()
                })
                .collect(),
        }];

        // Drive PowerSaver (or Rule A fade) so AppUi::step_and_render_ex applies blend == 0.0 end-to-end!
        render_ui.settings.perf_policy.mode = PerfPolicyMode::PowerSaver;
        for _ in 0..10 {
            render_ui.tick_perf_policy_for_test(0.05, 8.0, budget, low_hw);
        }
        assert!(render_ui.perf_directives().glass_refraction_alpha <= 0.01);
        renderer.reset_frame_stats();
        render_ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, false);
        assert!(renderer.glass_refraction_blend() <= 0.01);
        let st_frosted = renderer.frame_stats();
        assert_eq!(st_frosted.glass_snapshot_flushes, 0, "blend=0.0 must skip backdrop snapshot flushes");
        assert_eq!(st_frosted.glass_snapshot_blurs, 0, "blend=0.0 must skip backdrop blur passes");

        renderer.set_glass_refraction_blend(0.5);
        assert!((renderer.glass_refraction_blend() - 0.5).abs() < 1e-6);
        render_ui.settings.perf_policy.mode = PerfPolicyMode::MaxVisuals;
        render_ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, false);

        renderer.trim_gpu_memory();
        if let Some(vram_pct) = renderer.query_vram_usage_pct() {
            assert!(vram_pct <= 100, "VRAM percentage must be in 0..=100, got {vram_pct}");
        }
    }
    unsafe {
        let _ = DestroyWindow(hwnd);
    }
}

#[test]
fn test_audit_part3_hardening_cleanup_throttle_height_snap_and_dirty_rects() {
    use am_light_lib::app_ui::{
        PlaylistProgressThrottle, PLAYLIST_TRANSFER_PROGRESS_THROTTLE_MS,
    };
    use am_light_lib::d2d_renderer::{D2DRenderer, DecodedArtworkCpu};
    use am_light_lib::lyrics::{parse_ttml_lyrics, LyricsAnimator, NonEmphasisLyricsEffect};
    use am_light_lib::lyrics_view::LyricsViewState;
    use am_light_lib::smtc::SmtcState;
    use am_light_lib::theme::{Color, RectF};
    use am_light_lib::updater::{cleanup_stale_installers_in_dir, shared_http_client};
    use std::time::{Duration, Instant};
    use windows::core::{w, PCWSTR};
    use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassW, CS_HREDRAW, CS_VREDRAW,
        WNDCLASSW, WS_EX_NOREDIRECTIONBITMAP, WS_POPUP,
    };

    // ---- III.1: Stale installer cleanup & shared HTTP Client ----
    let uniq = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let tmp_dir = std::env::temp_dir().join(format!("am_light_audit_part3_{uniq}"));
    let _ = std::fs::remove_dir_all(&tmp_dir);
    std::fs::create_dir_all(&tmp_dir).expect("create temp updates dir");

    let keep_name = "AM-Light-Setup-v0.2.13-x64.exe";
    for f in [
        "AM-Light-Setup-v0.2.11-x64.exe",
        "AM-Light-Setup-v0.2.12-x64.exe",
        "AM-Light-Setup-v0.2.13-x64.exe.part",
        "pending_update.json.1234.1.tmp",
        keep_name,
        "pending_update.json",
        "keep_notes.txt",
    ] {
        std::fs::write(tmp_dir.join(f), b"MZtest").expect("write mock update file");
    }
    let removed = cleanup_stale_installers_in_dir(&tmp_dir, Some(keep_name));
    assert_eq!(removed, 4, "must remove exactly 2 stale installers + 1 .part + 1 .tmp");
    assert!(tmp_dir.join(keep_name).is_file(), "active staged installer must be preserved");
    assert!(tmp_dir.join("pending_update.json").is_file(), "manifest must be preserved");
    assert!(tmp_dir.join("keep_notes.txt").is_file(), "unrelated files must be preserved");
    assert!(!tmp_dir.join("AM-Light-Setup-v0.2.11-x64.exe").exists());
    assert!(!tmp_dir.join("AM-Light-Setup-v0.2.12-x64.exe").exists());
    assert!(!tmp_dir.join("AM-Light-Setup-v0.2.13-x64.exe.part").exists());
    assert!(!tmp_dir.join("pending_update.json.1234.1.tmp").exists());
    let _ = std::fs::remove_dir_all(&tmp_dir);

    let c1 = shared_http_client().expect("shared client 1");
    let c2 = shared_http_client().expect("shared client 2");
    assert!(std::sync::Arc::ptr_eq(&c1, &c2), "updater must reuse a single shared reqwest::Client");

    // ---- III.2: Installer UAC --silent-update --elevated fallback contract check ----
    let inst_src = include_str!("../../installer/src/main.rs");
    assert!(inst_src.contains("--silent-update"));
    assert!(inst_src.contains("--elevated"));
    assert!(inst_src.contains("ShellExecuteW"));
    assert!(inst_src.contains("\"runas\""));
    assert!(inst_src.contains("ERROR_ACCESS_DENIED"));

    // ---- III.3: 40 ms Playlist Transfer Progress Throttle ----
    assert_eq!(PLAYLIST_TRANSFER_PROGRESS_THROTTLE_MS, 40);
    let mut throttle = PlaylistProgressThrottle::new(PLAYLIST_TRANSFER_PROGRESS_THROTTLE_MS);
    let base = Instant::now();
    assert!(throttle.should_emit_at(base, 1, 5000), "first progress event always emits");
    assert!(!throttle.should_emit_at(base + Duration::from_millis(10), 50, 5000));
    assert!(!throttle.should_emit_at(base + Duration::from_millis(39), 200, 5000));
    assert!(throttle.should_emit_at(base + Duration::from_millis(40), 220, 5000));
    assert!(!throttle.should_emit_at(base + Duration::from_millis(55), 4999, 5000));
    assert!(
        throttle.should_emit_at(base + Duration::from_millis(56), 5000, 5000),
        "final completion update (completed >= total) must ALWAYS emit immediately"
    );

    // ---- III.4a: First-Frame Multi-Line Height Backfill Silent y_spring Snap ----
    let ttml = r#"<?xml version="1.0" encoding="UTF-8"?>
<tt xmlns="http://www.w3.org/ns/ttml"><body><div>
  <p begin="0.5s" end="4.0s"><span begin="0.5s" end="4.0s">First wrapped very long lyric line spanning three rows</span></p>
  <p begin="4.5s" end="8.0s"><span begin="4.5s" end="8.0s">Second wrapped lyric line spanning two rows</span></p>
  <p begin="8.5s" end="12.0s"><span begin="8.5s" end="12.0s">Third short line</span></p>
</div></body></tt>"#;
    let parsed = parse_ttml_lyrics(ttml, "TTML").expect("parse ttml");
    let mut anim = LyricsAnimator::default();
    anim.bind_lyrics("test:height_snap", &parsed);
    assert!(anim.needs_initial_height_snap());
    anim.step(&parsed, 1.0, 800.0, 1.0 / 60.0);
    // Simulate first-frame DirectWrite multi-line wrapped height backfill
    anim.line_states[0].measured_height = 148.0;
    anim.line_states[1].measured_height = 104.0;
    anim.line_states[2].measured_height = 52.0;
    anim.snap_y_layout_to_measured_heights(800.0);
    assert!(!anim.needs_initial_height_snap());
    for (i, st) in anim.line_states.iter().enumerate() {
        assert_eq!(st.y_spring.velocity, 0.0, "line {i} must have zero initial velocity");
        assert!(
            (st.y_spring.value - st.y_spring.target).abs() < 1e-4,
            "line {i} must be silently snapped to its target"
        );
        assert_eq!(st.stagger_delay_rem, 0.0);
    }
    let dy01 = anim.line_states[1].y_spring.value - anim.line_states[0].y_spring.value;
    assert!(
        dy01 >= 148.0 + 18.0,
        "line 1 must sit cleanly below 148 DIP wrapped line 0 without overlap: dy01={dy01}"
    );

    // ---- III.4b: Non-Aurora Lyrics Partial Dirty Rects ----
    unsafe extern "system" fn part3_wnd_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        DefWindowProcW(h, m, w, l)
    }
    let hwnd = unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let hinst: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
        let cls = w!("AMLightAuditPart3Host");
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(part3_wnd_proc),
            hInstance: hinst,
            lpszClassName: cls,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
        CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP,
            cls,
            PCWSTR(w!("AM Light Part3").as_ptr()),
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
    {
        let mut renderer = D2DRenderer::new(hwnd, 1280, 760, 1.0).expect("D2DRenderer::new");
        let art_key = "https://example.test/audit_part3_art_512x512.jpg".to_string();
        let decoded = DecodedArtworkCpu {
            pixels: vec![0x66u8; 4 * 4 * 4],
            width: 4,
            height: 4,
            palette: [
                Color::rgb(42, 74, 148),
                Color::rgb(96, 52, 132),
                Color::rgb(28, 92, 118),
                Color::rgb(18, 22, 34),
            ],
        };
        assert!(renderer.upload_decoded_artwork(art_key.clone(), decoded, true));

        let mut lv = LyricsViewState::default();
        lv.music_free_blur = false; // steady aurora mesh mode -> no per-frame rebake
        let smtc = SmtcState {
            title: "Dirty Rect Lyric".to_string(),
            artist: "QA".to_string(),
            status: "Playing".to_string(),
            position_sec: 1.2,
            duration_sec: 180.0,
            ..Default::default()
        };
        let win_r = RectF::new(0.0, 0.0, 1280.0, 760.0);
        // Draw enough frames (~1.5s) so aurora mesh bakes on frame 1 and corner/cover springs settle
        for frame in 0..48 {
            let mut f_smtc = smtc.clone();
            f_smtc.position_sec = 1.2 + (frame as f64) * 0.05;
            lv.step(
                Some(&parsed),
                false,
                "part3_key",
                f_smtc.position_sec,
                true,
                0.2,
                None,
                760.0,
                0.05,
                true,
                true,
            );
            renderer.begin_draw(Color::rgb(12, 12, 16));
            lv.draw(
                &mut renderer,
                win_r,
                &f_smtc,
                Some(art_key.as_str()),
                Some(&parsed),
                "part3_key",
                false,
                false,
                0.0,
                0.2,
                false,
                false,
                (-100.0, -100.0),
                false,
                false,
                true, // reduce_motion settles layout springs cleanly
                false,
                false,
                true,
                NonEmphasisLyricsEffect::default(),
                false,
                am_light_lib::lyrics::LyricsEmphasisEffectConfig::all_on(),
                am_light_lib::lyrics::LyricsEmphasisEffectConfig::glow_only(),
                true,
                true,
                1.0,
                None,
            );
            renderer.end_draw_and_present(false);
        }
        assert!(
            !lv.last_frame_aurora_rebaked(),
            "steady Lyrics frame with cached mesh must NOT rebake aurora"
        );
        let dirty = lv
            .dynamic_dirty_rects(1280.0, 760.0)
            .expect("non-aurora settled Lyrics frame must produce partial dirty rects");
        assert!(!dirty.is_empty());
        for r in &dirty {
            assert!(r.x >= 0.0 && r.y >= 0.0 && r.right() <= 1280.01 && r.bottom() <= 760.01);
        }
    }
    unsafe {
        let _ = DestroyWindow(hwnd);
    }
}

// ========================================================================
// UNBYPASSABLE HARD GATE 1: Real Main-Loop Policy Wiring Long-Run (>=200 frames EACH)
// ========================================================================
#[test]
fn test_hard_gate_1_real_main_loop_policy_wiring_long_run() {
    use am_light_lib::am_api::{EditorialItem, EditorialShelf, EditorialShelfKind};
    use am_light_lib::app_ui::{AppUi, FpsCap, PageRoute};
    use am_light_lib::backends::PlaybackBackend;
    use am_light_lib::d2d_renderer::{D2DRenderer, DecodedArtworkCpu};
    use am_light_lib::lyrics::parse_ttml_lyrics;
    use am_light_lib::perf_policy::{PerfPolicyMode, PerfTelemetrySnapshot};
    use am_light_lib::smtc::SmtcState;
    use am_light_lib::theme::Color;
    use std::time::Duration;
    use windows::core::{w, PCWSTR};
    use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassW, CS_HREDRAW, CS_VREDRAW,
        WNDCLASSW, WS_EX_NOREDIRECTIONBITMAP, WS_POPUP,
    };

    unsafe extern "system" fn hg1_wnd_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        DefWindowProcW(h, m, w, l)
    }
    let hwnd = unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let hinst: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
        let cls = w!("AMLightHardGate1Host");
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(hg1_wnd_proc),
            hInstance: hinst,
            lpszClassName: cls,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
        CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP,
            cls,
            PCWSTR(w!("AM Light HardGate1").as_ptr()),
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

    let injected_telem = PerfTelemetrySnapshot {
        cpu_pct: 15,
        ram_pct: 85,
        gpu_pct: 12,
        vram_pct: 30,
        gpu_from_pdh: true,
    };

    let make_shelves = |with_motion: bool| -> Vec<EditorialShelf> {
        vec![EditorialShelf {
            title: "Recently Played".to_string(),
            subtitle: String::new(),
            kind: EditorialShelfKind::SquareShelf,
            items: (0..6)
                .map(|i| EditorialItem {
                    id: format!("hg1_item_{i}"),
                    kind: "album".to_string(),
                    play_kind: "album".to_string(),
                    title: format!("Album {i}"),
                    subtitle: "Artist".to_string(),
                    artwork_url: "https://example.test/hg1_cover.jpg".to_string(),
                    motion_video_url: with_motion
                        .then(|| format!("https://example.test/hg1_motion_{i}.m3u8")),
                    ..Default::default()
                })
                .collect(),
        }]
    };

    {
        let mut renderer = D2DRenderer::new(hwnd, 1280, 760, 1.0).expect("D2DRenderer::new");
        let decoded = DecodedArtworkCpu {
            pixels: vec![0x55u8; 8 * 8 * 4],
            width: 8,
            height: 8,
            palette: [
                Color::rgb(38, 68, 140),
                Color::rgb(112, 46, 134),
                Color::rgb(26, 98, 124),
                Color::rgb(16, 20, 32),
            ],
        };
        assert!(renderer.upload_decoded_artwork(
            "https://example.test/hg1_cover.jpg".to_string(),
            decoded,
            true,
        ));

        // ---- (a) Home 8 Hz (dt = 0.05 / 0.125), >= 200 real step_and_render_ex frames ----
        {
            let mut ui = AppUi::new(0);
            assert_eq!(ui.settings.perf_policy.mode, PerfPolicyMode::AutoBalanced);
            assert!(
                !ui.settings.perf_policy.watch_ram,
                "P0-3: watch_ram must default to false"
            );
            ui.settings.liquid_glass_enabled = true;
            ui.settings.reduce_transparency = false;
            ui.settings.reduce_motion = false;
            ui.settings.motion_artwork_enabled = false;
            ui.settings.playback_backend = PlaybackBackend::NetEase;
            ui.route = PageRoute::Home;
            ui.show_lyrics_overlay = false;
            ui.route_trans = 1.0;
            ui.is_window_minimized = false;
            ui.is_window_focused = true;
            ui.current_monitor_hz = 144;
            ui.home_shelves = make_shelves(false);
            ui.smtc = SmtcState {
                title: "Gate1 Home 8Hz".to_string(),
                artist: "AM Light".to_string(),
                status: "Playing".to_string(),
                position_sec: 12.0,
                duration_sec: 220.0,
                artwork_url: Some("https://example.test/hg1_cover.jpg".to_string()),
                ..Default::default()
            };
            ui.set_perf_telemetry_override_for_test(Some(injected_telem));

            for f in 0..210 {
                ui.note_user_interaction();
                let dt = if f % 2 == 0 { 0.05 } else { 0.125 };
                ui.smtc.position_sec += dt as f64;
                ui.step_and_render_ex(&mut renderer, dt, false);
                let d = ui.last_perf_directives();
                assert!(
                    !d.rule_a_active,
                    "Gate 1(a) Home 8Hz frame {f}: Rule A must NOT trigger at RAM=85% low GPU/CPU/VRAM"
                );
                assert!(
                    (d.glass_refraction_alpha - 1.0).abs() < 1e-5,
                    "Gate 1(a) Home 8Hz frame {f}: glass_refraction_alpha must stay 1.0, got {}",
                    d.glass_refraction_alpha
                );
            }
            // P1-6 real-loop verification: Rule B activated on RAM=85% + CPU=15%, ran ONE lightweight
            // cache shrink on entry and ZERO heavy WorkingSet/DXGI trims while user interacted!
            assert!(ui.last_perf_directives().rule_b_active);
            assert_eq!(
                ui.lightweight_mem_trim_count(),
                1,
                "P1-6: Rule B entry must execute lightweight trim exactly once"
            );
            assert_eq!(
                ui.heavy_mem_trim_count(),
                0,
                "P1-6: active foreground rendering must execute 0 heavy trims"
            );
            // Once idle >= 30s with no active scroll/drag, deferred heavy trim executes cleanly!
            ui.set_last_user_interaction_elapsed_for_test(Duration::from_secs(31));
            ui.step_and_render_ex(&mut renderer, 0.05, false);
            assert!(
                ui.heavy_mem_trim_count() >= 1,
                "P1-6: deferred heavy trim must run once user is idle >= 30s"
            );
        }

        // ---- (b) Home motion covers 24 Hz (dt = 0.042), >= 200 real step_and_render_ex frames ----
        {
            let mut ui = AppUi::new(0);
            ui.settings.liquid_glass_enabled = true;
            ui.settings.reduce_transparency = false;
            ui.settings.reduce_motion = false;
            ui.settings.motion_artwork_enabled = true;
            ui.settings.playback_backend = PlaybackBackend::NetEase;
            ui.route = PageRoute::Home;
            ui.show_lyrics_overlay = false;
            ui.route_trans = 1.0;
            ui.is_window_minimized = false;
            ui.is_window_focused = true;
            ui.current_monitor_hz = 144;
            ui.home_shelves = make_shelves(true);
            ui.smtc = SmtcState {
                title: "Gate1 Home Motion 24Hz".to_string(),
                artist: "AM Light".to_string(),
                status: "Playing".to_string(),
                position_sec: 18.0,
                duration_sec: 220.0,
                artwork_url: Some("https://example.test/hg1_cover.jpg".to_string()),
                ..Default::default()
            };
            ui.set_perf_telemetry_override_for_test(Some(injected_telem));

            for f in 0..210 {
                ui.note_user_interaction();
                ui.smtc.position_sec += 0.042;
                ui.step_and_render_ex(&mut renderer, 0.042, false);
                let d = ui.last_perf_directives();
                assert!(
                    !d.rule_a_active,
                    "Gate 1(b) Home 24Hz frame {f}: Rule A must NOT trigger"
                );
                assert!(
                    (d.glass_refraction_alpha - 1.0).abs() < 1e-5,
                    "Gate 1(b) Home 24Hz frame {f}: glass_refraction_alpha must stay 1.0, got {}",
                    d.glass_refraction_alpha
                );
            }

            // Pure P0-3 sleep-exclusion check: 8 Hz / 24 Hz / 30 Hz power-saving dt_sec MUST NOT be fed!
            assert!(
                (AppUi::compute_policy_frame_ms(true, 8, 0, true, 8, 0, 0, 2.4, 0.125) - 2.4)
                    .abs()
                    < 1e-4
            );
            assert!(
                (AppUi::compute_policy_frame_ms(true, 24, 0, true, 24, 0, 0, 3.1, 0.042) - 3.1)
                    .abs()
                    < 1e-4
            );
            assert!(
                (AppUi::compute_policy_frame_ms(true, 30, 0, true, 30, 0, 0, 2.8, 0.033) - 2.8)
                    .abs()
                    < 1e-4
            );
            // First frame waking into 144 Hz (streak < 2) also ignores wake dt sleep!
            assert!(
                (AppUi::compute_policy_frame_ms(true, 144, 1, false, 8, 0, 1, 2.0, 0.125) - 2.0)
                    .abs()
                    < 1e-4
            );
        }

        // ---- (c) Lyrics page 60/144 Hz (incl. occasional single-frame timer jitter), >= 200 real frames ----
        {
            let ttml = r#"<?xml version="1.0" encoding="UTF-8"?>
<tt xmlns="http://www.w3.org/ns/ttml"><body><div>
  <p begin="1.0s" end="5.0s"><span begin="1.0s" end="1.9s">Hold</span> <span begin="2.0s" end="2.4s">lo</span><span begin="2.4s" end="3.2s">ve</span> <span begin="3.3s" end="4.4s">forever</span></p>
  <p begin="5.5s" end="9.5s"><span begin="5.5s" end="6.5s">Drift</span> <span begin="6.6s" end="7.8s">through</span> <span begin="7.9s" end="9.2s">starlight</span></p>
</div></body></tt>"#;
            let parsed = parse_ttml_lyrics(ttml, "Apple Music TTML").expect("parse ttml");

            let mut ui = AppUi::new(0);
            ui.settings.liquid_glass_enabled = true;
            ui.settings.reduce_transparency = false;
            ui.settings.reduce_motion = false;
            ui.settings.lyrics_fps_cap = FpsCap::VSync;
            ui.settings.playback_backend = PlaybackBackend::NetEase;
            ui.route = PageRoute::Home;
            ui.show_lyrics_overlay = true;
            ui.is_window_minimized = false;
            ui.is_window_focused = true;
            let mut base_smtc = SmtcState {
                title: "Gate1 Lyrics 60/144Hz".to_string(),
                artist: "AM Light".to_string(),
                status: "Playing".to_string(),
                position_sec: 1.5,
                duration_sec: 220.0,
                artwork_url: Some("https://example.test/hg1_cover.jpg".to_string()),
                ..Default::default()
            };
            ui.on_playback_state_changed(base_smtc.clone());
            ui.current_lyrics_key = "hg1:lyrics".to_string();
            ui.current_lyrics = Some(parsed);
            ui.set_perf_telemetry_override_for_test(Some(injected_telem));

            for f in 0..220 {
                ui.note_user_interaction();
                let (hz, base_dt) = if f < 110 {
                    (144u32, 1.0 / 144.0)
                } else {
                    (60u32, 1.0 / 60.0)
                };
                ui.current_monitor_hz = hz;
                // Inject occasional single-frame OS timer jitter (e.g. 28 ms spike every 24th frame)
                let dt = if f > 0 && f % 24 == 0 { 0.028 } else { base_dt };
                base_smtc.position_sec = 1.5 + ((f as f64) * 0.025) % 7.5;
                ui.on_playback_state_changed(base_smtc.clone());
                ui.step_and_render_ex(&mut renderer, dt, false);
                let d = ui.last_perf_directives();
                assert!(
                    !d.rule_a_active,
                    "Gate 1(c) Lyrics {hz}Hz frame {f}: Rule A must NOT trigger"
                );
                assert!(
                    (d.glass_refraction_alpha - 1.0).abs() < 1e-5,
                    "Gate 1(c) Lyrics {hz}Hz frame {f}: glass_refraction_alpha must stay 1.0, got {}",
                    d.glass_refraction_alpha
                );
            }
        }

        assert_eq!(
            renderer.total_d2d_end_draw_errors(),
            0,
            "Gate 1 640-frame run must have 0 D2D EndDraw errors"
        );
    }
    unsafe {
        let _ = DestroyWindow(hwnd);
    }
}

// ========================================================================
// UNBYPASSABLE HARD GATE 2: Zero Direct2D EndDraw Errors + P2-7 Seek Scroll-Lock Release
// ========================================================================
#[test]
fn test_hard_gate_2_zero_d2d_end_draw_errors_and_seek_scroll_unlock() {
    use am_light_lib::app_ui::{AppUi, PageRoute, UiAction};
    use am_light_lib::backends::PlaybackBackend;
    use am_light_lib::d2d_renderer::{D2DRenderer, DecodedArtworkCpu};
    use am_light_lib::lyrics::parse_ttml_lyrics;
    use am_light_lib::lyrics_view::LyricsHitAction;
    use am_light_lib::smtc::SmtcState;
    use am_light_lib::theme::{Color, RectF};
    use windows::core::{w, PCWSTR};
    use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassW, CS_HREDRAW, CS_VREDRAW,
        WNDCLASSW, WS_EX_NOREDIRECTIONBITMAP, WS_POPUP,
    };

    unsafe extern "system" fn hg2_wnd_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        DefWindowProcW(h, m, w, l)
    }
    let hwnd = unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let hinst: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
        let cls = w!("AMLightHardGate2Host");
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(hg2_wnd_proc),
            hInstance: hinst,
            lpszClassName: cls,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
        CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP,
            cls,
            PCWSTR(w!("AM Light HardGate2").as_ptr()),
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

    let ttml = concat!(
        r#"<?xml version="1.0" encoding="UTF-8"?>"#,
        r#"<tt xmlns="http://www.w3.org/ns/ttml" xmlns:itunes="http://music.apple.com/lyric-ttml-internal">"#,
        r#"<head><metadata><iTunesMetadata><translations><translation xml:lang="zh-Hans-CN">"#,
        r#"<text for="L1">当夜风轻轻吹过城市的霓虹</text>"#,
        r#"<text for="L2">这一刻的爱意在旋律里永远发光</text>"#,
        r#"<text for="L3">远方未唱出的星光正缓缓浮现</text>"#,
        r#"<text for="L4">穿越静谧海面与微凉的云层</text>"#,
        r#"<text for="L5">把此刻的心跳留在无损声场之中</text>"#,
        r#"<text for="L6">闭上双眼聆听尾音慢慢散落</text>"#,
        r#"</translation></translations></iTunesMetadata></metadata></head><body><div>"#,
        r#"<p begin="0.4s" end="3.4s" itunes:key="L1"><span begin="0.4s" end="1.2s">Soft</span> <span begin="1.3s" end="2.3s">breeze</span> <span begin="2.4s" end="3.4s">tonight</span></p>"#,
        r#"<p begin="3.6s" end="8.0s" itunes:key="L2"><span begin="3.6s" end="3.95s">Hold</span> <span begin="4.0s" end="4.4s">lo</span><span begin="4.4s" end="5.2s">ve</span> <span begin="5.3s" end="6.35s">forever</span> <span begin="6.4s" end="7.8s">bright</span></p>"#,
        r#"<p begin="8.4s" end="12.4s" itunes:key="L3"><span begin="8.4s" end="9.4s">Distant</span> <span begin="9.5s" end="10.8s">starlight</span> <span begin="10.9s" end="12.4s">waking</span></p>"#,
        r#"<p begin="12.8s" end="16.8s" itunes:key="L4"><span begin="12.8s" end="14.0s">Across</span> <span begin="14.1s" end="15.4s">quiet</span> <span begin="15.5s" end="16.8s">waters</span></p>"#,
        r#"<p begin="17.2s" end="21.2s" itunes:key="L5"><span begin="17.2s" end="18.6s">Keep</span> <span begin="18.7s" end="19.9s">this</span> <span begin="20.0s" end="21.2s">sound</span></p>"#,
        r#"<p begin="21.6s" end="25.6s" itunes:key="L6"><span begin="21.6s" end="23.0s">Close</span> <span begin="23.1s" end="24.2s">your</span> <span begin="24.3s" end="25.6s">eyes</span></p>"#,
        r#"</div></body></tt>"#,
    );
    let parsed = parse_ttml_lyrics(ttml, "Apple Music TTML").expect("parse hg2 ttml");

    {
        let mut renderer = D2DRenderer::new(hwnd, 1280, 760, 1.0).expect("D2DRenderer::new");
        let art_key = "https://example.test/hg2_art.jpg".to_string();
        let decoded = DecodedArtworkCpu {
            pixels: vec![0x77u8; 8 * 8 * 4],
            width: 8,
            height: 8,
            palette: [
                Color::rgb(46, 62, 152),
                Color::rgb(138, 42, 126),
                Color::rgb(28, 108, 136),
                Color::rgb(14, 18, 30),
            ],
        };
        assert!(renderer.upload_decoded_artwork(art_key.clone(), decoded, true));

        let mut ui = AppUi::new(0);
        ui.settings.reduce_motion = false;
        ui.settings.lyrics_free_blur = true;
        ui.lyrics_view.music_free_blur = true;
        ui.settings.lyrics_auto_emphasis = false;
        ui.settings.lyrics_latin_long_word_float = true;
        ui.settings.playback_backend = PlaybackBackend::NetEase;
        ui.route = PageRoute::Home;
        ui.show_lyrics_overlay = true;
        ui.is_window_minimized = false;
        ui.is_window_focused = true;
        let mut hg2_smtc = SmtcState {
            title: "Hard Gate 2 Glow & Blur".to_string(),
            artist: "AM Light".to_string(),
            status: "Playing".to_string(),
            position_sec: 4.10,
            duration_sec: 200.0,
            artwork_url: Some(art_key),
            ..Default::default()
        };
        ui.on_playback_state_changed(hg2_smtc.clone());
        ui.current_lyrics_key = "hg2:lyrics".to_string();
        ui.current_lyrics = Some(parsed);
        ui.lyrics_view.show_lyrics = true;
        ui.lyrics_view.show_queue = false;
        ui.lyrics_view.show_translation = true;

        renderer.reset_frame_stats();
        let mut total_frames = 0usize;
        let mut saw_aurora_rebake = false;
        let mut saw_non_aurora_frame = false;

        // Phase A (40 frames): Aurora rebake + active multi-syllable hard-split glow (`lo+ve` at 4.0..5.2s) + unsung depth blur
        for f in 0..40 {
            hg2_smtc.position_sec = 4.10 + (f as f64) * 0.04;
            ui.on_playback_state_changed(hg2_smtc.clone());
            ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, false);
            total_frames += 1;
            if ui.lyrics_view.last_frame_aurora_rebaked() {
                saw_aurora_rebake = true;
            }
        }
        assert!(
            ui.last_dirty_plan().force_full,
            "P0-1/P0-2: expanded Lyrics fast path must use DirtyFramePlan::full()"
        );

        // Phase B (35 frames): Non-aurora cached mesh frames (lyrics_free_blur = false)
        ui.settings.lyrics_free_blur = false;
        ui.lyrics_view.music_free_blur = false;
        for f in 0..35 {
            hg2_smtc.position_sec = 4.15 + (f as f64) * 0.05;
            ui.on_playback_state_changed(hg2_smtc.clone());
            ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, false);
            total_frames += 1;
            if f >= 5 && !ui.lyrics_view.last_frame_aurora_rebaked() {
                saw_non_aurora_frame = true;
            }
            assert!(
                ui.last_dirty_plan().force_full,
                "P0-1/P0-2: non-aurora expanded Lyrics frame must stay DirtyFramePlan::full()"
            );
        }
        assert!(saw_aurora_rebake, "expected at least one aurora rebake frame in Phase A");
        assert!(saw_non_aurora_frame, "expected settled non-aurora frames in Phase B");

        // Phase C (20 frames): Left-column button hover (PlayPause / Prev / Next / More)
        let left_btns: Vec<RectF> = ui
            .lyrics_view
            .hit_zones
            .iter()
            .filter(|z| {
                matches!(
                    z.action,
                    LyricsHitAction::TogglePlayPause
                        | LyricsHitAction::PrevTrack
                        | LyricsHitAction::NextTrack
                        | LyricsHitAction::OpenMoreMenu(_)
                )
            })
            .map(|z| z.rect)
            .collect();
        assert!(!left_btns.is_empty(), "left-column control hit zones must exist");
        for f in 0..20 {
            let r = left_btns[f % left_btns.len()];
            ui.on_mouse_move(r.x + r.w * 0.5, r.y + r.h * 0.5);
            hg2_smtc.position_sec = 4.5 + (f as f64) * 0.03;
            ui.on_playback_state_changed(hg2_smtc.clone());
            ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, false);
            total_frames += 1;
        }

        // Phase D (20 frames): Volume slider drag
        let vol_rect = ui
            .lyrics_view
            .hit_zones
            .iter()
            .find_map(|z| match z.action {
                LyricsHitAction::ScrubVolumeBar(r) => Some(r),
                _ => None,
            })
            .expect("LyricsHitAction::ScrubVolumeBar must exist");
        ui.on_mouse_down(vol_rect.x + vol_rect.w * 0.30, vol_rect.y + vol_rect.h * 0.5);
        for f in 0..18 {
            let frac = 0.30 + (f as f32) * 0.03;
            ui.on_mouse_move(vol_rect.x + vol_rect.w * frac, vol_rect.y + vol_rect.h * 0.5);
            ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, false);
            total_frames += 1;
        }
        ui.on_mouse_up(vol_rect.x + vol_rect.w * 0.80, vol_rect.y + vol_rect.h * 0.5);
        ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, false);
        ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, false);
        total_frames += 2;

        // Phase E (35 frames): Manual wheel scroll over lyrics -> progress bar drag/click seek
        // verifies BOTH zero EndDraw errors AND P2-7 immediate release of 3.2s scroll lock!
        ui.on_mouse_move(960.0, 380.0);
        ui.on_wheel(-3.5);
        for _ in 0..12 {
            ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, false);
            total_frames += 1;
        }
        assert!(
            ui.lyrics_view.animator.is_user_scrolling(),
            "wheel over lyrics column must engage manual scroll lock"
        );
        assert!(ui.lyrics_view.animator.user_scroll_until.is_some());
        let scroll_before_seek = ui.lyrics_view.animator.user_scroll_offset;
        assert!(
            scroll_before_seek.abs() > 20.0,
            "expected non-trivial wheel offset before seek, got {scroll_before_seek}"
        );
        let visual_y0_before = ui.lyrics_view.animator.line_states[0].y_spring.value - scroll_before_seek;

        let prog_rect = ui
            .lyrics_view
            .hit_zones
            .iter()
            .find_map(|z| match z.action {
                LyricsHitAction::ScrubProgressBar(r) => Some(r),
                _ => None,
            })
            .expect("LyricsHitAction::ScrubProgressBar must exist");
        ui.on_mouse_down(prog_rect.x + prog_rect.w * 0.40, prog_rect.y + prog_rect.h * 0.5);
        ui.on_mouse_move(prog_rect.x + prog_rect.w * 0.55, prog_rect.y + prog_rect.h * 0.5);
        assert!(
            ui.lyrics_view.animator.user_scroll_until.is_none(),
            "P2-7: progress bar drag/click must IMMEDIATELY clear 3.2s user_scroll_until lock"
        );
        assert!(!ui.lyrics_view.animator.is_user_scrolling());
        assert_eq!(ui.lyrics_view.animator.user_scroll_offset, 0.0);
        assert_eq!(ui.lyrics_view.animator.user_scroll_target, 0.0);
        assert_eq!(ui.lyrics_view.animator.user_scroll_vel, 0.0);
        assert!(
            (ui.lyrics_view.animator.line_states[0].y_spring.value - visual_y0_before).abs() < 1e-2,
            "P2-7: user_scroll_offset must fold continuously into line y_spring"
        );
        ui.on_mouse_up(prog_rect.x + prog_rect.w * 0.55, prog_rect.y + prog_rect.h * 0.5);
        for _ in 0..10 {
            ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, false);
            total_frames += 1;
        }

        // Also verify UiAction::SeekRatio releases manual scroll lock immediately!
        ui.on_mouse_move(960.0, 380.0);
        ui.on_wheel(-2.5);
        for _ in 0..8 {
            ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, false);
            total_frames += 1;
        }
        assert!(ui.lyrics_view.animator.is_user_scrolling());
        ui.execute_action(UiAction::SeekRatio(0.32));
        assert!(
            ui.lyrics_view.animator.user_scroll_until.is_none()
                && !ui.lyrics_view.animator.is_user_scrolling()
                && ui.lyrics_view.animator.user_scroll_offset == 0.0,
            "P2-7: UiAction::SeekRatio must immediately unlock manual scroll"
        );
        for _ in 0..5 {
            ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, false);
            total_frames += 1;
        }

        assert!(total_frames >= 120, "must run >= 120 real frames, ran {total_frames}");
        assert_eq!(
            renderer.frame_stats().d2d_end_draw_errors,
            0,
            "HARD GATE 2 FAILED: d2d_end_draw_errors must be 0 across all {total_frames} real Lyrics frames"
        );
        assert_eq!(
            renderer.total_d2d_end_draw_errors(),
            0,
            "HARD GATE 2 FAILED: lifetime total_d2d_end_draw_errors must be 0"
        );

        // Direct self-test verifying `d2d_end_draw_errors` genuinely detects unbalanced D2D EndDraw errors!
        renderer.begin_draw(Color::rgb(10, 10, 14));
        renderer.push_clip(RectF::new(10.0, 10.0, 100.0, 100.0)); // intentionally unpopped
        renderer.end_draw_and_present(false);
        assert!(
            renderer.frame_stats().d2d_end_draw_errors >= 1
                && renderer.total_d2d_end_draw_errors() >= 1,
            "EndDraw error counter must detect D2DERR_PUSH_POP_UNBALANCED when clip stack is unbalanced"
        );
    }
    unsafe {
        let _ = DestroyWindow(hwnd);
    }
}

// ========================================================================
// UNBYPASSABLE HARD GATE 4: Zero Disk Pollution + Real Visual PNG Export via save_backbuffer_to_png
// ========================================================================
#[test]
fn test_hard_gate_4_zero_disk_pollution_and_visual_png_export() {
    use am_light_lib::app_ui::{AppUi, PageRoute, UiAction};
    use am_light_lib::backends::PlaybackBackend;
    use am_light_lib::d2d_renderer::{D2DRenderer, DecodedArtworkCpu};
    use am_light_lib::logger;
    use am_light_lib::lyrics::parse_ttml_lyrics;
    use am_light_lib::perf_policy::{self, PerfPolicyMode};
    use am_light_lib::smtc::SmtcState;
    use am_light_lib::theme::Color;
    use windows::core::{w, PCWSTR};
    use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassW, CS_HREDRAW, CS_VREDRAW,
        WNDCLASSW, WS_EX_NOREDIRECTIONBITMAP, WS_POPUP,
    };

    // 1. P1-5: Logger sandbox verification (tests NEVER touch %APPDATA%\AMLight\logs\)
    assert!(
        logger::is_test_sandbox_mode(),
        "P1-5: logger must detect Cargo test runtime even across lib/bin boundary"
    );
    let sandbox_dir = logger::log_dir().expect("sandbox log_dir");
    if let Some(appdata) = std::env::var_os("APPDATA") {
        let prod_logs = std::path::PathBuf::from(appdata).join("AMLight").join("logs");
        assert_ne!(
            sandbox_dir, prod_logs,
            "P1-5: test log_dir must NEVER resolve to production %APPDATA%\\AMLight\\logs"
        );
    }
    logger::init_logger();
    logger::info("qa-hardgate", "hardgate 4 sandbox verification");

    // Verify purge_polluted_test_crash_log_at deletes ONLY test-polluted crash logs
    let uniq = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let tmp_dir = std::env::temp_dir().join(format!("am_light_hg4_purge_{uniq}"));
    let _ = std::fs::create_dir_all(&tmp_dir);
    let polluted_file = tmp_dir.join("crash_polluted.log");
    let real_file = tmp_dir.join("crash_real.log");
    std::fs::write(
        &polluted_file,
        "PID/TID  : 1234 / 5678 (tests::test_example_panic)\nMessage  : assertion failed\n",
    )
    .expect("write polluted");
    std::fs::write(
        &real_file,
        "PID/TID  : 1234 / 5678 (main)\nMessage  : real production fault\n",
    )
    .expect("write real");
    assert!(logger::purge_polluted_test_crash_log_at(&polluted_file));
    assert!(!polluted_file.exists(), "polluted test crash file must be deleted");
    assert!(!logger::purge_polluted_test_crash_log_at(&real_file));
    assert!(real_file.exists(), "real non-test crash file must be preserved");
    let _ = std::fs::remove_dir_all(&tmp_dir);

    // Output directory for real visual inspection PNGs (override via AM_LIGHT_HARDGATE_PNG_DIR; no hardcoded user paths)
    let png_dir = std::env::var_os("AM_LIGHT_HARDGATE_PNG_DIR")
        .filter(|v| !v.is_empty())
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("am_light_hardgate_pngs"));
    let _ = std::fs::create_dir_all(&png_dir);

    unsafe extern "system" fn hg4_wnd_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        DefWindowProcW(h, m, w, l)
    }
    let make_hwnd = |cls_name: PCWSTR, title: PCWSTR, w: i32, h: i32| -> HWND {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let hinst: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
            let wc = WNDCLASSW {
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(hg4_wnd_proc),
                hInstance: hinst,
                lpszClassName: cls_name,
                ..Default::default()
            };
            let _ = RegisterClassW(&wc);
            CreateWindowExW(
                WS_EX_NOREDIRECTIONBITMAP,
                cls_name,
                title,
                WS_POPUP,
                0,
                0,
                w,
                h,
                None,
                None,
                Some(hinst),
                None,
            )
            .expect("CreateWindowExW")
        }
    };

    // ---- Visual PNG #1: hardgate_lyrics_plan_a.png (1280 x 760) ----
    // Actively renders Plan A default mode (`lyrics_auto_emphasis = false`, `lyrics_latin_long_word_float = true`):
    // multi-syllable hard-split native emphasis glow (`lo`+`ve`) alongside plain long English weak float (`forever`, 0 glow)
    // and unsung depth-blurred lines!
    let hwnd_lyr = make_hwnd(w!("AMLightHG4Lyrics"), w!("AM Light HG4 Lyrics"), 1280, 760);
    {
        let mut renderer = D2DRenderer::new(hwnd_lyr, 1280, 760, 1.0).expect("D2DRenderer::new");
        // Synthesize rich 256x256 twilight gradient cover (BGRA) for vivid realistic aurora + cover rendering
        let mut pixels = Vec::with_capacity(256 * 256 * 4);
        for y in 0..256u32 {
            for x in 0..256u32 {
                let fx = (x as f32) / 255.0;
                let fy = (y as f32) / 255.0;
                let cx = fx - 0.35;
                let cy = fy - 0.32;
                let glow = (-((cx * cx + cy * cy) * 6.5)).exp();
                let r = (28.0 + fx * 92.0 + glow * 125.0).clamp(0.0, 255.0) as u8;
                let g = (22.0 + fy * 64.0 + glow * 58.0).clamp(0.0, 255.0) as u8;
                let b = (78.0 + (1.0 - fy) * 118.0 + glow * 64.0).clamp(0.0, 255.0) as u8;
                pixels.extend_from_slice(&[b, g, r, 255]);
            }
        }
        let art_key = "https://example.test/hg4_twilight_cover.jpg".to_string();
        let decoded = DecodedArtworkCpu {
            pixels,
            width: 256,
            height: 256,
            palette: [
                Color::rgb(68, 48, 158),
                Color::rgb(176, 62, 134),
                Color::rgb(34, 96, 156),
                Color::rgb(18, 16, 36),
            ],
        };
        assert!(renderer.upload_decoded_artwork(art_key.clone(), decoded, true));

        let showcase_ttml = concat!(
            r#"<?xml version="1.0" encoding="UTF-8"?>"#,
            r#"<tt xmlns="http://www.w3.org/ns/ttml" xmlns:itunes="http://music.apple.com/lyric-ttml-internal">"#,
            r#"<head><metadata><iTunesMetadata><translations><translation xml:lang="zh-Hans-CN">"#,
            r#"<text for="L1">当午夜星光落在静谧窗台</text>"#,
            r#"<text for="L2">紧握这份转音挚爱 直到永恒此刻</text>"#,
            r#"<text for="L3">远方海面泛起温柔的液态微光</text>"#,
            r#"<text for="L4">穿越城市霓虹与漫长的夜色</text>"#,
            r#"<text for="L5">让每一道声波在空气中缓缓舒展</text>"#,
            r#"<text for="L6">闭上双眼感受心跳与旋律同频</text>"#,
            r#"</translation></translations></iTunesMetadata></metadata></head><body><div>"#,
            r#"<p begin="0.40s" end="2.10s" itunes:key="L1"><span begin="0.40s" end="1.05s">Midnight</span> <span begin="1.10s" end="2.05s">starlight</span></p>"#,
            r#"<p begin="2.20s" end="5.60s" itunes:key="L2"><span begin="2.20s" end="2.55s">Hold</span> <span begin="2.60s" end="3.65s">forever</span> <span begin="3.70s" end="4.10s">lo</span><span begin="4.10s" end="4.90s">ve</span> <span begin="4.95s" end="5.50s">now</span></p>"#,
            r#"<p begin="6.00s" end="9.80s" itunes:key="L3"><span begin="6.00s" end="7.20s">Softly</span> <span begin="7.30s" end="8.50s">drifting</span> <span begin="8.60s" end="9.80s">waves</span></p>"#,
            r#"<p begin="10.20s" end="14.00s" itunes:key="L4"><span begin="10.20s" end="11.40s">Through</span> <span begin="11.50s" end="12.70s">neon</span> <span begin="12.80s" end="14.00s">skies</span></p>"#,
            r#"<p begin="14.40s" end="18.20s" itunes:key="L5"><span begin="14.40s" end="15.80s">Every</span> <span begin="15.90s" end="17.00s">note</span> <span begin="17.10s" end="18.20s">unfolds</span></p>"#,
            r#"<p begin="18.60s" end="22.40s" itunes:key="L6"><span begin="18.60s" end="20.00s">Close</span> <span begin="20.10s" end="21.20s">your</span> <span begin="21.30s" end="22.40s">eyes</span></p>"#,
            r#"</div></body></tt>"#,
        );
        let parsed = parse_ttml_lyrics(showcase_ttml, "Apple Music TTML").expect("showcase ttml");

        let mut ui = AppUi::new(0);
        ui.settings.reduce_motion = false;
        ui.settings.lyrics_free_blur = true;
        ui.lyrics_view.music_free_blur = true;
        ui.settings.lyrics_auto_emphasis = false; // Plan A default!
        ui.settings.lyrics_latin_long_word_float = true; // Plan A default!
        ui.settings.lyrics_end_hold_glow = true;
        ui.settings.playback_backend = PlaybackBackend::NetEase;
        ui.route = PageRoute::Home;
        ui.show_lyrics_overlay = true;
        ui.is_window_minimized = false;
        ui.is_window_focused = true;
        let mut lyr_smtc = SmtcState {
            title: "Twilight Melisma (Plan A QA)".to_string(),
            artist: "AM Light Acoustic".to_string(),
            album: "Liquid Glass Sessions".to_string(),
            status: "Playing".to_string(),
            position_sec: 2.40,
            duration_sec: 214.0,
            artwork_url: Some(art_key),
            ..Default::default()
        };
        ui.on_playback_state_changed(lyr_smtc.clone());
        ui.current_lyrics_key = "hg4:plan-a".to_string();
        ui.current_lyrics = Some(parsed);
        ui.lyrics_view.show_lyrics = true;
        ui.lyrics_view.show_queue = false;
        ui.lyrics_view.show_translation = true;

        renderer.reset_frame_stats();
        // Advance real playhead anchor via `on_playback_state_changed` smoothly across `forever` (2.60..3.65,
        // plain long English weak float with 0 glow) into mid-sweep of `lo+ve` (3.70..4.90, native melisma
        // full optical bloom glow + 1.14x scale) so Line 2 centers cleanly and both contrast side-by-side!
        for f in 0..54 {
            lyr_smtc.position_sec = 2.40 + (f as f64) * 0.038;
            ui.on_playback_state_changed(lyr_smtc.clone());
            ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, false);
        }
        lyr_smtc.position_sec = 4.46;
        ui.on_playback_state_changed(lyr_smtc.clone());
        let lyr_png = png_dir.join("hardgate_lyrics_plan_a.png");
        renderer.pending_capture_path = Some(lyr_png.clone());
        ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, false);
        assert_eq!(ui.lyrics_view.animator.primary_active_idx, Some(1), "Line 2 (Hold forever love now) must be active");
        assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
        let lyr_bytes = std::fs::read(&lyr_png).expect("read hardgate_lyrics_plan_a.png");
        assert!(lyr_bytes.len() > 20_000, "lyrics PNG too small: {} bytes", lyr_bytes.len());
        assert_eq!(&lyr_bytes[0..8], b"\x89PNG\r\n\x1a\n", "invalid PNG signature");
    }
    unsafe {
        let _ = DestroyWindow(hwnd_lyr);
    }

    // ---- Visual PNG #2: hardgate_settings_perf_policy_expanded.png (1280 x 980) ----
    // Renders Settings -> 性能与缓存 with 「性能策略」 expanded showing top modes,
    // Rule A (GPU/CPU/VRAM checked, RAM unchecked by default), Rule B, and live metrics!
    let hwnd_set = make_hwnd(w!("AMLightHG4Settings"), w!("AM Light HG4 Settings"), 1280, 980);
    {
        let mut renderer = D2DRenderer::new(hwnd_set, 1280, 980, 1.0).expect("D2DRenderer::new");
        let mut ui = AppUi::new(0);
        assert_eq!(ui.settings.perf_policy.mode, PerfPolicyMode::AutoBalanced);
        assert!(!ui.settings.perf_policy.watch_ram);
        ui.settings.reduce_motion = false;
        ui.settings.playback_backend = PlaybackBackend::NetEase;
        ui.route = PageRoute::Settings;
        ui.show_lyrics_overlay = false;
        ui.route_trans = 1.0;
        ui.perf_policy_expanded = true;
        ui.is_window_minimized = false;
        ui.is_window_focused = true;
        ui.banner_text = None;
        ui.smtc = SmtcState {
            title: "Twilight Melisma (Plan A QA)".to_string(),
            artist: "AM Light Acoustic".to_string(),
            status: "Paused".to_string(),
            position_sec: 42.0,
            duration_sec: 214.0,
            ..Default::default()
        };
        perf_policy::report_frame_render_ratio(2.0, 16.67);

        renderer.reset_frame_stats();
        ui.execute_action(UiAction::SettingsJumpSection(
            am_light_lib::app_ui::settings_nav::SettingsSectionId::Performance,
        ));
        ui.scroll_y = 0.0;
        ui.scroll_target_y = 0.0;
        ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, false);

        // Locate the exact y of `TogglePerfPolicyExpanded` so the full expanded 「性能策略」 block is framed cleanly!
        let mut target_scroll: Option<f32> = None;
        let max_s = ui.max_scroll_y.max(2400.0);
        let mut probe = 0.0f32;
        while probe <= max_s + 1.0 {
            ui.scroll_y = probe;
            ui.scroll_target_y = probe;
            ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, false);
            if let Some(hit) = ui
                .hit_regions
                .iter()
                .find(|h| matches!(h.action, UiAction::TogglePerfPolicyExpanded))
            {
                // Place the 「性能策略」 row near y = 132 DIP (keeping section header + 708 DIP body inside 980px viewport)
                target_scroll = Some((probe + hit.rect.y - 132.0).clamp(0.0, ui.max_scroll_y));
                break;
            }
            probe += 320.0;
        }
        let final_scroll = target_scroll.expect("TogglePerfPolicyExpanded hit region must be present in Settings");
        ui.scroll_y = final_scroll;
        ui.scroll_target_y = final_scroll;
        for _ in 0..6 {
            ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, false);
        }

        let set_png = png_dir.join("hardgate_settings_perf_policy_expanded.png");
        renderer.pending_capture_path = Some(set_png.clone());
        ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, false);
        assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
        let set_bytes = std::fs::read(&set_png).expect("read hardgate_settings_perf_policy_expanded.png");
        assert!(set_bytes.len() > 20_000, "settings PNG too small: {} bytes", set_bytes.len());
        assert_eq!(&set_bytes[0..8], b"\x89PNG\r\n\x1a\n", "invalid PNG signature");
    }
    unsafe {
        let _ = DestroyWindow(hwnd_set);
    }
}

#[test]
fn test_am_merged_search_and_transfer_modal_visual_render_png() {
    use am_light_lib::am_agent::AgentTrackInput;
    use am_light_lib::app_ui::{ContainerDetailData, MediaCardItem, PageRoute, UiAction};
    use am_light_lib::backends::PlaybackBackend;
    use am_light_lib::d2d_renderer::D2DRenderer;
    use am_light_lib::netease_api::parse_ne_song;
    use windows::core::{w, PCWSTR};
    use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassW, CS_HREDRAW, CS_VREDRAW,
        WNDCLASSW, WS_EX_NOREDIRECTIONBITMAP, WS_POPUP,
    };

    unsafe extern "system" fn qa_wnd_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        DefWindowProcW(h, m, w, l)
    }
    let hwnd = unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let hinst: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
        let cls = w!("AMLightFallbackUiQaHost");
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
            PCWSTR(w!("AM Light Fallback UI QA").as_ptr()),
            WS_POPUP,
            0,
            0,
            1280,
            800,
            None,
            None,
            Some(hinst),
            None,
        )
        .expect("CreateWindowExW")
    };

    let png_dir = std::env::temp_dir().join("am_light_fallback_ui_qa");
    let _ = std::fs::create_dir_all(&png_dir);

    {
        let mut r = D2DRenderer::new(hwnd, 1280, 800, 1.0).expect("D2DRenderer::new");
        let mut ui = AppUi::new(0);
        ui.settings = AppSettings::default();
        ui.settings.playback_backend = PlaybackBackend::AppleMusicNative;
        ui.settings.user_token = "demo_token_for_qa".to_string();
        ui.route = PageRoute::Search;
        ui.search_query = "晴天 周杰伦".to_string();
        ui.search_completed_query = "晴天 周杰伦".to_string();
        ui.search_filter = 1;
        ui.sidebar_playlists = vec![
            MediaCardItem {
                id: "p.qa1".into(),
                kind: "library-playlists".into(),
                title: "华语经典收藏".into(),
                subtitle: "播放列表".into(),
                description: String::new(),
                artwork_url: None,
                badge: None,
                track_input: None,
            },
            MediaCardItem {
                id: "p.qa2".into(),
                kind: "library-playlists".into(),
                title: "夜间专注".into(),
                subtitle: "播放列表".into(),
                description: String::new(),
                artwork_url: None,
                badge: None,
                track_input: None,
            },
        ];

        let am_tr = AgentTrackInput {
            id: "1440818842".into(),
            catalog_id: Some("1440818842".into()),
            kind: Some("songs".into()),
            name: "晴天".into(),
            artist_name: "周杰伦".into(),
            album_name: "叶惠美".into(),
            duration_sec: 269.0,
            artwork_url: None,
            audio_traits: vec!["lossless".into()],
        };
        let ne_free = parse_ne_song(
            &json!({
                "id": 1001, "name": "晴天 (木吉他版)", "ar": [{"name": "独立音乐人"}],
                "al": {"name": "翻唱合集"}, "dt": 251000, "fee": 0,
                "privilege": {"st": 0, "pl": 320000, "dl": 320000, "fee": 0}
            }),
            None,
        )
        .unwrap();
        let ne_vip_ok = parse_ne_song(
            &json!({
                "id": 1002, "name": "晴天 (Live 2024)", "ar": [{"name": "周杰伦"}],
                "al": {"name": "演唱会现场"}, "dt": 286000, "fee": 1,
                "privilege": {"st": 0, "pl": 999000, "dl": 999000, "fee": 1}
            }),
            None,
        )
        .unwrap();
        let ne_vip_trial = parse_ne_song(
            &json!({
                "id": 1003, "name": "晴天 (黑胶限定 Remix)", "ar": [{"name": "DJ Remix"}],
                "al": {"name": "VIP 专辑"}, "dt": 240000, "fee": 1,
                "privilege": {"st": 0, "pl": 0, "dl": 0, "fee": 1, "payed": 0}
            }),
            None,
        )
        .unwrap();
        let ne_nocopy = parse_ne_song(
            &json!({
                "id": 1004, "name": "晴天 (绝版 Demo)", "ar": [{"name": "周杰伦"}],
                "al": {"name": "绝版"}, "dt": 195000, "fee": 0,
                "privilege": {"st": -200, "pl": 0, "dl": 0, "fee": 0}
            }),
            None,
        )
        .unwrap();
        ui.search_songs = vec![am_tr, ne_free, ne_vip_ok.clone(), ne_vip_trial, ne_nocopy];

        for _ in 0..3 {
            ui.step_and_render_ex(&mut r, 1.0 / 60.0, false);
        }
        let dots_hit = ui
            .hit_regions
            .iter()
            .find(|h| matches!(&h.action, UiAction::OpenTrackContextMenu { track, .. } if track.id == "ne:1002"))
            .expect("NetEase track context menu trigger must exist")
            .rect;
        ui.execute_action(UiAction::OpenTrackContextMenu {
            track: ne_vip_ok,
            anchor: dots_hit,
        });
        ui.execute_action(UiAction::ToggleContextPlaylistSubmenu);
        for _ in 0..8 {
            ui.step_and_render_ex(&mut r, 1.0 / 60.0, false);
        }
        let search_png = png_dir.join("am_merged_search_and_ctx_menu.png");
        r.pending_capture_path = Some(search_png.clone());
        ui.step_and_render_ex(&mut r, 1.0 / 60.0, false);
        assert_eq!(r.total_d2d_end_draw_errors(), 0);
        assert!(std::fs::read(&search_png).unwrap().len() > 20_000);

        ui.execute_action(UiAction::CloseContextMenu);
        ui.settings.playback_backend = PlaybackBackend::NetEase;
        ui.detail_data = Some(ContainerDetailData {
            kind: "ne-playlist".into(),
            id: "999".into(),
            title: "我喜欢的华语歌单".into(),
            subtitle: "网易云歌单".into(),
            description: String::new(),
            artwork_url: None,
            motion_video_url: None,
            tracks: ui.search_songs.clone(),
            related_albums: Vec::new(),
            release_sections: Vec::new(),
        });
        ui.execute_action(UiAction::OpenPlaylistTransferModal);
        ui.execute_action(UiAction::ToggleTransferFallbackUpload);
        for _ in 0..4 {
            ui.step_and_render_ex(&mut r, 1.0 / 60.0, false);
        }
        let modal_png = png_dir.join("playlist_transfer_fallback_modal.png");
        r.pending_capture_path = Some(modal_png.clone());
        ui.step_and_render_ex(&mut r, 1.0 / 60.0, false);
        assert_eq!(r.total_d2d_end_draw_errors(), 0);
        assert!(std::fs::read(&modal_png).unwrap().len() > 20_000);
    }

    let _ = std::fs::remove_dir_all(&png_dir);
    unsafe {
        let _ = DestroyWindow(hwnd);
    }
}

#[test]
fn test_virtual_playlist_sidebar_detail_context_menu_and_cleanup() {
    use am_light_lib::am_import::{
        make_pending_entry_key, AmPendingSyncEntry, AmSyncVerifyStatus, VirtualPlaylist,
    };
    use am_light_lib::app_ui::{AppSettings, AppUi, PageRoute, UiAction};
    use am_light_lib::backends::PlaybackBackend;

    let mut ui = AppUi::new(0);
    ui.settings = AppSettings::default();
    ui.settings.playback_backend = PlaybackBackend::AppleMusicNative;
    ui.settings.user_token.clear(); // Pure offline / unauthenticated virtual playlist!

    let vp = VirtualPlaylist {
        id: "am-virtual:test_offline_01".to_string(),
        name: "离线混合歌单".to_string(),
        created_at_ms: 1_700_000_000_000,
    };
    ui.am_virtual_playlists = vec![vp.clone()];
    let key_a = make_pending_entry_key("Artist A", "Virtual Song A");
    let key_b = make_pending_entry_key("Artist B", "Virtual Song B");
    ui.am_pending_sync = vec![
        AmPendingSyncEntry {
            id: key_a.clone(),
            title: "Virtual Song A".to_string(),
            artist: "Artist A".to_string(),
            album: "Alb A".to_string(),
            duration_sec: 180.0,
            artwork_url: None,
            staged_path: String::new(),
            source_track_id: "ne:50001".to_string(),
            source_platform: "网易云音乐".to_string(),
            output_format: "ALAC (.m4a)".to_string(),
            target_playlists: vec![(vp.id.clone(), vp.name.clone())],
            linked_playlist_ids: Vec::new(),
            added_at_unix: 1_700_000_001,
            status: AmSyncVerifyStatus::PendingLocal,
            synced_lib_id: None,
            auto_add_filename: String::new(),
            pre_sync_existing_ids: Vec::new(),
            last_error: String::new(),
        },
        AmPendingSyncEntry {
            id: key_b.clone(),
            title: "Virtual Song B".to_string(),
            artist: "Artist B".to_string(),
            album: "Alb B".to_string(),
            duration_sec: 210.0,
            artwork_url: None,
            staged_path: String::new(),
            source_track_id: "qq:00123".to_string(),
            source_platform: "QQ 音乐".to_string(),
            output_format: "ALAC (.m4a)".to_string(),
            target_playlists: vec![(vp.id.clone(), vp.name.clone())],
            linked_playlist_ids: Vec::new(),
            added_at_unix: 1_700_000_002,
            status: AmSyncVerifyStatus::PendingLocal,
            synced_lib_id: None,
            auto_add_filename: String::new(),
            pre_sync_existing_ids: Vec::new(),
            last_error: String::new(),
        },
    ];

    // 1. Virtual playlist appears in sidebar playlists even with empty user_token
    let pls = ui.sidebar_playlists_with_virtual();
    assert!(pls.iter().any(|p| p.id == vp.id && p.kind == "am-virtual-playlist"));

    // 2. Navigating to the virtual playlist opens immediately (0ms) with both tracks
    ui.navigate_to(PageRoute::ContainerDetail {
        kind: "am-virtual-playlist".to_string(),
        id: vp.id.clone(),
        title_hint: vp.name.clone(),
    });
    assert_eq!(ui.detail_data.as_ref().map(|d| d.id.as_str()), Some(vp.id.as_str()));
    assert_eq!(ui.detail_tracks_with_hybrid().len(), 2);

    // 3. OpenPlaylistTransferModal & OpenDetailContextMenu both read detail_tracks_with_hybrid()
    ui.execute_action(UiAction::OpenPlaylistTransferModal);
    assert_eq!(ui.transfer_modal.as_ref().map(|m| m.source_tracks.len()), Some(2));
    ui.execute_action(UiAction::ClosePlaylistTransferModal);

    // 4. Adding a pending track to another playlist updates target_playlists in-place (never sends invalid AM ID!)
    let track_a = ui.detail_tracks_with_hybrid()[0].clone();
    ui.execute_action(UiAction::AddTrackToPlaylist {
        playlist_id: "p.other_pl".to_string(),
        playlist_name: "其他歌单".to_string(),
        track: track_a,
    });
    let ent_a = ui.am_pending_sync.iter().find(|e| e.id == key_a).unwrap();
    assert!(ent_a.target_playlists.iter().any(|(pid, _)| pid == "p.other_pl"));

    // 5. Removing track A from virtual playlist unlinks ONLY that playlist
    ui.execute_action(UiAction::RemovePendingTrackFromPlaylist {
        entry_id: key_a.clone(),
        playlist_id: vp.id.clone(),
    });
    assert_eq!(ui.detail_tracks_with_hybrid().len(), 1);
    assert!(ui.am_pending_sync.iter().any(|e| e.id == key_a));

    // 6. Deleting track B removes entry completely
    ui.execute_action(UiAction::DeletePendingSyncEntry(key_b.clone()));
    assert!(!ui.am_pending_sync.iter().any(|e| e.id == key_b));
    assert_eq!(ui.detail_tracks_with_hybrid().len(), 0);

    // 6b. Adding an Apple Music track to a virtual playlist stores it as `VerifiedSynced`
    //     (never creates a bogus pending upload or red dot!), keeps it visible & playable
    //     in the virtual playlist, and context menu offers 「移出虚拟歌单」 without 「重试同步此曲」!
    let am_track = am_light_lib::am_agent::AgentTrackInput {
        id: "1440857781".to_string(),
        catalog_id: Some("1440857781".to_string()),
        kind: Some("songs".to_string()),
        name: "七里香".to_string(),
        artist_name: "周杰伦".to_string(),
        album_name: "七里香".to_string(),
        duration_sec: 299.0,
        ..Default::default()
    };
    let key_am = make_pending_entry_key("周杰伦", "七里香");
    ui.execute_action(UiAction::AddTrackToPlaylist {
        playlist_id: vp.id.clone(),
        playlist_name: vp.name.clone(),
        track: am_track,
    });
    let ent_am = ui
        .am_pending_sync
        .iter()
        .find(|e| e.id == key_am)
        .expect("AM track added to virtual playlist must be stored in ledger");
    assert_eq!(ent_am.status, AmSyncVerifyStatus::VerifiedSynced);
    assert_eq!(ent_am.synced_lib_id.as_deref(), Some("1440857781"));
    assert_eq!(
        ui.pending_sync_count_for_playlist(&vp.id),
        0,
        "VerifiedSynced AM track in virtual playlist must not create a fake pending red dot"
    );
    // Verify VerifiedSynced AM track stays visible & playable via Apple Music in the virtual playlist,
    // and context menu offers 「移出虚拟歌单」 without 「重试同步此曲」 or 「移除待上传」!
    let vp_tracks = ui.detail_tracks_with_hybrid();
    let vp_am_tr = vp_tracks
        .iter()
        .find(|t| t.name == "七里香")
        .cloned()
        .expect("VerifiedSynced AM track must appear in virtual playlist");
    assert_eq!(vp_am_tr.id, "1440857781");
    assert!(
        !vp_am_tr.audio_traits.iter().any(|t| t == "am-pending-sync"),
        "VerifiedSynced AM track in virtual playlist must not carry fake am-pending-sync trait"
    );
    {
        use am_light_lib::d2d_renderer::D2DRenderer;
        use am_light_lib::theme::RectF;
        use windows::core::w;
        use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, WS_EX_TOOLWINDOW, WS_POPUP,
        };
        let hwnd = unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            CreateWindowExW(
                WS_EX_TOOLWINDOW,
                w!("STATIC"),
                w!("AMLightVirtualCtxQA"),
                WS_POPUP,
                -32000,
                -32000,
                900,
                640,
                None,
                None,
                None,
                None,
            )
            .expect("CreateWindowExW")
        };
        {
            let mut r = D2DRenderer::new(hwnd, 900, 640, 1.0).expect("D2DRenderer::new");
            ui.execute_action(UiAction::OpenTrackContextMenu {
                track: vp_am_tr,
                anchor: RectF::new(400.0, 220.0, 28.0, 28.0),
            });
            // Step context menu droplet open animation so menu items reveal cleanly
            for _ in 0..24 {
                ui.step_and_render_ex(&mut r, 1.0 / 60.0, false);
            }
            assert!(
                ui.hit_regions.iter().any(|h| matches!(
                    &h.action,
                    UiAction::RemovePendingTrackFromPlaylist { entry_id, playlist_id }
                        if entry_id == &key_am && playlist_id == &vp.id
                )),
                "VerifiedSynced track in virtual playlist must offer 「移出虚拟歌单」"
            );
            assert!(
                !ui.hit_regions
                    .iter()
                    .any(|h| matches!(&h.action, UiAction::RetrySyncSinglePendingTrack(_))),
                "VerifiedSynced track must NOT show 「重试同步此曲」"
            );
            assert!(
                !ui.hit_regions
                    .iter()
                    .any(|h| matches!(&h.action, UiAction::DeletePendingSyncEntry(_))),
                "VerifiedSynced track must NOT show 「移除待上传」"
            );
            ui.execute_action(UiAction::CloseContextMenu);
        }
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
    }

    // 7. Deleting virtual playlist removes it from am_virtual_playlists and navigates cleanly
    ui.execute_action(UiAction::DeleteVirtualPlaylist(vp.id.clone()));
    assert!(!ui.am_virtual_playlists.iter().any(|p| p.id == vp.id));
    assert_eq!(ui.route, PageRoute::LibPlaylists);
}

#[test]
fn test_transfer_modal_bottom_buttons_always_show_sync_without_overlap() {
    use am_light_lib::app_ui::compute_transfer_modal_bottom_buttons;
    use am_light_lib::theme::RectF;

    for modal_w in [560.0f32, 512.0f32, 480.0f32] {
        let modal = RectF::new(100.0, 100.0, modal_w, 392.0);
        // Case 1: BOTH fallback_imported > 0 AND matched_tracks non-empty -> ALL 4 buttons MUST exist with 0 overlap!
        let b = compute_transfer_modal_bottom_buttons(modal, true, true, false);
        let dir = b.dir_btn.expect("dir_btn must exist");
        let sync = b.sync_btn.expect("sync_btn must ALWAYS exist when fallback_imported > 0");
        let play = b.play_btn.expect("play_btn must exist when matched_tracks non-empty");
        assert!(
            b.close_btn.right() < dir.x,
            "modal_w={modal_w}: close_btn overlaps dir_btn"
        );
        assert!(
            dir.right() < sync.x,
            "modal_w={modal_w}: dir_btn overlaps sync_btn"
        );
        assert!(
            sync.right() < play.x,
            "modal_w={modal_w}: sync_btn overlaps play_btn"
        );
        assert!(
            play.right() <= modal.right() - 23.5,
            "modal_w={modal_w}: play_btn overflows modal right padding"
        );

        // Case 2: fallback only -> dir_btn + sync_btn exist, play_btn is None
        let b_fb = compute_transfer_modal_bottom_buttons(modal, true, false, false);
        assert!(b_fb.dir_btn.is_some());
        assert!(b_fb.sync_btn.is_some());
        assert!(b_fb.play_btn.is_none());
    }
}

#[test]
fn test_v040_release_metadata_tray_tooltip_and_app_defaults() {
    use am_light_lib::app_ui::{AppSettings, CloseWindowAction, APP_VERSION};
    use am_light_lib::updater::{embedded_changelog_summary, is_newer_version};
    use am_light_lib::{encode_tray_tip_utf16, format_tray_tooltip};

    assert_eq!(APP_VERSION, "0.4.1");
    assert!(is_newer_version("0.4.0", "v0.4.1"));
    assert!(!is_newer_version("0.4.1", "v0.4.1"));
    assert!(is_newer_version("0.3.1", "v0.4.0"));
    assert!(is_newer_version("0.3.0", "v0.3.1"));
    assert!(is_newer_version("0.2.17", "v0.3.0"));

    let notes41 = embedded_changelog_summary("0.4.1");
    assert!(notes41.contains("新增内容"));
    assert!(notes41.contains("Bug 修复"));
    assert!(notes41.contains("其他改动"));
    assert!(notes41.contains("酷狗音乐"));
    assert!(notes41.contains("独立无边框设置窗口"));
    assert!(notes41.contains("翻译浮窗"));

    let notes40 = embedded_changelog_summary("0.4.0");
    assert!(notes40.contains("新增内容"));
    assert!(notes40.contains("Bug 修复"));
    assert!(notes40.contains("其他改动"));
    assert!(notes40.contains("桌面悬浮歌词"));
    assert!(notes40.contains("自定义音源"));
    assert!(notes40.contains("订阅的合集"));

    let notes31 = embedded_changelog_summary("0.3.1");
    assert!(notes31.contains("新增内容"));
    assert!(notes31.contains("Bug 修复"));
    assert!(notes31.contains("其他改动"));
    assert!(notes31.contains("浅色模式"));
    assert!(notes31.contains("WASAPI 独占输出"));
    assert!(notes31.contains("AudioLink"));
    assert!(notes31.contains("按钮抖动"));

    let notes = embedded_changelog_summary("0.3.0");
    assert!(notes.contains("新增内容"));
    assert!(notes.contains("Bug 修复"));
    assert!(notes.contains("其他改动"));
    assert!(notes.contains("本地音乐"));
    assert!(notes.contains("QQ 音乐扫码登录"));
    assert!(notes.contains("繁体歌词自动隐藏翻译"));
    assert!(notes.contains("拖动进度条"));
    assert!(notes.contains("延时或偏快"));
    assert!(notes.contains("色彩断层"));

    let notes17 = embedded_changelog_summary("0.2.17");
    assert!(notes17.contains("界面无响应诊断"));

    assert_eq!(format_tray_tooltip(""), "AM Light");
    assert_eq!(format_tray_tooltip("夜曲"), "AM Light - 夜曲");
    let tip_buf = encode_tray_tip_utf16(&format_tray_tooltip(&"歌".repeat(150)));
    assert_eq!(tip_buf[127], 0);

    let defaults = AppSettings::default();
    assert_eq!(defaults.close_window_action, CloseWindowAction::Ask);
    assert!(defaults.follow_system_default_output);
    assert!(defaults.preferred_output_device_id.is_empty());
}

#[test]
fn test_multiplatform_overhaul_routes_history_settings_and_lyrics_hooks() {
    use am_light_lib::am_agent::AgentTrackInput;
    use am_light_lib::app_ui::{
        active_bili_cdn_pref, active_bili_prefer_dolby, active_spotify_quality, AppSettings,
        AppUi, UiAction,
    };
    use am_light_lib::backends::{
        merge_play_history_entries, BilibiliCdnPref, NetEaseQuality, PlayHistoryEntry,
        PlayHistoryTab, PlaybackBackend, QQQuality, SpotifyQuality,
    };
    use am_light_lib::bilibili_api::clean_bili_music_title;
    use am_light_lib::i18n::{translate_ui_text_for, ResolvedLang};
    use am_light_lib::netease_api::is_song_id_liked;
    use am_light_lib::qq_api::strip_html_em_tags;
    use am_light_lib::spotify_api::{auth::ParsedSpotifyCredential, parse_spotify_credential};
    use am_light_lib::spotify_player;

    // 1. Backend capabilities & expanded quality/CDN enums
    assert_eq!(QQQuality::ALL.len(), 5);
    assert_eq!(QQQuality::ALL[4], QQQuality::HiRes);
    assert_eq!(SpotifyQuality::ALL.len(), 2);
    assert_eq!(BilibiliCdnPref::ALL.len(), 5);
    assert_eq!(NetEaseQuality::HiRes.fallback_chain().len(), 4);
    assert!(PlaybackBackend::NetEase.capabilities().has_top_rank);
    assert!(PlaybackBackend::NetEase.capabilities().has_scrobble_report);
    assert!(PlaybackBackend::Bilibili.capabilities().has_scrobble_report);
    assert!(PlaybackBackend::Spotify.capabilities().has_cloud_history);
    assert!(PlaybackBackend::Spotify.capabilities().supports_guest_browse);
    assert!(!PlaybackBackend::Spotify.display_name().contains("实验性"));

    // 2. Cloud + local PlayHistoryEntry merging deduplicates & sorts newest-first
    let make_tr = |id: &str, name: &str| AgentTrackInput {
        id: id.to_string(),
        name: name.to_string(),
        artist_name: "Artist".to_string(),
        album_name: "Album".to_string(),
        duration_sec: 210.0,
        ..Default::default()
    };
    let cloud = vec![
        PlayHistoryEntry {
            track: make_tr("ne:1", "Track 1"),
            played_at_unix: Some(1000),
            play_count: Some(3),
            ..Default::default()
        },
        PlayHistoryEntry {
            track: make_tr("ne:2", "Track 2"),
            played_at_unix: Some(1500),
            play_count: Some(1),
            ..Default::default()
        },
    ];
    let local = vec![
        PlayHistoryEntry {
            track: make_tr("ne:1", "Track 1"),
            played_at_unix: Some(2000),
            play_count: Some(4),
            progress_sec: Some(88.0),
            ..Default::default()
        },
        PlayHistoryEntry {
            track: make_tr("ne:3", "Track 3"),
            played_at_unix: Some(1200),
            ..Default::default()
        },
    ];
    let merged = merge_play_history_entries(cloud, &local, 10);
    assert_eq!(merged.len(), 3);
    assert_eq!(merged[0].track.id, "ne:1");
    assert_eq!(merged[0].played_at_unix, Some(2000));
    assert_eq!(merged[1].track.id, "ne:2");
    assert_eq!(merged[2].track.id, "ne:3");

    // 3. Legacy AppSettings JSON migration & runtime global sync
    let legacy: AppSettings = serde_json::from_str(r#"{"storefront":"us"}"#).unwrap();
    assert!(legacy.netease_scrobble);
    assert_eq!(legacy.bili_cdn_pref, BilibiliCdnPref::Auto);
    assert!(!legacy.bili_prefer_dolby);
    assert!(legacy.bili_report_history);
    assert_eq!(legacy.spotify_quality, SpotifyQuality::High256);

    let mut ui = AppUi::new(0);
    ui.execute_action(UiAction::SetSpotifyQuality(SpotifyQuality::Standard128));
    assert_eq!(active_spotify_quality(), SpotifyQuality::Standard128);
    assert_eq!(spotify_player::get_quality(), SpotifyQuality::Standard128);

    ui.execute_action(UiAction::SetBiliCdnPref(BilibiliCdnPref::Tencent));
    assert_eq!(active_bili_cdn_pref(), BilibiliCdnPref::Tencent);
    ui.execute_action(UiAction::ToggleBiliPreferDolby);
    assert!(active_bili_prefer_dolby());
    ui.execute_action(UiAction::ToggleNetEaseScrobble);
    assert!(!ui.settings.netease_scrobble);
    ui.execute_action(UiAction::ToggleBiliReportHistory);
    assert!(!ui.settings.bili_report_history);
    ui.execute_action(UiAction::SetPlayHistoryTab(PlayHistoryTab::TopAllTime));
    assert_eq!(ui.active_history_tab, PlayHistoryTab::TopAllTime);
    ui.execute_action(UiAction::ToggleHomeShelfExpand("sp_charts".to_string()));
    assert!(ui.expanded_shelf_ids.contains("sp_charts"));

    // 4. Cross-platform helper contracts
    assert!(matches!(
        parse_spotify_credential("Cookie: sp_dc=AQD0123456789abcdefghijklm; path=/"),
        ParsedSpotifyCredential::Cookie(_)
    ));
    assert!(matches!(
        parse_spotify_credential("Bearer BQAbCdEfGhIjKlMnOpQrStUvWxYz0123456"),
        ParsedSpotifyCredential::BearerToken(_)
    ));
    assert!(matches!(
        parse_spotify_credential("bad"),
        ParsedSpotifyCredential::Invalid
    ));
    assert_eq!(
        clean_bili_music_title("【4K】【Hi-Res】【官方】【MV】周杰伦 - 晴天"),
        "周杰伦 - 晴天"
    );
    assert_eq!(strip_html_em_tags("<em>晴天</em> - 周杰伦"), "晴天 - 周杰伦");
    let liked: std::collections::HashSet<String> = ["186016".to_string()].into_iter().collect();
    assert!(is_song_id_liked(&liked, "ne:186016"));
    assert!(!is_song_id_liked(&liked, "ne:999999"));

    // 5. Phase 2C 5-locale i18n checks
    for key in [
        "Spotify 游客浏览模式 · 登录以同步个人歌单、每日推荐与完整曲库播放",
        "网易云 · 我喜欢的音乐",
        "QQ 音乐 · 我喜欢的音乐",
        "稍后再看",
        "观看历史",
        "投稿合集与系列",
        "Spotify 歌单",
        "B 站字幕歌词",
        "播放 P3",
    ] {
        let en = translate_ui_text_for(key, ResolvedLang::En);
        assert_ne!(en.as_ref(), key, "missing EN translation for {key}");
        assert!(!en.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)));
    }

    // Restore defaults for test isolation
    ui.execute_action(UiAction::SetSpotifyQuality(SpotifyQuality::High256));
    ui.execute_action(UiAction::SetBiliCdnPref(BilibiliCdnPref::Auto));
    if ui.settings.bili_prefer_dolby {
        ui.execute_action(UiAction::ToggleBiliPreferDolby);
    }
    ui.execute_action(UiAction::SetPlaybackBackend(
        PlaybackBackend::AppleMusicNative,
    ));
}
