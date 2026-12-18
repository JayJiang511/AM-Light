use super::super::*;

impl AppUi {
    pub(in crate::app_ui) fn handle_action_navigate_back(&mut self) {
        if self.route == PageRoute::Settings
            && self.settings_nav.navigate_root(
                &mut self.scroll_y,
                &mut self.scroll_target_y,
                &mut self.scroll_vel_y,
                self.settings.reduce_motion,
            )
        {
            self.backdrop_fp.valid = false;
            return;
        }
        if let Some(entry) = self.nav_history.pop() {
            let be = self.settings.playback_backend;
            let restored_detail = if let PageRoute::ContainerDetail {
                ref kind,
                ref id,
                ..
            } = entry.route
            {
                let hist_key = Self::detail_cache_key(be, kind, id);
                self.get_detail_history_cache(&hist_key).or_else(|| {
                    if self.settings.page_cache_enabled {
                        self.get_detail_mem_cache_with_meta(kind, id)
                            .map(|(d, m, _)| (d, m))
                    } else {
                        None
                    }
                })
            } else {
                None
            };
            self.cache_current_detail_for_history();
            self.abort_pending_detail_fetch();
            self.detail_req_seq = self.detail_req_seq.wrapping_add(1);
            let leaving_detail = match &self.route {
                PageRoute::ContainerDetail { id, kind, .. } => {
                    Some((id.clone(), kind.clone()))
                }
                _ => None,
            };
            let active_launch = self.cover_launch_anim.take();
            self.cover_return_anim = None;
            if !matches!(&entry.route, PageRoute::ContainerDetail { .. }) {
                let start_expand_t = self.album_bg_expand_spring.value.clamp(0.0, 1.0);
                let mut linked_retract = false;
                let return_target_meta = self.album_bg_expand.as_ref().and_then(|ab| {
                    if ab.origin_from_card
                        && ab.origin_rect.w > 10.0
                        && ab.origin_rect.h > 10.0
                        && leaving_detail
                            .as_ref()
                            .is_some_and(|(lid, _)| lid == &ab.target_id)
                    {
                        Some((
                            ab.target_id.clone(),
                            ab.origin_rect,
                            ab.origin_radius,
                            ab.artwork_url.clone(),
                        ))
                    } else {
                        None
                    }
                });
                if let Some(ref mut ab) = self.album_bg_expand {
                    if !self.settings.reduce_motion && start_expand_t > 0.02 {
                        ab.is_closing = true;
                        ab.underlay_palette = None;
                        ab.palette_transitioning = false;
                        self.album_bg_expand_spring.mass = 1.0;
                        self.album_bg_expand_spring.stiffness = 380.0;
                        self.album_bg_expand_spring.damping = 39.0;
                        self.album_bg_expand_spring.target = 0.0;
                        linked_retract = true;
                    } else {
                        self.album_bg_expand = None;
                        self.album_bg_expand_spring.snap(0.0);
                    }
                }
                // Arm smooth reverse flying cover animation (`detail hero -> origin card`)!
                if !self.settings.reduce_motion {
                    if let (
                        Some((leaving_id, leaving_kind)),
                        Some((target_id, origin_rect, origin_radius, ab_art)),
                    ) = (leaving_detail, return_target_meta)
                    {
                        let sb_w = if self.settings.sidebar_collapsed
                            || self.last_win_w < Theme::SIDEBAR_AUTO_COLLAPSE_WIDTH
                        {
                            0.0
                        } else {
                            Theme::SIDEBAR_WIDTH
                        };
                        let default_hero = RectF::new(sb_w + 32.0, 62.0, 228.0, 228.0);
                        let hero_rect = self
                            .last_detail_hero_rect
                            .filter(|hr| hr.w > 10.0 && hr.h > 10.0)
                            .unwrap_or(default_hero);
                        let is_artist = is_artist_media_kind(&leaving_kind)
                            || (self.last_detail_hero_id == leaving_id
                                && self.last_detail_hero_is_artist)
                            || self
                                .detail_data
                                .as_ref()
                                .is_some_and(|d| d.id == leaving_id && is_artist_media_kind(&d.kind));
                        let hero_rad = if self.last_detail_hero_id == leaving_id
                            && self.last_detail_hero_radius > 0.0
                        {
                            self.last_detail_hero_radius
                        } else if is_artist {
                            hero_rect.w * 0.5
                        } else {
                            14.0
                        };
                        // If Back was pressed while the forward launch was still mid-flight,
                        // seamlessly reverse from the cover's current interpolated position!
                        let (from_rect, from_radius) = if let Some(ref la) = active_launch {
                            if la.target_id == leaving_id {
                                let ease = if linked_retract {
                                    start_expand_t
                                } else {
                                    let rt = (la.started_at.elapsed().as_secs_f32()
                                        / la.duration_sec)
                                        .clamp(0.0, 1.0);
                                    1.0 - (1.0 - rt).powi(4)
                                };
                                let mid_r = RectF::new(
                                    la.from_rect.x + (hero_rect.x - la.from_rect.x) * ease,
                                    la.from_rect.y + (hero_rect.y - la.from_rect.y) * ease,
                                    la.from_rect.w + (hero_rect.w - la.from_rect.w) * ease,
                                    la.from_rect.h + (hero_rect.h - la.from_rect.h) * ease,
                                );
                                let mid_rad = compute_cover_launch_radius(
                                    la.from_radius,
                                    hero_rect.w,
                                    is_artist,
                                    ease,
                                );
                                (mid_r, mid_rad)
                            } else {
                                (hero_rect, hero_rad)
                            }
                        } else {
                            (hero_rect, hero_rad)
                        };
                        let primary_art = self
                            .detail_data
                            .as_ref()
                            .filter(|d| d.id == leaving_id)
                            .and_then(|d| d.artwork_url.clone())
                            .or_else(|| {
                                (self.last_detail_hero_id == leaving_id)
                                    .then(|| self.last_detail_hero_artwork.clone())
                                    .flatten()
                            })
                            .or_else(|| ab_art.clone())
                            .or_else(|| {
                                (self.pending_detail_id == leaving_id)
                                    .then(|| self.pending_detail_artwork.clone())
                                    .flatten()
                            });
                        let fallback_art = ab_art.or_else(|| {
                            (self.last_detail_hero_id == leaving_id)
                                .then(|| self.last_detail_hero_fallback_artwork.clone())
                                .flatten()
                        });
                        self.cover_return_anim = Some(CoverReturnAnimState {
                            target_id,
                            target_kind: leaving_kind,
                            artwork_url: primary_art,
                            fallback_artwork_url: fallback_art,
                            is_artist,
                            from_rect,
                            from_radius,
                            to_rect: origin_rect,
                            to_radius: origin_radius,
                            start_expand_t: start_expand_t.max(0.05),
                            started_at: Instant::now(),
                            duration_sec: 0.34,
                            linked_album_expand: linked_retract,
                            seen_target_card_this_frame: false,
                        });
                    }
                }
            } else if let PageRoute::ContainerDetail { ref id, .. } = entry.route {
                let art_hint = restored_detail
                    .as_ref()
                    .and_then(|(d, _)| d.artwork_url.clone());
                let prev_pal = self
                    .album_bg_expand
                    .as_ref()
                    .filter(|a| !a.is_closing)
                    .map(|a| a.palette);
                let default_pal = [
                    Color::rgb(44, 34, 54),
                    Color::rgb(64, 44, 78),
                    Color::rgb(30, 26, 40),
                    Color::rgb(82, 54, 96),
                ];
                self.album_bg_expand = Some(AlbumBgExpandState {
                    target_id: id.clone(),
                    artwork_url: art_hint,
                    origin_rect: RectF::new(Theme::SIDEBAR_WIDTH + 32.0, 62.0, 228.0, 228.0),
                    origin_radius: 14.0,
                    origin_from_card: false,
                    palette: prev_pal.unwrap_or(default_pal),
                    palette_resolved: prev_pal.is_some(),
                    underlay_palette: None,
                    palette_transitioning: false,
                    is_closing: false,
                });
                self.album_bg_expand_spring.snap(1.0);
            }
            self.artist_release_tab = 0;
            match &entry.route {
                PageRoute::ContainerDetail { kind, id, .. } => {
                    self.sync_detail_sort_for_container(kind, id);
                }
                _ => {
                    self.detail_sort_mode = DetailSortMode::default();
                }
            }
            if entry.route != PageRoute::LibAlbums {
                self.albums_cover_flow = false;
            }
            if entry.route != PageRoute::Settings && self.settings_hwnd == 0 {
                self.settings_scroll_to_compat_diag = false;
                self.settings_scroll_to_local_nas = false;
                if self.recording_global_hotkey.take().is_some() && self.wake_hwnd != 0 {
                    Self::post_win_msg(self.wake_hwnd, WM_APP_SYNC_GLOBAL_HOTKEYS);
                }
                self.settings_nav.on_leave_settings();
            }
            if entry.route != PageRoute::LocalMusic {
                self.local_filter_focused = false;
                self.local_more_menu_open = false;
            }
            if self.is_aggressive_memory_trim_enabled() {
                self.pending_route_mem_trim = true;
            }
            self.art_epoch
                .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
            self.abort_hover_detail_prefetch();
            self.pending_art_uploads
                .retain(|(_, _, hero, _, _)| *hero);
            self.pending_art_bytes.retain(|(_, hero, _)| *hero);
            self.last_visible_playing_row_rect = None;
            self.last_detail_hero_rect = None;
            let restored_scroll = entry.scroll_y.max(0.0);
            self.route = entry.route.clone();
            self.route_trans = if self.settings.reduce_motion { 1.0 } else { 0.0 };
            self.route_trans_dir = -1.0;
            self.scroll_y = restored_scroll;
            self.scroll_target_y = restored_scroll;
            self.scroll_vel_y = 0.0;
            self.narrow_sidebar_overlay_open = false;
            self.show_queue_popover = false;
            self.show_more_popover = false;
            self.show_output_device_popover = false;
            self.context_menu = None;
            if let PageRoute::ContainerDetail {
                ref id,
                ref title_hint,
                ..
            } = entry.route
            {
                if let Some((det, meta)) = restored_detail {
                    self.pending_detail_id = id.clone();
                    self.pending_detail_title = title_hint.clone();
                    self.pending_detail_artwork = det.artwork_url.clone();
                    self.pending_detail_motion_url = det.motion_video_url.clone();
                    self.detail_data = Some(det);
                    self.apply_detail_extra_meta(meta);
                    self.detail_data_rev = self.detail_data_rev.wrapping_add(1);
                    self.detail_loading = false;
                } else {
                    self.reload_detail_for_route(&entry.route);
                }
            }
            self.sync_fullscreen_eligibility();
            self.update_viz_subscription();
        }
    }

