use super::*;

/// Resting pill thumb width (DIP) when idle.
pub const SCROLLBAR_RESTING_W_DIP: f32 = 4.5;
/// Expanded pill thumb width (DIP) when hovered or actively dragged.
pub const SCROLLBAR_EXPANDED_W_DIP: f32 = 7.5;
/// Minimum proportional thumb height (DIP).
pub const SCROLLBAR_MIN_THUMB_H_DIP: f32 = 32.0;
/// Width (DIP) of the invisible right-edge interactive hit corridor for easy clicking/dragging.
pub const SCROLLBAR_HIT_CORRIDOR_W_DIP: f32 = 16.0;
/// Right-edge inset (DIP) when no A-Z index strip occupies the right edge.
pub const SCROLLBAR_DEFAULT_RIGHT_INSET_DIP: f32 = 5.0;
/// Right-edge inset (DIP) when coordinated adjacent to the Library A-Z index strip.
pub const SCROLLBAR_ALPHA_ADJACENT_RIGHT_INSET_DIP: f32 = 26.0;
/// Active visibility hold duration (seconds) after wheel/scroll activity before easing back to resting.
pub const SCROLLBAR_ACTIVE_HOLD_SEC: f32 = 1.05;

/// Computed screen-space geometry for a single frame of the floating right-edge page scrollbar.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PageScrollbarGeometry {
    /// Visible vertical track bounds (`x` aligned to thumb center corridor, `y..bottom` inside safe margins).
    pub track_rect: RectF,
    /// Generous invisible hit corridor for track click / thumb grab.
    pub hit_rect: RectF,
    /// Visual pill thumb rectangle (already scaled to current resting/expanded width).
    pub thumb_rect: RectF,
    /// Normalized scroll fraction (`0.0..=1.0`).
    pub scroll_frac: f32,
}

/// Self-contained state machine for the floating right-edge page scrollbar.
/// Settles cleanly to `is_animating() == false` (0% idle CPU) once post-scroll hold & hover easing finish.
#[derive(Clone, Debug)]
pub struct PageScrollbarState {
    /// `0.0` (subtle resting) -> `1.0` (active after scroll / hover / drag).
    pub activity_t: f32,
    /// `0.0` (resting 4.5 DIP) -> `1.0` (hovered/dragged 7.5 DIP).
    pub hover_t: f32,
    /// Countdown (seconds) keeping the scrollbar gently highlighted after scroll motion.
    pub hold_remaining_sec: f32,
    /// Last observed `scroll_y` used to detect programmatic/wheel scroll movement.
    pub last_observed_scroll_y: f32,
    /// Last rendered interactive hit corridor for `on_mouse_move` wake detection.
    pub last_hit_rect: RectF,
}

impl Default for PageScrollbarState {
    fn default() -> Self {
        Self {
            activity_t: 0.0,
            hover_t: 0.0,
            hold_remaining_sec: 0.0,
            last_observed_scroll_y: 0.0,
            last_hit_rect: RectF::default(),
        }
    }
}

impl PageScrollbarState {
    /// Resets transient scrollbar visibility on route transitions while keeping resting state clean.
    pub fn reset_for_route(&mut self, scroll_y: f32) {
        self.activity_t = 0.0;
        self.hover_t = 0.0;
        self.hold_remaining_sec = 0.0;
        self.last_observed_scroll_y = scroll_y;
        self.last_hit_rect = RectF::default();
    }

    /// Signals user scroll activity so the thumb smoothly fades up and holds briefly before resting.
    pub fn note_scroll_activity(&mut self, reduce_motion: bool) {
        if reduce_motion {
            self.activity_t = 0.0;
            self.hold_remaining_sec = 0.0;
        } else {
            self.hold_remaining_sec = SCROLLBAR_ACTIVE_HOLD_SEC;
        }
    }

    /// Returns `true` only while scrollbar opacity/width or post-scroll hold is actively transitioning.
    /// Once settled at resting (or steadily hovered/dragged at target `1.0`), returns `false` for 0% idle CPU.
    #[inline]
    pub fn is_animating(&self, is_dragging: bool) -> bool {
        if is_dragging {
            return (1.0 - self.hover_t).abs() > 0.005 || (1.0 - self.activity_t).abs() > 0.005;
        }
        if self.hold_remaining_sec > 0.0 {
            return true;
        }
        let act_moving = self.activity_t > 0.005 && self.activity_t < 0.995;
        let hov_moving = self.hover_t > 0.005 && self.hover_t < 0.995;
        act_moving || hov_moving
    }

