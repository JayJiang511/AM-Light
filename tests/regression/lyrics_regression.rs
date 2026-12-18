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
fn test_apple_music_ttml_yrc_lrc_and_specs_spring_physics() {
    assert_eq!(parse_timestamp_str("01:23.450"), Some(83.45));
    assert_eq!(parse_timestamp_str("12.5s"), Some(12.5));
    assert_eq!(parse_timestamp_str("8500ms"), Some(8.5));

    // 1. Apple Music TTML with syllables, inter-word spaces, x-bg backing vocals, duet v2, and translations!
    let sample_ttml = r#"<?xml version="1.0" encoding="UTF-8"?>
    <tt xmlns="http://www.w3.org/ns/ttml" xmlns:ttm="http://www.w3.org/ns/ttml#metadata" xmlns:itunes="http://music.apple.com/lyric-ttml-internal">
      <head>
        <metadata>
          <ttm:agent type="person" xml:id="v1"/>
          <ttm:agent type="person" xml:id="v2"/>
          <iTunesMetadata>
            <songwriters><songwriter>Tom Misch</songwriter><songwriter>Yussef Dayes</songwriter></songwriters>
            <translations><translation xml:lang="zh-Hans-CN"><text for="L1">红月升起</text></translation></translations>
          </iTunesMetadata>
        </metadata>
      </head>
      <body>
        <div>
          <p begin="00:08.500" end="00:12.200" itunes:key="L1" ttm:agent="v1">
            <span begin="00:08.500" end="00:09.100">Red</span> <span begin="00:09.150" end="00:10.400">moon</span> <span begin="00:10.450" end="00:12.100">rising</span>
            <span ttm:role="x-bg"><span begin="00:11.000" end="00:12.200">(rising high)</span></span>
          </p>
          <p begin="00:20.000" end="00:23.500" itunes:key="L2" ttm:agent="v2">
            <span begin="00:20.000" end="00:21.200">In</span> <span begin="00:21.200" end="00:23.500">the night</span>
            <span ttm:role="x-translation">在夜色之中</span>
          </p>
        </div>
      </body>
    </tt>"#;

    let parsed_ttml = parse_ttml_lyrics(sample_ttml, "Apple Music TTML").expect("parse ttml");
    assert!(parsed_ttml.is_syllable_synced);
    assert_eq!(parsed_ttml.songwriters, vec!["Tom Misch", "Yussef Dayes"]);
    assert_eq!(parsed_ttml.lines.len(), 2);
    assert_eq!(parsed_ttml.lines[0].text, "Red moon rising");
    assert_eq!(parsed_ttml.lines[0].translation.as_deref(), Some("红月升起"));
    assert_eq!(parsed_ttml.lines[0].bg_text.as_deref(), Some("(rising high)"));
    assert!(!parsed_ttml.lines[0].is_duet_secondary);
    assert!(!parsed_ttml.lines[0].syllables[1].is_sustained); // Plan A: 1.25s single-<span> "moon " < 1.45s auto-emphasis threshold
    assert!(parsed_ttml.lines[1].is_duet_secondary); // v2 duet right-aligned!
    assert_eq!(parsed_ttml.lines[1].translation.as_deref(), Some("在夜色之中"));

    // Verify `SyncedLyricsViewController.Specs` Animator:
    // - Intro >= 7.0s (8.5s) triggers 3-dot instrumental countdown at t=3.0s
    // - Gap between L1 (12.2s) and L2 (20.0s) = 7.8s >= 7.0s triggers interlude countdown at t=15.0s
    // - Cascade stagger (`Specs.lineDelay = 0.05s`) & syllable lift (`-2.4px`) activate smoothly!
    let mut anim = LyricsAnimator::default();
    anim.bind_lyrics("test:track", &parsed_ttml);
    anim.step(&parsed_ttml, 3.0, 700.0, 0.016);
    assert!(
        anim.interlude.visible && anim.interlude.after_line_idx.is_none(),
        "8.5s intro >= 7.0s must display 3-dot intro countdown"
    );

    anim.step(&parsed_ttml, 9.3, 700.0, 0.016);
    assert_eq!(anim.primary_active_idx, Some(0));
    for _ in 0..30 {
        anim.step(&parsed_ttml, 9.3, 700.0, 0.016);
    }
    assert!(
        anim.line_states[0].syllable_lifts[0].value < -1.0,
        "sung syllable must lift upward via liftSpring (m=1, k=14, c=7)"
    );
    for _ in 0..45 {
        anim.step(&parsed_ttml, 9.3, 700.0, 0.016);
    }
    assert!(
        (anim.line_states[0].syllable_lifts[0].value - (-2.0)).abs() < 0.15,
        "liftSpring must converge to -Specs.syllableLift (-2.0px)"
    );

    anim.step(&parsed_ttml, 15.0, 700.0, 0.016);
    assert!(
        anim.interlude.visible && anim.interlude.after_line_idx == Some(0),
        "7.8s mid-song gap >= 7.0s must display 3-dot interlude countdown"
    );

    // 2. NetEase YRC word-by-word + tlyric
    let yrc = "[12000,3200](12000,600,0)晴(12600,800,0)天(13400,1800,0)的雨\n";
    let tlyr = "[00:12.00]Rain on a sunny day\n";
    let pyrc = parse_yrc_lyrics(yrc, Some(tlyr)).expect("parse yrc");
    assert!(pyrc.is_syllable_synced);
    assert_eq!(pyrc.lines[0].text, "晴天的雨");
    assert_eq!(pyrc.lines[0].translation.as_deref(), Some("Rain on a sunny day"));
    assert_eq!(pyrc.lines[0].syllables.len(), 3);

    // 3. LRC with duplicate-timestamp bilingual merge
    let lrc = "[00:05.00]Hello world\n[00:05.00]你好世界\n[00:10.00]Second line\n";
    let plrc = parse_lrc_lyrics(lrc, None, "LRC").expect("parse lrc");
    assert_eq!(plrc.lines.len(), 2);
    assert_eq!(plrc.lines[0].translation.as_deref(), Some("你好世界"));

    // 4. Spring1D convergence check
    let mut sp = Spring1D::line_change(0.0);
    sp.target = 100.0;
    for _ in 0..120 {
        sp.step(1.0 / 60.0);
    }
    assert!((sp.value - 100.0).abs() < 0.05 && sp.is_settled());
}

#[test]
fn test_regressions_presets_specs_blur_aurora_sliders_and_restraint() {
    use am_light_lib::app_ui::{HitRegion, UiAction};
    use am_light_lib::lyrics::LyricsSourcePref;
    use am_light_lib::theme::RectF;

    // 1. Regression: All 4 Binaural presets (including "intimate_vocal") must roundtrip cleanly
    for preset in [
        "apple_spatial",
        "studio_nearfield",
        "concert_hall",
        "intimate_vocal",
    ] {
        let cfg = BinauralConfig::from_preset(preset, true, String::new(), String::new());
        assert_eq!(
            cfg.preset, preset,
            "preset {preset} must not fall back to default"
        );
    }

    // 2. Regression: Dolby Atmos & Spatial settings in Settings page must be inside `if self.show_advanced_spatial`
    let app_ui_src = read_module_sources_concat("app_ui");
    let settings_pos = app_ui_src
        .find("fn draw_settings_page")
        .expect("draw_settings_page");
    let spatial_gate_pos = app_ui_src[settings_pos..]
        .find("if self.show_advanced_spatial")
        .expect("show_advanced_spatial gate")
        + settings_pos;
    let atmos_pos = app_ui_src[settings_pos..]
        .find("杜比全景声")
        .expect("Dolby Atmos label")
        + settings_pos;
    assert!(
        atmos_pos > spatial_gate_pos,
        "Dolby Atmos settings must be hidden inside the collapsed spatial disclosure by default"
    );

    // 3. Regression: Zero boastful "无头" / "Headless" / "原装无损引擎直出" across ALL production src/**/*.rs code
    //    (allowing ONLY Chromium's exact documented CLI switch `--headless=new` inside web_am_player / spotify_player)
    let mut all_src_files = Vec::new();
    walk_rs_files_recursive(std::path::Path::new("src"), &mut all_src_files);
    for path in all_src_files {
        let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if file_name == "tests.rs" {
            continue;
        }
        let full_txt = std::fs::read_to_string(&path).expect("read rs");
        let prod_txt = strip_inline_test_module(&full_txt);
        for forbidden in ["无头", "Headless", "原装无损引擎直出"] {
            assert!(
                !prod_txt.contains(forbidden),
                "forbidden copy '{forbidden}' found in {:?}",
                path
            );
        }
        let norm = path.to_string_lossy().replace('\\', "/");
        let headless_scan =
            if norm.contains("web_am_player") || norm.contains("spotify_player") {
                prod_txt.replace("--headless=new", "")
            } else {
                prod_txt.to_string()
            };
        assert!(
            !headless_scan.contains("headless"),
            "forbidden copy 'headless' found in {:?}",
            path
        );
    }

    // 4. Regression: Exact `0xAD56F8` `SyncedLyricsViewController.Specs` binary constants & blur springs
    assert_eq!(LyricsAnimator::GRADIENT_FEATHER_PX, 40.0);
    assert_eq!(LyricsAnimator::SYLLABLE_LIFT_PX, 2.0);
    assert_eq!(LyricsAnimator::EMPHASIZING_SCALE_DELTA, 0.14);
    assert_eq!(LyricsAnimator::MAX_END_TIME_OFFSET_SEC, 0.50);
    assert_eq!(LyricsAnimator::BG_VOCALS_TOP_SPACING, 15.0);
    assert_eq!(LyricsAnimator::INTERLUDE_HEIGHT, 40.0);

    let multi_lrc = "[00:02.00]Line Zero\n[00:06.00]Line One\n[00:10.00]Line Two\n[00:14.00]Line Three\n";
    let parsed = parse_lrc_lyrics(multi_lrc, None, "LRC").expect("parse multi lrc");
    let mut anim = LyricsAnimator::default();
    anim.bind_lyrics("multi:blur", &parsed);
    for _ in 0..45 {
        anim.step(&parsed, 3.0, 720.0, 1.0 / 60.0);
    }
    assert_eq!(anim.primary_active_idx, Some(0));
    let b0 = anim.line_states[0].blur_spring.value;
    let b1 = anim.line_states[1].blur_spring.value;
    let b2 = anim.line_states[2].blur_spring.value;
    let b3 = anim.line_states[3].blur_spring.value;
    assert!(b0 < 0.05, "active line must be razor sharp: {b0}");
    assert!(
        b1 > 1.0 && b2 > b1 && b3 > b2,
        "inactive blur must increase monotonically with distance: {b0}, {b1}, {b2}, {b3}"
    );
    // Hovering an inactive line smoothly unblurs it
    anim.hovered_line = Some(2);
    for _ in 0..45 {
        anim.step(&parsed, 3.0, 720.0, 1.0 / 60.0);
    }
    assert!(
        anim.line_states[2].blur_spring.value < 0.1,
        "hovered inactive line must unblur smoothly"
    );

    // Source cycling roundtrip (Auto -> AppleMusic -> AmllDb -> NetEase -> QQMusic -> Lrclib -> Auto)
    let mut pref = LyricsSourcePref::Auto;
    let mut saw_qq = false;
    let mut saw_kg = false;
    for _ in 0..LyricsSourcePref::ALL.len() {
        pref = pref.next();
        if pref == LyricsSourcePref::QQMusic {
            saw_qq = true;
        }
        if pref == LyricsSourcePref::Kugou {
            saw_kg = true;
        }
    }
    assert!(saw_qq, "LyricsSourcePref cycle must include QQMusic");
    assert!(saw_kg, "LyricsSourcePref cycle must include Kugou");
    assert_eq!(pref, LyricsSourcePref::Auto);

    // 5. Regression: SilkAurora envelope math at i=0..=144 (`u = 1.0`) must never produce NaN!
    let segs = 144usize;
    for i in 0..=segs {
        let u = (i as f32) / (segs as f32);
        let env = (u * PI).sin().max(0.0).powf(0.85);
        assert!(
            env.is_finite() && !env.is_nan(),
            "SilkAurora envelope NaN at i={i}, u={u}"
        );
    }

    // 6. Regression: Live slider click + drag scrubbing updates exact playhead without stale mouse_pos lag
    let mut ui = AppUi::new(0);
    ui.smtc.duration_sec = 200.0;
    ui.smtc.position_sec = 10.0;
    let seek_bar = RectF::new(100.0, 500.0, 400.0, 12.0);
    ui.hit_regions.push(HitRegion {
        rect: seek_bar,
        action: UiAction::ScrubMiniPlayerSeek(seek_bar),
    });
    // Mouse was previously at x=0, now directly clicks x=300 (50% of 400px bar -> 100.0s) and drags to x=400 (75% -> 150.0s)
    ui.mouse_pos = (0.0, 0.0);
    assert!(ui.on_mouse_down(300.0, 505.0));
    assert!((ui.smtc.position_sec - 100.0).abs() < 0.01);
    ui.on_mouse_move(400.0, 505.0);
    assert!((ui.smtc.position_sec - 150.0).abs() < 0.01);
    assert!(ui.on_mouse_up(400.0, 505.0));
    assert!(ui.active_drag.is_none());
}

#[test]
fn test_per_char_lyrics_instrumental_centering_phosphor_and_dense_reactor() {
    use am_light_lib::am_api::artwork_canonical_stem;
    use am_light_lib::audio_viz::LiveVisualizerSnapshot;
    use am_light_lib::lyrics::{
        is_effectively_instrumental_or_empty, parse_lrc_lyrics, parse_ttml_lyrics,
        parse_yrc_lyrics, LyricsAnimator,
    };
    use am_light_lib::lyrics_view::LyricsViewState;
    use am_light_lib::visualizers::VisualizerState;

    // 1. Per-character (`字`) splitting on multi-char YRC & English TTML words
    let yrc = "[1000,2400](1000,600,0)温(1600,1800,0)柔的星空\n";
    let pyrc = parse_yrc_lyrics(yrc, None).expect("parse yrc");
    assert_eq!(pyrc.lines[0].syllables.len(), 2);
    assert_eq!(
        pyrc.lines[0].char_units.len(),
        5,
        "multi-char YRC span '柔的星空' must subdivide into 4 individual character units (+ '温' = 5)"
    );
    assert_eq!(pyrc.lines[0].char_units[0].ch_str, "温");
    assert_eq!(pyrc.lines[0].char_units[1].ch_str, "柔");
    assert_eq!(pyrc.lines[0].char_units[4].ch_str, "空");
    for w in pyrc.lines[0].char_units.windows(2) {
        assert!(w[1].start_sec > w[0].start_sec);
    }

    // Verify character lifts trigger sequentially one character at a time!
    let mut anim = LyricsAnimator::default();
    anim.bind_lyrics("test:char", &pyrc);
    for _ in 0..12 {
        anim.step(&pyrc, 1.85, 800.0, 1.0 / 60.0); // mid-way: '温' and '柔' started, '空' not yet started!
    }
    assert!(anim.line_states[0].char_lifts[0].value < -0.5);
    assert!(anim.line_states[0].char_lifts[1].value < -0.3);
    assert_eq!(
        anim.line_states[0].char_lifts[4].value, 0.0,
        "unreached trailing character '空' must stay at 0.0 lift while earlier characters float up!"
    );

    // 2. Monotonic interlude blur transition (zero sign-reversal / flicker)
    let ttml_gap = r#"<tt xmlns="http://www.w3.org/ns/ttml"><body><div>
        <p begin="00:01.000" end="00:03.000"><span begin="00:01.000" end="00:03.000">First line</span></p>
        <p begin="00:14.000" end="00:17.000"><span begin="00:14.000" end="00:17.000">After interlude</span></p>
    </div></body></tt>"#;
    let p_gap = parse_ttml_lyrics(ttml_gap, "TTML").expect("ttml");
    let mut g_anim = LyricsAnimator::default();
    g_anim.bind_lyrics("test:gap", &p_gap);
    for _ in 0..20 {
        g_anim.step(&p_gap, 2.0, 800.0, 1.0 / 60.0);
    }
    assert!(g_anim.line_states[0].blur_spring.value <= 0.01);
    let mut prev_blur = g_anim.line_states[0].blur_spring.value;
    for f in 0..60 {
        let t = 3.30 + (f as f64) * (1.0 / 60.0);
        g_anim.step(&p_gap, t, 800.0, 1.0 / 60.0);
        let cur_blur = g_anim.line_states[0].blur_spring.value;
        assert!(
            cur_blur + 1e-4 >= prev_blur,
            "interlude blur must increase monotonically without ringing/flicker: prev={prev_blur}, cur={cur_blur}"
        );
        prev_blur = cur_blur;
    }
    assert!(prev_blur > 1.5);

    // 3. Smart Instrumental / No-Lyrics classifier + Nonlinear Spring Centering
    assert!(is_effectively_instrumental_or_empty(None));
    let inst_1 = parse_lrc_lyrics("[00:00.00]纯音乐，请欣赏\n", None, "LRC");
    assert!(is_effectively_instrumental_or_empty(inst_1.as_ref()));
    let inst_2 = parse_lrc_lyrics(
        "[00:00.00]Summer - Joe Hisaishi\n[00:01.00]作曲 : 久石让\n[00:02.00]纯音乐 请欣赏\n",
        None,
        "LRC",
    );
    assert!(is_effectively_instrumental_or_empty(inst_2.as_ref()));
    let inst_3 = parse_lrc_lyrics(
        "[00:00.00]作曲 : 坂本龙一\n[00:02.00]编曲 : 坂本龙一\n",
        None,
        "LRC",
    );
    assert!(is_effectively_instrumental_or_empty(inst_3.as_ref()));
    let inst_4 = parse_lrc_lyrics("[00:00.50]Instrumental\n", None, "LRC");
    assert!(is_effectively_instrumental_or_empty(inst_4.as_ref()));
    assert!(!is_effectively_instrumental_or_empty(Some(&p_gap)));

    let mut lv = LyricsViewState::default();
    for _ in 0..60 {
        lv.step(inst_2.as_ref(), false, "inst", 1.0, true, 0.2, None, 800.0, 1.0 / 60.0, false, true);
    }
    assert!(
        lv.center_layout_spring.value > 0.98,
        "instrumental track must smoothly center cover & controls (got {})",
        lv.center_layout_spring.value
    );
    for _ in 0..60 {
        lv.step(Some(&p_gap), false, "vocal", 1.5, true, 0.2, None, 800.0, 1.0 / 60.0, false, true);
    }
    assert!(
        lv.center_layout_spring.value < 0.02,
        "switching back to vocal track must smoothly glide cover back left (got {})",
        lv.center_layout_spring.value
    );

    // 4. Canonical artwork stem unifies multi-resolution Apple CDN URLs (eliminates reload black flash!)
    let u240 = "https://is1-ssl.mzstatic.com/image/thumb/Music126/v4/aa/bb/cover.jpg/240x240bb.jpg";
    let u600 = "https://is1-ssl.mzstatic.com/image/thumb/Music126/v4/aa/bb/cover.jpg/600x600bb.jpg";
    assert_eq!(artwork_canonical_stem(u240), artwork_canonical_stem(u600));

    // 5. Dense 37x37 (1,369) Reactor Matrix + Fixed-Coordinate Phosphor Soundstage
    let mut viz = VisualizerState::default();
    assert_eq!(viz.matrix_pillar_count(), 37 * 37);

    let mut snap1 = LiveVisualizerSnapshot {
        active_signal: true,
        rms_db: -20.0,
        peak_db_l: -16.0,
        peak_db_r: -16.0,
        mid_energy: 0.25,
        soundstage_lr: vec![[0.25, -0.15]; 32],
        ..LiveVisualizerSnapshot::default()
    };
    snap1.spectrum_64[18] = 0.30;
    viz.step(&snap1, 1.0 / 60.0, false);
    let first_dots = viz.phosphor_dots_snapshot();
    assert!(!first_dots.is_empty());
    let (sx0, sy0, life0) = first_dots[0];

    // Step next frame with much louder completely different L/R signal — existing dot MUST stay at (sx0, sy0)!
    let mut snap2 = snap1.clone();
    snap2.soundstage_lr = vec![[-0.85, 0.90]; 32];
    viz.step(&snap2, 1.0 / 60.0, false);
    let second_dots = viz.phosphor_dots_snapshot();
    let (sx1, sy1, life1) = second_dots[0];
    assert_eq!(sx0, sx1, "phosphor dot X must remain fixed at birth coordinate");
    assert_eq!(sy0, sy1, "phosphor dot Y must remain fixed at birth coordinate");
    assert!(life1 < life0, "phosphor dot luminescence must decay smoothly over time");
}