    pub(in crate::app_ui) fn handle_action_play_container(&mut self, kind: String, id: String, shuffle: bool) {
        if kind == "artists"
            || kind == "library-artists"
            || kind == "ne-artist"
            || kind == "qq-artist"
            || kind == "kg-artist"
            || kind == "bili-up"
            || kind == "sp-artist"
        {
            self.navigate_to(PageRoute::ContainerDetail {
                kind,
                id,
                title_hint: String::new(),
            });
            return;
        }
        // Pure local virtual playlist or hybrid Apple Music playlist with pending entries:
        // play via the unified mixed-source hybrid queue so zero tracks are dropped!
        if kind == "am-virtual-playlist" || am_import::is_virtual_playlist_id(&id) {
            let list =
                am_import::merge_hybrid_tracks(&[], &self.am_pending_sync, Some(&id));
            if list.is_empty() {
                self.set_banner("该虚拟歌单暂无可播曲目".to_string(), false);
                return;
            }
            if shuffle {
                self.apply_shuffle_mode(true);
            }
            let start_idx = if (shuffle || self.shuffle_on) && list.len() > 1 {
                random_start_index(list.len())
            } else {
                0
            };
            self.play_tracklist_unified(list, start_idx, Some(id));
            return;
        }
        if self.settings.playback_backend.is_apple_music()
            && self.pending_sync_count_for_playlist(&id) > 0
        {
            if let Some(ref det) = self.detail_data {
                if det.id == id {
                    let list = self.detail_tracks_with_hybrid();
                    if !list.is_empty() {
                        if shuffle {
                            self.apply_shuffle_mode(true);
                        }
                        let start_idx = if (shuffle || self.shuffle_on) && list.len() > 1 {
                            random_start_index(list.len())
                        } else {
                            0
                        };
                        self.play_tracklist_unified(list, start_idx, Some(id));
                        return;
                    }
                }
            }
        }
        // NetEase containers & stations (`ne-station`, `ne-playlist`, `ne-album`, `ne-daily`, `ne-song`)
        if kind.starts_with("ne-") || self.settings.playback_backend == PlaybackBackend::NetEase {
            let is_personal_fm = kind == "ne-station" && id == "fm";
            let tx = self.tx.clone();
            let hwnd = self.wake_hwnd;
            let ck = non_empty_opt(&self.settings.netease_cookie);
            if is_personal_fm {
                self.apply_shuffle_mode(false);
            } else if shuffle {
                self.apply_shuffle_mode(true);
            }
            let effective_shuffle = !is_personal_fm && (shuffle || self.shuffle_on);
            self.activate_playing_backend(PlaybackBackend::NetEase);
            let fm_gen = if is_personal_fm {
                self.netease_personal_fm_seen_ids.clear();
                self.netease_personal_fm_last_err_at = None;
                self.netease_personal_fm_gen =
                    self.netease_personal_fm_gen.wrapping_add(1);
                self.netease_personal_fm_active = true;
                self.netease_personal_fm_refilling = true;
                self.set_banner("正在加载网易云私人 FM...".to_string(), false);
                self.netease_personal_fm_gen
            } else {
                self.clear_netease_personal_fm();
                0
            };
            let transition_gen = native_player::begin_track_transition_gen();
            self.begin_optimistic_playback_loading(None, Some(id.clone()));
            self.rt.spawn(async move {
                let tracks_res = if is_personal_fm {
                    netease_api::fetch_personal_fm_batch(ck.as_deref(), &[], 9).await
                } else if kind == "ne-song" {
                    let sid = netease_api::strip_ne_id(&id);
                    let hydrated = sid
                        .parse::<i64>()
                        .ok()
                        .map(|n| vec![n]);
                    if let Some(ids) = hydrated {
                        match netease_api::fetch_songs_detail_batch(&ids, ck.as_deref()).await {
                            Ok(v) if !v.is_empty() => Ok(v),
                            _ => Ok(vec![AgentTrackInput {
                                id: format!("ne:{sid}"),
                                catalog_id: Some(sid),
                                kind: Some("ne-song".to_string()),
                                name: "网易云单曲".to_string(),
                                ..Default::default()
                            }]),
                        }
                    } else {
                        Ok(vec![AgentTrackInput {
                            id: format!("ne:{sid}"),
                            catalog_id: Some(sid),
                            kind: Some("ne-song".to_string()),
                            name: "网易云单曲".to_string(),
                            ..Default::default()
                        }])
                    }
                } else if kind == "ne-station" {
                    netease_api::fetch_station_tracks(&id, ck.as_deref()).await
                } else {
                    netease_api::fetch_platform_detail(&kind, &id, "", ck.as_deref())
                        .await
                        .map(|d| d.tracks)
                };
                if get_active_playing_backend() != PlaybackBackend::NetEase {
                    return;
                }
                match tracks_res {
                    Ok(tracks) if !tracks.is_empty() => {
                        let (fm_initial_tracks, start_idx) = if is_personal_fm {
                            (Some(tracks.clone()), 0)
                        } else {
                            let si = if effective_shuffle && tracks.len() > 1 {
                                random_start_index(tracks.len())
                            } else {
                                0
                            };
                            (None, si)
                        };
                        let first = tracks[start_idx].clone();
                        match tokio::time::timeout(
                            std::time::Duration::from_secs(25),
                            resolve_and_start_native_track(
                                "netease",
                                Some((tracks, start_idx)),
                                None,
                                &first,
                                Some(transition_gen),
                            ),
                        )
                        .await
                        {
                            Ok(Ok(st)) => {
                                if get_active_playing_backend() != PlaybackBackend::NetEase {
                                    let _ = tokio::task::spawn_blocking(|| {
                                        let _ = native_player::stop_and_clear_timed(
                                            std::time::Duration::from_millis(400),
                                        );
                                    })
                                    .await;
                                    return;
                                }
                                if let Some(init_tracks) = fm_initial_tracks {
                                    let _ = tx.send(AsyncMsg::NetEasePersonalFmBatchLoaded {
                                        gen: fm_gen,
                                        is_initial: true,
                                        result: Ok(init_tracks),
                                    });
                                }
                                let _ = tx.send(AsyncMsg::PlaybackUpdated(st));
                            }
                            Ok(Err(e)) => {
                                if !native_player::is_download_cancelled_err(&e) {
                                    if is_personal_fm {
                                        let _ = tx.send(AsyncMsg::NetEasePersonalFmBatchLoaded {
                                            gen: fm_gen,
                                            is_initial: true,
                                            result: Err(e),
                                        });
                                    } else {
                                        let _ = tx.send(AsyncMsg::BannerError(e));
                                    }
                                }
                            }
                            Err(_) => {
                                crate::logger::error(
                                    "playback",
                                    "NetEase container playback start timed out after 25s",
                                );
                                let msg = "播放启动超时，已自动恢复界面，请在设置查看日志".to_string();
                                if is_personal_fm {
                                    let _ = tx.send(AsyncMsg::NetEasePersonalFmBatchLoaded {
                                        gen: fm_gen,
                                        is_initial: true,
                                        result: Err(msg),
                                    });
                                } else {
                                    let _ = tx.send(AsyncMsg::BannerError(msg));
                                }
                            }
                        }
                    }
                    Ok(_) => {
                        if is_personal_fm {
                            let _ = tx.send(AsyncMsg::NetEasePersonalFmBatchLoaded {
                                gen: fm_gen,
                                is_initial: true,
                                result: Err("该网易云歌单/电台暂无可播曲目".to_string()),
                            });
                        } else {
                            let _ = tx.send(AsyncMsg::BannerError("该网易云歌单/电台暂无可播曲目".to_string()));
                        }
                    }
                    Err(e) => {
                        if is_personal_fm {
                            let _ = tx.send(AsyncMsg::NetEasePersonalFmBatchLoaded {
                                gen: fm_gen,
                                is_initial: true,
                                result: Err(e),
                            });
                        } else {
                            let _ = tx.send(AsyncMsg::BannerError(e));
                        }
                    }
                }
                Self::post_ui_wake(hwnd);
            });
            return;
        }
        // QQ Music containers & radios (`qq-radio`, `qq-playlist`, `qq-toplist`, `qq-album`, `qq-song`)
        if kind.starts_with("qq-") || self.settings.playback_backend == PlaybackBackend::QQMusic {
            let tx = self.tx.clone();
            let hwnd = self.wake_hwnd;
            let ck = non_empty_opt(&self.settings.qq_cookie);
            if shuffle {
                self.apply_shuffle_mode(true);
            }
            let effective_shuffle = shuffle || self.shuffle_on;
            self.activate_playing_backend(PlaybackBackend::QQMusic);
            let transition_gen = native_player::begin_track_transition_gen();
            self.begin_optimistic_playback_loading(None, Some(id.clone()));
            self.rt.spawn(async move {
                let tracks_res = if kind == "qq-song" {
                    let mid = qq_api::strip_qq_id(&id);
                    match qq_api::fetch_song_detail(&mid, ck.as_deref()).await {
                        Ok(meta) => Ok(vec![meta.track]),
                        Err(_) => Ok(vec![AgentTrackInput {
                            id: format!("qq:{mid}"),
                            catalog_id: Some(mid),
                            kind: Some("qq-song".to_string()),
                            name: "QQ 音乐单曲".to_string(),
                            ..Default::default()
                        }]),
                    }
                } else if kind == "qq-radio" {
                    qq_api::fetch_radio_tracks(&id, ck.as_deref()).await
                } else {
                    qq_api::fetch_platform_detail(&kind, &id, "", ck.as_deref())
                        .await
                        .map(|d| d.tracks)
                };
                if get_active_playing_backend() != PlaybackBackend::QQMusic {
                    return;
                }
                match tracks_res {
                    Ok(tracks) if !tracks.is_empty() => {
                        let start_idx = if effective_shuffle && tracks.len() > 1 {
                            random_start_index(tracks.len())
                        } else {
                            0
                        };
                        let first = tracks[start_idx].clone();
                        match tokio::time::timeout(
                            std::time::Duration::from_secs(25),
                            resolve_and_start_native_track(
                                "qqmusic",
                                Some((tracks, start_idx)),
                                None,
                                &first,
                                Some(transition_gen),
                            ),
                        )
                        .await
                        {
                            Ok(Ok(st)) => {
                                if get_active_playing_backend() != PlaybackBackend::QQMusic {
                                    let _ = tokio::task::spawn_blocking(|| {
                                        let _ = native_player::stop_and_clear_timed(
                                            std::time::Duration::from_millis(400),
                                        );
                                    })
                                    .await;
                                    return;
                                }
                                let _ = tx.send(AsyncMsg::PlaybackUpdated(st));
                            }
                            Ok(Err(e)) => {
                                if !native_player::is_download_cancelled_err(&e) {
                                    let _ = tx.send(AsyncMsg::BannerError(e));
                                }
                            }
                            Err(_) => {
                                crate::logger::error(
                                    "playback",
                                    "QQMusic container playback start timed out after 25s",
                                );
                                let _ = tx.send(AsyncMsg::BannerError(
                                    "播放启动超时，已自动恢复界面，请在设置查看日志".to_string(),
                                ));
                            }
                        }
                    }
                    Ok(_) => {
                        let _ = tx.send(AsyncMsg::BannerError("该 QQ 音乐歌单/电台暂无可播曲目".to_string()));
                    }
                    Err(e) => {
                        let _ = tx.send(AsyncMsg::BannerError(e));
                    }
                }
                Self::post_ui_wake(hwnd);
            });
            return;
        }
        // KuGou Music containers & radios (`kg-fm`, `kg-playlist`, `kg-rank`, `kg-album`, `kg-artist`, `kg-daily`, `kg-song`)
        if kind.starts_with("kg-") || self.settings.playback_backend == PlaybackBackend::KuGou {
            let tx = self.tx.clone();
            let hwnd = self.wake_hwnd;
            let ck = non_empty_opt(&self.settings.kugou_cookie);
            if shuffle {
                self.apply_shuffle_mode(true);
            }
            let effective_shuffle = shuffle || self.shuffle_on;
            self.activate_playing_backend(PlaybackBackend::KuGou);
            let transition_gen = native_player::begin_track_transition_gen();
            self.begin_optimistic_playback_loading(None, Some(id.clone()));
            self.rt.spawn(async move {
                let tracks_res = if kind == "kg-song" {
                    if let Some(hash) = kugou_api::parse_kugou_track_id(&id) {
                        Ok(vec![AgentTrackInput {
                            id: kugou_api::make_kugou_track_id(&hash),
                            catalog_id: Some(id.clone()),
                            kind: Some("kg-song".to_string()),
                            name: "酷狗单曲".to_string(),
                            ..Default::default()
                        }])
                    } else {
                        Err("无效的酷狗单曲 ID".to_string())
                    }
                } else if kind == "kg-fm" {
                    kugou_api::fetch_fm_songs(&id, 30, ck.as_deref()).await
                } else {
                    kugou_api::fetch_platform_detail(&kind, &id, "", ck.as_deref())
                        .await
                        .map(|d| d.tracks)
                };
                if get_active_playing_backend() != PlaybackBackend::KuGou {
                    return;
                }
                match tracks_res {
                    Ok(tracks) if !tracks.is_empty() => {
                        let start_idx = if effective_shuffle && tracks.len() > 1 {
                            random_start_index(tracks.len())
                        } else {
                            0
                        };
                        let first = tracks[start_idx].clone();
                        match tokio::time::timeout(
                            std::time::Duration::from_secs(25),
                            resolve_and_start_native_track(
                                "kugou",
                                Some((tracks, start_idx)),
                                None,
                                &first,
                                Some(transition_gen),
                            ),
                        )
                        .await
                        {
                            Ok(Ok(st)) => {
                                if get_active_playing_backend() != PlaybackBackend::KuGou {
                                    let _ = tokio::task::spawn_blocking(|| {
                                        let _ = native_player::stop_and_clear_timed(
                                            std::time::Duration::from_millis(400),
                                        );
                                    })
                                    .await;
                                    return;
                                }
                                let _ = tx.send(AsyncMsg::PlaybackUpdated(st));
                            }
                            Ok(Err(e)) => {
                                if !native_player::is_download_cancelled_err(&e) {
                                    let _ = tx.send(AsyncMsg::BannerError(e));
                                }
                            }
                            Err(_) => {
                                crate::logger::error(
                                    "playback",
                                    "KuGou container playback start timed out after 25s",
                                );
                                let _ = tx.send(AsyncMsg::BannerError(
                                    "播放启动超时，已自动恢复界面，请在设置查看日志".to_string(),
                                ));
                            }
                        }
                    }
                    Ok(_) => {
                        let _ = tx.send(AsyncMsg::BannerError("该酷狗歌单/电台暂无可播曲目".to_string()));
                    }
                    Err(e) => {
                        let _ = tx.send(AsyncMsg::BannerError(e));
                    }
                }
                Self::post_ui_wake(hwnd);
            });
            return;
        }
        // Local / NAS containers (`local-*`, `subsonic-*`, `webdav-*`)
        if kind.starts_with("local-")
            || kind.starts_with("subsonic-")
            || kind.starts_with("webdav-")
            || id.starts_with("local:")
            || id.starts_with("webdav:")
            || id.starts_with("subsonic:")
            || self.settings.playback_backend == PlaybackBackend::Local
        {
            let tx = self.tx.clone();
            let hwnd = self.wake_hwnd;
            let sources = self.settings.local_sources.clone();
            if shuffle {
                self.apply_shuffle_mode(true);
            }
            let effective_shuffle = shuffle || self.shuffle_on;
            self.activate_playing_backend(PlaybackBackend::Local);
            let transition_gen = native_player::begin_track_transition_gen();
            self.begin_optimistic_playback_loading(None, Some(id.clone()));
            self.rt.spawn(async move {
                let tracks_res = if kind == "local-song"
                    || id.starts_with("local:")
                    || id.starts_with("webdav:")
                    || id.starts_with("subsonic:")
                {
                    match local_media::fetch_detail(&sources, "local-song", &id).await {
                        Ok(d) if !d.tracks.is_empty() => Ok(d.tracks),
                        _ => Ok(vec![AgentTrackInput {
                            id: id.clone(),
                            catalog_id: None,
                            kind: Some("local-song".to_string()),
                            name: "本地音频".to_string(),
                            ..Default::default()
                        }]),
                    }
                } else {
                    local_media::fetch_detail(&sources, &kind, &id)
                        .await
                        .map(|d| d.tracks)
                };
                if get_active_playing_backend() != PlaybackBackend::Local {
                    return;
                }
                match tracks_res {
                    Ok(tracks) if !tracks.is_empty() => {
                        let start_idx = if effective_shuffle && tracks.len() > 1 {
                            random_start_index(tracks.len())
                        } else {
                            0
                        };
                        let first = tracks[start_idx].clone();
                        match tokio::time::timeout(
                            std::time::Duration::from_secs(25),
                            resolve_and_start_native_track(
                                "local",
                                Some((tracks, start_idx)),
                                None,
                                &first,
                                Some(transition_gen),
                            ),
                        )
                        .await
                        {
                            Ok(Ok(st)) => {
                                if get_active_playing_backend() != PlaybackBackend::Local {
                                    let _ = tokio::task::spawn_blocking(|| {
                                        let _ = native_player::stop_and_clear_timed(
                                            std::time::Duration::from_millis(400),
                                        );
                                    })
                                    .await;
                                    return;
                                }
                                let _ = tx.send(AsyncMsg::PlaybackUpdated(st));
                            }
                            Ok(Err(e)) => {
                                if !native_player::is_download_cancelled_err(&e) {
                                    let _ = tx.send(AsyncMsg::BannerError(e));
                                }
                            }
                            Err(_) => {
                                crate::logger::error(
                                    "playback",
                                    "Local container playback start timed out after 25s",
                                );
                                let _ = tx.send(AsyncMsg::BannerError(
                                    "播放启动超时，已自动恢复界面，请在设置查看日志".to_string(),
                                ));
                            }
                        }
                    }
                    Ok(_) => {
                        let _ = tx.send(AsyncMsg::BannerError("该目录/专辑暂无可播音频".to_string()));
                    }
                    Err(e) => {
                        let _ = tx.send(AsyncMsg::BannerError(e));
                    }
                }
                Self::post_ui_wake(hwnd);
            });
            return;
        }
        // Bilibili audio containers (`bili-video`, `bili-fav`, `bili-up`, `bili-season`, `bili-channel`, `bili-radio`, `bili-hires`, `bili-song`)
        if kind.starts_with("bili-")
            || kind == bilibili_api::BILI_HIRES_KIND
            || kind.eq_ignore_ascii_case("hires")
            || id.starts_with("bili:")
            || self.settings.playback_backend == PlaybackBackend::Bilibili
        {
            let tx = self.tx.clone();
            let hwnd = self.wake_hwnd;
            let ck = non_empty_opt(&self.settings.bili_cookie);
            if shuffle {
                self.apply_shuffle_mode(true);
            }
            let effective_shuffle = shuffle || self.shuffle_on;
            self.activate_playing_backend(PlaybackBackend::Bilibili);
            let transition_gen = native_player::begin_track_transition_gen();
            self.begin_optimistic_playback_loading(None, Some(id.clone()));
            self.rt.spawn(async move {
                let tracks_res = if kind == "bili-song" || id.starts_with("bili:") {
                    Ok(vec![AgentTrackInput {
                        id: id.clone(),
                        catalog_id: None,
                        kind: Some("bili-song".to_string()),
                        name: "B 站音频".to_string(),
                        ..Default::default()
                    }])
                } else if kind == "bili-radio" {
                    let ch = (!id.is_empty()).then_some(id.as_str());
                    bilibili_api::fetch_radio_tracks(ck.as_deref(), ch).await
                } else {
                    bilibili_api::fetch_platform_detail(&kind, &id, ck.as_deref())
                        .await
                        .map(|d| d.tracks)
                };
                if get_active_playing_backend() != PlaybackBackend::Bilibili {
                    return;
                }
                match tracks_res {
                    Ok(tracks) if !tracks.is_empty() => {
                        let start_idx = if effective_shuffle && tracks.len() > 1 {
                            random_start_index(tracks.len())
                        } else {
                            0
                        };
                        let first = tracks[start_idx].clone();
                        match tokio::time::timeout(
                            std::time::Duration::from_secs(25),
                            resolve_and_start_native_track(
                                "bilibili",
                                Some((tracks, start_idx)),
                                None,
                                &first,
                                Some(transition_gen),
                            ),
                        )
                        .await
                        {
                            Ok(Ok(st)) => {
                                if get_active_playing_backend() != PlaybackBackend::Bilibili {
                                    let _ = tokio::task::spawn_blocking(|| {
                                        let _ = native_player::stop_and_clear_timed(
                                            std::time::Duration::from_millis(400),
                                        );
                                    })
                                    .await;
                                    return;
                                }
                                let _ = tx.send(AsyncMsg::PlaybackUpdated(st));
                            }
                            Ok(Err(e)) => {
                                if !native_player::is_download_cancelled_err(&e) {
                                    let _ = tx.send(AsyncMsg::BannerError(e));
                                }
                            }
                            Err(_) => {
                                crate::logger::error(
                                    "playback",
                                    "Bilibili container playback start timed out after 25s",
                                );
                                let _ = tx.send(AsyncMsg::BannerError(
                                    "播放启动超时，已自动恢复界面，请在设置查看日志".to_string(),
                                ));
                            }
                        }
                    }
                    Ok(_) => {
                        let _ = tx.send(AsyncMsg::BannerError("该 B 站列表暂无可播纯音频".to_string()));
                    }
                    Err(e) => {
                        let _ = tx.send(AsyncMsg::BannerError(e));
                    }
                }
                Self::post_ui_wake(hwnd);
            });
            return;
        }
        // Spotify Web Player / Connect containers (`sp-playlist`, `sp-album`, `sp-liked`, `sp-radio`, `sp-song`, `sp-track`)
        if kind.starts_with("sp-")
            || id.starts_with("sp:")
            || self.settings.playback_backend == PlaybackBackend::Spotify
        {
            let tok = self.settings.spotify_token.trim().to_string();
            let is_direct_track = kind == "sp-song" || kind == "sp-track" || id.starts_with("sp:");
            if tok.is_empty() && !spotify_api::has_saved_session() && !is_direct_track {
                self.set_banner(
                    "请先登录 Spotify（点击「打开 Spotify 登录窗口」）后再播放歌单或专辑".to_string(),
                    true,
                );
                return;
            }
            let tx = self.tx.clone();
            let hwnd = self.wake_hwnd;
            if shuffle {
                self.apply_shuffle_mode(true);
            }
            let effective_shuffle = shuffle || self.shuffle_on;
            self.activate_playing_backend(PlaybackBackend::Spotify);
            self.begin_optimistic_playback_loading(None, Some(id.clone()));
            self.rt.spawn(async move {
                let tracks_res = if is_direct_track {
                    let tid = if id.starts_with("sp:") {
                        id.clone()
                    } else {
                        format!("sp:{}", spotify_api::strip_sp_prefix(&id))
                    };
                    Ok(vec![AgentTrackInput {
                        id: tid,
                        catalog_id: None,
                        kind: Some("sp-song".to_string()),
                        name: "Spotify".to_string(),
                        ..Default::default()
                    }])
                } else if kind == "sp-radio" {
                    spotify_api::fetch_radio_tracks(&tok).await
                } else {
                    spotify_api::fetch_platform_detail(&kind, &id, &tok)
                        .await
                        .map(|d| d.tracks)
                };
                let tok_opt = (!tok.is_empty()).then_some(tok.as_str());
                if get_active_playing_backend() != PlaybackBackend::Spotify {
                    return;
                }
                match tracks_res {
                    Ok(tracks) if !tracks.is_empty() => {
                        let start_idx = if effective_shuffle && tracks.len() > 1 {
                            random_start_index(tracks.len())
                        } else {
                            0
                        };
                        match tokio::time::timeout(
                            std::time::Duration::from_secs(25),
                            spotify_player::play_tracks(tracks, start_idx, tok_opt),
                        )
                        .await
                        {
                            Ok(Ok(st)) => {
                                let _ = tx.send(AsyncMsg::SpotifyStatusUpdated(
                                    spotify_player::get_status(),
                                ));
                                if get_active_playing_backend() != PlaybackBackend::Spotify {
                                    let _ = spotify_player::control("pause", None, tok_opt).await;
                                    return;
                                }
                                let _ = tx.send(AsyncMsg::PlaybackUpdated(st));
                            }
                            Ok(Err(e)) => {
                                let _ = tx.send(AsyncMsg::SpotifyStatusUpdated(
                                    spotify_player::get_status(),
                                ));
                                let _ = tx.send(AsyncMsg::BannerError(e));
                            }
                            Err(_) => {
                                crate::logger::error(
                                    "playback",
                                    "Spotify container playback start timed out after 25s",
                                );
                                let _ = tx.send(AsyncMsg::SpotifyStatusUpdated(
                                    spotify_player::get_status(),
                                ));
                                let _ = tx.send(AsyncMsg::BannerError(
                                    "播放启动超时，已自动恢复界面，请在设置查看日志".to_string(),
                                ));
                            }
                        }
                    }
                    Ok(_) => {
                        let _ = tx.send(AsyncMsg::BannerError(
                            "该 Spotify 列表暂无可播曲目".to_string(),
                        ));
                    }
                    Err(e) => {
                        let _ = tx.send(AsyncMsg::BannerError(e));
                    }
                }
                Self::post_ui_wake(hwnd);
            });
            return;
        }
        // Web Apple Music (Edge MusicKit JS)
        if self.settings.playback_backend == PlaybackBackend::AppleMusicWeb {
            let sf = self.settings.storefront.clone();
            let hide_w = self.settings.web_am_hide_window;
            let tx = self.tx.clone();
            let hwnd = self.wake_hwnd;
            self.activate_playing_backend(PlaybackBackend::AppleMusicWeb);
            if shuffle {
                self.apply_shuffle_mode(true);
            } else if self.shuffle_on {
                web_am_player::set_desired_shuffle(true);
            }
            self.begin_optimistic_playback_loading(None, Some(id.clone()));
            self.rt.spawn(async move {
                let res = tokio::time::timeout(
                    std::time::Duration::from_secs(25),
                    async {
                        if kind == "songs" {
                            let tr = AgentTrackInput {
                                id: id.clone(),
                                catalog_id: Some(id.clone()),
                                kind: Some("songs".to_string()),
                                ..Default::default()
                            };
                            web_am_player::play_tracks(vec![tr], 0, &sf, hide_w).await
                        } else {
                            web_am_player::play_container(&kind, &id, &sf, hide_w).await
                        }
                    },
                )
                .await;
                let _ = tx.send(AsyncMsg::WebAmStatusUpdated(web_am_player::get_status()));
                if get_active_playing_backend() != PlaybackBackend::AppleMusicWeb {
                    let _ = web_am_player::control("pause", None).await;
                    return;
                }
                match res {
                    Ok(Ok(st)) => {
                        let _ = tx.send(AsyncMsg::PlaybackUpdated(st));
                    }
                    Ok(Err(e)) => {
                        let _ = tx.send(AsyncMsg::BannerError(e));
                    }
                    Err(_) => {
                        crate::logger::error(
                            "playback",
                            "Web AM container playback start timed out after 25s",
                        );
                        let _ = tx.send(AsyncMsg::BannerError(
                            "播放启动超时，已自动恢复界面，请在设置查看日志".to_string(),
                        ));
                    }
                }
                Self::post_ui_wake(hwnd);
            });
            return;
        }
        if self.settings.playback_backend == PlaybackBackend::ExternalSmtc {
            self.set_banner("当前处于「外置 SMTC 接管」模式，请切换至对应音乐源播放，或直接在原播放器点播".to_string(), false);
            return;
        }

        let sf = self.settings.storefront.clone();
        if !self.settings.use_builtin_service {
            let uri_kind = if kind.contains("station") {
                "station"
            } else if kind.contains("song") {
                "song"
            } else if kind.contains("playlist") {
                "playlist"
            } else {
                "album"
            };
            let uri = format!("https://music.apple.com/{sf}/{uri_kind}/{id}");
            let tx = self.tx.clone();
            let hwnd = self.wake_hwnd;
            self.rt.spawn(async move {
                let res = tokio::task::spawn_blocking(move || {
                    am_api::launch_official_apple_music_uri(&uri)
                })
                .await
                .map_err(|e| e.to_string())
                .and_then(|r| r);
                if let Err(e) = res {
                    let _ = tx.send(AsyncMsg::BannerError(e));
                    Self::post_ui_wake(hwnd);
                }
            });
            return;
        }
        let utok = non_empty_opt(&self.settings.user_token);
        let tx = self.tx.clone();
        let hwnd = self.wake_hwnd;
        if shuffle {
            self.apply_shuffle_mode(true);
        } else if self.shuffle_on {
            am_agent::set_desired_shuffle(true);
        }
        self.activate_playing_backend(PlaybackBackend::AppleMusicNative);
        self.begin_optimistic_playback_loading(None, Some(id.clone()));
        self.rt.spawn(async move {
            match tokio::time::timeout(
                std::time::Duration::from_secs(25),
                am_agent::play_container_by_api(kind, id, utok, Some(sf)),
            )
            .await
            {
                Ok(Ok(st)) => {
                    if get_active_playing_backend() != PlaybackBackend::AppleMusicNative {
                        let _ = tokio::task::spawn_blocking(|| am_agent::control("pause", None)).await;
                        return;
                    }
                    let _ = tx.send(AsyncMsg::PlaybackUpdated(st));
                }
                Ok(Err(e)) => {
                    let _ = tx.send(AsyncMsg::BannerError(e));
                }
                Err(_) => {
                    crate::logger::error(
                        "playback",
                        "AM Native container playback start timed out after 25s",
                    );
                    let _ = tx.send(AsyncMsg::BannerError(
                        "播放启动超时，已自动恢复界面，请在设置查看日志".to_string(),
                    ));
                }
            }
            Self::post_ui_wake(hwnd);
        });
    }

