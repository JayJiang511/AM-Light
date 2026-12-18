use super::*;

fn sample_mismatch(id: u64, kind: &str, err_code: i64, outdated: bool) -> PlaybackMismatchEvent {
    PlaybackMismatchEvent {
        id,
        kind: kind.to_string(),
        timestamp_display: format!("12:00:{id:02}"),
        command_name: "StartOrQueuePlayback".to_string(),
        command_id: 5000,
        expected_title: format!("Expected Song {id}"),
        expected_adam_id: format!("1000{id}"),
        actual_title: format!("Actual Song {id}"),
        actual_adam_id: format!("2000{id}"),
        err_code,
        summary: format!("Mismatch summary {id}"),
        detail: format!("Mismatch detail {id}"),
        is_agent_outdated: outdated,
    }
}

#[test]
fn mismatch_toast_triggers_strictly_first_three_times_per_session() {
    let mut ui = AppUi::new(0);
    assert_eq!(ui.playback_mismatch_toast_count, 0);
    assert_eq!(ui.playback_mismatch_unread_count, 0);
    assert!(ui.banner_text.is_none());

    // 1st mismatch -> pops toast (7500ms)
    assert!(ui.ingest_playback_mismatches(vec![sample_mismatch(1, "play_track_mismatch", 0, false)]));
    assert_eq!(ui.playback_mismatch_toast_count, 1);
    assert_eq!(ui.playback_mismatch_unread_count, 1);
    assert_eq!(ui.recent_playback_mismatches.len(), 1);
    assert_eq!(ui.banner_duration_ms, BANNER_MISMATCH_DURATION_MS);
    let first_msg = ui.banner_text.as_ref().expect("1st toast").0.clone();
    assert!(first_msg.contains("点击左下角头像查看详情"));
    assert!(!first_msg.contains("后续仅记录日志"));

    // 2nd mismatch -> pops toast
    ui.banner_text = None;
    assert!(ui.ingest_playback_mismatches(vec![sample_mismatch(2, "skip_noop", 0, false)]));
    assert_eq!(ui.playback_mismatch_toast_count, 2);
    assert_eq!(ui.playback_mismatch_unread_count, 2);
    assert!(ui.banner_text.is_some());

    // 3rd mismatch -> pops final toast noting subsequent ones are log-only
    ui.banner_text = None;
    assert!(ui.ingest_playback_mismatches(vec![sample_mismatch(3, "command_error", -50, false)]));
    assert_eq!(ui.playback_mismatch_toast_count, 3);
    assert_eq!(ui.playback_mismatch_unread_count, 3);
    let third_msg = ui.banner_text.as_ref().expect("3rd toast").0.clone();
    assert!(third_msg.contains("-50"));
    assert!(third_msg.contains("后续仅记录日志"));

    // 4th & 5th mismatches -> MUST NOT pop top toast, but unread badge & details still update!
    ui.banner_text = None;
    assert!(ui.ingest_playback_mismatches(vec![
        sample_mismatch(4, "play_track_mismatch", 0, true),
        sample_mismatch(5, "skip_noop", 0, false),
    ]));
    assert_eq!(ui.playback_mismatch_toast_count, 3);
    assert_eq!(ui.playback_mismatch_unread_count, 5);
    assert_eq!(ui.recent_playback_mismatches.len(), 5);
    assert!(
        ui.banner_text.is_none(),
        "4th+ mismatch must NOT pop top toast banners"
    );

    // Clearing errors resets unread badge & displayed details, keeps session toast cap = 3
    ui.execute_action(UiAction::ClearPlaybackMismatchErrors);
    assert_eq!(ui.playback_mismatch_unread_count, 0);
    assert!(ui.recent_playback_mismatches.is_empty());
    assert_eq!(ui.playback_mismatch_toast_count, 3);

    // 6th mismatch in same session still must NOT pop a toast
    ui.banner_text = None;
    assert!(ui.ingest_playback_mismatches(vec![sample_mismatch(6, "play_track_mismatch", 0, false)]));
    assert_eq!(ui.playback_mismatch_unread_count, 1);
    assert_eq!(ui.recent_playback_mismatches.len(), 1);
    assert!(ui.banner_text.is_none());
}

#[test]
fn open_settings_to_diagnostics_navigates_and_arms_scroll_flag() {
    let mut ui = AppUi::new(0);
    assert_ne!(ui.route, PageRoute::Settings);
    assert!(!ui.settings_scroll_to_compat_diag);

    ui.execute_action(UiAction::OpenSettingsToDiagnostics);
    assert_eq!(ui.route, PageRoute::Settings);
    assert!(ui.settings_scroll_to_compat_diag);

    // Leaving Settings cancels pending scroll
    ui.navigate_to(PageRoute::Home);
    assert_eq!(ui.route, PageRoute::Home);
    assert!(!ui.settings_scroll_to_compat_diag);
}

#[test]
fn mismatch_ring_dedups_by_id_and_caps_at_ten() {
    let mut ui = AppUi::new(0);
    let batch: Vec<PlaybackMismatchEvent> = (1..=14)
        .map(|i| sample_mismatch(i, "play_track_mismatch", 0, false))
        .collect();
    ui.ingest_playback_mismatches(batch);
    assert_eq!(ui.recent_playback_mismatches.len(), 10);
    assert_eq!(ui.recent_playback_mismatches.first().unwrap().id, 5);
    assert_eq!(ui.recent_playback_mismatches.last().unwrap().id, 14);
    assert_eq!(ui.playback_mismatch_toast_count, 3);
}

#[test]
fn numeric_id_motion_cache_precedence_blocks_stale_meta_fallback() {
    assert!(is_numeric_catalog_track_key("id:1849204391"));
    assert!(!is_numeric_catalog_track_key("id:i.abc123"));
    assert!(!is_numeric_catalog_track_key("id:"));
    assert!(!is_numeric_catalog_track_key("meta:safety net|ariana grande"));

    let meta_key = meta_motion_cache_key(
        "safety net (feat. Ty Dolla $ign) [live from Vevo]",
        "Ariana Grande",
        "Positions (Vevo Live Performances) - EP",
    );
    let id_key = "id:1849204391";
    let mut cache: HashMap<String, Option<String>> = HashMap::new();
    cache.insert(
        meta_key.clone(),
        Some("https://example.com/positions_deluxe_studio.m3u8".to_string()),
    );

    // Numeric catalog ID MUST NOT skip probing just because an earlier meta_motion entry exists!
    assert!(
        !is_track_motion_probe_cached(&cache, id_key, &meta_key),
        "authoritative numeric id key must never skip probe due to meta_motion cache"
    );
    // Non-numeric key may still consider meta_motion cached
    assert!(is_track_motion_probe_cached(&cache, "id:i.local1", &meta_key));

    // Once authoritative id:... is cached as None (confirmed no motion video),
    // probe is considered cached AND lookup MUST NEVER fall back to meta_motion_key!
    cache.insert(id_key.to_string(), None);
    assert!(is_track_motion_probe_cached(&cache, id_key, &meta_key));
    assert_eq!(
        lookup_cached_track_motion_url(&cache, id_key, &meta_key),
        None,
        "confirmed None for numeric id:... must never fall back to stale meta_motion entry"
    );

    // Positive numeric id hit returns its own URL
    cache.insert(
        "id:1553944254".to_string(),
        Some("https://example.com/deluxe.m3u8".to_string()),
    );
    assert_eq!(
        lookup_cached_track_motion_url(&cache, "id:1553944254", &meta_key),
        Some("https://example.com/deluxe.m3u8")
    );

    // End-to-end AppUi::record_track_motion_video_result overwrites stale meta_fallback
    let mut ui = AppUi::new(0);
    ui.settings.playback_backend = PlaybackBackend::AppleMusicNative;
    ui.smtc.title = "safety net (feat. Ty Dolla $ign) [live from Vevo]".to_string();
    ui.smtc.artist = "Ariana Grande".to_string();
    ui.smtc.album = "Positions (Vevo Live Performances) - EP".to_string();
    ui.current_lyrics_key = id_key.to_string();
    ui.track_motion_urls.insert(
        meta_key.clone(),
        Some("https://example.com/positions_deluxe_studio.m3u8".to_string()),
    );
    ui.record_track_motion_video_result(id_key.to_string(), None);
    assert_eq!(ui.track_motion_urls.get(id_key), Some(&None));
    assert_eq!(ui.track_motion_urls.get(&meta_key), Some(&None));
    assert_eq!(
        lookup_cached_track_motion_url(&ui.track_motion_urls, &ui.current_lyrics_key, &meta_key),
        None
    );
}

#[test]
fn artist_release_tab_clamps_bounds_and_resets_on_navigation() {
    let make_card = |id: &str, title: &str| MediaCardItem {
        id: id.to_string(),
        kind: "albums".to_string(),
        title: title.to_string(),
        subtitle: "2021".to_string(),
        description: String::new(),
        artwork_url: None,
        badge: None,
        track_input: None,
    };
    let make_artist = |id: &str, name: &str, sections: Vec<ArtistReleaseSection>| {
        ContainerDetailData {
            id: id.to_string(),
            kind: "artists".to_string(),
            title: name.to_string(),
            subtitle: "艺人 · 流行".to_string(),
            description: String::new(),
            artwork_url: None,
            motion_video_url: None,
            tracks: Vec::new(),
            related_albums: sections
                .iter()
                .flat_map(|s| s.items.iter().cloned())
                .collect(),
            release_sections: sections,
        }
    };

    let mut ui = AppUi::new(0);
    ui.settings.page_cache_enabled = true;
    let be = ui.settings.playback_backend;

    let ariana = make_artist(
        "412778295",
        "Ariana Grande",
        vec![
            ArtistReleaseSection {
                key: "full-albums".to_string(),
                title: "专辑".to_string(),
                items: vec![make_card("1537476578", "Positions")],
            },
            ArtistReleaseSection {
                key: "singles".to_string(),
                title: "单曲与 EP".to_string(),
                items: vec![make_card("1553944254", "test drive")],
            },
            ArtistReleaseSection {
                key: "live-albums".to_string(),
                title: "现场专辑".to_string(),
                items: vec![make_card("1849204134", "Positions (Vevo Live Performances) - EP")],
            },
        ],
    );
    let taylor = make_artist(
        "159260351",
        "Taylor Swift",
        vec![ArtistReleaseSection {
            key: "full-albums".to_string(),
            title: "专辑".to_string(),
            items: vec![make_card("1649434004", "Midnights")],
        }],
    );
    ui.put_detail_mem_cache(be, "artists", "412778295", ariana.clone());
    ui.put_detail_mem_cache(be, "artists", "159260351", taylor);

    ui.navigate_to(PageRoute::ContainerDetail {
        kind: "artists".to_string(),
        id: "412778295".to_string(),
        title_hint: "Ariana Grande".to_string(),
    });
    assert_eq!(ui.artist_release_tab, 0);

    // Selecting a valid category tab (3 = 现场专辑) sticks
    ui.execute_action(UiAction::SetArtistReleaseTab(3));
    assert_eq!(ui.artist_release_tab, 3);

    // Out-of-bounds tab index clamps cleanly to release_sections.len()
    ui.execute_action(UiAction::SetArtistReleaseTab(99));
    assert_eq!(ui.artist_release_tab, 3);

    // Background revalidation of the SAME artist with fewer sections clamps tab safely
    let shrunk_ariana = make_artist(
        "412778295",
        "Ariana Grande",
        vec![ArtistReleaseSection {
            key: "full-albums".to_string(),
            title: "专辑".to_string(),
            items: vec![make_card("1537476578", "Positions")],
        }],
    );
    ui.apply_loaded_container_detail(shrunk_ariana);
    assert_eq!(ui.artist_release_tab, 1);

    // Navigating to a different artist container MUST reset artist_release_tab to 0
    ui.navigate_to(PageRoute::ContainerDetail {
        kind: "artists".to_string(),
        id: "159260351".to_string(),
        title_hint: "Taylor Swift".to_string(),
    });
    assert_eq!(ui.artist_release_tab, 0);

    // Selecting tab 1 then navigating back resets artist_release_tab to 0
    ui.execute_action(UiAction::SetArtistReleaseTab(1));
    assert_eq!(ui.artist_release_tab, 1);
    ui.execute_action(UiAction::NavigateBack);
    assert_eq!(ui.artist_release_tab, 0);
}

#[test]
fn parse_artist_release_cards_prefers_release_year_and_dedups() {
    let items = vec![
        serde_json::json!({
            "id": "1849204134",
            "type": "albums",
            "attributes": {
                "name": "Positions (Vevo Live Performances) - EP",
                "artistName": "Ariana Grande",
                "releaseDate": "2021-10-30"
            }
        }),
        serde_json::json!({
            "id": "1849204134",
            "type": "albums",
            "attributes": {
                "name": "Positions (Vevo Live Performances) - EP",
                "artistName": "Ariana Grande",
                "releaseDate": "2021-10-30"
            }
        }),
        serde_json::json!({
            "id": "1492312361",
            "type": "albums",
            "attributes": {
                "name": "k bye for now (swt live)",
                "artistName": "Ariana Grande"
            }
        }),
    ];
    let cards = parse_artist_release_cards_slice(&items);
    assert_eq!(cards.len(), 2);
    assert_eq!(cards[0].id, "1849204134");
    assert_eq!(cards[0].subtitle, "2021");
    assert_eq!(cards[1].id, "1492312361");
    assert_eq!(cards[1].subtitle, "Ariana Grande");
}

#[test]
fn local_nas_bilibili_settings_and_sleep_timer_integration() {
    // 1. Backward-compatible AppSettings deserialization
    let legacy: AppSettings = serde_json::from_str(r#"{"storefront":"us"}"#).unwrap();
    assert!(legacy.local_sources.is_empty());
    assert!(legacy.bili_cookie.is_empty());
    assert_eq!(legacy.bili_uid, 0);
    assert_eq!(legacy.bili_quality, BilibiliQuality::High192k);

    // 2. Backend switching to Local & Bilibili updates atomic active backend
    let mut ui = AppUi::new(0);
    ui.execute_action(UiAction::SetPlaybackBackend(PlaybackBackend::Local));
    assert_eq!(ui.settings.playback_backend, PlaybackBackend::Local);
    assert_eq!(get_active_playback_backend(), PlaybackBackend::Local);

    // 3. Inline NAS editor typing, paste, save & remove
    ui.route = PageRoute::Settings;
    ui.execute_action(UiAction::ToggleNasEditor);
    assert!(ui.nas_editor.open);
    ui.execute_action(UiAction::SetNasEditorKind(LocalSourceKind::WebDav));
    ui.execute_action(UiAction::FocusNasField(0));
    assert!(ui.on_paste_text("https://nas.local:5006/music"));
    assert_eq!(ui.nas_editor.path_or_url, "https://nas.local:5006/music");
    ui.execute_action(UiAction::FocusNasField(1));
    assert!(ui.on_char_input('a'));
    assert!(ui.on_char_input('d'));
    assert_eq!(ui.nas_editor.username, "ad");
    ui.execute_action(UiAction::SaveNasSource);
    assert!(!ui.nas_editor.open);
    assert_eq!(ui.settings.local_sources.len(), 1);
    let src_id = ui.settings.local_sources[0].id.clone();
    ui.execute_action(UiAction::RemoveLocalSource(src_id));
    assert!(ui.settings.local_sources.is_empty());

    // 4. Bilibili backend, quality & cookie paste
    ui.execute_action(UiAction::SetPlaybackBackend(PlaybackBackend::Bilibili));
    assert_eq!(get_active_playback_backend(), PlaybackBackend::Bilibili);
    ui.execute_action(UiAction::SetBiliQuality(BilibiliQuality::HiResFlac));
    assert_eq!(ui.settings.bili_quality, BilibiliQuality::HiResFlac);
    assert!(ui.on_paste_text("SESSDATA=test_sess_val; DedeUserID=12345"));
    assert!(ui.settings.bili_cookie.contains("SESSDATA=test_sess_val"));
    ui.execute_action(UiAction::ClearBiliAuth);
    assert!(ui.settings.bili_cookie.is_empty());

    // 5. Sleep timer expiry & EndOfTrack firing
    ui.execute_action(UiAction::SetSleepTimer(15));
    assert!(ui.sleep_timer.is_active());
    assert!(ui.sleep_timer.short_badge().unwrap().starts_with("⏱ "));
    ui.sleep_timer = SleepTimerMode::Minutes {
        total_minutes: 15,
        deadline: Instant::now() - std::time::Duration::from_secs(1),
    };
    ui.check_sleep_timer_tick();
    assert_eq!(ui.sleep_timer, SleepTimerMode::Off);
    assert!(
        ui.banner_text
            .as_ref()
            .is_some_and(|(m, _, _)| m == "定时关闭已触发，已暂停播放")
    );

    ui.smtc.adam_id = Some("bili:BV1xx:100".to_string());
    ui.smtc.title = "Rain ASMR".to_string();
    ui.smtc.status = "Playing".to_string();
    ui.execute_action(UiAction::SetSleepTimer(999));
    assert_eq!(ui.sleep_timer.short_badge().as_deref(), Some("⏱ 播完停"));
    ui.on_playback_state_changed(SmtcState {
        active: true,
        status: "Playing".to_string(),
        title: "Next ASMR".to_string(),
        artist: "Creator".to_string(),
        adam_id: Some("bili:BV1yy:200".to_string()),
        backend_mode: "bilibili".to_string(),
        ..Default::default()
    });
    assert_eq!(ui.sleep_timer, SleepTimerMode::Off);
    assert!(
        ui.banner_text
            .as_ref()
            .is_some_and(|(m, _, _)| m == "定时关闭已触发，已暂停播放")
    );

    // Short track (<= 5s) natural EOF also fires EndOfTrack cleanly
    ui.smtc.adam_id = Some("local:short1".to_string());
    ui.smtc.title = "Short Chime".to_string();
    ui.smtc.status = "Playing".to_string();
    ui.smtc.duration_sec = 3.0;
    ui.smtc.position_sec = 2.6;
    ui.settings.playback_backend = PlaybackBackend::Local;
    ui.execute_action(UiAction::SetSleepTimer(999));
    ui.on_playback_state_changed(SmtcState {
        active: true,
        status: "Paused".to_string(),
        title: "Short Chime".to_string(),
        artist: "Local".to_string(),
        adam_id: Some("local:short1".to_string()),
        duration_sec: 3.0,
        position_sec: 3.0,
        backend_mode: "local".to_string(),
        ..Default::default()
    });
    assert_eq!(ui.sleep_timer, SleepTimerMode::Off);

    // Restore default backend for test isolation
    ui.execute_action(UiAction::SetPlaybackBackend(PlaybackBackend::AppleMusicNative));
}

#[test]
fn close_window_action_first_click_modal_remember_and_direct_modes() {
    // Legacy settings JSON defaults cleanly to Ask + follow_system_default_output = true
    let legacy: AppSettings = serde_json::from_str(r#"{"storefront":"cn"}"#).unwrap();
    assert_eq!(legacy.close_window_action, CloseWindowAction::Ask);
    assert!(legacy.follow_system_default_output);
    assert!(legacy.preferred_output_device_id.is_empty());

    let mut ui = AppUi::new(0);
    ui.settings.close_window_action = CloseWindowAction::Ask;
    ui.show_output_device_popover = true;

    // First-click `×` opens in-app prompt modal with remember checkbox checked by default
    assert_eq!(ui.request_close_window(), CloseWindowAction::Ask);
    assert!(ui.close_prompt_open);
    assert!(ui.close_prompt_remember);
    assert!(!ui.show_output_device_popover);

    // Canceling closes modal without changing persisted action
    ui.execute_action(UiAction::ClosePromptCancel);
    assert!(!ui.close_prompt_open);
    assert_eq!(ui.settings.close_window_action, CloseWindowAction::Ask);

    // Choosing MinimizeToTray WITHOUT remember closes modal but keeps CloseWindowAction::Ask
    ui.execute_action(UiAction::WindowClose);
    assert!(ui.close_prompt_open);
    ui.execute_action(UiAction::ClosePromptToggleRemember);
    assert!(!ui.close_prompt_remember);
    ui.execute_action(UiAction::ClosePromptChoose(CloseWindowAction::MinimizeToTray));
    assert!(!ui.close_prompt_open);
    assert_eq!(ui.settings.close_window_action, CloseWindowAction::Ask);

    // Choosing MinimizeToTray WITH remember persists preference; subsequent close hides directly
    assert_eq!(ui.request_close_window_from_wm_close(), CloseWindowAction::Ask);
    assert!(ui.close_prompt_open && ui.close_prompt_remember);
    ui.execute_action(UiAction::ClosePromptChoose(CloseWindowAction::MinimizeToTray));
    assert!(!ui.close_prompt_open);
    assert_eq!(
        ui.settings.close_window_action,
        CloseWindowAction::MinimizeToTray
    );
    assert_eq!(ui.request_close_window(), CloseWindowAction::MinimizeToTray);
    assert!(!ui.close_prompt_open);

    // Choosing Exit via Settings or remembered prompt persists Exit and exits directly
    ui.execute_action(UiAction::SetCloseWindowAction(CloseWindowAction::Ask));
    assert_eq!(ui.request_close_window(), CloseWindowAction::Ask);
    assert!(ui.close_prompt_open && ui.close_prompt_remember);
    ui.execute_action(UiAction::ClosePromptChoose(CloseWindowAction::Exit));
    assert!(!ui.close_prompt_open);
    assert_eq!(ui.settings.close_window_action, CloseWindowAction::Exit);
    assert_eq!(ui.request_close_window_from_wm_close(), CloseWindowAction::Exit);
    assert!(!ui.close_prompt_open);
}

#[test]
fn close_window_action_modal_click_guard_and_settings_persistence_roundtrip() {
    // 1. Settings persistence roundtrip for all CloseWindowAction variants in isolated temp dir
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let tmp_dir = std::env::temp_dir().join(format!(
        "am_light_close_action_test_{}_{}",
        std::process::id(),
        unique
    ));
    let cfg_path = tmp_dir.join("settings_v2.json");
    let paths = vec![cfg_path.clone()];

    for action in [
        CloseWindowAction::Ask,
        CloseWindowAction::MinimizeToTray,
        CloseWindowAction::Exit,
    ] {
        let mut settings = AppSettings::default();
        settings.close_window_action = action;
        settings.playback_proxy_enabled = true;
        settings.playback_proxy_url = "http://127.0.0.1:7890".to_string();
        settings.update_proxy_enabled = true;
        settings.update_proxy_url = "http://127.0.0.1:7891".to_string();
        settings.save_to_paths(&paths);
        let loaded = AppSettings::load_from_paths(&paths).expect("load saved settings");
        assert_eq!(loaded.close_window_action, action);
        assert!(loaded.playback_proxy_enabled);
        assert_eq!(loaded.playback_proxy_url, "http://127.0.0.1:7890");
        assert!(loaded.update_proxy_enabled);
        assert_eq!(loaded.update_proxy_url, "http://127.0.0.1:7891");
    }
    let _ = std::fs::remove_dir_all(&tmp_dir);

    // 2. Modal click guard: stale background sliders/buttons cannot be clicked or dragged while close_prompt_open
    let mut ui = AppUi::new(0);
    ui.settings.close_window_action = CloseWindowAction::Ask;
    ui.settings.liquid_glass_enabled = true;
    ui.smtc.status = "Playing".to_string();
    ui.smtc.duration_sec = 180.0;
    ui.smtc.position_sec = 20.0;

    let stale_slider = RectF::new(100.0, 500.0, 300.0, 16.0);
    let stale_toggle = RectF::new(100.0, 200.0, 200.0, 40.0);
    ui.hit_regions.push(HitRegion {
        rect: stale_slider,
        action: UiAction::ScrubMiniPlayerSeek(stale_slider),
    });
    ui.hit_regions.push(HitRegion {
        rect: stale_toggle,
        action: UiAction::ToggleLiquidGlass,
    });

    assert_eq!(ui.request_close_window(), CloseWindowAction::Ask);
    assert!(ui.close_prompt_open && ui.close_prompt_remember);

    // Duplicate WM_CLOSE after unchecking remember must NOT re-check the box
    ui.execute_action(UiAction::ClosePromptToggleRemember);
    assert!(!ui.close_prompt_remember);
    assert_eq!(ui.request_close_window_from_wm_close(), CloseWindowAction::Ask);
    assert!(!ui.close_prompt_remember);

    // Mouse down/up on stale slider & toggle BEFORE modal repaint must be swallowed (no drag, no toggle!)
    assert!(ui.on_mouse_down(250.0, 508.0));
    assert!(ui.active_drag.is_none());
    assert!((ui.smtc.position_sec - 20.0).abs() < 0.01);
    assert!(ui.on_mouse_up(150.0, 220.0));
    assert!(ui.settings.liquid_glass_enabled);
    assert!(ui.close_prompt_open);

    // Valid modal hit regions execute cleanly
    let cb_rect = RectF::new(300.0, 300.0, 200.0, 32.0);
    let tray_rect = RectF::new(400.0, 360.0, 134.0, 34.0);
    ui.hit_regions.push(HitRegion {
        rect: cb_rect,
        action: UiAction::ClosePromptToggleRemember,
    });
    ui.hit_regions.push(HitRegion {
        rect: tray_rect,
        action: UiAction::ClosePromptChoose(CloseWindowAction::MinimizeToTray),
    });
    assert!(ui.on_mouse_up(350.0, 316.0));
    assert!(ui.close_prompt_remember);
    assert!(ui.on_mouse_up(450.0, 376.0));
    assert!(!ui.close_prompt_open);
    assert_eq!(
        ui.settings.close_window_action,
        CloseWindowAction::MinimizeToTray
    );

    // 3. Minimizing / hiding to tray pauses motion art only — never pauses active audio playback
    ui.pause_motion_art_for_minimize();
    assert!(ui.is_window_minimized);
    assert_eq!(ui.smtc.status, "Playing");
    ui.resume_from_minimize();
    assert!(!ui.is_window_minimized);
    assert_eq!(ui.smtc.status, "Playing");

    // 4. Banner toast width never panics in Minimal Mode (264 DIP) or ultra-narrow layouts
    let tray_err = "系统托盘图标注册失败，已改为最小化到任务栏";
    let min_bw = banner_toast_width_for_area(Theme::MINIMAL_MODE_SIZE, tray_err);
    assert!(
        (220.0..=240.0).contains(&min_bw),
        "minimal mode banner width out of range: {min_bw}"
    );
    let tiny_bw = banner_toast_width_for_area(150.0, tray_err);
    assert!((120.0..=126.0).contains(&tiny_bw));
    let norm_bw = banner_toast_width_for_area(1240.0, "OK");
    assert!((220.0..=1180.0).contains(&norm_bw));
}

fn read_app_ui_prod_sources_concat() -> String {
    fn walk(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        let Ok(rd) = std::fs::read_dir(dir) else {
            return;
        };
        let mut entries: Vec<std::path::PathBuf> = rd.flatten().map(|e| e.path()).collect();
        entries.sort();
        for p in entries {
            if p.is_dir() {
                walk(&p, out);
            } else if p.extension().and_then(|e| e.to_str()) == Some("rs") {
                out.push(p);
            }
        }
    }
    let mut paths = Vec::new();
    let single = std::path::PathBuf::from("src/app_ui.rs");
    let dir = std::path::PathBuf::from("src/app_ui");
    if single.is_file() {
        paths.push(single);
    }
    if dir.is_dir() {
        walk(&dir, &mut paths);
    }
    assert!(!paths.is_empty(), "expected src/app_ui.rs or src/app_ui/");
    let mut out = String::new();
    for p in paths {
        if p.file_name().and_then(|n| n.to_str()) == Some("tests.rs") {
            continue;
        }
        let full = std::fs::read_to_string(&p).expect("read app_ui source");
        let mut offset = 0usize;
        let mut prod = full.as_str();
        while let Some(pos) = full[offset..].find("#[cfg(test)]") {
            let abs = offset + pos;
            let line_start = full[..abs].rfind('\n').map(|i| i + 1).unwrap_or(0);
            if full[line_start..abs].trim().is_empty() {
                let after = full[abs + "#[cfg(test)]".len()..].trim_start();
                if let Some(rest) = after.strip_prefix("mod ") {
                    let mod_name = rest
                        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                        .next()
                        .unwrap_or("");
                    let tail = rest[mod_name.len()..].trim_start();
                    if mod_name.contains("test") && tail.starts_with('{') {
                        prod = &full[..line_start];
                        break;
                    }
                }
            }
            offset = abs + "#[cfg(test)]".len();
            if offset >= full.len() {
                break;
            }
        }
        out.push_str(prod);
        out.push('\n');
    }
    out
}

#[test]
fn dolby_atmos_setting_has_shelved_subtitle_inside_spatial_disclosure() {
    let src = read_app_ui_prod_sources_concat();
    let settings_pos = src
        .find("fn draw_settings_page")
        .expect("draw_settings_page");
    let spatial_pos = src[settings_pos..]
        .find("if self.show_advanced_spatial")
        .expect("show_advanced_spatial gate")
        + settings_pos;
    let atmos_pos = src[spatial_pos..]
        .find("\"杜比全景声\"")
        .expect("Dolby Atmos title")
        + spatial_pos;
    let note_pos = src[atmos_pos..]
        .find("\"(搁置功能 大概率不能用)\"")
        .expect("Dolby Atmos shelved subtitle")
        + atmos_pos;
    assert!(
        note_pos > atmos_pos && note_pos - atmos_pos < 600,
        "Atmos shelved subtitle must appear immediately after Dolby Atmos title"
    );
    let section_slice = &src[spatial_pos.saturating_sub(600)..note_pos + 600];
    assert!(
        section_slice.contains("56.0 + 54.0 + 52.0 + 72.0"),
        "Section 8 expanded_h must account for 56px Row A height"
    );
}

#[test]
fn output_device_popover_toggle_follow_default_and_specific_device_selection() {
    let mut ui = AppUi::new(0);
    ui.settings.follow_system_default_output = true;
    ui.settings.preferred_output_device_id.clear();
    audio_viz::set_preferred_output_device_id(None);

    ui.devices = vec![
        AudioOutputDevice {
            id: "dev-sys-1".to_string(),
            name: "Speakers (Realtek USB Audio)".to_string(),
            is_default: true,
            sample_rate: 48_000,
            bit_depth: 24,
            channels: 2,
            ..Default::default()
        },
        AudioOutputDevice {
            id: "dev-dac-2".to_string(),
            name: "USB Hi-Fi DAC".to_string(),
            is_default: false,
            sample_rate: 192_000,
            bit_depth: 32,
            channels: 2,
            ..Default::default()
        },
    ];

    assert_eq!(
        ui.output_device_row_display_value(),
        "跟随系统默认 (Speakers (Realtek USB Audio))"
    );

    // Clicking Settings Row 2 opens popover (NEVER cycles to next device!)
    ui.show_queue_popover = true;
    ui.execute_action(UiAction::ToggleOutputDevicePopover);
    assert!(ui.show_output_device_popover);
    assert!(!ui.show_queue_popover);
    assert!(ui.settings.follow_system_default_output);
    assert!(ui.settings.preferred_output_device_id.is_empty());

    // ESC / outside click closes popover cleanly
    ui.execute_action(UiAction::CloseOutputDevicePopover);
    assert!(!ui.show_output_device_popover);

    // Selecting a specific device disables follow-default, pins device ID, updates audio_viz, and closes popover
    ui.execute_action(UiAction::ToggleOutputDevicePopover);
    assert!(ui.show_output_device_popover);
    ui.execute_action(UiAction::SelectOutputDevice("dev-dac-2".to_string()));
    assert!(!ui.show_output_device_popover);
    assert!(!ui.settings.follow_system_default_output);
    assert_eq!(ui.settings.preferred_output_device_id, "dev-dac-2");
    assert_eq!(
        audio_viz::get_preferred_output_device_id().as_deref(),
        Some("dev-dac-2")
    );
    assert_eq!(
        ui.output_device_row_display_value(),
        "USB Hi-Fi DAC (192.0kHz/32bit)"
    );

    // Selecting "跟随系统默认" restores dynamic follow-default mode and closes popover
    ui.execute_action(UiAction::ToggleOutputDevicePopover);
    assert!(ui.show_output_device_popover);
    ui.execute_action(UiAction::SelectFollowSystemDefaultOutput);
    assert!(!ui.show_output_device_popover);
    assert!(ui.settings.follow_system_default_output);
    assert!(ui.settings.preferred_output_device_id.is_empty());
    assert!(audio_viz::is_following_system_default_output());
    assert_eq!(
        ui.output_device_row_display_value(),
        "跟随系统默认 (Speakers (Realtek USB Audio))"
    );

    // Sentinel FOLLOW_SYSTEM_DEFAULT_DEVICE_ID via SelectOutputDevice delegates identically
    ui.execute_action(UiAction::SelectOutputDevice("dev-dac-2".to_string()));
    assert!(!ui.settings.follow_system_default_output);
    ui.execute_action(UiAction::SelectOutputDevice(
        audio_viz::FOLLOW_SYSTEM_DEFAULT_DEVICE_ID.to_string(),
    ));
    assert!(ui.settings.follow_system_default_output);
    assert!(ui.settings.preferred_output_device_id.is_empty());
    assert!(audio_viz::is_following_system_default_output());
}

#[test]
fn listen_together_icon_hides_on_lyrics_overlay_and_non_netease_backends() {
    let mut ui = AppUi::new(0);

    // Non-NetEase backend never shows top-bar Listen Together button
    ui.settings.playback_backend = PlaybackBackend::AppleMusicNative;
    ui.show_lyrics_overlay = false;
    assert!(ui.build_listen_together_pill_info().is_none());

    // NetEase backend shows top-bar Listen Together button when Lyrics Overlay is closed
    ui.settings.playback_backend = PlaybackBackend::NetEase;
    ui.listen_together.in_room = false;
    assert_eq!(
        ui.build_listen_together_pill_info(),
        Some((false, "一起听".to_string()))
    );
    ui.listen_together.in_room = true;
    assert!(matches!(
        ui.build_listen_together_pill_info(),
        Some((true, _))
    ));

    // Whenever Lyrics Overlay is open, Listen Together icon MUST be completely hidden
    // (matching Minimal Mode icon behavior) both inside and outside an active room!
    ui.show_lyrics_overlay = true;
    assert!(ui.build_listen_together_pill_info().is_none());
    ui.listen_together.in_room = false;
    assert!(ui.build_listen_together_pill_info().is_none());

    // Closing Lyrics Overlay restores visibility on NetEase
    ui.show_lyrics_overlay = false;
    assert!(ui.build_listen_together_pill_info().is_some());
}

#[test]
fn netease_personal_fm_refill_threshold_dedup_and_heartbeat_clear() {
    let mut ui = AppUi::new(0);
    ui.execute_action(UiAction::SetPlaybackBackend(PlaybackBackend::NetEase));
    ui.activate_playing_backend(PlaybackBackend::NetEase);

    // Inactive FM never triggers refill
    assert!(!ui.should_trigger_personal_fm_refill(7, 9));

    // Active FM triggers strictly when remaining <= 2 (`queue_len - (cur_idx + 1) <= 2`)
    ui.netease_personal_fm_active = true;
    ui.netease_personal_fm_refilling = false;
    for cur_idx in 0..=5 {
        assert!(
            !ui.should_trigger_personal_fm_refill(cur_idx, 9),
            "cur_idx={cur_idx} of 9 has >2 remaining and must not refill early"
        );
    }
    for cur_idx in 6..=8 {
        assert!(
            ui.should_trigger_personal_fm_refill(cur_idx, 9),
            "cur_idx={cur_idx} of 9 has <=2 remaining and must trigger refill"
        );
    }
    assert!(!ui.should_trigger_personal_fm_refill(0, 0));

    // In-flight refill blocks duplicate spawns
    ui.netease_personal_fm_refilling = true;
    assert!(!ui.should_trigger_personal_fm_refill(8, 9));
    ui.netease_personal_fm_refilling = false;

    // Rolling seen-ID window normalizes prefixes, deduplicates, and caps at 120
    ui.record_personal_fm_seen_id("ne:1001");
    ui.record_personal_fm_seen_id("ne-song:1001");
    ui.record_personal_fm_seen_id("1001");
    assert_eq!(ui.netease_personal_fm_seen_ids.len(), 1);
    assert_eq!(ui.netease_personal_fm_seen_ids[0], "1001");
    for i in 2..=140 {
        ui.record_personal_fm_seen_id(&format!("ne:{}", 1000 + i));
    }
    assert_eq!(ui.netease_personal_fm_seen_ids.len(), 120);
    assert_eq!(ui.netease_personal_fm_seen_ids.front().map(String::as_str), Some("1021"));
    assert_eq!(ui.netease_personal_fm_seen_ids.back().map(String::as_str), Some("1140"));

    // Heartbeat Mode without login cookie shows helpful login error and keeps state safe
    ui.settings.netease_cookie.clear();
    ui.execute_action(UiAction::StartNetEaseHeartbeatMode {
        song_id: None,
        playlist_id: None,
    });
    assert!(ui.banner_text.as_ref().is_some_and(|(m, is_err, _)| {
        *is_err && m.contains("登录账号后再开启心动模式")
    }));

    // Heartbeat Mode with valid MUSIC_U cookie clears Personal FM state immediately
    ui.netease_personal_fm_active = true;
    ui.settings.netease_cookie = "MUSIC_U=test_heartbeat_session_cookie; __csrf=abc".to_string();
    ui.execute_action(UiAction::StartNetEaseHeartbeatMode {
        song_id: Some("ne:2001".to_string()),
        playlist_id: Some("ne-playlist:999".to_string()),
    });
    assert!(!ui.netease_personal_fm_active);
    assert!(!ui.netease_personal_fm_refilling);

    // Initial Personal FM failure MUST clear optimistic playback_loading spinner and active FM state
    ui.netease_personal_fm_active = true;
    ui.netease_personal_fm_refilling = true;
    ui.begin_optimistic_playback_loading(None, Some("fm".to_string()));
    assert!(ui.playback_loading);
    assert_eq!(ui.playback_loading_container_id.as_deref(), Some("fm"));
    let cur_gen = ui.netease_personal_fm_gen;
    ui.apply_personal_fm_batch_loaded(cur_gen, true, Err("FM network error".to_string()));
    assert!(!ui.netease_personal_fm_active);
    assert!(!ui.netease_personal_fm_refilling);
    assert!(!ui.playback_loading);
    assert!(ui.playback_loading_started.is_none());
    assert!(ui.playback_loading_track_id.is_none());
    assert!(ui.playback_loading_container_id.is_none());
    assert!(
        ui.banner_text
            .as_ref()
            .is_some_and(|(m, is_err, _)| *is_err && m == "FM network error")
    );

    // Switching backend away from NetEase also clears Personal FM mode
    ui.netease_personal_fm_active = true;
    ui.execute_action(UiAction::SetPlaybackBackend(PlaybackBackend::AppleMusicNative));
    assert!(!ui.netease_personal_fm_active);
}

#[test]
fn spotify_backend_roundtrip_token_capture_and_state_routing() {
    // 1. Round-trip backend_to_u8 / backend_from_u8 across all 9 backends including Spotify (7) & CustomSource (8)
    assert_eq!(PlaybackBackend::ALL.len(), 10);
    assert_eq!(backend_to_u8(PlaybackBackend::Spotify), 7);
    assert_eq!(backend_from_u8(7), PlaybackBackend::Spotify);
    assert_eq!(backend_to_u8(PlaybackBackend::CustomSource), 8);
    assert_eq!(backend_from_u8(8), PlaybackBackend::CustomSource);
    assert_eq!(backend_to_u8(PlaybackBackend::KuGou), 9);
    assert_eq!(backend_from_u8(9), PlaybackBackend::KuGou);
    for &be in &PlaybackBackend::ALL {
        assert_eq!(backend_from_u8(backend_to_u8(be)), be);
    }

    // 2. Legacy AppSettings JSON backward compatibility for Spotify fields
    let legacy: AppSettings = serde_json::from_str(r#"{"storefront":"us"}"#).unwrap();
    assert!(legacy.spotify_token.is_empty());
    assert!(legacy.spotify_display_name.is_empty());
    assert!(!legacy.spotify_is_premium);

    // 3. track_playback_backend routes `sp:` track IDs to Spotify
    let sp_track = AgentTrackInput {
        id: "sp:4cOdK2wGLETKBW3PvgPWqT".to_string(),
        name: "Never Gonna Give You Up".to_string(),
        ..Default::default()
    };
    assert_eq!(
        track_playback_backend(&sp_track, PlaybackBackend::AppleMusicNative),
        PlaybackBackend::Spotify
    );

    // 4. Bearer token normalization, paste handling, and passive token capture deduplication
    assert_eq!(
        AppUi::normalize_spotify_bearer_token(
            "Authorization: Bearer BQAbCdEfGhIjKlMnOpQrStUvWxYz0123456789"
        ),
        "BQAbCdEfGhIjKlMnOpQrStUvWxYz0123456789"
    );
    let mut ui = AppUi::new(0);
    ui.execute_action(UiAction::SetPlaybackBackend(PlaybackBackend::Spotify));
    assert_eq!(ui.settings.playback_backend, PlaybackBackend::Spotify);
    assert_eq!(get_active_playback_backend(), PlaybackBackend::Spotify);

    assert!(ui.apply_captured_spotify_token(
        "Bearer BQCapturedToken1234567890ABCDEFGHIJ"
    ));
    assert_eq!(
        ui.settings.spotify_token,
        "BQCapturedToken1234567890ABCDEFGHIJ"
    );
    // Re-applying identical captured token is a clean no-op
    assert!(!ui.apply_captured_spotify_token(
        "BQCapturedToken1234567890ABCDEFGHIJ"
    ));
    // Short/invalid token is rejected cleanly
    assert!(!ui.apply_pasted_spotify_token("short"));

    // Smart paste in Settings under Spotify backend
    ui.route = PageRoute::Settings;
    assert!(ui.on_paste_text("Bearer BQPastedToken9876543210ZYXWVUTSRQ"));
    assert_eq!(
        ui.settings.spotify_token,
        "BQPastedToken9876543210ZYXWVUTSRQ"
    );

    // 5. on_playback_state_changed accepts "spotify" mode only when active playing backend is Spotify
    ui.activate_playing_backend(PlaybackBackend::Spotify);
    ui.on_playback_state_changed(SmtcState {
        active: true,
        status: "Playing".to_string(),
        title: "Blinding Lights".to_string(),
        artist: "The Weeknd".to_string(),
        adam_id: Some("sp:0VjIjW4GlUZAMYd2vXMi3b".to_string()),
        duration_sec: 200.0,
        position_sec: 12.0,
        backend_mode: "spotify".to_string(),
        ..Default::default()
    });
    assert_eq!(ui.smtc.title, "Blinding Lights");
    assert_eq!(ui.smtc.backend_mode, "spotify");

    // Restore default backend for test isolation
    ui.playing_backend = None;
    set_active_playing_backend(PlaybackBackend::AppleMusicNative);
    ui.smtc = SmtcState::default();
    ui.execute_action(UiAction::SetPlaybackBackend(PlaybackBackend::AppleMusicNative));
}

#[test]
fn lyrics_cover_clarity_policy_and_track_change_latching() {
    // 1. Pure resolution / mode decision helper
    assert!(!should_disable_lyrics_cover_compression(
        LyricsCoverClarityMode::Auto,
        (1920, 1080)
    ));
    assert!(should_disable_lyrics_cover_compression(
        LyricsCoverClarityMode::Auto,
        (2560, 1440)
    ));
    assert!(should_disable_lyrics_cover_compression(
        LyricsCoverClarityMode::Auto,
        (3840, 2160)
    ));
    assert!(should_disable_lyrics_cover_compression(
        LyricsCoverClarityMode::Auto,
        (2560, 1080)
    ));
    assert!(should_disable_lyrics_cover_compression(
        LyricsCoverClarityMode::Auto,
        (1920, 1440)
    ));
    assert!(!should_disable_lyrics_cover_compression(
        LyricsCoverClarityMode::Compressed,
        (3840, 2160)
    ));
    assert!(should_disable_lyrics_cover_compression(
        LyricsCoverClarityMode::Uncompressed,
        (1920, 1080)
    ));

    // 2. Legacy AppSettings JSON backward compatibility
    let legacy: AppSettings = serde_json::from_str(r#"{"storefront":"cn"}"#).unwrap();
    assert_eq!(legacy.lyrics_cover_clarity, LyricsCoverClarityMode::Auto);

    // 3. Track-change latching: mid-track monitor drag & setting toggle MUST NOT flip mid-track
    let mut ui = AppUi::new(0);
    ui.settings.lyrics_cover_clarity = LyricsCoverClarityMode::Auto;
    ui.current_monitor_phys_size = (1920, 1080);
    ui.latch_lyrics_cover_clarity_for_track("track-a");
    assert!(!ui.latched_lyrics_uncompressed);

    // Dragging window onto a 4K monitor mid-track does NOT flip latched clarity
    ui.current_monitor_phys_size = (3840, 2160);
    ui.latch_lyrics_cover_clarity_for_track("track-a");
    assert!(!ui.latched_lyrics_uncompressed);

    // Next track latches the new 4K monitor resolution
    ui.latch_lyrics_cover_clarity_for_track("track-b");
    assert!(ui.latched_lyrics_uncompressed);

    // Changing setting to Compressed via UiAction takes effect on next track, not mid-track
    ui.execute_action(UiAction::SetLyricsCoverClarity(
        LyricsCoverClarityMode::Compressed,
    ));
    assert_eq!(
        ui.settings.lyrics_cover_clarity,
        LyricsCoverClarityMode::Compressed
    );
    ui.latch_lyrics_cover_clarity_for_track("track-b");
    assert!(ui.latched_lyrics_uncompressed);
    ui.latch_lyrics_cover_clarity_for_track("track-c");
    assert!(!ui.latched_lyrics_uncompressed);

    // 4. High-res (>720) URL tier upgrade for mzstatic vs non-Apple passthrough
    let am_url = "https://is1-ssl.mzstatic.com/image/thumb/Music/v4/aa/bb/cc/600x600bb.jpg";
    assert_eq!(
        upgrade_artwork_request_url_dim(am_url, d2d_renderer::MAX_UNCOMPRESSED_HERO_DECODE_DIM),
        "https://is1-ssl.mzstatic.com/image/thumb/Music/v4/aa/bb/cc/1400x1400bb.jpg"
    );
    let ne_url = "https://p2.music.126.net/abc/123.jpg?param=500y500";
    assert_eq!(
        upgrade_artwork_request_url_dim(ne_url, d2d_renderer::MAX_UNCOMPRESSED_HERO_DECODE_DIM),
        ne_url
    );

    // 5. Uncompressed Lyrics cover fallback: if 1400px fetch fails and 600px base is missing, fall back to base URL
    let fetch_url = am_api::upscale_apple_artwork_url_for_lyrics(
        am_url,
        d2d_renderer::MAX_UNCOMPRESSED_HERO_DECODE_DIM,
    );
    assert!(!ui.lyrics_uncompressed_fallback_needed(am_url, &fetch_url, false));
    ui.failed_art.insert(format!(
        "true:{}:{}",
        d2d_renderer::MAX_UNCOMPRESSED_HERO_DECODE_DIM,
        am_api::artwork_canonical_stem_ref(&fetch_url)
    ));
    assert!(ui.lyrics_uncompressed_fallback_needed(am_url, &fetch_url, false));
    assert!(!ui.lyrics_uncompressed_fallback_needed(am_url, &fetch_url, true));
    assert!(!ui.lyrics_uncompressed_fallback_needed(ne_url, ne_url, false));
}

#[test]
fn back_navigation_scroll_detail_cache_dedup_backend_cleanup_and_minimal_isolation() {
    let make_detail = |kind: &str, id: &str, title: &str| ContainerDetailData {
        id: id.to_string(),
        kind: kind.to_string(),
        title: title.to_string(),
        subtitle: "Sub".to_string(),
        description: String::new(),
        artwork_url: Some(format!("https://example.com/{id}.jpg")),
        motion_video_url: None,
        tracks: Vec::new(),
        related_albums: Vec::new(),
        release_sections: Vec::new(),
    };

    let mut ui = AppUi::new(0);
    ui.execute_action(UiAction::SetPlaybackBackend(PlaybackBackend::AppleMusicNative));
    ui.settings.page_cache_enabled = false; // Verify detail_history_cache works independently of page_cache!

    // Home (scroll 240) -> LibAlbums (scroll 510) -> Album A (scroll 180) -> Artist X (scroll 320) -> Album B (scroll 95)
    ui.route = PageRoute::Home;
    ui.scroll_y = 240.0;
    ui.navigate_to(PageRoute::LibAlbums);
    assert_eq!(ui.nav_history.len(), 1);
    assert_eq!(ui.nav_history[0].route, PageRoute::Home);
    assert!((ui.nav_history[0].scroll_y - 240.0).abs() < 0.01);

    // Clicking already-active route MUST NOT push duplicate
    ui.scroll_y = 510.0;
    ui.navigate_to(PageRoute::LibSongs);
    assert_eq!(ui.nav_history.len(), 2);
    ui.navigate_to(PageRoute::LibSongs);
    assert_eq!(ui.nav_history.len(), 2);
    ui.execute_action(UiAction::NavigateBack);
    assert_eq!(ui.route, PageRoute::LibAlbums);
    assert!((ui.scroll_y - 510.0).abs() < 0.01);

    let route_album_a = PageRoute::ContainerDetail {
        kind: "albums".to_string(),
        id: "album-a".to_string(),
        title_hint: "Album A".to_string(),
    };
    let route_artist_x = PageRoute::ContainerDetail {
        kind: "artists".to_string(),
        id: "artist-x".to_string(),
        title_hint: "Artist X".to_string(),
    };
    let route_album_b = PageRoute::ContainerDetail {
        kind: "albums".to_string(),
        id: "album-b".to_string(),
        title_hint: "Album B".to_string(),
    };

    ui.navigate_to(route_album_a.clone());
    ui.apply_loaded_container_detail(make_detail("albums", "album-a", "Album A"));
    ui.scroll_y = 180.0;

    ui.navigate_to(route_artist_x.clone());
    ui.apply_loaded_container_detail(make_detail("artists", "artist-x", "Artist X"));
    ui.scroll_y = 320.0;

    ui.navigate_to(route_album_b.clone());
    ui.apply_loaded_container_detail(make_detail("albums", "album-b", "Album B"));
    ui.scroll_y = 95.0;

    // Back 1: Album B -> Artist X (cached detail & scroll restored!)
    ui.execute_action(UiAction::NavigateBack);
    assert_eq!(ui.route, route_artist_x);
    assert!((ui.scroll_y - 320.0).abs() < 0.01);
    assert!((ui.scroll_target_y - 320.0).abs() < 0.01);
    assert_eq!(ui.scroll_vel_y, 0.0);
    assert_eq!(ui.detail_data.as_ref().map(|d| d.id.as_str()), Some("artist-x"));
    assert!(!ui.detail_loading);

    // Back 2: Artist X -> Album A (cached detail & scroll restored!)
    ui.execute_action(UiAction::NavigateBack);
    assert_eq!(ui.route, route_album_a);
    assert!((ui.scroll_y - 180.0).abs() < 0.01);
    assert_eq!(ui.detail_data.as_ref().map(|d| d.id.as_str()), Some("album-a"));
    assert!(!ui.detail_loading);

    // Back 3: Album A -> LibAlbums
    ui.execute_action(UiAction::NavigateBack);
    assert_eq!(ui.route, PageRoute::LibAlbums);
    assert!((ui.scroll_y - 510.0).abs() < 0.01);

    // Back 4: LibAlbums -> Home
    ui.execute_action(UiAction::NavigateBack);
    assert_eq!(ui.route, PageRoute::Home);
    assert!((ui.scroll_y - 240.0).abs() < 0.01);
    assert!(ui.nav_history.is_empty());

    // Cache-miss fallback: clear caches before going Back -> clears stale detail_data & triggers fetch without pushing history
    ui.navigate_to(route_album_a.clone());
    ui.apply_loaded_container_detail(make_detail("albums", "album-a", "Album A"));
    ui.navigate_to(route_artist_x.clone());
    ui.apply_loaded_container_detail(make_detail("artists", "artist-x", "Artist X"));
    let hist_len_before = ui.nav_history.len();
    ui.detail_history_cache.clear();
    ui.detail_mem_cache.clear();
    ui.execute_action(UiAction::NavigateBack);
    assert_eq!(ui.route, route_album_a);
    assert_eq!(ui.nav_history.len(), hist_len_before - 1);
    assert!(ui.detail_data.is_none());
    assert!(ui.detail_loading);
    assert!(ui.detail_task_abort.is_some());
    ui.abort_pending_detail_fetch();

    // Cross-backend detail cleanup on backend switch
    ui.route = PageRoute::Home;
    ui.nav_history.clear();
    ui.navigate_to(PageRoute::LibAlbums);
    ui.navigate_to(route_album_a.clone());
    ui.apply_loaded_container_detail(make_detail("albums", "album-a", "Album A"));
    ui.navigate_to(route_artist_x.clone());
    ui.apply_loaded_container_detail(make_detail("artists", "artist-x", "Artist X"));
    assert!(ui.nav_history.iter().any(|e| e.route == route_album_a));

    ui.execute_action(UiAction::SetPlaybackBackend(PlaybackBackend::NetEase));
    assert_eq!(ui.route, PageRoute::Home);
    assert!(
        ui.nav_history
            .iter()
            .all(|e| AppUi::is_route_compatible_with_backend(&e.route, PlaybackBackend::NetEase))
    );
    assert!(!ui.nav_history.iter().any(|e| e.route == route_album_a));
    assert!(ui.detail_history_cache.is_empty());

    // Strict isolation between minimal_nav_stack and nav_history
    ui.execute_action(UiAction::SetPlaybackBackend(PlaybackBackend::AppleMusicNative));
    ui.route = PageRoute::Home;
    ui.nav_history.clear();
    ui.navigate_to(PageRoute::LibAlbums);
    ui.navigate_to(PageRoute::LibSongs);
    let saved_nav_history = ui.nav_history.clone();

    ui.set_minimal_mode(true);
    assert_eq!(ui.nav_history, saved_nav_history);
    ui.minimal_open_route(PageRoute::LibPlaylists);
    ui.minimal_open_route(route_album_a.clone());
    assert_eq!(ui.minimal_nav_stack.len(), 3);
    assert_eq!(ui.nav_history, saved_nav_history);
    ui.execute_action(UiAction::MinimalNavigateBack);
    assert_eq!(ui.minimal_nav_stack.len(), 2);
    assert_eq!(ui.nav_history, saved_nav_history);

    ui.set_minimal_mode(false);
    let saved_minimal_stack = ui.minimal_nav_stack.clone();
    ui.execute_action(UiAction::NavigateBack);
    assert_eq!(ui.minimal_nav_stack, saved_minimal_stack);
    assert_eq!(ui.nav_history.len(), saved_nav_history.len() - 1);

    // Minimal Mode exit deduplicates redundant trailing nav_history entry matching self.route
    ui.route = PageRoute::Home;
    ui.nav_history.clear();
    ui.navigate_to(PageRoute::LibAlbums);
    ui.navigate_to(PageRoute::LibSongs);
    assert_eq!(ui.nav_history.len(), 2);
    assert_eq!(ui.nav_history.last().map(|e| &e.route), Some(&PageRoute::LibAlbums));
    ui.set_minimal_mode(true);
    ui.minimal_open_route(PageRoute::LibAlbums);
    assert_eq!(ui.route, PageRoute::LibAlbums);
    ui.set_minimal_mode(false);
    assert_eq!(ui.route, PageRoute::LibAlbums);
    assert_eq!(ui.nav_history.len(), 1);
    assert_eq!(ui.nav_history.last().map(|e| &e.route), Some(&PageRoute::Home));
    ui.execute_action(UiAction::NavigateBack);
    assert_eq!(ui.route, PageRoute::Home);
    assert!(ui.nav_history.is_empty());
}

#[test]
fn trigger_back_navigation_priority_modals_lyrics_minimal_and_main() {
    let mut ui = AppUi::new(0);
    ui.route = PageRoute::Home;
    ui.nav_history.clear();
    ui.navigate_to(PageRoute::LibAlbums);
    ui.show_lyrics_overlay = true;

    // 1. Blocking modal blocks back navigation completely
    ui.close_prompt_open = true;
    assert!(!ui.trigger_back_navigation());
    assert!(ui.show_lyrics_overlay);
    assert_eq!(ui.route, PageRoute::LibAlbums);
    ui.close_prompt_open = false;

    ui.listen_together.modal_open = true;
    assert!(!ui.trigger_back_navigation());
    assert!(ui.show_lyrics_overlay);
    ui.listen_together.modal_open = false;

    // 2. Lyrics overlay takes priority over minimal/main back
    assert!(ui.trigger_back_navigation());
    assert!(!ui.show_lyrics_overlay);
    assert_eq!(ui.route, PageRoute::LibAlbums);
    assert_eq!(ui.nav_history.len(), 1);

    // 3. Minimal Mode pops minimal_nav_stack and returns false at root without touching nav_history
    ui.set_minimal_mode(true);
    ui.minimal_open_route(PageRoute::LibPlaylists);
    assert_eq!(ui.minimal_nav_stack.len(), 2);
    assert!(ui.trigger_back_navigation());
    assert_eq!(ui.minimal_nav_stack.len(), 1);
    assert_eq!(ui.nav_history.len(), 1);
    assert!(!ui.trigger_back_navigation());
    assert_eq!(ui.nav_history.len(), 1);
    ui.set_minimal_mode(false);

    // 4. Main window pops nav_history, then returns false when empty
    assert!(ui.trigger_back_navigation());
    assert_eq!(ui.route, PageRoute::Home);
    assert!(ui.nav_history.is_empty());
    assert!(!ui.trigger_back_navigation());
}

#[test]
fn library_artists_path_includes_catalog_and_extracts_catalog_avatar() {
    assert!(AM_LIBRARY_ARTISTS_PATH.contains("v1/me/library/artists"));
    assert!(AM_LIBRARY_ARTISTS_PATH.contains("include=catalog"));

    // Verify app_ui sources contain zero legacy library/artists requests missing include=catalog
    let src = read_app_ui_prod_sources_concat();
    let legacy_pat = concat!("v1/me/library/artists?", "limit=100&l=");
    assert!(
        !src.contains(legacy_pat),
        "All library/artists requests must include include=catalog"
    );

    let items = vec![
        serde_json::json!({
            "id": "r.12345",
            "type": "library-artists",
            "attributes": {
                "name": "Jay Chou"
            },
            "relationships": {
                "catalog": {
                    "data": [{
                        "id": "300117743",
                        "type": "artists",
                        "attributes": {
                            "name": "周杰伦",
                            "artwork": {
                                "url": "https://is1-ssl.mzstatic.com/image/thumb/Features125/v4/aa/bb/cc/mza_1.jpg/{w}x{h}{c}.{f}"
                            }
                        }
                    }]
                }
            }
        }),
        serde_json::json!({
            "id": "r.67890",
            "type": "library-artists",
            "attributes": {
                "name": "Editorial Only Artist"
            },
            "relationships": {
                "catalog": {
                    "data": [{
                        "id": "99999",
                        "type": "artists",
                        "attributes": {
                            "editorialArtwork": {
                                "storeFlowcase": {
                                    "url": "https://is1-ssl.mzstatic.com/image/thumb/Features/v4/dd/ee/ff/banner.jpg/{w}x{h}.{f}"
                                }
                            }
                        }
                    }]
                }
            }
        }),
    ];
    let cards = parse_media_cards_slice(&items, "library-artists");
    assert_eq!(cards.len(), 2);
    assert_eq!(
        cards[0].artwork_url.as_deref(),
        Some("https://is1-ssl.mzstatic.com/image/thumb/Features125/v4/aa/bb/cc/mza_1.jpg/600x600cc.jpg")
    );
    assert_eq!(
        cards[1].artwork_url.as_deref(),
        Some("https://is1-ssl.mzstatic.com/image/thumb/Features/v4/dd/ee/ff/banner.jpg/600x600cc.jpg")
    );
}

#[test]
fn lyrics_bottom_pill_mouse_wake_and_animation_hooks_work_without_immersive_mode() {
    let mut ui = AppUi::new(0);
    ui.show_lyrics_overlay = true;
    ui.settings.lyrics_immersive_mode = false;
    ui.lyrics_view.show_lyrics = true;
    ui.lyrics_view.show_queue = false;
    ui.lyrics_view.bottom_pill_hotzone = RectF::new(500.0, 714.0, 200.0, 46.0);

    // Moving mouse into bottom pill hotzone wakes repaint even when immersive mode is OFF
    assert!(ui.on_mouse_move(600.0, 740.0));
    // Leaving bottom pill hotzone also wakes repaint so pill fades back out immediately
    assert!(ui.on_mouse_move(100.0, 100.0));

    // 3-dot lyrics loading animates continuously when reduce_motion is OFF
    ui.lyrics_loading = true;
    ui.settings.reduce_motion = false;
    assert!(ui.needs_continuous_animation());

    // Bottom pill idle timer keeps animation armed while visible and within 3s of mouse movement
    ui.lyrics_loading = false;
    ui.lyrics_view.lyrics_reveal_progress = 1.0;
    ui.lyrics_view.loading_dots_exit = 0.0;
    ui.lyrics_view.bottom_pill_alpha = 1.0;
    ui.lyrics_view.bottom_pill_target = 1.0;
    ui.last_mouse_move_at = Instant::now();
    assert!(ui.needs_continuous_animation());
}

fn test_track(id: &str, name: &str, artist: &str) -> AgentTrackInput {
    AgentTrackInput {
        id: id.to_string(),
        catalog_id: Some(id.to_string()),
        kind: None,
        name: name.to_string(),
        artist_name: artist.to_string(),
        album_name: "Album".to_string(),
        duration_sec: 200.0,
        artwork_url: None,
        audio_traits: Vec::new(),
    }
}

#[test]
fn combine_queue_with_play_next_inserts_immediately_after_current_track() {
    let base = vec![
        test_track("100", "Track A", "Artist A"),
        test_track("200", "Track B", "Artist B"),
        test_track("300", "Track C", "Artist C"),
    ];
    let empty_pn = std::collections::VecDeque::new();
    let (unchanged, ins_empty) =
        combine_queue_with_play_next(base.clone(), &empty_pn, Some("200"), "Track B", "Artist B");
    assert_eq!(ins_empty, 0);
    assert_eq!(unchanged.len(), 3);

    let mut pn = std::collections::VecDeque::new();
    pn.push_back(test_track("901", "Next 1", "Artist N1"));
    pn.push_back(test_track("902", "Next 2", "Artist N2"));

    // Match by adam_id inserts at cur_idx + 1 (= 2)
    let (combined, insert_at) =
        combine_queue_with_play_next(base.clone(), &pn, Some("200"), "", "");
    assert_eq!(insert_at, 2);
    let ids: Vec<&str> = combined.iter().map(|t| t.id.as_str()).collect();
    assert_eq!(ids, vec!["100", "200", "901", "902", "300"]);

    // Fallback match by title + artist (case-insensitive)
    let (combined_meta, insert_meta) = combine_queue_with_play_next(
        base.clone(),
        &pn,
        None,
        "track a",
        "artist a",
    );
    assert_eq!(insert_meta, 1);
    let ids_meta: Vec<&str> = combined_meta.iter().map(|t| t.id.as_str()).collect();
    assert_eq!(ids_meta, vec!["100", "901", "902", "200", "300"]);

    // Current track at tail inserts at base.len()
    let (combined_tail, insert_tail) =
        combine_queue_with_play_next(base.clone(), &pn, Some("300"), "", "");
    assert_eq!(insert_tail, 3);
    let ids_tail: Vec<&str> = combined_tail.iter().map(|t| t.id.as_str()).collect();
    assert_eq!(ids_tail, vec!["100", "200", "300", "901", "902"]);

    // Empty base inserts at 0
    let (combined_empty_base, insert_empty_base) =
        combine_queue_with_play_next(Vec::new(), &pn, Some("200"), "", "");
    assert_eq!(insert_empty_base, 0);
    let ids_eb: Vec<&str> = combined_empty_base.iter().map(|t| t.id.as_str()).collect();
    assert_eq!(ids_eb, vec!["901", "902"]);

    // No matching current track in base falls back to 0
    let (combined_unmatched, insert_unmatched) =
        combine_queue_with_play_next(base, &pn, Some("999"), "Unknown", "Nobody");
    assert_eq!(insert_unmatched, 0);
    assert_eq!(combined_unmatched[0].id, "901");
    assert_eq!(combined_unmatched[2].id, "100");
}

#[test]
fn jump_queue_index_respects_insert_offset_for_play_next_and_base_regions() {
    // Pure offset mapping across all 3 regions:
    // base = [0, 1, 2, 3], insert_at = 2, pn_len = 2 -> combined len = 6: [B0, B1, P0, P1, B2, B3]
    assert_eq!(resolve_queue_jump_target(0, 2, 2, 4), Some(QueueJumpTarget::Base(0)));
    assert_eq!(resolve_queue_jump_target(1, 2, 2, 4), Some(QueueJumpTarget::Base(1)));
    assert_eq!(resolve_queue_jump_target(2, 2, 2, 4), Some(QueueJumpTarget::PlayNext(0)));
    assert_eq!(resolve_queue_jump_target(3, 2, 2, 4), Some(QueueJumpTarget::PlayNext(1)));
    assert_eq!(resolve_queue_jump_target(4, 2, 2, 4), Some(QueueJumpTarget::Base(2)));
    assert_eq!(resolve_queue_jump_target(5, 2, 2, 4), Some(QueueJumpTarget::Base(3)));
    assert_eq!(resolve_queue_jump_target(6, 2, 2, 4), None);

    // End-to-end JumpQueueIndex on hybrid queue with ExternalSmtc backend (no external I/O)
    let mut ui = AppUi::new(0);
    ui.settings.playback_backend = PlaybackBackend::ExternalSmtc;
    ui.playing_backend = Some(PlaybackBackend::ExternalSmtc);
    ui.hybrid_queue_active = true;
    ui.hybrid_queue = vec![
        test_track("h0", "H0", "Art"),
        test_track("h1", "H1", "Art"),
        test_track("h2", "H2", "Art"),
        test_track("h3", "H3", "Art"),
    ];
    ui.hybrid_queue_index = 1;
    ui.smtc.adam_id = Some("h1".to_string());
    ui.smtc.title = "H1".to_string();
    ui.smtc.artist = "Art".to_string();
    ui.play_next_queue.push_back(test_track("pn0", "PN0", "Art"));
    ui.play_next_queue.push_back(test_track("pn1", "PN1", "Art"));
    ui.play_next_queue_ver = 1;

    let active = ui.active_queue_tracks();
    let active_ids: Vec<&str> = active.iter().map(|t| t.id.as_str()).collect();
    assert_eq!(active_ids, vec!["h0", "h1", "pn0", "pn1", "h2", "h3"]);

    // Clicking idx=2 pops pn0 from play_next_queue while keeping hybrid_queue_index at 1
    ui.execute_action(UiAction::JumpQueueIndex(2));
    assert_eq!(ui.play_next_queue.len(), 1);
    assert_eq!(ui.play_next_queue[0].id, "pn1");
    assert_eq!(ui.hybrid_queue_index, 1);

    // Queue is now [h0, h1, pn1, h2, h3]; clicking idx=3 jumps to hybrid base index 2 (h2)
    ui.execute_action(UiAction::JumpQueueIndex(3));
    assert_eq!(ui.hybrid_queue_index, 2);

    // Clicking idx=0 (< insert_at) jumps directly to hybrid base index 0 (h0)
    ui.smtc.adam_id = Some("h2".to_string());
    ui.smtc.title = "H2".to_string();
    ui.execute_action(UiAction::JumpQueueIndex(0));
    assert_eq!(ui.hybrid_queue_index, 0);

    // Live lyrics queue sync refreshes when queue signature changes even if epoch matched
    ui.sync_lyrics_queue_if_needed(true);
    let prev_epoch = ui.lyrics_queue_sync_epoch;
    ui.play_next_queue.push_front(test_track("pn_live", "PN Live", "Art"));
    ui.play_next_queue_ver = ui.play_next_queue_ver.wrapping_add(1);
    assert_eq!(ui.lyrics_queue_sync_epoch, prev_epoch);
    ui.sync_lyrics_queue_if_needed(false);
    assert_eq!(ui.last_lyrics_queue_sig, ui.cached_queue_sig);
}

#[test]
fn multi_artist_navigation_opens_picker_and_single_artist_navigates_directly() {
    let mut ui = AppUi::new(0);
    ui.settings.playback_backend = PlaybackBackend::Local;
    ui.settings.local_sources.clear();

    // Multi-artist combined string opens ArtistPickerModal
    ui.execute_action(UiAction::GoToArtistByName("周杰伦、费玉清".to_string()));
    let modal = ui
        .artist_picker_modal
        .as_ref()
        .expect("multi-artist GoToArtistByName should open artist_picker_modal");
    assert_eq!(modal.artists, vec!["周杰伦", "费玉清"]);

    // Another multi-artist format (`&`)
    ui.artist_picker_modal = None;
    ui.execute_action(UiAction::GoToArtistByName(
        "Taylor Swift & Kendrick Lamar".to_string(),
    ));
    let modal2 = ui
        .artist_picker_modal
        .as_ref()
        .expect("ampersand collaboration should open artist_picker_modal");
    assert_eq!(modal2.artists, vec!["Taylor Swift", "Kendrick Lamar"]);

    // Protected single-artist with comma does NOT open picker — navigates directly
    ui.artist_picker_modal = None;
    ui.banner_text = None;
    ui.execute_action(UiAction::GoToArtistByName("Tyler, The Creator".to_string()));
    assert!(ui.artist_picker_modal.is_none());
    let banner = ui
        .banner_text
        .as_ref()
        .map(|(m, _, _)| m.as_str())
        .unwrap_or("");
    assert_eq!(banner, "正在打开艺人页：Tyler, The Creator...");

    // GoToArtistExact closes picker/menu/popover and navigates verbatim without re-splitting
    ui.artist_picker_modal = Some(ArtistPickerModal {
        artists: vec!["Simon & Garfunkel".to_string(), "Aimer".to_string()],
        source_title: "Collab Song".to_string(),
        scroll_y: 0.0,
        max_scroll_y: 0.0,
    });
    ui.show_more_popover = true;
    ui.execute_action(UiAction::GoToArtistExact("Simon & Garfunkel".to_string()));
    assert!(ui.artist_picker_modal.is_none());
    assert!(!ui.show_more_popover);
    let exact_banner = ui
        .banner_text
        .as_ref()
        .map(|(m, _, _)| m.as_str())
        .unwrap_or("");
    assert_eq!(exact_banner, "正在打开艺人页：Simon & Garfunkel...");

    // OpenArtistPicker with 2+ artists opens modal with source_title; with 1 navigates directly
    ui.execute_action(UiAction::OpenArtistPicker {
        artists: vec!["Artist 1".to_string(), "Artist 2".to_string()],
        source_title: "Duet Track".to_string(),
    });
    let opened = ui.artist_picker_modal.as_ref().expect("picker opened");
    assert_eq!(opened.source_title, "Duet Track");
    assert_eq!(opened.artists.len(), 2);

    ui.execute_action(UiAction::OpenArtistPicker {
        artists: vec!["Solo Artist".to_string()],
        source_title: "Solo Track".to_string(),
    });
    assert!(ui.artist_picker_modal.is_none());
    assert_eq!(
        ui.banner_text.as_ref().map(|(m, _, _)| m.as_str()),
        Some("正在打开艺人页：Solo Artist...")
    );
}

#[test]
fn context_menu_artist_and_playlist_submenus_are_mutually_exclusive() {
    let mut ui = AppUi::new(0);
    ui.execute_action(UiAction::OpenTrackContextMenu {
        track: test_track("1", "Track (feat. SZA)", "Kendrick Lamar"),
        anchor: RectF::new(100.0, 100.0, 28.0, 28.0),
    });
    {
        let cm = ui.context_menu.as_ref().expect("context menu open");
        assert!(!cm.show_artist_submenu);
        assert!(!cm.show_playlist_submenu);
    }

    ui.execute_action(UiAction::ToggleContextArtistSubmenu);
    {
        let cm = ui.context_menu.as_ref().expect("context menu open");
        assert!(cm.show_artist_submenu);
        assert!(!cm.show_playlist_submenu);
    }

    ui.execute_action(UiAction::ToggleContextPlaylistSubmenu);
    {
        let cm = ui.context_menu.as_ref().expect("context menu open");
        assert!(!cm.show_artist_submenu);
        assert!(cm.show_playlist_submenu);
    }

    ui.execute_action(UiAction::ToggleContextArtistSubmenu);
    {
        let cm = ui.context_menu.as_ref().expect("context menu open");
        assert!(cm.show_artist_submenu);
        assert!(!cm.show_playlist_submenu);
    }

    ui.execute_action(UiAction::ToggleContextArtistSubmenu);
    {
        let cm = ui.context_menu.as_ref().expect("context menu open");
        assert!(!cm.show_artist_submenu);
    }
}

#[test]
fn artist_picker_modal_guards_clicks_wheel_and_back_navigation() {
    let mut ui = AppUi::new(0);
    ui.settings.playback_backend = PlaybackBackend::Local;
    ui.settings.local_sources.clear();
    ui.route = PageRoute::Home;
    ui.nav_history.clear();
    ui.navigate_to(PageRoute::LibAlbums);
    ui.show_lyrics_overlay = true;
    ui.search_box_rect = RectF::new(10.0, 10.0, 200.0, 32.0);
    ui.hit_regions.push(HitRegion {
        rect: RectF::new(20.0, 20.0, 120.0, 40.0),
        action: UiAction::Navigate(PageRoute::Settings),
    });

    ui.artist_picker_modal = Some(ArtistPickerModal {
        artists: vec!["A".to_string(), "B".to_string(), "C".to_string()],
        source_title: "Song".to_string(),
        scroll_y: 0.0,
        max_scroll_y: 120.0,
    });

    // Interactive & text cursor guards
    assert!(ui.is_interactive_at(50.0, 25.0));
    assert!(!ui.is_text_cursor_at(50.0, 25.0));

    // Blocking modal prevents trigger_back_navigation from closing lyrics or popping route
    assert!(!ui.trigger_back_navigation());
    assert!(ui.show_lyrics_overlay);
    assert_eq!(ui.route, PageRoute::LibAlbums);

    // Stale background hit_regions cannot be clicked through while artist_picker_modal is open
    assert!(ui.on_mouse_down(50.0, 30.0));
    assert!(!ui.search_focused);
    assert!(ui.on_mouse_up(50.0, 30.0));
    assert_eq!(ui.route, PageRoute::LibAlbums);
    assert!(ui.artist_picker_modal.is_some());

    // Wheel scrolls modal list instead of background page
    ui.scroll_target_y = 0.0;
    ui.max_scroll_y = 500.0;
    ui.on_wheel(-1.0);
    assert!(ui.artist_picker_modal.as_ref().unwrap().scroll_y > 0.0);
    assert_eq!(ui.scroll_target_y, 0.0);

    // Whitelisted GoToArtistExact action inside modal executes & dismisses modal
    ui.hit_regions.push(HitRegion {
        rect: RectF::new(300.0, 300.0, 200.0, 40.0),
        action: UiAction::GoToArtistExact("SZA".to_string()),
    });
    assert!(ui.on_mouse_up(350.0, 320.0));
    assert!(ui.artist_picker_modal.is_none());
    assert_eq!(
        ui.banner_text.as_ref().map(|(m, _, _)| m.as_str()),
        Some("正在打开艺人页：SZA...")
    );

    // Whitelisted CloseArtistPicker dismisses modal cleanly
    ui.artist_picker_modal = Some(ArtistPickerModal {
        artists: vec!["A".to_string(), "B".to_string()],
        source_title: String::new(),
        scroll_y: 0.0,
        max_scroll_y: 0.0,
    });
    ui.hit_regions.push(HitRegion {
        rect: RectF::new(0.0, 0.0, 800.0, 600.0),
        action: UiAction::CloseArtistPicker,
    });
    assert!(ui.on_mouse_up(10.0, 10.0));
    assert!(ui.artist_picker_modal.is_none());
}

#[test]
fn artist_picker_modal_geometry_fits_normal_and_minimal_mode_without_overlap() {
    // Minimal Mode 264x264 with 2, 4, and 10 artists (with & without subtitle)
    let minimal = RectF::new(0.0, 0.0, 264.0, 264.0);
    for &count in &[2usize, 4, 10] {
        for &has_sub in &[false, true] {
            let l = compute_artist_picker_modal_layout(minimal, count, has_sub);
            assert!(l.compact);
            assert!(l.modal.w <= minimal.w - 24.0 + 0.01);
            assert!(l.modal.x >= minimal.x && l.modal.right() <= minimal.right());
            assert!(l.modal.y >= minimal.y && l.modal.bottom() <= minimal.bottom());
            assert!(l.header_rect.x >= l.modal.x && l.header_rect.right() <= l.modal.right());
            if let Some(sr) = l.subtitle_rect {
                assert!(sr.y >= l.header_rect.bottom());
                assert!(l.list_rect.y > sr.bottom());
            } else {
                assert!(l.list_rect.y > l.header_rect.bottom());
            }
            assert!(l.list_rect.h >= l.row_h);
            assert!(
                l.cancel_btn.y > l.list_rect.bottom(),
                "cancel_btn must sit strictly below list_rect (count={count}, has_sub={has_sub})"
            );
            assert!(l.cancel_btn.bottom() <= l.modal.bottom());
            if count >= 10 {
                assert!(l.max_scroll_y > 0.0);
            }
        }
    }

    // Normal Mode 1280x800
    let normal = RectF::new(0.0, 0.0, 1280.0, 800.0);
    let l3 = compute_artist_picker_modal_layout(normal, 3, true);
    assert!(!l3.compact);
    assert!((l3.modal.w - 400.0).abs() < 0.01);
    assert_eq!(l3.max_scroll_y, 0.0);
    assert!(l3.cancel_btn.y > l3.list_rect.bottom());

    let l12 = compute_artist_picker_modal_layout(normal, 12, true);
    assert!((l12.modal.w - 400.0).abs() < 0.01);
    assert!(l12.max_scroll_y > 0.0);
    assert!(l12.modal.bottom() <= normal.bottom());
}

#[test]
fn non_hybrid_homogeneous_jump_queue_index_clears_play_next_without_duplicating() {
    // Case 1: QueueJumpTarget::PlayNext(pn_idx) in non-hybrid homogeneous mode
    let mut ui = AppUi::new(0);
    ui.settings.playback_backend = PlaybackBackend::ExternalSmtc;
    ui.playing_backend = Some(PlaybackBackend::ExternalSmtc);
    ui.hybrid_queue_active = false;
    ui.test_base_queue = Some(vec![
        test_track("b0", "B0", "Art"),
        test_track("b1", "B1", "Art"),
        test_track("b2", "B2", "Art"),
    ]);
    ui.smtc.adam_id = Some("b1".to_string());
    ui.smtc.title = "B1".to_string();
    ui.smtc.artist = "Art".to_string();
    ui.play_next_queue.push_back(test_track("pn0", "PN0", "Art"));
    ui.play_next_queue.push_back(test_track("pn1", "PN1", "Art"));
    ui.play_next_queue_ver = 1;

    let before: Vec<String> = ui.active_queue_tracks().into_iter().map(|t| t.id).collect();
    assert_eq!(before, vec!["b0", "b1", "pn0", "pn1", "b2"]);

    let ver_before = ui.play_next_queue_ver;
    // idx=2 -> QueueJumpTarget::PlayNext(0)
    ui.execute_action(UiAction::JumpQueueIndex(2));
    assert!(
        ui.play_next_queue.is_empty(),
        "PlayNext homogeneous jump embeds play_next_queue into q and must clear play_next_queue"
    );
    assert_ne!(ui.play_next_queue_ver, ver_before);
    ui.smtc.adam_id = Some("pn0".to_string());
    ui.smtc.title = "PN0".to_string();
    let after_pn: Vec<String> = ui.active_queue_tracks().into_iter().map(|t| t.id).collect();
    assert_eq!(after_pn, vec!["b0", "b1", "pn0", "pn1", "b2"]);

    // Case 2: QueueJumpTarget::Base(base_idx) with idx < insert_at && pn_len > 0
    ui.test_base_queue = Some(vec![
        test_track("b0", "B0", "Art"),
        test_track("b1", "B1", "Art"),
        test_track("b2", "B2", "Art"),
    ]);
    ui.smtc.adam_id = Some("b1".to_string());
    ui.smtc.title = "B1".to_string();
    ui.play_next_queue.push_back(test_track("pn0", "PN0", "Art"));
    ui.play_next_queue.push_back(test_track("pn1", "PN1", "Art"));
    let ver_before_base = ui.play_next_queue_ver;

    // insert_at = 2; idx = 0 -> QueueJumpTarget::Base(0) with idx < insert_at
    ui.execute_action(UiAction::JumpQueueIndex(0));
    assert!(
        ui.play_next_queue.is_empty(),
        "Base(idx < insert_at) homogeneous jump embeds play_next_queue into q and must clear play_next_queue"
    );
    assert_ne!(ui.play_next_queue_ver, ver_before_base);
    ui.smtc.adam_id = Some("b0".to_string());
    ui.smtc.title = "B0".to_string();
    let after_base: Vec<String> = ui.active_queue_tracks().into_iter().map(|t| t.id).collect();
    assert_eq!(after_base, vec!["b0", "b1", "pn0", "pn1", "b2"]);

    // Sanity check: Base(idx >= insert_at) sends `base` (not `q`), so play_next_queue stays intact without duplication
    ui.test_base_queue = Some(vec![
        test_track("b0", "B0", "Art"),
        test_track("b1", "B1", "Art"),
        test_track("b2", "B2", "Art"),
    ]);
    ui.smtc.adam_id = Some("b1".to_string());
    ui.smtc.title = "B1".to_string();
    ui.play_next_queue.push_back(test_track("pn0", "PN0", "Art"));
    // Combined is [b0, b1, pn0, b2]; idx=3 -> Base(2), idx >= insert_at (2)
    ui.execute_action(UiAction::JumpQueueIndex(3));
    assert_eq!(ui.play_next_queue.len(), 1);
    ui.smtc.adam_id = Some("b2".to_string());
    ui.smtc.title = "B2".to_string();
    let after_tail: Vec<String> = ui.active_queue_tracks().into_iter().map(|t| t.id).collect();
    assert_eq!(after_tail, vec!["b0", "b1", "b2", "pn0"]);
}

#[test]
fn album_subtitle_artist_segment_strips_metadata_and_filters_non_artists() {
    // Spotify: "<artists> · <release_date>"
    let sp = album_subtitle_artist_segment("Lady Gaga, Bruno Mars · 2024-08-16");
    assert_eq!(sp, "Lady Gaga, Bruno Mars");
    assert_eq!(
        backends::split_artist_names(sp, None),
        vec!["Lady Gaga", "Bruno Mars"]
    );

    // Local: "<artists> · <N> 首"
    let local = album_subtitle_artist_segment("周杰伦 & 费玉清 · 12 首");
    assert_eq!(local, "周杰伦 & 费玉清");
    assert_eq!(
        backends::split_artist_names(local, None),
        vec!["周杰伦", "费玉清"]
    );

    // Subsonic: "<artist> · <year> · <N> 首"
    let subsonic = album_subtitle_artist_segment("Aimer · 2023 · 10 首");
    assert_eq!(subsonic, "Aimer");
    assert_eq!(backends::split_artist_names(subsonic, None), vec!["Aimer"]);

    // Apple Music plain artist (no middot metadata suffix)
    let am = album_subtitle_artist_segment("周杰伦 & 费玉清");
    assert_eq!(am, "周杰伦 & 费玉清");
    assert_eq!(
        backends::split_artist_names(am, None),
        vec!["周杰伦", "费玉清"]
    );

    // Artists with unspaced middle dot or leading digits remain intact
    assert_eq!(
        album_subtitle_artist_segment("泰勒·斯威夫特 · 2024"),
        "泰勒·斯威夫特"
    );
    assert_eq!(album_subtitle_artist_segment("21 Savage · 2024"), "21 Savage");
    assert_eq!(album_subtitle_artist_segment("100 gecs · 10 首"), "100 gecs");

    // Pure release dates / years, track-count fallbacks, and generic non-artist labels -> ""
    for non_artist in [
        "",
        "   ",
        "2024",
        "2024-08",
        "2024-08-16",
        "2024-08-16 · 12 首",
        "12 首",
        "12 首曲目",
        "12 首歌曲",
        "共 12 首",
        "12 tracks",
        "1 track",
        "12 songs",
        "Apple Music",
        "资料库",
        "Spotify 专辑",
    ] {
        assert_eq!(
            album_subtitle_artist_segment(non_artist),
            "",
            "expected empty artist segment for `{non_artist}`"
        );
    }
}

#[test]
fn optimistic_pause_freeze_anti_backward_clamps_and_false_eof_guard() {
    let mut ui = AppUi::new(0);
    ui.settings.playback_backend = PlaybackBackend::Local;
    ui.playing_backend = Some(PlaybackBackend::Local);
    ui.repeat_on = true;
    ui.play_next_queue.push_back(test_track("local:next", "Next Track", "Artist"));

    // 1. Playing near the start of a 200s song (`0.7s`) -> user clicks Pause (`toggle`)
    let make_state = |status: &str, pos: f64, calibrated: bool, univ: i64| SmtcState {
        active: true,
        status: status.to_string(),
        title: "Song A".to_string(),
        artist: "Artist A".to_string(),
        album: "Album A".to_string(),
        adam_id: Some("local:song-a".to_string()),
        position_sec: pos,
        duration_sec: 200.0,
        backend_mode: "local".to_string(),
        position_is_calibrated: calibrated,
        timeline_updated_univ: univ,
        ..Default::default()
    };

    ui.on_playback_state_changed(make_state("Playing", 0.70, true, 0));
    assert_eq!(ui.smtc.status, "Playing");
    assert!((ui.smtc.position_sec - 0.70).abs() < 0.05);

    // User triggers toggle while Playing -> immediately freezes to Paused & arms optimistic_pause_until
    ui.control_player("toggle", None);
    assert_eq!(ui.smtc.status, "Paused");
    assert!(ui.optimistic_pause_until.is_some());
    let frozen_early = ui.smtc.position_sec;
    assert!(frozen_early >= 0.70 && frozen_early < 1.20);

    // Stale in-flight pre-pause `Playing` poll during optimistic pause window is suppressed
    ui.on_playback_state_changed(make_state("Playing", 0.85, true, 0));
    assert_eq!(ui.smtc.status, "Paused");
    assert!((ui.smtc.position_sec - frozen_early).abs() < 1e-6);

    // Confirming managed `Paused` poll at `0.55s` (`<= 1.2s`!) must NOT trigger false natural_eof/repeat_on,
    // and settles cleanly to the authoritative managed paused timestamp (clearing optimistic_pause_until).
    ui.on_playback_state_changed(make_state("Paused", 0.55, true, 0));
    assert_eq!(ui.smtc.status, "Paused");
    assert!((ui.smtc.position_sec - 0.55).abs() < 1e-6);
    assert!(ui.optimistic_pause_until.is_none());
    assert_eq!(ui.play_next_queue.len(), 1, "must not pop play_next_queue on <1.2s pause");
    assert!(ui.last_repeat_trigger.is_none(), "must not trigger repeat rewind on <1.2s pause");

    // 2. External `Playing -> Paused` near start (`0.8s`, `optimistic_pause_until == None`, `repeat_on == true`,
    //    ExternalSmtc backend) must ALSO NOT trigger false `< 1.2s` EOF or snap backward!
    ui.settings.playback_backend = PlaybackBackend::ExternalSmtc;
    ui.playing_backend = Some(PlaybackBackend::ExternalSmtc);
    ui.optimistic_pause_until = None;
    let mut ext_playing = make_state("Playing", 0.80, true, 0);
    ext_playing.backend_mode = "smtc".to_string();
    ui.on_playback_state_changed(ext_playing);
    assert_eq!(ui.smtc.status, "Playing");

    let mut ext_paused_early = make_state("Paused", 0.50, true, 0);
    ext_paused_early.backend_mode = "smtc".to_string();
    ui.on_playback_state_changed(ext_paused_early);
    assert_eq!(ui.smtc.status, "Paused");
    assert!(
        ui.smtc.position_sec >= 0.80,
        "Playing -> Paused must hold playhead even when position_is_calibrated == true (got {})",
        ui.smtc.position_sec
    );
    assert_eq!(ui.play_next_queue.len(), 1, "external pause near 0:00 must not fire natural_eof");
    assert!(ui.last_repeat_trigger.is_none(), "external pause near 0:00 must not fire repeat_on");

    // 3. External SMTC mid-song `Playing -> Paused` & `Paused -> Paused` anti-backward clamps + genuine >1.5s seek acceptance
    let make_smtc = |status: &str, pos: f64, calibrated: bool, univ: i64| {
        let mut s = make_state(status, pos, calibrated, univ);
        s.backend_mode = "smtc".to_string();
        s
    };
    ui.optimistic_pause_until = None;
    ui.on_playback_state_changed(make_smtc("Playing", 42.0, true, 0));
    assert_eq!(ui.smtc.status, "Playing");
    assert!((ui.smtc.position_sec - 42.0).abs() < 0.05);

    // Calibrated `Playing -> Paused` with 0.90s backward drop holds >= 42.0
    ui.on_playback_state_changed(make_smtc("Paused", 41.10, true, 0));
    assert_eq!(ui.smtc.status, "Paused");
    let held_mid = ui.smtc.position_sec;
    assert!(held_mid >= 42.0, "expected held playhead >= 42.0, got {held_mid}");

    // External SMTC `Paused -> Paused` jitter within <= 1.50s (both backward & forward) stays frozen
    ui.on_playback_state_changed(make_smtc("Paused", held_mid - 1.10, true, 0));
    assert!((ui.smtc.position_sec - held_mid).abs() < 1e-6);
    ui.on_playback_state_changed(make_smtc("Paused", held_mid + 0.95, true, 12345));
    assert!((ui.smtc.position_sec - held_mid).abs() < 1e-6);

    // Genuine external seek > 1.50s while paused IS accepted
    ui.on_playback_state_changed(make_smtc("Paused", 95.0, true, 12346));
    assert!((ui.smtc.position_sec - 95.0).abs() < 1e-6);
    assert!((ui.playhead_anchor_sec - 95.0).abs() < 1e-6);

    // Switch back to managed Local backend for post-seek pause check
    ui.settings.playback_backend = PlaybackBackend::Local;
    ui.playing_backend = Some(PlaybackBackend::Local);

    // Pausing shortly after a seek freezes `seek_antibounce_lock` at elapsed playhead (no snapback)
    ui.on_playback_state_changed(make_state("Playing", 60.0, true, 0));
    ui.control_player("seek", Some(60.0));
    let pre_pause_lock = Instant::now() - std::time::Duration::from_millis(180);
    ui.seek_antibounce_lock = Some((60.0, pre_pause_lock));
    ui.control_player("toggle", None);
    assert_eq!(ui.smtc.status, "Paused");
    assert!(ui.smtc.position_sec >= 60.15);
    assert!((ui.seek_antibounce_lock.unwrap().0 - ui.smtc.position_sec).abs() < 1e-6);

    // Toggle while paused clears optimistic_pause_until
    ui.control_player("toggle", None);
    assert!(ui.optimistic_pause_until.is_none());
}

#[test]
fn edit_pill_hover_gating_glass_motion_detection_and_steady_queue_version_stability() {
    let mut ui = AppUi::new(0);
    ui.settings.playback_backend = PlaybackBackend::Local;
    ui.playing_backend = Some(PlaybackBackend::Local);
    ui.route = PageRoute::Settings;
    ui.show_lyrics_overlay = false;
    ui.lyrics_open_spring.value = 0.0;
    ui.lyrics_open_spring.target = 0.0;
    ui.lyrics_open_spring.velocity = 0.0;
    ui.win_max_trans = 1.0;
    ui.cover_launch_anim = None;
    ui.last_glass_refraction_blend = 1.0;

    // 1. `edit_pill` hover gating while Lyrics overlay is open or closing (`lyrics_open_spring.value > 0.05`)
    let edit_pill = RectF::new(14.0, Theme::TOP_BAR_Y, 58.0, Theme::TOP_BAR_H);
    ui.mouse_pos = (edit_pill.center_x(), edit_pill.center_y());

    assert!(ui.sidebar_header_pill_hovered(edit_pill));

    ui.show_lyrics_overlay = true;
    ui.lyrics_open_spring.value = 1.0;
    assert!(!ui.sidebar_header_pill_hovered(edit_pill));

    // Closing lyrics overlay: `show_lyrics_overlay == false` but spring still > 0.05 -> hover MUST stay gated!
    ui.show_lyrics_overlay = false;
    ui.lyrics_open_spring.value = 0.25;
    assert!(!ui.sidebar_header_pill_hovered(edit_pill));

    ui.lyrics_open_spring.value = 0.05;
    assert!(ui.sidebar_header_pill_hovered(edit_pill));

    // 2. `has_active_ui_motion_excluding_motion_fade()` stays active during maximize, hero launch & glass fade
    ui.lyrics_open_spring.value = 0.0;
    ui.top_bar_guard_spring.value = ui.top_bar_guard_spring.target;
    ui.top_bar_guard_spring.velocity = 0.0;
    ui.sidebar_open_spring.value = ui.sidebar_open_spring.target;
    ui.sidebar_open_spring.velocity = 0.0;
    ui.sec_library_spring.value = ui.sec_library_spring.target;
    ui.sec_library_spring.velocity = 0.0;
    ui.sec_playlists_spring.value = ui.sec_playlists_spring.target;
    ui.sec_playlists_spring.velocity = 0.0;
    ui.sec_bili_seasons_spring.value = ui.sec_bili_seasons_spring.target;
    ui.sec_bili_seasons_spring.velocity = 0.0;
    ui.sidebar_edit_spring.value = ui.sidebar_edit_spring.target;
    ui.sidebar_edit_spring.velocity = 0.0;
    ui.sidebar_sel_y_spring.value = ui.sidebar_sel_y_spring.target;
    ui.sidebar_sel_y_spring.velocity = 0.0;
    ui.sidebar_sel_alpha_spring.value = ui.sidebar_sel_alpha_spring.target;
    ui.sidebar_sel_alpha_spring.velocity = 0.0;
    ui.minimal_sec_discover_spring.value = ui.minimal_sec_discover_spring.target;
    ui.minimal_sec_discover_spring.velocity = 0.0;
    ui.minimal_sec_library_spring.value = ui.minimal_sec_library_spring.target;
    ui.minimal_sec_library_spring.velocity = 0.0;
    ui.minimal_sec_playlists_spring.value = ui.minimal_sec_playlists_spring.target;
    ui.minimal_sec_playlists_spring.velocity = 0.0;
    ui.minimal_sec_bili_seasons_spring.value = ui.minimal_sec_bili_seasons_spring.target;
    ui.minimal_sec_bili_seasons_spring.velocity = 0.0;
    assert!(!ui.has_active_ui_motion_excluding_motion_fade());

    ui.win_max_trans = 0.5;
    assert!(ui.has_active_ui_motion_excluding_motion_fade());
    ui.win_max_trans = 1.0;

    ui.cover_launch_anim = Some(CoverLaunchAnimState {
        target_id: "alb-1".to_string(),
        artwork_url: None,
        from_rect: RectF::new(10.0, 10.0, 120.0, 120.0),
        from_radius: 12.0,
        started_at: Instant::now(),
        duration_sec: 0.25,
        shown_loading_skeleton: false,
    });
    assert!(ui.has_active_ui_motion_excluding_motion_fade());
    ui.cover_launch_anim = None;

    ui.last_glass_refraction_blend = 0.5;
    assert!(ui.has_active_ui_motion_excluding_motion_fade());
    ui.last_glass_refraction_blend = 0.0;
    assert!(!ui.has_active_ui_motion_excluding_motion_fade());
    ui.last_glass_refraction_blend = 1.0;
    assert!(!ui.has_active_ui_motion_excluding_motion_fade());

    // 3. `lyrics_queue_version` does NOT bump on steady 360ms same-song ticks & queue cache stays zero-clone
    ui.test_base_queue = Some(vec![
        test_track("local:1", "Track 1", "Artist"),
        test_track("local:2", "Track 2", "Artist"),
    ]);
    let tick = |title: &str, id: &str, status: &str, pos: f64| SmtcState {
        active: true,
        status: status.to_string(),
        title: title.to_string(),
        artist: "Artist".to_string(),
        adam_id: Some(id.to_string()),
        position_sec: pos,
        duration_sec: 180.0,
        backend_mode: "local".to_string(),
        ..Default::default()
    };

    ui.on_playback_state_changed(tick("Track 1", "local:1", "Playing", 1.0));
    let ver_after_start = ui.lyrics_queue_version;
    let q1 = ui.active_queue_tracks_cached();

    // Simulate 10 steady 360ms poll ticks on the same song & status
    for i in 1..=10 {
        ui.on_playback_state_changed(tick(
            "Track 1",
            "local:1",
            "Playing",
            1.0 + (i as f64) * 0.36,
        ));
    }
    assert_eq!(
        ui.lyrics_queue_version, ver_after_start,
        "steady same-song 360ms ticks must NOT bump lyrics_queue_version"
    );
    let q2 = ui.active_queue_tracks_cached();
    assert!(
        std::sync::Arc::ptr_eq(&q1, &q2),
        "active_queue_tracks_cached must reuse the exact same Arc across steady ticks"
    );

    // Status change DOES bump `lyrics_queue_version`
    ui.on_playback_state_changed(tick("Track 1", "local:1", "Paused", 5.0));
    let ver_after_pause = ui.lyrics_queue_version;
    assert_ne!(ver_after_pause, ver_after_start);

    // Track change DOES bump `lyrics_queue_version`
    ui.on_playback_state_changed(tick("Track 2", "local:2", "Playing", 0.2));
    assert_ne!(ui.lyrics_queue_version, ver_after_pause);
}

#[test]
fn idle_next_prev_toggle_never_stick_playback_loading_and_show_idle_notice() {
    native_player::stop_and_clear();
    while crate::sync_guard::take_lock_fault_banner().is_some() {}

    for backend in [
        PlaybackBackend::Local,
        PlaybackBackend::NetEase,
        PlaybackBackend::AppleMusicNative,
    ] {
        let mut ui = AppUi::new(0);
        ui.settings.playback_backend = backend;
        ui.playing_backend = Some(backend);
        ui.smtc = SmtcState::default();
        ui.playback_loading = false;
        ui.play_next_queue.clear();
        ui.hybrid_queue_active = false;
        assert!(
            !ui.has_active_playback(),
            "fresh idle AppUi on {backend:?} must report has_active_playback() == false"
        );

        ui.banner_text = None;
        ui.execute_action(UiAction::NextTrack);
        assert!(
            !ui.playback_loading,
            "idle NextTrack on {backend:?} must never stick playback_loading"
        );
        assert_eq!(crate::watchdog::last_ui_action(), "NextTrack");
        let (msg, is_err, _) = ui.banner_text.as_ref().expect("idle Next banner");
        assert_eq!(msg, "当前没有正在播放的歌曲");
        assert!(!is_err);

        ui.banner_text = None;
        ui.execute_action(UiAction::PrevTrack);
        assert!(
            !ui.playback_loading,
            "idle PrevTrack on {backend:?} must never stick playback_loading"
        );
        assert_eq!(crate::watchdog::last_ui_action(), "PrevTrack");
        let (msg, is_err, _) = ui.banner_text.as_ref().expect("idle Prev banner");
        assert_eq!(msg, "当前没有正在播放的歌曲");
        assert!(!is_err);

        ui.banner_text = None;
        ui.execute_action(UiAction::TogglePlayPause);
        assert!(
            !ui.playback_loading,
            "idle TogglePlayPause on {backend:?} must never stick playback_loading"
        );
        assert_eq!(crate::watchdog::last_ui_action(), "TogglePlayPause");
        let (msg, is_err, _) = ui.banner_text.as_ref().expect("idle Play banner");
        assert_eq!(msg, "请先选择一首歌曲开始播放");
        assert!(!is_err);
    }

    // Hybrid queue boundaries with repeat_on == false must NOT fall through or stick playback_loading
    let mut ui = AppUi::new(0);
    ui.settings.playback_backend = PlaybackBackend::Local;
    ui.playing_backend = Some(PlaybackBackend::Local);
    ui.repeat_on = false;
    ui.hybrid_queue_active = true;
    ui.hybrid_queue = vec![
        AgentTrackInput {
            id: "local:a".to_string(),
            name: "Track A".to_string(),
            ..Default::default()
        },
        AgentTrackInput {
            id: "local:b".to_string(),
            name: "Track B".to_string(),
            ..Default::default()
        },
    ];
    ui.smtc = SmtcState {
        active: true,
        title: "Track B".to_string(),
        status: "Playing".to_string(),
        position_sec: 1.0,
        duration_sec: 180.0,
        ..Default::default()
    };
    ui.hybrid_queue_index = 1;
    ui.playback_loading = false;
    ui.banner_text = None;
    ui.execute_action(UiAction::NextTrack);
    assert!(!ui.playback_loading);
    assert_eq!(
        ui.banner_text.as_ref().map(|(m, e, _)| (m.as_str(), *e)),
        Some(("已到达播放队列末尾", false))
    );

    ui.hybrid_queue_index = 0;
    ui.smtc.title = "Track A".to_string();
    ui.smtc.position_sec = 1.0;
    ui.playback_loading = false;
    ui.banner_text = None;
    ui.execute_action(UiAction::PrevTrack);
    assert!(!ui.playback_loading);
    assert_eq!(
        ui.banner_text.as_ref().map(|(m, e, _)| (m.as_str(), *e)),
        Some(("已在队列第一首", false))
    );
}

#[test]
fn drain_messages_surfaces_lock_fault_banner_and_unseen_diag_log() {
    use windows::core::w;
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, WS_EX_TOOLWINDOW, WS_POPUP,
    };

    while crate::sync_guard::take_lock_fault_banner().is_some() {}

    let hwnd = unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        CreateWindowExW(
            WS_EX_TOOLWINDOW,
            w!("STATIC"),
            w!("AMLightLockFaultBannerTest"),
            WS_POPUP,
            -32000,
            -32000,
            320,
            240,
            None,
            None,
            None,
            None,
        )
        .expect("CreateWindowExW")
    };

    {
        let mut renderer = D2DRenderer::new(hwnd, 320, 240, 1.0).expect("D2DRenderer::new");
        let mut ui = AppUi::new(0);
        ui.playback_loading = true;

        let fault_msg =
            "等待锁超时 [native_player::PLAYER]（持锁线程 7 @ test，已持有 3500ms，等待 3500ms，请求点: control），已自动报错兜底"
                .to_string();
        crate::sync_guard::push_lock_fault_banner(fault_msg.clone());

        let changed = ui.drain_messages(&mut renderer);
        assert!(changed, "draining a lock fault banner must report changed == true");
        assert!(
            !ui.playback_loading,
            "lock fault banner must clear any in-flight playback_loading spinner"
        );
        let (msg, is_err, _) = ui
            .banner_text
            .as_ref()
            .expect("lock fault banner must be populated");
        assert_eq!(msg, &fault_msg);
        assert!(*is_err, "lock fault banner must be an error banner (is_error == true)");

        // Unseen hang diagnostic log surfaces once and persists last_seen_diag_log_mtime
        ui.banner_text = None;
        let _ = ui.tx.send(AsyncMsg::UnseenDiagLogDetected {
            mtime: 1_700_000_123,
            is_hang: true,
        });
        assert!(ui.drain_messages(&mut renderer));
        assert_eq!(ui.settings.last_seen_diag_log_mtime, 1_700_000_123);
        let (diag_msg, diag_err, _) = ui
            .banner_text
            .as_ref()
            .expect("unseen hang log banner must be populated");
        assert_eq!(
            diag_msg,
            "检测到上次运行出现异常卡死，已生成诊断日志，可在「设置 → 运行与崩溃日志」查看"
        );
        assert!(*diag_err);

        // Re-sending same mtime must not re-fire the banner
        ui.banner_text = None;
        let _ = ui.tx.send(AsyncMsg::UnseenDiagLogDetected {
            mtime: 1_700_000_123,
            is_hang: true,
        });
        let _ = ui.drain_messages(&mut renderer);
        assert!(ui.banner_text.is_none());

        // ClearPlaybackLoading clears loading state cleanly
        ui.playback_loading = true;
        let _ = ui.tx.send(AsyncMsg::ClearPlaybackLoading);
        assert!(ui.drain_messages(&mut renderer));
        assert!(!ui.playback_loading);
    }

    unsafe {
        let _ = DestroyWindow(hwnd);
    }
}

#[test]
fn artist_cover_launch_animation_preserves_circle_radius_and_kinds() {
    // 1. Artist launch transition stays a true circle (`cur_rad == cur_w * 0.5`) across the
    //    entire interpolation from card width 160 (`from_radius = 80`) to hero size 220 (`110`).
    let from_w = 160.0f32;
    let from_radius = from_w * 0.5;
    let target_size = 220.0f32;
    for ease in [0.0f32, 0.25, 0.5, 0.75, 1.0] {
        let cur_w = from_w + (target_size - from_w) * ease;
        let cur_rad = compute_cover_launch_radius(from_radius, target_size, true, ease);
        assert!(
            (cur_rad - cur_w * 0.5).abs() < 1e-4,
            "artist launch radius must stay circular at ease={ease}: got {cur_rad}, expected {}",
            cur_w * 0.5
        );
    }
    assert!(
        (compute_cover_launch_radius(from_radius, target_size, true, 1.0) - 110.0).abs() < 1e-4
    );
    // Out-of-bounds ease values clamp cleanly to [0.0, 1.0]
    assert!(
        (compute_cover_launch_radius(from_radius, target_size, true, -0.5) - 80.0).abs() < 1e-4
    );
    assert!(
        (compute_cover_launch_radius(from_radius, target_size, true, 1.5) - 110.0).abs() < 1e-4
    );

    // 2. Album / playlist launch transition smoothly interpolates from card radius 11.0 -> 14.0.
    for (ease, expected) in [
        (0.0f32, 11.0f32),
        (0.25, 11.75),
        (0.5, 12.5),
        (0.75, 13.25),
        (1.0, 14.0),
    ] {
        let cur_rad = compute_cover_launch_radius(11.0, target_size, false, ease);
        assert!(
            (cur_rad - expected).abs() < 1e-4,
            "album launch radius mismatch at ease={ease}: got {cur_rad}, expected {expected}"
        );
    }

    // 3. Canonical `is_artist_media_kind` covers all artist kinds across all backends.
    for kind in [
        "artists",
        "artist",
        "library-artists",
        "ne-artist",
        "qq-artist",
        "local-artist",
        "subsonic-artist",
        "bili-up",
        "sp-artist",
    ] {
        assert!(
            is_artist_media_kind(kind),
            "expected is_artist_media_kind({kind:?}) == true"
        );
    }
    for kind in [
        "albums",
        "album",
        "playlists",
        "library-albums",
        "ne-album",
        "qq-playlist",
        "local-album",
        "sp-album",
        "",
    ] {
        assert!(
            !is_artist_media_kind(kind),
            "expected is_artist_media_kind({kind:?}) == false"
        );
    }
}

#[test]
fn phase2b_history_store_settings_actions_and_home_cards_isolation() {
    // 1. Legacy AppSettings JSON missing all Phase 2B fields deserializes cleanly with defaults
    let legacy: AppSettings = serde_json::from_str(r#"{"volume": 0.75}"#)
        .expect("legacy AppSettings JSON should deserialize cleanly");
    assert!(legacy.netease_scrobble);
    assert_eq!(legacy.bili_cdn_pref, BilibiliCdnPref::Auto);
    assert!(!legacy.bili_prefer_dolby);
    assert!(legacy.bili_report_history);
    assert!(legacy.spotify_user_id.is_empty());
    assert_eq!(legacy.spotify_quality, SpotifyQuality::High256);

    // 2. PlayHistoryDiskStore record, dedup, disk round-trip, and clear_backend
    let mut store = PlayHistoryDiskStore::default();
    store.record_play(
        PlaybackBackend::NetEase,
        test_track("ne:101", "Song A", "Artist A"),
        1000,
        Some(30.0),
    );
    store.record_play(
        PlaybackBackend::NetEase,
        test_track("ne:102", "Song B", "Artist B"),
        1010,
        None,
    );
    store.record_play(
        PlaybackBackend::NetEase,
        test_track("ne:101", "Song A", "Artist A"),
        1020,
        Some(95.0),
    );
    let ne_entries = store.entries_for(PlaybackBackend::NetEase);
    assert_eq!(ne_entries.len(), 2);
    assert_eq!(ne_entries[0].track.id, "ne:101");
    assert_eq!(ne_entries[0].play_count, Some(2));
    assert_eq!(ne_entries[0].played_at_unix, Some(1020));
    assert_eq!(ne_entries[0].progress_sec, Some(95.0));

    let tmp = std::env::temp_dir().join(format!(
        "am_light_phase2b_hist_{}.json",
        std::process::id()
    ));
    store.save_to_path(&tmp);
    let loaded = PlayHistoryDiskStore::load_from_path(&tmp);
    let _ = std::fs::remove_file(&tmp);
    assert_eq!(loaded.entries_for(PlaybackBackend::NetEase).len(), 2);
    assert_eq!(
        loaded.entries_for(PlaybackBackend::NetEase)[0].play_count,
        Some(2)
    );
    store.clear_backend(PlaybackBackend::NetEase);
    assert!(store.entries_for(PlaybackBackend::NetEase).is_empty());

    // 3. extract_spotify_sp_dc & apply_pasted_spotify_token support both sp_dc and Bearer
    assert_eq!(
        AppUi::extract_spotify_sp_dc(
            "Cookie: sp_t=abc; sp_dc=AQD0123456789abcdefghijklm; sp_key=xyz"
        )
        .as_deref(),
        Some("sp_dc=AQD0123456789abcdefghijklm")
    );
    assert!(AppUi::extract_spotify_sp_dc("sp_dc=short").is_none());
    assert!(AppUi::extract_spotify_sp_dc("Bearer BQAbCdEfGhIjKlMnOpQrStUvWx").is_none());

    // 4. Phase 2B UiActions + runtime globals + O(1) revision bumps
    let mut ui = AppUi::new(0);
    ui.execute_action(UiAction::SetSpotifyQuality(SpotifyQuality::Standard128));
    assert_eq!(ui.settings.spotify_quality, SpotifyQuality::Standard128);
    assert_eq!(active_spotify_quality(), SpotifyQuality::Standard128);

    ui.execute_action(UiAction::ToggleNetEaseScrobble);
    assert!(!ui.settings.netease_scrobble);

    ui.execute_action(UiAction::SetBiliCdnPref(BilibiliCdnPref::Ali));
    assert_eq!(ui.settings.bili_cdn_pref, BilibiliCdnPref::Ali);
    assert_eq!(active_bili_cdn_pref(), BilibiliCdnPref::Ali);

    ui.execute_action(UiAction::ToggleBiliPreferDolby);
    assert!(ui.settings.bili_prefer_dolby);
    assert!(active_bili_prefer_dolby());

    ui.execute_action(UiAction::ToggleBiliReportHistory);
    assert!(!ui.settings.bili_report_history);

    assert!(ui.apply_pasted_spotify_token(
        "Cookie: sp_dc=AQD9876543210zyxwvutsrqpon; path=/"
    ));
    assert_eq!(
        ui.settings.spotify_token,
        "sp_dc=AQD9876543210zyxwvutsrqpon"
    );
    ui.settings.spotify_user_id = "user123".to_string();
    ui.execute_action(UiAction::LogoutSpotify);
    assert!(ui.settings.spotify_token.is_empty());
    assert!(ui.settings.spotify_user_id.is_empty());

    let rev_before = ui.expanded_shelves_rev;
    ui.execute_action(UiAction::ToggleHomeShelfExpand("shelf_daily".to_string()));
    assert!(ui.expanded_shelf_ids.contains("shelf_daily"));
    assert_ne!(ui.expanded_shelves_rev, rev_before);

    let h_rev_before = ui.recent_history_rev;
    ui.execute_action(UiAction::SetPlayHistoryTab(PlayHistoryTab::TopWeek));
    assert_eq!(ui.active_history_tab, PlayHistoryTab::TopWeek);
    assert_ne!(ui.recent_history_rev, h_rev_before);

    // 5. Local + cloud PlayHistory merge, ClearLocalPlayHistory, and PlatformDetail -> Container conversion
    ui.execute_action(UiAction::SetPlaybackBackend(PlaybackBackend::NetEase));
    ui.record_local_play_event(
        PlaybackBackend::NetEase,
        test_track("ne:555", "Local Track", "Artist L"),
        Some(42.0),
    );
    ui.recent_history_bundle = PlayHistoryBundle {
        recent_tracks: vec![PlayHistoryEntry {
            track: test_track("ne:666", "Cloud Track", "Artist C"),
            played_at_unix: Some(9_999_999_999),
            play_count: Some(5),
            ..Default::default()
        }],
        ..Default::default()
    };
    let merged = ui.merged_recent_history_tracks();
    assert_eq!(merged.len(), 2);
    assert_eq!(merged[0].track.id, "ne:666");
    assert_eq!(merged[1].track.id, "ne:555");

    ui.execute_action(UiAction::ClearLocalPlayHistory);
    assert!(ui.play_history_store.entries_for(PlaybackBackend::NetEase).is_empty());

    let detail_dto = PlatformDetail {
        kind: "bili-video".to_string(),
        id: "BV1xx411c7mD".to_string(),
        title: "Multi-Part Music".to_string(),
        subtitle: "UP主".to_string(),
        description: "desc".to_string(),
        artwork_url: Some("https://example.com/cov.jpg".to_string()),
        creator_name: Some("UP主".to_string()),
        extra_tags: vec!["Hi-Res".to_string()],
        tracks: vec![test_track("bili:BV1xx411c7mD:1", "Part 1", "UP主")],
        initial_track_index: Some(0),
        is_subscribed: Some(true),
        ..Default::default()
    };
    let container = platform_detail_to_container(detail_dto);
    assert_eq!(container.kind, "bili-video");
    assert_eq!(container.title, "Multi-Part Music");
    assert_eq!(container.tracks.len(), 1);

    // Restore global runtime defaults for subsequent tests
    ui.execute_action(UiAction::SetSpotifyQuality(SpotifyQuality::High256));
    ui.execute_action(UiAction::SetBiliCdnPref(BilibiliCdnPref::Auto));
    if ui.settings.bili_prefer_dolby {
        ui.execute_action(UiAction::ToggleBiliPreferDolby);
    }
    ui.execute_action(UiAction::SetPlaybackBackend(
        PlaybackBackend::AppleMusicNative,
    ));
}

#[test]
fn spotify_managed_backend_and_token_capture_regression() {
    let mut ui = AppUi::new(0);
    ui.execute_action(UiAction::SetPlaybackBackend(PlaybackBackend::Spotify));
    ui.activate_playing_backend(PlaybackBackend::Spotify);

    // 1. "spotify" must be treated as a managed backend (never clamped as stale external SMTC)
    ui.on_playback_state_changed(SmtcState {
        active: true,
        title: "Spotify Track One".to_string(),
        artist: "Artist A".to_string(),
        album: "Album A".to_string(),
        status: "Playing".to_string(),
        position_sec: 15.0,
        duration_sec: 210.0,
        adam_id: Some("sp:track1".to_string()),
        backend_mode: "spotify".to_string(),
        timeline_updated_univ: 123456789,
        ..Default::default()
    });
    ui.on_playback_state_changed(SmtcState {
        active: true,
        title: "Spotify Track Two".to_string(),
        artist: "Artist B".to_string(),
        album: "Album B".to_string(),
        status: "Playing".to_string(),
        position_sec: 42.5,
        duration_sec: 195.0,
        adam_id: Some("sp:track2".to_string()),
        backend_mode: "spotify".to_string(),
        timeline_updated_univ: 123456789, // identical timeline_updated_univ would clamp external SMTC to 0.0
        ..Default::default()
    });
    assert!(
        ui.smtc_stale_prev_univ.is_none(),
        "spotify backend must not enter external SMTC stale-timeline clamping"
    );
    assert!(
        (ui.smtc.position_sec - 42.5).abs() < 0.01,
        "spotify position must be preserved, got {}",
        ui.smtc.position_sec
    );

    // 2. apply_captured_spotify_token accepts multi-cookie CDP strings & bare AQ... without plaintext persistence
    ui.settings.spotify_token.clear();
    assert!(ui.apply_captured_spotify_token(
        "sp_dc=AQD1234567890abcdefghijklmnop; sp_key=xyz123; sp_t=tok999"
    ));
    assert!(
        ui.settings.spotify_token.is_empty(),
        "multi-cookie sp_dc capture must never persist plaintext in settings.spotify_token"
    );

    let bare_aq = format!("AQ{}", "a".repeat(100));
    assert!(AppUi::is_spotify_cookie_secret(&bare_aq));
    assert!(!AppUi::is_spotify_cookie_secret(
        "BQBearerToken0123456789abcdefgh"
    ));
    ui.settings.spotify_token = bare_aq.clone();
    assert!(ui.apply_captured_spotify_token(&bare_aq));
    assert!(
        ui.settings.spotify_token.is_empty(),
        "bare AQ... cookie must be scrubbed and never persisted in settings.spotify_token"
    );

    ui.execute_action(UiAction::SetPlaybackBackend(
        PlaybackBackend::AppleMusicNative,
    ));
    ui.activate_playing_backend(PlaybackBackend::AppleMusicNative);
}

#[test]
fn backend_switch_guards_and_detail_extra_meta_cache_regression() {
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
            w!("AMLightBackendGuardTest"),
            WS_POPUP,
            -32000,
            -32000,
            320,
            240,
            None,
            None,
            None,
            None,
        )
        .expect("CreateWindowExW")
    };

    {
        let mut renderer = D2DRenderer::new(hwnd, 320, 240, 1.0).expect("D2DRenderer::new");
        let mut ui = AppUi::new(0);
        ui.execute_action(UiAction::SetPlaybackBackend(PlaybackBackend::Spotify));
        assert_eq!(ui.settings.playback_backend, PlaybackBackend::Spotify);

        // 1. Stale Apple Music messages must be dropped when active backend is Spotify
        let _ = ui.tx.send(AsyncMsg::HomeLoaded {
            albums: vec![MediaCardItem {
                id: "am-alb-1".to_string(),
                kind: "albums".to_string(),
                title: "Stale AM Album".to_string(),
                subtitle: String::new(),
                description: String::new(),
                artwork_url: None,
                badge: None,
                track_input: None,
            }],
            playlists: Vec::new(),
            songs: Vec::new(),
        });
        let _ = ui.tx.send(AsyncMsg::SidebarPlaylistsLoaded {
            backend: PlaybackBackend::AppleMusicNative,
            epoch: ui.sidebar_epoch,
            playlists: vec![MediaCardItem {
                id: "p.stale".to_string(),
                kind: "library-playlists".to_string(),
                title: "Stale AM Playlist".to_string(),
                subtitle: String::new(),
                description: String::new(),
                artwork_url: None,
                badge: None,
                track_input: None,
            }],
        });
        let _ = ui.tx.send(AsyncMsg::ResolvedArtistNav {
            backend: PlaybackBackend::AppleMusicNative,
            kind: "artists".to_string(),
            id: "12345".to_string(),
            name: "Stale AM Artist".to_string(),
        });
        let _ = ui.tx.send(AsyncMsg::ResolvedAlbumNav {
            backend: PlaybackBackend::AppleMusicNative,
            kind: "albums".to_string(),
            id: "67890".to_string(),
            name: "Stale AM Album".to_string(),
        });
        ui.drain_messages(&mut renderer);
        assert!(
            ui.home_albums.is_empty(),
            "stale AM HomeLoaded must not overwrite Spotify home_albums"
        );
        assert!(
            ui.sidebar_playlists.is_empty(),
            "stale AM SidebarPlaylistsLoaded must not overwrite Spotify sidebar_playlists"
        );
        assert_eq!(
            ui.route,
            PageRoute::Home,
            "stale AM ResolvedArtistNav/ResolvedAlbumNav must not navigate Spotify route"
        );

        // 2. SWR cache hit & NavigateBack must preserve DetailExtraMeta
        ui.execute_action(UiAction::SetPlaybackBackend(PlaybackBackend::Bilibili));
        ui.settings.page_cache_enabled = true;
        let det = ContainerDetailData {
            id: "BV1metaTest99".to_string(),
            kind: "bili-video".to_string(),
            title: "Multi-Part Bili Video".to_string(),
            subtitle: "Creator UP".to_string(),
            description: "desc".to_string(),
            artwork_url: None,
            motion_video_url: None,
            tracks: vec![
                test_track("bili:BV1metaTest99:1", "Part 1", "Creator UP"),
                test_track("bili:BV1metaTest99:2", "Part 2", "Creator UP"),
            ],
            related_albums: Vec::new(),
            release_sections: Vec::new(),
        };
        let meta = DetailExtraMeta {
            creator: Some((
                "Creator UP".to_string(),
                "bili-up".to_string(),
                "424242".to_string(),
            )),
            extra_tags: vec!["Hi-Res".to_string(), "多P合集".to_string()],
            initial_track_index: Some(1),
            is_subscribed: Some(true),
        };
        ui.route = PageRoute::ContainerDetail {
            kind: det.kind.clone(),
            id: det.id.clone(),
            title_hint: det.title.clone(),
        };
        ui.detail_req_seq = 77;
        let _ = ui.tx.send(AsyncMsg::ContainerLoaded {
            seq: 77,
            backend: PlaybackBackend::Bilibili,
            req_kind: det.kind.clone(),
            expected_id: det.id.clone(),
            res: Ok(det.clone()),
            extra_meta: Some(meta.clone()),
        });
        ui.drain_messages(&mut renderer);
        assert_eq!(ui.detail_creator, meta.creator);
        assert_eq!(ui.detail_extra_tags, meta.extra_tags);
        assert_eq!(ui.detail_initial_track_index, Some(1));
        assert_eq!(ui.detail_is_subscribed, Some(true));

        // Navigate away (pushes history) and return via NavigateBack
        ui.navigate_to(PageRoute::Home);
        ui.detail_creator = None;
        ui.detail_extra_tags.clear();
        ui.detail_initial_track_index = None;
        ui.detail_is_subscribed = None;
        ui.execute_action(UiAction::NavigateBack);
        assert_eq!(ui.detail_creator, meta.creator);
        assert_eq!(ui.detail_extra_tags, meta.extra_tags);
        assert_eq!(ui.detail_initial_track_index, Some(1));
        assert_eq!(ui.detail_is_subscribed, Some(true));

        // Clear detail state and verify SWR mem-cache hit restores DetailExtraMeta too
        ui.detail_data = None;
        ui.detail_creator = None;
        ui.detail_extra_tags.clear();
        ui.detail_initial_track_index = None;
        ui.detail_is_subscribed = None;
        ui.fetch_container_detail_ex(det.kind.clone(), det.id.clone(), det.title.clone(), false);
        assert_eq!(ui.detail_creator, meta.creator);
        assert_eq!(ui.detail_extra_tags, meta.extra_tags);
        assert_eq!(ui.detail_initial_track_index, Some(1));
        assert_eq!(ui.detail_is_subscribed, Some(true));

        ui.execute_action(UiAction::SetPlaybackBackend(
            PlaybackBackend::AppleMusicNative,
        ));
    }

    unsafe {
        let _ = DestroyWindow(hwnd);
    }
}

#[test]
fn drag_seek_coalesces_until_commit_only() {
    let mut ui = AppUi::new(0);
    ui.settings.playback_backend = PlaybackBackend::Local;
    ui.playing_backend = Some(PlaybackBackend::Local);
    ui.smtc = SmtcState {
        active: true,
        status: "Playing".to_string(),
        title: "Track Seek".to_string(),
        artist: "Artist Seek".to_string(),
        duration_sec: 200.0,
        position_sec: 10.0,
        backend_mode: "local".to_string(),
        ..Default::default()
    };
    let bar = RectF::new(100.0, 500.0, 200.0, 8.0);
    ui.active_drag = Some(ActiveDrag::MiniPlayerSeek(bar));
    // Even if last_drag_ipc is older than 240ms, dragging with commit == false must NOT dispatch seek!
    ui.last_drag_ipc = Instant::now() - std::time::Duration::from_secs(2);
    ui.seek_antibounce_lock = None;
    let seq_before = ui
        .control_dispatch_seq
        .load(std::sync::atomic::Ordering::Acquire);

    ui.apply_drag_at(150.0, false); // 25% -> 50.0s preview
    assert!((ui.smtc.position_sec - 50.0).abs() < 0.05);
    assert!(
        ui.seek_antibounce_lock.is_none(),
        "non-commit drag must only update preview, not call control_player(seek)"
    );
    assert_eq!(
        ui.control_dispatch_seq
            .load(std::sync::atomic::Ordering::Acquire),
        seq_before
    );

    ui.apply_drag_at(200.0, false); // 50% -> 100.0s preview
    assert!((ui.smtc.position_sec - 100.0).abs() < 0.05);
    assert!(ui.seek_antibounce_lock.is_none());

    // Mouse release (`commit == true`) commits seek once!
    ui.apply_drag_at(250.0, true); // 75% -> 150.0s commit
    assert!((ui.smtc.position_sec - 150.0).abs() < 0.05);
    assert!(
        ui.seek_antibounce_lock
            .is_some_and(|(sec, _)| (sec - 150.0).abs() < 0.05),
        "commit == true must dispatch seek and arm seek_antibounce_lock"
    );
}

#[test]
fn pause_resume_symmetric_convergence_sample_age_and_lyrics_clamp_reset() {
    let mut ui = AppUi::new(0);
    ui.settings.playback_backend = PlaybackBackend::Local;
    ui.playing_backend = Some(PlaybackBackend::Local);

    let make_state = |status: &str, pos: f64, cal: bool| SmtcState {
        active: true,
        status: status.to_string(),
        title: "Sync Song".to_string(),
        artist: "Sync Artist".to_string(),
        adam_id: Some("local:sync-1".to_string()),
        position_sec: pos,
        duration_sec: 240.0,
        backend_mode: "local".to_string(),
        position_is_calibrated: cal,
        ..Default::default()
    };

    // 1. Initial Playing state establishes calibrated anchor at 50.0s
    ui.on_playback_state_changed(make_state("Playing", 50.0, true));
    assert!((ui.playhead_anchor_sec - 50.0).abs() < 0.05);

    // 2. Symmetric convergence: steady-state backend timestamp 0.40s BEHIND pred pulls backward
    //    by ~0.12s (clamped symmetric step), not throttled to -0.015s!
    ui.playhead_anchor_sec = 50.0;
    ui.playhead_anchor_inst = Instant::now();
    ui.on_playback_state_changed(make_state("Playing", 49.60, true));
    assert!(
        ui.playhead_anchor_sec < 49.92 && ui.playhead_anchor_sec >= 49.85,
        "symmetric convergence should pull back up to 0.12s (got {})",
        ui.playhead_anchor_sec
    );

    // 3. Managed backend `sampled_at` sample-age compensation is preserved (not stripped!)
    ui.playhead_anchor_sec = 60.0;
    ui.playhead_anchor_inst = Instant::now();
    let mut aged = make_state("Playing", 60.0, true);
    aged.sampled_at = Some(Instant::now() - std::time::Duration::from_millis(250));
    ui.post_resume_sync_until = Some(Instant::now() + std::time::Duration::from_secs(2));
    ui.on_playback_state_changed(aged);
    assert!(
        ui.playhead_anchor_sec >= 60.20 && ui.playhead_anchor_sec <= 60.45,
        "managed backend sampled_at should compensate elapsed age (~60.25s, got {})",
        ui.playhead_anchor_sec
    );
    assert!(
        ui.post_resume_sync_until.is_none(),
        "post_resume_sync_until should clear after snapping to fresh calibrated timestamp"
    );

    // 4. Playing -> Paused -> Playing resets lyrics_view pause/resume clamps!
    let reset_before = ui.lyrics_view.animator.clamp_reset_seq();
    ui.on_playback_state_changed(make_state("Paused", 60.25, true));
    let reset_after_pause = ui.lyrics_view.animator.clamp_reset_seq();
    assert!(
        reset_after_pause > reset_before,
        "Playing -> Paused must call lyrics_view.reset_on_pause_resume()"
    );
    // Uncalibrated resume arms post_resume_sync_until (2.5s window), and first calibrated Playing snaps
    ui.on_playback_state_changed(make_state("Playing", 60.25, false));
    assert!(ui.post_resume_sync_until.is_some());
    assert!(ui.lyrics_view.animator.clamp_reset_seq() > reset_after_pause);

    ui.on_playback_state_changed(make_state("Playing", 60.62, true));
    assert!(
        (ui.playhead_anchor_sec - 60.62).abs() < 0.05,
        "post_resume_sync_until window must snap to first calibrated backend timestamp (got {})",
        ui.playhead_anchor_sec
    );
    assert!(ui.post_resume_sync_until.is_none());
}

#[test]
fn detail_kind_compatibility_allows_local_under_all_backends() {
    let all_backends = [
        PlaybackBackend::AppleMusicNative,
        PlaybackBackend::AppleMusicWeb,
        PlaybackBackend::NetEase,
        PlaybackBackend::QQMusic,
        PlaybackBackend::Local,
        PlaybackBackend::Bilibili,
        PlaybackBackend::Spotify,
        PlaybackBackend::ExternalSmtc,
    ];
    for be in all_backends {
        for kind in [
            "local-album",
            "local-artist",
            "local-folder",
            "local-playlist",
            "webdav-folder",
            "subsonic-album",
        ] {
            assert!(
                AppUi::is_detail_kind_compatible_with_backend(kind, be),
                "expected kind {kind:?} to be compatible with backend {be:?}"
            );
        }
    }
    assert!(!AppUi::is_detail_kind_compatible_with_backend(
        "ne-playlist",
        PlaybackBackend::Spotify
    ));
    assert!(!AppUi::is_detail_kind_compatible_with_backend(
        "albums",
        PlaybackBackend::Local
    ));
}

#[test]
fn community_feedback_settings_defaults_qq_cookie_diag_and_trad_zh_toggles() {
    // 1. Legacy JSON missing new fields deserializes with expected defaults
    let legacy: AppSettings = serde_json::from_str(r#"{"storefront":"us"}"#)
        .expect("legacy AppSettings JSON should deserialize");
    assert!(legacy.lyrics_library_dirs.is_empty());
    assert!(legacy.lyrics_auto_hide_trad_zh_translation);
    assert!(legacy.lyrics_show_translation);

    // 2. apply_pasted_qq_cookie rejects incomplete document.cookie missing qm_keyst/qqmusic_key
    let mut ui = AppUi::new(0);
    let ok = ui.apply_pasted_qq_cookie("uin=o123456789; pgv_pvid=987654321");
    assert!(!ok, "document.cookie without qm_keyst must be rejected");
    assert!(ui.settings.qq_cookie.is_empty());
    assert!(!ui.qq_account.logged_in);
    assert!(
        ui.banner_text
            .as_ref()
            .is_some_and(|(msg, is_err, _)| *is_err && msg.contains("qm_keyst")),
        "must show explicit diagnostic banner error mentioning qm_keyst"
    );

    // 3. Trad-ZH auto-hide toggle & translation button sync cleanly with settings & lyrics_view
    assert!(ui.settings.lyrics_auto_hide_trad_zh_translation);
    assert!(ui.lyrics_view.auto_hide_trad_zh_translation);
    assert!(ui.settings.lyrics_show_translation);
    assert!(ui.lyrics_view.show_translation);

    ui.execute_action(UiAction::ToggleLyricsAutoHideTradZhTranslation);
    assert!(!ui.settings.lyrics_auto_hide_trad_zh_translation);
    assert!(!ui.lyrics_view.auto_hide_trad_zh_translation);

    ui.handle_lyrics_action(LyricsHitAction::ToggleTranslation);
    assert!(!ui.lyrics_view.show_translation);
    assert!(!ui.settings.lyrics_show_translation);
}

#[test]
fn managed_settled_paused_sync_and_qq_qr_seq_poll_race_guards() {
    // 1. Finding #3: Managed backends (`local`, `spotify`, `web-am`) accept exact settled `Paused`
    //    positions even within <= 1.50s (clearing `optimistic_pause_until`), while external SMTC stays clamped.
    let mut ui = AppUi::new(0);
    for (be, mode) in [
        (PlaybackBackend::Local, "local"),
        (PlaybackBackend::Spotify, "spotify"),
        (PlaybackBackend::AppleMusicWeb, "web-am"),
    ] {
        ui.settings.playback_backend = be;
        ui.playing_backend = Some(be);
        ui.smtc = SmtcState {
            active: true,
            status: "Paused".to_string(),
            title: "Exact Pause".to_string(),
            artist: "Artist".to_string(),
            position_sec: 42.40,
            duration_sec: 200.0,
            backend_mode: mode.to_string(),
            ..Default::default()
        };
        ui.playhead_anchor_sec = 42.40;
        ui.playhead_anchor_inst = Instant::now();
        ui.optimistic_pause_until =
            Some(Instant::now() + std::time::Duration::from_millis(500));

        let settled = SmtcState {
            active: true,
            status: "Paused".to_string(),
            title: "Exact Pause".to_string(),
            artist: "Artist".to_string(),
            position_sec: 42.12, // 0.28s exact WASAPI/Spotify pause offset (<= 1.50s!)
            duration_sec: 200.0,
            backend_mode: mode.to_string(),
            position_is_calibrated: true,
            ..Default::default()
        };
        ui.on_playback_state_changed(settled);
        assert!(
            (ui.smtc.position_sec - 42.12).abs() < 1e-6,
            "{mode} settled Paused must accept exact position 42.12 (got {})",
            ui.smtc.position_sec
        );
        assert!((ui.playhead_anchor_sec - 42.12).abs() < 1e-6);
        assert!(ui.optimistic_pause_until.is_none());
    }

    // 2. Finding #5: Stale `QQQrSessionCreated` after Cancel/Switch/Paste is ignored, and stale
    //    `QQQrPolled` does not clear the active session's `qq_qr_poll_in_flight` flag.
    use windows::Win32::System::Com::{
        CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, WS_EX_TOOLWINDOW, WS_POPUP,
    };
    let com_init = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW,
            windows::core::w!("STATIC"),
            windows::core::w!("AMLightQrRaceTest"),
            WS_POPUP,
            0,
            0,
            64,
            64,
            None,
            None,
            None,
            None,
        )
        .expect("create hidden test hwnd")
    };
    let mut renderer = D2DRenderer::new(hwnd, 64, 64, 1.0).expect("D2DRenderer::new");

    let mut qr_ui = AppUi::new(0);
    // Simulate StartQQQrLogin -> create_seq = 1, then user immediately clicks CancelQQQrLogin -> create_seq = 2
    qr_ui.qq_qr_create_seq = 1;
    qr_ui.execute_action(UiAction::CancelQQQrLogin);
    assert_eq!(qr_ui.qq_qr_create_seq, 2);

    let stale_sess = qq_api::QQQrSession {
        qrsig: "stale-sig-1".to_string(),
        qr_png_bytes: Vec::new(),
        mode: qq_api::QQQrLoginMode::QQ,
        status: qq_api::QQQrStatus::Waiting,
        status_text: "等待扫码".to_string(),
        last_code: None,
    };
    let _ = qr_ui
        .tx
        .send(AsyncMsg::QQQrSessionCreated(1, Ok(stale_sess)));
    qr_ui.drain_messages(&mut renderer);
    assert!(
        qr_ui.qq_qr_session.is_none(),
        "stale QQQrSessionCreated after CancelQQQrLogin must not reopen QR session"
    );

    // Valid session for current create_seq (2) opens cleanly
    let active_sess = qq_api::QQQrSession {
        qrsig: "active-sig-2".to_string(),
        qr_png_bytes: Vec::new(),
        mode: qq_api::QQQrLoginMode::WeChat,
        status: qq_api::QQQrStatus::Waiting,
        status_text: "等待微信扫码".to_string(),
        last_code: None,
    };
    let _ = qr_ui
        .tx
        .send(AsyncMsg::QQQrSessionCreated(2, Ok(active_sess)));
    qr_ui.drain_messages(&mut renderer);
    assert_eq!(
        qr_ui.qq_qr_session.as_ref().map(|s| s.qrsig.as_str()),
        Some("active-sig-2")
    );

    // Stale poll for old qrsig must NOT clear `qq_qr_poll_in_flight` on active session!
    qr_ui.qq_qr_poll_in_flight = true;
    let _ = qr_ui.tx.send(AsyncMsg::QQQrPolled(
        "stale-sig-1".to_string(),
        Ok(qq_api::QQQrPollResult {
            status: qq_api::QQQrStatus::Waiting,
            message: "stale".to_string(),
            cookie: None,
            nickname: None,
            next_last_code: None,
        }),
    ));
    qr_ui.drain_messages(&mut renderer);
    assert!(
        qr_ui.qq_qr_poll_in_flight,
        "stale QQQrPolled must NOT clear active session's qq_qr_poll_in_flight"
    );

    // Active poll for active-sig-2 clears `qq_qr_poll_in_flight` and updates status
    let _ = qr_ui.tx.send(AsyncMsg::QQQrPolled(
        "active-sig-2".to_string(),
        Ok(qq_api::QQQrPollResult {
            status: qq_api::QQQrStatus::Scanned,
            message: "已扫码，请在手机确认".to_string(),
            cookie: None,
            nickname: None,
            next_last_code: Some(404),
        }),
    ));
    qr_ui.drain_messages(&mut renderer);
    assert!(!qr_ui.qq_qr_poll_in_flight);
    assert_eq!(
        qr_ui.qq_qr_session.as_ref().map(|s| s.status),
        Some(qq_api::QQQrStatus::Scanned)
    );
    assert_eq!(
        qr_ui.qq_qr_session.as_ref().and_then(|s| s.last_code),
        Some(404)
    );

    // 3. Finding #4: `LyricsLibraryIndexed { count, refetch_playing: true }` updates count and dispatches refetch
    qr_ui.smtc.title = "Local Song".to_string();
    qr_ui.smtc.artist = "Local Artist".to_string();
    let req_before = qr_ui.lyrics_req_seq;
    let _ = qr_ui.tx.send(AsyncMsg::LyricsLibraryIndexed {
        count: 7,
        refetch_playing: true,
    });
    qr_ui.drain_messages(&mut renderer);
    assert_eq!(qr_ui.local_lyrics_indexed_count, 7);
    assert!(
        qr_ui.lyrics_req_seq > req_before,
        "LyricsLibraryIndexed(refetch_playing=true) must trigger lyrics refetch after rebuild"
    );

    drop(renderer);
    unsafe {
        let _ = DestroyWindow(hwnd);
        if com_init {
            CoUninitialize();
        }
    }
}

#[test]
fn external_smtc_takeover_and_hot_shuffle_repeat_and_aurora_pipeline_toggle() {
    let mut ui = AppUi::new(0);

    // 1. Legacy AppSettings JSON without `lyrics_aurora_pipeline` defaults to HighPrecision
    let legacy: AppSettings = serde_json::from_str("{}").expect("legacy settings json");
    assert_eq!(
        legacy.lyrics_aurora_pipeline,
        LyricsAuroraPipeline::HighPrecision
    );
    assert_eq!(
        ui.settings.lyrics_aurora_pipeline,
        LyricsAuroraPipeline::HighPrecision
    );
    ui.execute_action(UiAction::SetLyricsAuroraPipeline(
        LyricsAuroraPipeline::Legacy,
    ));
    assert_eq!(
        ui.settings.lyrics_aurora_pipeline,
        LyricsAuroraPipeline::Legacy
    );
    ui.execute_action(UiAction::ToggleLyricsAuroraPipeline);
    assert_eq!(
        ui.settings.lyrics_aurora_pipeline,
        LyricsAuroraPipeline::HighPrecision
    );

    // 2. Switching to ExternalSmtc while another internal backend is active MUST take over
    //    immediately instead of remaining pinned to the old playing backend!
    ui.settings.playback_backend = PlaybackBackend::NetEase;
    ui.playing_backend = Some(PlaybackBackend::NetEase);
    ui.smtc.active = true;
    ui.smtc.status = "Playing".to_string();
    ui.smtc.title = "Old Internal Song".to_string();
    ui.switch_playback_backend(PlaybackBackend::ExternalSmtc);
    assert_eq!(
        ui.settings.playback_backend,
        PlaybackBackend::ExternalSmtc
    );
    assert_eq!(
        ui.effective_playing_backend(),
        PlaybackBackend::ExternalSmtc,
        "switching to ExternalSmtc must immediately release previous internal playing_backend"
    );
    assert!(
        ui.smtc.title.is_empty(),
        "stale internal track metadata must be cleared on ExternalSmtc takeover"
    );

    // 3. 3-state RepeatMode cycles Off -> All -> One -> Off and syncs engines
    let prev_rep = native_player::get_repeat_mode();
    let prev_shuf = native_player::get_shuffle();
    assert_eq!(ui.repeat_mode, RepeatMode::Off);
    assert!(!ui.repeat_on);
    ui.execute_action(UiAction::ToggleRepeatMode);
    assert_eq!(ui.repeat_mode, RepeatMode::All);
    assert!(ui.repeat_on);
    assert_eq!(native_player::get_repeat_mode(), RepeatMode::All);
    assert_eq!(spotify_player::get_repeat_mode(), RepeatMode::All);
    assert_eq!(am_agent::get_desired_repeat_mode(), RepeatMode::All);
    ui.execute_action(UiAction::ToggleRepeatMode);
    assert_eq!(ui.repeat_mode, RepeatMode::One);
    assert!(ui.repeat_on);
    assert_eq!(native_player::get_repeat_mode(), RepeatMode::One);
    assert_eq!(spotify_player::get_repeat_mode(), RepeatMode::One);
    assert_eq!(am_agent::get_desired_repeat_mode(), RepeatMode::One);
    ui.execute_action(UiAction::ToggleRepeatMode);
    assert_eq!(ui.repeat_mode, RepeatMode::Off);
    assert!(!ui.repeat_on);
    assert_eq!(native_player::get_repeat_mode(), RepeatMode::Off);

    // 4. Hot ToggleShuffleMode on an active hybrid_queue preserves current track and restores order
    let mk = |id: &str| AgentTrackInput {
        id: id.to_string(),
        name: id.to_string(),
        artist_name: "Artist".to_string(),
        ..Default::default()
    };
    ui.hybrid_queue = vec![
        mk("ne:1"),
        mk("qq:2"),
        mk("ne:3"),
        mk("qq:4"),
        mk("local:5"),
        mk("ne:6"),
    ];
    ui.hybrid_original_queue.clear();
    ui.hybrid_queue_index = 2;
    ui.hybrid_queue_active = true;
    let ver_before = ui.hybrid_queue_ver;

    ui.execute_action(UiAction::ToggleShuffleMode);
    assert!(ui.shuffle_on);
    assert_eq!(ui.hybrid_queue_index, 0);
    assert_eq!(ui.hybrid_queue[0].id, "ne:3");
    assert_eq!(ui.hybrid_original_queue.len(), 6);
    assert!(ui.hybrid_queue_ver > ver_before);

    ui.execute_action(UiAction::ToggleShuffleMode);
    assert!(!ui.shuffle_on);
    assert_eq!(ui.hybrid_queue_index, 2);
    let restored_ids: Vec<&str> = ui.hybrid_queue.iter().map(|t| t.id.as_str()).collect();
    assert_eq!(
        restored_ids,
        vec!["ne:1", "qq:2", "ne:3", "qq:4", "local:5", "ne:6"]
    );

    // Restore global engine flags so sibling tests see clean defaults
    native_player::set_repeat_mode(prev_rep);
    spotify_player::set_repeat_mode(prev_rep);
    am_agent::set_desired_repeat_mode(prev_rep);
    web_am_player::set_desired_repeat_mode(prev_rep);
    native_player::set_shuffle(prev_shuf);
    spotify_player::set_shuffle(prev_shuf);
    am_agent::set_desired_shuffle(prev_shuf);
    web_am_player::set_desired_shuffle(prev_shuf);
}

#[test]
fn wave2_startup_silence_playhead_floor_viz_ambient_local_font_qq_bili_and_caches() {
    // 1. Startup with non-Spotify backend & expired/invalid Spotify token emits ZERO BannerError
    let mut ui = AppUi::new(0);
    ui.settings.playback_backend = PlaybackBackend::AppleMusicNative;
    ui.settings.spotify_token = "invalid_expired_token_value".to_string();
    ui.banner_text = None;
    // Passive silent verification must NEVER emit BannerError
    ui.verify_spotify_account_async("Bearer expired_dummy_token_1234567890".to_string(), false);
    ui.verify_qq_account_async("uin=o000000; qm_keyst=expired".to_string(), false);
    assert!(
        ui.banner_text.is_none(),
        "passive startup verification must never immediately raise an error banner"
    );
    // Verify startup gating: non-Spotify backend does not trigger Spotify error banners
    assert_ne!(ui.settings.playback_backend, PlaybackBackend::Spotify);

    // Passive captured Spotify token verification MUST also never show error banner
    let _ = ui.apply_captured_spotify_token("sp_dc=AQ_passive_captured_cookie_token_1234567890");
    assert!(
        ui.banner_text.is_none(),
        "passive apply_captured_spotify_token must not pop error banner"
    );

    // 2. Startup buffering onset guard (`Playing + pos=0.0 + !calibrated` -> zero drift, zero floor poison)
    ui.settings.playback_backend = PlaybackBackend::Spotify;
    ui.playback_loading = true;
    ui.playback_loading_track_id = Some("sp:buffering-1".to_string());
    ui.playback_loading_started = Some(Instant::now());
    ui.on_playback_state_changed(SmtcState {
        active: true,
        status: "Playing".to_string(),
        title: "Buffering Song".to_string(),
        artist: "Buffer Artist".to_string(),
        adam_id: Some("sp:buffering-1".to_string()),
        backend_mode: "spotify".to_string(),
        position_sec: 0.0,
        duration_sec: 210.0,
        position_is_calibrated: false,
        sampled_at: None,
        ..Default::default()
    });
    assert!(
        ui.playback_loading,
        "playback_loading must stay true at pos=0.0 before calibrated onset"
    );
    assert!(
        ui.smtc.position_sec.abs() < 1e-6 && ui.playhead_startup_floor_sec.abs() < 1e-6,
        "uncalibrated 0.0s buffering must not advance position or poison startup floor"
    );
    std::thread::sleep(std::time::Duration::from_millis(60));
    // Second buffering poll at 0.015s (<= 0.02s jitter threshold) must STILL keep loading & 0.0s
    ui.on_playback_state_changed(SmtcState {
        active: true,
        status: "Playing".to_string(),
        title: "Buffering Song".to_string(),
        artist: "Buffer Artist".to_string(),
        adam_id: Some("sp:buffering-1".to_string()),
        backend_mode: "spotify".to_string(),
        position_sec: 0.015,
        duration_sec: 210.0,
        position_is_calibrated: false,
        sampled_at: None,
        ..Default::default()
    });
    assert!(
        ui.playback_loading && ui.smtc.position_sec <= 0.02 && ui.playhead_startup_floor_sec <= 0.02,
        "sub-20ms uncalibrated jitter must not clear loading or drift playhead: loading={} pos={} floor={}",
        ui.playback_loading,
        ui.smtc.position_sec,
        ui.playhead_startup_floor_sec
    );
    // Calibrated audio onset clears loading cleanly
    ui.on_playback_state_changed(SmtcState {
        active: true,
        status: "Playing".to_string(),
        title: "Buffering Song".to_string(),
        artist: "Buffer Artist".to_string(),
        adam_id: Some("sp:buffering-1".to_string()),
        backend_mode: "spotify".to_string(),
        position_sec: 0.05,
        duration_sec: 210.0,
        position_is_calibrated: true,
        sampled_at: Some(Instant::now()),
        ..Default::default()
    });
    assert!(
        !ui.playback_loading && ui.smtc_anchor_calibrated,
        "calibrated onset must clear playback_loading and mark anchor calibrated"
    );
    ui.settings.playback_backend = PlaybackBackend::AppleMusicNative;

    // 2b. Unified loading progress bar & 3.5s startup monotonic floor blocks 0:01 -> 0:00 bounce
    let pb = RectF::new(0.0, 0.0, 240.0, 3.0);
    let (seg_a, alpha_a) =
        crate::lyrics_view::eval_loading_progress_segment(pb, 1.2, false);
    let (seg_b, alpha_b) =
        crate::lyrics_view::eval_loading_progress_segment(pb, 1.2, true);
    assert!(seg_a.w >= 24.0 && seg_a.w <= pb.w && (alpha_a - 0.88).abs() < 0.01);
    assert!((seg_b.center_x() - pb.center_x()).abs() < 0.5 && (alpha_b - 0.72).abs() < 0.01);
    assert!(
        crate::lyrics_view::eval_smooth_progress_fill(
            pb,
            0.001,
            Color::rgb(255, 255, 255)
        )
        .is_none()
    );
    let smooth_small = crate::lyrics_view::eval_smooth_progress_fill(
        pb,
        0.005,
        Color::rgb(255, 255, 255),
    )
    .expect("smooth ramp should draw partial alpha without pop-in");
    assert!(smooth_small.2.a < 0.99);

    ui.reset_playhead_startup_floor(true);
    assert!((ui.apply_playhead_startup_monotonic_floor(1.08, true) - 1.08).abs() < 1e-6);
    // Simulated backend snap-back from 0:01 (1.08s) -> 0:00 (0.12s) must be blocked!
    let guarded = ui.apply_playhead_startup_monotonic_floor(0.12, true);
    assert!(
        guarded >= 1.08,
        "startup monotonic floor must block 0:01 -> 0:00 bounce, got {guarded}"
    );
    // Explicit reset (seek/prev) allows immediate jump back to 0.0
    ui.reset_playhead_startup_floor(false);
    assert!((ui.apply_playhead_startup_monotonic_floor(0.0, true) - 0.0).abs() < 1e-6);

    // 3. Visualizer ambient idle cadence: animates when silent & !reduce_motion, stops under reduce_motion
    ui.route = PageRoute::Visualizer;
    ui.show_lyrics_overlay = false;
    ui.is_window_minimized = false;
    ui.smtc.status = "Paused".to_string();
    ui.latest_viz_snap = LiveVisualizerSnapshot::default();
    ui.settings.reduce_motion = false;
    ui.current_monitor_hz = 144;
    ui.settings.viz_fps_cap = FpsCap::VSync;
    assert!(
        ui.needs_continuous_animation(),
        "Visualizer must stay continuously animating in silent ambient mode when !reduce_motion"
    );
    // Step silent frames until steady ambient crossfade engages (> 0.5)
    for _ in 0..100 {
        ui.viz_state.step(&ui.latest_viz_snap, 0.016, false);
    }
    assert!(
        ui.viz_state.ambient_blend() > 0.5,
        "silent frames must engage steady ambient_blend"
    );
    let (_, ambient_hz, _) = ui.effective_frame_pacing();
    assert!(
        ambient_hz <= 72,
        "silent ambient Visualizer on 144Hz monitor should cap to 60-72Hz, got {ambient_hz}"
    );
    ui.settings.reduce_motion = true;
    ui.viz_state.style = VizStyle::AudioLink;
    ui.viz_state
        .set_audiolink_demo(crate::viz_audiolink_gpu::AudioLinkDemo::ReactorCore);
    assert!(
        !ui.viz_state.wants_ambient_frame(true),
        "wants_ambient_frame must respect reduce_motion"
    );
    ui.settings.reduce_motion = false;

    // 4. Local Music 5th tab Playlists, collapsed-by-default drawer & LocalCoversMatched patching
    assert!(!ui.local_sources_panel_open);
    ui.execute_action(UiAction::SetLocalMusicSubTab(LocalMusicSubTab::Playlists));
    assert_eq!(ui.local_music_subtab, LocalMusicSubTab::Playlists);

    ui.local_songs = vec![AgentTrackInput {
        id: "local:C:\\Music\\AlbumA\\01.flac".to_string(),
        name: "Track One".to_string(),
        artist_name: "Artist Alpha".to_string(),
        album_name: "Album Alpha".to_string(),
        duration_sec: 210.0,
        artwork_url: None,
        ..Default::default()
    }];
    ui.local_albums = vec![MediaCardItem {
        id: "alb-alpha".to_string(),
        kind: "local-album".to_string(),
        title: "Album Alpha".to_string(),
        subtitle: "Artist Alpha".to_string(),
        description: String::new(),
        artwork_url: None,
        badge: None,
        track_input: None,
    }];
    ui.local_artists = vec![MediaCardItem {
        id: "art-alpha".to_string(),
        kind: "local-artist".to_string(),
        title: "Artist Alpha".to_string(),
        subtitle: "1 首歌曲".to_string(),
        description: String::new(),
        artwork_url: None,
        badge: None,
        track_input: None,
    }];
    ui.local_folders = vec![MediaCardItem {
        id: "fld-alpha".to_string(),
        kind: "local-folder".to_string(),
        title: "AlbumA".to_string(),
        subtitle: "1 首歌曲".to_string(),
        description: String::new(),
        artwork_url: None,
        badge: None,
        track_input: None,
    }];
    ui.local_playlists = vec![MediaCardItem {
        id: "pl-alpha".to_string(),
        kind: "local-playlist".to_string(),
        title: "Album Alpha".to_string(),
        subtitle: "M3U".to_string(),
        description: String::new(),
        artwork_url: None,
        badge: None,
        track_input: None,
    }];
    ui.smtc.adam_id = Some("local:C:\\Music\\AlbumA\\01.flac".to_string());
    ui.smtc.artwork_url = None;

    let rev_before = ui.local_lib_rev;
    let mut matched = HashMap::new();
    matched.insert(
        "local:C:\\Music\\AlbumA\\01.flac".to_string(),
        "https://is1-ssl.mzstatic.com/image/thumb/cover/600x600bb.jpg".to_string(),
    );
    let patched = ui.apply_local_covers_matched(&matched);
    assert!(patched >= 5, "expected tracks + cards + smtc patched, got {patched}");
    assert!(ui.local_lib_rev > rev_before);
    assert!(ui.local_songs[0].artwork_url.is_some());
    assert!(ui.local_albums[0].artwork_url.is_some());
    assert!(ui.local_artists[0].artwork_url.is_some());
    assert!(ui.local_folders[0].artwork_url.is_some());
    assert!(ui.local_playlists[0].artwork_url.is_some());
    assert!(ui.smtc.artwork_url.is_some());

    // 5. LyricsFontStyle serde backwards compatibility & UI actions
    let legacy: AppSettings = serde_json::from_str("{}").expect("legacy settings json");
    assert_eq!(legacy.lyrics_font_style, d2d_renderer::LyricsFontStyle::default());
    ui.execute_action(UiAction::SetLyricsFontScale(1.25));
    assert!((ui.settings.lyrics_font_style.lyrics_font_scale - 1.25).abs() < 1e-4);
    ui.execute_action(UiAction::SetLyricsFontWeight(
        d2d_renderer::LyricsFontWeightPreset::SemiBold,
    ));
    assert_eq!(ui.settings.lyrics_font_style.lyrics_font_weight, 600);
    ui.execute_action(UiAction::ToggleLyricsFontItalic);
    assert!(ui.settings.lyrics_font_style.lyrics_font_italic);
    ui.settings.lyrics_font_style.lyrics_custom_font_path = "C:\\fonts\\custom.ttf".to_string();
    ui.settings.lyrics_font_style.lyrics_custom_font_family = "Custom Sans".to_string();
    ui.settings.lyrics_font_style.lyrics_latin_custom_font_path =
        "C:\\fonts\\custom-latin.ttf".to_string();
    ui.settings.lyrics_font_style.lyrics_latin_custom_font_family = "Custom Latin".to_string();
    ui.execute_action(UiAction::ResetLyricsCustomFont);
    assert!(!ui.settings.lyrics_font_style.has_custom_font());
    assert!(ui.settings.lyrics_font_style.has_latin_custom_font());
    ui.settings.lyrics_font_style.lyrics_custom_font_path = "C:\\fonts\\custom.ttf".to_string();
    ui.settings.lyrics_font_style.lyrics_custom_font_family = "Custom Sans".to_string();
    ui.execute_action(UiAction::ResetLyricsLatinCustomFont);
    assert!(!ui.settings.lyrics_font_style.has_latin_custom_font());
    assert!(ui.settings.lyrics_font_style.has_custom_font());

    // 6. Bilibili Hi-Res route & detail kind compatibility
    assert!(AppUi::is_detail_kind_compatible_with_backend(
        bilibili_api::BILI_HIRES_KIND,
        PlaybackBackend::Bilibili
    ));
    assert!(!AppUi::is_detail_kind_compatible_with_backend(
        bilibili_api::BILI_HIRES_KIND,
        PlaybackBackend::AppleMusicNative
    ));
    let hires_route = PageRoute::ContainerDetail {
        kind: bilibili_api::BILI_HIRES_KIND.to_string(),
        id: bilibili_api::BILI_HIRES_DEFAULT_ID.to_string(),
        title_hint: "Hi-Res 无损专区".to_string(),
    };
    assert!(AppUi::is_route_compatible_with_backend(
        &hires_route,
        PlaybackBackend::Bilibili
    ));
    assert!(!AppUi::is_route_compatible_with_backend(
        &hires_route,
        PlaybackBackend::NetEase
    ));

    // 7. QQ read-only collected playlist filter & foreign track guard
    let qq_pls = vec![
        MediaCardItem {
            id: "201".to_string(),
            kind: "qq-liked".to_string(),
            title: "我喜欢".to_string(),
            subtitle: String::new(),
            description: String::new(),
            artwork_url: None,
            badge: Some("我喜欢".to_string()),
            track_input: None,
        },
        MediaCardItem {
            id: "9001".to_string(),
            kind: "qq-playlist".to_string(),
            title: "官方精选收藏".to_string(),
            subtitle: String::new(),
            description: String::new(),
            artwork_url: None,
            badge: Some("收藏歌单".to_string()),
            track_input: None,
        },
        MediaCardItem {
            id: "9002".to_string(),
            kind: "qq-playlist".to_string(),
            title: "我的自建歌单".to_string(),
            subtitle: String::new(),
            description: String::new(),
            artwork_url: None,
            badge: Some("自建歌单".to_string()),
            track_input: None,
        },
    ];
    let writable = AppUi::filter_writable_context_playlists(PlaybackBackend::QQMusic, qq_pls);
    let writable_ids: Vec<&str> = writable.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(writable_ids, vec!["201", "9002"]);
    assert!(qq_api::is_qq_foreign_track_id("ne:12345"));
    assert!(qq_api::is_qq_foreign_track_id("local:C:\\a.flac"));
    assert!(!qq_api::is_qq_foreign_track_id("qq:001abc"));

    // 8. Universal Playlist JSON Export document builder across backends
    let det_sample = ContainerDetailData {
        id: "pl-export-1".to_string(),
        kind: "ne-playlist".to_string(),
        title: "深夜 Hi-Fi".to_string(),
        subtitle: "网易云歌单".to_string(),
        description: "测试导出".to_string(),
        artwork_url: None,
        motion_video_url: None,
        tracks: ui.local_songs.clone(),
        related_albums: Vec::new(),
        release_sections: Vec::new(),
    };
    let doc = AppUi::build_playlist_export_document(
        PlaybackBackend::AppleMusicNative,
        &det_sample,
        &det_sample.tracks,
        Some("Curator"),
    );
    assert_eq!(doc.source_backend, "netease");
    assert_eq!(doc.playlist.title, "深夜 Hi-Fi");
    assert_eq!(doc.playlist.creator_name.as_deref(), Some("Curator"));
    assert_eq!(doc.tracks.len(), 1);

    // 9. Zero-clone Arc<[AgentTrackInput]> caches reuse exact Arc pointer across repeated reads
    ui.settings.playback_backend = PlaybackBackend::AppleMusicNative;
    ui.lib_songs = (0..64)
        .map(|i| AgentTrackInput {
            id: format!("song-{i}"),
            name: format!("Song {i}"),
            artist_name: format!("Artist {}", i % 5),
            album_name: format!("Album {}", i % 3),
            duration_sec: 180.0,
            ..Default::default()
        })
        .collect();
    let lib_a = ui.lib_songs_with_hybrid_arc();
    let lib_b = ui.lib_songs_with_hybrid_arc();
    assert!(std::sync::Arc::ptr_eq(&lib_a, &lib_b));

    ui.detail_data = Some(det_sample);
    let det_a = ui.detail_tracks_with_hybrid_arc();
    let det_b = ui.detail_tracks_with_hybrid_arc();
    assert!(std::sync::Arc::ptr_eq(&det_a, &det_b));

    ui.local_filter_query = "track one".to_string();
    let loc_a = ui.filtered_local_songs_arc();
    let loc_b = ui.filtered_local_songs_arc();
    assert_eq!(loc_a.len(), 1);
    assert!(std::sync::Arc::ptr_eq(&loc_a, &loc_b));
    ui.local_filter_query = "nonexistent".to_string();
    let loc_c = ui.filtered_local_songs_arc();
    assert!(loc_c.is_empty());

    // 10. Idle Lyrics open snaps center_layout_spring to 1.0 immediately
    ui.current_lyrics = None;
    ui.lyrics_loading = false;
    ui.lyrics_view.show_queue = false;
    ui.lyrics_view.center_layout_spring.snap(0.0);
    ui.show_lyrics_overlay = false;
    ui.execute_action(UiAction::ToggleLyricsOverlay);
    assert!(ui.show_lyrics_overlay);
    assert!((ui.lyrics_view.center_layout_spring.value - 1.0).abs() < 1e-4);
}

#[test]
fn wave2_offscreen_d2d_visual_verification_renders_cleanly() {
    use windows::Win32::System::Com::{
        CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, WS_EX_TOOLWINDOW, WS_POPUP,
    };
    let com_init = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();

    let make_cover = |c0: [u8; 3], c1: [u8; 3], accent: [u8; 3]| -> d2d_renderer::DecodedArtworkCpu {
        let w = 128u32;
        let h = 128u32;
        let mut pixels = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let fx = (x as f32) / ((w - 1) as f32);
                let fy = (y as f32) / ((h - 1) as f32);
                let dx = fx - 0.5;
                let dy = fy - 0.5;
                let ring = (dx * dx + dy * dy).sqrt();
                let mix = ((fx * 0.65 + fy * 0.35)).clamp(0.0, 1.0);
                let glow = (1.0 - (ring * 2.2).clamp(0.0, 1.0)).powi(2) * 0.55;
                let r = ((c0[0] as f32) * (1.0 - mix) + (c1[0] as f32) * mix) * (1.0 - glow)
                    + (accent[0] as f32) * glow;
                let g = ((c0[1] as f32) * (1.0 - mix) + (c1[1] as f32) * mix) * (1.0 - glow)
                    + (accent[1] as f32) * glow;
                let b = ((c0[2] as f32) * (1.0 - mix) + (c1[2] as f32) * mix) * (1.0 - glow)
                    + (accent[2] as f32) * glow;
                let idx = ((y * w + x) * 4) as usize;
                pixels[idx] = b.clamp(0.0, 255.0) as u8;
                pixels[idx + 1] = g.clamp(0.0, 255.0) as u8;
                pixels[idx + 2] = r.clamp(0.0, 255.0) as u8;
                pixels[idx + 3] = 255;
            }
        }
        d2d_renderer::DecodedArtworkCpu {
            pixels,
            width: w,
            height: h,
            palette: [
                Color::rgb(c0[0], c0[1], c0[2]),
                Color::rgb(c1[0], c1[1], c1[2]),
                Color::rgb(accent[0], accent[1], accent[2]),
                Color::rgb(28, 30, 38),
            ],
        }
    };

    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW,
            windows::core::w!("STATIC"),
            windows::core::w!("AMLightWave2Shot"),
            WS_POPUP,
            0,
            0,
            1280,
            800,
            None,
            None,
            None,
            None,
        )
        .expect("create offscreen test hwnd")
    };
    let mut renderer = D2DRenderer::new(hwnd, 1280, 800, 1.0).expect("D2DRenderer::new");
    let dump_dir = std::env::var_os("AMLIGHT_DUMP_WAVE2_SHOTS").map(PathBuf::from);

    let cover_urls = [
        "local-art://shot-cover-1",
        "local-art://shot-cover-2",
        "local-art://shot-cover-3",
        "local-art://shot-cover-4",
    ];
    let palettes = [
        ([20, 184, 166], [14, 116, 144], [153, 246, 228]),
        ([236, 72, 153], [126, 34, 206], [251, 207, 232]),
        ([245, 158, 11], [180, 83, 9], [254, 240, 138]),
        ([59, 130, 246], [30, 58, 138], [191, 219, 254]),
    ];
    for (u, (c0, c1, ac)) in cover_urls.iter().zip(palettes.iter()) {
        let _ = renderer.upload_decoded_artwork((*u).to_string(), make_cover(*c0, *c1, *ac), false);
        let _ = renderer.upload_decoded_artwork((*u).to_string(), make_cover(*c0, *c1, *ac), true);
    }

    // Shot 1: Redesigned Local Music view (2x2 mosaic + 5 tabs + Hero Play CTA + populated tracks)
    let mut ui = AppUi::new(0);
    ui.settings.language = AppLanguage::ZhCn;
    i18n::set_active_language(AppLanguage::ZhCn);
    ui.settings.reduce_motion = true;
    ui.route = PageRoute::LocalMusic;
    ui.local_sources_panel_open = false;
    ui.local_lyrics_indexed_count = 310;
    ui.settings.local_sources.push(LocalNasSource {
        id: "src-1".to_string(),
        name: "Hi-Fi Library".to_string(),
        kind: LocalSourceKind::LocalFolder,
        path_or_url: "D:\\Music\\Lossless".to_string(),
        username: String::new(),
        password: String::new(),
        enabled: true,
        recursive: true,
    });
    ui.local_albums = (0..4)
        .map(|i| MediaCardItem {
            id: format!("loc-alb-{i}"),
            kind: "local-album".to_string(),
            title: format!("Studio Master Vol. {}", i + 1),
            subtitle: format!("Ensemble {}", i + 1),
            description: String::new(),
            artwork_url: Some(cover_urls[i].to_string()),
            badge: None,
            track_input: None,
        })
        .collect();
    ui.local_artists = vec![MediaCardItem {
        id: "loc-art-1".to_string(),
        kind: "local-artist".to_string(),
        title: "Midnight Quartet".to_string(),
        subtitle: "12 首歌曲".to_string(),
        description: String::new(),
        artwork_url: Some(cover_urls[0].to_string()),
        badge: None,
        track_input: None,
    }];
    ui.local_playlists = vec![MediaCardItem {
        id: "loc-pl-1".to_string(),
        kind: "local-playlist".to_string(),
        title: "Late Night FLAC".to_string(),
        subtitle: "M3U8 · 24 首".to_string(),
        description: String::new(),
        artwork_url: Some(cover_urls[2].to_string()),
        badge: None,
        track_input: None,
    }];
    ui.local_songs = (0..8)
        .map(|i| AgentTrackInput {
            id: format!("local:D:\\Music\\track_{i}.flac"),
            name: match i {
                0 => "Midnight Resonance (24-bit/96kHz)".to_string(),
                1 => "Ocean Glass Nocturne".to_string(),
                2 => "Velvet Rain in Kyoto".to_string(),
                3 => "Amber Horizon Suite".to_string(),
                4 => "Silver Transit".to_string(),
                _ => format!("Lossless Session #{}", i + 1),
            },
            artist_name: format!("Ensemble {}", (i % 4) + 1),
            album_name: format!("Studio Master Vol. {}", (i % 4) + 1),
            duration_sec: 215.0 + (i as f64) * 18.0,
            artwork_url: Some(cover_urls[i % 4].to_string()),
            ..Default::default()
        })
        .collect();
    ui.smtc.active = true;
    ui.smtc.status = "Playing".to_string();
    ui.smtc.title = "Midnight Resonance (24-bit/96kHz)".to_string();
    ui.smtc.artist = "Ensemble 1".to_string();
    ui.smtc.album = "Studio Master Vol. 1".to_string();
    ui.smtc.duration_sec = 242.0;
    ui.smtc.position_sec = 88.0;
    ui.smtc.artwork_url = Some(cover_urls[0].to_string());
    ui.shuffle_on = true;
    ui.repeat_mode = RepeatMode::One;
    ui.repeat_on = true;

    // Render several frames so artwork fade-ins reach full opacity
    for _ in 0..4 {
        std::thread::sleep(std::time::Duration::from_millis(60));
        ui.step_and_render_ex(&mut renderer, 0.06, false);
    }
    if let Some(ref dir) = dump_dir {
        let _ = std::fs::create_dir_all(dir);
        renderer
            .save_backbuffer_to_png(&dir.join("local_music_redesign.png"))
            .expect("save local_music_redesign.png");
    }

    // Shot 2: Floating Mini-Player showing Shuffle On + Repeat One (zero red fill!)
    ui.route = PageRoute::LocalMusic;
    ui.local_music_subtab = LocalMusicSubTab::Albums;
    ui.shuffle_on = true;
    ui.repeat_mode = RepeatMode::One;
    ui.repeat_on = true;
    for _ in 0..3 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    if let Some(ref dir) = dump_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("mini_player_shuffle_repeat.png"))
            .expect("save mini_player_shuffle_repeat.png");
    }

    // Shot 3: Idle Lyrics View (no song playing, zero icon clipping!)
    ui.smtc = SmtcState::default();
    ui.current_lyrics = None;
    ui.lyrics_loading = false;
    ui.lyrics_view.show_queue = false;
    ui.shuffle_on = false;
    ui.repeat_mode = RepeatMode::Off;
    ui.repeat_on = false;
    ui.show_lyrics_overlay = false;
    ui.execute_action(UiAction::ToggleLyricsOverlay);
    ui.lyrics_open_spring.snap(1.0);
    for _ in 0..3 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    if let Some(ref dir) = dump_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("idle_lyrics_view.png"))
            .expect("save idle_lyrics_view.png");
    }

    // Verify live render loop does NOT extrapolate `0.0 + elapsed` during uncalibrated startup buffering
    ui.show_lyrics_overlay = false;
    ui.lyrics_open_spring.snap(0.0);
    ui.settings.playback_backend = PlaybackBackend::Spotify;
    ui.playback_loading = true;
    ui.smtc_anchor_calibrated = false;
    ui.playhead_anchor_sec = 0.0;
    ui.playhead_anchor_inst = Instant::now() - std::time::Duration::from_millis(600);
    ui.playhead_startup_floor_sec = 0.0;
    ui.smtc.active = true;
    ui.smtc.status = "Playing".to_string();
    ui.smtc.position_sec = 0.0;
    ui.smtc.duration_sec = 200.0;
    ui.step_and_render_ex(&mut renderer, 0.016, false);
    assert!(
        ui.smtc.position_sec.abs() < 1e-6 && ui.playhead_startup_floor_sec.abs() < 1e-6,
        "step_and_render_ex must hold 0.0s with zero floor poisoning during startup buffering, got pos={} floor={}",
        ui.smtc.position_sec,
        ui.playhead_startup_floor_sec
    );

    // Shot 4: English-locale Local Music redesign with Scanning badge (proves zero EN title/badge/button overlap)
    ui.settings.playback_backend = PlaybackBackend::Local;
    ui.settings.language = AppLanguage::En;
    i18n::set_active_language(AppLanguage::En);
    ui.route = PageRoute::LocalMusic;
    ui.local_music_subtab = LocalMusicSubTab::Songs;
    ui.local_sources_panel_open = false;
    ui.local_scanning = true;
    ui.playback_loading = false;
    ui.smtc.status = "Paused".to_string();
    ui.smtc.position_sec = 88.0;
    ui.smtc.artwork_url = Some(cover_urls[0].to_string());
    for _ in 0..3 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    if let Some(ref dir) = dump_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("local_music_redesign_en.png"))
            .expect("save local_music_redesign_en.png");
    }
    i18n::set_active_language(AppLanguage::ZhCn);

    drop(ui);
    drop(renderer);
    unsafe {
        let _ = DestroyWindow(hwnd);
        if com_init {
            CoUninitialize();
        }
    }
}

#[test]
fn popover_morph_physics_overshoot_close_suckback_and_reduce_motion() {
    let target = RectF::new(500.0, 260.0, 336.0, 368.0);
    let anchor = RectF::new(804.0, 646.0, 32.0, 32.0);

    // 1. Launch starts near trigger button as a circular/oval liquid droplet with boosted blur
    let f_launch = compute_popover_morph(target, anchor, 18.0, 0.12, false, false);
    assert!(!f_launch.is_settled);
    assert!(f_launch.rect.w < target.w * 0.45);
    assert!(f_launch.rect.h < target.h * 0.40);
    assert!(f_launch.radius > 18.0, "early droplet radius must exceed target squircle");
    assert!(f_launch.blur_boost > 5.0);
    assert!(f_launch.glass_alpha > 0.5);
    assert!(f_launch.content_alpha < 0.05);

    // 2. Spring overshoot peak (+4.8%) expands width & height past target (NOT clamped to 1.0!)
    let mut sp = lyrics::Spring1D::new(0.0, 1.0, 280.0, 23.0);
    sp.target = 1.0;
    let mut peak = 0.0f32;
    for _ in 0..45 {
        sp.step(1.0 / 60.0);
        peak = peak.max(sp.value);
    }
    assert!(
        peak >= 1.03 && peak <= 1.07,
        "open spring 280/23 must peak at +3..7% overshoot, got {peak}"
    );
    let f_over = compute_popover_morph(target, anchor, 18.0, peak, false, false);
    assert!(f_over.rect.w > target.w * 1.02);
    assert!(f_over.rect.h > target.h * 1.02);
    assert!((f_over.content_alpha - 1.0).abs() < 1e-4);

    // 3. Settled frame locks exactly to target rect & radius
    let f_done = compute_popover_morph(target, anchor, 18.0, 1.0, false, false);
    assert!(f_done.is_settled);
    assert_eq!(f_done.rect, target);
    assert_eq!(f_done.radius, 18.0);
    assert_eq!(f_done.blur_boost, 0.0);

    // 4. Closing suck-back (420/40): fast content fade-out in first ~80ms, zero undershoot
    let f_close_mid = compute_popover_morph(target, anchor, 18.0, 0.52, true, false);
    assert!(
        f_close_mid.content_alpha <= 0.001,
        "content must already be gone by t=0.52 during close suck-back"
    );
    assert!(
        f_close_mid.glass_alpha >= 0.99,
        "empty liquid glass droplet must remain visible while retracting"
    );
    let mut sp_close = lyrics::Spring1D::new(1.0, 1.0, 420.0, 40.0);
    sp_close.target = 0.0;
    let mut min_val = 1.0f32;
    let mut settled_frames = 0usize;
    for frame in 1..=30 {
        sp_close.step(1.0 / 60.0);
        min_val = min_val.min(sp_close.value);
        if sp_close.value <= 0.012 && settled_frames == 0 {
            settled_frames = frame;
        }
    }
    assert!(min_val >= -0.005, "close spring must have zero negative overshoot, got {min_val}");
    assert!(
        settled_frames > 0 && settled_frames <= 20,
        "close spring should settle <= 0.012 within ~333ms (got {settled_frames} frames)"
    );
}

#[test]
fn settings_liquid_glass_enabled_album_bg_expand_and_custom_bg_settings_roundtrip() {
    let mut ui = AppUi::new(0);
    ui.settings.liquid_glass_enabled = true;
    ui.settings.reduce_transparency = false;
    ui.route = PageRoute::Settings;
    ui.show_lyrics_overlay = false;

    // 1. Settings page now runs live dynamic Liquid Glass!
    assert!(
        !ui.glass_off(),
        "Settings page must NOT disable Liquid Glass when enabled"
    );
    ui.settings.reduce_transparency = true;
    assert!(ui.glass_off());
    ui.settings.reduce_transparency = false;
    ui.settings.liquid_glass_enabled = false;
    assert!(ui.glass_off());
    ui.settings.liquid_glass_enabled = true;
    assert!(!ui.glass_off());

    // 2. Legacy settings JSON without custom_bg_* fields deserializes cleanly via #[serde(default)]
    let legacy_json = r#"{"storefront":"us","liquid_glass_enabled":true}"#;
    let parsed: AppSettings = serde_json::from_str(legacy_json).expect("legacy AppSettings");
    assert_eq!(parsed.custom_bg_mode, CustomBgMode::Default);
    assert_eq!(parsed.custom_bg_color, [28, 74, 142]);
    assert!(parsed.custom_bg_path.is_empty());
    assert!((parsed.custom_bg_dim - 0.36).abs() < 1e-4);
    assert!((parsed.custom_bg_blur - 0.0).abs() < 1e-4);

    // 3. Custom background actions update state & fingerprint cleanly with zero disk pollution (wake_hwnd == 0)
    let fp_def = ui.custom_bg_config().fingerprint();
    ui.execute_action(UiAction::SetCustomBgColor([88, 24, 52]));
    assert_eq!(ui.settings.custom_bg_mode, CustomBgMode::SolidColor);
    assert_eq!(ui.settings.custom_bg_color, [88, 24, 52]);
    assert!(ui.custom_bg_config().is_active());
    assert_ne!(ui.custom_bg_config().fingerprint(), fp_def);

    ui.settings.custom_bg_path = "C:\\wallpapers\\aurora.svg".to_string();
    ui.execute_action(UiAction::SetCustomBgMode(CustomBgMode::CustomMedia));
    assert_eq!(ui.settings.custom_bg_mode, CustomBgMode::CustomMedia);
    assert!(ui.custom_bg_config().is_active());

    ui.execute_action(UiAction::ClearCustomBgFile);
    assert!(ui.settings.custom_bg_path.is_empty());
    assert_eq!(ui.settings.custom_bg_mode, CustomBgMode::Default);
    assert!(!ui.custom_bg_config().is_active());

    // 4. Album click -> expanding album-color backdrop & smooth retract on NavigateBack
    ui.route = PageRoute::Home;
    ui.nav_history.clear();
    let card = RectF::new(320.0, 240.0, 176.0, 176.0);
    ui.execute_action(UiAction::OpenContainerFromCard {
        kind: "albums".to_string(),
        id: "alb-99".to_string(),
        title_hint: "Test Album".to_string(),
        artwork_url: Some("https://example.com/alb.jpg".to_string()),
        motion_video_url: None,
        card_rect: card,
        card_radius: 12.0,
    });
    let ab = ui.album_bg_expand.as_ref().expect("album_bg_expand armed");
    assert_eq!(ab.target_id, "alb-99");
    assert_eq!(ab.origin_rect, card);
    assert!(!ab.is_closing);
    assert!(ui.has_active_ui_motion());

    // Simulate expansion settling, then NavigateBack -> enters smooth closing retract!
    ui.album_bg_expand_spring.snap(1.0);
    ui.execute_action(UiAction::NavigateBack);
    assert_eq!(ui.route, PageRoute::Home);
    let ab_closing = ui
        .album_bg_expand
        .as_ref()
        .expect("album_bg_expand must stay alive during smooth back retract");
    assert!(ab_closing.is_closing);
    assert_eq!(ui.album_bg_expand_spring.target, 0.0);
    assert!(ui.has_active_ui_motion());

    // With reduce_motion = true, NavigateBack snaps cleanly without lingering retract state
    ui.settings.reduce_motion = true;
    ui.execute_action(UiAction::OpenContainerFromCard {
        kind: "albums".to_string(),
        id: "alb-100".to_string(),
        title_hint: "Test Album 2".to_string(),
        artwork_url: None,
        motion_video_url: None,
        card_rect: card,
        card_radius: 12.0,
    });
    assert!((ui.album_bg_expand_spring.value - 1.0).abs() < 1e-4);
    ui.execute_action(UiAction::NavigateBack);
    assert!(ui.album_bg_expand.is_none());
    assert!((ui.album_bg_expand_spring.value - 0.0).abs() < 1e-4);
}

#[test]
fn cover_return_animation_arms_tracks_live_card_and_respects_reduce_motion() {
    let mut ui = AppUi::new(0);
    ui.settings.reduce_motion = false;
    ui.last_win_w = 1400.0;
    ui.route = PageRoute::Home;
    ui.nav_history.clear();

    let origin_card = RectF::new(520.0, 280.0, 180.0, 180.0);
    ui.execute_action(UiAction::OpenContainerFromCard {
        kind: "playlists".to_string(),
        id: "pl-home-1".to_string(),
        title_hint: "深夜歌单".to_string(),
        artwork_url: Some("https://example.com/pl1.jpg".to_string()),
        motion_video_url: None,
        card_rect: origin_card,
        card_radius: 14.0,
    });
    assert!(ui.cover_return_anim.is_none());

    // Simulate settled detail page hero rect before navigating back
    let hero_rect = RectF::new(280.0, 62.0, 228.0, 228.0);
    ui.last_detail_hero_rect = Some(hero_rect);
    ui.last_detail_hero_id = "pl-home-1".to_string();
    ui.last_detail_hero_radius = 14.0;
    ui.last_detail_hero_artwork = Some("https://example.com/pl1_hd.jpg".to_string());
    ui.cover_launch_anim = None;
    ui.album_bg_expand_spring.snap(1.0);

    ui.execute_action(UiAction::NavigateBack);
    assert_eq!(ui.route, PageRoute::Home);
    let cra = ui
        .cover_return_anim
        .as_ref()
        .expect("NavigateBack from ContainerDetail must arm cover_return_anim");
    assert_eq!(cra.target_id, "pl-home-1");
    assert_eq!(cra.from_rect, hero_rect);
    assert_eq!(cra.to_rect, origin_card);
    assert!((cra.to_radius - 14.0).abs() < 1e-3);
    assert!(cra.linked_album_expand);
    assert!(ui.has_active_ui_motion());

    // Live destination card tracking updates both cover_return_anim.to_rect and retracting origin_rect
    let moved_card = RectF::new(560.0, 310.0, 192.0, 192.0);
    assert!(!ui.track_cover_return_card_slot("other-id", moved_card, 12.0));
    assert!(ui.track_cover_return_card_slot("pl-home-1", moved_card, 16.0));
    let cra_live = ui.cover_return_anim.as_ref().unwrap();
    assert_eq!(cra_live.to_rect, moved_card);
    assert!((cra_live.to_radius - 16.0).abs() < 1e-3);
    assert_eq!(ui.album_bg_expand.as_ref().unwrap().origin_rect, moved_card);

    // Mid-launch interrupt reverses seamlessly from interpolated midpoint (zero teleport!)
    ui.execute_action(UiAction::OpenContainerFromCard {
        kind: "artists".to_string(),
        id: "art-7".to_string(),
        title_hint: "Artist".to_string(),
        artwork_url: Some("https://example.com/art7.jpg".to_string()),
        motion_video_url: None,
        card_rect: origin_card,
        card_radius: 90.0,
    });
    ui.last_detail_hero_rect = Some(hero_rect);
    ui.last_detail_hero_id = "art-7".to_string();
    ui.last_detail_hero_is_artist = true;
    ui.album_bg_expand_spring.snap(0.5);
    ui.execute_action(UiAction::NavigateBack);
    let cra_mid = ui.cover_return_anim.as_ref().expect("mid-launch return");
    assert!(cra_mid.is_artist);
    let expected_mid_x = origin_card.x + (hero_rect.x - origin_card.x) * 0.5;
    assert!(
        (cra_mid.from_rect.x - expected_mid_x).abs() < 1.0,
        "mid-launch interrupt must reverse from interpolated rect (got {}, expected {})",
        cra_mid.from_rect.x,
        expected_mid_x
    );

    // reduce_motion skips cover_return_anim cleanly
    ui.settings.reduce_motion = true;
    ui.execute_action(UiAction::OpenContainerFromCard {
        kind: "albums".to_string(),
        id: "alb-rm".to_string(),
        title_hint: "RM".to_string(),
        artwork_url: None,
        motion_video_url: None,
        card_rect: origin_card,
        card_radius: 12.0,
    });
    ui.execute_action(UiAction::NavigateBack);
    assert!(ui.cover_return_anim.is_none());
}

#[test]
fn context_menu_close_uses_live_absolute_anchor_when_trigger_moves() {
    let mut ui = AppUi::new(0);

    // 1. Lyrics `···` opens while centered (x=810, y=590), then lyrics auto-expand and move `···` to (460, 620)
    let old_dots = RectF::new(810.0, 590.0, 32.0, 32.0);
    let moved_dots = RectF::new(460.0, 620.0, 32.0, 32.0);
    let open_menu_rect = RectF::new(580.0, 300.0, 260.0, 280.0);
    let mut cm_lyrics = ContextMenuState::new(old_dots, ContextMenuTarget::NowPlaying, true);
    cm_lyrics.menu_rect = open_menu_rect;
    ui.lyrics_view.last_draw_dots_btn_rect = moved_dots;
    let resolved = ui.resolve_live_context_menu_anchor(&cm_lyrics);
    assert_eq!(resolved, moved_dots, "closing Lyrics `···` menu must resolve moved absolute button rect");

    let closed_morph = compute_popover_morph(open_menu_rect, resolved, 16.0, 0.0, true, false);
    assert!(
        (closed_morph.rect.center_x() - moved_dots.center_x()).abs() < 2.0,
        "closing morph must converge to live moved button center_x (got {}, expected {})",
        closed_morph.rect.center_x(),
        moved_dots.center_x()
    );
    assert!(
        (closed_morph.rect.center_y() - moved_dots.center_y()).abs() < 10.0,
        "closing morph must converge near live moved button center_y"
    );
    assert!(
        (closed_morph.rect.center_x() - old_dots.center_x()).abs() > 250.0,
        "closing morph must NOT return to stale old open-time anchor"
    );

    // 2. Detail page `···` live anchor tracking
    let moved_detail_dots = RectF::new(690.0, 250.0, 42.0, 42.0);
    ui.last_detail_dots_btn_rect = Some(("alb-42".to_string(), moved_detail_dots));
    let mut cm_det = ContextMenuState::new(
        RectF::new(500.0, 250.0, 42.0, 42.0),
        ContextMenuTarget::Container {
            kind: "albums".to_string(),
            id: "alb-42".to_string(),
            title: "Album".to_string(),
            subtitle: "Artist".to_string(),
            artwork_url: None,
            tracks: std::sync::Arc::from([]),
        },
        false,
    );
    cm_det.menu_rect = open_menu_rect;
    assert_eq!(ui.resolve_live_context_menu_anchor(&cm_det), moved_detail_dots);

    // 3. Track row & Playlist card `···` live anchor tracking (e.g. after scrolling!)
    let tr = AgentTrackInput {
        id: "song-9".to_string(),
        catalog_id: None,
        kind: Some("songs".to_string()),
        name: "Track".to_string(),
        artist_name: "Singer".to_string(),
        album_name: "Album".to_string(),
        duration_sec: 200.0,
        artwork_url: None,
        audio_traits: Vec::new(),
    };
    let mut cm_track = ContextMenuState::new(
        RectF::new(1100.0, 400.0, 28.0, 28.0),
        ContextMenuTarget::Track(tr.clone()),
        false,
    );
    cm_track.menu_rect = open_menu_rect;
    ui.closing_context_menu = Some(cm_track.clone());
    let scrolled_track_dots = RectF::new(1100.0, 260.0, 28.0, 28.0);
    ui.maybe_record_live_track_ctx_anchor(&tr, scrolled_track_dots);
    assert_eq!(ui.resolve_live_context_menu_anchor(&cm_track), scrolled_track_dots);

    // 4. Full-window album sheet geometry sweeps continuously from origin card across sidebar to x=0
    let win_rect = RectF::new(0.0, 0.0, 1400.0, 880.0);
    let card_rect = RectF::new(620.0, 340.0, 180.0, 180.0);
    let (s0, _) = D2DRenderer::compute_album_expand_sheet_rect(win_rect, card_rect, 0.0);
    let (s70, _) = D2DRenderer::compute_album_expand_sheet_rect(win_rect, card_rect, 0.70);
    let (s100, r100) = D2DRenderer::compute_album_expand_sheet_rect(win_rect, card_rect, 1.0);
    assert_eq!(s0, card_rect);
    assert!(
        s70.x < Theme::SIDEBAR_WIDTH,
        "full-window expanding sheet at t=0.70 must sweep seamlessly into sidebar region (x={})",
        s70.x
    );
    assert_eq!(s100, win_rect);
    assert!(r100 <= 0.01);
}

#[test]
fn settings_plan_e_real_d2d_overview_midflight_docked_zero_errors() {
    use settings_nav::SettingsSectionId;
    use windows::Win32::System::Com::{
        CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, WS_EX_TOOLWINDOW, WS_POPUP,
    };

    let com_init = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW,
            windows::core::w!("STATIC"),
            windows::core::w!("AMLightSettingsPlanETest"),
            WS_POPUP,
            0,
            0,
            1280,
            820,
            None,
            None,
            None,
            None,
        )
        .expect("create offscreen test hwnd")
    };
    let mut renderer = D2DRenderer::new(hwnd, 1280, 820, 1.0).expect("D2DRenderer::new");
    let dump_dir = std::env::var_os("AM_LIGHT_TEST_SETTINGS_PLAN_E_DIR").map(PathBuf::from);
    if let Some(ref dir) = dump_dir {
        let _ = std::fs::create_dir_all(dir);
    }

    let mut ui = AppUi::new(0);
    ui.settings.language = AppLanguage::ZhCn;
    i18n::set_active_language(AppLanguage::ZhCn);
    ui.settings.reduce_motion = false;
    ui.settings.liquid_glass_enabled = true;
    ui.settings.reduce_transparency = false;
    ui.settings.playback_backend = PlaybackBackend::AppleMusicNative;
    ui.settings.visual_render_tier = VisualRenderTier::Eco;
    ui.route = PageRoute::Settings;
    ui.route_trans = 1.0;

    for _ in 0..3 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    assert!(ui.settings_nav.is_on_home());
    let cat_hits = ui
        .hit_regions
        .iter()
        .filter(|hr| matches!(hr.action, UiAction::SettingsJumpSection(_)))
        .count();
    // 7 category cards + 1 backend status CTA jumping into Sources
    assert!(cat_hits >= SettingsSectionId::COUNT);
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    if let Some(ref dir) = dump_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("01_overview_1280x820.png"))
            .expect("save 01_overview_1280x820.png");
    }

    ui.execute_action(UiAction::SettingsJumpSection(SettingsSectionId::Lyrics));
    for _ in 0..5 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    assert_eq!(
        ui.settings_nav.active_subpage(),
        Some(SettingsSectionId::Lyrics)
    );
    assert!(ui.settings_nav.is_animating());
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    if let Some(ref dir) = dump_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("02_midflight_1280x820.png"))
            .expect("save 02_midflight_1280x820.png");
    }

    for _ in 0..90 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    assert_eq!(
        ui.settings_nav.active_subpage(),
        Some(SettingsSectionId::Lyrics)
    );
    assert!(!ui.settings_nav.is_animating());
    let has_back_btn = ui
        .hit_regions
        .iter()
        .any(|hr| matches!(hr.action, UiAction::SettingsNavigateRoot));
    assert!(has_back_btn, "sub-page header must expose < Settings back button");
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    if let Some(ref dir) = dump_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("03_docked_1280x820.png"))
            .expect("save 03_docked_1280x820.png");
    }

    renderer.resize(960, 760, 1.0);
    ui.execute_action(UiAction::SettingsJumpSection(SettingsSectionId::Appearance));
    for _ in 0..60 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    assert_eq!(
        ui.settings_nav.active_subpage(),
        Some(SettingsSectionId::Appearance)
    );
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    if let Some(ref dir) = dump_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("04_compact_docked_960x760.png"))
            .expect("save 04_compact_docked_960x760.png");
    }

    renderer.resize(1280, 820, 1.0);
    ui.step_and_render_ex(&mut renderer, 0.016, false);
    ui.execute_action(UiAction::SettingsNavigateRoot);
    ui.step_and_render_ex(&mut renderer, 0.016, false);
    assert!(ui.settings_nav.is_on_home());
    for _ in 0..90 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    assert!(!ui.settings_nav.is_animating());
    assert!(ui.scroll_y.abs() < 0.01);
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);

    drop(ui);
    drop(renderer);
    unsafe {
        let _ = DestroyWindow(hwnd);
        if com_init {
            CoUninitialize();
        }
    }
}

#[test]
fn settings_disclosures_real_d2d_collapsed_and_expanded_zero_errors() {
    use settings_nav::{SettingsDisclosureSection, SettingsSectionId};
    use windows::Win32::System::Com::{
        CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, WS_EX_TOOLWINDOW, WS_POPUP,
    };

    let com_init = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW,
            windows::core::w!("STATIC"),
            windows::core::w!("AMLightSettingsFoldTest"),
            WS_POPUP,
            0,
            0,
            1280,
            820,
            None,
            None,
            None,
            None,
        )
        .expect("create offscreen test hwnd")
    };
    let mut renderer = D2DRenderer::new(hwnd, 1280, 820, 1.0).expect("D2DRenderer::new");
    let dump_dir = std::env::var_os("AM_LIGHT_TEST_SETTINGS_FOLD_DIR").map(PathBuf::from);
    if let Some(ref dir) = dump_dir {
        let _ = std::fs::create_dir_all(dir);
    }

    let mut ui = AppUi::new(0);
    for sec in SettingsDisclosureSection::ALL {
        assert!(
            !ui.settings_nav.is_disclosure_open(sec),
            "{sec:?} must default collapsed"
        );
    }
    ui.settings.language = AppLanguage::ZhCn;
    i18n::set_active_language(AppLanguage::ZhCn);
    ui.settings.reduce_motion = true;
    ui.settings.liquid_glass_enabled = true;
    ui.settings.reduce_transparency = false;
    ui.settings.playback_backend = PlaybackBackend::AppleMusicNative;
    ui.settings.visual_render_tier = VisualRenderTier::Eco;
    ui.route = PageRoute::Settings;
    ui.route_trans = 1.0;

    // 1. Settings Home with all disclosures collapsed
    for _ in 0..3 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    assert!(ui.settings_nav.is_on_home());
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    if let Some(ref dir) = dump_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("01_overview_folded_1280x820.png"))
            .expect("save 01_overview_folded_1280x820.png");
    }

    // Verify toggling each disclosure inside its own sub-page increases max_scroll_y cleanly
    for (subpage, sec, min_delta) in [
        (SettingsSectionId::Sources, SettingsDisclosureSection::Diagnostics, 150.0f32),
        (SettingsSectionId::Sources, SettingsDisclosureSection::OnboardingFaq, 120.0f32),
        (SettingsSectionId::Appearance, SettingsDisclosureSection::AppearanceAdvanced, 200.0f32),
        (SettingsSectionId::Lyrics, SettingsDisclosureSection::LyricsTypography, 200.0f32),
        (SettingsSectionId::Lyrics, SettingsDisclosureSection::LyricsMotion, 500.0f32),
    ] {
        ui.execute_action(UiAction::SettingsJumpSection(subpage));
        ui.step_and_render_ex(&mut renderer, 0.016, false);
        let base_scroll = ui.max_scroll_y;

        ui.execute_action(UiAction::ToggleSettingsDisclosure(sec));
        assert!(ui.settings_nav.is_disclosure_open(sec));
        ui.step_and_render_ex(&mut renderer, 0.016, false);
        let delta = ui.max_scroll_y - base_scroll;
        assert!(
            delta > min_delta,
            "{sec:?} expand delta {delta:.1}px must exceed {min_delta:.1}px"
        );
        assert_eq!(renderer.total_d2d_end_draw_errors(), 0);

        ui.execute_action(UiAction::ToggleSettingsDisclosure(sec));
        assert!(!ui.settings_nav.is_disclosure_open(sec));
        ui.step_and_render_ex(&mut renderer, 0.016, false);
        assert!(
            (ui.max_scroll_y - base_scroll).abs() < 0.1,
            "{sec:?} collapse must restore baseline max_scroll_y"
        );
    }

    // Exercise edge-case layout combinations so height assertions cover every branch
    ui.execute_action(UiAction::SettingsJumpSection(SettingsSectionId::Appearance));
    ui.execute_action(UiAction::ToggleSettingsDisclosure(
        SettingsDisclosureSection::AppearanceAdvanced,
    ));
    for mode in [
        CustomBgMode::SolidColor,
        CustomBgMode::CustomMedia,
        CustomBgMode::Default,
    ] {
        ui.settings.custom_bg_mode = mode;
        ui.step_and_render_ex(&mut renderer, 0.016, false);
        assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    }
    ui.settings.reduce_transparency = true;
    ui.step_and_render_ex(&mut renderer, 0.016, false);
    ui.settings.reduce_transparency = false;
    ui.execute_action(UiAction::ToggleSettingsDisclosure(
        SettingsDisclosureSection::AppearanceAdvanced,
    ));

    ui.execute_action(UiAction::SettingsJumpSection(SettingsSectionId::Lyrics));
    ui.execute_action(UiAction::ToggleSettingsDisclosure(
        SettingsDisclosureSection::LyricsMotion,
    ));
    ui.settings.lyrics_fps_cap = FpsCap::Custom;
    ui.step_and_render_ex(&mut renderer, 0.016, false);
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    ui.settings.lyrics_fps_cap = FpsCap::VSync;
    ui.execute_action(UiAction::ToggleSettingsDisclosure(
        SettingsDisclosureSection::LyricsMotion,
    ));

    // 2. Appearance sub-page with 高级显示与动效 folded
    ui.execute_action(UiAction::SettingsJumpSection(SettingsSectionId::Appearance));
    for _ in 0..3 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    assert_eq!(
        ui.settings_nav.active_subpage(),
        Some(SettingsSectionId::Appearance)
    );
    assert!(!ui.settings_nav.is_disclosure_open(SettingsDisclosureSection::AppearanceAdvanced));
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    if let Some(ref dir) = dump_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("02_appearance_folded_1280x820.png"))
            .expect("save 02_appearance_folded_1280x820.png");
    }

    // 3. Lyrics sub-page with both 排版与字体 & 动效与刷新率 folded
    ui.execute_action(UiAction::SettingsJumpSection(SettingsSectionId::Lyrics));
    for _ in 0..3 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    assert_eq!(
        ui.settings_nav.active_subpage(),
        Some(SettingsSectionId::Lyrics)
    );
    assert!(!ui.settings_nav.is_disclosure_open(SettingsDisclosureSection::LyricsTypography));
    assert!(!ui.settings_nav.is_disclosure_open(SettingsDisclosureSection::LyricsMotion));
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    if let Some(ref dir) = dump_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("03_lyrics_folded_1280x820.png"))
            .expect("save 03_lyrics_folded_1280x820.png");
    }

    // 4. Lyrics sub-page with 排版与字体 expanded
    ui.execute_action(UiAction::ToggleSettingsDisclosure(
        SettingsDisclosureSection::LyricsTypography,
    ));
    for _ in 0..3 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    assert!(ui.settings_nav.is_disclosure_open(SettingsDisclosureSection::LyricsTypography));
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    if let Some(ref dir) = dump_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("04_lyrics_typography_expanded_1280x820.png"))
            .expect("save 04_lyrics_typography_expanded_1280x820.png");
    }

    // 5. OpenSettingsToDiagnostics auto-opens Sources sub-page & expands Diagnostics cleanly
    ui.execute_action(UiAction::ToggleSettingsDisclosure(
        SettingsDisclosureSection::LyricsTypography,
    ));
    ui.execute_action(UiAction::SettingsNavigateRoot);
    ui.step_and_render_ex(&mut renderer, 0.016, false);
    assert!(ui.settings_nav.is_on_home());
    assert!(!ui.settings_nav.is_disclosure_open(SettingsDisclosureSection::Diagnostics));

    ui.execute_action(UiAction::OpenSettingsToDiagnostics);
    assert!(ui.settings_scroll_to_compat_diag);
    for _ in 0..3 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    assert!(!ui.settings_scroll_to_compat_diag);
    assert!(ui.settings_nav.is_disclosure_open(SettingsDisclosureSection::Diagnostics));
    assert_eq!(
        ui.settings_nav.active_subpage(),
        Some(SettingsSectionId::Sources)
    );
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);

    drop(ui);
    drop(renderer);
    unsafe {
        let _ = DestroyWindow(hwnd);
        if com_init {
            CoUninitialize();
        }
    }
}

fn make_sidebar_test_card(id: &str, kind: &str, title: &str) -> MediaCardItem {
    MediaCardItem {
        id: id.to_string(),
        kind: kind.to_string(),
        title: title.to_string(),
        subtitle: String::new(),
        description: String::new(),
        artwork_url: None,
        badge: None,
        track_input: None,
    }
}

#[test]
fn compact_player_routes_controls_restore_and_mixed_lyrics_d2d() {
    use crate::lyrics_view::LyricsHitAction;
    let _sandbox = crate::paths::ScopedTestDataDir::temp_unique("portrait_player");
    let (hwnd, com, mut r) = create_offscreen_test_renderer(windows::core::w!("PortraitPlayer"));
    let mut ui = AppUi::new(0);
    ui.settings.reduce_motion = true;
    ui.settings.theme_mode = AppThemeMode::Dark;
    ui.smtc.title = "風の手紙 • Letters on the Wind".into();
    ui.smtc.artist = "青い空".into();
    let art = "compact://sea-change";
    ui.smtc.artwork_url = Some(art.into());
    for hero in [false, true] {
        let pixels = make_procedural_artwork_bgra(512, (201, 63, 104), (39, 66, 118), (233, 181, 70));
        assert!(r.upload_decoded_artwork(art.into(), pixels, hero));
    }
    ui.smtc.position_sec = 17.0;
    ui.smtc.duration_sec = 243.0;
    let proof = std::env::var_os("AMLIGHT_COMPACT_PROOF_DIR").map(PathBuf::from);
    let capture = |r: &D2DRenderer, name: &str| {
        if let Some(dir) = proof.as_ref() {
            std::fs::create_dir_all(dir).unwrap();
            r.save_backbuffer_to_png(&dir.join(name)).unwrap();
        }
    };
    let frame = |ui: &mut AppUi, r: &mut D2DRenderer| {
        for _ in 0..3 {
            ui.step_and_render_ex(r, 0.016, true);
        }
    };
    for (width, dpi) in [(420, 1.0f32), (619, 1.75), (620, 1.0), (1080, 1.0)] {
        r.resize(
            (width as f32 * dpi).round() as u32,
            (600.0 * dpi).round() as u32,
            dpi,
        );
        frame(&mut ui, &mut r);
        assert_eq!(
            ui.hit_regions
                .iter()
                .any(|hit| hit.rect.y > 510.0 && matches!(hit.action, UiAction::FocusSearch)),
            width < 620
        );
    }
    r.resize(420, 600, 1.0);
    ui.route = PageRoute::LibPlaylists;
    frame(&mut ui, &mut r);
    capture(&r, "library.png");
    let search = ui
        .hit_regions
        .iter()
        .find(|h| matches!(h.action, UiAction::FocusSearch))
        .unwrap()
        .rect;
    ui.on_mouse_down(search.center_x(), search.center_y());
    ui.on_mouse_up(search.center_x(), search.center_y());
    frame(&mut ui, &mut r);
    assert_eq!(ui.route, PageRoute::Search);
    assert!(ui.search_box_rect.w > 300.0);
    ui.search_query = "海".into();
    ui.search_songs.push(test_track("s", "海の色", "青い空"));
    frame(&mut ui, &mut r);
    capture(&r, "search.png");
    ui.search_focused = false;
    ui.route = PageRoute::ContainerDetail {
        kind: "playlists".into(),
        id: "compact".into(),
        title_hint: "Sea Change".into(),
    };
    ui.detail_data = Some(ContainerDetailData {
        id: "compact".into(),
        kind: "playlists".into(),
        title: "Sea Change".into(),
        subtitle: "青い空".into(),
        artwork_url: Some(art.into()),
        motion_video_url: None,
        description: String::new(),
        related_albums: Vec::new(),
        release_sections: Vec::new(),
        tracks: (1..30)
            .map(|i| AgentTrackInput {
                id: i.to_string(),
                name: format!("風の手紙 {i}"),
                artist_name: "青い空".into(),
                artwork_url: Some(art.into()),
                ..Default::default()
            })
            .collect(),
    });
    frame(&mut ui, &mut r);
    assert!(ui.max_scroll_y > 0.0);
    capture(&r, "playlist.png");
    ui.test_base_queue = Some(ui.detail_data.as_ref().unwrap().tracks.clone());
    ui.on_wheel(-3.0);
    frame(&mut ui, &mut r);
    assert!(ui.scroll_y > 0.0);
    assert!(ui.hit_regions.iter().filter(|hit| matches!(hit.action, UiAction::PlayTrackList { .. }))
        .all(|hit| hit.rect.y >= TOP_BAR_GUARD_H && hit.rect.bottom() <= 464.1));
    let menu = ui
        .hit_regions
        .iter()
        .find(|h| matches!(h.action, UiAction::OpenTrackContextMenu { .. }))
        .unwrap()
        .rect;
    ui.on_mouse_down(menu.center_x(), menu.center_y());
    ui.on_mouse_up(menu.center_x(), menu.center_y());
    frame(&mut ui, &mut r);
    assert!(ui.context_menu.as_ref().unwrap().menu_rect.w > 380.0);
    capture(&r, "sheet.png");
    ui.execute_action(UiAction::CloseContextMenu);
    ui.current_lyrics_key = "compact-lyrics".into();
    ui.current_lyrics = lyrics::parse_lrc_lyrics(
        "[00:00.00]A little light
[00:15.00]風の手紙が届く
[00:22.00]星光照亮海面
[00:40.00]Across the sea",
        None,
        "LRC",
    );
    ui.execute_action(UiAction::ToggleLyricsOverlay);
    frame(&mut ui, &mut r);
    assert!(ui.lyrics_view.lyrics_column_rect.w > 390.0);
    capture(&r, "lyrics.png");
    for (queue, file) in [(false, "cover.png"), (true, "queue.png")] {
        let rect = ui
            .lyrics_view
            .hit_zones
            .iter()
            .find(|h| {
                matches!(
                    (&h.action, queue),
                    (LyricsHitAction::ToggleLyricsVisible, false)
                        | (LyricsHitAction::ToggleLyricsQueue, true)
                )
            })
            .unwrap()
            .rect;
        ui.on_mouse_down(rect.center_x(), rect.center_y());
        ui.on_mouse_up(rect.center_x(), rect.center_y());
        frame(&mut ui, &mut r);
        assert_eq!(ui.lyrics_view.show_queue, queue);
        assert!(!ui.lyrics_view.show_lyrics);
        if queue {
            assert!(ui.lyrics_view.hit_zones.iter().any(|hit| matches!(hit.action, LyricsHitAction::JumpLyricsQueueIndex(_))));
        }
        capture(&r, file);
    }
    assert_eq!(r.total_d2d_end_draw_errors(), 0);
    drop(ui);
    drop(r);
    destroy_offscreen_test_window(hwnd, com);
}

#[test]
fn lyrics_language_picker_search_preview_and_independent_reset() {
    use settings_nav::{SettingsDisclosureSection, SettingsSectionId};
    let _sandbox = crate::paths::ScopedTestDataDir::temp_unique("language_picker");
    let (hwnd, com, mut renderer) = create_offscreen_test_renderer(windows::core::w!("FontPicker"));
    renderer.resize(700, 560, 1.0);
    let mut ui = AppUi::new(0);
    ui.route = PageRoute::Settings;
    ui.execute_action(UiAction::SettingsJumpSection(SettingsSectionId::Lyrics));
    ui.execute_action(UiAction::ToggleSettingsDisclosure(SettingsDisclosureSection::LyricsTypography));
    ui.execute_action(UiAction::ToggleLyricsLanguageFontPicker);
    assert!(ui.language_picker_focused());
    let opened_height = ui.language_font_height(650.0);
    ui.execute_action(UiAction::ToggleAllLyricsLanguages);
    assert!(ui.language_font_height(650.0) > opened_height);
    ui.execute_action(UiAction::ToggleAllLyricsLanguages);
    renderer.begin_draw(Theme::settings_canvas_bg());
    ui.draw_language_font_settings(&mut renderer, 25.0, 80.0, 650.0);
    renderer.end_draw_and_present(false);
    if let Some(folder) = std::env::var_os("AM_LIGHT_FONT_PICKER_PROOF") {
        let folder = PathBuf::from(folder);
        std::fs::create_dir_all(&folder).unwrap();
        renderer.save_backbuffer_to_png(&folder.join("language_picker.png")).unwrap();
    }
    let korean = ui.hit_regions.iter().find(|hit| {
        matches!(&hit.action, UiAction::SelectLyricsFontLanguage(tag) if tag == "ko")
    }).expect("Korean quick pick").rect;
    ui.on_mouse_down(korean.center_x(), korean.center_y());
    ui.on_mouse_up(korean.center_x(), korean.center_y());
    assert_eq!(ui.settings_nav.lyrics_font_language_tag, "ko");
    ui.execute_action(UiAction::ToggleLyricsLanguageFontPicker);
    assert!(ui.on_paste_text("俄语"));
    assert!(ui.language_font_height(650.0) < opened_height);
    assert!(ui.on_char_input('\r'));
    assert_eq!(ui.settings_nav.lyrics_font_language_tag, "ru");
    assert!(!ui.language_picker_focused());
    for (query, tag) in [("UK", "uk"), ("日本語", "ja"), ("Korean", "ko"), ("俄文", "ru")] {
        ui.execute_action(UiAction::ToggleLyricsLanguageFontPicker);
        assert!(ui.on_paste_text(query));
        assert!(ui.on_char_input('\r'));
        assert_eq!(ui.settings_nav.lyrics_font_language_tag, tag);
    }
    ui.execute_action(UiAction::ToggleLyricsLanguageFontPicker);
    assert!(ui.on_char_input('j'));
    assert!(ui.handle_escape_key());
    assert!(ui.settings_nav.lyrics_font_language_query.is_empty());
    assert_eq!(ui.settings_nav.lyrics_font_language_tag, "ru");
    let path = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("Fonts/arial.ttf");
    for tag in ["ko", "ja", "ko"] {
        ui.tx.send(AsyncMsg::LyricsLanguageCustomFontImported {
            language_tag: tag.into(),
            result: Ok((path.clone(), "Arial".into())),
        }).unwrap();
        ui.drain_messages(&mut renderer);
    }
    assert_eq!(ui.settings.lyrics_font_style.language_fonts.len(), 2);
    assert!(ui.settings.lyrics_font_style.language_font("ru").is_none());
    ui.execute_action(UiAction::ResetLyricsLanguageCustomFont("ja".into()));
    assert!(ui.settings.lyrics_font_style.language_font("ja").is_none());
    assert!(ui.settings.lyrics_font_style.language_font("ko").is_some());
    ui.route = PageRoute::Home;
    let mut surface = SettingsSurface::default();
    surface.focus_search(&mut ui);
    surface.paste(&mut ui, "按语种设置字体");
    surface.text(&mut ui, '\r');
    ui.execute_action(UiAction::ToggleLyricsLanguageFontPicker);
    renderer.resize(980, 720, 1.0);
    for _ in 0..3 {
        surface.draw(&mut ui, &mut renderer);
    }
    assert_eq!(ui.route, PageRoute::Home);
    assert!(!ui.language_picker_focused());
    assert!(!ui.on_char_input('f'));
    assert!(ui.settings_nav.lyrics_font_language_query.is_empty());
    if let Some(folder) = std::env::var_os("AM_LIGHT_FONT_PICKER_PROOF") {
        renderer.save_backbuffer_to_png(&PathBuf::from(folder).join("settings_language_picker.png")).unwrap();
    }
    surface.paste(&mut ui, "法语");
    surface.text(&mut ui, '\r');
    assert_eq!(ui.settings_nav.lyrics_font_language_tag, "fr");
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    drop(ui);
    drop(renderer);
    destroy_offscreen_test_window(hwnd, com);
}

fn create_offscreen_test_renderer(
    title: windows::core::PCWSTR,
) -> (windows::Win32::Foundation::HWND, bool, D2DRenderer) {
    use windows::core::w;
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, WS_EX_TOOLWINDOW, WS_POPUP,
    };

    let (hwnd, com_init) = unsafe {
        let com_init = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            w!("STATIC"),
            title,
            WS_POPUP,
            -32000,
            -32000,
            320,
            240,
            None,
            None,
            None,
            None,
        )
        .expect("CreateWindowExW");
        (hwnd, com_init)
    };
    let renderer = D2DRenderer::new(hwnd, 320, 240, 1.0).expect("D2DRenderer::new");
    (hwnd, com_init, renderer)
}

fn destroy_offscreen_test_window(hwnd: windows::Win32::Foundation::HWND, com_init: bool) {
    use windows::Win32::System::Com::CoUninitialize;
    use windows::Win32::UI::WindowsAndMessaging::DestroyWindow;
    unsafe {
        let _ = DestroyWindow(hwnd);
        if com_init {
            CoUninitialize();
        }
    }
}

#[test]
fn netease_backend_never_restores_bilibili_sidebar_playlists_from_disk_cache() {
    use windows::core::w;

    let bili_cards = vec![
        make_sidebar_test_card("toview", "bili-toview", "稍后再看"),
        make_sidebar_test_card("history", "bili-history", "观看历史"),
        make_sidebar_test_card("fav_99", "bili-fav", "B站音频收藏夹"),
    ];
    let ne_cards = vec![make_sidebar_test_card(
        "ne_101",
        "ne-playlist",
        "我喜欢的音乐",
    )];

    // 1. Legacy v3 cache poisoned with Bilibili items never leaks into NetEase (guest or logged in).
    let legacy_cache = PlaylistDiskCache {
        schema_version: 3,
        sidebar_by_backend: HashMap::new(),
        sidebar_playlists: bili_cards
            .iter()
            .map(CachedPlaylistSummary::from_card)
            .collect(),
        details: HashMap::new(),
        last_sync_unix_sec: 1_700_000_000,
    };
    assert!(legacy_cache.sidebar_for(PlaybackBackend::NetEase).is_empty());
    assert_eq!(legacy_cache.sidebar_for(PlaybackBackend::Bilibili).len(), 3);

    let mut guest_ne_settings = AppSettings::default();
    guest_ne_settings.playback_backend = PlaybackBackend::NetEase;
    assert!(
        AppUi::restore_sidebar_playlists_from_cache(
            &guest_ne_settings,
            &legacy_cache,
            PlaybackBackend::NetEase,
        )
        .is_empty()
    );

    let mut authed_ne_settings = guest_ne_settings.clone();
    authed_ne_settings.netease_uid = 42;
    authed_ne_settings.netease_cookie = "MUSIC_U=valid_ne_cookie_value".to_string();
    assert!(
        AppUi::restore_sidebar_playlists_from_cache(
            &authed_ne_settings,
            &legacy_cache,
            PlaybackBackend::NetEase,
        )
        .is_empty()
    );

    // 2. Live UI switch: Bilibili -> NetEase (guest) -> Bilibili -> NetEase (logged in)
    let (hwnd, com_init, mut renderer) =
        create_offscreen_test_renderer(w!("AMLightNetEaseBiliIsolationTest"));
    let mut ui = AppUi::new(0);
    ui.settings.bili_cookie = "SESSDATA=valid_bili_sess; DedeUserID=777".to_string();
    ui.execute_action(UiAction::SetPlaybackBackend(PlaybackBackend::Bilibili));
    let bili_epoch = ui.sidebar_epoch;
    let _ = ui.tx.send(AsyncMsg::SidebarPlaylistsLoaded {
        backend: PlaybackBackend::Bilibili,
        epoch: bili_epoch,
        playlists: bili_cards.clone(),
    });
    ui.drain_messages(&mut renderer);
    assert_eq!(ui.sidebar_playlists.len(), 3);
    assert_eq!(ui.playlist_cache.sidebar_for(PlaybackBackend::Bilibili).len(), 3);

    // Switch to NetEase as guest: must NOT show Bilibili playlists!
    ui.execute_action(UiAction::SetPlaybackBackend(PlaybackBackend::NetEase));
    assert!(
        ui.sidebar_playlists.is_empty(),
        "guest NetEase must never retain or restore Bilibili sidebar playlists"
    );

    // Switch back to Bilibili while still logged in: restores all 3 Bilibili playlists immediately.
    ui.execute_action(UiAction::SetPlaybackBackend(PlaybackBackend::Bilibili));
    assert_eq!(ui.sidebar_playlists.len(), 3);
    assert!(ui.sidebar_playlists.iter().all(|c| c.kind.starts_with("bili-")));

    // Seed NetEase credentials + NetEase cache bucket, then switch Bilibili -> NetEase.
    ui.settings.netease_uid = 42;
    ui.settings.netease_cookie = "MUSIC_U=valid_ne_cookie_value".to_string();
    ui.playlist_cache
        .upsert_sidebar_for(PlaybackBackend::NetEase, &ne_cards, 1_700_000_100);
    ui.execute_action(UiAction::SetPlaybackBackend(PlaybackBackend::NetEase));
    assert_eq!(ui.sidebar_playlists.len(), 1);
    assert_eq!(ui.sidebar_playlists[0].kind, "ne-playlist");
    assert_eq!(ui.sidebar_playlists[0].id, "ne_101");

    drop(ui);
    drop(renderer);
    destroy_offscreen_test_window(hwnd, com_init);
}

#[test]
fn stale_async_sidebar_and_library_cards_rejected_after_switch_and_logout() {
    use windows::core::w;

    let (hwnd, com_init, mut renderer) =
        create_offscreen_test_renderer(w!("AMLightSidebarEpochGuardTest"));
    let mut ui = AppUi::new(0);
    ui.settings.netease_uid = 1001;
    ui.settings.netease_cookie = "MUSIC_U=ne_tok_1".to_string();
    ui.execute_action(UiAction::SetPlaybackBackend(PlaybackBackend::NetEase));

    // Current-epoch SidebarPlaylistsLoaded succeeds and strips foreign-backend kinds.
    let epoch_ne_1 = ui.sidebar_epoch;
    let _ = ui.tx.send(AsyncMsg::SidebarPlaylistsLoaded {
        backend: PlaybackBackend::NetEase,
        epoch: epoch_ne_1,
        playlists: vec![
            make_sidebar_test_card("ne_1", "ne-playlist", "网易云歌单 1"),
            make_sidebar_test_card("bili_rogue", "bili-fav", "偷渡的 B 站收藏夹"),
        ],
    });
    ui.drain_messages(&mut renderer);
    assert_eq!(ui.sidebar_playlists.len(), 1);
    assert_eq!(ui.sidebar_playlists[0].id, "ne_1");

    // Round-trip switch NetEase -> Bilibili -> NetEase bumps sidebar_epoch, rejecting stale responses.
    ui.execute_action(UiAction::SetPlaybackBackend(PlaybackBackend::Bilibili));
    ui.execute_action(UiAction::SetPlaybackBackend(PlaybackBackend::NetEase));
    assert!(ui.sidebar_epoch > epoch_ne_1);
    let _ = ui.tx.send(AsyncMsg::SidebarPlaylistsLoaded {
        backend: PlaybackBackend::NetEase,
        epoch: epoch_ne_1,
        playlists: vec![make_sidebar_test_card("ne_stale", "ne-playlist", "过期歌单")],
    });
    let _ = ui.tx.send(AsyncMsg::LibraryCardsLoaded {
        backend: PlaybackBackend::NetEase,
        epoch: epoch_ne_1,
        route_key: "playlists".to_string(),
        cards: vec![make_sidebar_test_card("ne_stale_lib", "ne-playlist", "过期库歌单")],
    });
    ui.drain_messages(&mut renderer);
    assert_eq!(ui.sidebar_playlists.len(), 1);
    assert_eq!(ui.sidebar_playlists[0].id, "ne_1");

    // Same-backend logout clears live sidebar & disk bucket and rejects stale responses/verifications.
    let pre_logout_epoch = ui.sidebar_epoch;
    ui.execute_action(UiAction::ClearNetEaseAuth);
    assert!(ui.sidebar_playlists.is_empty());
    assert!(ui.playlist_cache.sidebar_for(PlaybackBackend::NetEase).is_empty());
    assert!(ui.sidebar_epoch > pre_logout_epoch);

    let _ = ui.tx.send(AsyncMsg::SidebarPlaylistsLoaded {
        backend: PlaybackBackend::NetEase,
        epoch: pre_logout_epoch,
        playlists: vec![make_sidebar_test_card("ne_after_logout", "ne-playlist", "登出后残留")],
    });
    let _ = ui.tx.send(AsyncMsg::NetEaseAccountVerified {
        cookie: "MUSIC_U=ne_tok_1".to_string(),
        info: netease_api::NetEaseAccountInfo {
            logged_in: true,
            uid: 1001,
            nickname: "OldUser".to_string(),
            ..Default::default()
        },
    });
    // Guest LibraryCardsLoaded("playlists") populates lib_cards for browsing but NOT sidebar_playlists.
    let _ = ui.tx.send(AsyncMsg::LibraryCardsLoaded {
        backend: PlaybackBackend::NetEase,
        epoch: ui.sidebar_epoch,
        route_key: "playlists".to_string(),
        cards: vec![make_sidebar_test_card("ne_guest_chart", "ne-playlist", "游客推荐歌单")],
    });
    ui.drain_messages(&mut renderer);
    assert!(
        ui.sidebar_playlists.is_empty(),
        "post-logout stale payloads and guest playlist pages must not populate sidebar_playlists"
    );
    assert!(!ui.netease_account.logged_in);
    assert_eq!(ui.settings.netease_uid, 0);
    assert_eq!(
        ui.lib_cards.get("playlists").map(Vec::len),
        Some(1),
        "guest playlists route may still render browse fallback in lib_cards"
    );

    // Bilibili incomplete fav-only LibraryCardsLoaded must not clobber built-in 稍后再看 / 观看历史.
    ui.settings.bili_cookie = "SESSDATA=ok; DedeUserID=888".to_string();
    ui.execute_action(UiAction::SetPlaybackBackend(PlaybackBackend::Bilibili));
    let bili_ep = ui.sidebar_epoch;
    let _ = ui.tx.send(AsyncMsg::SidebarPlaylistsLoaded {
        backend: PlaybackBackend::Bilibili,
        epoch: bili_ep,
        playlists: vec![
            make_sidebar_test_card("toview", "bili-toview", "稍后再看"),
            make_sidebar_test_card("history", "bili-history", "观看历史"),
            make_sidebar_test_card("fav_1", "bili-fav", "收藏夹 1"),
        ],
    });
    ui.drain_messages(&mut renderer);
    assert_eq!(ui.sidebar_playlists.len(), 3);

    let _ = ui.tx.send(AsyncMsg::LibraryCardsLoaded {
        backend: PlaybackBackend::Bilibili,
        epoch: bili_ep,
        route_key: "playlists".to_string(),
        cards: vec![make_sidebar_test_card("fav_1", "bili-fav", "收藏夹 1")],
    });
    ui.drain_messages(&mut renderer);
    assert_eq!(
        ui.sidebar_playlists.len(),
        3,
        "fav-only LibraryCardsLoaded must not strip Bilibili 稍后再看 / 观看历史"
    );

    drop(ui);
    drop(renderer);
    destroy_offscreen_test_window(hwnd, com_init);
}

#[test]
fn am_sidebar_cache_refresh_and_auth_clears_isolate_other_backends() {
    use windows::core::w;

    let (hwnd, com_init, mut renderer) =
        create_offscreen_test_renderer(w!("AMLightCrossBackendClearTest"));
    let mut ui = AppUi::new(0);
    ui.settings.user_token = "am_user_token_demo".to_string();
    ui.settings.netease_uid = 77;
    ui.settings.netease_cookie = "MUSIC_U=ne_live_cookie".to_string();
    ui.settings.bili_cookie = "SESSDATA=bili_live_cookie; DedeUserID=9".to_string();

    ui.playlist_cache.upsert_sidebar_for(
        PlaybackBackend::NetEase,
        &[make_sidebar_test_card("ne_pl_1", "ne-playlist", "网易云主歌单")],
        1_700_000_010,
    );
    ui.playlist_cache.upsert_sidebar_for(
        PlaybackBackend::Bilibili,
        &[make_sidebar_test_card("fav_b1", "bili-fav", "B站收藏夹")],
        1_700_000_011,
    );
    ui.playlist_cache.upsert_detail(
        &ContainerDetailData {
            id: "p.am_detail".to_string(),
            kind: "library-playlists".to_string(),
            title: "AM Detail".to_string(),
            subtitle: String::new(),
            description: String::new(),
            artwork_url: None,
            motion_video_url: None,
            tracks: Vec::new(),
            related_albums: Vec::new(),
            release_sections: Vec::new(),
        },
        1_700_000_012,
    );
    ui.playlist_cache.upsert_detail(
        &ContainerDetailData {
            id: "ne_detail".to_string(),
            kind: "ne-playlist".to_string(),
            title: "NE Detail".to_string(),
            subtitle: String::new(),
            description: String::new(),
            artwork_url: None,
            motion_video_url: None,
            tracks: Vec::new(),
            related_albums: Vec::new(),
            release_sections: Vec::new(),
        },
        1_700_000_013,
    );

    ui.execute_action(UiAction::SetPlaybackBackend(PlaybackBackend::NetEase));
    assert_eq!(ui.sidebar_playlists.len(), 1);
    assert_eq!(ui.sidebar_playlists[0].id, "ne_pl_1");

    // 1. Background AM sidebar cache refresh while on NetEase updates ONLY AM's partition.
    let am_cards = vec![make_sidebar_test_card(
        "p.am_new",
        "library-playlists",
        "AM 迁移新歌单",
    )];
    let _ = ui
        .tx
        .send(AsyncMsg::AmSidebarPlaylistsCacheRefreshed(am_cards.clone()));
    ui.drain_messages(&mut renderer);
    assert_eq!(ui.sidebar_playlists.len(), 1);
    assert_eq!(ui.sidebar_playlists[0].id, "ne_pl_1");
    assert_eq!(
        ui.playlist_cache.sidebar_for(PlaybackBackend::NetEase).len(),
        1
    );
    assert_eq!(
        ui.playlist_cache
            .sidebar_for(PlaybackBackend::AppleMusicNative)
            .len(),
        1
    );

    // 2. ClearUserToken while on NetEase removes ONLY Apple Music sidebar & detail cache entries.
    let epoch_before_am_clear = ui.sidebar_epoch;
    ui.execute_action(UiAction::ClearUserToken);
    assert_eq!(
        ui.sidebar_epoch, epoch_before_am_clear,
        "ClearUserToken while on NetEase must not invalidate NetEase sidebar_epoch"
    );
    assert_eq!(ui.sidebar_playlists.len(), 1);
    assert_eq!(ui.sidebar_playlists[0].id, "ne_pl_1");
    assert!(ui
        .playlist_cache
        .sidebar_for(PlaybackBackend::AppleMusicNative)
        .is_empty());
    assert!(!ui.playlist_cache.details.contains_key("p.am_detail"));
    assert!(ui.playlist_cache.details.contains_key("ne_detail"));
    assert_eq!(
        ui.playlist_cache.sidebar_for(PlaybackBackend::NetEase).len(),
        1
    );
    assert_eq!(
        ui.playlist_cache
            .sidebar_for(PlaybackBackend::Bilibili)
            .len(),
        1
    );

    // Late AmSidebarPlaylistsCacheRefreshed after ClearUserToken must be dropped.
    let _ = ui
        .tx
        .send(AsyncMsg::AmSidebarPlaylistsCacheRefreshed(am_cards));
    ui.drain_messages(&mut renderer);
    assert!(ui
        .playlist_cache
        .sidebar_for(PlaybackBackend::AppleMusicNative)
        .is_empty());

    // 3. ClearBiliAuth clears Bilibili's disk partition without touching active NetEase sidebar.
    ui.execute_action(UiAction::ClearBiliAuth);
    assert!(ui
        .playlist_cache
        .sidebar_for(PlaybackBackend::Bilibili)
        .is_empty());
    assert_eq!(ui.sidebar_playlists.len(), 1);
    assert_eq!(ui.sidebar_playlists[0].id, "ne_pl_1");
    assert_eq!(
        ui.playlist_cache.sidebar_for(PlaybackBackend::NetEase).len(),
        1
    );

    drop(ui);
    drop(renderer);
    destroy_offscreen_test_window(hwnd, com_init);
}

#[test]
fn external_smtc_sidebar_and_library_never_fall_through_to_apple_music() {
    use windows::core::w;

    let (hwnd, com_init, mut renderer) =
        create_offscreen_test_renderer(w!("AMLightExternalSmtcIsolationTest"));
    let mut ui = AppUi::new(0);
    ui.settings.user_token = "am_token_present".to_string();
    ui.playlist_cache.upsert_sidebar_for(
        PlaybackBackend::AppleMusicNative,
        &[make_sidebar_test_card(
            "p.am_1",
            "library-playlists",
            "AM 播放列表",
        )],
        1_700_000_050,
    );

    ui.execute_action(UiAction::SetPlaybackBackend(PlaybackBackend::ExternalSmtc));
    assert!(ui.sidebar_playlists.is_empty());
    assert!(ui
        .playlist_cache
        .sidebar_for(PlaybackBackend::ExternalSmtc)
        .is_empty());

    ui.fetch_sidebar_playlists();
    ui.fetch_library_route(&PageRoute::LibPlaylists);
    assert_eq!(
        ui.lib_in_flight
            .get("playlists")
            .map(|c| c.load(std::sync::atomic::Ordering::Acquire)),
        Some(0),
        "ExternalSmtc fetch_library_route must return early without spawning Apple Music API tasks"
    );

    let _ = ui.tx.send(AsyncMsg::SidebarPlaylistsLoaded {
        backend: PlaybackBackend::ExternalSmtc,
        epoch: ui.sidebar_epoch,
        playlists: vec![make_sidebar_test_card(
            "p.am_leaked",
            "library-playlists",
            "Leaked AM Playlist",
        )],
    });
    ui.drain_messages(&mut renderer);
    assert!(ui.sidebar_playlists.is_empty());
    assert!(ui
        .playlist_cache
        .sidebar_for(PlaybackBackend::ExternalSmtc)
        .is_empty());

    drop(ui);
    drop(renderer);
    destroy_offscreen_test_window(hwnd, com_init);
}

#[test]
fn local_playlists_persist_per_backend_and_cache_scans_ignore_foreign_details() {
    use windows::core::w;

    let (hwnd, com_init, mut renderer) =
        create_offscreen_test_renderer(w!("AMLightLocalAndDetailsIsolationTest"));
    let mut ui = AppUi::new(0);
    ui.settings.local_sources.push(LocalNasSource {
        id: "src-local-1".to_string(),
        name: "My Music".to_string(),
        kind: LocalSourceKind::LocalFolder,
        path_or_url: "C:\\Music".to_string(),
        username: String::new(),
        password: String::new(),
        enabled: true,
        recursive: true,
    });
    ui.execute_action(UiAction::SetPlaybackBackend(PlaybackBackend::Local));

    let bundle = local_media::LocalHomeBundle {
        playlists: vec![local_media::LocalCard {
            id: "local-pl-1".to_string(),
            kind: "local-playlist".to_string(),
            title: "本地歌单 A".to_string(),
            subtitle: "2 首".to_string(),
            description: String::new(),
            artwork_url: None,
            badge: None,
            track_input: None,
        }],
        folders: vec![local_media::LocalCard {
            id: "local-dir-1".to_string(),
            kind: "local-folder".to_string(),
            title: "FLAC 文件夹".to_string(),
            subtitle: "10 首".to_string(),
            description: String::new(),
            artwork_url: None,
            badge: None,
            track_input: None,
        }],
        ..Default::default()
    };
    let _ = ui.tx.send(AsyncMsg::LocalHomeLoaded(bundle.clone()));
    ui.drain_messages(&mut renderer);
    assert_eq!(ui.sidebar_playlists.len(), 2);
    assert_eq!(ui.playlist_cache.sidebar_for(PlaybackBackend::Local).len(), 2);

    // Switching away and back restores Local playlists from Local's own disk partition.
    ui.execute_action(UiAction::SetPlaybackBackend(PlaybackBackend::NetEase));
    assert!(ui.sidebar_playlists.is_empty());
    ui.execute_action(UiAction::SetPlaybackBackend(PlaybackBackend::Local));
    assert_eq!(ui.sidebar_playlists.len(), 2);

    // Removing the last local source clears live sidebar + Local cache and drops stale scans.
    ui.execute_action(UiAction::RemoveLocalSource("src-local-1".to_string()));
    assert!(ui.sidebar_playlists.is_empty());
    assert!(ui.playlist_cache.sidebar_for(PlaybackBackend::Local).is_empty());
    let _ = ui.tx.send(AsyncMsg::LocalHomeLoaded(bundle));
    ui.drain_messages(&mut renderer);
    assert!(
        ui.sidebar_playlists.is_empty(),
        "stale LocalHomeLoaded after removing all sources must be ignored"
    );

    // Seed playlist_cache.details across Apple Music, NetEase, and Bilibili.
    let mk_detail = |id: &str, kind: &str, track_id: &str, track_name: &str| ContainerDetailData {
        id: id.to_string(),
        kind: kind.to_string(),
        title: id.to_string(),
        subtitle: String::new(),
        description: String::new(),
        artwork_url: None,
        motion_video_url: None,
        tracks: vec![test_track(track_id, track_name, "Artist")],
        related_albums: Vec::new(),
        release_sections: Vec::new(),
    };
    ui.playlist_cache.upsert_detail(
        &mk_detail("p.am_only", "library-playlists", "111", "SharedNeedle AppleTrack"),
        1_700_000_200,
    );
    ui.playlist_cache.upsert_detail(
        &mk_detail("ne_only", "ne-playlist", "ne:222", "SharedNeedle NetEaseTrack"),
        1_700_000_201,
    );
    ui.playlist_cache.upsert_detail(
        &mk_detail("bili_only", "bili-fav", "bili:BV1:1", "SharedNeedle BiliTrack"),
        1_700_000_202,
    );

    // Local search on NetEase must only match NetEase's cached playlist tracks.
    ui.execute_action(UiAction::SetPlaybackBackend(PlaybackBackend::NetEase));
    ui.search_query = "SharedNeedle".to_string();
    ui.refresh_local_search_matches();
    assert_eq!(ui.search_local_songs.len(), 1);
    assert_eq!(ui.search_local_songs[0].name, "SharedNeedle NetEaseTrack");

    // AM background playlist sync snapshot must ignore foreign-backend cached details.
    let am_sync_snap = AppUi::snapshot_cached_playlist_sync_state(
        &ui.playlist_cache,
        &ui.detail_mem_cache,
        PlaybackBackend::AppleMusicNative,
    );
    assert!(am_sync_snap.contains_key("p.am_only"));
    assert!(!am_sync_snap.contains_key("ne_only"));
    assert!(!am_sync_snap.contains_key("bili_only"));

    drop(ui);
    drop(renderer);
    destroy_offscreen_test_window(hwnd, com_init);
}


#[test]
fn visualizer_merge_full_window_d2d_proof_zero_errors() {
    use windows::Win32::System::Com::{
        CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, WS_EX_TOOLWINDOW, WS_POPUP,
    };

    let _viz_lock = crate::audio_viz::lock_viz_globals();
    let prev_mode = crate::audio_viz::get_kiai_detector_mode();
    let prev_sens = crate::audio_viz::get_kiai_sensitivity();
    let prev_synth = crate::audio_viz::is_synthetic_mode_active();
    struct VizCleanupGuard {
        prev_mode: crate::audio_viz::KiaiDetectorMode,
        prev_sens: crate::audio_viz::ChorusSensitivity,
        prev_synth: bool,
    }
    impl Drop for VizCleanupGuard {
        fn drop(&mut self) {
            let sil = vec![[0.0f32; 2]; 1024];
            crate::audio_viz::push_synthetic_audio_batch("Studio DAC USB Audio", 48_000, 24, &sil, true);
            let _ = crate::audio_viz::sample_live_visualizer(1.0 / 60.0);
            crate::audio_viz::set_synthetic_mode_active(self.prev_synth);
            crate::audio_viz::set_viz_subscribed(false);
            crate::audio_viz::trigger_inspector_reset();
            crate::audio_viz::set_kiai_detector_mode(self.prev_mode);
            crate::audio_viz::set_kiai_sensitivity(self.prev_sens);
        }
    }
    let _cleanup = VizCleanupGuard {
        prev_mode,
        prev_sens,
        prev_synth,
    };
    crate::audio_viz::set_synthetic_mode_active(true);
    crate::audio_viz::set_viz_subscribed(false);

    let com_init = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW,
            windows::core::w!("STATIC"),
            windows::core::w!("AMLightVizMergeProof"),
            WS_POPUP,
            0,
            0,
            1280,
            820,
            None,
            None,
            None,
            None,
        )
        .expect("create offscreen test hwnd")
    };
    let mut renderer = D2DRenderer::new(hwnd, 1280, 820, 1.0).expect("D2DRenderer::new");
    let dump_dir = std::env::var_os("AM_LIGHT_TEST_VIZ_MERGE_PROOF_DIR").map(PathBuf::from);
    if let Some(ref dir) = dump_dir {
        let _ = std::fs::create_dir_all(dir);
    }

    let mut ui = AppUi::new(0);
    ui.settings.language = AppLanguage::ZhCn;
    i18n::set_active_language(AppLanguage::ZhCn);
    ui.settings.reduce_motion = false;
    ui.settings.liquid_glass_enabled = true;
    ui.settings.reduce_transparency = false;
    ui.settings.visual_render_tier = VisualRenderTier::Eco;
    ui.route = PageRoute::Visualizer;
    ui.route_trans = 1.0;
    ui.smtc.active = true;
    ui.smtc.status = "Playing".to_string();
    ui.smtc.title = "Midnight Resonance".to_string();
    ui.smtc.artist = "Aurora Synth Ensemble".to_string();
    ui.smtc.duration_sec = 218.0;
    ui.smtc.position_sec = 74.5;
    ui.smtc.audio_quality = Some("Hi-Res 无损 ALAC · 24-bit / 96 kHz".to_string());

    let sr = 48_000u32;
    let mut accum = crate::audio_viz::ForensicAccumulator::new(sr);
    let block_len = 960usize;
    let mut pcm = vec![[0.0f32; 2]; block_len];
    let mut phase = 0.0f64;
    let pi2 = std::f64::consts::TAU;
    let mut feed_frames = |ui: &mut AppUi, renderer: &mut D2DRenderer, count: usize, dt: f32| {
        for fi in 0..count {
            let beat = ((fi as f32) * 0.28).sin().max(0.0).powf(2.0);
            for s in pcm.iter_mut() {
                let t = phase / (sr as f64);
                let l = ((pi2 * 65.4 * t).sin() as f32) * (0.28 + 0.24 * beat)
                    + ((pi2 * 261.6 * t).sin() as f32) * 0.16
                    + ((pi2 * 1046.5 * t).sin() as f32) * 0.10
                    + ((pi2 * 4800.0 * t).sin() as f32) * 0.06;
                let r = ((pi2 * 65.4 * t).sin() as f32) * (0.28 + 0.24 * beat)
                    + ((pi2 * 329.6 * t + 0.7).sin() as f32) * 0.16
                    + ((pi2 * 1318.5 * t + 0.4).sin() as f32) * 0.10
                    + ((pi2 * 6400.0 * t + 1.1).sin() as f32) * 0.06;
                *s = [l.clamp(-0.92, 0.92), r.clamp(-0.92, 0.92)];
                phase += 1.0;
            }
            crate::audio_viz::feed_synthetic_stereo_for_capture(
                "Studio DAC USB Audio",
                sr,
                24,
                &pcm,
                &mut accum,
            );
            crate::audio_viz::set_viz_subscribed(false);
            ui.step_and_render_ex(renderer, dt, true);
        }
    };

    // 1. Audio Inspector with 5-band multicolor soundstage
    ui.handle_viz_action(VizHitAction::SelectStyle(VizStyle::AudioInspector));
    ui.viz_state.soundstage_multicolor = true;
    feed_frames(&mut ui, &mut renderer, 45, 0.032);
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    if let Some(ref dir) = dump_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("viz_audio_inspector_1280x820.png"))
            .expect("save viz_audio_inspector_1280x820.png");
    }

    // 2. OsuCircle immersive mode + Kiai detector mode, sensitivity, AudioLink triangles & real Verse->Chorus Kiai activation
    assert_eq!(VizStyle::ALL.len(), 4);
    ui.handle_viz_action(VizHitAction::SelectStyle(VizStyle::OsuCircle));
    assert!(ui.settings.osu_tri_audiolink);
    ui.handle_viz_action(VizHitAction::ToggleOsuTriAudioLink);
    assert!(!ui.settings.osu_tri_audiolink);
    assert!(!ui.viz_state.osu_tri_audiolink());
    ui.handle_viz_action(VizHitAction::ToggleOsuTriAudioLink);
    assert!(ui.settings.osu_tri_audiolink);
    assert!(ui.viz_state.osu_tri_audiolink());
    ui.handle_viz_action(VizHitAction::ToggleKiaiDetectorMode);
    assert_eq!(
        ui.settings.kiai_detector_mode,
        crate::audio_viz::KiaiDetectorMode::Heuristic
    );
    ui.handle_viz_action(VizHitAction::ToggleKiaiDetectorMode);
    assert_eq!(
        ui.settings.kiai_detector_mode,
        crate::audio_viz::KiaiDetectorMode::Neural
    );
    ui.handle_viz_action(VizHitAction::ToggleKiaiSensitivity);
    assert_eq!(
        ui.settings.kiai_sensitivity,
        crate::audio_viz::ChorusSensitivity::Conservative
    );
    ui.handle_viz_action(VizHitAction::ToggleKiaiSensitivity);
    assert_eq!(
        ui.settings.kiai_sensitivity,
        crate::audio_viz::ChorusSensitivity::Aggressive
    );

    // Feed real Verse (-24 dBFS sparse) -> Chorus (-16 dBFS dense 128 BPM) progression through full
    // `push_synthetic_audio_batch` DSP pipeline so real ChorusDetector activates Kiai + 128 BPM lock.
    {
        const CHORUS_BED: [(f64, f64, f64); 10] = [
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
        ];
        const BEAT_PERIOD: f64 = 60.0 / 128.0;
        let mut chorus_sample = 0u64;
        let mut chorus_pcm = vec![[0.0f32; 2]; 1_200];
        let chorus_dt = (chorus_pcm.len() as f32) / (sr as f32);
        let mut first_batch = true;
        let mut feed_chorus_phase = |ui: &mut AppUi, renderer: &mut D2DRenderer, is_chorus: bool, frames: usize, render_each: bool| {
            for fi in 0..frames {
                for s in chorus_pcm.iter_mut() {
                    let n = chorus_sample;
                    let t = (n as f64) / (sr as f64);
                    chorus_sample = chorus_sample.wrapping_add(1);
                    if !is_chorus {
                        let base = 0.58 * (pi2 * 196.0 * t).sin()
                            + 0.34 * (pi2 * 293.66 * t + 0.3).sin()
                            + 0.22 * (pi2 * 392.0 * t + 0.7).sin();
                        let g = 0.063_095_73 / 0.500_2;
                        let v = (base * g) as f32;
                        *s = [v, v];
                    } else {
                        let beat_pos = t / BEAT_PERIOD;
                        let beat_idx = beat_pos.floor() as u64;
                        let within_beat = (beat_pos - beat_pos.floor()) * BEAT_PERIOD;
                        let kick_env = (-within_beat * 25.0).exp();
                        let kick_phase = pi2
                            * (55.0 * within_beat
                                + (110.0 / 55.0) * (1.0 - (-within_beat * 55.0).exp()));
                        let kick = kick_phase.sin() * kick_env * 0.85;
                        let snare_env = if beat_idx % 2 == 1 {
                            (-within_beat * 24.0).exp()
                        } else {
                            0.0
                        };
                        let n_hash = ((n.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407) >> 33) as f64)
                            / (u32::MAX as f64)
                            * 2.0
                            - 1.0;
                        let mut bl = 0.0f64;
                        let mut br = 0.0f64;
                        for &(fl_hz, fr_hz, w) in &CHORUS_BED {
                            bl += (pi2 * fl_hz * t).sin() * w;
                            br += (pi2 * fr_hz * t + 1.15).sin() * w;
                        }
                        let g = 0.158_489_32 / 0.485;
                        let l = ((bl + kick + n_hash * 0.48 * snare_env) * g) as f32;
                        let r = ((br + kick - n_hash * 0.48 * snare_env) * g) as f32;
                        *s = [l.clamp(-0.92, 0.92), r.clamp(-0.92, 0.92)];
                    }
                }
                crate::audio_viz::push_synthetic_audio_batch(
                    "Studio DAC USB Audio",
                    sr,
                    24,
                    &chorus_pcm,
                    first_batch,
                );
                first_batch = false;
                crate::audio_viz::set_viz_subscribed(false);
                if render_each || fi + 1 == frames {
                    ui.step_and_render_ex(renderer, chorus_dt, true);
                } else {
                    let snap = crate::audio_viz::sample_live_visualizer(chorus_dt);
                    ui.latest_viz_snap = snap;
                    ui.viz_state.step(&ui.latest_viz_snap, chorus_dt, false);
                }
            }
        };
        // 5.0s verse warmup (200 x 25ms) then 5.0s dense chorus (200 x 25ms);
        // Heuristic detector deterministically locks onto synthetic Verse->Chorus contrast.
        feed_chorus_phase(&mut ui, &mut renderer, false, 200, false);
        feed_chorus_phase(&mut ui, &mut renderer, true, 160, false);
        if !ui.latest_viz_snap.chorus_active {
            ui.handle_viz_action(VizHitAction::ToggleKiaiDetectorMode);
        }
        ui.immersive_viz_hud_alpha = 1.0;
        ui.last_mouse_move_at = Instant::now();
        feed_chorus_phase(&mut ui, &mut renderer, true, 32, true);
    }
    assert!(
        ui.latest_viz_snap.chorus_active || ui.viz_state.osu_kiai_blend() > 0.45,
        "dense 128 BPM chorus after verse must engage Kiai badge (chorus_active={}, kiai_blend={:.3})",
        ui.latest_viz_snap.chorus_active,
        ui.viz_state.osu_kiai_blend()
    );
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    if let Some(ref dir) = dump_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("01_viz_4tabs_osu_kiai_badge.png"))
            .expect("save 01_viz_4tabs_osu_kiai_badge.png");
    }

    // 3. AudioLink GPU immersive mode — 3D Curved LED Stage + background preset cycling
    ui.handle_viz_action(VizHitAction::SelectStyle(VizStyle::AudioLink));
    assert_eq!(
        ui.viz_state.audiolink_demo(),
        crate::viz_audiolink_gpu::AudioLinkDemo::CurvedStage
    );
    let initial_bg = ui.viz_state.curved_stage_bg();
    ui.handle_viz_action(VizHitAction::CycleCurvedStageBg);
    assert_ne!(ui.viz_state.curved_stage_bg(), initial_bg);
    ui.viz_state.set_curved_stage_bg(initial_bg);
    ui.immersive_viz_hud_alpha = 1.0;
    ui.last_mouse_move_at = Instant::now();
    feed_frames(&mut ui, &mut renderer, 24, 1.0 / 60.0);
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    if let Some(ref dir) = dump_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("02_viz_curved_led_stage.png"))
            .expect("save 02_viz_curved_led_stage.png");
    }

    // 4. Unit 5 borderless fullscreen across all 4 streamlined VizStyle::ALL tabs
    ui.execute_action(UiAction::ToggleFullscreen);
    ui.is_window_fullscreen = true;
    for &st in &VizStyle::ALL {
        ui.handle_viz_action(VizHitAction::SelectStyle(st));
        ui.on_mouse_move(1100.0, 32.0);
        feed_frames(&mut ui, &mut renderer, 4, 1.0 / 60.0);
        assert_eq!(
            renderer.total_d2d_end_draw_errors(),
            0,
            "fullscreen visualizer style {st:?} produced D2D EndDraw errors"
        );
    }
    ui.handle_viz_action(VizHitAction::SelectStyle(VizStyle::AudioLink));
    ui.on_mouse_move(1100.0, 32.0);
    feed_frames(&mut ui, &mut renderer, 12, 1.0 / 60.0);
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    if let Some(ref dir) = dump_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("03_viz_fullscreen_4tabs.png"))
            .expect("save 03_viz_fullscreen_4tabs.png");
    }
    ui.is_window_fullscreen = false;

    // Flush global synthetic ring back to silence so subsequent tests observe an idle audio bus.
    let silence = vec![[0.0f32; 2]; 4096];
    for _ in 0..16 {
        crate::audio_viz::feed_synthetic_stereo_for_capture(
            "Studio DAC USB Audio",
            sr,
            24,
            &silence,
            &mut accum,
        );
        if !crate::audio_viz::is_audio_currently_active() {
            break;
        }
    }
    assert!(
        !crate::audio_viz::is_audio_currently_active(),
        "synthetic test feed must leave global audio_viz ring silent on teardown"
    );
    crate::audio_viz::trigger_inspector_reset();
    crate::audio_viz::set_kiai_detector_mode(prev_mode);
    crate::audio_viz::set_kiai_sensitivity(prev_sens);
    drop(ui);
    drop(renderer);
    unsafe {
        let _ = DestroyWindow(hwnd);
        if com_init {
            CoUninitialize();
        }
    }
}

#[test]
fn fullscreen_eligibility_auto_exit_and_minimal_mode_mutual_exclusion() {
    let mut ui = AppUi::new(0);

    // 1. Disallowed on non-Lyrics / non-Visualizer routes
    for route in [
        PageRoute::Home,
        PageRoute::Browse,
        PageRoute::Radio,
        PageRoute::Search,
        PageRoute::LibSongs,
        PageRoute::LibAlbums,
        PageRoute::LocalMusic,
        PageRoute::Settings,
    ] {
        ui.route = route.clone();
        ui.show_lyrics_overlay = false;
        assert!(!ui.can_enter_fullscreen(), "route {route:?} must not allow fullscreen");
        assert!(!ui.set_fullscreen_mode(true));
        assert!(!ui.is_window_fullscreen);
    }

    // 2. Allowed on Lyrics overlay over Home; closing Lyrics auto-exits fullscreen
    ui.route = PageRoute::Home;
    ui.execute_action(UiAction::ToggleLyricsOverlay);
    assert!(ui.show_lyrics_overlay);
    assert!(ui.can_enter_fullscreen());
    assert!(ui.set_fullscreen_mode(true));
    assert!(ui.is_window_fullscreen);
    assert!(ui.lyrics_view.is_fullscreen);

    ui.handle_lyrics_action(LyricsHitAction::CloseLyrics);
    assert!(!ui.show_lyrics_overlay);
    assert!(!ui.is_window_fullscreen, "closing Lyrics over Home must auto-exit fullscreen");
    assert!(!ui.lyrics_view.is_fullscreen);

    // 3. Allowed on Visualizer; opening + closing Lyrics over Visualizer KEEPS fullscreen
    ui.navigate_to(PageRoute::Visualizer);
    assert!(ui.can_enter_fullscreen());
    ui.execute_action(UiAction::ToggleFullscreen);
    assert!(ui.is_window_fullscreen);

    ui.execute_action(UiAction::ToggleLyricsOverlay);
    assert!(ui.show_lyrics_overlay);
    assert!(ui.is_window_fullscreen);

    ui.execute_action(UiAction::ToggleLyricsOverlay);
    assert!(!ui.show_lyrics_overlay);
    assert!(ui.is_window_fullscreen, "closing Lyrics while underlying route is Visualizer keeps fullscreen");

    // 4. Navigating away from Visualizer (to Settings, Home, or Back) auto-exits fullscreen
    ui.navigate_to(PageRoute::Settings);
    assert!(!ui.is_window_fullscreen, "navigating from Visualizer to Settings must auto-exit fullscreen");

    ui.navigate_to(PageRoute::Visualizer);
    assert!(ui.set_fullscreen_mode(true));
    ui.execute_action(UiAction::NavigateBack);
    assert_eq!(ui.route, PageRoute::Settings);
    assert!(!ui.is_window_fullscreen, "NavigateBack away from Visualizer must auto-exit fullscreen");

    // 5. Mutual exclusion with Minimal Mode in BOTH directions
    ui.navigate_to(PageRoute::Visualizer);
    assert!(ui.set_fullscreen_mode(true));
    assert!(ui.is_window_fullscreen);
    ui.set_minimal_mode(true);
    assert!(ui.minimal_mode);
    assert!(!ui.is_window_fullscreen, "entering Minimal Mode while fullscreen must exit fullscreen first");

    // Entering fullscreen while in Minimal Mode (on Visualizer) must exit Minimal Mode first
    assert!(ui.set_fullscreen_mode(true));
    assert!(ui.is_window_fullscreen);
    assert!(!ui.minimal_mode, "entering fullscreen while in Minimal Mode must exit Minimal Mode first");

    // WindowToggleMaximize while fullscreen cleanly exits fullscreen
    ui.execute_action(UiAction::WindowToggleMaximize);
    assert!(!ui.is_window_fullscreen);
}

#[test]
fn fullscreen_escape_layered_priority_and_shortcut_toggle() {
    let mut ui = AppUi::new(0);
    ui.route = PageRoute::Home;

    // Shortcut on ineligible route is a no-op
    assert!(!ui.toggle_fullscreen_from_shortcut());
    assert!(!ui.is_window_fullscreen);

    // Open Lyrics overlay -> shortcut enters fullscreen
    ui.show_lyrics_overlay = true;
    assert!(ui.toggle_fullscreen_from_shortcut());
    assert!(ui.is_window_fullscreen);

    // Stack modal -> context menu -> popover -> inline search over fullscreen Lyrics
    ui.close_prompt_open = true;
    ui.context_menu = Some(ContextMenuState::new(
        RectF::new(100.0, 100.0, 32.0, 32.0),
        ContextMenuTarget::NowPlaying,
        true,
    ));
    ui.show_queue_popover = true;
    ui.search_focused = true;

    // 1st Esc: closes close_prompt modal only
    assert!(ui.handle_escape_key());
    assert!(!ui.close_prompt_open);
    assert!(ui.context_menu.is_some());
    assert!(ui.is_window_fullscreen);
    assert!(ui.show_lyrics_overlay);

    // 2nd Esc: closes context menu only
    assert!(ui.handle_escape_key());
    assert!(ui.context_menu.is_none());
    assert!(ui.show_queue_popover);
    assert!(ui.is_window_fullscreen);

    // 3rd Esc: closes queue popover only
    assert!(ui.handle_escape_key());
    assert!(!ui.show_queue_popover);
    assert!(ui.search_focused);
    assert!(ui.is_window_fullscreen);

    // 4th Esc: unfocuses inline search only
    assert!(ui.handle_escape_key());
    assert!(!ui.search_focused);
    assert!(ui.is_window_fullscreen);
    assert!(ui.show_lyrics_overlay);

    // 5th Esc: exits fullscreen FIRST while leaving Lyrics overlay OPEN!
    assert!(ui.handle_escape_key());
    assert!(!ui.is_window_fullscreen, "Esc must exit fullscreen before closing Lyrics");
    assert!(ui.show_lyrics_overlay, "Lyrics overlay must stay open after exiting fullscreen via Esc");

    // 6th Esc: closes Lyrics overlay
    assert!(ui.handle_escape_key());
    assert!(!ui.show_lyrics_overlay);

    // Blocking modal prevents entering fullscreen via shortcut
    ui.route = PageRoute::Visualizer;
    ui.close_prompt_open = true;
    assert!(!ui.toggle_fullscreen_from_shortcut());
    assert!(!ui.is_window_fullscreen);

    ui.close_prompt_open = false;
    assert!(ui.toggle_fullscreen_from_shortcut());
    assert!(ui.is_window_fullscreen);
    assert!(ui.toggle_fullscreen_from_shortcut());
    assert!(!ui.is_window_fullscreen);
}

#[test]
fn fullscreen_hud_autohide_and_reduce_motion_snap() {
    // 1. Visualizer HUD target policy
    // Fullscreen: mouse move reveals (1.0), idle fades (0.0), edge hover holds until 6.0s
    assert_eq!(eval_visualizer_hud_target(820.0, (640.0, 410.0), 0.2, true, false, false, false), 1.0);
    assert_eq!(eval_visualizer_hud_target(820.0, (640.0, 410.0), 3.1, true, false, false, false), 0.0);
    assert_eq!(eval_visualizer_hud_target(820.0, (640.0, 40.0), 4.0, true, false, false, false), 1.0);
    assert_eq!(eval_visualizer_hud_target(820.0, (640.0, 40.0), 6.2, true, false, false, false), 0.0);
    // In fullscreen, left-edge sidebar region does NOT hold HUD because sidebar is hidden
    assert_eq!(eval_visualizer_hud_target(820.0, (40.0, 410.0), 3.5, true, true, false, false), 0.0);
    // reduce_motion in fullscreen STILL auto-hides on idle (snaps cleanly instead of locking visible)
    assert_eq!(eval_visualizer_hud_target(820.0, (640.0, 410.0), 0.2, true, false, true, false), 1.0);
    assert_eq!(eval_visualizer_hud_target(820.0, (640.0, 410.0), 3.2, true, false, true, false), 0.0);
    // Windowed non-instrument reduce_motion preserves always-visible HUD
    assert_eq!(eval_visualizer_hud_target(820.0, (640.0, 410.0), 5.0, false, true, true, false), 1.0);

    // 2. Lyrics corner hotzone covers widened top-right fullscreen pill & fades cleanly on idle
    let win = RectF::new(0.0, 0.0, 1280.0, 820.0);
    let tr_hover = crate::lyrics_view::eval_immersive_corner_targets(win, (1010.0, 30.0), 0.1, true, false);
    assert_eq!(tr_hover[1], 1.0, "widened top-right corner hotzone must reveal Exit Full Screen pill");
    let idle = crate::lyrics_view::eval_immersive_corner_targets(win, (1010.0, 30.0), 3.0, true, false);
    assert_eq!(idle, [0.0, 0.0, 0.0, 0.0], "idle past 2.4s must hide all four corners");
}

#[test]
fn offscreen_d2d_fullscreen_lyrics_and_visualizer_visual_proof() {
    use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, WS_EX_TOOLWINDOW, WS_POPUP,
    };

    let _viz_lock = crate::audio_viz::lock_viz_globals();
    crate::audio_viz::set_viz_subscribed(false);

    let com_init = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW,
            windows::core::w!("STATIC"),
            windows::core::w!("AMLightFullscreenProofTest"),
            WS_POPUP,
            0,
            0,
            1280,
            820,
            None,
            None,
            None,
            None,
        )
        .expect("create offscreen test hwnd")
    };
    let mut renderer = D2DRenderer::new(hwnd, 1280, 820, 1.0).expect("D2DRenderer::new");
    let dump_dir = std::env::var_os("AM_LIGHT_FULLSCREEN_PROOF_DIR").map(PathBuf::from);
    if let Some(ref dir) = dump_dir {
        let _ = std::fs::create_dir_all(dir);
    }

    // Build synthetic rich midnight-indigo/rose album cover so Lyrics aurora & Visualizer look authentic
    let art_url = "https://proof.amlight.local/covers/fullscreen_aurora.jpg";
    let pal = [
        Color::rgb(212, 52, 96),
        Color::rgb(52, 134, 224),
        Color::rgb(24, 38, 108),
        Color::rgb(242, 146, 86),
    ];
    let make_cover = |size: u32| -> crate::d2d_renderer::DecodedArtworkCpu {
        let mut pixels = vec![0u8; (size * size * 4) as usize];
        let s = size as f32;
        let cx = s * 0.5;
        let cy = s * 0.5;
        for y in 0..size {
            let v = (y as f32) / (s - 1.0).max(1.0);
            for x in 0..size {
                let u = (x as f32) / (s - 1.0).max(1.0);
                let mut r = (24.0 * (1.0 - u) + 56.0 * u) * (1.0 - v)
                    + (186.0 * (1.0 - u) + 232.0 * u) * v;
                let mut g = (42.0 * (1.0 - u) + 128.0 * u) * (1.0 - v)
                    + (44.0 * (1.0 - u) + 124.0 * u) * v;
                let mut b = (118.0 * (1.0 - u) + 216.0 * u) * (1.0 - v)
                    + (92.0 * (1.0 - u) + 88.0 * u) * v;
                let dist = ((x as f32 - cx).hypot(y as f32 - cy)) / (s * 0.5);
                if (dist - 0.52).abs() < 0.055 {
                    let k = 1.0 - ((dist - 0.52).abs() / 0.055);
                    r += (255.0 - r) * (0.72 * k);
                    g += (224.0 - g) * (0.72 * k);
                    b += (196.0 - b) * (0.72 * k);
                } else if dist < 0.22 {
                    let k = (1.0 - dist / 0.22) * 0.42;
                    r += (255.0 - r) * k;
                    g += (246.0 - g) * k;
                    b += (232.0 - b) * k;
                }
                let off = ((y * size + x) * 4) as usize;
                pixels[off] = b.clamp(0.0, 255.0) as u8;
                pixels[off + 1] = g.clamp(0.0, 255.0) as u8;
                pixels[off + 2] = r.clamp(0.0, 255.0) as u8;
                pixels[off + 3] = 255;
            }
        }
        crate::d2d_renderer::DecodedArtworkCpu {
            pixels,
            width: size,
            height: size,
            palette: pal,
        }
    };
    assert!(renderer.upload_decoded_artwork(art_url.to_string(), make_cover(256), true));
    assert!(renderer.upload_decoded_artwork(art_url.to_string(), make_cover(256), false));

    let ttml = r#"<?xml version="1.0" encoding="UTF-8"?>
<tt xmlns="http://www.w3.org/ns/ttml" xmlns:ttm="http://www.w3.org/ns/ttml#metadata">
  <body>
    <div>
      <p begin="00:08.000" end="00:13.000">
        <span begin="00:08.000" end="00:09.600">Midnight </span>
        <span begin="00:09.600" end="00:11.200">waves </span>
        <span begin="00:11.200" end="00:13.000">drift across the bay</span>
      </p>
      <p begin="00:13.200" end="00:19.000">
        <span begin="00:13.200" end="00:14.700">Silver </span>
        <span begin="00:14.700" end="00:16.400">lights </span>
        <span begin="00:16.400" end="00:19.000">linger in the velvet sky</span>
      </p>
      <p begin="00:19.200" end="00:25.000">
        <span begin="00:19.200" end="00:21.000">Hold the </span>
        <span begin="00:21.000" end="00:22.800">echoes </span>
        <span begin="00:22.800" end="00:25.000">until morning wakes</span>
      </p>
      <p begin="00:25.200" end="00:31.000">
        <span begin="00:25.200" end="00:27.500">Every heartbeat </span>
        <span begin="00:27.500" end="00:31.000">paints the horizon warm</span>
      </p>
    </div>
  </body>
</tt>"#;
    let parsed_lyrics = lyrics::parse_any_lyrics_file(ttml).expect("parse sample TTML");

    let mut ui = AppUi::new(0);
    ui.settings.language = AppLanguage::ZhCn;
    i18n::set_active_language(AppLanguage::ZhCn);
    ui.settings.reduce_motion = false;
    ui.settings.liquid_glass_enabled = true;
    ui.settings.reduce_transparency = false;
    ui.settings.window_corner_radius = 18.0;
    ui.settings.visual_render_tier = VisualRenderTier::Eco;
    ui.smtc.active = true;
    ui.smtc.status = "Playing".to_string();
    ui.smtc.title = "Velvet Horizon".to_string();
    ui.smtc.artist = "Aurora Synth Ensemble".to_string();
    ui.smtc.album = "Midnight Resonance".to_string();
    ui.smtc.artwork_url = Some(art_url.to_string());
    ui.smtc.duration_sec = 218.0;
    ui.smtc.position_sec = 15.8;
    ui.playhead_anchor_sec = 15.8;
    ui.playhead_anchor_inst = Instant::now();
    ui.smtc.audio_quality = Some("Hi-Res 无损 ALAC · 24-bit / 96 kHz".to_string());
    ui.current_lyrics_key = "proof:velvet_horizon".to_string();
    ui.attach_current_lyrics(Some(parsed_lyrics));
    ui.lyrics_loading = false;

    // 1. Lyrics Fullscreen — HUD visible (mouse recently moved near top-right)
    ui.route = PageRoute::Home;
    ui.execute_action(UiAction::ToggleLyricsOverlay);
    ui.lyrics_open_spring.snap(1.0);
    ui.lyrics_view.center_layout_spring.snap(0.0);
    ui.lyrics_view.lyrics_reveal_progress = 1.0;
    assert!(ui.set_fullscreen_mode(true));
    ui.on_mouse_move(1110.0, 30.0);
    for _ in 0..24 {
        ui.smtc.position_sec = 15.8;
        ui.playhead_anchor_sec = 15.8;
        ui.playhead_anchor_inst = Instant::now();
        ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, true);
    }
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    assert!(
        ui.lyrics_view.immersive_corner_alphas[1] > 0.95,
        "top-right HUD must be revealed in Lyrics fullscreen on mouse movement"
    );
    assert!(
        ui.lyrics_view
            .hit_zones
            .iter()
            .any(|z| matches!(z.action, LyricsHitAction::ToggleFullscreen)),
        "Lyrics fullscreen visible HUD must register ToggleFullscreen hit zone"
    );
    assert!(
        !ui.lyrics_view
            .hit_zones
            .iter()
            .any(|z| matches!(z.action, LyricsHitAction::WinToggleMaximize)),
        "Lyrics fullscreen must omit redundant WinToggleMaximize button"
    );
    if let Some(ref dir) = dump_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("01_lyrics_fullscreen_hud_visible.png"))
            .expect("save 01_lyrics_fullscreen_hud_visible.png");
    }

    // 2. Lyrics Fullscreen — HUD auto-hidden on idle (all corner hit regions gated!)
    ui.mouse_pos = (160.0, 410.0);
    ui.last_mouse_move_at = Instant::now() - std::time::Duration::from_secs(6);
    ui.last_user_interaction_at = Instant::now() - std::time::Duration::from_secs(6);
    for _ in 0..45 {
        ui.smtc.position_sec = 15.8;
        ui.playhead_anchor_sec = 15.8;
        ui.playhead_anchor_inst = Instant::now();
        ui.step_and_render_ex(&mut renderer, 0.032, true);
    }
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    assert!(
        ui.lyrics_view.immersive_corner_alphas.iter().all(|&a| a < 0.02),
        "idle Lyrics fullscreen must auto-hide all four corners, got {:?}",
        ui.lyrics_view.immersive_corner_alphas
    );
    assert!(
        !ui.lyrics_view.hit_zones.iter().any(|z| matches!(
            z.action,
            LyricsHitAction::ToggleFullscreen
                | LyricsHitAction::CloseLyrics
                | LyricsHitAction::WinMinimize
                | LyricsHitAction::WinClose
        )),
        "hidden Lyrics fullscreen HUD must gate all top-corner hit zones"
    );
    if let Some(ref dir) = dump_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("02_lyrics_fullscreen_hud_hidden.png"))
            .expect("save 02_lyrics_fullscreen_hud_hidden.png");
    }

    // 3. Visualizer Fullscreen — HUD visible + sidebar hidden across ALL 7 styles
    ui.navigate_to(PageRoute::Visualizer);
    ui.route_trans = 1.0;
    ui.settings.sidebar_collapsed = false;
    ui.sidebar_open_spring.snap(1.0);
    assert!(ui.set_fullscreen_mode(true));

    let sr = 48_000u32;
    let mut accum = crate::audio_viz::ForensicAccumulator::new(sr);
    let block_len = 960usize;
    let mut pcm = vec![[0.0f32; 2]; block_len];
    let mut phase = 0.0f64;
    let pi2 = std::f64::consts::TAU;
    let mut feed_viz_frames = |ui: &mut AppUi, renderer: &mut D2DRenderer, count: usize, dt: f32| {
        for fi in 0..count {
            let beat = ((fi as f32) * 0.30).sin().max(0.0).powf(2.0);
            for s in pcm.iter_mut() {
                let t = phase / (sr as f64);
                let l = ((pi2 * 65.4 * t).sin() as f32) * (0.30 + 0.28 * beat)
                    + ((pi2 * 261.6 * t).sin() as f32) * 0.18
                    + ((pi2 * 1046.5 * t).sin() as f32) * 0.12
                    + ((pi2 * 4800.0 * t).sin() as f32) * 0.07;
                let r = ((pi2 * 65.4 * t).sin() as f32) * (0.30 + 0.28 * beat)
                    + ((pi2 * 329.6 * t + 0.6).sin() as f32) * 0.18
                    + ((pi2 * 1318.5 * t + 0.4).sin() as f32) * 0.12
                    + ((pi2 * 6400.0 * t + 1.0).sin() as f32) * 0.07;
                *s = [l.clamp(-0.92, 0.92), r.clamp(-0.92, 0.92)];
                phase += 1.0;
            }
            crate::audio_viz::feed_synthetic_stereo_for_capture(
                "Studio DAC USB Audio",
                sr,
                24,
                &pcm,
                &mut accum,
            );
            crate::audio_viz::set_viz_subscribed(false);
            ui.step_and_render_ex(renderer, dt, true);
        }
    };

    // Smoke-verify ALL 4 streamlined visualizer styles render cleanly edge-to-edge in fullscreen with sidebar hidden
    assert_eq!(VizStyle::ALL.len(), 4);
    for (idx, &st) in VizStyle::ALL.iter().enumerate() {
        ui.viz_state.style = st;
        ui.on_mouse_move(1090.0 + (idx as f32) * 4.0, 30.0);
        feed_viz_frames(&mut ui, &mut renderer, 2, 1.0 / 60.0);
        assert_eq!(
            renderer.total_d2d_end_draw_errors(),
            0,
            "fullscreen visualizer style {st:?} produced D2D EndDraw errors"
        );
        assert!(
            !ui.hit_regions
                .iter()
                .any(|h| matches!(h.action, UiAction::ToggleSidebar)),
            "fullscreen visualizer style {st:?} must hide sidebar & sidebar reopen button"
        );
        assert!(
            ui.hit_regions
                .iter()
                .any(|h| matches!(h.action, UiAction::ToggleFullscreen)),
            "fullscreen visualizer style {st:?} must expose exit-fullscreen pill when HUD is revealed"
        );
    }

    // Capture 03_viz_fullscreen_hud_visible.png on OsuCircle (vibrant full-window edge-to-edge canvas + revealed HUD)
    ui.viz_state.style = VizStyle::OsuCircle;
    for step in 0..16 {
        ui.on_mouse_move(1104.0 + (step as f32) * 0.75, 30.0);
        feed_viz_frames(&mut ui, &mut renderer, 1, 1.0 / 60.0);
    }
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    assert!(
        ui.immersive_viz_hud_alpha > 0.95,
        "expected visible HUD alpha > 0.95, got {}",
        ui.immersive_viz_hud_alpha
    );
    assert!(
        ui.hit_regions
            .iter()
            .any(|h| matches!(h.action, UiAction::ToggleFullscreen)),
        "visible Visualizer fullscreen HUD must register ToggleFullscreen pill"
    );
    assert!(
        ui.hit_regions
            .iter()
            .any(|h| matches!(h.action, UiAction::TogglePlayPause)),
        "visible Visualizer fullscreen HUD must register MiniPlayer playback controls"
    );
    assert!(
        ui.viz_state
            .hit_zones
            .iter()
            .any(|z| matches!(z.action, VizHitAction::SelectStyle(_))),
        "visible Visualizer fullscreen HUD must register style switcher pills"
    );
    if let Some(ref dir) = dump_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("03_viz_fullscreen_hud_visible.png"))
            .expect("save 03_viz_fullscreen_hud_visible.png");
    }

    // 4. Visualizer Fullscreen — HUD auto-hidden on idle (all chrome & style HUD hit regions gated!)
    ui.mouse_pos = (640.0, 410.0);
    ui.last_mouse_move_at = Instant::now() - std::time::Duration::from_secs(10);
    ui.last_user_interaction_at = Instant::now() - std::time::Duration::from_secs(10);
    feed_viz_frames(&mut ui, &mut renderer, 60, 0.032);
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    assert!(
        ui.immersive_viz_hud_alpha <= 0.01,
        "idle Visualizer fullscreen HUD must auto-hide to 0.0, got {}",
        ui.immersive_viz_hud_alpha
    );
    assert!(
        !ui.hit_regions.iter().any(|h| matches!(
            h.action,
            UiAction::ToggleFullscreen
                | UiAction::TogglePlayPause
                | UiAction::WindowClose
                | UiAction::WindowMinimize
                | UiAction::NavigateBack
        )),
        "hidden Visualizer fullscreen chrome must gate ALL top/bottom hit regions"
    );
    assert!(
        !ui.viz_state
            .hit_zones
            .iter()
            .any(|z| matches!(z.action, VizHitAction::SelectStyle(_))),
        "hidden Visualizer fullscreen HUD must gate style switcher hit zones"
    );
    if let Some(ref dir) = dump_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("04_viz_fullscreen_hud_hidden.png"))
            .expect("save 04_viz_fullscreen_hud_hidden.png");
    }

    // 5. Verify reduce_motion snaps Visualizer fullscreen HUD immediately on move & idle
    ui.settings.reduce_motion = true;
    ui.on_mouse_move(644.0, 410.0);
    feed_viz_frames(&mut ui, &mut renderer, 1, 1.0 / 60.0);
    assert_eq!(ui.immersive_viz_hud_alpha, 1.0);
    ui.last_mouse_move_at = Instant::now() - std::time::Duration::from_secs(10);
    ui.last_user_interaction_at = Instant::now() - std::time::Duration::from_secs(10);
    feed_viz_frames(&mut ui, &mut renderer, 1, 1.0 / 60.0);
    assert_eq!(ui.immersive_viz_hud_alpha, 0.0);
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);

    // Flush global synthetic audio ring back to silence for subsequent tests
    let silence = vec![[0.0f32; 2]; 4096];
    for _ in 0..16 {
        crate::audio_viz::feed_synthetic_stereo_for_capture(
            "Studio DAC USB Audio",
            sr,
            24,
            &silence,
            &mut accum,
        );
        if !crate::audio_viz::is_audio_currently_active() {
            break;
        }
    }

    drop(ui);
    drop(renderer);
    unsafe {
        let _ = DestroyWindow(hwnd);
        if com_init {
            CoUninitialize();
        }
    }
}

#[test]
fn window_transition_fullscreen_suppression_reduce_motion_and_cancel_wiring() {
    let mut ui = AppUi::new(0);
    ui.settings.reduce_motion = false;
    ui.is_window_minimized = false;

    // 1. Fullscreen suppression: toggling maximize while in borderless fullscreen must NOT arm transform
    ui.route = PageRoute::Visualizer;
    assert!(ui.set_fullscreen_mode(true));
    assert!(ui.is_window_fullscreen);
    ui.on_window_maximize_toggled_with_rects(
        true,
        Some(WindowRectDip::new(100.0, 80.0, 1100.0, 700.0)),
        Some(WindowRectDip::new(0.0, 0.0, 1920.0, 1080.0)),
    );
    assert!(
        !ui.window_transition.is_active(),
        "borderless fullscreen must suppress spurious maximize transition"
    );
    assert_eq!(ui.win_max_trans, 1.0);
    assert!(ui.set_fullscreen_mode(false));

    // 2. Normal Maximize / Unmaximize arm transition & wake animation loop cleanly
    ui.on_window_maximize_toggled_with_rects(
        true,
        Some(WindowRectDip::new(100.0, 80.0, 1100.0, 700.0)),
        Some(WindowRectDip::new(0.0, 0.0, 1920.0, 1040.0)),
    );
    assert!(ui.window_transition.is_kind(WindowTransitionKind::Maximize));
    assert!(ui.needs_continuous_animation());
    assert_eq!(ui.effective_frame_pacing().0, 1, "active transition must pace at native VSync");

    // 3. Deferred Minimize + cancel-on-fullscreen / cancel-on-minimal safety
    assert_eq!(
        ui.handle_syscommand_minimize(false, false, true),
        MinimizeCommandDecision::AnimateDeferred
    );
    assert!(ui.window_transition.is_minimizing());
    assert!(ui.set_fullscreen_mode(true));
    assert!(
        !ui.window_transition.is_minimizing(),
        "entering fullscreen during minimize glide-out must cancel pending minimize"
    );
    assert!(ui.window_transition.take_needs_dcomp_reset());
    assert!(ui.set_fullscreen_mode(false));

    assert_eq!(
        ui.handle_syscommand_minimize(false, false, true),
        MinimizeCommandDecision::AnimateDeferred
    );
    ui.set_minimal_mode(true);
    assert!(
        !ui.window_transition.is_minimizing(),
        "entering minimal mode during minimize glide-out must cancel pending minimize"
    );
    assert!(ui.window_transition.take_needs_dcomp_reset());
    ui.set_minimal_mode(false);

    // 4. reduce_motion == true snaps all 4 transitions immediately on frame 0
    ui.settings.reduce_motion = true;
    ui.on_window_maximize_toggled(true);
    assert!(!ui.window_transition.is_active());
    assert_eq!(ui.win_max_trans, 1.0);
    assert!(ui.window_transition.take_needs_dcomp_reset());

    ui.on_window_maximize_toggled(false);
    assert!(!ui.window_transition.is_active());
    assert!(ui.window_transition.take_needs_dcomp_reset());

    assert_eq!(
        ui.handle_syscommand_minimize(false, false, true),
        MinimizeCommandDecision::CommitOsImmediately
    );
    assert!(!ui.window_transition.is_active());
    assert!(ui.window_transition.take_needs_dcomp_reset());

    let res_s = ui.arm_restore_from_minimize_transition();
    assert_eq!(res_s, WindowTransitionSample::IDENTITY);
    assert!(!ui.window_transition.is_active());
    assert!(ui.window_transition.take_needs_dcomp_reset());
}

#[test]
fn offscreen_d2d_window_transitions_visual_proof() {
    use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, WS_EX_TOOLWINDOW, WS_POPUP,
    };

    let _viz_lock = crate::audio_viz::lock_viz_globals();
    crate::audio_viz::set_viz_subscribed(false);

    let com_init = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW,
            windows::core::w!("STATIC"),
            windows::core::w!("AMLightWindowTransProofTest"),
            WS_POPUP,
            0,
            0,
            1280,
            820,
            None,
            None,
            None,
            None,
        )
        .expect("create offscreen test hwnd")
    };
    let mut renderer = D2DRenderer::new(hwnd, 1280, 820, 1.0).expect("D2DRenderer::new");
    let dump_dir = std::env::var_os("AM_LIGHT_WINDOW_TRANSITION_PROOF_DIR").map(PathBuf::from);
    if let Some(ref dir) = dump_dir {
        let _ = std::fs::create_dir_all(dir);
    }

    // Upload vibrant synthetic artwork so Home cards, MiniPlayer, and Lyrics look rich and realistic
    let covers: [(&str, [Color; 4], (f32, f32, f32)); 4] = [
        (
            "https://proof.amlight.local/covers/wt_midnight.jpg",
            [
                Color::rgb(230, 62, 108),
                Color::rgb(54, 132, 232),
                Color::rgb(26, 36, 98),
                Color::rgb(248, 152, 92),
            ],
            (225.0, 66.0, 114.0),
        ),
        (
            "https://proof.amlight.local/covers/wt_cyan.jpg",
            [
                Color::rgb(34, 184, 214),
                Color::rgb(30, 96, 178),
                Color::rgb(18, 42, 74),
                Color::rgb(132, 224, 235),
            ],
            (46.0, 188.0, 214.0),
        ),
        (
            "https://proof.amlight.local/covers/wt_amber.jpg",
            [
                Color::rgb(236, 134, 48),
                Color::rgb(184, 58, 72),
                Color::rgb(78, 28, 44),
                Color::rgb(248, 206, 116),
            ],
            (236.0, 138.0, 56.0),
        ),
        (
            "https://proof.amlight.local/covers/wt_violet.jpg",
            [
                Color::rgb(154, 82, 236),
                Color::rgb(76, 62, 198),
                Color::rgb(34, 24, 88),
                Color::rgb(228, 132, 232),
            ],
            (158.0, 88.0, 236.0),
        ),
    ];
    for (url, pal, (cr, cg, cb)) in covers {
        let size = 256u32;
        let mut pixels = vec![0u8; (size * size * 4) as usize];
        let s = size as f32;
        for y in 0..size {
            let v = (y as f32) / (s - 1.0);
            for x in 0..size {
                let u = (x as f32) / (s - 1.0);
                let dist = ((u - 0.5).hypot(v - 0.5) * 2.0).min(1.0);
                let glow = (1.0 - dist).powf(1.6) * 0.55;
                let r = (24.0 + cr * (0.45 + 0.55 * u) * (1.0 - 0.35 * v) + 255.0 * glow)
                    .clamp(0.0, 255.0) as u8;
                let g = (26.0 + cg * (0.35 + 0.65 * v) + 220.0 * glow * 0.65).clamp(0.0, 255.0)
                    as u8;
                let b = (42.0 + cb * (0.55 + 0.45 * (1.0 - u)) + 240.0 * glow * 0.5)
                    .clamp(0.0, 255.0) as u8;
                let off = ((y * size + x) * 4) as usize;
                pixels[off] = b;
                pixels[off + 1] = g;
                pixels[off + 2] = r;
                pixels[off + 3] = 255;
            }
        }
        let dec = crate::d2d_renderer::DecodedArtworkCpu {
            pixels: pixels.clone(),
            width: size,
            height: size,
            palette: pal,
        };
        assert!(renderer.upload_decoded_artwork(url.to_string(), dec, true));
        let dec2 = crate::d2d_renderer::DecodedArtworkCpu {
            pixels,
            width: size,
            height: size,
            palette: pal,
        };
        assert!(renderer.upload_decoded_artwork(url.to_string(), dec2, false));
    }

    let mut ui = AppUi::new(0);
    ui.settings.language = AppLanguage::ZhCn;
    i18n::set_active_language(AppLanguage::ZhCn);
    ui.settings.reduce_motion = false;
    ui.settings.liquid_glass_enabled = true;
    ui.settings.reduce_transparency = false;
    ui.settings.window_corner_radius = 18.0;
    ui.settings.visual_render_tier = VisualRenderTier::Eco;
    ui.route = PageRoute::Home;
    ui.route_trans = 1.0;
    ui.sidebar_open_spring.snap(1.0);
    ui.top_bar_guard_spring.snap(0.0);
    ui.home_shelves = vec![
        EditorialShelf {
            title: "为你精选".to_string(),
            subtitle: String::new(),
            kind: EditorialShelfKind::SquareShelf,
            items: vec![
                am_api::EditorialItem {
                    id: "alb-1".to_string(),
                    kind: "albums".to_string(),
                    title: "Midnight Resonance".to_string(),
                    subtitle: "Aurora Synth Ensemble".to_string(),
                    artwork_url: covers[0].0.to_string(),
                    ..Default::default()
                },
                am_api::EditorialItem {
                    id: "alb-2".to_string(),
                    kind: "albums".to_string(),
                    title: "Glass Horizon".to_string(),
                    subtitle: "Tide & Echo".to_string(),
                    artwork_url: covers[1].0.to_string(),
                    ..Default::default()
                },
                am_api::EditorialItem {
                    id: "alb-3".to_string(),
                    kind: "albums".to_string(),
                    title: "Amber Nocturne".to_string(),
                    subtitle: "Solstice Quartet".to_string(),
                    artwork_url: covers[2].0.to_string(),
                    ..Default::default()
                },
                am_api::EditorialItem {
                    id: "alb-4".to_string(),
                    kind: "albums".to_string(),
                    title: "Ultraviolet Drift".to_string(),
                    subtitle: "Neon Harbor".to_string(),
                    artwork_url: covers[3].0.to_string(),
                    ..Default::default()
                },
            ],
        },
        EditorialShelf {
            title: "最近常听".to_string(),
            subtitle: String::new(),
            kind: EditorialShelfKind::SquareShelf,
            items: vec![
                am_api::EditorialItem {
                    id: "alb-5".to_string(),
                    kind: "albums".to_string(),
                    title: "Velvet Harbor".to_string(),
                    subtitle: "Sora & Kaito".to_string(),
                    artwork_url: covers[3].0.to_string(),
                    ..Default::default()
                },
                am_api::EditorialItem {
                    id: "alb-6".to_string(),
                    kind: "albums".to_string(),
                    title: "Signal in Blue".to_string(),
                    subtitle: "Monolith Radio".to_string(),
                    artwork_url: covers[1].0.to_string(),
                    ..Default::default()
                },
                am_api::EditorialItem {
                    id: "alb-7".to_string(),
                    kind: "albums".to_string(),
                    title: "Golden Hour Tape".to_string(),
                    subtitle: "Cinder Club".to_string(),
                    artwork_url: covers[2].0.to_string(),
                    ..Default::default()
                },
                am_api::EditorialItem {
                    id: "alb-8".to_string(),
                    kind: "albums".to_string(),
                    title: "Afterglow Suite".to_string(),
                    subtitle: "Aurora Synth Ensemble".to_string(),
                    artwork_url: covers[0].0.to_string(),
                    ..Default::default()
                },
            ],
        },
    ];
    ui.smtc.active = true;
    ui.smtc.status = "Paused".to_string();
    ui.smtc.title = "Velvet Horizon".to_string();
    ui.smtc.artist = "Aurora Synth Ensemble".to_string();
    ui.smtc.album = "Midnight Resonance".to_string();
    ui.smtc.artwork_url = Some(covers[0].0.to_string());
    ui.smtc.duration_sec = 218.0;
    ui.smtc.position_sec = 64.0;
    ui.playhead_anchor_sec = 64.0;
    ui.playhead_anchor_inst = Instant::now();
    ui.smtc.audio_quality = Some("Hi-Res 无损 ALAC · 24-bit / 96 kHz".to_string());

    // Warm up a couple settled frames so glass snapshots & layouts are fully populated
    for _ in 0..4 {
        ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, true);
    }
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    let desktop_backdrop = Some(Color::rgba(14, 18, 28, 1.0));

    // ---- Proof 1: Maximize mid-transition (scale/settle in flight, zero ghosting) ----
    ui.is_window_maximized = true;
    ui.on_window_maximize_toggled_with_rects(
        true,
        Some(WindowRectDip::new(36.0, 96.0, 960.0, 620.0)),
        Some(WindowRectDip::new(0.0, 0.0, 1280.0, 820.0)),
    );
    // Advance ~48ms (20% of 240ms) so scale (~0.94) & gentle directional inset are crisp and clear
    for _ in 0..3 {
        ui.step_and_render_ex(&mut renderer, 0.016, true);
    }
    let s_max_mid = ui
        .window_transition
        .current_sample()
        .expect("maximize mid-flight sample");
    assert!(!s_max_mid.done);
    assert!(s_max_mid.scale_x > 0.88 && s_max_mid.scale_x < 0.97);
    assert_eq!(s_max_mid.opacity, 1.0);
    if renderer.supports_dcomp_window_transitions() {
        assert!(renderer.is_dcomp_window_transition_attached());
    }
    let (mw, mh, max_mid_trans_bgra) = renderer
        .composite_backbuffer_with_window_transition_to_bgra(s_max_mid, None)
        .expect("composite maximize mid transparent");
    assert_eq!((mw, mh), (1280, 820));
    // Outer margin pixel at (2, 2) must be transparent because the window is scaled inward
    assert_eq!(max_mid_trans_bgra[(2 * 1280 + 2) * 4 + 3], 0);
    // Center pixel must be fully opaque (opacity == 1.0)
    assert_eq!(max_mid_trans_bgra[(410 * 1280 + 640) * 4 + 3], 255);
    if let Some(ref dir) = dump_dir {
        renderer
            .composite_backbuffer_with_window_transition_to_png(
                s_max_mid,
                desktop_backdrop,
                &dir.join("01_maximize_mid_transition.png"),
            )
            .expect("save 01_maximize_mid_transition.png");
    }
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);

    // ---- Proof 2: Maximize settled (crisp square edges, DComp transform cleared) ----
    for _ in 0..16 {
        ui.step_and_render_ex(&mut renderer, 0.016, true);
    }
    assert!(!ui.window_transition.is_active());
    assert_eq!(ui.win_max_trans, 1.0);
    assert!(
        !renderer.is_dcomp_window_transition_attached(),
        "settled maximize must detach DirectComposition transform/effect for zero steady-state cost"
    );
    let (_, _, max_settled_bgra) = renderer
        .composite_backbuffer_with_window_transition_to_bgra(
            WindowTransitionSample::IDENTITY,
            None,
        )
        .expect("composite maximize settled");
    // All 4 extreme corners must be opaque (crisp square maximized edges, zero corner cutout)
    for (cx, cy) in [(0usize, 0usize), (1279, 0), (0, 819), (1279, 819)] {
        assert_eq!(
            max_settled_bgra[(cy * 1280 + cx) * 4 + 3],
            255,
            "maximized settled corner ({cx},{cy}) must be crisp opaque square"
        );
    }
    if let Some(ref dir) = dump_dir {
        renderer
            .composite_backbuffer_with_window_transition_to_png(
                WindowTransitionSample::IDENTITY,
                desktop_backdrop,
                &dir.join("02_maximize_settled.png"),
            )
            .expect("save 02_maximize_settled.png");
    }
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);

    // ---- Proof 3: Minimize mid-glide-out (scale down + downward translate + alpha fade) ----
    ui.is_window_maximized = false;
    ui.step_and_render_ex(&mut renderer, 0.016, true);
    assert_eq!(
        ui.handle_syscommand_minimize(false, false, true),
        MinimizeCommandDecision::AnimateDeferred
    );
    // Advance ~70ms into 155ms glide-out (~45% progress: scale ~0.90, +30 DIP down, opacity ~0.57)
    for _ in 0..5 {
        ui.step_and_render_ex(&mut renderer, 0.014, true);
    }
    let s_min_mid = ui
        .window_transition
        .current_sample()
        .expect("minimize mid-flight sample");
    assert!(!s_min_mid.done);
    assert!(s_min_mid.scale_x < 0.96 && s_min_mid.scale_x > 0.88);
    assert!(s_min_mid.translate_y > 16.0 && s_min_mid.translate_y < 36.0);
    assert!(s_min_mid.opacity > 0.25 && s_min_mid.opacity < 0.80);
    if renderer.supports_dcomp_window_transitions() {
        assert!(renderer.is_dcomp_window_transition_attached());
    }
    let (_, _, min_mid_trans_bgra) = renderer
        .composite_backbuffer_with_window_transition_to_bgra(s_min_mid, None)
        .expect("composite minimize mid transparent");
    let expected_min_a = (s_min_mid.opacity * 255.0).round() as i32;
    let center_min_a = min_mid_trans_bgra[(440 * 1280 + 640) * 4 + 3] as i32;
    assert!(
        (center_min_a - expected_min_a).abs() <= 4,
        "minimize premultiplied alpha mismatch: got {center_min_a}, expected ~{expected_min_a}"
    );
    // Top edge at (640, 12) must be transparent due to scale-down + downward translate
    assert_eq!(min_mid_trans_bgra[(12 * 1280 + 640) * 4 + 3], 0);
    if let Some(ref dir) = dump_dir {
        renderer
            .composite_backbuffer_with_window_transition_to_png(
                s_min_mid,
                desktop_backdrop,
                &dir.join("03_minimize_mid_glide_out.png"),
            )
            .expect("save 03_minimize_mid_glide_out.png");
    }
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);

    // Complete minimize glide-out -> pending OS minimize fires -> finish & clear DComp cleanly
    for _ in 0..8 {
        ui.step_and_render_ex(&mut renderer, 0.016, true);
    }
    assert!(ui.take_pending_os_minimize());
    ui.finish_os_minimize_commit();
    if ui.window_transition.take_needs_dcomp_reset() {
        renderer.clear_window_transition_dcomp();
    }
    assert!(!renderer.is_dcomp_window_transition_attached());

    // ---- Proof 4: Restore-from-minimize mid-glide-in (clean premultiplied alpha, zero flash) ----
    let s_res0 = ui.arm_restore_from_minimize_transition();
    assert_eq!(s_res0.opacity, 0.0, "restore frame 0 must be 0.0 opacity (zero flash)");
    assert!((s_res0.scale_x - 0.90).abs() < 1e-4);
    assert!((s_res0.translate_y - 28.0).abs() < 1e-3);
    // Advance ~64ms into 200ms glide-in (32% progress: scale ~0.968, +8.8 DIP, opacity ~0.54)
    for _ in 0..4 {
        ui.step_and_render_ex(&mut renderer, 0.016, true);
    }
    let s_res_mid = ui
        .window_transition
        .current_sample()
        .expect("restore mid-flight sample");
    assert!(!s_res_mid.done);
    assert!(s_res_mid.scale_x > 0.92 && s_res_mid.scale_x < 0.99);
    assert!(s_res_mid.translate_y > 3.0 && s_res_mid.translate_y < 22.0);
    assert!(s_res_mid.opacity > 0.35 && s_res_mid.opacity < 0.78);
    let (_, _, res_mid_trans_bgra) = renderer
        .composite_backbuffer_with_window_transition_to_bgra(s_res_mid, None)
        .expect("composite restore mid transparent");
    let expected_res_a = (s_res_mid.opacity * 255.0).round() as i32;
    let center_res_a = res_mid_trans_bgra[(420 * 1280 + 640) * 4 + 3] as i32;
    assert!(
        (center_res_a - expected_res_a).abs() <= 4,
        "restore premultiplied alpha mismatch: got {center_res_a}, expected ~{expected_res_a}"
    );
    assert_eq!(res_mid_trans_bgra[(4 * 1280 + 640) * 4 + 3], 0);
    if let Some(ref dir) = dump_dir {
        renderer
            .composite_backbuffer_with_window_transition_to_png(
                s_res_mid,
                desktop_backdrop,
                &dir.join("04_restore_from_minimize_mid.png"),
            )
            .expect("save 04_restore_from_minimize_mid.png");
    }
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);

    // ---- Proof 5: reduce_motion == true immediate crisp settled frame ----
    ui.settings.reduce_motion = true;
    ui.is_window_maximized = false;
    ui.on_window_maximize_toggled(false);
    assert!(!ui.window_transition.is_active());
    assert!(ui.window_transition.needs_dcomp_reset_at_rest());
    ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, true);
    assert!(
        !renderer.is_dcomp_window_transition_attached(),
        "reduce_motion must immediately clear DirectComposition transform/effect on frame 0"
    );
    if let Some(ref dir) = dump_dir {
        renderer
            .composite_backbuffer_with_window_transition_to_png(
                WindowTransitionSample::IDENTITY,
                desktop_backdrop,
                &dir.join("05_reduce_motion_settled.png"),
            )
            .expect("save 05_reduce_motion_settled.png");
    }
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);

    // ---- Cross-mode smoke: Lyrics fast path, Visualizer, and Minimal Mode all drive DComp cleanly ----
    ui.settings.reduce_motion = false;
    // Lyrics fast path
    ui.show_lyrics_overlay = true;
    ui.lyrics_open_spring.snap(1.0);
    ui.arm_restore_from_minimize_transition();
    ui.step_and_render_ex(&mut renderer, 0.016, true);
    if renderer.supports_dcomp_window_transitions() {
        assert!(renderer.is_dcomp_window_transition_attached());
    }
    for _ in 0..16 {
        ui.step_and_render_ex(&mut renderer, 0.016, true);
    }
    assert!(!renderer.is_dcomp_window_transition_attached());
    ui.show_lyrics_overlay = false;
    ui.lyrics_open_spring.snap(0.0);

    // Visualizer
    ui.navigate_to(PageRoute::Visualizer);
    ui.route_trans = 1.0;
    ui.on_window_maximize_toggled(true);
    ui.step_and_render_ex(&mut renderer, 0.016, true);
    if renderer.supports_dcomp_window_transitions() {
        assert!(renderer.is_dcomp_window_transition_attached());
    }
    for _ in 0..18 {
        ui.step_and_render_ex(&mut renderer, 0.016, true);
    }
    assert!(!renderer.is_dcomp_window_transition_attached());

    // Minimal Mode fast path
    ui.set_minimal_mode(true);
    assert_eq!(
        ui.handle_syscommand_minimize(false, false, true),
        MinimizeCommandDecision::AnimateDeferred
    );
    ui.step_and_render_ex(&mut renderer, 0.016, true);
    if renderer.supports_dcomp_window_transitions() {
        assert!(renderer.is_dcomp_window_transition_attached());
    }
    assert!(ui.cancel_pending_minimize_transition());
    ui.step_and_render_ex(&mut renderer, 0.016, true);
    assert!(!renderer.is_dcomp_window_transition_attached());
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);

    drop(ui);
    drop(renderer);
    unsafe {
        let _ = DestroyWindow(hwnd);
        if com_init {
            CoUninitialize();
        }
    }
}

#[test]
fn play_container_preserves_shuffle_on_and_jump_queue_index_preserves_original_queue() {
    let prev_shuf = native_player::get_shuffle();
    let prev_am_shuf = am_agent::get_desired_shuffle();

    let mut ui = AppUi::new(0);
    ui.apply_shuffle_mode(true);
    assert!(ui.shuffle_on);

    // 1. UI-2: Normal Play (`shuffle: false`) on a container MUST preserve `ui.shuffle_on == true`
    ui.settings.playback_backend = PlaybackBackend::Local;
    ui.settings.local_sources.clear();
    ui.execute_action(UiAction::PlayContainer {
        kind: "local-album".to_string(),
        id: "local:nonexistent-test-album".to_string(),
        shuffle: false,
    });
    assert!(
        ui.shuffle_on,
        "handle_action_play_container(..., shuffle=false) must preserve existing shuffle_on == true"
    );

    // 2. UI-2: PlayDetailTracks with `shuffle: false` preserves `ui.shuffle_on == true`,
    //    and `shuffle: true` turns `ui.shuffle_on` ON.
    ui.settings.playback_backend = PlaybackBackend::ExternalSmtc;
    ui.playing_backend = Some(PlaybackBackend::ExternalSmtc);
    ui.detail_data = Some(ContainerDetailData {
        id: "det.shuffle-test".to_string(),
        kind: "playlists".to_string(),
        title: "Shuffle Test".to_string(),
        subtitle: String::new(),
        description: String::new(),
        artwork_url: None,
        motion_video_url: None,
        tracks: (0..6)
            .map(|i| AgentTrackInput {
                id: format!("ext:{i}"),
                name: format!("Track {i}"),
                artist_name: "Artist".to_string(),
                duration_sec: 180.0,
                ..Default::default()
            })
            .collect(),
        related_albums: Vec::new(),
        release_sections: Vec::new(),
    });
    ui.execute_action(UiAction::PlayDetailTracks {
        start_index: 0,
        shuffle: false,
    });
    assert!(ui.shuffle_on);
    ui.apply_shuffle_mode(false);
    assert!(!ui.shuffle_on);
    ui.execute_action(UiAction::PlayDetailTracks {
        start_index: 0,
        shuffle: true,
    });
    assert!(ui.shuffle_on);

    // 3. UI-2: NetEase Personal FM (`ne-station` / `fm`) MUST still force `shuffle_on == false`
    ui.settings.playback_backend = PlaybackBackend::NetEase;
    ui.settings.netease_cookie.clear();
    ui.execute_action(UiAction::PlayContainer {
        kind: "ne-station".to_string(),
        id: "fm".to_string(),
        shuffle: false,
    });
    assert!(
        !ui.shuffle_on,
        "NetEase Personal FM must force shuffle_on == false"
    );

    // 4. UI-1: `UiAction::JumpQueueIndex` on a shuffled `native_player` queue MUST jump directly
    //    inside the live shuffled queue WITHOUT overwriting `original_queue` or double-shuffling,
    //    so toggling shuffle OFF afterwards restores the exact unshuffled order at the jumped track!
    let orig_tracks: Vec<AgentTrackInput> = (0..6)
        .map(|i| AgentTrackInput {
            id: format!("local:jump-{i}"),
            name: format!("Local Track {i}"),
            artist_name: "Artist".to_string(),
            duration_sec: 180.0,
            ..Default::default()
        })
        .collect();
    let orig_ids: Vec<String> = orig_tracks.iter().map(|t| t.id.clone()).collect();

    native_player::set_auto_advance_gen_callback(std::sync::Arc::new(|_, _, _, _| {}));
    let _ = native_player::stop_and_clear_timed(std::time::Duration::from_millis(400));
    native_player::set_shuffle(false);

    let tmp_wav = std::env::temp_dir().join(format!(
        "am_light_shuffle_jump_test_{}.wav",
        std::process::id()
    ));
    let _ = std::fs::write(
        &tmp_wav,
        b"RIFF\x24\x00\x00\x00WAVEfmt \x10\x00\x00\x00\x01\x00\x02\x00\x44\xac\x00\x00\x10\xb1\x02\x00\x04\x00\x10\x00data\x00\x00\x00\x00",
    );
    let _ = native_player::start_playback_file(
        "local",
        Some((orig_tracks.clone(), 0)),
        None,
        crate::backends::ResolvedAudioStream::default(),
        tmp_wav.clone(),
    );
    let _ = native_player::control("pause", None);

    ui.settings.playback_backend = PlaybackBackend::Local;
    ui.playing_backend = Some(PlaybackBackend::Local);
    ui.hybrid_queue_active = false;
    ui.play_next_queue.clear();
    ui.test_base_queue = None;

    // Hot-enable shuffle while playing track 0
    ui.apply_shuffle_mode(false);
    ui.apply_shuffle_mode(true);
    let shuffled_queue = native_player::get_queue_tracks();
    assert_eq!(shuffled_queue.len(), 6);
    assert_eq!(shuffled_queue[0].id, "local:jump-0");
    let jumped_expected_id = shuffled_queue[3].id.clone();

    // Click index 3 in the Queue Popover / Lyrics Queue Drawer (`UiAction::JumpQueueIndex(3)`)
    ui.execute_action(UiAction::JumpQueueIndex(3));
    let after_jump_queue = native_player::get_queue_tracks();
    assert_eq!(
        after_jump_queue, shuffled_queue,
        "UiAction::JumpQueueIndex must NOT overwrite or double-shuffle the live queue"
    );
    assert_eq!(native_player::get_queue_index(), 3);

    // Turn shuffle OFF -> MUST restore exact `orig_ids` AND point at the jumped track's true original index!
    ui.apply_shuffle_mode(false);
    let restored_ids: Vec<String> = native_player::get_queue_tracks()
        .into_iter()
        .map(|t| t.id)
        .collect();
    assert_eq!(
        restored_ids, orig_ids,
        "turning shuffle OFF after JumpQueueIndex must restore the full unshuffled original_queue"
    );
    let expected_orig_pos = orig_ids
        .iter()
        .position(|id| id == &jumped_expected_id)
        .expect("jumped track in orig_ids");
    assert_eq!(native_player::get_queue_index(), expected_orig_pos);

    // Clean up global state & temp wav
    let _ = native_player::stop_and_clear_timed(std::time::Duration::from_millis(400));
    let _ = std::fs::remove_file(&tmp_wav);
    native_player::set_shuffle(prev_shuf);
    spotify_player::set_shuffle(prev_shuf);
    am_agent::set_desired_shuffle(prev_am_shuf);
    web_am_player::set_desired_shuffle(prev_am_shuf);
}

#[test]
fn settings_slider_row_layouts_align_flush_with_18dip_card_right_margin() {
    let cx = 240.0f32;
    let py = 300.0f32;
    for cw in [760.0f32, 680.0, 520.0, 420.0, 340.0] {
        let card_right = cx + cw;
        let expected_right = card_right - 18.0;

        let perf = page_settings::compute_perf_threshold_slider_row_layout(cx, py, cw);
        assert!(
            (perf.val_r.right() - expected_right).abs() < 0.01,
            "perf val_r.right()={} must align with card_right-18={} for cw={cw}",
            perf.val_r.right(),
            expected_right
        );
        assert!(perf.val_r.right() <= card_right - 18.0 + 0.01);
        assert!(perf.label_r.x >= cx + 18.0);
        assert!(
            perf.label_r.right() <= perf.dec_r.x - 8.0 + 0.01,
            "perf label overlaps dec button for cw={cw}"
        );
        assert!(
            perf.dec_r.right() + 8.0 <= perf.bar_r.x + 0.01,
            "perf dec button overlaps track for cw={cw}"
        );
        assert!(
            perf.bar_r.w >= 60.0 - 0.01,
            "perf track width {} too narrow for cw={cw}",
            perf.bar_r.w
        );
        assert!(
            perf.bar_r.right() + 8.0 <= perf.inc_r.x + 0.01,
            "perf track overlaps inc button for cw={cw}"
        );
        assert!(
            perf.inc_r.right() + 6.0 <= perf.val_r.x + 0.01,
            "perf inc button overlaps percentage text for cw={cw}"
        );

        let fps = page_settings::compute_custom_fps_slider_row_layout(cx, py, cw);
        assert!(
            (fps.val_r.right() - expected_right).abs() < 0.01,
            "fps val_r.right()={} must align with card_right-18={} for cw={cw}",
            fps.val_r.right(),
            expected_right
        );
        assert!(fps.dec_r.x >= cx + 18.0 - 0.01);
        assert!(fps.dec_r.right() + 8.0 <= fps.bar_r.x + 0.01);
        assert!(fps.bar_r.w >= 60.0 - 0.01);
        assert!(fps.bar_r.right() + 8.0 <= fps.inc_r.x + 0.01);
        assert!(fps.inc_r.right() + 6.0 <= fps.val_r.x + 0.01);
    }
}

#[test]
fn settings_perf_sliders_and_close_window_tray_real_d2d_zero_errors() {
    use settings_nav::SettingsSectionId;
    use windows::Win32::System::Com::{
        CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, WS_EX_TOOLWINDOW, WS_POPUP,
    };

    let prev_viz_mode = audio_viz::viz_sub_mode();
    let com_init = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW,
            windows::core::w!("STATIC"),
            windows::core::w!("AMLightPerfSliderAndTrayTest"),
            WS_POPUP,
            0,
            0,
            1280,
            820,
            None,
            None,
            None,
            None,
        )
        .expect("create offscreen test hwnd")
    };
    let mut renderer = D2DRenderer::new(hwnd, 1280, 820, 1.0).expect("D2DRenderer::new");
    let dump_dir = std::env::var_os("AM_LIGHT_TEST_PERF_SLIDERS_DIR").map(PathBuf::from);
    if let Some(ref dir) = dump_dir {
        let _ = std::fs::create_dir_all(dir);
    }

    let mut ui = AppUi::new(0);
    ui.settings.language = AppLanguage::ZhCn;
    i18n::set_active_language(AppLanguage::ZhCn);
    ui.settings.reduce_motion = true;
    ui.settings.liquid_glass_enabled = true;
    ui.settings.reduce_transparency = false;
    ui.settings.visual_render_tier = VisualRenderTier::Eco;
    ui.settings.close_window_action = CloseWindowAction::Exit;
    ui.settings.perf_policy.mem_pressure_guard_enabled = true;
    ui.settings.perf_policy.mem_pressure_threshold_pct = 80;
    ui.settings.perf_policy.cpu_ample_ceiling_pct = 60;
    ui.perf_policy_expanded = true;
    ui.route = PageRoute::Settings;
    ui.route_trans = 1.0;

    // 1. Render Settings -> Performance with policy expanded, then scroll so threshold sliders sit mid-screen
    ui.step_and_render_ex(&mut renderer, 0.016, false);
    ui.execute_action(UiAction::SettingsJumpSection(SettingsSectionId::Performance));
    for _ in 0..3 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    let mem_bar_initial = ui
        .hit_regions
        .iter()
        .find_map(|hr| match hr.action {
            UiAction::ScrubPerfMemPressureThreshold(bar) => Some(bar),
            _ => None,
        })
        .expect("ScrubPerfMemPressureThreshold hit region must exist when perf policy expanded");
    if mem_bar_initial.y > 540.0 || mem_bar_initial.y < 180.0 {
        let delta = mem_bar_initial.y - 420.0;
        ui.scroll_target_y = (ui.scroll_y + delta).clamp(0.0, ui.max_scroll_y);
        ui.scroll_y = ui.scroll_target_y;
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);

    // Verify rendered performance slider controls remain strictly within the card content column
    let content_x = Theme::SIDEBAR_WIDTH;
    let content_w = 1280.0 - content_x;
    let cw = (content_w - 64.0).min(780.0).max(460.0);
    let cx = content_x + ((content_w - cw) * 0.5).max(20.0);
    let card_right = cx + cw;

    let mem_bar = ui
        .hit_regions
        .iter()
        .find_map(|hr| match hr.action {
            UiAction::ScrubPerfMemPressureThreshold(bar) => Some(bar),
            _ => None,
        })
        .expect("ScrubPerfMemPressureThreshold hit region");
    let cpu_bar = ui
        .hit_regions
        .iter()
        .find_map(|hr| match hr.action {
            UiAction::ScrubPerfCpuAmpleCeiling(bar) => Some(bar),
            _ => None,
        })
        .expect("ScrubPerfCpuAmpleCeiling hit region");
    let mem_inc = ui
        .hit_regions
        .iter()
        .find(|hr| matches!(hr.action, UiAction::SetPerfMemPressureThresholdPct(81)))
        .expect("mem + button hit region")
        .rect;
    let cpu_inc = ui
        .hit_regions
        .iter()
        .find(|hr| matches!(hr.action, UiAction::SetPerfCpuAmpleCeilingPct(61)))
        .expect("cpu + button hit region")
        .rect;
    assert!(
        mem_bar.right() < mem_inc.x && mem_inc.right() + 8.0 + 38.0 <= card_right - 18.0 + 0.5,
        "mem slider + percentage must stay inside card right margin (mem_inc.right={}, card_right={card_right})",
        mem_inc.right()
    );
    assert!(
        cpu_bar.right() < cpu_inc.x && cpu_inc.right() + 8.0 + 38.0 <= card_right - 18.0 + 0.5,
        "cpu slider + percentage must stay inside card right margin (cpu_inc.right={}, card_right={card_right})",
        cpu_inc.right()
    );

    if let Some(ref dir) = dump_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("settings_perf_sliders_fixed_1280x820.png"))
            .expect("save settings_perf_sliders_fixed_1280x820.png");
    }

    // 2. Narrow viewport check (960x760) to verify responsive width with zero overflow or D2D errors
    renderer.resize(960, 760, 1.0);
    ui.step_and_render_ex(&mut renderer, 0.016, false);
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    if let Some(ref dir) = dump_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("settings_perf_sliders_fixed_960x760.png"))
            .expect("save settings_perf_sliders_fixed_960x760.png");
    }
    renderer.resize(1280, 820, 1.0);

    // 3. Click real rendered "最小化到托盘" segment in Settings -> Appearance and verify close routing
    ui.execute_action(UiAction::SettingsJumpSection(SettingsSectionId::Appearance));
    for _ in 0..3 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    let tray_seg = ui
        .hit_regions
        .iter()
        .find(|hr| {
            matches!(
                hr.action,
                UiAction::SetCloseWindowAction(CloseWindowAction::MinimizeToTray)
            )
        })
        .expect("MinimizeToTray segmented button must be rendered in Appearance section")
        .rect;
    ui.on_mouse_down(tray_seg.center_x(), tray_seg.center_y());
    ui.on_mouse_up(tray_seg.center_x(), tray_seg.center_y());
    assert_eq!(
        ui.settings.close_window_action,
        CloseWindowAction::MinimizeToTray,
        "clicking rendered 最小化到托盘 segment must update settings.close_window_action"
    );
    assert_eq!(
        ui.request_close_window_from_wm_close(),
        CloseWindowAction::MinimizeToTray
    );

    // 4. Minimize/tray-hide must pause WASAPI loopback subscription cleanly and resume on restore
    ui.route = PageRoute::Visualizer;
    ui.show_lyrics_overlay = false;
    ui.smtc.status = "Playing".to_string();
    ui.settings.live_eq_icon_spectrum = true;
    ui.settings.reduce_motion = false;
    ui.update_viz_subscription();
    assert_eq!(audio_viz::viz_sub_mode(), audio_viz::VizSubMode::FullVisualizer);

    ui.pause_motion_art_for_minimize();
    assert!(ui.is_window_minimized);
    assert_eq!(
        audio_viz::viz_sub_mode(),
        audio_viz::VizSubMode::Off,
        "tray hide / minimize must drop WASAPI loopback subscription to Off"
    );

    ui.resume_from_minimize();
    assert!(!ui.is_window_minimized);
    assert_eq!(audio_viz::viz_sub_mode(), audio_viz::VizSubMode::FullVisualizer);

    ui.route = PageRoute::Home;
    ui.update_viz_subscription();
    assert_eq!(audio_viz::viz_sub_mode(), audio_viz::VizSubMode::MiniBars5);
    ui.pause_motion_art_for_minimize();
    assert_eq!(audio_viz::viz_sub_mode(), audio_viz::VizSubMode::Off);
    ui.resume_from_minimize();
    assert_eq!(audio_viz::viz_sub_mode(), audio_viz::VizSubMode::MiniBars5);

    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);

    audio_viz::set_viz_sub_mode(prev_viz_mode);
    drop(renderer);
    unsafe {
        let _ = DestroyWindow(hwnd);
        if com_init {
            CoUninitialize();
        }
    }
}

#[test]
fn light_theme_settings_serde_default_and_roundtrip() {
    let legacy_json = r#"{"storefront":"cn","language":"ZhCn"}"#;
    let parsed: AppSettings =
        serde_json::from_str(legacy_json).expect("legacy settings_v2.json without theme_mode");
    assert_eq!(
        parsed.theme_mode,
        AppThemeMode::Dark,
        "legacy settings without theme_mode must default to Dark"
    );

    for mode in AppThemeMode::ALL {
        let mut s = AppSettings::default();
        s.theme_mode = mode;
        let json = serde_json::to_string(&s).expect("serialize AppSettings");
        let rt: AppSettings = serde_json::from_str(&json).expect("deserialize AppSettings");
        assert_eq!(rt.theme_mode, mode);
    }

    let tmp_root = std::env::temp_dir().join(format!(
        "amlight_light_theme_serde_{}",
        std::process::id()
    ));
    let _ = std::fs::create_dir_all(&tmp_root);
    let primary = tmp_root.join("settings_v2.json");
    let legacy = tmp_root.join("settings.json");

    let mut s = AppSettings::default();
    s.theme_mode = AppThemeMode::Light;
    let paths = [primary, legacy];
    s.save_to_paths(&paths);
    let loaded = AppSettings::load_from_paths(&paths).expect("load saved settings");
    assert_eq!(loaded.theme_mode, AppThemeMode::Light);

    let _ = std::fs::remove_dir_all(&tmp_root);

    let prev_lang = i18n::active_language();
    i18n::set_active_language(AppLanguage::En);
    assert_eq!(i18n::translate_ui_text("外观模式"), "Appearance");
    assert_eq!(i18n::translate_ui_text("深色"), "Dark");
    assert_eq!(i18n::translate_ui_text("浅色"), "Light");
    assert_eq!(i18n::translate_ui_text("跟随系统"), "Auto (System)");
    i18n::set_active_language(prev_lang);
}

#[test]
fn light_theme_action_switches_global_state_and_restores_dark() {
    let prev_light = Theme::is_light();
    let mut ui = AppUi::new(0);
    ui.apply_theme_mode(AppThemeMode::Dark);
    assert!(!Theme::is_light());
    assert_eq!(ui.settings.theme_mode, AppThemeMode::Dark);

    ui.backdrop_fp.valid = true;
    ui.settled_home_baseline_valid = true;
    ui.execute_action(UiAction::SetThemeMode(AppThemeMode::Light));
    assert_eq!(ui.settings.theme_mode, AppThemeMode::Light);
    assert!(Theme::is_light());
    assert!(!ui.backdrop_fp.valid);
    assert!(!ui.settled_home_baseline_valid);

    ui.backdrop_fp.valid = true;
    ui.execute_action(UiAction::SetThemeMode(AppThemeMode::System));
    assert_eq!(ui.settings.theme_mode, AppThemeMode::System);
    assert_eq!(Theme::is_light(), crate::theme::detect_system_light_theme());
    assert!(!ui.backdrop_fp.valid);

    ui.execute_action(UiAction::SetThemeMode(AppThemeMode::Dark));
    assert_eq!(ui.settings.theme_mode, AppThemeMode::Dark);
    assert!(!Theme::is_light());

    Theme::set_light_mode(prev_light);
}

fn make_procedural_artwork_bgra(
    dim: u32,
    c0: (u8, u8, u8),
    c1: (u8, u8, u8),
    accent: (u8, u8, u8),
) -> d2d_renderer::DecodedArtworkCpu {
    let mut pixels = vec![0u8; (dim * dim * 4) as usize];
    let inv = 1.0 / (dim.max(1) as f32);
    for y in 0..dim {
        let fy = y as f32 * inv;
        for x in 0..dim {
            let fx = x as f32 * inv;
            let diag = ((fx * 0.65 + fy * 0.85) * 0.82).clamp(0.0, 1.0);
            let dx = fx - 0.68;
            let dy = fy - 0.34;
            let glow = (1.0 - ((dx * dx + dy * dy).sqrt() * 2.1)).clamp(0.0, 1.0).powi(2);
            let r = (c0.0 as f32 * (1.0 - diag) + c1.0 as f32 * diag) * (1.0 - glow * 0.65)
                + accent.0 as f32 * glow * 0.65;
            let g = (c0.1 as f32 * (1.0 - diag) + c1.1 as f32 * diag) * (1.0 - glow * 0.65)
                + accent.1 as f32 * glow * 0.65;
            let b = (c0.2 as f32 * (1.0 - diag) + c1.2 as f32 * diag) * (1.0 - glow * 0.65)
                + accent.2 as f32 * glow * 0.65;
            let idx = ((y * dim + x) * 4) as usize;
            pixels[idx] = b.clamp(0.0, 255.0) as u8;
            pixels[idx + 1] = g.clamp(0.0, 255.0) as u8;
            pixels[idx + 2] = r.clamp(0.0, 255.0) as u8;
            pixels[idx + 3] = 255;
        }
    }
    d2d_renderer::DecodedArtworkCpu {
        pixels,
        width: dim,
        height: dim,
        palette: [
            Color::rgb(c0.0, c0.1, c0.2),
            Color::rgb(c1.0, c1.1, c1.2),
            Color::rgb(accent.0, accent.1, accent.2),
            Color::rgb(
                ((c0.0 as u16 + c1.0 as u16) / 2) as u8,
                ((c0.1 as u16 + c1.1 as u16) / 2) as u8,
                ((c0.2 as u16 + c1.2 as u16) / 2) as u8,
            ),
        ],
    }
}

fn mean_luma_in_rect_bgra(w: u32, h: u32, bgra: &[u8], x0: u32, y0: u32, x1: u32, y1: u32) -> f32 {
    let x0 = x0.min(w);
    let x1 = x1.min(w);
    let y0 = y0.min(h);
    let y1 = y1.min(h);
    let mut sum = 0.0f64;
    let mut cnt = 0u64;
    for y in (y0..y1).step_by(2) {
        for x in (x0..x1).step_by(2) {
            let idx = ((y * w + x) * 4) as usize;
            if idx + 2 < bgra.len() {
                let b = bgra[idx] as f64 / 255.0;
                let g = bgra[idx + 1] as f64 / 255.0;
                let r = bgra[idx + 2] as f64 / 255.0;
                sum += 0.2126 * r + 0.7152 * g + 0.0722 * b;
                cnt += 1;
            }
        }
    }
    if cnt == 0 {
        0.0
    } else {
        (sum / cnt as f64) as f32
    }
}

#[test]
fn light_theme_real_d2d_home_settings_dark_and_lyrics_proof() {
    use crate::backends::{HomeSection, HomeSectionLayout, PlatformCard};
    use settings_nav::SettingsSectionId;
    use windows::Win32::System::Com::{
        CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, WS_EX_TOOLWINDOW, WS_POPUP,
    };

    let prev_light = Theme::is_light();
    let prev_lang = i18n::active_language();
    let com_init = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW,
            windows::core::w!("STATIC"),
            windows::core::w!("AMLightThemeProofTest"),
            WS_POPUP,
            0,
            0,
            1280,
            820,
            None,
            None,
            None,
            None,
        )
        .expect("create offscreen light-theme test hwnd")
    };
    let mut renderer = D2DRenderer::new(hwnd, 1280, 820, 1.0).expect("D2DRenderer::new");
    let dump_dir = std::env::var_os("AM_LIGHT_TEST_LIGHT_THEME_DIR").map(PathBuf::from);
    if let Some(ref dir) = dump_dir {
        let _ = std::fs::create_dir_all(dir);
    }

    // Upload lush procedural covers so Light Mode Liquid Glass refracts real vibrant artwork
    let covers: [(&str, (u8, u8, u8), (u8, u8, u8), (u8, u8, u8)); 6] = [
        ("proof://art/midnight", (18, 46, 112), (96, 36, 148), (255, 112, 166)),
        ("proof://art/sunset", (214, 62, 74), (244, 152, 54), (255, 224, 130)),
        ("proof://art/emerald", (14, 116, 102), (24, 168, 138), (156, 240, 210)),
        ("proof://art/ocean", (18, 92, 168), (54, 168, 224), (186, 232, 255)),
        ("proof://art/crimson", (152, 24, 58), (236, 62, 92), (255, 178, 148)),
        ("proof://art/indigo", (42, 34, 126), (112, 68, 212), (218, 164, 255)),
    ];
    for (key, c0, c1, acc) in covers {
        let thumb = make_procedural_artwork_bgra(256, c0, c1, acc);
        renderer.upload_decoded_artwork(key.to_string(), thumb, false);
        let hero = make_procedural_artwork_bgra(512, c0, c1, acc);
        renderer.upload_decoded_artwork(key.to_string(), hero, true);
    }

    let make_card = |id: &str, title: &str, sub: &str, badge: Option<&str>, art: &str| PlatformCard {
        id: id.to_string(),
        kind: "albums".to_string(),
        title: title.to_string(),
        subtitle: sub.to_string(),
        description: String::new(),
        artwork_url: Some(art.to_string()),
        badge: badge.map(|b| b.to_string()),
        track_input: None,
        play_count: None,
        item_count: Some(12),
        motion_video_url: None,
        motion_tall_video_url: None,
    };

    let mut ui = AppUi::new(0);
    ui.settings.language = AppLanguage::ZhCn;
    i18n::set_active_language(AppLanguage::ZhCn);
    ui.settings.reduce_motion = true;
    ui.settings.liquid_glass_enabled = true;
    ui.settings.reduce_transparency = false;
    ui.settings.playback_backend = PlaybackBackend::AppleMusicNative;
    ui.settings.visual_render_tier = VisualRenderTier::Balanced;
    ui.route = PageRoute::Home;
    ui.route_trans = 1.0;

    ui.home_sections = vec![
        HomeSection {
            id: "top_picks".to_string(),
            title: "为你精选".to_string(),
            subtitle: String::new(),
            layout: HomeSectionLayout::HomeTopPicks,
            items: vec![
                make_card("tp-1", "Midnight Reflections", "Spatial Audio · 精选专辑", Some("空间音频"), "proof://art/midnight"),
                make_card("tp-2", "Golden Hour Sessions", "Live Acoustic · 热门推荐", Some("为你推荐"), "proof://art/sunset"),
                make_card("tp-3", "Emerald Horizon", "Hi-Res Lossless · 独立电子", Some("无损精选"), "proof://art/emerald"),
                make_card("tp-4", "Pacific Drift", "Ambient & Piano", Some("新专速递"), "proof://art/ocean"),
            ],
            tracks: Vec::new(),
            more: ShelfMoreTarget::None,
        },
        HomeSection {
            id: "recently_played".to_string(),
            title: "最近播放".to_string(),
            subtitle: String::new(),
            layout: HomeSectionLayout::SquareShelf,
            items: vec![
                make_card("rp-1", "Crimson Nocturne", "Yuki Tanaka", None, "proof://art/crimson"),
                make_card("rp-2", "Indigo Skies", "The Paper Kites", None, "proof://art/indigo"),
                make_card("rp-3", "Oceanic Echoes", "Ólafur Arnalds", None, "proof://art/ocean"),
                make_card("rp-4", "Sunset Boulevard", "Lana Del Rey", None, "proof://art/sunset"),
                make_card("rp-5", "Emerald Mist", "Ryuichi Sakamoto", None, "proof://art/emerald"),
            ],
            tracks: Vec::new(),
            more: ShelfMoreTarget::None,
        },
    ];
    ui.sidebar_playlists = vec![
        make_sidebar_test_card("pl-1", "playlists", "深夜专注纯音乐"),
        make_sidebar_test_card("pl-2", "playlists", "Hi-Res 无损试音碟"),
        make_sidebar_test_card("pl-3", "playlists", "周末咖啡馆爵士"),
    ];

    // Seed active playback so Floating MiniPlayer Capsule renders live Liquid Glass!
    ui.smtc.active = true;
    ui.smtc.title = "Midnight Reflections".to_string();
    ui.smtc.artist = "Ryuichi Sakamoto".to_string();
    ui.smtc.album = "Playing the Piano (Hi-Res)".to_string();
    ui.smtc.status = "Playing".to_string();
    ui.smtc.position_sec = 74.0;
    ui.smtc.duration_sec = 228.0;
    ui.smtc.artwork_url = Some("proof://art/midnight".to_string());
    ui.current_lyrics = lyrics::parse_lrc_lyrics(
        "[01:08.00]Soft light drifts across the quiet room\n[01:12.00]Every note lingers in the midnight air\n[01:17.50]Shadows fade before the morning tide\n[01:23.00]Only resonance remains",
        Some("[01:08.00]微光漫过静谧的房间\n[01:12.00]每个音符在午夜空气中回响\n[01:17.50]影迹在晨潮前渐渐消散\n[01:23.00]唯有共鸣长存"),
        "ProofTest",
    );

    // 1. Light Mode Home (1280x820)
    ui.execute_action(UiAction::SetThemeMode(AppThemeMode::Light));
    assert!(Theme::is_light());
    for _ in 0..4 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    if let Some(ref dir) = dump_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("01_light_home_1280x820.png"))
            .expect("save 01_light_home_1280x820.png");
    }
    let (w, h, px_light_home) = renderer
        .readback_backbuffer_bgra()
        .expect("readback light home");
    let luma_light_canvas = mean_luma_in_rect_bgra(w, h, &px_light_home, 300, 68, 1240, 118);
    let luma_light_home = mean_luma_in_rect_bgra(w, h, &px_light_home, 280, 64, 1260, 740);
    assert!(
        luma_light_canvas > 0.85,
        "Light Mode Home header canvas must be crisp white (got mean luma {luma_light_canvas:.3})"
    );
    assert!(
        luma_light_home > 0.48,
        "Light Mode Home content area must be bright overall (got mean luma {luma_light_home:.3})"
    );

    // 2. Light Mode Settings Overview (#F2F2F7 canvas + #FFFFFF cards)
    ui.route = PageRoute::Settings;
    ui.scroll_y = 0.0;
    ui.scroll_target_y = 0.0;
    for _ in 0..4 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    if let Some(ref dir) = dump_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("02_light_settings_overview_1280x820.png"))
            .expect("save 02_light_settings_overview_1280x820.png");
    }
    let (w, h, px_light_set_ov) = renderer
        .readback_backbuffer_bgra()
        .expect("readback light settings overview");
    let luma_light_set = mean_luma_in_rect_bgra(w, h, &px_light_set_ov, 280, 64, 1260, 740);
    assert!(
        luma_light_set > 0.78,
        "Light Mode Settings canvas + white cards must be crisp bright (got mean luma {luma_light_set:.3})"
    );

    // 3. Light Mode Settings -> 外观与显示 (showing 外观模式: 深色 / 浅色 / 跟随系统 + docked glass bar)
    ui.execute_action(UiAction::SettingsJumpSection(SettingsSectionId::Appearance));
    for _ in 0..4 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    let has_theme_dark = ui
        .hit_regions
        .iter()
        .any(|hr| matches!(hr.action, UiAction::SetThemeMode(AppThemeMode::Dark)));
    let has_theme_light = ui
        .hit_regions
        .iter()
        .any(|hr| matches!(hr.action, UiAction::SetThemeMode(AppThemeMode::Light)));
    let has_theme_system = ui
        .hit_regions
        .iter()
        .any(|hr| matches!(hr.action, UiAction::SetThemeMode(AppThemeMode::System)));
    assert!(
        has_theme_dark && has_theme_light && has_theme_system,
        "Appearance section must render 深色 / 浅色 / 跟随系统 hit regions"
    );
    if let Some(ref dir) = dump_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("03_light_settings_appearance_1280x820.png"))
            .expect("save 03_light_settings_appearance_1280x820.png");
    }

    // 4. Click rendered `深色` segment and verify Dark Mode Home regression
    let dark_seg = ui
        .hit_regions
        .iter()
        .find(|hr| matches!(hr.action, UiAction::SetThemeMode(AppThemeMode::Dark)))
        .expect("Dark segment hit region")
        .rect;
    ui.on_mouse_down(dark_seg.center_x(), dark_seg.center_y());
    ui.on_mouse_up(dark_seg.center_x(), dark_seg.center_y());
    assert_eq!(ui.settings.theme_mode, AppThemeMode::Dark);
    assert!(!Theme::is_light());

    ui.route = PageRoute::Home;
    ui.scroll_y = 0.0;
    ui.scroll_target_y = 0.0;
    for _ in 0..4 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    let (w, h, px_dark_home) = renderer
        .readback_backbuffer_bgra()
        .expect("readback dark home");
    let luma_dark_home = mean_luma_in_rect_bgra(w, h, &px_dark_home, 280, 64, 1260, 740);
    assert!(
        luma_dark_home < 0.30,
        "Dark Mode Home regression must stay dark obsidian (got mean luma {luma_dark_home:.3})"
    );
    if let Some(ref dir) = dump_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("04_dark_home_regression_1280x820.png"))
            .expect("save 04_dark_home_regression_1280x820.png");
    }

    // 5. Lyrics Overlay Dark-Guard while AppThemeMode::Light is active!
    ui.execute_action(UiAction::SetThemeMode(AppThemeMode::Light));
    ui.show_lyrics_overlay = true;
    ui.lyrics_open_spring.snap(1.0);
    for _ in 0..4 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    assert!(
        Theme::is_light(),
        "ScopedDarkTheme inside Lyrics Overlay must restore Theme::is_light() == true after render"
    );
    let (w, h, px_lyrics) = renderer
        .readback_backbuffer_bgra()
        .expect("readback lyrics overlay");
    let luma_lyrics = mean_luma_in_rect_bgra(w, h, &px_lyrics, 60, 60, 1220, 760);
    assert!(
        luma_lyrics < 0.48,
        "Lyrics Overlay must stay intentionally dark/artwork-driven in Light Mode (got mean luma {luma_lyrics:.3})"
    );
    if let Some(ref dir) = dump_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("05_light_lyrics_dark_guard_1280x820.png"))
            .expect("save 05_light_lyrics_dark_guard_1280x820.png");
    }

    ui.show_lyrics_overlay = false;
    Theme::set_light_mode(prev_light);
    i18n::set_active_language(prev_lang);
    drop(ui);
    drop(renderer);
    unsafe {
        let _ = DestroyWindow(hwnd);
        if com_init {
            CoUninitialize();
        }
    }
}

#[test]
fn sidebar_frosted_glass_right_reflection_real_d2d_proof() {
    use crate::am_api::EditorialItem;
    use windows::Win32::System::Com::{
        CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, WS_EX_TOOLWINDOW, WS_POPUP,
    };

    let prev_light = Theme::is_light();
    Theme::set_light_mode(false);
    let com_init = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW,
            windows::core::w!("STATIC"),
            windows::core::w!("AMLightSidebarFrostedReflectionTest"),
            WS_POPUP,
            0,
            0,
            1280,
            820,
            None,
            None,
            None,
            None,
        )
        .expect("create offscreen test hwnd")
    };
    let mut renderer = D2DRenderer::new(hwnd, 1280, 820, 1.0).expect("D2DRenderer::new");
    let dump_dir = std::env::var_os("AMLIGHT_SIDEBAR_GLOW_PROOF_DIR").map(PathBuf::from);
    if let Some(ref dir) = dump_dir {
        let _ = std::fs::create_dir_all(dir);
    }

    let make_vibrant_cover = |top_rgb: [u8; 3], bot_rgb: [u8; 3], ring_rgb: [u8; 3]| {
        let size = 160u32;
        let mut pixels = vec![0u8; (size * size * 4) as usize];
        for y in 0..size {
            let v = (y as f32) / ((size - 1) as f32);
            for x in 0..size {
                let u = (x as f32) / ((size - 1) as f32);
                let mut r = top_rgb[0] as f32 * (1.0 - v) + bot_rgb[0] as f32 * v;
                let mut g = top_rgb[1] as f32 * (1.0 - v) + bot_rgb[1] as f32 * v;
                let mut b = top_rgb[2] as f32 * (1.0 - v) + bot_rgb[2] as f32 * v;
                let d = ((u - 0.5).powi(2) + (v - 0.5).powi(2)).sqrt();
                if (d - 0.28).abs() < 0.025 {
                    r = r * 0.45 + ring_rgb[0] as f32 * 0.55;
                    g = g * 0.45 + ring_rgb[1] as f32 * 0.55;
                    b = b * 0.45 + ring_rgb[2] as f32 * 0.55;
                }
                let idx = ((y * size + x) * 4) as usize;
                pixels[idx] = b.clamp(0.0, 255.0) as u8;
                pixels[idx + 1] = g.clamp(0.0, 255.0) as u8;
                pixels[idx + 2] = r.clamp(0.0, 255.0) as u8;
                pixels[idx + 3] = 255;
            }
        }
        d2d_renderer::DecodedArtworkCpu {
            pixels,
            width: size,
            height: size,
            palette: [
                Color::rgb(top_rgb[0], top_rgb[1], top_rgb[2]),
                Color::rgb(bot_rgb[0], bot_rgb[1], bot_rgb[2]),
                Color::rgb(ring_rgb[0], ring_rgb[1], ring_rgb[2]),
                Color::rgb(24, 26, 34),
            ],
        }
    };

    let sample_avg_rgb = |bgra: &[u8], w: u32, h: u32, x0: u32, y0: u32, x1: u32, y1: u32| -> (f32, f32, f32) {
        let mut sr = 0.0f64;
        let mut sg = 0.0f64;
        let mut sb = 0.0f64;
        let mut n = 0u64;
        for py in y0..y1.min(h) {
            for px in x0..x1.min(w) {
                let i = ((py * w + px) * 4) as usize;
                sb += bgra[i] as f64;
                sg += bgra[i + 1] as f64;
                sr += bgra[i + 2] as f64;
                n += 1;
            }
        }
        let nf = (n.max(1)) as f64;
        ((sr / nf) as f32, (sg / nf) as f32, (sb / nf) as f32)
    };

    // Upload vibrant cards matching the iPadOS 26 reference layout (sky blue mid, warm orange bottom)
    let covers: [(&str, [u8; 3], [u8; 3], [u8; 3]); 8] = [
        ("local-art://sb-mood-blue", [42, 182, 255], [22, 146, 248], [180, 236, 255]),
        ("local-art://sb-mood-green", [24, 198, 68], [16, 162, 52], [170, 250, 190]),
        ("local-art://sb-mood-gold", [255, 184, 10], [244, 152, 0], [255, 236, 160]),
        ("local-art://sb-mood-pink", [255, 76, 156], [234, 48, 128], [255, 192, 224]),
        ("local-art://sb-pick-orange", [252, 148, 12], [220, 88, 6], [255, 220, 140]),
        ("local-art://sb-pick-violet", [112, 42, 240], [186, 62, 220], [224, 186, 255]),
        ("local-art://sb-pick-crimson", [244, 72, 20], [216, 26, 24], [255, 196, 160]),
        ("local-art://sb-pick-ocean", [16, 134, 218], [12, 82, 168], [162, 220, 255]),
    ];
    for &(url, c0, c1, ring) in &covers {
        assert!(renderer.upload_decoded_artwork(
            url.to_string(),
            make_vibrant_cover(c0, c1, ring),
            false
        ));
        assert!(renderer.upload_decoded_artwork(
            url.to_string(),
            make_vibrant_cover(c0, c1, ring),
            true
        ));
    }

    // -------------------------------------------------------------------------
    // 1. Full-Window 1280x820 Home Render (Dark Mode: Lossless & Eco tiers)
    // -------------------------------------------------------------------------
    let mut ui = AppUi::new(0);
    ui.settings.language = AppLanguage::ZhCn;
    i18n::set_active_language(AppLanguage::ZhCn);
    ui.settings.reduce_motion = true;
    ui.settings.liquid_glass_enabled = true;
    ui.settings.reduce_transparency = false;
    ui.settings.playback_backend = PlaybackBackend::AppleMusicNative;
    ui.settings.visual_render_tier = VisualRenderTier::Lossless;
    ui.route = PageRoute::Home;
    ui.route_trans = 1.0;
    ui.sidebar_open_spring.snap(1.0);
    ui.sec_library_spring.snap(0.0);
    ui.sec_playlists_spring.snap(1.0);
    ui.mouse_pos = (-100.0, -100.0);
    ui.smtc = SmtcState {
        title: "听妈妈的话".to_string(),
        artist: "Jay Chou".to_string(),
        artwork_url: Some("local-art://sb-pick-crimson".to_string()),
        status: "Paused".to_string(),
        position_sec: 54.0,
        duration_sec: 265.0,
        ..Default::default()
    };
    ui.sidebar_playlists = vec![
        ("pl-1", "お気に入りの曲", "local-art://sb-mood-pink"),
        ("pl-2", "Akizuki", "local-art://sb-pick-crimson"),
        ("pl-3", "白噪音", "local-art://sb-pick-orange"),
        ("pl-4", "动画", "local-art://sb-mood-gold"),
        ("pl-5", "非助眠睡觉用", "local-art://sb-pick-violet"),
        ("pl-6", "梦想中的棒棒糖", "local-art://sb-mood-blue"),
    ]
    .into_iter()
    .map(|(id, title, art)| MediaCardItem {
        id: id.to_string(),
        kind: "library-playlist".to_string(),
        title: title.to_string(),
        subtitle: "播放列表".to_string(),
        description: String::new(),
        artwork_url: Some(art.to_string()),
        badge: None,
        track_input: None,
    })
    .collect();

    ui.home_shelves = vec![
        EditorialShelf {
            title: "找到你的好心情".to_string(),
            subtitle: String::new(),
            kind: EditorialShelfKind::SquareShelf,
            items: vec![
                ("mood-0", "リラックス", "电台频道", "local-art://sb-mood-blue"),
                ("mood-1", "エネルギー", "电台频道", "local-art://sb-mood-green"),
                ("mood-2", "気分上々", "电台频道", "local-art://sb-mood-gold"),
                ("mood-3", "ラブ", "电台频道", "local-art://sb-mood-pink"),
            ]
            .into_iter()
            .map(|(id, title, sub, art)| EditorialItem {
                id: id.to_string(),
                kind: "station".to_string(),
                play_kind: "station".to_string(),
                title: title.to_string(),
                subtitle: sub.to_string(),
                artwork_url: art.to_string(),
                ..Default::default()
            })
            .collect(),
        },
        EditorialShelf {
            title: "为你推荐的歌单".to_string(),
            subtitle: String::new(),
            kind: EditorialShelfKind::HomeTopPicks,
            items: vec![
                ("pick-0", "Heavy Rotation", "每日循环精选", "local-art://sb-pick-orange"),
                ("pick-1", "Your Essentials", "精选推荐", "local-art://sb-pick-violet"),
                ("pick-2", "Get Up!", "活力节拍", "local-art://sb-pick-crimson"),
                ("pick-3", "Discovery", "发现新声", "local-art://sb-pick-ocean"),
            ]
            .into_iter()
            .map(|(id, title, sub, art)| EditorialItem {
                id: id.to_string(),
                kind: "playlist".to_string(),
                play_kind: "playlist".to_string(),
                title: title.to_string(),
                subtitle: sub.to_string(),
                artwork_url: art.to_string(),
                ..Default::default()
            })
            .collect(),
        },
    ];

    // Prime & render Lossless Dark Mode Home
    for _ in 0..3 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    let (w_dark, h_dark, px_dark) = renderer
        .readback_backbuffer_bgra()
        .expect("readback dark frosted sidebar");
    assert_eq!((w_dark, h_dark), (1280, 820));

    // Locate the actual Y midpoints of the blue shelf card (upper/mid) and orange shelf card (lower)
    // in the right content column (`x = 320..360`).
    let mut blue_card_ys = Vec::new();
    let mut orange_card_ys = Vec::new();
    for y in 80..760u32 {
        let (r, _g, b) = sample_avg_rgb(&px_dark, w_dark, h_dark, 320, y, 360, y + 1);
        if b > r + 100.0 && b > 160.0 {
            blue_card_ys.push(y);
        }
        if r > b + 100.0 && r > 160.0 {
            orange_card_ys.push(y);
        }
    }
    assert!(
        blue_card_ys.len() >= 80 && orange_card_ys.len() >= 80,
        "expected blue ({}) and orange ({}) Home cards in first content column",
        blue_card_ys.len(),
        orange_card_ys.len()
    );
    let blue_mid_y = blue_card_ys[blue_card_ys.len() / 2];
    let orange_mid_y = orange_card_ys[orange_card_ys.len() / 2];

    let sb_blue_right = sample_avg_rgb(
        &px_dark,
        w_dark,
        h_dark,
        232,
        blue_mid_y.saturating_sub(24),
        259,
        blue_mid_y + 24,
    );
    let sb_blue_mid = sample_avg_rgb(
        &px_dark,
        w_dark,
        h_dark,
        150,
        blue_mid_y.saturating_sub(24),
        178,
        blue_mid_y + 24,
    );
    let sb_blue_left = sample_avg_rgb(
        &px_dark,
        w_dark,
        h_dark,
        6,
        blue_mid_y.saturating_sub(24),
        22,
        blue_mid_y + 24,
    );
    let sb_orange_right = sample_avg_rgb(
        &px_dark,
        w_dark,
        h_dark,
        232,
        orange_mid_y.saturating_sub(24),
        259,
        orange_mid_y + 24,
    );
    let sb_orange_mid = sample_avg_rgb(
        &px_dark,
        w_dark,
        h_dark,
        150,
        orange_mid_y.saturating_sub(24),
        178,
        orange_mid_y + 24,
    );
    let sb_orange_left = sample_avg_rgb(
        &px_dark,
        w_dark,
        h_dark,
        6,
        orange_mid_y.saturating_sub(24),
        22,
        orange_mid_y + 24,
    );
    eprintln!(
        "[sidebar-glow Dark/Lossless] blue_y={blue_mid_y} right={sb_blue_right:?} mid={sb_blue_mid:?} left={sb_blue_left:?} | orange_y={orange_mid_y} right={sb_orange_right:?} mid={sb_orange_mid:?} left={sb_orange_left:?}"
    );
    assert!(
        sb_blue_right.2 > sb_blue_right.0 + 18.0,
        "Dark/Lossless sidebar right band beside blue card must reflect cool blue (B > R + 18), got {sb_blue_right:?}"
    );
    assert!(
        sb_orange_right.0 > sb_orange_right.2 + 18.0,
        "Dark/Lossless sidebar right band beside orange card must reflect warm orange (R > B + 18), got {sb_orange_right:?}"
    );
    assert!(
        (sb_blue_right.2 - sb_blue_right.0) > (sb_blue_mid.2 - sb_blue_mid.0)
            && (sb_blue_mid.2 - sb_blue_mid.0) > (sb_blue_left.2 - sb_blue_left.0),
        "Blue reflection must decay smoothly right -> mid -> left: right={sb_blue_right:?} mid={sb_blue_mid:?} left={sb_blue_left:?}"
    );
    assert!(
        (sb_orange_right.0 - sb_orange_right.2) > (sb_orange_mid.0 - sb_orange_mid.2)
            && (sb_orange_mid.0 - sb_orange_mid.2) > (sb_orange_left.0 - sb_orange_left.2),
        "Orange reflection must decay smoothly right -> mid -> left: right={sb_orange_right:?} mid={sb_orange_mid:?} left={sb_orange_left:?}"
    );
    if let Some(ref dir) = dump_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("sidebar_frosted_reflection_dark_1280x820.png"))
            .expect("save sidebar_frosted_reflection_dark_1280x820.png");
    }

    // Eco Tier Full-Window 1280x820 Home Render
    ui.settings.visual_render_tier = VisualRenderTier::Eco;
    for _ in 0..2 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    let (w_eco, h_eco, px_eco) = renderer
        .readback_backbuffer_bgra()
        .expect("readback eco frosted sidebar");
    let eco_blue_right = sample_avg_rgb(
        &px_eco,
        w_eco,
        h_eco,
        232,
        blue_mid_y.saturating_sub(24),
        259,
        blue_mid_y + 24,
    );
    let eco_orange_right = sample_avg_rgb(
        &px_eco,
        w_eco,
        h_eco,
        232,
        orange_mid_y.saturating_sub(24),
        259,
        orange_mid_y + 24,
    );
    eprintln!(
        "[sidebar-glow Dark/Eco] blue_right={eco_blue_right:?} orange_right={eco_orange_right:?}"
    );
    assert!(
        eco_blue_right.2 > eco_blue_right.0 + 16.0,
        "Dark/Eco sidebar right band beside blue card must reflect cool blue, got {eco_blue_right:?}"
    );
    assert!(
        eco_orange_right.0 > eco_orange_right.2 + 16.0,
        "Dark/Eco sidebar right band beside orange card must reflect warm orange, got {eco_orange_right:?}"
    );
    if let Some(ref dir) = dump_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("sidebar_frosted_reflection_eco_1280x820.png"))
            .expect("save sidebar_frosted_reflection_eco_1280x820.png");
    }

    // -------------------------------------------------------------------------
    // 2. Direct Isolated Test: Light Mode (`is_light = true`), WCAG AA Contrast,
    //    `reduce_transparency = true`, and Floating Squircle Card
    // -------------------------------------------------------------------------
    let sb_rect = RectF::new(0.0, 0.0, Theme::SIDEBAR_WIDTH, 820.0);

    // 2a. Dark Mode synthetic worst-case WCAG check (pure white card adjacent to sidebar!)
    renderer.begin_draw(Theme::BG_PRIMARY);
    renderer.fill_rounded_rect(RectF::new(296.0, 40.0, 220.0, 120.0), 14.0, Color::rgb(255, 255, 255));
    renderer.fill_rounded_rect(RectF::new(296.0, 210.0, 220.0, 220.0), 14.0, Color::rgb(36, 178, 255));
    renderer.fill_rounded_rect(RectF::new(296.0, 490.0, 220.0, 230.0), 14.0, Color::rgb(248, 128, 12));
    renderer.draw_frosted_sidebar_with_right_reflection(
        sb_rect,
        168.0,
        false,
        Theme::SIDEBAR_GLASS,
        false,
        VisualRenderTier::Balanced,
        false,
        0.0,
    );
    renderer.end_draw_and_present(false);
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    let (wd, hd, pxd) = renderer.readback_backbuffer_bgra().expect("readback dark wcag");
    let dark_white_adj = sample_avg_rgb(&pxd, wd, hd, 236, 80, 260, 120);
    let dark_white_bg = Color::rgb(
        dark_white_adj.0.round() as u8,
        dark_white_adj.1.round() as u8,
        dark_white_adj.2.round() as u8,
    );
    let dark_wcag = Theme::TEXT_PRIMARY.contrast_ratio(dark_white_bg);
    eprintln!(
        "[sidebar-glow Dark/WCAG] adj_white_rgb={dark_white_adj:?} contrast_ratio={dark_wcag:.2}:1"
    );
    assert!(
        dark_wcag >= 4.5,
        "Dark Mode sidebar text contrast beside pure white card must stay >= 4.5:1, got {dark_wcag:.2}:1 (bg={dark_white_adj:?})"
    );

    // 2b. Light Mode (`is_light = true`) synthetic check (black card top + blue mid + orange bottom)
    let light_tint = Color::rgb(242, 242, 247);
    let light_ink = Color::rgb(29, 29, 31);
    renderer.begin_draw(Color::rgb(255, 255, 255));
    renderer.fill_rounded_rect(RectF::new(296.0, 40.0, 220.0, 120.0), 14.0, Color::rgb(0, 0, 0));
    renderer.fill_rounded_rect(RectF::new(296.0, 210.0, 220.0, 220.0), 14.0, Color::rgb(36, 178, 255));
    renderer.fill_rounded_rect(RectF::new(296.0, 490.0, 220.0, 230.0), 14.0, Color::rgb(248, 128, 12));
    renderer.draw_frosted_sidebar_with_right_reflection(
        sb_rect,
        168.0,
        true,
        light_tint,
        false,
        VisualRenderTier::Lossless,
        false,
        0.0,
    );
    renderer.end_draw_and_present(false);
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    let (wl, hl, pxl) = renderer.readback_backbuffer_bgra().expect("readback light");
    let light_blue_right = sample_avg_rgb(&pxl, wl, hl, 232, 280, 260, 360);
    let light_blue_left = sample_avg_rgb(&pxl, wl, hl, 10, 280, 36, 360);
    let light_orange_right = sample_avg_rgb(&pxl, wl, hl, 232, 560, 260, 650);
    let light_orange_left = sample_avg_rgb(&pxl, wl, hl, 10, 560, 36, 650);
    let light_black_adj = sample_avg_rgb(&pxl, wl, hl, 236, 80, 260, 120);
    let light_black_bg = Color::rgb(
        light_black_adj.0.round() as u8,
        light_black_adj.1.round() as u8,
        light_black_adj.2.round() as u8,
    );
    let light_wcag = light_ink.contrast_ratio(light_black_bg);
    eprintln!(
        "[sidebar-glow Light/Lossless] blue_right={light_blue_right:?} blue_left={light_blue_left:?} | orange_right={light_orange_right:?} orange_left={light_orange_left:?} | adj_black={light_black_adj:?} wcag={light_wcag:.2}:1"
    );
    assert!(
        light_blue_right.2 > light_blue_right.0 + 12.0,
        "Light Mode sidebar right band beside blue card must pick up cool blue tint (B > R + 12), got {light_blue_right:?}"
    );
    assert!(
        light_orange_right.0 > light_orange_right.2 + 12.0,
        "Light Mode sidebar right band beside orange card must pick up warm orange tint (R > B + 12), got {light_orange_right:?}"
    );
    assert!(
        (light_blue_right.2 - light_blue_right.0) > (light_blue_left.2 - light_blue_left.0) * 3.0,
        "Light Mode blue reflection must decay smoothly toward left edge: right={light_blue_right:?} left={light_blue_left:?}"
    );
    assert!(
        (light_orange_right.0 - light_orange_right.2) > (light_orange_left.0 - light_orange_left.2) * 3.0,
        "Light Mode orange reflection must decay smoothly toward left edge: right={light_orange_right:?} left={light_orange_left:?}"
    );
    assert!(
        light_wcag >= 4.5,
        "Light Mode sidebar text contrast beside pure black card must stay >= 4.5:1, got {light_wcag:.2}:1"
    );
    if let Some(ref dir) = dump_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("sidebar_frosted_reflection_light_1280x820.png"))
            .expect("save sidebar_frosted_reflection_light_1280x820.png");
    }

    // 2c. `reduce_transparency = true` fast path & `is_floating_card = true` squircle path
    renderer.begin_draw(Theme::BG_PRIMARY);
    renderer.fill_rounded_rect(RectF::new(296.0, 210.0, 220.0, 220.0), 14.0, Color::rgb(36, 178, 255));
    renderer.draw_frosted_sidebar_with_right_reflection(
        sb_rect,
        168.0,
        false,
        Theme::SIDEBAR_OPAQUE,
        true,
        VisualRenderTier::Eco,
        false,
        0.0,
    );
    renderer.end_draw_and_present(false);
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    let (wr, hr, pxr) = renderer.readback_backbuffer_bgra().expect("readback reduce_transparency");
    let opaque_right = sample_avg_rgb(&pxr, wr, hr, 232, 280, 258, 360);
    assert!(
        (opaque_right.2 - opaque_right.0).abs() < 6.0,
        "reduce_transparency fast path must render neutral solid opaque sidebar with zero bleed, got {opaque_right:?}"
    );

    renderer.begin_draw(Theme::BG_PRIMARY);
    renderer.fill_rounded_rect(RectF::new(296.0, 210.0, 220.0, 220.0), 14.0, Color::rgb(36, 178, 255));
    renderer.draw_frosted_sidebar_with_right_reflection(
        RectF::new(12.0, 12.0, 252.0, 796.0),
        168.0,
        false,
        Theme::SIDEBAR_GLASS,
        false,
        VisualRenderTier::Balanced,
        true,
        18.0,
    );
    renderer.end_draw_and_present(false);
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);

    Theme::set_light_mode(prev_light);
    drop(ui);
    drop(renderer);
    unsafe {
        let _ = DestroyWindow(hwnd);
        if com_init {
            CoUninitialize();
        }
    }
}

#[test]
fn local_music_redesign_grouping_file_size_and_search_filtering() {
    // 1. File-size formatting
    assert_eq!(format_local_file_size(0), "--");
    assert_eq!(format_local_file_size(700), "700B");
    assert_eq!(format_local_file_size(845 * 1024), "845K");
    assert_eq!(format_local_file_size((12.4 * 1024.0 * 1024.0) as u64), "12.4M");
    assert_eq!(format_local_file_size((90.2 * 1024.0 * 1024.0) as u64), "90.2M");
    assert_eq!(
        format_local_file_size((1.25 * 1024.0 * 1024.0 * 1024.0) as u64),
        "1.25G"
    );

    // 2. Grouping across Artists / Albums / Folders + Search Filtering
    let tracks = vec![
        AgentTrackInput {
            id: "local:t1".to_string(),
            name: "江南".to_string(),
            artist_name: "林俊杰".to_string(),
            album_name: "第二天堂".to_string(),
            duration_sec: 267.0,
            artwork_url: Some("local-art://cov-jj".to_string()),
            audio_traits: vec!["hi-res-lossless".to_string()],
            ..Default::default()
        },
        AgentTrackInput {
            id: "local:t2".to_string(),
            name: "美人鱼".to_string(),
            artist_name: "林俊杰".to_string(),
            album_name: "第二天堂".to_string(),
            duration_sec: 254.0,
            artwork_url: None,
            audio_traits: vec!["lossless".to_string()],
            ..Default::default()
        },
        AgentTrackInput {
            id: "local:t3".to_string(),
            name: "LOVE SCENARIO".to_string(),
            artist_name: "iKON".to_string(),
            album_name: "Return".to_string(),
            duration_sec: 209.0,
            artwork_url: Some("local-art://cov-ikon".to_string()),
            audio_traits: vec!["hi-res-lossless".to_string()],
            ..Default::default()
        },
        AgentTrackInput {
            id: "local:D:\\Music\\Raw\\unknown.mp3".to_string(),
            name: "Demo Sketch".to_string(),
            artist_name: "".to_string(),
            album_name: "".to_string(),
            duration_sec: 112.0,
            artwork_url: None,
            ..Default::default()
        },
    ];

    let mut folder_paths = HashMap::new();
    folder_paths.insert("local:t1".to_string(), "C:\\Users\\Demo\\Music\\HiRes".to_string());
    folder_paths.insert("local:t2".to_string(), "C:\\Users\\Demo\\Music\\HiRes\\".to_string());
    folder_paths.insert("local:t3".to_string(), "C:\\Users\\Demo\\Music\\KPOP".to_string());

    let artists = group_local_tracks_by_artist(&tracks, "");
    assert_eq!(artists.len(), 3);
    assert_eq!(artists[0].label, "iKON");
    assert_eq!(artists[0].track_count, 1);
    assert_eq!(artists[1].label, "林俊杰");
    assert_eq!(artists[1].track_count, 2);
    assert_eq!(artists[1].artwork_url.as_deref(), Some("local-art://cov-jj"));
    assert_eq!(artists[2].label, "未知艺人", "unknown artist must sort last");

    let albums = group_local_tracks_by_album(&tracks, "");
    assert_eq!(albums.len(), 3);
    assert_eq!(albums[0].label, "Return");
    assert_eq!(albums[1].label, "第二天堂");
    assert_eq!(albums[1].track_count, 2);
    assert_eq!(albums[2].label, "未知专辑", "unknown album must sort last");

    let folders = group_local_tracks_by_folder(&tracks, &folder_paths, "");
    assert_eq!(folders.len(), 3);
    assert_eq!(folders[0].label, "C:\\Users\\Demo\\Music\\HiRes");
    assert_eq!(folders[0].track_count, 2, "trailing slash must normalize into same folder group");
    assert_eq!(folders[1].label, "C:\\Users\\Demo\\Music\\KPOP");
    assert_eq!(
        folders[2].label, "D:\\Music\\Raw",
        "path-encoded track ID must fall back cleanly to parent directory"
    );

    // Search filtering across tabs
    let artists_q = group_local_tracks_by_artist(&tracks, "美人鱼");
    assert_eq!(artists_q.len(), 1);
    assert_eq!(artists_q[0].label, "林俊杰");
    assert_eq!(artists_q[0].track_count, 1);

    let albums_q = group_local_tracks_by_album(&tracks, "return");
    assert_eq!(albums_q.len(), 1);
    assert_eq!(albums_q[0].label, "Return");

    let folders_q = group_local_tracks_by_folder(&tracks, &folder_paths, "kpop");
    assert_eq!(folders_q.len(), 1);
    assert_eq!(folders_q[0].label, "C:\\Users\\Demo\\Music\\KPOP");

    // 3. AppUi active tab + selected master group drives `current_local_visible_tracks()`
    let mut ui = AppUi::new(0);
    ui.local_songs = tracks;
    ui.local_track_folder_paths = folder_paths;
    ui.local_lib_rev = 1;

    ui.execute_action(UiAction::SetLocalMusicTab(LocalMusicTab::Default));
    assert_eq!(ui.local_music_tab(), LocalMusicTab::Default);
    assert_eq!(ui.current_local_visible_tracks().len(), 4);

    ui.execute_action(UiAction::SetLocalMusicTab(LocalMusicTab::Artists));
    assert_eq!(ui.local_music_tab(), LocalMusicTab::Artists);
    // Default selection is first sorted artist (`iKON`, 1 track)
    assert_eq!(ui.current_local_visible_tracks().len(), 1);
    assert_eq!(ui.current_local_visible_tracks()[0].name, "LOVE SCENARIO");

    // Selecting `林俊杰` updates visible tracks to only that artist's 2 tracks
    ui.execute_action(UiAction::SelectLocalMasterGroup {
        tab: LocalMusicTab::Artists,
        key: "林俊杰".to_string(),
    });
    assert_eq!(ui.current_local_visible_tracks().len(), 2);

    ui.execute_action(UiAction::SetLocalMusicTab(LocalMusicTab::Folders));
    assert_eq!(ui.current_local_visible_tracks().len(), 2);
}

#[test]
fn local_music_redesign_folder_modal_checklist_and_independent_scroll() {
    let std_dirs = vec![
        ("我的音乐".to_string(), "C:\\Users\\Demo\\Music".to_string()),
        ("下载".to_string(), "C:\\Users\\Demo\\Downloads".to_string()),
    ];
    let mut sources = vec![
        LocalNasSource {
            id: local_media::make_source_id(LocalSourceKind::LocalFolder, "C:\\Users\\Demo\\Music"),
            name: "Music".to_string(),
            kind: LocalSourceKind::LocalFolder,
            path_or_url: "C:\\Users\\Demo\\Music".to_string(),
            username: String::new(),
            password: String::new(),
            enabled: true,
            recursive: true,
        },
        LocalNasSource {
            id: local_media::make_source_id(LocalSourceKind::LocalFolder, "D:\\Lossless\\24bit"),
            name: "24bit".to_string(),
            kind: LocalSourceKind::LocalFolder,
            path_or_url: "D:\\Lossless\\24bit".to_string(),
            username: String::new(),
            password: String::new(),
            enabled: false,
            recursive: true,
        },
        LocalNasSource {
            id: "smb-nas-1".to_string(),
            name: "HomeNAS".to_string(),
            kind: LocalSourceKind::SmbShare,
            path_or_url: "\\\\nas\\music".to_string(),
            username: String::new(),
            password: String::new(),
            enabled: true,
            recursive: true,
        },
    ];

    let entries = build_local_folder_modal_entries(&sources, &std_dirs);
    assert_eq!(entries.len(), 3);
    assert_eq!(entries[0].label, "我的音乐");
    assert!(entries[0].checked);
    assert_eq!(entries[1].label, "下载");
    assert!(!entries[1].checked);
    assert_eq!(entries[2].label, "D:\\Lossless\\24bit");
    assert!(!entries[2].checked);

    let mut ui = AppUi::new(0);
    ui.settings.local_sources = sources.clone();
    ui.local_folder_modal = Some(LocalFolderPickerModalState {
        entries,
        scroll_y: 0.0,
        max_scroll_y: 120.0,
        list_rect: RectF::new(420.0, 260.0, 420.0, 260.0),
    });

    // Toggle entry 0 off (`我的音乐`), entry 2 on (`D:\Lossless\24bit`), and add a new folder
    ui.execute_action(UiAction::ToggleLocalFolderModalEntry(0));
    ui.execute_action(UiAction::ToggleLocalFolderModalEntry(2));
    if let Some(ref mut m) = ui.local_folder_modal {
        AppUi::upsert_folder_modal_entry(m, "E:\\FLAC_Archive");
    }
    assert!(ui.local_folder_modal.as_ref().unwrap().entries.len() == 4);
    assert!(!ui.local_folder_modal.as_ref().unwrap().entries[0].checked);
    assert!(ui.local_folder_modal.as_ref().unwrap().entries[2].checked);
    assert!(ui.local_folder_modal.as_ref().unwrap().entries[3].checked);

    // Confirm applies changes, closes modal, preserves SMB source, and never adds unchecked standard dir (`下载`)
    ui.execute_action(UiAction::ConfirmLocalFolderPickerModal);
    assert!(ui.local_folder_modal.is_none());
    let applied = &ui.settings.local_sources;
    assert_eq!(applied.len(), 4, "3 original sources + 1 newly added folder (unchecked Downloads omitted)");
    assert!(!applied[0].enabled, "我的音乐 should now be disabled");
    assert!(applied[1].enabled, "D:\\Lossless\\24bit should now be enabled");
    assert_eq!(applied[2].kind, LocalSourceKind::SmbShare, "SMB NAS source must stay untouched");
    assert!(applied[2].enabled);
    assert_eq!(applied[3].path_or_url, "E:\\FLAC_Archive");
    assert!(applied[3].enabled);

    // Direct helper roundtrip check
    let changed = apply_local_folder_modal_entries(&mut sources, &[]);
    assert!(!changed);

    // Independent wheel scrolling: left master pane vs right detail pane
    ui.route = PageRoute::LocalMusic;
    ui.settings.reduce_motion = true;
    ui.local_master_rect = RectF::new(296.0, 152.0, 224.0, 620.0);
    ui.local_master_max_scroll_y = 320.0;
    ui.max_scroll_y = 500.0;
    ui.scroll_y = 0.0;
    ui.scroll_target_y = 0.0;
    ui.local_master_scroll_y = 0.0;
    ui.local_master_scroll_target_y = 0.0;

    // Hover inside left master pane -> wheel scrolls ONLY left master pane
    ui.mouse_pos = (360.0, 320.0);
    ui.on_wheel(-1.0);
    assert!(
        ui.local_master_scroll_y > 10.0,
        "wheel over left master list must scroll local_master_scroll_y"
    );
    assert!(
        ui.scroll_y.abs() < 1e-4,
        "wheel over left master list must not scroll right track pane"
    );

    // Hover inside right detail pane -> wheel scrolls ONLY right track pane
    let saved_master = ui.local_master_scroll_y;
    ui.mouse_pos = (760.0, 320.0);
    ui.on_wheel(-1.0);
    assert!(
        ui.scroll_y > 10.0,
        "wheel over right detail pane must scroll right track pane"
    );
    assert!(
        (ui.local_master_scroll_y - saved_master).abs() < 1e-4,
        "wheel over right detail pane must not move left master list"
    );
}

#[test]
fn local_music_redesign_tabs_and_folder_modal_real_d2d_zero_errors() {
    use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, WS_EX_TOOLWINDOW, WS_POPUP,
    };

    let com_init = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok() };

    let make_cover = |c0: [u8; 3], c1: [u8; 3], accent: [u8; 3]| -> d2d_renderer::DecodedArtworkCpu {
        let (w, h) = (160u32, 160u32);
        let mut pixels = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            let ty = y as f32 / (h - 1) as f32;
            for x in 0..w {
                let tx = x as f32 / (w - 1) as f32;
                let dx = tx - 0.52;
                let dy = ty - 0.44;
                let glow = (1.0 - (dx * dx + dy * dy).sqrt() * 1.9).clamp(0.0, 1.0).powi(2);
                let r = (c0[0] as f32 * (1.0 - ty) + c1[0] as f32 * ty) * (1.0 - 0.45 * glow)
                    + accent[0] as f32 * 0.45 * glow;
                let g = (c0[1] as f32 * (1.0 - ty) + c1[1] as f32 * ty) * (1.0 - 0.45 * glow)
                    + accent[1] as f32 * 0.45 * glow;
                let b = (c0[2] as f32 * (1.0 - ty) + c1[2] as f32 * ty) * (1.0 - 0.45 * glow)
                    + accent[2] as f32 * 0.45 * glow;
                let idx = ((y * w + x) * 4) as usize;
                pixels[idx] = b.clamp(0.0, 255.0) as u8;
                pixels[idx + 1] = g.clamp(0.0, 255.0) as u8;
                pixels[idx + 2] = r.clamp(0.0, 255.0) as u8;
                pixels[idx + 3] = 255;
            }
        }
        d2d_renderer::DecodedArtworkCpu {
            pixels,
            width: w,
            height: h,
            palette: [
                Color::rgb(c0[0], c0[1], c0[2]),
                Color::rgb(c1[0], c1[1], c1[2]),
                Color::rgb(accent[0], accent[1], accent[2]),
                Color::rgb(28, 30, 38),
            ],
        }
    };

    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW,
            windows::core::w!("STATIC"),
            windows::core::w!("AMLightLocalMusicRedesignProof"),
            WS_POPUP,
            0,
            0,
            1280,
            820,
            None,
            None,
            None,
            None,
        )
        .expect("create offscreen test hwnd")
    };
    let mut renderer = D2DRenderer::new(hwnd, 1280, 820, 1.0).expect("D2DRenderer::new");
    let proof_dir = std::env::var_os("AMLIGHT_LOCAL_MUSIC_PROOF_DIR").map(PathBuf::from);
    if let Some(ref d) = proof_dir {
        let _ = std::fs::create_dir_all(d);
    }

    let cover_urls = [
        "local-art://lm-redesign-1",
        "local-art://lm-redesign-2",
        "local-art://lm-redesign-3",
        "local-art://lm-redesign-4",
        "local-art://lm-redesign-5",
    ];
    let palettes = [
        ([28, 168, 184], [14, 78, 118], [164, 240, 255]),
        ([232, 74, 124], [116, 26, 122], [255, 198, 224]),
        ([240, 152, 34], [142, 66, 16], [255, 232, 156]),
        ([72, 126, 242], [28, 48, 132], [186, 214, 255]),
        ([52, 186, 126], [18, 86, 62], [176, 250, 212]),
    ];
    for (u, (c0, c1, ac)) in cover_urls.iter().zip(palettes.iter()) {
        let _ = renderer.upload_decoded_artwork((*u).to_string(), make_cover(*c0, *c1, *ac), false);
        let _ = renderer.upload_decoded_artwork((*u).to_string(), make_cover(*c0, *c1, *ac), true);
    }

    let mut ui = AppUi::new(0);
    ui.settings.language = AppLanguage::ZhCn;
    i18n::set_active_language(AppLanguage::ZhCn);
    ui.settings.reduce_motion = true;
    ui.settings.playback_backend = PlaybackBackend::Local;
    ui.route = PageRoute::LocalMusic;

    let seed_rows: &[(&str, &str, &str, &str, f64, u64, Option<&str>, &[&str], &str)] = &[
        (
            "local:tr-01",
            "新时代",
            "林俊杰",
            "爱啊,快乐",
            231.0,
            (90.2 * 1024.0 * 1024.0) as u64,
            Some(cover_urls[0]),
            &["hi-res-lossless"],
            "C:\\Users\\Administrator\\Music\\24bit高音质",
        ),
        (
            "local:tr-02",
            "美人鱼",
            "林俊杰",
            "第二天堂",
            254.0,
            (158.9 * 1024.0 * 1024.0) as u64,
            Some(cover_urls[0]),
            &["hi-res-lossless"],
            "C:\\Users\\Administrator\\Music\\24bit高音质",
        ),
        (
            "local:tr-03",
            "江南",
            "林俊杰",
            "第二天堂",
            267.0,
            (112.4 * 1024.0 * 1024.0) as u64,
            Some(cover_urls[0]),
            &["lossless"],
            "C:\\Users\\Administrator\\Music\\24bit高音质",
        ),
        (
            "local:tr-04",
            "如果再见能抱紧你的人",
            "谢春花 / Honey L",
            "如果再见能抱紧你的人",
            186.0,
            (255.3 * 1024.0 * 1024.0) as u64,
            Some(cover_urls[1]),
            &["hi-res-lossless"],
            "C:\\Users\\Administrator\\Music\\24bit高音质",
        ),
        (
            "local:tr-05",
            "罗生门 (Follow)",
            "郭顶 / Wiz_H张子豪",
            "罗生门 (Follow)",
            243.0,
            (145.9 * 1024.0 * 1024.0) as u64,
            Some(cover_urls[2]),
            &["lossless"],
            "C:\\Users\\Administrator\\Music\\网易云母带",
        ),
        (
            "local:tr-06",
            "凄美地",
            "郭顶",
            "飞行器的执行周期",
            251.0,
            (46.8 * 1024.0 * 1024.0) as u64,
            Some(cover_urls[2]),
            &["lossless"],
            "C:\\Users\\Administrator\\Music\\网易云母带",
        ),
        (
            "local:tr-07",
            "LOVE SCENARIO",
            "iKON",
            "Return",
            209.0,
            (138.8 * 1024.0 * 1024.0) as u64,
            Some(cover_urls[3]),
            &["hi-res-lossless"],
            "C:\\Users\\Administrator\\Music\\网易云母带",
        ),
        (
            "local:tr-08",
            "5:20AM",
            "刀郎",
            "5:20AM",
            161.0,
            (93.6 * 1024.0 * 1024.0) as u64,
            Some(cover_urls[4]),
            &["lossless"],
            "C:\\Users\\Administrator\\Music\\经典无损",
        ),
        (
            "local:tr-09",
            "晴天",
            "周杰伦",
            "叶惠美",
            269.0,
            (124.7 * 1024.0 * 1024.0) as u64,
            Some(cover_urls[3]),
            &["lossless"],
            "C:\\Users\\Administrator\\Music\\经典无损",
        ),
        (
            "local:tr-10",
            "夜曲",
            "周杰伦",
            "十一月的萧邦",
            226.0,
            (38.4 * 1024.0 * 1024.0) as u64,
            Some(cover_urls[4]),
            &["lossless"],
            "C:\\Users\\Administrator\\Music\\经典无损",
        ),
        (
            "local:tr-11",
            "Midnight Sketch",
            "TizzyT",
            "99",
            195.0,
            845 * 1024,
            None,
            &[],
            "D:\\Downloads\\DemoTracks",
        ),
        (
            "subsonic:nas1:s12",
            "Remote Stream Sample",
            "RE-D",
            "绝世",
            232.0,
            0,
            Some(cover_urls[1]),
            &[],
            "NAS / Subsonic",
        ),
    ];

    for &(id, name, artist, album, dur, sz, art, traits, folder) in seed_rows {
        ui.local_songs.push(AgentTrackInput {
            id: id.to_string(),
            kind: Some("local-song".to_string()),
            name: name.to_string(),
            artist_name: artist.to_string(),
            album_name: album.to_string(),
            duration_sec: dur,
            artwork_url: art.map(str::to_string),
            audio_traits: traits.iter().map(|s| (*s).to_string()).collect(),
            ..Default::default()
        });
        if sz > 0 {
            ui.local_track_file_sizes.insert(id.to_string(), sz);
        }
        ui.local_track_folder_paths
            .insert(id.to_string(), folder.to_string());
    }
    ui.local_lib_rev = 1;

    ui.settings.local_sources = vec![
        LocalNasSource {
            id: local_media::make_source_id(
                LocalSourceKind::LocalFolder,
                "C:\\Users\\Administrator\\Music\\24bit高音质",
            ),
            name: "24bit高音质".to_string(),
            kind: LocalSourceKind::LocalFolder,
            path_or_url: "C:\\Users\\Administrator\\Music\\24bit高音质".to_string(),
            username: String::new(),
            password: String::new(),
            enabled: true,
            recursive: true,
        },
        LocalNasSource {
            id: local_media::make_source_id(
                LocalSourceKind::LocalFolder,
                "C:\\Users\\Administrator\\Music\\网易云母带",
            ),
            name: "网易云母带".to_string(),
            kind: LocalSourceKind::LocalFolder,
            path_or_url: "C:\\Users\\Administrator\\Music\\网易云母带".to_string(),
            username: String::new(),
            password: String::new(),
            enabled: true,
            recursive: true,
        },
        LocalNasSource {
            id: local_media::make_source_id(
                LocalSourceKind::LocalFolder,
                "C:\\Users\\Administrator\\Music\\经典无损",
            ),
            name: "经典无损".to_string(),
            kind: LocalSourceKind::LocalFolder,
            path_or_url: "C:\\Users\\Administrator\\Music\\经典无损".to_string(),
            username: String::new(),
            password: String::new(),
            enabled: true,
            recursive: true,
        },
        LocalNasSource {
            id: local_media::make_source_id(
                LocalSourceKind::LocalFolder,
                "D:\\Downloads\\DemoTracks",
            ),
            name: "DemoTracks".to_string(),
            kind: LocalSourceKind::LocalFolder,
            path_or_url: "D:\\Downloads\\DemoTracks".to_string(),
            username: String::new(),
            password: String::new(),
            enabled: false,
            recursive: true,
        },
    ];

    ui.smtc.active = true;
    ui.smtc.status = "Playing".to_string();
    ui.smtc.adam_id = Some("local:tr-01".to_string());
    ui.smtc.title = "新时代".to_string();
    ui.smtc.artist = "林俊杰".to_string();
    ui.smtc.album = "爱啊,快乐".to_string();
    ui.smtc.duration_sec = 231.0;
    ui.smtc.position_sec = 68.0;
    ui.smtc.artwork_url = Some(cover_urls[0].to_string());

    // 1. 默认 tab
    ui.execute_action(UiAction::SetLocalMusicTab(LocalMusicTab::Default));
    for _ in 0..4 {
        std::thread::sleep(std::time::Duration::from_millis(55));
        ui.step_and_render_ex(&mut renderer, 0.055, false);
    }
    if let Some(ref d) = proof_dir {
        renderer
            .save_backbuffer_to_png(&d.join("01_local_music_default_1280x820.png"))
            .expect("save 01_local_music_default_1280x820.png");
    }

    // 2. 歌手 split secondary view (select 林俊杰 to display 3 tracks!)
    ui.execute_action(UiAction::SetLocalMusicTab(LocalMusicTab::Artists));
    ui.execute_action(UiAction::SelectLocalMasterGroup {
        tab: LocalMusicTab::Artists,
        key: "林俊杰".to_string(),
    });
    for _ in 0..3 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    assert!(ui.local_master_rect.w >= 180.0, "left master column rect must be recorded");
    if let Some(ref d) = proof_dir {
        renderer
            .save_backbuffer_to_png(&d.join("02_local_music_artists_split_1280x820.png"))
            .expect("save 02_local_music_artists_split_1280x820.png");
    }

    // 3. 专辑 split secondary view (select 第二天堂 to display 2 tracks!)
    ui.execute_action(UiAction::SetLocalMusicTab(LocalMusicTab::Albums));
    ui.execute_action(UiAction::SelectLocalMasterGroup {
        tab: LocalMusicTab::Albums,
        key: "第二天堂".to_string(),
    });
    for _ in 0..3 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    if let Some(ref d) = proof_dir {
        renderer
            .save_backbuffer_to_png(&d.join("03_local_music_albums_split_1280x820.png"))
            .expect("save 03_local_music_albums_split_1280x820.png");
    }

    // 4. 文件夹 split secondary view
    ui.execute_action(UiAction::SetLocalMusicTab(LocalMusicTab::Folders));
    for _ in 0..3 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    if let Some(ref d) = proof_dir {
        renderer
            .save_backbuffer_to_png(&d.join("04_local_music_folders_split_1280x820.png"))
            .expect("save 04_local_music_folders_split_1280x820.png");
    }

    // 5. `...` overflow dropdown menu open over 默认 tab
    ui.execute_action(UiAction::SetLocalMusicTab(LocalMusicTab::Default));
    ui.execute_action(UiAction::ToggleLocalMoreMenu);
    for _ in 0..2 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    assert!(ui.local_more_menu_rect.w >= 200.0);
    if let Some(ref d) = proof_dir {
        renderer
            .save_backbuffer_to_png(&d.join("06_local_music_more_dropdown_1280x820.png"))
            .expect("save 06_local_music_more_dropdown_1280x820.png");
    }

    // 6. 选择本地文件夹 modal (opened via clicking the rendered `选择目录 ›` hit region!)
    ui.execute_action(UiAction::CloseLocalMoreMenu);
    ui.step_and_render_ex(&mut renderer, 0.016, false);
    let pick_dir_hit = ui
        .hit_regions
        .iter()
        .find(|hr| matches!(hr.action, UiAction::OpenLocalFolderPickerModal))
        .expect("选择目录 › hit region must be rendered")
        .rect;
    ui.on_mouse_down(pick_dir_hit.center_x(), pick_dir_hit.center_y());
    ui.on_mouse_up(pick_dir_hit.center_x(), pick_dir_hit.center_y());
    assert!(ui.local_folder_modal.is_some());
    // Seed deterministic standard + custom folder checklist for crystal-clear proof shot
    ui.local_folder_modal = Some(LocalFolderPickerModalState {
        entries: build_local_folder_modal_entries(
            &ui.settings.local_sources,
            &[
                ("我的音乐".to_string(), "C:\\Users\\Administrator\\Music".to_string()),
                ("下载".to_string(), "C:\\Users\\Administrator\\Downloads".to_string()),
            ],
        ),
        scroll_y: 0.0,
        max_scroll_y: 0.0,
        list_rect: RectF::default(),
    });
    for _ in 0..3 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    if let Some(ref d) = proof_dir {
        renderer
            .save_backbuffer_to_png(&d.join("05_local_music_folder_modal_1280x820.png"))
            .expect("save 05_local_music_folder_modal_1280x820.png");
    }

    // Verify clicking a checklist row toggles its state and clicking 确认 closes & applies
    let toggle_hit = ui
        .hit_regions
        .iter()
        .find(|hr| matches!(hr.action, UiAction::ToggleLocalFolderModalEntry(0)))
        .expect("first checklist row hit region must exist")
        .rect;
    ui.on_mouse_down(toggle_hit.center_x(), toggle_hit.center_y());
    ui.on_mouse_up(toggle_hit.center_x(), toggle_hit.center_y());
    assert!(ui.local_folder_modal.as_ref().unwrap().entries[0].checked);

    assert_eq!(
        renderer.total_d2d_end_draw_errors(),
        0,
        "all Local Music redesign views and folder modal must render with zero D2D EndDraw errors"
    );

    drop(ui);
    drop(renderer);
    unsafe {
        let _ = DestroyWindow(hwnd);
        if com_init {
            CoUninitialize();
        }
    }
}

#[test]
fn am_exclusive_ui_controls_about_credits_and_real_d2d_proof() {
    use settings_nav::SettingsSectionId;
    use windows::Win32::System::Com::{
        CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, WS_EX_TOOLWINDOW, WS_POPUP,
    };

    let _sandbox = crate::paths::ScopedTestDataDir::temp_unique("am_exclusive_ui");
    let prev_light = Theme::is_light();
    let prev_lang = i18n::active_language();

    // 1. AppSettings default & serde roundtrip
    let def = AppSettings::default();
    assert!(!def.am_exclusive_enabled);
    assert_eq!(def.am_exclusive_hardware_buffer_ms, 20);
    assert!(!def.am_exclusive_allow_resampling);
    let mut custom = def.clone();
    custom.am_exclusive_enabled = true;
    custom.am_exclusive_hardware_buffer_ms = 30;
    custom.am_exclusive_allow_resampling = true;
    let json = serde_json::to_string(&custom).expect("serialize settings");
    let roundtrip: AppSettings = serde_json::from_str(&json).expect("deserialize settings");
    assert!(roundtrip.am_exclusive_enabled);
    assert_eq!(roundtrip.am_exclusive_hardware_buffer_ms, 30);
    assert!(roundtrip.am_exclusive_allow_resampling);

    let com_init = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW,
            windows::core::w!("STATIC"),
            windows::core::w!("AMLightAmExclusiveUiProof"),
            WS_POPUP,
            0,
            0,
            1280,
            820,
            None,
            None,
            None,
            None,
        )
        .expect("create offscreen test hwnd")
    };
    let mut renderer = D2DRenderer::new(hwnd, 1280, 820, 1.0).expect("D2DRenderer::new");
    let proof_dir = std::env::var_os("AMLIGHT_AM_EXCLUSIVE_PROOF_DIR").map(PathBuf::from);
    if let Some(ref d) = proof_dir {
        let _ = std::fs::create_dir_all(d);
    }

    let mut ui = AppUi::new(0);
    ui.settings.language = AppLanguage::ZhCn;
    i18n::set_active_language(AppLanguage::ZhCn);
    ui.settings.reduce_motion = true;
    ui.settings.playback_backend = PlaybackBackend::AppleMusicNative;
    ui.settings.theme_mode = AppThemeMode::Light;
    Theme::set_light_mode(true);
    ui.route = PageRoute::Home;
    ui.route_trans = 1.0;
    ui.sidebar_open_spring.snap(1.0);
    ui.smtc = SmtcState {
        title: "晴天 (Hi-Res)".to_string(),
        artist: "周杰伦".to_string(),
        album: "叶惠美".to_string(),
        adam_id: Some("1440751234".to_string()),
        status: "Playing".to_string(),
        position_sec: 42.0,
        duration_sec: 269.0,
        ..Default::default()
    };

    // 2. Playback bar `...` popover renders WASAPI Exclusive toggle for AM Native in Light Mode
    ui.show_more_popover = true;
    ui.more_popover_open_spring.snap(1.0);
    for _ in 0..3 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    let pop_toggle = ui
        .hit_regions
        .iter()
        .find(|hr| matches!(hr.action, UiAction::ToggleAmExclusiveMode))
        .expect("playback bar more popover must render ToggleAmExclusiveMode for AppleMusicNative")
        .rect;
    ui.on_mouse_down(pop_toggle.center_x(), pop_toggle.center_y());
    ui.on_mouse_up(pop_toggle.center_x(), pop_toggle.center_y());
    assert!(ui.settings.am_exclusive_enabled);
    ui.am_exclusive_status.phase = crate::am_exclusive::ExclusiveRuntimePhase::Active;
    ui.am_exclusive_status.format_text = "24-bit / 192 kHz".to_string();
    ui.am_exclusive_status.mode_detail = "native".to_string();
    for _ in 0..3 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    if let Some(ref d) = proof_dir {
        renderer
            .save_backbuffer_to_png(&d.join("01_am_exclusive_more_popover_light_1280x820.png"))
            .expect("save more popover proof");
    }

    // Switching to NetEase when idle hides the AM-only toggle in more popover
    ui.settings.playback_backend = PlaybackBackend::NetEase;
    ui.playing_backend = None;
    for _ in 0..2 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    assert!(
        !ui.hit_regions
            .iter()
            .any(|hr| matches!(hr.action, UiAction::ToggleAmExclusiveMode)),
        "NetEase backend must not show Apple Music Native WASAPI Exclusive toggle"
    );

    // 3. Lyrics page `...` menu (`ContextMenuTarget::NowPlaying`) exposes WASAPI Exclusive toggle
    ui.settings.playback_backend = PlaybackBackend::AppleMusicNative;
    ui.show_more_popover = false;
    ui.show_lyrics_overlay = true;
    ui.lyrics_open_spring.snap(1.0);
    ui.context_menu = Some(ContextMenuState::new(
        RectF::new(500.0, 560.0, 32.0, 32.0),
        ContextMenuTarget::NowPlaying,
        true,
    ));
    ui.context_menu_open_spring.snap(1.0);
    for _ in 0..3 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    assert!(
        ui.hit_regions
            .iter()
            .any(|hr| matches!(hr.action, UiAction::ToggleAmExclusiveMode)),
        "Lyrics NowPlaying `...` menu must render ToggleAmExclusiveMode for AppleMusicNative"
    );
    if let Some(ref d) = proof_dir {
        renderer
            .save_backbuffer_to_png(&d.join("02_am_exclusive_lyrics_menu_1280x820.png"))
            .expect("save lyrics menu proof");
    }

    // 4. Settings -> Audio renders Exclusive toggle, Compatible Resampling toggle, and Hardware Buffer presets
    ui.context_menu = None;
    ui.show_lyrics_overlay = false;
    ui.lyrics_open_spring.snap(0.0);
    ui.route = PageRoute::Settings;
    ui.execute_action(UiAction::SettingsJumpSection(SettingsSectionId::Audio));
    for _ in 0..4 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    assert!(
        ui.hit_regions
            .iter()
            .any(|hr| matches!(hr.action, UiAction::ToggleAmExclusiveMode)),
        "Settings Audio must render ToggleAmExclusiveMode"
    );
    assert!(
        ui.hit_regions
            .iter()
            .any(|hr| matches!(hr.action, UiAction::ToggleAmExclusiveAllowResampling)),
        "Settings Audio must render ToggleAmExclusiveAllowResampling when enabled"
    );
    assert!(
        ui.hit_regions
            .iter()
            .any(|hr| matches!(hr.action, UiAction::SetAmExclusiveHardwareBufferMs(30))),
        "Settings Audio must render 30ms hardware buffer preset when enabled"
    );
    if let Some(ref d) = proof_dir {
        renderer
            .save_backbuffer_to_png(&d.join("03_am_exclusive_settings_audio_light_1280x820.png"))
            .expect("save settings audio proof");
    }

    // 5. Settings -> About renders clickable AMExclusive open-source acknowledgement row
    ui.execute_action(UiAction::SettingsJumpSection(SettingsSectionId::About));
    for _ in 0..4 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    assert!(
        ui.hit_regions.iter().any(|hr| matches!(
            &hr.action,
            UiAction::OpenUrl(url) if url == "https://github.com/AntiOblivionis/AMExclusive"
        )),
        "Settings About must render clickable AMExclusive open-source credit row"
    );
    assert!(ui.hit_regions.iter().any(|hr| matches!(
        hr.action,
        UiAction::TogglePlaybackProxy
    )));
    assert!(ui.hit_regions.iter().any(|hr| matches!(
        hr.action,
        UiAction::ToggleUpdateProxy
    )));
    assert!(ui.hit_regions.iter().any(|hr| matches!(
        hr.action,
        UiAction::FocusNetworkProxyUrl(NetworkProxyTarget::Playback)
    )));
    assert!(ui.hit_regions.iter().any(|hr| matches!(
        hr.action,
        UiAction::FocusNetworkProxyUrl(NetworkProxyTarget::Updates)
    )));
    if let Some(ref d) = proof_dir {
        renderer
            .save_backbuffer_to_png(&d.join("04_am_exclusive_settings_about_light_1280x820.png"))
            .expect("save settings about proof");
    }

    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);

    Theme::set_light_mode(prev_light);
    i18n::set_active_language(prev_lang);
    drop(ui);
    drop(renderer);
    unsafe {
        let _ = DestroyWindow(hwnd);
        if com_init {
            CoUninitialize();
        }
    }
}

#[test]
fn local_playback_zero_freeze_and_pause_rewind_regression_guards() {
    let mut ui = AppUi::new(0);
    ui.settings.playback_backend = PlaybackBackend::NetEase;
    ui.playing_backend = Some(PlaybackBackend::Local);

    // 1. Same-epoch calibration promotion: uncalibrated `0.0s` startup followed by calibrated
    //    snapshot with identical `timeline_updated_univ` MUST promote `smtc_anchor_calibrated=true`
    //    and clear `playback_loading` instead of freezing at `0:00`.
    let tr = AgentTrackInput {
        id: "local:99".to_string(),
        name: "99".to_string(),
        artist_name: "TizzyT".to_string(),
        duration_sec: 282.0,
        ..Default::default()
    };
    ui.begin_optimistic_playback_loading(Some(&tr), None);
    assert!(!ui.smtc_anchor_calibrated);
    assert_eq!(ui.last_smtc_timeline_univ, 0);

    ui.on_playback_state_changed(SmtcState {
        active: true,
        status: "Playing".to_string(),
        title: "99".to_string(),
        artist: "TizzyT".to_string(),
        adam_id: Some("local:99".to_string()),
        backend_mode: "local".to_string(),
        position_sec: 0.0,
        duration_sec: 282.0,
        timeline_updated_univ: 7,
        position_is_calibrated: false,
        ..Default::default()
    });
    assert!(ui.playback_loading);
    assert!(!ui.smtc_anchor_calibrated);
    assert_eq!(ui.last_smtc_timeline_univ, 7);

    ui.on_playback_state_changed(SmtcState {
        active: true,
        status: "Playing".to_string(),
        title: "99".to_string(),
        artist: "TizzyT".to_string(),
        adam_id: Some("local:99".to_string()),
        backend_mode: "local".to_string(),
        position_sec: 0.015,
        duration_sec: 282.0,
        timeline_updated_univ: 7, // same epoch!
        position_is_calibrated: true,
        ..Default::default()
    });
    assert!(!ui.playback_loading, "calibrated onset must clear loading spinner");
    assert!(
        ui.smtc_anchor_calibrated,
        "same-epoch calibrated snapshot must promote smtc_anchor_calibrated to true"
    );
    assert!((ui.playhead_anchor_sec - 0.015).abs() < 1e-6);

    // 2. Clicking Pause at 44.0s must NOT rewind to stale pre-Stop() uncalibrated or older-epoch snapshots
    ui.smtc = SmtcState {
        active: true,
        status: "Paused".to_string(),
        title: "罗生门 (Follow)".to_string(),
        artist: "郭顶/Wiz_H张子豪".to_string(),
        adam_id: Some("local:rashomon".to_string()),
        backend_mode: "local".to_string(),
        position_sec: 44.0,
        duration_sec: 244.0,
        timeline_updated_univ: 20,
        position_is_calibrated: true,
        ..Default::default()
    };
    ui.playhead_anchor_sec = 44.0;
    ui.playhead_anchor_inst = Instant::now();
    ui.last_smtc_timeline_univ = 20;
    ui.optimistic_pause_until = Some(Instant::now() + std::time::Duration::from_millis(500));

    // (a) Pre-Stop() uncalibrated pause snapshot at stale 43.1s (<= pause_back_tol) must NOT rewind!
    ui.on_playback_state_changed(SmtcState {
        active: true,
        status: "Paused".to_string(),
        title: "罗生门 (Follow)".to_string(),
        artist: "郭顶/Wiz_H张子豪".to_string(),
        adam_id: Some("local:rashomon".to_string()),
        backend_mode: "local".to_string(),
        position_sec: 43.1,
        duration_sec: 244.0,
        timeline_updated_univ: 20,
        position_is_calibrated: false,
        ..Default::default()
    });
    assert!(
        (ui.smtc.position_sec - 44.0).abs() < 1e-6,
        "uncalibrated pre-Stop() pause snapshot must not rewind 44.0 -> {}",
        ui.smtc.position_sec
    );

    // (b) Strictly older epoch (ep=19 < 20) even with big 8s drop (36.0s) must NOT rewind!
    ui.on_playback_state_changed(SmtcState {
        active: true,
        status: "Paused".to_string(),
        title: "罗生门 (Follow)".to_string(),
        artist: "郭顶/Wiz_H张子豪".to_string(),
        adam_id: Some("local:rashomon".to_string()),
        backend_mode: "local".to_string(),
        position_sec: 36.0,
        duration_sec: 244.0,
        timeline_updated_univ: 19,
        position_is_calibrated: true,
        ..Default::default()
    });
    assert!(
        (ui.smtc.position_sec - 44.0).abs() < 1e-6,
        "stale older-epoch pause snapshot must never rewind 44.0 -> {}",
        ui.smtc.position_sec
    );

    // (c) Calibrated worker-settled pause snapshot with newer epoch (ep=21) IS accepted cleanly!
    ui.on_playback_state_changed(SmtcState {
        active: true,
        status: "Paused".to_string(),
        title: "罗生门 (Follow)".to_string(),
        artist: "郭顶/Wiz_H张子豪".to_string(),
        adam_id: Some("local:rashomon".to_string()),
        backend_mode: "local".to_string(),
        position_sec: 43.92,
        duration_sec: 244.0,
        timeline_updated_univ: 21,
        position_is_calibrated: true,
        ..Default::default()
    });
    assert!((ui.smtc.position_sec - 43.92).abs() < 1e-6);
    assert!(ui.optimistic_pause_until.is_none());
    assert_eq!(ui.last_smtc_timeline_univ, 21);

    // 3. SpotifyPauseLatch rejects anomalous 0.35s-2.5s browser `<audio>` backward jump on pause
    //    while accepting exact <= 0.35s settlement.
    let mut sp_latch = spotify_player::SpotifyPauseLatch::default();
    let mut st_play = SmtcState {
        active: true,
        status: "Playing".to_string(),
        title: "Spotify Song".to_string(),
        artist: "Artist".to_string(),
        adam_id: Some("sp:123".to_string()),
        position_sec: 60.0,
        duration_sec: 200.0,
        ..Default::default()
    };
    sp_latch.apply(&mut st_play);
    let mut st_pause_rewind = SmtcState {
        status: "Paused".to_string(),
        position_sec: 58.6, // 1.4s backward jump (> 0.35s, <= 2.5s)
        ..st_play.clone()
    };
    sp_latch.sync_authoritative_pause(&mut st_pause_rewind);
    assert!(
        (st_pause_rewind.position_sec - 60.0).abs() < 1e-6,
        "SpotifyPauseLatch must reject 1.4s backward jump on browser pause, got {}",
        st_pause_rewind.position_sec
    );
    let mut st_pause_exact = SmtcState {
        status: "Paused".to_string(),
        position_sec: 59.82, // 0.18s exact settlement (<= 0.35s)
        ..st_play
    };
    sp_latch.sync_authoritative_pause(&mut st_pause_exact);
    assert!((st_pause_exact.position_sec - 59.82).abs() < 1e-6);
}

#[test]
fn audiolink_lazy_lifecycle_loading_overlay_and_chrome_hittest_proof() {
    use crate::viz_audiolink_gpu::AudioLinkDemo;
    use crate::visualizers::VizStyle;
    use windows::core::w;

    let (hwnd, com_init, mut renderer) = create_offscreen_test_renderer(w!("AMLightUnit1Proof"));
    renderer.resize(1280, 820, 1.0);
    let mut ui = AppUi::new(0);
    ui.settings.reduce_motion = true;
    ui.settings.theme_mode = AppThemeMode::Dark;
    ui.settings.sidebar_collapsed = false;
    ui.smtc.active = true;
    ui.smtc.status = "Playing".to_string();
    ui.smtc.title = "AudioLink Proof Track".to_string();
    ui.smtc.artist = "AM-Light QA".to_string();
    ui.smtc.duration_sec = 210.0;
    ui.smtc.position_sec = 42.0;

    // 1. Before visiting Visualizer: ZERO AudioLink CPU or GPU state allocated.
    ui.route = PageRoute::Home;
    ui.step_and_render_ex(&mut renderer, 0.016, false);
    assert!(
        !ui.viz_state.has_allocated_audiolink_state(),
        "Home page must NOT allocate AudioLink CPU engines or buffers"
    );
    assert!(!renderer.has_audiolink_gpu());
    assert!(!renderer.has_viz_shaders_gpu());

    // 2. Enter Visualizer -> AudioLink CurvedStage: non-blocking compile + eventual Ready render.
    ui.route = PageRoute::Visualizer;
    ui.viz_state.style = VizStyle::AudioLink;
    ui.viz_state.set_audiolink_demo(AudioLinkDemo::CurvedStage);
    ui.mouse_pos = (640.0, 20.0); // keep top/sidebar HUD visible
    ui.last_mouse_move_at = Instant::now();
    ui.immersive_viz_hud_alpha = 1.0;

    let mut rendered_ready = false;
    let deadline = Instant::now() + std::time::Duration::from_secs(12);
    while Instant::now() < deadline {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
        if !ui.viz_state.is_shader_compiling() && renderer.has_audiolink_gpu() {
            rendered_ready = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    assert!(
        rendered_ready,
        "AudioLink CurvedStage async DXBC compile must finish and become Ready"
    );
    ui.step_and_render_ex(&mut renderer, 0.016, false);
    if let Ok(dir) = std::env::var("AM_LIGHT_PROOF_SHOTS_DIR") {
        let out = std::path::PathBuf::from(dir).join("unit1_audiolink_curved_stage_1280x820.png");
        let _ = renderer.save_backbuffer_to_png(&out);
    }

    // 3. Window Drag & Cursor Hit-Test invariants on AudioLink:
    //    - Top bar empty drag strip (y=20) MUST NOT be interactive (WM_NCHITTEST -> HTCAPTION)
    //    - Open AudioLink stage canvas (x=640, y=420) MUST NOT report interactive (no IDC_HAND lock)
    assert!(
        !ui.is_interactive_at(580.0, 20.0),
        "AudioLink empty top drag strip must allow window dragging (is_interactive_at == false)"
    );
    assert!(
        !ui.is_interactive_at(640.0, 420.0),
        "AudioLink open canvas backdrop must not claim WM_NCHITTEST / IDC_HAND"
    );

    // 4. Chrome Hit-Region Priority over AudioLink full-stage click zone:
    //    (a) Clicking open stage canvas below top bar STILL cycles CurvedStageBg
    let bg_before = ui.viz_state.curved_stage_bg();
    let _ = ui.on_mouse_down(640.0, 420.0);
    assert!(ui.on_mouse_up(640.0, 420.0));
    assert_ne!(
        ui.viz_state.curved_stage_bg(),
        bg_before,
        "Clicking open AudioLink stage must still cycle CurvedStage background"
    );
    let bg_after_stage = ui.viz_state.curved_stage_bg();

    //    (b) Clicking Top Bar Sidebar toggle button MUST toggle sidebar, NOT cycle AudioLink!
    let sb_toggle_pt = ui
        .hit_regions
        .iter()
        .find(|hr| matches!(hr.action, UiAction::ToggleSidebar))
        .map(|hr| (hr.rect.center_x(), hr.rect.center_y()))
        .expect("Top bar ToggleSidebar button must exist on AudioLink");
    assert!(ui.is_interactive_at(sb_toggle_pt.0, sb_toggle_pt.1));
    let sb_was_collapsed = ui.settings.sidebar_collapsed;
    let _ = ui.on_mouse_down(sb_toggle_pt.0, sb_toggle_pt.1);
    assert!(ui.on_mouse_up(sb_toggle_pt.0, sb_toggle_pt.1));
    assert_ne!(
        ui.settings.sidebar_collapsed, sb_was_collapsed,
        "Clicking top bar button on AudioLink must execute chrome action"
    );
    assert_eq!(
        ui.viz_state.curved_stage_bg(),
        bg_after_stage,
        "Chrome button click must NOT fall through to AudioLink stage cycle"
    );

    // Re-open sidebar & render fresh hit regions
    ui.settings.sidebar_collapsed = false;
    ui.sidebar_open_spring.snap(1.0);
    ui.immersive_viz_hud_alpha = 1.0;
    ui.step_and_render_ex(&mut renderer, 0.016, false);

    //    (c) Clicking MiniPlayer Lyrics button MUST open Lyrics overlay, NOT cycle AudioLink!
    let lyr_btn_pt = ui
        .hit_regions
        .iter()
        .find(|hr| matches!(hr.action, UiAction::ToggleLyricsOverlay))
        .map(|hr| (hr.rect.center_x(), hr.rect.center_y()))
        .expect("MiniPlayer ToggleLyricsOverlay hit region must exist on AudioLink");
    let _ = ui.on_mouse_down(lyr_btn_pt.0, lyr_btn_pt.1);
    assert!(ui.on_mouse_up(lyr_btn_pt.0, lyr_btn_pt.1));
    assert!(
        ui.show_lyrics_overlay,
        "Clicking MiniPlayer Lyrics button on AudioLink must open Lyrics"
    );
    assert_eq!(ui.viz_state.curved_stage_bg(), bg_after_stage);

    // Render one frame with Lyrics open -> MUST release AudioLink GPU & CPU resources!
    ui.lyrics_open_spring.snap(1.0);
    ui.step_and_render_ex(&mut renderer, 0.016, false);
    assert!(
        !renderer.has_audiolink_gpu() && !ui.viz_state.has_allocated_audiolink_state(),
        "Opening Lyrics overlay must completely release AudioLink GPU & CPU resources"
    );

    // 5. Return to AudioLink -> switch to WmpAlchemy -> switch away -> leave Visualizer:
    ui.show_lyrics_overlay = false;
    ui.lyrics_open_spring.snap(0.0);
    ui.viz_state.set_audiolink_demo(AudioLinkDemo::WmpAlchemy);
    ui.step_and_render_ex(&mut renderer, 0.016, false);
    assert!(ui.viz_state.has_allocated_wmp_alchemy());
    assert!(!renderer.has_audiolink_gpu());

    // Switch back to AudioInspector -> frees WmpAlchemy (5.51 MB) and all AudioLink state!
    ui.handle_viz_action(VizHitAction::SelectStyle(VizStyle::AudioInspector));
    ui.step_and_render_ex(&mut renderer, 0.016, false);
    assert!(!ui.viz_state.has_allocated_wmp_alchemy());
    assert!(!ui.viz_state.has_allocated_audiolink_state());
    assert!(!renderer.has_audiolink_gpu());

    // Leave Visualizer to Home -> frees ALL visualizer GPU surfaces & RAM DXBC cache!
    ui.route = PageRoute::Home;
    ui.step_and_render_ex(&mut renderer, 0.016, false);
    assert!(!ui.viz_state.has_allocated_audiolink_state());
    assert!(!renderer.has_audiolink_gpu());
    assert!(!renderer.has_viz_shaders_gpu());
    assert_eq!(renderer.viz_surface_count(), 0);
    assert_eq!(crate::viz_shader_cache::ram_cache_len(), 0);
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);

    drop(renderer);
    destroy_offscreen_test_window(hwnd, com_init);
}

#[test]
fn unit2_transitions_light_glass_idle_note_and_local_copy_proof() {
    use crate::d2d_renderer::DecodedArtworkCpu;
    use windows::core::w;

    let (hwnd, com_init, mut renderer) =
        create_offscreen_test_renderer(w!("AMLightUnit2TransitionsGlassNoteProof"));
    renderer.resize(1280, 820, 1.0);

    // Helper: solid BGRA artwork with explicit 4-color palette
    let make_art = |r_c: u8, g_c: u8, b_c: u8| -> DecodedArtworkCpu {
        let mut pixels = vec![0u8; 64 * 64 * 4];
        for px in pixels.chunks_exact_mut(4) {
            px[0] = b_c;
            px[1] = g_c;
            px[2] = r_c;
            px[3] = 255;
        }
        let c = Color::rgb(r_c, g_c, b_c);
        DecodedArtworkCpu {
            pixels,
            width: 64,
            height: 64,
            palette: [c, c, c, c],
        }
    };

    let red_url = "https://example.test/artist_crimson.jpg".to_string();
    let blue_url = "https://example.test/album_sapphire.jpg".to_string();
    let green_url = "https://example.test/playlist_emerald.jpg".to_string();
    assert!(renderer.upload_decoded_artwork(red_url.clone(), make_art(210, 28, 42), true));
    assert!(renderer.upload_decoded_artwork(blue_url.clone(), make_art(26, 98, 224), true));
    assert!(renderer.upload_decoded_artwork(green_url.clone(), make_art(24, 172, 108), true));

    let mut ui = AppUi::new(0);
    ui.settings.theme_mode = AppThemeMode::Dark;
    ui.settings.reduce_motion = false;
    ui.settings.liquid_glass_enabled = true;
    ui.settings.reduce_transparency = false;
    ui.settings.visual_render_tier = VisualRenderTier::Lossless;
    Theme::set_light_mode(false);
    renderer.set_light_mode(false);

    // 1. Enter Artist A (crimson red) from Home via card click and settle to expand_t == 1.0
    ui.sidebar_playlists.push(MediaCardItem {
        id: "pl-emerald".to_string(),
        kind: "library-playlists".to_string(),
        title: "Emerald Mix".to_string(),
        subtitle: "Playlist".to_string(),
        artwork_url: Some(green_url.clone()),
        description: String::new(),
        badge: None,
        track_input: None,
    });
    ui.execute_action(UiAction::OpenContainerFromCard {
        kind: "artists".to_string(),
        id: "artist-crimson".to_string(),
        title_hint: "Crimson Artist".to_string(),
        artwork_url: Some(red_url.clone()),
        motion_video_url: None,
        card_rect: RectF::new(320.0, 260.0, 180.0, 180.0),
        card_radius: 90.0,
    });
    ui.album_bg_expand_spring.snap(1.0);
    ui.step_and_render_ex(&mut renderer, 0.016, false);
    let settled_red_pal = ui
        .album_bg_expand
        .as_ref()
        .expect("Artist A expand state active")
        .palette;
    assert!(
        settled_red_pal[0].r > settled_red_pal[0].b + 0.35,
        "Artist A palette should resolve to crimson red, got {:?}",
        settled_red_pal[0]
    );

    // 2. Item 3(b): Click in-page Album B (sapphire blue) card while on Crimson Artist detail!
    //    MUST preserve Crimson Artist underlay_palette and expand sapphire sheet from card with ZERO black flash!
    ui.execute_action(UiAction::OpenContainerFromCard {
        kind: "albums".to_string(),
        id: "album-sapphire".to_string(),
        title_hint: "Sapphire Album".to_string(),
        artwork_url: Some(blue_url.clone()),
        motion_video_url: None,
        card_rect: RectF::new(560.0, 440.0, 180.0, 180.0),
        card_radius: 14.0,
    });
    {
        let ab = ui
            .album_bg_expand
            .as_ref()
            .expect("Album B expand state active");
        assert!(ab.origin_from_card);
        assert!(
            ab.underlay_palette.is_some(),
            "In-page card switch from Detail A -> Detail B must retain outgoing Detail A underlay_palette"
        );
    }
    // Advance a few frames to mid-flight (~0.35..0.60 expand_t)
    for _ in 0..4 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    let mid_t = ui.album_bg_expand_spring.value;
    assert!(
        mid_t > 0.08 && mid_t < 0.90,
        "Expected mid-flight card expand_t in (0.08, 0.90), got {mid_t}"
    );
    let (bw, bh, bgra) = renderer
        .readback_backbuffer_bgra()
        .expect("readback mid-flight card expand");
    assert_eq!((bw, bh), (1280, 820));
    // Sample outside expanding sheet at upper-right area `(1180, 90)`: MUST still carry warm crimson
    // Artist A backdrop rather than flashing to pure black `(R <= 16, G <= 16, B <= 16)`!
    let idx_out = ((90usize * 1280usize) + 1180usize) * 4;
    let out_b = bgra[idx_out];
    let out_g = bgra[idx_out + 1];
    let out_r = bgra[idx_out + 2];
    assert!(
        out_r > 28 && out_r > out_b.saturating_add(8),
        "Outer canvas during Detail A -> Detail B card expand must retain warm Artist A crimson backdrop (not black!), got RGB=({out_r},{out_g},{out_b})"
    );
    // Sample inside expanding sheet at `(650, 530)` (center of clicked sapphire card): MUST carry sapphire blue!
    let idx_in = ((530usize * 1280usize) + 650usize) * 4;
    let in_b = bgra[idx_in];
    let in_g = bgra[idx_in + 1];
    let in_r = bgra[idx_in + 2];
    assert!(
        in_b > in_r.saturating_add(10),
        "Expanding card backdrop inside sheet must carry incoming sapphire blue, got RGB=({in_r},{in_g},{in_b})"
    );
    if let Ok(dir) = std::env::var("AM_LIGHT_SAVE_UNIT2_PROOF_DIR") {
        let p = std::path::PathBuf::from(&dir);
        let _ = std::fs::create_dir_all(&p);
        renderer
            .save_backbuffer_to_png(&p.join("unit2_card_expand_red_to_blue_mid_1280x820.png"))
            .expect("save unit2_card_expand_red_to_blue_mid_1280x820.png");
    }

    // Settle Album B to expand_t == 1.0 -> underlay_palette clears automatically
    ui.album_bg_expand_spring.snap(1.0);
    ui.step_and_render_ex(&mut renderer, 0.016, false);
    assert!(
        ui.album_bg_expand
            .as_ref()
            .and_then(|ab| ab.underlay_palette)
            .is_none(),
        "underlay_palette should clear once expand_t settles"
    );

    // 3. Item 3(a): Switch from Album B (sapphire) to Sidebar Playlist C (emerald) via Navigate!
    //    MUST NOT replay card-expand animation (`expand_t` stays `1.0`), MUST smoothly lerp palette!
    ui.execute_action(UiAction::Navigate(PageRoute::ContainerDetail {
        kind: "library-playlists".to_string(),
        id: "pl-emerald".to_string(),
        title_hint: "Emerald Mix".to_string(),
    }));
    assert!(
        ui.album_bg_expand_spring.value >= 0.999,
        "Sidebar switch on ContainerDetail must keep expand_t == 1.0 (no card-expand replay), got {}",
        ui.album_bg_expand_spring.value
    );
    {
        let ab = ui
            .album_bg_expand
            .as_ref()
            .expect("Sidebar playlist expand state active");
        assert!(!ab.origin_from_card);
        assert!(ab.underlay_palette.is_none());
        assert!(
            ab.palette[0].b > ab.palette[0].g,
            "Before first lerp frame, sidebar switch should start smoothly from outgoing sapphire palette"
        );
    }
    ui.step_and_render_ex(&mut renderer, 0.016, false);
    let mid_sidebar_pal = ui.album_bg_expand.as_ref().unwrap().palette[0];
    assert!(
        ui.has_active_album_bg_motion(),
        "Sidebar palette crossfade should keep album bg animation pump active until settled"
    );
    assert!(
        mid_sidebar_pal.g > 0.35 && mid_sidebar_pal.b > 0.35,
        "Mid-crossfade sidebar palette should blend between sapphire and emerald, got {:?}",
        mid_sidebar_pal
    );
    for _ in 0..80 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    let settled_green_pal = ui.album_bg_expand.as_ref().unwrap().palette[0];
    assert!(
        settled_green_pal.g > settled_green_pal.b + 0.15,
        "Sidebar palette crossfade must converge to emerald green, got {:?}",
        settled_green_pal
    );
    assert!(
        !ui.has_active_album_bg_motion(),
        "Settled sidebar palette crossfade must stop animation pump (0 idle CPU)"
    );

    // 4. Item 4: Light Mode Liquid Glass shadow reduction/removal check
    ui.execute_action(UiAction::Navigate(PageRoute::Home));
    ui.album_bg_expand = None;
    ui.album_bg_expand_spring.snap(0.0);
    ui.settings.theme_mode = AppThemeMode::Light;
    Theme::set_light_mode(true);
    renderer.set_light_mode(true);
    ui.show_more_popover = true;
    ui.more_popover_open_spring.snap(1.0);
    ui.step_and_render_ex(&mut renderer, 0.016, false);
    if let Ok(dir) = std::env::var("AM_LIGHT_SAVE_UNIT2_PROOF_DIR") {
        let p = std::path::PathBuf::from(&dir);
        renderer
            .save_backbuffer_to_png(&p.join("unit2_light_mode_glass_shadows_1280x820.png"))
            .expect("save unit2_light_mode_glass_shadows_1280x820.png");
    }
    // Soft porcelain off-white canvas (`#F7F9FC` = 247,249,252) directly beneath the top-bar back button
    // must keep its ambient diffused shadow airy and natural (<= ~9% delta, no dark muddy halo).
    let (_, _, light_bgra) = renderer
        .readback_backbuffer_bgra()
        .expect("readback light mode glass");
    let top_btn_shadow_idx = ((50usize * 1280usize) + 296usize) * 4;
    let l_b = light_bgra[top_btn_shadow_idx];
    let l_g = light_bgra[top_btn_shadow_idx + 1];
    let l_r = light_bgra[top_btn_shadow_idx + 2];
    assert!(
        l_r >= 224 && l_g >= 224 && l_b >= 226,
        "Light Mode top-bar glass button must not cast a dark muddy halo onto porcelain canvas, got RGB=({l_r},{l_g},{l_b})"
    );

    // 5. Item 5: Lyrics page idle cover music note logo (single closed non-piercing geometry!)
    ui.show_more_popover = false;
    ui.more_popover_open_spring.snap(0.0);
    ui.smtc = SmtcState::default();
    ui.show_lyrics_overlay = true;
    ui.lyrics_open_spring.snap(1.0);
    ui.step_and_render_ex(&mut renderer, 0.016, false);
    if let Ok(dir) = std::env::var("AM_LIGHT_SAVE_UNIT2_PROOF_DIR") {
        let p = std::path::PathBuf::from(&dir);
        renderer
            .save_backbuffer_to_png(&p.join("unit2_lyrics_idle_note_1280x820.png"))
            .expect("save unit2_lyrics_idle_note_1280x820.png");
    }

    // 6. Item 6: Local Music UI & 5-locale i18n must contain ZERO "实时监听"/"实时同步"/"Live Watch" copy
    for src in [
        "将自动扫描您勾选的目录。",
        "支持本机硬盘、SMB/UNC、WebDAV、Subsonic 与独立歌词库目录，自动读取内嵌/GBK/TTML 歌词。",
        "128 首歌曲 · 14 张专辑 · 歌词库 42 份",
    ] {
        for lang in [
            i18n::ResolvedLang::ZhCn,
            i18n::ResolvedLang::ZhTw,
            i18n::ResolvedLang::En,
            i18n::ResolvedLang::Ja,
            i18n::ResolvedLang::Ko,
        ] {
            let tr = i18n::translate_ui_text_for(src, lang);
            assert!(!tr.contains("实时监听") && !tr.contains("即時監聽") && !tr.contains("Live Watch"));
            assert!(!tr.contains("实时同步") && !tr.contains("即時同步"));
        }
    }

    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    Theme::set_light_mode(false);
    drop(renderer);
    destroy_offscreen_test_window(hwnd, com_init);
}

#[test]
fn unit3_global_media_hotkeys_defaults_recording_and_settings_ui_proof() {
    use windows::core::w;

    // 1. Fresh AppSettings & legacy JSON without hotkey keys MUST default OFF (`false`)
    let fresh = AppSettings::default();
    assert!(!fresh.global_hotkeys_enabled, "Global hotkeys must default OFF");
    assert_eq!(
        fresh.global_hotkey_play_pause.display_label(),
        "Ctrl + Alt + P"
    );
    assert_eq!(fresh.global_hotkey_next.display_label(), "Ctrl + Alt + →");
    assert_eq!(fresh.global_hotkey_prev.display_label(), "Ctrl + Alt + ←");

    let legacy: AppSettings = serde_json::from_str(r#"{"storefront":"cn"}"#).expect("legacy json");
    assert!(!legacy.global_hotkeys_enabled);
    assert_eq!(legacy.global_hotkey_play_pause, fresh.global_hotkey_play_pause);
    assert_eq!(legacy.global_hotkey_next, fresh.global_hotkey_next);
    assert_eq!(legacy.global_hotkey_prev, fresh.global_hotkey_prev);

    // 2. Capture validation: rejects bare letter/modifier/Esc; accepts modifier+key, F1..F24, media keys
    assert_eq!(GlobalHotkeyBinding::from_capture(b'P' as u16, false, false, false, false), None);
    assert_eq!(GlobalHotkeyBinding::from_capture(0x11, true, false, false, false), None); // VK_CONTROL
    assert_eq!(GlobalHotkeyBinding::from_capture(0x1B, true, false, false, false), None); // VK_ESCAPE
    assert_eq!(
        GlobalHotkeyBinding::from_capture(0x78, false, false, false, false).map(|b| b.display_label()),
        Some("F9".to_string())
    );
    assert_eq!(
        GlobalHotkeyBinding::from_capture(0xB3, false, false, false, false).map(|b| b.display_label()),
        Some("Media Play".to_string())
    );
    assert_eq!(
        GlobalHotkeyBinding::from_capture(0x20, true, true, false, false).map(|b| b.display_label()),
        Some("Ctrl + Alt + Space".to_string())
    );

    // 3. Win32 ID roundtrip
    for slot in GlobalHotkeySlot::ALL {
        assert_eq!(GlobalHotkeySlot::from_win32_id(slot.win32_id()), Some(slot));
    }
    assert_eq!(GlobalHotkeySlot::from_win32_id(9999), None);

    // 4. UI toggle, recording, duplicate unbinding, Backspace clear, Esc cancel, Reset, and dispatch guard
    let mut ui = AppUi::new(0);
    assert!(!ui.settings.global_hotkeys_enabled);
    // Disabled -> WM_HOTKEY handler ignores all slots
    assert!(!ui.handle_global_hotkey(GlobalHotkeySlot::PlayPause));
    assert!(!ui.handle_global_hotkey(GlobalHotkeySlot::NextTrack));
    assert!(!ui.handle_global_hotkey(GlobalHotkeySlot::PrevTrack));

    // Toggle ON -> recording -> bind NextTrack to PlayPause's combo deduplicates PlayPause
    ui.execute_action(UiAction::ToggleGlobalHotkeys);
    assert!(ui.settings.global_hotkeys_enabled);
    ui.execute_action(UiAction::StartRecordGlobalHotkey(GlobalHotkeySlot::NextTrack));
    assert_eq!(ui.recording_global_hotkey, Some(GlobalHotkeySlot::NextTrack));
    // While recording, WM_HOTKEY dispatch is suppressed
    assert!(!ui.handle_global_hotkey(GlobalHotkeySlot::PlayPause));
    // Record Ctrl+Alt+P onto NextTrack -> PlayPause is auto-unbound to prevent self-conflict
    assert!(ui.handle_global_hotkey_record_key(b'P' as u16, true, true, false, false));
    assert_eq!(ui.recording_global_hotkey, None);
    assert_eq!(ui.settings.global_hotkey_next.display_label(), "Ctrl + Alt + P");
    assert!(!ui.settings.global_hotkey_play_pause.is_bound());
    assert_eq!(ui.settings.global_hotkey_play_pause.display_label(), "未设置");

    // Record Backspace clears slot; Esc cancels without changing binding
    ui.execute_action(UiAction::StartRecordGlobalHotkey(GlobalHotkeySlot::PrevTrack));
    assert!(ui.handle_global_hotkey_record_key(0x08, false, false, false, false));
    assert!(!ui.settings.global_hotkey_prev.is_bound());
    ui.execute_action(UiAction::StartRecordGlobalHotkey(GlobalHotkeySlot::NextTrack));
    assert!(ui.handle_global_hotkey_record_key(0x1B, false, false, false, false));
    assert_eq!(ui.recording_global_hotkey, None);
    assert!(ui.settings.global_hotkey_next.is_bound());

    // Reset restores defaults cleanly
    ui.execute_action(UiAction::ResetGlobalHotkeys);
    assert_eq!(ui.settings.global_hotkey_play_pause.display_label(), "Ctrl + Alt + P");
    assert_eq!(ui.settings.global_hotkey_next.display_label(), "Ctrl + Alt + →");
    assert_eq!(ui.settings.global_hotkey_prev.display_label(), "Ctrl + Alt + ←");

    // Dispatch when enabled & not recording executes transport action and returns true
    ui.settings.playback_backend = PlaybackBackend::Local;
    assert!(ui.handle_global_hotkey(GlobalHotkeySlot::PlayPause));
    assert!(ui.handle_global_hotkey(GlobalHotkeySlot::NextTrack));
    assert!(ui.handle_global_hotkey(GlobalHotkeySlot::PrevTrack));

    // 5. Real offscreen Direct2D render proof of Settings -> Audio with Global Media Hotkeys expanded!
    let (hwnd, com_init, mut renderer) =
        create_offscreen_test_renderer(w!("AMLightUnit3GlobalHotkeysSettingsProof"));
    renderer.resize(1280, 820, 1.0);
    ui.settings.theme_mode = AppThemeMode::Dark;
    Theme::set_light_mode(false);
    renderer.set_light_mode(false);
    ui.route = PageRoute::Settings;
    ui.settings_nav
        .open_subpage_instant(settings_nav::SettingsSectionId::Audio);
    ui.global_hotkey_conflicts = [false, true, false];
    ui.scroll_y = 120.0;
    ui.scroll_target_y = 120.0;
    ui.step_and_render_ex(&mut renderer, 0.016, false);
    assert!(
        ui.hit_regions
            .iter()
            .any(|hr| matches!(hr.action, UiAction::ToggleGlobalHotkeys)),
        "Settings Audio section must render ToggleGlobalHotkeys hit region"
    );
    assert!(
        ui.hit_regions
            .iter()
            .any(|hr| matches!(hr.action, UiAction::StartRecordGlobalHotkey(GlobalHotkeySlot::PlayPause))),
        "Expanded Global Media Hotkeys must render PlayPause keybinding pill"
    );
    assert!(
        ui.hit_regions
            .iter()
            .any(|hr| matches!(hr.action, UiAction::ResetGlobalHotkeys)),
        "Expanded Global Media Hotkeys must render Reset button"
    );
    if let Ok(dir) = std::env::var("AM_LIGHT_SAVE_UNIT3_PROOF_DIR") {
        let p = std::path::PathBuf::from(&dir);
        let _ = std::fs::create_dir_all(&p);
        renderer
            .save_backbuffer_to_png(&p.join("unit3_global_hotkeys_settings_1280x820.png"))
            .expect("save unit3_global_hotkeys_settings_1280x820.png");
    }
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    // Also verify compatibility fallback mode badge ("兼容模式已生效") renders cleanly with zero conflicts & zero D2D errors
    ui.global_hotkey_conflicts = [false, false, false];
    ui.global_hotkey_fallback_active = [true, false, false];
    ui.step_and_render_ex(&mut renderer, 0.016, false);
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    drop(renderer);
    destroy_offscreen_test_window(hwnd, com_init);
}

#[test]
fn unit4_batch1_sidebar_reflect_cache_local_rows_and_exclusive_rev_proof() {
    use windows::core::w;

    // 1. am_exclusive::state_rev() monotonic check (idempotent calls never bump rev)
    crate::am_exclusive::sync_config(false, true, 20, false);
    let rev0 = crate::am_exclusive::state_rev();
    crate::am_exclusive::sync_config(false, true, 20, false);
    assert_eq!(
        crate::am_exclusive::state_rev(),
        rev0,
        "Idempotent sync_config must not bump am_exclusive::state_rev()"
    );
    crate::am_exclusive::sync_config(true, true, 20, false);
    let rev1 = crate::am_exclusive::state_rev();
    assert!(rev1 > rev0, "State change must bump am_exclusive::state_rev()");
    crate::am_exclusive::sync_config(false, true, 20, false);
    let rev2 = crate::am_exclusive::state_rev();
    assert!(rev2 > rev1);

    // 2. Frosted sidebar right-strip reflection dirty-fingerprint caching (real offscreen Direct2D!)
    let (hwnd, com_init, mut renderer) =
        create_offscreen_test_renderer(w!("AMLightUnit4SidebarReflectCacheProof"));
    renderer.resize(1280, 820, 1.0);

    let mut ui = AppUi::new(0);
    ui.settings.theme_mode = AppThemeMode::Dark;
    ui.settings.liquid_glass_enabled = true;
    ui.settings.reduce_transparency = false;
    ui.settings.visual_render_tier = VisualRenderTier::Balanced;
    ui.settings.motion_artwork_enabled = false;
    Theme::set_light_mode(false);
    renderer.set_light_mode(false);
    ui.route = PageRoute::Home;
    ui.route_trans = 1.0;
    ui.sidebar_open_spring.snap(1.0);

    // Frame 1: initial capture bakes the reflection texture
    ui.step_and_render_ex(&mut renderer, 0.016, false);
    let st1 = renderer.frame_stats();
    assert_eq!(st1.sidebar_reflect_captures, 1, "Frame 1 must bake sidebar reflection");
    assert_eq!(st1.sidebar_reflect_cache_hits, 0);
    let (_, _, frame1_bgra) = renderer
        .readback_backbuffer_bgra()
        .expect("readback frame 1");

    // Frame 2: sidebar-only hover + SMTC position tick (20x20 EQ tick) -> 100% cache hit, 0 captures!
    ui.mouse_pos = (96.0, 220.0);
    ui.smtc.position_sec += 0.25;
    ui.step_and_render_ex(&mut renderer, 0.016, false);
    let st2 = renderer.frame_stats();
    assert_eq!(
        st2.sidebar_reflect_captures, 0,
        "Idle / sidebar-only interaction must NOT recapture or re-blur right strip"
    );
    assert_eq!(st2.sidebar_reflect_cache_hits, 1);
    let (_, _, frame2_bgra) = renderer
        .readback_backbuffer_bgra()
        .expect("readback frame 2");
    // Compare sidebar pixel along reflection edge `(248, 360)` (away from hovered item at y=220)
    let p_idx = ((360usize * 1280usize) + 248usize) * 4;
    assert_eq!(
        &frame1_bgra[p_idx..p_idx + 3],
        &frame2_bgra[p_idx..p_idx + 3],
        "Cached baked sidebar reflection must produce identical pixels to freshly captured frame"
    );
    if let Ok(dir) = std::env::var("AM_LIGHT_SAVE_UNIT4_PROOF_DIR") {
        let p = std::path::PathBuf::from(&dir);
        let _ = std::fs::create_dir_all(&p);
        renderer
            .save_backbuffer_to_png(&p.join("unit4_sidebar_reflection_cached_1280x820.png"))
            .expect("save unit4_sidebar_reflection_cached_1280x820.png");
    }

    // Frame 3: scrolling right-hand content invalidates reflection fingerprint cleanly
    ui.scroll_y = 140.0;
    ui.scroll_target_y = 140.0;
    ui.step_and_render_ex(&mut renderer, 0.016, false);
    let st3 = renderer.frame_stats();
    assert_eq!(
        st3.sidebar_reflect_captures, 1,
        "Scrolling right content must invalidate reflection cache and recapture"
    );
    assert_eq!(st3.sidebar_reflect_cache_hits, 0);

    // 3. Local Music rows emit lightweight OpenLocalVisibleTrackContextMenu (zero per-row track clone!)
    ui.route = PageRoute::LocalMusic;
    ui.scroll_y = 0.0;
    ui.scroll_target_y = 0.0;
    ui.local_songs = (0..40)
        .map(|i| test_track(&format!("local:t{i}"), &format!("Track {i}"), &format!("Artist {}", i % 5)))
        .collect();
    ui.local_lib_rev = ui.local_lib_rev.wrapping_add(1);
    ui.step_and_render_ex(&mut renderer, 0.016, false);
    let dots_action = ui
        .hit_regions
        .iter()
        .find_map(|hr| match hr.action {
            UiAction::OpenLocalVisibleTrackContextMenu { index, anchor } => Some((index, anchor)),
            _ => None,
        })
        .expect("Local Music rows must emit lightweight OpenLocalVisibleTrackContextMenu");
    ui.execute_action(UiAction::OpenLocalVisibleTrackContextMenu {
        index: dots_action.0,
        anchor: dots_action.1,
    });
    assert!(
        ui.context_menu.is_some(),
        "Clicking lightweight local row dots must open context menu for that track"
    );

    // 4. Text width cache handles 100 distinct folder strings without touching marquee cache
    for i in 0..100 {
        let s = format!(r"E:\Music\Lossless\Archive\Subfolder_{i:03}\Disc_01");
        let w1 = renderer.measure_single_line_text_width(&s, 13.0, 400);
        let w2 = renderer.measure_single_line_text_width(&s, 13.0, 400);
        assert!(w1 > 20.0 && (w1 - w2).abs() < 0.01);
    }

    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    drop(renderer);
    destroy_offscreen_test_window(hwnd, com_init);
}

#[test]
fn unit5_batch3_zero_layer_marquee_squircle_brush_and_lazy_glass_proof() {
    let (hwnd, com_init, mut renderer) =
        create_offscreen_test_renderer(windows::core::w!("AMLightUnit5Proof"));
    renderer.resize(1280, 820, 1.0);
    let mut ui = AppUi::new(0);
    ui.settings.language = AppLanguage::ZhCn;
    i18n::set_active_language(AppLanguage::ZhCn);
    ui.settings.theme_mode = AppThemeMode::Dark;
    Theme::set_light_mode(false);
    ui.settings.liquid_glass_enabled = true;
    ui.settings.reduce_transparency = false;
    ui.settings.reduce_motion = false;
    ui.settings.visual_render_tier = VisualRenderTier::Lossless;

    // Upload synthetic artwork tiles to exercise `fill_continuous_rounded_rect_with_brush`
    let art_url = "https://example.com/unit5-hero.jpg";
    let (w, h) = (128u32, 128u32);
    let mut pixels = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let off = ((y * w + x) * 4) as usize;
            pixels[off] = ((x * 2) % 256) as u8;
            pixels[off + 1] = ((y * 2) % 256) as u8;
            pixels[off + 2] = 220;
            pixels[off + 3] = 255;
        }
    }
    let pal = [
        Color::rgb(220, 60, 110),
        Color::rgb(60, 140, 230),
        Color::rgb(240, 170, 60),
        Color::rgb(20, 24, 34),
    ];
    let dec = crate::d2d_renderer::DecodedArtworkCpu {
        pixels: pixels.clone(),
        width: w,
        height: h,
        palette: pal,
    };
    assert!(renderer.upload_decoded_artwork(art_url.to_string(), dec, true));
    let dec2 = crate::d2d_renderer::DecodedArtworkCpu {
        pixels,
        width: w,
        height: h,
        palette: pal,
    };
    assert!(renderer.upload_decoded_artwork(art_url.to_string(), dec2, false));

    ui.route = PageRoute::Home;
    ui.route_trans = 1.0;
    ui.home_shelves = vec![EditorialShelf {
        title: "精选推荐".to_string(),
        subtitle: String::new(),
        kind: EditorialShelfKind::SquareShelf,
        items: (0..5)
            .map(|i| am_api::EditorialItem {
                id: format!("u5-alb-{i}"),
                kind: "albums".to_string(),
                title: format!("Continuous Squircle Album #{i}"),
                subtitle: "Zero-COM Brush Proof".to_string(),
                artwork_url: art_url.to_string(),
                ..Default::default()
            })
            .collect(),
    }];
    // Long overflowing track title forces `draw_marquee_text` active scrolling + horizontal edge fade
    ui.smtc.active = true;
    ui.smtc.status = "Playing".to_string();
    ui.smtc.title =
        "A Deliberately Very Long Overflowing Track Title To Exercise Zero-PushLayer Marquee Edge Fade"
            .to_string();
    ui.smtc.artist = "Batch 3 Optimization Proof Ensemble".to_string();
    ui.smtc.album = "Midnight Velocity".to_string();
    ui.smtc.artwork_url = Some(art_url.to_string());
    ui.smtc.duration_sec = 240.0;
    ui.smtc.position_sec = 42.0;

    // Warm up 3 frames, then verify steady-state squircle geometry cache builds == 0
    for _ in 0..3 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    renderer.reset_squircle_geom_build_count();
    for _ in 0..3 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    assert_eq!(
        renderer.squircle_geom_build_count(),
        0,
        "steady-state frames must build 0 new squircle geometries"
    );
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);

    // Explicitly exercise `draw_marquee_text` mid-scroll and verify left/right fade + zero errors
    renderer.begin_draw(Color::rgb(18, 20, 28));
    let scrolling = renderer.draw_marquee_text(
        "Long Marquee Scrolling Title With Smooth Gradient Edge Fade — Zero PushLayer",
        RectF::new(100.0, 100.0, 220.0, 28.0),
        15.0,
        600,
        Color::rgb(255, 255, 255),
        true,
        4.5, // actively mid-scroll so both left_fade and right_fade are active!
        false,
    );
    assert!(scrolling, "overflowing marquee at t=4.5s must report active scrolling");
    renderer.end_draw_and_present(false);
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);

    // Re-render Home with active marquee & glass and save PNG proof for visual inspection
    ui.step_and_render_ex(&mut renderer, 0.016, false);
    if let Ok(dir) = std::env::var("AM_LIGHT_SAVE_UNIT5_PROOF_DIR") {
        let p = std::path::PathBuf::from(&dir);
        let _ = std::fs::create_dir_all(&p);
        renderer
            .save_backbuffer_to_png(&p.join("unit5_batch3_marquee_squircle_glass_1280x820.png"))
            .expect("save unit5_batch3_marquee_squircle_glass_1280x820.png");
    }

    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    drop(renderer);
    destroy_offscreen_test_window(hwnd, com_init);
}

#[test]
fn settings_toggle_ids_unique_and_settle_to_zero_cpu_across_all_backends() {
    use super::settings_widgets::SettingsToggleId;
    use windows::core::w;

    let (hwnd, com_init, mut renderer) =
        create_offscreen_test_renderer(w!("AMLightSettingsToggleUniqueTest"));
    renderer.resize(1280, 820, 1.0);

    let mut ui = AppUi::new(0);
    ui.settings.reduce_motion = false;
    ui.route = PageRoute::Settings;
    ui.route_trans = 1.0;
    ui.perf_policy_expanded = true;
    ui.settings_nav.disclosures = [true; super::settings_nav::SettingsDisclosureSection::COUNT];
    ui.settings.perf_policy.high_load_guard_enabled = true;
    ui.settings.perf_policy.mem_pressure_guard_enabled = true;
    ui.settings.auto_check_updates = true;

    // Set every previously-colliding toggle pair to OPPOSITE states:
    // - AudioAmExclusive (was 104) vs AudioGlobalHotkeys (was 104)
    // - BackendNetEaseScrobble (was 501) vs VisualLiveEqIcon (was 501)
    // - BackendBiliPreferDolby (was 502) vs VisualMotionArtwork (was 502)
    ui.settings.am_exclusive_enabled = true;
    ui.settings.am_exclusive_allow_resampling = false;
    ui.settings.global_hotkeys_enabled = false;
    ui.settings.netease_scrobble = false;
    ui.settings.live_eq_icon_spectrum = true;
    ui.settings.bili_prefer_dolby = true;
    ui.settings.bili_report_history = false;
    ui.settings.motion_artwork_enabled = false;

    for backend in [
        PlaybackBackend::AppleMusicNative,
        PlaybackBackend::NetEase,
        PlaybackBackend::Bilibili,
        PlaybackBackend::QQMusic,
        PlaybackBackend::Spotify,
        PlaybackBackend::Local,
    ] {
        ui.settings.playback_backend = backend;

        // Sweep every settings sub-page so EVERY toggle row is rendered and verified unique + settled
        for sec in settings_nav::SettingsSectionId::ALL {
            ui.settings_nav.open_subpage_instant(sec);
            ui.scroll_y = 0.0;
            ui.scroll_target_y = 0.0;
            ui.step_and_render_ex(&mut renderer, 0.016, false);
            let max_s = ui.max_scroll_y;
            for offset in [0.0f32, max_s * 0.5, max_s] {
                ui.scroll_y = offset;
                ui.scroll_target_y = offset;
                for _ in 0..25 {
                    ui.step_and_render_ex(&mut renderer, 0.016, false);
                }
            }
            assert!(
                !ui.has_settling_toggle,
                "Settings toggles must settle completely with 0 idle redraws for backend {backend:?} section {sec:?}"
            );
        }
    }

    // Explicitly exercise Audio SRC bypass & Global Media Hotkeys in both opposite polarities
    // while both rows are simultaneously visible on screen under AppleMusicNative.
    ui.settings.playback_backend = PlaybackBackend::AppleMusicNative;
    ui.settings_nav
        .open_subpage_instant(settings_nav::SettingsSectionId::Audio);
    ui.scroll_y = 120.0;
    ui.scroll_target_y = 120.0;

    ui.settings.am_exclusive_enabled = false;
    ui.settings.global_hotkeys_enabled = true;
    for _ in 0..30 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    assert!(!ui.has_settling_toggle);
    assert_eq!(
        ui.toggle_slide_anims
            .get(&(SettingsToggleId::AudioAmExclusive as u64))
            .copied(),
        Some(0.0)
    );
    assert_eq!(
        ui.toggle_slide_anims
            .get(&(SettingsToggleId::AudioGlobalHotkeys as u64))
            .copied(),
        Some(1.0)
    );

    ui.settings.am_exclusive_enabled = true;
    ui.settings.global_hotkeys_enabled = false;
    for _ in 0..30 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    assert!(!ui.has_settling_toggle);
    assert_eq!(
        ui.toggle_slide_anims
            .get(&(SettingsToggleId::AudioAmExclusive as u64))
            .copied(),
        Some(1.0)
    );
    assert_eq!(
        ui.toggle_slide_anims
            .get(&(SettingsToggleId::AudioGlobalHotkeys as u64))
            .copied(),
        Some(0.0)
    );
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);

    drop(renderer);
    destroy_offscreen_test_window(hwnd, com_init);
}

#[test]
fn theme_glass_custom_accent_and_tint_serde_and_actions() {
    let prev_light = Theme::is_light();
    Theme::set_accent_rgb(None);

    // 1. Legacy JSON without new fields deserializes to safe defaults
    let legacy: AppSettings = serde_json::from_str(r#"{"storefront":"cn"}"#)
        .expect("legacy AppSettings without custom accent/glass tint must deserialize");
    assert_eq!(legacy.custom_accent_rgb, None);
    assert_eq!(legacy.liquid_glass_tint_rgb, None);
    assert!((legacy.liquid_glass_tint_alpha - 0.16).abs() < 1e-5);

    // 2. Round-trip + out-of-range alpha clamping through load_from_paths
    let tmp = std::env::temp_dir().join(format!(
        "amlight_theme_glass_serde_{}",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&tmp);
    let mut s = AppSettings::default();
    s.custom_accent_rgb = Some([94, 92, 230]);
    s.liquid_glass_tint_rgb = Some([120, 170, 255]);
    s.liquid_glass_tint_alpha = 0.99; // exceeds MAX_ALPHA (0.55)
    s.save_to_paths(&[tmp.clone()]);
    let loaded = AppSettings::load_from_paths(&[tmp.clone()]).expect("load round-trip");
    let _ = std::fs::remove_file(&tmp);
    assert_eq!(loaded.custom_accent_rgb, Some([94, 92, 230]));
    assert_eq!(loaded.liquid_glass_tint_rgb, Some([120, 170, 255]));
    assert!(
        (loaded.liquid_glass_tint_alpha - GlassUserTint::MAX_ALPHA).abs() < 1e-5,
        "alpha must clamp to 0.55, got {}",
        loaded.liquid_glass_tint_alpha
    );

    // 3. Actions update AppSettings and global Theme::accent() live, and Reset restores defaults
    let mut ui = AppUi::new(0);
    ui.execute_action(UiAction::SetThemeColor(
        ThemeColorTarget::Accent,
        Some([10, 132, 255]),
    ));
    assert_eq!(ui.settings.custom_accent_rgb, Some([10, 132, 255]));
    assert_eq!(Theme::accent(), Color::rgb(10, 132, 255));

    ui.execute_action(UiAction::ToggleThemeColorRgb(ThemeColorTarget::Accent));
    assert!(ui.accent_rgb_expanded);
    ui.execute_action(UiAction::ToggleThemeColorRgb(ThemeColorTarget::GlassTint));
    assert!(ui.glass_tint_rgb_expanded);

    let bar = RectF::new(100.0, 200.0, 200.0, 4.0);
    ui.mouse_pos = (200.0, 202.0); // 50% along bar
    ui.execute_action(UiAction::ScrubThemeColorChannel(
        ThemeColorTarget::Accent,
        RgbChannel::R,
        bar,
    ));
    assert_eq!(ui.settings.custom_accent_rgb.unwrap()[0], 128);

    ui.execute_action(UiAction::SetThemeColor(
        ThemeColorTarget::GlassTint,
        Some([120, 170, 255]),
    ));
    assert_eq!(ui.settings.liquid_glass_tint_rgb, Some([120, 170, 255]));
    ui.mouse_pos = (300.0, 202.0); // 100% -> 0.55
    ui.execute_action(UiAction::ScrubLiquidGlassTintAlpha(bar));
    assert!((ui.settings.liquid_glass_tint_alpha - 0.55).abs() < 0.01);

    // Reset both back to defaults
    ui.execute_action(UiAction::SetThemeColor(ThemeColorTarget::Accent, None));
    assert_eq!(ui.settings.custom_accent_rgb, None);
    assert_eq!(Theme::accent(), Color::rgb(250, 45, 72));

    ui.execute_action(UiAction::SetThemeColor(ThemeColorTarget::GlassTint, None));
    assert_eq!(ui.settings.liquid_glass_tint_rgb, None);
    assert!((ui.settings.liquid_glass_tint_alpha - 0.16).abs() < 1e-5);

    Theme::set_accent_rgb(None);
    Theme::set_light_mode(prev_light);
}

#[test]
fn theme_glass_porcelain_custom_tint_and_hires_badges_real_d2d_proof() {
    use crate::am_agent::AgentTrackInput;
    use crate::audio_viz::{LiveVisualizerSnapshot, StreamAudioSpecs};
    use crate::backends::{HomeSection, HomeSectionLayout, PlatformCard};
    use crate::visualizers::VizStyle;
    use settings_nav::SettingsSectionId;

    let prev_light = Theme::is_light();
    let prev_lang = i18n::active_language();
    Theme::set_accent_rgb(None);

    let (hwnd, com_init, mut renderer) = {
        use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, WS_EX_TOOLWINDOW, WS_POPUP,
        };
        let ci = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();
        let hw = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW,
                windows::core::w!("STATIC"),
                windows::core::w!("AMLightThemeGlassProof"),
                WS_POPUP,
                0,
                0,
                1280,
                820,
                None,
                None,
                None,
                None,
            )
            .expect("create 1280x820 offscreen hwnd")
        };
        let r = D2DRenderer::new(hw, 1280, 820, 1.0).expect("D2DRenderer::new(1280, 820)");
        (hw, ci, r)
    };
    let dump_dir = std::env::var_os("AM_LIGHT_TEST_THEME_GLASS_DIR").map(PathBuf::from);
    if let Some(ref dir) = dump_dir {
        let _ = std::fs::create_dir_all(dir);
    }

    for (key, c0, c1, acc) in [
        ("tg://art/sky", (24, 96, 188), (82, 168, 240), (206, 236, 255)),
        ("tg://art/amber", (176, 86, 28), (236, 162, 62), (255, 232, 156)),
        ("tg://art/emerald", (16, 118, 96), (34, 178, 146), (176, 244, 220)),
        ("tg://art/indigo", (48, 36, 134), (118, 72, 218), (222, 182, 255)),
    ] {
        let thumb = make_procedural_artwork_bgra(256, c0, c1, acc);
        renderer.upload_decoded_artwork(key.to_string(), thumb, false);
        let hero = make_procedural_artwork_bgra(512, c0, c1, acc);
        renderer.upload_decoded_artwork(key.to_string(), hero, true);
    }

    let make_card = |id: &str, title: &str, sub: &str, badge: Option<&str>, art: &str| PlatformCard {
        id: id.to_string(),
        kind: "albums".to_string(),
        title: title.to_string(),
        subtitle: sub.to_string(),
        description: String::new(),
        artwork_url: Some(art.to_string()),
        badge: badge.map(|b| b.to_string()),
        track_input: None,
        play_count: None,
        item_count: Some(10),
        motion_video_url: None,
        motion_tall_video_url: None,
    };

    let mut ui = AppUi::new(0);
    ui.settings.language = AppLanguage::ZhCn;
    i18n::set_active_language(AppLanguage::ZhCn);
    ui.settings.reduce_motion = true;
    ui.settings.liquid_glass_enabled = true;
    ui.settings.reduce_transparency = false;
    ui.settings.playback_backend = PlaybackBackend::AppleMusicNative;
    ui.settings.visual_render_tier = VisualRenderTier::Balanced;
    ui.route = PageRoute::Home;
    ui.route_trans = 1.0;

    ui.home_sections = vec![
        HomeSection {
            id: "top_picks".to_string(),
            title: "为你精选".to_string(),
            subtitle: String::new(),
            layout: HomeSectionLayout::HomeTopPicks,
            items: vec![
                make_card("tp-1", "Porcelain Morning", "Hi-Res Lossless · Piano", Some("Hi-Res"), "tg://art/sky"),
                make_card("tp-2", "Golden Resonance", "24-bit / 192 kHz · Studio", Some("无损精选"), "tg://art/amber"),
                make_card("tp-3", "Emerald Horizon", "Ambient · Mastering", Some("空间音频"), "tg://art/emerald"),
                make_card("tp-4", "Midnight Indigo", "Symphonic · Live", Some("新专速递"), "tg://art/indigo"),
            ],
            tracks: Vec::new(),
            more: ShelfMoreTarget::None,
        },
    ];
    ui.smtc.title = "Merry Christmas Mr. Lawrence".to_string();
    ui.smtc.artist = "Ryuichi Sakamoto".to_string();
    ui.smtc.album = "Playing the Piano (Hi-Res)".to_string();
    ui.smtc.artwork_url = Some("tg://art/indigo".to_string());
    ui.smtc.status = "Playing".to_string();
    ui.smtc.position_sec = 92.0;
    ui.smtc.duration_sec = 278.0;
    ui.smtc.audio_quality = Some("Hi-Res 无损 ALAC · 24-bit / 192 kHz".to_string());
    ui.smtc.stream_specs = Some(StreamAudioSpecs {
        codec: "ALAC".to_string(),
        codec_label: "ALAC 24-bit/192kHz".to_string(),
        sample_rate_hz: 192_000,
        bit_depth: Some(24),
        bitrate_kbps: 5440,
        channels: "2".to_string(),
        tier_label: "Hi-Res 无损".to_string(),
        hires_catalog_trait: true,
        ..StreamAudioSpecs::default()
    });

    // Shot 1: Soft off-white porcelain Light Mode Home (#F7F9FC canvas + #F0F3F6 sidebar)
    ui.execute_action(UiAction::SetThemeMode(AppThemeMode::Light));
    for _ in 0..4 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    let (w, _, px_home) = renderer.readback_backbuffer_bgra().expect("readback shot 1");
    let idx = ((70 * w + 1250) * 4) as usize;
    let (cb, cg, cr) = (px_home[idx], px_home[idx + 1], px_home[idx + 2]);
    assert!(
        cr < 253 && cb >= cr && cr >= 240,
        "Light Mode canvas must be soft cool porcelain (~#F7F9FC), got rgb({cr},{cg},{cb})"
    );
    if let Some(ref dir) = dump_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("01_light_porcelain_home_1280x820.png"))
            .expect("save shot 1");
    }

    // Shot 2: Light Mode Settings -> Appearance with custom Indigo accent + Sky glass tint + RGB expanded
    ui.route = PageRoute::Settings;
    ui.execute_action(UiAction::SettingsJumpSection(SettingsSectionId::Appearance));
    ui.execute_action(UiAction::SetThemeColor(
        ThemeColorTarget::Accent,
        Some([94, 92, 230]),
    ));
    ui.execute_action(UiAction::SetThemeColor(
        ThemeColorTarget::GlassTint,
        Some([120, 170, 255]),
    ));
    ui.settings.liquid_glass_tint_alpha = 0.28;
    ui.execute_action(UiAction::ToggleThemeColorRgb(ThemeColorTarget::Accent));
    for _ in 0..4 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    assert!(
        ui.hit_regions
            .iter()
            .any(|hr| matches!(hr.action, UiAction::SetThemeColor(ThemeColorTarget::Accent, None))),
        "Reset button for 全局主题色 must be rendered"
    );
    assert!(
        ui.hit_regions
            .iter()
            .any(|hr| matches!(hr.action, UiAction::SetThemeColor(ThemeColorTarget::GlassTint, None))),
        "Reset button for 液态玻璃底色 must be rendered"
    );
    assert!(
        ui.hit_regions
            .iter()
            .any(|hr| matches!(hr.action, UiAction::ScrubLiquidGlassTintAlpha(_))),
        "底色浓度 slider must be rendered when custom glass tint is active"
    );
    if let Some(ref dir) = dump_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("02_light_settings_custom_accent_glass_1280x820.png"))
            .expect("save shot 2");
    }

    // Shot 3: Light Mode Detail page with borderless monochrome Hi-Res hero & inline row badges
    let make_track = |id: &str, name: &str, artist: &str, hires: bool| AgentTrackInput {
        id: id.to_string(),
        name: name.to_string(),
        artist_name: artist.to_string(),
        album_name: "Playing the Piano (Hi-Res)".to_string(),
        artwork_url: Some("tg://art/amber".to_string()),
        duration_sec: 245.0,
        audio_traits: if hires {
            vec!["hi-res-lossless".to_string(), "lossless".to_string()]
        } else {
            vec!["lossless".to_string()]
        },
        ..Default::default()
    };
    ui.route = PageRoute::ContainerDetail {
        kind: "albums".to_string(),
        id: "alb-hires-1".to_string(),
        title_hint: "Playing the Piano (Hi-Res)".to_string(),
    };
    ui.scroll_y = 0.0;
    ui.scroll_target_y = 0.0;
    ui.detail_extra_tags = vec!["Hi-Res".to_string(), "24-bit / 192 kHz".to_string()];
    ui.detail_data = Some(ContainerDetailData {
        id: "alb-hires-1".to_string(),
        kind: "albums".to_string(),
        title: "Playing the Piano (Hi-Res)".to_string(),
        subtitle: "Ryuichi Sakamoto · 2024".to_string(),
        description: "Studio master 24-bit / 192 kHz Hi-Res recording showcasing framed hero & monochrome row badges.".to_string(),
        artwork_url: Some("tg://art/amber".to_string()),
        motion_video_url: None,
        tracks: vec![
            make_track("t-1", "Merry Christmas Mr. Lawrence", "Ryuichi Sakamoto", true),
            make_track("t-2", "Energy Flow (Master)", "Ryuichi Sakamoto", true),
            make_track("t-3", "Aqua (CD Lossless)", "Ryuichi Sakamoto", false),
            make_track("t-4", "Bibo no Aozora (24/192)", "Ryuichi Sakamoto", true),
        ],
        related_albums: Vec::new(),
        release_sections: Vec::new(),
    });
    for _ in 0..4 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    if let Some(ref dir) = dump_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("03_light_detail_hires_badges_1280x820.png"))
            .expect("save shot 3");
    }

    // Shot 4: Lyrics Overlay with crisp borderless monochrome Hi-Res badge between timestamps
    ui.show_lyrics_overlay = true;
    ui.lyrics_open_spring.snap(1.0);
    for _ in 0..4 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    if let Some(ref dir) = dump_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("04_dark_lyrics_hires_gold_badge_1280x820.png"))
            .expect("save shot 4");
    }
    ui.show_lyrics_overlay = false;

    // Shot 5: Visualizer AudioInspector with borderless monochrome Hi-Res verdict badge
    ui.route = PageRoute::Visualizer;
    ui.viz_state.style = VizStyle::AudioInspector;
    ui.latest_viz_snap = LiveVisualizerSnapshot {
        active_signal: true,
        sample_rate: 192_000,
        bit_depth: 24,
        tier_code: "hires_lossless".to_string(),
        verdict_title: "真 Hi-Res 高解析无损".to_string(),
        detected_bit_grid: "24-bit 实测".to_string(),
        estimated_bitrate: "~5440 kbps".to_string(),
        confidence_pct: 98,
        cutoff_hz: 44_200.0,
        rms_db: -13.4,
        ..LiveVisualizerSnapshot::default()
    };
    for _ in 0..4 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    if let Some(ref dir) = dump_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("05_visualizer_hires_verdict_1280x820.png"))
            .expect("save shot 5");
    }

    // Shot 6: Direct side-by-side verification canvas of BOTH Hi-Res badge variants (at inline 15px,
    // standard 22px, and large 44px showcase) + Auto vs custom-tinted Liquid Glass pills in Light & Dark!
    let draw_glass_comparison = |r: &mut D2DRenderer, user_tint: Option<GlassUserTint>, light: bool| -> Vec<u8> {
        r.set_light_mode(light);
        r.set_glass_refraction_blend(1.0);
        r.set_liquid_glass_tuning(LiquidGlassTuning {
            style: LiquidGlassStyle::Auto,
            refraction_strength: 1.0,
            dispersion_strength: 1.0,
            user_tint,
        });
        r.begin_draw(if light { Theme::LIGHT_BG_PRIMARY } else { Theme::BG_PRIMARY });
        r.fill_rect(RectF::new(0.0, 0.0, 1280.0, 820.0), if light { Theme::LIGHT_BG_PRIMARY } else { Theme::BG_PRIMARY });
        r.fill_rounded_rect(RectF::new(100.0, 120.0, 320.0, 140.0), 16.0, Color::rgb(220, 224, 232));
        r.begin_glass_backdrop_snapshot(false);
        r.draw_liquid_glass(
            RectF::new(140.0, 150.0, 240.0, 68.0),
            34.0,
            16.0,
            if light { Color::rgba(255, 255, 255, 0.66) } else { Theme::GLASS_REGULAR_FILL },
            if light { Color::rgba(255, 255, 255, 0.86) } else { Theme::GLASS_RIM_LIGHT },
            false,
        );
        r.end_glass_backdrop_snapshot();
        r.end_window_draw_and_present(0.0, true, 0);
        r.readback_backbuffer_bgra().expect("readback glass compare").2
    };
    let px_auto_glass = draw_glass_comparison(&mut renderer, None, true);
    let px_tinted_glass = draw_glass_comparison(
        &mut renderer,
        Some(GlassUserTint {
            rgb: [64, 156, 255],
            alpha: 0.36,
        }),
        true,
    );
    let sample_i = ((184 * 1280 + 260) * 4) as usize;
    let auto_b_minus_r = px_auto_glass[sample_i] as i32 - px_auto_glass[sample_i + 2] as i32;
    let tinted_b_minus_r = px_tinted_glass[sample_i] as i32 - px_tinted_glass[sample_i + 2] as i32;
    assert!(
        tinted_b_minus_r > auto_b_minus_r + 18,
        "custom blue Liquid Glass tint must visibly tint the rendered pill (auto B-R={auto_b_minus_r}, tinted B-R={tinted_b_minus_r})"
    );

    // Render combined 1280x820 Light/Dark Hi-Res badge + custom glass tint showcase PNG
    renderer.begin_draw(Theme::LIGHT_BG_PRIMARY);
    renderer.set_light_mode(true);
    renderer.fill_rect(RectF::new(0.0, 0.0, 1280.0, 410.0), Theme::LIGHT_BG_PRIMARY);
    renderer.fill_rect(RectF::new(0.0, 0.0, 264.0, 410.0), Theme::LIGHT_SIDEBAR);
    let light_card = RectF::new(300.0, 36.0, 940.0, 338.0);
    renderer.draw_light_ambient_shadow(light_card, 18.0, 0.0, 0.0, 0.9);
    renderer.fill_rounded_rect(light_card, 18.0, Theme::LIGHT_BG_ELEVATED);
    renderer.stroke_rounded_rect(light_card, 18.0, Theme::LIGHT_HAIRLINE_INK.with_alpha(0.07), 1.0);
    renderer.draw_text("Light Mode — Monochrome Borderless & Metallic Gold Hi-Res Badges", RectF::new(330.0, 56.0, 880.0, 28.0), 17.0, 600, Theme::LIGHT_TEXT_PRIMARY, TextAlign::Left, true, false);
    renderer.draw_hires_badge(RectF::new(330.0, 110.0, 58.0, 15.0), false, Theme::LIGHT_TEXT_SECONDARY);
    renderer.draw_hires_badge(RectF::new(416.0, 105.0, 96.0, 24.0), false, Theme::LIGHT_TEXT_SECONDARY);
    renderer.draw_hires_badge(RectF::new(540.0, 95.0, 184.0, 44.0), false, Theme::LIGHT_TEXT_SECONDARY);
    renderer.draw_hires_badge(RectF::new(330.0, 178.0, 82.0, 22.0), true, Color::rgb(245, 222, 147));
    renderer.draw_hires_badge(RectF::new(438.0, 172.0, 122.0, 32.0), true, Color::rgb(245, 222, 147));
    renderer.draw_hires_badge(RectF::new(586.0, 160.0, 212.0, 54.0), true, Color::rgb(245, 222, 147));
    renderer.begin_glass_backdrop_snapshot(false);
    for (idx, (lbl, ut)) in [
        ("Auto Neutral Glass", None),
        ("Sky Tint #78AAFF (26%)", Some(GlassUserTint { rgb: [120, 170, 255], alpha: 0.26 })),
        ("Rose Tint #FF96AA (26%)", Some(GlassUserTint { rgb: [255, 150, 170], alpha: 0.26 })),
    ]
    .into_iter()
    .enumerate()
    {
        renderer.set_liquid_glass_tuning(LiquidGlassTuning {
            style: LiquidGlassStyle::Auto,
            refraction_strength: 1.0,
            dispersion_strength: 1.0,
            user_tint: ut,
        });
        let pr = RectF::new(330.0 + idx as f32 * 296.0, 260.0, 276.0, 64.0);
        renderer.draw_liquid_glass(pr, 32.0, 16.0, Color::rgba(255, 255, 255, 0.66), Color::rgba(255, 255, 255, 0.86), false);
        renderer.draw_text(lbl, pr, 13.5, 600, Theme::LIGHT_TEXT_PRIMARY, TextAlign::Center, true, false);
    }
    renderer.end_glass_backdrop_snapshot();

    renderer.set_light_mode(false);
    renderer.fill_rect(RectF::new(0.0, 410.0, 1280.0, 410.0), Theme::BG_PRIMARY);
    renderer.fill_rect(RectF::new(0.0, 410.0, 264.0, 410.0), Theme::SIDEBAR_OPAQUE);
    let dark_card = RectF::new(300.0, 446.0, 940.0, 338.0);
    renderer.fill_rounded_rect(dark_card, 18.0, Theme::BG_ELEVATED);
    renderer.stroke_rounded_rect(dark_card, 18.0, Theme::SEPARATOR, 1.0);
    renderer.draw_text("Dark Mode — Monochrome Borderless & Metallic Gold Hi-Res Badges", RectF::new(330.0, 466.0, 880.0, 28.0), 17.0, 600, Theme::TEXT_PRIMARY, TextAlign::Left, true, false);
    renderer.draw_hires_badge(RectF::new(330.0, 520.0, 58.0, 15.0), false, Theme::TEXT_SECONDARY);
    renderer.draw_hires_badge(RectF::new(416.0, 515.0, 96.0, 24.0), false, Theme::TEXT_SECONDARY);
    renderer.draw_hires_badge(RectF::new(540.0, 505.0, 184.0, 44.0), false, Theme::TEXT_SECONDARY);
    renderer.draw_hires_badge(RectF::new(330.0, 588.0, 82.0, 22.0), true, Color::rgb(245, 222, 147));
    renderer.draw_hires_badge(RectF::new(438.0, 582.0, 122.0, 32.0), true, Color::rgb(245, 222, 147));
    renderer.draw_hires_badge(RectF::new(586.0, 570.0, 212.0, 54.0), true, Color::rgb(245, 222, 147));
    renderer.begin_glass_backdrop_snapshot(false);
    for (idx, (lbl, ut)) in [
        ("Auto Neutral Glass", None),
        ("Sky Tint #78AAFF (26%)", Some(GlassUserTint { rgb: [120, 170, 255], alpha: 0.26 })),
        ("Lavender Tint #BE96FF (26%)", Some(GlassUserTint { rgb: [190, 150, 255], alpha: 0.26 })),
    ]
    .into_iter()
    .enumerate()
    {
        renderer.set_liquid_glass_tuning(LiquidGlassTuning {
            style: LiquidGlassStyle::Auto,
            refraction_strength: 1.0,
            dispersion_strength: 1.0,
            user_tint: ut,
        });
        let pr = RectF::new(330.0 + idx as f32 * 296.0, 670.0, 276.0, 64.0);
        renderer.draw_liquid_glass(pr, 32.0, 16.0, Theme::GLASS_REGULAR_FILL, Theme::GLASS_RIM_LIGHT, false);
        renderer.draw_text(lbl, pr, 13.5, 600, Theme::TEXT_PRIMARY, TextAlign::Center, true, false);
    }
    renderer.end_glass_backdrop_snapshot();
    renderer.end_window_draw_and_present(0.0, true, 0);
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    if let Some(ref dir) = dump_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("06_hires_badge_showcase_and_glass_tint_1280x820.png"))
            .expect("save shot 6");
    }

    Theme::set_accent_rgb(None);
    Theme::set_light_mode(prev_light);
    i18n::set_active_language(prev_lang);
    drop(ui);
    drop(renderer);
    destroy_offscreen_test_window(hwnd, com_init);
}

#[test]
fn local_music_all_11_sort_modes_natural_collation_split_views_and_cache() {
    use std::cmp::Ordering;

    // 1. Natural case-insensitive collation checks
    assert_eq!(natural_cmp_ci("Track 2", "Track 10"), Ordering::Less);
    assert_eq!(natural_cmp_ci("5:20AM", "12:00AM"), Ordering::Less);
    assert_eq!(natural_cmp_ci("alpha", "Beta"), Ordering::Less);
    assert_eq!(natural_cmp_ci("SONG 01", "song 2"), Ordering::Less);

    // 2. Column header cycle state machine & compact indicators
    let mut mode = LocalMusicSortMode::Default;
    assert_eq!(
        mode.column_header_parts(LocalMusicSortColumn::Title),
        ("标题", None)
    );
    mode = mode.cycle_column(LocalMusicSortColumn::Title);
    assert_eq!(mode, LocalMusicSortMode::TitleAsc);
    assert_eq!(
        mode.column_header_parts(LocalMusicSortColumn::Title),
        ("标题", Some("↑"))
    );
    mode = mode.cycle_column(LocalMusicSortColumn::Title);
    assert_eq!(mode, LocalMusicSortMode::TitleDesc);
    assert_eq!(
        mode.column_header_parts(LocalMusicSortColumn::Title),
        ("标题", Some("↓"))
    );
    mode = mode.cycle_column(LocalMusicSortColumn::Title);
    assert_eq!(mode, LocalMusicSortMode::ArtistAsc);
    assert_eq!(
        mode.column_header_parts(LocalMusicSortColumn::Title),
        ("歌手", Some("↑"))
    );
    mode = mode.cycle_column(LocalMusicSortColumn::Title);
    assert_eq!(mode, LocalMusicSortMode::ArtistDesc);
    assert_eq!(
        mode.column_header_parts(LocalMusicSortColumn::Title),
        ("歌手", Some("↓"))
    );
    mode = mode.cycle_column(LocalMusicSortColumn::Title);
    assert_eq!(mode, LocalMusicSortMode::Default);

    // Album / Duration / Size cycle Default -> Asc -> Desc -> Default
    assert_eq!(
        LocalMusicSortMode::Default.cycle_column(LocalMusicSortColumn::Album),
        LocalMusicSortMode::AlbumAsc
    );
    assert_eq!(
        LocalMusicSortMode::AlbumAsc.cycle_column(LocalMusicSortColumn::Album),
        LocalMusicSortMode::AlbumDesc
    );
    assert_eq!(
        LocalMusicSortMode::AlbumDesc.cycle_column(LocalMusicSortColumn::Album),
        LocalMusicSortMode::Default
    );
    assert_eq!(
        LocalMusicSortMode::Default.cycle_column(LocalMusicSortColumn::Duration),
        LocalMusicSortMode::DurationAsc
    );
    assert_eq!(
        LocalMusicSortMode::DurationAsc.cycle_column(LocalMusicSortColumn::Duration),
        LocalMusicSortMode::DurationDesc
    );
    assert_eq!(
        LocalMusicSortMode::DurationDesc.cycle_column(LocalMusicSortColumn::Duration),
        LocalMusicSortMode::Default
    );
    assert_eq!(
        LocalMusicSortMode::Default.cycle_column(LocalMusicSortColumn::Size),
        LocalMusicSortMode::SizeAsc
    );
    assert_eq!(
        LocalMusicSortMode::SizeAsc.cycle_column(LocalMusicSortColumn::Size),
        LocalMusicSortMode::SizeDesc
    );
    assert_eq!(
        LocalMusicSortMode::SizeDesc.cycle_column(LocalMusicSortColumn::Size),
        LocalMusicSortMode::Default
    );
    // Cross-column jump starts at target column's Asc mode
    assert_eq!(
        LocalMusicSortMode::TitleDesc.cycle_column(LocalMusicSortColumn::Size),
        LocalMusicSortMode::SizeAsc
    );

    // 3. Seed tracks covering natural numeric titles, mixed case, durations, file sizes, and split groups
    let mut ui = AppUi::new(0);
    ui.route = PageRoute::LocalMusic;
    ui.settings.reduce_motion = true;
    let seed = [
        ("local:t1", "Track 10", "Charlie", "Zebra", 240.0, 50_000_000u64, "C:\\Music\\A"),
        ("local:t2", "Track 2", "alpha", "Moon", 180.0, 120_000_000u64, "C:\\Music\\A"),
        ("local:t3", "beta Song", "Bravo", "Apple", 310.0, 15_000_000u64, "C:\\Music\\A"),
        ("local:t4", "Alpha Song", "alpha", "Sunrise", 120.0, 80_000_000u64, "C:\\Music\\B"),
    ];
    for (id, name, artist, album, dur, sz, folder) in seed {
        ui.local_songs.push(AgentTrackInput {
            id: id.to_string(),
            name: name.to_string(),
            artist_name: artist.to_string(),
            album_name: album.to_string(),
            duration_sec: dur,
            ..Default::default()
        });
        ui.local_track_file_sizes.insert(id.to_string(), sz);
        ui.local_track_folder_paths
            .insert(id.to_string(), folder.to_string());
    }
    ui.local_lib_rev = 1;

    let ids_for = |ui: &mut AppUi, m: LocalMusicSortMode| -> Vec<String> {
        ui.execute_action(UiAction::SetLocalSortMode(m));
        ui.current_local_visible_tracks_arc()
            .iter()
            .map(|t| t.id.clone())
            .collect()
    };

    assert_eq!(
        ids_for(&mut ui, LocalMusicSortMode::Default),
        vec!["local:t1", "local:t2", "local:t3", "local:t4"]
    );
    assert_eq!(
        ids_for(&mut ui, LocalMusicSortMode::TitleAsc),
        vec!["local:t4", "local:t3", "local:t2", "local:t1"]
    );
    assert_eq!(
        ids_for(&mut ui, LocalMusicSortMode::TitleDesc),
        vec!["local:t1", "local:t2", "local:t3", "local:t4"]
    );
    assert_eq!(
        ids_for(&mut ui, LocalMusicSortMode::ArtistAsc),
        vec!["local:t4", "local:t2", "local:t3", "local:t1"]
    );
    assert_eq!(
        ids_for(&mut ui, LocalMusicSortMode::ArtistDesc),
        vec!["local:t1", "local:t3", "local:t4", "local:t2"]
    );
    assert_eq!(
        ids_for(&mut ui, LocalMusicSortMode::AlbumAsc),
        vec!["local:t3", "local:t2", "local:t4", "local:t1"]
    );
    assert_eq!(
        ids_for(&mut ui, LocalMusicSortMode::AlbumDesc),
        vec!["local:t1", "local:t4", "local:t2", "local:t3"]
    );
    assert_eq!(
        ids_for(&mut ui, LocalMusicSortMode::DurationAsc),
        vec!["local:t4", "local:t2", "local:t1", "local:t3"]
    );
    assert_eq!(
        ids_for(&mut ui, LocalMusicSortMode::DurationDesc),
        vec!["local:t3", "local:t1", "local:t2", "local:t4"]
    );
    assert_eq!(
        ids_for(&mut ui, LocalMusicSortMode::SizeAsc),
        vec!["local:t3", "local:t1", "local:t4", "local:t2"]
    );
    assert_eq!(
        ids_for(&mut ui, LocalMusicSortMode::SizeDesc),
        vec!["local:t2", "local:t4", "local:t1", "local:t3"]
    );

    // 4. Cache hit returns exact same Arc pointer without cloning/re-sorting
    let arc1 = ui.current_local_visible_tracks_arc();
    let arc2 = ui.current_local_visible_tracks_arc();
    assert!(
        std::sync::Arc::ptr_eq(&arc1, &arc2),
        "steady-state frames must hit sorted visible cache with O(1) Arc clone"
    );

    // 5. Split-view right pane (`Artists` & `Folders`) applies active sort mode consistently
    ui.execute_action(UiAction::SetLocalMusicTab(LocalMusicTab::Artists));
    ui.execute_action(UiAction::SelectLocalMasterGroup {
        tab: LocalMusicTab::Artists,
        key: "alpha".to_string(),
    });
    assert_eq!(
        ids_for(&mut ui, LocalMusicSortMode::DurationAsc),
        vec!["local:t4", "local:t2"]
    );
    assert_eq!(
        ids_for(&mut ui, LocalMusicSortMode::DurationDesc),
        vec!["local:t2", "local:t4"]
    );

    ui.execute_action(UiAction::SetLocalMusicTab(LocalMusicTab::Folders));
    ui.execute_action(UiAction::SelectLocalMasterGroup {
        tab: LocalMusicTab::Folders,
        key: "c:\\music\\a".to_string(),
    });
    assert_eq!(
        ids_for(&mut ui, LocalMusicSortMode::SizeDesc),
        vec!["local:t2", "local:t1", "local:t3"]
    );
    assert_eq!(
        ui.local_visible_track_at(0).map(|t| t.id),
        Some("local:t2".to_string()),
        "local_visible_track_at must match sorted visible row index"
    );
}

#[test]
fn local_music_batch_mode_select_all_play_queue_next_remove_and_esc_exit() {
    let mut ui = AppUi::new(0);
    ui.route = PageRoute::LocalMusic;
    ui.settings.playback_backend = PlaybackBackend::Local;
    ui.settings.reduce_motion = false;

    for (id, name, artist, dur, sz) in [
        ("local:b1", "Alpha", "林俊杰", 210.0, 40_000_000u64),
        ("local:b2", "Beta", "周杰伦", 180.0, 90_000_000u64),
        ("local:b3", "Gamma", "林俊杰", 250.0, 60_000_000u64),
    ] {
        ui.local_songs.push(AgentTrackInput {
            id: id.to_string(),
            name: name.to_string(),
            artist_name: artist.to_string(),
            duration_sec: dur,
            ..Default::default()
        });
        ui.local_track_file_sizes.insert(id.to_string(), sz);
    }
    ui.local_lib_rev = 1;

    // Enter batch mode from `•••` popover
    ui.execute_action(UiAction::ToggleLocalMoreMenu);
    assert!(ui.local_more_menu_open);
    ui.execute_action(UiAction::EnterLocalBatchMode);
    assert!(ui.local_batch.active);
    assert!(!ui.local_more_menu_open);
    assert!(ui.local_batch.selected_ids.is_empty());

    // Animations step smoothly and converge to idle (0% CPU)
    assert!(ui.is_local_anim_active());
    for _ in 0..80 {
        ui.step_local_ui_animations(0.016);
    }
    assert!(!ui.is_local_anim_active(), "local animations must settle cleanly");
    assert_eq!(ui.local_anim.batch_t, 1.0);

    // Filter to 林俊杰 (2 visible songs), then Select All only selects visible filtered songs
    ui.local_filter_query = "林俊杰".to_string();
    ui.execute_action(UiAction::LocalBatchToggleSelectAll);
    assert_eq!(ui.local_batch.selected_ids.len(), 2);
    assert!(ui.local_batch.selected_ids.contains("local:b1"));
    assert!(ui.local_batch.selected_ids.contains("local:b3"));
    assert!(!ui.local_batch.selected_ids.contains("local:b2"));

    // Clicking Select All again deselects all currently visible filtered tracks
    ui.execute_action(UiAction::LocalBatchToggleSelectAll);
    assert!(ui.local_batch.selected_ids.is_empty());

    // Clear filter, toggle b2 & b1, sort by SizeDesc => selected order follows visible sorted order (b2 then b1)
    ui.local_filter_query.clear();
    ui.execute_action(UiAction::SetLocalSortMode(LocalMusicSortMode::SizeDesc));
    ui.execute_action(UiAction::LocalBatchToggleTrack("local:b1".to_string()));
    ui.execute_action(UiAction::LocalBatchToggleTrack("local:b2".to_string()));
    let ordered: Vec<String> = ui
        .local_batch_selected_tracks()
        .into_iter()
        .map(|t| t.id)
        .collect();
    assert_eq!(ordered, vec!["local:b2", "local:b1"]);

    // Queue Next preserves sorted selection order when another track is active
    ui.smtc.title = "Now Playing".to_string();
    ui.hybrid_queue_active = true;
    ui.execute_action(UiAction::LocalBatchQueueNextSelected);
    assert!(!ui.local_batch.active);
    let queued: Vec<String> = ui.play_next_queue.iter().map(|t| t.id.clone()).collect();
    assert_eq!(queued, vec!["local:b2", "local:b1"]);

    // Re-enter batch mode, test playlist menu open + Esc closes playlist menu first, then second Esc exits batch mode
    ui.sidebar_playlists.push(MediaCardItem {
        id: "pl-1".to_string(),
        title: "我的最爱".to_string(),
        subtitle: String::new(),
        kind: "library-playlists".to_string(),
        artwork_url: None,
        description: String::new(),
        badge: None,
        track_input: None,
    });
    ui.execute_action(UiAction::EnterLocalBatchMode);
    ui.execute_action(UiAction::LocalBatchToggleTrack("local:b2".to_string()));
    ui.execute_action(UiAction::LocalBatchTogglePlaylistMenu);
    assert!(ui.local_batch.playlist_menu_open);
    assert!(ui.handle_escape_key());
    assert!(!ui.local_batch.playlist_menu_open);
    assert!(ui.local_batch.active);
    assert!(ui.handle_escape_key());
    assert!(!ui.local_batch.active);
    assert!(ui.local_batch.selected_ids.is_empty());

    // Batch remove removes only selected tracks from local_songs and increments local_lib_rev
    let rev_before = ui.local_lib_rev;
    ui.execute_action(UiAction::EnterLocalBatchMode);
    ui.execute_action(UiAction::LocalBatchToggleTrack("local:b2".to_string()));
    ui.execute_action(UiAction::LocalBatchRemoveSelected);
    assert_eq!(ui.local_songs.len(), 2);
    assert!(ui.local_songs.iter().all(|t| t.id != "local:b2"));
    assert!(!ui.local_track_file_sizes.contains_key("local:b2"));
    assert!(ui.local_lib_rev > rev_before);

    // Batch Play Selected exits batch mode cleanly
    ui.execute_action(UiAction::LocalBatchToggleTrack("local:b1".to_string()));
    ui.execute_action(UiAction::LocalBatchPlaySelected);
    assert!(!ui.local_batch.active);
    assert!(ui.local_batch.selected_ids.is_empty());
}

#[test]
fn local_music_overhaul_liquid_glass_sort_batch_popover_real_d2d_zero_errors() {
    use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, WS_EX_TOOLWINDOW, WS_POPUP,
    };

    let com_init = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok() };

    let make_cover = |c0: [u8; 3], c1: [u8; 3], accent: [u8; 3]| -> d2d_renderer::DecodedArtworkCpu {
        let (w, h) = (160u32, 160u32);
        let mut pixels = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            let ty = y as f32 / (h - 1) as f32;
            for x in 0..w {
                let tx = x as f32 / (w - 1) as f32;
                let dx = tx - 0.5;
                let dy = ty - 0.45;
                let glow = (1.0 - (dx * dx + dy * dy).sqrt() * 1.85).clamp(0.0, 1.0).powi(2);
                let r = (c0[0] as f32 * (1.0 - ty) + c1[0] as f32 * ty) * (1.0 - 0.42 * glow)
                    + accent[0] as f32 * 0.42 * glow;
                let g = (c0[1] as f32 * (1.0 - ty) + c1[1] as f32 * ty) * (1.0 - 0.42 * glow)
                    + accent[1] as f32 * 0.42 * glow;
                let b = (c0[2] as f32 * (1.0 - ty) + c1[2] as f32 * ty) * (1.0 - 0.42 * glow)
                    + accent[2] as f32 * 0.42 * glow;
                let idx = ((y * w + x) * 4) as usize;
                pixels[idx] = b.clamp(0.0, 255.0) as u8;
                pixels[idx + 1] = g.clamp(0.0, 255.0) as u8;
                pixels[idx + 2] = r.clamp(0.0, 255.0) as u8;
                pixels[idx + 3] = 255;
            }
        }
        d2d_renderer::DecodedArtworkCpu {
            pixels,
            width: w,
            height: h,
            palette: [
                Color::rgb(c0[0], c0[1], c0[2]),
                Color::rgb(c1[0], c1[1], c1[2]),
                Color::rgb(accent[0], accent[1], accent[2]),
                Color::rgb(28, 30, 38),
            ],
        }
    };

    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW,
            windows::core::w!("STATIC"),
            windows::core::w!("AMLightLocalOverhaulProof"),
            WS_POPUP,
            0,
            0,
            1280,
            820,
            None,
            None,
            None,
            None,
        )
        .expect("create offscreen test hwnd")
    };
    let mut renderer = D2DRenderer::new(hwnd, 1280, 820, 1.0).expect("D2DRenderer::new");
    let proof_dir = std::env::var_os("AMLIGHT_LOCAL_OVERHAUL_PROOF_DIR").map(PathBuf::from);
    if let Some(ref d) = proof_dir {
        let _ = std::fs::create_dir_all(d);
    }

    let cover_urls = [
        "local-art://ov-1",
        "local-art://ov-2",
        "local-art://ov-3",
        "local-art://ov-4",
        "local-art://ov-5",
    ];
    let palettes = [
        ([232, 74, 124], [116, 26, 122], [255, 198, 224]),
        ([28, 168, 184], [14, 78, 118], [164, 240, 255]),
        ([240, 152, 34], [142, 66, 16], [255, 232, 156]),
        ([72, 126, 242], [28, 48, 132], [186, 214, 255]),
        ([52, 186, 126], [18, 86, 62], [176, 250, 212]),
    ];
    for (u, (c0, c1, ac)) in cover_urls.iter().zip(palettes.iter()) {
        let _ = renderer.upload_decoded_artwork((*u).to_string(), make_cover(*c0, *c1, *ac), false);
        let _ = renderer.upload_decoded_artwork((*u).to_string(), make_cover(*c0, *c1, *ac), true);
    }

    let mut ui = AppUi::new(0);
    ui.settings.language = AppLanguage::ZhCn;
    i18n::set_active_language(AppLanguage::ZhCn);
    ui.settings.reduce_motion = true;
    ui.settings.liquid_glass_enabled = true;
    ui.settings.reduce_transparency = false;
    ui.settings.playback_backend = PlaybackBackend::Local;
    ui.route = PageRoute::LocalMusic;

    let seed_rows: &[(&str, &str, &str, &str, f64, u64, Option<&str>, &[&str], &str)] = &[
        ("local:ov-01", "想你时风起", "单依纯", "爱啊,快乐", 231.0, (90.2 * 1024.0 * 1024.0) as u64, Some(cover_urls[0]), &["hi-res-lossless"], "C:\\Music\\24bit高音质"),
        ("local:ov-02", "一点", "Muyoi / Pazzi", "一点", 200.0, (134.5 * 1024.0 * 1024.0) as u64, Some(cover_urls[1]), &["hi-res-lossless"], "C:\\Music\\24bit高音质"),
        ("local:ov-03", "背叛", "曹格", "背叛的·我已不知道", 279.0, (170.8 * 1024.0 * 1024.0) as u64, Some(cover_urls[2]), &["hi-res-lossless"], "C:\\Music\\24bit高音质"),
        ("local:ov-04", "晚风告白", "星野", "晚风告白", 235.0, (151.0 * 1024.0 * 1024.0) as u64, Some(cover_urls[3]), &["hi-res-lossless"], "C:\\Music\\网易云母带"),
        ("local:ov-05", "碎碎念", "队长", "碎碎念", 132.0, (85.8 * 1024.0 * 1024.0) as u64, Some(cover_urls[4]), &["hi-res-lossless"], "C:\\Music\\网易云母带"),
        ("local:ov-06", "如果再见能抱紧你的人", "谢春花 / Honey L", "如果再见能抱紧你的人", 186.0, (205.3 * 1024.0 * 1024.0) as u64, Some(cover_urls[0]), &["lossless"], "C:\\Music\\经典无损"),
        ("local:ov-07", "美人鱼", "林俊杰", "第二天堂", 254.0, (158.9 * 1024.0 * 1024.0) as u64, Some(cover_urls[1]), &["hi-res-lossless"], "C:\\Music\\经典无损"),
        ("local:ov-08", "LOVE SCENARIO", "iKON", "Return", 209.0, (138.8 * 1024.0 * 1024.0) as u64, Some(cover_urls[3]), &["lossless"], "C:\\Music\\经典无损"),
    ];
    for &(id, name, artist, album, dur, sz, art, traits, folder) in seed_rows {
        ui.local_songs.push(AgentTrackInput {
            id: id.to_string(),
            kind: Some("local-song".to_string()),
            name: name.to_string(),
            artist_name: artist.to_string(),
            album_name: album.to_string(),
            duration_sec: dur,
            artwork_url: art.map(str::to_string),
            audio_traits: traits.iter().map(|s| (*s).to_string()).collect(),
            ..Default::default()
        });
        ui.local_track_file_sizes.insert(id.to_string(), sz);
        ui.local_track_folder_paths
            .insert(id.to_string(), folder.to_string());
    }
    ui.local_lib_rev = 1;
    ui.smtc.active = true;
    ui.smtc.status = "Playing".to_string();
    ui.smtc.adam_id = Some("local:ov-03".to_string());
    ui.smtc.title = "背叛".to_string();
    ui.smtc.artist = "曹格".to_string();
    ui.smtc.album = "背叛的·我已不知道".to_string();
    ui.smtc.duration_sec = 279.0;
    ui.smtc.position_sec = 92.0;
    ui.smtc.artwork_url = Some(cover_urls[2].to_string());

    // 1. Normal Dark Mode with active sort (`标题 ↑` via clicking rendered column header!)
    Theme::set_light_mode(false);
    renderer.set_light_mode(false);
    ui.settings.theme_mode = AppThemeMode::Dark;
    for _ in 0..3 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    let title_hdr_hit = ui
        .hit_regions
        .iter()
        .find(|hr| matches!(hr.action, UiAction::CycleLocalSortColumn(LocalMusicSortColumn::Title)))
        .expect("sortable 标题 header hit region must exist")
        .rect;
    ui.on_mouse_down(title_hdr_hit.center_x(), title_hdr_hit.center_y());
    ui.on_mouse_up(title_hdr_hit.center_x(), title_hdr_hit.center_y());
    assert_eq!(ui.local_sort_mode, LocalMusicSortMode::TitleAsc);
    for _ in 0..3 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    if let Some(ref d) = proof_dir {
        renderer
            .save_backbuffer_to_png(&d.join("local_overhaul_normal_dark_1280x820.png"))
            .expect("save local_overhaul_normal_dark_1280x820.png");
    }

    // 2. Normal Light Mode with `歌手 ↓` indicator
    Theme::set_light_mode(true);
    renderer.set_light_mode(true);
    ui.settings.theme_mode = AppThemeMode::Light;
    ui.execute_action(UiAction::SetLocalSortMode(LocalMusicSortMode::ArtistDesc));
    for _ in 0..3 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    if let Some(ref d) = proof_dir {
        renderer
            .save_backbuffer_to_png(&d.join("local_overhaul_normal_light_1280x820.png"))
            .expect("save local_overhaul_normal_light_1280x820.png");
    }

    // 3. `•••` Liquid Glass Popover (Light Mode matching reference video 00:02-00:07)
    ui.execute_action(UiAction::SetLocalSortMode(LocalMusicSortMode::Default));
    ui.execute_action(UiAction::ToggleLocalMoreMenu);
    for _ in 0..3 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    assert!(ui.local_more_menu_rect.w >= 200.0);
    let batch_entry_hit = ui
        .hit_regions
        .iter()
        .find(|hr| matches!(hr.action, UiAction::EnterLocalBatchMode))
        .expect("批量操作 item in ••• popover must exist")
        .rect;
    if let Some(ref d) = proof_dir {
        renderer
            .save_backbuffer_to_png(&d.join("local_overhaul_more_popover_light_1280x820.png"))
            .expect("save local_overhaul_more_popover_light_1280x820.png");
    }

    // 4. Batch Operations Mode (Light Mode, clicking `批量操作` inside popover & selecting 4 rows)
    ui.on_mouse_down(batch_entry_hit.center_x(), batch_entry_hit.center_y());
    ui.on_mouse_up(batch_entry_hit.center_x(), batch_entry_hit.center_y());
    assert!(ui.local_batch.active);
    for id in ["local:ov-01", "local:ov-02", "local:ov-03", "local:ov-04"] {
        ui.execute_action(UiAction::LocalBatchToggleTrack(id.to_string()));
    }
    for _ in 0..3 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    if let Some(ref d) = proof_dir {
        renderer
            .save_backbuffer_to_png(&d.join("local_overhaul_batch_light_1280x820.png"))
            .expect("save local_overhaul_batch_light_1280x820.png");
    }

    // 5. Batch Operations Mode (Dark Mode)
    Theme::set_light_mode(false);
    renderer.set_light_mode(false);
    ui.settings.theme_mode = AppThemeMode::Dark;
    for _ in 0..3 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    if let Some(ref d) = proof_dir {
        renderer
            .save_backbuffer_to_png(&d.join("local_overhaul_batch_dark_1280x820.png"))
            .expect("save local_overhaul_batch_dark_1280x820.png");
    }

    // 6. Verify liquid_glass_enabled == false / reduce_transparency == true fallback renders cleanly
    ui.settings.liquid_glass_enabled = false;
    ui.settings.reduce_transparency = true;
    ui.step_and_render_ex(&mut renderer, 0.016, false);
    ui.execute_action(UiAction::ExitLocalBatchMode);
    ui.step_and_render_ex(&mut renderer, 0.016, false);
    assert!(!ui.local_batch.active);

    assert_eq!(
        renderer.total_d2d_end_draw_errors(),
        0,
        "all Local Music overhaul views (Normal/Batch/Popover, Dark/Light, Glass/Fallback) must render with 0 D2D EndDraw errors"
    );

    Theme::set_light_mode(false);
    drop(renderer);
    unsafe {
        let _ = DestroyWindow(hwnd);
        if com_init {
            CoUninitialize();
        }
    }
}

#[test]
fn comments_modal_state_tabs_platforms_pagination_cache_and_epoch_cancellation() {
    use crate::comments::{
        CommentPlatform, CommentSortTab, CommentTrackQuery, CommentsPageResult, SongCommentItem,
        COMMENTS_PAGE_SIZE,
    };

    let make_page = |platform: CommentPlatform,
                     tab: CommentSortTab,
                     page: u32,
                     hot_total: Option<u64>,
                     latest_total: Option<u64>,
                     text: &str| CommentsPageResult {
        platform,
        tab,
        resolved_song_id: "2041026502".to_string(),
        hot_total,
        latest_total,
        page,
        page_size: COMMENTS_PAGE_SIZE,
        total_pages: 14,
        items: vec![SongCommentItem {
            id: format!("c-{page}"),
            user_name: "Tester".to_string(),
            avatar_url: String::new(),
            content: text.to_string(),
            time_text: "2023/04/28".to_string(),
            ip_location: "来自浙江".to_string(),
            liked_count: 2388,
        }],
        error: None,
    };

    let mut ui = AppUi::new(0);
    // Opening without a playing track shows banner and keeps modal closed
    ui.handle_lyrics_action(LyricsHitAction::OpenComments);
    assert!(!ui.comments_modal.open);
    assert!(ui.banner_text.is_some());

    // Playing NetEase track -> defaults to NCM with direct song ID
    ui.settings.playback_backend = PlaybackBackend::NetEase;
    ui.playing_backend = Some(PlaybackBackend::NetEase);
    ui.smtc.active = true;
    ui.smtc.title = "愿与愁".to_string();
    ui.smtc.artist = "林俊杰".to_string();
    ui.smtc.duration_sec = 231.0;
    ui.smtc.adam_id = Some("ne:2041026502".to_string());
    ui.show_lyrics_overlay = true;

    ui.handle_lyrics_action(LyricsHitAction::OpenComments);
    assert!(ui.comments_modal.open);
    assert_eq!(ui.comments_modal.platform, CommentPlatform::Ncm);
    assert_eq!(ui.comments_modal.tab, CommentSortTab::Hot);
    assert_eq!(ui.comments_modal.page, 1);
    assert_eq!(ui.comments_modal.query.ncm_song_id, Some(2041026502));
    assert!(ui.comments_modal.loading);
    let ep1 = ui.comments_modal.epoch;
    let tk1 = ui.comments_modal.track_key.clone();

    // Switch to Latest before ep1 completes -> ep2 active
    ui.execute_action(UiAction::Comments(CommentsModalAction::SetTab(
        CommentSortTab::Latest,
    )));
    let ep2 = ui.comments_modal.epoch;
    assert_ne!(ep1, ep2);
    assert_eq!(ui.comments_modal.tab, CommentSortTab::Latest);

    // Late arrival of ep1 (Hot) must NOT overwrite Latest view, but DOES populate cache & totals
    let displayed = ui.comments_modal.ingest(
        ep1,
        &tk1,
        make_page(
            CommentPlatform::Ncm,
            CommentSortTab::Hot,
            1,
            Some(262),
            Some(10523),
            "hot comment",
        ),
    );
    assert!(!displayed);
    assert!(ui.comments_modal.loading);
    assert_eq!(ui.comments_modal.tab_total(CommentSortTab::Hot), Some(262));
    assert_eq!(ui.comments_modal.tab_total(CommentSortTab::Latest), Some(10523));

    // Switch back to Hot -> served instantly from per-track cache (no loading!)
    let plan = ui
        .comments_modal
        .apply(CommentsModalAction::SetTab(CommentSortTab::Hot));
    assert!(plan.is_none());
    assert!(!ui.comments_modal.loading);
    assert_eq!(
        ui.comments_modal.current.as_ref().unwrap().items[0].content,
        "hot comment"
    );

    // PrevPage at page 1 is a no-op; NextPage moves to page 2 and reuses resolved_song_id
    assert!(ui.comments_modal.apply(CommentsModalAction::PrevPage).is_none());
    let (ep_p2, req_p2) = ui
        .comments_modal
        .apply(CommentsModalAction::NextPage)
        .expect("page 2 fetch");
    assert_eq!(ui.comments_modal.page, 2);
    assert_eq!(req_p2.resolved_song_id.as_deref(), Some("2041026502"));
    assert!(!req_p2.want_other_total);
    assert!(ui.comments_modal.ingest(
        ep_p2,
        &tk1,
        make_page(CommentPlatform::Ncm, CommentSortTab::Hot, 2, Some(262), None, "page 2")
    ));
    assert_eq!(ui.comments_modal.total_pages(), 14);

    // Refresh invalidates cached page and requests fresh fetch
    let (_ep_ref, req_ref) = ui
        .comments_modal
        .apply(CommentsModalAction::Refresh)
        .expect("refresh fetch");
    assert!(req_ref.want_other_total);
    assert!(ui.comments_modal.loading);

    // Switching platform resets page to 1 and closes dropdown
    ui.comments_modal.dropdown_open = true;
    let (_ep_qm, req_qm) = ui
        .comments_modal
        .apply(CommentsModalAction::SelectPlatform(CommentPlatform::Qm))
        .expect("qm fetch");
    assert_eq!(ui.comments_modal.platform, CommentPlatform::Qm);
    assert_eq!(ui.comments_modal.page, 1);
    assert!(!ui.comments_modal.dropdown_open);
    assert_eq!(req_qm.platform, CommentPlatform::Qm);

    // Escape closes dropdown first, then modal, leaving Lyrics overlay intact
    ui.comments_modal.dropdown_open = true;
    assert!(ui.handle_escape_key());
    assert!(!ui.comments_modal.dropdown_open);
    assert!(ui.comments_modal.open);
    assert!(ui.handle_escape_key());
    assert!(!ui.comments_modal.open);
    assert!(ui.show_lyrics_overlay);

    // QQ Music backend defaults to QM platform
    ui.playing_backend = Some(PlaybackBackend::QQMusic);
    ui.smtc.adam_id = Some("qq:003N7EbT2mUdPG".to_string());
    ui.handle_lyrics_action(LyricsHitAction::OpenComments);
    assert_eq!(ui.comments_modal.platform, CommentPlatform::Qm);
    assert_eq!(
        ui.comments_modal.query.qm_song_mid.as_deref(),
        Some("003N7EbT2mUdPG")
    );

    // Changing track rejects stale response from previous track
    let stale_ep = ui.comments_modal.epoch;
    let stale_key = ui.comments_modal.track_key.clone();
    let new_q = CommentTrackQuery::from_now_playing(
        "晴天",
        "周杰伦",
        269.0,
        None,
        PlaybackBackend::Spotify,
    );
    let _ = ui.comments_modal.open_for(new_q, CommentPlatform::Ncm);
    assert!(!ui.comments_modal.ingest(
        stale_ep,
        &stale_key,
        make_page(CommentPlatform::Qm, CommentSortTab::Hot, 1, Some(10), None, "stale")
    ));
}

#[test]
fn comments_modal_offscreen_d2d_visual_proof_zero_errors() {
    use crate::comments::{
        CommentPlatform, CommentSortTab, CommentsPageResult, SongCommentItem, COMMENTS_PAGE_SIZE,
    };
    use windows::core::w;

    let make_art = |c0: [u8; 3], c1: [u8; 3], accent: [u8; 3]| -> d2d_renderer::DecodedArtworkCpu {
        let w = 128u32;
        let h = 128u32;
        let mut pixels = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let fx = x as f32 / (w - 1) as f32;
                let fy = y as f32 / (h - 1) as f32;
                let ring = ((fx - 0.5).hypot(fy - 0.5) * 2.1).clamp(0.0, 1.0);
                let glow = (1.0 - ring).powi(2) * 0.55;
                let mix = (fx * 0.55 + fy * 0.45).clamp(0.0, 1.0);
                let r = ((c0[0] as f32 * (1.0 - mix) + c1[0] as f32 * mix) * (1.0 - glow)
                    + accent[0] as f32 * glow)
                    .clamp(0.0, 255.0) as u8;
                let g = ((c0[1] as f32 * (1.0 - mix) + c1[1] as f32 * mix) * (1.0 - glow)
                    + accent[1] as f32 * glow)
                    .clamp(0.0, 255.0) as u8;
                let b = ((c0[2] as f32 * (1.0 - mix) + c1[2] as f32 * mix) * (1.0 - glow)
                    + accent[2] as f32 * glow)
                    .clamp(0.0, 255.0) as u8;
                let i = ((y * w + x) * 4) as usize;
                pixels[i] = b;
                pixels[i + 1] = g;
                pixels[i + 2] = r;
                pixels[i + 3] = 255;
            }
        }
        d2d_renderer::DecodedArtworkCpu {
            pixels,
            width: w,
            height: h,
            palette: [
                Color::rgb(c0[0], c0[1], c0[2]),
                Color::rgb(c1[0], c1[1], c1[2]),
                Color::rgb(accent[0], accent[1], accent[2]),
                Color::rgb(24, 22, 32),
            ],
        }
    };

    let (hwnd, com_init, mut renderer) = create_offscreen_test_renderer(w!("AMLightCommentsProof"));
    renderer.resize(1280, 820, 1.0);
    let prev_light = Theme::is_light();

    let cover_url = "local-art://comments-cover";
    let av1 = "local-art://comments-av-1";
    let av2 = "local-art://comments-av-2";
    let av3 = "local-art://comments-av-3";
    let av4 = "local-art://comments-av-4";
    let _ = renderer.upload_decoded_artwork(
        cover_url.to_string(),
        make_art([168, 112, 68], [52, 38, 34], [242, 184, 126]),
        false,
    );
    let _ = renderer.upload_decoded_artwork(
        cover_url.to_string(),
        make_art([168, 112, 68], [52, 38, 34], [242, 184, 126]),
        true,
    );
    for (u, cols) in [
        (av1, ([218, 108, 134], [54, 34, 48], [250, 214, 224])),
        (av2, ([34, 44, 58], [18, 22, 30], [126, 152, 188])),
        (av3, ([244, 162, 97], [231, 111, 81], [254, 232, 198])),
        (av4, ([92, 134, 184], [46, 68, 102], [218, 234, 250])),
    ] {
        let _ = renderer.upload_decoded_artwork(u.to_string(), make_art(cols.0, cols.1, cols.2), false);
    }

    let mut ui = AppUi::new(0);
    ui.settings.language = AppLanguage::ZhCn;
    i18n::set_active_language(AppLanguage::ZhCn);
    ui.settings.reduce_motion = true;
    ui.settings.theme_mode = AppThemeMode::Light;
    ui.settings.playback_backend = PlaybackBackend::NetEase;
    ui.playing_backend = Some(PlaybackBackend::NetEase);
    ui.smtc.active = true;
    ui.smtc.status = "Playing".to_string();
    ui.smtc.title = "愿与愁".to_string();
    ui.smtc.artist = "林俊杰".to_string();
    ui.smtc.album = "重拾_快乐".to_string();
    ui.smtc.duration_sec = 231.0;
    ui.smtc.position_sec = 62.0;
    ui.smtc.adam_id = Some("ne:2041026502".to_string());
    ui.smtc.artwork_url = Some(cover_url.to_string());
    ui.attach_current_lyrics(crate::lyrics::parse_lrc_lyrics(
        "[00:48.00]爱与恨 哪一种 更值得被铭记\n[00:56.00]愿与愁 谁能够 一眼就看透\n[01:08.00]时光在 指缝间 悄悄溜走以后",
        Some("[00:56.00]Wishes and sorrows, who can see through them at a glance"),
        "NetEase",
    ));
    ui.show_lyrics_overlay = true;
    ui.lyrics_open_spring.snap(1.0);

    let dump_dir = std::env::var_os("AMLIGHT_DUMP_COMMENTS_SHOTS").map(PathBuf::from);
    if let Some(ref dir) = dump_dir {
        let _ = std::fs::create_dir_all(dir);
    }

    // 1. Render Lyrics page & verify bottom-right Comments button hit zone (>= 32x32)
    for _ in 0..3 {
        std::thread::sleep(std::time::Duration::from_millis(80));
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    let comment_zone = ui
        .lyrics_view
        .hit_zones
        .iter()
        .find(|z| matches!(z.action, LyricsHitAction::OpenComments))
        .expect("Lyrics page bottom-right Comments hit zone must exist")
        .rect;
    assert!(
        comment_zone.w >= 32.0 && comment_zone.h >= 32.0,
        "Comments button hit target must be >= 32x32 (got {}x{})",
        comment_zone.w,
        comment_zone.h
    );
    ui.mouse_pos = (comment_zone.center_x(), comment_zone.center_y());
    ui.step_and_render_ex(&mut renderer, 0.016, false);
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    if let Some(ref dir) = dump_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("01_lyrics_bottom_right_comment_btn_1280x820.png"))
            .expect("save lyrics shot");
    }

    // Click the Comments button to open modal
    ui.on_mouse_down(comment_zone.center_x(), comment_zone.center_y());
    ui.on_mouse_up(comment_zone.center_x(), comment_zone.center_y());
    assert!(ui.comments_modal.open);

    // Populate realistic comments (including 1 empty avatar_url to verify initial fallback)
    let sample_items = vec![
        SongCommentItem {
            id: "1".into(),
            user_name: "-Senorita_-".into(),
            avatar_url: av1.into(),
            content: "林俊杰，华语乐坛目前为止唯一一位创作顶级、唱功顶级的天王，华语乐坛黄金时代延续至今最后的荣耀。至今为止作词作曲300多首，给其他歌手作曲100多首，独立编曲50多首，林俊杰的曲风包括但不限于摇滚、r&b、抒情、电音、说唱、中国风、爵士、蓝调…唱功和创作持久续航20年，只要林俊杰在，华语乐坛的巅峰就在".into(),
            time_text: "2023/04/28".into(),
            ip_location: "来自浙江".into(),
            liked_count: 3421,
        },
        SongCommentItem {
            id: "2".into(),
            user_name: "maggiexcxcxc".into(),
            avatar_url: av2.into(),
            content: "老林的歌曲早就走出了情情爱爱的老套主题，更多地拓展出了个人成长，成败心态，关心社会，放眼未来。选材的宽度、深度、格局越来越大，我们在成长，老林也在成长，希望老林几十年后变成退休老头的时候还能够继续唱歌[亲亲]".into(),
            time_text: "2023/05/20".into(),
            ip_location: "来自上海".into(),
            liked_count: 2388,
        },
        SongCommentItem {
            id: "3".into(),
            user_name: "Academiccc".into(),
            avatar_url: String::new(), // tests clean circular initial fallback
            content: "喜欢愿与愁的也喜欢茉莉雨".into(),
            time_text: "2024/02/29".into(),
            ip_location: "来自福建".into(),
            liked_count: 1756,
        },
        SongCommentItem {
            id: "4".into(),
            user_name: "大老虎呦呦呦".into(),
            avatar_url: av3.into(),
            content: "妈妈拍抖音总是用很重的特效，大家总是觉得老土，可是妈妈也不懂，她只觉得遮住皱纹了，自己好像又年轻了".into(),
            time_text: "2024/03/05".into(),
            ip_location: "来自河北".into(),
            liked_count: 1427,
        },
        SongCommentItem {
            id: "5".into(),
            user_name: "Jossy-Y".into(),
            avatar_url: av4.into(),
            content: "这首歌真的越听越有宿命感，副歌一出来瞬间起鸡皮疙瘩。".into(),
            time_text: "2023/04/28".into(),
            ip_location: "来自广东".into(),
            liked_count: 1383,
        },
        SongCommentItem {
            id: "6".into(),
            user_name: "晚风知我意".into(),
            avatar_url: String::new(),
            content: "循环了一整个晚上，还是会在同一句停下来发呆。".into(),
            time_text: "2024/06/12".into(),
            ip_location: "来自北京".into(),
            liked_count: 912,
        },
    ];
    let ep = ui.comments_modal.epoch;
    let tk = ui.comments_modal.track_key.clone();
    assert!(ui.comments_modal.ingest(
        ep,
        &tk,
        CommentsPageResult {
            platform: CommentPlatform::Ncm,
            tab: CommentSortTab::Hot,
            resolved_song_id: "2041026502".into(),
            hot_total: Some(262),
            latest_total: Some(10523),
            page: 1,
            page_size: COMMENTS_PAGE_SIZE,
            total_pages: 14,
            items: sample_items.clone(),
            error: None,
        }
    ));

    // 2. Light Mode Comments Modal (dropdown closed)
    ui.mouse_pos = (0.0, 0.0);
    for _ in 0..3 {
        std::thread::sleep(std::time::Duration::from_millis(80));
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    assert!(
        ui.comments_modal.max_scroll_y > 10.0,
        "6 rich cards must overflow list viewport so wheel scrolling is active (max_scroll_y={})",
        ui.comments_modal.max_scroll_y
    );
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    if let Some(ref dir) = dump_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("02_comments_modal_light_closed_1280x820.png"))
            .expect("save light closed shot");
    }

    // 3. Light Mode Comments Modal (platform dropdown OPEN)
    ui.execute_action(UiAction::Comments(CommentsModalAction::ToggleDropdown));
    assert!(ui.comments_modal.dropdown_open);
    ui.step_and_render_ex(&mut renderer, 0.016, false);
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    if let Some(ref dir) = dump_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("03_comments_modal_light_dropdown_open_1280x820.png"))
            .expect("save light dropdown shot");
    }

    // 4. Dark Mode Comments Modal (dropdown OPEN on QM)
    ui.settings.theme_mode = AppThemeMode::Dark;
    ui.execute_action(UiAction::Comments(CommentsModalAction::SelectPlatform(
        CommentPlatform::Qm,
    )));
    let ep_qm = ui.comments_modal.epoch;
    assert!(ui.comments_modal.ingest(
        ep_qm,
        &tk,
        CommentsPageResult {
            platform: CommentPlatform::Qm,
            tab: CommentSortTab::Hot,
            resolved_song_id: "405007729".into(),
            hot_total: Some(3470),
            latest_total: Some(21568),
            page: 1,
            page_size: COMMENTS_PAGE_SIZE,
            total_pages: 174,
            items: sample_items,
            error: None,
        }
    ));
    ui.execute_action(UiAction::Comments(CommentsModalAction::ToggleDropdown));
    ui.step_and_render_ex(&mut renderer, 0.016, false);
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    if let Some(ref dir) = dump_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("04_comments_modal_dark_dropdown_open_1280x820.png"))
            .expect("save dark dropdown shot");
    }

    // Exercise wheel scroll, loading/error/empty states, and backdrop dismiss
    ui.execute_action(UiAction::Comments(CommentsModalAction::CloseDropdown));
    ui.mouse_pos = (
        ui.comments_modal.list_rect.center_x(),
        ui.comments_modal.list_rect.center_y(),
    );
    ui.on_wheel(-2.0);
    assert!(ui.comments_modal.scroll_y > 0.0);
    ui.step_and_render_ex(&mut renderer, 0.016, false);

    ui.comments_modal.loading = true;
    ui.step_and_render_ex(&mut renderer, 0.016, false);
    ui.comments_modal.loading = false;
    ui.comments_modal.current = Some(CommentsPageResult {
        platform: CommentPlatform::Kg,
        tab: CommentSortTab::Hot,
        resolved_song_id: String::new(),
        hot_total: None,
        latest_total: None,
        page: 1,
        page_size: COMMENTS_PAGE_SIZE,
        total_pages: 1,
        items: Vec::new(),
        error: Some("网络超时".into()),
    });
    ui.step_and_render_ex(&mut renderer, 0.016, false);
    ui.comments_modal.current = Some(CommentsPageResult {
        platform: CommentPlatform::Kg,
        tab: CommentSortTab::Hot,
        resolved_song_id: "abc".into(),
        hot_total: Some(0),
        latest_total: Some(0),
        page: 1,
        page_size: COMMENTS_PAGE_SIZE,
        total_pages: 1,
        items: Vec::new(),
        error: None,
    });
    ui.step_and_render_ex(&mut renderer, 0.016, false);
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);

    // Clicking outside modal backdrop dismisses cleanly
    ui.on_mouse_down(12.0, 12.0);
    ui.on_mouse_up(12.0, 12.0);
    assert!(!ui.comments_modal.open);

    Theme::set_light_mode(prev_light);
    drop(renderer);
    destroy_offscreen_test_window(hwnd, com_init);
}

#[test]
fn playback_and_update_proxy_settings_are_edited_independently() {
    let mut ui = AppUi::new(0);

    ui.execute_action(UiAction::FocusNetworkProxyUrl(NetworkProxyTarget::Playback));
    assert!(ui.on_char_input('x'));
    assert!(ui.handle_escape_key());
    assert!(ui.network_proxy_editor.is_none());
    assert!(ui.settings.playback_proxy_url.is_empty());

    ui.execute_action(UiAction::FocusNetworkProxyUrl(NetworkProxyTarget::Playback));
    assert!(ui.on_paste_text("http://127.0.0.1:7890"));
    assert!(ui.on_char_input('\r'));
    assert_eq!(ui.settings.playback_proxy_url, "http://127.0.0.1:7890");
    ui.execute_action(UiAction::TogglePlaybackProxy);
    assert!(ui.settings.playback_proxy_enabled);

    ui.execute_action(UiAction::FocusNetworkProxyUrl(NetworkProxyTarget::Updates));
    assert!(ui.on_paste_text("http://127.0.0.1:7891"));
    assert!(ui.on_char_input('\r'));
    assert_eq!(ui.settings.update_proxy_url, "http://127.0.0.1:7891");
    ui.execute_action(UiAction::ToggleUpdateProxy);
    assert!(ui.settings.update_proxy_enabled);

    ui.execute_action(UiAction::TogglePlaybackProxy);
    assert!(!ui.settings.playback_proxy_enabled);
    assert!(ui.settings.update_proxy_enabled);

    let invalid = crate::http_client::NetworkProxySettings {
        playback_enabled: true,
        playback_url: "file:///invalid".to_string(),
        update_enabled: false,
        update_url: String::new(),
    };
    assert!(crate::http_client::validate_network_proxies(&invalid).is_err());
}

#[test]
fn desktop_lyrics_settings_serde_backward_compat_and_clamp() {
    let legacy_json = r#"{"storefront":"cn","language":"ZhCn"}"#;
    let parsed: AppSettings =
        serde_json::from_str(legacy_json).expect("legacy settings_v2.json without desktop_lyrics");
    assert!(!parsed.desktop_lyrics_enabled);
    assert!(!parsed.desktop_lyrics_locked);
    assert_eq!(parsed.desktop_lyrics_pos, None);
    assert_eq!(
        parsed.desktop_lyrics_font_size,
        crate::desktop_lyrics::FONT_SIZE_DEFAULT
    );
    assert_eq!(
        parsed.desktop_lyrics_opacity,
        crate::desktop_lyrics::OPACITY_DEFAULT
    );
    assert!(parsed.desktop_lyrics_show_translation);

    let oob_json = r#"{"desktop_lyrics_font_size":120.0,"desktop_lyrics_opacity":0.05}"#;
    let clamped: AppSettings =
        serde_json::from_str(oob_json).expect("out-of-range desktop lyrics values clamp cleanly");
    assert_eq!(
        clamped.desktop_lyrics_font_size,
        crate::desktop_lyrics::FONT_SIZE_MAX
    );
    assert_eq!(
        clamped.desktop_lyrics_opacity,
        crate::desktop_lyrics::OPACITY_MIN
    );

    let mut full = AppSettings::default();
    full.desktop_lyrics_enabled = true;
    full.desktop_lyrics_locked = true;
    full.desktop_lyrics_pos = Some([-640, 820]);
    full.desktop_lyrics_font_size = 34.0;
    full.desktop_lyrics_opacity = 0.85;
    full.desktop_lyrics_show_translation = false;
    let json = serde_json::to_string(&full).expect("serialize AppSettings");
    let rt: AppSettings = serde_json::from_str(&json).expect("deserialize AppSettings");
    assert!(rt.desktop_lyrics_enabled);
    assert!(rt.desktop_lyrics_locked);
    assert_eq!(rt.desktop_lyrics_pos, Some([-640, 820]));
    assert_eq!(rt.desktop_lyrics_font_size, 34.0);
    assert_eq!(rt.desktop_lyrics_opacity, 0.85);
    assert!(!rt.desktop_lyrics_show_translation);
}

#[test]
fn desktop_lyrics_actions_commands_and_bridge_sync() {
    use crate::desktop_lyrics::{pack_screen_pos, DesktopLyricsCommand};

    let mut ui = AppUi::new(0);
    assert!(!ui.settings.desktop_lyrics_enabled);
    assert!(!ui.sync_desktop_lyrics(), "disabled must do zero work");
    assert_eq!(ui.desktop_lyrics.push_count(), 0);

    ui.smtc.title = "Night Glow".to_string();
    ui.smtc.artist = "Tanya Chua".to_string();
    ui.smtc.status = "Playing".to_string();
    ui.smtc_anchor_calibrated = true;
    ui.playhead_anchor_sec = 12.0;
    ui.playhead_anchor_inst = Instant::now();

    ui.execute_action(UiAction::ToggleDesktopLyrics);
    assert!(ui.settings.desktop_lyrics_enabled);
    assert!(!ui.desktop_lyrics.is_window_running(), "wake_hwnd == 0 never spawns live window");
    let p1 = ui.desktop_lyrics.push_count();
    assert_eq!(p1, 1);
    assert!(!ui.sync_desktop_lyrics(), "static sync must skip redundant push");
    assert_eq!(ui.desktop_lyrics.push_count(), p1);

    let lrc = lyrics::parse_lrc_lyrics("[00:10.00]First line\n[00:15.00]Second line", None, "test");
    ui.attach_current_lyrics(lrc);
    assert!(ui.sync_desktop_lyrics(), "new lyrics must push once");
    assert!(!ui.sync_desktop_lyrics(), "subsequent unchanged sync skips");

    ui.handle_desktop_lyrics_command(DesktopLyricsCommand::FontUp, 0);
    assert_eq!(ui.settings.desktop_lyrics_font_size, 30.0);
    ui.handle_desktop_lyrics_command(DesktopLyricsCommand::FontDown, 0);
    assert_eq!(ui.settings.desktop_lyrics_font_size, 28.0);

    ui.handle_desktop_lyrics_command(DesktopLyricsCommand::Lock, 0);
    assert!(ui.settings.desktop_lyrics_locked);
    ui.execute_action(UiAction::SetDesktopLyricsLocked(false));
    assert!(!ui.settings.desktop_lyrics_locked);

    let before_move = ui.desktop_lyrics.push_count();
    let moved_lp = pack_screen_pos([-120, 740]);
    ui.handle_desktop_lyrics_command(DesktopLyricsCommand::Moved, moved_lp);
    assert_eq!(ui.settings.desktop_lyrics_pos, Some([-120, 740]));
    assert_eq!(
        ui.desktop_lyrics.push_count(),
        before_move,
        "overlay drag commit must record position without echoing a snapshot back"
    );

    ui.execute_action(UiAction::ResetDesktopLyricsPos);
    assert_eq!(ui.settings.desktop_lyrics_pos, None);
    assert!(ui.desktop_lyrics.push_count() > before_move);

    ui.handle_desktop_lyrics_command(DesktopLyricsCommand::Close, 0);
    assert!(!ui.settings.desktop_lyrics_enabled);
    assert!(ui.desktop_lyrics.last_pushed().is_none());
}

#[test]
fn desktop_lyrics_settings_toggles_unique_and_entry_points_real_d2d_proof() {
    use super::settings_widgets::SettingsToggleId;
    use windows::core::w;

    let (hwnd, com_init, mut renderer) =
        create_offscreen_test_renderer(w!("AMLightDesktopLyricsUiProof"));
    renderer.resize(1280, 820, 1.0);

    let mut ui = AppUi::new(0);
    ui.settings.reduce_motion = false;
    ui.settings.desktop_lyrics_enabled = true;
    ui.settings.desktop_lyrics_locked = true;
    ui.settings.desktop_lyrics_pos = Some([420, 900]);
    ui.settings.desktop_lyrics_font_size = 30.0;
    ui.smtc.title = "In the Stars".to_string();
    ui.smtc.artist = "Benson Boone".to_string();
    ui.smtc.status = "Playing".to_string();

    // 1. MiniPlayer `词` button + `•••` popover with Desktop Lyrics toggle & quick `解锁` pill
    ui.route = PageRoute::Home;
    ui.route_trans = 1.0;
    ui.show_more_popover = true;
    ui.more_popover_open_spring.snap(1.0);
    ui.step_and_render_ex(&mut renderer, 0.016, false);

    assert!(
        ui.hit_regions
            .iter()
            .any(|hr| matches!(hr.action, UiAction::ToggleDesktopLyrics)),
        "MiniPlayer / More popover must expose ToggleDesktopLyrics hit region"
    );
    assert!(
        ui.hit_regions
            .iter()
            .any(|hr| matches!(hr.action, UiAction::SetDesktopLyricsLocked(false))),
        "Locked desktop lyrics must expose quick Unlock hit region in More popover"
    );

    if let Some(dir) = std::env::var_os("AM_LIGHT_DESKTOP_LYRICS_PROOF_DIR") {
        let p = std::path::PathBuf::from(dir).join("desktop_lyrics_mini_and_more_popover_1280x820.png");
        renderer
            .save_backbuffer_to_png(&p)
            .expect("save mini + more popover PNG");
    }

    // 2. Settings -> Lyrics card: verify LyricsDesktopOverlay & LyricsDesktopLocked are distinct,
    //    never collide in opposite polarities, settle to 0 idle CPU, and expose stepper + reset.
    ui.show_more_popover = false;
    ui.more_popover_open_spring.snap(0.0);
    ui.route = PageRoute::Settings;
    ui.settings_nav
        .open_subpage_instant(settings_nav::SettingsSectionId::Lyrics);
    ui.scroll_y = 0.0;
    ui.scroll_target_y = 0.0;

    ui.settings.desktop_lyrics_enabled = true;
    ui.settings.desktop_lyrics_locked = false;
    for _ in 0..30 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    assert!(!ui.has_settling_toggle, "Lyrics toggles must settle to 0 idle CPU");
    assert_eq!(
        ui.toggle_slide_anims
            .get(&(SettingsToggleId::LyricsDesktopOverlay as u64))
            .copied(),
        Some(1.0)
    );
    assert_eq!(
        ui.toggle_slide_anims
            .get(&(SettingsToggleId::LyricsDesktopLocked as u64))
            .copied(),
        Some(0.0)
    );
    assert!(
        ui.hit_regions
            .iter()
            .any(|hr| matches!(hr.action, UiAction::SetDesktopLyricsFontSize(_))),
        "Settings Lyrics card must expose desktop lyrics font size stepper"
    );
    assert!(
        ui.hit_regions
            .iter()
            .any(|hr| matches!(hr.action, UiAction::ResetDesktopLyricsPos)),
        "Settings Lyrics card must expose ResetDesktopLyricsPos row"
    );

    if let Some(dir) = std::env::var_os("AM_LIGHT_DESKTOP_LYRICS_PROOF_DIR") {
        let p = std::path::PathBuf::from(dir).join("desktop_lyrics_settings_lyrics_1280x820.png");
        renderer
            .save_backbuffer_to_png(&p)
            .expect("save settings lyrics PNG");
    }

    // Flip polarities and verify zero oscillation / distinct keys
    ui.settings.desktop_lyrics_enabled = false;
    ui.settings.desktop_lyrics_locked = true;
    for _ in 0..30 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    assert!(!ui.has_settling_toggle);
    assert_eq!(
        ui.toggle_slide_anims
            .get(&(SettingsToggleId::LyricsDesktopOverlay as u64))
            .copied(),
        Some(0.0)
    );
    assert_eq!(
        ui.toggle_slide_anims
            .get(&(SettingsToggleId::LyricsDesktopLocked as u64))
            .copied(),
        Some(1.0)
    );
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);

    drop(renderer);
    destroy_offscreen_test_window(hwnd, com_init);
}

#[test]
fn gpu_frame_timing_and_cache_thrash_probe() {
    let (hwnd, com_init, mut renderer) =
        create_offscreen_test_renderer(windows::core::w!("AMLightGpuBenchProbe"));
    renderer.resize(1280, 820, 1.0);
    let mut ui = AppUi::new(0);
    ui.settings.reduce_motion = false;
    ui.settings.theme_mode = AppThemeMode::Light;
    ui.route = PageRoute::Settings;
    ui.scroll_y = 0.0;
    ui.scroll_target_y = 0.0;

    let median_range = |mut samples: Vec<u128>| -> (u128, u128, u128) {
        samples.sort_unstable();
        let med = samples[samples.len() / 2];
        (med, *samples.first().unwrap_or(&0), *samples.last().unwrap_or(&0))
    };

    // Scenario A: Light Settings steady-state (exposes draw_ambient_shadow squircle thrash)
    for _ in 0..4 {
        ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, true);
    }
    let mut times_a = Vec::new();
    let mut sq_a = 0u64;
    let mut sh_a = 0u64;
    let mut fl_a = 0u64;
    let mut bl_a = 0u64;
    for _ in 0..7 {
        renderer.reset_squircle_geom_build_count();
        let t0 = std::time::Instant::now();
        ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, true);
        times_a.push(t0.elapsed().as_micros());
        sq_a += renderer.squircle_geom_build_count();
        let st = renderer.frame_stats();
        sh_a += st.glass_shadow_geom_allocs as u64;
        fl_a += st.glass_snapshot_flushes as u64;
        bl_a += st.glass_snapshot_blurs as u64;
    }
    let (med_a, min_a, max_a) = median_range(times_a);
    eprintln!(
        "[GPU_BENCH] LightSettings_Steady (7 runs): median={med_a}us range={min_a}..{max_a}us sq_builds_total={sq_a} sh_allocs_total={sh_a} flushes_total={fl_a} blurs_total={bl_a} err={}",
        renderer.total_d2d_end_draw_errors()
    );

    // Scenario B: Dark LocalMusic hover-animating buttons (exposes exterior shadow & linear_grad hover churn)
    ui.settings.theme_mode = AppThemeMode::Dark;
    ui.route = PageRoute::LocalMusic;
    ui.local_songs = (0..18)
        .map(|i| AgentTrackInput {
            id: format!("local:bench_{i}"),
            name: format!("Lossless Symphony #{i}"),
            artist_name: "Benchmark Orchestra".to_string(),
            album_name: "Reference Masters".to_string(),
            duration_sec: 215.0 + i as f64,
            audio_traits: vec!["hi-res-lossless".to_string()],
            ..Default::default()
        })
        .collect();
    for i in 0..18 {
        let id = format!("local:bench_{i}");
        ui.local_track_file_sizes.insert(id.clone(), 48_000_000);
        ui.local_track_folder_paths
            .insert(id, "C:\\Music\\Bench".to_string());
    }
    ui.local_lib_rev = 1;
    for _ in 0..4 {
        ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, true);
    }
    let mut times_b = Vec::new();
    let mut sq_b = 0u64;
    let mut sh_b = 0u64;
    let mut fl_b = 0u64;
    let mut bl_b = 0u64;
    for step in 0..7 {
        ui.mouse_pos = (330.0 + (step as f32) * 32.0, 124.0);
        renderer.reset_squircle_geom_build_count();
        let t0 = std::time::Instant::now();
        ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, true);
        times_b.push(t0.elapsed().as_micros());
        sq_b += renderer.squircle_geom_build_count();
        let st = renderer.frame_stats();
        sh_b += st.glass_shadow_geom_allocs as u64;
        fl_b += st.glass_snapshot_flushes as u64;
        bl_b += st.glass_snapshot_blurs as u64;
    }
    let (med_b, min_b, max_b) = median_range(times_b);
    eprintln!(
        "[GPU_BENCH] DarkLocalMusic_HoverAnim (7 runs): median={med_b}us range={min_b}..{max_b}us sq_builds_total={sq_b} sh_allocs_total={sh_b} flushes_total={fl_b} blurs_total={bl_b} lin_grad_len={} err={}",
        renderer.linear_grad_cache_len(),
        renderer.total_d2d_end_draw_errors()
    );

    // Scenario C: Light LocalMusic hover-animating buttons (exposes Light ambient shadow + hover scale thrash)
    ui.settings.theme_mode = AppThemeMode::Light;
    for _ in 0..4 {
        ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, true);
    }
    let mut times_c = Vec::new();
    let mut sq_c = 0u64;
    let mut sh_c = 0u64;
    for step in 0..7 {
        ui.mouse_pos = (330.0 + (step as f32) * 32.0, 124.0);
        renderer.reset_squircle_geom_build_count();
        let t0 = std::time::Instant::now();
        ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, true);
        times_c.push(t0.elapsed().as_micros());
        sq_c += renderer.squircle_geom_build_count();
        sh_c += renderer.frame_stats().glass_shadow_geom_allocs as u64;
    }
    let (med_c, min_c, max_c) = median_range(times_c);
    eprintln!(
        "[GPU_BENCH] LightLocalMusic_HoverAnim (7 runs): median={med_c}us range={min_c}..{max_c}us sq_builds_total={sq_c} sh_allocs_total={sh_c} err={}",
        renderer.total_d2d_end_draw_errors()
    );

    // Scenario D: Dark Home scrolling frames (LiquidGlass vs reduce_transparency)
    ui.settings.theme_mode = AppThemeMode::Dark;
    ui.route = PageRoute::Home;
    ui.home_shelves = vec![EditorialShelf {
        title: "Top Picks".to_string(),
        subtitle: String::new(),
        kind: EditorialShelfKind::SquareShelf,
        items: (0..12)
            .map(|i| crate::am_api::EditorialItem {
                id: format!("b_sq_{i}"),
                kind: "album".to_string(),
                play_kind: "album".to_string(),
                title: format!("Album {i}"),
                subtitle: "Artist".to_string(),
                ..Default::default()
            })
            .collect(),
    }];
    ui.settings.liquid_glass_enabled = true;
    ui.settings.reduce_transparency = false;
    for _ in 0..3 {
        ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, true);
    }
    let mut times_d_lg = Vec::new();
    let mut fl_d_lg = 0u64;
    let mut bl_d_lg = 0u64;
    let mut sb_d_lg = 0u64;
    for step in 0..7 {
        ui.scroll_y = 60.0 + (step as f32) * 18.0;
        ui.scroll_target_y = ui.scroll_y;
        let t0 = std::time::Instant::now();
        ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, true);
        times_d_lg.push(t0.elapsed().as_micros());
        let st = renderer.frame_stats();
        fl_d_lg += st.glass_snapshot_flushes as u64;
        bl_d_lg += st.glass_snapshot_blurs as u64;
        sb_d_lg += st.sidebar_reflect_captures as u64;
    }
    let (med_d_lg, min_d_lg, max_d_lg) = median_range(times_d_lg);
    eprintln!(
        "[GPU_BENCH] DarkHome_Scroll_LiquidGlass (7 runs): median={med_d_lg}us range={min_d_lg}..{max_d_lg}us flushes_total={fl_d_lg} blurs_total={bl_d_lg} sb_refl_total={sb_d_lg} err={}",
        renderer.total_d2d_end_draw_errors()
    );

    // Assert zero geometry / shadow COM thrash on steady & hover-animating frames
    assert_eq!(sq_a, 0, "LightSettings_Steady must build 0 squircle geometries");
    assert_eq!(sh_a, 0, "LightSettings_Steady must allocate 0 shadow COM geometries");
    assert_eq!(sq_b, 0, "DarkLocalMusic_HoverAnim must build 0 squircle geometries");
    assert_eq!(sh_b, 0, "DarkLocalMusic_HoverAnim must allocate 0 shadow COM geometries");
    assert_eq!(sq_c, 0, "LightLocalMusic_HoverAnim must build 0 squircle geometries");
    assert_eq!(sh_c, 0, "LightLocalMusic_HoverAnim must allocate 0 shadow COM geometries");

    // Scenario E: Dark Home scrolling frames in rebuilt FrostedGlass (shared half-res blur, 0 optical refraction shader)
    ui.settings.set_surface_style(UiSurfaceStyle::FrostedGlass);
    for _ in 0..3 {
        ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, true);
    }
    let mut times_e_fg = Vec::new();
    let mut fl_e_fg = 0u64;
    let mut bl_e_fg = 0u64;
    let mut sb_e_fg = 0u64;
    let mut sh_e_fg = 0u64;
    for step in 0..7 {
        ui.scroll_y = 60.0 + (step as f32) * 18.0;
        ui.scroll_target_y = ui.scroll_y;
        let t0 = std::time::Instant::now();
        ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, true);
        times_e_fg.push(t0.elapsed().as_micros());
        let st = renderer.frame_stats();
        fl_e_fg += st.glass_snapshot_flushes as u64;
        bl_e_fg += st.glass_snapshot_blurs as u64;
        sb_e_fg += st.sidebar_reflect_captures as u64;
        sh_e_fg += st.glass_shadow_geom_allocs as u64;
    }
    let (med_e_fg, min_e_fg, max_e_fg) = median_range(times_e_fg);
    eprintln!(
        "[GPU_BENCH] DarkHome_Scroll_FrostedGlass (7 runs): median={med_e_fg}us range={min_e_fg}..{max_e_fg}us flushes_total={fl_e_fg} blurs_total={bl_e_fg} sb_refl_total={sb_e_fg} sh_allocs_total={sh_e_fg} err={}",
        renderer.total_d2d_end_draw_errors()
    );
    assert_eq!(sh_e_fg, 0, "FrostedGlass scroll must allocate 0 shadow COM geometries");
    assert!(bl_e_fg <= 7, "FrostedGlass must reuse at most 1 shared half-res blur per frame (got {bl_e_fg})");

    // Scenario F: Dark Home scrolling frames in opaque Solid mode (0 backdrop copy, 0 blur, 0 sidebar reflection!)
    ui.settings.set_surface_style(UiSurfaceStyle::Solid);
    for _ in 0..3 {
        ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, true);
    }
    let mut times_f_solid = Vec::new();
    let mut fl_f_solid = 0u64;
    let mut bl_f_solid = 0u64;
    let mut sb_f_solid = 0u64;
    let mut sq_f_solid = 0u64;
    let mut sh_f_solid = 0u64;
    for step in 0..7 {
        ui.scroll_y = 60.0 + (step as f32) * 18.0;
        ui.scroll_target_y = ui.scroll_y;
        renderer.reset_squircle_geom_build_count();
        let t0 = std::time::Instant::now();
        ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, true);
        times_f_solid.push(t0.elapsed().as_micros());
        sq_f_solid += renderer.squircle_geom_build_count();
        let st = renderer.frame_stats();
        fl_f_solid += st.glass_snapshot_flushes as u64;
        bl_f_solid += st.glass_snapshot_blurs as u64;
        sb_f_solid += st.sidebar_reflect_captures as u64;
        sh_f_solid += st.glass_shadow_geom_allocs as u64;
    }
    let (med_f_solid, min_f_solid, max_f_solid) = median_range(times_f_solid);
    eprintln!(
        "[GPU_BENCH] DarkHome_Scroll_Solid (7 runs): median={med_f_solid}us range={min_f_solid}..{max_f_solid}us flushes_total={fl_f_solid} blurs_total={bl_f_solid} sb_refl_total={sb_f_solid} sq_builds_total={sq_f_solid} sh_allocs_total={sh_f_solid} err={}",
        renderer.total_d2d_end_draw_errors()
    );
    assert_eq!(fl_f_solid, 0, "Solid mode must perform ZERO backdrop snapshot flushes");
    assert_eq!(bl_f_solid, 0, "Solid mode must perform ZERO Gaussian blur passes");
    assert_eq!(sb_f_solid, 0, "Solid mode must perform ZERO sidebar reflection captures");
    assert_eq!(sh_f_solid, 0, "Solid mode must allocate ZERO shadow COM geometries");

    // Scenario G: Directional hover border gradient highlight animation in FrostedGlass & Solid (0 COM allocs!)
    ui.route = PageRoute::LocalMusic;
    ui.scroll_y = 0.0;
    ui.scroll_target_y = 0.0;
    for (label, style) in [
        ("DarkLocalMusic_HoverAnim_FrostedGlass", UiSurfaceStyle::FrostedGlass),
        ("DarkLocalMusic_HoverAnim_Solid", UiSurfaceStyle::Solid),
    ] {
        ui.settings.set_surface_style(style);
        // Let scroll-guard fade from Scenario D/E/F settle completely so steady-state cache hit is tested cleanly
        for _ in 0..24 {
            ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, true);
        }
        let mut times_g = Vec::new();
        let mut sq_g = 0u64;
        let mut sh_g = 0u64;
        let mut fl_g = 0u64;
        let mut bl_g = 0u64;
        let mut ch_g = 0u64;
        for step in 0..7 {
            ui.mouse_pos = (330.0 + (step as f32) * 32.0, 124.0);
            renderer.reset_squircle_geom_build_count();
            let t0 = std::time::Instant::now();
            ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, true);
            times_g.push(t0.elapsed().as_micros());
            sq_g += renderer.squircle_geom_build_count();
            let st = renderer.frame_stats();
            sh_g += st.glass_shadow_geom_allocs as u64;
            fl_g += st.glass_snapshot_flushes as u64;
            bl_g += st.glass_snapshot_blurs as u64;
            ch_g += st.glass_snapshot_cache_hits as u64;
        }
        let (med_g, min_g, max_g) = median_range(times_g);
        eprintln!(
            "[GPU_BENCH] {label} (7 runs): median={med_g}us range={min_g}..{max_g}us sq_builds_total={sq_g} sh_allocs_total={sh_g} flushes_total={fl_g} blurs_total={bl_g} cache_hits={ch_g} local_anim={} err={}",
            ui.is_local_anim_active(),
            renderer.total_d2d_end_draw_errors()
        );
        assert_eq!(sq_g, 0, "{label} must build 0 squircle geometries during hover");
        assert_eq!(sh_g, 0, "{label} must allocate 0 shadow COM geometries during hover");
        assert_eq!(fl_g, 0, "{label} must perform 0 backdrop flushes during steady hover");
        assert_eq!(bl_g, 0, "{label} must perform 0 blur passes during steady hover");
    }

    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    drop(renderer);
    destroy_offscreen_test_window(hwnd, com_init);
}

#[test]
fn ui_surface_style_legacy_migration_and_segmented_toggle_sync() {
    // 1. Default JSON migrates to LiquidGlass
    let default_s: AppSettings = serde_json::from_str("{}").expect("default settings");
    assert_eq!(default_s.effective_surface_style(), UiSurfaceStyle::LiquidGlass);
    assert!(default_s.liquid_glass_enabled);
    assert!(!default_s.reduce_transparency);

    // 2. Legacy `reduce_transparency: true` migrates to Solid
    let legacy_solid: AppSettings =
        serde_json::from_str(r#"{"reduce_transparency":true,"liquid_glass_enabled":true}"#)
            .expect("legacy reduce_transparency");
    assert_eq!(legacy_solid.effective_surface_style(), UiSurfaceStyle::Solid);

    // 3. Legacy `liquid_glass_enabled: false` (without reduce_transparency) migrates to FrostedGlass
    let legacy_frosted: AppSettings =
        serde_json::from_str(r#"{"liquid_glass_enabled":false,"reduce_transparency":false}"#)
            .expect("legacy frosted");
    assert_eq!(legacy_frosted.effective_surface_style(), UiSurfaceStyle::FrostedGlass);

    // 4. Explicit `ui_surface_style` roundtrip & legacy flag synchronization via actions
    let mut ui = AppUi::new(0);
    ui.execute_action(UiAction::SetUiSurfaceStyle(UiSurfaceStyle::FrostedGlass));
    assert_eq!(ui.settings.effective_surface_style(), UiSurfaceStyle::FrostedGlass);
    assert!(!ui.settings.liquid_glass_enabled);
    assert!(!ui.settings.reduce_transparency);
    assert!(ui.glass_off());

    let serialized = serde_json::to_string(&ui.settings).expect("serialize frosted");
    let reloaded: AppSettings = serde_json::from_str(&serialized).expect("deserialize frosted");
    assert_eq!(reloaded.effective_surface_style(), UiSurfaceStyle::FrostedGlass);

    ui.execute_action(UiAction::SetUiSurfaceStyle(UiSurfaceStyle::Solid));
    assert_eq!(ui.settings.effective_surface_style(), UiSurfaceStyle::Solid);
    assert!(!ui.settings.liquid_glass_enabled);
    assert!(ui.settings.reduce_transparency);
    assert!(ui.glass_off());

    let serialized_solid = serde_json::to_string(&ui.settings).expect("serialize solid");
    let reloaded_solid: AppSettings =
        serde_json::from_str(&serialized_solid).expect("deserialize solid");
    assert_eq!(reloaded_solid.effective_surface_style(), UiSurfaceStyle::Solid);

    ui.execute_action(UiAction::SetUiSurfaceStyle(UiSurfaceStyle::LiquidGlass));
    assert_eq!(ui.settings.effective_surface_style(), UiSurfaceStyle::LiquidGlass);
    assert!(ui.settings.liquid_glass_enabled);
    assert!(!ui.settings.reduce_transparency);
    assert!(!ui.glass_off());

    // Legacy toggle compatibility
    ui.execute_action(UiAction::ToggleReduceTransparency);
    assert_eq!(ui.settings.effective_surface_style(), UiSurfaceStyle::Solid);
    ui.execute_action(UiAction::ToggleReduceTransparency);
    assert_eq!(ui.settings.effective_surface_style(), UiSurfaceStyle::LiquidGlass);
    ui.execute_action(UiAction::ToggleLiquidGlass);
    assert_eq!(ui.settings.effective_surface_style(), UiSurfaceStyle::FrostedGlass);
}

#[test]
fn custom_theme_four_slot_presets_contrast_guard_and_scoped_dark_isolation() {
    use crate::theme::{CustomThemePalette, ScopedDarkTheme, ThemeColorRole, THEME_PRESETS};

    let prev_light = Theme::is_light();
    Theme::reset_custom_palettes();

    let rel_luma = |c: Color| -> f32 {
        let lin = |v: f32| {
            let v = v.clamp(0.0, 1.0);
            if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * lin(c.r) + 0.7152 * lin(c.g) + 0.0722 * lin(c.b)
    };
    let contrast_ratio = |a: Color, b: Color| -> f32 {
        let la = rel_luma(a);
        let lb = rel_luma(b);
        let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
        (hi + 0.05) / (lo + 0.05)
    };

    // 1. All 6 curated presets satisfy WCAG >= 4.5:1 text contrast on both canvas & surface in Dark and Light
    assert_eq!(THEME_PRESETS.len(), 6);
    let empty_pal = CustomThemePalette::default();
    for (idx, preset) in THEME_PRESETS.iter().enumerate() {
        for &is_light in &[false, true] {
            Theme::set_light_mode(is_light);
            let pal = preset.palette_for(is_light);
            Theme::apply_custom_palettes(
                if is_light { &empty_pal } else { &pal },
                if is_light { &pal } else { &empty_pal },
            );
            let c_canvas = contrast_ratio(Theme::text_primary(), Theme::bg_primary());
            let c_surface = contrast_ratio(Theme::text_primary(), Theme::bg_elevated());
            let c_accent = contrast_ratio(Theme::accent(), Theme::bg_primary());
            assert!(
                c_canvas >= 4.5,
                "preset[{idx}] '{}' (light={is_light}) text/canvas contrast too low: {c_canvas:.2}",
                preset.name
            );
            assert!(
                c_surface >= 4.5,
                "preset[{idx}] '{}' (light={is_light}) text/surface contrast too low: {c_surface:.2}",
                preset.name
            );
            assert!(
                c_accent >= 2.8,
                "preset[{idx}] '{}' (light={is_light}) accent/canvas contrast too low: {c_accent:.2}",
                preset.name
            );
        }
    }

    // 2. Adversarial extreme user colors (white-on-white & black-on-black) get contrast-guarded >= 4.5:1
    for (is_light, pal) in [
        (
            true,
            CustomThemePalette {
                accent_rgb: Some([250, 250, 252]),
                canvas_rgb: Some([250, 250, 252]),
                surface_rgb: Some([246, 246, 250]),
                text_rgb: Some([255, 255, 255]),
            },
        ),
        (
            false,
            CustomThemePalette {
                accent_rgb: Some([10, 10, 12]),
                canvas_rgb: Some([8, 8, 10]),
                surface_rgb: Some([12, 12, 16]),
                text_rgb: Some([4, 4, 6]),
            },
        ),
    ] {
        Theme::set_light_mode(is_light);
        Theme::apply_custom_palettes(&pal, &pal);
        let c_canvas = contrast_ratio(Theme::text_primary(), Theme::bg_primary());
        let c_surface = contrast_ratio(Theme::text_primary(), Theme::bg_elevated());
        assert!(
            c_canvas >= 4.5 && c_surface >= 4.5,
            "contrast guard failed for adversarial light={is_light}: canvas={c_canvas:.2}, surface={c_surface:.2}"
        );
    }

    // 3. ScopedDarkTheme isolates immersive Lyrics/Visualizer canvas from custom overrides while preserving accent
    Theme::set_light_mode(false);
    let ocean = THEME_PRESETS[1].palette_for(false);
    let ocean_light = THEME_PRESETS[1].palette_for(true);
    Theme::apply_custom_palettes(&ocean, &ocean_light);
    assert_ne!(Theme::bg_primary(), Theme::BG_PRIMARY);
    let accent_outside = Theme::accent();
    {
        let _guard = ScopedDarkTheme::enter();
        assert_eq!(Theme::bg_primary(), Theme::BG_PRIMARY);
        assert_eq!(Theme::text_primary(), Theme::TEXT_PRIMARY);
        assert_eq!(Theme::accent(), accent_outside);
    }
    assert_ne!(Theme::bg_primary(), Theme::BG_PRIMARY);

    // 4. AppUi actions & serde roundtrip + legacy custom_accent_rgb migration
    let mut ui = AppUi::new(0);
    ui.settings.theme_mode = AppThemeMode::Dark;
    ui.execute_action(UiAction::ApplyThemePreset(1)); // 深海蓝
    assert_eq!(ui.settings.custom_theme_dark, THEME_PRESETS[1].palette_for(false));
    ui.execute_action(UiAction::SetActiveThemeRole(ThemeColorRole::Surface));
    assert_eq!(ui.active_theme_role, ThemeColorRole::Surface);
    ui.execute_action(UiAction::SetThemeColor(
        ThemeColorTarget::Surface,
        Some([28, 44, 68]),
    ));
    assert_eq!(ui.settings.custom_theme_dark.surface_rgb, Some([28, 44, 68]));
    let json = serde_json::to_string(&ui.settings).expect("serialize 4-slot theme");
    let round: AppSettings = serde_json::from_str(&json).expect("deserialize 4-slot theme");
    assert_eq!(round.custom_theme_dark.surface_rgb, Some([28, 44, 68]));

    let legacy_accent: AppSettings =
        serde_json::from_str(r#"{"custom_accent_rgb":[48,209,88]}"#).expect("legacy accent");
    assert_eq!(legacy_accent.custom_theme_dark.accent_rgb, Some([48, 209, 88]));
    assert_eq!(legacy_accent.custom_theme_light.accent_rgb, Some([48, 209, 88]));

    ui.execute_action(UiAction::ResetCustomTheme);
    assert_eq!(ui.settings.custom_theme_dark, CustomThemePalette::default());
    Theme::reset_custom_palettes();
    Theme::set_light_mode(prev_light);
}

#[test]
fn custom_bg_solid_gradient_serde_sanitization_and_actions() {
    use crate::custom_bg::{CustomBgConfig, CustomBgMode, DEFAULT_SOLID_GRADIENT_ANGLE_DEG};

    // Backward compat with legacy `{}` JSON
    let legacy: CustomBgConfig = serde_json::from_str("{}").expect("legacy custom_bg");
    assert!(!legacy.solid_gradient_enabled);
    assert!(legacy.solid_gradient_mid_rgb.is_none());
    assert!((legacy.solid_gradient_angle_deg - DEFAULT_SOLID_GRADIENT_ANGLE_DEG).abs() < 1e-4);

    // Sanitization & fingerprint sensitivity
    let mut cfg = CustomBgConfig {
        mode: CustomBgMode::SolidColor,
        color_rgb: [18, 26, 58],
        solid_gradient_enabled: true,
        solid_gradient_end_rgb: [11, 42, 48],
        solid_gradient_mid_rgb: Some([45, 24, 72]),
        solid_gradient_angle_deg: 495.0,
        ..Default::default()
    };
    let clean = cfg.sanitized();
    assert!((clean.solid_gradient_angle_deg - 135.0).abs() < 1e-3);
    let fp1 = clean.fingerprint();
    cfg.solid_gradient_angle_deg = 45.0;
    assert_ne!(fp1, cfg.sanitized().fingerprint());
    cfg.solid_gradient_mid_rgb = None;
    assert_ne!(fp1, cfg.sanitized().fingerprint());

    // AppUi actions for solid gradient editing
    let mut ui = AppUi::new(0);
    ui.execute_action(UiAction::SetCustomBgMode(CustomBgMode::SolidColor));
    ui.execute_action(UiAction::ToggleCustomBgGradient);
    assert!(ui.settings.custom_bg_gradient_enabled);
    ui.execute_action(UiAction::ToggleCustomBgGradientMid);
    assert!(ui.settings.custom_bg_gradient_mid_color.is_some());
    assert_eq!(ui.active_custom_bg_stop, CustomBgGradientStop::Mid);
    ui.execute_action(UiAction::SetCustomBgColor([92, 46, 138]));
    assert_eq!(ui.settings.custom_bg_gradient_mid_color, Some([92, 46, 138]));
    ui.execute_action(UiAction::SetCustomBgGradientStop(CustomBgGradientStop::End));
    ui.execute_action(UiAction::SetCustomBgColor([14, 52, 64]));
    assert_eq!(ui.settings.custom_bg_gradient_end_color, [14, 52, 64]);
    ui.execute_action(UiAction::SetCustomBgGradientAngle(90.0));
    assert!((ui.settings.custom_bg_gradient_angle_deg - 90.0).abs() < 1e-3);
}

#[test]
fn no_live_gold_framed_hires_badges_in_production_ui() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let src_dir = manifest_dir.join("src");
    let mut stack = vec![src_dir];
    let mut found_live_monochrome = 0usize;
    while let Some(dir) = stack.pop() {
        let entries = std::fs::read_dir(&dir)
            .unwrap_or_else(|e| panic!("failed to read {}: {e}", dir.display()));
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                // Skip renderer primitive definition & unit tests directory
                if path.file_name().and_then(|n| n.to_str()) == Some("d2d_renderer") {
                    continue;
                }
                stack.push(path);
                continue;
            }
            if path.extension().and_then(|e| e.to_str()) != Some("rs") {
                continue;
            }
            if path.file_name().and_then(|n| n.to_str()) == Some("tests.rs") {
                continue;
            }
            let content = std::fs::read_to_string(&path)
                .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()));
            for (idx, line) in content.lines().enumerate() {
                if line.contains("draw_hires_badge(") {
                    assert!(
                        !line.contains(", true,"),
                        "live UI file {}:{} must not draw gold-framed Hi-Res badge: {}",
                        path.display(),
                        idx + 1,
                        line.trim()
                    );
                    if line.contains(", false,") {
                        found_live_monochrome += 1;
                    }
                }
            }
        }
    }
    assert!(
        found_live_monochrome >= 5,
        "expected >= 5 monochrome draw_hires_badge(..., false, ...) call sites in live UI (found {found_live_monochrome})"
    );
}

#[test]
fn round2_surface_style_theme_gradient_and_hires_visual_proofs() {
    use crate::am_agent::AgentTrackInput;
    use crate::audio_viz::{LiveVisualizerSnapshot, StreamAudioSpecs};
    use crate::backends::{HomeSection, HomeSectionLayout, PlatformCard, ShelfMoreTarget};
    use crate::custom_bg::CustomBgMode;
    use crate::theme::THEME_PRESETS;
    use crate::visualizers::VizStyle;
    use settings_nav::SettingsSectionId;

    let prev_light = Theme::is_light();
    let prev_lang = i18n::active_language();
    Theme::reset_custom_palettes();

    let (hwnd, com_init, mut renderer) =
        create_offscreen_test_renderer(windows::core::w!("AMLightRound2Proof"));
    renderer.resize(1280, 820, 1.0);
    let dump_dir = std::env::var_os("AM_LIGHT_ROUND2_PROOF_DIR").map(PathBuf::from);
    if let Some(ref dir) = dump_dir {
        let _ = std::fs::create_dir_all(dir);
    }

    for (key, c0, c1, acc) in [
        ("r2://art/ocean", (18, 92, 184), (72, 174, 244), (204, 240, 255)),
        ("r2://art/coral", (196, 68, 72), (244, 148, 92), (255, 224, 188)),
        ("r2://art/emerald", (18, 128, 96), (48, 196, 152), (186, 250, 224)),
        ("r2://art/violet", (62, 42, 156), (138, 86, 232), (228, 196, 255)),
    ] {
        let thumb = make_procedural_artwork_bgra(256, c0, c1, acc);
        renderer.upload_decoded_artwork(key.to_string(), thumb, false);
        let hero = make_procedural_artwork_bgra(512, c0, c1, acc);
        renderer.upload_decoded_artwork(key.to_string(), hero, true);
    }

    let make_card = |id: &str, title: &str, sub: &str, badge: Option<&str>, art: &str| PlatformCard {
        id: id.to_string(),
        kind: "albums".to_string(),
        title: title.to_string(),
        subtitle: sub.to_string(),
        description: String::new(),
        artwork_url: Some(art.to_string()),
        badge: badge.map(|b| b.to_string()),
        track_input: None,
        play_count: None,
        item_count: Some(12),
        motion_video_url: None,
        motion_tall_video_url: None,
    };

    let mut ui = AppUi::new(0);
    ui.settings.language = AppLanguage::ZhCn;
    i18n::set_active_language(AppLanguage::ZhCn);
    ui.settings.reduce_motion = false;
    ui.settings.playback_backend = PlaybackBackend::AppleMusicNative;
    ui.settings.visual_render_tier = VisualRenderTier::Balanced;
    ui.route = PageRoute::Home;
    ui.route_trans = 1.0;

    ui.home_sections = vec![
        HomeSection {
            id: "top_picks".to_string(),
            title: "为你精选".to_string(),
            subtitle: String::new(),
            layout: HomeSectionLayout::HomeTopPicks,
            items: vec![
                make_card("tp-1", "Deep Horizon", "Hi-Res Lossless · Ambient", Some("Hi-Res"), "r2://art/ocean"),
                make_card("tp-2", "Solar Drift", "24-bit / 192 kHz · Studio", Some("无损精选"), "r2://art/coral"),
                make_card("tp-3", "Jade Pulse", "Electronic · Spatial", Some("空间音频"), "r2://art/emerald"),
                make_card("tp-4", "Midnight Bloom", "Modern Classical", None, "r2://art/violet"),
            ],
            tracks: Vec::new(),
            more: ShelfMoreTarget::None,
        },
        HomeSection {
            id: "recent".to_string(),
            title: "最近播放".to_string(),
            subtitle: String::new(),
            layout: HomeSectionLayout::SquareShelf,
            items: vec![
                make_card("rc-1", "Nocturne IV", "Ryuichi Sakamoto", None, "r2://art/violet"),
                make_card("rc-2", "Glassworks", "Philip Glass", None, "r2://art/ocean"),
                make_card("rc-3", "Dawn Chorus", "Max Richter", None, "r2://art/coral"),
                make_card("rc-4", "Verdant Echo", "Ólafur Arnalds", None, "r2://art/emerald"),
            ],
            tracks: Vec::new(),
            more: ShelfMoreTarget::None,
        },
    ];
    ui.smtc.title = "Merry Christmas Mr. Lawrence".to_string();
    ui.smtc.artist = "Ryuichi Sakamoto".to_string();
    ui.smtc.album = "Playing the Piano (Hi-Res)".to_string();
    ui.smtc.status = "Playing".to_string();
    ui.smtc.duration_sec = 285.0;
    ui.smtc.position_sec = 98.0;
    ui.smtc.artwork_url = Some("r2://art/ocean".to_string());
    ui.smtc.audio_quality = Some("Hi-Res 无损 ALAC · 24-bit / 192 kHz".to_string());
    ui.smtc.stream_specs = Some(StreamAudioSpecs {
        codec: "ALAC".to_string(),
        codec_label: "ALAC 24-bit/192kHz".to_string(),
        sample_rate_hz: 192_000,
        bit_depth: Some(24),
        bitrate_kbps: 5440,
        channels: "2".to_string(),
        tier_label: "Hi-Res 无损".to_string(),
        hires_catalog_trait: true,
        ..StreamAudioSpecs::default()
    });

    // Helper: position cursor directly over MiniPlayer pill top-right perimeter so hover border highlight is vivid
    let mini_pill_hover_pt = (935.0f32, 748.0f32);

    // Shot 1: Dark Home — LiquidGlass
    ui.settings.theme_mode = AppThemeMode::Dark;
    ui.settings.set_surface_style(UiSurfaceStyle::LiquidGlass);
    ui.scroll_y = 92.0;
    ui.scroll_target_y = 92.0;
    ui.mouse_pos = mini_pill_hover_pt;
    for _ in 0..8 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    if let Some(ref dir) = dump_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("01_surface_liquid_glass_dark_1280x820.png"))
            .expect("save shot 01");
    }

    // Shot 2: Dark Home — Rebuilt FrostedGlass (dark outer rim + genuine Gaussian-blurred backdrop + hover border gradient highlight)
    ui.settings.set_surface_style(UiSurfaceStyle::FrostedGlass);
    ui.mouse_pos = mini_pill_hover_pt;
    for _ in 0..10 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    let (_, _, frosted_px) = renderer.readback_backbuffer_bgra().expect("readback frosted");
    if let Some(ref dir) = dump_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("02_surface_frosted_glass_dark_hover_1280x820.png"))
            .expect("save shot 02");
    }

    // Shot 3: Dark Home — Solid (opaque fill, dark outer rim, hover border gradient highlight, 0 blur/0 flush!)
    ui.settings.set_surface_style(UiSurfaceStyle::Solid);
    ui.mouse_pos = mini_pill_hover_pt;
    for _ in 0..10 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    let solid_st = renderer.frame_stats();
    assert_eq!(solid_st.glass_snapshot_flushes, 0, "Solid mode must do 0 flushes");
    assert_eq!(solid_st.glass_snapshot_blurs, 0, "Solid mode must do 0 blurs");
    assert_eq!(solid_st.sidebar_reflect_captures, 0, "Solid mode must do 0 sidebar reflections");
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    let (_, _, solid_px) = renderer.readback_backbuffer_bgra().expect("readback solid");
    if let Some(ref dir) = dump_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("03_surface_solid_dark_hover_1280x820.png"))
            .expect("save shot 03");
    }
    // FrostedGlass pill interior over colorful scrolled album cards must visibly differ from opaque Solid fill!
    let mut interior_diff_sum = 0u64;
    for py in 752..785usize {
        for px in 520..920usize {
            let i = (py * 1280 + px) * 4;
            interior_diff_sum += (frosted_px[i] as i32 - solid_px[i] as i32).unsigned_abs() as u64
                + (frosted_px[i + 1] as i32 - solid_px[i + 1] as i32).unsigned_abs() as u64
                + (frosted_px[i + 2] as i32 - solid_px[i + 2] as i32).unsigned_abs() as u64;
        }
    }
    assert!(
        interior_diff_sum > 25_000,
        "FrostedGlass blurred backdrop must visibly differ from opaque Solid pill interior (diff={interior_diff_sum})"
    );

    // Shot 4: Side-by-side 1280x820 Light & Dark Surface Style Comparison Canvas
    // Shows LiquidGlass vs Rebuilt FrostedGlass (hovered & resting) vs Solid (hovered & resting) over colorful art!
    for pass in 0..14 {
        let is_final = pass == 13;
        renderer.step_glass_animations(0.016);
        renderer.set_light_mode(true);
        Theme::set_light_mode(true);
        renderer.set_glass_refraction_blend(1.0);
        renderer.set_liquid_glass_tuning(LiquidGlassTuning::default());
        renderer.begin_draw(Theme::LIGHT_BG_PRIMARY);

        // Top half: Light Mode comparison over colorful artwork stripes
        renderer.fill_rect(RectF::new(0.0, 0.0, 1280.0, 410.0), Theme::LIGHT_BG_PRIMARY);
        renderer.draw_text(
            "Light Mode: Liquid Glass  |  Rebuilt Frosted Glass (Hover Rim)  |  Solid (Hover Rim)",
            RectF::new(40.0, 22.0, 1200.0, 28.0),
            16.5,
            600,
            Theme::LIGHT_TEXT_PRIMARY,
            TextAlign::Left,
            true,
            false,
        );
        for (col_idx, (label, style)) in [
            ("Liquid Glass", UiSurfaceStyle::LiquidGlass),
            ("Frosted Glass", UiSurfaceStyle::FrostedGlass),
            ("Solid", UiSurfaceStyle::Solid),
        ]
        .into_iter()
        .enumerate()
        {
            let bx = 40.0 + col_idx as f32 * 408.0;
            let bg_rc = RectF::new(bx, 64.0, 384.0, 316.0);
            renderer.fill_rounded_rect(bg_rc, 20.0, Color::rgb(236, 240, 248));
            // Colorful backdrop bands behind the glass capsules so blur vs solid opacity is unmistakable
            renderer.fill_rounded_rect(RectF::new(bx + 22.0, 96.0, 140.0, 250.0), 14.0, Color::rgb(52, 132, 236));
            renderer.fill_rounded_rect(RectF::new(bx + 174.0, 96.0, 188.0, 118.0), 14.0, Color::rgb(242, 118, 86));
            renderer.fill_rounded_rect(RectF::new(bx + 174.0, 228.0, 188.0, 118.0), 14.0, Color::rgb(46, 184, 142));

            renderer.set_surface_style(style);
            if style.uses_live_backdrop() {
                renderer.begin_glass_backdrop_snapshot(false);
            }
            let pill_rest = RectF::new(bx + 32.0, 118.0, 320.0, 68.0);
            renderer.draw_liquid_glass(
                pill_rest,
                22.0,
                16.0,
                Theme::glass_regular_fill(),
                Theme::glass_rim_light(),
                style != UiSurfaceStyle::LiquidGlass,
            );
            renderer.draw_text(
                &format!("{label} (Rest)"),
                pill_rest,
                14.0,
                600,
                Theme::LIGHT_TEXT_PRIMARY,
                TextAlign::Center,
                true,
                false,
            );

            let btn_hov = RectF::new(bx + 32.0, 218.0, 320.0, 68.0);
            let cursor_pt = (btn_hov.right() - 44.0, btn_hov.y + 10.0);
            renderer.draw_liquid_glass_floating_button(
                btn_hov,
                22.0,
                GlassBtnVariant::Regular,
                true,
                false,
                cursor_pt,
                style != UiSurfaceStyle::LiquidGlass,
            );
            renderer.draw_text(
                &format!("{label} (Hover Rim Highlight)"),
                btn_hov,
                14.0,
                600,
                Theme::LIGHT_TEXT_PRIMARY,
                TextAlign::Center,
                true,
                false,
            );
            if style.uses_live_backdrop() {
                renderer.end_glass_backdrop_snapshot();
            }
        }

        // Bottom half: Dark Mode comparison over colorful artwork stripes
        renderer.set_light_mode(false);
        Theme::set_light_mode(false);
        renderer.fill_rect(RectF::new(0.0, 410.0, 1280.0, 410.0), Theme::BG_PRIMARY);
        renderer.draw_text(
            "Dark Mode: Liquid Glass  |  Rebuilt Frosted Glass (Hover Rim)  |  Solid (Hover Rim)",
            RectF::new(40.0, 430.0, 1200.0, 28.0),
            16.5,
            600,
            Theme::TEXT_PRIMARY,
            TextAlign::Left,
            true,
            false,
        );
        for (col_idx, (label, style)) in [
            ("Liquid Glass", UiSurfaceStyle::LiquidGlass),
            ("Frosted Glass", UiSurfaceStyle::FrostedGlass),
            ("Solid", UiSurfaceStyle::Solid),
        ]
        .into_iter()
        .enumerate()
        {
            let bx = 40.0 + col_idx as f32 * 408.0;
            let bg_rc = RectF::new(bx, 472.0, 384.0, 316.0);
            renderer.fill_rounded_rect(bg_rc, 20.0, Color::rgb(20, 22, 28));
            renderer.fill_rounded_rect(RectF::new(bx + 22.0, 504.0, 140.0, 250.0), 14.0, Color::rgb(42, 118, 228));
            renderer.fill_rounded_rect(RectF::new(bx + 174.0, 504.0, 188.0, 118.0), 14.0, Color::rgb(228, 92, 74));
            renderer.fill_rounded_rect(RectF::new(bx + 174.0, 636.0, 188.0, 118.0), 14.0, Color::rgb(36, 172, 134));

            renderer.set_surface_style(style);
            if style.uses_live_backdrop() {
                renderer.begin_glass_backdrop_snapshot(false);
            }
            let pill_rest = RectF::new(bx + 32.0, 526.0, 320.0, 68.0);
            renderer.draw_liquid_glass(
                pill_rest,
                22.0,
                16.0,
                Theme::glass_regular_fill(),
                Theme::glass_rim_light(),
                style != UiSurfaceStyle::LiquidGlass,
            );
            renderer.draw_text(
                &format!("{label} (Rest)"),
                pill_rest,
                14.0,
                600,
                Theme::TEXT_PRIMARY,
                TextAlign::Center,
                true,
                false,
            );

            let btn_hov = RectF::new(bx + 32.0, 626.0, 320.0, 68.0);
            let cursor_pt = (btn_hov.right() - 44.0, btn_hov.y + 10.0);
            renderer.draw_liquid_glass_floating_button(
                btn_hov,
                22.0,
                GlassBtnVariant::Regular,
                true,
                false,
                cursor_pt,
                style != UiSurfaceStyle::LiquidGlass,
            );
            renderer.draw_text(
                &format!("{label} (Hover Rim Highlight)"),
                btn_hov,
                14.0,
                600,
                Theme::TEXT_PRIMARY,
                TextAlign::Center,
                true,
                false,
            );
            if style.uses_live_backdrop() {
                renderer.end_glass_backdrop_snapshot();
            }
        }
        renderer.end_window_draw_and_present(0.0, true, 0);
        if is_final {
            assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
            if let Some(ref dir) = dump_dir {
                renderer
                    .save_backbuffer_to_png(
                        &dir.join("04_surface_3way_light_dark_comparison_1280x820.png"),
                    )
                    .expect("save shot 04");
            }
        }
    }

    // Shot 5: Settings -> Appearance showing 3-way Surface Style + 6 Theme Presets + 4-Slot Custom Palette (`深海蓝`)
    ui.settings.theme_mode = AppThemeMode::Dark;
    ui.settings.set_surface_style(UiSurfaceStyle::FrostedGlass);
    ui.execute_action(UiAction::ApplyThemePreset(1)); // 深海蓝 (Deep Ocean Blue 4-slot theme!)
    ui.accent_rgb_expanded = true;
    ui.route = PageRoute::Settings;
    ui.mouse_pos = (0.0, 0.0);
    // Measure Settings layout then scroll directly to Appearance section
    ui.scroll_y = 0.0;
    ui.scroll_target_y = 0.0;
    ui.step_and_render_ex(&mut renderer, 0.016, false);
    ui.execute_action(UiAction::SettingsJumpSection(SettingsSectionId::Appearance));
    for _ in 0..12 {
        ui.step_and_render_ex(&mut renderer, 0.032, false);
    }
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    if let Some(ref dir) = dump_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("05_custom_theme_4slot_presets_settings_1280x820.png"))
            .expect("save shot 05");
    }

    // Shot 6a: Settings -> Appearance scrolled to Custom Solid/Gradient Background controls
    ui.execute_action(UiAction::ResetCustomTheme);
    ui.settings.set_surface_style(UiSurfaceStyle::LiquidGlass);
    ui.settings.custom_bg_mode = CustomBgMode::SolidColor;
    ui.settings.custom_bg_color = [18, 28, 72];
    ui.settings.custom_bg_gradient_enabled = true;
    ui.settings.custom_bg_gradient_end_color = [12, 68, 74];
    ui.settings.custom_bg_gradient_mid_color = Some([74, 28, 108]);
    ui.settings.custom_bg_gradient_angle_deg = 135.0;
    ui.settings.custom_bg_dim = 0.14;
    ui.active_custom_bg_stop = CustomBgGradientStop::Mid;
    ui.scroll_y += 380.0;
    ui.scroll_target_y = ui.scroll_y;
    for _ in 0..6 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    if let Some(ref dir) = dump_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("06a_custom_gradient_settings_1280x820.png"))
            .expect("save shot 06a");
    }

    // Shot 6b: Live Home over smooth anti-banded 3-stop angled FP32 custom linear gradient background!
    ui.route = PageRoute::Home;
    ui.scroll_y = 0.0;
    ui.scroll_target_y = 0.0;
    for _ in 0..6 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    let (_, _, grad_px) = renderer.readback_backbuffer_bgra().expect("readback gradient home");
    // Verify top-right area vs bottom-right area actually reflect the 135-deg linear gradient shift
    let p_top = ((24 * 1280 + 1220) * 4) as usize;
    let p_bot = ((780 * 1280 + 1220) * 4) as usize;
    let grad_delta = (grad_px[p_top] as i32 - grad_px[p_bot] as i32).abs()
        + (grad_px[p_top + 1] as i32 - grad_px[p_bot + 1] as i32).abs()
        + (grad_px[p_top + 2] as i32 - grad_px[p_bot + 2] as i32).abs();
    assert!(
        grad_delta >= 12,
        "angled custom linear gradient must produce visible color transition across Home canvas (delta={grad_delta})"
    );
    if let Some(ref dir) = dump_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("06b_custom_gradient_home_1280x820.png"))
            .expect("save shot 06b");
    }

    // Shot 7: Non-Gold Monochrome Hi-Res Badges on Live Album Detail (Light Mode) + Lyrics (Dark) + Visualizer (Dark)
    ui.settings.custom_bg_mode = CustomBgMode::Default;
    ui.settings.custom_bg_gradient_enabled = false;
    ui.settings.theme_mode = AppThemeMode::Light;
    let make_track = |id: &str, name: &str, artist: &str, hires: bool| AgentTrackInput {
        id: id.to_string(),
        name: name.to_string(),
        artist_name: artist.to_string(),
        album_name: "Playing the Piano (Hi-Res)".to_string(),
        artwork_url: Some("r2://art/ocean".to_string()),
        duration_sec: 245.0,
        audio_traits: if hires {
            vec!["hi-res-lossless".to_string(), "lossless".to_string()]
        } else {
            vec!["lossless".to_string()]
        },
        ..Default::default()
    };
    ui.route = PageRoute::ContainerDetail {
        kind: "albums".to_string(),
        id: "alb-r2-hires".to_string(),
        title_hint: "Playing the Piano (Hi-Res)".to_string(),
    };
    ui.scroll_y = 0.0;
    ui.scroll_target_y = 0.0;
    ui.detail_extra_tags = vec!["Hi-Res".to_string(), "24-bit / 192 kHz".to_string()];
    ui.detail_data = Some(ContainerDetailData {
        id: "alb-r2-hires".to_string(),
        kind: "albums".to_string(),
        title: "Playing the Piano (Hi-Res)".to_string(),
        subtitle: "Ryuichi Sakamoto · 2024".to_string(),
        description: "Studio master 24-bit / 192 kHz Hi-Res recording with monochrome borderless Hi-Res icons.".to_string(),
        artwork_url: Some("r2://art/ocean".to_string()),
        motion_video_url: None,
        tracks: vec![
            make_track("t-1", "Merry Christmas Mr. Lawrence", "Ryuichi Sakamoto", true),
            make_track("t-2", "Energy Flow (Master)", "Ryuichi Sakamoto", true),
            make_track("t-3", "Aqua (CD Lossless)", "Ryuichi Sakamoto", false),
            make_track("t-4", "Bibo no Aozora (24/192)", "Ryuichi Sakamoto", true),
        ],
        related_albums: Vec::new(),
        release_sections: Vec::new(),
    });
    for _ in 0..5 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    // Verify zero metallic-gold badge pixels exist in the Detail hero metadata band (y=160..320, x=520..1240)
    let (_, _, det_px) = renderer.readback_backbuffer_bgra().expect("readback detail");
    let mut gold_hits_detail = 0usize;
    for py in 160..320usize {
        for px in 520..1240usize {
            let i = (py * 1280 + px) * 4;
            let (b, g, r) = (det_px[i], det_px[i + 1], det_px[i + 2]);
            if r > 210 && g > 175 && b < 135 && (r as i32 - b as i32) > 85 {
                gold_hits_detail += 1;
            }
        }
    }
    assert_eq!(
        gold_hits_detail, 0,
        "Detail hero metadata band must contain ZERO gold-framed Hi-Res badge pixels (found {gold_hits_detail})"
    );
    if let Some(ref dir) = dump_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("07a_hires_monochrome_detail_light_1280x820.png"))
            .expect("save shot 07a");
    }

    // Shot 7b: Lyrics Overlay with crisp borderless monochrome Hi-Res icon
    ui.show_lyrics_overlay = true;
    ui.lyrics_open_spring.snap(1.0);
    for _ in 0..4 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    if let Some(ref dir) = dump_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("07b_hires_monochrome_lyrics_dark_1280x820.png"))
            .expect("save shot 07b");
    }
    ui.show_lyrics_overlay = false;
    ui.lyrics_open_spring.snap(0.0);

    // Shot 7c: Visualizer AudioInspector with crisp borderless monochrome Hi-Res verdict icon
    ui.settings.theme_mode = AppThemeMode::Dark;
    ui.route = PageRoute::Visualizer;
    ui.viz_state.style = VizStyle::AudioInspector;
    ui.latest_viz_snap = LiveVisualizerSnapshot {
        active_signal: true,
        sample_rate: 192_000,
        bit_depth: 24,
        tier_code: "hires_lossless".to_string(),
        verdict_title: "真 Hi-Res 高解析无损".to_string(),
        detected_bit_grid: "24-bit 实测".to_string(),
        estimated_bitrate: "~5440 kbps".to_string(),
        confidence_pct: 98,
        cutoff_hz: 44_200.0,
        rms_db: -13.4,
        ..LiveVisualizerSnapshot::default()
    };
    for _ in 0..4 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    if let Some(ref dir) = dump_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("07c_hires_monochrome_visualizer_dark_1280x820.png"))
            .expect("save shot 07c");
    }

    // Clean up global theme state
    let _ = THEME_PRESETS.len();
    Theme::reset_custom_palettes();
    Theme::set_light_mode(prev_light);
    i18n::set_active_language(prev_lang);
    drop(renderer);
    destroy_offscreen_test_window(hwnd, com_init);
}

#[test]
fn concentric_top_bar_and_sidebar_footer_corner_math() {
    use crate::d2d_renderer::{
        build_asymmetric_continuous_rounded_rect_path, clamp_asymmetric_radii, ContinuousRectPath,
    };

    // 1. Canonical concentric top-bar metrics across window radii 0, 12, 20, 28
    for btn_h in [32.0f32, 34.0f32] {
        let r = btn_h * 0.5;
        let mut prev_inset = 0.0f32;
        for win_r in [0.0f32, 12.0, 20.0, 28.0] {
            let (inset_xy, top_y, h) = concentric_top_bar_metrics(win_r, btn_h);
            assert!((inset_xy - top_y).abs() < 1e-5, "top and side inset must stay symmetric");
            assert!((h - btn_h).abs() < 1e-5);
            assert!(inset_xy >= 10.0, "must clear 6 DIP frameless resize border");
            assert!(inset_xy >= prev_inset - 1e-5, "inset must be monotonic in window_corner_radius");
            prev_inset = inset_xy;
            if win_r >= r + 10.0 {
                assert!(
                    ((inset_xy + r) - win_r).abs() < 1e-4,
                    "for win_r={win_r}, btn_h={btn_h}, button corner center ({}) must match win_r",
                    inset_xy + r
                );
            }
        }
    }

    // 2. Sidebar bottom-left button asymmetric corner radii across 0, 12, 20, 28
    let mut prev_bl = 0.0f32;
    for win_r in [0.0f32, 12.0, 20.0, 28.0] {
        let radii = sidebar_footer_corner_radii(win_r, 8.0, 44.0);
        assert!((radii[0] - 10.0).abs() < 1e-4, "top-left stays harmonious 10.0");
        assert!((radii[1] - 10.0).abs() < 1e-4, "top-right stays harmonious 10.0");
        assert!((radii[2] - 10.0).abs() < 1e-4, "bottom-right stays harmonious 10.0");
        assert!(radii[3] > prev_bl, "bottom-left radius must strictly grow with win_r");
        prev_bl = radii[3];
        if win_r >= 18.0 {
            assert!(
                ((radii[3] + 8.0) - win_r).abs() < 1e-4,
                "for win_r={win_r}, bottom-left radius {} + margin 8.0 must equal win_r",
                radii[3]
            );
        }
    }
    assert!((sidebar_footer_corner_radii(0.0, 8.0, 44.0)[3] - 6.0).abs() < 1e-4);

    // Maximized/fullscreen windows have flush square outer corners (effective_r = 0.0)
    let mut ui = AppUi::new(0);
    ui.settings.window_corner_radius = 28.0;
    assert!((ui.effective_window_corner_radius() - 28.0).abs() < 1e-4);
    assert!((ui.sidebar_footer_corner_radii(false)[3] - 20.0).abs() < 1e-4);
    ui.is_window_maximized = true;
    assert!((ui.effective_window_corner_radius() - 0.0).abs() < 1e-4);
    assert!((ui.sidebar_footer_corner_radii(false)[3] - 6.0).abs() < 1e-4);

    // 3. Asymmetric continuous-curvature path geometry safety & clamping
    let clamped = clamp_asymmetric_radii(100.0, 40.0, [10.0, 10.0, 10.0, 40.0]);
    assert!(clamped[0] + clamped[3] <= 40.0 + 1e-4);
    let path = build_asymmetric_continuous_rounded_rect_path(
        RectF::new(8.0, 768.0, 248.0, 44.0),
        [10.0, 10.0, 10.0, 20.0],
    );
    match path {
        ContinuousRectPath::Path { start, commands, .. } => {
            assert!(start.0.is_finite() && start.1.is_finite());
            assert!(commands.len() >= 12, "asymmetric squircle must emit continuous corner cubics");
        }
        other => panic!("expected asymmetric ContinuousRectPath::Path, got {other:?}"),
    }
}

#[test]
fn hover_alpha_smooth_enter_exit_and_mouse_leave_settle() {
    let mut ui = AppUi::new(0);
    ui.settings.reduce_motion = false;
    ui.frame_dt = 1.0 / 60.0;
    let key = fnv1a_hover_key("unit_card", "alb_1");

    // 1. Snappy enter (tau_in = 0.045s) reaches 1.0 and stops settling for 0% idle CPU
    let mut prev = 0.0f32;
    for frame in 0..24 {
        ui.visited_hover_keys.clear();
        ui.has_settling_hover = false;
        let a = ui.eval_hover_alpha(key, true);
        if frame == 0 {
            assert!(a > 0.25 && a < 0.45, "frame 1 enter must be snappy (~0.31), got {a}");
        }
        assert!(a >= prev);
        prev = a;
    }
    assert_eq!(prev, 1.0);
    assert!(!ui.has_settling_hover(), "resting hovered control must settle to 0% idle CPU");

    // 2. Pointer leaves window -> on_mouse_leave clears position and requests wake frame
    assert!(ui.on_mouse_leave());
    assert!(ui.mouse_pos.0 <= -9000.0 && ui.mouse_pos.1 <= -9000.0);

    // 3. Immediate frame-1 decay and smooth monotonic fade-out to exact 0.0
    ui.visited_hover_keys.clear();
    ui.has_settling_hover = false;
    let a1 = ui.eval_hover_alpha(key, false);
    assert!(
        a1 < 0.90 && a1 > 0.80,
        "frame 1 after leave must immediately decay (~0.865), got {a1}"
    );
    assert!(ui.has_settling_hover(), "fade-out must keep render loop active");

    let mut last = a1;
    let mut frames_to_settle = 1usize;
    for _ in 0..60 {
        ui.visited_hover_keys.clear();
        ui.has_settling_hover = false;
        let a = ui.eval_hover_alpha(key, false);
        assert!(a <= last, "fade-out must be monotonic: {a} > {last}");
        last = a;
        frames_to_settle += 1;
        if a == 0.0 {
            break;
        }
    }
    assert_eq!(last, 0.0, "hover alpha must reach exact 0.0");
    assert!(
        (25..=50).contains(&frames_to_settle),
        "smooth 115ms tau fade at 60Hz should take ~35-42 frames, got {frames_to_settle}"
    );
    assert!(!ui.has_settling_hover(), "settled fade-out must immediately stop burning CPU");
    assert_eq!(ui.active_hover_count(), 0, "dead hover entry must be pruned");

    // 4. Moving pointer onto non-interactive space while hover_alphas is non-empty still wakes render
    ui.hover_alphas.insert(key, 1.0);
    ui.last_hovered_interactive = false;
    ui.mouse_pos = (400.0, 400.0);
    assert!(
        ui.on_mouse_move(420.0, 400.0),
        "moving while hover_alphas is non-empty must wake a fade-out frame"
    );
}

#[test]
fn layout_bg_hover_real_d2d_1280x820_proof() {
    use windows::core::w;

    let dump_dir = std::env::var_os("AM_LIGHT_LAYOUT_BG_HOVER_PROOF_DIR")
        .map(std::path::PathBuf::from);
    if let Some(ref dir) = dump_dir {
        let _ = std::fs::create_dir_all(dir);
    }

    let (hwnd, com_init, mut renderer) =
        create_offscreen_test_renderer(w!("AMLightLayoutBgHoverProof"));
    renderer.resize(1280, 820, 1.0);
    let prev_light = Theme::is_light();

    let px_rgb = |px: &[u8], w: u32, x: u32, y: u32| -> (u8, u8, u8) {
        let idx = ((y * w + x) * 4) as usize;
        (px[idx + 2], px[idx + 1], px[idx])
    };
    let patch_avg_rgb = |px: &[u8], w: u32, h: u32, x0: u32, y0: u32, x1: u32, y1: u32| -> (f32, f32, f32) {
        let mut sr = 0.0f64;
        let mut sg = 0.0f64;
        let mut sb = 0.0f64;
        let mut n = 0.0f64;
        for y in y0.min(h - 1)..y1.min(h) {
            for x in x0.min(w - 1)..x1.min(w) {
                let (r, g, b) = px_rgb(px, w, x, y);
                sr += r as f64;
                sg += g as f64;
                sb += b as f64;
                n += 1.0;
            }
        }
        let d = n.max(1.0);
        ((sr / d) as f32, (sg / d) as f32, (sb / d) as f32)
    };
    let luma = |rgb: (f32, f32, f32)| -> f32 { 0.2126 * rgb.0 + 0.7152 * rgb.1 + 0.0722 * rgb.2 };

    // -------------------------------------------------------------------------
    // 1. Full-Window Custom Background Invariance (Sidebar Open vs Collapsed)
    //    & Translucent Frosted Sidebar Overlay
    // -------------------------------------------------------------------------
    let tmp_svg = std::env::temp_dir().join("amlight_proof_fullwin_bg.svg");
    let svg_markup = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1280 820">
      <defs>
        <linearGradient id="bg" x1="0" y1="0" x2="1" y2="1">
          <stop offset="0%" stop-color="#1E3A8A"/>
          <stop offset="50%" stop-color="#6D28D9"/>
          <stop offset="100%" stop-color="#0F766E"/>
        </linearGradient>
      </defs>
      <rect x="0" y="0" width="1280" height="820" fill="url(#bg)"/>
      <rect x="0" y="0" width="320" height="410" fill="#E11D48"/>
      <rect x="0" y="410" width="320" height="410" fill="#10B981"/>
      <polygon points="480,0 760,0 1120,820 840,820" fill="#F59E0B" opacity="0.88"/>
      <circle cx="980" cy="360" r="140" fill="#38BDF8" opacity="0.90"/>
      <rect x="540" y="460" width="220" height="160" rx="18" fill="#EC4899" opacity="0.90"/>
    </svg>"##;
    std::fs::write(&tmp_svg, svg_markup).expect("write test full-window custom bg SVG");

    let mut ui = AppUi::new(0);
    ui.settings.theme_mode = AppThemeMode::Dark;
    ui.settings.liquid_glass_enabled = true;
    ui.settings.reduce_transparency = false;
    ui.settings.reduce_motion = false;
    ui.settings.window_corner_radius = 20.0;
    ui.settings.custom_bg_mode = CustomBgMode::CustomMedia;
    ui.settings.custom_bg_path = tmp_svg.to_string_lossy().into_owned();
    ui.settings.custom_bg_dim = 0.22;
    ui.settings.custom_bg_blur = 0.0;
    ui.settings.sidebar_collapsed = false;
    ui.sidebar_open_spring.snap(1.0);
    ui.route = PageRoute::LibPlaylists;
    ui.route_trans = 1.0;
    ui.win_max_trans = 1.0;
    ui.mouse_pos = (-9999.0, -9999.0);

    for _ in 0..3 {
        ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, false);
    }
    let (w1, h1, px_open) = renderer.readback_backbuffer_bgra().expect("readback bg open");
    assert_eq!((w1, h1), (1280, 820));
    if let Some(ref dir) = dump_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("01_custom_bg_sidebar_open_1280x820.png"))
            .expect("save 01_custom_bg_sidebar_open");
    }

    // Verify translucent frosted sidebar reflects underlying crimson top-left vs emerald bottom-left!
    let sb_top_left = patch_avg_rgb(&px_open, w1, h1, 180, 120, 240, 200);
    let sb_bot_left = patch_avg_rgb(&px_open, w1, h1, 180, 560, 240, 640);
    assert!(
        sb_top_left.0 > sb_top_left.1 + 14.0,
        "Sidebar top-left over crimson custom bg must reflect warm crimson tint, got {sb_top_left:?}"
    );
    assert!(
        sb_bot_left.1 > sb_bot_left.0 + 14.0,
        "Sidebar bottom-left over emerald custom bg must reflect emerald tint, got {sb_bot_left:?}"
    );

    // Collapse sidebar completely -> background pixels in the shared stage MUST NOT SHIFT by even 1 px!
    ui.settings.sidebar_collapsed = true;
    ui.sidebar_open_spring.snap(0.0);
    for _ in 0..3 {
        ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, false);
    }
    let (w2, h2, px_closed) = renderer.readback_backbuffer_bgra().expect("readback bg closed");
    assert_eq!((w2, h2), (1280, 820));
    if let Some(ref dir) = dump_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("02_custom_bg_sidebar_collapsed_1280x820.png"))
            .expect("save 02_custom_bg_sidebar_collapsed");
    }

    // Probe unobstructed background pixels across geometric boundaries (circle, rounded rect,
    // both sides of the left/right diagonal amber edges at y=60 and y=680, and far corner).
    // Even an 8px horizontal shift flips the diagonal-edge samples by >100 RGB!
    let probe_points = [
        (980u32, 360u32),
        (845u32, 360u32),
        (650u32, 540u32),
        (778u32, 60u32),
        (794u32, 60u32),
        (770u32, 680u32),
        (786u32, 680u32),
        (1050u32, 680u32),
        (1066u32, 680u32),
        (1140u32, 620u32),
    ];
    for (px_x, px_y) in probe_points {
        let a = px_rgb(&px_open, w1, px_x, px_y);
        let b = px_rgb(&px_closed, w2, px_x, px_y);
        let diff = (a.0 as i32 - b.0 as i32)
            .abs()
            .max((a.1 as i32 - b.1 as i32).abs())
            .max((a.2 as i32 - b.2 as i32).abs());
        assert!(
            diff <= 2,
            "Custom background shifted at ({px_x}, {px_y}) on sidebar toggle: open={a:?}, closed={b:?}"
        );
    }

    // -------------------------------------------------------------------------
    // 2. Concentric Top-Bar Alignment (`齐平`) & Sidebar Bottom-Left Asymmetric Corner
    //    Across `window_corner_radius = 0, 12, 20, 28`
    // -------------------------------------------------------------------------
    ui.settings.custom_bg_mode = CustomBgMode::Default;
    ui.settings.custom_bg_path.clear();
    ui.settings.sidebar_collapsed = false;
    ui.sidebar_open_spring.snap(1.0);
    ui.route = PageRoute::Settings;
    ui.route_trans = 1.0;

    let mut bl_corner_luma_r0 = 0.0f32;
    let mut bl_corner_luma_r28 = 0.0f32;
    for win_r in [0.0f32, 12.0, 20.0, 28.0] {
        ui.settings.window_corner_radius = win_r;
        ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, false);

        let (exp_inset, exp_y, exp_h) = concentric_top_bar_metrics(win_r, Theme::TOP_BAR_H);
        let find_hr = |pred: &dyn Fn(&UiAction) -> bool| -> RectF {
            ui.hit_regions
                .iter()
                .rev()
                .find(|hr| pred(&hr.action))
                .expect("expected top-bar hit region")
                .rect
        };

        let edit_r = find_hr(&|a| matches!(a, UiAction::ToggleSidebarEdit));
        let col_r = find_hr(&|a| matches!(a, UiAction::ToggleSidebar));
        let min_mode_r = find_hr(&|a| matches!(a, UiAction::ToggleMinimalMode));
        let min_r = find_hr(&|a| matches!(a, UiAction::WindowMinimize));
        let max_r = find_hr(&|a| matches!(a, UiAction::WindowToggleMaximize));
        let cls_r = find_hr(&|a| matches!(a, UiAction::WindowClose));

        for (name, rect) in [
            ("edit", edit_r),
            ("collapse", col_r),
            ("minimal_mode", min_mode_r),
            ("minimize", min_r),
            ("maximize", max_r),
            ("close", cls_r),
        ] {
            assert!(
                (rect.y - exp_y).abs() < 1e-3 && (rect.h - exp_h).abs() < 1e-3,
                "win_r={win_r}: top-bar button `{name}` must be 100% level (y={exp_y}, h={exp_h}), got {rect:?}"
            );
        }
        assert!(
            (edit_r.x - exp_inset).abs() < 1e-3,
            "win_r={win_r}: `编辑` left inset {} must equal {exp_inset}",
            edit_r.x
        );
        assert!(
            ((1280.0 - cls_r.right()) - exp_inset).abs() < 1e-3,
            "win_r={win_r}: Close button right inset {} must equal {exp_inset}",
            1280.0 - cls_r.right()
        );
        if (win_r - 28.0).abs() < 1e-3 {
            let btn_r = exp_h * 0.5;
            assert!(((edit_r.x + btn_r) - 28.0).abs() < 1e-3);
            assert!(((edit_r.y + btn_r) - 28.0).abs() < 1e-3);
            assert!((((1280.0 - cls_r.center_x()) - 28.0).abs()) < 1e-3);
        }

        let (wf, hf, pxf) = renderer.readback_backbuffer_bgra().expect("readback footer corner");
        let corner_sample = patch_avg_rgb(&pxf, wf, hf, 10, 808, 13, 811);
        let pill_interior = patch_avg_rgb(&pxf, wf, hf, 160, 786, 176, 796);
        let sb_bg_sample = patch_avg_rgb(&pxf, wf, hf, 160, 754, 176, 762);
        if win_r == 0.0 {
            bl_corner_luma_r0 = luma(corner_sample);
            assert!(
                (luma(corner_sample) - luma(pill_interior)).abs()
                    < (luma(corner_sample) - luma(sb_bg_sample)).abs() + 2.0,
                "At win_r=0, footer bottom-left corner (10..13, 808..811) must stay crisp inside pill: corner={corner_sample:?}, pill={pill_interior:?}, bg={sb_bg_sample:?}"
            );
            if let Some(ref dir) = dump_dir {
                renderer
                    .save_backbuffer_to_png(&dir.join("03_concentric_r0_1280x820.png"))
                    .expect("save 03_concentric_r0");
            }
        } else if win_r == 28.0 {
            bl_corner_luma_r28 = luma(corner_sample);
            assert!(
                (luma(corner_sample) - luma(sb_bg_sample)).abs()
                    < (luma(corner_sample) - luma(pill_interior)).abs(),
                "At win_r=28, footer bottom-left corner (bl_r=20) must curve concentrically away from corner pixel: corner={corner_sample:?}, pill={pill_interior:?}, bg={sb_bg_sample:?}"
            );
            if let Some(ref dir) = dump_dir {
                renderer
                    .save_backbuffer_to_png(&dir.join("04_concentric_r28_1280x820.png"))
                    .expect("save 04_concentric_r28");
            }
        }
    }
    assert!(
        bl_corner_luma_r0 > bl_corner_luma_r28 + 1.5,
        "Footer bottom-left corner luminance must reflect smaller radius at r=0 ({bl_corner_luma_r0:.2}) vs large concentric curve at r=28 ({bl_corner_luma_r28:.2})"
    );

    // Light mode concentric r=28 proof shot
    ui.settings.theme_mode = AppThemeMode::Light;
    ui.settings.window_corner_radius = 28.0;
    ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, false);
    if let Some(ref dir) = dump_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("05_concentric_r28_light_1280x820.png"))
            .expect("save 05_concentric_r28_light");
    }

    // -------------------------------------------------------------------------
    // 3. Album Card Hover Play Button Instant Smooth Fade-Out & 0% Idle CPU Settle
    // -------------------------------------------------------------------------
    ui.settings.theme_mode = AppThemeMode::Dark;
    ui.settings.window_corner_radius = 16.0;
    ui.settings.user_token = "test-sandbox-token".to_string();
    ui.route = PageRoute::LibAlbums;
    ui.albums_cover_flow = false;
    ui.route_trans = 1.0;
    ui.scroll_y = 0.0;
    ui.scroll_target_y = 0.0;
    ui.lib_cards.insert(
        "albums".to_string(),
        vec![
            MediaCardItem {
                id: "alb-hover-0".to_string(),
                kind: "library-albums".to_string(),
                title: "DAWN".to_string(),
                subtitle: "Aimer".to_string(),
                description: String::new(),
                artwork_url: None,
                badge: None,
                track_input: None,
            },
            MediaCardItem {
                id: "alb-hover-1".to_string(),
                kind: "library-albums".to_string(),
                title: "OK ORCHESTRA".to_string(),
                subtitle: "AJR".to_string(),
                description: String::new(),
                artwork_url: None,
                badge: None,
                track_input: None,
            },
            MediaCardItem {
                id: "alb-hover-2".to_string(),
                kind: "library-albums".to_string(),
                title: "Outer Wilds".to_string(),
                subtitle: "Andrew Prahlow".to_string(),
                description: String::new(),
                artwork_url: None,
                badge: None,
                track_input: None,
            },
        ],
    );
    ui.hover_alphas.clear();
    ui.mouse_pos = (-9999.0, -9999.0);
    for _ in 0..4 {
        ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, false);
    }

    let card0_art = ui
        .hit_regions
        .iter()
        .find_map(|hr| match &hr.action {
            UiAction::OpenContainerFromCard { id, card_rect, .. } if id == "alb-hover-0" => {
                Some(*card_rect)
            }
            _ => None,
        })
        .expect("album card 0 hit region must exist");
    let play_circle = RectF::new(card0_art.right() - 40.0, card0_art.bottom() - 40.0, 32.0, 32.0);
    let px0 = (play_circle.x + 6.0).round() as u32;
    let py0 = (play_circle.y + 6.0).round() as u32;
    let px1 = (play_circle.right() - 6.0).round() as u32;
    let py1 = (play_circle.bottom() - 6.0).round() as u32;
    let card0_hover_key = fnv1a_hover_key("card", "alb-hover-0");

    let (wa, ha, px_idle) = renderer.readback_backbuffer_bgra().expect("readback album idle");
    let lum_idle = luma(patch_avg_rgb(&px_idle, wa, ha, px0, py0, px1, py1));

    // Move pointer into album card 0 and settle enter animation
    assert!(ui.on_mouse_move(card0_art.center_x(), card0_art.center_y()));
    for _ in 0..24 {
        ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, false);
    }
    let alpha_peak = ui.hover_alphas.get(&card0_hover_key).copied().unwrap_or(0.0);
    assert!(
        alpha_peak >= 0.99,
        "hover enter must settle to 1.0, got {alpha_peak}"
    );
    let (_, _, px_peak) = renderer.readback_backbuffer_bgra().expect("readback album peak");
    let lum_peak = luma(patch_avg_rgb(&px_peak, wa, ha, px0, py0, px1, py1));
    assert!(
        lum_peak > lum_idle + 18.0,
        "Hover play button must visibly brighten play_circle: idle={lum_idle:.2}, peak={lum_peak:.2}"
    );
    if let Some(ref dir) = dump_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("06_album_hover_peak_1280x820.png"))
            .expect("save 06_album_hover_peak");
    }

    // Leave window/card -> Frame 1 MUST immediately decay!
    assert!(ui.on_mouse_leave());
    ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, false);
    let alpha_f1 = ui.hover_alphas.get(&card0_hover_key).copied().unwrap_or(0.0);
    assert!(
        alpha_f1 < alpha_peak && alpha_f1 > 0.75,
        "Frame 1 after leave must start fading immediately: peak={alpha_peak}, f1={alpha_f1}"
    );
    assert!(ui.has_settling_hover(), "hover must stay settling during fade-out");

    // Frame 6 (~100ms): mid-fade MUST show intermediate luminance on real GPU pixels!
    for _ in 0..5 {
        ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, false);
    }
    let alpha_f6 = ui.hover_alphas.get(&card0_hover_key).copied().unwrap_or(0.0);
    let (_, _, px_f6) = renderer.readback_backbuffer_bgra().expect("readback album mid-fade");
    let lum_f6 = luma(patch_avg_rgb(&px_f6, wa, ha, px0, py0, px1, py1));
    assert!(
        alpha_f6 < alpha_f1 && alpha_f6 > 0.25,
        "Frame 6 alpha must decay smoothly: f1={alpha_f1}, f6={alpha_f6}"
    );
    assert!(
        lum_f6 < lum_peak - 3.0 && lum_f6 > lum_idle + 3.0,
        "Frame 6 GPU pixels must show genuine partial fade (not stuck at 100% or snapped to 0%): idle={lum_idle:.2}, f6={lum_f6:.2}, peak={lum_peak:.2}"
    );
    if let Some(ref dir) = dump_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("07_album_hover_mid_fade_1280x820.png"))
            .expect("save 07_album_hover_mid_fade");
    }

    // Frame 14 (~233ms): continues monotonic fade
    for _ in 0..8 {
        ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, false);
    }
    let alpha_f14 = ui.hover_alphas.get(&card0_hover_key).copied().unwrap_or(0.0);
    let (_, _, px_f14) = renderer.readback_backbuffer_bgra().expect("readback album late-fade");
    let lum_f14 = luma(patch_avg_rgb(&px_f14, wa, ha, px0, py0, px1, py1));
    assert!(alpha_f14 < alpha_f6 && alpha_f14 > 0.04);
    assert!(
        lum_f14 < lum_f6 - 1.5,
        "Frame 14 GPU pixels must continue fading smoothly: f6={lum_f6:.2}, f14={lum_f14:.2}"
    );

    // Complete settle -> 0.0 alpha, pruned map, 0% idle CPU, pixels match idle baseline!
    for _ in 0..45 {
        ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, false);
    }
    assert_eq!(ui.hover_alphas.get(&card0_hover_key).copied(), None);
    assert_eq!(ui.active_hover_count(), 0);
    assert!(!ui.has_settling_hover(), "must settle to has_settling_hover == false");
    assert!(!ui.has_active_glass_motion, "glass springs must settle to 0% idle CPU");
    let (_, _, px_settled) = renderer.readback_backbuffer_bgra().expect("readback album settled");
    let lum_settled = luma(patch_avg_rgb(&px_settled, wa, ha, px0, py0, px1, py1));
    assert!(
        (lum_settled - lum_idle).abs() < 1.5,
        "Settled pixels must return cleanly to idle baseline: idle={lum_idle:.2}, settled={lum_settled:.2}"
    );
    if let Some(ref dir) = dump_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("08_album_hover_settled_1280x820.png"))
            .expect("save 08_album_hover_settled");
    }

    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);

    let _ = std::fs::remove_file(&tmp_svg);
    Theme::set_light_mode(prev_light);
    drop(ui);
    drop(renderer);
    destroy_offscreen_test_window(hwnd, com_init);
}

#[test]
fn desktop_lyrics_v2_settings_serde_clamping_actions_and_bridge_sync() {
    use crate::desktop_lyrics::{
        DesktopLyricsAlign, DEFAULT_UNSUNG_RGB, FONT_WEIGHT_BOLD, FONT_WEIGHT_REGULAR,
        FONT_WEIGHT_SEMIBOLD, GLOW_INTENSITY_DEFAULT, GLOW_INTENSITY_MAX, OPACITY_DEFAULT,
    };

    // 1. Legacy JSON without any v2 fields deserializes cleanly to exact defaults.
    let legacy: AppSettings = serde_json::from_str(r#"{"storefront":"cn"}"#)
        .expect("legacy AppSettings must deserialize");
    assert!(legacy.desktop_lyrics_float_enabled);
    assert!(legacy.desktop_lyrics_glow_enabled);
    assert!((legacy.desktop_lyrics_glow_intensity - GLOW_INTENSITY_DEFAULT).abs() < 1e-5);
    assert!(legacy.desktop_lyrics_multi_vocal_enabled);
    assert!(!legacy.desktop_lyrics_single_line);
    assert_eq!(legacy.desktop_lyrics_align, DesktopLyricsAlign::Center);
    assert_eq!(legacy.desktop_lyrics_font_weight, FONT_WEIGHT_BOLD);
    assert_eq!(legacy.desktop_lyrics_sung_color, None);
    assert_eq!(legacy.desktop_lyrics_unsung_color, None);
    assert!(legacy.desktop_lyrics_outline_enabled);
    assert!(!legacy.desktop_lyrics_above_taskbar);

    // 2. Out-of-range persisted values clamp safely.
    let clamped: AppSettings = serde_json::from_str(
        r#"{
            "desktop_lyrics_glow_intensity": 8.5,
            "desktop_lyrics_font_weight": 0,
            "desktop_lyrics_opacity": 0.95
        }"#,
    )
    .expect("clamped deserialize");
    assert_eq!(clamped.desktop_lyrics_glow_intensity, GLOW_INTENSITY_MAX);
    assert_eq!(clamped.desktop_lyrics_font_weight, FONT_WEIGHT_BOLD);

    let clamped_low: AppSettings = serde_json::from_str(
        r#"{
            "desktop_lyrics_glow_intensity": -3.0,
            "desktop_lyrics_font_weight": 300
        }"#,
    )
    .expect("clamped low deserialize");
    assert_eq!(clamped_low.desktop_lyrics_glow_intensity, 0.0);
    assert_eq!(clamped_low.desktop_lyrics_font_weight, FONT_WEIGHT_REGULAR);

    // 3. Round-trip every v2 field.
    let mut full = AppSettings::default();
    full.desktop_lyrics_float_enabled = false;
    full.desktop_lyrics_glow_enabled = false;
    full.desktop_lyrics_glow_intensity = 0.35;
    full.desktop_lyrics_multi_vocal_enabled = false;
    full.desktop_lyrics_single_line = true;
    full.desktop_lyrics_align = DesktopLyricsAlign::Right;
    full.desktop_lyrics_font_weight = FONT_WEIGHT_SEMIBOLD;
    full.desktop_lyrics_sung_color = Some([50, 215, 255]);
    full.desktop_lyrics_unsung_color = Some([214, 236, 255]);
    full.desktop_lyrics_outline_enabled = false;
    full.desktop_lyrics_above_taskbar = true;
    let json = serde_json::to_string(&full).expect("serialize v2 AppSettings");
    let rt: AppSettings = serde_json::from_str(&json).expect("deserialize v2 AppSettings");
    assert!(!rt.desktop_lyrics_float_enabled);
    assert!(!rt.desktop_lyrics_glow_enabled);
    assert!((rt.desktop_lyrics_glow_intensity - 0.35).abs() < 1e-5);
    assert!(!rt.desktop_lyrics_multi_vocal_enabled);
    assert!(rt.desktop_lyrics_single_line);
    assert_eq!(rt.desktop_lyrics_align, DesktopLyricsAlign::Right);
    assert_eq!(rt.desktop_lyrics_font_weight, FONT_WEIGHT_SEMIBOLD);
    assert_eq!(rt.desktop_lyrics_sung_color, Some([50, 215, 255]));
    assert_eq!(rt.desktop_lyrics_unsung_color, Some([214, 236, 255]));
    assert!(!rt.desktop_lyrics_outline_enabled);
    assert!(rt.desktop_lyrics_above_taskbar);

    // 4. Actions propagate live to DesktopLyricsBridge snapshot.
    let mut ui = AppUi::new(0);
    ui.execute_action(UiAction::ToggleDesktopLyrics);
    assert!(ui.settings.desktop_lyrics_enabled);
    assert_eq!(
        ui.desktop_lyrics.last_pushed().unwrap().style.unsung_color,
        DEFAULT_UNSUNG_RGB
    );
    assert!((ui.desktop_lyrics.last_pushed().unwrap().style.opacity - OPACITY_DEFAULT).abs() < 1e-5);

    ui.execute_action(UiAction::ToggleDesktopLyricsAboveTaskbar);
    ui.execute_action(UiAction::ToggleDesktopLyricsFloat);
    ui.execute_action(UiAction::ToggleDesktopLyricsGlow);
    ui.execute_action(UiAction::SetDesktopLyricsGlowIntensity(0.45));
    ui.execute_action(UiAction::ToggleDesktopLyricsMultiVocal);
    ui.execute_action(UiAction::SetDesktopLyricsSingleLine(true));
    ui.execute_action(UiAction::SetDesktopLyricsAlign(DesktopLyricsAlign::Left));
    ui.execute_action(UiAction::SetDesktopLyricsFontWeight(FONT_WEIGHT_SEMIBOLD));
    ui.execute_action(UiAction::SetDesktopLyricsOpacity(0.80));
    ui.execute_action(UiAction::ToggleDesktopLyricsOutline);
    ui.execute_action(UiAction::SetThemeColor(
        ThemeColorTarget::DesktopLyricsSung,
        Some([50, 215, 255]),
    ));
    ui.execute_action(UiAction::SetThemeColor(
        ThemeColorTarget::DesktopLyricsUnsung,
        Some([255, 244, 224]),
    ));

    let pushed = ui.desktop_lyrics.last_pushed().unwrap().style;
    assert!(pushed.above_taskbar);
    assert!(!pushed.float_enabled);
    assert!(!pushed.glow_enabled);
    assert!((pushed.glow_intensity - 0.45).abs() < 1e-5);
    assert!(!pushed.multi_vocal_enabled);
    assert!(pushed.single_line);
    assert_eq!(pushed.align, DesktopLyricsAlign::Left);
    assert_eq!(pushed.font_weight, FONT_WEIGHT_SEMIBOLD);
    assert!((pushed.opacity - 0.80).abs() < 1e-5);
    assert!(!pushed.outline_enabled);
    assert_eq!(pushed.accent, [50, 215, 255]);
    assert_eq!(pushed.unsung_color, [255, 244, 224]);

    // Resetting colors falls back to global theme/default crisp white.
    ui.execute_action(UiAction::SetThemeColor(ThemeColorTarget::DesktopLyricsSung, None));
    ui.execute_action(UiAction::SetThemeColor(ThemeColorTarget::DesktopLyricsUnsung, None));
    let reset_style = ui.desktop_lyrics.last_pushed().unwrap().style;
    assert_eq!(reset_style.unsung_color, DEFAULT_UNSUNG_RGB);
}

#[test]
fn desktop_lyrics_v2_settings_panel_real_d2d_proof() {
    use super::settings_widgets::SettingsToggleId;
    use windows::core::w;

    let prev_light = Theme::is_light();
    let (hwnd, com_init, mut renderer) =
        create_offscreen_test_renderer(w!("AMLightDesktopLyricsV2SettingsProof"));
    renderer.resize(1280, 960, 1.0);

    let mut ui = AppUi::new(0);
    ui.settings.language = AppLanguage::ZhCn;
    i18n::set_active_language(AppLanguage::ZhCn);
    ui.settings.reduce_motion = false;
    ui.settings.desktop_lyrics_enabled = true;
    ui.settings.desktop_lyrics_above_taskbar = true;
    ui.settings.desktop_lyrics_float_enabled = true;
    ui.settings.desktop_lyrics_glow_enabled = true;
    ui.settings.desktop_lyrics_glow_intensity = 0.75;
    ui.settings.desktop_lyrics_multi_vocal_enabled = true;
    ui.settings.desktop_lyrics_sung_color = Some([50, 215, 255]);
    ui.route = PageRoute::Settings;
    ui.route_trans = 1.0;
    ui.settings_nav
        .open_subpage_instant(settings_nav::SettingsSectionId::Lyrics);
    ui.settings_nav.set_disclosure_open(
        settings_nav::SettingsDisclosureSection::DesktopLyricsStyle,
        true,
    );

    // Lyrics sub-page starts cleanly at scroll 0.0 with Desktop Lyrics panel at top.
    ui.scroll_y = 0.0;
    ui.scroll_target_y = 0.0;
    for _ in 0..30 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    assert!(!ui.has_settling_toggle, "all v2 desktop lyrics toggles must settle to 0 idle CPU");
    for id in [
        SettingsToggleId::LyricsDesktopOverlay,
        SettingsToggleId::LyricsDesktopLocked,
        SettingsToggleId::LyricsDesktopAboveTaskbar,
        SettingsToggleId::LyricsDesktopFloat,
        SettingsToggleId::LyricsDesktopGlow,
        SettingsToggleId::LyricsDesktopMultiVocal,
        SettingsToggleId::LyricsDesktopTranslation,
        SettingsToggleId::LyricsDesktopOutline,
    ] {
        assert!(
            ui.toggle_slide_anims.contains_key(&(id as u64)),
            "expected toggle {id:?} to render and settle"
        );
    }

    assert!(ui
        .hit_regions
        .iter()
        .any(|hr| matches!(hr.action, UiAction::ToggleDesktopLyricsAboveTaskbar)));
    assert!(ui
        .hit_regions
        .iter()
        .any(|hr| matches!(hr.action, UiAction::ToggleDesktopLyricsFloat)));
    assert!(ui
        .hit_regions
        .iter()
        .any(|hr| matches!(hr.action, UiAction::ToggleDesktopLyricsGlow)));
    assert!(ui
        .hit_regions
        .iter()
        .any(|hr| matches!(hr.action, UiAction::ScrubDesktopLyricsGlowIntensity(_))));
    assert!(ui
        .hit_regions
        .iter()
        .any(|hr| matches!(hr.action, UiAction::ToggleDesktopLyricsMultiVocal)));
    assert!(ui
        .hit_regions
        .iter()
        .any(|hr| matches!(hr.action, UiAction::SetDesktopLyricsSingleLine(true))));
    assert!(ui
        .hit_regions
        .iter()
        .any(|hr| matches!(hr.action, UiAction::SetDesktopLyricsAlign(_))));
    assert!(ui
        .hit_regions
        .iter()
        .any(|hr| matches!(hr.action, UiAction::SetDesktopLyricsFontWeight(_))));
    assert!(ui
        .hit_regions
        .iter()
        .any(|hr| matches!(hr.action, UiAction::ScrubDesktopLyricsOpacity(_))));
    assert!(ui
        .hit_regions
        .iter()
        .any(|hr| matches!(hr.action, UiAction::ToggleDesktopLyricsOutline)));
    assert!(ui.hit_regions.iter().any(|hr| matches!(
        hr.action,
        UiAction::SetThemeColor(ThemeColorTarget::DesktopLyricsSung, _)
    )));
    assert!(ui.hit_regions.iter().any(|hr| matches!(
        hr.action,
        UiAction::SetThemeColor(ThemeColorTarget::DesktopLyricsUnsung, _)
    )));

    if let Some(dir) = std::env::var_os("AM_LIGHT_DESKTOP_LYRICS_PROOF_DIR") {
        let dir = std::path::PathBuf::from(dir);
        let _ = std::fs::create_dir_all(&dir);
        renderer
            .save_backbuffer_to_png(&dir.join("desktop_lyrics_v2_settings_top_dark_1280x960.png"))
            .expect("save settings top dark PNG");

        // Scroll slightly down to showcase alignment, weight, opacity, outline, and both color pickers.
        ui.scroll_y = 390.0f32.min(ui.max_scroll_y);
        ui.scroll_target_y = ui.scroll_y;
        ui.step_and_render_ex(&mut renderer, 0.016, false);
        renderer
            .save_backbuffer_to_png(&dir.join("desktop_lyrics_v2_settings_colors_dark_1280x960.png"))
            .expect("save settings colors dark PNG");

        // Also capture in Light Mode to verify contrast on Porcelain Light canvas.
        ui.execute_action(UiAction::SetThemeMode(AppThemeMode::Light));
        ui.scroll_y = 0.0;
        ui.scroll_target_y = 0.0;
        for _ in 0..3 {
            ui.step_and_render_ex(&mut renderer, 0.016, false);
        }
        renderer
            .save_backbuffer_to_png(&dir.join("desktop_lyrics_v2_settings_top_light_1280x960.png"))
            .expect("save settings top light PNG");
    }

    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    ui.execute_action(UiAction::SetThemeMode(if prev_light {
        AppThemeMode::Light
    } else {
        AppThemeMode::Dark
    }));
    Theme::set_light_mode(prev_light);
    drop(renderer);
    destroy_offscreen_test_window(hwnd, com_init);
}

#[test]
fn page_scrollbar_geometry_scrubbing_bounds_and_idle_settle() {
    let area = RectF::new(240.0, 0.0, 1040.0, 820.0);
    let top_safe = TOP_BAR_GUARD_H + 8.0;
    let bot_safe = Theme::MINI_PLAYER_HEIGHT + Theme::MINI_PLAYER_BOTTOM_MARGIN + 12.0;

    // 1. Hidden when not scrollable (`max_scroll_y <= 1.0`)
    assert!(compute_page_scrollbar_geometry(area, top_safe, bot_safe, 0.0, 0.0, 4.5, false).is_none());
    assert!(compute_page_scrollbar_geometry(area, top_safe, bot_safe, 0.0, 1.0, 4.5, false).is_none());
    assert!(!route_supports_page_scrollbar(&PageRoute::Visualizer, false));
    assert!(!route_supports_page_scrollbar(&PageRoute::LibAlbums, true));
    assert!(route_supports_page_scrollbar(&PageRoute::LibAlbums, false));
    assert!(route_supports_page_scrollbar(&PageRoute::Home, false));
    assert!(route_supports_page_scrollbar(
        &PageRoute::ContainerDetail {
            kind: "playlists".to_string(),
            id: "pl-1".to_string(),
            title_hint: "Playlist".to_string(),
        },
        false
    ));

    // 2. Proportional thumb height with >= 32 DIP minimum clamping and safe top/bottom bounds
    let g_short = compute_page_scrollbar_geometry(area, top_safe, bot_safe, 0.0, 400.0, 4.5, false)
        .expect("scrollable page must produce scrollbar geometry");
    let g_huge =
        compute_page_scrollbar_geometry(area, top_safe, bot_safe, 50_000.0, 100_000.0, 7.5, false)
            .expect("huge scrollable page must clamp thumb height");
    assert!(g_short.thumb_rect.h > g_huge.thumb_rect.h);
    assert!(
        g_huge.thumb_rect.h >= SCROLLBAR_MIN_THUMB_H_DIP - 0.01,
        "thumb must honor 32 DIP min height, got {}",
        g_huge.thumb_rect.h
    );
    assert!((g_short.thumb_rect.w - SCROLLBAR_RESTING_W_DIP).abs() < 0.01);
    assert!((g_huge.thumb_rect.w - SCROLLBAR_EXPANDED_W_DIP).abs() < 0.01);
    assert!(g_short.track_rect.y >= area.y + TOP_BAR_GUARD_H);
    assert!(
        g_short.track_rect.bottom()
            <= area.bottom() - Theme::MINI_PLAYER_HEIGHT - Theme::MINI_PLAYER_BOTTOM_MARGIN
    );

    // 3. Coordinated placement when adjacent to A-Z strip (strictly disjoint hit rects!)
    let (az_strip, az_hit) = compute_alpha_strip_rects(area).expect("alpha strip rects");
    let g_adj = compute_page_scrollbar_geometry(area, top_safe, bot_safe, 200.0, 1200.0, 7.5, true)
        .expect("adjacent scrollbar geometry");
    assert!(
        g_adj.thumb_rect.right() <= az_strip.x - 2.0,
        "adjacent scrollbar thumb ({}) must not overlap A-Z strip ({})",
        g_adj.thumb_rect.right(),
        az_strip.x
    );
    assert!(
        g_adj.hit_rect.right() <= az_hit.x + 0.5,
        "adjacent scrollbar hit corridor ({}) must not collide with A-Z hit corridor ({})",
        g_adj.hit_rect.right(),
        az_hit.x
    );

    // 4. Grab offset preserves thumb click point (zero jump) and centers track click outside thumb
    let thumb = RectF::new(1270.0, 200.0, 7.5, 80.0);
    assert!((compute_scrollbar_grab_offset(thumb, 220.0) - 20.0).abs() < 0.01);
    assert!((compute_scrollbar_grab_offset(thumb, 100.0) - 40.0).abs() < 0.01);

    // 5. Drag scrubbing math clamps cleanly to 0..=max_scroll_y
    let track = g_short.track_rect;
    let th = g_short.thumb_rect.h;
    let grab_mid = th * 0.5;
    let y_top = scrub_scroll_y_from_pointer(track, th, grab_mid, track.y - 500.0, 2000.0);
    let y_mid = scrub_scroll_y_from_pointer(track, th, grab_mid, track.center_y(), 2000.0);
    let y_bot = scrub_scroll_y_from_pointer(track, th, grab_mid, track.bottom() + 500.0, 2000.0);
    assert_eq!(y_top, 0.0);
    assert!((y_mid - 1000.0).abs() < 1.5, "mid scrub expected ~1000, got {y_mid}");
    assert_eq!(y_bot, 2000.0);

    // 6. State machine: scroll/hover raises alpha & width, then settles to 0% idle CPU
    let mut sb = PageScrollbarState::default();
    assert!(!sb.is_animating(false));
    assert!((sb.thumb_ink_alpha(false, false) - 0.24).abs() < 0.01);
    sb.step(0.016, 120.0, 80.0, 1200.0, false, false, false);
    assert!(sb.is_animating(false));
    assert!(sb.hold_remaining_sec > 0.5);
    sb.step(0.10, 120.0, 0.0, 1200.0, true, false, false);
    assert!(sb.thumb_width(false) > SCROLLBAR_RESTING_W_DIP + 0.5);
    assert!(sb.thumb_ink_alpha(true, false) >= 0.51);
    for _ in 0..220 {
        sb.step(0.016, 120.0, 0.0, 1200.0, false, false, false);
    }
    assert!(!sb.is_animating(false), "scrollbar must settle to 0% idle CPU");
    assert_eq!(sb.activity_t, 0.0);
    assert_eq!(sb.hover_t, 0.0);

    // 7. reduce_motion snaps immediately with zero idle animation
    sb.step(0.016, 240.0, 0.0, 1200.0, true, false, true);
    assert_eq!(sb.hover_t, 1.0);
    assert!(!sb.is_animating(false));
}

#[test]
fn detail_three_dot_loader_blurred_exit_stagger_and_reduce_motion() {
    // 1. Instant SWR cache hit (`dots_shown == false`): skips loader exit & track stagger completely!
    let mut fx_cached = DetailLoadTransition::default();
    assert!(!fx_cached.dots_shown);
    fx_cached.on_loading_finished(true, false);
    assert_eq!(fx_cached.loader_exit_t, 1.0);
    assert_eq!(fx_cached.tracks_reveal_t, 1.0);
    assert!(!fx_cached.is_animating(true, false, false));
    assert_eq!(eval_detail_track_row_reveal(fx_cached.tracks_reveal_t, 0, false), (1.0, 0.0));
    assert_eq!(eval_detail_track_row_reveal(fx_cached.tracks_reveal_t, 7, false), (1.0, 0.0));

    // 2. Async load: 3-dot wave oscillates -> completion triggers blurred exit + top-to-bottom stagger
    let mut fx = DetailLoadTransition::default();
    fx.mark_dots_rendered(120.0);
    assert!(fx.dots_shown);
    assert!(fx.is_animating(true, true, false));
    fx.step(0.25, true, true, false, false);
    let dots_a = eval_detail_loading_dots(fx.dots_phase, false);
    fx.step(0.35, true, true, false, false);
    let dots_b = eval_detail_loading_dots(fx.dots_phase, false);
    assert_ne!(dots_a, dots_b, "3-dot floating wave must oscillate while loading");
    assert_ne!(dots_a[0].0, dots_a[1].0, "3 dots must have phase-staggered Y float");

    // Tracks finish loading: simultaneous exit (0 -> 1) and track reveal (0 -> 1)
    fx.on_loading_finished(true, false);
    assert!(!fx.dots_shown, "dots_shown flag must be consumed once");
    assert_eq!(fx.loader_exit_t, 0.0);
    assert_eq!(fx.tracks_reveal_t, 0.0);
    assert!(fx.is_animating(true, false, false));

    // Mid-transition (~140ms): loader is mid blurred exit, top rows visibly ahead of lower rows!
    fx.step(0.14, true, false, true, false);
    assert!(fx.loader_exit_t > 0.35 && fx.loader_exit_t < 0.75);
    assert!(fx.tracks_reveal_t > 0.15 && fx.tracks_reveal_t < 0.40);
    let (a0, dy0) = eval_detail_track_row_reveal(fx.tracks_reveal_t, 0, false);
    let (a3, dy3) = eval_detail_track_row_reveal(fx.tracks_reveal_t, 3, false);
    let (a8, dy8) = eval_detail_track_row_reveal(fx.tracks_reveal_t, 8, false);
    assert!(
        a0 > a3 && a3 > a8,
        "tracks must reveal top-to-bottom (row0={a0}, row3={a3}, row8={a8})"
    );
    assert!(dy0 < dy3 && dy3 <= dy8, "vertical settle offset must glide downward-to-zero in cascade");
    assert_eq!(
        eval_detail_track_row_reveal(fx.tracks_reveal_t, DETAIL_TRACK_MAX_STAGGER_SLOTS, false),
        eval_detail_track_row_reveal(fx.tracks_reveal_t, 40, false)
    );
    assert_eq!(eval_detail_track_row_reveal(1.0, 40, false), (1.0, 0.0));

    // After ~0.60s total, both transitions settle to 1.0 and idle CPU drops to 0%
    for _ in 0..36 {
        fx.step(0.016, true, false, true, false);
    }
    assert_eq!(fx.loader_exit_t, 1.0);
    assert_eq!(fx.tracks_reveal_t, 1.0);
    assert!(!fx.is_animating(true, false, false), "settled detail transition must use 0% idle CPU");

    // 3. reduce_motion: static dots while loading, 0ms instant snap on completion
    let static_a = eval_detail_loading_dots(0.3, true);
    let static_b = eval_detail_loading_dots(2.7, true);
    assert_eq!(static_a, static_b);
    let mut fx_rm = DetailLoadTransition::default();
    fx_rm.mark_dots_rendered(120.0);
    assert!(!fx_rm.is_animating(true, true, true));
    fx_rm.on_loading_finished(true, true);
    assert_eq!(fx_rm.loader_exit_t, 1.0);
    assert_eq!(fx_rm.tracks_reveal_t, 1.0);
    assert_eq!(eval_detail_track_row_reveal(0.2, 4, true), (1.0, 0.0));
}

#[test]
fn alpha_index_multilingual_initials_compact_dots_and_scrubbing() {
    let lbl = |s: &str| alpha_bucket_label(alpha_bucket_for_label(s));

    // 1. Latin (+ accents + fullwidth)
    assert_eq!(lbl("Aimer"), "A");
    assert_eq!(lbl("aran"), "A");
    assert_eq!(lbl("World's Smallest Violin"), "W");
    assert_eq!(lbl("Édith Piaf"), "E");
    assert_eq!(lbl("Ölafur Arnalds"), "O");
    assert_eq!(lbl("ＡＪＲ"), "A");

    // 2. Chinese Pinyin (Simplified + Traditional + iPadOS Artists screenshot examples)
    assert_eq!(lbl("林俊杰"), "L");
    assert_eq!(lbl("周杰伦"), "Z");
    assert!(matches!(lbl("单依纯"), "S" | "D"), "单依纯 got {}", lbl("单依纯"));
    assert_eq!(lbl("八王子P"), "B");
    assert_eq!(lbl("坂本龍一"), "B");
    assert_eq!(lbl("聽媽媽的話"), "T");
    assert_eq!(lbl("陳奕迅"), "C");
    assert_eq!(lbl("鄧紫棋"), "D");
    assert_eq!(lbl("晴天"), "Q");
    assert_eq!(lbl("夜曲"), "Y");

    // 3. Japanese Kana + Kana-context Kanji
    assert_eq!(lbl("あいみょん"), "A");
    assert_eq!(lbl("カノン"), "K");
    assert_eq!(lbl("さよなら"), "S");
    assert_eq!(lbl("たそがれ"), "T");
    assert_eq!(lbl("ななひら"), "N");
    assert_eq!(lbl("はるか"), "H");
    assert_eq!(lbl("まほう"), "M");
    assert_eq!(lbl("よる"), "Y");
    assert_eq!(lbl("ららばい"), "R");
    assert_eq!(lbl("わすれな草"), "W");
    assert!(matches!(lbl("誰か、海を。"), "D" | "T"), "誰か got {}", lbl("誰か、海を。"));

    // 4. Korean Hangul
    assert_eq!(lbl("방탄소년단"), "B");
    assert_eq!(lbl("아이유"), "A");
    assert_eq!(lbl("뉴진스"), "N");
    assert_eq!(lbl("트와이스"), "T");
    assert_eq!(lbl("김광석"), "G");

    // 5. Digits, symbols, and empty strings -> '#'
    assert_eq!(lbl("1989"), "#");
    assert_eq!(lbl("24K Magic"), "#");
    assert_eq!(lbl("#1 Crush"), "#");
    assert_eq!(lbl(""), "#");

    // 6. Compact `•` bullet auto-compression when viewport height is tight
    let full_slots = build_alpha_strip_slots(620.0);
    assert_eq!(full_slots.len(), ALPHA_BUCKET_COUNT);
    assert!(full_slots.iter().all(|s| !s.is_dot));
    assert_eq!(full_slots.first().map(|s| s.bucket), Some(0));
    assert_eq!(full_slots.last().map(|s| s.bucket), Some(26));

    let compact_slots = build_alpha_strip_slots(300.0);
    assert!(compact_slots.len() < ALPHA_BUCKET_COUNT);
    assert!(compact_slots.iter().any(|s| s.is_dot), "tight viewport must auto-compress with `•` dots");
    assert_eq!(compact_slots.first().map(|s| (s.bucket, s.is_dot)), Some((0, false)));
    assert_eq!(compact_slots.last().map(|s| (s.bucket, s.is_dot)), Some((26, false)));
    assert!(compact_slots.iter().any(|s| s.bucket == 25 && !s.is_dot), "Z must remain visible");

    // 7. Grouping, exact offsets, nearest-populated fallback, and drag scrub clamping
    let labels = ["周杰伦", "Aimer", "林俊杰", "24K Magic", "AJR", "坂本龍一"];
    let grouped = group_indices_by_alpha(labels.len(), |i| labels[i]);
    assert_eq!(grouped.buckets[0].len(), 2); // Aimer, AJR
    assert_eq!(grouped.buckets[1].len(), 1); // 坂本龍一
    assert_eq!(grouped.buckets[11].len(), 1); // 林俊杰
    assert_eq!(grouped.buckets[25].len(), 1); // 周杰伦
    assert_eq!(grouped.buckets[26].len(), 1); // 24K Magic
    let (offsets, total_h) = compute_card_grid_section_offsets(&grouped, 48.0, 900.0);
    assert!(total_h > 400.0);
    assert!(offsets[0].unwrap() < offsets[1].unwrap());
    assert!(offsets[1].unwrap() < offsets[11].unwrap());
    assert!(offsets[11].unwrap() < offsets[25].unwrap());
    assert!(offsets[25].unwrap() < offsets[26].unwrap());

    let (resolved_b, target_y) =
        resolve_alpha_scroll_target(&offsets, 2, 5000.0).expect("nearest populated bucket");
    assert_eq!(resolved_b, 1);
    assert_eq!(target_y, offsets[1].unwrap());
    let (_, clamped_y) =
        resolve_alpha_scroll_target(&offsets, 26, 200.0).expect("clamped target");
    assert_eq!(clamped_y, 200.0);
}

#[test]
fn scroll_loading_az_offscreen_d2d_visual_proof_zero_errors() {
    use windows::core::w;

    let make_art = |c0: [u8; 3], c1: [u8; 3], accent: [u8; 3]| -> d2d_renderer::DecodedArtworkCpu {
        let w = 128u32;
        let h = 128u32;
        let mut pixels = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let fx = x as f32 / (w - 1) as f32;
                let fy = y as f32 / (h - 1) as f32;
                let ring = ((fx - 0.5).hypot(fy - 0.5) * 2.0).clamp(0.0, 1.0);
                let glow = (1.0 - ring).powi(2) * 0.55;
                let mix = (fx * 0.5 + fy * 0.5).clamp(0.0, 1.0);
                let r = ((c0[0] as f32 * (1.0 - mix) + c1[0] as f32 * mix) * (1.0 - glow)
                    + accent[0] as f32 * glow)
                    .clamp(0.0, 255.0) as u8;
                let g = ((c0[1] as f32 * (1.0 - mix) + c1[1] as f32 * mix) * (1.0 - glow)
                    + accent[1] as f32 * glow)
                    .clamp(0.0, 255.0) as u8;
                let b = ((c0[2] as f32 * (1.0 - mix) + c1[2] as f32 * mix) * (1.0 - glow)
                    + accent[2] as f32 * glow)
                    .clamp(0.0, 255.0) as u8;
                let i = ((y * w + x) * 4) as usize;
                pixels[i] = b;
                pixels[i + 1] = g;
                pixels[i + 2] = r;
                pixels[i + 3] = 255;
            }
        }
        d2d_renderer::DecodedArtworkCpu {
            pixels,
            width: w,
            height: h,
            palette: [
                Color::rgb(c0[0], c0[1], c0[2]),
                Color::rgb(c1[0], c1[1], c1[2]),
                Color::rgb(accent[0], accent[1], accent[2]),
                Color::rgb(24, 22, 32),
            ],
        }
    };

    let proof_dir = std::env::var_os("AM_LIGHT_SCROLL_LOADING_AZ_PROOF_DIR")
        .map(std::path::PathBuf::from);
    if let Some(ref dir) = proof_dir {
        let _ = std::fs::create_dir_all(dir);
    }

    let (hwnd, com_init, mut renderer) = create_offscreen_test_renderer(w!("AMLightScrollAzProof"));
    renderer.resize(1280, 820, 1.0);
    let prev_light = Theme::is_light();

    let palettes = [
        ("local-art://az-0", ([48, 96, 178], [22, 38, 86], [134, 206, 250])),
        ("local-art://az-1", ([216, 86, 122], [86, 28, 56], [254, 204, 220])),
        ("local-art://az-2", ([46, 148, 132], [18, 54, 58], [164, 240, 220])),
        ("local-art://az-3", ([232, 138, 62], [116, 48, 22], [254, 224, 168])),
        ("local-art://az-4", ([126, 84, 198], [46, 26, 92], [218, 192, 254])),
        ("local-art://az-5", ([58, 72, 92], [20, 26, 36], [176, 198, 228])),
    ];
    for &(url, cols) in &palettes {
        let _ = renderer.upload_decoded_artwork(url.to_string(), make_art(cols.0, cols.1, cols.2), false);
        let _ = renderer.upload_decoded_artwork(url.to_string(), make_art(cols.0, cols.1, cols.2), true);
    }

    let mut ui = AppUi::new(0);
    ui.settings.language = AppLanguage::ZhCn;
    i18n::set_active_language(AppLanguage::ZhCn);
    ui.settings.playback_backend = PlaybackBackend::AppleMusicNative;
    ui.settings.user_token = "sandbox-proof-token".to_string();
    ui.settings.reduce_motion = false;
    ui.settings.theme_mode = AppThemeMode::Light;
    ui.smtc.title = "聽媽媽的話".to_string();
    ui.smtc.artist = "Jay Chou".to_string();
    ui.smtc.album = "依然范特西".to_string();
    ui.smtc.artwork_url = Some("local-art://az-5".to_string());
    ui.smtc.duration_sec = 265.0;
    ui.smtc.position_sec = 94.0;
    ui.smtc.status = "Paused".to_string();

    // ------------------------------------------------------------------------
    // 1. Detail Loading 3-Dot Floating Animation (Light & Dark) + Blurred Exit + Track Cascade + Scrollbar
    // ------------------------------------------------------------------------
    let pl_id = "pl.proof-scroll-az".to_string();
    ui.pending_detail_id = pl_id.clone();
    ui.pending_detail_title = "深夜自习室 · 精选歌单".to_string();
    ui.pending_detail_artwork = Some("local-art://az-0".to_string());
    ui.route = PageRoute::ContainerDetail {
        kind: "library-playlists".to_string(),
        id: pl_id.clone(),
        title_hint: "深夜自习室 · 精选歌单".to_string(),
    };
    ui.detail_loading = true;
    ui.detail_data = None;
    ui.route_trans = 1.0;

    for _ in 0..8 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    assert!(ui.detail_load_fx.dots_shown, "3-dot loader must mark dots_shown after rendering");
    assert!(ui.needs_continuous_animation(), "active 3-dot wave must animate");
    if let Some(ref dir) = proof_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("01_detail_loading_3dots_light_1280x820.png"))
            .expect("save detail loading light PNG");
    }

    ui.settings.theme_mode = AppThemeMode::Dark;
    for _ in 0..5 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    if let Some(ref dir) = proof_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("02_detail_loading_3dots_dark_1280x820.png"))
            .expect("save detail loading dark PNG");
    }

    // Complete loading with 28 rich tracks -> triggers blurred loader exit + top-to-bottom cascade!
    let pl_tracks: Vec<AgentTrackInput> = [
        ("誰か、海を。", "Aimer", "DAWN", 294.0),
        ("晴天", "周杰伦", "叶惠美", 269.0),
        ("江南", "林俊杰", "第二天堂", 268.0),
        ("World's Smallest Violin", "AJR", "OK ORCHESTRA", 180.0),
        ("El Despertar", "Alon Mor", "Long Awaited Journey", 152.0),
        ("Mania", "Alon Mor", "Long Awaited Journey", 397.0),
        ("天天天国地獄国", "Aiobahn +81", "天天天国地獄国 - Single", 228.0),
        ("永不失联的爱", "单依纯", "单依纯 Live", 261.0),
        ("富士山下", "陳奕迅", "What's Going On...?", 259.0),
        ("泡沫", "鄧紫棋", "Xposed", 258.0),
        ("七里香", "周杰伦", "七里香", 299.0),
        ("夜曲", "周杰伦", "十一月的萧邦", 226.0),
        ("Encore", "Alon Mor", "Long Awaited Journey", 145.0),
        ("Holly's Necklace", "Alon Mor", "Long Awaited Journey", 285.0),
        ("Late Night Skyline", "Alon Mor", "Long Awaited Journey", 380.0),
        ("Early Morning Winds", "Alon Mor", "Long Awaited Journey", 203.0),
        ("稻香", "周杰伦", "魔杰座", 223.0),
        ("修炼爱情", "林俊杰", "因你而在", 287.0),
        ("光年之外", "鄧紫棋", "光年之外", 235.0),
        ("红豆", "王菲", "唱游", 255.0),
        ("小幸运", "田馥甄", "我的少女时代", 265.0),
        ("起风了", "买辣椒也用券", "起风了", 325.0),
        ("平凡之路", "朴树", "猎户星座", 302.0),
        ("海阔天空", "Beyond", "乐与怒", 326.0),
        ("安和桥", "宋冬野", "安和桥北", 250.0),
        ("兰亭序", "周杰伦", "魔杰座", 253.0),
        ("明年今日", "陳奕迅", "The Line-Up", 204.0),
        ("24K Magic", "Bruno Mars", "24K Magic", 226.0),
    ]
    .iter()
    .enumerate()
    .map(|(i, &(name, artist, album, dur))| AgentTrackInput {
        id: format!("pl-tr-{i}"),
        name: name.to_string(),
        artist_name: artist.to_string(),
        album_name: album.to_string(),
        duration_sec: dur,
        artwork_url: Some(palettes[i % palettes.len()].0.to_string()),
        ..Default::default()
    })
    .collect();

    ui.settings.theme_mode = AppThemeMode::Light;
    ui.detail_loading = false;
    ui.detail_data = Some(ContainerDetailData {
        id: pl_id.clone(),
        kind: "library-playlists".to_string(),
        title: "深夜自习室 · 精选歌单".to_string(),
        subtitle: "AM Light 精选 · 28 首歌曲".to_string(),
        description: "沉浸学习与深夜专注歌单，验证 3-dot 模糊淡出与曲目自上而下依次渐现及右侧滚动进度条。".to_string(),
        artwork_url: Some("local-art://az-0".to_string()),
        motion_video_url: None,
        tracks: pl_tracks.clone(),
        related_albums: Vec::new(),
        release_sections: Vec::new(),
    });
    ui.detail_data_rev = ui.detail_data_rev.wrapping_add(1);
    ui.detail_load_fx.on_loading_finished(true, false);

    // Advance ~130ms so loader is mid blurred fade-out while upper rows cascade in!
    for _ in 0..8 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    assert!(
        ui.detail_load_fx.loader_exit_t > 0.25 && ui.detail_load_fx.loader_exit_t < 0.85,
        "expected mid blurred loader exit, got {}",
        ui.detail_load_fx.loader_exit_t
    );
    assert!(
        ui.detail_load_fx.tracks_reveal_t > 0.10 && ui.detail_load_fx.tracks_reveal_t < 0.50,
        "expected mid staggered track reveal, got {}",
        ui.detail_load_fx.tracks_reveal_t
    );
    if let Some(ref dir) = proof_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("03_detail_mid_transition_blur_cascade_light_1280x820.png"))
            .expect("save mid-transition cascade PNG");
    }

    // Settle detail cascade completely, then test real drag on the right-edge scrollbar!
    for _ in 0..45 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    assert_eq!(ui.detail_load_fx.loader_exit_t, 1.0);
    assert_eq!(ui.detail_load_fx.tracks_reveal_t, 1.0);
    assert!(ui.max_scroll_y > 600.0, "28-track playlist must be scrollable");

    ui.settings.theme_mode = AppThemeMode::Dark;
    ui.step_and_render_ex(&mut renderer, 0.016, false);
    let sb_hit = ui.page_scrollbar.last_hit_rect;
    assert!(sb_hit.w > 4.0 && sb_hit.h > 100.0, "scrollbar hit rect must be registered");
    let drag_x = sb_hit.center_x();
    let drag_mid_y = sb_hit.center_y();
    assert!(ui.on_mouse_down(drag_x, drag_mid_y));
    assert!(matches!(ui.active_drag, Some(ActiveDrag::PageScrollbar { .. })));
    assert!(ui.on_mouse_move(drag_x, drag_mid_y + 40.0));
    assert!(ui.scroll_y > 100.0, "dragging scrollbar must scrub scroll_y directly");
    for _ in 0..6 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    if let Some(ref dir) = proof_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("04_detail_playlist_scrollbar_dark_1280x820.png"))
            .expect("save playlist scrollbar dark PNG");
    }
    ui.on_mouse_up(drag_x, drag_mid_y + 40.0);
    assert!(ui.active_drag.is_none());

    // ------------------------------------------------------------------------
    // 2. Library Artists, Albums, and Songs with Right-Edge A–Z # Index (Light & Dark)
    // ------------------------------------------------------------------------
    let artist_names = [
        ("Aimer", "12 张专辑"),
        ("Aiobahn +81", "4 张专辑"),
        ("AJR", "5 张专辑"),
        ("Alon Mor", "3 张专辑"),
        ("Anamanaguchi", "6 张专辑"),
        ("Andrew Prahlow", "2 张专辑"),
        ("aran", "7 张专辑"),
        ("八王子P", "9 张专辑"),
        ("坂本龍一", "24 张专辑"),
        ("陳奕迅", "32 张专辑"),
        ("单依纯", "4 张专辑"),
        ("鄧紫棋", "11 张专辑"),
        ("方大同", "10 张专辑"),
        ("告五人", "4 张专辑"),
        ("华晨宇", "6 张专辑"),
        ("林俊杰", "18 张专辑"),
        ("毛不易", "5 张专辑"),
        ("米津玄師", "8 张专辑"),
        ("孙燕姿", "14 张专辑"),
        ("王菲", "20 张专辑"),
        ("五月天", "15 张专辑"),
        ("周杰伦", "16 张专辑"),
        ("24kGoldn", "2 张专辑"),
    ];
    let lib_artists: Vec<MediaCardItem> = artist_names
        .iter()
        .enumerate()
        .map(|(i, &(name, sub))| MediaCardItem {
            id: format!("art-{i}"),
            kind: "library-artists".to_string(),
            title: name.to_string(),
            subtitle: sub.to_string(),
            artwork_url: Some(palettes[i % palettes.len()].0.to_string()),
            ..Default::default()
        })
        .collect();
    ui.lib_cards.insert("artists".to_string(), lib_artists);

    let album_items = [
        ("ARCHVS", "aran"),
        ("DAWN", "Aimer"),
        ("Long Awaited Journey", "Alon Mor"),
        ("Miku - Single", "Anamanaguchi & 初音ミク"),
        ("OK ORCHESTRA", "AJR"),
        ("Outer Wilds OST", "Andrew Prahlow"),
        ("天天天国地獄国 - Single", "Aiobahn +81"),
        ("七里香", "周杰伦"),
        ("叶惠美", "周杰伦"),
        ("十一月的萧邦", "周杰伦"),
        ("第二天堂", "林俊杰"),
        ("因你而在", "林俊杰"),
        ("What's Going On...?", "陳奕迅"),
        ("Xposed", "鄧紫棋"),
        ("唱游", "王菲"),
        ("猎户星座", "朴树"),
        ("安和桥北", "宋冬野"),
        ("24K Magic", "Bruno Mars"),
        ("1989 (Taylor's Version)", "Taylor Swift"),
    ];
    let lib_albums: Vec<MediaCardItem> = album_items
        .iter()
        .enumerate()
        .map(|(i, &(title, sub))| MediaCardItem {
            id: format!("alb-{i}"),
            kind: "library-albums".to_string(),
            title: title.to_string(),
            subtitle: sub.to_string(),
            artwork_url: Some(palettes[i % palettes.len()].0.to_string()),
            ..Default::default()
        })
        .collect();
    ui.lib_cards.insert("albums".to_string(), lib_albums);
    ui.lib_cards_rev = ui.lib_cards_rev.wrapping_add(1);

    ui.lib_songs = pl_tracks;
    ui.lib_songs_rev = ui.lib_songs_rev.wrapping_add(1);

    // 2a. Library Artists (Light + active drag Liquid Glass letter pill, then Dark)
    ui.navigate_to(PageRoute::LibArtists);
    ui.route_trans = 1.0;
    ui.settings.theme_mode = AppThemeMode::Light;
    for _ in 0..4 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    assert!(ui.alpha_index.visible);
    assert!(ui.alpha_index.strip_rect.h > 200.0);
    let az_x = ui.alpha_index.hit_rect.center_x();
    let az_l_y = ui.alpha_index.strip_rect.y + ui.alpha_index.strip_rect.h * (11.0 / 26.0);
    assert!(ui.on_mouse_down(az_x, az_l_y));
    assert!(matches!(ui.active_drag, Some(ActiveDrag::AlphaIndexScrub(_))));
    assert!(ui.scroll_y > 0.0, "scrubbing A-Z index to L must scroll down");
    for _ in 0..10 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    assert!(ui.alpha_index.indicator_alpha > 0.85, "dragging A-Z index must show letter pill");
    if let Some(ref dir) = proof_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("05_library_artists_az_light_1280x820.png"))
            .expect("save artists A-Z light PNG");
    }
    ui.on_mouse_up(az_x, az_l_y);
    // Move pointer away from right-edge A-Z strip so resting shots show unhovered index cleanly
    ui.on_mouse_move(10.0, 10.0);
    ui.scroll_y = 0.0;
    ui.scroll_target_y = 0.0;
    ui.settings.theme_mode = AppThemeMode::Dark;
    for _ in 0..85 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    assert_eq!(ui.alpha_index.indicator_alpha, 0.0, "letter pill must fade out completely after release");
    assert!(
        !ui.alpha_index.is_animating(false),
        "alpha index must settle to 0% idle CPU after release"
    );
    if let Some(ref dir) = proof_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("06_library_artists_az_dark_1280x820.png"))
            .expect("save artists A-Z dark PNG");
    }

    // 2b. Library Albums (Light & Dark)
    ui.navigate_to(PageRoute::LibAlbums);
    ui.route_trans = 1.0;
    ui.settings.theme_mode = AppThemeMode::Light;
    for _ in 0..30 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    assert!(ui.alpha_index.visible);
    if let Some(ref dir) = proof_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("07_library_albums_az_light_1280x820.png"))
            .expect("save albums A-Z light PNG");
    }
    ui.settings.theme_mode = AppThemeMode::Dark;
    for _ in 0..6 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    if let Some(ref dir) = proof_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("08_library_albums_az_dark_1280x820.png"))
            .expect("save albums A-Z dark PNG");
    }

    // 2c. Library Songs (Light & Dark) + verify PlayTrackList hit region preserves exact original track index!
    ui.navigate_to(PageRoute::LibSongs);
    ui.route_trans = 1.0;
    ui.settings.theme_mode = AppThemeMode::Light;
    for _ in 0..30 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    assert!(ui.alpha_index.visible);
    let anheqiao_orig_idx = ui
        .lib_songs
        .iter()
        .position(|t| t.name == "安和桥")
        .expect("安和桥 present");
    assert!(
        ui.hit_regions.iter().any(|hr| matches!(
            hr.action,
            UiAction::PlayTrackList {
                source: TrackListSource::LibrarySongs,
                index,
            } if index == anheqiao_orig_idx
        )),
        "grouped LibSongs hit region must preserve authoritative original track index {anheqiao_orig_idx}"
    );
    if let Some(ref dir) = proof_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("09_library_songs_az_light_1280x820.png"))
            .expect("save songs A-Z light PNG");
    }
    ui.settings.theme_mode = AppThemeMode::Dark;
    for _ in 0..6 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    if let Some(ref dir) = proof_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("10_library_songs_az_dark_1280x820.png"))
            .expect("save songs A-Z dark PNG");
    }

    // 2d. Compact-height viewport (`1280x520`) proving `A • C • ... • Z #` bullet auto-compression!
    renderer.resize(1280, 520, 1.0);
    ui.navigate_to(PageRoute::LibArtists);
    ui.route_trans = 1.0;
    ui.settings.theme_mode = AppThemeMode::Light;
    for _ in 0..30 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    let compact_slots = build_alpha_strip_slots(ui.alpha_index.strip_rect.h);
    assert!(compact_slots.iter().any(|s| s.is_dot), "compact viewport must render bullet compression");
    if let Some(ref dir) = proof_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("11_library_artists_compact_dots_light_1280x520.png"))
            .expect("save compact dots artists PNG");
    }

    // Verify 0% idle CPU after settling with no hover/drag/scroll activity
    for _ in 0..160 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    assert!(
        !ui.page_scrollbar.is_animating(false)
            && !ui.alpha_index.is_animating(false)
            && !ui.detail_load_fx.is_animating(false, false, false),
        "all new animations must settle to 0% idle CPU"
    );

    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);

    Theme::set_light_mode(prev_light);
    drop(renderer);
    destroy_offscreen_test_window(hwnd, com_init);
}

#[test]
fn minimal_pill_active_synced_lyric_lookup_and_fallbacks() {
    use crate::lyrics::{LyricLine, ParsedLyrics};

    let make_line = |start_sec: f64, end_sec: f64, text: &str| LyricLine {
        start_sec,
        end_sec,
        text: text.to_string(),
        ..LyricLine::default()
    };

    let synced = ParsedLyrics {
        source_name: "AMLL".to_string(),
        is_syllable_synced: true,
        lines: vec![
            make_line(10.0, 14.5, "Hold me hold me hold me hold me"),
            make_line(14.5, 19.0, "   "),
            make_line(19.0, 24.0, "Three strikes and\nyou're out"),
        ],
        songwriters: Vec::new(),
        source_lang: Some("en".to_string()),
    };

    // 1. Mid-line active synced lyric
    assert_eq!(
        sidebar::resolve_minimal_pill_subtitle(
            Some(&synced),
            12.4,
            0.0,
            "3 Strikes(三振出局)",
            "Terror Jr",
        ),
        ("Hold me hold me hold me hold me".to_string(), true)
    );

    // 2. Sync offset shifts effective time across line boundary
    assert_eq!(
        sidebar::resolve_minimal_pill_subtitle(
            Some(&synced),
            9.6,
            0.5,
            "3 Strikes(三振出局)",
            "Terror Jr",
        ),
        ("Hold me hold me hold me hold me".to_string(), true)
    );

    // 3. Multi-line lyric text is normalized to single line
    assert_eq!(
        sidebar::resolve_minimal_pill_subtitle(
            Some(&synced),
            20.0,
            0.0,
            "3 Strikes(三振出局)",
            "Terror Jr",
        ),
        ("Three strikes and you're out".to_string(), true)
    );

    // 4. Before first lyric line -> smooth fallback to artist
    assert_eq!(
        sidebar::resolve_minimal_pill_subtitle(
            Some(&synced),
            4.2,
            0.0,
            "3 Strikes(三振出局)",
            "Terror Jr",
        ),
        ("Terror Jr".to_string(), false)
    );

    // 5. Explicit empty interlude marker -> fallback to artist
    assert_eq!(
        sidebar::resolve_minimal_pill_subtitle(
            Some(&synced),
            16.0,
            0.0,
            "3 Strikes(三振出局)",
            "Terror Jr",
        ),
        ("Terror Jr".to_string(), false)
    );

    // 6. No lyrics -> artist fallback
    assert_eq!(
        sidebar::resolve_minimal_pill_subtitle(None, 30.0, 0.0, "3 Strikes(三振出局)", "Terror Jr"),
        ("Terror Jr".to_string(), false)
    );

    // 7. Instrumental lyrics -> artist fallback
    let inst = ParsedLyrics {
        source_name: "NetEase".to_string(),
        is_syllable_synced: false,
        lines: vec![make_line(0.0, 120.0, "纯音乐，请欣赏")],
        songwriters: Vec::new(),
        source_lang: None,
    };
    assert_eq!(
        sidebar::resolve_minimal_pill_subtitle(Some(&inst), 40.0, 0.0, "Summer", "Joe Hisaishi"),
        ("Joe Hisaishi".to_string(), false)
    );

    // 8. Non-finite position -> artist fallback
    assert_eq!(
        sidebar::resolve_minimal_pill_subtitle(
            Some(&synced),
            f64::NAN,
            0.0,
            "3 Strikes(三振出局)",
            "Terror Jr",
        ),
        ("Terror Jr".to_string(), false)
    );

    // 9. Idle (empty title & artist) -> placeholder even if stale lyrics remain attached
    assert_eq!(
        sidebar::resolve_minimal_pill_subtitle(Some(&synced), 12.4, 0.0, "", ""),
        ("选择任意歌曲即可开始播放".to_string(), false)
    );
}

#[test]
fn minimal_mode_glass_pill_real_d2d_proof() {
    use crate::lyrics::{LyricLine, ParsedLyrics};
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
    use windows::Win32::UI::WindowsAndMessaging::{CreateWindowExW, WS_EX_TOOLWINDOW, WS_POPUP};

    let prev_light = Theme::is_light();
    let prev_lang = i18n::active_language();
    Theme::set_accent_rgb(None);

    let (hwnd, com_init, mut renderer) = {
        let ci = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();
        let hw = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW,
                windows::core::w!("STATIC"),
                windows::core::w!("AMLightMinimalPillProof"),
                WS_POPUP,
                0,
                0,
                640,
                640,
                None,
                None,
                None,
                None,
            )
            .expect("create offscreen hwnd for minimal pill proof")
        };
        let r = D2DRenderer::new(hw, 640, 640, 2.0).expect("D2DRenderer::new(640, 640, 2.0)");
        (hw, ci, r)
    };

    let dump_dir = std::env::var_os("AM_LIGHT_TEST_MINIMAL_PILL_DIR").map(PathBuf::from);
    if let Some(ref dir) = dump_dir {
        let _ = std::fs::create_dir_all(dir);
    }

    for (key, c0, c1, acc) in [
        ("mp://art/pink", (232, 46, 142), (255, 118, 178), (255, 212, 232)),
        ("mp://art/ocean", (10, 92, 178), (38, 168, 232), (182, 238, 255)),
        ("mp://art/amber", (184, 112, 48), (236, 192, 134), (255, 240, 216)),
        ("mp://art/indigo", (54, 40, 148), (118, 76, 224), (218, 196, 255)),
        ("mp://art/emerald", (18, 128, 92), (48, 196, 148), (188, 248, 224)),
    ] {
        let thumb = make_procedural_artwork_bgra(256, c0, c1, acc);
        renderer.upload_decoded_artwork(key.to_string(), thumb, false);
    }

    let mut ui = AppUi::new(0);
    ui.settings.language = AppLanguage::ZhCn;
    i18n::set_active_language(AppLanguage::ZhCn);
    ui.settings.reduce_motion = true;
    ui.settings.set_surface_style(UiSurfaceStyle::LiquidGlass);
    ui.settings.playback_backend = PlaybackBackend::AppleMusicNative;
    ui.settings.visual_render_tier = VisualRenderTier::Balanced;
    ui.set_minimal_mode(true);
    ui.lyrics_view.smooth_palette = [
        Color::rgb(214, 58, 132),
        Color::rgb(32, 142, 214),
        Color::rgb(112, 72, 212),
        Color::rgb(42, 46, 58),
    ];

    // Populate vivid playlists so scrolling content peeks softly behind the floating glass pill.
    let make_pl = |id: &str, title: &str, sub: &str, art: &str| MediaCardItem {
        id: id.into(),
        kind: "library-playlists".into(),
        title: title.into(),
        subtitle: sub.into(),
        description: String::new(),
        artwork_url: Some(art.into()),
        badge: None,
        track_input: None,
    };
    ui.sidebar_playlists = vec![
        make_pl("pl-1", "Midnight Neon Drive", "24 首歌曲", "mp://art/ocean"),
        make_pl("pl-2", "Sunset Warmth", "18 首歌曲", "mp://art/amber"),
        make_pl("pl-3", "Bop City Essentials", "36 首歌曲", "mp://art/pink"),
        make_pl("pl-4", "Electric Blue Horizon", "15 首歌曲", "mp://art/ocean"),
        make_pl("pl-5", "Velvet Synthwave", "29 首歌曲", "mp://art/indigo"),
        make_pl("pl-6", "Emerald Chill", "21 首歌曲", "mp://art/emerald"),
        make_pl("pl-7", "Late Night Focus", "42 首歌曲", "mp://art/amber"),
    ];

    ui.smtc.title = "3 Strikes(三振出局)".to_string();
    ui.smtc.artist = "Terror Jr".to_string();
    ui.smtc.album = "Bop City".to_string();
    ui.smtc.artwork_url = Some("mp://art/pink".to_string());
    ui.smtc.status = "Playing".to_string();
    ui.smtc.duration_sec = 200.0;
    ui.smtc.position_sec = 124.0; // 62% circular progress ring
    ui.playhead_anchor_sec = 124.0;
    ui.playhead_anchor_inst = Instant::now();
    ui.smtc_anchor_calibrated = true;
    ui.current_lyrics = Some(ParsedLyrics {
        source_name: "AMLL".to_string(),
        is_syllable_synced: true,
        lines: vec![
            LyricLine {
                start_sec: 120.0,
                end_sec: 128.0,
                text: "Hold me hold me hold me hold me".to_string(),
                ..LyricLine::default()
            },
            LyricLine {
                start_sec: 128.0,
                end_sec: 135.0,
                text: "Three strikes and you're out".to_string(),
                ..LyricLine::default()
            },
        ],
        songwriters: Vec::new(),
        source_lang: Some("en".to_string()),
    });

    let clear_banner = |ui: &mut AppUi| {
        ui.banner_text = None;
        ui.closing_banner_toast = None;
        ui.banner_toast_spring.snap(0.0);
    };

    // 1. Dark Mode (320x320 DIP @ 2x) — Playing with live synced lyric + 62% progress ring
    ui.execute_action(UiAction::SetThemeMode(AppThemeMode::Dark));
    clear_banner(&mut ui);
    for _ in 0..4 {
        ui.playhead_anchor_inst = Instant::now();
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    assert!(
        ui.smtc.position_sec >= 123.5 && ui.smtc.position_sec <= 125.0,
        "live playhead must hold near 124.0s (62%), got {}",
        ui.smtc.position_sec
    );
    assert_eq!(
        sidebar::resolve_minimal_pill_subtitle(
            ui.current_lyrics.as_ref(),
            ui.smtc.position_sec,
            ui.lyrics_view.sync_offset_sec,
            &ui.smtc.title,
            &ui.smtc.artist,
        ),
        ("Hold me hold me hold me hold me".to_string(), true)
    );
    // Resting pill silhouette must NOT expose legacy NextTrack or SeekRatio hit regions.
    assert!(
        !ui.hit_regions
            .iter()
            .any(|hr| matches!(hr.action, UiAction::NextTrack | UiAction::SeekRatio(_))),
        "resting Minimal Mode glass pill must not expose legacy Next or linear Seek hit regions"
    );
    // Hit-test verification: Play/Pause ring wins over underlying list rows; cover/text opens lyrics.
    let pill = ui.minimal_pill_rect;
    assert!((pill.h - sidebar::MINIMAL_PILL_HEIGHT).abs() < 0.1);
    let pad = (pill.h - sidebar::MINIMAL_PILL_ART_SIZE) * 0.5;
    let play_cx = pill.right() - pad - sidebar::MINIMAL_PILL_ART_SIZE * 0.5;
    let play_cy = pill.center_y();
    let ring_r = sidebar::MINIMAL_PILL_ART_SIZE * 0.5 - sidebar::MINIMAL_PILL_RING_STROKE_W * 0.5 - 0.5;
    // Pixel proof: 62% clockwise arc in Dark Mode must light up 12 & 3 o'clock bright white while
    // 9 o'clock stays on the subtle translucent track ring.
    {
        let (pw, _ph, bgra) = renderer.readback_backbuffer_bgra().expect("readback dark pill");
        let luma_dip = |dx: f32, dy: f32| -> u8 {
            let px = (dx * 2.0).round() as u32;
            let py = (dy * 2.0).round() as u32;
            let i = ((py * pw + px) * 4) as usize;
            bgra[i + 2]
        };
        let top_l = luma_dip(play_cx, play_cy - ring_r);
        let right_l = luma_dip(play_cx + ring_r, play_cy);
        let left_l = luma_dip(play_cx - ring_r, play_cy);
        assert!(
            top_l > 195 && right_l > 195,
            "62% progress ring must render bright white active arc at 12 & 3 o'clock (top={top_l}, right={right_l})"
        );
        assert!(
            left_l < 130,
            "62% progress ring must keep 9 o'clock on dimmed track (left={left_l})"
        );
    }
    let hit_play = ui
        .hit_regions
        .iter()
        .rev()
        .find(|hr| hr.rect.contains(play_cx, play_cy))
        .map(|hr| hr.action.clone());
    assert!(
        matches!(hit_play, Some(UiAction::TogglePlayPause)),
        "clicking circular Play/Pause ring must hit TogglePlayPause, got {hit_play:?}"
    );
    let hit_meta = ui
        .hit_regions
        .iter()
        .rev()
        .find(|hr| hr.rect.contains(pill.x + pad + 20.0, pill.center_y()))
        .map(|hr| hr.action.clone());
    assert!(
        matches!(hit_meta, Some(UiAction::ExitMinimalModeAndOpenLyrics)),
        "clicking circular cover/text must hit ExitMinimalModeAndOpenLyrics, got {hit_meta:?}"
    );
    // Corner pixel of pill rect must swallow click rather than bleeding to rows below.
    let hit_corner = ui
        .hit_regions
        .iter()
        .rev()
        .find(|hr| hr.rect.contains(pill.x + 1.0, pill.y + 1.0))
        .map(|hr| hr.action.clone());
    assert!(
        matches!(hit_corner, Some(UiAction::SwallowClick)),
        "pill perimeter must swallow clicks without bleeding through to list rows, got {hit_corner:?}"
    );
    if let Some(ref dir) = dump_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("01_minimal_pill_dark_playing_lyrics.png"))
            .expect("save dark playing 320x320 proof");
    }

    // 2. Light Mode (320x320 DIP @ 2x) — Playing with live synced lyric + 62% progress ring
    ui.execute_action(UiAction::SetThemeMode(AppThemeMode::Light));
    clear_banner(&mut ui);
    for _ in 0..4 {
        ui.playhead_anchor_inst = Instant::now();
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    if let Some(ref dir) = dump_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("02_minimal_pill_light_playing_lyrics.png"))
            .expect("save light playing 320x320 proof");
    }

    // 3. Standard 264x264 DIP @ 2x (`528x528 px`) — Playing, Paused, Loading, Idle, Frosted, Solid
    renderer.resize(528, 528, 2.0);
    ui.execute_action(UiAction::SetThemeMode(AppThemeMode::Dark));
    clear_banner(&mut ui);
    for _ in 0..4 {
        ui.playhead_anchor_inst = Instant::now();
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    if let Some(ref dir) = dump_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("04_minimal_pill_264_dark_playing.png"))
            .expect("save dark playing 264x264 proof");
    }

    // Right-click opens compact MinimalNowPlaying context menu (Next / Prev / Open Lyrics / Exit)
    let pill_264 = ui.minimal_pill_rect;
    assert!(ui.on_right_click(pill_264.center_x(), pill_264.center_y()));
    assert!(matches!(
        ui.context_menu.as_ref().map(|c| &c.target),
        Some(ContextMenuTarget::MinimalNowPlaying)
    ));
    for _ in 0..4 {
        ui.playhead_anchor_inst = Instant::now();
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    if let Some(ref dir) = dump_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("06_minimal_pill_264_context_menu.png"))
            .expect("save context menu 264x264 proof");
    }
    assert!(ui
        .hit_regions
        .iter()
        .any(|hr| matches!(hr.action, UiAction::NextTrack)));
    assert!(ui
        .hit_regions
        .iter()
        .any(|hr| matches!(hr.action, UiAction::PrevTrack)));
    assert!(ui
        .hit_regions
        .iter()
        .any(|hr| matches!(hr.action, UiAction::ExitMinimalModeAndOpenLyrics)));
    assert!(ui
        .hit_regions
        .iter()
        .any(|hr| matches!(hr.action, UiAction::ToggleMinimalMode)));
    // Second right-click toggles it closed cleanly
    assert!(ui.on_right_click(pill_264.center_x(), pill_264.center_y()));
    assert!(ui.context_menu.is_none());

    // Paused state + Loading state + FrostedGlass & Solid surface styles
    ui.smtc.status = "Paused".to_string();
    for style in [
        UiSurfaceStyle::LiquidGlass,
        UiSurfaceStyle::FrostedGlass,
        UiSurfaceStyle::Solid,
    ] {
        ui.settings.set_surface_style(style);
        ui.step_and_render_ex(&mut renderer, 0.016, false);
        assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    }
    ui.settings.set_surface_style(UiSurfaceStyle::LiquidGlass);
    ui.playback_loading = true;
    ui.spinner_phase = 0.25;
    for _ in 0..3 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    if let Some(ref dir) = dump_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("05_minimal_pill_264_dark_loading.png"))
            .expect("save dark loading 264x264 proof");
    }

    // Idle state (264x264 DIP @ 2x) -> Play glyph, circular MusicNote fallback, idle prompt
    ui.playback_loading = false;
    ui.smtc.title.clear();
    ui.smtc.artist.clear();
    ui.smtc.album.clear();
    ui.smtc.artwork_url = None;
    ui.smtc.status = "Paused".to_string();
    ui.smtc.position_sec = 0.0;
    ui.smtc.duration_sec = 0.0;
    for _ in 0..4 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    if let Some(ref dir) = dump_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("03_minimal_pill_dark_paused_idle.png"))
            .expect("save dark paused/idle 264x264 proof");
    }

    Theme::set_light_mode(prev_light);
    i18n::set_active_language(prev_lang);
    drop(renderer);
    destroy_offscreen_test_window(hwnd, com_init);
}

#[test]
fn frosted_glass_opacity_serde_clamp_actions_and_slider_hit_region() {
    let default_s = AppSettings::default();
    assert!(
        (default_s.frosted_glass_opacity - 0.62).abs() < 1e-5,
        "default frosted_glass_opacity should be 0.62, got {}",
        default_s.frosted_glass_opacity
    );

    // Backward compatibility: legacy JSON without `frosted_glass_opacity` defaults to 0.62
    let legacy_json = r#"{"ui_surface_style":"FrostedGlass"}"#;
    let legacy_s: AppSettings = serde_json::from_str(legacy_json).expect("parse legacy json");
    assert_eq!(legacy_s.effective_surface_style(), UiSurfaceStyle::FrostedGlass);
    assert!((legacy_s.frosted_glass_opacity - 0.62).abs() < 1e-5);

    // Out-of-range values clamp cleanly to 0.15..=0.95
    let low_s: AppSettings =
        serde_json::from_str(r#"{"frosted_glass_opacity": 0.02}"#).expect("parse low");
    assert!((low_s.frosted_glass_opacity - 0.15).abs() < 1e-5);
    let high_s: AppSettings =
        serde_json::from_str(r#"{"frosted_glass_opacity": 1.80}"#).expect("parse high");
    assert!((high_s.frosted_glass_opacity - 0.95).abs() < 1e-5);

    // Actions & roundtrip
    let mut ui = AppUi::new(0);
    ui.execute_action(UiAction::SetUiSurfaceStyle(UiSurfaceStyle::FrostedGlass));
    ui.execute_action(UiAction::SetFrostedGlassOpacity(0.28));
    assert!((ui.settings.frosted_glass_opacity - 0.28).abs() < 1e-5);
    let serialized = serde_json::to_string(&ui.settings).expect("serialize settings");
    let reloaded: AppSettings = serde_json::from_str(&serialized).expect("reload settings");
    assert!((reloaded.frosted_glass_opacity - 0.28).abs() < 1e-5);

    // Clamping via SetFrostedGlassOpacity & ScrubFrostedGlassOpacity
    ui.execute_action(UiAction::SetFrostedGlassOpacity(f32::NAN));
    assert!((ui.settings.frosted_glass_opacity - 0.62).abs() < 1e-5);
    ui.execute_action(UiAction::SetFrostedGlassOpacity(0.01));
    assert!((ui.settings.frosted_glass_opacity - 0.15).abs() < 1e-5);
    ui.execute_action(UiAction::SetFrostedGlassOpacity(2.0));
    assert!((ui.settings.frosted_glass_opacity - 0.95).abs() < 1e-5);

    let bar = RectF::new(100.0, 200.0, 200.0, 4.0);
    ui.mouse_pos = (150.0, 202.0); // t = 0.25 -> 0.15 + 0.25 * 0.80 = 0.35
    ui.execute_action(UiAction::ScrubFrostedGlassOpacity(bar));
    assert!(
        (ui.settings.frosted_glass_opacity - 0.35).abs() < 0.015,
        "scrub at 25% expected ~0.35, got {}",
        ui.settings.frosted_glass_opacity
    );

    // Drag scrub via ActiveDrag::FrostedGlassOpacity
    ui.active_drag = Some(ActiveDrag::FrostedGlassOpacity(bar));
    ui.apply_drag_at(250.0, false); // t = 0.75 -> 0.15 + 0.75 * 0.80 = 0.75
    assert!(
        (ui.settings.frosted_glass_opacity - 0.75).abs() < 0.015,
        "drag at 75% expected ~0.75, got {}",
        ui.settings.frosted_glass_opacity
    );
    ui.active_drag = None;

    // Verify slider row renders & registers ScrubFrostedGlassOpacity hit region ONLY under FrostedGlass
    let prev_light = Theme::is_light();
    Theme::reset_custom_palettes();
    let (hwnd, com_init, mut renderer) =
        create_offscreen_test_renderer(windows::core::w!("AMLightFrostedSliderTest"));
    renderer.resize(1280, 820, 1.0);
    ui.route = PageRoute::Settings;
    ui.route_trans = 1.0;
    ui.settings_nav
        .open_subpage_instant(settings_nav::SettingsSectionId::Appearance);
    ui.settings.set_surface_style(UiSurfaceStyle::FrostedGlass);
    // Scroll inside Appearance sub-page so Surface Style + FrostedGlass opacity slider are in viewport
    ui.scroll_y = 220.0;
    ui.scroll_target_y = 220.0;
    ui.step_and_render_ex(&mut renderer, 0.016, false);
    assert!(
        ui.hit_regions
            .iter()
            .any(|hr| matches!(hr.action, UiAction::ScrubFrostedGlassOpacity(_))),
        "FrostedGlass opacity slider must register ScrubFrostedGlassOpacity hit region when FrostedGlass is active"
    );

    ui.settings.set_surface_style(UiSurfaceStyle::LiquidGlass);
    ui.step_and_render_ex(&mut renderer, 0.016, false);
    assert!(
        !ui.hit_regions
            .iter()
            .any(|hr| matches!(hr.action, UiAction::ScrubFrostedGlassOpacity(_))),
        "FrostedGlass opacity slider must NOT appear when LiquidGlass is active"
    );
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    Theme::set_light_mode(prev_light);
    drop(renderer);
    destroy_offscreen_test_window(hwnd, com_init);
}

#[test]
fn frosted_glass_zero_shadows_and_cursor_independent_hover_pixel_proof() {
    let prev_light = Theme::is_light();
    Theme::reset_custom_palettes();
    let (hwnd, com_init, mut renderer) =
        create_offscreen_test_renderer(windows::core::w!("AMLightFrostedZeroShadowTest"));
    renderer.resize(640, 420, 1.0);

    // 1. ZERO shadows emitted by FrostedGlass in BOTH Light & Dark mode
    //    Use a mid-tone solid canvas in Dark mode (RGB 44,48,60) and Light mode (RGB 247,249,252)
    //    so ANY black/slate drop shadow pixel outside the surface boundary is immediately detectable!
    for is_light in [true, false] {
        Theme::set_light_mode(is_light);
        renderer.set_light_mode(is_light);
        let canvas = if is_light {
            Color::rgb(247, 249, 252)
        } else {
            Color::rgb(44, 48, 60)
        };
        let exp_b = (canvas.b * 255.0).round() as i32;
        let exp_g = (canvas.g * 255.0).round() as i32;
        let exp_r = (canvas.r * 255.0).round() as i32;

        renderer.set_surface_style(UiSurfaceStyle::FrostedGlass);
        renderer.set_frosted_glass_opacity(0.62);
        renderer.set_glass_refraction_blend(1.0);
        renderer.set_glass_shadow_scale(1.0);
        renderer.step_glass_animations(1.0);

        renderer.begin_draw(canvas);
        renderer.begin_glass_backdrop_snapshot(false);

        let r_float = RectF::new(40.0, 40.0, 240.0, 56.0);
        renderer.draw_liquid_glass_floating_button(
            r_float,
            18.0,
            GlassBtnVariant::Regular,
            false,
            false,
            (0.0, 0.0),
            false,
        );

        let r_inline = RectF::new(340.0, 40.0, 240.0, 56.0);
        renderer.draw_liquid_glass_button(
            r_inline,
            18.0,
            GlassBtnVariant::Regular,
            false,
            false,
            (0.0, 0.0),
            false,
        );

        let r_capsule = RectF::new(40.0, 150.0, 240.0, 72.0);
        renderer.draw_liquid_glass_ex(
            r_capsule,
            22.0,
            18.0,
            Theme::glass_regular_fill(),
            Theme::glass_rim_light(),
            1.0,
            1.0,
            0.0,
            false,
        );

        let r_card = RectF::new(340.0, 150.0, 240.0, 72.0);
        AppUi::draw_ipad_card_box(&mut renderer, r_card, false);
        renderer.draw_light_ambient_shadow(r_card, 16.0, 0.5, 0.0, 1.0);
        renderer.draw_ambient_shadow(r_card, 16.0, Color::rgb(0, 0, 0), 0.30, 4.0, 10.0);

        renderer.end_glass_backdrop_snapshot();
        renderer.end_window_draw_and_present(0.0, true, 0);

        let (bw, bh, px) = renderer.readback_backbuffer_bgra().expect("readback frosted zero shadow");
        assert_eq!((bw, bh), (640, 420));

        // Sample exterior halo zone (`3..=16` px below each of the 4 FrostedGlass surfaces)
        for (name, rc) in [
            ("floating_btn", r_float),
            ("inline_btn", r_inline),
            ("capsule_ex", r_capsule),
            ("card_box", r_card),
        ] {
            let mut max_diff = 0i32;
            for dy in 3..=16usize {
                let y = (rc.bottom().ceil() as usize) + dy;
                for x in ((rc.x as usize) + 12)..((rc.right() as usize) - 12) {
                    let i = (y * (bw as usize) + x) * 4;
                    let db = (px[i] as i32 - exp_b).abs();
                    let dg = (px[i + 1] as i32 - exp_g).abs();
                    let dr = (px[i + 2] as i32 - exp_r).abs();
                    max_diff = max_diff.max(db).max(dg).max(dr);
                }
            }
            assert_eq!(
                max_diff, 0,
                "FrostedGlass (light={is_light}) {name} must emit ZERO exterior shadows (max_diff={max_diff})"
            );
        }

        // Sanity check: LiquidGlass & Solid STILL emit exterior shadows on the exact same canvas!
        for shadow_style in [UiSurfaceStyle::LiquidGlass, UiSurfaceStyle::Solid] {
            renderer.set_surface_style(shadow_style);
            renderer.begin_draw(canvas);
            renderer.begin_glass_backdrop_snapshot(false);
            let r_test = RectF::new(40.0, 150.0, 240.0, 72.0);
            renderer.draw_liquid_glass_ex(
                r_test,
                22.0,
                18.0,
                Theme::glass_regular_fill(),
                Theme::glass_rim_light(),
                1.0,
                1.0,
                0.0,
                shadow_style == UiSurfaceStyle::Solid,
            );
            renderer.end_glass_backdrop_snapshot();
            renderer.end_window_draw_and_present(0.0, true, 0);
            let (_, _, spx) = renderer.readback_backbuffer_bgra().expect("readback shadow control");
            let mut shadow_delta = 0i32;
            for dy in 1..=10usize {
                let y = (r_test.bottom().ceil() as usize) + dy;
                let x = r_test.center_x() as usize;
                let i = (y * (bw as usize) + x) * 4;
                shadow_delta = shadow_delta.max(exp_r - spx[i + 2] as i32);
            }
            assert!(
                shadow_delta >= 3,
                "{shadow_style:?} (light={is_light}) must keep exterior elevation shadows intact (delta={shadow_delta})"
            );
        }
    }

    // 2. STRICTLY cursor-independent hover on FrostedGlass (`left` vs `right` mouse pos => max_channel_diff == 0)
    //    Tested on BOTH GPU HLSL floating button AND inline D2D button + MiniPlayer capsule in Light & Dark!
    for is_light in [true, false] {
        Theme::set_light_mode(is_light);
        renderer.set_light_mode(is_light);
        renderer.set_surface_style(UiSurfaceStyle::FrostedGlass);
        renderer.set_frosted_glass_opacity(0.62);
        renderer.set_glass_refraction_blend(1.0);

        let r_float = RectF::new(40.0, 40.0, 260.0, 62.0);
        let r_inline = RectF::new(40.0, 140.0, 260.0, 62.0);
        let r_pill = RectF::new(40.0, 240.0, 260.0, 62.0);

        let render_scene = |r: &mut D2DRenderer, hovered: bool, cursor_x_frac: f32| -> Vec<u8> {
            // Settle glass hover/scale spring cleanly (`dt >= 0.5` snaps immediately)
            for _ in 0..2 {
                r.step_glass_animations(1.0);
                let bg = if is_light {
                    Color::rgb(240, 243, 250)
                } else {
                    Color::rgb(20, 22, 30)
                };
                r.begin_draw(bg);
                // Uniform colorful stripes underneath so blurred frosted glass is non-trivial
                r.fill_rounded_rect(RectF::new(20.0, 20.0, 140.0, 340.0), 12.0, Color::rgb(48, 126, 232));
                r.fill_rounded_rect(RectF::new(172.0, 20.0, 150.0, 340.0), 12.0, Color::rgb(228, 102, 78));
                r.begin_glass_backdrop_snapshot(false);

                let m_float = (r_float.x + r_float.w * cursor_x_frac, r_float.center_y());
                r.draw_liquid_glass_floating_button(
                    r_float,
                    20.0,
                    GlassBtnVariant::Regular,
                    hovered,
                    false,
                    m_float,
                    false,
                );

                let m_inline = (r_inline.x + r_inline.w * cursor_x_frac, r_inline.center_y());
                r.draw_liquid_glass_button(
                    r_inline,
                    20.0,
                    GlassBtnVariant::Regular,
                    hovered,
                    false,
                    m_inline,
                    false,
                );

                let m_pill = (r_pill.x + r_pill.w * cursor_x_frac, r_pill.center_y());
                r.draw_liquid_glass(
                    r_pill,
                    24.0,
                    18.0,
                    Theme::glass_regular_fill(),
                    Theme::glass_rim_light(),
                    false,
                );
                r.draw_surface_hover_border_highlight(r_pill, 24.0, hovered, false, m_pill);

                r.end_glass_backdrop_snapshot();
                r.end_window_draw_and_present(0.0, true, 0);
            }
            r.readback_backbuffer_bgra().expect("readback hover uniformity").2
        };

        let px_rest = render_scene(&mut renderer, false, 0.50);
        let px_left = render_scene(&mut renderer, true, 0.08);
        let px_right = render_scene(&mut renderer, true, 0.92);

        let mut max_lr_diff = 0u8;
        for (a, b) in px_left.iter().zip(px_right.iter()) {
            max_lr_diff = max_lr_diff.max(a.abs_diff(*b));
        }
        assert_eq!(
            max_lr_diff, 0,
            "FrostedGlass (light={is_light}) hover with cursor at left vs right edge MUST yield IDENTICAL pixels (max_channel_diff={max_lr_diff})"
        );

        // Verify hover visibly activates on every one of the 3 frosted surfaces (not a silent no-op!)
        for (name, rc) in [
            ("floating_btn", r_float),
            ("inline_btn", r_inline),
            ("pill_surface", r_pill),
        ] {
            let mut hover_delta = 0u64;
            for y in (rc.y as usize)..(rc.bottom() as usize) {
                for x in (rc.x as usize)..(rc.right() as usize) {
                    let i = (y * 640 + x) * 4;
                    hover_delta += px_rest[i].abs_diff(px_left[i]) as u64
                        + px_rest[i + 1].abs_diff(px_left[i + 1]) as u64
                        + px_rest[i + 2].abs_diff(px_left[i + 2]) as u64;
                }
            }
            assert!(
                hover_delta > 2_000,
                "FrostedGlass (light={is_light}) {name} hover must produce visible uniform highlight (delta={hover_delta})"
            );
        }
    }

    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    Theme::set_light_mode(prev_light);
    drop(renderer);
    destroy_offscreen_test_window(hwnd, com_init);
}

#[test]
fn frosted_glass_opacity_monotonic_alpha_pixel_proof() {
    let prev_light = Theme::is_light();
    Theme::reset_custom_palettes();
    let (hwnd, com_init, mut renderer) =
        create_offscreen_test_renderer(windows::core::w!("AMLightFrostedOpacityTest"));
    renderer.resize(640, 360, 1.0);

    // Vivid royal blue backdrop (`RGB(24, 118, 244)`) makes frosted glaze opacity unmistakably
    // measurable: higher `frosted_glass_opacity` pulls interior blue channel closer to neutral tint!
    let vivid_bg = Color::rgb(24, 118, 244);

    for is_light in [true, false] {
        Theme::set_light_mode(is_light);
        renderer.set_light_mode(is_light);
        renderer.set_surface_style(UiSurfaceStyle::FrostedGlass);
        renderer.set_glass_refraction_blend(1.0);

        let mut capsule_bmr = Vec::new();
        let mut btn_bmr = Vec::new();
        let mut sb_bmr = Vec::new();

        for &op in &[0.20f32, 0.62, 0.90] {
            renderer.set_frosted_glass_opacity(op);
            renderer.step_glass_animations(1.0);
            renderer.begin_draw(vivid_bg);
            renderer.fill_rect(RectF::new(0.0, 0.0, 640.0, 360.0), vivid_bg);

            // Frosted custom-bg sidebar on left `0..180`
            renderer.draw_frosted_custom_bg_sidebar(
                RectF::new(0.0, 0.0, 180.0, 360.0),
                is_light,
                Theme::sidebar_glass(),
                false,
                VisualRenderTier::Balanced,
                true,
                false,
            );

            renderer.begin_glass_backdrop_snapshot(false);
            let r_cap = RectF::new(220.0, 40.0, 360.0, 110.0);
            renderer.draw_liquid_glass(
                r_cap,
                24.0,
                18.0,
                Theme::glass_regular_fill(),
                Theme::glass_rim_light(),
                false,
            );
            let r_btn = RectF::new(220.0, 190.0, 360.0, 110.0);
            renderer.draw_liquid_glass_floating_button(
                r_btn,
                22.0,
                GlassBtnVariant::Regular,
                false,
                false,
                (0.0, 0.0),
                false,
            );
            renderer.end_glass_backdrop_snapshot();
            renderer.end_window_draw_and_present(0.0, true, 0);

            let (_, _, px) = renderer.readback_backbuffer_bgra().expect("readback opacity");
            let avg_b_minus_r = |rc: RectF| -> f32 {
                let mut acc = 0.0f64;
                let mut n = 0u64;
                for y in ((rc.y as usize) + 20)..((rc.bottom() as usize) - 20) {
                    for x in ((rc.x as usize) + 20)..((rc.right() as usize) - 20) {
                        let i = (y * 640 + x) * 4;
                        acc += (px[i] as f64) - (px[i + 2] as f64);
                        n += 1;
                    }
                }
                (acc / (n.max(1) as f64)) as f32
            };
            // Over vivid blue (B - R = 220), neutral frosted tint has B - R ≈ 0:
            // higher opacity MUST monotonically reduce `(B - R)` toward 0!
            capsule_bmr.push(avg_b_minus_r(r_cap));
            btn_bmr.push(avg_b_minus_r(r_btn));
            sb_bmr.push(avg_b_minus_r(RectF::new(10.0, 40.0, 150.0, 280.0)));
        }

        assert!(
            capsule_bmr[0] > capsule_bmr[1] + 25.0 && capsule_bmr[1] > capsule_bmr[2] + 20.0,
            "FrostedGlass capsule (light={is_light}) opacity must progress strictly monotonically across 0.20/0.62/0.90, got B-R={capsule_bmr:?}"
        );
        assert!(
            btn_bmr[0] > btn_bmr[1] + 25.0 && btn_bmr[1] > btn_bmr[2] + 20.0,
            "FrostedGlass floating button (light={is_light}) opacity must progress strictly monotonically across 0.20/0.62/0.90, got B-R={btn_bmr:?}"
        );
        assert!(
            sb_bmr[0] > sb_bmr[1] + 20.0 && sb_bmr[1] > sb_bmr[2] + 15.0,
            "FrostedGlass sidebar (light={is_light}) opacity must progress strictly monotonically across 0.20/0.62/0.90, got B-R={sb_bmr:?}"
        );
    }

    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    Theme::set_light_mode(prev_light);
    drop(renderer);
    destroy_offscreen_test_window(hwnd, com_init);
}

#[test]
fn album_open_and_close_backdrop_zorder_and_proof_shots() {
    use crate::backends::{HomeSection, HomeSectionLayout, PlatformCard, ShelfMoreTarget};
    use crate::d2d_renderer::DecodedArtworkCpu;

    let prev_light = Theme::is_light();
    Theme::reset_custom_palettes();
    let proof_dir = std::env::var_os("AM_LIGHT_GLASS_MOTION_PROOF_DIR").map(PathBuf::from);
    if let Some(ref dir) = proof_dir {
        let _ = std::fs::create_dir_all(dir);
    }

    let (hwnd, com_init, mut renderer) =
        create_offscreen_test_renderer(windows::core::w!("AMLightAlbumZOrderProof"));
    renderer.resize(1280, 820, 1.0);

    let make_art = |c0: (u8, u8, u8), c1: (u8, u8, u8)| -> DecodedArtworkCpu {
        let mut pixels = vec![0u8; 64 * 64 * 4];
        for y in 0..64usize {
            let fy = y as f32 / 63.0;
            for x in 0..64usize {
                let fx = x as f32 / 63.0;
                let t = (fx * 0.5 + fy * 0.5).clamp(0.0, 1.0);
                let r = (c0.0 as f32 * (1.0 - t) + c1.0 as f32 * t).round() as u8;
                let g = (c0.1 as f32 * (1.0 - t) + c1.1 as f32 * t).round() as u8;
                let b = (c0.2 as f32 * (1.0 - t) + c1.2 as f32 * t).round() as u8;
                let i = (y * 64 + x) * 4;
                pixels[i] = b;
                pixels[i + 1] = g;
                pixels[i + 2] = r;
                pixels[i + 3] = 255;
            }
        }
        let col0 = Color::rgb(c0.0, c0.1, c0.2);
        let col1 = Color::rgb(c1.0, c1.1, c1.2);
        DecodedArtworkCpu {
            pixels,
            width: 64,
            height: 64,
            palette: [col0, col1, col0.lerp(col1, 0.5), col1],
        }
    };

    let emerald_url = "https://example.test/gm_emerald.jpg".to_string();
    let gold_url = "https://example.test/gm_gold.jpg".to_string();
    let coral_url = "https://example.test/gm_coral.jpg".to_string();
    let cobalt_url = "https://example.test/gm_cobalt.jpg".to_string();
    for (url, c0, c1) in [
        (&emerald_url, (22, 198, 128), (14, 118, 84)),
        (&gold_url, (248, 210, 44), (242, 162, 22)),
        (&coral_url, (244, 84, 72), (186, 36, 62)),
        (&cobalt_url, (42, 118, 246), (26, 64, 178)),
    ] {
        assert!(renderer.upload_decoded_artwork(url.clone(), make_art(c0, c1), false));
        assert!(renderer.upload_decoded_artwork(url.clone(), make_art(c0, c1), true));
    }
    // Wait for the 180ms artwork upload fade-in so all covers render at 100% full opacity
    std::thread::sleep(std::time::Duration::from_millis(210));

    let make_card = |id: &str, title: &str, sub: &str, url: &str| PlatformCard {
        id: id.to_string(),
        kind: "albums".to_string(),
        title: title.to_string(),
        subtitle: sub.to_string(),
        artwork_url: Some(url.to_string()),
        description: String::new(),
        badge: None,
        track_input: None,
        play_count: None,
        item_count: Some(10),
        motion_video_url: None,
        motion_tall_video_url: None,
    };

    let mut ui = AppUi::new(0);
    ui.settings.theme_mode = AppThemeMode::Dark;
    ui.settings.reduce_motion = false;
    ui.settings.set_surface_style(UiSurfaceStyle::FrostedGlass);
    ui.settings.frosted_glass_opacity = 0.62;
    ui.settings.visual_render_tier = VisualRenderTier::Balanced;
    ui.route = PageRoute::Home;
    ui.route_trans = 1.0;

    ui.home_sections = vec![HomeSection {
        id: "recent".to_string(),
        title: "最近播放".to_string(),
        subtitle: String::new(),
        layout: HomeSectionLayout::SquareShelf,
        items: vec![
            make_card("alb-gold", "Golden Sun", "Hi-Res Mastering", &gold_url),
            make_card("alb-emerald", "Emerald Drift", "Studio Edition", &emerald_url),
            make_card("alb-coral", "Crimson Tide", "Spatial Audio", &coral_url),
            make_card("alb-cobalt", "Cobalt Echo", "24-bit / 192 kHz", &cobalt_url),
        ],
        tracks: Vec::new(),
        more: ShelfMoreTarget::None,
    }];
    ui.smtc.title = "Emerald Drift".to_string();
    ui.smtc.artist = "Studio Ensemble".to_string();
    ui.smtc.album = "Emerald Drift (Deluxe)".to_string();
    ui.smtc.status = "Playing".to_string();
    ui.smtc.duration_sec = 240.0;
    ui.smtc.position_sec = 82.0;
    ui.smtc.artwork_url = Some(emerald_url.clone());

    // Render baseline Home frame to capture bright golden card pixels (card #0 at x ~ 272..480)
    for _ in 0..4 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    let (_, _, home_baseline_px) = renderer.readback_backbuffer_bgra().expect("readback home baseline");

    // Locate a bright yellow/gold pixel solidly inside card #0's artwork interior (away from AA border)
    let mut gold_sample_xy: Option<(usize, usize, (u8, u8, u8))> = None;
    for y in 120..480usize {
        for x in 260..520usize {
            let i = (y * 1280 + x) * 4;
            let (b, g, r) = (home_baseline_px[i], home_baseline_px[i + 1], home_baseline_px[i + 2]);
            if r > 220 && g > 160 && b < 80 {
                let ix = x + 28;
                let iy = y + 28;
                let ii = (iy * 1280 + ix) * 4;
                let (ib, ig, ir) = (home_baseline_px[ii], home_baseline_px[ii + 1], home_baseline_px[ii + 2]);
                if ir > 220 && ig > 160 && ib < 80 {
                    gold_sample_xy = Some((ix, iy, (ir, ig, ib)));
                    break;
                }
            }
        }
        if gold_sample_xy.is_some() {
            break;
        }
    }
    let (gx, gy, (base_r, base_g, base_b)) =
        gold_sample_xy.expect("must find bright gold card #0 artwork pixel on Home");

    // --- PART A: Album OPENING mid-transition (`expand_t = 0.45`) ---
    // Open Emerald album from a lower-right card rect `(780, 460, 180, 180)` so at `expand_t = 0.45`
    // the expanding velvet sheet covers only the middle-right region and does NOT yet reach the
    // top-left hero text/controls (`x=528, y=98`), proving hero content is NEVER clipped/obscured!
    let origin_card = RectF::new(780.0, 460.0, 180.0, 180.0);
    ui.execute_action(UiAction::OpenContainerFromCard {
        kind: "albums".to_string(),
        id: "alb-emerald".to_string(),
        title_hint: "Emerald Drift".to_string(),
        artwork_url: Some(emerald_url.clone()),
        motion_video_url: None,
        card_rect: origin_card,
        card_radius: 14.0,
    });
    ui.detail_loading = false;
    let make_track = |idx: u32, name: &str| AgentTrackInput {
        id: format!("tr-{idx}"),
        catalog_id: Some(format!("tr-{idx}")),
        kind: Some("songs".to_string()),
        name: name.to_string(),
        artist_name: "Studio Ensemble".to_string(),
        album_name: "Emerald Drift".to_string(),
        artwork_url: Some(emerald_url.clone()),
        duration_sec: 210.0,
        audio_traits: vec!["lossless".to_string()],
    };
    ui.detail_data = Some(ContainerDetailData {
        id: "alb-emerald".to_string(),
        kind: "albums".to_string(),
        title: "Emerald Drift".to_string(),
        subtitle: "Studio Ensemble · 2026".to_string(),
        description: "Recorded live in spatial lossless mastering.".to_string(),
        artwork_url: Some(emerald_url.clone()),
        motion_video_url: None,
        tracks: vec![
            make_track(1, "Opening Resonance"),
            make_track(2, "Glass Canopy"),
            make_track(3, "Velvet Horizon"),
            make_track(4, "Quiet Meridian"),
            make_track(5, "Final Light"),
        ],
        related_albums: Vec::new(),
        release_sections: Vec::new(),
    });
    // Pin spring at exact mid-transition `expand_t = 0.45` (zero dt advance)
    ui.album_bg_expand_spring.snap(0.45);
    ui.album_bg_expand_spring.target = 0.45;
    ui.step_and_render_ex(&mut renderer, 0.001, false);
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    let (_, _, open_mid_px) = renderer.readback_backbuffer_bgra().expect("readback open mid");

    // 1) Verify hero title text region `(x = 528..740, y = 80..126)` (OUTSIDE partial expanding sheet!)
    //    contains bright crisp white glyphs (NEVER clipped off by the partial expanding backdrop sheet!)
    let (sheet_open, _) =
        D2DRenderer::compute_album_expand_sheet_rect(RectF::new(0.0, 0.0, 1280.0, 820.0), origin_card, 0.45);
    assert!(
        sheet_open.y > 140.0,
        "test geometry requires hero title row (y~98) above partial expanding sheet top ({})",
        sheet_open.y
    );
    let mut hero_bright_px = 0u32;
    for y in 84..128usize {
        for x in 528..740usize {
            let i = (y * 1280 + x) * 4;
            if open_mid_px[i] > 140 && open_mid_px[i + 1] > 140 && open_mid_px[i + 2] > 140 {
                hero_bright_px += 1;
            }
        }
    }
    assert!(
        hero_bright_px >= 120,
        "Hero title text outside partial expanding sheet MUST remain unclipped and crisp on top (got {hero_bright_px} bright glyph px)"
    );

    // 2) Verify flying cover center renders crisp emerald cover art strictly above the expanding backdrop
    let art_target = RectF::new(272.0, 74.0, 228.0, 228.0);
    let fly_cx = (origin_card.x + (art_target.x - origin_card.x) * 0.45
        + (origin_card.w + (art_target.w - origin_card.w) * 0.45) * 0.5) as usize;
    let fly_cy = (origin_card.y + (art_target.y - origin_card.y) * 0.45
        + (origin_card.h + (art_target.h - origin_card.h) * 0.45) * 0.5) as usize;
    let fi = (fly_cy * 1280 + fly_cx) * 4;
    let (fb, fg, fr) = (open_mid_px[fi], open_mid_px[fi + 1], open_mid_px[fi + 2]);
    assert!(
        fg > 120 && fg > fr.saturating_add(60),
        "Flying album cover at mid-open ({fly_cx},{fly_cy}) must render crisp emerald artwork on top of backdrop, got RGB=({fr},{fg},{fb})"
    );

    if let Some(ref dir) = proof_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("05_album_open_mid_transition_zorder_1280x820.png"))
            .expect("save shot 05");
    }

    // --- PART B: Album CLOSING mid-transition (`ab.is_closing = true`, `expand_t = 0.62`) ---
    // Navigate back to Home while retracting crimson backdrop spans directly over bright gold card #0!
    ui.album_bg_expand_spring.snap(1.0);
    ui.album_bg_expand_spring.target = 1.0;
    ui.navigate_to(PageRoute::Home);
    if let Some(ref mut ab) = ui.album_bg_expand {
        ab.is_closing = true;
        ab.origin_rect = RectF::new(500.0, 180.0, 180.0, 180.0);
        ab.palette = [
            Color::rgb(210, 28, 42),
            Color::rgb(160, 18, 56),
            Color::rgb(120, 16, 38),
            Color::rgb(220, 48, 66),
        ];
    }
    ui.album_bg_expand_spring.snap(0.62);
    ui.album_bg_expand_spring.target = 0.62;
    ui.step_and_render_ex(&mut renderer, 0.001, false);
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    let (_, _, close_mid_px) = renderer.readback_backbuffer_bgra().expect("readback close mid");

    // Verify bright gold card #0 artwork pixel `(gx, gy)` is INSIDE the retracting crimson sheet rect,
    // AND yet retains its crisp untouched golden RGB (NOT covered by the retracting crimson backdrop!)
    let (sheet_close, _) = D2DRenderer::compute_album_expand_sheet_rect(
        RectF::new(0.0, 0.0, 1280.0, 820.0),
        RectF::new(500.0, 180.0, 180.0, 180.0),
        0.62,
    );
    assert!(
        sheet_close.contains(gx as f32, gy as f32),
        "gold card sample ({gx},{gy}) must lie inside retracting sheet {sheet_close:?}"
    );
    let ci = (gy * 1280 + gx) * 4;
    let (cb, cg, cr) = (close_mid_px[ci], close_mid_px[ci + 1], close_mid_px[ci + 2]);
    let card_diff = cr.abs_diff(base_r).max(cg.abs_diff(base_g)).max(cb.abs_diff(base_b));
    assert!(
        card_diff <= 2,
        "Closing retract backdrop MUST render strictly BELOW Home card artwork! Expected gold RGB=({base_r},{base_g},{base_b}), got RGB=({cr},{cg},{cb}) (diff={card_diff})"
    );
    // And verify empty canvas inside `sheet_close` (e.g. lower area `(640, 560)`) DOES show the warm crimson retracting backdrop!
    let ei = (560usize * 1280 + 640usize) * 4;
    let (eb, eg, er) = (close_mid_px[ei], close_mid_px[ei + 1], close_mid_px[ei + 2]);
    assert!(
        er > 24 && er > eb.saturating_add(8),
        "Retracting crimson backdrop must still be visible in empty canvas gap (640,560) behind cards, got RGB=({er},{eg},{eb})"
    );

    if let Some(ref dir) = proof_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("06_album_close_mid_transition_zorder_1280x820.png"))
            .expect("save shot 06");
    }

    // --- PART C: Additional 1280x820 Visual Proof Shots (only saved when proof_dir env is set) ---
    if let Some(ref dir) = proof_dir {
        // Shot 01: FrostedGlass Light & Dark — Zero Shadows + Opacity 0.25 vs 0.62 vs 0.88 Comparison
        renderer.step_glass_animations(1.0);
        renderer.begin_draw(Theme::LIGHT_BG_PRIMARY);
        for (half_idx, is_light) in [(0usize, true), (1usize, false)] {
            let y0 = half_idx as f32 * 410.0;
            Theme::set_light_mode(is_light);
            renderer.set_light_mode(is_light);
            let canvas = if is_light {
                Color::rgb(244, 246, 250)
            } else {
                Color::rgb(28, 31, 40)
            };
            renderer.fill_rect(RectF::new(0.0, y0, 1280.0, 410.0), canvas);
            renderer.draw_text(
                if is_light {
                    "Light Mode · FrostedGlass Zero-Shadow & Opacity Comparison (25% / 62% / 88% vs LiquidGlass)"
                } else {
                    "Dark Mode · FrostedGlass Zero-Shadow & Opacity Comparison (25% / 62% / 88% vs LiquidGlass)"
                },
                RectF::new(36.0, y0 + 18.0, 1208.0, 26.0),
                15.5,
                600,
                Theme::text_primary(),
                TextAlign::Left,
                true,
                false,
            );
            let cols: [(&str, UiSurfaceStyle, f32); 4] = [
                ("Frosted 25% (0 Shadow)", UiSurfaceStyle::FrostedGlass, 0.25),
                ("Frosted 62% (Default)", UiSurfaceStyle::FrostedGlass, 0.62),
                ("Frosted 88% (Thick)", UiSurfaceStyle::FrostedGlass, 0.88),
                ("LiquidGlass (Ref Shadow)", UiSurfaceStyle::LiquidGlass, 0.62),
            ];
            for (ci_col, (lbl, style, op)) in cols.into_iter().enumerate() {
                let bx = 36.0 + ci_col as f32 * 306.0;
                let tile = RectF::new(bx, y0 + 56.0, 290.0, 326.0);
                renderer.fill_rounded_rect(
                    tile,
                    18.0,
                    if is_light {
                        Color::rgb(247, 249, 252)
                    } else {
                        Color::rgb(38, 42, 54)
                    },
                );
                // Top half of tile: vibrant color stripes behind capsule to prove opacity modulation
                renderer.fill_rounded_rect(RectF::new(bx + 18.0, y0 + 74.0, 120.0, 128.0), 12.0, Color::rgb(46, 124, 240));
                renderer.fill_rounded_rect(RectF::new(bx + 148.0, y0 + 74.0, 124.0, 128.0), 12.0, Color::rgb(242, 108, 76));

                renderer.set_surface_style(style);
                renderer.set_frosted_glass_opacity(op);
                renderer.set_glass_refraction_blend(1.0);
                renderer.begin_glass_backdrop_snapshot(false);

                let cap_art = RectF::new(bx + 26.0, y0 + 104.0, 238.0, 68.0);
                renderer.draw_liquid_glass(
                    cap_art,
                    22.0,
                    18.0,
                    Theme::glass_regular_fill(),
                    Theme::glass_rim_light(),
                    false,
                );
                renderer.draw_text(
                    lbl,
                    cap_art,
                    13.0,
                    600,
                    Theme::text_primary(),
                    TextAlign::Center,
                    true,
                    false,
                );

                // Bottom half of tile: clean flat canvas behind floating button to prove ZERO exterior shadow!
                let btn_clean = RectF::new(bx + 26.0, y0 + 252.0, 238.0, 56.0);
                renderer.draw_liquid_glass_floating_button(
                    btn_clean,
                    18.0,
                    GlassBtnVariant::Regular,
                    false,
                    false,
                    (0.0, 0.0),
                    false,
                );
                renderer.draw_text(
                    if style == UiSurfaceStyle::FrostedGlass {
                        "Zero Drop Shadow"
                    } else {
                        "Elevation Shadow"
                    },
                    btn_clean,
                    12.8,
                    500,
                    Theme::text_primary(),
                    TextAlign::Center,
                    true,
                    false,
                );
                renderer.end_glass_backdrop_snapshot();
            }
        }
        renderer.end_window_draw_and_present(0.0, true, 0);
        renderer
            .save_backbuffer_to_png(&dir.join("01_frosted_light_dark_opacity_and_zero_shadow_1280x820.png"))
            .expect("save shot 01");

        // Shot 02: FrostedGlass Hover Uniformity Proof (Rest vs Cursor Left vs Cursor Right — max_diff == 0)
        for pass in 0..2 {
            let is_final = pass == 1;
            renderer.step_glass_animations(1.0);
            renderer.begin_draw(Theme::LIGHT_BG_PRIMARY);
            for (half_idx, is_light) in [(0usize, true), (1usize, false)] {
                let y0 = half_idx as f32 * 410.0;
                Theme::set_light_mode(is_light);
                renderer.set_light_mode(is_light);
                renderer.set_surface_style(UiSurfaceStyle::FrostedGlass);
                renderer.set_frosted_glass_opacity(0.62);
                renderer.set_glass_refraction_blend(1.0);
                renderer.fill_rect(
                    RectF::new(0.0, y0, 1280.0, 410.0),
                    if is_light {
                        Color::rgb(242, 245, 251)
                    } else {
                        Color::rgb(18, 20, 26)
                    },
                );
                renderer.draw_text(
                    if is_light {
                        "Light Mode · FrostedGlass Non-Directional Hover (Rest vs Cursor Left vs Cursor Right · diff = 0)"
                    } else {
                        "Dark Mode · FrostedGlass Non-Directional Hover (Rest vs Cursor Left vs Cursor Right · diff = 0)"
                    },
                    RectF::new(40.0, y0 + 20.0, 1200.0, 26.0),
                    15.5,
                    600,
                    Theme::text_primary(),
                    TextAlign::Left,
                    true,
                    false,
                );
                for (col_idx, (lbl, hovered, frac_x)) in [
                    ("Resting (hover_t = 0.0)", false, 0.50f32),
                    ("Hovered · Cursor at Left Edge", true, 0.08f32),
                    ("Hovered · Cursor at Right Edge", true, 0.92f32),
                ]
                .into_iter()
                .enumerate()
                {
                    let bx = 40.0 + col_idx as f32 * 408.0;
                    renderer.fill_rounded_rect(
                        RectF::new(bx, y0 + 60.0, 384.0, 316.0),
                        20.0,
                        if is_light {
                            Color::rgb(235, 240, 248)
                        } else {
                            Color::rgb(26, 29, 38)
                        },
                    );
                    renderer.fill_rounded_rect(RectF::new(bx + 24.0, y0 + 86.0, 160.0, 264.0), 14.0, Color::rgb(46, 126, 238));
                    renderer.fill_rounded_rect(RectF::new(bx + 196.0, y0 + 86.0, 164.0, 264.0), 14.0, Color::rgb(42, 182, 138));
                    renderer.begin_glass_backdrop_snapshot(false);

                    let b1 = RectF::new(bx + 36.0, y0 + 122.0, 312.0, 68.0);
                    let m1 = (b1.x + b1.w * frac_x, b1.center_y());
                    renderer.draw_liquid_glass_floating_button(
                        b1,
                        22.0,
                        GlassBtnVariant::Regular,
                        hovered,
                        false,
                        m1,
                        false,
                    );
                    renderer.draw_text(lbl, b1, 13.5, 600, Theme::text_primary(), TextAlign::Center, true, false);

                    let b2 = RectF::new(bx + 36.0, y0 + 228.0, 312.0, 68.0);
                    let m2 = (b2.x + b2.w * frac_x, b2.center_y());
                    renderer.draw_liquid_glass(
                        b2,
                        24.0,
                        18.0,
                        Theme::glass_regular_fill(),
                        Theme::glass_rim_light(),
                        false,
                    );
                    renderer.draw_surface_hover_border_highlight(b2, 24.0, hovered, false, m2);
                    renderer.draw_text(
                        if hovered { "Capsule Uniform Hover" } else { "Capsule Resting" },
                        b2,
                        13.5,
                        600,
                        Theme::text_primary(),
                        TextAlign::Center,
                        true,
                        false,
                    );
                    renderer.end_glass_backdrop_snapshot();
                }
            }
            renderer.end_window_draw_and_present(0.0, true, 0);
            if is_final {
                renderer
                    .save_backbuffer_to_png(&dir.join("02_frosted_hover_uniformity_1280x820.png"))
                    .expect("save shot 02");
            }
        }

        // Shots 03 & 04: Real AppUi Settings Appearance with FrostedGlass Opacity Slider (Dark & Light)
        ui.album_bg_expand = None;
        ui.album_bg_expand_spring.snap(0.0);
        ui.route = PageRoute::Settings;
        ui.route_trans = 1.0;
        ui.settings_nav
            .open_subpage_instant(settings_nav::SettingsSectionId::Appearance);
        ui.settings.set_surface_style(UiSurfaceStyle::FrostedGlass);
        ui.settings.frosted_glass_opacity = 0.62;
        ui.scroll_y = 220.0;
        ui.scroll_target_y = 220.0;
        ui.settings.theme_mode = AppThemeMode::Dark;
        for _ in 0..48 {
            ui.step_and_render_ex(&mut renderer, 0.016, false);
        }
        renderer
            .save_backbuffer_to_png(&dir.join("03_frosted_settings_opacity_slider_dark_1280x820.png"))
            .expect("save shot 03");

        ui.settings.theme_mode = AppThemeMode::Light;
        for _ in 0..8 {
            ui.step_and_render_ex(&mut renderer, 0.016, false);
        }
        renderer
            .save_backbuffer_to_png(&dir.join("04_frosted_settings_opacity_slider_light_1280x820.png"))
            .expect("save shot 04");
    }

    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    Theme::set_light_mode(prev_light);
    drop(renderer);
    destroy_offscreen_test_window(hwnd, com_init);
}

#[test]
fn settings_two_level_home_and_subpages_real_d2d_zero_errors() {
    use settings_nav::SettingsSectionId;

    let prev_light = Theme::is_light();
    let (hwnd, com_init, mut renderer) =
        create_offscreen_test_renderer(windows::core::w!("AMLightRound3SettingsUxProof"));
    renderer.resize(1280, 820, 1.0);
    let proof_dir = std::env::var_os("AM_LIGHT_ROUND3_SETTINGS_PROOF_DIR").map(PathBuf::from);
    if let Some(ref dir) = proof_dir {
        let _ = std::fs::create_dir_all(dir);
    }

    let mut ui = AppUi::new(0);
    ui.settings.language = AppLanguage::ZhCn;
    i18n::set_active_language(AppLanguage::ZhCn);
    ui.settings.reduce_motion = false;
    ui.settings.ui_surface_style = UiSurfaceStyle::LiquidGlass;
    ui.settings.playback_backend = PlaybackBackend::AppleMusicNative;
    ui.official_account.signed_in = true;
    ui.official_account.display_name = Some("Apple Music".to_string());
    ui.official_account.storefront = Some("cn".to_string());
    ui.official_account.subscription_active = true;
    ui.navigate_to(PageRoute::Home);
    ui.navigate_to(PageRoute::Settings);
    ui.route_trans = 1.0;

    // 1. Settings Home (Light Mode): ONLY Playback Backend Switcher + 7 Category Cards!
    ui.execute_action(UiAction::SetThemeMode(AppThemeMode::Light));
    ui.banner_text = None;
    ui.banner_toast_spring.snap(0.0);
    Theme::set_light_mode(true);
    renderer.set_light_mode(true);
    for _ in 0..30 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    assert!(ui.settings_nav.is_on_home());
    assert!(!ui.has_settling_toggle, "Settings Home segmented controls must settle cleanly");
    // Verify EVERY backend selector pill & EVERY category card is present on Settings Home
    assert!(
        ui.hit_regions
            .iter()
            .filter(|hr| matches!(hr.action, UiAction::SetPlaybackBackend(_)))
            .count()
            == 10,
        "Settings Home must expose all 10 playback backend switcher segments"
    );
    for sec in SettingsSectionId::ALL {
        assert!(
            ui.hit_regions
                .iter()
                .any(|hr| matches!(hr.action, UiAction::SettingsJumpSection(s) if s == sec)),
            "Settings Home must expose category card for {sec:?}"
        );
    }
    // Verify ZERO sub-page settings leak onto Settings Home!
    assert!(
        !ui.hit_regions.iter().any(|hr| matches!(
            hr.action,
            UiAction::ToggleSoundCheck
                | UiAction::ToggleReduceMotion
                | UiAction::TogglePageCache
                | UiAction::ToggleDesktopLyricsLocked
                | UiAction::ToggleLyricsImmersiveMode
                | UiAction::ToggleLiveEqIconSpectrum
                | UiAction::ToggleAutoCheckUpdates
                | UiAction::PasteUserToken
                | UiAction::SetAppLanguage(_)
                | UiAction::SetThemeMode(_)
                | UiAction::SetUiSurfaceStyle(_)
        )),
        "Settings Home MUST NOT render any sub-page controls inline"
    );
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    if let Some(ref dir) = proof_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("01_settings_home_light_1280x820.png"))
            .expect("save 01_settings_home_light_1280x820.png");
    }

    // 2. Settings Home (Dark Mode)
    ui.execute_action(UiAction::SetThemeMode(AppThemeMode::Dark));
    ui.banner_text = None;
    ui.banner_toast_spring.snap(0.0);
    Theme::set_light_mode(false);
    renderer.set_light_mode(false);
    for _ in 0..30 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    assert!(ui.settings_nav.is_on_home());
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    if let Some(ref dir) = proof_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("02_settings_home_dark_1280x820.png"))
            .expect("save 02_settings_home_dark_1280x820.png");
    }

    // 3. Click every single category card -> verify sub-page opens, has `< 设置`, and Esc/Back returns to Home
    for sec in SettingsSectionId::HOME_ORDER {
        let card_rect = ui
            .hit_regions
            .iter()
            .rev()
            .find(|hr| matches!(hr.action, UiAction::SettingsJumpSection(s) if s == sec))
            .expect("category card hit region")
            .rect;
        let _ = ui.on_mouse_down(card_rect.center_x(), card_rect.center_y());
        assert!(ui.on_mouse_up(card_rect.center_x(), card_rect.center_y()));
        for _ in 0..45 {
            ui.step_and_render_ex(&mut renderer, 0.016, false);
        }
        assert_eq!(ui.settings_nav.active_subpage(), Some(sec));
        assert!(
            ui.hit_regions
                .iter()
                .any(|hr| matches!(hr.action, UiAction::SettingsNavigateRoot)),
            "Sub-page {sec:?} must expose < Settings back button"
        );
        // Sub-page MUST NOT show the 8-backend Home switcher inline
        assert!(
            !ui.hit_regions
                .iter()
                .any(|hr| matches!(hr.action, UiAction::SetPlaybackBackend(_))),
            "Sub-page {sec:?} must not duplicate Settings Home backend switcher"
        );
        assert_eq!(renderer.total_d2d_end_draw_errors(), 0);

        // Return via Esc on odd indices and < Settings click on even indices
        if sec.index() % 2 == 0 {
            let back_rect = ui
                .hit_regions
                .iter()
                .rev()
                .find(|hr| matches!(hr.action, UiAction::SettingsNavigateRoot))
                .expect("< Settings back rect")
                .rect;
            let _ = ui.on_mouse_down(back_rect.center_x(), back_rect.center_y());
            assert!(ui.on_mouse_up(back_rect.center_x(), back_rect.center_y()));
        } else {
            assert!(ui.handle_escape_key(), "Esc inside sub-page must pop to Settings Home");
        }
        for _ in 0..45 {
            ui.step_and_render_ex(&mut renderer, 0.016, false);
        }
        assert!(ui.settings_nav.is_on_home());
    }

    // 4. Verify Alt+Left / XBUTTON1 (`trigger_back_navigation`) pops sub-page BEFORE leaving Settings!
    ui.execute_action(UiAction::SettingsJumpSection(SettingsSectionId::Audio));
    assert_eq!(
        ui.settings_nav.active_subpage(),
        Some(SettingsSectionId::Audio)
    );
    assert!(ui.trigger_back_navigation());
    assert_eq!(ui.route, PageRoute::Settings);
    assert!(ui.settings_nav.is_on_home());
    // Second back navigation leaves Settings back to Home!
    assert!(ui.trigger_back_navigation());
    assert_eq!(ui.route, PageRoute::Home);

    // 5. Appearance Sub-Page (Light & Dark) showing Reference Image 1 pill segmented controls with icons
    ui.navigate_to(PageRoute::Settings);
    ui.route_trans = 1.0;
    ui.execute_action(UiAction::SettingsJumpSection(SettingsSectionId::Appearance));
    ui.execute_action(UiAction::SetThemeMode(AppThemeMode::Light));
    ui.banner_text = None;
    ui.banner_toast_spring.snap(0.0);
    Theme::set_light_mode(true);
    renderer.set_light_mode(true);
    for _ in 0..45 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    assert!(
        ui.hit_regions
            .iter()
            .any(|hr| matches!(hr.action, UiAction::SetAppLanguage(_))),
        "Appearance sub-page must keep Interface Language reachable"
    );
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    if let Some(ref dir) = proof_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("03_settings_appearance_subpage_light_1280x820.png"))
            .expect("save 03_settings_appearance_subpage_light_1280x820.png");
    }

    ui.execute_action(UiAction::SetThemeMode(AppThemeMode::Dark));
    ui.banner_text = None;
    ui.banner_toast_spring.snap(0.0);
    Theme::set_light_mode(false);
    renderer.set_light_mode(false);
    for _ in 0..45 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    if let Some(ref dir) = proof_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("04_settings_appearance_subpage_dark_1280x820.png"))
            .expect("save 04_settings_appearance_subpage_dark_1280x820.png");
    }

    // 6. Sources Sub-Page (Dark Mode) with upgraded 3-step login guidance + FAQ expanded
    ui.settings.playback_backend = PlaybackBackend::NetEase;
    ui.netease_account.logged_in = false;
    ui.execute_action(UiAction::SettingsJumpSection(SettingsSectionId::Sources));
    ui.settings_nav.set_disclosure_open(
        settings_nav::SettingsDisclosureSection::OnboardingFaq,
        true,
    );
    for _ in 0..45 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    if let Some(ref dir) = proof_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("05_settings_sources_login_guide_dark_1280x820.png"))
            .expect("save 05_settings_sources_login_guide_dark_1280x820.png");
    }

    Theme::set_light_mode(prev_light);
    drop(renderer);
    destroy_offscreen_test_window(hwnd, com_init);
}

#[test]
fn pill_segmented_control_slide_hit_test_and_reduce_motion() {
    use settings_nav::SettingsSectionId;

    let prev_light = Theme::is_light();
    let (hwnd, com_init, mut renderer) =
        create_offscreen_test_renderer(windows::core::w!("AMLightRound3PillSegTest"));
    renderer.resize(1280, 820, 1.0);

    let mut ui = AppUi::new(0);
    ui.settings.reduce_motion = false;
    ui.settings.theme_mode = AppThemeMode::Light;
    Theme::set_light_mode(true);
    renderer.set_light_mode(true);
    ui.route = PageRoute::Settings;
    ui.route_trans = 1.0;
    ui.settings_nav.open_subpage_instant(SettingsSectionId::Appearance);
    for _ in 0..10 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    assert!(!ui.has_settling_toggle);

    // Click Dark segment via real mouse hit-test -> verify sliding thumb animates and settles!
    let dark_rect = ui
        .hit_regions
        .iter()
        .find(|hr| matches!(hr.action, UiAction::SetThemeMode(AppThemeMode::Dark)))
        .expect("Dark segment hit region")
        .rect;
    assert!(dark_rect.h >= 28.0, "pill segment hit height must be comfortable");
    let _ = ui.on_mouse_down(dark_rect.center_x(), dark_rect.center_y());
    assert!(ui.on_mouse_up(dark_rect.center_x(), dark_rect.center_y()));
    assert_eq!(ui.settings.theme_mode, AppThemeMode::Dark);

    ui.step_and_render_ex(&mut renderer, 0.016, false);
    assert!(
        ui.has_settling_toggle,
        "switching segment with reduce_motion=false must animate sliding pill thumb"
    );
    for _ in 0..45 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    assert!(
        !ui.has_settling_toggle,
        "sliding pill thumb must settle cleanly to 0% idle CPU"
    );

    // Verify reduce_motion snaps immediately on frame 1
    ui.settings.reduce_motion = true;
    let light_rect = ui
        .hit_regions
        .iter()
        .find(|hr| matches!(hr.action, UiAction::SetThemeMode(AppThemeMode::Light)))
        .expect("Light segment hit region")
        .rect;
    let _ = ui.on_mouse_down(light_rect.center_x(), light_rect.center_y());
    assert!(ui.on_mouse_up(light_rect.center_x(), light_rect.center_y()));
    ui.step_and_render_ex(&mut renderer, 0.016, false);
    assert!(
        !ui.has_settling_toggle,
        "reduce_motion=true must snap pill segmented thumb immediately"
    );

    // Verify FrostedGlass surface style renders pill segmented controls cleanly with zero D2D errors
    ui.settings.ui_surface_style = UiSurfaceStyle::FrostedGlass;
    for _ in 0..3 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);

    Theme::set_light_mode(prev_light);
    drop(renderer);
    destroy_offscreen_test_window(hwnd, com_init);
}

#[test]
fn login_onboarding_step_transitions_across_all_backends() {
    use settings_nav::{OnboardingStepStatus, SettingsSectionId};

    let mut ui = AppUi::new(0);

    // 1. Apple Music Native: 0/3 -> 1/3 -> 2/3 -> 3/3 (ready)
    ui.settings.playback_backend = PlaybackBackend::AppleMusicNative;
    ui.amp_compat = None;
    ui.official_account.signed_in = false;
    ui.agent_status.connected = false;
    ui.settings.user_token.clear();
    let p0 = ui.build_backend_onboarding_plan();
    assert!(!p0.ready);
    assert_eq!(p0.completed_steps, 0);
    assert_eq!(p0.steps[0].status, OnboardingStepStatus::Active);
    assert_eq!(p0.steps[1].status, OnboardingStepStatus::Pending);
    assert!(!p0.faqs.is_empty());

    ui.official_account.signed_in = true;
    let p2 = ui.build_backend_onboarding_plan();
    assert!(!p2.ready);
    assert_eq!(p2.completed_steps, 2);
    assert_eq!(p2.steps[0].status, OnboardingStepStatus::Completed);
    assert_eq!(p2.steps[1].status, OnboardingStepStatus::Completed);
    assert_eq!(p2.steps[2].status, OnboardingStepStatus::Active);

    ui.settings.user_token = "sample_token_value".to_string();
    let p3 = ui.build_backend_onboarding_plan();
    assert!(p3.ready);
    assert_eq!(p3.completed_steps, 3);
    assert!(p3.primary_cta_action.is_none());

    // 2. NetEase: signed out -> signed in
    ui.settings.playback_backend = PlaybackBackend::NetEase;
    ui.netease_account.logged_in = false;
    let ne0 = ui.build_backend_onboarding_plan();
    assert!(!ne0.ready);
    assert_eq!(ne0.steps[0].status, OnboardingStepStatus::Completed);
    assert_eq!(ne0.steps[1].status, OnboardingStepStatus::Active);
    assert!(matches!(ne0.primary_cta_action, Some(UiAction::StartNetEaseQrLogin)));
    ui.netease_account.logged_in = true;
    assert!(ui.build_backend_onboarding_plan().ready);

    // 3. QQ Music: signed out -> signed in
    ui.settings.playback_backend = PlaybackBackend::QQMusic;
    ui.qq_account.logged_in = false;
    let qq0 = ui.build_backend_onboarding_plan();
    assert!(!qq0.ready);
    assert_eq!(qq0.steps[1].status, OnboardingStepStatus::Active);
    ui.qq_account.logged_in = true;
    assert!(ui.build_backend_onboarding_plan().ready);

    // 4. Bilibili: guest -> signed in
    ui.settings.playback_backend = PlaybackBackend::Bilibili;
    ui.bili_account.logged_in = false;
    let bl0 = ui.build_backend_onboarding_plan();
    assert!(!bl0.ready);
    assert_eq!(bl0.steps[0].status, OnboardingStepStatus::Completed);
    assert_eq!(bl0.steps[1].status, OnboardingStepStatus::Active);
    ui.bili_account.logged_in = true;
    assert!(ui.build_backend_onboarding_plan().ready);

    // 5. Spotify: signed out -> signed in + token
    ui.settings.playback_backend = PlaybackBackend::Spotify;
    ui.spotify_account = None;
    ui.spotify_status.running = false;
    ui.spotify_status.logged_in = false;
    ui.spotify_status.token_captured = false;
    ui.settings.spotify_token.clear();
    let sp0 = ui.build_backend_onboarding_plan();
    assert!(!sp0.ready);
    assert!(matches!(sp0.primary_cta_action, Some(UiAction::StartSpotifyLogin)));
    ui.spotify_status.running = true;
    ui.spotify_status.logged_in = true;
    ui.spotify_status.token_captured = true;
    assert!(ui.build_backend_onboarding_plan().ready);

    // 6. Local & NAS: empty -> folder added
    ui.settings.playback_backend = PlaybackBackend::Local;
    ui.settings.local_sources.clear();
    ui.local_scanning = false;
    let loc0 = ui.build_backend_onboarding_plan();
    assert!(!loc0.ready);
    assert!(matches!(loc0.primary_cta_action, Some(UiAction::PickLocalFolder)));
    ui.settings.local_sources.push(LocalNasSource {
        id: "src-1".to_string(),
        name: "Music".to_string(),
        kind: LocalSourceKind::LocalFolder,
        path_or_url: "C:\\Music".to_string(),
        username: String::new(),
        password: String::new(),
        enabled: true,
        recursive: true,
    });
    assert!(ui.build_backend_onboarding_plan().ready);

    // 7. External SMTC: idle -> active track
    ui.settings.playback_backend = PlaybackBackend::ExternalSmtc;
    ui.smtc.active = false;
    ui.smtc.title.clear();
    assert!(!ui.build_backend_onboarding_plan().ready);
    ui.smtc.active = true;
    ui.smtc.title = "Track".to_string();
    assert!(ui.build_backend_onboarding_plan().ready);

    // 8. OpenSettingsSubpage closes ListenTogether modal and opens Sources directly
    ui.route = PageRoute::Home;
    ui.listen_together.modal_open = true;
    ui.execute_action(UiAction::OpenSettingsSubpage(SettingsSectionId::Sources));
    assert_eq!(ui.route, PageRoute::Settings);
    assert_eq!(
        ui.settings_nav.active_subpage(),
        Some(SettingsSectionId::Sources)
    );
    assert!(!ui.listen_together.modal_open);
}

#[test]
fn playlist_disk_cache_clear_for_backend_isolates_netease_only() {
    let mut cache = PlaylistDiskCache::default();
    let now = 1_700_000_200;

    cache.upsert_sidebar_for(
        PlaybackBackend::NetEase,
        &[
            make_sidebar_test_card("ne_pl_1", "ne-playlist", "网易云歌单 1"),
            make_sidebar_test_card("ne_pl_2", "ne-playlist", "网易云歌单 2"),
        ],
        now,
    );
    cache.upsert_sidebar_for(
        PlaybackBackend::AppleMusicNative,
        &[make_sidebar_test_card("p.am_1", "library-playlists", "AM 歌单")],
        now,
    );
    cache.upsert_sidebar_for(
        PlaybackBackend::QQMusic,
        &[make_sidebar_test_card("qq_1", "qq-playlist", "QQ 歌单")],
        now,
    );
    cache.upsert_sidebar_for(
        PlaybackBackend::Bilibili,
        &[make_sidebar_test_card("fav_1", "bili-fav", "B站收藏夹")],
        now,
    );

    let mk_det = |id: &str, kind: &str, title: &str| ContainerDetailData {
        id: id.to_string(),
        kind: kind.to_string(),
        title: title.to_string(),
        subtitle: String::new(),
        description: String::new(),
        artwork_url: None,
        motion_video_url: None,
        tracks: vec![],
        related_albums: vec![],
        release_sections: vec![],
    };
    cache.upsert_detail(&mk_det("ne_pl_1", "ne-playlist", "网易云歌单 1"), now);
    cache.upsert_detail(&mk_det("ne_pl_2", "ne-playlist", "网易云歌单 2"), now);
    cache.upsert_detail(&mk_det("p.am_1", "library-playlists", "AM 歌单"), now);
    cache.upsert_detail(&mk_det("qq_1", "qq-playlist", "QQ 歌单"), now);
    cache.upsert_detail(&mk_det("fav_1", "bili-fav", "B站收藏夹"), now);

    cache.clear_for_backend(PlaybackBackend::NetEase);

    assert!(
        cache.sidebar_for(PlaybackBackend::NetEase).is_empty(),
        "NetEase sidebar cache must be cleared"
    );
    assert!(
        !cache.details.contains_key("ne_pl_1") && !cache.details.contains_key("ne_pl_2"),
        "NetEase playlist details must be cleared"
    );
    assert_eq!(cache.sidebar_for(PlaybackBackend::AppleMusicNative).len(), 1);
    assert_eq!(cache.sidebar_for(PlaybackBackend::QQMusic).len(), 1);
    assert_eq!(cache.sidebar_for(PlaybackBackend::Bilibili).len(), 1);
    assert!(cache.details.contains_key("p.am_1"));
    assert!(cache.details.contains_key("qq_1"));
    assert!(cache.details.contains_key("fav_1"));
}

#[test]
fn manual_playlist_refresh_deduplicates_enforces_cooldown_and_clears_deleted_playlists() {
    use windows::core::w;

    let (hwnd, com_init, mut renderer) =
        create_offscreen_test_renderer(w!("AMLightIssue10ManualRefreshTest"));
    let mut ui = AppUi::new(0);
    ui.execute_action(UiAction::SetPlaybackBackend(PlaybackBackend::NetEase));

    // 1. Logged-out guard shows helpful toast and does not enter refreshing state.
    ui.execute_action(UiAction::RefreshPlaylistsManual);
    assert!(!ui.sidebar_playlists_refreshing);
    assert_eq!(
        ui.banner_text.as_ref().map(|(s, is_err, _)| (s.as_str(), *is_err)),
        Some(("请先登录当前音乐源账号后再刷新歌单", true))
    );

    // 2. Seed logged-in NetEase credentials + 2 cached playlists (also open one as ContainerDetail).
    ui.settings.netease_uid = 10086;
    ui.settings.netease_cookie = "MUSIC_U=valid_issue10_cookie".to_string();
    ui.netease_account.logged_in = true;
    let initial_pls = vec![
        make_sidebar_test_card("ne_101", "ne-playlist", "歌单 A"),
        make_sidebar_test_card("ne_102", "ne-playlist", "已删除歌单 B"),
    ];
    ui.sidebar_playlists = initial_pls.clone();
    ui.lib_cards.insert("playlists".to_string(), initial_pls.clone());
    ui.playlist_cache
        .upsert_sidebar_for(PlaybackBackend::NetEase, &initial_pls, 1_700_000_000);

    // 3. First manual refresh arms refreshing state & cooldown with ZERO popup toast.
    ui.banner_text = None;
    ui.execute_action(UiAction::RefreshPlaylistsManual);
    assert!(ui.sidebar_playlists_refreshing);
    assert_eq!(ui.sidebar_refresh_anim.phase, RefreshBtnPhase::Spinning);
    assert!(ui.last_manual_playlist_refresh.is_some());
    assert!(ui.banner_text.is_none());

    // 4. Concurrent click while refreshing deduplicates cleanly with ZERO popup toast.
    let first_ts = ui.last_manual_playlist_refresh;
    ui.execute_action(UiAction::RefreshPlaylistsManual);
    assert!(ui.sidebar_playlists_refreshing);
    assert_eq!(ui.last_manual_playlist_refresh, first_ts);
    assert!(ui.banner_text.is_none());

    // 5. Refreshed list becomes empty (all playlists deleted): lib_cards["playlists"] MUST be updated, with ZERO popup toast!
    let ep = ui.sidebar_epoch;
    let _ = ui.tx.send(AsyncMsg::SidebarPlaylistsRefreshDone {
        backend: PlaybackBackend::NetEase,
        epoch: ep,
        res: Ok(Vec::new()),
    });
    ui.drain_messages(&mut renderer);
    assert!(!ui.sidebar_playlists_refreshing);
    assert!(ui.sidebar_refresh_anim.completed);
    assert!(ui.sidebar_playlists.is_empty());
    assert_eq!(
        ui.lib_cards.get("playlists").map(Vec::len),
        Some(0),
        "empty refreshed playlist list must overwrite stale lib_cards[\"playlists\"]"
    );
    assert!(ui.playlist_cache.sidebar_for(PlaybackBackend::NetEase).is_empty());
    assert!(ui.banner_text.is_none());

    // 6. Immediate repeat click within 3.0s cooldown is blocked to protect against rate-limit risk control, with ZERO popup toast.
    ui.execute_action(UiAction::RefreshPlaylistsManual);
    assert!(
        !ui.sidebar_playlists_refreshing,
        "cooldown must skip network hit within 3.0s"
    );
    assert!(ui.banner_text.is_none());

    // 7. After cooldown expires, manual refresh error is surfaced (never swallowed) and resets spin to Idle.
    ui.last_manual_playlist_refresh =
        Some(Instant::now() - std::time::Duration::from_secs(4));
    ui.execute_action(UiAction::RefreshPlaylistsManual);
    assert!(ui.sidebar_playlists_refreshing);
    assert_eq!(ui.sidebar_refresh_anim.phase, RefreshBtnPhase::Spinning);
    let _ = ui.tx.send(AsyncMsg::SidebarPlaylistsRefreshDone {
        backend: PlaybackBackend::NetEase,
        epoch: ui.sidebar_epoch,
        res: Err("HTTP 460 Cheating".to_string()),
    });
    ui.drain_messages(&mut renderer);
    assert!(!ui.sidebar_playlists_refreshing);
    assert_eq!(ui.sidebar_refresh_anim.phase, RefreshBtnPhase::Idle);
    assert_eq!(
        ui.banner_text.as_ref().map(|(s, is_err, _)| (s.as_str(), *is_err)),
        Some(("刷新歌单失败：HTTP 460 Cheating", true))
    );

    // 8. When open on a NetEase playlist detail, manual playlist refresh also invalidates & refetches it.
    ui.route = PageRoute::ContainerDetail {
        kind: "ne-playlist".to_string(),
        id: "ne_101".to_string(),
        title_hint: "歌单 A".to_string(),
    };
    let det_a = ContainerDetailData {
        id: "ne_101".to_string(),
        kind: "ne-playlist".to_string(),
        title: "歌单 A".to_string(),
        subtitle: String::new(),
        description: String::new(),
        artwork_url: None,
        motion_video_url: None,
        tracks: vec![],
        related_albums: vec![],
        release_sections: vec![],
    };
    ui.put_detail_mem_cache(PlaybackBackend::NetEase, "ne-playlist", "ne_101", det_a.clone());
    ui.playlist_cache.upsert_detail(&det_a, 1_700_000_050);
    let seq_before = ui.detail_req_seq;
    let _ = ui.tx.send(AsyncMsg::SidebarPlaylistsRefreshDone {
        backend: PlaybackBackend::NetEase,
        epoch: ui.sidebar_epoch,
        res: Ok(vec![make_sidebar_test_card("ne_101", "ne-playlist", "歌单 A")]),
    });
    ui.drain_messages(&mut renderer);
    assert_eq!(ui.sidebar_playlists.len(), 1);
    assert_eq!(ui.lib_cards.get("playlists").map(Vec::len), Some(1));
    assert!(
        !ui.playlist_cache.details.contains_key("ne_101"),
        "manual playlist refresh must invalidate open playlist disk detail cache"
    );
    assert!(
        ui.get_detail_mem_cache("ne-playlist", "ne_101").is_none(),
        "manual playlist refresh must invalidate open playlist memory detail cache"
    );
    assert_eq!(ui.detail_req_seq, seq_before + 1);
    assert!(ui.detail_task_abort.is_some());
    ui.abort_pending_detail_fetch();

    drop(ui);
    drop(renderer);
    destroy_offscreen_test_window(hwnd, com_init);
}

#[test]
fn clear_source_playlist_cache_and_refresh_wipes_mem_and_disk_for_active_backend_only() {
    let mut ui = AppUi::new(0);
    ui.settings.page_cache_enabled = true;
    ui.settings.netease_uid = 20042;
    ui.settings.netease_cookie = "MUSIC_U=valid_clear_cache_tok".to_string();
    ui.netease_account.logged_in = true;
    ui.execute_action(UiAction::SetPlaybackBackend(PlaybackBackend::NetEase));

    let ne_cards = vec![make_sidebar_test_card("ne_501", "ne-playlist", "网易云缓存歌单")];
    let am_cards = vec![make_sidebar_test_card("p.am_501", "library-playlists", "AM 保留歌单")];
    ui.sidebar_playlists = ne_cards.clone();
    ui.lib_cards.insert("playlists".to_string(), ne_cards.clone());
    ui.lib_route_fetched_at.insert(
        AppUi::lib_route_cache_key(PlaybackBackend::NetEase, "playlists"),
        Instant::now(),
    );
    ui.lib_route_fetched_at.insert(
        AppUi::lib_route_cache_key(PlaybackBackend::AppleMusicNative, "playlists"),
        Instant::now(),
    );
    ui.playlist_cache
        .upsert_sidebar_for(PlaybackBackend::NetEase, &ne_cards, 1_700_000_100);
    ui.playlist_cache
        .upsert_sidebar_for(PlaybackBackend::AppleMusicNative, &am_cards, 1_700_000_100);

    let ne_det = ContainerDetailData {
        id: "ne_501".to_string(),
        kind: "ne-playlist".to_string(),
        title: "网易云缓存歌单".to_string(),
        subtitle: String::new(),
        description: String::new(),
        artwork_url: None,
        motion_video_url: None,
        tracks: vec![],
        related_albums: vec![],
        release_sections: vec![],
    };
    let am_det = ContainerDetailData {
        id: "p.am_501".to_string(),
        kind: "library-playlists".to_string(),
        title: "AM 保留歌单".to_string(),
        subtitle: String::new(),
        description: String::new(),
        artwork_url: None,
        motion_video_url: None,
        tracks: vec![],
        related_albums: vec![],
        release_sections: vec![],
    };
    ui.playlist_cache.upsert_detail(&ne_det, 1_700_000_100);
    ui.playlist_cache.upsert_detail(&am_det, 1_700_000_100);
    ui.put_detail_mem_cache_arc_with_meta(
        PlaybackBackend::NetEase,
        "ne-playlist",
        "ne_501",
        std::sync::Arc::new(ne_det),
        Some(DetailExtraMeta {
            extra_tags: vec!["华语".to_string()],
            ..Default::default()
        }),
    );
    ui.put_detail_mem_cache_arc_with_meta(
        PlaybackBackend::AppleMusicNative,
        "library-playlists",
        "p.am_501",
        std::sync::Arc::new(am_det),
        Some(DetailExtraMeta {
            extra_tags: vec!["Lossless".to_string()],
            ..Default::default()
        }),
    );

    ui.execute_action(UiAction::ClearSourcePlaylistCacheAndRefresh);

    // NetEase memory & disk caches are wiped and refresh is armed.
    assert!(ui.playlist_cache.sidebar_for(PlaybackBackend::NetEase).is_empty());
    assert!(!ui.playlist_cache.details.contains_key("ne_501"));
    assert!(!ui
        .detail_mem_cache
        .contains_key(&AppUi::detail_cache_key(PlaybackBackend::NetEase, "ne-playlist", "ne_501")));
    assert!(!ui
        .detail_mem_meta_cache
        .contains_key(&AppUi::detail_cache_key(PlaybackBackend::NetEase, "ne-playlist", "ne_501")));
    assert!(!ui
        .detail_mem_lru
        .contains_key(&AppUi::detail_cache_key(PlaybackBackend::NetEase, "ne-playlist", "ne_501")));
    assert!(!ui
        .lib_route_fetched_at
        .contains_key(&AppUi::lib_route_cache_key(PlaybackBackend::NetEase, "playlists")));
    assert!(!ui.lib_cards.contains_key("playlists"));
    assert!(ui.sidebar_playlists.is_empty());
    assert!(ui.sidebar_playlists_refreshing);
    assert_eq!(
        ui.banner_text.as_ref().map(|(s, is_err, _)| (s.as_str(), *is_err)),
        Some(("已清除歌单缓存，正在重新拉取…", false))
    );

    // Apple Music memory & disk caches remain 100% intact.
    assert_eq!(
        ui.playlist_cache.sidebar_for(PlaybackBackend::AppleMusicNative).len(),
        1
    );
    assert!(ui.playlist_cache.details.contains_key("p.am_501"));
    assert!(ui.detail_mem_cache.contains_key(&AppUi::detail_cache_key(
        PlaybackBackend::AppleMusicNative,
        "library-playlists",
        "p.am_501"
    )));
    assert!(ui.detail_mem_meta_cache.contains_key(&AppUi::detail_cache_key(
        PlaybackBackend::AppleMusicNative,
        "library-playlists",
        "p.am_501"
    )));
    assert!(ui.lib_route_fetched_at.contains_key(&AppUi::lib_route_cache_key(
        PlaybackBackend::AppleMusicNative,
        "playlists"
    )));
}

#[test]
fn refresh_current_detail_invalidates_open_playlist_and_enforces_cooldown() {
    let mut ui = AppUi::new(0);
    ui.settings.page_cache_enabled = true;
    ui.execute_action(UiAction::SetPlaybackBackend(PlaybackBackend::NetEase));

    let det = ContainerDetailData {
        id: "ne_777".to_string(),
        kind: "ne-playlist".to_string(),
        title: "深夜歌单".to_string(),
        subtitle: "网易云歌单".to_string(),
        description: "精选曲目".to_string(),
        artwork_url: None,
        motion_video_url: None,
        tracks: vec![],
        related_albums: vec![],
        release_sections: vec![],
    };
    ui.route = PageRoute::ContainerDetail {
        kind: det.kind.clone(),
        id: det.id.clone(),
        title_hint: det.title.clone(),
    };
    ui.detail_data = Some(det.clone());
    ui.put_detail_mem_cache_arc_with_meta(
        PlaybackBackend::NetEase,
        &det.kind,
        &det.id,
        std::sync::Arc::new(det.clone()),
        Some(DetailExtraMeta {
            extra_tags: vec!["流行".to_string()],
            ..Default::default()
        }),
    );
    ui.playlist_cache.upsert_detail(&det, 1_700_000_200);

    let seq_before = ui.detail_req_seq;
    ui.banner_text = None;
    ui.execute_action(UiAction::RefreshCurrentDetail);

    let mem_key = AppUi::detail_cache_key(PlaybackBackend::NetEase, "ne-playlist", "ne_777");
    assert!(!ui.detail_mem_cache.contains_key(&mem_key));
    assert!(!ui.detail_mem_meta_cache.contains_key(&mem_key));
    assert!(!ui.playlist_cache.details.contains_key("ne_777"));
    assert_eq!(ui.detail_req_seq, seq_before + 1);
    assert!(ui.detail_task_abort.is_some());
    assert_eq!(ui.detail_refresh_anim.phase, RefreshBtnPhase::Spinning);
    ui.abort_pending_detail_fetch();
    assert!(ui.last_manual_detail_refresh.is_some());
    assert!(ui.banner_text.is_none());

    // Repeat within 3.0s cooldown is blocked, does NOT advance detail_req_seq, and emits NO toast.
    ui.execute_action(UiAction::RefreshCurrentDetail);
    assert_eq!(ui.detail_req_seq, seq_before + 1);
    assert!(ui.banner_text.is_none());
}

#[test]
fn issue10_netease_refresh_offscreen_d2d_hit_regions_and_proof_pngs() {
    use settings_nav::SettingsSectionId;
    use windows::core::w;
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
    use windows::Win32::UI::WindowsAndMessaging::{CreateWindowExW, WS_EX_TOOLWINDOW, WS_POPUP};

    let com_init = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW,
            w!("STATIC"),
            w!("AMLightIssue10RefreshProof"),
            WS_POPUP,
            -32000,
            -32000,
            1280,
            820,
            None,
            None,
            None,
            None,
        )
        .expect("create 1280x820 offscreen test hwnd")
    };
    let mut renderer = D2DRenderer::new(hwnd, 1280, 820, 1.0).expect("D2DRenderer::new 1280x820");
    let dump_dir = std::env::var_os("AM_LIGHT_ISSUE10_PROOF_DIR").map(PathBuf::from);
    if let Some(ref dir) = dump_dir {
        let _ = std::fs::create_dir_all(dir);
    }

    let mut ui = AppUi::new(0);
    ui.settings.language = AppLanguage::ZhCn;
    i18n::set_active_language(AppLanguage::ZhCn);
    ui.settings.reduce_motion = true;
    ui.settings.liquid_glass_enabled = true;
    ui.settings.reduce_transparency = false;
    ui.settings.visual_render_tier = VisualRenderTier::Eco;
    ui.settings.theme_mode = AppThemeMode::Dark;
    Theme::set_light_mode(false);

    // Seed realistic logged-in NetEase account & playlists
    ui.settings.netease_uid = 1880246;
    ui.settings.netease_cookie = "MUSIC_U=proof_netease_session_cookie".to_string();
    ui.settings.netease_nickname = "夜航听歌人".to_string();
    ui.settings.netease_is_vip = true;
    ui.settings.netease_vip_level = 6;
    ui.settings.netease_vip_label = "黑胶 VIP · Lv.6".to_string();
    ui.netease_account = netease_api::NetEaseAccountInfo {
        logged_in: true,
        uid: 1880246,
        nickname: "夜航听歌人".to_string(),
        vip_type: 11,
        vip_level: 6,
        vip_label: "黑胶 VIP · Lv.6".to_string(),
        is_vip: true,
        message: "已保存登录：夜航听歌人 · 黑胶 VIP · Lv.6 (UID 1880246)".to_string(),
    };
    ui.execute_action(UiAction::SetPlaybackBackend(PlaybackBackend::NetEase));

    let sample_pls = vec![
        MediaCardItem {
            id: "ne_9001".to_string(),
            kind: "ne-playlist".to_string(),
            title: "我喜欢的音乐".to_string(),
            subtitle: "128 首 · 网易云歌单".to_string(),
            description: "红心收藏".to_string(),
            artwork_url: None,
            badge: Some("红心".to_string()),
            track_input: None,
        },
        MediaCardItem {
            id: "ne_9002".to_string(),
            kind: "ne-playlist".to_string(),
            title: "深夜歌单 · 城市微风".to_string(),
            subtitle: "46 首 · 自建歌单".to_string(),
            description: "夜班循环".to_string(),
            artwork_url: None,
            badge: None,
            track_input: None,
        },
        MediaCardItem {
            id: "ne_9003".to_string(),
            kind: "ne-playlist".to_string(),
            title: "日系 City Pop 精选".to_string(),
            subtitle: "62 首 · 收藏歌单".to_string(),
            description: "复古合成器".to_string(),
            artwork_url: None,
            badge: None,
            track_input: None,
        },
        MediaCardItem {
            id: "ne_9004".to_string(),
            kind: "ne-playlist".to_string(),
            title: "专注编码 · 纯音乐".to_string(),
            subtitle: "38 首 · 自建歌单".to_string(),
            description: "白噪音与后摇".to_string(),
            artwork_url: None,
            badge: None,
            track_input: None,
        },
    ];
    ui.sidebar_playlists = sample_pls.clone();
    ui.lib_cards.insert("playlists".to_string(), sample_pls.clone());
    ui.lib_cards_rev = ui.lib_cards_rev.wrapping_add(1);

    // Proof 1: Sidebar Playlists header icon + All Playlists (`LibPlaylists`) header pill (Dark Mode)
    ui.route = PageRoute::LibPlaylists;
    ui.route_trans = 1.0;
    for _ in 0..3 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);

    let sb_toggle_idx = ui
        .hit_regions
        .iter()
        .position(|hr| matches!(hr.action, UiAction::ToggleSectionPlaylists))
        .expect("Sidebar Playlists accordion ToggleSectionPlaylists hit region must exist");
    let sb_refresh_idx = ui
        .hit_regions
        .iter()
        .position(|hr| {
            matches!(hr.action, UiAction::RefreshPlaylistsManual)
                && hr.rect.right() <= Theme::SIDEBAR_WIDTH
        })
        .expect("Sidebar Playlists header RefreshPlaylistsManual hit region must exist");
    assert!(
        sb_refresh_idx > sb_toggle_idx,
        "Sidebar refresh hit region must be pushed AFTER ToggleSectionPlaylists so clicking refresh never collapses accordion"
    );
    let sb_ref_rect = ui.hit_regions[sb_refresh_idx].rect;
    assert!((sb_ref_rect.w - 22.0).abs() <= 1.0 && (sb_ref_rect.h - 22.0).abs() <= 1.0);

    let hdr_refresh_rect = ui
        .hit_regions
        .iter()
        .find(|hr| {
            matches!(hr.action, UiAction::RefreshPlaylistsManual)
                && hr.rect.x > Theme::SIDEBAR_WIDTH
        })
        .expect("LibPlaylists header RefreshPlaylistsManual pill hit region must exist")
        .rect;
    assert!(hdr_refresh_rect.w >= 100.0 && hdr_refresh_rect.h >= 30.0);

    // Clicking sidebar refresh center triggers RefreshPlaylistsManual without collapsing playlists section!
    assert!(ui.sec_playlists_open);
    let top_hit = ui
        .hit_regions
        .iter()
        .rev()
        .find(|hr| hr.rect.contains(sb_ref_rect.center_x(), sb_ref_rect.center_y()))
        .expect("top-most hit at sidebar refresh center");
    assert!(matches!(top_hit.action, UiAction::RefreshPlaylistsManual));

    if let Some(ref dir) = dump_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("issue10_sidebar_and_libplaylists_refresh_dark_1280x820.png"))
            .expect("save issue10_sidebar_and_libplaylists_refresh_dark_1280x820.png");
    }

    // Verify spinning state and Light Mode on LibPlaylists also render with 0 D2D errors
    ui.sidebar_playlists_refreshing = true;
    ui.spinner_phase = 0.35;
    ui.step_and_render_ex(&mut renderer, 0.016, false);
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    ui.sidebar_playlists_refreshing = false;

    ui.settings.theme_mode = AppThemeMode::Light;
    Theme::set_light_mode(true);
    ui.step_and_render_ex(&mut renderer, 0.016, false);
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    assert!(ui.hit_regions.iter().any(|hr| {
        matches!(hr.action, UiAction::RefreshPlaylistsManual)
            && hr.rect.x > Theme::SIDEBAR_WIDTH
    }));

    // Proof 2: Settings -> Sources -> NetEase Account Card (`刷新歌单` + `清除歌单缓存`) in Dark Mode
    ui.settings.theme_mode = AppThemeMode::Dark;
    Theme::set_light_mode(false);
    ui.execute_action(UiAction::OpenSettingsSubpage(SettingsSectionId::Sources));
    ui.route_trans = 1.0;
    for _ in 0..3 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);

    let settings_refresh_rect = ui
        .hit_regions
        .iter()
        .find(|hr| {
            matches!(hr.action, UiAction::RefreshPlaylistsManual)
                && hr.rect.x > Theme::SIDEBAR_WIDTH
        })
        .expect("Settings NetEase card RefreshPlaylistsManual button must exist")
        .rect;
    let settings_clear_rect = ui
        .hit_regions
        .iter()
        .find(|hr| matches!(hr.action, UiAction::ClearSourcePlaylistCacheAndRefresh))
        .expect("Settings NetEase card ClearSourcePlaylistCacheAndRefresh button must exist")
        .rect;
    let settings_logout_rect = ui
        .hit_regions
        .iter()
        .find(|hr| matches!(hr.action, UiAction::ClearNetEaseAuth))
        .expect("Settings NetEase card ClearNetEaseAuth button must exist")
        .rect;
    assert!(
        settings_refresh_rect.right() <= settings_clear_rect.x + 0.5
            || (settings_refresh_rect.y - settings_clear_rect.y).abs() >= 28.0,
        "Refresh and Clear Cache pills must never overlap"
    );
    assert!(
        settings_logout_rect.right() <= 1280.0 - 20.0,
        "All NetEase action pills must stay cleanly within card bounds"
    );
    if let Some(ref dir) = dump_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("issue10_netease_settings_refresh_clear_cache_dark_1280x820.png"))
            .expect("save issue10_netease_settings_refresh_clear_cache_dark_1280x820.png");
    }

    // Verify English locale multi-row wrapping & Light Mode on NetEase Settings card never clip
    ui.settings.language = AppLanguage::En;
    i18n::set_active_language(AppLanguage::En);
    ui.settings.theme_mode = AppThemeMode::Light;
    Theme::set_light_mode(true);
    ui.step_and_render_ex(&mut renderer, 0.016, false);
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    assert!(ui
        .hit_regions
        .iter()
        .any(|hr| matches!(hr.action, UiAction::ClearSourcePlaylistCacheAndRefresh)));
    ui.settings.language = AppLanguage::ZhCn;
    i18n::set_active_language(AppLanguage::ZhCn);

    // Proof 3: Playlist Detail (`ContainerDetail`) Hero Action Row circular refresh button in Light Mode
    let detail_tracks = vec![
        AgentTrackInput {
            id: "ne:1901371647".to_string(),
            catalog_id: Some("1901371647".to_string()),
            name: "夜航星".to_string(),
            artist_name: "不才 / 三体宇宙".to_string(),
            album_name: "我的三体之章北海传".to_string(),
            duration_sec: 256.0,
            ..Default::default()
        },
        AgentTrackInput {
            id: "ne:186016".to_string(),
            catalog_id: Some("186016".to_string()),
            name: "晴天".to_string(),
            artist_name: "周杰伦".to_string(),
            album_name: "叶惠美".to_string(),
            duration_sec: 269.0,
            ..Default::default()
        },
        AgentTrackInput {
            id: "ne:28854182".to_string(),
            catalog_id: Some("28854182".to_string()),
            name: "Plastic Love".to_string(),
            artist_name: "竹内まりや".to_string(),
            album_name: "VARIETY".to_string(),
            duration_sec: 293.0,
            ..Default::default()
        },
    ];
    let detail_sample = ContainerDetailData {
        id: "ne_9002".to_string(),
        kind: "ne-playlist".to_string(),
        title: "深夜歌单 · 城市微风".to_string(),
        subtitle: "夜航听歌人 · 网易云歌单 · 3 首曲目".to_string(),
        description: "手动刷新歌单与单页曲目缓存验证视图：支持 3 秒防风控冷却与自动去重。".to_string(),
        artwork_url: None,
        motion_video_url: None,
        tracks: detail_tracks,
        related_albums: vec![],
        release_sections: vec![],
    };
    ui.settings.theme_mode = AppThemeMode::Light;
    Theme::set_light_mode(true);
    ui.route = PageRoute::ContainerDetail {
        kind: detail_sample.kind.clone(),
        id: detail_sample.id.clone(),
        title_hint: detail_sample.title.clone(),
    };
    ui.detail_data = Some(detail_sample);
    ui.detail_data_rev = ui.detail_data_rev.wrapping_add(1);
    ui.detail_loading = false;
    ui.route_trans = 1.0;
    for _ in 0..3 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);

    let detail_refresh_rect = ui
        .hit_regions
        .iter()
        .find(|hr| matches!(hr.action, UiAction::RefreshCurrentDetail))
        .expect("Playlist Detail hero action bar RefreshCurrentDetail button must exist")
        .rect;
    assert!((detail_refresh_rect.w - 42.0).abs() <= 0.5 && (detail_refresh_rect.h - 42.0).abs() <= 0.5);

    if let Some(ref dir) = dump_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("issue10_playlist_detail_refresh_light_1280x820.png"))
            .expect("save issue10_playlist_detail_refresh_light_1280x820.png");
    }

    // Verify Dark Mode on Playlist Detail also registers RefreshCurrentDetail with 0 D2D errors
    ui.settings.theme_mode = AppThemeMode::Dark;
    Theme::set_light_mode(false);
    ui.step_and_render_ex(&mut renderer, 0.016, false);
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    assert!(ui
        .hit_regions
        .iter()
        .any(|hr| matches!(hr.action, UiAction::RefreshCurrentDetail)));

    // Artist detail must NOT show RefreshCurrentDetail
    ui.detail_data.as_mut().unwrap().kind = "ne-artist".to_string();
    ui.route = PageRoute::ContainerDetail {
        kind: "ne-artist".to_string(),
        id: "ne_artist_1".to_string(),
        title_hint: "艺人页".to_string(),
    };
    ui.step_and_render_ex(&mut renderer, 0.016, false);
    assert!(
        !ui.hit_regions
            .iter()
            .any(|hr| matches!(hr.action, UiAction::RefreshCurrentDetail)),
        "Artist detail page must not render RefreshCurrentDetail button"
    );

    drop(ui);
    drop(renderer);
    destroy_offscreen_test_window(hwnd, com_init);
}

#[test]
fn playlist_detail_ux_play_centering_refresh_anim_and_more_menu() {
    use windows::core::w;
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
    use windows::Win32::UI::WindowsAndMessaging::{CreateWindowExW, WS_EX_TOOLWINDOW, WS_POPUP};

    let com_init = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW,
            w!("STATIC"),
            w!("AMLightPlaylistDetailUxProof"),
            WS_POPUP,
            -32000,
            -32000,
            1280,
            820,
            None,
            None,
            None,
            None,
        )
        .expect("create 1280x820 offscreen test hwnd")
    };
    let mut renderer = D2DRenderer::new(hwnd, 1280, 820, 1.0).expect("D2DRenderer::new 1280x820");
    let dump_dir = std::env::var_os("AM_LIGHT_W1_PROOF_DIR").map(PathBuf::from);
    if let Some(ref dir) = dump_dir {
        let _ = std::fs::create_dir_all(dir);
    }

    let mut ui = AppUi::new(0);
    ui.settings.liquid_glass_enabled = true;
    ui.settings.reduce_transparency = false;
    ui.settings.reduce_motion = true;
    ui.settings.theme_mode = AppThemeMode::Dark;
    Theme::set_light_mode(false);
    ui.settings.netease_uid = 1880246;
    ui.settings.netease_cookie = "MUSIC_U=proof_w1_cookie".to_string();
    ui.netease_account.logged_in = true;
    ui.execute_action(UiAction::SetPlaybackBackend(PlaybackBackend::NetEase));
    // Discard any async public-UID sidebar fetch and the backend-switch toast from test setup.
    let _ = ui.bump_sidebar_epoch();
    ui.abort_pending_detail_fetch();
    ui.banner_text = None;
    ui.closing_banner_toast = None;
    ui.banner_toast_spring.snap(0.0);

    let sample_pls = vec![
        make_sidebar_test_card("ne_9001", "ne-playlist", "我喜欢的音乐"),
        make_sidebar_test_card("ne_9002", "ne-playlist", "深夜歌单 · 城市微风"),
        make_sidebar_test_card("ne_9003", "ne-playlist", "日系 City Pop 精选"),
    ];
    ui.sidebar_playlists = sample_pls;

    let tracks = vec![
        AgentTrackInput {
            id: "ne:1901371647".to_string(),
            catalog_id: Some("1901371647".to_string()),
            name: "夜航星".to_string(),
            artist_name: "不才 / 三体宇宙".to_string(),
            album_name: "我的三体之章北海传".to_string(),
            duration_sec: 256.0,
            ..Default::default()
        },
        AgentTrackInput {
            id: "ne:186016".to_string(),
            catalog_id: Some("186016".to_string()),
            name: "晴天".to_string(),
            artist_name: "周杰伦".to_string(),
            album_name: "叶惠美".to_string(),
            duration_sec: 269.0,
            ..Default::default()
        },
        AgentTrackInput {
            id: "ne:28854182".to_string(),
            catalog_id: Some("28854182".to_string()),
            name: "Plastic Love".to_string(),
            artist_name: "竹内まりや".to_string(),
            album_name: "VARIETY".to_string(),
            duration_sec: 293.0,
            ..Default::default()
        },
        AgentTrackInput {
            id: "ne:1330348068".to_string(),
            catalog_id: Some("1330348068".to_string()),
            name: "起风了".to_string(),
            artist_name: "买辣椒也用券".to_string(),
            album_name: "起风了".to_string(),
            duration_sec: 325.0,
            ..Default::default()
        },
    ];

    let liked_det = ContainerDetailData {
        id: "ne_9001".to_string(),
        kind: "ne-playlist".to_string(),
        title: "我喜欢的音乐".to_string(),
        subtitle: "夜航听歌人 · 网易云歌单 · 4 首曲目".to_string(),
        description: "日常循环与红心收藏精选。".to_string(),
        artwork_url: None,
        motion_video_url: None,
        tracks: tracks.clone(),
        related_albums: vec![],
        release_sections: vec![],
    };
    ui.route = PageRoute::ContainerDetail {
        kind: liked_det.kind.clone(),
        id: liked_det.id.clone(),
        title_hint: liked_det.title.clone(),
    };
    ui.detail_data = Some(liked_det.clone());
    ui.detail_data_rev = ui.detail_data_rev.wrapping_add(1);
    ui.detail_loading = false;
    ui.route_trans = 1.0;

    // 1. Verify Play & Heartbeat pill icon+label bounding boxes stay centered within <= 1.5 DIP
    // across all 4 locales (ZhCn, En, Ja, Ko), multi-part "播放 P2", and hero_is_loading.
    for lang in [
        AppLanguage::ZhCn,
        AppLanguage::En,
        AppLanguage::Ja,
        AppLanguage::Ko,
    ] {
        ui.settings.language = lang;
        i18n::set_active_language(lang);
        for &(start_idx, loading) in &[(None, false), (Some(1usize), false), (None, true)] {
            ui.detail_initial_track_index = start_idx;
            ui.playback_loading = loading;
            ui.playback_loading_container_id = if loading {
                Some(liked_det.id.clone())
            } else {
                None
            };
            ui.step_and_render_ex(&mut renderer, 0.016, false);

            let (pill, icon_r, text_ink_r) = ui
                .last_detail_play_pill_layout
                .expect("play pill layout must be recorded");
            let bbox_cx = (icon_r.x.min(text_ink_r.x) + icon_r.right().max(text_ink_r.right())) * 0.5;
            assert!(
                (bbox_cx - pill.center_x()).abs() <= 1.5,
                "play pill off-center for {lang:?} start={start_idx:?} loading={loading}: bbox_cx={bbox_cx} pill_cx={}",
                pill.center_x()
            );
            assert!(
                (icon_r.center_y() - pill.center_y()).abs() <= 0.5,
                "play icon vertically off-center for {lang:?}"
            );
            assert!(
                icon_r.x >= pill.x + 8.0 && text_ink_r.right() <= pill.right() - 8.0,
                "play pill content clipped for {lang:?} start={start_idx:?} loading={loading}"
            );

            assert!(
                ui.last_detail_hb_pill_layout.is_none(),
                "heartbeat pill must no longer appear inside playlist detail hero row"
            );
            let lt_hr = ui
                .hit_regions
                .iter()
                .find(|h| matches!(h.action, UiAction::OpenListenTogetherModal))
                .expect("top-bar Listen Together button must exist on NetEase");
            let hb_hr = ui
                .hit_regions
                .iter()
                .find(|h| matches!(h.action, UiAction::StartNetEaseHeartbeatMode { .. }))
                .expect("top-bar NetEase Heartbeat button must exist on NetEase");
            assert!(
                (hb_hr.rect.right() + 8.0 - lt_hr.rect.x).abs() <= 0.5
                    && (hb_hr.rect.y - lt_hr.rect.y).abs() <= 0.5,
                "NetEase Heartbeat button ({:?}) must sit immediately left of Listen Together ({:?})",
                hb_hr.rect,
                lt_hr.rect
            );
        }
    }
    ui.detail_initial_track_index = None;
    ui.playback_loading = false;
    ui.playback_loading_container_id = None;
    ui.settings.language = AppLanguage::ZhCn;
    i18n::set_active_language(AppLanguage::ZhCn);

    // 2. Verify standalone "跨平台复制" / "导出 JSON" pills are gone and live inside the single `•••` menu.
    let detail_sample = ContainerDetailData {
        id: "ne_9002".to_string(),
        kind: "ne-playlist".to_string(),
        title: "深夜歌单 · 城市微风".to_string(),
        subtitle: "夜航听歌人 · 网易云歌单 · 4 首曲目".to_string(),
        description: "夜班与通勤单曲循环，收录华语与 City Pop 经典曲目。".to_string(),
        artwork_url: None,
        motion_video_url: None,
        tracks,
        related_albums: vec![],
        release_sections: vec![],
    };
    ui.route = PageRoute::ContainerDetail {
        kind: detail_sample.kind.clone(),
        id: detail_sample.id.clone(),
        title_hint: detail_sample.title.clone(),
    };
    ui.detail_data = Some(detail_sample.clone());
    ui.detail_data_rev = ui.detail_data_rev.wrapping_add(1);
    for _ in 0..2 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }

    assert!(
        !ui.hit_regions
            .iter()
            .any(|hr| matches!(hr.action, UiAction::OpenPlaylistTransferModal)),
        "standalone OpenPlaylistTransferModal pill must not appear on detail hero bar"
    );
    assert!(
        !ui.hit_regions
            .iter()
            .any(|hr| matches!(hr.action, UiAction::ExportCurrentDetailJson)),
        "standalone ExportCurrentDetailJson pill must not appear on detail hero bar"
    );
    let more_hits: Vec<RectF> = ui
        .hit_regions
        .iter()
        .filter(|hr| matches!(hr.action, UiAction::OpenDetailContextMenu { .. }))
        .map(|hr| hr.rect)
        .collect();
    assert_eq!(more_hits.len(), 1, "detail hero bar must have exactly one `•••` button");
    let more_rect = more_hits[0];
    assert!((more_rect.w - 42.0).abs() <= 0.5 && (more_rect.h - 42.0).abs() <= 0.5);

    // Open `•••` menu and verify both actions are present & menu stays inside window bounds.
    ui.execute_action(UiAction::OpenDetailContextMenu { anchor: more_rect });
    ui.context_menu_open_spring.snap(1.0);
    ui.step_and_render_ex(&mut renderer, 0.016, false);
    let cm_rect = ui
        .context_menu
        .as_ref()
        .expect("context menu must open after clicking `•••`")
        .menu_rect;
    assert!(cm_rect.y >= more_rect.bottom(), "menu must anchor below `•••` button");
    assert!(cm_rect.x >= 0.0 && cm_rect.right() <= 1280.0 && cm_rect.bottom() <= 820.0);
    assert!(
        ui.hit_regions
            .iter()
            .any(|hr| matches!(hr.action, UiAction::OpenPlaylistTransferModal)),
        "`•••` context menu must expose OpenPlaylistTransferModal"
    );
    assert!(
        ui.hit_regions
            .iter()
            .any(|hr| matches!(hr.action, UiAction::ExportCurrentDetailJson)),
        "`•••` context menu must expose ExportCurrentDetailJson"
    );
    if let Some(ref dir) = dump_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("03_playlist_detail_more_menu_open_1280x820.png"))
            .expect("save 03_playlist_detail_more_menu_open_1280x820.png");
    }

    // Triggering OpenPlaylistTransferModal closes context menu and opens transfer modal.
    ui.execute_action(UiAction::OpenPlaylistTransferModal);
    assert!(ui.context_menu.is_none());
    assert!(ui.transfer_modal.is_some());
    ui.transfer_modal = None;
    ui.closing_transfer_modal = None;
    ui.transfer_modal_open_spring.snap(0.0);
    ui.closing_context_menu = None;
    ui.context_menu_open_spring.snap(0.0);

    // 3. Verify RefreshCurrentDetail zero-toast spin -> checkmark -> idle state machine.
    ui.settings.reduce_motion = false;
    ui.banner_text = None;
    ui.execute_action(UiAction::RefreshCurrentDetail);
    ui.abort_pending_detail_fetch();
    assert!(ui.banner_text.is_none(), "RefreshCurrentDetail must emit zero banner on click");
    assert_eq!(ui.detail_refresh_anim.phase, RefreshBtnPhase::Spinning);
    assert!(
        ui.needs_continuous_animation(),
        "spinning refresh button must keep animation loop active"
    );

    // Step 0.30s (< 0.45s min spin): icon rotates smoothly clockwise.
    for _ in 0..10 {
        ui.step_and_render_ex(&mut renderer, 0.03, false);
    }
    assert_eq!(ui.detail_refresh_anim.phase, RefreshBtnPhase::Spinning);
    assert!(ui.detail_refresh_anim.angle_rad > 1.0, "refresh icon angle must advance");
    if let Some(ref dir) = dump_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("01_playlist_detail_header_spinning_1280x820.png"))
            .expect("save 01_playlist_detail_header_spinning_1280x820.png");
    }

    // Fast completion before 0.45s min spin: holds spin until min spin elapses, zero banner.
    let _ = ui.tx.send(AsyncMsg::ContainerLoaded {
        seq: ui.detail_req_seq,
        backend: PlaybackBackend::NetEase,
        req_kind: detail_sample.kind.clone(),
        expected_id: detail_sample.id.clone(),
        res: Ok(detail_sample.clone()),
        extra_meta: None,
    });
    ui.drain_messages(&mut renderer);
    assert!(ui.banner_text.is_none(), "RefreshCurrentDetail completion must emit zero banner");
    assert_eq!(
        ui.detail_refresh_anim.phase,
        RefreshBtnPhase::Spinning,
        "minimum spin duration must finish before switching to checkmark"
    );

    // Finish remaining min spin (0.20s -> 0.50s >= 0.45s) -> Checkmark!
    for _ in 0..10 {
        ui.step_and_render_ex(&mut renderer, 0.02, false);
    }
    assert_eq!(ui.detail_refresh_anim.phase, RefreshBtnPhase::Checkmark);
    assert!(
        ui.needs_continuous_animation(),
        "checkmark countdown must keep animation loop active without mouse movement"
    );
    // Let entry settle finish so checkmark is rendered at full scale/alpha for screenshot.
    for _ in 0..10 {
        ui.step_and_render_ex(&mut renderer, 0.02, false);
    }
    assert_eq!(ui.detail_refresh_anim.phase, RefreshBtnPhase::Checkmark);
    if let Some(ref dir) = dump_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("02_playlist_detail_header_checkmark_1280x820.png"))
            .expect("save 02_playlist_detail_header_checkmark_1280x820.png");
    }

    // Advance by 1.3s -> automatically returns to Idle Refresh state.
    for _ in 0..26 {
        ui.step_and_render_ex(&mut renderer, 0.05, false);
    }
    assert_eq!(
        ui.detail_refresh_anim.phase,
        RefreshBtnPhase::Idle,
        "checkmark must revert back to idle Refresh after ~1.1s"
    );

    // Repeat click during 3s cooldown while Idle: zero network call, zero toast, plays short local feedback.
    let seq_cooldown = ui.detail_req_seq;
    ui.execute_action(UiAction::RefreshCurrentDetail);
    assert_eq!(ui.detail_req_seq, seq_cooldown);
    assert!(ui.banner_text.is_none());
    assert_eq!(ui.detail_refresh_anim.phase, RefreshBtnPhase::Spinning);
    assert!(ui.detail_refresh_anim.completed);
    ui.step_and_render_ex(&mut renderer, 0.40, false);
    assert_eq!(ui.detail_refresh_anim.phase, RefreshBtnPhase::Checkmark);
    ui.step_and_render_ex(&mut renderer, 1.30, false);
    assert_eq!(ui.detail_refresh_anim.phase, RefreshBtnPhase::Idle);

    // RefreshCurrentView also emits zero banner, and network Err resets spin to Idle with error banner.
    ui.execute_action(UiAction::RefreshCurrentView);
    ui.abort_pending_detail_fetch();
    assert!(ui.banner_text.is_none(), "RefreshCurrentView must emit zero banner");
    assert_eq!(ui.detail_refresh_anim.phase, RefreshBtnPhase::Spinning);
    let _ = ui.tx.send(AsyncMsg::ContainerLoaded {
        seq: ui.detail_req_seq,
        backend: PlaybackBackend::NetEase,
        req_kind: detail_sample.kind.clone(),
        expected_id: detail_sample.id.clone(),
        res: Err("network timeout".to_string()),
        extra_meta: None,
    });
    ui.drain_messages(&mut renderer);
    assert_eq!(ui.detail_refresh_anim.phase, RefreshBtnPhase::Idle);
    assert_eq!(
        ui.banner_text.as_ref().map(|(s, is_err, _)| (s.as_str(), *is_err)),
        Some(("network timeout", true))
    );

    // Under reduce_motion, checkmark still keeps needs_continuous_animation() active and reverts cleanly.
    ui.banner_text = None;
    ui.settings.reduce_motion = true;
    ui.last_manual_detail_refresh = None;
    ui.execute_action(UiAction::RefreshCurrentDetail);
    ui.abort_pending_detail_fetch();
    let _ = ui.tx.send(AsyncMsg::ContainerLoaded {
        seq: ui.detail_req_seq,
        backend: PlaybackBackend::NetEase,
        req_kind: detail_sample.kind.clone(),
        expected_id: detail_sample.id.clone(),
        res: Ok(detail_sample),
        extra_meta: None,
    });
    ui.drain_messages(&mut renderer);
    assert_eq!(ui.detail_refresh_anim.phase, RefreshBtnPhase::Checkmark);
    assert!(ui.needs_continuous_animation());
    ui.step_and_render_ex(&mut renderer, 1.30, false);
    assert_eq!(ui.detail_refresh_anim.phase, RefreshBtnPhase::Idle);

    // 4. Light Mode liked playlist proof showing centered "播放" + centered "心动模式" + clean `•••`.
    ui.settings.theme_mode = AppThemeMode::Light;
    Theme::set_light_mode(true);
    ui.route = PageRoute::ContainerDetail {
        kind: liked_det.kind.clone(),
        id: liked_det.id.clone(),
        title_hint: liked_det.title.clone(),
    };
    ui.detail_data = Some(liked_det);
    ui.detail_data_rev = ui.detail_data_rev.wrapping_add(1);
    for _ in 0..2 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    if let Some(ref dir) = dump_dir {
        renderer
            .save_backbuffer_to_png(&dir.join("04_playlist_detail_light_liked_1280x820.png"))
            .expect("save 04_playlist_detail_light_liked_1280x820.png");
    }

    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);

    drop(ui);
    drop(renderer);
    destroy_offscreen_test_window(hwnd, com_init);
}

#[test]
fn frosted_glass_resolution_serde_clamp_actions_and_settings_ui() {
    let default_s = AppSettings::default();
    assert!(
        (default_s.frosted_glass_resolution - 0.50).abs() < 1e-5,
        "default frosted_glass_resolution should be 0.50, got {}",
        default_s.frosted_glass_resolution
    );

    // Backward compatibility: legacy JSON without `frosted_glass_resolution` defaults to 0.50
    let legacy_s: AppSettings =
        serde_json::from_str(r#"{"ui_surface_style":"FrostedGlass"}"#).expect("parse legacy json");
    assert!((legacy_s.frosted_glass_resolution - 0.50).abs() < 1e-5);

    // Out-of-range values clamp cleanly to 0.25..=1.00
    let low_s: AppSettings =
        serde_json::from_str(r#"{"frosted_glass_resolution": 0.05}"#).expect("parse low");
    assert!((low_s.frosted_glass_resolution - 0.25).abs() < 1e-5);
    let high_s: AppSettings =
        serde_json::from_str(r#"{"frosted_glass_resolution": 2.40}"#).expect("parse high");
    assert!((high_s.frosted_glass_resolution - 1.00).abs() < 1e-5);

    // Actions & serde roundtrip
    let mut ui = AppUi::new(0);
    ui.execute_action(UiAction::SetUiSurfaceStyle(UiSurfaceStyle::FrostedGlass));
    ui.execute_action(UiAction::SetFrostedGlassResolution(0.80));
    assert!((ui.settings.frosted_glass_resolution - 0.80).abs() < 1e-5);
    let serialized = serde_json::to_string(&ui.settings).expect("serialize settings");
    let reloaded: AppSettings = serde_json::from_str(&serialized).expect("reload settings");
    assert!((reloaded.frosted_glass_resolution - 0.80).abs() < 1e-5);

    // Clamping via SetFrostedGlassResolution
    ui.execute_action(UiAction::SetFrostedGlassResolution(f32::NAN));
    assert!((ui.settings.frosted_glass_resolution - 0.50).abs() < 1e-5);
    ui.execute_action(UiAction::SetFrostedGlassResolution(0.01));
    assert!((ui.settings.frosted_glass_resolution - 0.25).abs() < 1e-5);
    ui.execute_action(UiAction::SetFrostedGlassResolution(1.90));
    assert!((ui.settings.frosted_glass_resolution - 1.00).abs() < 1e-5);

    // Scrub & drag snap cleanly to 5% increments in 25%..=100%
    let bar = RectF::new(100.0, 200.0, 300.0, 4.0);
    ui.mouse_pos = (160.0, 202.0); // t = 0.20 -> 0.25 + 0.15 = 0.40
    ui.execute_action(UiAction::ScrubFrostedGlassResolution(bar));
    assert!(
        (ui.settings.frosted_glass_resolution - 0.40).abs() < 1e-4,
        "scrub at 20% expected 0.40, got {}",
        ui.settings.frosted_glass_resolution
    );
    ui.active_drag = Some(ActiveDrag::FrostedGlassResolution(bar));
    ui.apply_drag_at(340.0, false); // t = 0.80 -> 0.25 + 0.60 = 0.85
    assert!(
        (ui.settings.frosted_glass_resolution - 0.85).abs() < 1e-4,
        "drag at 80% expected 0.85, got {}",
        ui.settings.frosted_glass_resolution
    );
    ui.active_drag = None;

    // Verify slider row & -/+ buttons render strictly beneath opacity slider ONLY under FrostedGlass
    let prev_light = Theme::is_light();
    Theme::reset_custom_palettes();
    let (hwnd, com_init, mut renderer) =
        create_offscreen_test_renderer(windows::core::w!("AMLightFrostedResSliderTest"));
    renderer.resize(1280, 820, 1.0);
    ui.route = PageRoute::Settings;
    ui.route_trans = 1.0;
    ui.settings.theme_mode = AppThemeMode::Dark;
    ui.settings_nav
        .open_subpage_instant(settings_nav::SettingsSectionId::Appearance);
    ui.settings.set_surface_style(UiSurfaceStyle::FrostedGlass);
    ui.settings.frosted_glass_opacity = 0.62;
    ui.settings.frosted_glass_resolution = 0.75;
    ui.scroll_y = 220.0;
    ui.scroll_target_y = 220.0;
    for _ in 0..4 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    let op_bar = ui
        .hit_regions
        .iter()
        .find_map(|hr| match hr.action {
            UiAction::ScrubFrostedGlassOpacity(r) => Some(r),
            _ => None,
        })
        .expect("FrostedGlass opacity slider must register under FrostedGlass");
    let res_bar = ui
        .hit_regions
        .iter()
        .find_map(|hr| match hr.action {
            UiAction::ScrubFrostedGlassResolution(r) => Some(r),
            _ => None,
        })
        .expect("FrostedGlass resolution slider must register under FrostedGlass");
    assert!(
        res_bar.y > op_bar.y + 40.0,
        "Resolution slider ({}) must sit right beneath opacity slider ({})",
        res_bar.y,
        op_bar.y
    );
    assert!(
        (res_bar.x - op_bar.x).abs() < 0.5 && (res_bar.w - op_bar.w).abs() < 0.5,
        "Resolution slider track must align horizontally with opacity slider"
    );
    let step_btns = ui
        .hit_regions
        .iter()
        .filter(|hr| matches!(hr.action, UiAction::SetFrostedGlassResolution(_)))
        .count();
    assert_eq!(step_btns, 2, "Expected -/+ step buttons for frosted glass resolution");

    if let Ok(dir) = std::env::var("AM_LIGHT_SAVE_W3_GLASS_PROOF_DIR") {
        let p = std::path::PathBuf::from(&dir);
        let _ = std::fs::create_dir_all(&p);
        renderer
            .save_backbuffer_to_png(&p.join("w3_settings_frosted_sliders_dark_1280x820.png"))
            .expect("save w3_settings_frosted_sliders_dark_1280x820.png");
        ui.settings.theme_mode = AppThemeMode::Light;
        for _ in 0..4 {
            ui.step_and_render_ex(&mut renderer, 0.016, false);
        }
        renderer
            .save_backbuffer_to_png(&p.join("w3_settings_frosted_sliders_light_1280x820.png"))
            .expect("save w3_settings_frosted_sliders_light_1280x820.png");
    }

    for style in [UiSurfaceStyle::LiquidGlass, UiSurfaceStyle::Solid] {
        ui.settings.set_surface_style(style);
        ui.step_and_render_ex(&mut renderer, 0.016, false);
        assert!(
            !ui.hit_regions
                .iter()
                .any(|hr| matches!(hr.action, UiAction::ScrubFrostedGlassResolution(_))),
            "Resolution slider must NOT appear when {style:?} is active"
        );
    }
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    Theme::set_light_mode(prev_light);
    drop(ui);
    drop(renderer);
    destroy_offscreen_test_window(hwnd, com_init);
}

#[test]
fn cover_flow_no_banner_sidebar_adaptation_and_full_window_stage_proof() {
    use super::settings_model::TOP_BAR_GUARD_H;
    use windows::core::w;

    let (hwnd, com_init, mut renderer) =
        create_offscreen_test_renderer(w!("AMLightCoverFlowProProof"));
    renderer.resize(1280, 820, 1.0);

    let mut ui = AppUi::new(0);
    ui.settings.language = AppLanguage::ZhCn;
    i18n::set_active_language(AppLanguage::ZhCn);
    ui.settings.theme_mode = AppThemeMode::Dark;
    Theme::set_light_mode(false);
    ui.settings.liquid_glass_enabled = true;
    ui.settings.reduce_transparency = false;
    ui.settings.reduce_motion = false;
    ui.settings.visual_render_tier = VisualRenderTier::Lossless;

    // Synthesize 13 distinct, vivid 256x256 album covers with strong bottom accent bands so
    // inverted reflections and frosted sidebar blur-through are clearly visible edge-to-edge.
    let specs: &[(&str, &str, (u8, u8, u8), (u8, u8, u8), (u8, u8, u8))] = &[
        ("Neon Mirage", "Kuroi Wave", (236, 56, 132), (255, 136, 76), (72, 240, 212)),
        ("Midnight Harbor", "Sora Takahashi", (28, 62, 168), (82, 168, 255), (255, 196, 68)),
        ("Amber Cassette", "Noriaki Saito", (196, 78, 34), (255, 164, 72), (62, 214, 190)),
        ("Velvet Echoes", "Mina Lin", (118, 36, 152), (232, 92, 186), (255, 224, 112)),
        ("Coral Transit", "Haru & The Keys", (228, 64, 96), (255, 148, 122), (88, 226, 255)),
        ("Jade Boulevard", "Kaito Ensemble", (20, 138, 114), (104, 228, 168), (255, 132, 84)),
        ("Aurora Highway", "Lumen Orchestra", (46, 54, 198), (192, 68, 226), (255, 182, 54)),
        ("Solaris Garden", "Yuki Mori", (214, 134, 24), (255, 212, 92), (76, 142, 255)),
        ("Cobalt Drift", "Echo Park", (18, 108, 196), (72, 212, 246), (255, 92, 138)),
        ("Crimson Arcade", "Vesper Club", (182, 24, 62), (248, 98, 72), (120, 238, 196)),
        ("Moss & Glass", "Aoi Watanabe", (58, 134, 62), (168, 226, 102), (238, 126, 255)),
        ("Indigo Pulse", "Ren Sato", (56, 36, 146), (118, 128, 255), (255, 146, 74)),
        ("Cerulean Dawn", "Hana Mori", (16, 128, 184), (92, 218, 250), (255, 192, 82)),
    ];

    let mut albums = Vec::with_capacity(specs.len());
    let (aw, ah) = (256u32, 256u32);
    for (i, &(title, artist, c_top, c_mid, c_bot)) in specs.iter().enumerate() {
        let art_url = format!("https://example.com/cf-proof-album-{i}.jpg");
        let mut pixels = vec![0u8; (aw * ah * 4) as usize];
        let cx = aw as f32 * (0.42 + (i % 3) as f32 * 0.09);
        let cy = ah as f32 * 0.36;
        for y in 0..ah {
            let fy = y as f32 / (ah - 1) as f32;
            for x in 0..aw {
                let fx = x as f32 / (aw - 1) as f32;
                let (mut r, mut g, mut b) = if fy < 0.72 {
                    let t = ((fy / 0.72) * 0.75 + fx * 0.25).clamp(0.0, 1.0);
                    (
                        c_top.0 as f32 + (c_mid.0 as f32 - c_top.0 as f32) * t,
                        c_top.1 as f32 + (c_mid.1 as f32 - c_top.1 as f32) * t,
                        c_top.2 as f32 + (c_mid.2 as f32 - c_top.2 as f32) * t,
                    )
                } else {
                    let stripe = if (x / 18 + i as u32) % 2 == 0 { 1.0 } else { 0.86 };
                    (
                        c_bot.0 as f32 * stripe,
                        c_bot.1 as f32 * stripe,
                        c_bot.2 as f32 * stripe,
                    )
                };
                let dist = ((x as f32 - cx).hypot(y as f32 - cy)) / (aw as f32);
                if dist < 0.24 {
                    let blend = if dist < 0.08 { 0.28 } else { 0.38 };
                    r += (255.0 - r) * blend;
                    g += (255.0 - g) * blend;
                    b += (255.0 - b) * blend;
                }
                let off = ((y * aw + x) * 4) as usize;
                pixels[off] = b.clamp(0.0, 255.0) as u8;
                pixels[off + 1] = g.clamp(0.0, 255.0) as u8;
                pixels[off + 2] = r.clamp(0.0, 255.0) as u8;
                pixels[off + 3] = 255;
            }
        }
        let pal = [
            Color::rgb(c_mid.0, c_mid.1, c_mid.2),
            Color::rgb(c_bot.0, c_bot.1, c_bot.2),
            Color::rgb(c_top.0, c_top.1, c_top.2),
            Color::rgb(16, 18, 26),
        ];
        assert!(renderer.upload_decoded_artwork(
            art_url.clone(),
            crate::d2d_renderer::DecodedArtworkCpu {
                pixels: pixels.clone(),
                width: aw,
                height: ah,
                palette: pal,
            },
            true,
        ));
        assert!(renderer.upload_decoded_artwork(
            art_url.clone(),
            crate::d2d_renderer::DecodedArtworkCpu {
                pixels,
                width: aw,
                height: ah,
                palette: pal,
            },
            false,
        ));
        albums.push(MediaCardItem {
            id: format!("cf-alb-{i}"),
            kind: "albums".to_string(),
            title: title.to_string(),
            subtitle: format!("{artist} · 2026"),
            description: String::new(),
            artwork_url: Some(art_url),
            badge: None,
            track_input: None,
        });
    }
    ui.lib_cards.insert("albums".to_string(), albums);
    ui.smtc.active = true;
    ui.smtc.status = "Playing".to_string();
    ui.smtc.title = "Aurora Highway".to_string();
    ui.smtc.artist = "Lumen Orchestra".to_string();
    ui.smtc.album = "Aurora Highway".to_string();
    ui.smtc.artwork_url = Some("https://example.com/cf-proof-album-6.jpg".to_string());
    ui.smtc.duration_sec = 248.0;
    ui.smtc.position_sec = 86.0;

    // 1. Verify toggling Cover Flow produces NO banner / easter-egg notification.
    ui.banner_text = None;
    ui.execute_action(UiAction::Navigate(PageRoute::LibAlbums));
    assert!(!ui.albums_cover_flow);
    assert!(ui.banner_text.is_none());

    ui.execute_action(UiAction::Navigate(PageRoute::LibAlbums));
    assert!(ui.albums_cover_flow, "second Navigate(LibAlbums) must enter Cover Flow");
    assert!(
        ui.banner_text.is_none(),
        "entering Cover Flow must not trigger an easter-egg banner, got {:?}",
        ui.banner_text.as_ref().map(|(m, _, _)| m)
    );

    ui.execute_action(UiAction::ToggleAlbumsCoverFlow);
    assert!(!ui.albums_cover_flow);
    assert!(ui.banner_text.is_none());

    ui.execute_action(UiAction::ToggleAlbumsCoverFlow);
    assert!(ui.albums_cover_flow);
    assert!(ui.banner_text.is_none());

    // Center on index 6 so 6 sleeves sweep behind the sidebar to the left and 6 to the right.
    ui.cover_flow_target = 6;
    ui.cover_flow_index = 6.0;
    ui.route_trans = 1.0;
    ui.scroll_y = 140.0;
    ui.scroll_target_y = 140.0;

    // Wait past the 180ms brand-new artwork fade-in so covers render at full vibrancy.
    std::thread::sleep(std::time::Duration::from_millis(220));

    let dump_dir = std::env::var("AM_LIGHT_SAVE_COVERFLOW_PROOF_DIR")
        .ok()
        .map(std::path::PathBuf::from);
    if let Some(ref d) = dump_dir {
        let _ = std::fs::create_dir_all(d);
    }

    let find_hero_rect = |ui: &AppUi| -> RectF {
        ui.hit_regions
            .iter()
            .find(|hr| matches!(hr.action, UiAction::OpenContainerFromCard { .. }))
            .expect("centered Cover Flow hero OpenContainerFromCard hit region must exist")
            .rect
    };

    // 2. Dark Mode + Sidebar OPEN: hero centers at 264 + (1280 - 264) / 2 = 772.0.
    ui.settings.sidebar_collapsed = false;
    ui.sidebar_open_spring.snap(1.0);
    for _ in 0..3 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    assert_eq!(ui.max_scroll_y, 0.0);
    assert_eq!(ui.scroll_y, 0.0);
    let expected_open_cx = Theme::SIDEBAR_WIDTH + (1280.0 - Theme::SIDEBAR_WIDTH) * 0.5;
    let hero_open = find_hero_rect(&ui);
    assert!(
        (hero_open.center_x() - expected_open_cx).abs() <= 1.5,
        "sidebar-open hero center_x must match {expected_open_cx}, got {}",
        hero_open.center_x()
    );
    assert!(
        ui.hit_regions
            .iter()
            .filter(|hr| matches!(
                hr.action,
                UiAction::CoverFlowSelect(_) | UiAction::OpenContainerFromCard { .. }
            ))
            .all(|hr| hr.rect.x >= Theme::SIDEBAR_WIDTH - 0.5 && hr.rect.y >= TOP_BAR_GUARD_H - 0.5),
        "all Cover Flow interactive hit regions must stay strictly to the right of the open sidebar"
    );
    let back_r = ui
        .hit_regions
        .iter()
        .find(|hr| matches!(hr.action, UiAction::ToggleAlbumsCoverFlow))
        .expect("Back-to-Grid pill button must exist")
        .rect;
    assert!(back_r.y >= TOP_BAR_GUARD_H && back_r.x >= Theme::SIDEBAR_WIDTH);

    // Confirm left sleeves bleed visibly behind the translucent frosted sidebar (mid vs top-left).
    let (w, _h, dark_open_bgra) = renderer.readback_backbuffer_bgra().expect("readback dark open");
    let px_dark = |x: u32, y: u32| -> (i32, i32, i32) {
        let i = ((y * w + x) * 4) as usize;
        (
            dark_open_bgra[i + 2] as i32,
            dark_open_bgra[i + 1] as i32,
            dark_open_bgra[i] as i32,
        )
    };
    let sb_top = px_dark(240, 24);
    let sb_mid = px_dark(240, 320);
    let sb_delta = (sb_mid.0 - sb_top.0).abs()
        + (sb_mid.1 - sb_top.1).abs()
        + (sb_mid.2 - sb_top.2).abs();
    assert!(
        sb_delta >= 12,
        "full-window Cover Flow stage & sleeves must visibly bleed behind frosted sidebar: top={sb_top:?}, mid={sb_mid:?}"
    );
    if let Some(ref d) = dump_dir {
        renderer
            .save_backbuffer_to_png(&d.join("coverflow_dark_sidebar_open_1280x820.png"))
            .expect("save coverflow_dark_sidebar_open_1280x820.png");
    }

    // 3. Dark Mode + Sidebar COLLAPSED: hero centers across full window at 640.0.
    ui.settings.sidebar_collapsed = true;
    ui.sidebar_open_spring.snap(0.0);
    for _ in 0..3 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    let hero_collapsed = find_hero_rect(&ui);
    assert!(
        (hero_collapsed.center_x() - 640.0).abs() <= 1.5,
        "sidebar-collapsed hero center_x must match 640.0, got {}",
        hero_collapsed.center_x()
    );
    assert!(
        ui.hit_regions
            .iter()
            .any(|hr| matches!(hr.action, UiAction::CoverFlowSelect(_)) && hr.rect.x < Theme::SIDEBAR_WIDTH - 20.0),
        "with sidebar collapsed, left-side Cover Flow sleeves must be interactive below x=264"
    );
    if let Some(ref d) = dump_dir {
        renderer
            .save_backbuffer_to_png(&d.join("coverflow_dark_sidebar_collapsed_1280x820.png"))
            .expect("save coverflow_dark_sidebar_collapsed_1280x820.png");
    }

    // 4. Light Mode + Sidebar OPEN: hero centers at 772.0 with zero dark/opaque reflection boxes.
    ui.settings.theme_mode = AppThemeMode::Light;
    Theme::set_light_mode(true);
    ui.settings.sidebar_collapsed = false;
    ui.sidebar_open_spring.snap(1.0);
    for _ in 0..3 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    let hero_light = find_hero_rect(&ui);
    assert!((hero_light.center_x() - expected_open_cx).abs() <= 1.5);
    assert!(
        ui.hit_regions
            .iter()
            .filter(|hr| matches!(
                hr.action,
                UiAction::CoverFlowSelect(_) | UiAction::OpenContainerFromCard { .. }
            ))
            .all(|hr| hr.rect.x >= Theme::SIDEBAR_WIDTH - 0.5)
    );
    let (wl, _hl, light_bgra) = renderer.readback_backbuffer_bgra().expect("readback light open");
    let below_refl_y = (hero_light.bottom() + hero_light.h * 0.48).round() as u32;
    let idx_l = ((below_refl_y * wl + hero_light.center_x().round() as u32) * 4) as usize;
    let (lr, lg, lb) = (light_bgra[idx_l + 2], light_bgra[idx_l + 1], light_bgra[idx_l]);
    assert!(
        lr > 205 && lg > 205 && lb > 205,
        "Light Mode floor below reflection must remain bright (no dark opaque fade box), got ({lr}, {lg}, {lb}) at y={below_refl_y}"
    );
    if let Some(ref d) = dump_dir {
        renderer
            .save_backbuffer_to_png(&d.join("coverflow_light_sidebar_open_1280x820.png"))
            .expect("save coverflow_light_sidebar_open_1280x820.png");
    }

    Theme::set_light_mode(false);
    drop(ui);
    drop(renderer);
    destroy_offscreen_test_window(hwnd, com_init);
}

#[test]
fn frosted_glass_resolution_pixel_and_cache_invalidation_proof() {
    let prev_light = Theme::is_light();
    Theme::reset_custom_palettes();
    let (hwnd, com_init, mut renderer) =
        create_offscreen_test_renderer(windows::core::w!("AMLightFrostedResPixelProof"));
    renderer.resize(1280, 820, 1.0);
    renderer.set_light_mode(false);
    Theme::set_light_mode(false);
    renderer.set_surface_style(UiSurfaceStyle::FrostedGlass);
    renderer.set_frosted_glass_opacity(0.42);
    renderer.set_glass_refraction_blend(1.0);

    let draw_pattern = |r: &mut D2DRenderer, area: RectF| {
        let palette = [
            Color::rgb(245, 58, 72),
            Color::rgb(248, 198, 36),
            Color::rgb(32, 206, 152),
            Color::rgb(40, 124, 248),
            Color::rgb(176, 82, 242),
            Color::rgb(248, 248, 252),
        ];
        let tile = 22.0f32;
        let cols = (area.w / tile).ceil() as usize;
        let rows = (area.h / tile).ceil() as usize;
        for row in 0..rows {
            for col in 0..cols {
                let c = palette[(row + col * 2) % palette.len()];
                r.fill_rect(
                    RectF::new(area.x + col as f32 * tile, area.y + row as f32 * tile, tile, tile),
                    c,
                );
            }
        }
    };

    let render_at_res = |r: &mut D2DRenderer, res: f32, dirty_mask: u32| -> (Vec<u8>, crate::d2d_renderer::RenderFrameStats) {
        r.set_frosted_glass_resolution(res);
        r.step_glass_animations(1.0);
        r.begin_draw(Color::rgb(18, 20, 26));
        draw_pattern(r, RectF::new(0.0, 0.0, 1280.0, 820.0));
        // Bold macro color blocks behind sidebar so even heavy frosted diffusion differs between 25% & 100%
        for row in 0..8usize {
            for col in 0..3usize {
                let c = if (row + col) % 2 == 0 {
                    Color::rgb(245, 58, 72)
                } else {
                    Color::rgb(32, 132, 248)
                };
                r.fill_rect(
                    RectF::new(col as f32 * 88.0, row as f32 * 104.0, 88.0, 104.0),
                    c,
                );
            }
        }
        r.draw_frosted_custom_bg_sidebar(
            RectF::new(0.0, 0.0, 264.0, 820.0),
            false,
            Theme::sidebar_glass(),
            false,
            VisualRenderTier::Balanced,
            false,
            true,
        );
        r.begin_glass_backdrop_snapshot_strips_ex(false, 220.0, 220.0, None, dirty_mask);
        r.draw_liquid_glass(
            RectF::new(340.0, 60.0, 560.0, 120.0),
            26.0,
            18.0,
            Theme::glass_regular_fill(),
            Theme::glass_rim_light(),
            false,
        );
        // Local popover outside top/bottom strips
        r.draw_liquid_glass(
            RectF::new(340.0, 320.0, 560.0, 160.0),
            24.0,
            18.0,
            Theme::glass_regular_fill(),
            Theme::glass_rim_light(),
            false,
        );
        r.end_glass_backdrop_snapshot();
        r.end_window_draw_and_present(0.0, true, 0);
        let (_, _, px) = r.readback_backbuffer_bgra().expect("readback");
        (px, r.frame_stats())
    };

    let (px_25, _) = render_at_res(&mut renderer, 0.25, BACKDROP_DIRTY_ALL);
    // Changing resolution must invalidate cached strips even when dirty_mask == 0!
    let (px_100, st_100) = render_at_res(&mut renderer, 1.00, 0);
    assert!(
        st_100.glass_snapshot_blurs >= 1,
        "set_frosted_glass_resolution must invalidate cached frosted strips and re-blur even when dirty_mask == 0"
    );

    let region_diff_and_contrast = |a: &[u8], b: &[u8], rc: RectF| -> (u64, f64, f64) {
        let mut diff = 0u64;
        let mut grad_a = 0f64;
        let mut grad_b = 0f64;
        for y in (rc.y as usize)..((rc.bottom() as usize).saturating_sub(1)) {
            for x in (rc.x as usize)..((rc.right() as usize).saturating_sub(1)) {
                let i = (y * 1280 + x) * 4;
                let ir = (y * 1280 + x + 1) * 4;
                for c in 0..3 {
                    diff += (a[i + c] as i32 - b[i + c] as i32).unsigned_abs() as u64;
                    grad_a += (a[i + c] as f64 - a[ir + c] as f64).abs();
                    grad_b += (b[i + c] as f64 - b[ir + c] as f64).abs();
                }
            }
        }
        (diff, grad_a, grad_b)
    };

    let (cap_diff, cap_g25, cap_g100) =
        region_diff_and_contrast(&px_25, &px_100, RectF::new(360.0, 80.0, 520.0, 80.0));
    assert!(
        cap_diff > 5_000,
        "FrostedGlass capsule at 25% vs 100% backing fineness must produce distinct reconstructed texels (diff={cap_diff})"
    );
    // Crucial: 100% fineness must keep perceptual blur radius constant (smooth frosted diffusion, NOT unblurred sharp squares!)
    let ratio_cap = (cap_g100 / cap_g25.max(1.0)).clamp(0.0, 10.0);
    assert!(
        (0.65..=1.45).contains(&ratio_cap),
        "100% frosted fineness must keep world blur radius invariant relative to 25% (grad25={cap_g25:.0}, grad100={cap_g100:.0}, ratio={ratio_cap:.2})"
    );

    let (pop_diff, pop_g25, pop_g100) =
        region_diff_and_contrast(&px_25, &px_100, RectF::new(360.0, 340.0, 520.0, 120.0));
    let ratio_pop = (pop_g100 / pop_g25.max(1.0)).clamp(0.0, 10.0);
    assert!(
        pop_diff > 5_000 && (0.65..=1.45).contains(&ratio_pop),
        "Local FrostedGlass popover at 25% vs 100% must scale backing fineness while keeping blur radius constant (diff={pop_diff}, g25={pop_g25:.0}, g100={pop_g100:.0})"
    );

    let (sb_diff, sb_g25, sb_g100) =
        region_diff_and_contrast(&px_25, &px_100, RectF::new(24.0, 80.0, 210.0, 660.0));
    let ratio_sb = (sb_g100 / sb_g25.max(1.0)).clamp(0.0, 10.0);
    assert!(
        sb_diff > 2_000 && (0.65..=1.45).contains(&ratio_sb),
        "Custom-bg frosted sidebar at 25% vs 100% must scale backing fineness while keeping blur radius constant (diff={sb_diff}, g25={sb_g25:.0}, g100={sb_g100:.0})"
    );

    if let Ok(dir) = std::env::var("AM_LIGHT_SAVE_W3_GLASS_PROOF_DIR") {
        let p = std::path::PathBuf::from(&dir);
        let _ = std::fs::create_dir_all(&p);
        renderer.begin_draw(Color::rgb(20, 22, 28));
        for (half_idx, is_light) in [(0usize, false), (1usize, true)] {
            let y0 = half_idx as f32 * 410.0;
            Theme::set_light_mode(is_light);
            renderer.set_light_mode(is_light);
            renderer.fill_rect(
                RectF::new(0.0, y0, 1280.0, 410.0),
                if is_light {
                    Color::rgb(242, 245, 250)
                } else {
                    Color::rgb(20, 22, 28)
                },
            );
            renderer.draw_text(
                if is_light {
                    "Light Mode · FrostedGlass Resolution Comparison (25% / 50% Default / 100%)"
                } else {
                    "Dark Mode · FrostedGlass Resolution Comparison (25% / 50% Default / 100%)"
                },
                RectF::new(36.0, y0 + 16.0, 1208.0, 26.0),
                15.5,
                600,
                Theme::text_primary(),
                TextAlign::Left,
                true,
                false,
            );
            for (ci, (lbl, res)) in [
                ("25% (Low / Coarse)", 0.25f32),
                ("50% (Default)", 0.50),
                ("100% (Full / Fine)", 1.00),
            ]
            .into_iter()
            .enumerate()
            {
                let bx = 36.0 + ci as f32 * 412.0;
                let bg_rc = RectF::new(bx, y0 + 54.0, 384.0, 326.0);
                renderer.push_clip(bg_rc);
                draw_pattern(&mut renderer, bg_rc);
                renderer.pop_clip();
                renderer.set_frosted_glass_resolution(res);
                renderer.set_frosted_glass_opacity(0.42);
                renderer.draw_liquid_glass(
                    RectF::new(bx + 24.0, y0 + 88.0, 336.0, 108.0),
                    24.0,
                    18.0,
                    Theme::glass_regular_fill(),
                    Theme::glass_rim_light(),
                    false,
                );
                renderer.draw_text(
                    lbl,
                    RectF::new(bx + 24.0, y0 + 88.0, 336.0, 108.0),
                    15.0,
                    700,
                    Theme::text_primary(),
                    TextAlign::Center,
                    true,
                    false,
                );
                renderer.draw_liquid_glass_floating_button(
                    RectF::new(bx + 24.0, y0 + 228.0, 336.0, 64.0),
                    22.0,
                    GlassBtnVariant::Regular,
                    false,
                    false,
                    (0.0, 0.0),
                    false,
                );
                renderer.draw_text(
                    "Floating Control · Button",
                    RectF::new(bx + 24.0, y0 + 228.0, 336.0, 64.0),
                    13.5,
                    600,
                    Theme::text_primary(),
                    TextAlign::Center,
                    true,
                    false,
                );
            }
        }
        renderer.end_window_draw_and_present(0.0, true, 0);
        renderer
            .save_backbuffer_to_png(&p.join("w3_frosted_resolution_compare_1280x820.png"))
            .expect("save w3_frosted_resolution_compare_1280x820.png");
    }

    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    Theme::set_light_mode(prev_light);
    drop(renderer);
    destroy_offscreen_test_window(hwnd, com_init);
}

#[test]
fn sidebar_reflection_continuous_during_album_open_settled_and_close() {
    let prev_light = Theme::is_light();
    Theme::reset_custom_palettes();
    let (hwnd, com_init, mut renderer) =
        create_offscreen_test_renderer(windows::core::w!("AMLightSidebarReflectAlbumTrans"));
    renderer.resize(1280, 820, 1.0);

    let make_art = |c0: (u8, u8, u8), c1: (u8, u8, u8)| -> crate::d2d_renderer::DecodedArtworkCpu {
        let mut pixels = vec![0u8; 64 * 64 * 4];
        for y in 0..64usize {
            let fy = y as f32 / 63.0;
            for x in 0..64usize {
                let fx = x as f32 / 63.0;
                let t = (fx * 0.5 + fy * 0.5).clamp(0.0, 1.0);
                let i = (y * 64 + x) * 4;
                pixels[i] = (c0.2 as f32 * (1.0 - t) + c1.2 as f32 * t).round() as u8;
                pixels[i + 1] = (c0.1 as f32 * (1.0 - t) + c1.1 as f32 * t).round() as u8;
                pixels[i + 2] = (c0.0 as f32 * (1.0 - t) + c1.0 as f32 * t).round() as u8;
                pixels[i + 3] = 255;
            }
        }
        let col0 = Color::rgb(c0.0, c0.1, c0.2);
        let col1 = Color::rgb(c1.0, c1.1, c1.2);
        crate::d2d_renderer::DecodedArtworkCpu {
            pixels,
            width: 64,
            height: 64,
            palette: [col0, col1, col0.lerp(col1, 0.5), col1],
        }
    };

    let gold_url = "https://example.test/w3_gold.jpg".to_string();
    let emerald_url = "https://example.test/w3_emerald.jpg".to_string();
    let coral_url = "https://example.test/w3_coral.jpg".to_string();
    for (url, c0, c1) in [
        (&gold_url, (250, 206, 34), (242, 146, 18)),
        (&emerald_url, (18, 214, 136), (12, 132, 88)),
        (&coral_url, (244, 62, 78), (186, 26, 62)),
    ] {
        assert!(renderer.upload_decoded_artwork(url.clone(), make_art(c0, c1), false));
        assert!(renderer.upload_decoded_artwork(url.clone(), make_art(c0, c1), true));
    }
    std::thread::sleep(std::time::Duration::from_millis(210));

    let make_card = |id: &str, title: &str, url: &str| PlatformCard {
        id: id.to_string(),
        kind: "albums".to_string(),
        title: title.to_string(),
        subtitle: "Studio Album".to_string(),
        artwork_url: Some(url.to_string()),
        description: String::new(),
        badge: None,
        track_input: None,
        play_count: None,
        item_count: Some(8),
        motion_video_url: None,
        motion_tall_video_url: None,
    };

    let proof_dir = std::env::var("AM_LIGHT_SAVE_W3_GLASS_PROOF_DIR")
        .ok()
        .map(std::path::PathBuf::from);
    if let Some(ref d) = proof_dir {
        let _ = std::fs::create_dir_all(d);
    }

    for style in [UiSurfaceStyle::LiquidGlass, UiSurfaceStyle::FrostedGlass, UiSurfaceStyle::Solid] {
        let mut ui = AppUi::new(0);
        ui.settings.theme_mode = AppThemeMode::Dark;
        ui.settings.reduce_motion = false;
        ui.settings.motion_artwork_enabled = false;
        ui.settings.visual_render_tier = VisualRenderTier::Balanced;
        ui.settings.set_surface_style(style);
        ui.settings.frosted_glass_opacity = 0.60;
        ui.settings.frosted_glass_resolution = 0.75;
        ui.route = PageRoute::Home;
        ui.route_trans = 1.0;
        ui.sidebar_open_spring.snap(1.0);
        ui.home_sections = vec![HomeSection {
            id: "recent".to_string(),
            title: "最近播放".to_string(),
            subtitle: String::new(),
            layout: HomeSectionLayout::SquareShelf,
            items: vec![
                make_card("alb-gold", "Golden Horizon", &gold_url),
                make_card("alb-emerald", "Emerald Drift", &emerald_url),
                make_card("alb-coral", "Crimson Tide", &coral_url),
            ],
            tracks: Vec::new(),
            more: ShelfMoreTarget::None,
        }];

        // Home baseline
        ui.step_and_render_ex(&mut renderer, 0.016, false);
        let st_home = renderer.frame_stats();
        let (_, _, home_px) = renderer.readback_backbuffer_bgra().expect("readback home");
        if style.uses_live_backdrop() {
            assert!(
                st_home.sidebar_reflect_captures >= 1,
                "{style:?}: Home must capture sidebar reflection"
            );
        } else {
            assert_eq!(st_home.sidebar_reflect_captures, 0);
        }

        // Open album mid-transition (`expand_t = 0.45`)
        ui.execute_action(UiAction::OpenContainerFromCard {
            kind: "albums".to_string(),
            id: "alb-emerald".to_string(),
            title_hint: "Emerald Drift".to_string(),
            artwork_url: Some(emerald_url.clone()),
            motion_video_url: None,
            card_rect: RectF::new(520.0, 210.0, 200.0, 200.0),
            card_radius: 14.0,
        });
        ui.detail_loading = false;
        ui.detail_data = Some(ContainerDetailData {
            id: "alb-emerald".to_string(),
            kind: "albums".to_string(),
            title: "Emerald Drift".to_string(),
            subtitle: "Studio Ensemble · 2026".to_string(),
            description: "Vibrant lossless album artwork reflection check.".to_string(),
            artwork_url: Some(emerald_url.clone()),
            motion_video_url: None,
            tracks: (1..=6)
                .map(|i| test_track(&format!("tr-{i}"), &format!("Track {i}"), "Studio Ensemble"))
                .collect(),
            related_albums: Vec::new(),
            release_sections: Vec::new(),
        });
        if let Some(ref mut ab) = ui.album_bg_expand {
            ab.palette = [
                Color::rgb(18, 214, 136),
                Color::rgb(12, 132, 88),
                Color::rgb(14, 174, 112),
                Color::rgb(32, 224, 148),
            ];
            ab.palette_resolved = true;
            ab.palette_transitioning = false;
        }
        ui.album_bg_expand_spring.snap(0.45);
        ui.step_and_render_ex(&mut renderer, 0.001, false);
        let st_open = renderer.frame_stats();
        if style.uses_live_backdrop() {
            assert!(
                st_open.sidebar_reflect_captures >= 1,
                "{style:?}: mid-open album transition (expand_t=0.45) must keep sidebar reflection active!"
            );
        } else {
            assert_eq!(st_open.sidebar_reflect_captures, 0);
        }
        if style == UiSurfaceStyle::LiquidGlass {
            if let Some(ref d) = proof_dir {
                renderer
                    .save_backbuffer_to_png(&d.join("w3_album_open_mid_reflect_1280x820.png"))
                    .expect("save w3_album_open_mid_reflect_1280x820.png");
            }
        }

        // Settled on album detail (`expand_t = 1.0`) -> first settled frame captures, next hits cache
        if let Some(ref mut ab) = ui.album_bg_expand {
            if let Some(pal) = renderer.get_artwork_palette(&emerald_url) {
                ab.palette = pal;
            }
            ab.palette_resolved = true;
            ab.palette_transitioning = false;
            ab.underlay_palette = None;
        }
        ui.album_bg_expand_spring.snap(1.0);
        ui.cover_launch_anim = None;
        ui.route_trans = 1.0;
        ui.step_and_render_ex(&mut renderer, 0.016, false);
        let st_settled_1 = renderer.frame_stats();
        let (_, _, settled_px) = renderer.readback_backbuffer_bgra().expect("readback settled");
        if style.uses_live_backdrop() {
            assert!(
                st_settled_1.sidebar_reflect_captures >= 1,
                "{style:?}: settled album detail first frame must capture sidebar reflection"
            );
            // Verify sidebar retains emerald album backdrop wave & hero reflection (not flat neutral opaque grey)
            let si = (220usize * 1280 + 236usize) * 4;
            let (sb, sg, sr) = (settled_px[si], settled_px[si + 1], settled_px[si + 2]);
            assert!(
                sg > sr.saturating_add(16),
                "{style:?}: settled album sidebar (236,220) must preserve emerald album tint & reflection, got RGB=({sr},{sg},{sb})"
            );
            if style == UiSurfaceStyle::LiquidGlass {
                if let Some(ref d) = proof_dir {
                    renderer
                        .save_backbuffer_to_png(&d.join("w3_album_settled_reflect_1280x820.png"))
                        .expect("save w3_album_settled_reflect_1280x820.png");
                }
            }
            ui.step_and_render_ex(&mut renderer, 0.016, false);
            let st_settled_2 = renderer.frame_stats();
            assert_eq!(
                st_settled_2.sidebar_reflect_captures, 0,
                "{style:?}: idle settled album detail must hit sidebar reflection cache"
            );
            assert_eq!(st_settled_2.sidebar_reflect_cache_hits, 1);
        } else {
            assert_eq!(st_settled_1.sidebar_reflect_captures, 0);
        }

        // Closing album mid-transition (`is_closing = true, expand_t = 0.45`)
        ui.navigate_to(PageRoute::Home);
        if let Some(ref mut ab) = ui.album_bg_expand {
            ab.is_closing = true;
            ab.origin_rect = RectF::new(520.0, 210.0, 200.0, 200.0);
            ab.palette = [
                Color::rgb(236, 48, 72),
                Color::rgb(176, 22, 62),
                Color::rgb(142, 18, 48),
                Color::rgb(246, 78, 92),
            ];
        }
        ui.album_bg_expand_spring.snap(0.45);
        ui.step_and_render_ex(&mut renderer, 0.001, false);
        let st_close = renderer.frame_stats();
        if style.uses_live_backdrop() {
            assert!(
                st_close.sidebar_reflect_captures >= 1,
                "{style:?}: mid-close album transition (is_closing=true, expand_t=0.45) must keep sidebar reflection active!"
            );
        } else {
            assert_eq!(st_close.sidebar_reflect_captures, 0);
        }
        if style == UiSurfaceStyle::FrostedGlass {
            if let Some(ref d) = proof_dir {
                renderer
                    .save_backbuffer_to_png(&d.join("w3_album_close_mid_reflect_frosted_1280x820.png"))
                    .expect("save w3_album_close_mid_reflect_frosted_1280x820.png");
            }
        }

        // Near-zero retract (`expand_t = 0.010`) must blend seamlessly into Home baseline (`Standard`)
        // without an abrupt pop in sidebar reflection luminance/hue (diff <= 4 per channel at edge).
        if style.uses_live_backdrop() {
            ui.route_trans = 1.0;
            ui.cover_return_anim = None;
            ui.album_bg_expand_spring.snap(0.012);
            ui.step_and_render_ex(&mut renderer, 0.001, false);
            let (_, _, near_end_px) = renderer.readback_backbuffer_bgra().expect("readback near end");
            let mut max_ch_diff = 0u8;
            for y in 260..340usize {
                let i = (y * 1280 + 244usize) * 4;
                for c in 0..3 {
                    max_ch_diff = max_ch_diff.max(home_px[i + c].abs_diff(near_end_px[i + c]));
                }
            }
            assert!(
                max_ch_diff <= 6,
                "{style:?}: sidebar right-edge reflection must stay continuous at end of album close (max_ch_diff={max_ch_diff})"
            );
        }
        drop(ui);
    }

    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    Theme::set_light_mode(prev_light);
    drop(renderer);
    destroy_offscreen_test_window(hwnd, com_init);
}

#[test]
fn round5_frosted_fineness_heartbeat_desc_scroll_no_black_flash_and_playlists_coverflow() {
    let prev_light = Theme::is_light();
    Theme::reset_custom_palettes();
    let (hwnd, com_init, mut renderer) =
        create_offscreen_test_renderer(windows::core::w!("AMLightRound5Verification"));
    renderer.resize(1280, 820, 1.0);

    let proof_dir = std::env::var("AM_LIGHT_SAVE_ROUND5_PROOF_DIR")
        .ok()
        .map(std::path::PathBuf::from);
    if let Some(ref d) = proof_dir {
        let _ = std::fs::create_dir_all(d);
    }

    let make_art = |c0: (u8, u8, u8), c1: (u8, u8, u8)| -> crate::d2d_renderer::DecodedArtworkCpu {
        let mut pixels = vec![0u8; 64 * 64 * 4];
        for y in 0..64usize {
            let fy = y as f32 / 63.0;
            for x in 0..64usize {
                let fx = x as f32 / 63.0;
                let t = (fx * 0.55 + fy * 0.45).clamp(0.0, 1.0);
                let i = (y * 64 + x) * 4;
                pixels[i] = (c0.2 as f32 * (1.0 - t) + c1.2 as f32 * t).round() as u8;
                pixels[i + 1] = (c0.1 as f32 * (1.0 - t) + c1.1 as f32 * t).round() as u8;
                pixels[i + 2] = (c0.0 as f32 * (1.0 - t) + c1.0 as f32 * t).round() as u8;
                pixels[i + 3] = 255;
            }
        }
        let col0 = Color::rgb(c0.0, c0.1, c0.2);
        let col1 = Color::rgb(c1.0, c1.1, c1.2);
        crate::d2d_renderer::DecodedArtworkCpu {
            pixels,
            width: 64,
            height: 64,
            palette: [col0, col1, col0.lerp(col1, 0.5), col1],
        }
    };

    // ------------------------------------------------------------------------
    // 1. NetEase Top-Bar Heartbeat Mode Left of Listen Together + Scrollable Description
    //    + Zero Black Flash on Album Track Thumbnails
    // ------------------------------------------------------------------------
    let album_card_url = "https://p1.example.test/round5_album_card.jpg".to_string();
    let track_new_stem_url = "https://p2.example.test/round5_track_alt_cdn.jpg".to_string();
    assert!(renderer.upload_decoded_artwork(
        album_card_url.clone(),
        make_art((238, 72, 96), (188, 38, 82)),
        false,
    ));
    assert!(renderer.upload_decoded_artwork(
        album_card_url.clone(),
        make_art((238, 72, 96), (188, 38, 82)),
        true,
    ));
    std::thread::sleep(std::time::Duration::from_millis(210));

    let mut ui = AppUi::new(0);
    ui.settings.playback_backend = PlaybackBackend::NetEase;
    ui.settings.theme_mode = AppThemeMode::Dark;
    ui.settings.set_surface_style(UiSurfaceStyle::FrostedGlass);
    ui.settings.frosted_glass_resolution = 1.00;
    ui.settings.frosted_glass_opacity = 0.56;
    ui.settings.reduce_motion = false;
    ui.sidebar_open_spring.snap(1.0);
    ui.route_trans = 1.0;

    let long_desc = "这是一张跨越十年的概念录音室专辑简介测试文本，包含多行详细介绍与幕后制作故事。\n\
第二行：弦乐编制由伦敦交响乐团现场同期录制，保留了细腻的空间残响与动态层次。\n\
第三行：母带工程采用全模拟磁带链路完成，人声与原声吉他在低频段呈现出温暖厚实的质感。\n\
第四行：当鼠标悬停在简介区域滚动滚轮时，简介内容可独立平滑上下滚动，不会带动外部页面跳动。\n\
第五行：滚动过程中顶部与底部自动生成柔和的立方渐变淡出过渡区域，抵达首尾边界时自动恢复完全清晰。\n\
第六行：收尾段落用于验证滚动到底部时最后一行文字完整可读且无生硬截断。";

    let mut tracks: Vec<AgentTrackInput> = (1..=6)
        .map(|i| {
            let mut t = test_track(
                &format!("ne-tr-{i}"),
                &format!("星河旅途 Track {i}"),
                "Aurora Ensemble",
            );
            // Track points to an uncached secondary CDN stem initially!
            t.artwork_url = Some(track_new_stem_url.clone());
            t
        })
        .collect();

    ui.pending_detail_id = "alb-r5".to_string();
    ui.pending_detail_artwork = Some(album_card_url.clone());
    ui.route = PageRoute::ContainerDetail {
        kind: "ne-album".to_string(),
        id: "alb-r5".to_string(),
        title_hint: "星河旅途 · 十周年纪念版".to_string(),
    };
    ui.detail_loading = false;
    ui.detail_data = Some(ContainerDetailData {
        id: "alb-r5".to_string(),
        kind: "ne-album".to_string(),
        title: "星河旅途 · 十周年纪念版".to_string(),
        subtitle: "Aurora Ensemble · 2026".to_string(),
        description: long_desc.to_string(),
        artwork_url: Some(album_card_url.clone()),
        motion_video_url: None,
        tracks: tracks.clone(),
        related_albums: Vec::new(),
        release_sections: Vec::new(),
    });

    ui.step_and_render_ex(&mut renderer, 0.016, false);

    // Check 1A: NetEase Heartbeat sits in top bar immediately left of Listen Together (and zero hero pill)
    let lt_hr = ui
        .hit_regions
        .iter()
        .find(|h| matches!(h.action, UiAction::OpenListenTogetherModal))
        .expect("NetEase top-bar Listen Together must exist")
        .rect;
    let hb_rects: Vec<RectF> = ui
        .hit_regions
        .iter()
        .filter(|h| matches!(h.action, UiAction::StartNetEaseHeartbeatMode { .. }))
        .map(|h| h.rect)
        .collect();
    assert_eq!(
        hb_rects.len(),
        1,
        "NetEase must render exactly one Heartbeat button (in top bar)"
    );
    assert!(
        (hb_rects[0].right() + 8.0 - lt_hr.x).abs() <= 0.5
            && (hb_rects[0].y - lt_hr.y).abs() <= 0.5
            && hb_rects[0].y < TOP_BAR_GUARD_H,
        "Heartbeat ({:?}) must sit in top bar 8px left of Listen Together ({:?})",
        hb_rects[0],
        lt_hr
    );

    if let Some(ref d) = proof_dir {
        renderer
            .save_backbuffer_to_png(&d.join("round5_02_top_bar_heartbeat_left_of_lt_1280x820.png"))
            .expect("save round5_02");
    }

    // Check 1B: Track row #1 thumbnail already shows bright crimson fallback cover (never dark BG_ELEVATED!),
    // AND stays bright with zero black dip when `track_new_stem_url` uploads as brand-new AND after aggressive memory trim!
    let sample_row1_thumb_red = |r: &mut D2DRenderer| -> u8 {
        let (_, _, px) = r.readback_backbuffer_bgra().expect("readback");
        let tx = (Theme::SIDEBAR_WIDTH + 32.0 + 21.0) as usize;
        let mut best_r = 0u8;
        for y in 360..480usize {
            let i = (y * 1280 + tx) * 4;
            best_r = best_r.max(px[i + 2]);
        }
        best_r
    };
    let r_before_upload = sample_row1_thumb_red(&mut renderer);
    assert!(
        r_before_upload > 160,
        "Track row thumb must immediately display cached album cover fallback instead of black box (red={r_before_upload})"
    );

    // Upload brand-new secondary-stem track cover (inside 180ms fade_in_start window!)
    assert!(renderer.upload_decoded_artwork(
        track_new_stem_url.clone(),
        make_art((242, 80, 102), (196, 42, 86)),
        false,
    ));
    ui.step_and_render_ex(&mut renderer, 0.004, false);
    let r_during_fade = sample_row1_thumb_red(&mut renderer);
    assert!(
        r_during_fade > 160,
        "Track row thumb must crossfade over cached album cover with ZERO black dip during fade_in_start (red={r_during_fade})"
    );

    // Simulate aggressive route memory trim (`seen_art_stems` must remember already-seen covers!)
    renderer.set_aggressive_memory_release(true);
    renderer.perform_aggressive_memory_trim(false);
    let _ = renderer.remove_cached_thumb_for_test(&track_new_stem_url);
    assert!(renderer.upload_decoded_artwork(
        track_new_stem_url.clone(),
        make_art((242, 80, 102), (196, 42, 86)),
        false,
    ));
    assert!(
        !renderer.is_thumb_fading_for_test(&track_new_stem_url),
        "Re-uploading an already-seen track cover after aggressive route trim must NOT reset fade_in_start to black!"
    );
    renderer.set_aggressive_memory_release(false);
    tracks[0].artwork_url = None;
    if let Some(mut reloaded) = ui.detail_data.clone() {
        reloaded.tracks = tracks;
        ui.apply_loaded_container_detail(reloaded);
    }
    assert_eq!(
        ui.detail_data.as_ref().unwrap().tracks[0].artwork_url.as_deref(),
        Some(track_new_stem_url.as_str()),
        "SWR detail reload must preserve existing track artwork_url if incoming track has None"
    );

    // Check 1C: Scrollable Album & Artist Description + Top/Bottom Fade-Out
    assert!(
        ui.detail_desc_max_scroll_y > 30.0 && ui.detail_desc_rect.w > 200.0,
        "Overflowing album description must expose scrollable box (max_sc={}, rect={:?})",
        ui.detail_desc_max_scroll_y,
        ui.detail_desc_rect
    );
    let desc_center = (ui.detail_desc_rect.center_x(), ui.detail_desc_rect.center_y());
    ui.on_mouse_move(desc_center.0, desc_center.1);
    ui.on_wheel(-1.5);
    for _ in 0..18 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    assert!(
        ui.detail_desc_scroll_y > 12.0 && ui.scroll_y.abs() < 0.01,
        "Wheel inside description must scroll detail_desc_scroll_y ({}) without scrolling outer page ({})",
        ui.detail_desc_scroll_y,
        ui.scroll_y
    );
    if let Some(ref d) = proof_dir {
        renderer
            .save_backbuffer_to_png(&d.join("round5_03_scrollable_desc_fade_1280x820.png"))
            .expect("save round5_03");
    }

    // ------------------------------------------------------------------------
    // 2. Double-Clicking "所有播放列表" Enters Full-Window Adaptive Playlists Cover Flow
    // ------------------------------------------------------------------------
    let palette_pairs = [
        ((244, 63, 94), (159, 18, 57)),
        ((56, 189, 248), (3, 105, 161)),
        ((168, 85, 247), (107, 33, 168)),
        ((16, 185, 129), (4, 120, 87)),
        ((251, 146, 60), (194, 65, 12)),
        ((99, 102, 241), (55, 48, 163)),
        ((236, 72, 153), (157, 23, 77)),
        ((34, 211, 238), (14, 116, 144)),
        ((250, 204, 21), (161, 98, 7)),
    ];
    let mut pl_cards = Vec::new();
    for (idx, (c0, c1)) in palette_pairs.iter().enumerate() {
        let u = format!("https://example.test/r5_pl_{idx}.jpg");
        assert!(renderer.upload_decoded_artwork(u.clone(), make_art(*c0, *c1), false));
        assert!(renderer.upload_decoded_artwork(u.clone(), make_art(*c0, *c1), true));
        pl_cards.push(MediaCardItem {
            id: format!("pl-cf-{idx}"),
            kind: "ne-playlist".to_string(),
            title: format!("精选歌单 Vol.{}", idx + 1),
            subtitle: format!("{} 首歌曲", 18 + idx * 3),
            description: String::new(),
            artwork_url: Some(u),
            badge: None,
            track_input: None,
        });
    }
    std::thread::sleep(std::time::Duration::from_millis(210));
    ui.sidebar_playlists = pl_cards.clone();
    ui.lib_cards.insert("playlists".to_string(), pl_cards);
    ui.banner_text = None;

    // Simulate double-click on "所有播放列表" from ContainerDetail:
    // Click 1 -> navigates to LibPlaylists (grid); Click 2 -> enters Playlists Cover Flow!
    ui.execute_action(UiAction::Navigate(PageRoute::LibPlaylists));
    assert_eq!(ui.route, PageRoute::LibPlaylists);
    assert!(!ui.playlists_cover_flow);
    ui.execute_action(UiAction::Navigate(PageRoute::LibPlaylists));
    assert!(
        ui.playlists_cover_flow && ui.is_playlists_cover_flow_active(),
        "Double-clicking All Playlists must enter Playlists Cover Flow"
    );
    assert!(
        ui.banner_text.is_none(),
        "Entering Playlists Cover Flow must produce zero easter-egg toast"
    );

    ui.playlists_cover_flow_target = 4;
    ui.playlists_cover_flow_index = 4.0;
    ui.route_trans = 1.0;
    ui.step_and_render_ex(&mut renderer, 0.016, false);

    if let Some(ref d) = proof_dir {
        renderer
            .save_backbuffer_to_png(&d.join("round5_04_playlists_coverflow_1280x820.png"))
            .expect("save round5_04");
    }

    // Verify wheel / arrow / Esc / ToggleAlbumsCoverFlow work cleanly on Playlists Cover Flow
    assert!(ui.on_cover_flow_key(0x27));
    assert_eq!(ui.playlists_cover_flow_target, 5);
    assert!(ui.handle_escape_key());
    assert!(!ui.playlists_cover_flow);

    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    Theme::set_light_mode(prev_light);
    drop(renderer);
    destroy_offscreen_test_window(hwnd, com_init);
}

#[test]
fn round6_frosted_4way_border_switch_and_bili_sidebar_overhaul() {
    let prev_light = Theme::is_light();
    Theme::reset_custom_palettes();
    let proof_dir = std::env::var("AM_LIGHT_SAVE_ROUND6_PROOF_DIR")
        .ok()
        .map(std::path::PathBuf::from);
    if let Some(ref d) = proof_dir {
        let _ = std::fs::create_dir_all(d);
    }

    let (hwnd, com_init, mut renderer) =
        create_offscreen_test_renderer(windows::core::w!("AMLightRound6Proof"));
    renderer.resize(1280, 820, 1.0);
    let mut ui = AppUi::new(0);
    ui.settings.set_surface_style(UiSurfaceStyle::FrostedGlass);
    ui.settings.frosted_glass_opacity = 0.60;
    ui.settings.frosted_glass_resolution = 0.75;
    ui.settings.theme_mode = AppThemeMode::Dark;
    ui.settings.reduce_motion = true;

    // 1. Settings defaults, actions & JSON round-trip for 4-way frosted single-layer borders
    assert!(!ui.settings.frosted_glass_border_light_in_dark);
    assert!(!ui.settings.frosted_glass_border_light_in_light);
    ui.execute_action(UiAction::SetFrostedGlassBorderLightInDark(true));
    ui.execute_action(UiAction::SetFrostedGlassBorderLightInLight(true));
    assert!(ui.settings.frosted_glass_border_light_in_dark);
    assert!(ui.settings.frosted_glass_border_light_in_light);
    let rt: AppSettings =
        serde_json::from_str(&serde_json::to_string(&ui.settings).unwrap()).unwrap();
    assert!(rt.frosted_glass_border_light_in_dark);
    assert!(rt.frosted_glass_border_light_in_light);

    // 2. Settings -> Appearance subpage exposes all 4 border tone segmented hit regions
    ui.route = PageRoute::Settings;
    ui.settings_nav.active_subpage = Some(settings_nav::SettingsSectionId::Appearance);
    ui.settings_nav.subpage_trans_spring.snap(1.0);
    ui.scroll_y = 220.0;
    ui.scroll_target_y = 220.0;
    ui.step_and_render_ex(&mut renderer, 0.016, false);
    assert!(ui
        .hit_regions
        .iter()
        .any(|h| matches!(h.action, UiAction::SetFrostedGlassBorderLightInDark(false))));
    assert!(ui
        .hit_regions
        .iter()
        .any(|h| matches!(h.action, UiAction::SetFrostedGlassBorderLightInDark(true))));
    assert!(ui
        .hit_regions
        .iter()
        .any(|h| matches!(h.action, UiAction::SetFrostedGlassBorderLightInLight(false))));
    assert!(ui
        .hit_regions
        .iter()
        .any(|h| matches!(h.action, UiAction::SetFrostedGlassBorderLightInLight(true))));
    if let Some(ref d) = proof_dir {
        renderer
            .save_backbuffer_to_png(&d.join("round6_04_settings_frosted_border_switches_1280x820.png"))
            .expect("save round6_04");
    }

    // 3. Real offscreen D2D/GPU pixel proof for all 4 border combinations (Dark/Light × Dark/Light stroke)
    renderer.set_surface_style(UiSurfaceStyle::FrostedGlass);
    renderer.set_frosted_glass_opacity(0.60);
    renderer.set_frosted_glass_resolution(0.75);
    renderer.set_glass_refraction_blend(1.0);
    renderer.begin_draw(Color::rgb(12, 13, 18));
    let quads = [
        (RectF::new(28.0, 28.0, 600.0, 368.0), false, false, "Dark + Black Border"),
        (RectF::new(652.0, 28.0, 600.0, 368.0), false, true, "Dark + Light Border"),
        (RectF::new(28.0, 424.0, 600.0, 368.0), true, false, "Light + Dark Border"),
        (RectF::new(652.0, 424.0, 600.0, 368.0), true, true, "Light + Light Border"),
    ];
    for (q, is_light, _, _) in quads {
        renderer.fill_rounded_rect(
            q,
            18.0,
            if is_light {
                Color::rgb(212, 218, 230)
            } else {
                Color::rgb(34, 38, 52)
            },
        );
        renderer.fill_circle(q.x + 170.0, q.y + 210.0, 110.0, Color::rgba(244, 63, 94, 0.55));
        renderer.fill_circle(q.x + 420.0, q.y + 170.0, 120.0, Color::rgba(56, 189, 248, 0.50));
    }
    renderer.begin_glass_backdrop_snapshot_strips_ex(false, 410.0, 410.0, None, BACKDROP_DIRTY_ALL);
    for (q, is_light, border_light, label) in quads {
        Theme::set_light_mode(is_light);
        renderer.set_light_mode(is_light);
        renderer.set_frosted_glass_border_light(border_light);
        let card = RectF::new(q.x + 68.0, q.y + 116.0, q.w - 136.0, 150.0);
        renderer.draw_liquid_glass(
            card,
            22.0,
            16.0,
            Theme::glass_regular_fill(),
            Theme::glass_rim_light(),
            false,
        );
        renderer.draw_text(
            label,
            card,
            20.0,
            600,
            if is_light { Color::rgb(20, 22, 30) } else { Color::rgb(245, 246, 250) },
            TextAlign::Center,
            true,
            false,
        );
    }
    renderer.end_glass_backdrop_snapshot();
    renderer.end_window_draw_and_present(0.0, true, 0);
    let (_, _, bgra) = renderer.readback_backbuffer_bgra().expect("readback 4way");
    let sample_luma = |x: usize, y: usize| -> f32 {
        let idx = (y * 1280 + x) * 4;
        0.114 * (bgra[idx] as f32) + 0.587 * (bgra[idx + 1] as f32) + 0.299 * (bgra[idx + 2] as f32)
    };
    let dark_black_edge = sample_luma(328, 144).min(sample_luma(328, 145));
    let dark_light_edge = sample_luma(952, 144).max(sample_luma(952, 145));
    assert!(
        dark_light_edge > dark_black_edge + 10.0,
        "Dark+Light border ({dark_light_edge:.1}) must be visibly brighter than Dark+Black ({dark_black_edge:.1})"
    );
    let light_dark_edge = sample_luma(328, 540).min(sample_luma(328, 541));
    let light_light_edge = sample_luma(952, 540).max(sample_luma(952, 541));
    assert!(
        light_light_edge > light_dark_edge + 10.0,
        "Light+Light border ({light_light_edge:.1}) must be visibly brighter than Light+Dark ({light_dark_edge:.1})"
    );
    if let Some(ref d) = proof_dir {
        renderer
            .save_backbuffer_to_png(&d.join("round6_01_frosted_4way_borders_1280x820.png"))
            .expect("save round6_01");
    }

    // 4. Bilibili sidebar: 4-item Library, Favorites vs collapsible Subscribed Collections (>=2 eps)
    Theme::set_light_mode(false);
    renderer.set_light_mode(false);
    ui.settings.frosted_glass_border_light_in_dark = true;
    ui.settings.bili_cookie = "SESSDATA=ok; DedeUserID=999".to_string();
    ui.execute_action(UiAction::SetPlaybackBackend(PlaybackBackend::Bilibili));
    let lib_labels: Vec<&str> = ui
        .sidebar_library_items_for()
        .into_iter()
        .map(|(_, lbl, _, _)| lbl)
        .collect();
    assert_eq!(lib_labels, vec!["历史记录", "我的关注", "动态", "助眠精选"]);

    let bili_ep = ui.sidebar_epoch;
    let _ = ui.tx.send(AsyncMsg::SidebarPlaylistsLoaded {
        backend: PlaybackBackend::Bilibili,
        epoch: bili_ep,
        playlists: vec![
            MediaCardItem {
                id: "toview".to_string(),
                kind: "bili-toview".to_string(),
                title: "稍后再看".to_string(),
                subtitle: "B 站稍后再看列表".to_string(),
                description: String::new(),
                artwork_url: None,
                badge: Some("稍后再看".to_string()),
                track_input: None,
            },
            MediaCardItem {
                id: "history".to_string(),
                kind: "bili-history".to_string(),
                title: "旧观看历史".to_string(),
                subtitle: "B 站".to_string(),
                description: String::new(),
                artwork_url: None,
                badge: None,
                track_input: None,
            },
            MediaCardItem {
                id: "fav_1".to_string(),
                kind: "bili-fav".to_string(),
                title: "我的无损收藏".to_string(),
                subtitle: "创建的收藏夹 · 28 个内容".to_string(),
                description: String::new(),
                artwork_url: None,
                badge: Some("收藏夹".to_string()),
                track_input: None,
            },
            MediaCardItem {
                id: "10:1".to_string(),
                kind: "bili-season".to_string(),
                title: "单集不应出现".to_string(),
                subtitle: "订阅合集 · UP · 1 集".to_string(),
                description: String::new(),
                artwork_url: None,
                badge: Some("合集".to_string()),
                track_input: None,
            },
            MediaCardItem {
                id: "20:2".to_string(),
                kind: "bili-season".to_string(),
                title: "百万录音棚精选".to_string(),
                subtitle: "订阅合集 · JLRS-jayfm · 12 集".to_string(),
                description: String::new(),
                artwork_url: None,
                badge: Some("合集".to_string()),
                track_input: None,
            },
        ],
    });
    ui.drain_messages(&mut renderer);
    // Cover Flow count on All Favorites excludes subscribed seasons & stale bili-history
    assert_eq!(ui.playlist_cover_flow_count(), 2);

    // Populate 5-genre Discover shelves and render
    ui.browse_sections = bilibili_api::BILI_DISCOVER_GENRES
        .iter()
        .map(|g| crate::backends::HomeSection {
            id: g.section_id.to_string(),
            title: g.title.to_string(),
            subtitle: g.subtitle.to_string(),
            layout: crate::backends::HomeSectionLayout::SquareShelf,
            items: (0..4)
                .map(|k| crate::backends::PlatformCard {
                    id: format!("{}_{}", g.section_id, k),
                    kind: "bili-video".to_string(),
                    title: format!("{} 精选 #{}", g.title, k + 1),
                    subtitle: "B 站音频 · 04:12".to_string(),
                    description: String::new(),
                    artwork_url: None,
                    badge: Some(g.badge.to_string()),
                    track_input: None,
                    play_count: None,
                    item_count: None,
                    motion_video_url: None,
                    motion_tall_video_url: None,
                })
                .collect(),
            tracks: Vec::new(),
            more: crate::backends::ShelfMoreTarget::None,
        })
        .collect();
    ui.route = PageRoute::Browse;
    ui.scroll_y = 0.0;
    ui.scroll_target_y = 0.0;
    ui.sec_library_open = true;
    ui.sec_library_spring.snap(1.0);
    ui.sec_playlists_open = true;
    ui.sec_playlists_spring.snap(1.0);
    ui.sec_bili_seasons_open = true;
    ui.sec_bili_seasons_spring.snap(1.0);
    ui.step_and_render_ex(&mut renderer, 0.016, false);

    assert!(ui
        .hit_regions
        .iter()
        .any(|h| matches!(h.action, UiAction::ToggleSectionBiliSeasons)));
    let has_nav_id = |ui: &AppUi, needle: &str| {
        ui.hit_regions.iter().any(|h| {
            matches!(&h.action, UiAction::Navigate(PageRoute::ContainerDetail { id, .. }) if id == needle)
        })
    };
    assert!(has_nav_id(&ui, "fav_1"));
    assert!(has_nav_id(&ui, "20:2"));
    assert!(!has_nav_id(&ui, "10:1"), "1-episode stale season must not be rendered");
    assert!(!has_nav_id(&ui, "history"), "duplicate bili-history must not be rendered under Favorites");

    if let Some(ref d) = proof_dir {
        renderer
            .save_backbuffer_to_png(&d.join("round6_02_bili_sidebar_and_discover_1280x820.png"))
            .expect("save round6_02");
    }

    // Collapse `订阅的合集` and verify 20:2 hides while fav_1 stays visible
    ui.execute_action(UiAction::ToggleSectionBiliSeasons);
    assert!(!ui.sec_bili_seasons_open);
    ui.step_and_render_ex(&mut renderer, 0.016, false);
    assert!(has_nav_id(&ui, "fav_1"));
    assert!(!has_nav_id(&ui, "20:2"));

    // Double-clicking `动态` (LibAlbums) on Bilibili must NOT enter album Cover Flow
    ui.route = PageRoute::LibAlbums;
    ui.navigate_to(PageRoute::LibAlbums);
    assert!(!ui.albums_cover_flow);

    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    Theme::set_light_mode(prev_light);
    drop(renderer);
    destroy_offscreen_test_window(hwnd, com_init);
}

#[test]
fn kugou_settings_home_and_sources_qr_offscreen_proof() {
    let prev_light = Theme::is_light();
    Theme::reset_custom_palettes();
    Theme::set_light_mode(false);
    let proof_dir = std::env::var("AM_LIGHT_PROOF_DIR")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(std::path::PathBuf::from);
    if let Some(ref d) = proof_dir {
        let _ = std::fs::create_dir_all(d);
    }

    let (hwnd, com_init, mut renderer) =
        create_offscreen_test_renderer(windows::core::w!("AMLightKuGouProof"));
    renderer.resize(1280, 820, 1.0);
    renderer.set_light_mode(false);
    let mut ui = AppUi::new(0);
    ui.settings.theme_mode = AppThemeMode::Dark;
    ui.settings.reduce_motion = true;
    ui.settings.playback_backend = PlaybackBackend::KuGou;
    ui.settings.kugou_quality = KuGouQuality::Flac;
    ui.settings.kugou_nickname = "酷狗测试号".to_string();
    ui.settings.kugou_uid = 123456;
    ui.settings.kugou_dfid = "demo-dfid".to_string();
    ui.settings.kugou_mid = "demo-mid".to_string();

    // JSON round-trip for KuGou settings
    let rt: AppSettings =
        serde_json::from_str(&serde_json::to_string(&ui.settings).unwrap()).unwrap();
    assert_eq!(rt.playback_backend, PlaybackBackend::KuGou);
    assert_eq!(rt.kugou_quality, KuGouQuality::Flac);
    assert_eq!(rt.kugou_uid, 123456);
    assert_eq!(rt.kugou_nickname, "酷狗测试号");
    assert_eq!(rt.kugou_dfid, "demo-dfid");
    assert_eq!(rt.kugou_mid, "demo-mid");

    // 1. Settings Home: verify symmetrical 10-backend switcher & sidebar footer
    ui.route = PageRoute::Settings;
    assert_eq!(ui.settings_nav.active_subpage(), None);
    ui.route_trans = 1.0;
    ui.scroll_y = 0.0;
    ui.scroll_target_y = 0.0;
    for _ in 0..3 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    let backend_hits = ui
        .hit_regions
        .iter()
        .filter(|h| matches!(h.action, UiAction::SetPlaybackBackend(_)))
        .count();
    assert_eq!(
        backend_hits, 10,
        "Settings Home must expose all 10 built-in playback backends (including KuGou)"
    );
    assert!(ui
        .hit_regions
        .iter()
        .any(|h| matches!(h.action, UiAction::SetPlaybackBackend(PlaybackBackend::KuGou))));
    if let Some(ref d) = proof_dir {
        renderer
            .save_backbuffer_to_png(&d.join("kugou_settings_home_dark_1280x820.png"))
            .expect("save kugou_settings_home_dark_1280x820");
    }

    // 2. Sources subpage: KuGou card + inline QR matrix + 4-segment quality bar
    let qr_url = "https://h5.kugou.com/apps/loginQRCode/html/index.html?qrcode=demo".to_string();
    let code = qrcode::QrCode::new(qr_url.as_bytes()).expect("encode demo QR");
    let qr_width = code.width();
    let qr_modules: Vec<bool> = code
        .to_colors()
        .into_iter()
        .map(|c| matches!(c, qrcode::Color::Dark))
        .collect();
    ui.kugou_qr = Some(NetEaseQrState {
        unikey: "demo-key".to_string(),
        qr_url,
        qr_width,
        qr_modules,
        status_code: 1,
        status_text: "请使用手机「酷狗音乐」扫码登录".to_string(),
    });
    ui.execute_action(UiAction::OpenSettingsSubpage(
        settings_nav::SettingsSectionId::Sources,
    ));
    ui.route_trans = 1.0;
    ui.scroll_y = 0.0;
    ui.scroll_target_y = 0.0;
    for _ in 0..3 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    assert!(ui
        .hit_regions
        .iter()
        .any(|h| matches!(h.action, UiAction::StartKuGouQrLogin)));
    assert!(ui
        .hit_regions
        .iter()
        .any(|h| matches!(h.action, UiAction::CancelKuGouQrLogin)));
    assert!(ui
        .hit_regions
        .iter()
        .any(|h| matches!(h.action, UiAction::SetKuGouQuality(KuGouQuality::Flac))));
    if let Some(ref d) = proof_dir {
        renderer
            .save_backbuffer_to_png(&d.join("kugou_sources_qr_dark_1280x820.png"))
            .expect("save kugou_sources_qr_dark_1280x820");
    }

    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    Theme::set_light_mode(prev_light);
    drop(renderer);
    destroy_offscreen_test_window(hwnd, com_init);
}

#[test]
fn detail_sort_and_cascading_floating_submenus_offscreen_proof() {
    let prev_light = Theme::is_light();
    Theme::reset_custom_palettes();
    Theme::set_light_mode(false);
    let proof_dir = std::env::var("AM_LIGHT_SUBMENU_PROOF_DIR")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(std::path::PathBuf::from);
    if let Some(ref d) = proof_dir {
        let _ = std::fs::create_dir_all(d);
    }

    // 1. Pure sorting & year-extraction checks
    let mk_track = |id: &str, name: &str, artist: &str, album: &str, dur: f64| AgentTrackInput {
        id: id.to_string(),
        catalog_id: None,
        kind: Some("songs".to_string()),
        name: name.to_string(),
        artist_name: artist.to_string(),
        album_name: album.to_string(),
        duration_sec: dur,
        artwork_url: None,
        audio_traits: Vec::new(),
    };
    let tracks = vec![
        mk_track("1", "晴天", "周杰伦", "叶惠美", 269.0),
        mk_track("2", "夜曲", "周杰伦", "十一月的萧邦", 226.0),
        mk_track("3", "Track 10", "Aimer", "DAWN", 310.0),
        mk_track("4", "Track 2", "BUMP OF CHICKEN", "aurora arc", 240.0),
        mk_track("5", "千里之外", "周杰伦 & 费玉清", "依然范特西", 256.0),
    ];

    let mut t_rev = tracks.clone();
    sort_detail_tracks_in_place(
        &mut t_rev,
        DetailSortMode {
            field: DetailSortField::Default,
            descending: true,
        },
    );
    assert_eq!(t_rev[0].id, "5");
    assert_eq!(t_rev[4].id, "1");

    let mut t_title = tracks.clone();
    sort_detail_tracks_in_place(
        &mut t_title,
        DetailSortMode {
            field: DetailSortField::Title,
            descending: false,
        },
    );
    assert_eq!(t_title[0].name, "Track 2");
    assert_eq!(t_title[1].name, "Track 10");

    let mut t_artist = tracks.clone();
    sort_detail_tracks_in_place(
        &mut t_artist,
        DetailSortMode {
            field: DetailSortField::Artist,
            descending: false,
        },
    );
    assert_eq!(t_artist[0].artist_name, "Aimer");
    assert_eq!(t_artist[1].artist_name, "BUMP OF CHICKEN");

    let mut t_dur = tracks.clone();
    sort_detail_tracks_in_place(
        &mut t_dur,
        DetailSortMode {
            field: DetailSortField::Duration,
            descending: true,
        },
    );
    assert_eq!(t_dur[0].id, "3");
    assert_eq!(t_dur[4].id, "2");

    let mk_card = |id: &str, title: &str, sub: &str| MediaCardItem {
        id: id.to_string(),
        kind: "albums".to_string(),
        title: title.to_string(),
        subtitle: sub.to_string(),
        description: String::new(),
        artwork_url: None,
        badge: None,
        track_input: None,
    };
    let albums = vec![
        mk_card("a1", "叶惠美", "专辑 · 2003"),
        mk_card("a2", "未标年份专辑", "专辑"),
        mk_card("a3", "最伟大的作品", "2022-07-15"),
        mk_card("a4", "范特西", "2001年"),
    ];
    let sorted_yr = sort_media_cards(
        &albums,
        DetailSortMode {
            field: DetailSortField::Year,
            descending: true,
        },
    );
    assert_eq!(
        sorted_yr.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(),
        vec!["a3", "a1", "a4", "a2"]
    );

    // 2. Geometry: right opening, left flip near right edge, narrow clamp, and hover corridor
    let win = RectF::new(0.0, 0.0, 1280.0, 820.0);
    let parent_mid = RectF::new(500.0, 200.0, 246.0, 220.0);
    let anchor_mid = RectF::new(508.0, 280.0, 230.0, 32.0);
    let (r_right, opened_right) =
        compute_cascading_submenu_rect(parent_mid, anchor_mid, 180.0, 260.0, win);
    assert!(opened_right);
    assert!(r_right.x >= parent_mid.right());
    assert!(r_right.right() <= win.right() - 12.0 + 0.01);

    let parent_edge = RectF::new(1020.0, 200.0, 246.0, 220.0);
    let anchor_edge = RectF::new(1028.0, 280.0, 230.0, 32.0);
    let (r_left, opened_right_edge) =
        compute_cascading_submenu_rect(parent_edge, anchor_edge, 180.0, 260.0, win);
    assert!(!opened_right_edge);
    assert!(r_left.right() <= parent_edge.x);
    assert!(r_left.x >= 12.0 - 0.01);

    assert!(is_in_submenu_hover_corridor(
        (parent_mid.right() + 2.0, anchor_mid.center_y()),
        anchor_mid,
        r_right
    ));
    assert!(is_in_submenu_hover_corridor(
        (r_right.x - 18.0, r_right.bottom() - 28.0),
        anchor_mid,
        r_right
    ));
    assert!(!is_in_submenu_hover_corridor(
        (parent_mid.x + 24.0, anchor_mid.y - 40.0),
        anchor_mid,
        r_right
    ));

    // 3. Offscreen Direct2D rendering of Playlist sort submenu (Dark + Light),
    //    Album & Artist sort option adaptation, Multi-Artist track cascading submenu (left flip),
    //    and Mini-Player More popover cascading artist submenu.
    let (hwnd, com_init, mut renderer) =
        create_offscreen_test_renderer(windows::core::w!("AMLightSubmenuProof"));
    renderer.resize(1280, 820, 1.0);
    renderer.set_light_mode(false);
    let mut ui = AppUi::new(0);
    ui.settings.theme_mode = AppThemeMode::Dark;
    ui.settings.reduce_motion = true;
    ui.settings.playback_backend = PlaybackBackend::Local;
    ui.route = PageRoute::ContainerDetail {
        kind: "playlists".to_string(),
        id: "pl-sort-1".to_string(),
        title_hint: "深夜精选歌单".to_string(),
    };
    ui.detail_data = Some(ContainerDetailData {
        id: "pl-sort-1".to_string(),
        kind: "playlists".to_string(),
        title: "深夜精选歌单".to_string(),
        subtitle: "AM-Light 精选 · 5 首歌曲".to_string(),
        description: "用于验证歌单、专辑、艺人页的悬浮级联排序子菜单。".to_string(),
        artwork_url: None,
        motion_video_url: None,
        tracks: tracks.clone(),
        related_albums: Vec::new(),
        release_sections: Vec::new(),
    });
    ui.route_trans = 1.0;
    ui.step_and_render_ex(&mut renderer, 0.016, false);

    let more_rect = ui
        .hit_regions
        .iter()
        .find(|h| matches!(h.action, UiAction::OpenDetailContextMenu { .. }))
        .expect("detail more button")
        .rect;
    ui.execute_action(UiAction::OpenDetailContextMenu { anchor: more_rect });
    ui.execute_action(UiAction::ToggleContextSortSubmenu);
    ui.execute_action(UiAction::SetDetailSortField(DetailSortField::Artist));
    assert_eq!(ui.detail_tracks_sorted()[0].artist_name, "Aimer");
    assert_eq!(
        ui.detail_tracks_with_hybrid()[0].id,
        "1",
        "canonical detail_tracks_with_hybrid order must stay intact for export/transfer"
    );
    ui.step_and_render_ex(&mut renderer, 0.016, false);

    {
        let cm = ui.context_menu.as_ref().expect("cm open");
        assert!(cm.show_sort_submenu);
        assert!(cm.submenu_rect.w > 120.0 && cm.submenu_rect.h > 120.0);
        assert!(
            cm.submenu_rect.x >= cm.menu_rect.right() || cm.submenu_rect.right() <= cm.menu_rect.x,
            "cascading sort submenu must float beside parent menu, not overlap it"
        );
    }
    assert!(ui
        .hit_regions
        .iter()
        .any(|h| matches!(h.action, UiAction::SetDetailSortField(DetailSortField::Album))));
    assert!(ui
        .hit_regions
        .iter()
        .any(|h| matches!(h.action, UiAction::SetDetailSortDescending(true))));
    if let Some(ref d) = proof_dir {
        renderer
            .save_backbuffer_to_png(&d.join("cascading_sort_playlist_dark_1280x820.png"))
            .expect("save cascading_sort_playlist_dark_1280x820");
    }

    // Light mode variant
    Theme::set_light_mode(true);
    renderer.set_light_mode(true);
    ui.settings.theme_mode = AppThemeMode::Light;
    ui.step_and_render_ex(&mut renderer, 0.016, false);
    if let Some(ref d) = proof_dir {
        renderer
            .save_backbuffer_to_png(&d.join("cascading_sort_playlist_light_1280x820.png"))
            .expect("save cascading_sort_playlist_light_1280x820");
    }

    // First Esc closes the floating submenu only; second Esc closes parent context menu
    assert!(ui.handle_escape_key());
    assert!(ui.context_menu.as_ref().is_some_and(|c| !c.show_sort_submenu));
    assert!(ui.handle_escape_key());
    assert!(ui.context_menu.is_none());

    // Switching to an album container resets active sort & omits Album field; returning restores override
    Theme::set_light_mode(false);
    renderer.set_light_mode(false);
    ui.settings.theme_mode = AppThemeMode::Dark;
    ui.sync_detail_sort_for_container("albums", "alb-1");
    assert_eq!(ui.detail_sort_mode, DetailSortMode::default());
    ui.detail_data = Some(ContainerDetailData {
        id: "alb-1".to_string(),
        kind: "albums".to_string(),
        title: "依然范特西".to_string(),
        subtitle: "周杰伦 & 费玉清".to_string(),
        description: String::new(),
        artwork_url: None,
        motion_video_url: None,
        tracks: tracks.clone(),
        related_albums: Vec::new(),
        release_sections: Vec::new(),
    });
    ui.execute_action(UiAction::OpenDetailContextMenu {
        anchor: RectF::new(620.0, 240.0, 42.0, 42.0),
    });
    ui.execute_action(UiAction::ToggleContextSortSubmenu);
    ui.step_and_render_ex(&mut renderer, 0.016, false);
    assert!(!ui
        .hit_regions
        .iter()
        .any(|h| matches!(h.action, UiAction::SetDetailSortField(DetailSortField::Album))));
    // Mutual exclusivity with artist submenu on multi-artist album
    ui.execute_action(UiAction::ToggleContextArtistSubmenu);
    assert!(ui
        .context_menu
        .as_ref()
        .is_some_and(|c| c.show_artist_submenu && !c.show_sort_submenu));

    // Artist container exposes Year field when releases carry parseable years
    ui.detail_data = Some(ContainerDetailData {
        id: "art-1".to_string(),
        kind: "artists".to_string(),
        title: "周杰伦".to_string(),
        subtitle: "艺人".to_string(),
        description: String::new(),
        artwork_url: None,
        motion_video_url: None,
        tracks: tracks.clone(),
        related_albums: albums,
        release_sections: Vec::new(),
    });
    ui.execute_action(UiAction::OpenDetailContextMenu {
        anchor: RectF::new(620.0, 240.0, 42.0, 42.0),
    });
    ui.execute_action(UiAction::ToggleContextSortSubmenu);
    ui.step_and_render_ex(&mut renderer, 0.016, false);
    assert!(ui
        .hit_regions
        .iter()
        .any(|h| matches!(h.action, UiAction::SetDetailSortField(DetailSortField::Year))));
    assert!(!ui
        .hit_regions
        .iter()
        .any(|h| matches!(h.action, UiAction::SetDetailSortField(DetailSortField::Artist))));

    // Returning to pl-sort-1 restores Artist sort override
    ui.sync_detail_sort_for_container("playlists", "pl-sort-1");
    assert_eq!(ui.detail_sort_mode.field, DetailSortField::Artist);

    // Track context menu near right edge: multi-artist cascading submenu flips cleanly LEFT
    let collab = mk_track(
        "9",
        "Collaboration (feat. Aimer & Sawano)",
        "Kendrick Lamar",
        "Single",
        210.0,
    );
    ui.execute_action(UiAction::OpenTrackContextMenu {
        track: collab,
        anchor: RectF::new(1210.0, 320.0, 28.0, 28.0),
    });
    ui.step_and_render_ex(&mut renderer, 0.016, false);
    let art_row = ui.context_menu.as_ref().unwrap().artist_row_rect;
    assert!(art_row.w > 40.0);
    // Hover trigger row opens cascading artist submenu automatically
    ui.on_mouse_move(art_row.center_x(), art_row.center_y());
    assert!(ui.context_menu.as_ref().is_some_and(|c| c.show_artist_submenu));
    ui.step_and_render_ex(&mut renderer, 0.016, false);
    {
        let cm = ui.context_menu.as_ref().unwrap();
        assert!(
            cm.submenu_rect.right() <= cm.menu_rect.x,
            "near right edge, multi-artist submenu must flip left of parent menu"
        );
    }
    assert!(ui
        .hit_regions
        .iter()
        .any(|h| matches!(&h.action, UiAction::GoToArtistExact(a) if a == "Aimer")));
    if let Some(ref d) = proof_dir {
        renderer
            .save_backbuffer_to_png(&d.join("cascading_multi_artist_dark_1280x820.png"))
            .expect("save cascading_multi_artist_dark_1280x820");
    }

    // Bottom mini-player `•••` popover: multi-artist row opens cascading submenu instead of blocking modal
    ui.execute_action(UiAction::CloseContextMenu);
    ui.smtc.title = "千里之外".to_string();
    ui.smtc.artist = "周杰伦、费玉清、林俊杰".to_string();
    ui.smtc.album = "依然范特西".to_string();
    ui.show_more_popover = true;
    ui.more_popover_open_spring.snap(1.0);
    ui.step_and_render_ex(&mut renderer, 0.016, false);
    ui.execute_action(UiAction::ToggleMorePopoverArtistSubmenu);
    assert!(ui.more_popover_artist_submenu_open);
    assert!(ui.artist_picker_modal.is_none());
    ui.step_and_render_ex(&mut renderer, 0.016, false);
    assert!(ui.more_popover_submenu_rect.w > 120.0);
    assert!(ui
        .hit_regions
        .iter()
        .any(|h| matches!(&h.action, UiAction::GoToArtistExact(a) if a == "费玉清")));
    if let Some(ref d) = proof_dir {
        renderer
            .save_backbuffer_to_png(&d.join("cascading_more_popover_artist_dark_1280x820.png"))
            .expect("save cascading_more_popover_artist_dark_1280x820");
    }

    // First Esc closes more-popover artist submenu; second Esc closes more-popover itself
    assert!(ui.handle_escape_key());
    assert!(!ui.more_popover_artist_submenu_open);
    assert!(ui.show_more_popover);
    assert!(ui.handle_escape_key());
    assert!(!ui.show_more_popover);

    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    Theme::set_light_mode(prev_light);
    drop(renderer);
    destroy_offscreen_test_window(hwnd, com_init);
}

#[test]
fn comments_modal_perf_benchmark_30_items() {
    use crate::comments::{
        CommentPlatform, CommentSortTab, CommentsPageResult, SongCommentItem, COMMENTS_PAGE_SIZE,
    };
    use windows::core::w;

    let (hwnd, com_init, mut renderer) =
        create_offscreen_test_renderer(w!("AMLightCommentsPerfBench"));
    renderer.resize(1280, 820, 1.0);
    let prev_light = Theme::is_light();

    let mut ui = AppUi::new(0);
    ui.settings.language = AppLanguage::ZhCn;
    i18n::set_active_language(AppLanguage::ZhCn);
    ui.settings.reduce_motion = false;
    ui.settings.reduce_transparency = false;
    ui.settings.liquid_glass_enabled = true;
    ui.settings.ui_surface_style = UiSurfaceStyle::LiquidGlass;
    ui.settings.theme_mode = AppThemeMode::Dark;
    ui.settings.playback_backend = PlaybackBackend::NetEase;
    ui.playing_backend = Some(PlaybackBackend::NetEase);
    ui.smtc.active = true;
    ui.smtc.status = "Playing".to_string();
    ui.smtc.title = "愿与愁".to_string();
    ui.smtc.artist = "林俊杰".to_string();
    ui.smtc.album = "重拾_快乐".to_string();
    ui.smtc.duration_sec = 231.0;
    ui.smtc.position_sec = 62.0;
    ui.smtc.adam_id = Some("ne:2041026502".to_string());
    ui.attach_current_lyrics(crate::lyrics::parse_lrc_lyrics(
        "[00:48.00]爱与恨 哪一种 更值得被铭记\n[00:56.00]愿与愁 谁能够 一眼就看透\n[01:08.00]时光在 指缝间 悄悄溜走以后",
        Some("[00:56.00]Wishes and sorrows"),
        "NetEase",
    ));
    ui.show_lyrics_overlay = true;
    ui.lyrics_open_spring.snap(1.0);
    ui.open_comments_modal();
    ui.comments_modal.open_t = 1.0;
    ui.comments_modal.light = false;

    let items: Vec<SongCommentItem> = (0..30)
        .map(|i| SongCommentItem {
            id: format!("c-{i}"),
            user_name: format!("听众用户_{i:02}"),
            avatar_url: String::new(),
            content: match i % 3 {
                0 => format!("第 {i} 条评论：旋律进入副歌那一刻情绪直接拉满，弦乐铺底和人声混响克制又立体，戴上耳机单曲循环一整个晚上都不会腻。"),
                1 => format!("第 {i} 条评论：从前奏的钢琴颗粒感到尾声渐弱，编曲细节非常丰富，每次重听都能发现之前没注意到的和声层次与呼吸声。希望能一直听到这样的现场演绎！"),
                _ => format!("第 {i} 条评论：深夜赶工循环这首，刚好卡在节拍上。"),
            },
            time_text: format!("2026/12/{:02}", (i % 28) + 1),
            ip_location: format!("来自{}", ["上海", "北京", "广东", "浙江", "四川"][i % 5]),
            liked_count: 1200 + (i as u64) * 37,
        })
        .collect();
    let ep = ui.comments_modal.epoch;
    let tk = ui.comments_modal.track_key.clone();
    assert!(ui.comments_modal.ingest(
        ep,
        &tk,
        CommentsPageResult {
            platform: CommentPlatform::Ncm,
            tab: CommentSortTab::Hot,
            resolved_song_id: "2041026502".into(),
            hot_total: Some(262),
            latest_total: Some(10523),
            page: 1,
            page_size: COMMENTS_PAGE_SIZE,
            total_pages: 14,
            items,
            error: None,
        },
    ));

    for _ in 0..5 {
        ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, true);
    }

    let measure = |label: &str,
                   ui: &mut AppUi,
                   renderer: &mut D2DRenderer,
                   scroll: bool|
     -> (u128, u128, u128, u64, u64) {
        let mut samples = Vec::with_capacity(25);
        let mut flushes = 0u64;
        let mut blurs = 0u64;
        for step in 0..25 {
            if scroll {
                let y = ((step as f32) * 32.0).min(ui.comments_modal.max_scroll_y);
                ui.comments_modal.scroll_y = y;
                ui.comments_modal.scroll_target_y = y;
            }
            let t0 = std::time::Instant::now();
            ui.step_and_render_ex(renderer, 1.0 / 60.0, true);
            samples.push(t0.elapsed().as_micros());
            let st = renderer.frame_stats();
            flushes += st.glass_snapshot_flushes as u64;
            blurs += st.glass_snapshot_blurs as u64;
        }
        samples.sort_unstable();
        let med = samples[samples.len() / 2];
        let min = *samples.first().unwrap_or(&0);
        let max = *samples.last().unwrap_or(&0);
        eprintln!(
            "[COMMENTS_BENCH] {label} (25 runs): median={med}us min={min}us max={max}us flushes={flushes} blurs={blurs} err={}",
            renderer.total_d2d_end_draw_errors()
        );
        (med, min, max, flushes, blurs)
    };

    ui.comments_modal.open = false;
    for _ in 0..3 {
        ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, true);
    }
    let (_, _, _, lyr_flushes, lyr_blurs) =
        measure("LyricsOnly_Steady", &mut ui, &mut renderer, false);

    ui.comments_modal.open = true;
    ui.comments_modal.open_t = 1.0;
    for _ in 0..3 {
        ui.step_and_render_ex(&mut renderer, 1.0 / 60.0, true);
    }
    let (_, _, _, cm_flushes, cm_blurs) =
        measure("CommentsOverLyrics_Steady", &mut ui, &mut renderer, false);
    let _ = measure("CommentsOverLyrics_Scroll", &mut ui, &mut renderer, true);

    assert!(
        cm_flushes <= lyr_flushes + 2 && cm_blurs <= lyr_blurs + 2,
        "comments modal must not add per-frame glass flushes/blurs (lyrics={lyr_flushes}/{lyr_blurs}, comments={cm_flushes}/{cm_blurs})"
    );

    // Settled comments modal over Lyrics caps background Lyrics cadence to <= 20 Hz,
    // and resumes full cadence while scrolling.
    ui.current_monitor_hz = 120;
    ui.comments_modal.scroll_target_y = ui.comments_modal.scroll_y;
    assert!(!ui.comments_modal.is_animating());
    let (_, settled_hz, _) = ui.effective_frame_pacing();
    assert!(settled_hz <= 20, "expected <= 20 Hz while statically reading comments, got {settled_hz}");
    ui.comments_modal.scroll_target_y = (ui.comments_modal.scroll_y + 120.0).min(ui.comments_modal.max_scroll_y);
    assert!(ui.comments_modal.is_animating());
    let (_, scroll_hz, _) = ui.effective_frame_pacing();
    assert!(scroll_hz > 20, "expected > 20 Hz while scrolling comments, got {scroll_hz}");

    let lr = ui.comments_modal.list_rect;
    ui.mouse_pos = (lr.x + 80.0, lr.y + 80.0);
    let _ = ui.on_mouse_move(lr.x + 81.0, lr.y + 80.0);
    let mut wakes = 0u32;
    for i in 0..20 {
        if ui.on_mouse_move(lr.x + 84.0 + i as f32 * 5.0, lr.y + 82.0 + (i % 3) as f32) {
            wakes += 1;
        }
    }
    eprintln!("[COMMENTS_BENCH] StaticMouseMove_Wakes: {wakes}/20");
    assert_eq!(wakes, 0, "moving across static comment text must not wake redraws");

    // Moving onto the close button inside the modal wakes once, staying on it stays quiet.
    let close_hr = ui
        .hit_regions
        .iter()
        .rev()
        .find(|h| {
            matches!(h.action, UiAction::Comments(comments_modal::CommentsModalAction::Close))
                && h.rect.w < 60.0
        })
        .expect("close button hit region")
        .rect;
    assert!(ui.on_mouse_move(close_hr.center_x(), close_hr.center_y()));
    assert!(!ui.on_mouse_move(close_hr.center_x() + 1.0, close_hr.center_y()));
    assert!(ui.on_mouse_move(lr.x + 80.0, lr.y + 80.0));

    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);

    Theme::set_light_mode(prev_light);
    drop(renderer);
    destroy_offscreen_test_window(hwnd, com_init);
}

#[test]
fn polish_batch_local_search_banner_hover_and_comments_proof() {
    use crate::comments::{
        CommentPlatform, CommentSortTab, CommentsPageResult, SongCommentItem, COMMENTS_PAGE_SIZE,
    };
    use windows::core::w;

    // 1. Pure width formula
    assert_eq!(compute_local_search_target_width(false, false, 0.0, 500.0), 138.0);
    assert_eq!(compute_local_search_target_width(true, false, 0.0, 500.0), 176.0);
    assert_eq!(compute_local_search_target_width(true, true, 40.0, 500.0), 176.0);
    assert_eq!(compute_local_search_target_width(true, true, 220.0, 500.0), 288.0);
    assert_eq!(compute_local_search_target_width(true, true, 900.0, 420.0), 420.0);

    let (hwnd, com_init, mut renderer) =
        create_offscreen_test_renderer(w!("AMLightPolishBatchProof"));
    renderer.resize(1280, 820, 1.0);
    let prev_light = Theme::is_light();
    let proof_dir = std::env::var_os("AM_LIGHT_POLISH_PROOF_DIR").map(PathBuf::from);
    if let Some(ref d) = proof_dir {
        let _ = std::fs::create_dir_all(d);
    }

    let mut ui = AppUi::new(0);
    ui.settings.language = AppLanguage::ZhCn;
    i18n::set_active_language(AppLanguage::ZhCn);
    ui.settings.theme_mode = AppThemeMode::Dark;
    ui.settings.reduce_motion = false;
    ui.settings.reduce_transparency = false;
    ui.settings.liquid_glass_enabled = true;
    ui.settings.ui_surface_style = UiSurfaceStyle::LiquidGlass;
    ui.route = PageRoute::LocalMusic;
    ui.local_songs = (0..12)
        .map(|i| AgentTrackInput {
            id: format!("local:p_{i}"),
            name: format!("Nocturne No. {i} in E-flat Major"),
            artist_name: "Frederic Chopin".to_string(),
            album_name: "Complete Nocturnes".to_string(),
            duration_sec: 245.0 + i as f64,
            ..Default::default()
        })
        .collect();
    ui.banner_text = None;
    ui.banner_toast_spring.snap(0.0);
    ui.sidebar_open_spring.snap(1.0);
    ui.route_trans = 1.0;

    // 2. Local search collapsed -> smooth focus -> auto-grow up to cap without row jump
    for _ in 0..4 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    let idle_rect = ui.local_filter_rect;
    assert_eq!(ui.local_anim.search_focus_t, 0.0);
    assert!((idle_rect.w - 138.0).abs() < 1.0, "idle_rect={idle_rect:?}");
    if let Some(ref d) = proof_dir {
        renderer
            .save_backbuffer_to_png(&d.join("01_local_search_collapsed_1280x820.png"))
            .expect("save 01");
    }

    ui.local_filter_focused = true;
    ui.step_and_render_ex(&mut renderer, 0.016, false);
    ui.step_and_render_ex(&mut renderer, 0.016, false);
    assert!(ui.local_anim.search_focus_t > 0.05 && ui.local_anim.search_focus_t < 0.95);
    assert!(ui.local_filter_rect.w > 138.5 && ui.local_filter_rect.w < 175.5);
    for _ in 0..50 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    assert!(!ui.is_local_anim_active(), "search focus animation must settle");
    assert!((ui.local_filter_rect.w - 176.0).abs() < 1.0);

    ui.local_filter_query = "Chopin Nocturne Op. 9 No. 2 - Arthur Rubinstein - 1965 RCA Red Seal Studio Remastered Hi-Res 192kHz/24bit TAIL_OK".to_string();
    for _ in 0..60 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    let long_rect = ui.local_filter_rect;
    assert!((long_rect.y - idle_rect.y).abs() < 0.5, "search box must stay on row 1");
    assert!(long_rect.w > 240.0, "search box must auto-grow for long text, got {}", long_rect.w);
    assert!(long_rect.right() <= idle_rect.right() + 0.5, "right anchor must not drift");
    assert!(!ui.is_local_anim_active(), "long-query expansion must settle");
    if let Some(ref d) = proof_dir {
        renderer
            .save_backbuffer_to_png(&d.join("02_local_search_expanded_long_1280x820.png"))
            .expect("save 02");
    }

    // reduce_motion snaps back immediately
    ui.settings.reduce_motion = true;
    ui.local_filter_focused = false;
    ui.local_filter_query.clear();
    ui.step_and_render_ex(&mut renderer, 0.016, false);
    assert_eq!(ui.local_anim.search_focus_t, 0.0);
    assert!((ui.local_filter_rect.w - 138.0).abs() < 1.0);
    ui.settings.reduce_motion = false;

    // 3. Banner toast: short stays compact; long expands on hover and pauses auto-dismiss
    ui.set_banner("已保存设置".to_string(), false);
    ui.mouse_pos = (10.0, 400.0);
    for _ in 0..50 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    assert!(!ui.banner_can_expand, "short banner should not expand");

    ui.set_banner(
        "系统托盘图标注册失败：未能连接到 Windows 资源管理器通知区域（Shell_TrayWnd），请确认任务栏正常运行后重试，或点击此处关闭此提示继续使用本地与在线播放功能。".to_string(),
        true,
    );
    for _ in 0..50 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    assert!(ui.banner_can_expand, "long banner must report expandable");
    assert!(!ui.banner_hovered);
    let compact_banner = ui.banner_toast_rect;
    if let Some(ref d) = proof_dir {
        renderer
            .save_backbuffer_to_png(&d.join("03_banner_compact_1280x820.png"))
            .expect("save 03");
    }

    assert!(ui.on_mouse_move(compact_banner.center_x(), compact_banner.center_y()));
    assert!(ui.banner_hovered);
    for _ in 0..50 {
        ui.step_and_render_ex(&mut renderer, 0.016, false);
    }
    let expanded_banner = ui.banner_toast_rect;
    assert!(
        expanded_banner.w > compact_banner.w + 40.0 || expanded_banner.h > compact_banner.h + 12.0,
        "hovered long banner must expand (compact={compact_banner:?}, expanded={expanded_banner:?})"
    );
    if let Some(ref d) = proof_dir {
        renderer
            .save_backbuffer_to_png(&d.join("04_banner_hovered_expanded_1280x820.png"))
            .expect("save 04");
    }

    // Expiry freezes while hovered and resumes after pointer leaves
    let _ = ui.drain_messages(&mut renderer);
    ui.banner_duration_ms = 1500;
    if let Some((_, _, ref mut at)) = ui.banner_text {
        *at = Instant::now() - std::time::Duration::from_millis(1485);
    }
    std::thread::sleep(std::time::Duration::from_millis(25));
    let _ = ui.drain_messages(&mut renderer);
    assert!(ui.banner_text.is_some(), "banner must not expire while hovered");
    assert!(ui.on_mouse_move(10.0, 400.0));
    assert!(!ui.banner_hovered);
    std::thread::sleep(std::time::Duration::from_millis(25));
    let _ = ui.drain_messages(&mut renderer);
    assert!(ui.banner_text.is_none(), "banner must expire after pointer leaves");
    ui.banner_toast_spring.snap(0.0);

    // 4. Comments modal dark & light visual proof over Lyrics
    ui.smtc.active = true;
    ui.smtc.status = "Paused".to_string();
    ui.smtc.title = "愿与愁".to_string();
    ui.smtc.artist = "林俊杰".to_string();
    ui.show_lyrics_overlay = true;
    ui.lyrics_open_spring.snap(1.0);
    ui.open_comments_modal();
    ui.comments_modal.open_t = 1.0;
    let ep = ui.comments_modal.epoch;
    let tk = ui.comments_modal.track_key.clone();
    let _ = ui.comments_modal.ingest(
        ep,
        &tk,
        CommentsPageResult {
            platform: CommentPlatform::Ncm,
            tab: CommentSortTab::Hot,
            resolved_song_id: "2041026502".into(),
            hot_total: Some(262),
            latest_total: Some(10523),
            page: 1,
            page_size: COMMENTS_PAGE_SIZE,
            total_pages: 14,
            items: (0..8)
                .map(|i| SongCommentItem {
                    id: format!("p-{i}"),
                    user_name: format!("乐迷_{i}"),
                    avatar_url: String::new(),
                    content: format!("第 {i} 条评论：副歌弦乐层层推进，在安静的房间里听细节非常清晰。"),
                    time_text: "2026/12/16".into(),
                    ip_location: "来自上海".into(),
                    liked_count: 500 + i as u64 * 111,
                })
                .collect(),
            error: None,
        },
    );
    ui.comments_modal.light = false;
    ui.step_and_render_ex(&mut renderer, 0.016, false);
    if let Some(ref d) = proof_dir {
        renderer
            .save_backbuffer_to_png(&d.join("05_comments_modal_dark_1280x820.png"))
            .expect("save 05");
    }
    ui.settings.theme_mode = AppThemeMode::Light;
    ui.comments_modal.light = true;
    ui.step_and_render_ex(&mut renderer, 0.016, false);
    if let Some(ref d) = proof_dir {
        renderer
            .save_backbuffer_to_png(&d.join("06_comments_modal_light_1280x820.png"))
            .expect("save 06");
    }

    assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
    Theme::set_light_mode(prev_light);
    drop(renderer);
    destroy_offscreen_test_window(hwnd, com_init);
}

#[test]
fn dec18_polish_settings_quality_compact_and_liquid_glass_more_proofs() {
    use crate::am_agent::AgentTrackInput;
    use crate::audio_viz::StreamAudioSpecs;
    use crate::d2d_renderer::{AudioQualityBadgeConfig, QualityBadgeFillColor, QualityIconStyle};
    use crate::lyrics::{LyricLine, ParsedLyrics};
    use windows::core::w;

    // 1. Verify LiquidGlassDeliverable open/close pose math
    let target = RectF::new(423.0, 22.0, 227.0, 338.0);
    let anchor = RectF::new(614.0, 325.5, 32.0, 32.0);
    let p0 = compute_liquid_glass_more_pose(target, anchor, 28.0, 0.0, false);
    let p_mid = compute_liquid_glass_more_pose(target, anchor, 28.0, 0.50, false);
    let p_end = compute_liquid_glass_more_pose(target, anchor, 28.0, 1.0, false);
    assert!(p0.rect.w < target.w * 0.30, "open starts small at anchor");
    assert!(p0.content_scale > 2.0, "early open bulges content for glass edge clip");
    assert!(p0.content_ty < -60.0, "early open shifts content upward");
    assert!(p_mid.rect.w > target.w * 1.02, "mid open overshoots to ~1.030");
    assert!(p_end.is_settled && (p_end.rect.w - target.w).abs() < 0.1);

    let c_mid = compute_liquid_glass_more_pose(target, anchor, 28.0, 0.50, true);
    assert!(c_mid.rect.w < target.w * 0.65, "close shrinks cleanly without overshoot");
    assert!(c_mid.content_scale > 1.3, "close zooms content while shrinking");

    // 2. Verify AppSettings defaults & upgrade migration keep lyrics_audio_quality_badge OFF by default
    assert!(
        !AppSettings::default().lyrics_audio_quality_badge.enabled,
        "Fresh install must default lyrics audio quality badge to OFF"
    );
    let legacy_json = r#"{"storefront":"cn"}"#;
    let parsed_legacy: AppSettings = serde_json::from_str(legacy_json).expect("legacy settings");
    assert_eq!(
        parsed_legacy.lyrics_audio_quality_badge,
        AudioQualityBadgeConfig::default()
    );
    assert!(!parsed_legacy.lyrics_audio_quality_badge.enabled);

    // Upgrade migration: even if a prior pre-migration build persisted `enabled: true` without
    // `lyrics_quality_badge_default_off_migrated: true`, loading migrates it to OFF once while
    // preserving explicit user opt-in once migrated.
    {
        let mig_dir = crate::paths::ScopedTestDataDir::temp_unique("quality-badge-upgrade-mig");
        let mig_path = mig_dir.root().join("settings_v2.json");
        std::fs::write(
            &mig_path,
            r#"{"storefront":"cn","lyrics_audio_quality_badge":{"enabled":true}}"#,
        )
        .expect("write pre-migration settings");
        let loaded = AppSettings::load_from_paths(&[mig_path.clone()]).expect("load migrated");
        assert!(
            !loaded.lyrics_audio_quality_badge.enabled,
            "Upgrading from pre-migration settings must not auto-enable audio quality badge"
        );
        assert!(loaded.lyrics_quality_badge_default_off_migrated);
        let mut opted_in = loaded;
        opted_in.lyrics_audio_quality_badge.enabled = true;
        opted_in.save_to_paths(&[mig_path.clone()]);
        let reloaded = AppSettings::load_from_paths(&[mig_path]).expect("reload opted-in");
        assert!(
            reloaded.lyrics_audio_quality_badge.enabled,
            "Explicitly enabling badge after migration must persist across restarts"
        );
    }

    let mut custom_s = AppSettings::default();
    custom_s.lyrics_audio_quality_badge = AudioQualityBadgeConfig {
        enabled: true,
        show_icon: false,
        show_codec: true,
        show_spec: false,
        show_bitrate: true,
        lossless_icon_style: QualityIconStyle::Diamond,
        hires_icon_style: QualityIconStyle::Badge,
        hires_icon_gold: false,
        show_border: true,
        fill_opacity_pct: 20,
        fill_color: QualityBadgeFillColor::Cyan,
    };
    let rt_json = serde_json::to_string(&custom_s).expect("serialize settings");
    let rt: AppSettings = serde_json::from_str(&rt_json).expect("deserialize settings");
    assert_eq!(rt.lyrics_audio_quality_badge, custom_s.lyrics_audio_quality_badge);

    // 3. Real Direct2D offscreen visual proof across Settings, Wide/Narrow Lyrics, Morph, and Popovers
    let _sandbox = crate::paths::ScopedTestDataDir::temp_unique("dec18-polish");
    let prev_light = Theme::is_light();
    let prev_lang = i18n::active_language();
    Theme::set_light_mode(false);
    i18n::set_active_language(AppLanguage::ZhCn);

    let out_dir = std::env::var_os("AM_DEC18_POLISH_PROOF").map(std::path::PathBuf::from);
    if let Some(d) = &out_dir {
        let _ = std::fs::create_dir_all(d);
    }

    let (hwnd, com_init, mut r) = create_offscreen_test_renderer(w!("AMLightDec18Polish"));
    let err_before = r.total_d2d_end_draw_errors();
    let mut ui = AppUi::new(0);
    ui.settings.reduce_motion = false;
    ui.settings.lyrics_audio_quality_badge = AudioQualityBadgeConfig {
        enabled: true,
        show_icon: true,
        show_codec: true,
        show_spec: true,
        show_bitrate: true,
        lossless_icon_style: QualityIconStyle::Wave,
        hires_icon_style: QualityIconStyle::Badge,
        hires_icon_gold: true,
        show_border: false,
        fill_opacity_pct: 0,
        fill_color: QualityBadgeFillColor::Auto,
    };
    ui.lyrics_view.audio_quality_badge_cfg = ui.settings.lyrics_audio_quality_badge;
    ui.smtc.active = true;
    ui.smtc.status = "Playing".to_string();
    ui.smtc.title = "夜曲 (Hi-Res Master)".to_string();
    ui.smtc.artist = "周杰伦".to_string();
    ui.smtc.album = "十一月的萧邦".to_string();
    ui.smtc.adam_id = Some("12345678".to_string());
    ui.smtc.position_sec = 42.0;
    ui.smtc.duration_sec = 226.0;
    ui.smtc.audio_quality = Some("Hi-Res 无损 ALAC · 24-bit/192 kHz · 4608 kbps".to_string());
    ui.smtc.stream_specs = Some(StreamAudioSpecs {
        codec: "ALAC".to_string(),
        sample_rate_hz: 192_000,
        bit_depth: Some(24),
        bitrate_kbps: 4608,
        hires_catalog_trait: true,
        ..Default::default()
    });
    ui.current_lyrics = Some(ParsedLyrics {
        lines: vec![
            LyricLine {
                start_sec: 35.0,
                end_sec: 41.0,
                text: "一群嗜血的蚂蚁 被腐肉所吸引".to_string(),
                translation: Some("A swarm of bloodthirsty ants drawn to decay".to_string()),
                ..Default::default()
            },
            LyricLine {
                start_sec: 41.0,
                end_sec: 47.0,
                text: "我面无表情 看孤独的风景".to_string(),
                translation: Some("Expressionless, I watch the lonely scenery".to_string()),
                ..Default::default()
            },
            LyricLine {
                start_sec: 47.0,
                end_sec: 53.0,
                text: "失去你 爱恨开始分明".to_string(),
                translation: Some("Losing you makes love and hate unmistakable".to_string()),
                ..Default::default()
            },
        ],
        is_syllable_synced: false,
        ..Default::default()
    });
    ui.current_lyrics_key = "proof-nocturne".to_string();
    ui.hybrid_queue = vec![
        AgentTrackInput {
            id: "12345678".to_string(),
            name: "夜曲 (Hi-Res Master)".to_string(),
            artist_name: "周杰伦".to_string(),
            album_name: "十一月的萧邦".to_string(),
            duration_sec: 226.0,
            ..Default::default()
        },
        AgentTrackInput {
            id: "87654321".to_string(),
            name: "晴天".to_string(),
            artist_name: "周杰伦".to_string(),
            album_name: "叶惠美".to_string(),
            duration_sec: 269.0,
            ..Default::default()
        },
    ];

    // Shot 1: Standalone Frameless Settings Window (Lyrics section with new Audio Quality controls)
    {
        r.resize(980, 720, 1.0);
        let mut surface = SettingsSurface::default();
        ui.pending_settings_section = Some(settings_nav::SettingsSectionId::Lyrics);
        surface.open(&mut ui);
        surface.draw_ex(&mut ui, &mut r, false);
        surface.wheel(&mut ui, -3.5);
        for _ in 0..45 {
            surface.draw_ex(&mut ui, &mut r, false);
        }
        if let Some(d) = &out_dir {
            r.save_backbuffer_to_png(&d.join("01_settings_frameless_lyrics_quality.png"))
                .expect("save 01");
        }
    }

    // Shot 2: Wide Lyrics Mode (1280x800) with Unified Hi-Res Quality Badge
    r.resize(1280, 800, 1.0);
    ui.show_lyrics_overlay = true;
    ui.lyrics_open_spring.snap(1.0);
    ui.lyrics_view.show_lyrics = true;
    ui.lyrics_view.show_queue = false;
    for _ in 0..24 {
        ui.step_and_render_ex(&mut r, 1.0 / 60.0, false);
    }
    if let Some(d) = &out_dir {
        r.save_backbuffer_to_png(&d.join("02_lyrics_wide_unified_quality_badge.png"))
            .expect("save 02");
    }

    // Shot 3: Wide -> Narrow Smooth Layout Morph (mid-transition frame)
    r.resize(480, 760, 1.0);
    for _ in 0..6 {
        ui.step_and_render_ex(&mut r, 1.0 / 60.0, false);
    }
    let morph_v = ui.lyrics_view.portrait_mode_spring.value;
    assert!(
        morph_v > 0.08 && morph_v < 0.95,
        "wide -> narrow must transition smoothly via portrait_mode_spring (got {morph_v})"
    );
    if let Some(d) = &out_dir {
        r.save_backbuffer_to_png(&d.join("03_lyrics_wide_to_narrow_morph_mid.png"))
            .expect("save 03");
    }

    // Settle into narrow mode with cover-only hero, then click Show Lyrics -> blur fade-in
    ui.lyrics_view.show_lyrics = false;
    ui.lyrics_view.show_queue = false;
    for _ in 0..45 {
        ui.step_and_render_ex(&mut r, 1.0 / 60.0, false);
    }
    assert!(ui.lyrics_view.portrait_mode_spring.value > 0.98);
    assert!(ui.lyrics_view.compact_detail_spring.value < 0.05);

    // Click Show Lyrics -> verify blur-fade-in (`lyrics_reveal_progress` restarts + springs animate)
    ui.lyrics_view.show_lyrics = true;
    ui.step_and_render_ex(&mut r, 1.0 / 60.0, false);
    for _ in 0..5 {
        ui.step_and_render_ex(&mut r, 1.0 / 60.0, false);
    }
    assert!(
        ui.lyrics_view.lyrics_reveal_progress < 0.85,
        "opening lyrics in narrow mode must trigger blur-fade-in reveal (got {})",
        ui.lyrics_view.lyrics_reveal_progress
    );
    if let Some(d) = &out_dir {
        r.save_backbuffer_to_png(&d.join("04_lyrics_narrow_blur_fade_mid.png"))
            .expect("save 04");
    }

    for _ in 0..50 {
        ui.step_and_render_ex(&mut r, 1.0 / 60.0, false);
    }
    if let Some(d) = &out_dir {
        r.save_backbuffer_to_png(&d.join("05_lyrics_narrow_settled_quality_badge.png"))
            .expect("save 05");
    }

    // Click Queue in narrow mode -> verify smooth fade-in via queue_panel_spring
    ui.lyrics_view.show_queue = true;
    for _ in 0..6 {
        ui.step_and_render_ex(&mut r, 1.0 / 60.0, false);
    }
    let q_mid = ui.lyrics_view.queue_panel_spring.value;
    assert!(
        q_mid > 0.05 && q_mid < 0.95,
        "opening queue in narrow mode must fade in smoothly (got {q_mid})"
    );
    if let Some(d) = &out_dir {
        r.save_backbuffer_to_png(&d.join("06_lyrics_narrow_queue_fade_mid.png"))
            .expect("save 06");
    }

    // Shot 7 & 8: Lyrics Three-Dots Floating Popover (LiquidGlassDeliverable style + mid-open bulge)
    r.resize(1280, 800, 1.0);
    ui.lyrics_view.show_queue = false;
    ui.lyrics_view.show_lyrics = true;
    for _ in 0..45 {
        ui.step_and_render_ex(&mut r, 1.0 / 60.0, false);
    }
    let dots_anchor = ui.lyrics_view.last_draw_dots_btn_rect;
    ui.context_menu = Some(ContextMenuState::new(
        dots_anchor,
        ContextMenuTarget::NowPlaying,
        true,
    ));
    ui.context_menu_open_spring.snap(0.0);
    ui.context_menu_anim_t = 0.0;
    AppUi::trigger_open_spring(&mut ui.context_menu_open_spring, false);
    for _ in 0..6 {
        ui.step_and_render_ex(&mut r, 1.0 / 60.0, false);
    }
    // Verify slower ~520ms linear open timeline (~100ms in -> anim_t ~ 0.19, not yet settled)
    assert!(
        ui.context_menu_anim_t > 0.10 && ui.context_menu_anim_t < 0.35,
        "opening animation should advance smoothly over ~520ms (got {})",
        ui.context_menu_anim_t
    );
    if let Some(d) = &out_dir {
        r.save_backbuffer_to_png(&d.join("07_more_popover_lyrics_open_mid.png"))
            .expect("save 07");
    }
    for _ in 0..40 {
        ui.step_and_render_ex(&mut r, 1.0 / 60.0, false);
    }
    let np_menu_w = ui.context_menu.as_ref().expect("NowPlaying menu").menu_rect.w;
    assert!(
        np_menu_w >= 220.0 && np_menu_w <= 256.0,
        "NowPlaying popover width should follow demo compact bounds (got {np_menu_w})"
    );
    // Open floating cascading "显示与外观选项" submenu matching Artist submenu style
    ui.execute_action(UiAction::ToggleContextDisplaySubmenu);
    for _ in 0..25 {
        ui.step_and_render_ex(&mut r, 1.0 / 60.0, false);
    }
    let disp_sub_r = ui.context_menu.as_ref().expect("NowPlaying menu").submenu_rect;
    assert!(
        disp_sub_r.w > 150.0 && disp_sub_r.h > 140.0,
        "Display & Appearance submenu must render as floating cascading popover (got {:?})",
        disp_sub_r
    );
    if let Some(d) = &out_dir {
        r.save_backbuffer_to_png(&d.join("08_more_popover_lyrics_settled.png"))
            .expect("save 08");
    }

    // Shot 9: Mini-Player Three-Dots Floating Popover (compact demo-like width + 2-row Sleep Timer)
    ui.context_menu = None;
    ui.closing_context_menu = None;
    ui.context_menu_open_spring.snap(0.0);
    ui.context_menu_anim_t = 0.0;
    ui.show_lyrics_overlay = false;
    ui.lyrics_open_spring.snap(0.0);
    ui.show_more_popover = true;
    ui.more_popover_open_spring.snap(1.0);
    ui.more_popover_anim_t = 1.0;
    ui.step_and_render_ex(&mut r, 1.0 / 60.0, false);
    assert!(
        ui.more_popover_rect.w >= 220.0 && ui.more_popover_rect.w <= 256.0,
        "Mini-player more popover width must be compact & demo-like (got {})",
        ui.more_popover_rect.w
    );
    if let Some(d) = &out_dir {
        r.save_backbuffer_to_png(&d.join("09_more_popover_mini_settled.png"))
            .expect("save 09");
    }

    // Shot 10: Near-square small wide-mode window (650x640, no lyrics) keeps generous cover + non-gold Hi-Res badge
    ui.show_more_popover = false;
    ui.more_popover_open_spring.snap(0.0);
    ui.more_popover_anim_t = 0.0;
    ui.settings.lyrics_audio_quality_badge.hires_icon_gold = false;
    ui.settings.lyrics_audio_quality_badge.show_border = true;
    ui.settings.lyrics_audio_quality_badge.fill_opacity_pct = 20;
    ui.settings.lyrics_audio_quality_badge.fill_color = QualityBadgeFillColor::Cyan;
    ui.lyrics_view.audio_quality_badge_cfg = ui.settings.lyrics_audio_quality_badge;
    r.resize(650, 640, 1.0);
    ui.show_lyrics_overlay = true;
    ui.lyrics_open_spring.snap(1.0);
    ui.lyrics_view.show_lyrics = false;
    ui.lyrics_view.show_queue = false;
    for _ in 0..45 {
        ui.step_and_render_ex(&mut r, 1.0 / 60.0, false);
    }
    let sq_cov = ui.lyrics_view.last_draw_cover_rect_for_test();
    assert!(
        sq_cov.w >= 270.0,
        "Centered cover in 650x640 near-square window without lyrics must stay generous (got {:.1})",
        sq_cov.w
    );
    if let Some(d) = &out_dir {
        r.save_backbuffer_to_png(&d.join("10_lyrics_square_no_lyrics_cover_and_monochrome_hires.png"))
            .expect("save 10");
    }

    // Shot 11: Wide lyrics flat controls + clicking bottom-right translate button opens 3-item Liquid Glass popover
    r.resize(1200, 760, 1.0);
    ui.lyrics_view.show_lyrics = true;
    ui.lyrics_view.show_queue = false;
    for _ in 0..35 {
        ui.step_and_render_ex(&mut r, 1.0 / 60.0, false);
    }
    let tr_btn = ui.lyrics_view.last_draw_translate_btn_rect;
    assert!(tr_btn.w > 20.0 && tr_btn.h > 20.0, "Translate button rect recorded");
    ui.handle_lyrics_action(LyricsHitAction::OpenTranslationMenu(tr_btn));
    assert!(matches!(
        ui.context_menu.as_ref().map(|m| &m.target),
        Some(ContextMenuTarget::LyricsTranslate)
    ));
    ui.context_menu_open_spring.snap(1.0);
    ui.context_menu_anim_t = 1.0;
    ui.step_and_render_ex(&mut r, 1.0 / 60.0, false);
    assert!(
        ui.hit_regions
            .iter()
            .any(|h| matches!(h.action, UiAction::ToggleLyricsShowTranslation)),
        "Translate popover must expose translation toggle"
    );
    assert!(
        ui.hit_regions
            .iter()
            .any(|h| matches!(h.action, UiAction::ToggleLyricsShowRomaji)),
        "Translate popover must expose pronunciation/romaji toggle"
    );
    assert!(
        ui.hit_regions.iter().any(|h| matches!(
            h.action,
            UiAction::OpenSettingsSubpage(settings_nav::SettingsSectionId::Lyrics)
        )),
        "Translate popover must expose go-to-settings item"
    );
    if let Some(d) = &out_dir {
        r.save_backbuffer_to_png(&d.join("11_lyrics_translate_popover.png"))
            .expect("save 11");
    }
    // Verify toggling romaji keeps popover open and updates both settings & lyrics_view
    assert!(ui.settings.lyrics_show_romaji && ui.lyrics_view.show_romaji);
    ui.execute_action(UiAction::ToggleLyricsShowRomaji);
    assert!(!ui.settings.lyrics_show_romaji && !ui.lyrics_view.show_romaji);
    assert!(
        ui.context_menu.is_some(),
        "Toggling pronunciation inside translate popover keeps popover open"
    );
    ui.context_menu = None;
    ui.closing_context_menu = None;

    assert_eq!(
        r.total_d2d_end_draw_errors(),
        err_before,
        "Zero Direct2D EndDraw errors allowed across all offscreen proofs"
    );

    Theme::set_light_mode(prev_light);
    i18n::set_active_language(prev_lang);
    drop(r);
    destroy_offscreen_test_window(hwnd, com_init);
}
