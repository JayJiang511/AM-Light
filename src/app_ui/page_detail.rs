use super::*;

/// Duration (seconds) of the Detail 3-dot loader blurred expand + fade-out (`0.0 -> 1.0`).
pub const DETAIL_LOADER_EXIT_DURATION_SEC: f32 = 0.26;
/// Total duration (seconds) of the Detail top-to-bottom staggered tracklist cascade (`0.0 -> 1.0`).
pub const DETAIL_TRACKS_REVEAL_DURATION_SEC: f32 = 0.52;
/// Per-visible-row stagger delay (seconds) during the Detail tracklist cascade (~26ms/row).
pub const DETAIL_TRACK_ROW_STAGGER_SEC: f32 = 0.026;
/// Individual track row ease-out fade + glide duration (seconds).
pub const DETAIL_TRACK_ROW_FADE_SEC: f32 = 0.26;
/// Maximum visible-row stagger slot so rows below the first screen never lag behind completion.
pub const DETAIL_TRACK_MAX_STAGGER_SLOTS: usize = 10;

/// Per-dot evaluated visuals `(dy_dip, radius_dip, alpha)` for the Detail 3-dot wave loader.
#[inline]
pub fn eval_detail_loading_dots(phase: f32, reduce_motion: bool) -> [(f32, f32, f32); 3] {
    if reduce_motion {
        let dot = (0.0, 5.8, 0.52);
        return [dot, dot, dot];
    }
    let mut out = [(0.0f32, 0.0f32, 0.0f32); 3];
    for (d, slot) in out.iter_mut().enumerate() {
        let w_sin = (phase - (d as f32) * 0.85).sin();
        let breath = 0.5 + 0.5 * w_sin;
        let breath_smooth = breath * breath * (3.0 - 2.0 * breath);
        let dy = -w_sin * 4.2;
        let rad = 5.0 + 2.2 * breath_smooth;
        let alpha = 0.30 + 0.58 * breath_smooth;
        *slot = (dy, rad, alpha);
    }
    out
}

/// Evaluates `(alpha, dy_dip)` for a single visible track row (`visible_slot = 0, 1, 2, ...`)
/// during the Detail top-to-bottom staggered reveal (`reveal_t: 0.0 -> 1.0`).
/// - Snaps immediately to `(1.0, 0.0)` when `reduce_motion == true` or `reveal_t >= 0.999`.
/// - Caps stagger delay at `DETAIL_TRACK_MAX_STAGGER_SLOTS` so below-fold rows finish cleanly at `t = 1.0`.
#[inline]
pub fn eval_detail_track_row_reveal(
    reveal_t: f32,
    visible_slot: usize,
    reduce_motion: bool,
) -> (f32, f32) {
    if reduce_motion || !reveal_t.is_finite() || reveal_t >= 0.999 {
        return (1.0, 0.0);
    }
    let elapsed = reveal_t.clamp(0.0, 1.0) * DETAIL_TRACKS_REVEAL_DURATION_SEC;
    let slot = visible_slot.min(DETAIL_TRACK_MAX_STAGGER_SLOTS) as f32;
    let delay = slot * DETAIL_TRACK_ROW_STAGGER_SEC;
    let local_t = ((elapsed - delay) / DETAIL_TRACK_ROW_FADE_SEC).clamp(0.0, 1.0);
    let inv = 1.0 - local_t;
    let eased = 1.0 - inv * inv * inv; // cubic ease-out
    let alpha = eased.clamp(0.0, 1.0);
    let dy = (1.0 - eased) * 10.0;
    (alpha, dy)
}

/// State machine coordinating the Detail 3-dot floating loader -> blurred expand fade-out +
/// top-to-bottom staggered track reveal. Guarantees 0% idle CPU once settled (`>= 1.0`) and
/// zero delay on instant SWR cache hits (`dots_shown == false`).
#[derive(Clone, Debug)]
pub struct DetailLoadTransition {
    /// Set to `true` only once the 3-dot loader actually renders during async loading.
    pub dots_shown: bool,
    /// Continuous wave phase (radians) driving the 3-dot breathing float.
    pub dots_phase: f32,
    /// `0.0 -> 1.0` over ~260ms: blurred expand + fade-out of the 3-dot loader (`1.0` = inactive).
    pub loader_exit_t: f32,
    /// `0.0 -> 1.0` over ~520ms: top-to-bottom staggered tracklist reveal (`1.0` = settled).
    pub tracks_reveal_t: f32,
    /// Vertical offset below the hero separator where the 3-dot loader was centered.
    pub anchor_offset_y: f32,
}

impl Default for DetailLoadTransition {
    fn default() -> Self {
        Self {
            dots_shown: false,
            dots_phase: 0.0,
            loader_exit_t: 1.0,
            tracks_reveal_t: 1.0,
            anchor_offset_y: 120.0,
        }
    }
}

impl DetailLoadTransition {
    /// Resets loader/reveal state cleanly when navigating to or away from a Detail page.
    pub fn reset(&mut self) {
        self.dots_shown = false;
        self.dots_phase = 0.0;
        self.loader_exit_t = 1.0;
        self.tracks_reveal_t = 1.0;
        self.anchor_offset_y = 120.0;
    }

    /// Marks that the 3-dot floating loader actually painted on screen at `offset_y` below the hero separator.
    pub fn mark_dots_rendered(&mut self, offset_y: f32) {
        self.dots_shown = true;
        self.loader_exit_t = 1.0;
        self.tracks_reveal_t = 1.0;
        self.anchor_offset_y = offset_y.clamp(56.0, 260.0);
    }

    /// Idempotent completion hook called when `detail_loading` flips `true -> false`.
    /// - If `dots_shown == true` and `!reduce_motion`: begins simultaneous blurred loader exit
    ///   (`0.0 -> 1.0`) and staggered tracklist reveal (`0.0 -> 1.0` when `has_tracks`).
    /// - If `dots_shown == false` (instant SWR cache hit) or `reduce_motion == true`: stays settled (`1.0`).
    pub fn on_loading_finished(&mut self, has_tracks: bool, reduce_motion: bool) {
        if !self.dots_shown {
            return;
        }
        self.dots_shown = false;
        if reduce_motion {
            self.loader_exit_t = 1.0;
            self.tracks_reveal_t = 1.0;
            return;
        }
        self.loader_exit_t = 0.0;
        self.tracks_reveal_t = if has_tracks { 0.0 } else { 1.0 };
    }

    /// Advances the 3-dot wave phase or exit/reveal timers by `dt` seconds.
    pub fn step(
        &mut self,
        dt: f32,
        on_detail_route: bool,
        detail_loading: bool,
        has_tracks: bool,
        reduce_motion: bool,
    ) {
        if !on_detail_route {
            self.reset();
            return;
        }
        if detail_loading {
            if !reduce_motion {
                self.dots_phase = (self.dots_phase + dt * 3.8) % (std::f32::consts::TAU * 100.0);
            }
            return;
        }
        // Catch programmatic `detail_loading = false` transitions idempotently if not already consumed.
        if self.dots_shown {
            self.on_loading_finished(has_tracks, reduce_motion);
        }
        if reduce_motion {
            self.loader_exit_t = 1.0;
            self.tracks_reveal_t = 1.0;
            return;
        }
        if self.loader_exit_t < 1.0 {
            self.loader_exit_t =
                (self.loader_exit_t + dt / DETAIL_LOADER_EXIT_DURATION_SEC).min(1.0);
        }
        if self.tracks_reveal_t < 1.0 {
            self.tracks_reveal_t =
                (self.tracks_reveal_t + dt / DETAIL_TRACKS_REVEAL_DURATION_SEC).min(1.0);
        }
    }

    /// Returns `true` ONLY while the 3-dot wave is actively oscillating or exit/reveal is in progress.
    /// Returns `false` once both transitions settle (`>= 1.0`) or under `reduce_motion` (0% idle CPU).
    #[inline]
    pub fn is_animating(&self, on_detail_route: bool, detail_loading: bool, reduce_motion: bool) -> bool {
        if !on_detail_route || reduce_motion {
            return false;
        }
        detail_loading || self.loader_exit_t < 0.999 || self.tracks_reveal_t < 0.999
    }
}

/// Renders the centered 3-dot floating wave loader (when `exit_t == 0.0`) or its softly blurred
/// expanding dissolve (`exit_t in 0.0..1.0`) in light- and dark-mode adaptive ink.
pub fn draw_detail_loading_dots(
    r: &D2DRenderer,
    center_x: f32,
    center_y: f32,
    phase: f32,
    exit_t: f32,
    reduce_motion: bool,
) {
    if exit_t >= 0.999 {
        return;
    }
    let exit_clamped = exit_t.clamp(0.0, 1.0);
    let dots = eval_detail_loading_dots(phase, reduce_motion);
    let ink = Theme::text_primary();

    if exit_clamped <= 0.001 {
        let spacing = 24.0f32;
        for (d, &(dy, rad, alpha)) in dots.iter().enumerate() {
            let dx = ((d as f32) - 1.0) * spacing;
            let cx = center_x + dx;
            let cy = center_y + dy;
            r.fill_radial_glow(
                cx,
                cy,
                rad * 2.1,
                rad * 2.1,
                ink.with_alpha(alpha * 0.18),
                ink.with_alpha(0.0),
            );
            r.fill_circle(cx, cy, rad, ink.with_alpha(alpha));
        }
        return;
    }

    // Smooth blurred expand + Gaussian multi-ring fade-out (`exit_t: 0.0 -> 1.0`)
    let e = 1.0 - (1.0 - exit_clamped).powi(3);
    let fade = (1.0 - exit_clamped).powi(2);
    if fade <= 0.004 {
        return;
    }
    let spacing = 24.0 + e * 12.0;
    let core_sharp = (1.0 - e * 1.45).clamp(0.0, 1.0);

    for (d, &(dy, rad, alpha)) in dots.iter().enumerate() {
        let dx = ((d as f32) - 1.0) * spacing;
        let cx = center_x + dx;
        let cy = center_y + dy * (1.0 - e * 0.65);
        let base_a = alpha * fade;

        // Multi-ring expanding Gaussian-profile blur bloom (zero offscreen D2D target risk)
        r.fill_radial_glow(
            cx,
            cy,
            rad * (1.85 + e * 4.4),
            rad * (1.85 + e * 4.4),
            ink.with_alpha(base_a * 0.24),
            ink.with_alpha(0.0),
        );
        r.fill_radial_glow(
            cx,
            cy,
            rad * (1.30 + e * 2.8),
            rad * (1.30 + e * 2.8),
            ink.with_alpha(base_a * 0.36),
            ink.with_alpha(0.0),
        );
        r.fill_radial_glow(
            cx,
            cy,
            rad * (0.95 + e * 1.45),
            rad * (0.95 + e * 1.45),
            ink.with_alpha(base_a * 0.44),
            ink.with_alpha(0.0),
        );
        let core_a = base_a * core_sharp;
        if core_a > 0.005 {
            r.fill_circle(cx, cy, rad * (1.0 + e * 0.35), ink.with_alpha(core_a));
        }
    }
}

impl AppUi {
    #[inline]
    pub(in crate::app_ui) fn is_albums_cover_flow_active(&self) -> bool {
        self.route == PageRoute::LibAlbums
            && self.albums_cover_flow
            && self.lib_cards.get("albums").is_some_and(|c| !c.is_empty())
    }

    pub(in crate::app_ui) fn playlist_cover_flow_items(&self) -> Vec<MediaCardItem> {
        let base: &[MediaCardItem] = match self.lib_cards.get("playlists") {
            Some(v) if !v.is_empty() => v.as_slice(),
            _ => self.sidebar_playlists.as_slice(),
        };
        let mut out = base.to_vec();
        out.extend(self.sidebar_virtual_playlist_extras(base));
        out
    }

    #[inline]
    pub(in crate::app_ui) fn playlist_cover_flow_count(&self) -> usize {
        let is_bili = self.settings.playback_backend == PlaybackBackend::Bilibili;
        let base: &[MediaCardItem] = match self.lib_cards.get("playlists") {
            Some(v) if !v.is_empty() => v.as_slice(),
            _ => self.sidebar_playlists.as_slice(),
        };
        let base_count = if is_bili {
            base.iter()
                .filter(|c| {
                    !bilibili_api::is_bili_collection_kind(&c.kind)
                        && c.kind != "bili-history"
                        && c.kind != "bili-dynamic"
                })
                .count()
        } else {
            base.len()
        };
        base_count + self.sidebar_virtual_playlist_extras(base).len()
    }

    #[inline]
    pub(in crate::app_ui) fn is_playlists_cover_flow_active(&self) -> bool {
        self.route == PageRoute::LibPlaylists
            && self.playlists_cover_flow
            && self.playlist_cover_flow_count() > 0
    }

    #[inline]
    pub(in crate::app_ui) fn is_any_cover_flow_active(&self) -> bool {
        self.is_albums_cover_flow_active() || self.is_playlists_cover_flow_active()
    }