    /// Advances scrollbar hover & post-scroll opacity animations by `dt` seconds.
    pub fn step(
        &mut self,
        dt: f32,
        scroll_y: f32,
        scroll_vel_y: f32,
        max_scroll_y: f32,
        hovered: bool,
        dragging: bool,
        reduce_motion: bool,
    ) {
        if max_scroll_y <= 1.0 {
            self.activity_t = 0.0;
            self.hover_t = 0.0;
            self.hold_remaining_sec = 0.0;
            self.last_observed_scroll_y = scroll_y;
            self.last_hit_rect = RectF::default();
            return;
        }

        let scrolled_delta = (scroll_y - self.last_observed_scroll_y).abs() > 0.35;
        self.last_observed_scroll_y = scroll_y;
        let scrolling_now = scrolled_delta || scroll_vel_y.abs() > 2.0;

        if reduce_motion {
            self.hold_remaining_sec = 0.0;
            self.hover_t = if hovered || dragging { 1.0 } else { 0.0 };
            self.activity_t = if hovered || dragging || scrolling_now {
                1.0
            } else {
                0.0
            };
            return;
        }

        if scrolling_now || dragging {
            self.hold_remaining_sec = SCROLLBAR_ACTIVE_HOLD_SEC;
        } else if !hovered && self.hold_remaining_sec > 0.0 {
            self.hold_remaining_sec = (self.hold_remaining_sec - dt).max(0.0);
        }

        let target_hover = if hovered || dragging { 1.0f32 } else { 0.0f32 };
        let target_act = if hovered || dragging || self.hold_remaining_sec > 0.0 {
            1.0f32
        } else {
            0.0f32
        };

        let hov_rate = if target_hover > self.hover_t { 18.0 } else { 11.0 };
        let hov_k = (1.0 - (-hov_rate * dt).exp()).clamp(0.02, 1.0);
        self.hover_t += (target_hover - self.hover_t) * hov_k;
        if (target_hover - self.hover_t).abs() < 0.004 {
            self.hover_t = target_hover;
        }

        let act_rate = if target_act > self.activity_t { 16.0 } else { 5.2 };
        let act_k = (1.0 - (-act_rate * dt).exp()).clamp(0.02, 1.0);
        self.activity_t += (target_act - self.activity_t) * act_k;
        if (target_act - self.activity_t).abs() < 0.004 {
            self.activity_t = target_act;
        }
    }

    /// Evaluates current pill ink alpha in `[0.16..0.52]` (default `[0.24..0.52]`, slightly lighter at
    /// rest when sitting next to the Library A-Z scrubber so the alphabet letters remain dominant).
    #[inline]
    pub fn thumb_ink_alpha(&self, dragging: bool, alpha_index_adjacent: bool) -> f32 {
        let resting = if alpha_index_adjacent { 0.16 } else { 0.24 };
        let active_scroll = 0.36;
        let hovered = 0.46;
        let dragged = 0.52;
        if dragging {
            dragged
        } else {
            let base = resting + (active_scroll - resting) * self.activity_t.clamp(0.0, 1.0);
            base + (hovered - base) * self.hover_t.clamp(0.0, 1.0)
        }
    }

    /// Evaluates current pill thumb width (`4.5` resting -> `7.5` hovered/dragged).
    #[inline]
    pub fn thumb_width(&self, dragging: bool) -> f32 {
        let t = if dragging {
            1.0
        } else {
            self.hover_t.clamp(0.0, 1.0)
        };
        SCROLLBAR_RESTING_W_DIP + (SCROLLBAR_EXPANDED_W_DIP - SCROLLBAR_RESTING_W_DIP) * t
    }
}

