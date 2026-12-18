use super::*;

/// Compile-time unique animation key for every iOS toggle switch in Settings.
/// Using a typed enum instead of raw integer literals makes cross-row `toggle_slide_anims`
/// key collisions (which cause switches to oscillate and pin the render loop at 100% FPS)
/// impossible by construction.
#[repr(u64)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(in crate::app_ui) enum SettingsToggleId {
    AudioSoundCheck = 101,
    AudioCrossfade = 102,
    AudioSmtcPublish = 103,
    AudioAmExclusive = 104,
    AudioAmExclusiveResample = 105,
    AudioGlobalHotkeys = 106,
    AudioLocalBitPerfect = 107,

    AppearanceReduceMotion = 203,
    AppearanceCustomBgGradient = 204,
    PlaybackProxy = 205,

    PerfPageCache = 301,
    UpdateProxy = 703,
    PerfAggressiveMemTrim = 302,
    PerfDropGuard = 320,
    PerfDegradeGlass = 321,
    PerfDegradeLyricsBlur = 322,
    PerfDegradeHomeMotion = 323,
    PerfMemGuard = 330,
    PerfMemAggressiveTrim = 331,
    PerfMemDisableHomeMotion = 332,
    PerfMemDisableLyricsMotion = 333,

    LyricsLimitUnfocusedFps = 401,
    LyricsImmersive = 402,
    LyricsFreeBlur = 403,
    LyricsLatinByWord = 404,
    LyricsAutoEmphasis = 405,
    LyricsFrontierWave = 406,
    LyricsEndHoldGlow = 407,
    LyricsBlurDownsample = 408,
    LyricsCjkShear = 409,
    LyricsLatinFloat = 410,
    LyricsHideTradTrans = 411,
    LyricsItalic = 412,
    LyricsDesktopOverlay = 413,
    LyricsDesktopLocked = 414,
    LyricsDesktopAboveTaskbar = 415,
    LyricsDesktopFloat = 416,
    LyricsDesktopGlow = 417,
    LyricsDesktopMultiVocal = 418,
    LyricsDesktopTranslation = 419,
    LyricsDesktopOutline = 420,
    LyricsAudioQualityBadge = 421,
    LyricsHiResIconGold = 422,
    LyricsQualityShowIcon = 423,
    LyricsQualityShowBorder = 424,

    VisualLiveEqIcon = 501,
    VisualMotionArtwork = 502,

    SpatialHrtf = 601,

    UpdaterAutoCheck = 701,
    UpdaterAutoDownload = 702,

    BackendNetEaseScrobble = 801,
    BackendBiliPreferDolby = 802,
    BackendBiliSyncHistory = 803,

    CompanionGateway = 901,
}

impl AppUi {
    // ========================================================================
    // Settings Page (Authentic Dark iPadOS 26 Inset-Grouped UI + Live Liquid Glass Chrome)
    // ========================================================================
    pub(in crate::app_ui) fn draw_ipad_section_header(
        r: &mut D2DRenderer,
        cx: f32,
        y: f32,
        cw: f32,
        title: &str,
    ) -> f32 {
        let tr = RectF::new(cx + 18.0, y, cw - 36.0, 20.0);
        let is_light = Theme::is_light();
        if !is_light {
            r.draw_text(
                title,
                RectF::new(tr.x, tr.y + 1.0, tr.w, tr.h),
                12.5,
                600,
                Color::rgba(0, 0, 0, 0.42),
                TextAlign::Left,
                true,
                false,
            );
        }
        r.draw_text(
            title,
            tr,
            12.5,
            600,
            if is_light {
                Theme::text_secondary()
            } else {
                Color::rgba(255, 255, 255, 0.72)
            },
            TextAlign::Left,
            true,
            false,
        );
        y + 27.0
    }

    pub(in crate::app_ui) fn draw_ipad_section_footer(
        r: &mut D2DRenderer,
        cx: f32,
        y: f32,
        cw: f32,
        text: &str,
        box_h: f32,
    ) -> f32 {
        let tr = RectF::new(cx + 18.0, y + 6.0, cw - 36.0, box_h);
        let is_light = Theme::is_light();
        if !is_light {
            r.draw_text(
                text,
                RectF::new(tr.x, tr.y + 1.0, tr.w, tr.h),
                11.8,
                400,
                Color::rgba(0, 0, 0, 0.38),
                TextAlign::Left,
                false,
                true,
            );
        }
        r.draw_text(
            text,
            tr,
            11.8,
            400,
            if is_light {
                Theme::text_muted()
            } else {
                Color::rgba(255, 255, 255, 0.64)
            },
            TextAlign::Left,
            false,
            true,
        );
        y + 6.0 + box_h + 14.0
    }

    pub(in crate::app_ui) fn draw_ipad_card_box(r: &mut D2DRenderer, rect: RectF, single_row: bool) {
        let rad = if single_row { 18.0 } else { 16.0 };
        if Theme::is_light() && r.surface_style() != UiSurfaceStyle::FrostedGlass {
            r.draw_light_ambient_shadow(rect, rad, 0.0, 0.0, 0.72);
        }
        r.fill_rounded_rect(rect, rad, Theme::card_surface());
        r.stroke_rounded_rect(rect, rad, Theme::card_border(), 1.0);
    }

    pub(in crate::app_ui) fn draw_ipad_divider(r: &mut D2DRenderer, cx: f32, cw: f32, div_y: f32) {
        r.draw_line(
            cx + 18.0,
            div_y,
            cx + cw,
            div_y,
            Theme::ink(0.085),
            1.0,
        );
    }

    #[inline]
    pub(in crate::app_ui) fn settings_top_guard_y(&self) -> f32 {
        if self.route == PageRoute::Settings {
            self.settings_nav.top_guard_bottom()
        } else {
            TOP_BAR_GUARD_H
        }
    }

