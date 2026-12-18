use super::*;

/// Computes the screen-clamped rectangle and horizontal opening side (`true` = right of parent)
/// for a cascading floating submenu anchored to `anchor_row` inside `parent_rect`.
pub fn compute_cascading_submenu_rect(
    parent_rect: RectF,
    anchor_row: RectF,
    sub_w: f32,
    sub_h: f32,
    win_rect: RectF,
) -> (RectF, bool) {
    const GAP: f32 = 4.0;
    const MARGIN: f32 = 12.0;
    let w = sub_w.min((win_rect.w - MARGIN * 2.0).max(120.0));
    let h = sub_h.min((win_rect.h - MARGIN * 2.0).max(60.0));
    let right_x = parent_rect.right() + GAP;
    let left_x = parent_rect.x - GAP - w;
    let fits_right = right_x + w <= win_rect.right() - MARGIN;
    let fits_left = left_x >= win_rect.x + MARGIN;
    let opened_right = if fits_right {
        true
    } else if fits_left {
        false
    } else {
        (win_rect.right() - parent_rect.right()) >= (parent_rect.x - win_rect.x)
    };
    let min_x = win_rect.x + MARGIN;
    let max_x = (win_rect.right() - w - MARGIN).max(min_x);
    let x = (if opened_right { right_x } else { left_x }).clamp(min_x, max_x);
    let min_y = win_rect.y + MARGIN;
    let max_y = (win_rect.bottom() - h - MARGIN).max(min_y);
    let y = (anchor_row.y - 6.0).clamp(min_y, max_y);
    (RectF::new(x, y, w, h), opened_right)
}

/// Returns `true` when `pt` is inside `anchor_row`, inside `sub_rect`, crossing the horizontal
/// gap between them, or inside the diagonal aim-triangle gliding from `anchor_row` toward
/// `sub_rect`'s top/bottom edges so users can reach any child row without prematurely closing it.
pub fn is_in_submenu_hover_corridor(pt: (f32, f32), anchor_row: RectF, sub_rect: RectF) -> bool {
    if sub_rect.w <= 1.0 || sub_rect.h <= 1.0 || anchor_row.w <= 1.0 {
        return false;
    }
    if sub_rect.contains(pt.0, pt.1) || anchor_row.contains(pt.0, pt.1) {
        return true;
    }
    let opened_right = sub_rect.center_x() >= anchor_row.center_x();
    let pad = 6.0f32;
    let (gap_x0, gap_x1) = if opened_right {
        (anchor_row.right() - 2.0, sub_rect.x + 2.0)
    } else {
        (sub_rect.right() - 2.0, anchor_row.x + 2.0)
    };
    if pt.0 >= gap_x0
        && pt.0 <= gap_x1
        && pt.1 >= anchor_row.y.min(sub_rect.y) - pad
        && pt.1 <= anchor_row.bottom().max(sub_rect.bottom()) + pad
    {
        return true;
    }
    let apex = (
        if opened_right {
            anchor_row.x + anchor_row.w * 0.35
        } else {
            anchor_row.right() - anchor_row.w * 0.35
        },
        anchor_row.center_y(),
    );
    let near_x = if opened_right {
        sub_rect.x
    } else {
        sub_rect.right()
    };
    let b = (near_x, sub_rect.y - pad);
    let c = (near_x, sub_rect.bottom() + pad);
    let sign = |p1: (f32, f32), p2: (f32, f32), p3: (f32, f32)| -> f32 {
        (p1.0 - p3.0) * (p2.1 - p3.1) - (p2.0 - p3.0) * (p1.1 - p3.1)
    };
    let d1 = sign(pt, apex, b);
    let d2 = sign(pt, b, c);
    let d3 = sign(pt, c, apex);
    let has_neg = d1 < 0.0 || d2 < 0.0 || d3 < 0.0;
    let has_pos = d1 > 0.0 || d2 > 0.0 || d3 > 0.0;
    !(has_neg && has_pos)
}

enum CascadingSubmenuItem {
    Option {
        label: String,
        action: UiAction,
        selected: bool,
    },
    IconOption {
        icon: SfIcon,
        label: String,
        action: UiAction,
        selected: bool,
        toggle_state: Option<bool>,
    },
    Divider,
}

impl AppUi {
    // ========================================================================
    // Floating Popovers (Up Next Queue & Volume/Output Quick Popover) + Banner
    // ========================================================================
    pub(in crate::app_ui) fn draw_queue_popover(&mut self, r: &mut D2DRenderer, area: RectF) {
        let is_closing = !self.show_queue_popover;
        let open_t = if self.settings.reduce_motion {
            if is_closing { 0.0 } else { 1.0 }
        } else {
            self.queue_popover_open_spring.value
        };
        if open_t <= 0.012 {
            return;
        }
        let q = self.active_queue_tracks_cached();
        let pop_w = 336.0;
        let pop_h = 368.0f32.min((area.h - 140.0).max(220.0));
        let computed_pop = RectF::new(
            (area.center_x() + Theme::MINI_PLAYER_MAX_WIDTH * 0.5 - pop_w)
                .min(area.right() - pop_w - 18.0),
            area.bottom()
                - Theme::MINI_PLAYER_HEIGHT
                - Theme::MINI_PLAYER_BOTTOM_MARGIN
                - pop_h
                - 10.0,
            pop_w,
            pop_h,
        );
        let pop = if is_closing && self.queue_popover_rect.w > 10.0 && self.queue_popover_rect.h > 10.0
        {
            self.queue_popover_rect
        } else {
            self.queue_popover_rect = computed_pop;
            computed_pop
        };
        let hit_mark = self.hit_regions.len();
        if !is_closing {
            // Swallow background clicks on popover glass so they never click underlying rows!
            self.hit_regions.push(HitRegion {
                rect: pop,
                action: UiAction::SwallowClick,
            });
        }
        let anchor = if self.queue_popover_anchor.w > 4.0 && self.queue_popover_anchor.h > 4.0 {
            self.queue_popover_anchor
        } else {
            RectF::new(pop.right() - 28.0, pop.bottom() + 18.0, 32.0, 32.0)
        };
        let morph = compute_popover_morph(pop, anchor, 18.0, open_t, is_closing, false);
        r.draw_liquid_glass_ex(
            morph.rect,
            morph.radius,
            20.0,
            Theme::glass_regular_fill(),
            Theme::glass_rim_light(),
            morph.glass_alpha,
            morph.shadow_scale,
            morph.blur_boost,
            self.glass_off(),
        );
        if morph.content_alpha <= 0.015 {
            if is_closing {
                self.hit_regions.truncate(hit_mark);
            }
            return;
        }
        let morph_guard = self.begin_popover_morph_content(r, pop, &morph);
        let playing_be = self.effective_playing_backend();
        let queue_hdr = if self.hybrid_queue_active {
            format!("待播清单（混合队列 · {}）", q.len())
        } else if playing_be != self.settings.playback_backend {
            format!("待播清单 ({}) · {}", q.len(), playing_be.short_label())
        } else {
            format!("待播清单 ({})", q.len())
        };
        r.draw_text(
            &queue_hdr,
            RectF::new(pop.x + 16.0, pop.y + 12.0, pop.w - 32.0, 22.0),
            14.0,
            700,
            Theme::text_primary(),
            TextAlign::Left,
            true,
            false,
        );

        if q.is_empty() {
            self.queue_max_scroll_y = 0.0;
            self.queue_scroll_y = 0.0;
            self.queue_scroll_target_y = 0.0;
            self.queue_scroll_vel_y = 0.0;
            r.draw_text(
                "当前待播列表为空",
                RectF::new(pop.x + 16.0, pop.center_y() - 14.0, pop.w - 32.0, 28.0),
                13.0,
                400,
                Theme::text_secondary(),
                TextAlign::Center,
                true,
                false,
            );
            Self::end_popover_morph_content(r, morph_guard);
            if is_closing {
                self.hit_regions.truncate(hit_mark);
            }
            return;
        }

        let list_rect = RectF::new(pop.x + 6.0, pop.y + 40.0, pop.w - 12.0, pop.h - 48.0);
        let row_stride = 40.0f32;
        let total_h = (q.len() as f32) * row_stride;
        self.queue_max_scroll_y = (total_h - list_rect.h).max(0.0);
        self.queue_scroll_target_y = self.queue_scroll_target_y.clamp(0.0, self.queue_max_scroll_y);
        self.queue_scroll_y = self.queue_scroll_y.clamp(0.0, self.queue_max_scroll_y);

        let right_pad = if self.queue_max_scroll_y > 1.0 { 16.0 } else { 10.0 };
        r.push_clip(list_rect);
        let q_start = ((self.queue_scroll_y / row_stride).floor() as isize)
            .clamp(0, q.len() as isize) as usize;
        let q_end = ((((self.queue_scroll_y + list_rect.h) / row_stride).ceil() as isize) + 1)
            .clamp(q_start as isize, q.len() as isize) as usize;
        for idx in q_start..q_end {
            let tr = &q[idx];
            let y = list_rect.y + (idx as f32) * row_stride - self.queue_scroll_y;
            if y + 38.0 < list_rect.y || y > list_rect.bottom() {
                continue;
            }
            let row = RectF::new(pop.x + 10.0, y, pop.w - 10.0 - right_pad, 38.0);
            let clip_y0 = row.y.max(list_rect.y);
            let clip_y1 = row.bottom().min(list_rect.bottom());
            let hit_r = RectF::new(row.x, clip_y0, row.w, (clip_y1 - clip_y0).max(0.0));
            let is_cur = self
                .smtc
                .adam_id
                .as_deref()
                .is_some_and(|a| a == tr.effective_adam_id_str());
            if is_cur {
                r.fill_rounded_rect(row, 8.0, Theme::row_active());
            } else if hit_r.h > 1.0 && hit_r.contains(self.mouse_pos.0, self.mouse_pos.1) {
                r.fill_rounded_rect(row, 8.0, Theme::row_hover());
            }
            r.draw_text(
                &format!("{}.", idx + 1),
                RectF::new(row.x + 6.0, row.y + 3.0, 26.0, 18.0),
                11.4,
                if is_cur { 600 } else { 400 },
                if is_cur {
                    Theme::accent()
                } else {
                    Theme::text_muted()
                },
                TextAlign::Right,
                true,
                false,
            );
            r.draw_text(
                &tr.name,
                RectF::new(row.x + 38.0, row.y + 3.0, row.w - 46.0, 18.0),
                13.0,
                if is_cur { 600 } else { 400 },
                if is_cur {
                    Theme::accent()
                } else {
                    Theme::text_primary()
                },
                TextAlign::Left,
                true,
                false,
            );
            r.draw_text(
                &tr.artist_name,
                RectF::new(row.x + 38.0, row.y + 19.0, row.w - 46.0, 15.0),
                11.2,
                400,
                Theme::text_secondary(),
                TextAlign::Left,
                true,
                false,
            );
            if hit_r.h > 2.0 {
                self.hit_regions.push(HitRegion {
                    rect: hit_r,
                    action: UiAction::JumpQueueIndex(idx),
                });
            }
        }
        r.pop_clip();

        // Translucent scrollbar indicator when queue exceeds viewport
        if self.queue_max_scroll_y > 1.0 {
            let track_h = (list_rect.h - 8.0).max(20.0);
            let thumb_h = ((list_rect.h / total_h.max(1.0)) * track_h).clamp(24.0, track_h);
            let frac = (self.queue_scroll_y / self.queue_max_scroll_y).clamp(0.0, 1.0);
            let thumb_y = list_rect.y + 4.0 + frac * (track_h - thumb_h);
            r.fill_rounded_rect(
                RectF::new(pop.right() - 8.0, list_rect.y + 4.0, 3.5, track_h),
                2.0,
                Theme::ink(0.08),
            );
            r.fill_rounded_rect(
                RectF::new(pop.right() - 8.0, thumb_y, 3.5, thumb_h),
                2.0,
                Theme::ink(0.32),
            );
        }
        Self::end_popover_morph_content(r, morph_guard);
        if is_closing {
            self.hit_regions.truncate(hit_mark);
        }
    }