    pub(in crate::app_ui) fn handle_action_start_netease_heartbeat(
        &mut self,
        song_id: Option<String>,
        playlist_id: Option<String>,
    ) {
        let cookie = self.settings.netease_cookie.trim().to_string();
        if !netease_api::has_music_u_cookie(&cookie) {
            self.set_banner(
                "请先在「设置 -> 网易云音乐」登录账号后再开启心动模式".to_string(),
                true,
            );
            return;
        }
        self.clear_netease_personal_fm();
        self.apply_shuffle_mode(false);
        self.activate_playing_backend(PlaybackBackend::NetEase);
        let transition_gen = native_player::begin_track_transition_gen();
        self.begin_optimistic_playback_loading(None, playlist_id.clone());
        self.set_banner("正在开启网易云心动模式...".to_string(), false);
        if self.wake_hwnd == 0 {
            return;
        }
        let uid = self.settings.netease_uid;
        let tx = self.tx.clone();
        let hwnd = self.wake_hwnd;
        self.rt.spawn(async move {
            let seed_res: Result<(String, String), String> = match (playlist_id, song_id) {
                (Some(pid), Some(sid))
                    if !pid.trim().is_empty() && !sid.trim().is_empty() =>
                {
                    Ok((pid, sid))
                }
                (Some(pid), None) if !pid.trim().is_empty() => {
                    let from_det = netease_api::fetch_container_detail(
                        "ne-playlist",
                        &pid,
                        "",
                        Some(&cookie),
                    )
                    .await
                    .ok()
                    .and_then(|d| d.tracks.first().map(|t| t.effective_adam_id()));
                    if let Some(sid) = from_det {
                        Ok((pid, sid))
                    } else {
                        match netease_api::fetch_user_liked_playlist_seed(uid, &cookie)
                            .await
                        {
                            Ok(Some((lpid, Some(lsid)))) => Ok((lpid, lsid)),
                            Ok(Some(_)) => Err(
                                "「我喜欢的音乐」暂无歌曲，请先收藏歌曲后再开启心动模式"
                                    .to_string(),
                            ),
                            Ok(None) => Err(
                                "未找到「我喜欢的音乐」歌单，请先登录网易云账号"
                                    .to_string(),
                            ),
                            Err(e) => Err(e),
                        }
                    }
                }
                (_, song_opt) => {
                    match netease_api::fetch_user_liked_playlist_seed(uid, &cookie).await {
                        Ok(Some((lpid, lsid))) => {
                            if let Some(sid) = song_opt.filter(|s| !s.trim().is_empty()).or(lsid) {
                                Ok((lpid, sid))
                            } else {
                                Err(
                                    "「我喜欢的音乐」暂无歌曲，请先收藏歌曲后再开启心动模式"
                                        .to_string(),
                                )
                            }
                        }
                        Ok(None) => Err(
                            "未找到「我喜欢的音乐」歌单，请先登录网易云账号".to_string(),
                        ),
                        Err(e) => Err(e),
                    }
                }
            };
            if get_active_playing_backend() != PlaybackBackend::NetEase {
                return;
            }
            match seed_res {
                Ok((pid, sid)) => {
                    match netease_api::fetch_heartbeat_tracks(
                        &sid,
                        &pid,
                        Some(&sid),
                        &cookie,
                    )
                    .await
                    {
                        Ok(tracks) if !tracks.is_empty() => {
                            if get_active_playing_backend() != PlaybackBackend::NetEase {
                                return;
                            }
                            let count = tracks.len();
                            let first = tracks[0].clone();
                            match tokio::time::timeout(
                                std::time::Duration::from_secs(25),
                                resolve_and_start_native_track(
                                    "netease",
                                    Some((tracks, 0)),
                                    None,
                                    &first,
                                    Some(transition_gen),
                                ),
                            )
                            .await
                            {
                                Ok(Ok(st)) => {
                                    if get_active_playing_backend()
                                        != PlaybackBackend::NetEase
                                    {
                                        let _ = tokio::task::spawn_blocking(|| {
                                            let _ = native_player::stop_and_clear_timed(
                                                std::time::Duration::from_millis(400),
                                            );
                                        })
                                        .await;
                                        return;
                                    }
                                    let _ = tx.send(AsyncMsg::PlaybackUpdated(st));
                                    let _ = tx.send(AsyncMsg::BannerNotice(format!(
                                        "已开启网易云心动模式 ({count} 首)"
                                    )));
                                }
                                Ok(Err(e)) => {
                                    if !native_player::is_download_cancelled_err(&e) {
                                        let _ = tx.send(AsyncMsg::BannerError(e));
                                    }
                                }
                                Err(_) => {
                                    crate::logger::error(
                                        "playback",
                                        "StartNetEaseHeartbeatMode timed out after 25s",
                                    );
                                    let _ = tx.send(AsyncMsg::ClearPlaybackLoading);
                                    let _ = tx.send(AsyncMsg::BannerError(
                                        "播放启动超时，已自动恢复界面，请在设置查看日志"
                                            .to_string(),
                                    ));
                                }
                            }
                        }
                        Ok(_) => {
                            let _ = tx.send(AsyncMsg::BannerError(
                                "「我喜欢的音乐」暂无歌曲，请先收藏歌曲后再开启心动模式"
                                    .to_string(),
                            ));
                        }
                        Err(e) => {
                            let _ = tx.send(AsyncMsg::BannerError(e));
                        }
                    }
                }
                Err(e) => {
                    let _ = tx.send(AsyncMsg::BannerError(e));
                }
            }
            Self::post_ui_wake(hwnd);
        });
    }