    pub(in crate::app_ui) fn draw_ipad_pill_btn(
        &mut self,
        r: &mut D2DRenderer,
        rect: RectF,
        label: &str,
        accent_opt: Option<Color>,
        destructive: bool,
        action: Option<UiAction>,
    ) {
        let hov = action.is_some()
            && self.mouse_pos.1 >= self.settings_top_guard_y()
            && rect.contains(self.mouse_pos.0, self.mouse_pos.1);
        let pill_key = fnv1a_hover_key("ipad_pill", label)
            ^ (((rect.x.round() as i32 as u64) & 0xFFFF) << 16)
            ^ (((rect.y + self.scroll_y).round() as i32 as u64) & 0xFFFF);
        let hov_t = self.eval_hover_alpha(pill_key, hov);
        let pressed = hov && self.mouse_down;
        let (bg, fg, weight) = if let Some(acc) = accent_opt {
            let a = if pressed {
                0.76
            } else {
                0.86 + 0.12 * hov_t
            };
            // WCAG 2.1 AA luminance-aware foreground (>= 4.5:1 on bright accents like Teal #14B8A6 / Green #1ED760)
            let fg_col = if acc.relative_luminance() > 0.34 {
                Theme::HERO_PLAY_FG
            } else {
                Color::rgb(255, 255, 255)
            };
            (acc.with_alpha(a), fg_col, 600)
        } else if destructive {
            let a = if pressed {
                0.26
            } else {
                0.12 + 0.08 * hov_t
            };
            if Theme::is_light() {
                (Color::rgba(255, 59, 48, a), Color::rgb(215, 0, 21), 500)
            } else {
                (Color::rgba(255, 69, 58, a + 0.01), Color::rgb(255, 92, 82), 500)
            }
        } else {
            let bg_col = if Theme::is_light() {
                if pressed {
                    Color::rgba(118, 118, 128, 0.24)
                } else {
                    Theme::control_fill().lerp(Theme::control_fill_hover(), hov_t)
                }
            } else {
                let a = if pressed {
                    0.20
                } else {
                    0.09 + 0.06 * hov_t
                };
                Color::rgba(255, 255, 255, a)
            };
            (
                bg_col,
                if action.is_some() {
                    Theme::text_primary()
                } else {
                    Theme::text_muted()
                },
                if hov_t > 0.5 { 600 } else { 500 },
            )
        };
        if self.settings_window_view && !self.glass_off() && !destructive {
            r.draw_liquid_glass_button(
                rect, rect.h.min(24.0) * 0.5,
                accent_opt.map(GlassBtnVariant::Tinted).unwrap_or(GlassBtnVariant::Regular),
                hov, pressed, self.mouse_pos, false,
            );
        } else {
            r.fill_rounded_rect(rect, 8.5, bg);
        }
        r.draw_text(
            label,
            rect.inset(4.0, 0.0),
            12.0,
            weight,
            fg,
            TextAlign::Center,
            true,
            false,
        );
        if let Some(act) = action {
            self.hit_regions.push(HitRegion { rect, action: act });
        }
    }

    pub(in crate::app_ui) fn draw_ipad_segmented<const N: usize>(
        &mut self,
        r: &mut D2DRenderer,
        rect: RectF,
        items: [(&str, bool, UiAction); N],
        font_size: f32,
        mono: bool,
    ) {
        let with_icons = items.map(|(lbl, sel, act)| (None, lbl, sel, act));
        self.draw_ipad_segmented_icons(r, rect, with_icons, font_size, mono);
    }