    // ========================================================================
    // Content Layer Router (Home, Browse, Radio, Detail, Search, Library, Visualizer, Settings)
    // ========================================================================
    pub(in crate::app_ui) fn draw_main_content_layer(
        &mut self,
        r: &mut D2DRenderer,
        area: RectF,
        win_rect: RectF,
        pre_drew_custom_bg: bool,
    ) {
        self.last_visible_playing_row_rect = None;
        self.last_detail_hero_rect = None;
        self.last_detail_dots_btn_rect = None;
        self.local_filter_rect = RectF::default();
        self.detail_desc_rect = RectF::default();
        self.detail_desc_max_scroll_y = 0.0;
        self.alpha_index.visible = false;
        let cover_flow_active = self.is_any_cover_flow_active();
        // Nonlinear quintic ease-out page transition (`1 - (1 - t)^4`) across ALL routes!
        // Keep `art_rect` / destination cards rock-steady during Hero Cover Launch or Cover Return flights!
        let has_hero_launch = self.cover_launch_anim.is_some()
            && matches!(self.route, PageRoute::ContainerDetail { .. });
        let has_hero_return = self.cover_return_anim.is_some()
            || self.album_bg_expand.as_ref().is_some_and(|ab| ab.is_closing);
        let trans_t = self.route_trans.clamp(0.0, 1.0);
        let ease = 1.0 - (1.0 - trans_t).powi(4);
        let trans_dy = if self.settings.reduce_motion || has_hero_launch || has_hero_return {
            0.0
        } else {
            (1.0 - ease) * 18.0 * self.route_trans_dir
        };
        let trans_alpha = if has_hero_launch || has_hero_return {
            1.0
        } else {
            (0.20 + 0.80 * ease).clamp(0.0, 1.0)
        };
        let trans_layer_bounds = if (self.route == PageRoute::Visualizer
            && (!self.viz_state.style.is_instrument() || self.is_window_fullscreen))
            || cover_flow_active
        {
            win_rect
        } else {
            area
        };
        let pushed_trans = if trans_alpha < 0.996 && !self.settings.reduce_motion && r.width_px < 1920 {
            r.push_opacity_layer(trans_layer_bounds, trans_alpha)
        } else {
            false
        };

        if self.route == PageRoute::Visualizer {
            let viz_area = RectF::new(area.x, area.y + trans_dy, area.w, area.h);
            let fps = self.measured_fps;
            let is_anim = self.needs_continuous_animation();
            let cap_lbl = self
                .settings
                .viz_fps_cap
                .resolved_label(self.current_monitor_hz, self.settings.viz_custom_fps);
            let show_sp_pill = self.show_advanced_spatial;
            let mpos = self.mouse_pos;
            let mdown = self.mouse_down;
            let red_tr = self.glass_off();
            let viz_track = crate::viz_support::VizTrackMeta::from(&self.smtc);
            if !self.viz_state.style.is_instrument() || self.is_window_fullscreen {
                self.viz_state
                    .set_immersive_viewport(win_rect, self.immersive_viz_hud_alpha);
            }
            self.viz_state.draw(
                r,
                viz_area,
                &self.latest_viz_snap,
                &viz_track,
                self.smtc.stream_specs.as_ref(),
                self.smtc.audio_quality.as_deref(),
                &self.audio_prefs,
                &self.devices,
                self.smtc.artwork_url.as_deref(),
                fps,
                is_anim,
                &cap_lbl,
                show_sp_pill,
                mpos,
                mdown,
                red_tr,
            );
            if pushed_trans {
                r.pop_layer();
            }
            self.max_scroll_y = 0.0;
            return;
        }

        if cover_flow_active {
            self.scroll_y = 0.0;
            self.scroll_target_y = 0.0;
            self.scroll_vel_y = 0.0;
            self.max_scroll_y = 0.0;
            r.push_clip(win_rect);
        } else {
            r.push_clip(area);
        }
        let custom_bg_cfg = self.custom_bg_config();
        let drew_custom_bg = if pre_drew_custom_bg {
            true
        } else if custom_bg_cfg.is_active() {
            r.draw_custom_background(win_rect, &custom_bg_cfg, self.settings.reduce_motion)
        } else {
            false
        };
        if !drew_custom_bg && self.route == PageRoute::Settings && self.album_bg_expand.is_none() {
            // Crisp iPadOS grouped canvas (`#F2F2F7` in Light Mode, `#08080A` in Dark Mode)
            r.fill_rect(area, Theme::settings_canvas_bg());
        }

        let pad_x = 32.0;
        let extra_right_pad = if route_supports_alpha_index(&self.route, self.albums_cover_flow)
            && !(self.settings.playback_backend == PlaybackBackend::Bilibili
                && self.route == PageRoute::LibAlbums)
        {
            ALPHA_CONTENT_EXTRA_RIGHT_PAD_DIP
        } else {
            0.0
        };
        let start_y = MAIN_CONTENT_TOP_Y - self.scroll_y + trans_dy;
        let inner_w = (area.w - pad_x * 2.0 - extra_right_pad).max(200.0);
        let x0 = area.x + pad_x;

        let end_y = match self.route.clone() {
            PageRoute::Home => {
                if self.settings.playback_backend == PlaybackBackend::CustomSource {
                    self.visible_home_motion_urls.clear();
                    self.visible_home_motion_targets.clear();
                    self.prefetch_home_motion_targets.clear();
                    self.rendered_home_motion_urls.clear();
                    self.rendered_home_motion_cards.clear();
                    self.draw_custom_sources_home_page(r, x0, start_y, inner_w)
                } else {
                    let heading = self.settings.playback_backend.home_heading();
                    let allow_motion = self.settings.playback_backend.supports_motion_artwork();
                    if !self.home_sections.is_empty() {
                        let sections = std::mem::take(&mut self.home_sections);
                        let out_y = self.draw_home_sections_page(
                            r,
                            x0,
                            start_y,
                            inner_w,
                            heading,
                            &sections,
                            allow_motion,
                            false,
                        );
                        self.home_sections = sections;
                        out_y
                    } else if !self.home_shelves.is_empty() {
                        let shelves = std::mem::take(&mut self.home_shelves);
                        let out_y = self.draw_editorial_shelves_page(
                            r,
                            x0,
                            start_y,
                            inner_w,
                            heading,
                            &shelves,
                            allow_motion,
                        );
                        self.home_shelves = shelves;
                        out_y
                    } else {
                        self.visible_home_motion_urls.clear();
                        self.visible_home_motion_targets.clear();
                        self.prefetch_home_motion_targets.clear();
                        self.rendered_home_motion_urls.clear();
                        self.rendered_home_motion_cards.clear();
                        self.draw_home_or_browse(r, x0, start_y, inner_w, heading)
                    }
                }
            }
            PageRoute::Browse => {
                if self.settings.playback_backend == PlaybackBackend::CustomSource {
                    self.draw_custom_sources_home_page(r, x0, start_y, inner_w)
                } else {
                    let heading = self.settings.playback_backend.browse_heading();
                    self.visible_home_motion_urls.clear();
                    self.visible_home_motion_targets.clear();
                    self.prefetch_home_motion_targets.clear();
                    self.rendered_home_motion_urls.clear();
                    self.rendered_home_motion_cards.clear();
                    if !self.browse_sections.is_empty() {
                        let sections = std::mem::take(&mut self.browse_sections);
                        let out_y = self.draw_home_sections_page(
                            r,
                            x0,
                            start_y,
                            inner_w,
                            heading,
                            &sections,
                            false,
                            true,
                        );
                        self.browse_sections = sections;
                        out_y
                    } else if !self.browse_shelves.is_empty() {
                        let shelves = std::mem::take(&mut self.browse_shelves);
                        let out_y = self.draw_editorial_shelves_page(
                            r,
                            x0,
                            start_y,
                            inner_w,
                            heading,
                            &shelves,
                            false,
                        );
                        self.browse_shelves = shelves;
                        out_y
                    } else if !self.home_sections.is_empty() {
                        let sections = std::mem::take(&mut self.home_sections);
                        let out_y = self.draw_home_sections_page(
                            r,
                            x0,
                            start_y,
                            inner_w,
                            heading,
                            &sections,
                            false,
                            false,
                        );
                        self.home_sections = sections;
                        out_y
                    } else if !self.home_shelves.is_empty() {
                        let shelves = std::mem::take(&mut self.home_shelves);
                        let out_y = self.draw_editorial_shelves_page(
                            r,
                            x0,
                            start_y,
                            inner_w,
                            heading,
                            &shelves,
                            false,
                        );
                        self.home_shelves = shelves;
                        out_y
                    } else {
                        self.draw_home_or_browse(r, x0, start_y, inner_w, heading)
                    }
                }
            }
            PageRoute::Radio => {
                let heading = self.settings.playback_backend.radio_heading();
                self.visible_home_motion_urls.clear();
                self.visible_home_motion_targets.clear();
                self.prefetch_home_motion_targets.clear();
                self.rendered_home_motion_urls.clear();
                self.rendered_home_motion_cards.clear();
                if !self.radio_shelves.is_empty() {
                    let shelves = std::mem::take(&mut self.radio_shelves);
                    let out_y = self.draw_editorial_shelves_page(
                        r,
                        x0,
                        start_y,
                        inner_w,
                        heading,
                        &shelves,
                        false,
                    );
                    self.radio_shelves = shelves;
                    out_y
                } else {
                    let cards = std::mem::take(&mut self.radio_cards);
                    let out_y = self.draw_cards_page(r, x0, start_y, inner_w, heading, &cards, false);
                    self.radio_cards = cards;
                    out_y
                }
            }
            PageRoute::ContainerDetail { .. } => {
                // Album expand backdrop renders strictly at Z=0 beneath all artwork, text, and
                // controls; never clip detail foreground content to the partial backdrop sheet!
                self.draw_container_detail_page(r, x0, start_y, inner_w)
            }
            PageRoute::Search => self.draw_search_page(r, x0, start_y, inner_w),
            PageRoute::LibSongs => self.draw_library_songs_page(r, x0, start_y, inner_w),
            PageRoute::LibDownloads => self.draw_downloads_page(r, x0, start_y, inner_w),
            PageRoute::LocalMusic => {
                self.draw_local_music_page(r, x0, MAIN_CONTENT_TOP_Y + trans_dy, inner_w, area.bottom())
            }
            PageRoute::LibRecent => self.draw_recent_history_page(r, x0, start_y, inner_w),
            PageRoute::LibAlbums => {
                let is_bili = self.settings.playback_backend == PlaybackBackend::Bilibili;
                let c = self.lib_cards.remove("albums").unwrap_or_default();
                let out_y = if is_bili {
                    self.draw_cards_page(r, x0, start_y, inner_w, "动态", &c, true)
                } else if self.albums_cover_flow && !c.is_empty() {
                    self.draw_albums_cover_flow_page(r, area, win_rect, drew_custom_bg, &c)
                } else {
                    self.draw_alpha_grouped_cards_page(r, x0, start_y, inner_w, "专辑", &c, 2)
                };
                if !c.is_empty() {
                    self.lib_cards.insert("albums".to_string(), c);
                }
                out_y
            }
            PageRoute::LibArtists => {
                let is_bili = self.settings.playback_backend == PlaybackBackend::Bilibili;
                let c = self.lib_cards.remove("artists").unwrap_or_default();
                let heading = if is_bili { "我的关注" } else { "艺人" };
                let out_y =
                    self.draw_alpha_grouped_cards_page(r, x0, start_y, inner_w, heading, &c, 1);
                if !c.is_empty() {
                    self.lib_cards.insert("artists".to_string(), c);
                }
                out_y
            }
            PageRoute::LibPlaylists => {
                let is_bili = self.settings.playback_backend == PlaybackBackend::Bilibili;
                let all_lbl = if is_bili { "所有收藏夹" } else { "所有播放列表" };
                let mut c = self.lib_cards.remove("playlists").unwrap_or_default();
                let had_lib_playlists = !c.is_empty();
                let raw_backup = if had_lib_playlists && is_bili {
                    Some(c.clone())
                } else {
                    None
                };
                if !had_lib_playlists && self.playlists_cover_flow && !self.sidebar_playlists.is_empty() {
                    c = self.sidebar_playlists.clone();
                }
                if is_bili {
                    c.retain(|item| {
                        !bilibili_api::is_bili_collection_kind(&item.kind)
                            && item.kind != "bili-history"
                            && item.kind != "bili-dynamic"
                    });
                }
                // Zero-copy: temporarily append local AM virtual playlists to the owned list and
                // truncate afterwards instead of deep-cloning every playlist card each frame.
                let base_len = c.len();
                let extras = self.sidebar_virtual_playlist_extras(&c);
                c.extend(extras);
                let out_y = if self.playlists_cover_flow && !c.is_empty() {
                    self.draw_items_cover_flow_page(
                        r,
                        area,
                        win_rect,
                        drew_custom_bg,
                        all_lbl,
                        &c,
                        true,
                    )
                } else {
                    let heading = if c.is_empty() {
                        all_lbl.to_string()
                    } else {
                        format!("{all_lbl} · {}", c.len())
                    };
                    self.draw_cards_page(r, x0, start_y, inner_w, &heading, &c, true)
                };
                if had_lib_playlists {
                    if let Some(orig) = raw_backup {
                        self.lib_cards.insert("playlists".to_string(), orig);
                    } else {
                        c.truncate(base_len);
                        self.lib_cards.insert("playlists".to_string(), std::mem::take(&mut c));
                    }
                }
                out_y
            }
            PageRoute::LibForYou => {
                let heading = match self.settings.playback_backend {
                    PlaybackBackend::Bilibili => "助眠精选",
                    PlaybackBackend::KuGou => "每日推荐",
                    _ => "专属推荐",
                };
                let c = self.lib_cards.remove("foryou").unwrap_or_default();
                let out_y = self.draw_cards_page(r, x0, start_y, inner_w, heading, &c, true);
                if !c.is_empty() {
                    self.lib_cards.insert("foryou".to_string(), c);
                }
                out_y
            }
            PageRoute::Settings => self.draw_settings_page(r, x0, start_y, inner_w),
            PageRoute::Visualizer => start_y,
        };

        r.pop_clip();
        if pushed_trans {
            r.pop_layer();
        }

        if cover_flow_active {
            self.max_scroll_y = 0.0;
            self.scroll_y = 0.0;
            self.scroll_target_y = 0.0;
        } else {
            let content_total_h = (end_y - trans_dy + self.scroll_y) + 164.0;
            self.max_scroll_y = (content_total_h - area.h).max(0.0);
            if self.scroll_target_y > self.max_scroll_y {
                self.scroll_target_y = self.max_scroll_y;
            }
        }
    }

