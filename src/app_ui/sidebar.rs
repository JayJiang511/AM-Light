use super::*;

/// Minimal Mode media row height (`draw_minimal_media_row`).
const MINIMAL_ROW_H: f32 = 38.0;
/// Minimal Mode media row vertical stride (row height + 2 DIP gap).
const MINIMAL_ROW_STRIDE: f32 = MINIMAL_ROW_H + 2.0;
/// Minimal Mode floating Now Playing glass capsule metrics (concentric with 40 DIP cover & ring).
pub(crate) const MINIMAL_PILL_HEIGHT: f32 = 54.0;
pub(crate) const MINIMAL_PILL_MARGIN_X: f32 = 8.0;
pub(crate) const MINIMAL_PILL_MARGIN_BOTTOM: f32 = 8.0;
pub(crate) const MINIMAL_PILL_ART_SIZE: f32 = 40.0;
pub(crate) const MINIMAL_PILL_RING_STROKE_W: f32 = 2.5;

/// Computes the canonical floating full-capsule bounds of the Minimal Mode Now Playing pill.
#[inline]
pub(crate) fn minimal_now_playing_pill_rect(win: RectF) -> RectF {
    RectF::new(
        win.x + MINIMAL_PILL_MARGIN_X,
        win.bottom() - MINIMAL_PILL_HEIGHT - MINIMAL_PILL_MARGIN_BOTTOM,
        (win.w - MINIMAL_PILL_MARGIN_X * 2.0).max(160.0),
        MINIMAL_PILL_HEIGHT,
    )
}

/// Resolves the secondary line inside the Minimal Mode floating glass pill.
///
/// Returns `(subtitle_text, is_live_lyric)`:
/// - Idle (`title.trim().is_empty()`): artist if present, else `"选择任意歌曲即可开始播放"`.
/// - Active synced non-instrumental lyrics at `position_sec + sync_offset_sec`: the current
///   single-line lyric (`is_live_lyric = true`), falling back to `artist` before the first line
///   or on explicit empty interlude markers.
/// - Unavailable or instrumental lyrics: `artist` (or idle placeholder if artist is also empty).
pub(crate) fn resolve_minimal_pill_subtitle(
    lyrics: Option<&crate::lyrics::ParsedLyrics>,
    position_sec: f64,
    sync_offset_sec: f64,
    title: &str,
    artist: &str,
) -> (String, bool) {
    const IDLE_PLACEHOLDER: &str = "选择任意歌曲即可开始播放";
    let artist_clean = artist.trim();
    if title.trim().is_empty() {
        if !artist_clean.is_empty() {
            return (artist_clean.to_string(), false);
        }
        return (IDLE_PLACEHOLDER.to_string(), false);
    }

    if let Some(parsed) = lyrics {
        if position_sec.is_finite()
            && !crate::lyrics::is_effectively_instrumental_or_empty(Some(parsed))
        {
            let off = if sync_offset_sec.is_finite() {
                sync_offset_sec
            } else {
                0.0
            };
            let t = position_sec + off;
            if t.is_finite() {
                let mut best: Option<(f64, usize)> = None;
                for (idx, line) in parsed.lines.iter().enumerate() {
                    if line.start_sec.is_finite() && line.start_sec <= t {
                        match best {
                            None => best = Some((line.start_sec, idx)),
                            Some((best_s, _)) if line.start_sec >= best_s => {
                                best = Some((line.start_sec, idx));
                            }
                            _ => {}
                        }
                    }
                }
                if let Some((_, active_idx)) = best {
                    let raw = parsed.lines[active_idx].text.trim();
                    if !raw.is_empty() {
                        let normalized = if raw.contains('\n') || raw.contains('\r') {
                            raw.split_whitespace().collect::<Vec<_>>().join(" ")
                        } else {
                            raw.to_string()
                        };
                        if !normalized.is_empty() {
                            return (normalized, true);
                        }
                    }
                }
            }
        }
    }

    if !artist_clean.is_empty() {
        (artist_clean.to_string(), false)
    } else {
        (IDLE_PLACEHOLDER.to_string(), false)
    }
}
/// Outer left/bottom margin around the sidebar bottom-left account/settings button.
pub(in crate::app_ui) const SIDEBAR_FOOTER_MARGIN: f32 = 8.0;
/// Height of the sidebar bottom-left account/settings button.
pub(in crate::app_ui) const SIDEBAR_FOOTER_H: f32 = 44.0;

/// Controls how [`AppUi::draw_ipad_sidebar`] paints its background surface.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::app_ui) enum SidebarBackdropMode {
    /// Standard frosted glass + right-content ambient reflection (or narrow floating glass card).
    Standard,
    /// Full-window custom background is already drawn underneath (`0..win_w × 0..win_h`):
    /// overlay translucent frosted glass so toggling/resizing never shifts the background.
    CustomBgOverlay { is_solid: bool },
    /// Neutral frosted base and expanding/retracting album color wave are already drawn at Z=0:
    /// preserve that underlay while continuously compositing live right-content reflection,
    /// translucent diffusion glaze, and right-edge hairline above it.
    AlbumExpandOverlay,
    /// Backdrop already drawn at Z=0 or managed externally (`Solid` album expand / AudioLink stage).
    SkipBackdrop,
}

/// Computes canonical concentric top-bar metrics `(inset_xy, top_y, btn_h)` shared by BOTH
/// the sidebar top header (`编辑`, collapse toggle) and the main-panel floating top bar
/// (`<` back, reopen sidebar, functional pills, and window controls).
///
/// Concentric corner rule: for window corner radius `R` (`0..=28` DIP) and circular/capsule
/// button radius `r = H / 2`, exact concentricity holds when outer margin `m = R - r` so the
/// corner button center `(m + r, m + r)` coincides with the window corner center `(R, R)`.
/// When `R - r < 10.0` (smaller radii or flush maximized/fullscreen windows), `m` clamps to
/// `10.0` so corner buttons remain symmetric (`inset_xy == top_y`), clear of the 6 DIP frameless
/// resize border, and 100% horizontally level across the entire window.
#[inline]
pub fn concentric_top_bar_metrics(win_corner_radius: f32, btn_h: f32) -> (f32, f32, f32) {
    let h = if btn_h.is_finite() {
        btn_h.clamp(24.0, 44.0)
    } else {
        Theme::TOP_BAR_H
    };
    let r = h * 0.5;
    let win_r = if win_corner_radius.is_finite() {
        win_corner_radius.clamp(0.0, 40.0)
    } else {
        0.0
    };
    let m = (win_r - r).max(10.0).min(18.0);
    (m, m, h)
}

/// Computes asymmetric continuous-corner radii `[tl, tr, br, bl]` for the sidebar's bottom-left
/// account/settings button so ONLY its bottom-left corner adapts concentrically to the window's
/// bottom-left corner (`bl_r + margin_bl == win_r` whenever `win_r >= margin_bl + 10.0`),
/// tapering smoothly to a crisp subtle `6.0` corner when `win_r == 0.0` (square/maximized window),
/// while keeping `[tl, tr, br]` harmonious at `10.0`.
#[inline]
pub fn sidebar_footer_corner_radii(
    win_corner_radius: f32,
    margin_bl: f32,
    btn_h: f32,
) -> [f32; 4] {
    let base = 10.0f32.min(btn_h * 0.5).max(0.0);
    let max_bl = (btn_h * 0.5).min(24.0).max(base);
    let m = if margin_bl.is_finite() {
        margin_bl.max(0.0)
    } else {
        SIDEBAR_FOOTER_MARGIN
    };
    let win_r = if win_corner_radius.is_finite() {
        win_corner_radius.clamp(0.0, 40.0)
    } else {
        0.0
    };
    let concentric_floor_win_r = m + base;
    let bl_r = if win_r <= 0.25 {
        6.0f32.min(max_bl)
    } else if win_r < concentric_floor_win_r {
        let t = (win_r / concentric_floor_win_r.max(1.0)).clamp(0.0, 1.0);
        (6.0 + (base - 6.0) * t).min(max_bl)
    } else {
        (win_r - m).clamp(base, max_bl)
    };
    [base, base, base, bl_r]
}

impl AppUi {
    /// Active outer window corner radius in DIPs (`0.0` when maximized or fullscreen).
    #[inline]
    pub fn effective_window_corner_radius(&self) -> f32 {
        if self.is_window_maximized || self.is_window_fullscreen {
            0.0
        } else {
            self.settings.window_corner_radius.clamp(0.0, 28.0)
        }
    }

    /// Canonical concentric top-bar metrics `(inset_xy, top_y, btn_h)` for the current window state.
    #[inline]
    pub fn concentric_top_bar_metrics(&self) -> (f32, f32, f32) {
        concentric_top_bar_metrics(self.effective_window_corner_radius(), Theme::TOP_BAR_H)
    }

    /// Asymmetric corner radii `[tl, tr, br, bl]` for the sidebar bottom-left button.
    #[inline]
    pub fn sidebar_footer_corner_radii(&self, is_floating_drawer: bool) -> [f32; 4] {
        let outer_r = if is_floating_drawer {
            16.0
        } else {
            self.effective_window_corner_radius()
        };
        sidebar_footer_corner_radii(outer_r, SIDEBAR_FOOTER_MARGIN, SIDEBAR_FOOTER_H)
    }
    #[inline]
    pub(in crate::app_ui) fn sidebar_frosted_base_tint(&self) -> Color {
        if self.settings.custom_bg_mode == CustomBgMode::SolidColor {
            let c = Color::rgb(
                self.settings.custom_bg_color[0],
                self.settings.custom_bg_color[1],
                self.settings.custom_bg_color[2],
            );
            Theme::sidebar_glass().lerp(c, 0.14)
        } else {
            Theme::sidebar_glass()
        }
    }

    /// Draws ONLY the docked sidebar base backdrop surface (no right hairline yet) so it can sit
    /// cleanly at Z=0 beneath a full-window expanding/retracting album-color sheet.
    pub(in crate::app_ui) fn draw_docked_sidebar_backdrop_surface(&self, r: &mut D2DRenderer, sb: RectF) {
        if self.surface_style().uses_live_backdrop() {
            let sb_base = self.sidebar_frosted_base_tint();
            r.draw_frosted_sidebar_base_only(sb, Theme::is_light(), sb_base);
        } else {
            r.fill_rect(sb, Theme::sidebar_opaque());
        }
    }

    /// Tracks the live destination card rect/radius during a reverse cover-return flight.
    /// Returns `true` when the card's static cover should be hidden while the returning cover flies in.
    #[inline]
    pub(in crate::app_ui) fn track_cover_return_card_slot(
        &mut self,
        item_id: &str,
        card_rect: RectF,
        card_radius: f32,
    ) -> bool {
        if item_id.is_empty() || card_rect.w <= 10.0 || card_rect.h <= 10.0 {
            return false;
        }
        if let Some(ref mut anim) = self.cover_return_anim {
            if anim.target_id == item_id {
                anim.to_rect = card_rect;
                anim.to_radius = card_radius;
                anim.seen_target_card_this_frame = true;
                if let Some(ref mut ab) = self.album_bg_expand {
                    if ab.is_closing && ab.target_id == item_id {
                        ab.origin_rect = card_rect;
                        ab.origin_radius = card_radius;
                    }
                }
                return true;
            }
        }
        false
    }

    /// Renders the reverse flying cover (`detail hero -> origin card`) on `NavigateBack`.
    pub(in crate::app_ui) fn draw_cover_return_overlay(&mut self, r: &mut D2DRenderer) {
        let Some(anim) = self.cover_return_anim.clone() else {
            return;
        };
        if self.settings.reduce_motion {
            self.cover_return_anim = None;
            return;
        }
        let linked_ab = anim.linked_album_expand
            && self
                .album_bg_expand
                .as_ref()
                .is_some_and(|ab| ab.is_closing && ab.target_id == anim.target_id);
        let (done, ease) = if linked_ab {
            let et = self.album_bg_expand_spring.value.clamp(0.0, 1.0);
            let p = (1.0 - (et / anim.start_expand_t.max(0.05))).clamp(0.0, 1.0);
            (et <= 0.012 || p >= 0.992, p)
        } else {
            let raw_t = (anim.started_at.elapsed().as_secs_f32() / anim.duration_sec.max(0.05))
                .clamp(0.0, 1.0);
            (raw_t >= 0.996, 1.0 - (1.0 - raw_t).powi(4))
        };
        if done {
            self.cover_return_anim = None;
            return;
        }
        let cur_r = RectF::new(
            anim.from_rect.x + (anim.to_rect.x - anim.from_rect.x) * ease,
            anim.from_rect.y + (anim.to_rect.y - anim.from_rect.y) * ease,
            (anim.from_rect.w + (anim.to_rect.w - anim.from_rect.w) * ease).max(8.0),
            (anim.from_rect.h + (anim.to_rect.h - anim.from_rect.h) * ease).max(8.0),
        );
        let cur_rad = if anim.is_artist {
            cur_r.w.min(cur_r.h) * 0.5
        } else {
            (anim.from_radius + (anim.to_radius - anim.from_radius) * ease)
                .clamp(0.0, cur_r.w.min(cur_r.h) * 0.5)
        };
        let shadow_a = 0.20 * (1.0 - ease * 0.55);
        r.draw_soft_cover_shadow(cur_r, cur_rad, 8.0 * (1.0 - ease * 0.4), 12.0 * (1.0 - ease * 0.4), shadow_a);
        let primary = anim.artwork_url.as_deref();
        let fallback = anim.fallback_artwork_url.as_deref();
        if let Some(u) = primary.filter(|s| !s.is_empty()) {
            self.request_artwork(r, u, true);
        } else if let Some(fb) = fallback.filter(|s| !s.is_empty()) {
            self.request_artwork(r, fb, false);
        }
        let drew = r.draw_rounded_artwork_with_underlay(primary, fallback, true, cur_r, cur_rad, 1.0);
        if !drew {
            r.fill_rounded_rect(cur_r, cur_rad, Theme::bg_elevated());
            r.draw_icon(
                if anim.is_artist {
                    SfIcon::PersonSquare
                } else {
                    SfIcon::Albums
                },
                cur_r.inset(cur_r.w * 0.32, cur_r.h * 0.32),
                Theme::text_muted(),
            );
        }
        r.stroke_rounded_rect(
            cur_r,
            cur_rad,
            Theme::ink(0.16 * (1.0 - ease * 0.45)),
            1.0,
        );
    }

    /// Resolves the trigger button's LIVE absolute window coordinates for context menu open/close
    /// animations so closing ALWAYS returns to where the trigger button is RIGHT NOW (e.g. after
    /// Lyrics view auto-expands from centered layout to split layout, scrolling a track/playlist
    /// list, or resizing the window).
    pub(crate) fn resolve_live_context_menu_anchor(&self, cm: &ContextMenuState) -> RectF {
        match &cm.target {
            ContextMenuTarget::NowPlaying => {
                if cm.from_lyrics
                    && self.lyrics_view.last_draw_dots_btn_rect.w > 4.0
                    && self.lyrics_view.last_draw_dots_btn_rect.h > 4.0
                {
                    return self.lyrics_view.last_draw_dots_btn_rect;
                }
            }
            ContextMenuTarget::LyricsTranslate => {
                if self.lyrics_view.last_draw_translate_btn_rect.w > 4.0
                    && self.lyrics_view.last_draw_translate_btn_rect.h > 4.0
                {
                    return self.lyrics_view.last_draw_translate_btn_rect;
                }
            }
            ContextMenuTarget::Container { id, .. } => {
                if let Some((ref det_id, rect)) = self.last_detail_dots_btn_rect {
                    if det_id == id && rect.w > 4.0 && rect.h > 4.0 {
                        return rect;
                    }
                }
            }
            ContextMenuTarget::Track(_) | ContextMenuTarget::PlaylistCard { .. } => {
                if let Some(rect) = self.live_ctx_anchor_this_frame {
                    if rect.w > 4.0 && rect.h > 4.0 {
                        return rect;
                    }
                }
            }
            ContextMenuTarget::MinimalNowPlaying => {}
        }
        cm.anchor
    }

    #[inline]
    pub(in crate::app_ui) fn maybe_record_live_track_ctx_anchor(&mut self, tr: &AgentTrackInput, dots_rect: RectF) {
        let active_cm = self.context_menu.as_ref().or(self.closing_context_menu.as_ref());
        if let Some(cm) = active_cm {
            if let ContextMenuTarget::Track(ref target_tr) = cm.target {
                let tr_eff = tr.effective_adam_id_str();
                let tgt_eff = target_tr.effective_adam_id_str();
                let matched = (!tr_eff.is_empty() && tr_eff == tgt_eff)
                    || (!tr.id.is_empty() && tr.id == target_tr.id)
                    || (tr.name == target_tr.name && tr.artist_name == target_tr.artist_name);
                if matched {
                    self.live_ctx_anchor_this_frame = Some(dots_rect);
                }
            }
        }
    }

    #[inline]
    /// Local Apple Music virtual playlists missing from `base` (mirrors the merge done by
    /// `sidebar_playlists_with_virtual`). Lets per-frame sidebar drawing iterate
    /// `base.iter().chain(extras.iter())` without deep-cloning every playlist card.
    pub(in crate::app_ui) fn sidebar_virtual_playlist_extras(
        &self,
        base: &[MediaCardItem],
    ) -> Vec<MediaCardItem> {
        if !self.settings.playback_backend.is_apple_music() || self.am_virtual_playlists.is_empty() {
            return Vec::new();
        }
        let mut out: Vec<MediaCardItem> = Vec::new();
        for vp in &self.am_virtual_playlists {
            if base.iter().any(|p| p.id == vp.id) || out.iter().any(|p| p.id == vp.id) {
                continue;
            }
            let cnt = self.pending_sync_count_for_playlist(&vp.id);
            out.push(MediaCardItem {
                id: vp.id.clone(),
                kind: "am-virtual-playlist".to_string(),
                title: vp.name.clone(),
                subtitle: if cnt > 0 {
                    format!("虚拟歌单 · {cnt} 首")
                } else {
                    "本地虚拟歌单".to_string()
                },
                description: String::new(),
                artwork_url: None,
                badge: None,
                track_input: None,
            });
        }
        out
    }

    pub(in crate::app_ui) fn maybe_record_live_playlist_ctx_anchor(&mut self, card_id: &str, dots_rect: RectF) {
        if card_id.is_empty() {
            return;
        }
        let active_cm = self.context_menu.as_ref().or(self.closing_context_menu.as_ref());
        if let Some(cm) = active_cm {
            if let ContextMenuTarget::PlaylistCard { ref card, .. } = cm.target {
                if card.id == card_id {
                    self.live_ctx_anchor_this_frame = Some(dots_rect);
                }
            }
        }
    }

    /// Computes a fast dirty-fingerprint of the rendered right-hand content strip adjacent to
    /// the docked sidebar (`sb.right()..sb.right()+168`).
    /// Returns `None` when live animated content (Visualizer, motion art, fading artwork, or
    /// route/album transitions) requires live per-frame recapture. Excludes sidebar-only hover,
    /// sidebar scroll, 20×20 EQ ticks, and MiniPlayer progress ticks so idle frames get 100%
    /// reflection cache hits (0 flushes, 0 copies, 0 blurs).
    fn compute_sidebar_right_reflection_fp(
        &self,
        r: &D2DRenderer,
        sb: RectF,
        is_light: bool,
    ) -> Option<u64> {
        use std::hash::{Hash, Hasher};
        if self.route == PageRoute::Visualizer
            || self.has_active_custom_bg_animation
            || r.has_fading_artwork()
            || (self.settings.motion_artwork_enabled
                && self.is_window_focused
                && r.has_active_motion_textures())
            || self.cover_launch_anim.is_some()
            || self.cover_return_anim.is_some()
            || self.has_active_album_bg_motion()
            || !self.sidebar_open_spring.is_settled_norm()
            || (self.route_trans - 1.0).abs() > 0.002
            || self.is_any_cover_flow_active()
            || self.has_settling_toggle
        {
            return None;
        }
        let mut h = std::collections::hash_map::DefaultHasher::new();
        std::mem::discriminant(&self.route).hash(&mut h);
        if let PageRoute::ContainerDetail { ref kind, ref id, .. } = self.route {
            kind.hash(&mut h);
            id.hash(&mut h);
        }
        ((sb.x * 2.0).round() as i32).hash(&mut h);
        ((sb.w * 2.0).round() as i32).hash(&mut h);
        ((sb.h * 2.0).round() as i32).hash(&mut h);
        ((self.scroll_y * 2.0).round() as i32).hash(&mut h);
        ((self.last_win_w * 2.0).round() as i32).hash(&mut h);
        r.width_px.hash(&mut h);
        r.height_px.hash(&mut h);
        is_light.hash(&mut h);
        self.surface_style().as_u8().hash(&mut h);
        (self.settings.frosted_glass_opacity * 100.0).round().to_bits().hash(&mut h);
        (self.settings.frosted_glass_resolution * 100.0).round().to_bits().hash(&mut h);
        self.settings.visual_render_tier.as_u8().hash(&mut h);
        backend_to_u8(self.settings.playback_backend).hash(&mut h);
        self.custom_bg_config().fingerprint().hash(&mut h);
        r.artwork_upload_gen().hash(&mut h);
        self.lib_cards_rev.hash(&mut h);
        self.local_lib_rev.hash(&mut h);
        self.downloads_rev.hash(&mut h);
        self.recent_history_rev.hash(&mut h);
        self.detail_req_seq.hash(&mut h);
        self.home_sections.len().hash(&mut h);
        self.home_shelves.len().hash(&mut h);
        self.browse_shelves.len().hash(&mut h);
        self.radio_shelves.len().hash(&mut h);
        self.detail_data.as_ref().map(|d| (&d.id, d.tracks.len())).hash(&mut h);
        if let Some(ref ab) = self.album_bg_expand {
            true.hash(&mut h);
            ab.target_id.hash(&mut h);
            ab.is_closing.hash(&mut h);
            ((self.album_bg_expand_spring.value * 128.0).round() as i32).hash(&mut h);
            for c in ab.palette {
                ((c.r * 255.0).round() as u8).hash(&mut h);
                ((c.g * 255.0).round() as u8).hash(&mut h);
                ((c.b * 255.0).round() as u8).hash(&mut h);
            }
        } else {
            false.hash(&mut h);
        }
        match self.route {
            PageRoute::LocalMusic => {
                self.local_music_subtab.hash(&mut h);
                self.local_selected_artist_key.hash(&mut h);
                self.local_selected_album_key.hash(&mut h);
                self.local_selected_folder_key.hash(&mut h);
                ((self.local_master_scroll_y * 2.0).round() as i32).hash(&mut h);
                self.local_filter_query.hash(&mut h);
            }
            PageRoute::Search => {
                self.search_query.hash(&mut h);
                self.search_songs.len().hash(&mut h);
                self.search_albums.len().hash(&mut h);
                self.search_artists.len().hash(&mut h);
                self.search_playlists.len().hash(&mut h);
            }
            PageRoute::Settings => {
                self.settings_nav.active_subpage.hash(&mut h);
                self.settings_nav.disclosures.hash(&mut h);
                ((self.settings_nav.subpage_trans_spring.value * 64.0).round() as i32).hash(&mut h);
                self.settings.liquid_glass_enabled.hash(&mut h);
                self.surface_style().as_u8().hash(&mut h);
                self.settings.frosted_glass_border_light_in_dark.hash(&mut h);
                self.settings.frosted_glass_border_light_in_light.hash(&mut h);
                self.settings.custom_theme_dark.hash(&mut h);
                self.settings.custom_theme_light.hash(&mut h);
                self.settings.global_hotkeys_enabled.hash(&mut h);
                self.settings.am_exclusive_enabled.hash(&mut h);
                self.settings.local_bitperfect_enabled.hash(&mut h);
            }
            _ => {}
        }
        Some(h.finish())
    }