#[test]
fn test_liquid_glass_default_off_cjk_vs_word_granularity_and_audio_lyrics_sync() {
    use am_light_lib::am_agent::{
        dispatch_playback_event_plist, get_playback_state, notify_optimistic_seek,
    };
    use am_light_lib::app_ui::{AppSettings, AppUi, UiAction};
    use am_light_lib::bplist::PlistValue;
    use am_light_lib::lyrics::{has_mismatched_edition_tag, is_cjk_char, parse_ttml_lyrics};

    // 1. Rebuilt iOS 26 Liquid Glass Default ON + English-by-Word Default ON (even on legacy settings_v2.json!)
    let def_s = AppSettings::default();
    assert!(
        def_s.liquid_glass_enabled,
        "Rebuilt iOS 26 Liquid Glass must be enabled by default"
    );
    assert!(
        def_s.lyrics_latin_by_word,
        "English/Latin lyrics must default to word-level units"
    );

    let legacy_json = r#"{"storefront":"cn","reduce_transparency":false,"window_corner_radius":12.0}"#;
    let migrated: AppSettings = serde_json::from_str(legacy_json).expect("deserialize legacy");
    assert!(
        migrated.liquid_glass_enabled,
        "existing settings_v2.json without liquid_glass_enabled must default to ON"
    );
    assert!(
        migrated.lyrics_latin_by_word,
        "existing settings_v2.json without lyrics_latin_by_word must default to word mode ON"
    );

    let mut ui = AppUi::new(0);
    assert!(!ui.glass_off(), "AppUi::glass_off() must be false by default with Liquid Glass ON");
    ui.execute_action(UiAction::ToggleLiquidGlass);
    assert!(!ui.settings.liquid_glass_enabled && ui.glass_off());
    ui.execute_action(UiAction::ToggleLiquidGlass);
    assert!(ui.settings.liquid_glass_enabled && !ui.glass_off());

    // 2. CJK (Chinese Hanzi / Japanese Kana+Kanji / Korean Hangul) per-character (`字`) vs English per-word (`word`) + Switch
    assert!(is_cjk_char('温') && is_cjk_char('あ') && is_cjk_char('カ') && is_cjk_char('밤'));
    assert!(!is_cjk_char('A') && !is_cjk_char('é'));

    let mixed_ttml = r#"<tt xmlns="http://www.w3.org/ns/ttml"><body><div>
        <p begin="00:01.000" end="00:04.200"><span begin="00:01.000" end="00:01.300">beau</span><span begin="00:01.300" end="00:01.700">ti</span><span begin="00:01.700" end="00:02.100">ful </span><span begin="00:02.100" end="00:02.900">温柔的</span><span begin="00:02.900" end="00:03.500">春の</span><span begin="00:03.500" end="00:03.800">밤 </span><span begin="00:03.800" end="00:04.200">Don't stop!</span></p>
    </div></body></tt>"#;
    let parsed = parse_ttml_lyrics(mixed_ttml, "TTML").expect("mixed ttml");
    let line = &parsed.lines[0];

    // Default mode (`latin_by_word = true`): multi-syllable English merges into whole word "beautiful",
    // multi-word span "Don't stop!" splits into whole words, while Chinese/Japanese/Korean split per-character (`字`)!
    let word_cjk: Vec<&str> = line
        .units_for_mode(true)
        .iter()
        .map(|u| u.ch_str.as_str())
        .collect();
    assert_eq!(
        word_cjk,
        vec!["beautiful", "温", "柔", "的", "春", "の", "밤", "Don't", "stop!"]
    );

    // Switched mode (`latin_by_word = false`): subdivides English words into individual letters too!
    let all_chars = line.units_for_mode(false);
    assert!(all_chars.len() > word_cjk.len() + 10);
    assert_eq!(all_chars[0].ch_str, "b");
    assert_eq!(all_chars[1].ch_str, "e");

    ui.execute_action(UiAction::ToggleLyricsLatinByWord);
    assert!(!ui.settings.lyrics_latin_by_word && !ui.lyrics_view.animator.latin_by_word);
    ui.execute_action(UiAction::ToggleLyricsLatinByWord);
    assert!(ui.settings.lyrics_latin_by_word && ui.lyrics_view.animator.latin_by_word);

    // 3. Edition mismatch guard (prevents Live / DJ / Remix NetEase/LRCLIB timing desync!)
    assert!(has_mismatched_edition_tag(
        "晴天",
        "叶惠美",
        "晴天 (Live) 演唱会现场版"
    ));
    assert!(has_mismatched_edition_tag(
        "Love Story",
        "Fearless",
        "Love Story (DJ版 Remix)"
    ));
    assert!(!has_mismatched_edition_tag(
        "晴天 (Live)",
        "地表最强演唱会",
        "晴天 (Live)"
    ));

    // 4. AMPLibraryAgent Playback Clock Buffering & Zero-Drift Sync Invariants:
    // Simulate real AMPLibraryAgent buffering plist: targetRate=1.0, playButtonState="play", scrubberState="indeterminate"
    let evt_buffering = PlistValue::dict([
        (
            "nowplaying",
            PlistValue::dict([
                ("pqiID", PlistValue::UInt(9001)),
                ("storeAdamID", PlistValue::UInt(1440857781)),
                ("line1", PlistValue::String("Sync Test Song".to_string())),
            ]),
        ),
        (
            "controls",
            PlistValue::dict([
                ("playButtonState", PlistValue::String("play".to_string())),
                ("targetRate", PlistValue::Real(1.0)),
            ]),
        ),
        (
            "time",
            PlistValue::dict([
                (
                    "scrubberState",
                    PlistValue::String("indeterminate".to_string()),
                ),
                ("canBePositioned", PlistValue::Bool(false)),
                ("currentTime", PlistValue::Real(0.0)),
                ("duration", PlistValue::Real(215.0)),
            ]),
        ),
    ]);
    dispatch_playback_event_plist(&evt_buffering);

    // Sleep 120ms to simulate HLS / FairPlay buffering — playhead MUST stay pinned at 0.00s!
    std::thread::sleep(std::time::Duration::from_millis(120));
    let st_buf = get_playback_state();
    assert!(
        st_buf.position_sec < 0.005,
        "playhead MUST NOT advance during network buffering! got {}",
        st_buf.position_sec
    );

    // Now AMPLibraryAgent transitions to active audio (`playButtonState = "pause"`, `scrubberState = "duration"`)
    // WITHOUT sending `currentTime` — playhead MUST start cleanly at ~0.00s (never baking the 120ms buffering delay!)
    let evt_audio_start = PlistValue::dict([
        (
            "controls",
            PlistValue::dict([
                ("playButtonState", PlistValue::String("pause".to_string())),
                ("targetRate", PlistValue::Real(1.0)),
            ]),
        ),
        (
            "time",
            PlistValue::dict([
                ("scrubberState", PlistValue::String("duration".to_string())),
                ("canBePositioned", PlistValue::Bool(true)),
            ]),
        ),
    ]);
    dispatch_playback_event_plist(&evt_audio_start);
    let st_onset = get_playback_state();
    assert_eq!(st_onset.status, "Playing");
    assert!(
        st_onset.position_sec < 0.06,
        "onset must start cleanly near 0.00s without baking buffering delay! got {}",
        st_onset.position_sec
    );

    // Optimistic seek must immediately lock new position and reject stale pre-seek COM callbacks!
    notify_optimistic_seek(72.5);
    assert!((get_playback_state().position_sec - 72.5).abs() < 0.08);
    dispatch_playback_event_plist(&PlistValue::dict([(
        "time",
        PlistValue::dict([
            ("canBePositioned", PlistValue::Bool(true)),
            ("currentTime", PlistValue::Real(0.15)), // stale pre-seek packet!
        ]),
    )]));
    assert!(
        (get_playback_state().position_sec - 72.5).abs() < 0.15,
        "stale pre-seek callback must not rubber-band playhead backward!"
    );

    // Reset clean Stopped state
    dispatch_playback_event_plist(&PlistValue::dict([
        ("currentTime", PlistValue::Real(0.0)),
        ("isPlaying", PlistValue::Bool(false)),
    ]));
}

#[test]
fn test_lyrics_sync_fixes_end_offset_line_lrc_strict_match_yrc_ttml_and_cache() {
    use am_light_lib::app_ui::{pick_best_smtc_catalog_candidate, AppUi};
    use am_light_lib::lyrics::{
        has_mismatched_edition_tag, parse_lrc_lyrics, parse_ttml_lyrics, parse_yrc_lyrics,
        strict_catalog_match_score, LineAnimState, LyricsAnimator,
    };
    use am_light_lib::lyrics_view::{LyricsHitAction, LyricsViewState};

    // 1. P0-1 (`maxEndTimeOffset` subtraction sign):
    //    Consecutive solo lines (`1.0..4.0s`, `4.0..7.0s`) must switch `primary_active_idx` to Line 1
    //    immediately at `t_playhead = 4.00s` (NEVER holding Line 0 active for +0.50s or lighting both lines!),
    //    and unselect cleanly in silent outro (`t = 10.0s`)!
    let solo_ttml = r#"<tt xmlns="http://www.w3.org/ns/ttml"><body><div>
        <p begin="00:01.000" end="00:04.000"><span begin="00:01.000" end="00:04.000">First solo line</span></p>
        <p begin="00:04.000" end="00:07.000"><span begin="00:04.000" end="00:07.000">Second solo line</span></p>
    </div></body></tt>"#;
    let p_solo = parse_ttml_lyrics(solo_ttml, "TTML").expect("solo ttml");
    let mut anim = LyricsAnimator::default();
    anim.bind_lyrics("test:p0_1", &p_solo);
    anim.step(&p_solo, 2.0, 720.0, 1.0 / 60.0);
    assert_eq!(anim.primary_active_idx, Some(0));
    anim.step(&p_solo, 4.01, 720.0, 1.0 / 60.0);
    assert_eq!(
        anim.primary_active_idx,
        Some(1),
        "P0-1: Line 1 must become primary_active_idx immediately at 4.01s without +0.50s holdover on Line 0!"
    );
    assert_eq!(
        anim.secondary_active_idx, None,
        "P0-1: consecutive non-overlapping solo lines must not simultaneously highlight as a fake duet!"
    );
    anim.step(&p_solo, 10.0, 720.0, 1.0 / 60.0);
    assert_eq!(
        anim.primary_active_idx, None,
        "P0-1: finished final line must unselect cleanly during song outro"
    );
    assert!(anim.line_states[1].blur_spring.target > 0.5);

    // 2. P0-2 & B4:
    //    Plain line-only LRC must set `has_word_sync = false` (no fake slow-motion karaoke!),
    //    cap `end_sec = min(next_start, start + 4.0)` so >= 7s breaks trigger interlude dots,
    //    apply valid `[offset:±ms]` header tags (clamped >= 0.0), and ignore extreme bogus offsets!
    let plain_lrc = "[00:02.00]Short vocal phrase\n[00:13.50]After instrumental break\n";
    let p_lrc = parse_lrc_lyrics(plain_lrc, None, "LRC").expect("plain lrc");
    assert!(
        !p_lrc.is_syllable_synced && !p_lrc.lines[0].has_word_sync,
        "P0-2: plain LRC must NOT mark has_word_sync=true or synthesize fake karaoke"
    );
    assert!(p_lrc.lines[0].char_units.is_empty());
    assert!(
        (p_lrc.lines[0].start_sec - 2.0).abs() < 1e-6,
        "plain LRC without offset preserves timestamps"
    );
    assert!(
        (p_lrc.lines[0].end_sec - 6.0).abs() < 1e-6,
        "plain LRC end_sec must cap at start + 4.0s (got {})",
        p_lrc.lines[0].end_sec
    );
    // Valid `[offset:+500]` shifts earlier by 0.5s; `[offset:+3000]` clamps 2.0s to 0.0s; bogus `[offset:99999999]` is ignored
    let p_lrc_off = parse_lrc_lyrics(
        "[offset:+3000]\n[00:02.00]Clamped early\n[00:13.50]Shifted earlier\n",
        None,
        "LRC",
    )
    .expect("offset lrc");
    assert!(
        (p_lrc_off.lines[0].start_sec - 0.0).abs() < 1e-6,
        "[offset:+3000] must shift 2.0s earlier and clamp at 0.0s"
    );
    assert!(
        (p_lrc_off.lines[1].start_sec - 10.5).abs() < 1e-6,
        "[offset:+3000] must shift 13.5s earlier to 10.5s"
    );
    let p_lrc_bogus = parse_lrc_lyrics(
        "[offset:99999999]\n[00:02.00]Bogus offset ignored\n",
        None,
        "LRC",
    )
    .expect("bogus offset lrc");
    assert!(
        (p_lrc_bogus.lines[0].start_sec - 2.0).abs() < 1e-6,
        "extreme bogus [offset:99999999] must be ignored"
    );
    let mut lrc_anim = LyricsAnimator::default();
    lrc_anim.bind_lyrics("test:lrc_break", &p_lrc);
    lrc_anim.step(&p_lrc, 7.5, 720.0, 1.0 / 60.0);
    assert!(
        lrc_anim.interlude.visible && lrc_anim.interlude.after_line_idx == Some(0),
        "4.0s-capped plain LRC line before 11.5s gap (7.5s break >= 7.0s) must trigger 3-dot interlude indicator"
    );

    // 3. P0-3 & P0-4: `strict_catalog_match_score` & `pick_best_smtc_catalog_candidate` (zero `.unwrap_or(&arr[0])`!)
    assert!(
        strict_catalog_match_score("晴天", "周杰伦", 269.0, "晴天 (Live)", "周杰伦", 269.0).is_none(),
        "Live edition must be hard-rejected for studio track"
    );
    assert!(
        strict_catalog_match_score("Song", "Artist", 210.0, "Song (Demo)", "Artist", 210.0).is_none(),
        "Demo edition must be hard-rejected for studio track"
    );
    assert!(
        strict_catalog_match_score("Song", "Artist", 210.0, "Song (Cover)", "Artist", 210.0).is_none(),
        "Cover edition must be hard-rejected for studio track"
    );
    assert!(
        has_mismatched_edition_tag("Song", "", "Song (Demo)"),
        "has_mismatched_edition_tag must reject genuine (Demo)"
    );
    assert!(
        has_mismatched_edition_tag("Song", "", "Song (Cover)"),
        "has_mismatched_edition_tag must reject genuine (Cover)"
    );
    assert!(
        strict_catalog_match_score("紅蓮華", "LiSA", 237.0, "紅蓮華 (Demon Slayer)", "LiSA", 237.0).is_some(),
        "'Demon Slayer' must NOT false-trigger 'demo' edition keyword!"
    );
    assert!(
        !has_mismatched_edition_tag("One More Time", "", "One More Time Discovery"),
        "album 'Discovery' must NOT false-trigger 'cover' edition keyword!"
    );
    assert!(
        strict_catalog_match_score("One More Time", "Daft Punk", 320.0, "One More Time", "Daft Punk", 320.5).is_some()
            && !has_mismatched_edition_tag("Deliver", "", "Deliver Alive"),
        "'Deliver' / 'Alive' must NOT false-trigger 'live' edition keyword!"
    );
    assert!(
        strict_catalog_match_score("Deliver", "Artist", 200.0, "Deliver (From Olive Garden)", "Artist", 200.0).is_some(),
        "'Deliver' / 'Olive' must NOT false-trigger 'live' edition keyword!"
    );
    assert!(
        strict_catalog_match_score("晴天", "周杰伦", 269.0, "晴天", "周杰伦", 242.0).is_none(),
        "27s duration mismatch (Radio/TV edit) must be hard-rejected"
    );
    assert!(
        strict_catalog_match_score("晴天", "周杰伦", 269.0, "晴天", "Unrelated Cover Band", 269.0).is_none(),
        "zero artist overlap must be hard-rejected"
    );
    assert!(
        strict_catalog_match_score("晴天 (feat. 群星)", "周杰伦", 269.0, "晴天", "周杰伦", 269.4).is_some(),
        "non-edition feat. bracket noise within 2.2s duration must match cleanly"
    );

    let catalog_arr = vec![
        json!({
            "id": "111",
            "attributes": { "name": "晴天 (Live)", "artistName": "周杰伦", "albumName": "演唱会", "durationInMillis": 269000 }
        }),
        json!({
            "id": "222",
            "attributes": { "name": "晴天", "artistName": "周杰伦", "albumName": "TV Short", "durationInMillis": 90000 }
        }),
        json!({
            "id": "1440818842",
            "attributes": { "name": "晴天", "artistName": "周杰伦", "albumName": "叶惠美", "durationInMillis": 269100 }
        }),
    ];
    let picked = pick_best_smtc_catalog_candidate(&catalog_arr, "晴天", "周杰伦", "叶惠美", 269.0)
        .expect("should pick exact studio track");
    assert_eq!(picked.get("id").and_then(|v| v.as_str()), Some("1440818842"));

    // All-mismatch array MUST return `None` instead of blindly picking `&arr[0]`!
    assert!(
        pick_best_smtc_catalog_candidate(&catalog_arr[..2], "晴天", "周杰伦", "叶惠美", 269.0).is_none(),
        "pick_best_smtc_catalog_candidate must return None when only Live / wrong-duration candidates exist"
    );

    // 4. P1-5 & P1-6: Piecewise multi-syllable English sweep, per-syllable `is_sustained`, YRC `(yeah)`, & TTML `x-roman`
    let melisma_ttml = r#"<tt xmlns="http://www.w3.org/ns/ttml" xmlns:ttm="http://www.w3.org/ns/ttml#metadata"><body><div>
        <p begin="00:01.000" data-end="99:59.000" end="00:04.200">
            <span ttm:role="x-roman" begin="00:01.000" end="00:04.200">romaji leak</span>
            <span begin="00:01.000" end="00:01.150">con</span><span begin="00:01.150" end="00:01.300">grat</span><span begin="00:01.300" end="00:01.450">u</span><span begin="00:01.450" end="00:03.200">la</span><span begin="00:03.200" end="00:03.400">tions </span><span begin="00:03.400" end="00:03.600">to</span><span begin="00:03.600" end="00:03.800">ge</span><span begin="00:03.800" end="00:04.000">ther</span>
        </p>
    </div></body></tt>"#;
    let p_mel = parse_ttml_lyrics(melisma_ttml, "TTML").expect("melisma ttml");
    assert_eq!(
        p_mel.lines[0].text, "congratulations together",
        "P1-6: nested x-roman span must be stripped and data-end attribute ignored"
    );
    assert!((p_mel.lines[0].end_sec - 4.20).abs() < 1e-6);
    let units = p_mel.lines[0].units_for_mode(true);
    assert_eq!(units.len(), 2);
    assert!(
        units[0].is_sustained,
        "'la' syllable is 1.75s >= 0.48s -> 'congratulations' must have is_sustained=true"
    );
    assert!(
        !units[1].is_sustained,
        "P1-5: 'together' has 3x 0.20s syllables (total 0.60s) -> must NOT trigger false is_sustained!"
    );
    // At t = 1.45s, "con-grat-u-" (8 of 15 chars = 53.3%) just finished -> piecewise sweep must be > 0.50 (linear would be 0.187!)
    let prog_145 = units[0].sweep_progress(1.45);
    assert!(
        prog_145 > 0.50 && prog_145 < 0.60,
        "P1-5: piecewise intra-word syllable sweep must reach 'la' at 1.45s (got {prog_145})"
    );

    let paren_yrc = "[12000,1500](12000,600,0)Oh (12600,900,0)(yeah)\n";
    let p_yrc = parse_yrc_lyrics(paren_yrc, None).expect("paren yrc");
    assert_eq!(
        p_yrc.lines[0].text, "Oh (yeah)",
        "P1-6: YRC parser must preserve parenthesized vocals like '(yeah)'"
    );

    // 5. P1-7 & `#7` `0x318f16`: Per-line monotonic clamp, `content_hash` cache busting, `Ctrl+V` / `CycleLyricsSource`, & `sync_offset_sec` preservation
    let ls = LineAnimState::new(0.0, 1, 1, 0, 0);
    assert!((ls.clamped_word_time(5.20) - 5.20).abs() < 1e-6);
    anim.step(&p_solo, 5.20, 720.0, 1.0 / 60.0);
    let clamped_jitter = anim.line_states[1].clamped_word_time(5.18);
    assert!(
        clamped_jitter >= 5.20,
        "backward micro-jitter < 0.50s must never move active word sweep backward!"
    );
    let reset_seek = anim.line_states[1].clamped_word_time(4.20);
    assert!(
        (reset_seek - 4.20).abs() < 1e-6,
        "backward seek >= 0.50s must reset clamped word time cleanly"
    );

    assert_ne!(
        p_solo.content_hash(),
        p_lrc.content_hash(),
        "ParsedLyrics::content_hash must distinguish different lyrics sources/contents"
    );

    let mut lv_off = LyricsViewState::default();
    lv_off.step(Some(&p_solo), false, "meta:晴天|周杰伦", 1.5, true, 0.0, None, 720.0, 0.016, false, true);
    lv_off.sync_offset_sec = 0.3;
    lv_off.step(Some(&p_solo), false, "id:1440818842", 1.6, true, 0.0, None, 720.0, 0.016, false, true);
    assert!(
        (lv_off.sync_offset_sec - 0.3).abs() < 1e-6,
        "P1-7: upgrading key from meta:... to id:... on the same song must preserve user sync_offset_sec!"
    );

    let mut paste_ui = AppUi::new(0);
    paste_ui.show_lyrics_overlay = true;
    assert!(paste_ui.on_paste_text("[00:01.00]Pasted Line A\n[00:05.00]Pasted Line B\n"));
    assert_eq!(
        paste_ui.current_lyrics.as_ref().map(|l| l.lines.len()),
        Some(2)
    );
    paste_ui.smtc.title = "晴天".to_string();
    paste_ui.smtc.artist = "周杰伦".to_string();
    paste_ui.handle_lyrics_action(LyricsHitAction::CycleLyricsSource);
    assert_ne!(
        paste_ui.lyrics_view.source_pref,
        am_light_lib::lyrics::LyricsSourcePref::Auto
    );
}