    /// Unified Reference Image 1 full-capsule pill segmented control with sliding active thumb,
    /// zero vertical dividers, smooth hover tint, and optional per-segment `SfIcon` glyphs.
    pub(in crate::app_ui) fn draw_ipad_segmented_icons<const N: usize>(
        &mut self,
        r: &mut D2DRenderer,
        rect: RectF,
        items: [(Option<SfIcon>, &str, bool, UiAction); N],
        font_size: f32,
        mono: bool,
    ) {
        use std::collections::hash_map::DefaultHasher;
        use std::hash::{Hash, Hasher};

        let is_light = Theme::is_light();
        // Guarantee comfortable 34..38 DIP capsule hit height (Apple HIG segmented control touch/click target)
        let norm_h = rect.h.max(34.0);
        let rect = RectF::new(rect.x, rect.center_y() - norm_h * 0.5, rect.w, norm_h);
        let outer_rad = rect.h * 0.5;
        let track_fill = if is_light {
            Color::rgba(238, 242, 247, 0.92)
        } else {
            Color::rgba(255, 255, 255, 0.08)
        };
        let track_border = if is_light {
            Color::rgba(148, 163, 184, 0.28)
        } else {
            Color::rgba(255, 255, 255, 0.12)
        };
        r.fill_rounded_rect(rect, outer_rad, track_fill);
        r.stroke_rounded_rect(rect, outer_rad, track_border, 1.0);

        if N == 0 {
            return;
        }

        let pad = 3.0f32;
        let seg_w = ((rect.w - pad * 2.0) / (N as f32)).max(12.0);
        let seg_h = (rect.h - pad * 2.0).max(16.0);
        let pill_rad = seg_h * 0.5;

        let mut sel_idx: Option<usize> = None;
        let mut ctrl_hasher = DefaultHasher::new();
        N.hash(&mut ctrl_hasher);
        std::mem::discriminant(&items[0].3).hash(&mut ctrl_hasher);
        for (i, &(ic, lbl, sel, _)) in items.iter().enumerate() {
            lbl.hash(&mut ctrl_hasher);
            ic.is_some().hash(&mut ctrl_hasher);
            if sel {
                sel_idx = Some(i);
            }
        }
        let seg_ctrl_key = ctrl_hasher.finish();

        // Pass 1: Evaluate hover state & paint soft pill hover tint on inactive segments
        let mut hov_alphas = [0.0f32; N];
        let top_guard = self.settings_top_guard_y();
        for i in 0..N {
            let sr = RectF::new(
                rect.x + pad + (i as f32) * seg_w,
                rect.y + pad,
                seg_w,
                seg_h,
            );
            let sel = sel_idx == Some(i);
            let hov = self.mouse_pos.1 >= top_guard
                && sr.contains(self.mouse_pos.0, self.mouse_pos.1);
            let seg_key = seg_ctrl_key.rotate_left((i as u32) * 5 + 3) ^ ((i as u64) + 1);
            let hov_t = self.eval_hover_alpha(seg_key, !sel && hov);
            hov_alphas[i] = hov_t;
            if !sel && hov_t > 0.005 {
                let hover_fill = if is_light {
                    Color::rgba(15, 23, 42, 0.055 * hov_t)
                } else {
                    Color::rgba(255, 255, 255, 0.065 * hov_t)
                };
                r.fill_rounded_rect(sr, pill_rad, hover_fill);
            }
        }

        // Pass 2: Sliding full-capsule active thumb (exponential spring, instant under reduce_motion)
        if let Some(idx) = sel_idx {
            let target = idx as f32;
            let entry = self.seg_slide_anims.entry(seg_ctrl_key).or_insert(target);
            let anim_pos = if self.settings.reduce_motion {
                *entry = target;
                target
            } else if (*entry - target).abs() < 0.004 {
                *entry = target;
                target
            } else {
                let k = (1.0 - (-22.0 * self.frame_dt).exp()).clamp(0.08, 1.0);
                *entry += (target - *entry) * k;
                if (*entry - target).abs() < 0.004 {
                    *entry = target;
                } else {
                    self.has_settling_toggle = true;
                }
                *entry
            };
            let clamped_pos = anim_pos.clamp(0.0, (N.saturating_sub(1)) as f32);
            let thumb = RectF::new(
                rect.x + pad + clamped_pos * seg_w,
                rect.y + pad,
                seg_w,
                seg_h,
            );
            if is_light {
                if self.surface_style() != UiSurfaceStyle::FrostedGlass {
                    r.fill_rounded_rect(
                        RectF::new(thumb.x, thumb.y + 1.2, thumb.w, thumb.h),
                        pill_rad,
                        Color::rgba(15, 23, 42, 0.055),
                    );
                    r.fill_rounded_rect(
                        RectF::new(thumb.x, thumb.y + 0.5, thumb.w, thumb.h),
                        pill_rad,
                        Color::rgba(15, 23, 42, 0.03),
                    );
                }
                r.fill_rounded_rect(thumb, pill_rad, Color::rgb(255, 255, 255));
                r.stroke_rounded_rect(thumb, pill_rad, Color::rgba(15, 23, 42, 0.06), 1.0);
            } else {
                r.fill_rounded_rect(thumb, pill_rad, Color::rgba(255, 255, 255, 0.18));
                r.stroke_rounded_rect(thumb, pill_rad, Color::rgba(255, 255, 255, 0.22), 1.0);
            }
        } else {
            self.seg_slide_anims.remove(&seg_ctrl_key);
        }

        // Pass 3: Crisp segment icons + labels + hit regions
        let active_fg = if is_light {
            Color::rgb(15, 23, 42)
        } else {
            Color::rgb(255, 255, 255)
        };
        let inactive_fg = if is_light {
            Color::rgb(82, 96, 116)
        } else {
            Color::rgba(255, 255, 255, 0.68)
        };

        for (i, (icon_opt, lbl, sel, act)) in items.into_iter().enumerate() {
            let sr = RectF::new(
                rect.x + pad + (i as f32) * seg_w,
                rect.y + pad,
                seg_w,
                seg_h,
            );
            let hov_t = hov_alphas[i];
            let fg = if sel {
                active_fg
            } else {
                inactive_fg.lerp(active_fg, hov_t)
            };
            let weight = if sel { 600 } else { 500 };

            if let Some(icon) = icon_opt {
                let translated = i18n::translate_ui_text(lbl);
                let text_w = r.measure_single_line_text_width(&translated, font_size, weight);
                let icon_sz = (font_size + 1.8).clamp(12.5, 15.0);
                let gap = 5.5f32;
                let cluster_w = icon_sz + gap + text_w;
                if cluster_w + 10.0 <= sr.w {
                    let start_x = sr.center_x() - cluster_w * 0.5;
                    r.draw_icon(
                        icon,
                        RectF::new(start_x, sr.center_y() - icon_sz * 0.5, icon_sz, icon_sz),
                        fg,
                    );
                    let tx = start_x + icon_sz + gap;
                    let tw = (sr.right() - 4.0 - tx).max(12.0);
                    if mono {
                        r.draw_mono_text(
                            lbl,
                            RectF::new(tx, sr.y, tw, sr.h),
                            font_size,
                            weight,
                            fg,
                            TextAlign::Left,
                            true,
                        );
                    } else {
                        r.draw_text(
                            lbl,
                            RectF::new(tx, sr.y, tw, sr.h),
                            font_size,
                            weight,
                            fg,
                            TextAlign::Left,
                            true,
                            false,
                        );
                    }
                } else if mono {
                    r.draw_mono_text(
                        lbl,
                        sr.inset(3.0, 0.0),
                        font_size,
                        weight,
                        fg,
                        TextAlign::Center,
                        true,
                    );
                } else {
                    r.draw_text(
                        lbl,
                        sr.inset(4.0, 0.0),
                        font_size,
                        weight,
                        fg,
                        TextAlign::Center,
                        true,
                        false,
                    );
                }
            } else if mono {
                r.draw_mono_text(
                    lbl,
                    sr.inset(3.0, 0.0),
                    font_size,
                    weight,
                    fg,
                    TextAlign::Center,
                    true,
                );
            } else {
                r.draw_text(
                    lbl,
                    sr.inset(4.0, 0.0),
                    font_size,
                    weight,
                    fg,
                    TextAlign::Center,
                    true,
                    false,
                );
            }

            self.hit_regions.push(HitRegion {
                rect: sr,
                action: act,
            });
        }
    }

    pub(in crate::app_ui) fn draw_ipad_slider(
        &mut self,
        r: &mut D2DRenderer,
        bar: RectF,
        hit: RectF,
        norm: f32,
        is_dragging: bool,
        action: UiAction,
    ) {
        self.draw_ipad_slider_tinted(
            r,
            bar,
            hit,
            norm,
            is_dragging,
            Color::rgb(10, 132, 255),
            action,
        );
    }

    pub(in crate::app_ui) fn draw_ipad_slider_tinted(
        &mut self,
        r: &mut D2DRenderer,
        bar: RectF,
        hit: RectF,
        norm: f32,
        is_dragging: bool,
        fill_color: Color,
        action: UiAction,
    ) {
        let n = norm.clamp(0.0, 1.0);
        let hov = is_dragging
            || (self.mouse_pos.1 >= self.settings_top_guard_y()
                && hit.contains(self.mouse_pos.0, self.mouse_pos.1));
        let sld_key = fnv1a_hover_key("ipad_sld", "knob")
            ^ (((bar.x.round() as i32 as u64) & 0xFFFF) << 16)
            ^ (((bar.y + self.scroll_y).round() as i32 as u64) & 0xFFFF);
        let hov_t = self.eval_hover_alpha(sld_key, hov);
        let is_light = Theme::is_light();
        r.fill_rounded_rect(
            bar,
            bar.h * 0.5,
            if is_light {
                Color::rgba(118, 118, 128, 0.20)
            } else {
                Color::rgba(255, 255, 255, 0.16)
            },
        );
        if n > 0.004 {
            r.fill_rounded_rect(
                RectF::new(bar.x, bar.y, (bar.w * n).max(bar.h), bar.h),
                bar.h * 0.5,
                fill_color,
            );
        }
        let cx = bar.x + bar.w * n;
        let cy = bar.center_y();
        let rad = 8.0 + 1.2 * hov_t;
        if r.surface_style() != UiSurfaceStyle::FrostedGlass {
            r.fill_circle(
                cx,
                cy + 1.2,
                rad + 0.8,
                Color::rgba(0, 0, 0, if is_light { 0.08 } else { 0.34 }),
            );
        }
        r.fill_circle(cx, cy, rad, Color::rgb(255, 255, 255));
        if is_light {
            r.stroke_rounded_rect(
                RectF::new(cx - rad, cy - rad, rad * 2.0, rad * 2.0),
                rad,
                Color::rgba(0, 0, 0, 0.12),
                0.75,
            );
        }
        self.hit_regions.push(HitRegion { rect: hit, action });
    }

