use super::*;

impl AppUi {
    pub(in crate::app_ui) fn play_tracks_async(&mut self, tracks: Vec<AgentTrackInput>, start_index: usize) {
        self.play_tracks_async_for_backend(tracks, start_index, None, None);
    }

    /// Plays any tracklist — if the list spans multiple playback engines (e.g. Apple Music + NetEase +
    /// QQ + `am-pending:` in a hybrid/virtual playlist or merged search), activates the unified mixed
    /// `hybrid_queue` so ZERO tracks are dropped and Next/Prev/auto-advance seamlessly cross engines!
    pub fn play_tracklist_unified(
        &mut self,
        list: Vec<AgentTrackInput>,
        start_index: usize,
        container_id: Option<String>,
    ) {
        if list.is_empty() {
            return;
        }
        let clamped = start_index.min(list.len() - 1);
        let fallback_be = self.settings.playback_backend;
        let first_be = track_playback_backend(&list[0], fallback_be);
        let is_mixed = list.len() > 1
            && list
                .iter()
                .any(|t| track_playback_backend(t, fallback_be) != first_be);
        if is_mixed {
            self.hybrid_original_queue.clear();
            self.hybrid_queue = list;
            self.hybrid_queue_index = clamped;
            if self.shuffle_on && self.hybrid_queue.len() > 1 {
                let seed = (std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_nanos() as u64)
                    ^ self.hybrid_queue_ver.wrapping_mul(0x9E37_79B9_7F4A_7C15);
                self.hybrid_queue_index = hot_enable_shuffle(
                    &mut self.hybrid_queue,
                    &mut self.hybrid_original_queue,
                    self.hybrid_queue_index,
                    seed,
                );
            }
            self.hybrid_queue_active = true;
            self.hybrid_queue_ver = self.hybrid_queue_ver.wrapping_add(1);
            native_player::set_repeat_mode(RepeatMode::Off);
            spotify_player::set_repeat_mode(RepeatMode::Off);
            am_agent::set_desired_repeat_mode(RepeatMode::Off);
            web_am_player::set_desired_repeat_mode(RepeatMode::Off);
            let play_idx = self.hybrid_queue_index;
            self.play_single_hybrid_track_at(play_idx, container_id);
        } else {
            self.play_tracks_async_for_backend(list, clamped, container_id, None);
        }
    }

    pub(in crate::app_ui) fn is_current_nav_context_local(&self) -> bool {
        let is_local_id = |id: &str| {
            id.starts_with("local:") || id.starts_with("webdav:") || id.starts_with("subsonic:")
        };
        let is_local_kind = |kind: &str| {
            kind.starts_with("local-")
                || kind.starts_with("webdav-")
                || kind.starts_with("subsonic-")
        };
        if self.route == PageRoute::LocalMusic {
            return true;
        }
        if matches!(&self.route, PageRoute::ContainerDetail { kind, .. } if is_local_kind(kind)) {
            return true;
        }
        if let Some(ref cm) = self.context_menu {
            match &cm.target {
                ContextMenuTarget::Track(tr) if is_local_id(&tr.id) => return true,
                ContextMenuTarget::Container { kind, .. } if is_local_kind(kind) => return true,
                ContextMenuTarget::PlaylistCard { card, .. } if is_local_kind(&card.kind) => {
                    return true;
                }
                ContextMenuTarget::NowPlaying
                    if self.smtc.adam_id.as_deref().is_some_and(is_local_id) =>
                {
                    return true;
                }
                _ => {}
            }
        }
        if self.show_lyrics_overlay && self.smtc.adam_id.as_deref().is_some_and(is_local_id) {
            return true;
        }
        false
    }