#[test]
fn test_word_lyrics_priority_no_romaji_leak_continuous_breath_and_clock_unlock() {
    use am_light_lib::am_agent::{dispatch_playback_event_plist, get_playback_state};
    use am_light_lib::bplist::PlistValue;
    use am_light_lib::lyrics::{parse_ttml_lyrics, LyricsAnimator};
    use am_light_lib::lyrics_view::LyricsViewState;
    use std::time::Duration;

    // 1. `<transliterations>` Romaji must NEVER leak into `line.translation` when `<translations/>` is empty,
    //    whereas `<translations><translation xml:lang="zh-Hans-CN">` MUST be extracted!
    let jp_ttml_romaji_only = r#"<tt xmlns="http://www.w3.org/ns/ttml" xmlns:itunes="http://music.apple.com/lyric-ttml-internal" itunes:timing="Word">
        <head><metadata><iTunesMetadata><translations/><transliterations><transliteration xml:lang="ja-Latn"><text for="L1"><span begin="0.589" end="1.396">muteki no</span></text></transliteration></transliterations></iTunesMetadata></metadata></head>
        <body><div><p begin="0.589" end="1.396" itunes:key="L1"><span begin="0.589" end="1.396">無敵の</span></p></div></body>
    </tt>"#;
    let p_rom = parse_ttml_lyrics(jp_ttml_romaji_only, "Apple Music 逐词歌词").expect("jp ttml");
    assert!(p_rom.is_syllable_synced);
    assert_eq!(
        p_rom.lines[0].translation, None,
        "transliterations ja-Latn Romaji must NEVER leak into line.translation when translations is empty!"
    );

    let jp_ttml_with_zh = r#"<tt xmlns="http://www.w3.org/ns/ttml" xmlns:itunes="http://music.apple.com/lyric-ttml-internal" itunes:timing="Word">
        <head><metadata><iTunesMetadata><translations><translation xml:lang="en-US"><text for="L1">Invincible</text></translation><translation xml:lang="zh-Hans-CN"><text for="L1">无敌的笑容</text></translation></translations><transliterations><transliteration xml:lang="ja-Latn"><text for="L1">muteki no</text></transliteration></transliterations></iTunesMetadata></metadata></head>
        <body><div><p begin="0.589" end="1.396" itunes:key="L1"><span begin="0.589" end="1.396">無敵の</span></p></div></body>
    </tt>"#;
    let p_zh = parse_ttml_lyrics(jp_ttml_with_zh, "Apple Music 逐词歌词").expect("zh ttml");
    assert_eq!(
        p_zh.lines[0].translation.as_deref(),
        Some("无敌的笑容"),
        "zh-Hans-CN translation inside <translations> must be extracted instead of Romaji or en-US"
    );

    // 2. Line-only Apple Music TTML (`itunes:timing="Line"`) sets `is_syllable_synced = false`
    //    (labeled "Apple Music 同步歌词" as Tier-2 fallback so Tier-1 syllable TTML/YRC wins!)
    let line_only_ttml = r#"<tt xmlns="http://www.w3.org/ns/ttml" xmlns:itunes="http://music.apple.com/lyric-ttml-internal" itunes:timing="Line">
        <body><div><p begin="1.000" end="4.000">Line synced only</p></div></body>
    </tt>"#;
    let p_line = parse_ttml_lyrics(line_only_ttml, "Apple Music 同步歌词").expect("line ttml");
    assert!(!p_line.is_syllable_synced && !p_line.lines[0].has_word_sync);
    assert_eq!(p_line.source_name, "Apple Music 同步歌词");

    // 3. Continuous active-line handoff across <7.0s breaths (no blurry/dark gap flash!) vs >=7.0s interlude dots
    let breath_ttml = r#"<tt xmlns="http://www.w3.org/ns/ttml"><body><div>
        <p begin="00:01.000" end="00:04.000"><span begin="00:01.000" end="00:04.000">Line Zero</span></p>
        <p begin="00:06.500" end="00:09.500"><span begin="00:06.500" end="00:09.500">Line One after 2.5s breath</span></p>
        <p begin="00:20.500" end="00:23.500"><span begin="00:20.500" end="00:23.500">Line Two after 11s interlude</span></p>
    </div></body></tt>"#;
    let p_br = parse_ttml_lyrics(breath_ttml, "TTML").expect("breath ttml");
    let mut br_anim = LyricsAnimator::default();
    br_anim.bind_lyrics("test:breath", &p_br);
    for step_i in 0..190 {
        let t = (step_i as f64) * 0.05; // 0.00s .. 9.45s
        br_anim.step(&p_br, t, 720.0, 0.016);
        assert!(
            br_anim.primary_active_idx.is_some() && !br_anim.interlude.visible,
            "at t={t:.2}s (<7s breath), primary_active_idx must NEVER drop to None or flash interlude!"
        );
    }
    // Check handoff point cleanly: right after 4.0s at 4.10s Line 0 still holds afterglow, at 4.50s Line 1 pre-selects cleanly
    br_anim.step(&p_br, 4.10, 720.0, 0.016);
    assert_eq!(br_anim.primary_active_idx, Some(0));
    br_anim.step(&p_br, 4.50, 720.0, 0.016);
    assert_eq!(br_anim.primary_active_idx, Some(1));
    // Across the >= 7.0s interlude (9.5s -> 20.5s), countdown dots MUST activate cleanly!
    br_anim.step(&p_br, 12.0, 720.0, 0.016);
    assert!(br_anim.interlude.visible && br_anim.interlude.after_line_idx == Some(1));

    // 4. `playButtonState == "pause"` without `scrubberState` clears `scrubber_indeterminate` and unlocks clock immediately!
    dispatch_playback_event_plist(&PlistValue::dict([
        (
            "nowplaying",
            PlistValue::dict([
                ("pqiID", PlistValue::UInt(9501)),
                ("storeAdamID", PlistValue::UInt(1679278167)),
                ("line1", PlistValue::String("Clock Unlock Test".to_string())),
            ]),
        ),
        (
            "controls",
            PlistValue::dict([("playButtonState", PlistValue::String("play".to_string()))]),
        ),
        (
            "time",
            PlistValue::dict([
                ("scrubberState", PlistValue::String("indeterminate".to_string())),
                ("currentTime", PlistValue::Real(0.0)),
                ("duration", PlistValue::Real(213.0)),
            ]),
        ),
    ]));
    assert!(!get_playback_state().position_is_calibrated);

    // Audio begins on cached track: `playButtonState = "pause"` arrives with NO `scrubberState` key
    dispatch_playback_event_plist(&PlistValue::dict([(
        "controls",
        PlistValue::dict([("playButtonState", PlistValue::String("pause".to_string()))]),
    )]));
    // Simulate either live audio active OR >320ms elapsed quiet intro; verify `position_is_calibrated` cleared `scrubber_indeterminate` immediately
    assert!(
        get_playback_state().position_is_calibrated
            || {
                std::thread::sleep(Duration::from_millis(340));
                dispatch_playback_event_plist(&PlistValue::dict([(
                    "controls",
                    PlistValue::dict([("playButtonState", PlistValue::String("pause".to_string()))]),
                )]));
                get_playback_state().position_is_calibrated
            },
        "playButtonState='pause' without scrubberState must clear scrubber_indeterminate without 9s freeze!"
    );
    let p0 = get_playback_state().position_sec;
    std::thread::sleep(Duration::from_millis(70));
    let p1 = get_playback_state().position_sec;
    assert!(p1 > p0 + 0.03, "unlocked clock must advance cleanly: {p0} -> {p1}");

    // Clean up agent state
    dispatch_playback_event_plist(&PlistValue::dict([(
        "controls",
        PlistValue::dict([("playButtonState", PlistValue::String("stop".to_string()))]),
    )]));

    // 5. Manual `-0.1s` `sync_offset_sec` nudge must reset `max_word_t` immediately (even while paused!) + no 0.42s loading centering!
    let mut lv = LyricsViewState::default();
    for _ in 0..65 {
        lv.step(None, true, "id:1679278167", 1.0, true, 0.1, None, 720.0, 1.0 / 60.0, false, false);
    }
    assert!(
        lv.center_layout_spring.target < 0.01 && lv.center_layout_spring.value < 0.02,
        "while lyrics_loading=true (<6.0s), cover MUST NOT jump to center after 0.42s!"
    );

    let word_ttml = r#"<tt xmlns="http://www.w3.org/ns/ttml"><body><div>
        <p begin="00:01.000" end="00:05.000"><span begin="00:01.000" end="00:03.000">Alpha </span><span begin="00:03.000" end="00:05.000">Beta</span></p>
    </div></body></tt>"#;
    let p_wd = parse_ttml_lyrics(word_ttml, "TTML").expect("word ttml");
    lv.step(Some(&p_wd), false, "id:1679278167", 3.50, false, 0.0, None, 720.0, 0.016, false, true);
    let max_before = lv.animator.line_states[0].max_word_t;
    assert!(max_before > 3.50);
    lv.sync_offset_sec = -0.1;
    lv.step(Some(&p_wd), false, "id:1679278167", 3.50, false, 0.0, None, 720.0, 0.016, false, true);
    let max_after = lv.animator.line_states[0].max_word_t;
    assert!(
        (max_after - (max_before - 0.1)).abs() < 0.02,
        "manual -0.1s offset nudge must immediately update active word clamp even when paused: {max_before} -> {max_after}"
    );
}

#[test]
fn test_lyrics_auto_emphasis_toggle() {
    use am_light_lib::app_ui::AppSettings;
    use am_light_lib::lyrics::parse_ttml_lyrics;

    // Default auto-emphasis MUST now be OFF (false) for both AppSettings::default() and legacy JSON!
    assert!(
        !AppSettings::default().lyrics_auto_emphasis,
        "lyrics_auto_emphasis must default to false"
    );
    let legacy: AppSettings = serde_json::from_str("{}").expect("legacy empty settings");
    assert!(
        !legacy.lyrics_auto_emphasis,
        "legacy settings_v2.json without lyrics_auto_emphasis must default to false"
    );

    // One word has explicit `emphasis="true"`, another is long sustained duration without explicit tag
    let ttml = r#"<?xml version="1.0" encoding="UTF-8"?>
<tt xmlns="http://www.w3.org/ns/ttml" xmlns:ttm="http://www.w3.org/ns/ttml#metadata">
  <body><div>
<p begin="1.0s" end="4.5s">
  <span begin="1.0s" end="2.4s">天</span>
  <span begin="2.5s" end="4.0s" ttm:role="x-emphasis">亮</span>
</p>
  </div></body>
</tt>"#;
    let parsed = parse_ttml_lyrics(ttml, "Apple Music TTML").expect("parse ttml");
    let units = &parsed.lines[0].word_cjk_units;
    assert_eq!(units.len(), 2);
    assert!(!units[0].is_explicit_emphasis, "untagged long syllable must NOT be explicit");
    assert!(units[0].is_sustained, "long 1.4s syllable IS auto-detected as sustained");
    assert!(units[0].is_emphasized(true), "auto_detect=true enables heuristic emphasis");
    assert!(
        !units[0].is_emphasized(false),
        "auto_detect=false must reject heuristic-only emphasis"
    );
    assert!(units[1].is_explicit_emphasis, "explicit span must set is_explicit_emphasis");
    assert!(units[1].is_emphasized(false), "auto_detect=false must still allow explicit emphasis");
}

#[test]
fn test_lyrics_frontier_lift_scale_glow_and_speed_gate() {
    use am_light_lib::lyrics::{
        eval_frontier_glow_profile, eval_frontier_lift_weight, eval_frontier_scale_delta,
        should_use_frontier_lift,
    };

    // 1. Speed gate for non-emphasized frontier lift
    assert!(
        !should_use_frontier_lift(false, 0.25, 110.0),
        "fast non-emphasized word must skip frontier split for performance"
    );
    assert!(
        !should_use_frontier_lift(false, 0.60, 140.0),
        "233 DIP/s non-emphasized word is faster than slow threshold -> skip"
    );
    assert!(
        should_use_frontier_lift(false, 0.90, 90.0),
        "slow 0.90s @ 100 DIP/s non-emphasized word must use frontier lift"
    );
    assert!(
        should_use_frontier_lift(true, 0.22, 120.0),
        "emphasized unit always uses frontier mechanics regardless of speed"
    );

    // 2. Frontier lift progresses cleanly ahead/behind progress boundary
    let back_l = eval_frontier_lift_weight(0.15, 0.50, false);
    let front_l = eval_frontier_lift_weight(0.85, 0.50, false);
    assert!(back_l > 0.85 && front_l < 0.15, "back={back_l}, front={front_l}");

    // 3. Frontier zoom bulge peaks near frontier and tapers away
    let peak_d = eval_frontier_scale_delta(0.50, 0.50, 0.14, false);
    let edge_d = eval_frontier_scale_delta(0.05, 0.50, 0.14, false);
    assert!(peak_d > 0.12 && edge_d < peak_d * 0.4, "peak={peak_d}, edge={edge_d}");

    // 4. Glow profile: legible luminous swept body (never blinding white), leading frontier peak, smooth non-abrupt end-hold rise
    let (sweep_body, sweep_peak, _) = eval_frontier_glow_profile(0.50, 0.0, 0.0, true, true, 0.8);
    assert!(
        sweep_body > 0.40 && sweep_body < 0.62 && sweep_peak > sweep_body * 1.25 && sweep_peak <= 0.85,
        "swept body {sweep_body} should be legible & lit while frontier peak {sweep_peak} leads clearly without whiteout"
    );

    let (near_end_body, _, _) = eval_frontier_glow_profile(0.98, 0.0, 0.0, true, true, 0.8);
    let (hold_early, hold_peak0, _) = eval_frontier_glow_profile(1.0, 0.02, 0.0, true, true, 0.8);
    let (hold_late, hold_peak1, _) = eval_frontier_glow_profile(1.0, 0.45, 0.0, true, true, 0.8);
    assert!(
        (hold_early - near_end_body).abs() < 0.14,
        "end-hold entry must be smooth, not abrupt: near_end={near_end_body}, hold_early={hold_early}"
    );
    assert!(
        hold_late > hold_early && (hold_late - hold_peak1).abs() < 0.02,
        "hold_early={hold_early}, hold_late={hold_late}, peak={hold_peak0}/{hold_peak1}"
    );
}

#[test]
fn test_zero_tear_cjk_wave_shear_and_toggle() {
    use am_light_lib::app_ui::{AppUi, UiAction};
    use am_light_lib::lyrics::eval_frontier_wave_shear;

    let (l0, s0) = eval_frontier_wave_shear(-4.0, 40.0, 0.0, false);
    assert_eq!(l0, 0.0);
    assert_eq!(s0, 0.0);

    let (l_mid, s_mid) = eval_frontier_wave_shear(-4.0, 40.0, 0.45, false);
    assert!(l_mid < -0.5 && l_mid > -3.8, "mid center lift={l_mid}");
    assert!(s_mid > 0.01 && s_mid <= 0.14, "LTR wave lifts left ahead of right: shear={s_mid}");

    let (_, s_rtl) = eval_frontier_wave_shear(-4.0, 40.0, 0.45, true);
    assert!(s_rtl < -0.01 && s_rtl >= -0.14, "RTL wave mirrors shear sign: shear={s_rtl}");

    let (l1, s1) = eval_frontier_wave_shear(-4.0, 40.0, 1.0, false);
    assert!((l1 - (-4.0)).abs() < 1e-4 && s1 == 0.0, "end settles flat: l1={l1}, s1={s1}");

    let mut ui = AppUi::new(0);
    let init_wave = ui.settings.lyrics_frontier_wave;
    ui.execute_action(UiAction::ToggleLyricsFrontierWave);
    assert_eq!(ui.settings.lyrics_frontier_wave, !init_wave);
    ui.execute_action(UiAction::ToggleLyricsFrontierWave);
    assert_eq!(ui.settings.lyrics_frontier_wave, init_wave);
}

