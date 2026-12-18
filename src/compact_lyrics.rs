use super::*;
use crate::d2d_renderer::{AudioQualityBadgeConfig, AudioQualityTier, QualityIconStyle};

/// Layout shared by the animator's viewport and DirectWrite hit testing.
pub(crate) fn compact_lyrics_column(win: RectF) -> RectF {
    RectF::new(
        win.x + 12.0,
        win.y + 128.0,
        win.w - 24.0,
        (win.h - 322.0).max(120.0),
    )
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedAudioQualityBadge {
    pub tier: AudioQualityTier,
    pub icon_style: Option<QualityIconStyle>,
    pub text: String,
}

fn format_sample_rate_khz(sr_hz: u32) -> Option<String> {
    if sr_hz == 0 {
        return None;
    }
    if sr_hz % 1000 == 0 {
        Some(format!("{} kHz", sr_hz / 1000))
    } else {
        let khz = (sr_hz as f64) / 1000.0;
        let s = format!("{khz:.1}");
        Some(format!("{} kHz", s.trim_end_matches(".0")))
    }
}

fn extract_codec_from_text(raw: &str) -> Option<String> {
    let up = raw.to_ascii_uppercase();
    for (needle, canonical) in [
        ("DOLBY ATMOS", "Dolby Atmos"),
        ("杜比全景声", "Dolby Atmos"),
        ("EC-3", "Dolby Atmos"),
        ("ALAC", "ALAC"),
        ("FLAC", "FLAC"),
        ("DSD", "DSD"),
        ("WAV", "WAV"),
        ("AIFF", "AIFF"),
        ("APE", "APE"),
        ("PCM", "PCM"),
        ("OPUS", "OPUS"),
        ("OGG", "OGG"),
        ("AAC", "AAC"),
        ("MP3", "MP3"),
    ] {
        if up.contains(needle) || raw.contains(needle) {
            return Some(canonical.to_string());
        }
    }
    None
}

fn extract_spec_from_text(raw: &str) -> Option<String> {
    let bytes = raw.as_bytes();
    let lower = raw.to_ascii_lowercase();
    let bit_part = lower.find("-bit").or_else(|| lower.find("bit")).and_then(|pos| {
        let mut start = pos;
        while start > 0 && bytes[start - 1].is_ascii_digit() {
            start -= 1;
        }
        let digits = &raw[start..pos];
        if !digits.is_empty() && digits.len() <= 2 {
            Some(format!("{digits}-bit"))
        } else {
            None
        }
    });
    let sr_part = lower.find("khz").and_then(|pos| {
        let mut end = pos;
        while end > 0 && bytes[end - 1].is_ascii_whitespace() {
            end -= 1;
        }
        let mut start = end;
        while start > 0 && (bytes[start - 1].is_ascii_digit() || bytes[start - 1] == b'.') {
            start -= 1;
        }
        let num = &raw[start..end];
        if !num.is_empty() && num.chars().any(|c| c.is_ascii_digit()) {
            Some(format!("{num} kHz"))
        } else {
            None
        }
    });
    match (bit_part, sr_part) {
        (Some(b), Some(s)) => Some(format!("{b}/{s}")),
        (Some(b), None) => Some(b),
        (None, Some(s)) => Some(s),
        (None, None) => None,
    }
}

fn extract_bitrate_from_text(raw: &str) -> Option<String> {
    let lower = raw.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    if let Some(pos) = lower.find("kbps") {
        let mut end = pos;
        while end > 0 && bytes[end - 1].is_ascii_whitespace() {
            end -= 1;
        }
        let mut start = end;
        while start > 0 && bytes[start - 1].is_ascii_digit() {
            start -= 1;
        }
        let digits = &raw[start..end];
        if !digits.is_empty() {
            return Some(format!("{digits} kbps"));
        }
    }
    // Also support shorthand like "320k" / "192k" (not "kHz")
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_digit() {
            let start = i;
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
            if i < bytes.len()
                && bytes[i] == b'k'
                && !lower[i..].starts_with("khz")
                && !lower[i..].starts_with("kbps")
                && (i + 1 == bytes.len() || !bytes[i + 1].is_ascii_alphabetic())
            {
                let digits = &raw[start..i];
                if let Ok(v) = digits.parse::<u32>() {
                    if (64..=9999).contains(&v) {
                        return Some(format!("{v} kbps"));
                    }
                }
            }
        } else {
            i += 1;
        }
    }
    None
}