    // ========================================================================
    // iPadOS Apple Music Left Sidebar (`media_1794844113582_e39fc57c.jpg`)
    // ========================================================================
    pub(in crate::app_ui) fn draw_ipad_sidebar(
        &mut self,
        r: &mut D2DRenderer,
        sb: RectF,
        allow_live_glass: bool,
        backdrop_mode: SidebarBackdropMode,
    ) {
        self.last_sidebar_eq_rect = None;
        let is_floating = self.last_win_w < Theme::SIDEBAR_AUTO_COLLAPSE_WIDTH;
        let is_light = Theme::is_light();
        let live_backdrop = self.surface_style().uses_live_backdrop();
        let skip_backdrop = matches!(backdrop_mode, SidebarBackdropMode::SkipBackdrop);
        if live_backdrop && allow_live_glass && is_floating {
            // Narrow-window floating sidebar drawer uses LiquidGlass or rebuilt FrostedGlass!
            let sb_t = self.sidebar_open_spring.value.clamp(0.0, 1.0);
            let sb_alpha = smoothstep(0.0, 0.25, sb_t);
            let sb_blur_boost = (1.0 - sb_t).powf(1.5) * 6.0;
            r.draw_liquid_glass_ex(
                sb,
                16.0,
                24.0,
                Theme::glass_regular_fill(),
                Theme::glass_rim_light(),
                sb_alpha,
                sb_alpha,
                sb_blur_boost,
                false,
            );
        } else if let SidebarBackdropMode::CustomBgOverlay { is_solid } = backdrop_mode {
            let sb_base = self.sidebar_frosted_base_tint();
            r.draw_frosted_custom_bg_sidebar(
                sb,
                is_light,
                sb_base,
                !live_backdrop,
                self.settings.visual_render_tier,
                is_solid,
                allow_live_glass,
            );
        } else if !skip_backdrop && self.is_any_cover_flow_active() {
            let sb_base = self.sidebar_frosted_base_tint();
            r.draw_frosted_custom_bg_sidebar(
                sb,
                is_light,
                sb_base,
                !live_backdrop,
                self.settings.visual_render_tier,
                false,
                allow_live_glass,
            );
        } else if live_backdrop {
            let preserve_underlay = matches!(backdrop_mode, SidebarBackdropMode::AlbumExpandOverlay);
            if !skip_backdrop && allow_live_glass {
                let sb_base = self.sidebar_frosted_base_tint();
                let reflect_fp = self.compute_sidebar_right_reflection_fp(r, sb, is_light);
                r.draw_frosted_sidebar_with_right_reflection_ex(
                    sb,
                    168.0,
                    is_light,
                    sb_base,
                    false,
                    self.settings.visual_render_tier,
                    false,
                    0.0,
                    reflect_fp,
                    preserve_underlay,
                );
            } else {
                if !skip_backdrop {
                    self.draw_docked_sidebar_backdrop_surface(r, sb);
                } else if let Some(ref ab) = self.album_bg_expand {
                    // Whisper-thin neutral glass sheen on top of the full-window album color wave
                    // so the wave flows seamlessly across 0..win_w with zero sidebar cutoff!
                    let expand_t = self.album_bg_expand_spring.value.clamp(0.0, 1.0);
                    let sheen_t = if ab.underlay_palette.is_some() {
                        1.0
                    } else {
                        expand_t
                    };
                    if sheen_t > 0.01 {
                        r.fill_rect(sb, Theme::ink(0.025 * sheen_t));
                    }
                }
                r.draw_line(
                    sb.right() - 0.5,
                    sb.y,
                    sb.right() - 0.5,
                    sb.bottom(),
                    if is_light {
                        Color::rgba(0, 0, 0, 0.08)
                    } else {
                        Color::rgba(255, 255, 255, 0.12)
                    },
                    1.0,
                );
            }
        } else {
            if !skip_backdrop {
                r.draw_frosted_sidebar_with_right_reflection(
                    sb,
                    168.0,
                    is_light,
                    Theme::sidebar_opaque(),
                    true,
                    self.settings.visual_render_tier,
                    false,
                    0.0,
                );
            } else {
                r.draw_line(sb.right(), sb.y, sb.right(), sb.bottom(), Theme::separator(), 1.0);
            }
        }
        self.hit_regions.push(HitRegion {
            rect: sb,
            action: UiAction::SwallowClick,
        });

        let layout = std::sync::Arc::clone(self.ui_layout.active(
            self.plugins_ui.effective_safe_mode().bypass_third_party_plugins,
        ));
        let x0 = sb.x;
        let (tb_inset, top_y, btn_h) = self.concentric_top_bar_metrics();
        let pad_x = tb_inset;
        let btn_r = btn_h * 0.5;
        let edit_t = self.sidebar_edit_spring.value.clamp(0.0, 1.0);

        // Top Header Row: Left `编辑` pill + Right Sidebar Collapse Circle (`sb.x`-relative for smooth slide,
        // concentrically inset & 100% horizontally level with the main-panel top bar!)
        if !layout.sidebar.hide_edit {
            let edit_pill = RectF::new(x0 + tb_inset, top_y, 58.0, btn_h);
            let edit_hov = self.sidebar_header_pill_hovered(edit_pill);
            r.draw_liquid_glass_button(
                edit_pill,
                btn_r,
                if self.sidebar_edit_mode {
                    GlassBtnVariant::Tinted(Theme::accent())
                } else {
                    GlassBtnVariant::Regular
                },
                edit_hov,
                self.mouse_down,
                self.mouse_pos,
                self.glass_off(),
            );
            r.draw_text(
                if self.sidebar_edit_mode { "完成" } else { "编辑" },
                edit_pill,
                13.0,
                600,
                if self.sidebar_edit_mode {
                    Color::rgb(255, 255, 255)
                } else {
                    Theme::text_primary()
                },
                TextAlign::Center,
                true,
                false,
            );
            self.hit_regions.push(HitRegion {
                rect: edit_pill,
                action: UiAction::ToggleSidebarEdit,
            });
        }

        if !layout.sidebar.hide_collapse {
            let collapse_btn = RectF::new(sb.right() - tb_inset - btn_h, top_y, btn_h, btn_h);
            let col_hov = self.sidebar_header_pill_hovered(collapse_btn);
            r.draw_liquid_glass_button(
                collapse_btn,
                btn_r,
                GlassBtnVariant::Regular,
                col_hov,
                self.mouse_down,
                self.mouse_pos,
                self.glass_off(),
            );
            r.draw_icon(
                SfIcon::SidebarLeft,
                collapse_btn.inset(8.0, 8.0),
                Theme::text_primary(),
            );
            self.hit_regions.push(HitRegion {
                rect: collapse_btn,
                action: UiAction::ToggleSidebar,
            });
        }

        let mut y = if !layout.sidebar.hide_edit || !layout.sidebar.hide_collapse {
            top_y + btn_h + 12.0
        } else {
            top_y
        };

        // Search Bar Capsule (rounded pill, red magnifying glass + native centered caret & selection)
        if layout.sidebar.hide_search {
            self.search_box_rect = RectF::default();
        } else {
            let sbox = RectF::new(x0 + pad_x, y, sb.w - pad_x * 2.0, 36.0);
            self.draw_music_search_box(r, sbox);
            y += 46.0;
        }

        // Scrollable Sidebar Navigation Items (reserve 58px at bottom for user/settings bar)
        let footer_reserve = if layout.sidebar.hide_footer { 12.0 } else { 58.0 };
        let nav_clip = RectF::new(x0, y, sb.w - 1.0, (sb.h - y - footer_reserve).max(80.0));
        self.sidebar_nav_rect = nav_clip;
        r.push_clip(nav_clip);

        let nav_origin_y = y;
        y -= self.sidebar_scroll_y;

        // Smoothly gliding active-route selection pill (drawn behind sidebar rows!)
        let sel_pill_alpha = self.sidebar_sel_alpha_spring.value.clamp(0.0, 1.0) * (1.0 - edit_t);
        if self.sidebar_sel_initialized && sel_pill_alpha > 0.008 {
            let sel_y = nav_origin_y + self.sidebar_sel_y_spring.value - self.sidebar_scroll_y;
            let sel_pill = RectF::new(x0 + 10.0, sel_y, sb.w - 20.0, 36.0);
            if sel_pill.bottom() >= nav_clip.y && sel_pill.y <= nav_clip.bottom() {
                let sb_sel = Theme::sidebar_selected();
                r.fill_rounded_rect(
                    sel_pill,
                    9.0,
                    sb_sel.with_alpha(sb_sel.a * sel_pill_alpha),
                );
            }
        }

        let mut found_sel_rel_y: Option<f32> = None;
        let is_bili = self.settings.playback_backend == PlaybackBackend::Bilibili;
        let mut drew_any_section = false;

        for &sec_id in &layout.sidebar.sections {
            match sec_id {
                "primary" => {
                    if drew_any_section {
                        y += 12.0;
                    }
                    drew_any_section = true;
                    let radio_lbl =
                        backends::backend_for(self.settings.playback_backend).sidebar_radio_label();
                    let primary_items = [
                        ("home", "主页", SfIcon::House, PageRoute::Home),
                        ("browse", "新发现", SfIcon::Grid, PageRoute::Browse),
                        ("radio", radio_lbl, SfIcon::Radio, PageRoute::Radio),
                        ("viz", "可视化", SfIcon::Visualizer, PageRoute::Visualizer),
                    ];
                    for slot in &layout.sidebar.primary {
                        match slot {
                            crate::plugins::ui_layout::ResolvedSlot::Builtin(key) => {
                                let Some(&(_, label, icon, ref target_route)) =
                                    primary_items.iter().find(|(k, _, _, _)| k == key)
                                else {
                                    continue;
                                };
                                let hidden =
                                    self.settings.hidden_sidebar_keys.iter().any(|k| k == key);
                                if hidden && edit_t <= 0.005 {
                                    continue;
                                }
                                if !hidden
                                    && !self.sidebar_edit_mode
                                    && self.route == *target_route
                                {
                                    found_sel_rel_y = Some(y - nav_origin_y + self.sidebar_scroll_y);
                                }
                                y = self.draw_sidebar_row(
                                    r,
                                    x0,
                                    sb.w,
                                    y,
                                    nav_clip,
                                    key,
                                    label,
                                    icon,
                                    target_route.clone(),
                                    hidden,
                                    1.0,
                                    edit_t,
                                );
                            }
                            crate::plugins::ui_layout::ResolvedSlot::Plugin(btn) => {
                                if self.is_layout_plugin_button_active(&btn.plugin_id) {
                                    y = self.draw_sidebar_plugin_row(
                                        r, x0, sb.w, y, nav_clip, btn, 1.0,
                                    );
                                }
                            }
                        }
                    }
                }
                "library" => {
                    if drew_any_section {
                        y += 12.0;
                    }
                    drew_any_section = true;

        // Collapsible Section: `资料库` (smooth accordion height + continuous chevron rotation!)
        let lib_t = self.sec_library_spring.value.clamp(0.0, 1.0);
        let lib_hdr = RectF::new(x0 + pad_x, y, sb.w - pad_x * 2.0, 28.0);
        if lib_hdr.bottom() >= nav_clip.y && lib_hdr.y <= nav_clip.bottom() {
            let lh_hov = nav_clip.contains(self.mouse_pos.0, self.mouse_pos.1)
                && lib_hdr.contains(self.mouse_pos.0, self.mouse_pos.1);
            let lh_t = self.eval_hover_alpha(fnv1a_hover_key("sb_hdr", "lib"), lh_hov);
            if lh_t > 0.01 {
                let rh = Theme::row_hover();
                r.fill_rounded_rect(
                    RectF::new(x0 + 10.0, lib_hdr.y, sb.w - 20.0, lib_hdr.h),
                    7.0,
                    rh.with_alpha(rh.a * 0.65 * lh_t),
                );
            }
            let hdr_col = Theme::text_muted().lerp(Theme::text_primary(), lh_t * 0.65);
            r.draw_text(
                "资料库",
                RectF::new(lib_hdr.x + 4.0, lib_hdr.y, 120.0, 28.0),
                12.5,
                600,
                hdr_col,
                TextAlign::Left,
                true,
                false,
            );
            r.draw_chevron_morph(
                RectF::new(lib_hdr.right() - 18.0, lib_hdr.y + 7.5, 13.0, 13.0),
                lib_t,
                hdr_col,
            );
            if let Some(clipped) = intersect_rect(lib_hdr, nav_clip) {
                self.hit_regions.push(HitRegion {
                    rect: clipped,
                    action: UiAction::ToggleSectionLibrary,
                });
            }
        }
        y += 30.0;

        if lib_t > 0.004 {
            let lib_items = self.sidebar_library_items_for();
            let lib_slots = if is_bili {
                &layout.sidebar.library_bilibili
            } else {
                &layout.sidebar.library_standard
            };
            let mut full_lib_h = 0.0f32;
            for slot in lib_slots {
                match slot {
                    crate::plugins::ui_layout::ResolvedSlot::Builtin(key) => {
                        if !lib_items.iter().any(|(k, _, _, _)| k == key) {
                            continue;
                        }
                        let hidden = self.settings.hidden_sidebar_keys.iter().any(|k| k == key);
                        if !hidden {
                            full_lib_h += 37.0;
                        } else if edit_t > 0.005 {
                            full_lib_h += 37.0 * edit_t;
                        }
                    }
                    crate::plugins::ui_layout::ResolvedSlot::Plugin(btn) => {
                        if self.is_layout_plugin_button_active(&btn.plugin_id) {
                            full_lib_h += 37.0;
                        }
                    }
                }
            }
            let vis_lib_h = full_lib_h * lib_t;
            let sec_box = RectF::new(x0, y, sb.w - 1.0, vis_lib_h);
            let sec_clip = intersect_rect(sec_box, nav_clip).unwrap_or_default();
            let pushed_sec = lib_t < 0.996;
            if pushed_sec && sec_clip.h > 0.5 {
                r.push_clip(sec_clip);
            }
            let active_clip = if pushed_sec { sec_clip } else { nav_clip };
            let mut inner_y = y - (1.0 - lib_t) * 8.0;
            let row_alpha = lib_t.powf(0.65);

            if !pushed_sec || sec_clip.h > 0.5 {
                for slot in lib_slots {
                    match slot {
                        crate::plugins::ui_layout::ResolvedSlot::Builtin(key) => {
                            let Some(&(_, label, icon, ref target_route)) =
                                lib_items.iter().find(|(k, _, _, _)| k == key)
                            else {
                                continue;
                            };
                            let hidden =
                                self.settings.hidden_sidebar_keys.iter().any(|k| k == key);
                            if hidden && edit_t <= 0.005 {
                                continue;
                            }
                            if !hidden
                                && !self.sidebar_edit_mode
                                && lib_t > 0.45
                                && self.route == *target_route
                            {
                                found_sel_rel_y =
                                    Some(inner_y - nav_origin_y + self.sidebar_scroll_y);
                            }
                            inner_y = self.draw_sidebar_row(
                                r,
                                x0,
                                sb.w,
                                inner_y,
                                active_clip,
                                key,
                                label,
                                icon,
                                target_route.clone(),
                                hidden,
                                row_alpha,
                                edit_t,
                            );
                        }
                        crate::plugins::ui_layout::ResolvedSlot::Plugin(btn) => {
                            if self.is_layout_plugin_button_active(&btn.plugin_id) {
                                inner_y = self.draw_sidebar_plugin_row(
                                    r, x0, sb.w, inner_y, active_clip, btn, row_alpha,
                                );
                            }
                        }
                    }
                }
            }
            if pushed_sec && sec_clip.h > 0.5 {
                r.pop_clip();
            }
            y += vis_lib_h;
        }
                }
                "playlists" => {
                    if drew_any_section {
                        y += 12.0;
                    }
                    drew_any_section = true;

        // Collapsible Section: `播放列表` (`收藏夹` on Bilibili)
        let pl_t = self.sec_playlists_spring.value.clamp(0.0, 1.0);
        let pl_hdr = RectF::new(x0 + pad_x, y, sb.w - pad_x * 2.0, 28.0);
        if pl_hdr.bottom() >= nav_clip.y && pl_hdr.y <= nav_clip.bottom() {
            let show_pl_refresh =
                self.has_sidebar_playlist_credentials(self.settings.playback_backend);
            let ref_btn = RectF::new(pl_hdr.right() - 44.0, pl_hdr.y + 3.0, 22.0, 22.0);
            let ref_hov = show_pl_refresh
                && nav_clip.contains(self.mouse_pos.0, self.mouse_pos.1)
                && ref_btn.contains(self.mouse_pos.0, self.mouse_pos.1);
            let ph_hov = nav_clip.contains(self.mouse_pos.0, self.mouse_pos.1)
                && pl_hdr.contains(self.mouse_pos.0, self.mouse_pos.1)
                && !ref_hov;
            let ph_t = self.eval_hover_alpha(fnv1a_hover_key("sb_hdr", "pls"), ph_hov);
            if ph_t > 0.01 {
                let rh = Theme::row_hover();
                r.fill_rounded_rect(
                    RectF::new(x0 + 10.0, pl_hdr.y, sb.w - 20.0, pl_hdr.h),
                    7.0,
                    rh.with_alpha(rh.a * 0.65 * ph_t),
                );
            }
            let hdr_col = Theme::text_muted().lerp(Theme::text_primary(), ph_t * 0.65);
            let title_max_w = if show_pl_refresh {
                (ref_btn.x - (pl_hdr.x + 4.0) - 6.0).max(60.0)
            } else {
                120.0
            };
            r.draw_text(
                if is_bili { "收藏夹" } else { "播放列表" },
                RectF::new(pl_hdr.x + 4.0, pl_hdr.y, title_max_w, 28.0),
                12.5,
                600,
                hdr_col,
                TextAlign::Left,
                true,
                false,
            );
            if show_pl_refresh {
                let ref_t = self.eval_hover_alpha(fnv1a_hover_key("sb_hdr", "pls_ref"), ref_hov);
                if ref_t > 0.01 {
                    let rh = Theme::row_hover();
                    r.fill_rounded_rect(ref_btn, 6.0, rh.with_alpha(rh.a * 0.90 * ref_t));
                }
                let idle_col =
                    Theme::text_muted().lerp(Theme::text_primary(), ref_t.max(ph_t * 0.45));
                self.draw_refresh_icon_animated(
                    r,
                    &self.sidebar_refresh_anim,
                    ref_btn.inset(5.0, 5.0),
                    idle_col,
                    self.sidebar_playlists_refreshing,
                );
            }
            r.draw_chevron_morph(
                RectF::new(pl_hdr.right() - 18.0, pl_hdr.y + 7.5, 13.0, 13.0),
                pl_t,
                hdr_col,
            );
            if let Some(clipped) = intersect_rect(pl_hdr, nav_clip) {
                self.hit_regions.push(HitRegion {
                    rect: clipped,
                    action: UiAction::ToggleSectionPlaylists,
                });
            }
            if show_pl_refresh {
                if let Some(clipped_ref) = intersect_rect(ref_btn, nav_clip) {
                    self.hit_regions.push(HitRegion {
                        rect: clipped_ref,
                        action: UiAction::RefreshPlaylistsManual,
                    });
                }
            }
        }
        y += 30.0;

        if pl_t > 0.004 {
            let hidden_all = self
                .settings
                .hidden_sidebar_keys
                .iter()
                .any(|k| k == "pl_all")
                || layout.sidebar.is_hidden("pl_all");
            // Zero-copy: borrow `sidebar_playlists` out for the row loop (restored right after)
            // instead of deep-cloning every playlist card each frame.
            let pls_own = std::mem::take(&mut self.sidebar_playlists);
            let pls_extra = self.sidebar_virtual_playlist_extras(&pls_own);
            let primary_count = pls_own
                .iter()
                .filter(|pl| !is_bili || Self::is_bili_sidebar_favorite_card(pl))
                .count();
            let pls_count = primary_count + pls_extra.len();
            let mut full_pl_h = (pls_count as f32) * 37.0;
            if !hidden_all {
                full_pl_h += 37.0;
            } else if edit_t > 0.005 {
                full_pl_h += 37.0 * edit_t;
            }

            let vis_pl_h = full_pl_h * pl_t;
            let sec_box = RectF::new(x0, y, sb.w - 1.0, vis_pl_h);
            let sec_clip = intersect_rect(sec_box, nav_clip).unwrap_or_default();
            let pushed_sec = pl_t < 0.996;
            if pushed_sec && sec_clip.h > 0.5 {
                r.push_clip(sec_clip);
            }
            let active_clip = if pushed_sec { sec_clip } else { nav_clip };
            let mut inner_y = y - (1.0 - pl_t) * 8.0;
            let row_alpha = pl_t.powf(0.65);

            if !pushed_sec || sec_clip.h > 0.5 {
                if !hidden_all || edit_t > 0.005 {
                    if !hidden_all
                        && !self.sidebar_edit_mode
                        && pl_t > 0.45
                        && self.route == PageRoute::LibPlaylists
                    {
                        found_sel_rel_y = Some(inner_y - nav_origin_y + self.sidebar_scroll_y);
                    }
                    inner_y = self.draw_sidebar_row(
                        r,
                        x0,
                        sb.w,
                        inner_y,
                        active_clip,
                        "pl_all",
                        if is_bili { "所有收藏夹" } else { "所有播放列表" },
                        SfIcon::PlaylistGrid,
                        PageRoute::LibPlaylists,
                        hidden_all,
                        row_alpha,
                        edit_t,
                    );
                }

                for pl in pls_own
                    .iter()
                    .filter(|pl| !is_bili || Self::is_bili_sidebar_favorite_card(pl))
                    .chain(pls_extra.iter())
                {
                    if let Some(sel_y) = self.draw_sidebar_playlist_entry_row(
                        r,
                        x0,
                        sb.w,
                        inner_y,
                        nav_origin_y,
                        active_clip,
                        pl,
                        pl_t,
                        row_alpha,
                    ) {
                        found_sel_rel_y = Some(sel_y);
                    }
                    inner_y += 37.0;
                }
            }
            self.sidebar_playlists = pls_own;
            if pushed_sec && sec_clip.h > 0.5 {
                r.pop_clip();
            }
            y += vis_pl_h;
        }
                }
                "bili_seasons" => {
        // Bilibili-only separate collapsible section: `订阅的合集` (multi-episode `>= 2` only)
        if is_bili {
            if drew_any_section {
                y += 12.0;
            }
            drew_any_section = true;
            let bs_t = self.sec_bili_seasons_spring.value.clamp(0.0, 1.0);
            let bs_hdr = RectF::new(x0 + pad_x, y, sb.w - pad_x * 2.0, 28.0);
            if bs_hdr.bottom() >= nav_clip.y && bs_hdr.y <= nav_clip.bottom() {
                let bh_hov = nav_clip.contains(self.mouse_pos.0, self.mouse_pos.1)
                    && bs_hdr.contains(self.mouse_pos.0, self.mouse_pos.1);
                let bh_t = self.eval_hover_alpha(fnv1a_hover_key("sb_hdr", "bili_seasons"), bh_hov);
                if bh_t > 0.01 {
                    let rh = Theme::row_hover();
                    r.fill_rounded_rect(
                        RectF::new(x0 + 10.0, bs_hdr.y, sb.w - 20.0, bs_hdr.h),
                        7.0,
                        rh.with_alpha(rh.a * 0.65 * bh_t),
                    );
                }
                let hdr_col = Theme::text_muted().lerp(Theme::text_primary(), bh_t * 0.65);
                r.draw_text(
                    "订阅的合集",
                    RectF::new(bs_hdr.x + 4.0, bs_hdr.y, 136.0, 28.0),
                    12.5,
                    600,
                    hdr_col,
                    TextAlign::Left,
                    true,
                    false,
                );
                r.draw_chevron_morph(
                    RectF::new(bs_hdr.right() - 18.0, bs_hdr.y + 7.5, 13.0, 13.0),
                    bs_t,
                    hdr_col,
                );
                if let Some(clipped) = intersect_rect(bs_hdr, nav_clip) {
                    self.hit_regions.push(HitRegion {
                        rect: clipped,
                        action: UiAction::ToggleSectionBiliSeasons,
                    });
                }
            }
            y += 30.0;

            if bs_t > 0.004 {
                let pls_own = std::mem::take(&mut self.sidebar_playlists);
                let season_count = pls_own
                    .iter()
                    .filter(|pl| Self::is_valid_bili_sidebar_season_card(pl))
                    .count();
                let full_bs_h = if season_count == 0 {
                    32.0
                } else {
                    (season_count as f32) * 37.0
                };
                let vis_bs_h = full_bs_h * bs_t;
                let sec_box = RectF::new(x0, y, sb.w - 1.0, vis_bs_h);
                let sec_clip = intersect_rect(sec_box, nav_clip).unwrap_or_default();
                let pushed_sec = bs_t < 0.996;
                if pushed_sec && sec_clip.h > 0.5 {
                    r.push_clip(sec_clip);
                }
                let active_clip = if pushed_sec { sec_clip } else { nav_clip };
                let mut inner_y = y - (1.0 - bs_t) * 8.0;
                let row_alpha = bs_t.powf(0.65);
                if !pushed_sec || sec_clip.h > 0.5 {
                    if season_count == 0 {
                        let empty_r = RectF::new(x0 + 18.0, inner_y, sb.w - 36.0, 30.0);
                        if empty_r.bottom() >= active_clip.y && empty_r.y <= active_clip.bottom() {
                            r.draw_text(
                                "暂无订阅的合集",
                                empty_r,
                                12.2,
                                400,
                                Theme::text_muted().with_alpha(0.85 * row_alpha),
                                TextAlign::Left,
                                true,
                                false,
                            );
                        }
                    } else {
                        for pl in pls_own
                            .iter()
                            .filter(|pl| Self::is_valid_bili_sidebar_season_card(pl))
                        {
                            if let Some(sel_y) = self.draw_sidebar_playlist_entry_row(
                                r,
                                x0,
                                sb.w,
                                inner_y,
                                nav_origin_y,
                                active_clip,
                                pl,
                                bs_t,
                                row_alpha,
                            ) {
                                found_sel_rel_y = Some(sel_y);
                            }
                            inner_y += 37.0;
                        }
                    }
                }
                self.sidebar_playlists = pls_own;
                if pushed_sec && sec_clip.h > 0.5 {
                    r.pop_clip();
                }
                y += vis_bs_h;
            }
        }
                }
                _ => {}
            }
        }

        // Update sliding selection pill spring target!
        if let Some(rel_y) = found_sel_rel_y {
            if !self.sidebar_sel_initialized
                || self.sidebar_sel_alpha_spring.value < 0.08
                || self.settings.reduce_motion
            {
                self.sidebar_sel_y_spring.snap(rel_y);
                self.sidebar_sel_initialized = true;
            } else {
                self.sidebar_sel_y_spring.target = rel_y;
            }
            self.sidebar_sel_alpha_spring.target = 1.0;
            if self.settings.reduce_motion {
                self.sidebar_sel_alpha_spring.snap(1.0);
            }
        } else {
            self.sidebar_sel_alpha_spring.target = 0.0;
            if self.settings.reduce_motion {
                self.sidebar_sel_alpha_spring.snap(0.0);
            }
        }

        let nav_total_h = (y + self.sidebar_scroll_y) - nav_origin_y + 8.0;
        self.sidebar_max_scroll_y = (nav_total_h - nav_clip.h).max(0.0);
        if self.sidebar_scroll_target_y > self.sidebar_max_scroll_y {
            self.sidebar_scroll_target_y = self.sidebar_max_scroll_y;
        }
        if self.sidebar_scroll_y > self.sidebar_max_scroll_y {
            self.sidebar_scroll_y = self.sidebar_max_scroll_y;
        }

        r.pop_clip();

        // Bottom Account / Settings Footer (`sb.x`-relative) with concentric bottom-left corner radius
        if layout.sidebar.hide_footer {
            return;
        }
        let foot = RectF::new(
            x0 + SIDEBAR_FOOTER_MARGIN,
            sb.bottom() - SIDEBAR_FOOTER_H - SIDEBAR_FOOTER_MARGIN,
            sb.w - SIDEBAR_FOOTER_MARGIN * 2.0,
            SIDEBAR_FOOTER_H,
        );
        let foot_radii = self.sidebar_footer_corner_radii(is_floating);
        let is_set = self.route == PageRoute::Settings;
        let has_playback_err = self.playback_mismatch_unread_count > 0;
        let foot_hov = foot.contains(self.mouse_pos.0, self.mouse_pos.1);
        let foot_hov_t = self.eval_hover_alpha(fnv1a_hover_key("sb_foot", "settings"), foot_hov);
        if has_playback_err {
            let err_bg = if is_set {
                Theme::accent().with_alpha(0.22)
            } else {
                Theme::accent().with_alpha(0.13 + 0.08 * foot_hov_t)
            };
            r.fill_asymmetric_rounded_rect(foot, foot_radii, err_bg);
            r.stroke_asymmetric_rounded_rect(foot, foot_radii, Theme::accent().with_alpha(0.45), 1.0);
        } else if is_set {
            r.fill_asymmetric_rounded_rect(foot, foot_radii, Theme::sidebar_selected());
        } else if foot_hov_t > 0.004 {
            let rh = Theme::row_hover();
            r.fill_asymmetric_rounded_rect(
                foot,
                foot_radii,
                rh.with_alpha(rh.a * foot_hov_t),
            );
        }

        let av_cx = foot.x + 22.0;
        let av_cy = foot.center_y();
        let be = self.settings.playback_backend;
        let av_bg = match be {
            PlaybackBackend::AppleMusicNative => Color::rgb(98, 92, 168),
            PlaybackBackend::AppleMusicWeb => Color::rgb(218, 44, 72),
            PlaybackBackend::NetEase => Color::rgb(214, 48, 49),
            PlaybackBackend::QQMusic => Color::rgb(26, 168, 82),
            PlaybackBackend::KuGou => Color::rgb(12, 143, 255),
            PlaybackBackend::Local => Color::rgb(20, 184, 166),
            PlaybackBackend::Bilibili => Color::rgb(251, 114, 153),
            PlaybackBackend::Spotify => Color::rgb(29, 185, 84),
            PlaybackBackend::CustomSource => Color::rgb(124, 58, 237),
            PlaybackBackend::ExternalSmtc => Color::rgb(36, 138, 198),
        };
        r.fill_circle(av_cx, av_cy, 14.0, av_bg);
        if has_playback_err {
            r.stroke_circle(av_cx, av_cy, 14.5, Theme::accent().with_alpha(0.80), 1.25);
        }
        let av_glyph: String = match be {
            PlaybackBackend::NetEase => "云".to_string(),
            PlaybackBackend::QQMusic => "Q".to_string(),
            PlaybackBackend::KuGou => "K".to_string(),
            PlaybackBackend::Local => "本".to_string(),
            PlaybackBackend::Bilibili => "B".to_string(),
            PlaybackBackend::Spotify => "S".to_string(),
            PlaybackBackend::AppleMusicWeb => "W".to_string(),
            PlaybackBackend::CustomSource => "源".to_string(),
            PlaybackBackend::ExternalSmtc => "S".to_string(),
            PlaybackBackend::AppleMusicNative => {
                if let Some(ref name) = self.official_account.display_name {
                    name.chars().next().map(|c| c.to_string()).unwrap_or_else(|| "♫".to_string())
                } else if self.settings.user_token.is_empty() {
                    "A".to_string()
                } else {
                    "♫".to_string()
                }
            }
        };
        r.draw_text(
            &av_glyph,
            RectF::new(av_cx - 14.0, av_cy - 14.0, 28.0, 28.0),
            12.5,
            700,
            Color::rgb(255, 255, 255),
            TextAlign::Center,
            true,
            false,
        );
        if has_playback_err {
            let badge_cx = av_cx + 10.0;
            let badge_cy = av_cy - 10.0;
            r.fill_circle(badge_cx, badge_cy, 6.2, Theme::sidebar_opaque());
            r.fill_circle(badge_cx, badge_cy, 4.6, Theme::accent());
        }

        let acct_label = match be {
            PlaybackBackend::NetEase => {
                if !self.settings.netease_nickname.is_empty() {
                    format!("网易云 · {}", self.settings.netease_nickname)
                } else {
                    "网易云音乐 · 设置".to_string()
                }
            }
            PlaybackBackend::QQMusic => {
                if !self.settings.qq_nickname.is_empty() {
                    format!("QQ 音乐 · {}", self.settings.qq_nickname)
                } else {
                    "QQ 音乐 · 设置".to_string()
                }
            }
            PlaybackBackend::KuGou => {
                if !self.settings.kugou_nickname.is_empty() {
                    format!("酷狗 · {}", self.settings.kugou_nickname)
                } else {
                    "酷狗音乐 · 设置".to_string()
                }
            }
            PlaybackBackend::Local => {
                if !self.settings.local_sources.is_empty() {
                    format!("本地/NAS · {} 个源", self.settings.local_sources.len())
                } else {
                    "本地与 NAS · 添加目录".to_string()
                }
            }
            PlaybackBackend::Bilibili => {
                if !self.settings.bili_nickname.is_empty() {
                    format!("B 站 · {}", self.settings.bili_nickname)
                } else {
                    "B 站音频 · 设置".to_string()
                }
            }
            PlaybackBackend::Spotify => {
                if !self.settings.spotify_display_name.is_empty() {
                    format!("Spotify · {}", self.settings.spotify_display_name)
                } else {
                    "Spotify · 设置".to_string()
                }
            }
            PlaybackBackend::AppleMusicWeb => {
                format!("AM 网页端 · {}", self.settings.storefront.to_uppercase())
            }
            PlaybackBackend::CustomSource => {
                if let Some(act) = self.custom_source_ui.registry.active_source() {
                    format!("自定义音源 · {}", act.meta.name)
                } else {
                    "自定义音源 · 导入脚本".to_string()
                }
            }
            PlaybackBackend::ExternalSmtc => "外置 SMTC · 设置".to_string(),
            PlaybackBackend::AppleMusicNative => {
                if let Some(ref name) = self.official_account.display_name {
                    format!("{name} · {}", self.settings.storefront.to_uppercase())
                } else if !self.settings.user_token.is_empty() || self.official_account.signed_in {
                    format!("个人资料库 · {}", self.settings.storefront.to_uppercase())
                } else {
                    format!("偏好设置 ({})", self.settings.storefront.to_uppercase())
                }
            }
        };
        if has_playback_err {
            let err_sub = if self.playback_mismatch_unread_count > 1 {
                format!("出现错误 ({}) · 点击查看", self.playback_mismatch_unread_count)
            } else {
                "出现播放错误 · 点击查看".to_string()
            };
            r.draw_text(
                &acct_label,
                RectF::new(foot.x + 44.0, foot.y + 4.0, foot.w - 72.0, 19.0),
                12.8,
                500,
                Theme::text_primary(),
                TextAlign::Left,
                true,
                false,
            );
            r.draw_text(
                &err_sub,
                RectF::new(foot.x + 44.0, foot.y + 22.0, foot.w - 72.0, 17.0),
                11.0,
                600,
                if Theme::is_light() {
                    Color::rgb(215, 0, 21)
                } else {
                    Color::rgb(255, 105, 97)
                },
                TextAlign::Left,
                true,
                false,
            );
        } else {
            r.draw_text(
                &acct_label,
                RectF::new(foot.x + 44.0, foot.y, foot.w - 74.0, foot.h),
                13.5,
                500,
                Theme::text_primary(),
                TextAlign::Left,
                true,
                false,
            );
        }
        r.draw_icon(
            SfIcon::Gear,
            RectF::new(foot.right() - 26.0, foot.center_y() - 8.5, 17.0, 17.0),
            if has_playback_err {
                if Theme::is_light() {
                    Color::rgb(215, 0, 21)
                } else {
                    Color::rgb(255, 105, 97)
                }
            } else {
                Theme::text_secondary()
            },
        );
        self.hit_regions.push(HitRegion {
            rect: foot,
            action: if has_playback_err || !self.recent_playback_mismatches.is_empty() {
                UiAction::OpenSettingsToDiagnostics
            } else {
                UiAction::Navigate(PageRoute::Settings)
            },
        });
    }