    pub(in crate::app_ui) fn handle_action_add_track_to_playlist(&mut self, playlist_id: String, playlist_name: String, track: AgentTrackInput) {
        self.context_menu = None;
        let backend = self.settings.playback_backend;
        if backend.is_apple_music() {
            // 1. If this track is ALREADY a pending entry (or we are adding to a virtual playlist
            //    where it already lives in the ledger), update its `target_playlists` in-place
            //    instead of sending an invalid ID to Apple Music API!
            //    (If it's already `VerifiedSynced` with a real AM ID and target is a real cloud
            //     playlist, let it fall through to `am_api::add_tracks_to_library_playlist`!)
            if let Some(pending_key) = self.find_pending_entry_key_for_track(&track) {
                let is_verified_am = self
                    .am_pending_sync
                    .iter()
                    .find(|e| e.id == pending_key)
                    .is_some_and(|e| e.status == am_import::AmSyncVerifyStatus::VerifiedSynced);
                if !is_verified_am || am_import::is_virtual_playlist_id(&playlist_id) {
                    let added = am_import::add_target_playlist_to_pending_entry(
                        &mut self.am_pending_sync,
                        &pending_key,
                        &playlist_id,
                        &playlist_name,
                    );
                    sync_am_pending_runtime_paths(&self.am_pending_sync);
                    self.save_pending_sync_if_live();
                    self.detail_data_rev = self.detail_data_rev.wrapping_add(1);
                    self.lib_songs_rev = self.lib_songs_rev.wrapping_add(1);
                    self.downloads_rev = self.downloads_rev.wrapping_add(1);
                    if added {
                        self.set_banner(
                            format!(
                                "已将「{}」加入歌单「{}」",
                                track.name, playlist_name
                            ),
                            false,
                        );
                    } else {
                        self.set_banner(
                            format!("「{}」已在歌单「{}」中", track.name, playlist_name),
                            false,
                        );
                    }
                    return;
                }
            }
            // 2. NetEase / QQ tracks added to an Apple Music (or virtual) playlist go through
            //    the pre-upload cloud check -> download -> NCM decrypt -> FLAC->ALAC convert pipeline!
            if track.id.starts_with("ne:") || track.id.starts_with("qq:") {
                self.import_track_to_am_library_async(
                    track,
                    Some((playlist_id, playlist_name)),
                );
                return;
            }
            // 3. Adding an Apple Music catalog/library track to a pure local virtual playlist:
            //    store as a `VerifiedSynced` ledger entry targeting the virtual playlist (no bogus upload!).
            if am_import::is_virtual_playlist_id(&playlist_id) {
                let key = am_import::make_pending_entry_key(&track.artist_name, &track.name);
                let eff_id = track.effective_adam_id();
                let entry = am_import::AmPendingSyncEntry {
                    id: key,
                    title: track.name.clone(),
                    artist: track.artist_name.clone(),
                    album: track.album_name.clone(),
                    duration_sec: track.duration_sec,
                    artwork_url: track.artwork_url.clone(),
                    staged_path: String::new(),
                    source_track_id: eff_id.clone(),
                    source_platform: "Apple Music".to_string(),
                    output_format: "AM".to_string(),
                    target_playlists: vec![(playlist_id.clone(), playlist_name.clone())],
                    linked_playlist_ids: Vec::new(),
                    auto_add_filename: String::new(),
                    pre_sync_existing_ids: Vec::new(),
                    last_error: String::new(),
                    added_at_unix: current_unix_sec(),
                    status: am_import::AmSyncVerifyStatus::VerifiedSynced,
                    synced_lib_id: (!eff_id.is_empty()).then_some(eff_id),
                };
                am_import::upsert_pending_sync_entry(&mut self.am_pending_sync, entry);
                self.save_pending_sync_if_live();
                self.detail_data_rev = self.detail_data_rev.wrapping_add(1);
                self.set_banner(
                    format!("已将「{}」加入虚拟歌单「{}」", track.name, playlist_name),
                    false,
                );
                return;
            }
        }
        let sf = self.settings.storefront.clone();
        let utok = non_empty_opt(&self.settings.user_token);
        let ne_cookie = self.settings.netease_cookie.clone();
        let qq_cookie = self.settings.qq_cookie.clone();
        let kg_cookie = self.settings.kugou_cookie.clone();
        let bili_cookie = self.settings.bili_cookie.clone();
        let sp_tok = self.settings.spotify_token.trim().to_string();
        let tx = self.tx.clone();
        let hwnd = self.wake_hwnd;
        self.rt.spawn(async move {
            let res: Result<(), String> = match backend {
                PlaybackBackend::NetEase => {
                    netease_api::add_tracks_to_playlist(
                        &playlist_id,
                        &[track.id.clone()],
                        &ne_cookie,
                    )
                    .await
                }
                PlaybackBackend::AppleMusicNative | PlaybackBackend::AppleMusicWeb => {
                    let sid = track.effective_adam_id();
                    am_api::add_tracks_to_library_playlist(
                        &playlist_id,
                        &[sid],
                        utok,
                        Some(sf),
                    )
                    .await
                }
                PlaybackBackend::QQMusic => {
                    let qq_track_id = if !track.id.trim().is_empty() {
                        track.id.clone()
                    } else {
                        track.catalog_id.clone().unwrap_or_default()
                    };
                    if qq_cookie.trim().is_empty() {
                        Err("请先在设置中粘贴 QQ 音乐 Cookie 后再收藏至歌单".to_string())
                    } else if qq_track_id.trim().is_empty()
                        || qq_api::is_qq_foreign_track_id(&qq_track_id)
                    {
                        Err("当前曲目非 QQ 音乐曲源，无法直接写入 QQ 歌单".to_string())
                    } else if playlist_id == "liked"
                        || playlist_id == "201"
                        || playlist_name.starts_with("我喜欢")
                    {
                        qq_api::like_or_unlike_song(&qq_track_id, true, &qq_cookie)
                            .await
                            .map(|_| ())
                    } else {
                        let tid = playlist_id.trim().parse::<u64>().unwrap_or(0);
                        if tid == 0 {
                            Err("无效的 QQ 音乐目标歌单 ID".to_string())
                        } else {
                            qq_api::add_or_remove_playlist_tracks(
                                0,
                                tid,
                                &[qq_track_id],
                                true,
                                &qq_cookie,
                            )
                            .await
                            .map(|_| ())
                        }
                    }
                }
                PlaybackBackend::KuGou => {
                    if !kugou_api::parse_kugou_cookie(&kg_cookie).has_auth() {
                        Err("请先在设置中登录酷狗账号后再收藏至歌单".to_string())
                    } else if kugou_api::parse_kugou_track_id(&track.id).is_none() {
                        Err("当前曲目非酷狗曲源，无法直接写入酷狗歌单".to_string())
                    } else if playlist_id == "liked" || playlist_name.starts_with("我喜欢") {
                        kugou_api::add_track_to_playlist(2, &track, &kg_cookie).await
                    } else if let Some(lid) = kugou_api::extract_playlist_listid(&playlist_id) {
                        kugou_api::add_track_to_playlist(lid, &track, &kg_cookie).await
                    } else {
                        Err("仅支持向自建或「我喜欢」酷狗歌单添加歌曲".to_string())
                    }
                }
                PlaybackBackend::Local => {
                    Err("本地与 NAS 音乐源暂不支持直接写入云端歌单".to_string())
                }
                PlaybackBackend::Bilibili => {
                    if bili_cookie.trim().is_empty() {
                        Err("请先在设置中登录 B 站账号后再收藏音频".to_string())
                    } else {
                        bilibili_api::deal_favorite_video(
                            &track.id,
                            &[playlist_id.clone()],
                            &[],
                            &bili_cookie,
                        )
                        .await
                    }
                }
                PlaybackBackend::Spotify => {
                    if sp_tok.is_empty() && !spotify_api::has_saved_session() {
                        Err("请先登录 Spotify 账号后再收藏至歌单".to_string())
                    } else if playlist_id == "liked" || playlist_id == "sp-liked" {
                        spotify_api::set_track_liked(&track.id, true, &sp_tok).await
                    } else {
                        spotify_api::add_to_playlist(
                            &playlist_id,
                            &[track.id.clone()],
                            &sp_tok,
                        )
                        .await
                    }
                }
                PlaybackBackend::CustomSource => {
                    Err("自定义音源暂不支持写入远端歌单，可右键直接下载歌曲到本地".to_string())
                }
                PlaybackBackend::ExternalSmtc => {
                    Err("外置 SMTC 模式下请先切换至对应音乐平台后端".to_string())
                }
            };
            match res {
                Ok(()) => {
                    let notice = format!(
                        "已将「{}」添加到歌单「{}」",
                        track.name, playlist_name
                    );
                    if backend.is_apple_music() {
                        let _ = tx.send(AsyncMsg::AmPlaylistTracksMutated {
                            playlist_id,
                            notice,
                        });
                    } else {
                        let _ = tx.send(AsyncMsg::BannerNotice(notice));
                    }
                }
                Err(e) => {
                    let _ = tx.send(AsyncMsg::BannerError(e));
                }
            }
            Self::post_ui_wake(hwnd);
        });
    }

