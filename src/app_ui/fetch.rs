use super::*;

impl AppUi {
    pub(in crate::app_ui) fn post_win_msg(hwnd_val: usize, msg: u32) {
        if hwnd_val != 0 {
            unsafe {
                let hw = windows::Win32::Foundation::HWND(hwnd_val as *mut std::ffi::c_void);
                let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                    Some(hw),
                    msg,
                    windows::Win32::Foundation::WPARAM(0),
                    windows::Win32::Foundation::LPARAM(0),
                );
            }
        }
    }

    /// Evaluates a window-close request (`×` button or `WM_CLOSE`), opening the first-run modal
    /// when `CloseWindowAction::Ask`, or returning the configured action directly.
    /// Does NOT post Win32 hide/destroy messages itself (used directly by `wnd_proc`'s `WM_CLOSE`).
    pub fn request_close_window_from_wm_close(&mut self) -> CloseWindowAction {
        match self.settings.close_window_action {
            CloseWindowAction::Ask => {
                if !self.close_prompt_open {
                    self.close_prompt_remember = true;
                }
                self.close_prompt_open = true;
                self.show_queue_popover = false;
                self.show_more_popover = false;
                self.show_output_device_popover = false;
                self.context_menu = None;
                CloseWindowAction::Ask
            }
            CloseWindowAction::MinimizeToTray => {
                self.close_prompt_open = false;
                CloseWindowAction::MinimizeToTray
            }
            CloseWindowAction::Exit => {
                self.close_prompt_open = false;
                CloseWindowAction::Exit
            }
        }
    }

    /// Handles `UiAction::WindowClose` (custom top-right `×` button): delegates to
    /// `request_close_window_from_wm_close()` and posts the Win32 hide/exit message when needed.
    pub fn request_close_window(&mut self) -> CloseWindowAction {
        let decision = self.request_close_window_from_wm_close();
        match decision {
            CloseWindowAction::Ask => {}
            CloseWindowAction::MinimizeToTray => {
                Self::post_win_msg(self.wake_hwnd, WM_APP_TRAY_HIDE_WINDOW);
            }
            CloseWindowAction::Exit => {
                Self::post_win_msg(self.wake_hwnd, WM_APP_TRAY_FORCE_EXIT);
            }
        }
        decision
    }

    /// Records NetEase Personal FM track IDs into the rolling deduplication window (cap 120).
    pub fn record_personal_fm_seen_tracks(&mut self, tracks: &[AgentTrackInput]) {
        for tr in tracks {
            self.record_personal_fm_seen_id(&tr.effective_adam_id());
        }
    }

    pub fn record_personal_fm_seen_id(&mut self, raw_id: &str) {
        let clean = netease_api::strip_ne_id(raw_id);
        if clean.is_empty() {
            return;
        }
        if !self.netease_personal_fm_seen_ids.iter().any(|x| x == &clean) {
            self.netease_personal_fm_seen_ids.push_back(clean);
            while self.netease_personal_fm_seen_ids.len() > 120 {
                self.netease_personal_fm_seen_ids.pop_front();
            }
        }
    }

    pub fn clear_netease_personal_fm(&mut self) {
        self.netease_personal_fm_active = false;
        self.netease_personal_fm_refilling = false;
        self.netease_personal_fm_last_err_at = None;
        self.netease_personal_fm_gen = self.netease_personal_fm_gen.wrapping_add(1);
    }

    pub fn apply_personal_fm_batch_loaded(
        &mut self,
        gen: u64,
        is_initial: bool,
        result: Result<Vec<AgentTrackInput>, String>,
    ) {
        if gen != self.netease_personal_fm_gen || !self.netease_personal_fm_active {
            return;
        }
        self.netease_personal_fm_refilling = false;
        match result {
            Ok(fresh) => {
                self.netease_personal_fm_last_err_at = None;
                if is_initial {
                    let cnt = fresh.len();
                    self.record_personal_fm_seen_tracks(&fresh);
                    if cnt > 0 {
                        self.set_banner(format!("已开启网易云私人 FM ({cnt} 首)"), false);
                    }
                } else if !fresh.is_empty() {
                    self.record_personal_fm_seen_tracks(&fresh);
                    let added = native_player::append_queue_tracks(fresh);
                    if added > 0 {
                        self.lyrics_queue_version = self.lyrics_queue_version.wrapping_add(1);
                    }
                }
            }
            Err(e) => {
                self.netease_personal_fm_last_err_at = Some(Instant::now());
                if is_initial {
                    self.netease_personal_fm_active = false;
                    self.playback_loading = false;
                    self.playback_loading_started = None;
                    self.playback_loading_track_id = None;
                    self.playback_loading_container_id = None;
                    self.set_banner(e, true);
                }
            }
        }
    }

    /// Pure threshold predicate for NetEase Personal FM auto-refill (`remaining <= 2`).
    #[inline]
    pub fn should_trigger_personal_fm_refill(&self, current_index: usize, queue_len: usize) -> bool {
        if !self.netease_personal_fm_active
            || self.netease_personal_fm_refilling
            || self.effective_playing_backend() != PlaybackBackend::NetEase
            || queue_len == 0
        {
            return false;
        }
        let remaining = queue_len.saturating_sub(current_index.saturating_add(1));
        remaining <= 2
    }

    /// Checks active `native_player` queue remaining count and spawns a deduplicated 6-song refill
    /// batch whenever `<= 2` tracks remain after `current_index`.
    pub fn maybe_refill_netease_personal_fm(&mut self) {
        if !self.netease_personal_fm_active
            || self.netease_personal_fm_refilling
            || self.effective_playing_backend() != PlaybackBackend::NetEase
        {
            return;
        }
        if self
            .netease_personal_fm_last_err_at
            .is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(5))
        {
            return;
        }
        let (cur_idx, q_len, q_ids) = native_player::get_queue_progress();
        for id in &q_ids {
            self.record_personal_fm_seen_id(id);
        }
        if !self.should_trigger_personal_fm_refill(cur_idx, q_len) {
            return;
        }
        self.netease_personal_fm_refilling = true;
        if self.wake_hwnd == 0 {
            return;
        }
        let gen = self.netease_personal_fm_gen;
        let exclude_ids: Vec<String> = self.netease_personal_fm_seen_ids.iter().cloned().collect();
        let ck = non_empty_opt(&self.settings.netease_cookie);
        let tx = self.tx.clone();
        let hwnd = self.wake_hwnd;
        self.rt.spawn(async move {
            let result = netease_api::fetch_personal_fm_batch(ck.as_deref(), &exclude_ids, 6).await;
            let _ = tx.send(AsyncMsg::NetEasePersonalFmBatchLoaded {
                gen,
                is_initial: false,
                result,
            });
            Self::post_ui_wake(hwnd);
        });
    }

    /// Returns `true` when AM-Light should publish its own playback session to Windows SMTC.
    /// Automatically disabled in `ExternalSmtc` mode and passive `"smtc"` mirror mode to prevent
    /// self-looping or duplicate Windows media cards.
    pub fn should_publish_smtc(&self) -> bool {
        if !self.settings.smtc_publish_enabled
            || self.effective_playing_backend() == PlaybackBackend::ExternalSmtc
        {
            return false;
        }
        if self.smtc.backend_mode == "smtc" {
            return false;
        }
        !self.smtc.title.trim().is_empty()
            && matches!(self.smtc.status.as_str(), "Playing" | "Paused")
    }

    /// Synchronizes current built-in playback metadata, status, sub-ms timeline, and album art
    /// to Windows System Media Transport Controls (for `Win + A`, lockscreen, headsets, and Lyricify).
    pub fn sync_smtc_publisher(&mut self, force_timeline: bool) {
        if !self.should_publish_smtc() {
            if smtc::is_publisher_enabled() {
                smtc::disable_publisher();
                self.smtc_pub_thumb_key.clear();
            }
            return;
        }

        let dur = self.smtc.duration_sec.max(0.0);
        let live_pos = if self.smtc.status == "Playing" {
            let p = self.playhead_anchor_sec + self.playhead_anchor_inst.elapsed().as_secs_f64();
            if dur > 0.0 {
                p.clamp(0.0, dur)
            } else {
                p.max(0.0)
            }
        } else if dur > 0.0 {
            self.smtc.position_sec.clamp(0.0, dur)
        } else {
            self.smtc.position_sec.max(0.0)
        };

        let track_key = format!(
            "{}\x1f{}\x1f{}",
            self.smtc.title, self.smtc.artist, self.smtc.album
        );
        let payload = smtc::SmtcPublishPayload {
            title: self.smtc.title.clone(),
            artist: self.smtc.artist.clone(),
            album: self.smtc.album.clone(),
            status: self.smtc.status.clone(),
            position_sec: live_pos,
            duration_sec: dur,
            track_key: track_key.clone(),
        };
        let need_thumb = smtc::sync_publisher_state(&payload, force_timeline);

        if need_thumb && self.wake_hwnd != 0 {
            let art_url_opt = self
                .smtc
                .artwork_url
                .as_deref()
                .filter(|u| !u.is_empty() && !u.starts_with("smtc://"))
                .map(|u| u.to_string());
            let thumb_b64_opt = self
                .smtc
                .thumbnail_base64
                .as_deref()
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string());
            let dispatch_tag = if let Some(ref u) = art_url_opt {
                format!("{track_key}|url:{u}")
            } else if let Some(ref b64) = thumb_b64_opt {
                format!(
                    "{track_key}|b64:{:016x}:{}",
                    fnv1a_64_bytes(b64.as_bytes()),
                    b64.len()
                )
            } else {
                String::new()
            };
            if !dispatch_tag.is_empty() && self.smtc_pub_thumb_key != dispatch_tag {
                self.smtc_pub_thumb_key = dispatch_tag;
                let tx = self.tx.clone();
                let hwnd = self.wake_hwnd;
                if let Some(url) = art_url_opt {
                    let target_url = upgrade_artwork_request_url(&url, false);
                    self.rt.spawn(async move {
                        if let Ok(bytes) = am_api::fetch_artwork_bytes(&target_url, false).await {
                            let _ = tx.send(AsyncMsg::SmtcThumbnailBytesReady { track_key, bytes });
                            Self::post_ui_wake(hwnd);
                        }
                    });
                } else if let Some(b64) = thumb_b64_opt {
                    self.rt.spawn(async move {
                        if let Ok(Some(bytes)) = tokio::task::spawn_blocking(move || {
                            use base64::{engine::general_purpose, Engine as _};
                            general_purpose::STANDARD.decode(&b64).ok()
                        })
                        .await
                        {
                            let _ = tx.send(AsyncMsg::SmtcThumbnailBytesReady { track_key, bytes });
                            Self::post_ui_wake(hwnd);
                        }
                    });
                }
            }
        }
    }

    pub(in crate::app_ui) fn attach_current_lyrics(&mut self, lyrics_opt: Option<ParsedLyrics>) {
        self.lyrics_view.current_lyrics_is_redundant_trad_zh = lyrics_opt
            .as_ref()
            .is_some_and(lyrics::has_redundant_trad_zh_translation);
        self.current_lyrics = lyrics_opt;
        self.current_lyrics_rev = self.current_lyrics_rev.wrapping_add(1);
    }

    pub(in crate::app_ui) fn dispatch_lyrics_fetch(
        &mut self,
        cache_key: String,
        adam_id: Option<String>,
        title: String,
        artist: String,
        album: String,
        duration_sec: f64,
        bypass_cache: bool,
    ) {
        self.lyrics_fetched_with_dur = duration_sec;
        self.lyrics_manual_override_key.clear();
        self.lyrics_req_seq = self.lyrics_req_seq.wrapping_add(1);
        let req_seq = self.lyrics_req_seq;
        let pref = self.lyrics_view.source_pref;
        let scoped_cache_key = if pref == lyrics::LyricsSourcePref::Auto {
            cache_key.clone()
        } else {
            format!("{}#src:{:?}", cache_key, pref)
        };
        let can_use_cache = !bypass_cache
            && (adam_id.as_deref().is_some_and(|s| !s.trim().is_empty()) || duration_sec > 5.0);
        if can_use_cache {
            if let Some(Some(parsed)) = lyrics::get_cached_lyrics(&scoped_cache_key) {
                self.attach_current_lyrics(Some(parsed));
                self.lyrics_view.invalidate_layout_cache();
                self.lyrics_loading = false;
                return;
            }
        }
        if !(bypass_cache && self.current_lyrics.is_some()) {
            self.attach_current_lyrics(None);
        }
        if self.wake_hwnd == 0 {
            self.lyrics_loading = false;
            return;
        }
        self.lyrics_loading = true;
        let sf = self.settings.storefront.clone();
        let utok = non_empty_opt(&self.settings.user_token);
        let use_agent_lyrics = self.effective_playing_backend() == PlaybackBackend::AppleMusicNative
            && self.settings.use_builtin_service
            && (self.playback_loading
                || am_agent::is_agent_active()
                || am_agent::is_agent_connected());
        let tx = self.tx.clone();
        let hwnd = self.wake_hwnd;
        self.rt.spawn(async move {
            let mut cs_lyrics: Option<ParsedLyrics> = None;
            if let Some(ref aid) = adam_id {
                if aid.starts_with(crate::custom_sources::CUSTOM_TRACK_ID_PREFIX) {
                    let probe = AgentTrackInput {
                        id: aid.clone(),
                        name: title.clone(),
                        artist_name: artist.clone(),
                        album_name: album.clone(),
                        duration_sec,
                        ..Default::default()
                    };
                    if let Ok(Some(raw_lrc)) = crate::custom_sources::resolve_track_lyric(&probe).await {
                        cs_lyrics = lyrics::parse_lrc_lyrics(&raw_lrc, None, "自定义音源");
                    }
                }
            }
            let res = if cs_lyrics.is_some() {
                cs_lyrics
            } else {
                lyrics::fetch_lyrics_with_pref_ex(
                    pref,
                    adam_id,
                    title,
                    artist,
                    album,
                    duration_sec,
                    sf,
                    utok,
                    bypass_cache,
                    use_agent_lyrics,
                )
                .await
            };
            let _ = tx.send(AsyncMsg::LyricsFetched {
                key: cache_key,
                seq: req_seq,
                lyrics: res,
            });
            Self::post_ui_wake(hwnd);
        });
    }

    pub(in crate::app_ui) fn abort_pending_track_motion_probe(&mut self) {
        if let Some((key, handle)) = self.track_motion_task_abort.take() {
            handle.abort();
            self.pending_motion_tracks.remove(&key);
        }
    }

    pub(in crate::app_ui) fn abort_pending_detail_fetch(&mut self) {
        if let Some(handle) = self.detail_task_abort.take() {
            handle.abort();
        }
    }

    pub fn should_disable_lyrics_cover_compression(
        mode: LyricsCoverClarityMode,
        phys_size: (u32, u32),
    ) -> bool {
        should_disable_lyrics_cover_compression(mode, phys_size)
    }

    pub fn latch_lyrics_cover_clarity_for_track(&mut self, track_key: &str) {
        if track_key.is_empty() {
            return;
        }
        if self.latched_lyrics_clarity_track_key.is_empty()
            || self.latched_lyrics_clarity_track_key != track_key
        {
            self.latched_lyrics_clarity_track_key = track_key.to_string();
            self.latched_lyrics_uncompressed = Self::should_disable_lyrics_cover_compression(
                self.settings.lyrics_cover_clarity,
                self.current_monitor_phys_size,
            );
        }
    }

    pub(crate) fn lyrics_uncompressed_fallback_needed(
        &self,
        art_url: &str,
        fetch_url: &str,
        has_base_artwork: bool,
    ) -> bool {
        fetch_url != art_url
            && !has_base_artwork
            && !self.failed_art.is_empty()
            && self.failed_art.contains(&format!(
                "true:{}:{}",
                d2d_renderer::MAX_UNCOMPRESSED_HERO_DECODE_DIM,
                am_api::artwork_canonical_stem_ref(fetch_url)
            ))
    }

    pub fn request_artwork(&mut self, renderer: &D2DRenderer, url: &str, hero: bool) {
        self.request_artwork_with_priority(renderer, url, hero, true);
    }

    pub fn request_artwork_with_priority(
        &mut self,
        renderer: &D2DRenderer,
        url: &str,
        hero: bool,
        visible_priority: bool,
    ) {
        let max_dim = if hero {
            if self.settings.aggressive_memory_release { 512u32 } else { 720u32 }
        } else if self.settings.aggressive_memory_release {
            256u32
        } else {
            384u32
        };
        self.request_artwork_sized_ex(renderer, url, hero, max_dim, visible_priority);
    }

    pub fn request_artwork_sized(
        &mut self,
        renderer: &D2DRenderer,
        url: &str,
        hero: bool,
        target_dim: u32,
    ) {
        self.request_artwork_sized_ex(renderer, url, hero, target_dim, true);
    }

    pub fn request_artwork_sized_ex(
        &mut self,
        renderer: &D2DRenderer,
        url: &str,
        hero: bool,
        target_dim: u32,
        visible_priority: bool,
    ) {
        if url.is_empty() || url.starts_with("smtc://") {
            return;
        }
        let max_dim = if hero {
            if target_dim > 720 {
                target_dim.clamp(256, d2d_renderer::MAX_UNCOMPRESSED_HERO_DECODE_DIM)
            } else {
                let cap = if self.settings.aggressive_memory_release { 512u32 } else { 720u32 };
                target_dim.clamp(256, cap)
            }
        } else {
            let cap = if self.settings.aggressive_memory_release { 256u32 } else { 384u32 };
            target_dim.clamp(128, cap)
        };
        let stem = am_api::artwork_canonical_stem_ref(url);
        let min_check_dim = if hero && max_dim > 720 {
            1200u32.min(max_dim)
        } else {
            max_dim
        };
        if renderer.has_artwork(url, hero)
            && (renderer.has_artwork_with_min_dim(url, hero, min_check_dim)
                || self.art_attempted_dims.get(stem).copied().unwrap_or(0) >= max_dim)
        {
            return;
        }
        if !hero {
            let hero_dim = if self.settings.aggressive_memory_release { 512u32 } else { 720u32 };
            if self.pending_art.contains(&format!("true:{hero_dim}:{stem}"))
                || self.pending_art.contains(&format!(
                    "true:{}:{stem}",
                    d2d_renderer::MAX_UNCOMPRESSED_HERO_DECODE_DIM
                ))
            {
                return;
            }
        }
        let req_key = format!("{hero}:{max_dim}:{stem}");
        if self.failed_art.contains(&req_key)
            || (!hero && self.pending_art.len() > 140)
            || !self.pending_art.insert(req_key.clone())
        {
            return;
        }
        let target_url = upgrade_artwork_request_url_dim(url, max_dim);
        let key_url = url.to_string();
        let tx = self.tx.clone();
        let hwnd = self.wake_hwnd;
        let epoch_arc = std::sync::Arc::clone(&self.art_epoch);
        let req_epoch = epoch_arc.load(std::sync::atomic::Ordering::Acquire);
        self.rt.spawn(async move {
            // Drop stale off-route thumbnail requests immediately before network/disk/WIC work!
            if !hero && epoch_arc.load(std::sync::atomic::Ordering::Acquire) != req_epoch {
                let _ = tx.send(AsyncMsg::ArtworkCancelled { req_key });
                return;
            }
            match am_api::fetch_artwork_bytes_if_current(
                &target_url,
                hero,
                (!hero).then_some((epoch_arc.as_ref(), req_epoch)),
            )
            .await
            {
                Ok(bytes) => {
                    if !hero && epoch_arc.load(std::sync::atomic::Ordering::Acquire) != req_epoch {
                        let _ = tx.send(AsyncMsg::ArtworkCancelled { req_key });
                        return;
                    }
                    // Gate WIC image decodes with a bounded semaphore so bursty scrolling never
                    // starves playback-control `spawn_blocking` threads!
                    let _wic_permit = WIC_DECODE_SEM.acquire().await.ok();
                    if !hero && epoch_arc.load(std::sync::atomic::Ordering::Acquire) != req_epoch {
                        let _ = tx.send(AsyncMsg::ArtworkCancelled { req_key });
                        return;
                    }
                    // Decode & scale WIC pixels off the UI thread so fast scrolling never stalls D2D!
                    let decoded_opt = tokio::task::spawn_blocking(move || {
                        D2DRenderer::decode_artwork_pixels_cpu(&bytes, max_dim)
                    })
                    .await
                    .ok()
                    .flatten();
                    drop(_wic_permit);
                    if !hero && epoch_arc.load(std::sync::atomic::Ordering::Acquire) != req_epoch {
                        let _ = tx.send(AsyncMsg::ArtworkCancelled { req_key });
                        return;
                    }
                    if let Some(decoded) = decoded_opt {
                        let _ = tx.send(AsyncMsg::ArtworkDecoded {
                            req_key,
                            url: key_url,
                            hero,
                            priority: visible_priority,
                            req_epoch,
                            decoded,
                        });
                        Self::post_ui_wake(hwnd);
                    } else {
                        let _ = tx.send(AsyncMsg::ArtworkFailed { req_key });
                    }
                }
                Err(e) if e == "CANCELLED" => {
                    let _ = tx.send(AsyncMsg::ArtworkCancelled { req_key });
                }
                Err(_) => {
                    let _ = tx.send(AsyncMsg::ArtworkFailed { req_key });
                }
            }
        });
    }

    // ========================================================================
    // Multi-Backend Data Fetchers & Account Helpers
    // ========================================================================

    #[inline]
    pub fn effective_playing_backend(&self) -> PlaybackBackend {
        self.playing_backend.unwrap_or(self.settings.playback_backend)
    }

    #[inline]
    pub fn has_active_playback(&self) -> bool {
        self.smtc.active
            || !self.smtc.title.trim().is_empty()
            || self.smtc.duration_sec > 0.5
            || !self.play_next_queue.is_empty()
    }

    /// Strict single-song mutual exclusion across ALL 8 backends: stops/pauses every audio engine
    /// other than `keep` so two tracks can NEVER play simultaneously across AM Native, AM Web,
    /// NetEase, QQ Music, Local/NAS, Bilibili, Spotify, or External SMTC.
    pub(in crate::app_ui) fn stop_other_playback_engines(&mut self, keep: PlaybackBackend) {
        if !keep.uses_native_stream_player() && native_player::is_active() {
            let _ = native_player::begin_track_transition_gen();
            self.rt.spawn(async {
                let _ = tokio::task::spawn_blocking(|| {
                    let _ = native_player::stop_and_clear_timed(
                        std::time::Duration::from_millis(400),
                    );
                })
                .await;
            });
        }
        if keep != PlaybackBackend::NetEase && self.listen_together.in_room {
            self.stop_listen_together_poller();
        }
        if keep != PlaybackBackend::AppleMusicNative
            && (am_agent::is_agent_active() || am_agent::is_agent_connected())
        {
            self.rt.spawn(async {
                let _ = tokio::task::spawn_blocking(|| am_agent::control("pause", None)).await;
            });
        }
        if keep != PlaybackBackend::AppleMusicWeb && web_am_player::is_active() {
            self.rt.spawn(async {
                let _ = web_am_player::control("pause", None).await;
            });
        }
        if keep != PlaybackBackend::Spotify && spotify_player::is_active() {
            let sp_tok = non_empty_opt(&self.settings.spotify_token);
            self.rt.spawn(async move {
                let _ = spotify_player::control("pause", None, sp_tok.as_deref()).await;
            });
        }
        if keep != PlaybackBackend::ExternalSmtc
            && self.effective_playing_backend() == PlaybackBackend::ExternalSmtc
            && self.smtc.status == "Playing"
            && self.smtc.backend_mode == "smtc"
            && self.wake_hwnd != 0
        {
            self.rt.spawn(async {
                let _ = tokio::task::spawn_blocking(|| {
                    smtc::control_playback_for(SmtcSessionFilter::AnyExternal, "pause", None)
                })
                .await;
            });
        }
    }

    /// Hot-switches shuffle mode across all engines and the live hybrid queue without
    /// interrupting the currently playing track.
    pub fn apply_shuffle_mode(&mut self, enabled: bool) {
        let was_shuffle = self.shuffle_on;
        self.shuffle_on = enabled;
        native_player::set_shuffle(enabled);
        {
            let _enter = self.rt.enter();
            spotify_player::set_shuffle(enabled);
        }
        am_agent::set_desired_shuffle(enabled);
        web_am_player::set_desired_shuffle(enabled);

        if self.hybrid_queue_active
            && self.hybrid_queue.len() > 1
            && (was_shuffle != enabled || (enabled && self.hybrid_original_queue.is_empty()))
        {
            if enabled {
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
            } else {
                self.hybrid_queue_index = hot_disable_shuffle(
                    &mut self.hybrid_queue,
                    &mut self.hybrid_original_queue,
                    self.hybrid_queue_index,
                    |a, b| {
                        (!a.id.is_empty() && a.id == b.id)
                            || (a.name == b.name && a.artist_name == b.artist_name)
                    },
                );
            }
            self.hybrid_queue_ver = self.hybrid_queue_ver.wrapping_add(1);
        }

        if self.wake_hwnd != 0 && !self.hybrid_queue_active {
            let hwnd = self.wake_hwnd;
            let playing_be = self.effective_playing_backend();
            if playing_be == PlaybackBackend::AppleMusicNative
                && (am_agent::is_agent_active() || am_agent::is_agent_connected())
            {
                self.rt.spawn(async move {
                    let _ = tokio::task::spawn_blocking(move || am_agent::set_shuffle_mode(enabled))
                        .await;
                    Self::post_ui_wake(hwnd);
                });
            } else if playing_be == PlaybackBackend::AppleMusicWeb && web_am_player::is_active() {
                self.rt.spawn(async move {
                    let _ = web_am_player::set_shuffle(enabled).await;
                    Self::post_ui_wake(hwnd);
                });
            }
        }
    }

    /// Hot-switches 3-state repeat mode (`Off -> All -> One`) across all engines and
    /// the live hybrid queue without interrupting playback.
    pub fn apply_repeat_mode(&mut self, mode: RepeatMode) {
        self.repeat_mode = mode;
        self.repeat_on = mode.is_active();
        let engine_mode = if self.hybrid_queue_active {
            RepeatMode::Off
        } else {
            mode
        };
        native_player::set_repeat_mode(engine_mode);
        spotify_player::set_repeat_mode(engine_mode);
        am_agent::set_desired_repeat_mode(engine_mode);
        web_am_player::set_desired_repeat_mode(engine_mode);

        if self.wake_hwnd != 0 {
            let playing_be = self.effective_playing_backend();
            if playing_be == PlaybackBackend::AppleMusicNative
                && (am_agent::is_agent_active() || am_agent::is_agent_connected())
            {
                self.rt.spawn(async move {
                    let _ = tokio::task::spawn_blocking(move || {
                        am_agent::set_repeat_mode(engine_mode)
                    })
                    .await;
                });
            } else if playing_be == PlaybackBackend::AppleMusicWeb && web_am_player::is_active() {
                self.rt.spawn(async move {
                    let _ = web_am_player::set_repeat_mode(engine_mode).await;
                });
            }
        }
    }

    /// Switches the active audio playback engine to `target` with strict single-song mutual exclusion.
    /// Does NOT change the UI browse source (`self.settings.playback_backend`).
    pub fn activate_playing_backend(&mut self, target: PlaybackBackend) {
        self.activate_playing_backend_ex(target, false);
    }

    pub(in crate::app_ui) fn activate_playing_backend_ex(&mut self, target: PlaybackBackend, preserve_hybrid_queue: bool) {
        let prev = self.effective_playing_backend();
        self.stop_other_playback_engines(target);
        if target != PlaybackBackend::NetEase {
            self.clear_netease_personal_fm();
        }
        self.playing_backend = Some(target);
        set_active_playing_backend(target);
        self.sync_am_exclusive_config();
        if target == PlaybackBackend::ExternalSmtc {
            smtc::disable_publisher();
            self.smtc_pub_thumb_key.clear();
            smtc::reset_consumer_session();
            SMTC_POLL_RESET_SEQ.fetch_add(1, std::sync::atomic::Ordering::Release);
        }
        if !preserve_hybrid_queue {
            self.hybrid_queue_active = false;
            self.hybrid_queue.clear();
            self.hybrid_original_queue.clear();
            self.hybrid_queue_index = 0;
            self.hybrid_queue_ver = self.hybrid_queue_ver.wrapping_add(1);
            native_player::set_repeat_mode(self.repeat_mode);
            spotify_player::set_repeat_mode(self.repeat_mode);
            am_agent::set_desired_repeat_mode(self.repeat_mode);
            web_am_player::set_desired_repeat_mode(self.repeat_mode);
        }
        if prev != target {
            if !preserve_hybrid_queue {
                self.play_next_queue.clear();
                self.play_next_queue_ver = self.play_next_queue_ver.wrapping_add(1);
            }
            self.smtc_optimistic_seek = None;
            self.seek_antibounce_lock = None;
            self.optimistic_pause_until = None;
            self.post_resume_sync_until = None;
            self.smtc_anchor_calibrated = false;
            self.last_smtc_timeline_univ = 0;
            self.last_agent_seq = am_agent::state_seq();
            self.last_native_seq = native_player::state_seq();
        }
    }

    pub(in crate::app_ui) fn compute_queue_sig(&self) -> (u8, u64, u64, usize, u64, bool, u64, usize) {
        let playing_be = self.effective_playing_backend();
        let (be_tag, seq) = match playing_be {
            PlaybackBackend::AppleMusicNative => (0u8, am_agent::state_seq()),
            PlaybackBackend::AppleMusicWeb => (1u8, web_am_player::state_seq()),
            PlaybackBackend::NetEase => (2u8, native_player::state_seq()),
            PlaybackBackend::QQMusic => (3u8, native_player::state_seq()),
            PlaybackBackend::ExternalSmtc => (4u8, 0),
            PlaybackBackend::Local => (5u8, native_player::state_seq()),
            PlaybackBackend::Bilibili => (6u8, native_player::state_seq()),
            PlaybackBackend::Spotify => (7u8, spotify_player::state_seq()),
            PlaybackBackend::CustomSource => (8u8, native_player::state_seq()),
            PlaybackBackend::KuGou => (9u8, native_player::state_seq()),
        };
        (
            be_tag,
            seq,
            self.play_next_queue_ver,
            self.play_next_queue.len(),
            self.lyrics_queue_version,
            self.hybrid_queue_active,
            self.hybrid_queue_ver,
            self.hybrid_queue_index,
        )
    }

    pub(in crate::app_ui) fn base_queue_tracks(&self) -> Vec<AgentTrackInput> {
        if self.hybrid_queue_active && !self.hybrid_queue.is_empty() {
            self.hybrid_queue.clone()
        } else {
            #[cfg(test)]
            if let Some(ref q) = self.test_base_queue {
                return q.clone();
            }
            let playing_be = self.effective_playing_backend();
            match playing_be {
                PlaybackBackend::NetEase
                | PlaybackBackend::QQMusic
                | PlaybackBackend::KuGou
                | PlaybackBackend::Local
                | PlaybackBackend::Bilibili
                | PlaybackBackend::CustomSource => native_player::get_queue_tracks(),
                PlaybackBackend::AppleMusicWeb => web_am_player::get_queue_tracks(),
                PlaybackBackend::Spotify => spotify_player::get_queue_tracks(),
                PlaybackBackend::AppleMusicNative => am_agent::get_queue_tracks(),
                PlaybackBackend::ExternalSmtc => Vec::new(),
            }
        }
    }

    pub(in crate::app_ui) fn active_queue_tracks_with_offset(&self) -> (Vec<AgentTrackInput>, usize, Vec<AgentTrackInput>) {
        let base = self.base_queue_tracks();
        let (combined, insert_at) = combine_queue_with_play_next(
            base.clone(),
            &self.play_next_queue,
            self.smtc.adam_id.as_deref(),
            &self.smtc.title,
            &self.smtc.artist,
        );
        (combined, insert_at, base)
    }

    /// Returns a zero-copy `Arc<[AgentTrackInput]>` snapshot of the active queue,
    /// refreshing strictly when backend/engine `state_seq()`, `play_next_queue`, `hybrid_queue`,
    /// or `lyrics_queue_version` changes (zero periodic 750ms expiry clones!).
    pub fn active_queue_tracks_cached(&mut self) -> std::sync::Arc<[AgentTrackInput]> {
        let sig = self.compute_queue_sig();
        if self.cached_queue_sig == sig {
            return std::sync::Arc::clone(&self.cached_queue_tracks);
        }
        let fresh: std::sync::Arc<[AgentTrackInput]> = std::sync::Arc::from(self.active_queue_tracks());
        self.cached_queue_sig = sig;
        self.cached_queue_tracks = std::sync::Arc::clone(&fresh);
        fresh
    }

    pub fn active_queue_tracks(&self) -> Vec<AgentTrackInput> {
        let base = self.base_queue_tracks();
        combine_queue_with_play_next(
            base,
            &self.play_next_queue,
            self.smtc.adam_id.as_deref(),
            &self.smtc.title,
            &self.smtc.artist,
        )
        .0
    }

    /// Switches the active browse (and idle playing) backend to a dynamically registered
    /// third-party `MusicSource` plugin [`backends::BackendId`].
    pub fn switch_plugin_backend(&mut self, id: backends::BackendId) {
        let Some(handle) = backends::backend_by_id(id) else {
            self.set_banner("该插件音源当前未启用或已卸载".to_string(), true);
            return;
        };
        if get_active_playback_backend_id() == id {
            return;
        }
        let display_name = handle.display_name().to_string();
        if self.settings.playback_backend != PlaybackBackend::CustomSource {
            self.switch_playback_backend(PlaybackBackend::CustomSource);
        } else {
            self.clear_page_mem_cache();
            self.home_sections.clear();
            self.home_shelves.clear();
            self.home_shelves_rev = self.home_shelves_rev.wrapping_add(1);
            self.search_songs.clear();
            self.search_artists.clear();
            self.search_albums.clear();
            self.search_playlists.clear();
            self.search_results_rev = self.search_results_rev.wrapping_add(1);
            self.search_completed_query.clear();
            self.last_dispatched_query.clear();
        }
        set_active_playback_backend_id(id);
        if !self.has_active_playback() && !self.playback_loading {
            set_active_playing_backend_id(id);
        }
        self.plugins_ui.bump_rev();
        if self.wake_hwnd != 0 {
            self.fetch_home_charts();
        }
        self.set_banner(format!("已切换播放后端：{display_name}"), false);
    }

    pub fn switch_playback_backend(&mut self, next: PlaybackBackend) {
        let prev = self.settings.playback_backend;
        let prev_playing = self.effective_playing_backend();
        if prev == next
            && !get_active_playback_backend_id().is_plugin()
            && !(next == PlaybackBackend::ExternalSmtc
                && prev_playing != PlaybackBackend::ExternalSmtc)
        {
            return;
        }
        // Switching into External SMTC must ALWAYS take over immediately: stop internal engines,
        // disable AM-Light's own SMTC publisher, clear any Apple-only consumer session, and poll
        // any external media player right away instead of staying pinned to the old engine!
        let takeover_external = next == PlaybackBackend::ExternalSmtc;
        if takeover_external {
            self.stop_other_playback_engines(PlaybackBackend::ExternalSmtc);
        }
        // Seamless source switching for managed sources: if a track is loaded or playing, NEVER
        // interrupt audio, lyrics, progress bar, or the existing playlist queue — keep
        // `playing_backend` pinned to the active engine until the user clicks Play in the new source!
        let keep_playing = !takeover_external
            && (self.has_active_playback()
                || self.playback_loading
                || am_agent::is_agent_active()
                || native_player::is_active()
                || web_am_player::is_active()
                || spotify_player::is_active());

        let saved_vol = self.settings.playback_volume.clamp(0.0, 1.0);
        self.cover_return_anim = None;
        self.settings.playback_backend = next;
        sync_backend_runtime_globals(&self.settings);
        if keep_playing {
            self.playing_backend = Some(prev_playing);
            set_active_playing_backend(prev_playing);
        } else {
            self.playing_backend = if takeover_external {
                Some(PlaybackBackend::ExternalSmtc)
            } else {
                None
            };
            set_active_playing_backend(next);
        }
        self.sync_am_exclusive_config();
        if takeover_external {
            smtc::disable_publisher();
            self.smtc_pub_thumb_key.clear();
            smtc::reset_consumer_session();
            SMTC_POLL_RESET_SEQ.fetch_add(1, std::sync::atomic::Ordering::Release);
            if self.wake_hwnd != 0 {
                let tx = self.tx.clone();
                let hwnd = self.wake_hwnd;
                self.rt.spawn(async move {
                    let snap = tokio::task::spawn_blocking(|| {
                        smtc::get_smtc_state_for(SmtcSessionFilter::AnyExternal)
                    })
                    .await
                    .unwrap_or_default();
                    let _ = tx.send(AsyncMsg::PlaybackUpdated(snap));
                    Self::post_ui_wake(hwnd);
                });
            }
        }
        if self.wake_hwnd != 0 {
            self.save_settings();
        }
        am_agent::set_saved_volume(saved_vol);
        native_player::set_saved_volume(saved_vol);
        web_am_player::set_saved_volume(saved_vol);
        spotify_player::set_saved_volume(saved_vol);
        if !keep_playing {
            if let SleepTimerMode::EndOfTrack { ref mut armed_track_key } = self.sleep_timer {
                armed_track_key.clear();
                native_player::set_stop_after_current(true);
            } else {
                native_player::set_stop_after_current(false);
            }
        }
        if next == PlaybackBackend::AppleMusicWeb && web_am_player::get_status().running {
            self.rt.spawn(async move {
                let _ = web_am_player::control("volume", Some(saved_vol)).await;
            });
        }
        if next == PlaybackBackend::Spotify && spotify_player::get_status().running {
            let sp_tok = non_empty_opt(&self.settings.spotify_token);
            self.rt.spawn(async move {
                let _ = spotify_player::control("volume", Some(saved_vol), sp_tok.as_deref()).await;
            });
        }
        self.netease_qr = None;
        self.qq_qr_create_seq = self.qq_qr_create_seq.wrapping_add(1);
        self.qq_qr_session = None;
        self.qq_qr_art_key = None;
        self.qq_qr_poll_in_flight = false;
        self.bili_qr = None;
        self.kugou_qr = None;
        self.nas_editor.focused_field = None;
        self.context_menu = None;
        if let Some(ap) = self.artist_picker_modal.take() {
            self.closing_artist_picker_modal = Some(ap);
        }
        self.show_more_popover = false;
        self.show_queue_popover = false;
        self.show_output_device_popover = false;
        if next != PlaybackBackend::NetEase {
            self.clear_netease_personal_fm();
        }

        if !keep_playing {
            self.playback_loading = false;
            self.playback_loading_started = None;
            self.playback_loading_track_id = None;
            self.playback_loading_container_id = None;
            self.smtc = SmtcState {
                volume: Some(saved_vol),
                ..Default::default()
            };
            smtc::disable_publisher();
            self.smtc_pub_thumb_key.clear();
            self.playhead_anchor_sec = 0.0;
            self.playhead_anchor_inst = Instant::now();
            self.smtc_optimistic_seek = None;
            self.seek_antibounce_lock = None;
            self.optimistic_pause_until = None;
            self.post_resume_sync_until = None;
            self.attach_current_lyrics(None);
            self.current_lyrics_key.clear();
            self.latched_lyrics_clarity_track_key.clear();
            self.lyrics_loading = false;
            self.lyrics_view.invalidate_layout_cache();
            self.last_agent_seq = am_agent::state_seq();
            self.last_native_seq = native_player::state_seq();
            self.play_next_queue.clear();
            self.play_next_queue_ver = self.play_next_queue_ver.wrapping_add(1);
            self.hybrid_queue_active = false;
            self.hybrid_queue.clear();
            self.hybrid_original_queue.clear();
            self.hybrid_queue_index = 0;
            self.hybrid_queue_ver = self.hybrid_queue_ver.wrapping_add(1);
            native_player::set_repeat_mode(self.repeat_mode);
            spotify_player::set_repeat_mode(self.repeat_mode);
            am_agent::set_desired_repeat_mode(self.repeat_mode);
            web_am_player::set_desired_repeat_mode(self.repeat_mode);
        }

        // Clear catalog caches so pages cleanly reload with the new backend's content
        self.home_shelves.clear();
        self.browse_shelves.clear();
        self.radio_shelves.clear();
        self.home_sections.clear();
        self.browse_sections.clear();
        self.expanded_shelf_ids.clear();
        self.expanded_shelves_rev = self.expanded_shelves_rev.wrapping_add(1);
        self.recent_history_bundle = PlayHistoryBundle::default();
        self.active_history_tab = if next.is_apple_music() {
            PlayHistoryTab::RecentContainers
        } else {
            PlayHistoryTab::RecentTracks
        };
        self.recent_history_rev = self.recent_history_rev.wrapping_add(1);
        self.home_albums.clear();
        self.home_playlists.clear();
        self.home_songs.clear();
        self.radio_cards.clear();
        self.home_shelves_rev = self.home_shelves_rev.wrapping_add(1);
        self.browse_shelves_rev = self.browse_shelves_rev.wrapping_add(1);
        self.radio_shelves_rev = self.radio_shelves_rev.wrapping_add(1);
        self.home_fallback_rev = self.home_fallback_rev.wrapping_add(1);
        self.radio_cards_rev = self.radio_cards_rev.wrapping_add(1);
        self.cancel_in_flight_search();
        self.abort_pending_detail_fetch();
        self.abort_pending_track_motion_probe();
        self.search_artists.clear();
        self.search_albums.clear();
        self.search_playlists.clear();
        self.search_songs.clear();
        self.search_local_cards.clear();
        self.search_local_songs.clear();
        self.search_results_rev = self.search_results_rev.wrapping_add(1);
        self.search_completed_query.clear();
        self.search_error = None;
        self.last_dispatched_query.clear();
        self.lib_cards.clear();
        self.lib_songs.clear();
        self.lib_cards_rev = self.lib_cards_rev.wrapping_add(1);
        self.lib_songs_rev = self.lib_songs_rev.wrapping_add(1);
        self.bump_sidebar_epoch();
        self.sidebar_playlists =
            Self::restore_sidebar_playlists_from_cache(&self.settings, &self.playlist_cache, next);
        self.clear_page_mem_cache();
        self.lyrics_queue_version = self.lyrics_queue_version.wrapping_add(1);
        self.detail_data = None;
        self.detail_data_rev = self.detail_data_rev.wrapping_add(1);
        self.detail_loading = false;
        self.pending_detail_artwork = None;
        self.pending_detail_motion_url = None;
        self.failed_art.clear();
        self.art_attempted_dims.clear();
        self.pending_art_uploads.clear();
        self.pending_art_bytes.clear();
        self.smtc_catalog_cache.clear();
        self.enriched_adam_ids.clear();
        self.track_motion_urls.clear();
        self.pending_motion_tracks.clear();
        self.last_lyrics_motion_url = None;
        self.last_detail_motion_url = None;
        self.visible_home_motion_urls.clear();
        self.visible_home_motion_targets.clear();
        self.prefetch_home_motion_targets.clear();
        self.rendered_home_motion_urls.clear();
        self.rendered_home_motion_cards.clear();
        self.motion_fade_alphas.clear();
        self.last_card_motion_seqs.clear();
        self.settled_home_baseline_valid = false;
        self.motion_art.sync_visible_urls(&[]);
        self.motion_art.sync_prefetch_urls(&[]);
        self.motion_art.set_slot("lyrics_cover", None, false);
        self.motion_art.set_slot("detail_hero", None, false);
        if !next.supports_motion_artwork() {
            self.motion_art.set_global_enabled(false);
        } else {
            self.motion_art
                .set_global_enabled(self.settings.motion_artwork_enabled && !self.settings.reduce_motion);
        }

        // Clean up cross-backend invalid detail routes from navigation history and detail history cache
        self.nav_history
            .retain(|entry| Self::is_route_compatible_with_backend(&entry.route, next));
        self.nav_history.dedup_by(|b, a| a.route == b.route);
        let next_prefix = format!("{next:?}:");
        self.detail_history_cache.retain(|(k, d, _)| {
            k.starts_with(&next_prefix)
                && Self::is_detail_kind_compatible_with_backend(&d.kind, next)
        });
        if matches!(self.route, PageRoute::ContainerDetail { .. })
            || !Self::is_route_compatible_with_backend(&self.route, next)
        {
            self.route = PageRoute::Home;
            self.sync_fullscreen_eligibility();
            self.scroll_y = 0.0;
            self.scroll_target_y = 0.0;
            self.scroll_vel_y = 0.0;
        }
        while self
            .nav_history
            .last()
            .is_some_and(|e| e.route == self.route)
        {
            self.nav_history.pop();
        }

        // Kick off fresh catalog + library fetches for the new backend
        self.fetch_home_charts();
        self.fetch_radio_mixes();
        self.fetch_sidebar_playlists();
        self.schedule_background_prewarm();
        match next {
            PlaybackBackend::NetEase => {
                if !self.settings.netease_cookie.is_empty() {
                    self.verify_netease_account_async(self.settings.netease_cookie.clone());
                }
            }
            PlaybackBackend::QQMusic => {
                if !self.settings.qq_cookie.is_empty() {
                    self.verify_qq_account_async(self.settings.qq_cookie.clone(), false);
                }
            }
            PlaybackBackend::KuGou => {
                if kugou_api::parse_kugou_cookie(&self.settings.kugou_cookie).has_auth() {
                    self.verify_kugou_account_async(self.settings.kugou_cookie.clone(), false);
                }
            }
            PlaybackBackend::Bilibili => {
                if !self.settings.bili_cookie.is_empty() {
                    self.verify_bili_account_async(self.settings.bili_cookie.clone(), false);
                }
            }
            PlaybackBackend::AppleMusicWeb => {
                self.web_am_status = web_am_player::get_status();
            }
            PlaybackBackend::Spotify => {
                self.spotify_status = spotify_player::get_status();
                if !self.settings.spotify_token.trim().is_empty() || spotify_api::has_saved_session() {
                    self.verify_spotify_account_async(self.settings.spotify_token.clone(), false);
                }
            }
            PlaybackBackend::AppleMusicNative => {
                self.refresh_amp_compat_async(false);
            }
            _ => {}
        }

        self.set_banner(
            format!("已切换播放后端：{}", next.display_name()),
            false,
        );
    }

    pub fn verify_netease_account_async(&self, cookie: String) {
        let tx = self.tx.clone();
        let hwnd = self.wake_hwnd;
        self.rt.spawn(async move {
            if let Ok(info) = netease_api::verify_account(&cookie).await {
                let _ = tx.send(AsyncMsg::NetEaseAccountVerified { cookie, info });
                Self::post_ui_wake(hwnd);
            }
        });
    }

    pub fn verify_qq_account_async(&self, cookie: String, show_error_banner: bool) {
        let tx = self.tx.clone();
        let hwnd = self.wake_hwnd;
        self.rt.spawn(async move {
            match qq_api::verify_account(&cookie).await {
                Ok(info) => {
                    let _ = tx.send(AsyncMsg::QQAccountVerified { cookie, info });
                    Self::post_ui_wake(hwnd);
                }
                Err(e) => {
                    let _ = tx.send(AsyncMsg::QQAccountVerified {
                        cookie,
                        info: qq_api::QQAccountInfo {
                            logged_in: false,
                            message: e.clone(),
                            ..Default::default()
                        },
                    });
                    if show_error_banner {
                        let _ = tx.send(AsyncMsg::BannerError(format!("验证 QQ 音乐账号失败: {e}")));
                    }
                    Self::post_ui_wake(hwnd);
                }
            }
        });
    }

    pub fn apply_pasted_netease_cookie(&mut self, raw: &str) -> bool {
        let norm = netease_api::normalize_netease_cookie(raw);
        if !netease_api::has_music_u_cookie(&norm) {
            return false;
        }
        self.settings.netease_cookie = norm.clone();
        self.bump_sidebar_epoch();
        self.netease_account.logged_in = true;
        self.netease_account.message = "已保存网易云 Cookie，正在验证账号并同步歌单...".to_string();
        self.save_settings();
        self.netease_qr = None;
        self.verify_netease_account_async(norm);
        self.set_banner("已保存网易云 Cookie，正在验证账号并同步歌单...".to_string(), false);
        true
    }

    pub fn apply_pasted_qq_cookie(&mut self, raw: &str) -> bool {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return false;
        }
        let diag = qq_api::inspect_qq_cookie(trimmed);
        if !diag.has_keyst {
            self.set_banner(
                "Cookie 缺少 HttpOnly 的 qm_keyst / qqmusic_key（document.cookie 会省略该字段），请改用「QQ/微信扫码登录」或从 DevTools Network 复制完整 Cookie 请求头".to_string(),
                true,
            );
            return false;
        }
        let (uin, _) = qq_api::parse_qq_cookie_fields(trimmed);
        self.settings.qq_cookie = trimmed.to_string();
        if !uin.is_empty() {
            self.settings.qq_uin = uin;
        }
        self.bump_sidebar_epoch();
        sync_backend_runtime_globals(&self.settings);
        self.qq_qr_create_seq = self.qq_qr_create_seq.wrapping_add(1);
        self.qq_qr_session = None;
        self.qq_qr_art_key = None;
        self.qq_qr_poll_in_flight = false;
        self.qq_account.logged_in = false;
        self.qq_account.message = "已保存 QQ 音乐 Cookie，正在验证账号并同步歌单...".to_string();
        self.save_settings();
        self.verify_qq_account_async(trimmed.to_string(), true);
        self.set_banner("已保存 QQ 音乐 Cookie，正在同步个人歌单...".to_string(), false);
        true
    }

    pub fn verify_kugou_account_async(&self, cookie: String, show_error_banner: bool) {
        let tx = self.tx.clone();
        let hwnd = self.wake_hwnd;
        self.rt.spawn(async move {
            match kugou_api::verify_account(&cookie).await {
                Ok(info) => {
                    if show_error_banner {
                        if info.logged_in {
                            let _ = tx.send(AsyncMsg::BannerNotice(info.message.clone()));
                        } else if !info.message.trim().is_empty() {
                            let _ = tx.send(AsyncMsg::BannerError(info.message.clone()));
                        }
                    }
                    let _ = tx.send(AsyncMsg::KuGouAccountVerified { cookie, info });
                    Self::post_ui_wake(hwnd);
                }
                Err(e) => {
                    let _ = tx.send(AsyncMsg::KuGouAccountVerified {
                        cookie,
                        info: kugou_api::KuGouAccountInfo {
                            logged_in: false,
                            message: e.clone(),
                            ..Default::default()
                        },
                    });
                    if show_error_banner {
                        let _ = tx.send(AsyncMsg::BannerError(format!("验证酷狗账号失败: {e}")));
                    }
                    Self::post_ui_wake(hwnd);
                }
            }
        });
    }

    pub fn apply_pasted_kugou_cookie(&mut self, raw: &str) -> bool {
        let norm = kugou_api::normalize_kugou_cookie(raw);
        if norm.is_empty() {
            return false;
        }
        let auth = kugou_api::parse_kugou_cookie(&norm);
        self.settings.kugou_cookie = norm.clone();
        if auth.userid > 0 {
            self.settings.kugou_uid = auth.userid;
        }
        if !auth.dfid.is_empty() {
            self.settings.kugou_dfid = auth.dfid;
        }
        if !auth.mid.is_empty() {
            self.settings.kugou_mid = auth.mid;
        }
        self.bump_sidebar_epoch();
        sync_backend_runtime_globals(&self.settings);
        self.kugou_qr = None;
        self.kugou_account.message = "已保存酷狗 Cookie，正在验证账号并同步歌单...".to_string();
        self.save_settings();
        self.verify_kugou_account_async(norm, true);
        self.set_banner("已保存酷狗 Cookie，正在验证账号并同步歌单...".to_string(), false);
        true
    }

    pub fn verify_bili_account_async(&self, cookie: String, show_error_banner: bool) {
        let tx = self.tx.clone();
        let hwnd = self.wake_hwnd;
        self.rt.spawn(async move {
            match bilibili_api::verify_account(&cookie).await {
                Ok(info) => {
                    let _ = tx.send(AsyncMsg::BiliAccountVerified { cookie, info });
                    Self::post_ui_wake(hwnd);
                }
                Err(e) => {
                    let _ = tx.send(AsyncMsg::BiliAccountVerified {
                        cookie,
                        info: bilibili_api::BiliAccountInfo {
                            logged_in: false,
                            message: e.clone(),
                            ..Default::default()
                        },
                    });
                    if show_error_banner {
                        let _ = tx.send(AsyncMsg::BannerError(format!("验证 B 站账号失败: {e}")));
                    }
                    Self::post_ui_wake(hwnd);
                }
            }
        });
    }

    pub fn apply_pasted_bili_cookie(&mut self, raw: &str) -> bool {
        let trimmed = raw.trim();
        if trimmed.is_empty()
            || (!trimmed.contains("SESSDATA=") && !trimmed.contains("DedeUserID="))
        {
            return false;
        }
        self.settings.bili_cookie = trimmed.to_string();
        self.bump_sidebar_epoch();
        sync_backend_runtime_globals(&self.settings);
        self.bili_qr = None;
        self.kugou_qr = None;
        self.bili_account.message = "已保存 B 站 Cookie，正在验证账号并同步收藏夹...".to_string();
        self.save_settings();
        self.verify_bili_account_async(trimmed.to_string(), true);
        self.set_banner("已保存 B 站 Cookie，正在验证账号并同步收藏夹...".to_string(), false);
        true
    }

    pub fn normalize_spotify_bearer_token(raw: &str) -> String {
        let mut s = raw.trim();
        if let Some(rest) = s
            .strip_prefix("Authorization:")
            .or_else(|| s.strip_prefix("authorization:"))
        {
            s = rest.trim();
        }
        if let Some(rest) = s
            .strip_prefix("Bearer ")
            .or_else(|| s.strip_prefix("bearer "))
        {
            s = rest.trim();
        }
        s = s.trim_matches(|c| matches!(c, '"' | '\'' | ';' | '\r' | '\n'));
        s.trim().to_string()
    }

    pub fn verify_spotify_account_async(&self, token: String, show_error_banner: bool) {
        let parsed = spotify_api::parse_spotify_credential(&token);
        let has_dpapi = spotify_api::has_saved_session();
        let auth_epoch = self.spotify_auth_epoch;
        let tx = self.tx.clone();
        let hwnd = self.wake_hwnd;
        self.rt.spawn(async move {
            let res = match parsed {
                spotify_api::auth::ParsedSpotifyCredential::Cookie(raw_cookie) => {
                    spotify_api::apply_user_cookie(&raw_cookie).await
                }
                spotify_api::auth::ParsedSpotifyCredential::BearerToken(clean) => {
                    spotify_api::verify_account(&clean).await
                }
                spotify_api::auth::ParsedSpotifyCredential::Invalid if has_dpapi => {
                    spotify_api::verify_account("").await
                }
                spotify_api::auth::ParsedSpotifyCredential::Invalid => return,
            };
            match res {
                Ok(info) => {
                    let _ = tx.send(AsyncMsg::SpotifyAccountVerified {
                        token,
                        auth_epoch,
                        info,
                    });
                    Self::post_ui_wake(hwnd);
                }
                Err(e) => {
                    let _ = tx.send(AsyncMsg::SpotifyAccountVerified {
                        token,
                        auth_epoch,
                        info: spotify_api::SpotifyAccountInfo {
                            logged_in: false,
                            message: e.clone(),
                            ..Default::default()
                        },
                    });
                    if show_error_banner {
                        let _ = tx.send(AsyncMsg::BannerError(e));
                    }
                    Self::post_ui_wake(hwnd);
                }
            }
        });
    }

    pub fn extract_spotify_sp_dc(raw: &str) -> Option<String> {
        let lower = raw.to_ascii_lowercase();
        let pos = lower.find("sp_dc=")?;
        let after = &raw[pos + 6..];
        let val = after
            .split(|c: char| c == ';' || c.is_whitespace() || c == '"' || c == '\'')
            .next()
            .unwrap_or("")
            .trim();
        if val.len() >= 20 {
            Some(format!("sp_dc={val}"))
        } else {
            None
        }
    }

    pub(in crate::app_ui) fn is_spotify_cookie_secret(raw: &str) -> bool {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return false;
        }
        trimmed.to_ascii_lowercase().starts_with("sp_dc=")
            || matches!(
                spotify_api::auth::parse_spotify_credential(trimmed),
                spotify_api::auth::ParsedSpotifyCredential::Cookie(_)
            )
    }

    pub fn apply_pasted_spotify_token(&mut self, raw: &str) -> bool {
        let (clean, is_sp_dc) = if let Some(sp_dc) = Self::extract_spotify_sp_dc(raw) {
            (sp_dc, true)
        } else {
            match spotify_api::auth::parse_spotify_credential(raw) {
                spotify_api::auth::ParsedSpotifyCredential::Cookie(cookie) => (cookie, true),
                spotify_api::auth::ParsedSpotifyCredential::BearerToken(tok) => (tok, false),
                spotify_api::auth::ParsedSpotifyCredential::Invalid => {
                    let tok = Self::normalize_spotify_bearer_token(raw);
                    if tok.len() < 20 || tok.chars().any(char::is_whitespace) {
                        return false;
                    }
                    (tok, false)
                }
            }
        };
        // When live (`wake_hwnd != 0`), never persist plaintext `sp_dc` cookies (incl. bare `AQ...`)
        // in `settings.spotify_token`; pass directly to `verify_spotify_account_async` which seals it in Windows DPAPI.
        if !is_sp_dc || self.wake_hwnd == 0 {
            self.settings.spotify_token = clean.clone();
        } else if Self::is_spotify_cookie_secret(&self.settings.spotify_token) {
            self.settings.spotify_token.clear();
        }
        self.bump_sidebar_epoch();
        self.spotify_auth_epoch = self.spotify_auth_epoch.wrapping_add(1);
        self.spotify_token_box_focused = false;
        let msg = if is_sp_dc {
            "已保存 Spotify sp_dc 凭据，正在验证账号并同步曲库..."
        } else {
            "已保存 Spotify 令牌，正在验证账号并同步曲库..."
        };
        self.spotify_account = Some(spotify_api::SpotifyAccountInfo {
            logged_in: false,
            user_id: self.settings.spotify_user_id.clone(),
            display_name: self.settings.spotify_display_name.clone(),
            is_premium: self.settings.spotify_is_premium,
            message: msg.to_string(),
            ..Default::default()
        });
        if !is_sp_dc || self.wake_hwnd == 0 {
            self.save_settings();
        }
        if self.wake_hwnd != 0 {
            self.verify_spotify_account_async(clean, true);
        }
        self.set_banner(msg.to_string(), false);
        true
    }

    pub fn apply_captured_spotify_token(&mut self, raw: &str) -> bool {
        let (clean, is_cookie) = match spotify_api::auth::parse_spotify_credential(raw) {
            spotify_api::auth::ParsedSpotifyCredential::Cookie(cookie) => (cookie, true),
            spotify_api::auth::ParsedSpotifyCredential::BearerToken(tok) => (tok, false),
            spotify_api::auth::ParsedSpotifyCredential::Invalid => {
                if let Some(sp_dc) = Self::extract_spotify_sp_dc(raw) {
                    (sp_dc, true)
                } else {
                    let tok = Self::normalize_spotify_bearer_token(raw);
                    if tok.len() < 20 || tok.chars().any(char::is_whitespace) {
                        return false;
                    }
                    (tok, false)
                }
            }
        };
        if is_cookie {
            // Never persist plaintext `sp_dc` cookies (including multi-cookie CDP captures or bare `AQ...`)
            // into `settings.spotify_token` / `settings_v2.json`.
            if Self::is_spotify_cookie_secret(&self.settings.spotify_token) {
                self.settings.spotify_token.clear();
                self.save_settings();
            }
            self.bump_sidebar_epoch();
            self.spotify_auth_epoch = self.spotify_auth_epoch.wrapping_add(1);
            if self.wake_hwnd != 0 {
                self.verify_spotify_account_async(clean, false);
            }
            return true;
        }
        if self.settings.spotify_token == clean {
            return false;
        }
        self.settings.spotify_token = clean.clone();
        self.bump_sidebar_epoch();
        self.spotify_auth_epoch = self.spotify_auth_epoch.wrapping_add(1);
        self.save_settings();
        if self.wake_hwnd != 0 {
            self.verify_spotify_account_async(clean, false);
        }
        true
    }

    pub fn scan_local_library(&mut self, force_rescan: bool) {
        let sources = self.settings.local_sources.clone();
        let tx = self.tx.clone();
        let hwnd = self.wake_hwnd;
        self.local_scanning = true;
        let is_local_backend = self.settings.playback_backend == PlaybackBackend::Local;
        let g_home = if is_local_backend {
            Some(InFlightGuard::acquire(&self.home_in_flight, hwnd))
        } else {
            None
        };
        let g_browse = if is_local_backend {
            Some(InFlightGuard::acquire(&self.browse_in_flight, hwnd))
        } else {
            None
        };
        self.rt.spawn(async move {
            let (_gh, _gb) = (g_home, g_browse);
            match local_media::scan_and_fetch_home(&sources, force_rescan).await {
                Ok(bundle) => {
                    let _ = tx.send(AsyncMsg::LocalHomeLoaded(bundle));
                }
                Err(e) => {
                    let _ = tx.send(AsyncMsg::BannerError(format!("扫描本地/NAS 音乐库失败: {e}")));
                }
            }
            Self::post_ui_wake(hwnd);
        });
    }

    /// Patches local library tracks, cards, and active detail/now-playing views using online
    /// cover matches (`track_id -> artwork_url`), returning how many records updated.
    /// When `force_overwrite == false`, only fills missing (`None`) artworks.
    pub fn apply_local_covers_matched(&mut self, matched: &HashMap<String, String>) -> usize {
        self.apply_local_covers_matched_ex(matched, false)
    }

    pub fn apply_local_covers_matched_ex(
        &mut self,
        matched: &HashMap<String, String>,
        force_overwrite: bool,
    ) -> usize {
        if matched.is_empty() {
            return 0;
        }
        let mut updated = 0usize;
        let mut album_art: HashMap<String, String> = HashMap::new();
        let mut artist_art: HashMap<String, String> = HashMap::new();
        let mut folder_art: HashMap<String, String> = HashMap::new();

        for tr in &mut self.local_songs {
            if let Some(url) = matched.get(&tr.id) {
                if force_overwrite || tr.artwork_url.is_none() {
                    if tr.artwork_url.as_deref() != Some(url.as_str()) {
                        tr.artwork_url = Some(url.clone());
                        updated += 1;
                    }
                }
                let alb = tr.album_name.trim().to_lowercase();
                if !alb.is_empty() {
                    album_art.entry(alb).or_insert_with(|| url.clone());
                }
                let art = tr.artist_name.trim().to_lowercase();
                if !art.is_empty() {
                    artist_art.entry(art).or_insert_with(|| url.clone());
                }
                if let Some(path_str) = tr.id.strip_prefix("local:") {
                    if let Some(parent) = std::path::Path::new(path_str)
                        .parent()
                        .and_then(|p| p.file_name())
                        .and_then(|n| n.to_str())
                    {
                        let fk = parent.trim().to_lowercase();
                        if !fk.is_empty() {
                            folder_art.entry(fk).or_insert_with(|| url.clone());
                        }
                    }
                }
            }
        }

        let patch_cards = |cards: &mut [MediaCardItem], map: &HashMap<String, String>| -> usize {
            let mut n = 0usize;
            for c in cards.iter_mut() {
                if force_overwrite || c.artwork_url.is_none() {
                    let k = c.title.trim().to_lowercase();
                    if let Some(u) = map.get(&k).or_else(|| matched.get(&c.id)) {
                        if c.artwork_url.as_deref() != Some(u.as_str()) {
                            c.artwork_url = Some(u.clone());
                            n += 1;
                        }
                    }
                }
            }
            n
        };

        updated += patch_cards(&mut self.local_albums, &album_art);
        updated += patch_cards(&mut self.local_artists, &artist_art);
        updated += patch_cards(&mut self.local_folders, &folder_art);
        updated += patch_cards(&mut self.local_playlists, &album_art);

        if let Some(aid) = self.smtc.adam_id.as_deref() {
            if force_overwrite || self.smtc.artwork_url.is_none() {
                if let Some(u) = matched.get(aid) {
                    if self.smtc.artwork_url.as_deref() != Some(u.as_str()) {
                        self.smtc.artwork_url = Some(u.clone());
                        updated += 1;
                    }
                }
            }
        }

        let mut lib_songs_touched = false;
        for tr in &mut self.lib_songs {
            if force_overwrite || tr.artwork_url.is_none() {
                if let Some(u) = matched.get(&tr.id) {
                    if tr.artwork_url.as_deref() != Some(u.as_str()) {
                        tr.artwork_url = Some(u.clone());
                        lib_songs_touched = true;
                        updated += 1;
                    }
                }
            }
        }
        for tr in &mut self.home_songs {
            if force_overwrite || tr.artwork_url.is_none() {
                if let Some(u) = matched.get(&tr.id) {
                    if tr.artwork_url.as_deref() != Some(u.as_str()) {
                        tr.artwork_url = Some(u.clone());
                        updated += 1;
                    }
                }
            }
        }

        let mut lib_cards_touched = false;
        if self.settings.playback_backend == PlaybackBackend::Local {
            if patch_cards(&mut self.home_albums, &album_art) > 0 {
                self.home_fallback_rev = self.home_fallback_rev.wrapping_add(1);
                lib_cards_touched = true;
            }
            if patch_cards(&mut self.home_playlists, &folder_art) > 0 {
                self.home_fallback_rev = self.home_fallback_rev.wrapping_add(1);
                lib_cards_touched = true;
            }
            let _ = patch_cards(&mut self.sidebar_playlists, &folder_art);
            for (rk, cards) in &mut self.lib_cards {
                let map = match rk.as_str() {
                    "artists" => &artist_art,
                    "playlists" | "foryou" => &folder_art,
                    _ => &album_art,
                };
                if patch_cards(cards, map) > 0 {
                    lib_cards_touched = true;
                }
            }
        }

        if let Some(ref mut det) = self.detail_data {
            let mut det_touched = false;
            for tr in &mut det.tracks {
                if force_overwrite || tr.artwork_url.is_none() {
                    if let Some(u) = matched.get(&tr.id) {
                        if tr.artwork_url.as_deref() != Some(u.as_str()) {
                            tr.artwork_url = Some(u.clone());
                            det_touched = true;
                            updated += 1;
                        }
                    }
                }
            }
            if det.artwork_url.is_none() {
                if let Some(u) = det.tracks.iter().find_map(|t| t.artwork_url.clone()) {
                    det.artwork_url = Some(u);
                    det_touched = true;
                    updated += 1;
                }
            }
            if det_touched {
                self.detail_data_rev = self.detail_data_rev.wrapping_add(1);
            }
        }

        if updated > 0 {
            self.local_lib_rev = self.local_lib_rev.wrapping_add(1);
        }
        if lib_songs_touched {
            self.lib_songs_rev = self.lib_songs_rev.wrapping_add(1);
        }
        if lib_cards_touched {
            self.lib_cards_rev = self.lib_cards_rev.wrapping_add(1);
        }
        updated
    }

    pub(in crate::app_ui) fn enqueue_viewport_coverless_local_track(&mut self, tr: &AgentTrackInput) {
        if self.wake_hwnd == 0 || tr.artwork_url.is_some() {
            return;
        }
        let is_local = tr.id.starts_with("local:")
            || tr.id.starts_with("webdav:")
            || tr.id.starts_with("subsonic:");
        if !is_local {
            return;
        }
        if self.local_viewport_cover_enqueued.len() >= 4096
            || self.local_viewport_cover_pending.len() >= 96
        {
            return;
        }
        if self.local_viewport_cover_enqueued.insert(tr.id.clone()) {
            self.local_viewport_cover_pending.push_back(tr.clone());
        }
    }

    pub(in crate::app_ui) fn enqueue_viewport_coverless_local_card(&mut self, item: &MediaCardItem) {
        if self.wake_hwnd == 0 || item.artwork_url.is_some() {
            return;
        }
        let is_local_card = item.kind.starts_with("local-")
            || item.kind.starts_with("webdav-")
            || item.kind.starts_with("subsonic-");
        if !is_local_card || self.local_viewport_cover_enqueued.len() >= 4096 {
            return;
        }
        let sentinel = format!("card:{}", item.id);
        if !self.local_viewport_cover_enqueued.insert(sentinel) {
            return;
        }
        let title_low = item.title.trim().to_lowercase();
        if title_low.is_empty() {
            return;
        }
        let found = self.local_songs.iter().find(|t| {
            t.artwork_url.is_none()
                && if item.kind.contains("artist") {
                    t.artist_name.trim().to_lowercase() == title_low
                } else if item.kind.contains("folder") {
                    t.id.strip_prefix("local:")
                        .and_then(|p| std::path::Path::new(p).parent())
                        .and_then(|p| p.file_name())
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.trim().to_lowercase() == title_low)
                } else {
                    t.album_name.trim().to_lowercase() == title_low
                }
        });
        if let Some(tr) = found.cloned() {
            self.enqueue_viewport_coverless_local_track(&tr);
        }
    }

    pub(in crate::app_ui) fn maybe_flush_viewport_local_covers(&mut self) {
        if self.wake_hwnd == 0
            || self.local_viewport_cover_inflight
            || self.local_viewport_cover_pending.is_empty()
            || self.has_active_scroll_or_drag()
        {
            return;
        }
        if self.local_viewport_cover_last_flush.elapsed() < std::time::Duration::from_millis(600) {
            return;
        }
        let mut batch_tracks: Vec<AgentTrackInput> = Vec::with_capacity(12);
        while batch_tracks.len() < 12 {
            let Some(tr) = self.local_viewport_cover_pending.pop_front() else {
                break;
            };
            // Skip tracks whose cover was already filled by an earlier streaming batch
            let already_filled = self
                .local_songs
                .iter()
                .find(|s| s.id == tr.id)
                .is_some_and(|s| s.artwork_url.is_some());
            if !already_filled {
                batch_tracks.push(tr);
            }
        }
        if batch_tracks.is_empty() {
            return;
        }
        self.local_viewport_cover_inflight = true;
        self.local_viewport_cover_last_flush = Instant::now();
        let tx = self.tx.clone();
        let tx_done = self.tx.clone();
        let hwnd = self.wake_hwnd;
        self.rt.spawn(async move {
            let _ = local_media::match_online_covers_for_tracks_streaming(
                &batch_tracks,
                12,
                move |matched| {
                    if !matched.is_empty() {
                        let _ = tx.send(AsyncMsg::LocalCoversMatched(matched));
                        Self::post_ui_wake(hwnd);
                    }
                },
            )
            .await;
            let _ = tx_done.send(AsyncMsg::LocalViewportCoversFinished);
            Self::post_ui_wake(hwnd);
        });
    }

    /// Zero-clone cached filtered local songs (`Arc<[AgentTrackInput]>`), backed by a lazily
    /// precomputed lowercase search haystack keyed by `(local_lib_rev, len, ptr, endpoints)`.
    pub fn filtered_local_songs_arc(&self) -> std::sync::Arc<[AgentTrackInput]> {
        let sig = track_slice_o1_sig(&self.local_songs, self.local_lib_rev);
        let q = self.local_filter_query.trim().to_lowercase();
        let mut cache = self.cached_local_search.borrow_mut();
        if let Some((ref cached_sig, ref cached_q)) = cache.songs_key {
            if *cached_sig == sig && *cached_q == q {
                return std::sync::Arc::clone(&cache.songs_arc);
            }
        }
        let filtered: std::sync::Arc<[AgentTrackInput]> = if q.is_empty() {
            std::sync::Arc::from(self.local_songs.as_slice())
        } else {
            if cache.index_sig != Some(sig) {
                cache.haystack.clear();
                cache.haystack.reserve(self.local_songs.len());
                for t in &self.local_songs {
                    let mut hay = String::with_capacity(
                        t.name.len() + t.artist_name.len() + t.album_name.len() + 2,
                    );
                    hay.push_str(&t.name.to_lowercase());
                    hay.push('\0');
                    hay.push_str(&t.artist_name.to_lowercase());
                    hay.push('\0');
                    hay.push_str(&t.album_name.to_lowercase());
                    cache.haystack.push(hay);
                }
                cache.index_sig = Some(sig);
            }
            let out: Vec<AgentTrackInput> = self
                .local_songs
                .iter()
                .zip(cache.haystack.iter())
                .filter(|(_, hay)| hay.contains(&q))
                .map(|(t, _)| t.clone())
                .collect();
            std::sync::Arc::from(out)
        };
        cache.songs_key = Some((sig, q));
        cache.songs_arc = std::sync::Arc::clone(&filtered);
        filtered
    }

    pub fn filtered_local_songs(&self) -> Vec<AgentTrackInput> {
        self.filtered_local_songs_arc().to_vec()
    }

    pub fn filtered_local_cards_arc(
        &self,
        tab: LocalMusicSubTab,
        cards: &[MediaCardItem],
    ) -> std::sync::Arc<[MediaCardItem]> {
        let sig = card_slice_o1_sig(cards, self.local_lib_rev);
        let q = self.local_filter_query.trim().to_lowercase();
        let mut cache = self.cached_local_search.borrow_mut();
        if let Some((cached_tab, cached_sig, ref cached_q)) = cache.cards_key {
            if cached_tab == tab && cached_sig == sig && *cached_q == q {
                return std::sync::Arc::clone(&cache.cards_arc);
            }
        }
        let filtered: std::sync::Arc<[MediaCardItem]> = if q.is_empty() {
            std::sync::Arc::from(cards)
        } else {
            let out: Vec<MediaCardItem> = cards
                .iter()
                .filter(|c| {
                    c.title.to_lowercase().contains(&q) || c.subtitle.to_lowercase().contains(&q)
                })
                .cloned()
                .collect();
            std::sync::Arc::from(out)
        };
        cache.cards_key = Some((tab, sig, q));
        cache.cards_arc = std::sync::Arc::clone(&filtered);
        filtered
    }

    pub fn filtered_local_cards(&self, cards: &[MediaCardItem]) -> Vec<MediaCardItem> {
        let q = self.local_filter_query.trim().to_lowercase();
        if q.is_empty() {
            return cards.to_vec();
        }
        cards
            .iter()
            .filter(|c| {
                c.title.to_lowercase().contains(&q) || c.subtitle.to_lowercase().contains(&q)
            })
            .cloned()
            .collect()
    }

    pub(in crate::app_ui) fn current_sleep_track_key(&self) -> String {
        if let Some(ref aid) = self.smtc.adam_id {
            if !aid.is_empty() {
                return aid.clone();
            }
        }
        smtc_meta_key(&self.smtc.title, &self.smtc.artist)
    }

    pub fn set_sleep_timer(&mut self, minutes_code: u32) {
        if let Some(h) = self.sleep_timer_abort.take() {
            h.abort();
        }
        self.sleep_timer_gen = self.sleep_timer_gen.wrapping_add(1);
        let gen = self.sleep_timer_gen;

        match minutes_code {
            0 => {
                self.sleep_timer = SleepTimerMode::Off;
                self.set_banner("已关闭定时关闭".to_string(), false);
            }
            999 => {
                let armed_key = self.current_sleep_track_key();
                self.sleep_timer = SleepTimerMode::EndOfTrack {
                    armed_track_key: armed_key,
                };
                self.set_banner("定时关闭已设为：播完当前曲目后暂停".to_string(), false);
            }
            mins => {
                let clamped = mins.clamp(1, 720);
                let deadline = Instant::now() + std::time::Duration::from_secs((clamped as u64) * 60);
                self.sleep_timer = SleepTimerMode::Minutes {
                    total_minutes: clamped,
                    deadline,
                };
                if self.wake_hwnd != 0 {
                    let tx = self.tx.clone();
                    let hwnd = self.wake_hwnd;
                    let handle = self.rt.spawn(async move {
                        tokio::time::sleep(std::time::Duration::from_secs((clamped as u64) * 60)).await;
                        let _ = tx.send(AsyncMsg::SleepTimerCheckDue { gen });
                        Self::post_ui_wake(hwnd);
                    });
                    self.sleep_timer_abort = Some(handle.abort_handle());
                }
                self.set_banner(format!("定时关闭已开启：{clamped} 分钟后暂停播放"), false);
            }
        }
        native_player::set_stop_after_current(matches!(
            self.sleep_timer,
            SleepTimerMode::EndOfTrack { .. }
        ));
    }

    pub fn check_sleep_timer_tick(&mut self) {
        let expired = match self.sleep_timer {
            SleepTimerMode::Minutes { deadline, .. } => Instant::now() >= deadline,
            _ => false,
        };
        if expired {
            self.sleep_timer = SleepTimerMode::Off;
            native_player::set_stop_after_current(false);
            if let Some(h) = self.sleep_timer_abort.take() {
                h.abort();
            }
            self.control_player("pause", None);
            self.set_banner("定时关闭已触发，已暂停播放".to_string(), false);
        }
    }

    pub fn fetch_home_charts(&self) {
        let backend = self.settings.playback_backend;
        let tx = self.tx.clone();
        let hwnd = self.wake_hwnd;

        match backend {
            PlaybackBackend::NetEase | PlaybackBackend::QQMusic | PlaybackBackend::KuGou => {
                let ctx = backends::BackendFetchContext {
                    cookie_or_token: match backend {
                        PlaybackBackend::NetEase => non_empty_opt(&self.settings.netease_cookie),
                        PlaybackBackend::QQMusic => non_empty_opt(&self.settings.qq_cookie),
                        _ => non_empty_opt(&self.settings.kugou_cookie),
                    },
                    uid: match backend {
                        PlaybackBackend::NetEase => self.settings.netease_uid,
                        PlaybackBackend::KuGou => self.settings.kugou_uid,
                        _ => 0,
                    },
                    ..backends::BackendFetchContext::default()
                };
                let adapter = backends::backend_for(backend);
                let err_label = adapter.home_error_label();
                let _g_home = InFlightGuard::acquire(&self.home_in_flight, hwnd);
                let _g_browse = InFlightGuard::acquire(&self.browse_in_flight, hwnd);
                self.rt.spawn(async move {
                    let (_gh, _gb) = (_g_home, _g_browse);
                    match adapter.fetch_home(ctx).await {
                        Ok(data) => {
                            let _ = tx.send(AsyncMsg::BackendHomeSectionsLoaded { backend, data });
                            Self::post_ui_wake(hwnd);
                        }
                        Err(e) => {
                            let _ = tx.send(AsyncMsg::BannerError(format!("{err_label}: {e}")));
                            Self::post_ui_wake(hwnd);
                        }
                    }
                });
                return;
            }
            PlaybackBackend::Local => {
                let sources = self.settings.local_sources.clone();
                let g_home = InFlightGuard::acquire(&self.home_in_flight, hwnd);
                let g_browse = InFlightGuard::acquire(&self.browse_in_flight, hwnd);
                self.rt.spawn(async move {
                    let (_gh, _gb) = (g_home, g_browse);
                    match local_media::scan_and_fetch_home(&sources, false).await {
                        Ok(bundle) => {
                            let _ = tx.send(AsyncMsg::LocalHomeLoaded(bundle));
                            Self::post_ui_wake(hwnd);
                        }
                        Err(e) => {
                            let _ = tx.send(AsyncMsg::BannerError(format!("扫描本地/NAS 音乐库失败: {e}")));
                            Self::post_ui_wake(hwnd);
                        }
                    }
                });
                return;
            }
            PlaybackBackend::Bilibili => {
                let ck = non_empty_opt(&self.settings.bili_cookie);
                let logged_in = ck.is_some();
                let sidebar_epoch = self.sidebar_epoch;
                let g_home = InFlightGuard::acquire(&self.home_in_flight, hwnd);
                let g_browse = InFlightGuard::acquire(&self.browse_in_flight, hwnd);
                self.rt.spawn(async move {
                    let (_gh, _gb) = (g_home, g_browse);
                    match bilibili_api::fetch_home_bundle(ck.as_deref()).await {
                        Ok(bundle) => {
                            if logged_in {
                                let sidebar_cards =
                                    build_bili_sidebar_playlists(bundle.fav_folders.iter().cloned());
                                let _ = tx.send(AsyncMsg::SidebarPlaylistsLoaded {
                                    backend,
                                    epoch: sidebar_epoch,
                                    playlists: sidebar_cards,
                                });
                            }
                            let data = bundle.into_home_page_data();
                            let _ = tx.send(AsyncMsg::BackendHomeSectionsLoaded { backend, data });
                            Self::post_ui_wake(hwnd);
                        }
                        Err(e) => {
                            let _ = tx.send(AsyncMsg::BannerError(format!("获取 B 站音频主页失败: {e}")));
                            Self::post_ui_wake(hwnd);
                        }
                    }
                });
                return;
            }
            PlaybackBackend::Spotify => {
                // Spotify Pathfinder supports both authenticated sessions (Bearer / DPAPI sp_dc)
                // AND unauthenticated Guest Browsing (Charts, Categories, Featured Playlists).
                let tok = self.settings.spotify_token.trim().to_string();
                let has_auth = !tok.is_empty() || spotify_api::has_saved_session();
                let sidebar_epoch = self.sidebar_epoch;
                let g_home = InFlightGuard::acquire(&self.home_in_flight, hwnd);
                let g_browse = InFlightGuard::acquire(&self.browse_in_flight, hwnd);
                self.rt.spawn(async move {
                    let (_gh, _gb) = (g_home, g_browse);
                    match spotify_api::fetch_home_bundle(&tok).await {
                        Ok(bundle) => {
                            if has_auth && !bundle.playlists.is_empty() {
                                let playlists: Vec<MediaCardItem> = bundle
                                    .playlists
                                    .iter()
                                    .cloned()
                                    .map(spotify_card_to_media_card)
                                    .collect();
                                let _ = tx.send(AsyncMsg::SidebarPlaylistsLoaded {
                                    backend,
                                    epoch: sidebar_epoch,
                                    playlists,
                                });
                            }
                            let _ = tx.send(AsyncMsg::BackendHomeSectionsLoaded {
                                backend,
                                data: bundle.home_page,
                            });
                            Self::post_ui_wake(hwnd);
                        }
                        Err(e) => {
                            let _ = tx.send(AsyncMsg::BannerError(format!("获取 Spotify 主页失败: {e}")));
                            Self::post_ui_wake(hwnd);
                        }
                    }
                });
                return;
            }
            PlaybackBackend::CustomSource => {
                let active_bid = get_active_playback_backend_id();
                if active_bid.is_plugin() && hwnd != 0 {
                    if let Some(adapter) = backends::backend_by_id(active_bid) {
                        let ctx = backends::BackendFetchContext::default();
                        let g_home = InFlightGuard::acquire(&self.home_in_flight, hwnd);
                        self.rt.spawn(async move {
                            let _gh = g_home;
                            match adapter.fetch_home(ctx).await {
                                Ok(data) => {
                                    let _ = tx
                                        .send(AsyncMsg::BackendHomeSectionsLoaded { backend, data });
                                    Self::post_ui_wake(hwnd);
                                }
                                Err(e) => {
                                    let _ = tx.send(AsyncMsg::BannerError(format!(
                                        "获取插件主页失败: {e}"
                                    )));
                                    Self::post_ui_wake(hwnd);
                                }
                            }
                        });
                    }
                }
                return;
            }
            _ => {}
        }

        let sf = self.settings.storefront.clone();
        let utok = non_empty_opt(&self.settings.user_token);
        let sf_ed = sf.clone();
        let utok_ed = utok.clone();
        let tx_home = tx.clone();
        let g_home_ed = InFlightGuard::acquire(&self.home_in_flight, hwnd);
        self.rt.spawn(async move {
            let _guard = g_home_ed;
            if let Ok(shelves) =
                am_api::fetch_home_editorial_shelves(&sf_ed, utok_ed.as_deref()).await
            {
                let _ = tx_home.send(AsyncMsg::HomeShelvesLoaded(shelves));
                Self::post_ui_wake(hwnd);
            }
        });
        let sf_browse = sf.clone();
        let tx_browse = tx.clone();
        let g_browse = InFlightGuard::acquire(&self.browse_in_flight, hwnd);
        self.rt.spawn(async move {
            let _guard = g_browse;
            if let Ok(bshelves) = am_api::fetch_apple_music_web_shelves(&sf_browse, "new").await {
                let _ = tx_browse.send(AsyncMsg::BrowseShelvesLoaded(bshelves));
                Self::post_ui_wake(hwnd);
            }
        });
        let g_charts = InFlightGuard::acquire(&self.home_in_flight, hwnd);
        self.rt.spawn(async move {
            let _guard = g_charts;
            let path = format!(
                "v1/catalog/{sf}/charts?types=albums,playlists,songs&extend=audioTraits&limit=18&l=zh-Hans-CN"
            );
            for attempt in 0..2 {
                match am_api::fetch_am_api(path.clone(), utok.clone(), None, Some(sf.clone())).await
                {
                    Ok(json) => {
                        let albums =
                            parse_media_cards_array(json.pointer("/results/albums/0/data"), "albums");
                        let playlists = parse_media_cards_array(
                            json.pointer("/results/playlists/0/data"),
                            "playlists",
                        );
                        let songs = json
                            .pointer("/results/songs/0/data")
                            .and_then(Value::as_array)
                            .map(|arr| {
                                arr.iter()
                                    .filter_map(|v| parse_track_from_am_json(v, None, None))
                                    .collect::<Vec<_>>()
                            })
                            .unwrap_or_default();
                        let _ = tx.send(AsyncMsg::HomeLoaded {
                            albums,
                            playlists,
                            songs,
                        });
                        Self::post_ui_wake(hwnd);
                        return;
                    }
                    Err(e) => {
                        if attempt == 0 {
                            tokio::time::sleep(std::time::Duration::from_millis(800)).await;
                        } else {
                            let _ = tx.send(AsyncMsg::BannerError(format!("获取精选内容失败: {e}")));
                            Self::post_ui_wake(hwnd);
                        }
                    }
                }
            }
        });
    }

    pub fn fetch_radio_mixes(&self) {
        let backend = self.settings.playback_backend;
        let tx = self.tx.clone();
        let hwnd = self.wake_hwnd;
        match backend {
            PlaybackBackend::NetEase => {
                let ck = non_empty_opt(&self.settings.netease_cookie);
                let g_radio = InFlightGuard::acquire(&self.radio_in_flight, hwnd);
                self.rt.spawn(async move {
                    let _guard = g_radio;
                    if let Ok((shelves, cards)) = netease_api::fetch_radio_shelves(ck.as_deref()).await {
                        let mapped = cards
                            .into_iter()
                            .map(|c| MediaCardItem {
                                id: c.id,
                                kind: c.kind,
                                title: c.title,
                                subtitle: c.subtitle,
                                description: c.description,
                                artwork_url: c.artwork_url,
                                badge: c.badge,
                                track_input: c.track_input,
                            })
                            .collect();
                        let _ = tx.send(AsyncMsg::BackendRadioLoaded {
                            backend,
                            shelves,
                            cards: mapped,
                        });
                        Self::post_ui_wake(hwnd);
                    }
                });
                return;
            }
            PlaybackBackend::QQMusic => {
                let ck = non_empty_opt(&self.settings.qq_cookie);
                let g_radio = InFlightGuard::acquire(&self.radio_in_flight, hwnd);
                self.rt.spawn(async move {
                    let _guard = g_radio;
                    if let Ok((shelves, cards)) = qq_api::fetch_radio_shelves(ck.as_deref()).await {
                        let mapped = cards
                            .into_iter()
                            .map(|c| MediaCardItem {
                                id: c.id,
                                kind: c.kind,
                                title: c.title,
                                subtitle: c.subtitle,
                                description: c.description,
                                artwork_url: c.artwork_url,
                                badge: c.badge,
                                track_input: None,
                            })
                            .collect();
                        let _ = tx.send(AsyncMsg::BackendRadioLoaded {
                            backend,
                            shelves,
                            cards: mapped,
                        });
                        Self::post_ui_wake(hwnd);
                    }
                });
                return;
            }
            PlaybackBackend::KuGou => {
                let ck = non_empty_opt(&self.settings.kugou_cookie);
                self.rt.spawn(async move {
                    if let Ok(cards) = kugou_api::fetch_radio_stations(ck.as_deref()).await {
                        let mapped: Vec<MediaCardItem> = cards
                            .iter()
                            .map(|c| MediaCardItem {
                                id: c.id.clone(),
                                kind: c.kind.clone(),
                                title: c.title.clone(),
                                subtitle: c.subtitle.clone(),
                                description: c.description.clone(),
                                artwork_url: c.artwork_url.clone(),
                                badge: c.badge.clone(),
                                track_input: None,
                            })
                            .collect();
                        let shelf = EditorialShelf {
                            title: "酷狗推荐电台".to_string(),
                            subtitle: "点击立即播放对应电台".to_string(),
                            kind: EditorialShelfKind::RadioStationRow,
                            items: cards.iter().map(|c| c.to_editorial_item()).collect(),
                        };
                        let _ = tx.send(AsyncMsg::BackendRadioLoaded {
                            backend,
                            shelves: vec![shelf],
                            cards: mapped,
                        });
                        Self::post_ui_wake(hwnd);
                    }
                });
                return;
            }
            PlaybackBackend::Local => {
                let sources = self.settings.local_sources.clone();
                let g_radio = InFlightGuard::acquire(&self.radio_in_flight, hwnd);
                self.rt.spawn(async move {
                    let _guard = g_radio;
                    match local_media::fetch_radio_tracks(&sources).await {
                        Ok(tracks) => {
                            let shelves = if tracks.is_empty() {
                                Vec::new()
                            } else {
                                vec![build_local_radio_shelf(&tracks)]
                            };
                            let _ = tx.send(AsyncMsg::BackendRadioLoaded {
                                backend,
                                shelves,
                                cards: Vec::new(),
                            });
                            Self::post_ui_wake(hwnd);
                        }
                        Err(e) => {
                            let _ = tx.send(AsyncMsg::BannerError(format!("获取本地随机漫游失败: {e}")));
                            Self::post_ui_wake(hwnd);
                        }
                    }
                });
                return;
            }
            PlaybackBackend::Bilibili => {
                let ck = non_empty_opt(&self.settings.bili_cookie);
                let g_radio = InFlightGuard::acquire(&self.radio_in_flight, hwnd);
                self.rt.spawn(async move {
                    let _guard = g_radio;
                    match bilibili_api::fetch_radio_bundle(ck.as_deref()).await {
                        Ok((station_covers, tracks)) => {
                            let (shelves, cards) =
                                build_bili_radio_payload_with_covers(&tracks, &station_covers);
                            let _ = tx.send(AsyncMsg::BackendRadioLoaded {
                                backend,
                                shelves,
                                cards,
                            });
                            Self::post_ui_wake(hwnd);
                        }
                        Err(e) => {
                            let _ = tx.send(AsyncMsg::BannerError(format!("获取 B 站声音电台失败: {e}")));
                            Self::post_ui_wake(hwnd);
                        }
                    }
                });
                return;
            }
            PlaybackBackend::Spotify => {
                let tok = self.settings.spotify_token.trim().to_string();
                let g_radio = InFlightGuard::acquire(&self.radio_in_flight, hwnd);
                self.rt.spawn(async move {
                    let _guard = g_radio;
                    match spotify_api::fetch_radio_tracks(&tok).await {
                        Ok(tracks) => {
                            let shelves = if tracks.is_empty() {
                                Vec::new()
                            } else {
                                vec![build_spotify_radio_shelf(&tracks)]
                            };
                            let _ = tx.send(AsyncMsg::BackendRadioLoaded {
                                backend,
                                shelves,
                                cards: Vec::new(),
                            });
                            Self::post_ui_wake(hwnd);
                        }
                        Err(e) => {
                            let _ = tx.send(AsyncMsg::BannerError(format!("获取 Spotify 随心听失败: {e}")));
                            Self::post_ui_wake(hwnd);
                        }
                    }
                });
                return;
            }
            PlaybackBackend::CustomSource => return,
            _ => {}
        }

        let sf = self.settings.storefront.clone();
        let utok = non_empty_opt(&self.settings.user_token);
        let sf_api = sf.clone();
        let utok_api = utok.clone();
        let tx_api = tx.clone();
        let g_radio1 = InFlightGuard::acquire(&self.radio_in_flight, hwnd);
        self.rt.spawn(async move {
            let _guard = g_radio1;
            if let Ok(rshelves) = am_api::fetch_official_radio_shelves(&sf_api, utok_api).await {
                let _ = tx_api.send(AsyncMsg::RadioShelvesLoaded(rshelves));
                Self::post_ui_wake(hwnd);
            }
        });
        let g_radio2 = InFlightGuard::acquire(&self.radio_in_flight, hwnd);
        self.rt.spawn(async move {
            let _guard = g_radio2;
            let path = format!(
                "v1/catalog/{sf}/search?term=Apple+Music+%E7%94%B5%E5%8F%B0&types=playlists&limit=18&l=zh-Hans-CN"
            );
            if let Ok(json) = am_api::fetch_am_api(path, utok, None, Some(sf)).await {
                let cards =
                    parse_media_cards_array(json.pointer("/results/playlists/data"), "playlists");
                let _ = tx.send(AsyncMsg::RadioLoaded(cards));
                Self::post_ui_wake(hwnd);
            }
        });
    }

    pub(in crate::app_ui) const SEARCH_CACHE_TTL_SECS: u64 = 300;
    pub(in crate::app_ui) const SEARCH_CACHE_MAX_ENTRIES: usize = 48;

    pub(in crate::app_ui) fn search_cache_key_for_page(&self, query: &str, page: u32) -> String {
        let norm_q = if self.settings.playback_backend == PlaybackBackend::Bilibili {
            bilibili_api::normalize_bili_search_query(query).to_ascii_lowercase()
        } else {
            query.trim().to_ascii_lowercase()
        };
        let p = page.max(1);
        let sf = self.settings.storefront.trim().to_ascii_lowercase();
        if p <= 1 {
            format!("{:?}:{sf}:{norm_q}", self.settings.playback_backend)
        } else {
            format!("{:?}:{sf}:{norm_q}:p{p}", self.settings.playback_backend)
        }
    }

    pub fn cancel_in_flight_search(&mut self) {
        if let Some(h) = self.search_task_abort.take() {
            h.abort();
        }
        self.search_req_seq = self.search_req_seq.wrapping_add(1);
        self.search_loading = false;
    }

    pub fn put_search_cache(&mut self, key: String, payload: SearchCatalogPayload) {
        let now = Instant::now();
        self.search_cache.insert(
            key,
            CachedSearchEntry {
                payload,
                fetched_at: now,
                last_used: now,
            },
        );
        while self.search_cache.len() > Self::SEARCH_CACHE_MAX_ENTRIES {
            if let Some(oldest_k) = self
                .search_cache
                .iter()
                .min_by_key(|(_, v)| v.last_used)
                .map(|(k, _)| k.clone())
            {
                self.search_cache.remove(&oldest_k);
            } else {
                break;
            }
        }
    }

    pub(in crate::app_ui) fn try_apply_cached_search(&mut self, trimmed_query: &str) -> bool {
        self.try_apply_cached_search_page(trimmed_query, 1)
    }

    pub(in crate::app_ui) fn try_apply_cached_search_page(
        &mut self,
        trimmed_query: &str,
        page: u32,
    ) -> bool {
        let key = self.search_cache_key_for_page(trimmed_query, page);
        let hit = self.search_cache.get_mut(&key).and_then(|entry| {
            if entry.fetched_at.elapsed().as_secs() < Self::SEARCH_CACHE_TTL_SECS {
                entry.last_used = Instant::now();
                Some(entry.payload.clone())
            } else {
                None
            }
        });
        let Some(payload) = hit else {
            return false;
        };
        self.cancel_in_flight_search();
        self.last_dispatched_query = trimmed_query.to_string();
        self.search_completed_query = trimmed_query.to_string();
        self.search_error = None;
        self.search_artists = payload.artists;
        self.search_albums = payload.albums;
        self.search_playlists = payload.playlists;
        self.search_songs = payload.songs;
        self.search_page = payload.page.max(1);
        self.search_num_pages = payload.num_pages.max(self.search_page);
        self.search_total_results = payload.total_results;
        self.search_has_more = payload.has_more;
        self.search_results_rev = self.search_results_rev.wrapping_add(1);
        true
    }

    pub fn refresh_local_search_matches(&mut self) {
        let q = self.search_query.trim().to_ascii_lowercase();
        self.search_local_cards.clear();
        self.search_local_songs.clear();
        self.search_results_rev = self.search_results_rev.wrapping_add(1);
        if q.is_empty() {
            return;
        }
        let mut seen_cards: HashSet<(String, String)> = HashSet::new();
        let mut push_card = |c: &MediaCardItem, out: &mut Vec<MediaCardItem>| {
            if out.len() >= 6 {
                return;
            }
            if (contains_ascii_icase(&c.title, &q) || contains_ascii_icase(&c.subtitle, &q))
                && seen_cards.insert((c.kind.clone(), c.id.clone()))
            {
                out.push(c.clone());
            }
        };
        for c in &self.sidebar_playlists {
            push_card(c, &mut self.search_local_cards);
        }
        for key in ["playlists", "albums", "artists"] {
            if let Some(list) = self.lib_cards.get(key) {
                for c in list {
                    push_card(c, &mut self.search_local_cards);
                }
            }
        }
        let mut seen_tracks: HashSet<String> = HashSet::new();
        for tr in &self.lib_songs {
            if self.search_local_songs.len() >= 5 {
                break;
            }
            if contains_ascii_icase(&tr.name, &q)
                || contains_ascii_icase(&tr.artist_name, &q)
                || contains_ascii_icase(&tr.album_name, &q)
            {
                let tid = tr.effective_adam_id_str();
                let key = if tid.is_empty() {
                    tr.name.clone()
                } else {
                    tid.to_string()
                };
                if seen_tracks.insert(key) {
                    self.search_local_songs.push(tr.clone());
                }
            }
        }
        if self.search_local_songs.len() < 5 {
            const MAX_CACHE_TRACK_SCAN: usize = 4_000;
            let mut scanned = 0usize;
            let active_backend = self.settings.playback_backend;
            'cache_scan: for det in self.playlist_cache.details.values() {
                if !is_sidebar_playlist_kind_for_backend(&det.kind, active_backend) {
                    continue;
                }
                for tr in &det.tracks {
                    if self.search_local_songs.len() >= 5 || scanned >= MAX_CACHE_TRACK_SCAN {
                        break 'cache_scan;
                    }
                    scanned += 1;
                    if contains_ascii_icase(&tr.name, &q)
                        || contains_ascii_icase(&tr.artist_name, &q)
                        || contains_ascii_icase(&tr.album_name, &q)
                    {
                        let tid = tr.effective_adam_id_str();
                        let key = if tid.is_empty() {
                            tr.name.clone()
                        } else {
                            tid.to_string()
                        };
                        if seen_tracks.insert(key) {
                            self.search_local_songs.push(tr.clone());
                        }
                    }
                }
            }
        }
    }

    pub fn mark_search_query_edited(&mut self) {
        if let Some(h) = self.search_debounce_abort.take() {
            h.abort();
        }
        self.search_debounce_gen = self.search_debounce_gen.wrapping_add(1);
        self.refresh_local_search_matches();

        let q = self.search_query.trim().to_string();
        if q.is_empty() {
            self.last_search_typed = None;
            self.cancel_in_flight_search();
            self.search_artists.clear();
            self.search_albums.clear();
            self.search_playlists.clear();
            self.search_songs.clear();
            self.search_page = 1;
            self.search_num_pages = 1;
            self.search_total_results = 0;
            self.search_has_more = false;
            self.search_error = None;
            self.search_completed_query.clear();
            self.last_dispatched_query.clear();
            return;
        }

        // Instant 0ms cache hit while editing / backspacing!
        if self.try_apply_cached_search(&q) {
            self.last_search_typed = None;
            if self.wake_hwnd != 0 && self.route != PageRoute::Search {
                self.navigate_to(PageRoute::Search);
            }
            return;
        }

        // Zero-redraw async debounce timer (220ms): no continuous redraw loop while typing!
        self.last_search_typed = Some(Instant::now());
        if self.wake_hwnd != 0 {
            let gen = self.search_debounce_gen;
            let tx = self.tx.clone();
            let hwnd = self.wake_hwnd;
            let handle = self.rt.spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(220)).await;
                let _ = tx.send(AsyncMsg::SearchDebounceDue { gen });
                Self::post_ui_wake(hwnd);
            });
            self.search_debounce_abort = Some(handle.abort_handle());
        }
    }

    pub(in crate::app_ui) fn record_recent_search(&mut self, q: &str) {
        let clean = q.trim();
        if clean.is_empty() {
            return;
        }
        let lower = clean.to_ascii_lowercase();
        self.search_recent_queries
            .retain(|x| x.to_ascii_lowercase() != lower);
        self.search_recent_queries.insert(0, clean.to_string());
        self.search_recent_queries.truncate(8);
    }

    pub fn dispatch_search(&mut self, query: String) {
        self.dispatch_search_page(query, 1, false);
    }

    pub fn dispatch_search_ex(&mut self, query: String, force_refresh: bool) {
        self.dispatch_search_page(query, 1, force_refresh);
    }

    pub fn dispatch_search_page(&mut self, query: String, page: u32, force_refresh: bool) {
        let q = query.trim().to_string();
        if q.is_empty() {
            return;
        }
        let target_page = page.max(1);
        if let Some(h) = self.search_debounce_abort.take() {
            h.abort();
        }
        self.last_search_typed = None;
        self.record_recent_search(&q);
        self.refresh_local_search_matches();

        if self.route != PageRoute::Search {
            self.navigate_to(PageRoute::Search);
        }

        if !force_refresh && self.try_apply_cached_search_page(&q, target_page) {
            self.scroll_y = 0.0;
            self.scroll_target_y = 0.0;
            return;
        }

        self.cancel_in_flight_search();
        let req_seq = self.search_req_seq;
        let cache_key = self.search_cache_key_for_page(&q, target_page);
        self.last_dispatched_query = q.clone();
        self.search_page = target_page;
        self.search_loading = true;
        self.search_error = None;
        if self.search_completed_query != q {
            self.search_artists.clear();
            self.search_albums.clear();
            self.search_playlists.clear();
            self.search_songs.clear();
            self.search_num_pages = 1;
            self.search_total_results = 0;
            self.search_has_more = false;
        }

        let backend = self.settings.playback_backend;
        let tx = self.tx.clone();
        let hwnd = self.wake_hwnd;

        if backend == PlaybackBackend::Bilibili {
            let ck = non_empty_opt(&self.settings.bili_cookie);
            let handle = self.rt.spawn(async move {
                match bilibili_api::search_page(
                    &q,
                    target_page,
                    bilibili_api::BILI_SEARCH_DEFAULT_PAGE_SIZE,
                    ck.as_deref(),
                )
                .await
                {
                    Ok(sr) => {
                        if let Some(det) = sr.direct_detail {
                            let pdet = det.into_platform_detail();
                            let extra_meta = Some(DetailExtraMeta::from_platform_detail(&pdet));
                            let detail = platform_detail_to_container(pdet);
                            let _ = tx.send(AsyncMsg::BiliDirectDetailOpened {
                                seq: req_seq,
                                backend,
                                detail,
                                extra_meta,
                            });
                            Self::post_ui_wake(hwnd);
                            return;
                        }
                        let mut artists = Vec::new();
                        let mut albums = Vec::new();
                        let mut playlists = Vec::new();
                        for c in sr.cards {
                            let mc = platform_card_to_media_card(c.to_platform_card());
                            match mc.kind.as_str() {
                                "bili-up" => artists.push(mc),
                                "bili-fav" | "bili-season" | "bili-series" | "bili-channel" => {
                                    playlists.push(mc)
                                }
                                _ => albums.push(mc),
                            }
                        }
                        let _ = tx.send(AsyncMsg::SearchCompleted {
                            seq: req_seq,
                            backend,
                            cache_key,
                            query: q,
                            res: Ok(SearchCatalogPayload {
                                artists,
                                albums,
                                playlists,
                                songs: sr.songs,
                                page: sr.page,
                                page_size: sr.page_size,
                                num_pages: sr.num_pages,
                                total_results: sr.total_results,
                                has_more: sr.has_more,
                            }),
                        });
                    }
                    Err(e) => {
                        let _ = tx.send(AsyncMsg::SearchCompleted {
                            seq: req_seq,
                            backend,
                            cache_key,
                            query: q,
                            res: Err(e),
                        });
                    }
                }
                Self::post_ui_wake(hwnd);
            });
            self.search_task_abort = Some(handle.abort_handle());
            return;
        }

        match backend {
            PlaybackBackend::NetEase
            | PlaybackBackend::QQMusic
            | PlaybackBackend::KuGou
            | PlaybackBackend::Local
            | PlaybackBackend::Spotify
            | PlaybackBackend::CustomSource => {
                let ctx = match backend {
                    PlaybackBackend::NetEase => backends::BackendFetchContext {
                        cookie_or_token: non_empty_opt(&self.settings.netease_cookie),
                        ..backends::BackendFetchContext::default()
                    },
                    PlaybackBackend::QQMusic => backends::BackendFetchContext {
                        cookie_or_token: non_empty_opt(&self.settings.qq_cookie),
                        ..backends::BackendFetchContext::default()
                    },
                    PlaybackBackend::KuGou => backends::BackendFetchContext {
                        cookie_or_token: non_empty_opt(&self.settings.kugou_cookie),
                        uid: self.settings.kugou_uid,
                        ..backends::BackendFetchContext::default()
                    },
                    PlaybackBackend::Local => backends::BackendFetchContext {
                        local_sources: self.settings.local_sources.clone(),
                        ..backends::BackendFetchContext::default()
                    },
                    PlaybackBackend::Spotify => backends::BackendFetchContext {
                        cookie_or_token: non_empty_opt(&self.settings.spotify_token),
                        ..backends::BackendFetchContext::default()
                    },
                    PlaybackBackend::CustomSource => backends::BackendFetchContext::default(),
                    _ => unreachable!(),
                };
                let active_bid = get_active_playback_backend_id();
                let adapter = if backend == PlaybackBackend::CustomSource && active_bid.is_plugin()
                {
                    backends::backend_by_id(active_bid).unwrap_or_else(|| {
                        backends::BackendHandle::Static(backends::backend_for(backend))
                    })
                } else {
                    backends::BackendHandle::Static(backends::backend_for(backend))
                };
                let handle = self.rt.spawn(async move {
                    match adapter.search_catalog(q.clone(), ctx).await {
                        Ok(sr) => {
                            if let Some(pdet) = sr.direct_detail {
                                if backend == PlaybackBackend::Spotify {
                                    let detail = platform_detail_to_container(pdet);
                                    let _ = tx.send(AsyncMsg::SpotifyDirectDetailOpened {
                                        seq: req_seq,
                                        backend,
                                        detail,
                                    });
                                    Self::post_ui_wake(hwnd);
                                    return;
                                }
                            }
                            let total = sr.songs.len() as u32;
                            let _ = tx.send(AsyncMsg::SearchCompleted {
                                seq: req_seq,
                                backend,
                                cache_key,
                                query: q,
                                res: Ok(SearchCatalogPayload {
                                    artists: sr
                                        .artists
                                        .into_iter()
                                        .map(platform_card_to_media_card)
                                        .collect(),
                                    albums: sr
                                        .albums
                                        .into_iter()
                                        .map(platform_card_to_media_card)
                                        .collect(),
                                    playlists: sr
                                        .playlists
                                        .into_iter()
                                        .map(platform_card_to_media_card)
                                        .collect(),
                                    songs: sr.songs,
                                    page: 1,
                                    page_size: total.max(1),
                                    num_pages: 1,
                                    total_results: total,
                                    has_more: false,
                                }),
                            });
                        }
                        Err(e) => {
                            let _ = tx.send(AsyncMsg::SearchCompleted {
                                seq: req_seq,
                                backend,
                                cache_key,
                                query: q,
                                res: Err(e),
                            });
                        }
                    }
                    Self::post_ui_wake(hwnd);
                });
                self.search_task_abort = Some(handle.abort_handle());
                return;
            }
            _ => {}
        }

        let sf = self.settings.storefront.clone();
        let utok = non_empty_opt(&self.settings.user_token);
        let ne_ck = non_empty_opt(&self.settings.netease_cookie);
        let merge_netease = backend.is_apple_music();
        let enc: String = url::form_urlencoded::byte_serialize(q.as_bytes()).collect();
        let handle = self.rt.spawn(async move {
            let path = format!(
                "v1/catalog/{sf}/search?term={enc}&types=songs,artists,albums,playlists&extend=audioTraits&limit=12&l=zh-Hans-CN"
            );
            let am_fut = am_api::fetch_am_api(path, utok, None, Some(sf));
            let ne_fut = async {
                if !merge_netease {
                    return Vec::new();
                }
                match tokio::time::timeout(
                    std::time::Duration::from_millis(3500),
                    netease_api::search_songs_only(&q, 12, ne_ck.as_deref()),
                )
                .await
                {
                    Ok(Ok(v)) => v,
                    _ => Vec::new(),
                }
            };
            let (am_res, ne_songs) = tokio::join!(am_fut, ne_fut);
            let res = match am_res {
                Ok(json) => {
                    let artists =
                        parse_media_cards_array(json.pointer("/results/artists/data"), "artists");
                    let albums =
                        parse_media_cards_array(json.pointer("/results/albums/data"), "albums");
                    let playlists = parse_media_cards_array(
                        json.pointer("/results/playlists/data"),
                        "playlists",
                    );
                    let am_songs: Vec<AgentTrackInput> = json
                        .pointer("/results/songs/data")
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|v| parse_track_from_am_json(v, None, None))
                                .collect()
                        })
                        .unwrap_or_default();
                    let songs = if merge_netease {
                        am_import::merge_am_and_netease_search_songs(&q, am_songs, ne_songs)
                    } else {
                        am_songs
                    };
                    let total = songs.len() as u32;
                    Ok(SearchCatalogPayload {
                        artists,
                        albums,
                        playlists,
                        songs,
                        page: 1,
                        page_size: total.max(1),
                        num_pages: 1,
                        total_results: total,
                        has_more: false,
                    })
                }
                Err(e) => {
                    if merge_netease && !ne_songs.is_empty() {
                        let total = ne_songs.len() as u32;
                        Ok(SearchCatalogPayload {
                            artists: Vec::new(),
                            albums: Vec::new(),
                            playlists: Vec::new(),
                            songs: ne_songs,
                            page: 1,
                            page_size: total.max(1),
                            num_pages: 1,
                            total_results: total,
                            has_more: false,
                        })
                    } else {
                        Err(e)
                    }
                }
            };
            let _ = tx.send(AsyncMsg::SearchCompleted {
                seq: req_seq,
                backend,
                cache_key,
                query: q,
                res,
            });
            Self::post_ui_wake(hwnd);
        });
        self.search_task_abort = Some(handle.abort_handle());
    }

    pub fn fetch_sidebar_playlists(&self) {
        self.dispatch_sidebar_playlists_fetch(false);
    }

    pub fn fetch_sidebar_playlists_ex(&mut self, manual: bool) -> bool {
        let backend = self.settings.playback_backend;
        if !self.has_sidebar_playlist_credentials(backend) {
            return false;
        }
        if manual {
            self.sidebar_playlists_refreshing = true;
            if self.wake_hwnd == 0 {
                return true;
            }
        }
        self.dispatch_sidebar_playlists_fetch(manual);
        true
    }

    fn send_sidebar_playlist_result(
        tx: &Sender<AsyncMsg>,
        hwnd: usize,
        backend: PlaybackBackend,
        epoch: u64,
        manual: bool,
        res: Result<Vec<MediaCardItem>, String>,
    ) {
        if manual {
            let _ = tx.send(AsyncMsg::SidebarPlaylistsRefreshDone {
                backend,
                epoch,
                res,
            });
            Self::post_ui_wake(hwnd);
        } else if let Ok(playlists) = res {
            let _ = tx.send(AsyncMsg::SidebarPlaylistsLoaded {
                backend,
                epoch,
                playlists,
            });
            Self::post_ui_wake(hwnd);
        }
    }

    fn dispatch_sidebar_playlists_fetch(&self, manual: bool) {
        let tx = self.tx.clone();
        let hwnd = self.wake_hwnd;
        let backend = self.settings.playback_backend;
        let epoch = self.sidebar_epoch;
        match backend {
            PlaybackBackend::NetEase => {
                let uid = self.settings.netease_uid;
                let ck = self.settings.netease_cookie.clone();
                if uid == 0 || !netease_api::has_music_u_cookie(&ck) {
                    return;
                }
                self.rt.spawn(async move {
                    let res = netease_api::fetch_user_playlists(uid, &ck).await.map(|pls| {
                        pls.into_iter()
                            .map(|c| MediaCardItem {
                                id: c.id,
                                kind: c.kind,
                                title: c.title,
                                subtitle: c.subtitle,
                                description: c.description,
                                artwork_url: c.artwork_url,
                                badge: c.badge,
                                track_input: c.track_input,
                            })
                            .collect()
                    });
                    Self::send_sidebar_playlist_result(
                        &tx,
                        hwnd,
                        PlaybackBackend::NetEase,
                        epoch,
                        manual,
                        res,
                    );
                });
                return;
            }
            PlaybackBackend::QQMusic => {
                let ck = self.settings.qq_cookie.clone();
                if ck.trim().is_empty() {
                    return;
                }
                self.rt.spawn(async move {
                    let res = qq_api::fetch_user_playlists(&ck).await.map(|pls| {
                        pls.into_iter()
                            .map(|c| MediaCardItem {
                                id: c.id,
                                kind: c.kind,
                                title: c.title,
                                subtitle: c.subtitle,
                                description: c.description,
                                artwork_url: c.artwork_url,
                                badge: c.badge,
                                track_input: None,
                            })
                            .collect()
                    });
                    Self::send_sidebar_playlist_result(
                        &tx,
                        hwnd,
                        PlaybackBackend::QQMusic,
                        epoch,
                        manual,
                        res,
                    );
                });
                return;
            }
            PlaybackBackend::KuGou => {
                let ck = self.settings.kugou_cookie.clone();
                if !kugou_api::parse_kugou_cookie(&ck).has_auth() {
                    return;
                }
                self.rt.spawn(async move {
                    let res = kugou_api::fetch_user_playlists(&ck).await.map(|pls| {
                        pls.into_iter()
                            .map(|p| MediaCardItem {
                                id: p.id,
                                kind: "kg-playlist".to_string(),
                                title: p.name,
                                subtitle: format!("{} 首", p.count),
                                description: String::new(),
                                artwork_url: p.artwork_url,
                                badge: None,
                                track_input: None,
                            })
                            .collect()
                    });
                    Self::send_sidebar_playlist_result(
                        &tx,
                        hwnd,
                        PlaybackBackend::KuGou,
                        epoch,
                        manual,
                        res,
                    );
                });
                return;
            }
            PlaybackBackend::Local => {
                let sources = self.settings.local_sources.clone();
                if sources.is_empty() {
                    return;
                }
                self.rt.spawn(async move {
                    let res = local_media::scan_and_fetch_home(&sources, manual)
                        .await
                        .map(|bundle| {
                            let mut cards: Vec<MediaCardItem> = bundle
                                .playlists
                                .into_iter()
                                .map(local_card_to_media_card)
                                .collect();
                            let mut seen: HashSet<(String, String)> = cards
                                .iter()
                                .map(|c| (c.kind.clone(), c.id.clone()))
                                .collect();
                            for f in bundle.folders {
                                let mc = local_card_to_media_card(f);
                                if seen.insert((mc.kind.clone(), mc.id.clone())) {
                                    cards.push(mc);
                                }
                            }
                            cards
                        });
                    Self::send_sidebar_playlist_result(
                        &tx,
                        hwnd,
                        PlaybackBackend::Local,
                        epoch,
                        manual,
                        res,
                    );
                });
                return;
            }
            PlaybackBackend::Bilibili => {
                let ck = self.settings.bili_cookie.clone();
                if ck.trim().is_empty() {
                    return;
                }
                self.rt.spawn(async move {
                    let res = match bilibili_api::fetch_user_favorites(&ck).await {
                        Ok(favs) => Ok(build_bili_sidebar_playlists(favs)),
                        Err(e) if manual => Err(e),
                        Err(_) => Ok(build_bili_sidebar_playlists(Vec::new())),
                    };
                    Self::send_sidebar_playlist_result(
                        &tx,
                        hwnd,
                        PlaybackBackend::Bilibili,
                        epoch,
                        manual,
                        res,
                    );
                });
                return;
            }
            PlaybackBackend::Spotify => {
                let tok = self.settings.spotify_token.trim().to_string();
                if tok.is_empty() && !spotify_api::has_saved_session() {
                    return;
                }
                self.rt.spawn(async move {
                    let res = spotify_api::fetch_user_library_playlists(&tok)
                        .await
                        .map(|pls| pls.into_iter().map(spotify_card_to_media_card).collect());
                    Self::send_sidebar_playlist_result(
                        &tx,
                        hwnd,
                        PlaybackBackend::Spotify,
                        epoch,
                        manual,
                        res,
                    );
                });
                return;
            }
            PlaybackBackend::CustomSource | PlaybackBackend::ExternalSmtc => return,
            PlaybackBackend::AppleMusicNative | PlaybackBackend::AppleMusicWeb => {}
        }

        let Some(utok) = non_empty_opt(&self.settings.user_token) else {
            return;
        };
        let sf = self.settings.storefront.clone();
        self.rt.spawn(async move {
            let res = am_api::fetch_am_paginated_data(
                "v1/me/library/playlists?limit=100&l=zh-Hans-CN",
                Some(utok),
                Some(sf),
                20,
                true,
            )
            .await
            .map(|items| parse_media_cards_slice(&items, "library-playlists"));
            Self::send_sidebar_playlist_result(&tx, hwnd, backend, epoch, manual, res);
        });
    }
}