    // ========================================================================
    // Borderless Fullscreen Mode (Lyrics Overlay & Visualizer Page)
    // ========================================================================

    /// Fullscreen is eligible ONLY when the Lyrics overlay OR the Visualizer page is active.
    #[inline]
    pub fn can_enter_fullscreen(&self) -> bool {
        self.show_lyrics_overlay
            || self.bili_video_stage.open
            || self.route == PageRoute::Visualizer
    }

    /// Enters or exits borderless fullscreen mode cleanly.
    /// - Refuses entering fullscreen on ineligible routes (`!can_enter_fullscreen()`).
    /// - Mutually exclusive with Minimal Mode: entering fullscreen exits Minimal Mode first.
    /// - Posts `WM_APP_SYNC_FULLSCREEN_WINDOW` so `wnd_proc` applies Win32 placement safely outside `WIN_CTX`.
    pub fn set_fullscreen_mode(&mut self, enable: bool) -> bool {
        let _ = self.cancel_pending_minimize_transition();
        if enable {
            if !self.can_enter_fullscreen() {
                return false;
            }
            if self.is_window_fullscreen {
                return true;
            }
            if self.minimal_mode {
                self.set_minimal_mode(false);
            }
            self.is_window_fullscreen = true;
            self.show_queue_popover = false;
            self.show_more_popover = false;
            self.show_output_device_popover = false;
            self.context_menu = None;
            self.narrow_sidebar_overlay_open = false;
            self.search_focused = false;
            self.backdrop_fp.valid = false;
            let now = Instant::now();
            self.last_mouse_move_at = now;
            self.last_user_interaction_at = now;
            self.immersive_viz_hud_alpha = 1.0;
            self.lyrics_view.is_fullscreen = true;
            self.lyrics_view.on_viewport_changed();
        } else {
            if !self.is_window_fullscreen {
                return false;
            }
            self.is_window_fullscreen = false;
            self.backdrop_fp.valid = false;
            let now = Instant::now();
            self.last_mouse_move_at = now;
            self.last_user_interaction_at = now;
            self.immersive_viz_hud_alpha = 1.0;
            self.lyrics_view.is_fullscreen = false;
            self.lyrics_view.on_viewport_changed();
        }
        if self.wake_hwnd != 0 {
            unsafe {
                let hw = windows::Win32::Foundation::HWND(
                    self.wake_hwnd as *mut std::ffi::c_void,
                );
                let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                    Some(hw),
                    WM_APP_SYNC_FULLSCREEN_WINDOW,
                    windows::Win32::Foundation::WPARAM(usize::from(enable)),
                    windows::Win32::Foundation::LPARAM(0),
                );
            }
        }
        true
    }

    /// Toggles borderless fullscreen mode. Always allows exiting; only enters on Lyrics or Visualizer.
    pub fn toggle_fullscreen(&mut self) -> bool {
        if self.is_window_fullscreen {
            self.set_fullscreen_mode(false)
        } else {
            self.set_fullscreen_mode(true)
        }
    }

    /// Automatically exits fullscreen if the user navigated away from BOTH Lyrics overlay and Visualizer.
    #[inline]
    pub fn sync_fullscreen_eligibility(&mut self) {
        if self.is_window_fullscreen && !self.can_enter_fullscreen() {
            let _ = self.set_fullscreen_mode(false);
        }
    }

    // ========================================================================
    // Minimal Mode (Compact Sidebar-Width Square Window: Sidebar/List + Bottom Now Playing Bar)
    // ========================================================================

    pub fn set_minimal_mode(&mut self, enable: bool) {
        let _ = self.cancel_pending_minimize_transition();
        if self.minimal_mode == enable {
            return;
        }
        if enable && self.is_window_fullscreen {
            let _ = self.set_fullscreen_mode(false);
        }
        self.minimal_mode = enable;
        if enable {
            self.show_lyrics_overlay = false;
            self.lyrics_open_spring.snap(0.0);
            self.show_queue_popover = false;
            self.show_more_popover = false;
            self.context_menu = None;
            self.narrow_sidebar_overlay_open = false;
            self.search_focused = false;
            self.minimal_nav_stack = vec![MinimalNavPage::Root];
            // Default Minimal Mode sections: Discover collapsed, Library collapsed, Playlists expanded!
            self.minimal_sec_discover_open = false;
            self.minimal_sec_library_open = false;
            self.minimal_sec_playlists_open = true;
            self.minimal_sec_bili_seasons_open = true;
            self.minimal_sec_discover_spring.snap(0.0);
            self.minimal_sec_library_spring.snap(0.0);
            self.minimal_sec_playlists_spring.snap(1.0);
            self.minimal_sec_bili_seasons_spring.snap(1.0);
            self.minimal_scroll_y = 0.0;
            self.minimal_scroll_target_y = 0.0;
            self.minimal_scroll_vel_y = 0.0;
            self.minimal_max_scroll_y = 0.0;
            self.motion_art.sync_visible_urls(&[]);
            self.motion_art.sync_prefetch_urls(&[]);
            if self.sidebar_playlists.is_empty() && self.wake_hwnd != 0 {
                self.fetch_sidebar_playlists();
            }
        } else {
            self.minimal_pill_rect = RectF::default();
            if matches!(
                self.context_menu.as_ref().map(|c| &c.target),
                Some(ContextMenuTarget::MinimalNowPlaying)
            ) {
                self.context_menu = None;
            }
            while self.nav_history.last().is_some_and(|e| e.route == self.route) {
                self.nav_history.pop();
            }
        }
        if self.wake_hwnd != 0 {
            unsafe {
                let hw = windows::Win32::Foundation::HWND(
                    self.wake_hwnd as *mut std::ffi::c_void,
                );
                let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                    Some(hw),
                    WM_APP_SYNC_MINIMAL_WINDOW,
                    windows::Win32::Foundation::WPARAM(usize::from(enable)),
                    windows::Win32::Foundation::LPARAM(0),
                );
            }
        }
    }

    pub fn minimal_current_page(&self) -> MinimalNavPage {
        self.minimal_nav_stack
            .last()
            .cloned()
            .unwrap_or(MinimalNavPage::Root)
    }

    pub fn minimal_open_route(&mut self, target_route: PageRoute) {
        let same_route = self.route == target_route;
        // Strictly isolated from main-window `nav_history` (`record_history = false`)!
        self.navigate_to_internal(target_route.clone(), false);
        // If `navigate_to_internal` returned early because `self.route == target_route`, still ensure data is loaded!
        if same_route && self.wake_hwnd != 0 {
            match &target_route {
                PageRoute::Home | PageRoute::Browse => {
                    if self.home_shelves.is_empty() && self.browse_shelves.is_empty() {
                        self.fetch_home_charts();
                    }
                }
                PageRoute::Radio => {
                    if self.radio_shelves.is_empty() && self.radio_cards.is_empty() {
                        self.fetch_radio_mixes();
                    }
                }
                PageRoute::LibRecent
                | PageRoute::LibArtists
                | PageRoute::LibAlbums
                | PageRoute::LibSongs
                | PageRoute::LibForYou
                | PageRoute::LibDownloads
                | PageRoute::LibPlaylists => {
                    self.fetch_library_route(&target_route);
                }
                PageRoute::LocalMusic => {
                    if self.local_songs.is_empty()
                        && !self.settings.local_sources.is_empty()
                        && !self.local_scanning
                    {
                        self.scan_local_library(false);
                    }
                }
                PageRoute::ContainerDetail {
                    kind,
                    id,
                    title_hint,
                } => {
                    if self.detail_data.as_ref().map(|d| d.id.as_str()) != Some(id.as_str()) {
                        self.fetch_container_detail(kind.clone(), id.clone(), title_hint.clone());
                    }
                }
                _ => {}
            }
        }
        let next_page = MinimalNavPage::List(target_route);
        if self.minimal_nav_stack.last() != Some(&next_page) {
            self.minimal_nav_stack.push(next_page);
            if self.minimal_nav_stack.len() > 16 {
                self.minimal_nav_stack.remove(1);
            }
        }
        self.minimal_scroll_y = 0.0;
        self.minimal_scroll_target_y = 0.0;
        self.minimal_scroll_vel_y = 0.0;
    }

    pub fn minimal_navigate_back(&mut self) {
        self.cache_current_detail_for_history();
        if self.minimal_nav_stack.len() > 1 {
            self.minimal_nav_stack.pop();
        }
        self.minimal_scroll_y = 0.0;
        self.minimal_scroll_target_y = 0.0;
        self.minimal_scroll_vel_y = 0.0;
        if let MinimalNavPage::List(route) = self.minimal_current_page() {
            if let PageRoute::ContainerDetail {
                ref kind,
                ref id,
                ref title_hint,
            } = route
            {
                if self.detail_data.as_ref().map(|d| d.id.as_str()) != Some(id.as_str()) {
                    let be = self.settings.playback_backend;
                    let hist_key = Self::detail_cache_key(be, kind, id);
                    let cached = self.get_detail_history_cache(&hist_key).or_else(|| {
                        if self.settings.page_cache_enabled {
                            self.get_detail_mem_cache_with_meta(kind, id)
                                .map(|(d, m, _)| (d, m))
                        } else {
                            None
                        }
                    });
                    if let Some((det, meta)) = cached {
                        self.pending_detail_id = id.clone();
                        self.pending_detail_title = title_hint.clone();
                        self.pending_detail_artwork = det.artwork_url.clone();
                        self.pending_detail_motion_url = det.motion_video_url.clone();
                        self.detail_data = Some(det);
                        self.apply_detail_extra_meta(meta);
                        self.detail_data_rev = self.detail_data_rev.wrapping_add(1);
                        self.detail_loading = false;
                    } else if self.wake_hwnd != 0 {
                        self.reload_detail_for_route(&route);
                    }
                }
            }
            self.route = route;
        }
    }

    pub(in crate::app_ui) fn minimal_route_title(&self, route: &PageRoute) -> String {
        let is_bili = self.settings.playback_backend == PlaybackBackend::Bilibili;
        match route {
            PageRoute::Home => "主页".to_string(),
            PageRoute::Browse => "新发现".to_string(),
            PageRoute::Radio => backends::backend_for(self.settings.playback_backend)
                .sidebar_radio_label()
                .to_string(),
            PageRoute::LibRecent => if is_bili { "历史记录" } else { "最近添加" }.to_string(),
            PageRoute::LibArtists => if is_bili { "我的关注" } else { "艺人" }.to_string(),
            PageRoute::LibAlbums => if is_bili { "动态" } else { "专辑" }.to_string(),
            PageRoute::LibSongs => "歌曲".to_string(),
            PageRoute::LibForYou => backends::backend_for(self.settings.playback_backend)
                .sidebar_for_you_label()
                .to_string(),
            PageRoute::LibDownloads => "已下载".to_string(),
            PageRoute::LocalMusic => "本地音乐".to_string(),
            PageRoute::LibPlaylists => if is_bili { "收藏夹" } else { "播放列表" }.to_string(),
            PageRoute::ContainerDetail { id, title_hint, .. } => {
                if let Some(ref d) = self.detail_data {
                    if d.id == *id && !d.title.is_empty() {
                        return d.title.clone();
                    }
                }
                if !title_hint.is_empty() {
                    title_hint.clone()
                } else {
                    if is_bili { "收藏夹" } else { "播放列表" }.to_string()
                }
            }
            _ => "AM Light".to_string(),
        }
    }

    pub(in crate::app_ui) fn draw_music_search_box(&mut self, r: &mut D2DRenderer, sbox: RectF) {
        self.search_box_rect = sbox;
        r.fill_rounded_rect(sbox, 18.0, Theme::sidebar_pill());
        if self.search_focused {
            r.stroke_rounded_rect(sbox, 18.0, Theme::accent().with_alpha(0.70), 1.2);
        }
        r.draw_icon(
            SfIcon::Search,
            RectF::new(sbox.x + 12.0, sbox.y + 9.5, 17.0, 17.0),
            Theme::accent(),
        );

        let text_vp = RectF::new(sbox.x + 36.0, sbox.y, (sbox.w - 64.0).max(24.0), sbox.h);
        self.search_cursor = self.clamp_search_byte_idx(self.search_cursor);
        if self.search_char_xs_query != self.search_query {
            self.search_char_xs = r.compute_single_line_char_xs(&self.search_query, 14.0, 400);
            self.search_char_xs_query = self.search_query.clone();
        }
        let total_text_w = self.search_char_xs.last().map(|&(_, x)| x).unwrap_or(0.0);
        let caret_rel_x = self.search_byte_to_x(self.search_cursor);

        // Keep horizontal scroll tracking caret cleanly inside text viewport
        let max_scroll = (total_text_w - text_vp.w + 6.0).max(0.0);
        if total_text_w <= text_vp.w - 4.0 {
            self.search_scroll_x = 0.0;
        } else {
            if caret_rel_x - self.search_scroll_x > text_vp.w - 6.0 {
                self.search_scroll_x = caret_rel_x - (text_vp.w - 6.0);
            } else if caret_rel_x - self.search_scroll_x < 2.0 {
                self.search_scroll_x = (caret_rel_x - 2.0).max(0.0);
            }
            self.search_scroll_x = self.search_scroll_x.clamp(0.0, max_scroll);
        }

        r.push_clip(text_vp);
        if self.search_query.is_empty() {
            r.draw_text(
                "搜索",
                text_vp,
                14.0,
                400,
                if self.search_focused {
                    Theme::text_muted()
                } else {
                    Theme::text_secondary()
                },
                TextAlign::Left,
                true,
                false,
            );
        } else {
            if self.search_focused {
                if let Some((s0, s1)) = self.search_selection_range() {
                    let sx0 = text_vp.x + self.search_byte_to_x(s0) - self.search_scroll_x;
                    let sx1 = text_vp.x + self.search_byte_to_x(s1) - self.search_scroll_x;
                    let sel_h = 20.0;
                    let sel_y = sbox.y + (sbox.h - sel_h) * 0.5;
                    r.fill_rounded_rect(
                        RectF::new(sx0, sel_y, (sx1 - sx0).max(2.0), sel_h),
                        4.0,
                        Theme::accent().with_alpha(0.38),
                    );
                }
            }
            let draw_w = total_text_w.max(text_vp.w) + 12.0;
            r.draw_text(
                &self.search_query,
                RectF::new(text_vp.x - self.search_scroll_x, text_vp.y, draw_w, text_vp.h),
                14.0,
                400,
                Theme::text_primary(),
                TextAlign::Left,
                true,
                false,
            );
        }

        // Crisp vertically centered geometric caret bar (never uses off-baseline ASCII `|`!)
        if self.search_focused {
            let caret_h = 17.0f32;
            let caret_y = sbox.y + (sbox.h - caret_h) * 0.5;
            let caret_x = (text_vp.x + caret_rel_x - self.search_scroll_x)
                .clamp(text_vp.x, text_vp.right() - 1.6);
            self.search_caret_screen_x = caret_x;
            r.fill_rounded_rect(
                RectF::new(caret_x, caret_y, 1.6, caret_h),
                0.8,
                Theme::accent(),
            );
        }
        r.pop_clip();

        self.hit_regions.push(HitRegion {
            rect: sbox,
            action: UiAction::FocusSearch,
        });
        if !self.search_query.is_empty() {
            let clr = RectF::new(sbox.right() - 28.0, sbox.y + 6.0, 22.0, 24.0);
            r.draw_text(
                "×",
                clr,
                15.0,
                600,
                Theme::text_secondary(),
                TextAlign::Center,
                true,
                false,
            );
            self.hit_regions.push(HitRegion {
                rect: clr,
                action: UiAction::ClearSearch,
            });
        }

    }

    pub(in crate::app_ui) fn draw_minimal_mode_window(&mut self, r: &mut D2DRenderer, win: RectF) {
        // 1. Ambient sidebar-material canvas (matches desktop sidebar aesthetic!)
        if !self.glass_off() {
            r.fill_rect(win, Theme::sidebar_glass());
            r.push_clip(win);
            let p0 = self.lyrics_view.smooth_palette[0];
            let p1 = self.lyrics_view.smooth_palette[1];
            let (g0_a, g1_a) = if Theme::is_light() { (0.08, 0.06) } else { (0.16, 0.13) };
            r.fill_radial_glow(
                win.x + win.w * 0.22,
                win.y + win.h * 0.18,
                win.w * 1.10,
                win.h * 0.45,
                p0.with_alpha(g0_a),
                p0.with_alpha(0.0),
            );
            r.fill_radial_glow(
                win.x + win.w * 0.84,
                win.y + win.h * 0.84,
                win.w * 1.05,
                win.h * 0.45,
                p1.with_alpha(g1_a),
                p1.with_alpha(0.0),
            );
            r.pop_clip();
        } else {
            r.fill_rect(win, Theme::sidebar_opaque());
        }

        // 2. Compact Top Bar (`42 DIP`, empty regions act as HTCAPTION window drag handle!)
        let top_h = 42.0f32;
        let btn_sz = 26.0f32;
        let btn_y = 8.0f32;
        let cls_r = RectF::new(win.right() - 10.0 - btn_sz, btn_y, btn_sz, btn_sz);
        let min_r = RectF::new(cls_r.x - 5.0 - btn_sz, btn_y, btn_sz, btn_sz);
        let exp_r = RectF::new(min_r.x - 5.0 - btn_sz, btn_y, btn_sz, btn_sz);

        for (br, ic, is_close, act) in [
            (exp_r, SfIcon::ExpandWindow, false, UiAction::ToggleMinimalMode),
            (min_r, SfIcon::WinMinimize, false, UiAction::WindowMinimize),
            (cls_r, SfIcon::WinClose, true, UiAction::WindowClose),
        ] {
            let hov = br.contains(self.mouse_pos.0, self.mouse_pos.1);
            r.draw_liquid_glass_button(
                br,
                btn_sz * 0.5,
                if is_close && hov {
                    GlassBtnVariant::Tinted(Theme::accent())
                } else {
                    GlassBtnVariant::Regular
                },
                hov,
                self.mouse_down,
                self.mouse_pos,
                true,
            );
            r.draw_icon(
                ic,
                br.inset(6.5, 6.5),
                if is_close && hov {
                    Color::rgb(255, 255, 255)
                } else if hov {
                    Theme::text_primary()
                } else {
                    Theme::text_secondary()
                },
            );
            self.hit_regions.push(HitRegion {
                rect: br,
                action: act,
            });
        }
        if self.playback_mismatch_unread_count > 0 {
            let dot_cx = exp_r.right() - 3.0;
            let dot_cy = exp_r.y + 3.0;
            r.fill_circle(dot_cx, dot_cy, 4.6, Theme::sidebar_opaque());
            r.fill_circle(dot_cx, dot_cy, 3.4, Theme::accent());
        }

        let cur_page = self.minimal_current_page();
        match &cur_page {
            MinimalNavPage::Root => {
                r.draw_icon(
                    SfIcon::MusicNote,
                    RectF::new(11.0, 14.0, 14.0, 14.0),
                    Theme::accent(),
                );
                r.draw_text(
                    "AM Light",
                    RectF::new(30.0, 8.0, (exp_r.x - 36.0).max(60.0), 26.0),
                    13.0,
                    600,
                    Theme::text_primary(),
                    TextAlign::Left,
                    true,
                    false,
                );
            }
            MinimalNavPage::List(route) => {
                let back_r = RectF::new(10.0, btn_y, btn_sz, btn_sz);
                let back_hov = back_r.contains(self.mouse_pos.0, self.mouse_pos.1);
                r.draw_liquid_glass_button(
                    back_r,
                    btn_sz * 0.5,
                    GlassBtnVariant::Regular,
                    back_hov,
                    self.mouse_down,
                    self.mouse_pos,
                    true,
                );
                r.draw_icon(SfIcon::ChevronLeft, back_r.inset(6.5, 6.5), Theme::text_primary());
                self.hit_regions.push(HitRegion {
                    rect: back_r,
                    action: UiAction::MinimalNavigateBack,
                });
                let title = self.minimal_route_title(route);
                r.draw_text(
                    &title,
                    RectF::new(back_r.right() + 6.0, 8.0, (exp_r.x - back_r.right() - 12.0).max(40.0), 26.0),
                    12.8,
                    600,
                    Theme::text_primary(),
                    TextAlign::Left,
                    true,
                    false,
                );
            }
        }
        r.draw_line(0.0, top_h - 0.5, win.w, top_h - 0.5, Theme::separator(), 1.0);

        // 3. Scrollable Sidebar / List Area extends full height beneath the floating glass pill
        // so scrolled rows & artwork peek softly through the translucent capsule, with generous
        // bottom scroll clearance so the final item can always scroll cleanly above the pill.
        let pill_rect = minimal_now_playing_pill_rect(win);
        self.minimal_pill_rect = pill_rect;
        let list_clip = RectF::new(0.0, top_h, win.w, (win.h - top_h).max(48.0));
        self.minimal_list_rect = list_clip;
        r.push_clip(list_clip);
        let content_h = match cur_page {
            MinimalNavPage::Root => self.draw_minimal_root_sidebar(r, list_clip),
            MinimalNavPage::List(route) => self.draw_minimal_list_view(r, list_clip, &route),
        };
        r.pop_clip();

        let scroll_bottom_pad = MINIMAL_PILL_HEIGHT + MINIMAL_PILL_MARGIN_BOTTOM + 10.0;
        self.minimal_max_scroll_y = (content_h + scroll_bottom_pad - list_clip.h).max(0.0);
        if self.minimal_scroll_target_y > self.minimal_max_scroll_y {
            self.minimal_scroll_target_y = self.minimal_max_scroll_y;
        }
        if self.minimal_scroll_y > self.minimal_max_scroll_y {
            self.minimal_scroll_y = self.minimal_max_scroll_y;
        }

        // 4. Floating Bottom Translucent Glass Capsule (captures live backdrop underneath!)
        let need_minimal_backdrop = self.surface_style().uses_live_backdrop();
        if need_minimal_backdrop {
            r.set_glass_snapshot_x_rois(
                [(0.0, 0.0); 2],
                0,
                Some((pill_rect.x - 4.0, pill_rect.right() + 4.0)),
            );
            r.begin_glass_backdrop_snapshot_strips_ex(
                false,
                0.0,
                pill_rect.h + MINIMAL_PILL_MARGIN_BOTTOM + 18.0,
                None,
                crate::d2d_renderer::BACKDROP_DIRTY_BOTTOM,
            );
        }
        self.draw_minimal_now_playing_bar(r, win);
        if need_minimal_backdrop {
            r.end_glass_backdrop_snapshot();
        }
    }

    pub(in crate::app_ui) fn draw_minimal_section_header(
        &mut self,
        r: &mut D2DRenderer,
        clip: RectF,
        y: f32,
        key: &str,
        label: &str,
        open_t: f32,
        action: UiAction,
    ) -> f32 {
        let hdr = RectF::new(10.0, y, clip.w - 20.0, 26.0);
        if hdr.bottom() >= clip.y && hdr.y <= clip.bottom() {
            let over_pill = self.minimal_pill_rect.contains(self.mouse_pos.0, self.mouse_pos.1);
            let hov = !over_pill
                && clip.contains(self.mouse_pos.0, self.mouse_pos.1)
                && hdr.contains(self.mouse_pos.0, self.mouse_pos.1);
            let ht = self.eval_hover_alpha(fnv1a_hover_key("min_hdr", key), hov);
            if ht > 0.01 {
                let rh = Theme::row_hover();
                r.fill_rounded_rect(
                    hdr,
                    7.0,
                    rh.with_alpha(rh.a * 0.75 * ht),
                );
            }
            let col = Theme::text_muted().lerp(Theme::text_primary(), ht * 0.65);
            r.draw_text(
                label,
                RectF::new(hdr.x + 6.0, hdr.y, hdr.w - 28.0, hdr.h),
                12.2,
                600,
                col,
                TextAlign::Left,
                true,
                false,
            );
            r.draw_chevron_morph(
                RectF::new(hdr.right() - 18.0, hdr.y + 6.5, 12.5, 12.5),
                open_t,
                col,
            );
            if let Some(clipped) = intersect_rect(hdr, clip) {
                self.hit_regions.push(HitRegion {
                    rect: clipped,
                    action,
                });
            }
        }
        y + 28.0
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::app_ui) fn draw_minimal_nav_row(
        &mut self,
        r: &mut D2DRenderer,
        clip: RectF,
        y: f32,
        key: &str,
        label: &str,
        icon: SfIcon,
        alpha: f32,
        action: UiAction,
    ) -> f32 {
        let row = RectF::new(10.0, y, clip.w - 20.0, 32.0);
        if row.bottom() >= clip.y && row.y <= clip.bottom() && clip.h > 0.5 {
            let over_pill = self.minimal_pill_rect.contains(self.mouse_pos.0, self.mouse_pos.1);
            let hov = !over_pill
                && clip.contains(self.mouse_pos.0, self.mouse_pos.1)
                && row.contains(self.mouse_pos.0, self.mouse_pos.1);
            let ht = self.eval_hover_alpha(fnv1a_hover_key("min_row", key), hov);
            if ht > 0.008 {
                let rh = Theme::row_hover();
                r.fill_rounded_rect(
                    row,
                    8.0,
                    rh.with_alpha(rh.a * ht * alpha),
                );
            }
            r.draw_icon(
                icon,
                RectF::new(row.x + 8.0, row.y + 7.5, 17.0, 17.0),
                Theme::accent().with_alpha(alpha),
            );
            r.draw_text(
                label,
                RectF::new(row.x + 32.0, row.y, row.w - 58.0, row.h),
                12.8,
                500,
                Theme::text_primary().with_alpha(alpha),
                TextAlign::Left,
                true,
                false,
            );
            if key == "lib_dl" && self.pending_am_sync_count() > 0 {
                let dot_x = row.right() - 24.0;
                let dot_y = row.center_y();
                r.fill_circle(dot_x, dot_y, 5.8, Theme::accent().with_alpha(0.26 * alpha));
                r.fill_circle(dot_x, dot_y, 3.6, Theme::accent().with_alpha(alpha));
            }
            r.draw_icon(
                SfIcon::ChevronRight,
                RectF::new(row.right() - 16.0, row.y + 10.0, 11.0, 11.0),
                Theme::text_muted().with_alpha(0.65 * alpha),
            );
            if alpha > 0.5 {
                if let Some(clipped) = intersect_rect(row, clip) {
                    self.hit_regions.push(HitRegion {
                        rect: clipped,
                        action,
                    });
                }
            }
        }
        y + 33.0
    }

    pub(in crate::app_ui) fn draw_minimal_root_sidebar(&mut self, r: &mut D2DRenderer, clip: RectF) -> f32 {
        let origin_y = clip.y + 6.0;
        let mut y = origin_y - self.minimal_scroll_y;

        // 1. Collapsible Section: `发现` (default COLLAPSED; integrates 主页 / 新发现 / 广播!)
        let disc_t = self.minimal_sec_discover_spring.value.clamp(0.0, 1.0);
        y = self.draw_minimal_section_header(
            r,
            clip,
            y,
            "discover",
            "发现",
            disc_t,
            UiAction::ToggleMinimalSectionDiscover,
        );
        if disc_t > 0.004 {
            let radio_lbl =
                backends::backend_for(self.settings.playback_backend).sidebar_radio_label();
            let full_h = 3.0 * 33.0;
            let vis_h = full_h * disc_t;
            let sec_clip = intersect_rect(RectF::new(0.0, y, clip.w, vis_h), clip).unwrap_or_default();
            let pushed = disc_t < 0.996;
            if pushed && sec_clip.h > 0.5 {
                r.push_clip(sec_clip);
            }
            let active_clip = if pushed { sec_clip } else { clip };
            let mut iy = y - (1.0 - disc_t) * 6.0;
            let a = disc_t.powf(0.65);
            if !pushed || sec_clip.h > 0.5 {
                for (k, lbl, ic, rt) in [
                    ("home", "主页", SfIcon::House, PageRoute::Home),
                    ("browse", "新发现", SfIcon::Grid, PageRoute::Browse),
                    ("radio", radio_lbl, SfIcon::Radio, PageRoute::Radio),
                ] {
                    iy = self.draw_minimal_nav_row(
                        r,
                        active_clip,
                        iy,
                        k,
                        lbl,
                        ic,
                        a,
                        UiAction::MinimalOpenRoute(rt),
                    );
                }
            }
            if pushed && sec_clip.h > 0.5 {
                r.pop_clip();
            }
            y += vis_h;
        }
        y += 4.0;

        // 2. Collapsible Section: `资料库` (default COLLAPSED!)
        let lib_t = self.minimal_sec_library_spring.value.clamp(0.0, 1.0);
        y = self.draw_minimal_section_header(
            r,
            clip,
            y,
            "library",
            "资料库",
            lib_t,
            UiAction::ToggleMinimalSectionLibrary,
        );
        if lib_t > 0.004 {
            let lib_items = self.sidebar_library_items_for();
            let full_h = (lib_items.len() as f32) * 33.0;
            let vis_h = full_h * lib_t;
            let sec_clip = intersect_rect(RectF::new(0.0, y, clip.w, vis_h), clip).unwrap_or_default();
            let pushed = lib_t < 0.996;
            if pushed && sec_clip.h > 0.5 {
                r.push_clip(sec_clip);
            }
            let active_clip = if pushed { sec_clip } else { clip };
            let mut iy = y - (1.0 - lib_t) * 6.0;
            let a = lib_t.powf(0.65);
            if !pushed || sec_clip.h > 0.5 {
                for (k, lbl, ic, rt) in lib_items {
                    iy = self.draw_minimal_nav_row(
                        r,
                        active_clip,
                        iy,
                        k,
                        lbl,
                        ic,
                        a,
                        UiAction::MinimalOpenRoute(rt),
                    );
                }
            }
            if pushed && sec_clip.h > 0.5 {
                r.pop_clip();
            }
            y += vis_h;
        }
        y += 4.0;

        // 3. Collapsible Section: `播放列表` (`收藏夹` on Bilibili, default EXPANDED!)
        let is_bili = self.settings.playback_backend == PlaybackBackend::Bilibili;
        let pl_t = self.minimal_sec_playlists_spring.value.clamp(0.0, 1.0);
        y = self.draw_minimal_section_header(
            r,
            clip,
            y,
            "playlists",
            if is_bili { "收藏夹" } else { "播放列表" },
            pl_t,
            UiAction::ToggleMinimalSectionPlaylists,
        );
        if pl_t > 0.004 {
            let pls_own = std::mem::take(&mut self.sidebar_playlists);
            let pls_extra = self.sidebar_virtual_playlist_extras(&pls_own);
            let primary_count = pls_own
                .iter()
                .filter(|pl| !is_bili || Self::is_bili_sidebar_favorite_card(pl))
                .count();
            let pls_count = primary_count + pls_extra.len();
            let full_h = if pls_count == 0 {
                34.0
            } else {
                (pls_count as f32) * 33.0
            };
            let vis_h = full_h * pl_t;
            let sec_clip = intersect_rect(RectF::new(0.0, y, clip.w, vis_h), clip).unwrap_or_default();
            let pushed = pl_t < 0.996;
            if pushed && sec_clip.h > 0.5 {
                r.push_clip(sec_clip);
            }
            let active_clip = if pushed { sec_clip } else { clip };
            let mut iy = y - (1.0 - pl_t) * 6.0;
            let a = pl_t.powf(0.65);
            if !pushed || sec_clip.h > 0.5 {
                if pls_count == 0 {
                    r.draw_text(
                        if is_bili { "暂无收藏夹" } else { "暂无播放列表" },
                        RectF::new(16.0, iy, clip.w - 32.0, 30.0),
                        12.0,
                        400,
                        Theme::text_muted().with_alpha(a),
                        TextAlign::Left,
                        true,
                        false,
                    );
                } else {
                    for pl in pls_own
                        .iter()
                        .filter(|pl| !is_bili || Self::is_bili_sidebar_favorite_card(pl))
                        .chain(pls_extra.iter())
                    {
                        self.draw_minimal_playlist_entry_row(r, clip, active_clip, iy, pl, pl_t, a);
                        iy += 33.0;
                    }
                }
            }
            self.sidebar_playlists = pls_own;
            if pushed && sec_clip.h > 0.5 {
                r.pop_clip();
            }
            y += vis_h;
        }

        if is_bili {
            y += 4.0;
            let bs_t = self.minimal_sec_bili_seasons_spring.value.clamp(0.0, 1.0);
            y = self.draw_minimal_section_header(
                r,
                clip,
                y,
                "bili_seasons",
                "订阅的合集",
                bs_t,
                UiAction::ToggleMinimalSectionBiliSeasons,
            );
            if bs_t > 0.004 {
                let pls_own = std::mem::take(&mut self.sidebar_playlists);
                let season_count = pls_own
                    .iter()
                    .filter(|pl| Self::is_valid_bili_sidebar_season_card(pl))
                    .count();
                let full_h = if season_count == 0 {
                    34.0
                } else {
                    (season_count as f32) * 33.0
                };
                let vis_h = full_h * bs_t;
                let sec_clip =
                    intersect_rect(RectF::new(0.0, y, clip.w, vis_h), clip).unwrap_or_default();
                let pushed = bs_t < 0.996;
                if pushed && sec_clip.h > 0.5 {
                    r.push_clip(sec_clip);
                }
                let active_clip = if pushed { sec_clip } else { clip };
                let mut iy = y - (1.0 - bs_t) * 6.0;
                let a = bs_t.powf(0.65);
                if !pushed || sec_clip.h > 0.5 {
                    if season_count == 0 {
                        r.draw_text(
                            "暂无订阅的合集",
                            RectF::new(16.0, iy, clip.w - 32.0, 30.0),
                            12.0,
                            400,
                            Theme::text_muted().with_alpha(a),
                            TextAlign::Left,
                            true,
                            false,
                        );
                    } else {
                        for pl in pls_own
                            .iter()
                            .filter(|pl| Self::is_valid_bili_sidebar_season_card(pl))
                        {
                            self.draw_minimal_playlist_entry_row(
                                r,
                                clip,
                                active_clip,
                                iy,
                                pl,
                                bs_t,
                                a,
                            );
                            iy += 33.0;
                        }
                    }
                }
                self.sidebar_playlists = pls_own;
                if pushed && sec_clip.h > 0.5 {
                    r.pop_clip();
                }
                y += vis_h;
            }
        }

        (y + self.minimal_scroll_y) - origin_y + 12.0
    }

    /// Returns the active backend's sidebar `资料库` navigation items.
    /// Bilibili strictly shows: `历史记录`, `我的关注`, `动态`, `助眠精选`.
    pub(in crate::app_ui) fn sidebar_library_items_for(
        &self,
    ) -> Vec<(&'static str, &'static str, SfIcon, PageRoute)> {
        if self.settings.playback_backend == PlaybackBackend::Bilibili {
            return vec![
                ("bili_lib_history", "历史记录", SfIcon::Clock, PageRoute::LibRecent),
                ("bili_lib_following", "我的关注", SfIcon::PersonSquare, PageRoute::LibArtists),
                ("bili_lib_dynamic", "动态", SfIcon::Sparkles, PageRoute::LibAlbums),
                ("bili_lib_sleep", "助眠精选", SfIcon::Moon, PageRoute::LibForYou),
            ];
        }
        let active_backend = backends::backend_for(self.settings.playback_backend);
        let foryou_lbl = active_backend.sidebar_for_you_label();
        let recent_lbl = active_backend.sidebar_recent_label();
        vec![
            ("lib_recent", recent_lbl, SfIcon::Clock, PageRoute::LibRecent),
            ("lib_artists", "艺人", SfIcon::Mic, PageRoute::LibArtists),
            ("lib_albums", "专辑", SfIcon::Albums, PageRoute::LibAlbums),
            ("lib_songs", "歌曲", SfIcon::MusicNote, PageRoute::LibSongs),
            ("lib_foryou", foryou_lbl, SfIcon::PersonSquare, PageRoute::LibForYou),
            ("lib_local", "本地音乐", SfIcon::Folder, PageRoute::LocalMusic),
            ("lib_dl", "已下载", SfIcon::DownloadCircle, PageRoute::LibDownloads),
        ]
    }

    #[inline]
    pub(in crate::app_ui) fn is_bili_sidebar_favorite_card(pl: &MediaCardItem) -> bool {
        !bilibili_api::is_bili_collection_kind(&pl.kind)
            && pl.kind != "bili-history"
            && pl.kind != "bili-dynamic"
    }

    /// Returns `true` for a Bilibili subscribed collection (`bili-season` / `bili-series`),
    /// guarding against stale pre-update disk-cached single-video (`0` or `1` episode) entries.
    #[inline]
    pub(in crate::app_ui) fn is_valid_bili_sidebar_season_card(pl: &MediaCardItem) -> bool {
        if !bilibili_api::is_bili_collection_kind(&pl.kind) {
            return false;
        }
        let sub = pl.subtitle.trim();
        !(sub.ends_with("· 0 集")
            || sub.ends_with("· 1 集")
            || sub.contains("共 0 集")
            || sub.contains("共 1 集"))
    }

    #[inline]
    fn sidebar_playlist_placeholder_icon(kind: &str) -> SfIcon {
        match kind {
            "am-virtual-playlist" => SfIcon::UploadCloud,
            "bili-toview" => SfIcon::Clock,
            "bili-season" | "bili-series" => SfIcon::Albums,
            _ => SfIcon::Star,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_sidebar_playlist_entry_row(
        &mut self,
        r: &mut D2DRenderer,
        x0: f32,
        sb_w: f32,
        inner_y: f32,
        nav_origin_y: f32,
        active_clip: RectF,
        pl: &MediaCardItem,
        sec_t: f32,
        row_alpha: f32,
    ) -> Option<f32> {
        let row = RectF::new(x0 + 10.0, inner_y, sb_w - 20.0, 36.0);
        let is_sel = !self.sidebar_edit_mode
            && matches!(
                &self.route,
                PageRoute::ContainerDetail { id, .. } if id == &pl.id
            );
        let sel_rel_y = if is_sel && sec_t > 0.45 {
            Some(inner_y - nav_origin_y + self.sidebar_scroll_y)
        } else {
            None
        };
        if row.bottom() >= active_clip.y && row.y <= active_clip.bottom() {
            let is_hov = active_clip.h > 1.0
                && active_clip.contains(self.mouse_pos.0, self.mouse_pos.1)
                && row.contains(self.mouse_pos.0, self.mouse_pos.1);
            let hov_t = self.eval_hover_alpha(fnv1a_hover_key("sb_pl", &pl.id), is_hov);
            if !is_sel && hov_t > 0.005 {
                let rh = Theme::row_hover();
                r.fill_rounded_rect(row, 9.0, rh.with_alpha(rh.a * hov_t * row_alpha));
            }

            let thumb = RectF::new(row.x + 8.0, row.y + 6.0, 24.0, 24.0);
            let mut drew_t = false;
            if let Some(ref u) = pl.artwork_url {
                self.request_artwork_sized(r, u, false, 160);
                drew_t = r.draw_rounded_artwork(u, false, thumb, 5.0, row_alpha);
            }
            if !drew_t {
                let ph_bg = if Theme::is_light() {
                    Color::rgb(232, 232, 238)
                } else {
                    Color::rgb(245, 245, 247)
                };
                r.fill_rounded_rect(thumb, 5.0, ph_bg.with_alpha(row_alpha));
                r.draw_icon(
                    Self::sidebar_playlist_placeholder_icon(&pl.kind),
                    thumb.inset(4.5, 4.5),
                    Theme::accent().with_alpha(row_alpha),
                );
            }

            let pl_pending = self.settings.playback_backend.is_apple_music()
                && self.pending_sync_count_for_playlist(&pl.id) > 0;
            let show_sb_dots = sec_t > 0.55 && hov_t > 0.005;
            let right_reserve = if show_sb_dots && pl_pending {
                76.0
            } else if show_sb_dots || pl_pending {
                64.0
            } else {
                46.0
            };
            r.draw_text(
                &pl.title,
                RectF::new(
                    row.x + 40.0,
                    row.y,
                    (row.w - right_reserve).max(40.0),
                    row.h,
                ),
                13.8,
                if is_sel { 600 } else { 400 },
                Theme::text_primary().with_alpha(row_alpha),
                TextAlign::Left,
                true,
                false,
            );
            if pl_pending {
                let dot_x = if show_sb_dots {
                    row.right() - 34.0
                } else {
                    row.right() - 12.0
                };
                let dot_y = row.center_y();
                r.fill_circle(dot_x, dot_y, 5.5, Theme::accent().with_alpha(0.24 * row_alpha));
                r.fill_circle(dot_x, dot_y, 3.4, Theme::accent().with_alpha(row_alpha));
            }
            let sb_dots_r = RectF::new(row.right() - 26.0, row.y + 6.0, 24.0, 24.0);
            self.maybe_record_live_playlist_ctx_anchor(&pl.id, sb_dots_r);
            let d_hov = show_sb_dots && sb_dots_r.contains(self.mouse_pos.0, self.mouse_pos.1);
            let d_hov_t = self.eval_hover_alpha(fnv1a_hover_key("sb_pl_dots", &pl.id), d_hov);
            if show_sb_dots {
                if d_hov_t > 0.005 {
                    r.fill_rounded_rect(
                        sb_dots_r,
                        12.0,
                        Theme::ink(0.12 * d_hov_t * hov_t * row_alpha),
                    );
                }
                let dots_col = Theme::text_secondary()
                    .lerp(Theme::text_primary(), d_hov_t)
                    .with_alpha(hov_t * row_alpha);
                r.draw_icon(SfIcon::MoreDots, sb_dots_r.inset(4.5, 4.5), dots_col);
            }
            if sec_t > 0.55 {
                if let Some(clipped) = intersect_rect(row, active_clip) {
                    self.hit_regions.push(HitRegion {
                        rect: clipped,
                        action: UiAction::Navigate(PageRoute::ContainerDetail {
                            kind: pl.kind.clone(),
                            id: pl.id.clone(),
                            title_hint: pl.title.clone(),
                        }),
                    });
                }
                if show_sb_dots {
                    if let Some(d_clip) = intersect_rect(sb_dots_r, active_clip) {
                        self.hit_regions.push(HitRegion {
                            rect: d_clip,
                            action: UiAction::OpenPlaylistCardContextMenu {
                                card: pl.clone(),
                                anchor: sb_dots_r,
                            },
                        });
                    }
                }
            }
        }
        sel_rel_y
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_minimal_playlist_entry_row(
        &mut self,
        r: &mut D2DRenderer,
        clip: RectF,
        active_clip: RectF,
        iy: f32,
        pl: &MediaCardItem,
        sec_t: f32,
        a: f32,
    ) {
        let row = RectF::new(10.0, iy, clip.w - 20.0, 32.0);
        if row.bottom() < active_clip.y || row.y > active_clip.bottom() {
            return;
        }
        let over_pill = self
            .minimal_pill_rect
            .contains(self.mouse_pos.0, self.mouse_pos.1);
        let hov = !over_pill
            && active_clip.h > 1.0
            && active_clip.contains(self.mouse_pos.0, self.mouse_pos.1)
            && row.contains(self.mouse_pos.0, self.mouse_pos.1);
        let ht = self.eval_hover_alpha(fnv1a_hover_key("min_pl", &pl.id), hov);
        if ht > 0.006 {
            let rh = Theme::row_hover();
            r.fill_rounded_rect(row, 8.0, rh.with_alpha(rh.a * ht * a));
        }
        let thumb = RectF::new(row.x + 6.0, row.y + 5.0, 22.0, 22.0);
        let mut drew = false;
        if let Some(ref u) = pl.artwork_url {
            self.request_artwork_sized(r, u, false, 160);
            drew = r.draw_rounded_artwork(u, false, thumb, 5.0, a);
        }
        if !drew {
            let ph_bg = if Theme::is_light() {
                Color::rgb(232, 232, 238)
            } else {
                Color::rgb(245, 245, 247)
            };
            r.fill_rounded_rect(thumb, 5.0, ph_bg.with_alpha(a));
            r.draw_icon(
                Self::sidebar_playlist_placeholder_icon(&pl.kind),
                thumb.inset(4.0, 4.0),
                Theme::accent().with_alpha(a),
            );
        }
        let pl_pending = self.settings.playback_backend.is_apple_music()
            && self.pending_sync_count_for_playlist(&pl.id) > 0;
        r.draw_text(
            &pl.title,
            RectF::new(
                row.x + 34.0,
                row.y,
                row.w - if pl_pending { 60.0 } else { 48.0 },
                row.h,
            ),
            12.6,
            400,
            Theme::text_primary().with_alpha(a),
            TextAlign::Left,
            true,
            false,
        );
        if pl_pending {
            let dot_x = row.right() - 24.0;
            let dot_y = row.center_y();
            r.fill_circle(dot_x, dot_y, 5.2, Theme::accent().with_alpha(0.24 * a));
            r.fill_circle(dot_x, dot_y, 3.2, Theme::accent().with_alpha(a));
        }
        r.draw_icon(
            SfIcon::ChevronRight,
            RectF::new(row.right() - 16.0, row.y + 10.0, 11.0, 11.0),
            Theme::text_muted().with_alpha(0.55 * a),
        );
        if sec_t > 0.55 {
            if let Some(clipped) = intersect_rect(row, active_clip) {
                self.hit_regions.push(HitRegion {
                    rect: clipped,
                    action: UiAction::MinimalOpenRoute(PageRoute::ContainerDetail {
                        kind: pl.kind.clone(),
                        id: pl.id.clone(),
                        title_hint: pl.title.clone(),
                    }),
                });
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::app_ui) fn draw_minimal_media_row(
        &mut self,
        r: &mut D2DRenderer,
        clip: RectF,
        y: f32,
        row_key: &str,
        title: &str,
        subtitle: &str,
        artwork_url: Option<&str>,
        is_active: bool,
        show_chevron: bool,
        action: UiAction,
    ) -> f32 {
        let row_h = MINIMAL_ROW_H;
        let row = RectF::new(8.0, y, clip.w - 16.0, row_h);
        if row.bottom() >= clip.y && row.y <= clip.bottom() {
            let over_pill = self.minimal_pill_rect.contains(self.mouse_pos.0, self.mouse_pos.1);
            let hov = !over_pill
                && clip.contains(self.mouse_pos.0, self.mouse_pos.1)
                && row.contains(self.mouse_pos.0, self.mouse_pos.1);
            let ht = self.eval_hover_alpha(fnv1a_hover_key("min_item", row_key), hov);
            if is_active {
                r.fill_rounded_rect(row, 8.0, Theme::row_active());
            } else if ht > 0.008 {
                let rh = Theme::row_hover();
                r.fill_rounded_rect(row, 8.0, rh.with_alpha(rh.a * ht));
            }
            let thumb = RectF::new(row.x + 6.0, row.y + 6.0, 26.0, 26.0);
            let mut drew = false;
            if let Some(u) = artwork_url.filter(|s| !s.is_empty()) {
                self.request_artwork_sized(r, u, false, 160);
                drew = r.draw_rounded_artwork(u, false, thumb, 5.5, 1.0);
            }
            if !drew {
                r.fill_rounded_rect(thumb, 5.5, Theme::control_fill());
                r.draw_icon(
                    SfIcon::MusicNote,
                    thumb.inset(6.0, 6.0),
                    if is_active {
                        Theme::accent()
                    } else {
                        Theme::text_muted()
                    },
                );
            }
            let right_pad = if show_chevron { 18.0 } else { 6.0 };
            let tx = row.x + 38.0;
            let tw = (row.w - 38.0 - right_pad).max(40.0);
            if subtitle.is_empty() {
                r.draw_text(
                    title,
                    RectF::new(tx, row.y, tw, row_h),
                    12.5,
                    if is_active { 600 } else { 500 },
                    if is_active {
                        Theme::accent()
                    } else {
                        Theme::text_primary()
                    },
                    TextAlign::Left,
                    true,
                    false,
                );
            } else {
                r.draw_text(
                    title,
                    RectF::new(tx, row.y + 4.0, tw, 17.0),
                    12.3,
                    if is_active { 600 } else { 500 },
                    if is_active {
                        Theme::accent()
                    } else {
                        Theme::text_primary()
                    },
                    TextAlign::Left,
                    true,
                    false,
                );
                r.draw_text(
                    subtitle,
                    RectF::new(tx, row.y + 20.0, tw, 14.0),
                    10.5,
                    400,
                    Theme::text_secondary(),
                    TextAlign::Left,
                    true,
                    false,
                );
            }
            if show_chevron {
                r.draw_icon(
                    SfIcon::ChevronRight,
                    RectF::new(row.right() - 15.0, row.y + 13.5, 10.5, 10.5),
                    Theme::text_muted().with_alpha(0.55),
                );
            }
            if let Some(clipped) = intersect_rect(row, clip) {
                self.hit_regions.push(HitRegion {
                    rect: clipped,
                    action,
                });
            }
        }
        y + row_h + 2.0
    }

    pub(in crate::app_ui) fn draw_minimal_editorial_list(
        &mut self,
        r: &mut D2DRenderer,
        clip: RectF,
        shelves: &[EditorialShelf],
        fallback_cards: &[MediaCardItem],
        is_loading: bool,
    ) -> f32 {
        let origin_y = clip.y + 6.0;
        let mut y = origin_y - self.minimal_scroll_y;
        let mut drew_any = false;

        for (s_idx, shelf) in shelves.iter().enumerate() {
            if shelf.items.is_empty() {
                continue;
            }
            drew_any = true;
            if !shelf.title.is_empty() {
                let hdr = RectF::new(14.0, y, clip.w - 28.0, 22.0);
                if hdr.bottom() >= clip.y && hdr.y <= clip.bottom() {
                    r.draw_text(
                        &shelf.title,
                        hdr,
                        11.5,
                        600,
                        Theme::text_muted(),
                        TextAlign::Left,
                        true,
                        false,
                    );
                }
                y += 24.0;
            }
            for (i_idx, item) in shelf.items.iter().enumerate() {
                // Off-screen rows: advance layout only (no key/action string allocations).
                if y + MINIMAL_ROW_H < clip.y || y > clip.bottom() {
                    y += MINIMAL_ROW_STRIDE;
                    continue;
                }
                let is_direct = matches!(
                    item.kind.as_str(),
                    "songs" | "song" | "stations" | "station" | "ne-song" | "qq-song" | "kg-song" | "kg-fm"
                );
                let act = if is_direct {
                    UiAction::PlayContainer {
                        kind: if item.play_kind.is_empty() {
                            item.kind.clone()
                        } else {
                            item.play_kind.clone()
                        },
                        id: item.id.clone(),
                        shuffle: false,
                    }
                } else {
                    UiAction::MinimalOpenRoute(PageRoute::ContainerDetail {
                        kind: item.kind.clone(),
                        id: item.id.clone(),
                        title_hint: item.title.clone(),
                    })
                };
                let rk = format!("ed_{s_idx}_{i_idx}_{}", item.id);
                let art = (!item.artwork_url.is_empty()).then_some(item.artwork_url.as_str());
                y = self.draw_minimal_media_row(
                    r,
                    clip,
                    y,
                    &rk,
                    &item.title,
                    &item.subtitle,
                    art,
                    false,
                    !is_direct,
                    act,
                );
            }
            y += 6.0;
        }

        if !drew_any && !fallback_cards.is_empty() {
            drew_any = true;
            for (idx, c) in fallback_cards.iter().enumerate() {
                if y + MINIMAL_ROW_H < clip.y || y > clip.bottom() {
                    y += MINIMAL_ROW_STRIDE;
                    continue;
                }
                let is_direct = matches!(
                    c.kind.as_str(),
                    "songs" | "song" | "stations" | "station" | "ne-song" | "qq-song" | "kg-song" | "kg-fm"
                ) || c.track_input.is_some();
                let act = if let Some(ref tr) = c.track_input {
                    UiAction::PlaySingleTrack(tr.clone())
                } else if is_direct {
                    UiAction::PlayContainer {
                        kind: c.kind.clone(),
                        id: c.id.clone(),
                        shuffle: false,
                    }
                } else {
                    UiAction::MinimalOpenRoute(PageRoute::ContainerDetail {
                        kind: c.kind.clone(),
                        id: c.id.clone(),
                        title_hint: c.title.clone(),
                    })
                };
                let rk = format!("fb_{idx}_{}", c.id);
                y = self.draw_minimal_media_row(
                    r,
                    clip,
                    y,
                    &rk,
                    &c.title,
                    &c.subtitle,
                    c.artwork_url.as_deref(),
                    false,
                    !is_direct,
                    act,
                );
            }
        }

        if !drew_any {
            r.draw_text(
                if is_loading { "加载中…" } else { "暂无内容" },
                RectF::new(14.0, clip.y + 24.0, clip.w - 28.0, 26.0),
                12.2,
                400,
                Theme::text_muted(),
                TextAlign::Center,
                true,
                false,
            );
        }

        (y + self.minimal_scroll_y) - origin_y + 12.0
    }

    pub(in crate::app_ui) fn draw_minimal_list_view(
        &mut self,
        r: &mut D2DRenderer,
        clip: RectF,
        route: &PageRoute,
    ) -> f32 {
        match route {
            PageRoute::Home => {
                let shelves = std::mem::take(&mut self.home_shelves);
                let fb = std::mem::take(&mut self.home_playlists);
                let loading = self.home_in_flight.load(std::sync::atomic::Ordering::Relaxed) > 0;
                let h = self.draw_minimal_editorial_list(r, clip, &shelves, &fb, loading);
                self.home_shelves = shelves;
                self.home_playlists = fb;
                h
            }
            PageRoute::Browse => {
                let shelves = std::mem::take(&mut self.browse_shelves);
                let fb = std::mem::take(&mut self.home_albums);
                let loading = self.browse_in_flight.load(std::sync::atomic::Ordering::Relaxed) > 0;
                let h = self.draw_minimal_editorial_list(r, clip, &shelves, &fb, loading);
                self.browse_shelves = shelves;
                self.home_albums = fb;
                h
            }
            PageRoute::Radio => {
                let shelves = std::mem::take(&mut self.radio_shelves);
                let fb = std::mem::take(&mut self.radio_cards);
                let loading = self.radio_in_flight.load(std::sync::atomic::Ordering::Relaxed) > 0;
                let h = self.draw_minimal_editorial_list(r, clip, &shelves, &fb, loading);
                self.radio_shelves = shelves;
                self.radio_cards = fb;
                h
            }
            PageRoute::ContainerDetail { .. } => {
                let origin_y = clip.y + 6.0;
                let mut y = origin_y - self.minimal_scroll_y;
                // Zero-copy: move the detail out for this frame and restore it below.
                let Some(detail) = self.detail_data.take() else {
                    r.draw_text(
                        if self.detail_loading { "加载中…" } else { "暂无内容" },
                        RectF::new(14.0, clip.y + 24.0, clip.w - 28.0, 26.0),
                        12.2,
                        400,
                        Theme::text_muted(),
                        TextAlign::Center,
                        true,
                        false,
                    );
                    return 64.0;
                };
                // Compact Play-All / Shuffle strip
                let bar = RectF::new(10.0, y, clip.w - 20.0, 28.0);
                if bar.bottom() >= clip.y && bar.y <= clip.bottom() {
                    let play_r = RectF::new(bar.x, bar.y + 1.0, 66.0, 26.0);
                    let ph = clip.contains(self.mouse_pos.0, self.mouse_pos.1)
                        && play_r.contains(self.mouse_pos.0, self.mouse_pos.1);
                    r.fill_rounded_rect(
                        play_r,
                        13.0,
                        if ph {
                            Theme::accent_hover()
                        } else {
                            Theme::accent()
                        },
                    );
                    r.draw_icon(
                        SfIcon::Play,
                        RectF::new(play_r.x + 11.0, play_r.y + 7.5, 11.0, 11.0),
                        Color::rgb(255, 255, 255),
                    );
                    r.draw_text(
                        "播放",
                        RectF::new(play_r.x + 25.0, play_r.y, 36.0, 26.0),
                        11.8,
                        600,
                        Color::rgb(255, 255, 255),
                        TextAlign::Left,
                        true,
                        false,
                    );
                    if let Some(c) = intersect_rect(play_r, clip) {
                        self.hit_regions.push(HitRegion {
                            rect: c,
                            action: UiAction::PlayDetailTracks {
                                start_index: 0,
                                shuffle: false,
                            },
                        });
                    }

                    let shuf_r = RectF::new(play_r.right() + 6.0, bar.y + 1.0, 28.0, 26.0);
                    let sh = clip.contains(self.mouse_pos.0, self.mouse_pos.1)
                        && shuf_r.contains(self.mouse_pos.0, self.mouse_pos.1);
                    r.fill_rounded_rect(
                        shuf_r,
                        13.0,
                        if sh {
                            Theme::control_fill_hover()
                        } else {
                            Theme::control_fill()
                        },
                    );
                    r.draw_icon(SfIcon::Shuffle, shuf_r.inset(7.0, 6.0), Theme::text_primary());
                    if let Some(c) = intersect_rect(shuf_r, clip) {
                        self.hit_regions.push(HitRegion {
                            rect: c,
                            action: UiAction::PlayDetailTracks {
                                start_index: 0,
                                shuffle: true,
                            },
                        });
                    }

                    r.draw_text(
                        &format!("{} 首", detail.tracks.len()),
                        RectF::new(shuf_r.right() + 6.0, bar.y, bar.right() - shuf_r.right() - 8.0, 28.0),
                        11.2,
                        500,
                        Theme::text_muted(),
                        TextAlign::Right,
                        true,
                        false,
                    );
                }
                y += 34.0;

                // O(visible) virtualized vertical list of playlist/album tracks
                let row_stride = 40.0f32;
                let total = detail.tracks.len();
                let first_vis = (((clip.y - y) / row_stride).floor().max(0.0) as usize).min(total);
                let last_vis =
                    ((((clip.bottom() - y) / row_stride).ceil().max(0.0) as usize) + 1).min(total);
                let cur_title = self.smtc.title.clone();
                let cur_aid = self.smtc.adam_id.clone();
                for idx in first_vis..last_vis {
                    let tr = &detail.tracks[idx];
                    let ry = y + (idx as f32) * row_stride;
                    let is_act = (!cur_title.is_empty() && tr.name == cur_title)
                        || cur_aid
                            .as_deref()
                            .is_some_and(|a| !a.is_empty() && tr.effective_adam_id_str() == a);
                    let rk = format!("dt_{idx}_{}", tr.name);
                    let _ = self.draw_minimal_media_row(
                        r,
                        clip,
                        ry,
                        &rk,
                        &tr.name,
                        &tr.artist_name,
                        tr.artwork_url.as_deref(),
                        is_act,
                        false,
                        UiAction::PlayTrackList {
                            source: TrackListSource::DetailTracks,
                            index: idx,
                        },
                    );
                }
                y += (total as f32) * row_stride;
                self.detail_data = Some(detail);
                (y + self.minimal_scroll_y) - origin_y + 12.0
            }
            PageRoute::LibSongs => {
                let origin_y = clip.y + 6.0;
                let y0 = origin_y - self.minimal_scroll_y;
                let row_stride = 40.0f32;
                let total = self.lib_songs.len();
                if total == 0 {
                    let loading = self
                        .lib_in_flight
                        .get("songs")
                        .is_some_and(|c| c.load(std::sync::atomic::Ordering::Relaxed) > 0);
                    r.draw_text(
                        if loading { "加载中…" } else { "暂无内容" },
                        RectF::new(14.0, clip.y + 24.0, clip.w - 28.0, 26.0),
                        12.2,
                        400,
                        Theme::text_muted(),
                        TextAlign::Center,
                        true,
                        false,
                    );
                    return 64.0;
                }
                let first_vis = (((clip.y - y0) / row_stride).floor().max(0.0) as usize).min(total);
                let last_vis =
                    ((((clip.bottom() - y0) / row_stride).ceil().max(0.0) as usize) + 1).min(total);
                let cur_title = self.smtc.title.clone();
                let songs = std::mem::take(&mut self.lib_songs);
                for idx in first_vis..last_vis {
                    let tr = &songs[idx];
                    let ry = y0 + (idx as f32) * row_stride;
                    let is_act = !cur_title.is_empty() && tr.name == cur_title;
                    let rk = format!("ls_{idx}_{}", tr.name);
                    let _ = self.draw_minimal_media_row(
                        r,
                        clip,
                        ry,
                        &rk,
                        &tr.name,
                        &tr.artist_name,
                        tr.artwork_url.as_deref(),
                        is_act,
                        false,
                        UiAction::PlayTrackList {
                            source: TrackListSource::LibrarySongs,
                            index: idx,
                        },
                    );
                }
                self.lib_songs = songs;
                (total as f32) * row_stride + 12.0
            }
            PageRoute::LibDownloads => {
                let origin_y = clip.y + 6.0;
                let y0 = origin_y - self.minimal_scroll_y;
                let row_stride = 40.0f32;
                let total = self.downloads_info.items.len();
                if total == 0 {
                    r.draw_text(
                        "暂无内容",
                        RectF::new(14.0, clip.y + 24.0, clip.w - 28.0, 26.0),
                        12.2,
                        400,
                        Theme::text_muted(),
                        TextAlign::Center,
                        true,
                        false,
                    );
                    return 64.0;
                }
                let first_vis = (((clip.y - y0) / row_stride).floor().max(0.0) as usize).min(total);
                let last_vis =
                    ((((clip.bottom() - y0) / row_stride).ceil().max(0.0) as usize) + 1).min(total);
                let items = std::mem::take(&mut self.downloads_info.items);
                for idx in first_vis..last_vis {
                    let dl = &items[idx];
                    let ry = y0 + (idx as f32) * row_stride;
                    let rk = format!("dl_{idx}_{}", dl.path);
                    let _ = self.draw_minimal_media_row(
                        r,
                        clip,
                        ry,
                        &rk,
                        &dl.title,
                        &dl.artist,
                        None,
                        false,
                        false,
                        UiAction::RevealDownload(dl.path.clone()),
                    );
                }
                self.downloads_info.items = items;
                (total as f32) * row_stride + 12.0
            }
            PageRoute::LocalMusic => {
                let origin_y = clip.y + 6.0;
                let y0 = origin_y - self.minimal_scroll_y;
                let songs = self.filtered_local_songs_arc();
                let row_stride = 40.0f32;
                let total = songs.len();
                if total == 0 {
                    let empty_lbl = if self.local_scanning {
                        "正在扫描本地音乐..."
                    } else {
                        "暂无本地音乐"
                    };
                    r.draw_text(
                        empty_lbl,
                        RectF::new(14.0, clip.y + 24.0, clip.w - 28.0, 26.0),
                        12.2,
                        400,
                        Theme::text_muted(),
                        TextAlign::Center,
                        true,
                        false,
                    );
                    return 64.0;
                }
                let first_vis = (((clip.y - y0) / row_stride).floor().max(0.0) as usize).min(total);
                let last_vis =
                    ((((clip.bottom() - y0) / row_stride).ceil().max(0.0) as usize) + 1).min(total);
                let cur_title = self.smtc.title.clone();
                for idx in first_vis..last_vis {
                    let tr = &songs[idx];
                    let ry = y0 + (idx as f32) * row_stride;
                    let is_act = !cur_title.is_empty() && tr.name == cur_title;
                    let rk = format!("lm_{idx}_{}", tr.id);
                    let _ = self.draw_minimal_media_row(
                        r,
                        clip,
                        ry,
                        &rk,
                        &tr.name,
                        &tr.artist_name,
                        tr.artwork_url.as_deref(),
                        is_act,
                        false,
                        UiAction::PlayTrackList {
                            source: TrackListSource::LocalMusicSongs,
                            index: idx,
                        },
                    );
                }
                (total as f32) * row_stride + 12.0
            }
            _ => {
                let key = match route {
                    PageRoute::LibRecent => "recent",
                    PageRoute::LibArtists => "artists",
                    PageRoute::LibAlbums => "albums",
                    PageRoute::LibForYou => "foryou",
                    PageRoute::LibPlaylists => "playlists",
                    _ => "recent",
                };
                let cards_total = self.lib_cards.get(key).map_or(0, |v| v.len());
                let loading = self
                    .lib_in_flight
                    .get(key)
                    .is_some_and(|c| c.load(std::sync::atomic::Ordering::Relaxed) > 0);
                let origin_y = clip.y + 6.0;
                let y0 = origin_y - self.minimal_scroll_y;
                let row_stride = 40.0f32;
                let total = cards_total;
                if total == 0 {
                    r.draw_text(
                        if loading { "加载中…" } else { "暂无内容" },
                        RectF::new(14.0, clip.y + 24.0, clip.w - 28.0, 26.0),
                        12.2,
                        400,
                        Theme::text_muted(),
                        TextAlign::Center,
                        true,
                        false,
                    );
                    return 64.0;
                }
                let first_vis = (((clip.y - y0) / row_stride).floor().max(0.0) as usize).min(total);
                let last_vis =
                    ((((clip.bottom() - y0) / row_stride).ceil().max(0.0) as usize) + 1).min(total);
                // Clone only the ~10 visible cards (not the whole library list) per frame.
                let vis_cards: Vec<MediaCardItem> = self
                    .lib_cards
                    .get(key)
                    .and_then(|v| v.get(first_vis..last_vis.min(v.len())))
                    .map(|s| s.to_vec())
                    .unwrap_or_default();
                for (vi, c) in vis_cards.iter().enumerate() {
                    let idx = first_vis + vi;
                    let ry = y0 + (idx as f32) * row_stride;
                    let is_direct = c.track_input.is_some()
                        || matches!(c.kind.as_str(), "songs" | "song" | "stations" | "station");
                    let act = if let Some(ref tr) = c.track_input {
                        UiAction::PlaySingleTrack(tr.clone())
                    } else if is_direct {
                        UiAction::PlayContainer {
                            kind: c.kind.clone(),
                            id: c.id.clone(),
                            shuffle: false,
                        }
                    } else {
                        UiAction::MinimalOpenRoute(PageRoute::ContainerDetail {
                            kind: c.kind.clone(),
                            id: c.id.clone(),
                            title_hint: c.title.clone(),
                        })
                    };
                    let rk = format!("lc_{key}_{idx}_{}", c.id);
                    let _ = self.draw_minimal_media_row(
                        r,
                        clip,
                        ry,
                        &rk,
                        &c.title,
                        &c.subtitle,
                        c.artwork_url.as_deref(),
                        false,
                        !is_direct,
                        act,
                    );
                }
                (total as f32) * row_stride + 12.0
            }
        }
    }

    pub(in crate::app_ui) fn draw_minimal_now_playing_bar(&mut self, r: &mut D2DRenderer, win: RectF) {
        let bar = minimal_now_playing_pill_rect(win);
        let bar_rad = bar.h * 0.5;
        self.minimal_pill_rect = bar;

        // Swallow clicks anywhere on the floating glass pill so they never bleed into rows below.
        self.hit_regions.push(HitRegion {
            rect: bar,
            action: UiAction::SwallowClick,
        });

        let is_light = Theme::is_light();
        let style = self.surface_style();
        let pill_tint = if is_light {
            Color::rgba(255, 255, 255, 0.78)
        } else {
            Color::rgba(14, 16, 24, 0.44)
        };
        let pill_rim = Theme::glass_rim_light();
        r.draw_liquid_glass(
            bar,
            bar_rad,
            24.0,
            pill_tint,
            pill_rim,
            style == UiSurfaceStyle::Solid,
        );

        let pill_hov = bar.contains(self.mouse_pos.0, self.mouse_pos.1);
        r.draw_surface_hover_border_highlight(bar, bar_rad, pill_hov, false, self.mouse_pos);

        if style != UiSurfaceStyle::Solid {
            // Subtle cylindrical top inner specular highlight + crisp 1px outer optical rim.
            let inner = bar.inset(1.0, 1.0);
            if inner.w > 4.0 && inner.h > 4.0 {
                let top_gleam = if is_light {
                    Color::rgba(255, 255, 255, 0.30)
                } else {
                    Color::rgba(255, 255, 255, 0.09)
                };
                r.fill_linear_gradient_rect(
                    inner,
                    (bar_rad - 1.0).max(0.0),
                    inner.x,
                    inner.y,
                    inner.x,
                    inner.y + inner.h * 0.34,
                    top_gleam,
                    Color::rgba(255, 255, 255, 0.0),
                );
            }
            let outer_rim = if is_light {
                Color::rgba(15, 23, 42, 0.14)
            } else {
                Color::rgba(255, 255, 255, 0.28)
            };
            r.stroke_rounded_rect(bar, bar_rad, outer_rim, 1.0);
        }

        let layout = std::sync::Arc::clone(self.ui_layout.active(
            self.plugins_ui.effective_safe_mode().bypass_third_party_plugins,
        ));
        let art_sz = MINIMAL_PILL_ART_SIZE;
        let art_rad = art_sz * 0.5;
        let concentric_pad = (bar.h - art_sz) * 0.5;
        let inner_left = bar.x + concentric_pad;
        let inner_w = (bar.w - concentric_pad * 2.0).max(40.0);
        let slot_gap = 8.5f32;
        let plugin_sz = 26.0f32;

        // Gather active slot indices on the stack (max 3 built-ins + 2 plugin buttons, zero alloc).
        let order = &layout.mini_capsule.order;
        let mut active_idx = [0usize; 6];
        let mut active_len = 0usize;
        for (i, slot) in order.iter().enumerate() {
            if active_len >= active_idx.len() {
                break;
            }
            let keep = match slot {
                crate::plugins::ui_layout::ResolvedSlot::Builtin(id) => {
                    matches!(*id, "cover" | "meta" | "play_pause")
                }
                crate::plugins::ui_layout::ResolvedSlot::Plugin(btn) => {
                    self.is_layout_plugin_button_active(&btn.plugin_id)
                }
            };
            if keep {
                active_idx[active_len] = i;
                active_len += 1;
            }
        }
        // Drop trailing plugin buttons if `meta` would shrink below 40 DIP.
        loop {
            let mut has_meta = false;
            let mut fixed_w = 0.0f32;
            for &idx in &active_idx[..active_len] {
                match &order[idx] {
                    crate::plugins::ui_layout::ResolvedSlot::Builtin("cover" | "play_pause") => {
                        fixed_w += art_sz;
                    }
                    crate::plugins::ui_layout::ResolvedSlot::Builtin("meta") => has_meta = true,
                    crate::plugins::ui_layout::ResolvedSlot::Plugin(_) => fixed_w += plugin_sz,
                    _ => {}
                }
            }
            let gaps = if active_len > 1 {
                (active_len - 1) as f32 * slot_gap
            } else {
                0.0
            };
            if !has_meta || inner_w - fixed_w - gaps >= 40.0 {
                break;
            }
            if let Some(pos) = active_idx[..active_len]
                .iter()
                .rposition(|&idx| matches!(order[idx], crate::plugins::ui_layout::ResolvedSlot::Plugin(_)))
            {
                active_idx.copy_within(pos + 1..active_len, pos);
                active_len -= 1;
            } else {
                break;
            }
        }
        let mut fixed_w = 0.0f32;
        for &idx in &active_idx[..active_len] {
            match &order[idx] {
                crate::plugins::ui_layout::ResolvedSlot::Builtin("cover" | "play_pause") => {
                    fixed_w += art_sz;
                }
                crate::plugins::ui_layout::ResolvedSlot::Plugin(_) => fixed_w += plugin_sz,
                _ => {}
            }
        }
        let gaps = if active_len > 1 {
            (active_len - 1) as f32 * slot_gap
        } else {
            0.0
        };
        let meta_w = (inner_w - fixed_w - gaps).max(40.0);

        let mut cur_x = inner_left;
        let mut play_hit_rect: Option<RectF> = None;
        for &idx in &active_idx[..active_len] {
            match &order[idx] {
                crate::plugins::ui_layout::ResolvedSlot::Builtin("cover") => {
                    let art_rect = RectF::new(cur_x, bar.y + concentric_pad, art_sz, art_sz);
                    if let Some(ref u) = self.smtc.artwork_url.clone() {
                        self.request_artwork_sized(r, u, false, 160);
                    }
                    let drew_cov = self
                        .smtc
                        .artwork_url
                        .as_deref()
                        .map(|u| r.draw_rounded_artwork(u, false, art_rect, art_rad, 1.0))
                        .unwrap_or(false);
                    if !drew_cov {
                        let ph_bg = if style == UiSurfaceStyle::Solid {
                            Theme::control_fill()
                        } else if is_light {
                            Color::rgba(15, 23, 42, 0.07)
                        } else {
                            Color::rgba(255, 255, 255, 0.11)
                        };
                        r.fill_circle(art_rect.center_x(), art_rect.center_y(), art_rad, ph_bg);
                        r.draw_icon(
                            SfIcon::MusicNote,
                            art_rect.inset(10.0, 10.0),
                            if is_light {
                                Theme::text_muted()
                            } else {
                                Color::rgba(255, 255, 255, 0.62)
                            },
                        );
                    }
                    let art_rim = if is_light {
                        Color::rgba(15, 23, 42, 0.12)
                    } else {
                        Color::rgba(255, 255, 255, 0.18)
                    };
                    r.stroke_circle(
                        art_rect.center_x(),
                        art_rect.center_y(),
                        art_rad - 0.5,
                        art_rim,
                        1.0,
                    );
                    self.hit_regions.push(HitRegion {
                        rect: art_rect,
                        action: UiAction::ExitMinimalModeAndOpenLyrics,
                    });
                    cur_x += art_sz + slot_gap;
                }
                crate::plugins::ui_layout::ResolvedSlot::Builtin("meta") => {
                    let meta_x = cur_x;
                    let title_str = if self.smtc.title.trim().is_empty() {
                        self.settings.playback_backend.display_name().to_string()
                    } else {
                        self.smtc.title.clone()
                    };
                    let (sub_str, is_live_lyric) = resolve_minimal_pill_subtitle(
                        self.current_lyrics.as_ref(),
                        self.smtc.position_sec,
                        self.lyrics_view.sync_offset_sec,
                        &self.smtc.title,
                        &self.smtc.artist,
                    );
                    if self.mini_marquee_title_key != title_str {
                        self.mini_marquee_title_key = title_str.clone();
                        self.mini_marquee_start = Instant::now();
                    }
                    let title_rect = RectF::new(meta_x, bar.y + 9.5, meta_w, 18.0);
                    self.mini_marquee_text_w =
                        r.measure_single_line_text_width(&title_str, 13.0, 600);
                    self.mini_marquee_box_w = title_rect.w;
                    let marquee_elapsed = self.mini_marquee_start.elapsed().as_secs_f32();
                    let title_color = if is_light {
                        Theme::text_primary()
                    } else {
                        Color::rgba(255, 255, 255, 0.96)
                    };
                    let _ = r.draw_marquee_text(
                        &title_str,
                        title_rect,
                        13.0,
                        600,
                        title_color,
                        true,
                        marquee_elapsed,
                        self.settings.reduce_motion,
                    );
                    let sub_color = if is_light {
                        if is_live_lyric {
                            Theme::text_primary().with_alpha(0.76)
                        } else {
                            Theme::text_secondary()
                        }
                    } else if is_live_lyric {
                        Color::rgba(255, 255, 255, 0.80)
                    } else {
                        Color::rgba(255, 255, 255, 0.66)
                    };
                    r.draw_text(
                        &sub_str,
                        RectF::new(meta_x, bar.y + 28.0, meta_w, 16.0),
                        11.0,
                        400,
                        sub_color,
                        TextAlign::Left,
                        true,
                        false,
                    );
                    self.hit_regions.push(HitRegion {
                        rect: RectF::new(meta_x, bar.y + 2.0, meta_w, bar.h - 4.0),
                        action: UiAction::ExitMinimalModeAndOpenLyrics,
                    });
                    cur_x += meta_w + slot_gap;
                }
                crate::plugins::ui_layout::ResolvedSlot::Builtin("play_pause") => {
                    let ring_diam = art_sz;
                    let play_r = RectF::new(cur_x, bar.y + concentric_pad, ring_diam, ring_diam);
                    let ring_cx = play_r.center_x();
                    let ring_cy = play_r.center_y();
                    let stroke_w = MINIMAL_PILL_RING_STROKE_W;
                    let ring_radius = ring_diam * 0.5 - stroke_w * 0.5 - 0.5;
                    let is_playing = self.smtc.status == "Playing";
                    let play_hov = play_r.contains(self.mouse_pos.0, self.mouse_pos.1);
                    let play_hov_t =
                        self.eval_hover_alpha(fnv1a_hover_key("min_pill", "play"), play_hov);
                    let play_down = play_hov && self.mouse_down;

                    let inner_fill_rad = (ring_radius - stroke_w * 0.5).max(8.0);
                    let inner_fill = if is_light {
                        let base = Color::rgba(15, 23, 42, 0.06);
                        let hov = Color::rgba(15, 23, 42, 0.13);
                        let down = Color::rgba(15, 23, 42, 0.18);
                        if play_down {
                            down
                        } else {
                            base.lerp(hov, play_hov_t)
                        }
                    } else {
                        let base = Color::rgba(0, 0, 0, 0.24);
                        let hov = Color::rgba(255, 255, 255, 0.18);
                        let down = Color::rgba(255, 255, 255, 0.10);
                        if play_down {
                            down
                        } else {
                            base.lerp(hov, play_hov_t)
                        }
                    };
                    r.fill_circle(ring_cx, ring_cy, inner_fill_rad, inner_fill);

                    let track_color = if is_light {
                        Color::rgba(15, 23, 42, 0.14 + 0.06 * play_hov_t)
                    } else {
                        Color::rgba(255, 255, 255, 0.18 + 0.08 * play_hov_t)
                    };
                    let active_color = if is_light {
                        Theme::accent()
                    } else {
                        Color::rgba(255, 255, 255, 0.96)
                    };
                    if self.playback_loading {
                        r.draw_circular_loading_ring(
                            ring_cx,
                            ring_cy,
                            ring_radius,
                            stroke_w,
                            self.spinner_phase,
                            self.settings.reduce_motion,
                            track_color,
                            active_color,
                        );
                    } else {
                        let progress = if self.smtc.duration_sec > 0.5
                            && !self.smtc.title.trim().is_empty()
                        {
                            (self.smtc.position_sec / self.smtc.duration_sec).clamp(0.0, 1.0) as f32
                        } else {
                            0.0
                        };
                        r.draw_circular_progress_ring(
                            ring_cx,
                            ring_cy,
                            ring_radius,
                            stroke_w,
                            progress,
                            track_color,
                            active_color,
                        );
                    }

                    let icon_color = if is_light {
                        Theme::text_primary()
                    } else {
                        Color::rgba(255, 255, 255, 0.96)
                    };
                    let icon_alpha = if self.playback_loading { 0.55 } else { 1.0 };
                    r.draw_icon(
                        if is_playing {
                            SfIcon::Pause
                        } else {
                            SfIcon::Play
                        },
                        play_r.inset(11.0, 11.0),
                        icon_color.with_alpha(icon_color.a * icon_alpha),
                    );
                    play_hit_rect = Some(play_r);
                    cur_x += art_sz + slot_gap;
                }
                crate::plugins::ui_layout::ResolvedSlot::Plugin(btn) => {
                    let br = RectF::new(
                        cur_x,
                        bar.center_y() - plugin_sz * 0.5,
                        plugin_sz,
                        plugin_sz,
                    );
                    self.draw_mini_capsule_plugin_btn(r, br, btn, is_light);
                    cur_x += plugin_sz + slot_gap;
                }
                _ => {}
            }
        }
        if let Some(play_r) = play_hit_rect {
            self.hit_regions.push(HitRegion {
                rect: play_r,
                action: UiAction::TogglePlayPause,
            });
        }
    }

    #[inline]
    fn is_layout_plugin_button_active(&self, plugin_id: &str) -> bool {
        if self
            .plugins_ui
            .effective_safe_mode()
            .bypass_third_party_plugins
        {
            return false;
        }
        self.plugins_ui
            .plugins
            .iter()
            .any(|p| p.id == plugin_id && p.enabled && (!p.requires_trust || p.trusted))
    }

    fn current_track_plugin_payload_json(&self) -> String {
        serde_json::json!({
            "id": "",
            "title": self.smtc.title,
            "artist": self.smtc.artist,
            "album": self.smtc.album,
        })
        .to_string()
    }

    fn plugin_slot_action(
        &self,
        btn: &crate::plugins::ui_layout::ResolvedPluginButton,
    ) -> UiAction {
        UiAction::PluginInvokeMenuAction {
            plugin_id: btn.plugin_id.clone(),
            action_id: btn.action_id.clone(),
            target: btn.target,
            payload_json: self.current_track_plugin_payload_json(),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_sidebar_plugin_row(
        &mut self,
        r: &mut D2DRenderer,
        x0: f32,
        sb_w: f32,
        y: f32,
        nav_clip: RectF,
        btn: &crate::plugins::ui_layout::ResolvedPluginButton,
        sec_alpha: f32,
    ) -> f32 {
        let row = RectF::new(x0 + 10.0, y, sb_w - 20.0, 36.0);
        if row.bottom() < nav_clip.y || row.y > nav_clip.bottom() || nav_clip.h <= 0.5 {
            return y + 37.0;
        }
        let is_hov = nav_clip.contains(self.mouse_pos.0, self.mouse_pos.1)
            && row.contains(self.mouse_pos.0, self.mouse_pos.1);
        let hov_t = self.eval_hover_alpha(fnv1a_hover_key("sb_plg", &btn.id), is_hov);
        if hov_t > 0.005 {
            let rh = Theme::row_hover();
            r.fill_rounded_rect(row, 9.0, rh.with_alpha(rh.a * hov_t * sec_alpha));
        }
        let ic_rect = RectF::new(row.x + 10.0, row.y + 8.5, 19.0, 19.0);
        r.draw_icon(btn.icon, ic_rect, Theme::accent().with_alpha(sec_alpha));
        r.draw_text(
            &btn.label,
            RectF::new(row.x + 38.0, row.y, row.w - 50.0, row.h),
            14.2,
            400,
            Theme::text_primary().with_alpha(sec_alpha),
            TextAlign::Left,
            true,
            false,
        );
        if sec_alpha > 0.45 {
            if let Some(clipped) = intersect_rect(row, nav_clip) {
                self.hit_regions.push(HitRegion {
                    rect: clipped,
                    action: self.plugin_slot_action(btn),
                });
            }
        }
        y + 37.0
    }

    fn measure_slot_plugin_btn_w(
        r: &mut D2DRenderer,
        btn: &crate::plugins::ui_layout::ResolvedPluginButton,
        base_size: f32,
        max_w: f32,
    ) -> f32 {
        if !btn.show_label || btn.label.is_empty() {
            return base_size;
        }
        let tw = r.measure_single_line_text_width(&btn.label, 11.8, 600);
        (base_size + tw + 10.0).clamp(base_size, max_w)
    }

    fn draw_top_nav_plugin_btn(
        &mut self,
        r: &mut D2DRenderer,
        rect: RectF,
        btn: &crate::plugins::ui_layout::ResolvedPluginButton,
    ) {
        let br = rect.h * 0.5;
        let hov = rect.contains(self.mouse_pos.0, self.mouse_pos.1);
        let hov_t = self.eval_hover_alpha(fnv1a_hover_key("tb_plg", &btn.id), hov);
        r.draw_liquid_glass_floating_button(
            rect,
            br,
            GlassBtnVariant::Regular,
            hov,
            self.mouse_down,
            self.mouse_pos,
            self.glass_off(),
        );
        let fg = Theme::text_secondary().lerp(Theme::text_primary(), hov_t);
        if btn.show_label && rect.w > rect.h + 6.0 {
            let ic_r = RectF::new(rect.x + 10.0, rect.center_y() - 7.5, 15.0, 15.0);
            r.draw_icon(btn.icon, ic_r, fg);
            r.draw_text(
                &btn.label,
                RectF::new(
                    ic_r.right() + 5.0,
                    rect.y,
                    (rect.right() - ic_r.right() - 12.0).max(16.0),
                    rect.h,
                ),
                11.8,
                600,
                fg,
                TextAlign::Left,
                true,
                false,
            );
        } else {
            r.draw_icon(btn.icon, rect.inset(8.5, 8.5), fg);
        }
        self.hit_regions.push(HitRegion {
            rect,
            action: self.plugin_slot_action(btn),
        });
    }

    fn draw_player_bar_plugin_btn(
        &mut self,
        r: &mut D2DRenderer,
        rect: RectF,
        btn: &crate::plugins::ui_layout::ResolvedPluginButton,
    ) {
        let hov = rect.contains(self.mouse_pos.0, self.mouse_pos.1);
        let hov_t = self.eval_hover_alpha(fnv1a_hover_key("pb_plg", &btn.id), hov);
        if hov_t > 0.005 {
            r.draw_liquid_glass_button_alpha(
                rect,
                rect.h * 0.5,
                GlassBtnVariant::Regular,
                hov,
                self.mouse_down && hov,
                self.mouse_pos,
                self.glass_off(),
                hov_t,
            );
        }
        let fg = Theme::ink(0.72 + 0.24 * hov_t);
        if btn.show_label && rect.w > rect.h + 6.0 {
            let ic_r = RectF::new(rect.x + 9.0, rect.center_y() - 7.0, 14.0, 14.0);
            r.draw_icon(btn.icon, ic_r, fg);
            r.draw_text(
                &btn.label,
                RectF::new(
                    ic_r.right() + 4.0,
                    rect.y,
                    (rect.right() - ic_r.right() - 10.0).max(16.0),
                    rect.h,
                ),
                11.4,
                600,
                fg,
                TextAlign::Left,
                true,
                false,
            );
        } else {
            r.draw_icon(btn.icon, rect.inset(7.5, 7.5), fg);
        }
        self.hit_regions.push(HitRegion {
            rect,
            action: self.plugin_slot_action(btn),
        });
    }

    fn draw_mini_capsule_plugin_btn(
        &mut self,
        r: &mut D2DRenderer,
        rect: RectF,
        btn: &crate::plugins::ui_layout::ResolvedPluginButton,
        is_light: bool,
    ) {
        let hov = rect.contains(self.mouse_pos.0, self.mouse_pos.1);
        let hov_t = self.eval_hover_alpha(fnv1a_hover_key("mc_plg", &btn.id), hov);
        let bg = if is_light {
            Color::rgba(15, 23, 42, 0.06 + 0.09 * hov_t)
        } else {
            Color::rgba(255, 255, 255, 0.08 + 0.12 * hov_t)
        };
        r.fill_circle(rect.center_x(), rect.center_y(), rect.h * 0.5, bg);
        let fg = if is_light {
            Theme::text_primary().with_alpha(0.78 + 0.20 * hov_t)
        } else {
            Color::rgba(255, 255, 255, 0.78 + 0.20 * hov_t)
        };
        r.draw_icon(btn.icon, rect.inset(6.0, 6.0), fg);
        self.hit_regions.push(HitRegion {
            rect,
            action: self.plugin_slot_action(btn),
        });
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::app_ui) fn draw_sidebar_row(
        &mut self,
        r: &mut D2DRenderer,
        x0: f32,
        sb_w: f32,
        y: f32,
        nav_clip: RectF,
        key: &str,
        label: &str,
        icon: SfIcon,
        target_route: PageRoute,
        hidden: bool,
        sec_alpha: f32,
        edit_t: f32,
    ) -> f32 {
        let step_h = if hidden { 37.0 * edit_t } else { 37.0 };
        let row = RectF::new(x0 + 10.0, y, sb_w - 20.0, 36.0);
        if row.bottom() < nav_clip.y || row.y > nav_clip.bottom() || nav_clip.h <= 0.5 {
            return y + step_h;
        }
        let is_sel = self.route == target_route && !self.sidebar_edit_mode;
        let is_hov = nav_clip.contains(self.mouse_pos.0, self.mouse_pos.1)
            && row.contains(self.mouse_pos.0, self.mouse_pos.1);
        let hov_t = self.eval_hover_alpha(fnv1a_hover_key("sb_row", key), is_hov);

        // Active selection background is rendered by the smoothly gliding `sel_pill` behind rows;
        // draw hover highlight only on non-selected (or edit-mode) rows!
        if (!is_sel || edit_t > 0.05) && hov_t > 0.005 {
            let rh = Theme::row_hover();
            r.fill_rounded_rect(
                row,
                9.0,
                rh.with_alpha(rh.a * hov_t * sec_alpha),
            );
        }

        let vis_alpha = (if hidden { 0.38 * edit_t } else { 1.0 }) * sec_alpha;
        let ic_rect = RectF::new(row.x + 10.0, row.y + 8.5, 19.0, 19.0);
        if icon == SfIcon::Visualizer {
            self.last_sidebar_eq_rect = intersect_rect(ic_rect.inset(-2.5, -2.5), nav_clip);
        }
        let show_live_viz_icon = (self.route == PageRoute::Visualizer || self.settings.live_eq_icon_spectrum)
            && self.eq_bars_smooth.iter().any(|&v| v > 0.02);
        if icon == SfIcon::Visualizer && show_live_viz_icon {
            let eq5 = self.eq_bars_smooth;
            r.draw_live_equalizer_bars(
                ic_rect.inset(1.0, 1.5),
                Theme::accent().with_alpha(vis_alpha),
                &eq5,
                true,
            );
        } else {
            r.draw_icon(icon, ic_rect, Theme::accent().with_alpha(vis_alpha));
        }
        r.draw_text(
            label,
            RectF::new(row.x + 38.0, row.y, row.w - 66.0, row.h),
            14.2,
            if is_sel { 600 } else { 400 },
            Theme::text_primary().with_alpha(vis_alpha),
            TextAlign::Left,
            true,
            false,
        );

        // Red notification dot on 「资料库 - 已下载」 whenever unreconciled external/local tracks await Apple Music sync!
        if edit_t <= 0.05 && target_route == PageRoute::LibDownloads && self.pending_am_sync_count() > 0 {
            let dot_x = row.right() - 14.0;
            let dot_y = row.center_y();
            r.fill_circle(
                dot_x,
                dot_y,
                6.2,
                Theme::accent().with_alpha(0.26 * vis_alpha),
            );
            r.fill_circle(
                dot_x,
                dot_y,
                3.8,
                Theme::accent().with_alpha(vis_alpha),
            );
        }

        if edit_t > 0.02 {
            let s = 0.65 + 0.35 * edit_t;
            let chk = RectF::new(row.right() - 26.0, row.y + 9.0, 18.0, 18.0);
            if !hidden {
                r.fill_circle(
                    chk.center_x(),
                    chk.center_y(),
                    9.0 * s,
                    Theme::accent().with_alpha(edit_t * sec_alpha),
                );
                r.draw_icon(
                    SfIcon::Check,
                    chk.inset(9.0 - 5.5 * s, 9.0 - 5.5 * s),
                    Color::rgba(255, 255, 255, edit_t * sec_alpha),
                );
            } else {
                r.stroke_circle(
                    chk.center_x(),
                    chk.center_y(),
                    8.5 * s,
                    Theme::text_muted().with_alpha(edit_t * sec_alpha),
                    1.2,
                );
            }
        }

        if sec_alpha > 0.45 {
            if self.sidebar_edit_mode {
                if let Some(clipped) = intersect_rect(row, nav_clip) {
                    self.hit_regions.push(HitRegion {
                        rect: clipped,
                        action: UiAction::ToggleSidebarItemHidden(key.to_string()),
                    });
                }
            } else if !hidden {
                if let Some(clipped) = intersect_rect(row, nav_clip) {
                    self.hit_regions.push(HitRegion {
                        rect: clipped,
                        action: UiAction::Navigate(target_route),
                    });
                }
            }
        }

        y + step_h
    }

    // ========================================================================
    // Floating Top Immersive Bar (`<` Back + Reopen Sidebar + Functional + Window Controls)
    // Shared concentric corner geometry (`concentric_top_bar_metrics`), 100% level with Sidebar!
    // ========================================================================
    pub(in crate::app_ui) fn draw_top_floating_nav(
        &mut self,
        r: &mut D2DRenderer,
        area: RectF,
        sb_open_t: f32,
    ) {
        let layout = std::sync::Arc::clone(self.ui_layout.active(
            self.plugins_ui.effective_safe_mode().bypass_third_party_plugins,
        ));
        let (tb_inset, ty, bh) = self.concentric_top_bar_metrics();
        let br = bh * 0.5;
        let mut lx = area.x + tb_inset;

        let reopen_t = if self.is_window_fullscreen {
            0.0
        } else {
            (1.0 - sb_open_t).clamp(0.0, 1.0)
        };
        for slot in &layout.top_floating_nav.left {
            match slot {
                crate::plugins::ui_layout::ResolvedSlot::Builtin("sidebar_toggle") => {
                    if reopen_t > 0.01 {
                        let sb_btn = RectF::new(lx, ty, bh, bh);
                        let sb_hov =
                            reopen_t > 0.45 && sb_btn.contains(self.mouse_pos.0, self.mouse_pos.1);
                        let pushed = if reopen_t < 0.99 {
                            r.push_opacity_layer(sb_btn.inset(-4.0, -4.0), reopen_t)
                        } else {
                            false
                        };
                        if pushed {
                            r.draw_liquid_glass_button(
                                sb_btn,
                                br,
                                GlassBtnVariant::Regular,
                                sb_hov,
                                self.mouse_down,
                                self.mouse_pos,
                                self.glass_off(),
                            );
                        } else {
                            r.draw_liquid_glass_floating_button(
                                sb_btn,
                                br,
                                GlassBtnVariant::Regular,
                                sb_hov,
                                self.mouse_down,
                                self.mouse_pos,
                                self.glass_off(),
                            );
                        }
                        r.draw_icon(
                            SfIcon::SidebarLeft,
                            sb_btn.inset(8.0, 8.0),
                            Theme::text_primary(),
                        );
                        if pushed {
                            r.pop_layer();
                        }
                        if reopen_t > 0.45 {
                            self.hit_regions.push(HitRegion {
                                rect: sb_btn,
                                action: UiAction::ToggleSidebar,
                            });
                        }
                        lx += (bh + 8.0) * reopen_t;
                    }
                }
                crate::plugins::ui_layout::ResolvedSlot::Builtin("back") => {
                    let back_btn = RectF::new(lx, ty, bh, bh);
                    let can_back = !self.nav_history.is_empty();
                    let back_hov = can_back && back_btn.contains(self.mouse_pos.0, self.mouse_pos.1);
                    r.draw_liquid_glass_floating_button(
                        back_btn,
                        br,
                        if can_back {
                            GlassBtnVariant::Regular
                        } else {
                            GlassBtnVariant::Subtle
                        },
                        back_hov,
                        self.mouse_down,
                        self.mouse_pos,
                        self.glass_off(),
                    );
                    r.draw_icon(
                        SfIcon::ChevronLeft,
                        back_btn.inset(9.0, 9.0),
                        if can_back {
                            Theme::text_primary()
                        } else {
                            Theme::text_muted()
                        },
                    );
                    self.hit_regions.push(HitRegion {
                        rect: back_btn,
                        action: if can_back {
                            UiAction::NavigateBack
                        } else {
                            UiAction::SwallowClick
                        },
                    });
                    lx += bh + 8.0;
                }
                crate::plugins::ui_layout::ResolvedSlot::Plugin(btn) => {
                    if self.is_layout_plugin_button_active(&btn.plugin_id) {
                        let bw = Self::measure_slot_plugin_btn_w(r, btn, bh, 156.0);
                        let br_rect = RectF::new(lx, ty, bw, bh);
                        self.draw_top_nav_plugin_btn(r, br_rect, btn);
                        lx += bw + 8.0;
                    }
                }
                _ => {}
            }
        }

        // Top-right Unified Liquid Glass Window Controls (concentric right & top inset = `tb_inset`)
        let cls_r = RectF::new(area.right() - tb_inset - bh, ty, bh, bh);
        if self.is_window_fullscreen {
            let min_r = RectF::new(cls_r.x - 8.0 - bh, ty, bh, bh);
            for (btn_key, wr, ic, is_close, act) in [
                ("fs_min", min_r, SfIcon::WinMinimize, false, UiAction::WindowMinimize),
                ("fs_cls", cls_r, SfIcon::WinClose, true, UiAction::WindowClose),
            ] {
                let hov = wr.contains(self.mouse_pos.0, self.mouse_pos.1);
                let hov_t = self.eval_hover_alpha(fnv1a_hover_key("tb_win", btn_key), hov);
                r.draw_liquid_glass_floating_button(
                    wr,
                    br,
                    GlassBtnVariant::Regular,
                    hov,
                    self.mouse_down,
                    self.mouse_pos,
                    self.glass_off(),
                );
                if is_close && hov_t > 0.005 {
                    r.draw_liquid_glass_button_alpha(
                        wr,
                        br,
                        GlassBtnVariant::Tinted(Theme::accent()),
                        hov,
                        self.mouse_down,
                        self.mouse_pos,
                        self.glass_off(),
                        hov_t,
                    );
                }
                let ic_col = if is_close {
                    Theme::text_secondary().lerp(Color::rgb(255, 255, 255), hov_t)
                } else {
                    Theme::text_secondary().lerp(Theme::text_primary(), hov_t)
                };
                r.draw_icon(ic, wr.inset(9.5, 9.5), ic_col);
                self.hit_regions.push(HitRegion {
                    rect: wr,
                    action: act,
                });
            }

            // One-click Exit Full Screen Liquid Glass pill (`[FullscreenExit] 退出全屏`)
            let exit_lbl = crate::i18n::translate_ui_text("退出全屏");
            let txt_w = r.measure_single_line_text_width(exit_lbl.as_ref(), 12.2, 600);
            let pill_w = (txt_w + 16.0 + 6.0 + 26.0).clamp(96.0, 214.0);
            let fs_pill = RectF::new(min_r.x - 14.0 - pill_w, ty, pill_w, bh);
            let fs_hov = fs_pill.contains(self.mouse_pos.0, self.mouse_pos.1);
            let fs_hov_t = self.eval_hover_alpha(fnv1a_hover_key("tb_win", "fs_exit"), fs_hov);
            r.draw_liquid_glass_floating_button(
                fs_pill,
                br,
                GlassBtnVariant::Regular,
                fs_hov,
                self.mouse_down,
                self.mouse_pos,
                self.glass_off(),
            );
            let fg = Theme::text_primary().with_alpha(0.90 + 0.10 * fs_hov_t);
            let content_w = (16.0 + 6.0 + txt_w).min(fs_pill.w - 16.0);
            let start_x = fs_pill.center_x() - content_w * 0.5;
            let ic_r = RectF::new(start_x, fs_pill.center_y() - 8.0, 16.0, 16.0);
            r.draw_icon(SfIcon::FullscreenExit, ic_r, fg);
            r.draw_text(
                "退出全屏",
                RectF::new(
                    ic_r.right() + 6.0,
                    fs_pill.y,
                    (fs_pill.right() - ic_r.right() - 10.0).max(20.0),
                    fs_pill.h,
                ),
                12.2,
                600,
                fg,
                TextAlign::Left,
                true,
                false,
            );
            self.hit_regions.push(HitRegion {
                rect: fs_pill,
                action: UiAction::ToggleFullscreen,
            });
            return;
        }

        let mut win_cursor_r = area.right() - tb_inset;
        let mut win_count = 0usize;
        for &wc_id in layout.top_floating_nav.window_controls.iter().rev() {
            let (btn_key, ic, is_close, act) = match wc_id {
                "minimize" => ("min", SfIcon::WinMinimize, false, UiAction::WindowMinimize),
                "maximize" => (
                    "max",
                    if self.is_window_maximized {
                        SfIcon::WinRestore
                    } else {
                        SfIcon::WinMaximize
                    },
                    false,
                    UiAction::WindowToggleMaximize,
                ),
                "close" => ("cls", SfIcon::WinClose, true, UiAction::WindowClose),
                _ => continue,
            };
            let wr = RectF::new(win_cursor_r - bh, ty, bh, bh);
            win_cursor_r = wr.x - 8.0;
            win_count += 1;
            let hov = wr.contains(self.mouse_pos.0, self.mouse_pos.1);
            let hov_t = self.eval_hover_alpha(fnv1a_hover_key("tb_win", btn_key), hov);
            r.draw_liquid_glass_floating_button(
                wr,
                br,
                GlassBtnVariant::Regular,
                hov,
                self.mouse_down,
                self.mouse_pos,
                self.glass_off(),
            );
            if is_close && hov_t > 0.005 {
                r.draw_liquid_glass_button_alpha(
                    wr,
                    br,
                    GlassBtnVariant::Tinted(Theme::accent()),
                    hov,
                    self.mouse_down,
                    self.mouse_pos,
                    self.glass_off(),
                    hov_t,
                );
            }
            let ic_col = if is_close {
                Theme::text_secondary().lerp(Color::rgb(255, 255, 255), hov_t)
            } else {
                Theme::text_secondary().lerp(Theme::text_primary(), hov_t)
            };
            r.draw_icon(ic, wr.inset(9.5, 9.5), ic_col);
            self.hit_regions.push(HitRegion {
                rect: wr,
                action: act,
            });
        }

        // Top-right Unified Liquid Glass Functional Buttons (slot-ordered, right-aligned before window controls)
        self.lt_btn_anchor = RectF::default();
        let lt_info = self.build_listen_together_pill_info();
        let mut fn_cursor_r = if win_count > 0 {
            win_cursor_r - 6.0 // 8.0 existing gap + 6.0 = 14.0 DIP gap before window controls
        } else {
            area.right() - tb_inset
        };
        let left_guard = lx + 4.0;
        for slot in layout.top_floating_nav.right.iter().rev() {
            match slot {
                crate::plugins::ui_layout::ResolvedSlot::Builtin("settings") => {
                    let hr = RectF::new(fn_cursor_r - bh, ty, bh, bh);
                    if hr.x < left_guard {
                        continue;
                    }
                    fn_cursor_r = hr.x - 8.0;
                    let is_active = self.route == PageRoute::Settings;
                    let has_err_badge = self.playback_mismatch_unread_count > 0;
                    let hov = hr.contains(self.mouse_pos.0, self.mouse_pos.1);
                    r.draw_liquid_glass_floating_button(
                        hr,
                        br,
                        if is_active {
                            GlassBtnVariant::Tinted(Theme::accent())
                        } else {
                            GlassBtnVariant::Regular
                        },
                        hov,
                        self.mouse_down,
                        self.mouse_pos,
                        self.glass_off(),
                    );
                    r.draw_icon(
                        SfIcon::MoreDots,
                        hr.inset(8.5, 8.5),
                        if is_active {
                            Color::rgb(255, 255, 255)
                        } else {
                            Theme::text_primary()
                        },
                    );
                    if has_err_badge {
                        let dot_cx = hr.right() - 4.0;
                        let dot_cy = hr.y + 4.5;
                        r.fill_circle(dot_cx, dot_cy, 5.4, Theme::bg_primary());
                        r.fill_circle(dot_cx, dot_cy, 4.0, Theme::accent());
                    }
                    self.hit_regions.push(HitRegion {
                        rect: hr,
                        action: if has_err_badge || !self.recent_playback_mismatches.is_empty() {
                            UiAction::OpenSettingsToDiagnostics
                        } else {
                            UiAction::Navigate(PageRoute::Settings)
                        },
                    });
                }
                crate::plugins::ui_layout::ResolvedSlot::Builtin("minimal_mode") => {
                    let min_mode_r = RectF::new(fn_cursor_r - bh, ty, bh, bh);
                    if min_mode_r.x < left_guard {
                        continue;
                    }
                    fn_cursor_r = min_mode_r.x - 8.0;
                    let hov = min_mode_r.contains(self.mouse_pos.0, self.mouse_pos.1);
                    let hov_t = self.eval_hover_alpha(fnv1a_hover_key("tb_fn", "min_mode"), hov);
                    r.draw_liquid_glass_floating_button(
                        min_mode_r,
                        br,
                        GlassBtnVariant::Regular,
                        hov,
                        self.mouse_down,
                        self.mouse_pos,
                        self.glass_off(),
                    );
                    r.draw_icon(
                        SfIcon::MinimalMode,
                        min_mode_r.inset(8.5, 8.5),
                        Theme::text_secondary().lerp(Theme::text_primary(), hov_t),
                    );
                    self.hit_regions.push(HitRegion {
                        rect: min_mode_r,
                        action: UiAction::ToggleMinimalMode,
                    });
                }
                crate::plugins::ui_layout::ResolvedSlot::Builtin("fullscreen") => {
                    if self.route != PageRoute::Visualizer {
                        continue;
                    }
                    let fs_r = RectF::new(fn_cursor_r - bh, ty, bh, bh);
                    if fs_r.x < left_guard {
                        continue;
                    }
                    fn_cursor_r = fs_r.x - 8.0;
                    let hov = fs_r.contains(self.mouse_pos.0, self.mouse_pos.1);
                    let hov_t = self.eval_hover_alpha(fnv1a_hover_key("tb_fn", "fs"), hov);
                    r.draw_liquid_glass_floating_button(
                        fs_r,
                        br,
                        GlassBtnVariant::Regular,
                        hov,
                        self.mouse_down,
                        self.mouse_pos,
                        self.glass_off(),
                    );
                    r.draw_icon(
                        SfIcon::FullscreenEnter,
                        fs_r.inset(9.5, 9.5),
                        Theme::text_secondary().lerp(Theme::text_primary(), hov_t),
                    );
                    self.hit_regions.push(HitRegion {
                        rect: fs_r,
                        action: UiAction::ToggleFullscreen,
                    });
                }
                crate::plugins::ui_layout::ResolvedSlot::Builtin("listen_together") => {
                    let Some((lt_active, _)) = lt_info else {
                        continue;
                    };
                    let lt_r = RectF::new(fn_cursor_r - bh, ty, bh, bh);
                    if lt_r.x < left_guard {
                        continue;
                    }
                    fn_cursor_r = lt_r.x - 8.0;
                    self.lt_btn_anchor = lt_r;
                    let lt_hov = lt_r.contains(self.mouse_pos.0, self.mouse_pos.1);
                    let lt_hov_t = self.eval_hover_alpha(fnv1a_hover_key("tb_fn", "lt"), lt_hov);
                    let lt_tinted = lt_active || self.listen_together.modal_open;
                    r.draw_liquid_glass_floating_button(
                        lt_r,
                        br,
                        if lt_tinted {
                            GlassBtnVariant::Tinted(PlaybackBackend::NetEase.accent_color())
                        } else {
                            GlassBtnVariant::Regular
                        },
                        lt_hov,
                        self.mouse_down,
                        self.mouse_pos,
                        self.glass_off(),
                    );
                    r.draw_icon(
                        SfIcon::ListenTogetherPeople,
                        lt_r.inset(7.5, 7.5),
                        if lt_tinted {
                            Color::rgb(255, 255, 255)
                        } else {
                            Theme::text_secondary().lerp(Theme::text_primary(), lt_hov_t)
                        },
                    );
                    if lt_active {
                        let dot_cx = lt_r.right() - 4.5;
                        let dot_cy = lt_r.y + 4.5;
                        r.fill_circle(dot_cx, dot_cy, 4.8, Theme::bg_primary());
                        r.fill_circle(dot_cx, dot_cy, 3.4, Theme::SIGNAL_GREEN);
                    }
                    self.hit_regions.push(HitRegion {
                        rect: lt_r,
                        action: UiAction::OpenListenTogetherModal,
                    });
                }
                crate::plugins::ui_layout::ResolvedSlot::Builtin("heartbeat") => {
                    if lt_info.is_none() {
                        continue;
                    }
                    let hb_r = RectF::new(fn_cursor_r - bh, ty, bh, bh);
                    if hb_r.x < left_guard {
                        continue;
                    }
                    fn_cursor_r = hb_r.x - 8.0;
                    let hb_hov = hb_r.contains(self.mouse_pos.0, self.mouse_pos.1);
                    let hb_hov_t = self.eval_hover_alpha(fnv1a_hover_key("tb_fn", "ne_hb"), hb_hov);
                    r.draw_liquid_glass_floating_button(
                        hb_r,
                        br,
                        GlassBtnVariant::Regular,
                        hb_hov,
                        self.mouse_down,
                        self.mouse_pos,
                        self.glass_off(),
                    );
                    r.draw_icon(
                        SfIcon::Heartbeat,
                        hb_r.inset(8.5, 8.5),
                        Theme::text_secondary().lerp(Theme::text_primary(), hb_hov_t),
                    );
                    let (seed_song, seed_playlist) =
                        if matches!(self.route, PageRoute::ContainerDetail { .. }) {
                            if let Some(ref det) = self.detail_data {
                                if (det.kind == "ne-playlist" || det.kind.contains("playlist"))
                                    && netease_api::is_liked_music_playlist(&det.title, None)
                                {
                                    (
                                        det.tracks.first().map(|t| t.effective_adam_id()),
                                        Some(det.id.clone()),
                                    )
                                } else {
                                    (None, None)
                                }
                            } else {
                                (None, None)
                            }
                        } else {
                            (None, None)
                        };
                    self.hit_regions.push(HitRegion {
                        rect: hb_r,
                        action: UiAction::StartNetEaseHeartbeatMode {
                            song_id: seed_song,
                            playlist_id: seed_playlist,
                        },
                    });
                }
                crate::plugins::ui_layout::ResolvedSlot::Plugin(btn) => {
                    if !self.is_layout_plugin_button_active(&btn.plugin_id) {
                        continue;
                    }
                    let bw = Self::measure_slot_plugin_btn_w(r, btn, bh, 156.0);
                    let pr = RectF::new(fn_cursor_r - bw, ty, bw, bh);
                    if pr.x < left_guard {
                        continue;
                    }
                    fn_cursor_r = pr.x - 8.0;
                    self.draw_top_nav_plugin_btn(r, pr, btn);
                }
                _ => {}
            }
        }
    }

    // ========================================================================
    // Bottom Center Floating Liquid Glass MiniPlayer Capsule (1:1 with Screenshot!)
    // ========================================================================
    pub(in crate::app_ui) fn draw_floating_mini_player(&mut self, r: &mut D2DRenderer, area: RectF) {
        let pill_w = (area.w - 48.0).clamp(380.0, Theme::MINI_PLAYER_MAX_WIDTH);
        let pill_h = Theme::MINI_PLAYER_HEIGHT;
        let pill_x = area.center_x() - pill_w * 0.5;
        let pill_y = area.bottom() - pill_h - Theme::MINI_PLAYER_BOTTOM_MARGIN;
        let pill = RectF::new(pill_x, pill_y, pill_w, pill_h);

        // Swallow clicks on empty glass inside the floating MiniPlayer so they never click underlying track rows!
        self.hit_regions.push(HitRegion {
            rect: pill,
            action: UiAction::SwallowClick,
        });

        // True GPU Liquid Glass / rebuilt FrostedGlass / opaque Solid MiniPlayer capsule!
        // Exterior elevation shadow is rendered strictly outside the pill by `draw_liquid_glass_ex`
        // so FrostedGlass keeps a pure blurred backdrop without dark bleed-through.
        r.draw_liquid_glass(
            pill,
            31.0,
            20.0,
            Theme::glass_regular_fill(),
            Theme::glass_rim_light(),
            self.glass_off(),
        );
        let pill_hov = pill.contains(self.mouse_pos.0, self.mouse_pos.1);
        r.draw_surface_hover_border_highlight(pill, 31.0, pill_hov, false, self.mouse_pos);

        let layout = std::sync::Arc::clone(self.ui_layout.active(
            self.plugins_ui.effective_safe_mode().bypass_third_party_plugins,
        ));
        let cy = pill.center_y();
        let is_playing = self.smtc.status == "Playing";

        // Left Transport Cluster (slot-ordered, 4 DIP gap preserves exact default 180 DIP span!)
        let mut left_x = pill.x + 12.0;
        let mut left_count = 0usize;
        for slot in &layout.player_bar.left {
            match slot {
                crate::plugins::ui_layout::ResolvedSlot::Builtin("shuffle") => {
                    let shuf_r = RectF::new(left_x, cy - 14.0, 28.0, 28.0);
                    let shuf_hov = shuf_r.contains(self.mouse_pos.0, self.mouse_pos.1);
                    let shuf_hov_t =
                        self.eval_hover_alpha(fnv1a_hover_key("mini_btn", "shuf"), shuf_hov);
                    if shuf_hov_t > 0.005 {
                        r.draw_liquid_glass_button_alpha(
                            shuf_r,
                            14.0,
                            GlassBtnVariant::Subtle,
                            shuf_hov,
                            self.mouse_down && shuf_hov,
                            self.mouse_pos,
                            self.glass_off(),
                            shuf_hov_t,
                        );
                    }
                    let shuf_col = if self.shuffle_on {
                        if Theme::is_light() {
                            Theme::accent()
                        } else {
                            Color::rgb(255, 255, 255)
                        }
                    } else {
                        Theme::ink(0.56 + 0.30 * shuf_hov_t)
                    };
                    r.draw_icon(SfIcon::Shuffle, shuf_r.inset(5.5, 5.5), shuf_col);
                    if self.shuffle_on {
                        r.fill_circle(
                            shuf_r.center_x(),
                            shuf_r.bottom() + 2.0,
                            1.8,
                            if Theme::is_light() {
                                Theme::accent()
                            } else {
                                Color::rgba(255, 255, 255, 0.94)
                            },
                        );
                    }
                    self.hit_regions.push(HitRegion {
                        rect: shuf_r,
                        action: UiAction::ToggleShuffleMode,
                    });
                    left_x = shuf_r.right() + 4.0;
                    left_count += 1;
                }
                crate::plugins::ui_layout::ResolvedSlot::Builtin("prev") => {
                    let prev_r = RectF::new(left_x, cy - 16.0, 32.0, 32.0);
                    let prev_hov = prev_r.contains(self.mouse_pos.0, self.mouse_pos.1);
                    let prev_hov_t =
                        self.eval_hover_alpha(fnv1a_hover_key("mini_btn", "prev"), prev_hov);
                    if prev_hov_t > 0.005 {
                        r.draw_liquid_glass_button_alpha(
                            prev_r,
                            16.0,
                            GlassBtnVariant::Regular,
                            prev_hov,
                            self.mouse_down && prev_hov,
                            self.mouse_pos,
                            self.glass_off(),
                            prev_hov_t,
                        );
                    }
                    r.draw_icon(SfIcon::Prev, prev_r.inset(7.0, 7.0), Theme::text_primary());
                    self.hit_regions.push(HitRegion {
                        rect: prev_r,
                        action: UiAction::PrevTrack,
                    });
                    left_x = prev_r.right() + 4.0;
                    left_count += 1;
                }
                crate::plugins::ui_layout::ResolvedSlot::Builtin("play_pause") => {
                    let play_r = RectF::new(left_x, cy - 19.0, 38.0, 38.0);
                    let play_hov = play_r.contains(self.mouse_pos.0, self.mouse_pos.1);
                    let play_hov_t =
                        self.eval_hover_alpha(fnv1a_hover_key("mini_btn", "play"), play_hov);
                    let play_bg_a = if self.playback_loading { 1.0 } else { play_hov_t };
                    if play_bg_a > 0.005 {
                        r.draw_liquid_glass_button_alpha(
                            play_r,
                            19.0,
                            GlassBtnVariant::Regular,
                            play_hov,
                            self.mouse_down && play_hov,
                            self.mouse_pos,
                            self.glass_off(),
                            play_bg_a,
                        );
                    }
                    if self.playback_loading {
                        r.draw_loading_spinner(
                            play_r.center_x(),
                            cy,
                            11.5,
                            self.spinner_phase,
                            Theme::text_primary(),
                        );
                    } else {
                        r.draw_icon(
                            if is_playing {
                                SfIcon::Pause
                            } else {
                                SfIcon::Play
                            },
                            play_r.inset(7.0, 7.0),
                            Theme::text_primary(),
                        );
                    }
                    self.hit_regions.push(HitRegion {
                        rect: play_r,
                        action: UiAction::TogglePlayPause,
                    });
                    left_x = play_r.right() + 4.0;
                    left_count += 1;
                }
                crate::plugins::ui_layout::ResolvedSlot::Builtin("next") => {
                    let next_r = RectF::new(left_x, cy - 16.0, 32.0, 32.0);
                    let next_hov = next_r.contains(self.mouse_pos.0, self.mouse_pos.1);
                    let next_hov_t =
                        self.eval_hover_alpha(fnv1a_hover_key("mini_btn", "next"), next_hov);
                    if next_hov_t > 0.005 {
                        r.draw_liquid_glass_button_alpha(
                            next_r,
                            16.0,
                            GlassBtnVariant::Regular,
                            next_hov,
                            self.mouse_down && next_hov,
                            self.mouse_pos,
                            self.glass_off(),
                            next_hov_t,
                        );
                    }
                    r.draw_icon(SfIcon::Next, next_r.inset(7.0, 7.0), Theme::text_primary());
                    self.hit_regions.push(HitRegion {
                        rect: next_r,
                        action: UiAction::NextTrack,
                    });
                    left_x = next_r.right() + 4.0;
                    left_count += 1;
                }
                crate::plugins::ui_layout::ResolvedSlot::Builtin("repeat") => {
                    let rep_r = RectF::new(left_x, cy - 14.0, 28.0, 28.0);
                    let rep_hov = rep_r.contains(self.mouse_pos.0, self.mouse_pos.1);
                    let rep_hov_t =
                        self.eval_hover_alpha(fnv1a_hover_key("mini_btn", "rep"), rep_hov);
                    let rep_active = self.repeat_mode.is_active() || self.repeat_on;
                    if rep_hov_t > 0.005 {
                        r.draw_liquid_glass_button_alpha(
                            rep_r,
                            14.0,
                            GlassBtnVariant::Subtle,
                            rep_hov,
                            self.mouse_down && rep_hov,
                            self.mouse_pos,
                            self.glass_off(),
                            rep_hov_t,
                        );
                    }
                    let rep_col = if rep_active {
                        if Theme::is_light() {
                            Theme::accent()
                        } else {
                            Color::rgb(255, 255, 255)
                        }
                    } else {
                        Theme::ink(0.56 + 0.30 * rep_hov_t)
                    };
                    r.draw_icon(
                        if self.repeat_mode.is_one() {
                            SfIcon::RepeatOne
                        } else {
                            SfIcon::Repeat
                        },
                        rep_r.inset(5.5, 5.5),
                        rep_col,
                    );
                    if rep_active {
                        r.fill_circle(
                            rep_r.center_x(),
                            rep_r.bottom() + 2.0,
                            1.8,
                            if Theme::is_light() {
                                Theme::accent()
                            } else {
                                Color::rgba(255, 255, 255, 0.94)
                            },
                        );
                    }
                    self.hit_regions.push(HitRegion {
                        rect: rep_r,
                        action: UiAction::ToggleRepeatMode,
                    });
                    left_x = rep_r.right() + 4.0;
                    left_count += 1;
                }
                crate::plugins::ui_layout::ResolvedSlot::Plugin(btn) => {
                    if self.is_layout_plugin_button_active(&btn.plugin_id) {
                        let bw = Self::measure_slot_plugin_btn_w(r, btn, 30.0, 120.0);
                        let pr = RectF::new(left_x, cy - 15.0, bw, 30.0);
                        self.draw_player_bar_plugin_btn(r, pr, btn);
                        left_x = pr.right() + 4.0;
                        left_count += 1;
                    }
                }
                _ => {}
            }
        }

        // Center-Left: Optional Album Cover Thumbnail (42x42 rounded 8px)
        let art_x = if left_count > 0 {
            left_x + 4.0 // 4.0 existing gap + 4.0 = 8.0 DIP past last left button
        } else {
            pill.x + 16.0
        };
        let meta_x = if layout.player_bar.hide_cover {
            art_x
        } else {
            let art_rect = RectF::new(art_x, cy - 21.0, 42.0, 42.0);
            if let Some(ref u) = self.smtc.artwork_url.clone() {
                self.request_artwork_sized(r, u, false, 160);
            }
            let drew_cov = self
                .smtc
                .artwork_url
                .as_deref()
                .map(|u| r.draw_rounded_artwork(u, false, art_rect, 8.0, 1.0))
                .unwrap_or(false);
            if !drew_cov {
                r.fill_rounded_rect(art_rect, 8.0, Theme::control_fill());
                r.draw_icon(SfIcon::MusicNote, art_rect.inset(11.0, 11.0), Theme::text_muted());
            }
            art_rect.right() + 12.0
        };

        // Right Cluster (slot-ordered, right-aligned so `meta_rect` & progress bar flex cleanly)
        let mut r_cursor = pill.right() - 18.0;
        let mut right_count = 0usize;
        let min_meta_right = meta_x + 76.0;
        for slot in layout.player_bar.right.iter().rev() {
            match slot {
                crate::plugins::ui_layout::ResolvedSlot::Builtin(id) => {
                    let (btn_key, ic_opt, active, act) = match *id {
                        "more" => (
                            "more",
                            Some(SfIcon::MoreDots),
                            self.show_more_popover,
                            UiAction::ToggleMorePopover,
                        ),
                        "desktop_lyrics" => (
                            "dl",
                            None,
                            self.settings.desktop_lyrics_enabled,
                            UiAction::ToggleDesktopLyrics,
                        ),
                        "lyrics" => (
                            "lyr",
                            Some(SfIcon::LyricsBubble),
                            self.show_lyrics_overlay,
                            UiAction::ToggleLyricsOverlay,
                        ),
                        "queue" => (
                            "queue",
                            Some(SfIcon::QueueList),
                            self.show_queue_popover,
                            UiAction::ToggleQueuePopover,
                        ),
                        _ => continue,
                    };
                    let br = RectF::new(r_cursor - 32.0, cy - 16.0, 32.0, 32.0);
                    r_cursor = br.x - 4.0;
                    right_count += 1;
                    if *id == "more" {
                        self.more_popover_anchor = br;
                    } else if *id == "queue" {
                        self.queue_popover_anchor = br;
                    }
                    let bhov = br.contains(self.mouse_pos.0, self.mouse_pos.1);
                    let bhov_t = self.eval_hover_alpha(fnv1a_hover_key("mini_btn", btn_key), bhov);
                    let bg_op = if active { 1.0 } else { bhov_t };
                    if bg_op > 0.005 {
                        r.draw_liquid_glass_button_alpha(
                            br,
                            16.0,
                            if active {
                                GlassBtnVariant::Tinted(Theme::accent())
                            } else {
                                GlassBtnVariant::Regular
                            },
                            bhov,
                            self.mouse_down && bhov,
                            self.mouse_pos,
                            self.glass_off(),
                            bg_op,
                        );
                    }
                    let fg = if active {
                        Color::rgb(255, 255, 255)
                    } else {
                        Theme::text_primary()
                    };
                    if let Some(ic) = ic_opt {
                        r.draw_icon(ic, br.inset(7.0, 7.0), fg);
                    } else {
                        r.draw_text("词", br, 13.5, 700, fg, TextAlign::Center, true, false);
                        if active && self.settings.desktop_lyrics_locked {
                            r.fill_circle(
                                br.right() - 5.5,
                                br.y + 5.5,
                                3.0,
                                Color::rgb(255, 159, 10),
                            );
                        }
                    }
                    self.hit_regions.push(HitRegion {
                        rect: br,
                        action: act,
                    });
                }
                crate::plugins::ui_layout::ResolvedSlot::Plugin(btn) => {
                    if !self.is_layout_plugin_button_active(&btn.plugin_id) {
                        continue;
                    }
                    let bw = Self::measure_slot_plugin_btn_w(r, btn, 32.0, 124.0);
                    let pr = RectF::new(r_cursor - bw, cy - 16.0, bw, 32.0);
                    if pr.x < min_meta_right {
                        continue;
                    }
                    r_cursor = pr.x - 4.0;
                    right_count += 1;
                    self.draw_player_bar_plugin_btn(r, pr, btn);
                }
            }
        }

        let show_bili_video_pill = self.is_playing_bilibili_track();
        let bili_video_pill_w = if show_bili_video_pill { 58.0 } else { 0.0 };
        let sleep_badge_opt = self.sleep_timer.short_badge();
        let sleep_badge_w = if let Some(ref b) = sleep_badge_opt {
            (b.chars().count() as f32 * 8.2 + 16.0).clamp(64.0, 96.0)
        } else {
            0.0
        };
        let right_cluster_start = if right_count > 0 {
            r_cursor + 4.0
        } else {
            pill.right() - 16.0
        };
        let extra_pills_w = (if sleep_badge_w > 0.0 {
            sleep_badge_w + 10.0
        } else {
            0.0
        }) + (if bili_video_pill_w > 0.0 {
            bili_video_pill_w + 8.0
        } else {
            0.0
        });
        let meta_right_limit = right_cluster_start - extra_pills_w;
        let meta_rect = RectF::new(
            meta_x,
            pill.y + 8.0,
            (meta_right_limit - meta_x - 6.0).max(60.0),
            pill.h - 18.0,
        );

        let title_str = if self.smtc.title.is_empty() {
            self.settings.playback_backend.display_name().to_string()
        } else {
            self.smtc.title.clone()
        };
        let sub_owned: String;
        let playing_be = self.effective_playing_backend();
        let show_cross_source_tag =
            !self.smtc.title.is_empty() && playing_be != self.settings.playback_backend;
        let sub_str: &str = if self.playback_loading {
            if self.smtc.artist.is_empty() {
                "正在缓冲音频流…"
            } else {
                sub_owned = format!("正在准备播放… · {}", self.smtc.artist);
                &sub_owned
            }
        } else if self.smtc.artist.is_empty() {
            if show_cross_source_tag {
                sub_owned = playing_be.short_label().to_string();
                &sub_owned
            } else {
                "选择任意歌曲即可开始播放"
            }
        } else if show_cross_source_tag {
            sub_owned = format!("{} · {}", self.smtc.artist, playing_be.short_label());
            &sub_owned
        } else {
            &self.smtc.artist
        };
        if self.mini_marquee_title_key != title_str {
            self.mini_marquee_title_key = title_str.clone();
            self.mini_marquee_start = Instant::now();
        }
        let title_rect = RectF::new(meta_rect.x, pill.y + 11.0, meta_rect.w, 20.0);
        self.mini_marquee_text_w = r.measure_single_line_text_width(&title_str, 13.8, 600);
        self.mini_marquee_box_w = title_rect.w;
        let marquee_elapsed = self.mini_marquee_start.elapsed().as_secs_f32();
        let _ = r.draw_marquee_text(
            &title_str,
            title_rect,
            13.8,
            600,
            Theme::text_primary(),
            true,
            marquee_elapsed,
            self.settings.reduce_motion,
        );
        r.draw_text(
            sub_str,
            RectF::new(meta_rect.x, pill.y + 30.0, meta_rect.w, 18.0),
            12.0,
            400,
            if self.playback_loading {
                Theme::text_primary().with_alpha(0.86)
            } else {
                Theme::text_secondary()
            },
            TextAlign::Left,
            true,
            false,
        );

        // Clicking cover or song metadata opens LyricsBlossom Immersive Synced Lyrics View!
        let open_lyrics_zone = RectF::new(
            art_x,
            pill.y + 4.0,
            (meta_rect.right() - art_x).max(44.0),
            pill.h - 16.0,
        );
        self.hit_regions.push(HitRegion {
            rect: open_lyrics_zone,
            action: UiAction::ToggleLyricsOverlay,
        });

        // Progress bar hairline along bottom of track info (indeterminate shimmer while buffering!)
        let pb = RectF::new(
            art_x,
            pill.bottom() - 6.0,
            right_cluster_start - art_x - 8.0,
            3.0,
        );
        if !layout.player_bar.hide_progress && pb.w > 40.0 {
            let pb_track_col = if Theme::is_light() {
                Color::rgba(0, 0, 0, 0.12)
            } else {
                crate::lyrics_view::PROGRESS_TRACK_BG_COLOR
            };
            let pb_fill_col = if Theme::is_light() {
                Color::rgba(29, 29, 31, 0.82)
            } else {
                Color::rgba(255, 255, 255, 0.86)
            };
            if self.playback_loading {
                r.fill_rounded_rect(pb, 1.5, pb_track_col);
                let (seg_r, seg_a) = crate::lyrics_view::eval_loading_progress_segment(
                    pb,
                    self.spinner_phase,
                    self.settings.reduce_motion,
                );
                r.fill_rounded_rect(seg_r, pb.h * 0.5, Theme::ink(seg_a));
            } else if self.smtc.duration_sec > 0.5 {
                r.fill_rounded_rect(pb, 1.5, pb_track_col);
                let frac = (self.smtc.position_sec / self.smtc.duration_sec).clamp(0.0, 1.0) as f32;
                crate::lyrics_view::draw_smooth_progress_fill(
                    r,
                    pb,
                    frac,
                    pb_fill_col,
                );
                let seek_hit = RectF::new(pb.x, pill.bottom() - 13.0, pb.w, 13.0);
                self.hit_regions.push(HitRegion {
                    rect: seek_hit,
                    action: UiAction::ScrubMiniPlayerSeek(pb),
                });
            }
        }

        // Optional subtle Sleep Timer countdown indicator pill right beside `•••`
        let mut pill_cursor_right = right_cluster_start - 8.0;
        if let Some(ref badge) = sleep_badge_opt {
            let sr = RectF::new(
                pill_cursor_right - sleep_badge_w,
                cy - 12.0,
                sleep_badge_w,
                24.0,
            );
            let shov = sr.contains(self.mouse_pos.0, self.mouse_pos.1);
            let shov_t = self.eval_hover_alpha(fnv1a_hover_key("mini_btn", "sleep"), shov);
            let acc = self.settings.playback_backend.accent_color();
            r.fill_rounded_rect(
                sr,
                12.0,
                acc.with_alpha(0.22 + 0.12 * shov_t),
            );
            r.stroke_rounded_rect(sr, 12.0, acc.with_alpha(0.55), 1.0);
            r.draw_mono_text(
                badge,
                sr.inset(4.0, 0.0),
                10.8,
                600,
                Theme::text_primary(),
                TextAlign::Center,
                true,
            );
            self.hit_regions.push(HitRegion {
                rect: sr,
                action: UiAction::ToggleMorePopover,
            });
            pill_cursor_right = sr.x - 8.0;
        }
        // Bilibili Video + Danmaku Stage toggle pill when playing a Bilibili track
        if show_bili_video_pill {
            let vr = RectF::new(
                pill_cursor_right - bili_video_pill_w,
                cy - 13.0,
                bili_video_pill_w,
                26.0,
            );
            let vhov = vr.contains(self.mouse_pos.0, self.mouse_pos.1);
            let vhov_t = self.eval_hover_alpha(fnv1a_hover_key("mini_btn", "bili_vid"), vhov);
            let active = self.bili_video_stage.open;
            let bili_pink = Color::rgb(251, 114, 153);
            r.fill_rounded_rect(
                vr,
                13.0,
                if active {
                    bili_pink
                } else {
                    bili_pink.with_alpha(0.18 + 0.14 * vhov_t)
                },
            );
            r.stroke_rounded_rect(
                vr,
                13.0,
                bili_pink.with_alpha(if active { 0.90 } else { 0.52 }),
                0.9,
            );
            r.draw_text(
                "视频",
                vr,
                11.8,
                600,
                if active {
                    Color::rgb(255, 255, 255)
                } else {
                    Theme::text_primary()
                },
                TextAlign::Center,
                true,
                false,
            );
            self.hit_regions.push(HitRegion {
                rect: vr,
                action: UiAction::ToggleBiliVideoStage,
            });
        }

    }
}

#[cfg(test)]
mod sidebar_zero_copy_tests {
    use super::*;

    fn mk_pl(id: &str, title: &str) -> MediaCardItem {
        MediaCardItem {
            id: id.to_string(),
            kind: "library-playlists".to_string(),
            title: title.to_string(),
            subtitle: String::new(),
            description: String::new(),
            artwork_url: None,
            badge: None,
            track_input: None,
        }
    }

    #[test]
    fn sidebar_virtual_playlist_extras_matches_merged_list_and_deduplicates() {
        let mut ui = AppUi::new(0);
        ui.settings.playback_backend = PlaybackBackend::AppleMusicNative;
        ui.sidebar_playlists = vec![mk_pl("p.1", "Cloud One"), mk_pl("p.2", "Cloud Two")];

        // No virtual playlists -> empty extras (zero allocations for sidebar playlists)
        assert!(ui.sidebar_virtual_playlist_extras(&ui.sidebar_playlists).is_empty());

        ui.am_virtual_playlists = vec![
            am_import::VirtualPlaylist {
                id: "p.2".to_string(), // duplicates existing sidebar playlist
                name: "Cloud Two Dup".to_string(),
                created_at_ms: 1,
            },
            am_import::VirtualPlaylist {
                id: "am-vp-99".to_string(),
                name: "Local Virtual".to_string(),
                created_at_ms: 2,
            },
        ];

        let extras = ui.sidebar_virtual_playlist_extras(&ui.sidebar_playlists);
        assert_eq!(extras.len(), 1);
        assert_eq!(extras[0].id, "am-vp-99");
        assert_eq!(extras[0].kind, "am-virtual-playlist");

        // Combined stream matches `sidebar_playlists_with_virtual()` exactly.
        let full = ui.sidebar_playlists_with_virtual();
        let combined_ids: Vec<&str> = ui
            .sidebar_playlists
            .iter()
            .chain(extras.iter())
            .map(|p| p.id.as_str())
            .collect();
        let full_ids: Vec<&str> = full.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(combined_ids, full_ids);

        // Non-Apple Music backend returns no virtual extras.
        ui.settings.playback_backend = PlaybackBackend::Local;
        assert!(ui.sidebar_virtual_playlist_extras(&ui.sidebar_playlists).is_empty());
    }

    #[test]
    fn offscreen_d2d_json_slot_layout_reorder_inject_and_safemode_proof() {
        use crate::plugins::{
            PluginCapability, PluginKind, PluginRuntimeStatus, PluginSummary, SafeModePolicy,
            SafeModeReason,
        };

        let mk_plugin = |id: &str, enabled: bool, trusted: bool| PluginSummary {
            id: id.to_string(),
            name: id.to_string(),
            version: "1.0.0".to_string(),
            author: "Tester".to_string(),
            description: String::new(),
            kind: PluginKind::ScriptJs,
            capabilities: vec![PluginCapability::ExtensionHooks],
            dir: std::path::PathBuf::from("plugins").join(id),
            manifest: None,
            enabled,
            trusted,
            status: if !trusted {
                PluginRuntimeStatus::AwaitingTrust
            } else if enabled {
                PluginRuntimeStatus::Active
            } else {
                PluginRuntimeStatus::Disabled
            },
            requires_trust: !trusted,
        };

        let mut ui = AppUi::new(0);
        ui.settings.language = AppLanguage::ZhCn;
        i18n::set_active_language(AppLanguage::ZhCn);
        ui.settings.reduce_motion = true;
        ui.settings.sidebar_collapsed = false;
        ui.settings.reduce_transparency = false;
        ui.settings.playback_backend = PlaybackBackend::AppleMusicNative;
        ui.sidebar_open_spring.snap(1.0);
        ui.route = PageRoute::Home;
        ui.route_trans = 1.0;
        ui.smtc.active = true;
        ui.smtc.title = "Midnight City".to_string();
        ui.smtc.artist = "M83".to_string();
        ui.smtc.album = "Hurry Up, We're Dreaming".to_string();
        ui.smtc.status = "Playing".to_string();
        ui.smtc.duration_sec = 243.0;
        ui.smtc.position_sec = 92.0;
        ui.plugins_ui.test_only = true;
        ui.plugins_ui.apply_snapshot(
            vec![
                mk_plugin("com.example.active", true, true),
                mk_plugin("com.example.disabled", false, true),
                mk_plugin("com.example.untrusted", true, false),
            ],
            HashMap::new(),
            HashMap::new(),
        );

        let (hwnd, com_init) = unsafe {
            use windows::core::w;
            use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
            use windows::Win32::UI::WindowsAndMessaging::{
                CreateWindowExW, WS_EX_TOOLWINDOW, WS_POPUP,
            };
            let com_init = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                w!("STATIC"),
                w!("AMLightLayoutSlotsProof"),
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
            .expect("CreateWindowExW");
            (hwnd, com_init)
        };
        let mut renderer = D2DRenderer::new(hwnd, 1280, 820, 1.0).expect("D2DRenderer::new");
        renderer.resize(1280, 820, 1.0);
        ui.settings.set_surface_style(UiSurfaceStyle::LiquidGlass);
        ui.settings.theme_mode = AppThemeMode::Dark;
        Theme::set_light_mode(false);
        renderer.set_light_mode(false);

        let proof_dir = std::env::var("AM_LIGHT_PROOF_DIR")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(std::path::PathBuf::from);
        if let Some(ref dir) = proof_dir {
            let _ = std::fs::create_dir_all(dir);
        }

        let find_x = |hits: &[HitRegion], pred: &dyn Fn(&HitRegion) -> bool| -> Option<f32> {
            hits.iter().find(|h| pred(h)).map(|h| h.rect.x)
        };
        let find_y = |hits: &[HitRegion], pred: &dyn Fn(&HitRegion) -> bool| -> Option<f32> {
            hits.iter().find(|h| pred(h)).map(|h| h.rect.y)
        };
        let is_plugin_act = |h: &HitRegion, pid: &str, aid: &str| {
            matches!(
                &h.action,
                UiAction::PluginInvokeMenuAction { plugin_id, action_id, .. }
                if plugin_id == pid && action_id == aid
            )
        };

        // 1. Default layout
        ui.step_and_render_ex(&mut renderer, 0.016, false);
        assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
        let d_min = find_x(&ui.hit_regions, &|h| matches!(h.action, UiAction::WindowMinimize)).unwrap();
        let d_max = find_x(&ui.hit_regions, &|h| matches!(h.action, UiAction::WindowToggleMaximize)).unwrap();
        let d_cls = find_x(&ui.hit_regions, &|h| matches!(h.action, UiAction::WindowClose)).unwrap();
        assert!(d_min < d_max && d_max < d_cls, "default win controls order: {d_min}, {d_max}, {d_cls}");
        let d_shuf = find_x(&ui.hit_regions, &|h| matches!(h.action, UiAction::ToggleShuffleMode)).unwrap();
        let d_prev = find_x(&ui.hit_regions, &|h| matches!(h.action, UiAction::PrevTrack)).unwrap();
        let d_play = find_x(&ui.hit_regions, &|h| matches!(h.action, UiAction::TogglePlayPause)).unwrap();
        let d_next = find_x(&ui.hit_regions, &|h| matches!(h.action, UiAction::NextTrack)).unwrap();
        assert!(d_shuf < d_prev && d_prev < d_play && d_play < d_next);
        let d_home_y = find_y(&ui.hit_regions, &|h| matches!(h.action, UiAction::Navigate(PageRoute::Home))).unwrap();
        let d_viz_y = find_y(&ui.hit_regions, &|h| matches!(h.action, UiAction::Navigate(PageRoute::Visualizer))).unwrap();
        let d_lib_y = find_y(&ui.hit_regions, &|h| matches!(h.action, UiAction::ToggleSectionLibrary)).unwrap();
        assert!(d_home_y < d_viz_y && d_viz_y < d_lib_y);
        assert!(!ui.hit_regions.iter().any(|h| matches!(h.action, UiAction::PluginInvokeMenuAction { .. })));

        // 2. Custom layout: reorder, hide, inject enabled+trusted plugin, reject disabled/untrusted
        let custom_json = serde_json::json!({
            "schema_version": 1,
            "sidebar": {
                "sections": ["library", "primary", "playlists"],
                "primary": [
                    "viz",
                    "home",
                    { "type": "plugin", "id": "sb_ok", "plugin_id": "com.example.active", "action_id": "sb_row", "label": "听歌统计", "icon": "sparkles" },
                    { "type": "plugin", "id": "sb_off", "plugin_id": "com.example.disabled", "action_id": "nope", "label": "禁用项", "icon": "star" }
                ],
                "hidden": ["radio"]
            },
            "top_floating_nav": {
                "left": [
                    "sidebar_toggle",
                    { "type": "plugin", "id": "tl_ok", "plugin_id": "com.example.active", "action_id": "top_l", "label": "快捷", "icon": "sparkles", "show_label": true }
                ],
                "right": [
                    { "type": "plugin", "id": "tr_ok", "plugin_id": "com.example.active", "action_id": "top_r", "label": "笔记", "icon": "star", "show_label": false },
                    "settings",
                    "minimal_mode"
                ],
                "window_controls": ["close", "minimize", "maximize"],
                "hidden": ["back"]
            },
            "player_bar": {
                "left": [
                    "next",
                    "play_pause",
                    "prev",
                    { "type": "plugin", "id": "pl_ok", "plugin_id": "com.example.active", "action_id": "pb_l", "label": "打卡", "icon": "heart" }
                ],
                "right": [
                    "queue",
                    "lyrics",
                    { "type": "plugin", "id": "pr_bad", "plugin_id": "com.example.untrusted", "action_id": "nope", "label": "未信任", "icon": "star" }
                ],
                "hidden": ["shuffle", "more"]
            },
            "mini_capsule": {
                "order": [
                    "play_pause",
                    { "type": "plugin", "id": "mc_ok", "plugin_id": "com.example.active", "action_id": "mini_btn", "label": "收藏", "icon": "star" },
                    "meta",
                    "cover",
                    { "type": "plugin", "id": "mc_off", "plugin_id": "com.example.disabled", "action_id": "nope", "label": "禁用", "icon": "star" }
                ]
            }
        })
        .to_string();
        ui.ui_layout.apply_json_str(&custom_json).expect("apply custom layout");

        ui.step_and_render_ex(&mut renderer, 0.016, false);
        assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
        let c_cls = find_x(&ui.hit_regions, &|h| matches!(h.action, UiAction::WindowClose)).unwrap();
        let c_min = find_x(&ui.hit_regions, &|h| matches!(h.action, UiAction::WindowMinimize)).unwrap();
        let c_max = find_x(&ui.hit_regions, &|h| matches!(h.action, UiAction::WindowToggleMaximize)).unwrap();
        assert!(c_cls < c_min && c_min < c_max, "custom win controls order: {c_cls}, {c_min}, {c_max}");
        let c_set = find_x(&ui.hit_regions, &|h| {
            matches!(h.action, UiAction::Navigate(PageRoute::Settings)) && h.rect.y < 80.0
        })
        .unwrap();
        let c_mini = find_x(&ui.hit_regions, &|h| {
            matches!(h.action, UiAction::ToggleMinimalMode) && h.rect.y < 80.0
        })
        .unwrap();
        let c_tr = find_x(&ui.hit_regions, &|h| {
            is_plugin_act(h, "com.example.active", "top_r") && h.rect.y < 80.0
        })
        .unwrap();
        assert!(
            c_tr < c_set && c_set < c_mini,
            "top_floating_nav.right order: tr={c_tr}, set={c_set}, mini={c_mini}"
        );
        let c_next = find_x(&ui.hit_regions, &|h| matches!(h.action, UiAction::NextTrack)).unwrap();
        let c_play = find_x(&ui.hit_regions, &|h| matches!(h.action, UiAction::TogglePlayPause)).unwrap();
        let c_prev = find_x(&ui.hit_regions, &|h| matches!(h.action, UiAction::PrevTrack)).unwrap();
        let c_pbl = find_x(&ui.hit_regions, &|h| is_plugin_act(h, "com.example.active", "pb_l")).unwrap();
        assert!(c_next < c_play && c_play < c_prev && c_prev < c_pbl);
        let c_q = find_x(&ui.hit_regions, &|h| matches!(h.action, UiAction::ToggleQueuePopover)).unwrap();
        let c_lyr = find_x(&ui.hit_regions, &|h| matches!(h.action, UiAction::ToggleLyricsOverlay) && h.rect.w <= 40.0).unwrap();
        assert!(c_q < c_lyr, "queue should be left of lyrics: {c_q} vs {c_lyr}");
        assert!(find_x(&ui.hit_regions, &|h| matches!(h.action, UiAction::ToggleShuffleMode)).is_none());
        assert!(find_x(&ui.hit_regions, &|h| matches!(h.action, UiAction::ToggleMorePopover)).is_none());
        assert!(find_y(&ui.hit_regions, &|h| matches!(h.action, UiAction::Navigate(PageRoute::Radio))).is_none());
        let c_lib_y = find_y(&ui.hit_regions, &|h| matches!(h.action, UiAction::ToggleSectionLibrary)).unwrap();
        let c_viz_y = find_y(&ui.hit_regions, &|h| matches!(h.action, UiAction::Navigate(PageRoute::Visualizer))).unwrap();
        let c_home_y = find_y(&ui.hit_regions, &|h| matches!(h.action, UiAction::Navigate(PageRoute::Home))).unwrap();
        assert!(c_lib_y < c_viz_y && c_viz_y < c_home_y, "sidebar reorder: lib={c_lib_y}, viz={c_viz_y}, home={c_home_y}");
        assert!(ui.hit_regions.iter().any(|h| is_plugin_act(h, "com.example.active", "sb_row")));
        assert!(ui.hit_regions.iter().any(|h| is_plugin_act(h, "com.example.active", "top_l")));
        assert!(!ui.hit_regions.iter().any(|h| matches!(&h.action, UiAction::PluginInvokeMenuAction { plugin_id, .. } if plugin_id != "com.example.active")));
        if let Some(ref dir) = proof_dir {
            renderer
                .save_backbuffer_to_png(&dir.join("layout_slots_custom_main_1280x820.png"))
                .expect("save layout_slots_custom_main_1280x820.png");
        }

        // 3. Minimal Mode capsule at 300x300
        ui.set_minimal_mode(true);
        renderer.resize(300, 300, 1.0);
        ui.step_and_render_ex(&mut renderer, 0.016, false);
        assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
        let m_play = find_x(&ui.hit_regions, &|h| matches!(h.action, UiAction::TogglePlayPause)).unwrap();
        let m_btn = find_x(&ui.hit_regions, &|h| is_plugin_act(h, "com.example.active", "mini_btn")).unwrap();
        assert!(m_play < m_btn, "mini capsule order: play={m_play}, plugin={m_btn}");
        assert!(!ui.hit_regions.iter().any(|h| matches!(&h.action, UiAction::PluginInvokeMenuAction { plugin_id, .. } if plugin_id == "com.example.disabled")));
        if let Some(ref dir) = proof_dir {
            renderer
                .save_backbuffer_to_png(&dir.join("layout_slots_custom_mini_300x300.png"))
                .expect("save layout_slots_custom_mini_300x300.png");
        }

        // 4. Safe Mode immediately falls back to default and drops all plugin buttons
        ui.set_minimal_mode(false);
        renderer.resize(1280, 820, 1.0);
        ui.plugins_ui.safe_mode_override = Some(SafeModePolicy::active_with(SafeModeReason::CliFlag));
        ui.step_and_render_ex(&mut renderer, 0.016, false);
        assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
        let s_min = find_x(&ui.hit_regions, &|h| matches!(h.action, UiAction::WindowMinimize)).unwrap();
        let s_max = find_x(&ui.hit_regions, &|h| matches!(h.action, UiAction::WindowToggleMaximize)).unwrap();
        let s_cls = find_x(&ui.hit_regions, &|h| matches!(h.action, UiAction::WindowClose)).unwrap();
        assert!(s_min < s_max && s_max < s_cls);
        let s_home_y = find_y(&ui.hit_regions, &|h| matches!(h.action, UiAction::Navigate(PageRoute::Home))).unwrap();
        let s_viz_y = find_y(&ui.hit_regions, &|h| matches!(h.action, UiAction::Navigate(PageRoute::Visualizer))).unwrap();
        assert!(s_home_y < s_viz_y);
        assert!(find_y(&ui.hit_regions, &|h| matches!(h.action, UiAction::Navigate(PageRoute::Radio))).is_some());
        assert!(find_x(&ui.hit_regions, &|h| matches!(h.action, UiAction::ToggleShuffleMode)).is_some());
        assert!(!ui.hit_regions.iter().any(|h| matches!(h.action, UiAction::PluginInvokeMenuAction { .. })));

        drop(renderer);
        unsafe {
            use windows::Win32::System::Com::CoUninitialize;
            use windows::Win32::UI::WindowsAndMessaging::DestroyWindow;
            let _ = DestroyWindow(hwnd);
            if com_init {
                CoUninitialize();
            }
        }
    }
}