    // ========================================================================
    // Full-Window Cover Flow View (Albums & All Playlists, adapts live center & HUD to sidebar state)
    // ========================================================================
    pub(in crate::app_ui) fn draw_albums_cover_flow_page(
        &mut self,
        r: &mut D2DRenderer,
        area: RectF,
        win_rect: RectF,
        drew_custom_bg: bool,
        albums: &[MediaCardItem],
    ) -> f32 {
        self.draw_items_cover_flow_page(r, area, win_rect, drew_custom_bg, "专辑", albums, false)
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::app_ui) fn draw_items_cover_flow_page(
        &mut self,
        r: &mut D2DRenderer,
        area: RectF,
        win_rect: RectF,
        drew_custom_bg: bool,
        heading: &str,
        albums: &[MediaCardItem],
        is_playlists: bool,
    ) -> f32 {
        let count = albums.len();
        if count == 0 {
            return area.y;
        }
        let max_i = (count - 1) as i32;
        let cur_f = if is_playlists {
            self.playlists_cover_flow_target = self.playlists_cover_flow_target.clamp(0, max_i);
            self.playlists_cover_flow_index =
                self.playlists_cover_flow_index.clamp(0.0, max_i as f32);
            self.playlists_cover_flow_index
        } else {
            self.cover_flow_target = self.cover_flow_target.clamp(0, max_i);
            self.cover_flow_index = self.cover_flow_index.clamp(0.0, max_i as f32);
            self.cover_flow_index
        };
        let center_idx = (cur_f.round() as i32).clamp(0, max_i);
        let cur_album = &albums[center_idx as usize];
        let is_light = Theme::is_light();

        // Adaptive stage framing: covers the entire `win_rect` (0..win_w x 0..win_h) behind the
        // translucent sidebar, top bar, and bottom mini-player, while centering the hero sleeve
        // and interactive controls strictly inside the live `area` (adapting smoothly to sidebar
        // open vs collapsed state!).
        let safe_top = TOP_BAR_GUARD_H + 10.0;
        let header_h = 34.0;
        let header_bottom = safe_top + header_h + 6.0;
        let bottom_clearance = Theme::MINI_PLAYER_HEIGHT + Theme::MINI_PLAYER_BOTTOM_MARGIN + 20.0;
        let safe_bottom = (win_rect.bottom() - bottom_clearance).max(header_bottom + 220.0);
        let meta_block_h = 94.0;
        let meta_y = (safe_bottom - meta_block_h).max(header_bottom + 170.0);
        let stage_v_h = (meta_y - header_bottom).max(170.0);

        let center_x = area.center_x();
        let hero_sz = (stage_v_h * 0.56).min(area.w * 0.30).clamp(168.0, 310.0);
        let refl_h = (hero_sz * 0.42).clamp(24.0, hero_sz);
        let center_y = header_bottom + (stage_v_h - refl_h) * 0.50;
        let horizon_y = center_y + hero_sz * 0.5 + 1.5;

        // 1. Full-window studio backdrop across `win_rect` (when no custom background is active).
        if !drew_custom_bg {
            let (bg_top, bg_bot) = if is_light {
                (Color::rgb(246, 247, 251), Color::rgb(232, 236, 244))
            } else {
                (Color::rgb(13, 14, 19), Color::rgb(6, 7, 10))
            };
            r.fill_linear_gradient_rect(
                win_rect,
                0.0,
                win_rect.x,
                win_rect.y,
                win_rect.x,
                win_rect.bottom(),
                bg_top,
                bg_bot,
            );

            // Seamless wide radial floor band (no hard horizontal seam cutting through side sleeves)
            let (floor_inner, floor_outer) = if is_light {
                (Color::rgba(186, 194, 210, 0.24), Color::rgba(220, 224, 234, 0.0))
            } else {
                (Color::rgba(255, 255, 255, 0.042), Color::rgba(0, 0, 0, 0.0))
            };
            r.fill_radial_glow(
                center_x,
                horizon_y + 28.0,
                win_rect.w * 0.72,
                165.0,
                floor_inner,
                floor_outer,
            );

            // Soft artwork-tinted ambient aura behind the hero cover (flows behind sidebar too)
            if let Some(pal) = cur_album
                .artwork_url
                .as_deref()
                .and_then(|u| r.get_artwork_palette(u))
            {
                let glow_col = pal[0].lerp(pal[1], 0.35);
                r.fill_radial_glow(
                    center_x,
                    center_y - hero_sz * 0.06,
                    (area.w * 0.62).max(hero_sz * 1.9),
                    hero_sz * 1.25,
                    glow_col.with_alpha(if is_light { 0.11 } else { 0.18 }),
                    glow_col.with_alpha(0.0),
                );
            }

            // Studio spotlight glow beneath the active cover on the floor
            r.fill_radial_glow(
                center_x,
                horizon_y + hero_sz * 0.14,
                hero_sz * 1.55,
                hero_sz * 0.62,
                if is_light {
                    Color::rgba(255, 255, 255, 0.45)
                } else {
                    Color::rgba(255, 255, 255, 0.075)
                },
                Color::rgba(255, 255, 255, 0.0),
            );
        }

        // 2. Pre-warm artwork & compute sleeve ribbon extent spanning full `win_rect`
        let base_step = hero_sz * 0.62;
        let extra_step = hero_sz * 0.27;
        let max_side_span = center_x.max(win_rect.w - center_x) + hero_sz * 0.8;
        let max_d = (((max_side_span - base_step).max(0.0) / extra_step).ceil() as i32 + 1)
            .clamp(6, 14);

        let pre_span = (max_d + 1).min(12);
        let pre_lo = (center_idx - pre_span).max(0) as usize;
        let pre_hi = ((center_idx + pre_span).min(max_i)) as usize;
        for idx in pre_lo..=pre_hi {
            if let Some(ref u) = albums[idx].artwork_url {
                let is_near_center = (idx as i32 - center_idx).abs() <= 1;
                self.request_artwork(r, u, is_near_center);
            }
        }

        // Painter's order: draw outer sleeves -> inner sleeves -> centered hero album
        let mut draw_order: Vec<i32> = Vec::with_capacity((max_d as usize) * 2 + 1);
        for d in (1..=max_d).rev() {
            let l_idx = center_idx - d;
            if l_idx >= 0 {
                draw_order.push(l_idx);
            }
            let r_idx = center_idx + d;
            if r_idx <= max_i {
                draw_order.push(r_idx);
            }
        }
        draw_order.push(center_idx);

        // Interactive hit-region guard strictly constrained to `area` (`x >= area.x`, below top bar,
        // above mini-player) so sleeves extending behind the translucent sidebar never steal clicks
        // from sidebar navigation items!
        let interactive_bounds = RectF::new(
            area.x,
            TOP_BAR_GUARD_H,
            area.w,
            (safe_bottom - TOP_BAR_GUARD_H).max(1.0),
        );

        // Pre-compute visible sleeve transforms in painter's order (outer -> inner -> centered hero).
        struct SleeveLayout {
            idx: i32,
            rect: RectF,
            cx: f32,
            sleeve_sz: f32,
            sx: f32,
            tilt_skew: f32,
            dim_a: f32,
            refl_a: f32,
            is_center: bool,
            hide_for_return: bool,
        }
        let mut sleeves: Vec<SleeveLayout> = Vec::with_capacity(draw_order.len());
        let mut center_hit_rect = RectF::new(
            center_x - hero_sz * 0.5,
            center_y - hero_sz * 0.5,
            hero_sz,
            hero_sz,
        );
        for idx in draw_order {
            let rel = (idx as f32) - cur_f;
            let abs_rel = rel.abs();
            let sign = if rel < 0.0 { -1.0 } else { 1.0 };
            let is_center = abs_rel < 0.35;

            let sleeve_sz = if abs_rel < 1.0 {
                hero_sz * (1.0 - 0.20 * abs_rel)
            } else {
                hero_sz * (0.80 - (abs_rel - 1.0).min(8.0) * 0.016).max(0.62)
            };
            let dx = if abs_rel <= 1.0 {
                rel * base_step
            } else {
                sign * (base_step + (abs_rel - 1.0) * extra_step)
            };
            let sx = if abs_rel < 1.0 {
                1.0 - 0.36 * abs_rel
            } else {
                0.64
            };
            let tilt_skew = if abs_rel < 1.0 {
                -sign * 0.19 * abs_rel
            } else {
                -sign * 0.19
            };
            let dim_a = (abs_rel * 0.13).clamp(0.0, 0.54);
            let refl_a = (1.0 - abs_rel * 0.10).clamp(0.20, 0.92);

            let cx = center_x + dx;
            // Tuck recessed side sleeves slightly upward so their inner tilted corner stays cleanly
            // behind the centered hero's bottom edge instead of poking below the reflection seam.
            let cy = center_y - (abs_rel.min(1.0) * 4.0);
            let rect = RectF::new(cx - sleeve_sz * 0.5, cy - sleeve_sz * 0.5, sleeve_sz, sleeve_sz);
            if rect.right() < win_rect.x - 40.0 || rect.x > win_rect.right() + 40.0 {
                continue;
            }
            let item = &albums[idx as usize];
            let hide_for_return = idx == center_idx
                && self.track_cover_return_card_slot(&item.id, rect, 12.0);
            if idx == center_idx {
                center_hit_rect = rect;
            }
            sleeves.push(SleeveLayout {
                idx,
                rect,
                cx,
                sleeve_sz,
                sx,
                tilt_skew,
                dim_a,
                refl_a,
                is_center,
                hide_for_return,
            });
        }

        // Two-pass rendering across `win_rect` (Pass 1: all transparent-fading reflections;
        // Pass 2: all opaque sleeve bodies) so no reflection ever ghosts over an adjacent cover!
        for s in &sleeves {
            if !s.hide_for_return {
                r.draw_cover_flow_sleeve_reflection(
                    albums[s.idx as usize].artwork_url.as_deref(),
                    s.rect,
                    s.tilt_skew,
                    s.sx,
                    s.dim_a,
                    s.refl_a,
                    s.is_center,
                );
            }
        }
        for s in &sleeves {
            if !s.hide_for_return {
                r.draw_cover_flow_sleeve_body(
                    albums[s.idx as usize].artwork_url.as_deref(),
                    s.rect,
                    s.tilt_skew,
                    s.sx,
                    s.dim_a,
                    s.is_center,
                );
            }
            if s.idx != center_idx {
                let vis_w = s.sleeve_sz * s.sx;
                let hit_r = RectF::new(s.cx - vis_w * 0.5, s.rect.y, vis_w, s.sleeve_sz);
                if let Some(clipped_hit) = intersect_rect(hit_r, interactive_bounds) {
                    self.hit_regions.push(HitRegion {
                        rect: clipped_hit,
                        action: UiAction::CoverFlowSelect(s.idx),
                    });
                }
            }
        }

        // Register centered album click -> launches Hero Album Cover Zoom Animation straight into tracklist!
        if let Some(clipped_center) = intersect_rect(center_hit_rect, interactive_bounds) {
            self.hit_regions.push(HitRegion {
                rect: clipped_center,
                action: UiAction::OpenContainerFromCard {
                    kind: cur_album.kind.clone(),
                    id: cur_album.id.clone(),
                    title_hint: cur_album.title.clone(),
                    artwork_url: cur_album.artwork_url.clone(),
                    motion_video_url: None,
                    card_rect: center_hit_rect,
                    card_radius: 12.0,
                },
            });
        }

        // 3. Minimal HUD header inside `area` (below `TOP_BAR_GUARD_H`, no easter-egg badge)
        r.draw_text(
            heading,
            RectF::new(area.x + 28.0, safe_top, 260.0, 32.0),
            24.0,
            700,
            Theme::text_primary(),
            TextAlign::Left,
            true,
            false,
        );

        let back_lbl = crate::i18n::translate_ui_text("返回网格");
        let back_tw = r.measure_single_line_text_width(back_lbl.as_ref(), 12.2, 600);
        let back_icon_sz = 13.0;
        let back_gap = 6.0;
        let back_w = (back_icon_sz + back_gap + back_tw + 26.0).clamp(96.0, 180.0);
        let back_btn = RectF::new(area.right() - 28.0 - back_w, safe_top + 1.0, back_w, 30.0);
        let back_hov = self.mouse_pos.1 >= TOP_BAR_GUARD_H
            && back_btn.contains(self.mouse_pos.0, self.mouse_pos.1);
        r.draw_liquid_glass_button(
            back_btn,
            15.0,
            GlassBtnVariant::Regular,
            back_hov,
            self.mouse_down,
            self.mouse_pos,
            self.glass_off(),
        );
        let back_content_w = (back_icon_sz + back_gap + back_tw).min(back_btn.w - 16.0);
        let back_start_x = back_btn.center_x() - back_content_w * 0.5;
        let back_fg = Theme::text_primary().with_alpha(if back_hov { 1.0 } else { 0.88 });
        r.draw_icon(
            SfIcon::Grid,
            RectF::new(
                back_start_x,
                back_btn.center_y() - back_icon_sz * 0.5,
                back_icon_sz,
                back_icon_sz,
            ),
            back_fg,
        );
        r.draw_text(
            "返回网格",
            RectF::new(
                back_start_x + back_icon_sz + back_gap,
                back_btn.y,
                (back_btn.right() - (back_start_x + back_icon_sz + back_gap) - 8.0).max(20.0),
                back_btn.h,
            ),
            12.2,
            if back_hov { 600 } else { 500 },
            back_fg,
            TextAlign::Left,
            true,
            false,
        );
        self.hit_regions.push(HitRegion {
            rect: back_btn,
            action: UiAction::ToggleAlbumsCoverFlow,
        });

        // 4. Centered Album Metadata + Scrub Track / Pagination Dots (above bottom MiniPlayer)
        let text_pad = 72.0;
        let text_w = (area.w - text_pad * 2.0).max(160.0);
        let text_x = area.x + (area.w - text_w) * 0.5;
        r.draw_text(
            &cur_album.title,
            RectF::new(text_x, meta_y, text_w, 26.0),
            20.0,
            700,
            Theme::text_primary(),
            TextAlign::Center,
            true,
            false,
        );
        r.draw_text(
            &cur_album.subtitle,
            RectF::new(text_x, meta_y + 28.0, text_w, 20.0),
            13.5,
            500,
            Theme::text_secondary(),
            TextAlign::Center,
            true,
            false,
        );

        let nav_y = meta_y + 56.0;
        if count > 1 && count <= 15 {
            let dot_h = 6.0;
            let active_w = 18.0;
            let idle_w = 6.0;
            let gap = 7.0;
            let total_w =
                active_w + ((count - 1) as f32) * idle_w + ((count - 1) as f32) * gap;
            let mut dx_dot = center_x - total_w * 0.5;
            for i in 0..count {
                let is_cur = i as i32 == center_idx;
                let dw = if is_cur { active_w } else { idle_w };
                let dot_r = RectF::new(dx_dot, nav_y, dw, dot_h);
                let hit_dot = RectF::new(dx_dot - 3.5, nav_y - 7.0, dw + 7.0, 20.0);
                let dot_hov = hit_dot.contains(self.mouse_pos.0, self.mouse_pos.1);
                let col = if is_cur {
                    Theme::text_primary().with_alpha(0.92)
                } else if dot_hov {
                    Theme::ink(0.54)
                } else {
                    Theme::ink(0.24)
                };
                r.fill_rounded_rect(dot_r, dot_h * 0.5, col);
                if let Some(clamped_dot) = intersect_rect(hit_dot, interactive_bounds) {
                    self.hit_regions.push(HitRegion {
                        rect: clamped_dot,
                        action: UiAction::CoverFlowSelect(i as i32),
                    });
                }
                dx_dot += dw + gap;
            }
        } else if count > 15 {
            let track_w = (area.w * 0.34).clamp(160.0, 320.0);
            let track_h = 5.0;
            let track_r = RectF::new(center_x - track_w * 0.5, nav_y + 0.5, track_w, track_h);
            r.fill_rounded_rect(track_r, track_h * 0.5, Theme::ink(0.16));
            let frac = (cur_f / (max_i.max(1) as f32)).clamp(0.0, 1.0);
            let thumb_w = 24.0;
            let thumb_x = track_r.x + (track_w - thumb_w) * frac;
            let fill_w = (thumb_x + thumb_w * 0.5 - track_r.x).clamp(track_h, track_w);
            r.fill_rounded_rect(
                RectF::new(track_r.x, track_r.y, fill_w, track_h),
                track_h * 0.5,
                Theme::ink(0.36),
            );
            r.fill_rounded_rect(
                RectF::new(thumb_x, nav_y, thumb_w, 6.0),
                3.0,
                Theme::text_primary().with_alpha(0.92),
            );
            let buckets = 15usize;
            let seg_w = track_w / (buckets as f32);
            for b in 0..buckets {
                let target = ((b as f32 / (buckets - 1) as f32) * (max_i as f32)).round() as i32;
                let seg_r = RectF::new(track_r.x + b as f32 * seg_w, nav_y - 7.0, seg_w, 20.0);
                if let Some(clamped_seg) = intersect_rect(seg_r, interactive_bounds) {
                    self.hit_regions.push(HitRegion {
                        rect: clamped_seg,
                        action: UiAction::CoverFlowSelect(target),
                    });
                }
            }
        }

        r.draw_mono_text(
            &format!("{} / {}", center_idx + 1, count),
            RectF::new(text_x, meta_y + 72.0, text_w, 16.0),
            11.2,
            500,
            Theme::text_muted(),
            TextAlign::Center,
            true,
        );

        // 5. Prev / Next Liquid Glass Controls positioned symmetrically inside `area`
        let prev_btn = RectF::new(area.x + 24.0, center_y - 20.0, 40.0, 40.0);
        let next_btn = RectF::new(area.right() - 64.0, center_y - 20.0, 40.0, 40.0);
        if center_idx > 0 {
            let hov = self.mouse_pos.1 >= TOP_BAR_GUARD_H
                && prev_btn.contains(self.mouse_pos.0, self.mouse_pos.1);
            r.draw_liquid_glass_button(
                prev_btn,
                20.0,
                GlassBtnVariant::Regular,
                hov,
                self.mouse_down,
                self.mouse_pos,
                self.glass_off(),
            );
            r.draw_icon(SfIcon::ChevronLeft, prev_btn.inset(11.0, 11.0), Theme::text_primary());
            self.hit_regions.push(HitRegion {
                rect: prev_btn,
                action: UiAction::CoverFlowSelect(center_idx - 1),
            });
        }
        if center_idx < max_i {
            let hov = self.mouse_pos.1 >= TOP_BAR_GUARD_H
                && next_btn.contains(self.mouse_pos.0, self.mouse_pos.1);
            r.draw_liquid_glass_button(
                next_btn,
                20.0,
                GlassBtnVariant::Regular,
                hov,
                self.mouse_down,
                self.mouse_pos,
                self.glass_off(),
            );
            r.draw_icon(SfIcon::ChevronRight, next_btn.inset(11.0, 11.0), Theme::text_primary());
            self.hit_regions.push(HitRegion {
                rect: next_btn,
                action: UiAction::CoverFlowSelect(center_idx + 1),
            });
        }

        win_rect.bottom()
    }