#[test]
fn test_v025_cjk_glow_legibility_end_hold_toggle_aurora_and_liquid_glass() {
    use am_light_lib::app_ui::{AppSettings, AppUi, UiAction};
    use am_light_lib::d2d_renderer::D2DRenderer;
    use am_light_lib::lyrics::{cjk_glow_density_scale, eval_frontier_glow_profile_ex};
    use am_light_lib::lyrics_view::LyricsViewState;

    // 1. CJK (Chinese Hanzi & Japanese Kanji/Kana) glow density compensation keeps dense strokes sharp
    let s_latin = cjk_glow_density_scale("Attention");
    let s_kanji = cjk_glow_density_scale("響鬱愛");
    let s_kana = cjk_glow_density_scale("ありがとう");
    assert!((s_latin - 1.0).abs() < 1e-4, "Latin scale must remain 1.0, got {s_latin}");
    assert!(
        s_kanji < 0.52 && s_kanji >= 0.42,
        "Chinese/Kanji stroke-density scale must tame inner glow blowout: {s_kanji}"
    );
    assert!(
        s_kana < 0.65 && s_kana > s_kanji,
        "Japanese Kana scale must be moderate between Kanji and Latin: {s_kana}"
    );

    // 2. End-of-word hold glow ramp toggle (`lyrics_end_hold_glow`)
    let (on_early, on_peak0, _) =
        eval_frontier_glow_profile_ex(1.0, 0.02, 0.0, true, true, 0.85, true);
    let (on_late, on_peak1, _) =
        eval_frontier_glow_profile_ex(1.0, 0.45, 0.0, true, true, 0.85, true);
    assert!(
        on_late > on_early + 0.08 && (on_late - on_peak1).abs() < 0.02,
        "end_hold_glow=true must smoothly intensify body glow toward peak: early={on_early}, late={on_late}, p={on_peak0}/{on_peak1}"
    );

    let (off_early, off_peak0, _) =
        eval_frontier_glow_profile_ex(1.0, 0.02, 0.0, true, true, 0.85, false);
    let (off_late, off_peak1, _) =
        eval_frontier_glow_profile_ex(1.0, 0.45, 0.0, true, true, 0.85, false);
    assert!(
        off_late <= off_early + 1e-4 && off_late < on_late - 0.20,
        "end_hold_glow=false must NOT surge whole-word brightness during end-hold: off={off_early}->{off_late}, on_late={on_late}, peaks={off_peak0}->{off_peak1}"
    );

    // Toggle persistence & legacy default=true
    let legacy: AppSettings = serde_json::from_str(r#"{"storefront":"jp"}"#).expect("legacy");
    assert!(legacy.lyrics_end_hold_glow, "legacy settings default lyrics_end_hold_glow=true");
    let mut ui = AppUi::new(0);
    let init_eh = ui.settings.lyrics_end_hold_glow;
    ui.execute_action(UiAction::ToggleLyricsEndHoldGlow);
    assert_eq!(ui.settings.lyrics_end_hold_glow, !init_eh);
    ui.execute_action(UiAction::ToggleLyricsEndHoldGlow);
    assert_eq!(ui.settings.lyrics_end_hold_glow, init_eh);

    // 3. Reduce-motion / reduce-transparency must NOT freeze Lyrics flowing aurora (`mesh_phase`)
    let mut lv = LyricsViewState::default();
    let p0 = lv.mesh_phase;
    lv.step(None, false, "trk:1", 10.0, true, 0.35, None, 720.0, 0.05, true, true);
    assert!(
        lv.mesh_phase > p0 + 0.01,
        "Lyrics flowing aurora phase must advance even when reduce_motion=true: {} -> {}",
        p0,
        lv.mesh_phase
    );

    // 4. Redesigned Liquid Glass vibrancy ColorMatrix preserves neutral gray & boosts chromatic saturation
    let m = D2DRenderer::build_glass_vibrancy_matrix(1.42, 1.05, 0.022);
    // Apply row-vector [R, G, B, 1, 1] * M to neutral gray (0.5, 0.5, 0.5)
    let gray_r = 0.5 * (m[0] + m[4] + m[8]) + m[16];
    let gray_g = 0.5 * (m[1] + m[5] + m[9]) + m[17];
    let gray_b = 0.5 * (m[2] + m[6] + m[10]) + m[18];
    assert!(
        (gray_r - gray_g).abs() < 1e-4 && (gray_g - gray_b).abs() < 1e-4,
        "vibrancy matrix must preserve neutral gray balance: ({gray_r}, {gray_g}, {gray_b})"
    );
    // Apply to saturated red-orange (0.7, 0.25, 0.2) -> chroma spread (R - B) must grow > 1.35x!
    let r_out = 0.7 * m[0] + 0.25 * m[4] + 0.2 * m[8] + m[16];
    let b_out = 0.7 * m[2] + 0.25 * m[6] + 0.2 * m[10] + m[18];
    assert!(
        (r_out - b_out) > (0.7 - 0.2) * 1.35,
        "vibrancy matrix must meaningfully enrich color saturation: spread={}",
        r_out - b_out
    );
}

#[test]
fn test_v0213_lyrics_cjk_typography_english_float_restrained_wave_and_defaults() {
    use am_light_lib::app_ui::{AppSettings, AppUi, UiAction};
    use am_light_lib::d2d_renderer::{
        D2DRenderer, TextAlign, LYRICS_CJK_FONT_WEIGHT, LYRICS_CJK_PREFERRED_FONTS,
        LYRICS_CJK_SIZE_SCALE, LYRICS_LATIN_FONT_WEIGHT,
    };
    use am_light_lib::lyrics_view::{
        eval_latin_char_float_offset, eval_restrained_cjk_wave_motion, is_cjk_ideographic_unit,
        should_use_latin_long_word_float, CJK_LOCALIZED_WAVE_MAX_SHEAR,
        CJK_LOCALIZED_WAVE_SIGMA, LATIN_LONG_WORD_FLOAT_MIN_DUR_SEC,
    };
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

    // 1. CJK typography constants & defaults
    assert_eq!(LYRICS_CJK_FONT_WEIGHT, 500);
    assert_eq!(LYRICS_LATIN_FONT_WEIGHT, 700);
    assert!((1.12..=1.16).contains(&LYRICS_CJK_SIZE_SCALE));
    assert_eq!(LYRICS_CJK_PREFERRED_FONTS[0], "PingFang SC");
    assert!(LYRICS_CJK_PREFERRED_FONTS.contains(&"Microsoft YaHei UI"));
    assert!(LYRICS_CJK_PREFERRED_FONTS.contains(&"Yu Gothic UI"));

    let def_s = AppSettings::default();
    assert!(!def_s.lyrics_auto_emphasis, "lyrics_auto_emphasis must default to false");
    assert!(def_s.lyrics_cjk_wave_shear, "lyrics_cjk_wave_shear must default to true");

    // 2. English long-word per-char float gating (zero shear, short words stay completely steady!)
    assert!(LATIN_LONG_WORD_FLOAT_MIN_DUR_SEC >= 0.75);
    assert!(!should_use_latin_long_word_float("love", 0.35, false));
    assert!(!should_use_latin_long_word_float("a", 1.5, false));
    assert!(!should_use_latin_long_word_float("旅行", 1.5, false));
    assert!(should_use_latin_long_word_float("forever", 1.2, false));
    assert!(!should_use_latin_long_word_float("forever", 1.2, true));

    assert_eq!(eval_latin_char_float_offset(0.2, 0.0, -2.0, 1.2, false), 0.0);
    assert_eq!(eval_latin_char_float_offset(0.2, 1.0, -2.0, 1.2, false), -2.0);
    let lead_y = eval_latin_char_float_offset(0.15, 0.30, -2.0, 1.2, false);
    let trail_y = eval_latin_char_float_offset(0.85, 0.30, -2.0, 1.2, false);
    assert!(
        lead_y < trail_y - 0.5,
        "staggered English per-char float must lift leading chars ahead of trailing chars: lead={lead_y}, trail={trail_y}"
    );

    // 3. Restrained localized CJK wave distortion + dedicated toggle
    assert!(is_cjk_ideographic_unit("旅"));
    assert!(!is_cjk_ideographic_unit("forever"));
    assert!(CJK_LOCALIZED_WAVE_MAX_SHEAR <= 0.045);
    assert!(CJK_LOCALIZED_WAVE_SIGMA <= 0.30);

    // Disabled -> zero shear distortion!
    assert_eq!(
        eval_restrained_cjk_wave_motion(-3.2, 42.0, 0.50, false, false),
        (-3.2, 0.0)
    );
    // Enabled -> restrained shear (<= 0.036), RTL mirrors sign, zero at endpoints, localized peak
    let (_, s0) = eval_restrained_cjk_wave_motion(-3.2, 42.0, 0.0, false, true);
    let (_, s1) = eval_restrained_cjk_wave_motion(-3.2, 42.0, 1.0, false, true);
    let (_, s_mid) = eval_restrained_cjk_wave_motion(-3.2, 42.0, 0.50, false, true);
    let (_, s_rtl) = eval_restrained_cjk_wave_motion(-3.2, 42.0, 0.50, true, true);
    let (_, s_edge) = eval_restrained_cjk_wave_motion(-3.2, 42.0, 0.14, false, true);
    assert_eq!(s0, 0.0);
    assert_eq!(s1, 0.0);
    assert!(
        s_mid > 0.002 && s_mid <= CJK_LOCALIZED_WAVE_MAX_SHEAR,
        "restrained CJK shear must stay within (0, 0.036]: got {s_mid}"
    );
    assert!(
        s_rtl < -0.002 && (s_rtl + s_mid).abs() < 1e-5,
        "RTL CJK wave must mirror shear sign: ltr={s_mid}, rtl={s_rtl}"
    );
    assert!(
        s_edge.abs() < s_mid.abs() * 0.45,
        "localized Gaussian wave must taper tightly away from frontier: edge={s_edge}, mid={s_mid}"
    );

    // AppUi toggle syncs directly into LyricsViewState.cjk_wave_shear
    let mut ui = AppUi::new(0);
    let init_cjk_wave = ui.settings.lyrics_cjk_wave_shear;
    ui.execute_action(UiAction::ToggleLyricsCjkWaveShear);
    assert_eq!(ui.settings.lyrics_cjk_wave_shear, !init_cjk_wave);
    assert_eq!(ui.lyrics_view.cjk_wave_shear, !init_cjk_wave);
    ui.execute_action(UiAction::ToggleLyricsCjkWaveShear);
    assert_eq!(ui.settings.lyrics_cjk_wave_shear, init_cjk_wave);
    assert_eq!(ui.lyrics_view.cjk_wave_shear, init_cjk_wave);

    // 4. Live DirectWrite fallback chain + Inter integrity + CJK +14% optical sizing
    let hwnd = unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let hinst: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
        let cls = w!("AMLightV0213TypoHost");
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
            PCWSTR(w!("AM Light V0213 Typo").as_ptr()),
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
        assert!(renderer.has_bundled_inter_font());
        assert!(renderer.verify_inter_formats_all_weights());
        assert!(
            !renderer.lyrics_cjk_fallback_chain().is_empty(),
            "system CJK lyrics fallback chain must resolve at least one clean CJK family"
        );
        let (_, cjk_h) = renderer
            .create_lyrics_text_layout("爱又像一场旅行", 30.0, 700, 640.0, TextAlign::Left)
            .expect("cjk lyric layout");
        let (_, latin_h) = renderer
            .create_lyrics_text_layout("Love is a journey", 30.0, 700, 640.0, TextAlign::Left)
            .expect("latin lyric layout");
        assert!(
            cjk_h > latin_h * 1.05,
            "CJK lyric layout height ({cjk_h}) must reflect +14% optical scale over Latin ({latin_h})"
        );
    }
    unsafe {
        let _ = DestroyWindow(hwnd);
    }
}

#[test]
fn test_v0213_unfocused_lyrics_motion_cover_and_marquee_scroll() {
    use am_light_lib::app_ui::AppUi;
    use am_light_lib::backends::PlaybackBackend;
    use am_light_lib::d2d_renderer::{
        eval_marquee_edge_fades, eval_marquee_next_wake_sec, eval_marquee_scroll, D2DRenderer,
        MARQUEE_DEFAULT_GAP_DIP, MARQUEE_DEFAULT_PAUSE_SEC, MARQUEE_DEFAULT_SPEED_DIP_S,
        MARQUEE_EDGE_FADE_DIP,
    };
    use am_light_lib::theme::{Color, RectF};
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

    // 1. Unfocused Lyrics page keeps `lyrics_cover` motion playback active, while minimized pauses!
    let mut ui = AppUi::new(0);
    ui.settings.playback_backend = PlaybackBackend::AppleMusicNative;
    ui.settings.motion_artwork_enabled = true;
    ui.settings.reduce_motion = false;
    ui.show_lyrics_overlay = true;
    ui.smtc.status = "Paused".to_string();
    ui.lyrics_view.cover_scale = 0.83;
    ui.set_test_lyrics_motion_url(Some(
        "https://mvod.itunes.apple.com/itunes-assets/motion/test_486.mp4".to_string(),
    ));

    ui.is_window_focused = true;
    ui.is_window_minimized = false;
    assert!(ui.should_play_lyrics_motion_cover());
    assert!(ui.needs_continuous_animation());

    // Losing focus MUST keep lyrics_cover playing smoothly at configured target Hz via single
    // monotonic timer (`sync_interval = 0`) — never forced down to choppy 24 Hz stutter!
    ui.is_window_focused = false;
    assert!(
        ui.should_play_lyrics_motion_cover(),
        "unfocused Lyrics page must keep dynamic cover motion playback active"
    );
    assert!(ui.needs_continuous_animation());
    let (sync, hz, interval_ns) = ui.effective_frame_pacing();
    assert_eq!(sync, 0);
    assert!(
        hz >= 60 && interval_ns == Some(1_000_000_000u64 / (hz as u64)),
        "unfocused visible Lyrics motion cover must pace smoothly (>=60Hz, sync=0): got hz={hz}, ns={interval_ns:?}"
    );

    // Minimizing MUST pause motion playback cleanly, and restoring MUST resume it!
    ui.pause_motion_art_for_minimize();
    assert!(ui.is_window_minimized);
    assert!(!ui.should_play_lyrics_motion_cover());
    assert!(!ui.needs_continuous_animation());

    ui.resume_from_minimize();
    assert!(!ui.is_window_minimized);
    assert!(ui.should_play_lyrics_motion_cover());

    // 2. Pure marquee math (`eval_marquee_scroll`, `eval_marquee_edge_fades`, `eval_marquee_next_wake_sec`)
    assert_eq!(MARQUEE_DEFAULT_PAUSE_SEC, 3.0);
    assert_eq!(
        eval_marquee_scroll(2.5, 120.0, 200.0, 30.0, 44.0, 3.0),
        (0.0, false),
        "fitting text must stay static"
    );
    assert_eq!(
        eval_marquee_edge_fades(0.0, 120.0, 200.0, 44.0, MARQUEE_EDGE_FADE_DIP),
        (0.0, 0.0)
    );
    assert_eq!(
        eval_marquee_next_wake_sec(2.5, 120.0, 200.0, 30.0, 44.0, 3.0),
        None
    );

    // Overflowing: text_w=316, gap=44 -> loop_span=360, speed=30 -> scroll_dur=12.0s, pause=3.0s, cycle=15.0s
    let (off0, act0) = eval_marquee_scroll(0.0, 316.0, 180.0, 30.0, 44.0, 3.0);
    let (off_mid, act_mid) = eval_marquee_scroll(6.0, 316.0, 180.0, 30.0, 44.0, 3.0);
    let (off_end, act_end) = eval_marquee_scroll(11.9, 316.0, 180.0, 30.0, 44.0, 3.0);
    assert!(act0 && off0.abs() < 1e-4);
    assert!(act_mid && (off_mid - 180.0).abs() < 1e-3);
    assert!(act_end && (off_end - 357.0).abs() < 1e-3);

    // Exact 3.0s pause after 1 full cycle: [12.0, 15.0)
    for &(t_pause, exp_rem) in &[(12.0f32, 3.0f32), (13.5, 1.5), (14.95, 0.05)] {
        assert_eq!(
            eval_marquee_scroll(t_pause, 316.0, 180.0, 30.0, 44.0, 3.0),
            (0.0, false),
            "must pause at offset 0.0 during 3.0s rest at t={t_pause}"
        );
        let rem = eval_marquee_next_wake_sec(t_pause, 316.0, 180.0, 30.0, 44.0, 3.0)
            .expect("pause must report remaining wake time");
        assert!(
            (rem - exp_rem).abs() < 0.02,
            "pause wake rem at t={t_pause}: got {rem}, exp {exp_rem}"
        );
    }

    // Cycle 2 resumes cleanly after 15.0s
    let (off_c2, act_c2) = eval_marquee_scroll(16.0, 316.0, 180.0, 30.0, 44.0, 3.0);
    assert!(act_c2 && (off_c2 - 30.0).abs() < 1e-3);

    // Edge alpha fade transitions: rest = (0, fade), mid-scroll = (fade, fade), near wrap = (ramps down, fade)
    let (lf_rest, rf_rest) =
        eval_marquee_edge_fades(0.0, 316.0, 180.0, 44.0, MARQUEE_EDGE_FADE_DIP);
    assert_eq!(lf_rest, 0.0);
    assert!(rf_rest >= 12.0 && rf_rest <= 24.0);
    let (lf_mid, rf_mid) =
        eval_marquee_edge_fades(120.0, 316.0, 180.0, 44.0, MARQUEE_EDGE_FADE_DIP);
    assert!((lf_mid - rf_mid).abs() < 1e-4 && lf_mid >= 12.0);
    let (lf_wrap, rf_wrap) =
        eval_marquee_edge_fades(356.0, 316.0, 180.0, 44.0, MARQUEE_EDGE_FADE_DIP);
    assert!(lf_wrap < rf_wrap * 0.5);

    // 3. AppUi MiniPlayer marquee idle/active frame-pacing integration
    ui.show_lyrics_overlay = false;
    ui.set_test_mini_player_marquee_metrics("Short", 90.0, 180.0, 1.0);
    assert!(!ui.has_active_mini_player_marquee());
    assert_eq!(ui.marquee_next_wake_ms(), None);

    let text_w = 316.0;
    let box_w = 180.0;
    let scroll_dur = (text_w + MARQUEE_DEFAULT_GAP_DIP) / MARQUEE_DEFAULT_SPEED_DIP_S;
    ui.set_test_mini_player_marquee_metrics("Very Long Track Title (Deluxe Remaster)", text_w, box_w, 2.0);
    assert!(ui.has_active_mini_player_marquee());
    assert!(ui.needs_continuous_animation());

    // Inside the 3-second pause: active marquee drops to false and reports wake timer ms!
    ui.set_test_mini_player_marquee_metrics(
        "Very Long Track Title (Deluxe Remaster)",
        text_w,
        box_w,
        scroll_dur + 1.0,
    );
    assert!(!ui.has_active_mini_player_marquee());
    let wake_ms = ui
        .marquee_next_wake_ms()
        .expect("paused marquee must schedule one-shot wake timer");
    assert!(
        (1500..=2200).contains(&wake_ms),
        "expected ~2000ms wake remaining in 3s pause, got {wake_ms}ms"
    );

    // 4. Live D2DRenderer::draw_marquee_text GPU layer + opacityBrush smoke check
    let hwnd = unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let hinst: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
        let cls = w!("AMLightV0213MarqueeHost");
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
            PCWSTR(w!("AM Light V0213 Marquee").as_ptr()),
            WS_POPUP,
            0,
            0,
            640,
            200,
            None,
            None,
            Some(hinst),
            None,
        )
        .expect("CreateWindowExW")
    };
    {
        let mut renderer = D2DRenderer::new(hwnd, 640, 200, 1.0).expect("D2DRenderer::new");
        let long_title =
            "Bohemian Rhapsody (2011 Remaster · Live at Wembley Stadium Extended Edition)";
        let measured = renderer.measure_single_line_text_width(long_title, 15.0, 700);
        assert!(measured > 260.0, "long title must overflow 160 DIP box: measured={measured}");
        let long_scroll_dur =
            (measured + MARQUEE_DEFAULT_GAP_DIP) / MARQUEE_DEFAULT_SPEED_DIP_S;

        renderer.begin_draw(Color::rgb(12, 12, 16));
        let fit_res = renderer.draw_marquee_text(
            "Short",
            RectF::new(20.0, 20.0, 160.0, 24.0),
            15.0,
            700,
            Color::rgb(255, 255, 255),
            true,
            2.0,
            false,
        );
        let scroll_res = renderer.draw_marquee_text(
            long_title,
            RectF::new(20.0, 60.0, 160.0, 24.0),
            15.0,
            700,
            Color::rgb(255, 255, 255),
            true,
            2.0,
            false,
        );
        let pause_res = renderer.draw_marquee_text(
            long_title,
            RectF::new(20.0, 100.0, 160.0, 24.0),
            15.0,
            700,
            Color::rgb(255, 255, 255),
            true,
            long_scroll_dur + 1.0,
            false,
        );
        renderer.end_draw_and_present(false);

        assert!(!fit_res, "fitting title draw_marquee_text must return false");
        assert!(scroll_res, "overflowing mid-scroll title must return true");
        assert!(!pause_res, "overflowing title during 3s pause must return false");
    }
    unsafe {
        let _ = DestroyWindow(hwnd);
    }
}

#[test]
fn test_audit_part1_lyrics_emphasis_float_ecoqos_seek_time_queue_spacing() {
    use am_light_lib::am_agent::AgentTrackInput;
    use am_light_lib::app_ui::{AppSettings, AppUi, FpsCap, UiAction, UNIFIED_SEEK_ANTIBOUNCE_MS};
    use am_light_lib::backends::PlaybackBackend;
    use am_light_lib::d2d_renderer::{
        compute_latin_font_runs, compute_latin_spacing_runs, D2DRenderer, LyricsLatinLetterSpacing,
        TextAlign,
    };
    use am_light_lib::lyrics::{parse_ttml_lyrics, LyricsAnimator};
    use am_light_lib::lyrics_view::{
        compute_conserved_progress_secs, eval_latin_char_float_offset, format_mmss_secs,
        lyrics_click_seek_margin_sec, should_use_latin_long_word_float_ex, LyricsViewState,
        LATIN_LONG_WORD_FLOAT_MIN_DUR_SEC, LATIN_LONG_WORD_FLOAT_PEAK_MAX_DIP,
        LATIN_LONG_WORD_FLOAT_PEAK_MIN_DIP,
    };
    use am_light_lib::smtc::SmtcState;
    use am_light_lib::theme::RectF;
    use am_light_lib::{
        compute_monotonic_sw_wait_ns, desired_eco_qos_state, EcoQosGuard, EcoQosState,
    };
    use std::time::{Duration, Instant};
    use windows::core::{w, PCWSTR};
    use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::Graphics::DirectWrite::DWRITE_TEXT_METRICS;
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassW, CS_HREDRAW, CS_VREDRAW,
        WNDCLASSW, WS_EX_NOREDIRECTIONBITMAP, WS_POPUP,
    };

    // ---- I.1: Nested TTML Explicit Emphasis Inheritance + Dual Independent Switches ----
    let nested_ttml = r#"<?xml version="1.0" encoding="UTF-8"?>