    pub(in crate::app_ui) fn handle_action_go_to_album_by_name(&mut self, album_name: String, artist_name: String) {
        let is_local_ctx = self.is_current_nav_context_local();
        self.context_menu = None;
        self.show_more_popover = false;
        let clean_alb = album_name.trim().to_string();
        if clean_alb.is_empty() {
            self.set_banner("当前歌曲未包含专辑信息".to_string(), false);
            return;
        }
        let backend = if is_local_ctx {
            PlaybackBackend::Local
        } else {
            self.settings.playback_backend
        };
        let sf = self.settings.storefront.clone();
        let utok = non_empty_opt(&self.settings.user_token);
        let ne_ck = non_empty_opt(&self.settings.netease_cookie);
        let qq_ck = non_empty_opt(&self.settings.qq_cookie);
        let kg_ck = non_empty_opt(&self.settings.kugou_cookie);
        let local_sources = self.settings.local_sources.clone();
        let bili_ck = non_empty_opt(&self.settings.bili_cookie);
        let current_bili_bvid = self
            .smtc
            .adam_id
            .as_deref()
            .and_then(|aid| aid.strip_prefix("bili:"))
            .map(|rest| rest.split(':').next().unwrap_or("").to_string())
            .filter(|bv| bv.starts_with("BV") || bv.starts_with("bv"));
        let smtc_album_matches = self.smtc.album.trim().eq_ignore_ascii_case(&clean_alb);
        let sp_tok = self.settings.spotify_token.trim().to_string();
        let tx = self.tx.clone();
        let hwnd = self.wake_hwnd;
        self.set_banner(format!("正在打开专辑：{clean_alb}..."), false);
        self.rt.spawn(async move {
            let found: Option<(String, String, String)> = match backend {
                PlaybackBackend::NetEase => {
                    netease_api::resolve_album_by_name(&clean_alb, &artist_name, ne_ck.as_deref())
                        .await
                        .map(|(id, nm)| ("ne-album".to_string(), id, nm))
                }
                PlaybackBackend::QQMusic => {
                    qq_api::resolve_album_by_name(&clean_alb, &artist_name, qq_ck.as_deref())
                        .await
                        .map(|(id, nm)| ("qq-album".to_string(), id, nm))
                }
                PlaybackBackend::KuGou => kugou_api::search_catalog(&clean_alb, kg_ck.as_deref())
                    .await
                    .ok()
                    .and_then(|sr| sr.albums.into_iter().next())
                    .map(|a| (a.kind, a.id, a.title)),
                PlaybackBackend::Local => local_media::search_library(&local_sources, &clean_alb)
                    .await
                    .ok()
                    .and_then(|sr| sr.albums.into_iter().next())
                    .map(|a| (a.kind, a.id, a.title)),
                PlaybackBackend::Bilibili => {
                    if smtc_album_matches {
                        if let Some(bv) = current_bili_bvid {
                            Some(("bili-video".to_string(), bv, clean_alb.clone()))
                        } else {
                            bilibili_api::search(&clean_alb, bili_ck.as_deref())
                                .await
                                .ok()
                                .and_then(|sr| {
                                    sr.cards
                                        .into_iter()
                                        .find(|c| matches!(c.kind.as_str(), "bili-video" | "bili-season" | "bili-series"))
                                })
                                .map(|c| (c.kind, c.id, c.title))
                        }
                    } else {
                        bilibili_api::search(&clean_alb, bili_ck.as_deref())
                            .await
                            .ok()
                            .and_then(|sr| {
                                sr.cards
                                    .into_iter()
                                    .find(|c| matches!(c.kind.as_str(), "bili-video" | "bili-season" | "bili-series"))
                            })
                            .map(|c| (c.kind, c.id, c.title))
                    }
                }
                PlaybackBackend::Spotify => spotify_api::search(&clean_alb, &sp_tok)
                    .await
                    .ok()
                    .and_then(|sr| sr.albums.into_iter().next())
                    .map(|a| (a.kind, a.id, a.title)),
                _ => am_api::resolve_album_by_name(&clean_alb, &artist_name, &sf, utok)
                    .await
                    .map(|(id, nm)| ("albums".to_string(), id, nm)),
            };
            if let Some((kind, id, name)) = found {
                let _ = tx.send(AsyncMsg::ResolvedAlbumNav {
                    backend,
                    kind,
                    id,
                    name,
                });
            } else if get_active_playback_backend() == backend {
                let _ = tx.send(AsyncMsg::BannerError(format!(
                    "未在当前平台找到专辑「{clean_alb}」"
                )));
            }
            Self::post_ui_wake(hwnd);
        });
    }