    // ========================================================================
    // Album / Playlist Hero + Tracklist Page (1:1 Match with Screenshot `WWDC26`!)
    // ========================================================================
    pub(in crate::app_ui) fn draw_container_detail_page(
        &mut self,
        r: &mut D2DRenderer,
        x0: f32,
        mut y: f32,
        w: f32,
    ) -> f32 {
        let art_sz = 228.0f32.min(w * 0.34).max(164.0);
        let art_rect = RectF::new(x0, y, art_sz, art_sz);
        self.last_detail_hero_rect = Some(art_rect);

        // Evaluate active Hero Album/Artist Cover Launch Zoom Animation (`clicked card -> detail hero`)
        let (route_id, route_kind, route_hint) = match &self.route {
            PageRoute::ContainerDetail {
                id,
                kind,
                title_hint,
            } => (id.clone(), kind.clone(), title_hint.clone()),
            _ => (String::new(), String::new(), String::new()),
        };
        let is_route_artist = is_artist_media_kind(&route_kind)
            || self
                .detail_data
                .as_ref()
                .is_some_and(|d| d.id == route_id && is_artist_media_kind(&d.kind))
            || (route_kind.is_empty()
                && self
                    .detail_data
                    .as_ref()
                    .is_some_and(|d| is_artist_media_kind(&d.kind)));
        let pending_rad = if is_route_artist { art_sz * 0.5 } else { 14.0 };
        self.last_detail_hero_radius = pending_rad;
        self.last_detail_hero_id = route_id.clone();
        self.last_detail_hero_kind = route_kind.clone();
        self.last_detail_hero_is_artist = is_route_artist;
        self.last_detail_hero_artwork = self
            .detail_data
            .as_ref()
            .filter(|d| d.id == route_id)
            .and_then(|d| d.artwork_url.clone())
            .or_else(|| {
                (self.pending_detail_id == route_id)
                    .then(|| self.pending_detail_artwork.clone())
                    .flatten()
            });
        self.last_detail_hero_fallback_artwork = (self.pending_detail_id == route_id)
            .then(|| self.pending_detail_artwork.clone())
            .flatten();
        let mut launch_anim_frame: Option<(RectF, f32, Option<String>, f32)> = None;
        if let Some(anim) = self.cover_launch_anim.clone() {
            if anim.target_id == route_id && !self.settings.reduce_motion {
                // Lock cover launch directly to `album_bg_expand_spring` so the flying cover
                // and expanding velvet color sheet ALWAYS move as one unified physical object!
                let linked_ab = self
                    .album_bg_expand
                    .as_ref()
                    .is_some_and(|ab| ab.target_id == route_id && !ab.is_closing);
                let (done, ease) = if linked_ab {
                    let et = self.album_bg_expand_spring.value.clamp(0.0, 1.0);
                    (et >= 0.992, et)
                } else {
                    let raw_t = (anim.started_at.elapsed().as_secs_f32() / anim.duration_sec)
                        .clamp(0.0, 1.0);
                    (raw_t >= 0.998, 1.0 - (1.0 - raw_t).powi(4))
                };
                if done {
                    self.cover_launch_anim = None;
                } else {
                    let cur_r = RectF::new(
                        anim.from_rect.x + (art_rect.x - anim.from_rect.x) * ease,
                        anim.from_rect.y + (art_rect.y - anim.from_rect.y) * ease,
                        anim.from_rect.w + (art_rect.w - anim.from_rect.w) * ease,
                        anim.from_rect.h + (art_rect.h - anim.from_rect.h) * ease,
                    );
                    let cur_rad =
                        compute_cover_launch_radius(anim.from_radius, art_sz, is_route_artist, ease);
                    let behind_smooth = if anim.shown_loading_skeleton {
                        1.0
                    } else {
                        0.62 + 0.38 * smoothstep(0.0, 0.88, ease)
                    };
                    launch_anim_frame = Some((cur_r, cur_rad, anim.artwork_url, behind_smooth));
                }
            } else {
                self.cover_launch_anim = None;
            }
        }

        let draw_flying_cover = |this: &mut Self,
                                 r: &mut D2DRenderer,
                                 cur_r: RectF,
                                 cur_rad: f32,
                                 primary: Option<&str>,
                                 fallback: Option<&str>| {
            r.draw_soft_cover_shadow(cur_r, cur_rad, 8.0, 12.0, 0.18);
            if let Some(u) = primary.filter(|s| !s.is_empty()) {
                this.request_artwork(r, u, true);
            } else if let Some(fb) = fallback.filter(|s| !s.is_empty()) {
                this.request_artwork(r, fb, false);
            }
            let drew_fly =
                r.draw_rounded_artwork_with_underlay(primary, fallback, true, cur_r, cur_rad, 1.0);
            if !drew_fly {
                r.fill_rounded_rect(cur_r, cur_rad, Theme::bg_elevated());
                r.draw_icon(
                    if is_route_artist {
                        SfIcon::PersonSquare
                    } else {
                        SfIcon::Albums
                    },
                    cur_r.inset(cur_r.w * 0.32, cur_r.h * 0.32),
                    Theme::text_muted(),
                );
            }
            r.stroke_rounded_rect(cur_r, cur_rad, Theme::ink(0.16), 1.1);
        };

        let motion_on = self.settings.motion_artwork_enabled && !self.settings.reduce_motion;

        if self.detail_loading {
            if let Some(ref mut anim) = self.cover_launch_anim {
                anim.shown_loading_skeleton = true;
            }
            let rx = art_rect.right() + 28.0;
            let rw = (x0 + w - rx).max(140.0);
            let pending_title = if !self.pending_detail_title.is_empty() && self.pending_detail_id == route_id {
                self.pending_detail_title.clone()
            } else {
                route_hint.clone()
            };
            let pending_art = if self.pending_detail_id == route_id {
                self.pending_detail_artwork.clone()
            } else {
                None
            };
            let pending_vid = if self.pending_detail_id == route_id {
                self.pending_detail_motion_url.clone()
            } else {
                None
            };

            // Keep the landed album/playlist cover continuously visible in `art_rect` while tracks load!
            // Zero black frames or disappearance after the 0.38s cover fly-in finishes!
            if let Some((cur_r, cur_rad, ref fly_art, _)) = launch_anim_frame {
                draw_flying_cover(
                    self,
                    r,
                    cur_r,
                    cur_rad,
                    fly_art.as_deref().or(pending_art.as_deref()),
                    pending_art.as_deref(),
                );
            } else {
                let mf = if motion_on && !is_route_artist {
                    pending_vid
                        .as_deref()
                        .and_then(|u| self.motion_art.latest_frame("detail_hero", Some(u)))
                } else {
                    None
                };
                if let (Some(u), Some(ref frame)) = (pending_vid.as_deref(), mf) {
                    let smooth_a = self.advance_detail_motion_crossfade(u);
                    if smooth_a < 0.995 {
                        draw_flying_cover(self, r, art_rect, pending_rad, pending_art.as_deref(), None);
                    } else {
                        r.draw_soft_cover_shadow(art_rect, pending_rad, 8.0, 12.0, 0.18);
                    }
                    if smooth_a > 0.005 {
                        let _ = r.draw_motion_artwork(frame, art_rect, pending_rad, smooth_a);
                        r.stroke_rounded_rect(art_rect, pending_rad, Theme::ink(0.14), 1.0);
                    }
                } else {
                    draw_flying_cover(self, r, art_rect, pending_rad, pending_art.as_deref(), None);
                }
            }

            if !pending_title.is_empty() {
                r.draw_text(
                    &pending_title,
                    RectF::new(rx, y + 24.0, rw, 36.0),
                    26.0,
                    700,
                    Theme::text_primary(),
                    TextAlign::Left,
                    false,
                    false,
                );
            } else {
                let a = self.skeleton_pulse_alpha(0.0);
                r.fill_rounded_rect(
                    RectF::new(rx, y + 28.0, (rw * 0.56).clamp(140.0, 320.0), 24.0),
                    8.0,
                    Theme::ink(a * 1.45),
                );
            }
            // Sleek pulsing hero metadata & action pills + skeleton tracklist rows!
            let a1 = self.skeleton_pulse_alpha(0.25);
            let a2 = self.skeleton_pulse_alpha(0.50);
            r.fill_rounded_rect(
                RectF::new(rx, y + 66.0, (rw * 0.34).clamp(110.0, 220.0), 16.0),
                6.0,
                Theme::ink(a1 * 1.2),
            );
            r.fill_rounded_rect(
                RectF::new(rx, y + 96.0, (rw * 0.62).clamp(160.0, 400.0), 12.0),
                5.0,
                Theme::ink(a2),
            );
            r.fill_rounded_rect(
                RectF::new(rx, y + 116.0, (rw * 0.44).clamp(120.0, 300.0), 12.0),
                5.0,
                Theme::ink(a2 * 0.9),
            );
            let skel_btn_y = art_rect.bottom() - 42.0;
            r.fill_rounded_rect(
                RectF::new(rx, skel_btn_y, 42.0, 42.0),
                21.0,
                Theme::ink(a1 * 1.15),
            );
            r.fill_rounded_rect(
                RectF::new(rx + 54.0, skel_btn_y, 138.0, 42.0),
                21.0,
                Theme::ink(a1 * 1.35),
            );
            let sep_y = art_rect.bottom() + 26.0;
            r.draw_line(x0, sep_y, x0 + w, sep_y, Theme::separator(), 1.0);
            let tracks_top_y = sep_y + 2.0;
            let mini_safe_bottom =
                r.logical_height() - Theme::MINI_PLAYER_HEIGHT - Theme::MINI_PLAYER_BOTTOM_MARGIN - 24.0;
            let avail_h = (mini_safe_bottom - tracks_top_y).max(120.0);
            let offset_y = (avail_h * 0.42).clamp(68.0, 180.0);
            self.detail_load_fx.mark_dots_rendered(offset_y);
            draw_detail_loading_dots(
                r,
                x0 + w * 0.5,
                tracks_top_y + offset_y,
                self.detail_load_fx.dots_phase,
                0.0,
                self.settings.reduce_motion,
            );
            return tracks_top_y + offset_y + 96.0;
        }

        let Some(detail) = self.detail_data.take() else {
            r.draw_text(
                "未能载入内容，请按 F5 或前往设置刷新重试。",
                RectF::new(x0, y + 60.0, w, 32.0),
                15.0,
                500,
                Theme::text_secondary(),
                TextAlign::Left,
                true,
                false,
            );
            if let Some((cur_r, cur_rad, ref fly_art, _)) = launch_anim_frame {
                draw_flying_cover(self, r, cur_r, cur_rad, fly_art.as_deref(), None);
            }
            return y + art_sz + 80.0;
        };

        let is_artist = is_artist_media_kind(&detail.kind);
        let hero_rad = if is_artist { art_sz * 0.5 } else { 14.0 };
        let is_launching = launch_anim_frame.is_some();
        let behind_alpha = launch_anim_frame.as_ref().map(|f| f.3).unwrap_or(1.0);
        let pushed_behind = if is_launching && behind_alpha < 0.995 {
            r.push_opacity_layer(
                RectF::new(x0 - 16.0, y - 16.0, w + 32.0, (r.logical_height() - y + 64.0).max(400.0)),
                behind_alpha.clamp(0.62, 1.0),
            )
        } else {
            false
        };
        let fallback_pending_art = if self.pending_detail_id == detail.id {
            self.pending_detail_artwork.clone()
        } else {
            None
        };

        // Hero Artwork Slot (supports animated editorialVideo motion covers on Albums & Playlists!)
        if !is_launching {
            r.draw_soft_cover_shadow(art_rect, hero_rad, 8.0, 12.0, 0.18);

            let detail_mf = if motion_on && !is_artist {
                detail
                    .motion_video_url
                    .as_deref()
                    .and_then(|u| self.motion_art.latest_frame("detail_hero", Some(u)))
            } else {
                None
            };
            let detail_fade_a = match (detail.motion_video_url.as_deref(), detail_mf.as_ref()) {
                (Some(u), Some(_)) => self.advance_detail_motion_crossfade(u),
                _ => 0.0,
            };
            if let Some(ref u) = detail.artwork_url {
                self.request_artwork(r, u, true);
            } else if let Some(ref fb) = fallback_pending_art {
                self.request_artwork(r, fb, false);
            }
            let mut drew_hero = if detail_fade_a < 0.995 {
                r.draw_rounded_artwork_with_underlay(
                    detail.artwork_url.as_deref(),
                    fallback_pending_art.as_deref(),
                    true,
                    art_rect,
                    hero_rad,
                    1.0,
                )
            } else {
                false
            };
            if let Some(ref mf) = detail_mf {
                if detail_fade_a > 0.005 {
                    if r.draw_motion_artwork(mf, art_rect, hero_rad, detail_fade_a) {
                        drew_hero = true;
                    } else if !drew_hero {
                        drew_hero = r.draw_rounded_artwork_with_underlay(
                            detail.artwork_url.as_deref(),
                            fallback_pending_art.as_deref(),
                            true,
                            art_rect,
                            hero_rad,
                            1.0,
                        );
                    }
                }
            }
            if !drew_hero {
                r.fill_rounded_rect(art_rect, hero_rad, Theme::bg_elevated());
                r.draw_icon(
                    if is_artist { SfIcon::PersonSquare } else { SfIcon::Albums },
                    art_rect.inset(art_sz * 0.32, art_sz * 0.32),
                    Theme::text_muted(),
                );
            }
            r.stroke_rounded_rect(art_rect, hero_rad, Theme::ink(0.14), 1.0);
        } else if let Some(ref u) = detail.artwork_url {
            self.request_artwork(r, u, true);
        }
        let hero_is_loading = self.playback_loading
            && (self.playback_loading_container_id.as_deref() == Some(detail.id.as_str())
                || self.playback_loading_track_id.as_deref().is_some_and(|tid| {
                    detail.tracks.iter().any(|t| t.effective_adam_id_str() == tid)
                }));

        let rx = art_rect.right() + 28.0;
        let rw = (x0 + w - rx).max(140.0);

        r.draw_text(
            &detail.title,
            RectF::new(rx, y + 24.0, rw, 36.0),
            26.0,
            700,
            Theme::text_primary(),
            TextAlign::Left,
            false,
            false,
        );
        let sub_rect = RectF::new(rx, y + 60.0, rw.min(420.0), 26.0);
        let artist_seg = if !is_artist && detail.kind.contains("album") {
            album_subtitle_artist_segment(&detail.subtitle)
        } else {
            ""
        };
        let hero_artists = if !artist_seg.is_empty() {
            backends::split_artist_names(artist_seg, None)
        } else {
            Vec::new()
        };
        let hero_creator = self.detail_creator.clone();
        let can_click_artist = hero_creator.is_some() || !hero_artists.is_empty();
        let sub_hov = can_click_artist
            && self.mouse_pos.1 >= TOP_BAR_GUARD_H
            && sub_rect.contains(self.mouse_pos.0, self.mouse_pos.1);
        r.draw_text(
            &detail.subtitle,
            sub_rect,
            18.5,
            500,
            if sub_hov {
                Theme::accent()
            } else if can_click_artist {
                Theme::accent().with_alpha(0.88)
            } else {
                Theme::text_primary().with_alpha(0.90)
            },
            TextAlign::Left,
            false,
            false,
        );
        if can_click_artist {
            let act = if let Some((cname, ckind, cid)) = hero_creator {
                UiAction::Navigate(PageRoute::ContainerDetail {
                    kind: ckind,
                    id: cid,
                    title_hint: cname,
                })
            } else if hero_artists.len() == 1 {
                UiAction::GoToArtistExact(hero_artists[0].clone())
            } else {
                UiAction::OpenArtistPicker {
                    artists: hero_artists,
                    source_title: detail.title.clone(),
                }
            };
            self.hit_regions.push(HitRegion {
                rect: sub_rect,
                action: act,
            });
        }

        let mut desc_y = y + 96.0;
        let detail_has_hires_tracks = detail
            .tracks
            .iter()
            .any(|t| t.audio_traits.iter().any(|tr| tr == "hi-res-lossless"));
        let has_hires_tag = self
            .detail_extra_tags
            .iter()
            .any(|t| t.trim().eq_ignore_ascii_case("Hi-Res"));
        if !self.detail_extra_tags.is_empty() || detail_has_hires_tracks {
            let mut tx_chip = rx;
            let max_chip_x = rx + rw.min(560.0);
            if detail_has_hires_tracks && !has_hires_tag {
                let bw = 66.0f32;
                let br = RectF::new(tx_chip, y + 91.5, bw, 17.0);
                r.draw_hires_badge(br, false, Theme::text_secondary());
                tx_chip += bw + 8.0;
            }
            for tag in self.detail_extra_tags.iter().take(4) {
                let t = tag.trim();
                if t.is_empty() {
                    continue;
                }
                if t.eq_ignore_ascii_case("Hi-Res") {
                    let bw = 66.0f32;
                    if tx_chip + bw > max_chip_x && tx_chip > rx {
                        break;
                    }
                    let cr = RectF::new(tx_chip, y + 91.5, bw, 17.0);
                    r.draw_hires_badge(cr, false, Theme::text_secondary());
                    tx_chip += bw + 8.0;
                    continue;
                }
                let tw = (t.chars().count() as f32 * 8.2 + 16.0).clamp(44.0, 164.0);
                if tx_chip + tw > max_chip_x && tx_chip > rx {
                    break;
                }
                let cr = RectF::new(tx_chip, y + 90.0, tw, 20.0);
                r.fill_rounded_rect(cr, 10.0, Theme::control_fill());
                r.stroke_rounded_rect(cr, 10.0, Theme::control_border(), 1.0);
                r.draw_text(
                    t,
                    cr.inset(6.0, 0.0),
                    10.6,
                    500,
                    Theme::text_secondary(),
                    TextAlign::Center,
                    true,
                    false,
                );
                tx_chip += tw + 6.0;
            }
            desc_y = y + 116.0;
        }

        if !detail.description.is_empty() {
            let desc_w = rw.min(560.0);
            let desc_h = (art_rect.bottom() - 50.0 - desc_y).clamp(24.0, 62.0);
            let desc_rect = RectF::new(rx, desc_y, desc_w, desc_h);
            let full_h = r.measure_wrapped_text_height(&detail.description, desc_w, 13.5, 400);
            let max_sc = (full_h - desc_h + 2.0).max(0.0);
            self.detail_desc_max_scroll_y = max_sc;
            if max_sc > 1.0 {
                self.detail_desc_rect = desc_rect;
                self.detail_desc_scroll_target_y =
                    self.detail_desc_scroll_target_y.clamp(0.0, max_sc);
                self.detail_desc_scroll_y = self.detail_desc_scroll_y.clamp(0.0, max_sc);
                let sc = self.detail_desc_scroll_y;
                let top_fade = (sc * 1.1).clamp(0.0, 13.0);
                let bot_fade = ((max_sc - sc) * 1.1).clamp(0.0, 15.0);
                r.push_clip(desc_rect);
                let pushed_fade = (top_fade > 0.2 || bot_fade > 0.2)
                    && r.push_scroll_box_fade_layer(desc_rect, top_fade, bot_fade);
                r.draw_text(
                    &detail.description,
                    RectF::new(rx, desc_y - sc, desc_w, full_h + 8.0),
                    13.5,
                    400,
                    Theme::text_secondary(),
                    TextAlign::Left,
                    false,
                    true,
                );
                if pushed_fade {
                    r.pop_layer();
                }
                r.pop_clip();
            } else {
                self.detail_desc_scroll_y = 0.0;
                self.detail_desc_scroll_target_y = 0.0;
                self.detail_desc_scroll_vel_y = 0.0;
                r.draw_text(
                    &detail.description,
                    desc_rect,
                    13.5,
                    400,
                    Theme::text_secondary(),
                    TextAlign::Left,
                    false,
                    true,
                );
            }
        }

        // Hero Action Row: [Shuffle] [▶ 播放] [+ 资料库] [↻] [•••]
        // Wraps overflow buttons cleanly onto a second row at narrow widths (e.g. w = 532..700)
        // so neither pills nor `•••` ever clip off-screen or misalign HitRegions.
        self.last_detail_play_pill_layout = None;
        self.last_detail_hb_pill_layout = None;
        let allow_page_hov = self.mouse_pos.1 >= TOP_BAR_GUARD_H;
        let row_max_x = x0 + w;
        let mut next_bx = rx;
        let mut btn_y = art_rect.bottom() - 42.0;
        let mut place_hero_btn = |btn_w: f32, gap_after: f32| -> RectF {
            if next_bx > rx && next_bx + btn_w > row_max_x {
                next_bx = rx;
                btn_y += 50.0;
            }
            let rect = RectF::new(next_bx, btn_y, btn_w, 42.0);
            next_bx = rect.right() + gap_after;
            rect
        };
        let shuf_btn = place_hero_btn(42.0, 12.0);
        let shuf_hov = allow_page_hov && shuf_btn.contains(self.mouse_pos.0, self.mouse_pos.1);
        r.draw_liquid_glass_button(
            shuf_btn,
            21.0,
            GlassBtnVariant::Regular,
            shuf_hov,
            self.mouse_down,
            self.mouse_pos,
            self.glass_off(),
        );
        r.draw_icon(SfIcon::Shuffle, shuf_btn.inset(11.0, 11.0), Theme::text_primary());
        self.hit_regions.push(HitRegion {
            rect: shuf_btn,
            action: UiAction::PlayDetailTracks {
                start_index: 0,
                shuffle: true,
            },
        });

        let hero_start_idx = self
            .detail_initial_track_index
            .filter(|&i| i < detail.tracks.len())
            .unwrap_or(0);
        let play_lbl = if hero_start_idx > 0 {
            format!("播放 P{}", hero_start_idx + 1)
        } else {
            "播放".to_string()
        };
        let play_min_w: f32 = if hero_start_idx > 0 { 156.0 } else { 138.0 };
        let (play_icon_w, play_icon_h, play_gap, play_font_sz, play_text_w) = if hero_is_loading {
            let tr = i18n::translate_ui_text("加载中");
            let tw = r.measure_single_line_text_width(&tr, 14.5, 700);
            (17.0f32, 17.0f32, 7.0f32, 14.5f32, tw)
        } else {
            let tr = i18n::translate_ui_text(&play_lbl);
            let tw = r.measure_single_line_text_width(&tr, 15.0, 700);
            (16.0f32, 16.0f32, 5.0f32, 15.0f32, tw)
        };
        let play_pill_w = play_min_w
            .max((play_icon_w + play_gap + play_text_w + 32.0).ceil())
            .min(rw.max(play_min_w));
        let play_pill = place_hero_btn(play_pill_w, 12.0);
        let play_hov = allow_page_hov && play_pill.contains(self.mouse_pos.0, self.mouse_pos.1);
        r.draw_liquid_glass_button(
            play_pill,
            21.0,
            GlassBtnVariant::ProminentLight,
            play_hov,
            self.mouse_down,
            self.mouse_pos,
            self.glass_off(),
        );
        let (play_icon_r, play_text_draw_r, play_text_ink_r) = compute_centered_icon_label_layout(
            play_pill,
            play_icon_w,
            play_icon_h,
            play_gap,
            play_text_w,
            14.0,
        );
        self.last_detail_play_pill_layout = Some((play_pill, play_icon_r, play_text_ink_r));
        if hero_is_loading {
            r.draw_loading_spinner(
                play_icon_r.center_x(),
                play_icon_r.center_y(),
                8.5,
                if self.settings.reduce_motion {
                    0.0
                } else {
                    self.spinner_phase
                },
                Theme::hero_play_fg(),
            );
            r.draw_text(
                "加载中",
                play_text_draw_r,
                play_font_sz,
                700,
                Theme::hero_play_fg(),
                TextAlign::Left,
                true,
                false,
            );
        } else {
            r.draw_icon(SfIcon::Play, play_icon_r, Theme::hero_play_fg());
            r.draw_text(
                &play_lbl,
                play_text_draw_r,
                play_font_sz,
                700,
                Theme::hero_play_fg(),
                TextAlign::Left,
                true,
                false,
            );
        }
        self.hit_regions.push(HitRegion {
            rect: play_pill,
            action: UiAction::PlayDetailTracks {
                start_index: hero_start_idx,
                shuffle: false,
            },
        });

        let is_virtual_pl =
            detail.kind == "am-virtual-playlist" || am_import::is_virtual_playlist_id(&detail.id);
        if !detail.kind.starts_with("library-")
            && !is_virtual_pl
            && !is_artist
            && detail.kind != bilibili_api::BILI_HIRES_KIND
        {
            let add_btn = place_hero_btn(42.0, 10.0);
            let add_hov = allow_page_hov && add_btn.contains(self.mouse_pos.0, self.mouse_pos.1);
            r.draw_liquid_glass_button(
                add_btn,
                21.0,
                GlassBtnVariant::Regular,
                add_hov,
                self.mouse_down,
                self.mouse_pos,
                self.glass_off(),
            );
            r.draw_icon(SfIcon::Plus, add_btn.inset(11.5, 11.5), Theme::text_primary());
            self.hit_regions.push(HitRegion {
                rect: add_btn,
                action: UiAction::AddContainerToLibrary {
                    kind: detail.kind.clone(),
                    id: detail.id.clone(),
                },
            });
        }
        let is_cloud_backend = matches!(
            self.settings.playback_backend,
            PlaybackBackend::AppleMusicNative
                | PlaybackBackend::AppleMusicWeb
                | PlaybackBackend::NetEase
                | PlaybackBackend::QQMusic
                | PlaybackBackend::KuGou
                | PlaybackBackend::Bilibili
                | PlaybackBackend::Spotify
        );
        let show_detail_refresh = is_cloud_backend
            && !is_artist
            && !is_virtual_pl
            && !detail.kind.starts_with("local-")
            && !detail.kind.starts_with("webdav-")
            && !detail.kind.starts_with("subsonic-");
        if show_detail_refresh {
            let ref_btn = place_hero_btn(42.0, 10.0);
            let ref_hov = allow_page_hov && ref_btn.contains(self.mouse_pos.0, self.mouse_pos.1);
            r.draw_liquid_glass_button(
                ref_btn,
                21.0,
                GlassBtnVariant::Regular,
                ref_hov,
                self.mouse_down,
                self.mouse_pos,
                self.glass_off(),
            );
            let detail_anim_matches = self
                .detail_refresh_target_id
                .as_deref()
                .map_or(true, |tid| tid == detail.id);
            let active_anim = if detail_anim_matches {
                self.detail_refresh_anim
            } else {
                RefreshBtnAnim::default()
            };
            self.draw_refresh_icon_animated(
                r,
                &active_anim,
                ref_btn.inset(11.5, 11.5),
                Theme::text_primary(),
                false,
            );
            self.hit_regions.push(HitRegion {
                rect: ref_btn,
                action: UiAction::RefreshCurrentDetail,
            });
        }

        let hybrid_arc_opt = if self.detail_sort_mode != DetailSortMode::default()
            || (self.settings.playback_backend.is_apple_music()
                && (is_virtual_pl || self.pending_sync_count_for_playlist(&detail.id) > 0))
        {
            Some(self.detail_tracks_sorted_arc_for(&detail))
        } else {
            None
        };
        let hybrid_tracks: &[AgentTrackInput] = hybrid_arc_opt
            .as_deref()
            .unwrap_or(detail.tracks.as_slice());
        let pending_pl_cnt = if self.settings.playback_backend.is_apple_music() {
            self.pending_sync_count_for_playlist(&detail.id)
        } else {
            0
        };

        // Cross-platform playlist copy & JSON export live inside the unified `•••` context menu below
        // (keeping the detail hero action bar clean and uncluttered).

        // Hybrid Playlist Sync Button: shown whenever an Apple Music / virtual playlist has unreconciled pending tracks!
        if (pending_pl_cnt > 0 || self.am_sync_running) && !is_artist {
            let sync_w = if self.am_sync_running { 134.0 } else { 132.0 };
            let sync_btn = place_hero_btn(sync_w, 10.0);
            let sync_hov = allow_page_hov && sync_btn.contains(self.mouse_pos.0, self.mouse_pos.1);
            let sync_tint = if self.am_sync_running {
                Theme::signal_amber()
            } else {
                Theme::accent()
            };
            let sync_fg = Theme::on_accent(sync_tint);
            r.draw_liquid_glass_button(
                sync_btn,
                21.0,
                GlassBtnVariant::Tinted(sync_tint),
                sync_hov,
                self.mouse_down,
                self.mouse_pos,
                self.glass_off(),
            );
            if self.am_sync_running {
                r.draw_loading_spinner(
                    sync_btn.x + 19.0,
                    sync_btn.center_y(),
                    6.8,
                    self.spinner_phase,
                    sync_fg,
                );
            } else {
                r.draw_icon(
                    SfIcon::UploadCloud,
                    RectF::new(sync_btn.x + 12.0, sync_btn.y + 13.0, 16.0, 16.0),
                    sync_fg,
                );
            }
            let sync_lbl = if self.am_sync_running {
                "同步验证中...".to_string()
            } else {
                format!("同步歌单 ({pending_pl_cnt})")
            };
            r.draw_text(
                &sync_lbl,
                RectF::new(sync_btn.x + 30.0, sync_btn.y, sync_btn.w - 38.0, sync_btn.h),
                13.0,
                600,
                sync_fg,
                TextAlign::Center,
                true,
                false,
            );
            self.hit_regions.push(HitRegion {
                rect: sync_btn,
                action: UiAction::SyncAmLibraryAndVerify {
                    playlist_id: Some(detail.id.clone()),
                },
            });

            if self.am_sync_running {
                let cancel_btn = place_hero_btn(92.0, 10.0);
                let cancel_hov =
                    allow_page_hov && cancel_btn.contains(self.mouse_pos.0, self.mouse_pos.1);
                r.draw_liquid_glass_button(
                    cancel_btn,
                    21.0,
                    GlassBtnVariant::Regular,
                    cancel_hov,
                    self.mouse_down,
                    self.mouse_pos,
                    self.glass_off(),
                );
                r.draw_text(
                    "取消同步",
                    cancel_btn,
                    12.8,
                    600,
                    Theme::accent(),
                    TextAlign::Center,
                    true,
                    false,
                );
                self.hit_regions.push(HitRegion {
                    rect: cancel_btn,
                    action: UiAction::CancelAmLibrarySync,
                });
            }
        }

        // Unified Detail Page `•••` Context Menu Button
        let more_btn = place_hero_btn(42.0, 0.0);
        self.last_detail_dots_btn_rect = Some((detail.id.clone(), more_btn));
        let more_hov = allow_page_hov && more_btn.contains(self.mouse_pos.0, self.mouse_pos.1);
        r.draw_liquid_glass_button(
            more_btn,
            21.0,
            GlassBtnVariant::Regular,
            more_hov,
            self.mouse_down,
            self.mouse_pos,
            self.glass_off(),
        );
        r.draw_icon(SfIcon::MoreDots, more_btn.inset(11.0, 11.0), Theme::text_primary());
        self.hit_regions.push(HitRegion {
            rect: more_btn,
            action: UiAction::OpenDetailContextMenu { anchor: more_btn },
        });

        let action_bottom = btn_y + 42.0;
        y = art_rect.bottom().max(action_bottom) + 26.0;
        r.draw_line(x0, y, x0 + w, y, Theme::separator(), 1.0);
        y += 2.0;

        if is_artist && !hybrid_tracks.is_empty() {
            y += 14.0;
            r.draw_text(
                "热门歌曲",
                RectF::new(x0, y, w, 28.0),
                20.0,
                700,
                Theme::text_primary(),
                TextAlign::Left,
                true,
                false,
            );
            y += 34.0;
        }

        let tracks_top_y = y;
        let album_fallback_art = if detail.kind.contains("album") {
            detail
                .artwork_url
                .clone()
                .or_else(|| fallback_pending_art.clone())
        } else {
            None
        };
        let mut out_y = self.draw_tracklist_rows_with_fallback(
            r,
            x0,
            y,
            w,
            &hybrid_tracks,
            TrackListSource::DetailTracks,
            album_fallback_art.as_deref(),
        );

        if self.detail_load_fx.loader_exit_t < 0.999 && !self.settings.reduce_motion {
            draw_detail_loading_dots(
                r,
                x0 + w * 0.5,
                tracks_top_y + self.detail_load_fx.anchor_offset_y,
                self.detail_load_fx.dots_phase,
                self.detail_load_fx.loader_exit_t,
                false,
            );
        }

        if !detail.release_sections.is_empty() || !detail.related_albums.is_empty() {
            out_y += 28.0;
            let rel_heading = if detail.kind == "bili-up" {
                "投稿合集与系列"
            } else if detail.kind == bilibili_api::BILI_HIRES_KIND {
                "更多 Hi-Res 分类"
            } else if is_artist {
                "专辑与单曲"
            } else {
                "相关内容"
            };
            r.draw_text(
                rel_heading,
                RectF::new(x0, out_y, w, 28.0),
                20.0,
                700,
                Theme::text_primary(),
                TextAlign::Left,
                true,
                false,
            );
            out_y += 38.0;

            if !detail.release_sections.is_empty() {
                let active_tab = self.artist_release_tab.min(detail.release_sections.len());
                // Crisp iPadOS capsule category tabs (matching Search's flat pill system)
                let mut fx = x0;
                for tab_idx in 0..=detail.release_sections.len() {
                    let sel = active_tab == tab_idx;
                    let (tab_key, raw_txt) = if tab_idx == 0 {
                        ("all", "全部".to_string())
                    } else {
                        let sec = &detail.release_sections[tab_idx - 1];
                        (
                            sec.key.as_str(),
                            format!("{} ({})", sec.title, sec.items.len()),
                        )
                    };
                    let weight = if sel { 600 } else { 500 };
                    let display_txt = i18n::translate_ui_text(&raw_txt);
                    let measured_w =
                        r.measure_single_line_text_width(display_txt.as_ref(), 12.8, weight);
                    let est_w = if measured_w > 1.0 {
                        measured_w + 28.0
                    } else {
                        display_txt.chars().count() as f32 * 9.5 + 30.0
                    };
                    let pill_w = est_w.clamp(68.0, (w * 0.6).max(180.0));
                    if fx + pill_w > x0 + w && fx > x0 {
                        fx = x0;
                        out_y += 38.0;
                    }
                    let pill = RectF::new(fx, out_y, pill_w, 30.0);
                    let hov = allow_page_hov && pill.contains(self.mouse_pos.0, self.mouse_pos.1);
                    let hov_t =
                        self.eval_hover_alpha(fnv1a_hover_key("artist_rel_tab", tab_key), hov);
                    let bg = if sel {
                        Theme::accent()
                    } else {
                        Theme::control_fill().lerp(Theme::control_fill_hover(), hov_t)
                    };
                    r.fill_rounded_rect(pill, 15.0, bg);
                    if !sel {
                        r.stroke_rounded_rect(
                            pill,
                            15.0,
                            Theme::ink(0.08 + 0.08 * hov_t),
                            0.9,
                        );
                    }
                    r.draw_text(
                        &raw_txt,
                        pill,
                        12.8,
                        weight,
                        if sel {
                            Color::rgb(255, 255, 255)
                        } else {
                            Theme::text_primary()
                        },
                        TextAlign::Center,
                        true,
                        false,
                    );
                    self.hit_regions.push(HitRegion {
                        rect: pill,
                        action: UiAction::SetArtistReleaseTab(tab_idx),
                    });
                    fx += pill_w + 8.0;
                }
                out_y += 46.0;

                if active_tab == 0 {
                    // Tab 0 ("全部"): titled overview shelves per category so Live Albums / Compilations
                    // stay immediately discoverable without scrolling past dozens of singles.
                    let gap = 18.0;
                    let cols = ((w + gap) / 184.0).floor().clamp(2.0, 7.0) as usize;
                    for (sec_idx, sec) in detail.release_sections.iter().enumerate() {
                        if sec.items.is_empty() {
                            continue;
                        }
                        let total_n = sec.items.len();
                        let overview_cap = if sec.key == "full-albums"
                            || detail.release_sections.len() == 1
                        {
                            cols * 2
                        } else {
                            cols
                        };
                        let more_label = (total_n > overview_cap)
                            .then(|| format!("查看全部 ({total_n}) ›"));
                        let more_w = more_label
                            .as_deref()
                            .map(|lbl| {
                                let tr = i18n::translate_ui_text(lbl);
                                let mw = r.measure_single_line_text_width(tr.as_ref(), 12.6, 500);
                                (if mw > 1.0 { mw + 16.0 } else { 126.0 })
                                    .clamp(104.0, (w * 0.42).max(130.0))
                            })
                            .unwrap_or(0.0);
                        r.draw_text(
                            &sec.title,
                            RectF::new(x0, out_y, (w - more_w - 12.0).max(140.0), 26.0),
                            17.5,
                            700,
                            Theme::text_primary(),
                            TextAlign::Left,
                            true,
                            false,
                        );
                        if let Some(ref lbl) = more_label {
                            let more_r = RectF::new(x0 + w - more_w, out_y + 1.0, more_w, 24.0);
                            let more_hov =
                                allow_page_hov && more_r.contains(self.mouse_pos.0, self.mouse_pos.1);
                            r.draw_text(
                                lbl,
                                more_r,
                                12.6,
                                500,
                                if more_hov {
                                    Theme::text_primary()
                                } else {
                                    Theme::accent()
                                },
                                TextAlign::Right,
                                true,
                                false,
                            );
                            self.hit_regions.push(HitRegion {
                                rect: more_r,
                                action: UiAction::SetArtistReleaseTab(sec_idx + 1),
                            });
                        }
                        out_y += 32.0;
                        let preview_len = total_n.min(overview_cap);
                        let sorted_sec = sort_media_cards(&sec.items, self.detail_sort_mode);
                        out_y = self.draw_media_card_grid(r, x0, out_y, w, &sorted_sec[..preview_len]);
                        out_y += 22.0;
                    }
                } else if let Some(sec) = detail.release_sections.get(active_tab - 1) {
                    let sorted_sec = sort_media_cards(&sec.items, self.detail_sort_mode);
                    out_y = self.draw_media_card_grid(r, x0, out_y, w, &sorted_sec);
                }
            } else {
                let sorted_rel = sort_media_cards(&detail.related_albums, self.detail_sort_mode);
                out_y = self.draw_media_card_grid(r, x0, out_y, w, &sorted_rel);
            }
        }

        if pushed_behind {
            r.pop_layer();
        }
        if let Some((cur_r, cur_rad, ref fly_art, _)) = launch_anim_frame {
            draw_flying_cover(
                self,
                r,
                cur_r,
                cur_rad,
                detail.artwork_url.as_deref(),
                fly_art.as_deref().or(fallback_pending_art.as_deref()),
            );
        }
        self.detail_data = Some(detail);
        out_y
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::app_ui) fn render_track_row_visuals(
        r: &mut D2DRenderer,
        x0: f32,
        ry: f32,
        w: f32,
        track_num: usize,
        tr: &AgentTrackInput,
        is_cur: bool,
        is_row_loading: bool,
        is_playing_now: bool,
        hov_t: f32,
        bars5: [f32; 5],
        show_source_badge: bool,
        reserve_upload_col: bool,
        show_quick_download: bool,
        upload_hov_t: f32,
        dots_hov_t: f32,
        mouse_down: bool,
        mouse_pos: (f32, f32),
        glass_off: bool,
    ) {
        Self::render_track_row_visuals_with_fallback(
            r,
            x0,
            ry,
            w,
            track_num,
            tr,
            None,
            is_cur,
            is_row_loading,
            is_playing_now,
            hov_t,
            bars5,
            show_source_badge,
            reserve_upload_col,
            show_quick_download,
            upload_hov_t,
            dots_hov_t,
            mouse_down,
            mouse_pos,
            glass_off,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::app_ui) fn render_track_row_visuals_with_fallback(
        r: &mut D2DRenderer,
        x0: f32,
        ry: f32,
        w: f32,
        track_num: usize,
        tr: &AgentTrackInput,
        fallback_art: Option<&str>,
        is_cur: bool,
        is_row_loading: bool,
        is_playing_now: bool,
        hov_t: f32,
        bars5: [f32; 5],
        show_source_badge: bool,
        reserve_upload_col: bool,
        show_quick_download: bool,
        upload_hov_t: f32,
        dots_hov_t: f32,
        mouse_down: bool,
        mouse_pos: (f32, f32),
        glass_off: bool,
    ) {
        let row_h = Theme::TRACK_ROW_HEIGHT;
        let ne_acc = netease_api::inspect_ne_track_access(tr);
        let is_pending_sync = tr.audio_traits.iter().any(|t| t == "am-pending-sync")
            || tr.id.starts_with(am_import::AM_PENDING_ID_PREFIX);
        let pending_badge_lbl = tr
            .audio_traits
            .iter()
            .find_map(|t| t.strip_prefix("am-pending-badge:"));
        let is_ne_inline = show_source_badge && ne_acc.is_netease;
        let show_quick_upload = is_ne_inline && !is_pending_sync;
        let artist_col_x = x0 + w * 0.56;
        let dur_col_x = if reserve_upload_col || show_quick_upload || show_quick_download {
            x0 + w - 114.0
        } else {
            x0 + w - 82.0
        };
        let row = RectF::new(x0 - 8.0, ry, w + 16.0, row_h);

        if is_cur || is_row_loading {
            r.fill_rounded_rect(row, 9.0, Theme::row_active());
        } else if hov_t > 0.005 {
            let rh = Theme::row_hover();
            r.fill_rounded_rect(
                row,
                9.0,
                rh.with_alpha(rh.a * hov_t),
            );
        }

        let thumb = RectF::new(x0, ry + 7.0, 42.0, 42.0);
        let drew_art = if tr.artwork_url.is_some() || fallback_art.is_some() {
            r.draw_rounded_artwork_with_underlay(
                tr.artwork_url.as_deref(),
                fallback_art,
                false,
                thumb,
                6.0,
                1.0,
            )
        } else {
            false
        };
        if !drew_art {
            r.fill_rounded_rect(thumb, 6.0, Theme::bg_elevated());
            r.draw_mono_text(
                &format!("{track_num}"),
                thumb,
                12.0,
                500,
                Theme::text_muted(),
                TextAlign::Center,
                true,
            );
        }
        if is_row_loading {
            // Keep track thumbnail clean while playback buffers (loading spinner lives on controls only).
        } else if is_cur && is_playing_now {
            r.fill_rounded_rect(thumb, 6.0, Color::rgba(0, 0, 0, 0.48));
            r.draw_live_equalizer_bars(thumb.inset(9.5, 10.0), Theme::accent(), &bars5, true);
        } else if is_cur {
            r.fill_rounded_rect(thumb, 6.0, Color::rgba(0, 0, 0, 0.44));
            r.draw_icon(SfIcon::Play, thumb.inset(11.0, 11.0), Theme::accent());
        } else if hov_t > 0.005 {
            r.fill_rounded_rect(thumb, 6.0, Color::rgba(0, 0, 0, 0.44 * hov_t));
            r.draw_icon(
                SfIcon::Play,
                thumb.inset(11.0, 11.0),
                Color::rgba(255, 255, 255, hov_t),
            );
        }

        let mut title_x = thumb.right() + 14.0;
        let mut title_right_limit = artist_col_x - 16.0;

        if is_ne_inline {
            let icon_color = if ne_acc.play == netease_api::NePlayAccess::Unavailable {
                Color::rgba(148, 150, 162, 0.72)
            } else if ne_acc.requires_vip {
                Color::rgba(245, 195, 66, 1.0)
            } else {
                Color::rgba(236, 65, 65, 1.0)
            };
            let ne_icon_r = RectF::new(title_x, ry + (row_h - 16.0) * 0.5, 16.0, 16.0);
            r.draw_icon(SfIcon::NetEaseCloud, ne_icon_r, icon_color);
            title_x += 22.0;

            if let Some(badge_lbl) = pending_badge_lbl.or_else(|| ne_acc.row_badge_text()) {
                let badge_w = (badge_lbl.chars().count() as f32 * 10.8 + 16.0).clamp(48.0, 112.0);
                if title_right_limit - title_x > badge_w + 54.0 {
                    let badge_r = RectF::new(
                        title_right_limit - badge_w,
                        ry + (row_h - 19.0) * 0.5,
                        badge_w,
                        19.0,
                    );
                    let (bg_col, fg_col) = if Theme::is_light() {
                        if is_pending_sync {
                            (Theme::accent().with_alpha(0.12), Theme::accent().lerp(Color::rgb(0, 0, 0), 0.2))
                        } else if ne_acc.play == netease_api::NePlayAccess::Unavailable {
                            (Color::rgba(0, 0, 0, 0.06), Color::rgb(98, 98, 106))
                        } else if ne_acc.requires_vip {
                            (Color::rgba(198, 128, 0, 0.14), Color::rgb(154, 96, 0))
                        } else {
                            (Color::rgba(0, 0, 0, 0.06), Theme::text_secondary())
                        }
                    } else if is_pending_sync {
                        (
                            Theme::accent().with_alpha(0.18),
                            Theme::accent().lerp(Color::rgb(255, 255, 255), 0.45).with_alpha(0.96),
                        )
                    } else if ne_acc.play == netease_api::NePlayAccess::Unavailable {
                        (
                            Color::rgba(150, 152, 165, 0.16),
                            Color::rgba(186, 188, 198, 0.85),
                        )
                    } else if ne_acc.requires_vip {
                        (
                            Color::rgba(245, 195, 66, 0.18),
                            Color::rgba(252, 214, 102, 0.96),
                        )
                    } else {
                        (
                            Color::rgba(255, 255, 255, 0.10),
                            Color::rgba(220, 222, 230, 0.88),
                        )
                    };
                    r.fill_rounded_rect(badge_r, 6.0, bg_col);
                    r.stroke_rounded_rect(badge_r, 6.0, fg_col.with_alpha(0.32), 0.75);
                    r.draw_text(
                        badge_lbl,
                        badge_r,
                        10.2,
                        600,
                        fg_col,
                        TextAlign::Center,
                        true,
                        false,
                    );
                    title_right_limit = badge_r.x - 8.0;
                }
            }
        } else if show_source_badge && is_pending_sync {
            let up_ic_r = RectF::new(title_x, ry + (row_h - 15.0) * 0.5, 15.0, 15.0);
            r.draw_icon(SfIcon::UploadCloud, up_ic_r, Theme::accent());
            title_x += 21.0;

            let badge_lbl = pending_badge_lbl.unwrap_or("待同步");
            let badge_w = (badge_lbl.chars().count() as f32 * 10.8 + 16.0).clamp(48.0, 112.0);
            if title_right_limit - title_x > badge_w + 54.0 {
                let badge_r = RectF::new(
                    title_right_limit - badge_w,
                    ry + (row_h - 19.0) * 0.5,
                    badge_w,
                    19.0,
                );
                let (bg_col, fg_col) = if Theme::is_light() {
                    (Theme::accent().with_alpha(0.12), Theme::accent().lerp(Color::rgb(0, 0, 0), 0.2))
                } else {
                    (
                        Theme::accent().with_alpha(0.18),
                        Theme::accent().lerp(Color::rgb(255, 255, 255), 0.45).with_alpha(0.96),
                    )
                };
                r.fill_rounded_rect(badge_r, 6.0, bg_col);
                r.stroke_rounded_rect(badge_r, 6.0, fg_col.with_alpha(0.32), 0.75);
                r.draw_text(
                    badge_lbl,
                    badge_r,
                    10.2,
                    600,
                    fg_col,
                    TextAlign::Center,
                    true,
                    false,
                );
                title_right_limit = badge_r.x - 8.0;
            }
        } else if tr.id.starts_with("bili:")
            || tr.kind.as_deref().is_some_and(|k| k.starts_with("bili-"))
        {
            if let Some(badge_lbl) = bilibili_api::bili_audio_badge_from_traits(&tr.audio_traits) {
                if badge_lbl == "Hi-Res" {
                    let badge_w = 58.0f32;
                    if title_right_limit - title_x > badge_w + 54.0 {
                        let badge_r = RectF::new(
                            title_right_limit - badge_w,
                            ry + (row_h - 15.0) * 0.5,
                            badge_w,
                            15.0,
                        );
                        r.draw_hires_badge(badge_r, false, Theme::text_secondary());
                        title_right_limit = badge_r.x - 8.0;
                    }
                } else {
                    let badge_w = (badge_lbl.chars().count() as f32 * 8.4 + 14.0).clamp(42.0, 74.0);
                    if title_right_limit - title_x > badge_w + 54.0 {
                        let badge_r = RectF::new(
                            title_right_limit - badge_w,
                            ry + (row_h - 19.0) * 0.5,
                            badge_w,
                            19.0,
                        );
                        let (bg_col, fg_col) = if Theme::is_light() {
                            match badge_lbl {
                                "FLAC" => (Color::rgba(15, 118, 110, 0.13), Color::rgb(13, 110, 102)),
                                _ => (Color::rgba(29, 78, 216, 0.12), Color::rgb(29, 78, 216)),
                            }
                        } else {
                            match badge_lbl {
                                "FLAC" => (
                                    Color::rgba(48, 209, 192, 0.16),
                                    Color::rgb(64, 224, 208),
                                ),
                                _ => (
                                    Color::rgba(148, 178, 255, 0.18),
                                    Color::rgb(176, 198, 255),
                                ),
                            }
                        };
                        r.fill_rounded_rect(badge_r, 6.0, bg_col);
                        r.stroke_rounded_rect(badge_r, 6.0, fg_col.with_alpha(0.36), 0.75);
                        r.draw_text(
                            badge_lbl,
                            badge_r,
                            10.2,
                            600,
                            fg_col,
                            TextAlign::Center,
                            true,
                            false,
                        );
                        title_right_limit = badge_r.x - 8.0;
                    }
                }
            }
        } else if tr.audio_traits.iter().any(|t| t == "hi-res-lossless") {
            let badge_w = 58.0f32;
            if title_right_limit - title_x > badge_w + 54.0 {
                let badge_r = RectF::new(
                    title_right_limit - badge_w,
                    ry + (row_h - 15.0) * 0.5,
                    badge_w,
                    15.0,
                );
                r.draw_hires_badge(badge_r, false, Theme::text_secondary());
                title_right_limit = badge_r.x - 8.0;
            }
        }

        let title_w = (title_right_limit - title_x).max(60.0);
        let title_color = if is_cur || is_row_loading {
            Theme::accent()
        } else if is_ne_inline && ne_acc.play == netease_api::NePlayAccess::Unavailable {
            Theme::text_muted()
        } else {
            Theme::text_primary()
        };
        r.draw_text(
            &tr.name,
            RectF::new(title_x, ry, title_w, row_h),
            14.5,
            if is_cur || is_row_loading { 600 } else { 400 },
            title_color,
            TextAlign::Left,
            true,
            false,
        );

        let artist_w = (dur_col_x - artist_col_x - 12.0).max(60.0);
        r.draw_text(
            &tr.artist_name,
            RectF::new(artist_col_x, ry, artist_w, row_h),
            13.8,
            400,
            Theme::text_secondary(),
            TextAlign::Left,
            true,
            false,
        );

        r.draw_mono_text(
            &format_dur(tr.duration_sec),
            RectF::new(dur_col_x, ry, 46.0, row_h),
            13.2,
            400,
            Theme::text_secondary(),
            TextAlign::Right,
            true,
        );

        if show_quick_upload {
            let up_btn = RectF::new(x0 + w - 60.0, ry + 14.0, 28.0, 28.0);
            let up_a = upload_hov_t.clamp(0.0, 1.0);
            if up_a > 0.005 {
                let up_hov = up_a > 0.35 && up_btn.contains(mouse_pos.0, mouse_pos.1);
                r.draw_liquid_glass_button_alpha(
                    up_btn,
                    14.0,
                    GlassBtnVariant::Regular,
                    up_hov,
                    mouse_down && up_hov,
                    mouse_pos,
                    glass_off,
                    up_a,
                );
            }
            let up_color = if ne_acc.play == netease_api::NePlayAccess::Unavailable
                || ne_acc.download == netease_api::NeDownloadAccess::Restricted
            {
                Theme::text_muted()
                    .with_alpha(0.65)
                    .lerp(Theme::signal_amber(), up_a)
            } else {
                Theme::text_secondary().lerp(Theme::accent(), up_a)
            };
            r.draw_icon(SfIcon::UploadCloud, up_btn.inset(5.5, 5.5), up_color);
        } else if show_quick_download {
            let dl_btn = RectF::new(x0 + w - 60.0, ry + 14.0, 28.0, 28.0);
            let dl_a = upload_hov_t.clamp(0.0, 1.0);
            if dl_a > 0.005 {
                let dl_hov = dl_a > 0.35 && dl_btn.contains(mouse_pos.0, mouse_pos.1);
                r.draw_liquid_glass_button_alpha(
                    dl_btn,
                    14.0,
                    GlassBtnVariant::Regular,
                    dl_hov,
                    mouse_down && dl_hov,
                    mouse_pos,
                    glass_off,
                    dl_a,
                );
            }
            let dl_color = Theme::text_secondary().lerp(Theme::accent(), dl_a);
            r.draw_icon(SfIcon::DownloadCircle, dl_btn.inset(5.5, 5.5), dl_color);
        }

        let dots = RectF::new(x0 + w - 28.0, ry + 14.0, 28.0, 28.0);
        let dots_a = dots_hov_t.clamp(0.0, 1.0);
        if dots_a > 0.005 {
            let d_hov = dots_a > 0.35 && dots.contains(mouse_pos.0, mouse_pos.1);
            r.draw_liquid_glass_button_alpha(
                dots,
                14.0,
                GlassBtnVariant::Regular,
                d_hov,
                mouse_down && d_hov,
                mouse_pos,
                glass_off,
                dots_a,
            );
        }
        r.draw_icon(
            SfIcon::MoreDots,
            dots.inset(6.5, 6.5),
            Theme::text_secondary().lerp(Theme::text_primary(), dots_a),
        );

        r.draw_line(
            thumb.right() + 14.0,
            ry + row_h,
            x0 + w,
            ry + row_h,
            Theme::separator(),
            1.0,
        );
    }

    pub(in crate::app_ui) fn draw_tracklist_rows(
        &mut self,
        r: &mut D2DRenderer,
        x0: f32,
        y: f32,
        w: f32,
        tracks: &[AgentTrackInput],
        source: TrackListSource,
    ) -> f32 {
        self.draw_tracklist_rows_with_fallback(r, x0, y, w, tracks, source, None)
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::app_ui) fn draw_tracklist_rows_with_fallback(
        &mut self,
        r: &mut D2DRenderer,
        x0: f32,
        y: f32,
        w: f32,
        tracks: &[AgentTrackInput],
        source: TrackListSource,
        fallback_art: Option<&str>,
    ) -> f32 {
        let win_h = r.logical_height();
        let row_h = Theme::TRACK_ROW_HEIGHT;
        let pre_top = if self.scroll_vel_y < -40.0 { -960.0 } else { -360.0 };
        let pre_bot = if self.scroll_vel_y > 40.0 {
            win_h + 1080.0
        } else {
            win_h + 560.0
        };
        let bars5 = self.eq_bars_smooth;
        let is_playing_now = self.smtc.status == "Playing";
        let allow_page_hov = self.mouse_pos.1 >= TOP_BAR_GUARD_H;
        let glass_off = self.glass_off();

        if matches!(source, TrackListSource::DetailTracks) {
            if let Some(diff) = self.playlist_diff_anim.take() {
                let raw_t =
                    (diff.started_at.elapsed().as_secs_f32() / diff.duration_sec).clamp(0.0, 1.0);
                let ease_move = raw_t * raw_t * raw_t * (raw_t * (raw_t * 6.0 - 15.0) + 10.0);
                let ease_in = raw_t * raw_t * raw_t;
                let ease_out = 1.0 - (1.0 - raw_t).powi(3);

                // Pass 1: Removed rows (Gaussian blur-out fade)
                for (e_idx, ent) in diff.entries.iter().enumerate() {
                    if let PlaylistDiffKind::Removed { old_idx } = ent.kind {
                        let ry = y + (old_idx as f32) * row_h;
                        if ry + row_h < -32.0 || ry > win_h + 32.0 {
                            continue;
                        }
                        let alpha = (1.0 - ease_out).clamp(0.0, 1.0);
                        let sigma = ease_in * 12.0;
                        if let Some(&slot) = diff.bake_slots.get(&e_idx) {
                            r.draw_row_fx_blurred(slot, x0 - 8.0, ry, sigma, alpha);
                        }
                    }
                }

                // Pass 2: Added rows (Gaussian blur-in fade)
                for (e_idx, ent) in diff.entries.iter().enumerate() {
                    if let PlaylistDiffKind::Added { new_idx } = ent.kind {
                        let ry = y + (new_idx as f32) * row_h;
                        if ry + row_h < -32.0 || ry > win_h + 32.0 {
                            continue;
                        }
                        let alpha = ease_out;
                        let sigma = (1.0 - ease_out) * 12.0;
                        if let Some(&slot) = diff.bake_slots.get(&e_idx) {
                            r.draw_row_fx_blurred(slot, x0 - 8.0, ry, sigma, alpha);
                        }
                    }
                }

                // Pass 3: Retained / reordered rows (zero blur, nonlinear slide to new index!)
                for ent in &diff.entries {
                    if let PlaylistDiffKind::KeptOrMoved { old_idx, new_idx } = ent.kind {
                        let Some(tr) = diff.new_tracks.get(new_idx) else {
                            continue;
                        };
                        let cur_idx_f =
                            (old_idx as f32) + ((new_idx as f32) - (old_idx as f32)) * ease_move;
                        let ry = y + cur_idx_f * row_h;
                        if ry + row_h >= pre_top && ry <= pre_bot {
                            if let Some(ref u) = tr.artwork_url {
                                self.request_artwork_sized(r, u, false, 160);
                            }
                        }
                        if ry + row_h < 0.0 || ry > win_h {
                            continue;
                        }
                        let eff_id = tr.effective_adam_id_str();
                        let is_cur = self
                            .smtc
                            .adam_id
                            .as_deref()
                            .is_some_and(|a| !a.is_empty() && a == eff_id);
                        let is_row_loading = self.playback_loading
                            && self
                                .playback_loading_track_id
                                .as_deref()
                                .is_some_and(|tid| !tid.is_empty() && tid == eff_id);
                        let row = RectF::new(x0 - 8.0, ry, w + 16.0, row_h);
                        if is_cur {
                            self.last_visible_playing_row_rect = Some(row);
                        }
                        let dots = RectF::new(x0 + w - 28.0, ry + 14.0, 28.0, 28.0);
                        self.maybe_record_live_track_ctx_anchor(tr, dots);
                        let is_hov =
                            allow_page_hov && row.contains(self.mouse_pos.0, self.mouse_pos.1);
                        let dots_hov =
                            allow_page_hov && dots.contains(self.mouse_pos.0, self.mouse_pos.1);
                        let hov_key = fnv1a_hover_key("tr_det", &ent.track_key);
                        let hov_t = self.eval_hover_alpha(hov_key, is_hov);
                        let dots_hov_t =
                            self.eval_hover_alpha(hov_key ^ 0x444F_5453_u64, dots_hov);
                        Self::render_track_row_visuals_with_fallback(
                            r,
                            x0,
                            ry,
                            w,
                            new_idx + 1,
                            tr,
                            fallback_art,
                            is_cur,
                            is_row_loading,
                            is_playing_now,
                            hov_t,
                            bars5,
                            false,
                            false,
                            false,
                            0.0,
                            dots_hov_t,
                            self.mouse_down,
                            self.mouse_pos,
                            glass_off,
                        );
                        self.hit_regions.push(HitRegion {
                            rect: RectF::new(row.x, row.y, row.w - 36.0, row.h),
                            action: UiAction::PlayTrackList {
                                source,
                                index: new_idx,
                            },
                        });
                        self.hit_regions.push(HitRegion {
                            rect: dots,
                            action: UiAction::OpenTrackContextMenu {
                                track: tr.clone(),
                                anchor: dots,
                            },
                        });
                    }
                }

                let old_h = (diff.old_tracks.len() as f32) * row_h;
                let new_h = (diff.new_tracks.len() as f32) * row_h;
                self.playlist_diff_anim = Some(diff);
                return y + old_h + (new_h - old_h) * ease_move;
            }
        }

        // O(1) arithmetic virtualization jump to the exact prefetch/visible window (eliminates O(N) scan on 5,000-track playlists!)
        let total_tracks = tracks.len();
        let start_idx = if total_tracks == 0 {
            0
        } else {
            (((pre_top - y) / row_h).floor() as isize).clamp(0, total_tracks as isize) as usize
        };
        let end_idx = if total_tracks == 0 {
            0
        } else {
            ((((pre_bot - y) / row_h).ceil() as isize) + 1).clamp(start_idx as isize, total_tracks as isize)
                as usize
        };

        let show_source_badge = self.settings.playback_backend.is_apple_music();
        let reserve_upload_col = show_source_badge
            && tracks.iter().take(40).any(|t| {
                (t.id.starts_with("ne:") || t.kind.as_deref() == Some("ne-song"))
                    && !t.audio_traits.iter().any(|a| a == "am-pending-sync")
            });

        let detail_stagger_active = matches!(source, TrackListSource::DetailTracks)
            && self.detail_load_fx.tracks_reveal_t < 0.999
            && !self.settings.reduce_motion;
        let detail_reveal_t = self.detail_load_fx.tracks_reveal_t;
        let mut visible_slot = 0usize;

        for idx in start_idx..end_idx {
            let tr = &tracks[idx];
            let ry = y + (idx as f32) * row_h;

            // Directional velocity-aware cover prefetch BEFORE frustum culling!
            if ry + row_h >= pre_top && ry <= pre_bot {
                if let Some(ref u) = tr.artwork_url {
                    self.request_artwork_sized(r, u, false, 160);
                }
            }

            // Frustum cull offscreen track rows!
            if ry + row_h < 0.0 || ry > win_h {
                continue;
            }
            let (row_alpha, row_dy) = if detail_stagger_active {
                let slot = visible_slot;
                visible_slot = visible_slot.saturating_add(1);
                eval_detail_track_row_reveal(detail_reveal_t, slot, false)
            } else {
                (1.0, 0.0)
            };
            if row_alpha <= 0.004 {
                continue;
            }
            if tr.artwork_url.is_none() {
                self.enqueue_viewport_coverless_local_track(tr);
            }

            let draw_ry = ry + row_dy;
            let row = RectF::new(x0 - 8.0, draw_ry, w + 16.0, row_h);
            let eff_id = tr.effective_adam_id_str();
            let is_cur = self
                .smtc
                .adam_id
                .as_deref()
                .is_some_and(|a| !a.is_empty() && (a == eff_id || a == tr.id));
            if is_cur {
                self.last_visible_playing_row_rect = Some(row);
            }
            let is_row_loading = self.playback_loading
                && self
                    .playback_loading_track_id
                    .as_deref()
                    .is_some_and(|tid| !tid.is_empty() && (tid == eff_id || tid == tr.id));
            let is_hov = allow_page_hov && row.contains(self.mouse_pos.0, self.mouse_pos.1);
            let dots = RectF::new(x0 + w - 28.0, draw_ry + 14.0, 28.0, 28.0);
            self.maybe_record_live_track_ctx_anchor(tr, dots);
            let dots_hov = allow_page_hov && dots.contains(self.mouse_pos.0, self.mouse_pos.1);
            let hov_key = fnv1a_hover_key(
                match source {
                    TrackListSource::HomeSongs => "tr_home",
                    TrackListSource::SearchSongs => "tr_srch",
                    TrackListSource::SearchLocalSongs => "tr_srch_loc",
                    TrackListSource::LibrarySongs => "tr_lib",
                    TrackListSource::LocalMusicSongs => "tr_loc_music",
                    TrackListSource::DetailTracks => "tr_det",
                },
                if eff_id.is_empty() { &tr.name } else { eff_id },
            ) ^ (idx as u64);
            let hov_t = self.eval_hover_alpha(hov_key, is_hov);

            let is_pending_sync = tr.audio_traits.iter().any(|a| a == "am-pending-sync")
                || tr.id.starts_with(am_import::AM_PENDING_ID_PREFIX);
            let is_ne_inline = show_source_badge
                && !is_pending_sync
                && (tr.id.starts_with("ne:") || tr.kind.as_deref() == Some("ne-song"));
            let show_quick_download = !is_ne_inline
                && matches!(
                    self.settings.playback_backend,
                    PlaybackBackend::CustomSource
                        | PlaybackBackend::NetEase
                        | PlaybackBackend::QQMusic
                        | PlaybackBackend::KuGou
                        | PlaybackBackend::Bilibili
                )
                && self.is_track_downloadable(tr);
            let up_btn = RectF::new(x0 + w - 60.0, draw_ry + 14.0, 28.0, 28.0);
            let upload_hov = (is_ne_inline || show_quick_download)
                && allow_page_hov
                && up_btn.contains(self.mouse_pos.0, self.mouse_pos.1);
            let upload_hov_t = if is_ne_inline || show_quick_download {
                self.eval_hover_alpha(hov_key ^ 0x5550_4C44_u64, upload_hov)
            } else {
                0.0
            };
            let dots_hov_t = self.eval_hover_alpha(hov_key ^ 0x444F_5453_u64, dots_hov);

            let pushed_row_layer = if row_alpha < 0.995 {
                r.push_opacity_layer(row.inset(-2.0, -2.0), row_alpha)
            } else {
                false
            };
            Self::render_track_row_visuals_with_fallback(
                r,
                x0,
                draw_ry,
                w,
                idx + 1,
                tr,
                fallback_art,
                is_cur,
                is_row_loading,
                is_playing_now,
                hov_t,
                bars5,
                show_source_badge,
                reserve_upload_col || show_quick_download,
                show_quick_download,
                upload_hov_t,
                dots_hov_t,
                self.mouse_down,
                self.mouse_pos,
                glass_off,
            );
            if pushed_row_layer {
                r.pop_layer();
            }

            let right_controls_w = if is_ne_inline || show_quick_download {
                68.0
            } else {
                36.0
            };
            let play_row_rect = RectF::new(row.x, row.y, (row.w - right_controls_w).max(80.0), row.h);
            self.hit_regions.push(HitRegion {
                rect: play_row_rect,
                action: UiAction::PlayTrackList {
                    source,
                    index: idx,
                },
            });
            if is_ne_inline {
                self.hit_regions.push(HitRegion {
                    rect: up_btn,
                    action: UiAction::ImportTrackToAmLibrary {
                        track: tr.clone(),
                        target_playlist: None,
                    },
                });
            } else if show_quick_download {
                self.hit_regions.push(HitRegion {
                    rect: up_btn,
                    action: UiAction::DownloadTrack(tr.clone()),
                });
            }
            self.hit_regions.push(HitRegion {
                rect: dots,
                action: UiAction::OpenTrackContextMenu {
                    track: tr.clone(),
                    anchor: dots,
                },
            });
        }
        y + (total_tracks as f32) * row_h
    }

    // ========================================================================
    // Home / Browse / Cards / Search / Library / Downloads / Settings Pages
    // ========================================================================
    pub(in crate::app_ui) fn format_history_relative_time(now_unix: u64, played_unix: u64) -> String {
        if played_unix == 0 || now_unix <= played_unix {
            return "刚刚".to_string();
        }
        let diff = now_unix - played_unix;
        if diff < 60 {
            "刚刚".to_string()
        } else if diff < 3600 {
            format!("{} 分钟前", diff / 60)
        } else if diff < 86400 {
            format!("{} 小时前", diff / 3600)
        } else {
            format!("{} 天前", (diff / 86400).min(999))
        }
    }

    pub(in crate::app_ui) fn format_history_progress_mmss(sec: f64) -> String {
        let total = sec.max(0.0).round() as u64;
        let h = total / 3600;
        let m = (total % 3600) / 60;
        let s = total % 60;
        if h > 0 {
            format!("看到 {h}:{m:02}:{s:02}")
        } else {
            format!("看到 {m:02}:{s:02}")
        }
    }
}