    pub(in crate::app_ui) fn draw_more_popover(&mut self, r: &mut D2DRenderer, area: RectF) {
        let is_closing = !self.show_more_popover;
        let open_t = if self.settings.reduce_motion {
            if is_closing { 0.0 } else { 1.0 }
        } else {
            self.more_popover_anim_t.clamp(0.0, 1.0)
        };
        if open_t <= 0.008 {
            return;
        }
        let has_track = !self.smtc.title.trim().is_empty();
        let parsed_artists =
            backends::split_artist_names(&self.smtc.artist, Some(&self.smtc.title));
        let more_artist_submenu_items = if parsed_artists.len() >= 2 {
            parsed_artists.clone()
        } else {
            Vec::new()
        };
        if more_artist_submenu_items.len() < 2 {
            self.more_popover_artist_submenu_open = false;
        }
        self.more_popover_artist_row_rect = RectF::default();
        let has_album = !self.smtc.album.trim().is_empty();
        let mut extra_rows = 0usize;
        let mut content_w = 224.0f32;
        if parsed_artists.len() == 1 {
            extra_rows += 1;
            let lbl = format!("前往艺人 · {}", parsed_artists[0]);
            content_w = content_w.max(r.measure_single_line_text_width(&lbl, 13.0, 600).ceil() + 74.0);
        } else if parsed_artists.len() >= 2 {
            extra_rows += 1;
            let lbl = format!("前往艺人 ({} 位)", parsed_artists.len());
            content_w = content_w.max(r.measure_single_line_text_width(&lbl, 13.0, 600).ceil() + 88.0);
        }
        if has_album {
            extra_rows += 1;
            let lbl = format!("前往专辑 · {}", self.smtc.album);
            content_w = content_w.max(r.measure_single_line_text_width(&lbl, 13.0, 600).ceil() + 74.0);
        }
        if has_track && self.smtc.adam_id.as_deref().is_some_and(|a| !a.is_empty()) {
            extra_rows += 1;
        }
        let show_am_exclusive = self.is_am_exclusive_ui_eligible();
        if show_am_exclusive {
            content_w = content_w.max(236.0);
        }
        let exclusive_sec_h = if show_am_exclusive { 52.0 } else { 0.0 };
        let desktop_lyrics_sec_h = 52.0;
        let pop_w = content_w
            .clamp(224.0, 254.0)
            .min((area.w - 28.0).max(200.0));
        let sleep_sec_h = 102.0;
        let extra_row_h = 38.0;
        let pop_h = 148.0
            + exclusive_sec_h
            + desktop_lyrics_sec_h
            + sleep_sec_h
            + (extra_rows as f32) * extra_row_h
            + if extra_rows > 0 { 10.0 } else { 0.0 };
        let computed_pop = RectF::new(
            (area.center_x() + Theme::MINI_PLAYER_MAX_WIDTH * 0.5 - pop_w - 40.0)
                .min(area.right() - pop_w - 24.0),
            area.bottom() - Theme::MINI_PLAYER_HEIGHT - Theme::MINI_PLAYER_BOTTOM_MARGIN - pop_h - 10.0,
            pop_w,
            pop_h,
        );
        let pop = if is_closing && self.more_popover_rect.w > 10.0 && self.more_popover_rect.h > 10.0
        {
            self.more_popover_rect
        } else {
            self.more_popover_rect = computed_pop;
            computed_pop
        };
        let hit_mark = self.hit_regions.len();
        if !is_closing {
            self.hit_regions.push(HitRegion {
                rect: pop,
                action: UiAction::SwallowClick,
            });
        }
        let anchor = if self.more_popover_anchor.w > 4.0 && self.more_popover_anchor.h > 4.0 {
            self.more_popover_anchor
        } else {
            RectF::new(pop.right() - 28.0, pop.bottom() + 18.0, 32.0, 32.0)
        };
        let pose = compute_liquid_glass_more_pose(pop, anchor, 28.0, open_t, is_closing);
        r.draw_liquid_glass_more_popover(
            pose.rect,
            pose.radius,
            pose.alpha,
            pose.shadow_scale,
            pose.blur_boost,
            self.glass_off(),
        );
        if pose.alpha <= 0.015 {
            if is_closing {
                self.hit_regions.truncate(hit_mark);
            }
            return;
        }
        let morph_guard = self.begin_liquid_glass_more_content(r, pop, &pose);
        let lgd_hover_pill = |t: f32| {
            if Theme::is_light() {
                Color::rgba(0, 0, 0, 0.065 * t)
            } else {
                Color::rgba(255, 255, 255, 0.095 * t)
            }
        };
        let lgd_div_col = if Theme::is_light() {
            Color::rgba(0, 0, 0, 0.07)
        } else {
            Color::rgba(255, 255, 255, 0.08)
        };

        let vol = self
            .smtc
            .volume
            .unwrap_or(self.settings.playback_volume)
            .clamp(0.0, 1.0) as f32;
        r.draw_icon(
            SfIcon::Speaker,
            RectF::new(pop.x + 18.0, pop.y + 18.0, 15.0, 15.0),
            Theme::text_secondary(),
        );
        r.draw_text(
            &format!("播放音量  {:.0}%", vol * 100.0),
            RectF::new(pop.x + 40.0, pop.y + 15.0, pop.w - 58.0, 20.0),
            13.2,
            600,
            Theme::text_primary(),
            TextAlign::Left,
            true,
            false,
        );

        let vbar = RectF::new(pop.x + 18.0, pop.y + 46.0, pop.w - 36.0, 6.0);
        r.fill_rounded_rect(vbar, 3.0, Theme::ink(0.16));
        r.fill_rounded_rect(
            RectF::new(vbar.x, vbar.y, (vbar.w * vol).max(6.0), vbar.h),
            3.0,
            Theme::text_primary(),
        );
        self.hit_regions.push(HitRegion {
            rect: RectF::new(vbar.x, pop.y + 36.0, vbar.w, 26.0),
            action: UiAction::ScrubPopoverVolume(vbar),
        });

        // Optional WASAPI Exclusive (SRC Bypass) toggle for Apple Music Native
        let mut iy = pop.y + 68.0;
        if show_am_exclusive {
            r.draw_line(pop.x + 20.0, iy - 4.0, pop.right() - 20.0, iy - 4.0, lgd_div_col, 1.0);
            let ex_row = RectF::new(pop.x + 12.0, iy, pop.w - 24.0, 44.0);
            let ex_hov = ex_row.contains(self.mouse_pos.0, self.mouse_pos.1);
            let ex_hov_t = self.eval_hover_alpha(fnv1a_hover_key("more_lgd", "exclusive"), ex_hov);
            if ex_hov_t > 0.005 {
                r.fill_rounded_rect(ex_row, ex_row.h * 0.5, lgd_hover_pill(ex_hov_t));
            }
            let (ex_sub, ex_sub_col) = self.am_exclusive_status_summary();
            r.draw_icon(
                SfIcon::Speaker,
                RectF::new(ex_row.x + 12.0, ex_row.center_y() - 8.0, 16.0, 16.0),
                Theme::text_secondary(),
            );
            r.draw_text(
                "WASAPI 独占输出",
                RectF::new(ex_row.x + 36.0, ex_row.y + 4.0, ex_row.w - 84.0, 18.0),
                12.8,
                600,
                Theme::text_primary(),
                TextAlign::Left,
                true,
                false,
            );
            r.draw_text(
                &ex_sub,
                RectF::new(ex_row.x + 36.0, ex_row.y + 23.0, ex_row.w - 84.0, 16.0),
                10.8,
                if self.settings.am_exclusive_enabled { 500 } else { 400 },
                ex_sub_col,
                TextAlign::Left,
                true,
                false,
            );
            let ex_on = self.settings.am_exclusive_enabled;
            let sw = RectF::new(ex_row.right() - 44.0, ex_row.center_y() - 9.5, 34.0, 19.0);
            r.fill_rounded_rect(
                sw,
                9.5,
                if ex_on {
                    Theme::signal_green().with_alpha(0.92)
                } else {
                    Theme::ink(0.18)
                },
            );
            let knob_x = if ex_on { sw.right() - 9.5 } else { sw.x + 9.5 };
            r.fill_circle(knob_x, sw.center_y(), 7.0, Color::rgb(255, 255, 255));
            self.hit_regions.push(HitRegion {
                rect: ex_row,
                action: UiAction::ToggleAmExclusiveMode,
            });
            iy += exclusive_sec_h;
        }

        // Desktop Lyrics Overlay toggle + quick Unlock pill when locked
        {
            r.draw_line(pop.x + 20.0, iy - 4.0, pop.right() - 20.0, iy - 4.0, lgd_div_col, 1.0);
            let dl_on = self.settings.desktop_lyrics_enabled;
            let dl_locked = self.settings.desktop_lyrics_locked;
            let show_unlock = dl_on && dl_locked;
            let dl_row = RectF::new(pop.x + 12.0, iy, pop.w - 24.0, 44.0);
            let sw = RectF::new(dl_row.right() - 44.0, dl_row.center_y() - 9.5, 34.0, 19.0);
            let unlock_r = RectF::new(sw.x - 50.0, dl_row.center_y() - 11.0, 44.0, 22.0);
            let unlock_hov = show_unlock && unlock_r.contains(self.mouse_pos.0, self.mouse_pos.1);
            let dl_hov = dl_row.contains(self.mouse_pos.0, self.mouse_pos.1) && !unlock_hov;
            let dl_hov_t = self.eval_hover_alpha(fnv1a_hover_key("more_lgd", "desktop_lyrics"), dl_hov);
            if dl_hov_t > 0.005 {
                r.fill_rounded_rect(dl_row, dl_row.h * 0.5, lgd_hover_pill(dl_hov_t));
            }
            r.draw_icon(
                SfIcon::LyricsBubble,
                RectF::new(dl_row.x + 12.0, dl_row.center_y() - 8.0, 16.0, 16.0),
                Theme::text_secondary(),
            );
            let right_reserve = if show_unlock { 132.0 } else { 84.0 };
            r.draw_text(
                "桌面悬浮歌词",
                RectF::new(dl_row.x + 36.0, dl_row.y + 4.0, dl_row.w - right_reserve, 18.0),
                12.8,
                600,
                Theme::text_primary(),
                TextAlign::Left,
                true,
                false,
            );
            let (dl_sub, dl_sub_col) = if show_unlock {
                ("已锁定（鼠标穿透）", Color::rgb(255, 159, 10))
            } else if dl_on {
                ("独立悬浮歌词窗", Theme::signal_green())
            } else {
                ("未开启", Theme::text_muted())
            };
            r.draw_text(
                dl_sub,
                RectF::new(dl_row.x + 36.0, dl_row.y + 23.0, dl_row.w - right_reserve, 16.0),
                10.8,
                if dl_on { 500 } else { 400 },
                dl_sub_col,
                TextAlign::Left,
                true,
                false,
            );
            r.fill_rounded_rect(
                sw,
                9.5,
                if dl_on {
                    Theme::signal_green().with_alpha(0.92)
                } else {
                    Theme::ink(0.18)
                },
            );
            let knob_x = if dl_on { sw.right() - 9.5 } else { sw.x + 9.5 };
            r.fill_circle(knob_x, sw.center_y(), 7.0, Color::rgb(255, 255, 255));
            self.hit_regions.push(HitRegion {
                rect: dl_row,
                action: UiAction::ToggleDesktopLyrics,
            });
            if show_unlock {
                r.fill_rounded_rect(
                    unlock_r,
                    11.0,
                    Color::rgba(255, 159, 10, if unlock_hov { 0.34 } else { 0.22 }),
                );
                r.stroke_rounded_rect(unlock_r, 11.0, Color::rgba(255, 159, 10, 0.55), 1.0);
                r.draw_text(
                    "解锁",
                    unlock_r,
                    11.0,
                    600,
                    Theme::text_primary(),
                    TextAlign::Center,
                    true,
                    false,
                );
                self.hit_regions.push(HitRegion {
                    rect: unlock_r,
                    action: UiAction::SetDesktopLyricsLocked(false),
                });
            }
            iy += desktop_lyrics_sec_h;
        }

        // Sleep Timer (`定时关闭`)
        r.draw_line(pop.x + 20.0, iy - 4.0, pop.right() - 20.0, iy - 4.0, lgd_div_col, 1.0);
        let sleep_status = match self.sleep_timer {
            SleepTimerMode::Off => "未开启".to_string(),
            SleepTimerMode::Minutes { .. } => {
                let rem = self.sleep_timer.remaining_sec().unwrap_or(0);
                format!("剩余 {:02}:{:02}", rem / 60, rem % 60)
            }
            SleepTimerMode::EndOfTrack { .. } => "播完当前曲目后暂停".to_string(),
        };
        let sleep_accent = self.settings.playback_backend.accent_color();
        r.draw_icon(
            SfIcon::Clock,
            RectF::new(pop.x + 18.0, iy + 5.0, 14.0, 14.0),
            Theme::text_secondary(),
        );
        r.draw_text(
            "定时关闭",
            RectF::new(pop.x + 38.0, iy + 3.0, 86.0, 18.0),
            12.8,
            600,
            Theme::text_primary(),
            TextAlign::Left,
            true,
            false,
        );
        r.draw_text(
            &sleep_status,
            RectF::new(pop.x + 124.0, iy + 3.0, pop.w - 142.0, 18.0),
            11.4,
            if self.sleep_timer.is_active() { 600 } else { 400 },
            if self.sleep_timer.is_active() {
                sleep_accent
            } else {
                Theme::text_muted()
            },
            TextAlign::Right,
            true,
            false,
        );
        let pill_specs: [(&str, u32, bool); 6] = [
            ("关闭", 0, matches!(self.sleep_timer, SleepTimerMode::Off)),
            (
                "15分",
                15,
                matches!(self.sleep_timer, SleepTimerMode::Minutes { total_minutes: 15, .. }),
            ),
            (
                "30分",
                30,
                matches!(self.sleep_timer, SleepTimerMode::Minutes { total_minutes: 30, .. }),
            ),
            (
                "45分",
                45,
                matches!(self.sleep_timer, SleepTimerMode::Minutes { total_minutes: 45, .. }),
            ),
            (
                "60分",
                60,
                matches!(self.sleep_timer, SleepTimerMode::Minutes { total_minutes: 60, .. }),
            ),
            (
                "播完停",
                999,
                matches!(self.sleep_timer, SleepTimerMode::EndOfTrack { .. }),
            ),
        ];
        let pill_gap_x = 6.0f32;
        let pill_gap_y = 6.0f32;
        let inner_w = pop.w - 36.0;
        let pill_w = (inner_w - pill_gap_x * 2.0) / 3.0;
        let pill_y = iy + 28.0;
        for (idx, (lbl, code, active)) in pill_specs.into_iter().enumerate() {
            let col = idx % 3;
            let row = idx / 3;
            let pr = RectF::new(
                pop.x + 18.0 + (col as f32) * (pill_w + pill_gap_x),
                pill_y + (row as f32) * (26.0 + pill_gap_y),
                pill_w,
                26.0,
            );
            let phov = pr.contains(self.mouse_pos.0, self.mouse_pos.1);
            let phov_t = self.eval_hover_alpha(
                fnv1a_hover_key("more_sleep", lbl) ^ (code as u64),
                !active && phov,
            );
            let bg = if active {
                if code == 0 {
                    Theme::control_fill_hover()
                } else {
                    sleep_accent.with_alpha(0.90)
                }
            } else {
                Theme::control_fill().lerp(Theme::control_fill_hover(), phov_t)
            };
            r.fill_rounded_rect(pr, 13.0, bg);
            r.draw_text(
                lbl,
                pr.inset(2.0, 0.0),
                10.8,
                if active || phov_t > 0.5 { 600 } else { 500 },
                if active && code != 0 {
                    Theme::on_accent(sleep_accent)
                } else {
                    Theme::text_primary()
                },
                TextAlign::Center,
                true,
                false,
            );
            self.hit_regions.push(HitRegion {
                rect: pr,
                action: UiAction::SetSleepTimer(code),
            });
        }
        iy += sleep_sec_h;
        if extra_rows > 0 {
            r.draw_line(pop.x + 20.0, iy - 4.0, pop.right() - 20.0, iy - 4.0, lgd_div_col, 1.0);
            let mut items: Vec<(SfIcon, String, UiAction, bool)> = Vec::new();
            if parsed_artists.len() == 1 {
                let a = parsed_artists[0].clone();
                items.push((
                    SfIcon::PersonSquare,
                    format!("前往艺人 · {a}"),
                    UiAction::GoToArtistExact(a),
                    false,
                ));
            } else if parsed_artists.len() >= 2 {
                let count = parsed_artists.len();
                items.push((
                    SfIcon::PersonSquare,
                    format!("前往艺人 ({count} 位)"),
                    UiAction::ToggleMorePopoverArtistSubmenu,
                    true,
                ));
            }
            if has_album {
                items.push((
                    SfIcon::Albums,
                    format!("前往专辑 · {}", self.smtc.album),
                    UiAction::GoToAlbumByName {
                        album_name: self.smtc.album.clone(),
                        artist_name: self.smtc.artist.clone(),
                    },
                    false,
                ));
            }
            if has_track {
                if let Some(aid) = self.smtc.adam_id.clone().filter(|s| !s.is_empty()) {
                    items.push((
                        SfIcon::Plus,
                        "添加到资料库".to_string(),
                        UiAction::AddSongToLibrary(aid),
                        false,
                    ));
                }
            }
            for (icon, lbl, act, has_sub) in items {
                let row = RectF::new(pop.x + 12.0, iy, pop.w - 24.0, 36.0);
                if has_sub {
                    self.more_popover_artist_row_rect = row;
                }
                let sub_open = has_sub && self.more_popover_artist_submenu_open;
                let hov = row.contains(self.mouse_pos.0, self.mouse_pos.1);
                let hov_t = self.eval_hover_alpha(fnv1a_hover_key("more_row", &lbl), hov || sub_open);
                if hov_t > 0.005 {
                    r.fill_rounded_rect(row, row.h * 0.5, lgd_hover_pill(hov_t));
                }
                r.draw_icon(
                    icon,
                    RectF::new(row.x + 14.0, row.center_y() - 8.0, 16.0, 16.0),
                    Theme::text_primary().with_alpha(0.86),
                );
                let text_r = if has_sub {
                    RectF::new(row.x + 38.0, row.y, (row.w - 60.0).max(40.0), row.h)
                } else {
                    RectF::new(row.x + 38.0, row.y, (row.w - 50.0).max(40.0), row.h)
                };
                r.draw_text(
                    &lbl,
                    text_r,
                    13.2,
                    if hov_t > 0.5 { 600 } else { 500 },
                    Theme::text_primary(),
                    TextAlign::Left,
                    true,
                    false,
                );
                if has_sub {
                    r.draw_icon(
                        SfIcon::ChevronRight,
                        RectF::new(row.right() - 22.0, row.center_y() - 5.5, 11.0, 11.0),
                        if sub_open || hov_t > 0.5 {
                            Theme::text_primary().with_alpha(0.88)
                        } else {
                            Theme::text_secondary().with_alpha(0.72)
                        },
                    );
                }
                self.hit_regions.push(HitRegion { rect: row, action: act });
                iy += extra_row_h;
            }
        }

        let set_div_y = pop.bottom() - 54.0;
        r.draw_line(pop.x + 20.0, set_div_y, pop.right() - 20.0, set_div_y, lgd_div_col, 1.0);
        let set_btn = RectF::new(pop.x + 12.0, pop.bottom() - 48.0, pop.w - 24.0, 38.0);
        let set_hov = set_btn.contains(self.mouse_pos.0, self.mouse_pos.1);
        let set_hov_t = self.eval_hover_alpha(fnv1a_hover_key("more_lgd", "settings"), set_hov);
        if set_hov_t > 0.005 {
            r.fill_rounded_rect(set_btn, set_btn.h * 0.5, lgd_hover_pill(set_hov_t));
        }
        r.draw_icon(
            SfIcon::Gear,
            RectF::new(set_btn.x + 14.0, set_btn.center_y() - 8.5, 17.0, 17.0),
            Theme::text_primary().with_alpha(0.88),
        );
        r.draw_text(
            "音频与可视化设置...",
            RectF::new(set_btn.x + 38.0, set_btn.y, set_btn.w - 50.0, set_btn.h),
            13.2,
            600,
            Theme::text_primary(),
            TextAlign::Left,
            true,
            false,
        );
        self.hit_regions.push(HitRegion {
            rect: set_btn,
            action: UiAction::Navigate(PageRoute::Settings),
        });
        Self::end_popover_morph_content(r, morph_guard);
        let sub_want = !is_closing
            && self.more_popover_artist_submenu_open
            && more_artist_submenu_items.len() >= 2;
        let sub_spring = if self.settings.reduce_motion {
            if sub_want { 1.0 } else { 0.0 }
        } else {
            self.more_popover_submenu_open_spring.value
        };
        let sub_t = if is_closing {
            sub_spring * open_t.clamp(0.0, 1.0)
        } else {
            sub_spring
        };
        if sub_t > 0.012
            && more_artist_submenu_items.len() >= 2
            && self.more_popover_artist_row_rect.w > 1.0
        {
            let sub_items: Vec<CascadingSubmenuItem> = more_artist_submenu_items
                .into_iter()
                .map(|name| CascadingSubmenuItem::Option {
                    label: name.clone(),
                    action: UiAction::GoToArtistExact(name),
                    selected: false,
                })
                .collect();
            let full_win = RectF::new(0.0, 0.0, r.logical_width(), r.logical_height());
            let anchor_row = self.more_popover_artist_row_rect;
            let mut sy = self.more_popover_submenu_scroll_y;
            let (sr, max_sy) = self.draw_cascading_submenu_panel(
                r,
                pop,
                anchor_row,
                full_win,
                &sub_items,
                false,
                "more_art_sub",
                sub_t,
                !sub_want,
                !is_closing && sub_want,
                &mut sy,
            );
            self.more_popover_submenu_scroll_y = sy;
            self.more_popover_submenu_max_scroll_y = max_sy;
            self.more_popover_submenu_rect = if sub_want { sr } else { RectF::default() };
        } else {
            self.more_popover_submenu_rect = RectF::default();
            self.more_popover_submenu_max_scroll_y = 0.0;
        }
        if is_closing {
            self.hit_regions.truncate(hit_mark);
        }
    }