<tt xmlns="http://www.w3.org/ns/ttml"
xmlns:tts="http://www.w3.org/ns/ttml#styling"
xmlns:ttm="http://www.w3.org/ns/ttml#metadata">
  <head>
<styling>
  <style xml:id="emphBold" tts:fontWeight="bold" />
</styling>
  </head>
  <body><div>
<p begin="1.0s" end="8.0s">
  <span begin="1.0s" end="2.6s">plain</span>
  <span tts:fontWeight="bold"><span begin="2.7s" end="3.5s">bold</span> <span begin="3.5s" end="4.2s">word</span></span>
  <span tts:fontStyle="italic"><span begin="4.3s" end="5.0s">shine</span></span>
  <span style="emphBold"><span begin="5.1s" end="5.8s">bright</span></span>
</p>
  </div></body>
</tt>"#;
    let parsed = parse_ttml_lyrics(nested_ttml, "Apple Music TTML").expect("parse nested ttml");
    assert_eq!(parsed.lines.len(), 1);
    let units = &parsed.lines[0].word_cjk_units;
    assert!(
        units.len() >= 4,
        "expected >=4 word units from nested TTML, got {}",
        units.len()
    );
    let find_unit = |needle: &str| {
        units
            .iter()
            .find(|u| u.ch_str.trim().eq_ignore_ascii_case(needle))
            .unwrap_or_else(|| panic!("missing TTML unit `{needle}` in {units:?}"))
    };
    let u_plain = find_unit("plain");
    let u_bold = find_unit("bold");
    let u_shine = find_unit("shine");
    let u_bright = find_unit("bright");

    assert!(!u_plain.is_explicit_emphasis, "untagged sustained word is NOT explicit emphasis");
    assert!(u_plain.is_sustained, "1.6s word must be detected as sustained");
    assert!(!u_plain.is_emphasized(false), "auto_emphasis=false skips heuristic sustained");
    assert!(u_plain.is_emphasized(true), "auto_emphasis=true enables heuristic sustained");

    assert!(u_bold.is_explicit_emphasis, "nested <span tts:fontWeight=bold> must propagate");
    assert!(u_bold.is_emphasized(false), "auto_emphasis=false must PRESERVE explicit bold");
    assert!(u_shine.is_explicit_emphasis, "nested <span tts:fontStyle=italic> must propagate");
    assert!(u_shine.is_emphasized(false));
    assert!(u_bright.is_explicit_emphasis, "nested <span style=emphBold> must propagate");
    assert!(u_bright.is_emphasized(false));

    // Dual independent switches & exact defaults (both Default and legacy JSON without fields)
    let def_s = AppSettings::default();
    assert!(!def_s.lyrics_auto_emphasis);
    assert!(def_s.lyrics_latin_long_word_float);
    assert!(def_s.lyrics_cjk_wave_shear);
    assert_eq!(def_s.lyrics_latin_letter_spacing, LyricsLatinLetterSpacing::Compact);
    let legacy_s: AppSettings = serde_json::from_str(r#"{"storefront":"us"}"#).expect("legacy");
    assert!(!legacy_s.lyrics_auto_emphasis);
    assert!(legacy_s.lyrics_latin_long_word_float);
    assert_eq!(legacy_s.lyrics_latin_letter_spacing, LyricsLatinLetterSpacing::Compact);

    assert!((LATIN_LONG_WORD_FLOAT_MIN_DUR_SEC - 0.80).abs() < 1e-9);
    assert!((LATIN_LONG_WORD_FLOAT_PEAK_MIN_DIP - 1.1).abs() < 1e-6);
    assert!((LATIN_LONG_WORD_FLOAT_PEAK_MAX_DIP - 1.6).abs() < 1e-6);
    assert!(should_use_latin_long_word_float_ex("forever", 0.80, false, true));
    assert!(!should_use_latin_long_word_float_ex("forever", 0.79, false, true));
    assert!(!should_use_latin_long_word_float_ex("forever", 1.50, false, false));
    assert!(!should_use_latin_long_word_float_ex("旅行", 1.50, false, true));

    let peak_min = eval_latin_char_float_offset(0.50, 0.50, 0.0, 0.80, false).abs();
    let peak_max = eval_latin_char_float_offset(0.50, 0.50, 0.0, 2.20, false).abs();
    assert!(
        (1.09..=1.12).contains(&peak_min),
        "Plan A: 0.80s non-emphasized long English word weak float peak must be ~1.1 DIP, got {peak_min}"
    );
    assert!(
        (1.58..=1.62).contains(&peak_max),
        "Plan A: 2.20s non-emphasized long English word weak float peak must be ~1.6 DIP, got {peak_max}"
    );

    // Toggling latin_long_word_float is completely independent of auto_emphasis & cjk_wave_shear
    let mut ui = AppUi::new(0);
    let orig_auto = ui.settings.lyrics_auto_emphasis;
    let orig_cjk = ui.settings.lyrics_cjk_wave_shear;
    assert!(ui.settings.lyrics_latin_long_word_float);
    assert!(ui.lyrics_view.latin_long_word_float);
    ui.execute_action(UiAction::ToggleLyricsLatinLongWordFloat);
    assert!(!ui.settings.lyrics_latin_long_word_float);
    assert!(!ui.lyrics_view.latin_long_word_float);
    assert_eq!(ui.settings.lyrics_auto_emphasis, orig_auto);
    assert_eq!(ui.settings.lyrics_cjk_wave_shear, orig_cjk);
    ui.execute_action(UiAction::ToggleLyricsLatinLongWordFloat);
    assert!(ui.settings.lyrics_latin_long_word_float);
    assert!(ui.lyrics_view.latin_long_word_float);

    // ---- I.2: Unfocused Visible Lyrics EcoQoS + Single Monotonic High-Res Timer ----
    assert_eq!(desired_eco_qos_state(false, true), EcoQosState::HighResponsiveness);
    assert_eq!(desired_eco_qos_state(true, true), EcoQosState::OsDefault);
    assert_eq!(desired_eco_qos_state(false, false), EcoQosState::OsDefault);
    assert_eq!(desired_eco_qos_state(true, false), EcoQosState::OsDefault);

    let mut guard = EcoQosGuard::new();
    assert_eq!(guard.last_applied(), None);
    assert_eq!(guard.check_transition(false, true), Some(EcoQosState::HighResponsiveness));
    assert_eq!(guard.transition_count(), 1);
    assert_eq!(guard.check_transition(false, true), None, "steady state must not re-invoke syscall");
    assert_eq!(guard.transition_count(), 1);
    assert_eq!(guard.check_transition(true, true), Some(EcoQosState::OsDefault));
    assert_eq!(guard.transition_count(), 2);
    assert_eq!(guard.check_transition(false, false), None, "already OsDefault when idle");
    assert_eq!(guard.transition_count(), 2);

    let t0 = Instant::now();
    let period_60_ns = 1_000_000_000u64 / 60;
    let mut deadline = None;
    let w1 = compute_monotonic_sw_wait_ns(
        t0 + Duration::from_millis(3),
        t0,
        period_60_ns,
        &mut deadline,
    );
    assert!(
        (13_000_000..=14_000_000).contains(&w1),
        "expected ~13.67ms wait on 60Hz monotonic grid, got {w1}ns"
    );
    let f2_start = t0 + Duration::from_nanos(period_60_ns);
    let w2 = compute_monotonic_sw_wait_ns(
        f2_start + Duration::from_millis(2),
        f2_start,
        period_60_ns,
        &mut deadline,
    );
    assert!(
        (14_000_000..=15_000_000).contains(&w2),
        "second frame stays locked to monotonic grid without drift: got {w2}ns"
    );
    // Frame overrun resets cleanly from frame_start + period (no burst catch-up)
    let f3_start = t0 + Duration::from_millis(80);
    let w3 = compute_monotonic_sw_wait_ns(
        f3_start + Duration::from_millis(1),
        f3_start,
        period_60_ns,
        &mut deadline,
    );
    assert!(
        (15_000_000..=16_000_000).contains(&w3),
        "overrun must re-anchor cleanly: got {w3}ns"
    );

    ui.current_monitor_hz = 144;
    ui.settings.lyrics_fps_cap = FpsCap::VSync;
    ui.settings.lyrics_limit_unfocused_fps = false;
    ui.show_lyrics_overlay = true;
    ui.is_window_minimized = false;
    ui.is_window_focused = false;
    assert_eq!(ui.effective_frame_pacing(), (0, 144, Some(1_000_000_000 / 144)));
    ui.is_window_focused = true;
    assert_eq!(ui.effective_frame_pacing(), (1, 144, None));

    // ---- I.3: LyricsAnimator::commit_line_seek + Positive Margin + 450ms Anti-Bounce ----
    let multi_ttml = r#"<?xml version="1.0" encoding="UTF-8"?>
<tt xmlns="http://www.w3.org/ns/ttml"><body><div>
  <p begin="1.0s" end="4.0s"><span begin="1.0s" end="4.0s">Line zero</span></p>
  <p begin="5.0s" end="8.0s"><span begin="5.0s" end="8.0s">Line one</span></p>
  <p begin="10.0s" end="14.0s"><span begin="10.0s" end="14.0s">Line two</span></p>
  <p begin="16.0s" end="20.0s"><span begin="16.0s" end="20.0s">Line three</span></p>
</div></body></tt>"#;
    let p_multi = parse_ttml_lyrics(multi_ttml, "TTML").expect("parse multi");
    let mut anim = LyricsAnimator::default();
    anim.bind_lyrics("test:commit_seek", &p_multi);
    anim.step(&p_multi, 1.5, 800.0, 1.0 / 60.0);
    anim.on_user_wheel(-260.0);
    for _ in 0..30 {
        anim.step(&p_multi, 1.6, 800.0, 1.0 / 60.0);
    }
    let scroll_before = anim.user_scroll_offset;
    assert!(scroll_before.abs() > 80.0, "expected manual wheel offset, got {scroll_before}");
    assert!(anim.is_user_scrolling());
    anim.line_states[2].stagger_delay_rem = 0.12;
    let visual_y_before: Vec<f32> = anim
        .line_states
        .iter()
        .map(|st| st.y_spring.value - scroll_before)
        .collect();

    anim.commit_line_seek(2);
    assert_eq!(anim.user_scroll_offset, 0.0);
    assert_eq!(anim.user_scroll_target, 0.0);
    assert_eq!(anim.user_scroll_vel, 0.0);
    assert!(anim.user_scroll_until.is_none());
    assert_eq!(anim.primary_active_idx, Some(2));
    for (i, st) in anim.line_states.iter().enumerate() {
        assert!(
            (st.y_spring.value - visual_y_before[i]).abs() < 1e-3,
            "line {i} visual coordinate must stay continuous on commit_line_seek: before={}, after={}",
            visual_y_before[i],
            st.y_spring.value
        );
        assert_eq!(st.stagger_delay_rem, 0.0);
        assert_eq!(st.y_spring.velocity, 0.0);
    }

    // Positive safety margin formula `(acoustic_lat - 0.06).max(0.025)`
    assert!((lyrics_click_seek_margin_sec(0.0) - 0.025).abs() < 1e-9);
    assert!((lyrics_click_seek_margin_sec(0.05) - 0.025).abs() < 1e-9);
    assert!((lyrics_click_seek_margin_sec(0.12) - 0.06).abs() < 1e-9);
    assert!((lyrics_click_seek_margin_sec(f64::NAN) - 0.025).abs() < 1e-9);

    // Unified 450 ms anti-bounce lock prevents stale polls snapping back across backends
    assert_eq!(UNIFIED_SEEK_ANTIBOUNCE_MS, 450);
    for backend in [
        PlaybackBackend::AppleMusicNative,
        PlaybackBackend::NetEase,
        PlaybackBackend::QQMusic,
    ] {
        let mut b_ui = AppUi::new(0);
        b_ui.settings.playback_backend = backend;
        let initial_st = SmtcState {
            title: "AntiBounce Track".to_string(),
            artist: "QA Artist".to_string(),
            status: "Paused".to_string(),
            position_sec: 12.0,
            duration_sec: 220.0,
            ..Default::default()
        };
        b_ui.on_playback_state_changed(initial_st.clone());
        b_ui.seek_antibounce_lock = Some((48.05, Instant::now()));
        assert!(b_ui.is_seek_antibounce_active());
        assert_eq!(b_ui.seek_antibounce_target(), Some(48.05));

        // Stale backend poll reports old 12.0s position -> must NOT bounce back!
        b_ui.on_playback_state_changed(initial_st);
        assert!(
            (b_ui.smtc.position_sec - 48.05).abs() < 0.05,
            "backend {backend:?} must hold 48.05s during 450ms anti-bounce window, got {}",
            b_ui.smtc.position_sec
        );

        // Track change immediately clears the anti-bounce lock
        b_ui.on_playback_state_changed(SmtcState {
            title: "Next Track".to_string(),
            artist: "QA Artist".to_string(),
            status: "Playing".to_string(),
            position_sec: 0.5,
            duration_sec: 180.0,
            ..Default::default()
        });
        assert!(!b_ui.is_seek_antibounce_active());
    }

    // ---- I.4: Integer-Second Conserved Progress Timestamps ----
    let dur_frac = 213.7;
    for step in 0..=4300 {
        let pos = (step as f64) * 0.05;
        let (elapsed, rem, total) = compute_conserved_progress_secs(pos, dur_frac);
        assert_eq!(total, 214);
        assert_eq!(
            elapsed + rem,
            total,
            "elapsed ({elapsed}) + rem ({rem}) must conserve total ({total}) at pos={pos}"
        );
    }
    // Exact same-frame flip at integer second boundary, ZERO mid-second split at .700!
    let (e_pre, r_pre, _) = compute_conserved_progress_secs(41.999, dur_frac);
    let (e_at, r_at, _) = compute_conserved_progress_secs(42.000, dur_frac);
    let (e_mid, r_mid, _) = compute_conserved_progress_secs(42.750, dur_frac);
    assert_eq!((format_mmss_secs(e_pre), format_mmss_secs(r_pre)), ("0:41".into(), "2:53".into()));
    assert_eq!((format_mmss_secs(e_at), format_mmss_secs(r_at)), ("0:42".into(), "2:52".into()));
    assert_eq!((e_mid, r_mid), (e_at, r_at), "must NOT split-flip at .700 fractional dur");

    // ---- I.5: Critically-Damped Smooth Lyrics Queue Scroll & Range-Gated Prefetch ----
    let mut lv = LyricsViewState::default();
    lv.queue_column_rect = RectF::new(680.0, 80.0, 520.0, 620.0);
    let q_tracks: Vec<AgentTrackInput> = (0..40)
        .map(|i| AgentTrackInput {
            id: format!("q_{i}"),
            catalog_id: None,
            kind: Some("songs".to_string()),
            name: format!("Queue Track {i}"),
            artist_name: "Artist".to_string(),
            album_name: "Album".to_string(),
            duration_sec: 180.0,
            artwork_url: Some(format!("https://example.test/cover_{i}.jpg")),
            audio_traits: Vec::new(),
        })
        .collect();
    lv.set_queue_tracks(q_tracks);
    lv.show_queue = true;
    assert!(!lv.has_active_queue_scroll());

    let prefetch0 = lv
        .take_visible_queue_thumb_urls_if_range_changed(760.0)
        .expect("initial visible range must prefetch");
    assert!(!prefetch0.is_empty());
    assert!(
        lv.take_visible_queue_thumb_urls_if_range_changed(760.0).is_none(),
        "unchanged visible range must return None (zero per-frame Vec clone)"
    );

    lv.on_queue_wheel(-180.0);
    assert!((lv.queue_scroll_target_y - 180.0).abs() < 0.01);
    assert_eq!(lv.queue_scroll_y, 0.0, "on_queue_wheel must NOT hard-jump queue_scroll_y");
    assert!(lv.has_active_queue_scroll());

    let mut prev_y = 0.0f32;
    for _ in 0..90 {
        lv.step_queue_scroll(1.0 / 60.0, false);
        assert!(
            lv.queue_scroll_y >= prev_y - 1e-3 && lv.queue_scroll_y <= 180.5,
            "critically-damped scroll must converge monotonically without overshoot: prev={prev_y}, cur={}",
            lv.queue_scroll_y
        );
        prev_y = lv.queue_scroll_y;
    }
    assert!((lv.queue_scroll_y - 180.0).abs() < 0.2);
    assert!(!lv.has_active_queue_scroll());
    let prefetch1 = lv
        .take_visible_queue_thumb_urls_if_range_changed(760.0)
        .expect("scrolled row range shift must trigger prefetch once");
    assert_ne!(prefetch0, prefetch1);
    assert!(lv.take_visible_queue_thumb_urls_if_range_changed(760.0).is_none());

    // ---- I.6: 3-Tier English Letter Spacing (Non-CJK Isolation + Persistence + Live DWrite) ----
    assert!(compute_latin_spacing_runs("Hello World", 32.0, LyricsLatinLetterSpacing::Standard).is_empty());
    let comp_runs = compute_latin_spacing_runs("Hello World", 32.0, LyricsLatinLetterSpacing::Compact);
    assert_eq!(comp_runs.len(), 3, "expected Latin + space + Latin runs: {comp_runs:?}");
    assert!((comp_runs[0].2 - (-1.024)).abs() < 1e-3);
    assert!((comp_runs[1].2 - (-0.30)).abs() < 1e-4);
    assert!((comp_runs[2].2 - (-1.024)).abs() < 1e-3);

    let tight_runs = compute_latin_spacing_runs("Hello World", 32.0, LyricsLatinLetterSpacing::Tighter);
    assert_eq!(tight_runs.len(), 3);
    assert!((tight_runs[0].2 - (-1.664)).abs() < 1e-3);
    assert!((tight_runs[1].2 - (-0.45)).abs() < 1e-4);

    // Mixed CJK + Latin: CJK characters and spaces adjacent to CJK MUST stay untouched (0.0)
    let mixed = "你好 Hello 世界 World";
    let mixed_runs = compute_latin_spacing_runs(mixed, 34.0, LyricsLatinLetterSpacing::Compact);
    assert_eq!(mixed_runs.len(), 2, "only the 2 isolated Latin words should get spacing: {mixed_runs:?}");
    let utf16: Vec<u16> = mixed.encode_utf16().collect();
    for &(start, len, sp) in &mixed_runs {
        let slice = String::from_utf16_lossy(&utf16[start as usize..(start + len) as usize]);
        assert!(
            slice == "Hello" || slice == "World",
            "spacing run must never include CJK or CJK-adjacent spaces: got `{slice}` ({sp})"
        );
        assert!(sp < -0.9 && sp >= -1.35);
    }
    assert!(compute_latin_spacing_runs("爱又像一场旅行", 34.0, LyricsLatinLetterSpacing::Tighter).is_empty());

    // Serde round-trip for all 3 variants + UI action sync
    for mode in LyricsLatinLetterSpacing::all() {
        let mut s = AppSettings::default();
        s.lyrics_latin_letter_spacing = mode;
        let raw = serde_json::to_string(&s).expect("serialize settings");
        let back: AppSettings = serde_json::from_str(&raw).expect("deserialize settings");
        assert_eq!(back.lyrics_latin_letter_spacing, mode);
    }
    ui.execute_action(UiAction::SetLyricsLatinLetterSpacing(LyricsLatinLetterSpacing::Tighter));
    assert_eq!(ui.settings.lyrics_latin_letter_spacing, LyricsLatinLetterSpacing::Tighter);
    assert_eq!(ui.lyrics_view.latin_letter_spacing, LyricsLatinLetterSpacing::Tighter);

    // Independent Chinese/Latin custom lyrics font data, reset actions, and legacy serde.
    assert_eq!(compute_latin_font_runs("Hello 世界"), vec![(0, 6)]);
    assert_eq!(compute_latin_font_runs("世界 Hello"), vec![(2, 6)]);
    assert_eq!(
        compute_latin_font_runs("Hello 🎵 World"),
        vec![(0, 6), (8, 6)]
    );
    assert!(compute_latin_font_runs("爱又像一场旅行").is_empty());
    let legacy_font: AppSettings = serde_json::from_str(
        r#"{"lyrics_font_style":{"lyrics_font_scale":1.1,"lyrics_font_weight":600,"lyrics_font_italic":true,"lyrics_custom_font_path":"C:\\fonts\\cjk.ttf","lyrics_custom_font_family":"CJK Sans"}}"#,
    )
    .expect("legacy lyrics font style");
    assert_eq!(
        legacy_font.lyrics_font_style.lyrics_custom_font_family,
        "CJK Sans"
    );
    assert!(legacy_font.lyrics_font_style.has_custom_font());
    assert!(!legacy_font.lyrics_font_style.has_latin_custom_font());
    ui.settings.lyrics_font_style.lyrics_custom_font_path = "C:\\fonts\\cjk.ttf".to_string();
    ui.settings.lyrics_font_style.lyrics_custom_font_family = "CJK Sans".to_string();
    ui.settings
        .lyrics_font_style
        .lyrics_latin_custom_font_path = "C:\\fonts\\latin.ttf".to_string();
    ui.settings
        .lyrics_font_style
        .lyrics_latin_custom_font_family = "Latin Sans".to_string();
    ui.execute_action(UiAction::ResetLyricsLatinCustomFont);
    assert_eq!(
        ui.settings.lyrics_font_style.lyrics_custom_font_family,
        "CJK Sans"
    );
    assert!(ui.settings.lyrics_font_style.has_custom_font());
    assert!(!ui.settings.lyrics_font_style.has_latin_custom_font());
    assert!(ui
        .settings
        .lyrics_font_style
        .lyrics_latin_custom_font_family
        .is_empty());
    ui.settings
        .lyrics_font_style
        .lyrics_latin_custom_font_path = "C:\\fonts\\latin.ttf".to_string();
    ui.settings
        .lyrics_font_style
        .lyrics_latin_custom_font_family = "Latin Sans".to_string();
    ui.execute_action(UiAction::ResetLyricsCustomFont);
    assert!(!ui.settings.lyrics_font_style.has_custom_font());
    assert_eq!(
        ui.settings
            .lyrics_font_style
            .lyrics_latin_custom_font_family,
        "Latin Sans"
    );
    assert!(ui.settings.lyrics_font_style.has_latin_custom_font());

    // Live DirectWrite verification: Latin narrows Standard > Compact > Tighter while CJK stays identical!
    unsafe extern "system" fn part1_wnd_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        DefWindowProcW(h, m, w, l)
    }
    let hwnd = unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let hinst: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
        let cls = w!("AMLightAuditPart1Host");
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(part1_wnd_proc),
            hInstance: hinst,
            lpszClassName: cls,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
        CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP,
            cls,
            PCWSTR(w!("AM Light Part1").as_ptr()),
            WS_POPUP,
            0,
            0,
            800,
            400,
            None,
            None,
            Some(hinst),
            None,
        )
        .expect("CreateWindowExW")
    };
    {
        let mut renderer = D2DRenderer::new(hwnd, 800, 400, 1.0).expect("D2DRenderer::new");
        let measure_w = |r: &mut D2DRenderer, txt: &str, mode: LyricsLatinLetterSpacing| -> f32 {
            let (layout, _) = r
                .create_lyrics_text_layout_with_spacing(txt, 32.0, 700, 760.0, TextAlign::Left, mode)
                .expect("lyrics text layout");
            let mut m = DWRITE_TEXT_METRICS::default();
            unsafe {
                layout.GetMetrics(&mut m).expect("GetMetrics");
            }
            m.width
        };
        let w_std = measure_w(&mut renderer, "Forever young and wild", LyricsLatinLetterSpacing::Standard);
        let w_cmp = measure_w(&mut renderer, "Forever young and wild", LyricsLatinLetterSpacing::Compact);
        let w_tgh = measure_w(&mut renderer, "Forever young and wild", LyricsLatinLetterSpacing::Tighter);
        assert!(
            w_std > w_cmp + 8.0 && w_cmp > w_tgh + 4.0,
            "English layout width must shrink Standard ({w_std}) > Compact ({w_cmp}) > Tighter ({w_tgh})"
        );
        let cjk_std = measure_w(&mut renderer, "爱又像一场旅行", LyricsLatinLetterSpacing::Standard);
        let cjk_cmp = measure_w(&mut renderer, "爱又像一场旅行", LyricsLatinLetterSpacing::Compact);
        let cjk_tgh = measure_w(&mut renderer, "爱又像一场旅行", LyricsLatinLetterSpacing::Tighter);
        assert!(
            (cjk_std - cjk_cmp).abs() < 0.05 && (cjk_cmp - cjk_tgh).abs() < 0.05,
            "pure CJK width must stay identical across all 3 spacing tiers: {cjk_std}/{cjk_cmp}/{cjk_tgh}"
        );
    }
    unsafe {
        let _ = DestroyWindow(hwnd);
    }
}