    pub(in crate::app_ui) const FROSTED_GLASS_OPACITY_ROW_H: f32 = 62.0;

    /// Standalone Appearance slider row for user-adjustable FrostedGlass opacity (`15%..=95%`),
    /// composable into both the Appearance card and secondary Appearance sub-pages.
    pub(in crate::app_ui) fn draw_frosted_glass_opacity_slider_row(
        &mut self,
        r: &mut D2DRenderer,
        cx: f32,
        py: f32,
        cw: f32,
    ) -> f32 {
        let cur_op = clamp_frosted_glass_opacity(self.settings.frosted_glass_opacity);
        let muted_56 = if Theme::is_light() {
            Theme::text_secondary()
        } else {
            Color::rgba(255, 255, 255, 0.56)
        };
        r.draw_text(
            "毛玻璃不透明度",
            RectF::new(cx + 18.0, py + 9.0, 220.0, 22.0),
            14.0,
            400,
            Theme::text_primary(),
            TextAlign::Left,
            true,
            false,
        );
        r.draw_mono_text(
            &format!("{:.0}%", cur_op * 100.0),
            RectF::new(cx + cw - 92.0, py + 9.0, 74.0, 22.0),
            12.8,
            500,
            muted_56,
            TextAlign::Right,
            true,
        );
        let span = (d2d_renderer::MAX_FROSTED_GLASS_OPACITY
            - d2d_renderer::MIN_FROSTED_GLASS_OPACITY)
            .max(0.01);
        let norm = ((cur_op - d2d_renderer::MIN_FROSTED_GLASS_OPACITY) / span).clamp(0.0, 1.0);
        let op_bar = RectF::new(cx + 22.0, py + 41.0, (cw - 44.0).max(120.0), 4.0);
        let op_hit = RectF::new(op_bar.x - 6.0, py + 28.0, op_bar.w + 12.0, 30.0);
        self.draw_ipad_slider(
            r,
            op_bar,
            op_hit,
            norm,
            matches!(self.active_drag, Some(ActiveDrag::FrostedGlassOpacity(_))),
            UiAction::ScrubFrostedGlassOpacity(op_bar),
        );
        py + Self::FROSTED_GLASS_OPACITY_ROW_H
    }

    pub(in crate::app_ui) const FROSTED_GLASS_RESOLUTION_ROW_H: f32 = 62.0;

    /// Standalone Appearance slider row for user-adjustable FrostedGlass backdrop resolution
    /// (`25%..=100%`, 5% step, default `50%`), aligned with [`Self::draw_frosted_glass_opacity_slider_row`].
    pub(in crate::app_ui) fn draw_frosted_glass_resolution_slider_row(
        &mut self,
        r: &mut D2DRenderer,
        cx: f32,
        py: f32,
        cw: f32,
    ) -> f32 {
        let cur_res = clamp_frosted_glass_resolution(self.settings.frosted_glass_resolution);
        let muted_56 = if Theme::is_light() {
            Theme::text_secondary()
        } else {
            Color::rgba(255, 255, 255, 0.56)
        };
        r.draw_text(
            "毛玻璃分辨率",
            RectF::new(cx + 18.0, py + 9.0, 220.0, 22.0),
            14.0,
            400,
            Theme::text_primary(),
            TextAlign::Left,
            true,
            false,
        );
        let inc_r = RectF::new(cx + cw - 18.0 - 26.0, py + 7.0, 26.0, 22.0);
        let val_r = RectF::new(inc_r.x - 48.0, py + 7.0, 44.0, 22.0);
        let dec_r = RectF::new(val_r.x - 30.0, py + 7.0, 26.0, 22.0);
        let step_down = clamp_frosted_glass_resolution(((cur_res * 20.0).round() - 1.0) / 20.0);
        let step_up = clamp_frosted_glass_resolution(((cur_res * 20.0).round() + 1.0) / 20.0);
        self.draw_ipad_pill_btn(
            r,
            dec_r,
            "-",
            None,
            false,
            Some(UiAction::SetFrostedGlassResolution(step_down)),
        );
        r.draw_mono_text(
            &format!("{:.0}%", cur_res * 100.0),
            val_r,
            12.6,
            500,
            muted_56,
            TextAlign::Center,
            true,
        );
        self.draw_ipad_pill_btn(
            r,
            inc_r,
            "+",
            None,
            false,
            Some(UiAction::SetFrostedGlassResolution(step_up)),
        );
        let span = (d2d_renderer::MAX_FROSTED_GLASS_RESOLUTION
            - d2d_renderer::MIN_FROSTED_GLASS_RESOLUTION)
            .max(0.01);
        let norm = ((cur_res - d2d_renderer::MIN_FROSTED_GLASS_RESOLUTION) / span).clamp(0.0, 1.0);
        let res_bar = RectF::new(cx + 22.0, py + 41.0, (cw - 44.0).max(120.0), 4.0);
        let res_hit = RectF::new(res_bar.x - 6.0, py + 30.0, res_bar.w + 12.0, 28.0);
        self.draw_ipad_slider(
            r,
            res_bar,
            res_hit,
            norm,
            matches!(
                self.active_drag,
                Some(ActiveDrag::FrostedGlassResolution(_))
            ),
            UiAction::ScrubFrostedGlassResolution(res_bar),
        );
        py + Self::FROSTED_GLASS_RESOLUTION_ROW_H
    }

    pub(in crate::app_ui) const FROSTED_GLASS_BORDER_ROW_H: f32 = 52.0;