/// Returns `true` when `route` should display the floating right-edge scrollbar (when scrollable).
#[inline]
pub fn route_supports_page_scrollbar(route: &PageRoute, albums_cover_flow: bool) -> bool {
    match route {
        PageRoute::Visualizer => false,
        PageRoute::LibAlbums => !albums_cover_flow,
        PageRoute::Home
        | PageRoute::Browse
        | PageRoute::Radio
        | PageRoute::Search
        | PageRoute::ContainerDetail { .. }
        | PageRoute::LocalMusic
        | PageRoute::LibRecent
        | PageRoute::LibArtists
        | PageRoute::LibSongs
        | PageRoute::LibForYou
        | PageRoute::LibPlaylists
        | PageRoute::LibDownloads
        | PageRoute::Settings => true,
    }
}

/// Computes the safe track/thumb geometry for the floating right-edge scrollbar.
/// Returns `None` whenever `max_scroll_y <= 1.0` or the available vertical track is too short.
pub fn compute_page_scrollbar_geometry(
    content_area: RectF,
    top_safe_y: f32,
    bottom_safe_y: f32,
    scroll_y: f32,
    max_scroll_y: f32,
    thumb_w: f32,
    alpha_index_adjacent: bool,
) -> Option<PageScrollbarGeometry> {
    if !max_scroll_y.is_finite() || max_scroll_y <= 1.0 {
        return None;
    }
    let track_top = (content_area.y + top_safe_y).max(content_area.y + 8.0);
    let track_bottom = (content_area.bottom() - bottom_safe_y).min(content_area.bottom() - 8.0);
    let track_h = track_bottom - track_top;
    if track_h < SCROLLBAR_MIN_THUMB_H_DIP + 8.0 {
        return None;
    }

    let viewport_h = content_area.h.max(1.0);
    let total_h = viewport_h + max_scroll_y;
    let visible_ratio = (viewport_h / total_h).clamp(0.0, 1.0);
    let thumb_h = (track_h * visible_ratio).clamp(SCROLLBAR_MIN_THUMB_H_DIP, track_h);
    let scroll_frac = (scroll_y / max_scroll_y).clamp(0.0, 1.0);
    let travel = (track_h - thumb_h).max(0.0);
    let thumb_y = track_top + travel * scroll_frac;

    let right_inset = if alpha_index_adjacent {
        SCROLLBAR_ALPHA_ADJACENT_RIGHT_INSET_DIP
    } else {
        SCROLLBAR_DEFAULT_RIGHT_INSET_DIP
    };
    let w = thumb_w.clamp(SCROLLBAR_RESTING_W_DIP, SCROLLBAR_EXPANDED_W_DIP);
    let thumb_x = (content_area.right() - right_inset - w).max(content_area.x + 2.0);
    let track_rect = RectF::new(
        (content_area.right() - right_inset - SCROLLBAR_EXPANDED_W_DIP).max(content_area.x + 2.0),
        track_top,
        SCROLLBAR_EXPANDED_W_DIP,
        track_h,
    );
    let hit_w = if alpha_index_adjacent {
        12.0
    } else {
        SCROLLBAR_HIT_CORRIDOR_W_DIP
    };
    let hit_x = if alpha_index_adjacent {
        (thumb_x + w * 0.5 - hit_w * 0.5).max(content_area.x)
    } else {
        (content_area.right() - hit_w).max(content_area.x)
    };
    let hit_rect = RectF::new(hit_x, track_top - 4.0, hit_w, track_h + 8.0);
    let thumb_rect = RectF::new(thumb_x, thumb_y, w, thumb_h);

    Some(PageScrollbarGeometry {
        track_rect,
        hit_rect,
        thumb_rect,
        scroll_frac,
    })
}

/// Computes the vertical grab offset when initiating a scrollbar click/drag at `mouse_y`:
/// - Clicking inside the thumb preserves the exact pointer offset (`mouse_y - thumb.y`) so the
///   thumb never jumps under the cursor.
/// - Clicking on the track outside the thumb centers the thumb at `mouse_y` (`thumb.h * 0.5`).
#[inline]
pub fn compute_scrollbar_grab_offset(thumb: RectF, mouse_y: f32) -> f32 {
    if mouse_y >= thumb.y && mouse_y <= thumb.bottom() {
        (mouse_y - thumb.y).clamp(0.0, thumb.h)
    } else {
        thumb.h * 0.5
    }
}