    pub(in crate::app_ui) fn draw_output_device_popover(&mut self, r: &mut D2DRenderer, win_rect: RectF) {
        let is_closing = !self.show_output_device_popover;
        let open_t = if self.settings.reduce_motion {
            if is_closing { 0.0 } else { 1.0 }
        } else {
            self.output_device_popover_open_spring.value
        };
        if open_t <= 0.012 {
            return;
        }
        let ios_blue = Color::rgb(10, 132, 255);
        let pop_w = 376.0f32.min((win_rect.w - 32.0).max(260.0));
        let follow_h = 52.0f32;
        let div_h = 9.0f32;
        let dev_stride = 50.0f32;
        let dev_count = self.devices.len();
        let total_list_h = follow_h + div_h + (dev_count.max(1) as f32) * dev_stride;
        let max_pop_h = (win_rect.h - 110.0).clamp(184.0, 420.0);
        let pop_h = (38.0 + total_list_h + 10.0).clamp(164.0, max_pop_h);

        let anchor = self.output_device_popover_anchor;
        let min_x = win_rect.x + 16.0;
        let max_x = (win_rect.right() - pop_w - 16.0).max(min_x);
        let pop_x = if anchor.w > 1.0 {
            (anchor.right() - pop_w - 8.0).clamp(min_x, max_x)
        } else {
            (win_rect.center_x() - pop_w * 0.5).clamp(min_x, max_x)
        };
        let min_y = win_rect.y + TOP_BAR_GUARD_H + 8.0;
        let max_y = (win_rect.bottom() - pop_h - 16.0).max(min_y);
        let (pop_y, opened_below) = if anchor.h > 1.0 {
            let below_y = anchor.bottom() + 6.0;
            if below_y + pop_h <= win_rect.bottom() - 88.0 {
                (below_y.clamp(min_y, max_y), true)
            } else {
                let above_y = anchor.y - pop_h - 6.0;
                if above_y >= min_y {
                    (above_y.clamp(min_y, max_y), false)
                } else {
                    (below_y.clamp(min_y, max_y), true)
                }
            }
        } else {
            ((win_rect.y + 132.0).clamp(min_y, max_y), true)
        };

        let computed_pop = RectF::new(pop_x, pop_y, pop_w, pop_h);
        let pop = if is_closing
            && self.output_device_popover_rect.w > 10.0
            && self.output_device_popover_rect.h > 10.0
        {
            self.output_device_popover_rect
        } else {
            self.output_device_popover_rect = computed_pop;
            computed_pop
        };

        let hit_mark = self.hit_regions.len();
        if !is_closing {
            // Outside-click dismiss scrim (pushed before popover SwallowClick so reverse hit-test prefers popover!)
            self.hit_regions.push(HitRegion {
                rect: win_rect,
                action: UiAction::CloseOutputDevicePopover,
            });
            self.hit_regions.push(HitRegion {
                rect: pop,
                action: UiAction::SwallowClick,
            });
        }

        let morph_y = if opened_below { pop.y } else { pop.bottom() };
        let eff_anchor = if anchor.w > 4.0 && anchor.h > 4.0 {
            // True live absolute window coordinates of the Settings output-device row trigger
            RectF::new(
                (anchor.right() - 48.0).max(anchor.x),
                anchor.center_y() - 16.0,
                44.0,
                32.0,
            )
        } else {
            RectF::new(pop.right() - 44.0, morph_y - 16.0, 36.0, 32.0)
        };
        let morph = compute_popover_morph(pop, eff_anchor, 18.0, open_t, is_closing, false);
        r.draw_liquid_glass_ex(
            morph.rect,
            morph.radius,
            20.0,
            Theme::glass_regular_fill(),
            Theme::glass_rim_light(),
            morph.glass_alpha,
            morph.shadow_scale,
            morph.blur_boost,
            self.glass_off(),
        );
        if morph.content_alpha <= 0.015 {
            if is_closing {
                self.hit_regions.truncate(hit_mark);
            }
            return;
        }
        let morph_guard = self.begin_popover_morph_content(r, pop, &morph);

        r.draw_text(
            "选择音频输出设备",
            RectF::new(pop.x + 16.0, pop.y + 11.0, pop.w - 32.0, 20.0),
            13.2,
            700,
            Theme::text_primary(),
            TextAlign::Left,
            true,
            false,
        );

        let list_rect = RectF::new(pop.x + 6.0, pop.y + 36.0, pop.w - 12.0, (pop.h - 44.0).max(60.0));
        self.output_device_max_scroll_y = (total_list_h - list_rect.h).max(0.0);
        self.output_device_scroll_target_y = self
            .output_device_scroll_target_y
            .clamp(0.0, self.output_device_max_scroll_y);
        self.output_device_scroll_y = self
            .output_device_scroll_y
            .clamp(0.0, self.output_device_max_scroll_y);
        let right_pad = if self.output_device_max_scroll_y > 1.0 {
            16.0
        } else {
            10.0
        };

        let follow_active = self.settings.follow_system_default_output;
        let pref_id = self.settings.preferred_output_device_id.trim().to_string();
        let sys_default_name = self
            .devices
            .iter()
            .find(|d| d.is_default)
            .map(|d| d.name.clone());

        r.push_clip(list_rect);

        // 1. First entry: 跟随系统默认
        let follow_y = list_rect.y - self.output_device_scroll_y;
        let follow_row = RectF::new(pop.x + 10.0, follow_y + 2.0, pop.w - 10.0 - right_pad, follow_h - 4.0);
        let follow_clip_y0 = follow_row.y.max(list_rect.y);
        let follow_clip_y1 = follow_row.bottom().min(list_rect.bottom());
        let follow_hit = RectF::new(
            follow_row.x,
            follow_clip_y0,
            follow_row.w,
            (follow_clip_y1 - follow_clip_y0).max(0.0),
        );
        if follow_row.bottom() >= list_rect.y && follow_row.y <= list_rect.bottom() {
            let hov = follow_hit.h > 1.0 && follow_hit.contains(self.mouse_pos.0, self.mouse_pos.1);
            let hov_t = self.eval_hover_alpha(
                fnv1a_hover_key("out_dev", "follow_sys"),
                !follow_active && hov,
            );
            if follow_active {
                r.fill_rounded_rect(follow_row, 10.0, ios_blue.with_alpha(0.16));
            } else if hov_t > 0.005 {
                let rh = Theme::row_hover();
                r.fill_rounded_rect(follow_row, 10.0, rh.with_alpha(rh.a * hov_t));
            }
            r.draw_text(
                "跟随系统默认",
                RectF::new(follow_row.x + 12.0, follow_row.y + 6.0, follow_row.w - 42.0, 18.0),
                13.4,
                600,
                if follow_active {
                    ios_blue
                } else {
                    Theme::text_primary()
                },
                TextAlign::Left,
                true,
                false,
            );
            let sub_txt = sys_default_name
                .as_deref()
                .unwrap_or("自动跟随 Windows 默认输出");
            r.draw_text(
                sub_txt,
                RectF::new(follow_row.x + 12.0, follow_row.y + 25.0, follow_row.w - 42.0, 16.0),
                11.4,
                400,
                Theme::text_secondary(),
                TextAlign::Left,
                true,
                false,
            );
            if follow_active {
                r.draw_icon(
                    SfIcon::Check,
                    RectF::new(follow_row.right() - 26.0, follow_row.center_y() - 7.0, 14.0, 14.0),
                    ios_blue,
                );
            }
            if follow_hit.h > 2.0 {
                self.hit_regions.push(HitRegion {
                    rect: follow_hit,
                    action: UiAction::SelectFollowSystemDefaultOutput,
                });
            }
        }

        // 2. Divider
        let div_y = follow_y + follow_h + 4.5;
        if div_y >= list_rect.y && div_y <= list_rect.bottom() {
            r.draw_line(
                pop.x + 16.0,
                div_y,
                pop.right() - right_pad - 6.0,
                div_y,
                Theme::separator(),
                1.0,
            );
        }

        // 3. Specific WASAPI output devices
        let devs_y0 = follow_y + follow_h + div_h;
        if dev_count == 0 {
            let empty_r = RectF::new(pop.x + 16.0, devs_y0 + 10.0, pop.w - 32.0, 28.0);
            if empty_r.bottom() >= list_rect.y && empty_r.y <= list_rect.bottom() {
                r.draw_text(
                    "未检测到可用输出设备",
                    empty_r,
                    12.6,
                    400,
                    Theme::text_secondary(),
                    TextAlign::Center,
                    true,
                    false,
                );
            }
        } else {
            for idx in 0..dev_count {
                let ry = devs_y0 + (idx as f32) * dev_stride;
                let row = RectF::new(pop.x + 10.0, ry + 2.0, pop.w - 10.0 - right_pad, dev_stride - 4.0);
                if row.bottom() < list_rect.y || row.y > list_rect.bottom() {
                    continue;
                }
                let clip_y0 = row.y.max(list_rect.y);
                let clip_y1 = row.bottom().min(list_rect.bottom());
                let hit_r = RectF::new(row.x, clip_y0, row.w, (clip_y1 - clip_y0).max(0.0));
                let dev_id = self.devices[idx].id.clone();
                let dev_name = self.devices[idx].name.clone();
                let dev_sr = self.devices[idx].sample_rate;
                let dev_bits = self.devices[idx].bit_depth;
                let dev_is_default = self.devices[idx].is_default;
                let is_selected = !follow_active
                    && (pref_id == dev_id || (pref_id.is_empty() && dev_is_default));
                let hov = hit_r.h > 1.0 && hit_r.contains(self.mouse_pos.0, self.mouse_pos.1);
                let hov_t = self.eval_hover_alpha(
                    fnv1a_hover_key("out_dev", &dev_id) ^ (idx as u64),
                    !is_selected && hov,
                );
                if is_selected {
                    r.fill_rounded_rect(row, 10.0, ios_blue.with_alpha(0.16));
                } else if hov_t > 0.005 {
                    let rh = Theme::row_hover();
                    r.fill_rounded_rect(row, 10.0, rh.with_alpha(rh.a * hov_t));
                }
                r.draw_text(
                    &dev_name,
                    RectF::new(row.x + 12.0, row.y + 5.0, row.w - 42.0, 18.0),
                    13.0,
                    if is_selected { 600 } else { 400 },
                    if is_selected {
                        ios_blue
                    } else {
                        Theme::text_primary()
                    },
                    TextAlign::Left,
                    true,
                    false,
                );
                let spec_txt = format!("{:.1}kHz / {}bit", dev_sr as f32 / 1000.0, dev_bits);
                let spec_w = if dev_is_default {
                    (row.w - 108.0).max(96.0)
                } else {
                    row.w - 42.0
                };
                r.draw_mono_text(
                    &spec_txt,
                    RectF::new(row.x + 12.0, row.y + 24.0, spec_w, 16.0),
                    11.2,
                    400,
                    Theme::text_secondary(),
                    TextAlign::Left,
                    true,
                );
                if dev_is_default {
                    let badge_w = 56.0;
                    let badge_r = RectF::new(row.right() - 32.0 - badge_w, row.y + 23.0, badge_w, 17.0);
                    r.fill_rounded_rect(badge_r, 8.5, Theme::control_fill());
                    r.draw_text(
                        "系统默认",
                        badge_r,
                        10.2,
                        500,
                        Theme::text_secondary(),
                        TextAlign::Center,
                        true,
                        false,
                    );
                }
                if is_selected {
                    r.draw_icon(
                        SfIcon::Check,
                        RectF::new(row.right() - 26.0, row.center_y() - 7.0, 14.0, 14.0),
                        ios_blue,
                    );
                }
                if hit_r.h > 2.0 {
                    self.hit_regions.push(HitRegion {
                        rect: hit_r,
                        action: UiAction::SelectOutputDevice(dev_id),
                    });
                }
            }
        }
        r.pop_clip();

        if self.output_device_max_scroll_y > 1.0 {
            let track_h = (list_rect.h - 8.0).max(20.0);
            let thumb_h = ((list_rect.h / total_list_h.max(1.0)) * track_h).clamp(24.0, track_h);
            let frac = (self.output_device_scroll_y / self.output_device_max_scroll_y).clamp(0.0, 1.0);
            let thumb_y = list_rect.y + 4.0 + frac * (track_h - thumb_h);
            r.fill_rounded_rect(
                RectF::new(pop.right() - 8.0, list_rect.y + 4.0, 3.5, track_h),
                2.0,
                Theme::ink(0.08),
            );
            r.fill_rounded_rect(
                RectF::new(pop.right() - 8.0, thumb_y, 3.5, thumb_h),
                2.0,
                Theme::ink(0.32),
            );
        }

        Self::end_popover_morph_content(r, morph_guard);
        if is_closing {
            self.hit_regions.truncate(hit_mark);
        }
    }