    pub(in crate::app_ui) fn navigate_to_artist_exact(&mut self, artist_name: String) {
        let is_local_ctx = self.is_current_nav_context_local();
        self.context_menu = None;
        self.show_more_popover = false;
        self.more_popover_artist_submenu_open = false;
        if let Some(ap) = self.artist_picker_modal.take() {
            self.closing_artist_picker_modal = Some(ap);
        }
        let clean = artist_name.trim().to_string();
        if clean.is_empty() {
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
        let sp_tok = self.settings.spotify_token.trim().to_string();
        let tx = self.tx.clone();
        let hwnd = self.wake_hwnd;
        self.set_banner(format!("正在打开艺人页：{clean}..."), false);
        self.rt.spawn(async move {
            let found: Option<(String, String, String)> = match backend {
                PlaybackBackend::NetEase => {
                    netease_api::resolve_artist_by_name(&clean, ne_ck.as_deref())
                        .await
                        .map(|(id, nm)| ("ne-artist".to_string(), id, nm))
                }
                PlaybackBackend::QQMusic => {
                    qq_api::resolve_artist_by_name(&clean, qq_ck.as_deref())
                        .await
                        .map(|(id, nm)| ("qq-artist".to_string(), id, nm))
                }
                PlaybackBackend::KuGou => kugou_api::search_catalog(&clean, kg_ck.as_deref())
                    .await
                    .ok()
                    .and_then(|sr| sr.artists.into_iter().next())
                    .map(|a| (a.kind, a.id, a.title)),
                PlaybackBackend::Local => local_media::search_library(&local_sources, &clean)
                    .await
                    .ok()
                    .and_then(|sr| sr.artists.into_iter().next())
                    .map(|a| (a.kind, a.id, a.title)),
                PlaybackBackend::Bilibili => bilibili_api::resolve_up_by_name(&clean, bili_ck.as_deref())
                    .await
                    .ok()
                    .flatten()
                    .map(|(id, nm)| ("bili-up".to_string(), id, nm)),
                PlaybackBackend::Spotify => spotify_api::search(&clean, &sp_tok)
                    .await
                    .ok()
                    .and_then(|sr| sr.artists.into_iter().next())
                    .map(|a| (a.kind, a.id, a.title)),
                _ => am_api::resolve_artist_by_name(&clean, &sf, utok)
                    .await
                    .map(|(id, nm)| ("artists".to_string(), id, nm)),
            };
            if let Some((kind, id, name)) = found {
                let _ = tx.send(AsyncMsg::ResolvedArtistNav {
                    backend,
                    kind,
                    id,
                    name,
                });
            } else if get_active_playback_backend() == backend {
                let _ = tx.send(AsyncMsg::BannerError(format!(
                    "未在当前平台找到艺人「{clean}」"
                )));
            }
            Self::post_ui_wake(hwnd);
        });
    }

    pub fn play_single_hybrid_track_at(&mut self, idx: usize, container_id: Option<String>) {
        if idx >= self.hybrid_queue.len() {
            return;
        }
        self.hybrid_queue_index = idx;
        self.hybrid_queue_active = true;
        self.hybrid_queue_ver = self.hybrid_queue_ver.wrapping_add(1);
        let tr = self.hybrid_queue[idx].clone();
        let target_be = track_playback_backend(&tr, self.settings.playback_backend);
        self.play_tracks_async_for_backend_ex(vec![tr], 0, container_id, Some(target_be), true);
    }

    pub fn advance_hybrid_queue(&mut self, delta: isize) -> bool {
        if !self.hybrid_queue_active || self.hybrid_queue.is_empty() {
            return false;
        }
        let len = self.hybrid_queue.len() as isize;
        let cur = self.hybrid_queue_index as isize;
        let next_raw = cur + delta;
        if next_raw >= 0 && next_raw < len {
            self.play_single_hybrid_track_at(next_raw as usize, None);
            true
        } else if self.repeat_mode.is_active() || self.repeat_on {
            let wrapped = next_raw.rem_euclid(len) as usize;
            self.play_single_hybrid_track_at(wrapped, None);
            true
        } else {
            false
        }
    }

    pub(in crate::app_ui) fn play_tracks_async_for_backend(
        &mut self,
        tracks: Vec<AgentTrackInput>,
        start_index: usize,
        container_id: Option<String>,
        backend_override: Option<PlaybackBackend>,
    ) {
        self.play_tracks_async_for_backend_ex(tracks, start_index, container_id, backend_override, false);
    }

    pub(in crate::app_ui) fn play_tracks_async_for_backend_ex(
        &mut self,
        tracks: Vec<AgentTrackInput>,
        start_index: usize,
        container_id: Option<String>,
        backend_override: Option<PlaybackBackend>,
        preserve_hybrid_queue: bool,
    ) {
        if tracks.is_empty() {
            return;
        }
        self.optimistic_pause_until = None;
        self.clear_netease_personal_fm();
        self.lyrics_queue_version = self.lyrics_queue_version.wrapping_add(1);
        let clamped_idx = start_index.min(tracks.len() - 1);
        let first_id = tracks[clamped_idx].id.clone();
        let fallback_be = backend_override.unwrap_or(self.settings.playback_backend);
        let target_be = track_playback_backend(&tracks[clamped_idx], fallback_be);

        if target_be.uses_native_stream_player() {
            let is_am_pending = first_id.starts_with(am_import::AM_PENDING_ID_PREFIX);
            let is_ne = target_be == PlaybackBackend::NetEase && !is_am_pending;
            let tag = if is_am_pending {
                "am-pending"
            } else {
                match target_be {
                    PlaybackBackend::Local => "local",
                    PlaybackBackend::Bilibili => "bilibili",
                    PlaybackBackend::QQMusic => "qqmusic",
                    PlaybackBackend::KuGou => "kugou",
                    _ => "netease",
                }
            }
            .to_string();
            let target_track = tracks[clamped_idx].clone();
            // Strict single-song mutual exclusion + bind playback controls/progress bar to `target_be`!
            self.activate_playing_backend_ex(target_be, preserve_hybrid_queue);
            if is_ne && self.listen_together.in_room {
                self.report_listen_together_local_play(&tracks, clamped_idx);
            }
            // Immediately stop outgoing WASAPI audio & lock playhead at 0:00 while resolving the new track!
            let transition_gen = native_player::begin_track_transition_gen();
            self.begin_optimistic_playback_loading(Some(&target_track), container_id);
            let tx = self.tx.clone();
            let hwnd = self.wake_hwnd;
            let track_title_notice = target_track.name.clone();
            self.rt.spawn(async move {
                match tokio::time::timeout(
                    std::time::Duration::from_secs(25),
                    resolve_and_start_native_track(
                        &tag,
                        Some((tracks, clamped_idx)),
                        None,
                        &target_track,
                        Some(transition_gen),
                    ),
                )
                .await
                {
                    Ok(Ok(st)) => {
                        if get_active_playing_backend() != target_be {
                            let _ = tokio::task::spawn_blocking(|| {
                                let _ = native_player::stop_and_clear_timed(
                                    std::time::Duration::from_millis(400),
                                );
                            })
                            .await;
                            return;
                        }
                        if is_ne
                            && st
                                .audio_quality
                                .as_deref()
                                .is_some_and(|q| q.contains("试听"))
                        {
                            let _ = tx.send(AsyncMsg::BannerNotice(format!(
                                "「{track_title_notice}」为网易云 VIP 试听片段（登录后可完整播放与下载）"
                            )));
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
                            &format!("Native track start timed out after 25s (backend={:?})", target_be),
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

        if target_be == PlaybackBackend::AppleMusicWeb {
            let sf = self.settings.storefront.clone();
            let hide_w = self.settings.web_am_hide_window;
            self.activate_playing_backend_ex(PlaybackBackend::AppleMusicWeb, preserve_hybrid_queue);
            self.begin_optimistic_playback_loading(tracks.get(clamped_idx), container_id);
            let tx = self.tx.clone();
            let hwnd = self.wake_hwnd;
            self.rt.spawn(async move {
                match tokio::time::timeout(
                    std::time::Duration::from_secs(25),
                    web_am_player::play_tracks(tracks, clamped_idx, &sf, hide_w),
                )
                .await
                {
                    Ok(Ok(st)) => {
                        let _ = tx.send(AsyncMsg::WebAmStatusUpdated(web_am_player::get_status()));
                        if get_active_playing_backend() != PlaybackBackend::AppleMusicWeb {
                            let _ = web_am_player::control("pause", None).await;
                            return;
                        }
                        let _ = tx.send(AsyncMsg::PlaybackUpdated(st));
                    }
                    Ok(Err(e)) => {
                        let _ = tx.send(AsyncMsg::WebAmStatusUpdated(web_am_player::get_status()));
                        let _ = tx.send(AsyncMsg::BannerError(e));
                    }
                    Err(_) => {
                        crate::logger::error("playback", "Web AM track start timed out after 25s");
                        let _ = tx.send(AsyncMsg::WebAmStatusUpdated(web_am_player::get_status()));
                        let _ = tx.send(AsyncMsg::BannerError(
                            "播放启动超时，已自动恢复界面，请在设置查看日志".to_string(),
                        ));
                    }
                }
                Self::post_ui_wake(hwnd);
            });
            return;
        }

        if target_be == PlaybackBackend::Spotify {
            let tok = non_empty_opt(&self.settings.spotify_token);
            self.activate_playing_backend_ex(PlaybackBackend::Spotify, preserve_hybrid_queue);
            self.begin_optimistic_playback_loading(tracks.get(clamped_idx), container_id);
            let tx = self.tx.clone();
            let hwnd = self.wake_hwnd;
            self.rt.spawn(async move {
                match tokio::time::timeout(
                    std::time::Duration::from_secs(25),
                    spotify_player::play_tracks(tracks, clamped_idx, tok.as_deref()),
                )
                .await
                {
                    Ok(Ok(st)) => {
                        let _ = tx.send(AsyncMsg::SpotifyStatusUpdated(
                            spotify_player::get_status(),
                        ));
                        if get_active_playing_backend() != PlaybackBackend::Spotify {
                            let _ = spotify_player::control("pause", None, tok.as_deref()).await;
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
                        crate::logger::error("playback", "Spotify track start timed out after 25s");
                        let _ = tx.send(AsyncMsg::SpotifyStatusUpdated(
                            spotify_player::get_status(),
                        ));
                        let _ = tx.send(AsyncMsg::BannerError(
                            "播放启动超时，已自动恢复界面，请在设置查看日志".to_string(),
                        ));
                    }
                }
                Self::post_ui_wake(hwnd);
            });
            return;
        }

        if target_be == PlaybackBackend::ExternalSmtc {
            #[cfg(test)]
            if self.test_base_queue.is_some() {
                self.test_base_queue = Some(tracks);
            }
            self.set_banner("当前为「外置 SMTC 接管」模式，请切换播放后端或在外部播放器中选曲".to_string(), false);
            return;
        }

        if !self.settings.use_builtin_service {
            let aid = tracks[clamped_idx].effective_adam_id();
            let uri = format!(
                "https://music.apple.com/{}/song/{aid}",
                self.settings.storefront
            );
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
        self.activate_playing_backend_ex(PlaybackBackend::AppleMusicNative, preserve_hybrid_queue);
        self.begin_optimistic_playback_loading(tracks.get(clamped_idx), container_id);
        let tx = self.tx.clone();
        let hwnd = self.wake_hwnd;
        self.rt.spawn(async move {
            match tokio::time::timeout(
                std::time::Duration::from_secs(25),
                tokio::task::spawn_blocking(move || am_agent::play_tracks(tracks, clamped_idx)),
            )
            .await
            {
                Ok(Ok(Ok(st))) => {
                    if get_active_playing_backend() != PlaybackBackend::AppleMusicNative {
                        let _ = tokio::task::spawn_blocking(|| am_agent::control("pause", None)).await;
                        return;
                    }
                    let _ = tx.send(AsyncMsg::PlaybackUpdated(st));
                }
                Ok(Ok(Err(e))) => {
                    let _ = tx.send(AsyncMsg::BannerError(e));
                }
                Ok(Err(e)) => {
                    let _ = tx.send(AsyncMsg::BannerError(e.to_string()));
                }
                Err(_) => {
                    crate::logger::error("playback", "AM Native track start timed out after 25s");
                    let _ = tx.send(AsyncMsg::BannerError(
                        "播放启动超时，已自动恢复界面，请在设置查看日志".to_string(),
                    ));
                }
            }
            Self::post_ui_wake(hwnd);
        });
    }

    /// Jumps directly to `base_idx` inside the active backend's live playback queue WITHOUT
    /// overwriting `original_queue` or double-shuffling when Shuffle is active.
    pub(in crate::app_ui) fn jump_to_base_queue_index(
        &mut self,
        base_idx: usize,
        base: Vec<AgentTrackInput>,
        playing_be: PlaybackBackend,
    ) {
        if base.is_empty() {
            return;
        }
        let clamped = base_idx.min(base.len() - 1);
        self.optimistic_pause_until = None;
        self.lyrics_queue_version = self.lyrics_queue_version.wrapping_add(1);

        if playing_be.uses_native_stream_player() {
            self.begin_optimistic_playback_loading(base.get(clamped), None);
            if self.wake_hwnd == 0 {
                let _ = native_player::jump_to_queue_index(clamped);
                return;
            }
            let tx = self.tx.clone();
            let hwnd = self.wake_hwnd;
            self.rt.spawn(async move {
                match tokio::task::spawn_blocking(move || native_player::jump_to_queue_index(clamped))
                    .await
                {
                    Ok(Ok(st)) => {
                        let _ = tx.send(AsyncMsg::PlaybackUpdated(st));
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
            return;
        }

        if playing_be == PlaybackBackend::Spotify {
            let tok = non_empty_opt(&self.settings.spotify_token);
            self.begin_optimistic_playback_loading(base.get(clamped), None);
            let tx = self.tx.clone();
            let hwnd = self.wake_hwnd;
            self.rt.spawn(async move {
                match tokio::time::timeout(
                    std::time::Duration::from_secs(25),
                    spotify_player::jump_to_queue_index(clamped, tok.as_deref()),
                )
                .await
                {
                    Ok(Ok(st)) => {
                        let _ = tx.send(AsyncMsg::SpotifyStatusUpdated(
                            spotify_player::get_status(),
                        ));
                        let _ = tx.send(AsyncMsg::PlaybackUpdated(st));
                    }
                    Ok(Err(e)) => {
                        let _ = tx.send(AsyncMsg::SpotifyStatusUpdated(
                            spotify_player::get_status(),
                        ));
                        let _ = tx.send(AsyncMsg::BannerError(e));
                    }
                    Err(_) => {
                        let _ = tx.send(AsyncMsg::BannerError(
                            "播放启动超时，已自动恢复界面，请在设置查看日志".to_string(),
                        ));
                    }
                }
                Self::post_ui_wake(hwnd);
            });
            return;
        }

        if playing_be == PlaybackBackend::AppleMusicNative && self.settings.use_builtin_service {
            self.begin_optimistic_playback_loading(base.get(clamped), None);
            let tx = self.tx.clone();
            let hwnd = self.wake_hwnd;
            self.rt.spawn(async move {
                match tokio::time::timeout(
                    std::time::Duration::from_secs(25),
                    tokio::task::spawn_blocking(move || am_agent::jump_to_queue_index(clamped)),
                )
                .await
                {
                    Ok(Ok(Ok(st))) => {
                        let _ = tx.send(AsyncMsg::PlaybackUpdated(st));
                    }
                    Ok(Ok(Err(e))) => {
                        let _ = tx.send(AsyncMsg::BannerError(e));
                    }
                    Ok(Err(e)) => {
                        let _ = tx.send(AsyncMsg::BannerError(e.to_string()));
                    }
                    Err(_) => {
                        let _ = tx.send(AsyncMsg::BannerError(
                            "播放启动超时，已自动恢复界面，请在设置查看日志".to_string(),
                        ));
                    }
                }
                Self::post_ui_wake(hwnd);
            });
            return;
        }

        if playing_be == PlaybackBackend::AppleMusicWeb {
            let sf = self.settings.storefront.clone();
            let hide_w = self.settings.web_am_hide_window;
            self.begin_optimistic_playback_loading(base.get(clamped), None);
            let tx = self.tx.clone();
            let hwnd = self.wake_hwnd;
            self.rt.spawn(async move {
                let res = tokio::time::timeout(
                    std::time::Duration::from_secs(25),
                    async {
                        match web_am_player::jump_to_queue_index(clamped).await {
                            Ok(st) => Ok(st),
                            Err(e) if e == "UNSUPPORTED" => {
                                web_am_player::play_tracks(base, clamped, &sf, hide_w).await
                            }
                            Err(e) => Err(e),
                        }
                    },
                )
                .await;
                let _ = tx.send(AsyncMsg::WebAmStatusUpdated(web_am_player::get_status()));
                match res {
                    Ok(Ok(st)) => {
                        let _ = tx.send(AsyncMsg::PlaybackUpdated(st));
                    }
                    Ok(Err(e)) => {
                        let _ = tx.send(AsyncMsg::BannerError(e));
                    }
                    Err(_) => {
                        let _ = tx.send(AsyncMsg::BannerError(
                            "播放启动超时，已自动恢复界面，请在设置查看日志".to_string(),
                        ));
                    }
                }
                Self::post_ui_wake(hwnd);
            });
            return;
        }

        self.play_tracks_async_for_backend(base, clamped, None, Some(playing_be));
    }

    pub(in crate::app_ui) fn control_player(&mut self, action: &str, seek_sec: Option<f64>) {
        let backend = self.effective_playing_backend();
        // Deterministically resolve `"toggle"` on the UI thread into explicit `"pause"` / `"play"`
        // BEFORE mutating optimistic UI state or calling `am_agent::notify_optimistic_pause()`
        // so backends never interpret an already-paused optimistic snapshot as resume!
        let effective_act: &str = if action.eq_ignore_ascii_case("toggle") {
            if self.smtc.status == "Playing" {
                "pause"
            } else {
                "play"
            }
        } else {
            action
        };
        if let Some(sec) = seek_sec {
            if !sec.is_finite() {
                return;
            }
        }

        let is_next = effective_act.eq_ignore_ascii_case("next");
        let is_prev = effective_act.eq_ignore_ascii_case("prev");

        if is_next {
            if !self.play_next_queue.is_empty() {
                if let Some(next_tr) = self.play_next_queue.pop_front() {
                    self.play_next_queue_ver = self.play_next_queue_ver.wrapping_add(1);
                    let keep_hybrid = self.hybrid_queue_active;
                    let forced = track_playback_backend(&next_tr, backend);
                    self.play_tracks_async_for_backend_ex(
                        vec![next_tr],
                        0,
                        None,
                        Some(forced),
                        keep_hybrid,
                    );
                    return;
                }
            }
        }

        if is_next || is_prev {
            if backend != PlaybackBackend::ExternalSmtc
                && !self.has_active_playback()
                && !self.hybrid_queue_active
            {
                self.set_banner("当前没有正在播放的歌曲".to_string(), false);
                return;
            }
            if self.hybrid_queue_active {
                if is_next {
                    if self.advance_hybrid_queue(1) {
                        return;
                    }
                    self.set_banner("已到达播放队列末尾".to_string(), false);
                    return;
                } else {
                    let should_restart_only =
                        self.smtc.position_sec > 4.0 && !self.playback_loading;
                    if !should_restart_only {
                        if self.advance_hybrid_queue(-1) {
                            return;
                        }
                        self.set_banner("已在队列第一首".to_string(), false);
                        return;
                    }
                }
            }
        } else if (effective_act.eq_ignore_ascii_case("play")
            || effective_act.eq_ignore_ascii_case("pause")
            || effective_act.eq_ignore_ascii_case("stop")
            || effective_act.eq_ignore_ascii_case("seek"))
            && backend != PlaybackBackend::ExternalSmtc
            && !self.has_active_playback()
        {
            if effective_act.eq_ignore_ascii_case("play") {
                self.set_banner("请先选择一首歌曲开始播放".to_string(), false);
            }
            return;
        }

        if effective_act.eq_ignore_ascii_case("seek") {
            self.optimistic_pause_until = None;
            self.post_resume_sync_until = None;
            self.reset_playhead_startup_floor(false);
            if let Some(sec) = seek_sec {
                let clamped = sec.max(0.0);
                if backend == PlaybackBackend::AppleMusicNative {
                    am_agent::notify_optimistic_seek(clamped);
                }
                let seek_now = Instant::now();
                self.seek_antibounce_lock = Some((clamped, seek_now));
                self.smtc_optimistic_seek = Some((clamped, seek_now));
                self.smtc_seek_pre_univ = self
                    .smtc
                    .timeline_updated_univ
                    .max(self.last_smtc_timeline_univ);
                self.native_seek_wait_seq =
                    if backend.uses_native_stream_player() && native_player::is_active() {
                        native_player::notify_seek_dispatched()
                    } else {
                        0
                    };
                self.smtc.position_sec = clamped;
                self.playhead_anchor_sec = clamped;
                self.playhead_anchor_inst = seek_now;
                self.lyrics_view.animator.reset_word_clamps();
                self.sync_smtc_publisher(true);
            }
        } else if is_next || is_prev {
            self.optimistic_pause_until = None;
            self.post_resume_sync_until = None;
            self.seek_antibounce_lock = None;
            self.smtc_optimistic_seek = None;
            self.native_seek_wait_seq = 0;
            self.reset_playhead_startup_floor(false);
            // On native streaming backends, check queue occupancy BEFORE entering buffering state
            // so idle/empty or single-track non-repeating queues never stick the loading spinner!
            if backend.uses_native_stream_player() {
                let should_restart_only =
                    is_prev && self.smtc.position_sec > 4.0 && !self.playback_loading;
                let enforce_native_queue = self.wake_hwnd != 0
                    || (native_player::is_active()
                        && !self.smtc.title.is_empty()
                        && native_player::get_playback_state().title == self.smtc.title);
                let q_len = native_player::get_queue_tracks().len();
                if enforce_native_queue && q_len == 0 {
                    self.playback_loading = false;
                    self.playback_loading_started = None;
                    self.playback_loading_track_id = None;
                    self.playback_loading_container_id = None;
                    self.set_banner("当前没有正在播放的歌曲".to_string(), false);
                    return;
                }
                if enforce_native_queue && !should_restart_only && q_len == 1 && !self.repeat_on {
                    self.playback_loading = false;
                    self.playback_loading_started = None;
                    self.playback_loading_track_id = None;
                    self.playback_loading_container_id = None;
                    let msg = if is_next {
                        "已到达播放队列末尾"
                    } else {
                        "已在队列第一首"
                    };
                    self.set_banner(msg.to_string(), false);
                    return;
                }
                self.smtc.position_sec = 0.0;
                self.playhead_anchor_sec = 0.0;
                self.playhead_anchor_inst = Instant::now();
                self.smtc_anchor_calibrated = false;
                self.last_smtc_timeline_univ = 0;
                self.lyrics_view.animator.reset_word_clamps();
                let will_switch_track =
                    !should_restart_only && (!enforce_native_queue || q_len > 1 || self.repeat_on);
                if will_switch_track {
                    self.playback_loading = true;
                    self.playback_loading_started = Some(Instant::now());
                    self.playback_loading_track_id = None;
                    self.smtc.status = "Paused".to_string();
                }
            }
        } else if effective_act.eq_ignore_ascii_case("pause") {
            let now = Instant::now();
            let was_playing = self.smtc.status == "Playing";
            let mut frozen_pos = if was_playing {
                if let Some((lock_target, lock_inst)) = self.seek_antibounce_lock {
                    let lock_elapsed = lock_inst.elapsed();
                    if lock_elapsed < std::time::Duration::from_millis(UNIFIED_SEEK_ANTIBOUNCE_MS) {
                        lock_target + lock_elapsed.as_secs_f64()
                    } else {
                        self.playhead_anchor_sec + self.playhead_anchor_inst.elapsed().as_secs_f64()
                    }
                } else if backend == PlaybackBackend::AppleMusicNative {
                    if let Some((_, ref agent_status, live_pos, _, _)) =
                        am_agent::get_live_agent_playhead_ext()
                    {
                        if agent_status == "Playing" {
                            live_pos
                        } else {
                            self.playhead_anchor_sec
                                + self.playhead_anchor_inst.elapsed().as_secs_f64()
                        }
                    } else {
                        self.playhead_anchor_sec + self.playhead_anchor_inst.elapsed().as_secs_f64()
                    }
                } else {
                    self.playhead_anchor_sec + self.playhead_anchor_inst.elapsed().as_secs_f64()
                }
            } else {
                self.smtc.position_sec.max(0.0)
            };
            if self.smtc.duration_sec > 0.0 {
                frozen_pos = frozen_pos.min(self.smtc.duration_sec);
            }
            frozen_pos = frozen_pos.max(0.0);

            self.smtc.status = "Paused".to_string();
            self.smtc.position_sec = frozen_pos;
            self.playhead_anchor_sec = frozen_pos;
            self.playhead_anchor_inst = now;
            if let Some((_, lock_inst)) = self.seek_antibounce_lock {
                if lock_inst.elapsed() < std::time::Duration::from_millis(UNIFIED_SEEK_ANTIBOUNCE_MS)
                {
                    self.seek_antibounce_lock = Some((frozen_pos, now));
                } else {
                    self.seek_antibounce_lock = None;
                }
            }
            if let Some((_, seek_inst)) = self.smtc_optimistic_seek {
                if seek_inst.elapsed().as_secs_f64() < 2.5 {
                    self.smtc_optimistic_seek = Some((frozen_pos, now));
                } else {
                    self.smtc_optimistic_seek = None;
                }
            }
            self.optimistic_pause_until = Some(now + std::time::Duration::from_millis(600));
            self.post_resume_sync_until = None;
            if was_playing {
                self.lyrics_view.reset_on_pause_resume();
            }
            if backend == PlaybackBackend::AppleMusicNative {
                am_agent::notify_optimistic_pause();
            }
            self.sync_smtc_publisher(true);
        } else if effective_act.eq_ignore_ascii_case("play")
            || effective_act.eq_ignore_ascii_case("stop")
        {
            self.optimistic_pause_until = None;
            if effective_act.eq_ignore_ascii_case("play") && self.smtc.status != "Playing" {
                self.post_resume_sync_until =
                    Some(Instant::now() + std::time::Duration::from_millis(2500));
                self.lyrics_view.reset_on_pause_resume();
            } else if effective_act.eq_ignore_ascii_case("stop") {
                self.post_resume_sync_until = None;
            }
            if backend == PlaybackBackend::AppleMusicNative {
                am_agent::clear_optimistic_pause();
            }
        }
        if backend == PlaybackBackend::NetEase
            && self.listen_together.in_room
            && !self
                .smtc
                .adam_id
                .as_deref()
                .unwrap_or_default()
                .starts_with(am_import::AM_PENDING_ID_PREFIX)
        {
            if is_next || is_prev {
                // Defer broadcast until `native_player` transitions so we send the REAL new songId via `GOTO`!
                self.listen_together.pending_local_track_broadcast = true;
                self.listen_together.last_local_cmd_at = Instant::now();
            } else {
                self.report_listen_together_local_control(effective_act, seek_sec);
            }
        }
        if self.wake_hwnd == 0
            && !(backend == PlaybackBackend::AppleMusicNative && am_agent::is_agent_active())
            && !native_player::is_active()
            && !web_am_player::is_active()
            && !spotify_player::is_active()
        {
            return;
        }
        let act = effective_act.to_string();
        let dispatch_seq = self
            .control_dispatch_seq
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel)
            + 1;
        let dispatch_seq_arc = self.control_dispatch_seq.clone();
        let coalesce_nav_or_seek = is_next || is_prev || act.eq_ignore_ascii_case("seek");
        let is_seek_cmd = act.eq_ignore_ascii_case("seek");
        let suppress_native_nav_snapshot = backend.uses_native_stream_player() && (is_next || is_prev);
        let builtin = self.settings.use_builtin_service;
        let sp_tok = non_empty_opt(&self.settings.spotify_token);
        let tx = self.tx.clone();
        let hwnd = self.wake_hwnd;
        self.rt.spawn(async move {
            if is_seek_cmd
                && dispatch_seq_arc.load(std::sync::atomic::Ordering::Acquire) != dispatch_seq
            {
                return;
            }
            let act_for_log = act.clone();
            let tx_inner = tx.clone();
            let timed = tokio::time::timeout(std::time::Duration::from_secs(12), async move {
                let res = backends::backend_for(backend)
                    .control_transport(backends::TransportControlRequest {
                        action: act,
                        seek_sec,
                        spotify_token: sp_tok,
                        am_builtin_enabled: builtin,
                    })
                    .await;
                if backend == PlaybackBackend::Spotify {
                    let _ = tx_inner.send(AsyncMsg::SpotifyStatusUpdated(
                        spotify_player::get_status(),
                    ));
                }
                res
            })
            .await;
            match timed {
                Err(_elapsed) => {
                    crate::logger::error(
                        "playback",
                        &format!(
                            "control_player timed out after 12s (backend={:?}, action={})",
                            backend, act_for_log
                        ),
                    );
                    let _ = tx.send(AsyncMsg::BannerError(
                        "播放控制超时，已自动恢复界面，请在设置查看日志".to_string(),
                    ));
                }
                Ok(Ok(st)) if suppress_native_nav_snapshot => {
                    // If backend returned idle/inactive state, clear `playback_loading` immediately
                    // so the buffering spinner NEVER sticks for 14s!
                    if !st.active && st.title.trim().is_empty() {
                        let _ = tx.send(AsyncMsg::ClearPlaybackLoading);
                    }
                }
                Ok(Ok(st)) => {
                    if !coalesce_nav_or_seek
                        || dispatch_seq_arc.load(std::sync::atomic::Ordering::Acquire)
                            == dispatch_seq
                    {
                        let _ = tx.send(AsyncMsg::PlaybackUpdated(st));
                    }
                }
                Ok(Err(e)) => {
                    if backend == PlaybackBackend::ExternalSmtc || is_seek_cmd {
                        let refresh = tokio::task::spawn_blocking(unified_playback_snapshot)
                            .await
                            .ok();
                        let _ = tx.send(AsyncMsg::PlaybackControlRejected { error: e, refresh });
                    } else {
                        let _ = tx.send(AsyncMsg::BannerError(e));
                    }
                }
            }
            Self::post_ui_wake(hwnd);
        });
    }

    pub(in crate::app_ui) fn save_audio_prefs_async(&mut self, prefs: AudioPrefs) {
        self.audio_prefs = prefs.clone();
        self.smtc_catalog_cache.clear();
        self.enriched_adam_ids.retain(|k| !k.starts_with("smtc:"));
        let tx = self.tx.clone();
        let hwnd = self.wake_hwnd;
        self.rt.spawn(async move {
            match tokio::task::spawn_blocking(move || am_agent::set_audio_prefs(prefs)).await {
                Ok(Ok(saved)) => {
                    let _ = tx.send(AsyncMsg::AudioPrefsLoaded(saved));
                    let snap = tokio::task::spawn_blocking(unified_playback_snapshot)
                        .await
                        .unwrap_or_default();
                    let _ = tx.send(AsyncMsg::PlaybackUpdated(snap));
                }
                Ok(Err(e)) => {
                    let _ = tx.send(AsyncMsg::BannerError(e));
                }
                _ => {}
            }
            Self::post_ui_wake(hwnd);
        });
    }

    pub(in crate::app_ui) fn apply_binaural_async(&self, cfg: BinauralConfig) {
        let tx = self.tx.clone();
        let hwnd = self.wake_hwnd;
        self.rt.spawn(async move {
            match tokio::task::spawn_blocking(move || binaural_dsp::apply_binaural_config(cfg))
                .await
            {
                Ok(Ok(st)) => {
                    let _ = tx.send(AsyncMsg::BinauralUpdated(st));
                    if let Ok(Ok(devs)) =
                        tokio::task::spawn_blocking(audio_viz::list_output_devices).await
                    {
                        let _ = tx.send(AsyncMsg::DevicesLoaded(devs));
                    }
                }
                Ok(Err(e)) => {
                    let _ = tx.send(AsyncMsg::BannerError(e));
                }
                _ => {}
            }
            Self::post_ui_wake(hwnd);
        });
    }

    pub(in crate::app_ui) fn add_to_library_async(&self, kind: String, id: String) {
        let Some(utok) = non_empty_opt(&self.settings.user_token) else {
            let _ = self
                .tx
                .send(AsyncMsg::BannerError("请先在「设置」中配置 Media-User-Token".to_string()));
            Self::post_ui_wake(self.wake_hwnd);
            return;
        };
        let sf = self.settings.storefront.clone();
        let tx = self.tx.clone();
        let hwnd = self.wake_hwnd;
        self.rt.spawn(async move {
            match am_api::add_to_library(&kind, &id, Some(utok), Some(sf)).await {
                Ok(()) => {
                    let _ = tx.send(AsyncMsg::BannerNotice("已添加到资料库".to_string()));
                }
                Err(e) => {
                    let _ = tx.send(AsyncMsg::BannerError(e));
                }
            }
            Self::post_ui_wake(hwnd);
        });
    }

    /// Scoped drag-drop audio handler (`WM_DROPFILES`):
    /// - In `PlaybackBackend::AppleMusicNative` / `AppleMusicWeb`: stages local audio files for
    ///   AM Library upload (`am_staging` + pending sync ledger).
    /// - In `PlaybackBackend::Local` (or any non-AM backend): plays dropped audio files immediately
    ///   via `local_media::tracks_from_local_file_paths` and NEVER hijacks into AM Library upload!
    pub fn handle_dropped_audio_files(&mut self, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }
        let (dirs, files): (Vec<PathBuf>, Vec<PathBuf>) =
            paths.into_iter().partition(|p| p.is_dir());

        if self.route == PageRoute::LocalMusic {
            let mut added_dirs = 0usize;
            for dir in dirs {
                let path_str = dir.to_string_lossy().trim().to_string();
                if path_str.is_empty() {
                    continue;
                }
                let id = local_media::make_source_id(LocalSourceKind::LocalFolder, &path_str);
                if self.settings.local_sources.iter().any(|s| s.id == id) {
                    continue;
                }
                let name = dir
                    .file_name()
                    .and_then(|n| n.to_str())
                    .filter(|s| !s.trim().is_empty())
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| path_str.clone());
                self.settings.local_sources.push(LocalNasSource {
                    id,
                    name,
                    kind: LocalSourceKind::LocalFolder,
                    path_or_url: path_str,
                    username: String::new(),
                    password: String::new(),
                    enabled: true,
                    recursive: true,
                });
                added_dirs += 1;
            }
            if added_dirs > 0 {
                sync_backend_runtime_globals(&self.settings);
                self.save_settings();
                self.local_lib_rev = self.local_lib_rev.wrapping_add(1);
                self.sync_local_library_watcher_and_lyrics_index();
                self.scan_local_library(true);
                self.set_banner(
                    format!("已添加 {added_dirs} 个本地音乐文件夹，正在扫描曲库..."),
                    false,
                );
            }
            if !files.is_empty() {
                let tx = self.tx.clone();
                let hwnd = self.wake_hwnd;
                self.rt.spawn(async move {
                    let tracks = tokio::task::spawn_blocking(move || {
                        local_media::tracks_from_local_file_paths(&files)
                    })
                    .await
                    .unwrap_or_default();
                    let _ = tx.send(AsyncMsg::LocalAudioTracksResolved {
                        tracks,
                        from_drop: true,
                    });
                    Self::post_ui_wake(hwnd);
                });
            }
            return;
        }

        // Non-LocalMusic routes: ignore directories safely and preserve existing audio-file drop behavior.
        if files.is_empty() {
            return;
        }
        if self.settings.playback_backend.is_apple_music() {
            self.upload_local_audio_files_to_am_library(files);
            return;
        }
        let tx = self.tx.clone();
        let hwnd = self.wake_hwnd;
        self.rt.spawn(async move {
            let tracks = tokio::task::spawn_blocking(move || {
                local_media::tracks_from_local_file_paths(&files)
            })
            .await
            .unwrap_or_default();
            let _ = tx.send(AsyncMsg::LocalAudioTracksResolved {
                tracks,
                from_drop: true,
            });
            Self::post_ui_wake(hwnd);
        });
    }

    pub fn find_pending_entry_key_for_track(&self, track: &AgentTrackInput) -> Option<String> {
        if let Some(key) = am_import::pending_entry_key_from_track(track) {
            if self.am_pending_sync.iter().any(|e| e.id == key) {
                return Some(key);
            }
        }
        let by_id = self
            .am_pending_sync
            .iter()
            .find(|e| {
                e.status != am_import::AmSyncVerifyStatus::VerifiedSynced
                    && (!e.source_track_id.is_empty() && e.source_track_id == track.id)
            })
            .map(|e| e.id.clone());
        if by_id.is_some() {
            return by_id;
        }
        if track.audio_traits.iter().any(|t| t == "am-pending-sync") {
            let key = am_import::make_pending_entry_key(&track.artist_name, &track.name);
            if self.am_pending_sync.iter().any(|e| e.id == key) {
                return Some(key);
            }
        }
        None
    }

    pub(in crate::app_ui) fn import_track_to_am_library_async(
        &mut self,
        track: AgentTrackInput,
        target_playlist: Option<(String, String)>,
    ) {
        let ne_acc = netease_api::inspect_ne_track_access(&track);
        let title_lbl = track.name.clone();
        let initial_banner = if ne_acc.is_netease && ne_acc.play == netease_api::NePlayAccess::Unavailable {
            format!("「{title_lbl}」在网易云暂无版权，正在尝试其他音源下载转码并导入 Apple Music 资料库...")
        } else if ne_acc.is_netease && ne_acc.download == netease_api::NeDownloadAccess::Restricted {
            format!("「{title_lbl}」受网易云会员/下载限制，正在校验完整流或回退其他音源转码导入...")
        } else if let Some((_, ref pname)) = target_playlist {
            format!("正在下载「{title_lbl}」并转码导入 Apple Music 资料库与歌单「{pname}」...")
        } else {
            format!("正在下载「{title_lbl}」并转码（FLAC→ALAC）导入 Apple Music 资料库...")
        };
        self.set_banner(initial_banner, false);

        let import_cfg = am_import::AmImportConfig {
            netease_cookie: non_empty_opt(&self.settings.netease_cookie),
            netease_quality: self.settings.netease_quality,
            qq_cookie: non_empty_opt(&self.settings.qq_cookie),
            qq_quality: self.settings.qq_quality,
            library_location_hint: self.audio_prefs.library_location_url.clone(),
            allow_other_streams: true,
        };
        let utok = non_empty_opt(&self.settings.user_token);
        let sf = self.settings.storefront.clone();
        let tx = self.tx.clone();
        let hwnd = self.wake_hwnd;

        self.rt.spawn(async move {
            // Entry points #1 (single upload) & #2 (add-to-playlist): check if the exact edition
            // already exists in Apple Music Cloud Library to avoid redundant download & duplicates!
            if let Some(ref tok) = utok {
                let empty_ex = HashSet::new();
                if let Ok(Some(existing_hit)) = am_api::search_library_song_checked(
                    tok,
                    &sf,
                    &track.name,
                    &track.artist_name,
                    track.duration_sec,
                    &empty_ex,
                )
                .await
                {
                    if let Some((ref pid, ref pname)) = target_playlist {
                        if !am_import::is_virtual_playlist_id(pid) {
                            let already_in_pl = am_api::fetch_library_playlist_track_ids(tok, &sf, pid)
                                .await
                                .map(|ids| ids.contains(&existing_hit.library_id))
                                .unwrap_or(false);
                            if already_in_pl {
                                let _ = tx.send(AsyncMsg::AmPlaylistTracksMutated {
                                    playlist_id: pid.clone(),
                                    notice: format!(
                                        "「{}」已在 Apple Music 歌单「{pname}」中",
                                        track.name
                                    ),
                                });
                                Self::post_ui_wake(hwnd);
                                return;
                            }
                            match am_api::add_tracks_to_library_playlist(
                                pid,
                                &[existing_hit.library_id],
                                Some(tok.clone()),
                                Some(sf.clone()),
                            )
                            .await
                            {
                                Ok(()) => {
                                    let _ = tx.send(AsyncMsg::AmPlaylistTracksMutated {
                                        playlist_id: pid.clone(),
                                        notice: format!(
                                            "「{}」已在 Apple Music 资料库中，已直接添加到歌单「{pname}」",
                                            track.name
                                        ),
                                    });
                                    Self::post_ui_wake(hwnd);
                                    return;
                                }
                                Err(e) => {
                                    let _ = tx.send(AsyncMsg::BannerError(format!(
                                        "添加到 Apple Music 歌单「{pname}」失败：{e}"
                                    )));
                                    Self::post_ui_wake(hwnd);
                                    return;
                                }
                            }
                        }
                    } else {
                        let _ = tx.send(AsyncMsg::BannerNotice(format!(
                            "「{}」已在 Apple Music 云端资料库中，无需重复上传",
                            track.name
                        )));
                        Self::post_ui_wake(hwnd);
                        return;
                    }
                }
            }

            let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            match am_import::download_convert_and_import_track_to_am_library(&track, &import_cfg, cancel)
                .await
            {
                Ok(res) => {
                    let fmt_note = if res.converted_ncm && res.converted_alac {
                        "NCM解密→FLAC→ALAC (.m4a)".to_string()
                    } else if res.converted_alac {
                        "FLAC→ALAC (.m4a)".to_string()
                    } else {
                        res.output_format.clone()
                    };
                    let mut target_pls = Vec::new();
                    if let Some((ref pid, ref pname)) = target_playlist {
                        target_pls.push((pid.clone(), pname.clone()));
                    }
                    let final_title = if res.title.trim().is_empty() {
                        track.name.clone()
                    } else {
                        res.title.clone()
                    };
                    let final_artist = if res.artist.trim().is_empty() {
                        track.artist_name.clone()
                    } else {
                        res.artist.clone()
                    };
                    let entry = am_import::AmPendingSyncEntry {
                        id: am_import::make_pending_entry_key(&final_artist, &final_title),
                        title: final_title,
                        artist: final_artist,
                        album: if !res.album.trim().is_empty() {
                            res.album.clone()
                        } else {
                            track.album_name.clone()
                        },
                        duration_sec: if res.duration_sec > 0.5 {
                            res.duration_sec
                        } else {
                            track.duration_sec
                        },
                        artwork_url: res.artwork_url.clone().or_else(|| track.artwork_url.clone()),
                        staged_path: res.final_path.to_string_lossy().to_string(),
                        source_track_id: track.id.clone(),
                        source_platform: res.source_platform.to_string(),
                        output_format: res.output_format.clone(),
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

                    if let Some((_, pname)) = target_playlist {
                        let _ = tx.send(AsyncMsg::BannerNotice(format!(
                            "已从{}下载「{}」并转为 {} 加入混合歌单「{pname}」（点击歌单或「已下载」的同步按钮即可同步至 Apple Music）",
                            res.source_platform, track.name, fmt_note
                        )));
                    } else {
                        let _ = tx.send(AsyncMsg::BannerNotice(format!(
                            "已从{}下载「{}」并转为 {} 加入待同步资料库（前往「已下载」点击「同步资料库」即可同步至 Apple Music）",
                            res.source_platform, track.name, fmt_note
                        )));
                    }
                    Self::post_ui_wake(hwnd);
                }
                Err(err) => {
                    let prefix = match err.kind {
                        am_import::AmImportFailureKind::VipTrialOnly => {
                            format!("无法下载「{}」：{}（无法上传试听片段）", track.name, err.message)
                        }
                        am_import::AmImportFailureKind::NoCopyright => {
                            format!("无法导入「{}」：{}", track.name, err.message)
                        }
                        _ => format!("转码/导入「{}」失败：{}", track.name, err.message),
                    };
                    let _ = tx.send(AsyncMsg::BannerError(prefix));
                    Self::post_ui_wake(hwnd);
                }
            }
        });
    }

    #[inline]
    pub fn pending_am_sync_count(&self) -> usize {
        let active_ledger = self
            .am_pending_sync
            .iter()
            .filter(|e| e.status != am_import::AmSyncVerifyStatus::VerifiedSynced)
            .count();
        active_ledger.max(self.am_auto_add_pending_count)
    }

    #[inline]
    pub fn pending_sync_count_for_playlist(&self, playlist_id: &str) -> usize {
        if playlist_id.is_empty() {
            return 0;
        }
        am_import::count_pending_for_playlist(&self.am_pending_sync, playlist_id)
    }

    pub(in crate::app_ui) fn save_pending_sync_if_live(&self) {
        if self.wake_hwnd != 0 {
            PENDING_SYNC_DIRTY.store(true, std::sync::atomic::Ordering::Release);
            let gen =
                PENDING_SYNC_SAVE_GEN.fetch_add(1, std::sync::atomic::Ordering::AcqRel) + 1;
            let entries = self.am_pending_sync.clone();
            self.rt.spawn(async move {
                let _ = tokio::task::spawn_blocking(move || {
                    let Some(_guard) =
                        runtime_ctx::lock_pending_sync_disk("app_ui::save_pending_sync_async")
                    else {
                        return;
                    };
                    if PENDING_SYNC_SAVE_GEN.load(std::sync::atomic::Ordering::Acquire) == gen {
                        am_import::save_pending_sync_entries(&entries);
                        if PENDING_SYNC_SAVE_GEN.load(std::sync::atomic::Ordering::Acquire) == gen {
                            PENDING_SYNC_DIRTY.store(false, std::sync::atomic::Ordering::Release);
                        }
                    }
                })
                .await;
            });
        }
    }

    pub(in crate::app_ui) fn save_virtual_playlists_if_live(&self) {
        if self.wake_hwnd != 0 {
            VIRTUAL_PL_DIRTY.store(true, std::sync::atomic::Ordering::Release);
            let gen = VIRTUAL_PL_SAVE_GEN.fetch_add(1, std::sync::atomic::Ordering::AcqRel) + 1;
            let pls = self.am_virtual_playlists.clone();
            self.rt.spawn(async move {
                let _ = tokio::task::spawn_blocking(move || {
                    let Some(_guard) =
                        runtime_ctx::lock_virtual_pl_disk("app_ui::save_virtual_playlists_async")
                    else {
                        return;
                    };
                    if VIRTUAL_PL_SAVE_GEN.load(std::sync::atomic::Ordering::Acquire) == gen {
                        am_import::save_virtual_playlists(&pls);
                        if VIRTUAL_PL_SAVE_GEN.load(std::sync::atomic::Ordering::Acquire) == gen {
                            VIRTUAL_PL_DIRTY.store(false, std::sync::atomic::Ordering::Release);
                        }
                    }
                })
                .await;
            });
        }
    }

    /// Returns the currently displayed detail tracklist merged with any pending unsynced
    /// external/local tracks targeting this Apple Music or local virtual playlist!
    pub fn detail_tracks_with_hybrid(&self) -> Vec<AgentTrackInput> {
        let Some(ref det) = self.detail_data else {
            return Vec::new();
        };
        if self.settings.playback_backend.is_apple_music()
            && (am_import::is_virtual_playlist_id(&det.id)
                || self.pending_sync_count_for_playlist(&det.id) > 0)
        {
            am_import::merge_hybrid_tracks(&det.tracks, &self.am_pending_sync, Some(&det.id))
        } else {
            det.tracks.clone()
        }
    }

    /// Filters sidebar playlists for the context-menu "Add to playlist" submenu.
    /// For QQ Music, excludes read-only collected playlists (`badge == "收藏歌单"`) so only writable
    /// owned playlists (`"我喜欢"` / `"自建歌单"`) are shown and count toward the 8-item cap.
    pub fn filter_writable_context_playlists(
        backend: PlaybackBackend,
        playlists: Vec<MediaCardItem>,
    ) -> Vec<MediaCardItem> {
        playlists
            .into_iter()
            .filter(|pl| {
                backend != PlaybackBackend::QQMusic
                    || pl.kind == "qq-liked"
                    || pl.badge.as_deref() != Some("收藏歌单")
            })
            .take(8)
            .collect()
    }

    /// Infers the owning backend for a container kind (falls back to `fallback_backend`).
    pub fn infer_backend_for_container_kind(
        kind: &str,
        fallback_backend: PlaybackBackend,
    ) -> PlaybackBackend {
        if kind.starts_with("ne-") {
            PlaybackBackend::NetEase
        } else if kind.starts_with("qq-") {
            PlaybackBackend::QQMusic
        } else if kind.starts_with("kg-") {
            PlaybackBackend::KuGou
        } else if kind.starts_with("bili-") || kind.eq_ignore_ascii_case("hires") {
            PlaybackBackend::Bilibili
        } else if kind.starts_with("sp-") {
            PlaybackBackend::Spotify
        } else if kind.starts_with("local-")
            || kind.starts_with("webdav-")
            || kind.starts_with("subsonic-")
        {
            PlaybackBackend::Local
        } else {
            fallback_backend
        }
    }

    /// Builds a schema v1 [`playlist_export::PlaylistExportDocument`] from container detail + tracks.
    pub fn build_playlist_export_document(
        backend: PlaybackBackend,
        det: &ContainerDetailData,
        tracks: &[AgentTrackInput],
        creator_name: Option<&str>,
    ) -> playlist_export::PlaylistExportDocument {
        let effective_be = Self::infer_backend_for_container_kind(&det.kind, backend);
        let source_backend = playlist_export::backend_export_id(effective_be);
        playlist_export::PlaylistExportDocument::from_input(playlist_export::PlaylistExportInput {
            source_backend,
            id: &det.id,
            kind: &det.kind,
            title: &det.title,
            subtitle: &det.subtitle,
            description: &det.description,
            creator_name,
            artwork_url: det.artwork_url.as_deref(),
            tracks,
        })
    }

    pub(in crate::app_ui) fn spawn_save_playlist_json_dialog(&self, doc: playlist_export::PlaylistExportDocument) {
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
        let hwnd = self.wake_hwnd;
        let default_name = doc.default_filename();
        let track_count = doc.tracks.len();
        self.rt.spawn(async move {
            let picked = tokio::task::spawn_blocking(move || {
                let res = playlist_export::pick_export_json_path(hwnd, &default_name);
                restore_foreground_window_best_effort(hwnd);
                res
            })
            .await
            .ok()
            .flatten();
            FILE_DIALOG_OPEN.store(false, std::sync::atomic::Ordering::Release);
            let Some(path) = picked else {
                // Silent on user cancel
                return;
            };
            let write_path = path.clone();
            let write_res = tokio::task::spawn_blocking(move || {
                playlist_export::write_playlist_json_atomic(&write_path, &doc)
            })
            .await
            .map_err(|e| format!("导出任务异常: {e}"))
            .and_then(|r| r);
            match write_res {
                Ok(()) => {
                    let fname = path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("playlist.json");
                    let _ = tx.send(AsyncMsg::BannerNotice(format!(
                        "已导出歌单 JSON（{track_count} 首）：{fname}"
                    )));
                }
                Err(e) => {
                    let _ = tx.send(AsyncMsg::BannerError(format!("导出歌单 JSON 失败: {e}")));
                }
            }
            Self::post_ui_wake(hwnd);
        });
    }

    pub(in crate::app_ui) fn export_current_detail_json_async(&mut self) {
        let tracks = self.detail_tracks_with_hybrid();
        let Some(ref det) = self.detail_data else {
            self.set_banner("当前没有可导出的歌单内容".to_string(), false);
            return;
        };
        if tracks.is_empty() {
            self.set_banner("该歌单暂无可导出的曲目".to_string(), false);
            return;
        }
        let creator = self.detail_creator.as_ref().map(|(name, _, _)| name.as_str());
        let doc = Self::build_playlist_export_document(
            self.settings.playback_backend,
            det,
            &tracks,
            creator,
        );
        self.spawn_save_playlist_json_dialog(doc);
    }

    pub(in crate::app_ui) fn export_playlist_card_json_async(&mut self, backend: PlaybackBackend, card: MediaCardItem) {
        let effective_be = Self::infer_backend_for_container_kind(&card.kind, backend);
        let is_virtual_pl =
            card.kind == "am-virtual-playlist" || am_import::is_virtual_playlist_id(&card.id);

        // 1. Virtual Apple Music playlist: immediately available in local ledger
        if is_virtual_pl {
            let tracks = am_import::merge_hybrid_tracks(&[], &self.am_pending_sync, Some(&card.id));
            if tracks.is_empty() {
                self.set_banner("该虚拟歌单暂无可导出的曲目".to_string(), false);
                return;
            }
            let det = ContainerDetailData {
                id: card.id.clone(),
                kind: "am-virtual-playlist".to_string(),
                title: card.title.clone(),
                subtitle: card.subtitle.clone(),
                description: card.description.clone(),
                artwork_url: card.artwork_url.clone(),
                motion_video_url: None,
                tracks: Vec::new(),
                related_albums: Vec::new(),
                release_sections: Vec::new(),
            };
            let doc = Self::build_playlist_export_document(effective_be, &det, &tracks, None);
            self.spawn_save_playlist_json_dialog(doc);
            return;
        }

        // 2. Active open detail page match (zero network calls)
        if let Some(ref det) = self.detail_data {
            if det.id == card.id && (det.kind == card.kind || card.kind.is_empty()) {
                let tracks = self.detail_tracks_with_hybrid();
                if !tracks.is_empty() {
                    let creator = self.detail_creator.as_ref().map(|(name, _, _)| name.as_str());
                    let doc = Self::build_playlist_export_document(effective_be, det, &tracks, creator);
                    self.spawn_save_playlist_json_dialog(doc);
                    return;
                }
            }
        }

        // 3. In-memory detail SWR cache match (zero network calls)
        let mem_key = Self::detail_cache_key(effective_be, &card.kind, &card.id);
        if let Some((cached_arc, _)) = self.detail_mem_cache.get(&mem_key) {
            let tracks = if effective_be.is_apple_music()
                && self.pending_sync_count_for_playlist(&cached_arc.id) > 0
            {
                am_import::merge_hybrid_tracks(
                    &cached_arc.tracks,
                    &self.am_pending_sync,
                    Some(&cached_arc.id),
                )
            } else {
                cached_arc.tracks.clone()
            };
            if !tracks.is_empty() {
                let creator = self
                    .detail_mem_meta_cache
                    .get(&mem_key)
                    .and_then(|m| m.creator.as_ref().map(|(n, _, _)| n.as_str()));
                let doc =
                    Self::build_playlist_export_document(effective_be, cached_arc, &tracks, creator);
                self.spawn_save_playlist_json_dialog(doc);
                return;
            }
        }

        // 4. Schema-current disk playlist cache match (zero network calls)
        if self.playlist_cache.schema_version >= PLAYLIST_CACHE_SCHEMA_VERSION {
            if let Some(cached) = self
                .playlist_cache
                .details
                .get(&card.id)
                .filter(|c| c.kind == card.kind && !c.tracks.is_empty())
            {
                let det = cached.to_detail();
                let tracks = if effective_be.is_apple_music()
                    && self.pending_sync_count_for_playlist(&det.id) > 0
                {
                    am_import::merge_hybrid_tracks(
                        &det.tracks,
                        &self.am_pending_sync,
                        Some(&det.id),
                    )
                } else {
                    det.tracks.clone()
                };
                if !tracks.is_empty() {
                    let doc = Self::build_playlist_export_document(effective_be, &det, &tracks, None);
                    self.spawn_save_playlist_json_dialog(doc);
                    return;
                }
            }
        }

        // 5. Async fetch tracks for that backend, then open Win32 Save-As dialog and atomically write JSON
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
        self.set_banner("正在获取歌单曲目以导出 JSON...".to_string(), false);
        let sf = self.settings.storefront.clone();
        let utok = non_empty_opt(&self.settings.user_token);
        let pending_snap = if effective_be.is_apple_music() {
            self.am_pending_sync.clone()
        } else {
            Vec::new()
        };
        let tx = self.tx.clone();
        let hwnd = self.wake_hwnd;
        self.rt.spawn(async move {
            let fetched = Self::fetch_container_detail_with_meta(
                sf,
                utok,
                card.kind.clone(),
                card.id.clone(),
                card.title.clone(),
            )
            .await;
            let (det, meta) = match fetched {
                Ok(pair) => pair,
                Err(e) => {
                    FILE_DIALOG_OPEN.store(false, std::sync::atomic::Ordering::Release);
                    let _ = tx.send(AsyncMsg::BannerError(format!("获取歌单曲目失败: {e}")));
                    Self::post_ui_wake(hwnd);
                    return;
                }
            };
            let tracks = if effective_be.is_apple_music() && !pending_snap.is_empty() {
                am_import::merge_hybrid_tracks(&det.tracks, &pending_snap, Some(&det.id))
            } else {
                det.tracks.clone()
            };
            if tracks.is_empty() {
                FILE_DIALOG_OPEN.store(false, std::sync::atomic::Ordering::Release);
                let _ = tx.send(AsyncMsg::BannerError("该歌单暂无可导出的曲目".to_string()));
                Self::post_ui_wake(hwnd);
                return;
            }
            let creator = meta
                .as_ref()
                .and_then(|m| m.creator.as_ref().map(|(n, _, _)| n.as_str()));
            let doc = Self::build_playlist_export_document(effective_be, &det, &tracks, creator);
            let default_name = doc.default_filename();
            let track_count = doc.tracks.len();
            let picked = tokio::task::spawn_blocking(move || {
                let res = playlist_export::pick_export_json_path(hwnd, &default_name);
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
            let write_path = path.clone();
            let write_res = tokio::task::spawn_blocking(move || {
                playlist_export::write_playlist_json_atomic(&write_path, &doc)
            })
            .await
            .map_err(|e| format!("导出任务异常: {e}"))
            .and_then(|r| r);
            match write_res {
                Ok(()) => {
                    let fname = path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("playlist.json");
                    let _ = tx.send(AsyncMsg::BannerNotice(format!(
                        "已导出歌单 JSON（{track_count} 首）：{fname}"
                    )));
                }
                Err(e) => {
                    let _ = tx.send(AsyncMsg::BannerError(format!("导出歌单 JSON 失败: {e}")));
                }
            }
            Self::post_ui_wake(hwnd);
        });
    }

    pub(in crate::app_ui) fn abort_hover_detail_prefetch(&mut self) {
        self.hover_prefetch_candidate = None;
        if let Some((_, handle)) = self.hover_prefetch_in_flight.take() {
            handle.abort();
        }
    }

    pub(in crate::app_ui) fn maybe_dispatch_hover_detail_prefetch(&mut self) {
        if !self.settings.page_cache_enabled || self.has_active_scroll_or_drag() {
            return;
        }
        if !self.hover_card_seen_this_frame {
            self.hover_prefetch_candidate = None;
            return;
        }
        let Some((kind, id, title, since)) = self.hover_prefetch_candidate.clone() else {
            return;
        };
        if since.elapsed() < std::time::Duration::from_millis(180) {
            return;
        }
        let backend = self.settings.playback_backend;
        if !Self::is_detail_kind_compatible_with_backend(&kind, backend) {
            return;
        }
        let cache_key = Self::detail_cache_key(backend, &kind, &id);
        if let Some((_, fetched_at)) = self.detail_mem_cache.get(&cache_key) {
            if fetched_at.elapsed().as_secs() < Self::SWR_FRESH_TTL_SECS {
                return;
            }
        }
        if self
            .hover_prefetch_in_flight
            .as_ref()
            .is_some_and(|(k, _)| *k == cache_key)
        {
            return;
        }
        // Skip external network prefetch in offline unit tests (`wake_hwnd == 0`) unless local
        if self.wake_hwnd == 0
            && !kind.starts_with("local-")
            && !kind.starts_with("webdav-")
            && !kind.starts_with("subsonic-")
        {
            return;
        }
        if let Some((_, prev)) = self.hover_prefetch_in_flight.take() {
            prev.abort();
        }
        let sf = self.settings.storefront.clone();
        let utok = non_empty_opt(&self.settings.user_token);
        let tx = self.tx.clone();
        let hwnd = self.wake_hwnd;
        let req_kind = kind.clone();
        let expected_id = id.clone();
        let handle = self.rt.spawn(async move {
            let res = Self::fetch_container_detail_with_meta(sf, utok, kind, id, title).await;
            let _ = tx.send(AsyncMsg::DetailPrefetched {
                backend,
                req_kind,
                expected_id,
                res,
            });
            Self::post_ui_wake(hwnd);
        });
        self.hover_prefetch_in_flight = Some((cache_key, handle.abort_handle()));
    }

    /// Zero-clone cached detail tracks (`Arc<[AgentTrackInput]>`), merging pending Apple Music
    /// hybrid entries only when invalidated by `(id, tracks_sig, pending_sig, backend)`.
    pub fn detail_tracks_with_hybrid_arc_for(
        &self,
        det: &ContainerDetailData,
    ) -> std::sync::Arc<[AgentTrackInput]> {
        let is_virtual_pl =
            det.kind == "am-virtual-playlist" || am_import::is_virtual_playlist_id(&det.id);
        let t_sig = track_slice_o1_sig(&det.tracks, self.detail_data_rev);
        let p_sig = pending_sync_o1_sig(&self.am_pending_sync);
        let be_u8 = backend_to_u8(self.settings.playback_backend);
        let mut cache = self.cached_detail_tracks_hybrid.borrow_mut();
        if let Some((ref cid, c_tsig, c_psig, c_be)) = cache.sig {
            if cid == &det.id && c_tsig == t_sig && c_psig == p_sig && c_be == be_u8 {
                return std::sync::Arc::clone(&cache.tracks);
            }
        }
        let merged: std::sync::Arc<[AgentTrackInput]> = if self.settings.playback_backend.is_apple_music()
            && (is_virtual_pl || self.pending_sync_count_for_playlist(&det.id) > 0)
        {
            std::sync::Arc::from(am_import::merge_hybrid_tracks(
                &det.tracks,
                &self.am_pending_sync,
                Some(&det.id),
            ))
        } else {
            std::sync::Arc::from(det.tracks.as_slice())
        };
        cache.sig = Some((det.id.clone(), t_sig, p_sig, be_u8));
        cache.tracks = std::sync::Arc::clone(&merged);
        merged
    }

    pub fn detail_tracks_with_hybrid_arc(&self) -> std::sync::Arc<[AgentTrackInput]> {
        let Some(ref det) = self.detail_data else {
            return std::sync::Arc::from(Vec::<AgentTrackInput>::new());
        };
        self.detail_tracks_with_hybrid_arc_for(det)
    }

    /// Zero-clone cached detail tracks (`Arc<[AgentTrackInput]>`) sorted according to the active
    /// `self.detail_sort_mode`. Keeps `detail_tracks_with_hybrid*` in canonical order for export
    /// and cross-platform playlist transfer while keeping display and playback indices in lockstep.
    pub fn detail_tracks_sorted_arc_for(
        &self,
        det: &ContainerDetailData,
    ) -> std::sync::Arc<[AgentTrackInput]> {
        let base = self.detail_tracks_with_hybrid_arc_for(det);
        let mode = self.detail_sort_mode;
        if (mode.field == DetailSortField::Default && !mode.descending)
            || mode.field == DetailSortField::Year
            || base.len() <= 1
        {
            return base;
        }
        let t_sig = track_slice_o1_sig(&det.tracks, self.detail_data_rev);
        let p_sig = pending_sync_o1_sig(&self.am_pending_sync);
        let be_u8 = backend_to_u8(self.settings.playback_backend);
        let mut cache = self.cached_detail_tracks_sorted.borrow_mut();
        if let Some((ref cid, c_tsig, c_psig, c_be, c_mode)) = cache.sig {
            if cid == &det.id
                && c_tsig == t_sig
                && c_psig == p_sig
                && c_be == be_u8
                && c_mode == mode
            {
                return std::sync::Arc::clone(&cache.tracks);
            }
        }
        let mut sorted = base.to_vec();
        sort_detail_tracks_in_place(&mut sorted, mode);
        let arc: std::sync::Arc<[AgentTrackInput]> = std::sync::Arc::from(sorted);
        cache.sig = Some((det.id.clone(), t_sig, p_sig, be_u8, mode));
        cache.tracks = std::sync::Arc::clone(&arc);
        arc
    }

    pub fn detail_tracks_sorted(&self) -> Vec<AgentTrackInput> {
        let Some(ref det) = self.detail_data else {
            return Vec::new();
        };
        self.detail_tracks_sorted_arc_for(det).to_vec()
    }

    pub(in crate::app_ui) fn sync_detail_sort_for_container(&mut self, kind: &str, id: &str) {
        let key = format!("{kind}:{id}");
        self.detail_sort_mode = self
            .detail_sort_overrides
            .get(&key)
            .copied()
            .unwrap_or_default();
    }

    pub(in crate::app_ui) fn persist_current_detail_sort(&mut self) {
        let key = match self.detail_data.as_ref() {
            Some(d) => Some(format!("{}:{}", d.kind, d.id)),
            None => match &self.route {
                PageRoute::ContainerDetail { kind, id, .. } => Some(format!("{kind}:{id}")),
                _ => None,
            },
        };
        if let Some(k) = key {
            if self.detail_sort_mode == DetailSortMode::default() {
                self.detail_sort_overrides.remove(&k);
            } else {
                if self.detail_sort_overrides.len() >= 64
                    && !self.detail_sort_overrides.contains_key(&k)
                {
                    if let Some(first_k) = self.detail_sort_overrides.keys().next().cloned() {
                        self.detail_sort_overrides.remove(&first_k);
                    }
                }
                self.detail_sort_overrides.insert(k, self.detail_sort_mode);
            }
        }
    }

    /// Zero-clone cached Library -> Songs slice (`Arc<[AgentTrackInput]>`), eliminating O(N)
    /// per-frame deep clones on 10k–20k+ song libraries!
    pub fn lib_songs_with_hybrid_arc(&self) -> std::sync::Arc<[AgentTrackInput]> {
        let t_sig = track_slice_o1_sig(&self.lib_songs, self.lib_songs_rev);
        let p_sig = pending_sync_o1_sig(&self.am_pending_sync);
        let be_u8 = backend_to_u8(self.settings.playback_backend);
        let mut cache = self.cached_lib_songs_hybrid.borrow_mut();
        if cache.sig == Some((t_sig, p_sig, be_u8)) {
            return std::sync::Arc::clone(&cache.tracks);
        }
        let merged: std::sync::Arc<[AgentTrackInput]> =
            if self.settings.playback_backend.is_apple_music() && !self.am_pending_sync.is_empty() {
                std::sync::Arc::from(am_import::merge_hybrid_tracks(
                    &self.lib_songs,
                    &self.am_pending_sync,
                    None,
                ))
            } else {
                std::sync::Arc::from(self.lib_songs.as_slice())
            };
        cache.sig = Some((t_sig, p_sig, be_u8));
        cache.tracks = std::sync::Arc::clone(&merged);
        merged
    }

    /// Returns Library -> Songs merged with any pending unsynced external/local library tracks.
    pub fn lib_songs_with_hybrid(&self) -> Vec<AgentTrackInput> {
        self.lib_songs_with_hybrid_arc().to_vec()
    }

    pub fn refresh_am_auto_add_pending_count_async(&self) {
        if self.wake_hwnd == 0 {
            return;
        }
        let lib_hint = self.audio_prefs.library_location_url.clone();
        let tx = self.tx.clone();
        let hwnd = self.wake_hwnd;
        self.rt.spawn(async move {
            let cnt = tokio::task::spawn_blocking(move || {
                am_import::list_staged_am_auto_add_files(lib_hint.as_deref()).len()
            })
            .await
            .unwrap_or(0);
            let _ = tx.send(AsyncMsg::AmAutoAddPendingCountUpdated(cnt));
            Self::post_ui_wake(hwnd);
        });
    }

    /// Directly converts & stages one or more local audio files (`.flac`, `.ncm`, `.mp3`, `.m4a`, `.wav`, `.aiff`)
    /// into AM-Light's own `am_staging` directory + pending Apple Music Library ledger without disrupting
    /// playback or popping up Apple Music. Runs pre-upload cloud existence check when `user_token` is configured!
    pub fn upload_local_audio_files_to_am_library(&mut self, paths: Vec<PathBuf>) {
        let supported: Vec<PathBuf> = paths
            .into_iter()
            .filter(|p| p.is_file() && am_import::is_supported_local_audio_path(p))
            .collect();
        if supported.is_empty() {
            self.set_banner(
                "未检测到受支持的本地音频文件（支持 FLAC / NCM / MP3 / M4A / WAV / AIFF）"
                    .to_string(),
                true,
            );
            return;
        }
        if self.local_am_upload_running {
            self.set_banner("已有本地音频上传任务正在进行，请稍候...".to_string(), false);
            return;
        }
        self.local_am_upload_running = true;
        let total = supported.len();
        self.set_banner(
            if total == 1 {
                let name = supported[0]
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("本地音频");
                format!("正在转换并加入待同步资料库：「{name}」（FLAC 自动无损转 ALAC）...")
            } else {
                format!("正在转换并加入待同步资料库：{total} 首本地音频（FLAC 自动无损转 ALAC）...")
            },
            false,
        );

        let lib_hint = self.audio_prefs.library_location_url.clone();
        let utok = non_empty_opt(&self.settings.user_token);
        let sf = self.settings.storefront.clone();
        let tx = self.tx.clone();
        let hwnd = self.wake_hwnd;

        self.rt.spawn(async move {
            // Entry point #3 pre-upload cloud library check: fetch snapshot ONCE before converting batch!
            let cloud_snapshot = if let Some(ref tok) = utok {
                am_api::fetch_library_songs_snapshot(tok, &sf)
                    .await
                    .unwrap_or_default()
            } else {
                Vec::new()
            };

            let lib_hint_blk = lib_hint.clone();
            let tx_item = tx.clone();
            let batch_res = tokio::task::spawn_blocking(move || {
                let mut ok_count = 0usize;
                let mut fail_count = 0usize;
                let mut alac_count = 0usize;
                let mut skipped_existing_count = 0usize;
                let mut first_title = String::new();
                let mut first_err: Option<String> = None;
                let empty_ex = HashSet::new();

                for p in &supported {
                    // Check embedded tags + duration against iCloud snapshot before transcoding!
                    if !cloud_snapshot.is_empty() {
                        let meta = local_media::read_local_audio_metadata(p);
                        if !meta.title.trim().is_empty()
                            && am_api::match_library_song_in_snapshot(
                                &cloud_snapshot,
                                &meta.title,
                                &meta.artist,
                                meta.duration_sec,
                                &empty_ex,
                            )
                            .is_some()
                        {
                            skipped_existing_count += 1;
                            continue;
                        }
                    }

                    match am_import::import_local_audio_file_to_am_library(p, lib_hint_blk.as_deref())
                    {
                        Ok(res) => {
                            ok_count += 1;
                            if res.converted_alac {
                                alac_count += 1;
                            }
                            if first_title.is_empty() {
                                first_title = res.title.clone();
                            }
                            let key = am_import::make_pending_entry_key(&res.artist, &res.title);
                            let staged_str = res.final_path.to_string_lossy().to_string();
                            let entry = am_import::AmPendingSyncEntry {
                                id: key.clone(),
                                title: res.title.clone(),
                                artist: res.artist.clone(),
                                album: res.album.clone(),
                                duration_sec: res.duration_sec,
                                artwork_url: res.artwork_url.clone(),
                                staged_path: staged_str,
                                source_track_id: format!("{}{key}", am_import::AM_PENDING_ID_PREFIX),
                                source_platform: res.source_platform.to_string(),
                                output_format: res.output_format.clone(),
                                target_playlists: Vec::new(),
                                linked_playlist_ids: Vec::new(),
                                auto_add_filename: String::new(),
                                pre_sync_existing_ids: Vec::new(),
                                last_error: String::new(),
                                added_at_unix: current_unix_sec(),
                                status: am_import::AmSyncVerifyStatus::PendingLocal,
                                synced_lib_id: None,
                            };
                            let _ = tx_item.send(AsyncMsg::AmPendingSyncUpserted(entry));
                        }
                        Err(e) => {
                            fail_count += 1;
                            if first_err.is_none() {
                                first_err = Some(e.message);
                            }
                        }
                    }
                }
                (
                    ok_count,
                    fail_count,
                    alac_count,
                    skipped_existing_count,
                    first_title,
                    first_err,
                )
            })
            .await;

            let Ok((
                ok_count,
                fail_count,
                alac_count,
                skipped_existing_count,
                first_title,
                first_err,
            )) = batch_res
            else {
                let _ = tx.send(AsyncMsg::LocalAmUploadDone {
                    ok_count: 0,
                    fail_count: total,
                    alac_count: 0,
                    skipped_existing_count: 0,
                    first_title: String::new(),
                    err_summary: Some("本地音频转码任务异常中止".to_string()),
                });
                Self::post_ui_wake(hwnd);
                return;
            };

            let _ = tx.send(AsyncMsg::LocalAmUploadDone {
                ok_count,
                fail_count,
                alac_count,
                skipped_existing_count,
                first_title,
                err_summary: first_err,
            });
            Self::post_ui_wake(hwnd);
        });
    }

    pub fn sync_am_library_and_verify_async(&mut self, playlist_id: Option<String>) {
        self.sync_am_library_and_verify_async_scoped(playlist_id, None);
    }

    /// Hardened two-layer Apple Music library sync & verification pipeline:
    /// 1. Snapshots `pre_sync_existing_ids` via `fetch_library_songs_snapshot` BEFORE handoff.
    /// 2. Atomically copies staged files from `am_staging` into `Automatically Add to Apple Music`.
    /// 3. Launches Apple Music silently only when not already running (NEVER calls `ActivateForFile`).
    /// 4. Hoists `downloads::list_downloads()` ONCE per round, detects `LocalIngestState::RejectedNotAdded`,
    ///    distinguishes `AuthExpired` vs `RateLimited` backoff, deduplicates playlist writes via
    ///    `fetch_library_playlist_track_ids`, and tracks per-playlist `linked_playlist_ids` — NEVER
    ///    marking `VerifiedSynced` or deleting `am_staging` files until ALL cloud playlists link!
    pub fn sync_am_library_and_verify_async_scoped(
        &mut self,
        playlist_id: Option<String>,
        single_entry_id: Option<String>,
    ) {
        if self.am_sync_running {
            self.set_banner("正在同步并验证 Apple Music 资料库，可点击「取消同步」中止".to_string(), false);
            return;
        }
        // Strict single-song mutual exclusion before waking Apple Music!
        if self.smtc.status == "Playing" {
            self.control_player("pause", None);
        }

        let mut targets: Vec<am_import::AmPendingSyncEntry> = self
            .am_pending_sync
            .iter()
            .filter(|e| {
                if e.status == am_import::AmSyncVerifyStatus::VerifiedSynced {
                    return false;
                }
                if let Some(ref only_id) = single_entry_id {
                    return e.id == *only_id;
                }
                playlist_id
                    .as_deref()
                    .is_none_or(|pid| e.targets_unlinked_playlist(pid))
            })
            .cloned()
            .collect();

        for ent in &mut self.am_pending_sync {
            if targets.iter().any(|t| t.id == ent.id) {
                ent.status = am_import::AmSyncVerifyStatus::Syncing;
                ent.last_error.clear();
            }
        }
        self.am_sync_running = true;
        self.am_sync_status_text = Some("正在准备同步 Apple Music 资料库...".to_string());
        self.am_sync_last_report = None;
        self.set_banner("正在准备同步并验证 Apple Music 资料库...".to_string(), false);

        if self.wake_hwnd == 0 {
            return;
        }

        let cancel_flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let cancel_bg = std::sync::Arc::clone(&cancel_flag);
        let lib_hint = self.audio_prefs.library_location_url.clone();
        let utok = non_empty_opt(&self.settings.user_token);
        let sf = self.settings.storefront.clone();
        let tx = self.tx.clone();
        let hwnd = self.wake_hwnd;

        let handle = self.rt.spawn(async move {
            let is_cancelled = || cancel_bg.load(std::sync::atomic::Ordering::Acquire);

            // Pick up any untracked files already sitting in `Automatically Add` during full-library sync
            if playlist_id.is_none() && single_entry_id.is_none() {
                let lib_hint_scan = lib_hint.clone();
                let disk_files = tokio::task::spawn_blocking(move || {
                    am_import::list_staged_am_auto_add_files(lib_hint_scan.as_deref())
                })
                .await
                .unwrap_or_default();
                for df in disk_files {
                    let df_str = df.to_string_lossy().to_string();
                    let df_name = df
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or_default()
                        .to_string();
                    let already = targets.iter().any(|t| {
                        t.staged_path.eq_ignore_ascii_case(&df_str)
                            || (!t.auto_add_filename.is_empty()
                                && t.auto_add_filename.eq_ignore_ascii_case(&df_name))
                    });
                    if !already {
                        let meta = local_media::read_local_audio_metadata(&df);
                        let (fallback_artist, fallback_title) =
                            am_import::infer_artist_title_from_filename(&df);
                        let title = if !meta.title.trim().is_empty() {
                            meta.title
                        } else {
                            fallback_title
                        };
                        let artist = if !meta.artist.trim().is_empty() {
                            meta.artist
                        } else {
                            fallback_artist
                        };
                        let key = am_import::make_pending_entry_key(&artist, &title);
                        if !targets.iter().any(|t| t.id == key) {
                            let ext = df
                                .extension()
                                .and_then(|e| e.to_str())
                                .unwrap_or("m4a")
                                .to_ascii_uppercase();
                            let entry = am_import::AmPendingSyncEntry {
                                id: key.clone(),
                                title,
                                artist,
                                album: meta.album,
                                duration_sec: meta.duration_sec,
                                artwork_url: meta.artwork_url,
                                staged_path: df_str,
                                source_track_id: format!("{}{key}", am_import::AM_PENDING_ID_PREFIX),
                                source_platform: "本地文件".to_string(),
                                output_format: ext,
                                target_playlists: Vec::new(),
                                linked_playlist_ids: Vec::new(),
                                auto_add_filename: df_name,
                                pre_sync_existing_ids: Vec::new(),
                                last_error: String::new(),
                                added_at_unix: current_unix_sec(),
                                status: am_import::AmSyncVerifyStatus::Syncing,
                                synced_lib_id: None,
                            };
                            let _ = tx.send(AsyncMsg::AmPendingSyncUpserted(entry.clone()));
                            targets.push(entry);
                        }
                    }
                }
            }

            if is_cancelled() {
                return;
            }

            // Phase 0: Snapshot existing cloud library IDs BEFORE handing files to `Automatically Add`
            // so pre-existing tracks are never confused for newly uploaded editions!
            let mut pre_sync_ids: HashSet<String> = HashSet::new();
            let mut pre_existing_matches: HashMap<String, String> = HashMap::new();
            if let Some(ref tok) = utok {
                let _ = tx.send(AsyncMsg::AmSyncVerifyProgress {
                    status_text: "正在拉取云端资料库基线快照（1/3）...".to_string(),
                });
                Self::post_ui_wake(hwnd);
                match am_api::fetch_library_songs_snapshot(tok, &sf).await {
                    Ok(snap) => {
                        let empty_ex = HashSet::new();
                        for m in &snap {
                            pre_sync_ids.insert(m.library_id.clone());
                        }
                        for ent in &targets {
                            if let Some(m) = am_api::match_library_song_in_snapshot(
                                &snap,
                                &ent.title,
                                &ent.artist,
                                ent.duration_sec,
                                &empty_ex,
                            ) {
                                pre_existing_matches.insert(ent.id.clone(), m.library_id.clone());
                            }
                        }
                    }
                    Err(am_api::LibraryCheckError::AuthExpired) => {
                        let err_msg = "云端验证失败：Media-User-Token 已过期，请前往设置重新绑定".to_string();
                        for ent in &targets {
                            let _ = tx.send(AsyncMsg::AmSyncEntryStatusUpdated {
                                entry_id: ent.id.clone(),
                                status: am_import::AmSyncVerifyStatus::VerifyFailed(err_msg.clone()),
                                synced_lib_id: None,
                                linked_playlist_ids: Vec::new(),
                                auto_add_filename: None,
                                last_error: Some(err_msg.clone()),
                            });
                        }
                        let _ = tx.send(AsyncMsg::AmSyncVerifyFinished {
                            verified_count: 0,
                            local_only_count: 0,
                            failed_count: targets.len(),
                            playlist_linked_count: 0,
                            playlist_id,
                            affected_playlist_ids: Vec::new(),
                            summary: format!("✗ {err_msg}"),
                            is_err: true,
                        });
                        Self::post_ui_wake(hwnd);
                        return;
                    }
                    Err(am_api::LibraryCheckError::RateLimited) => {
                        tokio::time::sleep(std::time::Duration::from_secs(4)).await;
                    }
                    Err(am_api::LibraryCheckError::Transient(_)) => {}
                }
            }

            if is_cancelled() {
                return;
            }

            if targets.is_empty() {
                let wake_res = tokio::task::spawn_blocking(am_import::launch_apple_music_app_for_sync)
                    .await
                    .map_err(|e| format!("唤起 Apple Music 任务异常: {e}"))
                    .and_then(|r| r);
                let (summary, is_err) = match wake_res {
                    Ok(()) => (
                        "已唤起 Apple Music 客户端（当前没有待同步的本地/外源曲目）".to_string(),
                        false,
                    ),
                    Err(e) => (format!("✗ 无法唤起 Apple Music：{e}"), true),
                };
                let _ = tx.send(AsyncMsg::AmSyncVerifyFinished {
                    verified_count: 0,
                    local_only_count: 0,
                    failed_count: 0,
                    playlist_linked_count: 0,
                    playlist_id,
                    affected_playlist_ids: Vec::new(),
                    summary,
                    is_err,
                });
                Self::post_ui_wake(hwnd);
                return;
            }

            // Phase 1: Copy staged files from AM-Light's `am_staging` into `Automatically Add`
            // ONLY for entries not already matched in cloud library, then launch Apple Music silently
            // (NEVER call `ActivateForFile("open")` on files in `Automatically Add`!).
            let mut need_copy_targets: Vec<am_import::AmPendingSyncEntry> = targets
                .iter()
                .filter(|e| e.synced_lib_id.is_none() && !pre_existing_matches.contains_key(&e.id))
                .cloned()
                .collect();
            if !need_copy_targets.is_empty() {
                let hint_cp = lib_hint.clone();
                let copy_res = tokio::task::spawn_blocking(move || {
                    let outcomes =
                        am_import::copy_staged_files_to_am_auto_add(&mut need_copy_targets, hint_cp.as_deref())?;
                    Ok::<_, String>((need_copy_targets, outcomes))
                })
                .await
                .map_err(|e| format!("投递自动导入目录任务异常: {e}"))
                .and_then(|r| r);

                match copy_res {
                    Ok((updated_slice, outcomes)) => {
                        for upd in updated_slice {
                            if let Some(t) = targets.iter_mut().find(|x| x.id == upd.id) {
                                t.auto_add_filename = upd.auto_add_filename.clone();
                            }
                        }
                        for oc in outcomes {
                            let _ = tx.send(AsyncMsg::AmSyncEntryStatusUpdated {
                                entry_id: oc.entry_id,
                                status: am_import::AmSyncVerifyStatus::Syncing,
                                synced_lib_id: None,
                                linked_playlist_ids: Vec::new(),
                                auto_add_filename: Some(oc.auto_add_filename),
                                last_error: None,
                            });
                        }
                    }
                    Err(e) => {
                        let _ = tx.send(AsyncMsg::AmSyncVerifyProgress {
                            status_text: format!("写入自动导入目录遇到提示：{e}，继续验证已入库状态..."),
                        });
                    }
                }
                Self::post_ui_wake(hwnd);
            }

            if is_cancelled() {
                return;
            }

            let wake_res = tokio::task::spawn_blocking(am_import::launch_apple_music_app_for_sync)
                .await
                .map_err(|e| format!("唤起 Apple Music 任务异常: {e}"))
                .and_then(|r| r);
            if let Err(e) = wake_res {
                for ent in &targets {
                    let _ = tx.send(AsyncMsg::AmSyncEntryStatusUpdated {
                        entry_id: ent.id.clone(),
                        status: am_import::AmSyncVerifyStatus::VerifyFailed(e.clone()),
                        synced_lib_id: None,
                        linked_playlist_ids: Vec::new(),
                        auto_add_filename: None,
                        last_error: Some(e.clone()),
                    });
                }
                let _ = tx.send(AsyncMsg::AmSyncVerifyFinished {
                    verified_count: 0,
                    local_only_count: 0,
                    failed_count: targets.len(),
                    playlist_linked_count: 0,
                    playlist_id,
                    affected_playlist_ids: Vec::new(),
                    summary: format!("✗ 无法唤起 Apple Music：{e}"),
                    is_err: true,
                });
                Self::post_ui_wake(hwnd);
                return;
            }

            let total_n = targets.len();
            let _ = tx.send(AsyncMsg::AmSyncVerifyProgress {
                status_text: format!("Apple Music 自动导入已触发，正在验证 {total_n} 首曲目入库与云端同步（2/3）..."),
            });
            Self::post_ui_wake(hwnd);

            // Phase 2: Multi-round verification with hoisted `list_downloads()`, `Not Added` detection,
            // `AuthExpired` fail-fast, `RateLimited` exponential backoff, and strict per-playlist linking!
            let mut verified_ids: HashSet<String> = HashSet::new();
            let mut local_ingested_ids: HashSet<String> = HashSet::new();
            let mut rejected_reasons: HashMap<String, String> = HashMap::new();
            let mut link_errors: HashMap<String, String> = HashMap::new();
            let mut affected_playlist_ids: Vec<String> = Vec::new();
            let mut playlist_linked_count = 0usize;
            let mut rate_limit_backoff_sec: u64 = 4;

            let intervals: &[u64] = if utok.is_some() {
                &[4, 6, 8, 10, 12, 16]
            } else {
                &[3, 4, 5]
            };

            for (round_idx, &wait_sec) in intervals.iter().enumerate() {
                if is_cancelled() {
                    return;
                }
                if verified_ids.len() + rejected_reasons.len() >= targets.len() {
                    break;
                }
                // Sleep in 500ms slices so cancellation is responsive
                let mut slept_ms = 0u64;
                let target_ms = wait_sec * 1000;
                while slept_ms < target_ms {
                    if is_cancelled() {
                        return;
                    }
                    let step = (target_ms - slept_ms).min(500);
                    tokio::time::sleep(std::time::Duration::from_millis(step)).await;
                    slept_ms += step;
                }
                if is_cancelled() {
                    return;
                }

                // Hoist `downloads::list_downloads()` ONCE per polling round!
                let hint_dl = lib_hint.clone();
                let media_items = tokio::task::spawn_blocking(move || {
                    downloads::list_downloads(hint_dl.as_deref())
                        .map(|d| d.items)
                        .unwrap_or_default()
                })
                .await
                .unwrap_or_default();

                // Fetch cloud library snapshot ONCE per polling round!
                let mut cloud_snap_opt: Option<Vec<am_api::LibrarySongMatch>> = None;
                let mut playlist_members_cache: HashMap<String, HashSet<String>> = HashMap::new();
                if let Some(ref tok) = utok {
                    match am_api::fetch_library_songs_snapshot(tok, &sf).await {
                        Ok(snap) => {
                            cloud_snap_opt = Some(snap);
                            rate_limit_backoff_sec = 4;
                        }
                        Err(am_api::LibraryCheckError::AuthExpired) => {
                            let err_msg = "云端验证失败：Media-User-Token 已过期，请前往设置重新绑定".to_string();
                            for ent in &targets {
                                if !verified_ids.contains(&ent.id) {
                                    let _ = tx.send(AsyncMsg::AmSyncEntryStatusUpdated {
                                        entry_id: ent.id.clone(),
                                        status: am_import::AmSyncVerifyStatus::VerifyFailed(err_msg.clone()),
                                        synced_lib_id: ent.synced_lib_id.clone(),
                                        linked_playlist_ids: ent.linked_playlist_ids.clone(),
                                        auto_add_filename: None,
                                        last_error: Some(err_msg.clone()),
                                    });
                                }
                            }
                            let _ = tx.send(AsyncMsg::AmSyncVerifyFinished {
                                verified_count: verified_ids.len(),
                                local_only_count: local_ingested_ids.len(),
                                failed_count: targets.len().saturating_sub(verified_ids.len()),
                                playlist_linked_count,
                                playlist_id,
                                affected_playlist_ids,
                                summary: format!("✗ {err_msg}"),
                                is_err: true,
                            });
                            Self::post_ui_wake(hwnd);
                            return;
                        }
                        Err(am_api::LibraryCheckError::RateLimited) => {
                            let _ = tx.send(AsyncMsg::AmSyncVerifyProgress {
                                status_text: format!(
                                    "Apple Music 接口触发频率限制 (429)，将在 {rate_limit_backoff_sec}s 后退避重试..."
                                ),
                            });
                            Self::post_ui_wake(hwnd);
                            tokio::time::sleep(std::time::Duration::from_secs(rate_limit_backoff_sec)).await;
                            rate_limit_backoff_sec = (rate_limit_backoff_sec * 2).min(32);
                            continue;
                        }
                        Err(am_api::LibraryCheckError::Transient(_)) => {}
                    }
                }

                let mut auth_expired_abort_msg: Option<String> = None;
                for ent in &mut targets {
                    if is_cancelled() {
                        return;
                    }
                    if verified_ids.contains(&ent.id) || rejected_reasons.contains_key(&ent.id) {
                        continue;
                    }

                    let pre_matched_id = pre_existing_matches.get(&ent.id).cloned();
                    let local_state = if ent.synced_lib_id.is_some() || pre_matched_id.is_some() {
                        am_import::LocalIngestState::Ingested
                    } else {
                        am_import::check_local_am_media_ingested(
                            ent,
                            &media_items,
                            lib_hint.as_deref(),
                        )
                    };

                    match local_state {
                        am_import::LocalIngestState::RejectedNotAdded(reason) => {
                            let full_reason = if let Some(rest) =
                                reason.strip_prefix("被 Apple Music 拒收 (Not Added): ")
                            {
                                format!("被 Apple Music 拒收：{rest}")
                            } else if let Some(rest) =
                                reason.strip_prefix("被 Apple Music 拒收 (Not Added)：")
                            {
                                format!("被 Apple Music 拒收：{rest}")
                            } else if reason.starts_with("被 Apple Music 拒收：") {
                                reason
                            } else {
                                format!("被 Apple Music 拒收：{reason}")
                            };
                            rejected_reasons.insert(ent.id.clone(), full_reason.clone());
                            ent.status = am_import::AmSyncVerifyStatus::VerifyFailed(full_reason.clone());
                            ent.last_error = full_reason.clone();
                            let _ = tx.send(AsyncMsg::AmSyncEntryStatusUpdated {
                                entry_id: ent.id.clone(),
                                status: am_import::AmSyncVerifyStatus::VerifyFailed(full_reason.clone()),
                                synced_lib_id: ent.synced_lib_id.clone(),
                                linked_playlist_ids: ent.linked_playlist_ids.clone(),
                                auto_add_filename: None,
                                last_error: Some(full_reason),
                            });
                            Self::post_ui_wake(hwnd);
                            continue;
                        }
                        am_import::LocalIngestState::Ingested => {
                            if local_ingested_ids.insert(ent.id.clone()) && utok.is_some() {
                                let _ = tx.send(AsyncMsg::AmSyncEntryStatusUpdated {
                                    entry_id: ent.id.clone(),
                                    status: am_import::AmSyncVerifyStatus::LocalIngestedAwaitingCloud,
                                    synced_lib_id: ent.synced_lib_id.clone(),
                                    linked_playlist_ids: ent.linked_playlist_ids.clone(),
                                    auto_add_filename: None,
                                    last_error: None,
                                });
                                Self::post_ui_wake(hwnd);
                            }
                        }
                        am_import::LocalIngestState::Pending => {}
                    }

                    let locally_in = local_ingested_ids.contains(&ent.id);

                    if let Some(ref tok) = utok {
                        let mut resolved_lib_id: Option<String> =
                            ent.synced_lib_id.clone().or(pre_matched_id);

                        if resolved_lib_id.is_none() && locally_in {
                            let mut exclude_ids = pre_sync_ids.clone();
                            for pid_ex in &ent.pre_sync_existing_ids {
                                exclude_ids.insert(pid_ex.clone());
                            }
                            if let Some(ref snap) = cloud_snap_opt {
                                if let Some(hit) = am_api::match_library_song_in_snapshot(
                                    snap,
                                    &ent.title,
                                    &ent.artist,
                                    ent.duration_sec,
                                    &exclude_ids,
                                ) {
                                    resolved_lib_id = Some(hit.library_id.clone());
                                }
                            }
                            if resolved_lib_id.is_none() {
                                match am_api::search_library_song_checked(
                                    tok,
                                    &sf,
                                    &ent.title,
                                    &ent.artist,
                                    ent.duration_sec,
                                    &exclude_ids,
                                )
                                .await
                                {
                                    Ok(Some(hit)) => {
                                        resolved_lib_id = Some(hit.library_id);
                                    }
                                    Ok(None) => {}
                                    Err(am_api::LibraryCheckError::AuthExpired) => {
                                        auth_expired_abort_msg = Some(
                                            "云端验证失败：Media-User-Token 已过期，请前往设置重新绑定"
                                                .to_string(),
                                        );
                                        break;
                                    }
                                    Err(am_api::LibraryCheckError::RateLimited) => {
                                        tokio::time::sleep(std::time::Duration::from_secs(rate_limit_backoff_sec)).await;
                                        rate_limit_backoff_sec = (rate_limit_backoff_sec * 2).min(32);
                                    }
                                    Err(am_api::LibraryCheckError::Transient(_)) => {}
                                }
                            }
                        }

                        if let Some(lib_id) = resolved_lib_id {
                            ent.synced_lib_id = Some(lib_id.clone());
                            let unlinked = ent.unlinked_cloud_playlists();
                            let mut newly_linked: Vec<String> = Vec::new();
                            let mut failed_pl_err: Option<String> = None;

                            for (pid, pname) in &unlinked {
                                if !playlist_members_cache.contains_key(pid) {
                                    if let Ok(ids) =
                                        am_api::fetch_library_playlist_track_ids(tok, &sf, pid).await
                                    {
                                        playlist_members_cache.insert(pid.clone(), ids);
                                    }
                                }
                                let already_member = playlist_members_cache
                                    .get(pid)
                                    .is_some_and(|set| set.contains(&lib_id));
                                if already_member {
                                    ent.mark_playlist_linked(pid);
                                    newly_linked.push(pid.clone());
                                    if !affected_playlist_ids.iter().any(|x| x == pid) {
                                        affected_playlist_ids.push(pid.clone());
                                    }
                                    continue;
                                }
                                match am_api::add_tracks_to_library_playlist(
                                    pid,
                                    std::slice::from_ref(&lib_id),
                                    Some(tok.clone()),
                                    Some(sf.clone()),
                                )
                                .await
                                {
                                    Ok(()) => {
                                        ent.mark_playlist_linked(pid);
                                        newly_linked.push(pid.clone());
                                        playlist_linked_count += 1;
                                        playlist_members_cache
                                            .entry(pid.clone())
                                            .or_default()
                                            .insert(lib_id.clone());
                                        if !affected_playlist_ids.iter().any(|x| x == pid) {
                                            affected_playlist_ids.push(pid.clone());
                                        }
                                    }
                                    Err(e) => {
                                        failed_pl_err = Some(format!("关联歌单「{pname}」失败：{e}"));
                                    }
                                }
                            }

                            if ent.all_cloud_playlists_linked() && failed_pl_err.is_none() {
                                verified_ids.insert(ent.id.clone());
                                ent.status = am_import::AmSyncVerifyStatus::VerifiedSynced;
                                ent.last_error.clear();
                                let _ = tx.send(AsyncMsg::AmSyncEntryStatusUpdated {
                                    entry_id: ent.id.clone(),
                                    status: am_import::AmSyncVerifyStatus::VerifiedSynced,
                                    synced_lib_id: Some(lib_id),
                                    linked_playlist_ids: ent.linked_playlist_ids.clone(),
                                    auto_add_filename: None,
                                    last_error: Some(String::new()),
                                });
                                Self::post_ui_wake(hwnd);
                            } else {
                                // NEVER mark `VerifiedSynced` or delete staged file if any cloud playlist link failed!
                                let err_str = failed_pl_err
                                    .unwrap_or_else(|| "部分歌单关联未完成，请重试".to_string());
                                link_errors.insert(ent.id.clone(), err_str.clone());
                                ent.last_error = err_str.clone();
                                let _ = tx.send(AsyncMsg::AmSyncEntryStatusUpdated {
                                    entry_id: ent.id.clone(),
                                    status: am_import::AmSyncVerifyStatus::LocalIngestedAwaitingCloud,
                                    synced_lib_id: Some(lib_id),
                                    linked_playlist_ids: ent.linked_playlist_ids.clone(),
                                    auto_add_filename: None,
                                    last_error: Some(err_str),
                                });
                                Self::post_ui_wake(hwnd);
                            }
                        }
                    } else if locally_in && ent.all_cloud_playlists_linked() {
                        // Without cloud token and with no cloud playlists waiting to link,
                        // local Apple Music Media ingestion is our verified signal!
                        verified_ids.insert(ent.id.clone());
                        ent.status = am_import::AmSyncVerifyStatus::VerifiedSynced;
                        let _ = tx.send(AsyncMsg::AmSyncEntryStatusUpdated {
                            entry_id: ent.id.clone(),
                            status: am_import::AmSyncVerifyStatus::VerifiedSynced,
                            synced_lib_id: None,
                            linked_playlist_ids: ent.linked_playlist_ids.clone(),
                            auto_add_filename: None,
                            last_error: Some(String::new()),
                        });
                        Self::post_ui_wake(hwnd);
                    }
                }

                if let Some(err_msg) = auth_expired_abort_msg {
                    for ent in &mut targets {
                        if verified_ids.contains(&ent.id) || rejected_reasons.contains_key(&ent.id) {
                            continue;
                        }
                        ent.status = am_import::AmSyncVerifyStatus::VerifyFailed(err_msg.clone());
                        ent.last_error = err_msg.clone();
                        let _ = tx.send(AsyncMsg::AmSyncEntryStatusUpdated {
                            entry_id: ent.id.clone(),
                            status: am_import::AmSyncVerifyStatus::VerifyFailed(err_msg.clone()),
                            synced_lib_id: ent.synced_lib_id.clone(),
                            linked_playlist_ids: ent.linked_playlist_ids.clone(),
                            auto_add_filename: None,
                            last_error: Some(err_msg.clone()),
                        });
                    }
                    let _ = tx.send(AsyncMsg::AmSyncVerifyFinished {
                        verified_count: verified_ids.len(),
                        local_only_count: local_ingested_ids.len(),
                        failed_count: targets.len().saturating_sub(verified_ids.len()),
                        playlist_linked_count,
                        playlist_id,
                        affected_playlist_ids,
                        summary: format!("✗ {err_msg}"),
                        is_err: true,
                    });
                    Self::post_ui_wake(hwnd);
                    return;
                }

                if verified_ids.len() + rejected_reasons.len() < targets.len() {
                    let done_n = verified_ids.len();
                    let loc_n = local_ingested_ids.len();
                    let rej_n = rejected_reasons.len();
                    let round_no = round_idx + 1;
                    let total_rounds = intervals.len();
                    let rej_note = if rej_n > 0 {
                        format!("，拒收 {rej_n}")
                    } else {
                        String::new()
                    };
                    let prog_msg = if utok.is_some() {
                        format!(
                            "正在验证 Apple Music 云端同步（第 {round_no}/{total_rounds} 轮：云端已确认 {done_n}/{total_n}，本地已入库 {loc_n}/{total_n}{rej_note}）..."
                        )
                    } else {
                        format!(
                            "正在验证 Apple Music 本地入库（第 {round_no}/{total_rounds} 轮：已确认 {done_n}/{total_n}{rej_note}）..."
                        )
                    };
                    let _ = tx.send(AsyncMsg::AmSyncVerifyProgress {
                        status_text: prog_msg,
                    });
                    Self::post_ui_wake(hwnd);
                }
            }

            if is_cancelled() {
                return;
            }

            // Phase 3: Honestly report remaining unverified / rejected / partially-linked entries
            let mut local_only_count = 0usize;
            let mut failed_count = 0usize;
            for ent in &targets {
                if verified_ids.contains(&ent.id) {
                    continue;
                }
                if let Some(reason) = rejected_reasons.get(&ent.id) {
                    failed_count += 1;
                    let _ = tx.send(AsyncMsg::AmSyncEntryStatusUpdated {
                        entry_id: ent.id.clone(),
                        status: am_import::AmSyncVerifyStatus::VerifyFailed(reason.clone()),
                        synced_lib_id: ent.synced_lib_id.clone(),
                        linked_playlist_ids: ent.linked_playlist_ids.clone(),
                        auto_add_filename: None,
                        last_error: Some(reason.clone()),
                    });
                } else if let Some(lerr) = link_errors.get(&ent.id) {
                    failed_count += 1;
                    let _ = tx.send(AsyncMsg::AmSyncEntryStatusUpdated {
                        entry_id: ent.id.clone(),
                        status: am_import::AmSyncVerifyStatus::VerifyFailed(lerr.clone()),
                        synced_lib_id: ent.synced_lib_id.clone(),
                        linked_playlist_ids: ent.linked_playlist_ids.clone(),
                        auto_add_filename: None,
                        last_error: Some(lerr.clone()),
                    });
                } else if local_ingested_ids.contains(&ent.id) {
                    local_only_count += 1;
                    let _ = tx.send(AsyncMsg::AmSyncEntryStatusUpdated {
                        entry_id: ent.id.clone(),
                        status: am_import::AmSyncVerifyStatus::LocalIngestedAwaitingCloud,
                        synced_lib_id: ent.synced_lib_id.clone(),
                        linked_playlist_ids: ent.linked_playlist_ids.clone(),
                        auto_add_filename: None,
                        last_error: None,
                    });
                } else {
                    failed_count += 1;
                    let reason = "未检测到入库完成".to_string();
                    let _ = tx.send(AsyncMsg::AmSyncEntryStatusUpdated {
                        entry_id: ent.id.clone(),
                        status: am_import::AmSyncVerifyStatus::VerifyFailed(reason.clone()),
                        synced_lib_id: ent.synced_lib_id.clone(),
                        linked_playlist_ids: ent.linked_playlist_ids.clone(),
                        auto_add_filename: None,
                        last_error: Some(reason),
                    });
                }
            }

            let verified_count = verified_ids.len();
            let rejected_count = rejected_reasons.len();
            let (summary, is_err) = if verified_count == targets.len() {
                if utok.is_some() {
                    if playlist_linked_count > 0 {
                        (
                            format!(
                                "✓ 同步验证成功：{verified_count}/{total_n} 首已同步至 Apple Music 云端资料库并自动关联 {playlist_linked_count} 个歌单项"
                            ),
                            false,
                        )
                    } else {
                        (
                            format!(
                                "✓ 同步验证成功：{verified_count}/{total_n} 首已确认同步至 Apple Music 云端资料库！"
                            ),
                            false,
                        )
                    }
                } else {
                    (
                        format!(
                            "✓ 本地入库验证成功：{verified_count}/{total_n} 首已被 Apple Music 收录（配置 Media-User-Token 可进一步验证云端同步）"
                        ),
                        false,
                    )
                }
            } else if rejected_count > 0 && verified_count == 0 && local_only_count == 0 {
                (
                    format!(
                        "✗ 同步失败：{rejected_count} 首音频被 Apple Music 拒收 (Not Added)，请检查音频格式或在列表中查看详情"
                    ),
                    true,
                )
            } else if verified_count > 0 || local_only_count > 0 {
                let rej_note = if rejected_count > 0 {
                    format!("，被拒收 {rejected_count} 首")
                } else {
                    String::new()
                };
                (
                    format!(
                        "同步部分完成：云端已验证 {verified_count} 首，本地已入库待云端确认 {local_only_count} 首，未确认 {failed_count} 首{rej_note}（稍后可再次点击同步按钮复验）"
                    ),
                    failed_count > 0,
                )
            } else {
                (
                    "✗ 同步验证未通过：未检测到 Apple Music 完成入库，请确认官方客户端已登录并开启「同步资料库」后重试"
                        .to_string(),
                    true,
                )
            };

            let _ = tx.send(AsyncMsg::AmSyncVerifyFinished {
                verified_count,
                local_only_count,
                failed_count,
                playlist_linked_count,
                playlist_id,
                affected_playlist_ids,
                summary,
                is_err,
            });
            Self::post_ui_wake(hwnd);
        });
        self.am_sync_abort = Some(handle.abort_handle());
        self.am_sync_cancel = Some(cancel_flag);
    }
}
