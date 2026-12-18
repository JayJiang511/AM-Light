#![cfg(target_os = "windows")]

use crate::d2d_renderer::lyrics_glyphs::{shape_text_layout, ShapedLyricLine};
use crate::d2d_renderer::{
    eval_marquee_next_wake_sec, eval_marquee_scroll, D2DRenderer,
    LyricsLatinLetterSpacing, LyricsLineBmpKey, SfIcon, TextAlign, BACKDROP_DIRTY_ALL,
    LYRICS_LATIN_FONT_WEIGHT, MARQUEE_DEFAULT_GAP_DIP, MARQUEE_DEFAULT_PAUSE_SEC,
    MARQUEE_DEFAULT_SPEED_DIP_S,
};
use crate::lyrics::{
    cjk_glow_density_scale, eval_frontier_glow_profile_ex, eval_frontier_lift_weight,
    eval_frontier_scale_delta, is_cjk_char, LyricCharUnit, LyricsAnimator, LyricsLiftDistance,
    LyricsSourcePref, NonEmphasisLyricsEffect, ParsedLyrics, Spring1D,
};
pub use crate::lyrics::LyricsEmphasisEffectConfig;
use crate::motion_art::MotionFrameSnapshot;
use crate::smtc::SmtcState;
use crate::theme::{Color, RectF, Theme};
use windows_numerics::Matrix3x2;

/// Minimum word duration (seconds) required to enable weak staggered per-character vertical
/// floating on non-emphasized English / Latin words. Shorter normal English words stay steady.
pub const LATIN_LONG_WORD_FLOAT_MIN_DUR_SEC: f64 = 0.80;
/// Minimum crest peak height (DIP) for non-emphasized weak staggered English long-word float.
pub const LATIN_LONG_WORD_FLOAT_PEAK_MIN_DIP: f32 = 1.1;
/// Maximum crest peak height (DIP) for non-emphasized weak staggered English long-word float.
pub const LATIN_LONG_WORD_FLOAT_PEAK_MAX_DIP: f32 = 1.6;
/// Minimum crest peak height (DIP) for emphasized staggered English per-character float.
pub const LATIN_EMPHASIS_FLOAT_PEAK_MIN_DIP: f32 = 2.2;
/// Maximum crest peak height (DIP) for emphasized staggered English per-character float.
pub const LATIN_EMPHASIS_FLOAT_PEAK_MAX_DIP: f32 = 2.8;

/// Restrained maximum vertical shear (`M12`) for localized CJK frontier wave motion (~31% of
/// legacy `0.14`, within the `<= 0.045` HIG restraint cap), preserving crisp unbroken ideograph strokes.
pub const CJK_LOCALIZED_WAVE_MAX_SHEAR: f32 = 0.044;

/// Tight Gaussian frontier kernel sigma (normalized `[0..1]` progress, concentrating CJK wave
/// motion strictly within ~0.6–0.8 char around the active sweep frontier).
pub const CJK_LOCALIZED_WAVE_SIGMA: f32 = 0.24;

/// Returns `true` when `text` contains any CJK / Hanzi / Kana / Hangul ideographic character.
#[inline]
pub fn is_cjk_ideographic_unit(text: &str) -> bool {
    text.chars().any(is_cjk_char)
}

/// Strict duration gate for weak staggered per-character floating on non-emphasized English/Latin words:
/// - Always `false` for CJK/ideographic units, single-character words, `reduce_motion`, or
///   normal/short words (`word_dur_sec < LATIN_LONG_WORD_FLOAT_MIN_DUR_SEC`).
/// - Returns `true` ONLY for long-duration multi-character English / Latin words (`>= 0.80s`).
#[inline]
pub fn should_use_latin_long_word_float(
    unit_text: &str,
    word_dur_sec: f64,
    reduce_motion: bool,
) -> bool {
    if reduce_motion
        || !word_dur_sec.is_finite()
        || word_dur_sec < LATIN_LONG_WORD_FLOAT_MIN_DUR_SEC
    {
        return false;
    }
    if is_cjk_ideographic_unit(unit_text) {
        return false;
    }
    unit_text.chars().filter(|c| c.is_alphanumeric()).count() >= 2
}

/// Independent toggle-aware gate for English / Latin long-word staggered per-character float.
/// Completely decoupled from `lyrics_auto_emphasis` and `cjk_wave_shear`!
#[inline]
pub fn should_use_latin_long_word_float_ex(
    unit_text: &str,
    word_dur_sec: f64,
    reduce_motion: bool,
    enabled: bool,
) -> bool {
    enabled && should_use_latin_long_word_float(unit_text, word_dur_sec, reduce_motion)
}

/// Unit-level gate for staggered per-character English / Latin float that works identically
/// under BOTH `lyrics_latin_by_word == true` (`word_cjk_units`) and `lyrics_latin_by_word == false`
/// (`char_units`), using each unit's enclosing parent-word alphanumeric count and duration.
#[inline]
pub fn should_use_latin_unit_char_float(
    unit: &LyricCharUnit,
    is_emphasized: bool,
    reduce_motion: bool,
    latin_float_enabled: bool,
) -> bool {
    if reduce_motion || !latin_float_enabled {
        return false;
    }
    if is_cjk_ideographic_unit(&unit.ch_str) {
        return false;
    }
    let alnum_count = if unit.word_alnum_count > 0 {
        unit.word_alnum_count as usize
    } else {
        unit.ch_str.chars().filter(|c| c.is_alphanumeric()).count()
    };
    if alnum_count < 2 {
        return false;
    }
    let word_dur = unit.effective_word_dur_sec();
    if !word_dur.is_finite() {
        return false;
    }
    if is_emphasized {
        word_dur > 0.0
    } else {
        word_dur >= LATIN_LONG_WORD_FLOAT_MIN_DUR_SEC
    }
}

/// Tier-aware staggered per-character vertical float offset (negative = upward, in DIPs) for a
/// letter at normalized horizontal position `local_u` (`0.0..=1.0`) inside an English / Latin word
/// as the highlight frontier sweeps across `prog` (`0.0..=1.0`):
/// - Non-emphasized (`is_emphasized == false`): refined weak peak of `1.1..=1.6 DIP`, zero shear/stretch.
/// - Emphasized (`is_emphasized == true`): full emphasis-tier peak of `2.2..=2.8 DIP`, zero shear/stretch.
#[inline]
pub fn eval_latin_char_float_offset_with_scale(
    local_u: f32,
    prog: f32,
    base_lift_y: f32,
    word_dur_sec: f64,
    is_rtl: bool,
    is_emphasized: bool,
    lift_scale: f32,
) -> f32 {
    if prog <= 0.002 {
        return 0.0;
    }
    if prog >= 0.996 {
        return base_lift_y;
    }
    let w = eval_frontier_lift_weight(local_u, prog, is_rtl);
    let u = if is_rtl { 1.0 - local_u } else { local_u }.clamp(0.0, 1.0);
    let p = prog.clamp(0.0, 1.0);
    let dist = u - p;
    let crest_kernel = (-0.5 * (dist / 0.22) * (dist / 0.22)).exp();
    let entry_env = (p / 0.10).clamp(0.0, 1.0);
    let exit_env = ((1.0 - p) / 0.14).clamp(0.0, 1.0);
    let (min_dip, max_dip, dur_ref) = if is_emphasized {
        (
            LATIN_EMPHASIS_FLOAT_PEAK_MIN_DIP,
            LATIN_EMPHASIS_FLOAT_PEAK_MAX_DIP,
            crate::lyrics::TTML_MELISMA_MIN_DUR_SEC,
        )
    } else {
        (
            LATIN_LONG_WORD_FLOAT_PEAK_MIN_DIP,
            LATIN_LONG_WORD_FLOAT_PEAK_MAX_DIP,
            LATIN_LONG_WORD_FLOAT_MIN_DUR_SEC,
        )
    };
    let dur_boost = ((word_dur_sec - dur_ref) / 1.2).clamp(0.0, 1.0) as f32;
    let peak_dip = (min_dip + (max_dip - min_dip) * dur_boost) * lift_scale.clamp(0.0, 1.0);
    let extra_float = -peak_dip * crest_kernel * entry_env.min(exit_env);
    base_lift_y * w + extra_float
}

#[inline]
pub fn eval_latin_char_float_offset_ex(
    local_u: f32,
    prog: f32,
    base_lift_y: f32,
    word_dur_sec: f64,
    is_rtl: bool,
    is_emphasized: bool,
) -> f32 {
    eval_latin_char_float_offset_with_scale(
        local_u,
        prog,
        base_lift_y,
        word_dur_sec,
        is_rtl,
        is_emphasized,
        1.0,
    )
}

/// Evaluates non-emphasized weak staggered per-character vertical float offset (negative = upward,
/// pure incremental peak in `1.1..=1.6 DIP`, zero shear and zero stretch).
#[inline]
pub fn eval_latin_char_float_offset(
    local_u: f32,
    prog: f32,
    base_lift_y: f32,
    word_dur_sec: f64,
    is_rtl: bool,
) -> f32 {
    eval_latin_char_float_offset_ex(local_u, prog, base_lift_y, word_dur_sec, is_rtl, false)
}

/// Inspectable Plan A per-unit rendering decision (shared single source of truth for rendering
/// and QA verification across both `lyrics_latin_by_word = true` and `false`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LyricUnitVisualPlan {
    /// True when the unit is emphasized (TTML XML explicit emphasis, TTML multi-span melisma >= 0.75s,
    /// or auto-detected sustained note when `auto_emphasis == true`).
    pub is_emphasized: bool,
    /// True when this unit emits glyph glow (ALWAYS false for non-emphasized units when `non_emph_fx == None`).
    pub glow_enabled: bool,
    /// Peak emphasis/effect scale (`1.14` for emphasized units, `1.0` for non-emphasized default).
    pub peak_scale: f32,
    /// True when staggered per-character English/Latin vertical float applies to this unit.
    pub latin_char_float_enabled: bool,
    /// True when emphasis-tier vertical float (`2.2..=2.8 DIP`) is active for this unit.
    /// When `false`, English/Latin units fall back to non-emphasized weak long-word float (`1.1..=1.6 DIP`).
    pub emph_float_enabled: bool,
    /// Pure incremental upward float peak in DIPs (`0.0` if disabled, `1.1..=1.6` if weak non-emph,
    /// `2.2..=2.8` if emphasized).
    pub latin_float_peak_dip: f32,
}

/// Pure visual-effect evaluator for any `LyricCharUnit` with independent controls for explicitly
/// tagged emphasis (`tagged_fx`) vs. auto-detected sustained emphasis (`auto_fx`).
#[inline]
#[allow(clippy::too_many_arguments)]
pub fn eval_lyric_unit_visual_plan_with_fx(
    unit: &LyricCharUnit,
    auto_emphasis: bool,
    tagged_fx: LyricsEmphasisEffectConfig,
    auto_fx: LyricsEmphasisEffectConfig,
    non_emph_fx: NonEmphasisLyricsEffect,
    latin_long_word_float: bool,
    reduce_motion: bool,
) -> LyricUnitVisualPlan {
    let emph_fx = if unit.is_explicit_emphasis {
        Some(tagged_fx)
    } else if auto_emphasis && unit.is_sustained {
        Some(auto_fx)
    } else {
        None
    };
    let is_emphasized = emph_fx.is_some();
    let glow_enabled = !reduce_motion
        && match emph_fx {
            Some(fx) => fx.glow || non_emph_fx.glow(),
            None => non_emph_fx.glow(),
        };
    let peak_scale = if reduce_motion {
        1.0
    } else if emph_fx.is_some_and(|fx| fx.scale) {
        1.0 + LyricsAnimator::EMPHASIZING_SCALE_DELTA
    } else if non_emph_fx.scale() {
        1.055
    } else {
        1.0
    };
    let emph_float_enabled = !reduce_motion && emph_fx.is_some_and(|fx| fx.float_lift);
    let latin_char_float_enabled = should_use_latin_unit_char_float(
        unit,
        emph_float_enabled,
        reduce_motion,
        latin_long_word_float,
    );
    let latin_float_peak_dip = if latin_char_float_enabled {
        eval_latin_char_float_offset_ex(
            0.5,
            0.5,
            0.0,
            unit.effective_word_dur_sec(),
            false,
            emph_float_enabled,
        )
        .abs()
    } else {
        0.0
    };
    LyricUnitVisualPlan {
        is_emphasized,
        glow_enabled,
        peak_scale,
        latin_char_float_enabled,
        emph_float_enabled,
        latin_float_peak_dip,
    }
}

/// Pure Plan A visual-effect evaluator for any `LyricCharUnit` (both `word_cjk_units` and `char_units`).
#[inline]
pub fn eval_lyric_unit_visual_plan(
    unit: &LyricCharUnit,
    auto_emphasis: bool,
    non_emph_fx: NonEmphasisLyricsEffect,
    latin_long_word_float: bool,
    reduce_motion: bool,
) -> LyricUnitVisualPlan {
    eval_lyric_unit_visual_plan_with_fx(
        unit,
        auto_emphasis,
        LyricsEmphasisEffectConfig::all_on(),
        LyricsEmphasisEffectConfig::all_on(),
        non_emph_fx,
        latin_long_word_float,
        reduce_motion,
    )
}

/// Computes positive safety margin (seconds) added to lyrics-line click seeks so `acoustic_lat`
/// and decoder frame truncation never land `t_line < line.start_sec` on the prior line `i - 1`.
#[inline]
pub fn lyrics_click_seek_margin_sec(acoustic_lat_sec: f64) -> f64 {
    let lat = if acoustic_lat_sec.is_finite() {
        acoustic_lat_sec.max(0.0)
    } else {
        0.0
    };
    (lat - 0.06).max(0.025)
}

/// Evaluates `(use_vector_layer, effective_blur_sigma)` for a visible lyric line so Pass 1
/// offscreen blur pre-baking and Pass 2 rendering share 100% identical logic:
/// - Any line that is currently selected (`active_blend.target > 0.5`) OR whose attached
///   background vocal (`x-bg`) is actively singing ALWAYS renders on the crisp vector layer
///   with `effective_blur_sigma == 0.0`, never blurring out through the cached inactive bitmap.
/// - Once both main and background vocals finish and `active_blend` decays below `0.72`,
///   the line smoothly hands off to the offscreen blurred bitmap cache.
#[inline]
#[allow(clippy::too_many_arguments)]
pub fn eval_lyric_line_render_blur(
    has_word_sync: bool,
    has_bg_word_sync: bool,
    is_line_selected: bool,
    is_bg_active: bool,
    active_w: f32,
    blur_spring_val: f32,
    reduce_motion: bool,
    is_hovered: bool,
    user_scrolling: bool,
) -> (bool, f32) {
    let keep_sharp = is_line_selected || is_bg_active;
    let aw = active_w.clamp(0.0, 1.0);
    let instant_sharp_ctx = reduce_motion || is_hovered || user_scrolling;
    let use_vector_layer = if has_word_sync || has_bg_word_sync {
        keep_sharp || aw > 0.72
    } else {
        (keep_sharp && (instant_sharp_ctx || blur_spring_val <= 0.14))
            || (aw > 0.72 && (instant_sharp_ctx || blur_spring_val <= 0.12))
    };
    if use_vector_layer {
        return (true, 0.0);
    }
    let sigma = if instant_sharp_ctx {
        0.0
    } else if keep_sharp {
        // Line-synced incoming line smoothly glides from blurred -> crisp via `blur_spring`
        blur_spring_val.clamp(0.0, 6.2)
    } else {
        let handoff_raw = ((0.72 - aw) / 0.72).clamp(0.0, 1.0);
        let handoff_blur = handoff_raw * handoff_raw * (3.0 - 2.0 * handoff_raw);
        (blur_spring_val * handoff_blur).clamp(0.0, 6.2)
    };
    (false, sigma)
}

/// Computes integer-second conserved progress timestamps `(elapsed_sec, rem_sec, total_sec)` so
/// elapsed (`m:ss`) and remaining (`-m:ss`) ALWAYS flip on the exact same frame (`elapsed + rem == total`).
#[inline]
pub fn compute_conserved_progress_secs(pos_sec: f64, dur_sec: f64) -> (u64, u64, u64) {
    let total_sec = if dur_sec.is_finite() {
        dur_sec.max(0.0).round() as u64
    } else {
        0
    };
    let elapsed_sec = if pos_sec.is_finite() {
        (pos_sec.max(0.0).floor() as u64).min(total_sec)
    } else {
        0
    };
    let rem_sec = total_sec.saturating_sub(elapsed_sec);
    (elapsed_sec, rem_sec, total_sec)
}

/// Formats an integer second count as `m:ss`.
#[inline]
pub fn format_mmss_secs(total_sec: u64) -> String {
    format!("{}:{:02}", total_sec / 60, total_sec % 60)
}

/// Shared progress-bar background track color used across Lyrics view, Home mini-player,
/// and Minimal mode playback bar.
pub const PROGRESS_TRACK_BG_COLOR: Color = Color::rgba(255, 255, 255, 0.18);

/// Evaluates the unified Apple-style sinusoidal ping-pong indeterminate loading bar segment
/// `(segment_rect, alpha)` shared by Lyrics View, Home Mini-Player, and Minimal Bar while
/// `playback_loading == true`.
///
/// - Smooth sinusoidal ease (`~3.45s` full cycle at `spinner_phase += dt * 1.35`) — zero sawtooth
///   teleportation!
/// - Under `reduce_motion`, holds a steady centered segment at softened alpha `0.72`.
pub fn eval_loading_progress_segment(
    track: RectF,
    spinner_phase: f32,
    reduce_motion: bool,
) -> (RectF, f32) {
    if track.w <= 0.0 || track.h <= 0.0 {
        return (RectF::new(track.x, track.y, 0.0, track.h.max(0.0)), 0.0);
    }
    let seg_w = (track.w * 0.28)
        .clamp(24.0, (track.w * 0.55).max(24.0))
        .min(track.w);
    let (sweep, alpha) = if reduce_motion {
        (0.5f32, 0.72f32)
    } else {
        let phase = if spinner_phase.is_finite() {
            spinner_phase
        } else {
            0.0
        };
        // Smooth Apple-style ping-pong (~3.45s full cycle at spinner_phase += dt * 1.35)
        let s = ((phase * 1.35).sin() * 0.5 + 0.5).clamp(0.0, 1.0);
        let ease = s * s * (3.0 - 2.0 * s);
        (ease, 0.88f32)
    };
    let seg_x = track.x + (track.w - seg_w) * sweep;
    (RectF::new(seg_x, track.y, seg_w, track.h), alpha)
}

/// Pure geometry/opacity evaluator for [`draw_smooth_progress_fill`]: eliminates the binary
/// `ratio > 0.002` left-edge pop-in flicker by smoothly ramping BOTH width and alpha when
/// `fill_w < track.h`, joining C1-continuously at `fill_w == track.h`.
pub fn eval_smooth_progress_fill(
    track: RectF,
    ratio: f32,
    fill_color: Color,
) -> Option<(RectF, f32, Color)> {
    if track.w <= 0.0 || track.h <= 0.0 || !ratio.is_finite() || fill_color.a <= 0.001 {
        return None;
    }
    let r_clamped = ratio.clamp(0.0, 1.0);
    let fill_w = track.w * r_clamped;
    if fill_w <= 0.25 {
        return None;
    }
    if fill_w < track.h {
        let t = (fill_w / track.h).clamp(0.0, 1.0);
        let smooth_t = t * t * (3.0 - 2.0 * t);
        let draw_w = fill_w.max(track.h * smooth_t.sqrt()).min(track.w);
        let rad = (draw_w * 0.5).min(track.h * 0.5);
        let col = fill_color.with_alpha(fill_color.a * smooth_t);
        if col.a <= 0.001 {
            return None;
        }
        Some((RectF::new(track.x, track.y, draw_w, track.h), rad, col))
    } else {
        let draw_w = fill_w.min(track.w);
        let rad = (draw_w * 0.5).min(track.h * 0.5);
        Some((RectF::new(track.x, track.y, draw_w, track.h), rad, fill_color))
    }
}

/// Renders a flicker-free rounded playback progress fill on `track` using
/// [`eval_smooth_progress_fill`] so playback startup (`0:00..0:02`) ramps in smoothly instead of
/// snapping a bright white dot on/off at the left edge.
pub fn draw_smooth_progress_fill(r: &D2DRenderer, track: RectF, ratio: f32, fill_color: Color) {
    if let Some((fill_rect, radius, color)) = eval_smooth_progress_fill(track, ratio, fill_color) {
        r.fill_rounded_rect(fill_rect, radius, color);
    }
}

const BR_PILL_BTN_SZ: f32 = 32.0;
const BR_PILL_GAP: f32 = 6.0;
const BR_PILL_PAD_H: f32 = 5.0;
const BR_PILL_PAD_V: f32 = 5.0;
const BR_PILL_BTN_COUNT: usize = 4;
const BR_PILL_W: f32 = BR_PILL_PAD_H * 2.0
    + BR_PILL_BTN_SZ * BR_PILL_BTN_COUNT as f32
    + BR_PILL_GAP * (BR_PILL_BTN_COUNT as f32 - 1.0); // 156.0 DIP
const BR_PILL_H: f32 = BR_PILL_BTN_SZ + BR_PILL_PAD_V * 2.0; // 42.0 DIP

/// Computes the exact bounding rectangle of the bottom-right 4-icon floating glass controls capsule.
#[inline]
pub(crate) fn lyrics_br_pill_rect(win_rect: RectF) -> RectF {
    RectF::new(
        win_rect.right() - BR_PILL_W - 24.0,
        win_rect.bottom() - BR_PILL_H - 18.0,
        BR_PILL_W,
        BR_PILL_H,
    )
}

/// Computes the exact bounding rectangle of the floating bottom Liquid Glass control bar used
/// above custom (`lyrics_canvas` / `lyrics_webview`) lyrics stages.
#[inline]
pub fn custom_bottom_bar_rect(win_rect: RectF) -> RectF {
    let pill_w = (win_rect.w - 48.0).clamp(420.0, Theme::MINI_PLAYER_MAX_WIDTH);
    let pill_h = Theme::MINI_PLAYER_HEIGHT;
    let pill_x = win_rect.center_x() - pill_w * 0.5;
    let pill_y = win_rect.bottom() - pill_h - Theme::MINI_PLAYER_BOTTOM_MARGIN;
    RectF::new(pill_x, pill_y, pill_w, pill_h)
}

/// Complete resolved geometry for the Lyrics View left/centered stage (cover, title/artist/more,
/// scrubber, timestamps, 5-button transport row, and volume slider).
#[derive(Clone, Copy, Debug, PartialEq)]
struct LyricsStageLayout {
    right_col: RectF,
    ctrl_scale: f32,
    cov_cx: f32,
    cov_cy: f32,
    scaled_cov: f32,
    cov_rect: RectF,
    cov_radius: f32,
    placeholder_note_rect: RectF,
    meta_x: f32,
    meta_w: f32,
    title_sz: f32,
    artist_sz: f32,
    title_rect: RectF,
    dots_btn: RectF,
    artist_rect: RectF,
    prog_bar: RectF,
    time_y: f32,
    time_h: f32,
    time_sz: f32,
    elapsed_rect: RectF,
    remaining_rect: RectF,
    sz_sm: f32,
    sz_md: f32,
    sz_lg: f32,
    transport_rects: [RectF; 5],
    toggle_hover_radius: f32,
    toggle_active_dot_cy: f32,
    vol_spk_rect: RectF,
    vol_bar_rect: RectF,
    vol_hit_rect: RectF,
    show_volume: bool,
}

/// Pure, deterministic layout solver for the Lyrics View stage across all window sizes,
/// `left_enlarged` / `center_axis` preferences, and split (`center_t = 0.0`) vs centered
/// (`center_t = 1.0`) idle/no-lyrics states.
fn compute_lyrics_stage_layout(
    win_rect: RectF,
    left_enlarged: bool,
    center_axis: bool,
    center_t_raw: f32,
    cover_scale: f32,
) -> LyricsStageLayout {
    let ui_scale = ((win_rect.w / 1180.0).min(win_rect.h / 760.0)).clamp(0.88, 1.80);
    let pad_x = (36.0 * ui_scale).clamp(28.0, 76.0);
    let center_t = center_t_raw.clamp(0.0, 1.0);
    let br_pill = lyrics_br_pill_rect(win_rect);

    // Reserve 68 DIP bottom guard when centered so the stack NEVER collides with `BR_PILL`
    // (`win_h - 60`) or `bottom_pill_hotzone` (`win_h - 46`), while keeping 40 DIP in split mode.
    let bottom_guard = 40.0 + 28.0 * center_t;
    let left_col_h = (win_rect.h - 58.0 - bottom_guard).max(180.0);

    let (left_col, right_col) = if center_axis {
        let left_half_x = win_rect.x + pad_x;
        let left_half_w = (win_rect.center_x() - 24.0 - left_half_x).max(220.0);
        let lc = RectF::new(left_half_x, win_rect.y + 58.0, left_half_w, left_col_h);
        let rc = RectF::new(
            win_rect.center_x(),
            win_rect.y + 54.0,
            (win_rect.right() - win_rect.center_x() - pad_x * 0.75).max(240.0),
            (win_rect.h - 108.0).max(200.0),
        );
        (lc, rc)
    } else {
        let left_w = if left_enlarged {
            (win_rect.w * 0.46).clamp(340.0, 920.0)
        } else {
            (win_rect.w * 0.43).clamp(300.0, 860.0)
        };
        let lc = RectF::new(
            win_rect.x + pad_x,
            win_rect.y + 58.0,
            (left_w - pad_x * 1.35).max(220.0),
            left_col_h,
        );
        let rc = RectF::new(
            win_rect.x + left_w + 8.0,
            win_rect.y + 54.0,
            (win_rect.w - left_w - pad_x * 0.85 - 8.0).max(260.0),
            (win_rect.h - 108.0).max(200.0),
        );
        (lc, rc)
    };

    // Clamp `ctrl_scale` uniformly for BOTH `left_enlarged == true` and `false` (Defect 2E).
    let avail_h = (left_col.h - 8.0).max(172.0);
    let base_ctrl_scale = if left_enlarged {
        (ui_scale * 1.14).clamp(0.84, 1.62)
    } else {
        ui_scale.clamp(0.82, 1.45)
    };
    let max_ctrl_scale = ((avail_h - 170.0) / 225.0).clamp(0.76, 1.62);
    let ctrl_scale = base_ctrl_scale.min(max_ctrl_scale);

    // Exact title / artist / scrubber / volume row heights (Defects 2B & 2C).
    let title_sz = (19.5 * ctrl_scale).clamp(17.0, 28.0);
    let artist_sz = (15.0 * ctrl_scale).clamp(13.5, 21.0);
    let title_h = title_sz + 8.0;
    let artist_h = artist_sz + 8.0;
    let title_step = (title_h + 2.0).max(26.0 * ctrl_scale);
    let artist_step = (artist_h + 6.0).max(28.0 * ctrl_scale);
    let gap_below_cov = (20.0 * ctrl_scale).clamp(14.0, 32.0);

    let prog_bar_h = (16.0 * ctrl_scale).clamp(14.0, 22.0);
    let time_gap = (2.0 * ctrl_scale).max(2.0);
    let time_h = (16.0 * ctrl_scale).clamp(14.0, 20.0);
    let time_sz = (11.2 * ctrl_scale).clamp(11.0, 14.5);
    let time_to_ctrl_gap = (6.0 * ctrl_scale).max(4.0);
    let scrub_step = prog_bar_h + time_gap + time_h + time_to_ctrl_gap;

    let spk_sz = (15.5 * ctrl_scale).clamp(14.0, 20.0);
    let vol_row_h = (22.0 * ctrl_scale).clamp(20.0, 30.0);

    // Upper-bound transport row height to derive `max_cov`, then refine exact row height.
    let sz_sm_nom = (32.0 * ctrl_scale).clamp(26.0, 44.0);
    let sz_lg_nom = (48.0 * ctrl_scale).clamp(40.0, 68.0);
    let ctrl_row_top_pad = 4.0f32;
    let ctrl_row_bot_pad = (6.0 * ctrl_scale).max(5.0);
    let dot_off_nom = (sz_sm_nom * 0.53).max(sz_sm_nom * 0.44 + 3.2);
    let ctrl_row_h_est = (ctrl_row_top_pad
        + sz_lg_nom * 0.5
        + (sz_lg_nom * 0.5).max(dot_off_nom + 2.5)
        + ctrl_row_bot_pad)
        .max(52.0 * ctrl_scale);

    let controls_h_est =
        gap_below_cov + title_step + artist_step + scrub_step + ctrl_row_h_est + vol_row_h;
    let max_cov_for_h = (avail_h - controls_h_est).max(140.0);
    let split_cov = if left_enlarged {
        (left_col.w * 0.90)
            .min(left_col.h * 0.62)
            .clamp(160.0, 700.0)
    } else {
        (left_col.w * 0.86)
            .min(left_col.h * 0.54)
            .clamp(160.0, 620.0)
    };
    // When centered (no lyrics visible), size cover against the full window width rather than
    // the invisible split-mode left column so small/near-square windows keep a generous cover!
    let centered_cov = (win_rect.w * 0.62)
        .min(max_cov_for_h)
        .clamp(180.0, 680.0);
    let base_cov = split_cov * (1.0 - center_t) + centered_cov * center_t;
    let cov_cx = left_col.center_x() * (1.0 - center_t) + win_rect.center_x() * center_t;
    let max_cov_w = left_col.w * (1.0 - center_t) + (win_rect.w * 0.72) * center_t;
    let mut max_cov = base_cov
        .min(max_cov_for_h)
        .min(max_cov_w.max(160.0));

    // Only cap horizontally against `br_pill` when the centered stack actually reaches down to `br_pill.y`.
    let est_stack_top = (left_col.center_y() - (max_cov + controls_h_est) * 0.5).max(left_col.y + 4.0);
    let est_stack_bot = est_stack_top + max_cov + controls_h_est;
    if center_t > 0.5 && est_stack_bot > br_pill.y - 2.0 {
        let horiz_cap = ((br_pill.x - 16.0 - cov_cx) * 2.0).max(140.0);
        max_cov = max_cov.min(horiz_cap);
    }

    // Defect 2A: scale & bound the 5-button transport row strictly within `[meta_x, meta_x + meta_w]`.
    let meta_w = max_cov;
    let meta_x = cov_cx - meta_w * 0.5;
    let row_fit = (meta_w / 248.0).clamp(0.74, 1.0);
    let sz_sm = (32.0 * ctrl_scale * row_fit).clamp(24.0, 44.0);
    let sz_md = (40.0 * ctrl_scale * row_fit).clamp(30.0, 56.0);
    let sz_lg = (48.0 * ctrl_scale * row_fit).clamp(36.0, 68.0);

    let max_outer = (meta_w * 0.5 - sz_sm * 0.5).max(0.0);
    let min_outer_needed = sz_lg * 0.5 + sz_md + sz_sm * 0.5 + 8.0;
    let outer_dx = if max_outer >= min_outer_needed {
        (meta_w * 0.44).clamp(min_outer_needed, max_outer.min(210.0))
    } else {
        max_outer
    };
    let min_inner = sz_lg * 0.5 + sz_md * 0.5 + 3.0;
    let max_inner = (outer_dx - sz_md * 0.5 - sz_sm * 0.5 - 3.0).max(min_inner);
    let inner_dx = (outer_dx * 0.50).clamp(min_inner, max_inner);

    // Defect 2D: hover glass circle (`sz_sm * 0.44`) stays strictly clear of active white dot.
    let toggle_hover_radius = sz_sm * 0.44;
    let toggle_dot_dy = (sz_sm * 0.53).max(toggle_hover_radius + 3.2);
    let ctrl_half_top = sz_lg * 0.5;
    let ctrl_half_bot = (sz_lg * 0.5).max(toggle_dot_dy + 2.5);
    let ctrl_row_h =
        (ctrl_row_top_pad + ctrl_half_top + ctrl_half_bot + ctrl_row_bot_pad).max(48.0 * ctrl_scale);

    let exact_controls_h =
        gap_below_cov + title_step + artist_step + scrub_step + ctrl_row_h + vol_row_h;
    let total_stack_h = max_cov + exact_controls_h;
    let stack_top = (left_col.center_y() - total_stack_h * 0.5).max(left_col.y + 4.0);
    let cov_cy = stack_top + max_cov * 0.5;
    let scaled_cov = max_cov * cover_scale;
    let cov_radius = (16.0 * ctrl_scale).clamp(14.0, 24.0);
    let cov_rect = RectF::new(
        cov_cx - scaled_cov * 0.5,
        cov_cy - scaled_cov * 0.5,
        scaled_cov,
        scaled_cov,
    );

    // Defect 2F: cap idle placeholder MusicNote size so strokes never turn hairline next to huge noteheads.
    let note_sz = (scaled_cov * 0.34).clamp(44.0, 96.0);
    let placeholder_note_rect = RectF::new(
        cov_rect.center_x() - note_sz * 0.5,
        cov_rect.center_y() - note_sz * 0.5,
        note_sz,
        note_sz,
    );

    let title_y = cov_cy + max_cov * 0.5 + gap_below_cov;
    let dots_sz = (30.0 * ctrl_scale).clamp(28.0, 38.0);
    let text_w = (meta_w - dots_sz - 10.0).max(40.0);
    let title_rect = RectF::new(meta_x, title_y, text_w, title_h);
    let artist_y = title_y + title_step;
    let artist_rect = RectF::new(meta_x, artist_y, text_w, artist_h);
    // Defect 2C: center `•••` button vertically against the title+artist block.
    let dots_y = title_y + ((title_step + artist_h) - dots_sz) * 0.5;
    let dots_btn = RectF::new(meta_x + meta_w - dots_sz, dots_y, dots_sz, dots_sz);

    let prog_y = artist_y + artist_step;
    let prog_bar = RectF::new(meta_x, prog_y, meta_w, prog_bar_h);
    let time_y = prog_y + prog_bar_h + time_gap;
    let time_bottom = time_y + time_h;
    let time_box_w = (meta_w * 0.44).clamp(52.0, 84.0);
    let elapsed_rect = RectF::new(meta_x, time_y, time_box_w, time_h);
    let remaining_rect = RectF::new(meta_x + meta_w - time_box_w, time_y, time_box_w, time_h);

    // Defect 2B: `Play` button strictly clears timestamps (`>= time_bottom + sz_lg * 0.5 + 4.0`).
    let ctrl_cy = (time_bottom + ctrl_row_top_pad + ctrl_half_top)
        .max(prog_y + scrub_step + ctrl_half_top);
    let toggle_active_dot_cy = ctrl_cy + toggle_dot_dy;

    let transport_rects = [
        RectF::new(cov_cx - outer_dx - sz_sm * 0.5, ctrl_cy - sz_sm * 0.5, sz_sm, sz_sm),
        RectF::new(cov_cx - inner_dx - sz_md * 0.5, ctrl_cy - sz_md * 0.5, sz_md, sz_md),
        RectF::new(cov_cx - sz_lg * 0.5, ctrl_cy - sz_lg * 0.5, sz_lg, sz_lg),
        RectF::new(cov_cx + inner_dx - sz_md * 0.5, ctrl_cy - sz_md * 0.5, sz_md, sz_md),
        RectF::new(cov_cx + outer_dx - sz_sm * 0.5, ctrl_cy - sz_sm * 0.5, sz_sm, sz_sm),
    ];

    let vol_y = ctrl_cy + ctrl_half_bot + ctrl_row_bot_pad;
    let vol_spk_rect = RectF::new(meta_x, vol_y + 2.0, spk_sz, spk_sz);
    let vx = meta_x + spk_sz + 9.0;
    let vw = (meta_w - spk_sz - 13.0).max(60.0);
    let vh = (5.0 * ctrl_scale).clamp(4.0, 8.0);
    let vol_bar_rect = RectF::new(vx, vol_y + spk_sz * 0.5 - vh * 0.5 + 2.0, vw, vh);
    let vol_hit_rect = RectF::new(vx, vol_y - 2.0, vw, vol_row_h);
    let show_volume = vol_hit_rect.bottom() <= win_rect.bottom() - bottom_guard + 10.0;

    LyricsStageLayout {
        right_col,
        ctrl_scale,
        cov_cx,
        cov_cy,
        scaled_cov,
        cov_rect,
        cov_radius,
        placeholder_note_rect,
        meta_x,
        meta_w,
        title_sz,
        artist_sz,
        title_rect,
        dots_btn,
        artist_rect,
        prog_bar,
        time_y,
        time_h,
        time_sz,
        elapsed_rect,
        remaining_rect,
        sz_sm,
        sz_md,
        sz_lg,
        transport_rects,
        toggle_hover_radius,
        toggle_active_dot_cy,
        vol_spk_rect,
        vol_bar_rect,
        vol_hit_rect,
        show_volume,
    }
}

/// Evaluates whether an individual lyric line's translation should be rendered under the active
/// global toggle and optional precomputed [`crate::lyrics::TradZhTranslationFilter`].
#[inline]
fn should_render_line_translation(
    show_trans: bool,
    trad_filter: Option<&crate::lyrics::TradZhTranslationFilter>,
    line: &crate::lyrics::LyricLine,
) -> bool {
    if !show_trans || line.translation.is_none() {
        return false;
    }
    !trad_filter.is_some_and(|f| f.should_hide_line(line))
}

/// Evaluates restrained, tightly localized CJK frontier wave motion `(center_lift_y, shear_m12)`
/// for a CJK / ideographic character at sweep progress `prog` (`0.0..=1.0`).
///
/// - When `cjk_wave_enabled == false`, returns `(lift_y, 0.0)` with ZERO distortion!
/// - When enabled, applies ONLY a subtle localized frontier tilt (`|shear_m12| <= 0.036`,
///   ~25% of legacy `0.14`) tightly concentrated around the immediate sweep frontier
///   (`sigma = 0.24`), with ZERO horizontal or vertical stretching (`M11 == M22`).
#[inline]
pub fn eval_restrained_cjk_wave_motion(
    lift_y: f32,
    glyph_w: f32,
    prog: f32,
    is_rtl: bool,
    cjk_wave_enabled: bool,
) -> (f32, f32) {
    if !cjk_wave_enabled {
        return (lift_y, 0.0);
    }
    if prog <= 0.0 {
        return (0.0, 0.0);
    }
    if prog >= 0.995 {
        return (lift_y, 0.0);
    }
    let p = prog.clamp(0.0, 1.0);
    let dist = p - 0.50;
    let sigma = CJK_LOCALIZED_WAVE_SIGMA;
    let kernel = (-0.5 * (dist / sigma) * (dist / sigma)).exp();
    let edge_env = (p / 0.14).clamp(0.0, 1.0) * ((1.0 - p) / 0.14).clamp(0.0, 1.0);
    let local_env = kernel * edge_env;

    // C1-continuous lift curve (0 -> lift_y) with zero step discontinuity at entry
    let smooth_p = p * p * (3.0 - 2.0 * p);
    let center_lift = lift_y * smooth_p;

    let raw_slope = (-lift_y / glyph_w.max(20.0)) * 0.52 * local_env;
    let signed_shear = if is_rtl { -raw_slope } else { raw_slope };
    let shear_m12 = signed_shear.clamp(
        -CJK_LOCALIZED_WAVE_MAX_SHEAR,
        CJK_LOCALIZED_WAVE_MAX_SHEAR,
    );
    (center_lift, shear_m12)
}

#[derive(Clone, Debug)]
pub enum LyricsHitAction {
    CloseLyrics,
    ToggleFullscreen,
    WinMinimize,
    WinToggleMaximize,
    WinClose,
    SeekToSec(f64),
    ScrubProgressBar(RectF),
    ScrubVolumeBar(RectF),
    TogglePlayPause,
    PrevTrack,
    NextTrack,
    ToggleShuffle,
    ToggleRepeat,
    CycleLyricsSource,
    ImportLocalLyrics,
    ToggleTranslation,
    OpenTranslationMenu(RectF),
    ToggleFreeBlur,
    ToggleImmersiveMode,
    OpenMoreMenu(RectF),
    OpenListenTogether,
    NudgeLyricsOffset(f64),
    ResetLyricsOffset,
    ToggleLyricsVisible,
    ToggleLyricsQueue,
    JumpLyricsQueueIndex(usize),
    OpenComments,
    Swallow,
}

/// Minimum edge fade required before a lyric line becomes hoverable or clickable.
/// Prevents nearly-invisible edge-faded lines from hijacking pointer clicks or hover pills.
pub const LYRIC_HIT_MIN_EDGE_FADE: f32 = 0.25;

/// Top and bottom per-pixel smoothstep fade band heights (DIP) for the synced lyrics column.
pub const LYRIC_TOP_FADE_DIP: f32 = 68.0;
pub const LYRIC_BOT_FADE_DIP: f32 = 92.0;
/// Minimum width/height (DIP) of a clipped lyric hit pill required to register interaction.
pub const LYRIC_HIT_MIN_EXTENT_DIP: f32 = 8.0;

/// Duration (seconds) of the match-success Gaussian blur reveal transition (`0.0 -> 1.0`).
pub const LYRICS_REVEAL_DURATION_SEC: f32 = 0.46;
/// Duration (seconds) of the loading 3-dots shrink + fade exit animation (`1.0 -> 0.0`).
pub const LOADING_DOTS_EXIT_DURATION_SEC: f32 = 0.18;
/// Peak extra Gaussian blur delta (DIP) applied at the start of match-success reveal.
pub const LYRICS_REVEAL_MAX_EXTRA_BLUR_DIP: f32 = 8.0;
/// Peak vertical upward glide offset (DIP) at the start of match-success reveal (`16.0 -> 0.0`).
pub const LYRICS_REVEAL_MAX_SLIDE_DY_DIP: f32 = 16.0;

/// Height (DIP) of the bottom-center hover hotzone for the auto-hiding home-indicator pill.
pub const BOTTOM_PILL_HOTZONE_H: f32 = 46.0;
/// Horizontal guard clearance (DIP) separating the bottom pill hotzone from the left-column
/// volume slider area and the bottom-right floating glass controls capsule.
pub const BOTTOM_PILL_GUARD_GAP: f32 = 12.0;
/// Idle auto-hide timeout (seconds) for the bottom-center home-indicator pill.
pub const BOTTOM_PILL_IDLE_HIDE_SEC: f32 = 2.4;
/// Minimum `bottom_pill_alpha` required before the bottom pill accepts clicks (strict safety
/// threshold preventing blind mis-clicks from closing the Lyrics page).
pub const BOTTOM_PILL_CLICK_ALPHA_THRESHOLD: f32 = 0.15;

/// Computes the effective visible interactive clip rect of the lyrics column, strictly below
/// the unified top-bar / window-controls strip (`TOP_BAR_Y + TOP_BAR_H + 6.0`) and clamped
/// inside `win_rect`.
#[inline]
pub fn lyrics_column_clip_rect(win_rect: RectF, right_col: RectF) -> RectF {
    let top_guard = win_rect.y + Theme::TOP_BAR_Y + Theme::TOP_BAR_H + 6.0;
    let x0 = right_col.x.max(win_rect.x);
    let y0 = right_col.y.max(top_guard);
    let x1 = right_col.right().min(win_rect.right());
    let y1 = right_col.bottom().min(win_rect.bottom());
    RectF::new(x0, y0, (x1 - x0).max(0.0), (y1 - y0).max(0.0))
}

/// Intersects a lyric line's raw `hit_pill` with the lyrics column's visible clip rect.
/// Returns `None` when the intersection is empty or too thin (`w < 8.0 || h < 8.0`).
#[inline]
pub fn clip_lyric_hit_pill(hit_pill: RectF, col_clip: RectF) -> Option<RectF> {
    if col_clip.w <= 0.0 || col_clip.h <= 0.0 || hit_pill.w <= 0.0 || hit_pill.h <= 0.0 {
        return None;
    }
    let x0 = hit_pill.x.max(col_clip.x);
    let y0 = hit_pill.y.max(col_clip.y);
    let x1 = hit_pill.right().min(col_clip.right());
    let y1 = hit_pill.bottom().min(col_clip.bottom());
    let w = x1 - x0;
    let h = y1 - y0;
    if w >= LYRIC_HIT_MIN_EXTENT_DIP && h >= LYRIC_HIT_MIN_EXTENT_DIP {
        Some(RectF::new(x0, y0, w, h))
    } else {
        None
    }
}

/// Single-source-of-truth interactive hit rect for a lyric row shared by Pass 1 (hover blur
/// suppression) and Pass 2 (hover pill rendering + `SeekToSec` hit-zone registration):
/// - Rejects heavily edge-faded lines (`edge_fade < 0.25`).
/// - Strictly clips the raw `hit_pill` to `col_clip` via `clip_lyric_hit_pill`.
#[inline]
pub fn effective_lyric_hit_rect(
    hit_pill: RectF,
    col_clip: RectF,
    edge_fade: f32,
) -> Option<RectF> {
    if !edge_fade.is_finite() || edge_fade < LYRIC_HIT_MIN_EDGE_FADE {
        return None;
    }
    clip_lyric_hit_pill(hit_pill, col_clip)
}

/// Evaluates per-dot `(dy_dip, radius_dip, alpha)` for the 3-dot lyrics loading indicator.
/// - Normal mode: smooth continuous left-to-right breathing wave with shrink + fade out on `exit_env`.
/// - `reduce_motion == true`: 3 gentle steady static dots (zero vertical wave oscillation).
#[inline]
pub fn eval_loading_dots_state(
    phase: f32,
    exit_env: f32,
    reduce_motion: bool,
) -> [(f32, f32, f32); 3] {
    if !exit_env.is_finite() || exit_env <= 0.005 {
        return [(0.0, 0.0, 0.0); 3];
    }
    let env = exit_env.clamp(0.0, 1.0);
    let env_smooth = env * env * (3.0 - 2.0 * env);
    let scale_env = 0.35 + 0.65 * env_smooth;
    if reduce_motion {
        let dot = (0.0, 6.2 * scale_env, 0.52 * env_smooth);
        return [dot, dot, dot];
    }
    let mut out = [(0.0f32, 0.0f32, 0.0f32); 3];
    for (d, slot) in out.iter_mut().enumerate() {
        let w_sin = (phase - (d as f32) * 0.85).sin();
        let breath = 0.5 + 0.5 * w_sin;
        let breath_smooth = breath * breath * (3.0 - 2.0 * breath);
        let dy = -w_sin * 3.2 * env_smooth;
        let rad = (5.4 + 2.4 * breath_smooth) * scale_env;
        let alpha = (0.28 + 0.62 * breath_smooth) * env_smooth;
        *slot = (dy, rad, alpha);
    }
    out
}

/// Evaluates `(eased, extra_blur_dip, opacity_mul, slide_dy_dip)` for the match-success
/// blur reveal transition (`progress: 0.0..=1.0`, ease-out cubic).
/// Snaps immediately to `(1.0, 0.0, 1.0, 0.0)` when `reduce_motion == true`.
#[inline]
pub fn eval_lyrics_reveal_params(progress: f32, reduce_motion: bool) -> (f32, f32, f32, f32) {
    if reduce_motion || !progress.is_finite() || progress >= 0.995 {
        return (1.0, 0.0, 1.0, 0.0);
    }
    let t = progress.clamp(0.0, 1.0);
    let inv = 1.0 - t;
    let eased = 1.0 - inv * inv * inv; // ease-out cubic
    let rem = (1.0 - eased).clamp(0.0, 1.0);
    let extra_blur = rem * LYRICS_REVEAL_MAX_EXTRA_BLUR_DIP;
    let opacity_mul = eased.clamp(0.0, 1.0);
    let slide_dy = rem * LYRICS_REVEAL_MAX_SLIDE_DY_DIP;
    (eased, extra_blur, opacity_mul, slide_dy)
}

/// Combines a lyric line's steady-state `(use_vector_layer, base_sigma)` with the match-success
/// reveal's `extra_blur_dip`:
/// - While `extra_blur_dip > 0.25` (and `!reduce_motion`), routes every visible line (including
///   the active focal line) through the offscreen Gaussian blur path with `base_sigma + extra_blur`
///   so lines smoothly sharpen down to their target blur (`0.0` active, depth blur surrounding).
/// - Once `extra_blur_dip <= 0.25` or under `reduce_motion`, preserves exact steady-state rendering.
#[inline]
pub fn apply_reveal_extra_blur(
    use_vector_layer: bool,
    base_sigma: f32,
    extra_blur_dip: f32,
    reduce_motion: bool,
) -> (bool, f32) {
    if reduce_motion || !extra_blur_dip.is_finite() || extra_blur_dip <= 0.25 {
        return (use_vector_layer, base_sigma);
    }
    let total_sigma = (base_sigma.max(0.0) + extra_blur_dip).min(13.5);
    (false, total_sigma)
}

/// Computes the visual capsule rect for the iPadOS-style bottom-center white home-indicator pill
/// (`width ~138 DIP` clamped on narrow windows, `height 5.0 DIP`, full radius `2.5 DIP`,
/// horizontally centered at `win_rect.center_x()`, positioned `11.0 DIP` above `win_rect.bottom()`).
#[inline]
pub fn bottom_pill_visual_rect(win_rect: RectF) -> RectF {
    if win_rect.w <= 0.0 || win_rect.h <= 0.0 {
        return RectF::default();
    }
    let pill_w = (win_rect.w * 0.26)
        .clamp(88.0, 138.0)
        .min((win_rect.w - 48.0).max(40.0));
    let pill_h = 5.0f32;
    let margin_bottom = 11.0f32;
    RectF::new(
        win_rect.center_x() - pill_w * 0.5,
        (win_rect.bottom() - margin_bottom - pill_h).max(win_rect.y),
        pill_w,
        pill_h,
    )
}

/// Computes the bottom-center hover hotzone (`height ~46 DIP`, anchored at `win_rect.bottom()`)
/// for the permanently auto-hiding home-indicator pill, strictly avoiding both the left-column
/// volume slider area (`hotzone.x >= left_col_right + 12.0`) and the bottom-right floating
/// controls capsule (`hotzone.right() <= right_capsule_left - 12.0`).
#[inline]
pub fn bottom_pill_hotzone_rect(
    win_rect: RectF,
    left_col_right: f32,
    right_capsule_left: f32,
) -> RectF {
    if win_rect.w <= 0.0 || win_rect.h <= 0.0 {
        return RectF::default();
    }
    let pill = bottom_pill_visual_rect(win_rect);
    let desired_pad = 48.0f32;
    let desired_x0 = (pill.x - desired_pad).max(win_rect.x);
    let desired_x1 = (pill.right() + desired_pad).min(win_rect.right());

    let left_guard = (left_col_right + BOTTOM_PILL_GUARD_GAP).max(win_rect.x);
    let right_guard = (right_capsule_left - BOTTOM_PILL_GUARD_GAP).min(win_rect.right());

    let x0 = desired_x0.max(left_guard);
    let x1 = desired_x1.min(right_guard);
    let hz_h = BOTTOM_PILL_HOTZONE_H.min(win_rect.h);
    let hz_y = (win_rect.bottom() - hz_h).max(win_rect.y);

    if x1 > x0 {
        RectF::new(x0, hz_y, x1 - x0, hz_h)
    } else {
        RectF::new(left_guard, hz_y, 0.0, hz_h)
    }
}

/// Evaluates target opacity (`0.0` or `1.0`) for the permanently auto-hiding bottom-center
/// home-indicator pill (strictly independent of `immersive_mode`).
#[inline]
pub fn eval_bottom_pill_target(hotzone: RectF, mouse: (f32, f32), idle_sec: f32) -> f32 {
    if hotzone.w <= 0.5
        || hotzone.h <= 0.5
        || !idle_sec.is_finite()
        || idle_sec > BOTTOM_PILL_IDLE_HIDE_SEC
    {
        return 0.0;
    }
    if hotzone.contains(mouse.0, mouse.1) {
        1.0
    } else {
        0.0
    }
}

/// Computes the generous clickable hit rect around the bottom-center home-indicator pill
/// (`height ~28 DIP`, clamped inside `hotzone`). Returns `None` whenever `bottom_pill_alpha <= 0.15`
/// so invisible/barely-visible pills never trigger accidental close clicks.
#[inline]
pub fn bottom_pill_click_rect(
    win_rect: RectF,
    hotzone: RectF,
    bottom_pill_alpha: f32,
) -> Option<RectF> {
    if !bottom_pill_alpha.is_finite()
        || bottom_pill_alpha <= BOTTOM_PILL_CLICK_ALPHA_THRESHOLD
        || hotzone.w <= 0.5
        || hotzone.h <= 0.5
    {
        return None;
    }
    let pill = bottom_pill_visual_rect(win_rect);
    let desired = RectF::new(
        pill.x - 14.0,
        pill.center_y() - 14.0,
        pill.w + 28.0,
        28.0,
    );
    let x0 = desired.x.max(hotzone.x);
    let y0 = desired.y.max(hotzone.y);
    let x1 = desired.right().min(hotzone.right());
    let y1 = desired.bottom().min(hotzone.bottom());
    if x1 - x0 >= 16.0 && y1 - y0 >= 12.0 {
        Some(RectF::new(x0, y0, x1 - x0, y1 - y0))
    } else {
        None
    }
}

/// Evaluates target visibility (`[top_left, top_right, bottom_left, bottom_right]`) for peripheral
/// chrome on the Lyrics overlay when「沉浸模式」is enabled:
/// - All four corners fade out cleanly unless the pointer recently moved near that specific corner.
/// - Core playback controls, album artwork, synced lyrics, and flowing aurora background remain 100% visible.
pub fn eval_immersive_corner_targets(
    win_rect: RectF,
    mouse: (f32, f32),
    idle_sec: f32,
    immersive: bool,
    force_visible: bool,
) -> [f32; 4] {
    if !immersive || force_visible {
        return [1.0, 1.0, 1.0, 1.0];
    }
    if idle_sec > 2.4 {
        return [0.0, 0.0, 0.0, 0.0];
    }
    let (mx, my) = mouse;
    let in_tl = mx >= win_rect.x - 4.0
        && mx <= win_rect.x + 170.0
        && my >= win_rect.y - 4.0
        && my <= win_rect.y + 104.0;
    let in_tr = mx >= win_rect.right() - 320.0
        && mx <= win_rect.right() + 4.0
        && my >= win_rect.y - 4.0
        && my <= win_rect.y + 104.0;
    let in_bl = mx >= win_rect.x - 4.0
        && mx <= win_rect.x + 360.0
        && my >= win_rect.bottom() - 96.0
        && my <= win_rect.bottom() + 4.0;
    let in_br = mx >= win_rect.right() - 520.0
        && mx <= win_rect.right() + 4.0
        && my >= win_rect.bottom() - 108.0
        && my <= win_rect.bottom() + 4.0;
    [
        if in_tl { 1.0 } else { 0.0 },
        if in_tr { 1.0 } else { 0.0 },
        if in_bl { 1.0 } else { 0.0 },
        if in_br { 1.0 } else { 0.0 },
    ]
}

/// Resolved visual styling for the Lyrics view Shuffle & Repeat transport toggles.
/// Enforces Apple Music's clean monochromatic aesthetic over the aurora backdrop:
/// - NEVER uses `Theme::accent()` or any red fill/tint on Shuffle or Repeat.
/// - Inactive (`Off`) = muted gray icon.
/// - Active (`Shuffle On`, `RepeatMode::All`, `RepeatMode::One`) = bright white (`#FFFFFF`) icon
///   with a subtle white indicator dot underneath; hover adds a soft neutral white glass halo only.
#[derive(Clone, Copy, Debug, PartialEq)]
struct LyricsTransportToggleVisual {
    icon: SfIcon,
    icon_color: Color,
    hover_glass_fill: Option<Color>,
    hover_glass_rim: Option<Color>,
    active_dot_color: Option<Color>,
}

#[inline]
const fn effective_lyrics_repeat_mode(
    repeat_mode: crate::backends::RepeatMode,
    repeat_on: bool,
) -> crate::backends::RepeatMode {
    match repeat_mode {
        crate::backends::RepeatMode::Off if repeat_on => crate::backends::RepeatMode::All,
        other => other,
    }
}

#[inline]
const fn build_lyrics_transport_toggle_visual(
    icon: SfIcon,
    is_active: bool,
    hovered: bool,
    pressed: bool,
) -> LyricsTransportToggleVisual {
    const MUTED_GRAY_IDLE: Color = Color::rgba(255, 255, 255, 0.58);
    const MUTED_GRAY_HOVER: Color = Color::rgba(255, 255, 255, 0.88);
    const BRIGHT_WHITE_ACTIVE: Color = Color::rgb(255, 255, 255);
    const ACTIVE_DOT_WHITE: Color = Color::rgba(255, 255, 255, 0.94);

    let icon_color = if is_active {
        BRIGHT_WHITE_ACTIVE
    } else if hovered {
        MUTED_GRAY_HOVER
    } else {
        MUTED_GRAY_IDLE
    };

    let (hover_glass_fill, hover_glass_rim) = if hovered {
        let fill_alpha = match (is_active, pressed) {
            (true, true) => 0.21,
            (true, false) => 0.15,
            (false, true) => 0.17,
            (false, false) => 0.11,
        };
        let rim_alpha = if is_active { 0.18 } else { 0.14 };
        (
            Some(Color::rgba(255, 255, 255, fill_alpha)),
            Some(Color::rgba(255, 255, 255, rim_alpha)),
        )
    } else {
        (None, None)
    };

    let active_dot_color = if is_active {
        Some(ACTIVE_DOT_WHITE)
    } else {
        None
    };

    LyricsTransportToggleVisual {
        icon,
        icon_color,
        hover_glass_fill,
        hover_glass_rim,
        active_dot_color,
    }
}

#[inline]
const fn eval_lyrics_shuffle_visual(
    shuffle_on: bool,
    hovered: bool,
    pressed: bool,
) -> LyricsTransportToggleVisual {
    build_lyrics_transport_toggle_visual(SfIcon::Shuffle, shuffle_on, hovered, pressed)
}

#[inline]
const fn eval_lyrics_repeat_visual(
    repeat_mode: crate::backends::RepeatMode,
    repeat_on: bool,
    hovered: bool,
    pressed: bool,
) -> LyricsTransportToggleVisual {
    let mode = effective_lyrics_repeat_mode(repeat_mode, repeat_on);
    let icon = if mode.is_one() {
        SfIcon::RepeatOne
    } else {
        SfIcon::Repeat
    };
    build_lyrics_transport_toggle_visual(icon, mode.is_active(), hovered, pressed)
}

#[derive(Clone, Debug)]
pub struct LyricsHitZone {
    pub rect: RectF,
    pub action: LyricsHitAction,
    pub line_idx: Option<usize>,
}

#[derive(Clone, Copy, Debug)]
pub struct DisjointUnitCell {
    pub raw_rect: RectF,
    pub glyph_rect: RectF,
    pub clip_rect: RectF,
}

/// Precomputed mapping from a shaped [`GlyphCluster`] to its owning [`LyricCharUnit`].
/// Computed once when a visible line is shaped/measured — never per frame.
#[derive(Clone, Copy, Debug)]
struct ClusterUnitBinding {
    unit_idx: u32,
    cell_idx: u16,
    local_u: f32,
    non_ws_count: u16,
    is_whitespace: bool,
    /// Contiguous non-whitespace unit slice of the enclosing word (used to lock RTL cursive runs
    /// so connected letters always share one `(lift, scale)` and never detach).
    rtl_word_start: u32,
    rtl_word_end: u32,
}

/// Partitions character/word hit-test rectangles into mathematically disjoint clip cells per visual row
/// and clamps vertical row boundaries at midpoints between adjacent wrapped rows so neither neighbor
/// characters nor wrapped lines ever bleed or overlap while lifting or animating.
pub fn build_disjoint_unit_cells(unit_rects: &[Vec<RectF>]) -> Vec<Vec<DisjointUnitCell>> {
    let mut out: Vec<Vec<DisjointUnitCell>> = vec![Vec::new(); unit_rects.len()];
    let mut flat: Vec<(usize, RectF)> = Vec::new();
    for (u_idx, rects) in unit_rects.iter().enumerate() {
        for &rc in rects {
            if rc.w > 0.05 && rc.h > 0.05 {
                flat.push((u_idx, rc));
            }
        }
    }
    if flat.is_empty() {
        return out;
    }

    flat.sort_by(|a, b| {
        a.1.center_y()
            .total_cmp(&b.1.center_y())
            .then_with(|| a.1.x.total_cmp(&b.1.x))
    });

    let mut rows: Vec<Vec<(usize, RectF)>> = Vec::new();
    for item in flat {
        let rc = item.1;
        if let Some(last_row) = rows.last_mut() {
            let ref_rc = last_row[0].1;
            let row_tol = (ref_rc.h.min(rc.h) * 0.45).max(4.0);
            if (rc.center_y() - ref_rc.center_y()).abs() <= row_tol {
                last_row.push(item);
                continue;
            }
        }
        rows.push(vec![item]);
    }

    let row_bounds: Vec<(f32, f32)> = rows
        .iter()
        .map(|row| {
            let top = row.iter().map(|x| x.1.y).fold(f32::INFINITY, f32::min);
            let bot = row
                .iter()
                .map(|x| x.1.bottom())
                .fold(f32::NEG_INFINITY, f32::max);
            (top, bot)
        })
        .collect();

    let mut row_clip_y: Vec<(f32, f32)> = Vec::with_capacity(row_bounds.len());
    for i in 0..row_bounds.len() {
        let (top, bot) = row_bounds[i];
        let y_min = if i == 0 {
            top - 4.0
        } else {
            ((row_bounds[i - 1].1 + top) * 0.5).max(top - 4.0)
        };
        let y_max = if i + 1 >= row_bounds.len() {
            bot + 4.0
        } else {
            ((bot + row_bounds[i + 1].0) * 0.5).min(bot + 4.0)
        };
        row_clip_y.push((y_min, y_max.max(y_min + 1.0)));
    }

    for (r_idx, mut row) in rows.into_iter().enumerate() {
        row.sort_by(|a, b| a.1.x.total_cmp(&b.1.x));
        let (cy_min, cy_max) = row_clip_y[r_idx];
        let mut x_lefts: Vec<f32> = Vec::with_capacity(row.len());
        let mut x_rights: Vec<f32> = Vec::with_capacity(row.len());
        for i in 0..row.len() {
            let rc = row[i].1;
            let l = if i == 0 {
                rc.x - 10.0
            } else {
                (row[i - 1].1.right() + rc.x) * 0.5
            };
            let r = if i + 1 >= row.len() {
                rc.right() + 10.0
            } else {
                (rc.right() + row[i + 1].1.x) * 0.5
            };
            x_lefts.push(l);
            x_rights.push(r.max(l + 0.25));
        }
        for (i, (u_idx, rc)) in row.into_iter().enumerate() {
            let cl = x_lefts[i];
            let cr = x_rights[i];
            out[u_idx].push(DisjointUnitCell {
                raw_rect: rc,
                glyph_rect: rc,
                clip_rect: RectF::new(cl, cy_min, cr - cl, cy_max - cy_min),
            });
        }
    }
    out
}

struct CachedLyricLineLayout {
    align: TextAlign,
    main_layout: windows::Win32::Graphics::DirectWrite::IDWriteTextLayout,
    bg_layout: Option<windows::Win32::Graphics::DirectWrite::IDWriteTextLayout>,
    romaji_layout: Option<windows::Win32::Graphics::DirectWrite::IDWriteTextLayout>,
    trans_layout: Option<windows::Win32::Graphics::DirectWrite::IDWriteTextLayout>,
    main_h: f32,
    total_h: f32,
    bg_dy: f32,
    romaji_dy: f32,
    tr_dy: f32,
    main_font_sz: f32,
    bg_font_sz: f32,
    word_cells_measured: bool,
    char_cells_measured: bool,
    word_cjk_cells: Vec<Vec<DisjointUnitCell>>,
    char_cells: Vec<Vec<DisjointUnitCell>>,
    bg_word_cjk_cells: Vec<Vec<DisjointUnitCell>>,
    bg_char_cells: Vec<Vec<DisjointUnitCell>>,
    shaped_built: bool,
    main_shaped: Option<ShapedLyricLine>,
    bg_shaped: Option<ShapedLyricLine>,
    main_word_bindings: Vec<Vec<ClusterUnitBinding>>,
    main_char_bindings: Vec<Vec<ClusterUnitBinding>>,
    bg_word_bindings: Vec<Vec<ClusterUnitBinding>>,
    bg_char_bindings: Vec<Vec<ClusterUnitBinding>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
struct CachedLyricsLayoutKey {
    track_key: String,
    content_hash: u64,
    line_count: usize,
    max_w_q: u16,
    font_sz_tenths: u16,
    show_trans: bool,
    show_romaji: bool,
    auto_hide_trad_zh: bool,
    trad_manual_override_on: bool,
    latin_letter_spacing: LyricsLatinLetterSpacing,
    lyrics_font_rev: u64,
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
struct LyricsGlassBgSig {
    valid: bool,
    drew_mesh: bool,
    aurora_bake_seq: u64,
    glass_write_gen: u64,
    in_transition_sheet: bool,
    free_blur: bool,
    is_fullscreen: bool,
    tr_left_q: i32,
    win_x_q: i32,
    win_y_q: i32,
    win_w_q: i32,
    win_h_q: i32,
    fallback_phase_q: u32,
    fallback_pal_hash: u64,
}

#[derive(Clone, Copy, Default)]
struct LyricsGlowSlotCache {
    valid: bool,
    line_idx: usize,
    content_hash: u64,
    max_w_q: u16,
    active_w_q: u16,
    flags: u16,
    last_t_sweep: f64,
    last_peak: f32,
    last_baked_at: Option<std::time::Instant>,
}

struct VisibleLineSlot {
    idx: usize,
    origin_x: f32,
    screen_y: f32,
    active_w: f32,
    edge_fade: f32,
    use_vector_layer: bool,
    render_sigma: f32,
    clipped_hit_pill: Option<RectF>,
    is_hov: bool,
    line_t_sweep: f64,
    bmp_key: LyricsLineBmpKey,
    glow_slot: Option<usize>,
    glow_peak: f32,
}

pub struct LyricsViewState {
    pub animator: LyricsAnimator,
    pub show_translation: bool,
    pub show_romaji: bool,
    /// When `true` (default), automatically suppresses redundant Simplified Chinese translations
    /// on Traditional Chinese lyrics without mutating `ParsedLyrics` (lossless).
    pub auto_hide_trad_zh_translation: bool,
    /// Set by the host UI from `lyrics::has_redundant_trad_zh_translation` for the active lyrics.
    pub current_lyrics_is_redundant_trad_zh: bool,
    /// Optional per-track manual translation override `(track_key, show_translation)` so toggling
    /// translation on an auto-suppressed Traditional Chinese song only affects that track.
    pub translation_track_override: Option<(String, bool)>,
    pub show_lyrics: bool,
    pub show_queue: bool,
    pub repeat_mode: crate::backends::RepeatMode,
    pub queue_tracks: Vec<crate::am_agent::AgentTrackInput>,
    pub queue_scroll_y: f32,
    pub queue_scroll_target_y: f32,
    pub queue_scroll_vel_y: f32,
    pub queue_max_scroll_y: f32,
    pub queue_column_rect: RectF,
    pub left_enlarged: bool,
    pub center_axis: bool,
    pub music_free_blur: bool,
    /// Dedicated toggle for restrained localized CJK / ideographic frontier wave distortion.
    /// Toggling OFF disables ALL CJK wave shear cleanly while keeping English long-word float.
    pub cjk_wave_shear: bool,
    /// Independent toggle for staggered per-character vertical floating on long English/Latin words:
    /// - Non-emphasized (`>= 0.80s`): subtle non-glowing `1.1–1.6 DIP` float, `1.0×` scale, zero shear/stretch.
    /// - Emphasized: emphasis-tier `2.2–2.8 DIP` float paired with glow + `1.14×` scale.
    /// Completely decoupled from `lyrics_auto_emphasis`, `lyrics_latin_by_word`, and `cjk_wave_shear`.
    pub latin_long_word_float: bool,
    /// Three-tier optical English / Latin letter spacing (`Standard` / `Compact` [default] / `Tighter`).
    /// Applies ONLY to non-CJK Latin runs; CJK/Kana/Hangul remain `0.0`.
    pub latin_letter_spacing: LyricsLatinLetterSpacing,
    /// Three-tier vertical lift / float distance (`Small` = 0.40x, `Medium` = 0.70x, `Large` = 1.00x [default max]).
    pub lift_distance: LyricsLiftDistance,
    /// Independent visual effect controls for explicitly tagged emphasis units (default: all on).
    pub tagged_emphasis_fx: LyricsEmphasisEffectConfig,
    /// Independent visual effect controls for auto-detected emphasis units (default: glow only).
    pub auto_emphasis_fx: LyricsEmphasisEffectConfig,
    /// Unified lyrics-page audio quality badge configuration (normal + narrow modes).
    pub audio_quality_badge_cfg: crate::d2d_renderer::AudioQualityBadgeConfig,
    pub source_pref: LyricsSourcePref,
    pub sync_offset_sec: f64,
    pub synced_playhead_sec: f64,
    pub end_latched_playhead: Option<f64>,
    last_track_key: String,
    current_track_title_raw: String,
    current_track_artist_raw: String,
    current_track_meta: (String, String),
    last_track_meta: (String, String),
    last_nonzero_playhead_sec: f64,
    was_playing: bool,
    paused_frozen_acoustic_lat: Option<f64>,
    last_playing_acoustic_lat: Option<f64>,
    seen_clamp_reset_seq: u64,
    was_showing_queue: bool,
    last_raw_playhead_sec: f64,
    last_calibrated_offset_sec: f64,
    last_offset_track_key: String,
    last_offset_track_meta: (String, String),
    last_offset_meta_key: String,
    last_offset_title: String,
    last_offset_artist: String,
    cached_lyrics_meta: Option<(usize, usize, usize, i64, i64, u64, bool)>,
    cached_bmp_track_tag: String,
    cached_bmp_track_sig: (usize, u64, bool),
    pub mesh_phase: f32,
    pub smooth_palette: [Color; 4],
    pub cover_scale: f32,
    pub cover_vel: f32,
    /// Nonlinear spring (`0.0` = split left-column layout, `1.0` = centered instrumental/no-lyrics stage)
    pub center_layout_spring: Spring1D,
    /// Smooth cross-slide/crossfade spring for the right-column Up Next Queue (`0.0` = lyrics/none, `1.0` = queue)
    pub queue_panel_spring: Spring1D,
    /// Smooth responsive transition spring between normal wide (`0.0`) and narrow portrait (`1.0`) layout.
    pub portrait_mode_spring: Spring1D,
    portrait_mode_initialized: bool,
    /// Narrow-mode cover-hero (`0.0`) <-> top mini-header + panel (`1.0`) transition spring.
    pub compact_detail_spring: Spring1D,
    /// Narrow-mode lyrics panel visibility spring (`0.0` = hidden, `1.0` = shown with blur fade-in).
    pub compact_lyrics_spring: Spring1D,
    compact_was_lyrics_visible: bool,
    pub loading_hold_sec: f32,
    pub hit_zones: Vec<LyricsHitZone>,
    pub lyrics_column_rect: RectF,
    pub progress_bar_rect: RectF,
    pub volume_bar_rect: RectF,
    pub immersive_mode: bool,
    pub is_fullscreen: bool,
    pub immersive_corner_alphas: [f32; 4],
    pub immersive_corner_targets: [f32; 4],
    /// Permanently auto-hiding iPadOS-style bottom-center home-indicator pill opacity (`0.0..=1.0`),
    /// independent of `immersive_mode`.
    pub bottom_pill_alpha: f32,
    /// Target opacity (`0.0` or `1.0`) for the bottom-center home-indicator pill.
    pub bottom_pill_target: f32,
    /// Most recently computed non-overlapping bottom-center hover hotzone for the home-indicator pill.
    pub bottom_pill_hotzone: RectF,
    /// Continuous breathing wave phase (radians) for the 3-dot lyrics loading animation.
    pub loading_dots_phase: f32,
    /// Shrink + fade exit envelope (`1.0 -> 0.0` over ~0.18s) when loading 3-dots leave the screen.
    pub loading_dots_exit: f32,
    /// Match-success blur reveal progress (`0.0 -> 1.0` over ~0.46s ease-out cubic; `1.0` settled).
    pub lyrics_reveal_progress: f32,
    lyrics_reveal_track_key: String,
    lyrics_reveal_track_meta: (String, String),
    was_waiting_for_lyrics: bool,
    was_loading_dots_shown: bool,
    last_step_lyrics_loading: bool,
    last_step_reduce_motion: bool,
    last_step_has_synced_lyrics: bool,
    last_draw_bottom_pill_alpha: f32,
    /// Permanent top-right NetEase Listen Together pill `(in_room, label)` when NetEase backend is active
    pub listen_together_pill: Option<(bool, String)>,
    cached_layout_key: CachedLyricsLayoutKey,
    cached_line_layouts: Vec<CachedLyricLineLayout>,
    last_glass_bg_sig: LyricsGlassBgSig,
    glow_slot_cache: [LyricsGlowSlotCache; 2],
    visible_lines_scratch: Vec<VisibleLineSlot>,
    queue_tracks_rev: u64,
    last_queue_prefetch_sig: Option<(u64, usize, usize)>,
    cached_queue_active_key: (u64, usize, usize, String, String, String),
    cached_queue_active_idx: Option<usize>,
    marquee_title_key: String,
    marquee_start_time: std::time::Instant,
    marquee_overflow_dims: Option<(f32, f32)>,
    marquee_reduce_motion: bool,
    last_seen_aurora_bake_seq: u64,
    last_frame_aurora_rebaked: bool,
    last_draw_drew_mesh: bool,
    last_draw_win_size: (i32, i32),
    last_draw_cover_rect: RectF,
    last_draw_title_rect: RectF,
    pub last_draw_dots_btn_rect: RectF,
    pub last_draw_translate_btn_rect: RectF,
    last_draw_progress_area_rect: RectF,
    last_draw_right_col_rect: RectF,
    last_draw_had_motion_cover: bool,
    last_draw_corners_moving: bool,
}

impl Default for LyricsViewState {
    fn default() -> Self {
        Self {
            animator: LyricsAnimator::default(),
            show_translation: true,
            show_romaji: true,
            auto_hide_trad_zh_translation: true,
            current_lyrics_is_redundant_trad_zh: false,
            translation_track_override: None,
            show_lyrics: true,
            show_queue: false,
            repeat_mode: crate::backends::RepeatMode::Off,
            queue_tracks: Vec::new(),
            queue_scroll_y: 0.0,
            queue_scroll_target_y: 0.0,
            queue_scroll_vel_y: 0.0,
            queue_max_scroll_y: 0.0,
            queue_column_rect: RectF::default(),
            left_enlarged: true,
            center_axis: false,
            music_free_blur: false,
            cjk_wave_shear: true,
            latin_long_word_float: true,
            latin_letter_spacing: LyricsLatinLetterSpacing::Compact,
            lift_distance: LyricsLiftDistance::Large,
            tagged_emphasis_fx: LyricsEmphasisEffectConfig::all_on(),
            auto_emphasis_fx: LyricsEmphasisEffectConfig::glow_only(),
            audio_quality_badge_cfg: crate::d2d_renderer::AudioQualityBadgeConfig::default(),
            source_pref: LyricsSourcePref::Auto,
            sync_offset_sec: 0.0,
            synced_playhead_sec: 0.0,
            end_latched_playhead: None,
            last_track_key: String::new(),
            current_track_title_raw: String::new(),
            current_track_artist_raw: String::new(),
            current_track_meta: (String::new(), String::new()),
            last_track_meta: (String::new(), String::new()),
            last_nonzero_playhead_sec: 0.0,
            was_playing: false,
            paused_frozen_acoustic_lat: None,
            last_playing_acoustic_lat: None,
            seen_clamp_reset_seq: 0,
            was_showing_queue: false,
            last_raw_playhead_sec: -1.0,
            last_calibrated_offset_sec: 0.0,
            last_offset_track_key: String::new(),
            last_offset_track_meta: (String::new(), String::new()),
            last_offset_meta_key: String::new(),
            last_offset_title: String::new(),
            last_offset_artist: String::new(),
            cached_lyrics_meta: None,
            cached_bmp_track_tag: String::new(),
            cached_bmp_track_sig: (0, 0, false),
            mesh_phase: 0.0,
            smooth_palette: [
                Color::rgb(122, 32, 62),
                Color::rgb(36, 58, 118),
                Color::rgb(88, 34, 108),
                Color::rgb(24, 72, 92),
            ],
            cover_scale: 0.86,
            cover_vel: 0.0,
            center_layout_spring: Spring1D::new(0.0, 1.0, 92.0, 19.8),
            queue_panel_spring: Spring1D::new(0.0, 1.0, 210.0, 28.0),
            portrait_mode_spring: Spring1D::new(0.0, 1.0, 220.0, 28.5),
            portrait_mode_initialized: false,
            compact_detail_spring: Spring1D::new(0.0, 1.0, 215.0, 26.5),
            compact_lyrics_spring: Spring1D::new(0.0, 1.0, 200.0, 26.0),
            compact_was_lyrics_visible: false,
            loading_hold_sec: 0.0,
            hit_zones: Vec::with_capacity(64),
            lyrics_column_rect: RectF::default(),
            progress_bar_rect: RectF::default(),
            volume_bar_rect: RectF::default(),
            immersive_mode: false,
            is_fullscreen: false,
            immersive_corner_alphas: [1.0, 1.0, 1.0, 1.0],
            immersive_corner_targets: [1.0, 1.0, 1.0, 1.0],
            bottom_pill_alpha: 0.0,
            bottom_pill_target: 0.0,
            bottom_pill_hotzone: RectF::default(),
            loading_dots_phase: 0.0,
            loading_dots_exit: 0.0,
            lyrics_reveal_progress: 1.0,
            lyrics_reveal_track_key: String::new(),
            lyrics_reveal_track_meta: (String::new(), String::new()),
            was_waiting_for_lyrics: false,
            was_loading_dots_shown: false,
            last_step_lyrics_loading: false,
            last_step_reduce_motion: false,
            last_step_has_synced_lyrics: false,
            last_draw_bottom_pill_alpha: 0.0,
            listen_together_pill: None,
            cached_layout_key: CachedLyricsLayoutKey::default(),
            cached_line_layouts: Vec::new(),
            last_glass_bg_sig: LyricsGlassBgSig::default(),
            glow_slot_cache: [LyricsGlowSlotCache::default(); 2],
            visible_lines_scratch: Vec::with_capacity(18),
            queue_tracks_rev: 0,
            last_queue_prefetch_sig: None,
            cached_queue_active_key: (u64::MAX, 0, 0, String::new(), String::new(), String::new()),
            cached_queue_active_idx: None,
            marquee_title_key: String::new(),
            marquee_start_time: std::time::Instant::now(),
            marquee_overflow_dims: None,
            marquee_reduce_motion: false,
            last_seen_aurora_bake_seq: 0,
            last_frame_aurora_rebaked: true,
            last_draw_drew_mesh: false,
            last_draw_win_size: (0, 0),
            last_draw_cover_rect: RectF::default(),
            last_draw_title_rect: RectF::default(),
            last_draw_dots_btn_rect: RectF::default(),
            last_draw_translate_btn_rect: RectF::default(),
            last_draw_progress_area_rect: RectF::default(),
            last_draw_right_col_rect: RectF::default(),
            last_draw_had_motion_cover: false,
            last_draw_corners_moving: false,
        }
    }
}

fn parse_meta_track_key(key: &str) -> Option<(&str, &str)> {
    let rest = key.strip_prefix("meta:")?;
    let base = rest.split('#').next().unwrap_or("");
    if base.is_empty() {
        return None;
    }
    match base.split_once('|') {
        Some((title, artist)) if !title.is_empty() => Some((title, artist)),
        _ => Some((base, "")),
    }
}

fn track_meta_matches(
    prev_title: &str,
    prev_artist: &str,
    cur_title: &str,
    cur_artist: &str,
) -> bool {
    if prev_title.is_empty() || cur_title.is_empty() || prev_title != cur_title {
        return false;
    }
    prev_artist.is_empty() || cur_artist.is_empty() || prev_artist == cur_artist
}

fn is_in_place_track_key_upgrade(
    prev: &str,
    track_key: &str,
    prev_meta: &(String, String),
    cur_meta: &(String, String),
) -> bool {
    if prev.is_empty() || track_key.is_empty() {
        return false;
    }
    if let (Some(prev_rest), Some(next_rest)) = (
        prev.strip_prefix("meta:"),
        track_key.strip_prefix("meta:"),
    ) {
        if prev_rest.split('#').next() == next_rest.split('#').next() {
            return true;
        }
    }
    if prev.starts_with("meta:") && track_key.starts_with("id:") {
        if !cur_meta.0.is_empty() {
            if !prev_meta.0.is_empty() {
                return track_meta_matches(&prev_meta.0, &prev_meta.1, &cur_meta.0, &cur_meta.1);
            }
            if let Some((pt, pa)) = parse_meta_track_key(prev) {
                return track_meta_matches(pt, pa, &cur_meta.0, &cur_meta.1);
            }
            return false;
        }
        return true;
    }
    if prev.starts_with("id:i.")
        && track_key.starts_with("id:")
        && !track_key.starts_with("id:i.")
    {
        return track_meta_matches(&prev_meta.0, &prev_meta.1, &cur_meta.0, &cur_meta.1);
    }
    false
}

impl LyricsViewState {
    const QUEUE_ROW_STRIDE: f32 = 60.0;

    /// Synchronizes the active track's normalized `(title, artist)` metadata prior to `step(...)`
    /// so in-place key upgrades (`meta:* -> id:*` or `id:i.* -> id:*`) only suppress per-track
    /// state resets when track metadata actually matches.
    pub fn sync_track_meta(&mut self, title: &str, artist: &str) {
        let title_trim = title.trim();
        let artist_trim = artist.trim();
        if self.current_track_title_raw == title_trim
            && self.current_track_artist_raw == artist_trim
        {
            return;
        }
        self.current_track_title_raw.clear();
        self.current_track_title_raw.push_str(title_trim);
        self.current_track_artist_raw.clear();
        self.current_track_artist_raw.push_str(artist_trim);
        self.current_track_meta = (title_trim.to_lowercase(), artist_trim.to_lowercase());
    }

    /// O(1) arithmetic visible-row slice `[start..end)` for Up Next queue virtualization.
    #[inline]
    pub fn compute_queue_visible_range(
        total_len: usize,
        scroll_y: f32,
        viewport_h: f32,
    ) -> (usize, usize) {
        if total_len == 0 || viewport_h <= 0.0 {
            return (0, 0);
        }
        const ROW_H: f32 = 56.0;
        let stride = Self::QUEUE_ROW_STRIDE;
        let sy = scroll_y.max(0.0);
        let first = ((sy - ROW_H - 4.0).max(0.0) / stride).floor() as usize;
        let last_excl = ((sy + viewport_h + 4.0).max(0.0) / stride).ceil() as usize + 1;
        let start = first.min(total_len);
        let end = last_excl.min(total_len).max(start);
        (start, end)
    }

    /// Active-line glow bake reuse window `(max bake age, max |Δ line_t_sweep|)`.
    /// Always matches v0.3.0 `(16 ms, 0.018 s)` regardless of `VisualRenderTier` so 60 Hz frames
    /// rebake every frame and high-Hz displays track active lyrics smoothly.
    #[inline]
    pub(crate) fn glow_reuse_window(
        _tier: crate::d2d_renderer::VisualRenderTier,
    ) -> (std::time::Duration, f64) {
        (std::time::Duration::from_millis(16), 0.018)
    }

    /// O(1) cached `(content_hash, is_effectively_instrumental_or_empty)` avoiding per-frame
    /// 150-line hashing & lowercase String allocations (~61.9 ms/s saved at 144Hz!).
    fn lyrics_meta_cached(&mut self, lyrics: Option<&ParsedLyrics>) -> (u64, bool) {
        let Some(lyr) = lyrics else {
            return (0, true);
        };
        let ptr = lyr as *const ParsedLyrics as usize;
        let n = lyr.lines.len();
        let src_len = lyr.source_name.len();
        let first_ms = lyr
            .lines
            .first()
            .map(|l| (l.start_sec * 1000.0).round() as i64)
            .unwrap_or(-1);
        let last_ms = lyr
            .lines
            .last()
            .map(|l| (l.start_sec * 1000.0).round() as i64)
            .unwrap_or(-1);
        if let Some((cp, cn, csl, cf, cl, hash, inst)) = self.cached_lyrics_meta {
            if cp == ptr && cn == n && csl == src_len && cf == first_ms && cl == last_ms {
                return (hash, inst);
            }
        }
        let hash = lyr.content_hash();
        let inst = crate::lyrics::is_effectively_instrumental_or_empty(Some(lyr));
        self.cached_lyrics_meta = Some((ptr, n, src_len, first_ms, last_ms, hash, inst));
        (hash, inst)
    }

    #[inline]
    pub fn set_queue_tracks(&mut self, tracks: Vec<crate::am_agent::AgentTrackInput>) {
        self.queue_tracks = tracks;
        self.queue_tracks_rev = self.queue_tracks_rev.wrapping_add(1);
        self.last_queue_prefetch_sig = None;
        self.cached_queue_active_idx = None;
        if self.queue_tracks.is_empty() {
            self.queue_scroll_y = 0.0;
            self.queue_scroll_target_y = 0.0;
            self.queue_scroll_vel_y = 0.0;
            self.queue_max_scroll_y = 0.0;
            self.was_showing_queue = false;
        } else {
            let est_view_h = if self.queue_column_rect.h > 80.0 {
                (self.queue_column_rect.h - 62.0).max(120.0)
            } else {
                420.0
            };
            let total_h = (self.queue_tracks.len() as f32) * Self::QUEUE_ROW_STRIDE;
            self.queue_max_scroll_y = (total_h - est_view_h).max(0.0);
            self.queue_scroll_y = self.queue_scroll_y.clamp(0.0, self.queue_max_scroll_y);
            self.queue_scroll_target_y = self
                .queue_scroll_target_y
                .clamp(0.0, self.queue_max_scroll_y);
        }
    }

    pub fn on_queue_wheel(&mut self, px: f32) {
        self.queue_scroll_target_y =
            (self.queue_scroll_target_y - px).clamp(0.0, self.queue_max_scroll_y.max(0.0));
    }

    /// Advances critically-damped 2nd-order smooth Up Next queue scrolling (zero overshoot, silky glide).
    pub fn step_queue_scroll(&mut self, dt_sec: f32, reduce_motion: bool) {
        let max_s = self.queue_max_scroll_y.max(0.0);
        self.queue_scroll_target_y = self.queue_scroll_target_y.clamp(0.0, max_s);
        if reduce_motion {
            self.queue_scroll_y = self.queue_scroll_target_y;
            self.queue_scroll_vel_y = 0.0;
            return;
        }
        let err0 = self.queue_scroll_y - self.queue_scroll_target_y;
        if err0.abs() < 0.08 && self.queue_scroll_vel_y.abs() < 0.25 {
            self.queue_scroll_y = self.queue_scroll_target_y;
            self.queue_scroll_vel_y = 0.0;
            return;
        }
        let dt_clean = if dt_sec.is_finite() {
            dt_sec.clamp(0.001, 2.0)
        } else {
            1.0 / 60.0
        };
        const K: f32 = 280.0;
        const C: f32 = 33.5; // 2 * sqrt(280) = 33.47 -> critically damped!
        if dt_clean > Spring1D::HITCH_DT_THRESHOLD_SEC {
            let mut sp = Spring1D {
                value: self.queue_scroll_y,
                velocity: self.queue_scroll_vel_y,
                target: self.queue_scroll_target_y,
                mass: 1.0,
                stiffness: K,
                damping: C,
            };
            sp.step(dt_clean);
            self.queue_scroll_y = sp.value.clamp(0.0, max_s);
            self.queue_scroll_vel_y = sp.velocity;
        } else {
            let sub = ((dt_clean / Spring1D::MAX_SUBSTEP_SEC).ceil() as usize).clamp(1, 64);
            let h = dt_clean / (sub as f32);
            for _ in 0..sub {
                let err = self.queue_scroll_y - self.queue_scroll_target_y;
                let acc = -K * err - C * self.queue_scroll_vel_y;
                self.queue_scroll_vel_y += acc * h;
                self.queue_scroll_y += self.queue_scroll_vel_y * h;
                if self.queue_scroll_y < 0.0 {
                    self.queue_scroll_y = 0.0;
                    if self.queue_scroll_vel_y < 0.0 {
                        self.queue_scroll_vel_y = 0.0;
                    }
                } else if self.queue_scroll_y > max_s {
                    self.queue_scroll_y = max_s;
                    if self.queue_scroll_vel_y > 0.0 {
                        self.queue_scroll_vel_y = 0.0;
                    }
                }
            }
        }
        if (self.queue_scroll_y - self.queue_scroll_target_y).abs() < 0.08
            && self.queue_scroll_vel_y.abs() < 0.25
        {
            self.queue_scroll_y = self.queue_scroll_target_y;
            self.queue_scroll_vel_y = 0.0;
        }
    }

    /// Returns `true` while the Up Next queue smooth scroll spring is actively moving so
    /// `needs_continuous_animation()` keeps driving frames and rests immediately when settled.
    #[inline]
    pub fn has_active_queue_scroll(&self) -> bool {
        (self.queue_scroll_y - self.queue_scroll_target_y).abs() > 0.08
            || self.queue_scroll_vel_y.abs() > 0.25
    }

    /// Returns visible (with overscan margin) queue cover URLs ONLY when the integer row slice
    /// `(queue_tracks_rev, vis_start, vis_end)` actually changes, avoiding per-frame cloning!
    pub fn take_visible_queue_thumb_urls_if_range_changed(
        &mut self,
        win_h: f32,
    ) -> Option<Vec<String>> {
        let q_len = self.queue_tracks.len();
        if q_len == 0 {
            self.last_queue_prefetch_sig = None;
            return None;
        }
        let row_stride = Self::QUEUE_ROW_STRIDE;
        let scroll_y = self.queue_scroll_y.max(0.0);
        let vis_h = self
            .queue_column_rect
            .h
            .max(win_h - 140.0)
            .max(240.0);
        let start_idx = ((scroll_y / row_stride).floor() as usize).saturating_sub(3);
        let end_idx = ((((scroll_y + vis_h) / row_stride).ceil() as usize) + 6).min(q_len);
        let sig = (self.queue_tracks_rev, start_idx.min(q_len), end_idx);
        if self.last_queue_prefetch_sig == Some(sig) {
            return None;
        }
        self.last_queue_prefetch_sig = Some(sig);
        let mut urls = Vec::with_capacity(sig.2.saturating_sub(sig.1));
        for tr in &self.queue_tracks[sig.1..sig.2] {
            if let Some(ref u) = tr.artwork_url {
                if !u.is_empty() {
                    urls.push(u.clone());
                }
            }
        }
        Some(urls)
    }

    /// Commits a clicked lyric line seek: clears end latch and folds manual wheel scroll offset
    /// seamlessly into line coordinates so the clicked line glides smoothly into the 24% focal spot.
    pub fn commit_line_seek(&mut self, target_line_idx: usize) {
        self.clear_end_latch();
        self.animator.commit_line_seek(target_line_idx);
    }

    /// Releases the 3.2s manual wheel-scroll lock immediately upon progress-bar drag or click seek:
    /// clears end latch and folds `user_scroll_offset` smoothly into every line's `y_spring.value`
    /// while resetting word clamps so lyrics follow the new playhead immediately.
    pub fn release_user_scroll_for_seek(&mut self) {
        self.clear_end_latch();
        self.animator.release_user_scroll_for_seek();
    }

    /// Evaluates the exact Plan A visual plan for `unit` using this view's active
    /// `latin_long_word_float` toggle (works identically for `word_cjk_units` and `char_units`).
    #[inline]
    pub fn eval_unit_visual_plan(
        &self,
        unit: &LyricCharUnit,
        auto_emphasis: bool,
        non_emph_fx: NonEmphasisLyricsEffect,
        reduce_motion: bool,
    ) -> LyricUnitVisualPlan {
        let mut plan = eval_lyric_unit_visual_plan_with_fx(
            unit,
            auto_emphasis,
            self.tagged_emphasis_fx,
            self.auto_emphasis_fx,
            non_emph_fx,
            self.latin_long_word_float,
            reduce_motion,
        );
        plan.latin_float_peak_dip *= self.lift_distance.scale();
        plan
    }

    /// Performs top-most hit-testing on `self.hit_zones` for a mouse-up click at `(x, y)` and
    /// automatically commits `commit_line_seek(idx)` when a synced lyric line is clicked!
    pub fn hit_test_click(&mut self, x: f32, y: f32) -> Option<LyricsHitAction> {
        let hit = self
            .hit_zones
            .iter()
            .rev()
            .find(|hz| hz.rect.contains(x, y))
            .map(|hz| (hz.action.clone(), hz.line_idx));
        if let Some((act, line_idx)) = hit {
            if let (LyricsHitAction::SeekToSec(_), Some(idx)) = (&act, line_idx) {
                self.commit_line_seek(idx);
            }
            return Some(act);
        }
        None
    }

    /// Current audio/DSP acoustic latency in seconds used for playhead calibration and seek margin.
    #[inline]
    pub fn current_acoustic_latency_sec(&self) -> f64 {
        let bin_lat = crate::binaural_dsp::fast_binaural_latency_sec();
        if bin_lat > 0.0 {
            bin_lat
        } else {
            0.010
        }
    }

    /// Returns `true` if the most recently drawn Lyrics frame rebaked the full-window aurora
    /// (or used the fallback radial orb background without an album mesh).
    #[inline]
    pub fn last_frame_aurora_rebaked(&self) -> bool {
        self.last_frame_aurora_rebaked
    }

    /// Pre-frame check for whether the upcoming Lyrics frame will rebake the full-window aurora.
    #[inline]
    pub fn will_aurora_rebake(&self, r: &D2DRenderer, artwork_key: Option<&str>) -> bool {
        !self.last_draw_drew_mesh || r.will_lyrics_aurora_rebake(artwork_key, self.music_free_blur)
    }

    /// Computes conservative dynamic dirty rectangles for `Present1` partial presentation on
    /// steady Lyrics frames where aurora did NOT rebake and no full-screen layout transition is active.
    /// Returns `None` whenever a full-window redraw is safer (aurora rebake, resize, layout/corner fade).
    pub fn dynamic_dirty_rects(&self, win_w: f32, win_h: f32) -> Option<Vec<RectF>> {
        if self.last_frame_aurora_rebaked || !self.last_draw_drew_mesh {
            return None;
        }
        if !win_w.is_finite() || !win_h.is_finite() || win_w <= 1.0 || win_h <= 1.0 {
            return None;
        }
        let sz_q = (win_w.round() as i32, win_h.round() as i32);
        if self.last_draw_win_size != sz_q {
            return None;
        }
        if self.has_active_layout_motion() || self.last_draw_corners_moving {
            return None;
        }

        let clamp_win = |r: RectF| -> Option<RectF> {
            let x0 = r.x.clamp(0.0, win_w);
            let y0 = r.y.clamp(0.0, win_h);
            let x1 = r.right().clamp(0.0, win_w);
            let y1 = r.bottom().clamp(0.0, win_h);
            if x1 > x0 + 0.5 && y1 > y0 + 0.5 {
                Some(RectF::new(x0, y0, x1 - x0, y1 - y0))
            } else {
                None
            }
        };

        let mut rects = Vec::with_capacity(4);
        if self.last_draw_right_col_rect.w > 1.0 && self.last_draw_right_col_rect.h > 1.0 {
            // Include +/- 68 DIP horizontal active-glow bleed & vertical margin
            let rc = RectF::new(
                self.last_draw_right_col_rect.x - 68.0,
                self.last_draw_right_col_rect.y - 12.0,
                self.last_draw_right_col_rect.w + 136.0,
                self.last_draw_right_col_rect.h + 24.0,
            );
            if let Some(c) = clamp_win(rc) {
                rects.push(c);
            }
        }
        if self.last_draw_progress_area_rect.w > 1.0 && self.last_draw_progress_area_rect.h > 1.0 {
            let pr = self.last_draw_progress_area_rect.inset(-8.0, -8.0);
            if let Some(c) = clamp_win(pr) {
                rects.push(c);
            }
        }
        if self.has_active_marquee()
            && self.last_draw_title_rect.w > 1.0
            && self.last_draw_title_rect.h > 1.0
        {
            if let Some(c) = clamp_win(self.last_draw_title_rect.inset(-6.0, -4.0)) {
                rects.push(c);
            }
        }
        if self.last_draw_had_motion_cover
            && self.last_draw_cover_rect.w > 1.0
            && self.last_draw_cover_rect.h > 1.0
        {
            if let Some(c) = clamp_win(self.last_draw_cover_rect.inset(-6.0, -6.0)) {
                rects.push(c);
            }
        }
        if self.bottom_pill_alpha > 0.01
            && self.bottom_pill_hotzone.w > 1.0
            && self.bottom_pill_hotzone.h > 1.0
        {
            if let Some(c) = clamp_win(self.bottom_pill_hotzone.inset(-4.0, -4.0)) {
                rects.push(c);
            }
        }
        if rects.is_empty() {
            None
        } else {
            Some(rects)
        }
    }

    pub fn clear_end_latch(&mut self) {
        self.end_latched_playhead = None;
        self.last_nonzero_playhead_sec = 0.0;
        self.paused_frozen_acoustic_lat = None;
        self.last_playing_acoustic_lat = None;
    }

    /// Returns `true` when the user explicitly forced translations ON for the active track
    /// via `translation_track_override`.
    #[inline]
    fn is_translation_manually_overridden_on(&self, lyrics_key: &str) -> bool {
        self.translation_track_override
            .as_ref()
            .is_some_and(|(ov_key, ov_val)| {
                *ov_val
                    && (ov_key == &self.last_track_key
                        || (!lyrics_key.is_empty() && ov_key == lyrics_key))
            })
    }

    /// Returns whether translations should currently be laid out and rendered, respecting
    /// per-track manual overrides first, then automatic Traditional-Chinese redundant-translation
    /// suppression, and finally the global `show_translation` preference.
    #[inline]
    pub fn effective_show_translation(&self) -> bool {
        if let Some((ref ov_key, ov_val)) = self.translation_track_override {
            if ov_key == &self.last_track_key {
                return ov_val;
            }
        }
        if self.auto_hide_trad_zh_translation && self.current_lyrics_is_redundant_trad_zh {
            return false;
        }
        self.show_translation
    }

    /// Handles a manual click on the Lyrics `SfIcon::Translate` pill button.
    ///
    /// - When the current track's translation is auto-suppressed as redundant Traditional Chinese
    ///   (`auto_hide_trad_zh_translation && current_lyrics_is_redundant_trad_zh`), flips only
    ///   `translation_track_override` for the active track and returns `false` (global
    ///   `show_translation` unchanged).
    /// - Otherwise toggles the global `show_translation` preference, clears any per-track
    ///   override, and returns `true` if `show_translation` changed so callers can persist it.
    pub fn toggle_translation_from_button(&mut self) -> bool {
        let next = !self.effective_show_translation();
        if self.auto_hide_trad_zh_translation && self.current_lyrics_is_redundant_trad_zh {
            self.translation_track_override = Some((self.last_track_key.clone(), next));
            false
        } else {
            let changed = self.show_translation != next;
            self.show_translation = next;
            self.translation_track_override = None;
            changed
        }
    }

    /// Resets forward-only lyric word/line clamps and stale playhead holds across a pause/resume
    /// transition so post-pause audio clock corrections take effect immediately without being
    /// frozen by the `< 0.80s` word clamp or `< 0.25s` / `< 1.5s` playhead holds.
    pub fn reset_on_pause_resume(&mut self) {
        self.animator.reset_word_clamps();
        self.end_latched_playhead = None;
        self.last_nonzero_playhead_sec = 0.0;
        self.last_raw_playhead_sec = -1.0;
        self.synced_playhead_sec = 0.0;
        self.paused_frozen_acoustic_lat = None;
    }

    #[inline]
    fn has_active_core_layout_or_pill_motion(&self) -> bool {
        let corner_settling = (0..4).any(|i| {
            (self.immersive_corner_alphas[i] - self.immersive_corner_targets[i]).abs() > 0.008
        });
        let pill_settling = (self.bottom_pill_alpha - self.bottom_pill_target).abs() > 0.008;
        !self.center_layout_spring.is_settled_norm()
            || !self.queue_panel_spring.is_settled_norm()
            || !self.portrait_mode_spring.is_settled_norm()
            || !self.compact_detail_spring.is_settled_norm()
            || !self.compact_lyrics_spring.is_settled_norm()
            || self.cover_vel.abs() > 0.01
            || corner_settling
            || pill_settling
    }

    /// Advances smooth wide <-> narrow layout transition and narrow-mode lyrics/queue reveal springs.
    pub fn step_responsive_layout(&mut self, win_w: f32, dt_sec: f32, reduce_motion: bool) {
        let dt = if dt_sec.is_finite() {
            dt_sec.clamp(0.001, 0.10)
        } else {
            1.0 / 60.0
        };
        let want_portrait = win_w < Theme::COMPACT_WIDTH;
        let lyrics_vis = self.show_lyrics
            && !self.show_queue
            && (self.last_step_lyrics_loading || self.last_step_has_synced_lyrics);
        let detailed = lyrics_vis || self.show_queue;
        let p_target = if want_portrait { 1.0 } else { 0.0 };
        let d_target = if detailed { 1.0 } else { 0.0 };
        let l_target = if lyrics_vis { 1.0 } else { 0.0 };

        if !self.portrait_mode_initialized {
            self.portrait_mode_spring.snap(p_target);
            self.compact_detail_spring.snap(d_target);
            self.compact_lyrics_spring.snap(l_target);
            self.portrait_mode_initialized = true;
            self.compact_was_lyrics_visible = lyrics_vis;
            return;
        }

        // Trigger genuine GPU blur-fade-in whenever lyrics are opened in narrow mode!
        if want_portrait && lyrics_vis && !self.compact_was_lyrics_visible && !reduce_motion {
            self.lyrics_reveal_progress = 0.0;
        }
        self.compact_was_lyrics_visible = lyrics_vis;

        self.portrait_mode_spring.target = p_target;
        self.compact_detail_spring.target = d_target;
        self.compact_lyrics_spring.target = l_target;
        if reduce_motion {
            self.portrait_mode_spring.snap(p_target);
            self.compact_detail_spring.snap(d_target);
            self.compact_lyrics_spring.snap(l_target);
        } else {
            for sp in [
                &mut self.portrait_mode_spring,
                &mut self.compact_detail_spring,
                &mut self.compact_lyrics_spring,
            ] {
                sp.step(dt);
                if sp.is_settled_norm() {
                    sp.snap(sp.target);
                }
            }
        }
    }

    #[cfg(test)]
    pub fn last_draw_cover_rect_for_test(&self) -> RectF {
        self.last_draw_cover_rect
    }

    pub fn has_active_layout_motion(&self) -> bool {
        let lyrics_col_visible = self.show_lyrics && !self.show_queue;
        let loading_or_reveal = lyrics_col_visible
            && ((self.last_step_lyrics_loading
                && !self.last_step_reduce_motion
                && !self.last_step_has_synced_lyrics)
                || self.loading_dots_exit > 0.01
                || self.lyrics_reveal_progress < 0.995);
        self.has_active_core_layout_or_pill_motion() || loading_or_reveal
    }

    /// Returns `true` while any Lyrics view animation requires continuous frame pacing:
    /// - Layout / cover / immersive corner springs
    /// - Bottom-center home-indicator pill fade (`|bottom_pill_alpha - bottom_pill_target| > 0.008`)
    /// - 3-dot lyrics loading breathing wave (`lyrics_loading && !reduce_motion` while lyrics column visible)
    /// - Match-success loading-dots exit (`loading_dots_exit > 0.01`) or blur reveal (`lyrics_reveal_progress < 0.995`)
    /// - Up Next queue smooth scroll or active title marquee
    pub fn has_active_animation(&self, lyrics_loading: bool, reduce_motion: bool) -> bool {
        let lyrics_col_visible = self.show_lyrics && !self.show_queue;
        let loading_wave_active =
            lyrics_col_visible && lyrics_loading && !reduce_motion && !self.last_step_has_synced_lyrics;
        let reveal_active = lyrics_col_visible
            && (self.loading_dots_exit > 0.01 || self.lyrics_reveal_progress < 0.995);
        self.has_active_core_layout_or_pill_motion()
            || loading_wave_active
            || reveal_active
            || self.has_active_queue_scroll()
            || self.has_active_marquee()
    }

    /// Computes `(left_col_right, right_capsule_left)` guard coordinates for the bottom-center
    /// home-indicator pill hotzone so it never overlaps the left-column volume slider or the
    /// bottom-right floating glass controls capsule.
    fn compute_bottom_pill_guards(&self, win_rect: RectF) -> (f32, f32) {
        let right_capsule_left = lyrics_br_pill_rect(win_rect).x;
        let center_t = self.center_layout_spring.value.clamp(0.0, 1.0);
        let left_col_right = if center_t >= 0.5 {
            // Centered stage (no-lyrics / lyrics-hidden): volume slider sits centered above the bottom strip.
            win_rect.x
        } else if self.volume_bar_rect.w > 1.0
            && self.volume_bar_rect.right() < win_rect.center_x() + 24.0
        {
            self.volume_bar_rect.right()
        } else {
            // Deterministic split-view fallback matching `draw()` geometry before first draw or on resize.
            let ui_scale = ((win_rect.w / 1180.0).min(win_rect.h / 760.0)).clamp(0.88, 1.80);
            let pad_x = (36.0 * ui_scale).clamp(28.0, 76.0);
            if self.center_axis {
                (win_rect.center_x() - 24.0).max(win_rect.x)
            } else {
                let left_w = if self.left_enlarged {
                    (win_rect.w * 0.46).clamp(340.0, 920.0)
                } else {
                    (win_rect.w * 0.43).clamp(300.0, 860.0)
                };
                let lc_w = (left_w - pad_x * 1.35).max(220.0);
                let lc_cx = win_rect.x + pad_x + lc_w * 0.5;
                (lc_cx + lc_w * 0.45).min(win_rect.x + left_w - 8.0)
            }
        };
        (left_col_right, right_capsule_left)
    }

    /// Returns `true` when logical cursor `(x, y)` lies inside the bottom-center home-indicator
    /// pill's hover hotzone. Intended for `AppUi::on_mouse_move` to wake idle repaints when
    /// entering/leaving the bottom pill hotzone EVEN when `lyrics_immersive_mode == false`.
    pub fn is_bottom_pill_hotzone(&self, x: f32, y: f32) -> bool {
        let hz = if self.bottom_pill_hotzone.w > 0.5 && self.bottom_pill_hotzone.h > 0.5 {
            self.bottom_pill_hotzone
        } else if self.last_draw_win_size.0 > 1 && self.last_draw_win_size.1 > 1 {
            let win_rect = RectF::new(
                0.0,
                0.0,
                self.last_draw_win_size.0 as f32,
                self.last_draw_win_size.1 as f32,
            );
            let (left_r, right_l) = self.compute_bottom_pill_guards(win_rect);
            bottom_pill_hotzone_rect(win_rect, left_r, right_l)
        } else {
            return false;
        };
        hz.w > 0.5 && hz.h > 0.5 && hz.contains(x, y)
    }

    /// Returns `true` while the bottom-center home-indicator pill is visible (or targeting visible)
    /// so paused idle timers stay armed to auto-hide it once `BOTTOM_PILL_IDLE_HIDE_SEC` elapses.
    #[inline]
    pub fn needs_bottom_pill_idle_timer(&self) -> bool {
        self.bottom_pill_alpha > 0.01 || self.bottom_pill_target > 0.01
    }

    /// Permanently auto-hiding step for the bottom-center white home-indicator pill
    /// (independent of `self.immersive_mode`). Called automatically by `step_immersive_corners`.
    pub fn step_bottom_pill(
        &mut self,
        win_rect: RectF,
        hovered_pt: (f32, f32),
        mouse_idle_sec: f32,
        dt_sec: f32,
        reduce_motion: bool,
    ) {
        let (left_r, right_l) = self.compute_bottom_pill_guards(win_rect);
        let hotzone = bottom_pill_hotzone_rect(win_rect, left_r, right_l);
        self.bottom_pill_hotzone = hotzone;
        let target = eval_bottom_pill_target(hotzone, hovered_pt, mouse_idle_sec);
        self.bottom_pill_target = target;
        if reduce_motion {
            self.bottom_pill_alpha = target;
        } else {
            let dt = dt_sec.clamp(0.001, 0.05);
            let k_in = (1.0 - (-16.0 * dt).exp()).clamp(0.05, 1.0);
            let k_out = (1.0 - (-7.5 * dt).exp()).clamp(0.03, 1.0);
            let k = if target > self.bottom_pill_alpha {
                k_in
            } else {
                k_out
            };
            self.bottom_pill_alpha += (target - self.bottom_pill_alpha) * k;
            if (self.bottom_pill_alpha - target).abs() < 0.004 {
                self.bottom_pill_alpha = target;
            }
        }
    }

    /// Returns `true` ONLY while the Lyrics track title overflows its layout box AND is actively
    /// scrolling right-to-left (returns `false` when fitting, `reduce_motion`, or resting during
    /// the 3-second pause so frame pacing drops cleanly to idle!).
    pub fn has_active_marquee(&self) -> bool {
        if self.marquee_reduce_motion {
            return false;
        }
        let Some((text_w, box_w)) = self.marquee_overflow_dims else {
            return false;
        };
        let elapsed = self.marquee_start_time.elapsed().as_secs_f32();
        eval_marquee_scroll(
            elapsed,
            text_w,
            box_w,
            MARQUEE_DEFAULT_SPEED_DIP_S,
            MARQUEE_DEFAULT_GAP_DIP,
            MARQUEE_DEFAULT_PAUSE_SEC,
        )
        .1
    }

    /// Returns `Some(rem_sec)` while resting in the 3-second marquee pause, `Some(0.0)` while
    /// actively scrolling, or `None` when the title fits statically or `reduce_motion` is enabled.
    pub fn marquee_pause_remaining_sec(&self) -> Option<f32> {
        if self.marquee_reduce_motion {
            return None;
        }
        let (text_w, box_w) = self.marquee_overflow_dims?;
        let elapsed = self.marquee_start_time.elapsed().as_secs_f32();
        eval_marquee_next_wake_sec(
            elapsed,
            text_w,
            box_w,
            MARQUEE_DEFAULT_SPEED_DIP_S,
            MARQUEE_DEFAULT_GAP_DIP,
            MARQUEE_DEFAULT_PAUSE_SEC,
        )
    }

    pub fn step_immersive_corners(
        &mut self,
        win_rect: RectF,
        hovered_pt: (f32, f32),
        mouse_idle_sec: f32,
        immersive: bool,
        force_visible: bool,
        dt_sec: f32,
        reduce_motion: bool,
    ) {
        self.immersive_mode = immersive;
        let targets = eval_immersive_corner_targets(
            win_rect,
            hovered_pt,
            mouse_idle_sec,
            immersive,
            force_visible,
        );
        self.immersive_corner_targets = targets;
        if reduce_motion {
            self.immersive_corner_alphas = targets;
        } else {
            let dt = dt_sec.clamp(0.001, 0.05);
            let k_in = (1.0 - (-16.0 * dt).exp()).clamp(0.05, 1.0);
            let k_out = (1.0 - (-8.5 * dt).exp()).clamp(0.03, 1.0);
            for i in 0..4 {
                let k = if targets[i] > self.immersive_corner_alphas[i] {
                    k_in
                } else {
                    k_out
                };
                self.immersive_corner_alphas[i] +=
                    (targets[i] - self.immersive_corner_alphas[i]) * k;
                if (self.immersive_corner_alphas[i] - targets[i]).abs() < 0.004 {
                    self.immersive_corner_alphas[i] = targets[i];
                }
            }
        }
        self.step_bottom_pill(win_rect, hovered_pt, mouse_idle_sec, dt_sec, reduce_motion);
    }

    #[inline]
    fn live_acoustic_latency_sec(raw_playhead_sec: f64) -> f64 {
        if raw_playhead_sec > 0.0 {
            let bin_lat = crate::binaural_dsp::fast_binaural_latency_sec();
            let base = if bin_lat > 0.0 { bin_lat } else { 0.010 };
            base + crate::plugins::audio_dsp::total_latency_sec()
        } else {
            0.0
        }
    }

    #[inline]
    fn calibrated_playhead(&self, raw_playhead_sec: f64) -> f64 {
        let acoustic_lat = if raw_playhead_sec > 0.0 {
            self.paused_frozen_acoustic_lat
                .unwrap_or_else(|| Self::live_acoustic_latency_sec(raw_playhead_sec))
        } else {
            0.0
        };
        (raw_playhead_sec - acoustic_lat + self.sync_offset_sec).max(0.0)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn step(
        &mut self,
        lyrics: Option<&ParsedLyrics>,
        lyrics_loading: bool,
        track_key: &str,
        playhead_sec: f64,
        is_playing: bool,
        bass_energy: f32,
        target_palette: Option<[Color; 4]>,
        viewport_h: f32,
        dt_sec: f32,
        reduce_motion: bool,
        latin_by_word: bool,
    ) {
        if !track_key.is_empty() && self.last_track_key != track_key {
            let prev = self.last_track_key.as_str();
            let in_place_upgrade = is_in_place_track_key_upgrade(
                prev,
                track_key,
                &self.last_track_meta,
                &self.current_track_meta,
            );
            if !prev.is_empty() && !in_place_upgrade {
                self.end_latched_playhead = None;
                self.last_nonzero_playhead_sec = 0.0;
                self.was_playing = false;
                self.paused_frozen_acoustic_lat = None;
                self.last_playing_acoustic_lat = None;
                self.marquee_start_time = std::time::Instant::now();
                if self
                    .translation_track_override
                    .as_ref()
                    .is_some_and(|(ov_key, _)| ov_key != track_key)
                {
                    self.translation_track_override = None;
                }
            } else if in_place_upgrade {
                if let Some((ref mut ov_key, _)) = self.translation_track_override {
                    if ov_key == prev {
                        *ov_key = track_key.to_string();
                    }
                }
            }
            self.last_track_key = track_key.to_string();
            self.last_track_meta = self.current_track_meta.clone();
        } else if !track_key.is_empty()
            && self.last_track_meta.0.is_empty()
            && !self.current_track_meta.0.is_empty()
        {
            self.last_track_meta = self.current_track_meta.clone();
        }
        if !track_key.is_empty() && self.last_offset_track_key != track_key {
            if self.last_offset_meta_key.is_empty() {
                let prev = self.last_offset_track_key.as_str();
                let in_place_upgrade = is_in_place_track_key_upgrade(
                    prev,
                    track_key,
                    &self.last_offset_track_meta,
                    &self.current_track_meta,
                );
                if !prev.is_empty() && !in_place_upgrade {
                    self.sync_offset_sec = 0.0;
                }
            } else if let Some(rest) = track_key.strip_prefix("meta:") {
                let tk_meta = rest.split('#').next().unwrap_or("");
                if !tk_meta.is_empty() && tk_meta != self.last_offset_meta_key {
                    self.sync_offset_sec = 0.0;
                    self.last_offset_meta_key = tk_meta.to_string();
                }
            } else if !self.current_track_meta.0.is_empty() && !self.last_offset_title.is_empty() {
                let prev_title = self.last_offset_title.to_lowercase();
                let prev_artist = self.last_offset_artist.to_lowercase();
                if !track_meta_matches(
                    &prev_title,
                    &prev_artist,
                    &self.current_track_meta.0,
                    &self.current_track_meta.1,
                ) {
                    self.sync_offset_sec = 0.0;
                }
            }
            self.last_offset_track_key = track_key.to_string();
            self.last_offset_track_meta = self.current_track_meta.clone();
        } else if !track_key.is_empty()
            && self.last_offset_track_meta.0.is_empty()
            && !self.current_track_meta.0.is_empty()
        {
            self.last_offset_track_meta = self.current_track_meta.clone();
        }
        self.animator.latin_by_word = latin_by_word;
        // Preserve true elapsed frame dt (up to 2.0s) so low-end 15-25 FPS hardware does not
        // run lyrics springs/staggers in slow motion and >250ms stutters trigger hitch recovery!
        let dt = if dt_sec.is_finite() {
            dt_sec.clamp(0.001, 2.0)
        } else {
            1.0 / 60.0
        };
        let phase_dt = dt.min(0.10);
        let speed = if is_playing {
            0.34 + bass_energy * 0.65
        } else {
            0.08
        };
        // Always advance flowing aurora phase so「减弱动态效果」/「降低透明度」never freeze the lyrics aurora!
        self.mesh_phase = (self.mesh_phase + phase_dt * speed) % 1000.0;

        if let Some(pal) = target_palette {
            let k = (1.0 - (-dt * 2.4).exp()).clamp(0.01, 1.0);
            for i in 0..4 {
                self.smooth_palette[i] = self.smooth_palette[i].lerp(pal[i], k);
            }
        }

        // Apple Music cover spring: 1.00 when playing, 0.83 when paused (sub-stepped & hitch-safe!)
        let cov_target = if is_playing { 1.0 } else { 0.83 };
        let mut cov_sp = Spring1D {
            value: self.cover_scale,
            velocity: self.cover_vel,
            target: cov_target,
            mass: 1.0,
            stiffness: 135.0,
            damping: 20.5,
        };
        cov_sp.step(dt);
        self.cover_scale = cov_sp.value.clamp(0.75, 1.06);
        self.cover_vel = cov_sp.velocity;

        // Smart centering spring:
        // - Queue open -> NEVER center cover (split layout for right-column Up Next queue!)
        // - Lyrics explicitly hidden (and queue closed) -> smoothly center album cover + controls!
        // - Otherwise -> hold split up to 6.0s while fetching, then center if instrumental/no lyrics
        let (lyr_hash, is_no_lyrics) = self.lyrics_meta_cached(lyrics);
        let has_synced_lyrics = lyrics.is_some_and(|l| !l.lines.is_empty()) && !is_no_lyrics;
        if self.show_queue {
            self.loading_hold_sec = 0.0;
            self.center_layout_spring.target = 0.0;
        } else if !self.show_lyrics {
            self.loading_hold_sec = 0.0;
            self.center_layout_spring.target = 1.0;
        } else if lyrics_loading && lyrics.is_none() && self.loading_hold_sec < 6.0 {
            self.loading_hold_sec += dt;
            self.center_layout_spring.target = 0.0;
        } else {
            if !lyrics_loading {
                self.loading_hold_sec = 0.0;
            }
            self.center_layout_spring.target = if is_no_lyrics { 1.0 } else { 0.0 };
        }
        if reduce_motion {
            self.center_layout_spring.snap(self.center_layout_spring.target);
        } else {
            self.center_layout_spring.step(dt);
        }
        self.queue_panel_spring.target = if self.show_queue { 1.0 } else { 0.0 };
        if reduce_motion {
            self.queue_panel_spring.snap(self.queue_panel_spring.target);
        } else {
            self.queue_panel_spring.step(dt);
            if self.queue_panel_spring.is_settled_norm() {
                self.queue_panel_spring.snap(self.queue_panel_spring.target);
            }
        }

        // Loading 3-dots breathing wave + match-success blur reveal transition (per-track reset)
        if !track_key.is_empty() && self.lyrics_reveal_track_key != track_key {
            let prev = self.lyrics_reveal_track_key.as_str();
            let in_place_upgrade = is_in_place_track_key_upgrade(
                prev,
                track_key,
                &self.lyrics_reveal_track_meta,
                &self.current_track_meta,
            );
            if !prev.is_empty() && !in_place_upgrade {
                self.lyrics_reveal_progress = 1.0;
                self.loading_dots_exit = 0.0;
                self.loading_dots_phase = 0.0;
                self.was_waiting_for_lyrics = false;
                self.was_loading_dots_shown = false;
            }
            self.lyrics_reveal_track_key.clear();
            self.lyrics_reveal_track_key.push_str(track_key);
            self.lyrics_reveal_track_meta = self.current_track_meta.clone();
        } else if !track_key.is_empty()
            && self.lyrics_reveal_track_meta.0.is_empty()
            && !self.current_track_meta.0.is_empty()
        {
            self.lyrics_reveal_track_meta = self.current_track_meta.clone();
        }

        if !has_synced_lyrics {
            self.was_waiting_for_lyrics = true;
            self.lyrics_reveal_progress = 1.0;
            if lyrics_loading {
                self.was_loading_dots_shown = true;
                self.loading_dots_exit = 0.0;
                if !reduce_motion {
                    self.loading_dots_phase =
                        (self.loading_dots_phase + dt * 3.6) % (std::f32::consts::TAU * 100.0);
                }
            } else {
                if self.was_loading_dots_shown {
                    self.was_loading_dots_shown = false;
                    self.loading_dots_exit = if reduce_motion { 0.0 } else { 1.0 };
                }
                if reduce_motion {
                    self.loading_dots_exit = 0.0;
                } else if self.loading_dots_exit > 0.0 {
                    self.loading_dots_exit =
                        (self.loading_dots_exit - dt / LOADING_DOTS_EXIT_DURATION_SEC).max(0.0);
                    self.loading_dots_phase =
                        (self.loading_dots_phase + dt * 3.6) % (std::f32::consts::TAU * 100.0);
                }
            }
        } else if lyrics_loading {
            self.was_waiting_for_lyrics = true;
            if reduce_motion {
                self.loading_dots_exit = 0.0;
                self.lyrics_reveal_progress = 1.0;
            } else if self.loading_dots_exit > 0.0 {
                self.loading_dots_exit =
                    (self.loading_dots_exit - dt / LOADING_DOTS_EXIT_DURATION_SEC).max(0.0);
            }
        } else {
            if self.was_waiting_for_lyrics {
                self.was_waiting_for_lyrics = false;
                if reduce_motion {
                    self.lyrics_reveal_progress = 1.0;
                    self.loading_dots_exit = 0.0;
                    self.was_loading_dots_shown = false;
                } else {
                    self.lyrics_reveal_progress = 0.0;
                    if self.was_loading_dots_shown {
                        self.loading_dots_exit = 1.0;
                        self.was_loading_dots_shown = false;
                    }
                }
            }
            if reduce_motion {
                self.lyrics_reveal_progress = 1.0;
                self.loading_dots_exit = 0.0;
                self.was_loading_dots_shown = false;
            } else {
                if self.lyrics_reveal_progress < 1.0 {
                    self.lyrics_reveal_progress =
                        (self.lyrics_reveal_progress + dt / LYRICS_REVEAL_DURATION_SEC).min(1.0);
                }
                if self.loading_dots_exit > 0.0 {
                    self.loading_dots_exit =
                        (self.loading_dots_exit - dt / LOADING_DOTS_EXIT_DURATION_SEC).max(0.0);
                    self.loading_dots_phase =
                        (self.loading_dots_phase + dt * 3.6) % (std::f32::consts::TAU * 100.0);
                }
            }
        }
        self.last_step_lyrics_loading = lyrics_loading;
        self.last_step_reduce_motion = reduce_motion;
        self.last_step_has_synced_lyrics = has_synced_lyrics;

        self.animator.lift_distance_scale = self.lift_distance.scale();
        self.step_queue_scroll(dt, reduce_motion);

        // Detect external user seek / scrub / prev-next reset before our own offset clamp check
        let external_seek = self.animator.clamp_reset_seq() != self.seen_clamp_reset_seq;
        if external_seek {
            self.end_latched_playhead = None;
            self.last_nonzero_playhead_sec = playhead_sec;
        }

        // End-of-playlist scroll-back latch:
        // When a playlist finishes and playback stops on the same track, SMTC/agent often drops
        // `position_sec` back to `0.0`. Latch the end playhead so lyrics rest serenely at the
        // final line instead of scrolling all the way back to line 0, and release immediately
        // on explicit seek/scrub, play resume, or track change.
        let effective_playhead = if is_playing {
            if self.end_latched_playhead.is_some()
                || playhead_sec > 0.05
                || self.last_nonzero_playhead_sec <= 1.5
            {
                self.last_nonzero_playhead_sec = playhead_sec;
            }
            self.end_latched_playhead = None;
            playhead_sec
        } else if !external_seek
            && self.end_latched_playhead.is_none()
            && playhead_sec < self.last_nonzero_playhead_sec
            && (self.last_nonzero_playhead_sec - playhead_sec) < 1.5
        {
            // Pause anti-backward jitter hold: ignore < 1.5s non-seek backward snaps while
            // pausing or paused so lyrics stay rock-solid, while explicit seeks (which bump
            // `clamp_reset_seq` / `external_seek`) or >= 1.5s external seeks jump immediately.
            self.last_nonzero_playhead_sec
        } else if playhead_sec > 1.5 {
            self.last_nonzero_playhead_sec = playhead_sec;
            self.end_latched_playhead = None;
            playhead_sec
        } else if playhead_sec <= 1.2 {
            if let Some(latched) = self.end_latched_playhead {
                if playhead_sec > 0.05 && (playhead_sec - self.last_raw_playhead_sec).abs() > 0.05
                {
                    self.end_latched_playhead = None;
                    self.last_nonzero_playhead_sec = playhead_sec;
                    playhead_sec
                } else {
                    latched
                }
            } else {
                let near_lyrics_end = lyrics
                    .and_then(|l| l.lines.last())
                    .map(|last_line| {
                        self.last_nonzero_playhead_sec > 1.5
                            && self.last_nonzero_playhead_sec
                                >= (last_line.start_sec - 4.0).max(1.5)
                    })
                    .unwrap_or(false);
                let abrupt_stop_snap =
                    self.was_playing && self.last_nonzero_playhead_sec >= 12.0;
                if !external_seek && (near_lyrics_end || abrupt_stop_snap) {
                    self.end_latched_playhead = Some(self.last_nonzero_playhead_sec);
                    self.last_nonzero_playhead_sec
                } else {
                    playhead_sec
                }
            }
        } else {
            self.last_nonzero_playhead_sec = playhead_sec;
            playhead_sec
        };
        if is_playing {
            self.paused_frozen_acoustic_lat = None;
            if effective_playhead > 0.0 {
                self.last_playing_acoustic_lat =
                    Some(Self::live_acoustic_latency_sec(effective_playhead));
            }
        } else if self.paused_frozen_acoustic_lat.is_none() && effective_playhead > 0.0 {
            let frozen_lat = self
                .last_playing_acoustic_lat
                .filter(|&lat| lat > 0.0)
                .unwrap_or_else(|| Self::live_acoustic_latency_sec(effective_playhead));
            self.paused_frozen_acoustic_lat = Some(frozen_lat);
        }
        self.was_playing = is_playing;

        if (self.sync_offset_sec - self.last_calibrated_offset_sec).abs() > 1e-5 {
            self.animator.reset_word_clamps();
        }
        self.seen_clamp_reset_seq = self.animator.clamp_reset_seq();
        self.last_raw_playhead_sec = playhead_sec;
        self.last_calibrated_offset_sec = self.sync_offset_sec;
        self.synced_playhead_sec = self.calibrated_playhead(effective_playhead);
        if let Some(lyr) = lyrics {
            // Reuse the O(1) cached content hash (no per-frame full-song FNV-1a re-hash).
            self.animator.bind_lyrics_with_hash(track_key, lyr, lyr_hash);
            self.animator
                .step(lyr, self.synced_playhead_sec, viewport_h, dt);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &mut self,
        r: &mut D2DRenderer,
        win_rect: RectF,
        smtc: &SmtcState,
        artwork_key: Option<&str>,
        lyrics: Option<&ParsedLyrics>,
        lyrics_key: &str,
        lyrics_loading: bool,
        playback_loading: bool,
        spinner_phase: f32,
        bass_energy: f32,
        shuffle_on: bool,
        repeat_on: bool,
        hovered_pt: (f32, f32),
        mouse_down: bool,
        is_maximized: bool,
        reduce_motion: bool,
        _reduce_transparency: bool,
        glass_off: bool,
        latin_by_word: bool,
        non_emph_fx: NonEmphasisLyricsEffect,
        auto_emphasis: bool,
        tagged_emphasis_fx: LyricsEmphasisEffectConfig,
        auto_emphasis_fx: LyricsEmphasisEffectConfig,
        frontier_wave: bool,
        end_hold_glow: bool,
        sheet_alpha: f32,
        motion_frame: Option<&MotionFrameSnapshot>,
    ) {
        let sa = sheet_alpha.clamp(0.0, 1.0);
        self.animator.latin_by_word = latin_by_word;
        self.tagged_emphasis_fx = tagged_emphasis_fx;
        self.auto_emphasis_fx = auto_emphasis_fx;
        self.hit_zones.clear();
        self.progress_bar_rect = RectF::default();
        self.volume_bar_rect = RectF::default();

        let title_trim = smtc.title.trim();
        let artist_trim = smtc.artist.trim();
        if !title_trim.is_empty() {
            self.sync_track_meta(title_trim, artist_trim);
            let meta_changed = !self.last_offset_title.is_empty()
                && (!self.last_offset_title.eq_ignore_ascii_case(title_trim)
                    || !self.last_offset_artist.eq_ignore_ascii_case(artist_trim));
            if meta_changed {
                self.sync_offset_sec = 0.0;
                self.end_latched_playhead = None;
                self.last_nonzero_playhead_sec = 0.0;
                self.was_playing = false;
                self.paused_frozen_acoustic_lat = None;
                self.last_playing_acoustic_lat = None;
                self.last_raw_playhead_sec = smtc.position_sec;
                self.last_calibrated_offset_sec = 0.0;
                self.synced_playhead_sec = self.calibrated_playhead(smtc.position_sec);
            }
            if !self.last_offset_title.eq_ignore_ascii_case(title_trim)
                || !self.last_offset_artist.eq_ignore_ascii_case(artist_trim)
            {
                self.last_offset_title.clear();
                self.last_offset_title.push_str(title_trim);
                self.last_offset_artist.clear();
                self.last_offset_artist.push_str(artist_trim);
                self.last_offset_meta_key = format!(
                    "{}|{}",
                    title_trim.to_lowercase(),
                    artist_trim.to_lowercase()
                );
            }
        }

        if !lyrics_key.is_empty() && self.last_track_key.is_empty() {
            self.last_track_key = lyrics_key.to_string();
        }
        let effective_show_trans = self.effective_show_translation();
        let (lyr_hash, is_lyrics_instrumental) = self.lyrics_meta_cached(lyrics);
        let bmp_sig = (lyrics_key.len(), lyr_hash, effective_show_trans);
        if self.cached_bmp_track_sig != bmp_sig
            || !self.cached_bmp_track_tag.starts_with(lyrics_key)
        {
            self.cached_bmp_track_tag = format!(
                "{}#h:{:016x}#tr:{}",
                lyrics_key, lyr_hash, effective_show_trans as u8
            );
            self.cached_bmp_track_sig = bmp_sig;
        }
        r.set_lyrics_bmp_track(&self.cached_bmp_track_tag);

        // 1. True GPU Rotating Album-Artwork Mesh Background (1:1 with LyricsBlossom & MusicFreeBlur!)
        // Always preserved even when「降低透明度」is enabled so UI opacity never disables Lyrics aurora!
        let prev_aurora_seq = r.lyrics_aurora_bake_seq();
        let drew_mesh = r.draw_lyrics_artwork_mesh_bg(
            win_rect,
            artwork_key,
            self.mesh_phase,
            bass_energy,
            &self.smooth_palette,
            self.music_free_blur,
        );
        let new_aurora_seq = r.lyrics_aurora_bake_seq();
        self.last_frame_aurora_rebaked =
            !drew_mesh || new_aurora_seq != prev_aurora_seq || new_aurora_seq != self.last_seen_aurora_bake_seq;
        self.last_seen_aurora_bake_seq = new_aurora_seq;
        self.last_draw_drew_mesh = drew_mesh;
        self.last_draw_win_size = (win_rect.w.round() as i32, win_rect.h.round() as i32);
        let pill_moving = (self.bottom_pill_alpha - self.bottom_pill_target).abs() > 0.008
            || (self.bottom_pill_alpha - self.last_draw_bottom_pill_alpha).abs() > 0.001;
        self.last_draw_corners_moving = (0..4).any(|i| {
            (self.immersive_corner_alphas[i] - self.immersive_corner_targets[i]).abs() > 0.008
        }) || pill_moving;
        self.last_draw_bottom_pill_alpha = self.bottom_pill_alpha;

        if !drew_mesh {
            // Fallback aurora orbs + dark contrast veil routed through the FP16 + TPDF dither
            // pipeline (artwork mesh already folds the dark contrast veil into FP16 ColorMatrix).
            r.draw_lyrics_fallback_aurora_bg(
                win_rect,
                self.mesh_phase,
                bass_energy,
                &self.smooth_palette,
                self.music_free_blur,
            );
        }

        // Unified Top-Bar Geometry (`Y = 14.0`, `H = 34.0`, `R = 17.0` -> `center_y = 31.0`)
        if !self.portrait_mode_initialized || reduce_motion {
            let want_p = if win_rect.w < Theme::COMPACT_WIDTH { 1.0 } else { 0.0 };
            let lyrics_vis = self.show_lyrics
                && !self.show_queue
                && (lyrics_loading || lyrics.filter(|_| !is_lyrics_instrumental).is_some());
            let detailed = lyrics_vis || self.show_queue;
            self.portrait_mode_spring.snap(want_p);
            self.compact_detail_spring.snap(if detailed { 1.0 } else { 0.0 });
            self.compact_lyrics_spring.snap(if lyrics_vis { 1.0 } else { 0.0 });
            self.portrait_mode_initialized = true;
            self.compact_was_lyrics_visible = lyrics_vis;
        }
        let portrait_raw = self.portrait_mode_spring.value.clamp(0.0, 1.0);
        if portrait_raw >= 0.995 {
            self.draw_portrait_player(
                r,
                win_rect,
                smtc,
                artwork_key,
                motion_frame,
                lyrics.filter(|_| !is_lyrics_instrumental),
                lyrics_key,
                lyrics_loading,
                playback_loading,
                spinner_phase,
                shuffle_on,
                repeat_on,
                hovered_pt,
                mouse_down,
                is_maximized,
                reduce_motion,
                non_emph_fx,
                auto_emphasis,
                frontier_wave,
                end_hold_glow,
                sa,
            );
            return;
        }
        if portrait_raw > 0.005 {
            self.draw_responsive_morph_player(
                r,
                win_rect,
                smtc,
                artwork_key,
                motion_frame,
                lyrics.filter(|_| !is_lyrics_instrumental),
                lyrics_key,
                lyrics_loading,
                playback_loading,
                spinner_phase,
                shuffle_on,
                repeat_on,
                hovered_pt,
                mouse_down,
                is_maximized,
                reduce_motion,
                non_emph_fx,
                auto_emphasis,
                frontier_wave,
                end_hold_glow,
                sa,
                portrait_raw,
            );
            return;
        }
        let top_y = win_rect.y + Theme::TOP_BAR_Y;
        let btn_h = Theme::TOP_BAR_H;
        let btn_r = Theme::TOP_BAR_RADIUS;
        let [a_tl, a_tr, _a_bl, a_br] = self.immersive_corner_alphas;

        // Precompute exact corner button-cluster bounds for tight X-ROI glass strips (P0-8:
        // only refresh strips when the 30 Hz aurora/background or layout/visibility actually changed!).
        let close_btn = RectF::new(win_rect.x + 20.0, top_y, btn_h, btn_h);
        let close_x = win_rect.right() - 18.0 - btn_h;
        let (max_x, min_x, fs_btn, fs_exit_txt_w) = if self.is_fullscreen {
            let min_x = close_x - 8.0 - btn_h;
            let exit_lbl = crate::i18n::translate_ui_text("退出全屏");
            let txt_w = r.measure_single_line_text_width(exit_lbl.as_ref(), 12.2, 600);
            let fs_pill_w = (txt_w + 16.0 + 6.0 + 26.0).clamp(96.0, 214.0);
            let fs_btn = RectF::new(min_x - 14.0 - fs_pill_w, top_y, fs_pill_w, btn_h);
            (min_x, min_x, fs_btn, txt_w)
        } else {
            let max_x = close_x - 8.0 - btn_h;
            let min_x = max_x - 8.0 - btn_h;
            let fs_btn = RectF::new(min_x - 14.0 - btn_h, top_y, btn_h, btn_h);
            (max_x, min_x, fs_btn, 0.0)
        };
        let lt_pill_w = match self.listen_together_pill {
            Some((true, _)) => 126.0f32,
            Some((false, _)) => 78.0f32,
            None => 0.0f32,
        };
        let tr_left = if lt_pill_w > 0.0 {
            fs_btn.x - 12.0 - lt_pill_w
        } else {
            fs_btn.x
        };
        let use_lyrics_glass_batch = !glass_off
            && r.glass_refraction_blend() > 0.01
            && (a_tl > 0.02 || a_tr > 0.02 || a_br > 0.02);
        if use_lyrics_glass_batch {
            let mut top_spans = [(0.0f32, 0.0f32); 2];
            let mut top_span_cnt = 0u8;
            if a_tl > 0.02 {
                top_spans[top_span_cnt as usize] = (close_btn.x - 8.0, close_btn.right() + 8.0);
                top_span_cnt += 1;
            }
            if a_tr > 0.02 {
                top_spans[top_span_cnt as usize] = (tr_left - 8.0, close_x + btn_h + 8.0);
                top_span_cnt += 1;
            }
            let bot_span = if a_br > 0.02 {
                let br_x = win_rect.right() - BR_PILL_W - 24.0;
                Some((br_x - 8.0, br_x + BR_PILL_W + 8.0))
            } else {
                None
            };
            let top_strip_dip = if top_span_cnt > 0 {
                (top_y + btn_h + 12.0).max(60.0)
            } else {
                0.0
            };
            let bot_strip_dip = if a_br > 0.02 {
                let pill_top = win_rect.bottom() - BR_PILL_H - 18.0;
                (r.logical_height() - pill_top + 12.0).max(BR_PILL_H + 30.0)
            } else {
                0.0
            };

            let fallback_pal_hash = if drew_mesh {
                0u64
            } else {
                let mut h: u64 = 0xcbf2_9ce4_8422_2325;
                for c in &self.smooth_palette {
                    for ch in [c.r, c.g, c.b] {
                        let q = (ch.clamp(0.0, 1.0) * 255.0).round() as u64;
                        h ^= q;
                        h = h.wrapping_mul(0x0100_0000_01b3);
                    }
                }
                let bq = (bass_energy.clamp(0.0, 2.0) * 100.0).round() as u64;
                h ^= bq;
                h.wrapping_mul(0x0100_0000_01b3)
            };
            let mut cur_sig = LyricsGlassBgSig {
                valid: true,
                drew_mesh,
                aurora_bake_seq: r.lyrics_aurora_bake_seq(),
                glass_write_gen: r.glass_snapshot_write_gen(),
                in_transition_sheet: r.is_in_lyrics_transition_sheet(),
                free_blur: self.music_free_blur,
                is_fullscreen: self.is_fullscreen,
                tr_left_q: (tr_left * 2.0).round() as i32,
                win_x_q: (win_rect.x * 2.0).round() as i32,
                win_y_q: (win_rect.y * 2.0).round() as i32,
                win_w_q: (win_rect.w * 2.0).round() as i32,
                win_h_q: (win_rect.h * 2.0).round() as i32,
                fallback_phase_q: if drew_mesh {
                    0
                } else {
                    (self.mesh_phase * 100.0).round() as u32
                },
                fallback_pal_hash,
            };
            let dirty_mask = if self.last_glass_bg_sig == cur_sig {
                0
            } else {
                BACKDROP_DIRTY_ALL
            };
            r.set_glass_snapshot_x_rois(top_spans, top_span_cnt, bot_span);
            r.begin_glass_backdrop_snapshot_strips_ex(
                false,
                top_strip_dip,
                bot_strip_dip,
                None,
                dirty_mask,
            );
            cur_sig.glass_write_gen = r.glass_snapshot_write_gen();
            self.last_glass_bg_sig = cur_sig;
        } else {
            self.last_glass_bg_sig.valid = false;
        }

        // Collect top-bar control hit zones and append them at the very END of `draw()` so
        // top-bar controls ALWAYS take priority over lyric rows in `hit_test_click` (`.iter().rev()`).
        let mut top_bar_hit_zones: Vec<LyricsHitZone> = Vec::with_capacity(6);
        // Airy micro-elevation for floating glass controls over Lyrics aurora (calibrated to iPadOS 26: ~0.26)
        let prev_glass_sh_scale = r.glass_shadow_scale();
        r.set_glass_shadow_scale(0.26);

        // Top-Left Close Chevron (clean flat style matching narrow mode: no glass border or fill)
        if a_tl > 0.02 {
            let pushed_tl = if a_tl < 0.995 {
                r.push_opacity_layer(close_btn.inset(-14.0, -14.0), a_tl)
            } else {
                false
            };
            let close_hov = close_btn.contains(hovered_pt.0, hovered_pt.1);
            if close_hov {
                let fa = if mouse_down { 0.30 } else { 0.14 };
                r.fill_rounded_rect(close_btn, btn_r, Color::rgba(255, 255, 255, fa));
            }
            r.draw_icon(
                SfIcon::ChevronDown,
                close_btn.inset(8.5, 8.5),
                Color::rgba(255, 255, 255, if close_hov { 1.0 } else { 0.90 }),
            );
            if pushed_tl {
                r.pop_layer();
            }
            if a_tl > 0.20 {
                top_bar_hit_zones.push(LyricsHitZone {
                    rect: close_btn,
                    action: LyricsHitAction::CloseLyrics,
                    line_idx: None,
                });
            }
        }

        // Top-Right Unified Controls (clean flat style matching narrow mode: no glass border or fill)
        if a_tr > 0.02 {
            let tr_bounds = RectF::new(
                tr_left - 14.0,
                top_y - 12.0,
                (close_x + btn_h - tr_left) + 28.0,
                btn_h + 24.0,
            );
            let pushed_tr = if a_tr < 0.995 {
                r.push_opacity_layer(tr_bounds, a_tr)
            } else {
                false
            };
            if let Some((lt_active, ref lt_lbl)) = self.listen_together_pill.clone() {
                let lt_r = RectF::new(fs_btn.x - 12.0 - lt_pill_w, top_y, lt_pill_w, btn_h);
                let lt_hov = lt_r.contains(hovered_pt.0, hovered_pt.1);
                if lt_active {
                    let fa = if lt_hov && mouse_down {
                        0.42
                    } else if lt_hov {
                        0.34
                    } else {
                        0.26
                    };
                    r.fill_rounded_rect(lt_r, btn_r, Color::rgba(236, 65, 65, fa));
                } else if lt_hov {
                    let fa = if mouse_down { 0.28 } else { 0.14 };
                    r.fill_rounded_rect(lt_r, btn_r, Color::rgba(255, 255, 255, fa));
                }
                if lt_active {
                    r.fill_circle(lt_r.x + 13.0, lt_r.center_y(), 3.6, Theme::SIGNAL_GREEN);
                    r.draw_text(
                        lt_lbl,
                        RectF::new(lt_r.x + 21.0, lt_r.y, lt_r.w - 27.0, lt_r.h),
                        12.0,
                        600,
                        Theme::TEXT_PRIMARY,
                        TextAlign::Left,
                        true,
                        false,
                    );
                } else {
                    r.draw_text(
                        lt_lbl,
                        lt_r.inset(6.0, 0.0),
                        12.2,
                        if lt_hov { 600 } else { 500 },
                        Theme::TEXT_PRIMARY,
                        TextAlign::Center,
                        true,
                        false,
                    );
                }
                if a_tr > 0.20 {
                    top_bar_hit_zones.push(LyricsHitZone {
                        rect: lt_r,
                        action: LyricsHitAction::OpenListenTogether,
                        line_idx: None,
                    });
                }
            }
            {
                let fs_hov = fs_btn.contains(hovered_pt.0, hovered_pt.1);
                if fs_hov {
                    let fa = if mouse_down { 0.30 } else { 0.14 };
                    r.fill_rounded_rect(fs_btn, btn_r, Color::rgba(255, 255, 255, fa));
                }
                let fg = if fs_hov {
                    Theme::TEXT_PRIMARY
                } else {
                    Color::rgba(255, 255, 255, 0.90)
                };
                if self.is_fullscreen {
                    let content_w = (16.0 + 6.0 + fs_exit_txt_w).min(fs_btn.w - 16.0);
                    let start_x = fs_btn.center_x() - content_w * 0.5;
                    let ic_r = RectF::new(start_x, fs_btn.center_y() - 8.0, 16.0, 16.0);
                    r.draw_icon(SfIcon::FullscreenExit, ic_r, fg);
                    r.draw_text(
                        "退出全屏",
                        RectF::new(
                            ic_r.right() + 6.0,
                            fs_btn.y,
                            (fs_btn.right() - ic_r.right() - 10.0).max(20.0),
                            fs_btn.h,
                        ),
                        12.2,
                        600,
                        fg,
                        TextAlign::Left,
                        true,
                        false,
                    );
                } else {
                    r.draw_icon(SfIcon::FullscreenEnter, fs_btn.inset(10.0, 10.0), fg);
                }
                if a_tr > 0.20 {
                    top_bar_hit_zones.push(LyricsHitZone {
                        rect: fs_btn,
                        action: LyricsHitAction::ToggleFullscreen,
                        line_idx: None,
                    });
                }
            }
            let win_btns: [(f32, SfIcon, LyricsHitAction, bool); 3] = [
                (min_x, SfIcon::WinMinimize, LyricsHitAction::WinMinimize, false),
                (
                    max_x,
                    if is_maximized {
                        SfIcon::WinRestore
                    } else {
                        SfIcon::WinMaximize
                    },
                    LyricsHitAction::WinToggleMaximize,
                    false,
                ),
                (close_x, SfIcon::WinClose, LyricsHitAction::WinClose, true),
            ];
            for (idx, (wx, wic, wact, is_cls)) in win_btns.into_iter().enumerate() {
                if self.is_fullscreen && idx == 1 {
                    continue;
                }
                let wb = RectF::new(wx, top_y, btn_h, btn_h);
                let whov = wb.contains(hovered_pt.0, hovered_pt.1);
                if whov {
                    let fill = if is_cls {
                        Color::rgba(232, 17, 35, if mouse_down { 0.92 } else { 0.80 })
                    } else {
                        Color::rgba(255, 255, 255, if mouse_down { 0.30 } else { 0.14 })
                    };
                    r.fill_rounded_rect(wb, btn_r, fill);
                }
                r.draw_icon(
                    wic,
                    wb.inset(10.0, 10.0),
                    Color::rgba(255, 255, 255, if whov { 1.0 } else { 0.90 }),
                );
                if a_tr > 0.20 {
                    top_bar_hit_zones.push(LyricsHitZone {
                        rect: wb,
                        action: wact,
                        line_idx: None,
                    });
                }
            }
            if pushed_tr {
                r.pop_layer();
            }
        }
        r.set_glass_shadow_scale(prev_glass_sh_scale);

        // Responsive stage layout (split view or centered idle/no-lyrics stage)
        let center_t = self.center_layout_spring.value.clamp(0.0, 1.0);
        let stage = compute_lyrics_stage_layout(
            win_rect,
            self.left_enlarged,
            self.center_axis,
            center_t,
            self.cover_scale,
        );
        let right_col = stage.right_col;
        let ctrl_scale = stage.ctrl_scale;

        if self.show_queue {
            self.queue_column_rect = right_col;
            self.lyrics_column_rect = RectF::default();
        } else {
            self.queue_column_rect = RectF::default();
            self.lyrics_column_rect = if center_t > 0.85 || !self.show_lyrics {
                RectF::default()
            } else {
                right_col
            };
        }

        // --- Draw Left Column (or Centered Stage when Lyrics Hidden / Instrumental): ---
        let cov_radius = stage.cov_radius;
        let cov_rect = stage.cov_rect;

        // Airy rounded-rectangle SDF elevation shadow beneath album cover (zero muddy black halo,
        // zero 8-bit banding — calibrated to iPadOS 26 ~10% peak below bottom edge, 0% by 22 DIP)
        r.draw_soft_cover_shadow(
            cov_rect,
            cov_radius,
            (7.5 * ctrl_scale).clamp(5.0, 11.0),
            (11.5 * ctrl_scale).clamp(8.5, 16.0),
            0.14 * sa,
        );

        let drew_motion = if !reduce_motion {
            motion_frame
                .map(|mf| r.draw_motion_artwork(mf, cov_rect, cov_radius, sa))
                .unwrap_or(false)
        } else {
            false
        };
        self.last_draw_cover_rect = cov_rect;
        self.last_draw_had_motion_cover = drew_motion;
        self.last_draw_right_col_rect = if self.show_queue
            || self.queue_panel_spring.value > 0.01
            || (self.show_lyrics && center_t <= 0.85)
        {
            right_col
        } else {
            RectF::default()
        };
        let drew_art = drew_motion
            || artwork_key
                .map(|k| r.draw_rounded_artwork(k, true, cov_rect, cov_radius, sa))
                .unwrap_or(false);
        if !drew_art {
            r.fill_rounded_rect(cov_rect, cov_radius, Color::rgba(255, 255, 255, 0.10));
            r.draw_icon(
                SfIcon::MusicNote,
                stage.placeholder_note_rect,
                Color::rgba(255, 255, 255, 0.45),
            );
        }
        r.stroke_rounded_rect(cov_rect, cov_radius, Color::rgba(255, 255, 255, 0.16), 1.0);

        let meta_x = stage.meta_x;
        let meta_w = stage.meta_w;

        let title_owned;
        let title: &str = if smtc.title.is_empty() {
            title_owned = crate::i18n::translate_ui_text("未在播放").into_owned();
            &title_owned
        } else {
            &smtc.title
        };
        let artist = if playback_loading {
            "正在连接音源准备播放…"
        } else if smtc.artist.is_empty() {
            "选择曲目开始聆听"
        } else {
            &smtc.artist
        };
        let title_rect = stage.title_rect;
        self.last_draw_title_rect = title_rect;
        if self.marquee_title_key != title {
            self.marquee_title_key.clear();
            self.marquee_title_key.push_str(title);
            self.marquee_start_time = std::time::Instant::now();
        }
        self.marquee_reduce_motion = reduce_motion;
        let measured_title_w = r.measure_single_line_text_width(title, stage.title_sz, 700);
        if measured_title_w > title_rect.w + 0.5 {
            self.marquee_overflow_dims = Some((measured_title_w, title_rect.w));
        } else {
            self.marquee_overflow_dims = None;
        }
        let marquee_elapsed = self.marquee_start_time.elapsed().as_secs_f32();
        let _ = r.draw_marquee_text(
            title,
            title_rect,
            stage.title_sz,
            700,
            Theme::TEXT_PRIMARY,
            true,
            marquee_elapsed,
            reduce_motion,
        );
        // Clean borderless `•••` icon centered vertically with title/artist block
        let dots_btn = stage.dots_btn;
        self.last_draw_dots_btn_rect = dots_btn;
        let dots_hov = dots_btn.contains(hovered_pt.0, hovered_pt.1);
        if dots_hov && mouse_down {
            r.fill_rounded_rect(dots_btn, dots_btn.h * 0.5, Color::rgba(255, 255, 255, 0.12));
        }
        let dots_scale = if dots_hov && mouse_down {
            0.93
        } else if dots_hov {
            1.08
        } else {
            1.0
        };
        let dots_ic_sz = dots_btn.w * 0.54 * dots_scale;
        let dots_ic_rect = RectF::new(
            dots_btn.center_x() - dots_ic_sz * 0.5,
            dots_btn.center_y() - dots_ic_sz * 0.5,
            dots_ic_sz,
            dots_ic_sz,
        );
        r.draw_icon(
            SfIcon::MoreDots,
            dots_ic_rect,
            if dots_hov {
                Theme::TEXT_PRIMARY
            } else {
                Color::rgba(255, 255, 255, 0.68)
            },
        );
        self.hit_zones.push(LyricsHitZone {
            rect: dots_btn,
            action: LyricsHitAction::OpenMoreMenu(dots_btn),
            line_idx: None,
        });

        r.draw_text(
            artist,
            stage.artist_rect,
            stage.artist_sz,
            500,
            Color::rgba(255, 255, 255, 0.66),
            TextAlign::Left,
            true,
            false,
        );

        // Interactive Progress Scrubber (unified loading animation & flicker-free smooth fill)
        let prog_bar = stage.prog_bar;
        let track_h = if prog_bar.contains(hovered_pt.0, hovered_pt.1) {
            (7.5 * ctrl_scale).clamp(6.0, 11.0)
        } else {
            (5.2 * ctrl_scale).clamp(4.2, 8.0)
        };
        let track_r = RectF::new(
            meta_x,
            prog_bar.y + (prog_bar.h - track_h) * 0.5,
            meta_w,
            track_h,
        );
        self.progress_bar_rect = track_r;
        r.fill_rounded_rect(track_r, track_h * 0.5, PROGRESS_TRACK_BG_COLOR);
        let dur = smtc.duration_sec.max(0.0);
        let pos = smtc.position_sec.clamp(0.0, dur.max(0.01));
        let ratio = if dur > 0.5 {
            (pos / dur).clamp(0.0, 1.0) as f32
        } else {
            0.0
        };
        if playback_loading {
            let (seg_r, seg_a) =
                eval_loading_progress_segment(track_r, spinner_phase, reduce_motion);
            if seg_r.w > 0.0 && seg_a > 0.001 {
                r.fill_rounded_rect(
                    seg_r,
                    (seg_r.w * 0.5).min(track_h * 0.5),
                    Color::rgba(255, 255, 255, seg_a),
                );
            }
        } else {
            draw_smooth_progress_fill(r, track_r, ratio, Color::rgba(255, 255, 255, 0.92));
        }
        if dur > 0.5 {
            self.hit_zones.push(LyricsHitZone {
                rect: prog_bar.inset(0.0, -5.0),
                action: LyricsHitAction::ScrubProgressBar(track_r),
                line_idx: None,
            });
        }
        self.last_draw_progress_area_rect = RectF::new(
            meta_x,
            prog_bar.y - 4.0,
            meta_w,
            (stage.time_y + stage.time_h + 2.0 - (prog_bar.y - 4.0)).max(34.0),
        );
        let (elapsed_sec, rem_sec, _) = compute_conserved_progress_secs(pos, dur);
        r.draw_mono_text_volatile(
            &format_mmss_secs(elapsed_sec),
            stage.elapsed_rect,
            stage.time_sz,
            500,
            Color::rgba(255, 255, 255, 0.54),
            TextAlign::Left,
            true,
        );
        r.draw_mono_text_volatile(
            &format!("-{}", format_mmss_secs(rem_sec)),
            stage.remaining_rect,
            stage.time_sz,
            500,
            Color::rgba(255, 255, 255, 0.54),
            TextAlign::Right,
            true,
        );

        if let Some(badge) = resolve_audio_quality_badge(smtc, self.audio_quality_badge_cfg) {
            let side_pad = (46.0 * ctrl_scale).clamp(40.0, 56.0);
            let slot_w = (meta_w - side_pad * 2.0).max(0.0);
            if slot_w >= 26.0 {
                let badge_h = (21.0 * ctrl_scale).clamp(18.0, 23.0);
                let slot = RectF::new(
                    meta_x + side_pad,
                    stage.elapsed_rect.center_y() - badge_h * 0.5,
                    slot_w,
                    badge_h,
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
        }

        // 5-Button Borderless Apple Music Transport Row: Shuffle / Prev / Play-Pause / Next / Repeat
        let is_playing = smtc.status == "Playing";
        for (br, sz, ic, is_center_play, act) in [
            (
                stage.transport_rects[0],
                stage.sz_sm,
                SfIcon::Shuffle,
                false,
                LyricsHitAction::ToggleShuffle,
            ),
            (
                stage.transport_rects[1],
                stage.sz_md,
                SfIcon::Prev,
                false,
                LyricsHitAction::PrevTrack,
            ),
            (
                stage.transport_rects[2],
                stage.sz_lg,
                if is_playing {
                    SfIcon::Pause
                } else {
                    SfIcon::Play
                },
                true,
                LyricsHitAction::TogglePlayPause,
            ),
            (
                stage.transport_rects[3],
                stage.sz_md,
                SfIcon::Next,
                false,
                LyricsHitAction::NextTrack,
            ),
            (
                stage.transport_rects[4],
                stage.sz_sm,
                SfIcon::Repeat,
                false,
                LyricsHitAction::ToggleRepeat,
            ),
        ] {
            let bhov = br.contains(hovered_pt.0, hovered_pt.1);
            let b_scale = if bhov && mouse_down {
                0.93
            } else if bhov {
                1.08
            } else {
                1.0
            };
            if is_center_play && playback_loading {
                r.draw_loading_spinner(
                    br.center_x(),
                    br.center_y(),
                    sz * 0.36,
                    spinner_phase,
                    Theme::TEXT_PRIMARY,
                );
            } else if matches!(
                act,
                LyricsHitAction::ToggleShuffle | LyricsHitAction::ToggleRepeat
            ) {
                let vis = match act {
                    LyricsHitAction::ToggleShuffle => {
                        eval_lyrics_shuffle_visual(shuffle_on, bhov, mouse_down)
                    }
                    _ => eval_lyrics_repeat_visual(self.repeat_mode, repeat_on, bhov, mouse_down),
                };
                if let Some(hover_fill) = vis.hover_glass_fill {
                    // Subtle soft white hover glass circle on hover only (NO red tint, clear of active dot!)
                    r.fill_circle(
                        br.center_x(),
                        br.center_y(),
                        stage.toggle_hover_radius,
                        hover_fill,
                    );
                    if let Some(hover_rim) = vis.hover_glass_rim {
                        r.stroke_circle(
                            br.center_x(),
                            br.center_y(),
                            stage.toggle_hover_radius,
                            hover_rim,
                            0.85,
                        );
                    }
                }
                let ic_sz = sz * 0.58 * b_scale;
                let ic_rect = RectF::new(
                    br.center_x() - ic_sz * 0.5,
                    br.center_y() - ic_sz * 0.5,
                    ic_sz,
                    ic_sz,
                );
                r.draw_icon(vis.icon, ic_rect, vis.icon_color);
                if let Some(dot_col) = vis.active_dot_color {
                    // Subtle 4px bright white active indicator dot underneath Shuffle / Repeat
                    r.fill_circle(br.center_x(), stage.toggle_active_dot_cy, 2.0, dot_col);
                }
            } else {
                let ic_col = if bhov {
                    Theme::TEXT_PRIMARY
                } else if is_center_play {
                    Color::rgba(255, 255, 255, 0.94)
                } else {
                    Color::rgba(255, 255, 255, 0.86)
                };
                let ic_sz = sz * 0.56 * b_scale;
                let ic_rect = RectF::new(
                    br.center_x() - ic_sz * 0.5,
                    br.center_y() - ic_sz * 0.5,
                    ic_sz,
                    ic_sz,
                );
                r.draw_icon(ic, ic_rect, ic_col);
            }
            self.hit_zones.push(LyricsHitZone {
                rect: br,
                action: act,
                line_idx: None,
            });
        }

        // Interactive Volume Slider
        if stage.show_volume {
            let vol = smtc.volume.unwrap_or(0.75).clamp(0.0, 1.0) as f32;
            r.draw_icon(
                SfIcon::Speaker,
                stage.vol_spk_rect,
                Color::rgba(255, 255, 255, 0.52),
            );
            let vbar = stage.vol_bar_rect;
            self.volume_bar_rect = vbar;
            r.fill_rounded_rect(vbar, vbar.h * 0.5, Color::rgba(255, 255, 255, 0.20));
            draw_smooth_progress_fill(r, vbar, vol, Color::rgba(255, 255, 255, 0.88));
            self.hit_zones.push(LyricsHitZone {
                rect: stage.vol_hit_rect,
                action: LyricsHitAction::ScrubVolumeBar(vbar),
                line_idx: None,
            });
        }

        // Refresh non-overlapping bottom-center home-indicator hotzone against live volume & right capsule bounds
        let (bp_left_guard, bp_right_guard) = self.compute_bottom_pill_guards(win_rect);
        self.bottom_pill_hotzone =
            bottom_pill_hotzone_rect(win_rect, bp_left_guard, bp_right_guard);

        // --- Draw Right Column: Up Next Queue <-> SyncedLyricsViewController smooth cross-slide/crossfade ---
        let right_col_alpha = ((1.0 - center_t * 1.38).clamp(0.0, 1.0) * sa).clamp(0.0, 1.0);
        let q_raw = self.queue_panel_spring.value.clamp(0.0, 1.0);
        let q_t = q_raw * q_raw * (3.0 - 2.0 * q_raw);
        let lyr_t = (1.0 - q_t).clamp(0.0, 1.0);
        let lyr_col_alpha = (lyr_t * right_col_alpha).clamp(0.0, 1.0);
        let queue_col_alpha = (q_t * right_col_alpha).clamp(0.0, 1.0);

        if self.show_lyrics && lyr_col_alpha > 0.01 {
            let lyr_dx = (1.0 - right_col_alpha) * 32.0 - q_t * 24.0;
            let shifted_right = RectF::new(
                right_col.x + lyr_dx,
                right_col.y,
                right_col.w,
                right_col.h,
            );

            if let Some(lyr) = lyrics.filter(|_| !is_lyrics_instrumental) {
                let effective_raw = self.end_latched_playhead.unwrap_or(smtc.position_sec);
                let synced_playhead = if self.end_latched_playhead.is_some() {
                    self.calibrated_playhead(effective_raw)
                } else if self.last_raw_playhead_sec >= 0.0
                    && (smtc.status != "Playing" || smtc.position_sec <= self.last_raw_playhead_sec + 1e-6)
                    && (smtc.position_sec - self.last_raw_playhead_sec).abs() <= 0.25
                    && (self.sync_offset_sec - self.last_calibrated_offset_sec).abs() < 1e-6
                {
                    self.synced_playhead_sec
                } else {
                    let t = self.calibrated_playhead(smtc.position_sec);
                    self.last_raw_playhead_sec = smtc.position_sec;
                    self.last_calibrated_offset_sec = self.sync_offset_sec;
                    self.synced_playhead_sec = t;
                    t
                };
                self.draw_synced_lyrics_column(
                    r,
                    win_rect,
                    shifted_right,
                    lyr,
                    lyrics_key,
                    synced_playhead,
                    hovered_pt,
                    reduce_motion,
                    non_emph_fx,
                    auto_emphasis,
                    tagged_emphasis_fx,
                    auto_emphasis_fx,
                    frontier_wave,
                    end_hold_glow,
                    lyr_col_alpha,
                );
                if self.loading_dots_exit > 0.01 {
                    self.draw_loading_dots(
                        r,
                        shifted_right,
                        ctrl_scale,
                        self.loading_dots_exit,
                        lyr_col_alpha,
                        reduce_motion,
                    );
                }
            } else {
                let dots_env = if lyrics_loading {
                    1.0
                } else {
                    self.loading_dots_exit
                };
                if dots_env > 0.01 {
                    self.draw_loading_dots(
                        r,
                        shifted_right,
                        ctrl_scale,
                        dots_env,
                        lyr_col_alpha,
                        reduce_motion,
                    );
                }
            }
        }

        if queue_col_alpha > 0.01 {
            let q_dx = ((1.0 - right_col_alpha) * 32.0).max((1.0 - q_t) * 26.0);
            let shifted_right = RectF::new(
                right_col.x + q_dx,
                right_col.y,
                right_col.w,
                right_col.h,
            );
            self.draw_queue_column(
                r,
                shifted_right,
                smtc,
                hovered_pt,
                mouse_down,
                ctrl_scale,
                queue_col_alpha,
            );
        }
        self.was_showing_queue = self.show_queue;

        // Bottom-Right Floating Controls Capsule (hidden cleanly in Immersive Mode until mouse nears bottom-right)
        if a_br > 0.02 {
            self.draw_bottom_right_glass_controls(
                r,
                win_rect,
                hovered_pt,
                mouse_down,
                glass_off,
                a_br,
            );
        }
        if use_lyrics_glass_batch {
            r.end_glass_backdrop_snapshot();
        }

        // Bottom-Center Auto-Hiding iPadOS White Home-Indicator Pill (permanent auto-hide, independent of immersive_mode)
        self.draw_bottom_home_indicator_pill(
            r,
            win_rect,
            hovered_pt,
            mouse_down,
            reduce_motion,
            sa,
        );

        // Push top-bar control hit zones LAST so they ALWAYS beat lyric rows in reverse hit-test order!
        self.hit_zones.extend(top_bar_hit_zones);
    }

    /// Resets per-frame hit zones and synchronizes track metadata / calibrated playhead before a
    /// custom (`lyrics_canvas` / `lyrics_webview`) stage renders onto the main swapchain.
    pub fn prepare_custom_stage_frame(
        &mut self,
        smtc: &SmtcState,
        lyrics_key: &str,
        win_rect: RectF,
    ) -> f64 {
        self.hit_zones.clear();
        self.progress_bar_rect = RectF::default();
        self.volume_bar_rect = RectF::default();
        self.lyrics_column_rect = RectF::default();
        self.queue_column_rect = RectF::default();
        self.last_draw_win_size = (win_rect.w.round() as i32, win_rect.h.round() as i32);
        let title_trim = smtc.title.trim();
        let artist_trim = smtc.artist.trim();
        if !title_trim.is_empty() {
            self.sync_track_meta(title_trim, artist_trim);
        }
        if !lyrics_key.is_empty() && self.last_track_key.is_empty() {
            self.last_track_key = lyrics_key.to_string();
        }
        let effective_raw = self.end_latched_playhead.unwrap_or(smtc.position_sec);
        let synced = self.calibrated_playhead(effective_raw);
        self.synced_playhead_sec = synced;
        synced
    }

    /// Captures the live Liquid Glass backdrop snapshot (AFTER the custom canvas/WebView stage has
    /// rendered on the main swapchain) and draws the top window-control chrome plus the floating
    /// bottom Liquid Glass transport control bar so it genuinely refracts the stage behind it.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_custom_stage_chrome(
        &mut self,
        r: &mut D2DRenderer,
        win_rect: RectF,
        smtc: &SmtcState,
        artwork_key: Option<&str>,
        playback_loading: bool,
        spinner_phase: f32,
        shuffle_on: bool,
        repeat_on: bool,
        hovered_pt: (f32, f32),
        mouse_down: bool,
        is_maximized: bool,
        reduce_motion: bool,
        glass_off: bool,
        sheet_alpha: f32,
    ) {
        let sa = sheet_alpha.clamp(0.0, 1.0);
        let top_y = win_rect.y + Theme::TOP_BAR_Y;
        let btn_h = Theme::TOP_BAR_H;
        let btn_r = Theme::TOP_BAR_RADIUS;
        let [a_tl, a_tr, _a_bl, _a_br] = self.immersive_corner_alphas;

        let close_btn = RectF::new(win_rect.x + 20.0, top_y, btn_h, btn_h);
        let close_x = win_rect.right() - 18.0 - btn_h;
        let (max_x, min_x, fs_btn) = if self.is_fullscreen {
            let min_x = close_x - 8.0 - btn_h;
            let exit_lbl = crate::i18n::translate_ui_text("退出全屏");
            let txt_w = r.measure_single_line_text_width(exit_lbl.as_ref(), 12.2, 600);
            let fs_pill_w = (txt_w + 16.0 + 6.0 + 26.0).clamp(96.0, 214.0);
            let fs_btn = RectF::new(min_x - 14.0 - fs_pill_w, top_y, fs_pill_w, btn_h);
            (min_x, min_x, fs_btn)
        } else {
            let max_x = close_x - 8.0 - btn_h;
            let min_x = max_x - 8.0 - btn_h;
            let fs_btn = RectF::new(min_x - 14.0 - btn_h, top_y, btn_h, btn_h);
            (max_x, min_x, fs_btn)
        };
        let bar = custom_bottom_bar_rect(win_rect);

        let use_glass_batch = !glass_off && !r.is_in_lyrics_transition_sheet();
        if use_glass_batch {
            let mut top_spans = [(0.0f32, 0.0f32); 2];
            let mut top_span_cnt = 0u8;
            if a_tl > 0.02 {
                top_spans[top_span_cnt as usize] = (close_btn.x - 8.0, close_btn.right() + 8.0);
                top_span_cnt += 1;
            }
            if a_tr > 0.02 {
                top_spans[top_span_cnt as usize] = (fs_btn.x - 8.0, close_x + btn_h + 8.0);
                top_span_cnt += 1;
            }
            let bot_span = Some((bar.x - 12.0, bar.right() + 12.0));
            let top_strip_dip = if top_span_cnt > 0 {
                (top_y + btn_h + 12.0).max(60.0)
            } else {
                0.0
            };
            let bot_strip_dip = (r.logical_height() - bar.y + 18.0).max(bar.h + 34.0);
            r.set_glass_snapshot_x_rois(top_spans, top_span_cnt, bot_span);
            r.begin_glass_backdrop_snapshot_strips_ex(
                false,
                top_strip_dip,
                bot_strip_dip,
                None,
                BACKDROP_DIRTY_ALL,
            );
            self.last_glass_bg_sig.valid = false;
        }

        // Top-bar floating glass buttons
        let prev_glass_sh_scale = r.glass_shadow_scale();
        r.set_glass_shadow_scale(0.26);
        let mut top_hits: Vec<LyricsHitZone> = Vec::with_capacity(6);
        if a_tl > 0.02 {
            let pushed = a_tl < 0.995 && r.push_opacity_layer(close_btn.inset(-12.0, -12.0), a_tl);
            let hov = close_btn.contains(hovered_pt.0, hovered_pt.1);
            if hov {
                let fa = if mouse_down { 0.30 } else { 0.14 };
                r.fill_rounded_rect(close_btn, btn_r, Color::rgba(255, 255, 255, fa));
            }
            r.draw_icon(
                SfIcon::ChevronDown,
                close_btn.inset(8.5, 8.5),
                Color::rgba(255, 255, 255, if hov { 1.0 } else { 0.90 }),
            );
            if pushed {
                r.pop_layer();
            }
            if a_tl > 0.20 {
                top_hits.push(LyricsHitZone {
                    rect: close_btn,
                    action: LyricsHitAction::CloseLyrics,
                    line_idx: None,
                });
            }
        }
        if a_tr > 0.02 {
            let tr_bounds = RectF::new(
                fs_btn.x - 12.0,
                top_y - 10.0,
                (close_x + btn_h - fs_btn.x) + 24.0,
                btn_h + 20.0,
            );
            let pushed = a_tr < 0.995 && r.push_opacity_layer(tr_bounds, a_tr);
            let fs_hov = fs_btn.contains(hovered_pt.0, hovered_pt.1);
            if fs_hov {
                let fa = if mouse_down { 0.30 } else { 0.14 };
                r.fill_rounded_rect(fs_btn, btn_r, Color::rgba(255, 255, 255, fa));
            }
            let fs_fg = if fs_hov {
                Theme::TEXT_PRIMARY
            } else {
                Color::rgba(255, 255, 255, 0.90)
            };
            if self.is_fullscreen {
                let ic_r = RectF::new(fs_btn.x + 12.0, fs_btn.center_y() - 8.0, 16.0, 16.0);
                r.draw_icon(SfIcon::FullscreenExit, ic_r, fs_fg);
                r.draw_text(
                    "退出全屏",
                    RectF::new(
                        ic_r.right() + 6.0,
                        fs_btn.y,
                        (fs_btn.right() - ic_r.right() - 10.0).max(20.0),
                        fs_btn.h,
                    ),
                    12.2,
                    600,
                    fs_fg,
                    TextAlign::Left,
                    true,
                    false,
                );
            } else {
                r.draw_icon(SfIcon::FullscreenEnter, fs_btn.inset(10.0, 10.0), fs_fg);
            }
            if a_tr > 0.20 {
                top_hits.push(LyricsHitZone {
                    rect: fs_btn,
                    action: LyricsHitAction::ToggleFullscreen,
                    line_idx: None,
                });
            }
            let win_btns: [(f32, SfIcon, LyricsHitAction, bool); 3] = [
                (min_x, SfIcon::WinMinimize, LyricsHitAction::WinMinimize, false),
                (
                    max_x,
                    if is_maximized {
                        SfIcon::WinRestore
                    } else {
                        SfIcon::WinMaximize
                    },
                    LyricsHitAction::WinToggleMaximize,
                    false,
                ),
                (close_x, SfIcon::WinClose, LyricsHitAction::WinClose, true),
            ];
            for (idx, (wx, wic, wact, is_cls)) in win_btns.into_iter().enumerate() {
                if self.is_fullscreen && idx == 1 {
                    continue;
                }
                let wb = RectF::new(wx, top_y, btn_h, btn_h);
                let whov = wb.contains(hovered_pt.0, hovered_pt.1);
                if whov {
                    let fill = if is_cls {
                        Color::rgba(232, 17, 35, if mouse_down { 0.92 } else { 0.80 })
                    } else {
                        Color::rgba(255, 255, 255, if mouse_down { 0.30 } else { 0.14 })
                    };
                    r.fill_rounded_rect(wb, btn_r, fill);
                }
                r.draw_icon(
                    wic,
                    wb.inset(10.0, 10.0),
                    Color::rgba(255, 255, 255, if whov { 1.0 } else { 0.90 }),
                );
                if a_tr > 0.20 {
                    top_hits.push(LyricsHitZone {
                        rect: wb,
                        action: wact,
                        line_idx: None,
                    });
                }
            }
            if pushed {
                r.pop_layer();
            }
        }
        r.set_glass_shadow_scale(prev_glass_sh_scale);

        // Floating Bottom Liquid Glass Control Bar (drawn over the stage so refraction samples it!)
        let bar_r = bar.h * 0.5;
        r.draw_liquid_glass_ex(
            bar,
            bar_r,
            15.0,
            Color::rgba(20, 22, 30, 0.24),
            Theme::GLASS_RIM_LIGHT,
            sa,
            0.36,
            0.0,
            glass_off,
        );
        let bar_hov = bar.contains(hovered_pt.0, hovered_pt.1);
        r.draw_surface_hover_border_highlight(bar, bar_r, bar_hov, false, hovered_pt);

        // Swallow clicks on empty glass area so they never pass through to underlying canvas rows.
        self.hit_zones.push(LyricsHitZone {
            rect: bar,
            action: LyricsHitAction::Swallow,
            line_idx: None,
        });

        let cy = bar.center_y();
        let is_playing = smtc.status == "Playing";
        let rep_active = self.repeat_mode.is_active() || repeat_on;

        // Left transport cluster: Shuffle / Prev / Play-Pause / Next / Repeat
        let mut cx = bar.x + 26.0;
        let transport: [(f32, f32, SfIcon, bool, bool, LyricsHitAction); 5] = [
            (
                28.0,
                34.0,
                SfIcon::Shuffle,
                shuffle_on,
                false,
                LyricsHitAction::ToggleShuffle,
            ),
            (32.0, 38.0, SfIcon::Prev, false, false, LyricsHitAction::PrevTrack),
            (
                38.0,
                38.0,
                if is_playing { SfIcon::Pause } else { SfIcon::Play },
                false,
                true,
                LyricsHitAction::TogglePlayPause,
            ),
            (32.0, 34.0, SfIcon::Next, false, false, LyricsHitAction::NextTrack),
            (
                28.0,
                22.0,
                if self.repeat_mode.is_one() {
                    SfIcon::RepeatOne
                } else {
                    SfIcon::Repeat
                },
                rep_active,
                false,
                LyricsHitAction::ToggleRepeat,
            ),
        ];
        for (btn_sz, step_x, icon, is_active, is_play, act) in transport {
            let br = RectF::new(cx - btn_sz * 0.5, cy - btn_sz * 0.5, btn_sz, btn_sz);
            let hov = br.contains(hovered_pt.0, hovered_pt.1);
            if hov {
                let fa = if mouse_down { 0.22 } else { 0.14 };
                r.fill_circle(br.center_x(), br.center_y(), btn_sz * 0.5, Color::rgba(255, 255, 255, fa));
            }
            if is_play && playback_loading {
                r.draw_loading_spinner(cx, cy, 11.0, spinner_phase, Theme::TEXT_PRIMARY);
            } else {
                let ic_col = if is_play || is_active || hov {
                    Color::rgba(255, 255, 255, 0.96)
                } else {
                    Color::rgba(255, 255, 255, 0.72)
                };
                let inset = if is_play { 7.5 } else if btn_sz >= 32.0 { 7.0 } else { 5.8 };
                r.draw_icon(icon, br.inset(inset, inset), ic_col);
                if is_active {
                    r.fill_circle(br.center_x(), br.bottom() + 2.0, 1.8, Color::rgba(255, 255, 255, 0.94));
                }
            }
            self.hit_zones.push(LyricsHitZone {
                rect: br,
                action: act,
                line_idx: None,
            });
            cx += step_x;
        }

        // Right utility cluster: Translate / Comments / More (`•••`)
        let util_sz = 30.0f32;
        let util_gap = 6.0f32;
        let dots_r = RectF::new(bar.right() - 16.0 - util_sz, cy - util_sz * 0.5, util_sz, util_sz);
        let cmt_r = RectF::new(dots_r.x - util_gap - util_sz, cy - util_sz * 0.5, util_sz, util_sz);
        let tr_r = RectF::new(cmt_r.x - util_gap - util_sz, cy - util_sz * 0.5, util_sz, util_sz);
        self.last_draw_dots_btn_rect = dots_r;
        self.last_draw_translate_btn_rect = tr_r;

        for (ur, icon, active, act) in [
            (
                tr_r,
                SfIcon::Translate,
                self.effective_show_translation() || self.show_romaji,
                LyricsHitAction::OpenTranslationMenu(tr_r),
            ),
            (cmt_r, SfIcon::Comment, false, LyricsHitAction::OpenComments),
            (dots_r, SfIcon::MoreDots, false, LyricsHitAction::OpenMoreMenu(dots_r)),
        ] {
            let hov = ur.contains(hovered_pt.0, hovered_pt.1);
            if active || hov {
                let fa = if active {
                    if hov { 0.28 } else { 0.22 }
                } else if mouse_down {
                    0.22
                } else {
                    0.14
                };
                r.fill_circle(ur.center_x(), ur.center_y(), util_sz * 0.5, Color::rgba(255, 255, 255, fa));
                if active {
                    r.stroke_circle(
                        ur.center_x(),
                        ur.center_y(),
                        util_sz * 0.5,
                        Color::rgba(255, 255, 255, 0.26),
                        0.9,
                    );
                }
            }
            let ic_col = if active || hov {
                Color::rgba(255, 255, 255, 0.96)
            } else {
                Color::rgba(255, 255, 255, 0.68)
            };
            r.draw_icon(icon, ur.inset(6.8, 6.8), ic_col);
            self.hit_zones.push(LyricsHitZone {
                rect: ur,
                action: act,
                line_idx: None,
            });
        }

        // Center cover thumbnail, track title/artist, and scrubbable hairline progress bar
        let art_r = RectF::new(cx, cy - 20.0, 40.0, 40.0);
        let meta_x = art_r.right() + 12.0;
        let meta_w = (tr_r.x - 18.0 - meta_x).max(60.0);
        let drew_cov = artwork_key
            .map(|k| {
                r.draw_rounded_artwork(k, false, art_r, 8.0, sa)
                    || r.draw_rounded_artwork(k, true, art_r, 8.0, sa)
            })
            .unwrap_or(false);
        if !drew_cov {
            r.fill_rounded_rect(art_r, 8.0, Color::rgba(255, 255, 255, 0.12));
            r.draw_icon(SfIcon::MusicNote, art_r.inset(10.0, 10.0), Color::rgba(255, 255, 255, 0.50));
        }
        r.stroke_rounded_rect(art_r, 8.0, Color::rgba(255, 255, 255, 0.16), 0.8);

        let title_owned;
        let title_str: &str = if smtc.title.trim().is_empty() {
            title_owned = crate::i18n::translate_ui_text("未在播放").into_owned();
            &title_owned
        } else {
            smtc.title.as_str()
        };
        let artist_str = if smtc.artist.trim().is_empty() {
            "选择曲目开始聆听"
        } else {
            smtc.artist.as_str()
        };
        let dur = smtc.duration_sec.max(0.0);
        let pos = smtc.position_sec.clamp(0.0, dur.max(0.01));
        let (elapsed_s, rem_s, _) = compute_conserved_progress_secs(pos, dur);
        let time_str = format!("{} / -{}", format_mmss_secs(elapsed_s), format_mmss_secs(rem_s));
        let time_w = 80.0f32.min(meta_w * 0.42);

        r.draw_text(
            title_str,
            RectF::new(meta_x, bar.y + 11.0, (meta_w - 4.0).max(40.0), 19.0),
            13.2,
            600,
            Color::rgba(255, 255, 255, 0.96),
            TextAlign::Left,
            true,
            false,
        );
        r.draw_text(
            artist_str,
            RectF::new(meta_x, bar.y + 29.0, (meta_w - time_w - 6.0).max(32.0), 16.0),
            11.4,
            400,
            Color::rgba(255, 255, 255, 0.66),
            TextAlign::Left,
            true,
            false,
        );
        if dur > 0.5 && meta_w >= 140.0 {
            r.draw_mono_text_volatile(
                &time_str,
                RectF::new(meta_x + meta_w - time_w, bar.y + 29.0, time_w, 16.0),
                10.4,
                500,
                Color::rgba(255, 255, 255, 0.56),
                TextAlign::Right,
                true,
            );
        }

        let pb = RectF::new(meta_x, bar.bottom() - 8.5, meta_w, 3.0);
        self.progress_bar_rect = pb;
        r.fill_rounded_rect(pb, 1.5, PROGRESS_TRACK_BG_COLOR);
        if playback_loading {
            let (seg_r, seg_a) = eval_loading_progress_segment(pb, spinner_phase, reduce_motion);
            if seg_r.w > 0.0 && seg_a > 0.001 {
                r.fill_rounded_rect(seg_r, 1.5, Color::rgba(255, 255, 255, seg_a));
            }
        } else if dur > 0.5 {
            let frac = (pos / dur).clamp(0.0, 1.0) as f32;
            draw_smooth_progress_fill(r, pb, frac, Color::rgba(255, 255, 255, 0.90));
            self.hit_zones.push(LyricsHitZone {
                rect: RectF::new(pb.x, bar.bottom() - 15.0, pb.w, 15.0),
                action: LyricsHitAction::ScrubProgressBar(pb),
                line_idx: None,
            });
        }

        if use_glass_batch {
            r.end_glass_backdrop_snapshot();
        }
        self.bottom_pill_hotzone = RectF::default();
        self.hit_zones.extend(top_hits);
    }

    pub fn invalidate_layout_cache(&mut self) {
        self.cached_layout_key = CachedLyricsLayoutKey::default();
        self.cached_line_layouts.clear();
        self.cached_lyrics_meta = None;
        self.glow_slot_cache = [LyricsGlowSlotCache::default(); 2];
        self.last_glass_bg_sig.valid = false;
    }

    pub fn on_viewport_changed(&mut self) {
        self.invalidate_layout_cache();
        self.animator.reset_layout_snap();
    }

    pub fn release_gpu_caches(&mut self, r: &mut D2DRenderer) {
        if !self.cached_line_layouts.is_empty()
            || self.cached_layout_key != CachedLyricsLayoutKey::default()
        {
            self.invalidate_layout_cache();
        }
        self.glow_slot_cache = [LyricsGlowSlotCache::default(); 2];
        self.last_glass_bg_sig.valid = false;
        r.release_lyrics_gpu_surfaces();
    }

    fn query_unit_cells_for_layout(
        lay: &windows::Win32::Graphics::DirectWrite::IDWriteTextLayout,
        units: &[LyricCharUnit],
    ) -> Vec<Vec<DisjointUnitCell>> {
        let raw_rects: Vec<Vec<RectF>> = units
            .iter()
            .map(|cu| {
                if cu.utf16_len == 0 {
                    Vec::new()
                } else {
                    D2DRenderer::hit_test_syllable_rects(
                        lay,
                        cu.utf16_start,
                        cu.utf16_len,
                        0.0,
                        0.0,
                    )
                }
            })
            .collect();
        let mut cells = build_disjoint_unit_cells(&raw_rects);
        for (u_idx, cu) in units.iter().enumerate() {
            if cells.get(u_idx).is_none_or(|c| c.len() != 1) {
                continue;
            }
            let trimmed = cu.ch_str.trim();
            if trimmed.is_empty() || trimmed.len() == cu.ch_str.len() {
                continue;
            }
            let lead_u16: u32 = cu
                .ch_str
                .chars()
                .take_while(|ch| ch.is_whitespace())
                .map(|ch| ch.len_utf16() as u32)
                .sum();
            let trim_u16 = trimmed.encode_utf16().count() as u32;
            if trim_u16 > 0 {
                let tight = D2DRenderer::hit_test_syllable_rects(
                    lay,
                    cu.utf16_start + lead_u16,
                    trim_u16,
                    0.0,
                    0.0,
                );
                if tight.len() == 1 {
                    cells[u_idx][0].glyph_rect = tight[0];
                }
            }
        }
        cells
    }

    fn is_unit_slice_whitespace(cu: &LyricCharUnit, u16_start: u32, u16_len: u32) -> bool {
        if u16_len == 0 {
            return false;
        }
        let rel_start = u16_start.saturating_sub(cu.utf16_start);
        let rel_end = rel_start.saturating_add(u16_len);
        let mut cur = 0u32;
        let mut saw_any = false;
        for ch in cu.ch_str.chars() {
            let next = cur + ch.len_utf16() as u32;
            if next > rel_start && cur < rel_end {
                saw_any = true;
                if !ch.is_whitespace() {
                    return false;
                }
            }
            cur = next;
            if cur >= rel_end {
                break;
            }
        }
        saw_any || cu.ch_str.trim().is_empty()
    }

    /// Maps every shaped [`GlyphCluster`] to its owning [`LyricCharUnit`] and computes logical-order
    /// `local_u` positions across non-whitespace clusters of each unit (so ligatures such as `fi`
    /// and combining marks such as `e\u{0301}` count as one atomic cluster).
    fn bind_clusters_to_units(
        shaped: Option<&ShapedLyricLine>,
        units: &[LyricCharUnit],
        unit_cells: &[Vec<DisjointUnitCell>],
    ) -> Vec<Vec<ClusterUnitBinding>> {
        let Some(shaped) = shaped else {
            return Vec::new();
        };
        if units.is_empty() {
            return Vec::new();
        }
        // Group contiguous non-whitespace units for RTL cursive-word locking.
        let mut word_ranges: Vec<(u32, u32)> = vec![(0, 1); units.len()];
        let mut wi = 0usize;
        while wi < units.len() {
            if units[wi].ch_str.trim().is_empty() {
                word_ranges[wi] = (wi as u32, (wi + 1) as u32);
                wi += 1;
                continue;
            }
            let start = wi;
            while wi < units.len() && !units[wi].ch_str.trim().is_empty() {
                // Separate when a unit carries trailing whitespace (e.g. `"word "`).
                let ends_ws = units[wi].ch_str.chars().last().is_some_and(char::is_whitespace);
                wi += 1;
                if ends_ws {
                    break;
                }
            }
            for item in &mut word_ranges[start..wi] {
                *item = (start as u32, wi as u32);
            }
        }

        let mut out: Vec<Vec<ClusterUnitBinding>> = Vec::with_capacity(shaped.runs.len());
        let mut unit_non_ws_refs: Vec<Vec<(u32, usize, usize, usize)>> = vec![Vec::new(); units.len()];

        for (ri, run) in shaped.runs.iter().enumerate() {
            let mut row = Vec::with_capacity(run.clusters.len());
            let run_cy = run.visual_center_y();
            for (ci, cl) in run.clusters.iter().enumerate() {
                let mut u_idx = units
                    .partition_point(|cu| cu.utf16_start <= cl.u16_start)
                    .saturating_sub(1);
                if cl.u16_len > 0 {
                    let cu = &units[u_idx];
                    if cl.u16_start >= cu.utf16_start + cu.utf16_len {
                        let cl_end = cl.u16_start.saturating_add(cl.u16_len);
                        if let Some(found) = units.iter().position(|u| {
                            u.utf16_len > 0
                                && u.utf16_start < cl_end
                                && cl.u16_start < u.utf16_start + u.utf16_len
                        }) {
                            u_idx = found;
                        }
                    }
                }
                let cu = &units[u_idx];
                let (cx0, cx1) = run.cluster_x_bounds(cl);
                let cmx = 0.5 * (cx0 + cx1);
                let cell_idx = match unit_cells.get(u_idx) {
                    Some(cells) if cells.len() > 1 => cells
                        .iter()
                        .enumerate()
                        .min_by(|(_, a), (_, b)| {
                            let da_y = (a.raw_rect.center_y() - run_cy).abs();
                            let db_y = (b.raw_rect.center_y() - run_cy).abs();
                            let da_x = if cmx >= a.raw_rect.x && cmx <= a.raw_rect.right() {
                                0.0
                            } else {
                                (a.raw_rect.center_x() - cmx).abs()
                            };
                            let db_x = if cmx >= b.raw_rect.x && cmx <= b.raw_rect.right() {
                                0.0
                            } else {
                                (b.raw_rect.center_x() - cmx).abs()
                            };
                            (da_y * 4.0 + da_x).total_cmp(&(db_y * 4.0 + db_x))
                        })
                        .map(|(idx, _)| idx as u16)
                        .unwrap_or(0),
                    _ => 0,
                };
                let is_whitespace = Self::is_unit_slice_whitespace(cu, cl.u16_start, cl.u16_len);
                let (rtl_word_start, rtl_word_end) = word_ranges[u_idx];
                if !is_whitespace {
                    unit_non_ws_refs[u_idx].push((cl.u16_start, ri, ci, cl.glyph_range.start));
                }
                row.push(ClusterUnitBinding {
                    unit_idx: u_idx as u32,
                    cell_idx,
                    local_u: 0.5,
                    non_ws_count: 0,
                    is_whitespace,
                    rtl_word_start,
                    rtl_word_end,
                });
            }
            out.push(row);
        }

        for refs in &mut unit_non_ws_refs {
            if refs.is_empty() {
                continue;
            }
            refs.sort_by_key(|&(u16s, ri, _, gs)| (u16s, ri, gs));
            let total = refs.len().min(u16::MAX as usize) as u16;
            let total_f = total as f32;
            for (k, &(_, ri, ci, _)) in refs.iter().enumerate() {
                let b = &mut out[ri][ci];
                b.local_u = (k as f32 + 0.5) / total_f;
                b.non_ws_count = total;
            }
        }
        out
    }

    /// Lazily shapes the line once and measures `HitTestTextRange` sweep bounds ONLY for the
    /// active mode (`by_word` OR `char`) when a word-synced line is actually visible/active.
    fn ensure_line_cells_measured(
        cl: &mut CachedLyricLineLayout,
        line: &crate::lyrics::LyricLine,
        by_word: bool,
        dwrite: &windows::Win32::Graphics::DirectWrite::IDWriteFactory,
    ) {
        if !cl.shaped_built {
            cl.shaped_built = true;
            if line.has_word_sync {
                cl.main_shaped = shape_text_layout(&cl.main_layout, Some(dwrite));
            }
            if let Some(ref bg_lay) = cl.bg_layout {
                if !line.bg_syllables.is_empty() {
                    cl.bg_shaped = shape_text_layout(bg_lay, Some(dwrite));
                }
            }
        }
        if by_word {
            if cl.word_cells_measured {
                return;
            }
            cl.word_cells_measured = true;
            if line.has_word_sync {
                cl.word_cjk_cells =
                    Self::query_unit_cells_for_layout(&cl.main_layout, &line.word_cjk_units);
                cl.main_word_bindings = Self::bind_clusters_to_units(
                    cl.main_shaped.as_ref(),
                    &line.word_cjk_units,
                    &cl.word_cjk_cells,
                );
            }
            if let Some(ref bg_lay) = cl.bg_layout {
                if !line.bg_word_cjk_units.is_empty() {
                    cl.bg_word_cjk_cells =
                        Self::query_unit_cells_for_layout(bg_lay, &line.bg_word_cjk_units);
                    cl.bg_word_bindings = Self::bind_clusters_to_units(
                        cl.bg_shaped.as_ref(),
                        &line.bg_word_cjk_units,
                        &cl.bg_word_cjk_cells,
                    );
                }
            }
        } else {
            if cl.char_cells_measured {
                return;
            }
            cl.char_cells_measured = true;
            if line.has_word_sync {
                cl.char_cells = Self::query_unit_cells_for_layout(&cl.main_layout, &line.char_units);
                cl.main_char_bindings = Self::bind_clusters_to_units(
                    cl.main_shaped.as_ref(),
                    &line.char_units,
                    &cl.char_cells,
                );
            }
            if let Some(ref bg_lay) = cl.bg_layout {
                if !line.bg_char_units.is_empty() {
                    cl.bg_char_cells = Self::query_unit_cells_for_layout(bg_lay, &line.bg_char_units);
                    cl.bg_char_bindings = Self::bind_clusters_to_units(
                        cl.bg_shaped.as_ref(),
                        &line.bg_char_units,
                        &cl.bg_char_cells,
                    );
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn ensure_cached_line_layouts(
        &mut self,
        r: &mut D2DRenderer,
        lyr: &ParsedLyrics,
        lyrics_key: &str,
        vocal_max_w: f32,
        max_w_q: u16,
        base_font_sz: f32,
        bg_font_sz: f32,
        trans_font_sz: f32,
    ) {
        let (lyr_hash, _) = self.lyrics_meta_cached(Some(lyr));
        let latin_spacing = self.latin_letter_spacing;
        let show_trans = self.effective_show_translation();
        let show_romaji = self.show_romaji;
        let auto_hide_trad_zh = self.auto_hide_trad_zh_translation;
        let trad_manual_override_on = self.is_translation_manually_overridden_on(lyrics_key);
        let lyrics_font_rev = r.lyrics_font_revision();
        let font_scale = r.lyrics_font_scale().clamp(0.75, 1.50);
        r.set_lyrics_latin_letter_spacing(latin_spacing);
        let key = CachedLyricsLayoutKey {
            track_key: lyrics_key.to_string(),
            content_hash: lyr_hash,
            line_count: lyr.lines.len(),
            max_w_q,
            font_sz_tenths: (base_font_sz * 10.0).round() as u16,
            show_trans,
            show_romaji,
            auto_hide_trad_zh,
            trad_manual_override_on,
            latin_letter_spacing: latin_spacing,
            lyrics_font_rev,
        };
        if self.cached_layout_key == key && self.cached_line_layouts.len() == lyr.lines.len() {
            return;
        }
        let geometry_prefs_changed = self.cached_layout_key.lyrics_font_rev != lyrics_font_rev
            || self.cached_layout_key.show_trans != show_trans
            || self.cached_layout_key.auto_hide_trad_zh != auto_hide_trad_zh
            || self.cached_layout_key.trad_manual_override_on != trad_manual_override_on;
        if !self.cached_line_layouts.is_empty() {
            r.clear_lyrics_line_cache();
        }
        self.glow_slot_cache = [LyricsGlowSlotCache::default(); 2];

        // Per-line mixed-language Trad-ZH filter: hides redundant Trad->Simp lines while
        // preserving genuine foreign->Chinese translations (and respects manual override ON!).
        let trad_filter = if show_trans && auto_hide_trad_zh && !trad_manual_override_on {
            Some(crate::lyrics::TradZhTranslationFilter::analyze(lyr))
        } else {
            None
        };
        let bg_top_gap = (LyricsAnimator::BG_VOCALS_TOP_SPACING * font_scale).clamp(4.0, 14.0);
        let rom_top_gap = (5.0 * font_scale).clamp(3.0, 10.0);
        let tr_top_gap = (8.0 * font_scale).clamp(5.0, 14.0);
        let rom_font_sz = (base_font_sz * 0.46).clamp(12.5, 24.0);

        self.cached_line_layouts.clear();
        self.cached_line_layouts.reserve(lyr.lines.len());
        for (i, line) in lyr.lines.iter().enumerate() {
            let line_language = line.language.as_deref().or(lyr.source_lang.as_deref());
            let align = if line.is_duet_secondary || line.is_rtl {
                TextAlign::Right
            } else {
                TextAlign::Left
            };
            let txt_ref = if line.text.is_empty() { " " } else { &line.text };
            // NOTE: `create_lyrics_text_layout_with_spacing` applies `r.lyrics_font_scale()`,
            // weight preset, italic, and custom font collection internally — pass unscaled
            // `base_font_sz` / `bg_font_sz` / `trans_font_sz` so scale is NEVER double-applied!
            let Some((main_layout, main_h)) = r.create_lyrics_text_layout_localized(
                txt_ref,
                base_font_sz,
                LYRICS_LATIN_FONT_WEIGHT,
                vocal_max_w,
                align,
                latin_spacing,
                line_language,
                &line.language_spans,
            ) else {
                self.cached_layout_key = CachedLyricsLayoutKey::default();
                self.cached_line_layouts.clear();
                return;
            };

            let bg_layout_opt = if let Some(ref bg_t) = line.bg_text {
                r.create_lyrics_text_layout_localized(
                    bg_t,
                    bg_font_sz,
                    LYRICS_LATIN_FONT_WEIGHT,
                    vocal_max_w,
                    align,
                    latin_spacing,
                    line_language,
                    &[],
                )
            } else {
                None
            };
            let romaji_layout_opt = if show_romaji {
                line.romaji
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .and_then(|rom_t| {
                        r.create_lyrics_text_layout_with_spacing(
                            rom_t,
                            rom_font_sz,
                            400,
                            vocal_max_w,
                            align,
                            LyricsLatinLetterSpacing::Standard,
                        )
                    })
            } else {
                None
            };
            let trans_layout_opt =
                if should_render_line_translation(show_trans, trad_filter.as_ref(), line) {
                    line.translation.as_deref().and_then(|tr_t| {
                        r.create_lyrics_text_layout_localized(
                            tr_t,
                            trans_font_sz,
                            500,
                            vocal_max_w,
                            align,
                            LyricsLatinLetterSpacing::Standard,
                            line.translation_language.as_deref(),
                            &[],
                        )
                    })
                } else {
                    None
                };

            let mut total_h = main_h;
            let bg_dy = total_h + bg_top_gap;
            if let Some((_, bh)) = &bg_layout_opt {
                total_h = bg_dy + *bh;
            }
            let romaji_dy = total_h + rom_top_gap;
            if let Some((_, rh)) = &romaji_layout_opt {
                total_h = romaji_dy + *rh;
            }
            let tr_dy = total_h + tr_top_gap;
            if let Some((_, th)) = &trans_layout_opt {
                total_h = tr_dy + *th;
            }
            if let Some(st) = self.animator.line_states.get_mut(i) {
                st.measured_height = total_h;
            }

            // Defer expensive `HitTestTextRange` cell measurements lazily until a line enters the viewport!
            self.cached_line_layouts.push(CachedLyricLineLayout {
                align,
                main_layout,
                bg_layout: bg_layout_opt.map(|(l, _)| l),
                romaji_layout: romaji_layout_opt.map(|(l, _)| l),
                trans_layout: trans_layout_opt.map(|(l, _)| l),
                main_h,
                total_h,
                bg_dy,
                romaji_dy,
                tr_dy,
                main_font_sz: (base_font_sz * font_scale).clamp(10.0, 120.0),
                bg_font_sz: (bg_font_sz * font_scale).clamp(10.0, 120.0),
                word_cells_measured: false,
                char_cells_measured: false,
                word_cjk_cells: Vec::new(),
                char_cells: Vec::new(),
                bg_word_cjk_cells: Vec::new(),
                bg_char_cells: Vec::new(),
                shaped_built: false,
                main_shaped: None,
                bg_shaped: None,
                main_word_bindings: Vec::new(),
                main_char_bindings: Vec::new(),
                bg_word_bindings: Vec::new(),
                bg_char_bindings: Vec::new(),
            });
        }
        // III.4: Silently snap `y_spring` on first-frame multi-line height backfill OR live lyrics
        // font / translation filter updates so wrapped lines immediately reflow without overlap!
        if self.animator.needs_initial_height_snap() || geometry_prefs_changed {
            self.animator.snap_y_layout_to_measured_heights(0.0);
        }
        self.cached_layout_key = key;
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_synced_lyrics_column(
        &mut self,
        r: &mut D2DRenderer,
        win_rect: RectF,
        right_col: RectF,
        lyr: &ParsedLyrics,
        lyrics_key: &str,
        playhead_sec: f64,
        hovered_pt: (f32, f32),
        reduce_motion: bool,
        non_emph_fx: NonEmphasisLyricsEffect,
        auto_emphasis: bool,
        tagged_fx: LyricsEmphasisEffectConfig,
        auto_fx: LyricsEmphasisEffectConfig,
        frontier_wave: bool,
        end_hold_glow: bool,
        col_alpha: f32,
    ) {
        r.set_lyrics_subpixel_text_mode(true);
        let col_clip_rect = lyrics_column_clip_rect(win_rect, right_col);
        let (_reveal_eased, reveal_extra_blur, reveal_opacity_mul, reveal_slide_dy) =
            eval_lyrics_reveal_params(self.lyrics_reveal_progress, reduce_motion);
        let max_blur_bakes = if reveal_extra_blur > 0.25 { 12 } else { 2 };

        let vocal_max_w = (right_col.w * 0.85).max(180.0); // Specs.vocalGroupWidthCoefficient = 0.85 (+496)
        let max_w_q = vocal_max_w.round().clamp(120.0, 2400.0) as u16;
        // Match official Apple Music generous bold proportions (`right_col.w * 0.056`) with a
        // gentle height guard so ultrawide/short windows stay balanced across all DPI scales
        let base_font_sz = (right_col.w * 0.056)
            .min((right_col.h * 0.066).max(30.0))
            .clamp(28.0, 58.0);
        let bg_font_sz = (base_font_sz * 0.67).clamp(18.0, 38.0);
        let trans_font_sz = (base_font_sz * 0.50).clamp(14.0, 28.0);

        // Build DirectWrite layouts + HitTestTextRange boxes ONCE per song/width (0 calls on subsequent frames!)
        self.ensure_cached_line_layouts(
            r,
            lyr,
            lyrics_key,
            vocal_max_w,
            max_w_q,
            base_font_sz,
            bg_font_sz,
            trans_font_sz,
        );
        if self.cached_line_layouts.len() != lyr.lines.len() {
            r.set_lyrics_subpixel_text_mode(false);
            return;
        }

        let t_sweep = playhead_sec + LyricsAnimator::SWEEP_HEADSTART_SEC;
        let by_word = self.animator.latin_by_word;
        let cjk_wave_on = !reduce_motion && frontier_wave && self.cjk_wave_shear;
        let latin_float_on = !reduce_motion && self.latin_long_word_float;
        let user_scrolling = self.animator.is_user_scrolling();
        let anchor_idx = self.animator.anchor_idx();
        let lyr_content_hash = self.cached_layout_key.content_hash;

        // Reuse persistent scratch Vec across frames (0 per-frame heap allocation!)
        let mut visible_lines = std::mem::take(&mut self.visible_lines_scratch);
        visible_lines.clear();
        let mut next_glow_slot = 0usize;
        let mut blur_bakes_this_frame = 0usize;

        // PASS 1 (Clip/Layer Depth == 0!):
        // - O(1) float frustum culling using pre-cached `total_h` (zero DirectWrite calls!)
        // - Pre-warm blurred depth-of-field bitmaps ONLY for actually blurred non-vector lines
        //   (budgeted to max 2 GPU blur bakes/frame steady-state, up to 12 during 0.46s reveal!)
        // - Bake per-character/word glyph emission into `active_glow_slots[0..2]` only when units glow
        for i in 0..lyr.lines.len() {
            let line = &lyr.lines[i];
            let cl_total_h = self.cached_line_layouts[i].total_h;
            if let Some(st_mut) = self.animator.line_states.get_mut(i) {
                st_mut.measured_height = cl_total_h;
            }
            let Some(st) = self.animator.line_states.get(i) else {
                continue;
            };

            let screen_y = right_col.y + st.y_spring.value - self.animator.user_scroll_offset
                + reveal_slide_dy;
            if screen_y + cl_total_h < col_clip_rect.y - 84.0
                || screen_y > col_clip_rect.bottom() + 84.0
            {
                continue;
            }
            // Lazily shape and measure DirectWrite unit sweep rects ONLY for visible word-synced lines!
            if line.has_word_sync || !line.bg_syllables.is_empty() {
                Self::ensure_line_cells_measured(
                    &mut self.cached_line_layouts[i],
                    line,
                    by_word,
                    &r.dwrite,
                );
            }
            let cl = &self.cached_line_layouts[i];

            let line_mid_y = screen_y + cl.total_h * 0.5;
            let top_t = ((line_mid_y - col_clip_rect.y) / LYRIC_TOP_FADE_DIP).clamp(0.0, 1.0);
            let bot_t = ((col_clip_rect.bottom() - line_mid_y) / LYRIC_BOT_FADE_DIP).clamp(0.0, 1.0);
            let st_top = top_t * top_t * (3.0 - 2.0 * top_t);
            let st_bot = bot_t * bot_t * (3.0 - 2.0 * bot_t);
            let edge_fade = (st_top * st_bot).clamp(0.0, 1.0);
            let overlaps_viewport = screen_y + cl.total_h + 24.0 > col_clip_rect.y
                && screen_y - 24.0 < col_clip_rect.bottom();

            let line = &lyr.lines[i];
            let left_inset = if self.center_axis { 0.0 } else { 16.0 };
            let right_inset = if self.center_axis { 8.0 } else { 20.0 };
            let origin_x = if cl.align == TextAlign::Right {
                right_col.right() - vocal_max_w - right_inset
            } else {
                right_col.x + left_inset
            };
            let active_w = st.active_blend.value.clamp(0.0, 1.0);
            let line_t_sweep = st.clamped_word_time(t_sweep);
            let effective_show_trans = self.effective_show_translation();
            let bmp_key = LyricsLineBmpKey {
                line_idx: i,
                max_w_q,
                show_trans: effective_show_trans,
            };

            let hit_pill = RectF::new(
                origin_x - 16.0,
                screen_y - 10.0,
                vocal_max_w + 32.0,
                cl.total_h + 20.0,
            );
            // Single source of truth for Pass 1 & Pass 2: clip `hit_pill` strictly inside `col_clip_rect`
            // and suppress heavily edge-faded lines (`edge_fade < 0.25`) so blur suppression & click
            // hit-testing can never diverge or leak into the top-bar controls!
            let clipped_hit_pill = effective_lyric_hit_rect(hit_pill, col_clip_rect, edge_fade);
            let is_hov_pass1 =
                clipped_hit_pill.is_some_and(|rc| rc.contains(hovered_pt.0, hovered_pt.1));
            let is_line_selected = st.active_blend.target > 0.5;
            let is_bg_live = !self.animator.interlude.visible && line.is_bg_active_at(line_t_sweep);
            let (base_vector_layer, base_sigma) = eval_lyric_line_render_blur(
                line.has_word_sync,
                !line.bg_syllables.is_empty(),
                is_line_selected,
                is_bg_live,
                active_w,
                st.blur_spring.value,
                reduce_motion,
                is_hov_pass1,
                user_scrolling,
            );
            let (use_vector_layer, render_sigma) = apply_reveal_extra_blur(
                base_vector_layer,
                base_sigma,
                reveal_extra_blur,
                reduce_motion,
            );

            if !use_vector_layer && overlaps_viewport {
                if render_sigma > 0.04 && blur_bakes_this_frame < max_blur_bakes {
                    r.ensure_lyrics_line_bitmap(
                        bmp_key,
                        vocal_max_w,
                        cl.total_h,
                        cl.align,
                        &cl.main_layout,
                        cl.bg_layout.as_ref().map(|l| (l, cl.bg_dy)),
                        if effective_show_trans {
                            cl.trans_layout.as_ref().map(|l| (l, cl.tr_dy))
                        } else {
                            None
                        },
                    );
                    if r.prepare_lyrics_line_blurred(bmp_key, render_sigma) {
                        blur_bakes_this_frame += 1;
                    }
                }
            }

            let mut glow_slot = None;
            let mut glow_peak = 0.0f32;
            let main_end_sec = line.main_end_sec();

            if use_vector_layer
                && !reduce_motion
                && active_w > 0.012
                && next_glow_slot < 2
                && overlaps_viewport
                && col_alpha * reveal_opacity_mul > 0.02
                && line_t_sweep <= main_end_sec + 0.95
            {
                let units: &[LyricCharUnit] = if line.has_word_sync {
                    line.units_for_mode(by_word)
                } else {
                    &[]
                };
                let any_glow_candidate = if line.has_word_sync {
                    units.iter().any(|cu| {
                        let plan = eval_lyric_unit_visual_plan_with_fx(
                            cu,
                            auto_emphasis,
                            tagged_fx,
                            auto_fx,
                            non_emph_fx,
                            latin_float_on,
                            reduce_motion,
                        );
                        plan.glow_enabled && cu.sweep_progress(line_t_sweep) > 0.002
                    })
                } else {
                    non_emph_fx.glow()
                };
                if any_glow_candidate {
                    let slot = next_glow_slot;
                    let vis_mul = active_w * col_alpha;
                    let active_w_q = (vis_mul * 255.0).round().clamp(0.0, 255.0) as u16;
                    let fx_flags: u16 = ((non_emph_fx.glow() as u16) << 0)
                        | ((non_emph_fx.scale() as u16) << 1)
                        | ((auto_emphasis as u16) << 2)
                        | ((cjk_wave_on as u16) << 3)
                        | ((end_hold_glow as u16) << 4)
                        | ((by_word as u16) << 5)
                        | ((latin_float_on as u16) << 6)
                        | (((tagged_fx.to_bits() as u16) & 0x7) << 8)
                        | (((auto_fx.to_bits() as u16) & 0x7) << 11);
                    let gc = self.glow_slot_cache[slot];
                    // v0.3.0 glow reuse window (16 ms, 0.018 s), decoupled from `VisualRenderTier`.
                    let (glow_ttl, glow_sweep_eps) =
                        Self::glow_reuse_window(r.visual_render_tier());
                    let can_reuse_baked_glow = gc.valid
                        && gc.line_idx == i
                        && gc.content_hash == lyr_content_hash
                        && gc.max_w_q == max_w_q
                        && gc.flags == fx_flags
                        && gc.active_w_q.abs_diff(active_w_q) <= 2
                        && (line_t_sweep - gc.last_t_sweep).abs() < glow_sweep_eps
                        && gc.last_baked_at.is_some_and(|t| t.elapsed() < glow_ttl)
                        && r.has_active_lyrics_glow_slot_baked(slot);
                    if can_reuse_baked_glow {
                        glow_peak = gc.last_peak;
                        glow_slot = Some(slot);
                        next_glow_slot += 1;
                    } else {
                        let unit_cells = if by_word {
                            &cl.word_cjk_cells
                        } else {
                            &cl.char_cells
                        };
                        let main_bindings = if by_word {
                            &cl.main_word_bindings
                        } else {
                            &cl.main_char_bindings
                        };
                        let font_sz = cl.main_font_sz;
                        if let Some(pad_dip) =
                            r.begin_active_lyrics_glow_slot(slot, vocal_max_w, cl.total_h)
                        {
                            let (peak, has_glow, cjk_frac) = Self::bake_active_line_glyph_emission(
                                r,
                                &cl.main_layout,
                                cl.main_shaped.as_ref(),
                                main_bindings,
                                by_word,
                                font_sz,
                                units,
                                unit_cells,
                                &st.char_lifts,
                                pad_dip,
                                pad_dip,
                                line_t_sweep,
                                main_end_sec,
                                line.is_rtl,
                                vis_mul,
                                non_emph_fx,
                                auto_emphasis,
                                tagged_fx,
                                auto_fx,
                                cjk_wave_on,
                                latin_float_on,
                                self.lift_distance.scale(),
                                end_hold_glow,
                            );
                            if has_glow && peak > 0.005 {
                                // Keep active glow airy and non-bloated (especially on dense CJK
                                // ideographs) so strokes remain razor-crisp with clean open counters!
                                let cf = cjk_frac.clamp(0.0, 1.0);
                                let inner_sigma = 4.4 + 1.8 * cf;
                                let inner_alpha =
                                    ((0.13 - 0.075 * cf) + peak * (0.12 - 0.065 * cf)) * vis_mul;
                                let outer_sigma = (10.5 + 3.0 * cf) + peak * 5.2;
                                let outer_alpha =
                                    ((0.14 - 0.04 * cf) + peak * (0.19 - 0.06 * cf)) * vis_mul;
                                r.finish_and_bake_active_lyrics_glow_slot(
                                    slot,
                                    inner_sigma,
                                    inner_alpha,
                                    outer_sigma,
                                    outer_alpha,
                                );
                                self.glow_slot_cache[slot] = LyricsGlowSlotCache {
                                    valid: true,
                                    line_idx: i,
                                    content_hash: lyr_content_hash,
                                    max_w_q,
                                    active_w_q,
                                    flags: fx_flags,
                                    last_t_sweep: line_t_sweep,
                                    last_peak: peak,
                                    last_baked_at: Some(std::time::Instant::now()),
                                };
                                glow_peak = peak;
                                glow_slot = Some(slot);
                                next_glow_slot += 1;
                            } else {
                                self.glow_slot_cache[slot].valid = false;
                                r.end_active_lyrics_glow_slot();
                            }
                        }
                    }
                }
            }

            visible_lines.push(VisibleLineSlot {
                idx: i,
                origin_x,
                screen_y,
                active_w,
                edge_fade,
                use_vector_layer,
                render_sigma,
                clipped_hit_pill,
                is_hov: is_hov_pass1,
                line_t_sweep,
                bmp_key,
                glow_slot,
                glow_peak,
            });
        }

        // PASS 2: Hardware axis-aligned clip with +/- 64 DIP horizontal glow bleed.
        // Interior lines draw directly with zero PushLayer cost; ONLY boundary-crossing lines
        // push a tiny per-line vertical smoothstep fade tile so tall wrapped lines, translations,
        // blur halos, glow halos, hover pills, and credits dissolve smoothly to exact zero alpha!
        let fade_left = (col_clip_rect.x - 64.0).max(0.0);
        let fade_rect = RectF::new(
            fade_left,
            col_clip_rect.y,
            col_clip_rect.w + (col_clip_rect.x - fade_left) + 64.0,
            col_clip_rect.h,
        );
        r.push_clip(fade_rect);

        // Draw Instrumental Break 3-Dot Indicator (`Specs.instrumentalBreakCountdownDotCount = 3`)
        if self.animator.interlude.visible && self.animator.interlude.scale_alpha > 0.02 {
            let dots_y = match self.animator.interlude.after_line_idx {
                None => self
                    .animator
                    .line_states
                    .first()
                    .map(|s| right_col.y + s.y_spring.value - 44.0)
                    .unwrap_or(right_col.y + 80.0),
                Some(prev_i) => self
                    .animator
                    .line_states
                    .get(prev_i)
                    .map(|s| right_col.y + s.y_spring.value + s.measured_height + 16.0)
                    .unwrap_or(right_col.y + 120.0),
            } - self.animator.user_scroll_offset
                + reveal_slide_dy;

            let dots_top = dots_y + 4.0;
            let dots_bot = dots_y + 28.0;
            if dots_bot > fade_rect.y + 0.5 && dots_top < fade_rect.bottom() - 0.5 {
                let dots_touches_fade = dots_top < fade_rect.y + LYRIC_TOP_FADE_DIP
                    || dots_bot > fade_rect.bottom() - LYRIC_BOT_FADE_DIP;
                let dots_pushed = if dots_touches_fade {
                    r.push_vertical_fade_layer_bounds(
                        fade_rect,
                        RectF::new(fade_rect.x, dots_top, fade_rect.w, dots_bot - dots_top),
                        LYRIC_TOP_FADE_DIP,
                        LYRIC_BOT_FADE_DIP,
                    )
                } else {
                    false
                };
                let env = self.animator.interlude.scale_alpha;
                let prog = self.animator.interlude.progress;
                let base_x = right_col.x + if self.center_axis { 6.0 } else { 22.0 };
                for d in 0..3 {
                    let seg_p = ((prog * 3.0) - (d as f32)).clamp(0.0, 1.0);
                    let wave = if reduce_motion {
                        0.0
                    } else {
                        (self.mesh_phase * 4.2 - (d as f32) * 0.75).sin() * 2.5 * env
                    };
                    let rad = (5.0 + seg_p * 2.2) * env;
                    let alpha = (0.26 + seg_p * 0.72) * env * col_alpha * reveal_opacity_mul;
                    r.fill_circle(
                        base_x + (d as f32) * 20.0,
                        dots_y + 16.0 + wave,
                        rad,
                        Color::rgba(255, 255, 255, alpha),
                    );
                }
                if dots_pushed {
                    r.pop_layer();
                }
            }
        }

        let mut hovered_line_now: Option<usize> = None;

        for pl in &visible_lines {
            let i = pl.idx;
            let cl = &self.cached_line_layouts[i];
            let line = &lyr.lines[i];
            let st = &self.animator.line_states[i];

            let combined_scale = st.scale_spring.value * st.press_spring.value;
            let pivot_x = if cl.align == TextAlign::Right {
                pl.origin_x + vocal_max_w
            } else {
                pl.origin_x
            };
            let pivot_y = pl.screen_y + cl.main_h * 0.5;
            let pad_y = (pl.render_sigma * 3.5)
                .max(24.0)
                .max(if pl.glow_slot.is_some() { 40.0 } else { 0.0 });
            let scaled_top = pivot_y + (pl.screen_y - pivot_y) * combined_scale;
            let scaled_bot = pivot_y + (pl.screen_y + cl.total_h - pivot_y) * combined_scale;
            let paint_top = pl.screen_y.min(scaled_top) - pad_y;
            let paint_bot = (pl.screen_y + cl.total_h).max(scaled_bot) + pad_y;

            if paint_bot <= fade_rect.y + 0.5 || paint_top >= fade_rect.bottom() - 0.5 {
                continue;
            }

            let touches_fade = paint_top < fade_rect.y + LYRIC_TOP_FADE_DIP
                || paint_bot > fade_rect.bottom() - LYRIC_BOT_FADE_DIP;
            let pushed_fade = if touches_fade {
                r.push_vertical_fade_layer_bounds(
                    fade_rect,
                    RectF::new(
                        fade_rect.x,
                        paint_top,
                        fade_rect.w,
                        (paint_bot - paint_top).max(1.0),
                    ),
                    LYRIC_TOP_FADE_DIP,
                    LYRIC_BOT_FADE_DIP,
                )
            } else {
                false
            };
            // When the per-pixel gradient opacity layer is active, it handles smooth vertical
            // fading across every row of the line (including hover pill, blur, glow, and translation).
            // Fall back to scalar `pl.edge_fade` only if layer push was skipped/unavailable.
            let line_edge_mul = if pushed_fade || !touches_fade {
                1.0
            } else {
                pl.edge_fade
            };

            let hit_pill = RectF::new(
                pl.origin_x - 16.0,
                pl.screen_y - 10.0,
                vocal_max_w + 32.0,
                cl.total_h + 20.0,
            );
            // Reuse the EXACT clipped `hit_pill` & `edge_fade >= 0.25` predicate computed in Pass 1:
            // heavily edge-faded or out-of-clip rows never draw hover pills or register `SeekToSec`!
            let is_hov = !self.show_queue && pl.is_hov;
            if let Some(clipped_hit) = pl.clipped_hit_pill {
                if is_hov {
                    hovered_line_now = Some(i);
                    // `Specs.highlightViewBackgroundColor = UIColor(white: 1.0, alpha: 0.08)`, `cornerRadius = 16.0`
                    r.fill_rounded_rect(
                        hit_pill,
                        16.0,
                        Color::rgba(
                            255,
                            255,
                            255,
                            0.08 * col_alpha * reveal_opacity_mul * line_edge_mul,
                        ),
                    );
                }
                if !self.show_queue {
                    let seek_target = (line.start_sec - self.sync_offset_sec).max(0.0);
                    self.hit_zones.push(LyricsHitZone {
                        rect: clipped_hit,
                        action: LyricsHitAction::SeekToSec(seek_target),
                        line_idx: Some(i),
                    });
                }
            }

            let line_xform = Matrix3x2 {
                M11: combined_scale,
                M12: 0.0,
                M21: 0.0,
                M22: combined_scale,
                M31: pivot_x * (1.0 - combined_scale),
                M32: pivot_y * (1.0 - combined_scale),
            };
            r.set_transform(&line_xform);

            let dist = (i as isize - anchor_idx as isize).unsigned_abs();
            let inactive_base_alpha = if is_hov {
                0.85 // `Specs.highlightLabelAlpha = 0.85` (+432)
            } else if user_scrolling {
                0.62 // `Specs.deselectedScrollTextColor` unblurs & brightens on manual scroll!
            } else {
                match dist {
                    0 => 0.46,
                    1 => 0.34,
                    2 => 0.26,
                    3 => 0.20,
                    _ => 0.14,
                }
            };

            // Exclusive single-layer rendering: NEVER draw blurred Layer A and lifted/scaled Layer B
            // simultaneously so there is zero double-layer ghosting ("露馅")!
            let line_vis_alpha = col_alpha * line_edge_mul * reveal_opacity_mul;
            if line_vis_alpha <= 0.005 {
                r.reset_transform();
                if pushed_fade {
                    r.pop_layer();
                }
                continue;
            }
            if !pl.use_vector_layer {
                let sigma = pl.render_sigma;
                let draw_a =
                    (inactive_base_alpha + (0.99 - inactive_base_alpha) * pl.active_w) * line_vis_alpha;
                let drew_cached = sigma > 0.04
                    && r.draw_cached_lyrics_line_blurred(
                        pl.bmp_key,
                        pl.origin_x,
                        pl.screen_y,
                        sigma,
                        draw_a,
                    );
                if !drew_cached {
                    r.draw_text_layout_subpixel(
                        &cl.main_layout,
                        pl.origin_x,
                        pl.screen_y,
                        Color::rgba(255, 255, 255, draw_a),
                    );
                    if let Some(ref bg_lay) = cl.bg_layout {
                        r.draw_text_layout_subpixel(
                            bg_lay,
                            pl.origin_x,
                            pl.screen_y + cl.bg_dy,
                            Color::rgba(255, 255, 255, draw_a * 0.72),
                        );
                    }
                    if let Some(ref rom_lay) = cl.romaji_layout {
                        r.draw_text_layout_subpixel(
                            rom_lay,
                            pl.origin_x,
                            pl.screen_y + cl.romaji_dy,
                            Color::rgba(255, 255, 255, draw_a * 0.56),
                        );
                    }
                    if self.effective_show_translation() {
                        if let Some(ref tr_lay) = cl.trans_layout {
                            r.draw_text_layout_subpixel(
                                tr_lay,
                                pl.origin_x,
                                pl.screen_y + cl.tr_dy,
                                Color::rgba(255, 255, 255, draw_a * 0.68),
                            );
                        }
                    }
                } else if let Some(ref rom_lay) = cl.romaji_layout {
                    r.draw_text_layout_subpixel(
                        rom_lay,
                        pl.origin_x,
                        pl.screen_y + cl.romaji_dy,
                        Color::rgba(255, 255, 255, draw_a * 0.46),
                    );
                }
            } else {
                if let Some(slot) = pl.glow_slot {
                    let inner_sigma = 3.8f32;
                    let inner_alpha = (0.48 + pl.glow_peak * 0.44) * pl.active_w * line_vis_alpha;
                    let outer_sigma = 9.0 + pl.glow_peak * 6.5;
                    let outer_alpha = (0.22 + pl.glow_peak * 0.44) * pl.active_w * line_vis_alpha;
                    r.composite_active_lyrics_glow_slot(
                        slot,
                        pl.origin_x,
                        pl.screen_y,
                        inner_sigma,
                        inner_alpha,
                        outer_sigma,
                        outer_alpha,
                    );
                    r.set_transform(&line_xform);
                }

                let sung_a =
                    (inactive_base_alpha + (0.99 - inactive_base_alpha) * pl.active_w) * line_vis_alpha;
                let up_a =
                    (inactive_base_alpha + (0.40 - inactive_base_alpha) * pl.active_w) * line_vis_alpha;
                let sung_col = Color::rgba(255, 255, 255, sung_a);
                let up_col = Color::rgba(255, 255, 255, up_a);
                let main_units = line.units_for_mode(by_word);
                let main_cells = if by_word {
                    &cl.word_cjk_cells
                } else {
                    &cl.char_cells
                };
                let main_font_sz = cl.main_font_sz;

                if line.has_word_sync && !main_units.is_empty() {
                    let main_bindings = if by_word {
                        &cl.main_word_bindings
                    } else {
                        &cl.main_char_bindings
                    };
                    Self::draw_char_sequence(
                        r,
                        &cl.main_layout,
                        cl.main_shaped.as_ref(),
                        main_bindings,
                        by_word,
                        main_font_sz,
                        main_units,
                        main_cells,
                        &st.char_lifts,
                        pl.origin_x,
                        pl.screen_y,
                        pivot_x,
                        pivot_y,
                        combined_scale,
                        pl.line_t_sweep,
                        line.is_rtl,
                        reduce_motion,
                        true,
                        non_emph_fx,
                        auto_emphasis,
                        tagged_fx,
                        auto_fx,
                        cjk_wave_on,
                        latin_float_on,
                        self.lift_distance.scale(),
                        sung_col,
                        up_col,
                    );
                    r.set_transform(&line_xform);
                } else {
                    r.draw_text_layout_subpixel(&cl.main_layout, pl.origin_x, pl.screen_y, sung_col);
                }

                // Active Background Vocals (`x-bg`) — CJK per-`字` / Latin per-`word` (or char)!
                if let Some(ref bg_lay) = cl.bg_layout {
                    let bg_y = pl.screen_y + cl.bg_dy;
                    let bg_sung_a =
                        (inactive_base_alpha * 0.72 + (0.78 - inactive_base_alpha * 0.72) * pl.active_w)
                            * line_vis_alpha;
                    let bg_up_a =
                        (inactive_base_alpha * 0.72 + (0.24 - inactive_base_alpha * 0.72) * pl.active_w)
                            * line_vis_alpha;
                    let bg_sung = Color::rgba(255, 255, 255, bg_sung_a);
                    let bg_up = Color::rgba(255, 255, 255, bg_up_a);
                    let bg_units = line.bg_units_for_mode(by_word);
                    let bg_cells = if by_word {
                        &cl.bg_word_cjk_cells
                    } else {
                        &cl.bg_char_cells
                    };
                    let bg_bindings = if by_word {
                        &cl.bg_word_bindings
                    } else {
                        &cl.bg_char_bindings
                    };
                    let bg_font_sz = cl.bg_font_sz;
                    if !line.bg_syllables.is_empty() && !bg_units.is_empty() {
                        Self::draw_char_sequence(
                            r,
                            bg_lay,
                            cl.bg_shaped.as_ref(),
                            bg_bindings,
                            by_word,
                            bg_font_sz,
                            bg_units,
                            bg_cells,
                            &st.bg_char_lifts,
                            pl.origin_x,
                            bg_y,
                            pivot_x,
                            pivot_y,
                            combined_scale,
                            pl.line_t_sweep,
                            line.is_rtl,
                            reduce_motion,
                            false,
                            non_emph_fx,
                            auto_emphasis,
                            tagged_fx,
                            auto_fx,
                            cjk_wave_on,
                            latin_float_on,
                            self.lift_distance.scale(),
                            bg_sung,
                            bg_up,
                        );
                        r.set_transform(&line_xform);
                    } else {
                        r.draw_text_layout_subpixel(bg_lay, pl.origin_x, bg_y, bg_sung);
                    }
                }

                // Optional Native Romaji Line (populated by LyricsSource / LyricsTransform plugins)
                if let Some(ref rom_lay) = cl.romaji_layout {
                    let rom_alpha =
                        (inactive_base_alpha * 0.58 + (0.56 - inactive_base_alpha * 0.58) * pl.active_w)
                            * line_vis_alpha;
                    r.draw_text_layout_subpixel(
                        rom_lay,
                        pl.origin_x,
                        pl.screen_y + cl.romaji_dy,
                        Color::rgba(255, 255, 255, rom_alpha),
                    );
                }

                // Active Translation Line
                if self.effective_show_translation() {
                    if let Some(ref tr_lay) = cl.trans_layout {
                        let tr_alpha =
                            (inactive_base_alpha * 0.72 + (0.68 - inactive_base_alpha * 0.72) * pl.active_w)
                                * line_vis_alpha;
                        r.draw_text_layout_subpixel(
                            tr_lay,
                            pl.origin_x,
                            pl.screen_y + cl.tr_dy,
                            Color::rgba(255, 255, 255, tr_alpha),
                        );
                    }
                }
            }

            r.reset_transform();
            if pushed_fade {
                r.pop_layer();
            }
        }

        // Songwriters Credit Footer (`Specs.writtenByFont` / `songwritersNamesFont`)
        if !lyr.songwriters.is_empty() {
            if let Some(last_st) = self.animator.line_states.last() {
                let credit_y = right_col.y
                    + last_st.y_spring.value
                    + last_st.measured_height
                    + 42.0
                    - self.animator.user_scroll_offset
                    + reveal_slide_dy;
                let credit_h = (48.0 * r.lyrics_font_scale()).clamp(40.0, 88.0);
                if credit_y < fade_rect.bottom() - 0.5 && credit_y + credit_h > fade_rect.y + 0.5 {
                    let credit_touches_fade = credit_y < fade_rect.y + LYRIC_TOP_FADE_DIP
                        || credit_y + credit_h > fade_rect.bottom() - LYRIC_BOT_FADE_DIP;
                    let credit_pushed = if credit_touches_fade {
                        r.push_vertical_fade_layer_bounds(
                            fade_rect,
                            RectF::new(fade_rect.x, credit_y, fade_rect.w, credit_h),
                            LYRIC_TOP_FADE_DIP,
                            LYRIC_BOT_FADE_DIP,
                        )
                    } else {
                        false
                    };
                    let credit_txt = format!("词曲作者：{}", lyr.songwriters.join("、"));
                    let credit_x = right_col.x + if self.center_axis { 0.0 } else { 16.0 };
                    r.draw_lyrics_text(
                        &credit_txt,
                        RectF::new(credit_x, credit_y, vocal_max_w, credit_h),
                        (trans_font_sz * 0.92).clamp(13.5, 22.0),
                        500,
                        Color::rgba(255, 255, 255, 0.38 * col_alpha * reveal_opacity_mul),
                        TextAlign::Left,
                        false,
                        true,
                    );
                    if credit_pushed {
                        r.pop_layer();
                    }
                }
            }
        }

        self.animator.hovered_line = hovered_line_now;
        self.visible_lines_scratch = visible_lines;

        r.pop_clip();
        r.set_lyrics_subpixel_text_mode(false);
    }

    /// Renders per-character (`字`) / per-word glyph-exact emissive light into `active_glow_slots[slot]`.
    #[inline]
    fn shared_rtl_word_lift(lifts: &[Spring1D], start: u32, end: u32, reduce_motion: bool) -> f32 {
        if reduce_motion {
            return 0.0;
        }
        let s = start as usize;
        let e = (end as usize).min(lifts.len());
        if s >= e {
            return 0.0;
        }
        let mut best = lifts[s].value;
        for sp in &lifts[s + 1..e] {
            if sp.value.abs() > best.abs() {
                best = sp.value;
            }
        }
        best
    }

    #[inline]
    fn rtl_word_rect(
        unit_cells: &[Vec<DisjointUnitCell>],
        start: u32,
        end: u32,
        origin_x: f32,
        origin_y: f32,
    ) -> Option<RectF> {
        let s = start as usize;
        let e = (end as usize).min(unit_cells.len());
        let mut lo_x = f32::INFINITY;
        let mut hi_x = f32::NEG_INFINITY;
        let mut lo_y = f32::INFINITY;
        let mut hi_y = f32::NEG_INFINITY;
        for cells in &unit_cells[s..e] {
            for c in cells {
                lo_x = lo_x.min(c.raw_rect.x);
                hi_x = hi_x.max(c.raw_rect.right());
                lo_y = lo_y.min(c.raw_rect.y);
                hi_y = hi_y.max(c.raw_rect.bottom());
            }
        }
        if lo_x.is_finite() && hi_x > lo_x {
            Some(RectF::new(
                origin_x + lo_x,
                origin_y + lo_y,
                (hi_x - lo_x).max(1.0),
                (hi_y - lo_y).max(1.0),
            ))
        } else {
            None
        }
    }

    #[inline]
    fn rtl_word_sweep_progress(
        char_units: &[LyricCharUnit],
        start: u32,
        end: u32,
        t_headstart: f64,
    ) -> f32 {
        let s = start as usize;
        let e = (end as usize).min(char_units.len());
        if s >= e {
            return 0.0;
        }
        let mut w_start = f64::INFINITY;
        let mut w_end = f64::NEG_INFINITY;
        for cu in &char_units[s..e] {
            if cu.end_sec > cu.start_sec {
                w_start = w_start.min(cu.start_sec);
                w_end = w_end.max(cu.end_sec);
            }
        }
        if !w_start.is_finite() || w_end <= w_start {
            return char_units[s].sweep_progress(t_headstart);
        }
        ((t_headstart - w_start) / (w_end - w_start)).clamp(0.0, 1.0) as f32
    }

    #[inline]
    fn unit_cell_sub_prog(cells: &[DisjointUnitCell], cell_idx: usize, prog: f32) -> f32 {
        if prog <= 0.001 {
            return 0.0;
        }
        if prog >= 0.996 || cells.len() <= 1 {
            return prog.clamp(0.0, 1.0);
        }
        let sum_w: f32 = cells.iter().map(|c| c.raw_rect.w.max(1.0)).sum::<f32>().max(1.0);
        let acc_w: f32 = cells[..cell_idx.min(cells.len())]
            .iter()
            .map(|c| c.raw_rect.w.max(1.0))
            .sum();
        let seg_w = cells
            .get(cell_idx)
            .map(|c| c.raw_rect.w.max(1.0))
            .unwrap_or(1.0);
        ((prog * sum_w - acc_w) / seg_w).clamp(0.0, 1.0)
    }

    /// Bakes active-line glyph emission into the active offscreen glow slot using the cached
    /// whole-line [`ShapedLyricLine`] and zero-clip `draw_glyph_span` submission (no per-character
    /// `PushAxisAlignedClip` slicing, so negative-kerned/italic overhangs glow seamlessly and
    /// align 1:1 with [`draw_char_sequence`]).
    #[allow(clippy::too_many_arguments)]
    fn bake_active_line_glyph_emission(
        r: &mut D2DRenderer,
        layout: &windows::Win32::Graphics::DirectWrite::IDWriteTextLayout,
        shaped: Option<&ShapedLyricLine>,
        bindings: &[Vec<ClusterUnitBinding>],
        by_word: bool,
        _font_sz: f32,
        char_units: &[LyricCharUnit],
        unit_cells: &[Vec<DisjointUnitCell>],
        lifts: &[Spring1D],
        local_x: f32,
        local_y: f32,
        t_headstart: f64,
        line_end_sec: f64,
        is_rtl: bool,
        active_w: f32,
        non_emph_fx: NonEmphasisLyricsEffect,
        auto_emphasis: bool,
        tagged_fx: LyricsEmphasisEffectConfig,
        auto_fx: LyricsEmphasisEffectConfig,
        frontier_wave: bool,
        latin_float_on: bool,
        lift_scale: f32,
        end_hold_glow: bool,
    ) -> (f32, bool, f32) {
        if char_units.is_empty() {
            if non_emph_fx.glow() {
                r.draw_text_layout_subpixel(
                    layout,
                    local_x,
                    local_y,
                    Color::rgba(255, 255, 255, 0.28 * active_w),
                );
                return (0.22 * active_w, true, 0.5);
            }
            return (0.0, false, 0.0);
        }
        let Some(shaped) = shaped else {
            return (0.0, false, 0.0);
        };
        if bindings.len() != shaped.runs.len() {
            return (0.0, false, 0.0);
        }

        #[derive(Clone, Copy)]
        struct UnitGlowEval {
            prog: f32,
            body_a: f32,
            peak_a: f32,
            lift_y: f32,
            max_scale_delta: f32,
            is_cjk: bool,
            word_dur: f64,
            latin_char_float_enabled: bool,
            emph_float_enabled: bool,
            single_char_float_active: bool,
            eff_lift_y: f32,
            single_char_scale: f32,
            use_cjk_wave: bool,
        }

        let mut peak_emphasis = 0.0f32;
        let mut cjk_glow_weight = 0.0f32;
        let mut total_glow_units = 0usize;
        let mut evals: Vec<Option<UnitGlowEval>> = Vec::with_capacity(char_units.len());

        for (c_idx, cu) in char_units.iter().enumerate() {
            if cu.utf16_len == 0 || unit_cells.get(c_idx).is_none_or(Vec::is_empty) {
                evals.push(None);
                continue;
            }
            let plan = eval_lyric_unit_visual_plan_with_fx(
                cu,
                auto_emphasis,
                tagged_fx,
                auto_fx,
                non_emph_fx,
                latin_float_on,
                false,
            );
            if !plan.glow_enabled {
                evals.push(None);
                continue;
            }
            let prog = cu.sweep_progress(t_headstart);
            if prog <= 0.002 {
                evals.push(None);
                continue;
            }
            let is_emph_glow = if cu.is_explicit_emphasis {
                tagged_fx.glow
            } else if auto_emphasis && cu.is_sustained {
                auto_fx.glow
            } else {
                false
            };
            let next_boundary_sec = char_units[c_idx + 1..]
                .iter()
                .find(|ncu| ncu.utf16_len > 0 && !ncu.ch_str.trim().is_empty())
                .map(|ncu| ncu.start_sec.max(cu.end_sec))
                .unwrap_or_else(|| line_end_sec.max(cu.end_sec + 0.55));
            let has_hold_gap = next_boundary_sec > cu.end_sec + 0.025;
            let is_holding = has_hold_gap && prog >= 0.996 && t_headstart < next_boundary_sec;
            let hold_after_end_sec = if is_holding {
                (t_headstart - cu.end_sec).max(0.0) as f32
            } else if has_hold_gap {
                (next_boundary_sec - cu.end_sec).max(0.0) as f32
            } else {
                0.0
            };
            let decay_sec = if is_holding {
                0.0
            } else if has_hold_gap {
                (t_headstart - next_boundary_sec).max(0.0) as f32
            } else {
                (t_headstart - cu.end_sec).max(0.0) as f32
            };
            let word_dur = cu.effective_word_dur_sec();
            let dur_factor = if cu.is_explicit_emphasis {
                (((word_dur - 0.28) / 1.40).clamp(0.75, 1.0)) as f32
            } else {
                (((word_dur - 0.28) / 1.40).clamp(0.32, 1.0)) as f32
            };
            let (raw_body_a, raw_peak_a, _tail_decay) = eval_frontier_glow_profile_ex(
                prog,
                hold_after_end_sec,
                decay_sec,
                is_holding,
                is_emph_glow,
                dur_factor,
                end_hold_glow,
            );
            let cjk_scale = cjk_glow_density_scale(&cu.ch_str);
            let body_a = raw_body_a * cjk_scale;
            let peak_a = raw_peak_a * cjk_scale;
            if body_a <= 0.01 && peak_a <= 0.015 {
                evals.push(None);
                continue;
            }
            if cjk_scale < 0.85 {
                cjk_glow_weight += 1.0;
            }
            total_glow_units += 1;
            peak_emphasis = peak_emphasis.max(
                raw_peak_a * if is_emph_glow {
                    0.35 + 0.65 * dur_factor
                } else {
                    0.45
                },
            );

            let lift_y = lifts.get(c_idx).map(|sp| sp.value).unwrap_or(0.0);
            let max_scale_delta = (plan.peak_scale - 1.0).max(0.0);
            let is_cjk = is_cjk_ideographic_unit(&cu.ch_str);
            let cells = &unit_cells[c_idx];
            let single_char_latin_float = !is_cjk && !by_word && plan.latin_char_float_enabled;
            let single_char_word_prog = if single_char_latin_float {
                cu.parent_word_sweep_progress(t_headstart)
            } else {
                0.0
            };
            let single_char_float_active = single_char_latin_float
                && single_char_word_prog > 0.002
                && single_char_word_prog < 0.996;
            let eff_lift_y = if single_char_float_active {
                eval_latin_char_float_offset_with_scale(
                    cu.word_local_u(),
                    single_char_word_prog,
                    lift_y,
                    word_dur,
                    is_rtl,
                    plan.emph_float_enabled,
                    lift_scale,
                )
            } else {
                lift_y
            };
            let single_char_scale = if single_char_float_active && max_scale_delta > 0.0001 {
                1.0 + eval_frontier_scale_delta(
                    cu.word_local_u(),
                    single_char_word_prog,
                    max_scale_delta,
                    is_rtl,
                )
            } else {
                1.0
            };
            let cjk_char_dur = (cu.end_sec - cu.start_sec).max(0.0);
            let use_cjk_wave = is_cjk && frontier_wave && cjk_char_dur >= 0.16 && cells.len() == 1;
            evals.push(Some(UnitGlowEval {
                prog,
                body_a,
                peak_a,
                lift_y,
                max_scale_delta,
                is_cjk,
                word_dur,
                latin_char_float_enabled: plan.latin_char_float_enabled,
                emph_float_enabled: plan.emph_float_enabled,
                single_char_float_active,
                eff_lift_y,
                single_char_scale,
                use_cjk_wave,
            }));
        }

        if total_glow_units == 0 {
            return (0.0, false, 0.0);
        }

        #[derive(Clone, Copy)]
        enum GlowBrush {
            Solid(f32),
            Frontier {
                unit_idx: u32,
                cell_idx: u16,
                sweep_rc: RectF,
                prog: f32,
                feather: f32,
                body_a: f32,
                peak_a: f32,
            },
        }
        impl GlowBrush {
            #[inline]
            fn same_as(self, other: Self) -> bool {
                match (self, other) {
                    (Self::Solid(a), Self::Solid(b)) => (a - b).abs() < 0.004,
                    (
                        Self::Frontier {
                            unit_idx: ua,
                            cell_idx: ca,
                            ..
                        },
                        Self::Frontier {
                            unit_idx: ub,
                            cell_idx: cb,
                            ..
                        },
                    ) => ua == ub && ca == cb,
                    _ => false,
                }
            }
        }
        struct GlowBatch {
            run_idx: usize,
            glyph_range: std::ops::Range<usize>,
            lift: f32,
            brush: GlowBrush,
        }
        let flush_glow = |r: &D2DRenderer, batch: &mut Option<GlowBatch>| {
            if let Some(b) = batch.take() {
                let run = &shaped.runs[b.run_idx];
                r.set_transform(&Matrix3x2::translation(0.0, b.lift));
                match b.brush {
                    GlowBrush::Solid(alpha) => {
                        r.draw_glyph_span_solid(
                            run,
                            b.glyph_range,
                            local_x,
                            local_y,
                            Color::rgba(255, 255, 255, alpha),
                        );
                    }
                    GlowBrush::Frontier {
                        sweep_rc,
                        prog,
                        feather,
                        body_a,
                        peak_a,
                        ..
                    } => {
                        r.draw_glyph_span_frontier_glow_sweep(
                            run,
                            b.glyph_range,
                            local_x,
                            local_y,
                            sweep_rc,
                            prog,
                            feather,
                            is_rtl,
                            body_a,
                            peak_a,
                        );
                    }
                }
            }
        };

        let mut batch: Option<GlowBatch> = None;
        let mut has_any_glow = false;

        for (ri, run) in shaped.runs.iter().enumerate() {
            let run_bindings = &bindings[ri];
            let run_rtl = run.is_rtl();
            let overhang = run.overhang_margin();
            for (ci, cl) in run.clusters.iter().enumerate() {
                let Some(&bind) = run_bindings.get(ci) else {
                    flush_glow(r, &mut batch);
                    continue;
                };
                let u_idx = bind.unit_idx as usize;
                let Some(ev) = evals.get(u_idx).and_then(|e| *e) else {
                    flush_glow(r, &mut batch);
                    continue;
                };
                let cells = &unit_cells[u_idx];
                let cell_idx = (bind.cell_idx as usize).min(cells.len() - 1);
                let cell = cells[cell_idx];
                let gr = RectF::new(
                    cell.raw_rect.x + local_x,
                    cell.raw_rect.y + local_y,
                    cell.raw_rect.w.max(1.0),
                    cell.raw_rect.h.max(1.0),
                );
                let sweep_rc = RectF::new(gr.x, cell.clip_rect.y + local_y, gr.w, cell.clip_rect.h);
                let feather = (gr.w * 0.48).clamp(8.0, 34.0);
                let body_eff = ev.body_a * active_w;
                let peak_eff = ev.peak_a * active_w;
                let scale_enabled = ev.max_scale_delta > 0.0001;
                let (cx0, cx1) = run.cluster_x_bounds(cl);
                let wl = local_x + cx0;
                let wr = local_x + cx1;

                let use_latin_long_float = by_word
                    && !ev.is_cjk
                    && !run_rtl
                    && cells.len() == 1
                    && ev.prog < 0.996
                    && ev.latin_char_float_enabled
                    && bind.non_ws_count > 1;

                let (g_lift, g_scale, g_shear, scx, scy, brush) = if use_latin_long_float {
                    if bind.is_whitespace {
                        flush_glow(r, &mut batch);
                        continue;
                    }
                    let sw = sweep_rc.w.max(2.0);
                    let back_px = (feather * 0.72).clamp(sw * 0.12, sw * 0.55);
                    let front_px = (feather * 0.34).clamp(sw * 0.06, sw * 0.32);
                    let frontier_x = if is_rtl {
                        sweep_rc.right() - ev.prog * sw
                    } else {
                        sweep_rc.x + ev.prog * sw
                    };
                    let ahead = if is_rtl {
                        wr <= frontier_x - front_px - overhang
                    } else {
                        wl >= frontier_x + front_px + overhang
                    };
                    if ahead {
                        flush_glow(r, &mut batch);
                        continue;
                    }
                    let g_lift = eval_latin_char_float_offset_with_scale(
                        bind.local_u,
                        ev.prog,
                        ev.lift_y,
                        ev.word_dur,
                        is_rtl,
                        ev.emph_float_enabled,
                        lift_scale,
                    );
                    let g_scale = if scale_enabled {
                        1.0 + eval_frontier_scale_delta(
                            bind.local_u,
                            ev.prog,
                            ev.max_scale_delta,
                            is_rtl,
                        )
                    } else {
                        1.0
                    };
                    let behind = if is_rtl {
                        wl >= frontier_x + back_px + overhang
                    } else {
                        wr <= frontier_x - back_px - overhang
                    };
                    let br = if behind {
                        GlowBrush::Solid(body_eff)
                    } else {
                        GlowBrush::Frontier {
                            unit_idx: bind.unit_idx,
                            cell_idx: cell_idx as u16,
                            sweep_rc,
                            prog: ev.prog,
                            feather,
                            body_a: body_eff,
                            peak_a: peak_eff,
                        }
                    };
                    (g_lift, g_scale, 0.0, 0.5 * (wl + wr), gr.center_y(), br)
                } else {
                    let sub_prog = Self::unit_cell_sub_prog(cells, cell_idx, ev.prog);
                    if sub_prog <= 0.002 {
                        flush_glow(r, &mut batch);
                        continue;
                    }
                    let (eff_lift, c_scale, c_shear, px, py) = if run_rtl && !by_word {
                        let shared_lift = Self::shared_rtl_word_lift(
                            lifts,
                            bind.rtl_word_start,
                            bind.rtl_word_end,
                            false,
                        );
                        let wrc = Self::rtl_word_rect(
                            unit_cells,
                            bind.rtl_word_start,
                            bind.rtl_word_end,
                            local_x,
                            local_y,
                        )
                        .unwrap_or(gr);
                        let w_prog = Self::rtl_word_sweep_progress(
                            char_units,
                            bind.rtl_word_start,
                            bind.rtl_word_end,
                            t_headstart,
                        );
                        let w_scale = if scale_enabled && w_prog > 0.002 && w_prog < 0.996 {
                            1.0 + eval_frontier_scale_delta(0.5, w_prog, ev.max_scale_delta, true)
                        } else {
                            1.0
                        };
                        (shared_lift, w_scale, 0.0, wrc.center_x(), wrc.center_y())
                    } else {
                        let c_scale = if ev.single_char_float_active && !run_rtl {
                            ev.single_char_scale
                        } else if scale_enabled && ev.prog < 0.996 && cells.len() == 1 {
                            1.0 + eval_frontier_scale_delta(
                                0.5,
                                sub_prog,
                                ev.max_scale_delta,
                                is_rtl,
                            )
                        } else {
                            1.0
                        };
                        let base_lift = if run_rtl { ev.lift_y } else { ev.eff_lift_y };
                        let (c_lift, c_shear) = if ev.use_cjk_wave && ev.prog < 0.996 {
                            eval_restrained_cjk_wave_motion(base_lift, gr.w, sub_prog, is_rtl, true)
                        } else {
                            (base_lift, 0.0)
                        };
                        (c_lift, c_scale, c_shear, gr.center_x(), gr.center_y())
                    };
                    let br = if sub_prog >= 0.996 && (peak_eff - body_eff).abs() <= 0.015 {
                        GlowBrush::Solid(peak_eff)
                    } else {
                        GlowBrush::Frontier {
                            unit_idx: bind.unit_idx,
                            cell_idx: cell_idx as u16,
                            sweep_rc,
                            prog: sub_prog,
                            feather,
                            body_a: body_eff,
                            peak_a: peak_eff,
                        }
                    };
                    (eff_lift, c_scale, c_shear, px, py, br)
                };

                has_any_glow = true;
                if !cl.is_color_glyph
                    && (g_scale - 1.0).abs() < 0.002
                    && g_shear.abs() < 0.0005
                {
                    if let Some(cur) = batch.as_mut() {
                        if cur.run_idx == ri
                            && cur.glyph_range.end == cl.glyph_range.start
                            && (g_lift - cur.lift).abs() < 0.04
                            && cur.brush.same_as(brush)
                        {
                            cur.glyph_range.end = cl.glyph_range.end;
                            continue;
                        }
                    }
                    flush_glow(r, &mut batch);
                    batch = Some(GlowBatch {
                        run_idx: ri,
                        glyph_range: cl.glyph_range.clone(),
                        lift: g_lift,
                        brush,
                    });
                    continue;
                }

                flush_glow(r, &mut batch);
                r.set_transform(&Matrix3x2 {
                    M11: g_scale,
                    M12: g_shear,
                    M21: 0.0,
                    M22: g_scale,
                    M31: scx * (1.0 - g_scale),
                    M32: scy * (1.0 - g_scale) + g_lift - scx * g_shear,
                });
                if cl.is_color_glyph {
                    let a = match brush {
                        GlowBrush::Solid(v) => v,
                        GlowBrush::Frontier { body_a, peak_a, .. } => body_a.max(peak_a),
                    };
                    r.draw_color_glyph_cluster_monochrome(
                        run,
                        cl,
                        local_x,
                        local_y,
                        Color::rgba(255, 255, 255, a),
                    );
                } else {
                    match brush {
                        GlowBrush::Solid(alpha) => {
                            r.draw_glyph_span_solid(
                                run,
                                cl.glyph_range.clone(),
                                local_x,
                                local_y,
                                Color::rgba(255, 255, 255, alpha),
                            );
                        }
                        GlowBrush::Frontier {
                            sweep_rc,
                            prog,
                            feather,
                            body_a,
                            peak_a,
                            ..
                        } => {
                            r.draw_glyph_span_frontier_glow_sweep(
                                run,
                                cl.glyph_range.clone(),
                                local_x,
                                local_y,
                                sweep_rc,
                                prog,
                                feather,
                                is_rtl,
                                body_a,
                                peak_a,
                            );
                        }
                    }
                }
            }
        }
        flush_glow(r, &mut batch);
        r.reset_transform();
        let cjk_frac = (cjk_glow_weight / (total_glow_units as f32)).clamp(0.0, 1.0);
        (peak_emphasis, has_any_glow, cjk_frac)
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_char_sequence(
        r: &mut D2DRenderer,
        layout: &windows::Win32::Graphics::DirectWrite::IDWriteTextLayout,
        shaped: Option<&ShapedLyricLine>,
        bindings: &[Vec<ClusterUnitBinding>],
        by_word: bool,
        _font_sz: f32,
        char_units: &[LyricCharUnit],
        unit_cells: &[Vec<DisjointUnitCell>],
        lifts: &[Spring1D],
        origin_x: f32,
        origin_y: f32,
        pivot_x: f32,
        pivot_y: f32,
        combined_scale: f32,
        t_headstart: f64,
        is_rtl: bool,
        reduce_motion: bool,
        allow_emphasis: bool,
        non_emph_fx: NonEmphasisLyricsEffect,
        auto_emphasis: bool,
        tagged_fx: LyricsEmphasisEffectConfig,
        auto_fx: LyricsEmphasisEffectConfig,
        frontier_wave: bool,
        latin_float_on: bool,
        lift_scale: f32,
        sung_col: Color,
        up_col: Color,
    ) {
        let Some(shaped) = shaped else {
            r.draw_text_layout_subpixel(layout, origin_x, origin_y, sung_col);
            return;
        };
        if bindings.len() != shaped.runs.len() {
            r.draw_text_layout_subpixel(layout, origin_x, origin_y, sung_col);
            return;
        }

        #[derive(Clone, Copy)]
        struct UnitDrawEval {
            prog: f32,
            lift_y: f32,
            max_scale_delta: f32,
            is_cjk: bool,
            word_dur: f64,
            latin_char_float_enabled: bool,
            emph_float_enabled: bool,
            single_char_float_active: bool,
            eff_lift_y: f32,
            single_char_scale: f32,
            use_cjk_wave: bool,
        }

        let mut evals: Vec<Option<UnitDrawEval>> = Vec::with_capacity(char_units.len());
        for (c_idx, cu) in char_units.iter().enumerate() {
            if cu.utf16_len == 0 || unit_cells.get(c_idx).is_none_or(Vec::is_empty) {
                evals.push(None);
                continue;
            }
            let lift_y = lifts
                .get(c_idx)
                .map(|sp| if reduce_motion { 0.0 } else { sp.value })
                .unwrap_or(0.0);
            let prog = cu.sweep_progress(t_headstart);
            let plan = eval_lyric_unit_visual_plan_with_fx(
                cu,
                auto_emphasis,
                tagged_fx,
                auto_fx,
                non_emph_fx,
                latin_float_on,
                reduce_motion,
            );
            let max_scale_delta = if allow_emphasis {
                (plan.peak_scale - 1.0).max(0.0)
            } else {
                0.0
            };
            let is_cjk = is_cjk_ideographic_unit(&cu.ch_str);
            let word_dur = cu.effective_word_dur_sec();
            let single_char_latin_float = !is_cjk && !by_word && plan.latin_char_float_enabled;
            let single_char_word_prog = if single_char_latin_float {
                cu.parent_word_sweep_progress(t_headstart)
            } else {
                0.0
            };
            let single_char_float_active = single_char_latin_float
                && single_char_word_prog > 0.002
                && single_char_word_prog < 0.996;
            let eff_lift_y = if single_char_float_active {
                eval_latin_char_float_offset_with_scale(
                    cu.word_local_u(),
                    single_char_word_prog,
                    lift_y,
                    word_dur,
                    is_rtl,
                    plan.emph_float_enabled,
                    lift_scale,
                )
            } else {
                lift_y
            };
            let single_char_scale = if single_char_float_active && max_scale_delta > 0.0001 {
                1.0 + eval_frontier_scale_delta(
                    cu.word_local_u(),
                    single_char_word_prog,
                    max_scale_delta,
                    is_rtl,
                )
            } else {
                1.0
            };
            let cjk_char_dur = (cu.end_sec - cu.start_sec).max(0.0);
            let use_cjk_wave = is_cjk
                && frontier_wave
                && !reduce_motion
                && cjk_char_dur >= 0.16
                && unit_cells[c_idx].len() == 1;
            evals.push(Some(UnitDrawEval {
                prog,
                lift_y,
                max_scale_delta,
                is_cjk,
                word_dur,
                latin_char_float_enabled: plan.latin_char_float_enabled,
                emph_float_enabled: plan.emph_float_enabled,
                single_char_float_active,
                eff_lift_y,
                single_char_scale,
                use_cjk_wave,
            }));
        }

        #[derive(Clone, Copy)]
        enum DrawBrush {
            Solid(bool),
            Sweep {
                unit_idx: u32,
                cell_idx: u16,
                sweep_rc: RectF,
                prog: f32,
                feather: f32,
            },
        }
        impl DrawBrush {
            #[inline]
            fn same_as(self, other: Self) -> bool {
                match (self, other) {
                    (Self::Solid(a), Self::Solid(b)) => a == b,
                    (
                        Self::Sweep {
                            unit_idx: ua,
                            cell_idx: ca,
                            ..
                        },
                        Self::Sweep {
                            unit_idx: ub,
                            cell_idx: cb,
                            ..
                        },
                    ) => ua == ub && ca == cb,
                    _ => false,
                }
            }
        }
        struct SpanBatch {
            run_idx: usize,
            glyph_range: std::ops::Range<usize>,
            lift: f32,
            scale: f32,
            shear: f32,
            scx: f32,
            scy: f32,
            brush: DrawBrush,
        }
        let flush_batch = |r: &D2DRenderer, batch: &mut Option<SpanBatch>| {
            if let Some(b) = batch.take() {
                let run = &shaped.runs[b.run_idx];
                r.set_transform(&Matrix3x2 {
                    M11: combined_scale * b.scale,
                    M12: combined_scale * b.shear,
                    M21: 0.0,
                    M22: combined_scale * b.scale,
                    M31: pivot_x * (1.0 - combined_scale)
                        + b.scx * (1.0 - b.scale) * combined_scale,
                    M32: pivot_y * (1.0 - combined_scale)
                        + (b.scy * (1.0 - b.scale) + b.lift - b.scx * b.shear) * combined_scale,
                });
                match b.brush {
                    DrawBrush::Solid(is_sung) => {
                        r.draw_glyph_span_solid(
                            run,
                            b.glyph_range,
                            origin_x,
                            origin_y,
                            if is_sung { sung_col } else { up_col },
                        );
                    }
                    DrawBrush::Sweep {
                        sweep_rc,
                        prog,
                        feather,
                        ..
                    } => {
                        r.draw_glyph_span_feathered_sweep(
                            run,
                            b.glyph_range,
                            origin_x,
                            origin_y,
                            sweep_rc,
                            prog,
                            feather,
                            is_rtl,
                            sung_col,
                            up_col,
                        );
                    }
                }
            }
        };

        let mut batch: Option<SpanBatch> = None;

        for (ri, run) in shaped.runs.iter().enumerate() {
            let run_bindings = &bindings[ri];
            let run_rtl = run.is_rtl();
            let overhang = run.overhang_margin();
            for (ci, cl) in run.clusters.iter().enumerate() {
                let Some(&bind) = run_bindings.get(ci) else {
                    flush_batch(r, &mut batch);
                    continue;
                };
                let u_idx = bind.unit_idx as usize;
                let Some(ev) = evals.get(u_idx).and_then(|e| *e) else {
                    flush_batch(r, &mut batch);
                    continue;
                };
                let cells = &unit_cells[u_idx];
                let cell_idx = (bind.cell_idx as usize).min(cells.len() - 1);
                let cell = cells[cell_idx];
                let gr = RectF::new(
                    cell.raw_rect.x + origin_x,
                    cell.raw_rect.y + origin_y,
                    cell.raw_rect.w.max(1.0),
                    cell.raw_rect.h.max(1.0),
                );
                let sweep_rc = RectF::new(gr.x, cell.clip_rect.y + origin_y, gr.w, cell.clip_rect.h);
                let feather = (gr.w * 0.48).clamp(6.0, 34.0);
                let scale_enabled = ev.max_scale_delta > 0.0001;
                let (cx0, cx1) = run.cluster_x_bounds(cl);
                let wl = origin_x + cx0;
                let wr = origin_x + cx1;

                // Keep an entire RTL cursive word on one shared brush + transform even in
                // `by_word == false` mode so adjacent letters coalesce into ONE `draw_glyph_span`
                // and semi-transparent cursive joins never double-blend into a 1px seam.
                let (g_lift, g_scale, g_shear, scx, scy, brush) =
                    if run_rtl && !by_word && !bind.is_whitespace {
                        let shared_lift = Self::shared_rtl_word_lift(
                            lifts,
                            bind.rtl_word_start,
                            bind.rtl_word_end,
                            reduce_motion,
                        );
                        let wrc = Self::rtl_word_rect(
                            unit_cells,
                            bind.rtl_word_start,
                            bind.rtl_word_end,
                            origin_x,
                            origin_y,
                        )
                        .unwrap_or(gr);
                        let w_prog = Self::rtl_word_sweep_progress(
                            char_units,
                            bind.rtl_word_start,
                            bind.rtl_word_end,
                            t_headstart,
                        );
                        let w_scale = if scale_enabled && w_prog > 0.002 && w_prog < 0.996 {
                            1.0 + eval_frontier_scale_delta(0.5, w_prog, ev.max_scale_delta, true)
                        } else {
                            1.0
                        };
                        let w_br = if w_prog <= 0.002 {
                            DrawBrush::Solid(false)
                        } else if w_prog >= 0.996 {
                            DrawBrush::Solid(true)
                        } else {
                            DrawBrush::Sweep {
                                unit_idx: bind.rtl_word_start,
                                cell_idx: 0,
                                sweep_rc: RectF::new(
                                    wrc.x,
                                    sweep_rc.y,
                                    wrc.w,
                                    sweep_rc.h,
                                ),
                                prog: w_prog,
                                feather: (wrc.w * 0.48).clamp(6.0, 34.0),
                            }
                        };
                        (shared_lift, w_scale, 0.0, wrc.center_x(), wrc.center_y(), w_br)
                    } else if ev.prog <= 0.002 || ev.prog >= 0.996 {
                        let is_sung = ev.prog >= 0.996;
                        if run_rtl {
                            (ev.lift_y, 1.0, 0.0, gr.center_x(), gr.center_y(), DrawBrush::Solid(is_sung))
                        } else {
                            (
                                ev.eff_lift_y,
                                ev.single_char_scale,
                                0.0,
                                gr.center_x(),
                                gr.center_y(),
                                DrawBrush::Solid(is_sung),
                            )
                        }
                    } else if by_word
                        && !ev.is_cjk
                        && !run_rtl
                        && cells.len() == 1
                        && ev.latin_char_float_enabled
                        && bind.non_ws_count > 1
                    {
                        let (g_lift, g_scale) = if bind.is_whitespace {
                            (ev.lift_y, 1.0)
                        } else {
                            let gl = eval_latin_char_float_offset_with_scale(
                                bind.local_u,
                                ev.prog,
                                ev.lift_y,
                                ev.word_dur,
                                is_rtl,
                                ev.emph_float_enabled,
                                lift_scale,
                            );
                            let gs = if scale_enabled {
                                1.0 + eval_frontier_scale_delta(
                                    bind.local_u,
                                    ev.prog,
                                    ev.max_scale_delta,
                                    is_rtl,
                                )
                            } else {
                                1.0
                            };
                            (gl, gs)
                        };
                        let eff_feather = feather.min(sweep_rc.w * 0.85).max(8.0);
                        let total_travel = sweep_rc.w + eff_feather;
                        let edge_center = if is_rtl {
                            (sweep_rc.x + sweep_rc.w + eff_feather * 0.5) - ev.prog * total_travel
                        } else {
                            sweep_rc.x - eff_feather * 0.5 + ev.prog * total_travel
                        };
                        let sweep_lo = edge_center - eff_feather * 0.5;
                        let sweep_hi = edge_center + eff_feather * 0.5;
                        let is_fully_sung = if is_rtl {
                            wl >= sweep_hi + overhang
                        } else {
                            wr <= sweep_lo - overhang
                        };
                        let is_fully_up = if is_rtl {
                            wr <= sweep_lo - overhang
                        } else {
                            wl >= sweep_hi + overhang
                        };
                        let br = if is_fully_sung {
                            DrawBrush::Solid(true)
                        } else if is_fully_up {
                            DrawBrush::Solid(false)
                        } else {
                            DrawBrush::Sweep {
                                unit_idx: bind.unit_idx,
                                cell_idx: cell_idx as u16,
                                sweep_rc,
                                prog: ev.prog,
                                feather,
                            }
                        };
                        (g_lift, g_scale, 0.0, 0.5 * (wl + wr), gr.center_y(), br)
                    } else if ev.use_cjk_wave {
                        let (c_lift, c_shear) =
                            eval_restrained_cjk_wave_motion(ev.eff_lift_y, gr.w, ev.prog, is_rtl, true);
                        let s_scale = if scale_enabled {
                            1.0 + eval_frontier_scale_delta(0.5, ev.prog, ev.max_scale_delta, is_rtl)
                        } else {
                            1.0
                        };
                        (
                            c_lift,
                            s_scale,
                            c_shear,
                            gr.center_x(),
                            gr.center_y(),
                            DrawBrush::Sweep {
                                unit_idx: bind.unit_idx,
                                cell_idx: cell_idx as u16,
                                sweep_rc,
                                prog: ev.prog,
                                feather,
                            },
                        )
                    } else {
                        let sub_prog = Self::unit_cell_sub_prog(cells, cell_idx, ev.prog);
                        let (c_lift, unit_scale, px, py) = {
                            let us = if ev.single_char_float_active && !run_rtl {
                                ev.single_char_scale
                            } else if scale_enabled && cells.len() == 1 {
                                1.0 + eval_frontier_scale_delta(
                                    0.5,
                                    sub_prog,
                                    ev.max_scale_delta,
                                    is_rtl,
                                )
                            } else {
                                1.0
                            };
                            let bl = if run_rtl { ev.lift_y } else { ev.eff_lift_y };
                            (bl, us, gr.center_x(), gr.center_y())
                        };
                        let br = if sub_prog <= 0.001 {
                            DrawBrush::Solid(false)
                        } else if sub_prog >= 0.999 {
                            DrawBrush::Solid(true)
                        } else {
                            DrawBrush::Sweep {
                                unit_idx: bind.unit_idx,
                                cell_idx: cell_idx as u16,
                                sweep_rc,
                                prog: sub_prog,
                                feather,
                            }
                        };
                        (c_lift, unit_scale, 0.0, px, py, br)
                    };

                if !cl.is_color_glyph {
                    let is_unit_xform = (g_scale - 1.0).abs() < 0.002 && g_shear.abs() < 0.0005;
                    let (b_scale, b_shear, b_scx, b_scy) = if is_unit_xform {
                        (1.0, 0.0, 0.0, 0.0)
                    } else {
                        (g_scale, g_shear, scx, scy)
                    };
                    if let Some(cur) = batch.as_mut() {
                        if cur.run_idx == ri
                            && cur.glyph_range.end == cl.glyph_range.start
                            && (g_lift - cur.lift).abs() < 0.04
                            && (b_scale - cur.scale).abs() < 0.0005
                            && (b_shear - cur.shear).abs() < 0.0005
                            && (b_scx - cur.scx).abs() < 0.05
                            && (b_scy - cur.scy).abs() < 0.05
                            && cur.brush.same_as(brush)
                        {
                            cur.glyph_range.end = cl.glyph_range.end;
                            continue;
                        }
                    }
                    flush_batch(r, &mut batch);
                    batch = Some(SpanBatch {
                        run_idx: ri,
                        glyph_range: cl.glyph_range.clone(),
                        lift: g_lift,
                        scale: b_scale,
                        shear: b_shear,
                        scx: b_scx,
                        scy: b_scy,
                        brush,
                    });
                    continue;
                }

                flush_batch(r, &mut batch);
                r.set_transform(&Matrix3x2 {
                    M11: combined_scale * g_scale,
                    M12: combined_scale * g_shear,
                    M21: 0.0,
                    M22: combined_scale * g_scale,
                    M31: pivot_x * (1.0 - combined_scale)
                        + scx * (1.0 - g_scale) * combined_scale,
                    M32: pivot_y * (1.0 - combined_scale)
                        + (scy * (1.0 - g_scale) + g_lift - scx * g_shear) * combined_scale,
                });
                if cl.is_color_glyph {
                    let col = match brush {
                        DrawBrush::Solid(is_sung) => {
                            if is_sung {
                                sung_col
                            } else {
                                up_col
                            }
                        }
                        DrawBrush::Sweep { prog, .. } => {
                            if prog >= 0.5 {
                                sung_col
                            } else {
                                up_col
                            }
                        }
                    };
                    r.draw_color_glyph_cluster_solid(layout, run, cl, origin_x, origin_y, col);
                } else {
                    match brush {
                        DrawBrush::Solid(is_sung) => {
                            r.draw_glyph_span_solid(
                                run,
                                cl.glyph_range.clone(),
                                origin_x,
                                origin_y,
                                if is_sung { sung_col } else { up_col },
                            );
                        }
                        DrawBrush::Sweep {
                            sweep_rc,
                            prog,
                            feather,
                            ..
                        } => {
                            r.draw_glyph_span_feathered_sweep(
                                run,
                                cl.glyph_range.clone(),
                                origin_x,
                                origin_y,
                                sweep_rc,
                                prog,
                                feather,
                                is_rtl,
                                sung_col,
                                up_col,
                            );
                        }
                    }
                }
            }
        }
        flush_batch(r, &mut batch);
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_queue_column(
        &mut self,
        r: &mut D2DRenderer,
        right_col: RectF,
        smtc: &SmtcState,
        hovered_pt: (f32, f32),
        mouse_down: bool,
        ctrl_scale: f32,
        col_alpha: f32,
    ) {
        let left_pad = if self.center_axis { 0.0 } else { 14.0 };
        let col_x = right_col.x + left_pad;
        let col_w = (right_col.w - left_pad - 12.0).max(200.0);

        // Header: "待播清单" + track count
        let header_h = 46.0;
        let title_sz = (21.0 * ctrl_scale.clamp(0.95, 1.24)).clamp(19.0, 26.0);
        r.draw_text(
            "待播清单",
            RectF::new(col_x + 4.0, right_col.y + 4.0, col_w - 110.0, 32.0),
            title_sz,
            700,
            Color::rgba(255, 255, 255, 0.96 * col_alpha),
            TextAlign::Left,
            true,
            false,
        );
        let count_lbl = format!("{} 首曲目", self.queue_tracks.len());
        r.draw_text(
            &count_lbl,
            RectF::new(col_x + col_w - 112.0, right_col.y + 8.0, 108.0, 26.0),
            12.8,
            500,
            Color::rgba(255, 255, 255, 0.52 * col_alpha),
            TextAlign::Right,
            true,
            false,
        );
        r.fill_rect(
            RectF::new(col_x + 2.0, right_col.y + header_h - 4.0, col_w - 4.0, 1.0),
            Color::rgba(255, 255, 255, 0.11 * col_alpha),
        );

        let list_rect = RectF::new(
            col_x,
            right_col.y + header_h + 4.0,
            col_w,
            (right_col.h - header_h - 14.0).max(120.0),
        );

        if self.queue_tracks.is_empty() {
            self.queue_max_scroll_y = 0.0;
            self.queue_scroll_y = 0.0;
            self.queue_scroll_target_y = 0.0;
            self.queue_scroll_vel_y = 0.0;
            let ic_sz = 34.0;
            r.draw_icon(
                SfIcon::QueueList,
                RectF::new(
                    list_rect.center_x() - ic_sz * 0.5,
                    list_rect.center_y() - 42.0,
                    ic_sz,
                    ic_sz,
                ),
                Color::rgba(255, 255, 255, 0.30 * col_alpha),
            );
            r.draw_text(
                "当前待播清单为空",
                RectF::new(list_rect.x, list_rect.center_y() + 2.0, list_rect.w, 26.0),
                15.0,
                600,
                Color::rgba(255, 255, 255, 0.56 * col_alpha),
                TextAlign::Center,
                true,
                false,
            );
            return;
        }

        // Resolve active track index with O(1) memoization across frames (zero O(Q) scan at 144 Hz!)
        let q_len = self.queue_tracks.len();
        let q_ptr = self.queue_tracks.as_ptr() as usize;
        let smtc_aid = smtc.adam_id.as_deref().unwrap_or("");
        let smtc_t = smtc.title.trim();
        let smtc_a = smtc.artist.trim();
        let active_key_matches = self.cached_queue_active_key.0 == self.queue_tracks_rev
            && self.cached_queue_active_key.1 == q_len
            && self.cached_queue_active_key.2 == q_ptr
            && self.cached_queue_active_key.3 == smtc_aid
            && self.cached_queue_active_key.4 == smtc_t
            && self.cached_queue_active_key.5 == smtc_a;
        let active_idx = if active_key_matches {
            self.cached_queue_active_idx
        } else {
            let resolved = if !smtc_aid.is_empty() {
                self.queue_tracks
                    .iter()
                    .position(|t| t.effective_adam_id_str() == smtc_aid || t.id == smtc_aid)
            } else {
                None
            }
            .or_else(|| {
                if smtc_t.is_empty() {
                    None
                } else {
                    self.queue_tracks.iter().position(|t| {
                        t.name.trim().eq_ignore_ascii_case(smtc_t)
                            && (smtc_a.is_empty()
                                || t.artist_name.trim().eq_ignore_ascii_case(smtc_a))
                    })
                }
            });
            self.cached_queue_active_key = (
                self.queue_tracks_rev,
                q_len,
                q_ptr,
                smtc_aid.to_string(),
                smtc_t.to_string(),
                smtc_a.to_string(),
            );
            self.cached_queue_active_idx = resolved;
            resolved
        };

        let row_h = 56.0f32;
        let row_stride = Self::QUEUE_ROW_STRIDE;
        let total_h = (self.queue_tracks.len() as f32) * row_stride;
        self.queue_max_scroll_y = (total_h - list_rect.h).max(0.0);
        if !self.was_showing_queue {
            self.last_queue_prefetch_sig = None;
            if self.queue_scroll_y <= 0.5 && self.queue_scroll_target_y <= 0.5 {
                if let Some(ai) = active_idx {
                    let init_y = ((ai as f32) * row_stride - list_rect.h * 0.25)
                        .clamp(0.0, self.queue_max_scroll_y);
                    self.queue_scroll_y = init_y;
                    self.queue_scroll_target_y = init_y;
                    self.queue_scroll_vel_y = 0.0;
                }
            }
        }
        self.queue_scroll_y = self.queue_scroll_y.clamp(0.0, self.queue_max_scroll_y);
        self.queue_scroll_target_y = self
            .queue_scroll_target_y
            .clamp(0.0, self.queue_max_scroll_y);

        let sb_reserve = if self.queue_max_scroll_y > 1.0 { 14.0 } else { 2.0 };
        let row_w = (list_rect.w - sb_reserve).max(160.0);
        let thumb_sz = 42.0f32;
        let thumb_r = 7.0f32;
        let dur_w = 54.0f32;

        // O(1) arithmetic viewport slice — renders ONLY visible rows without scanning offscreen tracks!
        let (vis_start, vis_end) = Self::compute_queue_visible_range(
            self.queue_tracks.len(),
            self.queue_scroll_y,
            list_rect.h,
        );
        r.push_clip(list_rect);
        for idx in vis_start..vis_end {
            let tr = &self.queue_tracks[idx];
            let y = list_rect.y + (idx as f32) * row_stride - self.queue_scroll_y;
            if y + row_h < list_rect.y - 4.0 || y > list_rect.bottom() + 4.0 {
                continue;
            }
            let row = RectF::new(list_rect.x, y, row_w, row_h);
            let clip_y0 = row.y.max(list_rect.y);
            let clip_y1 = row.bottom().min(list_rect.bottom());
            let hit_r = RectF::new(row.x, clip_y0, row.w, (clip_y1 - clip_y0).max(0.0));
            let is_cur = active_idx == Some(idx);
            let is_hov = hit_r.h > 1.0 && hit_r.contains(hovered_pt.0, hovered_pt.1);

            if is_cur {
                let bg_a = if is_hov { 0.20 } else { 0.15 };
                r.fill_rounded_rect(row, 12.0, Color::rgba(255, 255, 255, bg_a * col_alpha));
                r.stroke_rounded_rect(
                    row,
                    12.0,
                    Color::rgba(255, 255, 255, 0.14 * col_alpha),
                    1.0,
                );
            } else if is_hov {
                let hov_a = if mouse_down { 0.15 } else { 0.095 };
                r.fill_rounded_rect(row, 12.0, Color::rgba(255, 255, 255, hov_a * col_alpha));
            }

            // Album thumbnail (42x42 rounded)
            let thumb_rect = RectF::new(
                row.x + 8.0,
                row.center_y() - thumb_sz * 0.5,
                thumb_sz,
                thumb_sz,
            );
            let drew_thumb = tr
                .artwork_url
                .as_deref()
                .filter(|u| !u.is_empty())
                .map(|u| r.draw_rounded_artwork(u, false, thumb_rect, thumb_r, col_alpha))
                .unwrap_or(false);
            if !drew_thumb {
                r.fill_rounded_rect(
                    thumb_rect,
                    thumb_r,
                    Color::rgba(255, 255, 255, 0.10 * col_alpha),
                );
                r.draw_icon(
                    SfIcon::MusicNote,
                    thumb_rect.inset(11.0, 11.0),
                    Color::rgba(255, 255, 255, 0.42 * col_alpha),
                );
            }
            if is_cur {
                r.fill_rounded_rect(
                    thumb_rect,
                    thumb_r,
                    Color::rgba(0, 0, 0, 0.44 * col_alpha),
                );
                r.draw_icon(
                    SfIcon::Visualizer,
                    thumb_rect.inset(11.0, 11.0),
                    Color::rgba(255, 255, 255, 0.96 * col_alpha),
                );
            }
            r.stroke_rounded_rect(
                thumb_rect,
                thumb_r,
                Color::rgba(255, 255, 255, 0.12 * col_alpha),
                1.0,
            );

            // Track duration (tabular mono digits, right-aligned)
            let dur_x = row.right() - dur_w - 10.0;
            if tr.duration_sec > 0.5 {
                let dur_col = if is_cur {
                    Color::rgba(255, 255, 255, 0.88 * col_alpha)
                } else {
                    Color::rgba(255, 255, 255, 0.48 * col_alpha)
                };
                r.draw_mono_text(
                    &format_mmss(tr.duration_sec),
                    RectF::new(dur_x, row.y, dur_w, row.h),
                    12.2,
                    500,
                    dur_col,
                    TextAlign::Right,
                    true,
                );
            }

            // Track title + artist
            let text_x = thumb_rect.right() + 12.0;
            let text_w = (dur_x - text_x - 8.0).max(64.0);
            let title_col = if is_cur {
                Color::rgba(255, 255, 255, 1.0 * col_alpha)
            } else {
                Color::rgba(255, 255, 255, 0.92 * col_alpha)
            };
            let artist_col = if is_cur {
                Color::rgba(255, 255, 255, 0.78 * col_alpha)
            } else {
                Color::rgba(255, 255, 255, 0.56 * col_alpha)
            };
            r.draw_text(
                &tr.name,
                RectF::new(text_x, row.y + 8.0, text_w, 21.0),
                14.2,
                if is_cur { 700 } else { 600 },
                title_col,
                TextAlign::Left,
                true,
                false,
            );
            let sub = if tr.artist_name.is_empty() {
                tr.album_name.as_str()
            } else {
                tr.artist_name.as_str()
            };
            r.draw_text(
                sub,
                RectF::new(text_x, row.y + 30.0, text_w, 18.0),
                12.4,
                400,
                artist_col,
                TextAlign::Left,
                true,
                false,
            );

            if self.show_queue && hit_r.h > 2.0 && col_alpha > 0.25 {
                self.hit_zones.push(LyricsHitZone {
                    rect: hit_r,
                    action: LyricsHitAction::JumpLyricsQueueIndex(idx),
                    line_idx: None,
                });
            }
        }
        r.pop_clip();

        // Translucent scrollbar on right edge
        if self.queue_max_scroll_y > 1.0 {
            let track_h = (list_rect.h - 8.0).max(24.0);
            let thumb_h = ((list_rect.h / total_h.max(1.0)) * track_h).clamp(28.0, track_h);
            let frac = (self.queue_scroll_y / self.queue_max_scroll_y).clamp(0.0, 1.0);
            let thumb_y = list_rect.y + 4.0 + frac * (track_h - thumb_h);
            let sb_x = list_rect.right() - 5.0;
            r.fill_rounded_rect(
                RectF::new(sb_x, list_rect.y + 4.0, 3.8, track_h),
                2.0,
                Color::rgba(255, 255, 255, 0.08 * col_alpha),
            );
            r.fill_rounded_rect(
                RectF::new(sb_x, thumb_y, 3.8, thumb_h),
                2.0,
                Color::rgba(255, 255, 255, 0.36 * col_alpha),
            );
        }
    }

    fn draw_bottom_right_glass_controls(
        &mut self,
        r: &mut D2DRenderer,
        win_rect: RectF,
        hovered_pt: (f32, f32),
        mouse_down: bool,
        glass_off: bool,
        corner_alpha: f32,
    ) {
        let _ = glass_off;
        let pill = lyrics_br_pill_rect(win_rect);
        let btn_w = BR_PILL_BTN_SZ;
        let btn_h = BR_PILL_BTN_SZ;
        let inner_gap = BR_PILL_GAP;
        let pad_h = BR_PILL_PAD_H;
        let pad_v = BR_PILL_PAD_V;
        let translate_btn = RectF::new(pill.x + pad_h, pill.y + pad_v, btn_w, btn_h);
        self.last_draw_translate_btn_rect = translate_btn;

        // Clean flat 4-icon cluster matching narrow mode (no glass capsule border or fill):
        // 1. 翻译/发音浮窗 (Translate), 2. 歌词显示开关 (LyricsBubble), 3. 播放列表 (QueueList), 4. 评论 (Comment)
        let items: [(SfIcon, bool, LyricsHitAction); BR_PILL_BTN_COUNT] = [
            (
                SfIcon::Translate,
                self.effective_show_translation() || self.show_romaji,
                LyricsHitAction::OpenTranslationMenu(translate_btn),
            ),
            (
                SfIcon::LyricsBubble,
                self.show_lyrics && !self.show_queue,
                LyricsHitAction::ToggleLyricsVisible,
            ),
            (
                SfIcon::QueueList,
                self.show_queue,
                LyricsHitAction::ToggleLyricsQueue,
            ),
            (SfIcon::Comment, false, LyricsHitAction::OpenComments),
        ];

        let pushed_br = if corner_alpha < 0.995 {
            r.push_opacity_layer(pill.inset(-16.0, -16.0), corner_alpha)
        } else {
            false
        };

        let mut x = pill.x + pad_h;
        for (icon, active, act) in items {
            let br = RectF::new(x, pill.y + pad_v, btn_w, btn_h);
            let is_hov = br.contains(hovered_pt.0, hovered_pt.1);
            let scale = if is_hov && mouse_down {
                0.94
            } else if is_hov {
                1.06
            } else {
                1.0
            };

            if active || is_hov {
                let fill_a = if is_hov && mouse_down {
                    0.32
                } else if active {
                    0.21
                } else {
                    0.12
                };
                r.fill_rounded_rect(br, btn_h * 0.5, Color::rgba(255, 255, 255, fill_a));
            }

            let ic_sz = 16.5 * scale;
            let ic_rect = RectF::new(
                br.center_x() - ic_sz * 0.5,
                br.center_y() - ic_sz * 0.5,
                ic_sz,
                ic_sz,
            );
            let ic_col = if active {
                Color::rgb(255, 255, 255)
            } else if is_hov {
                Color::rgba(255, 255, 255, 0.92)
            } else {
                Color::rgba(255, 255, 255, 0.56)
            };
            r.draw_icon(icon, ic_rect, ic_col);

            if corner_alpha > 0.20 {
                self.hit_zones.push(LyricsHitZone {
                    rect: br,
                    action: act,
                    line_idx: None,
                });
            }
            x += btn_w + inner_gap;
        }
        if pushed_br {
            r.pop_layer();
        }
    }

    /// Renders the 3-dot breathing wave loading indicator aligned with the focal lyric area.
    /// Respects `reduce_motion` (renders 3 gentle steady static dots with zero wave bounce).
    fn draw_loading_dots(
        &self,
        r: &D2DRenderer,
        col_rect: RectF,
        ctrl_scale: f32,
        exit_env: f32,
        col_alpha: f32,
        reduce_motion: bool,
    ) {
        if exit_env <= 0.005 || col_alpha <= 0.01 {
            return;
        }
        let scale = ctrl_scale.clamp(0.90, 1.25);
        let dots = eval_loading_dots_state(self.loading_dots_phase, exit_env, reduce_motion);
        let base_x = col_rect.x + if self.center_axis { 10.0 } else { 26.0 };
        let focal_y = col_rect.y + (col_rect.h * 0.24).clamp(68.0, 380.0) + 22.0;
        let spacing = 22.0 * scale;
        for (d, &(dy, rad, alpha)) in dots.iter().enumerate() {
            let eff_a = (alpha * col_alpha).clamp(0.0, 1.0);
            if eff_a <= 0.004 || rad <= 0.2 {
                continue;
            }
            r.fill_circle(
                base_x + (d as f32) * spacing,
                focal_y + dy * scale,
                rad * scale,
                Color::rgba(255, 255, 255, eff_a),
            );
        }
    }

    /// Renders the permanently auto-hiding iPadOS-style bottom-center white home-indicator pill
    /// and registers its `CloseLyrics` hit zone ONLY when `bottom_pill_alpha > 0.15`.
    fn draw_bottom_home_indicator_pill(
        &mut self,
        r: &D2DRenderer,
        win_rect: RectF,
        hovered_pt: (f32, f32),
        mouse_down: bool,
        reduce_motion: bool,
        sheet_alpha: f32,
    ) {
        let vis_alpha = (self.bottom_pill_alpha * sheet_alpha).clamp(0.0, 1.0);
        if vis_alpha > 0.01 {
            let base = bottom_pill_visual_rect(win_rect);
            let hover_box = base.inset(-16.0, -14.0);
            let is_hov = self.bottom_pill_hotzone.contains(hovered_pt.0, hovered_pt.1)
                && hover_box.contains(hovered_pt.0, hovered_pt.1);
            let (w_delta, fill_base_a) = if is_hov && mouse_down {
                (if reduce_motion { 0.0 } else { -2.0 }, 0.96)
            } else if is_hov {
                (if reduce_motion { 0.0 } else { 6.0 }, 0.88)
            } else {
                (0.0, 0.62)
            };
            let pw = (base.w + w_delta).max(40.0);
            let ph = base.h;
            let pill = RectF::new(
                base.center_x() - pw * 0.5,
                base.center_y() - ph * 0.5,
                pw,
                ph,
            );
            let rad = ph * 0.5;
            // Airy dark ambient shadow + subtle rim for legibility over bright album artwork
            r.fill_rounded_rect(
                RectF::new(pill.x - 1.0, pill.y + 0.5, pill.w + 2.0, pill.h + 1.5),
                rad + 0.75,
                Color::rgba(0, 0, 0, 0.14 * vis_alpha),
            );
            r.stroke_rounded_rect(
                pill.inset(-0.5, -0.5),
                rad + 0.5,
                Color::rgba(0, 0, 0, 0.10 * vis_alpha),
                0.75,
            );
            r.fill_rounded_rect(
                pill,
                rad,
                Color::rgba(255, 255, 255, fill_base_a * vis_alpha),
            );
        }

        if let Some(click_r) =
            bottom_pill_click_rect(win_rect, self.bottom_pill_hotzone, self.bottom_pill_alpha)
        {
            self.hit_zones.push(LyricsHitZone {
                rect: click_r,
                action: LyricsHitAction::CloseLyrics,
                line_idx: None,
            });
        }
    }
}

#[path = "compact_lyrics.rs"]
mod portrait;
pub(crate) use portrait::compact_lyrics_column;
pub use portrait::{resolve_audio_quality_badge, ResolvedAudioQualityBadge};

fn format_mmss(sec: f64) -> String {
    let s = sec.max(0.0).floor() as u64;
    format!("{}:{:02}", s / 60, s % 60)
}

#[cfg(test)]
mod bg_lyrics_render_blur_tests {
    use super::*;
    use crate::lyrics::parse_ttml_lyrics;

    #[test]
    fn eval_lyric_line_render_blur_keeps_active_bg_crisp_and_blurs_after_bg_ends() {
        let ttml = r#"<?xml version="1.0" encoding="UTF-8"?>
        <tt xmlns="http://www.w3.org/ns/ttml" xmlns:ttm="http://www.w3.org/ns/ttml#metadata">
          <body>
            <div>
              <p begin="00:10.000" end="00:13.000">
                <span begin="00:10.000" end="00:13.000">Main phrase</span>
                <span ttm:role="x-bg">
                  <span begin="00:12.500" end="00:16.000">(still singing bg)</span>
                </span>
              </p>
              <p begin="00:13.500" end="00:17.000">
                <span begin="00:13.500" end="00:17.000">Next main line</span>
              </p>
            </div>
          </body>
        </tt>"#;
        let parsed = parse_ttml_lyrics(ttml, "Apple Music TTML").expect("parse ttml");
        let mut anim = LyricsAnimator::default();
        anim.bind_lyrics("test:render_bg_blur", &parsed);

        let mut t = 10.5;
        while t <= 14.501 {
            anim.step(&parsed, t, 760.0, 1.0 / 60.0);
            t += 1.0 / 60.0;
        }
        let l0 = &parsed.lines[0];
        let st0 = &anim.line_states[0];
        let t_sweep_145 = 14.5 + LyricsAnimator::SWEEP_HEADSTART_SEC;
        let (use_vec_145, sigma_145) = eval_lyric_line_render_blur(
            l0.has_word_sync,
            !l0.bg_syllables.is_empty(),
            st0.active_blend.target > 0.5,
            l0.is_bg_active_at(t_sweep_145),
            st0.active_blend.value,
            st0.blur_spring.value,
            false,
            false,
            false,
        );
        assert!(
            use_vec_145 && sigma_145 == 0.0,
            "at t=14.5s (main ended, bg active), line 0 must stay on crisp vector layer with blur=0.0 (got use_vec={use_vec_145}, sigma={sigma_145})"
        );

        // Even if `is_line_selected` were momentarily false while `is_bg_active` is true, render blur must stay 0.0
        let (use_vec_guard, sigma_guard) =
            eval_lyric_line_render_blur(true, true, false, true, 0.2, 2.5, false, false, false);
        assert!(use_vec_guard && sigma_guard == 0.0);

        // Advance to t=16.5s (0.5s after bg vocal finishes at 16.0s): must hand off to normal past-line blur!
        while t <= 16.501 {
            anim.step(&parsed, t, 760.0, 1.0 / 60.0);
            t += 1.0 / 60.0;
        }
        let st0_after = &anim.line_states[0];
        let t_sweep_165 = 16.5 + LyricsAnimator::SWEEP_HEADSTART_SEC;
        let (use_vec_165, sigma_165) = eval_lyric_line_render_blur(
            l0.has_word_sync,
            !l0.bg_syllables.is_empty(),
            st0_after.active_blend.target > 0.5,
            l0.is_bg_active_at(t_sweep_165),
            st0_after.active_blend.value,
            st0_after.blur_spring.value,
            false,
            false,
            false,
        );
        assert!(
            !use_vec_165 && sigma_165 > 1.0,
            "at t=16.5s (after bg ended at 16.0s), line 0 must cleanly transition to cached past-line blur (got use_vec={use_vec_165}, sigma={sigma_165})"
        );

        // Click-to-seek margin helper stays 100% preserved
        assert!((lyrics_click_seek_margin_sec(0.010) - 0.025).abs() < 1e-9);
        assert!((lyrics_click_seek_margin_sec(0.120) - 0.060).abs() < 1e-9);
    }
}

#[cfg(test)]
mod lyrics_ux_polish_tests {
    use super::*;
    use crate::lyrics::parse_lrc_lyrics;

    fn sample_synced_lyrics() -> ParsedLyrics {
        parse_lrc_lyrics(
            "[00:02.00]First synced line\n[00:06.00]Second synced line\n[00:10.00]Third synced line\n",
            None,
            "Test LRC",
        )
        .expect("parse sample synced lyrics")
    }

    #[test]
    fn clip_lyric_hit_pill_blocks_top_bar_overlap_thin_slivers_and_low_edge_fade() {
        let win = RectF::new(0.0, 0.0, 1280.0, 800.0);
        // Even if raw right_col starts too high, `lyrics_column_clip_rect` enforces top-bar guard (`y >= 54.0`).
        let col_clip = lyrics_column_clip_rect(win, RectF::new(600.0, 20.0, 640.0, 720.0));
        assert!(
            col_clip.y >= Theme::TOP_BAR_Y + Theme::TOP_BAR_H + 6.0 - 1e-4,
            "lyrics column clip must stay strictly below top-bar controls (got y={})",
            col_clip.y
        );

        // A lyric line scrolled partway above `col_clip.y` into the top-right window controls strip
        let top_bleed_pill = RectF::new(616.0, 12.0, 560.0, 72.0); // bottom = 84.0, extends 42px above col_clip.y (54.0)
        let clipped = clip_lyric_hit_pill(top_bleed_pill, col_clip)
            .expect("partially visible line with 30px inside col_clip should clip cleanly");
        assert!((clipped.y - col_clip.y).abs() < 1e-4);
        assert!((clipped.bottom() - 84.0).abs() < 1e-4);
        assert!(
            !clipped.contains(1200.0, 31.0),
            "clipped lyric hit rect must never contain top-right window control center (y=31.0)"
        );

        // Entirely above top bar -> None
        let offscreen_top = RectF::new(616.0, 8.0, 560.0, 42.0);
        assert!(clip_lyric_hit_pill(offscreen_top, col_clip).is_none());

        // Too-thin vertical sliver (< 8.0 DIP) inside col_clip -> None
        let thin_sliver = RectF::new(616.0, col_clip.y - 40.0, 560.0, 46.5); // only 6.5px inside col_clip
        assert!(clip_lyric_hit_pill(thin_sliver, col_clip).is_none());

        // Heavily edge-faded lines (`edge_fade < 0.25`) must be suppressed even when inside `col_clip`
        let inner_pill = RectF::new(620.0, 200.0, 520.0, 64.0);
        assert!(effective_lyric_hit_rect(inner_pill, col_clip, 0.0).is_none());
        assert!(effective_lyric_hit_rect(inner_pill, col_clip, 0.249).is_none());
        let ok_pill = effective_lyric_hit_rect(inner_pill, col_clip, 0.25)
            .expect("edge_fade >= 0.25 must register");
        assert_eq!(ok_pill, inner_pill);

        // Top-bar controls pushed after lyric rows ALWAYS win reverse hit-testing in `hit_test_click`
        let mut view = LyricsViewState::default();
        let top_close_btn = RectF::new(1228.0, Theme::TOP_BAR_Y, Theme::TOP_BAR_H, Theme::TOP_BAR_H);
        let top_min_btn = RectF::new(1144.0, Theme::TOP_BAR_Y, Theme::TOP_BAR_H, Theme::TOP_BAR_H);
        view.hit_zones.push(LyricsHitZone {
            rect: RectF::new(600.0, 0.0, 680.0, 100.0), // hypothetical overlapping lyric zone
            action: LyricsHitAction::SeekToSec(42.0),
            line_idx: Some(0),
        });
        view.hit_zones.push(LyricsHitZone {
            rect: top_min_btn,
            action: LyricsHitAction::WinMinimize,
            line_idx: None,
        });
        view.hit_zones.push(LyricsHitZone {
            rect: top_close_btn,
            action: LyricsHitAction::WinClose,
            line_idx: None,
        });
        assert!(matches!(
            view.hit_test_click(top_close_btn.center_x(), top_close_btn.center_y()),
            Some(LyricsHitAction::WinClose)
        ));
        assert!(matches!(
            view.hit_test_click(top_min_btn.center_x(), top_min_btn.center_y()),
            Some(LyricsHitAction::WinMinimize)
        ));
    }

    #[test]
    fn loading_three_dots_and_match_success_blur_reveal_respect_reduce_motion_and_track_reset() {
        // 1. 3-dot breathing wave vs reduce_motion static dots
        let wave_a = eval_loading_dots_state(0.4, 1.0, false);
        let wave_b = eval_loading_dots_state(1.9, 1.0, false);
        assert!(
            (wave_a[0].0 - wave_b[0].0).abs() > 0.5,
            "normal loading dots should smoothly breathe/oscillate with phase"
        );
        assert!(
            (wave_a[0].1 - wave_a[1].1).abs() > 0.05 || (wave_a[0].2 - wave_a[1].2).abs() > 0.05,
            "3 dots should have phase-offset wave motion"
        );
        let static_a = eval_loading_dots_state(0.4, 1.0, true);
        let static_b = eval_loading_dots_state(2.5, 1.0, true);
        assert_eq!(static_a, static_b, "reduce_motion loading dots must stay steady and static");
        assert!(static_a.iter().all(|&(dy, rad, a)| dy == 0.0 && rad > 4.0 && a > 0.4));
        let exited = eval_loading_dots_state(0.5, 0.0, false);
        assert!(exited.iter().all(|&(_, rad, a)| rad == 0.0 && a == 0.0));

        // 2. Blur reveal curve + extra Gaussian blur convergence for active and surrounding lines
        let (e0, blur0, op0, dy0) = eval_lyrics_reveal_params(0.0, false);
        let (e_mid, blur_mid, op_mid, dy_mid) = eval_lyrics_reveal_params(0.5, false);
        let (e1, blur1, op1, dy1) = eval_lyrics_reveal_params(1.0, false);
        assert!((e0 - 0.0).abs() < 1e-5 && blur0 >= 7.0 && blur0 <= 9.0 && op0 == 0.0 && (dy0 - 16.0).abs() < 1e-4);
        assert!(e_mid > 0.8 && blur_mid > 0.5 && blur_mid < blur0 && op_mid > 0.8 && dy_mid > 0.0 && dy_mid < dy0);
        assert!((e1 - 1.0).abs() < 1e-5 && blur1 == 0.0 && op1 == 1.0 && dy1 == 0.0);
        // Active line (base_sigma=0.0) blurs during early reveal then converges back to crisp vector (sigma=0.0)
        let (vec_early, sig_early) = apply_reveal_extra_blur(true, 0.0, blur0, false);
        assert!(!vec_early && (sig_early - blur0).abs() < 1e-4);
        let (vec_done, sig_done) = apply_reveal_extra_blur(true, 0.0, blur1, false);
        assert!(vec_done && sig_done == 0.0);
        // Surrounding line (base_sigma=3.2) adds extra blur then converges back to its own depth blur (3.2)
        let (sur_early_v, sur_early_s) = apply_reveal_extra_blur(false, 3.2, blur0, false);
        assert!(!sur_early_v && sur_early_s > 10.0);
        let (sur_done_v, sur_done_s) = apply_reveal_extra_blur(false, 3.2, blur1, false);
        assert!(!sur_done_v && (sur_done_s - 3.2).abs() < 1e-4);
        // reduce_motion snaps reveal params immediately
        assert_eq!(eval_lyrics_reveal_params(0.15, true), (1.0, 0.0, 1.0, 0.0));

        // 3. End-to-end LyricsViewState::step lifecycle: loading -> synced lyrics arrive -> settle -> track change reset
        let lyr = sample_synced_lyrics();
        let mut view = LyricsViewState::default();
        view.cover_scale = 0.83;
        view.cover_vel = 0.0;
        view.center_layout_spring.snap(0.0);

        // Loading phase (normal motion): active animation true, phase advances
        for _ in 0..10 {
            view.step(None, true, "id:track_1", 1.0, false, 0.0, None, 720.0, 1.0 / 60.0, false, true);
        }
        assert!(view.loading_dots_phase > 0.3);
        assert!(view.has_active_animation(true, false));
        assert!(!view.has_active_animation(true, true), "reduce_motion loading dots must not spin animation loop");

        // Synced lyrics arrive for track_1: starts blur reveal (0->1) and loading dots exit (1->0)
        view.step(Some(&lyr), false, "id:track_1", 2.5, false, 0.0, None, 720.0, 1.0 / 60.0, false, true);
        assert!(
            view.lyrics_reveal_progress > 0.0 && view.lyrics_reveal_progress < 0.25,
            "reveal should start near 0.0 (got {})",
            view.lyrics_reveal_progress
        );
        assert!(
            view.loading_dots_exit > 0.5 && view.loading_dots_exit < 1.0,
            "loading dots exit should start shrinking from 1.0 (got {})",
            view.loading_dots_exit
        );
        assert!(view.has_active_animation(false, false));

        // After ~0.22s (13 frames), dots exit is finished while reveal is still sharpening
        for _ in 0..13 {
            view.step(Some(&lyr), false, "id:track_1", 2.7, false, 0.0, None, 720.0, 1.0 / 60.0, false, true);
        }
        assert_eq!(view.loading_dots_exit, 0.0);
        assert!(view.lyrics_reveal_progress > 0.4 && view.lyrics_reveal_progress < 0.995);
        assert!(view.has_active_animation(false, false));

        // Track change mid-reveal resets cleanly to settled for new track when lyrics are already ready
        view.step(Some(&lyr), false, "id:track_2", 2.0, false, 0.0, None, 720.0, 1.0 / 60.0, false, true);
        assert_eq!(view.lyrics_reveal_progress, 1.0);
        assert_eq!(view.loading_dots_exit, 0.0);

        // Track 3 under reduce_motion: loading -> loaded snaps immediately with zero blur/slide transition
        view.step(None, true, "id:track_3", 0.5, false, 0.0, None, 720.0, 1.0 / 60.0, true, true);
        view.step(Some(&lyr), false, "id:track_3", 2.5, false, 0.0, None, 720.0, 1.0 / 60.0, true, true);
        assert_eq!(view.lyrics_reveal_progress, 1.0);
        assert_eq!(view.loading_dots_exit, 0.0);

        // 4. Cloud Library `id:i.* -> id:*` must NOT treat unrelated tracks as in-place upgrades
        view.sync_track_meta("Song A", "Artist A");
        for _ in 0..5 {
            view.step(None, true, "id:i.AAA", 0.5, false, 0.0, None, 720.0, 1.0 / 60.0, false, true);
        }
        assert!(view.loading_dots_phase > 0.1);
        view.sync_track_meta("Song B", "Artist B");
        view.step(Some(&lyr), false, "id:999", 2.0, false, 0.0, None, 720.0, 1.0 / 60.0, false, true);
        assert_eq!(view.lyrics_reveal_progress, 1.0);
        assert_eq!(view.loading_dots_exit, 0.0);
        assert_eq!(view.loading_dots_phase, 0.0);

        // Same-track `id:i.AAA -> id:1440818842` with matching metadata preserves reveal transition
        view.sync_track_meta("Song A", "Artist A");
        for _ in 0..5 {
            view.step(None, true, "id:i.AAA", 0.5, false, 0.0, None, 720.0, 1.0 / 60.0, false, true);
        }
        view.sync_track_meta("song a", "artist a");
        view.step(Some(&lyr), false, "id:1440818842", 2.5, false, 0.0, None, 720.0, 1.0 / 60.0, false, true);
        assert!(view.lyrics_reveal_progress > 0.0 && view.lyrics_reveal_progress < 0.25);
        assert!(view.loading_dots_exit > 0.5 && view.loading_dots_exit < 1.0);

        // `meta:* -> id:*` with mismatched metadata also resets cleanly instead of upgrading in-place
        view.sync_track_meta("Song C", "Artist C");
        for _ in 0..5 {
            view.step(None, true, "meta:song c|artist c", 0.5, false, 0.0, None, 720.0, 1.0 / 60.0, false, true);
        }
        view.sync_track_meta("Song D", "Artist D");
        view.step(Some(&lyr), false, "id:888", 2.0, false, 0.0, None, 720.0, 1.0 / 60.0, false, true);
        assert_eq!(view.lyrics_reveal_progress, 1.0);
        assert_eq!(view.loading_dots_exit, 0.0);
        assert_eq!(view.loading_dots_phase, 0.0);

        // Without metadata synced, `id:i.CCC -> id:777` must also reset cleanly (never assume upgrade)
        let mut bare = LyricsViewState::default();
        for _ in 0..5 {
            bare.step(None, true, "id:i.CCC", 0.5, false, 0.0, None, 720.0, 1.0 / 60.0, false, true);
        }
        bare.step(Some(&lyr), false, "id:777", 2.0, false, 0.0, None, 720.0, 1.0 / 60.0, false, true);
        assert_eq!(bare.lyrics_reveal_progress, 1.0);
        assert_eq!(bare.loading_dots_exit, 0.0);
        assert_eq!(bare.loading_dots_phase, 0.0);
    }

    #[test]
    fn bottom_pill_permanently_auto_hides_blocks_low_alpha_clicks_and_avoids_left_right_controls() {
        let win = RectF::new(0.0, 0.0, 1280.0, 800.0);
        let pill = bottom_pill_visual_rect(win);
        assert!((pill.center_x() - win.center_x()).abs() < 1e-3);
        assert!((pill.h - 5.0).abs() < 1e-3);
        assert!(pill.w >= 128.0 && pill.w <= 148.0);
        let gap_bottom = win.bottom() - pill.bottom();
        assert!(
            (10.0..=12.0).contains(&gap_bottom),
            "bottom pill should sit 10..12px above bottom edge (got {gap_bottom})"
        );

        // Hotzone strictly avoids left-column volume slider area AND bottom-right glass capsule
        for (w, left_vol_right) in [(1280.0f32, 520.0f32), (1024.0, 440.0), (900.0, 390.0)] {
            let wr = RectF::new(0.0, 0.0, w, 760.0);
            let right_cap_left = w - BR_PILL_W - 24.0;
            let hz = bottom_pill_hotzone_rect(wr, left_vol_right, right_cap_left);
            assert!(
                hz.x >= left_vol_right + BOTTOM_PILL_GUARD_GAP - 1e-4,
                "hotzone x={} must stay right of left volume guard {} for w={w}",
                hz.x,
                left_vol_right + BOTTOM_PILL_GUARD_GAP
            );
            assert!(
                hz.right() <= right_cap_left - BOTTOM_PILL_GUARD_GAP + 1e-4,
                "hotzone right={} must stay left of right capsule guard {} for w={w}",
                hz.right(),
                right_cap_left - BOTTOM_PILL_GUARD_GAP
            );
            assert!((hz.bottom() - wr.bottom()).abs() < 1e-3);
            assert!(hz.h >= 44.0 && hz.h <= 52.0);
        }

        // Strict click safety: alpha <= 0.15 suppresses click rect completely
        let hz = bottom_pill_hotzone_rect(win, 490.0, 1138.0);
        assert!(bottom_pill_click_rect(win, hz, 0.0).is_none());
        assert!(bottom_pill_click_rect(win, hz, 0.15).is_none());
        let click_r = bottom_pill_click_rect(win, hz, 0.16)
            .expect("alpha > 0.15 must expose clickable CloseLyrics rect");
        assert!(click_r.x >= hz.x - 1e-4 && click_r.right() <= hz.right() + 1e-4);
        assert!(click_r.y >= hz.y - 1e-4 && click_r.bottom() <= hz.bottom() + 1e-4);
        assert!(click_r.h >= 24.0 && click_r.h <= 28.5);

        // Permanent auto-hide works IDENTICALLY when `immersive_mode == false`!
        let mut view = LyricsViewState::default();
        view.cover_scale = 0.83;
        view.cover_vel = 0.0;
        view.center_layout_spring.snap(0.0);
        view.volume_bar_rect = RectF::new(120.0, 690.0, 360.0, 5.0);

        // Cursor away from bottom center while immersive_mode = false -> corners stay 1.0, pill stays 0.0
        view.step_immersive_corners(win, (640.0, 360.0), 0.1, false, false, 1.0 / 60.0, false);
        assert_eq!(view.immersive_corner_alphas, [1.0, 1.0, 1.0, 1.0]);
        assert_eq!(view.bottom_pill_target, 0.0);
        assert_eq!(view.bottom_pill_alpha, 0.0);
        assert!(!view.is_bottom_pill_hotzone(640.0, 360.0));
        assert!(view.is_bottom_pill_hotzone(640.0, 782.0));

        // Cursor enters bottom-center hotzone -> pill smoothly fades toward 1.0 and wakes `has_active_animation`
        view.step_immersive_corners(win, (640.0, 782.0), 0.05, false, false, 1.0 / 60.0, false);
        assert_eq!(view.bottom_pill_target, 1.0);
        assert!(view.bottom_pill_alpha > 0.05 && view.bottom_pill_alpha < 0.99);
        assert!(view.has_active_animation(false, false));

        // Settle fully visible
        for _ in 0..40 {
            view.step_immersive_corners(win, (640.0, 782.0), 0.1, false, false, 1.0 / 60.0, false);
        }
        assert!((view.bottom_pill_alpha - 1.0).abs() < 1e-3);

        // Cursor sits idle inside hotzone past timeout -> auto-hides back toward 0.0 even with immersive_mode=false
        view.step_immersive_corners(win, (640.0, 782.0), 2.6, false, false, 1.0 / 60.0, false);
        assert_eq!(view.bottom_pill_target, 0.0);
        assert!(view.bottom_pill_alpha < 1.0);
        assert!(view.has_active_animation(false, false));

        // reduce_motion snaps pill immediately to target
        view.step_immersive_corners(win, (640.0, 782.0), 0.0, false, false, 1.0 / 60.0, true);
        assert_eq!(view.bottom_pill_alpha, 1.0);
        view.step_immersive_corners(win, (640.0, 400.0), 0.0, false, false, 1.0 / 60.0, true);
        assert_eq!(view.bottom_pill_alpha, 0.0);
    }

    #[test]
    fn lyrics_view_step_holds_pause_jitter_and_freezes_acoustic_lat_while_seek_jumps_cleanly() {
        let ttml = r#"<?xml version="1.0" encoding="UTF-8"?>
        <tt xmlns="http://www.w3.org/ns/ttml">
          <body>
            <div>
              <p begin="00:05.000" end="00:10.000">
                <span begin="00:05.000" end="00:07.500">First</span>
                <span begin="00:07.500" end="00:10.000">line</span>
              </p>
              <p begin="00:10.000" end="00:15.000">
                <span begin="00:10.000" end="00:12.500">Second</span>
                <span begin="00:12.500" end="00:15.000">line</span>
              </p>
              <p begin="00:15.000" end="00:20.000">
                <span begin="00:15.000" end="00:17.500">Third</span>
                <span begin="00:17.500" end="00:20.000">line</span>
              </p>
            </div>
          </body>
        </tt>"#;
        let lyr = crate::lyrics::parse_ttml_lyrics(ttml, "TTML").expect("parse ttml");
        let mut view = LyricsViewState::default();

        // 1. Play into line 1 right after boundary (10.10s), simulating active 48ms acoustic latency
        view.step(
            Some(&lyr),
            false,
            "id:pause_test_1",
            9.0,
            true,
            0.0,
            None,
            760.0,
            1.0 / 60.0,
            false,
            true,
        );
        view.step(
            Some(&lyr),
            false,
            "id:pause_test_1",
            10.10,
            true,
            0.0,
            None,
            760.0,
            1.0 / 60.0,
            false,
            true,
        );
        // Simulate Binaural DSP active 48ms latency right before pause
        view.last_playing_acoustic_lat = Some(0.048);
        assert_eq!(view.animator.anchor_idx(), 1);
        let word_t_before_pause = view.animator.line_states[1].max_word_t;
        assert!(word_t_before_pause > 10.10);

        // 2. Pause with backward backend jitter across 0.15s..0.80s (e.g. -0.15s, -0.50s, -0.80s):
        //    MUST hold playhead at 10.10s, freeze acoustic_lat at 0.048s, keep anchor_idx == 1,
        //    and NEVER reset max_word_t!
        for jitter in [0.15f64, 0.50, 0.80] {
            view.step(
                Some(&lyr),
                false,
                "id:pause_test_1",
                10.10 - jitter,
                false,
                0.0,
                None,
                760.0,
                1.0 / 60.0,
                false,
                true,
            );
            assert_eq!(
                view.paused_frozen_acoustic_lat,
                Some(0.048),
                "Acoustic latency must stay frozen while paused (jitter={jitter})"
            );
            assert!(
                (view.synced_playhead_sec - (10.10 - 0.048)).abs() < 1e-6,
                "Synced playhead must stay frozen at 10.10 - 0.048 across {jitter}s pause jitter, got {}",
                view.synced_playhead_sec
            );
            assert_eq!(
                view.animator.anchor_idx(),
                1,
                "anchor_idx must NOT flip backward on {jitter}s pause jitter"
            );
            assert!(
                (view.animator.line_states[1].max_word_t - word_t_before_pause).abs() < 1e-6,
                "max_word_t must NOT reset on {jitter}s pause jitter"
            );
        }

        // 3. Explicit user seek while paused (reset_word_clamps -> external_seek == true)
        //    jumps cleanly even for a small -0.35s seek back into line 0!
        view.animator.reset_word_clamps();
        view.step(
            Some(&lyr),
            false,
            "id:pause_test_1",
            9.75,
            false,
            0.0,
            None,
            760.0,
            1.0 / 60.0,
            false,
            true,
        );
        assert!(
            (view.synced_playhead_sec - (9.75 - 0.048)).abs() < 1e-6,
            "Explicit seek while paused must move playhead immediately"
        );
        assert_eq!(view.animator.anchor_idx(), 0);

        // 4. Resuming playback clears paused_frozen_acoustic_lat; track change also clears it
        view.step(
            Some(&lyr),
            false,
            "id:pause_test_1",
            10.20,
            true,
            0.0,
            None,
            760.0,
            1.0 / 60.0,
            false,
            true,
        );
        assert!(view.paused_frozen_acoustic_lat.is_none());

        view.step(
            Some(&lyr),
            false,
            "id:pause_test_1",
            10.20,
            false,
            0.0,
            None,
            760.0,
            1.0 / 60.0,
            false,
            true,
        );
        assert!(view.paused_frozen_acoustic_lat.is_some());
        view.step(
            Some(&lyr),
            false,
            "id:pause_test_2",
            0.0,
            false,
            0.0,
            None,
            760.0,
            1.0 / 60.0,
            false,
            true,
        );
        assert!(view.paused_frozen_acoustic_lat.is_none());
    }

    #[test]
    fn trad_zh_translation_filter_and_per_track_override() {
        let mut view = LyricsViewState::default();
        assert!(view.show_translation);
        assert!(view.auto_hide_trad_zh_translation);
        assert!(!view.current_lyrics_is_redundant_trad_zh);
        assert!(view.translation_track_override.is_none());
        assert!(view.effective_show_translation());

        // 1. Enter a Traditional Chinese track whose translation is redundant Simplified Chinese
        view.sync_track_meta("晴天", "周杰倫");
        view.current_lyrics_is_redundant_trad_zh = true;
        view.step(
            None,
            false,
            "meta:晴天|周杰倫",
            0.0,
            true,
            0.0,
            None,
            760.0,
            1.0 / 60.0,
            false,
            true,
        );
        assert!(
            !view.effective_show_translation(),
            "redundant Trad-ZH translation must be auto-hidden while keeping global show_translation=true"
        );
        assert!(view.show_translation);

        // 2. Manual toggle on the auto-suppressed Trad-ZH track flips ONLY per-track override (returns false)
        assert!(
            !view.toggle_translation_from_button(),
            "toggling on an auto-suppressed Trad-ZH track must NOT mutate global show_translation"
        );
        assert!(view.show_translation);
        assert!(view.effective_show_translation());
        assert_eq!(
            view.translation_track_override,
            Some(("meta:晴天|周杰倫".to_string(), true))
        );

        // 3. In-place track key upgrade (`meta:* -> id:*`) migrates the per-track override cleanly
        view.step(
            None,
            false,
            "id:trad_song_1",
            1.0,
            true,
            0.0,
            None,
            760.0,
            1.0 / 60.0,
            false,
            true,
        );
        assert_eq!(
            view.translation_track_override,
            Some(("id:trad_song_1".to_string(), true))
        );
        assert!(view.effective_show_translation());

        // 4. Toggling again on the same track flips per-track override back to false without touching global pref
        assert!(!view.toggle_translation_from_button());
        assert!(view.show_translation);
        assert!(!view.effective_show_translation());
        assert_eq!(
            view.translation_track_override,
            Some(("id:trad_song_1".to_string(), false))
        );

        // 5. Switching to a regular foreign track clears stale override & restores global show_translation=true
        view.sync_track_meta("Bohemian Rhapsody", "Queen");
        view.current_lyrics_is_redundant_trad_zh = false;
        view.step(
            None,
            false,
            "id:foreign_song_2",
            0.0,
            true,
            0.0,
            None,
            760.0,
            1.0 / 60.0,
            false,
            true,
        );
        assert!(view.translation_track_override.is_none());
        assert!(view.effective_show_translation());

        // 6. Manual toggle on a regular track flips global show_translation and returns true
        assert!(view.toggle_translation_from_button());
        assert!(!view.show_translation);
        assert!(!view.effective_show_translation());
        assert!(view.toggle_translation_from_button());
        assert!(view.show_translation);
        assert!(view.effective_show_translation());

        // 7. Disabling auto_hide_trad_zh_translation lets Trad-ZH tracks follow global preference
        view.current_lyrics_is_redundant_trad_zh = true;
        view.auto_hide_trad_zh_translation = false;
        assert!(view.effective_show_translation());
        assert!(view.toggle_translation_from_button());
        assert!(!view.show_translation);
        assert!(!view.effective_show_translation());
    }

    #[test]
    fn reset_on_pause_resume_clears_clamps_and_stale_holds() {
        let ttml = r#"<?xml version="1.0" encoding="UTF-8"?>
        <tt xmlns="http://www.w3.org/ns/ttml">
          <body>
            <div>
              <p begin="00:05.000" end="00:10.000">
                <span begin="00:05.000" end="00:07.500">First</span>
                <span begin="00:07.500" end="00:10.000">line</span>
              </p>
              <p begin="00:10.000" end="00:15.000">
                <span begin="00:10.000" end="00:12.500">Second</span>
                <span begin="00:12.500" end="00:15.000">line</span>
              </p>
            </div>
          </body>
        </tt>"#;
        let lyr = crate::lyrics::parse_ttml_lyrics(ttml, "TTML").expect("parse ttml");
        let mut view = LyricsViewState::default();

        // Advance cleanly into line 1 at 10.10s so word clamps, line hysteresis, and nonzero holds are hot
        view.step(
            Some(&lyr),
            false,
            "id:resume_reset_1",
            9.0,
            true,
            0.0,
            None,
            760.0,
            1.0 / 60.0,
            false,
            true,
        );
        view.step(
            Some(&lyr),
            false,
            "id:resume_reset_1",
            10.10,
            true,
            0.0,
            None,
            760.0,
            1.0 / 60.0,
            false,
            true,
        );
        assert_eq!(view.animator.anchor_idx(), 1);
        assert!(view.animator.line_states[1].max_word_t > 10.10);
        assert!((view.last_nonzero_playhead_sec - 10.10).abs() < 1e-6);
        assert!((view.last_raw_playhead_sec - 10.10).abs() < 1e-6);

        // Reset on pause/resume
        view.reset_on_pause_resume();
        assert!(view.animator.line_states[1].max_word_t < 0.0);
        assert_eq!(view.last_nonzero_playhead_sec, 0.0);
        assert!(view.last_raw_playhead_sec < 0.0);
        assert_eq!(view.synced_playhead_sec, 0.0);
        assert!(view.paused_frozen_acoustic_lat.is_none());

        // Immediately apply a tiny -0.20s backward clock correction (smaller than BOTH <0.25s line
        // hysteresis, <0.80s word clamp, and <1.5s paused nonzero hold): MUST take effect right away!
        view.step(
            Some(&lyr),
            false,
            "id:resume_reset_1",
            9.90,
            false,
            0.0,
            None,
            760.0,
            1.0 / 60.0,
            false,
            true,
        );
        assert!(
            view.synced_playhead_sec <= 9.90 + 1e-6 && view.synced_playhead_sec >= 9.80,
            "paused post-reset clock correction must take effect immediately, got {}",
            view.synced_playhead_sec
        );
        assert_eq!(
            view.animator.anchor_idx(),
            0,
            "line hysteresis must not freeze anchor_idx at line 1 after reset_on_pause_resume"
        );
        assert!(
            view.animator.line_states[1].max_word_t < 10.0,
            "line 1 word clamp must stay reset after reset_on_pause_resume"
        );

        // Also verify resuming playback with a -0.20s correction (<0.25s line hysteresis & <0.80s
        // word clamp) stays held BEFORE reset_on_pause_resume, and takes effect immediately AFTER!
        view.step(
            Some(&lyr),
            false,
            "id:resume_reset_1",
            10.08,
            true,
            0.0,
            None,
            760.0,
            1.0 / 60.0,
            false,
            true,
        );
        assert_eq!(view.animator.anchor_idx(), 1);
        view.step(
            Some(&lyr),
            false,
            "id:resume_reset_1",
            9.88,
            true,
            0.0,
            None,
            760.0,
            1.0 / 60.0,
            false,
            true,
        );
        assert_eq!(
            view.animator.anchor_idx(),
            1,
            "without reset_on_pause_resume, -0.20s jitter is held by <0.25s line hysteresis"
        );
        view.reset_on_pause_resume();
        view.step(
            Some(&lyr),
            false,
            "id:resume_reset_1",
            9.88,
            true,
            0.0,
            None,
            760.0,
            1.0 / 60.0,
            false,
            true,
        );
        assert!(
            view.synced_playhead_sec <= 9.88 + 1e-6 && view.synced_playhead_sec >= 9.80,
            "resumed post-reset clock correction must take effect immediately, got {}",
            view.synced_playhead_sec
        );
        assert_eq!(view.animator.anchor_idx(), 0);
    }

    #[test]
    fn shuffle_and_repeat_transport_visuals_use_bright_white_without_red_fill() {
        use crate::backends::RepeatMode;

        let is_not_red = |c: Color| -> bool {
            // Ensure no crimson / ACCENT_RED tint (`r` significantly higher than `g`/`b`)
            (c.r - c.g).abs() < 0.08 && (c.r - c.b).abs() < 0.08 && c != Theme::accent()
        };

        // 1. Shuffle Off (idle vs hovered)
        let shuf_off = eval_lyrics_shuffle_visual(false, false, false);
        assert!(matches!(shuf_off.icon, SfIcon::Shuffle));
        assert!(shuf_off.icon_color.a < 0.60, "Off shuffle must be muted gray");
        assert!(is_not_red(shuf_off.icon_color));
        assert!(shuf_off.hover_glass_fill.is_none());
        assert!(shuf_off.active_dot_color.is_none());

        let shuf_off_hov = eval_lyrics_shuffle_visual(false, true, false);
        assert!(shuf_off_hov.icon_color.a > shuf_off.icon_color.a);
        assert!(
            shuf_off_hov.icon_color.a < 0.95,
            "Hovered Off shuffle must lift subtly without looking fully active"
        );
        let hov_fill = shuf_off_hov
            .hover_glass_fill
            .expect("hovered button gets subtle soft white glass");
        assert!(is_not_red(hov_fill) && hov_fill.a <= 0.20);
        assert!(shuf_off_hov.active_dot_color.is_none());

        // 2. Shuffle On (idle vs hovered/pressed)
        let shuf_on = eval_lyrics_shuffle_visual(true, false, false);
        assert!(matches!(shuf_on.icon, SfIcon::Shuffle));
        assert_eq!(shuf_on.icon_color, Color::rgb(255, 255, 255));
        assert!(shuf_on.hover_glass_fill.is_none(), "NO fill when unhovered");
        assert!(is_not_red(shuf_on.active_dot_color.expect("active white dot")));

        let shuf_on_press = eval_lyrics_shuffle_visual(true, true, true);
        let press_fill = shuf_on_press
            .hover_glass_fill
            .expect("hovered/pressed active button gets subtle neutral white glass");
        assert!(is_not_red(press_fill) && press_fill.a > hov_fill.a && press_fill.a <= 0.25);

        // 3. Repeat 3-state: Off (muted gray Repeat), All (bright white Repeat), One (bright white RepeatOne)
        let rep_off = eval_lyrics_repeat_visual(RepeatMode::Off, false, false, false);
        assert!(matches!(rep_off.icon, SfIcon::Repeat));
        assert!(rep_off.icon_color.a < 0.60);
        assert!(is_not_red(rep_off.icon_color));
        assert!(rep_off.hover_glass_fill.is_none());
        assert!(rep_off.active_dot_color.is_none());

        let rep_all = eval_lyrics_repeat_visual(RepeatMode::All, true, false, false);
        assert!(matches!(rep_all.icon, SfIcon::Repeat));
        assert_eq!(rep_all.icon_color, Color::rgb(255, 255, 255));
        assert!(rep_all.hover_glass_fill.is_none());
        assert!(is_not_red(rep_all.active_dot_color.expect("repeat all active dot")));

        let rep_one = eval_lyrics_repeat_visual(RepeatMode::One, true, false, false);
        assert!(matches!(rep_one.icon, SfIcon::RepeatOne));
        assert_eq!(rep_one.icon_color, Color::rgb(255, 255, 255));
        assert!(rep_one.hover_glass_fill.is_none());
        assert!(is_not_red(rep_one.active_dot_color.expect("repeat one active dot")));

        // Legacy repeat_on=true with RepeatMode::Off resolves cleanly to RepeatMode::All
        let rep_legacy = eval_lyrics_repeat_visual(RepeatMode::Off, true, false, false);
        assert!(matches!(rep_legacy.icon, SfIcon::Repeat));
        assert_eq!(rep_legacy.icon_color, Color::rgb(255, 255, 255));
        assert!(rep_legacy.active_dot_color.is_some());
    }

    #[test]
    fn idle_stage_layout_has_zero_icon_overlaps_across_viewports_and_modes() {
        let viewports = [
            (780.0f32, 540.0f32),
            (860.0, 560.0),
            (960.0, 540.0),
            (1024.0, 576.0),
            (1280.0, 720.0),
            (1440.0, 900.0),
            (1920.0, 1080.0),
        ];

        for (w, h) in viewports {
            let win = RectF::new(0.0, 0.0, w, h);
            let br_pill = lyrics_br_pill_rect(win);
            let bottom_pill_top = win.bottom() - 46.0;

            for left_enlarged in [true, false] {
                for center_axis in [false, true] {
                    // Idle / no-lyrics centered state (`center_t = 1.0`, `cover_scale = 0.83`)
                    // AND split lyrics state (`center_t = 0.0`, `cover_scale = 1.0`).
                    for (center_t, cover_scale) in [(1.0f32, 0.83f32), (0.0f32, 1.0f32)] {
                        let l = compute_lyrics_stage_layout(
                            win,
                            left_enlarged,
                            center_axis,
                            center_t,
                            cover_scale,
                        );
                        let ctx = format!(
                            "win={w}x{h} left_enlarged={left_enlarged} center_axis={center_axis} center_t={center_t}"
                        );

                        // Cover strictly below top bar (`48.0`) & MusicNote placeholder bounded (`44..=96`)
                        assert!(l.cov_rect.y >= 54.0, "cover hits top bar ({ctx}): {:?}", l.cov_rect);
                        assert!(
                            l.placeholder_note_rect.w >= 44.0 && l.placeholder_note_rect.w <= 96.0,
                            "placeholder note out of bounds ({ctx}): {:?}",
                            l.placeholder_note_rect
                        );
                        assert!(
                            l.placeholder_note_rect.x >= l.cov_rect.x
                                && l.placeholder_note_rect.right() <= l.cov_rect.right(),
                            "placeholder note overflows cover ({ctx})"
                        );

                        // Defect 2C: title & artist never overlap; `•••` button clears text horizontally & aligns vertically
                        assert!(
                            l.title_rect.bottom() <= l.artist_rect.y - 1.5,
                            "title overlaps artist ({ctx}): title_bot={} artist_y={}",
                            l.title_rect.bottom(),
                            l.artist_rect.y
                        );
                        assert!(
                            l.title_rect.right() <= l.dots_btn.x - 8.0,
                            "title collides with dots_btn ({ctx})"
                        );
                        assert!(
                            l.artist_rect.right() <= l.dots_btn.x - 8.0,
                            "artist collides with dots_btn ({ctx})"
                        );
                        let text_mid_y = (l.title_rect.y + l.artist_rect.bottom()) * 0.5;
                        assert!(
                            (l.dots_btn.center_y() - text_mid_y).abs() < 1.5,
                            "dots_btn not vertically centered on title+artist block ({ctx})"
                        );

                        // Scrubber & timestamps clear artist and each other
                        assert!(
                            l.artist_rect.bottom() <= l.prog_bar.y - 4.0,
                            "artist overlaps progress bar ({ctx})"
                        );
                        assert!(
                            l.prog_bar.bottom() <= l.elapsed_rect.y - 1.5,
                            "progress bar overlaps timestamps ({ctx})"
                        );
                        assert!(
                            l.elapsed_rect.right() <= l.remaining_rect.x - 4.0,
                            "0:00 and -0:00 timestamps collide ({ctx})"
                        );

                        // Defect 2B: center Play button strictly below timestamps (`>= 3.5` DIP gap)
                        let play_r = l.transport_rects[2];
                        assert!(
                            play_r.y >= l.elapsed_rect.bottom() + 3.5,
                            "Play overlaps timestamps ({ctx}): play_y={} time_bot={}",
                            play_r.y,
                            l.elapsed_rect.bottom()
                        );

                        // Defect 2A: all 5 transport buttons stay inside `[meta_x, meta_x + meta_w]` with zero pairwise overlap
                        assert!(
                            l.transport_rects[0].x >= l.meta_x - 0.25,
                            "Shuffle overflows meta_x ({ctx}): shuf_x={} meta_x={}",
                            l.transport_rects[0].x,
                            l.meta_x
                        );
                        assert!(
                            l.transport_rects[4].right() <= l.meta_x + l.meta_w + 0.25,
                            "Repeat overflows meta right ({ctx}): rep_r={} meta_r={}",
                            l.transport_rects[4].right(),
                            l.meta_x + l.meta_w
                        );
                        for k in 0..4 {
                            assert!(
                                l.transport_rects[k].right() <= l.transport_rects[k + 1].x - 1.5,
                                "transport buttons {k} and {} overlap ({ctx}): {:?} vs {:?}",
                                k + 1,
                                l.transport_rects[k],
                                l.transport_rects[k + 1]
                            );
                        }

                        // Defect 2D: active white dot (`r = 2.0`) clears hover glass circle rim
                        let ctrl_cy = l.transport_rects[0].center_y();
                        let hover_bot = ctrl_cy + l.toggle_hover_radius;
                        let dot_top = l.toggle_active_dot_cy - 2.0;
                        let dot_bot = l.toggle_active_dot_cy + 2.0;
                        assert!(
                            dot_top >= hover_bot + 0.9,
                            "active dot collides with hover circle ({ctx}): hover_bot={hover_bot} dot_top={dot_top}"
                        );

                        // Volume row stays strictly below Play & active dot, and strictly above `BR_PILL` & `bottom_pill_hotzone`
                        assert!(l.show_volume, "volume slider unexpectedly hidden ({ctx})");
                        assert!(
                            l.vol_hit_rect.y >= play_r.bottom() + 2.0,
                            "volume hit rect overlaps Play ({ctx})"
                        );
                        assert!(
                            l.vol_hit_rect.y >= dot_bot + 1.5,
                            "volume hit rect overlaps active dot ({ctx})"
                        );
                        if center_t > 0.5 {
                            assert!(
                                l.vol_hit_rect.bottom() <= br_pill.y + 0.5,
                                "centered volume collides with BR_PILL ({ctx}): vol_bot={} br_y={}",
                                l.vol_hit_rect.bottom(),
                                br_pill.y
                            );
                            assert!(
                                l.vol_hit_rect.bottom() <= bottom_pill_top,
                                "centered volume enters bottom_pill_hotzone ({ctx}): vol_bot={} bp_y={bottom_pill_top}",
                                l.vol_hit_rect.bottom()
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn unified_loading_progress_segment_and_smooth_fill_eliminate_flicker_and_teleport() {
        let track = RectF::new(100.0, 400.0, 320.0, 6.0);

        // 1. Unified loading progress segment: smooth sinusoidal ping-pong (zero sawtooth teleport)
        let mut prev_x: Option<f32> = None;
        let mut min_x = f32::INFINITY;
        let mut max_right = f32::NEG_INFINITY;
        for step in 0..160 {
            let phase = (step as f32) * 0.05;
            let (seg, alpha) = eval_loading_progress_segment(track, phase, false);
            assert!(seg.w >= 24.0 && seg.w <= track.w);
            assert!(
                seg.x >= track.x - 1e-4 && seg.right() <= track.right() + 1e-4,
                "loading segment escaped track bounds at step {step}: {seg:?}"
            );
            assert!((alpha - 0.88).abs() < 1e-5);
            if let Some(px) = prev_x {
                assert!(
                    (seg.x - px).abs() < 26.0,
                    "loading segment jumped abruptly (sawtooth teleport) at step {step}: {px} -> {}",
                    seg.x
                );
            }
            prev_x = Some(seg.x);
            min_x = min_x.min(seg.x);
            max_right = max_right.max(seg.right());
        }
        assert!(
            min_x <= track.x + 1.0 && max_right >= track.right() - 1.0,
            "ping-pong sweep must span full track width (min_x={min_x}, max_right={max_right})"
        );

        // Reduce-motion loading bar holds steady centered segment at alpha 0.72
        let (rm_a, alpha_a) = eval_loading_progress_segment(track, 0.2, true);
        let (rm_b, alpha_b) = eval_loading_progress_segment(track, 3.7, true);
        assert_eq!(rm_a, rm_b);
        assert!((alpha_a - 0.72).abs() < 1e-5 && (alpha_b - 0.72).abs() < 1e-5);
        assert!((rm_a.center_x() - track.center_x()).abs() < 1e-3);

        // NaN phase & zero-width tracks never panic or return non-finite rects
        let (nan_seg, _) = eval_loading_progress_segment(track, f32::NAN, false);
        assert!(nan_seg.x.is_finite() && nan_seg.w.is_finite());
        let (zero_seg, zero_a) =
            eval_loading_progress_segment(RectF::new(0.0, 0.0, 0.0, 6.0), 1.0, false);
        assert_eq!(zero_seg.w, 0.0);
        assert_eq!(zero_a, 0.0);

        // 2. Smooth progress fill across `ratio = 0.0..=0.05` (no binary 0.002 pop-in!) and `0.05..=1.0`
        let base_col = Color::rgba(255, 255, 255, 0.92);
        assert!(eval_smooth_progress_fill(track, 0.0, base_col).is_none());
        assert!(eval_smooth_progress_fill(track, -0.1, base_col).is_none());
        assert!(eval_smooth_progress_fill(track, f32::NAN, base_col).is_none());

        let mut prev_w = 0.0f32;
        let mut prev_a = 0.0f32;
        for step in 1..=100 {
            let ratio = (step as f32) * 0.0005; // 0.0005 ..= 0.05
            if let Some((fr, rad, col)) = eval_smooth_progress_fill(track, ratio, base_col) {
                assert!(
                    fr.w >= prev_w - 1e-4 && fr.w <= track.w + 1e-4,
                    "fill width must ramp monotonically at ratio={ratio}: prev={prev_w} cur={}",
                    fr.w
                );
                assert!(
                    col.a >= prev_a - 1e-4 && col.a <= base_col.a + 1e-4,
                    "fill alpha must ramp monotonically at ratio={ratio}: prev={prev_a} cur={}",
                    col.a
                );
                assert!(
                    col.a - prev_a < 0.16,
                    "alpha jumped too abruptly at ratio={ratio}: {prev_a} -> {}",
                    col.a
                );
                assert!(
                    rad <= fr.w * 0.5 + 1e-4 && rad <= track.h * 0.5 + 1e-4,
                    "corner radius must never exceed half-width or half-height at ratio={ratio}"
                );
                prev_w = fr.w;
                prev_a = col.a;
            }
        }
        assert!(prev_w > track.h && (prev_a - base_col.a).abs() < 1e-4);

        let (full_r, full_rad, full_col) =
            eval_smooth_progress_fill(track, 1.0, base_col).expect("full fill");
        assert!((full_r.w - track.w).abs() < 1e-4);
        assert!((full_rad - track.h * 0.5).abs() < 1e-4);
        assert_eq!(full_col, base_col);
    }

    #[test]
    fn per_line_trad_zh_filter_and_layout_key_track_font_rev_and_overrides() {
        // Mixed-language track: Traditional Chinese lines have redundant Simplified mirrors,
        // while English lines have genuine Chinese translations!
        let mixed = parse_lrc_lyrics(
            "[00:05.00]這是一個關於夢與愛的故事\n[00:10.00]Never gonna give you up tonight\n[00:15.00]聽見風聲吹過遙遠的歲月\n[00:20.00]Hold me closer in the fading light\n",
            Some(
                "[00:05.00]这是一个关于梦与爱的故事\n[00:10.00]今晚绝不放弃你\n[00:15.00]听见风声吹过遥远的岁月\n[00:20.00]在微光中抱紧我\n",
            ),
            "Mixed LRC",
        )
        .expect("parse mixed bilingual lyrics");

        let trad_filter = crate::lyrics::TradZhTranslationFilter::analyze(&mixed);
        assert!(
            !trad_filter.hide_all,
            "mixed track with real English->ZH translations must NOT suppress all translations"
        );
        assert!(
            trad_filter.hide_redundant_lines,
            "mixed track must activate per-line redundant Trad->Simp filtering"
        );
        // Trad-ZH mirror lines (0 & 2) hidden; English->ZH lines (1 & 3) preserved!
        assert!(!should_render_line_translation(true, Some(&trad_filter), &mixed.lines[0]));
        assert!(should_render_line_translation(true, Some(&trad_filter), &mixed.lines[1]));
        assert!(!should_render_line_translation(true, Some(&trad_filter), &mixed.lines[2]));
        assert!(should_render_line_translation(true, Some(&trad_filter), &mixed.lines[3]));

        // Manual override ON bypasses `trad_filter` (`None`) so all 4 lines render
        let mut view = LyricsViewState::default();
        view.last_track_key = "id:mixed_song".to_string();
        assert!(!view.is_translation_manually_overridden_on("id:mixed_song"));
        view.translation_track_override = Some(("id:mixed_song".to_string(), true));
        assert!(view.is_translation_manually_overridden_on("id:mixed_song"));
        for line in &mixed.lines {
            assert!(should_render_line_translation(true, None, line));
        }

        // `CachedLyricsLayoutKey` invalidates immediately on `lyrics_font_rev`, `auto_hide_trad_zh`,
        // or `trad_manual_override_on` changes!
        let base_key = CachedLyricsLayoutKey {
            track_key: "id:mixed_song".to_string(),
            content_hash: 42,
            line_count: 4,
            max_w_q: 600,
            font_sz_tenths: 360,
            show_trans: true,
            show_romaji: true,
            auto_hide_trad_zh: true,
            trad_manual_override_on: false,
            latin_letter_spacing: LyricsLatinLetterSpacing::Standard,
            lyrics_font_rev: 1,
        };
        let mut font_bumped = base_key.clone();
        font_bumped.lyrics_font_rev = 2;
        assert_ne!(base_key, font_bumped);

        let mut auto_hide_toggled = base_key.clone();
        auto_hide_toggled.auto_hide_trad_zh = false;
        assert_ne!(base_key, auto_hide_toggled);

        let mut override_toggled = base_key.clone();
        override_toggled.trad_manual_override_on = true;
        assert_ne!(base_key, override_toggled);
    }
}

#[cfg(test)]
mod glow_tier_ttl_tests {
    use super::*;
    use crate::d2d_renderer::VisualRenderTier;
    use std::time::Duration;

    #[test]
    fn lyrics_glow_reuse_window_matches_v030_across_all_tiers() {
        let frame_60hz = Duration::from_micros(16_667);
        for tier in VisualRenderTier::all() {
            let (ttl, eps) = LyricsViewState::glow_reuse_window(tier);
            assert_eq!(ttl, Duration::from_millis(16), "{tier:?}");
            assert!((eps - 0.018).abs() < 1e-12, "{tier:?}");
            // 60 Hz frame (16.67 ms) exceeds 16 ms TTL so active-line glow rebakes every frame.
            assert!(frame_60hz >= ttl, "{tier:?} must rebake on every 60 Hz frame");
        }
    }

    #[test]
    fn eval_lyric_unit_visual_plan_with_fx_splits_tagged_auto_and_normal_units() {
        let mk_unit = |text: &str, dur: f64, sustained: bool, explicit: bool| LyricCharUnit {
            ch_str: text.to_string(),
            start_sec: 1.0,
            end_sec: 1.0 + dur,
            word_dur_sec: dur,
            utf16_start: 0,
            utf16_len: text.encode_utf16().count() as u32,
            is_sustained: sustained,
            is_explicit_emphasis: explicit,
            word_char_count: text.chars().count() as u16,
            word_alnum_count: text.chars().filter(|c| c.is_alphanumeric()).count() as u16,
            ..Default::default()
        };

        let tagged_word = mk_unit("forever", 0.90, true, true);
        let auto_short_word = mk_unit("shine", 0.65, true, false);
        let auto_long_word = mk_unit("echoing", 1.10, true, false);
        let normal_word = mk_unit("night", 0.50, false, false);

        let tagged_default = LyricsEmphasisEffectConfig::all_on();
        let auto_default = LyricsEmphasisEffectConfig::glow_only();
        assert_eq!(LyricsEmphasisEffectConfig::default(), tagged_default);
        assert_eq!(tagged_default.to_bits(), 0b111);
        assert_eq!(auto_default.to_bits(), 0b001);
        assert_eq!(LyricsEmphasisEffectConfig::none().to_bits(), 0b000);

        // 1. Default configs with `auto_emphasis = true`:
        //    - Tagged emphasis gets full glow + 1.14x scale + emphasis float (2.2..=2.8 DIP).
        let p_tagged = eval_lyric_unit_visual_plan_with_fx(
            &tagged_word,
            true,
            tagged_default,
            auto_default,
            NonEmphasisLyricsEffect::None,
            true,
            false,
        );
        assert!(p_tagged.is_emphasized);
        assert!(p_tagged.glow_enabled);
        assert!((p_tagged.peak_scale - (1.0 + LyricsAnimator::EMPHASIZING_SCALE_DELTA)).abs() < 1e-4);
        assert!(p_tagged.emph_float_enabled);
        assert!(p_tagged.latin_char_float_enabled);
        assert!(p_tagged.latin_float_peak_dip >= LATIN_EMPHASIS_FLOAT_PEAK_MIN_DIP - 0.01);

        //    - Auto-detected emphasis with default `glow_only()` gets ONLY glow: NO scale, NO emphasis float!
        let p_auto_short = eval_lyric_unit_visual_plan_with_fx(
            &auto_short_word,
            true,
            tagged_default,
            auto_default,
            NonEmphasisLyricsEffect::None,
            true,
            false,
        );
        assert!(p_auto_short.is_emphasized);
        assert!(p_auto_short.glow_enabled);
        assert!((p_auto_short.peak_scale - 1.0).abs() < 1e-5);
        assert!(!p_auto_short.emph_float_enabled);
        assert!(!p_auto_short.latin_char_float_enabled);
        assert_eq!(p_auto_short.latin_float_peak_dip, 0.0);

        //    - Auto-detected long word (>= 0.80s) with `glow_only()` gets glow + normal weak float (1.1..=1.6 DIP), NOT emphasis float!
        let p_auto_long = eval_lyric_unit_visual_plan_with_fx(
            &auto_long_word,
            true,
            tagged_default,
            auto_default,
            NonEmphasisLyricsEffect::None,
            true,
            false,
        );
        assert!(p_auto_long.is_emphasized);
        assert!(p_auto_long.glow_enabled);
        assert!((p_auto_long.peak_scale - 1.0).abs() < 1e-5);
        assert!(!p_auto_long.emph_float_enabled);
        assert!(p_auto_long.latin_char_float_enabled);
        assert!(
            p_auto_long.latin_float_peak_dip >= LATIN_LONG_WORD_FLOAT_PEAK_MIN_DIP - 0.01
                && p_auto_long.latin_float_peak_dip <= LATIN_LONG_WORD_FLOAT_PEAK_MAX_DIP + 0.01
        );

        // 2. Enabling scale + float on auto_fx independently does not alter tagged or normal units:
        let custom_tagged = LyricsEmphasisEffectConfig {
            glow: false,
            scale: true,
            float_lift: false,
        };
        let custom_auto = LyricsEmphasisEffectConfig::all_on();
        let p_t2 = eval_lyric_unit_visual_plan_with_fx(
            &tagged_word,
            true,
            custom_tagged,
            custom_auto,
            NonEmphasisLyricsEffect::None,
            true,
            false,
        );
        assert!(p_t2.is_emphasized);
        assert!(!p_t2.glow_enabled);
        assert!((p_t2.peak_scale - (1.0 + LyricsAnimator::EMPHASIZING_SCALE_DELTA)).abs() < 1e-4);
        assert!(!p_t2.emph_float_enabled);

        let p_a2 = eval_lyric_unit_visual_plan_with_fx(
            &auto_short_word,
            true,
            custom_tagged,
            custom_auto,
            NonEmphasisLyricsEffect::None,
            true,
            false,
        );
        assert!(p_a2.is_emphasized);
        assert!(p_a2.glow_enabled);
        assert!((p_a2.peak_scale - (1.0 + LyricsAnimator::EMPHASIZING_SCALE_DELTA)).abs() < 1e-4);
        assert!(p_a2.emph_float_enabled);
        assert!(p_a2.latin_char_float_enabled);
        assert!(p_a2.latin_float_peak_dip >= LATIN_EMPHASIS_FLOAT_PEAK_MIN_DIP - 0.01);

        // 3. When `auto_emphasis = false`, sustained-only units fall into the non-emphasized bucket:
        let p_auto_off = eval_lyric_unit_visual_plan_with_fx(
            &auto_short_word,
            false,
            tagged_default,
            custom_auto,
            NonEmphasisLyricsEffect::None,
            true,
            false,
        );
        assert!(!p_auto_off.is_emphasized);
        assert!(!p_auto_off.glow_enabled);
        assert!((p_auto_off.peak_scale - 1.0).abs() < 1e-5);
        assert!(!p_auto_off.emph_float_enabled);

        // 4. Non-emphasized unit respects `non_emph_fx`, and `reduce_motion` disables all motion/glow:
        let p_norm = eval_lyric_unit_visual_plan_with_fx(
            &normal_word,
            true,
            tagged_default,
            auto_default,
            NonEmphasisLyricsEffect::ScaleOnly,
            true,
            false,
        );
        assert!(!p_norm.is_emphasized);
        assert!(!p_norm.glow_enabled);
        assert!((p_norm.peak_scale - 1.055).abs() < 1e-4);

        let p_rm = eval_lyric_unit_visual_plan_with_fx(
            &tagged_word,
            true,
            tagged_default,
            auto_default,
            NonEmphasisLyricsEffect::Both,
            true,
            true,
        );
        assert!(!p_rm.glow_enabled);
        assert!((p_rm.peak_scale - 1.0).abs() < 1e-5);
        assert!(!p_rm.emph_float_enabled);
        assert!(!p_rm.latin_char_float_enabled);
    }

    #[test]
    fn queue_panel_spring_animates_smoothly_while_playing_and_closing_when_idle() {
        let lrc = "[00:01.00]First line\n[00:05.00]Second line\n";
        let parsed = crate::lyrics::parse_any_lyrics_file(lrc).expect("parse lrc");
        let mut lv = LyricsViewState::default();
        lv.show_lyrics = true;
        lv.show_queue = false;
        lv.center_layout_spring.snap(0.0);
        lv.queue_panel_spring.snap(0.0);

        // Playing with synced lyrics: center_layout_spring stays settled at 0.0,
        // while queue_panel_spring smoothly animates 0 -> 1 on open and 1 -> 0 on close.
        lv.show_queue = true;
        lv.step(Some(&parsed), false, "track-1", 2.0, true, 0.0, None, 720.0, 0.016, false, true);
        assert!(
            lv.queue_panel_spring.value > 0.01 && lv.queue_panel_spring.value < 0.99,
            "opening queue while playing must animate smoothly instead of snapping, got {}",
            lv.queue_panel_spring.value
        );
        assert!(lv.has_active_layout_motion());

        for _ in 0..45 {
            lv.step(Some(&parsed), false, "track-1", 2.0, true, 0.0, None, 720.0, 0.016, false, true);
        }
        assert!(
            (lv.queue_panel_spring.value - 1.0).abs() < 0.02,
            "queue_panel_spring must settle near 1.0, got {}",
            lv.queue_panel_spring.value
        );

        // Close queue while playing -> must animate back 1 -> 0 smoothly
        lv.show_queue = false;
        lv.step(Some(&parsed), false, "track-1", 2.0, true, 0.0, None, 720.0, 0.016, false, true);
        assert!(
            lv.queue_panel_spring.value > 0.05 && lv.queue_panel_spring.value < 0.98,
            "closing queue while playing must animate smoothly instead of snapping, got {}",
            lv.queue_panel_spring.value
        );
        assert!(lv.has_active_layout_motion());
        for _ in 0..45 {
            lv.step(Some(&parsed), false, "track-1", 2.0, true, 0.0, None, 720.0, 0.016, false, true);
        }
        assert!(lv.queue_panel_spring.value < 0.01);

        // Reduce motion snaps immediately
        lv.show_queue = true;
        lv.step(Some(&parsed), false, "track-1", 2.0, true, 0.0, None, 720.0, 0.016, true, true);
        assert!((lv.queue_panel_spring.value - 1.0).abs() < 1e-4);
    }

    #[test]
    fn lyrics_motion_physics_are_continuous_responsive_and_glide_into_focus() {
        // 1. CJK wave motion is C1-continuous from prog=0.0 with zero step jump at 0.02
        let (lift_0, shear_0) = eval_restrained_cjk_wave_motion(-3.2, 42.0, 0.0, false, true);
        let (lift_025, _) = eval_restrained_cjk_wave_motion(-3.2, 42.0, 0.025, false, true);
        let (lift_50, shear_50) = eval_restrained_cjk_wave_motion(-3.2, 42.0, 0.50, false, true);
        assert_eq!(lift_0, 0.0);
        assert_eq!(shear_0, 0.0);
        assert!(
            lift_025.abs() < 0.05,
            "entry lift at prog=0.025 must have no hard step jump (got {lift_025})"
        );
        assert!((lift_50 - -1.6).abs() < 0.05);
        assert!(shear_50.abs() > 0.015 && shear_50.abs() <= CJK_LOCALIZED_WAVE_MAX_SHEAR);

        // 2. Responsive char_lift spring reaches >75% of target within 200ms
        let mut sp = Spring1D::char_lift(0.0);
        sp.target = -3.2;
        for _ in 0..12 {
            sp.step(0.016);
        }
        assert!(
            sp.value < -2.4,
            "char_lift must respond promptly (~200ms) instead of crawling, got {}",
            sp.value
        );

        // 3. Line-synced incoming selected line smoothly glides from blurred -> crisp via blur_spring
        let (vec_blurred, sigma_mid) =
            eval_lyric_line_render_blur(false, false, true, false, 0.35, 1.4, false, false, false);
        assert!(!vec_blurred && (sigma_mid - 1.4).abs() < 1e-4);
        let (vec_sharp, sigma_sharp) =
            eval_lyric_line_render_blur(false, false, true, false, 0.90, 0.08, false, false, false);
        assert!(vec_sharp && sigma_sharp == 0.0);
    }

    #[test]
    fn lyrics_glyph_cluster_zero_clip_and_parity_proof() {
        use crate::d2d_renderer::lyrics_glyphs::shape_text_layout;
        use crate::d2d_renderer::LyricsFontStyle;
        use windows::core::w;
        use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, WS_EX_TOOLWINDOW, WS_POPUP,
        };

        let w_px = 960u32;
        let h_px = 220u32;
        let (hwnd, com_init) = unsafe {
            let com_init = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                w!("STATIC"),
                w!("am_light_lyrics_glyph_proof"),
                WS_POPUP,
                -32000,
                -32000,
                w_px as i32,
                h_px as i32,
                None,
                None,
                None,
                None,
            )
            .expect("CreateWindowExW");
            (hwnd, com_init)
        };
        let mut r = D2DRenderer::new(hwnd, w_px, h_px, 1.0).expect("D2DRenderer::new");
        let dump_dir = std::env::var_os("AM_LIGHT_LYRICS_GLYPH_PROOF_DIR")
            .map(std::path::PathBuf::from);
        if let Some(ref dir) = dump_dir {
            let _ = std::fs::create_dir_all(dir);
        }
        let save = |r: &D2DRenderer, name: &str| {
            if let Some(ref dir) = dump_dir {
                r.save_backbuffer_to_png(&dir.join(name))
                    .expect("save_backbuffer_to_png");
            }
        };
        let bg = Color::rgba(14, 14, 18, 1.0);
        let white = Color::rgba(255, 255, 255, 1.0);
        let dim = Color::rgba(255, 255, 255, 0.36);
        let ox = 36.0f32;
        let oy = 56.0f32;
        let font_sz = 72.0f32;
        let max_w = (w_px as f32) - 72.0;
        let all_fx = LyricsEmphasisEffectConfig {
            glow: true,
            scale: true,
            float_lift: true,
        };

        let make_line = |yrc: &str, rtl: bool, emphasize_all: bool| -> crate::lyrics::LyricLine {
            let parsed = crate::lyrics::parse_yrc_lyrics(yrc, None).expect("parse_yrc_lyrics");
            let mut line = parsed.lines.into_iter().next().expect("line");
            line.is_rtl = rtl;
            if emphasize_all {
                for u in &mut line.word_cjk_units {
                    u.is_explicit_emphasis = true;
                }
                for u in &mut line.char_units {
                    u.is_explicit_emphasis = true;
                }
            }
            line
        };

        let render_mean_abs_diff = |a: &[u8], b: &[u8]| -> (f64, u8) {
            assert_eq!(a.len(), b.len());
            let mut sum = 0u64;
            let mut max_d = 0u8;
            let mut count = 0u64;
            for (pa, pb) in a.chunks_exact(4).zip(b.chunks_exact(4)) {
                for c in 0..3 {
                    let d = pa[c].abs_diff(pb[c]);
                    sum += d as u64;
                    if d > max_d {
                        max_d = d;
                    }
                    count += 1;
                }
            }
            (sum as f64 / count.max(1) as f64, max_d)
        };

        let y_centroid = |px: &[u8], w: u32, h: u32| -> f64 {
            let mut num = 0.0f64;
            let mut den = 0.0f64;
            for y in 0..h {
                for x in 0..w {
                    let i = ((y * w + x) * 4) as usize;
                    let lum = (px[i] as f64 + px[i + 1] as f64 + px[i + 2] as f64) / 3.0;
                    let wgt = (lum - 18.0).max(0.0);
                    if wgt > 0.0 {
                        num += wgt * (y as f64);
                        den += wgt;
                    }
                }
            }
            assert!(den > 500.0, "expected visible glyph ink");
            num / den
        };

        // 1. Static parity: DrawTextLayout vs ShapedLyricLine on "You 的 Tomorrow fi" (Compact)
        {
            let line = make_line(
                "[0,4000](0,1000,0)You (1000,1000,0)的 (2000,1200,0)Tomorrow (3200,800,0)fi",
                false,
                false,
            );
            let (lay, _) = r
                .create_lyrics_text_layout_with_spacing(
                    &line.text,
                    font_sz,
                    LYRICS_LATIN_FONT_WEIGHT,
                    max_w,
                    TextAlign::Left,
                    LyricsLatinLetterSpacing::Compact,
                )
                .expect("parity layout");
            let shaped = shape_text_layout(&lay, Some(&r.dwrite)).expect("shape parity");
            assert!(!shaped.runs.is_empty());
            for run in &shaped.runs {
                assert_eq!(run.x_offsets.len(), run.glyph_ids.len() + 1);
            }
            let cells = LyricsViewState::query_unit_cells_for_layout(&lay, &line.word_cjk_units);
            let bindings =
                LyricsViewState::bind_clusters_to_units(Some(&shaped), &line.word_cjk_units, &cells);

            r.begin_draw(bg);
            r.set_lyrics_subpixel_text_mode(true);
            r.draw_text_layout_subpixel(&lay, ox, oy, white);
            r.set_lyrics_subpixel_text_mode(false);
            r.end_draw_and_present(false);
            save(&r, "01_static_parity_layout.png");
            let (_, _, px_layout) = r.readback_backbuffer_bgra().expect("readback layout");

            r.begin_draw(bg);
            r.set_lyrics_subpixel_text_mode(true);
            LyricsViewState::draw_char_sequence(
                &mut r,
                &lay,
                Some(&shaped),
                &bindings,
                true,
                font_sz,
                &line.word_cjk_units,
                &cells,
                &[],
                ox,
                oy,
                0.0,
                0.0,
                1.0,
                99.0,
                false,
                true,
                false,
                NonEmphasisLyricsEffect::None,
                false,
                all_fx,
                all_fx,
                false,
                false,
                1.0,
                white,
                dim,
            );
            r.reset_transform();
            r.set_lyrics_subpixel_text_mode(false);
            r.end_draw_and_present(false);
            save(&r, "02_static_parity_glyphs.png");
            let (_, _, px_glyphs) = r.readback_backbuffer_bgra().expect("readback glyphs");

            let (mad, max_d) = render_mean_abs_diff(&px_layout, &px_glyphs);
            let cy_diff = (y_centroid(&px_layout, w_px, h_px) - y_centroid(&px_glyphs, w_px, h_px)).abs();
            eprintln!("static parity MAD={mad:.4} max_diff={max_d} cy_diff={cy_diff:.4}");
            assert!(mad < 1.0, "static parity MAD too high: {mad}");
            assert!(cy_diff < 0.25, "static parity vertical shift too high: {cy_diff}");
        }

        // 2. Kerning pairs "You To Wave fi" under Compact & Tighter x (by_word=true/false)
        let kerning_yrc = "[0,6000](0,1600,0)You (1600,1400,0)To (3000,1600,0)Wave (4600,1400,0)fi";
        for (spacing, s_tag) in [
            (LyricsLatinLetterSpacing::Compact, "compact"),
            (LyricsLatinLetterSpacing::Tighter, "tighter"),
        ] {
            for (by_word, m_tag) in [(true, "by_word"), (false, "by_char")] {
                let line = make_line(kerning_yrc, false, true);
                let (lay, _) = r
                    .create_lyrics_text_layout_with_spacing(
                        &line.text,
                        font_sz,
                        LYRICS_LATIN_FONT_WEIGHT,
                        max_w,
                        TextAlign::Left,
                        spacing,
                    )
                    .expect("kerning layout");
                let shaped = shape_text_layout(&lay, Some(&r.dwrite)).expect("shape kerning");
                let units = line.units_for_mode(by_word);
                let cells = LyricsViewState::query_unit_cells_for_layout(&lay, units);
                let bindings = LyricsViewState::bind_clusters_to_units(Some(&shaped), units, &cells);
                let mut lifts: Vec<Spring1D> = vec![Spring1D::char_lift(0.0); units.len()];
                for (i, u) in units.iter().enumerate() {
                    if u.ch_str.starts_with('Y') || u.ch_str.starts_with('T') || u.ch_str.starts_with('W') {
                        lifts[i].value = -5.5;
                    } else if u.ch_str.starts_with('o') || u.ch_str.starts_with('a') {
                        lifts[i].value = 0.0;
                    }
                }
                // t = 0.56s hits "You" right at peak Y vs o lift/scale divergence!
                let t_mid = 0.56f64;
                r.begin_draw(bg);
                r.set_lyrics_subpixel_text_mode(true);
                LyricsViewState::draw_char_sequence(
                    &mut r,
                    &lay,
                    Some(&shaped),
                    &bindings,
                    by_word,
                    font_sz,
                    units,
                    &cells,
                    &lifts,
                    ox,
                    oy,
                    0.0,
                    0.0,
                    1.0,
                    t_mid,
                    false,
                    false,
                    true,
                    NonEmphasisLyricsEffect::Both,
                    true,
                    all_fx,
                    all_fx,
                    false,
                    true,
                    1.8,
                    white,
                    dim,
                );
                r.reset_transform();
                r.set_lyrics_subpixel_text_mode(false);
                r.end_draw_and_present(false);
                save(&r, &format!("03_kerning_{s_tag}_{m_tag}.png"));
            }
        }

        // 3. Glow pass + main pass alignment on emphasized "You Wave"
        {
            let line = make_line("[0,3200](0,1600,0)You (1600,1600,0)Wave", false, true);
            let (lay, lay_h) = r
                .create_lyrics_text_layout_with_spacing(
                    &line.text,
                    font_sz,
                    LYRICS_LATIN_FONT_WEIGHT,
                    max_w,
                    TextAlign::Left,
                    LyricsLatinLetterSpacing::Compact,
                )
                .expect("glow layout");
            let shaped = shape_text_layout(&lay, Some(&r.dwrite)).expect("shape glow");
            let units = &line.word_cjk_units;
            let cells = LyricsViewState::query_unit_cells_for_layout(&lay, units);
            let bindings = LyricsViewState::bind_clusters_to_units(Some(&shaped), units, &cells);
            let mut lifts: Vec<Spring1D> = vec![Spring1D::char_lift(0.0); units.len()];
            lifts[0].value = -4.0;
            let t_mid = 0.62f64;

            r.begin_draw(bg);
            r.set_lyrics_subpixel_text_mode(true);
            let mut baked = false;
            if let Some(pad) = r.begin_active_lyrics_glow_slot(0, max_w, lay_h.max(96.0)) {
                let (peak, has_glow, _) = LyricsViewState::bake_active_line_glyph_emission(
                    &mut r,
                    &lay,
                    Some(&shaped),
                    &bindings,
                    true,
                    font_sz,
                    units,
                    &cells,
                    &lifts,
                    pad,
                    pad,
                    t_mid,
                    3.2,
                    false,
                    1.0,
                    NonEmphasisLyricsEffect::Both,
                    true,
                    all_fx,
                    all_fx,
                    false,
                    true,
                    1.6,
                    false,
                );
                assert!(has_glow && peak > 0.05, "expected active glow emission");
                r.finish_and_bake_active_lyrics_glow_slot(0, 4.5, 0.72, 11.0, 0.65);
                baked = true;
            }
            if baked {
                r.composite_active_lyrics_glow_slot(0, ox, oy, 4.5, 0.72, 11.0, 0.65);
            }
            LyricsViewState::draw_char_sequence(
                &mut r,
                &lay,
                Some(&shaped),
                &bindings,
                true,
                font_sz,
                units,
                &cells,
                &lifts,
                ox,
                oy,
                0.0,
                0.0,
                1.0,
                t_mid,
                false,
                false,
                true,
                NonEmphasisLyricsEffect::Both,
                true,
                all_fx,
                all_fx,
                false,
                true,
                1.6,
                white,
                dim,
            );
            r.reset_transform();
            r.set_lyrics_subpixel_text_mode(false);
            r.end_draw_and_present(false);
            save(&r, "07_glow_and_main_aligned.png");
        }

        // 4. Italic overflow "You Wave fi"
        {
            let _ = r.set_lyrics_font_style(&LyricsFontStyle {
                lyrics_font_scale: 1.0,
                lyrics_font_weight: 700,
                lyrics_font_italic: true,
                lyrics_custom_font_path: String::new(),
                lyrics_custom_font_family: String::new(),
                lyrics_latin_custom_font_path: String::new(),
                lyrics_latin_custom_font_family: String::new(),
                language_fonts: Vec::new(),
            });
            let line = make_line("[0,4200](0,1600,0)You (1600,1600,0)Wave (3200,1000,0)fi", false, true);
            let (lay, _) = r
                .create_lyrics_text_layout_with_spacing(
                    &line.text,
                    font_sz,
                    LYRICS_LATIN_FONT_WEIGHT,
                    max_w,
                    TextAlign::Left,
                    LyricsLatinLetterSpacing::Compact,
                )
                .expect("italic layout");
            let shaped = shape_text_layout(&lay, Some(&r.dwrite)).expect("shape italic");
            let units = &line.word_cjk_units;
            let cells = LyricsViewState::query_unit_cells_for_layout(&lay, units);
            let bindings = LyricsViewState::bind_clusters_to_units(Some(&shaped), units, &cells);
            r.begin_draw(bg);
            r.set_lyrics_subpixel_text_mode(true);
            LyricsViewState::draw_char_sequence(
                &mut r,
                &lay,
                Some(&shaped),
                &bindings,
                true,
                font_sz,
                units,
                &cells,
                &[],
                ox,
                oy,
                0.0,
                0.0,
                1.0,
                0.56,
                false,
                false,
                true,
                NonEmphasisLyricsEffect::Both,
                true,
                all_fx,
                all_fx,
                false,
                true,
                1.8,
                white,
                dim,
            );
            r.reset_transform();
            r.set_lyrics_subpixel_text_mode(false);
            r.end_draw_and_present(false);
            save(&r, "08_italic_overflow.png");
            let _ = r.set_lyrics_font_style(&LyricsFontStyle {
                lyrics_font_scale: 1.0,
                lyrics_font_weight: 700,
                lyrics_font_italic: false,
                lyrics_custom_font_path: String::new(),
                lyrics_custom_font_family: String::new(),
                lyrics_latin_custom_font_path: String::new(),
                lyrics_latin_custom_font_family: String::new(),
                language_fonts: Vec::new(),
            });
        }

        // 5. Color Emoji line "Hello 🎵🔥 World"
        {
            let line = make_line("[0,3600](0,1000,0)Hello (1000,1400,0)🎵🔥 (2400,1200,0)World", false, true);
            let (lay, _) = r
                .create_lyrics_text_layout_with_spacing(
                    &line.text,
                    font_sz,
                    LYRICS_LATIN_FONT_WEIGHT,
                    max_w,
                    TextAlign::Left,
                    LyricsLatinLetterSpacing::Compact,
                )
                .expect("emoji layout");
            let shaped = shape_text_layout(&lay, Some(&r.dwrite)).expect("shape emoji");
            let has_color_cluster = shaped
                .runs
                .iter()
                .flat_map(|run| run.clusters.iter())
                .any(|c| c.is_color_glyph);
            assert!(has_color_cluster, "expected at least one is_color_glyph cluster for 🎵🔥");
            let units = &line.word_cjk_units;
            let cells = LyricsViewState::query_unit_cells_for_layout(&lay, units);
            let bindings = LyricsViewState::bind_clusters_to_units(Some(&shaped), units, &cells);
            r.begin_draw(bg);
            r.set_lyrics_subpixel_text_mode(true);
            LyricsViewState::draw_char_sequence(
                &mut r,
                &lay,
                Some(&shaped),
                &bindings,
                true,
                font_sz,
                units,
                &cells,
                &[],
                ox,
                oy,
                0.0,
                0.0,
                1.0,
                1.7,
                false,
                false,
                true,
                NonEmphasisLyricsEffect::Both,
                true,
                all_fx,
                all_fx,
                false,
                true,
                1.4,
                white,
                dim,
            );
            r.reset_transform();
            r.set_lyrics_subpixel_text_mode(false);
            r.end_draw_and_present(false);
            save(&r, "09_emoji_line.png");
            let (_, _, px_emoji) = r.readback_backbuffer_bgra().expect("readback emoji");
            let colorful_px = px_emoji
                .chunks_exact(4)
                .filter(|p| {
                    let mx = p[0].max(p[1]).max(p[2]);
                    let mn = p[0].min(p[1]).min(p[2]);
                    mx.saturating_sub(mn) > 28
                })
                .count();
            eprintln!("emoji colorful_px={colorful_px}");
            assert!(colorful_px > 40, "expected saturated color emoji pixels, got {colorful_px}");
        }

        // 6. RTL Arabic line "مرحبا بالعالم": bidi_level odd, static parity, and cursive-locked float
        {
            let line = make_line("[0,3200](0,1600,0)مرحبا (1600,1600,0)بالعالم", true, true);
            let (lay, _) = r
                .create_lyrics_text_layout_with_spacing(
                    &line.text,
                    font_sz,
                    LYRICS_LATIN_FONT_WEIGHT,
                    max_w,
                    TextAlign::Right,
                    LyricsLatinLetterSpacing::Compact,
                )
                .expect("rtl layout");
            let shaped = shape_text_layout(&lay, Some(&r.dwrite)).expect("shape rtl");
            let rtl_run = shaped.runs.iter().find(|run| run.is_rtl()).expect("expected RTL run");
            assert!(*rtl_run.x_offsets.last().unwrap_or(&0.0) < 0.0, "RTL x_offsets must be negative");
            let cells = LyricsViewState::query_unit_cells_for_layout(&lay, &line.word_cjk_units);
            let bindings =
                LyricsViewState::bind_clusters_to_units(Some(&shaped), &line.word_cjk_units, &cells);

            r.begin_draw(bg);
            r.set_lyrics_subpixel_text_mode(true);
            r.draw_text_layout_subpixel(&lay, ox, oy, white);
            r.set_lyrics_subpixel_text_mode(false);
            r.end_draw_and_present(false);
            let (_, _, rtl_layout_px) = r.readback_backbuffer_bgra().expect("readback rtl layout");

            r.begin_draw(bg);
            r.set_lyrics_subpixel_text_mode(true);
            LyricsViewState::draw_char_sequence(
                &mut r,
                &lay,
                Some(&shaped),
                &bindings,
                true,
                font_sz,
                &line.word_cjk_units,
                &cells,
                &[],
                ox,
                oy,
                0.0,
                0.0,
                1.0,
                99.0,
                true,
                true,
                false,
                NonEmphasisLyricsEffect::None,
                false,
                all_fx,
                all_fx,
                false,
                false,
                1.0,
                white,
                dim,
            );
            r.reset_transform();
            r.set_lyrics_subpixel_text_mode(false);
            r.end_draw_and_present(false);
            let (_, _, rtl_glyph_px) = r.readback_backbuffer_bgra().expect("readback rtl glyphs");
            let (rtl_mad, _) = render_mean_abs_diff(&rtl_layout_px, &rtl_glyph_px);
            eprintln!("rtl static parity MAD={rtl_mad:.4}");
            assert!(rtl_mad < 1.0, "RTL static parity MAD too high: {rtl_mad}");

            // Floating RTL in by_word=false with mismatched per-char lifts -> must share one word lift!
            let char_cells = LyricsViewState::query_unit_cells_for_layout(&lay, &line.char_units);
            let char_bindings =
                LyricsViewState::bind_clusters_to_units(Some(&shaped), &line.char_units, &char_cells);
            let mut char_lifts: Vec<Spring1D> = vec![Spring1D::char_lift(0.0); line.char_units.len()];
            if !char_lifts.is_empty() {
                char_lifts[0].value = -6.0;
            }
            r.begin_draw(bg);
            r.set_lyrics_subpixel_text_mode(true);
            LyricsViewState::draw_char_sequence(
                &mut r,
                &lay,
                Some(&shaped),
                &char_bindings,
                false,
                font_sz,
                &line.char_units,
                &char_cells,
                &char_lifts,
                ox,
                oy,
                0.0,
                0.0,
                1.0,
                0.8,
                true,
                false,
                true,
                NonEmphasisLyricsEffect::Both,
                true,
                all_fx,
                all_fx,
                false,
                true,
                1.4,
                white,
                dim,
            );
            r.reset_transform();
            r.set_lyrics_subpixel_text_mode(false);
            r.end_draw_and_present(false);
            save(&r, "10_rtl_arabic.png");
        }

        // 7. Subpixel vertical motion continuity (zero 1px stair-step snapping)
        {
            let line = make_line("[0,2000](0,2000,0)You", false, false);
            let (lay, _) = r
                .create_lyrics_text_layout_with_spacing(
                    &line.text,
                    font_sz,
                    LYRICS_LATIN_FONT_WEIGHT,
                    max_w,
                    TextAlign::Left,
                    LyricsLatinLetterSpacing::Compact,
                )
                .expect("subpixel layout");
            let shaped = shape_text_layout(&lay, Some(&r.dwrite)).expect("shape subpixel");
            let cells = LyricsViewState::query_unit_cells_for_layout(&lay, &line.word_cjk_units);
            let bindings =
                LyricsViewState::bind_clusters_to_units(Some(&shaped), &line.word_cjk_units, &cells);
            let mut prev_cy = f64::INFINITY;
            for step in 0..=4 {
                let lift = -(step as f32) * 0.25;
                let mut lifts = vec![Spring1D::char_lift(0.0); line.word_cjk_units.len()];
                lifts[0].value = lift;
                r.begin_draw(bg);
                r.set_lyrics_subpixel_text_mode(true);
                LyricsViewState::draw_char_sequence(
                    &mut r,
                    &lay,
                    Some(&shaped),
                    &bindings,
                    true,
                    font_sz,
                    &line.word_cjk_units,
                    &cells,
                    &lifts,
                    ox,
                    oy,
                    0.0,
                    0.0,
                    1.0,
                    99.0,
                    false,
                    false,
                    false,
                    NonEmphasisLyricsEffect::None,
                    false,
                    all_fx,
                    all_fx,
                    false,
                    false,
                    1.0,
                    white,
                    dim,
                );
                r.reset_transform();
                r.set_lyrics_subpixel_text_mode(false);
                r.end_draw_and_present(false);
                let (_, _, px) = r.readback_backbuffer_bgra().expect("readback subpixel");
                let cy = y_centroid(&px, w_px, h_px);
                assert!(
                    cy < prev_cy - 0.05,
                    "subpixel lift {lift} did not advance smoothly: prev={prev_cy:.4}, cur={cy:.4}"
                );
                prev_cy = cy;
            }
        }

        assert_eq!(r.total_d2d_end_draw_errors(), 0, "zero D2D EndDraw errors");
        drop(r);
        unsafe {
            let _ = DestroyWindow(hwnd);
            if com_init {
                CoUninitialize();
            }
        }
    }
}
