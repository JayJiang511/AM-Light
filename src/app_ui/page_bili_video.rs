//! Bilibili Video + Real-Time Danmaku Stage overlay (`page_bili_video.rs`).
//!
//! Renders an audio-clock-synchronized Bilibili DASH video frame via Direct2D, layered with
//! real-time outlined scrolling/top/bottom Danmaku (`bili_danmaku::DanmakuScheduler`), auto-hiding
//! Liquid Glass cinema transport/seek controls, `弹幕` toggle, `评论` modal trigger (`BILI`),
//! `歌词` switch, and borderless fullscreen support.

use super::*;
use crate::bili_danmaku::{DanmakuConfig, DanmakuItem, DanmakuScheduler, PlacedDanmaku};
use crate::bili_video::BiliVideoStatus;

pub(in crate::app_ui) const BILI_VIDEO_TEX_KEY: &str = "__bili_video_stage__";

/// Complete UI & Danmaku state for the Bilibili Video Stage overlay.
pub struct BiliVideoStageState {
    pub open: bool,
    pub danmaku_enabled: bool,
    pub danmaku_config: DanmakuConfig,
    pub danmaku_items: Vec<DanmakuItem>,
    pub danmaku_loading: bool,
    pub danmaku_error: Option<String>,
    pub active_track_id: String,
    pub active_bvid: String,
    pub active_cid: u64,
    pub resolve_epoch: u64,
    pub hud_alpha: f32,
    pub open_t: f32,
    pub stage_rect: RectF,
    pub video_fit_rect: RectF,
    pub last_frame_at: Option<Instant>,
    pub pending_release_tex: bool,
}

impl Default for BiliVideoStageState {
    fn default() -> Self {
        Self {
            open: false,
            danmaku_enabled: true,
            danmaku_config: DanmakuConfig::default(),
            danmaku_items: Vec::new(),
            danmaku_loading: false,
            danmaku_error: None,
            active_track_id: String::new(),
            active_bvid: String::new(),
            active_cid: 0,
            resolve_epoch: 0,
            hud_alpha: 1.0,
            open_t: 0.0,
            stage_rect: RectF::default(),
            video_fit_rect: RectF::default(),
            last_frame_at: None,
            pending_release_tex: false,
        }
    }
}

impl BiliVideoStageState {
    pub fn is_animating(&self, video_playing: bool, reduce_motion: bool) -> bool {
        if !self.open {
            return false;
        }
        if self.open_t < 0.995 && !reduce_motion {
            return true;
        }
        if video_playing {
            return true;
        }
        self.danmaku_loading
    }

    pub fn format_danmaku_count(&self) -> String {
        let n = self.danmaku_items.len();
        if n >= 10_000 {
            format!("{:.1}w 条弹幕", n as f64 / 10_000.0)
        } else {
            format!("{n} 条弹幕")
        }
    }
}

/// Evaluates auto-hiding HUD opacity target for the Bilibili Video Stage (`0.0` or `1.0`).
pub fn eval_bili_video_hud_target(
    win_h: f32,
    mouse_pos: (f32, f32),
    idle_sec: f32,
    is_playing: bool,
    force_visible: bool,
    reduce_motion: bool,
) -> f32 {
    if force_visible || !is_playing || reduce_motion {
        return 1.0;
    }
    let near_chrome = mouse_pos.0 >= 0.0
        && mouse_pos.1 >= 0.0
        && (mouse_pos.1 < 92.0 || mouse_pos.1 > (win_h - 136.0).max(0.0));
    if idle_sec < 3.0 || (near_chrome && idle_sec < 6.0) {
        1.0
    } else {
        0.0
    }
}

fn color_from_rgb24(rgb: u32, opacity: f32) -> Color {
    let r = ((rgb >> 16) & 0xFF) as u8;
    let g = ((rgb >> 8) & 0xFF) as u8;
    let b = (rgb & 0xFF) as u8;
    Color::rgba(r, g, b, opacity.clamp(0.0, 1.0))
}

fn format_mmss_video(sec: f64) -> String {
    let total = if sec.is_finite() && sec > 0.0 {
        sec.floor() as u64
    } else {
        0
    };
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}

impl AppUi {
    /// Returns `true` when the currently playing track originates from Bilibili.
    pub fn is_playing_bilibili_track(&self) -> bool {
        if self.smtc.title.trim().is_empty() {
            return false;
        }
        if self.effective_playing_backend() == PlaybackBackend::Bilibili {
            return true;
        }
        self.smtc
            .adam_id
            .as_deref()
            .is_some_and(|id| id.trim().starts_with("bili:"))
    }

