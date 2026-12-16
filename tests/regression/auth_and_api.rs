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

fn fake_jwt(header_json: &str, payload_json: &str) -> String {
    let h = general_purpose::URL_SAFE_NO_PAD.encode(header_json.as_bytes());
    let p = general_purpose::URL_SAFE_NO_PAD.encode(payload_json.as_bytes());
    let s = general_purpose::URL_SAFE_NO_PAD.encode(b"signature-bytes-for-test");
    format!("{h}.{p}.{s}")
}

#[test]
fn test_normalize_user_token_variants() {
    assert_eq!(normalize_user_token("  AbC123+x/y==  "), "AbC123+x/y==");
    assert_eq!(
        normalize_user_token(r#"media-user-token="AbC123%2Bx%2Fy%3D%3D";"#),
        "AbC123+x/y=="
    );
    assert_eq!(
        normalize_user_token(
            "Cookie: geo=CN; itvt=foo; media-user-token=TokenVal%2B1%3D; other=bar"
        ),
        "TokenVal+1="
    );
    assert_eq!(
        normalize_user_token("Media-User-Token: DirectHeaderValue==\n"),
        "DirectHeaderValue=="
    );
    assert_eq!(normalize_user_token("   \"\"   "), "");
}

#[test]
fn test_extract_best_dev_token_handles_eyj0e_and_expiry() {
    let expired = fake_jwt(
        r#"{"typ":"JWT","alg":"ES256","kid":"WebPlayKid"}"#,
        r#"{"iss":"AMPWebPlay","exp":1000}"#,
    );
    let non_amp = fake_jwt(
        r#"{"alg":"ES256","typ":"JWT","kid":"OtherKid"}"#,
        r#"{"iss":"Other","exp":9999999999}"#,
    );
    let current_amp = fake_jwt(
        r#"{"typ":"JWT","alg":"ES256","kid":"WebPlayKid"}"#,
        r#"{"iss":"AMPWebPlay","exp":9999999999}"#,
    );
    let bundle = format!("var a=\"{expired}\"; var b=\"{non_amp}\"; var c=\"{current_amp}\";");
    let picked = extract_best_dev_token(&bundle, 5000).expect("should find valid JWT");
    assert_eq!(picked.token, current_amp);
    assert_eq!(picked.kid.as_deref(), Some("WebPlayKid"));
}

#[test]
fn test_convert_to_musics_uri() {
    assert_eq!(
        convert_to_musics_uri("https://music.apple.com/cn/album/test/123").unwrap(),
        "musics://music.apple.com/cn/album/test/123"
    );
    assert_eq!(
        convert_to_musics_uri("music://music.apple.com/us/song/456").unwrap(),
        "musics://music.apple.com/us/song/456"
    );
    assert!(convert_to_musics_uri("https://evil.example.com/foo").is_err());
}

#[test]
fn test_bplist_roundtrip_cjk_nested_playback_command() {
    let cmd = PlistValue::dict([
        ("cid", PlistValue::UInt(105)),
        ("subsystem-id", PlistValue::Int(2)),
        ("command-id", PlistValue::Int(5000)),
        ("negativeCheck", PlistValue::Int(-42)),
        ("flag", PlistValue::Bool(true)),
        (
            "command-params",
            PlistValue::dict([
                ("action", PlistValue::String("play".to_string())),
                ("startTime", PlistValue::Real(30.25)),
                (
                    "storeParams",
                    PlistValue::dict([(
                        "items",
                        PlistValue::Array(vec![PlistValue::dict([(
                            "name",
                            PlistValue::String("Hong Kong (feat. 王菲季候風)".to_string()),
                        )])]),
                    )]),
                ),
            ]),
        ),
    ]);

    let hex = encode_bplist_hex(&cmd);
    assert!(hex.starts_with("62706C6973743030"));
    let decoded = decode_bplist_hex(&hex).expect("should decode bplist hex");
    assert_eq!(decoded.get("command-id").and_then(PlistValue::as_i64), Some(5000));
    assert_eq!(decoded.get("negativeCheck").and_then(PlistValue::as_i64), Some(-42));
    let empty = decode_bplist_hex(&empty_dict_hex()).expect("empty dict");
    assert_eq!(empty.as_dict().map(|m| m.len()), Some(0));
}

#[test]
fn test_parse_track_and_audio_traits_badge() {
    let sample = json!({
        "id": "i.lib123",
        "attributes": {
            "name": "晴天",
            "artistName": "周杰伦",
            "albumName": "叶惠美",
            "durationInMillis": 269000,
            "audioTraits": ["hi-res-lossless", "lossless", "atmos"],
            "artwork": { "url": "https://is1-ssl.mzstatic.com/image/thumb/Music/{w}x{h}bb.jpg" },
            "playParams": { "id": "i.lib123", "isLibrary": true, "catalogId": "1440818842" }
        }
    });
    let parsed = parse_track_from_am_json(&sample, None, None).expect("should parse track");
    assert_eq!(parsed.effective_adam_id(), "1440818842");
    assert_eq!(
        format_audio_traits_badge(&parsed.audio_traits).as_deref(),
        Some("Hi-Res 无损 · 杜比全景声")
    );
}

#[test]
fn test_com_security_init_order_and_playback_delegate_events() {
    use am_light_lib::am_agent::{
        com_security_init_hr, dispatch_playback_event_plist, get_playback_state,
        init_process_com_security, playback_event_count, query_playback_delegate_iid,
    };

    // Dedicated MTA PB_DELEGATE supports IUnknown and IPlaybackEventDelegate, while
    // rejecting IID_IAgileObject and unknown IIDs with E_NOINTERFACE (-2147467262) so
    // AMPLibraryAgent wraps our proxy via RoGetAgileReference for STA -> MTA callbacks.
    assert_eq!(
        query_playback_delegate_iid(0, 0, 0, [0xC0, 0, 0, 0, 0, 0, 0, 0x46]),
        0
    );
    assert_eq!(
        query_playback_delegate_iid(
            0xF0E2_09BE,
            0x7FB1,
            0x5E1E,
            [0x98, 0x79, 0xB6, 0x22, 0xAE, 0x7C, 0xCA, 0x41]
        ),
        0
    );
    assert_eq!(
        query_playback_delegate_iid(
            0x94EA_2B94,
            0xE9CC,
            0x49E0,
            [0xC0, 0xFF, 0xEE, 0x64, 0xCA, 0x8F, 0x5B, 0x90]
        ),
        -2147467262 // E_NOINTERFACE
    );
    assert_eq!(
        query_playback_delegate_iid(
            0xDEAD_BEEF,
            0x1234,
            0x5678,
            [0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08]
        ),
        -2147467262 // E_NOINTERFACE
    );

    // Even when audio_viz::list_output_devices or smtc::get_smtc_state is called in any order,
    // CoInitializeSecurity MUST have succeeded with S_OK (0) rather than RPC_E_TOO_LATE (0x80010119)!
    let _ = am_light_lib::audio_viz::list_output_devices();
    let hr = init_process_com_security();
    const RPC_E_TOO_LATE: i32 = 0x8001_0119u32 as i32;
    assert_ne!(
        hr, RPC_E_TOO_LATE,
        "CoInitializeSecurity must never fail with RPC_E_TOO_LATE (0x80010119)"
    );
    assert_eq!(
        hr, 0,
        "CoInitializeSecurity expected S_OK (0), got 0x{:08X}",
        hr as u32
    );
    assert_eq!(com_security_init_hr(), 0);

    // Verify startup order in src/lib.rs: init_process_com_security() runs before restore_stale_routing_on_startup,
    // D2DRenderer::new, and AppUi::new.
    let lib_src = std::fs::read_to_string("src/lib.rs").expect("read src/lib.rs");
    let fn_start = lib_src
        .find("pub fn run_native_app()")
        .expect("run_native_app");
    let run_body = &lib_src[fn_start..];
    let sec_pos = run_body
        .find("init_process_com_security()")
        .expect("init_process_com_security call");
    let restore_pos = run_body
        .find("restore_stale_routing_on_startup()")
        .expect("restore_stale_routing_on_startup call");
    let d2d_pos = run_body
        .find("D2DRenderer::new")
        .expect("D2DRenderer::new call");
    let ui_pos = run_body.find("AppUi::new").expect("AppUi::new call");
    assert!(
        sec_pos < restore_pos && sec_pos < d2d_pos && sec_pos < ui_pos,
        "init_process_com_security must execute before any COM consumer in run_native_app"
    );

    // Verify AMPLibraryAgent playback event plist updates timeline, status, duration, and lossless badge
    let before_cnt = playback_event_count();
    let evt_play = PlistValue::dict([
        ("canBePositioned", PlistValue::Bool(true)),
        ("currentTime", PlistValue::Real(36.50)),
        ("duration", PlistValue::Real(244.0)),
        ("isPlaying", PlistValue::Bool(true)),
        ("audioFormatSampleRate", PlistValue::UInt(44_100)),
        ("audioFormatBitDepth", PlistValue::UInt(16)),
    ]);
    dispatch_playback_event_plist(&evt_play);
    assert_eq!(playback_event_count(), before_cnt + 1);

    let st1 = get_playback_state();
    assert_eq!(st1.status, "Playing");
    assert!((st1.duration_sec - 244.0).abs() < 0.01);
    assert!((36.50..=36.80).contains(&st1.position_sec));
    assert_eq!(st1.audio_quality.as_deref(), Some("ALAC 16-bit / 44.1kHz"));

    std::thread::sleep(std::time::Duration::from_millis(65));
    let st2 = get_playback_state();
    assert!(
        st2.position_sec > st1.position_sec + 0.03,
        "timeline must advance monotonically while Playing: {} -> {}",
        st1.position_sec,
        st2.position_sec
    );

    // Verify 24-bit / 96kHz Hi-Res ALAC event & Paused state transition
    let evt_hires = PlistValue::dict([
        ("canBePositioned", PlistValue::Bool(true)),
        ("currentTime", PlistValue::Real(88.25)),
        ("duration", PlistValue::Real(266.6)),
        ("isPlaying", PlistValue::Bool(true)),
        ("audioFormatSampleRate", PlistValue::UInt(96_000)),
        ("audioFormatBitDepth", PlistValue::UInt(24)),
    ]);
    dispatch_playback_event_plist(&evt_hires);
    let st_hires = get_playback_state();
    assert_eq!(st_hires.status, "Playing");
    assert!((st_hires.duration_sec - 266.6).abs() < 0.01);
    assert!((88.25..=88.55).contains(&st_hires.position_sec));
    assert_eq!(
        st_hires.audio_quality.as_deref(),
        Some("ALAC 24-bit / 96kHz")
    );

    let evt_pause = PlistValue::dict([("isPlaying", PlistValue::Bool(false))]);
    dispatch_playback_event_plist(&evt_pause);
    assert_eq!(get_playback_state().status, "Paused");

    // Reset clean Stopped state so other tests see idle state
    dispatch_playback_event_plist(&PlistValue::dict([
        ("currentTime", PlistValue::Real(0.0)),
        ("isPlaying", PlistValue::Bool(false)),
    ]));
}

#[test]
fn test_apple_music_drm_diagnosis_healthy_readonly_and_redirections() {
    use am_light_lib::drm_fix::diagnose_drm_paths;

    let uniq = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!("am_light_drm_test_{uniq}"));
    let adi_dir = root.join("adi");
    let sc_dir = root.join("SC Info");
    let sc_file = sc_dir.join("SC Info.txt");
    let _ = std::fs::remove_dir_all(&root);

    // 1. Missing folder -> healthy initial state
    let rep0 = diagnose_drm_paths(&adi_dir, &sc_file, Vec::new());
    assert!(rep0.checked && rep0.healthy && !rep0.adi_dir_exists && rep0.adi_file_count == 0);

    // 2. Writable ADI file -> healthy
    std::fs::create_dir_all(&adi_dir).unwrap();
    std::fs::create_dir_all(&sc_dir).unwrap();
    let adi_pb = adi_dir.join("adi.pb");
    std::fs::write(&adi_pb, b"test-adi").unwrap();
    let rep1 = diagnose_drm_paths(&adi_dir, &sc_file, Vec::new());
    assert!(rep1.healthy && rep1.adi_dir_exists && rep1.adi_file_count == 1);
    assert!(rep1.unwritable_files.is_empty());

    // 3. Read-only ADI file -> detected as unhealthy
    let mut perms = std::fs::metadata(&adi_pb).unwrap().permissions();
    perms.set_readonly(true);
    std::fs::set_permissions(&adi_pb, perms).unwrap();
    let rep2 = diagnose_drm_paths(&adi_dir, &sc_file, Vec::new());
    assert!(!rep2.healthy);
    assert_eq!(rep2.unwritable_files, vec!["adi.pb".to_string()]);

    // Restore write bit for clean removal & test redirection warning
    let mut perms2 = std::fs::metadata(&adi_pb).unwrap().permissions();
    perms2.set_readonly(false);
    std::fs::set_permissions(&adi_pb, perms2).unwrap();
    let rep3 = diagnose_drm_paths(
        &adi_dir,
        &sc_file,
        vec!["LibSidePath = C:\\Sideloadly\\CoreADI.dll".to_string()],
    );
    assert!(rep3.healthy);
    assert_eq!(rep3.hklm_redirections.len(), 1);
    assert!(rep3.summary.contains("第三方 DRM 重定向"));

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn test_remote_version_semver_compare() {
    use am_light_lib::app_ui::is_remote_version_newer;

    assert!(is_remote_version_newer("0.2.1", "v0.2.2"));
    assert!(is_remote_version_newer("0.2.1", "v0.10.0"));
    assert!(is_remote_version_newer("0.2.1", "1.0.0"));
    assert!(!is_remote_version_newer("0.2.1", "v0.2.1"));
    assert!(!is_remote_version_newer("0.2.1", "v0.2.0"));
    assert!(!is_remote_version_newer("0.2.1", "invalid-tag"));
}

#[test]
fn test_v027_multi_backend_switching_cookies_flac_specs_and_live_apis() {
    use am_light_lib::app_ui::{
        get_active_playback_backend, AppSettings, AppUi, PageRoute, UiAction,
    };
    use am_light_lib::backends::{NetEaseQuality, PlaybackBackend, QQQuality};
    use am_light_lib::native_player::{detect_audio_magic_ext, parse_flac_streaminfo};
    use am_light_lib::netease_api;
    use am_light_lib::qq_api;

    // 1. Legacy AppSettings JSON backward compatibility: defaults cleanly to AppleMusicNative
    let legacy: AppSettings =
        serde_json::from_str(r#"{"storefront":"jp","use_builtin_service":true}"#)
            .expect("legacy settings deserialize");
    assert_eq!(legacy.playback_backend, PlaybackBackend::AppleMusicNative);
    assert_eq!(legacy.netease_quality, NetEaseQuality::ExHigh);
    assert_eq!(legacy.qq_quality, QQQuality::Mp3_320);

    // 2. Roundtrip serialization of all 8 PlaybackBackend variants + headings & motion support
    assert_eq!(PlaybackBackend::ALL.len(), 10);
    for &be in &PlaybackBackend::ALL {
        let s = serde_json::to_string(&be).unwrap();
        let back: PlaybackBackend = serde_json::from_str(&s).unwrap();
        assert_eq!(back, be);
        assert!(!be.short_label().is_empty());
        assert!(!be.display_name().is_empty());
        assert!(!be.home_heading().is_empty());
        assert!(!be.search_placeholder().is_empty());
    }
    assert!(PlaybackBackend::AppleMusicNative.supports_motion_artwork());
    assert!(PlaybackBackend::AppleMusicWeb.supports_motion_artwork());
    assert!(!PlaybackBackend::NetEase.supports_motion_artwork());
    assert!(!PlaybackBackend::QQMusic.supports_motion_artwork());
    assert!(!PlaybackBackend::Spotify.supports_motion_artwork());
    assert!(!PlaybackBackend::Spotify.uses_native_stream_player());
    assert_eq!(PlaybackBackend::Spotify.mode_tag(), "spotify");

    // 3. UI backend switching updates settings, global active backend, clears stale caches cleanly
    let mut ui = AppUi::new(0);
    ui.execute_action(UiAction::SetPlaybackBackend(PlaybackBackend::NetEase));
    assert_eq!(ui.settings.playback_backend, PlaybackBackend::NetEase);
    assert_eq!(get_active_playback_backend(), PlaybackBackend::NetEase);
    ui.execute_action(UiAction::SetNetEaseQuality(NetEaseQuality::HiRes));
    assert_eq!(ui.settings.netease_quality, NetEaseQuality::HiRes);

    ui.execute_action(UiAction::SetPlaybackBackend(PlaybackBackend::QQMusic));
    assert_eq!(ui.settings.playback_backend, PlaybackBackend::QQMusic);
    assert_eq!(get_active_playback_backend(), PlaybackBackend::QQMusic);
    ui.execute_action(UiAction::SetQQQuality(QQQuality::Flac));
    assert_eq!(ui.settings.qq_quality, QQQuality::Flac);

    ui.execute_action(UiAction::SetPlaybackBackend(PlaybackBackend::AppleMusicWeb));
    assert_eq!(ui.settings.playback_backend, PlaybackBackend::AppleMusicWeb);
    assert_eq!(get_active_playback_backend(), PlaybackBackend::AppleMusicWeb);

    ui.execute_action(UiAction::SetPlaybackBackend(PlaybackBackend::Spotify));
    assert_eq!(ui.settings.playback_backend, PlaybackBackend::Spotify);
    assert_eq!(get_active_playback_backend(), PlaybackBackend::Spotify);

    ui.execute_action(UiAction::SetPlaybackBackend(PlaybackBackend::ExternalSmtc));
    assert_eq!(ui.settings.playback_backend, PlaybackBackend::ExternalSmtc);

    // Restore default AppleMusicNative so subsequent tests remain isolated
    ui.execute_action(UiAction::SetPlaybackBackend(PlaybackBackend::AppleMusicNative));
    assert_eq!(get_active_playback_backend(), PlaybackBackend::AppleMusicNative);

    // 4. NetEase & QQ Cookie normalization / parsing & smart Settings paste routing
    assert_eq!(
        netease_api::normalize_netease_cookie("foo=1; MUSIC_U=abcdef123456; __csrf=xyz999; bar=2"),
        "MUSIC_U=abcdef123456; __csrf=xyz999"
    );
    let (uin, keyst) =
        qq_api::parse_qq_cookie_fields("pgv_pvid=1; uin=o012345678; qm_keyst=Q_H_L_5XYZ999; foo=bar");
    assert_eq!(uin, "12345678");
    assert_eq!(keyst, "Q_H_L_5XYZ999");

    ui.route = PageRoute::Settings;
    ui.settings.playback_backend = PlaybackBackend::NetEase;
    assert!(ui.on_paste_text("MUSIC_U=test_token_value_1234567890"));
    assert!(ui.settings.netease_cookie.contains("MUSIC_U=test_token_value_1234567890"));
    ui.execute_action(UiAction::ClearNetEaseAuth);
    assert!(ui.settings.netease_cookie.is_empty());

    ui.settings.playback_backend = PlaybackBackend::QQMusic;
    assert!(ui.on_paste_text("uin=o088887777; qm_keyst=Q_H_L_DEMO123"));
    assert_eq!(ui.settings.qq_uin, "88887777");
    ui.execute_action(UiAction::ClearQQAuth);
    assert!(ui.settings.qq_cookie.is_empty());
    ui.settings.playback_backend = PlaybackBackend::AppleMusicNative;

    // 5. Native audio container magic detection & Hi-Res 24-bit/96kHz FLAC STREAMINFO parsing
    assert_eq!(detect_audio_magic_ext(b"fLaC\x00\x00\x00\x22"), Some("flac"));
    assert_eq!(detect_audio_magic_ext(b"\x00\x00\x00\x20ftypM4A "), Some("m4a"));
    assert_eq!(detect_audio_magic_ext(b"ID3\x03\x00\x00"), Some("mp3"));

    // Construct valid 42-byte FLAC header: sr=96000 (0x17700), ch=2 (ch-1=1), bps=24 (bps-1=23)
    let mut flac_hdr = [0u8; 42];
    flac_hdr[0..4].copy_from_slice(b"fLaC");
    flac_hdr[4] = 0x00; // STREAMINFO block type 0
    let sr: u32 = 96_000;
    let ch_m1: u32 = 1; // 2 channels
    let bps_m1: u32 = 23; // 24-bit
    flac_hdr[18] = ((sr >> 12) & 0xFF) as u8;
    flac_hdr[19] = ((sr >> 4) & 0xFF) as u8;
    flac_hdr[20] = (((sr & 0x0F) << 4) | ((ch_m1 & 0x07) << 1) | ((bps_m1 >> 4) & 0x01)) as u8;
    flac_hdr[21] = ((bps_m1 & 0x0F) << 4) as u8;
    assert_eq!(parse_flac_streaminfo(&flac_hdr), Some((96_000, 2, 24)));

    // 6. Live end-to-end verification of NetEase & QQ Music catalog, QR matrix, stream URL & lyrics
    let rt = tokio::runtime::Runtime::new().expect("tokio rt");
    rt.block_on(async {
        // NetEase Home + Search + QR code matrix + Direct Stream URL + Direct YRC/LRC Lyrics
        let ne_home = netease_api::fetch_home_and_browse(None)
            .await
            .expect("NetEase home fetch");
        assert!(
            !ne_home.shelves.is_empty() && !ne_home.songs.is_empty(),
            "NetEase home shelves & songs must populate"
        );
        let qr = netease_api::start_qr_login()
            .await
            .expect("NetEase QR login key");
        assert!(qr.qr_width >= 21 && qr.qr_modules.len() == qr.qr_width * qr.qr_width);

        let ne_stream = netease_api::resolve_song_stream("ne:1973665667", NetEaseQuality::ExHigh, None)
            .await
            .expect("NetEase free track stream url");
        assert!(ne_stream.url.starts_with("http"));

        let ne_lyr = netease_api::fetch_lyrics_by_id("ne:1973665667", None).await;
        assert!(
            ne_lyr.as_ref().is_some_and(|l| !l.lines.is_empty()),
            "NetEase direct song-id lyrics must resolve"
        );

        // QQ Music Home + Radio + Radio Tracks + Direct Stream URL + Direct LRC Lyrics
        let qq_home = qq_api::fetch_home_and_browse(None)
            .await
            .expect("QQ Music home fetch");
        assert!(
            !qq_home.shelves.is_empty() && !qq_home.songs.is_empty(),
            "QQ Music home shelves & songs must populate"
        );
        let (qq_rshelves, _) = qq_api::fetch_radio_shelves(None)
            .await
            .expect("QQ Music radio shelves");
        assert!(!qq_rshelves.is_empty(), "QQ Music radio shelves must populate");

        let qq_radio_tracks = qq_api::fetch_radio_tracks("199", None)
            .await
            .expect("QQ Music radio tracks");
        assert!(!qq_radio_tracks.is_empty(), "QQ Music radio tracks must populate");

        let qq_stream = qq_api::resolve_song_stream("qq:002lzYCa14usQ5", None, QQQuality::M4a, None)
            .await
            .expect("QQ Music free track vkey url");
        assert!(qq_stream.url.starts_with("http"));

        let qq_lyr = qq_api::fetch_lyrics_by_mid("qq:002lzYCa14usQ5", None).await;
        assert!(
            qq_lyr.as_ref().is_some_and(|l| !l.lines.is_empty()),
            "QQ Music direct songmid lyrics must resolve"
        );
    });
}

#[test]
fn test_i18n_languages_autonyms_templates_and_metadata_safety() {
    use am_light_lib::app_ui::{AppSettings, AppUi, UiAction};
    use am_light_lib::i18n::{
        active_resolved_language, map_win32_langid, set_active_language, translate_ui_text_for,
        AppLanguage, ResolvedLang,
    };

    // 1. Win32 LANGID mapping across all 5 locales + English fallback
    assert_eq!(map_win32_langid(0x0804), ResolvedLang::ZhCn); // zh-CN
    assert_eq!(map_win32_langid(0x1004), ResolvedLang::ZhCn); // zh-SG
    assert_eq!(map_win32_langid(0x0404), ResolvedLang::ZhTw); // zh-TW
    assert_eq!(map_win32_langid(0x0C04), ResolvedLang::ZhTw); // zh-HK
    assert_eq!(map_win32_langid(0x0409), ResolvedLang::En); // en-US
    assert_eq!(map_win32_langid(0x0411), ResolvedLang::Ja); // ja-JP
    assert_eq!(map_win32_langid(0x0412), ResolvedLang::Ko); // ko-KR
    assert_eq!(map_win32_langid(0x040C), ResolvedLang::En); // fr-FR -> En fallback

    // 2. Native autonyms never get translated away (users can always switch back)
    for &lang in &[ResolvedLang::ZhTw, ResolvedLang::En, ResolvedLang::Ja, ResolvedLang::Ko] {
        for &app_lang in &AppLanguage::ALL {
            let auto_lbl = app_lang.autonym();
            assert_eq!(
                translate_ui_text_for(auto_lbl, lang).as_ref(),
                auto_lbl,
                "autonym {auto_lbl} must stay invariant under {lang:?}"
            );
        }
    }

    // 3. Exact UI dictionary & parameterized templates across all 4 non-ZhCn locales
    assert_eq!(translate_ui_text_for("设置", ResolvedLang::En), "Settings");
    assert_eq!(translate_ui_text_for("设置", ResolvedLang::ZhTw), "設定");
    assert_eq!(translate_ui_text_for("设置", ResolvedLang::Ja), "設定");
    assert_eq!(translate_ui_text_for("设置", ResolvedLang::Ko), "설정");
    assert_eq!(
        translate_ui_text_for("待播清单 (12)", ResolvedLang::En),
        "Up Next (12)"
    );
    assert_eq!(
        translate_ui_text_for("前往艺人 · 周杰伦", ResolvedLang::En),
        "Go to Artist · 周杰伦"
    );
    assert_eq!(
        translate_ui_text_for("前往艺人 · 周杰伦", ResolvedLang::Ja),
        "アーティストへ · 周杰伦"
    );
    assert_eq!(
        translate_ui_text_for("当前屏幕 144 Hz · 目标刷新率：自适应 72Hz", ResolvedLang::En),
        "Display 144 Hz · Target: Adaptive 72Hz"
    );
    assert_eq!(
        translate_ui_text_for("源歌单：「深夜电台」 · 共 25 首歌曲", ResolvedLang::En),
        "Source: \"深夜电台\" · 25 tracks"
    );
    assert_eq!(
        translate_ui_text_for("界面语言已切换为：English", ResolvedLang::En),
        "Language switched to: English"
    );

    // 4. User media metadata safety: Chinese song titles, artist names, album titles stay untouched!
    for sample in ["晴天", "周杰伦", "七里香", "夜曲", "突然好想你", "Bohemian Rhapsody"] {
        for &lang in &[
            ResolvedLang::ZhCn,
            ResolvedLang::ZhTw,
            ResolvedLang::En,
            ResolvedLang::Ja,
            ResolvedLang::Ko,
        ] {
            assert_eq!(
                translate_ui_text_for(sample, lang).as_ref(),
                sample,
                "media metadata '{sample}' must NEVER be altered under {lang:?}"
            );
        }
    }

    // 5. Settings serialization & UiAction::SetAppLanguage immediate live switch
    let parsed: AppSettings = serde_json::from_str(r#"{"language":"Ja"}"#).expect("serde lang");
    assert_eq!(parsed.language, AppLanguage::Ja);

    let mut ui = AppUi::new(0);
    ui.execute_action(UiAction::SetAppLanguage(AppLanguage::En));
    assert_eq!(ui.settings.language, AppLanguage::En);
    assert_eq!(active_resolved_language(), ResolvedLang::En);
    assert_eq!(am_light_lib::i18n::am_api_locale(), "en-US");

    ui.execute_action(UiAction::SetAppLanguage(AppLanguage::Ko));
    assert_eq!(active_resolved_language(), ResolvedLang::Ko);
    assert_eq!(am_light_lib::i18n::am_api_locale(), "ko-KR");

    // Reset global atomic back to Auto cleanly
    set_active_language(AppLanguage::Auto);
}

#[test]
fn test_netease_listen_together_eapi_crypto_invite_parser_and_sync_engine() {
    use am_light_lib::app_ui::{AppUi, UiAction};
    use am_light_lib::listen_together::{
        aes128_ecb_encrypt_pkcs7, build_share_url, eapi_encrypt_params,
        evaluate_remote_sync_action, md5_hex, parse_invite_input, parse_status_json,
        ListenTogetherStatus, RemoteSyncAction,
    };
    use serde_json::json;

    // 1. RFC 1321 MD5 test vectors
    assert_eq!(md5_hex(b""), "d41d8cd98f00b204e9800998ecf8427e");
    assert_eq!(md5_hex(b"abc"), "900150983cd24fb0d6963f7d28e17f72");
    assert_eq!(
        md5_hex(b"message digest"),
        "f96b697d7cb7938d525a2f31aaf161d0"
    );

    // 2. NIST FIPS-197 AES-128 block test vector (first 16 bytes of PKCS#7 encrypted 16-byte block)
    let nist_key: [u8; 16] = [
        0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d,
        0x0e, 0x0f,
    ];
    let nist_pt: [u8; 16] = [
        0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd,
        0xee, 0xff,
    ];
    let nist_ct_expected: [u8; 16] = [
        0x69, 0xc4, 0xe0, 0xd8, 0x6a, 0x7b, 0x04, 0x30, 0xd8, 0xcd, 0xb7, 0x80, 0x70, 0xb4,
        0xc5, 0x5a,
    ];
    let ct = aes128_ecb_encrypt_pkcs7(&nist_key, &nist_pt);
    assert_eq!(ct.len(), 32); // 16-byte input + full 16-byte PKCS#7 padding block
    assert_eq!(&ct[..16], &nist_ct_expected);

    // NetEase EAPI params encryption produces uppercase hex multiple of 32 chars
    let eapi_hex = eapi_encrypt_params("/api/listen/together/room/create", r#"{"refer":"songplay_more"}"#);
    assert!(!eapi_hex.is_empty() && eapi_hex.len() % 32 == 0);
    assert!(eapi_hex.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_lowercase()));

    // 3. Smart invite link & room ID parser across ALL formats
    let share = build_share_url("MzA0NjY5_room", 32953014, Some("ne:186016"));
    assert_eq!(
        share,
        "https://st.music.163.com/listen-together/share/?songId=186016&roomId=MzA0NjY5_room&inviterId=32953014"
    );
    let p1 = parse_invite_input(&format!("快来和我一起听歌吧 {share} (来自网易云)")).expect("parse share");
    assert_eq!(p1.room_id, "MzA0NjY5_room");
    assert_eq!(p1.inviter_id, Some(32953014));
    assert_eq!(p1.song_id.as_deref(), Some("186016"));

    let double_enc = "orpheus%253A%252F%252Flisten%253FroomId%253DROOM9988%2526inviterId%253D778899";
    let p2 = parse_invite_input(double_enc).expect("parse double encoded nativeUrl");
    assert_eq!(p2.room_id, "ROOM9988");
    assert_eq!(p2.inviter_id, Some(778899));

    let p3 = parse_invite_input("MYROOM123:556677").expect("parse pair");
    assert_eq!(p3.room_id, "MYROOM123");
    assert_eq!(p3.inviter_id, Some(556677));

    // 4. Status JSON parser (active room + code 488 closed room)
    let status_json = json!({
        "code": 200,
        "data": {
            "inRoom": true,
            "roomInfo": {
                "roomId": "R_777",
                "creatorId": 1001,
                "roomUsers": [
                    {"userId": 1001, "nickname": "Alice", "avatarUrl": "http://p1.music.126.net/a.jpg"},
                    {"userId": 2002, "nickname": "Bob", "avatarUrl": "https://p2.music.126.net/b.jpg"}
                ]
            },
            "playCommand": {
                "targetSongId": "186016",
                "playStatus": "PLAY",
                "progress": 42500,
                "clientSeq": 9
            }
        }
    });
    let st = parse_status_json(&status_json);
    assert!(st.in_room && !st.room_closed && st.room_id == "R_777");
    assert_eq!(st.users.len(), 2);
    assert!(st.users[0].is_host && !st.users[1].is_host);
    assert!(st.users[0].avatar_url.as_deref().unwrap().starts_with("https://"));
    assert_eq!(st.remote_song_id.as_deref(), Some("186016"));
    assert_eq!(st.remote_progress_ms, 42500);

    let closed_st = parse_status_json(&json!({"code": 488, "message": "room closed"}));
    assert!(closed_st.room_closed && !closed_st.in_room);

    // 5. Anti-loop sync decision engine (including fresh partner seq & manual force resync!)
    assert_eq!(
        evaluate_remote_sync_action(Some("ne:111111"), true, 10_000, &st, 1.0, 9, 1001),
        RemoteSyncAction::Noop,
        "must suppress self-echo within 1.8s of local user command when seq unchanged"
    );
    assert_eq!(
        evaluate_remote_sync_action(Some("ne:111111"), true, 10_000, &st, 5.0, 9, 1001),
        RemoteSyncAction::SwitchTrack {
            song_id: "186016".to_string(),
            play: true,
            progress_ms: 42500
        }
    );
    assert_eq!(
        evaluate_remote_sync_action(Some("ne:186016"), true, 41_500, &st, 5.0, 9, 1001),
        RemoteSyncAction::Noop,
        "1s drift must NOT cause audio stutter seek in steady state"
    );
    assert_eq!(
        evaluate_remote_sync_action(Some("ne:186016"), true, 35_000, &st, 5.0, 9, 1001),
        RemoteSyncAction::SeekTo { progress_ms: 42500 },
        ">2.2s drift must resync playhead"
    );
    assert_eq!(
        evaluate_remote_sync_action(Some("ne:186016"), false, 42_500, &st, 5.0, 9, 1001),
        RemoteSyncAction::SetPlayPause {
            play: true,
            progress_ms: 42500
        }
    );
    assert_eq!(
        evaluate_remote_sync_action(Some("ne:186016"), true, 42_500, &closed_st, 5.0, 9, 1001),
        RemoteSyncAction::RoomClosed
    );
    let empty_st = ListenTogetherStatus {
        code: 200,
        in_room: false,
        ..Default::default()
    };
    assert_eq!(
        evaluate_remote_sync_action(Some("ne:186016"), true, 0, &empty_st, 5.0, 9, 1001),
        RemoteSyncAction::RoomClosed
    );

    // 6. UI modal open/close wiring
    let mut ui = AppUi::new(0);
    ui.execute_action(UiAction::OpenListenTogetherModal);
    assert!(ui.listen_together.modal_open);
    ui.execute_action(UiAction::CloseListenTogetherModal);
    assert!(!ui.listen_together.modal_open);
}

#[test]
fn test_listen_together_v2_shortlink_vip_sync_and_queue_scroll() {
    use am_light_lib::app_ui::{AppUi, UiAction};
    use am_light_lib::backends::PlaybackBackend;
    use am_light_lib::listen_together::{
        evaluate_remote_sync_action, extract_first_http_url, parse_invite_input,
        parse_sync_playlist_json, ListenTogetherUser, RemoteSyncAction,
    };
    use am_light_lib::netease_api::parse_vip_info_json;
    use am_light_lib::theme::RectF;
    use serde_json::json;

    // 1. Mobile oral copy with 163cn.tv short link
    let oral_copy = "我的耳机分你一半，和我一起听歌吧～快点开看看 https://163cn.tv/blBIyEiR (@网易云音乐)";
    assert!(
        parse_invite_input(oral_copy).is_none(),
        "unresolved 163cn.tv short link must NOT be misparsed as raw roomId"
    );
    assert_eq!(
        extract_first_http_url(oral_copy).as_deref(),
        Some("https://163cn.tv/blBIyEiR")
    );

    // 2. Authoritative `sync/playlist/get` parser + wall-clock play progress compensation
    let now_ms = 1_750_000_005_000u64;
    let sync_json = json!({
        "code": 200,
        "data": {
            "serverTime": now_ms,
            "playCommand": {
                "targetSongId": "2730282462",
                "formerSongId": "186016",
                "playStatus": "PLAY",
                "commandType": "GOTO",
                "progress": 20_000,
                "clientSeq": 18,
                "userId": 2002,
                "timestamp": now_ms - 3_000
            },
            "playlist": {
                "version": [{"userId": 2002, "version": 7}],
                "displayList": {
                    "result": ["2730282462", "186016", "1901371647"]
                }
            }
        }
    });
    let st = parse_sync_playlist_json("ROOM_SYNC_1", &sync_json, now_ms);
    assert!(st.in_room && !st.room_closed);
    assert_eq!(st.remote_song_id.as_deref(), Some("2730282462"));
    assert_eq!(st.remote_progress_ms, 23_000, "must compensate 3000ms elapsed while PLAY");
    assert_eq!(st.remote_client_seq, 18);
    assert_eq!(st.remote_list_version, 7);
    assert_eq!(st.remote_cmd_user_id, 2002);
    assert_eq!(st.remote_playlist_ids, vec![2730282462, 186016, 1901371647]);

    // 3. Fresh partner command (seq 18 > last_applied 17, uid 2002 != my_uid 1001) bypasses local cooldown!
    assert_eq!(
        evaluate_remote_sync_action(Some("ne:186016"), true, 5_000, &st, 0.3, 17, 1001),
        RemoteSyncAction::SwitchTrack {
            song_id: "2730282462".to_string(),
            play: true,
            progress_ms: 23_000
        }
    );
    // Same song, fresh partner seek by 1.2s reacts immediately!
    assert_eq!(
        evaluate_remote_sync_action(Some("ne:2730282462"), true, 21_500, &st, 0.4, 17, 1001),
        RemoteSyncAction::SeekTo { progress_ms: 23_000 }
    );
    // Manual `force_resync` aligns even a 700ms offset!
    let mut forced = st.clone();
    forced.force_resync = true;
    assert_eq!(
        evaluate_remote_sync_action(Some("ne:2730282462"), true, 22_200, &forced, 0.2, 18, 1001),
        RemoteSyncAction::SeekTo { progress_ms: 23_000 }
    );

    // 4. NetEase VIP tier & level parser
    let (svip_ok, svip_lv, svip_lbl) = parse_vip_info_json(
        &json!({"data": {"redVipLevel": 7, "redplus": {"rights": true}, "associator": {"rights": true}}}),
        11,
    );
    assert!(svip_ok && svip_lv == 7 && svip_lbl == "黑胶 SVIP Lv.7");

    let (vip_ok, vip_lv, vip_lbl) = parse_vip_info_json(
        &json!({"data": {"redVipLevel": 5, "associator": {"rights": true}}}),
        11,
    );
    assert!(vip_ok && vip_lv == 5 && vip_lbl == "黑胶 VIP Lv.5");

    let (free_ok, free_lv, free_lbl) = parse_vip_info_json(&json!({"data": {}}), 0);
    assert!(!free_ok && free_lv == 0 && free_lbl == "普通用户");

    // 5. Queue popover smooth critically-damped scroll bounds via `on_wheel`
    let mut ui = AppUi::new(0);
    ui.show_queue_popover = true;
    ui.queue_popover_rect = RectF::new(400.0, 200.0, 336.0, 368.0);
    ui.queue_max_scroll_y = 600.0;
    ui.queue_scroll_y = 0.0;
    ui.queue_scroll_target_y = 0.0;
    ui.mouse_pos = (520.0, 320.0);
    ui.on_wheel(-1.0); // scroll down (sets smooth target without hard jump)
    assert!(ui.queue_scroll_target_y > 40.0 && ui.queue_scroll_target_y <= 600.0);
    assert!(ui.has_active_queue_popover_scroll());
    for _ in 0..90 {
        ui.step_popover_and_modal_scrolls(1.0 / 60.0);
    }
    assert!(ui.queue_scroll_y > 40.0 && ui.queue_scroll_y <= 600.0);
    assert!(!ui.has_active_queue_popover_scroll());
    ui.on_wheel(10.0); // scroll back to top
    assert_eq!(ui.queue_scroll_target_y, 0.0);
    for _ in 0..90 {
        ui.step_popover_and_modal_scrolls(1.0 / 60.0);
    }
    assert_eq!(ui.queue_scroll_y, 0.0);

    // 6. Listen Together modal smooth scroll + tab switch + NetEase backend wiring
    ui.switch_playback_backend(PlaybackBackend::NetEase);
    ui.execute_action(UiAction::OpenListenTogetherModal);
    ui.listen_together.modal_rect = RectF::new(200.0, 100.0, 584.0, 528.0);
    ui.listen_together.modal_max_scroll_y = 320.0;
    ui.mouse_pos = (400.0, 300.0);
    ui.on_wheel(-1.0);
    assert!(ui.listen_together.modal_scroll_target_y > 40.0);
    assert!(ui.has_active_listen_together_scroll());
    for _ in 0..90 {
        ui.step_popover_and_modal_scrolls(1.0 / 60.0);
    }
    assert!(ui.listen_together.modal_scroll_y > 40.0);
    ui.execute_action(UiAction::LtSetModalTab(1));
    assert_eq!(ui.listen_together.modal_tab, 1);
    assert_eq!(ui.listen_together.modal_scroll_y, 0.0);
    assert_eq!(ui.listen_together.modal_scroll_target_y, 0.0);

    // Verify VIP user parsing struct fields work cleanly
    let non_vip_partner = ListenTogetherUser {
        user_id: 2002,
        nickname: "好友B".to_string(),
        avatar_url: None,
        is_host: false,
        vip_type: 0,
        is_vip: false,
    };
    assert!(!non_vip_partner.is_vip);
}

#[test]
fn test_netease_cookie_normalization_and_disk_persistence_roundtrip() {
    use am_light_lib::app_ui::{AppSettings, AppUi, PageRoute, UiAction};
    use am_light_lib::backends::PlaybackBackend;
    use am_light_lib::netease_api::{has_music_u_cookie, normalize_netease_cookie};

    // 1. DevTools `Cookie:` header prefix MUST NOT drop `MUSIC_U`!
    let from_hdr =
        normalize_netease_cookie("Cookie: MUSIC_U=deadbeef1234567890; __csrf=csrf_ok_99; NMTID=abc");
    assert_eq!(from_hdr, "MUSIC_U=deadbeef1234567890; __csrf=csrf_ok_99");
    assert!(has_music_u_cookie(&from_hdr));

    // 2. Multi-line `Set-Cookie` with expired empty `MUSIC_U=` before real `MUSIC_U` keeps the real token
    let from_set_cookie =
        "Set-Cookie: MUSIC_U=; Max-Age=0; Path=/\r\nSet-Cookie: MUSIC_U=real_music_u_token_888; Path=/\r\nSet-Cookie: __csrf=csrf_real_777; Path=/";
    assert_eq!(
        normalize_netease_cookie(from_set_cookie),
        "MUSIC_U=real_music_u_token_888; __csrf=csrf_real_777"
    );

    // 3. DevTools Application -> Cookies tab-separated row copy
    let from_tab = "MUSIC_U\tabcdef0123456789abcdef0123456789abcdef0123456789\t.music.163.com\t/";
    assert_eq!(
        normalize_netease_cookie(from_tab),
        "MUSIC_U=abcdef0123456789abcdef0123456789abcdef0123456789"
    );

    // 4. Bare >=40-char MUSIC_U token
    let bare = "0123456789abcdef0123456789abcdef0123456789abcdef";
    assert_eq!(normalize_netease_cookie(bare), format!("MUSIC_U={bare}"));

    // 5. Non-cookie arbitrary text MUST return empty and MUST NEVER overwrite a saved cookie!
    assert_eq!(normalize_netease_cookie("hello world"), "");
    assert_eq!(
        normalize_netease_cookie("https://163cn.tv/blBIyEiR"),
        ""
    );
    let mut ui = AppUi::new(0);
    ui.route = PageRoute::Settings;
    ui.settings.playback_backend = PlaybackBackend::NetEase;
    assert!(ui.apply_pasted_netease_cookie("Cookie: MUSIC_U=valid_cookie_9876543210; __csrf=aa11"));
    assert_eq!(
        ui.settings.netease_cookie,
        "MUSIC_U=valid_cookie_9876543210; __csrf=aa11"
    );
    assert!(ui.netease_account.logged_in);
    assert!(!ui.apply_pasted_netease_cookie("random clipboard text without cookie"));
    assert_eq!(
        ui.settings.netease_cookie,
        "MUSIC_U=valid_cookie_9876543210; __csrf=aa11",
        "invalid paste must never clobber an already saved NetEase cookie"
    );

    // 6. Real disk round-trip via isolated temp directory (simulating full client restart!)
    let tmp_dir = std::env::temp_dir().join(format!(
        "am_light_cookie_persist_test_{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&tmp_dir);
    std::fs::create_dir_all(&tmp_dir).expect("create temp dir");
    let primary_path = tmp_dir.join("roaming_settings_v2.json");
    let backup_path = tmp_dir.join("local_settings_v2.json");
    let paths = vec![primary_path.clone(), backup_path.clone()];

    let mut saved = AppSettings::default();
    saved.playback_backend = PlaybackBackend::NetEase;
    saved.netease_cookie = "MUSIC_U=persisted_token_xyz123456789; __csrf=c999".to_string();
    saved.netease_uid = 32953014;
    saved.netease_nickname = "云村测试".to_string();
    saved.netease_vip_label = "黑胶 VIP Lv.6".to_string();
    saved.netease_vip_level = 6;
    saved.netease_is_vip = true;
    saved.save_to_paths(&paths);

    let reloaded = AppSettings::load_from_paths(&paths).expect("reload settings from disk");
    assert_eq!(reloaded.playback_backend, PlaybackBackend::NetEase);
    assert_eq!(reloaded.netease_cookie, saved.netease_cookie);
    assert_eq!(reloaded.netease_uid, 32953014);
    assert_eq!(reloaded.netease_nickname, "云村测试");
    assert_eq!(reloaded.netease_vip_label, "黑胶 VIP Lv.6");
    assert_eq!(reloaded.netease_vip_level, 6);
    assert!(reloaded.netease_is_vip);

    // 7. Backup recovery: if primary file loses `netease_cookie`, backup mirror restores it!
    let mut damaged = AppSettings::default();
    damaged.playback_backend = PlaybackBackend::NetEase;
    damaged.save_to_paths(&[primary_path.clone()]);
    let recovered = AppSettings::load_from_paths(&paths).expect("recover from backup mirror");
    assert_eq!(recovered.netease_cookie, saved.netease_cookie);
    assert_eq!(recovered.netease_uid, 32953014);
    assert_eq!(recovered.netease_vip_label, "黑胶 VIP Lv.6");

    // 8. ClearNetEaseAuth inside unit-test AppUi(0) clears in-memory without touching real user files
    ui.execute_action(UiAction::ClearNetEaseAuth);
    assert!(ui.settings.netease_cookie.is_empty());

    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[test]
fn test_v0212_am_playlist_pagination_and_fast_search_overhaul() {
    use am_light_lib::am_agent::AgentTrackInput;
    use am_light_lib::am_api::{
        build_next_amp_path, build_offset_amp_path, parse_next_offset,
    };
    use am_light_lib::app_ui::{
        AppUi, MediaCardItem, PageRoute, PlaylistDiskCache, SearchCatalogPayload, UiAction,
        PLAYLIST_CACHE_SCHEMA_VERSION,
    };
    use am_light_lib::backends::PlaybackBackend;

    // 1. Apple Music pagination URL helpers preserve query params (`include`, `extend`, `limit`, `l`)
    let init_tracks =
        "v1/me/library/playlists/p.12345/tracks?include=catalog&extend=audioTraits&limit=100&l=zh-Hans-CN";
    let next_tracks =
        build_next_amp_path(init_tracks, "/v1/me/library/playlists/p.12345/tracks?offset=100");
    assert!(next_tracks.starts_with("v1/me/library/playlists/p.12345/tracks?"));
    assert!(next_tracks.contains("offset=100"));
    assert!(next_tracks.contains("include=catalog"));
    assert!(next_tracks.contains("extend=audioTraits"));
    assert!(next_tracks.contains("limit=100"));
    assert!(next_tracks.contains("l=zh-Hans-CN"));
    assert_eq!(parse_next_offset(&next_tracks), Some(100));
    assert_eq!(
        parse_next_offset("/v1/me/library/playlists?cursor=abc123"),
        None
    );

    let off_path = build_offset_amp_path(init_tracks, 300);
    assert!(off_path.contains("offset=300"));
    assert!(off_path.contains("include=catalog"));
    assert!(off_path.contains("limit=100"));
    assert_eq!(off_path.matches("offset=").count(), 1);

    // 2. PlaylistDiskCache schema version & complete >24/>40 playlist retention
    let legacy: PlaylistDiskCache =
        serde_json::from_str(r#"{"sidebar_playlists":[],"details":{},"last_sync_unix_sec":1}"#)
            .expect("legacy playlist cache deserialize");
    assert_eq!(legacy.schema_version, 0);

    let mut many_pls: Vec<MediaCardItem> = Vec::new();
    for i in 0..85 {
        many_pls.push(MediaCardItem {
            id: format!("p.pl_{i}"),
            kind: "library-playlists".to_string(),
            title: if i == 60 {
                "周杰伦经典全集".to_string()
            } else {
                format!("我的苹果歌单 #{i}")
            },
            subtitle: "资料库播放列表".to_string(),
            description: String::new(),
            artwork_url: None,
            badge: None,
            track_input: None,
        });
    }
    let mut cache = PlaylistDiskCache::default();
    cache.upsert_sidebar_for(PlaybackBackend::AppleMusicNative, &many_pls, 1_700_000_000);
    assert_eq!(cache.schema_version, PLAYLIST_CACHE_SCHEMA_VERSION);
    assert_eq!(cache.sidebar_for(PlaybackBackend::AppleMusicNative).len(), 85);

    // 3. Search zero-redraw typing, instant local matches, 0ms LRU cache hit, and stale seq guard
    let mut ui = AppUi::new(0);
    ui.sidebar_playlists = many_pls;
    ui.lib_songs.push(AgentTrackInput {
        id: "1001".to_string(),
        catalog_id: Some("1001".to_string()),
        kind: Some("songs".to_string()),
        name: "晴天".to_string(),
        artist_name: "周杰伦".to_string(),
        album_name: "叶惠美".to_string(),
        duration_sec: 269.0,
        artwork_url: None,
        audio_traits: vec!["lossless".to_string()],
    });

    ui.search_focused = true;
    for ch in "周杰伦".chars() {
        assert!(ui.on_char_input(ch));
    }
    assert_eq!(ui.search_query, "周杰伦");
    assert!(ui.last_search_typed.is_some());
    // Typing debounce must NEVER trigger continuous full-window redraws!
    assert!(
        !ui.needs_continuous_animation(),
        "typing in search box must NOT cause continuous idle redraw storms"
    );
    // Instant 0ms local library matches find playlist #60 (>24 cap!) and local song!
    assert!(
        ui.search_local_cards.iter().any(|c| c.id == "p.pl_60"),
        "instant local search must find playlist beyond old 24/40 cap"
    );
    assert!(
        ui.search_local_songs.iter().any(|s| s.name == "晴天"),
        "instant local search must match library tracks"
    );

    // Populate search LRU cache and verify 0ms hit when typing/editing back to cached query
    let cache_key = format!(
        "{:?}:{}:{}",
        ui.settings.playback_backend,
        ui.settings.storefront.to_ascii_lowercase(),
        "周杰伦"
    );
    ui.put_search_cache(
        cache_key,
        SearchCatalogPayload {
            artists: vec![MediaCardItem {
                id: "300117743".to_string(),
                kind: "artists".to_string(),
                title: "周杰伦".to_string(),
                subtitle: "艺人".to_string(),
                description: String::new(),
                artwork_url: None,
                badge: None,
                track_input: None,
            }],
            albums: Vec::new(),
            playlists: Vec::new(),
            songs: vec![ui.lib_songs[0].clone()],
            ..SearchCatalogPayload::default()
        },
    );
    // Add a char then backspace back to "周杰伦" -> instant 0ms cache hit!
    assert!(ui.on_char_input('a'));
    assert!(ui.on_char_input('\u{08}'));
    assert_eq!(ui.search_query, "周杰伦");
    assert!(!ui.search_loading);
    assert!(ui.last_search_typed.is_none());
    assert_eq!(ui.search_artists.len(), 1);
    assert_eq!(ui.search_songs.len(), 1);

    // ClearSearch resets all search caches/state cleanly
    ui.execute_action(UiAction::ClearSearch);
    assert!(ui.search_query.is_empty());
    assert!(ui.search_char_xs_query.is_empty());
    assert!(ui.search_artists.is_empty());
    assert!(ui.search_songs.is_empty());
    assert!(ui.search_local_cards.is_empty());
    assert!(!ui.search_loading);
    assert!(ui.route != PageRoute::Settings);
}

#[test]
fn test_v0212_windows_smtc_publisher_timeline_commands_and_self_loop_guard() {
    use am_light_lib::app_ui::{AppSettings, AppUi, UiAction};
    use am_light_lib::backends::PlaybackBackend;
    use am_light_lib::smtc::{
        self, compute_timeline_should_update, is_self_aumid, SmtcPublishPayload,
        SmtcPublishedCommand, SmtcState,
    };
    use windows::core::w;
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, WINDOW_EX_STYLE, WS_OVERLAPPEDWINDOW,
    };

    // 1. Legacy AppSettings JSON backward compatibility: `smtc_publish_enabled` defaults to `true`
    let legacy: AppSettings = serde_json::from_str(r#"{"storefront":"cn"}"#)
        .expect("legacy settings deserialize");
    assert!(legacy.smtc_publish_enabled);

    // 2. Self-AUMID defense-in-depth guard prevents SMTC consumer from binding to AM-Light itself
    assert!(is_self_aumid("am-light.exe"));
    assert!(is_self_aumid("c:\\apps\\amlight\\am-light.exe"));
    assert!(!is_self_aumid("appleinc.applemusicwin_nzyj5cx40ttqa!app"));

    // 3. Deterministic timeline sync policy (essential for Lyricify Fusion accuracy without spam)
    assert!(compute_timeline_should_update(
        false, true, false, true, 0.0, 210.0, 0.0, 210.0, 0.1
    )); // track changed
    assert!(compute_timeline_should_update(
        false, false, true, false, 45.0, 210.0, 45.0, 210.0, 0.1
    )); // status changed
    assert!(compute_timeline_should_update(
        true, false, false, true, 45.0, 210.0, 44.9, 210.0, 0.1
    )); // forced seek
    assert!(compute_timeline_should_update(
        false, false, false, true, 46.8, 210.0, 45.0, 210.0, 1.0
    )); // drift >0.35s
    assert!(compute_timeline_should_update(
        false, false, false, true, 50.1, 210.0, 45.0, 210.0, 5.1
    )); // gentle 5s heartbeat
    assert!(!compute_timeline_should_update(
        false, false, false, true, 46.05, 210.0, 45.0, 210.0, 1.0
    )); // smooth <0.35s playback -> no IPC spam!
    assert!(!compute_timeline_should_update(
        false, false, false, false, 45.05, 210.0, 45.0, 210.0, 10.0
    )); // paused without seek -> no spam!
    assert!(compute_timeline_should_update(
        false, false, false, false, 52.0, 210.0, 45.0, 210.0, 0.5
    )); // paused user seek -> immediate sync!

    // 4. Backend self-loop guard & Settings toggle in AppUi
    let mut ui = AppUi::new(0);
    ui.settings.smtc_publish_enabled = true;
    ui.settings.playback_backend = PlaybackBackend::AppleMusicNative;
    ui.smtc = SmtcState {
        active: true,
        title: "晴天".to_string(),
        artist: "周杰伦".to_string(),
        album: "叶惠美".to_string(),
        status: "Playing".to_string(),
        position_sec: 32.5,
        duration_sec: 269.0,
        backend_mode: "agent".to_string(),
        ..SmtcState::default()
    };
    assert!(ui.should_publish_smtc());

    // Passive external Apple Music SMTC mirror must NOT duplicate-publish
    ui.smtc.backend_mode = "smtc".to_string();
    assert!(!ui.should_publish_smtc());

    // NetEase / QQ Music / Web AM built-in backends DO publish
    ui.settings.playback_backend = PlaybackBackend::NetEase;
    ui.smtc.backend_mode = "netease".to_string();
    assert!(ui.should_publish_smtc());
    ui.settings.playback_backend = PlaybackBackend::QQMusic;
    ui.smtc.backend_mode = "qqmusic".to_string();
    assert!(ui.should_publish_smtc());
    ui.settings.playback_backend = PlaybackBackend::AppleMusicWeb;
    ui.smtc.backend_mode = "web-am".to_string();
    assert!(ui.should_publish_smtc());

    // ExternalSmtc backend MUST disable publishing to prevent self-loop
    ui.settings.playback_backend = PlaybackBackend::ExternalSmtc;
    ui.smtc.backend_mode = "agent".to_string();
    assert!(!ui.should_publish_smtc());

    // ToggleSmtcPublish flips setting cleanly
    ui.settings.playback_backend = PlaybackBackend::AppleMusicNative;
    assert!(ui.should_publish_smtc());
    ui.execute_action(UiAction::ToggleSmtcPublish);
    assert!(!ui.settings.smtc_publish_enabled);
    assert!(!ui.should_publish_smtc());
    ui.execute_action(UiAction::ToggleSmtcPublish);
    assert!(ui.settings.smtc_publish_enabled);
    assert!(ui.should_publish_smtc());

    // 5. Media button / seek command queue round-trip
    let _ = smtc::drain_published_commands();
    smtc::enqueue_published_command(SmtcPublishedCommand::Pause);
    smtc::enqueue_published_command(SmtcPublishedCommand::Next);
    smtc::enqueue_published_command(SmtcPublishedCommand::SeekSec(42.5));
    let cmds = smtc::drain_published_commands();
    assert_eq!(
        cmds,
        vec![
            SmtcPublishedCommand::Pause,
            SmtcPublishedCommand::Next,
            SmtcPublishedCommand::SeekSec(42.5),
        ]
    );
    assert!(smtc::drain_published_commands().is_empty());

    // 6. Live WinRT `ISystemMediaTransportControlsInterop::GetForWindow` + Thumbnail Stream test
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("STATIC"),
            w!("AM-Light-SMTC-Test"),
            WS_OVERLAPPEDWINDOW,
            0,
            0,
            100,
            100,
            None,
            None,
            Some(hinst.into()),
            None,
        )
        .expect("create hidden test window");

        let inited = smtc::init_publisher(hwnd.0 as usize);
        assert!(inited, "ISystemMediaTransportControlsInterop::GetForWindow must succeed");
        assert!(!smtc::is_publisher_enabled(), "publisher starts disabled when idle");

        let payload = SmtcPublishPayload {
            title: "稻香".to_string(),
            artist: "周杰伦".to_string(),
            album: "魔杰座".to_string(),
            status: "Playing".to_string(),
            position_sec: 12.345,
            duration_sec: 223.0,
            track_key: "稻香\x1f周杰伦\x1f魔杰座".to_string(),
        };
        let need_thumb = smtc::sync_publisher_state(&payload, true);
        assert!(need_thumb);
        assert!(smtc::is_publisher_enabled());

        // Minimal valid 1x1 PNG bytes for InMemoryRandomAccessStream thumbnail upload
        const TINY_PNG: &[u8] = &[
            0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49,
            0x48, 0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02,
            0x00, 0x00, 0x00, 0x90, 0x77, 0x53, 0xDE, 0x00, 0x00, 0x00, 0x0C, 0x49, 0x44,
            0x41, 0x54, 0x08, 0xD7, 0x63, 0xF8, 0xCF, 0xC0, 0x00, 0x00, 0x03, 0x01, 0x01,
            0x00, 0x18, 0xDD, 0x8D, 0xB0, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44,
            0xAE, 0x42, 0x60, 0x82,
        ];
        let thumb_ok = smtc::set_publisher_thumbnail_bytes(&payload.track_key, TINY_PNG);
        assert!(thumb_ok, "WinRT InMemoryRandomAccessStream thumbnail upload must succeed");
        // Second sync for the same track does not re-request thumbnail
        let need_thumb_again = smtc::sync_publisher_state(&payload, false);
        assert!(!need_thumb_again);

        // Disable & clean shutdown
        smtc::disable_publisher();
        assert!(!smtc::is_publisher_enabled());
        smtc::shutdown_publisher();
        let _ = DestroyWindow(hwnd);
    }

    // 7. Rolling runtime & crash logger path validation
    let log_p = am_light_lib::logger::log_file_path().expect("log file path");
    let crash_p = am_light_lib::logger::crash_log_path().expect("crash log path");
    assert!(log_p.to_string_lossy().ends_with("amlight.log"));
    assert!(crash_p.to_string_lossy().ends_with("crash_latest.log"));
}

#[test]
fn test_bug1_apple_music_playlist_pagination_beyond_100_and_write_chunking() {
    use am_light_lib::am_api::{
        build_next_amp_path, build_offset_amp_path, build_offset_from_next_amp_path,
        chunk_library_playlist_song_ids, paginate_am_pages_with_fetcher, parse_amp_limit,
        parse_next_offset, DEFAULT_LIBRARY_WRITE_BATCH, DEFAULT_PLAYLIST_MAX_PAGES,
    };
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    assert_eq!(DEFAULT_PLAYLIST_MAX_PAGES, 100);
    assert_eq!(DEFAULT_LIBRARY_WRITE_BATCH, 50);

    let init_lib =
        "v1/me/library/playlists/p.99/tracks?include=catalog&extend=audioTraits&limit=100&l=zh-Hans-CN";
    assert_eq!(parse_amp_limit(init_lib), Some(100));
    assert_eq!(parse_next_offset("/v1/me/library/playlists/p.99/tracks?offset=200"), Some(200));

    // Guard against Apple's library quirk where `"next"` drops `/tracks` and query params
    let repaired_next = build_next_amp_path(init_lib, "/v1/me/library/playlists/p.99?offset=100");
    assert!(
        repaired_next.starts_with("v1/me/library/playlists/p.99/tracks?"),
        "repaired next must restore /tracks suffix: {repaired_next}"
    );
    assert!(repaired_next.contains("offset=100"));
    assert!(repaired_next.contains("include=catalog"));
    assert!(repaired_next.contains("extend=audioTraits"));
    assert!(repaired_next.contains("limit=100"));
    assert!(repaired_next.contains("l=zh-Hans-CN"));

    // Ensure `/tracks` without explicit limit still enforces `limit=100` on page 2+
    let enforce_limit = build_next_amp_path(
        "v1/catalog/cn/playlists/pl.abc/tracks?l=zh-Hans-CN",
        "/v1/catalog/cn/playlists/pl.abc/tracks?offset=100",
    );
    assert!(enforce_limit.contains("limit=100"));
    assert_eq!(parse_next_offset(&build_offset_amp_path(init_lib, 300)), Some(300));
    assert_eq!(
        parse_next_offset(&build_offset_from_next_amp_path(
            init_lib,
            Some("/v1/me/library/playlists/p.99?offset=100"),
            400,
        )),
        Some(400)
    );

    let make_items = |start: usize, count: usize| -> Vec<serde_json::Value> {
        (start..start + count)
            .map(|i| {
                json!({
                    "id": format!("i.trk_{i}"),
                    "type": "library-songs",
                    "attributes": {
                        "name": format!("Track {i}"),
                        "artistName": format!("Artist {i}"),
                        "albumName": format!("Album {i}")
                    }
                })
            })
            .collect()
    };

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio current_thread rt");

    rt.block_on(async {
        // 1. Library playlists > 100 tracks: 350 & 1,250 tracks via parallel offset fast-path
        for &total in &[350usize, 1250usize] {
            let first = make_items(0, 100);
            let out = paginate_am_pages_with_fetcher(
                init_lib,
                first,
                Some("/v1/me/library/playlists/p.99/tracks?offset=100".to_string()),
                Some(total),
                DEFAULT_PLAYLIST_MAX_PAGES,
                false,
                move |path: String| async move {
                    let off = parse_next_offset(&path).unwrap_or(0);
                    let rem = total.saturating_sub(off).min(100);
                    let data = (off..off + rem)
                        .map(|i| {
                            json!({
                                "id": format!("i.trk_{i}"),
                                "type": "library-songs",
                                "attributes": { "name": format!("Track {i}") }
                            })
                        })
                        .collect::<Vec<_>>();
                    let next = if off + rem < total {
                        Some(format!("/v1/me/library/playlists/p.99/tracks?offset={}", off + rem))
                    } else {
                        None
                    };
                    Ok(json!({
                        "data": data,
                        "next": next,
                        "meta": { "total": total }
                    }))
                },
            )
            .await;
            assert_eq!(out.len(), total, "library playlist must paginate all {total} tracks");
            for (idx, item) in out.iter().enumerate() {
                assert_eq!(item.get("id").and_then(|v| v.as_str()), Some(format!("i.trk_{idx}").as_str()));
            }
        }

        // 2. Catalog playlist inline 100 + `/tracks?offset=100` sequential cursor (no meta.total, 325 tracks)
        let cat_init =
            "v1/catalog/cn/playlists/pl.cat1/tracks?extend=audioTraits&limit=100&l=zh-Hans-CN";
        let cat_out = paginate_am_pages_with_fetcher(
            cat_init,
            make_items(0, 100),
            Some("/v1/catalog/cn/playlists/pl.cat1/tracks?offset=100".to_string()),
            None,
            DEFAULT_PLAYLIST_MAX_PAGES,
            false,
            move |path: String| async move {
                assert!(path.contains("extend=audioTraits"));
                assert!(path.contains("limit=100"));
                let off = parse_next_offset(&path).unwrap_or(0);
                let total = 325usize;
                let rem = total.saturating_sub(off).min(100);
                let data = (off..off + rem)
                    .map(|i| json!({ "id": format!("i.trk_{i}"), "type": "songs" }))
                    .collect::<Vec<_>>();
                let next = if off + rem < total {
                    Some(format!("/v1/catalog/cn/playlists/pl.cat1/tracks?offset={}", off + rem))
                } else {
                    None
                };
                Ok(json!({ "data": data, "next": next }))
            },
        )
        .await;
        assert_eq!(cat_out.len(), 325);
        assert_eq!(cat_out[324].get("id").and_then(|v| v.as_str()), Some("i.trk_324"));

        // 3. Partial failure in 4-way parallel batch (`offset=200` fails once with 429 while 100 & 300 succeed):
        // must recover all 350 tracks and reuse `batch_cache` for offset=300 without re-fetching it!
        let off200_calls = Arc::new(AtomicUsize::new(0));
        let off300_calls = Arc::new(AtomicUsize::new(0));
        let c200 = Arc::clone(&off200_calls);
        let c300 = Arc::clone(&off300_calls);
        let recovered = paginate_am_pages_with_fetcher(
            init_lib,
            make_items(0, 100),
            Some("/v1/me/library/playlists/p.99/tracks?offset=100".to_string()),
            Some(350),
            DEFAULT_PLAYLIST_MAX_PAGES,
            false,
            move |path: String| {
                let c200 = Arc::clone(&c200);
                let c300 = Arc::clone(&c300);
                async move {
                    let off = parse_next_offset(&path).unwrap_or(0);
                    if off == 200 {
                        if c200.fetch_add(1, Ordering::SeqCst) == 0 {
                            return Err("HTTP 429 Too Many Requests".to_string());
                        }
                    } else if off == 300 {
                        c300.fetch_add(1, Ordering::SeqCst);
                    }
                    let rem = 350usize.saturating_sub(off).min(100);
                    let data = (off..off + rem)
                        .map(|i| json!({ "id": format!("i.trk_{i}") }))
                        .collect::<Vec<_>>();
                    let next = if off + rem < 350 {
                        Some(format!("/v1/me/library/playlists/p.99/tracks?offset={}", off + rem))
                    } else {
                        None
                    };
                    Ok(json!({ "data": data, "next": next, "meta": { "total": 350 } }))
                }
            },
        )
        .await;
        assert_eq!(recovered.len(), 350, "partial parallel batch failure must not truncate at 100/200");
        assert_eq!(off200_calls.load(Ordering::SeqCst), 2, "failed offset=200 must be retried sequentially");
        assert_eq!(off300_calls.load(Ordering::SeqCst), 1, "offset=300 must be served from batch_cache");
        for (idx, item) in recovered.iter().enumerate() {
            assert_eq!(item.get("id").and_then(|v| v.as_str()), Some(format!("i.trk_{idx}").as_str()));
        }

        // 4a. Omitted `"next"` and `meta.total` at 100 tracks on a 250-track playlist -> implicit offset probe
        let probed_250 = paginate_am_pages_with_fetcher(
            cat_init,
            make_items(0, 100),
            None,
            None,
            DEFAULT_PLAYLIST_MAX_PAGES,
            false,
            move |path: String| async move {
                let off = parse_next_offset(&path).unwrap_or(0);
                let rem = 250usize.saturating_sub(off).min(100);
                let data = (off..off + rem)
                    .map(|i| json!({ "id": format!("i.trk_{i}") }))
                    .collect::<Vec<_>>();
                Ok(json!({ "data": data }))
            },
        )
        .await;
        assert_eq!(probed_250.len(), 250, "implicit offset probe must fetch all 250 tracks when next is omitted");

        // 4b. Playlist truly has 100 tracks -> probe at offset=100 gets HTTP 404 and stops cleanly at 100
        let exact_100 = paginate_am_pages_with_fetcher(
            cat_init,
            make_items(0, 100),
            None,
            None,
            DEFAULT_PLAYLIST_MAX_PAGES,
            false,
            move |_path: String| async move { Err("HTTP 404 Not Found".to_string()) },
        )
        .await;
        assert_eq!(exact_100.len(), 100);

        // 4c. Server ignores offset and repeats page 1 -> `page_fingerprint` stops cleanly without duplicating
        let dup_calls = Arc::new(AtomicUsize::new(0));
        let dup_c = Arc::clone(&dup_calls);
        let repeat_guard = paginate_am_pages_with_fetcher(
            cat_init,
            make_items(0, 100),
            None,
            None,
            DEFAULT_PLAYLIST_MAX_PAGES,
            false,
            move |_path: String| {
                let dup_c = Arc::clone(&dup_c);
                async move {
                    dup_c.fetch_add(1, Ordering::SeqCst);
                    let data = (0..100)
                        .map(|i| json!({ "id": format!("i.trk_{i}") }))
                        .collect::<Vec<_>>();
                    Ok(json!({ "data": data }))
                }
            },
        )
        .await;
        assert_eq!(repeat_guard.len(), 100);
        assert_eq!(dup_calls.load(Ordering::SeqCst), 1, "page_fingerprint must halt on first repeated page");

        // 5. HTTP 400 fallback when page 2+ rejects `include=catalog`/`extend=audioTraits`
        let fallback_400 = paginate_am_pages_with_fetcher(
            init_lib,
            make_items(0, 100),
            Some("/v1/me/library/playlists/p.99?offset=100".to_string()),
            None,
            DEFAULT_PLAYLIST_MAX_PAGES,
            false,
            move |path: String| async move {
                if path.contains("include=catalog") || path.contains("extend=audioTraits") {
                    return Err("HTTP 400 Bad Request".to_string());
                }
                assert!(path.starts_with("v1/me/library/playlists/p.99/tracks?"));
                let off = parse_next_offset(&path).unwrap_or(0);
                let rem = 220usize.saturating_sub(off).min(100);
                let data = (off..off + rem)
                    .map(|i| json!({ "id": format!("i.trk_{i}") }))
                    .collect::<Vec<_>>();
                let next = if off + rem < 220 {
                    Some(format!("/v1/me/library/playlists/p.99?offset={}", off + rem))
                } else {
                    None
                };
                Ok(json!({ "data": data, "next": next }))
            },
        )
        .await;
        assert_eq!(fallback_400.len(), 220, "HTTP 400 stripped-param fallback must paginate past 100");
    });

    // 6. Playlist transfer/write chunking: 275 valid IDs + invalid noise -> batches of 50 without 100-cap
    let mut raw_ids: Vec<String> = (0..275)
        .map(|i| {
            if i % 5 == 0 {
                format!("  i.lib_{i}  ")
            } else {
                format!("14408{:05}", i)
            }
        })
        .collect();
    raw_ids.insert(10, "   ".to_string());
    raw_ids.insert(77, "bad id/with spaces".to_string());
    let batches = chunk_library_playlist_song_ids(&raw_ids, DEFAULT_LIBRARY_WRITE_BATCH);
    let lens: Vec<usize> = batches.iter().map(Vec::len).collect();
    assert_eq!(lens, vec![50, 50, 50, 50, 50, 25]);
    let flat: Vec<&str> = batches.iter().flatten().map(String::as_str).collect();
    assert_eq!(flat.len(), 275);
    assert_eq!(flat[0], "i.lib_0");
    assert_eq!(flat[274], "1440800274");
}

#[test]
fn test_bug2_netease_playlist_sync_beyond_200_and_cover_accuracy() {
    use am_light_lib::netease_api::{
        build_song_detail_c_param, compute_missing_playlist_track_ids, cover_url_from_pic_id,
        extract_playlist_track_ids, is_netease_placeholder_cover,
        merge_playlist_tracks_in_order, order_tracks_by_ids, parse_ne_song,
        parse_song_detail_response, plan_song_detail_chunks, NE_PLAYLIST_MAX_TRACKS,
        NE_SONG_DETAIL_CHUNK_SIZE,
    };

    assert_eq!(NE_SONG_DETAIL_CHUNK_SIZE, 300);
    assert_eq!(NE_PLAYLIST_MAX_TRACKS, 5000);

    // 1. trackIds extraction, deduplication, and 5000 safe cap across 550, 1250, and 6000 IDs
    let mut raw_tids_550: Vec<serde_json::Value> =
        (1..=550i64).map(|id| json!({ "id": id })).collect();
    raw_tids_550.push(json!({ "id": 42 })); // duplicate
    raw_tids_550.push(json!({ "id": 0 })); // invalid
    raw_tids_550.push(json!({ "id": -7 })); // invalid
    let ids_550 =
        extract_playlist_track_ids(&json!({ "trackIds": raw_tids_550 }), NE_PLAYLIST_MAX_TRACKS);
    assert_eq!(ids_550.len(), 550);
    assert_eq!(
        plan_song_detail_chunks(&ids_550, NE_SONG_DETAIL_CHUNK_SIZE, NE_PLAYLIST_MAX_TRACKS)
            .iter()
            .map(Vec::len)
            .collect::<Vec<_>>(),
        vec![300, 250]
    );

    let ids_1250 = extract_playlist_track_ids(
        &json!({ "trackIds": (1..=1250i64).map(|id| json!({ "id": id })).collect::<Vec<_>>() }),
        NE_PLAYLIST_MAX_TRACKS,
    );
    assert_eq!(ids_1250.len(), 1250);
    assert_eq!(
        plan_song_detail_chunks(&ids_1250, NE_SONG_DETAIL_CHUNK_SIZE, NE_PLAYLIST_MAX_TRACKS)
            .iter()
            .map(Vec::len)
            .collect::<Vec<_>>(),
        vec![300, 300, 300, 300, 50]
    );

    let ids_6000 = extract_playlist_track_ids(
        &json!({ "trackIds": (1..=6000i64).map(|id| json!({ "id": id })).collect::<Vec<_>>() }),
        NE_PLAYLIST_MAX_TRACKS,
    );
    assert_eq!(ids_6000.len(), 5000, "playlist extraction must cap safely at NE_PLAYLIST_MAX_TRACKS");
    assert_eq!(build_song_detail_c_param(&[101, 202, 303]), r#"[{"id":101},{"id":202},{"id":303}]"#);

    // 2. 200 inline tracks + 650 non-monotonic `trackIds` -> hydrate remaining 450 + 3 artwork-less inline
    // tracks across out-of-order chunks, preserving exact `trackIds` order & unique covers!
    let ordered_650: Vec<i64> = (0..650i64)
        .map(|i| if i % 2 == 0 { 500_000 - i } else { 100_000 + i })
        .collect();
    let make_ne_song_json = |id: i64, pic_url: &str| -> serde_json::Value {
        json!({
            "id": id,
            "name": format!("NE Song {id}"),
            "ar": [{ "name": format!("NE Artist {id}") }],
            "al": { "name": format!("NE Album {id}"), "picUrl": pic_url },
            "dt": 215000
        })
    };

    let inline_200: Vec<_> = ordered_650[..200]
        .iter()
        .enumerate()
        .filter_map(|(idx, &id)| {
            let pic = if matches!(idx, 5 | 55 | 155) {
                String::new() // missing cover inline -> must be queued for hydration!
            } else {
                format!("http://p1.music.126.net/inline_{id}/{id}.jpg")
            };
            parse_ne_song(&make_ne_song_json(id, &pic), None)
        })
        .collect();
    assert_eq!(inline_200.len(), 200);
    assert!(inline_200[5].artwork_url.is_none());

    let missing = compute_missing_playlist_track_ids(&ordered_650, &inline_200);
    assert_eq!(
        missing.len(),
        453,
        "must request all 450 unhydrated tracks + 3 inline tracks missing artwork (zero 200-cap!)"
    );
    assert!(missing.contains(&ordered_650[5]));
    assert!(missing.contains(&ordered_650[55]));
    assert!(missing.contains(&ordered_650[155]));
    assert!(missing.contains(&ordered_650[649]));

    // Simulate out-of-order `/api/v3/song/detail` batch responses (reversed chunks)
    let mut fetched_all = Vec::new();
    for chunk in plan_song_detail_chunks(&missing, NE_SONG_DETAIL_CHUNK_SIZE, NE_PLAYLIST_MAX_TRACKS)
        .into_iter()
        .rev()
    {
        let songs_json: Vec<serde_json::Value> = chunk
            .iter()
            .rev()
            .map(|&id| make_ne_song_json(id, &format!("http://p2.music.126.net/detail_{id}/{id}.jpg")))
            .collect();
        fetched_all.extend(parse_song_detail_response(&json!({ "code": 200, "songs": songs_json })));
    }
    assert_eq!(fetched_all.len(), 453);

    let merged = merge_playlist_tracks_in_order(&ordered_650, inline_200.clone(), fetched_all.clone());
    assert_eq!(merged.len(), 650, "merged NetEase playlist must retain all 650 tracks");
    for (idx, (tr, &want_id)) in merged.iter().zip(ordered_650.iter()).enumerate() {
        assert_eq!(tr.id, format!("ne:{want_id}"), "exact trackIds order broken at idx {idx}");
        let art = tr
            .artwork_url
            .as_deref()
            .expect("every merged track must carry its own album cover");
        assert!(
            art.starts_with("https://") && art.contains(&format!("/{want_id}.jpg?param=480y480")),
            "track {want_id} cover bleed or missing https upgrade: {art}"
        );
    }
    // Inline tracks 5, 55, 155 must be upgraded from `song/detail` without altering other tracks
    assert!(merged[5].artwork_url.as_deref().unwrap().contains("detail_"));
    assert!(merged[0].artwork_url.as_deref().unwrap().contains("inline_"));

    // 3. Partial chunk failure resilience: dropping 100 tracks from `fetched_all` still preserves 550 in exact order
    let partial_fetched = fetched_all[100..].to_vec();
    let partial_merged = merge_playlist_tracks_in_order(&ordered_650, inline_200, partial_fetched);
    assert_eq!(partial_merged.len(), 550);
    let mut last_pos = None;
    for tr in &partial_merged {
        let id_num: i64 = tr.id.strip_prefix("ne:").unwrap().parse().unwrap();
        let pos = ordered_650.iter().position(|&x| x == id_num).unwrap();
        if let Some(lp) = last_pos {
            assert!(pos > lp, "partial failure merge must keep strictly increasing trackIds order");
        }
        last_pos = Some(pos);
    }

    // `order_tracks_by_ids` deduplicates and prefers entry with artwork
    let no_art = parse_ne_song(&make_ne_song_json(777, ""), None).unwrap();
    let with_art = parse_ne_song(&make_ne_song_json(777, "https://p1.music.126.net/ok/777.jpg"), None).unwrap();
    let ordered_dedup = order_tracks_by_ids(&[777], vec![no_art, with_art]);
    assert_eq!(ordered_dedup.len(), 1);
    assert!(ordered_dedup[0].artwork_url.as_deref().is_some_and(|u| u.contains("/ok/777.jpg")));

    // 4. NetEase cover URL accuracy, placeholder rejection, protocol upgrade, and pic_str derivation
    assert!(is_netease_placeholder_cover(""));
    assert!(is_netease_placeholder_cover("https://p1.music.126.net/abc/5639395138885805.jpg"));
    assert!(!is_netease_placeholder_cover("https://p1.music.126.net/abc/109951166952713766.jpg"));

    assert_eq!(
        cover_url_from_pic_id("109951166952713766", 480).as_deref(),
        Some("https://p1.music.126.net/pcYHpMkdC69VVvWiynNklA==/109951166952713766.jpg?param=480y480")
    );
    assert_eq!(cover_url_from_pic_id("0", 480), None);
    assert_eq!(cover_url_from_pic_id("5639395138885805", 480), None);
    assert_eq!(cover_url_from_pic_id("not-numeric", 480), None);

    // `parse_ne_song` with `None` fallback never inherits playlist/artist cover & never returns `Some("")`
    let bare = parse_ne_song(
        &json!({ "id": 1001, "name": "Bare", "ar": [{"name": "A"}], "al": { "name": "Al", "picUrl": "   " } }),
        None,
    )
    .unwrap();
    assert_eq!(bare.artwork_url, None);

    // Rejects placeholder `picUrl` and falls through to `blurPicUrl`, upgrading `//` -> `https://`
    let placeholder_fallback = parse_ne_song(
        &json!({
            "id": 1002,
            "name": "PlaceholderFallthrough",
            "ar": [{"name": "B"}],
            "al": {
                "name": "Alb",
                "picUrl": "https://p1.music.126.net/x/5639395138885805.jpg",
                "blurPicUrl": "//p2.music.126.net/real/999888.jpg"
            }
        }),
        None,
    )
    .unwrap();
    assert_eq!(
        placeholder_fallback.artwork_url.as_deref(),
        Some("https://p2.music.126.net/real/999888.jpg?param=480y480")
    );

    // Derives exact CDN URL from `al.pic_str` when `picUrl` & `blurPicUrl` are omitted
    let from_pic_str = parse_ne_song(
        &json!({
            "id": 1003,
            "name": "PicStrSong",
            "ar": [{"name": "C"}],
            "al": { "name": "AlbC", "pic_str": "109951166952713766" }
        }),
        None,
    )
    .unwrap();
    assert_eq!(
        from_pic_str.artwork_url.as_deref(),
        Some("https://p1.music.126.net/pcYHpMkdC69VVvWiynNklA==/109951166952713766.jpg?param=480y480")
    );
}

#[test]
fn test_v0213_playlist_transfer_concurrency_and_abort() {
    use am_light_lib::am_agent::AgentTrackInput;
    use am_light_lib::app_ui::{
        match_playlist_tracks_concurrent, AppUi, ContainerDetailData, UiAction,
        PLAYLIST_TRANSFER_CONCURRENCY,
    };
    use am_light_lib::backends::PlaybackBackend;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    assert_eq!(PLAYLIST_TRANSFER_CONCURRENCY, 6);

    let make_track = |idx: usize| AgentTrackInput {
        id: format!("src:{idx}"),
        catalog_id: None,
        kind: Some("ne-song".to_string()),
        name: format!("Track {idx:02}"),
        artist_name: format!("Artist {}", idx % 5),
        album_name: "Album".to_string(),
        duration_sec: 210.0,
        artwork_url: None,
        audio_traits: Vec::new(),
    };

    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()
        .expect("tokio multi-thread rt");

    // 1. Bounded 6-way concurrency + exact source track order preservation under reversed delays
    rt.block_on(async {
        let tracks: Vec<AgentTrackInput> = (0..18).map(&make_track).collect();
        let in_flight = Arc::new(AtomicUsize::new(0));
        let peak_in_flight = Arc::new(AtomicUsize::new(0));
        let cancel = Arc::new(AtomicBool::new(false));
        let progress_log: Arc<Mutex<Vec<(usize, usize, usize)>>> =
            Arc::new(Mutex::new(Vec::new()));

        let in_f = Arc::clone(&in_flight);
        let peak_f = Arc::clone(&peak_in_flight);
        let prog_log = Arc::clone(&progress_log);

        let matched = match_playlist_tracks_concurrent(
            tracks,
            PLAYLIST_TRANSFER_CONCURRENCY,
            cancel,
            move |src| {
                let in_f = Arc::clone(&in_f);
                let peak_f = Arc::clone(&peak_f);
                async move {
                    let cur = in_f.fetch_add(1, Ordering::SeqCst) + 1;
                    peak_f.fetch_max(cur, Ordering::SeqCst);
                    let idx: usize = src.id.trim_start_matches("src:").parse().unwrap_or(0);
                    // Reversed completion delay so later indices finish before earlier ones!
                    let delay_ms = (20usize.saturating_sub(idx) as u64) * 5 + 15;
                    tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                    in_f.fetch_sub(1, Ordering::SeqCst);
                    if idx == 7 {
                        None
                    } else {
                        Some(AgentTrackInput {
                            id: format!("dst:{idx}"),
                            ..src
                        })
                    }
                }
            },
            move |completed, matched_n, total, _name, _artist| {
                prog_log.lock().unwrap().push((completed, matched_n, total));
            },
        )
        .await
        .expect("concurrent transfer must succeed");

        let peak = peak_in_flight.load(Ordering::SeqCst);
        assert!(
            (4..=PLAYLIST_TRANSFER_CONCURRENCY).contains(&peak),
            "expected bounded 6-way concurrency (4..=6), got peak={peak}"
        );
        assert_eq!(matched.len(), 17, "17 of 18 tracks matched");
        let expected_ids: Vec<String> = (0..18)
            .filter(|&i| i != 7)
            .map(|i| format!("dst:{i}"))
            .collect();
        let actual_ids: Vec<String> = matched.iter().map(|t| t.id.clone()).collect();
        assert_eq!(
            actual_ids, expected_ids,
            "concurrent matching must preserve exact source playlist order"
        );

        let log = progress_log.lock().unwrap();
        assert_eq!(log.len(), 18);
        assert_eq!(log.last().copied(), Some((18, 17, 18)));
    });

    // 2. Immediate cancellation via AtomicBool AND AbortHandle (JoinSet drops all in-flight tasks!)
    rt.block_on(async {
        let tracks: Vec<AgentTrackInput> = (0..24).map(&make_track).collect();
        let started = Arc::new(AtomicUsize::new(0));
        let finished = Arc::new(AtomicUsize::new(0));
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_worker = Arc::clone(&cancel);
        let started_c = Arc::clone(&started);
        let finished_c = Arc::clone(&finished);

        let jh = tokio::spawn(async move {
            match_playlist_tracks_concurrent(
                tracks,
                PLAYLIST_TRANSFER_CONCURRENCY,
                cancel_worker,
                move |src| {
                    let st = Arc::clone(&started_c);
                    let fi = Arc::clone(&finished_c);
                    async move {
                        st.fetch_add(1, Ordering::SeqCst);
                        tokio::time::sleep(Duration::from_millis(250)).await;
                        fi.fetch_add(1, Ordering::SeqCst);
                        Some(src)
                    }
                },
                |_, _, _, _, _| {},
            )
            .await
        });
        let abort_handle = jh.abort_handle();
        tokio::time::sleep(Duration::from_millis(35)).await;
        cancel.store(true, Ordering::Release);
        abort_handle.abort();
        let res = jh.await;
        assert!(
            res.is_err() || matches!(res, Ok(None)),
            "aborted/cancelled transfer must terminate without returning tracks"
        );
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert!(
            started.load(Ordering::SeqCst) <= PLAYLIST_TRANSFER_CONCURRENCY + 2,
            "aborted JoinSet must stop scheduling remaining tracks: started={}",
            started.load(Ordering::SeqCst)
        );
        assert_eq!(
            finished.load(Ordering::SeqCst),
            0,
            "aborted in-flight tasks must be cancelled before completing"
        );
    });

    // 3. AppUi transfer modal lifecycle + immediate cancel on close (ExternalSmtc = zero network)
    let mut ui = AppUi::new(0);
    ui.detail_data = Some(ContainerDetailData {
        id: "pl-1".to_string(),
        kind: "ne-playlist".to_string(),
        title: "Large Mix".to_string(),
        subtitle: "NetEase".to_string(),
        description: String::new(),
        artwork_url: None,
        motion_video_url: None,
        tracks: (0..12).map(&make_track).collect(),
        related_albums: Vec::new(),
        release_sections: Vec::new(),
    });
    ui.execute_action(UiAction::OpenPlaylistTransferModal);
    assert!(ui.transfer_modal.is_some());
    ui.execute_action(UiAction::SelectTransferTarget(PlaybackBackend::ExternalSmtc));
    ui.execute_action(UiAction::StartPlaylistTransfer);
    assert!(ui.is_playlist_transfer_in_flight());
    assert!(ui.transfer_modal.as_ref().is_some_and(|m| m.running));
    ui.execute_action(UiAction::ClosePlaylistTransferModal);
    assert!(ui.transfer_modal.is_none());
    assert!(
        !ui.is_playlist_transfer_in_flight(),
        "closing transfer modal must immediately abort in-flight transfer handle"
    );
}

#[test]
fn test_v0213_qq_playlist_pagination_5000_and_cover_accuracy() {
    use am_light_lib::qq_api::{
        paginate_qq_playlist_pages_with_fetcher, parse_qq_playlist_page, parse_qq_song_modern,
        qq_album_cover, QqPlaylistPage, QQ_PLAYLIST_MAX_TRACKS, QQ_PLAYLIST_PAGE_SIZE,
    };
    use std::sync::{Arc, Mutex};

    assert_eq!(QQ_PLAYLIST_MAX_TRACKS, 5000);
    assert_eq!(QQ_PLAYLIST_PAGE_SIZE, 100);

    // 1. Cover accuracy: album/mid -> album/pmid fallback, reject placeholder 000MkMni19ClKG,
    //    and NEVER stamp playlist cover when fallback_art is None!
    assert_eq!(
        qq_album_cover("001ValidMid1234").as_deref(),
        Some("https://y.gtimg.cn/music/photo_new/T002R500x500M000001ValidMid1234.jpg")
    );
    assert_eq!(qq_album_cover(""), None);
    assert_eq!(qq_album_cover("000MkMni19ClKG"), None);

    let song_with_pmid = json!({
        "mid": "001SongA",
        "name": "Song A",
        "singer": [{"name": "Artist A"}],
        "album": {"mid": "", "pmid": "002PmidCover99", "name": "Album A"},
        "interval": 240
    });
    let tr_pmid = parse_qq_song_modern(&song_with_pmid, None).expect("parse pmid song");
    assert_eq!(
        tr_pmid.artwork_url.as_deref(),
        Some("https://y.gtimg.cn/music/photo_new/T002R500x500M000002PmidCover99.jpg")
    );

    let song_placeholder_mid = json!({
        "mid": "001SongB",
        "name": "Song B",
        "singer": [{"name": "Artist B"}],
        "album": {"mid": "000MkMni19ClKG", "pmid": "003RealPmid777", "name": "Album B"},
        "interval": 200
    });
    let tr_ph = parse_qq_song_modern(&song_placeholder_mid, None).expect("parse placeholder fallback");
    assert_eq!(
        tr_ph.artwork_url.as_deref(),
        Some("https://y.gtimg.cn/music/photo_new/T002R500x500M000003RealPmid777.jpg")
    );

    let song_no_art = json!({
        "mid": "001SongC",
        "name": "Song C",
        "singer": [{"name": "Artist C"}],
        "album": {"mid": "000MkMni19ClKG", "name": "Unknown"},
        "interval": 180
    });
    // Playlist/toplist/artist path passes None -> must stay None
    assert_eq!(
        parse_qq_song_modern(&song_no_art, None).unwrap().artwork_url,
        None
    );
    // Placeholder fallback URL is also rejected
    assert_eq!(
        parse_qq_song_modern(
            &song_no_art,
            Some("https://y.gtimg.cn/music/photo_new/T002R500x500M000000MkMni19ClKG.jpg")
        )
        .unwrap()
        .artwork_url,
        None
    );
    // Album path passes real album cover -> upgraded to https
    assert_eq!(
        parse_qq_song_modern(&song_no_art, Some("http://y.gtimg.cn/album_real.jpg"))
            .unwrap()
            .artwork_url
            .as_deref(),
        Some("https://y.gtimg.cn/album_real.jpg")
    );

    // 2. Helper to synthesize `uniform_get_Dissinfo` JSON pages
    let make_dissinfo_page = |start: usize, count: usize, total: usize, dup_prev: bool| {
        let mut list = Vec::with_capacity(count);
        for i in 0..count {
            let global_i = if dup_prev && i < 5 && start >= 5 {
                start - 5 + i
            } else {
                start + i
            };
            list.push(json!({
                "mid": format!("qqmid_{global_i:05}"),
                "name": format!("Song {global_i:05}"),
                "singer": [{"name": "Singer"}],
                "album": {"mid": format!("alb_{global_i:05}"), "name": "Alb"},
                "interval": 200
            }));
        }
        json!({
            "pl": {
                "data": {
                    "total_song_num": total,
                    "songlist": list
                }
            }
        })
    };

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio rt");

    // 3. 350-track playlist pagination across 4 pages with overlap deduplication
    rt.block_on(async {
        let first = parse_qq_playlist_page(&make_dissinfo_page(0, 100, 350, false));
        assert_eq!(first.tracks.len(), 100);
        assert_eq!(first.total_song_num, Some(350));

        let requested_offsets: Arc<Mutex<Vec<(usize, usize)>>> =
            Arc::new(Mutex::new(Vec::new()));
        let req_c = Arc::clone(&requested_offsets);
        let tracks = paginate_qq_playlist_pages_with_fetcher(
            first,
            QQ_PLAYLIST_PAGE_SIZE,
            QQ_PLAYLIST_MAX_TRACKS,
            move |begin, num| {
                let req_c = Arc::clone(&req_c);
                async move {
                    req_c.lock().unwrap().push((begin, num));
                    let rem = 350usize.saturating_sub(begin);
                    let take = rem.min(num);
                    // Inject 5 overlapping IDs on page 2 to verify deduplication!
                    let json = make_dissinfo_page(begin, take, 350, begin == 100);
                    Ok(parse_qq_playlist_page(&json))
                }
            },
        )
        .await;

        // 350 total minus 5 overlapped slots replaced by duplicates = 345 unique tracks
        assert_eq!(tracks.len(), 345, "deduped 350-track pagination count");
        assert_eq!(tracks[0].id, "qq:qqmid_00000");
        assert_eq!(tracks.last().unwrap().id, "qq:qqmid_00349");
        assert_eq!(
            *requested_offsets.lock().unwrap(),
            vec![(100, 100), (200, 100), (300, 100)]
        );
    });

    // 4. 5,300-track playlist caps strictly at 5,000 tracks
    rt.block_on(async {
        let first = parse_qq_playlist_page(&make_dissinfo_page(0, 100, 5300, false));
        let pages_called = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let pc = Arc::clone(&pages_called);
        let tracks = paginate_qq_playlist_pages_with_fetcher(
            first,
            QQ_PLAYLIST_PAGE_SIZE,
            QQ_PLAYLIST_MAX_TRACKS,
            move |begin, num| {
                let pc = Arc::clone(&pc);
                async move {
                    pc.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    let rem = 5300usize.saturating_sub(begin);
                    let json = make_dissinfo_page(begin, rem.min(num), 5300, false);
                    Ok(parse_qq_playlist_page(&json))
                }
            },
        )
        .await;

        assert_eq!(
            tracks.len(),
            QQ_PLAYLIST_MAX_TRACKS,
            "QQ playlist must cap cleanly at 5,000 tracks"
        );
        assert_eq!(
            pages_called.load(std::sync::atomic::Ordering::SeqCst),
            49,
            "50 total pages (1 initial + 49 extra) to reach 5,000 tracks"
        );
    });

    // 5. Repeated page fingerprint guard terminates cleanly without infinite looping
    rt.block_on(async {
        let repeated_json = make_dissinfo_page(0, 100, 500, false);
        let first = parse_qq_playlist_page(&repeated_json);
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let c_clone = Arc::clone(&calls);
        let tracks = paginate_qq_playlist_pages_with_fetcher(
            first,
            QQ_PLAYLIST_PAGE_SIZE,
            QQ_PLAYLIST_MAX_TRACKS,
            move |_begin, _num| {
                let c_clone = Arc::clone(&c_clone);
                let rep = repeated_json.clone();
                async move {
                    c_clone.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    Ok(parse_qq_playlist_page(&rep))
                }
            },
        )
        .await;
        assert_eq!(tracks.len(), 100);
        assert_eq!(
            calls.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "identical page fingerprint must abort pagination immediately on first repeat"
        );
        let empty_page = QqPlaylistPage::default();
        assert_eq!(empty_page.tracks.len(), 0);
    });
}

#[test]
fn test_netease_vip_privilege_classification_and_am_search_merge_ranking() {
    use am_light_lib::am_agent::AgentTrackInput;
    use am_light_lib::am_import::merge_am_and_netease_search_songs;
    use am_light_lib::netease_api::{
        inspect_ne_track_access, parse_ne_song, parse_song_detail_response, NeDownloadAccess,
        NePlayAccess,
    };

    let free_song = parse_ne_song(
        &json!({
            "id": 1001, "name": "Free Song", "ar": [{"name": "Artist"}], "al": {"name": "Alb"},
            "dt": 210000, "fee": 0, "privilege": {"st": 0, "pl": 320000, "dl": 320000, "fee": 0}
        }),
        None,
    )
    .unwrap();
    let acc_free = inspect_ne_track_access(&free_song);
    assert!(acc_free.is_netease && !acc_free.requires_vip);
    assert_eq!(acc_free.play, NePlayAccess::Full);
    assert_eq!(acc_free.download, NeDownloadAccess::Downloadable);
    assert_eq!(acc_free.row_badge_text(), None);

    let vip_trial = parse_ne_song(
        &json!({
            "id": 1002, "name": "VIP Preview Only", "ar": [{"name": "Artist"}], "al": {"name": "Alb"},
            "dt": 210000, "fee": 1, "privilege": {"st": 0, "pl": 0, "dl": 0, "fee": 1, "payed": 0}
        }),
        None,
    )
    .unwrap();
    let acc_trial = inspect_ne_track_access(&vip_trial);
    assert!(acc_trial.requires_vip);
    assert_eq!(acc_trial.play, NePlayAccess::TrialOnly);
    assert_eq!(acc_trial.download, NeDownloadAccess::Restricted);
    assert_eq!(acc_trial.row_badge_text(), Some("VIP 试听"));

    let vip_full_no_dl = parse_ne_song(
        &json!({
            "id": 1003, "name": "VIP Stream Only", "ar": [{"name": "Artist"}], "al": {"name": "Alb"},
            "dt": 210000, "fee": 1, "privilege": {"st": 0, "pl": 999000, "dl": 0, "fee": 1, "payed": 0}
        }),
        None,
    )
    .unwrap();
    let acc_stream_only = inspect_ne_track_access(&vip_full_no_dl);
    assert!(acc_stream_only.requires_vip);
    assert_eq!(acc_stream_only.play, NePlayAccess::Full);
    assert_eq!(acc_stream_only.download, NeDownloadAccess::Restricted);
    assert_eq!(acc_stream_only.row_badge_text(), Some("VIP·不可下"));

    let vip_full_dl = parse_ne_song(
        &json!({
            "id": 1004, "name": "VIP Full DL", "ar": [{"name": "Artist"}], "al": {"name": "Alb"},
            "dt": 210000, "fee": 1, "privilege": {"st": 0, "pl": 999000, "dl": 999000, "fee": 1, "payed": 0}
        }),
        None,
    )
    .unwrap();
    let acc_vip_ok = inspect_ne_track_access(&vip_full_dl);
    assert!(acc_vip_ok.requires_vip);
    assert_eq!(acc_vip_ok.play, NePlayAccess::Full);
    assert_eq!(acc_vip_ok.download, NeDownloadAccess::Downloadable);
    assert_eq!(acc_vip_ok.row_badge_text(), Some("VIP"));

    let no_copy = parse_ne_song(
        &json!({
            "id": 1005, "name": "No Copyright", "ar": [{"name": "Artist"}], "al": {"name": "Alb"},
            "dt": 210000, "fee": 0, "privilege": {"st": -200, "pl": 0, "dl": 0, "fee": 0}
        }),
        None,
    )
    .unwrap();
    let acc_nc = inspect_ne_track_access(&no_copy);
    assert_eq!(acc_nc.play, NePlayAccess::Unavailable);
    assert_eq!(acc_nc.download, NeDownloadAccess::Restricted);
    assert_eq!(acc_nc.row_badge_text(), Some("无版权"));

    let detail_tracks = parse_song_detail_response(&json!({
        "songs": [{"id": 2001, "name": "Detail Paid", "ar": [{"name": "A"}], "al": {"name": "B"}, "dt": 200000, "fee": 4}],
        "privileges": [{"id": 2001, "st": 0, "pl": 0, "dl": 0, "fee": 4, "payed": 0}]
    }));
    assert_eq!(detail_tracks.len(), 1);
    let acc_det = inspect_ne_track_access(&detail_tracks[0]);
    assert!(acc_det.requires_vip && acc_det.is_paid_album);
    assert_eq!(acc_det.play, NePlayAccess::TrialOnly);
    assert_eq!(acc_det.row_badge_text(), Some("付费试听"));

    let mk_tr = |id: &str, name: &str, artist: &str, dur: f64| AgentTrackInput {
        id: id.to_string(),
        catalog_id: Some(id.to_string()),
        kind: None,
        name: name.to_string(),
        artist_name: artist.to_string(),
        album_name: String::new(),
        duration_sec: dur,
        artwork_url: None,
        audio_traits: Vec::new(),
    };

    let merged_same = merge_am_and_netease_search_songs(
        "晴天 周杰伦",
        vec![
            mk_tr("1440818842", "晴天", "周杰伦", 269.0),
            mk_tr("1440818999", "晴天 (钢琴版)", "周杰伦", 240.0),
        ],
        vec![
            mk_tr("ne:186016", "晴天", "周杰伦", 269.5),
            mk_tr("ne:999001", "晴天 (Live)", "周杰伦", 285.0),
        ],
    );
    assert!(
        !merged_same.iter().any(|t| t.id == "ne:186016"),
        "identical NetEase duplicate must be hidden when Apple Music already has the exact track"
    );
    assert_eq!(merged_same[0].id, "1440818842", "Apple Music exact match must rank #1");
    let pos_am_orig = merged_same.iter().position(|t| t.id == "1440818842").unwrap();
    let pos_ne_live = merged_same.iter().position(|t| t.id == "ne:999001").unwrap();
    assert!(pos_am_orig < pos_ne_live, "similar NetEase version must rank behind Apple Music");

    let merged_exclusive = merge_am_and_netease_search_songs(
        "网易云独占神曲",
        vec![mk_tr("111111", "完全不相关的歌", "路人甲", 200.0)],
        vec![mk_tr("ne:888888", "网易云独占神曲", "独立音乐人", 225.0)],
    );
    assert_eq!(
        merged_exclusive[0].id, "ne:888888",
        "NetEase exact overlap hit missing from Apple Music must shoot to #1"
    );
}

#[test]
fn test_playlist_transfer_fallback_toggle_and_unmatched_splitter() {
    use am_light_lib::am_agent::AgentTrackInput;
    use am_light_lib::app_ui::{
        match_playlist_tracks_with_unmatched, ContainerDetailData, UiAction,
    };
    use am_light_lib::backends::PlaybackBackend;
    use std::sync::{atomic::AtomicBool, Arc};

    let mut ui = AppUi::new(0);
    ui.settings = AppSettings::default();
    ui.settings.playback_backend = PlaybackBackend::NetEase;
    ui.detail_data = Some(ContainerDetailData {
        kind: "ne-playlist".to_string(),
        id: "12345".to_string(),
        title: "测试跨平台歌单".to_string(),
        subtitle: "Tester".to_string(),
        description: String::new(),
        artwork_url: None,
        motion_video_url: None,
        tracks: vec![AgentTrackInput {
            id: "ne:101".to_string(),
            name: "歌曲A".to_string(),
            artist_name: "歌手A".to_string(),
            duration_sec: 200.0,
            ..Default::default()
        }],
        related_albums: Vec::new(),
        release_sections: Vec::new(),
    });

    ui.execute_action(UiAction::OpenPlaylistTransferModal);
    let tm = ui.transfer_modal.as_ref().expect("transfer modal open");
    assert_eq!(tm.target_backend, PlaybackBackend::AppleMusicNative);
    assert!(!tm.fallback_download_to_am_library);

    ui.execute_action(UiAction::ToggleTransferFallbackUpload);
    assert!(ui.transfer_modal.as_ref().unwrap().fallback_download_to_am_library);
    assert!(ui.settings.transfer_fallback_am_upload);

    let rt = tokio::runtime::Runtime::new().unwrap();
    let src_tracks = vec![
        AgentTrackInput { id: "ne:1".into(), name: "Hit1".into(), artist_name: "A".into(), ..Default::default() },
        AgentTrackInput { id: "ne:2".into(), name: "Miss1".into(), artist_name: "B".into(), ..Default::default() },
        AgentTrackInput { id: "ne:3".into(), name: "Hit2".into(), artist_name: "C".into(), ..Default::default() },
        AgentTrackInput { id: "ne:4".into(), name: "Miss2".into(), artist_name: "D".into(), ..Default::default() },
    ];
    let (matched, unmatched) = rt
        .block_on(match_playlist_tracks_with_unmatched(
            src_tracks,
            2,
            Arc::new(AtomicBool::new(false)),
            |tr| async move {
                if tr.name.starts_with("Hit") {
                    Some(AgentTrackInput {
                        id: format!("am_{}", tr.name),
                        name: tr.name,
                        artist_name: tr.artist_name,
                        ..Default::default()
                    })
                } else {
                    None
                }
            },
            |_, _, _, _, _| {},
        ))
        .expect("not cancelled");
    assert_eq!(
        matched.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
        vec!["am_Hit1", "am_Hit2"]
    );
    assert_eq!(
        unmatched.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
        vec!["ne:2", "ne:4"]
    );
}

#[test]
fn test_multi_source_playback_controls_seamless_switch_and_local_am_upload() {
    use am_light_lib::am_agent::AgentTrackInput;
    use am_light_lib::am_import::{
        copy_staged_files_to_am_auto_add, import_local_audio_file_to_am_library,
        list_staged_am_auto_add_files, make_pending_entry_key, parse_flac_metadata,
        remove_staging_file_if_owned, AmPendingSyncEntry, AmSyncVerifyStatus,
    };
    use am_light_lib::app_ui::{
        get_active_playback_backend, get_active_playing_backend, AppSettings, AppUi, PageRoute,
        TrackListSource, UiAction,
    };
    use am_light_lib::backends::PlaybackBackend;
    use am_light_lib::d2d_renderer::D2DRenderer;
    use am_light_lib::smtc::SmtcState;
    use windows::core::w;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, WS_EX_TOOLWINDOW, WS_POPUP,
    };

    let mut ui = AppUi::new(0);
    ui.settings = AppSettings::default();
    ui.settings.playback_backend = PlaybackBackend::AppleMusicNative;
    ui.playing_backend = None;
    ui.search_songs = vec![
        AgentTrackInput {
            id: "1440857781".to_string(),
            catalog_id: Some("1440857781".to_string()),
            name: "七里香".to_string(),
            artist_name: "周杰伦".to_string(),
            album_name: "七里香".to_string(),
            duration_sec: 299.0,
            ..Default::default()
        },
        AgentTrackInput {
            id: "ne:186016".to_string(),
            catalog_id: Some("186016".to_string()),
            kind: Some("ne-song".to_string()),
            name: "晴天".to_string(),
            artist_name: "周杰伦".to_string(),
            album_name: "叶惠美".to_string(),
            duration_sec: 269.0,
            audio_traits: vec!["netease-source".to_string(), "ne-play:full".to_string()],
            ..Default::default()
        },
    ];

    ui.execute_action(UiAction::PlayTrackList {
        source: TrackListSource::SearchSongs,
        index: 1,
    });
    assert_eq!(ui.settings.playback_backend, PlaybackBackend::AppleMusicNative);
    assert_eq!(ui.effective_playing_backend(), PlaybackBackend::NetEase);
    assert_eq!(get_active_playing_backend(), PlaybackBackend::NetEase);
    assert_eq!(ui.smtc.backend_mode, "netease");

    // Stale Apple Music agent snapshot MUST be rejected while NetEase track plays!
    ui.on_playback_state_changed(SmtcState {
        active: true,
        title: "Stale AM Song".to_string(),
        status: "Paused".to_string(),
        position_sec: 99.0,
        duration_sec: 200.0,
        backend_mode: "agent".to_string(),
        adam_id: Some("1440857781".to_string()),
        ..Default::default()
    });
    assert_eq!(ui.smtc.title, "晴天", "stale AM agent state must be dropped");

    // Live NetEase playback progress update MUST be accepted & drive the progress bar!
    ui.on_playback_state_changed(SmtcState {
        active: true,
        title: "晴天".to_string(),
        artist: "周杰伦".to_string(),
        album: "叶惠美".to_string(),
        status: "Playing".to_string(),
        position_sec: 32.5,
        duration_sec: 269.0,
        backend_mode: "netease".to_string(),
        adam_id: Some("ne:186016".to_string()),
        position_is_calibrated: true,
        ..Default::default()
    });
    assert!(!ui.playback_loading);
    assert_eq!(ui.smtc.status, "Playing");
    assert!((ui.smtc.position_sec - 32.5).abs() < 0.01);
    assert!(ui.should_publish_smtc());

    ui.execute_action(UiAction::SeekRatio(0.5));
    assert!(
        (ui.smtc.position_sec - 134.5).abs() < 0.2,
        "SeekRatio(0.5) on 269s NetEase track under AM backend must seek to ~134.5s, got {}",
        ui.smtc.position_sec
    );

    // Switching browse source (AM -> QQ -> Local -> Bilibili) MUST NOT interrupt NetEase playback!
    let queued_am = AgentTrackInput {
        id: "1440857781".to_string(),
        catalog_id: Some("1440857781".to_string()),
        name: "七里香".to_string(),
        artist_name: "周杰伦".to_string(),
        duration_sec: 299.0,
        ..Default::default()
    };
    ui.play_next_queue.push_back(queued_am);
    ui.switch_playback_backend(PlaybackBackend::QQMusic);
    assert_eq!(ui.settings.playback_backend, PlaybackBackend::QQMusic);
    assert_eq!(get_active_playback_backend(), PlaybackBackend::QQMusic);
    assert_eq!(ui.effective_playing_backend(), PlaybackBackend::NetEase);
    assert_eq!(get_active_playing_backend(), PlaybackBackend::NetEase);
    assert_eq!(ui.smtc.title, "晴天");
    assert_eq!(ui.smtc.status, "Playing");
    assert_eq!(ui.play_next_queue.len(), 1);

    ui.switch_playback_backend(PlaybackBackend::Local);
    assert_eq!(ui.effective_playing_backend(), PlaybackBackend::NetEase);
    ui.switch_playback_backend(PlaybackBackend::Bilibili);
    assert_eq!(ui.effective_playing_backend(), PlaybackBackend::NetEase);
    assert_eq!(ui.smtc.title, "晴天");

    // Clicking Play on a QQ Music track now takes over with strict single-song mutual exclusion!
    let qq_track = AgentTrackInput {
        id: "qq:002lzYCa14usQ5".to_string(),
        catalog_id: Some("002lzYCa14usQ5".to_string()),
        kind: Some("qq-song".to_string()),
        name: "稻香".to_string(),
        artist_name: "周杰伦".to_string(),
        duration_sec: 223.0,
        ..Default::default()
    };
    ui.execute_action(UiAction::PlaySingleTrack(qq_track));
    assert_eq!(ui.effective_playing_backend(), PlaybackBackend::QQMusic);
    assert_eq!(get_active_playing_backend(), PlaybackBackend::QQMusic);
    assert_eq!(ui.smtc.backend_mode, "qqmusic");
    assert!(ui.play_next_queue.is_empty());
    ui.on_playback_state_changed(SmtcState {
        active: true,
        title: "晴天".to_string(),
        status: "Playing".to_string(),
        position_sec: 140.0,
        duration_sec: 269.0,
        backend_mode: "netease".to_string(),
        ..Default::default()
    });
    assert_eq!(ui.smtc.title, "稻香");

    // 3. Direct local FLAC -> ALAC (.m4a) staging into am_staging + atomic dedup + copy to Auto-Add!
    let mut flac_bytes = build_minimal_valid_flac_with_vorbis_and_cover(
        "夜曲",
        "周杰伦",
        "十一月的萧邦",
        &[
            0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A,
            0x00, 0x00, 0x00, 0x0D, b'I', b'H', b'D', b'R',
            0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01,
            0x08, 0x02, 0x00, 0x00, 0x00, 0x90, 0x77, 0x53, 0xDE,
        ],
    );
    let parsed = parse_flac_metadata(&flac_bytes);
    assert_eq!(parsed.title.as_deref(), Some("夜曲"));
    assert_eq!(parsed.artist.as_deref(), Some("周杰伦"));
    assert_eq!(parsed.album.as_deref(), Some("十一月的萧邦"));
    assert!(parsed.cover_bytes.as_ref().is_some_and(|c| c.starts_with(b"\x89PNG")));

    let tmp_root = std::env::temp_dir().join(format!(
        "amlight_local_upload_test_{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&tmp_root);
    let fake_lib_music = tmp_root.join("Apple Music").join("Media").join("Music");
    std::fs::create_dir_all(&fake_lib_music).unwrap();
    let src_flac = tmp_root.join("raw_input_01.flac");
    std::fs::write(&src_flac, &flac_bytes).unwrap();
    flac_bytes.clear();

    let lib_hint_url = format!("file:///{}", fake_lib_music.to_string_lossy().replace('\\', "/"));
    let res1 = import_local_audio_file_to_am_library(&src_flac, Some(&lib_hint_url))
        .expect("local FLAC -> ALAC upload #1");
    assert!(res1.converted_alac, "local FLAC must losslessly convert to ALAC");
    assert_eq!(res1.title, "夜曲");
    assert_eq!(res1.artist, "周杰伦");
    assert!(res1.final_path.is_file());
    let out_m4a_bytes = std::fs::read(&res1.final_path).unwrap();
    assert!(out_m4a_bytes.windows(4).any(|w| w == [0xA9, b'n', b'a', b'm']));
    assert!(out_m4a_bytes.windows(4).any(|w| w == b"covr"));

    // Import the exact same file a second time -> atomic dedup in staging!
    let res2 = import_local_audio_file_to_am_library(&src_flac, Some(&lib_hint_url))
        .expect("local FLAC -> ALAC upload #2");
    assert_eq!(res1.final_path, res2.final_path);

    // Copy staged file into Auto-Add via sync handoff -> exactly 1 deduplicated file in Auto-Add!
    let mut sync_entries = vec![AmPendingSyncEntry {
        id: make_pending_entry_key(&res1.artist, &res1.title),
        title: res1.title.clone(),
        artist: res1.artist.clone(),
        album: res1.album.clone(),
        duration_sec: 226.0,
        artwork_url: None,
        staged_path: res1.final_path.to_string_lossy().to_string(),
        source_track_id: format!("am-pending:{}", make_pending_entry_key(&res1.artist, &res1.title)),
        source_platform: "本地文件".to_string(),
        output_format: "ALAC (.m4a)".to_string(),
        target_playlists: Vec::new(),
        linked_playlist_ids: Vec::new(),
        added_at_unix: 1_700_000_000,
        status: AmSyncVerifyStatus::PendingLocal,
        synced_lib_id: None,
        auto_add_filename: String::new(),
        pre_sync_existing_ids: Vec::new(),
        last_error: String::new(),
    }];
    let outcomes = copy_staged_files_to_am_auto_add(&mut sync_entries, Some(&lib_hint_url))
        .expect("copy staged to auto-add");
    assert_eq!(outcomes.len(), 1);
    assert!(!sync_entries[0].auto_add_filename.is_empty());
    let staged_list = list_staged_am_auto_add_files(Some(&lib_hint_url));
    assert_eq!(staged_list.len(), 1, "Auto-Add folder must contain exactly 1 deduplicated file");
    let _ = remove_staging_file_if_owned(&res1.final_path.to_string_lossy());
    let _ = std::fs::remove_dir_all(&tmp_root);

    // 4. Verify Direct2D LibSongs page renders Upload Audio + Sync Library buttons with 0 errors
    let hwnd: HWND = unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW,
            w!("STATIC"),
            w!("AMLightLocalUploadQA"),
            WS_POPUP,
            -32000,
            -32000,
            1200,
            800,
            None,
            None,
            None,
            None,
        )
        .expect("CreateWindowExW")
    };
    {
        let mut r = D2DRenderer::new(hwnd, 1200, 800, 1.0).expect("D2DRenderer::new");
        ui.settings.playback_backend = PlaybackBackend::AppleMusicNative;
        ui.settings.user_token = "demo_tok".to_string();
        ui.am_auto_add_pending_count = 2;
        ui.route = PageRoute::LibSongs;
        ui.route_trans = 1.0;
        ui.lib_songs = vec![
            AgentTrackInput {
                id: "1440857781".to_string(),
                catalog_id: Some("1440857781".to_string()),
                name: "七里香".to_string(),
                artist_name: "周杰伦".to_string(),
                album_name: "七里香".to_string(),
                duration_sec: 299.0,
                ..Default::default()
            },
            AgentTrackInput {
                id: "i.local_001".to_string(),
                name: "夜曲".to_string(),
                artist_name: "周杰伦".to_string(),
                album_name: "十一月的萧邦".to_string(),
                duration_sec: 226.0,
                ..Default::default()
            },
        ];
        let qa_png = std::env::temp_dir().join("amlight_qa_lib_songs_upload.png");
        r.pending_capture_path = Some(qa_png.clone());
        ui.step_and_render_ex(&mut r, 1.0 / 60.0, false);
        assert_eq!(r.total_d2d_end_draw_errors(), 0);
        assert!(std::fs::read(&qa_png).unwrap_or_default().len() > 15_000);
        let _ = std::fs::remove_file(&qa_png);
        assert!(
            ui.hit_regions
                .iter()
                .any(|h| matches!(h.action, UiAction::UploadLocalFilesToAmLibrary)),
            "LibSongs page must expose UploadLocalFilesToAmLibrary button"
        );
        assert!(
            ui.hit_regions
                .iter()
                .any(|h| matches!(h.action, UiAction::SyncAmLibraryAndVerify { playlist_id: None })),
            "LibSongs page must expose SyncAmLibraryAndVerify button when files are staged"
        );
    }
    unsafe {
        let _ = DestroyWindow(hwnd);
    }

    ui.playing_backend = None;
    ui.switch_playback_backend(PlaybackBackend::AppleMusicNative);
    am_light_lib::app_ui::set_active_playing_backend(PlaybackBackend::AppleMusicNative);
}

#[test]
fn test_hybrid_playlist_red_dot_downloads_sync_button_and_verification() {
    use am_light_lib::am_agent::AgentTrackInput;
    use am_light_lib::am_import::{
        check_local_am_media_ingested, make_pending_entry_key, merge_hybrid_tracks,
        upsert_pending_sync_entry, AmPendingSyncEntry, AmSyncVerifyStatus, LocalIngestState,
    };
    use am_light_lib::app_ui::{
        AppSettings, AppUi, ContainerDetailData, MediaCardItem, PageRoute, TrackListSource,
        UiAction,
    };
    use am_light_lib::backends::PlaybackBackend;
    use am_light_lib::d2d_renderer::D2DRenderer;
    use am_light_lib::downloads;
    use windows::core::w;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, WS_EX_TOOLWINDOW, WS_POPUP,
    };

    // 1. Local ingestion verification logic: Pending vs Ingested vs RejectedNotAdded!
    let tmp_root = std::env::temp_dir().join(format!(
        "amlight_sync_verify_test_{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&tmp_root);
    let media_music = tmp_root.join("Apple Music").join("Media").join("Music");
    let auto_add = tmp_root
        .join("Apple Music")
        .join("Media")
        .join("Automatically Add to Apple Music");
    std::fs::create_dir_all(&media_music).unwrap();
    std::fs::create_dir_all(&auto_add).unwrap();
    let staged_file = auto_add.join("周杰伦 - 晴天.m4a");
    std::fs::write(&staged_file, b"fake_alac_payload_bytes").unwrap();
    let lib_hint = format!(
        "file:///{}",
        media_music.to_string_lossy().replace('\\', "/")
    );

    let entry_ne = AmPendingSyncEntry {
        id: make_pending_entry_key("周杰伦", "晴天"),
        title: "晴天".to_string(),
        artist: "周杰伦".to_string(),
        album: "叶惠美".to_string(),
        duration_sec: 269.0,
        artwork_url: None,
        staged_path: staged_file.to_string_lossy().to_string(),
        source_track_id: "ne:186016".to_string(),
        source_platform: "网易云音乐".to_string(),
        output_format: "ALAC (.m4a)".to_string(),
        target_playlists: vec![("p.hybrid_01".to_string(), "华语混合精选".to_string())],
        linked_playlist_ids: Vec::new(),
        added_at_unix: 1_700_000_000,
        status: AmSyncVerifyStatus::PendingLocal,
        synced_lib_id: None,
        auto_add_filename: "周杰伦 - 晴天.m4a".to_string(),
        pre_sync_existing_ids: Vec::new(),
        last_error: String::new(),
    };
    let items_before = downloads::list_downloads(Some(&lib_hint))
        .map(|d| d.items)
        .unwrap_or_default();
    assert_eq!(
        check_local_am_media_ingested(&entry_ne, &items_before, Some(&lib_hint)),
        LocalIngestState::Pending,
        "file still sitting in Auto-Add with nothing in Media/Music must be Pending"
    );

    // Simulate Apple Music rejecting the file into `Not Added/2026-12-01/周杰伦 - 晴天.m4a`!
    let _ = std::fs::remove_file(&staged_file);
    let not_added_dir = auto_add.join("Not Added").join("2026-12-01");
    std::fs::create_dir_all(&not_added_dir).unwrap();
    std::fs::write(not_added_dir.join("周杰伦 - 晴天.m4a"), b"fake_alac_payload_bytes").unwrap();
    let rej_state = check_local_am_media_ingested(&entry_ne, &items_before, Some(&lib_hint));
    assert!(
        matches!(rej_state, LocalIngestState::RejectedNotAdded(_)),
        "file moved into Not Added must be detected as RejectedNotAdded, got {:?}",
        rej_state
    );
    let _ = std::fs::remove_dir_all(auto_add.join("Not Added"));

    // Simulate Apple Music copying it into Media/Music/周杰伦/叶惠美/01 晴天.m4a!
    let copied_dir = media_music.join("周杰伦").join("叶惠美");
    std::fs::create_dir_all(&copied_dir).unwrap();
    std::fs::write(copied_dir.join("01 晴天.m4a"), b"fake_alac_payload_bytes").unwrap();
    let items_after = downloads::list_downloads(Some(&lib_hint))
        .map(|d| d.items)
        .unwrap_or_default();
    assert_eq!(
        check_local_am_media_ingested(&entry_ne, &items_after, Some(&lib_hint)),
        LocalIngestState::Ingested,
        "file copied into Apple Music Media/Music must verify as Ingested"
    );
    let _ = std::fs::remove_dir_all(&tmp_root);

    // 2. Pending sync ledger upsert deduplicates & merges multiple target playlists cleanly
    let mut ledger = Vec::new();
    upsert_pending_sync_entry(&mut ledger, entry_ne.clone());
    let mut entry_ne_pl2 = entry_ne.clone();
    entry_ne_pl2.target_playlists = vec![("p.hybrid_02".to_string(), "通勤歌单".to_string())];
    upsert_pending_sync_entry(&mut ledger, entry_ne_pl2);
    assert_eq!(ledger.len(), 1);
    assert_eq!(ledger[0].target_playlists.len(), 2);

    let entry_local = AmPendingSyncEntry {
        id: make_pending_entry_key("周杰伦", "夜曲"),
        title: "夜曲".to_string(),
        artist: "周杰伦".to_string(),
        album: "十一月的萧邦".to_string(),
        duration_sec: 226.0,
        artwork_url: None,
        staged_path: "C:\\fake\\周杰伦 - 夜曲.m4a".to_string(),
        source_track_id: format!("am-pending:{}", make_pending_entry_key("周杰伦", "夜曲")),
        source_platform: "本地文件".to_string(),
        output_format: "ALAC (.m4a)".to_string(),
        target_playlists: vec![("p.hybrid_01".to_string(), "华语混合精选".to_string())],
        linked_playlist_ids: Vec::new(),
        added_at_unix: 1_700_000_010,
        status: AmSyncVerifyStatus::LocalIngestedAwaitingCloud,
        synced_lib_id: None,
        auto_add_filename: String::new(),
        pre_sync_existing_ids: Vec::new(),
        last_error: String::new(),
    };
    upsert_pending_sync_entry(&mut ledger, entry_local);

    // 3. Hybrid tracklist merge + cloud deduplication
    let cloud_tracks = vec![AgentTrackInput {
        id: "1440857781".to_string(),
        catalog_id: Some("1440857781".to_string()),
        name: "七里香".to_string(),
        artist_name: "周杰伦".to_string(),
        album_name: "七里香".to_string(),
        duration_sec: 299.0,
        ..Default::default()
    }];
    let merged = merge_hybrid_tracks(&cloud_tracks, &ledger, Some("p.hybrid_01"));
    assert_eq!(merged.len(), 3, "hybrid playlist must show 1 AM + 2 pending tracks");
    assert!(merged[1].audio_traits.iter().any(|t| t == "am-pending-sync"));
    assert!(merged[2].audio_traits.iter().any(|t| t == "am-pending-sync"));

    let mut cloud_after = cloud_tracks.clone();
    cloud_after.push(AgentTrackInput {
        id: "i.cloud_999".to_string(),
        name: "晴天".to_string(),
        artist_name: "周杰伦".to_string(),
        duration_sec: 269.0,
        ..Default::default()
    });
    let merged_after = merge_hybrid_tracks(&cloud_after, &ledger, Some("p.hybrid_01"));
    assert_eq!(merged_after.len(), 3, "already-synced cloud track must never duplicate");

    // 4. UI Hybrid Playlist + Sync Button + Sidebar Red Dot + Downloads Sync Library Button + Playback
    let mut ui = AppUi::new(0);
    ui.settings = AppSettings::default();
    ui.settings.playback_backend = PlaybackBackend::AppleMusicNative;
    ui.settings.user_token = "demo_tok".to_string();
    ui.am_pending_sync = ledger;
    ui.sidebar_playlists = vec![MediaCardItem {
        id: "p.hybrid_01".to_string(),
        kind: "library-playlists".to_string(),
        title: "华语混合精选".to_string(),
        subtitle: "播放列表".to_string(),
        description: String::new(),
        artwork_url: None,
        badge: None,
        track_input: None,
    }];
    ui.detail_data = Some(ContainerDetailData {
        id: "p.hybrid_01".to_string(),
        kind: "library-playlists".to_string(),
        title: "华语混合精选".to_string(),
        subtitle: "混合播放列表 · 含网易云/本地待同步曲目".to_string(),
        description: String::new(),
        artwork_url: None,
        motion_video_url: None,
        tracks: cloud_tracks,
        related_albums: Vec::new(),
        release_sections: Vec::new(),
    });
    assert_eq!(ui.pending_am_sync_count(), 2);
    assert_eq!(ui.pending_sync_count_for_playlist("p.hybrid_01"), 2);
    assert_eq!(ui.detail_tracks_with_hybrid().len(), 3);

    // Clicking NetEase pending track (index 1) inside hybrid AM playlist routes cleanly to NetEase
    // AND activates unified hybrid queue containing ALL 3 tracks (never slicing away AM or Local tracks)!
    ui.execute_action(UiAction::PlayTrackList {
        source: TrackListSource::DetailTracks,
        index: 1,
    });
    assert_eq!(ui.effective_playing_backend(), PlaybackBackend::NetEase);
    assert_eq!(ui.smtc.title, "晴天");
    assert!(ui.hybrid_queue_active);
    assert_eq!(ui.hybrid_queue.len(), 3);
    assert_eq!(ui.hybrid_queue_index, 1);

    // Clicking Apple Music track (index 0) inside hybrid AM playlist switches cleanly back to AM!
    ui.execute_action(UiAction::PlayTrackList {
        source: TrackListSource::DetailTracks,
        index: 0,
    });
    assert_eq!(ui.effective_playing_backend(), PlaybackBackend::AppleMusicNative);
    assert_eq!(ui.smtc.title, "七里香");
    assert!(ui.hybrid_queue_active);
    assert_eq!(ui.hybrid_queue_index, 0);

    // Render both Hybrid Playlist Detail page & Downloads page via headless Direct2D!
    let hwnd: HWND = unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW,
            w!("STATIC"),
            w!("AMLightHybridSyncQA"),
            WS_POPUP,
            -32000,
            -32000,
            1240,
            820,
            None,
            None,
            None,
            None,
        )
        .expect("CreateWindowExW")
    };
    {
        let mut r = D2DRenderer::new(hwnd, 1240, 820, 1.0).expect("D2DRenderer::new");

        ui.route = PageRoute::ContainerDetail {
            kind: "library-playlists".to_string(),
            id: "p.hybrid_01".to_string(),
            title_hint: "华语混合精选".to_string(),
        };
        ui.route_trans = 1.0;
        ui.step_and_render_ex(&mut r, 1.0 / 60.0, false);
        let pl_png = std::env::temp_dir().join("amlight_qa_hybrid_playlist.png");
        r.pending_capture_path = Some(pl_png.clone());
        ui.step_and_render_ex(&mut r, 1.0 / 60.0, false);
        assert_eq!(r.total_d2d_end_draw_errors(), 0);
        assert!(
            ui.hit_regions.iter().any(|h| matches!(
                &h.action,
                UiAction::SyncAmLibraryAndVerify { playlist_id: Some(pid) } if pid == "p.hybrid_01"
            )),
            "Hybrid playlist page MUST display playlist-scoped Sync button"
        );
        assert!(std::fs::read(&pl_png).unwrap_or_default().len() > 15_000);
        let _ = std::fs::remove_file(&pl_png);

        ui.route = PageRoute::LibDownloads;
        ui.route_trans = 1.0;
        ui.am_sync_last_report = Some((
            "同步部分完成：云端已验证 0 首，本地已入库待云端确认 1 首，未确认 1 首".to_string(),
            false,
        ));
        ui.step_and_render_ex(&mut r, 1.0 / 60.0, false);
        let dl_png = std::env::temp_dir().join("amlight_qa_downloads_sync.png");
        r.pending_capture_path = Some(dl_png.clone());
        ui.step_and_render_ex(&mut r, 1.0 / 60.0, false);
        assert_eq!(r.total_d2d_end_draw_errors(), 0);
        assert!(
            ui.hit_regions.iter().any(|h| matches!(
                &h.action,
                UiAction::SyncAmLibraryAndVerify { playlist_id: None }
            )),
            "Downloads page MUST display Sync Library button"
        );
        assert!(
            ui.hit_regions
                .iter()
                .any(|h| matches!(&h.action, UiAction::RetrySyncSinglePendingTrack(_))),
            "Downloads page MUST expose per-row Retry button"
        );
        assert!(
            ui.hit_regions
                .iter()
                .any(|h| matches!(&h.action, UiAction::DeletePendingSyncEntry(_))),
            "Downloads page MUST expose per-row Delete button"
        );
        assert!(std::fs::read(&dl_png).unwrap_or_default().len() > 15_000);
        let _ = std::fs::remove_file(&dl_png);
    }
    unsafe {
        let _ = DestroyWindow(hwnd);
    }

    ui.playing_backend = None;
    ui.switch_playback_backend(PlaybackBackend::AppleMusicNative);
    am_light_lib::app_ui::set_active_playing_backend(PlaybackBackend::AppleMusicNative);
}

#[test]
fn test_hybrid_queue_unified_playback_next_prev_shuffle_and_eof_advance() {
    use am_light_lib::am_agent::AgentTrackInput;
    use am_light_lib::am_import::{
        make_pending_entry_key, AmPendingSyncEntry, AmSyncVerifyStatus,
    };
    use am_light_lib::app_ui::{
        AppSettings, AppUi, ContainerDetailData, TrackListSource, UiAction,
    };
    use am_light_lib::backends::PlaybackBackend;
    use am_light_lib::smtc::SmtcState;

    let mut ui = AppUi::new(0);
    ui.settings = AppSettings::default();
    ui.settings.playback_backend = PlaybackBackend::AppleMusicNative;
    ui.playing_backend = None;

    // Build a mixed hybrid playlist with: [0] AM catalog, [1] NetEase pending, [2] QQ pending
    let key_ne = make_pending_entry_key("NE Artist", "NE Track");
    let key_qq = make_pending_entry_key("QQ Artist", "QQ Track");
    ui.am_pending_sync = vec![
        AmPendingSyncEntry {
            id: key_ne,
            title: "NE Track".to_string(),
            artist: "NE Artist".to_string(),
            album: "NE Alb".to_string(),
            duration_sec: 200.0,
            artwork_url: None,
            staged_path: String::new(),
            source_track_id: "ne:77001".to_string(),
            source_platform: "网易云音乐".to_string(),
            output_format: "ALAC (.m4a)".to_string(),
            target_playlists: vec![("p.mix1".to_string(), "Mixed".to_string())],
            linked_playlist_ids: Vec::new(),
            added_at_unix: 10,
            status: AmSyncVerifyStatus::PendingLocal,
            synced_lib_id: None,
            auto_add_filename: String::new(),
            pre_sync_existing_ids: Vec::new(),
            last_error: String::new(),
        },
        AmPendingSyncEntry {
            id: key_qq,
            title: "QQ Track".to_string(),
            artist: "QQ Artist".to_string(),
            album: "QQ Alb".to_string(),
            duration_sec: 190.0,
            artwork_url: None,
            staged_path: String::new(),
            source_track_id: "qq:00qq99".to_string(),
            source_platform: "QQ 音乐".to_string(),
            output_format: "ALAC (.m4a)".to_string(),
            target_playlists: vec![("p.mix1".to_string(), "Mixed".to_string())],
            linked_playlist_ids: Vec::new(),
            added_at_unix: 20,
            status: AmSyncVerifyStatus::PendingLocal,
            synced_lib_id: None,
            auto_add_filename: String::new(),
            pre_sync_existing_ids: Vec::new(),
            last_error: String::new(),
        },
    ];
    ui.detail_data = Some(ContainerDetailData {
        id: "p.mix1".to_string(),
        kind: "library-playlists".to_string(),
        title: "Mixed".to_string(),
        subtitle: "Playlist".to_string(),
        description: String::new(),
        artwork_url: None,
        motion_video_url: None,
        tracks: vec![AgentTrackInput {
            id: "1440857781".to_string(),
            catalog_id: Some("1440857781".to_string()),
            name: "AM Track".to_string(),
            artist_name: "AM Artist".to_string(),
            duration_sec: 240.0,
            ..Default::default()
        }],
        related_albums: Vec::new(),
        release_sections: Vec::new(),
    });

    // Start playback from index 0 (AM) — unified queue preserves all 3 mixed-source tracks!
    ui.execute_action(UiAction::PlayDetailTracks {
        start_index: 0,
        shuffle: false,
    });
    assert!(ui.hybrid_queue_active);
    assert_eq!(ui.hybrid_queue.len(), 3);
    assert_eq!(ui.hybrid_queue_index, 0);
    assert_eq!(ui.effective_playing_backend(), PlaybackBackend::AppleMusicNative);
    assert_eq!(ui.smtc.title, "AM Track");

    // Next -> transitions seamlessly across engines from Apple Music to NetEase!
    ui.execute_action(UiAction::NextTrack);
    assert_eq!(ui.hybrid_queue_index, 1);
    assert_eq!(ui.effective_playing_backend(), PlaybackBackend::NetEase);
    assert_eq!(ui.smtc.title, "NE Track");

    // Next -> transitions seamlessly from NetEase to QQ Music!
    ui.execute_action(UiAction::NextTrack);
    assert_eq!(ui.hybrid_queue_index, 2);
    assert_eq!(ui.effective_playing_backend(), PlaybackBackend::QQMusic);
    assert_eq!(ui.smtc.title, "QQ Track");

    // Prev -> goes back to NetEase!
    ui.execute_action(UiAction::PrevTrack);
    assert_eq!(ui.hybrid_queue_index, 1);
    assert_eq!(ui.effective_playing_backend(), PlaybackBackend::NetEase);
    assert_eq!(ui.smtc.title, "NE Track");

    // Simulate NetEase track playing to 199.5s (clearing optimistic buffering) then hitting natural EOF
    // -> hybrid queue must seamlessly auto-advance across engines to index 2 (QQ Track)!
    ui.on_playback_state_changed(SmtcState {
        active: true,
        status: "Playing".to_string(),
        title: "NE Track".to_string(),
        artist: "NE Artist".to_string(),
        duration_sec: 200.0,
        position_sec: 199.5,
        backend_mode: "netease".to_string(),
        adam_id: Some("ne:77001".to_string()),
        ..Default::default()
    });
    assert!(!ui.playback_loading);
    ui.on_playback_state_changed(SmtcState {
        active: true,
        status: "Paused".to_string(),
        title: "NE Track".to_string(),
        artist: "NE Artist".to_string(),
        duration_sec: 200.0,
        position_sec: 200.0,
        backend_mode: "netease".to_string(),
        adam_id: Some("ne:77001".to_string()),
        ..Default::default()
    });
    assert_eq!(ui.hybrid_queue_index, 2);
    assert_eq!(ui.effective_playing_backend(), PlaybackBackend::QQMusic);
    assert_eq!(ui.smtc.title, "QQ Track");

    // Shuffle keeps all 3 mixed tracks (never slices!)
    ui.execute_action(UiAction::PlayDetailTracks {
        start_index: 0,
        shuffle: true,
    });
    assert!(ui.hybrid_queue_active);
    assert_eq!(ui.hybrid_queue.len(), 3);

    // Playing a single-source track list deactivates hybrid_queue_active cleanly
    ui.search_songs = vec![AgentTrackInput {
        id: "1440857781".to_string(),
        catalog_id: Some("1440857781".to_string()),
        name: "Pure AM".to_string(),
        artist_name: "AM Artist".to_string(),
        ..Default::default()
    }];
    ui.execute_action(UiAction::PlayTrackList {
        source: TrackListSource::SearchSongs,
        index: 0,
    });
    assert!(!ui.hybrid_queue_active);

    ui.playing_backend = None;
    am_light_lib::app_ui::set_active_playing_backend(PlaybackBackend::AppleMusicNative);
}

#[test]
fn test_swr_cache_invalidation_and_passive_reconciliation_clears_ghost_dots() {
    use am_light_lib::am_agent::AgentTrackInput;
    use am_light_lib::am_import::{
        make_pending_entry_key, AmPendingSyncEntry, AmSyncVerifyStatus,
    };
    use am_light_lib::app_ui::{AppSettings, AppUi, ContainerDetailData, PageRoute};
    use am_light_lib::backends::PlaybackBackend;

    let mut ui = AppUi::new(0);
    ui.settings = AppSettings::default();
    ui.settings.playback_backend = PlaybackBackend::AppleMusicNative;

    let key = make_pending_entry_key("周杰伦", "晴天");
    ui.am_pending_sync = vec![AmPendingSyncEntry {
        id: key.clone(),
        title: "晴天".to_string(),
        artist: "周杰伦".to_string(),
        album: "叶惠美".to_string(),
        duration_sec: 269.0,
        artwork_url: None,
        staged_path: String::new(),
        source_track_id: "ne:186016".to_string(),
        source_platform: "网易云音乐".to_string(),
        output_format: "ALAC (.m4a)".to_string(),
        target_playlists: vec![("p.pl_reconcile".to_string(), "周杰伦精选".to_string())],
        linked_playlist_ids: Vec::new(),
        added_at_unix: 100,
        status: AmSyncVerifyStatus::LocalIngestedAwaitingCloud,
        synced_lib_id: None,
        auto_add_filename: String::new(),
        pre_sync_existing_ids: Vec::new(),
        last_error: String::new(),
    }];
    assert_eq!(ui.pending_sync_count_for_playlist("p.pl_reconcile"), 1);

    // Put a stale cached detail entry into SWR memory cache and invalidate it
    let stale_detail = ContainerDetailData {
        id: "p.pl_reconcile".to_string(),
        kind: "library-playlists".to_string(),
        title: "周杰伦精选".to_string(),
        subtitle: "播放列表".to_string(),
        description: String::new(),
        artwork_url: None,
        motion_video_url: None,
        tracks: Vec::new(),
        related_albums: Vec::new(),
        release_sections: Vec::new(),
    };
    ui.settings.page_cache_enabled = true;
    ui.put_detail_mem_cache(
        PlaybackBackend::AppleMusicNative,
        "library-playlists",
        "p.pl_reconcile",
        stale_detail,
    );
    assert!(
        ui.get_detail_mem_cache("library-playlists", "p.pl_reconcile").is_some(),
        "cache entry must exist prior to invalidation"
    );
    ui.invalidate_am_library_caches(&["p.pl_reconcile".to_string()], true);
    assert!(
        ui.get_detail_mem_cache("library-playlists", "p.pl_reconcile").is_none(),
        "invalidate_am_library_caches must evict affected playlist from detail_mem_cache"
    );

    // Passive reconciliation: when fresh cloud playlist detail loads containing "晴天" by "周杰伦",
    // the pending entry auto-reconciles to VerifiedSynced and red dot count drops to 0!
    ui.route = PageRoute::ContainerDetail {
        kind: "library-playlists".to_string(),
        id: "p.pl_reconcile".to_string(),
        title_hint: "周杰伦精选".to_string(),
    };
    let fresh_cloud_detail = ContainerDetailData {
        id: "p.pl_reconcile".to_string(),
        kind: "library-playlists".to_string(),
        title: "周杰伦精选".to_string(),
        subtitle: "播放列表".to_string(),
        description: String::new(),
        artwork_url: None,
        motion_video_url: None,
        tracks: vec![AgentTrackInput {
            id: "i.cloud_sunny_day".to_string(),
            name: "晴天".to_string(),
            artist_name: "周杰伦".to_string(),
            album_name: "叶惠美".to_string(),
            duration_sec: 269.0,
            ..Default::default()
        }],
        related_albums: Vec::new(),
        release_sections: Vec::new(),
    };
    ui.apply_loaded_container_detail(fresh_cloud_detail);
    assert_eq!(
        ui.pending_sync_count_for_playlist("p.pl_reconcile"),
        0,
        "passive reconciliation must clear ghost red dot once track appears in cloud playlist"
    );
    assert!(
        ui.am_pending_sync.is_empty()
            || ui
                .am_pending_sync
                .iter()
                .all(|e| e.status == AmSyncVerifyStatus::VerifiedSynced),
        "reconciled pending entry must be cleared or marked VerifiedSynced"
    );
}

#[test]
fn test_scoped_dropped_audio_files_local_vs_apple_music_and_cancel_sync() {
    use am_light_lib::am_import::{
        make_pending_entry_key, AmPendingSyncEntry, AmSyncVerifyStatus,
    };
    use am_light_lib::app_ui::{AppSettings, AppUi, UiAction};
    use am_light_lib::backends::PlaybackBackend;

    let tmp = std::env::temp_dir().join(format!(
        "amlight_drop_scope_test_{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();
    let wav_path = tmp.join("LocalDrop - TestChime.wav");
    // Write a tiny valid 44-byte WAV header + 16 zero PCM bytes
    let mut wav = Vec::new();
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36u32 + 16).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
    wav.extend_from_slice(&2u16.to_le_bytes()); // stereo
    wav.extend_from_slice(&44100u32.to_le_bytes());
    wav.extend_from_slice(&(44100u32 * 4).to_le_bytes());
    wav.extend_from_slice(&4u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&[0u8; 16]);
    std::fs::write(&wav_path, &wav).unwrap();

    // 1. In PlaybackBackend::Local, dropping local audio files MUST play locally, NEVER hijack into AM upload!
    let mut ui = AppUi::new(0);
    ui.settings = AppSettings::default();
    ui.settings.playback_backend = PlaybackBackend::Local;
    ui.am_pending_sync.clear();
    ui.handle_dropped_audio_files(vec![wav_path.clone()]);
    assert!(
        !ui.local_am_upload_running,
        "Local backend drop must NOT start AM Library upload"
    );
    assert!(
        ui.am_pending_sync.is_empty(),
        "Local backend drop must NOT add pending AM sync entries"
    );
    assert_eq!(
        ui.effective_playing_backend(),
        PlaybackBackend::Local,
        "Local backend drop must play immediately via Local engine"
    );

    // 2. CancelAmLibrarySync cleanly cancels in-flight sync and restores Syncing entries to PendingLocal!
    ui.am_sync_running = true;
    ui.am_pending_sync = vec![AmPendingSyncEntry {
        id: make_pending_entry_key("Artist", "Track"),
        title: "Track".to_string(),
        artist: "Artist".to_string(),
        album: String::new(),
        duration_sec: 120.0,
        artwork_url: None,
        staged_path: String::new(),
        source_track_id: "ne:999".to_string(),
        source_platform: "网易云音乐".to_string(),
        output_format: "ALAC (.m4a)".to_string(),
        target_playlists: Vec::new(),
        linked_playlist_ids: Vec::new(),
        added_at_unix: 100,
        status: AmSyncVerifyStatus::Syncing,
        synced_lib_id: None,
        auto_add_filename: String::new(),
        pre_sync_existing_ids: Vec::new(),
        last_error: String::new(),
    }];
    ui.execute_action(UiAction::CancelAmLibrarySync);
    assert!(!ui.am_sync_running);
    assert_eq!(ui.am_pending_sync[0].status, AmSyncVerifyStatus::PendingLocal);
    assert!(ui.am_sync_status_text.is_none());

    // 3. `AmSyncVerifyFinished` defensively resets any entry left in `Syncing` back to `PendingLocal`
    ui.am_sync_running = true;
    ui.am_pending_sync[0].status = AmSyncVerifyStatus::Syncing;
    let _ = ui.tx.send(am_light_lib::app_ui::AsyncMsg::AmSyncVerifyFinished {
        verified_count: 0,
        local_only_count: 0,
        failed_count: 1,
        playlist_linked_count: 0,
        playlist_id: None,
        affected_playlist_ids: Vec::new(),
        summary: "✗ Token expired".to_string(),
        is_err: true,
    });
    {
        use am_light_lib::d2d_renderer::D2DRenderer;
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
                w!("AMLightSyncFinishedQA"),
                WS_POPUP,
                -32000,
                -32000,
                640,
                480,
                None,
                None,
                None,
                None,
            )
            .expect("CreateWindowExW")
        };
        {
            let mut r = D2DRenderer::new(hwnd, 640, 480, 1.0).expect("D2DRenderer::new");
            ui.drain_messages(&mut r);
        }
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
    }
    assert!(!ui.am_sync_running);
    assert_eq!(
        ui.am_pending_sync[0].status,
        AmSyncVerifyStatus::PendingLocal,
        "AmSyncVerifyFinished must never leave any entry stranded in Syncing"
    );

    let _ = std::fs::remove_dir_all(&tmp);
    ui.playing_backend = None;
    am_light_lib::app_ui::set_active_playing_backend(PlaybackBackend::AppleMusicNative);
}

fn build_minimal_valid_flac_with_vorbis_and_cover(
    title: &str,
    artist: &str,
    album: &str,
    png_bytes: &[u8],
) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(b"fLaC");

    out.extend_from_slice(&[0x00, 0x00, 0x00, 34]);
    let mut si = [0u8; 34];
    si[0..2].copy_from_slice(&4096u16.to_be_bytes());
    si[2..4].copy_from_slice(&4096u16.to_be_bytes());
    let sr: u32 = 44_100;
    let ch_m1: u32 = 1;
    let bps_m1: u32 = 15;
    let total_samples: u64 = 4096;
    si[10] = ((sr >> 12) & 0xFF) as u8;
    si[11] = ((sr >> 4) & 0xFF) as u8;
    si[12] = (((sr & 0x0F) << 4) | ((ch_m1 & 0x07) << 1) | ((bps_m1 >> 4) & 0x01)) as u8;
    si[13] = (((bps_m1 & 0x0F) << 4) | (((total_samples >> 32) & 0x0F) as u32)) as u8;
    si[14..18].copy_from_slice(&(total_samples as u32).to_be_bytes());
    out.extend_from_slice(&si);

    let mut vc = Vec::new();
    let vendor = b"AM-Light-Test";
    vc.extend_from_slice(&(vendor.len() as u32).to_le_bytes());
    vc.extend_from_slice(vendor);
    let tags = [
        format!("TITLE={title}"),
        format!("ARTIST={artist}"),
        format!("ALBUM={album}"),
    ];
    vc.extend_from_slice(&(tags.len() as u32).to_le_bytes());
    for t in &tags {
        vc.extend_from_slice(&(t.len() as u32).to_le_bytes());
        vc.extend_from_slice(t.as_bytes());
    }
    let vc_len = vc.len() as u32;
    out.push(0x04);
    out.push(((vc_len >> 16) & 0xFF) as u8);
    out.push(((vc_len >> 8) & 0xFF) as u8);
    out.push((vc_len & 0xFF) as u8);
    out.extend_from_slice(&vc);

    let mut pic = Vec::new();
    pic.extend_from_slice(&3u32.to_be_bytes());
    let mime = b"image/png";
    pic.extend_from_slice(&(mime.len() as u32).to_be_bytes());
    pic.extend_from_slice(mime);
    pic.extend_from_slice(&0u32.to_be_bytes());
    pic.extend_from_slice(&1u32.to_be_bytes());
    pic.extend_from_slice(&1u32.to_be_bytes());
    pic.extend_from_slice(&24u32.to_be_bytes());
    pic.extend_from_slice(&0u32.to_be_bytes());
    pic.extend_from_slice(&(png_bytes.len() as u32).to_be_bytes());
    pic.extend_from_slice(png_bytes);
    let pic_len = pic.len() as u32;
    out.push(0x86);
    out.push(((pic_len >> 16) & 0xFF) as u8);
    out.push(((pic_len >> 8) & 0xFF) as u8);
    out.push((pic_len & 0xFF) as u8);
    out.extend_from_slice(&pic);

    let hdr = [0xFFu8, 0xF8, 0xC9, 0x18, 0x00];
    let mut crc8 = 0u8;
    for &b in &hdr {
        crc8 ^= b;
        for _ in 0..8 {
            crc8 = if (crc8 & 0x80) != 0 { (crc8 << 1) ^ 0x07 } else { crc8 << 1 };
        }
    }
    let mut frame = Vec::new();
    frame.extend_from_slice(&hdr);
    frame.push(crc8);
    frame.extend_from_slice(&[0x00, 0x00, 0x00]);
    frame.extend_from_slice(&[0x00, 0x00, 0x00]);
    let mut crc16 = 0u16;
    for &b in &frame {
        crc16 ^= (b as u16) << 8;
        for _ in 0..8 {
            crc16 = if (crc16 & 0x8000) != 0 { (crc16 << 1) ^ 0x8005 } else { crc16 << 1 };
        }
    }
    frame.extend_from_slice(&crc16.to_be_bytes());
    out.extend_from_slice(&frame);
    out
}