    /// Draws the 2×2 single-layer `FrostedGlass` perimeter border tone switches inside `外观 -> 表面材质`:
    /// - `深色模式描边`: `黑色` / `浅色`
    /// - `浅色模式描边`: `深色` / `浅色`
    pub(in crate::app_ui) fn draw_frosted_glass_border_tone_rows(
        &mut self,
        r: &mut D2DRenderer,
        cx: f32,
        mut py: f32,
        cw: f32,
    ) -> f32 {
        let seg_w = 156.0f32.min((cw - 196.0).max(116.0));
        let seg_x = cx + cw - 18.0 - seg_w;

        r.draw_text(
            "深色模式描边",
            RectF::new(cx + 18.0, py, (seg_x - cx - 28.0).max(80.0), Self::FROSTED_GLASS_BORDER_ROW_H),
            14.2,
            400,
            Theme::text_primary(),
            TextAlign::Left,
            true,
            false,
        );
        self.draw_ipad_segmented(
            r,
            RectF::new(seg_x, py + 10.0, seg_w, 32.0),
            [
                (
                    "黑色",
                    !self.settings.frosted_glass_border_light_in_dark,
                    UiAction::SetFrostedGlassBorderLightInDark(false),
                ),
                (
                    "浅色",
                    self.settings.frosted_glass_border_light_in_dark,
                    UiAction::SetFrostedGlassBorderLightInDark(true),
                ),
            ],
            12.8,
            false,
        );
        py += Self::FROSTED_GLASS_BORDER_ROW_H;
        Self::draw_ipad_divider(r, cx, cw, py);

        r.draw_text(
            "浅色模式描边",
            RectF::new(cx + 18.0, py, (seg_x - cx - 28.0).max(80.0), Self::FROSTED_GLASS_BORDER_ROW_H),
            14.2,
            400,
            Theme::text_primary(),
            TextAlign::Left,
            true,
            false,
        );
        self.draw_ipad_segmented(
            r,
            RectF::new(seg_x, py + 10.0, seg_w, 32.0),
            [
                (
                    "深色",
                    !self.settings.frosted_glass_border_light_in_light,
                    UiAction::SetFrostedGlassBorderLightInLight(false),
                ),
                (
                    "浅色",
                    self.settings.frosted_glass_border_light_in_light,
                    UiAction::SetFrostedGlassBorderLightInLight(true),
                ),
            ],
            12.8,
            false,
        );
        py + Self::FROSTED_GLASS_BORDER_ROW_H
    }

    pub(in crate::app_ui) fn draw_ipad_toggle_row(
        &mut self,
        r: &mut D2DRenderer,
        rect: RectF,
        toggle_id: SettingsToggleId,
        title: &str,
        subtitle: &str,
        is_on: bool,
        action: UiAction,
    ) {
        let anim_key = toggle_id as u64;
        #[cfg(test)]
        assert!(
            self.seen_toggle_ids_this_frame.insert(anim_key),
            "Duplicate SettingsToggleId::{toggle_id:?} (key={anim_key}) drawn twice in one frame! \
             Sharing a toggle anim key causes switches to fight/oscillate and burn CPU."
        );
        let is_light = Theme::is_light();
        let hov = self.mouse_pos.1 >= self.settings_top_guard_y()
            && rect.contains(self.mouse_pos.0, self.mouse_pos.1);
        if hov {
            r.fill_rounded_rect(
                RectF::new(rect.x + 6.0, rect.y + 3.0, rect.w - 12.0, rect.h - 6.0),
                10.0,
                Theme::row_hover(),
            );
        }

        let text_x = rect.x + 18.0;
        let text_w = (rect.w - 92.0).max(80.0);
        if subtitle.is_empty() {
            r.draw_text(
                title,
                RectF::new(text_x, rect.y, text_w, rect.h),
                14.5,
                400,
                Theme::text_primary(),
                TextAlign::Left,
                true,
                false,
            );
        } else {
            r.draw_text(
                title,
                RectF::new(text_x, rect.y + 7.0, text_w, 20.0),
                14.2,
                500,
                Theme::text_primary(),
                TextAlign::Left,
                true,
                false,
            );
            r.draw_text(
                subtitle,
                RectF::new(text_x, rect.y + 27.0, text_w, 18.0),
                11.6,
                400,
                if is_light {
                    Theme::text_secondary()
                } else {
                    Color::rgba(255, 255, 255, 0.46)
                },
                TextAlign::Left,
                true,
                false,
            );
        }

        // Smooth animated iOS 48x28 green pill switch (`#34C759`), 0 idle CPU once settled!
        let tgt = if is_on { 1.0f32 } else { 0.0f32 };
        let entry = self.toggle_slide_anims.entry(anim_key).or_insert(tgt);
        let pos = if self.settings.reduce_motion {
            *entry = tgt;
            tgt
        } else if (*entry - tgt).abs() < 0.004 {
            *entry = tgt;
            tgt
        } else {
            let k = (1.0 - (-22.0 * self.frame_dt).exp()).clamp(0.08, 1.0);
            *entry += (tgt - *entry) * k;
            if (*entry - tgt).abs() < 0.004 {
                *entry = tgt;
            } else {
                self.has_settling_toggle = true;
            }
            *entry
        };

        let sw = RectF::new(rect.right() - 18.0 - 48.0, rect.center_y() - 14.0, 48.0, 28.0);
        let off_col = if is_light {
            if hov {
                Color::rgba(120, 120, 128, 0.32)
            } else {
                Color::rgba(120, 120, 128, 0.22)
            }
        } else if hov {
            Color::rgba(134, 134, 142, 0.44)
        } else {
            Color::rgba(120, 120, 128, 0.36)
        };
        let on_col = Color::rgb(52, 199, 89);
        let track_col = off_col.lerp(on_col, pos);
        if self.settings_window_view && !self.glass_off() && hov {
            r.draw_liquid_glass_button(sw, 14.0, GlassBtnVariant::Tinted(track_col), hov, self.mouse_down, self.mouse_pos, false);
        } else {
            r.fill_rounded_rect(sw, 14.0, track_col);
        }

        let knob_x = sw.x + 14.0 + pos * (sw.w - 28.0);
        let knob_y = sw.center_y();
        if r.surface_style() != UiSurfaceStyle::FrostedGlass {
            r.fill_circle(
                knob_x,
                knob_y + 1.0,
                11.8,
                Color::rgba(0, 0, 0, if is_light { 0.07 } else { 0.24 }),
            );
        }
        r.fill_circle(knob_x, knob_y, 11.5, Color::rgb(255, 255, 255));

        self.hit_regions.push(HitRegion { rect, action });
    }