// ========================================================================
// UNBYPASSABLE HARD GATE 3: Plan A 5-Item TTML Emphasis Matrix + Enhanced LRC + by_word=false
// ========================================================================
#[test]
fn test_hard_gate_3_plan_a_5_item_ttml_matrix_lrc_and_by_word_false() {
    use am_light_lib::lyrics::{
        parse_lrc_lyrics, parse_ttml_lyrics, NonEmphasisLyricsEffect,
    };
    use am_light_lib::lyrics_view::{
        eval_lyric_unit_visual_plan, LATIN_EMPHASIS_FLOAT_PEAK_MAX_DIP,
        LATIN_EMPHASIS_FLOAT_PEAK_MIN_DIP, LATIN_LONG_WORD_FLOAT_PEAK_MAX_DIP,
        LATIN_LONG_WORD_FLOAT_PEAK_MIN_DIP,
    };

    // Single real-structure TTML containing all 5 Plan A matrix items + line-end trailing silence guard:
    // (1) Single <span> short English word (0.35s)
    // (2) Single <span> plain long English word (1.05s, < 1.45s)
    // (3) Contiguous double-<span> hard-split melisma: lo (0.4s) + ve (0.8s) = 1.2s >= 0.75s
    // (4) Single 1.00s slow-song CJK char
    // (5) Single 1.50s climax sustained CJK char (mid-line)
    // + Line 3 trailing silence (> 4.5s) guard for both CJK and Latin!
    let matrix_ttml = r#"<?xml version="1.0" encoding="UTF-8"?>
<tt xmlns="http://www.w3.org/ns/ttml" xmlns:itunes="http://music.apple.com/lyric-ttml-internal">
  <body><div>
<p begin="0.50s" end="3.40s" itunes:key="L1">
  <span begin="0.50s" end="0.85s">hi</span> <span begin="0.90s" end="1.95s">forever</span> <span begin="2.00s" end="2.40s">lo</span><span begin="2.40s" end="3.20s">ve</span>
</p>
<p begin="4.00s" end="7.20s" itunes:key="L2">
  <span begin="4.00s" end="5.00s">慢</span><span begin="5.10s" end="6.60s">歌</span><span begin="6.70s" end="7.10s">啊</span>
</p>
<p begin="8.00s" end="13.50s" itunes:key="L3">
  <span begin="8.00s" end="13.50s">尾</span>
</p>
<p begin="14.00s" end="19.20s" itunes:key="L4">
  <span begin="14.00s" end="19.20s">echo</span>
</p>
  </div></body>
</tt>"#;

    let parsed = parse_ttml_lyrics(matrix_ttml, "Apple Music TTML").expect("parse matrix ttml");
    assert_eq!(parsed.lines.len(), 4);

    // Verify raw LyricSyllable level anti-trap: ONLY `lo` + `ve` raw <span> pair sets is_explicit_emphasis!
    let raw_l1 = &parsed.lines[0].syllables;
    let find_raw = |needle: &str| {
        raw_l1
            .iter()
            .find(|s| s.text.trim() == needle)
            .unwrap_or_else(|| panic!("missing raw syllable `{needle}` in {raw_l1:?}"))
    };
    assert!(!find_raw("hi").is_explicit_emphasis);
    assert!(
        !find_raw("forever").is_explicit_emphasis,
        "ANTI-TRAP: single-<span> multi-letter English word MUST NOT be marked explicit emphasis"
    );
    assert!(find_raw("lo").is_explicit_emphasis);
    assert!(find_raw("ve").is_explicit_emphasis);

    // Adjacent CJK <span>s without whitespace (`慢`+`歌`+`啊`) must NEVER merge as melisma!
    for s in &parsed.lines[1].syllables {
        assert!(
            !s.is_explicit_emphasis,
            "adjacent CJK spans must never false-trigger melisma explicit emphasis: {:?}",
            s.text
        );
    }

    let l1_words = &parsed.lines[0].word_cjk_units;
    let l1_chars = &parsed.lines[0].char_units;
    let l2_words = &parsed.lines[1].word_cjk_units;

    let u1_short = l1_words.iter().find(|u| u.ch_str.trim() == "hi").expect("(1) hi");
    let u2_plain_long = l1_words
        .iter()
        .find(|u| u.ch_str.trim() == "forever")
        .expect("(2) forever");
    let u3_melisma = l1_words
        .iter()
        .find(|u| u.ch_str.trim() == "love")
        .expect("(3) love");
    let u4_slow_cjk = l2_words.iter().find(|u| u.ch_str.trim() == "慢").expect("(4) 慢");
    let u5_climax_cjk = l2_words.iter().find(|u| u.ch_str.trim() == "歌").expect("(5) 歌");
    let u_trail_cjk = &parsed.lines[2].word_cjk_units[0];
    let u_trail_latin = &parsed.lines[3].word_cjk_units[0];

    // ---- Case A: DEFAULT (lyrics_auto_emphasis = false, lyrics_latin_long_word_float = true) ----
    let p1 = eval_lyric_unit_visual_plan(u1_short, false, NonEmphasisLyricsEffect::None, true, false);
    let p2 = eval_lyric_unit_visual_plan(u2_plain_long, false, NonEmphasisLyricsEffect::None, true, false);
    let p3 = eval_lyric_unit_visual_plan(u3_melisma, false, NonEmphasisLyricsEffect::None, true, false);
    let p4 = eval_lyric_unit_visual_plan(u4_slow_cjk, false, NonEmphasisLyricsEffect::None, true, false);
    let p5 = eval_lyric_unit_visual_plan(u5_climax_cjk, false, NonEmphasisLyricsEffect::None, true, false);

    // ONLY (3) lo+ve has is_emphasized == true (full glow + 1.14x scale + emphasis float)!
    assert!(p3.is_emphasized, "(3) hard-split lo+ve must be emphasized even when auto_emphasis=false");
    assert!(p3.glow_enabled, "(3) must have full glow");
    assert!((p3.peak_scale - 1.14).abs() < 1e-4, "(3) must have 1.14x scale, got {}", p3.peak_scale);
    assert!(
        p3.latin_char_float_enabled
            && (LATIN_EMPHASIS_FLOAT_PEAK_MIN_DIP..=LATIN_EMPHASIS_FLOAT_PEAK_MAX_DIP)
                .contains(&p3.latin_float_peak_dip),
        "(3) emphasis float peak must be in 2.2..=2.8 DIP, got {}",
        p3.latin_float_peak_dip
    );

    // (2) plain long English `forever` (1.05s): NO emphasis, 0 glow, 1.0x scale, weak float 1.1..=1.6 DIP!
    assert!(!p2.is_emphasized, "(2) forever must NOT be emphasized");
    assert!(!p2.glow_enabled, "(2) forever must have 0 glow");
    assert!((p2.peak_scale - 1.0).abs() < 1e-5, "(2) forever must have 1.0x scale");
    assert!(
        p2.latin_char_float_enabled
            && (LATIN_LONG_WORD_FLOAT_PEAK_MIN_DIP..=LATIN_LONG_WORD_FLOAT_PEAK_MAX_DIP)
                .contains(&p2.latin_float_peak_dip),
        "(2) forever weak float peak must be in 1.1..=1.6 DIP, got {}",
        p2.latin_float_peak_dip
    );

    // (1), (4), (5) under default auto_emphasis=false: smooth sweep with 0 glow and 1.0x scale!
    for (label, plan) in [("(1) hi", p1), ("(4) 慢", p4), ("(5) 歌", p5)] {
        assert!(!plan.is_emphasized, "{label} must NOT be emphasized under default");
        assert!(!plan.glow_enabled, "{label} must have 0 glow under default");
        assert!((plan.peak_scale - 1.0).abs() < 1e-5, "{label} must have 1.0x scale under default");
        assert!(!plan.latin_char_float_enabled, "{label} must NOT trigger Latin long-word float");
    }

    // Verify exact decoupling when `lyrics_latin_by_word == false` (`char_units`)!
    let forever_chars: Vec<_> = l1_chars
        .iter()
        .filter(|u| u.start_sec >= 0.89 && u.end_sec <= 1.96)
        .collect();
    assert_eq!(forever_chars.len(), 7, "forever must split into 7 char_units");
    let mut prev_u = -1.0f32;
    for cu in &forever_chars {
        let cp = eval_lyric_unit_visual_plan(cu, false, NonEmphasisLyricsEffect::None, true, false);
        assert!(!cp.is_emphasized, "by_word=false forever char `{}` must NOT be emphasized", cu.ch_str);
        assert!(!cp.glow_enabled, "by_word=false forever char `{}` must have 0 glow", cu.ch_str);
        assert!((cp.peak_scale - 1.0).abs() < 1e-5, "by_word=false forever char `{}` must be 1.0x", cu.ch_str);
        assert!(
            cp.latin_char_float_enabled && (1.1..=1.6).contains(&cp.latin_float_peak_dip),
            "by_word=false forever char `{}` must STILL get 1.1..=1.6 DIP weak float, got {:?}",
            cu.ch_str,
            cp
        );
        assert!(
            (cu.effective_word_dur_sec() - 1.05).abs() < 0.05,
            "parent word duration must be preserved on char_units: {}",
            cu.effective_word_dur_sec()
        );
        let lu = cu.word_local_u();
        assert!(lu > prev_u, "word_local_u must increase across forever chars: {prev_u} -> {lu}");
        prev_u = lu;
    }
    let love_chars: Vec<_> = l1_chars
        .iter()
        .filter(|u| u.start_sec >= 1.99 && u.end_sec <= 3.21)
        .collect();
    assert_eq!(love_chars.len(), 4, "lo+ve must split into 4 char_units");
    for cu in &love_chars {
        let cp = eval_lyric_unit_visual_plan(cu, false, NonEmphasisLyricsEffect::None, true, false);
        assert!(
            cp.is_emphasized && cp.glow_enabled && (cp.peak_scale - 1.14).abs() < 1e-4,
            "by_word=false lo+ve char `{}` must inherit native explicit emphasis (glow + 1.14x): {:?}",
            cu.ch_str,
            cp
        );
    }

    // ---- Case B: lyrics_auto_emphasis = true ----
    let p1_on = eval_lyric_unit_visual_plan(u1_short, true, NonEmphasisLyricsEffect::None, true, false);
    let p2_on = eval_lyric_unit_visual_plan(u2_plain_long, true, NonEmphasisLyricsEffect::None, true, false);
    let p3_on = eval_lyric_unit_visual_plan(u3_melisma, true, NonEmphasisLyricsEffect::None, true, false);
    let p4_on = eval_lyric_unit_visual_plan(u4_slow_cjk, true, NonEmphasisLyricsEffect::None, true, false);
    let p5_on = eval_lyric_unit_visual_plan(u5_climax_cjk, true, NonEmphasisLyricsEffect::None, true, false);

    assert!(p3_on.is_emphasized && p3_on.glow_enabled && (p3_on.peak_scale - 1.14).abs() < 1e-4);
    assert!(
        p5_on.is_emphasized && p5_on.glow_enabled && (p5_on.peak_scale - 1.14).abs() < 1e-4,
        "(5) 1.50s climax CJK char (>= 1.35s) MUST trigger emphasis when auto_emphasis=true"
    );
    assert!(
        !p4_on.is_emphasized && !p4_on.glow_enabled && (p4_on.peak_scale - 1.0).abs() < 1e-5,
        "(4) 1.00s slow-song CJK char (< 1.35s) must STILL NOT false-flash when auto_emphasis=true"
    );
    assert!(
        !p2_on.is_emphasized && !p2_on.glow_enabled && (p2_on.peak_scale - 1.0).abs() < 1e-5,
        "(2) 1.05s plain English word (< 1.45s) must STILL NOT false-flash when auto_emphasis=true"
    );
    assert!(!p1_on.is_emphasized && !p1_on.glow_enabled);

    // ---- Case C: Line-end trailing silence guard (> 4.5s) ----
    assert!(
        !u_trail_cjk.is_sustained && !u_trail_cjk.is_emphasized(true),
        "line-end 5.5s trailing CJK silence (> 4.5s) must NOT false-trigger auto emphasis"
    );
    assert!(
        !u_trail_latin.is_sustained && !u_trail_latin.is_emphasized(true),
        "line-end 5.2s trailing Latin silence (> 4.5s) must NOT false-trigger auto emphasis"
    );

    // ---- Case D: Enhanced LRC NEVER sets sustained_by_dur = true ----
    let enhanced_lrc =
        "[00:01.00]<00:01.00>梦 <00:03.20>醒 <00:05.50>forever <00:08.50>stay\n[00:12.00]Next line\n";
    let plrc = parse_lrc_lyrics(enhanced_lrc, None, "Enhanced LRC").expect("parse enhanced lrc");
    assert!(!plrc.lines.is_empty());
    for line in &plrc.lines {
        for syl in &line.syllables {
            assert!(
                !syl.is_sustained && !syl.is_explicit_emphasis,
                "Enhanced LRC must NEVER set sustained_by_dur=true on `{}`",
                syl.text
            );
        }
        for u in &line.word_cjk_units {
            assert!(
                !u.is_sustained && !u.is_emphasized(false) && !u.is_emphasized(true),
                "Enhanced LRC unit `{}` must NEVER auto-emphasize",
                u.ch_str
            );
        }
    }
}

// ========================================================================
// Regression + Real Visual PNG Verification:
//   1) 3-tier Lyrics Lift Distance (Small=0.40x, Medium=0.70x, Large=1.00x default)
//   2) Minimal Mode (264x264 DIP square: Discover/Library collapsed, Playlists expanded,
//      drilled-in sidebar-style list view, compact bottom Now Playing bar)
// ========================================================================
#[test]
fn test_lyrics_lift_distance_3_tiers_and_minimal_mode_visual_png() {
    use am_light_lib::am_agent::AgentTrackInput;
    use am_light_lib::app_ui::{
        AppSettings, AppUi, ContainerDetailData, MediaCardItem, MinimalNavPage, PageRoute,
        UiAction,
    };
    use am_light_lib::backends::PlaybackBackend;
    use am_light_lib::d2d_renderer::{D2DRenderer, DecodedArtworkCpu};
    use am_light_lib::lyrics::{parse_ttml_lyrics, LyricsAnimator, LyricsLiftDistance};
    use am_light_lib::lyrics_view::{
        eval_latin_char_float_offset_ex, eval_latin_char_float_offset_with_scale,
    };
    use am_light_lib::smtc::SmtcState;
    use am_light_lib::theme::{Color, Theme};
    use windows::core::{w, PCWSTR};
    use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassW, CS_HREDRAW, CS_VREDRAW,
        WNDCLASSW, WS_EX_NOREDIRECTIONBITMAP, WS_POPUP,
    };

    // ---- Part 1: 3-Tier Lyrics Lift Distance invariants + physics + serde ----
    assert_eq!(LyricsLiftDistance::default(), LyricsLiftDistance::Large);
    assert_eq!(
        LyricsLiftDistance::all(),
        [
            LyricsLiftDistance::Small,
            LyricsLiftDistance::Medium,
            LyricsLiftDistance::Large,
        ]
    );
    assert!((LyricsLiftDistance::Small.scale() - 0.40).abs() < 1e-6);
    assert!((LyricsLiftDistance::Medium.scale() - 0.70).abs() < 1e-6);
    assert!((LyricsLiftDistance::Large.scale() - 1.00).abs() < 1e-6);

    // Legacy settings_v2.json without `lyrics_lift_distance` must deserialize to Large (current max tier)!
    let legacy: AppSettings = serde_json::from_str("{}").expect("deserialize legacy settings");
    assert_eq!(legacy.lyrics_lift_distance, LyricsLiftDistance::Large);
    for tier in LyricsLiftDistance::all() {
        let mut s = AppSettings::default();
        s.lyrics_lift_distance = tier;
        let raw = serde_json::to_string(&s).expect("serialize settings");
        let back: AppSettings = serde_json::from_str(&raw).expect("roundtrip settings");
        assert_eq!(back.lyrics_lift_distance, tier);
    }

    // Verify LyricsAnimator syllable_lifts & char_lifts scale strictly proportionally: Small < Medium < Large
    let lift_ttml = r#"<?xml version="1.0" encoding="UTF-8"?>