    pub(in crate::app_ui) fn handle_action_start_playlist_transfer(&mut self) {
        let Some(ref mut tm) = self.transfer_modal else {
            return;
        };
        if tm.running || tm.source_tracks.is_empty() {
            return;
        }
        let target = tm.target_backend;
        let fallback_upload = target.is_apple_music() && tm.fallback_download_to_am_library;
        if target.is_apple_music()
            && !fallback_upload
            && self.settings.user_token.trim().is_empty()
        {
            tm.error_msg = Some("目标为 Apple Music 云端歌单，请先在设置中绑定 Media-User-Token".to_string());
            return;
        }
        if target == PlaybackBackend::NetEase && self.settings.netease_cookie.trim().is_empty() {
            tm.error_msg = Some("目标为网易云云端歌单，请先在设置中扫码或粘贴网易云 Cookie 登录".to_string());
            return;
        }
        let pl_title = tm.source_title.clone();
        let tracks = tm.source_tracks.clone();
        let total = tracks.len();
        self.cancel_playlist_transfer();
        let Some(ref mut tm) = self.transfer_modal else {
            return;
        };
        tm.running = true;
        tm.done = false;
        tm.completed = 0;
        tm.matched = 0;
        tm.fallback_imported = 0;
        tm.fallback_failed = 0;
        tm.current_track_name = format!("(0/{total}) 正在并发匹配...");
        tm.error_msg = None;
        tm.result_msg = None;
        tm.matched_tracks.clear();

        let gen = self.playlist_transfer_gen;
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let cancel_bg = std::sync::Arc::clone(&cancel);
        let sf = std::sync::Arc::new(self.settings.storefront.clone());
        let utok = std::sync::Arc::new(non_empty_opt(&self.settings.user_token));
        let ne_ck = std::sync::Arc::new(self.settings.netease_cookie.clone());
        let ne_q = self.settings.netease_quality;
        let qq_ck = std::sync::Arc::new(non_empty_opt(&self.settings.qq_cookie));
        let qq_q = self.settings.qq_quality;
        let sp_tok = std::sync::Arc::new(self.settings.spotify_token.trim().to_string());
        let sp_has_auth = !sp_tok.is_empty() || spotify_api::has_saved_session();
        let lib_hint = self.audio_prefs.library_location_url.clone();
        let tx = self.tx.clone();
        let hwnd = self.wake_hwnd;

        let handle = self.rt.spawn(async move {
            let tx_prog = tx.clone();
            let sf_m = std::sync::Arc::clone(&sf);
            let utok_m = std::sync::Arc::clone(&utok);
            let ne_ck_m = std::sync::Arc::clone(&ne_ck);
            let qq_ck_m = std::sync::Arc::clone(&qq_ck);
            let sp_tok_m = std::sync::Arc::clone(&sp_tok);
            let mut prog_throttle =
                PlaylistProgressThrottle::new(PLAYLIST_TRANSFER_PROGRESS_THROTTLE_MS);

            let matched_opt = match_playlist_tracks_with_unmatched(
                tracks,
                PLAYLIST_TRANSFER_CONCURRENCY,
                std::sync::Arc::clone(&cancel_bg),
                move |src| {
                    let sf_i = std::sync::Arc::clone(&sf_m);
                    let utok_i = std::sync::Arc::clone(&utok_m);
                    let ne_i = std::sync::Arc::clone(&ne_ck_m);
                    let qq_i = std::sync::Arc::clone(&qq_ck_m);
                    let sp_i = std::sync::Arc::clone(&sp_tok_m);
                    async move {
                        match target {
                            PlaybackBackend::AppleMusicNative
                            | PlaybackBackend::AppleMusicWeb => {
                                am_api::search_best_song_match(
                                    &src.name,
                                    &src.artist_name,
                                    src.duration_sec,
                                    sf_i.as_str(),
                                    (*utok_i).clone(),
                                )
                                .await
                            }
                            PlaybackBackend::NetEase => {
                                netease_api::search_best_song_match(
                                    &src.name,
                                    &src.artist_name,
                                    src.duration_sec,
                                    (!ne_i.is_empty()).then_some(ne_i.as_str()),
                                )
                                .await
                            }
                            PlaybackBackend::QQMusic => {
                                qq_api::search_best_song_match(
                                    &src.name,
                                    &src.artist_name,
                                    src.duration_sec,
                                    qq_i.as_deref(),
                                )
                                .await
                            }
                            PlaybackBackend::Spotify => {
                                spotify_api::search_best_song_match(
                                    &src.name,
                                    &src.artist_name,
                                    src.duration_sec,
                                    sp_i.as_str(),
                                )
                                .await
                            }
                            PlaybackBackend::ExternalSmtc
                            | PlaybackBackend::Local
                            | PlaybackBackend::Bilibili
                            | PlaybackBackend::KuGou
                            | PlaybackBackend::CustomSource => None,
                        }
                    }
                },
                move |completed, matched, tot, name, artist| {
                    if !prog_throttle.should_emit(completed, tot) {
                        return;
                    }
                    let _ = tx_prog.send(AsyncMsg::PlaylistTransferProgress {
                        gen,
                        completed,
                        matched,
                        fallback_imported: 0,
                        fallback_failed: 0,
                        total: tot,
                        current_name: format!("({completed}/{tot}) {name} - {artist}"),
                    });
                    Self::post_ui_wake(hwnd);
                },
            )
            .await;

            let Some((mut matched_tracks, unmatched_tracks)) = matched_opt else {
                return;
            };
            if cancel_bg.load(std::sync::atomic::Ordering::Acquire) {
                return;
            }

            if matched_tracks.is_empty() && !(fallback_upload && !unmatched_tracks.is_empty()) {
                let _ = tx.send(AsyncMsg::PlaylistTransferDone {
                    gen,
                    ok: false,
                    message: format!("未能在 {} 曲库中匹配到可导入歌曲", target.display_name()),
                    target_backend: target,
                    created_playlist_id: None,
                    matched_tracks,
                    fallback_imported: 0,
                    fallback_failed: 0,
                });
                Self::post_ui_wake(hwnd);
                return;
            }

            match target {
                PlaybackBackend::AppleMusicNative | PlaybackBackend::AppleMusicWeb => {
                    // Entry point #4 pre-upload cloud library check: before downloading &
                    // transcoding `unmatched_tracks`, check if any already exist in the
                    // user's iCloud Library (`fetch_library_songs_snapshot`)!
                    let mut still_unmatched: Vec<AgentTrackInput> = Vec::new();
                    let mut cloud_reused_ids: Vec<String> = Vec::new();
                    let mut cloud_reused_n = 0usize;
                    if fallback_upload && !unmatched_tracks.is_empty() {
                        if let Some(ref tok) = *utok {
                            let lib_snap = am_api::fetch_library_songs_snapshot(tok, sf.as_str())
                                .await
                                .unwrap_or_default();
                            let empty_ex = HashSet::new();
                            for src in unmatched_tracks {
                                if let Some(m) = am_api::match_library_song_in_snapshot(
                                    &lib_snap,
                                    &src.name,
                                    &src.artist_name,
                                    src.duration_sec,
                                    &empty_ex,
                                ) {
                                    cloud_reused_n += 1;
                                    cloud_reused_ids.push(m.library_id.clone());
                                    matched_tracks.push(AgentTrackInput {
                                        id: m.library_id.clone(),
                                        catalog_id: Some(m.library_id.clone()),
                                        kind: Some("library-songs".to_string()),
                                        name: m.title.clone(),
                                        artist_name: m.artist.clone(),
                                        album_name: m.album.clone(),
                                        duration_sec: if m.duration_sec > 0.5 {
                                            m.duration_sec
                                        } else {
                                            src.duration_sec
                                        },
                                        artwork_url: src.artwork_url.clone(),
                                        audio_traits: Vec::new(),
                                    });
                                } else {
                                    still_unmatched.push(src);
                                }
                            }
                        } else {
                            still_unmatched = unmatched_tracks;
                        }
                    } else {
                        still_unmatched = unmatched_tracks;
                    }

                    let matched_n = matched_tracks.len();
                    let mut created_pid: Option<String> = None;
                    let mut playlist_err: Option<String> = None;
                    let mut used_virtual_playlist = false;

                    if utok.is_some() && (!matched_tracks.is_empty() || fallback_upload) {
                        let mut ids: Vec<String> = matched_tracks
                            .iter()
                            .map(|t| t.effective_adam_id())
                            .filter(|s| !s.is_empty())
                            .collect();
                        for rid in &cloud_reused_ids {
                            if !ids.iter().any(|x| x == rid) {
                                ids.push(rid.clone());
                            }
                        }
                        match am_api::create_library_playlist(
                            &pl_title,
                            "由 AM Light 跨平台歌单复制导入",
                            &ids,
                            (*utok).clone(),
                            Some((*sf).clone()),
                        )
                        .await
                        {
                            Ok(pid) => {
                                if !pid.is_empty() {
                                    created_pid = Some(pid);
                                }
                            }
                            Err(e) => {
                                playlist_err = Some(e);
                            }
                        }
                    }

                    // Pure local virtual playlist fallback when `user_token` is absent OR
                    // cloud `create_library_playlist` failed with fallback upload enabled!
                    // Preserves BOTH matched Apple Music tracks (as `VerifiedSynced`) AND unmatched fallback tracks!
                    if created_pid.is_none()
                        && fallback_upload
                        && (!matched_tracks.is_empty() || !still_unmatched.is_empty())
                    {
                        let mut tmp_vpls = Vec::new();
                        let vp = am_import::create_virtual_playlist(&mut tmp_vpls, &pl_title);
                        let vp_id = vp.id.clone();
                        created_pid = Some(vp_id.clone());
                        used_virtual_playlist = true;
                        let _ = tx.send(AsyncMsg::AmVirtualPlaylistCreated(vp));
                        for mt in &matched_tracks {
                            let eff_id = mt.effective_adam_id();
                            let entry = am_import::AmPendingSyncEntry {
                                id: am_import::make_pending_entry_key(
                                    &mt.artist_name,
                                    &mt.name,
                                ),
                                title: mt.name.clone(),
                                artist: mt.artist_name.clone(),
                                album: mt.album_name.clone(),
                                duration_sec: mt.duration_sec,
                                artwork_url: mt.artwork_url.clone(),
                                staged_path: String::new(),
                                source_track_id: eff_id.clone(),
                                source_platform: "Apple Music".to_string(),
                                output_format: "AM".to_string(),
                                target_playlists: vec![(vp_id.clone(), pl_title.clone())],
                                linked_playlist_ids: Vec::new(),
                                auto_add_filename: String::new(),
                                pre_sync_existing_ids: Vec::new(),
                                last_error: String::new(),
                                added_at_unix: current_unix_sec(),
                                status: am_import::AmSyncVerifyStatus::VerifiedSynced,
                                synced_lib_id: (!eff_id.is_empty()).then_some(eff_id),
                            };
                            let _ = tx.send(AsyncMsg::AmPendingSyncUpserted(entry));
                        }
                        Self::post_ui_wake(hwnd);
                    }

                    let mut fb_imported = 0usize;
                    let mut fb_failed = 0usize;
                    let mut fb_alac = 0usize;
                    let mut fb_mp3 = 0usize;
                    let mut fb_vip_blocked = 0usize;

                    if fallback_upload && !still_unmatched.is_empty() {
                        let um_total = still_unmatched.len();
                        let import_cfg = std::sync::Arc::new(am_import::AmImportConfig {
                            netease_cookie: (!ne_ck.is_empty()).then_some((*ne_ck).clone()),
                            netease_quality: ne_q,
                            qq_cookie: (*qq_ck).clone(),
                            qq_quality: qq_q,
                            library_location_hint: lib_hint.clone(),
                            allow_other_streams: true,
                        });
                        let sem = std::sync::Arc::new(tokio::sync::Semaphore::new(2));
                        let mut jset = tokio::task::JoinSet::new();
                        for (u_idx, src) in still_unmatched.into_iter().enumerate() {
                            if cancel_bg.load(std::sync::atomic::Ordering::Acquire) {
                                jset.abort_all();
                                return;
                            }
                            let Ok(permit) = sem.clone().acquire_owned().await else {
                                break;
                            };
                            let cfg_c = std::sync::Arc::clone(&import_cfg);
                            let cancel_c = std::sync::Arc::clone(&cancel_bg);
                            jset.spawn(async move {
                                let _permit = permit;
                                let res =
                                    am_import::download_convert_and_import_track_to_am_library(
                                        &src, &cfg_c, cancel_c,
                                    )
                                    .await;
                                (u_idx, src, res)
                            });
                        }

                        let mut um_done = 0usize;
                        while let Some(joined) = jset.join_next().await {
                            if cancel_bg.load(std::sync::atomic::Ordering::Acquire) {
                                jset.abort_all();
                                return;
                            }
                            if let Ok((_, src, res)) = joined {
                                um_done += 1;
                                let status_tag = match res {
                                    Ok(ok_res) => {
                                        fb_imported += 1;
                                        if ok_res.converted_alac {
                                            fb_alac += 1;
                                        } else if ok_res.output_format == "MP3" {
                                            fb_mp3 += 1;
                                        }
                                        let mut target_pls = Vec::new();
                                        if let Some(ref cpid) = created_pid {
                                            target_pls.push((cpid.clone(), pl_title.clone()));
                                        }
                                        let entry = am_import::AmPendingSyncEntry {
                                            id: am_import::make_pending_entry_key(
                                                &ok_res.artist,
                                                &ok_res.title,
                                            ),
                                            title: ok_res.title.clone(),
                                            artist: ok_res.artist.clone(),
                                            album: if !ok_res.album.trim().is_empty() {
                                                ok_res.album.clone()
                                            } else {
                                                src.album_name.clone()
                                            },
                                            duration_sec: if ok_res.duration_sec > 0.5 {
                                                ok_res.duration_sec
                                            } else {
                                                src.duration_sec
                                            },
                                            artwork_url: ok_res
                                                .artwork_url
                                                .clone()
                                                .or_else(|| src.artwork_url.clone()),
                                            staged_path: ok_res
                                                .final_path
                                                .to_string_lossy()
                                                .to_string(),
                                            source_track_id: src.id.clone(),
                                            source_platform: ok_res
                                                .source_platform
                                                .to_string(),
                                            output_format: ok_res.output_format.clone(),
                                            target_playlists: target_pls,
                                            linked_playlist_ids: Vec::new(),
                                            auto_add_filename: String::new(),
                                            pre_sync_existing_ids: Vec::new(),
                                            last_error: String::new(),
                                            added_at_unix: current_unix_sec(),
                                            status: am_import::AmSyncVerifyStatus::PendingLocal,
                                            synced_lib_id: None,
                                        };
                                        let _ = tx.send(AsyncMsg::AmPendingSyncUpserted(entry));
                                        format!("已转 {} 加入混合歌单", ok_res.output_format)
                                    }
                                    Err(err) => {
                                        fb_failed += 1;
                                        if err.kind == am_import::AmImportFailureKind::VipTrialOnly {
                                            fb_vip_blocked += 1;
                                            "需会员/仅试听跳过".to_string()
                                        } else {
                                            "未找到完整流跳过".to_string()
                                        }
                                    }
                                };
                                let _ = tx.send(AsyncMsg::PlaylistTransferProgress {
                                    gen,
                                    completed: matched_n + um_done,
                                    matched: matched_n,
                                    fallback_imported: fb_imported,
                                    fallback_failed: fb_failed,
                                    total,
                                    current_name: format!(
                                        "未命中补录 ({um_done}/{um_total})：{} - {} [{status_tag}]",
                                        src.name, src.artist_name
                                    ),
                                });
                                Self::post_ui_wake(hwnd);
                            }
                        }
                        let staged_cnt = am_import::list_staged_am_auto_add_files(
                            lib_hint.as_deref(),
                        )
                        .len();
                        let _ = tx.send(AsyncMsg::AmAutoAddPendingCountUpdated(staged_cnt));
                    }

                    if let Some(e) = playlist_err {
                        if fb_imported == 0 && !used_virtual_playlist {
                            let _ = tx.send(AsyncMsg::PlaylistTransferDone {
                                gen,
                                ok: false,
                                message: e,
                                target_backend: target,
                                created_playlist_id: None,
                                matched_tracks,
                                fallback_imported: fb_imported,
                                fallback_failed: fb_failed,
                            });
                            Self::post_ui_wake(hwnd);
                            return;
                        }
                    }

                    let msg = if fb_imported > 0 || fb_failed > 0 || cloud_reused_n > 0 {
                        let fmt_part = match (fb_alac > 0, fb_mp3 > 0) {
                            (true, true) => format!("（ALAC {fb_alac} / MP3 {fb_mp3}）"),
                            (true, false) => format!("（无损 ALAC {fb_alac} 首）"),
                            (false, true) => format!("（MP3 {fb_mp3} 首）"),
                            (false, false) => String::new(),
                        };
                        let reuse_part = if cloud_reused_n > 0 {
                            format!("（含 {cloud_reused_n} 首复用云端资料库已有曲目）")
                        } else {
                            String::new()
                        };
                        let skip_part = if fb_vip_blocked > 0 {
                            format!("；{fb_failed} 首跳过（含 {fb_vip_blocked} 首受 VIP 限制）")
                        } else if fb_failed > 0 {
                            format!("；{fb_failed} 首未找到完整音源跳过")
                        } else {
                            String::new()
                        };
                        let vp_hint = if used_virtual_playlist {
                            " · 已保存为本地虚拟歌单（可在左侧栏直接打开播放与同步）"
                        } else if fb_imported > 0
                            && !am_import::is_apple_music_app_running()
                        {
                            " · 点击「同步至 Apple Music」即可导入并验证云端同步"
                        } else {
                            ""
                        };
                        format!(
                            "「{pl_title}」：曲库命中 {matched_n}/{total} 首{reuse_part}；自动转码待同步 {fb_imported} 首{fmt_part}{skip_part}{vp_hint}"
                        )
                    } else if used_virtual_playlist {
                        format!(
                            "已保存为本地虚拟歌单「{pl_title}」：成功收录 {matched_n}/{total} 首（可在左侧栏直接打开播放）"
                        )
                    } else {
                        format!(
                            "已复制至 Apple Music 云端歌单「{pl_title}」：成功导入 {matched_n}/{total} 首"
                        )
                    };
                    let _ = tx.send(AsyncMsg::PlaylistTransferDone {
                        gen,
                        ok: true,
                        message: msg,
                        target_backend: target,
                        created_playlist_id: created_pid,
                        matched_tracks,
                        fallback_imported: fb_imported,
                        fallback_failed: fb_failed,
                    });
                }
                PlaybackBackend::NetEase => {
                    let matched_n = matched_tracks.len();
                    match netease_api::create_playlist(&pl_title, ne_ck.as_str()).await {
                        Ok(pid) => {
                            let ids: Vec<String> =
                                matched_tracks.iter().map(|t| t.id.clone()).collect();
                            match netease_api::add_tracks_to_playlist(&pid, &ids, ne_ck.as_str()).await {
                                Ok(()) => {
                                    let _ = tx.send(AsyncMsg::PlaylistTransferDone {
                                        gen,
                                        ok: true,
                                        message: format!(
                                            "已复制至网易云歌单「{pl_title}」：成功导入 {matched_n}/{total} 首"
                                        ),
                                        target_backend: target,
                                        created_playlist_id: Some(pid),
                                        matched_tracks,
                                        fallback_imported: 0,
                                        fallback_failed: 0,
                                    });
                                }
                                Err(e) => {
                                    let _ = tx.send(AsyncMsg::PlaylistTransferDone {
                                        gen,
                                        ok: false,
                                        message: format!("已建歌单但写入曲目失败：{e}"),
                                        target_backend: target,
                                        created_playlist_id: Some(pid),
                                        matched_tracks,
                                        fallback_imported: 0,
                                        fallback_failed: 0,
                                    });
                                }
                            }
                        }
                        Err(e) => {
                            let _ = tx.send(AsyncMsg::PlaylistTransferDone {
                                gen,
                                ok: false,
                                message: e,
                                target_backend: target,
                                created_playlist_id: None,
                                matched_tracks,
                                fallback_imported: 0,
                                fallback_failed: 0,
                            });
                        }
                    }
                }
                PlaybackBackend::QQMusic => {
                    let matched_n = matched_tracks.len();
                    let _ = tx.send(AsyncMsg::PlaylistTransferDone {
                        gen,
                        ok: true,
                        message: format!(
                            "已在 QQ 音乐匹配成功 {matched_n}/{total} 首，点击下方按钮立即切换播放队列"
                        ),
                        target_backend: target,
                        created_playlist_id: None,
                        matched_tracks,
                        fallback_imported: 0,
                        fallback_failed: 0,
                    });
                }
                PlaybackBackend::Spotify => {
                    let matched_n = matched_tracks.len();
                    if sp_has_auth {
                        match spotify_api::create_playlist(&pl_title, sp_tok.as_str()).await {
                            Ok(pl) => {
                                let ids: Vec<String> =
                                    matched_tracks.iter().map(|t| t.id.clone()).collect();
                                match spotify_api::add_to_playlist(
                                    &pl.id,
                                    &ids,
                                    sp_tok.as_str(),
                                )
                                .await
                                {
                                    Ok(()) => {
                                        let _ = tx.send(AsyncMsg::PlaylistTransferDone {
                                            gen,
                                            ok: true,
                                            message: format!(
                                                "已复制至 Spotify 歌单「{pl_title}」：成功导入 {matched_n}/{total} 首"
                                            ),
                                            target_backend: target,
                                            created_playlist_id: Some(pl.id),
                                            matched_tracks,
                                            fallback_imported: 0,
                                            fallback_failed: 0,
                                        });
                                    }
                                    Err(e) => {
                                        let _ = tx.send(AsyncMsg::PlaylistTransferDone {
                                            gen,
                                            ok: false,
                                            message: format!("已建歌单但写入曲目失败：{e}"),
                                            target_backend: target,
                                            created_playlist_id: Some(pl.id),
                                            matched_tracks,
                                            fallback_imported: 0,
                                            fallback_failed: 0,
                                        });
                                    }
                                }
                            }
                            Err(e) => {
                                let _ = tx.send(AsyncMsg::PlaylistTransferDone {
                                    gen,
                                    ok: false,
                                    message: e,
                                    target_backend: target,
                                    created_playlist_id: None,
                                    matched_tracks,
                                    fallback_imported: 0,
                                    fallback_failed: 0,
                                });
                            }
                        }
                    } else {
                        let _ = tx.send(AsyncMsg::PlaylistTransferDone {
                            gen,
                            ok: true,
                            message: format!(
                                "已在 Spotify 匹配成功 {matched_n}/{total} 首（登录后可自动写入云端歌单）"
                            ),
                            target_backend: target,
                            created_playlist_id: None,
                            matched_tracks,
                            fallback_imported: 0,
                            fallback_failed: 0,
                        });
                    }
                }
                PlaybackBackend::ExternalSmtc
                | PlaybackBackend::Local
                | PlaybackBackend::Bilibili
                | PlaybackBackend::KuGou
                | PlaybackBackend::CustomSource => {}
            }
            Self::post_ui_wake(hwnd);
        });
        self.playlist_transfer_abort = Some(handle.abort_handle());
        self.playlist_transfer_cancel = Some(cancel);
    }