    pub(in crate::app_ui) fn open_bili_video_stage(&mut self) {
        if !self.is_playing_bilibili_track() {
            self.set_banner("当前播放的不是 B 站稿件，无法打开视频画面".to_string(), true);
            return;
        }
        self.context_menu = None;
        self.show_queue_popover = false;
        self.show_more_popover = false;
        if self.minimal_mode {
            self.set_minimal_mode(false);
        }
        if !self.bili_video_stage.open {
            self.bili_video_stage.open_t = if self.settings.reduce_motion { 1.0 } else { 0.0 };
            self.bili_video_stage.last_frame_at = None;
        }
        self.bili_video_stage.open = true;
        self.bili_video_stage.hud_alpha = 1.0;
        self.bili_video_stage.pending_release_tex = false;
        self.last_mouse_move_at = Instant::now();

        let track_id = self.smtc.adam_id.clone().unwrap_or_default();
        if !track_id.is_empty() && track_id != self.bili_video_stage.active_track_id {
            self.dispatch_bili_video_and_danmaku(track_id);
        } else if matches!(
            self.bili_video_engine.status(),
            BiliVideoStatus::Idle | BiliVideoStatus::Unavailable(_)
        ) && !track_id.is_empty()
        {
            self.dispatch_bili_video_and_danmaku(track_id);
        }
    }

    pub(in crate::app_ui) fn close_bili_video_stage(&mut self) {
        if !self.bili_video_stage.open {
            return;
        }
        self.bili_video_stage.open = false;
        self.bili_video_stage.resolve_epoch = self.bili_video_stage.resolve_epoch.wrapping_add(1);
        self.bili_video_stage.active_track_id.clear();
        self.bili_video_stage.pending_release_tex = true;
        self.bili_video_engine.stop();
        self.sync_fullscreen_eligibility();
    }

    pub(in crate::app_ui) fn toggle_bili_video_stage(&mut self) {
        if self.bili_video_stage.open {
            self.close_bili_video_stage();
        } else {
            self.open_bili_video_stage();
        }
    }

    pub(in crate::app_ui) fn retry_bili_video_stage(&mut self) {
        if !self.bili_video_stage.open {
            return;
        }
        let track_id = self.smtc.adam_id.clone().unwrap_or_default();
        if !track_id.is_empty() {
            self.bili_video_stage.active_track_id.clear();
            self.dispatch_bili_video_and_danmaku(track_id);
        }
    }

    pub(in crate::app_ui) fn dispatch_bili_video_and_danmaku(&mut self, track_id: String) {
        self.bili_video_stage.resolve_epoch = self.bili_video_stage.resolve_epoch.wrapping_add(1);
        let epoch = self.bili_video_stage.resolve_epoch;
        self.bili_video_stage.active_track_id = track_id.clone();
        self.bili_video_stage.danmaku_items.clear();
        self.bili_video_stage.danmaku_error = None;
        self.bili_video_stage.danmaku_loading = true;

        if let Ok((bvid, cid_opt)) = bilibili_api::parse_bili_track_id_bvid_cid(&track_id) {
            self.bili_video_stage.active_bvid = bvid;
            self.bili_video_stage.active_cid = cid_opt.unwrap_or(0);
        }

        // Offscreen / unit-test instances never touch the network.
        if self.wake_hwnd == 0 {
            self.bili_video_stage.danmaku_loading = false;
            return;
        }

        self.bili_video_engine.mark_resolving();
        let cookie = non_empty_opt(&self.settings.bili_cookie);
        let cdn_pref = self.settings.bili_cdn_pref;
        let tx = self.tx.clone();
        let hwnd = self.wake_hwnd;
        let track_id_clone = track_id.clone();

        self.rt.spawn(async move {
            let meta_res = bilibili_api::resolve_video_and_danmaku_meta(
                &track_id_clone,
                None,
                cookie.as_deref(),
                cdn_pref,
            )
            .await;
            let cid_for_dm = meta_res.as_ref().ok().map(|m| m.cid).filter(|&c| c > 0);
            let _ = tx.send(AsyncMsg::BiliVideoMetaLoaded {
                epoch,
                track_id: track_id_clone,
                res: meta_res,
            });
            Self::post_ui_wake(hwnd);

            if let Some(cid) = cid_for_dm {
                let dm_res =
                    crate::bili_danmaku::fetch_danmaku_for_cid(cid, cookie.as_deref()).await;
                let _ = tx.send(AsyncMsg::BiliDanmakuLoaded {
                    epoch,
                    cid,
                    res: dm_res,
                });
                Self::post_ui_wake(hwnd);
            }
        });
    }

    /// Keeps the Bilibili video decoder strictly synchronized with the master audio clock and
    /// automatically switches or shuts down when the underlying playing track changes.
    pub(in crate::app_ui) fn sync_bili_video_stage_track_and_clock(&mut self, seeked: bool) {
        if !self.bili_video_stage.open {
            return;
        }
        if !self.is_playing_bilibili_track() {
            self.close_bili_video_stage();
            return;
        }
        let cur_tid = self.smtc.adam_id.clone().unwrap_or_default();
        if !cur_tid.is_empty() && cur_tid != self.bili_video_stage.active_track_id {
            self.dispatch_bili_video_and_danmaku(cur_tid);
        }
        let is_playing = self.smtc.status == "Playing" && !self.playback_loading;
        self.bili_video_engine
            .sync_audio_clock(self.smtc.position_sec, is_playing, seeked);
    }