/// Maps pointer `mouse_y` + `grab_offset_y` on `track_rect` directly into a clamped `scroll_y` in `0.0..=max_scroll_y`.
#[inline]
pub fn scrub_scroll_y_from_pointer(
    track_rect: RectF,
    thumb_h: f32,
    grab_offset_y: f32,
    mouse_y: f32,
    max_scroll_y: f32,
) -> f32 {
    if !max_scroll_y.is_finite() || max_scroll_y <= 0.0 {
        return 0.0;
    }
    let travel = track_rect.h - thumb_h;
    if travel <= 0.5 {
        return 0.0;
    }
    let frac = ((mouse_y - grab_offset_y - track_rect.y) / travel).clamp(0.0, 1.0);
    frac * max_scroll_y
}

impl AppUi {
    /// Returns the safe vertical margins `(top_safe_y, bottom_safe_y)` for the floating scrollbar
    /// relative to `content_area`, respecting the top navigation bar / Settings dock and bottom MiniPlayer.
    pub(in crate::app_ui) fn page_scrollbar_safe_margins(&self) -> (f32, f32) {
        let top = if self.route == PageRoute::Settings && self.settings_nav.is_dock_bar_visible() {
            self.settings_nav.top_guard_bottom() + 8.0
        } else {
            TOP_BAR_GUARD_H + 8.0
        };
        let bottom = Theme::MINI_PLAYER_HEIGHT + Theme::MINI_PLAYER_BOTTOM_MARGIN + 12.0;
        (top, bottom)
    }

    /// Draws the floating right-edge page scrollbar and registers its click/drag hit region.
    pub(in crate::app_ui) fn draw_page_scrollbar_overlay(
        &mut self,
        r: &mut D2DRenderer,
        content_area: RectF,
    ) {
        if self.show_lyrics_overlay
            || self.minimal_mode
            || !route_supports_page_scrollbar(&self.route, self.albums_cover_flow)
        {
            self.page_scrollbar.last_hit_rect = RectF::default();
            return;
        }
        let dragging = matches!(self.active_drag, Some(ActiveDrag::PageScrollbar { .. }));
        let alpha_adj = self.alpha_index.visible;
        let (top_safe, bot_safe) = self.page_scrollbar_safe_margins();
        let thumb_w = self.page_scrollbar.thumb_width(dragging);
        let Some(geom) = compute_page_scrollbar_geometry(
            content_area,
            top_safe,
            bot_safe,
            self.scroll_y,
            self.max_scroll_y,
            thumb_w,
            alpha_adj,
        ) else {
            self.page_scrollbar.last_hit_rect = RectF::default();
            return;
        };

        self.page_scrollbar.last_hit_rect = geom.hit_rect;

        // Subtle translucent track capsule only while hovered or dragging (zero resting clutter)
        let track_a = if dragging {
            0.09
        } else {
            0.06 * self.page_scrollbar.hover_t.clamp(0.0, 1.0)
        };
        if track_a > 0.004 {
            let track_pill = RectF::new(
                geom.thumb_rect.x - 1.5,
                geom.track_rect.y,
                geom.thumb_rect.w + 3.0,
                geom.track_rect.h,
            );
            r.fill_rounded_rect(track_pill, track_pill.w * 0.5, Theme::ink(track_a));
        }

        let ink_a = self.page_scrollbar.thumb_ink_alpha(dragging, alpha_adj);
        let rad = geom.thumb_rect.w * 0.5;
        r.fill_rounded_rect(geom.thumb_rect, rad, Theme::ink(ink_a));
        // Hairline adaptive contrast edge so the thumb stays crisp over both vivid artwork and porcelain white
        let rim = if Theme::is_light() {
            Color::rgba(255, 255, 255, 0.34 * (0.5 + 0.5 * self.page_scrollbar.hover_t))
        } else {
            Color::rgba(0, 0, 0, 0.24 * (0.5 + 0.5 * self.page_scrollbar.hover_t))
        };
        r.stroke_rounded_rect(geom.thumb_rect, rad, rim, 0.75);

        self.hit_regions.push(HitRegion {
            rect: geom.hit_rect,
            action: UiAction::ScrubPageScrollbar {
                track: geom.track_rect,
                thumb: geom.thumb_rect,
            },
        });
    }
}