    pub(in crate::app_ui) fn active_theme_is_light(&self) -> bool {
        match self.settings.theme_mode {
            AppThemeMode::Dark => false,
            AppThemeMode::Light => true,
            AppThemeMode::System => Theme::is_light(),
        }
    }

    pub(in crate::app_ui) fn active_custom_bg_stop_rgb(&self) -> [u8; 3] {
        if !self.settings.custom_bg_gradient_enabled {
            return self.settings.custom_bg_color;
        }
        match self.active_custom_bg_stop {
            CustomBgGradientStop::Start => self.settings.custom_bg_color,
            CustomBgGradientStop::End => self.settings.custom_bg_gradient_end_color,
            CustomBgGradientStop::Mid => {
                self.settings.custom_bg_gradient_mid_color.unwrap_or_else(|| {
                    let s = self.settings.custom_bg_color;
                    let e = self.settings.custom_bg_gradient_end_color;
                    [
                        ((s[0] as u16 + e[0] as u16) / 2) as u8,
                        ((s[1] as u16 + e[1] as u16) / 2) as u8,
                        ((s[2] as u16 + e[2] as u16) / 2) as u8,
                    ]
                })
            }
        }
    }

    pub(in crate::app_ui) fn set_active_custom_bg_stop_rgb(&mut self, rgb: [u8; 3]) {
        if !self.settings.custom_bg_gradient_enabled {
            self.settings.custom_bg_color = rgb;
            return;
        }
        match self.active_custom_bg_stop {
            CustomBgGradientStop::Start => self.settings.custom_bg_color = rgb,
            CustomBgGradientStop::End => self.settings.custom_bg_gradient_end_color = rgb,
            CustomBgGradientStop::Mid => self.settings.custom_bg_gradient_mid_color = Some(rgb),
        }
    }

    pub(in crate::app_ui) fn apply_custom_bg_stop_channel(
        &mut self,
        ch: RgbChannel,
        bar: RectF,
        x: f32,
        commit: bool,
    ) {
        let t = ((x - bar.x) / bar.w.max(1.0)).clamp(0.0, 1.0);
        let mut rgb = self.active_custom_bg_stop_rgb();
        rgb[ch.index()] = (t * 255.0).round().clamp(0.0, 255.0) as u8;
        self.set_active_custom_bg_stop_rgb(rgb);
        self.settings.custom_bg_mode = CustomBgMode::SolidColor;
        if commit && self.wake_hwnd != 0 {
            self.save_settings();
        }
    }

    pub(in crate::app_ui) fn effective_desktop_lyrics_default_accent(&self) -> [u8; 3] {
        self.settings
            .theme_palette(self.active_theme_is_light())
            .accent_rgb
            .or(self.settings.custom_accent_rgb)
            .unwrap_or_else(|| {
                let acc = self.effective_playing_backend().accent_color();
                [
                    (acc.r * 255.0).round().clamp(0.0, 255.0) as u8,
                    (acc.g * 255.0).round().clamp(0.0, 255.0) as u8,
                    (acc.b * 255.0).round().clamp(0.0, 255.0) as u8,
                ]
            })
    }