    pub(in crate::app_ui) fn draw_ipad_action_link_row(
        &mut self,
        r: &mut D2DRenderer,
        rect: RectF,
        title: &str,
        right_detail: &str,
        link_color: Color,
        show_chevron: bool,
        action: Option<UiAction>,
    ) {
        let is_light = Theme::is_light();
        let hov = action.is_some()
            && self.mouse_pos.1 >= self.settings_top_guard_y()
            && rect.contains(self.mouse_pos.0, self.mouse_pos.1);
        if hov {
            r.fill_rounded_rect(
                RectF::new(rect.x + 6.0, rect.y + 3.0, rect.w - 12.0, rect.h - 6.0),
                10.0,
                Theme::row_hover(),
            );
        }
        let right_pad = if show_chevron { 38.0 } else { 18.0 };
        let detail_w = if right_detail.is_empty() {
            0.0
        } else {
            (rect.w * 0.48).min(300.0)
        };
        r.draw_text(
            title,
            RectF::new(
                rect.x + 18.0,
                rect.y,
                (rect.w - 36.0 - detail_w - if show_chevron { 18.0 } else { 0.0 }).max(100.0),
                rect.h,
            ),
            14.5,
            400,
            if action.is_some() {
                link_color
            } else {
                Theme::ink(0.42)
            },
            TextAlign::Left,
            true,
            false,
        );
        if !right_detail.is_empty() {
            r.draw_text(
                right_detail,
                RectF::new(
                    rect.right() - right_pad - detail_w,
                    rect.y,
                    detail_w,
                    rect.h,
                ),
                13.0,
                400,
                if is_light {
                    Theme::text_secondary()
                } else {
                    Color::rgba(255, 255, 255, 0.46)
                },
                TextAlign::Right,
                true,
                false,
            );
        }
        if show_chevron {
            r.draw_icon(
                SfIcon::ChevronRight,
                RectF::new(rect.right() - 28.0, rect.center_y() - 6.5, 13.0, 13.0),
                Theme::ink(0.34),
            );
        }
        if let Some(act) = action {
            self.hit_regions.push(HitRegion { rect, action: act });
        }
    }

    pub(in crate::app_ui) fn draw_ipad_value_row(
        &mut self,
        r: &mut D2DRenderer,
        rect: RectF,
        title: &str,
        value: &str,
        chevron: Option<SfIcon>,
        action: Option<UiAction>,
    ) {
        let is_light = Theme::is_light();
        let hov = action.is_some()
            && self.mouse_pos.1 >= self.settings_top_guard_y()
            && rect.contains(self.mouse_pos.0, self.mouse_pos.1);
        if hov {
            r.fill_rounded_rect(
                RectF::new(rect.x + 6.0, rect.y + 3.0, rect.w - 12.0, rect.h - 6.0),
                10.0,
                Theme::row_hover(),
            );
        }
        let has_chev = chevron.is_some();
        let right_edge = rect.right() - if has_chev { 36.0 } else { 18.0 };
        let title_w = 188.0f32.min(rect.w * 0.44);
        r.draw_text(
            title,
            RectF::new(rect.x + 18.0, rect.y, title_w, rect.h),
            14.5,
            400,
            Theme::text_primary(),
            TextAlign::Left,
            true,
            false,
        );
        if !value.is_empty() {
            let val_x = rect.x + 18.0 + title_w + 8.0;
            let val_w = (right_edge - val_x).max(60.0);
            r.draw_text(
                value,
                RectF::new(val_x, rect.y, val_w, rect.h),
                13.2,
                400,
                if is_light {
                    Theme::text_secondary()
                } else {
                    Color::rgba(255, 255, 255, 0.50)
                },
                TextAlign::Right,
                true,
                false,
            );
        }
        if let Some(ic) = chevron {
            r.draw_icon(
                ic,
                RectF::new(rect.right() - 28.0, rect.center_y() - 6.5, 13.0, 13.0),
                if hov {
                    Theme::ink(0.65)
                } else {
                    Theme::ink(0.34)
                },
            );
        }
        if let Some(act) = action {
            self.hit_regions.push(HitRegion { rect, action: act });
        }
    }

    /// Formats the Settings Row 2 (`音频输出设备`) display value, respecting `follow_system_default_output`.
    pub fn output_device_row_display_value(&self) -> String {
        let sys_default = self.devices.iter().find(|d| d.is_default);
        if self.settings.follow_system_default_output {
            if let Some(d) = sys_default {
                format!("跟随系统默认 ({})", d.name)
            } else {
                "跟随系统默认".to_string()
            }
        } else {
            let pref_id = self.settings.preferred_output_device_id.trim();
            let active_dev = if !pref_id.is_empty() {
                self.devices.iter().find(|d| d.id == pref_id)
            } else {
                None
            }
            .or(sys_default);
            if let Some(d) = active_dev {
                format!(
                    "{} ({:.1}kHz/{}bit)",
                    d.name,
                    d.sample_rate as f32 / 1000.0,
                    d.bit_depth
                )
            } else {
                "系统默认输出设备".to_string()
            }
        }
    }

