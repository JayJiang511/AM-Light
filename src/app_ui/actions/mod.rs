mod handlers;

use super::*;

impl AppUi {
    pub fn execute_action(&mut self, act: UiAction) {
        crate::watchdog::record_ui_action(ui_action_label(&act));
        let _busy_action = crate::watchdog::begin_ui_busy(crate::watchdog::UiStage::Action, 0);
        if !matches!(
            &act,
            UiAction::FocusNetworkProxyUrl(_) | UiAction::SaveNetworkProxyUrl(_)
        ) {
            self.network_proxy_editor = None;
        }
        match act {
            UiAction::SwallowClick => {}
            UiAction::WindowMinimize => {
                if self.wake_hwnd != 0 {
                    unsafe {
                        let hw = windows::Win32::Foundation::HWND(
                            self.wake_hwnd as *mut std::ffi::c_void,
                        );
                        let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                            Some(hw),
                            windows::Win32::UI::WindowsAndMessaging::WM_SYSCOMMAND,
                            windows::Win32::Foundation::WPARAM(
                                windows::Win32::UI::WindowsAndMessaging::SC_MINIMIZE as usize,
                            ),
                            windows::Win32::Foundation::LPARAM(0),
                        );
                    }
                }
            }
            UiAction::WindowToggleMaximize => {
                if self.is_window_fullscreen {
                    let _ = self.set_fullscreen_mode(false);
                    return;
                }
                if self.wake_hwnd != 0 {
                    unsafe {
                        let hw = windows::Win32::Foundation::HWND(
                            self.wake_hwnd as *mut std::ffi::c_void,
                        );
                        let zoomed =
                            windows::Win32::UI::WindowsAndMessaging::IsZoomed(hw).as_bool();
                        let sc = if zoomed {
                            windows::Win32::UI::WindowsAndMessaging::SC_RESTORE
                        } else {
                            windows::Win32::UI::WindowsAndMessaging::SC_MAXIMIZE
                        };
                        let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                            Some(hw),
                            windows::Win32::UI::WindowsAndMessaging::WM_SYSCOMMAND,
                            windows::Win32::Foundation::WPARAM(sc as usize),
                            windows::Win32::Foundation::LPARAM(0),
                        );
                    }
                }
            }
            UiAction::WindowClose => {
                let _ = self.request_close_window();
            }
            UiAction::ToggleFullscreen => {
                let _ = self.toggle_fullscreen();
            }
            UiAction::ToggleMinimalMode => {
                self.set_minimal_mode(!self.minimal_mode);
            }
            UiAction::ExitMinimalModeAndOpenLyrics => {
                let exiting_from_narrow =
                    self.minimal_mode && self.last_win_w < Theme::WINDOW_MIN_WIDTH - 0.5;
                if self.minimal_mode {
                    self.set_minimal_mode(false);
                }
                self.pending_open_lyrics_after_minimal_exit = exiting_from_narrow;
                if !self.show_lyrics_overlay {
                    self.execute_action(UiAction::ToggleLyricsOverlay);
                }
                if self.pending_open_lyrics_after_minimal_exit {
                    // Hold the visual expand animation at 0.0 until the Win32 restore resize widens
                    // the window to its normal minimum width.
                    self.lyrics_open_spring.snap(0.0);
                }
            }
            UiAction::ToggleMinimalSectionDiscover => {
                self.minimal_sec_discover_open = !self.minimal_sec_discover_open;
                let t = if self.minimal_sec_discover_open { 1.0 } else { 0.0 };
                self.minimal_sec_discover_spring.target = t;
                if self.settings.reduce_motion {
                    self.minimal_sec_discover_spring.snap(t);
                }
            }
            UiAction::ToggleMinimalSectionLibrary => {
                self.minimal_sec_library_open = !self.minimal_sec_library_open;
                let t = if self.minimal_sec_library_open { 1.0 } else { 0.0 };
                self.minimal_sec_library_spring.target = t;
                if self.settings.reduce_motion {
                    self.minimal_sec_library_spring.snap(t);
                }
            }
            UiAction::ToggleMinimalSectionPlaylists => {
                self.minimal_sec_playlists_open = !self.minimal_sec_playlists_open;
                let t = if self.minimal_sec_playlists_open { 1.0 } else { 0.0 };
                self.minimal_sec_playlists_spring.target = t;
                if self.settings.reduce_motion {
                    self.minimal_sec_playlists_spring.snap(t);
                }
            }
            UiAction::ToggleMinimalSectionBiliSeasons => {
                self.minimal_sec_bili_seasons_open = !self.minimal_sec_bili_seasons_open;
                let t = if self.minimal_sec_bili_seasons_open { 1.0 } else { 0.0 };
                self.minimal_sec_bili_seasons_spring.target = t;
                if self.settings.reduce_motion {
                    self.minimal_sec_bili_seasons_spring.snap(t);
                }
            }
            UiAction::MinimalOpenRoute(target_route) => {
                self.minimal_open_route(target_route);
            }
            UiAction::MinimalNavigateBack => {
                self.minimal_navigate_back();
            }
            UiAction::Navigate(r) => self.navigate_to(r),
            UiAction::OpenContainerFromCard {
                kind,
                id,
                title_hint,
                artwork_url,
                motion_video_url,
                card_rect,
                card_radius,
            } => {
                if kind == "stations"
                    || kind == "station"
                    || kind == "songs"
                    || kind == "ne-station"
                    || kind == "kg-fm"
                {
                    self.execute_action(UiAction::PlayContainer {
                        kind,
                        id,
                        shuffle: false,
                    });
                    return;
                }
                if matches!(
                    &self.route,
                    PageRoute::ContainerDetail { id: cur_id, kind: cur_kind, .. }
                        if cur_id == &id && cur_kind == &kind
                ) {
                    return;
                }
                let prev_underlay_palette =
                    if matches!(self.route, PageRoute::ContainerDetail { .. }) {
                        self.album_bg_expand
                            .as_ref()
                            .filter(|ab| !ab.is_closing && self.album_bg_expand_spring.value > 0.05)
                            .map(|ab| ab.palette)
                    } else {
                        None
                    };
                self.pending_detail_id = id.clone();
                self.pending_detail_title = title_hint.clone();
                self.pending_detail_artwork = artwork_url.clone();
                self.pending_detail_motion_url = motion_video_url;
                self.cover_return_anim = None;
                if !self.settings.reduce_motion && card_rect.w > 10.0 && card_rect.h > 10.0 {
                    self.cover_launch_anim = Some(CoverLaunchAnimState {
                        target_id: id.clone(),
                        artwork_url: artwork_url.clone(),
                        from_rect: card_rect,
                        from_radius: card_radius,
                        started_at: Instant::now(),
                        duration_sec: 0.38,
                        shown_loading_skeleton: false,
                    });
                } else {
                    self.cover_launch_anim = None;
                }
                if card_rect.w > 10.0 && card_rect.h > 10.0 {
                    let initial_palette = prev_underlay_palette.unwrap_or([
                        Color::rgb(44, 34, 54),
                        Color::rgb(64, 44, 78),
                        Color::rgb(30, 26, 40),
                        Color::rgb(82, 54, 96),
                    ]);
                    self.album_bg_expand = Some(AlbumBgExpandState {
                        target_id: id.clone(),
                        artwork_url,
                        origin_rect: card_rect,
                        origin_radius: card_radius,
                        origin_from_card: true,
                        palette: initial_palette,
                        palette_resolved: false,
                        underlay_palette: prev_underlay_palette,
                        palette_transitioning: false,
                        is_closing: false,
                    });
                    if self.settings.reduce_motion {
                        self.album_bg_expand_spring.snap(1.0);
                    } else {
                        self.album_bg_expand_spring = lyrics::Spring1D::new(0.0, 1.0, 320.0, 34.0);
                        self.album_bg_expand_spring.target = 1.0;
                    }
                }
                self.navigate_to(PageRoute::ContainerDetail {
                    kind,
                    id,
                    title_hint,
                });
            }
            UiAction::CoverFlowSelect(idx) => {
                if self.route == PageRoute::LibPlaylists {
                    let count = self.playlist_cover_flow_count();
                    if count > 0 {
                        self.playlists_cover_flow_target = idx.clamp(0, (count - 1) as i32);
                        if self.settings.reduce_motion {
                            self.playlists_cover_flow_index =
                                self.playlists_cover_flow_target as f32;
                        }
                    }
                } else {
                    let count = self.lib_cards.get("albums").map(|v| v.len()).unwrap_or(0);
                    if count > 0 {
                        self.cover_flow_target = idx.clamp(0, (count - 1) as i32);
                        if self.settings.reduce_motion {
                            self.cover_flow_index = self.cover_flow_target as f32;
                        }
                    }
                }
            }
            UiAction::ToggleAlbumsCoverFlow => {
                if self.route == PageRoute::LibPlaylists {
                    self.playlists_cover_flow = !self.playlists_cover_flow;
                    if self.playlists_cover_flow {
                        let count = self.playlist_cover_flow_count();
                        let max_i = count.saturating_sub(1) as i32;
                        self.playlists_cover_flow_target =
                            self.playlists_cover_flow_target.clamp(0, max_i);
                        self.playlists_cover_flow_index =
                            self.playlists_cover_flow_target as f32;
                    }
                } else {
                    self.albums_cover_flow = !self.albums_cover_flow;
                    if self.albums_cover_flow {
                        let count = self.lib_cards.get("albums").map(|v| v.len()).unwrap_or(0);
                        let max_i = count.saturating_sub(1) as i32;
                        self.cover_flow_target = self.cover_flow_target.clamp(0, max_i);
                        self.cover_flow_index = self.cover_flow_target as f32;
                    }
                }
            }
            UiAction::NavigateBack => {
                self.handle_action_navigate_back();
            }
            UiAction::ToggleSidebar => {
                if self.last_win_w > 0.0 && self.last_win_w < Theme::SIDEBAR_AUTO_COLLAPSE_WIDTH {
                    self.narrow_sidebar_overlay_open = !self.narrow_sidebar_overlay_open;
                    self.sidebar_open_spring.target =
                        if self.narrow_sidebar_overlay_open { 1.0 } else { 0.0 };
                } else {
                    self.settings.sidebar_collapsed = !self.settings.sidebar_collapsed;
                    self.sidebar_open_spring.target = if self.settings.sidebar_collapsed {
                        0.0
                    } else {
                        1.0
                    };
                    if self.wake_hwnd != 0 {
                        self.save_settings();
                    }
                }
            }
            UiAction::CloseNarrowSidebarOverlay => {
                self.narrow_sidebar_overlay_open = false;
                if self.last_win_w < Theme::SIDEBAR_AUTO_COLLAPSE_WIDTH {
                    self.sidebar_open_spring.target = 0.0;
                }
            }
            UiAction::ToggleSidebarEdit => {
                self.sidebar_edit_mode = !self.sidebar_edit_mode;
                self.sidebar_edit_spring.target = if self.sidebar_edit_mode { 1.0 } else { 0.0 };
            }
            UiAction::ToggleSidebarItemHidden(k) => {
                if let Some(pos) = self.settings.hidden_sidebar_keys.iter().position(|x| x == &k) {
                    self.settings.hidden_sidebar_keys.remove(pos);
                } else {
                    self.settings.hidden_sidebar_keys.push(k);
                }
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            UiAction::ToggleSectionLibrary => {
                self.sec_library_open = !self.sec_library_open;
                self.sec_library_spring.target = if self.sec_library_open { 1.0 } else { 0.0 };
            }
            UiAction::ToggleSectionPlaylists => {
                self.sec_playlists_open = !self.sec_playlists_open;
                self.sec_playlists_spring.target = if self.sec_playlists_open { 1.0 } else { 0.0 };
            }
            UiAction::ToggleSectionBiliSeasons => {
                self.sec_bili_seasons_open = !self.sec_bili_seasons_open;
                let t = if self.sec_bili_seasons_open { 1.0 } else { 0.0 };
                self.sec_bili_seasons_spring.target = t;
                if self.settings.reduce_motion {
                    self.sec_bili_seasons_spring.snap(t);
                }
            }
            UiAction::FocusSearch => {
                self.search_focused = true;
                self.search_cursor = self.search_query.len();
                if self.route != PageRoute::Search {
                    self.navigate_to(PageRoute::Search);
                }
            }
            UiAction::ClearSearch => {
                if let Some(h) = self.search_debounce_abort.take() {
                    h.abort();
                }
                self.cancel_in_flight_search();
                self.search_query.clear();
                self.search_cursor = 0;
                self.search_sel_anchor = None;
                self.search_scroll_x = 0.0;
                self.search_char_xs = vec![(0, 0.0)];
                self.search_char_xs_query.clear();
                self.last_search_typed = None;
                self.last_dispatched_query.clear();
                self.search_completed_query.clear();
                self.search_error = None;
                self.search_artists.clear();
                self.search_albums.clear();
                self.search_playlists.clear();
                self.search_songs.clear();
                self.search_local_cards.clear();
                self.search_local_songs.clear();
                self.search_results_rev = self.search_results_rev.wrapping_add(1);
                self.search_focused = true;
            }
            UiAction::SetSearchFilter(f) => {
                self.search_filter = f;
                self.scroll_y = 0.0;
                self.scroll_target_y = 0.0;
                self.scroll_vel_y = 0.0;
            }
            UiAction::SetArtistReleaseTab(tab) => {
                let max_tab = self
                    .detail_data
                    .as_ref()
                    .map(|d| d.release_sections.len())
                    .unwrap_or(0);
                self.artist_release_tab = tab.min(max_tab);
                self.detail_data_rev = self.detail_data_rev.wrapping_add(1);
            }
            UiAction::RunSearchQuery(q) => {
                let clean = q.trim().to_string();
                if !clean.is_empty() {
                    self.search_query = clean.clone();
                    self.search_cursor = clean.len();
                    self.search_sel_anchor = None;
                    self.search_focused = false;
                    self.dispatch_search(clean);
                }
            }
            UiAction::ClearRecentSearches => {
                self.search_recent_queries.clear();
            }
            UiAction::PlayContainer { kind, id, shuffle } => {
                self.handle_action_play_container(kind, id, shuffle);
            }
            UiAction::PlayDetailTracks {
                start_index,
                shuffle,
            } => {
                let Some(ref detail) = self.detail_data else {
                    return;
                };
                let det_id = detail.id.clone();
                let list = self.detail_tracks_sorted();
                if list.is_empty() {
                    return;
                }
                if shuffle {
                    self.apply_shuffle_mode(true);
                }
                let idx = if (shuffle || (self.shuffle_on && start_index == 0)) && list.len() > 1 {
                    random_start_index(list.len())
                } else {
                    start_index.min(list.len() - 1)
                };
                self.play_tracklist_unified(list, idx, Some(det_id));
            }
            UiAction::PlayTrackList { source, index } => {
                let is_local_music_source = matches!(source, TrackListSource::LocalMusicSongs);
                let list = match source {
                    TrackListSource::HomeSongs => self.home_songs.clone(),
                    TrackListSource::SearchSongs => self.search_songs.clone(),
                    TrackListSource::SearchLocalSongs => self.search_local_songs.clone(),
                    TrackListSource::LibrarySongs => self.lib_songs_with_hybrid(),
                    TrackListSource::LocalMusicSongs => self.filtered_local_songs(),
                    TrackListSource::DetailTracks => self.detail_tracks_sorted(),
                };
                if !list.is_empty() {
                    let idx = index.min(list.len() - 1);
                    let clicked = list[idx].clone();
                    // Check NetEase availability / VIP trial notice before starting playback
                    if clicked.id.starts_with("ne:") {
                        let acc = netease_api::inspect_ne_track_access(&clicked);
                        match acc.play {
                            netease_api::NePlayAccess::Unavailable => {
                                self.set_banner(
                                    format!("「{}」在网易云暂无版权，无法播放", clicked.name),
                                    true,
                                );
                                return;
                            }
                            netease_api::NePlayAccess::TrialOnly => {
                                let msg = if acc.is_paid_album {
                                    format!(
                                        "「{}」为网易云数字专辑，当前仅可试听片段且不可下载完整音频",
                                        clicked.name
                                    )
                                } else {
                                    format!(
                                        "「{}」需要网易云黑胶 VIP，当前仅可试听片段且不可下载完整音频（可在设置登录 VIP 账号）",
                                        clicked.name
                                    )
                                };
                                self.set_banner(msg, false);
                            }
                            netease_api::NePlayAccess::Full => {}
                        }
                    }
                    if is_local_music_source {
                        self.play_tracks_async_for_backend(
                            list,
                            idx,
                            None,
                            Some(PlaybackBackend::Local),
                        );
                    } else {
                        self.play_tracklist_unified(list, idx, None);
                    }
                }
            }
            UiAction::PlaySingleTrack(tr) => {
                self.play_tracks_async(vec![tr], 0);
            }
            UiAction::AddContainerToLibrary { kind, id } => {
                self.add_to_library_async(kind, id);
            }
            UiAction::AddSongToLibrary(id) => {
                self.add_to_library_async("songs".to_string(), id);
            }
            UiAction::TogglePlayPause => {
                self.control_player("toggle", None);
            }
            UiAction::PrevTrack => {
                self.control_player("prev", None);
            }
            UiAction::NextTrack => {
                self.control_player("next", None);
                if self.netease_personal_fm_active {
                    self.maybe_refill_netease_personal_fm();
                }
            }
            UiAction::SeekRatio(ratio) => {
                if self.smtc.duration_sec > 0.5 {
                    let sec = ratio.clamp(0.0, 1.0) * self.smtc.duration_sec;
                    self.smtc.position_sec = sec;
                    self.playhead_anchor_sec = sec;
                    self.playhead_anchor_inst = Instant::now();
                    // P2-7: Immediately fold manual wheel scroll offset & release 3.2s scroll lock on progress click seek.
                    self.lyrics_view.release_user_scroll_for_seek();
                    self.lyrics_view.animator.reset_word_clamps();
                    self.sync_bili_video_stage_track_and_clock(true);
                    self.control_player("seek", Some(sec));
                }
            }
            UiAction::SetVolumeRatio(vol) => {
                let v = if vol.is_finite() {
                    vol.clamp(0.0, 1.0)
                } else {
                    self.settings.playback_volume.clamp(0.0, 1.0)
                };
                self.settings.playback_volume = v;
                self.smtc.volume = Some(v);
                am_agent::set_saved_volume(v);
                native_player::set_saved_volume(v);
                web_am_player::set_saved_volume(v);
                spotify_player::set_saved_volume(v);
                let dragging_vol = matches!(
                    self.active_drag,
                    Some(ActiveDrag::LyricsVolume(_) | ActiveDrag::PopoverVolume(_))
                );
                if self.wake_hwnd != 0 && !dragging_vol {
                    self.save_settings();
                }
                let backend = self.effective_playing_backend();
                let sp_tok = non_empty_opt(&self.settings.spotify_token);
                let tx = self.tx.clone();
                let hwnd = self.wake_hwnd;
                self.rt.spawn(async move {
                    let res = match backend {
                        PlaybackBackend::NetEase
                        | PlaybackBackend::QQMusic
                        | PlaybackBackend::KuGou
                        | PlaybackBackend::Local
                        | PlaybackBackend::Bilibili
                        | PlaybackBackend::CustomSource => {
                            tokio::task::spawn_blocking(move || native_player::control("volume", Some(v)))
                                .await
                                .map_err(|e| e.to_string())
                                .and_then(|r| r)
                        }
                        PlaybackBackend::AppleMusicWeb => {
                            web_am_player::control("volume", Some(v)).await
                        }
                        PlaybackBackend::Spotify => {
                            spotify_player::control("volume", Some(v), sp_tok.as_deref()).await
                        }
                        PlaybackBackend::AppleMusicNative => {
                            tokio::task::spawn_blocking(move || am_agent::control("volume", Some(v)))
                                .await
                                .map_err(|e| e.to_string())
                                .and_then(|r| r)
                        }
                        PlaybackBackend::ExternalSmtc => return,
                    };
                    if let Ok(st) = res {
                        let _ = tx.send(AsyncMsg::PlaybackUpdated(st));
                        Self::post_ui_wake(hwnd);
                    }
                });
            }
            UiAction::ScrubMiniPlayerSeek(bar) => {
                let ratio = ((self.mouse_pos.0 - bar.x) / bar.w.max(1.0)).clamp(0.0, 1.0) as f64;
                self.execute_action(UiAction::SeekRatio(ratio));
            }
            UiAction::ScrubPopoverVolume(bar) => {
                let ratio = ((self.mouse_pos.0 - bar.x) / bar.w.max(1.0)).clamp(0.0, 1.0) as f64;
                self.execute_action(UiAction::SetVolumeRatio(ratio));
            }
            UiAction::ScrubPageScrollbar { track, thumb } => {
                let grab = compute_scrollbar_grab_offset(thumb, self.mouse_pos.1);
                let target = scrub_scroll_y_from_pointer(
                    track,
                    thumb.h,
                    grab,
                    self.mouse_pos.1,
                    self.max_scroll_y,
                );
                self.scroll_y = target;
                self.scroll_target_y = target;
                self.scroll_vel_y = 0.0;
                self.page_scrollbar
                    .note_scroll_activity(self.settings.reduce_motion);
            }
            UiAction::ScrubAlphaIndex(strip_rect) => {
                self.apply_alpha_index_scrub(strip_rect, self.mouse_pos.1);
            }
            UiAction::ScrubBinauralWidth(bar) => {
                let t = ((self.mouse_pos.0 - bar.x) / bar.w.max(1.0)).clamp(0.0, 1.0);
                self.execute_action(UiAction::AdjustBinauralWidth(0.60 + t * 1.00));
            }
            UiAction::ScrubBinauralRoom(bar) => {
                let t = ((self.mouse_pos.0 - bar.x) / bar.w.max(1.0)).clamp(0.0, 1.0);
                self.execute_action(UiAction::AdjustBinauralRoom(t * 0.80));
            }
            UiAction::ToggleShuffleMode => {
                self.apply_shuffle_mode(!self.shuffle_on);
            }
            UiAction::ToggleRepeatMode => {
                self.apply_repeat_mode(self.repeat_mode.cycle());
            }
            UiAction::ToggleLyricsOverlay => {
                self.show_lyrics_overlay = !self.show_lyrics_overlay;
                if self.show_lyrics_overlay
                    && self.current_lyrics.is_none()
                    && !self.lyrics_loading
                    && !self.lyrics_view.show_queue
                {
                    // Snap centered cover layout immediately on idle Lyrics open (no diagonal slide jump!)
                    self.lyrics_view.center_layout_spring.snap(1.0);
                }
                self.show_queue_popover = false;
                self.show_more_popover = false;
                self.show_output_device_popover = false;
                self.sync_fullscreen_eligibility();
                self.update_viz_subscription();
            }
            UiAction::ToggleQueuePopover => {
                self.show_queue_popover = !self.show_queue_popover;
                self.show_more_popover = false;
                if self.show_queue_popover {
                    Self::trigger_open_spring(
                        &mut self.queue_popover_open_spring,
                        self.settings.reduce_motion,
                    );
                    let q = self.active_queue_tracks();
                    let cur_idx = self
                        .smtc
                        .adam_id
                        .as_deref()
                        .and_then(|aid| q.iter().position(|t| t.effective_adam_id() == aid))
                        .unwrap_or(0);
                    let content_h = (q.len() as f32) * 40.0;
                    let max_scroll = (content_h - 292.0).max(0.0);
                    self.queue_max_scroll_y = max_scroll;
                    let init_q = ((cur_idx as f32) * 40.0 - 108.0).clamp(0.0, max_scroll);
                    self.queue_scroll_y = init_q;
                    self.queue_scroll_target_y = init_q;
                    self.queue_scroll_vel_y = 0.0;
                }
            }
            UiAction::ToggleMorePopover => {
                self.show_more_popover = !self.show_more_popover;
                self.show_queue_popover = false;
                if self.show_more_popover {
                    self.more_popover_artist_submenu_open = false;
                    self.more_popover_submenu_scroll_y = 0.0;
                    self.more_popover_submenu_open_spring.snap(0.0);
                    self.more_popover_anim_t = if self.settings.reduce_motion { 1.0 } else { 0.0 };
                    Self::trigger_open_spring(
                        &mut self.more_popover_open_spring,
                        self.settings.reduce_motion,
                    );
                } else {
                    self.more_popover_artist_submenu_open = false;
                }
            }
            UiAction::JumpQueueIndex(idx) => {
                let (q, insert_at, base) = self.active_queue_tracks_with_offset();
                let pn_len = self.play_next_queue.len();
                if let Some(target) = resolve_queue_jump_target(idx, insert_at, pn_len, base.len()) {
                    self.show_queue_popover = false;
                    if self.hybrid_queue_active {
                        match target {
                            QueueJumpTarget::PlayNext(pn_idx) => {
                                if let Some(tr) = self.play_next_queue.remove(pn_idx) {
                                    self.play_next_queue_ver =
                                        self.play_next_queue_ver.wrapping_add(1);
                                    let be =
                                        track_playback_backend(&tr, self.settings.playback_backend);
                                    self.play_tracks_async_for_backend_ex(
                                        vec![tr],
                                        0,
                                        None,
                                        Some(be),
                                        true,
                                    );
                                }
                            }
                            QueueJumpTarget::Base(base_idx) => {
                                self.play_single_hybrid_track_at(base_idx, None);
                            }
                        }
                    } else {
                        let playing_be = self.effective_playing_backend();
                        match target {
                            QueueJumpTarget::PlayNext(pn_idx) => {
                                let homogeneous = q.iter().all(|t| {
                                    track_playback_backend(t, playing_be) == playing_be
                                });
                                if homogeneous && idx < q.len() {
                                    self.play_next_queue.clear();
                                    self.play_next_queue_ver =
                                        self.play_next_queue_ver.wrapping_add(1);
                                    self.play_tracks_async_for_backend(
                                        q,
                                        idx,
                                        None,
                                        Some(playing_be),
                                    );
                                } else if let Some(tr) = self.play_next_queue.remove(pn_idx) {
                                    self.play_next_queue_ver =
                                        self.play_next_queue_ver.wrapping_add(1);
                                    let be = track_playback_backend(&tr, playing_be);
                                    self.play_tracks_async_for_backend(vec![tr], 0, None, Some(be));
                                }
                            }
                            QueueJumpTarget::Base(base_idx) => {
                                if pn_len > 0
                                    && idx < insert_at
                                    && q.iter().all(|t| {
                                        track_playback_backend(t, playing_be) == playing_be
                                    })
                                {
                                    self.play_next_queue.clear();
                                    self.play_next_queue_ver =
                                        self.play_next_queue_ver.wrapping_add(1);
                                    self.play_tracks_async_for_backend(
                                        q,
                                        idx,
                                        None,
                                        Some(playing_be),
                                    );
                                } else {
                                    self.jump_to_base_queue_index(base_idx, base, playing_be);
                                }
                            }
                        }
                    }
                }
            }
            UiAction::RefreshCurrentView => {
                self.failed_art.clear();
                let cur = self.route.clone();
                match cur {
                    PageRoute::Home | PageRoute::Browse => self.fetch_home_charts(),
                    PageRoute::Radio => self.fetch_radio_mixes(),
                    PageRoute::Search => {
                        let q = self.search_query.trim().to_string();
                        if !q.is_empty() {
                            self.dispatch_search_ex(q, true);
                        }
                    }
                    PageRoute::ContainerDetail {
                        kind,
                        id,
                        title_hint,
                    } => {
                        if kind != "am-virtual-playlist" && !am_import::is_virtual_playlist_id(&id) {
                            self.detail_refresh_target_id = Some(id.clone());
                            self.detail_refresh_anim.start_spinning();
                        }
                        self.fetch_container_detail_ex(kind, id, title_hint, true);
                    }
                    PageRoute::Settings | PageRoute::Visualizer => {
                        self.fetch_home_charts();
                        self.fetch_radio_mixes();
                        self.fetch_sidebar_playlists();
                        self.refresh_devices_and_prefs(false);
                    }
                    PageRoute::LocalMusic => {
                        self.scan_local_library(true);
                        self.sync_local_library_watcher_and_lyrics_index();
                    }
                    other => self.fetch_library_route(&other),
                }
            }
            UiAction::RefreshPlaylistsManual => {
                let backend = self.settings.playback_backend;
                if !self.has_sidebar_playlist_credentials(backend) {
                    self.set_banner(
                        "请先登录当前音乐源账号后再刷新歌单".to_string(),
                        true,
                    );
                    return;
                }
                if self.sidebar_playlists_refreshing {
                    return;
                }
                if self.last_manual_playlist_refresh.is_some_and(|t| {
                    t.elapsed().as_secs_f64() < MANUAL_REFRESH_COOLDOWN_SEC
                }) {
                    if self.sidebar_refresh_anim.phase == RefreshBtnPhase::Idle {
                        self.sidebar_refresh_anim
                            .start_local_feedback(self.settings.reduce_motion);
                    }
                    return;
                }
                self.last_manual_playlist_refresh = Some(Instant::now());
                self.lib_route_fetched_at
                    .remove(&Self::lib_route_cache_key(backend, "playlists"));
                if self.fetch_sidebar_playlists_ex(true) {
                    self.sidebar_refresh_anim.start_spinning();
                }
            }
            UiAction::ClearSourcePlaylistCacheAndRefresh => {
                let backend = self.settings.playback_backend;
                if self.sidebar_playlists_refreshing {
                    return;
                }
                if self.last_manual_playlist_refresh.is_some_and(|t| {
                    t.elapsed().as_secs_f64() < MANUAL_REFRESH_COOLDOWN_SEC
                }) {
                    return;
                }
                self.clear_source_playlist_cache(backend);
                if !self.has_sidebar_playlist_credentials(backend) {
                    self.set_banner(
                        "请先登录当前音乐源账号后再刷新歌单".to_string(),
                        true,
                    );
                    return;
                }
                self.last_manual_playlist_refresh = Some(Instant::now());
                if self.fetch_sidebar_playlists_ex(true) {
                    self.sidebar_refresh_anim.start_spinning();
                    self.set_banner("已清除歌单缓存，正在重新拉取…".to_string(), false);
                }
            }
            UiAction::RefreshCurrentDetail => {
                let PageRoute::ContainerDetail {
                    kind,
                    id,
                    title_hint,
                } = self.route.clone()
                else {
                    return;
                };
                if kind == "am-virtual-playlist" || am_import::is_virtual_playlist_id(&id) {
                    return;
                }
                if self.detail_refresh_anim.is_network_spinning() {
                    return;
                }
                if self.last_manual_detail_refresh.is_some_and(|t| {
                    t.elapsed().as_secs_f64() < MANUAL_REFRESH_COOLDOWN_SEC
                }) {
                    if self.detail_refresh_anim.phase == RefreshBtnPhase::Idle {
                        self.detail_refresh_target_id = Some(id);
                        self.detail_refresh_anim
                            .start_local_feedback(self.settings.reduce_motion);
                    }
                    return;
                }
                let backend = self.settings.playback_backend;
                self.last_manual_detail_refresh = Some(Instant::now());
                self.detail_refresh_target_id = Some(id.clone());
                self.detail_refresh_anim.start_spinning();
                self.invalidate_container_detail_cache(backend, &kind, &id);
                self.fetch_container_detail_ex(kind, id, title_hint, true);
            }
            UiAction::OpenDownloadsFolder => {
                let tx = self.tx.clone();
                self.rt.spawn(async move {
                    let res = tokio::task::spawn_blocking(|| {
                        let hint = am_agent::get_cached_library_url();
                        downloads::open_media_folder(hint.as_deref())
                    })
                    .await;
                    if let Ok(Err(e)) = res {
                        let _ = tx.send(AsyncMsg::BannerError(e));
                    }
                });
            }
            UiAction::FocusCustomSourceUrlInput => {
                self.search_focused = false;
                self.token_box_focused = false;
                self.plugins_ui.focused_input = None;
                self.custom_source_ui.url_focused = true;
            }
            act @ (UiAction::PluginFocusInput(_)
            | UiAction::PluginImportUrl
            | UiAction::PluginImportFile
            | UiAction::PluginImportFolder
            | UiAction::PluginRescan
            | UiAction::PluginOpenDir
            | UiAction::PluginOpenItemDir(_)
            | UiAction::PluginOpenConfigFile(_)
            | UiAction::PluginOpenEntryFile(_)
            | UiAction::PluginSetEnabled { .. }
            | UiAction::PluginToggleExpand(_)
            | UiAction::PluginTrust(_)
            | UiAction::PluginResetBreaker(_)
            | UiAction::PluginReloadOne(_)
            | UiAction::PluginRemove(_)
            | UiAction::PluginSetConfigBool { .. }
            | UiAction::PluginSetConfigNumber { .. }
            | UiAction::PluginScrubSlider { .. }
            | UiAction::PluginSetConfigString { .. }
            | UiAction::PluginSaveSecret { .. }
            | UiAction::PluginDeleteSecret { .. }
            | UiAction::PluginPickFolderField { .. }
            | UiAction::PluginClearFolderField { .. }
            | UiAction::PluginInvokeSchemaAction { .. }
            | UiAction::PluginInvokeMenuAction { .. }
            | UiAction::PluginSchemaAction { .. }
            | UiAction::SelectPluginBackend(_)
            | UiAction::LayoutOpenFile
            | UiAction::LayoutReload
            | UiAction::LayoutResetDefault) => {
                self.execute_plugin_action(act);
            }
            UiAction::ToggleCompanionGateway => {
                self.settings.companion_gateway_enabled = !self.settings.companion_gateway_enabled;
                if self.is_plugins_live_io_allowed() {
                    self.sync_companion_gateway();
                    self.save_settings();
                } else {
                    self.plugins_ui.bump_rev();
                }
                let (msg, is_err) = if let Some(ref err) = self.plugins_ui.companion_error {
                    (err.clone(), true)
                } else if self.settings.companion_gateway_enabled {
                    let port = if self.settings.companion_gateway_port == 0 {
                        crate::plugins::companion_gateway::DEFAULT_COMPANION_PORT
                    } else {
                        self.settings.companion_gateway_port
                    };
                    (format!("已开启本地挂件网关 (127.0.0.1:{port})"), false)
                } else {
                    ("已关闭本地挂件网关".to_string(), false)
                };
                self.set_banner(msg, is_err);
            }
            UiAction::CopyCompanionToken => {
                if self.is_plugins_live_io_allowed() {
                    match self.resolve_or_create_companion_token() {
                        Ok((mut tok, created)) => {
                            if created {
                                self.save_settings();
                            }
                            let copied = write_clipboard_unicode_text(&tok);
                            unsafe {
                                crate::plugins::secret_store::zeroize_bytes(tok.as_bytes_mut());
                            }
                            self.plugins_ui.bump_rev();
                            if copied {
                                self.set_banner("已复制本地挂件访问令牌".to_string(), false);
                            } else {
                                self.set_banner("写入剪贴板失败".to_string(), true);
                            }
                        }
                        Err(err) => {
                            self.plugins_ui.companion_error = Some(err.clone());
                            self.plugins_ui.bump_rev();
                            self.set_banner(err, true);
                        }
                    }
                }
            }
            UiAction::ResetCompanionToken => {
                if self.is_plugins_live_io_allowed() {
                    use crate::plugins::companion_gateway as gw;
                    let mut tok = gw::generate_token();
                    match gw::protect_token(&tok) {
                        Ok(enc) => {
                            self.settings.companion_gateway_token_enc = Some(enc);
                            self.plugins_ui.companion_token_masked = Some(gw::mask_token(&tok));
                            self.plugins_ui.companion_error = None;
                            if self.settings.companion_gateway_enabled && gw::is_running() {
                                gw::reset_token_with(tok.clone());
                            }
                            unsafe {
                                crate::plugins::secret_store::zeroize_bytes(tok.as_bytes_mut());
                            }
                            self.save_settings();
                            self.plugins_ui.bump_rev();
                            self.set_banner("已重置访问令牌，现有挂件连接已断开".to_string(), false);
                        }
                        Err(err) => {
                            unsafe {
                                crate::plugins::secret_store::zeroize_bytes(tok.as_bytes_mut());
                            }
                            self.plugins_ui.companion_error = Some(err.clone());
                            self.plugins_ui.bump_rev();
                            self.set_banner(err, true);
                        }
                    }
                }
            }
            UiAction::CustomSourceImportUrl => {
                let url = self.custom_source_ui.url_input.trim().to_string();
                if url.is_empty() {
                    let msg = "请先输入在线 .js 音源脚本链接 (http:// 或 https://)".to_string();
                    self.custom_source_ui.status_msg = Some((msg.clone(), true));
                    self.set_banner(msg, true);
                } else if !self.custom_source_ui.importing {
                    self.custom_source_ui.importing = true;
                    self.custom_source_ui.status_msg = None;
                    let tx = self.tx.clone();
                    let hwnd = self.wake_hwnd;
                    self.rt.spawn(async move {
                        let res = crate::custom_sources::import_from_url(&url).await;
                        let _ = tx.send(AsyncMsg::CustomSourceImported(res));
                        Self::post_ui_wake(hwnd);
                    });
                }
            }
            UiAction::CustomSourceImportLocalFile => {
                if !self.custom_source_ui.importing
                    && FILE_DIALOG_OPEN
                        .compare_exchange(
                            false,
                            true,
                            std::sync::atomic::Ordering::AcqRel,
                            std::sync::atomic::Ordering::Acquire,
                        )
                        .is_ok()
                {
                    let tx = self.tx.clone();
                    let hwnd = self.wake_hwnd;
                    self.rt.spawn(async move {
                        let picked = tokio::task::spawn_blocking(
                            page_custom_sources::pick_custom_source_js_file_dialog,
                        )
                        .await
                        .ok()
                        .flatten();
                        FILE_DIALOG_OPEN.store(false, std::sync::atomic::Ordering::Release);
                        if let Some(path) = picked {
                            let res = tokio::task::spawn_blocking(move || {
                                crate::custom_sources::import_from_local_file(&path)
                            })
                            .await
                            .map_err(|e| format!("导入线程失败: {e}"))
                            .and_then(|r| r);
                            let _ = tx.send(AsyncMsg::CustomSourceImported(res));
                            Self::post_ui_wake(hwnd);
                        }
                    });
                }
            }
            UiAction::CustomSourceSetActive(id) => {
                match crate::custom_sources::set_active_source(&id) {
                    Ok(reg) => {
                        self.custom_source_ui.registry = reg;
                        if let Some(act) = self.custom_source_ui.registry.active_source() {
                            let msg = format!("已切换当前音源为「{}」", act.meta.name);
                            self.custom_source_ui.status_msg = Some((msg.clone(), false));
                            self.set_banner(msg, false);
                        }
                    }
                    Err(e) => {
                        self.custom_source_ui.status_msg = Some((e.clone(), true));
                        self.set_banner(e, true);
                    }
                }
            }
            UiAction::CustomSourceToggleEnabled(id, enabled) => {
                match crate::custom_sources::set_source_enabled(&id, enabled) {
                    Ok(reg) => {
                        self.custom_source_ui.registry = reg;
                        let msg = if enabled {
                            "已启用自定义音源".to_string()
                        } else {
                            "已停用自定义音源".to_string()
                        };
                        self.custom_source_ui.status_msg = Some((msg.clone(), false));
                        self.set_banner(msg, false);
                    }
                    Err(e) => {
                        self.custom_source_ui.status_msg = Some((e.clone(), true));
                        self.set_banner(e, true);
                    }
                }
            }
            UiAction::CustomSourceRefreshOnline(id) => {
                if self.custom_source_ui.refreshing_id.is_none() {
                    self.custom_source_ui.refreshing_id = Some(id.clone());
                    let tx = self.tx.clone();
                    let hwnd = self.wake_hwnd;
                    self.rt.spawn(async move {
                        let res = crate::custom_sources::refresh_online_source(&id).await;
                        let _ = tx.send(AsyncMsg::CustomSourceRefreshed { id, res });
                        Self::post_ui_wake(hwnd);
                    });
                }
            }
            UiAction::CustomSourceDelete(id) => {
                match crate::custom_sources::delete_source(&id) {
                    Ok(reg) => {
                        self.custom_source_ui.registry = reg;
                        let msg = "已移除自定义音源".to_string();
                        self.custom_source_ui.status_msg = Some((msg.clone(), false));
                        self.set_banner(msg, false);
                    }
                    Err(e) => {
                        self.custom_source_ui.status_msg = Some((e.clone(), true));
                        self.set_banner(e, true);
                    }
                }
            }
            UiAction::SetCustomSourceQuality(q) => {
                self.settings.custom_source_quality = q;
                sync_backend_runtime_globals(&self.settings);
                self.save_settings();
                self.set_banner(format!("自定义音源音质已设为：{}", q.label()), false);
            }
            UiAction::DownloadTrack(tr) => {
                self.context_menu = None;
                self.enqueue_track_download(tr);
            }
            UiAction::CancelDownloadTask(task_id) => {
                if crate::custom_sources::downloader::cancel_download_task(task_id) {
                    self.sync_custom_download_tasks();
                    self.set_banner("已取消该下载任务".to_string(), false);
                }
            }
            UiAction::RetryDownloadTask(task_id) => {
                let hwnd = self.wake_hwnd;
                if crate::custom_sources::downloader::retry_download_task(
                    self.rt.handle(),
                    task_id,
                    move || Self::post_ui_wake(hwnd),
                )
                .is_some()
                {
                    self.sync_custom_download_tasks();
                    self.set_banner("已重新加入下载队列".to_string(), false);
                }
            }
            UiAction::ClearFinishedDownloads => {
                let removed = crate::custom_sources::downloader::clear_finished_downloads();
                self.sync_custom_download_tasks();
                if removed > 0 {
                    self.set_banner(format!("已清理 {removed} 条已完成下载记录"), false);
                }
            }
            UiAction::PickDownloadDir => {
                if FILE_DIALOG_OPEN
                    .compare_exchange(
                        false,
                        true,
                        std::sync::atomic::Ordering::AcqRel,
                        std::sync::atomic::Ordering::Acquire,
                    )
                    .is_ok()
                {
                    let tx = self.tx.clone();
                    let hwnd = self.wake_hwnd;
                    self.rt.spawn(async move {
                        let picked = tokio::task::spawn_blocking(pick_local_folder_dialog)
                            .await
                            .ok()
                            .flatten();
                        FILE_DIALOG_OPEN.store(false, std::sync::atomic::Ordering::Release);
                        if let Some(dir) = picked {
                            let _ = tx.send(AsyncMsg::CustomSourceDownloadDirPicked(dir));
                            Self::post_ui_wake(hwnd);
                        }
                    });
                }
            }
            UiAction::OpenTrackDownloadDir => {
                let dir_cfg = self.settings.download_dir.clone();
                let tx = self.tx.clone();
                let hwnd = self.wake_hwnd;
                self.rt.spawn(async move {
                    let res = tokio::task::spawn_blocking(move || {
                        crate::custom_sources::downloader::open_download_directory(&dir_cfg)
                    })
                    .await
                    .map_err(|e| e.to_string())
                    .and_then(|r| r);
                    if let Err(e) = res {
                        let _ = tx.send(AsyncMsg::BannerError(e));
                        Self::post_ui_wake(hwnd);
                    }
                });
            }
            UiAction::RevealDownloadedFile(path) => {
                let tx = self.tx.clone();
                let hwnd = self.wake_hwnd;
                self.rt.spawn(async move {
                    let res = tokio::task::spawn_blocking(move || {
                        downloads::reveal_in_explorer(&path)
                    })
                    .await
                    .map_err(|e| e.to_string())
                    .and_then(|r| r);
                    if let Err(e) = res {
                        let _ = tx.send(AsyncMsg::BannerError(e));
                        Self::post_ui_wake(hwnd);
                    }
                });
            }
            UiAction::OpenLogsFolder => {
                let tx = self.tx.clone();
                let hwnd = self.wake_hwnd;
                self.rt.spawn(async move {
                    let res = tokio::task::spawn_blocking(crate::logger::open_logs_folder)
                        .await
                        .map_err(|e| e.to_string())
                        .and_then(|r| r);
                    if let Err(e) = res {
                        let _ = tx.send(AsyncMsg::BannerError(e));
                        Self::post_ui_wake(hwnd);
                    }
                });
            }
            UiAction::TogglePauseDownloads(pause) => {
                self.downloads_paused = pause;
                let tx = self.tx.clone();
                self.rt.spawn(async move {
                    if let Ok(Err(e)) =
                        tokio::task::spawn_blocking(move || am_agent::control_downloads_queue(pause))
                            .await
                    {
                        let _ = tx.send(AsyncMsg::BannerError(e));
                    }
                });
            }
            UiAction::RevealDownload(p) => {
                let tx = self.tx.clone();
                let hwnd = self.wake_hwnd;
                self.rt.spawn(async move {
                    let res = tokio::task::spawn_blocking(move || downloads::reveal_in_explorer(&p))
                        .await
                        .map_err(|e| e.to_string())
                        .and_then(|r| r);
                    if let Err(e) = res {
                        let _ = tx.send(AsyncMsg::BannerError(e));
                        Self::post_ui_wake(hwnd);
                    }
                });
            }
            UiAction::DeleteDownload(p) => {
                let tx = self.tx.clone();
                let hwnd = self.wake_hwnd;
                self.rt.spawn(async move {
                    let res = tokio::task::spawn_blocking(move || {
                        let hint = am_agent::get_cached_library_url();
                        downloads::delete_download_item(&p, hint.as_deref())?;
                        downloads::list_downloads(hint.as_deref())
                    })
                    .await
                    .map_err(|e| e.to_string())
                    .and_then(|r| r);
                    let _ = tx.send(AsyncMsg::DownloadsLoaded(res));
                    Self::post_ui_wake(hwnd);
                });
            }
            UiAction::SetPlaybackBackend(next) => {
                self.switch_playback_backend(next);
            }
            UiAction::StartWebAmLogin => {
                let sf = self.settings.storefront.clone();
                let auto_hide = self.settings.web_am_hide_window;
                let tx = self.tx.clone();
                let hwnd = self.wake_hwnd;
                web_am_player::set_seed_user_token(&self.settings.user_token);
                let opening_msg = if auto_hide {
                    "正在打开 Apple Music 网页登录窗口（登录成功后将自动切回无窗后台模式）..."
                } else {
                    "正在打开 Apple Music 网页登录窗口（请在弹出窗口登录 Apple ID）..."
                };
                self.set_banner(opening_msg.to_string(), false);
                self.rt.spawn(async move {
                    match web_am_player::start_interactive_login(&sf, auto_hide).await {
                        Ok(_) => {
                            let _ = tx.send(AsyncMsg::WebAmStatusUpdated(web_am_player::get_status()));
                            let notice = if auto_hide {
                                "已打开 Apple Music 网页登录窗口，登录成功后将自动切换至后台零渲染引擎"
                            } else {
                                "已打开 Apple Music 网页登录窗口，登录后可点击「切回后台无窗」进入静默后台播放"
                            };
                            let _ = tx.send(AsyncMsg::BannerNotice(notice.to_string()));
                        }
                        Err(e) => {
                            let _ = tx.send(AsyncMsg::BannerError(e));
                        }
                    }
                    Self::post_ui_wake(hwnd);
                });
            }
            UiAction::ToggleWebAmWindow => {
                let next_vis = !self.web_am_status.window_visible;
                self.settings.web_am_hide_window = !next_vis;
                self.save_settings();
                let running = self.web_am_status.running || web_am_player::is_active();
                if !running {
                    let tx = self.tx.clone();
                    let hwnd = self.wake_hwnd;
                    self.rt.spawn(async move {
                        let _ = tokio::task::spawn_blocking(move || {
                            web_am_player::set_window_visible(next_vis);
                        })
                        .await;
                        let _ = tx.send(AsyncMsg::WebAmStatusUpdated(web_am_player::get_status()));
                        Self::post_ui_wake(hwnd);
                    });
                } else {
                    let tx = self.tx.clone();
                    let hwnd = self.wake_hwnd;
                    let switching_msg = if next_vis {
                        "正在切换为可见网页窗口..."
                    } else {
                        "正在切换至后台零渲染引擎..."
                    };
                    self.set_banner(switching_msg.to_string(), false);
                    self.rt.spawn(async move {
                        match web_am_player::set_window_visible_async(next_vis).await {
                            Ok(()) => {
                                let _ = tx.send(AsyncMsg::WebAmStatusUpdated(web_am_player::get_status()));
                                let done_msg = if next_vis {
                                    "已切换为可见网页交互窗口"
                                } else {
                                    "已切换至后台零渲染引擎（无窗后台模式）"
                                };
                                let _ = tx.send(AsyncMsg::BannerNotice(done_msg.to_string()));
                            }
                            Err(e) => {
                                let _ = tx.send(AsyncMsg::WebAmStatusUpdated(web_am_player::get_status()));
                                let _ = tx.send(AsyncMsg::BannerError(e));
                            }
                        }
                        Self::post_ui_wake(hwnd);
                    });
                }
            }
            UiAction::SyncWebAmToken => {
                let tx = self.tx.clone();
                let hwnd = self.wake_hwnd;
                self.rt.spawn(async move {
                    let _ = web_am_player::poll_playback_state().await;
                    let st = web_am_player::get_status();
                    let _ = tx.send(AsyncMsg::WebAmStatusUpdated(st));
                    let _ = tx.send(AsyncMsg::BannerNotice("已尝试从网页版 Apple Music 同步登录状态与 Token".to_string()));
                    Self::post_ui_wake(hwnd);
                });
            }
            UiAction::ShutdownWebAm => {
                let tx = self.tx.clone();
                let hwnd = self.wake_hwnd;
                self.set_banner("正在关闭网页版 Apple Music 引擎...".to_string(), false);
                self.rt.spawn(async move {
                    web_am_player::shutdown_async().await;
                    let _ = tx.send(AsyncMsg::WebAmStatusUpdated(web_am_player::get_status()));
                    let _ = tx.send(AsyncMsg::BannerNotice(
                        "已关闭网页版 Apple Music 引擎进程".to_string(),
                    ));
                    Self::post_ui_wake(hwnd);
                });
            }
            UiAction::StartSpotifyLogin => {
                let tx = self.tx.clone();
                let hwnd = self.wake_hwnd;
                self.set_banner(
                    "正在打开 Spotify 网页登录窗口（请在弹出的 Edge 窗口完成登录）...".to_string(),
                    false,
                );
                self.rt.spawn(async move {
                    match spotify_player::start_login_window().await {
                        Ok(st) => {
                            let _ = tx.send(AsyncMsg::SpotifyStatusUpdated(st));
                            let _ = tx.send(AsyncMsg::BannerNotice(
                                "已打开 Spotify 网页窗口，登录后令牌将自动同步（也可点击「同步网页令牌」）".to_string(),
                            ));
                        }
                        Err(e) => {
                            let _ = tx.send(AsyncMsg::SpotifyStatusUpdated(
                                spotify_player::get_status(),
                            ));
                            let _ = tx.send(AsyncMsg::BannerError(e));
                        }
                    }
                    Self::post_ui_wake(hwnd);
                });
            }
            UiAction::ToggleSpotifyWindow => {
                let tx = self.tx.clone();
                let hwnd = self.wake_hwnd;
                self.rt.spawn(async move {
                    match spotify_player::toggle_window_visibility_async().await {
                        Ok(vis) => {
                            let _ = tx.send(AsyncMsg::SpotifyStatusUpdated(
                                spotify_player::get_status(),
                            ));
                            let msg = if vis {
                                "已显示 Spotify 网页窗口"
                            } else {
                                "已隐藏 Spotify 网页窗口（继续后台播放）"
                            };
                            let _ = tx.send(AsyncMsg::BannerNotice(msg.to_string()));
                        }
                        Err(e) => {
                            let _ = tx.send(AsyncMsg::SpotifyStatusUpdated(
                                spotify_player::get_status(),
                            ));
                            let _ = tx.send(AsyncMsg::BannerError(e));
                        }
                    }
                    Self::post_ui_wake(hwnd);
                });
            }
            UiAction::SyncSpotifyToken => {
                let tx = self.tx.clone();
                let hwnd = self.wake_hwnd;
                if !spotify_player::get_status().running {
                    self.set_banner(
                        "Spotify 音频引擎未启动，请先点击「打开 Spotify 登录窗口」".to_string(),
                        true,
                    );
                    return;
                }
                self.set_banner(
                    "正在从 Spotify 网页窗口同步令牌与播放状态...".to_string(),
                    false,
                );
                self.rt.spawn(async move {
                    let _ = spotify_player::poll_and_sync_state().await;
                    let st = spotify_player::get_status();
                    let captured = st.token_captured;
                    let _ = tx.send(AsyncMsg::SpotifyStatusUpdated(st));
                    if captured {
                        let _ = tx.send(AsyncMsg::BannerNotice(
                            "已同步 Spotify 网页令牌并刷新账号状态".to_string(),
                        ));
                    } else {
                        let _ = tx.send(AsyncMsg::BannerNotice(
                            "已刷新 Spotify 网页状态（若尚未获取到令牌，请在网页窗口内登录或任意点击一首歌曲后重试）".to_string(),
                        ));
                    }
                    Self::post_ui_wake(hwnd);
                });
            }
            UiAction::PasteSpotifyToken => {
                if let Some(clip) = read_clipboard_unicode_text() {
                    if !self.apply_pasted_spotify_token(&clip) {
                        self.set_banner(
                            "剪贴板中未检测到有效的 Spotify Bearer 令牌".to_string(),
                            true,
                        );
                    }
                } else {
                    self.set_banner("剪贴板为空，请先复制 Spotify Bearer 令牌".to_string(), true);
                }
            }
            UiAction::VerifySpotifyAccount => {
                if self.settings.spotify_token.trim().is_empty() && !spotify_api::has_saved_session() {
                    self.set_banner(
                        "尚未保存 Spotify 令牌，请先登录网页窗口或粘贴令牌".to_string(),
                        true,
                    );
                } else {
                    self.set_banner("正在验证 Spotify 账号状态...".to_string(), false);
                    self.verify_spotify_account_async(self.settings.spotify_token.clone(), true);
                }
            }
            UiAction::ShutdownSpotify => {
                self.spotify_status.running = false;
                self.spotify_status.window_visible = false;
                if self.wake_hwnd != 0 {
                    let tx = self.tx.clone();
                    let hwnd = self.wake_hwnd;
                    self.set_banner("正在关闭 Spotify 音频引擎...".to_string(), false);
                    self.rt.spawn(async move {
                        spotify_player::shutdown_async().await;
                        let _ = tx.send(AsyncMsg::SpotifyStatusUpdated(
                            spotify_player::get_status(),
                        ));
                        let _ = tx.send(AsyncMsg::BannerNotice(
                            "已关闭 Spotify 音频引擎进程".to_string(),
                        ));
                        Self::post_ui_wake(hwnd);
                    });
                } else {
                    spotify_player::shutdown();
                    self.spotify_status = spotify_player::get_status();
                    self.set_banner("已关闭 Spotify 音频引擎进程".to_string(), false);
                }
            }
            UiAction::LogoutSpotify => {
                self.settings.spotify_token.clear();
                self.settings.spotify_user_id.clear();
                self.settings.spotify_display_name.clear();
                self.settings.spotify_is_premium = false;
                self.bump_sidebar_epoch();
                self.spotify_auth_epoch = self.spotify_auth_epoch.wrapping_add(1);
                sync_backend_runtime_globals(&self.settings);
                self.save_settings();
                self.spotify_account = None;
                self.spotify_status.running = false;
                self.spotify_status.logged_in = false;
                self.spotify_status.token_captured = false;
                self.spotify_status.window_visible = false;
                self.playlist_cache.clear_sidebar_for(PlaybackBackend::Spotify);
                self.save_playlist_cache_async();
                if self.settings.playback_backend == PlaybackBackend::Spotify {
                    self.sidebar_playlists.clear();
                    self.recent_history_bundle = PlayHistoryBundle::default();
                    self.recent_history_rev = self.recent_history_rev.wrapping_add(1);
                }
                if self.wake_hwnd != 0 {
                    let tx = self.tx.clone();
                    let hwnd = self.wake_hwnd;
                    self.rt.spawn(async move {
                        spotify_player::logout_async().await;
                        let _ = tx.send(AsyncMsg::SpotifyStatusUpdated(
                            spotify_player::get_status(),
                        ));
                        Self::post_ui_wake(hwnd);
                    });
                } else {
                    spotify_player::logout();
                    self.spotify_status = spotify_player::get_status();
                }
                self.set_banner("已退出 Spotify 账号".to_string(), false);
            }
            UiAction::SetSpotifyQuality(q) => {
                self.settings.spotify_quality = q;
                sync_backend_runtime_globals(&self.settings);
                self.save_settings();
                self.set_banner(format!("Spotify 音质偏好已设为：{}", q.label()), false);
            }
            UiAction::StartNetEaseQrLogin => {
                let tx = self.tx.clone();
                let hwnd = self.wake_hwnd;
                self.set_banner("正在生成网易云扫码登录二维码...".to_string(), false);
                self.rt.spawn(async move {
                    match netease_api::start_qr_login().await {
                        Ok(qr) => {
                            let key = qr.unikey.clone();
                            let _ = tx.send(AsyncMsg::NetEaseQrStarted(qr));
                            Self::post_ui_wake(hwnd);
                            // Poll QR status cleanly in background (up to ~120s)
                            for _ in 0..75 {
                                tokio::time::sleep(std::time::Duration::from_millis(1600)).await;
                                match netease_api::poll_qr_login(&key).await {
                                    Ok(res) => {
                                        let done = res.code == 800 || res.code == 803;
                                        let _ = tx.send(AsyncMsg::NetEaseQrPolled {
                                            unikey: key.clone(),
                                            code: res.code,
                                            message: res.message,
                                            cookie: res.cookie,
                                        });
                                        Self::post_ui_wake(hwnd);
                                        if done {
                                            break;
                                        }
                                    }
                                    Err(_) => {}
                                }
                            }
                        }
                        Err(e) => {
                            let _ = tx.send(AsyncMsg::BannerError(e));
                            Self::post_ui_wake(hwnd);
                        }
                    }
                });
            }
            UiAction::CancelNetEaseQrLogin => {
                self.netease_qr = None;
            }
            UiAction::PasteNetEaseCookie => {
                if let Some(clip) = read_clipboard_unicode_text() {
                    if !self.apply_pasted_netease_cookie(&clip) {
                        self.set_banner("剪贴板中未检测到有效的网易云 MUSIC_U Cookie".to_string(), true);
                    }
                } else {
                    self.set_banner("剪贴板为空或无法读取".to_string(), true);
                }
            }
            UiAction::ClearNetEaseAuth => {
                self.settings.netease_cookie.clear();
                self.settings.netease_uid = 0;
                self.settings.netease_nickname.clear();
                self.settings.netease_vip_label.clear();
                self.settings.netease_vip_level = 0;
                self.settings.netease_is_vip = false;
                self.bump_sidebar_epoch();
                self.save_settings();
                self.netease_qr = None;
                self.netease_account = netease_api::NetEaseAccountInfo {
                    logged_in: false,
                    message: "已退出网易云账号".to_string(),
                    ..Default::default()
                };
                self.stop_listen_together_poller();
                self.listen_together.in_room = false;
                self.listen_together.room_id.clear();
                self.listen_together.users.clear();
                self.listen_together.room_tracks.clear();
                self.listen_together.mutual_friends.clear();
                self.listen_together.inbox_invites.clear();
                self.listen_together.vip_warning = None;
                self.playlist_cache.clear_sidebar_for(PlaybackBackend::NetEase);
                self.save_playlist_cache_async();
                if self.settings.playback_backend == PlaybackBackend::NetEase {
                    self.sidebar_playlists.clear();
                }
                self.set_banner("已清除网易云登录状态".to_string(), false);
            }
            UiAction::SetNetEaseQuality(q) => {
                self.settings.netease_quality = q;
                self.save_settings();
                self.set_banner(format!("网易云音质偏好已设为：{}", q.label()), false);
            }
            UiAction::ToggleNetEaseScrobble => {
                self.settings.netease_scrobble = !self.settings.netease_scrobble;
                self.save_settings();
                self.set_banner(
                    if self.settings.netease_scrobble {
                        "已开启网易云听歌记录上报 (Scrobble)".to_string()
                    } else {
                        "已关闭网易云听歌记录上报".to_string()
                    },
                    false,
                );
            }
            UiAction::OpenWebNetEase => {
                open_external_browser("https://music.163.com/");
            }
            UiAction::OpenWebQQMusic => {
                open_external_browser("https://y.qq.com/");
            }
            UiAction::StartQQQrLogin(mode) => {
                self.qq_qr_create_seq = self.qq_qr_create_seq.wrapping_add(1);
                let create_seq = self.qq_qr_create_seq;
                self.qq_qr_session = None;
                self.qq_qr_art_key = None;
                self.qq_qr_poll_in_flight = false;
                let tx = self.tx.clone();
                let hwnd = self.wake_hwnd;
                self.set_banner(
                    match mode {
                        qq_api::QQQrLoginMode::QQ => "正在生成 QQ 扫码登录二维码...",
                        qq_api::QQQrLoginMode::WeChat => "正在生成微信扫码登录二维码...",
                    }
                    .to_string(),
                    false,
                );
                self.rt.spawn(async move {
                    let res = qq_api::create_qq_qr_session(mode).await;
                    let _ = tx.send(AsyncMsg::QQQrSessionCreated(create_seq, res));
                    Self::post_ui_wake(hwnd);
                });
            }
            UiAction::CancelQQQrLogin => {
                self.qq_qr_create_seq = self.qq_qr_create_seq.wrapping_add(1);
                self.qq_qr_session = None;
                self.qq_qr_art_key = None;
                self.qq_qr_poll_in_flight = false;
            }
            UiAction::PasteQQCookie => {
                if let Some(clip) = read_clipboard_unicode_text() {
                    if clip.trim().is_empty() {
                        self.set_banner("剪贴板为空或无法读取".to_string(), true);
                    } else {
                        let _ = self.apply_pasted_qq_cookie(&clip);
                    }
                } else {
                    self.set_banner("剪贴板为空或无法读取".to_string(), true);
                }
            }
            UiAction::ClearQQAuth => {
                self.settings.qq_cookie.clear();
                self.settings.qq_uin.clear();
                self.settings.qq_nickname.clear();
                self.bump_sidebar_epoch();
                sync_backend_runtime_globals(&self.settings);
                self.save_settings();
                self.qq_qr_create_seq = self.qq_qr_create_seq.wrapping_add(1);
                self.qq_qr_session = None;
                self.qq_qr_art_key = None;
                self.qq_qr_poll_in_flight = false;
                self.qq_account = qq_api::QQAccountInfo {
                    logged_in: false,
                    message: "已清除 QQ 音乐登录 Cookie".to_string(),
                    ..Default::default()
                };
                self.playlist_cache.clear_sidebar_for(PlaybackBackend::QQMusic);
                self.save_playlist_cache_async();
                if self.settings.playback_backend == PlaybackBackend::QQMusic {
                    self.sidebar_playlists.clear();
                }
                self.set_banner("已清除 QQ 音乐登录状态".to_string(), false);
            }
            UiAction::SetQQQuality(q) => {
                self.settings.qq_quality = q;
                self.save_settings();
                self.set_banner(format!("QQ 音乐音质偏好已设为：{}", q.label()), false);
            }
            UiAction::PickLocalFolder => {
                self.spawn_sta_file_dialog(|tx, _hwnd| {
                    if let Some(folder) = pick_local_folder_dialog() {
                        let _ = tx.send(AsyncMsg::LocalFolderPicked(folder));
                    }
                });
            }
            UiAction::PickLyricsLibraryDir => {
                self.spawn_sta_file_dialog(|tx, _hwnd| {
                    if let Some(folder) = pick_local_folder_dialog() {
                        let _ = tx.send(AsyncMsg::LyricsLibraryDirPicked(folder));
                    }
                });
            }
            UiAction::RemoveLyricsLibraryDir(dir) => {
                let prev_len = self.settings.lyrics_library_dirs.len();
                self.settings
                    .lyrics_library_dirs
                    .retain(|d| !d.eq_ignore_ascii_case(&dir));
                if self.settings.lyrics_library_dirs.len() != prev_len {
                    self.save_settings();
                    lyrics::invalidate_local_lyrics_cache();
                    self.local_lib_rev = self.local_lib_rev.wrapping_add(1);
                    self.sync_local_library_watcher_and_lyrics_index();
                    self.set_banner("已移除歌词库目录".to_string(), false);
                }
            }
            UiAction::SetLocalMusicSubTab(tab) => {
                if self.local_music_subtab != tab {
                    self.local_music_subtab = tab;
                    self.local_more_menu_open = false;
                    self.local_lib_rev = self.local_lib_rev.wrapping_add(1);
                    self.scroll_y = 0.0;
                    self.scroll_target_y = 0.0;
                    self.scroll_vel_y = 0.0;
                    self.local_master_scroll_y = 0.0;
                    self.local_master_scroll_target_y = 0.0;
                    self.local_master_scroll_vel_y = 0.0;
                }
            }
            UiAction::SetLocalMusicTab(tab) => {
                let target_sub = tab.to_subtab();
                if self.local_music_subtab != target_sub {
                    self.local_music_subtab = target_sub;
                    self.local_more_menu_open = false;
                    self.local_lib_rev = self.local_lib_rev.wrapping_add(1);
                    self.scroll_y = 0.0;
                    self.scroll_target_y = 0.0;
                    self.scroll_vel_y = 0.0;
                    self.local_master_scroll_y = 0.0;
                    self.local_master_scroll_target_y = 0.0;
                    self.local_master_scroll_vel_y = 0.0;
                }
            }
            UiAction::SelectLocalMasterGroup { tab, key } => {
                self.local_more_menu_open = false;
                let slot = match tab {
                    LocalMusicTab::Artists => Some(&mut self.local_selected_artist_key),
                    LocalMusicTab::Albums => Some(&mut self.local_selected_album_key),
                    LocalMusicTab::Folders => Some(&mut self.local_selected_folder_key),
                    LocalMusicTab::Default => None,
                };
                if let Some(s) = slot {
                    if s.as_deref() != Some(key.as_str()) {
                        *s = Some(key);
                        self.scroll_y = 0.0;
                        self.scroll_target_y = 0.0;
                        self.scroll_vel_y = 0.0;
                    }
                }
            }
            UiAction::PlayLocalVisibleTracks { index } => {
                self.local_more_menu_open = false;
                let list = self.current_local_visible_tracks();
                if !list.is_empty() {
                    let idx = index.min(list.len().saturating_sub(1));
                    self.play_tracks_async_for_backend(
                        list,
                        idx,
                        None,
                        Some(PlaybackBackend::Local),
                    );
                }
            }
            UiAction::OpenLocalVisibleTrackContextMenu { index, anchor } => {
                if let Some(track) = self.local_visible_track_at(index) {
                    self.execute_action(UiAction::OpenTrackContextMenu { track, anchor });
                }
            }
            UiAction::CycleLocalSortColumn(col) => {
                self.handle_local_cycle_sort_column(col);
            }
            UiAction::SetLocalSortMode(mode) => {
                self.handle_local_set_sort_mode(mode);
            }
            UiAction::EnterLocalBatchMode => {
                self.handle_local_enter_batch_mode();
            }
            UiAction::ExitLocalBatchMode => {
                self.handle_local_exit_batch_mode();
            }
            UiAction::LocalBatchToggleTrack(track_id) => {
                self.handle_local_batch_toggle_track(track_id);
            }
            UiAction::LocalBatchToggleSelectAll => {
                self.handle_local_batch_toggle_select_all();
            }
            UiAction::LocalBatchPlaySelected => {
                self.handle_local_batch_play_selected();
            }
            UiAction::LocalBatchQueueNextSelected => {
                self.handle_local_batch_queue_next_selected();
            }
            UiAction::LocalBatchTogglePlaylistMenu => {
                self.handle_local_batch_toggle_playlist_menu();
            }
            UiAction::LocalBatchClosePlaylistMenu => {
                self.local_batch.playlist_menu_open = false;
            }
            UiAction::LocalBatchAddToPlaylist {
                playlist_id,
                playlist_name,
            } => {
                self.handle_local_batch_add_to_playlist(playlist_id, playlist_name);
            }
            UiAction::LocalBatchRemoveSelected => {
                self.handle_local_batch_remove_selected();
            }
            UiAction::PlayLocalMusicShuffled => {
                self.local_more_menu_open = false;
                let list = self.current_local_visible_tracks();
                if !list.is_empty() {
                    self.apply_shuffle_mode(true);
                    let idx = if list.len() > 1 {
                        random_start_index(list.len())
                    } else {
                        0
                    };
                    self.play_tracks_async_for_backend(
                        list,
                        idx,
                        None,
                        Some(PlaybackBackend::Local),
                    );
                }
            }
            UiAction::FocusLocalFilter => {
                self.local_more_menu_open = false;
                self.local_filter_focused = true;
                self.search_focused = false;
                self.token_box_focused = false;
                self.nas_editor.focused_field = None;
            }
            UiAction::ClearLocalFilter => {
                self.local_filter_query.clear();
                self.local_lib_rev = self.local_lib_rev.wrapping_add(1);
            }
            UiAction::ToggleLocalSourcesChips => {
                self.local_sources_panel_open = !self.local_sources_panel_open;
                self.local_lib_rev = self.local_lib_rev.wrapping_add(1);
            }
            UiAction::ToggleLocalMoreMenu => {
                self.local_more_menu_open = !self.local_more_menu_open;
            }
            UiAction::CloseLocalMoreMenu => {
                self.local_more_menu_open = false;
            }
            UiAction::BatchMatchLocalMetadata => {
                self.local_more_menu_open = false;
                self.sync_local_library_watcher_and_lyrics_index();
                self.execute_action(UiAction::RematchAllLocalCovers);
            }
            UiAction::OpenLocalFolderPickerModal => {
                self.local_more_menu_open = false;
                self.local_filter_focused = false;
                self.local_folder_modal = Some(self.build_local_folder_picker_modal_state());
            }
            UiAction::CloseLocalFolderPickerModal => {
                self.local_folder_modal = None;
            }
            UiAction::ToggleLocalFolderModalEntry(idx) => {
                if let Some(ref mut modal) = self.local_folder_modal {
                    if let Some(entry) = modal.entries.get_mut(idx) {
                        entry.checked = !entry.checked;
                    }
                }
            }
            UiAction::AddFolderInLocalFolderModal => {
                self.spawn_sta_file_dialog(|tx, _hwnd| {
                    if let Some(folder) = pick_local_folder_dialog() {
                        let _ = tx.send(AsyncMsg::LocalFolderPicked(folder));
                    }
                });
            }
            UiAction::ConfirmLocalFolderPickerModal => {
                if let Some(modal) = self.local_folder_modal.take() {
                    let changed = Self::apply_local_folder_modal_entries(
                        &mut self.settings.local_sources,
                        &modal.entries,
                    );
                    sync_backend_runtime_globals(&self.settings);
                    if self.wake_hwnd != 0 {
                        self.save_settings();
                    }
                    self.clear_page_mem_cache();
                    self.local_lib_rev = self.local_lib_rev.wrapping_add(1);
                    let any_enabled = self.settings.local_sources.iter().any(|s| s.enabled);
                    if !any_enabled {
                        self.local_songs.clear();
                        self.local_track_file_sizes.clear();
                        self.local_track_folder_paths.clear();
                        self.local_albums.clear();
                        self.local_artists.clear();
                        self.local_folders.clear();
                        self.local_playlists.clear();
                        self.local_home_summary.clear();
                        self.sync_local_library_watcher_and_lyrics_index();
                        self.set_banner("已更新本地扫描目录（当前未勾选任何目录）".to_string(), false);
                    } else if changed {
                        self.sync_local_library_watcher_and_lyrics_index();
                        self.scan_local_library(true);
                        self.set_banner("已保存扫描目录，正在重新扫描本地音乐...".to_string(), false);
                    } else {
                        self.sync_local_library_watcher_and_lyrics_index();
                        self.scan_local_library(true);
                    }
                }
            }
            UiAction::RevealLocalTrackInExplorer(track_id) => {
                self.context_menu = None;
                let tx = self.tx.clone();
                let hwnd = self.wake_hwnd;
                self.rt.spawn(async move {
                    let res = tokio::task::spawn_blocking(move || {
                        let Some(path) = local_media::find_local_track_path(&track_id) else {
                            return Err("未找到该本地曲目对应的磁盘文件".to_string());
                        };
                        let p_str = path.to_string_lossy().to_string();
                        downloads::reveal_in_explorer(&p_str)
                    })
                    .await
                    .map_err(|e| e.to_string())
                    .and_then(|r| r);
                    if let Err(e) = res {
                        let _ = tx.send(AsyncMsg::BannerError(e));
                        Self::post_ui_wake(hwnd);
                    }
                });
            }
            UiAction::PickLocalAudioFiles => {
                self.local_more_menu_open = false;
                self.spawn_sta_file_dialog(|tx, _hwnd| {
                    let paths = pick_local_audio_files_dialog();
                    if !paths.is_empty() {
                        let _ = tx.send(AsyncMsg::LocalAudioFilesPicked(paths));
                    }
                });
            }
            UiAction::ToggleNasEditor => {
                self.nas_editor.open = !self.nas_editor.open;
                if self.nas_editor.open {
                    if self.nas_editor.kind == LocalSourceKind::LocalFolder {
                        self.nas_editor.kind = LocalSourceKind::SmbShare;
                    }
                    self.nas_editor.focused_field = Some(0);
                    self.nas_editor.test_result = None;
                } else {
                    self.nas_editor.focused_field = None;
                }
            }
            UiAction::SetNasEditorKind(kind) => {
                self.nas_editor.kind = kind;
                self.nas_editor.test_result = None;
            }
            UiAction::FocusNasField(idx) => {
                self.nas_editor.open = true;
                self.nas_editor.focused_field = Some(idx.min(2));
                self.search_focused = false;
                self.token_box_focused = false;
            }
            UiAction::TestNasConnection => {
                let path_or_url = self.nas_editor.path_or_url.trim().to_string();
                if path_or_url.is_empty() {
                    self.set_banner("请先输入网络源路径或服务器地址".to_string(), true);
                    return;
                }
                let kind = self.nas_editor.kind;
                let source = LocalNasSource {
                    id: local_media::make_source_id(kind, &path_or_url),
                    name: infer_nas_source_name(kind, &path_or_url),
                    kind,
                    path_or_url,
                    username: self.nas_editor.username.trim().to_string(),
                    password: self.nas_editor.password.clone(),
                    enabled: true,
                    recursive: true,
                };
                self.nas_editor.testing = true;
                self.nas_editor.test_result = None;
                let tx = self.tx.clone();
                let hwnd = self.wake_hwnd;
                self.set_banner("正在测试网络源连接...".to_string(), false);
                self.rt.spawn(async move {
                    let (ok, message) = match local_media::test_source_connection(&source).await {
                        Ok(msg) => (true, msg),
                        Err(err) => (false, err),
                    };
                    let _ = tx.send(AsyncMsg::LocalSourceTested { ok, message });
                    Self::post_ui_wake(hwnd);
                });
            }
            UiAction::SaveNasSource => {
                let path_or_url = self.nas_editor.path_or_url.trim().to_string();
                if path_or_url.is_empty() {
                    self.set_banner("请先输入网络源路径或服务器地址".to_string(), true);
                    return;
                }
                let kind = self.nas_editor.kind;
                let id = local_media::make_source_id(kind, &path_or_url);
                let new_src = LocalNasSource {
                    id: id.clone(),
                    name: infer_nas_source_name(kind, &path_or_url),
                    kind,
                    path_or_url,
                    username: self.nas_editor.username.trim().to_string(),
                    password: self.nas_editor.password.clone(),
                    enabled: true,
                    recursive: true,
                };
                if let Some(existing) = self.settings.local_sources.iter_mut().find(|s| s.id == id) {
                    *existing = new_src;
                } else {
                    self.settings.local_sources.push(new_src);
                }
                sync_backend_runtime_globals(&self.settings);
                self.save_settings();
                self.nas_editor.open = false;
                self.nas_editor.focused_field = None;
                self.nas_editor.path_or_url.clear();
                self.nas_editor.username.clear();
                self.nas_editor.password.clear();
                self.nas_editor.test_result = None;
                self.set_banner("已保存网络源，正在扫描曲库...".to_string(), false);
                self.sync_local_library_watcher_and_lyrics_index();
                self.scan_local_library(true);
            }
            UiAction::RemoveLocalSource(id) => {
                let prev_len = self.settings.local_sources.len();
                self.settings.local_sources.retain(|s| s.id != id);
                if self.settings.local_sources.len() != prev_len {
                    self.bump_sidebar_epoch();
                    sync_backend_runtime_globals(&self.settings);
                    self.save_settings();
                    self.clear_page_mem_cache();
                    self.local_lib_rev = self.local_lib_rev.wrapping_add(1);
                    if self.settings.local_sources.is_empty() {
                        self.local_songs.clear();
                        self.local_albums.clear();
                        self.local_artists.clear();
                        self.local_folders.clear();
                        self.local_playlists.clear();
                        self.local_home_summary.clear();
                        self.playlist_cache.clear_sidebar_for(PlaybackBackend::Local);
                        self.save_playlist_cache_async();
                        if self.settings.playback_backend == PlaybackBackend::Local {
                            self.home_shelves.clear();
                            self.browse_shelves.clear();
                            self.home_albums.clear();
                            self.home_playlists.clear();
                            self.home_songs.clear();
                            self.lib_cards.clear();
                            self.lib_songs.clear();
                            self.sidebar_playlists.clear();
                        }
                    }
                    self.sync_local_library_watcher_and_lyrics_index();
                    self.set_banner("已移除音乐源".to_string(), false);
                    if !self.settings.local_sources.is_empty() {
                        self.scan_local_library(true);
                    }
                }
            }
            UiAction::RescanLocalLibrary | UiAction::RescanLocalMedia => {
                self.local_more_menu_open = false;
                if self.settings.local_sources.is_empty() {
                    self.set_banner("请先添加至少一个本地文件夹或 NAS 网络源".to_string(), true);
                } else {
                    self.clear_page_mem_cache();
                    self.set_banner("正在重新扫描本地与 NAS 音乐库...".to_string(), false);
                    self.sync_local_library_watcher_and_lyrics_index();
                    self.scan_local_library(true);
                }
            }
            UiAction::OpenSettingsForLocalNas => {
                self.execute_action(UiAction::OpenSettingsSubpage(
                    settings_nav::SettingsSectionId::Sources,
                ));
                self.settings_scroll_to_local_nas = true;
                self.nas_editor.open = true;
                if self.nas_editor.kind == LocalSourceKind::LocalFolder {
                    self.nas_editor.kind = LocalSourceKind::SmbShare;
                }
                self.nas_editor.focused_field = Some(0);
            }
            UiAction::StartKuGouQrLogin => {
                let tx = self.tx.clone();
                let hwnd = self.wake_hwnd;
                self.set_banner("正在生成酷狗扫码登录二维码...".to_string(), false);
                self.rt.spawn(async move {
                    match kugou_api::generate_qr_login().await {
                        Ok(qr) => {
                            let key = qr.unikey.clone();
                            let _ = tx.send(AsyncMsg::KuGouQrStarted(qr));
                            Self::post_ui_wake(hwnd);
                            for _ in 0..90 {
                                tokio::time::sleep(std::time::Duration::from_millis(1600)).await;
                                if let Ok(res) = kugou_api::poll_qr_login(&key).await {
                                    let done = res.code == 4 || res.code == 0;
                                    let _ = tx.send(AsyncMsg::KuGouQrPolled {
                                        unikey: key.clone(),
                                        res,
                                    });
                                    Self::post_ui_wake(hwnd);
                                    if done {
                                        break;
                                    }
                                }
                            }
                        }
                        Err(e) => {
                            let _ = tx.send(AsyncMsg::BannerError(e));
                            Self::post_ui_wake(hwnd);
                        }
                    }
                });
            }
            UiAction::CancelKuGouQrLogin => {
                self.kugou_qr = None;
            }
            UiAction::PasteKuGouCookie => {
                if let Some(clip) = read_clipboard_unicode_text() {
                    if !self.apply_pasted_kugou_cookie(&clip) {
                        self.set_banner(
                            "剪贴板中未检测到包含 userid 与 token（或 KuGoo）的酷狗 Cookie".to_string(),
                            true,
                        );
                    }
                } else {
                    self.set_banner("剪贴板为空或无法读取".to_string(), true);
                }
            }
            UiAction::VerifyKuGouAccount => {
                if self.settings.kugou_cookie.trim().is_empty() {
                    self.set_banner("请先扫码登录或粘贴酷狗 Cookie".to_string(), true);
                } else {
                    self.set_banner("正在验证酷狗账号状态...".to_string(), false);
                    self.verify_kugou_account_async(self.settings.kugou_cookie.clone(), true);
                }
            }
            UiAction::ClearKuGouAuth => {
                self.settings.kugou_cookie.clear();
                self.settings.kugou_uid = 0;
                self.settings.kugou_nickname.clear();
                self.bump_sidebar_epoch();
                sync_backend_runtime_globals(&self.settings);
                self.save_settings();
                self.kugou_qr = None;
                self.kugou_account = kugou_api::KuGouAccountInfo {
                    logged_in: false,
                    message: "已退出酷狗账号（当前使用游客模式）".to_string(),
                    ..Default::default()
                };
                self.playlist_cache.clear_sidebar_for(PlaybackBackend::KuGou);
                self.save_playlist_cache_async();
                if self.settings.playback_backend == PlaybackBackend::KuGou {
                    self.sidebar_playlists.clear();
                }
                self.set_banner("已退出酷狗账号".to_string(), false);
            }
            UiAction::SetKuGouQuality(q) => {
                if self.settings.kugou_quality != q {
                    self.settings.kugou_quality = q;
                    sync_backend_runtime_globals(&self.settings);
                    self.save_settings();
                    self.set_banner(format!("酷狗音质已切换为 {}", q.label()), false);
                }
            }
            UiAction::OpenWebKuGou => {
                self.rt.spawn(async move {
                    let _ = tokio::task::spawn_blocking(|| {
                        open_external_browser("https://www.kugou.com/");
                    })
                    .await;
                });
            }
            UiAction::StartBiliQrLogin => {
                let tx = self.tx.clone();
                let hwnd = self.wake_hwnd;
                self.set_banner("正在生成 B 站扫码登录二维码...".to_string(), false);
                self.rt.spawn(async move {
                    match bilibili_api::generate_qr_login().await {
                        Ok(qr) => {
                            let key = qr.unikey.clone();
                            let _ = tx.send(AsyncMsg::BiliQrStarted(qr));
                            Self::post_ui_wake(hwnd);
                            for _ in 0..90 {
                                tokio::time::sleep(std::time::Duration::from_millis(1600)).await;
                                match bilibili_api::poll_qr_login(&key).await {
                                    Ok(res) => {
                                        let done = res.code == 0 || res.code == 86038;
                                        let _ = tx.send(AsyncMsg::BiliQrPolled {
                                            unikey: key.clone(),
                                            code: res.code,
                                            message: res.message,
                                            cookie: res.cookie,
                                        });
                                        Self::post_ui_wake(hwnd);
                                        if done {
                                            break;
                                        }
                                    }
                                    Err(_) => {}
                                }
                            }
                        }
                        Err(e) => {
                            let _ = tx.send(AsyncMsg::BannerError(e));
                            Self::post_ui_wake(hwnd);
                        }
                    }
                });
            }
            UiAction::CancelBiliQrLogin => {
                self.bili_qr = None;
            }
            UiAction::PasteBiliCookie => {
                if let Some(clip) = read_clipboard_unicode_text() {
                    if !self.apply_pasted_bili_cookie(&clip) {
                        self.set_banner(
                            "剪贴板中未检测到包含 SESSDATA / DedeUserID 的 B 站 Cookie".to_string(),
                            true,
                        );
                    }
                } else {
                    self.set_banner("剪贴板为空或无法读取".to_string(), true);
                }
            }
            UiAction::VerifyBiliAccount => {
                if self.settings.bili_cookie.trim().is_empty() {
                    self.set_banner("请先扫码登录或粘贴 B 站 Cookie".to_string(), true);
                } else {
                    self.set_banner("正在验证 B 站账号状态...".to_string(), false);
                    self.verify_bili_account_async(self.settings.bili_cookie.clone(), true);
                }
            }
            UiAction::ClearBiliAuth => {
                self.settings.bili_cookie.clear();
                self.settings.bili_nickname.clear();
                self.settings.bili_uid = 0;
                self.bump_sidebar_epoch();
                sync_backend_runtime_globals(&self.settings);
                self.save_settings();
                self.bili_qr = None;
                self.bili_account = bilibili_api::BiliAccountInfo {
                    logged_in: false,
                    message: "已退出 B 站账号（当前使用游客模式）".to_string(),
                    ..Default::default()
                };
                self.playlist_cache.clear_sidebar_for(PlaybackBackend::Bilibili);
                self.save_playlist_cache_async();
                if self.settings.playback_backend == PlaybackBackend::Bilibili {
                    self.sidebar_playlists.clear();
                }
                self.set_banner("已退出 B 站账号".to_string(), false);
            }
            UiAction::SetBiliQuality(q) => {
                self.settings.bili_quality = q;
                sync_backend_runtime_globals(&self.settings);
                self.save_settings();
                self.set_banner(format!("B 站音频音质已设为：{}", q.label()), false);
            }
            UiAction::SetBiliCdnPref(pref) => {
                self.settings.bili_cdn_pref = pref;
                sync_backend_runtime_globals(&self.settings);
                self.save_settings();
                self.set_banner(format!("B 站音频 CDN 偏好已设为：{}", pref.label()), false);
            }
            UiAction::ToggleBiliPreferDolby => {
                self.settings.bili_prefer_dolby = !self.settings.bili_prefer_dolby;
                sync_backend_runtime_globals(&self.settings);
                self.save_settings();
                self.set_banner(
                    if self.settings.bili_prefer_dolby {
                        "已开启优先杜比音轨（需系统安装杜比解码器）".to_string()
                    } else {
                        "已关闭优先杜比音轨（优先 FLAC / 192k AAC）".to_string()
                    },
                    false,
                );
            }
            UiAction::ToggleBiliReportHistory => {
                self.settings.bili_report_history = !self.settings.bili_report_history;
                self.save_settings();
                self.set_banner(
                    if self.settings.bili_report_history {
                        "已开启 B 站观看历史同步上报".to_string()
                    } else {
                        "已关闭 B 站观看历史同步上报".to_string()
                    },
                    false,
                );
            }
            UiAction::ToggleHomeShelfExpand(shelf_id) => {
                if !self.expanded_shelf_ids.remove(&shelf_id) {
                    self.expanded_shelf_ids.insert(shelf_id);
                }
                self.expanded_shelves_rev = self.expanded_shelves_rev.wrapping_add(1);
            }
            UiAction::OpenShelfMore(target) => match target {
                ShelfMoreTarget::None => {}
                ShelfMoreTarget::ExpandInline => {}
                ShelfMoreTarget::OpenContainer { kind, id, title } => {
                    self.navigate_to(PageRoute::ContainerDetail {
                        kind,
                        id,
                        title_hint: title,
                    });
                }
                ShelfMoreTarget::OpenRoute(tab) => {
                    let route = match tab {
                        LibraryTabKind::RecentHistory => PageRoute::LibRecent,
                        LibraryTabKind::Playlists => PageRoute::LibPlaylists,
                        LibraryTabKind::Albums => PageRoute::LibAlbums,
                        LibraryTabKind::Artists => PageRoute::LibArtists,
                        LibraryTabKind::Songs => PageRoute::LibSongs,
                        LibraryTabKind::ForYou => PageRoute::LibForYou,
                    };
                    self.navigate_to(route);
                }
            },
            UiAction::PlayShelfTrack {
                from_browse,
                section_index,
                track_index,
            } => {
                let sec_opt = if from_browse {
                    self.browse_sections.get(section_index)
                } else {
                    self.home_sections.get(section_index)
                };
                let tracks = sec_opt.map(resolve_section_tracks).unwrap_or_default();
                if !tracks.is_empty() {
                    let idx = track_index.min(tracks.len() - 1);
                    self.play_tracklist_unified(tracks, idx, None);
                }
            }
            UiAction::SetPlayHistoryTab(tab) => {
                if self.active_history_tab != tab {
                    self.active_history_tab = tab;
                    self.recent_history_rev = self.recent_history_rev.wrapping_add(1);
                    self.scroll_y = 0.0;
                    self.scroll_target_y = 0.0;
                    self.scroll_vel_y = 0.0;
                }
            }
            UiAction::ClearLocalPlayHistory => {
                let be = self.settings.playback_backend;
                self.play_history_store.clear_backend(be);
                self.recent_history_rev = self.recent_history_rev.wrapping_add(1);
                self.save_play_history_async();
                self.set_banner("已清空当前音源的本地听歌记录".to_string(), false);
            }
            UiAction::PlayHistoryTrackList { tab, index } => {
                let entries = match tab {
                    PlayHistoryTab::RecentTracks => self.merged_recent_history_tracks(),
                    PlayHistoryTab::TopWeek => self.recent_history_bundle.top_week.clone(),
                    PlayHistoryTab::TopAllTime => self.recent_history_bundle.top_all_time.clone(),
                    PlayHistoryTab::RecentContainers => Vec::new(),
                };
                let list: Vec<AgentTrackInput> =
                    entries.into_iter().map(|e| e.track).collect();
                if !list.is_empty() {
                    let idx = index.min(list.len() - 1);
                    self.play_tracklist_unified(list, idx, None);
                }
            }
            UiAction::OpenWebBilibili => {
                open_external_browser("https://www.bilibili.com/");
            }
            UiAction::SetSleepTimer(mins_code) => {
                self.set_sleep_timer(mins_code);
            }
            UiAction::SetStorefront(sf) => {
                self.settings.storefront = sf;
                self.settings.storefront_customized = true;
                self.save_settings();
                self.fetch_home_charts();
            }
            UiAction::SyncOfficialClientAccount => {
                if self.wake_hwnd != 0 {
                    let need_legacy = self.settings.user_token.is_empty();
                    let tx = self.tx.clone();
                    let hwnd = self.wake_hwnd;
                    self.set_banner("正在异步扫描原装 Apple Music 客户端账号...".to_string(), false);
                    self.rt.spawn(async move {
                        let (official, legacy_token, legacy_storefront) =
                            tokio::task::spawn_blocking(move || {
                                let off = am_api::detect_official_am_account();
                                let (ltok, lsf) = if need_legacy {
                                    let leg = am_api::import_legacy_amlight_credentials();
                                    (leg.user_token, leg.storefront)
                                } else {
                                    (None, None)
                                };
                                (off, ltok, lsf)
                            })
                            .await
                            .unwrap_or_default();
                        let _ = tx.send(AsyncMsg::OfficialAccountDetected {
                            official,
                            legacy_token,
                            legacy_storefront,
                            show_banner: true,
                        });
                        Self::post_ui_wake(hwnd);
                    });
                } else {
                    self.official_account = am_api::detect_official_am_account();
                    if let Some(ref off_sf) = self.official_account.storefront {
                        self.settings.storefront = off_sf.clone();
                        self.settings.storefront_customized = false;
                    }
                }
            }
            UiAction::CheckDrmHealth => {
                self.refresh_drm_health_async(true);
            }
            UiAction::RunDrmRepair => {
                if self.drm_repair_running {
                    return;
                }
                self.drm_repair_running = true;
                self.set_banner("正在请求管理员权限并执行 DRM 修复（自动备份）...".to_string(), false);
                let tx = self.tx.clone();
                let hwnd = self.wake_hwnd;
                self.rt.spawn(async move {
                    let banner = match tokio::task::spawn_blocking(|| {
                        let _ = am_agent::disconnect_agent();
                        drm_fix::run_elevated_drm_repair_blocking()
                    })
                    .await
                    {
                        Ok(Ok(msg)) => Some((msg, false)),
                        Ok(Err(e)) => Some((e, true)),
                        Err(e) => Some((format!("修复任务异常: {e}"), true)),
                    };
                    let report = tokio::task::spawn_blocking(drm_fix::check_apple_music_drm_health)
                        .await
                        .unwrap_or_default();
                    let _ = tx.send(AsyncMsg::DrmDiagUpdated { report, banner });
                    Self::post_ui_wake(hwnd);
                });
            }
            UiAction::OpenDrmFixRepo => {
                open_external_browser(drm_fix::DRM_FIX_REPO_URL);
            }
            UiAction::OpenSettingsToDiagnostics => {
                if self.request_settings_window(Some(settings_nav::SettingsSectionId::Sources)) {
                    self.settings_scroll_to_compat_diag = true;
                    return;
                }
                if self.route == PageRoute::Settings {
                    self.refresh_amp_compat_async(false);
                    if self.recent_playback_mismatches.is_empty() {
                        let existing = am_agent::recent_playback_mismatches();
                        if !existing.is_empty() {
                            self.recent_playback_mismatches = existing;
                        }
                    }
                } else {
                    self.navigate_to(PageRoute::Settings);
                }
                self.settings_scroll_to_compat_diag = true;
                self.settings_nav
                    .open_subpage_instant(settings_nav::SettingsSectionId::Sources);
                self.scroll_y = 0.0;
                self.scroll_target_y = 0.0;
                self.scroll_vel_y = 0.0;
                self.backdrop_fp.valid = false;
            }
            UiAction::VerifyAmpCommandTable => {
                if self.amp_compat_checking {
                    return;
                }
                self.amp_compat_checking = true;
                self.set_banner(
                    "正在检测 Apple Music 版本与命令表并写入日志...".to_string(),
                    false,
                );
                let tx = self.tx.clone();
                let hwnd = self.wake_hwnd;
                self.rt.spawn(async move {
                    let connect_if_needed = am_agent::is_agent_connected();
                    let res = tokio::task::spawn_blocking(move || {
                        am_agent::inspect_and_log_command_table(connect_if_needed)
                    })
                    .await;
                    match res {
                        Ok(Ok(report)) => {
                            let banner = Some(Self::format_amp_compat_verify_banner(&report));
                            let _ = tx.send(AsyncMsg::AmpCompatUpdated { report, banner });
                        }
                        Ok(Err(e)) => {
                            let fallback =
                                tokio::task::spawn_blocking(amp_compat::detect_and_resolve_offline)
                                    .await
                                    .unwrap_or_else(|_| amp_compat::detect_and_resolve_offline());
                            let _ = tx.send(AsyncMsg::AmpCompatUpdated {
                                report: fallback,
                                banner: Some((format!("命令表检测失败：{e}"), true)),
                            });
                        }
                        Err(e) => {
                            let fallback = amp_compat::detect_and_resolve_offline();
                            let _ = tx.send(AsyncMsg::AmpCompatUpdated {
                                report: fallback,
                                banner: Some((format!("命令表检测任务异常：{e}"), true)),
                            });
                        }
                    }
                    Self::post_ui_wake(hwnd);
                });
            }
            UiAction::OpenAppleMusicStore => {
                open_external_browser(amp_compat::APPLE_MUSIC_MS_STORE_URI);
                self.set_banner(
                    "正在打开 Microsoft Store（Apple Music 页面）...".to_string(),
                    false,
                );
            }
            UiAction::ClearPlaybackMismatchErrors => {
                self.playback_mismatch_unread_count = 0;
                self.recent_playback_mismatches.clear();
                am_agent::clear_playback_mismatches();
                self.settled_home_baseline_valid = false;
                self.set_banner(
                    "已清除播放异常提示（历史诊断记录仍保留在日志文件中）".to_string(),
                    false,
                );
            }
            UiAction::FocusTokenBox => {
                self.token_box_focused = true;
                self.search_focused = false;
            }
            UiAction::PasteUserToken => {
                if let Some(clip) = read_clipboard_unicode_text() {
                    if !self.apply_pasted_user_token(&clip) {
                        self.set_banner("剪贴板中未识别到有效 Token 内容".to_string(), true);
                    }
                } else {
                    self.set_banner("剪贴板为空或无法读取".to_string(), true);
                }
            }
            UiAction::OpenWebAppleMusic => {
                let url = format!("https://music.apple.com/{}/browse", self.settings.storefront);
                open_external_browser(&url);
            }
            UiAction::VerifyUserToken => {
                let utok = non_empty_opt(&self.settings.user_token);
                let sf = Some(self.settings.storefront.clone());
                let tx = self.tx.clone();
                let hwnd = self.wake_hwnd;
                self.rt.spawn(async move {
                    match am_api::verify_am_auth(utok, sf).await {
                        Ok(res) => {
                            let _ = tx.send(AsyncMsg::AuthVerified(res));
                        }
                        Err(e) => {
                            let _ = tx.send(AsyncMsg::BannerError(e));
                        }
                    }
                    Self::post_ui_wake(hwnd);
                });
            }
            UiAction::ClearUserToken => {
                self.settings.user_token.clear();
                self.settings.token_cleared_by_user = true;
                web_am_player::set_seed_user_token("");
                self.save_settings();
                self.playlist_cache
                    .clear_sidebar_for(PlaybackBackend::AppleMusicNative);
                self.playlist_cache.details.retain(|_, d| {
                    !is_sidebar_playlist_kind_for_backend(
                        &d.kind,
                        PlaybackBackend::AppleMusicNative,
                    )
                });
                self.save_playlist_cache_async();
                if self.settings.playback_backend.is_apple_music() {
                    self.bump_sidebar_epoch();
                    self.sidebar_playlists.clear();
                    self.lib_cards.clear();
                    self.lib_songs.clear();
                    self.lib_cards_rev = self.lib_cards_rev.wrapping_add(1);
                    self.lib_songs_rev = self.lib_songs_rev.wrapping_add(1);
                }
                self.auth_result = None;
                self.set_banner("已清除 Media-User-Token".to_string(), false);
            }
            UiAction::SetUseBuiltinService(v) => {
                self.settings.use_builtin_service = v;
                self.save_settings();
            }
            UiAction::DisconnectBuiltinService => {
                let tx = self.tx.clone();
                let hwnd = self.wake_hwnd;
                self.rt.spawn(async move {
                    let _ = tokio::task::spawn_blocking(am_agent::disconnect_agent).await;
                    let st = tokio::task::spawn_blocking(am_agent::get_agent_status)
                        .await
                        .unwrap_or_default();
                    let _ = tx.send(AsyncMsg::AgentStatusUpdated(st));
                    let _ = tx.send(AsyncMsg::BannerNotice("已停止并释放播放服务会话".to_string()));
                    Self::post_ui_wake(hwnd);
                });
            }
            UiAction::SetStreamingQuality { lossless, quality } => {
                let mut next = self.audio_prefs.clone();
                next.lossless_enabled = lossless;
                next.streaming_audio_quality = quality;
                next.download_audio_quality = quality;
                self.save_audio_prefs_async(next);
            }
            UiAction::SetAtmosMode(m) => {
                let mut next = self.audio_prefs.clone();
                next.dolby_atmos_setting = m;
                self.save_audio_prefs_async(next);
            }
            UiAction::ToggleSoundCheck => {
                let mut next = self.audio_prefs.clone();
                next.sound_check_enabled = !next.sound_check_enabled;
                self.save_audio_prefs_async(next);
            }
            UiAction::ToggleCrossfade => {
                let mut next = self.audio_prefs.clone();
                next.crossfade_songs_enabled = !next.crossfade_songs_enabled;
                self.save_audio_prefs_async(next);
            }
            UiAction::ToggleSmtcPublish => {
                self.settings.smtc_publish_enabled = !self.settings.smtc_publish_enabled;
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
                self.sync_smtc_publisher(true);
            }
            UiAction::ToggleGlobalHotkeys => {
                self.settings.global_hotkeys_enabled = !self.settings.global_hotkeys_enabled;
                if !self.settings.global_hotkeys_enabled {
                    self.recording_global_hotkey = None;
                    self.global_hotkey_conflicts = [false; 3];
                    self.global_hotkey_fallback_active = [false; 3];
                }
                if self.wake_hwnd != 0 {
                    self.save_settings();
                    Self::post_win_msg(self.wake_hwnd, WM_APP_SYNC_GLOBAL_HOTKEYS);
                }
            }
            UiAction::StartRecordGlobalHotkey(slot) => {
                if self.recording_global_hotkey == Some(slot) {
                    self.recording_global_hotkey = None;
                } else {
                    self.recording_global_hotkey = Some(slot);
                }
                if self.wake_hwnd != 0 {
                    Self::post_win_msg(self.wake_hwnd, WM_APP_SYNC_GLOBAL_HOTKEYS);
                }
            }
            UiAction::ResetGlobalHotkeys => {
                self.recording_global_hotkey = None;
                self.global_hotkey_conflicts = [false; 3];
                self.global_hotkey_fallback_active = [false; 3];
                self.settings.global_hotkey_play_pause = GlobalHotkeyBinding::default_play_pause();
                self.settings.global_hotkey_next = GlobalHotkeyBinding::default_next_track();
                self.settings.global_hotkey_prev = GlobalHotkeyBinding::default_prev_track();
                if self.wake_hwnd != 0 {
                    self.save_settings();
                    Self::post_win_msg(self.wake_hwnd, WM_APP_SYNC_GLOBAL_HOTKEYS);
                }
                self.set_banner("已恢复默认全局媒体快捷键".to_string(), false);
            }
            UiAction::ToggleAmExclusiveMode => {
                let next_on = !self.settings.am_exclusive_enabled;
                self.settings.am_exclusive_enabled = next_on;
                let mut disabled_binaural = false;
                if next_on && (self.binaural.active || self.binaural.config.enabled) {
                    let mut cfg = self.binaural.config.clone();
                    cfg.enabled = false;
                    self.apply_binaural_async(cfg);
                    disabled_binaural = true;
                }
                self.sync_am_exclusive_config();
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
                if next_on && disabled_binaural {
                    self.set_banner(
                        "已开启 WASAPI 独占输出 (绕过 SRC)，并已关闭本地双耳空间渲染".to_string(),
                        false,
                    );
                } else if next_on {
                    self.set_banner("已开启 WASAPI 独占输出 (绕过 SRC)".to_string(), false);
                } else {
                    self.set_banner("已关闭 WASAPI 独占输出".to_string(), false);
                }
            }
            UiAction::ToggleLocalBitPerfect => {
                let next_on = !self.settings.local_bitperfect_enabled;
                self.settings.local_bitperfect_enabled = next_on;
                crate::native_player::set_bitperfect_enabled(next_on);
                let mut disabled_binaural = false;
                if next_on && (self.binaural.active || self.binaural.config.enabled) {
                    let mut cfg = self.binaural.config.clone();
                    cfg.enabled = false;
                    self.apply_binaural_async(cfg);
                    disabled_binaural = true;
                }
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
                let msg = match (next_on, disabled_binaural) {
                    (true, true) => "已开启无损直通，本地双耳空间渲染已关闭",
                    (true, false) => "已开启无损直通",
                    (false, _) => "已关闭无损直通",
                };
                self.set_banner(msg.to_string(), false);
            }
            UiAction::SetAmExclusiveHardwareBufferMs(ms) => {
                let clamped = crate::am_exclusive::clamp_hardware_buffer_ms(ms);
                self.settings.am_exclusive_hardware_buffer_ms = clamped;
                self.sync_am_exclusive_config();
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            UiAction::ToggleAmExclusiveAllowResampling => {
                self.settings.am_exclusive_allow_resampling =
                    !self.settings.am_exclusive_allow_resampling;
                self.sync_am_exclusive_config();
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            UiAction::SelectOutputDevice(dev_id) => {
                if audio_viz::is_follow_system_default_device_id(&dev_id) {
                    self.execute_action(UiAction::SelectFollowSystemDefaultOutput);
                    return;
                }
                self.settings.follow_system_default_output = false;
                self.settings.preferred_output_device_id = dev_id.clone();
                self.show_output_device_popover = false;
                audio_viz::set_preferred_output_device_id(Some(dev_id.clone()));
                native_player::notify_output_device_changed();
                if self.wake_hwnd == 0 {
                    return;
                }
                self.save_settings();
                let tx = self.tx.clone();
                let hwnd = self.wake_hwnd;
                self.rt.spawn(async move {
                    let res = tokio::task::spawn_blocking(move || {
                        let bst = binaural_dsp::get_binaural_status();
                        if bst.active && dev_id.trim() != bst.config.capture_bus_id {
                            let mut cfg = bst.config;
                            cfg.target_device_id = dev_id;
                            let _ = binaural_dsp::apply_binaural_config(cfg)?;
                            audio_viz::list_output_devices()
                        } else {
                            if bst.active {
                                binaural_dsp::shutdown_binaural_cleanly();
                            }
                            audio_viz::set_output_device(&dev_id)
                        }
                    })
                    .await;
                    match res {
                        Ok(Ok(devs)) => {
                            let _ = tx.send(AsyncMsg::DevicesLoaded(devs));
                        }
                        Ok(Err(e)) => {
                            let _ = tx.send(AsyncMsg::BannerError(e));
                        }
                        _ => {}
                    }
                    Self::post_ui_wake(hwnd);
                });
            }
            UiAction::ToggleOutputDevicePopover => {
                self.show_output_device_popover = !self.show_output_device_popover;
                if self.show_output_device_popover {
                    self.show_queue_popover = false;
                    self.show_more_popover = false;
                    self.context_menu = None;
                    self.output_device_scroll_y = 0.0;
                    self.output_device_scroll_target_y = 0.0;
                    self.output_device_scroll_vel_y = 0.0;
                    Self::trigger_open_spring(
                        &mut self.output_device_popover_open_spring,
                        self.settings.reduce_motion,
                    );
                    let stale = self.devices.is_empty()
                        || self
                            .last_devices_refreshed_at
                            .is_none_or(|t| t.elapsed() >= std::time::Duration::from_secs(4));
                    if stale && self.wake_hwnd != 0 {
                        let tx = self.tx.clone();
                        let hwnd = self.wake_hwnd;
                        self.rt.spawn(async move {
                            if let Ok(Ok(devs)) =
                                tokio::task::spawn_blocking(audio_viz::list_output_devices).await
                            {
                                let _ = tx.send(AsyncMsg::DevicesLoaded(devs));
                                Self::post_ui_wake(hwnd);
                            }
                        });
                    }
                }
            }
            UiAction::CloseOutputDevicePopover => {
                self.show_output_device_popover = false;
            }
            UiAction::SelectFollowSystemDefaultOutput => {
                self.settings.follow_system_default_output = true;
                self.settings.preferred_output_device_id.clear();
                self.show_output_device_popover = false;
                audio_viz::set_preferred_output_device_id(None);
                native_player::notify_output_device_changed();
                self.set_banner("音频输出已设为：跟随系统默认".to_string(), false);
                if self.wake_hwnd == 0 {
                    return;
                }
                self.save_settings();
                let tx = self.tx.clone();
                let hwnd = self.wake_hwnd;
                self.rt.spawn(async move {
                    let res = tokio::task::spawn_blocking(|| {
                        let bst = binaural_dsp::get_binaural_status();
                        if bst.active {
                            binaural_dsp::shutdown_binaural_cleanly();
                        }
                        audio_viz::apply_follow_system_default_output()
                    })
                    .await;
                    match res {
                        Ok(Ok(devs)) => {
                            let _ = tx.send(AsyncMsg::DevicesLoaded(devs));
                        }
                        Ok(Err(e)) => {
                            let _ = tx.send(AsyncMsg::BannerError(e));
                        }
                        _ => {}
                    }
                    Self::post_ui_wake(hwnd);
                });
            }
            UiAction::SetCloseWindowAction(act) => {
                self.settings.close_window_action = act;
                if self.wake_hwnd != 0 {
                    self.save_settings();
                    self.flush_pending_disk_writes_sync();
                }
            }
            UiAction::ClosePromptToggleRemember => {
                self.close_prompt_remember = !self.close_prompt_remember;
            }
            UiAction::ClosePromptChoose(choice) => {
                self.close_prompt_open = false;
                if self.close_prompt_remember {
                    self.settings.close_window_action = choice;
                    if self.wake_hwnd != 0 {
                        self.save_settings();
                        self.flush_pending_disk_writes_sync();
                    }
                }
                match choice {
                    CloseWindowAction::MinimizeToTray => {
                        self.close_prompt_open_spring.snap(0.0);
                        Self::post_win_msg(self.wake_hwnd, WM_APP_TRAY_HIDE_WINDOW);
                    }
                    CloseWindowAction::Exit => {
                        Self::post_win_msg(self.wake_hwnd, WM_APP_TRAY_FORCE_EXIT);
                    }
                    CloseWindowAction::Ask => {}
                }
            }
            UiAction::ClosePromptCancel => {
                self.close_prompt_open = false;
            }
            UiAction::StartNetEaseHeartbeatMode {
                song_id,
                playlist_id,
            } => {
                self.handle_action_start_netease_heartbeat(song_id, playlist_id);
            }
            UiAction::SetVizFpsCap(cap) => {
                self.settings.viz_fps_cap = cap;
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            UiAction::SetLyricsFpsCap(cap) => {
                self.settings.lyrics_fps_cap = cap;
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            UiAction::SetVizCustomFps(fps) => {
                self.settings.viz_fps_cap = FpsCap::Custom;
                self.settings.viz_custom_fps = fps.clamp(30, 360);
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            UiAction::ScrubVizCustomFps(bar) => {
                let t = ((self.mouse_pos.0 - bar.x) / bar.w.max(1.0)).clamp(0.0, 1.0);
                self.settings.viz_fps_cap = FpsCap::Custom;
                self.settings.viz_custom_fps = ((30.0 + t * 330.0).round() as u32).clamp(30, 360);
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            UiAction::SetLyricsCustomFps(fps) => {
                self.settings.lyrics_fps_cap = FpsCap::Custom;
                self.settings.lyrics_custom_fps = fps.clamp(30, 360);
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            UiAction::ScrubLyricsCustomFps(bar) => {
                let t = ((self.mouse_pos.0 - bar.x) / bar.w.max(1.0)).clamp(0.0, 1.0);
                self.settings.lyrics_fps_cap = FpsCap::Custom;
                self.settings.lyrics_custom_fps = ((30.0 + t * 330.0).round() as u32).clamp(30, 360);
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            UiAction::ToggleLyricsLimitUnfocusedFps => {
                self.settings.lyrics_limit_unfocused_fps = !self.settings.lyrics_limit_unfocused_fps;
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            UiAction::SetWindowCornerRadius(rad) => {
                self.settings.window_corner_radius = rad.clamp(0.0, 28.0).round();
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            UiAction::ScrubWindowCornerRadius(bar) => {
                let t = ((self.mouse_pos.0 - bar.x) / bar.w.max(1.0)).clamp(0.0, 1.0);
                self.settings.window_corner_radius = (t * 28.0).round();
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            UiAction::ToggleLiquidGlass => {
                let next = match self.surface_style() {
                    UiSurfaceStyle::LiquidGlass => UiSurfaceStyle::FrostedGlass,
                    UiSurfaceStyle::FrostedGlass | UiSurfaceStyle::Solid => {
                        UiSurfaceStyle::LiquidGlass
                    }
                };
                self.settings.set_surface_style(next);
                self.settings.liquid_glass_v2_migrated = true;
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            UiAction::SetUiSurfaceStyle(style) => {
                self.settings.set_surface_style(style);
                self.settings.liquid_glass_v2_migrated = true;
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            UiAction::SetFrostedGlassOpacity(opacity) => {
                self.settings.frosted_glass_opacity = clamp_frosted_glass_opacity(opacity);
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            UiAction::ScrubFrostedGlassOpacity(bar) => {
                let t = ((self.mouse_pos.0 - bar.x) / bar.w.max(1.0)).clamp(0.0, 1.0);
                let span = d2d_renderer::MAX_FROSTED_GLASS_OPACITY
                    - d2d_renderer::MIN_FROSTED_GLASS_OPACITY;
                let raw = d2d_renderer::MIN_FROSTED_GLASS_OPACITY + t * span;
                let snapped = (raw * 100.0).round() / 100.0;
                self.settings.frosted_glass_opacity = clamp_frosted_glass_opacity(snapped);
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            UiAction::SetFrostedGlassResolution(resolution) => {
                self.settings.frosted_glass_resolution = clamp_frosted_glass_resolution(resolution);
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            UiAction::SetFrostedGlassBorderLightInDark(light) => {
                if self.settings.frosted_glass_border_light_in_dark != light {
                    self.settings.frosted_glass_border_light_in_dark = light;
                    self.backdrop_fp.valid = false;
                    if self.wake_hwnd != 0 {
                        self.save_settings();
                    }
                }
            }
            UiAction::SetFrostedGlassBorderLightInLight(light) => {
                if self.settings.frosted_glass_border_light_in_light != light {
                    self.settings.frosted_glass_border_light_in_light = light;
                    self.backdrop_fp.valid = false;
                    if self.wake_hwnd != 0 {
                        self.save_settings();
                    }
                }
            }
            UiAction::ScrubFrostedGlassResolution(bar) => {
                let t = ((self.mouse_pos.0 - bar.x) / bar.w.max(1.0)).clamp(0.0, 1.0);
                let span = d2d_renderer::MAX_FROSTED_GLASS_RESOLUTION
                    - d2d_renderer::MIN_FROSTED_GLASS_RESOLUTION;
                let raw = d2d_renderer::MIN_FROSTED_GLASS_RESOLUTION + t * span;
                let snapped = (raw * 20.0).round() / 20.0;
                self.settings.frosted_glass_resolution = clamp_frosted_glass_resolution(snapped);
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            UiAction::SetLiquidGlassStyle(style) => {
                self.settings.liquid_glass_style = style;
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            UiAction::ScrubLiquidGlassRefraction(bar) => {
                let t = ((self.mouse_pos.0 - bar.x) / bar.w.max(1.0)).clamp(0.0, 1.0);
                let v = ((t * 1.8) * 20.0).round() / 20.0;
                self.settings.liquid_glass_refraction = v.clamp(0.0, 1.8);
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            UiAction::ScrubLiquidGlassDispersion(bar) => {
                let t = ((self.mouse_pos.0 - bar.x) / bar.w.max(1.0)).clamp(0.0, 1.0);
                let v = ((t * 2.0) * 20.0).round() / 20.0;
                self.settings.liquid_glass_dispersion = v.clamp(0.0, 2.0);
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            UiAction::SetCustomBgMode(mode) => {
                self.settings.custom_bg_mode = mode;
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            UiAction::SetCustomBgColor(rgb) => {
                self.set_active_custom_bg_stop_rgb(rgb);
                self.settings.custom_bg_mode = CustomBgMode::SolidColor;
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            UiAction::ToggleCustomBgGradient => {
                self.settings.custom_bg_gradient_enabled =
                    !self.settings.custom_bg_gradient_enabled;
                self.settings.custom_bg_mode = CustomBgMode::SolidColor;
                if !self.settings.custom_bg_gradient_enabled {
                    self.active_custom_bg_stop = CustomBgGradientStop::Start;
                }
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            UiAction::SetCustomBgGradientStop(stop) => {
                self.active_custom_bg_stop = stop;
            }
            UiAction::ToggleCustomBgGradientMid => {
                if self.settings.custom_bg_gradient_mid_color.is_some() {
                    self.settings.custom_bg_gradient_mid_color = None;
                    if self.active_custom_bg_stop == CustomBgGradientStop::Mid {
                        self.active_custom_bg_stop = CustomBgGradientStop::Start;
                    }
                } else {
                    let s = self.settings.custom_bg_color;
                    let e = self.settings.custom_bg_gradient_end_color;
                    let mid = [
                        ((s[0] as u16 + e[0] as u16) / 2) as u8,
                        ((s[1] as u16 + e[1] as u16) / 2) as u8,
                        ((s[2] as u16 + e[2] as u16) / 2) as u8,
                    ];
                    self.settings.custom_bg_gradient_mid_color = Some(mid);
                    self.active_custom_bg_stop = CustomBgGradientStop::Mid;
                }
                self.settings.custom_bg_mode = CustomBgMode::SolidColor;
                self.settings.custom_bg_gradient_enabled = true;
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            UiAction::SetCustomBgGradientAngle(deg) => {
                self.settings.custom_bg_gradient_angle_deg = if deg.is_finite() {
                    deg.rem_euclid(360.0)
                } else {
                    default_custom_bg_gradient_angle_deg()
                };
                self.settings.custom_bg_mode = CustomBgMode::SolidColor;
                self.settings.custom_bg_gradient_enabled = true;
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            UiAction::ScrubCustomBgGradientAngle(bar) => {
                let t = ((self.mouse_pos.0 - bar.x) / bar.w.max(1.0)).clamp(0.0, 1.0);
                let deg = (t * 360.0).round().clamp(0.0, 360.0);
                self.settings.custom_bg_gradient_angle_deg = if deg >= 360.0 { 0.0 } else { deg };
                self.settings.custom_bg_mode = CustomBgMode::SolidColor;
                self.settings.custom_bg_gradient_enabled = true;
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            UiAction::ScrubCustomBgRed(bar) => {
                let x = self.mouse_pos.0;
                self.apply_custom_bg_stop_channel(RgbChannel::R, bar, x, true);
            }
            UiAction::ScrubCustomBgGreen(bar) => {
                let x = self.mouse_pos.0;
                self.apply_custom_bg_stop_channel(RgbChannel::G, bar, x, true);
            }
            UiAction::ScrubCustomBgBlue(bar) => {
                let x = self.mouse_pos.0;
                self.apply_custom_bg_stop_channel(RgbChannel::B, bar, x, true);
            }
            UiAction::ScrubCustomBgDim(bar) => {
                let t = ((self.mouse_pos.0 - bar.x) / bar.w.max(1.0)).clamp(0.0, 1.0);
                let v = ((t * 0.85) * 100.0).round() / 100.0;
                self.settings.custom_bg_dim = v.clamp(0.0, 0.85);
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            UiAction::ScrubCustomBgBlur(bar) => {
                let t = ((self.mouse_pos.0 - bar.x) / bar.w.max(1.0)).clamp(0.0, 1.0);
                let v = (t * 24.0).round();
                self.settings.custom_bg_blur = v.clamp(0.0, 24.0);
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            UiAction::ApplyThemePreset(idx) => {
                self.settings.clear_active_theme_pack_overrides();
                self.handle_action_apply_theme_preset(idx);
            }
            UiAction::SetActiveThemeRole(role) => {
                self.active_theme_role = role;
            }
            UiAction::ResetCustomTheme => {
                self.settings.clear_active_theme_pack_overrides();
                self.handle_action_reset_custom_theme();
            }
            UiAction::SetThemeColor(target, rgb) => {
                if matches!(
                    target,
                    ThemeColorTarget::Accent
                        | ThemeColorTarget::Canvas
                        | ThemeColorTarget::Surface
                        | ThemeColorTarget::Text
                ) {
                    self.settings.clear_active_theme_pack_overrides();
                }
                self.handle_action_set_theme_color(target, rgb);
            }
            UiAction::ToggleThemeColorRgb(target) => {
                self.handle_action_toggle_theme_color_rgb(target);
            }
            UiAction::ScrubThemeColorChannel(target, ch, bar) => {
                let x = self.mouse_pos.0;
                self.apply_theme_color_channel(target, ch, bar, x, true);
            }
            UiAction::ScrubLiquidGlassTintAlpha(bar) => {
                let x = self.mouse_pos.0;
                self.apply_liquid_glass_tint_alpha(bar, x, true);
            }
            UiAction::PickCustomBgFile => {
                if self.wake_hwnd != 0 {
                    self.spawn_pick_custom_bg_dialog();
                }
            }
            UiAction::ClearCustomBgFile => {
                self.settings.custom_bg_path.clear();
                if self.settings.custom_bg_mode == CustomBgMode::CustomMedia {
                    self.settings.custom_bg_mode = CustomBgMode::Default;
                }
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
                self.set_banner("已恢复默认背景".to_string(), false);
            }
            UiAction::TogglePageCache => {
                self.settings.page_cache_enabled = !self.settings.page_cache_enabled;
                if !self.settings.page_cache_enabled {
                    self.clear_page_mem_cache();
                } else {
                    self.schedule_background_prewarm();
                }
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            UiAction::ClearPageCache => {
                self.clear_page_mem_cache();
                self.set_banner("已清空页面缓存，下次访问将重新拉取最新数据".to_string(), false);
            }
            UiAction::NudgeLyricsOffset(delta) => {
                self.handle_lyrics_action(LyricsHitAction::NudgeLyricsOffset(delta));
            }
            UiAction::ResetLyricsOffset => {
                self.handle_lyrics_action(LyricsHitAction::ResetLyricsOffset);
            }
            UiAction::ToggleLyricsLeftEnlarged => {
                self.settings.lyrics_left_enlarged = !self.settings.lyrics_left_enlarged;
                self.lyrics_view.left_enlarged = self.settings.lyrics_left_enlarged;
                self.lyrics_view.invalidate_layout_cache();
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            UiAction::ToggleLyricsCenterAxis => {
                self.settings.lyrics_center_axis = !self.settings.lyrics_center_axis;
                self.lyrics_view.center_axis = self.settings.lyrics_center_axis;
                self.lyrics_view.invalidate_layout_cache();
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            UiAction::ToggleLyricsAutoHideTradZhTranslation => {
                self.settings.lyrics_auto_hide_trad_zh_translation =
                    !self.settings.lyrics_auto_hide_trad_zh_translation;
                self.lyrics_view.auto_hide_trad_zh_translation =
                    self.settings.lyrics_auto_hide_trad_zh_translation;
                self.lyrics_view.translation_track_override = None;
                self.lyrics_view.invalidate_layout_cache();
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            UiAction::ToggleLyricsShowTranslation => {
                if self.lyrics_view.toggle_translation_from_button() {
                    self.settings.lyrics_show_translation = self.lyrics_view.show_translation;
                    if self.wake_hwnd != 0 {
                        self.save_settings();
                    }
                }
                self.settled_home_baseline_valid = false;
                self.backdrop_fp.valid = false;
            }
            UiAction::ToggleLyricsShowRomaji => {
                self.settings.lyrics_show_romaji = !self.settings.lyrics_show_romaji;
                self.lyrics_view.show_romaji = self.settings.lyrics_show_romaji;
                self.lyrics_view.invalidate_layout_cache();
                self.settled_home_baseline_valid = false;
                self.backdrop_fp.valid = false;
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            UiAction::SetLyricsFontScale(scale) => {
                let snapped = (scale * 20.0).round() / 20.0;
                self.settings.lyrics_font_style.lyrics_font_scale = snapped.clamp(
                    d2d_renderer::LYRICS_FONT_SCALE_MIN,
                    d2d_renderer::LYRICS_FONT_SCALE_MAX,
                );
                self.settings.lyrics_font_style = self.settings.lyrics_font_style.normalized();
                self.lyrics_view.invalidate_layout_cache();
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            UiAction::ScrubLyricsFontScale(bar) => {
                let t = ((self.mouse_pos.0 - bar.x) / bar.w.max(1.0)).clamp(0.0, 1.0);
                let raw = d2d_renderer::LYRICS_FONT_SCALE_MIN
                    + t * (d2d_renderer::LYRICS_FONT_SCALE_MAX
                        - d2d_renderer::LYRICS_FONT_SCALE_MIN);
                self.execute_action(UiAction::SetLyricsFontScale(raw));
            }
            UiAction::SetLyricsFontWeight(preset) => {
                self.settings.lyrics_font_style.set_weight_preset(preset);
                self.settings.lyrics_font_style = self.settings.lyrics_font_style.normalized();
                self.lyrics_view.invalidate_layout_cache();
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            UiAction::ToggleLyricsFontItalic => {
                self.settings.lyrics_font_style.lyrics_font_italic =
                    !self.settings.lyrics_font_style.lyrics_font_italic;
                self.lyrics_view.invalidate_layout_cache();
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            action @ (UiAction::ImportLyricsCustomFont
                | UiAction::ImportLyricsLatinCustomFont
                | UiAction::ImportLyricsLanguageCustomFont(_)) => {
                if FILE_DIALOG_OPEN
                    .compare_exchange(
                        false,
                        true,
                        std::sync::atomic::Ordering::AcqRel,
                        std::sync::atomic::Ordering::Acquire,
                    )
                    .is_err()
                {
                    return;
                }
                let tx = self.tx.clone();
                let owner = self.dialog_owner();
                let wake_hwnd = self.wake_hwnd;
                self.rt.spawn(async move {
                    let result = tokio::task::spawn_blocking(move || {
                        let picked = d2d_renderer::pick_custom_font_file(owner);
                        restore_foreground_window_best_effort(owner);
                        picked.map(|path| d2d_renderer::import_custom_font_file(&path))
                    })
                    .await
                    .unwrap_or_else(|e| Some(Err(format!("字体导入任务异常: {e}"))));
                    FILE_DIALOG_OPEN.store(false, std::sync::atomic::Ordering::Release);
                    let Some(result) = result else { return };
                    let msg = match action {
                        UiAction::ImportLyricsLanguageCustomFont(language_tag) => {
                            AsyncMsg::LyricsLanguageCustomFontImported { language_tag, result }
                        }
                        UiAction::ImportLyricsLatinCustomFont => AsyncMsg::LyricsLatinCustomFontImported(result),
                        _ => AsyncMsg::LyricsCustomFontImported(result),
                    };
                    let _ = tx.send(msg);
                    Self::post_ui_wake(wake_hwnd);
                });
            }
            UiAction::ResetLyricsCustomFont => {
                self.settings.lyrics_font_style.lyrics_custom_font_path.clear();
                self.settings.lyrics_font_style.lyrics_custom_font_family.clear();
                self.lyrics_view.invalidate_layout_cache();
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
                self.set_banner("已恢复默认歌词字体".to_string(), false);
            }
            UiAction::ResetLyricsLatinCustomFont => {
                self.settings
                    .lyrics_font_style
                    .lyrics_latin_custom_font_path
                    .clear();
                self.settings
                    .lyrics_font_style
                    .lyrics_latin_custom_font_family
                    .clear();
                self.lyrics_view.invalidate_layout_cache();
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
                self.set_banner("已恢复默认西文字体".to_string(), false);
            }
            UiAction::ToggleLyricsLanguageFontPicker => {
                if self.settings_nav.lyrics_font_language_picker_open {
                    self.settings_nav.close_language_picker();
                } else {
                    self.settings_nav.lyrics_font_language_picker_open = true;
                    self.settings_nav.lyrics_font_language_search_focused = true;
                }
            }
            UiAction::ToggleAllLyricsLanguages => {
                self.settings_nav.lyrics_font_show_all = !self.settings_nav.lyrics_font_language_query.is_empty()
                    || !self.settings_nav.lyrics_font_show_all;
                self.settings_nav.lyrics_font_language_query.clear();
                self.settings_nav.lyrics_font_language_search_focused = true;
            }
            UiAction::FocusLyricsLanguageSearch => {
                self.settings_nav.lyrics_font_language_picker_open = true;
                self.settings_nav.lyrics_font_language_search_focused = true;
            }
            UiAction::SelectLyricsFontLanguage(language_tag) => {
                self.settings_nav.lyrics_font_language_tag = language_tag;
                self.settings_nav.close_language_picker();
            }
            UiAction::ResetLyricsLanguageCustomFont(language_tag) => {
                self.settings.lyrics_font_style.language_fonts.retain(|font| {
                    !font.language_tag.eq_ignore_ascii_case(&language_tag)
                });
                self.lyrics_view.invalidate_layout_cache();
                self.save_settings();
                self.set_banner("已恢复该语种的默认字体".to_string(), false);
            }
            UiAction::CycleLyricsSourceFromMenu => {
                self.handle_lyrics_action(LyricsHitAction::CycleLyricsSource);
            }
            UiAction::ToggleLyricsLatinByWord => {
                self.settings.lyrics_latin_by_word = !self.settings.lyrics_latin_by_word;
                self.lyrics_view.animator.latin_by_word = self.settings.lyrics_latin_by_word;
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            UiAction::SetLyricsNonEmphasisEffect(fx) => {
                self.settings.lyrics_non_emphasis_effect = fx;
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            UiAction::ToggleLyricsAutoEmphasis => {
                self.settings.lyrics_auto_emphasis = !self.settings.lyrics_auto_emphasis;
                self.settled_home_baseline_valid = false;
                self.backdrop_fp.valid = false;
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            UiAction::ToggleLyricsEmphasisFx {
                auto_detected,
                effect,
            } => {
                let fx = if auto_detected {
                    &mut self.settings.lyrics_auto_emphasis_fx
                } else {
                    &mut self.settings.lyrics_tagged_emphasis_fx
                };
                match effect {
                    0 => fx.glow = !fx.glow,
                    1 => fx.scale = !fx.scale,
                    2 => fx.float_lift = !fx.float_lift,
                    _ => {}
                }
                self.lyrics_view.tagged_emphasis_fx = self.settings.lyrics_tagged_emphasis_fx;
                self.lyrics_view.auto_emphasis_fx = self.settings.lyrics_auto_emphasis_fx;
                self.settled_home_baseline_valid = false;
                self.backdrop_fp.valid = false;
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            UiAction::ToggleLyricsAudioQualityBadge => {
                self.settings.lyrics_audio_quality_badge.enabled =
                    !self.settings.lyrics_audio_quality_badge.enabled;
                self.lyrics_view.audio_quality_badge_cfg =
                    self.settings.lyrics_audio_quality_badge;
                self.settled_home_baseline_valid = false;
                self.backdrop_fp.valid = false;
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            UiAction::ToggleLyricsQualityField(field) => {
                let cfg = &mut self.settings.lyrics_audio_quality_badge;
                match field {
                    0 => cfg.show_codec = !cfg.show_codec,
                    1 => cfg.show_spec = !cfg.show_spec,
                    2 => cfg.show_bitrate = !cfg.show_bitrate,
                    _ => {}
                }
                self.lyrics_view.audio_quality_badge_cfg = *cfg;
                self.settled_home_baseline_valid = false;
                self.backdrop_fp.valid = false;
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            UiAction::SetLyricsLosslessIconStyle(style) => {
                self.settings.lyrics_audio_quality_badge.lossless_icon_style = style;
                self.lyrics_view.audio_quality_badge_cfg =
                    self.settings.lyrics_audio_quality_badge;
                self.settled_home_baseline_valid = false;
                self.backdrop_fp.valid = false;
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            UiAction::SetLyricsHiResIconStyle(style) => {
                self.settings.lyrics_audio_quality_badge.hires_icon_style = style;
                self.lyrics_view.audio_quality_badge_cfg =
                    self.settings.lyrics_audio_quality_badge;
                self.settled_home_baseline_valid = false;
                self.backdrop_fp.valid = false;
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            UiAction::ToggleLyricsHiResIconGold => {
                self.settings.lyrics_audio_quality_badge.hires_icon_gold =
                    !self.settings.lyrics_audio_quality_badge.hires_icon_gold;
                self.lyrics_view.audio_quality_badge_cfg =
                    self.settings.lyrics_audio_quality_badge;
                self.settled_home_baseline_valid = false;
                self.backdrop_fp.valid = false;
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            UiAction::ToggleLyricsQualityShowIcon => {
                self.settings.lyrics_audio_quality_badge.show_icon =
                    !self.settings.lyrics_audio_quality_badge.show_icon;
                self.lyrics_view.audio_quality_badge_cfg =
                    self.settings.lyrics_audio_quality_badge;
                self.settled_home_baseline_valid = false;
                self.backdrop_fp.valid = false;
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            UiAction::ToggleLyricsQualityShowBorder => {
                self.settings.lyrics_audio_quality_badge.show_border =
                    !self.settings.lyrics_audio_quality_badge.show_border;
                self.lyrics_view.audio_quality_badge_cfg =
                    self.settings.lyrics_audio_quality_badge;
                self.settled_home_baseline_valid = false;
                self.backdrop_fp.valid = false;
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            UiAction::SetLyricsQualityFillOpacity(pct) => {
                self.settings.lyrics_audio_quality_badge.fill_opacity_pct = pct.min(80);
                self.lyrics_view.audio_quality_badge_cfg =
                    self.settings.lyrics_audio_quality_badge;
                self.settled_home_baseline_valid = false;
                self.backdrop_fp.valid = false;
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            UiAction::SetLyricsQualityFillColor(col) => {
                self.settings.lyrics_audio_quality_badge.fill_color = col;
                self.lyrics_view.audio_quality_badge_cfg =
                    self.settings.lyrics_audio_quality_badge;
                self.settled_home_baseline_valid = false;
                self.backdrop_fp.valid = false;
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            UiAction::ToggleAmNativeGuideExpanded => {
                self.am_native_guide_expanded = !self.am_native_guide_expanded;
                self.settled_home_baseline_valid = false;
                self.backdrop_fp.valid = false;
            }
            UiAction::ToggleLyricsLatinLongWordFloat => {
                self.settings.lyrics_latin_long_word_float =
                    !self.settings.lyrics_latin_long_word_float;
                self.lyrics_view.latin_long_word_float =
                    self.settings.lyrics_latin_long_word_float;
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            UiAction::SetLyricsLatinLetterSpacing(spacing) => {
                if self.settings.lyrics_latin_letter_spacing != spacing {
                    self.settings.lyrics_latin_letter_spacing = spacing;
                    self.lyrics_view.latin_letter_spacing = spacing;
                    self.lyrics_view.invalidate_layout_cache();
                    if self.wake_hwnd != 0 {
                        self.save_settings();
                    }
                }
            }
            UiAction::SetLyricsLiftDistance(dist) => {
                if self.settings.lyrics_lift_distance != dist {
                    self.settings.lyrics_lift_distance = dist;
                    self.lyrics_view.lift_distance = dist;
                    self.lyrics_view.animator.lift_distance_scale = dist.scale();
                    if self.wake_hwnd != 0 {
                        self.save_settings();
                    }
                }
            }
            UiAction::ToggleLyricsFrontierWave => {
                self.settings.lyrics_frontier_wave = !self.settings.lyrics_frontier_wave;
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            UiAction::ToggleLyricsCjkWaveShear => {
                self.settings.lyrics_cjk_wave_shear = !self.settings.lyrics_cjk_wave_shear;
                self.lyrics_view.cjk_wave_shear = self.settings.lyrics_cjk_wave_shear;
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            UiAction::ToggleLyricsEndHoldGlow => {
                self.settings.lyrics_end_hold_glow = !self.settings.lyrics_end_hold_glow;
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            UiAction::ToggleLyricsBlurDownsample => {
                self.settings.lyrics_blur_downsample = !self.settings.lyrics_blur_downsample;
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            UiAction::SetLyricsCoverClarity(mode) => {
                if self.settings.lyrics_cover_clarity != mode {
                    self.settings.lyrics_cover_clarity = mode;
                    self.save_settings();
                    self.flush_pending_disk_writes_sync();
                }
            }
            UiAction::TogglePerfPolicyExpanded => {
                self.perf_policy_expanded = !self.perf_policy_expanded;
            }
            UiAction::SetPerfPolicyMode(mode) => {
                self.settings.perf_policy.mode = mode;
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            UiAction::TogglePerfHighLoadGuard => {
                self.settings.perf_policy.high_load_guard_enabled =
                    !self.settings.perf_policy.high_load_guard_enabled;
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            UiAction::SetPerfDropWindowSec(sec) => {
                self.settings.perf_policy.drop_window_sec =
                    sec.clamp(DROP_WINDOW_MIN_SEC, DROP_WINDOW_MAX_SEC);
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            UiAction::SetPerfHwLoadThresholdPct(pct) => {
                self.settings.perf_policy.hw_load_threshold_pct = pct.clamp(60, 90);
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            UiAction::TogglePerfWatchGpu => {
                self.settings.perf_policy.watch_gpu = !self.settings.perf_policy.watch_gpu;
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            UiAction::TogglePerfWatchCpu => {
                self.settings.perf_policy.watch_cpu = !self.settings.perf_policy.watch_cpu;
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            UiAction::TogglePerfWatchVram => {
                self.settings.perf_policy.watch_vram = !self.settings.perf_policy.watch_vram;
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            UiAction::TogglePerfWatchRam => {
                self.settings.perf_policy.watch_ram = !self.settings.perf_policy.watch_ram;
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            UiAction::TogglePerfDegradeDisableGlass => {
                self.settings.perf_policy.degrade_disable_glass =
                    !self.settings.perf_policy.degrade_disable_glass;
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            UiAction::TogglePerfDegradeLyricsBlurDownsample => {
                self.settings.perf_policy.degrade_lyrics_blur_downsample =
                    !self.settings.perf_policy.degrade_lyrics_blur_downsample;
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            UiAction::TogglePerfDegradeLimitHomeMotionSlots => {
                self.settings.perf_policy.degrade_limit_home_motion_slots =
                    !self.settings.perf_policy.degrade_limit_home_motion_slots;
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            UiAction::TogglePerfMemPressureGuard => {
                self.settings.perf_policy.mem_pressure_guard_enabled =
                    !self.settings.perf_policy.mem_pressure_guard_enabled;
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            UiAction::SetPerfMemPressureThresholdPct(pct) => {
                self.settings.perf_policy.mem_pressure_threshold_pct =
                    pct.clamp(MEM_PRESSURE_THRESHOLD_MIN_PCT, MEM_PRESSURE_THRESHOLD_MAX_PCT);
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            UiAction::ScrubPerfMemPressureThreshold(bar) => {
                let t = ((self.mouse_pos.0 - bar.x) / bar.w.max(1.0)).clamp(0.0, 1.0);
                let lo = MEM_PRESSURE_THRESHOLD_MIN_PCT as f32;
                let hi = MEM_PRESSURE_THRESHOLD_MAX_PCT as f32;
                let pct = (lo + t * (hi - lo)).round() as u8;
                self.settings.perf_policy.mem_pressure_threshold_pct =
                    pct.clamp(MEM_PRESSURE_THRESHOLD_MIN_PCT, MEM_PRESSURE_THRESHOLD_MAX_PCT);
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            UiAction::SetPerfCpuAmpleCeilingPct(pct) => {
                self.settings.perf_policy.cpu_ample_ceiling_pct =
                    pct.clamp(CPU_AMPLE_CEILING_MIN_PCT, CPU_AMPLE_CEILING_MAX_PCT);
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            UiAction::ScrubPerfCpuAmpleCeiling(bar) => {
                let t = ((self.mouse_pos.0 - bar.x) / bar.w.max(1.0)).clamp(0.0, 1.0);
                let lo = CPU_AMPLE_CEILING_MIN_PCT as f32;
                let hi = CPU_AMPLE_CEILING_MAX_PCT as f32;
                let pct = (lo + t * (hi - lo)).round() as u8;
                self.settings.perf_policy.cpu_ample_ceiling_pct =
                    pct.clamp(CPU_AMPLE_CEILING_MIN_PCT, CPU_AMPLE_CEILING_MAX_PCT);
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            UiAction::TogglePerfMemEnableAggressiveTrim => {
                self.settings.perf_policy.mem_enable_aggressive_trim =
                    !self.settings.perf_policy.mem_enable_aggressive_trim;
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            UiAction::TogglePerfMemDisableHomeMotion => {
                self.settings.perf_policy.mem_disable_home_motion =
                    !self.settings.perf_policy.mem_disable_home_motion;
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            UiAction::TogglePerfMemDisableLyricsMotion => {
                self.settings.perf_policy.mem_disable_lyrics_motion =
                    !self.settings.perf_policy.mem_disable_lyrics_motion;
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            UiAction::ToggleMotionArtwork => {
                self.settings.motion_artwork_enabled = !self.settings.motion_artwork_enabled;
                self.motion_art.set_global_enabled(
                    self.effective_home_motion_enabled() || self.effective_lyrics_motion_enabled(),
                );
                if self.settings.motion_artwork_enabled
                    && self.can_use_track_motion_artwork()
                    && self.wake_hwnd != 0
                {
                    let cur_key = self.current_lyrics_key.clone();
                    if !cur_key.is_empty()
                        && !self.track_motion_urls.contains_key(&cur_key)
                        && self.pending_motion_tracks.insert(cur_key.clone())
                    {
                        let sf = self.settings.storefront.clone();
                        let aid = self
                            .smtc
                            .adam_id
                            .as_deref()
                            .filter(|a| !a.is_empty() && a.chars().all(|c| c.is_ascii_digit()))
                            .map(|s| s.to_string());
                        let tt = self.smtc.title.clone();
                        let ar = self.smtc.artist.clone();
                        let al = self.smtc.album.clone();
                        let tx = self.tx.clone();
                        let hwnd = self.wake_hwnd;
                        self.abort_pending_track_motion_probe();
                        let probe_key = cur_key.clone();
                        let handle = self.rt.spawn(async move {
                            let vurl = am_api::fetch_track_motion_video_url(
                                &sf,
                                aid.as_deref(),
                                &tt,
                                &ar,
                                &al,
                            )
                            .await;
                            let _ = tx.send(AsyncMsg::TrackMotionVideoResolved {
                                track_key: cur_key,
                                video_url: vurl,
                            });
                            Self::post_ui_wake(hwnd);
                        });
                        self.track_motion_task_abort = Some((probe_key, handle.abort_handle()));
                    }
                }
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            UiAction::CheckForUpdates => {
                self.trigger_update_check_async(true);
            }
            UiAction::TogglePlaybackProxy => {
                let enable = !self.settings.playback_proxy_enabled;
                if enable && self.settings.playback_proxy_url.trim().is_empty() {
                    self.execute_action(UiAction::FocusNetworkProxyUrl(
                        NetworkProxyTarget::Playback,
                    ));
                    return;
                }
                self.settings.playback_proxy_enabled = enable;
                match self.apply_network_proxy_settings() {
                    Ok(()) => {
                        if self.wake_hwnd != 0 {
                            self.save_settings();
                        }
                    }
                    Err(error) => {
                        self.settings.playback_proxy_enabled = !enable;
                        self.set_banner(error, true);
                    }
                }
            }
            UiAction::ToggleUpdateProxy => {
                let enable = !self.settings.update_proxy_enabled;
                if enable && self.settings.update_proxy_url.trim().is_empty() {
                    self.execute_action(UiAction::FocusNetworkProxyUrl(
                        NetworkProxyTarget::Updates,
                    ));
                    return;
                }
                self.settings.update_proxy_enabled = enable;
                match self.apply_network_proxy_settings() {
                    Ok(()) => {
                        if self.wake_hwnd != 0 {
                            self.save_settings();
                        }
                    }
                    Err(error) => {
                        self.settings.update_proxy_enabled = !enable;
                        self.set_banner(error, true);
                    }
                }
            }
            UiAction::FocusNetworkProxyUrl(target) => {
                let url = match target {
                    NetworkProxyTarget::Playback => &self.settings.playback_proxy_url,
                    NetworkProxyTarget::Updates => &self.settings.update_proxy_url,
                };
                self.network_proxy_editor = Some((target, url.clone()));
                self.set_banner(
                    "输入 HTTP 或 HTTPS 代理地址，按 Enter 保存，Esc 取消。".to_string(),
                    false,
                );
            }
            UiAction::SaveNetworkProxyUrl(target) => {
                let Some((editing_target, url)) = self.network_proxy_editor.as_ref() else {
                    return;
                };
                if *editing_target != target {
                    return;
                }
                let url = url.trim().to_string();
                let previous_url = match target {
                    NetworkProxyTarget::Playback => {
                        std::mem::replace(&mut self.settings.playback_proxy_url, url)
                    }
                    NetworkProxyTarget::Updates => {
                        std::mem::replace(&mut self.settings.update_proxy_url, url)
                    }
                };
                match self.apply_network_proxy_settings() {
                    Ok(()) => {
                        self.network_proxy_editor = None;
                        if self.wake_hwnd != 0 {
                            self.save_settings();
                        }
                        self.set_banner("代理地址已保存".to_string(), false);
                    }
                    Err(error) => {
                        match target {
                            NetworkProxyTarget::Playback => {
                                self.settings.playback_proxy_url = previous_url
                            }
                            NetworkProxyTarget::Updates => {
                                self.settings.update_proxy_url = previous_url
                            }
                        }
                        self.set_banner(error, true);
                    }
                }
            }
            UiAction::ToggleAutoCheckUpdates => {
                self.settings.auto_check_updates = !self.settings.auto_check_updates;
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            UiAction::ToggleAutoDownloadSilentInstall => {
                self.settings.auto_download_silent_install =
                    !self.settings.auto_download_silent_install;
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            UiAction::OpenUpdateAvailableModal => {
                if let Some(info) = self.latest_release_info.clone() {
                    let staged = if self.wake_hwnd != 0 {
                        updater::find_staged_installer_for_version(&info.version)
                    } else {
                        None
                    };
                    let notes_lines = format_release_notes_preview(&info.notes, 6);
                    let status_text = if staged.is_some() {
                        Some("已下载就绪，点击「自动更新」立即静默安装".to_string())
                    } else {
                        None
                    };
                    self.update_modal = Some(UpdateAvailableModalState {
                        info,
                        notes_lines,
                        downloading: false,
                        download_progress: if staged.is_some() { 1.0 } else { 0.0 },
                        downloaded_bytes: 0,
                        total_bytes: None,
                        staged_installer_path: staged,
                        error_msg: None,
                        status_text,
                    });
                }
            }
            UiAction::CloseUpdateModal => {
                if self.update_modal.as_ref().is_some_and(|m| m.downloading) {
                    self.cancel_update_download();
                }
                if let Some(m) = self.update_modal.take() {
                    self.closing_update_modal = Some(m);
                }
            }
            UiAction::StartAutoUpdateNow => {
                let Some((already_downloading, info, staged_opt)) =
                    self.update_modal.as_ref().map(|m| {
                        (
                            m.downloading,
                            m.info.clone(),
                            m.staged_installer_path.clone(),
                        )
                    })
                else {
                    return;
                };
                if already_downloading {
                    return;
                }
                let staged = staged_opt.or_else(|| {
                    if self.wake_hwnd != 0 {
                        updater::find_staged_installer_for_version(&info.version)
                    } else {
                        None
                    }
                });
                if let Some(staged_path) = staged {
                    if let Some(ref mut m) = self.update_modal {
                        m.staged_installer_path = Some(staged_path.clone());
                        m.download_progress = 1.0;
                        m.error_msg = None;
                        m.status_text = Some("正在准备静默更新并重启...".to_string());
                    }
                    if self.wake_hwnd != 0 {
                        match updater::launch_installer_silent_now(&staged_path, None, Some(&info))
                        {
                            Ok(()) => {
                                self.flush_pending_disk_writes_sync();
                                Self::post_win_msg(self.wake_hwnd, WM_APP_TRAY_FORCE_EXIT);
                            }
                            Err(e) => {
                                if let Some(ref mut m) = self.update_modal {
                                    m.error_msg = Some(e);
                                    m.status_text = None;
                                }
                            }
                        }
                    }
                    return;
                }
                if let Some(ref mut m) = self.update_modal {
                    m.downloading = true;
                    m.error_msg = None;
                    m.status_text = Some("正在下载更新安装包...".to_string());
                }
                if self.wake_hwnd != 0 {
                    self.start_update_download_async(info, true);
                }
            }
            UiAction::SkipThisUpdateVersion => {
                if let Some(modal) = self.update_modal.take() {
                    if modal.downloading {
                        self.cancel_update_download();
                    }
                    self.settings.skipped_update_version = modal.info.tag.clone();
                    self.closing_update_modal = Some(modal);
                    self.save_settings();
                }
            }
            UiAction::DisableAutoCheckUpdates => {
                self.cancel_update_download();
                if let Some(m) = self.update_modal.take() {
                    self.closing_update_modal = Some(m);
                }
                self.settings.auto_check_updates = false;
                self.save_settings();
            }
            UiAction::DismissWhatsNewModal => {
                if let Some(wn) = self.whats_new_modal.take() {
                    self.closing_whats_new_modal = Some(wn);
                }
                self.settings.last_seen_version = APP_VERSION.to_string();
                self.save_settings();
            }
            UiAction::OpenUrl(url) => {
                if url.starts_with("https://") || url.starts_with("http://") {
                    open_external_browser(&url);
                }
            }
            UiAction::ToggleLiveEqIconSpectrum => {
                self.settings.live_eq_icon_spectrum = !self.settings.live_eq_icon_spectrum;
                self.update_viz_subscription();
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            UiAction::ToggleAggressiveMemoryRelease => {
                self.settings.aggressive_memory_release = !self.settings.aggressive_memory_release;
                self.pending_heavy_mem_trim = self.settings.aggressive_memory_release;
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            UiAction::ToggleLyricsBlurMode => {
                self.settings.lyrics_free_blur = !self.settings.lyrics_free_blur;
                self.lyrics_view.music_free_blur = self.settings.lyrics_free_blur;
                self.save_settings();
            }
            UiAction::SetLyricsAuroraPipeline(pipeline) => {
                if self.settings.lyrics_aurora_pipeline != pipeline {
                    self.settings.lyrics_aurora_pipeline = pipeline;
                    if self.wake_hwnd != 0 {
                        self.save_settings();
                    }
                }
            }
            UiAction::ToggleLyricsAuroraPipeline => {
                self.settings.lyrics_aurora_pipeline =
                    self.settings.lyrics_aurora_pipeline.toggle();
                self.context_menu = None;
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            UiAction::SetVisualRenderTier(tier) => {
                if self.settings.visual_render_tier != tier {
                    self.settings.visual_render_tier = tier;
                    self.settled_home_baseline_valid = false;
                    self.backdrop_fp.valid = false;
                    if self.wake_hwnd != 0 {
                        self.save_settings();
                        Self::post_ui_wake(self.wake_hwnd);
                    }
                }
            }
            UiAction::ToggleLyricsImmersiveMode => {
                self.settings.lyrics_immersive_mode = !self.settings.lyrics_immersive_mode;
                self.lyrics_view.immersive_mode = self.settings.lyrics_immersive_mode;
                self.last_mouse_move_at = Instant::now();
                self.context_menu = None;
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
                self.set_banner(
                    if self.settings.lyrics_immersive_mode {
                        "已开启歌词沉浸模式（鼠标移近四角时自动显示控件）".to_string()
                    } else {
                        "已关闭歌词沉浸模式".to_string()
                    },
                    false,
                );
            }
            UiAction::ToggleDesktopLyrics => {
                self.settings.desktop_lyrics_enabled = !self.settings.desktop_lyrics_enabled;
                self.context_menu = None;
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
                self.sync_desktop_lyrics();
                let msg = if self.settings.desktop_lyrics_enabled {
                    if self.settings.desktop_lyrics_locked {
                        "已开启桌面悬浮歌词（当前已锁定，可在托盘或设置中解锁）"
                    } else {
                        "已开启桌面悬浮歌词"
                    }
                } else {
                    "已关闭桌面悬浮歌词"
                };
                self.set_banner(msg.to_string(), false);
            }
            UiAction::ToggleDesktopLyricsLocked => {
                let next = !self.settings.desktop_lyrics_locked;
                self.execute_action(UiAction::SetDesktopLyricsLocked(next));
            }
            UiAction::SetDesktopLyricsLocked(locked) => {
                if self.settings.desktop_lyrics_locked != locked {
                    self.settings.desktop_lyrics_locked = locked;
                    if self.wake_hwnd != 0 {
                        self.save_settings();
                    }
                }
                self.context_menu = None;
                self.sync_desktop_lyrics();
                self.set_banner(
                    if locked {
                        "桌面歌词已锁定（鼠标穿透，可在主界面、托盘或设置中解锁）".to_string()
                    } else {
                        "已解锁桌面歌词".to_string()
                    },
                    false,
                );
            }
            UiAction::SetDesktopLyricsFontSize(size) => {
                let clamped = crate::desktop_lyrics::clamp_font_size(size);
                if (self.settings.desktop_lyrics_font_size - clamped).abs() > 0.01 {
                    self.settings.desktop_lyrics_font_size = clamped;
                    if self.wake_hwnd != 0 {
                        self.save_settings();
                    }
                    self.sync_desktop_lyrics();
                }
            }
            UiAction::ResetDesktopLyricsPos => {
                self.settings.desktop_lyrics_pos = None;
                self.desktop_lyrics.bump_pos_epoch();
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
                self.sync_desktop_lyrics();
                self.set_banner("已重置桌面歌词位置".to_string(), false);
            }
            UiAction::ToggleDesktopLyricsShowTranslation => {
                self.settings.desktop_lyrics_show_translation =
                    !self.settings.desktop_lyrics_show_translation;
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
                self.sync_desktop_lyrics();
            }
            UiAction::ToggleDesktopLyricsAboveTaskbar => {
                self.settings.desktop_lyrics_above_taskbar =
                    !self.settings.desktop_lyrics_above_taskbar;
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
                self.sync_desktop_lyrics();
                self.set_banner(
                    if self.settings.desktop_lyrics_above_taskbar {
                        "桌面歌词已设为置于任务栏上方（可自由拖至任务栏区域）".to_string()
                    } else {
                        "桌面歌词已恢复常规置顶层级（自动避开任务栏）".to_string()
                    },
                    false,
                );
            }
            UiAction::ToggleDesktopLyricsFloat => {
                self.settings.desktop_lyrics_float_enabled =
                    !self.settings.desktop_lyrics_float_enabled;
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
                self.sync_desktop_lyrics();
            }
            UiAction::ToggleDesktopLyricsGlow => {
                self.settings.desktop_lyrics_glow_enabled =
                    !self.settings.desktop_lyrics_glow_enabled;
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
                self.sync_desktop_lyrics();
            }
            UiAction::SetDesktopLyricsGlowIntensity(v) => {
                let clamped = crate::desktop_lyrics::clamp_glow_intensity(v);
                if (self.settings.desktop_lyrics_glow_intensity - clamped).abs() > 0.004 {
                    self.settings.desktop_lyrics_glow_intensity = clamped;
                    if self.wake_hwnd != 0 {
                        self.save_settings();
                    }
                    self.sync_desktop_lyrics();
                }
            }
            UiAction::ScrubDesktopLyricsGlowIntensity(bar) => {
                let t = ((self.mouse_pos.0 - bar.x) / bar.w.max(1.0)).clamp(0.0, 1.0);
                let snapped = (t * 20.0).round() / 20.0;
                self.settings.desktop_lyrics_glow_intensity =
                    crate::desktop_lyrics::clamp_glow_intensity(snapped);
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
                self.sync_desktop_lyrics();
            }
            UiAction::ToggleDesktopLyricsMultiVocal => {
                self.settings.desktop_lyrics_multi_vocal_enabled =
                    !self.settings.desktop_lyrics_multi_vocal_enabled;
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
                self.sync_desktop_lyrics();
            }
            UiAction::SetDesktopLyricsSingleLine(single) => {
                if self.settings.desktop_lyrics_single_line != single {
                    self.settings.desktop_lyrics_single_line = single;
                    if self.wake_hwnd != 0 {
                        self.save_settings();
                    }
                    self.sync_desktop_lyrics();
                }
            }
            UiAction::SetDesktopLyricsAlign(align) => {
                if self.settings.desktop_lyrics_align != align {
                    self.settings.desktop_lyrics_align = align;
                    if self.wake_hwnd != 0 {
                        self.save_settings();
                    }
                    self.sync_desktop_lyrics();
                }
            }
            UiAction::SetDesktopLyricsFontWeight(weight) => {
                let norm = crate::desktop_lyrics::clamp_font_weight(weight);
                if self.settings.desktop_lyrics_font_weight != norm {
                    self.settings.desktop_lyrics_font_weight = norm;
                    if self.wake_hwnd != 0 {
                        self.save_settings();
                    }
                    self.sync_desktop_lyrics();
                }
            }
            UiAction::SetDesktopLyricsOpacity(opacity) => {
                let clamped = crate::desktop_lyrics::clamp_opacity(opacity);
                if (self.settings.desktop_lyrics_opacity - clamped).abs() > 0.004 {
                    self.settings.desktop_lyrics_opacity = clamped;
                    if self.wake_hwnd != 0 {
                        self.save_settings();
                    }
                    self.sync_desktop_lyrics();
                }
            }
            UiAction::ScrubDesktopLyricsOpacity(bar) => {
                let t = ((self.mouse_pos.0 - bar.x) / bar.w.max(1.0)).clamp(0.0, 1.0);
                let raw = crate::desktop_lyrics::OPACITY_MIN
                    + t * (crate::desktop_lyrics::OPACITY_MAX - crate::desktop_lyrics::OPACITY_MIN);
                let snapped = (raw * 20.0).round() / 20.0;
                self.settings.desktop_lyrics_opacity = crate::desktop_lyrics::clamp_opacity(snapped);
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
                self.sync_desktop_lyrics();
            }
            UiAction::ToggleDesktopLyricsOutline => {
                self.settings.desktop_lyrics_outline_enabled =
                    !self.settings.desktop_lyrics_outline_enabled;
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
                self.sync_desktop_lyrics();
            }
            UiAction::SetAppLanguage(lang) => {
                self.settings.language = lang;
                i18n::set_active_language(lang);
                if self.wake_hwnd != 0 {
                    self.save_settings();
                    if self.settings.playback_backend.is_apple_music() {
                        // Invalidate cached localized Apple Music editorial shelves so next visit refetches in new locale
                        self.home_shelves.clear();
                        self.radio_shelves.clear();
                    }
                }
                let lbl = if lang == AppLanguage::Auto {
                    "跟随系统"
                } else {
                    lang.autonym()
                };
                self.set_banner(format!("界面语言已切换为：{lbl}"), false);
            }
            UiAction::SetThemeMode(mode) => {
                self.apply_theme_mode(mode);
            }
            UiAction::OpenTrackContextMenu { track, anchor } => {
                self.show_more_popover = false;
                self.show_queue_popover = false;
                if crate::plugins::bridge::has_extension_hooks() && self.is_plugins_live_io_allowed() {
                    crate::plugins::bridge::refresh_menu_items_with_context_async(
                        crate::plugins::js_host::PluginMenuTarget::Track,
                        serde_json::json!({
                            "id": track.id,
                            "title": track.name,
                            "artist": track.artist_name,
                            "album": track.album_name,
                        }),
                        self.wake_hwnd,
                    );
                }
                self.context_menu = Some(ContextMenuState::new(
                    anchor,
                    ContextMenuTarget::Track(track),
                    false,
                ));
                self.context_submenu_open_spring.snap(0.0);
                Self::trigger_open_spring(
                    &mut self.context_menu_open_spring,
                    self.settings.reduce_motion,
                );
            }
            UiAction::OpenDetailContextMenu { anchor } => {
                self.show_more_popover = false;
                self.more_popover_artist_submenu_open = false;
                self.show_queue_popover = false;
                let hybrid_tracks = self.detail_tracks_with_hybrid();
                if let Some(ref det) = self.detail_data {
                    self.context_menu = Some(ContextMenuState::new(
                        anchor,
                        ContextMenuTarget::Container {
                            kind: det.kind.clone(),
                            id: det.id.clone(),
                            title: det.title.clone(),
                            subtitle: det.subtitle.clone(),
                            artwork_url: det.artwork_url.clone(),
                            tracks: std::sync::Arc::from(hybrid_tracks.as_slice()),
                        },
                        false,
                    ));
                    self.context_submenu_open_spring.snap(0.0);
                    Self::trigger_open_spring(
                        &mut self.context_menu_open_spring,
                        self.settings.reduce_motion,
                    );
                }
            }
            UiAction::OpenPlaylistCardContextMenu { card, anchor } => {
                self.show_more_popover = false;
                self.more_popover_artist_submenu_open = false;
                self.show_queue_popover = false;
                let backend = Self::infer_backend_for_container_kind(
                    &card.kind,
                    self.settings.playback_backend,
                );
                self.context_menu = Some(ContextMenuState::new(
                    anchor,
                    ContextMenuTarget::PlaylistCard { backend, card },
                    false,
                ));
                self.context_submenu_open_spring.snap(0.0);
                Self::trigger_open_spring(
                    &mut self.context_menu_open_spring,
                    self.settings.reduce_motion,
                );
            }
            UiAction::ExportCurrentDetailJson => {
                self.context_menu = None;
                self.export_current_detail_json_async();
            }
            UiAction::ExportPlaylistCardJson { backend, card } => {
                self.context_menu = None;
                self.export_playlist_card_json_async(backend, card);
            }
            UiAction::CloseContextMenu => {
                self.context_menu = None;
            }
            UiAction::ToggleContextPlaylistSubmenu => {
                if let Some(ref mut cm) = self.context_menu {
                    cm.show_playlist_submenu = !cm.show_playlist_submenu;
                    if cm.show_playlist_submenu {
                        cm.show_artist_submenu = false;
                        cm.show_sort_submenu = false;
                        cm.scroll_y = 0.0;
                    }
                }
            }
            UiAction::ToggleContextDisplaySubmenu => {
                let mut opened = false;
                let mut switched = false;
                if let Some(cm) = &mut self.context_menu {
                    switched = cm.show_artist_submenu || cm.show_sort_submenu;
                    cm.show_display_submenu = !cm.show_display_submenu;
                    if cm.show_display_submenu {
                        cm.show_playlist_submenu = false;
                        cm.show_artist_submenu = false;
                        cm.show_sort_submenu = false;
                        cm.last_floating_submenu = 3;
                        cm.submenu_scroll_y = 0.0;
                        opened = true;
                    }
                }
                if opened {
                    if switched && !self.settings.reduce_motion {
                        self.context_submenu_open_spring.snap(0.35);
                    }
                    Self::trigger_open_spring(
                        &mut self.context_submenu_open_spring,
                        self.settings.reduce_motion,
                    );
                }
            }
            UiAction::ToggleContextArtistSubmenu => {
                let mut opened = false;
                let mut switched = false;
                if let Some(cm) = &mut self.context_menu {
                    switched = cm.show_sort_submenu || cm.show_display_submenu;
                    cm.show_artist_submenu = !cm.show_artist_submenu;
                    if cm.show_artist_submenu {
                        cm.show_playlist_submenu = false;
                        cm.show_sort_submenu = false;
                        cm.show_display_submenu = false;
                        cm.last_floating_submenu = 2;
                        cm.submenu_scroll_y = 0.0;
                        opened = true;
                    }
                }
                if opened {
                    if switched && !self.settings.reduce_motion {
                        self.context_submenu_open_spring.snap(0.35);
                    }
                    Self::trigger_open_spring(
                        &mut self.context_submenu_open_spring,
                        self.settings.reduce_motion,
                    );
                }
            }
            UiAction::ToggleContextSortSubmenu => {
                let mut opened = false;
                let mut switched = false;
                if let Some(ref mut cm) = self.context_menu {
                    switched = cm.show_artist_submenu;
                    cm.show_sort_submenu = !cm.show_sort_submenu;
                    if cm.show_sort_submenu {
                        cm.show_playlist_submenu = false;
                        cm.show_artist_submenu = false;
                        cm.last_floating_submenu = 1;
                        cm.submenu_scroll_y = 0.0;
                        opened = true;
                    }
                }
                if opened {
                    if switched && !self.settings.reduce_motion {
                        self.context_submenu_open_spring.snap(0.35);
                    }
                    Self::trigger_open_spring(
                        &mut self.context_submenu_open_spring,
                        self.settings.reduce_motion,
                    );
                }
            }
            UiAction::ToggleMorePopoverArtistSubmenu => {
                self.more_popover_artist_submenu_open = !self.more_popover_artist_submenu_open;
                if self.more_popover_artist_submenu_open {
                    self.more_popover_submenu_scroll_y = 0.0;
                    Self::trigger_open_spring(
                        &mut self.more_popover_submenu_open_spring,
                        self.settings.reduce_motion,
                    );
                }
            }
            UiAction::SetDetailSortField(field) => {
                if self.detail_sort_mode.field != field {
                    self.detail_sort_mode.field = field;
                    self.persist_current_detail_sort();
                    self.detail_data_rev = self.detail_data_rev.wrapping_add(1);
                }
            }
            UiAction::SetDetailSortDescending(desc) => {
                if self.detail_sort_mode.descending != desc {
                    self.detail_sort_mode.descending = desc;
                    self.persist_current_detail_sort();
                    self.detail_data_rev = self.detail_data_rev.wrapping_add(1);
                }
            }
            UiAction::PlayNextTrack(track) => {
                self.context_menu = None;
                self.lyrics_queue_version = self.lyrics_queue_version.wrapping_add(1);
                let tname = track.name.clone();
                let track_be = track_playback_backend(&track, self.settings.playback_backend);
                let playing_be = self.effective_playing_backend();
                if self.smtc.title.is_empty() {
                    self.play_tracks_async(vec![track], 0);
                } else if !self.hybrid_queue_active
                    && playing_be == PlaybackBackend::AppleMusicNative
                    && track_be == PlaybackBackend::AppleMusicNative
                    && self.settings.use_builtin_service
                {
                    let tx = self.tx.clone();
                    let hwnd = self.wake_hwnd;
                    self.rt.spawn(async move {
                        let res = tokio::task::spawn_blocking(move || {
                            am_agent::queue_next_track(track)
                        })
                        .await;
                        match res {
                            Ok(Ok(st)) => {
                                let _ = tx.send(AsyncMsg::PlaybackUpdated(st));
                                let _ = tx.send(AsyncMsg::BannerNotice(format!(
                                    "已将「{tname}」加入下一首播放"
                                )));
                            }
                            Ok(Err(e)) => {
                                let _ = tx.send(AsyncMsg::BannerError(e));
                            }
                            Err(e) => {
                                let _ = tx.send(AsyncMsg::BannerError(e.to_string()));
                            }
                        }
                        Self::post_ui_wake(hwnd);
                    });
                } else if !self.hybrid_queue_active
                    && playing_be == track_be
                    && track_be.uses_native_stream_player()
                {
                    if !native_player::insert_next_in_queue(track.clone()) {
                        self.play_tracks_async(vec![track], 0);
                    } else {
                        self.set_banner(format!("已将「{tname}」加入下一首播放"), false);
                    }
                } else {
                    self.play_next_queue.push_front(track);
                    self.play_next_queue_ver = self.play_next_queue_ver.wrapping_add(1);
                    self.set_banner(format!("已将「{tname}」加入下一首播放"), false);
                }
            }
            UiAction::AddTrackToPlaylist {
                playlist_id,
                playlist_name,
                track,
            } => {
                self.handle_action_add_track_to_playlist(playlist_id, playlist_name, track);
            }
            UiAction::GoToArtistByName(artist_name) => {
                self.context_menu = None;
                self.show_more_popover = false;
                self.more_popover_artist_submenu_open = false;
                let parsed = backends::split_artist_names(&artist_name, None);
                if parsed.len() >= 2 {
                    self.artist_picker_modal = Some(ArtistPickerModal {
                        artists: parsed,
                        source_title: String::new(),
                        scroll_y: 0.0,
                        max_scroll_y: 0.0,
                    });
                } else if let Some(single) = parsed.into_iter().next() {
                    self.navigate_to_artist_exact(single);
                } else {
                    self.navigate_to_artist_exact(artist_name);
                }
            }
            UiAction::GoToArtistExact(artist_name) => {
                self.navigate_to_artist_exact(artist_name);
            }
            UiAction::OpenArtistPicker {
                artists,
                source_title,
            } => {
                self.context_menu = None;
                self.show_more_popover = false;
                self.more_popover_artist_submenu_open = false;
                self.show_queue_popover = false;
                self.show_output_device_popover = false;
                if artists.len() == 1 {
                    self.navigate_to_artist_exact(artists[0].clone());
                } else if artists.len() >= 2 {
                    self.artist_picker_modal = Some(ArtistPickerModal {
                        artists,
                        source_title,
                        scroll_y: 0.0,
                        max_scroll_y: 0.0,
                    });
                }
            }
            UiAction::CloseArtistPicker => {
                if let Some(ap) = self.artist_picker_modal.take() {
                    self.closing_artist_picker_modal = Some(ap);
                }
            }
            UiAction::GoToAlbumByName {
                album_name,
                artist_name,
            } => {
                self.handle_action_go_to_album_by_name(album_name, artist_name);
            }
            UiAction::OpenPlaylistTransferModal => {
                self.context_menu = None;
                self.show_more_popover = false;
                let hybrid_tracks = self.detail_tracks_with_hybrid();
                let snap = self
                    .detail_data
                    .as_ref()
                    .map(|det| (det.title.clone(), det.kind.clone(), hybrid_tracks));
                if let Some((source_title, source_kind, source_tracks)) = snap {
                    if source_tracks.is_empty() {
                        self.set_banner("当前歌单/专辑没有可复制的歌曲".to_string(), true);
                        return;
                    }
                    let default_target = if self.settings.playback_backend.is_apple_music() {
                        PlaybackBackend::NetEase
                    } else {
                        PlaybackBackend::AppleMusicNative
                    };
                    let total = source_tracks.len();
                    self.cancel_playlist_transfer();
                    self.transfer_modal = Some(PlaylistTransferState {
                        source_title,
                        source_kind,
                        source_tracks,
                        target_backend: default_target,
                        fallback_download_to_am_library: self.settings.transfer_fallback_am_upload,
                        running: false,
                        done: false,
                        completed: 0,
                        matched: 0,
                        fallback_imported: 0,
                        fallback_failed: 0,
                        total,
                        current_track_name: String::new(),
                        result_msg: None,
                        error_msg: None,
                        created_playlist_id: None,
                        matched_tracks: Vec::new(),
                    });
                }
            }
            UiAction::ClosePlaylistTransferModal => {
                self.cancel_playlist_transfer();
                if let Some(tm) = self.transfer_modal.take() {
                    self.closing_transfer_modal = Some(tm);
                }
            }
            UiAction::SelectTransferTarget(be) => {
                if let Some(ref mut tm) = self.transfer_modal {
                    if !tm.running {
                        tm.target_backend = be;
                        tm.done = false;
                        tm.completed = 0;
                        tm.fallback_imported = 0;
                        tm.fallback_failed = 0;
                        tm.result_msg = None;
                        tm.error_msg = None;
                    }
                }
            }
            UiAction::ToggleTransferFallbackUpload => {
                if let Some(ref mut tm) = self.transfer_modal {
                    if !tm.running {
                        tm.fallback_download_to_am_library = !tm.fallback_download_to_am_library;
                        self.settings.transfer_fallback_am_upload =
                            tm.fallback_download_to_am_library;
                        if self.wake_hwnd != 0 {
                            self.save_settings();
                        }
                    }
                }
            }
            UiAction::OpenAmAutoAddFolder => {
                let hint = self.audio_prefs.library_location_url.clone();
                self.rt.spawn(async move {
                    let _ = tokio::task::spawn_blocking(move || {
                        let dir = am_import::resolve_am_auto_add_dir(hint.as_deref());
                        let _ = fs::create_dir_all(&dir);
                        let _ = std::process::Command::new("explorer.exe").arg(&dir).spawn();
                    })
                    .await;
                });
            }
            UiAction::UploadLocalFilesToAmLibrary => {
                if self.local_am_upload_running {
                    self.set_banner("正在转换并上传本地音频，请稍候...".to_string(), false);
                    return;
                }
                self.spawn_sta_file_dialog(|tx, _hwnd| {
                    let paths = pick_am_upload_audio_files_dialog();
                    if !paths.is_empty() {
                        let _ = tx.send(AsyncMsg::AmUploadAudioFilesPicked {
                            target_playlist_id: None,
                            paths,
                        });
                    }
                });
            }
            UiAction::SyncStagedFilesToAppleMusic => {
                self.sync_am_library_and_verify_async(None);
            }
            UiAction::SyncAmLibraryAndVerify { playlist_id } => {
                self.sync_am_library_and_verify_async(playlist_id);
            }
            UiAction::CancelAmLibrarySync => {
                self.cancel_am_library_sync(true);
            }
            UiAction::RetrySyncSinglePendingTrack(entry_id) => {
                self.context_menu = None;
                self.sync_am_library_and_verify_async_scoped(None, Some(entry_id));
            }
            UiAction::RemovePendingTrackFromPlaylist {
                entry_id,
                playlist_id,
            } => {
                self.context_menu = None;
                if am_import::remove_pending_entry_from_playlist(
                    &mut self.am_pending_sync,
                    &entry_id,
                    &playlist_id,
                ) {
                    sync_am_pending_runtime_paths(&self.am_pending_sync);
                    self.save_pending_sync_if_live();
                    self.detail_data_rev = self.detail_data_rev.wrapping_add(1);
                    self.lib_songs_rev = self.lib_songs_rev.wrapping_add(1);
                    self.downloads_rev = self.downloads_rev.wrapping_add(1);
                    self.set_banner("已将该曲目移出当前虚拟/混合歌单".to_string(), false);
                }
            }
            UiAction::DeletePendingSyncEntry(entry_id) => {
                self.context_menu = None;
                if am_import::delete_pending_entry(&mut self.am_pending_sync, &entry_id) {
                    sync_am_pending_runtime_paths(&self.am_pending_sync);
                    self.save_pending_sync_if_live();
                    self.detail_data_rev = self.detail_data_rev.wrapping_add(1);
                    self.lib_songs_rev = self.lib_songs_rev.wrapping_add(1);
                    self.downloads_rev = self.downloads_rev.wrapping_add(1);
                    self.refresh_am_auto_add_pending_count_async();
                    self.set_banner("已移除待上传曲目并清理暂存文件".to_string(), false);
                }
            }
            UiAction::DeleteVirtualPlaylist(playlist_id) => {
                self.context_menu = None;
                if am_import::delete_virtual_playlist(
                    &mut self.am_virtual_playlists,
                    &mut self.am_pending_sync,
                    &playlist_id,
                ) {
                    self.save_virtual_playlists_if_live();
                    self.save_pending_sync_if_live();
                    self.lib_cards_rev = self.lib_cards_rev.wrapping_add(1);
                    self.detail_data_rev = self.detail_data_rev.wrapping_add(1);
                    if matches!(&self.route, PageRoute::ContainerDetail { id, .. } if id == &playlist_id) {
                        self.navigate_to(PageRoute::LibPlaylists);
                    }
                    self.set_banner("已删除本地虚拟歌单".to_string(), false);
                }
            }
            UiAction::ImportTrackToAmLibrary {
                track,
                target_playlist,
            } => {
                self.context_menu = None;
                self.import_track_to_am_library_async(track, target_playlist);
            }
            UiAction::StartPlaylistTransfer => {
                self.handle_action_start_playlist_transfer();
            }
            UiAction::PlayTransferMatchedTracks => {
                self.cancel_playlist_transfer();
                if let Some(tm) = self.transfer_modal.take() {
                    if !tm.matched_tracks.is_empty() {
                        if self.settings.playback_backend != tm.target_backend {
                            self.switch_playback_backend(tm.target_backend);
                        }
                        self.play_tracks_async(tm.matched_tracks, 0);
                    }
                }
            }
            UiAction::OpenListenTogetherModal => {
                self.context_menu = None;
                self.show_more_popover = false;
                self.show_queue_popover = false;
                self.listen_together.modal_open = true;
                self.listen_together.modal_scroll_y = 0.0;
                self.listen_together.modal_scroll_target_y = 0.0;
                self.listen_together.modal_scroll_vel_y = 0.0;
                Self::trigger_open_spring(
                    &mut self.lt_modal_open_spring,
                    self.settings.reduce_motion,
                );
                if self.netease_account.logged_in && !self.settings.netease_cookie.is_empty() {
                    self.execute_action(UiAction::LtFetchInboxInvites);
                    if self.listen_together.mutual_friends.is_empty() {
                        self.execute_action(UiAction::LtFetchMutualFriends);
                    }
                    self.execute_action(UiAction::LtRefreshStatus);
                }
            }
            UiAction::CloseListenTogetherModal => {
                self.listen_together.modal_open = false;
            }
            UiAction::OpenCommentsModal => {
                self.handle_open_comments_modal();
            }
            UiAction::Comments(act) => {
                self.handle_comments_modal_action(act);
            }
            UiAction::SearchSetPage(target_page) => {
                let q = if !self.search_completed_query.trim().is_empty() {
                    self.search_completed_query.clone()
                } else {
                    self.search_query.trim().to_string()
                };
                if !q.is_empty() {
                    let max_p = self.search_num_pages.max(1);
                    let clamped = target_page.clamp(1, max_p);
                    if clamped != self.search_page {
                        self.scroll_y = 0.0;
                        self.scroll_target_y = 0.0;
                        self.dispatch_search_page(q, clamped, false);
                    }
                }
            }
            UiAction::SearchPrevPage => {
                if self.search_page > 1 {
                    let prev = self.search_page - 1;
                    self.execute_action(UiAction::SearchSetPage(prev));
                }
            }
            UiAction::SearchNextPage => {
                if self.search_page < self.search_num_pages.max(1) || self.search_has_more {
                    let next = self.search_page.saturating_add(1);
                    self.execute_action(UiAction::SearchSetPage(next));
                }
            }
            UiAction::ToggleBiliVideoStage => {
                self.toggle_bili_video_stage();
            }
            UiAction::OpenBiliVideoStage => {
                self.open_bili_video_stage();
            }
            UiAction::CloseBiliVideoStage => {
                self.close_bili_video_stage();
            }
            UiAction::RetryBiliVideoStage => {
                self.retry_bili_video_stage();
            }
            UiAction::ToggleBiliDanmaku => {
                self.bili_video_stage.danmaku_enabled = !self.bili_video_stage.danmaku_enabled;
                self.bili_video_stage.danmaku_config.enabled =
                    self.bili_video_stage.danmaku_enabled;
            }
            UiAction::SwitchBiliVideoToLyrics => {
                self.close_bili_video_stage();
                if !self.show_lyrics_overlay {
                    self.show_lyrics_overlay = true;
                    self.update_viz_subscription();
                }
            }
            UiAction::LtCreateRoom => {
                if self.settings.netease_cookie.trim().is_empty() {
                    self.set_banner("请先在「设置 -> 网易云音乐」登录账号后再开启一起听".to_string(), true);
                    return;
                }
                self.listen_together.busy = true;
                self.listen_together.status_text = "正在创建一起听房间...".to_string();
                let cookie = self.settings.netease_cookie.clone();
                let tx = self.tx.clone();
                let hwnd = self.wake_hwnd;
                self.rt.spawn(async move {
                    let res = listen_together::create_room(&cookie).await;
                    let _ = tx.send(AsyncMsg::ListenTogetherCreated(res));
                    Self::post_ui_wake(hwnd);
                });
            }
            UiAction::LtJoinFromClipboard => {
                let Some(clip) = read_clipboard_unicode_text() else {
                    self.set_banner("剪贴板为空，请先复制好友发来的网易云「一起听」邀请口令或链接".to_string(), true);
                    return;
                };
                if !self.join_listen_together_from_text(&clip) {
                    self.set_banner(
                        "未在剪贴板中识别到一起听邀请口令或房间号（支持 https://163cn.tv/...、完整分享链接或 房间号:邀请者ID）".to_string(),
                        true,
                    );
                }
            }
            UiAction::LtJoinInvite {
                room_id,
                inviter_id,
            } => {
                if self.settings.netease_cookie.trim().is_empty() {
                    self.set_banner("请先在「设置 -> 网易云音乐」登录账号后再加入房间".to_string(), true);
                    return;
                }
                self.listen_together.busy = true;
                self.listen_together.status_text = format!("正在加入房间 {room_id}...");
                let cookie = self.settings.netease_cookie.clone();
                let tx = self.tx.clone();
                let hwnd = self.wake_hwnd;
                self.rt.spawn(async move {
                    let res = async {
                        let st = listen_together::accept_invitation(&room_id, inviter_id, &cookie).await?;
                        let tracks = listen_together::fetch_room_playlist(&st.room_id, &cookie)
                            .await
                            .unwrap_or_default();
                        Ok::<_, String>((st, tracks))
                    }
                    .await;
                    let _ = tx.send(AsyncMsg::ListenTogetherJoined(res));
                    Self::post_ui_wake(hwnd);
                });
            }
            UiAction::LtRefreshStatus => {
                if self.settings.netease_cookie.trim().is_empty() {
                    return;
                }
                let cookie = self.settings.netease_cookie.clone();
                let tx = self.tx.clone();
                let hwnd = self.wake_hwnd;
                self.rt.spawn(async move {
                    let res = listen_together::fetch_status(&cookie).await;
                    let _ = tx.send(AsyncMsg::ListenTogetherStatusPolled(res));
                    Self::post_ui_wake(hwnd);
                });
            }
            UiAction::LtForceResync => {
                if self.settings.netease_cookie.trim().is_empty() {
                    return;
                }
                if !self.listen_together.in_room || self.listen_together.room_id.is_empty() {
                    self.execute_action(UiAction::LtRefreshStatus);
                    return;
                }
                self.listen_together.busy = true;
                self.listen_together.status_text = "正在与对方校准播放进度...".to_string();
                let room_id = self.listen_together.room_id.clone();
                let cookie = self.settings.netease_cookie.clone();
                let snap = native_player::get_playback_state();
                let sid = snap.adam_id.unwrap_or_else(|| "0".to_string());
                let play_st = if snap.status == "Playing" { "PLAY" } else { "PAUSE" };
                let prog_ms = (snap.position_sec.max(0.0) * 1000.0).round() as i64;
                let tx = self.tx.clone();
                let hwnd = self.wake_hwnd;
                self.rt.spawn(async move {
                    let res = listen_together::poll_room_sync(
                        &room_id,
                        &sid,
                        play_st,
                        prog_ms,
                        true,
                        true,
                        &cookie,
                    )
                    .await;
                    let _ = tx.send(AsyncMsg::ListenTogetherStatusPolled(res));
                    Self::post_ui_wake(hwnd);
                });
            }
            UiAction::LtFetchInboxInvites => {
                if self.settings.netease_cookie.trim().is_empty() {
                    return;
                }
                self.listen_together.busy = true;
                let cookie = self.settings.netease_cookie.clone();
                let tx = self.tx.clone();
                let hwnd = self.wake_hwnd;
                self.rt.spawn(async move {
                    let res = listen_together::fetch_inbox_invites(&cookie).await;
                    let _ = tx.send(AsyncMsg::ListenTogetherInvitesLoaded(res));
                    Self::post_ui_wake(hwnd);
                });
            }
            UiAction::LtFetchMutualFriends => {
                if self.settings.netease_cookie.trim().is_empty() || self.settings.netease_uid == 0 {
                    return;
                }
                let uid = self.settings.netease_uid;
                let cookie = self.settings.netease_cookie.clone();
                let tx = self.tx.clone();
                let hwnd = self.wake_hwnd;
                self.rt.spawn(async move {
                    let res = listen_together::fetch_mutual_friends(uid, &cookie).await;
                    let _ = tx.send(AsyncMsg::ListenTogetherMutualFriendsLoaded(res));
                    Self::post_ui_wake(hwnd);
                });
            }
            UiAction::LtInviteFriend {
                friend_uid,
                friend_name,
            } => {
                if self.settings.netease_cookie.trim().is_empty() {
                    self.set_banner("请先在「设置 -> 网易云音乐」登录账号后再邀请好友".to_string(), true);
                    return;
                }
                self.listen_together.busy = true;
                self.listen_together.status_text = format!("正在邀请「{friend_name}」一起听...");
                let in_room = self.listen_together.in_room && !self.listen_together.room_id.is_empty();
                let existing_room_id = self.listen_together.room_id.clone();
                let my_uid = self.listen_together.creator_id.max(self.settings.netease_uid);
                let cur_sid = self.smtc.adam_id.clone();
                let cookie = self.settings.netease_cookie.clone();
                let tx = self.tx.clone();
                let hwnd = self.wake_hwnd;
                self.rt.spawn(async move {
                    let res = if in_room {
                        listen_together::send_room_invite_to_friend(
                            friend_uid,
                            &existing_room_id,
                            my_uid,
                            cur_sid.as_deref(),
                            &cookie,
                        )
                        .await
                        .map(|_| None)
                    } else {
                        async {
                            let st = listen_together::create_room(&cookie).await?;
                            let inviter = if st.creator_id != 0 {
                                st.creator_id
                            } else {
                                my_uid
                            };
                            listen_together::send_room_invite_to_friend(
                                friend_uid,
                                &st.room_id,
                                inviter,
                                cur_sid.as_deref(),
                                &cookie,
                            )
                            .await?;
                            Ok::<_, String>(Some(st))
                        }
                        .await
                    };
                    let _ = tx.send(AsyncMsg::ListenTogetherFriendInvited {
                        friend_uid,
                        friend_name,
                        res,
                    });
                    Self::post_ui_wake(hwnd);
                });
            }
            UiAction::LtSetModalTab(tab) => {
                self.listen_together.modal_tab = tab;
                self.listen_together.modal_scroll_y = 0.0;
                self.listen_together.modal_scroll_target_y = 0.0;
                self.listen_together.modal_scroll_vel_y = 0.0;
                if tab == 1 && self.listen_together.inbox_invites.is_empty() {
                    self.execute_action(UiAction::LtFetchInboxInvites);
                } else if tab == 0 && self.listen_together.mutual_friends.is_empty() {
                    self.execute_action(UiAction::LtFetchMutualFriends);
                }
            }
            UiAction::LtCopyShareUrl => {
                if !self.listen_together.room_id.is_empty() {
                    let url = listen_together::build_share_url(
                        &self.listen_together.room_id,
                        self.listen_together.creator_id.max(self.settings.netease_uid),
                        self.smtc.adam_id.as_deref(),
                    );
                    self.listen_together.share_url = url.clone();
                    if write_clipboard_unicode_text(&url) {
                        self.set_banner("已复制一起听邀请链接，发给好友用网易云打开即可加入".to_string(), false);
                    } else {
                        self.set_banner("复制失败，请重试".to_string(), true);
                    }
                }
            }
            UiAction::LtSyncRoomPlaylist => {
                if !self.listen_together.in_room || self.settings.netease_cookie.trim().is_empty() {
                    return;
                }
                self.listen_together.busy = true;
                let room_id = self.listen_together.room_id.clone();
                let cookie = self.settings.netease_cookie.clone();
                let tx = self.tx.clone();
                let hwnd = self.wake_hwnd;
                self.rt.spawn(async move {
                    let res = listen_together::fetch_room_playlist(&room_id, &cookie).await;
                    let _ = tx.send(AsyncMsg::ListenTogetherPlaylistLoaded(res));
                    Self::post_ui_wake(hwnd);
                });
            }
            UiAction::LtPlayRoomTrack(idx) => {
                let tracks = self.listen_together.room_tracks.clone();
                if idx < tracks.len() {
                    self.play_tracks_async(tracks, idx);
                }
            }
            UiAction::LtEndOrLeaveRoom => {
                let room_id = self.listen_together.room_id.clone();
                let cookie = self.settings.netease_cookie.clone();
                self.stop_listen_together_poller();
                if room_id.is_empty() || cookie.trim().is_empty() {
                    self.listen_together.in_room = false;
                    self.listen_together.room_id.clear();
                    self.listen_together.users.clear();
                    self.listen_together.room_tracks.clear();
                    return;
                }
                self.listen_together.busy = true;
                let tx = self.tx.clone();
                let hwnd = self.wake_hwnd;
                self.rt.spawn(async move {
                    let res = listen_together::end_room(&room_id, &cookie).await;
                    let _ = tx.send(AsyncMsg::ListenTogetherEnded(res));
                    Self::post_ui_wake(hwnd);
                });
            }
            UiAction::ImportLocalLyricsFromMenu => {
                self.context_menu = None;
                self.spawn_pick_local_lyrics_dialog();
            }
            UiAction::RematchLocalTrackCover(tr) => {
                self.context_menu = None;
                self.enriched_adam_ids.remove(&format!("local_cover:{}", tr.id));
                self.local_viewport_cover_enqueued.remove(&tr.id);
                let title = tr.name.clone();
                if self.wake_hwnd == 0 {
                    local_media::clear_cover_cache_for_track(
                        &tr.name,
                        &tr.artist_name,
                        &tr.album_name,
                        Some(&tr.id),
                    );
                    self.set_banner(format!("已清除「{title}」的封面缓存"), false);
                } else {
                    self.set_banner(format!("正在为「{title}」重新匹配封面..."), false);
                    let tid = tr.id.clone();
                    let tt = tr.name.clone();
                    let ar = tr.artist_name.clone();
                    let al = tr.album_name.clone();
                    let dur = tr.duration_sec;
                    let tx = self.tx.clone();
                    let hwnd = self.wake_hwnd;
                    self.rt.spawn(async move {
                        let url = local_media::force_rematch_online_cover_for_local_track(
                            &tid, &tt, &ar, &al, dur,
                        )
                        .await;
                        let _ = tx.send(AsyncMsg::LocalTrackCoverRematched {
                            track_id: tid,
                            artwork_url: url,
                            title: tt,
                        });
                        Self::post_ui_wake(hwnd);
                    });
                }
            }
            UiAction::RematchAllLocalCovers => {
                self.context_menu = None;
                self.local_viewport_cover_pending.clear();
                self.local_viewport_cover_enqueued.clear();
                self.local_viewport_cover_inflight = false;
                let missing: Vec<AgentTrackInput> = self
                    .local_songs
                    .iter()
                    .filter(|t| t.artwork_url.is_none())
                    .cloned()
                    .collect();
                if missing.is_empty() {
                    self.set_banner("所有本地歌曲均已有封面".to_string(), false);
                } else if self.wake_hwnd == 0 {
                    local_media::clear_negative_cover_cache();
                    self.set_banner("已清除本地封面未命中缓存".to_string(), false);
                } else {
                    self.local_cover_match_running = true;
                    self.set_banner(
                        format!("正在为 {} 首缺失封面的本地歌曲重新匹配封面...", missing.len()),
                        false,
                    );
                    let tx = self.tx.clone();
                    let tx_done = self.tx.clone();
                    let hwnd = self.wake_hwnd;
                    self.rt.spawn(async move {
                        local_media::clear_negative_cover_cache();
                        let total = local_media::match_online_covers_for_tracks_streaming(
                            &missing,
                            160,
                            move |batch| {
                                if !batch.is_empty() {
                                    let _ = tx.send(AsyncMsg::LocalCoversMatched(batch));
                                    Self::post_ui_wake(hwnd);
                                }
                            },
                        )
                        .await;
                        let _ = tx_done.send(AsyncMsg::LocalCoversBatchRematchFinished {
                            matched_count: total.len(),
                        });
                        Self::post_ui_wake(hwnd);
                    });
                }
            }
            UiAction::RematchCurrentLyrics => {
                self.context_menu = None;
                if self.smtc.title.trim().is_empty() {
                    self.set_banner("当前未在播放歌曲".to_string(), true);
                } else {
                    lyrics::invalidate_lyrics_cache_for_track(
                        self.smtc.adam_id.as_deref(),
                        &self.smtc.title,
                        &self.smtc.artist,
                    );
                    self.lyrics_view.sync_offset_sec = 0.0;
                    self.attach_current_lyrics(None);
                    self.lyrics_view.invalidate_layout_cache();
                    let key = lyrics::make_lyrics_cache_key(
                        self.smtc.adam_id.as_deref(),
                        &self.smtc.title,
                        &self.smtc.artist,
                    );
                    self.current_lyrics_key = key.clone();
                    self.dispatch_lyrics_fetch(
                        key,
                        self.smtc.adam_id.clone(),
                        self.smtc.title.clone(),
                        self.smtc.artist.clone(),
                        self.smtc.album.clone(),
                        self.smtc.duration_sec,
                        true,
                    );
                    self.set_banner("正在重新匹配当前歌曲歌词...".to_string(), false);
                }
            }
            UiAction::RematchLocalTrackLyrics(tr) => {
                self.context_menu = None;
                lyrics::invalidate_lyrics_cache_for_track(Some(&tr.id), &tr.name, &tr.artist_name);
                let is_playing_this = self
                    .smtc
                    .adam_id
                    .as_deref()
                    .is_some_and(|aid| aid == tr.id);
                if is_playing_this {
                    self.lyrics_view.sync_offset_sec = 0.0;
                    self.attach_current_lyrics(None);
                    self.lyrics_view.invalidate_layout_cache();
                    let key = lyrics::make_lyrics_cache_key(
                        Some(&tr.id),
                        &tr.name,
                        &tr.artist_name,
                    );
                    self.current_lyrics_key = key.clone();
                    self.dispatch_lyrics_fetch(
                        key,
                        Some(tr.id.clone()),
                        tr.name.clone(),
                        tr.artist_name.clone(),
                        tr.album_name.clone(),
                        if self.smtc.duration_sec > 1.0 {
                            self.smtc.duration_sec
                        } else {
                            tr.duration_sec
                        },
                        true,
                    );
                    self.set_banner(format!("正在重新匹配「{}」的歌词...", tr.name), false);
                } else {
                    self.set_banner(
                        format!("已清除「{}」的歌词缓存，播放时将重新匹配", tr.name),
                        false,
                    );
                }
            }
            UiAction::ToggleReduceMotion => {
                self.settings.reduce_motion = !self.settings.reduce_motion;
                self.save_settings();
            }
            UiAction::ToggleReduceTransparency => {
                let next = if self.surface_style() == UiSurfaceStyle::Solid {
                    UiSurfaceStyle::LiquidGlass
                } else {
                    UiSurfaceStyle::Solid
                };
                self.settings.set_surface_style(next);
                self.save_settings();
            }
            UiAction::ToggleAdvancedSpatialDisclosure => {
                self.show_advanced_spatial = !self.show_advanced_spatial;
            }
            UiAction::ToggleBinauralEnabled => {
                let target_on = !self.binaural.active;
                let mut disabled_am_exclusive = false;
                let mut disabled_bitperfect = false;
                if target_on && self.settings.am_exclusive_enabled {
                    self.settings.am_exclusive_enabled = false;
                    self.sync_am_exclusive_config();
                    disabled_am_exclusive = true;
                }
                if target_on && self.settings.local_bitperfect_enabled {
                    self.settings.local_bitperfect_enabled = false;
                    crate::native_player::set_bitperfect_enabled(false);
                    disabled_bitperfect = true;
                }
                if disabled_am_exclusive || disabled_bitperfect {
                    if self.wake_hwnd != 0 {
                        self.save_settings();
                    }
                    let msg = match (disabled_am_exclusive, disabled_bitperfect) {
                        (true, true) => {
                            "已开启本地双耳空间渲染，WASAPI 独占输出与无损直通已关闭"
                        }
                        (true, false) => "开启本地双耳空间渲染，已自动关闭 WASAPI 独占输出",
                        (false, true) => "已开启本地双耳空间渲染，无损直通已关闭",
                        (false, false) => unreachable!(),
                    };
                    self.set_banner(msg.to_string(), false);
                }

                let def_id = self
                    .devices
                    .iter()
                    .find(|d| d.is_default)
                    .map(|d| d.id.clone())
                    .unwrap_or_default();
                let mut cfg = if self.binaural.config.preset.is_empty() {
                    BinauralConfig::from_preset("apple_spatial", target_on, def_id, String::new())
                } else {
                    self.binaural.config.clone()
                };
                cfg.enabled = target_on;
                if cfg.target_device_id.is_empty() {
                    cfg.target_device_id = self
                        .devices
                        .iter()
                        .find(|d| d.is_default)
                        .map(|d| d.id.clone())
                        .unwrap_or_default();
                }
                self.apply_binaural_async(cfg);
            }
            UiAction::ToggleBinauralBypass => {
                let mut cfg = self.binaural.config.clone();
                cfg.bypass = !cfg.bypass;
                self.apply_binaural_async(cfg);
            }
            UiAction::SetBinauralPreset(preset) => {
                let next = BinauralConfig::from_preset(
                    &preset,
                    self.binaural.active,
                    self.binaural.config.target_device_id.clone(),
                    self.binaural.config.capture_bus_id.clone(),
                );
                self.apply_binaural_async(next);
            }
            UiAction::AdjustBinauralWidth(w) => {
                let mut cfg = self.binaural.config.clone();
                cfg.spatial_width = w.clamp(0.6, 1.6);
                self.apply_binaural_async(cfg);
            }
            UiAction::AdjustBinauralRoom(rm) => {
                let mut cfg = self.binaural.config.clone();
                cfg.room_ambience = rm.clamp(0.0, 0.8);
                self.apply_binaural_async(cfg);
            }
            UiAction::DismissBanner => {
                self.banner_text = None;
                self.banner_hovered = false;
                self.banner_can_expand = false;
                self.banner_hover_last_at = None;
            }
            UiAction::SettingsJumpSection(section) => {
                if self.request_settings_window(Some(section)) {
                    return;
                }
                if matches!(
                    section,
                    settings_nav::SettingsSectionId::Plugins
                        | settings_nav::SettingsSectionId::Appearance
                        | settings_nav::SettingsSectionId::Lyrics
                ) {
                    self.ensure_plugins_loaded();
                }
                self.settings_nav.open_subpage(
                    section,
                    &mut self.scroll_y,
                    &mut self.scroll_target_y,
                    &mut self.scroll_vel_y,
                    self.settings.reduce_motion,
                );
                self.backdrop_fp.valid = false;
            }
            UiAction::SettingsNavigateRoot => {
                self.plugins_ui.focused_input = None;
                self.plugins_ui.active_slider_drag = None;
                if self.settings_nav.navigate_root(
                    &mut self.scroll_y,
                    &mut self.scroll_target_y,
                    &mut self.scroll_vel_y,
                    self.settings.reduce_motion,
                ) {
                    self.backdrop_fp.valid = false;
                }
            }
            UiAction::OpenSettingsSubpage(section) => {
                self.context_menu = None;
                self.listen_together.modal_open = false;
                if self.request_settings_window(Some(section)) {
                    return;
                }
                if matches!(
                    section,
                    settings_nav::SettingsSectionId::Plugins
                        | settings_nav::SettingsSectionId::Appearance
                        | settings_nav::SettingsSectionId::Lyrics
                ) {
                    self.ensure_plugins_loaded();
                }
                if self.route == PageRoute::Settings {
                    self.settings_nav.open_subpage(
                        section,
                        &mut self.scroll_y,
                        &mut self.scroll_target_y,
                        &mut self.scroll_vel_y,
                        self.settings.reduce_motion,
                    );
                } else {
                    self.navigate_to(PageRoute::Settings);
                    self.settings_nav.open_subpage_instant(section);
                    self.scroll_y = 0.0;
                    self.scroll_target_y = 0.0;
                    self.scroll_vel_y = 0.0;
                }
                self.backdrop_fp.valid = false;
            }
            // --- Phase 3 Theme & Lyrics Presets ---
            UiAction::ImportThemePackFile => {
                if FILE_DIALOG_OPEN
                    .compare_exchange(
                        false,
                        true,
                        std::sync::atomic::Ordering::AcqRel,
                        std::sync::atomic::Ordering::Acquire,
                    )
                    .is_err()
                {
                    return;
                }
                let tx = self.tx.clone();
                let hwnd = self.dialog_owner();
                let wake_hwnd = self.wake_hwnd;
                self.rt.spawn(async move {
                    let picked = tokio::task::spawn_blocking(move || {
                        let res = crate::plugins::theme_and_presets::pick_open_theme_pack_dialog(hwnd);
                        restore_foreground_window_best_effort(hwnd);
                        res
                    })
                    .await
                    .ok()
                    .flatten();
                    FILE_DIALOG_OPEN.store(false, std::sync::atomic::Ordering::Release);
                    let Some(path) = picked else {
                        return;
                    };
                    let loaded = tokio::task::spawn_blocking(move || {
                        crate::plugins::theme_and_presets::load_theme_pack_from_file(&path)
                            .map(|pack| (pack, path))
                    })
                    .await
                    .map_err(|e| format!("读取主题包任务异常: {e}"))
                    .and_then(|r| r);
                    let _ = tx.send(AsyncMsg::ThemePackImported(loaded));
                    Self::post_ui_wake(wake_hwnd);
                });
            }
            UiAction::ExportThemePackFile => {
                if FILE_DIALOG_OPEN
                    .compare_exchange(
                        false,
                        true,
                        std::sync::atomic::Ordering::AcqRel,
                        std::sync::atomic::Ordering::Acquire,
                    )
                    .is_err()
                {
                    return;
                }
                let meta = crate::plugins::theme_and_presets::ThemePackMeta {
                    id: self
                        .settings
                        .active_theme_pack_id
                        .clone()
                        .unwrap_or_else(|| "local.custom-theme".to_string()),
                    name: self
                        .settings
                        .active_theme_pack_name
                        .clone()
                        .unwrap_or_else(|| "自定义主题".to_string()),
                    ..Default::default()
                };
                let pack = self.settings.export_theme_pack_v2(meta);
                let tx = self.tx.clone();
                let hwnd = self.dialog_owner();
                let wake_hwnd = self.wake_hwnd;
                self.rt.spawn(async move {
                    let picked = tokio::task::spawn_blocking(move || {
                        let res = crate::plugins::theme_and_presets::pick_save_theme_pack_dialog(
                            hwnd,
                            "custom-theme.amtheme.json",
                        );
                        restore_foreground_window_best_effort(hwnd);
                        res
                    })
                    .await
                    .ok()
                    .flatten();
                    FILE_DIALOG_OPEN.store(false, std::sync::atomic::Ordering::Release);
                    let Some(raw_path) = picked else {
                        return;
                    };
                    let out_path =
                        crate::plugins::theme_and_presets::ensure_suffix(raw_path, ".amtheme.json");
                    let saved = tokio::task::spawn_blocking(move || {
                        crate::plugins::theme_and_presets::save_theme_pack_to_file(&out_path, &pack)
                            .map(|()| out_path)
                    })
                    .await
                    .map_err(|e| format!("导出主题包任务异常: {e}"))
                    .and_then(|r| r);
                    let _ = tx.send(AsyncMsg::ThemePackExported(saved));
                    Self::post_ui_wake(wake_hwnd);
                });
            }
            UiAction::ApplyDiscoveredThemePlugin(id) => {
                let Some(summary) = self.plugins_ui.plugins.iter().find(|p| p.id == id).cloned()
                else {
                    self.set_banner(format!("未找到主题包插件：{id}"), true);
                    return;
                };
                match crate::plugins::theme_and_presets::load_theme_pack_from_plugin(&summary) {
                    Ok(mut pack) => {
                        pack.id = summary.id;
                        self.apply_loaded_theme_pack(&pack);
                    }
                    Err(e) => self.set_banner(format!("加载主题包失败：{e}"), true),
                }
            }
            UiAction::ImportLyricsPresetFile => {
                if FILE_DIALOG_OPEN
                    .compare_exchange(
                        false,
                        true,
                        std::sync::atomic::Ordering::AcqRel,
                        std::sync::atomic::Ordering::Acquire,
                    )
                    .is_err()
                {
                    return;
                }
                let tx = self.tx.clone();
                let hwnd = self.dialog_owner();
                let wake_hwnd = self.wake_hwnd;
                self.rt.spawn(async move {
                    let picked = tokio::task::spawn_blocking(move || {
                        let res =
                            crate::plugins::theme_and_presets::pick_open_lyrics_preset_dialog(hwnd);
                        restore_foreground_window_best_effort(hwnd);
                        res
                    })
                    .await
                    .ok()
                    .flatten();
                    FILE_DIALOG_OPEN.store(false, std::sync::atomic::Ordering::Release);
                    let Some(path) = picked else {
                        return;
                    };
                    let loaded = tokio::task::spawn_blocking(move || {
                        crate::plugins::theme_and_presets::load_lyrics_preset_from_file(&path)
                            .map(|preset| (preset, path))
                    })
                    .await
                    .map_err(|e| format!("读取歌词预设任务异常: {e}"))
                    .and_then(|r| r);
                    let _ = tx.send(AsyncMsg::LyricsPresetImported(loaded));
                    Self::post_ui_wake(wake_hwnd);
                });
            }
            UiAction::ExportLyricsPresetFile => {
                if FILE_DIALOG_OPEN
                    .compare_exchange(
                        false,
                        true,
                        std::sync::atomic::Ordering::AcqRel,
                        std::sync::atomic::Ordering::Acquire,
                    )
                    .is_err()
                {
                    return;
                }
                let preset = self.settings.export_lyrics_preset(
                    crate::plugins::theme_and_presets::LyricsPresetMeta::default(),
                );
                let tx = self.tx.clone();
                let hwnd = self.dialog_owner();
                let wake_hwnd = self.wake_hwnd;
                self.rt.spawn(async move {
                    let picked = tokio::task::spawn_blocking(move || {
                        let res = crate::plugins::theme_and_presets::pick_save_lyrics_preset_dialog(
                            hwnd,
                            "custom-lyrics.amlyrics.json",
                        );
                        restore_foreground_window_best_effort(hwnd);
                        res
                    })
                    .await
                    .ok()
                    .flatten();
                    FILE_DIALOG_OPEN.store(false, std::sync::atomic::Ordering::Release);
                    let Some(raw_path) = picked else {
                        return;
                    };
                    let out_path = crate::plugins::theme_and_presets::ensure_suffix(
                        raw_path,
                        ".amlyrics.json",
                    );
                    let saved = tokio::task::spawn_blocking(move || {
                        crate::plugins::theme_and_presets::save_lyrics_preset_to_file(
                            &out_path, &preset,
                        )
                        .map(|()| out_path)
                    })
                    .await
                    .map_err(|e| format!("导出歌词预设任务异常: {e}"))
                    .and_then(|r| r);
                    let _ = tx.send(AsyncMsg::LyricsPresetExported(saved));
                    Self::post_ui_wake(wake_hwnd);
                });
            }
            UiAction::ApplyDiscoveredLyricsPlugin(id) => {
                let Some(summary) = self.plugins_ui.plugins.iter().find(|p| p.id == id).cloned()
                else {
                    self.set_banner(format!("未找到歌词预设插件：{id}"), true);
                    return;
                };
                match crate::plugins::theme_and_presets::load_lyrics_preset_from_plugin(&summary) {
                    Ok((preset, preset_dir)) => {
                        self.apply_loaded_lyrics_preset(&preset, Some(&preset_dir), None);
                    }
                    Err(e) => self.set_banner(format!("加载歌词预设失败：{e}"), true),
                }
            }
            UiAction::SetLyricsViewEngine(engine) => {
                use crate::plugins::lyrics_canvas::{
                    display_label_for_engine, invalidate_engine_list_cache,
                    list_available_engines_from_snapshot, LyricsViewEngine,
                };
                let changed = self.settings.lyrics_view_engine != engine;
                if matches!(engine, LyricsViewEngine::Builtin | LyricsViewEngine::WebView { .. }) {
                    self.lyrics_canvas_host.unload_active();
                    self.lyrics_canvas_host.release_gpu_resources();
                } else if changed {
                    self.lyrics_canvas_host.reset_scroll();
                }
                if !matches!(engine, LyricsViewEngine::WebView { .. }) || changed {
                    self.lyrics_webview_host.unmount();
                    self.webview_fallback_notified = None;
                    self.webview_last_track_key.clear();
                    self.webview_last_lyrics_key.clear();
                    self.webview_last_theme_fp = 0;
                    self.webview_last_clock_push = None;
                    self.webview_last_audio_push = None;
                }
                self.settings.lyrics_view_engine = engine.clone();
                invalidate_engine_list_cache();
                self.plugins_ui.bump_rev();
                self.backdrop_fp.valid = false;
                self.lyrics_view.invalidate_layout_cache();
                self.context_menu = None;
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
                let safe_mode = self
                    .plugins_ui
                    .effective_safe_mode()
                    .bypass_third_party_plugins;
                if safe_mode && !engine.is_builtin() {
                    self.set_banner(
                        "安全模式已启用：歌词视图引擎设置已保存，当前临时使用内置原生".to_string(),
                        false,
                    );
                } else {
                    let opts = list_available_engines_from_snapshot(&self.plugins_ui.plugins, false);
                    let lbl = display_label_for_engine(&engine, &opts);
                    self.set_banner(format!("歌词视图引擎已切换为：{lbl}"), false);
                }
            }
            UiAction::ToggleSettingsDisclosure(section) => {
                self.settings_nav.toggle_disclosure(section);
                self.backdrop_fp.valid = false;
            }
        }
    }

    pub(in crate::app_ui) fn apply_loaded_theme_pack(
        &mut self,
        pack: &crate::plugins::theme_and_presets::AmThemePackV2,
    ) {
        match self.settings.apply_theme_pack_v2(pack) {
            Ok(hints) => {
                self.backdrop_fp.valid = false;
                self.settled_home_baseline_valid = false;
                self.plugins_ui.bump_rev();
                self.sync_desktop_lyrics();
                if self.wake_hwnd != 0 {
                    self.save_settings();
                    Self::post_win_msg(self.wake_hwnd, WM_APP_SYNC_WINDOW_THEME);
                }
                if hints.is_empty() {
                    self.set_banner(format!("已应用主题包「{}」", pack.name), false);
                } else {
                    self.set_banner(
                        format!(
                            "已应用主题包「{}」（{} 项对比度提示，已保留作者原色）",
                            pack.name,
                            hints.len()
                        ),
                        false,
                    );
                }
            }
            Err(e) => self.set_banner(format!("应用主题包失败：{e}"), true),
        }
    }

    pub(in crate::app_ui) fn apply_loaded_lyrics_preset(
        &mut self,
        preset: &crate::plugins::theme_and_presets::AmLyricsPreset,
        preset_dir: Option<&std::path::Path>,
        renderer: Option<&mut D2DRenderer>,
    ) {
        match self.settings.apply_lyrics_preset(preset, preset_dir) {
            Ok(outcome) => {
                self.lyrics_view.music_free_blur = self.settings.lyrics_free_blur;
                self.lyrics_view.immersive_mode = self.settings.lyrics_immersive_mode;
                self.lyrics_view.left_enlarged = self.settings.lyrics_left_enlarged;
                self.lyrics_view.center_axis = self.settings.lyrics_center_axis;
                self.lyrics_view.cjk_wave_shear = self.settings.lyrics_cjk_wave_shear;
                self.lyrics_view.latin_long_word_float = self.settings.lyrics_latin_long_word_float;
                self.lyrics_view.latin_letter_spacing = self.settings.lyrics_latin_letter_spacing;
                self.lyrics_view.lift_distance = self.settings.lyrics_lift_distance;
                self.lyrics_view.tagged_emphasis_fx = self.settings.lyrics_tagged_emphasis_fx;
                self.lyrics_view.auto_emphasis_fx = self.settings.lyrics_auto_emphasis_fx;
                self.lyrics_view.animator.lift_distance_scale =
                    self.settings.lyrics_lift_distance.scale();
                self.lyrics_view.animator.latin_by_word = self.settings.lyrics_latin_by_word;
                self.lyrics_view.auto_hide_trad_zh_translation =
                    self.settings.lyrics_auto_hide_trad_zh_translation;
                self.lyrics_view.show_translation = self.settings.lyrics_show_translation;
                if let Some(r) = renderer {
                    let _ = r.set_lyrics_font_style(&self.settings.lyrics_font_style);
                }
                self.lyrics_view.invalidate_layout_cache();
                self.backdrop_fp.valid = false;
                self.settled_home_baseline_valid = false;
                self.sync_desktop_lyrics();
                if self.wake_hwnd != 0 {
                    self.save_settings();
                }
                match outcome.main_font {
                    crate::plugins::theme_and_presets::FontResolution::Fallback { reason } => {
                        self.set_banner(
                            format!(
                                "已应用歌词预设「{}」（字体回退默认：{reason}）",
                                preset.name
                            ),
                            false,
                        );
                    }
                    _ => {
                        self.set_banner(format!("已应用歌词预设「{}」", preset.name), false);
                    }
                }
            }
            Err(e) => self.set_banner(format!("应用歌词预设失败：{e}"), true),
        }
    }

    pub(crate) fn dialog_owner(&self) -> usize {
        if self.settings_window_view && self.settings_hwnd != 0 {
            self.settings_hwnd
        } else {
            self.wake_hwnd
        }
    }
}

#[cfg(test)]
mod visual_render_tier_action_tests {
    use super::*;

    #[test]
    fn set_visual_render_tier_action_updates_settings_and_marks_ui_dirty() {
        let mut ui = AppUi::new(0);
        assert_eq!(ui.settings.visual_render_tier, VisualRenderTier::Eco);

        // Switching to Lossless updates setting and clears settled/backdrop caches.
        ui.settled_home_baseline_valid = true;
        ui.backdrop_fp.valid = true;
        ui.execute_action(UiAction::SetVisualRenderTier(VisualRenderTier::Lossless));
        assert_eq!(ui.settings.visual_render_tier, VisualRenderTier::Lossless);
        assert!(!ui.settled_home_baseline_valid);
        assert!(!ui.backdrop_fp.valid);

        // Re-selecting same tier is a no-op (keeps caches intact).
        ui.settled_home_baseline_valid = true;
        ui.backdrop_fp.valid = true;
        ui.execute_action(UiAction::SetVisualRenderTier(VisualRenderTier::Lossless));
        assert!(ui.settled_home_baseline_valid);
        assert!(ui.backdrop_fp.valid);

        // Switching to Balanced and back to Eco updates setting cleanly.
        ui.execute_action(UiAction::SetVisualRenderTier(VisualRenderTier::Balanced));
        assert_eq!(ui.settings.visual_render_tier, VisualRenderTier::Balanced);
        assert!(!ui.settled_home_baseline_valid);
        assert!(!ui.backdrop_fp.valid);

        ui.execute_action(UiAction::SetVisualRenderTier(VisualRenderTier::Eco));
        assert_eq!(ui.settings.visual_render_tier, VisualRenderTier::Eco);
    }

    #[test]
    fn toggle_lyrics_emphasis_fx_and_am_native_guide_actions_update_state() {
        let mut ui = AppUi::new(0);
        assert_eq!(
            ui.settings.lyrics_tagged_emphasis_fx,
            LyricsEmphasisEffectConfig::all_on()
        );
        assert_eq!(
            ui.settings.lyrics_auto_emphasis_fx,
            LyricsEmphasisEffectConfig::glow_only()
        );
        assert!(!ui.am_native_guide_expanded);

        // Toggle tagged scale off, auto scale on, auto float_lift on, auto glow off
        ui.execute_action(UiAction::ToggleLyricsEmphasisFx {
            auto_detected: false,
            effect: 1,
        });
        assert!(ui.settings.lyrics_tagged_emphasis_fx.glow);
        assert!(!ui.settings.lyrics_tagged_emphasis_fx.scale);
        assert!(ui.settings.lyrics_tagged_emphasis_fx.float_lift);
        assert_eq!(
            ui.lyrics_view.tagged_emphasis_fx,
            ui.settings.lyrics_tagged_emphasis_fx
        );

        ui.execute_action(UiAction::ToggleLyricsEmphasisFx {
            auto_detected: true,
            effect: 1,
        });
        ui.execute_action(UiAction::ToggleLyricsEmphasisFx {
            auto_detected: true,
            effect: 2,
        });
        ui.execute_action(UiAction::ToggleLyricsEmphasisFx {
            auto_detected: true,
            effect: 0,
        });
        assert!(!ui.settings.lyrics_auto_emphasis_fx.glow);
        assert!(ui.settings.lyrics_auto_emphasis_fx.scale);
        assert!(ui.settings.lyrics_auto_emphasis_fx.float_lift);
        assert_eq!(
            ui.lyrics_view.auto_emphasis_fx,
            ui.settings.lyrics_auto_emphasis_fx
        );

        // Toggle AM Native setup guide expanded/collapsed
        ui.settled_home_baseline_valid = true;
        ui.backdrop_fp.valid = true;
        ui.execute_action(UiAction::ToggleAmNativeGuideExpanded);
        assert!(ui.am_native_guide_expanded);
        assert!(!ui.settled_home_baseline_valid);
        assert!(!ui.backdrop_fp.valid);

        ui.execute_action(UiAction::ToggleAmNativeGuideExpanded);
        assert!(!ui.am_native_guide_expanded);
    }
}