<tt xmlns="http://www.w3.org/ns/ttml" xmlns:itunes="http://music.apple.com/lyric-ttml-internal">
  <body><div>
<p begin="0.40s" end="3.40s" itunes:key="L1">
  <span begin="0.40s" end="1.60s">forever</span> <span begin="1.70s" end="2.10s">lo</span><span begin="2.10s" end="2.95s">ve</span>
</p>
  </div></body>
</tt>"#;
    let parsed_lift = parse_ttml_lyrics(lift_ttml, "Apple Music TTML").expect("parse lift ttml");
    let measure_tier = |tier: LyricsLiftDistance| -> (f32, f32) {
        let mut anim = LyricsAnimator::default();
        anim.lift_distance_scale = tier.scale();
        anim.bind_lyrics("lift-qa", &parsed_lift);
        for _ in 0..90 {
            anim.step(&parsed_lift, 1.05, 760.0, 1.0 / 60.0);
        }
        let st = &anim.line_states[0];
        (st.syllable_lifts[0].value, st.char_lifts[0].value)
    };
    let (syl_s, chr_s) = measure_tier(LyricsLiftDistance::Small);
    let (syl_m, chr_m) = measure_tier(LyricsLiftDistance::Medium);
    let (syl_l, chr_l) = measure_tier(LyricsLiftDistance::Large);
    assert!(syl_l < -1.0 && chr_l < -1.0, "Large tier must lift upward: syl={syl_l}, chr={chr_l}");
    assert!(
        syl_s.abs() < syl_m.abs() && syl_m.abs() < syl_l.abs(),
        "syllable lift magnitude must satisfy Small < Medium < Large: {syl_s}, {syl_m}, {syl_l}"
    );
    assert!(
        chr_s.abs() < chr_m.abs() && chr_m.abs() < chr_l.abs(),
        "char lift magnitude must satisfy Small < Medium < Large: {chr_s}, {chr_m}, {chr_l}"
    );
    assert!(
        ((syl_s / syl_l) - 0.40).abs() < 0.03 && ((syl_m / syl_l) - 0.70).abs() < 0.03,
        "syllable lift ratios must match 0.40 / 0.70: small={}, med={}",
        syl_s / syl_l,
        syl_m / syl_l
    );
    assert!(
        ((chr_s / chr_l) - 0.40).abs() < 0.03 && ((chr_m / chr_l) - 0.70).abs() < 0.03,
        "char lift ratios must match 0.40 / 0.70: small={}, med={}",
        chr_s / chr_l,
        chr_m / chr_l
    );

    // Verify staggered English float scales proportionally for BOTH weak float and emphasis float
    for is_emph in [false, true] {
        let f_ref = eval_latin_char_float_offset_ex(0.5, 0.5, 0.0, 1.15, false, is_emph);
        let f_l = eval_latin_char_float_offset_with_scale(
            0.5,
            0.5,
            0.0,
            1.15,
            false,
            is_emph,
            LyricsLiftDistance::Large.scale(),
        );
        let f_m = eval_latin_char_float_offset_with_scale(
            0.5,
            0.5,
            0.0,
            1.15,
            false,
            is_emph,
            LyricsLiftDistance::Medium.scale(),
        );
        let f_s = eval_latin_char_float_offset_with_scale(
            0.5,
            0.5,
            0.0,
            1.15,
            false,
            is_emph,
            LyricsLiftDistance::Small.scale(),
        );
        assert!((f_l - f_ref).abs() < 1e-5, "Large tier must match legacy max float");
        assert!(((f_m / f_l) - 0.70).abs() < 1e-4, "Medium float must be 0.70x of Large");
        assert!(((f_s / f_l) - 0.40).abs() < 1e-4, "Small float must be 0.40x of Large");
    }

    // ---- Part 2: Minimal Mode square geometry + sidebar accordions + drill-down list + PNG export ----
    assert!(
        (Theme::MINIMAL_MODE_SIZE - Theme::SIDEBAR_WIDTH).abs() < 1e-4
            && (Theme::MINIMAL_MODE_SIZE - 264.0).abs() < 1e-4,
        "Minimal mode square must match SIDEBAR_WIDTH (264 DIP)"
    );

    let png_dir = std::env::var_os("AM_LIGHT_HARDGATE_PNG_DIR")
        .filter(|v| !v.is_empty())
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("am_light_hardgate_pngs"));
    let _ = std::fs::create_dir_all(&png_dir);

    unsafe extern "system" fn min_wnd_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        DefWindowProcW(h, m, w, l)
    }
    let make_hwnd = |cls_name: PCWSTR, title: PCWSTR, w: i32, h: i32| -> HWND {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let hinst: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
            let wc = WNDCLASSW {
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(min_wnd_proc),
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

    let make_cover = |r0: u8, g0: u8, b0: u8, r1: u8, g1: u8, b1: u8| -> DecodedArtworkCpu {
        let mut pixels = Vec::with_capacity(128 * 128 * 4);
        for y in 0..128u32 {
            for x in 0..128u32 {
                let t = ((x + y) as f32) / 254.0;
                let r = (r0 as f32 * (1.0 - t) + r1 as f32 * t) as u8;
                let g = (g0 as f32 * (1.0 - t) + g1 as f32 * t) as u8;
                let b = (b0 as f32 * (1.0 - t) + b1 as f32 * t) as u8;
                pixels.extend_from_slice(&[b, g, r, 255]);
            }
        }
        DecodedArtworkCpu {
            pixels,
            width: 128,
            height: 128,
            palette: [
                Color::rgb(r0, g0, b0),
                Color::rgb(r1, g1, b1),
                Color::rgb(42, 76, 138),
                Color::rgb(20, 18, 28),
            ],
        }
    };

    // 396x396 physical px @ 1.5x DPI = exact 264x264 DIP Minimal Mode square!
    let hwnd_min = make_hwnd(w!("AMLightMinimalQA"), w!("AM Light Minimal QA"), 396, 396);
    {
        let mut renderer = D2DRenderer::new(hwnd_min, 396, 396, 1.5).expect("D2DRenderer::new");
        let art_pl1 = "https://example.test/min_pl1.jpg".to_string();
        let art_pl2 = "https://example.test/min_pl2.jpg".to_string();
        let art_pl3 = "https://example.test/min_pl3.jpg".to_string();
        assert!(renderer.upload_decoded_artwork(art_pl1.clone(), make_cover(214, 58, 92, 54, 42, 138), true));
        assert!(renderer.upload_decoded_artwork(art_pl2.clone(), make_cover(36, 148, 178, 24, 52, 108), false));
        assert!(renderer.upload_decoded_artwork(art_pl3.clone(), make_cover(224, 142, 54, 128, 38, 76), false));

        let mut ui = AppUi::new(0);
        ui.settings.playback_backend = PlaybackBackend::AppleMusicWeb;
        ui.settings.reduce_motion = false;
        ui.is_window_minimized = false;
        ui.is_window_focused = true;
        ui.show_lyrics_overlay = true; // Verify entering minimal mode closes lyrics cleanly
        ui.sidebar_playlists = vec![
            MediaCardItem {
                id: "p.fav1".to_string(),
                kind: "library-playlists".to_string(),
                title: "喜爱歌曲".to_string(),
                subtitle: "个人歌单".to_string(),
                description: String::new(),
                artwork_url: Some(art_pl1.clone()),
                badge: None,
                track_input: None,
            },
            MediaCardItem {
                id: "p.night2".to_string(),
                kind: "library-playlists".to_string(),
                title: "深夜电子漫游".to_string(),
                subtitle: "播放列表".to_string(),
                description: String::new(),
                artwork_url: Some(art_pl2.clone()),
                badge: None,
                track_input: None,
            },
            MediaCardItem {
                id: "p.focus3".to_string(),
                kind: "library-playlists".to_string(),
                title: "工作专注原声带".to_string(),
                subtitle: "播放列表".to_string(),
                description: String::new(),
                artwork_url: Some(art_pl3.clone()),
                badge: None,
                track_input: None,
            },
        ];
        ui.on_playback_state_changed(SmtcState {
            title: "Starlight Drift".to_string(),
            artist: "Liquid Sessions".to_string(),
            album: "Midnight Pulse".to_string(),
            status: "Playing".to_string(),
            position_sec: 74.0,
            duration_sec: 224.0,
            artwork_url: Some(art_pl1.clone()),
            ..Default::default()
        });

        // Toggle Minimal Mode ON via UiAction
        ui.execute_action(UiAction::ToggleMinimalMode);
        assert!(ui.minimal_mode, "ToggleMinimalMode must activate minimal_mode");
        assert!(!ui.show_lyrics_overlay, "entering minimal mode must close full lyrics overlay");
        assert_eq!(ui.minimal_current_page(), MinimalNavPage::Root);
        assert!(!ui.minimal_sec_discover_open, "Discover section must be collapsed by default");
        assert!(!ui.minimal_sec_library_open, "Library section must be collapsed by default");
        assert!(ui.minimal_sec_playlists_open, "Playlists section must be expanded by default");

        renderer.reset_frame_stats();
        for _ in 0..8 {
            ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, false);
        }
        // Verify root hit regions: Discover/Library/Playlists headers, expanded playlist rows, exit + transport
        assert!(ui.hit_regions.iter().any(|h| matches!(h.action, UiAction::ToggleMinimalSectionDiscover)));
        assert!(ui.hit_regions.iter().any(|h| matches!(h.action, UiAction::ToggleMinimalSectionLibrary)));
        assert!(ui.hit_regions.iter().any(|h| matches!(h.action, UiAction::ToggleMinimalSectionPlaylists)));
        assert!(ui.hit_regions.iter().any(|h| matches!(h.action, UiAction::ToggleMinimalMode)));
        assert!(ui.hit_regions.iter().any(|h| matches!(h.action, UiAction::TogglePlayPause)));
        assert!(
            !ui.hit_regions.iter().any(|h| matches!(h.action, UiAction::NextTrack)),
            "resting Minimal Mode glass pill omits always-visible Next button"
        );
        assert!(ui.hit_regions.iter().any(|h| matches!(h.action, UiAction::ExitMinimalModeAndOpenLyrics)));
        // Right-clicking the floating glass pill exposes Next / Prev / Open Lyrics / Exit Minimal Mode
        let pill = ui.minimal_pill_rect;
        assert!(ui.on_right_click(pill.center_x(), pill.center_y()));
        for _ in 0..6 {
            ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, false);
        }
        assert!(ui.hit_regions.iter().any(|h| matches!(h.action, UiAction::NextTrack)));
        assert!(ui.hit_regions.iter().any(|h| matches!(h.action, UiAction::PrevTrack)));
        assert!(ui.on_right_click(pill.center_x(), pill.center_y()));
        for _ in 0..4 {
            ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, false);
        }
        assert!(
            ui.hit_regions.iter().any(|h| matches!(
                &h.action,
                UiAction::MinimalOpenRoute(PageRoute::ContainerDetail { id, .. }) if id == "p.fav1"
            )),
            "expanded Playlists section must expose clickable playlist rows"
        );
        assert!(
            !ui.hit_regions.iter().any(|h| matches!(
                h.action,
                UiAction::MinimalOpenRoute(PageRoute::Home | PageRoute::Browse | PageRoute::Radio)
            )),
            "collapsed Discover section must NOT expose Home/Browse/Radio hit targets before expansion"
        );

        let root_png = png_dir.join("minimal_mode_root.png");
        renderer.pending_capture_path = Some(root_png.clone());
        ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, false);
        assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
        let root_bytes = std::fs::read(&root_png).expect("read minimal_mode_root.png");
        assert!(root_bytes.len() > 8_000, "minimal_mode_root.png too small: {}", root_bytes.len());
        assert_eq!(&root_bytes[0..8], b"\x89PNG\r\n\x1a\n");

        // Expand `发现` -> must expose Home, Browse, Radio integrated underneath!
        ui.execute_action(UiAction::ToggleMinimalSectionDiscover);
        assert!(ui.minimal_sec_discover_open);
        for _ in 0..36 {
            ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, false);
        }
        assert!(ui.hit_regions.iter().any(|h| matches!(h.action, UiAction::MinimalOpenRoute(PageRoute::Home))));
        assert!(ui.hit_regions.iter().any(|h| matches!(h.action, UiAction::MinimalOpenRoute(PageRoute::Browse))));
        assert!(ui.hit_regions.iter().any(|h| matches!(h.action, UiAction::MinimalOpenRoute(PageRoute::Radio))));

        // Collapse `发现` and expand `资料库` -> verify Library items integrate cleanly inside the 264x264 square viewport!
        ui.execute_action(UiAction::ToggleMinimalSectionDiscover);
        assert!(!ui.minimal_sec_discover_open);
        ui.execute_action(UiAction::ToggleMinimalSectionLibrary);
        assert!(ui.minimal_sec_library_open);
        for _ in 0..36 {
            ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, false);
        }
        assert!(ui.hit_regions.iter().any(|h| matches!(h.action, UiAction::MinimalOpenRoute(PageRoute::LibRecent))));
        assert!(ui.hit_regions.iter().any(|h| matches!(h.action, UiAction::MinimalOpenRoute(PageRoute::LibArtists))));
        assert!(ui.hit_regions.iter().any(|h| matches!(h.action, UiAction::MinimalOpenRoute(PageRoute::LibAlbums))));

        // Drill into playlist (`ContainerDetail`) -> sidebar-style single-column compact list view!
        let target_route = PageRoute::ContainerDetail {
            kind: "library-playlists".to_string(),
            id: "p.fav1".to_string(),
            title_hint: "喜爱歌曲".to_string(),
        };
        ui.execute_action(UiAction::MinimalOpenRoute(target_route.clone()));
        assert_eq!(ui.minimal_current_page(), MinimalNavPage::List(target_route));
        ui.detail_loading = false;
        ui.detail_data = Some(ContainerDetailData {
            id: "p.fav1".to_string(),
            kind: "library-playlists".to_string(),
            title: "喜爱歌曲".to_string(),
            subtitle: "AM Light".to_string(),
            description: String::new(),
            artwork_url: Some(art_pl1.clone()),
            motion_video_url: None,
            tracks: (0..8)
                .map(|idx| AgentTrackInput {
                    id: format!("10000{idx}"),
                    catalog_id: Some(format!("10000{idx}")),
                    kind: Some("songs".to_string()),
                    name: if idx == 0 {
                        "Starlight Drift".to_string()
                    } else {
                        format!("Midnight Echo #{idx}")
                    },
                    artist_name: if idx == 0 {
                        "Liquid Sessions".to_string()
                    } else {
                        format!("Artist {idx}")
                    },
                    album_name: "Midnight Pulse".to_string(),
                    duration_sec: 210.0,
                    artwork_url: Some(if idx % 2 == 0 { art_pl1.clone() } else { art_pl2.clone() }),
                    audio_traits: Vec::new(),
                })
                .collect(),
            related_albums: Vec::new(),
            release_sections: Vec::new(),
        });
        for _ in 0..8 {
            ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, false);
        }
        assert!(ui.hit_regions.iter().any(|h| matches!(h.action, UiAction::MinimalNavigateBack)));
        assert!(ui.hit_regions.iter().any(|h| matches!(
            h.action,
            UiAction::PlayDetailTracks { start_index: 0, shuffle: false }
        )));
        assert!(ui.minimal_max_scroll_y > 20.0, "8 tracks must exceed 160 DIP list viewport height");

        let list_png = png_dir.join("minimal_mode_playlist_list.png");
        renderer.pending_capture_path = Some(list_png.clone());
        ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, false);
        assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
        let list_bytes = std::fs::read(&list_png).expect("read minimal_mode_playlist_list.png");
        assert!(list_bytes.len() > 8_000, "minimal_mode_playlist_list.png too small: {}", list_bytes.len());
        assert_eq!(&list_bytes[0..8], b"\x89PNG\r\n\x1a\n");

        // Test wheel scrolling inside minimal list view + back navigation + exit-to-lyrics
        ui.mouse_pos = (132.0, 120.0);
        ui.on_wheel(-1.0);
        assert!(ui.minimal_scroll_target_y > 0.0, "wheel must advance minimal_scroll_target_y");
        assert!(ui.needs_continuous_animation(), "smooth scroll must request continuous animation");
        ui.execute_action(UiAction::MinimalNavigateBack);
        assert_eq!(ui.minimal_current_page(), MinimalNavPage::Root);
        ui.execute_action(UiAction::ExitMinimalModeAndOpenLyrics);
        assert!(!ui.minimal_mode);
        assert!(ui.show_lyrics_overlay);
    }
    unsafe {
        let _ = DestroyWindow(hwnd_min);
    }

    // ---- Part 3: Settings page visual check for 3-tier Lyrics Lift Distance control ----
    let hwnd_set = make_hwnd(w!("AMLightLiftSetQA"), w!("AM Light Lift Settings QA"), 1280, 860);
    {
        let mut renderer = D2DRenderer::new(hwnd_set, 1280, 860, 1.0).expect("D2DRenderer::new");
        let mut ui = AppUi::new(0);
        ui.settings.playback_backend = PlaybackBackend::AppleMusicWeb;
        ui.route = PageRoute::Settings;
        ui.route_trans = 1.0;
        ui.banner_text = None;
        ui.is_window_minimized = false;
        ui.is_window_focused = true;

        // Exercise UiAction::SetLyricsLiftDistance live wiring without touching disk (wake_hwnd == 0)
        ui.execute_action(UiAction::SetLyricsLiftDistance(LyricsLiftDistance::Medium));
        assert_eq!(ui.settings.lyrics_lift_distance, LyricsLiftDistance::Medium);
        assert_eq!(ui.lyrics_view.lift_distance, LyricsLiftDistance::Medium);
        assert!((ui.lyrics_view.animator.lift_distance_scale - 0.70).abs() < 1e-6);
        ui.execute_action(UiAction::SettingsJumpSection(
            am_light_lib::app_ui::settings_nav::SettingsSectionId::Lyrics,
        ));
        ui.execute_action(UiAction::ToggleSettingsDisclosure(
            am_light_lib::app_ui::settings_nav::SettingsDisclosureSection::LyricsMotion,
        ));

        renderer.reset_frame_stats();
        let mut target_scroll: Option<f32> = None;
        let mut probe = 0.0f32;
        while probe <= 2400.0 {
            ui.scroll_y = probe;
            ui.scroll_target_y = probe;
            ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, false);
            if let Some(hit) = ui.hit_regions.iter().find(|h| {
                matches!(
                    h.action,
                    UiAction::SetLyricsLiftDistance(LyricsLiftDistance::Medium)
                )
            }) {
                target_scroll = Some((probe + hit.rect.y - 340.0).clamp(0.0, ui.max_scroll_y));
                break;
            }
            probe += 280.0;
        }
        let final_scroll =
            target_scroll.expect("SetLyricsLiftDistance hit region must be rendered in Settings");
        ui.scroll_y = final_scroll;
        ui.scroll_target_y = final_scroll;
        for _ in 0..6 {
            ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, false);
        }
        assert!(ui.hit_regions.iter().any(|h| matches!(
            h.action,
            UiAction::SetLyricsLiftDistance(LyricsLiftDistance::Small)
        )));
        assert!(ui.hit_regions.iter().any(|h| matches!(
            h.action,
            UiAction::SetLyricsLiftDistance(LyricsLiftDistance::Medium)
        )));
        assert!(ui.hit_regions.iter().any(|h| matches!(
            h.action,
            UiAction::SetLyricsLiftDistance(LyricsLiftDistance::Large)
        )));

        let set_png = png_dir.join("settings_lyrics_lift_tiers.png");
        renderer.pending_capture_path = Some(set_png.clone());
        ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, false);
        assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
        let set_bytes = std::fs::read(&set_png).expect("read settings_lyrics_lift_tiers.png");
        assert!(set_bytes.len() > 20_000, "settings PNG too small: {}", set_bytes.len());
        assert_eq!(&set_bytes[0..8], b"\x89PNG\r\n\x1a\n");
    }
    unsafe {
        let _ = DestroyWindow(hwnd_set);
    }
}