    pub(in crate::app_ui) fn draw_local_nas_and_lyrics_settings_section(
        &mut self,
        r: &mut D2DRenderer,
        cx: f32,
        y: f32,
        start_y: f32,
        cw: f32,
        view_h: f32,
    ) -> f32 {
        if self.settings_scroll_to_local_nas {
            self.settings_scroll_to_local_nas = false;
            self.settings_nav
                .open_subpage_instant(settings_nav::SettingsSectionId::Sources);
            self.scroll_target_y = (y - start_y - 10.0).max(0.0);
        }
        let be_accent = PlaybackBackend::Local.accent_color();
        let editor_open = self.nas_editor.open;
        let has_test_msg = editor_open && self.nas_editor.test_result.is_some();
        let editor_h = if editor_open {
            if has_test_msg { 258.0f32 } else { 236.0f32 }
        } else {
            0.0f32
        };
        let src_count = self.settings.local_sources.len();
        let lyr_count = self.settings.lyrics_library_dirs.len();
        let sources_h = if src_count > 0 {
            (src_count as f32) * 50.0 + 4.0
        } else {
            0.0f32
        };
        let lyrics_dirs_h = if lyr_count > 0 {
            (lyr_count as f32) * 50.0 + 4.0
        } else {
            0.0f32
        };
        let card_h = 104.0 + editor_h + sources_h + lyrics_dirs_h;
        let foot_h = 34.0f32;
        let sec_h = 27.0 + card_h + 6.0 + foot_h + 14.0;
        if y + sec_h >= -60.0 && y <= view_h + 60.0 {
            let cy = Self::draw_ipad_section_header(r, cx, y, cw, "本地音乐、NAS 与歌词库");
            let card = RectF::new(cx, cy, cw, card_h);
            Self::draw_ipad_card_box(r, card, false);

            // Row 1: Library scan + watcher + lyrics library summary
            let is_light = Theme::is_light();
            r.draw_text(
                "本地曲库与歌词目录",
                RectF::new(cx + 18.0, cy + 8.0, 180.0, 22.0),
                14.5,
                500,
                Theme::text_primary(),
                TextAlign::Left,
                true,
                false,
            );
            let summary_txt: String = if self.local_scanning {
                "正在扫描本地与 NAS 音乐库...".to_string()
            } else if !self.local_home_summary.is_empty() {
                format!(
                    "{} · 歌词库 {} 份",
                    self.local_home_summary, self.local_lyrics_indexed_count
                )
            } else if src_count == 0 && lyr_count == 0 {
                format!(
                    "尚未添加音乐源（歌词库已索引 {} 份）",
                    self.local_lyrics_indexed_count
                )
            } else {
                format!(
                    "已配置 {} 个音乐源 · {} 个歌词库目录（{} 份歌词）",
                    src_count, lyr_count, self.local_lyrics_indexed_count
                )
            };
            r.draw_text(
                &summary_txt,
                RectF::new(cx + 18.0, cy + 31.0, cw - 36.0, 20.0),
                12.2,
                400,
                if self.local_scanning {
                    Theme::signal_amber()
                } else if src_count > 0 || self.local_lyrics_indexed_count > 0 {
                    Theme::signal_green()
                } else if is_light {
                    Theme::text_secondary()
                } else {
                    Color::rgba(255, 255, 255, 0.52)
                },
                TextAlign::Left,
                true,
                false,
            );
            Self::draw_ipad_divider(r, cx, cw, cy + 56.0);

            // Row 2: Action pills
            let mut lx = cx + 18.0;
            for (lbl, bw, acc, act) in [
                ("添加本地文件夹", 112.0f32, Some(be_accent), UiAction::PickLocalFolder),
                ("添加歌词库目录", 112.0, None, UiAction::PickLyricsLibraryDir),
                ("打开音频文件", 100.0, None, UiAction::PickLocalAudioFiles),
                (
                    "添加网络源",
                    92.0,
                    if editor_open { Some(be_accent) } else { None },
                    UiAction::ToggleNasEditor,
                ),
                ("重新扫描曲库", 100.0, None, UiAction::RescanLocalLibrary),
            ] {
                let br = RectF::new(lx, cy + 67.0, bw, 28.0);
                self.draw_ipad_pill_btn(r, br, lbl, acc, false, Some(act));
                lx += bw + 8.0;
            }

            let mut cur_y = cy + 104.0;

            // Optional Inline NAS Source Editor
            if editor_open {
                Self::draw_ipad_divider(r, cx, cw, cur_y);
                cur_y += 10.0;
                let nas_kinds: [(&str, bool, UiAction); 3] = [
                    (
                        "SMB / 共享",
                        self.nas_editor.kind == LocalSourceKind::SmbShare,
                        UiAction::SetNasEditorKind(LocalSourceKind::SmbShare),
                    ),
                    (
                        "WebDAV",
                        self.nas_editor.kind == LocalSourceKind::WebDav,
                        UiAction::SetNasEditorKind(LocalSourceKind::WebDav),
                    ),
                    (
                        "Subsonic / Navidrome",
                        self.nas_editor.kind == LocalSourceKind::Subsonic,
                        UiAction::SetNasEditorKind(LocalSourceKind::Subsonic),
                    ),
                ];
                self.draw_ipad_segmented(
                    r,
                    RectF::new(cx + 18.0, cur_y, cw - 36.0, 32.0),
                    nas_kinds,
                    12.0,
                    false,
                );
                cur_y += 42.0;

                let path_ph = match self.nas_editor.kind {
                    LocalSourceKind::SmbShare | LocalSourceKind::LocalFolder => {
                        "路径或共享地址，例如 \\\\192.168.1.10\\music 或 Z:\\Music"
                    }
                    LocalSourceKind::WebDav => {
                        "WebDAV 服务器地址，例如 https://nas.local:5006/music"
                    }
                    LocalSourceKind::Subsonic => {
                        "Subsonic / Navidrome 地址，例如 http://192.168.1.10:4533"
                    }
                };
                let fields_spec: [(u8, &str, String, bool); 3] = [
                    (0, path_ph, self.nas_editor.path_or_url.clone(), false),
                    (
                        1,
                        "用户名（可选，点击输入或按 Ctrl+V 粘贴）",
                        self.nas_editor.username.clone(),
                        false,
                    ),
                    (
                        2,
                        "密码（可选，点击输入或按 Ctrl+V 粘贴）",
                        self.nas_editor.password.clone(),
                        true,
                    ),
                ];
                for (f_idx, placeholder, val, is_secret) in fields_spec {
                    let fr = RectF::new(cx + 18.0, cur_y, cw - 36.0, 34.0);
                    self.nas_editor.field_rects[f_idx as usize] = fr;
                    let focused = self.nas_editor.focused_field == Some(f_idx);
                    let hov = self.mouse_pos.1 >= self.settings_top_guard_y()
                        && fr.contains(self.mouse_pos.0, self.mouse_pos.1);
                    r.fill_rounded_rect(
                        fr,
                        9.0,
                        if is_light {
                            if hov || focused {
                                Color::rgb(255, 255, 255)
                            } else {
                                Color::rgb(245, 245, 247)
                            }
                        } else if hov || focused {
                            Color::rgb(22, 22, 26)
                        } else {
                            Color::rgb(16, 16, 18)
                        },
                    );
                    r.stroke_rounded_rect(
                        fr,
                        9.0,
                        if focused {
                            be_accent
                        } else if hov {
                            Theme::ink(0.24)
                        } else {
                            Theme::ink(0.11)
                        },
                        if focused || hov { 1.3 } else { 1.0 },
                    );
                    let shown = if val.is_empty() {
                        placeholder.to_string()
                    } else if is_secret {
                        let dots: String = "•".repeat(val.chars().count().min(32));
                        if focused {
                            format!("{dots}|")
                        } else {
                            dots
                        }
                    } else if focused {
                        format!("{val}|")
                    } else {
                        val.clone()
                    };
                    r.draw_mono_text(
                        &shown,
                        fr.inset(12.0, 0.0),
                        12.0,
                        if val.is_empty() { 400 } else { 500 },
                        if !val.is_empty() {
                            Theme::text_primary()
                        } else if focused || hov {
                            Theme::text_secondary()
                        } else if is_light {
                            Theme::text_muted()
                        } else {
                            Color::rgba(255, 255, 255, 0.44)
                        },
                        TextAlign::Left,
                        true,
                    );
                    self.hit_regions.push(HitRegion {
                        rect: fr,
                        action: UiAction::FocusNasField(f_idx),
                    });
                    cur_y += 42.0;
                }

                // Action buttons for inline NAS form
                let test_lbl = if self.nas_editor.testing {
                    "测试中..."
                } else {
                    "测试连接"
                };
                let mut fx = cx + 18.0;
                for (lbl, bw, acc, act) in [
                    (test_lbl, 86.0f32, None, UiAction::TestNasConnection),
                    ("保存并扫描", 98.0, Some(be_accent), UiAction::SaveNasSource),
                    ("取消", 62.0, None, UiAction::ToggleNasEditor),
                ] {
                    let br = RectF::new(fx, cur_y + 2.0, bw, 28.0);
                    self.draw_ipad_pill_btn(r, br, lbl, acc, false, Some(act));
                    fx += bw + 8.0;
                }
                cur_y += 38.0;
                if let Some((ok, ref msg)) = self.nas_editor.test_result {
                    r.draw_text(
                        msg,
                        RectF::new(cx + 18.0, cur_y, cw - 36.0, 18.0),
                        11.8,
                        500,
                        if ok {
                            Theme::signal_green()
                        } else {
                            Theme::accent()
                        },
                        TextAlign::Left,
                        true,
                        false,
                    );
                    cur_y += 22.0;
                }
                cur_y += 20.0;
            }

            // Configured Local / NAS sources list
            if src_count > 0 {
                let sources_snap = self.settings.local_sources.clone();
                let badge_fg = if is_light {
                    Color::rgb(13, 122, 111)
                } else {
                    be_accent
                };
                for src in sources_snap {
                    Self::draw_ipad_divider(r, cx, cw, cur_y);
                    let badge = src.kind.label();
                    let badge_w = (badge.chars().count() as f32 * 9.5 + 18.0).clamp(56.0, 112.0);
                    let badge_r = RectF::new(cx + 18.0, cur_y + 15.0, badge_w, 20.0);
                    r.fill_rounded_rect(
                        badge_r,
                        6.0,
                        be_accent.with_alpha(if is_light { 0.14 } else { 0.20 }),
                    );
                    r.stroke_rounded_rect(
                        badge_r,
                        6.0,
                        be_accent.with_alpha(if is_light { 0.36 } else { 0.45 }),
                        1.0,
                    );
                    r.draw_text(
                        badge,
                        badge_r,
                        10.6,
                        600,
                        badge_fg,
                        TextAlign::Center,
                        true,
                        false,
                    );

                    let text_x = badge_r.right() + 10.0;
                    let del_w = 56.0f32;
                    let text_w = (cx + cw - 18.0 - del_w - 10.0 - text_x).max(100.0);
                    r.draw_text(
                        &src.name,
                        RectF::new(text_x, cur_y + 6.0, text_w, 20.0),
                        13.5,
                        500,
                        Theme::text_primary(),
                        TextAlign::Left,
                        true,
                        false,
                    );
                    r.draw_text(
                        &src.path_or_url,
                        RectF::new(text_x, cur_y + 26.0, text_w, 18.0),
                        11.4,
                        400,
                        if is_light {
                            Theme::text_secondary()
                        } else {
                            Color::rgba(255, 255, 255, 0.48)
                        },
                        TextAlign::Left,
                        true,
                        false,
                    );
                    let del_r = RectF::new(cx + cw - 18.0 - del_w, cur_y + 11.0, del_w, 28.0);
                    self.draw_ipad_pill_btn(
                        r,
                        del_r,
                        "删除",
                        None,
                        true,
                        Some(UiAction::RemoveLocalSource(src.id)),
                    );
                    cur_y += 50.0;
                }
            }

            // Configured Lyrics Library Directories list
            if lyr_count > 0 {
                let lyr_snap = self.settings.lyrics_library_dirs.clone();
                for dir in lyr_snap {
                    Self::draw_ipad_divider(r, cx, cw, cur_y);
                    let badge_r = RectF::new(cx + 18.0, cur_y + 15.0, 62.0, 20.0);
                    r.fill_rounded_rect(
                        badge_r,
                        6.0,
                        Color::rgba(10, 132, 255, if is_light { 0.12 } else { 0.20 }),
                    );
                    r.stroke_rounded_rect(
                        badge_r,
                        6.0,
                        Color::rgba(10, 132, 255, if is_light { 0.34 } else { 0.45 }),
                        1.0,
                    );
                    r.draw_text(
                        "歌词库",
                        badge_r,
                        10.6,
                        600,
                        if is_light {
                            Color::rgb(0, 113, 227)
                        } else {
                            Color::rgb(64, 156, 255)
                        },
                        TextAlign::Center,
                        true,
                        false,
                    );
                    let leaf = std::path::Path::new(&dir)
                        .file_name()
                        .and_then(|n| n.to_str())
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or(&dir)
                        .to_string();
                    let text_x = badge_r.right() + 10.0;
                    let del_w = 56.0f32;
                    let text_w = (cx + cw - 18.0 - del_w - 10.0 - text_x).max(100.0);
                    r.draw_text(
                        &leaf,
                        RectF::new(text_x, cur_y + 6.0, text_w, 20.0),
                        13.5,
                        500,
                        Theme::text_primary(),
                        TextAlign::Left,
                        true,
                        false,
                    );
                    r.draw_text(
                        &dir,
                        RectF::new(text_x, cur_y + 26.0, text_w, 18.0),
                        11.4,
                        400,
                        if is_light {
                            Theme::text_secondary()
                        } else {
                            Color::rgba(255, 255, 255, 0.48)
                        },
                        TextAlign::Left,
                        true,
                        false,
                    );
                    let del_r = RectF::new(cx + cw - 18.0 - del_w, cur_y + 11.0, del_w, 28.0);
                    self.draw_ipad_pill_btn(
                        r,
                        del_r,
                        "删除",
                        None,
                        true,
                        Some(UiAction::RemoveLyricsLibraryDir(dir)),
                    );
                    cur_y += 50.0;
                }
            }

            Self::draw_ipad_section_footer(
                r,
                cx,
                cy + card_h,
                cw,
                "支持本机硬盘、SMB/UNC、WebDAV、Subsonic 与独立歌词库目录，自动读取内嵌/GBK/TTML 歌词。",
                foot_h,
            );
        }
        y + sec_h
    }
}