/// Resolves the unified lyrics-page audio quality badge from structured `stream_specs` and/or
/// fallback `audio_quality` text according to the user's `AudioQualityBadgeConfig`.
pub fn resolve_audio_quality_badge(
    smtc: &SmtcState,
    cfg: AudioQualityBadgeConfig,
) -> Option<ResolvedAudioQualityBadge> {
    if !cfg.enabled {
        return None;
    }
    let raw_q = smtc
        .audio_quality
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let sp = smtc.stream_specs.as_ref();
    if raw_q.is_none() && sp.is_none() {
        return None;
    }

    let codec = sp
        .and_then(|s| {
            let c = s.codec.trim();
            if !c.is_empty() {
                Some(c.to_ascii_uppercase())
            } else {
                None
            }
        })
        .or_else(|| raw_q.and_then(extract_codec_from_text));

    let spec = sp
        .and_then(|s| {
            let sr = format_sample_rate_khz(s.sample_rate_hz);
            match (s.bit_depth.filter(|&b| b > 0), sr) {
                (Some(bd), Some(sr_s)) => Some(format!("{bd}-bit/{sr_s}")),
                (Some(bd), None) => Some(format!("{bd}-bit")),
                (None, Some(sr_s)) => Some(sr_s),
                (None, None) => None,
            }
        })
        .or_else(|| raw_q.and_then(extract_spec_from_text));

    let bitrate = sp
        .and_then(|s| (s.bitrate_kbps > 0).then(|| format!("{} kbps", s.bitrate_kbps)))
        .or_else(|| raw_q.and_then(extract_bitrate_from_text));

    let codec_is_lossless = codec.as_deref().is_some_and(|c| {
        matches!(
            c.to_ascii_uppercase().as_str(),
            "ALAC" | "FLAC" | "WAV" | "PCM" | "APE" | "DSD" | "AIFF"
        )
    });
    let raw_lower = raw_q.map(|s| s.to_ascii_lowercase()).unwrap_or_default();
    let is_hires = sp.is_some_and(|s| {
        s.hires_catalog_trait
            || (codec_is_lossless
                && (s.sample_rate_hz > 48_000 || s.bit_depth.is_some_and(|b| b >= 24)))
    }) || raw_lower.contains("hi-res")
        || raw_lower.contains("hires")
        || raw_q.is_some_and(|q| q.contains("高解析") || q.contains("母带"));

    let is_atmos = codec.as_deref().is_some_and(|c| {
        let u = c.to_ascii_uppercase();
        u.contains("ATMOS") || u.contains("EC-3")
    }) || raw_lower.contains("atmos")
        || raw_q.is_some_and(|q| q.contains("杜比"));

    let is_lossless = !is_hires
        && (codec_is_lossless
            || raw_lower.contains("lossless")
            || raw_lower.contains(" sq")
            || raw_q.is_some_and(|q| q.contains("无损")));

    let tier = if is_hires {
        AudioQualityTier::HiResLossless
    } else if is_lossless {
        AudioQualityTier::Lossless
    } else if is_atmos {
        AudioQualityTier::DolbyAtmos
    } else {
        AudioQualityTier::Standard
    };

    let icon_style = if !cfg.show_icon {
        None
    } else {
        match tier {
            AudioQualityTier::HiResLossless => Some(cfg.hires_icon_style),
            AudioQualityTier::Lossless => Some(cfg.lossless_icon_style),
            AudioQualityTier::DolbyAtmos => Some(QualityIconStyle::Badge),
            AudioQualityTier::Standard => None,
        }
    };

    let mut parts: Vec<String> = Vec::with_capacity(3);
    if cfg.show_codec {
        if let Some(c) = codec {
            parts.push(c);
        }
    }
    if cfg.show_spec {
        if let Some(s) = spec {
            parts.push(s);
        }
    }
    if cfg.show_bitrate {
        if let Some(b) = bitrate {
            parts.push(b);
        }
    }
    let text = if !parts.is_empty() {
        parts.join(" · ")
    } else if icon_style.is_none() && (cfg.show_codec || cfg.show_spec || cfg.show_bitrate) {
        raw_q.unwrap_or_default().to_string()
    } else {
        String::new()
    };

    if icon_style.is_none() && text.is_empty() {
        return None;
    }

    Some(ResolvedAudioQualityBadge {
        tier,
        icon_style,
        text,
    })
}