    /// Renders a sleek glass `视频` toggle pill directly to the left of the Lyrics view's
    /// bottom-right 4-icon cluster (`lyrics_br_pill_rect`) when playing a Bilibili track.
    pub(in crate::app_ui) fn draw_bili_video_lyrics_pill(
        &mut self,
        r: &mut D2DRenderer,
        win_rect: RectF,
        corner_alpha: f32,
        glass_off: bool,
    ) {
        if !self.is_playing_bilibili_track() || corner_alpha <= 0.02 {
            return;
        }
        let br_pill = crate::lyrics_view::lyrics_br_pill_rect(win_rect);
        let pill_w = 72.0f32;
        let pill_h = br_pill.h;
        let pill = RectF::new(br_pill.x - pill_w - 10.0, br_pill.y, pill_w, pill_h);
        let (mx, my) = self.mouse_pos;
        let hov = pill.contains(mx, my);
        let active = self.bili_video_stage.open;

        let pushed = if corner_alpha < 0.995 {
            r.push_opacity_layer(pill.inset(-10.0, -10.0), corner_alpha)
        } else {
            false
        };

        let tint = if active {
            Color::rgba(251, 114, 153, 0.36)
        } else if hov {
            Color::rgba(40, 44, 54, 0.34)
        } else {
            Color::rgba(22, 24, 30, 0.22)
        };
        r.draw_liquid_glass_ex(
            pill,
            pill_h * 0.5,
            14.0,
            tint,
            Theme::GLASS_RIM_LIGHT,
            1.0,
            0.24,
            0.0,
            glass_off,
        );
        let icon_r = RectF::new(pill.x + 12.0, pill.center_y() - 6.5, 13.0, 13.0);
        let fg = if active || hov {
            Color::rgb(255, 255, 255)
        } else {
            Color::rgba(255, 255, 255, 0.84)
        };
        r.draw_icon(SfIcon::Play, icon_r, fg);
        r.draw_text(
            "视频",
            RectF::new(icon_r.right() + 3.0, pill.y, pill.right() - icon_r.right() - 10.0, pill.h),
            12.8,
            600,
            fg,
            TextAlign::Center,
            true,
            false,
        );
        if pushed {
            r.pop_layer();
        }
        if corner_alpha > 0.20 {
            self.hit_regions.push(HitRegion {
                rect: pill,
                action: UiAction::ToggleBiliVideoStage,
            });
        }
    }