    pub(in crate::app_ui) fn effective_theme_color_rgb(&self, target: ThemeColorTarget) -> [u8; 3] {
        let is_light = self.active_theme_is_light();
        match target {
            ThemeColorTarget::GlassTint => {
                self.settings.liquid_glass_tint_rgb.unwrap_or([255, 255, 255])
            }
            ThemeColorTarget::DesktopLyricsSung => self
                .settings
                .desktop_lyrics_sung_color
                .unwrap_or_else(|| self.effective_desktop_lyrics_default_accent()),
            ThemeColorTarget::DesktopLyricsUnsung => self
                .settings
                .desktop_lyrics_unsung_color
                .unwrap_or(crate::desktop_lyrics::DEFAULT_UNSUNG_RGB),
            _ => {
                let role = target.as_role().unwrap_or(ThemeColorRole::Accent);
                self.settings.theme_palette(is_light).effective_rgb(role, is_light)
            }
        }
    }

    pub(in crate::app_ui) fn handle_action_apply_theme_preset(&mut self, idx: usize) {
        let Some(preset) = THEME_PRESETS.get(idx) else {
            return;
        };
        let is_light = self.active_theme_is_light();
        let pal = preset.palette_for(is_light);
        *self.settings.theme_palette_mut(is_light) = pal;
        self.settings.custom_accent_rgb = pal.accent_rgb;
        self.settings.sync_theme_globals();
        self.sync_desktop_lyrics();
        if self.wake_hwnd != 0 {
            self.save_settings();
        }
    }

    pub(in crate::app_ui) fn handle_action_reset_custom_theme(&mut self) {
        let is_light = self.active_theme_is_light();
        *self.settings.theme_palette_mut(is_light) = CustomThemePalette::default();
        self.settings.custom_accent_rgb = None;
        self.settings.sync_theme_globals();
        self.sync_desktop_lyrics();
        if self.wake_hwnd != 0 {
            self.save_settings();
        }
    }

    pub(in crate::app_ui) fn handle_action_set_theme_color(
        &mut self,
        target: ThemeColorTarget,
        rgb: Option<[u8; 3]>,
    ) {
        let is_light = self.active_theme_is_light();
        match target {
            ThemeColorTarget::Accent => {
                self.settings.custom_accent_rgb = rgb;
                self.settings.custom_theme_dark.accent_rgb = rgb;
                self.settings.custom_theme_light.accent_rgb = rgb;
                self.settings.sync_theme_globals();
                self.sync_desktop_lyrics();
            }
            ThemeColorTarget::Canvas | ThemeColorTarget::Surface | ThemeColorTarget::Text => {
                if let Some(role) = target.as_role() {
                    self.settings.theme_palette_mut(is_light).set_slot(role, rgb);
                    self.settings.sync_theme_globals();
                }
            }
            ThemeColorTarget::GlassTint => {
                self.settings.liquid_glass_tint_rgb = rgb;
                if rgb.is_none() {
                    self.settings.liquid_glass_tint_alpha = default_liquid_glass_tint_alpha();
                }
            }
            ThemeColorTarget::DesktopLyricsSung => {
                self.settings.desktop_lyrics_sung_color = rgb;
                self.sync_desktop_lyrics();
            }
            ThemeColorTarget::DesktopLyricsUnsung => {
                self.settings.desktop_lyrics_unsung_color = rgb;
                self.sync_desktop_lyrics();
            }
        }
        if self.wake_hwnd != 0 {
            self.save_settings();
        }
    }

    pub(in crate::app_ui) fn handle_action_toggle_theme_color_rgb(&mut self, target: ThemeColorTarget) {
        match target {
            ThemeColorTarget::GlassTint => {
                self.glass_tint_rgb_expanded = !self.glass_tint_rgb_expanded
            }
            ThemeColorTarget::DesktopLyricsSung => {
                self.dl_sung_rgb_expanded = !self.dl_sung_rgb_expanded
            }
            ThemeColorTarget::DesktopLyricsUnsung => {
                self.dl_unsung_rgb_expanded = !self.dl_unsung_rgb_expanded
            }
            _ => self.accent_rgb_expanded = !self.accent_rgb_expanded,
        }
    }

    pub(in crate::app_ui) fn apply_theme_color_channel(
        &mut self,
        target: ThemeColorTarget,
        ch: RgbChannel,
        bar: RectF,
        x: f32,
        commit: bool,
    ) {
        let t = ((x - bar.x) / bar.w.max(1.0)).clamp(0.0, 1.0);
        let mut rgb = self.effective_theme_color_rgb(target);
        rgb[ch.index()] = (t * 255.0).round().clamp(0.0, 255.0) as u8;
        let is_light = self.active_theme_is_light();
        match target {
            ThemeColorTarget::Accent => {
                self.settings.custom_accent_rgb = Some(rgb);
                self.settings.custom_theme_dark.accent_rgb = Some(rgb);
                self.settings.custom_theme_light.accent_rgb = Some(rgb);
                self.settings.sync_theme_globals();
                self.sync_desktop_lyrics();
            }
            ThemeColorTarget::Canvas | ThemeColorTarget::Surface | ThemeColorTarget::Text => {
                if let Some(role) = target.as_role() {
                    self.settings
                        .theme_palette_mut(is_light)
                        .set_slot(role, Some(rgb));
                    self.settings.sync_theme_globals();
                }
            }
            ThemeColorTarget::GlassTint => {
                self.settings.liquid_glass_tint_rgb = Some(rgb);
            }
            ThemeColorTarget::DesktopLyricsSung => {
                self.settings.desktop_lyrics_sung_color = Some(rgb);
                self.sync_desktop_lyrics();
            }
            ThemeColorTarget::DesktopLyricsUnsung => {
                self.settings.desktop_lyrics_unsung_color = Some(rgb);
                self.sync_desktop_lyrics();
            }
        }
        if commit && self.wake_hwnd != 0 {
            self.save_settings();
        }
    }

    pub(in crate::app_ui) fn apply_liquid_glass_tint_alpha(
        &mut self,
        bar: RectF,
        x: f32,
        commit: bool,
    ) {
        let t = ((x - bar.x) / bar.w.max(1.0)).clamp(0.0, 1.0);
        let v = ((t * GlassUserTint::MAX_ALPHA) * 100.0).round() / 100.0;
        self.settings.liquid_glass_tint_alpha = GlassUserTint::clamped_alpha(v);
        if self.settings.liquid_glass_tint_rgb.is_none() {
            self.settings.liquid_glass_tint_rgb =
                Some(self.effective_theme_color_rgb(ThemeColorTarget::GlassTint));
        }
        if commit && self.wake_hwnd != 0 {
            self.save_settings();
        }
    }

    pub(in crate::app_ui) fn handle_open_comments_modal(&mut self) {
        self.open_comments_modal();
    }

    pub(in crate::app_ui) fn handle_comments_modal_action(&mut self, act: CommentsModalAction) {
        self.handle_comments_action(act);
    }

    /// Pushes a deduplicated snapshot to the independent floating desktop lyrics overlay thread.
    /// Zero work when disabled or unchanged.
    pub fn sync_desktop_lyrics(&mut self) -> bool {
        use crate::desktop_lyrics::{
            clamp_font_size, clamp_font_weight, clamp_glow_intensity, clamp_opacity,
            DesktopLyricsInputs, DesktopLyricsStyle, DEFAULT_UNSUNG_RGB,
        };

        let is_buffering = self.playback_loading
            || (!self.smtc_anchor_calibrated && self.playhead_anchor_sec <= 0.02);
        let playing = self.smtc.status == "Playing" && !is_buffering;
        let (anchor_sec, anchor_at) = if playing {
            (self.playhead_anchor_sec, self.playhead_anchor_inst)
        } else {
            (self.smtc.position_sec.max(0.0), self.playhead_anchor_inst)
        };
        let accent = self
            .settings
            .desktop_lyrics_sung_color
            .unwrap_or_else(|| self.effective_desktop_lyrics_default_accent());
        let unsung_color = self
            .settings
            .desktop_lyrics_unsung_color
            .unwrap_or(DEFAULT_UNSUNG_RGB);
        let lyrics_key = match self.current_lyrics.as_ref() {
            Some(l) => (self.current_lyrics_rev, l.lines.as_ptr() as usize, l.lines.len()),
            None => (self.current_lyrics_rev, 0, 0),
        };
        let show_translation = self.settings.desktop_lyrics_show_translation
            && !(self.settings.lyrics_auto_hide_trad_zh_translation
                && self.lyrics_view.current_lyrics_is_redundant_trad_zh);

        self.desktop_lyrics.sync(DesktopLyricsInputs {
            enabled: self.settings.desktop_lyrics_enabled,
            main_hwnd: self.wake_hwnd,
            lyrics: self.current_lyrics.as_ref(),
            lyrics_key,
            title: &self.smtc.title,
            artist: &self.smtc.artist,
            playing,
            anchor_sec,
            anchor_at,
            style: DesktopLyricsStyle {
                font_size: clamp_font_size(self.settings.desktop_lyrics_font_size),
                font_weight: clamp_font_weight(self.settings.desktop_lyrics_font_weight),
                opacity: clamp_opacity(self.settings.desktop_lyrics_opacity),
                show_translation,
                single_line: self.settings.desktop_lyrics_single_line,
                align: self.settings.desktop_lyrics_align,
                locked: self.settings.desktop_lyrics_locked,
                above_taskbar: self.settings.desktop_lyrics_above_taskbar,
                accent,
                unsung_color,
                outline_enabled: self.settings.desktop_lyrics_outline_enabled,
                float_enabled: self.settings.desktop_lyrics_float_enabled,
                glow_enabled: self.settings.desktop_lyrics_glow_enabled,
                glow_intensity: clamp_glow_intensity(self.settings.desktop_lyrics_glow_intensity),
                multi_vocal_enabled: self.settings.desktop_lyrics_multi_vocal_enabled,
            },
            fonts: crate::desktop_lyrics::DesktopLyricsFonts {
                base_path: self
                    .settings
                    .lyrics_font_style
                    .lyrics_custom_font_path
                    .clone(),
                base_family: self
                    .settings
                    .lyrics_font_style
                    .lyrics_custom_font_family
                    .clone(),
                latin_path: self
                    .settings
                    .lyrics_font_style
                    .lyrics_latin_custom_font_path
                    .clone(),
                latin_family: self
                    .settings
                    .lyrics_font_style
                    .lyrics_latin_custom_font_family
                    .clone(),
                language_fonts: self.settings.lyrics_font_style.language_fonts.clone(),
            },
            pos: self.settings.desktop_lyrics_pos,
        })
    }

    /// Routes commands posted from the floating desktop lyrics overlay back into `AppUi`.
    pub fn handle_desktop_lyrics_command(
        &mut self,
        cmd: crate::desktop_lyrics::DesktopLyricsCommand,
        lparam: isize,
    ) {
        use crate::desktop_lyrics::{
            clamp_font_size, unpack_screen_pos, DesktopLyricsCommand, FONT_SIZE_STEP,
        };
        match cmd {
            DesktopLyricsCommand::Prev => self.execute_action(UiAction::PrevTrack),
            DesktopLyricsCommand::PlayPause => self.execute_action(UiAction::TogglePlayPause),
            DesktopLyricsCommand::Next => self.execute_action(UiAction::NextTrack),
            DesktopLyricsCommand::FontDown => {
                let next =
                    clamp_font_size(self.settings.desktop_lyrics_font_size - FONT_SIZE_STEP);
                self.execute_action(UiAction::SetDesktopLyricsFontSize(next));
            }
            DesktopLyricsCommand::FontUp => {
                let next =
                    clamp_font_size(self.settings.desktop_lyrics_font_size + FONT_SIZE_STEP);
                self.execute_action(UiAction::SetDesktopLyricsFontSize(next));
            }
            DesktopLyricsCommand::Lock => {
                self.execute_action(UiAction::SetDesktopLyricsLocked(true));
            }
            DesktopLyricsCommand::Close => {
                if self.settings.desktop_lyrics_enabled {
                    self.execute_action(UiAction::ToggleDesktopLyrics);
                }
            }
            DesktopLyricsCommand::Moved => {
                let pos = unpack_screen_pos(lparam);
                if self.settings.desktop_lyrics_pos != Some(pos) {
                    self.settings.desktop_lyrics_pos = Some(pos);
                    self.desktop_lyrics.record_overlay_pos(pos);
                    if self.wake_hwnd != 0 {
                        self.save_settings();
                    }
                }
            }
        }
        self.sync_desktop_lyrics();
    }
}