#[inline]
fn smoothstep01(t: f32) -> f32 {
    let x = t.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

#[inline]
fn lerp_f32(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

#[inline]
fn lerp_rect(a: RectF, b: RectF, t: f32) -> RectF {
    RectF::new(
        lerp_f32(a.x, b.x, t),
        lerp_f32(a.y, b.y, t),
        lerp_f32(a.w, b.w, t),
        lerp_f32(a.h, b.h, t),
    )
}

pub(super) struct PortraitStageLayout {
    pub left: f32,
    pub width: f32,
    pub panel: RectF,
    pub cover: RectF,
    pub cover_radius: f32,
    pub title_rect: RectF,
    pub artist_rect: RectF,
    pub dots_btn: RectF,
    pub progress: RectF,
    pub times_rect: RectF,
    pub transport_rects: [RectF; 5],
    pub dock_rects: [RectF; 4],
}

pub(super) fn compute_portrait_stage_layout(
    win: RectF,
    detailed_t: f32,
    cover_scale: f32,
) -> PortraitStageLayout {
    let dt = smoothstep01(detailed_t);
    let pad = (win.w * 0.07).round();
    let left = win.x + pad;
    let width = (win.w - pad * 2.0).max(160.0);
    let panel = compact_lyrics_column(win);
    let progress = RectF::new(left, win.bottom() - 178.0, width, 5.0);

    let hero_meta_y = progress.y - 77.0;
    let detail_meta_y = win.y + 60.0;
    let meta_y = lerp_f32(hero_meta_y, detail_meta_y, dt);

    let hero_room = (hero_meta_y - win.y - 78.0).max(48.0);
    let hero_side = width.min(hero_room).max(44.0) * (0.64 + 0.36 * cover_scale);
    let hero_cover = RectF::new(
        win.center_x() - hero_side * 0.5,
        win.y + 58.0 + (hero_room - hero_side) * 0.5,
        hero_side,
        hero_side,
    );
    let detail_cover = RectF::new(left, detail_meta_y, 54.0, 54.0);
    let cover = lerp_rect(hero_cover, detail_cover, dt);
    let cover_radius = (cover.w * 0.06).clamp(6.0, 18.0);

    let dots_btn = RectF::new(left + width - 38.0, meta_y + 8.0, 38.0, 38.0);
    let hero_meta_x = left;
    let detail_meta_x = detail_cover.right() + 13.0;
    let meta_x = lerp_f32(hero_meta_x, detail_meta_x, dt);
    let meta_w = (dots_btn.x - meta_x - 8.0).max(64.0);
    let title_rect = RectF::new(meta_x, meta_y, meta_w, 28.0);
    let artist_rect = RectF::new(meta_x, meta_y + 28.0, meta_w, 24.0);
    let times_rect = RectF::new(left, progress.y + 9.0, width, 22.0);

    let transport_rects = std::array::from_fn(|i| {
        let x = win.center_x() + (i as f32 - 2.0) * ((width - 50.0) / 4.0);
        RectF::new(x - 26.0, win.bottom() - 132.0, 52.0, 52.0)
    });
    let dock_rects = std::array::from_fn(|i| {
        let x = win.center_x() + (i as f32 - 1.5) * width / 4.0;
        RectF::new(x - 21.0, win.bottom() - 59.0, 42.0, 42.0)
    });

    PortraitStageLayout {
        left,
        width,
        panel,
        cover,
        cover_radius,
        title_rect,
        artist_rect,
        dots_btn,
        progress,
        times_rect,
        transport_rects,
        dock_rects,
    }
}

impl LyricsViewState {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn draw_portrait_player(
        &mut self,
        r: &mut D2DRenderer,
        win: RectF,
        smtc: &SmtcState,
        artwork: Option<&str>,
        motion: Option<&MotionFrameSnapshot>,
        lyrics: Option<&ParsedLyrics>,
        key: &str,
        loading: bool,
        connecting: bool,
        spinner: f32,
        shuffle: bool,
        repeat: bool,
        pointer: (f32, f32),
        pressed: bool,
        maximized: bool,
        reduce_motion: bool,
        effect: NonEmphasisLyricsEffect,
        auto_emphasis: bool,
        wave: bool,
        glow: bool,
        sa: f32,
    ) {
        let white = Color::rgb(255, 255, 255);
        let lyrics_visible = self.show_lyrics && !self.show_queue && (loading || lyrics.is_some());
        let detailed_t = if reduce_motion {
            if lyrics_visible || self.show_queue {
                1.0
            } else {
                0.0
            }
        } else {
            self.compact_detail_spring.value.clamp(0.0, 1.0)
        };
        let lyr_spring_t = if reduce_motion {
            if lyrics_visible { 1.0 } else { 0.0 }
        } else {
            smoothstep01(self.compact_lyrics_spring.value)
        };
        let q_t = if reduce_motion {
            if self.show_queue { 1.0 } else { 0.0 }
        } else {
            smoothstep01(self.queue_panel_spring.value)
        };

        let layout = compute_portrait_stage_layout(win, detailed_t, self.cover_scale);
        let panel = layout.panel;
        self.lyrics_column_rect = if lyrics_visible {
            panel
        } else {
            RectF::default()
        };
        self.queue_column_rect = if self.show_queue {
            panel
        } else {
            RectF::default()
        };
        self.last_draw_right_col_rect = if lyrics_visible || self.show_queue || lyr_spring_t > 0.02 || q_t > 0.02 {
            panel
        } else {
            RectF::default()
        };
        self.bottom_pill_hotzone = RectF::default();
        self.last_glass_bg_sig.valid = false;
        r.fill_rect(win, Color::rgba(0, 0, 0, 0.16 * sa));

        let cover = layout.cover;
        let radius = layout.cover_radius;
        r.draw_soft_cover_shadow(cover, radius, 8.0, 12.0, 0.18 * sa);
        self.last_draw_cover_rect = cover;
        self.last_draw_had_motion_cover = !reduce_motion
            && motion.is_some_and(|mf| r.draw_motion_artwork(mf, cover, radius, sa));
        if !self.last_draw_had_motion_cover
            && !artwork.is_some_and(|url| {
                r.draw_rounded_artwork(url, true, cover, radius, sa)
                    || r.draw_rounded_artwork(url, false, cover, radius, sa)
            })
        {
            r.fill_rounded_rect(cover, radius, white.with_alpha(0.10 * sa));
            r.draw_icon(
                SfIcon::MusicNote,
                cover.inset(cover.w * 0.29, cover.h * 0.29),
                white.with_alpha(0.6 * sa),
            );
        }
        r.stroke_rounded_rect(cover, radius, white.with_alpha(0.15 * sa), 1.0);

        let title = if smtc.title.is_empty() {
            "未在播放"
        } else {
            &smtc.title
        };
        let artist = if connecting {
            "正在连接音源准备播放…"
        } else if smtc.artist.is_empty() {
            "选择曲目开始聆听"
        } else {
            &smtc.artist
        };
        self.last_draw_title_rect = layout.title_rect;
        r.draw_text(
            title,
            layout.title_rect,
            19.0,
            700,
            white.with_alpha(sa),
            TextAlign::Left,
            true,
            false,
        );
        r.draw_text(
            artist,
            layout.artist_rect,
            15.0,
            500,
            white.with_alpha(0.76 * sa),
            TextAlign::Left,
            true,
            false,
        );
        self.last_draw_dots_btn_rect = layout.dots_btn;

        // Animated Lyrics panel (GPU Gaussian blur-fade-in via `lyrics_reveal_progress` + smooth slide)
        let lyr_alpha = (lyr_spring_t * (1.0 - q_t * 0.85) * sa).clamp(0.0, 1.0);
        if lyr_alpha > 0.01 && (loading || lyrics.is_some()) {
            let lyr_dy = (1.0 - lyr_spring_t) * 24.0;
            let animated_panel = RectF::new(panel.x, panel.y + lyr_dy, panel.w, panel.h);
            if let Some(song) = lyrics {
                self.draw_synced_lyrics_column(
                    r,
                    win,
                    animated_panel,
                    song,
                    key,
                    self.synced_playhead_sec,
                    pointer,
                    reduce_motion,
                    effect,
                    auto_emphasis,
                    self.tagged_emphasis_fx,
                    self.auto_emphasis_fx,
                    wave,
                    glow,
                    lyr_alpha,
                );
            } else {
                self.draw_loading_dots(r, animated_panel, 1.0, 1.0, lyr_alpha, reduce_motion);
            }
        }

        // Animated Queue/Playlist panel (smooth fade-in + upward glide)
        let queue_alpha = (q_t * sa).clamp(0.0, 1.0);
        if queue_alpha > 0.01 {
            let q_dy = (1.0 - q_t) * 28.0;
            let animated_queue = RectF::new(panel.x, panel.y + q_dy, panel.w, panel.h);
            self.draw_queue_column(
                r,
                animated_queue,
                smtc,
                pointer,
                pressed,
                1.0,
                queue_alpha,
            );
        }

        self.was_showing_queue = self.show_queue;
        let progress = layout.progress;
        self.progress_bar_rect = progress;
        self.last_draw_progress_area_rect =
            RectF::new(layout.left, progress.y - 9.0, layout.width, 44.0);
        r.fill_rounded_rect(progress, 2.5, white.with_alpha(0.3 * sa));
        if smtc.duration_sec > 0.5 && !connecting {
            let fraction = (smtc.position_sec / smtc.duration_sec).clamp(0.0, 1.0) as f32;
            draw_smooth_progress_fill(r, progress, fraction, white.with_alpha(sa));
            self.hit_zones.push(LyricsHitZone {
                rect: progress.inset(0.0, -9.0),
                action: LyricsHitAction::ScrubProgressBar(progress),
                line_idx: None,
            });
        }
        let (elapsed, remaining, _) =
            compute_conserved_progress_secs(smtc.position_sec, smtc.duration_sec);
        let times = layout.times_rect;
        for (label, align) in [
            (format_mmss_secs(elapsed), TextAlign::Left),
            (
                format!("-{}", format_mmss_secs(remaining)),
                TextAlign::Right,
            ),
        ] {
            r.draw_mono_text_volatile(
                &label,
                times,
                12.0,
                500,
                white.with_alpha(0.72 * sa),
                align,
                true,
            );
        }
        if let Some(badge) = resolve_audio_quality_badge(smtc, self.audio_quality_badge_cfg) {
            let badge_slot = RectF::new(
                times.x + 38.0,
                times.center_y() - 10.5,
                (times.w - 76.0).max(0.0),
                21.0,
            );
            r.draw_unified_audio_quality_badge(
                badge_slot,
                badge.tier,
                badge.icon_style,
                self.audio_quality_badge_cfg,
                &badge.text,
                sa,
            );
        }
        let translation = self.effective_show_translation();
        let mut button =
            |rect: RectF, icon: SfIcon, size: f32, action: LyricsHitAction, selected: bool| {
                let hovered = rect.contains(pointer.0, pointer.1);
                if selected || hovered {
                    let alpha = if hovered && pressed {
                        0.32
                    } else if selected {
                        0.21
                    } else {
                        0.12
                    };
                    r.fill_rounded_rect(rect, rect.h * 0.5, white.with_alpha(alpha * sa));
                }
                if connecting && matches!(action, LyricsHitAction::TogglePlayPause) {
                    r.draw_loading_spinner(
                        rect.center_x(),
                        rect.center_y(),
                        13.0,
                        spinner,
                        white.with_alpha(sa),
                    );
                } else {
                    r.draw_icon(
                        icon,
                        rect.inset((rect.w - size) * 0.5, (rect.h - size) * 0.5),
                        white.with_alpha(sa),
                    );
                }
                self.hit_zones.push(LyricsHitZone {
                    rect,
                    action,
                    line_idx: None,
                });
            };
        button(
            layout.dots_btn,
            SfIcon::MoreDots,
            21.0,
            LyricsHitAction::OpenMoreMenu(layout.dots_btn),
            true,
        );
        button(
            RectF::new(win.x + 14.0, win.y + 10.0, 36.0, 36.0),
            SfIcon::ChevronDown,
            19.0,
            LyricsHitAction::CloseLyrics,
            false,
        );
        for (i, (icon, action)) in [
            (SfIcon::WinClose, LyricsHitAction::WinClose),
            (
                if maximized {
                    SfIcon::WinRestore
                } else {
                    SfIcon::WinMaximize
                },
                LyricsHitAction::WinToggleMaximize,
            ),
            (SfIcon::WinMinimize, LyricsHitAction::WinMinimize),
            (
                if self.is_fullscreen {
                    SfIcon::FullscreenExit
                } else {
                    SfIcon::FullscreenEnter
                },
                LyricsHitAction::ToggleFullscreen,
            ),
        ]
        .into_iter()
        .enumerate()
        {
            button(
                RectF::new(
                    win.right() - 48.0 - 40.0 * i as f32,
                    win.y + 10.0,
                    36.0,
                    36.0,
                ),
                icon,
                15.0,
                action,
                false,
            );
        }
        let play_icon = if smtc.status == "Playing" {
            SfIcon::Pause
        } else {
            SfIcon::Play
        };
        for (i, (icon, action, selected, size)) in [
            (
                SfIcon::Shuffle,
                LyricsHitAction::ToggleShuffle,
                shuffle,
                19.0,
            ),
            (SfIcon::Prev, LyricsHitAction::PrevTrack, false, 30.0),
            (play_icon, LyricsHitAction::TogglePlayPause, false, 40.0),
            (SfIcon::Next, LyricsHitAction::NextTrack, false, 30.0),
            (SfIcon::Repeat, LyricsHitAction::ToggleRepeat, repeat, 19.0),
        ]
        .into_iter()
        .enumerate()
        {
            button(layout.transport_rects[i], icon, size, action, selected);
        }
        self.last_draw_translate_btn_rect = layout.dock_rects[1];
        for (i, (icon, action, active)) in [
            (
                SfIcon::LyricsBubble,
                LyricsHitAction::ToggleLyricsVisible,
                lyrics_visible,
            ),
            (
                SfIcon::Translate,
                LyricsHitAction::OpenTranslationMenu(layout.dock_rects[1]),
                translation || self.show_romaji,
            ),
            (SfIcon::Comment, LyricsHitAction::OpenComments, false),
            (
                SfIcon::QueueList,
                LyricsHitAction::ToggleLyricsQueue,
                self.show_queue,
            ),
        ]
        .into_iter()
        .enumerate()
        {
            button(layout.dock_rects[i], icon, 21.0, action, active);
        }
    }

    /// Smoothly morphs hero cover, track info, progress, audio quality badge, transport controls,
    /// and lyrics/queue column across the `Theme::COMPACT_WIDTH` wide <-> narrow boundary (`0 < pt < 1`).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn draw_responsive_morph_player(
        &mut self,
        r: &mut D2DRenderer,
        win: RectF,
        smtc: &SmtcState,
        artwork: Option<&str>,
        motion: Option<&MotionFrameSnapshot>,
        lyrics: Option<&ParsedLyrics>,
        key: &str,
        loading: bool,
        connecting: bool,
        spinner: f32,
        shuffle: bool,
        repeat: bool,
        pointer: (f32, f32),
        pressed: bool,
        maximized: bool,
        reduce_motion: bool,
        effect: NonEmphasisLyricsEffect,
        auto_emphasis: bool,
        wave: bool,
        glow: bool,
        sa: f32,
        portrait_raw: f32,
    ) {
        let pt = smoothstep01(portrait_raw);
        let white = Color::rgb(255, 255, 255);
        let center_t = self.center_layout_spring.value.clamp(0.0, 1.0);
        let wide = compute_lyrics_stage_layout(
            win,
            self.left_enlarged,
            self.center_axis,
            center_t,
            self.cover_scale,
        );
        let lyrics_visible = self.show_lyrics && !self.show_queue && (loading || lyrics.is_some());
        let detailed_t = self.compact_detail_spring.value.clamp(0.0, 1.0);
        let portrait = compute_portrait_stage_layout(win, detailed_t, self.cover_scale);

        // Subtle veil blend matching portrait darkening
        r.fill_rect(win, Color::rgba(0, 0, 0, 0.16 * pt * sa));

        // Interpolated Album Cover + Radius
        let cover = lerp_rect(wide.cov_rect, portrait.cover, pt);
        let radius = lerp_f32(wide.cov_radius, portrait.cover_radius, pt);
        r.draw_soft_cover_shadow(cover, radius, 8.0, 12.0, lerp_f32(0.14, 0.18, pt) * sa);
        self.last_draw_cover_rect = cover;
        self.last_draw_had_motion_cover = !reduce_motion
            && motion.is_some_and(|mf| r.draw_motion_artwork(mf, cover, radius, sa));
        if !self.last_draw_had_motion_cover
            && !artwork.is_some_and(|url| {
                r.draw_rounded_artwork(url, true, cover, radius, sa)
                    || r.draw_rounded_artwork(url, false, cover, radius, sa)
            })
        {
            r.fill_rounded_rect(cover, radius, white.with_alpha(0.10 * sa));
            r.draw_icon(
                SfIcon::MusicNote,
                cover.inset(cover.w * 0.29, cover.h * 0.29),
                white.with_alpha(0.52 * sa),
            );
        }
        r.stroke_rounded_rect(cover, radius, white.with_alpha(0.15 * sa), 1.0);

        // Interpolated Title, Artist & Dots Button (prevent title from overlapping shrinking cover)
        let mut title_r = lerp_rect(wide.title_rect, portrait.title_rect, pt);
        let mut artist_r = lerp_rect(wide.artist_rect, portrait.artist_rect, pt);
        let mut dots_r = lerp_rect(wide.dots_btn, portrait.dots_btn, pt);
        if cover.right() > title_r.x + 4.0 && title_r.y < cover.bottom() + 6.0 && pt < 0.65 {
            let push = (cover.bottom() + 8.0 - title_r.y).max(0.0);
            title_r.y += push;
            artist_r.y += push;
            dots_r.y += push;
        }
        let title_sz = lerp_f32(wide.title_sz, 19.0, pt);
        let artist_sz = lerp_f32(wide.artist_sz, 15.0, pt);
        let title = if smtc.title.is_empty() {
            "未在播放"
        } else {
            &smtc.title
        };
        let artist = if connecting {
            "正在连接音源准备播放…"
        } else if smtc.artist.is_empty() {
            "选择曲目开始聆听"
        } else {
            &smtc.artist
        };
        self.last_draw_title_rect = title_r;
        self.last_draw_dots_btn_rect = dots_r;
        r.draw_text(
            title,
            title_r,
            title_sz,
            700,
            white.with_alpha(sa),
            TextAlign::Left,
            true,
            false,
        );
        r.draw_text(
            artist,
            artist_r,
            artist_sz,
            500,
            white.with_alpha(0.76 * sa),
            TextAlign::Left,
            true,
            false,
        );
        r.fill_rounded_rect(dots_r, dots_r.h * 0.5, white.with_alpha(0.16 * pt * sa));
        r.draw_icon(SfIcon::MoreDots, dots_r.inset(8.5, 8.5), white.with_alpha(sa));
        self.hit_zones.push(LyricsHitZone {
            rect: dots_r,
            action: LyricsHitAction::OpenMoreMenu(dots_r),
            line_idx: None,
        });

        // Interpolated Progress Bar geometry computed first so morphed lyrics/queue stay cleanly above it
        let prog = lerp_rect(wide.prog_bar, portrait.progress, pt);

        // Interpolated Lyrics / Queue panel (clipped strictly above progress bar during narrow transition)
        let mut morphed_panel = lerp_rect(wide.right_col, portrait.panel, pt);
        if pt > 0.15 {
            let max_bot = (prog.y - 16.0).max(morphed_panel.y + 80.0);
            if morphed_panel.bottom() > max_bot {
                morphed_panel.h = (max_bot - morphed_panel.y).max(80.0);
            }
        }
        let q_t = smoothstep01(self.queue_panel_spring.value);
        let wide_right_a = (1.0 - center_t * 1.38).clamp(0.0, 1.0);
        let lyr_a = lerp_f32(
            wide_right_a * (1.0 - q_t),
            smoothstep01(self.compact_lyrics_spring.value) * (1.0 - q_t * 0.85),
            pt,
        ) * sa;
        let q_a = lerp_f32(wide_right_a * q_t, q_t, pt) * sa;
        if (lyr_a > 0.01 && (loading || lyrics.is_some())) || q_a > 0.01 {
            r.push_clip(morphed_panel);
            if lyr_a > 0.01 && (loading || lyrics.is_some()) {
                if let Some(song) = lyrics {
                    self.draw_synced_lyrics_column(
                        r,
                        win,
                        morphed_panel,
                        song,
                        key,
                        self.synced_playhead_sec,
                        pointer,
                        reduce_motion,
                        effect,
                        auto_emphasis,
                        self.tagged_emphasis_fx,
                        self.auto_emphasis_fx,
                        wave,
                        glow,
                        lyr_a,
                    );
                } else {
                    self.draw_loading_dots(r, morphed_panel, 1.0, 1.0, lyr_a, reduce_motion);
                }
            }
            if q_a > 0.01 {
                self.draw_queue_column(r, morphed_panel, smtc, pointer, pressed, 1.0, q_a);
            }
            r.pop_clip();
        }
        self.progress_bar_rect = prog;
        r.fill_rounded_rect(prog, prog.h * 0.5, white.with_alpha(0.28 * sa));
        if smtc.duration_sec > 0.5 && !connecting {
            let fraction = (smtc.position_sec / smtc.duration_sec).clamp(0.0, 1.0) as f32;
            draw_smooth_progress_fill(r, prog, fraction, white.with_alpha(0.94 * sa));
        }
        let (elapsed, remaining, _) =
            compute_conserved_progress_secs(smtc.position_sec, smtc.duration_sec);
        let wide_times = RectF::new(
            wide.elapsed_rect.x,
            wide.elapsed_rect.y,
            (wide.remaining_rect.right() - wide.elapsed_rect.x).max(80.0),
            wide.elapsed_rect.h.max(20.0),
        );
        let times = lerp_rect(wide_times, portrait.times_rect, pt);
        let time_sz = lerp_f32(wide.time_sz, 12.0, pt);
        r.draw_mono_text_volatile(
            &format_mmss_secs(elapsed),
            times,
            time_sz,
            500,
            white.with_alpha(0.64 * sa),
            TextAlign::Left,
            true,
        );
        r.draw_mono_text_volatile(
            &format!("-{}", format_mmss_secs(remaining)),
            times,
            time_sz,
            500,
            white.with_alpha(0.64 * sa),
            TextAlign::Right,
            true,
        );
        if let Some(badge) = resolve_audio_quality_badge(smtc, self.audio_quality_badge_cfg) {
            let slot = RectF::new(
                times.x + 38.0,
                times.center_y() - 10.5,
                (times.w - 76.0).max(0.0),
                21.0,
            );
            r.draw_unified_audio_quality_badge(
                slot,
                badge.tier,
                badge.icon_style,
                self.audio_quality_badge_cfg,
                &badge.text,
                sa,
            );
        }

        // Interpolated 5 Transport Buttons
        let play_icon = if smtc.status == "Playing" {
            SfIcon::Pause
        } else {
            SfIcon::Play
        };
        let specs = [
            (SfIcon::Shuffle, LyricsHitAction::ToggleShuffle, shuffle, lerp_f32(wide.sz_sm, 19.0, pt)),
            (SfIcon::Prev, LyricsHitAction::PrevTrack, false, lerp_f32(wide.sz_md, 30.0, pt)),
            (play_icon, LyricsHitAction::TogglePlayPause, false, lerp_f32(wide.sz_lg, 40.0, pt)),
            (SfIcon::Next, LyricsHitAction::NextTrack, false, lerp_f32(wide.sz_md, 30.0, pt)),
            (SfIcon::Repeat, LyricsHitAction::ToggleRepeat, repeat, lerp_f32(wide.sz_sm, 19.0, pt)),
        ];
        for (i, (ic, act, selected, sz)) in specs.into_iter().enumerate() {
            let rect = lerp_rect(wide.transport_rects[i], portrait.transport_rects[i], pt);
            if selected {
                r.fill_rounded_rect(rect, rect.h * 0.5, white.with_alpha(0.20 * sa));
            }
            if connecting && i == 2 {
                r.draw_loading_spinner(rect.center_x(), rect.center_y(), 13.0, spinner, white.with_alpha(sa));
            } else {
                r.draw_icon(ic, rect.inset((rect.w - sz) * 0.5, (rect.h - sz) * 0.5), white.with_alpha(sa));
            }
            self.hit_zones.push(LyricsHitZone {
                rect,
                action: act,
                line_idx: None,
            });
        }

        // Top window buttons (always crisp & clickable during morph)
        let close_btn = RectF::new(win.x + 14.0, win.y + 10.0, 36.0, 36.0);
        r.draw_icon(SfIcon::ChevronDown, close_btn.inset(8.5, 8.5), white.with_alpha(sa));
        self.hit_zones.push(LyricsHitZone {
            rect: close_btn,
            action: LyricsHitAction::CloseLyrics,
            line_idx: None,
        });
        for (i, (ic, act)) in [
            (SfIcon::WinClose, LyricsHitAction::WinClose),
            (
                if maximized { SfIcon::WinRestore } else { SfIcon::WinMaximize },
                LyricsHitAction::WinToggleMaximize,
            ),
            (SfIcon::WinMinimize, LyricsHitAction::WinMinimize),
        ]
        .into_iter()
        .enumerate()
        {
            let b = RectF::new(win.right() - 48.0 - 40.0 * i as f32, win.y + 10.0, 36.0, 36.0);
            r.draw_icon(ic, b.inset(10.5, 10.5), white.with_alpha(sa));
            self.hit_zones.push(LyricsHitZone {
                rect: b,
                action: act,
                line_idx: None,
            });
        }

        // Portrait bottom dock crossfades in by `pt`
        if pt > 0.04 {
            let translation = self.effective_show_translation();
            let tr_dy = (1.0 - pt) * 14.0;
            let tr_dr = RectF::new(
                portrait.dock_rects[1].x,
                portrait.dock_rects[1].y + tr_dy,
                portrait.dock_rects[1].w,
                portrait.dock_rects[1].h,
            );
            self.last_draw_translate_btn_rect = tr_dr;
            for (i, (ic, act, active)) in [
                (SfIcon::LyricsBubble, LyricsHitAction::ToggleLyricsVisible, lyrics_visible),
                (
                    SfIcon::Translate,
                    LyricsHitAction::OpenTranslationMenu(tr_dr),
                    translation || self.show_romaji,
                ),
                (SfIcon::Comment, LyricsHitAction::OpenComments, false),
                (SfIcon::QueueList, LyricsHitAction::ToggleLyricsQueue, self.show_queue),
            ]
            .into_iter()
            .enumerate()
            {
                let rect = portrait.dock_rects[i];
                let dy = (1.0 - pt) * 14.0;
                let dr = RectF::new(rect.x, rect.y + dy, rect.w, rect.h);
                if active {
                    r.fill_rounded_rect(dr, dr.h * 0.5, white.with_alpha(0.21 * pt * sa));
                }
                r.draw_icon(ic, dr.inset(10.5, 10.5), white.with_alpha(pt * sa));
                self.hit_zones.push(LyricsHitZone {
                    rect: dr,
                    action: act,
                    line_idx: None,
                });
            }
        }
    }
}

#[cfg(test)]
mod quality_badge_tests {
    use super::*;
    use crate::audio_viz::StreamAudioSpecs;

    fn sample_hires_smtc() -> SmtcState {
        SmtcState {
            title: "夜曲".to_string(),
            artist: "周杰伦".to_string(),
            audio_quality: Some("Hi-Res 无损 ALAC · 24-bit/192 kHz · 4608 kbps".to_string()),
            stream_specs: Some(StreamAudioSpecs {
                codec: "ALAC".to_string(),
                sample_rate_hz: 192_000,
                bit_depth: Some(24),
                bitrate_kbps: 4608,
                hires_catalog_trait: true,
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    #[test]
    fn audio_quality_badge_individual_field_toggles_and_icon_styles() {
        let smtc = sample_hires_smtc();

        // Default config is disabled (`enabled == false`) and borderless (`show_border == false`, `fill_opacity_pct == 0`)
        assert!(!AudioQualityBadgeConfig::default().enabled);
        assert!(resolve_audio_quality_badge(&smtc, AudioQualityBadgeConfig::default()).is_none());

        let all = AudioQualityBadgeConfig {
            enabled: true,
            ..Default::default()
        };
        let b_all = resolve_audio_quality_badge(&smtc, all).expect("all fields badge");
        assert_eq!(b_all.tier, AudioQualityTier::HiResLossless);
        assert_eq!(b_all.icon_style, Some(QualityIconStyle::Wave));
        assert_eq!(b_all.text, "ALAC · 24-bit/192 kHz · 4608 kbps");

        let codec_only = AudioQualityBadgeConfig {
            enabled: true,
            show_codec: true,
            show_spec: false,
            show_bitrate: false,
            hires_icon_style: QualityIconStyle::Diamond,
            ..Default::default()
        };
        let b_codec = resolve_audio_quality_badge(&smtc, codec_only).unwrap();
        assert_eq!(b_codec.icon_style, Some(QualityIconStyle::Diamond));
        assert_eq!(b_codec.text, "ALAC");

        let spec_and_bitrate = AudioQualityBadgeConfig {
            enabled: true,
            show_codec: false,
            show_spec: true,
            show_bitrate: true,
            hires_icon_style: QualityIconStyle::Badge,
            ..Default::default()
        };
        let b_sb = resolve_audio_quality_badge(&smtc, spec_and_bitrate).unwrap();
        assert_eq!(b_sb.icon_style, Some(QualityIconStyle::Badge));
        assert_eq!(b_sb.text, "24-bit/192 kHz · 4608 kbps");

        // All three text toggles off: Hi-Res/Lossless still displays icon-only pill
        let icon_only = AudioQualityBadgeConfig {
            enabled: true,
            show_codec: false,
            show_spec: false,
            show_bitrate: false,
            hires_icon_style: QualityIconStyle::Minimal,
            ..Default::default()
        };
        let b_icon = resolve_audio_quality_badge(&smtc, icon_only).unwrap();
        assert_eq!(b_icon.icon_style, Some(QualityIconStyle::Minimal));
        assert!(b_icon.text.is_empty());

        // Standard Lossless uses lossless_icon_style independently from hires_icon_style
        let lossless_smtc = SmtcState {
            audio_quality: Some("无损 FLAC · 16-bit/44.1 kHz · 960 kbps".to_string()),
            ..Default::default()
        };
        let cfg = AudioQualityBadgeConfig {
            enabled: true,
            lossless_icon_style: QualityIconStyle::Badge,
            hires_icon_style: QualityIconStyle::Diamond,
            ..Default::default()
        };
        let b_ll = resolve_audio_quality_badge(&lossless_smtc, cfg).unwrap();
        assert_eq!(b_ll.tier, AudioQualityTier::Lossless);
        assert_eq!(b_ll.icon_style, Some(QualityIconStyle::Badge));
        assert_eq!(b_ll.text, "FLAC · 16-bit/44.1 kHz · 960 kbps");

        // Default is borderless (`show_border == false`, `fill_opacity_pct == 0`), and `show_icon == false` hides icon
        assert!(!AudioQualityBadgeConfig::default().show_border);
        assert_eq!(AudioQualityBadgeConfig::default().fill_opacity_pct, 0);
        let no_icon_cfg = AudioQualityBadgeConfig {
            enabled: true,
            show_icon: false,
            ..Default::default()
        };
        let b_no_icon = resolve_audio_quality_badge(&smtc, no_icon_cfg).unwrap();
        assert_eq!(b_no_icon.icon_style, None);
        assert_eq!(b_no_icon.text, "ALAC · 24-bit/192 kHz · 4608 kbps");
    }
}