    /// Renders the full-window Bilibili Video + Real-Time Danmaku Stage overlay.
    pub(in crate::app_ui) fn draw_bili_video_stage(&mut self, r: &mut D2DRenderer, win_rect: RectF) {
        if !self.bili_video_stage.open {
            if self.bili_video_stage.pending_release_tex {
                r.release_video_frame_texture(BILI_VIDEO_TEX_KEY);
                self.bili_video_stage.pending_release_tex = false;
            }
            return;
        }
        self.sync_bili_video_stage_track_and_clock(false);

        let now = Instant::now();
        let dt = self
            .bili_video_stage
            .last_frame_at
            .map_or(0.016, |t| now.duration_since(t).as_secs_f32())
            .clamp(0.0, 0.05);
        self.bili_video_stage.last_frame_at = Some(now);
        let reduce_motion = self.settings.reduce_motion;
        let is_playing = self.smtc.status == "Playing" && !self.playback_loading;
        let idle_sec = self.last_mouse_move_at.elapsed().as_secs_f32();
        let force_hud = self.mouse_down
            || self.comments_modal.open
            || matches!(
                self.bili_video_engine.status(),
                BiliVideoStatus::Resolving
                    | BiliVideoStatus::Buffering { .. }
                    | BiliVideoStatus::Unavailable(_)
            );
        let hud_target = eval_bili_video_hud_target(
            win_rect.h,
            self.mouse_pos,
            idle_sec,
            is_playing,
            force_hud,
            reduce_motion,
        );
        if reduce_motion {
            self.bili_video_stage.open_t = 1.0;
            self.bili_video_stage.hud_alpha = hud_target;
        } else {
            self.bili_video_stage.open_t = (self.bili_video_stage.open_t + dt / 0.22).min(1.0);
            let k = 1.0 - (-10.0 * dt).exp();
            self.bili_video_stage.hud_alpha +=
                (hud_target - self.bili_video_stage.hud_alpha) * k;
            if (self.bili_video_stage.hud_alpha - hud_target).abs() < 0.01 {
                self.bili_video_stage.hud_alpha = hud_target;
            }
        }

        self.bili_video_stage.stage_rect = win_rect;
        let glass_off = self.glass_off();
        let (mx, my) = self.mouse_pos;
        let mouse_down = self.mouse_down;
        let hud_a = self.bili_video_stage.hud_alpha.clamp(0.0, 1.0);

        // Deep cinema canvas backdrop
        r.fill_rect(win_rect, Color::rgb(6, 7, 10));
        r.fill_radial_glow(
            win_rect.center_x(),
            win_rect.center_y(),
            win_rect.w * 0.56,
            win_rect.h * 0.52,
            Color::rgba(251, 114, 153, 0.08),
            Color::rgba(0, 0, 0, 0.0),
        );

        // Swallow background clicks behind video stage chrome
        self.hit_regions.push(HitRegion {
            rect: win_rect,
            action: UiAction::SwallowClick,
        });

        let video_bounds = if self.is_window_fullscreen {
            win_rect
        } else {
            RectF::new(
                win_rect.x + 24.0,
                win_rect.y + 68.0,
                (win_rect.w - 48.0).max(240.0),
                (win_rect.h - 168.0).max(160.0),
            )
        };
        let corner_r = if self.is_window_fullscreen { 0.0 } else { 14.0 };

        // Compute default 16:9 letterboxed stage rect (replaced by exact decoded frame aspect if ready)
        let default_fit = {
            let scale = (video_bounds.w / 16.0).min(video_bounds.h / 9.0);
            let fw = 16.0 * scale;
            let fh = 9.0 * scale;
            RectF::new(
                video_bounds.x + (video_bounds.w - fw) * 0.5,
                video_bounds.y + (video_bounds.h - fh) * 0.5,
                fw,
                fh,
            )
        };

        let status = self.bili_video_engine.status();
        let frame_opt = self.bili_video_engine.latest_frame();
        let mut fit_rect = default_fit;

        if let Some(ref frame) = frame_opt {
            if let Some(drawn_rect) = r.draw_bgra_video_frame(
                BILI_VIDEO_TEX_KEY,
                frame.width,
                frame.height,
                frame.frame_seq,
                &frame.bgra,
                video_bounds,
                corner_r,
                1.0,
            ) {
                fit_rect = drawn_rect;
                if corner_r > 0.5 {
                    r.stroke_rounded_rect(
                        fit_rect,
                        corner_r,
                        Color::rgba(255, 255, 255, 0.12),
                        1.0,
                    );
                }
            }
        } else {
            // Artwork backdrop + crisp loading/unavailable state card
            r.fill_rounded_rect(fit_rect, corner_r.max(12.0), Color::rgb(14, 16, 22));
            if let Some(ref art_u) = self.smtc.artwork_url.clone() {
                self.request_artwork_sized(r, art_u, true, 720);
                let _ = r.draw_rounded_artwork(art_u, true, fit_rect, corner_r.max(12.0), 0.28);
            }
            r.fill_rounded_rect(fit_rect, corner_r.max(12.0), Color::rgba(8, 10, 14, 0.52));
            r.stroke_rounded_rect(
                fit_rect,
                corner_r.max(12.0),
                Color::rgba(255, 255, 255, 0.12),
                1.0,
            );
            self.draw_bili_video_state_center(r, fit_rect, &status, glass_off);
        }

        self.bili_video_stage.video_fit_rect = fit_rect;

        // Real-time Direct2D Danmaku Overlay (strictly clipped inside the letterboxed video rect)
        if self.bili_video_stage.danmaku_enabled && !self.bili_video_stage.danmaku_items.is_empty()
        {
            let mut cfg = self.bili_video_stage.danmaku_config;
            cfg.enabled = true;
            let scheduler = DanmakuScheduler::new(cfg);
            let placed = scheduler.layout_frame(
                &self.bili_video_stage.danmaku_items,
                self.smtc.position_sec,
                fit_rect,
                reduce_motion,
                |txt, fs| r.measure_single_line_text_width(txt, fs, 600),
            );
            if !placed.is_empty() {
                r.push_clip(fit_rect);
                draw_placed_danmaku_list(r, &placed);
                r.pop_clip();
            }
        }

        // Clicking on video surface toggles Play/Pause cleanly
        self.hit_regions.push(HitRegion {
            rect: fit_rect,
            action: UiAction::TogglePlayPause,
        });

        // Auto-hiding Top Cinema Chrome Bar + Bottom Glass Transport HUD
        if hud_a > 0.02 {
            self.draw_bili_video_top_bar(r, win_rect, &status, hud_a, mx, my, mouse_down, glass_off);
            self.draw_bili_video_bottom_hud(
                r, win_rect, hud_a, is_playing, mx, my, mouse_down, glass_off,
            );
        }
    }