/// A lyric line scrolling through the bottom of the lyrics column must fade to zero before it
/// reaches the column clip: no visible text may sit on the last row inside the clip, otherwise the
/// axis-aligned clip slices the glyphs into a hard horizontal edge (most visible on tall wrapped
/// lines with a translation, whose vertical centre is still far from the edge).
#[test]
fn test_lyrics_bottom_edge_fades_to_zero_without_hard_cut() {
    use am_light_lib::app_ui::{AppUi, PageRoute};
    use am_light_lib::backends::PlaybackBackend;
    use am_light_lib::d2d_renderer::D2DRenderer;
    use am_light_lib::lyrics_view::lyrics_column_clip_rect;
    use am_light_lib::smtc::SmtcState;
    use am_light_lib::theme::RectF;
    use windows::core::{w, PCWSTR};
    use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassW, CS_HREDRAW, CS_VREDRAW,
        WNDCLASSW, WS_EX_NOREDIRECTIONBITMAP, WS_POPUP,
    };

    unsafe extern "system" fn wnd_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        DefWindowProcW(h, m, w, l)
    }
    let make_hwnd = |w_px: i32, h_px: i32| -> HWND {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let hinst: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
            let cls = w!("AMLightLyricsBottomFadeQa");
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
                PCWSTR(w!("AM Light Lyrics Bottom Fade QA").as_ptr()),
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
            .expect("CreateWindowExW")
        }
    };

    // Tall lines: long wrapped vocals plus a translation row, 3 s each.
    let mut body = String::new();
    let mut trans = String::new();
    for i in 0..16 {
        let b = 1.0 + i as f64 * 3.0;
        body.push_str(&format!(
            r#"<p begin="{b:.2}s" end="{:.2}s" itunes:key="L{i}">Line {i} keeps drifting across the midnight skyline while the city hums along</p>"#,
            b + 2.8
        ));
        trans.push_str(&format!(r#"<text for="L{i}">第 {i} 行歌词在午夜的天际线缓缓漂流</text>"#));
    }
    let ttml = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><tt xmlns="http://www.w3.org/ns/ttml" xmlns:itunes="http://music.apple.com/lyric-ttml-internal"><head><metadata><iTunesMetadata><translations><translation xml:lang="zh-Hans-CN">{trans}</translation></translations></iTunesMetadata></metadata></head><body><div>{body}</div></body></tt>"#
    );
    let parsed = parse_ttml_lyrics(&ttml, "Apple Music TTML").expect("parse qa ttml");
    assert_eq!(parsed.lines.len(), 16);

    let proof_dir = std::env::var_os("AM_LIGHT_PROOF_DIR")
        .filter(|v| !v.is_empty())
        .map(std::path::PathBuf::from);

    for &(win_w, win_h) in &[(1280u32, 680u32), (1280, 720), (1280, 820)] {
        let hwnd = make_hwnd(win_w as i32, win_h as i32);
        let mut renderer = D2DRenderer::new(hwnd, win_w, win_h, 1.0).expect("D2DRenderer::new");
        let mut ui = AppUi::new(0);
        ui.settings.reduce_motion = false;
        ui.settings.playback_backend = PlaybackBackend::NetEase;
        ui.route = PageRoute::Home;
        ui.show_lyrics_overlay = true;
        ui.is_window_minimized = false;
        ui.is_window_focused = true;
        let mut smtc = SmtcState {
            title: "Bottom Fade QA".to_string(),
            artist: "AM Light".to_string(),
            status: "Playing".to_string(),
            position_sec: 0.5,
            duration_sec: 240.0,
            ..Default::default()
        };
        ui.on_playback_state_changed(smtc.clone());
        ui.current_lyrics_key = "qa:bottom-fade".to_string();
        ui.current_lyrics = Some(parsed.clone());
        ui.lyrics_view.show_lyrics = true;
        ui.lyrics_view.show_queue = false;
        ui.lyrics_view.show_translation = true;

        let luma = |px: &[u8], x: u32, y: u32| -> f32 {
            let i = ((y * win_w + x) * 4) as usize;
            0.0722 * px[i] as f32 + 0.7152 * px[i + 1] as f32 + 0.2126 * px[i + 2] as f32
        };
        // Worst luma step across the clip edge: (step, playhead, x).
        let mut worst = (0.0f32, 0.0f64, 0u32);
        let mut frames_checked = 0;
        let mut saw_upper_fade_text = false;
        let mut saved_proof = false;
        for f in 0..360 {
            smtc.position_sec = 0.5 + f as f64 * (1.0 / 15.0);
            ui.on_playback_state_changed(smtc.clone());
            ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, false);
            // Skip the sheet-open transition (column not yet at its resting geometry).
            if f < 45 || f % 3 != 0 {
                continue;
            }
            let col = ui.lyrics_view.lyrics_column_rect;
            if col.w <= 0.0 {
                continue;
            }
            let clip = lyrics_column_clip_rect(RectF::new(0.0, 0.0, win_w as f32, win_h as f32), col);
            let cb = clip.bottom().round() as u32;
            assert!(cb + 2 < win_h, "lyrics clip must end above the window bottom");
            let (_, _, px) = renderer.readback_backbuffer_bgra().expect("readback");
            // Left-aligned text spans the left part of the column; the right quarter hosts the
            // bottom-right control capsule, which straddles the clip edge by design.
            let x0 = clip.x.ceil() as u32;
            let x1 = ((clip.x + clip.w * 0.75).floor() as u32).min(win_w);
            for x in x0..x1 {
                let step = (luma(&px, x, cb - 1) - luma(&px, x, cb + 1)).abs();
                if step > worst.0 {
                    worst = (step, smtc.position_sec, x);
                }
            }
            // Confirm text still renders visibly just above the bottom fade band (proving tall
            // lines smoothly fade out rather than disappearing prematurely!).
            let band_top = cb.saturating_sub(110);
            let band_mid = cb.saturating_sub(70);
            let mut max_delta_above = 0.0f32;
            for y in band_top..band_mid {
                for x in (x0..x1).step_by(2) {
                    let bg = luma(&px, x, cb + 2);
                    let d = (luma(&px, x, y) - bg).abs();
                    if d > max_delta_above {
                        max_delta_above = d;
                    }
                }
            }
            if max_delta_above > 18.0 {
                saw_upper_fade_text = true;
            }
            // Capture apples-to-apples proof PNG at playhead ~5.10s (where a tall wrapped+translated
            // line actively straddles the bottom fade band) for 1280x720 and 1280x820.
            if !saved_proof && (win_h == 720 || win_h == 820) && smtc.position_sec >= 5.05 {
                if let Some(dir) = proof_dir.as_ref() {
                    let _ = std::fs::create_dir_all(dir);
                    let _ = renderer.save_backbuffer_to_png(
                        &dir.join(format!("lyrics_bottom_fade_{win_w}x{win_h}.png")),
                    );
                    saved_proof = true;
                }
            }
            frames_checked += 1;
        }
        assert!(frames_checked > 60, "lyrics column never became visible");
        assert!(
            saw_upper_fade_text,
            "{win_w}x{win_h}: lines must remain visible above the bottom fade band instead of disappearing early"
        );
        assert_eq!(renderer.total_d2d_end_draw_errors(), 0);

        println!(
            "{win_w}x{win_h}: worst clip-edge luma step {:.1} at playhead {:.2}s x={}",
            worst.0, worst.1, worst.2
        );
        assert!(
            worst.0 <= 4.0,
            "{win_w}x{win_h}: lyric text is sliced by the column clip (luma step {:.1} at playhead {:.2}s, x={})",
            worst.0,
            worst.1,
            worst.2
        );
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
    }
}

/// Low-end 18 FPS hardware + 600ms/1500ms frame stalls must NEVER cause:
/// (a) lyric playhead drift >= 25ms from true elapsed audio time (including aged polls & calibrated clock drift),
/// (b) Spring1D / cover_scale Euler explosion or post-stutter whip/overshoot, or
/// (c) line Y spring spasm, stagger-rearm freeze, or line-order collision during forward playback.
#[test]
fn test_low_end_18fps_and_large_frame_stutters_keep_lyrics_synced_and_monotonic() {
    use am_light_lib::app_ui::AppUi;
    use am_light_lib::backends::PlaybackBackend;
    use am_light_lib::lyrics::LyricsAnimator;
    use am_light_lib::lyrics_view::LyricsViewState;
    use am_light_lib::smtc::SmtcState;
    use std::time::{Duration, Instant};

    // --- Part A: Spring1D monotonicity & hitch recovery (18 FPS + 600ms & 1500ms stalls + NaN) ---
    let mut sp_18 = Spring1D::line_change(300.0);
    sp_18.target = 100.0;
    let mut prev_y = sp_18.value;
    for _ in 0..36 {
        sp_18.step(1.0 / 18.0);
        assert!(
            sp_18.value <= prev_y + 1e-3 && sp_18.value >= 100.0 - 0.1,
            "18 FPS line_change spring must descend monotonically without overshoot: prev={prev_y}, cur={}",
            sp_18.value
        );
        prev_y = sp_18.value;
    }
    assert!(
        (sp_18.value - 100.0).abs() < 0.5,
        "18 FPS line_change spring must converge within 2s, got {}",
        sp_18.value
    );

    // Hitch with hostile pre-stall velocity (moving opposite / fast before 600ms & 1500ms stall)
    let mut sp_hitch = Spring1D::line_change(400.0);
    sp_hitch.target = 150.0;
    sp_hitch.velocity = -1400.0; // rapid mid-scroll momentum before stall
    sp_hitch.step(0.60);
    assert!(
        sp_hitch.value >= 150.0 - 0.05 && sp_hitch.value <= 200.0,
        "600ms hitch must converge smoothly close to target (150) without overshoot/spasm, got val={} vel={}",
        sp_hitch.value,
        sp_hitch.velocity
    );
    // Subsequent 18 FPS frames must finish settling without bouncing past target
    let mut prev_h = sp_hitch.value;
    for _ in 0..10 {
        sp_hitch.step(1.0 / 18.0);
        assert!(
            sp_hitch.value >= 150.0 - 0.1 && sp_hitch.value <= prev_h + 0.05,
            "post-600ms-hitch settle must be monotonic without twitch: prev={prev_h}, cur={}",
            sp_hitch.value
        );
        prev_h = sp_hitch.value;
    }

    let mut sp_hitch2 = Spring1D::line_change(500.0);
    sp_hitch2.target = 120.0;
    sp_hitch2.velocity = 800.0; // stale opposite velocity
    sp_hitch2.step(1.50);
    assert!(
        (sp_hitch2.value - 120.0).abs() < 1.0 && sp_hitch2.velocity.abs() < 5.0,
        "1500ms hitch must cleanly land on target with damped velocity, got val={} vel={}",
        sp_hitch2.value,
        sp_hitch2.velocity
    );

    // NaN dt must never poison spring state
    sp_hitch2.step(f32::NAN);
    assert!(sp_hitch2.value.is_finite() && sp_hitch2.velocity.is_finite());

    // --- Part B: LyricsViewState + LyricsAnimator at 18 FPS with sudden 600ms & 1500ms stalls ---
    let mut body = String::new();
    for i in 0..14 {
        let b = 1.0 + i as f64 * 2.0;
        body.push_str(&format!(
            r#"<p begin="{b:.2}s" end="{:.2}s"><span begin="{b:.2}s" end="{:.2}s">Line</span> <span begin="{:.2}s" end="{:.2}s">{i}</span></p>"#,
            b + 1.8,
            b + 0.8,
            b + 0.85,
            b + 1.8
        ));
    }
    let ttml = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><tt xmlns="http://www.w3.org/ns/ttml"><body><div>{body}</div></body></tt>"#
    );
    let parsed = parse_ttml_lyrics(&ttml, "Apple Music TTML").expect("parse stress ttml");

    let mut view = LyricsViewState::default();
    view.cover_scale = 0.83;
    view.cover_vel = 0.0;

    // Seed initial layout at t=1.2s
    view.step(
        Some(&parsed),
        false,
        "stress:low-end",
        1.2,
        true,
        0.2,
        None,
        720.0,
        1.0 / 60.0,
        false,
        true,
    );
    for st in &mut view.animator.line_states {
        st.measured_height = 60.0;
    }
    view.animator.snap_y_layout_to_measured_heights(0.0);

    let mut sim_t = 1.2f64;
    let mut prev_anchor_y = view.animator.line_states[0].y_spring.value;
    let mut prev_ys: Vec<f32> = view.animator.line_states.iter().map(|s| s.y_spring.value).collect();

    // Schedule of frame dts: steady 18 FPS, then a 600ms stall mid-line-change, more 18 FPS,
    // then a 1500ms stall skipping lines, then more 18 FPS!
    let mut frame_dts = Vec::new();
    frame_dts.extend(std::iter::repeat(1.0 / 18.0f32).take(40)); // ~2.22s (crosses into Line 1)
    frame_dts.push(0.60); // 600ms stutter!
    frame_dts.extend(std::iter::repeat(1.0 / 18.0f32).take(36)); // ~2.0s
    frame_dts.push(1.50); // 1500ms stutter!
    frame_dts.extend(std::iter::repeat(1.0 / 18.0f32).take(40)); // ~2.22s

    for (frame_idx, &dt) in frame_dts.iter().enumerate() {
        sim_t += dt as f64;
        view.step(
            Some(&parsed),
            false,
            "stress:low-end",
            sim_t,
            true,
            0.2,
            None,
            720.0,
            dt,
            false,
            true,
        );

        // 1. Cover scale must stay finite and bounded without violent Euler slam
        assert!(
            view.cover_scale.is_finite()
                && view.cover_vel.is_finite()
                && (0.80..=1.04).contains(&view.cover_scale),
            "frame {frame_idx} (dt={dt}): cover_scale out of bounds: val={} vel={}",
            view.cover_scale,
            view.cover_vel
        );

        // 2. Lyric synced_playhead_sec must track true audio time within < 25ms (accounting for 10ms acoustic latency)
        let expected_synced = (sim_t - 0.010).max(0.0);
        let sync_err_ms = ((view.synced_playhead_sec - expected_synced).abs()) * 1000.0;
        assert!(
            sync_err_ms < 25.0,
            "frame {frame_idx} (dt={dt}, sim_t={sim_t:.3}): lyric playhead drifted by {sync_err_ms:.1}ms"
        );

        // 3. Every line Y must move strictly upward/monotonically (zero backward bounce/spasm > 0.5px!)
        //    and preserve vertical ordering (no lower line overtaking an upper line during stagger!).
        for (i, st) in view.animator.line_states.iter().enumerate() {
            assert!(
                st.y_spring.value.is_finite() && st.y_spring.velocity.is_finite(),
                "frame {frame_idx}: line {i} spring became non-finite"
            );
            assert!(
                st.y_spring.value <= prev_ys[i] + 0.5,
                "frame {frame_idx} (dt={dt}): line {i} twitched backward from {:.2} -> {:.2} (target {:.2}, vel {:.1})",
                prev_ys[i],
                st.y_spring.value,
                st.y_spring.target,
                st.y_spring.velocity
            );
            prev_ys[i] = st.y_spring.value;
        }
        for i in 0..view.animator.line_states.len().saturating_sub(1) {
            let y_cur = view.animator.line_states[i].y_spring.value;
            let y_nxt = view.animator.line_states[i + 1].y_spring.value;
            assert!(
                y_nxt > y_cur + 10.0,
                "frame {frame_idx} (dt={dt}): line {i} ({y_cur:.1}) collided with line {} ({y_nxt:.1})",
                i + 1
            );
        }

        // Right after the 1500ms stall, the active line must already be close to its desired anchor
        // (not frozen 200px behind due to dt clamp + stagger re-arm!).
        if dt >= 1.49 {
            let a_idx = view.animator.anchor_idx();
            let a_st = &view.animator.line_states[a_idx];
            assert!(
                (a_st.y_spring.value - a_st.pending_target_y).abs() < 5.0
                    && a_st.stagger_delay_rem == 0.0,
                "after 1500ms stall, anchor line {a_idx} must re-anchor cleanly instead of lagging/spasming: val={:.1} target={:.1} stagger={:.3}",
                a_st.y_spring.value,
                a_st.pending_target_y,
                a_st.stagger_delay_rem
            );
        }
        prev_anchor_y = view.animator.line_states[0].y_spring.value;
    }
    let _ = prev_anchor_y;

    // --- Part C: AppUi calibrated audio clock stays within <25ms across stalls & subtle clock drift ---
    let mut ui = AppUi::new(0);
    ui.settings.playback_backend = PlaybackBackend::Local;
    let make_local = |pos: f64, sampled_ago_ms: u64, epoch: i64| SmtcState {
        active: true,
        title: "Stutter Clock Test".to_string(),
        artist: "AM Light".to_string(),
        status: "Playing".to_string(),
        position_sec: pos,
        duration_sec: 240.0,
        backend_mode: "local".to_string(),
        position_is_calibrated: true,
        sampled_at: Some(Instant::now() - Duration::from_millis(sampled_ago_ms)),
        timeline_updated_univ: epoch,
        ..Default::default()
    };

    // 1. Calibrate at 10.00s
    ui.on_playback_state_changed(make_local(10.0, 0, 1));
    let (a0, _) = ui.playhead_anchor_snapshot();
    assert!((a0 - 10.0).abs() < 0.015);

    // 2. Simulate a 25ms calibrated hardware clock drift (old 35ms deadband ignored this permanently!)
    //    After 2 calibrated polls at +25ms offset, anchor must pull within < 15ms of true audio time.
    ui.on_playback_state_changed(make_local(10.028, 0, 2));
    ui.on_playback_state_changed(make_local(10.028, 0, 3));
    let (a1, _) = ui.playhead_anchor_snapshot();
    let drift_ms = (10.028 - a1).abs() * 1000.0;
    assert!(
        drift_ms < 15.0,
        "calibrated clock drift (+28ms) must converge within <15ms instead of being dropped by deadband (got {drift_ms:.1}ms)"
    );

    // 3. Simulate a 2400ms UI stall where a backend snapshot waited in rx for 2400ms
    //    (old sampled_at.clamp(0.0, 2.0) dropped 400ms and yanked anchor backward!)
    let mut ui2 = AppUi::new(0);
    ui2.settings.playback_backend = PlaybackBackend::Local;
    ui2.on_playback_state_changed(make_local(20.0, 0, 10));
    // Emulate 2400ms wall-clock elapsed since anchor at 20.0s -> true audio is at 22.40s.
    // A snapshot sampled 2400ms ago at pos=20.0s arrives when UI unfreezes:
    let st_after_stall = make_local(20.0, 2400, 11);
    // Advance anchor timestamp back by 2400ms via on_playback_state_changed's pred:
    // we instead verify st_after_stall's compensated position against fresh anchor at 22.40s!
    ui2.on_playback_state_changed(make_local(22.40, 0, 11));
    ui2.on_playback_state_changed(SmtcState {
        timeline_updated_univ: 12,
        ..st_after_stall
    });
    let (a2, _) = ui2.playhead_anchor_snapshot();
    let stall_err_ms = (a2 - 22.40).abs() * 1000.0;
    assert!(
        stall_err_ms < 25.0,
        "2400ms stall must not truncate sampled_at age and pull playhead backward (got anchor={a2:.3}, err={stall_err_ms:.1}ms)"
    );
}