    pub(in crate::app_ui) fn draw_context_menu(&mut self, r: &mut D2DRenderer, win_rect: RectF) {
        let is_closing = self.context_menu.is_none();
        let Some(mut cm) = (if is_closing {
            self.closing_context_menu.take()
        } else {
            self.context_menu.take()
        }) else {
            return;
        };
        let is_np_early = matches!(
            cm.target,
            ContextMenuTarget::NowPlaying | ContextMenuTarget::LyricsTranslate
        );
        let open_t = if self.settings.reduce_motion {
            if is_closing { 0.0 } else { 1.0 }
        } else if is_np_early {
            self.context_menu_anim_t.clamp(0.0, 1.0)
        } else {
            self.context_menu_open_spring.value
        };
        if open_t <= 0.008 {
            if !is_closing {
                self.context_menu = Some(cm);
            }
            return;
        }

        // Context menus invoked from Lyrics Overlay stay Dark Mode to match the dark artwork backdrop.
        let prev_r_light = r.is_light_mode();
        let _cm_dark_guard = if cm.from_lyrics {
            r.set_light_mode(false);
            Some(ScopedDarkTheme::enter())
        } else {
            None
        };

        enum CtxMenuItem {
            Action {
                label: String,
                action: UiAction,
                accent: bool,
                toggle_state: Option<bool>,
            },
            IconAction {
                icon: SfIcon,
                label: String,
                action: Option<UiAction>,
                accent: bool,
                toggle_state: Option<bool>,
                disabled: bool,
            },
            StatusInfo {
                label: String,
                color: Color,
            },
            Divider,
            LyricsOffsetStepper,
        }

        let is_non_am_track_id = |id: &str| {
            id.starts_with("ne:")
                || id.starts_with("qq:")
                || id.starts_with("local:")
                || id.starts_with("webdav:")
                || id.starts_with("subsonic:")
                || id.starts_with("bili:")
                || id.starts_with("kg:")
                || id.starts_with(crate::custom_sources::CUSTOM_TRACK_ID_PREFIX)
                || id.starts_with(am_import::AM_PENDING_ID_PREFIX)
        };

        let mut items: Vec<CtxMenuItem> = Vec::new();
        let mut playlist_track_opt: Option<AgentTrackInput> = None;
        let mut artist_submenu_items: Vec<String> = Vec::new();
        let mut sort_submenu_items: Vec<CascadingSubmenuItem> = Vec::new();
        let mut display_submenu_items: Vec<CascadingSubmenuItem> = Vec::new();
        let is_lyrics_translate = matches!(cm.target, ContextMenuTarget::LyricsTranslate);
        let is_now_playing = matches!(
            cm.target,
            ContextMenuTarget::NowPlaying | ContextMenuTarget::LyricsTranslate
        );
        let mut wide_menu = is_now_playing;

        match &cm.target {
            ContextMenuTarget::Track(tr) => {
                playlist_track_opt = Some(tr.clone());
                let pending_key = self.find_pending_entry_key_for_track(tr);
                let matched_pending_entry = pending_key
                    .as_ref()
                    .and_then(|k| self.am_pending_sync.iter().find(|e| e.id == *k));
                let is_verified_ledger_entry = matched_pending_entry
                    .is_some_and(|e| e.status == am_import::AmSyncVerifyStatus::VerifiedSynced);
                let is_pending_sync = !is_verified_ledger_entry
                    && (matched_pending_entry.is_some()
                        || tr.id.starts_with(am_import::AM_PENDING_ID_PREFIX)
                        || tr.audio_traits.iter().any(|t| t == "am-pending-sync"));
                let ne_acc = netease_api::inspect_ne_track_access(tr);
                let is_ne_in_am = !is_pending_sync
                    && self.settings.playback_backend.is_apple_music()
                    && ne_acc.is_netease;
                if is_ne_in_am || is_pending_sync {
                    wide_menu = true;
                }

                if is_pending_sync {
                    if let Some(ref pkey) = pending_key {
                        if let Some(ent) = self.am_pending_sync.iter().find(|e| e.id == *pkey) {
                            let (status_lbl, status_col) = match &ent.status {
                                am_import::AmSyncVerifyStatus::VerifyFailed(reason)
                                    if !reason.trim().is_empty() =>
                                {
                                    (
                                        format!("{} · {}", ent.status.short_badge(), reason),
                                        if Theme::is_light() {
                                            Color::rgb(199, 24, 52)
                                        } else {
                                            Color::rgba(255, 130, 146, 0.98)
                                        },
                                    )
                                }
                                am_import::AmSyncVerifyStatus::Syncing => (
                                    "同步验证中...".to_string(),
                                    Theme::signal_amber(),
                                ),
                                am_import::AmSyncVerifyStatus::LocalIngestedAwaitingCloud => (
                                    "本地已入库 · 等待 iCloud 云端出现".to_string(),
                                    if Theme::is_light() {
                                        Color::rgb(0, 113, 164)
                                    } else {
                                        Color::rgba(148, 212, 255, 0.96)
                                    },
                                ),
                                _ => (
                                    "待同步 · 混合歌单曲目".to_string(),
                                    if Theme::is_light() {
                                        Color::rgb(199, 24, 52)
                                    } else {
                                        Color::rgba(255, 148, 162, 0.96)
                                    },
                                ),
                            };
                            items.push(CtxMenuItem::StatusInfo {
                                label: status_lbl,
                                color: status_col,
                            });
                            items.push(CtxMenuItem::Divider);
                        }
                    }
                    items.push(CtxMenuItem::Action {
                        label: "下一首播放".to_string(),
                        action: UiAction::PlayNextTrack(tr.clone()),
                        accent: false,
                        toggle_state: None,
                    });
                    if let Some(ref pkey) = pending_key {
                        items.push(CtxMenuItem::Action {
                            label: "重试同步此曲".to_string(),
                            action: UiAction::RetrySyncSinglePendingTrack(pkey.clone()),
                            accent: true,
                            toggle_state: None,
                        });
                    }
                    items.push(CtxMenuItem::Action {
                        label: if cm.show_playlist_submenu {
                            "添加到其他歌单 ▾".to_string()
                        } else {
                            "添加到其他歌单 ›".to_string()
                        },
                        action: UiAction::ToggleContextPlaylistSubmenu,
                        accent: false,
                        toggle_state: None,
                    });
                    if let Some(ref pkey) = pending_key {
                        let current_pl_id = match &self.route {
                            PageRoute::ContainerDetail { kind, id, .. }
                                if kind.contains("playlist") =>
                            {
                                let targets_cur = self
                                    .am_pending_sync
                                    .iter()
                                    .find(|e| e.id == *pkey)
                                    .is_some_and(|e| {
                                        e.target_playlists.iter().any(|(pid, _)| pid == id)
                                    });
                                if targets_cur { Some(id.clone()) } else { None }
                            }
                            _ => None,
                        };
                        if let Some(pid) = current_pl_id {
                            items.push(CtxMenuItem::Action {
                                label: "移出虚拟歌单".to_string(),
                                action: UiAction::RemovePendingTrackFromPlaylist {
                                    entry_id: pkey.clone(),
                                    playlist_id: pid,
                                },
                                accent: false,
                                toggle_state: None,
                            });
                        }
                        items.push(CtxMenuItem::Action {
                            label: "移除待上传".to_string(),
                            action: UiAction::DeletePendingSyncEntry(pkey.clone()),
                            accent: true,
                            toggle_state: None,
                        });
                    }
                } else {
                    if is_ne_in_am {
                        let st_col = if ne_acc.play == netease_api::NePlayAccess::Unavailable {
                            Theme::text_muted()
                        } else if ne_acc.requires_vip {
                            if Theme::is_light() {
                                Color::rgb(154, 96, 0)
                            } else {
                                Color::rgba(252, 214, 102, 0.96)
                            }
                        } else if Theme::is_light() {
                            Color::rgb(199, 24, 52)
                        } else {
                            Color::rgba(248, 128, 128, 0.95)
                        };
                        items.push(CtxMenuItem::StatusInfo {
                            label: ne_acc.detail_summary().to_string(),
                            color: st_col,
                        });
                        items.push(CtxMenuItem::Divider);
                    }
                    let is_local_track = tr.id.starts_with("local:")
                        || tr.id.starts_with("webdav:")
                        || tr.id.starts_with("subsonic:");
                    items.push(CtxMenuItem::Action {
                        label: "下一首播放".to_string(),
                        action: UiAction::PlayNextTrack(tr.clone()),
                        accent: false,
                        toggle_state: None,
                    });
                    if self.is_track_downloadable(tr) {
                        items.push(CtxMenuItem::Action {
                            label: "下载歌曲".to_string(),
                            action: UiAction::DownloadTrack(tr.clone()),
                            accent: true,
                            toggle_state: None,
                        });
                    }
                    if tr.id.starts_with("local:") {
                        items.push(CtxMenuItem::Action {
                            label: "在资源管理器中显示".to_string(),
                            action: UiAction::RevealLocalTrackInExplorer(tr.id.clone()),
                            accent: false,
                            toggle_state: None,
                        });
                    }
                    if is_local_track {
                        items.push(CtxMenuItem::Action {
                            label: "重新匹配封面".to_string(),
                            action: UiAction::RematchLocalTrackCover(tr.clone()),
                            accent: false,
                            toggle_state: None,
                        });
                        items.push(CtxMenuItem::Action {
                            label: "重新匹配歌词".to_string(),
                            action: UiAction::RematchLocalTrackLyrics(tr.clone()),
                            accent: false,
                            toggle_state: None,
                        });
                    }
                    if is_ne_in_am {
                        items.push(CtxMenuItem::Action {
                            label: "转码并上传至 Apple Music 资料库".to_string(),
                            action: UiAction::ImportTrackToAmLibrary {
                                track: tr.clone(),
                                target_playlist: None,
                            },
                            accent: true,
                            toggle_state: None,
                        });
                    }
                    if !is_local_track {
                        items.push(CtxMenuItem::Action {
                            label: if is_ne_in_am {
                                if cm.show_playlist_submenu {
                                    "添加到 Apple Music 歌单 ▾".to_string()
                                } else {
                                    "添加到 Apple Music 歌单 ›".to_string()
                                }
                            } else if cm.show_playlist_submenu {
                                "添加到歌单 ▾".to_string()
                            } else {
                                "添加到歌单 ›".to_string()
                            },
                            action: UiAction::ToggleContextPlaylistSubmenu,
                            accent: false,
                            toggle_state: None,
                        });
                    }
                    let eff_id = tr.effective_adam_id();
                    if !is_ne_in_am
                        && !eff_id.is_empty()
                        && !is_non_am_track_id(&eff_id)
                        && !is_non_am_track_id(&tr.id)
                        && self.settings.playback_backend.is_apple_music()
                    {
                        items.push(CtxMenuItem::Action {
                            label: "添加到资料库".to_string(),
                            action: UiAction::AddSongToLibrary(eff_id),
                            accent: false,
                            toggle_state: None,
                        });
                    }
                    // Even when a track in an `am-virtual:*` virtual playlist is already `VerifiedSynced`
                    // (e.g. a matched Apple Music track), still offer 「移出虚拟歌单」!
                    if let Some(ref pkey) = pending_key {
                        if let PageRoute::ContainerDetail { ref id, .. } = self.route {
                            if am_import::is_virtual_playlist_id(id)
                                && matched_pending_entry.is_some_and(|e| {
                                    e.target_playlists.iter().any(|(pid, _)| pid == id)
                                })
                            {
                                items.push(CtxMenuItem::Action {
                                    label: "移出虚拟歌单".to_string(),
                                    action: UiAction::RemovePendingTrackFromPlaylist {
                                        entry_id: pkey.clone(),
                                        playlist_id: id.clone(),
                                    },
                                    accent: true,
                                    toggle_state: None,
                                });
                            }
                        }
                    }
                }
                let parsed_artists =
                    backends::split_artist_names(&tr.artist_name, Some(&tr.name));
                if parsed_artists.len() == 1 {
                    let a = parsed_artists[0].clone();
                    items.push(CtxMenuItem::Action {
                        label: format!("前往艺人 · {a}"),
                        action: UiAction::GoToArtistExact(a),
                        accent: false,
                        toggle_state: None,
                    });
                } else if parsed_artists.len() >= 2 {
                    let count = parsed_artists.len();
                    artist_submenu_items = parsed_artists;
                    items.push(CtxMenuItem::Action {
                        label: format!("前往艺人 ({count} 位)"),
                        action: UiAction::ToggleContextArtistSubmenu,
                        accent: false,
                        toggle_state: None,
                    });
                }
                if !tr.album_name.trim().is_empty() {
                    items.push(CtxMenuItem::Action {
                        label: format!("前往专辑 · {}", tr.album_name),
                        action: UiAction::GoToAlbumByName {
                            album_name: tr.album_name.clone(),
                            artist_name: tr.artist_name.clone(),
                        },
                        accent: false,
                        toggle_state: None,
                    });
                }
            }
            ContextMenuTarget::Container {
                kind,
                id,
                subtitle,
                tracks,
                ..
            } => {
                let is_artist = is_artist_media_kind(kind);
                let is_album = kind.contains("album");
                let is_virtual_pl = kind == "am-virtual-playlist"
                    || am_import::is_virtual_playlist_id(id);
                let (has_releases, has_release_years) = self
                    .detail_data
                    .as_ref()
                    .filter(|d| d.id == *id && d.kind == *kind)
                    .map(|d| {
                        let any_rel =
                            !d.release_sections.is_empty() || !d.related_albums.is_empty();
                        let any_yr = d
                            .release_sections
                            .iter()
                            .flat_map(|s| s.items.iter())
                            .chain(d.related_albums.iter())
                            .any(|c| extract_media_card_year(c).is_some());
                        (any_rel, any_yr)
                    })
                    .unwrap_or((false, false));
                let can_sort = !tracks.is_empty() || (is_artist && has_releases);
                if can_sort {
                    let sm = self.detail_sort_mode;
                    let default_lbl = if is_album {
                        "专辑顺序"
                    } else if is_artist {
                        "默认排序"
                    } else {
                        "播放列表顺序"
                    };
                    let mut fields: Vec<(DetailSortField, &str)> = vec![
                        (DetailSortField::Default, default_lbl),
                        (DetailSortField::Title, "标题"),
                    ];
                    if is_artist && has_release_years {
                        fields.push((DetailSortField::Year, "年份"));
                    }
                    if !is_artist {
                        fields.push((DetailSortField::Artist, "艺人"));
                    }
                    if !is_album {
                        fields.push((DetailSortField::Album, "专辑"));
                    }
                    if !tracks.is_empty() {
                        fields.push((DetailSortField::Duration, "时长"));
                    }
                    for (field, lbl) in fields {
                        sort_submenu_items.push(CascadingSubmenuItem::Option {
                            label: lbl.to_string(),
                            action: UiAction::SetDetailSortField(field),
                            selected: sm.field == field,
                        });
                    }
                    sort_submenu_items.push(CascadingSubmenuItem::Divider);
                    sort_submenu_items.push(CascadingSubmenuItem::Option {
                        label: "升序".to_string(),
                        action: UiAction::SetDetailSortDescending(false),
                        selected: !sm.descending,
                    });
                    sort_submenu_items.push(CascadingSubmenuItem::Option {
                        label: "降序".to_string(),
                        action: UiAction::SetDetailSortDescending(true),
                        selected: sm.descending,
                    });
                }
                if !tracks.is_empty() {
                    items.push(CtxMenuItem::Action {
                        label: "立即播放全部".to_string(),
                        action: UiAction::PlayDetailTracks {
                            start_index: 0,
                            shuffle: false,
                        },
                        accent: false,
                        toggle_state: None,
                    });
                    items.push(CtxMenuItem::Action {
                        label: "随机播放".to_string(),
                        action: UiAction::PlayDetailTracks {
                            start_index: 0,
                            shuffle: true,
                        },
                        accent: false,
                        toggle_state: None,
                    });
                }
                if can_sort {
                    if !tracks.is_empty() {
                        items.push(CtxMenuItem::Divider);
                    }
                    items.push(CtxMenuItem::Action {
                        label: "排序方式".to_string(),
                        action: UiAction::ToggleContextSortSubmenu,
                        accent: false,
                        toggle_state: None,
                    });
                }
                if !tracks.is_empty() && !is_artist {
                    items.push(CtxMenuItem::Divider);
                    items.push(CtxMenuItem::Action {
                        label: "跨平台复制歌单...".to_string(),
                        action: UiAction::OpenPlaylistTransferModal,
                        accent: true,
                        toggle_state: None,
                    });
                    items.push(CtxMenuItem::Action {
                        label: "导出歌单为 JSON".to_string(),
                        action: UiAction::ExportCurrentDetailJson,
                        accent: false,
                        toggle_state: None,
                    });
                }
                if is_virtual_pl {
                    items.push(CtxMenuItem::Action {
                        label: "删除虚拟歌单".to_string(),
                        action: UiAction::DeleteVirtualPlaylist(id.clone()),
                        accent: true,
                        toggle_state: None,
                    });
                } else if !kind.starts_with("library-")
                    && !kind.starts_with("local-")
                    && !kind.starts_with("webdav-")
                    && !kind.starts_with("subsonic-")
                    && kind != bilibili_api::BILI_HIRES_KIND
                    && !is_artist
                {
                    items.push(CtxMenuItem::Action {
                        label: "添加到资料库".to_string(),
                        action: UiAction::AddContainerToLibrary {
                            kind: kind.clone(),
                            id: id.clone(),
                        },
                        accent: false,
                        toggle_state: None,
                    });
                }
                if kind.contains("album") {
                    let artist_seg = album_subtitle_artist_segment(subtitle);
                    let parsed_artists = if artist_seg.is_empty() {
                        Vec::new()
                    } else {
                        backends::split_artist_names(artist_seg, None)
                    };
                    if parsed_artists.len() == 1 {
                        let a = parsed_artists[0].clone();
                        items.push(CtxMenuItem::Action {
                            label: format!("前往艺人 · {a}"),
                            action: UiAction::GoToArtistExact(a),
                            accent: false,
                            toggle_state: None,
                        });
                    } else if parsed_artists.len() >= 2 {
                        let count = parsed_artists.len();
                        artist_submenu_items = parsed_artists;
                        items.push(CtxMenuItem::Action {
                            label: format!("前往艺人 ({count} 位)"),
                            action: UiAction::ToggleContextArtistSubmenu,
                            accent: false,
                            toggle_state: None,
                        });
                    }
                }
            }
            ContextMenuTarget::PlaylistCard { backend, card } => {
                let is_virtual_pl = card.kind == "am-virtual-playlist"
                    || am_import::is_virtual_playlist_id(&card.id);
                items.push(CtxMenuItem::Action {
                    label: "打开歌单".to_string(),
                    action: UiAction::Navigate(PageRoute::ContainerDetail {
                        kind: card.kind.clone(),
                        id: card.id.clone(),
                        title_hint: card.title.clone(),
                    }),
                    accent: false,
                    toggle_state: None,
                });
                items.push(CtxMenuItem::Action {
                    label: "立即播放全部".to_string(),
                    action: UiAction::PlayContainer {
                        kind: card.kind.clone(),
                        id: card.id.clone(),
                        shuffle: false,
                    },
                    accent: false,
                    toggle_state: None,
                });
                items.push(CtxMenuItem::Action {
                    label: "随机播放".to_string(),
                    action: UiAction::PlayContainer {
                        kind: card.kind.clone(),
                        id: card.id.clone(),
                        shuffle: true,
                    },
                    accent: false,
                    toggle_state: None,
                });
                items.push(CtxMenuItem::Divider);
                items.push(CtxMenuItem::Action {
                    label: "导出歌单为 JSON".to_string(),
                    action: UiAction::ExportPlaylistCardJson {
                        backend: *backend,
                        card: card.clone(),
                    },
                    accent: true,
                    toggle_state: None,
                });
                if is_virtual_pl {
                    items.push(CtxMenuItem::Action {
                        label: "删除虚拟歌单".to_string(),
                        action: UiAction::DeleteVirtualPlaylist(card.id.clone()),
                        accent: true,
                        toggle_state: None,
                    });
                }
            }
            ContextMenuTarget::NowPlaying => {
                let np_tr = AgentTrackInput {
                    id: self.smtc.adam_id.clone().unwrap_or_default(),
                    catalog_id: self.smtc.adam_id.clone(),
                    kind: None,
                    name: self.smtc.title.clone(),
                    artist_name: self.smtc.artist.clone(),
                    album_name: self.smtc.album.clone(),
                    duration_sec: self.smtc.duration_sec,
                    artwork_url: self.smtc.artwork_url.clone(),
                    audio_traits: Vec::new(),
                };
                if !np_tr.id.is_empty() {
                    playlist_track_opt = Some(np_tr);
                }
                let has_track = !self.smtc.title.trim().is_empty();
                let mut had_track_rows = false;
                let parsed_artists =
                    backends::split_artist_names(&self.smtc.artist, Some(&self.smtc.title));
                if parsed_artists.len() == 1 {
                    let a = parsed_artists[0].clone();
                    items.push(CtxMenuItem::IconAction {
                        icon: SfIcon::PersonSquare,
                        label: format!("前往艺人 · {a}"),
                        action: Some(UiAction::GoToArtistExact(a)),
                        accent: false,
                        toggle_state: None,
                        disabled: false,
                    });
                    had_track_rows = true;
                } else if parsed_artists.len() >= 2 {
                    let count = parsed_artists.len();
                    artist_submenu_items = parsed_artists;
                    items.push(CtxMenuItem::IconAction {
                        icon: SfIcon::PersonSquare,
                        label: format!("前往艺人 ({count} 位)"),
                        action: Some(UiAction::ToggleContextArtistSubmenu),
                        accent: false,
                        toggle_state: None,
                        disabled: false,
                    });
                    had_track_rows = true;
                }
                if !self.smtc.album.trim().is_empty() {
                    items.push(CtxMenuItem::IconAction {
                        icon: SfIcon::Albums,
                        label: format!("前往专辑 · {}", self.smtc.album),
                        action: Some(UiAction::GoToAlbumByName {
                            album_name: self.smtc.album.clone(),
                            artist_name: self.smtc.artist.clone(),
                        }),
                        accent: false,
                        toggle_state: None,
                        disabled: false,
                    });
                    had_track_rows = true;
                }
                let np_is_local = self.smtc.adam_id.as_deref().is_some_and(|id| {
                    id.starts_with("local:")
                        || id.starts_with("webdav:")
                        || id.starts_with("subsonic:")
                });
                if let Some(aid) = self.smtc.adam_id.clone().filter(|s| s.starts_with("local:")) {
                    items.push(CtxMenuItem::IconAction {
                        icon: SfIcon::Folder,
                        label: "在资源管理器中显示".to_string(),
                        action: Some(UiAction::RevealLocalTrackInExplorer(aid)),
                        accent: false,
                        toggle_state: None,
                        disabled: false,
                    });
                    had_track_rows = true;
                }
                if np_is_local {
                    if let Some(aid) = self.smtc.adam_id.clone() {
                        let rem_tr = self
                            .local_songs
                            .iter()
                            .find(|t| t.id == aid)
                            .cloned()
                            .unwrap_or_else(|| AgentTrackInput {
                                id: aid,
                                name: self.smtc.title.clone(),
                                artist_name: self.smtc.artist.clone(),
                                album_name: self.smtc.album.clone(),
                                duration_sec: self.smtc.duration_sec.max(0.0),
                                artwork_url: self.smtc.artwork_url.clone(),
                                ..Default::default()
                            });
                        items.push(CtxMenuItem::IconAction {
                            icon: SfIcon::Refresh,
                            label: "重新匹配封面".to_string(),
                            action: Some(UiAction::RematchLocalTrackCover(rem_tr)),
                            accent: false,
                            toggle_state: None,
                            disabled: false,
                        });
                        had_track_rows = true;
                    }
                }
                if playlist_track_opt.is_some() && !np_is_local {
                    items.push(CtxMenuItem::IconAction {
                        icon: SfIcon::PlaylistGrid,
                        label: if cm.show_playlist_submenu {
                            "添加到歌单 ▾".to_string()
                        } else {
                            "添加到歌单 ›".to_string()
                        },
                        action: Some(UiAction::ToggleContextPlaylistSubmenu),
                        accent: false,
                        toggle_state: None,
                        disabled: false,
                    });
                    had_track_rows = true;
                }
                if let Some(aid) = self.smtc.adam_id.clone().filter(|s| !s.is_empty()) {
                    if self.settings.playback_backend.is_apple_music() && !is_non_am_track_id(&aid) {
                        items.push(CtxMenuItem::IconAction {
                            icon: SfIcon::Plus,
                            label: "添加到资料库".to_string(),
                            action: Some(UiAction::AddSongToLibrary(aid)),
                            accent: false,
                            toggle_state: None,
                            disabled: false,
                        });
                        had_track_rows = true;
                    }
                }
                if had_track_rows {
                    items.push(CtxMenuItem::Divider);
                }

                // Group 2: Lyrics matching, timing & source
                items.push(CtxMenuItem::IconAction {
                    icon: SfIcon::Refresh,
                    label: "重新匹配歌词".to_string(),
                    action: has_track.then_some(UiAction::RematchCurrentLyrics),
                    accent: false,
                    toggle_state: None,
                    disabled: !has_track,
                });
                items.push(CtxMenuItem::LyricsOffsetStepper);
                items.push(CtxMenuItem::IconAction {
                    icon: SfIcon::LyricsBubble,
                    label: format!("歌词来源：{}", self.lyrics_view.source_pref.label()),
                    action: Some(UiAction::CycleLyricsSourceFromMenu),
                    accent: false,
                    toggle_state: None,
                    disabled: false,
                });
                items.push(CtxMenuItem::IconAction {
                    icon: SfIcon::Folder,
                    label: "导入本地歌词 (.lrc / .ttml)...".to_string(),
                    action: Some(UiAction::ImportLocalLyricsFromMenu),
                    accent: false,
                    toggle_state: None,
                    disabled: false,
                });
                items.push(CtxMenuItem::Divider);

                // Group 3: Core quick toggles + compact collapsible Display & Appearance drawer
                items.push(CtxMenuItem::IconAction {
                    icon: SfIcon::ExpandWindow,
                    label: "左侧放大显示".to_string(),
                    action: Some(UiAction::ToggleLyricsLeftEnlarged),
                    accent: false,
                    toggle_state: Some(self.settings.lyrics_left_enlarged),
                    disabled: false,
                });
                items.push(CtxMenuItem::IconAction {
                    icon: SfIcon::LyricsBubble,
                    label: "桌面悬浮歌词".to_string(),
                    action: Some(UiAction::ToggleDesktopLyrics),
                    accent: false,
                    toggle_state: Some(self.settings.desktop_lyrics_enabled),
                    disabled: false,
                });
                if self.settings.desktop_lyrics_enabled && self.settings.desktop_lyrics_locked {
                    items.push(CtxMenuItem::IconAction {
                        icon: SfIcon::Check,
                        label: "解锁桌面歌词".to_string(),
                        action: Some(UiAction::SetDesktopLyricsLocked(false)),
                        accent: true,
                        toggle_state: None,
                        disabled: false,
                    });
                }
                if self.is_am_exclusive_ui_eligible() {
                    items.push(CtxMenuItem::IconAction {
                        icon: SfIcon::Speaker,
                        label: "WASAPI 独占输出".to_string(),
                        action: Some(UiAction::ToggleAmExclusiveMode),
                        accent: false,
                        toggle_state: Some(self.settings.am_exclusive_enabled),
                        disabled: false,
                    });
                    if self.settings.am_exclusive_enabled
                        || !self.am_exclusive_status.last_error_text.trim().is_empty()
                    {
                        let (st_lbl, st_col) = self.am_exclusive_status_summary();
                        items.push(CtxMenuItem::StatusInfo {
                            label: st_lbl,
                            color: st_col,
                        });
                    }
                }
                items.push(CtxMenuItem::IconAction {
                    icon: SfIcon::SparklesOutline,
                    label: "显示与外观选项".to_string(),
                    action: Some(UiAction::ToggleContextDisplaySubmenu),
                    accent: false,
                    toggle_state: None,
                    disabled: false,
                });
                display_submenu_items.push(CascadingSubmenuItem::IconOption {
                    icon: SfIcon::SparklesOutline,
                    label: if self.settings.lyrics_free_blur {
                        "背景风格：流光".to_string()
                    } else {
                        "背景风格：柔焦".to_string()
                    },
                    action: UiAction::ToggleLyricsBlurMode,
                    selected: false,
                    toggle_state: None,
                });
                display_submenu_items.push(CascadingSubmenuItem::IconOption {
                    icon: SfIcon::Layers,
                    label: match self.settings.lyrics_aurora_pipeline {
                        LyricsAuroraPipeline::HighPrecision => "背景管线：新版高精度".to_string(),
                        LyricsAuroraPipeline::Legacy => "背景管线：经典轻量".to_string(),
                    },
                    action: UiAction::ToggleLyricsAuroraPipeline,
                    selected: false,
                    toggle_state: None,
                });
                display_submenu_items.push(CascadingSubmenuItem::Divider);
                display_submenu_items.push(CascadingSubmenuItem::IconOption {
                    icon: SfIcon::AlignCenter,
                    label: "歌词中轴居中".to_string(),
                    action: UiAction::ToggleLyricsCenterAxis,
                    selected: self.settings.lyrics_center_axis,
                    toggle_state: Some(self.settings.lyrics_center_axis),
                });
                display_submenu_items.push(CascadingSubmenuItem::IconOption {
                    icon: SfIcon::Translate,
                    label: "繁体自动隐藏翻译".to_string(),
                    action: UiAction::ToggleLyricsAutoHideTradZhTranslation,
                    selected: self.settings.lyrics_auto_hide_trad_zh_translation,
                    toggle_state: Some(self.settings.lyrics_auto_hide_trad_zh_translation),
                });
                display_submenu_items.push(CascadingSubmenuItem::IconOption {
                    icon: SfIcon::Monitor,
                    label: "歌词沉浸模式".to_string(),
                    action: UiAction::ToggleLyricsImmersiveMode,
                    selected: self.settings.lyrics_immersive_mode,
                    toggle_state: Some(self.settings.lyrics_immersive_mode),
                });
                display_submenu_items.push(CascadingSubmenuItem::IconOption {
                    icon: if self.is_window_fullscreen {
                        SfIcon::FullscreenExit
                    } else {
                        SfIcon::FullscreenEnter
                    },
                    label: if self.is_window_fullscreen {
                        "退出全屏".to_string()
                    } else {
                        "进入全屏".to_string()
                    },
                    action: UiAction::ToggleFullscreen,
                    selected: self.is_window_fullscreen,
                    toggle_state: Some(self.is_window_fullscreen),
                });
                if cm.from_lyrics {
                    use crate::plugins::lyrics_canvas::list_available_engines_from_snapshot;
                    let safe_mode = self
                        .plugins_ui
                        .effective_safe_mode()
                        .bypass_third_party_plugins;
                    let effective = self.settings.lyrics_view_engine.effective_engine(safe_mode);
                    let opts =
                        list_available_engines_from_snapshot(&self.plugins_ui.plugins, safe_mode);
                    if opts.len() > 1 || !effective.is_builtin() {
                        display_submenu_items.push(CascadingSubmenuItem::Divider);
                        for opt in opts {
                            let selected = opt.engine == effective;
                            display_submenu_items.push(CascadingSubmenuItem::IconOption {
                                icon: if selected { SfIcon::Check } else { SfIcon::Layers },
                                label: opt.menu_label(),
                                action: UiAction::SetLyricsViewEngine(opt.engine),
                                selected,
                                toggle_state: None,
                            });
                        }
                    }
                }
                // Group 4: Settings (mirrors LiquidGlassDeliverable bottom Settings row)
                items.push(CtxMenuItem::Divider);
                items.push(CtxMenuItem::IconAction {
                    icon: SfIcon::Gear,
                    label: "设置".to_string(),
                    action: Some(UiAction::Navigate(PageRoute::Settings)),
                    accent: false,
                    toggle_state: None,
                    disabled: false,
                });
            }
            ContextMenuTarget::LyricsTranslate => {
                items.push(CtxMenuItem::IconAction {
                    icon: SfIcon::Translate,
                    label: "显示歌词翻译".to_string(),
                    action: Some(UiAction::ToggleLyricsShowTranslation),
                    accent: false,
                    toggle_state: Some(self.lyrics_view.effective_show_translation()),
                    disabled: false,
                });
                items.push(CtxMenuItem::IconAction {
                    icon: SfIcon::Mic,
                    label: "显示歌词发音".to_string(),
                    action: Some(UiAction::ToggleLyricsShowRomaji),
                    accent: false,
                    toggle_state: Some(self.settings.lyrics_show_romaji),
                    disabled: false,
                });
                items.push(CtxMenuItem::Divider);
                items.push(CtxMenuItem::IconAction {
                    icon: SfIcon::Gear,
                    label: "前往设置".to_string(),
                    action: Some(UiAction::OpenSettingsSubpage(
                        settings_nav::SettingsSectionId::Lyrics,
                    )),
                    accent: false,
                    toggle_state: None,
                    disabled: false,
                });
            }
            ContextMenuTarget::MinimalNowPlaying => {
                items.push(CtxMenuItem::Action {
                    label: "下一首".to_string(),
                    action: UiAction::NextTrack,
                    accent: false,
                    toggle_state: None,
                });
                items.push(CtxMenuItem::Action {
                    label: "上一首".to_string(),
                    action: UiAction::PrevTrack,
                    accent: false,
                    toggle_state: None,
                });
                items.push(CtxMenuItem::Divider);
                items.push(CtxMenuItem::Action {
                    label: "打开歌词".to_string(),
                    action: UiAction::ExitMinimalModeAndOpenLyrics,
                    accent: false,
                    toggle_state: None,
                });
                items.push(CtxMenuItem::Action {
                    label: "退出极简模式".to_string(),
                    action: UiAction::ToggleMinimalMode,
                    accent: false,
                    toggle_state: None,
                });
            }
        }

        if crate::plugins::bridge::has_extension_hooks() {
            let plugin_ctx = match &cm.target {
                ContextMenuTarget::Track(tr) => Some((
                    crate::plugins::js_host::PluginMenuTarget::Track,
                    serde_json::json!({
                        "id": tr.id,
                        "title": tr.name,
                        "artist": tr.artist_name,
                        "album": tr.album_name,
                        "duration_ms": (tr.duration_sec.max(0.0) * 1000.0).round() as u64,
                    }),
                )),
                ContextMenuTarget::PlaylistCard { card, .. } => Some((
                    crate::plugins::js_host::PluginMenuTarget::Playlist,
                    serde_json::json!({
                        "id": card.id,
                        "kind": card.kind,
                        "title": card.title,
                    }),
                )),
                ContextMenuTarget::Container {
                    kind, id, title, ..
                } => {
                    let target = if kind.contains("album") {
                        crate::plugins::js_host::PluginMenuTarget::Album
                    } else {
                        crate::plugins::js_host::PluginMenuTarget::Playlist
                    };
                    Some((
                        target,
                        serde_json::json!({
                            "id": id,
                            "kind": kind,
                            "title": title,
                        }),
                    ))
                }
                ContextMenuTarget::NowPlaying => Some((
                    crate::plugins::js_host::PluginMenuTarget::NowPlaying,
                    serde_json::json!({
                        "id": self.smtc.adam_id,
                        "title": self.smtc.title,
                        "artist": self.smtc.artist,
                        "album": self.smtc.album,
                        "is_playing": self.smtc.status == "Playing",
                    }),
                )),
                ContextMenuTarget::LyricsTranslate | ContextMenuTarget::MinimalNowPlaying => None,
            };
            if let Some((target, payload)) = plugin_ctx {
                let plugin_items = crate::plugins::bridge::cached_menu_items(target);
                if !plugin_items.is_empty() {
                    items.push(CtxMenuItem::Divider);
                    let payload_json = payload.to_string();
                    for pi in plugin_items {
                        items.push(CtxMenuItem::Action {
                            label: pi.label,
                            action: UiAction::PluginInvokeMenuAction {
                                plugin_id: pi.plugin_id,
                                action_id: pi.id,
                                target,
                                payload_json: payload_json.clone(),
                            },
                            accent: false,
                            toggle_state: None,
                        });
                    }
                }
            }
        }

        let pls_shown: Vec<MediaCardItem> =
            if cm.show_playlist_submenu && playlist_track_opt.is_some() {
                Self::filter_writable_context_playlists(
                    self.settings.playback_backend,
                    self.sidebar_playlists_with_virtual(),
                )
            } else {
                Vec::new()
            };
        let sub_h = if cm.show_playlist_submenu && playlist_track_opt.is_some() {
            if pls_shown.is_empty() {
                34.0
            } else {
                (pls_shown.len() as f32) * 30.0 + 10.0
            }
        } else {
            0.0
        };

        if sort_submenu_items.is_empty() {
            cm.show_sort_submenu = false;
        }
        if artist_submenu_items.len() < 2 {
            cm.show_artist_submenu = false;
        }
        if display_submenu_items.is_empty() {
            cm.show_display_submenu = false;
        }
        if cm.show_sort_submenu {
            cm.last_floating_submenu = 1;
        } else if cm.show_artist_submenu {
            cm.last_floating_submenu = 2;
        } else if cm.show_display_submenu {
            cm.last_floating_submenu = 3;
        }

        let bottom_sheet = win_rect.w < Theme::COMPACT_WIDTH && !self.minimal_mode && !is_now_playing;
        let base_menu_w = if bottom_sheet {
            win_rect.w - 24.0
        } else if matches!(cm.target, ContextMenuTarget::MinimalNowPlaying) {
            196.0f32
        } else if is_now_playing {
            // Follow measured content width dynamically while staying compact & demo-like.
            let (min_w, max_w) = if is_lyrics_translate {
                (194.0f32, 224.0f32)
            } else {
                (222.0f32, 254.0f32)
            };
            let mut max_row_w = min_w;
            for it in &items {
                match it {
                    CtxMenuItem::IconAction {
                        label,
                        action,
                        toggle_state,
                        ..
                    } => {
                        let tr = i18n::translate_ui_text(label);
                        let tw = r.measure_single_line_text_width(tr.as_ref(), 13.5, 600).ceil();
                        let right_extra = if toggle_state.is_some() {
                            58.0
                        } else if matches!(
                            action,
                            Some(
                                UiAction::ToggleContextArtistSubmenu
                                    | UiAction::ToggleContextDisplaySubmenu
                            )
                        ) {
                            36.0
                        } else {
                            20.0
                        };
                        max_row_w = max_row_w.max(20.0 + 36.0 + tw + right_extra);
                    }
                    CtxMenuItem::LyricsOffsetStepper => {
                        max_row_w = max_row_w.max(230.0);
                    }
                    _ => {}
                }
            }
            max_row_w.clamp(min_w, max_w)
        } else if wide_menu {
            286.0f32
        } else {
            246.0f32
        };
        let menu_w = base_menu_w
            .min((win_rect.w - 24.0).max(168.0))
            .min(win_rect.w.max(120.0));
        let row_h = if bottom_sheet {
            42.0
        } else if is_now_playing {
            38.0f32
        } else {
            34.0f32
        };
        let info_h = 26.0f32;
        let div_h = if is_now_playing { 12.0f32 } else { 9.0f32 };
        let step_h = if is_now_playing { 40.0f32 } else { 38.0f32 };
        let items_h: f32 = items
            .iter()
            .map(|it| match it {
                CtxMenuItem::Action { .. } | CtxMenuItem::IconAction { .. } => row_h,
                CtxMenuItem::StatusInfo { .. } => info_h,
                CtxMenuItem::Divider => div_h,
                CtxMenuItem::LyricsOffsetStepper => step_h,
            })
            .sum();
        let raw_menu_h = (if is_now_playing { 22.0 } else { 16.0 }) + items_h + sub_h;
        let max_menu_h = (win_rect.h - if bottom_sheet { 72.0 } else { 28.0 }).max(140.0);
        let menu_h = raw_menu_h.min(max_menu_h);
        cm.max_scroll_y = (raw_menu_h - menu_h).max(0.0);
        cm.scroll_y = cm.scroll_y.clamp(0.0, cm.max_scroll_y);

        let mut mx = cm.anchor.right() - menu_w;
        if mx < win_rect.x + 12.0 {
            mx = cm.anchor.x;
        }
        mx = mx.clamp(
            win_rect.x + 12.0,
            (win_rect.right() - menu_w - 12.0).max(win_rect.x + 12.0),
        );
        let mut my = cm.anchor.bottom() + 6.0;
        if my + menu_h > win_rect.bottom() - 12.0 {
            let above = cm.anchor.y - menu_h - 6.0;
            if above >= win_rect.y + 12.0 {
                my = above;
            } else {
                my = (win_rect.bottom() - menu_h - 12.0).max(win_rect.y + 12.0);
            }
        }
        my = my.clamp(
            win_rect.y + 12.0,
            (win_rect.bottom() - menu_h - 12.0).max(win_rect.y + 12.0),
        );
        if bottom_sheet {
            my = win_rect.bottom() - menu_h - 12.0;
        }
        let computed_menu_r = RectF::new(mx, my, menu_w, menu_h);
        let menu_r = if is_closing && cm.menu_rect.w > 10.0 && cm.menu_rect.h > 10.0 {
            cm.menu_rect
        } else {
            computed_menu_r
        };
        if !is_closing {
            cm.menu_rect = menu_r;
        }
        let live_anchor = self.resolve_live_context_menu_anchor(&cm);

        let hit_mark = self.hit_regions.len();
        if !is_closing {
            // Fullscreen click-outside catcher so clicking anywhere outside cleanly dismisses the menu
            self.hit_regions.push(HitRegion {
                rect: win_rect,
                action: UiAction::CloseContextMenu,
            });
            self.hit_regions.push(HitRegion {
                rect: menu_r,
                action: UiAction::SwallowClick,
            });
        }

        let morph_guard = if is_now_playing {
            let pose = compute_liquid_glass_more_pose(menu_r, live_anchor, 28.0, open_t, is_closing);
            r.draw_liquid_glass_more_popover(
                pose.rect,
                pose.radius,
                pose.alpha,
                pose.shadow_scale,
                pose.blur_boost,
                self.glass_off(),
            );
            if pose.alpha <= 0.015 {
                if cm.from_lyrics {
                    r.set_light_mode(prev_r_light);
                }
                if is_closing {
                    self.hit_regions.truncate(hit_mark);
                    self.closing_context_menu = Some(cm);
                } else {
                    self.context_menu = Some(cm);
                }
                return;
            }
            self.begin_liquid_glass_more_content(r, menu_r, &pose)
        } else {
            let morph = compute_popover_morph(menu_r, live_anchor, 16.0, open_t, is_closing, false);
            let sub_fill = Theme::glass_regular_fill().lerp(
                Theme::popover_surface(),
                if Theme::is_light() { 0.15 } else { 0.45 },
            );
            r.draw_liquid_glass_ex(
                morph.rect,
                morph.radius,
                20.0,
                sub_fill,
                Theme::glass_rim_light(),
                morph.glass_alpha,
                morph.shadow_scale,
                morph.blur_boost,
                self.glass_off(),
            );
            if morph.content_alpha <= 0.015 {
                if cm.from_lyrics {
                    r.set_light_mode(prev_r_light);
                }
                if is_closing {
                    self.hit_regions.truncate(hit_mark);
                    self.closing_context_menu = Some(cm);
                } else {
                    self.context_menu = Some(cm);
                }
                return;
            }
            self.begin_popover_morph_content(r, menu_r, &morph)
        };
        let clip_r = menu_r.inset(0.0, if is_now_playing { 8.0 } else { 4.0 });
        let clipped = cm.max_scroll_y > 0.5;
        let left_pad = if is_now_playing { 10.0 } else { 8.0 };
        let right_pad = if clipped { 14.0 } else if is_now_playing { 10.0 } else { 8.0 };
        if clipped {
            r.push_clip(clip_r);
        }
        let clip_hit = |rect: RectF| -> Option<RectF> {
            if !clipped {
                return Some(rect);
            }
            let y0 = rect.y.max(clip_r.y);
            let y1 = rect.bottom().min(clip_r.bottom());
            let h = y1 - y0;
            if h > 2.0 {
                Some(RectF::new(rect.x, y0, rect.w, h))
            } else {
                None
            }
        };

        cm.sort_row_rect = RectF::default();
        cm.artist_row_rect = RectF::default();
        cm.display_row_rect = RectF::default();
        let mut cy = menu_r.y + (if is_now_playing { 11.0 } else { 8.0 }) - cm.scroll_y;
        for item in items {
            match item {
                CtxMenuItem::StatusInfo { label, color } => {
                    r.draw_text(
                        &label,
                        RectF::new(menu_r.x + 20.0, cy, menu_r.w - 40.0, info_h),
                        11.5,
                        600,
                        color,
                        TextAlign::Left,
                        true,
                        false,
                    );
                    cy += info_h;
                }
                CtxMenuItem::Divider => {
                    let inset_x = if is_now_playing { 20.0 } else { 14.0 };
                    let div_col = if is_now_playing {
                        if Theme::is_light() {
                            Color::rgba(0, 0, 0, 0.07)
                        } else {
                            Color::rgba(255, 255, 255, 0.08)
                        }
                    } else {
                        Theme::separator()
                    };
                    r.draw_line(
                        menu_r.x + inset_x,
                        cy + div_h * 0.5,
                        menu_r.right() - inset_x,
                        cy + div_h * 0.5,
                        div_col,
                        1.0,
                    );
                    cy += div_h;
                }
                CtxMenuItem::LyricsOffsetStepper => {
                    let row_r = RectF::new(
                        menu_r.x + left_pad,
                        cy,
                        (menu_r.w - left_pad - right_pad).max(60.0),
                        step_h,
                    );
                    if is_now_playing {
                        r.draw_icon(
                            SfIcon::Clock,
                            RectF::new(row_r.x + 12.0, row_r.center_y() - 8.0, 16.0, 16.0),
                            Theme::text_primary().with_alpha(0.84),
                        );
                        r.draw_text(
                            "歌词偏移",
                            RectF::new(row_r.x + 36.0, row_r.y, 92.0, row_r.h),
                            13.4,
                            600,
                            Theme::text_primary(),
                            TextAlign::Left,
                            true,
                            false,
                        );
                    } else {
                        r.draw_text(
                            "歌词偏移",
                            RectF::new(row_r.x + 12.0, row_r.y, 114.0, row_r.h),
                            13.0,
                            500,
                            Theme::text_primary(),
                            TextAlign::Left,
                            true,
                            false,
                        );
                    }

                    let btn_h = 26.0f32;
                    let btn_y = row_r.center_y() - btn_h * 0.5;
                    let plus_r = RectF::new(row_r.right() - 6.0 - 28.0, btn_y, 28.0, btn_h);
                    let val_r = RectF::new(plus_r.x - 4.0 - 58.0, btn_y, 58.0, btn_h);
                    let minus_r = RectF::new(val_r.x - 4.0 - 28.0, btn_y, 28.0, btn_h);

                    let minus_hit = clip_hit(minus_r);
                    let minus_hov = minus_hit
                        .is_some_and(|hr| hr.contains(self.mouse_pos.0, self.mouse_pos.1));
                    r.draw_liquid_glass_button(
                        minus_r,
                        7.5,
                        GlassBtnVariant::Regular,
                        minus_hov,
                        self.mouse_down,
                        self.mouse_pos,
                        self.glass_off(),
                    );
                    r.draw_text(
                        "-",
                        minus_r,
                        14.0,
                        700,
                        Theme::text_primary(),
                        TextAlign::Center,
                        true,
                        false,
                    );
                    if let Some(hr) = minus_hit {
                        self.hit_regions.push(HitRegion {
                            rect: hr,
                            action: UiAction::NudgeLyricsOffset(-0.1),
                        });
                    }

                    let off = self.lyrics_view.sync_offset_sec;
                    let off_nonzero = off.abs() >= 0.04;
                    let off_txt = if !off_nonzero {
                        "0.0s".to_string()
                    } else {
                        format!("{off:+.1}s")
                    };
                    let val_hit = clip_hit(val_r);
                    let val_hov = val_hit
                        .is_some_and(|hr| hr.contains(self.mouse_pos.0, self.mouse_pos.1));
                    r.fill_rounded_rect(
                        val_r,
                        7.5,
                        if val_hov {
                            Theme::control_fill_hover()
                        } else if off_nonzero {
                            Theme::accent().with_alpha(0.20)
                        } else {
                            Theme::control_fill()
                        },
                    );
                    r.draw_mono_text(
                        &off_txt,
                        val_r,
                        12.0,
                        600,
                        if off_nonzero {
                            Theme::accent().lerp(Theme::text_primary(), 0.25)
                        } else {
                            Theme::text_primary()
                        },
                        TextAlign::Center,
                        true,
                    );
                    if let Some(hr) = val_hit {
                        self.hit_regions.push(HitRegion {
                            rect: hr,
                            action: UiAction::ResetLyricsOffset,
                        });
                    }

                    let plus_hit = clip_hit(plus_r);
                    let plus_hov = plus_hit
                        .is_some_and(|hr| hr.contains(self.mouse_pos.0, self.mouse_pos.1));
                    r.draw_liquid_glass_button(
                        plus_r,
                        7.5,
                        GlassBtnVariant::Regular,
                        plus_hov,
                        self.mouse_down,
                        self.mouse_pos,
                        self.glass_off(),
                    );
                    r.draw_text(
                        "+",
                        plus_r,
                        14.0,
                        700,
                        Theme::text_primary(),
                        TextAlign::Center,
                        true,
                        false,
                    );
                    if let Some(hr) = plus_hit {
                        self.hit_regions.push(HitRegion {
                            rect: hr,
                            action: UiAction::NudgeLyricsOffset(0.1),
                        });
                    }

                    cy += step_h;
                }
                CtxMenuItem::IconAction {
                    icon,
                    label: lbl,
                    action: act_opt,
                    accent,
                    toggle_state,
                    disabled,
                } => {
                    let is_pl_toggle =
                        matches!(act_opt, Some(UiAction::ToggleContextPlaylistSubmenu));
                    let is_artist_toggle =
                        matches!(act_opt, Some(UiAction::ToggleContextArtistSubmenu));
                    let is_display_toggle =
                        matches!(act_opt, Some(UiAction::ToggleContextDisplaySubmenu));
                    let has_sub_chevron = is_artist_toggle || is_display_toggle;
                    let submenu_open = (is_artist_toggle && cm.show_artist_submenu)
                        || (is_display_toggle && cm.show_display_submenu);
                    let rr = RectF::new(
                        menu_r.x + left_pad,
                        cy,
                        (menu_r.w - left_pad - right_pad).max(60.0),
                        row_h - 2.0,
                    );
                    let rr_hit = if disabled { None } else { clip_hit(rr) };
                    if let Some(hr) = rr_hit {
                        if is_artist_toggle {
                            cm.artist_row_rect = hr;
                        } else if is_display_toggle {
                            cm.display_row_rect = hr;
                        }
                    }
                    let hov = !disabled
                        && rr_hit.is_some_and(|hr| hr.contains(self.mouse_pos.0, self.mouse_pos.1));
                    let hov_t = self.eval_hover_alpha(
                        fnv1a_hover_key("ctx_lgd_row", &lbl),
                        hov || submenu_open,
                    );
                    if !disabled && hov_t > 0.005 {
                        let pill_col = if Theme::is_light() {
                            Color::rgba(0, 0, 0, 0.065 * hov_t)
                        } else {
                            Color::rgba(255, 255, 255, 0.10 * hov_t)
                        };
                        r.fill_rounded_rect(rr, rr.h * 0.5, pill_col);
                    }
                    let fg = if disabled {
                        Theme::text_primary().with_alpha(0.36)
                    } else if accent {
                        if Theme::is_light() {
                            Color::rgb(215, 0, 21)
                        } else {
                            Theme::accent().lerp(Theme::TEXT_PRIMARY, 0.25)
                        }
                    } else {
                        Theme::text_primary()
                    };
                    r.draw_icon(
                        icon,
                        RectF::new(rr.x + 12.0, rr.center_y() - 8.0, 16.0, 16.0),
                        fg.with_alpha(if disabled { 0.34 } else { 0.88 }),
                    );
                    let right_reserve = if toggle_state.is_some() {
                        54.0
                    } else if has_sub_chevron {
                        34.0
                    } else {
                        14.0
                    };
                    let text_r = RectF::new(
                        rr.x + 36.0,
                        rr.y,
                        (rr.w - 36.0 - right_reserve).max(40.0),
                        rr.h,
                    );
                    r.draw_text(
                        &lbl,
                        text_r,
                        13.5,
                        if disabled { 500 } else { 600 },
                        fg,
                        TextAlign::Left,
                        true,
                        false,
                    );
                    if has_sub_chevron {
                        r.draw_icon(
                            SfIcon::ChevronRight,
                            RectF::new(rr.right() - 22.0, rr.center_y() - 5.75, 11.5, 11.5),
                            if submenu_open || hov_t > 0.5 {
                                Theme::text_primary().with_alpha(0.90)
                            } else {
                                Theme::text_secondary().with_alpha(0.72)
                            },
                        );
                    }
                    if let Some(is_on) = toggle_state {
                        let sw = RectF::new(rr.right() - 42.0, rr.center_y() - 9.0, 32.0, 18.0);
                        r.fill_rounded_rect(
                            sw,
                            9.0,
                            if is_on {
                                Theme::SIGNAL_GREEN.with_alpha(0.92)
                            } else if Theme::is_light() {
                                Color::rgba(120, 120, 128, 0.24)
                            } else {
                                Color::rgba(255, 255, 255, 0.16)
                            },
                        );
                        let knob_x = if is_on { sw.right() - 9.0 } else { sw.x + 9.0 };
                        r.fill_circle(
                            knob_x,
                            sw.center_y(),
                            6.6,
                            if is_on || Theme::is_light() {
                                Color::rgb(255, 255, 255)
                            } else {
                                Color::rgba(255, 255, 255, 0.80)
                            },
                        );
                    }
                    if let (Some(hr), Some(act)) = (rr_hit, act_opt) {
                        self.hit_regions.push(HitRegion {
                            rect: hr,
                            action: act,
                        });
                    }
                    cy += row_h;

                    if is_pl_toggle && cm.show_playlist_submenu {
                        if let Some(tr) = &playlist_track_opt {
                            if pls_shown.is_empty() {
                                r.draw_text(
                                    "暂无可写入歌单（请先登录）",
                                    RectF::new(
                                        menu_r.x + 24.0,
                                        cy,
                                        (menu_r.w - 36.0 - right_pad).max(60.0),
                                        28.0,
                                    ),
                                    11.5,
                                    400,
                                    Theme::text_muted(),
                                    TextAlign::Left,
                                    true,
                                    false,
                                );
                                cy += 28.0;
                            } else {
                                for pl in &pls_shown {
                                    let pr = RectF::new(
                                        menu_r.x + 22.0,
                                        cy,
                                        (menu_r.w - 22.0 - right_pad).max(60.0),
                                        28.0,
                                    );
                                    let pr_hit = clip_hit(pr);
                                    let phov = pr_hit.is_some_and(|hr| {
                                        hr.contains(self.mouse_pos.0, self.mouse_pos.1)
                                    });
                                    if phov {
                                        r.fill_rounded_rect(
                                            pr,
                                            pr.h * 0.5,
                                            Color::rgba(255, 255, 255, 0.10),
                                        );
                                    }
                                    r.draw_text(
                                        &format!("+  {}", pl.title),
                                        pr.inset(12.0, 0.0),
                                        12.2,
                                        500,
                                        Theme::text_primary().with_alpha(0.90),
                                        TextAlign::Left,
                                        true,
                                        false,
                                    );
                                    if let Some(hr) = pr_hit {
                                        self.hit_regions.push(HitRegion {
                                            rect: hr,
                                            action: UiAction::AddTrackToPlaylist {
                                                playlist_id: pl.id.clone(),
                                                playlist_name: pl.title.clone(),
                                                track: tr.clone(),
                                            },
                                        });
                                    }
                                    cy += 30.0;
                                }
                                cy += 10.0;
                            }
                        }
                    }
                }
                CtxMenuItem::Action {
                    label: lbl,
                    action: act,
                    accent,
                    toggle_state,
                } => {
                    let is_pl_toggle = matches!(act, UiAction::ToggleContextPlaylistSubmenu);
                    let is_artist_toggle = matches!(act, UiAction::ToggleContextArtistSubmenu);
                    let is_sort_toggle = matches!(act, UiAction::ToggleContextSortSubmenu);
                    let has_chevron = is_artist_toggle || is_sort_toggle;
                    let submenu_open = (is_sort_toggle && cm.show_sort_submenu)
                        || (is_artist_toggle && cm.show_artist_submenu);
                    let rr = RectF::new(
                        menu_r.x + 8.0,
                        cy,
                        (menu_r.w - 8.0 - right_pad).max(60.0),
                        row_h - 2.0,
                    );
                    let rr_hit = clip_hit(rr);
                    if let Some(hr) = rr_hit {
                        if is_sort_toggle {
                            cm.sort_row_rect = hr;
                        } else if is_artist_toggle {
                            cm.artist_row_rect = hr;
                        }
                    }
                    let hov = rr_hit.is_some_and(|hr| hr.contains(self.mouse_pos.0, self.mouse_pos.1));
                    let hov_t = self.eval_hover_alpha(
                        fnv1a_hover_key("ctx_row", &lbl),
                        hov || submenu_open,
                    );
                    if hov_t > 0.005 {
                        let cf = Theme::control_fill();
                        r.fill_rounded_rect(rr, 9.0, cf.with_alpha(cf.a * hov_t));
                    }
                    if submenu_open {
                        r.stroke_rounded_rect(
                            rr.inset(0.5, 0.5),
                            8.5,
                            Theme::ink(if Theme::is_light() { 0.08 } else { 0.12 }),
                            1.0,
                        );
                    }
                    let text_r = if toggle_state.is_some() {
                        RectF::new(rr.x + 12.0, rr.y, (rr.w - 58.0).max(60.0), rr.h)
                    } else if has_chevron {
                        RectF::new(rr.x + 12.0, rr.y, (rr.w - 36.0).max(60.0), rr.h)
                    } else {
                        rr.inset(12.0, 0.0)
                    };
                    r.draw_text(
                        &lbl,
                        text_r,
                        13.0,
                        if hov_t > 0.5 || accent { 600 } else { 500 },
                        if accent {
                            if Theme::is_light() {
                                Color::rgb(215, 0, 21)
                            } else {
                                Theme::accent().lerp(Theme::TEXT_PRIMARY, 0.25)
                            }
                        } else {
                            Theme::text_primary()
                        },
                        TextAlign::Left,
                        true,
                        false,
                    );
                    if has_chevron {
                        r.draw_icon(
                            SfIcon::ChevronRight,
                            RectF::new(rr.right() - 20.0, rr.center_y() - 5.75, 11.5, 11.5),
                            if submenu_open || hov_t > 0.5 {
                                Theme::text_primary().with_alpha(0.88)
                            } else {
                                Theme::text_secondary().with_alpha(0.72)
                            },
                        );
                    }
                    if let Some(is_on) = toggle_state {
                        let sw = RectF::new(rr.right() - 40.0, rr.center_y() - 9.0, 32.0, 18.0);
                        r.fill_rounded_rect(
                            sw,
                            9.0,
                            if is_on {
                                Theme::SIGNAL_GREEN.with_alpha(0.90)
                            } else if Theme::is_light() {
                                Color::rgba(120, 120, 128, 0.24)
                            } else {
                                Color::rgba(255, 255, 255, 0.16)
                            },
                        );
                        let knob_x = if is_on { sw.right() - 9.0 } else { sw.x + 9.0 };
                        r.fill_circle(
                            knob_x,
                            sw.center_y(),
                            6.6,
                            if is_on || Theme::is_light() {
                                Color::rgb(255, 255, 255)
                            } else {
                                Color::rgba(255, 255, 255, 0.78)
                            },
                        );
                    }
                    if let Some(hr) = rr_hit {
                        self.hit_regions.push(HitRegion {
                            rect: hr,
                            action: act,
                        });
                    }
                    cy += row_h;

                    if is_pl_toggle && cm.show_playlist_submenu {
                        if let Some(tr) = &playlist_track_opt {
                            if pls_shown.is_empty() {
                                r.draw_text(
                                    "暂无可写入歌单（请先登录）",
                                    RectF::new(
                                        menu_r.x + 20.0,
                                        cy,
                                        (menu_r.w - 24.0 - right_pad).max(60.0),
                                        28.0,
                                    ),
                                    11.5,
                                    400,
                                    Theme::text_muted(),
                                    TextAlign::Left,
                                    true,
                                    false,
                                );
                                cy += 34.0;
                            } else {
                                for pl in &pls_shown {
                                    let pr = RectF::new(
                                        menu_r.x + 18.0,
                                        cy,
                                        (menu_r.w - 20.0 - right_pad).max(60.0),
                                        28.0,
                                    );
                                    let pr_hit = clip_hit(pr);
                                    let phov = pr_hit
                                        .is_some_and(|hr| hr.contains(self.mouse_pos.0, self.mouse_pos.1));
                                    let phov_t = self.eval_hover_alpha(
                                        fnv1a_hover_key("ctx_pl", &pl.id),
                                        phov,
                                    );
                                    if phov_t > 0.005 {
                                        r.fill_rounded_rect(
                                            pr,
                                            7.0,
                                            Theme::accent().with_alpha(
                                                (if Theme::is_light() { 0.14 } else { 0.26 }) * phov_t,
                                            ),
                                        );
                                    }
                                    r.draw_text(
                                        &format!("+ {}", pl.title),
                                        pr.inset(8.0, 0.0),
                                        12.0,
                                        if phov_t > 0.5 { 600 } else { 400 },
                                        Theme::text_secondary().lerp(
                                            Theme::text_primary(),
                                            0.45 + 0.55 * phov_t,
                                        ),
                                        TextAlign::Left,
                                        true,
                                        false,
                                    );
                                    if let Some(hr) = pr_hit {
                                        self.hit_regions.push(HitRegion {
                                            rect: hr,
                                            action: UiAction::AddTrackToPlaylist {
                                                playlist_id: pl.id.clone(),
                                                playlist_name: pl.title.clone(),
                                                track: tr.clone(),
                                            },
                                        });
                                    }
                                    cy += 30.0;
                                }
                                cy += 10.0;
                            }
                        }
                    }
                }
            }
        }
        if clipped {
            r.pop_clip();
            let track_h = (clip_r.h - 8.0).max(20.0);
            let thumb_h =
                ((menu_h / raw_menu_h.max(1.0)) * track_h).clamp(20.0f32.min(track_h), track_h);
            let frac = (cm.scroll_y / cm.max_scroll_y.max(1.0)).clamp(0.0, 1.0);
            let thumb_y = clip_r.y + 4.0 + frac * (track_h - thumb_h);
            r.fill_rounded_rect(
                RectF::new(menu_r.right() - 7.5, clip_r.y + 4.0, 3.0, track_h),
                1.5,
                Theme::ink(0.08),
            );
            r.fill_rounded_rect(
                RectF::new(menu_r.right() - 7.5, thumb_y, 3.0, thumb_h),
                1.5,
                Theme::ink(0.32),
            );
        }
        Self::end_popover_morph_content(r, morph_guard);
        let sub_want = !is_closing && cm.has_floating_submenu();
        let sub_spring = if self.settings.reduce_motion {
            if sub_want { 1.0 } else { 0.0 }
        } else {
            self.context_submenu_open_spring.value
        };
        let sub_t = if is_closing {
            sub_spring * open_t.clamp(0.0, 1.0)
        } else {
            sub_spring
        };
        let active_sub_kind = if cm.show_sort_submenu {
            1u8
        } else if cm.show_artist_submenu {
            2u8
        } else if cm.show_display_submenu {
            3u8
        } else if sub_t > 0.012 {
            cm.last_floating_submenu
        } else {
            0u8
        };
        let mut rendered_sub = false;
        if sub_t > 0.012 && active_sub_kind != 0 {
            let (live_anchor_row, has_gutter, key_prefix, sub_items_vec): (
                RectF,
                bool,
                &'static str,
                Vec<CascadingSubmenuItem>,
            ) = match active_sub_kind {
                1 if !sort_submenu_items.is_empty() => (
                    cm.sort_row_rect,
                    true,
                    "ctx_sort_sub",
                    sort_submenu_items,
                ),
                2 if artist_submenu_items.len() >= 2 => (
                    cm.artist_row_rect,
                    false,
                    "ctx_art_sub",
                    artist_submenu_items
                        .into_iter()
                        .map(|name| CascadingSubmenuItem::Option {
                            label: name.clone(),
                            action: UiAction::GoToArtistExact(name),
                            selected: false,
                        })
                        .collect(),
                ),
                3 if !display_submenu_items.is_empty() => (
                    cm.display_row_rect,
                    false,
                    "ctx_disp_sub",
                    display_submenu_items,
                ),
                _ => (RectF::default(), false, "ctx_sub", Vec::new()),
            };
            let eff_anchor_row = if live_anchor_row.w > 1.0 {
                cm.submenu_anchor_row = live_anchor_row;
                live_anchor_row
            } else if !sub_want && cm.submenu_anchor_row.w > 1.0 {
                cm.submenu_anchor_row
            } else {
                RectF::default()
            };
            if !sub_items_vec.is_empty() && eff_anchor_row.w > 1.0 {
                let (sr, max_sy) = self.draw_cascading_submenu_panel(
                    r,
                    menu_r,
                    eff_anchor_row,
                    win_rect,
                    &sub_items_vec,
                    has_gutter,
                    key_prefix,
                    sub_t,
                    !sub_want,
                    !is_closing && sub_want,
                    &mut cm.submenu_scroll_y,
                );
                cm.submenu_max_scroll_y = max_sy;
                cm.submenu_rect = if sub_want { sr } else { RectF::default() };
                rendered_sub = true;
            }
        }
        if !rendered_sub {
            cm.submenu_rect = RectF::default();
            cm.submenu_max_scroll_y = 0.0;
        }
        if cm.from_lyrics {
            r.set_light_mode(prev_r_light);
        }
        if is_closing {
            self.hit_regions.truncate(hit_mark);
            self.closing_context_menu = Some(cm);
        } else {
            self.context_menu = Some(cm);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_cascading_submenu_panel(
        &mut self,
        r: &mut D2DRenderer,
        parent_rect: RectF,
        anchor_row: RectF,
        win_rect: RectF,
        items: &[CascadingSubmenuItem],
        has_selection_gutter: bool,
        key_prefix: &'static str,
        open_t: f32,
        is_closing: bool,
        emit_hits: bool,
        scroll_y: &mut f32,
    ) -> (RectF, f32) {
        let has_icons = items
            .iter()
            .any(|it| matches!(it, CascadingSubmenuItem::IconOption { .. }));
        let left_gutter = if has_selection_gutter {
            28.0f32
        } else if has_icons {
            36.0f32
        } else {
            14.0f32
        };
        let mut max_row_w = if has_icons { 196.0f32 } else { 156.0f32 };
        for it in items {
            match it {
                CascadingSubmenuItem::Option { label, .. } => {
                    let tr = i18n::translate_ui_text(label);
                    let tw = r.measure_single_line_text_width(tr.as_ref(), 13.0, 500).ceil();
                    max_row_w = max_row_w.max(left_gutter + tw + 36.0);
                }
                CascadingSubmenuItem::IconOption {
                    label,
                    toggle_state,
                    ..
                } => {
                    let tr = i18n::translate_ui_text(label);
                    let tw = r.measure_single_line_text_width(tr.as_ref(), 13.2, 600).ceil();
                    let right_extra = if toggle_state.is_some() { 58.0 } else { 24.0 };
                    max_row_w = max_row_w.max(16.0 + left_gutter + tw + right_extra);
                }
                CascadingSubmenuItem::Divider => {}
            }
        }
        let row_h = if has_icons { 36.0f32 } else { 34.0f32 };
        let div_h = 10.0f32;
        let pad_v = 8.0f32;
        let raw_h: f32 = pad_v * 2.0
            + items
                .iter()
                .map(|it| match it {
                    CascadingSubmenuItem::Option { .. }
                    | CascadingSubmenuItem::IconOption { .. } => row_h,
                    CascadingSubmenuItem::Divider => div_h,
                })
                .sum::<f32>();
        let max_h = (win_rect.h - 24.0).max(80.0);
        let sub_h = raw_h.min(max_h);
        let max_scroll_y = (raw_h - sub_h).max(0.0);
        *scroll_y = (*scroll_y).clamp(0.0, max_scroll_y);
        let clipped = max_scroll_y > 0.5;
        let right_pad = if clipped { 14.0f32 } else { 8.0f32 };
        let sub_w = (max_row_w + right_pad).clamp(168.0, 254.0);

        let (sub_r, opened_right) =
            compute_cascading_submenu_rect(parent_rect, anchor_row, sub_w, sub_h, win_rect);
        if emit_hits {
            self.hit_regions.push(HitRegion {
                rect: sub_r,
                action: UiAction::SwallowClick,
            });
        }
        let edge_x = if opened_right {
            parent_rect.right() - 10.0
        } else {
            parent_rect.x - 10.0
        };
        let morph_anchor = RectF::new(edge_x, anchor_row.y, 20.0, anchor_row.h.max(24.0));
        let morph = compute_popover_morph(sub_r, morph_anchor, 22.0, open_t, is_closing, false);
        r.draw_liquid_glass_more_popover(
            morph.rect,
            morph.radius,
            morph.glass_alpha,
            morph.shadow_scale,
            morph.blur_boost,
            self.glass_off(),
        );
        if morph.content_alpha <= 0.015 {
            return (sub_r, max_scroll_y);
        }
        let morph_guard = self.begin_popover_morph_content(r, sub_r, &morph);
        let clip_r = sub_r.inset(0.0, 6.0);
        if clipped {
            r.push_clip(clip_r);
        }
        let sub_div_col = if Theme::is_light() {
            Color::rgba(0, 0, 0, 0.07)
        } else {
            Color::rgba(255, 255, 255, 0.08)
        };
        let mut cy = sub_r.y + pad_v - *scroll_y;
        for (idx, it) in items.iter().enumerate() {
            match it {
                CascadingSubmenuItem::Divider => {
                    r.draw_line(
                        sub_r.x + 18.0,
                        cy + div_h * 0.5,
                        sub_r.right() - 18.0,
                        cy + div_h * 0.5,
                        sub_div_col,
                        1.0,
                    );
                    cy += div_h;
                }
                CascadingSubmenuItem::IconOption {
                    icon,
                    label,
                    action,
                    selected,
                    toggle_state,
                } => {
                    let rr = RectF::new(
                        sub_r.x + 8.0,
                        cy,
                        (sub_r.w - 8.0 - right_pad).max(48.0),
                        row_h - 2.0,
                    );
                    let rr_hit = if !clipped {
                        Some(rr)
                    } else {
                        let y0 = rr.y.max(clip_r.y);
                        let y1 = rr.bottom().min(clip_r.bottom());
                        (y1 - y0 > 2.0).then(|| RectF::new(rr.x, y0, rr.w, y1 - y0))
                    };
                    let hov = emit_hits
                        && rr_hit.is_some_and(|hr| hr.contains(self.mouse_pos.0, self.mouse_pos.1));
                    let hov_t = self.eval_hover_alpha(
                        fnv1a_hover_key(key_prefix, label) ^ (idx as u64),
                        hov,
                    );
                    if hov_t > 0.005 {
                        let pill_col = if Theme::is_light() {
                            Color::rgba(0, 0, 0, 0.065 * hov_t)
                        } else {
                            Color::rgba(255, 255, 255, 0.10 * hov_t)
                        };
                        r.fill_rounded_rect(rr, rr.h * 0.5, pill_col);
                    }
                    let fg = if *selected && toggle_state.is_none() {
                        if Theme::is_light() {
                            Color::rgb(215, 0, 21)
                        } else {
                            Theme::accent().lerp(Theme::TEXT_PRIMARY, 0.25)
                        }
                    } else {
                        Theme::text_primary()
                    };
                    r.draw_icon(
                        *icon,
                        RectF::new(rr.x + 12.0, rr.center_y() - 7.5, 15.0, 15.0),
                        fg.with_alpha(0.86),
                    );
                    let right_reserve = if toggle_state.is_some() { 50.0 } else { 12.0 };
                    let text_r = RectF::new(
                        rr.x + left_gutter,
                        rr.y,
                        (rr.w - left_gutter - right_reserve).max(32.0),
                        rr.h,
                    );
                    r.draw_text(
                        label,
                        text_r,
                        13.2,
                        600,
                        fg,
                        TextAlign::Left,
                        true,
                        false,
                    );
                    if let Some(is_on) = toggle_state {
                        let sw = RectF::new(rr.right() - 40.0, rr.center_y() - 8.5, 30.0, 17.0);
                        r.fill_rounded_rect(
                            sw,
                            8.5,
                            if *is_on {
                                Theme::SIGNAL_GREEN.with_alpha(0.92)
                            } else if Theme::is_light() {
                                Color::rgba(120, 120, 128, 0.24)
                            } else {
                                Color::rgba(255, 255, 255, 0.16)
                            },
                        );
                        let knob_x = if *is_on { sw.right() - 8.5 } else { sw.x + 8.5 };
                        r.fill_circle(knob_x, sw.center_y(), 6.2, Color::rgb(255, 255, 255));
                    }
                    if emit_hits {
                        if let Some(hr) = rr_hit {
                            self.hit_regions.push(HitRegion {
                                rect: hr,
                                action: action.clone(),
                            });
                        }
                    }
                    cy += row_h;
                }
                CascadingSubmenuItem::Option {
                    label,
                    action,
                    selected,
                } => {
                    let rr = RectF::new(
                        sub_r.x + 6.0,
                        cy,
                        (sub_r.w - 6.0 - right_pad).max(48.0),
                        row_h - 2.0,
                    );
                    let rr_hit = if !clipped {
                        Some(rr)
                    } else {
                        let y0 = rr.y.max(clip_r.y);
                        let y1 = rr.bottom().min(clip_r.bottom());
                        (y1 - y0 > 2.0).then(|| RectF::new(rr.x, y0, rr.w, y1 - y0))
                    };
                    let hov = emit_hits
                        && rr_hit.is_some_and(|hr| hr.contains(self.mouse_pos.0, self.mouse_pos.1));
                    let hov_t = self.eval_hover_alpha(
                        fnv1a_hover_key(key_prefix, label) ^ (idx as u64),
                        hov,
                    );
                    if hov_t > 0.005 {
                        let cf = Theme::control_fill();
                        r.fill_rounded_rect(rr, 8.0, cf.with_alpha(cf.a * hov_t));
                    }
                    if *selected && has_selection_gutter {
                        r.fill_circle(
                            rr.x + 14.0,
                            rr.center_y(),
                            2.8,
                            Theme::text_primary().with_alpha(if Theme::is_light() {
                                0.78
                            } else {
                                0.84
                            }),
                        );
                    }
                    let text_r = RectF::new(
                        rr.x + left_gutter,
                        rr.y,
                        (rr.w - left_gutter - 10.0).max(32.0),
                        rr.h,
                    );
                    r.draw_text(
                        label,
                        text_r,
                        13.0,
                        if hov_t > 0.5 || *selected { 600 } else { 500 },
                        Theme::text_primary(),
                        TextAlign::Left,
                        true,
                        false,
                    );
                    if emit_hits {
                        if let Some(hr) = rr_hit {
                            self.hit_regions.push(HitRegion {
                                rect: hr,
                                action: action.clone(),
                            });
                        }
                    }
                    cy += row_h;
                }
            }
        }
        if clipped {
            r.pop_clip();
            let track_h = (clip_r.h - 8.0).max(20.0);
            let thumb_h =
                ((sub_h / raw_h.max(1.0)) * track_h).clamp(20.0f32.min(track_h), track_h);
            let frac = (*scroll_y / max_scroll_y.max(1.0)).clamp(0.0, 1.0);
            let thumb_y = clip_r.y + 4.0 + frac * (track_h - thumb_h);
            r.fill_rounded_rect(
                RectF::new(sub_r.right() - 7.5, clip_r.y + 4.0, 3.0, track_h),
                1.5,
                Theme::ink(0.08),
            );
            r.fill_rounded_rect(
                RectF::new(sub_r.right() - 7.5, thumb_y, 3.0, thumb_h),
                1.5,
                Theme::ink(0.32),
            );
        }
        Self::end_popover_morph_content(r, morph_guard);
        (sub_r, max_scroll_y)
    }

    pub(in crate::app_ui) fn update_cascading_submenu_hover(&mut self, x: f32, y: f32) {
        let mut trigger_ctx_sub: Option<bool> = None; // Some(switched)
        if let Some(cm) = &mut self.context_menu {
            if cm.sort_row_rect.w > 1.0 && cm.sort_row_rect.contains(x, y) {
                if !cm.show_sort_submenu {
                    let switched = cm.show_artist_submenu || cm.show_display_submenu;
                    cm.show_sort_submenu = true;
                    cm.show_artist_submenu = false;
                    cm.show_display_submenu = false;
                    cm.show_playlist_submenu = false;
                    cm.last_floating_submenu = 1;
                    cm.submenu_scroll_y = 0.0;
                    trigger_ctx_sub = Some(switched);
                }
            } else if cm.artist_row_rect.w > 1.0 && cm.artist_row_rect.contains(x, y) {
                if !cm.show_artist_submenu {
                    let switched = cm.show_sort_submenu || cm.show_display_submenu;
                    cm.show_artist_submenu = true;
                    cm.show_sort_submenu = false;
                    cm.show_display_submenu = false;
                    cm.show_playlist_submenu = false;
                    cm.last_floating_submenu = 2;
                    cm.submenu_scroll_y = 0.0;
                    trigger_ctx_sub = Some(switched);
                }
            } else if cm.display_row_rect.w > 1.0 && cm.display_row_rect.contains(x, y) {
                if !cm.show_display_submenu {
                    let switched = cm.show_sort_submenu || cm.show_artist_submenu;
                    cm.show_display_submenu = true;
                    cm.show_sort_submenu = false;
                    cm.show_artist_submenu = false;
                    cm.show_playlist_submenu = false;
                    cm.last_floating_submenu = 3;
                    cm.submenu_scroll_y = 0.0;
                    trigger_ctx_sub = Some(switched);
                }
            } else if cm.has_floating_submenu() {
                if !is_in_submenu_hover_corridor((x, y), cm.submenu_anchor_row, cm.submenu_rect)
                    && cm.menu_rect.contains(x, y)
                {
                    cm.show_sort_submenu = false;
                    cm.show_artist_submenu = false;
                    cm.show_display_submenu = false;
                }
            }
            if let Some(switched) = trigger_ctx_sub {
                if switched && !self.settings.reduce_motion {
                    self.context_submenu_open_spring.snap(0.35);
                }
                Self::trigger_open_spring(
                    &mut self.context_submenu_open_spring,
                    self.settings.reduce_motion,
                );
            }
            return;
        }
        if self.show_more_popover {
            if self.more_popover_artist_row_rect.w > 1.0
                && self.more_popover_artist_row_rect.contains(x, y)
            {
                if !self.more_popover_artist_submenu_open {
                    self.more_popover_artist_submenu_open = true;
                    self.more_popover_submenu_scroll_y = 0.0;
                    Self::trigger_open_spring(
                        &mut self.more_popover_submenu_open_spring,
                        self.settings.reduce_motion,
                    );
                }
            } else if self.more_popover_artist_submenu_open
                && !is_in_submenu_hover_corridor(
                    (x, y),
                    self.more_popover_artist_row_rect,
                    self.more_popover_submenu_rect,
                )
                && self.more_popover_rect.contains(x, y)
            {
                self.more_popover_artist_submenu_open = false;
            }
        }
    }

    /// Renders optional subtle `StatusPill` chips registered by enabled `ExtensionHooks` plugins.
    /// Zero work when no plugin exposes a status pill.
    pub(in crate::app_ui) fn draw_plugin_status_pills(
        &mut self,
        r: &mut D2DRenderer,
        area: RectF,
    ) {
        if !crate::plugins::bridge::has_status_pills() {
            return;
        }
        let pills = crate::plugins::bridge::cached_status_pills();
        if pills.is_empty() {
            return;
        }
        let pill_h = 24.0f32;
        let gap = 6.0f32;
        let y = area.bottom() - Theme::MINI_PLAYER_BOTTOM_MARGIN - pill_h - 4.0;
        let min_x = area.x + 16.0;
        let mut right_x = area.right() - 18.0;
        let (mx, my) = self.mouse_pos;
        for pill in pills.into_iter().take(3) {
            let tw = r.measure_single_line_text_width(&pill.label, 11.2, 500).ceil();
            let pw = (tw + 20.0).clamp(48.0, 160.0);
            let px = right_x - pw;
            if px < min_x {
                break;
            }
            let rect = RectF::new(px, y, pw, pill_h);
            let hov = rect.contains(mx, my);
            r.fill_rounded_rect(
                rect,
                pill_h * 0.5,
                if hov {
                    Theme::control_fill_hover()
                } else {
                    Theme::glass_regular_fill()
                },
            );
            r.stroke_rounded_rect(rect.inset(0.5, 0.5), (pill_h - 1.0) * 0.5, Theme::glass_rim_light(), 1.0);
            r.draw_text(
                &pill.label,
                rect.inset(8.0, 0.0),
                11.2,
                500,
                Theme::text_secondary(),
                TextAlign::Center,
                true,
                false,
            );
            self.hit_regions.push(HitRegion {
                rect,
                action: UiAction::PluginInvokeMenuAction {
                    plugin_id: pill.plugin_id,
                    action_id: pill.id,
                    target: crate::plugins::js_host::PluginMenuTarget::StatusPill,
                    payload_json: "{}".to_string(),
                },
            });
            right_x = px - gap;
        }
    }
}