    fn draw_bili_video_state_center(
        &mut self,
        r: &mut D2DRenderer,
        fit_rect: RectF,
        status: &BiliVideoStatus,
        glass_off: bool,
    ) {
        let cx = fit_rect.center_x();
        let cy = fit_rect.center_y();
        match status {
            BiliVideoStatus::Resolving | BiliVideoStatus::Idle => {
                r.draw_loading_spinner(cx, cy - 26.0, 14.0, self.spinner_phase, Color::rgb(251, 114, 153));
                r.draw_text(
                    "正在解析 B 站 H.264 视频流与弹幕…",
                    RectF::new(fit_rect.x + 24.0, cy + 4.0, fit_rect.w - 48.0, 26.0),
                    15.0,
                    600,
                    Color::rgb(245, 245, 247),
                    TextAlign::Center,
                    true,
                    false,
                );
                r.draw_text(
                    "音频将继续不间断播放",
                    RectF::new(fit_rect.x + 24.0, cy + 32.0, fit_rect.w - 48.0, 20.0),
                    12.8,
                    400,
                    Color::rgba(235, 235, 245, 0.65),
                    TextAlign::Center,
                    true,
                    false,
                );
            }
            BiliVideoStatus::Buffering { progress, label } => {
                r.draw_loading_spinner(cx, cy - 34.0, 14.0, self.spinner_phase, Color::rgb(251, 114, 153));
                r.draw_text(
                    label,
                    RectF::new(fit_rect.x + 24.0, cy - 4.0, fit_rect.w - 48.0, 26.0),
                    15.0,
                    600,
                    Color::rgb(245, 245, 247),
                    TextAlign::Center,
                    true,
                    false,
                );
                let bar_w = 240.0f32.min(fit_rect.w - 80.0).max(120.0);
                let bar = RectF::new(cx - bar_w * 0.5, cy + 32.0, bar_w, 5.0);
                r.fill_rounded_rect(bar, 2.5, Color::rgba(255, 255, 255, 0.16));
                if let Some(p) = progress {
                    let fw = (bar.w * p.clamp(0.04, 1.0)).max(6.0);
                    r.fill_rounded_rect(
                        RectF::new(bar.x, bar.y, fw, bar.h),
                        2.5,
                        Color::rgb(251, 114, 153),
                    );
                }
            }
            BiliVideoStatus::Unavailable(msg) => {
                let card = RectF::new(cx - 210.0, cy - 78.0, 420.0, 156.0);
                r.draw_liquid_glass_ex(
                    card,
                    16.0,
                    20.0,
                    Color::rgba(24, 26, 34, 0.86),
                    Color::rgba(255, 255, 255, 0.16),
                    1.0,
                    0.5,
                    0.0,
                    glass_off,
                );
                r.draw_text(
                    "视频画面暂不可用",
                    RectF::new(card.x + 20.0, card.y + 20.0, card.w - 40.0, 26.0),
                    16.5,
                    700,
                    Color::rgb(245, 245, 247),
                    TextAlign::Center,
                    true,
                    false,
                );
                r.draw_text(
                    msg,
                    RectF::new(card.x + 24.0, card.y + 52.0, card.w - 48.0, 38.0),
                    13.0,
                    400,
                    Color::rgba(235, 235, 245, 0.72),
                    TextAlign::Center,
                    false,
                    true,
                );
                let retry_r = RectF::new(cx - 102.0, card.bottom() - 46.0, 94.0, 32.0);
                let back_r = RectF::new(cx + 8.0, card.bottom() - 46.0, 94.0, 32.0);
                r.fill_rounded_rect(retry_r, 16.0, Color::rgb(251, 114, 153));
                r.draw_text(
                    "重试加载",
                    retry_r,
                    13.0,
                    600,
                    Color::rgb(255, 255, 255),
                    TextAlign::Center,
                    true,
                    false,
                );
                r.fill_rounded_rect(back_r, 16.0, Color::rgba(255, 255, 255, 0.12));
                r.draw_text(
                    "返回歌词",
                    back_r,
                    13.0,
                    600,
                    Color::rgb(245, 245, 247),
                    TextAlign::Center,
                    true,
                    false,
                );
                self.hit_regions.push(HitRegion {
                    rect: retry_r,
                    action: UiAction::RetryBiliVideoStage,
                });
                self.hit_regions.push(HitRegion {
                    rect: back_r,
                    action: UiAction::SwitchBiliVideoToLyrics,
                });
            }
            BiliVideoStatus::Playing { .. } => {}
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_bili_video_top_bar(
        &mut self,
        r: &mut D2DRenderer,
        win_rect: RectF,
        status: &BiliVideoStatus,
        hud_a: f32,
        mx: f32,
        my: f32,
        mouse_down: bool,
        glass_off: bool,
    ) {
        let top_h = 62.0f32;
        let top_rect = RectF::new(win_rect.x, win_rect.y, win_rect.w, top_h);
        r.fill_linear_gradient_rect(
            top_rect,
            0.0,
            top_rect.x,
            top_rect.y,
            top_rect.x,
            top_rect.bottom(),
            Color::rgba(4, 5, 8, 0.78 * hud_a),
            Color::rgba(4, 5, 8, 0.0),
        );

        let pushed = hud_a < 0.995 && r.push_opacity_layer(top_rect, hud_a);

        // Back pill (`< 返回`)
        let back_r = RectF::new(win_rect.x + 22.0, win_rect.y + 16.0, 82.0, 32.0);
        let back_hov = back_r.contains(mx, my);
        r.draw_liquid_glass_button(
            back_r,
            16.0,
            GlassBtnVariant::Regular,
            back_hov,
            mouse_down && back_hov,
            self.mouse_pos,
            glass_off,
        );
        r.draw_icon(
            SfIcon::ChevronLeft,
            RectF::new(back_r.x + 11.0, back_r.center_y() - 6.5, 13.0, 13.0),
            Color::rgb(245, 245, 247),
        );
        r.draw_text(
            "返回",
            RectF::new(back_r.x + 24.0, back_r.y, back_r.w - 30.0, back_r.h),
            13.2,
            600,
            Color::rgb(245, 245, 247),
            TextAlign::Center,
            true,
            false,
        );
        self.hit_regions.push(HitRegion {
            rect: back_r,
            action: UiAction::CloseBiliVideoStage,
        });

        // Right-side quality badge + danmaku count badge + window controls
        let mut right_cursor = win_rect.right() - 20.0;
        if !self.is_window_fullscreen {
            let btn_sz = 30.0f32;
            let gap = 6.0f32;
            for (icon, action) in [
                (SfIcon::WinClose, UiAction::WindowClose),
                (
                    if self.is_window_maximized {
                        SfIcon::WinRestore
                    } else {
                        SfIcon::WinMaximize
                    },
                    UiAction::WindowToggleMaximize,
                ),
                (SfIcon::WinMinimize, UiAction::WindowMinimize),
            ] {
                let br = RectF::new(right_cursor - btn_sz, win_rect.y + 17.0, btn_sz, btn_sz);
                let hov = br.contains(mx, my);
                if hov {
                    r.fill_circle(
                        br.center_x(),
                        br.center_y(),
                        btn_sz * 0.5,
                        if matches!(action, UiAction::WindowClose) {
                            Color::rgba(232, 17, 35, 0.86)
                        } else {
                            Color::rgba(255, 255, 255, 0.16)
                        },
                    );
                }
                r.draw_icon(icon, br.inset(9.0, 9.0), Color::rgb(245, 245, 247));
                self.hit_regions.push(HitRegion { rect: br, action });
                right_cursor = br.x - gap;
            }
            right_cursor -= 8.0;
        }

        // Danmaku count chip
        let dm_txt = if self.bili_video_stage.danmaku_loading {
            "弹幕加载中…".to_string()
        } else {
            self.bili_video_stage.format_danmaku_count()
        };
        let dm_w = (r.measure_single_line_text_width(&dm_txt, 11.8, 600) + 20.0).clamp(76.0, 130.0);
        let dm_r = RectF::new(right_cursor - dm_w, win_rect.y + 19.0, dm_w, 26.0);
        r.fill_rounded_rect(dm_r, 13.0, Color::rgba(255, 255, 255, 0.10));
        r.stroke_rounded_rect(dm_r, 13.0, Color::rgba(255, 255, 255, 0.16), 0.8);
        r.draw_text(
            &dm_txt,
            dm_r,
            11.8,
            600,
            Color::rgba(245, 245, 247, 0.90),
            TextAlign::Center,
            true,
            false,
        );
        right_cursor = dm_r.x - 8.0;

        // Resolution / codec pill
        if let BiliVideoStatus::Playing { height, codecs, .. } = status {
            if *height > 0 {
                let codec_tag = if codecs.to_ascii_lowercase().starts_with("avc") {
                    "H.264"
                } else if !codecs.is_empty() {
                    codecs.split('.').next().unwrap_or("DASH")
                } else {
                    "DASH"
                };
                let q_txt = format!("{height}P · {codec_tag}");
                let q_w =
                    (r.measure_single_line_text_width(&q_txt, 11.6, 600) + 20.0).clamp(74.0, 128.0);
                let q_r = RectF::new(right_cursor - q_w, win_rect.y + 19.0, q_w, 26.0);
                r.fill_rounded_rect(q_r, 13.0, Color::rgba(251, 114, 153, 0.24));
                r.stroke_rounded_rect(q_r, 13.0, Color::rgba(251, 114, 153, 0.52), 0.8);
                r.draw_text(
                    &q_txt,
                    q_r,
                    11.6,
                    600,
                    Color::rgb(255, 224, 234),
                    TextAlign::Center,
                    true,
                    false,
                );
                right_cursor = q_r.x - 10.0;
            }
        }

        // Track title + UP artist metadata
        let meta_x = back_r.right() + 14.0;
        let meta_w = (right_cursor - meta_x - 10.0).max(120.0);
        r.draw_text(
            &self.smtc.title,
            RectF::new(meta_x, win_rect.y + 12.0, meta_w, 22.0),
            15.0,
            700,
            Color::rgb(248, 248, 250),
            TextAlign::Left,
            true,
            false,
        );
        let sub = if self.bili_video_stage.active_bvid.is_empty() {
            self.smtc.artist.clone()
        } else {
            format!("UP: {} · {}", self.smtc.artist, self.bili_video_stage.active_bvid)
        };
        r.draw_text(
            &sub,
            RectF::new(meta_x, win_rect.y + 34.0, meta_w, 18.0),
            12.0,
            450,
            Color::rgba(235, 235, 245, 0.68),
            TextAlign::Left,
            true,
            false,
        );

        if pushed {
            r.pop_layer();
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_bili_video_bottom_hud(
        &mut self,
        r: &mut D2DRenderer,
        win_rect: RectF,
        hud_a: f32,
        is_playing: bool,
        mx: f32,
        my: f32,
        mouse_down: bool,
        glass_off: bool,
    ) {
        let hud_w = (win_rect.w - 48.0).clamp(540.0, 960.0);
        let hud_h = 76.0f32;
        let hud = RectF::new(
            win_rect.center_x() - hud_w * 0.5,
            win_rect.bottom() - hud_h - 18.0,
            hud_w,
            hud_h,
        );
        let pushed = hud_a < 0.995 && r.push_opacity_layer(hud.inset(-12.0, -12.0), hud_a);

        r.draw_liquid_glass_ex(
            hud,
            22.0,
            24.0,
            Color::rgba(18, 20, 28, 0.72),
            Color::rgba(255, 255, 255, 0.18),
            1.0,
            0.55,
            0.0,
            glass_off,
        );
        self.hit_regions.push(HitRegion {
            rect: hud,
            action: UiAction::SwallowClick,
        });

        // Row 1: Scrubbable seek progress bar + mono timecode
        let pos_txt = format_mmss_video(self.smtc.position_sec);
        let dur_txt = format_mmss_video(self.smtc.duration_sec);
        let time_y = hud.y + 10.0;
        r.draw_mono_text(
            &pos_txt,
            RectF::new(hud.x + 18.0, time_y, 52.0, 16.0),
            11.5,
            500,
            Color::rgba(245, 245, 247, 0.85),
            TextAlign::Left,
            true,
        );
        r.draw_mono_text(
            &dur_txt,
            RectF::new(hud.right() - 70.0, time_y, 52.0, 16.0),
            11.5,
            500,
            Color::rgba(235, 235, 245, 0.62),
            TextAlign::Right,
            true,
        );
        let pb = RectF::new(hud.x + 76.0, time_y + 6.0, (hud.w - 152.0).max(120.0), 4.5);
        r.fill_rounded_rect(pb, 2.25, Color::rgba(255, 255, 255, 0.18));
        if self.smtc.duration_sec > 0.5 {
            let frac = (self.smtc.position_sec / self.smtc.duration_sec).clamp(0.0, 1.0) as f32;
            let fill_w = (pb.w * frac).max(0.0);
            if fill_w > 0.5 {
                r.fill_rounded_rect(
                    RectF::new(pb.x, pb.y, fill_w, pb.h),
                    2.25,
                    Color::rgb(251, 114, 153),
                );
            }
            let knob_x = pb.x + fill_w;
            r.fill_circle(knob_x, pb.center_y(), 5.5, Color::rgb(255, 255, 255));
            self.hit_regions.push(HitRegion {
                rect: RectF::new(pb.x, pb.y - 8.0, pb.w, 20.0),
                action: UiAction::ScrubMiniPlayerSeek(pb),
            });
        }

        // Row 2: Left Transport (Prev / Play-Pause / Next) & Right Action Pills (弹幕 / 评论 / 歌词 / 全屏)
        let row_cy = hud.y + 50.0;
        let prev_r = RectF::new(hud.x + 18.0, row_cy - 16.0, 32.0, 32.0);
        let play_r = RectF::new(prev_r.right() + 8.0, row_cy - 18.0, 36.0, 36.0);
        let next_r = RectF::new(play_r.right() + 8.0, row_cy - 16.0, 32.0, 32.0);

        for (br, icon, action, primary) in [
            (prev_r, SfIcon::Prev, UiAction::PrevTrack, false),
            (
                play_r,
                if is_playing { SfIcon::Pause } else { SfIcon::Play },
                UiAction::TogglePlayPause,
                true,
            ),
            (next_r, SfIcon::Next, UiAction::NextTrack, false),
        ] {
            let hov = br.contains(mx, my);
            if primary {
                r.fill_circle(
                    br.center_x(),
                    br.center_y(),
                    br.w * 0.5,
                    if hov {
                        Color::rgb(255, 255, 255)
                    } else {
                        Color::rgba(255, 255, 255, 0.92)
                    },
                );
                r.draw_icon(icon, br.inset(9.5, 9.5), Color::rgb(14, 16, 22));
            } else {
                if hov {
                    r.fill_circle(
                        br.center_x(),
                        br.center_y(),
                        br.w * 0.5,
                        Color::rgba(255, 255, 255, 0.14),
                    );
                }
                r.draw_icon(icon, br.inset(7.5, 7.5), Color::rgb(245, 245, 247));
            }
            self.hit_regions.push(HitRegion { rect: br, action });
        }

        // Right cluster (laid out right-to-left)
        let mut rx = hud.right() - 18.0;

        // 1. Fullscreen icon button
        let fs_r = RectF::new(rx - 32.0, row_cy - 16.0, 32.0, 32.0);
        let fs_hov = fs_r.contains(mx, my);
        r.draw_liquid_glass_button(
            fs_r,
            16.0,
            GlassBtnVariant::Regular,
            fs_hov,
            mouse_down && fs_hov,
            self.mouse_pos,
            glass_off,
        );
        r.draw_icon(
            if self.is_window_fullscreen {
                SfIcon::FullscreenExit
            } else {
                SfIcon::FullscreenEnter
            },
            fs_r.inset(7.5, 7.5),
            Color::rgb(245, 245, 247),
        );
        self.hit_regions.push(HitRegion {
            rect: fs_r,
            action: UiAction::ToggleFullscreen,
        });
        rx = fs_r.x - 10.0;

        // 2. 歌词 switch pill
        let lyr_r = RectF::new(rx - 72.0, row_cy - 16.0, 72.0, 32.0);
        let lyr_hov = lyr_r.contains(mx, my);
        r.draw_liquid_glass_button(
            lyr_r,
            16.0,
            GlassBtnVariant::Regular,
            lyr_hov,
            mouse_down && lyr_hov,
            self.mouse_pos,
            glass_off,
        );
        r.draw_icon(
            SfIcon::LyricsBubble,
            RectF::new(lyr_r.x + 11.0, lyr_r.center_y() - 7.0, 14.0, 14.0),
            Color::rgb(245, 245, 247),
        );
        r.draw_text(
            "歌词",
            RectF::new(lyr_r.x + 28.0, lyr_r.y, lyr_r.w - 34.0, lyr_r.h),
            12.8,
            600,
            Color::rgb(245, 245, 247),
            TextAlign::Center,
            true,
            false,
        );
        self.hit_regions.push(HitRegion {
            rect: lyr_r,
            action: UiAction::SwitchBiliVideoToLyrics,
        });
        rx = lyr_r.x - 10.0;

        // 3. 评论 button (opens Comments Modal on BILI!)
        let cmt_r = RectF::new(rx - 76.0, row_cy - 16.0, 76.0, 32.0);
        let cmt_hov = cmt_r.contains(mx, my);
        r.draw_liquid_glass_button(
            cmt_r,
            16.0,
            if self.comments_modal.open {
                GlassBtnVariant::Tinted(Color::rgb(251, 114, 153))
            } else {
                GlassBtnVariant::Regular
            },
            cmt_hov,
            mouse_down && cmt_hov,
            self.mouse_pos,
            glass_off,
        );
        r.draw_icon(
            SfIcon::Comment,
            RectF::new(cmt_r.x + 12.0, cmt_r.center_y() - 7.0, 14.0, 14.0),
            Color::rgb(255, 255, 255),
        );
        r.draw_text(
            "评论",
            RectF::new(cmt_r.x + 29.0, cmt_r.y, cmt_r.w - 36.0, cmt_r.h),
            12.8,
            600,
            Color::rgb(255, 255, 255),
            TextAlign::Center,
            true,
            false,
        );
        self.hit_regions.push(HitRegion {
            rect: cmt_r,
            action: UiAction::OpenCommentsModal,
        });
        rx = cmt_r.x - 10.0;

        // 4. 弹幕 toggle pill
        let dm_on = self.bili_video_stage.danmaku_enabled;
        let dm_lbl = if dm_on { "弹幕 开" } else { "弹幕 关" };
        let dm_r = RectF::new(rx - 86.0, row_cy - 16.0, 86.0, 32.0);
        let dm_hov = dm_r.contains(mx, my);
        r.draw_liquid_glass_button(
            dm_r,
            16.0,
            if dm_on {
                GlassBtnVariant::Tinted(Color::rgb(251, 114, 153))
            } else {
                GlassBtnVariant::Regular
            },
            dm_hov,
            mouse_down && dm_hov,
            self.mouse_pos,
            glass_off,
        );
        r.draw_text(
            dm_lbl,
            dm_r,
            12.8,
            600,
            Color::rgb(255, 255, 255),
            TextAlign::Center,
            true,
            false,
        );
        self.hit_regions.push(HitRegion {
            rect: dm_r,
            action: UiAction::ToggleBiliDanmaku,
        });

        if pushed {
            r.pop_layer();
        }
    }
}

/// Renders all scheduled danmaku entries onto Direct2D with a crisp 4-way dark outline for
/// legibility over both bright and dark video scenes.
fn draw_placed_danmaku_list(r: &mut D2DRenderer, placed: &[PlacedDanmaku]) {
    for dm in placed {
        let base_rect = RectF::new(dm.x, dm.y, dm.width + 8.0, dm.height);
        let stroke_col = Color::rgba(0, 0, 0, (0.86 * dm.opacity).clamp(0.0, 1.0));
        let fill_col = color_from_rgb24(dm.color_rgb, dm.opacity);
        for (ox, oy) in [(-1.2f32, 0.0f32), (1.2, 0.0), (0.0, -1.2), (0.0, 1.2)] {
            r.draw_text(
                &dm.text,
                RectF::new(base_rect.x + ox, base_rect.y + oy, base_rect.w, base_rect.h),
                dm.font_size,
                700,
                stroke_col,
                TextAlign::Left,
                true,
                false,
            );
        }
        r.draw_text(
            &dm.text,
            base_rect,
            dm.font_size,
            700,
            fill_col,
            TextAlign::Left,
            true,
            false,
        );
    }
}
