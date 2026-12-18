use once_cell::sync::Lazy;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct LyricSyllable {
    pub text: String,
    pub start_sec: f64,
    pub end_sec: f64,
    /// UTF-16 code unit start index within parent line's `text` (for DirectWrite HitTestTextRange)
    pub utf16_start: u32,
    /// UTF-16 code unit length
    pub utf16_len: u32,
    /// True if this syllable is a sustained/emphasized vocal note (auto or explicit)
    pub is_sustained: bool,
    /// True ONLY when TTML/source explicitly marked emphasis (italic/bold/emphasis)
    #[serde(default)]
    pub is_explicit_emphasis: bool,
}

/// Piecewise syllable timing keyframe within a merged multi-syllable `LyricCharUnit`
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
pub struct LyricSubSpan {
    pub frac_start: f32,
    pub frac_end: f32,
    pub start_sec: f64,
    pub end_sec: f64,
}

/// Three-tier vertical lift / float distance scale for active lyrics.
/// `Large` (`1.00×`, default) preserves the exact current release maximum lift distance;
/// `Medium` (`0.70×`) and `Small` (`0.40×`) proportionally tone down all active glyph/word lift.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum LyricsLiftDistance {
    Small,
    Medium,
    #[default]
    Large,
}

impl LyricsLiftDistance {
    pub const fn all() -> [Self; 3] {
        [Self::Small, Self::Medium, Self::Large]
    }

    #[inline]
    pub const fn scale(self) -> f32 {
        match self {
            Self::Small => 0.40,
            Self::Medium => 0.70,
            Self::Large => 1.00,
        }
    }

    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Small => "轻柔",
            Self::Medium => "适中",
            Self::Large => "明显",
        }
    }
}

/// How non-emphasized lyrics (normal words/characters without TTML emphasis or sustained duration)
/// behave while active: by default they lift gently upward and sweep cleanly without glow or zoom.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum NonEmphasisLyricsEffect {
    #[default]
    None,
    GlowOnly,
    ScaleOnly,
    Both,
}

impl NonEmphasisLyricsEffect {
    #[inline]
    pub fn glow(self) -> bool {
        matches!(self, Self::GlowOnly | Self::Both)
    }

    #[inline]
    pub fn scale(self) -> bool {
        matches!(self, Self::ScaleOnly | Self::Both)
    }

    pub fn label_zh(self) -> &'static str {
        match self {
            Self::None => "关闭（默认）",
            Self::GlowOnly => "仅发光",
            Self::ScaleOnly => "仅放大",
            Self::Both => "发光 + 放大",
        }
    }
}

/// Independent visual effect controls for emphasized lyrics units (explicitly tagged TTML emphasis
/// vs. auto-detected sustained emphasis).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct LyricsEmphasisEffectConfig {
    pub glow: bool,
    pub scale: bool,
    pub float_lift: bool,
}

impl Default for LyricsEmphasisEffectConfig {
    fn default() -> Self {
        Self::all_on()
    }
}

impl LyricsEmphasisEffectConfig {
    #[inline]
    pub const fn all_on() -> Self {
        Self {
            glow: true,
            scale: true,
            float_lift: true,
        }
    }

    #[inline]
    pub const fn glow_only() -> Self {
        Self {
            glow: true,
            scale: false,
            float_lift: false,
        }
    }

    #[inline]
    pub const fn none() -> Self {
        Self {
            glow: false,
            scale: false,
            float_lift: false,
        }
    }

    /// Compact 3-bit flag encoding (`bit0=glow, bit1=scale, bit2=float_lift`) for glow cache keys.
    #[inline]
    pub const fn to_bits(self) -> u8 {
        (self.glow as u8) | ((self.scale as u8) << 1) | ((self.float_lift as u8) << 2)
    }
}

/// Per-character (`字`) or per-word timing & UTF-16 glyph slice subdivided from `LyricSyllable`
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct LyricCharUnit {
    pub ch_str: String,
    pub start_sec: f64,
    pub end_sec: f64,
    pub word_dur_sec: f64,
    pub utf16_start: u32,
    pub utf16_len: u32,
    pub is_sustained: bool,
    #[serde(default)]
    pub is_explicit_emphasis: bool,
    #[serde(default)]
    pub sub_spans: Vec<LyricSubSpan>,
    /// Enclosing word start timestamp (seconds); populated in both `word_cjk_units` and
    /// `char_units` so `lyrics_latin_long_word_float` stays decoupled from `lyrics_latin_by_word`.
    #[serde(default)]
    pub parent_word_start_sec: f64,
    /// Enclosing word end timestamp (seconds).
    #[serde(default)]
    pub parent_word_end_sec: f64,
    /// 0-based character index within the enclosing word (`0` for whole-word / single-char units).
    #[serde(default)]
    pub word_char_idx: u16,
    /// Number of non-whitespace characters in the enclosing word.
    #[serde(default)]
    pub word_char_count: u16,
    /// Number of non-CJK alphanumeric characters in the enclosing word (`>= 2` for multi-char Latin words).
    #[serde(default)]
    pub word_alnum_count: u16,
}

pub const SLOW_NON_EMPH_MIN_DUR_SEC: f64 = 0.55;
pub const SLOW_NON_EMPH_MAX_SPEED_DIP_PER_SEC: f32 = 160.0;

#[inline]
pub fn should_use_frontier_lift(is_emphasized: bool, dur_sec: f64, unit_width_dip: f32) -> bool {
    if is_emphasized {
        return true;
    }
    if dur_sec < SLOW_NON_EMPH_MIN_DUR_SEC {
        return false;
    }
    let speed = unit_width_dip.max(1.0) / (dur_sec as f32).max(0.05);
    speed <= SLOW_NON_EMPH_MAX_SPEED_DIP_PER_SEC
}

#[inline]
pub fn eval_frontier_lift_weight(local_u: f32, prog: f32, is_rtl: bool) -> f32 {
    if prog <= 0.002 {
        return 0.0;
    }
    if prog >= 0.996 {
        return 1.0;
    }
    let u = if is_rtl { 1.0 - local_u } else { local_u }.clamp(0.0, 1.0);
    let p = prog.clamp(0.0, 1.0);
    let half_w = 0.22f32;
    let f = p * 1.24 - 0.12 * (1.0 - p);
    let x = ((f - u + half_w) / (half_w * 2.0)).clamp(0.0, 1.0);
    let s = x * x * (3.0 - 2.0 * x);
    let onset = (p / 0.08).clamp(0.0, 1.0);
    (s * onset).clamp(0.0, 1.0)
}

/// Computes continuous zero-tear elastic vertical lift & shear `(center_lift, shear_m12)` for a
/// single glyph (e.g. a Chinese/CJK character) sweeping through the highlight frontier so the
/// leading edge lifts smoothly ahead of the trailing edge without ever slicing the glyph strokes.
#[inline]
pub fn eval_frontier_wave_shear(lift_y: f32, glyph_w: f32, prog: f32, is_rtl: bool) -> (f32, f32) {
    if prog <= 0.002 {
        return (0.0, 0.0);
    }
    if prog >= 0.996 {
        return (lift_y, 0.0);
    }
    let w_l = eval_frontier_lift_weight(0.0, prog, is_rtl);
    let w_r = eval_frontier_lift_weight(1.0, prog, is_rtl);
    let y_l = lift_y * w_l;
    let y_r = lift_y * w_r;
    let center_lift = 0.5 * (y_l + y_r);
    let shear_m12 = ((y_r - y_l) / glyph_w.max(12.0)).clamp(-0.14, 0.14);
    (center_lift, shear_m12)
}

#[inline]
pub fn eval_frontier_scale_delta(local_u: f32, prog: f32, max_delta: f32, is_rtl: bool) -> f32 {
    if prog <= 0.002 || prog >= 0.998 || max_delta <= 0.0001 {
        return 0.0;
    }
    let u = if is_rtl { 1.0 - local_u } else { local_u }.clamp(0.0, 1.0);
    let p = prog.clamp(0.0, 1.0);
    let dist = u - p;
    let sigma = 0.26f32;
    let bump = (-0.5 * (dist / sigma) * (dist / sigma)).exp();
    let entry_env = (p / 0.08).clamp(0.0, 1.0);
    let exit_env = ((1.0 - p) / 0.10).clamp(0.0, 1.0);
    max_delta * bump * entry_env.min(exit_env)
}

/// Stroke-density glow attenuation factor for CJK (Chinese Hanzi / Japanese Kanji & Kana / Hangul)
/// vs. Latin scripts: dense ideographs pack ~3× more bright ink area inside a cell than thin Latin
/// glyphs, so scaling emission keeps CJK halos refined & readable without washing out inner strokes.
#[inline]
pub fn cjk_glow_density_scale(s: &str) -> f32 {
    let mut sum = 0.0f32;
    let mut cnt = 0usize;
    for ch in s.chars() {
        if ch.is_whitespace() {
            continue;
        }
        let u = ch as u32;
        let w = if (0x3400..=0x4DBF).contains(&u)
            || (0x4E00..=0x9FFF).contains(&u)
            || (0xF900..=0xFAFF).contains(&u)
            || (0x20000..=0x2FA1F).contains(&u)
        {
            0.46
        } else if (0x3040..=0x30FF).contains(&u)
            || (0x31F0..=0x31FF).contains(&u)
            || (0xAC00..=0xD7AF).contains(&u)
            || (0xFF65..=0xFF9F).contains(&u)
        {
            0.58
        } else {
            1.0
        };
        sum += w;
        cnt += 1;
    }
    if cnt == 0 {
        1.0
    } else {
        (sum / (cnt as f32)).clamp(0.42, 1.0)
    }
}

/// Computes `(body_alpha, frontier_peak_alpha, tail_decay)` for a glowing unit:
/// - During sweep (`prog < 0.996`), swept body glow is weakened (`body_base`) while the highlight
///   frontier peaks sharply (`peak_base`).
/// - When `end_hold_glow == true` and the unit rests at word end (`is_holding_at_word_end`),
///   body glow gradually rises toward `frontier_peak_alpha`.
/// - When `end_hold_glow == false`, the whole word does NOT surge brighter when resting at word end;
///   it remains subdued at `body_base` while the frontier peak gently relaxes.
/// - Once moving past the word hold window, `decay_sec` smoothly attenuates glow to `0.0`.
#[inline]
pub fn eval_frontier_glow_profile_ex(
    prog: f32,
    hold_after_end_sec: f32,
    decay_sec: f32,
    is_holding_at_word_end: bool,
    is_emphasized: bool,
    dur_factor: f32,
    end_hold_glow: bool,
) -> (f32, f32, f32) {
    if prog <= 0.002 {
        return (0.0, 0.0, 0.0);
    }
    let df = dur_factor.clamp(0.0, 1.0);
    let peak_base = if is_emphasized {
        0.58 + 0.20 * df
    } else {
        0.40
    };
    let body_base = if is_emphasized {
        0.34 + 0.14 * df
    } else {
        0.24
    };
    // Target body glow reached seamlessly by the time the frontier arrives at word end (~78% of frontier peak)
    let body_at_end = if end_hold_glow {
        (peak_base * 0.78).max(body_base)
    } else {
        body_base
    };

    if prog < 0.996 {
        let entry = (prog / 0.08).clamp(0.0, 1.0);
        let bell = 0.86 + 0.14 * (prog * std::f32::consts::PI).sin().max(0.0);
        let env = entry * bell;
        let swept_body = if end_hold_glow {
            let ramp_t = ((prog - 0.25) / 0.75).clamp(0.0, 1.0);
            let ramp = ramp_t * ramp_t * (3.0 - 2.0 * ramp_t);
            body_base + (body_at_end - body_base) * ramp
        } else {
            body_base
        };
        return (
            (swept_body * env).clamp(0.0, 1.0),
            (peak_base * env).clamp(0.0, 1.0),
            1.0,
        );
    }

    if !end_hold_glow {
        let relax_t = (hold_after_end_sec.max(0.0) / 0.32).clamp(0.0, 1.0);
        let relax = relax_t * relax_t * (3.0 - 2.0 * relax_t);
        let held_body = body_base * (1.0 - 0.20 * relax);
        let held_peak = peak_base + (held_body - peak_base) * relax;
        if is_holding_at_word_end {
            return (held_body.clamp(0.0, 1.0), held_peak.clamp(0.0, 1.0), 1.0);
        } else {
            let after = (1.0 - decay_sec.max(0.0) / 0.34).clamp(0.0, 1.0);
            let tail_decay = after * after;
            return (
                (held_body * tail_decay).clamp(0.0, 1.0),
                (held_peak * tail_decay).clamp(0.0, 1.0),
                tail_decay,
            );
        }
    }

    // Gentle, organic final rise from `body_at_end` (~78% peak) up to `peak_base` when resting at word end
    let rise_t = (hold_after_end_sec.max(0.0) / 0.42).clamp(0.0, 1.0);
    let rise = rise_t * rise_t * (3.0 - 2.0 * rise_t);
    let body_held = body_at_end + (peak_base - body_at_end) * rise;
    if is_holding_at_word_end {
        (body_held.clamp(0.0, 1.0), peak_base.clamp(0.0, 1.0), 1.0)
    } else {
        let after = (1.0 - decay_sec.max(0.0) / 0.34).clamp(0.0, 1.0);
        let tail_decay = after * after;
        (
            (body_held * tail_decay).clamp(0.0, 1.0),
            (peak_base * tail_decay).clamp(0.0, 1.0),
            tail_decay,
        )
    }
}

#[inline]
pub fn eval_frontier_glow_profile(
    prog: f32,
    hold_after_end_sec: f32,
    decay_sec: f32,
    is_holding_at_word_end: bool,
    is_emphasized: bool,
    dur_factor: f32,
) -> (f32, f32, f32) {
    eval_frontier_glow_profile_ex(
        prog,
        hold_after_end_sec,
        decay_sec,
        is_holding_at_word_end,
        is_emphasized,
        dur_factor,
        true,
    )
}

impl LyricCharUnit {
    #[inline]
    pub fn is_emphasized(&self, auto_detect: bool) -> bool {
        if auto_detect {
            self.is_sustained
        } else {
            self.is_explicit_emphasis
        }
    }

    /// Returns the total duration (seconds) of this unit's enclosing word (matching parent word
    /// duration in both `lyrics_latin_by_word = true` and `lyrics_latin_by_word = false` modes).
    #[inline]
    pub fn effective_word_dur_sec(&self) -> f64 {
        let parent_span = if self.parent_word_end_sec > self.parent_word_start_sec {
            self.parent_word_end_sec - self.parent_word_start_sec
        } else {
            0.0
        };
        let own_span = (self.end_sec - self.start_sec).max(0.0);
        self.word_dur_sec.max(parent_span).max(own_span)
    }

    /// Normalized `[0.0 .. 1.0]` intra-word horizontal position for single-character units.
    #[inline]
    pub fn word_local_u(&self) -> f32 {
        if self.word_char_count <= 1 {
            0.5
        } else {
            (((self.word_char_idx as f32) + 0.5) / (self.word_char_count as f32)).clamp(0.0, 1.0)
        }
    }

    /// Sweep progress `[0.0 .. 1.0]` across the enclosing parent word at `t_sec` (used in
    /// single-character mode when `lyrics_latin_by_word == false` so Latin long-word float
    /// follows the exact same staggered wave curve across all letters of the parent word).
    #[inline]
    pub fn parent_word_sweep_progress(&self, t_sec: f64) -> f32 {
        if self.word_char_count <= 1 || self.parent_word_end_sec <= self.parent_word_start_sec {
            return self.sweep_progress(t_sec);
        }
        if t_sec <= self.parent_word_start_sec {
            return 0.0;
        }
        if t_sec >= self.parent_word_end_sec {
            return 1.0;
        }
        if self.sub_spans.len() > 1 {
            return self.sweep_progress(t_sec);
        }
        let dur = (self.parent_word_end_sec - self.parent_word_start_sec).max(0.025);
        ((t_sec - self.parent_word_start_sec) / dur).clamp(0.0, 1.0) as f32
    }

    /// Computes `[0.0 .. 1.0]` karaoke sweep progress at `t_sec`, preserving exact piecewise
    /// syllable timing inside merged multi-syllable English words!
    #[inline]
    pub fn sweep_progress(&self, t_sec: f64) -> f32 {
        if t_sec <= self.start_sec {
            return 0.0;
        }
        if t_sec >= self.end_sec {
            return 1.0;
        }
        if self.sub_spans.len() > 1 {
            for seg in &self.sub_spans {
                if t_sec < seg.start_sec {
                    return seg.frac_start.clamp(0.0, 1.0);
                }
                if t_sec <= seg.end_sec {
                    let dur = (seg.end_sec - seg.start_sec).max(0.012);
                    let local = ((t_sec - seg.start_sec) / dur).clamp(0.0, 1.0) as f32;
                    return (seg.frac_start + (seg.frac_end - seg.frac_start) * local)
                        .clamp(0.0, 1.0);
                }
            }
            return 1.0;
        }
        let dur = (self.end_sec - self.start_sec).max(0.025);
        ((t_sec - self.start_sec) / dur).clamp(0.0, 1.0) as f32
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct LyricLine {
    pub start_sec: f64,
    pub end_sec: f64,
    pub text: String,
    /// BCP-47 language for this line when supplied by TTML.
    #[serde(default)]
    pub language: Option<String>,
    /// Sorted UTF-16 start, length and language of inline TTML spans in the final text.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub language_spans: Vec<(u32, u32, String)>,
    pub syllables: Vec<LyricSyllable>,
    /// CJK per-character (`字`) + Latin/English per-word (`word`) units (default mode!)
    #[serde(default)]
    pub word_cjk_units: Vec<LyricCharUnit>,
    /// All-scripts per-character units (used when English per-word switch is turned OFF)
    #[serde(default)]
    pub char_units: Vec<LyricCharUnit>,
    pub has_word_sync: bool,
    pub bg_text: Option<String>,
    pub bg_syllables: Vec<LyricSyllable>,
    #[serde(default)]
    pub bg_word_cjk_units: Vec<LyricCharUnit>,
    #[serde(default)]
    pub bg_char_units: Vec<LyricCharUnit>,
    pub translation: Option<String>,
    /// BCP-47 language for the translation when supplied by the source.
    #[serde(default)]
    pub translation_language: Option<String>,
    #[serde(default)]
    pub romaji: Option<String>,
    pub is_duet_secondary: bool,
    pub is_rtl: bool,
}

impl LyricLine {
    #[inline]
    pub fn units_for_mode(&self, latin_by_word: bool) -> &[LyricCharUnit] {
        if latin_by_word && !self.word_cjk_units.is_empty() {
            &self.word_cjk_units
        } else {
            &self.char_units
        }
    }

    #[inline]
    pub fn bg_units_for_mode(&self, latin_by_word: bool) -> &[LyricCharUnit] {
        if latin_by_word && !self.bg_word_cjk_units.is_empty() {
            &self.bg_word_cjk_units
        } else {
            &self.bg_char_units
        }
    }

    /// Returns the `[start_sec, end_sec]` time span of attached timed background vocals (`x-bg`), if any.
    #[inline]
    pub fn bg_time_range(&self) -> Option<(f64, f64)> {
        let mut min_s = f64::INFINITY;
        let mut max_e = f64::NEG_INFINITY;
        if !self.bg_syllables.is_empty() {
            for s in &self.bg_syllables {
                if s.start_sec.is_finite() && s.end_sec.is_finite() {
                    min_s = min_s.min(s.start_sec);
                    max_e = max_e.max(s.end_sec);
                }
            }
        } else {
            for u in &self.bg_word_cjk_units {
                if u.start_sec.is_finite() && u.end_sec.is_finite() {
                    min_s = min_s.min(u.start_sec);
                    max_e = max_e.max(u.end_sec);
                }
            }
            for u in &self.bg_char_units {
                if u.start_sec.is_finite() && u.end_sec.is_finite() {
                    min_s = min_s.min(u.start_sec);
                    max_e = max_e.max(u.end_sec);
                }
            }
        }
        if min_s.is_finite() && max_e.is_finite() && max_e > min_s {
            Some((min_s, max_e))
        } else {
            None
        }
    }

    /// Returns the earliest active vocal start timestamp (seconds), including any lead-in `x-bg`.
    #[inline]
    pub fn vocal_start_sec(&self) -> f64 {
        match self.bg_time_range() {
            Some((bg_start, _)) => self.start_sec.min(bg_start),
            None => self.start_sec,
        }
    }

    /// Returns the full active vocal end timestamp (seconds) covering BOTH main vocal and attached `x-bg`.
    #[inline]
    pub fn vocal_end_sec(&self) -> f64 {
        match self.bg_time_range() {
            Some((_, bg_end)) => self.end_sec.max(bg_end),
            None => self.end_sec,
        }
    }

    /// Returns the end timestamp (seconds) of the line's main vocal, excluding any trailing `x-bg` tail.
    #[inline]
    pub fn main_end_sec(&self) -> f64 {
        if self.bg_text.is_some() || !self.bg_syllables.is_empty() {
            if let Some(main_last_end) = self
                .syllables
                .iter()
                .filter(|s| s.end_sec.is_finite())
                .map(|s| s.end_sec)
                .reduce(f64::max)
            {
                let vocal_end = self.vocal_end_sec();
                if vocal_end > main_last_end + 0.05 {
                    return main_last_end.max(self.start_sec);
                }
            }
        }
        self.end_sec
    }

    /// Returns `true` while attached background vocals (`x-bg`) are actively singing at `t_sec`.
    #[inline]
    pub fn is_bg_active_at(&self, t_sec: f64) -> bool {
        if let Some((bg_start, bg_end)) = self.bg_time_range() {
            t_sec >= bg_start && t_sec < bg_end
        } else if self.bg_text.is_some() {
            let main_end = self.main_end_sec();
            let vocal_end = self.vocal_end_sec();
            vocal_end > main_end + 0.05 && t_sec >= main_end && t_sec < vocal_end
        } else {
            false
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ParsedLyrics {
    pub source_name: String,
    pub is_syllable_synced: bool,
    pub lines: Vec<LyricLine>,
    pub songwriters: Vec<String>,
    #[serde(default)]
    pub source_lang: Option<String>,
}

impl ParsedLyrics {
    /// Deterministic 64-bit FNV-1a fingerprint covering source, sync granularity, all line texts,
    /// translations, backing vocals, and millisecond timestamps so source switches & edits
    /// always invalidate layout/bitmap/animator caches cleanly.
    pub fn content_hash(&self) -> u64 {
        #[inline]
        fn mix_bytes(h: &mut u64, bytes: &[u8]) {
            for &b in bytes {
                *h ^= b as u64;
                *h = h.wrapping_mul(0x0100_0000_01b3);
            }
            *h ^= 0xff;
            *h = h.wrapping_mul(0x0100_0000_01b3);
        }
        #[inline]
        fn mix_u64(h: &mut u64, v: u64) {
            mix_bytes(h, &v.to_le_bytes());
        }

        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        mix_bytes(&mut h, self.source_name.as_bytes());
        if let Some(ref lang) = self.source_lang {
            mix_bytes(&mut h, lang.as_bytes());
        }
        mix_u64(&mut h, self.is_syllable_synced as u64);
        mix_u64(&mut h, self.lines.len() as u64);
        for line in &self.lines {
            mix_u64(&mut h, (line.start_sec * 1000.0).round() as i64 as u64);
            mix_u64(&mut h, (line.end_sec * 1000.0).round() as i64 as u64);
            let flags = (line.has_word_sync as u64)
                | ((line.is_duet_secondary as u64) << 1)
                | ((line.is_rtl as u64) << 2);
            mix_u64(&mut h, flags);
            mix_bytes(&mut h, line.text.as_bytes());
            if let Some(tag) = &line.language {
                mix_bytes(&mut h, tag.as_bytes());
            }
            if let Some(tag) = &line.translation_language {
                mix_bytes(&mut h, b"tr-lang");
                mix_bytes(&mut h, tag.as_bytes());
            }
            for (start, len, tag) in &line.language_spans {
                mix_u64(&mut h, *start as u64);
                mix_u64(&mut h, *len as u64);
                mix_bytes(&mut h, tag.as_bytes());
            }
            if let Some(ref bg) = line.bg_text {
                mix_bytes(&mut h, bg.as_bytes());
            }
            if let Some(ref tr) = line.translation {
                mix_bytes(&mut h, tr.as_bytes());
            }
            if let Some(ref rom) = line.romaji {
                mix_bytes(&mut h, b"rom:");
                mix_bytes(&mut h, rom.as_bytes());
            }
            mix_u64(&mut h, line.syllables.len() as u64);
            if let Some(first_s) = line.syllables.first() {
                mix_u64(&mut h, (first_s.start_sec * 1000.0).round() as i64 as u64);
            }
            if let Some(last_s) = line.syllables.last() {
                mix_u64(&mut h, (last_s.end_sec * 1000.0).round() as i64 as u64);
            }
            mix_u64(&mut h, line.bg_syllables.len() as u64);
            if let Some(first_bg) = line.bg_syllables.first() {
                mix_u64(&mut h, (first_bg.start_sec * 1000.0).round() as i64 as u64);
            }
            if let Some(last_bg) = line.bg_syllables.last() {
                mix_u64(&mut h, (last_bg.end_sec * 1000.0).round() as i64 as u64);
            }
        }
        h
    }
}

/// Exact 2nd-order mass-spring-damper ODE matching `UISpringTimingParameters(mass:stiffness:damping:)`
#[derive(Clone, Copy, Debug)]
pub struct Spring1D {
    pub value: f32,
    pub velocity: f32,
    pub target: f32,
    pub mass: f32,
    pub stiffness: f32,
    pub damping: f32,
}

impl Spring1D {
    pub const fn new(initial: f32, mass: f32, stiffness: f32, damping: f32) -> Self {
        Self {
            value: initial,
            velocity: 0.0,
            target: initial,
            mass,
            stiffness,
            damping,
        }
    }

    /// Maximum physics substep (<= 1/250s) for unconditional stability across 4..240+ Hz.
    pub const MAX_SUBSTEP_SEC: f32 = 0.004;
    /// Large frame-stall threshold (`> 250ms`) above which stale pre-stall velocity is damped
    /// and the spring relaxes analytically with critical damping (zero overshoot/spasm).
    pub const HITCH_DT_THRESHOLD_SEC: f32 = 0.25;

    /// Fluid line-scroll spring (`(1.0, 92.0, 19.2)`, zeta ≈ 1.00 — strictly monotonic cushion settle)
    pub const fn line_change(initial: f32) -> Self {
        Self::new(initial, 1.0, 92.0, 19.2)
    }

    /// `SyncedLyricsViewController.Specs.liftSpringTimingParameters()` -> (1.0, 14.0, 7.0)
    pub const fn syllable_lift(initial: f32) -> Self {
        Self::new(initial, 1.0, 14.0, 7.0)
    }

    /// Responsive per-character (`字`) float spring (`(1.0, 135.0, 18.2)`, zeta ≈ 0.783 — buoyant ~190ms rise)
    pub const fn char_lift(initial: f32) -> Self {
        Self::new(initial, 1.0, 135.0, 18.2)
    }

    /// `SyncedLyricsViewController.Specs.highlightSpringTimingParameters(highlighted:)`
    pub fn set_highlight_pressed(&mut self, pressed: bool) {
        if pressed {
            self.mass = 1.0;
            self.stiffness = 322.0;
            self.damping = 24.0;
            self.target = 0.95; // Specs.touchDownTransform = scale(0.95, 0.95)
        } else {
            self.mass = 2.0;
            self.stiffness = 300.0;
            self.damping = 50.0;
            self.target = 1.0;
        }
    }

    pub fn snap(&mut self, val: f32) {
        self.value = val;
        self.target = val;
        self.velocity = 0.0;
    }

    pub fn step(&mut self, dt_sec: f32) {
        if !self.target.is_finite() {
            self.target = 0.0;
        }
        if !self.value.is_finite() || !self.velocity.is_finite() {
            self.snap(self.target);
            return;
        }
        if !dt_sec.is_finite() || dt_sec <= 0.0 {
            return;
        }
        if (self.value - self.target).abs() < 1e-4 && self.velocity.abs() < 1e-3 {
            self.value = self.target;
            self.velocity = 0.0;
            return;
        }

        let inv_m = 1.0 / self.mass.max(0.05);
        let omega = (self.stiffness.max(1.0) * inv_m).sqrt();

        // Large frame stall / hitch (`dt > 0.25s`, e.g. 300ms-2000ms GC/IO/GPU stutter):
        // Kill stale pre-stall momentum and relax via exact analytical critically-damped decay
        // so the spring converges monotonically toward `target` with zero overshoot or whip-back!
        if dt_sec > Self::HITCH_DT_THRESHOLD_SEC {
            let t = dt_sec.min(2.0);
            let e = self.value - self.target;
            let exp_term = (-omega * t).exp();
            let decay = (1.0 + omega * t) * exp_term;
            self.value = self.target + e * decay;
            self.velocity = (-omega * omega * e * t * exp_term).clamp(-20_000.0, 20_000.0);
            if (self.value - self.target).abs() < 1e-4 && self.velocity.abs() < 1e-3 {
                self.value = self.target;
                self.velocity = 0.0;
            }
            return;
        }

        // Fixed sub-stepping covering 4..240+ FPS (including 15-25 FPS low-end hardware without
        // slow-motion truncation or semi-implicit Euler divergence even for k=420 springs!).
        let max_h = (0.25 / omega.max(1.0)).min(Self::MAX_SUBSTEP_SEC);
        let steps = ((dt_sec / max_h).ceil() as usize).clamp(1, 128);
        let h = dt_sec / (steps as f32);
        for _ in 0..steps {
            let force = -self.stiffness * (self.value - self.target) - self.damping * self.velocity;
            self.velocity = (self.velocity + force * inv_m * h).clamp(-20_000.0, 20_000.0);
            self.value += self.velocity * h;
        }
        if (self.value - self.target).abs() < 1e-4 && self.velocity.abs() < 1e-3 {
            self.value = self.target;
            self.velocity = 0.0;
        }
    }

    pub fn is_settled(&self) -> bool {
        (self.value - self.target).abs() < 0.05 && self.velocity.abs() < 0.15
    }

    #[inline]
    pub fn is_settled_norm(&self) -> bool {
        (self.value - self.target).abs() < 0.002 && self.velocity.abs() < 0.012
    }
}

/// Per-line runtime physics state implementing `SyncedLyricsViewController.Specs`
#[derive(Clone, Debug)]
pub struct LineAnimState {
    pub y_spring: Spring1D,
    pub pending_target_y: f32,
    pub stagger_delay_rem: f32,
    pub scale_spring: Spring1D,
    pub press_spring: Spring1D,
    pub active_blend: Spring1D,
    pub blur_spring: Spring1D,
    pub syllable_lifts: Vec<Spring1D>,
    pub bg_syllable_lifts: Vec<Spring1D>,
    pub char_lifts: Vec<Spring1D>,
    pub bg_char_lifts: Vec<Spring1D>,
    pub has_active_lifts: bool,
    pub measured_height: f32,
    /// Per-line monotonic playhead high-water mark (`< 0.80s` non-seek anti-jitter clamp)
    pub max_word_t: f64,
}

impl LineAnimState {
    pub fn new(
        initial_y: f32,
        syllable_count: usize,
        bg_syllable_count: usize,
        char_count: usize,
        bg_char_count: usize,
    ) -> Self {
        Self {
            y_spring: Spring1D::line_change(initial_y),
            pending_target_y: initial_y,
            stagger_delay_rem: 0.0,
            scale_spring: Spring1D::new(LyricsAnimator::DESELECTED_SCALE, 1.0, 108.0, 17.5),
            press_spring: Spring1D::new(1.0, 2.0, 300.0, 50.0),
            // Smooth lightly-damped active blend & blur springs so lines glide organically into focus
            active_blend: Spring1D::new(0.0, 1.0, 115.0, 18.8),
            blur_spring: Spring1D::new(0.0, 1.0, 122.0, 20.4),
            syllable_lifts: vec![Spring1D::syllable_lift(0.0); syllable_count],
            bg_syllable_lifts: vec![Spring1D::syllable_lift(0.0); bg_syllable_count],
            char_lifts: vec![Spring1D::char_lift(0.0); char_count],
            bg_char_lifts: vec![Spring1D::char_lift(0.0); bg_char_count],
            has_active_lifts: false,
            measured_height: 64.0,
            max_word_t: -1.0,
        }
    }

    #[inline]
    pub fn clamped_word_time(&self, candidate_t: f64) -> f64 {
        if self.max_word_t >= 0.0
            && candidate_t < self.max_word_t
            && (self.max_word_t - candidate_t) < 0.80
        {
            self.max_word_t
        } else {
            candidate_t
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct InterludeDotsState {
    pub visible: bool,
    pub after_line_idx: Option<usize>, // None = intro before line 0
    pub progress: f32,                 // 0.0 .. 1.0
    pub scale_alpha: f32,              // 0.0 .. 1.0 entrance/exit envelope
}

impl Default for InterludeDotsState {
    fn default() -> Self {
        Self {
            visible: false,
            after_line_idx: None,
            progress: 0.0,
            scale_alpha: 0.0,
        }
    }
}

/// Complete `SyncedLyricsViewController.Specs` physics coordinator
pub struct LyricsAnimator {
    pub track_key: String,
    pub bound_content_hash: u64,
    pub line_states: Vec<LineAnimState>,
    pub primary_active_idx: Option<usize>,
    pub secondary_active_idx: Option<usize>,
    pub interlude: InterludeDotsState,
    pub interlude_height_spring: Spring1D,
    pub user_scroll_offset: f32,
    pub user_scroll_target: f32,
    pub user_scroll_vel: f32,
    pub user_scroll_until: Option<Instant>,
    pub pressed_line: Option<usize>,
    pub hovered_line: Option<usize>,
    /// When `true` (default), CJK scripts animate per `字` while English/Latin scripts animate per `word`.
    pub latin_by_word: bool,
    /// Vertical lift distance multiplier (`0.40` = Small, `0.70` = Medium, `1.00` = Large / current max).
    pub lift_distance_scale: f32,
    interlude_latched: Option<Option<usize>>,
    layout_initialized: bool,
    heights_backfilled: bool,
    last_anchor_idx: usize,
    last_viewport_h: f32,
    last_playhead_sec: f64,
    last_line_playhead_sec: f64,
    clamp_reset_seq: u64,
    /// Reusable per-frame layout scratch buffer (eliminates per-frame `Vec<f32>` heap allocation in `step()`).
    rel_y_scratch: Vec<f32>,
}

impl Default for LyricsAnimator {
    fn default() -> Self {
        Self {
            track_key: String::new(),
            bound_content_hash: 0,
            line_states: Vec::new(),
            primary_active_idx: None,
            secondary_active_idx: None,
            interlude: InterludeDotsState::default(),
            interlude_height_spring: Spring1D::line_change(0.0),
            user_scroll_offset: 0.0,
            user_scroll_target: 0.0,
            user_scroll_vel: 0.0,
            user_scroll_until: None,
            pressed_line: None,
            hovered_line: None,
            latin_by_word: true,
            lift_distance_scale: LyricsLiftDistance::Large.scale(),
            interlude_latched: None,
            layout_initialized: false,
            heights_backfilled: false,
            last_anchor_idx: 0,
            last_viewport_h: 720.0,
            last_playhead_sec: -1.0,
            last_line_playhead_sec: -1.0,
            clamp_reset_seq: 0,
            rel_y_scratch: Vec::new(),
        }
    }
}

impl LyricsAnimator {
    /// Authoritative Specs constants from iPadOS 16.4 `SyncedLyricsViewController.Specs` (`0xAD56F8`)
    pub const LINE_DELAY_SEC: f32 = 0.05; // Specs.lineDelay = 0.05 (+144)
    pub const MAX_END_TIME_OFFSET_SEC: f64 = 0.50; // Specs.maxEndTimeOffset = 0.5 (+152)
    pub const ANIMATION_HEADSTART_SEC: f64 = 0.10; // Specs.animationHeadstart = 0.10 (+336)
    pub const SWEEP_HEADSTART_SEC: f64 = 0.10; // Unified +0.10s headstart shared across lift, glow & sweep!
    pub const GRADIENT_FEATHER_PX: f32 = 40.0; // Specs.lineProgressionGradientFeather = 40.0 (+376)
    pub const SYLLABLE_LIFT_PX: f32 = 2.0; // Specs.syllableLift = 2.0 (+488)
    pub const CHAR_LIFT_PX: f32 = 3.2; // Per-character (`字`) vertical float distance
    pub const EMPHASIZING_SCALE_DELTA: f32 = 0.14; // Specs.emphasizingScaleRange = 1.0...1.14 (+216)
    pub const DESELECTED_SCALE: f32 = 0.965; // Subtle organic depth scale between active and inactive lines
    pub const BG_VOCALS_TOP_SPACING: f32 = 15.0; // Specs.backgroundVocalsTopSpacing = 15.0 (+88)
    pub const INTERLUDE_MIN_SEC: f64 = 7.0; // Specs.instrumentalBreakVisualizationMinSeconds = 7.0 (+464)
    pub const INTERLUDE_HEIGHT: f32 = 40.0; // Specs.instrumentalBreakViewHeight = 40.0 (+480)
    pub const LINE_SPACING_IPAD: f32 = 28.0; // Specs.lineSpacing = 25.0+ (+80)

    pub fn bind_lyrics(&mut self, key: &str, lyrics: &ParsedLyrics) {
        self.bind_lyrics_with_hash(key, lyrics, lyrics.content_hash());
    }

    /// Same as [`Self::bind_lyrics`], but reuses a caller-cached `lyrics.content_hash()` so the
    /// per-frame bind check stays O(1) instead of re-hashing every syllable of the whole song.
    /// `content_hash` MUST equal `lyrics.content_hash()`.
    pub fn bind_lyrics_with_hash(&mut self, key: &str, lyrics: &ParsedLyrics, content_hash: u64) {
        let chash = content_hash;
        if self.track_key == key
            && self.bound_content_hash == chash
            && self.line_states.len() == lyrics.lines.len()
        {
            return;
        }
        let same_track_rebind = self.track_key == key && !key.is_empty();
        self.track_key = key.to_string();
        self.bound_content_hash = chash;
        self.primary_active_idx = None;
        self.secondary_active_idx = None;
        if !same_track_rebind {
            self.user_scroll_offset = 0.0;
            self.user_scroll_target = 0.0;
            self.user_scroll_vel = 0.0;
            self.user_scroll_until = None;
        }
        self.pressed_line = None;
        self.hovered_line = None;
        self.interlude_latched = None;
        self.layout_initialized = false;
        self.heights_backfilled = false;
        self.last_anchor_idx = 0;
        self.last_playhead_sec = -1.0;
        self.last_line_playhead_sec = -1.0;
        self.interlude = InterludeDotsState::default();
        self.interlude_height_spring.snap(0.0);

        let mut y_cursor = 60.0f32;
        let by_word = self.latin_by_word;
        self.line_states = lyrics
            .lines
            .iter()
            .map(|l| {
                let st = LineAnimState::new(
                    y_cursor,
                    l.syllables.len(),
                    l.bg_syllables.len(),
                    l.units_for_mode(by_word).len(),
                    l.bg_units_for_mode(by_word).len(),
                );
                y_cursor += 72.0;
                st
            })
            .collect();
    }

    pub fn reset_word_clamps(&mut self) {
        for st in &mut self.line_states {
            st.max_word_t = -1.0;
        }
        self.last_playhead_sec = -1.0;
        self.last_line_playhead_sec = -1.0;
        self.clamp_reset_seq = self.clamp_reset_seq.wrapping_add(1);
    }

    #[inline]
    pub fn clamp_reset_seq(&self) -> u64 {
        self.clamp_reset_seq
    }

    pub fn reset_layout_snap(&mut self) {
        self.layout_initialized = false;
        self.heights_backfilled = false;
    }

    /// Commits a user click-to-seek on `target_line_idx`:
    /// folds any active manual wheel scroll offset directly into every line's visual coordinate,
    /// zeros cascade stagger delays and manual scroll state immediately, and locks the clicked
    /// line as primary anchor so it glides smoothly from its exact on-screen position into the
    /// 24% focal spot instead of flying off-screen or freezing for 3.2s.
    pub fn commit_line_seek(&mut self, target_line_idx: usize) {
        let offset = self.user_scroll_offset;
        for st in &mut self.line_states {
            if offset.abs() > 1e-4 {
                st.y_spring.value -= offset;
                st.y_spring.target -= offset;
                st.pending_target_y -= offset;
            }
            st.y_spring.velocity = 0.0;
            st.stagger_delay_rem = 0.0;
            st.max_word_t = -1.0;
        }
        self.user_scroll_offset = 0.0;
        self.user_scroll_target = 0.0;
        self.user_scroll_vel = 0.0;
        self.user_scroll_until = None;
        self.interlude_latched = None;
        self.last_playhead_sec = -1.0;
        self.last_line_playhead_sec = -1.0;
        self.clamp_reset_seq = self.clamp_reset_seq.wrapping_add(1);
        if target_line_idx < self.line_states.len() {
            self.primary_active_idx = Some(target_line_idx);
            self.secondary_active_idx = None;
            self.last_anchor_idx = target_line_idx;
        }
    }

    /// Releases the 3.2s manual wheel-scroll lock immediately upon progress-bar drag or click seek:
    /// smoothly folds any active `user_scroll_offset` into every line's visual `y_spring.value`,
    /// zeros cascade stagger delays and manual scroll state, and resets monotonic word clamps so
    /// the next `step()` immediately glides to the newly seeked playhead instead of stalling 3.2s.
    pub fn release_user_scroll_for_seek(&mut self) {
        let offset = self.user_scroll_offset;
        let had_manual_scroll = offset.abs() > 1e-4
            || self.user_scroll_target.abs() > 1e-4
            || self.user_scroll_vel.abs() > 1e-4
            || self.user_scroll_until.is_some();
        for st in &mut self.line_states {
            if offset.abs() > 1e-4 {
                st.y_spring.value -= offset;
                st.y_spring.target -= offset;
                st.pending_target_y -= offset;
            }
            if had_manual_scroll {
                st.y_spring.velocity = 0.0;
            }
            st.stagger_delay_rem = 0.0;
            st.max_word_t = -1.0;
        }
        self.user_scroll_offset = 0.0;
        self.user_scroll_target = 0.0;
        self.user_scroll_vel = 0.0;
        self.user_scroll_until = None;
        self.interlude_latched = None;
        self.last_playhead_sec = -1.0;
        self.last_line_playhead_sec = -1.0;
        self.clamp_reset_seq = self.clamp_reset_seq.wrapping_add(1);
    }

    #[inline]
    pub fn needs_initial_height_snap(&self) -> bool {
        !self.heights_backfilled
    }

    #[inline]
    pub fn anchor_idx(&self) -> usize {
        self.last_anchor_idx
    }

    #[inline]
    pub fn is_line_selected(&self, idx: usize) -> bool {
        self.line_states
            .get(idx)
            .is_some_and(|st| st.active_blend.target > 0.5)
    }

    /// Silently snaps every line's `y_spring` (`value`, `target`, `pending_target_y`, zero velocity,
    /// zero stagger delay) after real multi-line wrapped heights are backfilled into
    /// `line_states[i].measured_height` on frame 1 after track/lyrics change or viewport resize.
    /// Eliminates track-switch frame-1 overlap and frame-2 spring micro-jump!
    pub fn snap_y_layout_to_measured_heights(&mut self, viewport_h: f32) {
        let n = self.line_states.len();
        if n == 0 {
            self.heights_backfilled = true;
            return;
        }
        let eff_vp_h = if viewport_h > 1.0 {
            self.last_viewport_h = viewport_h;
            viewport_h
        } else {
            self.last_viewport_h.max(400.0)
        };
        let anchor_idx = self.last_anchor_idx.min(n - 1);
        let vp_scale = (eff_vp_h / 720.0).clamp(0.92, 1.55);
        let dyn_line_spacing = Self::LINE_SPACING_IPAD * vp_scale;

        self.rel_y_scratch.clear();
        self.rel_y_scratch.reserve(n);
        let mut cursor = 0.0f32;
        let interlude_after = self.interlude.after_line_idx;
        if interlude_after.is_none() && self.interlude_height_spring.value > 0.5 {
            cursor += self.interlude_height_spring.value;
        }
        for i in 0..n {
            self.rel_y_scratch.push(cursor);
            cursor += self.line_states[i].measured_height + dyn_line_spacing;
            if interlude_after == Some(i) && self.interlude_height_spring.value > 0.5 {
                cursor += self.interlude_height_spring.value;
            }
        }
        let selected_screen_y = (eff_vp_h * 0.24).clamp(68.0, 380.0);
        let anchor_rel = self.rel_y_scratch.get(anchor_idx).copied().unwrap_or(0.0);
        for i in 0..n {
            let desired_y = selected_screen_y + (self.rel_y_scratch[i] - anchor_rel);
            let st = &mut self.line_states[i];
            st.y_spring.snap(desired_y);
            st.pending_target_y = desired_y;
            st.stagger_delay_rem = 0.0;
        }
        self.heights_backfilled = true;
    }

    pub fn on_user_wheel(&mut self, delta_px: f32) {
        self.user_scroll_target = (self.user_scroll_target - delta_px).clamp(-12000.0, 12000.0);
        self.user_scroll_until = Some(Instant::now() + Duration::from_millis(3200));
    }

    pub fn is_user_scrolling(&self) -> bool {
        self.user_scroll_until
            .map(|t| Instant::now() < t)
            .unwrap_or(false)
    }

    pub fn set_pressed_line(&mut self, idx: Option<usize>) {
        if self.pressed_line == idx {
            return;
        }
        if let Some(prev) = self.pressed_line {
            if let Some(st) = self.line_states.get_mut(prev) {
                st.press_spring.set_highlight_pressed(false);
            }
        }
        self.pressed_line = idx;
        if let Some(cur) = idx {
            if let Some(st) = self.line_states.get_mut(cur) {
                st.press_spring.set_highlight_pressed(true);
            }
        }
    }

    /// Updates active line selection, cascade stagger delays, interlude dots, and steps all springs!
    pub fn step(
        &mut self,
        lyrics: &ParsedLyrics,
        playhead_sec: f64,
        viewport_h: f32,
        dt_sec: f32,
    ) {
        if lyrics.lines.is_empty() || self.line_states.len() != lyrics.lines.len() {
            return;
        }

        // Reset per-line monotonic sweep clamps ONLY on explicit `reset_word_clamps()` / seek
        // OR genuine large backward jump (>= 0.80s, e.g. external seek / track loop).
        if self.last_playhead_sec >= 0.0 && playhead_sec + 0.80 < self.last_playhead_sec {
            for st in &mut self.line_states {
                st.max_word_t = -1.0;
            }
            self.last_playhead_sec = playhead_sec;
        } else if self.last_playhead_sec < 0.0 || playhead_sec > self.last_playhead_sec {
            self.last_playhead_sec = playhead_sec;
        }

        let dt_clean = if dt_sec.is_finite() {
            dt_sec.clamp(0.0, 2.0)
        } else {
            1.0 / 60.0
        };
        let is_hitch = dt_clean > Spring1D::HITCH_DT_THRESHOLD_SEC;

        // Smooth 2nd-order critically-damped manual scroll + auto-return to synced anchor
        if let Some(until) = self.user_scroll_until {
            if Instant::now() >= until {
                self.user_scroll_until = None;
                self.user_scroll_target = 0.0;
            }
        } else {
            self.user_scroll_target = 0.0;
        }
        {
            let k = if self.user_scroll_until.is_some() { 320.0f32 } else { 90.0f32 };
            let c = if self.user_scroll_until.is_some() { 35.8f32 } else { 19.2f32 };
            let mut scroll_sp = Spring1D {
                value: self.user_scroll_offset,
                velocity: self.user_scroll_vel,
                target: self.user_scroll_target,
                mass: 1.0,
                stiffness: k,
                damping: c,
            };
            scroll_sp.step(dt_clean);
            self.user_scroll_offset = scroll_sp.value;
            self.user_scroll_vel = scroll_sp.velocity;
            if (self.user_scroll_offset - self.user_scroll_target).abs() < 0.08
                && self.user_scroll_vel.abs() < 0.25
            {
                self.user_scroll_offset = self.user_scroll_target;
                self.user_scroll_vel = 0.0;
            }
        }

        // Monotonic hysteresis for line/interlude selection playhead:
        // ignore tiny < 0.25s non-seek backward jitter so pausing near a line/interlude/duet
        // boundary cannot flip `anchor_idx` backward or trigger cascade scroll twitch,
        // while preserving instant backward seek responsiveness for >= 0.25s seeks and explicit
        // `reset_word_clamps()` / `commit_line_seek()` / `release_user_scroll_for_seek()`.
        let line_playhead_sec = if self.last_line_playhead_sec >= 0.0
            && playhead_sec < self.last_line_playhead_sec
            && (self.last_line_playhead_sec - playhead_sec) < 0.25
        {
            self.last_line_playhead_sec
        } else {
            self.last_line_playhead_sec = playhead_sec;
            playhead_sec
        };
        let t_line = line_playhead_sec + Self::ANIMATION_HEADSTART_SEC;

        // 1. Detect >= 7.0s instrumental break (`Specs.instrumentalBreakVisualizationMinSeconds`)
        // Exits 0.45s before `next_start` so dot height & line unblur settle cleanly ON vocal onset!
        let mut interlude_vis = false;
        let mut interlude_after: Option<usize> = None;
        let mut interlude_prog = 0.0f32;
        let mut interlude_env = 0.0f32;

        let first_start = lyrics.lines[0].vocal_start_sec();
        let intro_latched = self.interlude_latched == Some(None);
        let intro_exit = if intro_latched {
            first_start - 0.45
        } else {
            first_start - 0.55
        };
        if first_start >= Self::INTERLUDE_MIN_SEC && line_playhead_sec < intro_exit {
            interlude_vis = true;
            interlude_after = None;
            let span = intro_exit.max(0.1);
            interlude_prog = (line_playhead_sec / span).clamp(0.0, 1.0) as f32;
            let rem = (intro_exit - line_playhead_sec).max(0.0) as f32;
            interlude_env = if rem < 0.35 {
                (rem / 0.35).clamp(0.0, 1.0)
            } else {
                1.0
            };
        } else {
            // Locate gap from monotonic vocal intervals covering BOTH main and attached `x-bg` vocals
            // so a >= 7.0s interlude countdown never interrupts a trailing OR lead-in background vocal!
            let mut max_prev_end = 0.0f64;
            for k in 0..lyrics.lines.len().saturating_sub(1) {
                max_prev_end = max_prev_end.max(lyrics.lines[k].vocal_end_sec());
                let prev_end = max_prev_end;
                let next_start = lyrics.lines[k + 1].vocal_start_sec();
                let gap = next_start - prev_end;
                if gap < Self::INTERLUDE_MIN_SEC {
                    continue;
                }
                let was_this = self.interlude_latched == Some(Some(k));
                let enter_t = if was_this {
                    prev_end + 0.10
                } else {
                    prev_end + 0.22
                };
                let exit_t = if was_this {
                    next_start - 0.45
                } else {
                    next_start - 0.55
                };
                if line_playhead_sec >= enter_t && line_playhead_sec < exit_t {
                    interlude_vis = true;
                    interlude_after = Some(k);
                    let eff_span = (exit_t - prev_end).max(0.1);
                    interlude_prog =
                        ((line_playhead_sec - prev_end) / eff_span).clamp(0.0, 1.0) as f32;
                    let into = (line_playhead_sec - prev_end) as f32;
                    let rem = (exit_t - line_playhead_sec).max(0.0) as f32;
                    interlude_env = (into / 0.42).min(rem / 0.35).clamp(0.0, 1.0);
                    break;
                }
            }
        }
        self.interlude_latched = if interlude_vis {
            Some(interlude_after)
        } else {
            None
        };

        self.interlude = InterludeDotsState {
            visible: interlude_vis,
            after_line_idx: interlude_after,
            progress: interlude_prog,
            scale_alpha: interlude_env,
        };
        self.interlude_height_spring.target = if interlude_vis {
            Self::INTERLUDE_HEIGHT + 16.0
        } else {
            0.0
        };
        self.interlude_height_spring.step(dt_clean);

        // 2. Find up to `Specs.maxSelectedLines = 2` active lines (extending across attached `x-bg`
        //    background vocals so a trailing secondary vocal never blurs out when main finishes!):
        //    CRITICAL (`0x32271f: subsd 0.5`): `Specs.maxEndTimeOffset = 0.50` is SUBTRACTED from
        //    an overlapping line's `end_sec` for early handoff — NEVER added past `next_line.start_sec`!
        let mut active_1: Option<usize> = None;
        let mut active_2: Option<usize> = None;
        for (i, line) in lyrics.lines.iter().enumerate() {
            let line_start = line.vocal_start_sec();
            if t_line < line_start {
                if line.start_sec > t_line + 10.0 {
                    break;
                }
                continue;
            }
            let line_end = line.vocal_end_sec();
            let next_start_opt = lyrics.lines.get(i + 1).map(|n| n.vocal_start_sec());
            let effective_end = match next_start_opt {
                Some(ns) if line_end <= ns + 0.05 => {
                    // Brief afterglow up to `line_end + 0.32` (never past `ns`), then smoothly
                    // hand off to `line[i+1]` for `[handoff_t .. ns)` so `<7s` gaps never flash blurry!
                    (line_end + 0.32).min(ns)
                }
                Some(ns) => {
                    // Genuine overlapping duet / trailing `x-bg` (`line_end > ns + 0.05`): allow early
                    // release up to `MAX_END_TIME_OFFSET_SEC` before `line_end` once a 3rd line also enters,
                    // while NEVER cutting off an actively singing attached background vocal early!
                    let third_entered = lyrics
                        .lines
                        .get(i + 2)
                        .is_some_and(|l3| t_line >= l3.vocal_start_sec());
                    if third_entered {
                        let bg_hold_end = line
                            .bg_time_range()
                            .map(|(_, be)| be)
                            .unwrap_or_else(|| {
                                if line.bg_text.is_some() && line_end > line.main_end_sec() + 0.05 {
                                    line_end
                                } else {
                                    f64::NEG_INFINITY
                                }
                            });
                        (line_end - Self::MAX_END_TIME_OFFSET_SEC)
                            .max(ns)
                            .max(bg_hold_end)
                    } else {
                        line_end
                    }
                }
                None => line_end + 0.85,
            };

            if t_line < effective_end {
                if active_1.is_none() {
                    active_1 = Some(i);
                } else if active_2.is_none() {
                    active_2 = Some(i);
                } else {
                    active_1 = active_2;
                    active_2 = Some(i);
                }
            }
        }

        // Smooth handoff during non-interlude gaps `<7.0s` + pre-warm right after >=7.0s interlude exit:
        // prevents lines from ever flashing dimmed/shrunk/blurred during normal breaths between verses!
        if active_1.is_none() && !interlude_vis {
            if t_line < first_start {
                active_1 = Some(0);
            } else {
                let mut max_prev_end = 0.0f64;
                for k in 0..lyrics.lines.len().saturating_sub(1) {
                    max_prev_end = max_prev_end.max(lyrics.lines[k].vocal_end_sec());
                    let prev_end = max_prev_end;
                    let next_start = lyrics.lines[k + 1].vocal_start_sec();
                    if t_line >= prev_end && t_line < next_start {
                        let gap = next_start - prev_end;
                        if gap < Self::INTERLUDE_MIN_SEC || line_playhead_sec >= next_start - 0.45 {
                            active_1 = Some(k + 1);
                        }
                        break;
                    }
                }
            }
        }

        // 3. Anchor line index (`Specs.selectedLinePosition` at ~24% of viewport height on iPad)
        let anchor_idx = if interlude_vis {
            match interlude_after {
                None => 0,
                Some(i) => (i + 1).min(lyrics.lines.len() - 1),
            }
        } else if let (Some(i1), Some(i2)) = (active_1, active_2) {
            // In overlapping duets or trailing `x-bg`, advance scroll anchor to `i2` once `i1`'s MAIN
            // vocal enters its final `0.50s` (`subsd 0.5`), keeping `i1` visible & unblurred above `i2`!
            if t_line >= (lyrics.lines[i1].main_end_sec() - Self::MAX_END_TIME_OFFSET_SEC) {
                i2
            } else {
                i1
            }
        } else if let Some(i1) = active_1 {
            i1
        } else {
            // Unselected gap (< 7s) or post-outro: rest calmly at the most recently sung line (or 0 before intro)
            let mut last_past: Option<usize> = None;
            for (i, line) in lyrics.lines.iter().enumerate() {
                if t_line >= line.start_sec {
                    last_past = Some(i);
                } else {
                    break;
                }
            }
            last_past.unwrap_or(0)
        };

        let scroll_ref_idx = anchor_idx;
        let prev_anchor_idx = self.last_anchor_idx;
        let line_changed = self.layout_initialized && prev_anchor_idx != anchor_idx;
        let anchor_jump = if self.layout_initialized {
            anchor_idx.abs_diff(prev_anchor_idx)
        } else {
            0
        };
        let flush_stagger = is_hitch || anchor_jump >= 2;
        self.primary_active_idx = active_1;
        self.secondary_active_idx = active_2;
        self.last_anchor_idx = anchor_idx;
        self.last_viewport_h = viewport_h;

        // Responsive vertical rhythm for large/fullscreen windows
        let vp_scale = (viewport_h / 720.0).clamp(0.92, 1.55);
        let dyn_line_spacing = Self::LINE_SPACING_IPAD * vp_scale;

        // Compute cumulative vertical layout coordinates (reuses `rel_y_scratch` with 0 per-frame heap alloc!)
        self.rel_y_scratch.clear();
        self.rel_y_scratch.reserve(lyrics.lines.len());
        let mut cursor = 0.0f32;
        if interlude_after.is_none() && self.interlude_height_spring.value > 0.5 {
            cursor += self.interlude_height_spring.value;
        }
        for i in 0..lyrics.lines.len() {
            self.rel_y_scratch.push(cursor);
            cursor += self.line_states[i].measured_height + dyn_line_spacing;
            if interlude_after == Some(i) && self.interlude_height_spring.value > 0.5 {
                cursor += self.interlude_height_spring.value;
            }
        }

        let selected_screen_y = (viewport_h * 0.24).clamp(68.0, 380.0);
        let anchor_rel = self.rel_y_scratch.get(anchor_idx).copied().unwrap_or(0.0);

        for i in 0..lyrics.lines.len() {
            let desired_y = selected_screen_y + (self.rel_y_scratch[i] - anchor_rel);
            let st = &mut self.line_states[i];

            if !self.layout_initialized {
                st.y_spring.snap(desired_y);
                st.pending_target_y = desired_y;
                st.stagger_delay_rem = 0.0;
            } else if flush_stagger {
                // After a large frame stall (`>250ms`) or multi-line jump (`>=2` lines), flush
                // all cascade delays immediately so every line converges smoothly in lockstep
                // instead of freezing at stale pre-stall positions and colliding/whipping!
                st.pending_target_y = desired_y;
                st.stagger_delay_rem = 0.0;
                st.y_spring.target = desired_y;
            } else if (st.pending_target_y - desired_y).abs() > 0.5 {
                let prev_pending = st.pending_target_y;
                st.pending_target_y = desired_y;
                if line_changed && self.user_scroll_until.is_none() && active_1.is_some() {
                    // If a prior stagger delay had not finished yet (e.g. rapid consecutive lines
                    // on slow 18 FPS hardware), commit the prior pending target first so a line
                    // is never starved at a 2-lines-ago coordinate.
                    if st.stagger_delay_rem > 0.0 {
                        st.y_spring.target = prev_pending;
                    }
                    // Bidirectional cascade wave stagger: lines from anchor downward stagger by 50ms each,
                    // while recently passed lines above anchor follow with a subtle 24ms ripple so the
                    // whole lyric column breathes organically instead of moving as a rigid top slab.
                    st.stagger_delay_rem = if i >= scroll_ref_idx {
                        ((i - scroll_ref_idx).min(9) as f32) * Self::LINE_DELAY_SEC
                    } else {
                        ((scroll_ref_idx - i).min(4) as f32) * 0.024
                    };
                } else if st.stagger_delay_rem <= 0.0 {
                    st.y_spring.target = desired_y;
                }
            }

            if st.stagger_delay_rem > 0.0 {
                st.stagger_delay_rem = (st.stagger_delay_rem - dt_clean).max(0.0);
                if st.stagger_delay_rem <= 0.0 {
                    st.y_spring.target = st.pending_target_y;
                }
            } else {
                st.y_spring.target = st.pending_target_y;
            }

            let line = &lyrics.lines[i];
            let bg_active = !interlude_vis && line.is_bg_active_at(t_line);
            let is_sel =
                !interlude_vis && (active_1 == Some(i) || active_2 == Some(i) || bg_active);
            st.active_blend.target = if is_sel { 1.0 } else { 0.0 };
            st.scale_spring.target = if is_sel { 1.0 } else { Self::DESELECTED_SCALE };

            // Optical depth-of-field blur target (0.0 when selected, bg-active, hovered, or manually scrolling)
            let dist = (i as isize - anchor_idx as isize).unsigned_abs();
            let is_hov = self.hovered_line == Some(i);
            let target_sigma = if is_sel || is_hov || self.user_scroll_until.is_some() {
                0.0
            } else {
                match dist {
                    0 => 1.35,
                    1 => 1.85,
                    2 => 3.15,
                    3 => 4.45,
                    _ => 5.65,
                }
            };
            if !self.layout_initialized {
                st.blur_spring.snap(target_sigma);
            } else {
                st.blur_spring.target = target_sigma;
            }

            st.y_spring.step(dt_clean);
            st.scale_spring.step(dt_clean);
            st.press_spring.step(dt_clean);
            st.active_blend.step(dt_clean);
            st.blur_spring.step(dt_clean);

            // Unified +0.10s word time (`synced_playhead + 0.10`, identical to sweep!) with per-line `<0.50s` monotonic clamp
            let t_word = if is_sel {
                let raw_tw = playhead_sec + Self::SWEEP_HEADSTART_SEC;
                let clamped = st.clamped_word_time(raw_tw);
                st.max_word_t = clamped;
                clamped
            } else {
                if playhead_sec + 0.80 < line.vocal_start_sec() {
                    st.max_word_t = -1.0;
                }
                playhead_sec + Self::SWEEP_HEADSTART_SEC
            };

            // Step per-syllable & per-unit lift springs ONLY for active lines OR recently-active lines
            // settling back to 0.0 (skips 98%+ of idle offscreen lines in O(1)!).
            if is_sel || st.has_active_lifts {
                let lift_dt = if is_sel || is_hitch {
                    dt_clean
                } else {
                    (dt_clean * 2.5).min(0.25)
                };
                let mut any_lift_active =
                    is_sel && (line.has_word_sync || !line.bg_syllables.is_empty());

                let lift_scale = self.lift_distance_scale.clamp(0.0, 1.0);
                let syl_lift_px = Self::SYLLABLE_LIFT_PX * lift_scale;

                if st.syllable_lifts.len() != line.syllables.len() {
                    st.syllable_lifts = vec![Spring1D::syllable_lift(0.0); line.syllables.len()];
                }
                for (s_idx, syl) in line.syllables.iter().enumerate() {
                    let lift_target = if is_sel && line.has_word_sync && t_word >= syl.start_sec {
                        -syl_lift_px
                    } else {
                        0.0
                    };
                    let sp = &mut st.syllable_lifts[s_idx];
                    sp.target = lift_target;
                    if lift_target != 0.0 || sp.value.abs() > 1e-4 || sp.velocity.abs() > 1e-4 {
                        sp.step(lift_dt);
                        if sp.value.abs() > 1e-4 || sp.velocity.abs() > 1e-4 {
                            any_lift_active = true;
                        } else if lift_target == 0.0 {
                            sp.value = 0.0;
                            sp.velocity = 0.0;
                        }
                    }
                }

                if st.bg_syllable_lifts.len() != line.bg_syllables.len() {
                    st.bg_syllable_lifts =
                        vec![Spring1D::syllable_lift(0.0); line.bg_syllables.len()];
                }
                for (b_idx, bsyl) in line.bg_syllables.iter().enumerate() {
                    let lift_target = if is_sel && t_word >= bsyl.start_sec {
                        -(syl_lift_px * 0.8)
                    } else {
                        0.0
                    };
                    let sp = &mut st.bg_syllable_lifts[b_idx];
                    sp.target = lift_target;
                    if lift_target != 0.0 || sp.value.abs() > 1e-4 || sp.velocity.abs() > 1e-4 {
                        sp.step(lift_dt);
                        if sp.value.abs() > 1e-4 || sp.velocity.abs() > 1e-4 {
                            any_lift_active = true;
                        } else if lift_target == 0.0 {
                            sp.value = 0.0;
                            sp.velocity = 0.0;
                        }
                    }
                }

                // Step per-unit (`字` for CJK; `word` or `char` for Latin per user switch!) lift springs!
                let char_lift_dist = Self::CHAR_LIFT_PX * lift_scale * vp_scale.clamp(0.95, 1.35);
                let active_units = line.units_for_mode(self.latin_by_word);
                if st.char_lifts.len() != active_units.len() {
                    st.char_lifts = vec![Spring1D::char_lift(0.0); active_units.len()];
                }
                for (c_idx, cu) in active_units.iter().enumerate() {
                    let lift_target = if is_sel && line.has_word_sync && t_word > cu.start_sec {
                        let ramp = (cu.end_sec - cu.start_sec).clamp(0.035, 0.065);
                        let u = ((t_word - cu.start_sec) / ramp).clamp(0.0, 1.0) as f32;
                        -char_lift_dist * (u * u * (3.0 - 2.0 * u))
                    } else {
                        0.0
                    };
                    let sp = &mut st.char_lifts[c_idx];
                    sp.target = lift_target;
                    if lift_target != 0.0 || sp.value.abs() > 1e-4 || sp.velocity.abs() > 1e-4 {
                        sp.step(lift_dt);
                        if sp.value.abs() > 1e-4 || sp.velocity.abs() > 1e-4 {
                            any_lift_active = true;
                        } else if lift_target == 0.0 {
                            sp.value = 0.0;
                            sp.velocity = 0.0;
                        }
                    }
                }

                let active_bg_units = line.bg_units_for_mode(self.latin_by_word);
                if st.bg_char_lifts.len() != active_bg_units.len() {
                    st.bg_char_lifts = vec![Spring1D::char_lift(0.0); active_bg_units.len()];
                }
                for (bc_idx, bcu) in active_bg_units.iter().enumerate() {
                    let lift_target = if is_sel && t_word > bcu.start_sec {
                        let ramp = (bcu.end_sec - bcu.start_sec).clamp(0.035, 0.065);
                        let u = ((t_word - bcu.start_sec) / ramp).clamp(0.0, 1.0) as f32;
                        -(char_lift_dist * 0.80) * (u * u * (3.0 - 2.0 * u))
                    } else {
                        0.0
                    };
                    let sp = &mut st.bg_char_lifts[bc_idx];
                    sp.target = lift_target;
                    if lift_target != 0.0 || sp.value.abs() > 1e-4 || sp.velocity.abs() > 1e-4 {
                        sp.step(lift_dt);
                        if sp.value.abs() > 1e-4 || sp.velocity.abs() > 1e-4 {
                            any_lift_active = true;
                        } else if lift_target == 0.0 {
                            sp.value = 0.0;
                            sp.velocity = 0.0;
                        }
                    }
                }

                st.has_active_lifts = any_lift_active;
            }
        }

        self.layout_initialized = true;
    }
}

// ============================================================================
// Parsers: TTML (Apple Music & AMLL), YRC (NetEase Word-by-Word), LRC
// ============================================================================

pub fn parse_timestamp_str(raw: &str) -> Option<f64> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    let val = if let Some(ms_str) = s.strip_suffix("ms") {
        ms_str.trim().parse::<f64>().ok().map(|v| v / 1000.0)
    } else if let Some(sec_str) = s.strip_suffix('s') {
        sec_str.trim().parse::<f64>().ok()
    } else {
        let parts: Vec<&str> = s.split(':').collect();
        match parts.len() {
            1 => parts[0].parse::<f64>().ok(),
            2 => {
                let m = parts[0].parse::<f64>().ok()?;
                let sec = parts[1].parse::<f64>().ok()?;
                if !m.is_finite() || !sec.is_finite() || m < 0.0 || sec < 0.0 {
                    return None;
                }
                Some(m * 60.0 + sec)
            }
            3 => {
                let h = parts[0].parse::<f64>().ok()?;
                let m = parts[1].parse::<f64>().ok()?;
                let sec = parts[2].parse::<f64>().ok()?;
                if !h.is_finite()
                    || !m.is_finite()
                    || !sec.is_finite()
                    || h < 0.0
                    || m < 0.0
                    || sec < 0.0
                {
                    return None;
                }
                Some(h * 3600.0 + m * 60.0 + sec)
            }
            4 => {
                // W3C TTML `HH:MM:SS:FF` frame-qualified clock time (30fps nominal)
                let h = parts[0].parse::<f64>().ok()?;
                let m = parts[1].parse::<f64>().ok()?;
                let sec = parts[2].parse::<f64>().ok()?;
                let frames = parts[3].parse::<f64>().ok()?;
                if !h.is_finite()
                    || !m.is_finite()
                    || !sec.is_finite()
                    || !frames.is_finite()
                    || h < 0.0
                    || m < 0.0
                    || sec < 0.0
                    || frames < 0.0
                {
                    return None;
                }
                Some(h * 3600.0 + m * 60.0 + sec + frames / 30.0)
            }
            _ => None,
        }
    };
    val.filter(|v| v.is_finite() && *v >= 0.0)
}

fn unescape_xml_entities(input: &str) -> String {
    input
        .replace("&amp;", "&")
        .replace("&apos;", "'")
        .replace("&#39;", "'")
        .replace("&#x27;", "'")
        .replace("&quot;", "\"")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
}

pub(crate) fn contains_rtl_chars(s: &str) -> bool {
    s.chars()
        .any(|c| matches!(c as u32, 0x0590..=0x08FF | 0xFB1D..=0xFDFF | 0xFE70..=0xFEFF))
}

fn extract_xml_attr<'a>(tag_head: &'a str, attr_name: &str) -> Option<&'a str> {
    let bytes = tag_head.as_bytes();
    let name_b = attr_name.as_bytes();
    if name_b.is_empty() || bytes.len() <= name_b.len() {
        return None;
    }
    let mut search_from = 0usize;
    while let Some(rel) = tag_head[search_from..].find(attr_name) {
        let idx = search_from + rel;
        let boundary_ok = idx == 0
            || matches!(
                bytes[idx - 1],
                b' ' | b'\t' | b'\r' | b'\n' | b'<' | b'"' | b'\'' | b'/'
            );
        let after_name = idx + name_b.len();
        search_from = after_name;
        if !boundary_ok {
            continue;
        }
        let mut cur = after_name;
        while cur < bytes.len() && bytes[cur].is_ascii_whitespace() {
            cur += 1;
        }
        if cur >= bytes.len() || bytes[cur] != b'=' {
            continue;
        }
        cur += 1;
        while cur < bytes.len() && bytes[cur].is_ascii_whitespace() {
            cur += 1;
        }
        if cur >= bytes.len() {
            return None;
        }
        let q = bytes[cur];
        if q != b'"' && q != b'\'' {
            continue;
        }
        let val_start = cur + 1;
        let quote_ch = q as char;
        if let Some(end_rel) = tag_head[val_start..].find(quote_ch) {
            return Some(&tag_head[val_start..val_start + end_rel]);
        }
    }
    None
}

fn ttml_language(attrs: &str) -> Option<&str> {
    extract_xml_attr(attrs, "xml:lang")
        .or_else(|| extract_xml_attr(attrs, "lang"))
        .map(str::trim)
        .filter(|tag| !tag.is_empty())
}

/// Match decoded text to the finalized lyric, which may omit inter-span indentation or
/// untimed tokens. XML offsets are different from UTF-16 DirectWrite offsets.
fn ttml_language_spans(body: &str, text: &str) -> Vec<(u32, u32, String)> {
    if !body.contains("lang") {
        return Vec::new();
    }
    let mut stack: Vec<Option<String>> = Vec::new();
    let mut spans = Vec::new();
    let mut offset = 0;
    let mut utf16 = 0;
    let mut rest = body;
    while !rest.is_empty() {
        if rest.starts_with('<') {
            let Some(end) = rest.find('>') else { break };
            let head = &rest[..=end];
            if is_ttml_span_open_tag(head) && !is_self_closing_xml_tag(head) {
                stack.push(ttml_language(head).map(str::to_owned).or_else(|| stack.last().cloned().flatten()));
            } else if is_ttml_span_close_tag(head) {
                stack.pop();
            }
            rest = &rest[end + 1..];
            continue;
        }
        let end = rest.find('<').unwrap_or(rest.len());
        let decoded = unescape_xml_entities(&rest[..end]);
        rest = &rest[end..];
        let token = decoded.trim();
        if token.is_empty() {
            continue;
        }
        let Some(gap) = text[offset..].find(token) else { continue };
        utf16 += text[offset..offset + gap].encode_utf16().count() as u32;
        let length = token.encode_utf16().count() as u32;
        if let Some(Some(tag)) = stack.last() {
            spans.push((utf16, length, tag.clone()));
        }
        utf16 += length;
        offset += gap + token.len();
    }
    spans
}

fn strip_all_xml_tags(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut in_tag = false;
    for ch in raw.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    unescape_xml_entities(&out)
}

fn is_combining_or_modifier(c: char) -> bool {
    matches!(
        c as u32,
        0x0300..=0x036F
            | 0x1AB0..=0x1AFF
            | 0x1DC0..=0x1DFF
            | 0x20D0..=0x20FF
            | 0xFE00..=0xFE0F
            | 0xFE20..=0xFE2F
            | 0x200D
    )
}

pub use crate::viz_support::is_cjk_char;

/// Subdivides multi-character syllables/words into individual character (`字`) units across ALL scripts
/// (used when the user explicitly disables English per-word mode).
/// Also backfills parent-word boundaries (`parent_word_start_sec`, `parent_word_end_sec`, `word_dur_sec`,
/// `word_char_idx`, `word_char_count`, `word_alnum_count`) across contiguous non-CJK characters so
/// `lyrics_latin_long_word_float` stays 100% decoupled from `lyrics_latin_by_word == false`!
pub fn build_char_units_from_syllables(syllables: &[LyricSyllable]) -> Vec<LyricCharUnit> {
    let mut out = Vec::new();
    let mut meta: Vec<(bool, bool)> = Vec::new(); // (preceded_by_ws, is_cjk)
    let mut saw_ws = true;
    for syl in syllables {
        if syl.utf16_len == 0 || syl.text.is_empty() {
            continue;
        }
        let mut clusters: Vec<(u32, u32, String, f64, bool, bool)> = Vec::new();
        let mut rel_u16 = 0u32;
        for ch in syl.text.chars() {
            let cu16 = ch.len_utf16() as u32;
            if ch.is_whitespace() {
                saw_ws = true;
                rel_u16 += cu16;
                continue;
            }
            if is_combining_or_modifier(ch) {
                if let Some(last) = clusters.last_mut() {
                    last.1 += cu16;
                    last.2.push(ch);
                    rel_u16 += cu16;
                    continue;
                }
            }
            let cjk = is_cjk_char(ch);
            let w = if ch.is_alphanumeric() || cjk {
                1.0
            } else {
                0.35
            };
            clusters.push((rel_u16, cu16, ch.to_string(), w, saw_ws, cjk));
            saw_ws = false;
            rel_u16 += cu16;
        }
        if clusters.is_empty() {
            continue;
        }
        let span_dur = (syl.end_sec - syl.start_sec).max(0.03);
        let total_w: f64 = clusters.iter().map(|c| c.3).sum::<f64>().max(0.01);
        let mut acc_t = syl.start_sec;
        for (rel_s, u16_len, ch_str, w, prec_ws, cjk) in clusters {
            let dt = span_dur * (w / total_w);
            let c_start = acc_t;
            let c_end = (acc_t + dt).max(c_start + 0.015);
            acc_t += dt;
            let is_alnum_non_cjk = !cjk && ch_str.chars().any(|c| !is_cjk_char(c) && c.is_alphanumeric());
            out.push(LyricCharUnit {
                ch_str,
                start_sec: c_start,
                end_sec: c_end,
                word_dur_sec: span_dur,
                utf16_start: syl.utf16_start + rel_s,
                utf16_len: u16_len,
                is_sustained: syl.is_sustained,
                is_explicit_emphasis: syl.is_explicit_emphasis,
                sub_spans: Vec::new(),
                parent_word_start_sec: c_start,
                parent_word_end_sec: c_end,
                word_char_idx: 0,
                word_char_count: 1,
                word_alnum_count: u16::from(is_alnum_non_cjk),
            });
            meta.push((prec_ws, cjk));
        }
    }

    // Backfill parent-word timing & intra-word character position across contiguous non-CJK runs
    // (matching the exact word boundaries of `build_word_cjk_units_from_syllables`, including
    // multi-<span> melisma words like `lo`+`ve` and multi-word spans like `In the night`!).
    let mut i = 0usize;
    while i < out.len() {
        if meta[i].1 {
            out[i].parent_word_start_sec = out[i].start_sec;
            out[i].parent_word_end_sec = out[i].end_sec;
            out[i].word_char_idx = 0;
            out[i].word_char_count = 1;
            out[i].word_alnum_count = 0;
            i += 1;
            continue;
        }
        let g_start = i;
        let mut g_end = i + 1;
        while g_end < out.len()
            && !meta[g_end].1
            && !meta[g_end].0
            && out[g_end - 1].utf16_start + out[g_end - 1].utf16_len == out[g_end].utf16_start
        {
            g_end += 1;
        }
        let w_start = out[g_start..g_end]
            .iter()
            .map(|u| u.start_sec)
            .fold(f64::INFINITY, f64::min);
        let w_end = out[g_start..g_end]
            .iter()
            .map(|u| u.end_sec)
            .fold(f64::NEG_INFINITY, f64::max);
        let w_dur = (w_end - w_start).max(0.03);
        let w_count = (g_end - g_start).min(u16::MAX as usize) as u16;
        let w_alnum = out[g_start..g_end]
            .iter()
            .filter(|u| {
                u.ch_str
                    .chars()
                    .any(|c| !is_cjk_char(c) && c.is_alphanumeric())
            })
            .count()
            .min(u16::MAX as usize) as u16;
        for (k, u) in out[g_start..g_end].iter_mut().enumerate() {
            u.word_dur_sec = w_dur;
            u.parent_word_start_sec = w_start;
            u.parent_word_end_sec = w_end;
            u.word_char_idx = k.min(u16::MAX as usize) as u16;
            u.word_char_count = w_count;
            u.word_alnum_count = w_alnum;
        }
        i = g_end;
    }

    out
}

/// Default hybrid unit builder:
/// - CJK ideographic/syllabic scripts (Chinese, Japanese, Korean) subdivide into individual `字` units;
/// - English / Latin / alphabetic scripts stay grouped as whole `word` units (even across multi-syllable
///   TTML spans like `"beau"+"ti"+"ful"`, while splitting multi-word spans like `"In the night"` at whitespace!),
///   preserving piecewise syllable timing keyframes (`sub_spans`) and per-syllable `is_sustained`!
pub fn build_word_cjk_units_from_syllables(syllables: &[LyricSyllable]) -> Vec<LyricCharUnit> {
    struct TimedAtom {
        u16_start: u32,
        u16_len: u32,
        txt: String,
        weight: f64,
        start_sec: f64,
        end_sec: f64,
        word_dur_sec: f64,
        is_sustained: bool,
        is_explicit_emphasis: bool,
        preceded_by_ws: bool,
        is_cjk: bool,
        is_punct_only: bool,
    }

    let mut atoms: Vec<TimedAtom> = Vec::new();
    let mut saw_ws = true;

    for syl in syllables {
        if syl.utf16_len == 0 || syl.text.is_empty() {
            continue;
        }
        let mut clusters: Vec<(u32, u32, String, f64, bool, bool, bool)> = Vec::new();
        let mut rel_u16 = 0u32;
        for ch in syl.text.chars() {
            let cu16 = ch.len_utf16() as u32;
            if ch.is_whitespace() {
                saw_ws = true;
                rel_u16 += cu16;
                continue;
            }
            if is_combining_or_modifier(ch) {
                if let Some(last) = clusters.last_mut() {
                    last.1 += cu16;
                    last.2.push(ch);
                    rel_u16 += cu16;
                    continue;
                }
            }
            let cjk = is_cjk_char(ch);
            let punct = !cjk && !ch.is_alphanumeric();
            let w = if cjk || ch.is_alphanumeric() { 1.0 } else { 0.25 };
            clusters.push((rel_u16, cu16, ch.to_string(), w, saw_ws, cjk, punct));
            saw_ws = false;
            rel_u16 += cu16;
        }
        if clusters.is_empty() {
            continue;
        }
        let span_dur = (syl.end_sec - syl.start_sec).max(0.03);
        let total_w: f64 = clusters.iter().map(|c| c.3).sum::<f64>().max(0.01);
        let mut acc_t = syl.start_sec;
        for (rel_s, u16_len, txt, w, prec_ws, cjk, punct) in clusters {
            let dt = span_dur * (w / total_w);
            let c_start = acc_t;
            let c_end = (acc_t + dt).max(c_start + 0.012);
            acc_t += dt;
            atoms.push(TimedAtom {
                u16_start: syl.utf16_start + rel_s,
                u16_len,
                txt,
                weight: w,
                start_sec: c_start,
                end_sec: c_end,
                word_dur_sec: span_dur,
                is_sustained: syl.is_sustained,
                is_explicit_emphasis: syl.is_explicit_emphasis,
                preceded_by_ws: prec_ws,
                is_cjk: cjk,
                is_punct_only: punct,
            });
        }
    }

    let mut out: Vec<LyricCharUnit> = Vec::with_capacity(atoms.len());
    let mut unit_atom_spans: Vec<Vec<(f64, f64, f64)>> = Vec::with_capacity(atoms.len());
    let mut last_was_cjk = false;

    for a in atoms {
        if a.is_cjk {
            // If immediately preceded by opening quote/bracket with no space (e.g. `「温`), attach prefix cleanly
            let attach_open_punct = if let Some(prev) = out.last_mut() {
                !last_was_cjk
                    && !a.preceded_by_ws
                    && prev.utf16_start + prev.utf16_len == a.u16_start
                    && prev.ch_str.chars().all(|c| !c.is_alphanumeric() && !is_cjk_char(c))
            } else {
                false
            };
            if attach_open_punct {
                let prev = out.last_mut().unwrap();
                prev.ch_str.push_str(&a.txt);
                prev.utf16_len += a.u16_len;
                prev.end_sec = a.end_sec;
                prev.word_dur_sec = a.word_dur_sec;
                prev.is_sustained |= a.is_sustained;
                prev.is_explicit_emphasis |= a.is_explicit_emphasis;
                if let Some(sp) = unit_atom_spans.last_mut() {
                    sp.push((a.weight, a.start_sec, a.end_sec));
                }
            } else {
                out.push(LyricCharUnit {
                    ch_str: a.txt,
                    start_sec: a.start_sec,
                    end_sec: a.end_sec,
                    word_dur_sec: a.word_dur_sec,
                    utf16_start: a.u16_start,
                    utf16_len: a.u16_len,
                    is_sustained: a.is_sustained,
                    is_explicit_emphasis: a.is_explicit_emphasis,
                    sub_spans: Vec::new(),
                    parent_word_start_sec: a.start_sec,
                    parent_word_end_sec: a.end_sec,
                    word_char_idx: 0,
                    word_char_count: 1,
                    word_alnum_count: 0,
                });
                unit_atom_spans.push(vec![(a.weight, a.start_sec, a.end_sec)]);
            }
            last_was_cjk = true;
        } else if a.is_punct_only {
            // Attach apostrophes/hyphens/trailing punctuation (`don't`, `Hello,`, `星空！`) to contiguous preceding unit
            let can_attach = out.last().is_some_and(|prev| {
                !a.preceded_by_ws && prev.utf16_start + prev.utf16_len == a.u16_start
            });
            if can_attach {
                let prev = out.last_mut().unwrap();
                prev.ch_str.push_str(&a.txt);
                prev.utf16_len += a.u16_len;
                prev.end_sec = prev.end_sec.max(a.end_sec);
                prev.is_sustained |= a.is_sustained;
                prev.is_explicit_emphasis |= a.is_explicit_emphasis;
                if !last_was_cjk {
                    prev.word_dur_sec = (prev.end_sec - prev.start_sec).max(prev.word_dur_sec);
                }
                if let Some(sp) = unit_atom_spans.last_mut() {
                    sp.push((a.weight, a.start_sec, a.end_sec));
                }
            } else {
                out.push(LyricCharUnit {
                    ch_str: a.txt,
                    start_sec: a.start_sec,
                    end_sec: a.end_sec,
                    word_dur_sec: a.word_dur_sec,
                    utf16_start: a.u16_start,
                    utf16_len: a.u16_len,
                    is_sustained: a.is_sustained,
                    is_explicit_emphasis: a.is_explicit_emphasis,
                    sub_spans: Vec::new(),
                    parent_word_start_sec: a.start_sec,
                    parent_word_end_sec: a.end_sec,
                    word_char_idx: 0,
                    word_char_count: 1,
                    word_alnum_count: 0,
                });
                unit_atom_spans.push(vec![(a.weight, a.start_sec, a.end_sec)]);
                last_was_cjk = false;
            }
        } else {
            // Latin / alphabetic / numeric character: merge into current non-CJK word if no whitespace separates them!
            let can_merge_word = out.last().is_some_and(|prev| {
                !last_was_cjk
                    && !a.preceded_by_ws
                    && prev.utf16_start + prev.utf16_len == a.u16_start
            });
            if can_merge_word {
                let prev = out.last_mut().unwrap();
                prev.ch_str.push_str(&a.txt);
                prev.utf16_len += a.u16_len;
                prev.end_sec = a.end_sec.max(prev.end_sec);
                let dur = (prev.end_sec - prev.start_sec).max(0.03);
                prev.word_dur_sec = dur;
                // Strictly preserve per-syllable sustained/explicit emphasis flags
                prev.is_sustained |= a.is_sustained;
                prev.is_explicit_emphasis |= a.is_explicit_emphasis;
                if let Some(sp) = unit_atom_spans.last_mut() {
                    sp.push((a.weight, a.start_sec, a.end_sec));
                }
            } else {
                out.push(LyricCharUnit {
                    ch_str: a.txt,
                    start_sec: a.start_sec,
                    end_sec: a.end_sec,
                    word_dur_sec: a.word_dur_sec,
                    utf16_start: a.u16_start,
                    utf16_len: a.u16_len,
                    is_sustained: a.is_sustained,
                    is_explicit_emphasis: a.is_explicit_emphasis,
                    sub_spans: Vec::new(),
                    parent_word_start_sec: a.start_sec,
                    parent_word_end_sec: a.end_sec,
                    word_char_idx: 0,
                    word_char_count: 1,
                    word_alnum_count: 0,
                });
                unit_atom_spans.push(vec![(a.weight, a.start_sec, a.end_sec)]);
            }
            last_was_cjk = false;
        }
    }

    for (unit, spans) in out.iter_mut().zip(unit_atom_spans.into_iter()) {
        unit.parent_word_start_sec = unit.start_sec;
        unit.parent_word_end_sec = unit.end_sec;
        unit.word_char_idx = 0;
        let non_ws_cnt = unit.ch_str.chars().filter(|c| !c.is_whitespace()).count();
        let alnum_cnt = unit
            .ch_str
            .chars()
            .filter(|c| !is_cjk_char(*c) && c.is_alphanumeric())
            .count();
        unit.word_char_count = non_ws_cnt.min(u16::MAX as usize) as u16;
        unit.word_alnum_count = alnum_cnt.min(u16::MAX as usize) as u16;
        if spans.len() > 1 {
            let tot_w: f64 = spans.iter().map(|s| s.0).sum::<f64>().max(0.01);
            let mut acc_w = 0.0f64;
            let mut sub = Vec::with_capacity(spans.len());
            for (w, s0, s1) in spans {
                let f0 = (acc_w / tot_w) as f32;
                acc_w += w;
                let f1 = (acc_w / tot_w) as f32;
                sub.push(LyricSubSpan {
                    frac_start: f0,
                    frac_end: f1,
                    start_sec: s0,
                    end_sec: s1,
                });
            }
            unit.sub_spans = sub;
        }
    }

    out
}

/// Plan A native TTML multi-syllable melisma minimum merged word duration (seconds).
/// A contiguous non-CJK word split into `>= 2` raw non-punctuation `<span>` syllables whose
/// merged duration reaches `>= 0.75s` is classified as native hard-marked emphasis
/// (`is_explicit_emphasis = true`), active even when `lyrics_auto_emphasis == false`.
pub const TTML_MELISMA_MIN_DUR_SEC: f64 = 0.75;
/// Plan A raised `lyrics_auto_emphasis` minimum duration for a single CJK character (Han/Kana/Hangul).
pub const AUTO_EMPH_CJK_MIN_DUR_SEC: f64 = 1.35;
/// Maximum duration cap for mid-line auto-detected sustained notes (guards corrupted timestamps).
pub const AUTO_EMPH_CJK_MAX_DUR_SEC: f64 = 12.0;
/// Plan A raised `lyrics_auto_emphasis` minimum duration for a single-`<span>` Latin/alphabetic word.
pub const AUTO_EMPH_LATIN_MIN_DUR_SEC: f64 = 1.45;
/// Minimum alphabetic character count for single-`<span>` Latin auto-emphasis.
pub const AUTO_EMPH_LATIN_MIN_ALPHA_LEN: usize = 2;
/// Maximum alphabetic character count for single-`<span>` Latin auto-emphasis.
pub const AUTO_EMPH_LATIN_MAX_ALPHA_LEN: usize = 8;
/// Minimum average seconds per alphabetic character for single-`<span>` Latin auto-emphasis.
pub const AUTO_EMPH_LATIN_MIN_AVG_CHAR_SEC: f64 = 0.30;
/// Line-end trailing silence guard: final syllable of a line with duration `> 4.5s` is excluded
/// from heuristic `sustained_by_dur` so inter-line silence gaps never false-flash.
pub const AUTO_EMPH_LINE_END_SILENCE_GUARD_SEC: f64 = 4.5;

#[inline]
fn is_melisma_word_piece_syllable(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_whitespace) {
        return false;
    }
    let mut has_alnum = false;
    for ch in trimmed.chars() {
        // CJK characters are written without spaces between adjacent `<span>`s (`慢` + `啊`),
        // so they must NEVER be merged as a multi-syllable split of a single word.
        if is_cjk_char(ch) {
            return false;
        }
        if ch.is_alphanumeric() {
            has_alnum = true;
        }
    }
    has_alnum
}

#[inline]
fn is_word_join_punct(ch: char) -> bool {
    matches!(ch, '\'' | '’' | '-')
}

#[inline]
fn is_pure_word_join_punct_syllable(text: &str) -> bool {
    let trimmed = text.trim();
    !trimmed.is_empty() && trimmed.chars().all(is_word_join_punct)
}

#[inline]
fn can_join_raw_syllables_without_ws(prev_text: &str, next_text: &str) -> bool {
    let Some(prev_last) = prev_text.chars().last() else {
        return false;
    };
    let Some(next_first) = next_text.chars().next() else {
        return false;
    };
    if prev_last.is_whitespace() || next_first.is_whitespace() {
        return false;
    }
    if is_cjk_char(prev_last) || is_cjk_char(next_first) {
        return false;
    }
    let prev_ok = prev_last.is_alphanumeric() || is_word_join_punct(prev_last);
    let next_ok = next_first.is_alphanumeric() || is_word_join_punct(next_first);
    prev_ok && next_ok
}

/// Detects TTML native multi-syllable hard-split melismas at the RAW `LyricSyllable` (`<span>`)
/// level BEFORE character splitting (never using `LyricCharUnit::sub_spans.len()`!).
/// Any contiguous non-whitespace non-CJK word composed of `>= 2` non-pure-punctuation raw `<span>`
/// syllables whose merged duration (`last_end - first_start`) is `>= 0.75s` marks every syllable
/// in that word with `is_explicit_emphasis = true` and `is_sustained = true`.
fn mark_ttml_melisma_explicit_emphasis(syllables: &mut [LyricSyllable]) {
    let n = syllables.len();
    let mut i = 0usize;
    while i < n {
        if !is_melisma_word_piece_syllable(&syllables[i].text) {
            i += 1;
            continue;
        }
        let start = i;
        let mut end = i;
        let mut non_punct_count = 1usize;
        while end + 1 < n {
            let prev_txt = syllables[end].text.as_str();
            let next_txt = syllables[end + 1].text.as_str();
            if !can_join_raw_syllables_without_ws(prev_txt, next_txt) {
                break;
            }
            if is_melisma_word_piece_syllable(next_txt) {
                end += 1;
                non_punct_count += 1;
            } else if is_pure_word_join_punct_syllable(next_txt) {
                end += 1;
            } else {
                break;
            }
        }
        let mut eff_end = end;
        while eff_end > start && !is_melisma_word_piece_syllable(&syllables[eff_end].text) {
            eff_end -= 1;
        }
        if non_punct_count >= 2 {
            let first_start = syllables[start..=eff_end]
                .iter()
                .map(|s| s.start_sec)
                .fold(f64::INFINITY, f64::min);
            let last_end = syllables[start..=eff_end]
                .iter()
                .map(|s| s.end_sec)
                .fold(f64::NEG_INFINITY, f64::max);
            let merged_dur = last_end - first_start;
            if merged_dur.is_finite() && (TTML_MELISMA_MIN_DUR_SEC..=30.0).contains(&merged_dur) {
                for syl in &mut syllables[start..=eff_end] {
                    syl.is_explicit_emphasis = true;
                    syl.is_sustained = true;
                }
            }
        }
        i = end + 1;
    }
}

fn recompute_utf16_offsets_ex(
    text: &mut String,
    syllables: &mut [LyricSyllable],
    allow_auto_sustained: bool,
) {
    let mut rebuilt = String::new();
    let mut u16_cursor = 0u32;
    let last_non_empty_idx = syllables
        .iter()
        .rposition(|s| !s.text.trim().is_empty());

    for (idx, syl) in syllables.iter_mut().enumerate() {
        let u16_len = syl.text.encode_utf16().count() as u32;
        syl.utf16_start = u16_cursor;
        syl.utf16_len = u16_len;

        if allow_auto_sustained {
            let dur = syl.end_sec - syl.start_sec;
            let is_line_end_trailing = last_non_empty_idx == Some(idx);
            let max_dur = if is_line_end_trailing {
                AUTO_EMPH_LINE_END_SILENCE_GUARD_SEC
            } else {
                AUTO_EMPH_CJK_MAX_DUR_SEC
            };
            let trimmed = syl.text.trim();
            let cjk_chars = trimmed.chars().filter(|&c| is_cjk_char(c)).count();
            let non_cjk_alpha_chars = trimmed
                .chars()
                .filter(|&c| !is_cjk_char(c) && c.is_alphabetic())
                .count();
            let sustained_by_dur = if !dur.is_finite() || dur <= 0.0 || dur > max_dur {
                false
            } else if cjk_chars == 1 && non_cjk_alpha_chars == 0 {
                // Plan A raised CJK single-character auto-emphasis threshold: >= 1.35s
                dur >= AUTO_EMPH_CJK_MIN_DUR_SEC
            } else if cjk_chars == 0
                && (AUTO_EMPH_LATIN_MIN_ALPHA_LEN..=AUTO_EMPH_LATIN_MAX_ALPHA_LEN)
                    .contains(&non_cjk_alpha_chars)
            {
                // Plan A raised single-<span> Latin word auto-emphasis threshold:
                // >= 1.45s AND alphabetic length 2..=8 AND avg >= 0.30s/char (single word only)
                let is_single_word = !trimmed.chars().any(char::is_whitespace);
                let avg_char_dur = dur / (non_cjk_alpha_chars as f64);
                is_single_word
                    && dur >= AUTO_EMPH_LATIN_MIN_DUR_SEC
                    && avg_char_dur >= AUTO_EMPH_LATIN_MIN_AVG_CHAR_SEC
            } else {
                false
            };
            syl.is_sustained = syl.is_explicit_emphasis || syl.is_sustained || sustained_by_dur;
        } else {
            // Enhanced LRC infers ends from the next token start (not real vocal holds):
            // NEVER set heuristic `sustained_by_dur = true`.
            syl.is_sustained = syl.is_explicit_emphasis;
        }

        rebuilt.push_str(&syl.text);
        u16_cursor += u16_len;
    }
    *text = rebuilt;
}

fn recompute_utf16_offsets(text: &mut String, syllables: &mut [LyricSyllable]) {
    recompute_utf16_offsets_ex(text, syllables, true);
}

/// Subdivides a line `[start_sec, end_sec]` into natural grapheme/word syllables when explicitly requested
pub fn synthesize_natural_syllables(text: &str, start_sec: f64, end_sec: f64) -> Vec<LyricSyllable> {
    let mut tokens: Vec<String> = Vec::new();
    let mut cur = String::new();

    for ch in text.chars() {
        let is_cjk = matches!(
            ch as u32,
            0x3040..=0x30FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xAC00..=0xD7AF
        );
        if is_cjk {
            if !cur.is_empty() {
                tokens.push(std::mem::take(&mut cur));
            }
            tokens.push(ch.to_string());
        } else if ch.is_whitespace() {
            cur.push(ch);
            tokens.push(std::mem::take(&mut cur));
        } else {
            cur.push(ch);
        }
    }
    if !cur.is_empty() {
        tokens.push(cur);
    }
    if tokens.is_empty() {
        return Vec::new();
    }

    let weights: Vec<f64> = tokens
        .iter()
        .map(|tok| {
            let trimmed = tok.trim();
            if trimmed.is_empty() {
                0.15
            } else {
                let c_len = trimmed.chars().count();
                if c_len == 1
                    && trimmed.chars().all(|c| {
                        matches!(
                            c as u32,
                            0x3040..=0x30FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xAC00..=0xD7AF
                        )
                    })
                {
                    1.0
                } else {
                    0.65 + (c_len as f64) * 0.14
                }
            }
        })
        .collect();

    let total_w: f64 = weights.iter().sum::<f64>().max(0.01);
    let active_span = ((end_sec - start_sec) * 0.90).clamp(0.25, 12.0);
    let mut acc_t = start_sec;
    let mut u16_pos = 0u32;
    let mut out = Vec::with_capacity(tokens.len());

    for (tok, w) in tokens.into_iter().zip(weights.into_iter()) {
        let dur = active_span * (w / total_w);
        let u16_len = tok.encode_utf16().count() as u32;
        out.push(LyricSyllable {
            text: tok,
            start_sec: acc_t,
            end_sec: acc_t + dur,
            utf16_start: u16_pos,
            utf16_len: u16_len,
            is_sustained: false,
            is_explicit_emphasis: false,
        });
        acc_t += dur;
        u16_pos += u16_len;
    }
    out
}

/// Strips nested `<span ttm:role="x-translation">` and `<span ttm:role="x-roman">` blocks from a TTML fragment.
fn strip_ttml_aux_role_spans(fragment: &str) -> String {
    let mut cleaned = String::with_capacity(fragment.len());
    let mut cursor = 0usize;
    while let Some(rel_open) = fragment[cursor..].find("<span") {
        let open_idx = cursor + rel_open;
        cleaned.push_str(&fragment[cursor..open_idx]);
        let Some(rel_gt) = fragment[open_idx..].find('>') else {
            cleaned.push_str(&fragment[open_idx..]);
            cursor = fragment.len();
            break;
        };
        let head = &fragment[open_idx..open_idx + rel_gt + 1];
        let role = extract_xml_attr(head, "ttm:role")
            .or_else(|| extract_xml_attr(head, "role"))
            .unwrap_or("");
        if role == "x-translation" || role == "x-roman" {
            if head.ends_with("/>") {
                cursor = open_idx + rel_gt + 1;
                continue;
            }
            let mut depth = 1i32;
            let mut scan = open_idx + rel_gt + 1;
            while scan < fragment.len() {
                if fragment[scan..].starts_with("<span") {
                    let sub_self_close = fragment[scan..]
                        .find('>')
                        .is_some_and(|g| fragment[scan..scan + g + 1].ends_with("/>"));
                    if !sub_self_close {
                        depth += 1;
                    }
                    scan += 5;
                } else if fragment[scan..].starts_with("</span>") {
                    depth -= 1;
                    scan += 7;
                    if depth == 0 {
                        break;
                    }
                } else {
                    let ch_len = fragment[scan..]
                        .chars()
                        .next()
                        .map(|c| c.len_utf8())
                        .unwrap_or(1);
                    scan += ch_len;
                }
            }
            cursor = scan;
        } else {
            cleaned.push_str(head);
            cursor = open_idx + rel_gt + 1;
        }
    }
    if cursor < fragment.len() {
        cleaned.push_str(&fragment[cursor..]);
    }
    cleaned
}

/// Parses Apple Music / AMLL TTML XML into `ParsedLyrics` (supporting syllable spans, x-bg backing vocals, x-translation, x-roman stripping, duet agents, and songwriters)
pub fn parse_ttml_lyrics(ttml: &str, source_label: &str) -> Option<ParsedLyrics> {
    static P_RE: Lazy<Regex> =
        Lazy::new(|| Regex::new(r"(?s)<p\b([^>]*)>(.*?)</p>").expect("valid p regex"));
    static STYLE_RE: Lazy<Regex> =
        Lazy::new(|| Regex::new(r"(?s)<style\b([^>]*)/?>").expect("valid style regex"));
    static SW_RE: Lazy<Regex> = Lazy::new(|| {
        Regex::new(r"(?s)<songwriter\b[^>]*>(.*?)</songwriter>").expect("valid songwriter regex")
    });
    static TRANSLATIONS_CONTAINER_RE: Lazy<Regex> = Lazy::new(|| {
        Regex::new(r"(?s)<translations(?:\s[^>]*?[^/])?>(.*?)</translations>")
            .expect("valid translations container regex")
    });
    static TRANSLATION_LANG_RE: Lazy<Regex> = Lazy::new(|| {
        Regex::new(r"(?s)<translation(?:\s([^>]*?[^/]))?>(.*?)</translation>")
            .expect("valid translation regex")
    });
    static TRANS_BLOCK_RE: Lazy<Regex> = Lazy::new(|| {
        Regex::new(r#"(?s)<text\b[^>]*\bfor=["']([^"']+)["'][^>]*>(.*?)</text>"#)
            .expect("valid trans text regex")
    });

    let ttml = ttml.trim_start_matches('\u{feff}');

    // Reject unsynced static TTML (`itunes:timing="None"`) and capture root `<tt xml:lang="...">`
    let mut source_lang: Option<String> = None;
    if let Some(tt_open) = ttml.find("<tt") {
        if let Some(tt_gt) = ttml[tt_open..].find('>') {
            let tt_head = &ttml[tt_open..tt_open + tt_gt + 1];
            if extract_xml_attr(tt_head, "itunes:timing")
                .is_some_and(|v| v.eq_ignore_ascii_case("none"))
            {
                return None;
            }
            source_lang = extract_xml_attr(tt_head, "xml:lang")
                .or_else(|| extract_xml_attr(tt_head, "lang"))
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string());
        }
    }

    let mut songwriters = Vec::new();
    for cap in SW_RE.captures_iter(ttml) {
        let name = strip_all_xml_tags(&cap[1]).trim().to_string();
        if !name.is_empty() && !songwriters.contains(&name) {
            songwriters.push(name);
        }
    }

    // Collect any `<style xml:id="..." tts:fontWeight="bold" .../>` emphasis style IDs declared in `<styling>`
    let mut emph_style_ids: Vec<String> = Vec::new();
    for s_cap in STYLE_RE.captures_iter(ttml) {
        let s_attrs = &s_cap[1];
        if attrs_have_explicit_emphasis(s_attrs, &[]) {
            if let Some(id) = extract_xml_attr(s_attrs, "xml:id")
                .or_else(|| extract_xml_attr(s_attrs, "id"))
                .map(str::trim)
                .filter(|v| !v.is_empty())
            {
                if !emph_style_ids.iter().any(|existing| existing == id) {
                    emph_style_ids.push(id.to_string());
                }
            }
        }
    }

    // Header `<translations><translation><text for="L1">...` map by `itunes:key`:
    // STRICTLY scoped inside `<translations>...</translations>` so `<transliterations>` Romaji
    // (`muteki no egao de...`) NEVER leaks into `header_translations`!
    let mut zh_header_translations = HashMap::new();
    let mut any_header_translations = HashMap::new();
    for c_cap in TRANSLATIONS_CONTAINER_RE.captures_iter(ttml) {
        let tr_container = &c_cap[1];
        let mut had_lang_blocks = false;
        for t_cap in TRANSLATION_LANG_RE.captures_iter(tr_container) {
            had_lang_blocks = true;
            let t_attrs = t_cap.get(1).map(|m| m.as_str()).unwrap_or("");
            let t_body = &t_cap[2];
            let language = ttml_language(t_attrs);
            let is_zh = language.is_some_and(|l| l.to_ascii_lowercase().starts_with("zh"));
            for cap in TRANS_BLOCK_RE.captures_iter(t_body) {
                let key = cap[1].trim().to_string();
                let val = strip_all_xml_tags(&cap[2]).trim().to_string();
                if !key.is_empty() && !val.is_empty() {
                    let translation = (val, language.map(str::to_owned));
                    if is_zh {
                        zh_header_translations.entry(key.clone()).or_insert_with(|| translation.clone());
                    }
                    any_header_translations.entry(key).or_insert(translation);
                }
            }
        }
        if !had_lang_blocks {
            for cap in TRANS_BLOCK_RE.captures_iter(tr_container) {
                let key = cap[1].trim().to_string();
                let val = strip_all_xml_tags(&cap[2]).trim().to_string();
                if !key.is_empty() && !val.is_empty() {
                    any_header_translations.entry(key).or_insert((val, None));
                }
            }
        }
    }
    let header_translations = if !zh_header_translations.is_empty() {
        zh_header_translations
    } else {
        any_header_translations
    };

    let mut primary_agent: Option<String> = None;
    let mut any_word_sync = false;
    let mut lines = Vec::new();

    for cap in P_RE.captures_iter(ttml) {
        let p_attrs = &cap[1];
        let mut p_body = cap[2].to_string();

        let p_begin = extract_xml_attr(p_attrs, "begin").and_then(parse_timestamp_str);
        let p_dur = extract_xml_attr(p_attrs, "dur").and_then(parse_timestamp_str);
        let p_end = extract_xml_attr(p_attrs, "end")
            .and_then(parse_timestamp_str)
            .or_else(|| p_begin.zip(p_dur).map(|(b, d)| b + d).filter(|v| v.is_finite()));
        let itunes_key = extract_xml_attr(p_attrs, "itunes:key").map(|s| s.to_string());
        let agent = extract_xml_attr(p_attrs, "ttm:agent").map(|s| s.to_string());

        let is_duet_secondary = if let Some(ref ag) = agent {
            if ag == "v2" || ag == "v2000" {
                true
            } else if let Some(ref prim) = primary_agent {
                prim != ag
            } else {
                primary_agent = Some(ag.clone());
                false
            }
        } else {
            false
        };

        let p_outer_emph = attrs_have_explicit_emphasis(p_attrs, &emph_style_ids);

        let mut inline_translation: Option<String> = None;
        let mut inline_translation_language: Option<String> = None;
        let mut bg_syllables: Vec<LyricSyllable> = Vec::new();
        let mut bg_open_end_indices: Vec<usize> = Vec::new();
        let mut bg_untimed_parts: Vec<String> = Vec::new();
        let mut bg_explicit_end: Option<f64> = None;

        // Extract nested `<span ttm:role="x-translation">`, `<span ttm:role="x-bg">`, and strip `<span ttm:role="x-roman">`,
        // while tracking outer emphasis stack so `<span tts:fontWeight="bold"><span ttm:role="x-bg">...</span></span>` inherits too!
        let mut cleaned_body = String::with_capacity(p_body.len());
        let mut outer_emph_stack: Vec<bool> = Vec::new();
        let mut cursor = 0usize;
        while cursor < p_body.len() {
            let Some(rel_lt) = p_body[cursor..].find('<') else {
                cleaned_body.push_str(&p_body[cursor..]);
                break;
            };
            let lt_idx = cursor + rel_lt;
            cleaned_body.push_str(&p_body[cursor..lt_idx]);
            let Some(rel_gt) = p_body[lt_idx..].find('>') else {
                cleaned_body.push_str(&p_body[lt_idx..]);
                break;
            };
            let tag_end = lt_idx + rel_gt + 1;
            let head = &p_body[lt_idx..tag_end];
            if is_ttml_span_close_tag(head) {
                outer_emph_stack.pop();
                cleaned_body.push_str(head);
                cursor = tag_end;
                continue;
            }
            if is_ttml_span_open_tag(head) {
                let role = extract_xml_attr(head, "ttm:role")
                    .or_else(|| extract_xml_attr(head, "role"))
                    .unwrap_or("");
                let self_close = is_self_closing_xml_tag(head);
                if role == "x-translation" || role == "x-bg" || role == "x-roman" {
                    if self_close {
                        cursor = tag_end;
                        continue;
                    }
                    // Find matching `</span>` accounting for nested syllable `<span>` inside `x-bg` / `x-roman`!
                    let mut depth = 1i32;
                    let mut scan = tag_end;
                    let inner_start = scan;
                    let mut inner_end = p_body.len();
                    while scan < p_body.len() {
                        if let Some(sub_rel_lt) = p_body[scan..].find('<') {
                            let sub_lt = scan + sub_rel_lt;
                            let Some(sub_rel_gt) = p_body[sub_lt..].find('>') else {
                                scan = p_body.len();
                                break;
                            };
                            let sub_end = sub_lt + sub_rel_gt + 1;
                            let sub_tag = &p_body[sub_lt..sub_end];
                            if is_ttml_span_open_tag(sub_tag) {
                                if !is_self_closing_xml_tag(sub_tag) {
                                    depth += 1;
                                }
                            } else if is_ttml_span_close_tag(sub_tag) {
                                depth -= 1;
                                if depth == 0 {
                                    inner_end = sub_lt;
                                    scan = sub_end;
                                    break;
                                }
                            }
                            scan = sub_end;
                        } else {
                            scan = p_body.len();
                        }
                    }
                    let inner = &p_body[inner_start..inner_end];
                    if role == "x-translation" {
                        let tr = strip_all_xml_tags(inner).trim().to_string();
                        if !tr.is_empty() {
                            inline_translation = Some(tr);
                            inline_translation_language = ttml_language(head).map(str::to_owned);
                        }
                    } else if role == "x-bg" {
                        let inherited_bg_emph = p_outer_emph
                            || outer_emph_stack.last().copied().unwrap_or(false)
                            || attrs_have_explicit_emphasis(head, &emph_style_ids);
                        let bg_tag_begin =
                            extract_xml_attr(head, "begin").and_then(parse_timestamp_str);
                        let bg_tag_dur =
                            extract_xml_attr(head, "dur").and_then(parse_timestamp_str);
                        let bg_tag_end = extract_xml_attr(head, "end")
                            .and_then(parse_timestamp_str)
                            .or_else(|| {
                                bg_tag_begin
                                    .zip(bg_tag_dur)
                                    .map(|(b, d)| b + d)
                                    .filter(|v| v.is_finite())
                            });
                        if let Some(te) = bg_tag_end {
                            bg_explicit_end =
                                Some(bg_explicit_end.map_or(te, |prev| prev.max(te)));
                        }
                        let bg_vocal_only = strip_ttml_aux_role_spans(inner);
                        let mut bg_syls = parse_ttml_inline_spans_ex(
                            &bg_vocal_only,
                            inherited_bg_emph,
                            &emph_style_ids,
                        );
                        if bg_syls.is_empty() {
                            let raw_bg = strip_all_xml_tags(&bg_vocal_only).trim().to_string();
                            if !raw_bg.is_empty() {
                                if let Some(b) = bg_tag_begin {
                                    let e = match bg_tag_end {
                                        Some(te) => te.max(b + 0.05),
                                        None => {
                                            // Defer `p_end` fallback until after `<p>`-relative
                                            // normalization so relative `begin` never mixes with
                                            // absolute `p_end`.
                                            bg_open_end_indices.push(bg_syllables.len());
                                            b + 0.05
                                        }
                                    };
                                    bg_syls.push(LyricSyllable {
                                        text: raw_bg,
                                        start_sec: b,
                                        end_sec: e,
                                        utf16_start: 0,
                                        utf16_len: 0,
                                        is_sustained: inherited_bg_emph,
                                        is_explicit_emphasis: inherited_bg_emph,
                                    });
                                } else {
                                    bg_untimed_parts.push(raw_bg);
                                }
                            }
                        }
                        if !bg_syls.is_empty() {
                            if let Some(prev_last) = bg_syllables.last_mut() {
                                let needs_sp = !prev_last.text.ends_with(char::is_whitespace)
                                    && !bg_syls[0].text.starts_with(char::is_whitespace);
                                if needs_sp {
                                    prev_last.text.push(' ');
                                }
                            }
                            bg_syllables.extend(bg_syls);
                        }
                    }
                    cursor = scan;
                    continue;
                }
                if !self_close {
                    let parent_emph = outer_emph_stack.last().copied().unwrap_or(false);
                    let cur_emph =
                        parent_emph || attrs_have_explicit_emphasis(head, &emph_style_ids);
                    outer_emph_stack.push(cur_emph);
                }
            }
            cleaned_body.push_str(head);
            cursor = tag_end;
        }
        p_body = cleaned_body;

        let mut syllables = parse_ttml_inline_spans_ex(&p_body, p_outer_emph, &emph_style_ids);
        let has_word = !syllables.is_empty();
        if has_word {
            // Normalize `<p>`-relative span timestamps if authored relative to `p_begin`
            if let Some(pb) = p_begin.filter(|&v| v > 1.0) {
                let first_s = syllables[0].start_sec;
                let last_e = syllables.last().map(|s| s.end_sec).unwrap_or(first_s);
                let p_span = p_end.map(|pe| (pe - pb).max(0.5)).unwrap_or(15.0);
                if first_s + 0.5 < pb && last_e <= p_span + 0.5 {
                    let main_span = p_end
                        .map(|pe| (pe - pb).max(0.5))
                        .unwrap_or_else(|| last_e.max(0.5));
                    let bg_rel_cap = (main_span + 10.0).max(15.5);
                    for s in &mut syllables {
                        s.start_sec += pb;
                        s.end_sec += pb;
                    }
                    // Decide `<p>`-relative shifting for `bg_syllables` atomically as a group so
                    // small `p_begin` never splits a multi-syllable `x-bg` phrase or misses
                    // relative `x-bg` starting past `p_begin`, while already-absolute `x-bg` is
                    // never double-shifted.
                    let bg_should_shift = if bg_syllables.is_empty() {
                        false
                    } else {
                        let bg_min_s = bg_syllables
                            .iter()
                            .map(|bs| bs.start_sec)
                            .fold(f64::INFINITY, f64::min);
                        let bg_max_e = bg_syllables
                            .iter()
                            .enumerate()
                            .map(|(idx, bs)| {
                                if bg_open_end_indices.contains(&idx) {
                                    bs.start_sec
                                } else {
                                    bs.end_sec
                                }
                            })
                            .fold(0.0f64, f64::max);
                        bg_max_e <= bg_rel_cap
                            && (bg_min_s + 0.5 < pb || bg_min_s <= main_span + 0.5)
                    };
                    if bg_should_shift {
                        for bs in &mut bg_syllables {
                            bs.start_sec += pb;
                            bs.end_sec += pb;
                        }
                    }
                    if let Some(be) = bg_explicit_end.as_mut() {
                        let shift_be = if bg_syllables.is_empty() {
                            *be <= bg_rel_cap && (*be < pb || pb <= main_span + 2.0)
                        } else {
                            bg_should_shift && *be <= bg_rel_cap
                        };
                        if shift_be {
                            *be += pb;
                        }
                    }
                }
            }
            any_word_sync = true;
        }

        for idx in bg_open_end_indices {
            if let Some(bs) = bg_syllables.get_mut(idx) {
                bs.end_sec = p_end
                    .unwrap_or(bs.start_sec + 2.0)
                    .max(bs.start_sec + 0.05);
            }
        }

        // Finalize attached background vocals (`x-bg`) after timestamp normalization so UTF-16
        // offsets and `bg_text` remain 100% aligned even across multiple `x-bg` blocks!
        let mut bg_text_opt: Option<String> = None;
        if !bg_syllables.is_empty() {
            while bg_syllables.first().is_some_and(|s| s.text.trim().is_empty()) {
                bg_syllables.remove(0);
            }
            while bg_syllables.last().is_some_and(|s| s.text.trim().is_empty()) {
                bg_syllables.pop();
            }
            if let Some(first_bg) = bg_syllables.first_mut() {
                first_bg.text = first_bg.text.trim_start().to_string();
            }
            if let Some(last_bg) = bg_syllables.last_mut() {
                last_bg.text = last_bg.text.trim_end().to_string();
            }
            if !bg_syllables.is_empty() {
                mark_ttml_melisma_explicit_emphasis(&mut bg_syllables);
                let mut bg_str = String::new();
                recompute_utf16_offsets(&mut bg_str, &mut bg_syllables);
                if !bg_str.trim().is_empty() {
                    bg_text_opt = Some(bg_str);
                } else {
                    bg_syllables.clear();
                }
            }
        } else if !bg_untimed_parts.is_empty() {
            let joined = bg_untimed_parts.join(" ");
            if !joined.trim().is_empty() {
                bg_text_opt = Some(joined);
            }
        }

        let bg_max_end = bg_syllables
            .iter()
            .filter(|s| s.end_sec.is_finite())
            .map(|s| s.end_sec)
            .chain(bg_explicit_end.into_iter().filter(|v| v.is_finite()))
            .reduce(f64::max);

        let mut main_text = String::new();
        let (start_sec, end_sec) = if has_word {
            mark_ttml_melisma_explicit_emphasis(&mut syllables);
            recompute_utf16_offsets(&mut main_text, &mut syllables);
            let s0 = p_begin.unwrap_or_else(|| syllables.first().map(|s| s.start_sec).unwrap_or(0.0));
            let main_last_end = syllables.last().map(|s| s.end_sec).unwrap_or(s0 + 3.0);
            let s1_base = p_end.map(|pe| pe.max(main_last_end)).unwrap_or(main_last_end);
            let s1 = bg_max_end.map_or(s1_base, |be| s1_base.max(be));
            (s0, s1.max(s0 + 0.1))
        } else {
            main_text = strip_all_xml_tags(&p_body).trim().to_string();
            let s0 = match p_begin {
                Some(v) => v,
                None => continue,
            };
            let s1_base = p_end.unwrap_or(s0 + 4.0).max(s0 + 0.25);
            let s1 = bg_max_end.map_or(s1_base, |be| s1_base.max(be));
            (s0, s1)
        };

        if main_text.trim().is_empty() {
            continue;
        }

        let (translation, translation_language) = if inline_translation.is_some() {
            (inline_translation, inline_translation_language)
        } else if let Some((text, tag)) = itunes_key.as_ref().and_then(|k| header_translations.get(k)) {
            (Some(text.clone()), tag.clone())
        } else {
            (None, None)
        };
        let line_language = ttml_language(p_attrs).map(str::to_owned);
        let language_spans = ttml_language_spans(&p_body, &main_text);

        let is_rtl = contains_rtl_chars(&main_text);
        let (word_cjk_units, char_units) = if has_word {
            (
                build_word_cjk_units_from_syllables(&syllables),
                build_char_units_from_syllables(&syllables),
            )
        } else {
            (Vec::new(), Vec::new())
        };
        let bg_word_cjk_units = build_word_cjk_units_from_syllables(&bg_syllables);
        let bg_char_units = build_char_units_from_syllables(&bg_syllables);
        lines.push(LyricLine {
            start_sec,
            end_sec,
            text: main_text,
            language: line_language,
            language_spans,
            syllables,
            word_cjk_units,
            char_units,
            has_word_sync: has_word,
            bg_text: bg_text_opt,
            bg_syllables,
            bg_word_cjk_units,
            bg_char_units,
            translation,
            translation_language,
            romaji: None,
            is_duet_secondary,
            is_rtl,
        });
    }

    if lines.is_empty() {
        return None;
    }

    lines.sort_by(|a, b| a.start_sec.total_cmp(&b.start_sec));

    // Cap line-only TTML `end_sec` cleanly when no explicit `end` was authored (never truncating timed `x-bg`!)
    for i in 0..lines.len().saturating_sub(1) {
        if !lines[i].has_word_sync {
            let ns = lines[i + 1].start_sec;
            let bg_floor = lines[i]
                .bg_time_range()
                .map(|(_, e)| e)
                .unwrap_or(lines[i].start_sec + 0.25);
            if lines[i].end_sec > ns {
                lines[i].end_sec = ns.max(lines[i].start_sec + 0.25).max(bg_floor);
            }
        }
    }

    Some(ParsedLyrics {
        source_name: source_label.to_string(),
        is_syllable_synced: any_word_sync,
        lines,
        songwriters,
        source_lang,
    })
}

#[inline]
fn is_ttml_span_open_tag(tag: &str) -> bool {
    let b = tag.as_bytes();
    if b.len() < 6 || b[0] != b'<' || !b[1..5].eq_ignore_ascii_case(b"span") {
        return false;
    }
    matches!(b[5], b' ' | b'\t' | b'\r' | b'\n' | b'>' | b'/')
}

#[inline]
fn is_ttml_span_close_tag(tag: &str) -> bool {
    let b = tag.as_bytes();
    if b.len() < 7 || b[0] != b'<' || b[1] != b'/' || !b[2..6].eq_ignore_ascii_case(b"span") {
        return false;
    }
    matches!(b[6], b' ' | b'\t' | b'\r' | b'\n' | b'>')
}

#[inline]
fn is_self_closing_xml_tag(tag: &str) -> bool {
    let trimmed = tag.trim_end();
    trimmed.ends_with("/>")
}

fn attrs_have_explicit_emphasis(attrs: &str, emph_style_ids: &[String]) -> bool {
    let lower_attrs = attrs.to_ascii_lowercase();
    if lower_attrs.contains("emphasis") {
        let explicit_none = extract_xml_attr(attrs, "tts:textEmphasis")
            .or_else(|| extract_xml_attr(attrs, "textEmphasis"))
            .is_some_and(|v| v.trim().eq_ignore_ascii_case("none"));
        if !explicit_none {
            return true;
        }
    }
    if extract_xml_attr(attrs, "tts:fontStyle")
        .or_else(|| extract_xml_attr(attrs, "fontStyle"))
        .is_some_and(|v| {
            let t = v.trim();
            t.eq_ignore_ascii_case("italic") || t.eq_ignore_ascii_case("oblique")
        })
    {
        return true;
    }
    if extract_xml_attr(attrs, "tts:fontWeight")
        .or_else(|| extract_xml_attr(attrs, "fontWeight"))
        .is_some_and(|v| {
            let t = v.trim();
            t.eq_ignore_ascii_case("bold")
                || t.eq_ignore_ascii_case("bolder")
                || t.parse::<u32>().is_ok_and(|w| w >= 600)
        })
    {
        return true;
    }
    if extract_xml_attr(attrs, "ttm:role")
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("x-emphasis"))
    {
        return true;
    }
    if !emph_style_ids.is_empty() {
        if let Some(style_val) = extract_xml_attr(attrs, "style") {
            if style_val
                .split_whitespace()
                .any(|tok| emph_style_ids.iter().any(|id| id == tok))
            {
                return true;
            }
        }
    }
    false
}

fn normalize_inter_span_xml_text(raw: &str) -> String {
    let unescaped = unescape_xml_entities(raw);
    let mut norm = String::with_capacity(unescaped.len());
    let mut prev_ws = false;
    for ch in unescaped.chars() {
        if ch.is_whitespace() {
            if !prev_ws {
                norm.push(' ');
                prev_ws = true;
            }
        } else {
            prev_ws = false;
            norm.push(ch);
        }
    }
    norm
}

/// Proper recursive/stack-based TTML inline `<span>` traversal:
/// - Propagates explicit emphasis (`tts:fontWeight="bold"`, `tts:fontStyle="italic"`,
///   emphasis attributes, or `<style>` emphasis IDs) from ANY outer `<span>` (or `<p>`)
///   down to all nested `<span begin="..." end="...">` syllable/word children!
/// - Also supports inner untimed emphasis spans nested inside a timed `<span>`!
/// - Preserves inter-span whitespace & punctuation verbatim and skips excluded auxiliary role subtrees.
fn parse_ttml_inline_spans_ex(
    fragment: &str,
    inherited_emph: bool,
    emph_style_ids: &[String],
) -> Vec<LyricSyllable> {
    struct SpanFrame {
        emph: bool,
        skip_subtree: bool,
        timing: Option<(f64, f64)>,
        emitted_child_syllable: bool,
        own_text: String,
        child_untimed_emph: bool,
    }

    let mut out: Vec<LyricSyllable> = Vec::new();
    let mut stack: Vec<SpanFrame> = Vec::new();
    let mut pending_prefix = String::new();
    let mut pending_inter_text = String::new();

    let flush_inter_text = |out: &mut Vec<LyricSyllable>, pending_inter: &mut String| {
        if !pending_inter.is_empty() {
            if let Some(prev) = out.last_mut() {
                prev.text.push_str(pending_inter);
            }
            pending_inter.clear();
        }
    };

    let mut pos = 0usize;
    while pos < fragment.len() {
        if fragment[pos..].starts_with("<!--") {
            if let Some(end_rel) = fragment[pos + 4..].find("-->") {
                pos += 4 + end_rel + 3;
            } else {
                break;
            }
            continue;
        }
        let next_lt = fragment[pos..].find('<');
        let text_end = match next_lt {
            Some(rel) => pos + rel,
            None => fragment.len(),
        };
        if text_end > pos {
            let raw_chunk = &fragment[pos..text_end];
            let in_skip = stack.last().is_some_and(|f| f.skip_subtree);
            if !in_skip {
                let top_emph = stack.last().map(|f| f.emph).unwrap_or(inherited_emph);
                let active_timed_idx = stack
                    .iter()
                    .rposition(|f| f.timing.is_some());
                if let Some(t_idx) = active_timed_idx.filter(|&idx| !stack[idx].emitted_child_syllable)
                {
                    let unescaped = unescape_xml_entities(raw_chunk);
                    if !unescaped.is_empty() {
                        if top_emph && !unescaped.trim().is_empty() {
                            stack[t_idx].child_untimed_emph = true;
                        }
                        stack[t_idx].own_text.push_str(&unescaped);
                    }
                } else {
                    let norm = normalize_inter_span_xml_text(raw_chunk);
                    if !norm.is_empty() {
                        if !out.is_empty() {
                            pending_inter_text.push_str(&norm);
                        } else {
                            let lead = norm.trim_start();
                            if !lead.is_empty() {
                                pending_prefix.push_str(lead);
                            }
                        }
                    }
                }
            }
            pos = text_end;
            continue;
        }

        // Handle `<...>` XML tag starting at `pos`
        let Some(gt_rel) = fragment[pos..].find('>') else {
            break;
        };
        let tag_end = pos + gt_rel + 1;
        let tag = &fragment[pos..tag_end];
        pos = tag_end;

        if is_ttml_span_open_tag(tag) {
            if is_self_closing_xml_tag(tag) {
                continue;
            }
            let attrs_end = tag.len().saturating_sub(1);
            let attrs = &tag[5..attrs_end];
            let parent_skip = stack.last().is_some_and(|f| f.skip_subtree);
            let role = extract_xml_attr(attrs, "ttm:role")
                .or_else(|| extract_xml_attr(attrs, "role"))
                .unwrap_or("");
            let skip_subtree =
                parent_skip || role == "x-translation" || role == "x-bg" || role == "x-roman";
            let parent_emph = stack.last().map(|f| f.emph).unwrap_or(inherited_emph);
            let self_emph = !skip_subtree && attrs_have_explicit_emphasis(attrs, emph_style_ids);
            let emph = parent_emph || self_emph;
            let timing = if skip_subtree {
                None
            } else {
                extract_xml_attr(attrs, "begin")
                    .and_then(parse_timestamp_str)
                    .map(|b| {
                        let e = extract_xml_attr(attrs, "end")
                            .and_then(parse_timestamp_str)
                            .or_else(|| {
                                extract_xml_attr(attrs, "dur")
                                    .and_then(parse_timestamp_str)
                                    .map(|d| b + d)
                                    .filter(|v| v.is_finite())
                            })
                            .unwrap_or(b + 0.22);
                        (b, e.max(b + 0.03))
                    })
            };
            if timing.is_some() {
                flush_inter_text(&mut out, &mut pending_inter_text);
            }
            stack.push(SpanFrame {
                emph,
                skip_subtree,
                timing,
                emitted_child_syllable: false,
                own_text: String::new(),
                child_untimed_emph: false,
            });
        } else if is_ttml_span_close_tag(tag) {
            if let Some(frame) = stack.pop() {
                if !frame.skip_subtree && !frame.emitted_child_syllable {
                    if let Some((b, e)) = frame.timing {
                        let mut txt = frame.own_text;
                        if !pending_prefix.is_empty() {
                            pending_prefix.push_str(&txt);
                            txt = std::mem::take(&mut pending_prefix);
                        }
                        if !txt.is_empty() {
                            flush_inter_text(&mut out, &mut pending_inter_text);
                            let explicit_emph = frame.emph || frame.child_untimed_emph;
                            out.push(LyricSyllable {
                                text: txt,
                                start_sec: b,
                                end_sec: e,
                                utf16_start: 0,
                                utf16_len: 0,
                                is_sustained: explicit_emph,
                                is_explicit_emphasis: explicit_emph,
                            });
                            for anc in &mut stack {
                                if anc.timing.is_some() {
                                    anc.emitted_child_syllable = true;
                                }
                            }
                        }
                    }
                }
            }
        }
        // Any other inline XML tag (e.g. `<br/>`, `<ruby>`) is ignored cleanly
    }

    let tail = pending_inter_text.trim_end();
    if !tail.is_empty() {
        if let Some(last) = out.last_mut() {
            last.text.push_str(tail);
        }
    }
    out
}

/// Parses optional standard LRC/YRC `[offset:±ms]` header tag and returns the offset in seconds.
/// Standard LRC sign convention:
/// - positive `+N` ms shifts lyric timestamps EARLIER by `N` ms (`t - N/1000`),
/// - negative `-N` ms delays lyric timestamps LATER by `N` ms (`t + |N|/1000`).
/// Ignores non-finite or extreme (> ±60s) bogus uploader offsets.
fn parse_lrc_offset_sec_opt(raw: &str) -> Option<f64> {
    static OFFSET_RE: Lazy<Regex> = Lazy::new(|| {
        Regex::new(r"(?i)\[offset:\s*([+-]?\d+(?:\.\d+)?)\s*\]").expect("valid lrc offset regex")
    });
    for line in raw.trim_start_matches('\u{feff}').lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('{') {
            continue;
        }
        if let Some(cap) = OFFSET_RE.captures(trimmed) {
            if let Ok(ms) = cap[1].parse::<f64>() {
                if ms.is_finite() && ms.abs() <= 60_000.0 {
                    return Some(ms / 1000.0);
                }
            }
        }
    }
    None
}

/// Parses NetEase Cloud Music word-by-word YRC (`[lineStartMs,lineDurMs](wStartMs,wDurMs,0)字...`) + optional `tlyric`
pub fn parse_yrc_lyrics(yrc: &str, tlyric: Option<&str>) -> Option<ParsedLyrics> {
    static LINE_HDR_RE: Lazy<Regex> =
        Lazy::new(|| Regex::new(r"^\[(\d+),(\d+)\](.*)$").expect("valid yrc line regex"));
    static WORD_TAG_RE: Lazy<Regex> =
        Lazy::new(|| Regex::new(r"\((\d+),(\d+),[^\)]*\)").expect("valid yrc word tag regex"));

    let yrc = yrc.trim_start_matches('\u{feff}');
    let yrc_offset_sec = parse_lrc_offset_sec_opt(yrc).unwrap_or(0.0);
    let trans_map = tlyric
        .map(|tr| parse_lrc_timestamp_map_with_default_offset(tr, yrc_offset_sec))
        .unwrap_or_default();
    let mut trans_used = vec![false; trans_map.len()];
    let mut trans_align = MonotonicTransCursor::default();
    let mut lines = Vec::new();

    for raw_line in yrc.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with('{') {
            continue;
        }
        let Some(cap) = LINE_HDR_RE.captures(trimmed) else {
            continue;
        };
        let Ok(line_start_ms) = cap[1].parse::<f64>() else {
            continue;
        };
        if !line_start_ms.is_finite() || line_start_ms < 0.0 {
            continue;
        }
        let line_dur_ms: f64 = cap[2]
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite() && *v >= 0.0)
            .unwrap_or(2500.0);
        let rest = &cap[3];

        let tag_caps: Vec<_> = WORD_TAG_RE.captures_iter(rest).collect();
        let mut syllables = Vec::with_capacity(tag_caps.len());
        for idx in 0..tag_caps.len() {
            let full_m = tag_caps[idx].get(0).unwrap();
            let Some(ws_ms) = tag_caps[idx][1]
                .parse::<f64>()
                .ok()
                .filter(|v| v.is_finite() && *v >= 0.0)
            else {
                continue;
            };
            let wd_ms: f64 = tag_caps[idx][2]
                .parse::<f64>()
                .ok()
                .filter(|v| v.is_finite() && *v >= 0.0)
                .unwrap_or(200.0);
            let txt_start = full_m.end();
            let txt_end = tag_caps
                .get(idx + 1)
                .map(|nc| nc.get(0).unwrap().start())
                .unwrap_or(rest.len());
            let w_txt = rest[txt_start..txt_end].to_string();
            if w_txt.is_empty() {
                continue;
            }
            let s0 = (ws_ms / 1000.0 - yrc_offset_sec).max(0.0);
            let s1 = ((ws_ms + wd_ms.max(30.0)) / 1000.0 - yrc_offset_sec).max(s0 + 0.03);
            if !s0.is_finite() || !s1.is_finite() {
                continue;
            }
            syllables.push(LyricSyllable {
                text: w_txt,
                start_sec: s0,
                end_sec: s1,
                utf16_start: 0,
                utf16_len: 0,
                is_sustained: false,
                is_explicit_emphasis: false,
            });
        }

        if syllables.is_empty() {
            continue;
        }
        let mut main_text = String::new();
        recompute_utf16_offsets(&mut main_text, &mut syllables);
        if main_text.trim().is_empty() {
            continue;
        }
        let start_sec = (line_start_ms / 1000.0 - yrc_offset_sec).max(0.0);
        let raw_end_sec = ((line_start_ms + line_dur_ms.max(150.0)) / 1000.0 - yrc_offset_sec)
            .max(start_sec + 0.15);
        if !start_sec.is_finite() || !raw_end_sec.is_finite() {
            continue;
        }
        let max_syl_end = syllables
            .iter()
            .map(|s| s.end_sec)
            .filter(|v| v.is_finite())
            .fold(start_sec, f64::max);
        let end_sec = raw_end_sec.max(max_syl_end);
        let translation = find_closest_translation_monotonic_with_cursor(
            &trans_map,
            &mut trans_used,
            &mut trans_align,
            start_sec,
            1.35,
        );
        let is_rtl = contains_rtl_chars(&main_text);
        let word_cjk_units = build_word_cjk_units_from_syllables(&syllables);
        let char_units = build_char_units_from_syllables(&syllables);

        lines.push(LyricLine {
            start_sec,
            end_sec,
            text: main_text,
            language: None,
            language_spans: Vec::new(),
            syllables,
            word_cjk_units,
            char_units,
            has_word_sync: true,
            bg_text: None,
            bg_syllables: Vec::new(),
            bg_word_cjk_units: Vec::new(),
            bg_char_units: Vec::new(),
            translation,
            translation_language: None,
            romaji: None,
            is_duet_secondary: false,
            is_rtl,
        });
    }

    if lines.is_empty() {
        return None;
    }

    lines.sort_by(|a, b| a.start_sec.total_cmp(&b.start_sec));

    Some(ParsedLyrics {
        source_name: "逐字同步歌词".to_string(),
        is_syllable_synced: true,
        lines,
        songwriters: Vec::new(),
        source_lang: None,
    })
}

/// Parses KuGou word-by-word KRC (`[lineStartMs,lineDurMs]<relStartMs,wordDurMs,0>字...`)
/// plus optional base64 `[language:...]` header carrying `type == 1` line translations and
/// `type == 0` syllable transliterations/romaji.
pub fn parse_krc_lyrics(krc: &str) -> Option<ParsedLyrics> {
    use base64::{engine::general_purpose, Engine as _};
    static LINE_HDR_RE: Lazy<Regex> =
        Lazy::new(|| Regex::new(r"^\[(\d+),(\d+)\](.*)$").expect("valid krc line regex"));
    static WORD_TAG_RE: Lazy<Regex> =
        Lazy::new(|| Regex::new(r"<(\d+),(\d+),[^>]*>").expect("valid krc word tag regex"));

    let krc = krc.trim_start_matches('\u{feff}');
    let krc_offset_sec = parse_lrc_offset_sec_opt(krc).unwrap_or(0.0);

    let mut translations: Vec<String> = Vec::new();
    let mut romajis: Vec<String> = Vec::new();
    for raw_line in krc.lines() {
        let t = raw_line.trim();
        if let Some(b64) = t.strip_prefix("[language:").and_then(|s| s.strip_suffix(']')) {
            if let Ok(bytes) = general_purpose::STANDARD.decode(b64.trim()) {
                if let Ok(v) = serde_json::from_slice::<Value>(&bytes) {
                    if let Some(arr) = v.get("content").and_then(Value::as_array) {
                        for entry in arr {
                            let ty = entry.get("type").and_then(Value::as_i64).unwrap_or(-1);
                            let Some(lc) = entry.get("lyricContent").and_then(Value::as_array) else {
                                continue;
                            };
                            let mapped: Vec<String> = lc
                                .iter()
                                .map(|row| {
                                    row.as_array()
                                        .map(|parts| {
                                            parts
                                                .iter()
                                                .filter_map(Value::as_str)
                                                .collect::<String>()
                                        })
                                        .unwrap_or_default()
                                })
                                .collect();
                            if ty == 1 && translations.is_empty() {
                                translations = mapped;
                            } else if ty == 0 && romajis.is_empty() {
                                romajis = mapped;
                            }
                        }
                    }
                }
            }
            break;
        }
    }

    let mut lines = Vec::new();
    let mut timed_idx = 0usize;
    for raw_line in krc.lines() {
        let trimmed = raw_line.trim();
        let Some(cap) = LINE_HDR_RE.captures(trimmed) else {
            continue;
        };
        let row_i = timed_idx;
        timed_idx += 1;

        let Ok(line_start_ms) = cap[1].parse::<f64>() else {
            continue;
        };
        if !line_start_ms.is_finite() || line_start_ms < 0.0 {
            continue;
        }
        let line_dur_ms: f64 = cap[2]
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite() && *v >= 0.0)
            .unwrap_or(2500.0);
        let rest = &cap[3];

        let tag_caps: Vec<_> = WORD_TAG_RE.captures_iter(rest).collect();
        let mut syllables = Vec::with_capacity(tag_caps.len());
        for idx in 0..tag_caps.len() {
            let full_m = tag_caps[idx].get(0).unwrap();
            let Some(rel_ms) = tag_caps[idx][1]
                .parse::<f64>()
                .ok()
                .filter(|v| v.is_finite() && *v >= 0.0)
            else {
                continue;
            };
            let wd_ms: f64 = tag_caps[idx][2]
                .parse::<f64>()
                .ok()
                .filter(|v| v.is_finite() && *v >= 0.0)
                .unwrap_or(200.0);
            let txt_start = full_m.end();
            let txt_end = tag_caps
                .get(idx + 1)
                .map(|nc| nc.get(0).unwrap().start())
                .unwrap_or(rest.len());
            let w_txt = rest[txt_start..txt_end].to_string();
            if w_txt.is_empty() {
                continue;
            }
            let abs_ms = line_start_ms + rel_ms;
            let s0 = (abs_ms / 1000.0 - krc_offset_sec).max(0.0);
            let s1 = ((abs_ms + wd_ms.max(30.0)) / 1000.0 - krc_offset_sec).max(s0 + 0.03);
            if !s0.is_finite() || !s1.is_finite() {
                continue;
            }
            syllables.push(LyricSyllable {
                text: w_txt,
                start_sec: s0,
                end_sec: s1,
                utf16_start: 0,
                utf16_len: 0,
                is_sustained: false,
                is_explicit_emphasis: false,
            });
        }
        if syllables.is_empty() {
            continue;
        }
        let mut main_text = String::new();
        recompute_utf16_offsets(&mut main_text, &mut syllables);
        if main_text.trim().is_empty() {
            continue;
        }
        let start_sec = (line_start_ms / 1000.0 - krc_offset_sec).max(0.0);
        let raw_end_sec = ((line_start_ms + line_dur_ms.max(150.0)) / 1000.0 - krc_offset_sec)
            .max(start_sec + 0.15);
        let max_syl_end = syllables
            .iter()
            .map(|s| s.end_sec)
            .filter(|v| v.is_finite())
            .fold(start_sec, f64::max);
        let end_sec = raw_end_sec.max(max_syl_end);
        let translation = translations
            .get(row_i)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty() && s != main_text.trim());
        let romaji = romajis
            .get(row_i)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty() && s != main_text.trim());
        let is_rtl = contains_rtl_chars(&main_text);
        let word_cjk_units = build_word_cjk_units_from_syllables(&syllables);
        let char_units = build_char_units_from_syllables(&syllables);

        lines.push(LyricLine {
            start_sec,
            end_sec,
            text: main_text,
            language: None,
            language_spans: Vec::new(),
            syllables,
            word_cjk_units,
            char_units,
            has_word_sync: true,
            bg_text: None,
            bg_syllables: Vec::new(),
            bg_word_cjk_units: Vec::new(),
            bg_char_units: Vec::new(),
            translation,
            translation_language: None,
            romaji,
            is_duet_secondary: false,
            is_rtl,
        });
    }

    if lines.is_empty() {
        return None;
    }
    lines.sort_by(|a, b| a.start_sec.total_cmp(&b.start_sec));
    Some(ParsedLyrics {
        source_name: "酷狗逐字 (KRC)".to_string(),
        is_syllable_synced: true,
        lines,
        songwriters: Vec::new(),
        source_lang: None,
    })
}

fn parse_lrc_timestamp_map_with_clears_and_offset(
    lrc: &str,
    default_offset_sec: f64,
) -> (Vec<(f64, String)>, Vec<f64>, f64) {
    static TAG_RE: Lazy<Regex> =
        Lazy::new(|| Regex::new(r"\[(\d{1,4}:\d{1,2}(?:[\.:]\d{1,3})?)\]").expect("lrc tag re"));

    let lrc = lrc.trim_start_matches('\u{feff}');
    let offset_sec = parse_lrc_offset_sec_opt(lrc).unwrap_or(default_offset_sec);
    let mut out = Vec::new();
    let mut clears = Vec::new();
    for raw in lrc.lines() {
        let mut times = Vec::new();
        let mut last_end = 0usize;
        for cap in TAG_RE.captures_iter(raw) {
            let m = cap.get(0).unwrap();
            last_end = m.end();
            let fixed = if cap[1].matches(':').count() == 2 {
                let p: Vec<&str> = cap[1].split(':').collect();
                format!("{}:{}.{}", p[0], p[1], p[2])
            } else {
                cap[1].to_string()
            };
            if let Some(t) = parse_timestamp_str(&fixed) {
                times.push((t - offset_sec).max(0.0));
            }
        }
        if times.is_empty() {
            continue;
        }
        let body = raw[last_end..].trim();
        if body.is_empty() {
            clears.extend(times);
            continue;
        }
        if body == "//" {
            continue;
        }
        for t in times {
            out.push((t, body.to_string()));
        }
    }
    out.sort_by(|a, b| a.0.total_cmp(&b.0));
    clears.sort_by(|a, b| a.total_cmp(b));
    (out, clears, offset_sec)
}

fn parse_lrc_timestamp_map_with_default_offset(
    lrc: &str,
    default_offset_sec: f64,
) -> Vec<(f64, String)> {
    parse_lrc_timestamp_map_with_clears_and_offset(lrc, default_offset_sec).0
}

#[derive(Clone, Copy, Debug)]
struct MonotonicTransCursor {
    cursor: usize,
    prev_target: f64,
}

impl Default for MonotonicTransCursor {
    fn default() -> Self {
        Self {
            cursor: 0,
            prev_target: f64::NEG_INFINITY,
        }
    }
}

/// O(L + T) amortized two-pointer monotonic translation alignment on sorted `trans` timestamps.
/// Falls back cleanly to O(log T) `partition_point` if a malformed file ever emits an out-of-order line.
fn find_closest_translation_monotonic_with_cursor(
    trans: &[(f64, String)],
    used: &mut [bool],
    state: &mut MonotonicTransCursor,
    target_sec: f64,
    max_diff_sec: f64,
) -> Option<String> {
    if trans.is_empty() {
        return None;
    }
    let min_t = target_sec - max_diff_sec;
    let max_t = target_sec + max_diff_sec;

    if target_sec < state.prev_target {
        state.cursor = trans.partition_point(|(t, _)| *t < min_t);
    } else {
        while state.cursor < trans.len()
            && (used.get(state.cursor).copied().unwrap_or(false) || trans[state.cursor].0 < min_t)
        {
            state.cursor += 1;
        }
    }
    state.prev_target = target_sec;

    let mut best: Option<(f64, usize)> = None;
    let mut idx = state.cursor;
    while idx < trans.len() {
        let t = trans[idx].0;
        if t > max_t {
            break;
        }
        if !used.get(idx).copied().unwrap_or(false) {
            let diff = (t - target_sec).abs();
            if diff <= max_diff_sec && best.is_none_or(|(bd, _)| diff < bd) {
                best = Some((diff, idx));
            }
        }
        idx += 1;
    }

    if let Some((_, best_idx)) = best {
        if let Some(u) = used.get_mut(best_idx) {
            *u = true;
        }
        while state.cursor < trans.len() && used.get(state.cursor).copied().unwrap_or(false) {
            state.cursor += 1;
        }
        return Some(trans[best_idx].1.clone());
    }
    None
}

/// Parses standard or enhanced LRC (`[mm:ss.xx]` + optional `<mm:ss.xx>` word tags) + optional `tlyric`.
/// Plain line-synced LRC sets `has_word_sync = false` (zero fake slow-motion karaoke!) and caps
/// `end_sec = next_start.min(start_sec + 4.0)` (`0x229cb4`) so >= 7.0s interludes trigger cleanly.
pub fn parse_lrc_lyrics(lrc: &str, tlyric: Option<&str>, source_label: &str) -> Option<ParsedLyrics> {
    let (raw_pairs, clear_times, lrc_offset_sec) =
        parse_lrc_timestamp_map_with_clears_and_offset(lrc, 0.0);
    if raw_pairs.is_empty() {
        return None;
    }
    let ext_trans = tlyric
        .map(|tr| parse_lrc_timestamp_map_with_default_offset(tr, lrc_offset_sec))
        .unwrap_or_default();
    let mut ext_used = vec![false; ext_trans.len()];
    let mut ext_align = MonotonicTransCursor::default();

    // Merge consecutive lines with identical timestamps as `(primary, translation)`
    let mut merged: Vec<(f64, String, Option<String>)> = Vec::with_capacity(raw_pairs.len());
    for (t, txt) in raw_pairs {
        if let Some(last) = merged.last_mut() {
            if (last.0 - t).abs() < 0.02 && last.2.is_none() {
                last.2 = Some(txt);
                continue;
            }
        }
        let tr = find_closest_translation_monotonic_with_cursor(
            &ext_trans,
            &mut ext_used,
            &mut ext_align,
            t,
            1.35,
        );
        merged.push((t, txt, tr));
    }

    static INLINE_TAG_RE: Lazy<Regex> = Lazy::new(|| {
        Regex::new(r"<(\d{1,4}:\d{1,2}(?:[\.:]\d{1,3})?)>").expect("inline word lrc tag re")
    });

    let mut any_word = false;
    let mut lines = Vec::with_capacity(merged.len());
    for i in 0..merged.len() {
        let (start_sec, ref raw_txt, ref tr) = merged[i];
        let next_line_start = if i + 1 < merged.len() {
            merged[i + 1].0
        } else {
            start_sec + 4.0
        };
        let clear_idx = clear_times.partition_point(|&ct| ct <= start_sec + 0.02);
        let clear_bound = clear_times
            .get(clear_idx)
            .copied()
            .filter(|&ct| ct < next_line_start);
        let next_start = clear_bound.unwrap_or(next_line_start);
        let min_dur = if clear_bound.is_some() { 0.10 } else { 0.25 };
        let mut end_sec = next_start.min(start_sec + 4.0).max(start_sec + min_dur);

        let mut syllables = Vec::new();
        let mut main_text = String::new();
        let mut has_word = false;

        let tag_caps: Vec<_> = INLINE_TAG_RE.captures_iter(raw_txt).collect();
        if !tag_caps.is_empty() {
            let parse_inline_t = |raw_tag: &str| -> Option<f64> {
                let fixed = if raw_tag.matches(':').count() == 2 {
                    let p: Vec<&str> = raw_tag.split(':').collect();
                    format!("{}:{}.{}", p[0], p[1], p[2])
                } else {
                    raw_tag.to_string()
                };
                parse_timestamp_str(&fixed).map(|t| (t - lrc_offset_sec).max(0.0))
            };

            let first_m = tag_caps[0].get(0).unwrap();
            if first_m.start() > 0 {
                let lead_txt = &raw_txt[..first_m.start()];
                if !lead_txt.is_empty() {
                    let first_t = parse_inline_t(&tag_caps[0][1]).unwrap_or(start_sec + 0.25);
                    syllables.push(LyricSyllable {
                        text: lead_txt.to_string(),
                        start_sec,
                        end_sec: first_t.max(start_sec + 0.04),
                        utf16_start: 0,
                        utf16_len: 0,
                        is_sustained: false,
                        is_explicit_emphasis: false,
                    });
                }
            }

            for w_idx in 0..tag_caps.len() {
                let m_cur = tag_caps[w_idx].get(0).unwrap();
                let Some(ws) = parse_inline_t(&tag_caps[w_idx][1]) else {
                    continue;
                };
                let txt_end = tag_caps
                    .get(w_idx + 1)
                    .map(|nc| nc.get(0).unwrap().start())
                    .unwrap_or(raw_txt.len());
                let seg_txt = &raw_txt[m_cur.end()..txt_end];
                if seg_txt.is_empty() {
                    // Trailing `<mm:ss.xx>` end-marker bounds the line's final word cleanly!
                    end_sec = ws.max(start_sec + 0.20);
                    continue;
                }
                let we = if w_idx + 1 < tag_caps.len() {
                    parse_inline_t(&tag_caps[w_idx + 1][1]).unwrap_or(ws + 0.3)
                } else {
                    next_start.min(ws + 3.5).max(ws + 0.25)
                };
                syllables.push(LyricSyllable {
                    text: seg_txt.to_string(),
                    start_sec: ws,
                    end_sec: we.max(ws + 0.04),
                    utf16_start: 0,
                    utf16_len: 0,
                    is_sustained: false,
                    is_explicit_emphasis: false,
                });
            }

            if !syllables.is_empty() {
                recompute_utf16_offsets_ex(&mut main_text, &mut syllables, false);
                if !main_text.trim().is_empty() {
                    has_word = true;
                    any_word = true;
                    if let Some(last_s) = syllables.last() {
                        end_sec = end_sec
                            .max(last_s.end_sec)
                            .min(next_start.max(start_sec + min_dur));
                    }
                } else {
                    syllables.clear();
                    main_text.clear();
                }
            }
        }

        if !has_word {
            main_text = if tag_caps.is_empty() {
                raw_txt.trim().to_string()
            } else {
                INLINE_TAG_RE.replace_all(raw_txt, "").trim().to_string()
            };
        }

        if main_text.trim().is_empty() {
            continue;
        }
        let is_rtl = contains_rtl_chars(&main_text);
        let (word_cjk_units, char_units) = if has_word {
            (
                build_word_cjk_units_from_syllables(&syllables),
                build_char_units_from_syllables(&syllables),
            )
        } else {
            (Vec::new(), Vec::new())
        };
        lines.push(LyricLine {
            start_sec,
            end_sec,
            text: main_text,
            language: None,
            language_spans: Vec::new(),
            syllables,
            word_cjk_units,
            char_units,
            has_word_sync: has_word,
            bg_text: None,
            bg_syllables: Vec::new(),
            bg_word_cjk_units: Vec::new(),
            bg_char_units: Vec::new(),
            translation: tr.clone(),
            translation_language: None,
            romaji: None,
            is_duet_secondary: false,
            is_rtl,
        });
    }

    if lines.is_empty() {
        return None;
    }

    Some(ParsedLyrics {
        source_name: source_label.to_string(),
        is_syllable_synced: any_word,
        lines,
        songwriters: Vec::new(),
        source_lang: None,
    })
}

/// Auto-detects `.ttml`, `.yrc`, or `.lrc` from a local file string
pub fn parse_any_lyrics_file(content: &str) -> Option<ParsedLyrics> {
    static YRC_LINE_RE: Lazy<Regex> =
        Lazy::new(|| Regex::new(r"^\[\d+,\d+\]\(\d+,\d+,").expect("yrc sniff re"));

    let trimmed = content.trim_start_matches('\u{feff}').trim();
    if trimmed.contains("<tt") && trimmed.contains("<p") {
        if let Some(parsed) = parse_ttml_lyrics(trimmed, "本地 TTML 逐词歌词") {
            return Some(parsed);
        }
    }
    if trimmed.lines().any(|l| YRC_LINE_RE.is_match(l.trim())) {
        if let Some(mut parsed) = parse_yrc_lyrics(trimmed, None) {
            parsed.source_name = "本地 YRC 逐字歌词".to_string();
            return Some(parsed);
        }
    }
    parse_lrc_lyrics(trimmed, None, "本地 LRC 歌词")
}

const LOCAL_TRACK_PATHS_MAX: usize = 8192;

#[derive(Default)]
struct BoundedLocalTrackPaths {
    map: HashMap<String, std::path::PathBuf>,
    order: std::collections::VecDeque<String>,
}

impl BoundedLocalTrackPaths {
    fn insert_bounded(&mut self, id: &str, path: std::path::PathBuf, max_entries: usize) {
        if max_entries == 0 {
            self.map.clear();
            self.order.clear();
            return;
        }
        if self.map.contains_key(id) {
            self.map.insert(id.to_string(), path);
            return;
        }
        while self.map.len() >= max_entries {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            self.map.remove(&oldest);
        }
        self.map.insert(id.to_string(), path);
        self.order.push_back(id.to_string());
    }
}

static LOCAL_TRACK_PATHS: Lazy<std::sync::RwLock<BoundedLocalTrackPaths>> =
    Lazy::new(|| std::sync::RwLock::new(BoundedLocalTrackPaths::default()));

/// Registers the backing filesystem path for a local/SMB track ID (e.g. `local:<hash>`)
/// so `fetch_lyrics_with_pref_ex` can discover sibling `.ttml`/`.yrc`/`.lrc` sidecar files
/// with bounded memory across rescans.
pub fn register_local_track_path(track_id: &str, path: std::path::PathBuf) {
    let id = track_id.trim();
    if id.is_empty() {
        return;
    }
    if let Ok(mut cache) = LOCAL_TRACK_PATHS.write() {
        cache.insert_bounded(id, path, LOCAL_TRACK_PATHS_MAX);
    }
}

/// Removes a single stale track ID from `LOCAL_TRACK_PATHS`.
pub fn remove_local_track_path(track_id: &str) {
    let id = track_id.trim();
    if id.is_empty() {
        return;
    }
    if let Ok(mut cache) = LOCAL_TRACK_PATHS.write() {
        if cache.map.remove(id).is_some() {
            cache.order.retain(|k| k != id);
        }
    }
}

/// Replaces `LOCAL_TRACK_PATHS` with the authoritative set of valid local track paths after a rescan
/// so deleted or renamed files never leave orphan path mappings behind.
pub fn sync_local_track_paths(valid_paths: &HashMap<String, std::path::PathBuf>) {
    if let Ok(mut cache) = LOCAL_TRACK_PATHS.write() {
        cache.map.clear();
        cache.order.clear();
        for (id, path) in valid_paths {
            let trimmed = id.trim();
            if !trimmed.is_empty() {
                cache.insert_bounded(trimmed, path.clone(), LOCAL_TRACK_PATHS_MAX);
            }
        }
    }
}

fn lookup_local_track_path(track_id: &str) -> Option<std::path::PathBuf> {
    let id = track_id.trim();
    if id.is_empty() {
        return None;
    }
    if let Ok(cache) = LOCAL_TRACK_PATHS.read() {
        if let Some(path) = cache.map.get(id) {
            return Some(path.clone());
        }
    }
    crate::local_media::find_local_track_path(id)
}

#[cfg(target_os = "windows")]
fn decode_gbk_win32(bytes: &[u8]) -> Option<String> {
    use windows::Win32::Globalization::{
        MultiByteToWideChar, MB_ERR_INVALID_CHARS, MULTI_BYTE_TO_WIDE_CHAR_FLAGS,
    };
    if bytes.is_empty() || bytes.len() > (i32::MAX as usize) / 2 {
        return None;
    }
    for &(cp, flags) in &[
        (936u32, MB_ERR_INVALID_CHARS),
        (54936u32, MB_ERR_INVALID_CHARS),
        (936u32, MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0)),
    ] {
        let needed = unsafe { MultiByteToWideChar(cp, flags, bytes, None) };
        if needed > 0 {
            let mut wide = vec![0u16; needed as usize];
            let written = unsafe { MultiByteToWideChar(cp, flags, bytes, Some(&mut wide)) };
            if written > 0 {
                wide.truncate(written as usize);
                return Some(String::from_utf16_lossy(&wide));
            }
        }
    }
    None
}

/// Decodes raw sidecar or lyrics-library bytes:
/// 1. UTF-16LE / UTF-16BE BOM fast paths,
/// 2. Strict UTF-8 fast path (stripping optional UTF-8 BOM),
/// 3. Win32 `MultiByteToWideChar(936 / 54936)` GBK/GB18030 decoding for legacy Chinese `.lrc` files,
/// 4. `String::from_utf8_lossy` fallback.
pub fn decode_sidecar_lyrics_bytes(bytes: &[u8]) -> String {
    if bytes.len() >= 2 && bytes[0] == 0xFF && bytes[1] == 0xFE {
        let units: Vec<u16> = bytes[2..]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        return String::from_utf16_lossy(&units);
    }
    if bytes.len() >= 2 && bytes[0] == 0xFE && bytes[1] == 0xFF {
        let units: Vec<u16> = bytes[2..]
            .chunks_exact(2)
            .map(|c| u16::from_be_bytes([c[0], c[1]]))
            .collect();
        return String::from_utf16_lossy(&units);
    }
    let body = if bytes.len() >= 3 && bytes[0] == 0xEF && bytes[1] == 0xBB && bytes[2] == 0xBF {
        &bytes[3..]
    } else {
        bytes
    };
    if let Ok(utf8) = std::str::from_utf8(body) {
        return utf8.to_string();
    }
    #[cfg(target_os = "windows")]
    if let Some(gbk) = decode_gbk_win32(body) {
        return gbk;
    }
    String::from_utf8_lossy(body).into_owned()
}

/// Checks for sidecar `.ttml` / `.yrc` / `.lrc` lyric files sitting next to `audio_path`
/// (e.g. `song.flac` -> `song.ttml` or `song.lrc`), preferring word-synced formats first.
/// Falls back to normalized sibling matching inside the same directory (e.g. `01. 晴天.flac`
/// matching `晴天.lrc` or `周杰伦-晴天.lrc`) while never scanning outside the parent folder.
pub fn parse_sidecar_lyrics_for_audio_path(audio_path: &std::path::Path) -> Option<ParsedLyrics> {
    parse_sidecar_lyrics_for_audio_path_ex(audio_path, "", "")
}

pub fn parse_sidecar_lyrics_for_audio_path_ex(
    audio_path: &std::path::Path,
    title: &str,
    artist: &str,
) -> Option<ParsedLyrics> {
    const SIDECAR_EXTS: &[&str] = &["ttml", "yrc", "lrc"];
    for ext in SIDECAR_EXTS {
        let candidate = audio_path.with_extension(ext);
        let Ok(bytes) = std::fs::read(&candidate) else {
            continue;
        };
        if bytes.is_empty() {
            continue;
        }
        let text = decode_sidecar_lyrics_bytes(&bytes);
        if let Some(parsed) = parse_any_lyrics_file(&text) {
            if !parsed.lines.is_empty() {
                return Some(parsed);
            }
        }
    }

    // Sibling normalized fallback within the exact parent folder (bounded to 1024 entries)
    let parent = audio_path.parent()?;
    let read_dir = std::fs::read_dir(parent).ok()?;
    let mut sibling_index = LyricsLibraryIndex::default();
    let mut scanned = 0usize;
    for entry in read_dir.flatten() {
        scanned += 1;
        if scanned > 1024 {
            break;
        }
        let path = entry.path();
        if LyricFormatRank::from_path(&path).is_none() {
            continue;
        }
        if path.is_file() {
            sibling_index.insert_file(path);
        }
    }
    if sibling_index.total_files == 0 {
        return None;
    }
    let matched_path = sibling_index.lookup_best_path(Some(audio_path), title, artist)?;
    let bytes = std::fs::read(&matched_path).ok()?;
    if bytes.is_empty() {
        return None;
    }
    let text = decode_sidecar_lyrics_bytes(&bytes);
    let parsed = parse_any_lyrics_file(&text)?;
    (!parsed.lines.is_empty()).then_some(parsed)
}

/// Converts unsynced plain-text embedded lyrics (e.g. ID3v2 `USLT` or Vorbis `LYRICS` without
/// `[mm:ss]` timestamps) into a cleanly scrollable fallback `ParsedLyrics` with evenly spaced
/// synthetic timestamps (`< 6.5s` per line so fake interlude dots never trigger).
/// Intended ONLY as a lowest-priority fallback after all synced local & online sources miss.
pub fn parse_unsynced_plain_lyrics(
    raw: &str,
    duration_sec: f64,
    source_label: &str,
) -> Option<ParsedLyrics> {
    let trimmed = raw.trim_start_matches('\u{feff}').trim();
    if trimmed.is_empty() {
        return None;
    }
    // Reject markup / JSON / binary payloads
    if trimmed.starts_with("<?xml")
        || trimmed.starts_with("<tt")
        || trimmed.starts_with("<html")
        || trimmed.starts_with('{')
    {
        return None;
    }
    static LRC_META_RE: Lazy<Regex> = Lazy::new(|| {
        Regex::new(r"(?i)^\[(ti|ar|al|by|offset|re|ve|length|id):.*\]$").expect("lrc meta re")
    });

    let mut clean_lines: Vec<String> = Vec::new();
    for raw_line in trimmed.lines() {
        let s = raw_line.trim();
        if s.is_empty() || LRC_META_RE.is_match(s) {
            continue;
        }
        if s.chars().any(|c| c.is_control() && c != '\t') {
            continue;
        }
        clean_lines.push(s.to_string());
        if clean_lines.len() >= 400 {
            break;
        }
    }
    if clean_lines.len() < 2 {
        return None;
    }

    let n = clean_lines.len();
    let total_span = if duration_sec > 20.0 {
        (duration_sec - 2.5).max(8.0)
    } else {
        (n as f64) * 3.5
    };
    let step = (total_span / (n as f64)).clamp(2.2, 6.2);
    let mut lines = Vec::with_capacity(n);
    for (idx, text) in clean_lines.into_iter().enumerate() {
        let start_sec = 0.5 + (idx as f64) * step;
        let end_sec = start_sec + step;
        let is_rtl = text.chars().any(|c| {
            let u = c as u32;
            (0x0590..=0x08FF).contains(&u) || (0xFB1D..=0xFEFC).contains(&u)
        });
        lines.push(LyricLine {
            start_sec,
            end_sec,
            text,
            language: None,
            language_spans: Vec::new(),
            syllables: Vec::new(),
            word_cjk_units: Vec::new(),
            char_units: Vec::new(),
            has_word_sync: false,
            bg_text: None,
            bg_syllables: Vec::new(),
            bg_word_cjk_units: Vec::new(),
            bg_char_units: Vec::new(),
            translation: None,
            translation_language: None,
            romaji: None,
            is_duet_secondary: false,
            is_rtl,
        });
    }
    let parsed = ParsedLyrics {
        source_name: source_label.to_string(),
        is_syllable_synced: false,
        lines,
        songwriters: Vec::new(),
        source_lang: None,
    };
    if is_effectively_instrumental_or_empty(Some(&parsed)) {
        return None;
    }
    Some(parsed)
}

// ============================================================================
// Automatic Local Lyrics Library Index (`LYRICS_LIBRARY_INDEX`)
// ============================================================================

const MAX_LYRICS_LIBRARY_FILES: usize = 50_000;
const MAX_LYRICS_LIBRARY_DEPTH: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum LyricFormatRank {
    Lrc = 1,
    Yrc = 2,
    Ttml = 3,
}

impl LyricFormatRank {
    fn from_path(path: &std::path::Path) -> Option<Self> {
        let ext = path
            .extension()
            .and_then(|s| s.to_str())
            .map(|s| s.to_ascii_lowercase())?;
        match ext.as_str() {
            "ttml" => Some(Self::Ttml),
            "yrc" => Some(Self::Yrc),
            "lrc" => Some(Self::Lrc),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
struct IndexedLyricEntry {
    path: std::path::PathBuf,
    rank: LyricFormatRank,
}

#[derive(Default)]
struct LyricsLibraryIndex {
    /// Normalized file stem (and track-number-stripped stem) -> best lyric file
    by_stem: HashMap<String, IndexedLyricEntry>,
    /// Normalized `artist\0title` -> best lyric file
    by_artist_title: HashMap<String, IndexedLyricEntry>,
    /// Normalized `title\0artist` -> best lyric file
    by_title_artist: HashMap<String, IndexedLyricEntry>,
    /// Normalized bare title (files without `Artist - Title` separator) -> best lyric file
    by_bare_title: HashMap<String, IndexedLyricEntry>,
    /// Normalized title from any file (fallback ONLY when query artist is empty)
    by_title_any: HashMap<String, IndexedLyricEntry>,
    total_files: usize,
}

static LYRICS_LIBRARY_INDEX: Lazy<std::sync::RwLock<LyricsLibraryIndex>> =
    Lazy::new(|| std::sync::RwLock::new(LyricsLibraryIndex::default()));

fn normalize_lyrics_index_key(raw: &str) -> String {
    let trimmed = raw.trim();
    let simp_owned;
    let src: &str = if trimmed.bytes().any(|b| b >= 0x80) {
        simp_owned = trad_to_simp(trimmed);
        &simp_owned
    } else {
        trimmed
    };
    let mut out = String::with_capacity(src.len());
    let mut prev_ws = true;
    for ch in src.to_lowercase().chars() {
        let mapped = match ch {
            '–' | '—' | '－' => '-',
            '\u{3000}' | '\t' | '\r' | '\n' => ' ',
            '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | '_' => ' ',
            other => other,
        };
        if mapped.is_whitespace() {
            if !prev_ws {
                out.push(' ');
                prev_ws = true;
            }
        } else {
            out.push(mapped);
            prev_ws = false;
        }
    }
    out.trim().to_string()
}

fn make_lyrics_pair_key(a: &str, b: &str) -> Option<String> {
    let na = normalize_lyrics_index_key(a);
    let nb = normalize_lyrics_index_key(b);
    if na.is_empty() || nb.is_empty() {
        return None;
    }
    Some(format!("{na}\0{nb}"))
}

fn strip_leading_track_num_from_stem(stem: &str) -> &str {
    crate::local_media::strip_leading_track_number(stem).1
}

fn split_lyrics_stem_pair(stem: &str) -> Option<(&str, &str)> {
    for sep in [" - ", " – ", " — ", " － "] {
        if let Some((l, r)) = stem.split_once(sep) {
            let lt = l.trim();
            let rt = r.trim();
            if !lt.is_empty() && !rt.is_empty() {
                return Some((lt, rt));
            }
        }
    }
    // Compact `Artist-Title` (only when a single `-` separates parts with CJK so ASCII compounds
    // like `Anti-Hero`, `Hi-Res`, `Lo-Fi`, `2024-01` are never falsely split)
    if stem.matches('-').count() == 1 {
        if let Some((l, r)) = stem.split_once('-') {
            let lt = l.trim();
            let rt = r.trim();
            let has_cjk = lt.chars().any(is_cjk_char) || rt.chars().any(is_cjk_char);
            let digits_only = lt.chars().all(|c| c.is_ascii_digit())
                || rt.chars().all(|c| c.is_ascii_digit());
            if has_cjk && !digits_only && !lt.is_empty() && !rt.is_empty() {
                return Some((lt, rt));
            }
        }
    }
    // Compact `Artist_Title` (when CJK is present and left isn't a bare track number)
    if stem.matches('_').count() == 1 {
        if let Some((l, r)) = stem.split_once('_') {
            let lt = l.trim();
            let rt = r.trim();
            let has_cjk = lt.chars().any(is_cjk_char) || rt.chars().any(is_cjk_char);
            let digits_only = lt.chars().all(|c| c.is_ascii_digit())
                || rt.chars().all(|c| c.is_ascii_digit());
            if has_cjk && !digits_only && !lt.is_empty() && !rt.is_empty() {
                return Some((lt, rt));
            }
        }
    }
    None
}

impl LyricsLibraryIndex {
    fn upsert(map: &mut HashMap<String, IndexedLyricEntry>, key: String, entry: &IndexedLyricEntry) {
        if key.is_empty() {
            return;
        }
        match map.get(&key) {
            Some(existing) if existing.rank >= entry.rank => {}
            _ => {
                map.insert(key, entry.clone());
            }
        }
    }

    fn insert_file(&mut self, path: std::path::PathBuf) -> bool {
        let Some(rank) = LyricFormatRank::from_path(&path) else {
            return false;
        };
        let Some(stem_owned) = path
            .file_stem()
            .and_then(|s| s.to_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
        else {
            return false;
        };
        let entry = IndexedLyricEntry { path, rank };

        let raw_stem_key = normalize_lyrics_index_key(&stem_owned);
        Self::upsert(&mut self.by_stem, raw_stem_key, &entry);

        let stripped = strip_leading_track_num_from_stem(&stem_owned);
        let stripped_key = normalize_lyrics_index_key(stripped);
        Self::upsert(&mut self.by_stem, stripped_key.clone(), &entry);

        if let Some((left, right)) = split_lyrics_stem_pair(stripped) {
            if let Some(pk) = make_lyrics_pair_key(left, right) {
                Self::upsert(&mut self.by_artist_title, pk.clone(), &entry);
                Self::upsert(&mut self.by_title_artist, pk, &entry);
            }
            let r_key = normalize_lyrics_index_key(right);
            let l_key = normalize_lyrics_index_key(left);
            Self::upsert(&mut self.by_title_any, r_key, &entry);
            Self::upsert(&mut self.by_title_any, l_key, &entry);
        } else {
            Self::upsert(&mut self.by_bare_title, stripped_key.clone(), &entry);
            Self::upsert(&mut self.by_title_any, stripped_key, &entry);
        }

        self.total_files += 1;
        true
    }

    fn lookup_best_path(
        &self,
        audio_path: Option<&std::path::Path>,
        title: &str,
        artist: &str,
    ) -> Option<std::path::PathBuf> {
        if self.total_files == 0 {
            return None;
        }

        // 1. Exact audio filename stem (and track-number-stripped / noise-cleaned stem)
        if let Some(stem) = audio_path
            .and_then(|p| p.file_stem())
            .and_then(|s| s.to_str())
        {
            let raw_k = normalize_lyrics_index_key(stem);
            if let Some(hit) = self.by_stem.get(&raw_k) {
                return Some(hit.path.clone());
            }
            let stripped = strip_leading_track_num_from_stem(stem);
            let stripped_k = normalize_lyrics_index_key(stripped);
            if let Some(hit) = self.by_stem.get(&stripped_k) {
                return Some(hit.path.clone());
            }
            let cleaned_stem = crate::local_media::clean_local_query_text(stripped);
            if !cleaned_stem.is_empty() {
                let clean_k = normalize_lyrics_index_key(&cleaned_stem);
                if let Some(hit) = self.by_stem.get(&clean_k) {
                    return Some(hit.path.clone());
                }
            }
        }

        let title_trimmed = title.trim();
        let artist_trimmed = if crate::local_media::is_unknown_artist_name(artist) {
            ""
        } else {
            artist.trim()
        };
        let title_clean = strip_non_edition_brackets(title_trimmed);
        let title_query_clean = crate::local_media::clean_local_query_text(title_trimmed);
        let mut title_variants: Vec<&str> = Vec::with_capacity(3);
        if !title_trimmed.is_empty() {
            title_variants.push(title_trimmed);
        }
        if !title_clean.is_empty()
            && !title_variants
                .iter()
                .any(|v| v.eq_ignore_ascii_case(title_clean.as_str()))
        {
            title_variants.push(title_clean.as_str());
        }
        if !title_query_clean.is_empty()
            && !title_variants
                .iter()
                .any(|v| v.eq_ignore_ascii_case(title_query_clean.as_str()))
        {
            title_variants.push(title_query_clean.as_str());
        }

        // 2. `<artist> - <title>`
        if !artist_trimmed.is_empty() {
            for tv in &title_variants {
                if let Some(pk) = make_lyrics_pair_key(artist_trimmed, tv) {
                    if let Some(hit) = self.by_artist_title.get(&pk) {
                        return Some(hit.path.clone());
                    }
                }
                let stem_at = normalize_lyrics_index_key(&format!("{artist_trimmed} - {tv}"));
                if let Some(hit) = self.by_stem.get(&stem_at) {
                    return Some(hit.path.clone());
                }
            }

            // 3. `<title> - <artist>`
            for tv in &title_variants {
                if let Some(pk) = make_lyrics_pair_key(tv, artist_trimmed) {
                    if let Some(hit) = self.by_title_artist.get(&pk) {
                        return Some(hit.path.clone());
                    }
                }
                let stem_ta = normalize_lyrics_index_key(&format!("{tv} - {artist_trimmed}"));
                if let Some(hit) = self.by_stem.get(&stem_ta) {
                    return Some(hit.path.clone());
                }
            }
        }

        // 4. `<title>` (prefer bare-title files when artist is known so another artist's song never collides)
        for tv in &title_variants {
            let tk = normalize_lyrics_index_key(tv);
            if let Some(hit) = self.by_bare_title.get(&tk) {
                return Some(hit.path.clone());
            }
            if artist_trimmed.is_empty() {
                if let Some(hit) = self.by_title_any.get(&tk) {
                    return Some(hit.path.clone());
                }
            }
        }

        None
    }
}

fn should_skip_lyrics_dir_name(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    low.starts_with('.')
        || low == "$recycle.bin"
        || low == "system volume information"
        || low == "@eadir"
        || low == "#recycle"
        || low == "#snapshot"
        || low == "node_modules"
}

fn normalize_lyrics_dir_key(path: &std::path::Path) -> String {
    let raw = path.to_string_lossy().replace('/', "\\");
    let mut trimmed = raw.trim().to_string();
    while trimmed.len() > 3 && trimmed.ends_with('\\') {
        trimmed.pop();
    }
    trimmed.to_ascii_lowercase()
}

/// Scans default `%LOCALAPPDATA%\AMLight\lyrics`, discovered `Lyrics/` / `LRC/` / `歌词/` subfolders
/// inside enabled `LocalFolder` sources, and all `extra_dirs` into the global `LYRICS_LIBRARY_INDEX`.
/// Preferring `.ttml > .yrc > .lrc`, bounded to `50,000` files. Returns total indexed lyric files.
pub fn refresh_lyrics_library_index(
    local_sources: &[crate::backends::LocalNasSource],
    extra_dirs: &[String],
) -> usize {
    let mut roots: Vec<std::path::PathBuf> = Vec::new();
    let mut seen_roots: std::collections::HashSet<String> = std::collections::HashSet::new();

    let mut push_root = |p: std::path::PathBuf| {
        if !p.is_dir() {
            return;
        }
        let k = normalize_lyrics_dir_key(&p);
        if !k.is_empty() && seen_roots.insert(k) {
            roots.push(p);
        }
    };

    if let Some(def_dir) = crate::local_media::default_lyrics_library_dir() {
        push_root(def_dir);
    }
    for sub in crate::local_media::discover_lyrics_subfolders(local_sources) {
        push_root(sub);
    }
    for raw in extra_dirs {
        let trimmed = raw.trim().trim_matches('"').trim();
        if !trimmed.is_empty() {
            push_root(std::path::PathBuf::from(trimmed));
        }
    }

    let mut new_index = LyricsLibraryIndex::default();
    for root in roots {
        let mut stack: Vec<(std::path::PathBuf, usize)> = vec![(root, 0)];
        while let Some((dir, depth)) = stack.pop() {
            if new_index.total_files >= MAX_LYRICS_LIBRARY_FILES {
                break;
            }
            let Ok(rd) = std::fs::read_dir(&dir) else {
                continue;
            };
            let mut entries: Vec<std::path::PathBuf> = rd.flatten().map(|e| e.path()).collect();
            entries.sort();

            for path in entries {
                if new_index.total_files >= MAX_LYRICS_LIBRARY_FILES {
                    break;
                }
                let Ok(meta) = std::fs::metadata(&path) else {
                    continue;
                };
                if meta.is_dir() {
                    if depth < MAX_LYRICS_LIBRARY_DEPTH {
                        let skip = path
                            .file_name()
                            .and_then(|s| s.to_str())
                            .is_some_and(should_skip_lyrics_dir_name);
                        if !skip {
                            stack.push((path, depth + 1));
                        }
                    }
                } else if meta.is_file() && LyricFormatRank::from_path(&path).is_some() {
                    new_index.insert_file(path);
                }
            }
        }
    }

    let count = new_index.total_files;
    if let Ok(mut guard) = LYRICS_LIBRARY_INDEX.write() {
        *guard = new_index;
    }
    count
}

/// Looks up the best matching lyric file path in `LYRICS_LIBRARY_INDEX`
/// (`<stem>` -> `<artist> - <title>` -> `<title> - <artist>` -> `<title>`, preferring `.ttml > .yrc > .lrc`).
pub fn lookup_lyrics_path_in_library(
    audio_path: Option<&std::path::Path>,
    title: &str,
    artist: &str,
) -> Option<std::path::PathBuf> {
    LYRICS_LIBRARY_INDEX
        .read()
        .ok()
        .and_then(|idx| idx.lookup_best_path(audio_path, title, artist))
}

/// Looks up and parses the best matching lyric file from `LYRICS_LIBRARY_INDEX`.
pub fn lookup_lyrics_in_library(
    audio_path: Option<&std::path::Path>,
    title: &str,
    artist: &str,
) -> Option<ParsedLyrics> {
    let path = lookup_lyrics_path_in_library(audio_path, title, artist)?;
    let bytes = std::fs::read(&path).ok()?;
    if bytes.is_empty() {
        return None;
    }
    let text = decode_sidecar_lyrics_bytes(&bytes);
    let mut parsed = parse_any_lyrics_file(&text)?;
    if parsed.lines.is_empty() {
        return None;
    }
    parsed.source_name = match LyricFormatRank::from_path(&path) {
        Some(LyricFormatRank::Ttml) => "本地词库 TTML 逐词歌词".to_string(),
        Some(LyricFormatRank::Yrc) => "本地词库 YRC 逐字歌词".to_string(),
        _ => "本地词库 LRC 歌词".to_string(),
    };
    Some(parsed)
}

fn sanitize_lyrics_filename_part(raw: &str) -> String {
    let mut out = String::new();
    let mut prev_space = false;
    for ch in raw.trim().chars() {
        if out.chars().count() >= 96 {
            break;
        }
        let mapped = if ch.is_control()
            || matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
        {
            '_'
        } else {
            ch
        };
        if mapped.is_whitespace() {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(mapped);
            prev_space = false;
        }
    }
    out.trim_matches(|c: char| c.is_whitespace() || c == '.')
        .to_string()
}

fn persist_imported_lyrics_to_dir(
    dest_dir: &std::path::Path,
    title: &str,
    artist: &str,
    src_path: &std::path::Path,
) -> Option<std::path::PathBuf> {
    if !src_path.is_file() {
        return None;
    }
    std::fs::create_dir_all(dest_dir).ok()?;

    let ext = src_path
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .filter(|e| matches!(e.as_str(), "ttml" | "yrc" | "lrc"))
        .unwrap_or_else(|| "lrc".to_string());

    let safe_artist = sanitize_lyrics_filename_part(artist);
    let safe_title = sanitize_lyrics_filename_part(title);
    let file_name = if !safe_artist.is_empty() && !safe_title.is_empty() {
        format!("{safe_artist} - {safe_title}.{ext}")
    } else if !safe_title.is_empty() {
        format!("{safe_title}.{ext}")
    } else {
        let fallback_stem = src_path
            .file_stem()
            .and_then(|s| s.to_str())
            .map(sanitize_lyrics_filename_part)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "imported".to_string());
        format!("{fallback_stem}.{ext}")
    };

    let dest_path = dest_dir.join(file_name);
    let same_file = normalize_lyrics_dir_key(src_path) == normalize_lyrics_dir_key(&dest_path);
    if !same_file {
        std::fs::copy(src_path, &dest_path).ok()?;
    }

    if let Ok(mut guard) = LYRICS_LIBRARY_INDEX.write() {
        guard.insert_file(dest_path.clone());
    }
    Some(dest_path)
}

/// Copies a manually imported lyric file into `%LOCALAPPDATA%\AMLight\lyrics` and indexes it
/// immediately so manual imports survive app restarts cleanly.
pub fn persist_imported_lyrics_to_library(
    title: &str,
    artist: &str,
    src_path: &std::path::Path,
) -> Option<std::path::PathBuf> {
    let dest_dir = crate::local_media::default_lyrics_library_dir()?;
    persist_imported_lyrics_to_dir(&dest_dir, title, artist, src_path)
}

/// Returns `true` when a Bilibili audio track title/album clearly denotes ASMR, white noise,
/// sleep aid, audiobook, or talk radio/podcast so fuzzy online music-lyrics lookup is skipped.
pub fn is_non_music_bili_audio(title: &str, album: &str) -> bool {
    const NON_MUSIC_CUES: &[&str] = &[
        "asmr",
        "白噪音",
        "助眠",
        "雨声",
        "雨聲",
        "掏耳朵",
        "触发音",
        "觸發音",
        "有声书",
        "有聲書",
        "故事",
        "电台",
        "電台",
        "播客",
        "催眠",
        "哄睡",
        "无人声",
        "無人聲",
        "环境音",
        "環境音",
    ];
    let combined = format!("{} {}", title.to_lowercase(), album.to_lowercase());
    NON_MUSIC_CUES.iter().any(|cue| combined.contains(cue))
}

// ============================================================================
// Multi-Source Async Fetcher (Apple Music TTML -> AMLL TTML -> NetEase YRC -> LRCLIB)
// ============================================================================

const LYRICS_CACHE_CAP: usize = 48;

struct LyricsLruCache {
    entries: HashMap<String, (Option<ParsedLyrics>, u64)>,
    clock: u64,
}

impl LyricsLruCache {
    fn new() -> Self {
        Self {
            entries: HashMap::with_capacity(LYRICS_CACHE_CAP),
            clock: 0,
        }
    }

    fn get(&mut self, key: &str) -> Option<Option<ParsedLyrics>> {
        let entry = self.entries.get_mut(key)?;
        self.clock = self.clock.wrapping_add(1);
        entry.1 = self.clock;
        Some(entry.0.clone())
    }

    fn insert(&mut self, key: String, val: Option<ParsedLyrics>) {
        self.clock = self.clock.wrapping_add(1);
        let stamp = self.clock;
        if let Some(existing) = self.entries.get_mut(&key) {
            existing.0 = val;
            existing.1 = stamp;
            return;
        }
        while self.entries.len() >= LYRICS_CACHE_CAP {
            let Some(evict_k) = self
                .entries
                .iter()
                .min_by_key(|(_, (_, ts))| *ts)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            self.entries.remove(&evict_k);
        }
        self.entries.insert(key, (val, stamp));
    }

    fn len(&self) -> usize {
        self.entries.len()
    }
}

static LYRICS_CACHE: Lazy<Mutex<LyricsLruCache>> =
    Lazy::new(|| Mutex::new(LyricsLruCache::new()));

static BUILTIN_AGENT_LYRICS_ENABLED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(true);

pub fn set_builtin_agent_lyrics_enabled(enabled: bool) {
    BUILTIN_AGENT_LYRICS_ENABLED.store(enabled, std::sync::atomic::Ordering::Relaxed);
}

static LYRICS_HTTP: Lazy<crate::http_client::ProxyAwareClient> =
    Lazy::new(crate::http_client::ProxyAwareClient::browser_api);

pub fn make_lyrics_cache_key(adam_id: Option<&str>, title: &str, artist: &str) -> String {
    if let Some(aid) = adam_id.filter(|s| !s.trim().is_empty()) {
        format!("id:{}", aid.trim())
    } else {
        format!(
            "meta:{}|{}",
            title.trim().to_lowercase(),
            artist.trim().to_lowercase()
        )
    }
}

pub fn put_custom_lyrics_in_cache(key: &str, parsed: ParsedLyrics) {
    if let Ok(mut g) = LYRICS_CACHE.lock() {
        g.insert(key.to_string(), Some(parsed));
    }
}

pub fn get_cached_lyrics(key: &str) -> Option<Option<ParsedLyrics>> {
    LYRICS_CACHE.lock().ok().and_then(|mut g| g.get(key))
}

pub fn lyrics_cache_len() -> usize {
    LYRICS_CACHE.lock().map(|g| g.len()).unwrap_or(0)
}

/// Evicts cached local / lyrics-library / embedded / metadata-keyed lyrics from `LYRICS_CACHE`
/// so real-time filesystem watcher edits take effect immediately on reload.
pub fn invalidate_local_lyrics_cache() {
    if let Ok(mut g) = LYRICS_CACHE.lock() {
        g.entries.retain(|k, (val, _)| {
            let is_local_key = k.starts_with("id:local:")
                || k.starts_with("id:webdav:")
                || k.starts_with("id:subsonic:")
                || k.starts_with("meta:")
                || k.starts_with("manual:");
            let is_local_src = val.as_ref().is_some_and(|p| {
                p.source_name.contains("本地")
                    || p.source_name.contains("内嵌")
                    || p.source_name.contains("词库")
            });
            !(is_local_key || is_local_src)
        });
    }
}

// ============================================================================
// Persistent Disk Cache for Local-Track Online-Matched Lyrics
// (`%LOCALAPPDATA%\AMLight\lyrics_online_cache\`, bounded LRU <= 2000 files)
// ============================================================================

const LOCAL_ONLINE_LYRICS_CACHE_VERSION: u32 = 2;
const LOCAL_ONLINE_LYRICS_CACHE_MAX_FILES: usize = 2_000;
/// Strict duration tolerance (seconds) enforced when upgrading Local Music tracks to online
/// word-by-word lyrics so mismatched remasters / radio edits / intro-shifted masters are rejected.
const LOCAL_STRICT_DURATION_TOL_SEC: f64 = 2.0;

#[derive(Clone, Debug, Serialize, Deserialize)]
struct DiskOnlineLyricsEntry {
    version: u32,
    key: String,
    saved_unix_secs: u64,
    #[serde(default)]
    syllable_upgrade_checked: bool,
    lyrics: ParsedLyrics,
}

#[cfg(test)]
#[derive(Default)]
struct TestOnlineLyricsMock {
    netease_search_calls: std::sync::atomic::AtomicUsize,
    netease_lyric_calls: std::sync::atomic::AtomicUsize,
    qq_search_calls: std::sync::atomic::AtomicUsize,
    qq_lyric_calls: std::sync::atomic::AtomicUsize,
    am_catalog_calls: std::sync::atomic::AtomicUsize,
    am_syllable_calls: std::sync::atomic::AtomicUsize,
    am_line_calls: std::sync::atomic::AtomicUsize,
    amll_calls: std::sync::atomic::AtomicUsize,
    lrclib_calls: std::sync::atomic::AtomicUsize,
    call_order: Mutex<Vec<String>>,
    netease_candidates: Vec<crate::netease_api::NetEaseLyricSearchCandidate>,
    netease_lyrics_json: HashMap<i64, Value>,
    qq_candidates: Vec<crate::am_agent::AgentTrackInput>,
    qq_lyrics: HashMap<String, ParsedLyrics>,
    am_catalog_items: Vec<Value>,
    am_syllable_json: HashMap<String, Value>,
    am_line_json: HashMap<String, Value>,
    amll_ttml: HashMap<String, String>,
    lrclib_items: Vec<Value>,
}

#[cfg(test)]
impl TestOnlineLyricsMock {
    fn record(&self, tag: impl Into<String>) {
        if let Ok(mut g) = self.call_order.lock() {
            g.push(tag.into());
        }
    }

    fn snapshot_call_order(&self) -> Vec<String> {
        self.call_order
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }
}

#[cfg(test)]
static TEST_ONLINE_LYRICS_MOCK: Lazy<Mutex<Option<std::sync::Arc<TestOnlineLyricsMock>>>> =
    Lazy::new(|| Mutex::new(None));

#[cfg(test)]
struct TestOnlineLyricsMockGuard;

#[cfg(test)]
impl Drop for TestOnlineLyricsMockGuard {
    fn drop(&mut self) {
        if let Ok(mut g) = TEST_ONLINE_LYRICS_MOCK.lock() {
            *g = None;
        }
    }
}

#[cfg(test)]
fn install_test_online_lyrics_mock(
    mock: std::sync::Arc<TestOnlineLyricsMock>,
) -> TestOnlineLyricsMockGuard {
    if let Ok(mut g) = TEST_ONLINE_LYRICS_MOCK.lock() {
        *g = Some(mock);
    }
    TestOnlineLyricsMockGuard
}

#[cfg(test)]
fn active_test_online_lyrics_mock() -> Option<std::sync::Arc<TestOnlineLyricsMock>> {
    TEST_ONLINE_LYRICS_MOCK
        .lock()
        .ok()
        .and_then(|g| g.clone())
}

#[cfg(test)]
static TEST_ONLINE_LYRICS_CACHE_DIR_OVERRIDE: Lazy<Mutex<Option<std::path::PathBuf>>> =
    Lazy::new(|| Mutex::new(None));

#[cfg(test)]
pub(crate) fn set_test_online_lyrics_cache_dir_override(dir: Option<std::path::PathBuf>) {
    if let Ok(mut g) = TEST_ONLINE_LYRICS_CACHE_DIR_OVERRIDE.lock() {
        *g = dir;
    }
}

static ONLINE_LYRICS_DISK_WRITES: std::sync::atomic::AtomicU32 =
    std::sync::atomic::AtomicU32::new(0);

fn online_lyrics_cache_dir() -> Option<std::path::PathBuf> {
    #[cfg(test)]
    if let Ok(g) = TEST_ONLINE_LYRICS_CACHE_DIR_OVERRIDE.lock() {
        if let Some(ref custom) = *g {
            let _ = std::fs::create_dir_all(custom);
            return Some(custom.clone());
        }
    }
    if crate::local_media::is_test_sandbox() {
        return None;
    }
    crate::paths::lyrics_online_cache_dir()
}

fn online_lyrics_cache_key_hash_hex(key: &str) -> String {
    let mut h1: u64 = 0xcbf2_9ce4_8422_2325;
    let mut h2: u64 = 0x8422_2325_cbf2_9ce4;
    for (i, &b) in key.as_bytes().iter().enumerate() {
        h1 ^= b as u64;
        h1 = h1.wrapping_mul(0x0100_0000_01b3);
        h2 ^= (b as u64).wrapping_add((i as u64).wrapping_mul(31));
        h2 = h2.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{h1:016x}{h2:016x}")
}

fn online_lyrics_cache_file_path(dir: &std::path::Path, key: &str) -> std::path::PathBuf {
    dir.join(format!("{}.json", online_lyrics_cache_key_hash_hex(key)))
}

fn unix_now_secs_lyrics() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn load_local_online_lyrics_disk_cache_entry(key: &str) -> Option<DiskOnlineLyricsEntry> {
    let dir = online_lyrics_cache_dir()?;
    let path = online_lyrics_cache_file_path(&dir, key);
    let raw = std::fs::read(&path).ok()?;
    let entry: DiskOnlineLyricsEntry = serde_json::from_slice(&raw).ok()?;
    let valid_version = entry.version == 1 || entry.version == LOCAL_ONLINE_LYRICS_CACHE_VERSION;
    if !valid_version || entry.key != key || entry.lyrics.lines.is_empty() {
        return None;
    }
    Some(entry)
}

#[cfg(test)]
fn load_local_online_lyrics_disk_cache(key: &str) -> Option<ParsedLyrics> {
    load_local_online_lyrics_disk_cache_entry(key).map(|e| e.lyrics)
}

fn prune_online_lyrics_disk_cache_if_needed(dir: &std::path::Path, max_files: usize) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(u64, std::path::PathBuf)> = Vec::new();
    for entry in rd.flatten() {
        let p = entry.path();
        if p.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let mtime = entry
            .metadata()
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0);
        files.push((mtime, p));
    }
    if files.len() <= max_files {
        return;
    }
    files.sort_by_key(|(ts, _)| *ts);
    let remove_cnt = files.len().saturating_sub(max_files);
    for (_, p) in files.into_iter().take(remove_cnt) {
        let _ = std::fs::remove_file(p);
    }
}

fn save_local_online_lyrics_disk_cache_ex(
    key: &str,
    parsed: &ParsedLyrics,
    syllable_upgrade_checked: bool,
) {
    if parsed.lines.is_empty() {
        return;
    }
    let Some(dir) = online_lyrics_cache_dir() else {
        return;
    };
    let entry = DiskOnlineLyricsEntry {
        version: LOCAL_ONLINE_LYRICS_CACHE_VERSION,
        key: key.to_string(),
        saved_unix_secs: unix_now_secs_lyrics(),
        syllable_upgrade_checked,
        lyrics: parsed.clone(),
    };
    let Ok(bytes) = serde_json::to_vec(&entry) else {
        return;
    };
    let target = online_lyrics_cache_file_path(&dir, key);
    let tmp = target.with_extension("json.tmp");
    if std::fs::write(&tmp, &bytes).is_ok() {
        if std::fs::rename(&tmp, &target).is_err() {
            let _ = std::fs::remove_file(&target);
            let _ = std::fs::rename(&tmp, &target);
        }
    }
    let count = ONLINE_LYRICS_DISK_WRITES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    if count.is_multiple_of(32) {
        prune_online_lyrics_disk_cache_if_needed(&dir, LOCAL_ONLINE_LYRICS_CACHE_MAX_FILES);
    }
}

#[cfg(test)]
fn save_local_online_lyrics_disk_cache(key: &str, parsed: &ParsedLyrics) {
    save_local_online_lyrics_disk_cache_ex(key, parsed, parsed.is_syllable_synced);
}

fn remove_local_online_lyrics_disk_cache_key(key: &str) {
    let Some(dir) = online_lyrics_cache_dir() else {
        return;
    };
    let path = online_lyrics_cache_file_path(&dir, key);
    let _ = std::fs::remove_file(path);
}

/// Evicts both in-memory `LYRICS_CACHE` and on-disk `lyrics_online_cache` entries for a track
/// across `Auto` and every explicit `LyricsSourcePref` override (used by manual "重新匹配歌词").
pub fn invalidate_lyrics_cache_for_track(adam_id: Option<&str>, title: &str, artist: &str) {
    let base_key = make_lyrics_cache_key(adam_id, title, artist);
    let mut keys = Vec::with_capacity(LyricsSourcePref::ALL.len());
    keys.push(base_key.clone());
    for &p in LyricsSourcePref::ALL {
        if p != LyricsSourcePref::Auto {
            keys.push(format!("{base_key}#src:{:?}", p));
        }
    }
    if let Ok(mut g) = LYRICS_CACHE.lock() {
        for k in &keys {
            g.entries.remove(k);
        }
    }
    for k in &keys {
        remove_local_online_lyrics_disk_cache_key(k);
    }
}

/// Cleans raw local-track `(title, artist, album)` metadata before searching local libraries or
/// online lyrics providers:
/// - Strips placeholder artists (`"未知艺人"`, `"Unknown Artist"`, `"Various Artists"`, etc.),
/// - Strips placeholder or generic folder albums (`"未知专辑"`, `"Downloads"`, `"本地音乐"`, etc.)
///   and non-tag folder names (`album_from_tag == false`),
/// - Cleans audio-quality noise (`[FLAC]`, `[Hi-Res]`, `(320kbps)`) and leading track numbers,
/// - Splits `"歌手 - 歌名"` / `"歌手-歌名"` / `"歌手_歌名"` when artist is missing.
pub(crate) fn sanitize_local_lyrics_query(
    raw_title: &str,
    raw_artist: &str,
    raw_album: &str,
    album_from_tag: bool,
) -> (String, String, String) {
    let mut artist = if crate::local_media::is_unknown_artist_name(raw_artist) {
        String::new()
    } else {
        raw_artist.trim().to_string()
    };

    let cleaned_title = crate::local_media::clean_local_query_text(raw_title);
    let mut title = if cleaned_title.is_empty() {
        raw_title.trim().to_string()
    } else {
        cleaned_title
    };

    if artist.is_empty() && !title.is_empty() {
        let (_, parsed_artist, parsed_title) =
            crate::local_media::split_artist_title_from_stem(&title);
        if let Some(a) = parsed_artist {
            let a_trim = a.trim();
            let t_clean = crate::local_media::clean_local_query_text(&parsed_title);
            let t_final = if t_clean.is_empty() {
                parsed_title.trim().to_string()
            } else {
                t_clean
            };
            if !a_trim.is_empty()
                && !crate::local_media::is_unknown_artist_name(a_trim)
                && !t_final.is_empty()
            {
                artist = a_trim.to_string();
                title = t_final;
            }
        }
    }

    let album = if !album_from_tag || crate::local_media::is_generic_album_name(raw_album) {
        String::new()
    } else {
        raw_album.trim().to_string()
    };

    (title, artist, album)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum LyricsSourcePref {
    Auto,
    AppleMusic,
    AmllDb,
    NetEase,
    QQMusic,
    Kugou,
    Lrclib,
}

impl LyricsSourcePref {
    pub const ALL: &'static [Self] = &[
        Self::Auto,
        Self::AppleMusic,
        Self::AmllDb,
        Self::NetEase,
        Self::QQMusic,
        Self::Kugou,
        Self::Lrclib,
    ];

    pub fn next(self) -> Self {
        match self {
            Self::Auto => Self::AppleMusic,
            Self::AppleMusic => Self::AmllDb,
            Self::AmllDb => Self::NetEase,
            Self::NetEase => Self::QQMusic,
            Self::QQMusic => Self::Kugou,
            Self::Kugou => Self::Lrclib,
            Self::Lrclib => Self::Auto,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "自动词源",
            Self::AppleMusic => "Apple Music",
            Self::AmllDb => "AMLL 词库",
            Self::NetEase => "网易云逐字",
            Self::QQMusic => "QQ 音乐",
            Self::Kugou => "酷狗逐字",
            Self::Lrclib => "LRCLIB",
        }
    }
}

pub async fn fetch_best_lyrics(
    adam_id: Option<String>,
    title: String,
    artist: String,
    album: String,
    duration_sec: f64,
    storefront: String,
    user_token: Option<String>,
) -> Option<ParsedLyrics> {
    fetch_lyrics_with_pref(
        LyricsSourcePref::Auto,
        adam_id,
        title,
        artist,
        album,
        duration_sec,
        storefront,
        user_token,
        false,
    )
    .await
}

pub async fn fetch_lyrics_with_pref(
    pref: LyricsSourcePref,
    adam_id: Option<String>,
    title: String,
    artist: String,
    album: String,
    duration_sec: f64,
    storefront: String,
    user_token: Option<String>,
    bypass_cache: bool,
) -> Option<ParsedLyrics> {
    let connect_agent = BUILTIN_AGENT_LYRICS_ENABLED.load(std::sync::atomic::Ordering::Relaxed);
    fetch_lyrics_with_pref_ex(
        pref,
        adam_id,
        title,
        artist,
        album,
        duration_sec,
        storefront,
        user_token,
        bypass_cache,
        connect_agent,
    )
    .await
}

fn extract_ttml_strings_from_amp_json(json: &Value) -> (Option<String>, Option<String>) {
    let base_ttml = json
        .pointer("/data/0/attributes/ttml")
        .and_then(Value::as_str)
        .map(|s| s.to_string());

    let loc_node = json.pointer("/data/0/attributes/ttmlLocalizations");
    let loc_ttml = match loc_node {
        Some(Value::String(s)) if !s.trim().is_empty() => Some(s.clone()),
        Some(Value::Object(map)) => {
            let preferred_keys = ["zh-Hans-CN", "zh-Hans", "zh-CN", "ja", "en-US"];
            let mut found = None;
            for pk in preferred_keys {
                if let Some(v) = map.get(pk) {
                    if let Some(s) = v
                        .as_str()
                        .or_else(|| v.get("ttml").and_then(Value::as_str))
                        .filter(|s| !s.trim().is_empty())
                    {
                        found = Some(s.to_string());
                        break;
                    }
                }
            }
            if found.is_none() {
                for v in map.values() {
                    if let Some(s) = v
                        .as_str()
                        .or_else(|| v.get("ttml").and_then(Value::as_str))
                        .filter(|s| !s.trim().is_empty())
                    {
                        found = Some(s.to_string());
                        break;
                    }
                }
            }
            found
        }
        _ => None,
    };

    (loc_ttml, base_ttml)
}

fn parse_best_amp_ttml_pair(
    loc_ttml: Option<&str>,
    base_ttml: Option<&str>,
    label: &str,
) -> Option<ParsedLyrics> {
    let p_loc = loc_ttml.and_then(|t| parse_ttml_lyrics(t, label));
    let p_base = base_ttml.and_then(|t| parse_ttml_lyrics(t, label));

    match (p_loc, p_base) {
        (Some(mut loc), Some(mut base)) => {
            if loc.is_syllable_synced {
                return Some(loc);
            }
            if base.is_syllable_synced {
                // O(L + T) two-pointer backfill of localized translations from sorted `loc.lines`
                // onto sorted syllable-synced `base.lines` within 1.0s
                let mut used = vec![false; loc.lines.len()];
                let mut cursor = 0usize;
                let mut prev_t = f64::NEG_INFINITY;
                for bl in &mut base.lines {
                    if bl.translation.is_some() {
                        continue;
                    }
                    let min_t = bl.start_sec - 1.0;
                    let max_t = bl.start_sec + 1.0;
                    if bl.start_sec < prev_t {
                        cursor = loc.lines.partition_point(|ll| ll.start_sec < min_t);
                    } else {
                        while cursor < loc.lines.len()
                            && (used[cursor] || loc.lines[cursor].start_sec < min_t)
                        {
                            cursor += 1;
                        }
                    }
                    prev_t = bl.start_sec;
                    let mut best_tr: Option<(f64, usize)> = None;
                    let mut idx = cursor;
                    while idx < loc.lines.len() && loc.lines[idx].start_sec <= max_t {
                        if !used[idx] {
                            let diff = (loc.lines[idx].start_sec - bl.start_sec).abs();
                            if diff <= 1.0 && best_tr.is_none_or(|(bd, _)| diff < bd) {
                                best_tr = Some((diff, idx));
                            }
                        }
                        idx += 1;
                    }
                    if let Some((_, idx)) = best_tr {
                        used[idx] = true;
                        while cursor < loc.lines.len() && used[cursor] {
                            cursor += 1;
                        }
                        bl.translation = loc.lines[idx]
                            .translation
                            .clone()
                            .or_else(|| {
                                let lt = loc.lines[idx].text.trim();
                                (!lt.is_empty() && lt != bl.text.trim()).then(|| lt.to_string())
                            });
                    }
                }
                return Some(base);
            }
            if loc.lines.iter().any(|l| l.translation.is_some()) {
                Some(std::mem::take(&mut loc))
            } else {
                Some(base)
            }
        }
        (Some(loc), None) => Some(loc),
        (None, Some(base)) => Some(base),
        (None, None) => None,
    }
}

async fn fetch_am_catalog_search_items(
    title: &str,
    artist: &str,
    sf: &str,
    user_token: Option<String>,
) -> Option<Vec<Value>> {
    #[cfg(test)]
    if let Some(mock) = active_test_online_lyrics_mock() {
        mock.am_catalog_calls
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        mock.record("am_catalog");
        return Some(mock.am_catalog_items.clone());
    }
    let q_raw = if artist.trim().is_empty() {
        title.trim().to_string()
    } else {
        format!("{} {}", title.trim(), artist.trim())
    };
    let enc: String = url::form_urlencoded::byte_serialize(q_raw.as_bytes()).collect();
    let search_path = format!("v1/catalog/{sf}/search?term={enc}&types=songs&limit=8");
    let json = crate::am_api::fetch_am_api(search_path, user_token, None, Some(sf.to_string()))
        .await
        .ok()?;
    json.pointer("/results/songs/data")
        .and_then(Value::as_array)
        .cloned()
}

async fn fetch_am_syllable_json(
    aid: &str,
    sf: &str,
    clean_utok: &str,
) -> Option<Value> {
    #[cfg(test)]
    if let Some(mock) = active_test_online_lyrics_mock() {
        mock.am_syllable_calls
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        mock.record(format!("am_syllable:{aid}"));
        return mock.am_syllable_json.get(aid).cloned();
    }
    let syl_paths = [
        format!(
            "v1/catalog/{sf}/songs/{aid}/syllable-lyrics?l%5Blyrics%5D=zh-Hans-CN&l%5Bscript%5D=en-Latn&extend=ttmlLocalizations"
        ),
        format!("v1/catalog/{sf}/songs/{aid}/syllable-lyrics"),
    ];
    for path in syl_paths {
        if let Ok(json) = crate::am_api::fetch_am_api(
            path,
            Some(clean_utok.to_string()),
            None,
            Some(sf.to_string()),
        )
        .await
        {
            let (loc_ttml, base_ttml) = extract_ttml_strings_from_amp_json(&json);
            if loc_ttml.is_some() || base_ttml.is_some() {
                return Some(json);
            }
        }
    }
    None
}

async fn fetch_am_line_json(aid: &str, sf: &str, clean_utok: &str) -> Option<Value> {
    #[cfg(test)]
    if let Some(mock) = active_test_online_lyrics_mock() {
        mock.am_line_calls
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        mock.record(format!("am_line:{aid}"));
        return mock.am_line_json.get(aid).cloned();
    }
    let path = format!("v1/catalog/{sf}/songs/{aid}/lyrics");
    crate::am_api::fetch_am_api(
        path,
        Some(clean_utok.to_string()),
        None,
        Some(sf.to_string()),
    )
    .await
    .ok()
}

async fn fetch_amll_ttml_text(aid: &str) -> Option<String> {
    #[cfg(test)]
    if let Some(mock) = active_test_online_lyrics_mock() {
        mock.amll_calls
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        mock.record(format!("amll:{aid}"));
        return mock.amll_ttml.get(aid).cloned();
    }
    let url = format!(
        "https://fastly.jsdelivr.net/gh/Steve-xmh/amll-ttml-db@main/am-lyrics/{aid}.ttml"
    );
    let resp = LYRICS_HTTP
        .get(&url)
        .timeout(Duration::from_millis(1200))
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    resp.text().await.ok()
}

async fn resolve_numeric_catalog_adam_id_ex(
    title: &str,
    artist: &str,
    album: &str,
    duration_sec: f64,
    sf: &str,
    user_token: Option<String>,
    tols: &[f64],
    require_cand_dur_when_known: bool,
) -> Option<String> {
    if title.trim().is_empty() {
        return None;
    }
    let arr = fetch_am_catalog_search_items(title, artist, sf, user_token).await?;

    let album_simp = trad_to_simp(album.trim()).to_lowercase();
    let mut best: Option<(f64, String)> = None;
    for &tol in tols {
        for item in &arr {
            let Some(id) = item
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit()))
            else {
                continue;
            };
            let attrs = item.get("attributes").unwrap_or(item);
            let c_title = attrs.get("name").and_then(Value::as_str).unwrap_or("");
            let c_artist = attrs.get("artistName").and_then(Value::as_str).unwrap_or("");
            let c_album = attrs.get("albumName").and_then(Value::as_str).unwrap_or("");
            let c_dur = attrs
                .get("durationInMillis")
                .and_then(Value::as_f64)
                .map(|ms| ms / 1000.0)
                .unwrap_or(0.0);
            if require_cand_dur_when_known && duration_sec > 5.0 && c_dur <= 5.0 {
                continue;
            }

            if has_mismatched_edition_tag(title, album, &format!("{c_title} {c_album}")) {
                continue;
            }
            let Some(mut sc) = strict_catalog_match_score_with_tol(
                title,
                artist,
                duration_sec,
                c_title,
                c_artist,
                c_dur,
                tol,
            ) else {
                continue;
            };
            if !album_simp.is_empty() && !c_album.trim().is_empty() {
                let ca_low = trad_to_simp(c_album.trim()).to_lowercase();
                if album_simp == ca_low || ca_low.contains(&album_simp) {
                    sc += 12.0;
                }
            }
            if best.as_ref().is_none_or(|(bs, _)| sc > *bs) {
                best = Some((sc, id.to_string()));
            }
        }
        if best.is_some() || duration_sec <= 5.0 {
            break;
        }
    }
    best.map(|(_, id)| id)
}

async fn cache_and_persist_online_lyrics_ex(
    is_local_track: bool,
    can_cache: bool,
    persist_disk: bool,
    key: &str,
    parsed: &ParsedLyrics,
    syllable_upgrade_checked: bool,
) {
    if can_cache {
        put_cache_bounded(key, Some(parsed.clone()));
    }
    if is_local_track && persist_disk && !parsed.lines.is_empty() {
        let k = key.to_string();
        let p = parsed.clone();
        let _ = tokio::task::spawn_blocking(move || {
            save_local_online_lyrics_disk_cache_ex(&k, &p, syllable_upgrade_checked);
        })
        .await;
    }
}

#[derive(Default)]
struct LocalOfflineLyricsProbe {
    immediate_hit: Option<ParsedLyrics>,
    local_line_fallback: Option<ParsedLyrics>,
    disk_line_fallback: Option<ParsedLyrics>,
    unsynced_embedded_fallback: Option<String>,
}

pub async fn fetch_lyrics_with_pref_ex(
    pref: LyricsSourcePref,
    adam_id: Option<String>,
    title: String,
    artist: String,
    album: String,
    duration_sec: f64,
    storefront: String,
    user_token: Option<String>,
    bypass_cache: bool,
    connect_agent_if_needed: bool,
) -> Option<ParsedLyrics> {
    let want_plugin_src =
        pref == LyricsSourcePref::Auto && crate::plugins::bridge::has_lyrics_sources();
    let plugin_meta = want_plugin_src.then(|| {
        (
            adam_id.clone(),
            title.clone(),
            artist.clone(),
            album.clone(),
            duration_sec,
        )
    });

    let mut result = fetch_lyrics_with_pref_ex_inner(
        pref,
        adam_id,
        title,
        artist,
        album,
        duration_sec,
        storefront,
        user_token,
        bypass_cache,
        connect_agent_if_needed,
    )
    .await;

    if let Some((aid, t, ar, al, dur)) = plugin_meta {
        let needs_plugin = result.as_ref().is_none_or(|p| !p.is_syllable_synced);
        if needs_plugin && !t.trim().is_empty() && crate::plugins::bridge::has_lyrics_sources() {
            #[cfg(target_os = "windows")]
            let backend_tag = crate::app_ui::get_active_playing_backend_id().to_string();
            #[cfg(not(target_os = "windows"))]
            let backend_tag = String::new();
            let query = crate::plugins::js_host::PluginLyricsQuery {
                title: t,
                artist: ar,
                album: al,
                duration_ms: if dur.is_finite() && dur > 0.0 {
                    (dur * 1000.0).round() as u64
                } else {
                    0
                },
                track_id: aid.unwrap_or_default(),
                backend_tag,
            };
            if let Some(plugin_lyrics) = crate::plugins::bridge::fetch_plugin_lyrics(&query).await {
                if result.is_none() || plugin_lyrics.is_syllable_synced {
                    result = Some(plugin_lyrics);
                }
            }
        }
    }

    match result {
        Some(parsed) if crate::plugins::bridge::has_lyrics_transforms() => {
            Some(crate::plugins::bridge::apply_plugin_lyrics_transforms(parsed).await)
        }
        other => other,
    }
}

async fn fetch_lyrics_with_pref_ex_inner(
    pref: LyricsSourcePref,
    adam_id: Option<String>,
    title: String,
    artist: String,
    album: String,
    duration_sec: f64,
    storefront: String,
    user_token: Option<String>,
    bypass_cache: bool,
    connect_agent_if_needed: bool,
) -> Option<ParsedLyrics> {
    let base_key = make_lyrics_cache_key(adam_id.as_deref(), &title, &artist);
    let key = if pref == LyricsSourcePref::Auto {
        base_key
    } else {
        format!("{base_key}#src:{:?}", pref)
    };
    let can_cache = adam_id.as_deref().is_some_and(|s| !s.trim().is_empty()) || duration_sec > 5.0;
    if !bypass_cache && can_cache {
        if let Some(Some(cached_parsed)) = get_cached_lyrics(&key) {
            return Some(cached_parsed);
        }
    } else if !bypass_cache && pref == LyricsSourcePref::Auto {
        // Still honor user-imported local lyrics on `base_key` even when `duration_sec <= 5.0`
        if let Some(Some(cached_parsed)) = get_cached_lyrics(&key) {
            if cached_parsed.source_name.contains("本地") {
                return Some(cached_parsed);
            }
        }
    }

    let sf = if storefront.trim().is_empty() {
        "cn".to_string()
    } else {
        storefront.trim().to_ascii_lowercase()
    };

    let try_am = matches!(pref, LyricsSourcePref::Auto | LyricsSourcePref::AppleMusic);
    let try_amll = matches!(pref, LyricsSourcePref::Auto | LyricsSourcePref::AmllDb);
    let try_ne = matches!(pref, LyricsSourcePref::Auto | LyricsSourcePref::NetEase);
    let try_qq = matches!(pref, LyricsSourcePref::Auto | LyricsSourcePref::QQMusic);
    let try_kg = matches!(pref, LyricsSourcePref::Auto | LyricsSourcePref::Kugou);
    let try_lrc = matches!(pref, LyricsSourcePref::Auto | LyricsSourcePref::Lrclib);

    let clean_utok_opt = user_token
        .as_deref()
        .map(crate::am_api::normalize_user_token)
        .filter(|s| !s.is_empty());

    // Format-Tier-First Acquisition: NEVER let line-only Command 5023 (`displayType=2`) block
    // official Apple Music `/syllable-lyrics`, `AMLL`, `NetEase YRC`, or `QQ QRC` word-by-word lyrics!
    let mut line_fallback: Option<ParsedLyrics> = None;

    // Direct native-backend fast-paths:
    // - `local:` / registered local path:
    //   1. Exact & sibling-normalized sidecar next to audio (`<stem>.{ttml,yrc,lrc}`),
    //   2. `LYRICS_LIBRARY_INDEX` lookup (`<stem>`, `<artist> - <title>`, `<title> - <artist>`, `<title>`),
    //   3. Embedded audio tags (`local_media::extract_embedded_lyrics`, synced first; plain text stashed as final fallback),
    //   4. Persistent `%LOCALAPPDATA%\AMLight\lyrics_online_cache\` disk cache (when `!bypass_cache`),
    //   5. Online fallback pipeline (CJK local without Apple token concurrently queries NetEase YRC + QQ QRC first!).
    // - `bili:` with ASMR / white noise / podcast cues: skip noisy music-lyrics fuzzy search (try CC subtitle only)!
    // - `ne:<id>` NetEase YRC / `qq:<mid>` QQ Music QRC/LRC / `sp:<id>` Spotify color-lyrics
    let raw_title = title.clone();
    let raw_artist = artist.clone();
    let mut title = title;
    let mut artist = artist;
    let mut album = album;
    let raw_aid_opt = adam_id.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let is_bili_track = raw_aid_opt.is_some_and(|s| s.starts_with("bili:"));
    let local_path_opt = raw_aid_opt.and_then(lookup_local_track_path);
    let is_local_track = local_path_opt.is_some()
        || raw_aid_opt.is_some_and(|s| {
            s.starts_with("local:") || s.starts_with("webdav:") || s.starts_with("subsonic:")
        });

    if is_local_track {
        let album_from_tag = raw_aid_opt
            .and_then(crate::local_media::lookup_track_album_from_tag)
            .unwrap_or_else(|| !crate::local_media::is_generic_album_name(&album));
        let (ct, ca, calb) = sanitize_local_lyrics_query(&title, &artist, &album, album_from_tag);
        title = ct;
        artist = ca;
        album = calb;
    } else {
        if crate::local_media::is_unknown_artist_name(&artist) {
            artist.clear();
        }
        if crate::local_media::is_generic_album_name(&album) {
            album.clear();
        }
    }

    if bypass_cache && is_local_track {
        let k_rm = key.clone();
        let _ = tokio::task::spawn_blocking(move || {
            remove_local_online_lyrics_disk_cache_key(&k_rm);
        })
        .await;
    }

    let mut local_offline_line_fallback: Option<ParsedLyrics> = None;
    let mut disk_cache_line_fallback: Option<ParsedLyrics> = None;
    let mut unsynced_embedded_fallback: Option<String> = None;

    if is_local_track {
        let local_path_bg = local_path_opt.clone();
        let title_bg = title.clone();
        let artist_bg = artist.clone();
        let raw_title_bg = raw_title.clone();
        let raw_artist_bg = raw_artist.clone();
        let key_bg = key.clone();
        let try_local_offline = pref == LyricsSourcePref::Auto;
        let check_disk_cache = !bypass_cache;
        let probe = tokio::task::spawn_blocking(move || {
            let mut out = LocalOfflineLyricsProbe::default();
            if try_local_offline {
                // 1. Exact & sibling-normalized sidecar next to audio:
                //    Syllable-synced (`.ttml` / `.yrc` / enhanced `.lrc`) returns immediately;
                //    line-only `.lrc` is stashed as highest-priority fallback while checking
                //    local syllable sources and online strict word-by-word upgrade.
                if let Some(ref lp) = local_path_bg {
                    if let Some(parsed) =
                        parse_sidecar_lyrics_for_audio_path_ex(lp, &title_bg, &artist_bg)
                    {
                        if parsed.is_syllable_synced {
                            out.immediate_hit = Some(parsed);
                            return out;
                        }
                        out.local_line_fallback = Some(parsed);
                    }
                }
                // 2. Automatic lyrics library index (`LYRICS_LIBRARY_INDEX`)
                if let Some(parsed) =
                    lookup_lyrics_in_library(local_path_bg.as_deref(), &title_bg, &artist_bg)
                        .or_else(|| {
                            if raw_title_bg != title_bg || raw_artist_bg != artist_bg {
                                lookup_lyrics_in_library(
                                    local_path_bg.as_deref(),
                                    &raw_title_bg,
                                    &raw_artist_bg,
                                )
                            } else {
                                None
                            }
                        })
                {
                    if parsed.is_syllable_synced {
                        out.immediate_hit = Some(parsed);
                        return out;
                    }
                    if out.local_line_fallback.is_none() {
                        out.local_line_fallback = Some(parsed);
                    }
                }
                // 3. Embedded audio tags (ID3v2 USLT/SYLT, FLAC/Ogg Vorbis LYRICS, MP4 ©lyr)
                if let Some(ref lp) = local_path_bg {
                    if let Some(raw_emb) = crate::local_media::extract_embedded_lyrics(lp) {
                        if let Some(mut parsed) = parse_any_lyrics_file(&raw_emb) {
                            if !parsed.lines.is_empty() {
                                parsed.source_name = if parsed.is_syllable_synced {
                                    "本地内嵌逐词歌词".to_string()
                                } else {
                                    "本地内嵌歌词".to_string()
                                };
                                if parsed.is_syllable_synced {
                                    out.immediate_hit = Some(parsed);
                                    return out;
                                }
                                if out.local_line_fallback.is_none() {
                                    out.local_line_fallback = Some(parsed);
                                }
                            }
                        } else if !raw_emb.trim().is_empty() {
                            out.unsynced_embedded_fallback = Some(raw_emb);
                        }
                    }
                }
            }
            // 4. Persistent disk cache for previously online-matched local lyrics:
            //    - Explicit source override or syllable-synced cache returns immediately.
            //    - v2 `syllable_upgrade_checked` line-only cache returns immediately (preferring
            //      freshly read local sidecar/library/embedded line fallback when present) so
            //      tracks with no online syllable lyrics never cause repeated network storms.
            //    - Stale v1 / unchecked line-only cache is stashed as fallback and re-evaluated
            //      once against online word-by-word sources.
            if check_disk_cache {
                if let Some(entry) = load_local_online_lyrics_disk_cache_entry(&key_bg) {
                    if !try_local_offline || entry.lyrics.is_syllable_synced {
                        out.immediate_hit = Some(entry.lyrics);
                        return out;
                    }
                    if entry.version >= LOCAL_ONLINE_LYRICS_CACHE_VERSION
                        && entry.syllable_upgrade_checked
                    {
                        if let Some(local_fb) = out.local_line_fallback.take() {
                            out.immediate_hit = Some(local_fb);
                            return out;
                        }
                        if !entry.lyrics.source_name.contains("本地") {
                            out.immediate_hit = Some(entry.lyrics);
                            return out;
                        }
                    } else if !entry.lyrics.source_name.contains("本地") {
                        out.disk_line_fallback = Some(entry.lyrics);
                    }
                }
            }
            out
        })
        .await
        .unwrap_or_default();

        if let Some(parsed) = probe.immediate_hit {
            if can_cache {
                put_cache_bounded(&key, Some(parsed.clone()));
            }
            return Some(parsed);
        }
        local_offline_line_fallback = probe.local_line_fallback;
        disk_cache_line_fallback = probe.disk_line_fallback;
        unsynced_embedded_fallback = probe.unsynced_embedded_fallback;

        // If local line-only lyrics exist and decoded duration hasn't arrived yet (`<= 5.0s`),
        // return the local lyrics immediately without marking disk upgrade checked so the
        // duration-arrival refetch can upgrade strictly once real decoded duration is known.
        if duration_sec <= 5.0 && pref == LyricsSourcePref::Auto {
            if let Some(local_fb) = local_offline_line_fallback {
                return Some(local_fb);
            }
        }
    }

    let strict_local_mode = is_local_track && pref == LyricsSourcePref::Auto;
    let online_tols: &[f64] = if strict_local_mode {
        &[LOCAL_STRICT_DURATION_TOL_SEC]
    } else {
        &[2.5_f64, 6.0_f64]
    };
    let persist_local_disk = !strict_local_mode || duration_sec > 5.0;
    let mark_syllable_checked = strict_local_mode && duration_sec > 5.0;

    if let Some(raw_aid) = raw_aid_opt {
        if pref == LyricsSourcePref::Auto {
            if raw_aid.starts_with("bili:") && is_non_music_bili_audio(&title, &album) {
                let bili_ck = crate::app_ui::active_bili_cookie();
                if let Ok(Some(lrc)) =
                    crate::bilibili_api::fetch_subtitle_lrc(raw_aid, bili_ck.as_deref()).await
                {
                    if let Some(parsed) = parse_lrc_lyrics(&lrc, None, "B 站字幕歌词") {
                        if can_cache {
                            put_cache_bounded(&key, Some(parsed.clone()));
                        }
                        return Some(parsed);
                    }
                }
                return None;
            }
        }
        if raw_aid.starts_with("bili:") {
            let cleaned = crate::bilibili_api::clean_bili_music_title(&title);
            if !cleaned.is_empty() {
                title = cleaned;
            }
        }
        if raw_aid.starts_with("ne:")
            && matches!(pref, LyricsSourcePref::Auto | LyricsSourcePref::NetEase)
        {
            if let Some(parsed) = fetch_netease_lyrics_by_song_id(raw_aid, 4500).await {
                if parsed.is_syllable_synced || pref == LyricsSourcePref::NetEase {
                    if can_cache {
                        put_cache_bounded(&key, Some(parsed.clone()));
                    }
                    return Some(parsed);
                }
                line_fallback = Some(parsed);
            }
        } else if raw_aid.starts_with("qq:")
            && matches!(pref, LyricsSourcePref::Auto | LyricsSourcePref::QQMusic)
        {
            if let Some(parsed) = fetch_qq_lyrics_by_mid(raw_aid).await {
                if parsed.is_syllable_synced || pref == LyricsSourcePref::QQMusic {
                    if can_cache {
                        put_cache_bounded(&key, Some(parsed.clone()));
                    }
                    return Some(parsed);
                }
                line_fallback = Some(parsed);
            }
        } else if raw_aid.starts_with("kg:")
            && matches!(pref, LyricsSourcePref::Auto | LyricsSourcePref::Kugou)
        {
            if let Some(parsed) =
                crate::kugou_api::fetch_lyrics(Some(raw_aid), &title, &artist, duration_sec).await
            {
                if parsed.is_syllable_synced || pref == LyricsSourcePref::Kugou {
                    if can_cache {
                        put_cache_bounded(&key, Some(parsed.clone()));
                    }
                    return Some(parsed);
                }
                line_fallback = Some(parsed);
            }
        } else if raw_aid.starts_with("sp:") && pref == LyricsSourcePref::Auto {
            if let Some(parsed) = crate::spotify_api::fetch_lyrics_by_id(raw_aid).await {
                if parsed.is_syllable_synced {
                    if can_cache {
                        put_cache_bounded(&key, Some(parsed.clone()));
                    }
                    return Some(parsed);
                }
                line_fallback = Some(parsed);
            }
        }
    }

    // Local track word-by-word priority route (regardless of AM `user_token` or CJK vs non-CJK):
    // 1. Prefer strict-duration (`<= 2.0s`) NetEase EAPI YRC + ytlrc/yromalrc FIRST so local
    //    audio matches NetEase timing/translations cleanly without Apple master intro drift or
    //    QQ tie-break hijacks.
    // 2. Fall back to strict-duration QQ Music only if NetEase did not return syllable-synced YRC.
    // 3. Only if both miss syllable-synced lyrics, fall through to strict-duration Apple / AMLL.
    let mut already_tried_ne = false;
    let mut already_tried_qq = false;
    if strict_local_mode && !title.trim().is_empty() {
        already_tried_ne = true;
        if let Some(ne_parsed) = fetch_netease_yrc_or_lrc_ex(
            &title,
            &artist,
            &album,
            duration_sec,
            online_tols,
            true,
        )
        .await
        {
            if ne_parsed.is_syllable_synced {
                cache_and_persist_online_lyrics_ex(
                    is_local_track,
                    can_cache,
                    persist_local_disk,
                    &key,
                    &ne_parsed,
                    mark_syllable_checked,
                )
                .await;
                return Some(ne_parsed);
            }
            if line_fallback.is_none() {
                line_fallback = Some(ne_parsed);
            }
        }

        already_tried_qq = true;
        if let Some(qq_parsed) = fetch_qq_qrc_or_lrc_ex(
            &title,
            &artist,
            &album,
            duration_sec,
            online_tols,
            true,
        )
        .await
        {
            if qq_parsed.is_syllable_synced {
                cache_and_persist_online_lyrics_ex(
                    is_local_track,
                    can_cache,
                    persist_local_disk,
                    &key,
                    &qq_parsed,
                    mark_syllable_checked,
                )
                .await;
                return Some(qq_parsed);
            }
            if line_fallback.is_none() {
                line_fallback = Some(qq_parsed);
            }
        }
    }

    // Resolve numeric catalog `adam_id` up front when missing (SMTC) or non-numeric (`i.xxxx` library ID)
    let numeric_aid: Option<String> = match adam_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit()))
    {
        Some(digits) => Some(digits.to_string()),
        None if try_am || try_amll => {
            resolve_numeric_catalog_adam_id_ex(
                &title,
                &artist,
                &album,
                duration_sec,
                &sf,
                clean_utok_opt.clone(),
                online_tols,
                strict_local_mode,
            )
            .await
        }
        None => None,
    };

    // Tier 1A: Official Apple Music REST `/syllable-lyrics` FIRST (word-by-word `displayType=3`)
    if try_am {
        if let (Some(ref aid), Some(ref clean_utok)) = (&numeric_aid, &clean_utok_opt) {
            if let Some(json) = fetch_am_syllable_json(aid, &sf, clean_utok).await {
                let (loc_ttml, base_ttml) = extract_ttml_strings_from_amp_json(&json);
                if let Some(mut parsed) = parse_best_amp_ttml_pair(
                    loc_ttml.as_deref(),
                    base_ttml.as_deref(),
                    "Apple Music 逐词歌词",
                ) {
                    if parsed.is_syllable_synced {
                        if parsed.lines.iter().all(|l| l.translation.is_none())
                            && !title.trim().is_empty()
                        {
                            backfill_netease_translations_ex(
                                &mut parsed,
                                &title,
                                &artist,
                                &album,
                                duration_sec,
                                online_tols,
                                strict_local_mode,
                            )
                            .await;
                        }
                        cache_and_persist_online_lyrics_ex(
                            is_local_track,
                            can_cache,
                            persist_local_disk,
                            &key,
                            &parsed,
                            mark_syllable_checked,
                        )
                        .await;
                        return Some(parsed);
                    }
                    parsed.source_name = "Apple Music 同步歌词".to_string();
                    if line_fallback.is_none() {
                        line_fallback = Some(parsed);
                    }
                }
            }
        }
    }

    // Tier 1B: `AMPLibraryAgent` Command 5023 (`GetLyrics` -> `bag://musicSubscription/ttmlLyrics`)
    // Never pass non-Apple synthetic IDs (`local:*`, `ne:*`, `qq:*`, `sp:*`, `bili:*`, `webdav:*`, `subsonic:*`)
    // into `AMPLibraryAgent`; only pass numeric Apple catalog IDs or `i.*` Apple library IDs!
    let allow_agent_tier = if cfg!(test) {
        #[cfg(test)]
        {
            active_test_online_lyrics_mock().is_none()
        }
        #[cfg(not(test))]
        {
            true
        }
    } else {
        true
    };
    if try_am && allow_agent_tier && (!is_local_track || connect_agent_if_needed) {
        let mut agent_candidates: Vec<String> = Vec::new();
        if let Some(aid_raw) = adam_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            let is_apple_id = aid_raw.chars().all(|c| c.is_ascii_digit()) || aid_raw.starts_with("i.");
            if is_apple_id {
                agent_candidates.push(aid_raw.to_string());
            }
        }
        if let Some(ref naid) = numeric_aid {
            if !agent_candidates.iter().any(|x| x == naid) {
                agent_candidates.push(naid.clone());
            }
        }
        for aid_agent in agent_candidates {
            if let Ok(Ok(Some((raw_body, is_ttml)))) = tokio::task::spawn_blocking(move || {
                crate::am_agent::get_store_lyrics_via_agent(&aid_agent, connect_agent_if_needed)
            })
            .await
            {
                let parsed_opt = if is_ttml || raw_body.contains("<tt") {
                    parse_ttml_lyrics(&raw_body, "Apple Music 逐词歌词")
                } else {
                    parse_any_lyrics_file(&raw_body).map(|mut p| {
                        p.source_name = "Apple Music 同步歌词".to_string();
                        p
                    })
                };
                if let Some(mut parsed) = parsed_opt {
                    if !parsed.is_syllable_synced {
                        parsed.source_name = "Apple Music 同步歌词".to_string();
                    }
                    if parsed.is_syllable_synced || pref == LyricsSourcePref::AppleMusic {
                        if parsed.lines.iter().all(|l| l.translation.is_none())
                            && !title.trim().is_empty()
                        {
                            backfill_netease_translations_ex(
                                &mut parsed,
                                &title,
                                &artist,
                                &album,
                                duration_sec,
                                online_tols,
                                strict_local_mode,
                            )
                            .await;
                        }
                        cache_and_persist_online_lyrics_ex(
                            is_local_track,
                            can_cache,
                            persist_local_disk,
                            &key,
                            &parsed,
                            mark_syllable_checked,
                        )
                        .await;
                        return Some(parsed);
                    }
                    if line_fallback.is_none() {
                        line_fallback = Some(parsed);
                    }
                }
            }
        }
    }

    // Tier 1C: AMLL Syllable TTML DB via fast CDN (`1.2s` crisp timeout, zero GFW hang!)
    if try_amll {
        if let Some(ref aid) = numeric_aid {
            if let Some(ttml) = fetch_amll_ttml_text(aid).await {
                if let Some(mut parsed) = parse_ttml_lyrics(&ttml, "AMLL 逐词歌词") {
                    if !parsed.is_syllable_synced {
                        parsed.source_name = "AMLL 同步歌词".to_string();
                    }
                    if parsed.is_syllable_synced || pref == LyricsSourcePref::AmllDb {
                        if parsed.lines.iter().all(|l| l.translation.is_none())
                            && !title.trim().is_empty()
                        {
                            backfill_netease_translations_ex(
                                &mut parsed,
                                &title,
                                &artist,
                                &album,
                                duration_sec,
                                online_tols,
                                strict_local_mode,
                            )
                            .await;
                        }
                        cache_and_persist_online_lyrics_ex(
                            is_local_track,
                            can_cache,
                            persist_local_disk,
                            &key,
                            &parsed,
                            mark_syllable_checked,
                        )
                        .await;
                        return Some(parsed);
                    }
                    if line_fallback.is_none() {
                        line_fallback = Some(parsed);
                    }
                }
            }
        }
    }

    // Tier 1D: NetEase Cloud Music Word-by-Word YRC + Chinese Translation (Top-3 candidate rollover!)
    if try_ne && !already_tried_ne && !title.trim().is_empty() {
        if let Some(parsed) = fetch_netease_yrc_or_lrc_ex(
            &title,
            &artist,
            &album,
            duration_sec,
            online_tols,
            strict_local_mode,
        )
        .await
        {
            if parsed.is_syllable_synced || pref == LyricsSourcePref::NetEase {
                cache_and_persist_online_lyrics_ex(
                    is_local_track,
                    can_cache,
                    persist_local_disk,
                    &key,
                    &parsed,
                    mark_syllable_checked,
                )
                .await;
                return Some(parsed);
            }
            if line_fallback.is_none() {
                line_fallback = Some(parsed);
            }
        }
    }

    // Tier 1E: QQ Music Word-by-Word QRC / LRC + Chinese Translation (Top-3 candidate rollover!)
    if try_qq && !already_tried_qq && !title.trim().is_empty() {
        if let Some(parsed) = fetch_qq_qrc_or_lrc_ex(
            &title,
            &artist,
            &album,
            duration_sec,
            online_tols,
            strict_local_mode,
        )
        .await
        {
            if parsed.is_syllable_synced || pref == LyricsSourcePref::QQMusic {
                cache_and_persist_online_lyrics_ex(
                    is_local_track,
                    can_cache,
                    persist_local_disk,
                    &key,
                    &parsed,
                    mark_syllable_checked,
                )
                .await;
                return Some(parsed);
            }
            if line_fallback.is_none() {
                line_fallback = Some(parsed);
            }
        }
    }

    // Tier 1F: KuGou Word-by-Word KRC / LRC (skip under strict_local_mode when user didn't pick Kugou)
    if try_kg && (!strict_local_mode || pref == LyricsSourcePref::Kugou) && !title.trim().is_empty() {
        if let Some(parsed) =
            crate::kugou_api::fetch_lyrics(None, &title, &artist, duration_sec).await
        {
            if parsed.is_syllable_synced || pref == LyricsSourcePref::Kugou {
                cache_and_persist_online_lyrics_ex(
                    is_local_track,
                    can_cache,
                    persist_local_disk,
                    &key,
                    &parsed,
                    mark_syllable_checked,
                )
                .await;
                return Some(parsed);
            }
            if line_fallback.is_none() {
                line_fallback = Some(parsed);
            }
        }
    }

    // If online strict word-by-word upgrade did not succeed and the local track already has
    // sidecar / library / embedded line-synced lyrics, preserve them rather than replacing them
    // with an online line-only fallback! Persist a checked marker so restarts never loop online.
    if let Some(local_fb) = local_offline_line_fallback {
        cache_and_persist_online_lyrics_ex(
            is_local_track,
            can_cache,
            persist_local_disk,
            &key,
            &local_fb,
            mark_syllable_checked,
        )
        .await;
        return Some(local_fb);
    }

    // Tier 2: Line-Synced Fallbacks (Official Apple `/lyrics` -> collected `line_fallback` -> LRCLIB)
    if line_fallback.is_none() && try_am {
        if let (Some(ref aid), Some(ref clean_utok)) = (&numeric_aid, &clean_utok_opt) {
            if let Some(json) = fetch_am_line_json(aid, &sf, clean_utok).await {
                let (loc_ttml, base_ttml) = extract_ttml_strings_from_amp_json(&json);
                if let Some(mut parsed) = parse_best_amp_ttml_pair(
                    loc_ttml.as_deref(),
                    base_ttml.as_deref(),
                    "Apple Music 同步歌词",
                ) {
                    if !parsed.is_syllable_synced {
                        parsed.source_name = "Apple Music 同步歌词".to_string();
                    }
                    line_fallback = Some(parsed);
                }
            }
        }
    }

    if let Some(mut fb) = line_fallback {
        if fb.lines.iter().all(|l| l.translation.is_none())
            && fb.source_name.starts_with("Apple Music")
            && !title.trim().is_empty()
        {
            backfill_netease_translations_ex(
                &mut fb,
                &title,
                &artist,
                &album,
                duration_sec,
                online_tols,
                strict_local_mode,
            )
            .await;
        }
        cache_and_persist_online_lyrics_ex(
            is_local_track,
            can_cache,
            persist_local_disk,
            &key,
            &fb,
            mark_syllable_checked,
        )
        .await;
        return Some(fb);
    }

    if try_lrc && !title.trim().is_empty() {
        let lrc_tols: &[f64] = if strict_local_mode {
            &[LOCAL_STRICT_DURATION_TOL_SEC, 5.0_f64]
        } else {
            &[2.5_f64, 6.0_f64]
        };
        if let Some(parsed) =
            fetch_lrclib_ex(&title, &artist, &album, duration_sec, lrc_tols).await
        {
            cache_and_persist_online_lyrics_ex(
                is_local_track,
                can_cache,
                persist_local_disk,
                &key,
                &parsed,
                mark_syllable_checked,
            )
            .await;
            return Some(parsed);
        }
    }

    if let Some(disk_fb) = disk_cache_line_fallback {
        cache_and_persist_online_lyrics_ex(
            is_local_track,
            can_cache,
            persist_local_disk,
            &key,
            &disk_fb,
            mark_syllable_checked,
        )
        .await;
        return Some(disk_fb);
    }

    // Final fallback for Bilibili videos: official Bilibili CC subtitles (if present)
    if is_bili_track && pref == LyricsSourcePref::Auto {
        if let Some(raw_aid) = adam_id.as_deref().map(str::trim) {
            let bili_ck = crate::app_ui::active_bili_cookie();
            if let Ok(Some(lrc)) =
                crate::bilibili_api::fetch_subtitle_lrc(raw_aid, bili_ck.as_deref()).await
            {
                if let Some(parsed) = parse_lrc_lyrics(&lrc, None, "B 站字幕歌词") {
                    if can_cache {
                        put_cache_bounded(&key, Some(parsed.clone()));
                    }
                    return Some(parsed);
                }
            }
        }
    }

    // Final offline fallback for non-local tracks when all online providers miss (e.g. manually persisted imports)
    if !is_local_track && pref == LyricsSourcePref::Auto && !title.trim().is_empty() {
        let title_bg = title.clone();
        let artist_bg = artist.clone();
        let lib_fallback = tokio::task::spawn_blocking(move || {
            lookup_lyrics_in_library(None, &title_bg, &artist_bg)
        })
        .await
        .ok()
        .flatten();
        if let Some(parsed) = lib_fallback {
            if can_cache {
                put_cache_bounded(&key, Some(parsed.clone()));
            }
            return Some(parsed);
        }
    }

    // Lowest-priority fallback for local tracks: unsynced plain-text embedded lyrics (never overrides synced online lyrics)
    if is_local_track && pref == LyricsSourcePref::Auto {
        if let Some(raw_plain) = unsynced_embedded_fallback {
            if let Some(parsed) =
                parse_unsynced_plain_lyrics(&raw_plain, duration_sec, "本地纯文本歌词")
            {
                if can_cache {
                    put_cache_bounded(&key, Some(parsed.clone()));
                }
                return Some(parsed);
            }
        }
    }

    // Never store `None` permanently in `LYRICS_CACHE` so transient misses or 0.0s early fetches can retry!
    None
}

fn put_cache_bounded(key: &str, val: Option<ParsedLyrics>) {
    let Some(parsed) = val else {
        return;
    };
    if let Ok(mut g) = LYRICS_CACHE.lock() {
        g.insert(key.to_string(), Some(parsed));
    }
}

/// 14-keyword LyricsBlossom edition set + CJK/J-Pop/Anime timing-altering edition modifiers
const BRACKET_EDITION_KEYWORDS: &[&str] = &[
    "remix",
    "remaster",
    "version",
    "mix",
    "karaoke",
    "extended",
    "radio edit",
    "acoustic",
    "live",
    "demo",
    "original",
    "片段",
    "伴奏",
    "翻唱",
    "现场",
    "演唱会",
    "音乐节",
    "concert",
    "instrumental",
    "off vocal",
    "less vocal",
    "backing track",
    "cover",
    "unplugged",
    "tv size",
    "tv-size",
    "tv ver",
    "short ver",
    "movie ver",
    "sped up",
    "slowed",
    "加快",
    "慢速",
    "dj版",
    "dj ",
    "nightcore",
    "串烧",
    "铃声",
    "纯享",
];

const TIMING_SHIFT_EDITION_TAGS: &[&str] = &[
    "live",
    "现场",
    "演唱会",
    "音乐节",
    "concert",
    "remix",
    "伴奏",
    "instrumental",
    "karaoke",
    "off vocal",
    "less vocal",
    "backing track",
    "cover",
    "翻唱",
    "acoustic",
    "unplugged",
    "demo",
    "radio edit",
    "extended",
    "tv size",
    "tv-size",
    "tv ver",
    "short ver",
    "movie ver",
    "sped up",
    "slowed",
    "加快",
    "慢速",
    "dj版",
    "dj ",
    "nightcore",
    "1.2x",
    "0.8x",
    "片段",
    "串烧",
    "铃声",
    "纯享",
];

/// Word-boundary-aware edition keyword matcher so ASCII tags (`"demo"`, `"cover"`, `"live"`, `"mix"`)
/// never false-positive inside normal words (`"Demon Slayer"`, `"Discovery"`, `"Deliver"`, `"Alive"`),
/// while still matching `"(Live)"`, `"Live版"`, `"2021 Remastered"`, `"TV Version"`, and CJK tags (`"现场"`).
fn contains_edition_keyword(haystack_lower: &str, kw: &str) -> bool {
    if kw.is_empty() {
        return false;
    }
    let bytes = haystack_lower.as_bytes();
    let check_left = kw.as_bytes().first().is_some_and(|b| b.is_ascii_alphanumeric());
    let check_right = kw.as_bytes().last().is_some_and(|b| b.is_ascii_alphanumeric());

    for (start, _) in haystack_lower.match_indices(kw) {
        let end = start + kw.len();
        let left_ok = !check_left || start == 0 || !bytes[start - 1].is_ascii_alphanumeric();
        if !left_ok {
            continue;
        }
        let right_ok = if !check_right || end == bytes.len() || !bytes[end].is_ascii_alphanumeric() {
            true
        } else if kw == "remaster" && haystack_lower[end..].starts_with("ed") {
            end + 2 == bytes.len() || !bytes[end + 2].is_ascii_alphanumeric()
        } else if kw.ends_with(" ver") && haystack_lower[end..].starts_with("sion") {
            end + 4 == bytes.len() || !bytes[end + 4].is_ascii_alphanumeric()
        } else {
            false
        };
        if right_ok {
            return true;
        }
    }
    false
}

/// Returns `true` if `candidate_meta` carries a live/remix/cover/instrumental/TV-size/sped-up edition tag
/// that is NOT present on the playing track's own title or album (which would cause intro/tempo desync!).
pub fn has_mismatched_edition_tag(track_title: &str, track_album: &str, candidate_meta: &str) -> bool {
    let ref_raw = format!("{track_title} {track_album}");
    let ref_low = if ref_raw.bytes().any(|b| b >= 0x80) {
        trad_to_simp(&ref_raw).to_lowercase()
    } else {
        ref_raw.to_lowercase()
    };
    let cand_low = if candidate_meta.bytes().any(|b| b >= 0x80) {
        trad_to_simp(candidate_meta).to_lowercase()
    } else {
        candidate_meta.to_lowercase()
    };
    TIMING_SHIFT_EDITION_TAGS
        .iter()
        .any(|tag| contains_edition_keyword(&cand_low, tag) && !contains_edition_keyword(&ref_low, tag))
}

/// Strips balanced `(...)`, `[...]`, `【...】`, `（...）`, `［...］` non-edition noise (e.g. `(feat. X)`, `[Explicit]`),
/// while preserving any bracketed segment containing one of the 14+ edition keywords (`0x240e50`).
fn strip_non_edition_brackets(raw: &str) -> String {
    let trimmed = raw.trim();
    let norm_src = if trimmed.bytes().any(|b| b >= 0x80) {
        trad_to_simp(trimmed).to_lowercase()
    } else {
        trimmed.to_lowercase()
    };
    let chars: Vec<char> = norm_src.chars().collect();
    let mut out = String::with_capacity(norm_src.len());
    let mut i = 0usize;
    while i < chars.len() {
        let close_opt = match chars[i] {
            '(' => Some(')'),
            '[' => Some(']'),
            '【' => Some('】'),
            '（' => Some('）'),
            '［' => Some('］'),
            _ => None,
        };
        if let Some(close_ch) = close_opt {
            let open_ch = chars[i];
            let mut depth = 1i32;
            let mut j = i + 1;
            let mut matched = None;
            while j < chars.len() {
                if chars[j] == open_ch {
                    depth += 1;
                } else if chars[j] == close_ch {
                    depth -= 1;
                    if depth == 0 {
                        matched = Some(j);
                        break;
                    }
                }
                j += 1;
            }
            if let Some(end_j) = matched {
                let interior: String = chars[i + 1..end_j].iter().collect();
                let is_edition = BRACKET_EDITION_KEYWORDS
                    .iter()
                    .any(|kw| contains_edition_keyword(&interior, kw));
                if is_edition {
                    for &c in &chars[i..=end_j] {
                        out.push(c);
                    }
                }
                i = end_j + 1;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }

    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn compact_title_key(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric() || is_cjk_char(*c))
        .collect()
}

fn split_artist_tokens(raw: &str) -> Vec<String> {
    let trimmed = raw.trim();
    let mut norm = if trimmed.bytes().any(|b| b >= 0x80) {
        trad_to_simp(trimmed).to_lowercase()
    } else {
        trimmed.to_lowercase()
    };
    for kw in [" feat. ", " feat ", " ft. ", " ft ", " with ", " × ", " x "] {
        norm = norm.replace(kw, ",");
    }
    norm.split(|c| matches!(c, ',' | '&' | '/' | '、' | ';' | '|' | '+' | '·'))
        .map(|part| strip_non_edition_brackets(part))
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

/// Authoritative cross-provider candidate scorer with configurable duration gate (`max_dur_diff_sec`):
/// 1. `|query_dur_sec - cand_dur_sec| <= max_dur_diff_sec` hard gate whenever both durations > 5.0s;
/// 2. Bidirectional edition-modifier mismatch hard rejection (`0x240e50` / `0x1e2cb0`);
/// 3. Normalized (including Traditional->Simplified) title equality or clean non-edition substring match;
/// 4. Hard artist token/substring overlap gate when `query_artist` is non-empty;
/// 5. Tight sub-second reward for `<= 2.2s` and gentle penalty for relaxed `2.2s..max_dur_diff_sec`
///    (with exact-title safety guard when `query_artist` is empty and `diff > 2.5s`).
pub fn strict_catalog_match_score_with_tol(
    query_title: &str,
    query_artist: &str,
    query_dur_sec: f64,
    cand_title: &str,
    cand_artist: &str,
    cand_dur_sec: f64,
    max_dur_diff_sec: f64,
) -> Option<f64> {
    let dur_diff = if query_dur_sec > 5.0 && cand_dur_sec > 5.0 {
        let d = (query_dur_sec - cand_dur_sec).abs();
        if d > max_dur_diff_sec {
            return None;
        }
        Some(d)
    } else {
        None
    };

    // 2. Bidirectional timing-shift edition mismatch hard rejection (Trad->Simp normalized)
    let q_low = if query_title.bytes().any(|b| b >= 0x80) {
        trad_to_simp(query_title.trim()).to_lowercase()
    } else {
        query_title.trim().to_lowercase()
    };
    let c_low = if cand_title.bytes().any(|b| b >= 0x80) {
        trad_to_simp(cand_title.trim()).to_lowercase()
    } else {
        cand_title.trim().to_lowercase()
    };
    for tag in TIMING_SHIFT_EDITION_TAGS {
        if contains_edition_keyword(&c_low, tag) != contains_edition_keyword(&q_low, tag) {
            return None;
        }
    }

    // 3. Edition-preserving bracket strip & title match gate
    let q_norm = strip_non_edition_brackets(query_title);
    let c_norm = strip_non_edition_brackets(cand_title);
    let q_comp = compact_title_key(&q_norm);
    let c_comp = compact_title_key(&c_norm);
    if q_comp.is_empty() || c_comp.is_empty() {
        return None;
    }

    let title_exact = q_norm == c_norm || q_comp == c_comp;
    let mut score = if title_exact {
        60.0
    } else if c_norm.contains(&q_norm) || q_norm.contains(&c_norm) {
        let residual = if c_norm.len() >= q_norm.len() {
            c_norm.replace(&q_norm, " ")
        } else {
            q_norm.replace(&c_norm, " ")
        };
        if BRACKET_EDITION_KEYWORDS
            .iter()
            .filter(|&&kw| kw != "remaster" && kw != "original")
            .any(|kw| contains_edition_keyword(&residual, kw))
        {
            return None;
        }
        let min_chars = q_comp.chars().count().min(c_comp.chars().count());
        let max_chars = q_comp.chars().count().max(c_comp.chars().count()).max(1);
        if min_chars < 2 && max_chars > 2 {
            return None;
        }
        32.0
    } else {
        return None;
    };

    // Relaxed duration tier without artist requires exact title match to block false positives
    let eff_artist = if crate::local_media::is_unknown_artist_name(query_artist) {
        ""
    } else {
        query_artist.trim()
    };
    if dur_diff.is_some_and(|d| d > 2.5) && eff_artist.is_empty() && !title_exact {
        return None;
    }

    // 4. Hard artist overlap gate (`0x2483c4` / `0x2a5eb2`)
    if !eff_artist.is_empty() {
        if cand_artist.trim().is_empty() {
            return None;
        }
        let qa_full = if eff_artist.bytes().any(|b| b >= 0x80) {
            trad_to_simp(eff_artist).to_lowercase()
        } else {
            eff_artist.to_lowercase()
        };
        let ca_full = if cand_artist.bytes().any(|b| b >= 0x80) {
            trad_to_simp(cand_artist.trim()).to_lowercase()
        } else {
            cand_artist.trim().to_lowercase()
        };
        if qa_full == ca_full {
            score += 45.0;
        } else {
            let q_toks = split_artist_tokens(eff_artist);
            let c_toks = split_artist_tokens(cand_artist);
            let matched = (qa_full.chars().count() >= 2
                && ca_full.chars().count() >= 2
                && (qa_full.contains(&ca_full) || ca_full.contains(&qa_full)))
                || q_toks.iter().any(|qt| {
                    c_toks.iter().any(|ct| {
                        qt == ct
                            || (qt.chars().count() >= 2
                                && ct.chars().count() >= 2
                                && (qt.contains(ct) || ct.contains(qt)))
                    })
                });
            if !matched {
                return None;
            }
            score += 30.0;
        }
    }

    // 5. Sub-second duration closeness reward (or gentle penalty in relaxed tier)
    if let Some(diff) = dur_diff {
        if diff <= 2.2 {
            score += (2.2 - diff).max(0.0) * 20.0;
        } else {
            score -= (diff - 2.2) * 8.0;
        }
    }

    Some(score)
}

/// Authoritative cross-provider candidate scorer enforcing strict `<= 2.2s` duration gate.
pub fn strict_catalog_match_score(
    query_title: &str,
    query_artist: &str,
    query_dur_sec: f64,
    cand_title: &str,
    cand_artist: &str,
    cand_dur_sec: f64,
) -> Option<f64> {
    strict_catalog_match_score_with_tol(
        query_title,
        query_artist,
        query_dur_sec,
        cand_title,
        cand_artist,
        cand_dur_sec,
        2.2,
    )
}

async fn fetch_netease_candidates(
    query: &str,
    limit: usize,
    timeout_ms: u64,
) -> Vec<crate::netease_api::NetEaseLyricSearchCandidate> {
    #[cfg(test)]
    if let Some(mock) = active_test_online_lyrics_mock() {
        let _ = (query, limit, timeout_ms);
        mock.netease_search_calls
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        mock.record("netease_search");
        return mock.netease_candidates.clone();
    }
    let ne_ck = crate::app_ui::active_netease_cookie();
    tokio::time::timeout(
        Duration::from_millis(timeout_ms),
        crate::netease_api::search_song_candidates_for_match(query, limit, ne_ck.as_deref()),
    )
    .await
    .ok()
    .and_then(Result::ok)
    .unwrap_or_default()
}

async fn fetch_netease_lyrics_by_song_id(raw_song_id: &str, timeout_ms: u64) -> Option<ParsedLyrics> {
    #[cfg(test)]
    if let Some(mock) = active_test_online_lyrics_mock() {
        let _ = timeout_ms;
        let sid_str = raw_song_id
            .trim()
            .strip_prefix("ne-song:")
            .or_else(|| raw_song_id.trim().strip_prefix("ne:"))
            .unwrap_or(raw_song_id.trim());
        mock.netease_lyric_calls
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        mock.record(format!("netease_lyric:{sid_str}"));
        let sid = sid_str.parse::<i64>().ok()?;
        let json = mock.netease_lyrics_json.get(&sid)?;
        return crate::netease_api::parse_netease_lyrics_json(json);
    }
    let ne_ck = crate::app_ui::active_netease_cookie();
    tokio::time::timeout(
        Duration::from_millis(timeout_ms),
        crate::netease_api::fetch_lyrics_by_id(raw_song_id, ne_ck.as_deref()),
    )
    .await
    .ok()
    .flatten()
}

async fn fetch_qq_candidates(query: &str, limit: usize) -> Vec<crate::am_agent::AgentTrackInput> {
    #[cfg(test)]
    if let Some(mock) = active_test_online_lyrics_mock() {
        let _ = (query, limit);
        mock.qq_search_calls
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        mock.record("qq_search");
        return mock.qq_candidates.clone();
    }
    let qq_ck = crate::app_ui::active_qq_cookie();
    crate::qq_api::search_song_candidates_for_match(query, limit, qq_ck.as_deref())
        .await
        .unwrap_or_default()
}

async fn fetch_qq_lyrics_by_mid(qq_id: &str) -> Option<ParsedLyrics> {
    #[cfg(test)]
    if let Some(mock) = active_test_online_lyrics_mock() {
        mock.qq_lyric_calls
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        mock.record(format!("qq_lyric:{qq_id}"));
        return mock.qq_lyrics.get(qq_id).cloned();
    }
    let qq_ck = crate::app_ui::active_qq_cookie();
    crate::qq_api::fetch_lyrics_by_mid(qq_id, qq_ck.as_deref()).await
}

async fn fetch_lrclib_search_items(
    title: &str,
    artist: &str,
    album: &str,
    include_album_param: bool,
) -> Option<Vec<Value>> {
    #[cfg(test)]
    if let Some(mock) = active_test_online_lyrics_mock() {
        let _ = (title, artist, album, include_album_param);
        mock.lrclib_calls
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        mock.record("lrclib");
        return Some(mock.lrclib_items.clone());
    }
    let mut u = url::Url::parse("https://lrclib.net/api/search").ok()?;
    {
        let mut qp = u.query_pairs_mut();
        qp.append_pair("track_name", title.trim());
        if !artist.trim().is_empty() {
            qp.append_pair("artist_name", artist.trim());
        }
        if include_album_param && !album.trim().is_empty() {
            qp.append_pair("album_name", album.trim());
        }
    }
    let resp = LYRICS_HTTP.get(u).send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    resp.json().await.ok()
}

fn rank_netease_candidates(
    candidates: &[crate::netease_api::NetEaseLyricSearchCandidate],
    title: &str,
    artist: &str,
    album: &str,
    duration_sec: f64,
    tols: &[f64],
    require_cand_dur_when_known: bool,
    max_ids: usize,
) -> Vec<i64> {
    if candidates.is_empty() {
        return Vec::new();
    }
    let album_low = trad_to_simp(album.trim()).to_lowercase();
    let mut ranked: Vec<(f64, i64)> = Vec::new();

    for &tol in tols {
        ranked.clear();
        for c in candidates {
            if require_cand_dur_when_known && duration_sec > 5.0 && c.duration_sec <= 5.0 {
                continue;
            }
            let cand_full = format!("{} {} {}", c.name, c.album, c.alias);
            if has_mismatched_edition_tag(title, album, &cand_full) {
                continue;
            }

            let Some(mut score) = strict_catalog_match_score_with_tol(
                title,
                artist,
                duration_sec,
                &c.name,
                &c.artists,
                c.duration_sec,
                tol,
            ) else {
                continue;
            };

            let s_alb_low = trad_to_simp(&c.album).to_lowercase();
            if !album_low.is_empty()
                && !s_alb_low.is_empty()
                && (s_alb_low == album_low || s_alb_low.contains(&album_low))
            {
                score += 15.0;
            }

            ranked.push((score, c.id));
        }
        if !ranked.is_empty() || duration_sec <= 5.0 {
            break;
        }
    }

    ranked.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut out = Vec::with_capacity(max_ids);
    for (_, sid) in ranked {
        if !out.contains(&sid) {
            out.push(sid);
            if out.len() >= max_ids {
                break;
            }
        }
    }
    out
}

async fn fetch_netease_ranked_song_ids_ex(
    title: &str,
    artist: &str,
    album: &str,
    duration_sec: f64,
    timeout_ms: u64,
    max_ids: usize,
    tols: &[f64],
    require_cand_dur_when_known: bool,
) -> Vec<i64> {
    let query = if artist.trim().is_empty() {
        title.trim().to_string()
    } else {
        format!("{} {}", title.trim(), artist.trim())
    };
    if query.trim().is_empty() {
        return Vec::new();
    }
    let candidates = fetch_netease_candidates(&query, 20, timeout_ms).await;
    rank_netease_candidates(
        &candidates,
        title,
        artist,
        album,
        duration_sec,
        tols,
        require_cand_dur_when_known,
        max_ids,
    )
}

async fn backfill_netease_translations_ex(
    parsed: &mut ParsedLyrics,
    title: &str,
    artist: &str,
    album: &str,
    duration_sec: f64,
    tols: &[f64],
    require_cand_dur_when_known: bool,
) {
    if parsed.lines.is_empty() || parsed.lines.iter().any(|l| l.translation.is_some()) {
        return;
    }
    let song_ids = fetch_netease_ranked_song_ids_ex(
        title,
        artist,
        album,
        duration_sec,
        1500,
        2,
        tols,
        require_cand_dur_when_known,
    )
    .await;
    let mut trans_map: Vec<(f64, String)> = Vec::new();
    for sid in song_ids {
        let Some(ne_parsed) = fetch_netease_lyrics_by_song_id(&sid.to_string(), 1500).await else {
            continue;
        };
        let extracted: Vec<(f64, String)> = ne_parsed
            .lines
            .into_iter()
            .filter_map(|l| l.translation.map(|tr| (l.start_sec, tr)))
            .collect();
        if !extracted.is_empty() {
            trans_map = extracted;
            break;
        }
    }
    if trans_map.is_empty() {
        return;
    }
    let mut used = vec![false; trans_map.len()];
    let mut align = MonotonicTransCursor::default();
    for line in &mut parsed.lines {
        if line.translation.is_some() {
            continue;
        }
        line.translation = find_closest_translation_monotonic_with_cursor(
            &trans_map,
            &mut used,
            &mut align,
            line.start_sec,
            1.35,
        );
    }
}

/// Unified NetEase lyric resolver using EAPI `/api/cloudsearch/pc` + `netease_api::fetch_lyrics_by_id`
/// (EAPI `/api/song/lyric/v1` + `active_netease_cookie()` + `ytlrc`/`tlyric`/`yromalrc`/`romalrc`)
/// so matched local songs receive the exact same word-by-word YRC + translation/romaji payload as
/// `PlaybackBackend::NetEase`.
async fn fetch_netease_yrc_or_lrc_ex(
    title: &str,
    artist: &str,
    album: &str,
    duration_sec: f64,
    tols: &[f64],
    require_cand_dur_when_known: bool,
) -> Option<ParsedLyrics> {
    let song_ids = fetch_netease_ranked_song_ids_ex(
        title,
        artist,
        album,
        duration_sec,
        6500,
        3,
        tols,
        require_cand_dur_when_known,
    )
    .await;
    let mut best_lrc: Option<ParsedLyrics> = None;

    for sid in song_ids {
        let Some(parsed) = fetch_netease_lyrics_by_song_id(&sid.to_string(), 4500).await else {
            continue;
        };
        if is_effectively_instrumental_or_empty(Some(&parsed)) {
            continue;
        }
        if parsed.is_syllable_synced {
            return Some(parsed);
        }
        if best_lrc.is_none() {
            best_lrc = Some(parsed);
        }
    }
    best_lrc
}

/// Searches QQ Music (`qq_api::search_song_candidates_for_match`) with caller-specified duration
/// tolerances and rolls through the Top-3 ranked mids to fetch syllable-synced QRC / line-synced
/// LRC + Chinese translations, skipping empty or instrumental-only hits.
async fn fetch_qq_qrc_or_lrc_ex(
    title: &str,
    artist: &str,
    album: &str,
    duration_sec: f64,
    tols: &[f64],
    require_cand_dur_when_known: bool,
) -> Option<ParsedLyrics> {
    let query = if artist.trim().is_empty() {
        title.trim().to_string()
    } else {
        format!("{} {}", title.trim(), artist.trim())
    };
    if query.trim().is_empty() {
        return None;
    }
    let candidates = fetch_qq_candidates(&query, 10).await;
    if candidates.is_empty() {
        return None;
    }

    let album_low = trad_to_simp(album.trim()).to_lowercase();
    let mut ranked: Vec<(f64, String)> = Vec::new();

    for &tol in tols {
        ranked.clear();
        for c in &candidates {
            if c.id.trim().is_empty() {
                continue;
            }
            if require_cand_dur_when_known && duration_sec > 5.0 && c.duration_sec <= 5.0 {
                continue;
            }
            let cand_full = format!("{} {}", c.name, c.album_name);
            if has_mismatched_edition_tag(title, album, &cand_full) {
                continue;
            }
            let c_dur = c.duration_sec;
            let Some(mut score) = strict_catalog_match_score_with_tol(
                title,
                artist,
                duration_sec,
                &c.name,
                &c.artist_name,
                c_dur,
                tol,
            ) else {
                continue;
            };
            let c_alb_low = trad_to_simp(&c.album_name).to_lowercase();
            if !album_low.is_empty()
                && !c_alb_low.is_empty()
                && (c_alb_low == album_low || c_alb_low.contains(&album_low))
            {
                score += 15.0;
            }
            ranked.push((score, c.id.clone()));
        }
        if !ranked.is_empty() || duration_sec <= 5.0 {
            break;
        }
    }

    ranked.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut top_ids: Vec<String> = Vec::with_capacity(3);
    for (_, id) in ranked {
        if !top_ids.contains(&id) {
            top_ids.push(id);
            if top_ids.len() >= 3 {
                break;
            }
        }
    }

    let mut best_lrc: Option<ParsedLyrics> = None;
    for qq_id in top_ids {
        let Some(parsed) = fetch_qq_lyrics_by_mid(&qq_id).await else {
            continue;
        };
        if is_effectively_instrumental_or_empty(Some(&parsed)) {
            continue;
        }
        if parsed.is_syllable_synced {
            return Some(parsed);
        }
        if best_lrc.is_none() {
            best_lrc = Some(parsed);
        }
    }
    best_lrc
}

async fn fetch_lrclib_once_ex(
    title: &str,
    artist: &str,
    album: &str,
    include_album_param: bool,
    duration_sec: f64,
    tols: &[f64],
) -> Option<ParsedLyrics> {
    let arr = fetch_lrclib_search_items(title, artist, album, include_album_param).await?;
    let album_low = trad_to_simp(album.trim()).to_lowercase();
    let mut best: Option<(f64, &str)> = None;

    for &tol in tols {
        for item in &arr {
            let Some(synced) = item
                .get("syncedLyrics")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
            else {
                continue;
            };
            let d = item.get("duration").and_then(Value::as_f64).unwrap_or(0.0);
            let cand_name = item
                .get("trackName")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let cand_artist = item
                .get("artistName")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let cand_alb = item
                .get("albumName")
                .and_then(Value::as_str)
                .unwrap_or_default();

            if has_mismatched_edition_tag(title, album, &format!("{cand_name} {cand_alb}")) {
                continue;
            }
            let Some(mut score) = strict_catalog_match_score_with_tol(
                title,
                artist,
                duration_sec,
                cand_name,
                cand_artist,
                d,
                tol,
            ) else {
                continue;
            };
            let c_alb_low = trad_to_simp(cand_alb).to_lowercase();
            if !album_low.is_empty()
                && !c_alb_low.is_empty()
                && (c_alb_low == album_low || c_alb_low.contains(&album_low))
            {
                score += 12.0;
            }

            if best.is_none_or(|(bs, _)| score > bs) {
                best = Some((score, synced));
            }
        }
        if best.is_some() || duration_sec <= 5.0 {
            break;
        }
    }

    let (_, synced_lrc) = best?;
    parse_lrc_lyrics(synced_lrc, None, "LRCLIB 同步歌词")
}

async fn fetch_lrclib_ex(
    title: &str,
    artist: &str,
    album: &str,
    duration_sec: f64,
    tols: &[f64],
) -> Option<ParsedLyrics> {
    let eff_album = if crate::local_media::is_generic_album_name(album) {
        ""
    } else {
        album.trim()
    };
    if !eff_album.is_empty() {
        if let Some(hit) =
            fetch_lrclib_once_ex(title, artist, eff_album, true, duration_sec, tols).await
        {
            return Some(hit);
        }
    }
    fetch_lrclib_once_ex(title, artist, eff_album, false, duration_sec, tols).await
}

// ============================================================================
// Smart Instrumental / No-Lyrics Classifier
// ============================================================================

fn is_instrumental_marker_line(raw: &str) -> bool {
    let low = raw.trim().to_lowercase();
    if low.is_empty() {
        return false;
    }
    let compact: String = low
        .chars()
        .filter(|c| !c.is_whitespace() && !matches!(c, '，' | ',' | '。' | '.' | '！' | '!' | '（' | '）' | '(' | ')' | '[' | ']' | '【' | '】' | '-' | '—' | '~' | '·'))
        .collect();
    if compact.is_empty() {
        return false;
    }
    compact.contains("纯音乐")
        || compact.contains("纯伴奏")
        || compact.contains("纯器乐")
        || compact.contains("没有填词")
        || compact.contains("暂无歌词")
        || compact.contains("没有歌词")
        || compact == "伴奏"
        || compact == "请欣赏"
        || (compact.contains("请欣赏") && compact.chars().count() <= 16)
        || compact == "instrumental"
        || compact == "musiconly"
        || compact == "nolyrics"
        || low.contains("[instrumental]")
        || low.contains("(instrumental)")
        || (low.contains("instrumental") && low.chars().count() <= 28)
}

fn is_credit_or_meta_line(raw: &str) -> bool {
    let t = raw.trim();
    if t.is_empty() {
        return true;
    }
    let low = t.to_lowercase();
    // Pure musical note / ellipsis / separator symbols
    if low
        .chars()
        .all(|c| c.is_whitespace() || matches!(c, '♪' | '♫' | '♬' | '.' | '…' | '-' | '~' | '/' | '*' | '—'))
    {
        return true;
    }
    const CREDIT_PREFIXES: &[&str] = &[
        "作词", "作詞", "作曲", "编曲", "編曲", "制作人", "製作人", "制作", "混音", "母带",
        "录音", "錄音", "监制", "出品", "统筹", "企划", "演唱", "原唱", "和声", "吉他",
        "贝斯", "弦乐", "鼓", "词", "曲", "编", "lyricist", "lyrics by", "composer",
        "composed by", "arranged by", "arranger", "produced by", "producer", "written by",
        "mixed by", "mastered by",
    ];
    if let Some(colon_pos) = low.find(':').or_else(|| low.find('：')) {
        let head = low[..colon_pos].trim();
        if head.chars().count() <= 14
            && CREDIT_PREFIXES
                .iter()
                .any(|kw| head == *kw || head.ends_with(kw) || head.starts_with(kw))
        {
            return true;
        }
    }
    false
}

/// Returns `true` when the track has no lyrics, contains explicit instrumental prompts
/// (`"纯音乐 请欣赏"`, `"纯音乐，请欣赏"`, `"Instrumental"`, etc.), or contains only 1-3
/// songwriter/production credit lines with no real vocal lyrics.
pub fn is_effectively_instrumental_or_empty(lyrics: Option<&ParsedLyrics>) -> bool {
    let Some(lyr) = lyrics else {
        return true;
    };
    if lyr.lines.is_empty() {
        return true;
    }

    let mut inst_markers = 0usize;
    let mut credit_lines = 0usize;
    let mut vocal_lines = 0usize;

    for line in &lyr.lines {
        let s = line.text.trim();
        if s.is_empty() {
            continue;
        }
        if is_instrumental_marker_line(s) {
            inst_markers += 1;
        } else if is_credit_or_meta_line(s) {
            credit_lines += 1;
        } else {
            vocal_lines += 1;
        }
        if let Some(ref tr) = line.translation {
            if is_instrumental_marker_line(tr) {
                inst_markers += 1;
            }
        }
    }

    if vocal_lines == 0 {
        return true;
    }
    if inst_markers > 0 && vocal_lines <= 2 {
        return true;
    }
    if lyr.lines.len() <= 3 && credit_lines >= 1 && vocal_lines <= 1 {
        return true;
    }
    false
}

// ============================================================================
// Traditional Chinese Redundant Translation Detector
// ============================================================================

/// Curated 865-pair Traditional -> Simplified Hanzi mapping stored as alternating `(trad, simp)`
/// codepoints (covers Mandopop/Cantopop/Taiwanese/HK lyrics, Kangxi/HK/TW variants such as
/// `妳->你`, `著->着`, `牠->它`, `祂->他`, `藉->借`, `蹟->迹`, `菸->烟`, `覆->复`, `乾->干`,
/// `癒->愈`, `譁->哗`, `麼/麽->么`, `鍾/锺->钟`, `裡/裏->里`, `臺/檯/颱->台`, etc.).
/// Used directly by `trad_to_simp_char`, as the cross-platform fallback for `trad_to_simp`,
/// and as the post-pass after Win32 `LCMapStringEx(LCMAP_SIMPLIFIED_CHINESE)` on Windows.
const TRAD_TO_SIMP_PAIRS_STR: &str = concat!(
    "丟丢並并乾干亂乱佈布佔占併并來来係系倆俩個个們们値值偽伪傘伞備备傢家傳传債债傷伤傾倾僅仅僱雇價价億亿儘尽償偿優优兒儿兩两凍冻凜凛別别剋克剛刚創创劃划劇剧劉刘劍剑",
    "動动務务勝胜勞劳勢势勵励勸劝匯汇區区協协卻却卽即厭厌厲厉參参叢丛吶呐唄呗問问啓启啞哑啟启喚唤喪丧喬乔單单喲哟嗆呛嗎吗嗩唢嘆叹嘍喽嘗尝嘩哗噓嘘嚇吓嚐尝嚮向囉罗國国",
    "圍围園园圓圆圖图團团執执堅坚報报場场塊块塵尘墜坠墮堕壓压壞坏壽寿夠够夢梦夥伙奪夺奮奋妝妆妳你媽妈嬌娇學学宮宫實实寧宁審审寫写寬宽寵宠寶宝將将專专尋寻對对屢屡層层",
    "屬属峯峰島岛嶺岭巔巅帥帅師师帳帐帶带幣币幫帮幹干幾几廠厂廢废廣广廳厅張张強强彈弹彎弯彙汇彿佛後后徑径從从復复徹彻恆恒悅悦悶闷惡恶愛爱態态慘惨慮虑慶庆憂忧憊惫憐怜",
    "憑凭憫悯憶忆應应懲惩懶懒懷怀懺忏戀恋戰战戲戏戸户拋抛捨舍捲卷掙挣掛挂採采揚扬換换揮挥損损搖摇搶抢摺折撐撑撫抚擁拥擇择擊击擋挡擔担據据擰拧擺摆擾扰攔拦攜携攝摄敎教",
    "敗败敵敌數数斕斓斷断於于時时晝昼暫暂曆历曇昙曉晓曖暧曠旷曬晒書书會会朧胧東东桿杆條条棄弃棟栋楓枫業业極极構构槍枪樂乐樑梁樓楼標标樣样樹树橋桥機机檯台檻槛櫻樱欄栏",
    "權权欽钦歎叹歡欢歩步歲岁歳岁歴历歷历歸归殘残毀毁氣气氳氲氷冰汙污決决沒没沖冲況况洶汹涼凉淒凄淚泪淨净淵渊淸清淺浅減减渦涡測测湧涌準准溝沟溫温溼湿滄沧滅灭滯滞滲渗",
    "滾滚滿满漁渔漣涟漲涨漸渐潑泼潔洁潛潜潤润澀涩澆浇澗涧濃浓濕湿濘泞濛蒙濟济濤涛濫滥濱滨濺溅濾滤瀉泻瀟潇瀾澜灑洒灘滩灣湾災灾為为烏乌無无煉炼煖暖煙烟煩烦熱热熾炽燈灯",
    "燒烧燙烫燦灿燭烛燼烬爍烁爐炉爛烂爭争爲为爺爷爾尔牀床牆墙牠它牽牵犧牺猶犹獄狱獅狮獎奖獨独獵猎獸兽獻献現现瑪玛環环產产畢毕畫画異异當当疊叠瘋疯療疗癒愈癡痴癢痒發发",
    "盡尽監监盤盘盧卢盪荡眞真眾众睏困睜睁瞞瞒瞭了矇蒙矯矫確确碼码磚砖礙碍礫砾祂他祇只祕秘祿禄禍祸禮礼禱祷種种稱称穀谷積积穩稳窮穷窯窑窺窥竅窍競竞筆笔箋笺箏筝節节範范",
    "築筑簡简簫箫簽签簾帘籌筹籠笼粧妆紀纪約约紅红紋纹納纳紐纽純纯紗纱紙纸級级紛纷細细終终組组絆绊結结絕绝絞绞絡络絢绚給给統统絲丝絶绝綁绑經经綜综綠绿綢绸綫线維维網网",
    "綺绮綻绽綿绵緊紧緋绯緑绿緒绪線线緞缎締缔緣缘編编緩缓緬缅緯纬練练緻致縛缚縫缝縮缩縱纵縷缕總总織织繞绕繡绣繩绳繪绘繫系繭茧繳缴繼继續续纏缠纔才纖纤罰罚罵骂罷罢羅罗",
    "羈羁羣群義义習习聖圣聞闻聯联聰聪聲声職职聽听聾聋肅肃脈脉脫脱脹胀腦脑腫肿腳脚膩腻臉脸臘腊臨临臺台與与興兴舉举舊旧艙舱艦舰艱艰艷艳華华菸烟萬万葉叶著着蒼苍蓋盖蓮莲",
    "蕩荡蕭萧薑姜薔蔷薩萨藉借藍蓝藝艺藥药蘇苏蘋苹蘭兰處处虛虚號号虧亏螞蚂螢萤蟬蝉蟲虫蟻蚁蠟蜡衆众衛卫衝冲衞卫裏里補补裝装裡里製制複复褲裤襪袜襯衬襲袭覆复見见規规視视",
    "親亲覺觉覽览觀观觸触計计訊讯討讨託托記记設设許许訴诉註注詞词試试詩诗話话該该詳详誇夸認认語语誠诚誤误說说説说誰谁課课調调談谈請请諒谅論论諦谛諷讽諾诺謊谎謎谜謐谧",
    "講讲謝谢謠谣謹谨譁哗證证識识譜谱譯译議议護护譽誉讀读變变讓让讚赞豐丰豔艳貓猫貝贝貞贞負负財财貧贫貨货貫贯責责貴贵買买費费貼贴賀贺資资賓宾賜赐賞赏賠赔賢贤賣卖賤贱",
    "質质賬账賭赌賴赖賺赚賽赛贈赠贏赢贖赎趕赶趙赵趨趋跡迹蹟迹躊踌躍跃軀躯車车軌轨軟软較较載载輕轻輝辉輩辈輪轮輯辑輸输轉转辦办辭辞迴回這这連连週周進进遊游運运過过達达",
    "違违遙遥遞递遠远適适遲迟選选遺遗邁迈還还邊边邏逻郵邮鄉乡鄧邓鄭郑鄰邻醜丑醫医釋释釘钉針针鈕钮鈴铃銀银銅铜銘铭銳锐鋪铺鋼钢錄录錘锤錢钱錦锦錯错録录錶表鍊链鍾钟鎖锁",
    "鎮镇鏈链鏡镜鏽锈鐘钟鐵铁鑄铸鑰钥鑽钻锺钟長长門门閃闪閉闭開开閒闲間间閣阁閱阅閲阅闊阔闖闯關关陣阵陰阴陳陈陸陆陽阳階阶際际隨随險险隱隐隻只雖虽雙双雜杂雞鸡離离難难",
    "雲云電电霧雾靈灵靑青靚靓靜静鞦秋韆千韌韧韻韵響响頁页頂顶項项順顺須须預预頑顽頓顿頗颇領领頭头頹颓頻频顆颗題题額额顏颜願愿顛颠類类顧顾顫颤顯显風风颱台颳刮飄飘飛飞",
    "飯饭飲饮飽饱飾饰餅饼養养餓饿餘余館馆馬马駐驻駕驾騎骑騙骗騰腾騷骚驅驱驕骄驗验驚惊髒脏體体髮发鬆松鬍胡鬥斗鬧闹鬱郁魘魇魚鱼魯鲁鮮鲜鯨鲸鳥鸟鳳凤鳴鸣鴉鸦鴛鸳鴦鸯鴨鸭",
    "鴻鸿鴿鸽鵝鹅鵡鹉鶴鹤鷗鸥鷹鹰鸚鹦鹹咸麗丽麥麦麪面麵面麼么麽么黃黄黒黑點点黨党齊齐齒齿齡龄齣出龍龙龜龟"
);

/// Strictly Traditional-only high-frequency Hanzi (zero overlap with Simplified Chinese; excludes
/// contextual/ambiguous Simplified-valid chars like `著`/`乾`/`覆`/`藉`/`夥`/`祇`/`锺`/`瞭`).
const TRAD_ONLY_HANZI: &str = concat!(
    "丟並亂佈佔併來係倆個們値偽傘備傢傳債傷傾僅僱價億儘償優兒兩凍凜別剋剛創劃劇劉劍動務勝勞勢勵勸匯區協卻卽厭厲參叢吶唄問啓啞啟喚喪喬單喲嗆嗎嗩嘆嘍嘗嘩噓嚇嚐嚮囉國圍",
    "園圓圖團執堅報場塊塵墜墮壓壞壽夠夢奪奮妝妳媽嬌學宮實寧審寫寬寵寶將專尋對屢層屬峯島嶺巔帥師帳帶幣幫幹幾廠廢廣廳張強彈彎彙彿後徑從復徹恆悅悶惡愛態慘慮慶憂憊憐憑憫",
    "憶應懲懶懷懺戀戰戲戸拋捨捲掙掛採揚換揮損搖搶摺撐撫擁擇擊擋擔據擰擺擾攔攜攝敎敗敵數斕斷於時晝暫曆曇曉曖曠曬書會朧東桿條棄棟楓業極構槍樂樑樓標樣樹橋機檯檻櫻欄權欽",
    "歎歡歩歲歳歴歷歸殘毀氣氳氷汙決沒沖況洶涼淒淚淨淵淸淺減渦測湧準溝溫溼滄滅滯滲滾滿漁漣漲漸潑潔潛潤澀澆澗濃濕濘濛濟濤濫濱濺濾瀉瀟瀾灑灘灣災為烏無煉煖煙煩熱熾燈燒燙",
    "燦燭燼爍爐爛爭爲爺爾牀牆牠牽犧猶獄獅獎獨獵獸獻現瑪環產畢畫異當疊瘋療癒癡癢發盡監盤盧盪眞眾睏睜瞞矇矯確碼磚礙礫祂祕祿禍禮禱種稱穀積穩窮窯窺竅競筆箋箏節範築簡簫簽",
    "簾籌籠粧紀約紅紋納紐純紗紙級紛細終組絆結絕絞絡絢給統絲絶綁經綜綠綢綫維網綺綻綿緊緋緑緒線緞締緣編緩緬緯練緻縛縫縮縱縷總織繞繡繩繪繫繭繳繼續纏纔纖罰罵罷羅羈羣義習聖",
    "聞聯聰聲職聽聾肅脈脫脹腦腫腳膩臉臘臨臺與興舉舊艙艦艱艷華菸萬葉蒼蓋蓮蕩蕭薑薔薩藍藝藥蘇蘋蘭處虛號虧螞螢蟬蟲蟻蠟衆衛衝衞裏補裝裡製複褲襪襯襲見規視親覺覽觀觸計訊討託",
    "記設許訴註詞試詩話該詳誇認語誠誤說説誰課調談請諒論諦諷諾謊謎謐講謝謠謹譁證識譜譯議護譽讀變讓讚豐豔貓貝貞負財貧貨貫責貴買費貼賀資賓賜賞賠賢賣賤質賬賭賴賺賽贈贏贖",
    "趕趙趨跡蹟躊躍軀車軌軟較載輕輝輩輪輯輸轉辦辭迴這連週進遊運過達違遙遞遠適遲選遺邁還邊邏郵鄉鄧鄭鄰醜醫釋釘針鈕鈴銀銅銘銳鋪鋼錄錘錢錦錯録錶鍊鍾鎖鎮鏈鏡鏽鐘鐵鑄鑰鑽長",
    "門閃閉開閒間閣閱閲闊闖關陣陰陳陸陽階際隨險隱隻雖雙雜雞離難雲電霧靈靑靚靜鞦韆韌韻響頁頂項順須預頑頓頗領頭頹頻顆題額顏願顛類顧顫顯風颱颳飄飛飯飲飽飾餅養餓餘館馬駐駕",
    "騎騙騰騷驅驕驗驚髒體髮鬆鬍鬥鬧鬱魘魚魯鮮鯨鳥鳳鳴鴉鴛鴦鴨鴻鴿鵝鵡鶴鷗鷹鸚鹹麗麥麪麵麼麽黃黒點黨齊齒齡齣龍龜"
);

/// Strictly Simplified-only high-frequency Hanzi (excludes all shared characters like 里/云/余/面/只/后/划/制/丑/松/斗/系/于/台/叶/涌/晒/准/冲/并/赞).
#[cfg(test)]
const SIMP_ONLY_HANZI: &str = concat!(
    "这为们个说时会来对点还进过发动实业开关长问间学经机体爱梦听见无边与从当应让万华国东车书风电龙飞鸟马鱼岁气声灯画广厂压响乐亲头颜题愿类转运连远选际随隐难双灵静页顶项顺须预领额顾显饭饮饰饱养馆驻驾验惊闹鲁鲜鸣凤鸿鹅鹰麦黄党齐齿龄龟",
    "么样总觉记忆泪伤恋怀拥离别终结续绝断残独谁该认识话语诗词试诚诺许诉请变欢温热蓝红绿阳阴雾尘旧归遗错钟镜铁银锁针飘荡满浅渐灭烧灿烂烟烛墙桥楼树樱枫兰苍亿没给约线缘纸细纯单轻软辉辈轮轨载较输赢卖买贵费赏赐负责质败财货倾仅传价优备伪俩偿儿两剧创刘剑刚劝务胜劳势励区医协却厌厉参丛号叹吗唤丧乔围园圆图团圣场块坚报执堕坏够夺奖奋妆妈娇宝审写宽宠寻将专层属岛岭带师帐帮厅张强弹录彻径复忧怜凭惫态惨惩懒戏战择挡挣换扬挥损摇携摄摆扰数敌晓暧暂旷条极构枪标权历毁决况凄凉测减沟沧滚滞渔渗洁潜润湿济涛滥滨溅滤泻洒滩湾乌炼烫争爷尔牵牺犹狱猎兽献现环产毕异叠疯疗痴尽监盘卢睁众瞒矫确码碍礼祷种称积稳穷窑窥窍竞笔筑筹签简箫笼纪纷级纳纽组绊络统丝综维网紧绪缔编缓缅纬练缚缝缩纵织绕绘绳茧缴继缠罗罚罢羁义习闻联聪职肃脉脱胀脑肿脚脸腊腻腾临举兴舱舰艰艺节盖莲药苏处虚亏虫萤蝉蜡卫补装裤衬袭规视览观触计讯讨设详误课调谈谅论谛谜谢谣谨证谱译议护誉读贞贫贯贴贺资宾赔贤赖赚赛赠赎赶赵趋迹跃躯辑办辞达违遥适逻乡邻郑释铃铜铭锐锦钢钱链镇钥门闪闭闲阁阅闯陈阵阶陆险顽顿颇频颗颠颤饿饼骄骚驱鲸鸦鸽鹤鸥讲"
);

static TRAD_TO_SIMP_MAP: Lazy<HashMap<char, char>> = Lazy::new(|| {
    let mut map = HashMap::with_capacity(1024);
    let mut it = TRAD_TO_SIMP_PAIRS_STR.chars();
    while let (Some(t), Some(s)) = (it.next(), it.next()) {
        map.insert(t, s);
    }
    map
});

static TRAD_ONLY_SET: Lazy<std::collections::HashSet<char>> =
    Lazy::new(|| TRAD_ONLY_HANZI.chars().collect());

#[cfg(test)]
static SIMP_ONLY_SET: Lazy<std::collections::HashSet<char>> =
    Lazy::new(|| SIMP_ONLY_HANZI.chars().collect());

#[inline]
fn is_hanzi_char(c: char) -> bool {
    matches!(
        c as u32,
        0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF | 0x20000..=0x2FA1F
    )
}

#[inline]
fn is_kana_char(c: char) -> bool {
    matches!(
        c as u32,
        0x3040..=0x30FF | 0x31F0..=0x31FF | 0xFF65..=0xFF9F
    )
}

#[inline]
fn is_hangul_char(c: char) -> bool {
    matches!(
        c as u32,
        0x1100..=0x11FF | 0x3130..=0x318F | 0xA960..=0xA97F | 0xAC00..=0xD7FF
    )
}

fn is_trad_zh_lang_tag(lang: &str) -> bool {
    let norm = lang.trim().to_ascii_lowercase().replace('_', "-");
    norm == "zh-hant"
        || norm.starts_with("zh-hant-")
        || norm == "zh-tw"
        || norm.starts_with("zh-tw-")
        || norm == "zh-hk"
        || norm.starts_with("zh-hk-")
        || norm == "zh-mo"
        || norm.starts_with("zh-mo-")
        || norm == "yue-hant"
        || norm.starts_with("yue-hant-")
}

fn is_ja_or_ko_lang_tag(lang: &str) -> bool {
    let norm = lang.trim().to_ascii_lowercase().replace('_', "-");
    norm == "ja"
        || norm.starts_with("ja-")
        || norm == "jp"
        || norm.starts_with("jp-")
        || norm == "ko"
        || norm.starts_with("ko-")
        || norm == "kr"
        || norm.starts_with("kr-")
}

/// Deterministic, O(1) Traditional -> Simplified character mapping covering 865 common
/// Mandopop/Cantopop/Taiwanese/HK characters and Kangxi/regional variants.
#[inline]
pub fn trad_to_simp_char(c: char) -> char {
    if !is_hanzi_char(c) {
        return c;
    }
    TRAD_TO_SIMP_MAP.get(&c).copied().unwrap_or(c)
}

#[cfg(target_os = "windows")]
fn win32_trad_to_simp(text: &str) -> Option<String> {
    use windows::core::w;
    use windows::Win32::Foundation::LPARAM;
    use windows::Win32::Globalization::{LCMapStringEx, LCMAP_SIMPLIFIED_CHINESE};

    if text.is_empty() || !text.chars().any(is_hanzi_char) {
        return None;
    }
    let src: Vec<u16> = text.encode_utf16().collect();
    if src.is_empty() || src.len() > (i32::MAX as usize) / 2 {
        return None;
    }
    let needed = unsafe {
        LCMapStringEx(
            w!("zh-CN"),
            LCMAP_SIMPLIFIED_CHINESE,
            &src,
            None,
            None,
            None,
            LPARAM(0),
        )
    };
    if needed <= 0 {
        return None;
    }
    let mut dst = vec![0u16; needed as usize];
    let written = unsafe {
        LCMapStringEx(
            w!("zh-CN"),
            LCMAP_SIMPLIFIED_CHINESE,
            &src,
            Some(&mut dst),
            None,
            None,
            LPARAM(0),
        )
    };
    if written <= 0 {
        return None;
    }
    dst.truncate(written as usize);
    Some(String::from_utf16_lossy(&dst))
}

/// Converts Traditional Chinese Hanzi in `text` to canonical Simplified Chinese.
///
/// On Windows, leverages Win32 `LCMapStringEx("zh-CN", LCMAP_SIMPLIFIED_CHINESE)` for full
/// Unicode Traditional Hanzi coverage (~2,800+ characters) followed by `trad_to_simp_char`
/// to canonicalize HK/TW/Cantopop variants (`麼/麽->么`, `鍾/锺->钟`, `藉->借`, `蹟->迹`,
/// `菸->烟`, `覆->复`, `乾->干`, `癒->愈`, `譁->哗`, `牠->它`, `祂->他`, `摺->折`, etc.).
/// Falls back seamlessly to `trad_to_simp_char` on non-Windows targets.
pub fn trad_to_simp(text: &str) -> String {
    if !text.chars().any(is_hanzi_char) {
        return text.to_string();
    }
    #[cfg(target_os = "windows")]
    if let Some(mapped) = win32_trad_to_simp(text) {
        return mapped.chars().map(trad_to_simp_char).collect();
    }
    text.chars().map(trad_to_simp_char).collect()
}

struct NormalizedCompareText {
    chars: Vec<char>,
    hanzi: Vec<char>,
    kana_count: usize,
    hangul_count: usize,
    latin_count: usize,
}

#[inline]
fn fold_fullwidth_alnum(c: char) -> char {
    match c as u32 {
        0xFF10..=0xFF19 => char::from_u32(('0' as u32) + (c as u32 - 0xFF10)).unwrap_or(c),
        0xFF21..=0xFF3A => char::from_u32(('a' as u32) + (c as u32 - 0xFF21)).unwrap_or(c),
        0xFF41..=0xFF5A => char::from_u32(('a' as u32) + (c as u32 - 0xFF41)).unwrap_or(c),
        _ => c,
    }
}

fn normalize_for_trad_zh_compare(text: &str) -> NormalizedCompareText {
    let mut simp = trad_to_simp(text);
    // Minimal canonical HK/TW <-> Mainland spelling equivalences after char simplification
    if simp.contains("甚么") {
        simp = simp.replace("甚么", "什么");
    }
    if simp.contains("彷佛") {
        simp = simp.replace("彷佛", "仿佛");
    }

    let mut chars = Vec::with_capacity(simp.chars().count());
    let mut hanzi = Vec::new();
    let mut kana_count = 0usize;
    let mut hangul_count = 0usize;
    let mut latin_count = 0usize;

    for raw_ch in simp.chars() {
        let c = fold_fullwidth_alnum(raw_ch);
        if is_hanzi_char(c) {
            chars.push(c);
            hanzi.push(c);
        } else if is_kana_char(c) {
            chars.push(c);
            kana_count += 1;
        } else if is_hangul_char(c) {
            chars.push(c);
            hangul_count += 1;
        } else if c.is_alphabetic() {
            for lc in c.to_lowercase() {
                chars.push(lc);
                latin_count += 1;
            }
        } else if c.is_ascii_digit() || c.is_numeric() {
            chars.push(c);
        }
    }

    NormalizedCompareText {
        chars,
        hanzi,
        kana_count,
        hangul_count,
        latin_count,
    }
}

/// Exact O(min(m, n))-space Longest Common Subsequence length for lyric comparison,
/// with a multiset fallback guard for abnormally long (> 256-char) lines.
fn lcs_len(a: &[char], b: &[char]) -> usize {
    if a.is_empty() || b.is_empty() {
        return 0;
    }
    if a == b {
        return a.len();
    }
    let (short, long) = if a.len() <= b.len() { (a, b) } else { (b, a) };
    if short.len().saturating_mul(long.len()) > 65_536 {
        let mut counts: HashMap<char, usize> = HashMap::with_capacity(short.len());
        for &ch in short {
            *counts.entry(ch).or_insert(0) += 1;
        }
        let mut overlap = 0usize;
        for &ch in long {
            if let Some(cnt) = counts.get_mut(&ch) {
                if *cnt > 0 {
                    *cnt -= 1;
                    overlap += 1;
                }
            }
        }
        return overlap;
    }
    let mut prev = vec![0usize; short.len() + 1];
    let mut curr = vec![0usize; short.len() + 1];
    for &lc in long {
        curr[0] = 0;
        for (j, &sc) in short.iter().enumerate() {
            curr[j + 1] = if lc == sc {
                prev[j] + 1
            } else {
                prev[j + 1].max(curr[j])
            };
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    prev[short.len()]
}

/// Counts Hanzi characters in `orig` that actually underwent a Traditional -> Simplified
/// transformation into `tr` (even for contextual characters like `著 -> 着` or rare Hanzi
/// mapped via Win32 NLS), while returning `0` when an identical character stays unchanged
/// (e.g. Simplified `"著名"` -> `"著名"`).
fn count_trad_to_simp_diffs(orig: &str, tr: &str) -> usize {
    let orig_simp = trad_to_simp(orig);
    let mut orig_counts: HashMap<char, usize> = HashMap::new();
    let mut tr_counts: HashMap<char, usize> = HashMap::new();
    for ch in orig.chars().filter(|&c| is_hanzi_char(c)) {
        *orig_counts.entry(ch).or_insert(0) += 1;
    }
    for ch in tr.chars().filter(|&c| is_hanzi_char(c)) {
        *tr_counts.entry(ch).or_insert(0) += 1;
    }
    let mut seen: std::collections::HashSet<char> = std::collections::HashSet::new();
    let mut diffs = 0usize;
    if orig.chars().count() == orig_simp.chars().count() {
        for (o_ch, s_ch) in orig.chars().zip(orig_simp.chars()) {
            if o_ch != s_ch && is_hanzi_char(o_ch) && is_hanzi_char(s_ch) && seen.insert(o_ch) {
                let o_cnt = orig_counts.get(&o_ch).copied().unwrap_or(0);
                let t_cnt = tr_counts.get(&o_ch).copied().unwrap_or(0);
                if o_cnt > t_cnt && tr_counts.contains_key(&s_ch) {
                    diffs += o_cnt - t_cnt;
                }
            }
        }
    } else {
        for o_ch in orig.chars().filter(|&c| is_hanzi_char(c)) {
            let s_ch = trad_to_simp_char(o_ch);
            if o_ch != s_ch && seen.insert(o_ch) {
                let o_cnt = orig_counts.get(&o_ch).copied().unwrap_or(0);
                let t_cnt = tr_counts.get(&o_ch).copied().unwrap_or(0);
                if o_cnt > t_cnt && tr_counts.contains_key(&s_ch) {
                    diffs += o_cnt - t_cnt;
                }
            }
        }
    }
    diffs
}

/// Pure per-line detector returning `true` when `translation` is merely a redundant
/// Traditional-Chinese -> Simplified-Chinese conversion (or identical Chinese echo) of `original`.
///
/// Works cleanly on:
/// - Pure Traditional Chinese -> Simplified Chinese lines (`"這世界那麼多人"` / `"这世界那么多人"`),
/// - Mostly shared CJK lines with only 1–2 Traditional chars (`"我愛你"` / `"我爱你"`),
/// - Mixed Traditional Chinese + English lines regardless of English-to-Hanzi ratio
///   (`"I love you forever 我愛妳"` / `"I love you forever 我爱你"`),
/// - HK/TW orthographic variants (`"為甚麼"` / `"为什么"`, `"彷彿"` / `"仿佛"`, `"看著妳"` / `"看着你"`),
/// - Redundant Chinese echoes where English ad-libs/parentheticals were omitted without translating them.
///
/// Guarantees ZERO false positives on:
/// - Japanese lines (any Hiragana/Katakana present),
/// - Korean lines (any Hangul present),
/// - English-only lines translated into Chinese (`original` has 0 Hanzi),
/// - Mixed Trad-ZH + English lines whose English words WERE genuinely translated into new Chinese Hanzi
///   (`"Baby don't cry 今夜我想妳"` / `"宝贝别哭 今夜我想你"`),
/// - English / Pinyin / Jyutping / Zhuyin translations of Chinese lines (`translation` has 0 Hanzi),
/// - Genuine Cantonese -> Mandarin semantic translations (`"點解你會唔開心"` / `"为什么你会不开心"`).
pub fn is_redundant_trad_zh_line_translation(original: &str, translation: &str) -> bool {
    let orig_trim = original.trim();
    let tr_trim = translation.trim();
    if orig_trim.is_empty() || tr_trim.is_empty() {
        return false;
    }

    let n_orig = normalize_for_trad_zh_compare(orig_trim);
    let n_tr = normalize_for_trad_zh_compare(tr_trim);

    // Both original and translation must contain Hanzi.
    if n_orig.hanzi.is_empty() || n_tr.hanzi.is_empty() {
        return false;
    }

    // Strict Japanese Kana & Korean Hangul guard.
    if n_orig.kana_count > 0
        || n_orig.hangul_count > 0
        || n_tr.kana_count > 0
        || n_tr.hangul_count > 0
    {
        return false;
    }

    // Fast path: 100% identical after Traditional->Simplified + punctuation/width/case normalization.
    if n_orig.chars == n_tr.chars {
        return true;
    }

    let max_all = n_orig.chars.len().max(n_tr.chars.len());
    let lcs_all = lcs_len(&n_orig.chars, &n_tr.chars);
    let max_hanzi = n_orig.hanzi.len().max(n_tr.hanzi.len());
    let lcs_hanzi = lcs_len(&n_orig.hanzi, &n_tr.hanzi);
    let tr_new_hanzi = n_tr.hanzi.len().saturating_sub(lcs_hanzi);

    // Foreign-word-translated guard: if original contained English/Latin words (>= 2 letters)
    // that were dropped/replaced in translation AND translation introduced new Hanzi not in
    // original, the foreign phrase was genuinely translated -> keep!
    if n_orig.latin_count >= 2
        && n_tr.latin_count + 2 <= n_orig.latin_count
        && tr_new_hanzi >= 1
    {
        return false;
    }

    // High-similarity near-match (>= 85% LCS on both full normalized text and Hanzi)
    if max_all > 0 && lcs_all * 100 >= max_all * 85 && lcs_hanzi * 100 >= max_hanzi * 85 {
        return true;
    }

    // Pure Hanzi mirror where English ad-libs or repeated parentheticals were simply dropped
    // without translating them (`tr_new_hanzi == 0 && n_tr.latin_count == 0`).
    if n_tr.latin_count == 0 && tr_new_hanzi == 0 && n_tr.hanzi.len() >= 2 {
        if lcs_hanzi * 100 >= n_orig.hanzi.len() * 85 {
            return true;
        }
        if n_tr.hanzi.len() >= 4
            && lcs_hanzi * 100 >= n_orig.hanzi.len() * 55
            && (orig_trim.contains('(') || orig_trim.contains('（'))
        {
            return true;
        }
    }

    false
}

/// Precomputed song-level and per-line Traditional Chinese redundant translation filter.
///
/// Compute once per track/layout rebuild via `TradZhTranslationFilter::analyze(lyrics)` in O(L),
/// then query `filter.hide_all` (song-level auto-hide) or `filter.should_hide_line(line)`
/// (O(line_len) per-line suppression for mixed bilingual songs).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TradZhTranslationFilter {
    /// True when the entire track's translation track is redundant Trad->Simp (matches
    /// `has_redundant_trad_zh_translation`).
    pub hide_all: bool,
    /// True when at least one non-credit line in the track should have its redundant Trad->Simp
    /// translation hidden (true whenever `hide_all` is true, AND true for mixed bilingual tracks
    /// where English/foreign lines have real Chinese translations while Trad-ZH lines only have
    /// redundant Simp-ZH mirrors).
    pub hide_redundant_lines: bool,
    song_is_ja_or_ko: bool,
}

impl TradZhTranslationFilter {
    /// Analyzes `lyrics` in a single O(L) pass to produce both song-level (`hide_all`) and
    /// line-level (`hide_redundant_lines` / `should_hide_line`) decisions.
    pub fn analyze(lyrics: &ParsedLyrics) -> Self {
        let trad_set = &*TRAD_ONLY_SET;

        let mut song_orig_hanzi = 0usize;
        let mut song_orig_kana = 0usize;
        let mut song_orig_hangul = 0usize;
        let mut song_trad_only_chars = 0usize;
        let mut song_trad_to_simp_diffs = 0usize;

        let mut redundant_zh_lines = 0usize;
        let mut strong_trad_zh_redundant_lines = 0usize;
        let mut genuine_foreign_to_zh_lines = 0usize;
        let mut other_non_redundant_lines = 0usize;

        for line in &lyrics.lines {
            let orig = line.text.trim();
            if orig.is_empty() || is_credit_or_meta_line(orig) {
                continue;
            }
            let mut line_has_trad_only = false;
            for ch in orig.chars() {
                if is_hanzi_char(ch) {
                    song_orig_hanzi += 1;
                    if trad_set.contains(&ch) {
                        song_trad_only_chars += 1;
                        line_has_trad_only = true;
                    }
                } else if is_kana_char(ch) {
                    song_orig_kana += 1;
                } else if is_hangul_char(ch) {
                    song_orig_hangul += 1;
                }
            }

            let Some(ref tr_raw) = line.translation else {
                continue;
            };
            let tr = tr_raw.trim();
            if tr.is_empty() || is_credit_or_meta_line(tr) {
                continue;
            }

            if is_redundant_trad_zh_line_translation(orig, tr) {
                redundant_zh_lines += 1;
                let diffs = count_trad_to_simp_diffs(orig, tr);
                song_trad_to_simp_diffs += diffs;
                if (line_has_trad_only || diffs > 0)
                    && orig.chars().filter(|&c| is_hanzi_char(c)).count() >= 6
                {
                    strong_trad_zh_redundant_lines += 1;
                }
                continue;
            }

            let n_orig = normalize_for_trad_zh_compare(orig);
            let n_tr = normalize_for_trad_zh_compare(tr);
            if n_orig.chars.is_empty() || n_tr.chars.is_empty() {
                continue;
            }

            // Untranslated verbatim/near-verbatim non-Hanzi echo (e.g. `"Oh yeah yeah"` ->
            // `"Oh yeah yeah"`): adds zero translation value, so do not penalize song-level hide.
            if n_orig.hanzi.is_empty()
                && n_tr.hanzi.is_empty()
                && n_orig.kana_count == 0
                && n_orig.hangul_count == 0
                && n_tr.kana_count == 0
                && n_tr.hangul_count == 0
            {
                let max_len = n_orig.chars.len().max(n_tr.chars.len());
                if max_len > 0 && lcs_len(&n_orig.chars, &n_tr.chars) * 100 >= max_len * 75 {
                    continue;
                }
            }

            // Genuine foreign-language -> Chinese translation (English/Japanese/Korean -> Chinese,
            // or a mixed line whose English portion was genuinely translated into Chinese).
            let foreign_orig_letters = n_orig.latin_count + n_orig.kana_count + n_orig.hangul_count;
            let is_genuine_foreign_to_zh = !n_tr.hanzi.is_empty()
                && n_tr.kana_count == 0
                && n_tr.hangul_count == 0
                && ((n_orig.hanzi.is_empty() && foreign_orig_letters >= 2)
                    || n_orig.kana_count > 0
                    || n_orig.hangul_count > 0
                    || (n_orig.latin_count >= 2 && n_tr.latin_count + 2 <= n_orig.latin_count));

            if is_genuine_foreign_to_zh {
                genuine_foreign_to_zh_lines += 1;
            } else {
                other_non_redundant_lines += 1;
            }
        }

        if song_orig_hanzi == 0 || redundant_zh_lines == 0 {
            return Self::default();
        }

        let lang_is_trad = lyrics
            .source_lang
            .as_deref()
            .is_some_and(is_trad_zh_lang_tag);
        let lang_is_ja_or_ko = lyrics
            .source_lang
            .as_deref()
            .is_some_and(is_ja_or_ko_lang_tag);
        let song_is_ja_or_ko = lang_is_ja_or_ko
            || song_orig_kana * 10 >= song_orig_hanzi.max(1)
            || song_orig_hangul * 10 >= song_orig_hanzi.max(1);
        let has_trad_signal =
            lang_is_trad || song_trad_only_chars > 0 || song_trad_to_simp_diffs > 0;

        if !has_trad_signal {
            return Self {
                hide_all: false,
                hide_redundant_lines: false,
                song_is_ja_or_ko,
            };
        }

        if song_is_ja_or_ko {
            return Self {
                hide_all: false,
                hide_redundant_lines: strong_trad_zh_redundant_lines > 0,
                song_is_ja_or_ko: true,
            };
        }

        let substantive_lines = redundant_zh_lines + other_non_redundant_lines;
        let hide_all = genuine_foreign_to_zh_lines == 0
            && substantive_lines > 0
            && redundant_zh_lines * 100 >= substantive_lines * 75;

        Self {
            hide_all,
            hide_redundant_lines: true,
            song_is_ja_or_ko: false,
        }
    }

    /// Returns `true` if `line.translation` should be auto-hidden when
    /// `auto_hide_trad_zh_translation` is enabled (and not manually overridden).
    #[inline]
    pub fn should_hide_line(&self, line: &LyricLine) -> bool {
        let Some(ref tr_raw) = line.translation else {
            return false;
        };
        let tr = tr_raw.trim();
        if tr.is_empty() {
            return false;
        }
        if self.hide_all {
            return true;
        }
        if !self.hide_redundant_lines {
            return false;
        }
        let orig = line.text.trim();
        if orig.is_empty() || !is_redundant_trad_zh_line_translation(orig, tr) {
            return false;
        }
        if self.song_is_ja_or_ko {
            let has_trad = orig.chars().any(|c| TRAD_ONLY_SET.contains(&c))
                || count_trad_to_simp_diffs(orig, tr) > 0;
            return has_trad && orig.chars().filter(|&c| is_hanzi_char(c)).count() >= 6;
        }
        true
    }
}

/// Detects whether the entire translation track of `lyrics` is a redundant
/// Traditional-Chinese -> Simplified-Chinese conversion (e.g. Cantopop / Taiwanese Mandopop,
/// mixed Traditional + Simplified Chinese, or Traditional Chinese + untranslated/echoed English
/// pop tracks whose translation merely mirrors the Chinese lines in Simplified Hanzi).
///
/// Guarantees:
/// - Ignores songwriter/production credit lines (`作詞：` / `作曲：`).
/// - Handles mixed Trad-ZH + English tracks (even when Hanzi < 45% of letters!) when English
///   lines are untranslated or echoed verbatim.
/// - Handles mixed Trad-ZH + Simp-ZH tracks and mostly-shared CJK tracks with even 1 Trad char.
/// - Returns `false` for bilingual tracks where English/Japanese/Korean lines have genuine Chinese
///   translations (so whole-track translations stay ON while `TradZhTranslationFilter::should_hide_line`
///   / `is_redundant_trad_zh_line_translation` selectively hides ONLY the redundant Trad->Simp lines).
/// - Returns `false` for Japanese, Korean, English, Trad-ZH->English, Pinyin/Jyutping, genuine
///   Cantonese->Mandarin semantic translations, and pure Simplified Chinese tracks.
pub fn has_redundant_trad_zh_translation(lyrics: &ParsedLyrics) -> bool {
    TradZhTranslationFilter::analyze(lyrics).hide_all
}

#[cfg(test)]
mod local_and_bili_lyrics_tests {
    use super::*;

    #[test]
    fn sidecar_lyrics_reads_lrc_and_prefers_ttml_and_registers_path() {
        let dir = std::env::temp_dir().join(format!(
            "am_light_sidecar_lyr_{}",
            std::process::id()
        ));
        let _ = std::fs::create_dir_all(&dir);
        let audio = dir.join("night_rain.flac");
        let lrc = dir.join("night_rain.lrc");
        let ttml = dir.join("night_rain.ttml");
        let _ = std::fs::write(&audio, b"fLaC");
        let _ = std::fs::write(&lrc, "[00:01.00]First line\n[00:05.00]Second line\n");

        register_local_track_path("local:test_sidecar_01", audio.clone());
        assert_eq!(
            lookup_local_track_path("local:test_sidecar_01"),
            Some(audio.clone())
        );

        let parsed_lrc =
            parse_sidecar_lyrics_for_audio_path(&audio).expect("sidecar .lrc must parse");
        assert_eq!(parsed_lrc.lines.len(), 2);
        assert_eq!(parsed_lrc.lines[0].text, "First line");

        // Adding a sibling `.ttml` should take precedence over `.lrc`
        let sample_ttml = r#"<tt xmlns="http://www.w3.org/ns/ttml"><body><div><p begin="00:01.000" end="00:04.000"><span begin="00:01.000" end="00:02.000">Hello </span><span begin="00:02.000" end="00:04.000">World</span></p></div></body></tt>"#;
        let _ = std::fs::write(&ttml, sample_ttml);
        let parsed_ttml =
            parse_sidecar_lyrics_for_audio_path(&audio).expect("sidecar .ttml must parse");
        assert!(parsed_ttml.is_syllable_synced);
        assert!(parsed_ttml.source_name.contains("TTML"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bili_non_music_audio_filter_matches_asmr_and_allows_songs() {
        assert!(is_non_music_bili_audio("【ASMR】超解压掏耳朵助眠触发音", ""));
        assert!(is_non_music_bili_audio("雷雨白噪音 3小时无人声环境音", ""));
        assert!(is_non_music_bili_audio("P1 第一章", "深夜电台睡前故事有声书"));
        assert!(is_non_music_bili_audio("科技播客 Vol.42", ""));
        assert!(!is_non_music_bili_audio("晴天", "周杰伦音乐合集"));
        assert!(!is_non_music_bili_audio("稻香 (4K Hi-Res)", "音乐区热门"));
    }
}

#[cfg(test)]
mod bg_vocal_blur_regression_tests {
    use super::*;

    #[test]
    fn ttml_bg_vocal_extends_end_sec_and_stays_unblurred_after_main_finishes() {
        let ttml = r#"<?xml version="1.0" encoding="UTF-8"?>
        <tt xmlns="http://www.w3.org/ns/ttml" xmlns:ttm="http://www.w3.org/ns/ttml#metadata">
          <body>
            <div>
              <p begin="00:10.000" end="00:13.000">
                <span begin="00:10.000" end="00:11.500">Main</span> <span begin="00:11.500" end="00:13.000">vocal</span>
                <span ttm:role="x-bg"><span begin="00:12.500" end="00:14.200">(echo</span> <span begin="00:14.200" end="00:16.000">part)</span></span>
              </p>
              <p begin="00:13.500" end="00:17.000">
                <span begin="00:13.500" end="00:15.200">Next</span> <span begin="00:15.200" end="00:17.000">main line</span>
              </p>
            </div>
          </body>
        </tt>"#;

        let parsed = parse_ttml_lyrics(ttml, "Apple Music TTML").expect("parse ttml");
        assert_eq!(parsed.lines.len(), 2);
        let l0 = &parsed.lines[0];
        assert_eq!(l0.text, "Main vocal");
        assert_eq!(l0.bg_text.as_deref(), Some("(echo part)"));
        assert!((l0.start_sec - 10.0).abs() < 1e-6);
        assert!(
            (l0.main_end_sec() - 13.0).abs() < 1e-6,
            "main_end_sec must stay at 13.0s, got {}",
            l0.main_end_sec()
        );
        assert!(
            (l0.vocal_end_sec() - 16.0).abs() < 1e-6 && (l0.end_sec - 16.0).abs() < 1e-6,
            "attached x-bg ending at 16.0s must extend line vocal_end_sec/end_sec to 16.0s (end={}, vocal_end={})",
            l0.end_sec,
            l0.vocal_end_sec()
        );
        assert_eq!(l0.bg_time_range(), Some((12.5, 16.0)));
        assert!(l0.is_bg_active_at(14.5));
        assert!(!l0.is_bg_active_at(16.5));

        let mut anim = LyricsAnimator::default();
        anim.bind_lyrics("test:bg_blur", &parsed);

        // Simulate smooth playback from 10.5s -> 14.5s (main ends at 13.0s, next main starts at 13.5s, bg sings until 16.0s)
        let mut t = 10.5;
        while t <= 14.501 {
            anim.step(&parsed, t, 760.0, 1.0 / 60.0);
            t += 1.0 / 60.0;
        }
        assert!(
            anim.is_line_selected(0),
            "Line 0 must remain active at t=14.5s while its attached bg vocal is still singing (12.5..16.0s)"
        );
        assert_eq!(
            anim.line_states[0].blur_spring.target, 0.0,
            "Line 0 blur target must remain 0.0 at t=14.5s"
        );
        assert!(
            anim.line_states[0].blur_spring.value <= 1e-3,
            "Line 0 must remain completely unblurred at t=14.5s, got {}",
            anim.line_states[0].blur_spring.value
        );
        assert!(
            anim.line_states[0].active_blend.value > 0.95,
            "Line 0 active_blend must remain bright at t=14.5s, got {}",
            anim.line_states[0].active_blend.value
        );
        assert!(
            anim.line_states[0]
                .bg_char_lifts
                .iter()
                .any(|sp| sp.value < -0.5),
            "Line 0 bg vocal units must actively lift while singing at t=14.5s"
        );
        // Progressive word-by-word highlight on bg units at t_sweep = 14.6s
        let bg_units = l0.bg_units_for_mode(true);
        assert_eq!(bg_units.len(), 2);
        assert!(bg_units[0].sweep_progress(14.6) >= 0.99);
        let second_bg_prog = bg_units[1].sweep_progress(14.6);
        assert!(
            second_bg_prog > 0.15 && second_bg_prog < 0.85,
            "second bg word '(part)' must be mid-sweep at 14.6s, got {second_bg_prog}"
        );

        // Next main line (Line 1) is simultaneously active & owns the focal scroll anchor
        assert!(anim.is_line_selected(1));
        assert_eq!(anim.primary_active_idx, Some(0));
        assert_eq!(anim.anchor_idx(), 1);
        assert_eq!(anim.line_states[1].blur_spring.target, 0.0);

        // Frame-1 / resize height backfill during trailing x-bg handoff must snap to `anchor_idx` (Line 1),
        // NOT bounce back to `primary_active_idx` (Line 0)!
        anim.line_states[0].measured_height = 110.0;
        anim.line_states[1].measured_height = 68.0;
        anim.snap_y_layout_to_measured_heights(760.0);
        let expected_focal_y = (760.0_f32 * 0.24).clamp(68.0, 380.0);
        assert!(
            (anim.line_states[1].y_spring.value - expected_focal_y).abs() < 0.5,
            "snap_y_layout_to_measured_heights must anchor Line 1 at focal_y={expected_focal_y}, got {}",
            anim.line_states[1].y_spring.value
        );
        assert!(
            anim.line_states[0].y_spring.value < anim.line_states[1].y_spring.value,
            "Line 0 must remain stacked cleanly above anchored Line 1 after height snap"
        );

        // Advance past bg_end (16.0s) to t=16.5s -> Line 0 must cleanly transition to normal past-line blur/dim!
        while t <= 16.501 {
            anim.step(&parsed, t, 760.0, 1.0 / 60.0);
            t += 1.0 / 60.0;
        }
        assert!(
            !anim.is_line_selected(0),
            "Line 0 must deselect once its bg vocal finishes at 16.0s"
        );
        assert_eq!(anim.line_states[0].active_blend.target, 0.0);
        assert!(
            anim.line_states[0].blur_spring.target >= 1.5,
            "Line 0 must transition to normal past-line depth-of-field blur after 16.0s (got target={})",
            anim.line_states[0].blur_spring.target
        );
        assert!(
            anim.line_states[0].blur_spring.value > 1.0,
            "Line 0 blur_spring should smoothly ramp up by t=16.5s (got value={})",
            anim.line_states[0].blur_spring.value
        );
        assert!(anim.is_line_selected(1));
    }

    #[test]
    fn bg_vocal_stays_unblurred_under_three_way_overlap_and_legacy_unextended_end_sec() {
        // Construct a 3-line track where Line 0 has RAW `end_sec = 13.0` (simulating legacy cache or
        // external construction without parser extension), bg vocal `12.5..16.0`, Line 1 `13.5..15.6`,
        // and Line 2 `15.0..18.0` so all three overlap at t=15.2s!
        let main0_syls = vec![LyricSyllable {
            text: "Main zero".to_string(),
            start_sec: 10.0,
            end_sec: 13.0,
            utf16_start: 0,
            utf16_len: 9,
            is_sustained: false,
            is_explicit_emphasis: false,
        }];
        let bg0_syls = vec![
            LyricSyllable {
                text: "(hold ".to_string(),
                start_sec: 12.5,
                end_sec: 14.3,
                utf16_start: 0,
                utf16_len: 6,
                is_sustained: false,
                is_explicit_emphasis: false,
            },
            LyricSyllable {
                text: "on)".to_string(),
                start_sec: 14.3,
                end_sec: 16.0,
                utf16_start: 6,
                utf16_len: 3,
                is_sustained: false,
                is_explicit_emphasis: false,
            },
        ];
        let mk_simple = |txt: &str, s: f64, e: f64| {
            let syls = vec![LyricSyllable {
                text: txt.to_string(),
                start_sec: s,
                end_sec: e,
                utf16_start: 0,
                utf16_len: txt.encode_utf16().count() as u32,
                is_sustained: false,
                is_explicit_emphasis: false,
            }];
            let wc = build_word_cjk_units_from_syllables(&syls);
            let ch = build_char_units_from_syllables(&syls);
            LyricLine {
                start_sec: s,
                end_sec: e,
                language: None,
                language_spans: Vec::new(),
                translation_language: None,
                text: txt.to_string(),
                syllables: syls,
                word_cjk_units: wc,
                char_units: ch,
                has_word_sync: true,
                bg_text: None,
                bg_syllables: Vec::new(),
                bg_word_cjk_units: Vec::new(),
                bg_char_units: Vec::new(),
                translation: None,
                romaji: None,
                is_duet_secondary: false,
                is_rtl: false,
            }
        };
        let l0 = LyricLine {
            start_sec: 10.0,
            end_sec: 13.0, // intentionally NOT extended!
            language: None,
            language_spans: Vec::new(),
            translation_language: None,
            text: "Main zero".to_string(),
            word_cjk_units: build_word_cjk_units_from_syllables(&main0_syls),
            char_units: build_char_units_from_syllables(&main0_syls),
            syllables: main0_syls,
            has_word_sync: true,
            bg_text: Some("(hold on)".to_string()),
            bg_word_cjk_units: build_word_cjk_units_from_syllables(&bg0_syls),
            bg_char_units: build_char_units_from_syllables(&bg0_syls),
            bg_syllables: bg0_syls,
            translation: None,
            romaji: None,
            is_duet_secondary: false,
            is_rtl: false,
        };
        let lyrics = ParsedLyrics {
            source_name: "Legacy Cache TTML".to_string(),
            is_syllable_synced: true,
            lines: vec![
                l0,
                mk_simple("Overlap one", 13.5, 15.6),
                mk_simple("Overlap two", 15.0, 18.0),
            ],
            songwriters: Vec::new(),
            source_lang: None,
        };

        let mut anim = LyricsAnimator::default();
        anim.bind_lyrics("test:bg_3way", &lyrics);
        let mut t = 11.0;
        while t <= 15.201 {
            anim.step(&lyrics, t, 760.0, 1.0 / 60.0);
            if t >= 13.0 {
                assert!(
                    anim.is_line_selected(0) && anim.line_states[0].blur_spring.target == 0.0,
                    "Line 0 must never blur while bg vocal sings at t={t:.2}s"
                );
            }
            t += 1.0 / 60.0;
        }
        // At t=15.2s, all 3 lines overlap: Line 0 STILL stays active & sharp (blur == 0.0)!
        assert!(anim.line_states[0].blur_spring.value <= 1e-3);
        assert!(anim.is_line_selected(1));
        assert!(anim.is_line_selected(2));

        // Once bg vocal ends (t=16.5s), Line 0 blurs cleanly!
        while t <= 16.501 {
            anim.step(&lyrics, t, 760.0, 1.0 / 60.0);
            t += 1.0 / 60.0;
        }
        assert!(!anim.is_line_selected(0));
        assert!(anim.line_states[0].blur_spring.target > 1.5);
        assert!(anim.line_states[0].blur_spring.value > 1.0);
    }

    #[test]
    fn ttml_direct_timed_xbg_multiple_xbg_and_relative_bg_timestamps() {
        let ttml = r#"<?xml version="1.0" encoding="UTF-8"?>
        <tt xmlns="http://www.w3.org/ns/ttml" xmlns:ttm="http://www.w3.org/ns/ttml#metadata">
          <body>
            <div>
              <p begin="00:10.000" end="00:13.000">
                <span begin="00:10.000" end="00:13.000">Direct bg</span>
                <span ttm:role="x-bg" begin="00:12.500" end="00:16.000">(direct echo)</span>
              </p>
              <p begin="00:20.000" end="00:23.000">
                <span begin="00:00.000" end="00:03.000">Relative main</span>
                <span ttm:role="x-bg">
                  <span begin="00:02.500" end="00:04.000">(first</span>
                </span>
                <span ttm:role="x-bg">
                  <span begin="00:04.200" end="00:06.000">second)</span>
                </span>
              </p>
            </div>
          </body>
        </tt>"#;

        let parsed = parse_ttml_lyrics(ttml, "TTML").expect("parse ttml variants");
        assert_eq!(parsed.lines.len(), 2);

        let l0 = &parsed.lines[0];
        assert_eq!(l0.bg_text.as_deref(), Some("(direct echo)"));
        assert_eq!(l0.bg_time_range(), Some((12.5, 16.0)));
        assert!((l0.end_sec - 16.0).abs() < 1e-6);
        assert!((l0.main_end_sec() - 13.0).abs() < 1e-6);

        let l1 = &parsed.lines[1];
        assert_eq!(l1.bg_text.as_deref(), Some("(first second)"));
        assert_eq!(l1.bg_time_range(), Some((22.5, 26.0)));
        assert!((l1.end_sec - 26.0).abs() < 1e-6);
        assert!((l1.main_end_sec() - 23.0).abs() < 1e-6);
    }

    #[test]
    fn bg_vocal_prevents_premature_interlude_and_preserves_click_to_seek_and_single_part_blur() {
        // 1. Gap from main_end (13.0) to Line 1 (21.0) is 8.0s >= 7.0s, but bg sings until 16.0s
        //    so real vocal gap is 5.0s < 7.0s -> interlude dots must NOT interrupt active bg vocal!
        let gap_ttml = r#"<tt xmlns="http://www.w3.org/ns/ttml" xmlns:ttm="http://www.w3.org/ns/ttml#metadata"><body><div>
            <p begin="00:10.000" end="00:13.000">
                <span begin="00:10.000" end="00:13.000">Main before gap</span>
                <span ttm:role="x-bg"><span begin="00:12.500" end="00:16.000">(long tail)</span></span>
            </p>
            <p begin="00:21.000" end="00:24.000">
                <span begin="00:21.000" end="00:24.000">After short vocal gap</span>
            </p>
        </div></body></tt>"#;
        let p_gap = parse_ttml_lyrics(gap_ttml, "TTML").expect("gap ttml");
        let mut anim_gap = LyricsAnimator::default();
        anim_gap.bind_lyrics("test:bg_gap", &p_gap);
        anim_gap.step(&p_gap, 14.5, 760.0, 1.0 / 60.0);
        assert!(
            !anim_gap.interlude.visible,
            "interlude dots must not interrupt active trailing bg vocal at t=14.5s"
        );
        assert!(anim_gap.is_line_selected(0));
        assert_eq!(anim_gap.line_states[0].blur_spring.value, 0.0);

        // 1b. Lead-in x-bg starting before Line 1's main `start_sec` must exit interlude dots early
        //     and stay unblurred (not masked by interlude dots using raw `start_sec`)!
        let leadin_ttml = r#"<tt xmlns="http://www.w3.org/ns/ttml" xmlns:ttm="http://www.w3.org/ns/ttml#metadata"><body><div>
            <p begin="00:01.000" end="00:04.000"><span begin="00:01.000" end="00:04.000">Verse one</span></p>
            <p begin="00:15.000" end="00:18.000">
                <span ttm:role="x-bg"><span begin="00:13.200" end="00:14.800">(lead-in bg)</span></span>
                <span begin="00:15.000" end="00:18.000">Verse two</span>
            </p>
        </div></body></tt>"#;
        let p_lead = parse_ttml_lyrics(leadin_ttml, "TTML").expect("leadin ttml");
        let mut anim_lead = LyricsAnimator::default();
        anim_lead.bind_lyrics("test:bg_leadin", &p_lead);
        anim_lead.step(&p_lead, 8.0, 760.0, 1.0 / 60.0);
        assert!(anim_lead.interlude.visible, "real 9.2s gap before lead-in bg should show interlude");
        anim_lead.step(&p_lead, 13.5, 760.0, 1.0 / 60.0);
        assert!(
            !anim_lead.interlude.visible,
            "interlude must exit before lead-in x-bg at t=13.5s (main starts 15.0s, bg starts 13.2s)"
        );
        assert!(anim_lead.is_line_selected(1));
        assert_eq!(anim_lead.line_states[1].blur_spring.target, 0.0);

        // 2. Click-to-seek onto Line 1 (13.5s) while Line 0's bg sings 12.5..16.0s keeps Line 1
        //    smoothly anchored with ZERO spurious stagger while Line 0's bg stays unblurred!
        let seek_ttml = r#"<tt xmlns="http://www.w3.org/ns/ttml" xmlns:ttm="http://www.w3.org/ns/ttml#metadata"><body><div>
            <p begin="00:10.000" end="00:13.000">
                <span begin="00:10.000" end="00:13.000">Main zero</span>
                <span ttm:role="x-bg"><span begin="00:12.500" end="00:16.000">(bg zero)</span></span>
            </p>
            <p begin="00:13.500" end="00:17.000">
                <span begin="00:13.500" end="00:17.000">Main one</span>
            </p>
            <p begin="00:17.000" end="00:20.000">
                <span begin="00:17.000" end="00:20.000">Main two</span>
            </p>
        </div></body></tt>"#;
        let p_seek = parse_ttml_lyrics(seek_ttml, "TTML").expect("seek ttml");
        let mut anim_seek = LyricsAnimator::default();
        anim_seek.bind_lyrics("test:bg_seek", &p_seek);
        anim_seek.step(&p_seek, 10.5, 760.0, 1.0 / 60.0);
        anim_seek.on_user_wheel(-180.0);
        for _ in 0..10 {
            anim_seek.step(&p_seek, 10.7, 760.0, 1.0 / 60.0);
        }
        anim_seek.commit_line_seek(1);
        // Simulate seeking to `line[1].start_sec + click_margin - acoustic_lat` (~13.515s)
        anim_seek.step(&p_seek, 13.515, 760.0, 1.0 / 60.0);
        assert_eq!(anim_seek.anchor_idx(), 1);
        assert_eq!(anim_seek.line_states[1].stagger_delay_rem, 0.0);
        assert!(anim_seek.is_line_selected(1));
        assert!(anim_seek.is_line_selected(0));
        assert_eq!(anim_seek.line_states[0].blur_spring.target, 0.0);

        // 3. Normal single-part lines (no bg vocal) still immediately transition to past-line blur!
        let solo_ttml = r#"<tt xmlns="http://www.w3.org/ns/ttml"><body><div>
            <p begin="00:01.000" end="00:04.000"><span begin="00:01.000" end="00:04.000">Solo zero</span></p>
            <p begin="00:04.000" end="00:07.000"><span begin="00:04.000" end="00:07.000">Solo one</span></p>
        </div></body></tt>"#;
        let p_solo = parse_ttml_lyrics(solo_ttml, "TTML").expect("solo ttml");
        let mut anim_solo = LyricsAnimator::default();
        anim_solo.bind_lyrics("test:solo_blur", &p_solo);
        anim_solo.step(&p_solo, 2.0, 760.0, 1.0 / 60.0);
        assert!(anim_solo.is_line_selected(0));
        for step_i in 0..30 {
            anim_solo.step(&p_solo, 4.02 + (step_i as f64) * (1.0 / 60.0), 760.0, 1.0 / 60.0);
        }
        assert!(!anim_solo.is_line_selected(0));
        assert!(anim_solo.line_states[0].blur_spring.target >= 1.5);
        assert!(anim_solo.line_states[0].blur_spring.value > 1.0);
        assert!(anim_solo.is_line_selected(1));
    }

    #[test]
    fn ttml_p_relative_xbg_small_p_begin_shifts_atomically_without_double_shifting_absolute() {
        let ttml = r#"<?xml version="1.0" encoding="UTF-8"?>
        <tt xmlns="http://www.w3.org/ns/ttml" xmlns:ttm="http://www.w3.org/ns/ttml#metadata">
          <body>
            <div>
              <p begin="00:02.000" end="00:05.000">
                <span begin="00:00.000" end="00:03.000">Early main</span>
                <span ttm:role="x-bg" end="00:05.000">
                  <span begin="00:02.500" end="00:05.000">(past pb)</span>
                </span>
              </p>
              <p begin="00:04.000" end="00:07.000">
                <span begin="00:00.000" end="00:03.000">Main</span>
                <span ttm:role="x-bg">
                  <span begin="00:02.500" end="00:04.000">(part</span>
                  <span begin="00:04.000" end="00:05.500">two)</span>
                </span>
              </p>
              <p begin="00:10.000" end="00:13.000">
                <span begin="00:00.000" end="00:03.000">Mixed mid</span>
                <span ttm:role="x-bg">
                  <span begin="00:12.500" end="00:15.000">(abs within cap)</span>
                </span>
              </p>
              <p begin="00:20.000" end="00:23.000">
                <span begin="00:00.000" end="00:03.000">Mixed late</span>
                <span ttm:role="x-bg" begin="00:22.500" end="00:26.000">
                  <span begin="00:22.500" end="00:26.000">(already abs)</span>
                </span>
              </p>
            </div>
          </body>
        </tt>"#;

        let parsed = parse_ttml_lyrics(ttml, "TTML").expect("parse ttml");
        assert_eq!(parsed.lines.len(), 4);

        // 1. Small p_begin (2.0..5.0) with <p>-relative x-bg starting past p_begin (2.5..5.0)
        let l0 = &parsed.lines[0];
        assert_eq!(l0.bg_syllables.len(), 1);
        assert!((l0.bg_syllables[0].start_sec - 4.5).abs() < 1e-6);
        assert!((l0.bg_syllables[0].end_sec - 7.0).abs() < 1e-6);
        assert_eq!(l0.bg_time_range(), Some((4.5, 7.0)));
        assert!((l0.end_sec - 7.0).abs() < 1e-6);
        assert!((l0.main_end_sec() - 5.0).abs() < 1e-6);

        // 2. Small p_begin (4.0..7.0) with multi-syllable <p>-relative x-bg crossing p_begin
        let l1 = &parsed.lines[1];
        assert_eq!(l1.bg_syllables.len(), 2);
        assert!((l1.bg_syllables[0].start_sec - 6.5).abs() < 1e-6);
        assert!((l1.bg_syllables[0].end_sec - 8.0).abs() < 1e-6);
        assert!((l1.bg_syllables[1].start_sec - 8.0).abs() < 1e-6);
        assert!((l1.bg_syllables[1].end_sec - 9.5).abs() < 1e-6);
        assert_eq!(l1.bg_time_range(), Some((6.5, 9.5)));
        assert!((l1.end_sec - 9.5).abs() < 1e-6);
        assert!((l1.main_end_sec() - 7.0).abs() < 1e-6);

        // 3. Already-absolute x-bg (12.5..15.0) inside <p begin="10.0" end="13.0"> (even though <= bg_rel_cap)
        let l2 = &parsed.lines[2];
        assert_eq!(l2.bg_syllables.len(), 1);
        assert!((l2.bg_syllables[0].start_sec - 12.5).abs() < 1e-6);
        assert!((l2.bg_syllables[0].end_sec - 15.0).abs() < 1e-6);
        assert_eq!(l2.bg_time_range(), Some((12.5, 15.0)));
        assert!((l2.end_sec - 15.0).abs() < 1e-6);

        // 4. Already-absolute x-bg (22.5..26.0) inside <p begin="20.0" end="23.0"> -> NOT double-shifted
        let l3 = &parsed.lines[3];
        assert_eq!(l3.bg_syllables.len(), 1);
        assert!((l3.bg_syllables[0].start_sec - 22.5).abs() < 1e-6);
        assert!((l3.bg_syllables[0].end_sec - 26.0).abs() < 1e-6);
        assert_eq!(l3.bg_time_range(), Some((22.5, 26.0)));
        assert!((l3.end_sec - 26.0).abs() < 1e-6);
    }

    #[test]
    fn ttml_direct_xbg_without_end_or_dur_respects_p_relative_and_absolute_frames() {
        let ttml = r#"<?xml version="1.0" encoding="UTF-8"?>
        <tt xmlns="http://www.w3.org/ns/ttml" xmlns:ttm="http://www.w3.org/ns/ttml#metadata">
          <body>
            <div>
              <p begin="00:02.000" end="00:05.000">
                <span begin="00:00.000" end="00:03.000">Small rel</span>
                <span ttm:role="x-bg" begin="00:02.500">(early echo)</span>
              </p>
              <p begin="00:20.000" end="00:23.000">
                <span begin="00:00.000" end="00:03.000">Rel open end</span>
                <span ttm:role="x-bg" begin="00:02.500">(echo)</span>
              </p>
              <p begin="00:30.000" end="00:33.000">
                <span begin="00:30.000" end="00:33.000">Abs open end</span>
                <span ttm:role="x-bg" begin="00:32.500">(abs echo)</span>
              </p>
              <p begin="00:40.000">
                <span begin="00:00.000" end="00:03.000">Rel no p end</span>
                <span ttm:role="x-bg" begin="00:02.500">(tail echo)</span>
              </p>
            </div>
          </body>
        </tt>"#;

        let parsed = parse_ttml_lyrics(ttml, "TTML").expect("parse ttml");
        assert_eq!(parsed.lines.len(), 4);

        // 1. Small p_begin (2.0..5.0) + relative direct x-bg begin=2.5 (no end/dur) -> 4.5..5.0
        let l0 = &parsed.lines[0];
        assert_eq!(l0.bg_text.as_deref(), Some("(early echo)"));
        assert_eq!(l0.bg_time_range(), Some((4.5, 5.0)));
        assert!((l0.end_sec - 5.0).abs() < 1e-6);

        // 2. Large p_begin (20.0..23.0) + relative direct x-bg begin=2.5 (no end/dur) -> 22.5..23.0 (NOT 2.5..23.0)
        let l1 = &parsed.lines[1];
        assert_eq!(l1.bg_text.as_deref(), Some("(echo)"));
        assert_eq!(l1.bg_time_range(), Some((22.5, 23.0)));
        assert!((l1.end_sec - 23.0).abs() < 1e-6);

        // 3. Absolute p_begin (30.0..33.0) + absolute direct x-bg begin=32.5 (no end/dur) -> 32.5..33.0
        let l2 = &parsed.lines[2];
        assert_eq!(l2.bg_text.as_deref(), Some("(abs echo)"));
        assert_eq!(l2.bg_time_range(), Some((32.5, 33.0)));
        assert!((l2.end_sec - 33.0).abs() < 1e-6);

        // 4. Relative p_begin (40.0, no p_end) + relative direct x-bg begin=2.5 (no end/dur) -> 42.5..44.5
        let l3 = &parsed.lines[3];
        assert_eq!(l3.bg_text.as_deref(), Some("(tail echo)"));
        assert_eq!(l3.bg_time_range(), Some((42.5, 44.5)));
        assert!((l3.end_sec - 44.5).abs() < 1e-6);
    }

    #[test]
    fn animator_step_pause_jitter_preserves_word_clamps_and_anchor_while_explicit_seek_jumps() {
        let ttml = r#"<?xml version="1.0" encoding="UTF-8"?>
        <tt xmlns="http://www.w3.org/ns/ttml">
          <body>
            <div>
              <p begin="00:05.000" end="00:10.000">
                <span begin="00:05.000" end="00:07.500">Line</span>
                <span begin="00:07.500" end="00:10.000">zero</span>
              </p>
              <p begin="00:10.000" end="00:15.000">
                <span begin="00:10.000" end="00:12.500">Line</span>
                <span begin="00:12.500" end="00:15.000">one</span>
              </p>
              <p begin="00:15.000" end="00:20.000">
                <span begin="00:15.000" end="00:17.500">Line</span>
                <span begin="00:17.500" end="00:20.000">two</span>
              </p>
            </div>
          </body>
        </tt>"#;
        let parsed = parse_ttml_lyrics(ttml, "TTML").expect("parse ttml");
        let mut anim = LyricsAnimator::default();
        anim.bind_lyrics("test:pause_jitter", &parsed);

        // Advance cleanly just past line 1 boundary (10.0s; with +0.10s headstart, 9.95 -> t_line=10.05)
        anim.step(&parsed, 9.0, 760.0, 1.0 / 60.0);
        assert_eq!(anim.anchor_idx(), 0);
        anim.step(&parsed, 9.98, 760.0, 1.0 / 60.0);
        assert_eq!(anim.anchor_idx(), 1);
        // Settle stagger delays after entering line 1
        for _ in 0..20 {
            anim.step(&parsed, 10.02, 760.0, 1.0 / 60.0);
        }
        assert_eq!(anim.anchor_idx(), 1);
        let peak_word_t = anim.line_states[1].max_word_t;
        assert!(peak_word_t >= 10.10);
        assert_eq!(anim.line_states[1].stagger_delay_rem, 0.0);

        // 1. Small backward jitter (< 0.25s, e.g. -0.20s crossing line boundary 10.02 -> 9.82):
        //    MUST produce ZERO word-clamp reset, ZERO anchor_idx backward flip, and ZERO cascade stagger!
        anim.step(&parsed, 9.82, 760.0, 1.0 / 60.0);
        assert_eq!(
            anim.anchor_idx(),
            1,
            "Small < 0.25s backward jitter near line boundary must NOT flip anchor_idx backward"
        );
        assert!(
            (anim.line_states[1].max_word_t - peak_word_t).abs() < 1e-6,
            "Small backward jitter must NOT reset max_word_t"
        );
        assert_eq!(
            anim.line_states[2].stagger_delay_rem, 0.0,
            "No cascade scroll stagger may trigger on < 0.25s pause jitter"
        );

        // 2. Mid-line backward jitter up to 0.75s (e.g. 12.50 -> 11.80, drop = 0.70s < 0.80s):
        //    MUST preserve max_word_t without word-clamp reset!
        anim.step(&parsed, 12.50, 760.0, 1.0 / 60.0);
        let mid_word_t = anim.line_states[1].max_word_t;
        assert!((mid_word_t - 12.60).abs() < 1e-6);
        anim.step(&parsed, 11.80, 760.0, 1.0 / 60.0);
        assert_eq!(anim.anchor_idx(), 1);
        assert!(
            (anim.line_states[1].max_word_t - mid_word_t).abs() < 1e-6,
            "Backward jitter < 0.80s must NOT reset max_word_t (got {}, expected {})",
            anim.line_states[1].max_word_t,
            mid_word_t
        );

        // 3. Large backward jump (>= 0.80s, e.g. 12.50 -> 8.50) resets max_word_t and jumps anchor cleanly!
        anim.step(&parsed, 8.50, 760.0, 1.0 / 60.0);
        assert_eq!(anim.anchor_idx(), 0);
        assert!(
            anim.line_states[1].max_word_t < 0.0,
            "Large >= 0.80s backward jump must reset stale max_word_t"
        );

        // 4. Explicit seek via reset_word_clamps() jumps even for a tiny -0.15s backward seek!
        anim.step(&parsed, 10.02, 760.0, 1.0 / 60.0);
        assert_eq!(anim.anchor_idx(), 1);
        anim.reset_word_clamps();
        anim.step(&parsed, 9.85, 760.0, 1.0 / 60.0);
        assert_eq!(
            anim.anchor_idx(),
            0,
            "Explicit seek after reset_word_clamps() must jump immediately even for -0.17s"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ttml_preserves_source_translation_and_inline_language_ranges() {
        let ttml = r#"<tt xmlns="http://www.w3.org/ns/ttml" xmlns:ttm="http://www.w3.org/ns/ttml#metadata" xml:lang="en">
          <body><div>
            <p xml:lang="ja" begin="00:01.000" end="00:04.000">
              <span begin="00:01.000" end="00:02.000">夜</span>
              <span xml:lang="zh-Hant" begin="00:02.000" end="00:03.000">星</span>
              <span begin="00:03.000" end="00:04.000">の空</span>
              <span ttm:role="x-translation" xml:lang="fr">étoile du soir</span>
            </p>
          </div></body>
        </tt>"#;
        let parsed = parse_ttml_lyrics(ttml, "TTML").expect("language-tagged TTML");
        let line = &parsed.lines[0];
        assert_eq!(parsed.source_lang.as_deref(), Some("en"));
        assert_eq!(line.language.as_deref(), Some("ja"));
        assert_eq!(line.text.replace(' ', ""), "夜星の空");
        assert_eq!(line.translation.as_deref(), Some("étoile du soir"));
        assert_eq!(line.translation_language.as_deref(), Some("fr"));
        let star = line.text.split('星').next().unwrap().encode_utf16().count() as u32;
        assert_eq!(line.language_spans, vec![(star, 1, "zh-Hant".to_string())]);
        let mut changed = parsed.clone();
        changed.lines[0].language_spans.clear();
        assert_ne!(parsed.content_hash(), changed.content_hash());
    }

    #[test]
    fn parse_any_lyrics_file_accepts_lrc_lines_starting_with_paren_and_falls_through() {
        let lrc_with_parens = "\
[00:00.00](Intro)
[00:14.50](Ooh yeah)
[00:30.00](和声)
[00:35.00]Normal vocal line
";
        let parsed = parse_any_lyrics_file(lrc_with_parens)
            .expect("LRC with lines starting with '(' must not be rejected by YRC sniffer");
        assert_eq!(parsed.lines.len(), 4);
        assert_eq!(parsed.lines[0].text, "(Intro)");
        assert_eq!(parsed.lines[1].text, "(Ooh yeah)");
        assert_eq!(parsed.lines[2].text, "(和声)");
        assert_eq!(parsed.lines[3].text, "Normal vocal line");

        // LRC mentioning `<tt` and `<p` inside lyric text must also fall through to LRC cleanly
        let lrc_with_xml_text = "[00:01.00]literal <tt and <p text\n[00:04.00]second line\n";
        let parsed_xml_fallback = parse_any_lyrics_file(lrc_with_xml_text)
            .expect("LRC containing <tt/<p substrings must fall through from TTML to LRC");
        assert_eq!(parsed_xml_fallback.lines.len(), 2);

        // Genuine YRC still parses as word-synced YRC
        let yrc = "[1000,2000](1000,800,0)你(1800,1200,0)好\n";
        let parsed_yrc = parse_any_lyrics_file(yrc).expect("valid YRC must parse");
        assert!(parsed_yrc.is_syllable_synced);
        assert_eq!(parsed_yrc.lines.len(), 1);
        assert_eq!(parsed_yrc.lines[0].text, "你好");
    }

    #[test]
    fn non_finite_and_negative_timestamps_are_rejected_without_sort_panic() {
        for bad in [
            "NaN",
            "-NaN",
            "inf",
            "-inf",
            "Infinity",
            "-1.5",
            "-200ms",
            "-3s",
            "01:-5.0",
            "NaN:00",
            "1e309:00",
            "1e308:00:00",
        ] {
            assert_eq!(
                parse_timestamp_str(bad),
                None,
                "invalid timestamp `{bad}` must be rejected"
            );
        }
        assert_eq!(parse_timestamp_str("00:01.500"), Some(1.5));
        assert_eq!(parse_timestamp_str("1500ms"), Some(1.5));

        // 35+ lines mixing NaN/inf/negative timestamps with out-of-order valid lines must never panic in driftsort
        let mut ttml = String::from(r#"<tt xmlns="http://www.w3.org/ns/ttml"><body><div>"#);
        for i in 0..32usize {
            let sec = 40.0 - (i as f64);
            ttml.push_str(&format!(
                r#"<p begin="{sec:.3}s" end="{:.3}s">Line {i}</p>"#,
                sec + 1.0
            ));
            if i % 4 == 0 {
                ttml.push_str(r#"<p begin="NaN" end="NaN">Bad NaN</p>"#);
                ttml.push_str(r#"<p begin="inf" end="inf">Bad Inf</p>"#);
                ttml.push_str(r#"<p begin="-5s" end="-1s">Bad Neg</p>"#);
                ttml.push_str(
                    r#"<p begin="10s" dur="1e309"><span begin="NaN" end="inf">Bad span</span></p>"#,
                );
            }
        }
        ttml.push_str("</div></body></tt>");

        let parsed = parse_ttml_lyrics(&ttml, "TTML").expect("valid TTML lines must survive");
        // 32 valid lines + 8 valid `<p begin="10s">` lines whose non-finite `dur` & `<span>`
        // timings fell back safely to line-synced finite timestamps; all 24 NaN/Inf/Neg `<p>` lines dropped.
        assert_eq!(parsed.lines.len(), 40);
        for line in &parsed.lines {
            assert!(
                !matches!(line.text.as_str(), "Bad NaN" | "Bad Inf" | "Bad Neg"),
                "malformed <p> line `{}` must be dropped",
                line.text
            );
            assert!(line.start_sec.is_finite() && line.start_sec >= 0.0);
            assert!(line.end_sec.is_finite() && line.end_sec >= line.start_sec);
            if line.text == "Bad span" {
                assert!(!line.has_word_sync);
                assert!((line.start_sec - 10.0).abs() < 1e-6);
            }
        }
        for w in parsed.lines.windows(2) {
            assert!(w[0].start_sec <= w[1].start_sec);
        }

        // YRC with >308-digit overflow numbers (f64::INFINITY) must be skipped safely
        let huge = "9".repeat(320);
        let yrc_overflow = format!(
            "[{huge},1000](1000,200,0)Overflow\n[2000,1000](2000,400,0)Good(2400,{huge},0)Ok\n"
        );
        let parsed_yrc = parse_yrc_lyrics(&yrc_overflow, None).expect("finite YRC line survives");
        assert_eq!(parsed_yrc.lines.len(), 1);
        assert!(parsed_yrc.lines[0].start_sec.is_finite());
        assert!(parsed_yrc.lines[0].end_sec.is_finite());
    }

    #[test]
    fn lrc_supports_100_plus_minutes_and_clearing_end_timestamps() {
        let lrc = "\
[ti:Long Podcast]
[00:01.25]First cue
[00:02.50]
[00:15.00]Second cue
[00:16.20]
[100:00.50]Past 100 minutes
[100:02.00]
[125:30.00]<125:30.00>Long <125:31.00>karaoke<125:32.25>
";
        let parsed = parse_lrc_lyrics(lrc, None, "LRC").expect("parse long LRC");
        assert_eq!(
            parsed.lines.len(),
            4,
            "Empty clearing timestamps must bound preceding cues without emitting blank lines"
        );
        assert!((parsed.lines[0].start_sec - 1.25).abs() < 1e-6);
        assert!(
            (parsed.lines[0].end_sec - 2.50).abs() < 1e-6,
            "Short cue must clear at [00:02.50], got {}",
            parsed.lines[0].end_sec
        );
        assert!((parsed.lines[1].start_sec - 15.00).abs() < 1e-6);
        assert!((parsed.lines[1].end_sec - 16.20).abs() < 1e-6);
        assert!((parsed.lines[2].start_sec - 6000.50).abs() < 1e-6);
        assert!((parsed.lines[2].end_sec - 6002.00).abs() < 1e-6);
        assert_eq!(parsed.lines[2].text, "Past 100 minutes");
        assert!((parsed.lines[3].start_sec - 7530.0).abs() < 1e-6);
        assert!(parsed.lines[3].has_word_sync);
        assert_eq!(parsed.lines[3].text, "Long karaoke");

        // Round-trip Bilibili subtitle_body_to_lrc output with >= 100m cue and silence gap
        let bili_body = serde_json::json!({
            "body": [
                { "from": 1.25, "to": 2.10, "content": "开场白" },
                { "from": 6005.50, "to": 6007.00, "content": "百分钟以后" }
            ]
        });
        let bili_lrc = crate::bilibili_api::subtitle_body_to_lrc(&bili_body, None)
            .expect("bilibili subtitle converts to LRC");
        let parsed_bili = parse_lrc_lyrics(&bili_lrc, None, "B站字幕").expect("parse bili lrc");
        assert_eq!(parsed_bili.lines.len(), 2);
        assert!((parsed_bili.lines[0].end_sec - 2.10).abs() < 1e-6);
        assert!((parsed_bili.lines[1].start_sec - 6005.50).abs() < 1e-6);
        assert!((parsed_bili.lines[1].end_sec - 6007.00).abs() < 1e-6);
    }

    #[test]
    fn single_word_enhanced_lrc_keeps_word_sync_and_never_leaks_inline_tags() {
        let lrc = "\
[00:10.00]<00:10.00>Yeah<00:11.50>
[00:15.00]Oh<00:16.25>
[00:20.00]<00:20.00><00:21.00>
[00:25.00]<00:25.00>Solo
";
        let parsed = parse_lrc_lyrics(lrc, None, "Enhanced LRC").expect("parse enhanced LRC");
        assert_eq!(parsed.lines.len(), 3);
        assert!(parsed.is_syllable_synced);

        assert_eq!(parsed.lines[0].text, "Yeah");
        assert!(!parsed.lines[0].text.contains('<'));
        assert!(parsed.lines[0].has_word_sync);
        assert_eq!(parsed.lines[0].syllables.len(), 1);
        assert!((parsed.lines[0].end_sec - 11.50).abs() < 1e-6);

        assert_eq!(parsed.lines[1].text, "Oh");
        assert!(!parsed.lines[1].text.contains('<'));
        assert!(parsed.lines[1].has_word_sync);
        assert_eq!(parsed.lines[1].syllables.len(), 1);
        assert!((parsed.lines[1].end_sec - 16.25).abs() < 1e-6);

        assert_eq!(parsed.lines[2].text, "Solo");
        assert!(!parsed.lines[2].text.contains('<'));
        assert!(parsed.lines[2].has_word_sync);
    }

    #[test]
    fn ttml_pretty_printed_indentation_collapses_to_single_space() {
        assert_eq!(normalize_inter_span_xml_text("\n                "), " ");
        assert_eq!(normalize_inter_span_xml_text("   \r\n\t   "), " ");
        assert_eq!(normalize_inter_span_xml_text("  ,  "), " , ");

        let ttml = r#"<?xml version="1.0" encoding="UTF-8"?>
        <tt xmlns="http://www.w3.org/ns/ttml" xmlns:ttm="http://www.w3.org/ns/ttml#metadata">
          <body>
            <div>
              <p begin="00:05.000" end="00:10.000">
                <span begin="00:05.000" end="00:07.500">Line</span>
                <span begin="00:07.500" end="00:10.000">zero</span>
                <span ttm:role="x-bg">
                  <span begin="00:07.000" end="00:08.500">(part</span>
                  <span begin="00:08.500" end="00:10.000">two)</span>
                </span>
              </p>
            </div>
          </body>
        </tt>"#;

        let parsed = parse_ttml_lyrics(ttml, "TTML").expect("parse pretty-printed ttml");
        assert_eq!(parsed.lines.len(), 1);
        assert_eq!(parsed.lines[0].text, "Line zero");
        assert_eq!(parsed.lines[0].bg_text.as_deref(), Some("(part two)"));
        assert!(!parsed.lines[0].text.contains("  "));
        assert!(!parsed.lines[0].bg_text.as_deref().unwrap().contains("  "));
    }

    #[test]
    fn yrc_extends_end_sec_to_last_syllable_and_sorts_out_of_order_lines() {
        let yrc = "\
[10000,0](10000,500,0)后(10500,1500,0)面
[2000,100](2000,1000,0)前(3000,1500,0)面
";
        let parsed = parse_yrc_lyrics(yrc, None).expect("parse yrc");
        assert_eq!(parsed.lines.len(), 2);
        assert_eq!(parsed.lines[0].text, "前面");
        assert!((parsed.lines[0].start_sec - 2.0).abs() < 1e-6);
        assert!(
            (parsed.lines[0].end_sec - 4.5).abs() < 1e-6,
            "YRC end_sec must extend to last syllable end (4.5s), got {}",
            parsed.lines[0].end_sec
        );
        assert_eq!(parsed.lines[1].text, "后面");
        assert!((parsed.lines[1].start_sec - 10.0).abs() < 1e-6);
        assert!(
            (parsed.lines[1].end_sec - 12.0).abs() < 1e-6,
            "YRC line with dur=0 must extend end_sec to last syllable end (12.0s), got {}",
            parsed.lines[1].end_sec
        );
    }

    #[test]
    fn local_track_paths_cache_evicts_oldest_entries_at_cap() {
        let mut cache = BoundedLocalTrackPaths::default();
        cache.insert_bounded("local:a", std::path::PathBuf::from("a.flac"), 2);
        cache.insert_bounded("local:b", std::path::PathBuf::from("b.flac"), 2);
        // Updating existing key must not evict or grow order queue
        cache.insert_bounded("local:a", std::path::PathBuf::from("a2.flac"), 2);
        assert_eq!(cache.map.len(), 2);
        assert_eq!(cache.order.len(), 2);
        assert_eq!(
            cache.map.get("local:a"),
            Some(&std::path::PathBuf::from("a2.flac"))
        );

        // Inserting a 3rd key evicts the oldest entry (`local:a`) and stays bounded at 2
        cache.insert_bounded("local:c", std::path::PathBuf::from("c.flac"), 2);
        assert_eq!(cache.map.len(), 2);
        assert_eq!(cache.order.len(), 2);
        assert!(!cache.map.contains_key("local:a"));
        assert!(cache.map.contains_key("local:b"));
        assert!(cache.map.contains_key("local:c"));
    }

    #[test]
    fn gbk_and_bom_sidecar_lrc_decode_cleanly_without_mojibake() {
        // Authentic CP936/GBK bytes for "[00:01.00]周杰伦 - 晴天\n[00:05.00]故事的小黄花\n"
        let gbk_bytes: &[u8] = &[
            0x5B, 0x30, 0x30, 0x3A, 0x30, 0x31, 0x2E, 0x30, 0x30, 0x5D, 0xD6, 0xDC, 0xBD, 0xDC,
            0xC2, 0xD7, 0x20, 0x2D, 0x20, 0xC7, 0xE7, 0xCC, 0xEC, 0x0A, 0x5B, 0x30, 0x30, 0x3A,
            0x30, 0x35, 0x2E, 0x30, 0x30, 0x5D, 0xB9, 0xCA, 0xCA, 0xC2, 0xB5, 0xC4, 0xD0, 0xA1,
            0xBB, 0xC6, 0xBB, 0xA8, 0x0A,
        ];
        let decoded = decode_sidecar_lyrics_bytes(gbk_bytes);
        assert_eq!(decoded, "[00:01.00]周杰伦 - 晴天\n[00:05.00]故事的小黄花\n");

        // UTF-8 BOM fast path
        let mut utf8_bom = vec![0xEF, 0xBB, 0xBF];
        utf8_bom.extend_from_slice("[00:01.00]七里香".as_bytes());
        assert_eq!(decode_sidecar_lyrics_bytes(&utf8_bom), "[00:01.00]七里香");

        // UTF-16LE BOM fast path
        let mut u16_le = vec![0xFF, 0xFE];
        for cu in "[00:01.00]稻香".encode_utf16() {
            u16_le.extend_from_slice(&cu.to_le_bytes());
        }
        assert_eq!(decode_sidecar_lyrics_bytes(&u16_le), "[00:01.00]稻香");

        // Sidecar file on disk encoded in GBK must parse cleanly
        let dir = std::env::temp_dir().join(format!("am_light_gbk_lrc_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let audio = dir.join("sunny_day.flac");
        let lrc = dir.join("sunny_day.lrc");
        let _ = std::fs::write(&audio, b"fLaC");
        let _ = std::fs::write(&lrc, gbk_bytes);
        let parsed = parse_sidecar_lyrics_for_audio_path(&audio).expect("GBK sidecar must parse");
        assert_eq!(parsed.lines.len(), 2);
        assert_eq!(parsed.lines[0].text, "周杰伦 - 晴天");
        assert_eq!(parsed.lines[1].text, "故事的小黄花");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn lyrics_library_index_matching_priority_persistence_and_cache_invalidation() {
        let root = std::env::temp_dir().join(format!("am_light_lyr_lib_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let music_dir = root.join("Music");
        let sibling_lyr = music_dir.join("Lyrics");
        let extra_dir = root.join("ExtraLrc");
        let default_dir = root.join("DefaultLyrics");
        let import_src = root.join("Downloads");
        std::fs::create_dir_all(&sibling_lyr).expect("mkdir sibling_lyr");
        std::fs::create_dir_all(&extra_dir).expect("mkdir extra_dir");
        std::fs::create_dir_all(&default_dir).expect("mkdir default_dir");
        std::fs::create_dir_all(&import_src).expect("mkdir import_src");

        // Priority test: `.ttml > .yrc > .lrc` for `周杰伦 - 晴天`
        std::fs::write(
            extra_dir.join("周杰伦 - 晴天.lrc"),
            "[00:01.00]LRC version\n",
        )
        .expect("write lrc");
        std::fs::write(
            extra_dir.join("周杰伦 - 晴天.yrc"),
            "[1000,2000](1000,1000,0)YRC(2000,1000,0)版\n",
        )
        .expect("write yrc");
        std::fs::write(
            sibling_lyr.join("周杰伦 - 晴天.ttml"),
            r#"<tt xmlns="http://www.w3.org/ns/ttml"><body><div><p begin="00:01.000" end="00:04.000"><span begin="00:01.000" end="00:04.000">TTML版</span></p></div></body></tt>"#,
        )
        .expect("write ttml");

        // `<title> - <artist>` format in YRC
        std::fs::write(
            extra_dir.join("七里香 - 周杰伦.yrc"),
            "[2000,2000](2000,1000,0)窗(3000,1000,0)外\n",
        )
        .expect("write title-artist yrc");

        // Bare `<title>` file
        std::fs::write(extra_dir.join("夜曲.lrc"), "[00:03.00]一群嗜血的蚂蚁\n")
            .expect("write bare title lrc");

        // Different artist same title should NOT collide when artist is specified
        std::fs::write(
            extra_dir.join("林俊杰 - 江南.lrc"),
            "[00:01.00]风到这里就是粘\n",
        )
        .expect("write other artist lrc");

        let src = crate::backends::LocalNasSource {
            id: "local-test".to_string(),
            name: "Music".to_string(),
            kind: crate::backends::LocalSourceKind::LocalFolder,
            path_or_url: music_dir.to_string_lossy().to_string(),
            username: String::new(),
            password: String::new(),
            enabled: true,
            recursive: true,
        };

        crate::local_media::set_test_lyrics_library_dir_override(Some(default_dir.clone()));
        let count = refresh_lyrics_library_index(
            &[src],
            &[extra_dir.to_string_lossy().to_string()],
        );
        assert_eq!(count, 6);

        // 1. `.ttml > .yrc > .lrc` priority on `<artist> - <title>`
        let p_qingtian = lookup_lyrics_in_library(None, "晴天", "周杰伦")
            .expect("should match 周杰伦 - 晴天.ttml");
        assert!(p_qingtian.is_syllable_synced);
        assert_eq!(p_qingtian.lines[0].text, "TTML版");
        assert!(p_qingtian.source_name.contains("TTML"));

        // 2. `<title> - <artist>` match
        let p_qlx = lookup_lyrics_in_library(None, "七里香", "周杰伦")
            .expect("should match 七里香 - 周杰伦.yrc");
        assert!(p_qlx.is_syllable_synced);
        assert_eq!(p_qlx.lines[0].text, "窗外");

        // 3. Bare `<title>` match
        let p_yq =
            lookup_lyrics_in_library(None, "夜曲", "周杰伦").expect("should match bare 夜曲.lrc");
        assert_eq!(p_yq.lines[0].text, "一群嗜血的蚂蚁");

        // 4. Different artist must NOT match `林俊杰 - 江南.lrc`
        assert!(lookup_lyrics_in_library(None, "江南", "陈奕迅").is_none());
        assert!(lookup_lyrics_in_library(None, "江南", "林俊杰").is_some());

        // 5. Stem match (ignoring leading track number)
        let audio_with_num = music_dir.join("01 - 周杰伦 - 晴天.flac");
        let hit_path = lookup_lyrics_path_in_library(Some(&audio_with_num), "Other", "Other")
            .expect("stem match with stripped track number");
        assert!(hit_path.ends_with("周杰伦 - 晴天.ttml"));

        // 6. `persist_imported_lyrics_to_library` copies & immediately indexes for restart survival
        let src_import = import_src.join("random_download.lrc");
        std::fs::write(&src_import, "[00:01.00]还记得你说家是唯一的城堡\n")
            .expect("write import lrc");
        let persisted = persist_imported_lyrics_to_library("稻香", "周杰伦", &src_import)
            .expect("persist imported lyrics");
        assert!(persisted.starts_with(&default_dir));
        assert!(persisted.is_file());
        let p_dx = lookup_lyrics_in_library(None, "稻香", "周杰伦")
            .expect("persisted lyric must be immediately discoverable");
        assert_eq!(p_dx.lines[0].text, "还记得你说家是唯一的城堡");

        // 7. `invalidate_local_lyrics_cache` clears local/meta entries while preserving online entries
        let online_parsed =
            parse_lrc_lyrics("[00:01.00]Online", None, "Apple Music 同步歌词").unwrap();
        let local_parsed = parse_lrc_lyrics("[00:01.00]Local", None, "本地 LRC 歌词").unwrap();
        put_custom_lyrics_in_cache("id:1440818842", online_parsed);
        put_custom_lyrics_in_cache("id:local:abc123", local_parsed.clone());
        put_custom_lyrics_in_cache("meta:稻香|周杰伦", local_parsed);
        invalidate_local_lyrics_cache();
        assert!(get_cached_lyrics("id:local:abc123").is_none());
        assert!(get_cached_lyrics("meta:稻香|周杰伦").is_none());
        assert!(get_cached_lyrics("id:1440818842").is_some());

        // 8. `sync_local_track_paths` & `remove_local_track_path`
        let mut valid_map = HashMap::new();
        valid_map.insert("local:keep".to_string(), music_dir.join("keep.flac"));
        register_local_track_path("local:stale", music_dir.join("stale.flac"));
        sync_local_track_paths(&valid_map);
        assert!(lookup_local_track_path("local:stale").is_none());
        assert!(lookup_local_track_path("local:keep").is_some());
        remove_local_track_path("local:keep");
        assert!(lookup_local_track_path("local:keep").is_none());

        crate::local_media::set_test_lyrics_library_dir_override(None);
        let _ = refresh_lyrics_library_index(&[], &[]);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn fetch_lyrics_local_track_pipeline_sidecar_then_library_then_embedded() {
        let _mock_guard = install_test_online_lyrics_mock(std::sync::Arc::new(
            TestOnlineLyricsMock::default(),
        ));
        let root = std::env::temp_dir().join(format!(
            "am_light_local_pipeline_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let audio_dir = root.join("Audio");
        let lib_dir = root.join("LyricsLib");
        std::fs::create_dir_all(&audio_dir).expect("mkdir audio");
        std::fs::create_dir_all(&lib_dir).expect("mkdir lib");

        // Build MP3 with embedded ID3v2.3 USLT LRC
        let mut uslt = vec![3u8];
        uslt.extend_from_slice(b"zho");
        uslt.push(0);
        uslt.extend_from_slice("[00:01.00]Embedded Tag Line".as_bytes());
        let mut frame = Vec::new();
        frame.extend_from_slice(b"USLT");
        frame.extend_from_slice(&(uslt.len() as u32).to_be_bytes());
        frame.extend_from_slice(&[0, 0]);
        frame.extend_from_slice(&uslt);
        let sz = frame.len() as u32;
        let ss = [
            ((sz >> 21) & 0x7F) as u8,
            ((sz >> 14) & 0x7F) as u8,
            ((sz >> 7) & 0x7F) as u8,
            (sz & 0x7F) as u8,
        ];
        let mut mp3 = Vec::new();
        mp3.extend_from_slice(b"ID3");
        mp3.extend_from_slice(&[3, 0, 0]);
        mp3.extend_from_slice(&ss);
        mp3.extend_from_slice(&frame);

        let audio_path = audio_dir.join("Pipeline Artist - Pipeline Song.mp3");
        std::fs::write(&audio_path, &mp3).expect("write mp3");

        let tid = "local:pipeline_test_001".to_string();
        register_local_track_path(&tid, audio_path.clone());
        let _ = refresh_lyrics_library_index(&[], &[]);
        invalidate_local_lyrics_cache();

        // Step A: Only embedded tag exists -> returns embedded lyrics
        let p_emb = fetch_lyrics_with_pref_ex(
            LyricsSourcePref::Auto,
            Some(tid.clone()),
            "Pipeline Song".to_string(),
            "Pipeline Artist".to_string(),
            String::new(),
            180.0,
            "cn".to_string(),
            None,
            true,
            false,
        )
        .await
        .expect("must extract embedded lyrics");
        assert_eq!(p_emb.lines[0].text, "Embedded Tag Line");
        assert!(p_emb.source_name.contains("内嵌"));

        // Step B: Add matching file in lyrics library -> library takes precedence over embedded
        std::fs::write(
            lib_dir.join("Pipeline Artist - Pipeline Song.lrc"),
            "[00:01.00]Library Index Line\n",
        )
        .expect("write library lrc");
        let _ = refresh_lyrics_library_index(&[], &[lib_dir.to_string_lossy().to_string()]);
        invalidate_local_lyrics_cache();

        let p_lib = fetch_lyrics_with_pref_ex(
            LyricsSourcePref::Auto,
            Some(tid.clone()),
            "Pipeline Song".to_string(),
            "Pipeline Artist".to_string(),
            String::new(),
            180.0,
            "cn".to_string(),
            None,
            true,
            false,
        )
        .await
        .expect("must hit lyrics library index");
        assert_eq!(p_lib.lines[0].text, "Library Index Line");
        assert!(p_lib.source_name.contains("词库"));

        // Step C: Add exact sibling sidecar next to audio -> sidecar takes highest precedence
        std::fs::write(
            audio_path.with_extension("lrc"),
            "[00:01.00]Exact Sidecar Line\n",
        )
        .expect("write sidecar lrc");
        invalidate_local_lyrics_cache();

        let p_side = fetch_lyrics_with_pref_ex(
            LyricsSourcePref::Auto,
            Some(tid.clone()),
            "Pipeline Song".to_string(),
            "Pipeline Artist".to_string(),
            String::new(),
            180.0,
            "cn".to_string(),
            None,
            true,
            false,
        )
        .await
        .expect("must hit exact sidecar");
        assert_eq!(p_side.lines[0].text, "Exact Sidecar Line");

        remove_local_track_path(&tid);
        let _ = refresh_lyrics_library_index(&[], &[]);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn trad_zh_redundant_translation_detector_precision_and_recall() {
        // Structural integrity: TRAD_ONLY_SET and SIMP_ONLY_SET must be strictly disjoint Hanzi
        assert!(
            TRAD_ONLY_SET.is_disjoint(&SIMP_ONLY_SET),
            "TRAD_ONLY_HANZI and SIMP_ONLY_HANZI must have zero overlap"
        );
        assert!(TRAD_ONLY_SET.len() >= 250);
        assert!(TRAD_ONLY_SET.iter().all(|&c| is_hanzi_char(c)));
        assert!(SIMP_ONLY_SET.iter().all(|&c| is_hanzi_char(c)));

        let mk_lrc = |orig: &str, tr: Option<&str>| {
            parse_lrc_lyrics(orig, tr, "Test").expect("valid test lrc")
        };

        // TRUE 1: Traditional HK/TW Mandopop/Cantopop with Simplified Chinese translation (no xml:lang)
        let trad_to_simp = mk_lrc(
            "[00:01.00]作詞：林夕\n[00:05.00]這世界那麼多人\n[00:10.00]多幸運我有個我們\n[00:15.00]聽見風聲與雲海轉動\n",
            Some("[00:01.00]作词：林夕\n[00:05.00]这世界那么多人\n[00:10.00]多幸运我有个我们\n[00:15.00]听见风声与云海转动\n"),
        );
        assert!(has_redundant_trad_zh_translation(&trad_to_simp));

        // TRUE 2: Mixed Traditional Chinese + English pop lyrics (>= 45% Hanzi) with Simplified translation
        let mixed_pop = mk_lrc(
            "[00:05.00]Baby 愛與夢隨風遠去\n[00:10.00]Yeah 這世界為你而閃耀\n",
            Some("[00:05.00]Baby 爱与梦随风远去\n[00:10.00]Yeah 这世界为你而闪耀\n"),
        );
        assert!(has_redundant_trad_zh_translation(&mixed_pop));

        // TRUE 3: TTML with `xml:lang="zh-Hant"` (even if sample words happen to be shared Hanzi!)
        let ttml_hant = r#"<?xml version="1.0" encoding="UTF-8"?>
        <tt xmlns="http://www.w3.org/ns/ttml" xmlns:ttm="http://www.w3.org/ns/ttml#metadata" xml:lang="zh-Hant">
          <body><div>
            <p begin="00:01.000" end="00:04.000">我在天涯海角<span ttm:role="x-translation">我在天涯海角</span></p>
          </div></body>
        </tt>"#;
        let parsed_hant = parse_ttml_lyrics(ttml_hant, "TTML").expect("parse hant ttml");
        assert_eq!(parsed_hant.source_lang.as_deref(), Some("zh-Hant"));
        assert!(has_redundant_trad_zh_translation(&parsed_hant));

        // TRUE 4: TTML `xml:lang="zh-HK"` and `"yue-Hant"`
        let ttml_yue = ttml_hant.replace("zh-Hant", "yue-Hant");
        let parsed_yue = parse_ttml_lyrics(&ttml_yue, "TTML").expect("parse yue-Hant");
        assert!(has_redundant_trad_zh_translation(&parsed_yue));

        // FALSE 1: Japanese Kanji + Kana song with Chinese translation
        let jp_song = mk_lrc(
            "[00:01.00]夢の中で君を愛してる\n[00:05.00]ずっと忘れないよこの時間\n",
            Some("[00:01.00]在梦中我爱着你\n[00:05.00]永远不会忘记这段时光\n"),
        );
        assert!(!has_redundant_trad_zh_translation(&jp_song));

        // FALSE 2: Korean Hangul song with Chinese translation
        let kr_song = mk_lrc(
            "[00:01.00]사랑해요 꿈속에서도\n[00:05.00]영원히 함께 걸어가요\n",
            Some("[00:01.00]在梦里也爱着你\n[00:05.00]永远一起走下去\n"),
        );
        assert!(!has_redundant_trad_zh_translation(&kr_song));

        // FALSE 3: English song with Chinese translation
        let en_song = mk_lrc(
            "[00:01.00]Never gonna give you up\n[00:05.00]Never gonna let you down\n",
            Some("[00:01.00]永远不会放弃你\n[00:05.00]永远不会让你失望\n"),
        );
        assert!(!has_redundant_trad_zh_translation(&en_song));

        // FALSE 4: Traditional Chinese song with English translation (MUST NEVER hide!)
        let trad_with_en = mk_lrc(
            "[00:01.00]這世界那麼多人\n[00:05.00]愛與夢聽見風聲遠去\n",
            Some("[00:01.00]So many people in this world\n[00:05.00]Love and dreams hear the wind drift away\n"),
        );
        assert!(!has_redundant_trad_zh_translation(&trad_with_en));

        // FALSE 5: Traditional Chinese song with Pinyin / Jyutping romanization (MUST NEVER hide!)
        let trad_with_pinyin = mk_lrc(
            "[00:01.00]這世界那麼多人\n[00:05.00]愛與夢隨風飄蕩\n",
            Some("[00:01.00]Zhè shìjiè nàme duō rén\n[00:05.00]Ài yǔ mèng suí fēng piāodàng\n"),
        );
        assert!(!has_redundant_trad_zh_translation(&trad_with_pinyin));

        let trad_with_jyutping = mk_lrc(
            "[00:01.00]這世界那麼多人\n[00:05.00]聽見風聲與雲海\n",
            Some("[00:01.00]Ze5 sai3 gaai3 naa5 mo1 do1 jan4\n[00:05.00]Ting1 gin3 fung1 sing1 jyu5 wan4 hoi2\n"),
        );
        assert!(!has_redundant_trad_zh_translation(&trad_with_jyutping));

        // FALSE 6: Pure Simplified Chinese song (no redundant Trad->Simp)
        let pure_simp = mk_lrc(
            "[00:01.00]这世界那么多人\n[00:05.00]爱与梦听见风声与云海转动\n",
            Some("[00:01.00]这世界那么多人\n[00:05.00]爱与梦听见风声与云海转动\n"),
        );
        assert!(!has_redundant_trad_zh_translation(&pure_simp));

        // FALSE 7: Traditional Chinese song with NO translations
        let trad_no_tr = mk_lrc("[00:01.00]這世界那麼多人\n[00:05.00]愛與夢隨風飄蕩\n", None);
        assert!(!has_redundant_trad_zh_translation(&trad_no_tr));

        // FALSE 8: Only credit lines have translations
        let only_credits_tr = mk_lrc(
            "[00:01.00]作詞：林夕\n[00:05.00]這世界那麼多人\n",
            Some("[00:01.00]作词：林夕\n"),
        );
        assert!(!has_redundant_trad_zh_translation(&only_credits_tr));
    }

    #[test]
    fn trad_to_simp_table_integrity_and_hybrid_conversion() {
        // 1. Structural integrity of TRAD_TO_SIMP_PAIRS_STR: even length, zero duplicates, all Hanzi,
        //    every pair non-identity, single-step idempotent, and covers 100% of TRAD_ONLY_SET!
        let raw_chars: Vec<char> = TRAD_TO_SIMP_PAIRS_STR.chars().collect();
        assert_eq!(raw_chars.len() % 2, 0);
        let pair_count = raw_chars.len() / 2;
        assert!(pair_count >= 850, "expected >= 850 pairs, got {pair_count}");

        let mut seen = std::collections::HashSet::with_capacity(pair_count);
        for chunk in raw_chars.chunks_exact(2) {
            let (t, s) = (chunk[0], chunk[1]);
            assert!(is_hanzi_char(t), "non-Hanzi key '{t}'");
            assert!(is_hanzi_char(s), "non-Hanzi value '{s}'");
            assert_ne!(t, s, "identity pair '{t}' -> '{s}'");
            assert!(seen.insert(t), "duplicate Traditional key '{t}'");
        }
        for &t in TRAD_ONLY_SET.iter() {
            assert_ne!(
                trad_to_simp_char(t),
                t,
                "TRAD_ONLY_HANZI char '{t}' missing from TRAD_TO_SIMP_MAP"
            );
        }
        // Idempotency on every table entry
        for (&t, &s) in TRAD_TO_SIMP_MAP.iter() {
            assert_eq!(
                trad_to_simp_char(s),
                s,
                "chained mapping '{t}' -> '{s}' -> '{}'",
                trad_to_simp_char(s)
            );
        }

        // 2. Hybrid `trad_to_simp` handles standard Trad, HK/TW variants, and Win32 NLS edge cases
        //    (`麼/麽->么`, `鍾/锺->钟`, `妳->你`, `著->着`, `藉->借`, `蹟->迹`, `菸->烟`, `覆->复`,
        //     `乾->干`, `癒->愈`, `譁->哗`, `嗎誰墮將採樑獸矇濛褲邏剋`, plus exact UTF-16 length!)
        assert_eq!(trad_to_simp("這世界那麼多人"), "这世界那么多人");
        assert_eq!(trad_to_simp("看著妳的藉口與奇蹟"), "看着你的借口与奇迹");
        assert_eq!(trad_to_simp("擦乾眼淚反覆治癒喧譁"), "擦干眼泪反复治愈喧哗");
        assert_eq!(trad_to_simp("一見鍾情香菸夥伴摺紙"), "一见钟情香烟伙伴折纸");
        assert_eq!(
            trad_to_simp("嗎誰墮將採樑獸矇濛褲邏剋"),
            "吗谁堕将采梁兽蒙蒙裤逻克"
        );
        assert_eq!(trad_to_simp("嗎誰墮將採樑獸矇濛褲邏剋").chars().count(), 12);
        // Preserves ASCII, Japanese Kana, Korean Hangul, and pure Simplified untouched
        assert_eq!(trad_to_simp("Baby don't cry!"), "Baby don't cry!");
        assert_eq!(trad_to_simp("夢の中で君を愛してる"), "梦の中で君を爱してる");
        assert_eq!(trad_to_simp("사랑해요 꿈속에서도"), "사랑해요 꿈속에서도");
        assert_eq!(trad_to_simp("这世界那么多人"), "这世界那么多人");
        // Full idempotency
        let sample = "為甚麼彷彿聽見風聲與雲海轉動，Baby 我愛妳！";
        assert_eq!(trad_to_simp(&trad_to_simp(sample)), trad_to_simp(sample));
    }

    #[test]
    fn trad_zh_mixed_language_partial_trad_and_per_line_precision() {
        let mk_lrc = |orig: &str, tr: Option<&str>| {
            parse_lrc_lyrics(orig, tr, "Test").expect("valid test lrc")
        };

        // 1. Heavy English + Traditional Chinese song (Hanzi < 30% of letters!) where translation
        //    only mirrors Chinese in Simplified & repeats/omits English -> MUST hide whole track!
        let heavy_en_echo_trad = mk_lrc(
            "[00:05.00]Baby don't cry 今夜我好想妳\n\
             [00:10.00]I love you forever 這世界那麼美\n\
             [00:15.00]Oh yeah yeah yeah\n\
             [00:20.00]Hold my hand tonight 聽見風聲\n",
            Some(
                "[00:05.00]Baby don't cry 今夜我好想你\n\
                 [00:10.00]I love you forever 这世界那么美\n\
                 [00:15.00]Oh yeah yeah yeah\n\
                 [00:20.00]Hold my hand tonight 听见风声\n",
            ),
        );
        assert!(has_redundant_trad_zh_translation(&heavy_en_echo_trad));
        let f_echo = TradZhTranslationFilter::analyze(&heavy_en_echo_trad);
        assert!(f_echo.hide_all);
        assert!(f_echo.hide_redundant_lines);

        // 2. Bilingual song where English lines have NO translation (`None`), while Trad-ZH lines
        //    have redundant Simp-ZH mirrors (Hanzi < 25% of song letters!) -> MUST hide whole track!
        let en_untranslated_trad_mirror = mk_lrc(
            "[00:05.00]Never gonna give you up tonight\n\
             [00:10.00]Never gonna let you down forever\n\
             [00:15.00]這世界那麼多人\n\
             [00:20.00]聽見風聲與雲海轉動\n",
            Some(
                "[00:15.00]这世界那么多人\n\
                 [00:20.00]听见风声与云海转动\n",
            ),
        );
        assert!(has_redundant_trad_zh_translation(&en_untranslated_trad_mirror));

        // 3. Mixed Trad-ZH + English bilingual song where English lines have REAL Chinese
        //    translations while Trad-ZH lines only have redundant Trad->Simp mirrors:
        //    - Song-level `has_redundant_trad_zh_translation` MUST return `false` (do NOT hide English->ZH!)
        //    - Per-line helper MUST hide ONLY the redundant Trad-ZH lines and KEEP English->ZH!
        let mixed_bilingual_real_tr = mk_lrc(
            "[00:05.00]Baby don't cry tonight\n\
             [00:10.00]這世界那麼多人\n\
             [00:15.00]Hold my hand forever\n\
             [00:20.00]Baby 我愛妳\n\
             [00:25.00]Baby don't cry 今夜我想妳\n\
             [00:30.00]我在天涯海角\n",
            Some(
                "[00:05.00]宝贝今晚别哭泣\n\
                 [00:10.00]这世界那么多人\n\
                 [00:15.00]永远握紧我的手\n\
                 [00:20.00]Baby 我爱你\n\
                 [00:25.00]宝贝别哭 今夜我想你\n\
                 [00:30.00]我在天涯海角\n",
            ),
        );
        assert!(
            !has_redundant_trad_zh_translation(&mixed_bilingual_real_tr),
            "must NOT blanket-hide a bilingual track that has genuine English->Chinese translations"
        );
        let filter = TradZhTranslationFilter::analyze(&mixed_bilingual_real_tr);
        assert!(!filter.hide_all);
        assert!(filter.hide_redundant_lines);
        // Line 0: English -> real Chinese translation => KEEP!
        assert!(!filter.should_hide_line(&mixed_bilingual_real_tr.lines[0]));
        assert!(!is_redundant_trad_zh_line_translation(
            "Baby don't cry tonight",
            "宝贝今晚别哭泣"
        ));
        // Line 1: Trad-ZH -> redundant Simp-ZH => HIDE!
        assert!(filter.should_hide_line(&mixed_bilingual_real_tr.lines[1]));
        assert!(is_redundant_trad_zh_line_translation(
            "這世界那麼多人",
            "这世界那么多人"
        ));
        // Line 2: English -> real Chinese translation => KEEP!
        assert!(!filter.should_hide_line(&mixed_bilingual_real_tr.lines[2]));
        // Line 3: Mixed English + Trad-ZH with echoed English => HIDE!
        assert!(filter.should_hide_line(&mixed_bilingual_real_tr.lines[3]));
        assert!(is_redundant_trad_zh_line_translation(
            "Baby 我愛妳",
            "Baby 我爱你"
        ));
        // Line 4: Mixed English + Trad-ZH where English WAS translated into Chinese => KEEP!
        assert!(!filter.should_hide_line(&mixed_bilingual_real_tr.lines[4]));
        assert!(!is_redundant_trad_zh_line_translation(
            "Baby don't cry 今夜我想妳",
            "宝贝别哭 今夜我想你"
        ));
        // Line 5: Shared-only Hanzi echoed verbatim inside a Trad-ZH song => HIDE!
        assert!(filter.should_hide_line(&mixed_bilingual_real_tr.lines[5]));

        // 4. Mostly shared CJK chars with only 1 Traditional char (`"我愛你"` / `"我爱你"`)
        //    and contextual `著 -> 着` (`"看著你"` / `"看着你"`) -> MUST hide!
        let one_trad_char = mk_lrc(
            "[00:05.00]我愛你\n[00:10.00]我在天涯海角\n",
            Some("[00:05.00]我爱你\n[00:10.00]我在天涯海角\n"),
        );
        assert!(has_redundant_trad_zh_translation(&one_trad_char));
        assert!(is_redundant_trad_zh_line_translation("我愛你", "我爱你"));

        let contextual_zhe = mk_lrc(
            "[00:05.00]看著你笑著走\n",
            Some("[00:05.00]看着你笑着走\n"),
        );
        assert!(has_redundant_trad_zh_translation(&contextual_zhe));
        assert!(is_redundant_trad_zh_line_translation("看著你笑著走", "看着你笑着走"));

        // Pure Simplified using `著名` unchanged -> MUST NOT trigger song-level Trad detector!
        let simp_zhuming = mk_lrc(
            "[00:05.00]你在著名的地方\n",
            Some("[00:05.00]你在著名的地方\n"),
        );
        assert!(!has_redundant_trad_zh_translation(&simp_zhuming));

        // 5. Mixed Traditional + Simplified Chinese lyrics (where Simplified chars outnumber
        //    Traditional chars, `"歌词不止有繁体"`) with Simp-ZH mirror -> MUST hide!
        let mixed_trad_and_simp = mk_lrc(
            "[00:05.00]这世界那么多人\n\
             [00:10.00]爱与梦听见风声与云海转动\n\
             [00:15.00]多幸運我有個我們\n",
            Some(
                "[00:05.00]这世界那么多人\n\
                 [00:10.00]爱与梦听见风声与云海转动\n\
                 [00:15.00]多幸运我有个我们\n",
            ),
        );
        assert!(has_redundant_trad_zh_translation(&mixed_trad_and_simp));

        // 6. HK/TW spelling variants (`為甚麼`/`彷彿`/`藉口`), punctuation/full-width differences,
        //    and omitted English ad-libs (`"Oh yeah 這世界那麼多人"` -> `"这世界那么多人"`) -> MUST hide!
        assert!(is_redundant_trad_zh_line_translation(
            "為甚麼彷彿總是找藉口！",
            "为什么仿佛总是找借口"
        ));
        assert!(is_redundant_trad_zh_line_translation(
            "Ｂａｂｙ　Don't cry，我愛妳！",
            "baby don’t cry 我爱你"
        ));
        assert!(is_redundant_trad_zh_line_translation(
            "Oh yeah 這世界那麼多人",
            "这世界那么多人"
        ));
        // Long Chinese line where a trailing English word WAS translated -> MUST keep!
        assert!(!is_redundant_trad_zh_line_translation(
            "這世界那麼多人多幸運我有個我們永遠陪著你 baby",
            "这世界那么多人多幸运我有个我们永远陪着你 宝贝"
        ));

        // 7. Cantonese Trad-ZH -> Simp-ZH mirror vs genuine Cantonese -> Mandarin semantic translation
        let canto_mirror = mk_lrc(
            "[00:05.00]你話過唔會離開嘅，點解而家變咗樣\n",
            Some("[00:05.00]你话过唔会离开嘅，点解而家变咗样\n"),
        );
        assert!(has_redundant_trad_zh_translation(&canto_mirror));

        let canto_semantic = mk_lrc(
            "[00:05.00]你話過唔會離開嘅，點解而家變咗樣\n\
             [00:10.00]佢哋話今日唔返嚟食飯\n",
            Some(
                "[00:05.00]你说过不会离开的，为什么现在变了样\n\
                 [00:10.00]他们说今天不回来吃饭\n",
            ),
        );
        assert!(!has_redundant_trad_zh_translation(&canto_semantic));
        assert!(!is_redundant_trad_zh_line_translation(
            "點解你會唔開心",
            "为什么你会不开心"
        ));

        // 8. ZERO false positives on Japanese (including a lone short Kanji line inside a JP song!),
        //    Korean, and English songs!
        let jp_with_kanji_line = mk_lrc(
            "[00:01.00]夢の中で君を愛してる\n\
             [00:05.00]ずっと忘れないよこの時間\n\
             [00:10.00]永遠\n",
            Some(
                "[00:01.00]在梦中我爱着你\n\
                 [00:05.00]永远不会忘记这段时光\n\
                 [00:10.00]永远\n",
            ),
        );
        assert!(!has_redundant_trad_zh_translation(&jp_with_kanji_line));
        let jp_filter = TradZhTranslationFilter::analyze(&jp_with_kanji_line);
        assert!(!jp_filter.hide_all);
        assert!(!jp_filter.hide_redundant_lines);
        assert!(!jp_filter.should_hide_line(&jp_with_kanji_line.lines[0]));
        assert!(!jp_filter.should_hide_line(&jp_with_kanji_line.lines[1]));
        assert!(
            !jp_filter.should_hide_line(&jp_with_kanji_line.lines[2]),
            "short pure-Kanji line inside a Japanese song must NEVER be hidden"
        );
        assert!(!is_redundant_trad_zh_line_translation(
            "夢の中で君を愛してる",
            "在梦中我爱着你"
        ));
        assert!(!is_redundant_trad_zh_line_translation(
            "사랑해요 꿈속에서도",
            "在梦里也爱着你"
        ));
        assert!(!is_redundant_trad_zh_line_translation(
            "Never gonna give you up",
            "永远不会放弃你"
        ));
        // Even with TTML `xml:lang="zh-Hant"`, English translation is NEVER hidden!
        let ttml_hant_en = r#"<?xml version="1.0" encoding="UTF-8"?>
        <tt xmlns="http://www.w3.org/ns/ttml" xmlns:ttm="http://www.w3.org/ns/ttml#metadata" xml:lang="zh-Hant">
          <body><div>
            <p begin="00:01.000" end="00:04.000">這世界那麼多人<span ttm:role="x-translation">So many people in this world</span></p>
          </div></body>
        </tt>"#;
        let parsed_hant_en = parse_ttml_lyrics(ttml_hant_en, "TTML").expect("parse hant en");
        assert!(!has_redundant_trad_zh_translation(&parsed_hant_en));
    }

    #[test]
    fn test_local_lyrics_query_sanitization_sibling_sidecar_and_trad_simp_index() {
        // 1. Query sanitization strips generic tags, track numbers, format brackets, and splits compact Artist-Title
        let (t1, a1, al1) = sanitize_local_lyrics_query(
            "01. 周杰伦-晴天 [Hi-Res 24bit]",
            "未知艺人",
            "Downloads",
            false,
        );
        assert_eq!(t1, "晴天");
        assert_eq!(a1, "周杰伦");
        assert_eq!(al1, "");

        let (t2, a2, al2) = sanitize_local_lyrics_query("夜曲 (FLAC)", "周杰伦", "十一月的萧邦", true);
        assert_eq!(t2, "夜曲");
        assert_eq!(a2, "周杰伦");
        assert_eq!(al2, "十一月的萧邦");

        // 2. Traditional/Simplified index normalization produces identical lookup keys
        assert_eq!(
            normalize_lyrics_index_key("周杰倫"),
            normalize_lyrics_index_key("周杰伦")
        );
        assert_eq!(
            normalize_lyrics_index_key("葉惠美"),
            normalize_lyrics_index_key("叶惠美")
        );

        // 3. Sibling sidecar fuzzy fallback (`01. 晴天.flac` finds `周杰伦-晴天.lrc` in same folder)
        let tmp_dir = std::env::temp_dir().join(format!(
            "amlight_sidecar_fuzzy_{}_{}",
            std::process::id(),
            unix_now_secs_lyrics()
        ));
        let _ = std::fs::create_dir_all(&tmp_dir);
        let audio = tmp_dir.join("01. 晴天.flac");
        let lrc = tmp_dir.join("周杰伦-晴天.lrc");
        let _ = std::fs::write(&audio, b"dummy");
        let _ = std::fs::write(
            &lrc,
            "[00:01.00]故事的小黄花\n[00:05.00]从出生那年就飘着\n",
        );

        let found = parse_sidecar_lyrics_for_audio_path_ex(&audio, "晴天", "周杰伦")
            .expect("sibling normalized sidecar .lrc must be resolved");
        assert_eq!(found.lines.len(), 2);
        assert!(found.source_name.contains("本地"));

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn test_tiered_duration_tolerance_edition_guard_unsynced_fallback_and_disk_cache() {
        // 1. Tiered duration gate: 4.5s drift passes with 6.0s tol when edition matches,
        //    but REJECTS Live / Remix / TV-Size mismatches!
        let studio_ok = strict_catalog_match_score_with_tol(
            "晴天",
            "周杰伦",
            269.0,
            "晴天",
            "周杰伦",
            273.5,
            6.0,
        );
        assert!(
            studio_ok.is_some_and(|s| s > 0.0),
            "4.5s studio duration drift within 6.0s relaxed gate should pass"
        );

        let strict_reject = strict_catalog_match_score_with_tol(
            "晴天",
            "周杰伦",
            269.0,
            "晴天",
            "周杰伦",
            273.5,
            2.5,
        );
        assert_eq!(strict_reject, None, "4.5s drift must fail 2.5s strict gate");

        let live_reject = strict_catalog_match_score_with_tol(
            "晴天",
            "周杰伦",
            269.0,
            "晴天 (Live)",
            "周杰伦",
            270.0,
            6.0,
        );
        assert_eq!(live_reject, None, "Live edition mismatch must be rejected even with close duration");

        let remix_reject = strict_catalog_match_score_with_tol(
            "晴天",
            "周杰伦",
            269.0,
            "晴天 (DJ Remix)",
            "周杰伦",
            269.5,
            6.0,
        );
        assert_eq!(remix_reject, None, "Remix edition mismatch must be rejected");

        // 2. Unsynced plain lyrics fallback + instrumental rejection
        let plain = parse_unsynced_plain_lyrics(
            "故事的小黄花\n从出生那年就飘着\n童年的荡秋千\n",
            180.0,
            "LRCLIB (纯文本)",
        )
        .expect("valid plain text lyrics should parse");
        assert!(!plain.is_syllable_synced);
        assert_eq!(plain.lines.len(), 3);
        assert!(
            parse_unsynced_plain_lyrics("纯音乐，请欣赏\n", 180.0, "Test").is_none(),
            "instrumental placeholder must be rejected"
        );

        // 3. QQMusic source pref is part of cycle
        assert_eq!(LyricsSourcePref::QQMusic.label(), "QQ 音乐");
        assert!(LyricsSourcePref::ALL.contains(&LyricsSourcePref::QQMusic));

        // 4. Persistent online lyrics disk cache roundtrip, pruning, and manual invalidation
        let tmp_dir = std::env::temp_dir().join(format!(
            "amlight_lyr_disk_cache_{}_{}",
            std::process::id(),
            unix_now_secs_lyrics()
        ));
        let _ = std::fs::create_dir_all(&tmp_dir);
        set_test_online_lyrics_cache_dir_override(Some(tmp_dir.clone()));

        let parsed = parse_lrc_lyrics(
            "[00:01.00]故事的小黄花\n[00:05.00]从出生那年就飘着\n",
            None,
            "QQ 音乐",
        )
        .expect("parse lrc");
        let cache_key = make_lyrics_cache_key(Some("local:test_disk_1"), "晴天", "周杰伦");
        save_local_online_lyrics_disk_cache(&cache_key, &parsed);
        let loaded = load_local_online_lyrics_disk_cache(&cache_key)
            .expect("saved online lyrics must reload from disk cache");
        assert_eq!(loaded.lines.len(), 2);
        assert_eq!(loaded.source_name, "QQ 音乐");

        // Pruning to max_files=1 drops older extra entries
        save_local_online_lyrics_disk_cache("extra_key_a", &parsed);
        save_local_online_lyrics_disk_cache("extra_key_b", &parsed);
        prune_online_lyrics_disk_cache_if_needed(&tmp_dir, 1);
        let remaining = std::fs::read_dir(&tmp_dir)
            .unwrap()
            .flatten()
            .filter(|e| e.path().extension().and_then(|x| x.to_str()) == Some("json"))
            .count();
        assert_eq!(remaining, 1);

        // Invalidation clears both memory and disk cache for the track
        save_local_online_lyrics_disk_cache(&cache_key, &parsed);
        invalidate_lyrics_cache_for_track(Some("local:test_disk_1"), "晴天", "周杰伦");
        assert!(load_local_online_lyrics_disk_cache(&cache_key).is_none());

        set_test_online_lyrics_cache_dir_override(None);
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn offset_tag_shifts_yrc_and_lrc_timestamps_with_zero_clamp() {
        // 1. YRC `[offset:+500]` shifts timestamps 0.5s EARLIER (clamping <0 to 0.0)
        let yrc_pos = "\
[offset:+500]
[200,1000](200,400,0)早(600,600,0)安
[5000,2000](5000,800,0)晴(5800,1200,0)天
";
        let tr_no_offset = "[00:00.20]Good morning\n[00:05.00]Sunny day\n";
        let parsed_pos = parse_yrc_lyrics(yrc_pos, Some(tr_no_offset)).expect("yrc +500");
        assert!(parsed_pos.is_syllable_synced);
        assert_eq!(parsed_pos.lines.len(), 2);
        // Line 0: 0.2s - 0.5s -> clamped to 0.0s; word 0: [0.0, 0.1], word 1: [0.1, 0.7]
        assert!((parsed_pos.lines[0].start_sec - 0.0).abs() < 1e-6);
        assert!((parsed_pos.lines[0].syllables[0].start_sec - 0.0).abs() < 1e-6);
        assert!((parsed_pos.lines[0].syllables[0].end_sec - 0.1).abs() < 1e-6);
        assert!((parsed_pos.lines[0].syllables[1].start_sec - 0.1).abs() < 1e-6);
        assert!((parsed_pos.lines[0].syllables[1].end_sec - 0.7).abs() < 1e-6);
        assert_eq!(parsed_pos.lines[0].translation.as_deref(), Some("Good morning"));
        // Line 1: 5.0s - 0.5s = 4.5s; end = 7.0s - 0.5s = 6.5s
        assert!((parsed_pos.lines[1].start_sec - 4.5).abs() < 1e-6);
        assert!((parsed_pos.lines[1].end_sec - 6.5).abs() < 1e-6);
        assert!((parsed_pos.lines[1].syllables[0].start_sec - 4.5).abs() < 1e-6);
        assert!((parsed_pos.lines[1].syllables[0].end_sec - 5.3).abs() < 1e-6);
        assert!((parsed_pos.lines[1].syllables[1].start_sec - 5.3).abs() < 1e-6);
        assert!((parsed_pos.lines[1].syllables[1].end_sec - 6.5).abs() < 1e-6);
        assert_eq!(parsed_pos.lines[1].translation.as_deref(), Some("Sunny day"));

        // 2. YRC `[offset:-500]` delays timestamps 0.5s LATER
        let yrc_neg = "\
[offset:-500]
[1000,1500](1000,500,0)夜(1500,1000,0)曲
";
        let parsed_neg = parse_yrc_lyrics(yrc_neg, None).expect("yrc -500");
        assert!((parsed_neg.lines[0].start_sec - 1.5).abs() < 1e-6);
        assert!((parsed_neg.lines[0].end_sec - 3.0).abs() < 1e-6);
        assert!((parsed_neg.lines[0].syllables[0].start_sec - 1.5).abs() < 1e-6);
        assert!((parsed_neg.lines[0].syllables[0].end_sec - 2.0).abs() < 1e-6);
        assert!((parsed_neg.lines[0].syllables[1].start_sec - 2.0).abs() < 1e-6);
        assert!((parsed_neg.lines[0].syllables[1].end_sec - 3.0).abs() < 1e-6);

        // 3. LRC `[offset:+500]` shifts line & enhanced `<mm:ss.xx>` word timestamps earlier (clamped at 0)
        let lrc_pos = "\
[OFFSET:+500]
[00:00.20]<00:00.20>Ear<00:00.70>ly<00:01.20>
[00:10.00]<00:10.00>Hel<00:10.40>lo<00:11.00>
";
        let parsed_lrc_pos = parse_lrc_lyrics(lrc_pos, None, "LRC").expect("lrc +500");
        assert!(parsed_lrc_pos.is_syllable_synced);
        assert!((parsed_lrc_pos.lines[0].start_sec - 0.0).abs() < 1e-6);
        assert!((parsed_lrc_pos.lines[0].syllables[0].start_sec - 0.0).abs() < 1e-6);
        assert!((parsed_lrc_pos.lines[0].syllables[1].start_sec - 0.2).abs() < 1e-6);
        assert!((parsed_lrc_pos.lines[0].syllables[1].end_sec - 0.7).abs() < 1e-6);
        assert!((parsed_lrc_pos.lines[1].start_sec - 9.5).abs() < 1e-6);
        assert!((parsed_lrc_pos.lines[1].syllables[0].start_sec - 9.5).abs() < 1e-6);
        assert!((parsed_lrc_pos.lines[1].syllables[1].start_sec - 9.9).abs() < 1e-6);
        assert!((parsed_lrc_pos.lines[1].syllables[1].end_sec - 10.5).abs() < 1e-6);

        // 4. LRC `[offset:-500]` delays line timestamps 0.5s later
        let lrc_neg = "[offset:-500]\n[00:02.00]Delayed line\n[00:05.00]Next line\n";
        let parsed_lrc_neg = parse_lrc_lyrics(lrc_neg, None, "LRC").expect("lrc -500");
        assert!((parsed_lrc_neg.lines[0].start_sec - 2.5).abs() < 1e-6);
        assert!((parsed_lrc_neg.lines[1].start_sec - 5.5).abs() < 1e-6);

        // 5. Extreme corrupt offset (> ±60s) is safely ignored
        let lrc_corrupt = "[offset:99999999]\n[00:10.00]Safe line\n";
        let parsed_corrupt = parse_lrc_lyrics(lrc_corrupt, None, "LRC").expect("lrc corrupt");
        assert!((parsed_corrupt.lines[0].start_sec - 10.0).abs() < 1e-6);
    }

    #[test]
    fn numeric_titles_preserved_in_query_sanitization_and_stem_stripping() {
        assert_eq!(strip_leading_track_num_from_stem("21 Guns"), "21 Guns");
        assert_eq!(strip_leading_track_num_from_stem("1989"), "1989");
        assert_eq!(
            strip_leading_track_num_from_stem("99 Red Balloons"),
            "99 Red Balloons"
        );
        assert_eq!(strip_leading_track_num_from_stem("01 - 21 Guns"), "21 Guns");
        assert_eq!(
            strip_leading_track_num_from_stem("03. Track Name"),
            "Track Name"
        );
        assert_eq!(strip_leading_track_num_from_stem("01_21 Guns"), "21 Guns");
        assert_eq!(strip_leading_track_num_from_stem("01、晴天"), "晴天");

        let (t1, a1, _) = sanitize_local_lyrics_query("21 Guns", "Green Day", "21st Century Breakdown", true);
        assert_eq!(t1, "21 Guns");
        assert_eq!(a1, "Green Day");

        let (t2, a2, _) = sanitize_local_lyrics_query("1989 [FLAC]", "Taylor Swift", "1989", true);
        assert_eq!(t2, "1989");
        assert_eq!(a2, "Taylor Swift");

        let (t3, a3, _) = sanitize_local_lyrics_query("01 - 21 Guns", "Green Day", "", false);
        assert_eq!(t3, "21 Guns");
        assert_eq!(a3, "Green Day");

        let (t4, a4, _) = sanitize_local_lyrics_query("03. Track Name [Hi-Res]", "Some Artist", "", false);
        assert_eq!(t4, "Track Name");
        assert_eq!(a4, "Some Artist");

        let (t5, a5, _) = sanitize_local_lyrics_query("01 - 周杰伦 - 晴天", "未知艺人", "Downloads", false);
        assert_eq!(t5, "晴天");
        assert_eq!(a5, "周杰伦");
    }

    #[tokio::test]
    async fn local_music_matches_netease_eapi_yrc_parity_translation_and_romaji() {
        use std::sync::Arc;

        let yrc_tr_payload = serde_json::json!({
            "code": 200,
            "yrc": {
                "lyric": "{\"t\":0,\"c\":[{\"tx\":\"作词: \"},{\"tx\":\"方文山\"}]}\n[1000,2000](1000,800,0)晴(1800,1200,0)天\n[4000,2000](4000,900,0)刮(4900,1100,0)风"
            },
            "ytlrc": {
                "lyric": "[1000,2000](1000,2000,0)Sunny Day\n[4000,2000](4000,2000,0)Windy"
            }
        });
        let yrc_roma_payload = serde_json::json!({
            "code": 200,
            "yrc": {
                "lyric": "[2000,2200](2000,700,0)夜(2700,500,0)に(3200,1000,0)駆ける"
            },
            "yromalrc": {
                "lyric": "[2000,2200](2000,2200,0)yo ru ni ka ke ru"
            }
        });

        let mut mock = TestOnlineLyricsMock::default();
        mock.netease_candidates.push(
            crate::netease_api::NetEaseLyricSearchCandidate {
                id: 186016,
                name: "晴天".to_string(),
                artists: "周杰伦".to_string(),
                album: "叶惠美".to_string(),
                alias: String::new(),
                duration_sec: 269.4,
            },
        );
        mock.netease_candidates.push(
            crate::netease_api::NetEaseLyricSearchCandidate {
                id: 1409311773,
                name: "夜に駆ける".to_string(),
                artists: "YOASOBI".to_string(),
                album: "THE BOOK".to_string(),
                alias: String::new(),
                duration_sec: 261.0,
            },
        );
        mock.netease_lyrics_json.insert(186016, yrc_tr_payload);
        mock.netease_lyrics_json.insert(1409311773, yrc_roma_payload);

        let mock_arc = Arc::new(mock);
        let _guard = install_test_online_lyrics_mock(mock_arc);

        // 1. YRC + ytlrc + JSON songwriters parity: NetEase backend vs Local Music
        let ne_direct = fetch_lyrics_with_pref_ex(
            LyricsSourcePref::Auto,
            Some("ne:186016".to_string()),
            "晴天".to_string(),
            "周杰伦".to_string(),
            "叶惠美".to_string(),
            269.0,
            "cn".to_string(),
            None,
            true,
            false,
        )
        .await
        .expect("NetEase direct YRC");

        let local_matched = fetch_lyrics_with_pref_ex(
            LyricsSourcePref::Auto,
            Some("local:parity_qingtian_1".to_string()),
            "晴天".to_string(),
            "周杰伦".to_string(),
            "叶惠美".to_string(),
            269.0,
            "cn".to_string(),
            None,
            true,
            false,
        )
        .await
        .expect("Local matched YRC");

        assert!(local_matched.is_syllable_synced);
        assert_eq!(local_matched.source_name, ne_direct.source_name);
        assert_eq!(local_matched.source_name, "网易云逐字歌词 (YRC)");
        assert_eq!(local_matched.songwriters, ne_direct.songwriters);
        assert_eq!(local_matched.content_hash(), ne_direct.content_hash());
        assert_eq!(local_matched.lines.len(), ne_direct.lines.len());
        for (l_loc, l_ne) in local_matched.lines.iter().zip(ne_direct.lines.iter()) {
            assert_eq!(l_loc.text, l_ne.text);
            assert_eq!(l_loc.translation, l_ne.translation);
            assert!((l_loc.start_sec - l_ne.start_sec).abs() < 1e-6);
            assert!((l_loc.end_sec - l_ne.end_sec).abs() < 1e-6);
            assert_eq!(l_loc.syllables.len(), l_ne.syllables.len());
            for (s_loc, s_ne) in l_loc.syllables.iter().zip(l_ne.syllables.iter()) {
                assert_eq!(s_loc.text, s_ne.text);
                assert!((s_loc.start_sec - s_ne.start_sec).abs() < 1e-6);
                assert!((s_loc.end_sec - s_ne.end_sec).abs() < 1e-6);
            }
        }

        // 2. YRC + yromalrc (romaji) parity: NetEase backend vs Local Music
        let ne_roma = fetch_lyrics_with_pref_ex(
            LyricsSourcePref::Auto,
            Some("ne:1409311773".to_string()),
            "夜に駆ける".to_string(),
            "YOASOBI".to_string(),
            "THE BOOK".to_string(),
            261.0,
            "cn".to_string(),
            None,
            true,
            false,
        )
        .await
        .expect("NetEase direct YRC roma");

        let local_roma = fetch_lyrics_with_pref_ex(
            LyricsSourcePref::Auto,
            Some("local:parity_yoasobi_1".to_string()),
            "夜に駆ける".to_string(),
            "YOASOBI".to_string(),
            "THE BOOK".to_string(),
            261.0,
            "cn".to_string(),
            None,
            true,
            false,
        )
        .await
        .expect("Local matched YRC roma");

        assert_eq!(local_roma.source_name, "网易云逐字歌词 (YRC·音译)");
        assert_eq!(local_roma.content_hash(), ne_roma.content_hash());
        assert_eq!(
            local_roma.lines[0].translation.as_deref(),
            Some("yo ru ni ka ke ru")
        );
    }

    #[tokio::test]
    async fn local_sidecar_yrc_ttml_precedence_and_lrc_strict_2s_upgrade_or_fallback() {
        use std::sync::atomic::Ordering;
        use std::sync::Arc;

        let root = std::env::temp_dir().join(format!(
            "amlight_local_upgrade_{}_{}",
            std::process::id(),
            unix_now_secs_lyrics()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("mkdir");

        let yrc_json = serde_json::json!({
            "code": 200,
            "yrc": {
                "lyric": "[1000,2000](1000,1000,0)在(2000,1000,0)线"
            },
            "ytlrc": {
                "lyric": "[1000,2000](1000,2000,0)Online Word Sync"
            }
        });

        // Case A: Sidecar `.yrc` returns immediately with ZERO online requests
        let audio_yrc = root.join("SidecarYrc.flac");
        std::fs::write(&audio_yrc, b"dummy").expect("write audio");
        std::fs::write(
            audio_yrc.with_extension("yrc"),
            "[1000,1500](1000,700,0)本(1700,800,0)地\n",
        )
        .expect("write sidecar yrc");
        let tid_yrc = "local:sidecar_yrc_precedence".to_string();
        register_local_track_path(&tid_yrc, audio_yrc.clone());

        let mut mock_a = TestOnlineLyricsMock::default();
        mock_a.netease_candidates.push(
            crate::netease_api::NetEaseLyricSearchCandidate {
                id: 9001,
                name: "晴天".to_string(),
                artists: "周杰伦".to_string(),
                album: String::new(),
                alias: String::new(),
                duration_sec: 269.0,
            },
        );
        mock_a.netease_lyrics_json.insert(9001, yrc_json.clone());
        let mock_a = Arc::new(mock_a);
        {
            let _g = install_test_online_lyrics_mock(mock_a.clone());
            let res = fetch_lyrics_with_pref_ex(
                LyricsSourcePref::Auto,
                Some(tid_yrc.clone()),
                "晴天".to_string(),
                "周杰伦".to_string(),
                String::new(),
                269.0,
                "cn".to_string(),
                Some("fake_am_token".to_string()),
                true,
                false,
            )
            .await
            .expect("sidecar yrc");
            assert!(res.is_syllable_synced);
            assert_eq!(res.lines[0].text, "本地");
            assert!(res.source_name.contains("本地"));
            assert_eq!(mock_a.netease_search_calls.load(Ordering::SeqCst), 0);
            assert_eq!(mock_a.am_catalog_calls.load(Ordering::SeqCst), 0);
        }

        // Case B: Sidecar `.ttml` also returns immediately with ZERO online requests
        let audio_ttml = root.join("SidecarTtml.flac");
        std::fs::write(&audio_ttml, b"dummy").expect("write audio");
        std::fs::write(
            audio_ttml.with_extension("ttml"),
            r#"<tt xmlns="http://www.w3.org/ns/ttml"><body><div><p begin="00:01.000" end="00:03.000"><span begin="00:01.000" end="00:02.000">Local</span><span begin="00:02.000" end="00:03.000">TTML</span></p></div></body></tt>"#,
        )
        .expect("write sidecar ttml");
        let tid_ttml = "local:sidecar_ttml_precedence".to_string();
        register_local_track_path(&tid_ttml, audio_ttml.clone());
        {
            let _g = install_test_online_lyrics_mock(mock_a.clone());
            let res = fetch_lyrics_with_pref_ex(
                LyricsSourcePref::Auto,
                Some(tid_ttml.clone()),
                "晴天".to_string(),
                "周杰伦".to_string(),
                String::new(),
                269.0,
                "cn".to_string(),
                Some("fake_am_token".to_string()),
                true,
                false,
            )
            .await
            .expect("sidecar ttml");
            assert!(res.is_syllable_synced);
            assert!(res.source_name.contains("TTML"));
            assert_eq!(mock_a.netease_search_calls.load(Ordering::SeqCst), 0);
        }

        // Case C: Line-only local `.lrc` is stashed as fallback and UPGRADED when online
        // syllable candidate matches within strict `<= 2.0s` (269.0s vs 270.8s -> delta 1.8s)
        let audio_lrc = root.join("Upgradeable.flac");
        std::fs::write(&audio_lrc, b"dummy").expect("write audio");
        std::fs::write(
            audio_lrc.with_extension("lrc"),
            "[00:01.00]本地行级兜底歌词\n",
        )
        .expect("write sidecar lrc");
        let tid_lrc = "local:sidecar_lrc_upgrade".to_string();
        register_local_track_path(&tid_lrc, audio_lrc.clone());

        let mut mock_within = TestOnlineLyricsMock::default();
        mock_within.netease_candidates.push(
            crate::netease_api::NetEaseLyricSearchCandidate {
                id: 9002,
                name: "晴天".to_string(),
                artists: "周杰伦".to_string(),
                album: String::new(),
                alias: String::new(),
                duration_sec: 270.8, // delta = 1.8s <= 2.0s
            },
        );
        mock_within.netease_lyrics_json.insert(9002, yrc_json.clone());
        let mock_within = Arc::new(mock_within);
        {
            let _g = install_test_online_lyrics_mock(mock_within.clone());
            let res = fetch_lyrics_with_pref_ex(
                LyricsSourcePref::Auto,
                Some(tid_lrc.clone()),
                "晴天".to_string(),
                "周杰伦".to_string(),
                String::new(),
                269.0,
                "cn".to_string(),
                None,
                true,
                false,
            )
            .await
            .expect("upgraded to online yrc");
            assert!(res.is_syllable_synced);
            assert_eq!(res.source_name, "网易云逐字歌词 (YRC)");
            assert_eq!(res.lines[0].text, "在线");
            assert_eq!(
                res.lines[0].translation.as_deref(),
                Some("Online Word Sync")
            );
        }

        // Case D: Duration delta > 2.0s (269.0s vs 271.5s -> delta 2.5s) MUST reject online
        // upgrade and fall back cleanly to the stashed local `.lrc`!
        let mut mock_drift = TestOnlineLyricsMock::default();
        mock_drift.netease_candidates.push(
            crate::netease_api::NetEaseLyricSearchCandidate {
                id: 9003,
                name: "晴天".to_string(),
                artists: "周杰伦".to_string(),
                album: String::new(),
                alias: String::new(),
                duration_sec: 271.5, // delta = 2.5s > 2.0s!
            },
        );
        mock_drift.netease_lyrics_json.insert(9003, yrc_json);
        let mock_drift = Arc::new(mock_drift);
        {
            let _g = install_test_online_lyrics_mock(mock_drift.clone());
            let res = fetch_lyrics_with_pref_ex(
                LyricsSourcePref::Auto,
                Some(tid_lrc.clone()),
                "晴天".to_string(),
                "周杰伦".to_string(),
                String::new(),
                269.0,
                "cn".to_string(),
                None,
                true,
                false,
            )
            .await
            .expect("fallback to local lrc");
            assert!(!res.is_syllable_synced);
            assert_eq!(res.lines[0].text, "本地行级兜底歌词");
            assert!(res.source_name.contains("本地"));
            assert_eq!(mock_drift.netease_lyric_calls.load(Ordering::SeqCst), 0);
            assert_eq!(mock_drift.lrclib_calls.load(Ordering::SeqCst), 0);
        }

        remove_local_track_path(&tid_yrc);
        remove_local_track_path(&tid_ttml);
        remove_local_track_path(&tid_lrc);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn local_track_prefers_netease_eapi_first_even_with_am_token_for_cjk_and_non_cjk() {
        use std::sync::atomic::Ordering;
        use std::sync::Arc;

        let ne_en_yrc = serde_json::json!({
            "code": 200,
            "yrc": {
                "lyric": "[1000,2000](1000,1000,0)Do (2000,1000,0)you"
            },
            "ytlrc": {
                "lyric": "[1000,2000](1000,2000,0)你是否"
            }
        });
        let ne_cjk_yrc = serde_json::json!({
            "code": 200,
            "yrc": {
                "lyric": "[1000,2000](1000,1000,0)故(2000,1000,0)事"
            }
        });
        let am_ttml_json = serde_json::json!({
            "data": [{
                "attributes": {
                    "ttml": r#"<tt xmlns="http://www.w3.org/ns/ttml"><body><div><p begin="00:03.000" end="00:05.000"><span begin="00:03.000" end="00:04.000">Apple</span><span begin="00:04.000" end="00:05.000">Shifted</span></p></div></body></tt>"#
                }
            }]
        });

        let mut mock = TestOnlineLyricsMock::default();
        mock.netease_candidates.push(
            crate::netease_api::NetEaseLyricSearchCandidate {
                id: 5001,
                name: "21 Guns".to_string(),
                artists: "Green Day".to_string(),
                album: "21st Century Breakdown".to_string(),
                alias: String::new(),
                duration_sec: 321.2,
            },
        );
        mock.netease_candidates.push(
            crate::netease_api::NetEaseLyricSearchCandidate {
                id: 5002,
                name: "晴天".to_string(),
                artists: "周杰伦".to_string(),
                album: "叶惠美".to_string(),
                alias: String::new(),
                duration_sec: 269.1,
            },
        );
        mock.netease_lyrics_json.insert(5001, ne_en_yrc);
        mock.netease_lyrics_json.insert(5002, ne_cjk_yrc);
        mock.qq_candidates.push(crate::am_agent::AgentTrackInput {
            id: "qq:001".to_string(),
            name: "21 Guns".to_string(),
            artist_name: "Green Day".to_string(),
            album_name: "21st Century Breakdown".to_string(),
            duration_sec: 321.0,
            ..Default::default()
        });
        mock.qq_lyrics.insert(
            "qq:001".to_string(),
            parse_lrc_lyrics(
                "[00:01.00]<00:01.00>QQ<00:02.00>Hijack\n",
                Some("[00:01.00]QQ翻译\n"),
                "QQ 音乐逐字",
            )
            .unwrap(),
        );
        mock.am_catalog_items.push(serde_json::json!({
            "id": "1440818842",
            "attributes": {
                "name": "21 Guns",
                "artistName": "Green Day",
                "albumName": "21st Century Breakdown",
                "durationInMillis": 321000.0
            }
        }));
        mock.am_syllable_json
            .insert("1440818842".to_string(), am_ttml_json);

        let mock = Arc::new(mock);
        let _guard = install_test_online_lyrics_mock(mock.clone());

        // 1. Non-CJK English title `"21 Guns"` WITH Apple Music `user_token`:
        //    MUST prefer NetEase EAPI YRC + ytlrc first, zero Apple/AMLL/QQ hijack!
        let en_res = fetch_lyrics_with_pref_ex(
            LyricsSourcePref::Auto,
            Some("local:en_21_guns".to_string()),
            "21 Guns".to_string(),
            "Green Day".to_string(),
            "21st Century Breakdown".to_string(),
            321.0,
            "us".to_string(),
            Some("am_user_token_present".to_string()),
            true,
            false,
        )
        .await
        .expect("English local track must hit NetEase YRC first");
        assert!(en_res.is_syllable_synced);
        assert_eq!(en_res.source_name, "网易云逐字歌词 (YRC)");
        assert_eq!(en_res.lines[0].translation.as_deref(), Some("你是否"));
        assert_eq!(mock.qq_search_calls.load(Ordering::SeqCst), 0);
        assert_eq!(mock.am_catalog_calls.load(Ordering::SeqCst), 0);
        assert_eq!(mock.am_syllable_calls.load(Ordering::SeqCst), 0);
        assert_eq!(mock.amll_calls.load(Ordering::SeqCst), 0);
        assert_eq!(
            mock.snapshot_call_order(),
            vec!["netease_search".to_string(), "netease_lyric:5001".to_string()]
        );

        // 2. CJK title `"晴天"` WITH Apple Music `user_token`:
        //    MUST ALSO prefer NetEase EAPI YRC first, zero Apple/AMLL/QQ calls!
        let cjk_res = fetch_lyrics_with_pref_ex(
            LyricsSourcePref::Auto,
            Some("local:cjk_qingtian".to_string()),
            "晴天".to_string(),
            "周杰伦".to_string(),
            "叶惠美".to_string(),
            269.0,
            "cn".to_string(),
            Some("am_user_token_present".to_string()),
            true,
            false,
        )
        .await
        .expect("CJK local track must hit NetEase YRC first even with AM token");
        assert!(cjk_res.is_syllable_synced);
        assert_eq!(cjk_res.source_name, "网易云逐字歌词 (YRC)");
        assert_eq!(cjk_res.lines[0].text, "故事");
        assert_eq!(mock.qq_search_calls.load(Ordering::SeqCst), 0);
        assert_eq!(mock.am_catalog_calls.load(Ordering::SeqCst), 0);
        assert_eq!(mock.am_syllable_calls.load(Ordering::SeqCst), 0);

        // 3. Fallback when NetEase & QQ miss: Apple/AMLL MUST ALSO enforce strict `<= 2.0s` tolerance
        //    so a 3.0s intro-shifted Apple master is rejected while a <= 2.0s match succeeds!
        let mut fb_mock = TestOnlineLyricsMock::default();
        fb_mock.am_catalog_items.push(serde_json::json!({
            "id": "19990001",
            "attributes": {
                "name": "Fallback Song",
                "artistName": "Fallback Artist",
                "albumName": "Studio Album",
                "durationInMillis": 203000.0 // 3.0s drift > 2.0s!
            }
        }));
        fb_mock.amll_ttml.insert(
            "19990001".to_string(),
            r#"<tt xmlns="http://www.w3.org/ns/ttml"><body><div><p begin="00:01.000" end="00:03.000"><span begin="00:01.000" end="00:02.000">Wrong</span><span begin="00:02.000" end="00:03.000">Master</span></p></div></body></tt>"#.to_string(),
        );
        let fb_mock = Arc::new(fb_mock);
        {
            let _g2 = install_test_online_lyrics_mock(fb_mock.clone());
            let rej = fetch_lyrics_with_pref_ex(
                LyricsSourcePref::Auto,
                Some("local:amll_drift_reject".to_string()),
                "Fallback Song".to_string(),
                "Fallback Artist".to_string(),
                "Studio Album".to_string(),
                200.0,
                "us".to_string(),
                None,
                true,
                false,
            )
            .await;
            assert!(
                rej.is_none(),
                "local fallback to AMLL/Apple MUST reject 3.0s duration mismatch"
            );
            assert_eq!(fb_mock.amll_calls.load(Ordering::SeqCst), 0);
        }
    }

    #[tokio::test]
    async fn stale_line_only_local_disk_cache_upgrades_once_without_refetch_loop() {
        use std::sync::atomic::Ordering;
        use std::sync::Arc;

        let tmp_dir = std::env::temp_dir().join(format!(
            "amlight_stale_cache_upgrade_{}_{}",
            std::process::id(),
            unix_now_secs_lyrics()
        ));
        let _ = std::fs::remove_dir_all(&tmp_dir);
        std::fs::create_dir_all(&tmp_dir).expect("mkdir");
        set_test_online_lyrics_cache_dir_override(Some(tmp_dir.clone()));

        let write_legacy_v1 = |key: &str, lrc: &ParsedLyrics| {
            let v1 = serde_json::json!({
                "version": 1u32,
                "key": key,
                "saved_unix_secs": unix_now_secs_lyrics(),
                "lyrics": lrc
            });
            let path = online_lyrics_cache_file_path(&tmp_dir, key);
            std::fs::write(&path, serde_json::to_vec(&v1).unwrap()).expect("write v1");
        };

        let stale_lrc = parse_lrc_lyrics(
            "[00:01.00]旧版行级缓存\n[00:05.00]第二行\n",
            None,
            "QQ 音乐",
        )
        .unwrap();

        // Scenario 1: Legacy v1 line-only cache when NO online syllable exists ->
        //             attempts online ONCE, falls back cleanly, writes v2 checked marker ->
        //             second call (even with cleared memory cache!) makes ZERO online calls!
        let tid_no_syl = "local:stale_v1_no_syl".to_string();
        let key_no_syl = make_lyrics_cache_key(Some(&tid_no_syl), "冷门歌曲", "冷门歌手");
        write_legacy_v1(&key_no_syl, &stale_lrc);
        invalidate_local_lyrics_cache();

        let empty_mock = Arc::new(TestOnlineLyricsMock::default());
        {
            let _g = install_test_online_lyrics_mock(empty_mock.clone());
            let first = fetch_lyrics_with_pref_ex(
                LyricsSourcePref::Auto,
                Some(tid_no_syl.clone()),
                "冷门歌曲".to_string(),
                "冷门歌手".to_string(),
                String::new(),
                200.0,
                "cn".to_string(),
                None,
                false,
                false,
            )
            .await
            .expect("must fall back to stale line cache");
            assert!(!first.is_syllable_synced);
            assert_eq!(first.lines[0].text, "旧版行级缓存");
            assert_eq!(empty_mock.netease_search_calls.load(Ordering::SeqCst), 1);

            // Simulate app restart by clearing in-memory cache; v2 checked disk cache must prevent loop!
            invalidate_local_lyrics_cache();
            let second = fetch_lyrics_with_pref_ex(
                LyricsSourcePref::Auto,
                Some(tid_no_syl.clone()),
                "冷门歌曲".to_string(),
                "冷门歌手".to_string(),
                String::new(),
                200.0,
                "cn".to_string(),
                None,
                false,
                false,
            )
            .await
            .expect("must reload from checked v2 disk cache");
            assert_eq!(second.lines[0].text, "旧版行级缓存");
            assert_eq!(
                empty_mock.netease_search_calls.load(Ordering::SeqCst),
                1,
                "must NOT repeat online search after v2 syllable_upgrade_checked is persisted"
            );
        }

        // Scenario 2: Legacy v1 line-only cache when online NetEase HAS strict YRC ->
        //             upgrades ONCE to YRC and subsequent restart hits disk with ZERO online calls!
        let tid_upgrade = "local:stale_v1_upgrade_yrc".to_string();
        let key_upgrade = make_lyrics_cache_key(Some(&tid_upgrade), "晴天", "周杰伦");
        write_legacy_v1(&key_upgrade, &stale_lrc);
        invalidate_local_lyrics_cache();

        let mut upgrade_mock = TestOnlineLyricsMock::default();
        upgrade_mock.netease_candidates.push(
            crate::netease_api::NetEaseLyricSearchCandidate {
                id: 7777,
                name: "晴天".to_string(),
                artists: "周杰伦".to_string(),
                album: String::new(),
                alias: String::new(),
                duration_sec: 269.0,
            },
        );
        upgrade_mock.netease_lyrics_json.insert(
            7777,
            serde_json::json!({
                "code": 200,
                "yrc": { "lyric": "[1000,2000](1000,1000,0)升(2000,1000,0)级" }
            }),
        );
        let upgrade_mock = Arc::new(upgrade_mock);
        {
            let _g = install_test_online_lyrics_mock(upgrade_mock.clone());
            let upgraded = fetch_lyrics_with_pref_ex(
                LyricsSourcePref::Auto,
                Some(tid_upgrade.clone()),
                "晴天".to_string(),
                "周杰伦".to_string(),
                String::new(),
                269.0,
                "cn".to_string(),
                None,
                false,
                false,
            )
            .await
            .expect("must upgrade stale v1 line cache to NetEase YRC");
            assert!(upgraded.is_syllable_synced);
            assert_eq!(upgraded.lines[0].text, "升级");
            assert_eq!(upgrade_mock.netease_search_calls.load(Ordering::SeqCst), 1);

            // Clear memory cache and verify disk cache serves upgraded YRC with 0 online calls
            invalidate_local_lyrics_cache();
            let from_disk = fetch_lyrics_with_pref_ex(
                LyricsSourcePref::Auto,
                Some(tid_upgrade.clone()),
                "晴天".to_string(),
                "周杰伦".to_string(),
                String::new(),
                269.0,
                "cn".to_string(),
                None,
                false,
                false,
            )
            .await
            .expect("must hit upgraded v2 syllable disk cache");
            assert!(from_disk.is_syllable_synced);
            assert_eq!(from_disk.lines[0].text, "升级");
            assert_eq!(upgrade_mock.netease_search_calls.load(Ordering::SeqCst), 1);
        }

        // Scenario 3: Local sidecar `.lrc` with no online syllable -> checks ONCE, caches marker,
        //             honors subsequent edits to `.lrc` with 0 network calls, and never resurrects deleted `.lrc`!
        let audio_path = tmp_dir.join("SidecarChecked.flac");
        let lrc_path = audio_path.with_extension("lrc");
        std::fs::write(&audio_path, b"dummy").expect("write audio");
        std::fs::write(&lrc_path, "[00:01.00]初版局部LRC\n").expect("write lrc");
        let tid_sc = "local:sidecar_checked_loop".to_string();
        register_local_track_path(&tid_sc, audio_path.clone());
        invalidate_local_lyrics_cache();

        let sc_mock = Arc::new(TestOnlineLyricsMock::default());
        {
            let _g = install_test_online_lyrics_mock(sc_mock.clone());
            let r1 = fetch_lyrics_with_pref_ex(
                LyricsSourcePref::Auto,
                Some(tid_sc.clone()),
                "独特曲目".to_string(),
                "独立歌手".to_string(),
                String::new(),
                210.0,
                "cn".to_string(),
                None,
                false,
                false,
            )
            .await
            .expect("first fetch returns sidecar lrc");
            assert_eq!(r1.lines[0].text, "初版局部LRC");
            assert_eq!(sc_mock.netease_search_calls.load(Ordering::SeqCst), 1);

            // Edit sidecar `.lrc` + clear memory cache -> sees edited text with 0 network calls!
            std::fs::write(&lrc_path, "[00:01.00]修改后LRC\n").expect("edit lrc");
            invalidate_local_lyrics_cache();
            let r2 = fetch_lyrics_with_pref_ex(
                LyricsSourcePref::Auto,
                Some(tid_sc.clone()),
                "独特曲目".to_string(),
                "独立歌手".to_string(),
                String::new(),
                210.0,
                "cn".to_string(),
                None,
                false,
                false,
            )
            .await
            .expect("second fetch returns updated sidecar lrc");
            assert_eq!(r2.lines[0].text, "修改后LRC");
            assert_eq!(sc_mock.netease_search_calls.load(Ordering::SeqCst), 1);

            // Delete sidecar `.lrc` + clear memory cache -> must NOT resurrect deleted local text!
            let _ = std::fs::remove_file(&lrc_path);
            invalidate_local_lyrics_cache();
            let r3 = fetch_lyrics_with_pref_ex(
                LyricsSourcePref::Auto,
                Some(tid_sc.clone()),
                "独特曲目".to_string(),
                "独立歌手".to_string(),
                String::new(),
                210.0,
                "cn".to_string(),
                None,
                false,
                false,
            )
            .await;
            assert!(r3.is_none(), "deleted sidecar must not be resurrected from disk cache");
            assert_eq!(sc_mock.netease_search_calls.load(Ordering::SeqCst), 2);
        }

        remove_local_track_path(&tid_sc);
        set_test_online_lyrics_cache_dir_override(None);
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }
}

#[cfg(test)]
mod bind_lyrics_hash_tests {
    use super::*;

    fn sample_lrc(extra: &str) -> ParsedLyrics {
        let lrc = format!(
            "[00:01.00]First line here\n[00:04.00]Second line here\n[00:08.00]Third line{extra}\n"
        );
        parse_lrc_lyrics(&lrc, None, "test").expect("parse lrc")
    }

    #[test]
    fn lyrics_bind_with_hash_matches_bind_lyrics_and_skips_rebind() {
        let parsed = sample_lrc("");
        let hash = parsed.content_hash();

        let mut a = LyricsAnimator::default();
        let mut b = LyricsAnimator::default();
        a.bind_lyrics("track:1", &parsed);
        b.bind_lyrics_with_hash("track:1", &parsed, hash);
        assert_eq!(a.track_key, b.track_key);
        assert_eq!(a.bound_content_hash, b.bound_content_hash);
        assert_eq!(b.bound_content_hash, hash);
        assert_eq!(a.line_states.len(), b.line_states.len());
        assert_eq!(b.line_states.len(), parsed.lines.len());

        // Advance playback so state diverges from a fresh bind; identical key + hash must be a no-op.
        for i in 0..90 {
            a.step(&parsed, 1.0 + i as f64 / 30.0, 760.0, 1.0 / 30.0);
            b.step(&parsed, 1.0 + i as f64 / 30.0, 760.0, 1.0 / 30.0);
        }
        let (pa_a, pa_b) = (a.primary_active_idx, b.primary_active_idx);
        assert!(pa_b.is_some());
        assert_eq!(pa_a, pa_b);
        let layout_init = b.layout_initialized;
        b.bind_lyrics_with_hash("track:1", &parsed, hash);
        a.bind_lyrics("track:1", &parsed);
        assert_eq!(b.primary_active_idx, pa_b, "same key+hash must not rebind");
        assert_eq!(b.layout_initialized, layout_init);
        assert_eq!(a.primary_active_idx, pa_a);

        // Changed content (same track) rebinds identically through both entry points.
        let edited = sample_lrc(" (edited)");
        let edited_hash = edited.content_hash();
        assert_ne!(edited_hash, hash);
        a.bind_lyrics("track:1", &edited);
        b.bind_lyrics_with_hash("track:1", &edited, edited_hash);
        assert_eq!(a.bound_content_hash, edited_hash);
        assert_eq!(b.bound_content_hash, edited_hash);
        assert_eq!(a.primary_active_idx, None);
        assert_eq!(b.primary_active_idx, None);
        assert!(!b.layout_initialized);

        // New track key rebinds even with the same content hash.
        b.bind_lyrics_with_hash("track:2", &edited, edited_hash);
        assert_eq!(b.track_key, "track:2");
    }
}
