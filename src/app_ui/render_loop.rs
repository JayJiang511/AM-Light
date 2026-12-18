use super::*;

impl AppUi {
    // ========================================================================
    // Master Frame Step & Direct2D Render Pass
    // ========================================================================

    pub fn step_and_render(&mut self, r: &mut D2DRenderer, dt_sec: f32) {
        self.step_and_render_ex(r, dt_sec, false);
    }

    pub fn step_and_render_ex(
        &mut self,
        r: &mut D2DRenderer,
        dt_sec: f32,
        live_resize_no_vsync: bool,
    ) {
        let perf_frame_start = Instant::now();
        let frame_is_light = match self.settings.theme_mode {
            AppThemeMode::Dark => false,
            AppThemeMode::Light => true,
            AppThemeMode::System => Theme::is_light(),
        };
        Theme::set_light_mode(frame_is_light);
        self.settings.sync_theme_globals();
        let surface_style = self.surface_style();
        r.set_light_mode(frame_is_light);
        r.set_surface_style(surface_style);
        r.set_frosted_glass_opacity(self.settings.frosted_glass_opacity);
        r.set_frosted_glass_resolution(self.settings.frosted_glass_resolution);
        r.set_frosted_glass_border_light(if frame_is_light {
            self.settings.frosted_glass_border_light_in_light
        } else {
            self.settings.frosted_glass_border_light_in_dark
        });
        self.comments_modal.light = frame_is_light;
        let _ = r.set_lyrics_font_style(&self.settings.lyrics_font_style);
        let raw_dt = if dt_sec.is_finite() {
            dt_sec.clamp(0.001, 2.0)
        } else {
            1.0 / 60.0
        };
        let dt = raw_dt.min(0.08);
        self.frame_dt = dt;
        self.visited_hover_keys.clear();
        self.has_settling_hover = false;
        self.has_settling_toggle = false;
        #[cfg(test)]
        self.seen_toggle_ids_this_frame.clear();
        self.hover_card_seen_this_frame = false;
        self.check_sleep_timer_tick();
        self.sync_fullscreen_eligibility();
        let layout_safe = self.plugins_ui.effective_safe_mode().bypass_third_party_plugins;
        if self.ui_layout.poll_hot_reload(layout_safe) {
            self.plugins_ui.bump_rev();
            self.backdrop_fp.valid = false;
        }

        // Part II: Adaptive Performance Policy runtime integration (1 Hz VRAM poll + lock-free telemetry tick)
        if self.last_vram_poll_at.elapsed() >= std::time::Duration::from_secs(1) {
            self.last_vram_poll_at = Instant::now();
            if let Some(vram_pct) = r.query_vram_usage_pct() {
                perf_policy::report_vram_usage_pct(vram_pct);
            }
        }
        let (sync_int_pacing, target_hz_raw, _sw_ns) = self.effective_frame_pacing();
        let effective_sync_int = if live_resize_no_vsync {
            0
        } else {
            sync_int_pacing
        };
        let target_hz = target_hz_raw.clamp(4, 500);
        let budget_ms = 1000.0 / (target_hz as f32);
        let telemetry = self
            .perf_telemetry_override
            .unwrap_or_else(perf_policy::latest_telemetry_snapshot);
        self.last_perf_telemetry = telemetry;
        let animating_for_policy = self.needs_continuous_animation();
        // P0-3: Never feed sleep-containing `dt_sec * 1000.0` at power-saving cadences (4/8/24/30 Hz)
        // or wake/transition frames; use true single-frame render duration (`last_perf_frame_ms`),
        // supplemented by VSync frame period only during steady continuous high-refresh (`>= 50 Hz`) VSync.
        let policy_frame_ms = Self::compute_policy_frame_ms(
            animating_for_policy,
            target_hz,
            effective_sync_int,
            self.last_perf_was_animating,
            self.last_perf_target_hz,
            self.last_perf_sync_interval,
            self.perf_high_hz_streak,
            self.last_perf_frame_ms,
            dt_sec,
        );
        if animating_for_policy && target_hz >= 50 {
            if self.last_perf_was_animating
                && self.last_perf_target_hz == target_hz
                && self.last_perf_sync_interval == effective_sync_int
            {
                self.perf_high_hz_streak = self.perf_high_hz_streak.saturating_add(1);
            } else {
                self.perf_high_hz_streak = 1;
            }
        } else {
            self.perf_high_hz_streak = 0;
        }
        self.last_perf_was_animating = animating_for_policy;
        self.last_perf_target_hz = target_hz;
        self.last_perf_sync_interval = effective_sync_int;

        let route_changed = self.prev_route != self.route;
        if route_changed {
            self.prev_route = self.route.clone();
        }
        let entered_minimize = self.is_window_minimized && !self.prev_window_minimized;
        self.prev_window_minimized = self.is_window_minimized;
        let trim_elapsed = self.last_mem_trim_at.elapsed();
        let user_idle_30s = self.last_user_interaction_at.elapsed()
            >= std::time::Duration::from_secs(30)
            && !self.has_active_scroll_or_drag();
        let route_trim_due = route_changed || self.pending_route_mem_trim;
        let pending_heavy_now =
            self.pending_heavy_mem_trim || self.perf_policy_engine.is_heavy_trim_pending();
        let min_trim_window = self.is_window_minimized
            && (entered_minimize
                || pending_heavy_now
                || trim_elapsed >= std::time::Duration::from_secs(60));
        let idle_cooldown = if pending_heavy_now {
            std::time::Duration::from_secs(30)
        } else {
            std::time::Duration::from_secs(60)
        };
        let idle_trim_window = user_idle_30s && trim_elapsed >= idle_cooldown;
        // P1-6: Heavy SetProcessWorkingSetSize + IDXGIDevice3::Trim() is permitted ONLY when
        // minimized, on a page route switch, or after >=30s of zero user interaction/scrolling!
        let heavy_trim_allowed = min_trim_window || route_trim_due || idle_trim_window;

        let perf_d = self.perf_policy_engine.tick_with_heavy_trim_gate(
            dt,
            policy_frame_ms,
            budget_ms,
            telemetry,
            &self.settings.perf_policy,
            heavy_trim_allowed,
        );
        self.perf_directives = perf_d;
        self.motion_art
            .set_viewport_slot_cap(perf_d.home_motion_slot_cap);
        r.set_glass_refraction_blend(match surface_style {
            UiSurfaceStyle::LiquidGlass => perf_d.glass_refraction_alpha,
            UiSurfaceStyle::FrostedGlass => 1.0,
            UiSurfaceStyle::Solid => 0.0,
        });
        r.set_liquid_glass_tuning(LiquidGlassTuning {
            style: self.settings.liquid_glass_style,
            refraction_strength: self.settings.liquid_glass_refraction,
            dispersion_strength: self.settings.liquid_glass_dispersion,
            user_tint: self.settings.liquid_glass_tint_rgb.map(|rgb| GlassUserTint {
                rgb,
                alpha: self.settings.liquid_glass_tint_alpha,
            }),
        });
        self.last_glass_refraction_blend = r.glass_refraction_blend();
        r.set_lyrics_latin_letter_spacing(self.settings.lyrics_latin_letter_spacing);
        r.set_lyrics_aurora_pipeline(self.settings.lyrics_aurora_pipeline);
        r.set_visual_render_tier(self.settings.visual_render_tier);
        self.lyrics_view.repeat_mode = self.repeat_mode;

        r.step_glass_animations(if self.settings.reduce_motion { 1.0 } else { dt });
        // P1-6: Update cache-cap flag directly WITHOUT triggering synchronous SetProcessWorkingSetSize /
        // IDXGIDevice3::Trim() inside active playback/scrolling!
        r.aggressive_memory_release = self.is_aggressive_memory_trim_enabled();
        if !self.is_aggressive_memory_trim_enabled()
            && !perf_d.request_aggressive_trim
            && self.settings.perf_policy.mode != PerfPolicyMode::PowerSaver
        {
            self.pending_heavy_mem_trim = false;
        }
        let want_heavy_trim = perf_d.request_aggressive_trim
            || (heavy_trim_allowed
                && (self.settings.aggressive_memory_release || self.pending_heavy_mem_trim));
        if want_heavy_trim && heavy_trim_allowed {
            let _ = self.perf_policy_engine.poll_heavy_trim_due(true);
            self.pending_route_mem_trim = false;
            self.pending_heavy_mem_trim = false;
            self.last_mem_trim_at = Instant::now();
            self.run_aggressive_memory_trim(r);
        } else if perf_d.request_lightweight_trim {
            self.run_lightweight_memory_trim(r);
        }
        if self.window_transition.is_active() {
            let _ = self.window_transition.step(dt, self.settings.reduce_motion);
            self.win_max_trans = self.window_transition.compat_progress();
        } else if self.win_max_trans < 1.0 {
            if self.settings.reduce_motion {
                self.win_max_trans = 1.0;
            } else {
                self.win_max_trans = (self.win_max_trans + dt / 0.24).min(1.0);
            }
        }
        if self.route == PageRoute::LibAlbums && self.albums_cover_flow {
            let tgt = self.cover_flow_target as f32;
            if self.settings.reduce_motion {
                self.cover_flow_index = tgt;
            } else {
                let k = (1.0 - (-14.0 * dt).exp()).clamp(0.05, 1.0);
                self.cover_flow_index += (tgt - self.cover_flow_index) * k;
                if (self.cover_flow_index - tgt).abs() < 0.003 {
                    self.cover_flow_index = tgt;
                }
            }
        }
        if self.route == PageRoute::LibPlaylists && self.playlists_cover_flow {
            let tgt = self.playlists_cover_flow_target as f32;
            if self.settings.reduce_motion {
                self.playlists_cover_flow_index = tgt;
            } else {
                let k = (1.0 - (-14.0 * dt).exp()).clamp(0.05, 1.0);
                self.playlists_cover_flow_index += (tgt - self.playlists_cover_flow_index) * k;
                if (self.playlists_cover_flow_index - tgt).abs() < 0.003 {
                    self.playlists_cover_flow_index = tgt;
                }
            }
        }

        // Same-frame (<4ms) gapless & duration/onset sync whenever the active playing engine increments `state_seq()`!
        let playing_be = self.effective_playing_backend();
        let cur_agent_seq = am_agent::state_seq();
        if cur_agent_seq != self.last_agent_seq {
            self.last_agent_seq = cur_agent_seq;
            if playing_be == PlaybackBackend::AppleMusicNative {
                let st = am_agent::get_playback_state();
                self.on_playback_state_changed(st);
            }
        }

        let cur_native_seq = native_player::state_seq();
        if cur_native_seq != self.last_native_seq {
            self.last_native_seq = cur_native_seq;
            if playing_be.uses_native_stream_player() && native_player::is_active() {
                let st = native_player::get_playback_state();
                self.on_playback_state_changed(st);
            }
        }

        let animating_now = self.needs_continuous_animation();
        if animating_now {
            let win_elapsed = self.fps_window_start.elapsed().as_secs_f32();
            if win_elapsed > 1.2 {
                self.fps_window_start = Instant::now();
                self.fps_frames = 0;
            } else {
                self.fps_frames += 1;
                if win_elapsed >= 0.25 {
                    self.measured_fps = ((self.fps_frames as f32) / win_elapsed).clamp(1.0, 500.0);
                    self.fps_frames = 0;
                    self.fps_window_start = Instant::now();
                } else if self.measured_fps <= 1.0 {
                    self.measured_fps = (1.0 / dt_sec.max(0.001)).clamp(30.0, 500.0);
                }
            }
        } else {
            self.fps_frames = 0;
        }

        // Advance manual refresh button spin -> checkmark -> idle state machines (even while idle
        // or under reduce_motion so the checkmark countdown always reverts cleanly to Refresh).
        if self.detail_refresh_anim.is_active() {
            let still_same_detail = match (&self.route, &self.detail_refresh_target_id) {
                (PageRoute::ContainerDetail { id, .. }, Some(tid)) => id == tid,
                _ => false,
            };
            if !still_same_detail {
                self.detail_refresh_anim.reset();
                self.detail_refresh_target_id = None;
            } else {
                self.detail_refresh_anim
                    .step(dt, raw_dt, self.settings.reduce_motion);
                if !self.detail_refresh_anim.is_active() {
                    self.detail_refresh_target_id = None;
                }
            }
        }
        if self.sidebar_refresh_anim.is_active() {
            self.sidebar_refresh_anim
                .step(dt, raw_dt, self.settings.reduce_motion);
        }

        // Advance loading / sync / playlist-refresh / local-scan spinner phase & safety-expire stuck buffering after 14s
        if self.playback_loading
            || self.am_sync_running
            || self.sidebar_playlists_refreshing
            || (self.route == PageRoute::LocalMusic && self.local_scanning)
        {
            self.spinner_phase = (self.spinner_phase + dt * 1.35) % 100.0;
        }
        if self.playback_loading
            && self
                .playback_loading_started
                .is_some_and(|t| t.elapsed() >= std::time::Duration::from_secs(14))
        {
            self.playback_loading = false;
            self.playback_loading_started = None;
            self.playback_loading_track_id = None;
            self.playback_loading_container_id = None;
            if self.smtc.status == "Playing" && !self.smtc_anchor_calibrated {
                self.playhead_anchor_inst = Instant::now();
                self.smtc_anchor_calibrated = true;
            }
        }

        let win_w = r.logical_width();
        let win_h = r.logical_height();
        let win_rect = RectF::new(0.0, 0.0, win_w, win_h);
        self.last_win_w = win_w;
        self.last_win_h = win_h;
        if self.pending_open_lyrics_after_minimal_exit
            && (!self.show_lyrics_overlay || win_w >= Theme::WINDOW_MIN_WIDTH - 0.5)
        {
            self.pending_open_lyrics_after_minimal_exit = false;
        }
        let defer_lyrics_paint_for_minimal_restore =
            self.pending_open_lyrics_after_minimal_exit && win_w < Theme::WINDOW_MIN_WIDTH - 0.5;
        let is_narrow = win_w < Theme::SIDEBAR_AUTO_COLLAPSE_WIDTH;
        if !is_narrow {
            self.narrow_sidebar_overlay_open = false;
        }
        let want_sb = if is_narrow {
            if self.narrow_sidebar_overlay_open {
                1.0f32
            } else {
                0.0f32
            }
        } else if !self.settings.sidebar_collapsed {
            1.0f32
        } else {
            0.0f32
        };
        let want_lib = if self.sec_library_open { 1.0f32 } else { 0.0f32 };
        let want_pls = if self.sec_playlists_open { 1.0f32 } else { 0.0f32 };
        let want_bili_seasons = if self.sec_bili_seasons_open { 1.0f32 } else { 0.0f32 };
        let want_min_disc = if self.minimal_sec_discover_open { 1.0f32 } else { 0.0f32 };
        let want_min_lib = if self.minimal_sec_library_open { 1.0f32 } else { 0.0f32 };
        let want_min_pls = if self.minimal_sec_playlists_open { 1.0f32 } else { 0.0f32 };
        let want_min_bili_seasons = if self.minimal_sec_bili_seasons_open { 1.0f32 } else { 0.0f32 };
        let want_edit = if self.sidebar_edit_mode { 1.0f32 } else { 0.0f32 };
        let cur_sb_w = if is_narrow {
            0.0
        } else {
            Theme::SIDEBAR_WIDTH * self.sidebar_open_spring.value.clamp(0.0, 1.0)
        };
        let want_tb_guard = if !self.show_lyrics_overlay
            && self.route != PageRoute::Visualizer
            && self.mouse_pos.1 >= 0.0
            && self.mouse_pos.1 < TOP_BAR_GUARD_H
            && self.mouse_pos.0 >= cur_sb_w
        {
            1.0f32
        } else {
            0.0f32
        };

        // Advance nonlinear page transition, Lyrics expand/collapse spring & full Sidebar springs!
        if self.settings.reduce_motion {
            self.route_trans = 1.0;
            self.lyrics_open_spring.snap(
                if self.show_lyrics_overlay && !defer_lyrics_paint_for_minimal_restore {
                    1.0
                } else {
                    0.0
                },
            );
            self.sidebar_open_spring.snap(want_sb);
            self.sec_library_spring.snap(want_lib);
            self.sec_playlists_spring.snap(want_pls);
            self.sec_bili_seasons_spring.snap(want_bili_seasons);
            self.minimal_sec_discover_spring.snap(want_min_disc);
            self.minimal_sec_library_spring.snap(want_min_lib);
            self.minimal_sec_playlists_spring.snap(want_min_pls);
            self.minimal_sec_bili_seasons_spring.snap(want_min_bili_seasons);
            self.sidebar_edit_spring.snap(want_edit);
            self.top_bar_guard_spring.snap(want_tb_guard);
            self.sidebar_sel_y_spring.snap(self.sidebar_sel_y_spring.target);
            self.sidebar_sel_alpha_spring
                .snap(self.sidebar_sel_alpha_spring.target);
        } else {
            if self.route_trans < 1.0 {
                self.route_trans = (self.route_trans + dt / 0.25).min(1.0);
            }
            if defer_lyrics_paint_for_minimal_restore {
                self.lyrics_open_spring.snap(0.0);
            } else {
                self.lyrics_open_spring.target = if self.show_lyrics_overlay { 1.0 } else { 0.0 };
                self.lyrics_open_spring.step(dt);
                if self.lyrics_open_spring.is_settled_norm() {
                    self.lyrics_open_spring.snap(self.lyrics_open_spring.target);
                }
            }
            self.sidebar_open_spring.target = want_sb;
            self.sidebar_open_spring.step(dt);
            if self.sidebar_open_spring.is_settled_norm() {
                self.sidebar_open_spring.snap(self.sidebar_open_spring.target);
            }
            self.sec_library_spring.target = want_lib;
            self.sec_library_spring.step(dt);
            if self.sec_library_spring.is_settled_norm() {
                self.sec_library_spring.snap(self.sec_library_spring.target);
            }
            self.sec_playlists_spring.target = want_pls;
            self.sec_playlists_spring.step(dt);
            if self.sec_playlists_spring.is_settled_norm() {
                self.sec_playlists_spring.snap(self.sec_playlists_spring.target);
            }
            self.sec_bili_seasons_spring.target = want_bili_seasons;
            self.sec_bili_seasons_spring.step(dt);
            if self.sec_bili_seasons_spring.is_settled_norm() {
                self.sec_bili_seasons_spring
                    .snap(self.sec_bili_seasons_spring.target);
            }
            self.minimal_sec_discover_spring.target = want_min_disc;
            self.minimal_sec_discover_spring.step(dt);
            if self.minimal_sec_discover_spring.is_settled_norm() {
                self.minimal_sec_discover_spring
                    .snap(self.minimal_sec_discover_spring.target);
            }
            self.minimal_sec_library_spring.target = want_min_lib;
            self.minimal_sec_library_spring.step(dt);
            if self.minimal_sec_library_spring.is_settled_norm() {
                self.minimal_sec_library_spring
                    .snap(self.minimal_sec_library_spring.target);
            }
            self.minimal_sec_playlists_spring.target = want_min_pls;
            self.minimal_sec_playlists_spring.step(dt);
            if self.minimal_sec_playlists_spring.is_settled_norm() {
                self.minimal_sec_playlists_spring
                    .snap(self.minimal_sec_playlists_spring.target);
            }
            self.minimal_sec_bili_seasons_spring.target = want_min_bili_seasons;
            self.minimal_sec_bili_seasons_spring.step(dt);
            if self.minimal_sec_bili_seasons_spring.is_settled_norm() {
                self.minimal_sec_bili_seasons_spring
                    .snap(self.minimal_sec_bili_seasons_spring.target);
            }
            self.sidebar_edit_spring.target = want_edit;
            self.sidebar_edit_spring.step(dt);
            if self.sidebar_edit_spring.is_settled_norm() {
                self.sidebar_edit_spring.snap(self.sidebar_edit_spring.target);
            }
            self.top_bar_guard_spring.target = want_tb_guard;
            self.top_bar_guard_spring.step(dt);
            if self.top_bar_guard_spring.is_settled_norm() {
                self.top_bar_guard_spring.snap(self.top_bar_guard_spring.target);
            }
            self.sidebar_sel_y_spring.step(dt);
            if self.sidebar_sel_y_spring.is_settled() {
                self.sidebar_sel_y_spring.snap(self.sidebar_sel_y_spring.target);
            }
            self.sidebar_sel_alpha_spring.step(dt);
            if self.sidebar_sel_alpha_spring.is_settled_norm() {
                self.sidebar_sel_alpha_spring
                    .snap(self.sidebar_sel_alpha_spring.target);
            }
        }
        // Unified iPadOS 26 Open (+4.8% overshoot) & Close (225ms suck-back, 0 bounce) springs
        // across ALL popovers, context menus, floating modals, banner toast, and album-color backdrop!
        let rm = self.settings.reduce_motion;
        if let Some(ref cm) = self.context_menu {
            self.closing_context_menu = Some(cm.clone());
        }
        let ctx_open = self.context_menu.is_some();
        if rm {
            self.context_menu_anim_t = if ctx_open { 1.0 } else { 0.0 };
        } else if ctx_open {
            if self.context_menu_open_spring.value >= 0.998
                && self.context_menu_open_spring.velocity.abs() < 0.001
                && self.context_menu_anim_t == 0.0
            {
                self.context_menu_anim_t = 1.0;
            } else {
                self.context_menu_anim_t = (self.context_menu_anim_t + dt / 0.52).min(1.0);
            }
        } else {
            self.context_menu_anim_t = (self.context_menu_anim_t - dt / 0.28).max(0.0);
        }
        let ctx_spring_alive = Self::step_overlay_spring(
            &mut self.context_menu_open_spring,
            ctx_open,
            220.0,
            26.0,
            420.0,
            41.0,
            dt,
            rm,
        );
        if !ctx_spring_alive && self.context_menu_anim_t <= 0.006 {
            self.closing_context_menu = None;
        }
        let want_ctx_sub = self
            .context_menu
            .as_ref()
            .is_some_and(ContextMenuState::has_floating_submenu);
        if !Self::step_overlay_spring(
            &mut self.context_submenu_open_spring,
            want_ctx_sub,
            380.0,
            29.0,
            460.0,
            42.0,
            dt,
            rm,
        ) {
            if let Some(ref mut cm) = self.context_menu {
                cm.last_floating_submenu = 0;
                cm.submenu_rect = RectF::default();
            }
        }
        let _ = Self::step_overlay_spring(
            &mut self.queue_popover_open_spring,
            self.show_queue_popover,
            280.0,
            23.0,
            420.0,
            40.0,
            dt,
            rm,
        );
        if !self.show_more_popover {
            self.more_popover_artist_submenu_open = false;
        }
        if rm {
            self.more_popover_anim_t = if self.show_more_popover { 1.0 } else { 0.0 };
        } else if self.show_more_popover {
            if self.more_popover_open_spring.value >= 0.998
                && self.more_popover_open_spring.velocity.abs() < 0.001
                && self.more_popover_anim_t == 0.0
            {
                self.more_popover_anim_t = 1.0;
            } else {
                self.more_popover_anim_t = (self.more_popover_anim_t + dt / 0.52).min(1.0);
            }
        } else {
            self.more_popover_anim_t = (self.more_popover_anim_t - dt / 0.28).max(0.0);
        }
        let _ = Self::step_overlay_spring(
            &mut self.more_popover_open_spring,
            self.show_more_popover,
            220.0,
            26.0,
            420.0,
            41.0,
            dt,
            rm,
        );
        if !Self::step_overlay_spring(
            &mut self.more_popover_submenu_open_spring,
            self.show_more_popover && self.more_popover_artist_submenu_open,
            380.0,
            29.0,
            460.0,
            42.0,
            dt,
            rm,
        ) {
            self.more_popover_submenu_rect = RectF::default();
        }
        let _ = Self::step_overlay_spring(
            &mut self.output_device_popover_open_spring,
            self.show_output_device_popover && self.route == PageRoute::Settings,
            280.0,
            23.0,
            420.0,
            40.0,
            dt,
            rm,
        );
        let _ = Self::step_overlay_spring(
            &mut self.lt_modal_open_spring,
            self.listen_together.modal_open,
            300.0,
            26.0,
            380.0,
            39.0,
            dt,
            rm,
        );
        if self.transfer_modal.is_some() {
            self.closing_transfer_modal = None;
        }
        if !Self::step_overlay_spring(
            &mut self.transfer_modal_open_spring,
            self.transfer_modal.is_some(),
            300.0,
            26.0,
            380.0,
            39.0,
            dt,
            rm,
        ) {
            self.closing_transfer_modal = None;
        }
        if self.update_modal.is_some() {
            self.closing_update_modal = None;
        }
        if !Self::step_overlay_spring(
            &mut self.update_modal_open_spring,
            self.update_modal.is_some() && self.whats_new_modal.is_none(),
            300.0,
            26.0,
            380.0,
            39.0,
            dt,
            rm,
        ) {
            self.closing_update_modal = None;
        }
        if self.whats_new_modal.is_some() {
            self.closing_whats_new_modal = None;
        }
        if !Self::step_overlay_spring(
            &mut self.whats_new_modal_open_spring,
            self.whats_new_modal.is_some(),
            300.0,
            26.0,
            380.0,
            39.0,
            dt,
            rm,
        ) {
            self.closing_whats_new_modal = None;
        }
        if self.artist_picker_modal.is_some() {
            self.closing_artist_picker_modal = None;
        }
        if !Self::step_overlay_spring(
            &mut self.artist_picker_modal_open_spring,
            self.artist_picker_modal.is_some(),
            300.0,
            26.0,
            380.0,
            39.0,
            dt,
            rm,
        ) {
            self.closing_artist_picker_modal = None;
        }
        let _ = Self::step_overlay_spring(
            &mut self.close_prompt_open_spring,
            self.close_prompt_open,
            300.0,
            26.0,
            380.0,
            39.0,
            dt,
            rm,
        );
        if let Some((ref msg, is_err, _)) = self.banner_text {
            let needs_update = self
                .closing_banner_toast
                .as_ref()
                .is_none_or(|(prev_m, prev_e)| prev_m != msg || *prev_e != is_err);
            if needs_update {
                self.closing_banner_toast = Some((msg.clone(), is_err));
            }
        }
        let banner_visible = Self::step_overlay_spring(
            &mut self.banner_toast_spring,
            self.banner_text.is_some(),
            320.0,
            25.0,
            400.0,
            39.0,
            dt,
            rm,
        );
        if !banner_visible {
            self.closing_banner_toast = None;
            self.banner_toast_rect = RectF::default();
            self.banner_hovered = false;
            self.banner_can_expand = false;
            self.banner_hover_last_at = None;
            self.banner_expand_spring.snap(0.0);
        } else {
            let now_hov = self.banner_text.is_some()
                && self.banner_toast_rect.w > 0.0
                && self.banner_toast_rect.contains(self.mouse_pos.0, self.mouse_pos.1);
            if now_hov && !self.banner_hovered {
                self.banner_hover_last_at = Some(Instant::now());
            } else if !now_hov {
                self.banner_hover_last_at = None;
            }
            self.banner_hovered = now_hov;
            let want_expand = self.banner_text.is_some() && now_hov && self.banner_can_expand;
            let _ = Self::step_overlay_spring(
                &mut self.banner_expand_spring,
                want_expand,
                340.0,
                28.0,
                380.0,
                32.0,
                dt,
                rm,
            );
        }
        // Step Album Click -> Expanding Album-Color Background spring (320/34 open, 380/39 close)
        if let Some(ref ab) = self.album_bg_expand {
            let want_ab = !ab.is_closing;
            let ab_id = ab.target_id.clone();
            let keep = Self::step_overlay_spring(
                &mut self.album_bg_expand_spring,
                want_ab,
                320.0,
                34.0,
                380.0,
                39.0,
                dt,
                rm,
            );
            if !keep {
                self.album_bg_expand = None;
                if self
                    .cover_return_anim
                    .as_ref()
                    .is_some_and(|c| c.linked_album_expand)
                {
                    self.cover_return_anim = None;
                }
            } else if want_ab && self.album_bg_expand_spring.value >= 0.992 {
                if let Some(ref mut ab) = self.album_bg_expand {
                    ab.underlay_palette = None;
                }
                // Keep `cover_launch_anim` synchronized with `album_bg_expand_spring` settle!
                if self
                    .cover_launch_anim
                    .as_ref()
                    .is_some_and(|c| c.target_id == ab_id)
                {
                    self.cover_launch_anim = None;
                }
            }
        } else {
            self.album_bg_expand_spring.snap(0.0);
            if self
                .cover_return_anim
                .as_ref()
                .is_some_and(|c| c.linked_album_expand)
            {
                self.cover_return_anim = None;
            }
        }
        if self.settings.reduce_motion {
            self.cover_return_anim = None;
        } else if let Some(ref mut cra) = self.cover_return_anim {
            cra.seen_target_card_this_frame = false;
            if !cra.linked_album_expand
                && cra.started_at.elapsed().as_secs_f32() >= cra.duration_sec
            {
                self.cover_return_anim = None;
            }
        }
        let lyr_open_t = self.lyrics_open_spring.value.clamp(0.0, 1.0);

        // Zero-drift monotonic wall-clock playhead sync (eliminates cumulative `f32 dt` drift!)
        // Respect unified 450ms async seek anti-bounce lock across ALL playback backends!
        let scrubbing_seek = matches!(
            self.active_drag,
            Some(ActiveDrag::LyricsSeek(_) | ActiveDrag::MiniPlayerSeek(_))
        );
        if !scrubbing_seek {
            let mut held_by_seek_lock = false;
            if let Some((lock_target, lock_inst)) = self.seek_antibounce_lock {
                let lock_elapsed = lock_inst.elapsed();
                if lock_elapsed < std::time::Duration::from_millis(UNIFIED_SEEK_ANTIBOUNCE_MS) {
                    let expected = if self.smtc.status == "Playing" {
                        lock_target + lock_elapsed.as_secs_f64()
                    } else {
                        lock_target
                    };
                    self.smtc.position_sec = if self.smtc.duration_sec > 0.0 {
                        expected.min(self.smtc.duration_sec)
                    } else {
                        expected
                    };
                    held_by_seek_lock = true;
                } else {
                    self.seek_antibounce_lock = None;
                }
            }
            if !held_by_seek_lock {
                let live_agent_playhead =
                    if self.effective_playing_backend() == PlaybackBackend::AppleMusicNative {
                        am_agent::get_live_agent_playhead_ext()
                    } else {
                        None
                    };
                if let Some((agent_aid, agent_status, live_pos, live_dur, resolved_ep)) =
                    live_agent_playhead
                {
                    let epoch_ready = !self.playback_loading
                        || (resolved_ep > 0 && resolved_ep >= self.loading_cmd_epoch);
                    if epoch_ready && agent_aid.is_some() && self.smtc.adam_id != agent_aid {
                        self.smtc.adam_id = agent_aid.clone();
                        if self.playback_loading {
                            self.playback_loading_track_id = agent_aid.clone();
                        }
                    }
                    if epoch_ready
                        && (agent_aid == self.smtc.adam_id
                            || self.smtc.adam_id.is_none()
                            || agent_aid.is_none())
                    {
                        if live_dur > 0.5 && self.smtc.duration_sec <= 0.5 {
                            self.smtc.duration_sec = live_dur;
                        }
                        let pause_guard_active = self
                            .optimistic_pause_until
                            .is_some_and(|u| Instant::now() < u);
                        if !pause_guard_active {
                            self.optimistic_pause_until = None;
                        }
                        if pause_guard_active && agent_status == "Playing" {
                            // Keep optimistic pause frozen against stale pre-pause live agent frames.
                            self.smtc.status = "Paused".to_string();
                            self.smtc.position_sec = self.playhead_anchor_sec;
                        } else if agent_status != "Playing" {
                            let now_live = Instant::now();
                            let clamped_pos = if self.smtc.status == "Playing" {
                                let pred = self.playhead_anchor_sec
                                    + self.playhead_anchor_inst.elapsed().as_secs_f64();
                                let pred_clamped = if self.smtc.duration_sec > 0.0 {
                                    pred.min(self.smtc.duration_sec)
                                } else {
                                    pred
                                };
                                if live_pos < pred_clamped && (pred_clamped - live_pos) <= 1.50 {
                                    pred_clamped
                                } else {
                                    live_pos
                                }
                            } else if agent_status == "Paused" {
                                let back_drop = self.playhead_anchor_sec - live_pos;
                                if self.optimistic_pause_until.is_some()
                                    && back_drop > 0.35
                                    && back_drop <= 1.50
                                {
                                    self.playhead_anchor_sec
                                } else {
                                    self.optimistic_pause_until = None;
                                    live_pos
                                }
                            } else if (live_pos - self.playhead_anchor_sec).abs() <= 1.50 {
                                self.playhead_anchor_sec
                            } else {
                                self.optimistic_pause_until = None;
                                live_pos
                            };
                            let was_playing = self.smtc.status == "Playing";
                            self.smtc.status = agent_status.clone();
                            self.smtc.position_sec = clamped_pos;
                            self.playhead_anchor_sec = clamped_pos;
                            self.playhead_anchor_inst = now_live;
                            if was_playing {
                                self.lyrics_view.reset_on_pause_resume();
                            }
                        } else {
                            let was_playing = self.smtc.status == "Playing";
                            self.smtc.status = agent_status.clone();
                            let floored_pos =
                                self.apply_playhead_startup_monotonic_floor(live_pos, true);
                            self.smtc.position_sec = floored_pos;
                            self.playhead_anchor_sec = floored_pos;
                            self.playhead_anchor_inst = Instant::now();
                            if !was_playing && self.smtc.status == "Playing" {
                                self.post_resume_sync_until = None;
                                self.lyrics_view.reset_on_pause_resume();
                            }
                            if self.playback_loading
                                && (live_pos > 0.02
                                    || am_agent::get_playback_state().position_is_calibrated)
                            {
                                self.playback_loading = false;
                                self.playback_loading_started = None;
                                self.playback_loading_track_id = None;
                                self.playback_loading_container_id = None;
                            }
                        }
                    }
                } else if self.smtc.status == "Playing" {
                    if self.playback_loading
                        || (!self.smtc_anchor_calibrated && self.playhead_anchor_sec <= 0.02)
                    {
                        // Hold at `playhead_anchor_sec` (typically `0.0s`) during startup buffering
                        // until calibrated audio onset arrives — prevents premature `0:00 -> 0:01`
                        // wall-clock drift and prevents poisoning `playhead_startup_floor_sec`.
                        self.smtc.position_sec = self.playhead_anchor_sec;
                    } else {
                        let live = self.playhead_anchor_sec
                            + self.playhead_anchor_inst.elapsed().as_secs_f64();
                        let clamped_live = if self.smtc.duration_sec > 0.0 {
                            live.min(self.smtc.duration_sec)
                        } else {
                            live
                        };
                        self.smtc.position_sec =
                            self.apply_playhead_startup_monotonic_floor(clamped_live, true);
                    }
                }
            }
        }

        self.sync_desktop_lyrics();

        // Critically-damped 2nd-order smooth inertial scroll for main content, sidebar, queue popover & Listen Together modal
        if self.settings.reduce_motion {
            self.scroll_y = self.scroll_target_y;
            self.scroll_vel_y = 0.0;
            self.sidebar_scroll_y = self.sidebar_scroll_target_y;
            self.sidebar_scroll_vel_y = 0.0;
            self.local_master_scroll_y = self.local_master_scroll_target_y;
            self.local_master_scroll_vel_y = 0.0;
            self.minimal_scroll_y = self.minimal_scroll_target_y;
            self.minimal_scroll_vel_y = 0.0;
            self.detail_desc_scroll_y = self.detail_desc_scroll_target_y;
            self.detail_desc_scroll_vel_y = 0.0;
        } else {
            step_critically_damped_scroll(
                &mut self.scroll_y,
                &mut self.scroll_vel_y,
                self.scroll_target_y,
                dt,
            );
            step_critically_damped_scroll(
                &mut self.sidebar_scroll_y,
                &mut self.sidebar_scroll_vel_y,
                self.sidebar_scroll_target_y,
                dt,
            );
            step_critically_damped_scroll(
                &mut self.local_master_scroll_y,
                &mut self.local_master_scroll_vel_y,
                self.local_master_scroll_target_y,
                dt,
            );
            step_critically_damped_scroll(
                &mut self.minimal_scroll_y,
                &mut self.minimal_scroll_vel_y,
                self.minimal_scroll_target_y,
                dt,
            );
            step_critically_damped_scroll(
                &mut self.detail_desc_scroll_y,
                &mut self.detail_desc_scroll_vel_y,
                self.detail_desc_scroll_target_y,
                dt,
            );
        }
        self.step_popover_and_modal_scrolls(dt);
        self.step_local_ui_animations(dt);
        {
            let sb_drag = matches!(self.active_drag, Some(ActiveDrag::PageScrollbar { .. }));
            let sb_hov = !self.show_lyrics_overlay
                && !self.minimal_mode
                && self.page_scrollbar.last_hit_rect.w > 0.0
                && self
                    .page_scrollbar
                    .last_hit_rect
                    .contains(self.mouse_pos.0, self.mouse_pos.1);
            let sb_max = if route_supports_page_scrollbar(&self.route, self.is_any_cover_flow_active()) {
                self.max_scroll_y
            } else {
                0.0
            };
            self.page_scrollbar.step(
                dt,
                self.scroll_y,
                self.scroll_vel_y,
                sb_max,
                sb_hov,
                sb_drag,
                self.settings.reduce_motion,
            );
            let alpha_drag = matches!(self.active_drag, Some(ActiveDrag::AlphaIndexScrub(_)));
            self.alpha_index
                .step(dt, alpha_drag, self.settings.reduce_motion);
            let on_detail = matches!(self.route, PageRoute::ContainerDetail { .. });
            let detail_has_tracks = self.detail_data.as_ref().is_some_and(|d| {
                !d.tracks.is_empty()
                    || (self.settings.playback_backend.is_apple_music()
                        && self.pending_sync_count_for_playlist(&d.id) > 0)
            });
            self.detail_load_fx.step(
                dt,
                on_detail,
                self.detail_loading,
                detail_has_tracks,
                self.settings.reduce_motion,
            );
        }

        // Latch lyrics cover clarity once if an active track is already loaded before a track-change event.
        if self.latched_lyrics_clarity_track_key.is_empty() {
            if !self.current_lyrics_key.is_empty() {
                let key = self.current_lyrics_key.clone();
                self.latch_lyrics_cover_clarity_for_track(&key);
            } else if !self.smtc.title.trim().is_empty() {
                let key = smtc_meta_key(&self.smtc.title, &self.smtc.artist);
                self.latch_lyrics_cover_clarity_for_track(&key);
            }
        }

        // Request current track artwork once at hero resolution (MiniPlayer / list thumbs reuse hero_cache!).
        // On the Lyrics page when uncompressed clarity is latched, upgrade in-place to 1400px!
        if let Some(art_url) = self.smtc.artwork_url.clone() {
            if lyr_open_t > 0.004 && self.latched_lyrics_uncompressed {
                let fetch_url = am_api::upscale_apple_artwork_url_for_lyrics(
                    &art_url,
                    d2d_renderer::MAX_UNCOMPRESSED_HERO_DECODE_DIM,
                );
                if !r.has_artwork_with_min_dim(&fetch_url, true, 1200) {
                    if self.lyrics_uncompressed_fallback_needed(
                        &art_url,
                        &fetch_url,
                        r.has_artwork(&art_url, true),
                    ) {
                        self.request_artwork(r, &art_url, true);
                    } else {
                        self.request_artwork_sized(
                            r,
                            &fetch_url,
                            true,
                            d2d_renderer::MAX_UNCOMPRESSED_HERO_DECODE_DIM,
                        );
                    }
                }
            } else {
                self.request_artwork(r, &art_url, true);
            }
        }

        let home_motion_on = self.effective_home_motion_enabled();
        let lyrics_motion_on = self.effective_lyrics_motion_enabled();
        let motion_on = home_motion_on;
        self.motion_art
            .set_global_enabled(home_motion_on || lyrics_motion_on);
        let allow_track_motion = lyrics_motion_on && self.can_use_track_motion_artwork();
        let meta_motion_key = if !self.smtc.title.trim().is_empty() {
            meta_motion_cache_key(&self.smtc.title, &self.smtc.artist, &self.smtc.album)
        } else {
            String::new()
        };
        if allow_track_motion
            && lyr_open_t > 0.01
            && self.wake_hwnd != 0
            && !self.smtc.title.trim().is_empty()
        {
            let fetch_key = if !self.current_lyrics_key.is_empty() {
                self.current_lyrics_key.clone()
            } else {
                meta_motion_key.clone()
            };
            let already_known =
                is_track_motion_probe_cached(&self.track_motion_urls, &fetch_key, &meta_motion_key);
            if !already_known && self.pending_motion_tracks.insert(fetch_key.clone()) {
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
                let probe_key = fetch_key.clone();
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
                        track_key: fetch_key,
                        video_url: vurl,
                    });
                    Self::post_ui_wake(hwnd);
                });
                self.track_motion_task_abort = Some((probe_key, handle.abort_handle()));
            }
        }
        let lyrics_motion_owned: Option<String> =
            if allow_track_motion && !self.is_window_minimized && lyr_open_t > 0.01 {
                lookup_cached_track_motion_url(
                    &self.track_motion_urls,
                    &self.current_lyrics_key,
                    &meta_motion_key,
                )
                .map(|s| s.to_string())
            } else {
                None
            };
        let lyrics_motion_target_dim = if self.latched_lyrics_uncompressed {
            motion_art::UNCOMPRESSED_HERO_TARGET_DIM
        } else {
            512
        };
        if self.last_lyrics_motion_url != lyrics_motion_owned {
            r.invalidate_motion_texture("lyrics_cover");
            self.last_lyrics_motion_url = lyrics_motion_owned;
        }
        r.set_lyrics_blur_downsample(self.effective_lyrics_blur_downsample());
        self.motion_art.set_slot_with_target(
            "lyrics_cover",
            self.last_lyrics_motion_url.as_deref(),
            self.last_lyrics_motion_url.is_some(),
            lyrics_motion_target_dim,
        );
        let lyrics_motion_frame = self
            .last_lyrics_motion_url
            .as_deref()
            .and_then(|u| self.motion_art.latest_frame("lyrics_cover", Some(u)));

        // Album / Playlist Detail Page Hero Motion Cover slot (`detail_hero`)
        let detail_motion_url = if motion_on
            && self.settings.playback_backend.supports_motion_artwork()
            && self.is_window_focused
            && !self.show_lyrics_overlay
            && matches!(self.route, PageRoute::ContainerDetail { .. })
        {
            self.detail_data
                .as_ref()
                .and_then(|d| d.motion_video_url.clone())
                .or_else(|| self.pending_detail_motion_url.clone())
        } else {
            None
        };
        if self.last_detail_motion_url != detail_motion_url {
            r.invalidate_motion_texture("detail_hero");
            self.last_detail_motion_url = detail_motion_url.clone();
        }
        self.motion_art.set_slot(
            "detail_hero",
            detail_motion_url.as_deref(),
            detail_motion_url.is_some(),
        );

        // If we are NOT on Home (or Lyrics overlay / Minimal Mode is open / window unfocused), stop all Home viewport motion slots immediately!
        if !motion_on
            || self.minimal_mode
            || !self.is_window_focused
            || self.show_lyrics_overlay
            || self.route != PageRoute::Home
        {
            self.visible_home_motion_urls.clear();
            self.visible_home_motion_targets.clear();
            self.prefetch_home_motion_targets.clear();
            if !motion_on
                || self.minimal_mode
                || self.show_lyrics_overlay
                || self.route != PageRoute::Home
            {
                self.rendered_home_motion_urls.clear();
                self.rendered_home_motion_cards.clear();
                self.motion_fade_alphas.clear();
                self.last_card_motion_seqs.clear();
                self.drawn_home_motion_seqs.clear();
                if self.show_lyrics_overlay || !motion_on {
                    self.has_settling_motion_fade = false;
                }
            }
            self.motion_art.sync_visible_urls(&[]);
            self.motion_art.sync_prefetch_urls(&[]);
        }

        // Sync custom background animation state (drives smooth 60/72Hz ticks for animated SVG/GIF/WebP/video
        // when visible and pauses cleanly at 0% CPU when minimized!)
        let custom_bg_cfg = self.custom_bg_config();
        let custom_bg_active_now = custom_bg_cfg.is_active();
        if !custom_bg_active_now && self.last_custom_bg_active {
            r.release_custom_bg_resources();
        }
        self.last_custom_bg_active = custom_bg_active_now;
        self.has_active_custom_bg_animation = !self.is_window_minimized
            && !self.show_lyrics_overlay
            && self.route != PageRoute::Visualizer
            && custom_bg_active_now
            && r.has_active_custom_bg_animation(&custom_bg_cfg, self.settings.reduce_motion);

        // Pre-compute layout geometry needed by R4 Cadence Alignment & Dirty-Rect Plan
        let on_visualizer_page = self.route == PageRoute::Visualizer && !self.show_lyrics_overlay;
        let viz_fullscreen = on_visualizer_page && self.is_window_fullscreen;
        let flush_window_edges = self.is_window_maximized || self.is_window_fullscreen;
        let sb_open_t = self.sidebar_open_spring.value.clamp(0.0, 1.0);
        let sb_layout_w = if is_narrow || viz_fullscreen {
            0.0
        } else {
            Theme::SIDEBAR_WIDTH * sb_open_t
        };
        if sb_open_t <= 0.003 || is_narrow || viz_fullscreen {
            self.last_sidebar_eq_rect = None;
        }
        let content_area = RectF::new(sb_layout_w, 0.0, (win_w - sb_layout_w).max(200.0), win_h);
        if self.route == PageRoute::Settings {
            self.settings_nav.step(dt, self.settings.reduce_motion);
        }
        let tb_guard_a = if self.route == PageRoute::Visualizer {
            0.0
        } else {
            self.top_bar_guard_spring.value.clamp(0.0, 1.0)
        };
        let pill_w = (content_area.w - 48.0).clamp(380.0, Theme::MINI_PLAYER_MAX_WIDTH);
        let pill_h = Theme::MINI_PLAYER_HEIGHT;
        let pill_x = content_area.center_x() - pill_w * 0.5;
        let pill_y = content_area.bottom() - pill_h - Theme::MINI_PLAYER_BOTTOM_MARGIN;
        let mini_pill = RectF::new(pill_x, pill_y, pill_w, pill_h);
        let pb_w = ((pill_x + pill_w - 122.0) - (pill_x + 192.0) - 8.0).max(1.0);
        let (prog_px_bucket, prog_sec_bucket) = if self.smtc.duration_sec > 0.5 {
            let frac = (self.smtc.position_sec / self.smtc.duration_sec).clamp(0.0, 1.0);
            let px_w = (pb_w * r.dpi_scale.max(1.0)).max(1.0) as f64;
            (
                (frac * px_w).floor() as i32,
                self.smtc.position_sec.floor() as i32,
            )
        } else {
            (-1, -1)
        };

        let is_playing_now = self.smtc.status == "Playing";
        let has_overlay_popup = self.has_any_visible_overlay_or_closing();
        let eq_in_home_content = self.home_shelves.is_empty() && !self.home_songs.is_empty();
        let eq_decaying = !is_playing_now && self.eq_bars_smooth.iter().any(|&v| v > 0.008);
        let has_active_home_motion = motion_on
            && self.is_window_focused
            && !self.show_lyrics_overlay
            && self.route == PageRoute::Home
            && (self.motion_art.has_active_playing_slots()
                || !self.rendered_home_motion_cards.is_empty());
        let pre_home_scene_fp = if self.route == PageRoute::Home && lyr_open_t <= 0.004 {
            self.compute_home_settled_scene_fp(r, sb_layout_w, tb_guard_a)
        } else {
            0
        };
        let ui_motion_other_than_fade = self.has_active_ui_motion_excluding_motion_fade();
        let pending_home_settle = self.route == PageRoute::Home
            && !self.show_lyrics_overlay
            && self.is_window_focused
            && motion_on
            && !self.visible_home_motion_targets.is_empty()
            && self.last_home_scroll_at.elapsed() < std::time::Duration::from_millis(90);
        let compact = win_w < Theme::COMPACT_WIDTH;
        let was_settled_home_candidate = !compact && self.route == PageRoute::Home
            && lyr_open_t <= 0.004
            && self.settled_home_baseline_valid
            && !ui_motion_other_than_fade
            && !self.has_active_custom_bg_animation
            && !pending_home_settle
            && !r.has_active_artwork_fade()
            && !self.window_transition.is_active()
            && !self.window_transition.is_holding_minimized_visual()
            && self.win_max_trans >= 0.998
            && self.cover_launch_anim.is_none()
            && self.cover_return_anim.is_none()
            && !has_overlay_popup
            && !eq_in_home_content
            && !eq_decaying
            && pre_home_scene_fp == self.last_home_scene_fp
            && (is_playing_now || has_active_home_motion);

        // Evaluate which Home motion cover cards actually advanced or are crossfading
        let cur_global_motion_seq = self.motion_art.latest_global_frame_seq();
        let mut motion_changed = false;
        let mut dirty_rects: Vec<RectF> = Vec::new();
        let mut dirty_top_glass = false;
        let mut dirty_bottom_glass = false;
        if self.route == PageRoute::Home && lyr_open_t <= 0.004 && motion_on {
            let top_overlap_y = 78.0f32;
            let bot_overlap_y = (win_h - 106.0).max(0.0);
            for (u, card_rect) in &self.rendered_home_motion_cards {
                let cur_seq = self
                    .motion_art
                    .latest_frame_for_url(u)
                    .map(|f| f.frame_seq)
                    .unwrap_or(0);
                let prev_seq = self.last_card_motion_seqs.get(u).copied().unwrap_or(0);
                let is_fading = self
                    .motion_fade_alphas
                    .get(u)
                    .copied()
                    .is_some_and(|a| a > 0.0 && a < 0.995);
                if cur_seq != prev_seq {
                    motion_changed = true;
                }
                if was_settled_home_candidate && (cur_seq != prev_seq || is_fading) {
                    dirty_rects.push(card_rect.inset(-2.0, -2.0));
                    if !is_narrow
                        && !viz_fullscreen
                        && sb_open_t > 0.003
                        && self.surface_style().uses_live_backdrop()
                        && card_rect.x < content_area.x + 180.0
                    {
                        let glow_y0 = (card_rect.y - 72.0).max(0.0);
                        let glow_y1 = (card_rect.bottom() + 72.0).min(win_h);
                        if glow_y1 > glow_y0 {
                            dirty_rects.push(RectF::new(
                                0.0,
                                glow_y0,
                                sb_layout_w.max(1.0),
                                glow_y1 - glow_y0,
                            ));
                        }
                    }
                    if card_rect.y < top_overlap_y && card_rect.bottom() > 0.0 {
                        dirty_top_glass = true;
                    }
                    if card_rect.bottom() > bot_overlap_y && card_rect.y < win_h {
                        dirty_bottom_glass = true;
                    }
                }
            }
        }
        let progress_changed = is_playing_now
            && self.smtc.duration_sec > 0.5
            && (prog_px_bucket != self.last_progress_pixel_bucket
                || prog_sec_bucket != self.last_progress_sec_bucket);

        // Sample full WASAPI audio visualizer on Visualizer page, or ultra-lightweight 512-pt FFT
        // when playing with「实时频谱播放图标」enabled. On settled Home, align EQ stepping cleanly
        // with `motion_art.active_cadence_ms()` so EQ never triggers out-of-phase full redraws!
        let use_live_icon_fft = !on_visualizer_page
            && is_playing_now
            && self.settings.live_eq_icon_spectrum
            && !self.settings.reduce_motion
            && !self.show_lyrics_overlay;
        let sidebar_eq_visible = !is_narrow
            && sb_open_t > 0.003
            && self.settings.live_eq_icon_spectrum
            && !self.settings.reduce_motion
            && self.last_sidebar_eq_rect.is_some();
        self.home_eq_cadence_accum_sec = (self.home_eq_cadence_accum_sec + dt).min(0.5);
        let cadence_sec = (self.motion_art.active_cadence_ms().clamp(16, 100) as f32) / 1000.0;
        let should_step_eq = if !was_settled_home_candidate {
            true
        } else if !is_playing_now {
            false
        } else if has_active_home_motion {
            motion_changed
                || (sidebar_eq_visible && self.home_eq_cadence_accum_sec >= cadence_sec * 2.5)
        } else {
            sidebar_eq_visible && self.home_eq_cadence_accum_sec >= cadence_sec
        };

        if should_step_eq {
            let eq_dt = if was_settled_home_candidate {
                self.home_eq_cadence_accum_sec.clamp(0.001, 0.12)
            } else {
                dt
            };
            self.home_eq_cadence_accum_sec = 0.0;
            let prev_eq = self.eq_bars_smooth;
            if on_visualizer_page {
                self.latest_viz_snap = audio_viz::sample_live_visualizer(eq_dt);
                self.viz_state
                    .step_active(&self.latest_viz_snap, eq_dt, self.settings.reduce_motion);
            } else if use_live_icon_fft {
                let (active, bass, mid, high, beat, spec32) =
                    audio_viz::sample_rhythm_levels_fast(eq_dt);
                self.latest_viz_snap.active_signal = active;
                self.latest_viz_snap.bass_energy = bass;
                self.latest_viz_snap.mid_energy = mid;
                self.latest_viz_snap.high_energy = high;
                self.latest_viz_snap.beat_pulse = beat;
                self.latest_viz_snap.spectrum_32 = spec32;
            } else {
                self.latest_viz_snap.active_signal = false;
                self.latest_viz_snap.beat_pulse = 0.0;
                self.latest_viz_snap.bass_energy = if is_playing_now && !self.settings.reduce_motion {
                    let p = (self.smtc.position_sec as f32) * 2.8;
                    0.22 + 0.14 * p.sin().abs()
                } else {
                    0.0
                };
            }

            if is_playing_now && !self.settings.reduce_motion {
                let s = &self.latest_viz_snap;
                let beat = s.beat_pulse * 0.24;
                let raw_5 = if (on_visualizer_page || use_live_icon_fft) && s.active_signal {
                    [
                        (s.spectrum_32[1] * 1.15 + beat).clamp(0.14, 1.0),
                        (s.spectrum_32[6] * 1.25 + beat * 0.8).clamp(0.18, 1.0),
                        (s.spectrum_32[12] * 1.32 + s.mid_energy * 0.35).clamp(0.20, 1.0),
                        (s.spectrum_32[19] * 1.32 + s.mid_energy * 0.30).clamp(0.18, 1.0),
                        (s.spectrum_32[26] * 1.35 + s.high_energy * 0.32).clamp(0.14, 1.0),
                    ]
                } else {
                    let p = (self.smtc.position_sec as f32) * 5.8;
                    [
                        0.24 + 0.32 * (p * 1.00 + 0.1).sin().abs(),
                        0.32 + 0.40 * (p * 1.32 + 1.1).sin().abs(),
                        0.36 + 0.48 * (p * 1.58 + 2.3).sin().abs(),
                        0.32 + 0.40 * (p * 1.84 + 3.4).sin().abs(),
                        0.22 + 0.34 * (p * 2.12 + 4.5).sin().abs(),
                    ]
                };
                let atk = (1.0 - (-24.0 * eq_dt).exp()).clamp(0.05, 1.0);
                let rel = (1.0 - (-11.0 * eq_dt).exp()).clamp(0.03, 1.0);
                for i in 0..5 {
                    let k = if raw_5[i] > self.eq_bars_smooth[i] { atk } else { rel };
                    self.eq_bars_smooth[i] += (raw_5[i] - self.eq_bars_smooth[i]) * k;
                }
            } else {
                let decay = (-12.0 * eq_dt).exp();
                for b in &mut self.eq_bars_smooth {
                    *b *= decay;
                    if *b < 0.008 {
                        *b = 0.0;
                    }
                }
            }

            if was_settled_home_candidate && sidebar_eq_visible {
                let eq_changed = (0..5).any(|i| (self.eq_bars_smooth[i] - prev_eq[i]).abs() > 0.004);
                if eq_changed {
                    if let Some(eq_r) = self.last_sidebar_eq_rect {
                        dirty_rects.push(eq_r);
                    }
                }
            }
        }

        if was_settled_home_candidate {
            if progress_changed || dirty_bottom_glass || self.has_active_mini_player_marquee() {
                dirty_rects.push(mini_pill.inset(-8.0, -8.0));
            }
            if dirty_top_glass {
                dirty_rects.push(RectF::new(
                    content_area.x,
                    0.0,
                    content_area.w,
                    TOP_BAR_GUARD_H + 6.0,
                ));
            }
        }

        if lyr_open_t > 0.004 {
            let pal = self
                .smtc
                .artwork_url
                .as_deref()
                .and_then(|u| r.get_artwork_palette(u));
            self.lyrics_view
                .sync_track_meta(&self.smtc.title, &self.smtc.artist);
            self.lyrics_view.step(
                self.current_lyrics.as_ref(),
                self.lyrics_loading,
                &self.current_lyrics_key,
                self.smtc.position_sec,
                is_playing_now,
                self.latest_viz_snap.bass_energy,
                pal,
                if win_w < Theme::COMPACT_WIDTH {
                    crate::lyrics_view::compact_lyrics_column(win_rect).h
                } else {
                    win_h - 84.0
                },
                raw_dt,
                self.settings.reduce_motion,
                self.settings.lyrics_latin_by_word,
            );
            self.lyrics_view.step_responsive_layout(
                win_w,
                raw_dt,
                self.settings.reduce_motion,
            );
            let idle_sec = self.last_mouse_move_at.elapsed().as_secs_f32();
            let effective_lyrics_immersive =
                self.settings.lyrics_immersive_mode || self.is_window_fullscreen;
            let ptr_in_win = self.mouse_pos.0 >= win_rect.x
                && self.mouse_pos.0 <= win_rect.right()
                && self.mouse_pos.1 >= win_rect.y
                && self.mouse_pos.1 <= win_rect.bottom();
            let reveal_fs_hud = self.is_window_fullscreen && ptr_in_win && idle_sec <= 2.4;
            self.lyrics_view.step_immersive_corners(
                win_rect,
                self.mouse_pos,
                idle_sec,
                effective_lyrics_immersive,
                self.context_menu.is_some() || reveal_fs_hud,
                dt,
                self.settings.reduce_motion,
            );
        }

        // Hide Listen Together completely on the Lyrics Overlay (matching Minimal Mode icon behavior!)
        self.lyrics_view.listen_together_pill = None;
        self.lyrics_view.is_fullscreen = self.is_window_fullscreen;
        self.lyrics_view.left_enlarged = self.settings.lyrics_left_enlarged;
        self.lyrics_view.center_axis = self.settings.lyrics_center_axis;
        self.lyrics_view.cjk_wave_shear = self.settings.lyrics_cjk_wave_shear;
        self.lyrics_view.latin_long_word_float = self.settings.lyrics_latin_long_word_float;
        self.lyrics_view.latin_letter_spacing = self.settings.lyrics_latin_letter_spacing;
        self.lyrics_view.lift_distance = self.settings.lyrics_lift_distance;
        self.lyrics_view.animator.lift_distance_scale = self.settings.lyrics_lift_distance.scale();

        // Fast path when Minimal Mode is active (compact sidebar-width square window: ONLY sidebar/list + bottom Now Playing bar!)
        if self.minimal_mode {
            self.unmount_lyrics_webview();
            self.settled_home_baseline_valid = false;
            r.release_lyrics_transition_surfaces();
            self.lyrics_view.release_gpu_caches(r);
            self.release_inactive_visualizer_resources(r, false);
            self.hit_regions.clear();
            self.live_ctx_anchor_this_frame = None;
            self.search_box_rect = RectF::default();
            self.sidebar_nav_rect = RectF::default();
            let min_plan = DirtyFramePlan::full();
            self.last_dirty_plan = min_plan.clone();
            if !r.begin_draw_dirty(Theme::sidebar_opaque(), &min_plan) {
                return;
            }
            self.draw_minimal_mode_window(r, win_rect);
            if self.context_menu.is_some()
                || (self.closing_context_menu.is_some()
                    && (self.context_menu_open_spring.value > 0.012
                        || self.context_menu_anim_t > 0.008))
            {
                self.draw_context_menu(r, win_rect);
            }
            if (self.update_modal.is_some()
                || (self.closing_update_modal.is_some()
                    && self.update_modal_open_spring.value > 0.012))
                && self.whats_new_modal.is_none()
            {
                self.draw_update_available_modal(r, win_rect);
            }
            if self.whats_new_modal.is_some()
                || (self.closing_whats_new_modal.is_some()
                    && self.whats_new_modal_open_spring.value > 0.012)
            {
                self.draw_whats_new_modal(r, win_rect);
            }
            if let Some((msg, is_err)) = self
                .banner_text
                .as_ref()
                .map(|(m, e, _)| (m.clone(), *e))
                .or_else(|| {
                    (self.banner_toast_spring.value > 0.012)
                        .then(|| self.closing_banner_toast.clone())
                        .flatten()
                })
            {
                self.draw_banner_toast(r, win_rect, &msg, is_err);
            }
            if self.artist_picker_modal.is_some()
                || (self.closing_artist_picker_modal.is_some()
                    && self.artist_picker_modal_open_spring.value > 0.012)
            {
                self.draw_artist_picker_modal(r, win_rect);
            }
            if self.close_prompt_open || self.close_prompt_open_spring.value > 0.012 {
                self.draw_close_prompt_modal(r, win_rect);
            }
            self.decay_unvisited_hover_alphas(dt);
            self.has_active_glass_motion = r.has_active_glass_motion();
            self.sync_window_transition_to_renderer(r);
            let sync_int = if live_resize_no_vsync {
                0
            } else {
                self.effective_frame_pacing().0
            };
            if sync_int == 0 {
                r.end_window_draw_and_present(
                    self.settings.window_corner_radius,
                    flush_window_edges,
                    0,
                );
                let render_ms = perf_frame_start.elapsed().as_secs_f32() * 1000.0;
                self.last_perf_frame_ms = render_ms;
                perf_policy::report_frame_render_ratio(render_ms, budget_ms);
            } else {
                let render_ms = perf_frame_start.elapsed().as_secs_f32() * 1000.0;
                self.last_perf_frame_ms = render_ms;
                perf_policy::report_frame_render_ratio(render_ms, budget_ms);
                r.end_window_draw_and_present(
                    self.settings.window_corner_radius,
                    flush_window_edges,
                    sync_int,
                );
            }
            return;
        }
        if lyr_open_t > 0.004
            && (self.lyrics_view.show_queue || self.lyrics_view.queue_panel_spring.value > 0.01)
        {
            self.sync_lyrics_queue_if_needed(false);
            if let Some(urls) = self
                .lyrics_view
                .take_visible_queue_thumb_urls_if_range_changed(win_h)
            {
                for u in urls {
                    if !r.has_artwork(&u, false) {
                        self.request_artwork_sized(r, &u, false, 160);
                    }
                }
            }
        }

        if !self.bili_video_stage.open && self.bili_video_stage.pending_release_tex {
            r.release_video_frame_texture("__bili_video_stage__");
            self.bili_video_stage.pending_release_tex = false;
        }

        // Fast path when Bilibili Video + Danmaku Stage overlay is active (skips painting
        // Home/Library/Lyrics underneath and renders crisp full-frame cinema stage + Danmaku!)
        if self.bili_video_stage.open {
            let _video_dark_guard = ScopedDarkTheme::enter();
            r.set_light_mode(false);
            self.settled_home_baseline_valid = false;
            r.release_lyrics_transition_surfaces();
            self.release_inactive_visualizer_resources(r, false);
            self.hover_alphas.clear();
            self.hover_backdrop_bands.clear();
            self.hit_regions.clear();
            let vid_plan = DirtyFramePlan::full();
            self.last_dirty_plan = vid_plan.clone();
            if !r.begin_draw_dirty(Theme::BG_PRIMARY, &vid_plan) {
                return;
            }
            self.live_ctx_anchor_this_frame = None;
            self.draw_bili_video_stage(r, win_rect);
            if self.comments_modal.open {
                self.draw_comments_modal(r, win_rect);
            }
            if let Some((msg, is_err)) = self
                .banner_text
                .as_ref()
                .map(|(m, e, _)| (m.clone(), *e))
                .or_else(|| {
                    (self.banner_toast_spring.value > 0.012)
                        .then(|| self.closing_banner_toast.clone())
                        .flatten()
                })
            {
                self.draw_banner_toast(r, win_rect, &msg, is_err);
            }
            if self.close_prompt_open || self.close_prompt_open_spring.value > 0.012 {
                self.draw_close_prompt_modal(r, win_rect);
            }
            self.has_active_glass_motion = r.has_active_glass_motion();
            self.sync_window_transition_to_renderer(r);
            let sync_int = if live_resize_no_vsync {
                0
            } else {
                self.effective_frame_pacing().0
            };
            r.end_window_draw_and_present(
                self.settings.window_corner_radius,
                flush_window_edges,
                sync_int,
            );
            let render_ms = perf_frame_start.elapsed().as_secs_f32() * 1000.0;
            self.last_perf_frame_ms = render_ms;
            perf_policy::report_frame_render_ratio(render_ms, budget_ms);
            return;
        }

        // Fast path when Lyrics view is fully expanded (`lyr_open_t >= 0.996`)
        // Lyrics Overlay stays intentionally dark & artwork-driven per Apple HIG `dark-mode.md`.
        if lyr_open_t >= 0.996 {
            let _lyrics_dark_guard = ScopedDarkTheme::enter();
            r.set_light_mode(false);
            self.settled_home_baseline_valid = false;
            r.release_lyrics_transition_surfaces();
            self.release_inactive_visualizer_resources(r, false);
            self.hover_alphas.clear();
            self.hover_backdrop_bands.clear();
            self.hit_regions.clear();
            let art_key = self.smtc.artwork_url.clone();
            // P0-1/P0-2: Unified full-frame Present on expanded Lyrics (zero PushAxisAlignedClip /
            // offscreen SetTarget mismatch and zero 30 Hz control stall, while retaining 30 Hz aurora
            // mesh cache + unsung depth-blur bitmap cache + 16 ms active glow cache).
            let lyr_plan = DirtyFramePlan::full();
            self.last_dirty_plan = lyr_plan.clone();
            if !r.begin_draw_dirty(Theme::BG_PRIMARY, &lyr_plan) {
                return;
            }
            self.live_ctx_anchor_this_frame = None;
            let lyr_key = self.current_lyrics_key.clone();
            let backdrop_off = !self.surface_style().uses_live_backdrop();
            self.draw_lyrics_overlay_surface(
                r,
                win_rect,
                art_key.as_deref(),
                &lyr_key,
                backdrop_off,
                1.0,
                lyrics_motion_frame.as_ref(),
            );
            self.draw_bili_video_lyrics_pill(r, win_rect, 1.0, backdrop_off);
            if self.context_menu.is_some()
                || (self.closing_context_menu.is_some()
                    && (self.context_menu_open_spring.value > 0.012
                        || self.context_menu_anim_t > 0.008))
            {
                let snap_ctx = !backdrop_off && !self.effective_lyrics_view_engine().is_builtin();
                if snap_ctx {
                    r.begin_glass_backdrop_snapshot_strips(false, win_rect.h, 0.0);
                }
                self.draw_context_menu(r, win_rect);
                if snap_ctx {
                    r.end_glass_backdrop_snapshot();
                }
            }
            if self.listen_together.modal_open || self.lt_modal_open_spring.value > 0.012 {
                self.draw_listen_together_modal(r, win_rect);
            }
            if self.comments_modal.open {
                self.draw_comments_modal(r, win_rect);
            }
            if (self.update_modal.is_some()
                || (self.closing_update_modal.is_some()
                    && self.update_modal_open_spring.value > 0.012))
                && self.whats_new_modal.is_none()
            {
                self.draw_update_available_modal(r, win_rect);
            }
            if self.whats_new_modal.is_some()
                || (self.closing_whats_new_modal.is_some()
                    && self.whats_new_modal_open_spring.value > 0.012)
            {
                self.draw_whats_new_modal(r, win_rect);
            }
            if let Some((msg, is_err)) = self
                .banner_text
                .as_ref()
                .map(|(m, e, _)| (m.clone(), *e))
                .or_else(|| {
                    (self.banner_toast_spring.value > 0.012)
                        .then(|| self.closing_banner_toast.clone())
                        .flatten()
                })
            {
                self.draw_banner_toast(r, win_rect, &msg, is_err);
            }
            if self.artist_picker_modal.is_some()
                || (self.closing_artist_picker_modal.is_some()
                    && self.artist_picker_modal_open_spring.value > 0.012)
            {
                self.draw_artist_picker_modal(r, win_rect);
            }
            if self.close_prompt_open || self.close_prompt_open_spring.value > 0.012 {
                self.draw_close_prompt_modal(r, win_rect);
            }
            self.has_active_glass_motion = r.has_active_glass_motion();
            self.sync_window_transition_to_renderer(r);
            let sync_int = if live_resize_no_vsync {
                0
            } else {
                self.effective_frame_pacing().0
            };
            if sync_int == 0 {
                r.end_window_draw_and_present(
                    self.settings.window_corner_radius,
                    flush_window_edges,
                    0,
                );
                let render_ms = perf_frame_start.elapsed().as_secs_f32() * 1000.0;
                self.last_perf_frame_ms = render_ms;
                perf_policy::report_frame_render_ratio(render_ms, budget_ms);
            } else {
                let render_ms = perf_frame_start.elapsed().as_secs_f32() * 1000.0;
                self.last_perf_frame_ms = render_ms;
                perf_policy::report_frame_render_ratio(render_ms, budget_ms);
                r.end_window_draw_and_present(
                    self.settings.window_corner_radius,
                    flush_window_edges,
                    sync_int,
                );
            }
            return;
        }

        if !self.show_lyrics_overlay && self.lyrics_webview_host.is_mounted() {
            self.unmount_lyrics_webview();
        }
        if !self.show_lyrics_overlay && lyr_open_t <= 0.004 {
            r.release_lyrics_transition_surfaces();
            self.lyrics_view.release_gpu_caches(r);
            self.lyrics_canvas_host.release_gpu_resources();
        }
        self.release_inactive_visualizer_resources(r, on_visualizer_page);
        // Audio Visualizer stays intentionally dark & artwork-driven per Apple HIG `dark-mode.md`.
        let _viz_dark_guard = if on_visualizer_page {
            r.set_light_mode(false);
            Some(ScopedDarkTheme::enter())
        } else {
            None
        };
        let frame_clear_bg = if on_visualizer_page {
            Theme::BG_PRIMARY
        } else if self.route == PageRoute::Settings {
            Theme::settings_canvas_bg()
        } else {
            Theme::bg_primary()
        };
        let dirty_plan = if was_settled_home_candidate {
            DirtyFramePlan {
                dirty_rects_dip: dirty_rects,
                force_full: false,
            }
        } else {
            DirtyFramePlan::full()
        };
        self.last_dirty_plan = dirty_plan.clone();
        if !r.begin_draw_dirty(frame_clear_bg, &dirty_plan) {
            self.sync_window_transition_to_renderer(r);
            self.last_rendered_motion_seq = cur_global_motion_seq;
            return;
        }
        self.hit_regions.clear();
        self.live_ctx_anchor_this_frame = None;
        self.has_settling_motion_fade = false;

        // Pre-bakeAdded/Removed playlist diff rows into offscreen GPU bitmaps at clip/layer depth == 0!
        let mut diff_finished = false;
        if let Some(mut diff) = self.playlist_diff_anim.take() {
            let elapsed = diff.started_at.elapsed().as_secs_f32();
            if elapsed >= diff.duration_sec
                || !matches!(
                    self.route,
                    PageRoute::ContainerDetail { ref id, .. } if id == &diff.container_id
                )
            {
                diff_finished = true;
            } else {
                let sb_open_t = self.sidebar_open_spring.value.clamp(0.0, 1.0);
                let sb_layout_w = if is_narrow {
                    0.0
                } else {
                    Theme::SIDEBAR_WIDTH * sb_open_t
                };
                let area_w = (win_w - sb_layout_w).max(200.0);
                let inner_w = (area_w - 64.0).max(200.0);
                let ease_trans = 1.0 - (1.0 - self.route_trans.clamp(0.0, 1.0)).powi(4);
                let trans_dy = if self.settings.reduce_motion {
                    0.0
                } else {
                    (1.0 - ease_trans) * 18.0 * self.route_trans_dir
                };
                let art_sz = 228.0f32.min(inner_w * 0.34).max(164.0);
                let rows_y0 = (62.0 - self.scroll_y + trans_dy) + art_sz + 28.0;
                let row_h = Theme::TRACK_ROW_HEIGHT;
                let row_w = inner_w + 16.0;
                diff.bake_slots.clear();
                let mut next_slot = 0usize;
                for (e_idx, ent) in diff.entries.iter().enumerate() {
                    if next_slot >= 24 {
                        break;
                    }
                    let (tr_opt, ry, disp_num): (Option<&AgentTrackInput>, f32, usize) =
                        match ent.kind {
                            PlaylistDiffKind::Removed { old_idx } => (
                                diff.old_tracks.get(old_idx),
                                rows_y0 + (old_idx as f32) * row_h,
                                old_idx + 1,
                            ),
                            PlaylistDiffKind::Added { new_idx } => (
                                diff.new_tracks.get(new_idx),
                                rows_y0 + (new_idx as f32) * row_h,
                                new_idx + 1,
                            ),
                            PlaylistDiffKind::KeptOrMoved { .. } => continue,
                        };
                    if ry + row_h < -32.0 || ry > win_h + 32.0 {
                        continue;
                    }
                    if let Some(tr) = tr_opt {
                        if let Some(ref u) = tr.artwork_url {
                            self.request_artwork_sized(r, u, false, 160);
                        }
                        if let Some(pad) = r.begin_row_fx_bake(next_slot, row_w, row_h) {
                            Self::render_track_row_visuals(
                                r,
                                pad + 8.0,
                                pad,
                                inner_w,
                                disp_num,
                                tr,
                                false,
                                false,
                                false,
                                0.0,
                                [0.0; 5],
                                false,
                                false,
                                false,
                                0.0,
                                0.0,
                                false,
                                (0.0, 0.0),
                                true,
                            );
                            r.end_row_fx_bake();
                            diff.bake_slots.insert(e_idx, next_slot);
                            next_slot += 1;
                        }
                    }
                }
                self.playlist_diff_anim = Some(diff);
            }
        }
        if diff_finished {
            r.release_row_fx_surfaces();
        }

        // Smoothly animated sidebar width (`0.0 .. Theme::SIDEBAR_WIDTH`) + floating drawer on narrow windows!
        if sb_open_t <= 0.003 {
            self.sidebar_nav_rect = RectF::default();
        }

        // 1. LAYER 1: Content Layer rendered strictly 1:1 into the swapchain backbuffer.
        // Whole-window Maximize / Restore / Minimize / Restore-from-Minimize transitions run
        // purely on the DirectComposition visual (zero double-scale, zero per-frame ResizeBuffers).
        // Resolve album backdrop palette early so full-window backdrop spans `0..win_w` seamlessly!
        self.update_album_bg_expand_palette(r);

        let immersive_viz_active = on_visualizer_page
            && !self.show_lyrics_overlay
            && (!self.viz_state.style.is_instrument() || viz_fullscreen);
        if immersive_viz_active {
            let idle_sec = self
                .last_mouse_move_at
                .elapsed()
                .as_secs_f32()
                .min(self.last_user_interaction_at.elapsed().as_secs_f32());
            let force_hud = self.mouse_down
                || self.context_menu.is_some()
                || self.show_queue_popover
                || self.show_more_popover
                || self.show_output_device_popover;
            let target_a = eval_visualizer_hud_target(
                win_h,
                self.mouse_pos,
                idle_sec,
                viz_fullscreen,
                !is_narrow && sb_open_t > 0.003,
                self.settings.reduce_motion,
                force_hud,
            );
            if self.settings.reduce_motion {
                self.immersive_viz_hud_alpha = target_a;
            } else {
                let rate = if target_a > self.immersive_viz_hud_alpha {
                    14.0
                } else {
                    3.2
                };
                let k = (1.0 - (-rate * dt).exp()).clamp(0.02, 1.0);
                self.immersive_viz_hud_alpha += (target_a - self.immersive_viz_hud_alpha) * k;
                if (target_a - self.immersive_viz_hud_alpha).abs() < 0.004 {
                    self.immersive_viz_hud_alpha = target_a;
                }
            }
        } else {
            self.immersive_viz_hud_alpha = 1.0;
        }

        // Render full-window custom background ONCE at Z=0 (`0..win_w × 0..win_h`) BEFORE main
        // content and sidebar so toggling or animating the sidebar NEVER shifts or re-crops the
        // background (matching AudioLink's full-window stage!).
        let mut pre_drew_custom_bg = false;
        if !on_visualizer_page && custom_bg_cfg.is_active() {
            pre_drew_custom_bg =
                r.draw_custom_background(win_rect, &custom_bg_cfg, self.settings.reduce_motion);
        }

        // Pre-compute docked sidebar geometry & whether its base backdrop sits at Z=0.
        // Only pre-fill at Z=0 during `album_bg_expand` (when no custom background is active) so
        // the full-window expanding/retracting album-color sheet sweeps uninterrupted across
        // `0..win_w`. In normal docked views, skip the Z=0 pre-fill so `draw_ipad_sidebar` renders
        // frosted glass + live right-content ambient reflection (or translucent custom-bg frost)
        // AFTER `draw_main_content_layer`!
        let docked_sb_visible = !is_narrow && !viz_fullscreen && sb_open_t > 0.003;
        self.last_sb_right_x = if docked_sb_visible {
            sb_layout_w
        } else {
            0.0
        };
        let docked_sb_x = -(1.0 - sb_open_t) * Theme::SIDEBAR_WIDTH;
        let docked_sb_rect = RectF::new(docked_sb_x, 0.0, Theme::SIDEBAR_WIDTH, win_h);
        let docked_sb_alpha = (sb_open_t * 1.28).clamp(0.0, 1.0);
        let docked_sb_backdrop_at_z0 = docked_sb_visible
            && !immersive_viz_active
            && !pre_drew_custom_bg
            && self.album_bg_expand.is_some()
            && !(docked_sb_alpha < 0.995 && r.width_px < 1920);

        if !pre_drew_custom_bg
            && self.route == PageRoute::Settings
            && self.album_bg_expand.is_some()
        {
            r.fill_rect(content_area, Theme::settings_canvas_bg());
        }

        if docked_sb_backdrop_at_z0 {
            self.draw_docked_sidebar_backdrop_surface(r, docked_sb_rect);
        }

        // Full-window Album Open / Settled / Closing Color Transition Backdrop (spans ENTIRE
        // `win_rect` 0..win_w): ALWAYS renders strictly at the bottom backdrop Z-layer BEFORE
        // `draw_main_content_layer`, BEFORE all artwork, cards, text, sidebar items, scrollbars,
        // top bar buttons, and the bottom floating mini player!
        if let Some(ref ab) = self.album_bg_expand {
            let expand_t = self.album_bg_expand_spring.value.clamp(0.0, 1.0);
            if !ab.is_closing && matches!(self.route, PageRoute::ContainerDetail { .. }) {
                let backdrop_alpha = if pre_drew_custom_bg { 0.88 } else { 1.0 };
                // When entering Detail B from an in-page card inside Detail A (e.g. Artist -> Album
                // or Album -> Recommended Album), keep Detail A's themed backdrop underneath while
                // Detail B's new color expands outward from behind the clicked card (zero black flash).
                if expand_t < 0.996 {
                    if let Some(underlay_pal) = ab.underlay_palette {
                        r.draw_album_expand_color_backdrop(
                            win_rect,
                            win_rect,
                            1.0,
                            underlay_pal,
                            backdrop_alpha,
                        );
                    }
                }
                if expand_t > 0.004 {
                    r.draw_album_expand_color_backdrop(
                        win_rect,
                        ab.origin_rect,
                        expand_t,
                        ab.palette,
                        backdrop_alpha,
                    );
                }
            } else if ab.is_closing && !on_visualizer_page && expand_t > 0.008 {
                let base_retract_a = if pre_drew_custom_bg { 0.84 } else { 0.92 };
                let retract_alpha = smoothstep(0.0, 0.35, expand_t) * base_retract_a;
                r.draw_album_expand_color_backdrop(
                    win_rect,
                    ab.origin_rect,
                    expand_t,
                    ab.palette,
                    retract_alpha,
                );
            }
        }

        if compact && !on_visualizer_page {
            self.draw_compact_content(r, win_rect);
        } else {
            self.draw_main_content_layer(r, content_area, win_rect, pre_drew_custom_bg);
        }
        let top_clip = if self.route == PageRoute::Settings {
            self.settings_nav.top_guard_bottom()
        } else {
            TOP_BAR_GUARD_H
        };
        clip_hit_regions_below_topbar(&mut self.hit_regions, top_clip);
        if !compact {
            self.draw_alpha_index_overlay(r, content_area);
            self.draw_page_scrollbar_overlay(r, content_area);
        }

        // Immediately sync URL-keyed viewport motion slots & scroll-active prefetch window right after drawing Home!
        // - Already-cached MP4s & warm-paused slots activate IMMEDIATELY (0ms debounce) even while fast scrolling!
        // - Uncached network HLS cards use a brief ~80ms settle debounce for active decode while STILL prefetching immediately!
        if motion_on
            && self.is_window_focused
            && !self.show_lyrics_overlay
            && self.route == PageRoute::Home
        {
            let scrolling_fast = self.scroll_vel_y.abs() > 25.0
                || (self.scroll_y - self.scroll_target_y).abs() > 2.5;
            if scrolling_fast {
                self.last_home_scroll_at = Instant::now();
            }
            let uncached_settled = !scrolling_fast
                && self.last_home_scroll_at.elapsed() >= std::time::Duration::from_millis(80);
            if uncached_settled {
                self.motion_art
                    .sync_visible_urls_with_targets(&self.visible_home_motion_targets);
                self.motion_art
                    .sync_prefetch_urls(&self.prefetch_home_motion_targets);
            } else {
                let mut immediate_visible: Vec<(String, u32)> =
                    Vec::with_capacity(self.visible_home_motion_targets.len());
                let mut active_prefetch: Vec<(String, u32)> = Vec::with_capacity(
                    self.visible_home_motion_targets.len()
                        + self.prefetch_home_motion_targets.len(),
                );
                for (u, target_px) in &self.visible_home_motion_targets {
                    if self.motion_art.is_url_cached_ready_nonblocking(u)
                        || self.motion_art.latest_frame_for_url(u).is_some()
                    {
                        immediate_visible.push((u.clone(), *target_px));
                    } else {
                        active_prefetch.push((u.clone(), *target_px));
                    }
                }
                for (u, target_px) in &self.prefetch_home_motion_targets {
                    if !active_prefetch.iter().any(|(x, _)| x == u) {
                        active_prefetch.push((u.clone(), *target_px));
                    }
                }
                self.motion_art
                    .sync_visible_urls_with_targets(&immediate_visible);
                self.motion_art.sync_prefetch_urls(&active_prefetch);
            }
        }

        // Top-Bar Placeholder Scrim (fades in smoothly when cursor hovers into top bar while browsing!)
        if tb_guard_a > 0.006 {
            let guard_rect = RectF::new(content_area.x, 0.0, content_area.w, TOP_BAR_GUARD_H);
            let bg_a = if self.glass_off() { 0.90 } else { 0.72 };
            let guard_base = if Theme::is_light() {
                Color::rgb(255, 255, 255)
            } else {
                Color::rgb(16, 16, 21)
            };
            r.fill_rect(guard_rect, guard_base.with_alpha(bg_a * tb_guard_a));
            let sep = Theme::separator();
            r.draw_line(
                content_area.x,
                TOP_BAR_GUARD_H - 0.5,
                content_area.right(),
                TOP_BAR_GUARD_H - 0.5,
                sep.with_alpha(sep.a * tb_guard_a),
                1.0,
            );
            let (_, tb_top_y, tb_btn_h) = self.concentric_top_bar_metrics();
            let grip = RectF::new(
                content_area.center_x() - 28.0,
                tb_top_y + (tb_btn_h - 4.0) * 0.5,
                56.0,
                4.0,
            );
            r.fill_rounded_rect(grip, 2.0, Theme::ink(0.28 * tb_guard_a));
        }

        // 2. LAYER 2: Docked Sidebar (wide windows), Reverse Flying Cover, Unified Top Bar, Floating MiniPlayer
        if docked_sb_visible {
            if immersive_viz_active {
                let hud_a = self.immersive_viz_hud_alpha.clamp(0.0, 1.0);
                let sb_a = (docked_sb_alpha * hud_a).clamp(0.0, 1.0);
                if hud_a > 0.02 && sb_a > 0.02 {
                    let sb_hit_start = self.hit_regions.len();
                    r.fill_rect(docked_sb_rect, Color::rgba(8, 9, 14, 0.42 * sb_a));
                    let pushed_sb = if sb_a < 0.995 {
                        r.push_opacity_layer(RectF::new(0.0, 0.0, sb_layout_w + 4.0, win_h), sb_a)
                    } else {
                        false
                    };
                    self.drawing_sidebar = true;
                    self.draw_ipad_sidebar(
                        r,
                        docked_sb_rect,
                        false,
                        SidebarBackdropMode::SkipBackdrop,
                    );
                    self.drawing_sidebar = false;
                    if pushed_sb {
                        r.pop_layer();
                    }
                    if hud_a <= 0.20 {
                        self.hit_regions.truncate(sb_hit_start);
                    }
                }
            } else {
                let pushed_sb = if docked_sb_alpha < 0.995 && r.width_px < 1920 {
                    r.push_opacity_layer(RectF::new(0.0, 0.0, sb_layout_w + 4.0, win_h), docked_sb_alpha)
                } else {
                    false
                };
                let sb_backdrop_mode = if docked_sb_backdrop_at_z0 {
                    if surface_style.uses_live_backdrop() {
                        SidebarBackdropMode::AlbumExpandOverlay
                    } else {
                        SidebarBackdropMode::SkipBackdrop
                    }
                } else if pre_drew_custom_bg {
                    SidebarBackdropMode::CustomBgOverlay {
                        is_solid: custom_bg_cfg.mode == CustomBgMode::SolidColor,
                    }
                } else {
                    SidebarBackdropMode::Standard
                };
                self.drawing_sidebar = true;
                self.draw_ipad_sidebar(r, docked_sb_rect, !pushed_sb, sb_backdrop_mode);
                self.drawing_sidebar = false;
                if pushed_sb {
                    r.pop_layer();
                }
            }
        }

        // Reverse Cover Return Animation (`detail hero -> origin card`) rendered cleanly above the
        // retracting full-window album backdrop & sidebar edge, below floating Top Bar & MiniPlayer!
        self.draw_cover_return_overlay(r);

        let nav_sb_t = if viz_fullscreen {
            1.0
        } else if is_narrow {
            0.0
        } else {
            sb_open_t
        };
        let need_live_backdrop = surface_style.uses_live_backdrop();
        let chrome_hud_alpha = if viz_fullscreen {
            self.immersive_viz_hud_alpha.clamp(0.0, 1.0)
        } else {
            1.0
        };
        if chrome_hud_alpha > 0.02 {
            if need_live_backdrop {
                let has_hero_launch = self.cover_launch_anim.is_some()
                    && matches!(self.route, PageRoute::ContainerDetail { .. });
                let trans_t = self.route_trans.clamp(0.0, 1.0);
                let ease = 1.0 - (1.0 - trans_t).powi(4);
                let trans_dy = if self.settings.reduce_motion || has_hero_launch {
                    0.0
                } else {
                    (1.0 - ease) * 18.0 * self.route_trans_dir
                };
                let (tb_inset, tb_top_y, tb_btn_h) = self.concentric_top_bar_metrics();
                let grip_overlaps_btn = if tb_guard_a > 0.006 {
                    let reopen_t = if is_narrow {
                        1.0
                    } else {
                        (1.0 - sb_open_t).clamp(0.0, 1.0)
                    };
                    let back_btn_right = content_area.x
                        + tb_inset
                        + tb_btn_h
                        + if reopen_t > 0.01 {
                            (tb_btn_h + 8.0) * reopen_t
                        } else {
                            0.0
                        };
                    let more_x = content_area.right()
                        - tb_inset
                        - tb_btn_h
                        - (8.0 + tb_btn_h) * 2.0
                        - (14.0 + tb_btn_h);
                    let min_mode_x = more_x - 8.0 - tb_btn_h;
                    let after_fs_x = if self.route == PageRoute::Visualizer {
                        min_mode_x - 8.0 - tb_btn_h
                    } else {
                        min_mode_x
                    };
                    let leftmost_right_x = if self.build_listen_together_pill_info().is_some() {
                        after_fs_x - (8.0 + tb_btn_h) * 2.0
                    } else {
                        after_fs_x
                    };
                    let grip_x0 = content_area.center_x() - 28.0;
                    let grip_x1 = content_area.center_x() + 28.0;
                    let blur_pad = 20.0;
                    back_btn_right + blur_pad >= grip_x0 || leftmost_right_x - blur_pad <= grip_x1
                } else {
                    false
                };
                let top_bar_solid_bg = if !self.show_lyrics_overlay
                    && !is_narrow
                    && !grip_overlaps_btn
                    && !custom_bg_active_now
                    && self.album_bg_expand.is_none()
                    && self.route != PageRoute::Visualizer
                    && self.route != PageRoute::Settings
                    && !self.is_any_cover_flow_active()
                    && self.scroll_y <= 2.0
                    && trans_dy.abs() < 0.5
                    && self.cover_launch_anim.is_none()
                    && self.cover_return_anim.is_none()
                    && self.sidebar_open_spring.is_settled_norm()
                {
                    if tb_guard_a > 0.006 {
                        let guard_rgb = if Theme::is_light() {
                            Color::rgb(255, 255, 255)
                        } else {
                            Color::rgb(16, 16, 21)
                        };
                        Some(Theme::bg_primary().lerp(
                            guard_rgb,
                            (0.72 * tb_guard_a).clamp(0.0, 1.0),
                        ))
                    } else {
                        Some(Theme::bg_primary())
                    }
                } else {
                    None
                };
                let dirty_mask = self.compute_backdrop_dirty_mask(
                    r,
                    sb_layout_w,
                    tb_guard_a,
                    trans_dy,
                    false,
                    lyr_open_t,
                    top_bar_solid_bg.is_some(),
                );
                {
                    let pill_w = (content_area.w - 48.0).clamp(380.0, Theme::MINI_PLAYER_MAX_WIDTH);
                    let pill_x = content_area.center_x() - pill_w * 0.5;
                    let top_spans = [
                        (
                            content_area.x + (tb_inset - 4.0).max(0.0),
                            content_area.x + tb_inset + tb_btn_h * 2.0 + 18.0,
                        ),
                        (
                            content_area.right() - 420.0,
                            content_area.right() - (tb_inset - 4.0).max(0.0),
                        ),
                    ];
                    r.set_glass_snapshot_x_rois(
                        top_spans,
                        2u8,
                        Some((pill_x - 4.0, pill_x + pill_w + 4.0)),
                    );
                }
                let top_strip_dip = (tb_top_y + tb_btn_h + 10.0).max(54.0);
                r.begin_glass_backdrop_snapshot_strips_ex(
                    false,
                    top_strip_dip,
                    if compact { 154.0 } else { 82.0 },
                    top_bar_solid_bg,
                    dirty_mask,
                );
            } else {
                self.backdrop_fp.valid = false;
            }
            let pushed_chrome_hud = if chrome_hud_alpha < 0.995 {
                r.push_opacity_layer(content_area, chrome_hud_alpha)
            } else {
                false
            };
            let hit_len_before_chrome = self.hit_regions.len();
            self.draw_top_floating_nav(r, content_area, nav_sb_t);
            if compact && !viz_fullscreen {
                self.draw_compact_dock(r, win_rect);
            } else {
                self.draw_floating_mini_player(r, content_area);
            }
            // Gate invisible/nearly-hidden floating chrome hit regions in fullscreen Visualizer!
            if chrome_hud_alpha <= 0.20 {
                self.hit_regions.truncate(hit_len_before_chrome);
            }
            if pushed_chrome_hud {
                r.pop_layer();
            }
            if need_live_backdrop {
                r.end_glass_backdrop_snapshot();
            }
        } else {
            self.backdrop_fp.valid = false;
        }

        // Narrow-window floating sidebar drawer + click-to-dismiss scrim
        if is_narrow && !viz_fullscreen && sb_open_t > 0.003 {
            r.fill_rect(win_rect, Theme::scrim(0.45 * sb_open_t));
            self.hit_regions.push(HitRegion {
                rect: win_rect,
                action: UiAction::CloseNarrowSidebarOverlay,
            });
            let sb_x = -(1.0 - sb_open_t) * Theme::SIDEBAR_WIDTH;
            let sb_rect = RectF::new(sb_x, 0.0, Theme::SIDEBAR_WIDTH, win_h);
            self.drawing_sidebar = true;
            self.draw_ipad_sidebar(r, sb_rect, true, SidebarBackdropMode::Standard);
            self.drawing_sidebar = false;
        }

        if self.show_queue_popover || self.queue_popover_open_spring.value > 0.012 {
            self.draw_queue_popover(r, content_area);
        }
        self.draw_plugin_status_pills(r, content_area);
        if self.show_more_popover
            || self.more_popover_open_spring.value > 0.012
            || self.more_popover_anim_t > 0.008
        {
            self.draw_more_popover(r, content_area);
        }
        if (self.show_output_device_popover || self.output_device_popover_open_spring.value > 0.012)
            && self.route == PageRoute::Settings
        {
            self.draw_output_device_popover(r, win_rect);
        }
        if (self.local_more_menu_open || self.local_anim.more_popover_t > 0.012)
            && self.route == PageRoute::LocalMusic
        {
            self.draw_local_more_menu_popover(r, win_rect);
        } else {
            self.local_more_menu_rect = RectF::default();
        }
        if self.local_batch.active
            && self.local_batch.playlist_menu_open
            && self.route == PageRoute::LocalMusic
        {
            self.draw_local_batch_playlist_popover(r, win_rect);
        } else {
            self.local_batch.playlist_menu_rect = RectF::default();
        }
        if self.context_menu.is_some()
            || (self.closing_context_menu.is_some()
                && (self.context_menu_open_spring.value > 0.012
                    || self.context_menu_anim_t > 0.008))
        {
            self.draw_context_menu(r, win_rect);
        }
        if self.local_folder_modal.is_some() {
            self.draw_local_folder_picker_modal(r, win_rect);
        }
        if self.transfer_modal.is_some()
            || (self.closing_transfer_modal.is_some()
                && self.transfer_modal_open_spring.value > 0.012)
        {
            self.draw_playlist_transfer_modal(r, win_rect);
        }
        if self.listen_together.modal_open || self.lt_modal_open_spring.value > 0.012 {
            self.draw_listen_together_modal(r, win_rect);
        }
        if (self.update_modal.is_some()
            || (self.closing_update_modal.is_some() && self.update_modal_open_spring.value > 0.012))
            && self.whats_new_modal.is_none()
        {
            self.draw_update_available_modal(r, win_rect);
        }
        if self.whats_new_modal.is_some()
            || (self.closing_whats_new_modal.is_some()
                && self.whats_new_modal_open_spring.value > 0.012)
        {
            self.draw_whats_new_modal(r, win_rect);
        }
        if let Some((msg, is_err)) = self
            .banner_text
            .as_ref()
            .map(|(m, e, _)| (m.clone(), *e))
            .or_else(|| {
                (self.banner_toast_spring.value > 0.012)
                    .then(|| self.closing_banner_toast.clone())
                    .flatten()
            })
        {
            self.draw_banner_toast(r, content_area, &msg, is_err);
        }

        // Decay any hover entries whose items scrolled offscreen so `hover_alphas` reaches empty!
        self.decay_unvisited_hover_alphas(dt);

        // Smooth dual-blur + unified opacity fade Lyrics sheet expand / collapse (`0.004 < lyr_open_t < 0.996`)!
        // Background UI smoothly blurs into frosted bokeh while the entire Lyrics sheet fades & de-blurs as one surface!
        if lyr_open_t > 0.004 {
            let ease_t = lyr_open_t.clamp(0.0, 1.0);
            let ease_alpha = ease_t * ease_t * (3.0 - 2.0 * ease_t);
            let bg_blur_sigma = if self.settings.reduce_motion {
                0.0
            } else {
                ease_alpha * 18.0
            };
            let fg_blur_sigma = if self.settings.reduce_motion {
                0.0
            } else {
                (1.0 - ease_alpha).powf(1.35) * 14.0
            };
            let slide_y = if self.settings.reduce_motion {
                0.0
            } else {
                (1.0 - ease_t) * win_h * 0.055
            };
            let trans_scale = if self.settings.reduce_motion {
                1.0
            } else {
                0.965 + 0.035 * ease_alpha
            };
            let art_key = self.smtc.artwork_url.clone();
            let lyr_key = self.current_lyrics_key.clone();
            let glass_off = !self.surface_style().uses_live_backdrop();

            if bg_blur_sigma > 0.25 {
                r.blur_current_backbuffer_in_place(bg_blur_sigma);
            }
            {
                let _lyr_trans_dark = ScopedDarkTheme::enter();
                let prev_r_light = r.is_light_mode();
                r.set_light_mode(false);
                if r.begin_lyrics_transition_sheet() {
                    self.draw_lyrics_overlay_surface(
                        r,
                        win_rect,
                        art_key.as_deref(),
                        &lyr_key,
                        glass_off,
                        1.0,
                        lyrics_motion_frame.as_ref(),
                    );
                    r.end_and_composite_lyrics_transition_sheet(
                        ease_alpha,
                        fg_blur_sigma,
                        slide_y,
                        trans_scale,
                        self.settings.window_corner_radius,
                        flush_window_edges,
                    );
                } else {
                    let lyr_rect = RectF::new(0.0, slide_y, win_w, win_h);
                    self.draw_lyrics_overlay_surface(
                        r,
                        lyr_rect,
                        art_key.as_deref(),
                        &lyr_key,
                        glass_off,
                        ease_alpha,
                        lyrics_motion_frame.as_ref(),
                    );
                }
                r.set_light_mode(prev_r_light);
            }
        }

        if self.artist_picker_modal.is_some()
            || (self.closing_artist_picker_modal.is_some()
                && self.artist_picker_modal_open_spring.value > 0.012)
        {
            self.draw_artist_picker_modal(r, win_rect);
        }
        if self.comments_modal.open {
            self.draw_comments_modal(r, win_rect);
        }
        if self.close_prompt_open || self.close_prompt_open_spring.value > 0.012 {
            self.draw_close_prompt_modal(r, win_rect);
        }
        self.maybe_dispatch_hover_detail_prefetch();
        self.maybe_flush_viewport_local_covers();

        // Never combine Present(1..=4, 0) VBlank block with explicit hr_timer wait!
        self.has_active_glass_motion = r.has_active_glass_motion();
        self.sync_window_transition_to_renderer(r);
        let sync_int = if live_resize_no_vsync {
            0
        } else {
            self.effective_frame_pacing().0
        };
        let stats_before_present = r.frame_stats();
        if sync_int == 0 {
            r.end_window_draw_and_present(
                self.settings.window_corner_radius,
                flush_window_edges,
                0,
            );
            let render_ms = perf_frame_start.elapsed().as_secs_f32() * 1000.0;
            self.last_perf_frame_ms = render_ms;
            perf_policy::report_frame_render_ratio(render_ms, budget_ms);
        } else {
            let render_ms = perf_frame_start.elapsed().as_secs_f32() * 1000.0;
            self.last_perf_frame_ms = render_ms;
            perf_policy::report_frame_render_ratio(render_ms, budget_ms);
            r.end_window_draw_and_present(
                self.settings.window_corner_radius,
                flush_window_edges,
                sync_int,
            );
        }
        let stats_after_present = r.frame_stats();

        // Update R4 cadence telemetry & settled-Home baseline tracking using exact drawn frame seqs
        // (avoids missing a new frame decoded by the background worker during Present!)
        self.last_rendered_motion_seq = cur_global_motion_seq;
        self.last_progress_pixel_bucket = prog_px_bucket;
        self.last_progress_sec_bucket = prog_sec_bucket;
        if self.route == PageRoute::Home && lyr_open_t <= 0.004 {
            self.last_card_motion_seqs.clear();
            for (u, _) in &self.rendered_home_motion_cards {
                let seq = self.drawn_home_motion_seqs.get(u).copied().unwrap_or(0);
                self.last_card_motion_seqs.insert(u.clone(), seq);
            }
            let presented_dirty =
                stats_after_present.present1_dirty_frames > stats_before_present.present1_dirty_frames;
            if presented_dirty {
                self.cadence_stats.home_dirty_rect_frames += 1;
            } else {
                self.cadence_stats.home_full_redraw_count += 1;
            }
            if motion_changed {
                self.cadence_stats.home_video_frame_present_count += 1;
            } else if is_playing_now && was_settled_home_candidate {
                self.cadence_stats.home_non_video_playing_redraws += 1;
            }
            self.last_home_scene_fp = self.compute_home_settled_scene_fp(r, sb_layout_w, tb_guard_a);
            self.settled_home_baseline_valid = !self.has_active_ui_motion_excluding_motion_fade()
                && !r.has_active_artwork_fade()
                && !self.window_transition.is_active()
                && !self.window_transition.is_holding_minimized_visual()
                && self.win_max_trans >= 0.998
                && self.cover_launch_anim.is_none()
                && self.cover_return_anim.is_none()
                && self.album_bg_expand.is_none()
                && !has_overlay_popup
                && !eq_in_home_content;
        } else {
            self.settled_home_baseline_valid = false;
        }
    }

    /// Synchronizes the unified [`WindowTransitionState`] onto the DirectComposition root visual
    /// (called across Main, Lyrics fast path, Visualizer, and Minimal Mode right before Present).
    pub(in crate::app_ui) fn sync_window_transition_to_renderer(&mut self, r: &mut D2DRenderer) {
        if let Some(sample) = self.window_transition.current_sample() {
            if sample.done && !self.window_transition.is_holding_minimized_visual() {
                r.clear_window_transition_dcomp();
                let _ = self.window_transition.take_needs_dcomp_reset();
            } else {
                r.apply_window_transition_dcomp(sample, false);
            }
        } else if self.window_transition.take_needs_dcomp_reset() {
            r.clear_window_transition_dcomp();
        }
    }

    #[inline]
    pub(in crate::app_ui) fn sidebar_header_hover_allowed(&self) -> bool {
        !self.show_lyrics_overlay && self.lyrics_open_spring.value <= 0.05
    }

    #[inline]
    pub(in crate::app_ui) fn sidebar_header_pill_hovered(&self, rect: RectF) -> bool {
        self.sidebar_header_hover_allowed() && rect.contains(self.mouse_pos.0, self.mouse_pos.1)
    }

    /// Resolves and smoothly tracks the 4-quadrant artwork palette for `album_bg_expand`
    /// BEFORE rendering layers so the full-window backdrop (`0..win_w`) stays in sync!
    /// Strictly enforces lazy AudioLink & Visualizer CPU/GPU/VRAM lifecycle:
    /// - When `!on_visualizer_page`: drops ALL AudioLink/Visualizer CPU & GPU resources immediately.
    /// - When on Visualizer but not in `AudioLink`: drops AudioLink CPU & GPU resources immediately
    ///   (and drops `VizShadersGpu` when not on `OsuCircle`).
    /// - When inside `AudioLink`: drops inactive sub-demo resources (e.g. drops `AudioLinkGpu` on
    ///   non-GPU demos, drops 5.51 MB `WmpAlchemyEngine` + surface on leaving `WmpAlchemy`, drops
    ///   `VizShadersGpu` when not on `SilkBackdrop`).
    pub(in crate::app_ui) fn release_inactive_visualizer_resources(
        &mut self,
        r: &mut D2DRenderer,
        on_visualizer_page: bool,
    ) {
        if !on_visualizer_page {
            if self.viz_state.has_allocated_audiolink_state()
                || r.has_audiolink_gpu()
                || r.has_viz_shaders_gpu()
                || r.viz_surface_count() > 0
                || r.waterfall_bmp.is_some()
            {
                self.viz_state.release_all_resources();
                r.release_visualizer_gpu_resources();
            }
            return;
        }
        match self.viz_state.style {
            VizStyle::AudioLink => {
                self.viz_state.release_inactive_audiolink_demo_resources();
                let demo = self.viz_state.audiolink_demo();
                if !demo.is_gpu_shader() && r.has_audiolink_gpu() {
                    r.release_audiolink_gpu_only();
                }
                if demo != crate::viz_audiolink_gpu::AudioLinkDemo::SilkBackdrop
                    && r.has_viz_shaders_gpu()
                {
                    r.release_viz_shaders_gpu();
                }
                if demo != crate::viz_audiolink_gpu::AudioLinkDemo::WmpAlchemy {
                    r.release_viz_surface_slot(2);
                }
            }
            VizStyle::OsuCircle => {
                if self.viz_state.has_allocated_wmp_alchemy() || r.has_audiolink_gpu() {
                    self.viz_state.release_audiolink_resources();
                    r.release_audiolink_gpu_resources();
                } else {
                    self.viz_state.release_audiolink_resources();
                }
            }
            VizStyle::AudioInspector | VizStyle::SoundfieldLab => {
                if self.viz_state.has_allocated_audiolink_state() || r.has_audiolink_gpu() {
                    self.viz_state.release_audiolink_resources();
                    r.release_audiolink_gpu_resources();
                }
                if r.has_viz_shaders_gpu() {
                    r.release_viz_shaders_gpu();
                }
            }
        }
    }

    pub(in crate::app_ui) fn update_album_bg_expand_palette(&mut self, r: &mut D2DRenderer) {
        let Some(mut ab) = self.album_bg_expand.take() else {
            return;
        };
        if !ab.is_closing && matches!(self.route, PageRoute::ContainerDetail { .. }) {
            let candidate_url = self
                .detail_data
                .as_ref()
                .filter(|d| d.id == ab.target_id)
                .and_then(|d| d.artwork_url.clone())
                .or_else(|| ab.artwork_url.clone())
                .or_else(|| {
                    (self.pending_detail_id == ab.target_id)
                        .then(|| self.pending_detail_artwork.clone())
                        .flatten()
                });
            let mut still_transitioning = false;
            if let Some(ref u) = candidate_url {
                if !u.is_empty() {
                    if !r.has_artwork(u, true) && !r.has_artwork(u, false) {
                        self.request_artwork(r, u, true);
                    }
                    if let Some(pal) = r.get_artwork_palette(u) {
                        if !ab.palette_resolved || self.settings.reduce_motion {
                            ab.palette = pal;
                            ab.palette_resolved = true;
                        } else {
                            let max_delta = (0..4).fold(0.0f32, |acc, i| {
                                acc.max((ab.palette[i].r - pal[i].r).abs())
                                    .max((ab.palette[i].g - pal[i].g).abs())
                                    .max((ab.palette[i].b - pal[i].b).abs())
                            });
                            if max_delta < 0.003 {
                                ab.palette = pal;
                            } else {
                                let k = (1.0 - (-10.0 * self.frame_dt).exp()).clamp(0.08, 1.0);
                                for i in 0..4 {
                                    ab.palette[i] = ab.palette[i].lerp(pal[i], k);
                                }
                                still_transitioning = true;
                            }
                        }
                    }
                }
            }
            ab.palette_transitioning = still_transitioning;
        } else {
            ab.palette_transitioning = false;
        }
        self.album_bg_expand = Some(ab);
    }

    pub(in crate::app_ui) fn effective_lyrics_view_engine(
        &self,
    ) -> crate::plugins::lyrics_canvas::LyricsViewEngine {
        let safe_mode = self
            .plugins_ui
            .effective_safe_mode()
            .bypass_third_party_plugins;
        self.settings.lyrics_view_engine.effective_engine(safe_mode)
    }

    pub(in crate::app_ui) fn unmount_lyrics_webview(&mut self) {
        if self.lyrics_webview_host.is_mounted()
            || !self.webview_last_plugin_id.is_empty()
            || !self.webview_last_track_key.is_empty()
            || !self.webview_last_lyrics_key.is_empty()
            || !self.webview_last_cover_url.is_empty()
            || self.webview_last_theme_fp != 0
        {
            self.lyrics_webview_host.unmount();
            self.webview_last_plugin_id.clear();
            self.webview_last_track_key.clear();
            self.webview_last_lyrics_key.clear();
            self.webview_last_cover_url.clear();
            self.webview_last_theme_fp = 0;
            self.webview_last_clock_push = None;
            self.webview_last_audio_push = None;
        }
    }

    fn reset_webview_push_cache(&mut self) {
        self.webview_last_track_key.clear();
        self.webview_last_lyrics_key.clear();
        self.webview_last_cover_url.clear();
        self.webview_last_theme_fp = 0;
        self.webview_last_clock_push = None;
        self.webview_last_audio_push = None;
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_lyrics_overlay_surface(
        &mut self,
        r: &mut D2DRenderer,
        rect: RectF,
        art_key: Option<&str>,
        lyr_key: &str,
        glass_off: bool,
        sheet_alpha: f32,
        motion_frame: Option<&motion_art::MotionFrameSnapshot>,
    ) {
        use crate::plugins::lyrics_canvas::{
            on_render_webview_stage, CanvasStageInput, LyricsViewEngine, WebViewStageOutcome,
            WebViewStageRenderContext,
        };
        let sm_policy = self.plugins_ui.effective_safe_mode();
        let safe_mode = sm_policy.bypass_custom_lyrics_pages || sm_policy.bypass_third_party_plugins;
        match self.effective_lyrics_view_engine() {
            LyricsViewEngine::Builtin => {
                if self.lyrics_webview_host.is_mounted() {
                    self.unmount_lyrics_webview();
                }
            }
            LyricsViewEngine::Canvas { plugin_id } => {
                if self.lyrics_webview_host.is_mounted() {
                    self.unmount_lyrics_webview();
                }
                let synced_pos =
                    self.lyrics_view
                        .prepare_custom_stage_frame(&self.smtc, lyr_key, rect);
                let has_cover = art_key.is_some_and(|k| r.has_artwork(k, true) || r.has_artwork(k, false));
                let input = CanvasStageInput {
                    width: rect.w,
                    height: rect.h,
                    dt_sec: self.frame_dt,
                    pos_sec: synced_pos,
                    duration_sec: self.smtc.duration_sec,
                    is_playing: self.smtc.status == "Playing",
                    title: &self.smtc.title,
                    artist: &self.smtc.artist,
                    album: &self.smtc.album,
                    has_cover,
                    lyrics: self.current_lyrics.as_ref(),
                    lyrics_loading: self.lyrics_loading,
                    show_translation: self.lyrics_view.effective_show_translation(),
                    palette: &self.lyrics_view.smooth_palette,
                    accent: Theme::accent(),
                    viz: &self.latest_viz_snap,
                    reduce_motion: self.settings.reduce_motion,
                };
                if self
                    .lyrics_canvas_host
                    .step_plugin(&plugin_id, &self.plugins_ui.plugins, safe_mode, &input)
                    .is_ok()
                {
                    // Render Plan A 2D canvas BEFORE top/bottom chrome so Liquid Glass refracts it.
                    self.lyrics_canvas_host.render_front(
                        r,
                        rect,
                        art_key,
                        &self.latest_viz_snap,
                        self.frame_dt,
                        self.settings.reduce_motion,
                        safe_mode,
                    );
                    self.lyrics_view.draw_custom_stage_chrome(
                        r,
                        rect,
                        &self.smtc,
                        art_key,
                        self.playback_loading,
                        self.spinner_phase,
                        self.shuffle_on,
                        self.repeat_on,
                        self.mouse_pos,
                        self.mouse_down,
                        self.is_window_maximized,
                        self.settings.reduce_motion,
                        glass_off,
                        sheet_alpha,
                    );
                    return;
                }
            }
            LyricsViewEngine::WebView { plugin_id } => {
                use crate::plugins::lyrics_webview::{
                    WebViewBounds, WebViewClockState, WebViewLyricsCommand, WebViewLyricsPayload,
                    WebViewMountState, WebViewPluginSpec, WebViewThemeState, WebViewTrackState,
                    SHOWCASE_WEBVIEW_PLUGIN_ID,
                };
                if !self.show_lyrics_overlay {
                    if self.lyrics_webview_host.is_mounted() {
                        self.unmount_lyrics_webview();
                    }
                } else {
                    let synced_pos =
                        self.lyrics_view
                            .prepare_custom_stage_frame(&self.smtc, lyr_key, rect);
                    let spec = if plugin_id == SHOWCASE_WEBVIEW_PLUGIN_ID {
                        Some(WebViewPluginSpec::BuiltinShowcase)
                    } else {
                        self.plugins_ui
                            .plugins
                            .iter()
                            .find(|p| p.id == plugin_id)
                            .cloned()
                            .or_else(|| {
                                (!crate::paths::is_test_sandbox())
                                    .then(|| crate::plugins::global_registry().get(&plugin_id))
                                    .flatten()
                            })
                            .map(|p| WebViewPluginSpec::Directory {
                                plugin_id: p.id,
                                root_dir: p.dir,
                                entry: p
                                    .manifest
                                    .as_ref()
                                    .and_then(|m| m.entry.clone())
                                    .unwrap_or_else(|| "index.html".to_string()),
                            })
                    };
                    if let Some(spec) = spec {
                        let scale = r.dpi_scale.max(1.0);
                        let top_inset = 58.0f32;
                        let bar = crate::lyrics_view::custom_bottom_bar_rect(rect);
                        let stage_top = (rect.y + top_inset).min(rect.bottom());
                        let stage_bottom = (bar.y - 8.0).max(stage_top);
                        let bounds = WebViewBounds::new(
                            (rect.x * scale).round() as i32,
                            (stage_top * scale).round() as i32,
                            (rect.w * scale).round().max(0.0) as i32,
                            ((stage_bottom - stage_top) * scale).round().max(0.0) as i32,
                        );
                        let switching_plugin = self.webview_last_plugin_id != plugin_id
                            || !self.lyrics_webview_host.is_mounted();
                        let mount_state = self.lyrics_webview_host.mount(
                            self.wake_hwnd as isize,
                            bounds,
                            spec,
                            safe_mode,
                        );
                        match mount_state {
                            WebViewMountState::Mounting { .. }
                            | WebViewMountState::Mounted { .. } => {
                                let is_mounted =
                                    matches!(mount_state, WebViewMountState::Mounted { .. });
                                if switching_plugin {
                                    self.webview_last_plugin_id = plugin_id.clone();
                                    self.webview_fallback_notified = None;
                                    self.reset_webview_push_cache();
                                }
                                let occluded = self.context_menu.is_some()
                                    || (self.closing_context_menu.is_some()
                                        && self.context_menu_open_spring.value > 0.012)
                                    || self.comments_modal.open
                                    || self.update_modal.is_some()
                                    || self.show_queue_popover
                                    || self.show_more_popover
                                    || self.show_output_device_popover
                                    || self.lyrics_open_spring.value < 0.96
                                    || sheet_alpha < 0.95
                                    || bounds.width <= 0
                                    || bounds.height <= 0;
                                self.lyrics_webview_host.set_visible(!occluded);

                                let track_key = format!(
                                    "{}|{}|{}|{}",
                                    self.smtc.title,
                                    self.smtc.artist,
                                    self.smtc.album,
                                    self.smtc.duration_sec.to_bits()
                                );
                                if self.webview_last_track_key != track_key {
                                    self.webview_last_track_key = track_key;
                                    self.lyrics_webview_host.push_track(WebViewTrackState {
                                        title: self.smtc.title.clone(),
                                        artist: self.smtc.artist.clone(),
                                        album: self.smtc.album.clone(),
                                        duration_ms: (self.smtc.duration_sec.max(0.0)) * 1000.0,
                                        cover_url: String::new(),
                                    });
                                }
                                let cover_url = art_key.unwrap_or("").trim();
                                if self.webview_last_cover_url != cover_url {
                                    self.webview_last_cover_url = cover_url.to_string();
                                    if cover_url.is_empty() {
                                        self.lyrics_webview_host.clear_cover();
                                    } else if self.wake_hwnd != 0 {
                                        let url_owned = cover_url.to_string();
                                        let tx = self.tx.clone();
                                        let wake = self.wake_hwnd;
                                        self.rt.spawn(async move {
                                            if let Ok(bytes) =
                                                am_api::fetch_artwork_bytes(&url_owned, true).await
                                            {
                                                let _ = tx.send(AsyncMsg::WebViewCoverBytes {
                                                    url: url_owned,
                                                    bytes,
                                                });
                                                AppUi::post_ui_wake(wake);
                                            }
                                        });
                                    }
                                }
                                let lyr_fp = format!(
                                    "{}:{}",
                                    lyr_key,
                                    self.current_lyrics.as_ref().map_or(0, |l| l.lines.len())
                                );
                                if self.webview_last_lyrics_key != lyr_fp {
                                    self.webview_last_lyrics_key = lyr_fp;
                                    if let Some(ref parsed) = self.current_lyrics {
                                        self.lyrics_webview_host.push_lyrics(parsed);
                                    } else {
                                        self.lyrics_webview_host
                                            .push_lyrics_payload(&WebViewLyricsPayload::default());
                                    }
                                }
                                let theme_st = WebViewThemeState::from_current_theme();
                                let mut th = std::collections::hash_map::DefaultHasher::new();
                                std::hash::Hash::hash(&theme_st, &mut th);
                                let theme_fp = std::hash::Hasher::finish(&th);
                                if self.webview_last_theme_fp != theme_fp {
                                    self.webview_last_theme_fp = theme_fp;
                                    self.lyrics_webview_host.push_theme(theme_st);
                                }
                                let now = Instant::now();
                                let is_playing = self.smtc.status == "Playing";
                                if self
                                    .webview_last_clock_push
                                    .is_none_or(|t| {
                                        now.duration_since(t)
                                            >= std::time::Duration::from_millis(120)
                                    })
                                {
                                    self.webview_last_clock_push = Some(now);
                                    self.lyrics_webview_host.push_clock(WebViewClockState {
                                        anchor_pos_ms: synced_pos.max(0.0) * 1000.0,
                                        playing: is_playing,
                                        paused: !is_playing,
                                        acoustic_latency_ms:
                                            crate::plugins::audio_dsp::total_latency_sec() * 1000.0,
                                        duration_ms: self.smtc.duration_sec.max(0.0) * 1000.0,
                                        playback_rate: 1.0,
                                        ..WebViewClockState::default()
                                    });
                                }
                                if self
                                    .webview_last_audio_push
                                    .is_none_or(|t| {
                                        now.duration_since(t)
                                            >= std::time::Duration::from_millis(16)
                                    })
                                {
                                    self.webview_last_audio_push = Some(now);
                                    let viz_frame = audio_viz::get_latest_viz_frame();
                                    let _ = self.lyrics_webview_host.push_viz_frame(
                                        &viz_frame,
                                        is_playing,
                                        synced_pos.max(0.0) * 1000.0,
                                        self.smtc.duration_sec.max(0.0) * 1000.0,
                                        self.latest_viz_snap.estimated_bpm,
                                        self.latest_viz_snap.beat_phase,
                                        self.latest_viz_snap.chorus_intensity,
                                    );
                                }
                                for cmd in self.lyrics_webview_host.drain_commands() {
                                    match cmd {
                                        WebViewLyricsCommand::Play => {
                                            if !is_playing {
                                                self.handle_lyrics_action(
                                                    LyricsHitAction::TogglePlayPause,
                                                );
                                            }
                                        }
                                        WebViewLyricsCommand::Pause => {
                                            if is_playing {
                                                self.handle_lyrics_action(
                                                    LyricsHitAction::TogglePlayPause,
                                                );
                                            }
                                        }
                                        WebViewLyricsCommand::TogglePlay => {
                                            self.handle_lyrics_action(
                                                LyricsHitAction::TogglePlayPause,
                                            );
                                        }
                                        WebViewLyricsCommand::Next => {
                                            self.handle_lyrics_action(LyricsHitAction::NextTrack);
                                        }
                                        WebViewLyricsCommand::Prev => {
                                            self.handle_lyrics_action(LyricsHitAction::PrevTrack);
                                        }
                                        WebViewLyricsCommand::SeekMs(ms) => {
                                            if ms.is_finite() && ms >= 0.0 {
                                                self.handle_lyrics_action(
                                                    LyricsHitAction::SeekToSec(ms / 1000.0),
                                                );
                                            }
                                        }
                                    }
                                }
                                let ctx = WebViewStageRenderContext {
                                    rect,
                                    plugin_id: &plugin_id,
                                    title: &self.smtc.title,
                                    artist: &self.smtc.artist,
                                    is_playing,
                                    position_sec: synced_pos,
                                    duration_sec: self.smtc.duration_sec,
                                    glass_off,
                                    is_mounted,
                                    status_message: if is_mounted {
                                        None
                                    } else {
                                        Some("正在启动 WebView2 歌词舞台…")
                                    },
                                };
                                let _ = on_render_webview_stage(r, &ctx);
                                self.lyrics_view.draw_custom_stage_chrome(
                                    r,
                                    rect,
                                    &self.smtc,
                                    art_key,
                                    self.playback_loading,
                                    self.spinner_phase,
                                    self.shuffle_on,
                                    self.repeat_on,
                                    self.mouse_pos,
                                    self.mouse_down,
                                    self.is_window_maximized,
                                    self.settings.reduce_motion,
                                    glass_off,
                                    sheet_alpha,
                                );
                                return;
                            }
                            WebViewMountState::FallbackNative { reason } => {
                                self.reset_webview_push_cache();
                                self.webview_last_plugin_id.clear();
                                if self.wake_hwnd != 0
                                    && self.webview_fallback_notified.as_deref()
                                        != Some(plugin_id.as_str())
                                {
                                    self.webview_fallback_notified = Some(plugin_id.clone());
                                    self.set_banner(reason, false);
                                }
                            }
                            WebViewMountState::BypassedSafeMode | WebViewMountState::Unmounted => {
                                self.reset_webview_push_cache();
                                self.webview_last_plugin_id.clear();
                            }
                        }
                    } else if self.lyrics_webview_host.is_mounted() {
                        self.unmount_lyrics_webview();
                    }
                }
                let _ = (WebViewStageOutcome::FallbackToBuiltin, on_render_webview_stage);
            }
        }

        self.lyrics_view.draw(
            r,
            rect,
            &self.smtc,
            art_key,
            self.current_lyrics.as_ref(),
            lyr_key,
            self.lyrics_loading,
            self.playback_loading,
            self.spinner_phase,
            self.latest_viz_snap.bass_energy,
            self.shuffle_on,
            self.repeat_on,
            self.mouse_pos,
            self.mouse_down,
            self.is_window_maximized,
            self.settings.reduce_motion,
            self.settings.reduce_transparency,
            glass_off,
            self.settings.lyrics_latin_by_word,
            self.settings.lyrics_non_emphasis_effect,
            self.settings.lyrics_auto_emphasis,
            self.settings.lyrics_tagged_emphasis_fx,
            self.settings.lyrics_auto_emphasis_fx,
            self.settings.lyrics_frontier_wave,
            self.settings.lyrics_end_hold_glow,
            sheet_alpha,
            motion_frame,
        );
    }
}
