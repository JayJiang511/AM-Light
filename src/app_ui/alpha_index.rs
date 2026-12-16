use super::*;

#[path = "alpha_index_table.rs"]
mod table;

/// Total number of canonical A–Z + `#` index buckets (`0..=25` = `A..=Z`, `26` = `#`).
pub const ALPHA_BUCKET_COUNT: usize = 27;

/// Display labels for the 27 canonical index buckets.
pub const ALPHA_LABELS: [&str; ALPHA_BUCKET_COUNT] = [
    "A", "B", "C", "D", "E", "F", "G", "H", "I", "J", "K", "L", "M", "N", "O", "P", "Q", "R",
    "S", "T", "U", "V", "W", "X", "Y", "Z", "#",
];

/// Section header height (DIP) for A–Z grouped card grids (`LibArtists` / `LibAlbums`).
pub const ALPHA_CARD_SECTION_HDR_H: f32 = 34.0;
/// Bottom spacing (DIP) after each A–Z grouped card section.
pub const ALPHA_CARD_SECTION_GAP_H: f32 = 12.0;
/// Section header height (DIP) for A–Z grouped song lists (`LibSongs`).
pub const ALPHA_SONG_SECTION_HDR_H: f32 = 30.0;
/// Bottom spacing (DIP) after each A–Z grouped song section.
pub const ALPHA_SONG_SECTION_GAP_H: f32 = 10.0;
/// Visual width (DIP) of the right-edge A–Z scrubber strip.
pub const ALPHA_STRIP_VISUAL_W_DIP: f32 = 18.0;
/// Interactive hit width (DIP) flush with the right edge of `content_area`.
pub const ALPHA_STRIP_HIT_W_DIP: f32 = 22.0;
/// Extra right-edge content padding (DIP) reserved on A–Z Library pages so cards/rows never
/// collide with the adjacent scrollbar or the right-edge A–Z scrubber.
pub const ALPHA_CONTENT_EXTRA_RIGHT_PAD_DIP: f32 = 18.0;
/// Minimum vertical pitch (DIP) per uncompressed index row before switching to compact `•` mode.
pub const ALPHA_FULL_ROW_PITCH_DIP: f32 = 15.5;

/// Returns the display label (`"A"`..`"Z"` or `"#"`) for bucket index `0..=26`.
#[inline]
pub fn alpha_bucket_label(bucket: usize) -> &'static str {
    ALPHA_LABELS.get(bucket).copied().unwrap_or("#")
}

/// A single visual row rendered inside the vertical right-edge A–Z index strip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AlphaStripSlot {
    /// Representative bucket index (`0..=26`).
    pub bucket: usize,
    /// When `true`, renders a compact accent dot `•` representing compressed intermediate letters
    /// (matching iPadOS Apple Music when viewport height is tight).
    pub is_dot: bool,
}

/// Cached A–Z `#` grouping of item indices (`0..len`) into the 27 canonical buckets.
#[derive(Clone, Debug)]
pub struct AlphaGroupedIndices {
    pub buckets: [Vec<usize>; ALPHA_BUCKET_COUNT],
}

impl Default for AlphaGroupedIndices {
    fn default() -> Self {
        Self {
            buckets: std::array::from_fn(|_| Vec::new()),
        }
    }
}

/// Runtime state for the clickable & draggable Library A–Z `#` alphabet index scrubber.
#[derive(Clone, Debug)]
pub struct AlphaIndexState {
    /// `true` during the current frame when on Library Artists / Albums (grid) / Songs with items.
    pub visible: bool,
    /// Exact scroll-Y targets (`content_y - start_y`) for each populated bucket `0..=26`.
    pub section_offsets: [Option<f32>; ALPHA_BUCKET_COUNT],
    /// Visual strip rectangle (`A..#`) rendered along the right edge.
    pub strip_rect: RectF,
    /// Generous right-edge hit rectangle for click and drag scrubbing.
    pub hit_rect: RectF,
    /// Currently targeted bucket while scrubbing (retained briefly during pill fade-out).
    pub active_bucket: Option<usize>,
    /// Pointer-aligned Y coordinate (DIP) for the floating Liquid Glass letter pill indicator.
    pub indicator_y: f32,
    /// Smooth opacity (`0.0..=1.0`) for the floating Liquid Glass letter pill indicator.
    pub indicator_alpha: f32,
    /// Currently hovered bucket (for subtle accent emphasis).
    pub hover_bucket: Option<usize>,
    /// Rev-keyed grouping cache `(route_tag, data_rev, data_len, backend_u8)` -> `Arc<AlphaGroupedIndices>`.
    pub(in crate::app_ui) cached_key: Option<(u8, u64, usize, u8)>,
    pub(in crate::app_ui) cached_buckets: std::sync::Arc<AlphaGroupedIndices>,
}

impl Default for AlphaIndexState {
    fn default() -> Self {
        Self {
            visible: false,
            section_offsets: [None; ALPHA_BUCKET_COUNT],
            strip_rect: RectF::default(),
            hit_rect: RectF::default(),
            active_bucket: None,
            indicator_y: 0.0,
            indicator_alpha: 0.0,
            hover_bucket: None,
            cached_key: None,
            cached_buckets: std::sync::Arc::new(AlphaGroupedIndices::default()),
        }
    }
}

impl AlphaIndexState {
    /// Clears transient scrubber visuals on route transitions.
    pub fn reset_for_route(&mut self) {
        self.visible = false;
        self.section_offsets = [None; ALPHA_BUCKET_COUNT];
        self.strip_rect = RectF::default();
        self.hit_rect = RectF::default();
        self.active_bucket = None;
        self.indicator_alpha = 0.0;
        self.hover_bucket = None;
    }

    /// Returns `true` only while the floating letter pill indicator is actively fading in/out.
    /// Settles cleanly to `false` once released and faded (`0%` idle CPU).
    #[inline]
    pub fn is_animating(&self, is_dragging: bool) -> bool {
        if is_dragging {
            (1.0 - self.indicator_alpha).abs() > 0.005
        } else {
            self.indicator_alpha > 0.005
        }
    }

    /// Steps the floating Liquid Glass letter pill opacity (`0.0 <-> 1.0`).
    pub fn step(&mut self, dt: f32, is_dragging: bool, reduce_motion: bool) {
        let target = if is_dragging && self.visible && self.active_bucket.is_some() {
            1.0f32
        } else {
            0.0f32
        };
        if reduce_motion {
            self.indicator_alpha = target;
            if target <= 0.0 {
                self.active_bucket = None;
            }
            return;
        }
        let rate = if target > self.indicator_alpha {
            24.0
        } else {
            14.0
        };
        let k = (1.0 - (-rate * dt).exp()).clamp(0.02, 1.0);
        self.indicator_alpha += (target - self.indicator_alpha) * k;
        if (target - self.indicator_alpha).abs() < 0.004 {
            self.indicator_alpha = target;
            if target <= 0.0 {
                self.active_bucket = None;
            }
        }
    }
}

/// Returns `true` when `route` displays the right-edge `A–Z #` Library index scrubber.
#[inline]
pub fn route_supports_alpha_index(route: &PageRoute, albums_cover_flow: bool) -> bool {
    match route {
        PageRoute::LibArtists | PageRoute::LibSongs => true,
        PageRoute::LibAlbums => !albums_cover_flow,
        _ => false,
    }
}

#[inline]
fn is_japanese_kana(ch: char) -> bool {
    matches!(ch, '\u{3041}'..='\u{3096}' | '\u{30A1}'..='\u{30FA}' | '\u{FF66}'..='\u{FF9D}')
}

#[inline]
fn ascii_letter_to_bucket(b: u8) -> Option<usize> {
    match b {
        b'A'..=b'Z' => Some((b - b'A') as usize),
        b'a'..=b'z' => Some((b - b'a') as usize),
        _ => None,
    }
}

/// Maps accented Latin characters (`À..ÿ` and common Latin Extended-A) to their base ASCII bucket.
fn latin_extended_bucket(ch: char) -> Option<usize> {
    let base = match ch {
        'À'..='Å' | 'à'..='å' | 'Ā'..='Ą' | 'ā'..='ą' => b'A',
        'Ç' | 'ç' | 'Ć'..='Č' | 'ć'..='č' => b'C',
        'Ď' | 'ď' | 'Đ' | 'đ' | 'Ð' | 'ð' => b'D',
        'È'..='Ë' | 'è'..='ë' | 'Ē'..='Ě' | 'ē'..='ě' => b'E',
        'Ĝ'..='Ģ' | 'ĝ'..='ģ' => b'G',
        'Ĥ'..='Ħ' | 'ĥ'..='ħ' => b'H',
        'Ì'..='Ï' | 'ì'..='ï' | 'Ĩ'..='Į' | 'ĩ'..='į' => b'I',
        'Ĵ' | 'ĵ' => b'J',
        'Ķ' | 'ķ' => b'K',
        'Ĺ'..='Ł' | 'ĺ'..='ł' => b'L',
        'Ñ' | 'ñ' | 'Ń'..='Ň' | 'ń'..='ň' => b'N',
        'Ò'..='Ö' | 'Ø' | 'ò'..='ö' | 'ø' | 'Ō'..='Ő' | 'ō'..='ő' | 'Œ' | 'œ' => b'O',
        'Ŕ'..='Ř' | 'ŕ'..='ř' => b'R',
        'Ś'..='Š' | 'ś'..='š' | 'ß' => b'S',
        'Ţ'..='Ŧ' | 'ţ'..='ŧ' => b'T',
        'Ù'..='Ü' | 'ù'..='ü' | 'Ũ'..='Ű' | 'ũ'..='ű' => b'U',
        'Ŵ' | 'ŵ' => b'W',
        'Ý' | 'Ÿ' | 'ý' | 'ÿ' | 'Ŷ' | 'ŷ' => b'Y',
        'Ź'..='Ž' | 'ź'..='ž' => b'Z',
        'Æ' | 'æ' => b'A',
        _ => return None,
    };
    Some((base - b'A') as usize)
}

/// Maps Hiragana/Katakana (and halfwidth Katakana) to its canonical romaji/gojūon initial bucket
/// (`A / K / S / T / N / H / M / Y / R / W`, plus voiced `G / Z / D / B / P`).
fn japanese_kana_bucket(ch: char) -> Option<usize> {
    let hira = match ch {
        '\u{3041}'..='\u{3096}' => ch,
        '\u{30A1}'..='\u{30F6}' => char::from_u32((ch as u32) - 0x60)?,
        // Halfwidth Katakana -> canonical bucket directly
        '\u{FF67}'..='\u{FF6B}' | '\u{FF71}'..='\u{FF75}' => return Some((b'A' - b'A') as usize),
        '\u{FF76}'..='\u{FF7A}' => return Some((b'K' - b'A') as usize),
        '\u{FF7B}'..='\u{FF7F}' => return Some((b'S' - b'A') as usize),
        '\u{FF80}'..='\u{FF84}' | '\u{FF6F}' => return Some((b'T' - b'A') as usize),
        '\u{FF85}'..='\u{FF89}' | '\u{FF9D}' => return Some((b'N' - b'A') as usize),
        '\u{FF8A}'..='\u{FF8E}' => return Some((b'H' - b'A') as usize),
        '\u{FF8F}'..='\u{FF93}' => return Some((b'M' - b'A') as usize),
        '\u{FF94}'..='\u{FF96}' | '\u{FF6C}'..='\u{FF6E}' => return Some((b'Y' - b'A') as usize),
        '\u{FF97}'..='\u{FF9B}' => return Some((b'R' - b'A') as usize),
        '\u{FF9C}' | '\u{FF66}' => return Some((b'W' - b'A') as usize),
        _ => return None,
    };

    let letter = match hira {
        // あ行 -> A
        'ぁ' | 'あ' | 'ぃ' | 'い' | 'ぅ' | 'う' | 'ぇ' | 'え' | 'ぉ' | 'お' | 'ゔ' => b'A',
        // か行 / が行
        'か' | 'き' | 'く' | 'け' | 'こ' | 'ゕ' | 'ゖ' => b'K',
        'が' | 'ぎ' | 'ぐ' | 'げ' | 'ご' => b'G',
        // さ行 / ざ行
        'さ' | 'し' | 'す' | 'せ' | 'そ' => b'S',
        'ざ' | 'じ' | 'ず' | 'ぜ' | 'ぞ' => b'Z',
        // た行 / だ行
        'た' | 'ち' | 'っ' | 'つ' | 'て' | 'と' => b'T',
        'だ' | 'ぢ' | 'づ' | 'で' | 'ど' => b'D',
        // な行 + ん
        'な' | 'に' | 'ぬ' | 'ね' | 'の' | 'ん' => b'N',
        // は行 / ば行 / ぱ行
        'は' | 'ひ' | 'ふ' | 'へ' | 'ほ' => b'H',
        'ば' | 'び' | 'ぶ' | 'べ' | 'ぼ' => b'B',
        'ぱ' | 'ぴ' | 'ぷ' | 'ぺ' | 'ぽ' => b'P',
        // ま行
        'ま' | 'み' | 'む' | 'め' | 'も' => b'M',
        // や行
        'ゃ' | 'や' | 'ゅ' | 'ゆ' | 'ょ' | 'よ' => b'Y',
        // ら行
        'ら' | 'り' | 'る' | 'れ' | 'ろ' => b'R',
        // わ行
        'ゎ' | 'わ' | 'ゐ' | 'ゑ' | 'を' => b'W',
        _ => return None,
    };
    Some((letter - b'A') as usize)
}

/// Maps Korean Hangul syllables (`U+AC00..=U+D7A3`) and Jamo consonants to their Revised
/// Romanization initial Latin bucket (`G/N/D/R/M/B/S/J/C/K/T/P/H`, or vowel initial for `ㅇ`).
fn korean_hangul_bucket(ch: char) -> Option<usize> {
    let cp = ch as u32;
    if (0xAC00..=0xD7A3).contains(&cp) {
        let s_index = cp - 0xAC00;
        let choseong = s_index / 588;
        let jungseong = (s_index % 588) / 28;
        let letter = match choseong {
            0 | 1 => b'G',   // ㄱ, ㄲ
            2 => b'N',       // ㄴ
            3 | 4 => b'D',   // ㄷ, ㄸ
            5 => b'R',       // ㄹ
            6 => b'M',       // ㅁ
            7 | 8 => b'B',   // ㅂ, ㅃ
            9 | 10 => b'S',  // ㅅ, ㅆ
            11 => match jungseong {
                // ㅇ (silent initial -> vowel initial)
                0 | 1 | 2 | 3 => b'A',                // ㅏ ㅐ ㅑ ㅒ
                4 | 5 | 6 | 7 | 18 | 19 => b'E',      // ㅓ ㅔ ㅕ ㅖ ㅡ ㅢ
                8 | 9 | 10 | 11 | 12 => b'O',         // ㅗ ㅘ ㅙ ㅚ ㅛ
                13 | 14 | 15 | 16 | 17 => b'U',       // ㅜ ㅝ ㅞ ㅟ ㅠ
                20 => b'I',                           // ㅣ
                _ => b'A',
            },
            12 | 13 => b'J', // ㅈ, ㅉ
            14 => b'C',      // ㅊ
            15 => b'K',      // ㅋ
            16 => b'T',      // ㅌ
            17 => b'P',      // ㅍ
            18 => b'H',      // ㅎ
            _ => return None,
        };
        return Some((letter - b'A') as usize);
    }
    let letter = match ch {
        '\u{1100}' | '\u{1101}' | '\u{3131}' | '\u{3132}' => b'G',
        '\u{1102}' | '\u{3134}' => b'N',
        '\u{1103}' | '\u{1104}' | '\u{3137}' | '\u{3138}' => b'D',
        '\u{1105}' | '\u{3139}' => b'R',
        '\u{1106}' | '\u{3141}' => b'M',
        '\u{1107}' | '\u{1108}' | '\u{3142}' | '\u{3143}' => b'B',
        '\u{1109}' | '\u{110A}' | '\u{3145}' | '\u{3146}' => b'S',
        '\u{110B}' | '\u{3147}' => b'A',
        '\u{110C}' | '\u{110D}' | '\u{3148}' | '\u{3149}' => b'J',
        '\u{110E}' | '\u{314A}' => b'C',
        '\u{110F}' | '\u{314B}' => b'K',
        '\u{1110}' | '\u{314C}' => b'T',
        '\u{1111}' | '\u{314D}' => b'P',
        '\u{1112}' | '\u{314E}' => b'H',
        _ => return None,
    };
    Some((letter - b'A') as usize)
}

/// Japanese Kanji initial reading overrides applied ONLY when the label clearly contains Japanese
/// Kana (e.g. `"誰か、海を。"` -> `D` for `だれか`, `"夢の続き"` -> `Y` for `ゆめ`). Pure Chinese
/// titles (without Kana) use the authoritative Unicode Pinyin table directly.
fn japanese_context_kanji_initial(ch: char) -> Option<u8> {
    Some(match ch {
        '誰' => b'D', // だれ (誰か、海を。)
        '桜' | '櫻' | '空' | '白' | '世' | '瞬' | '寂' | '死' | '島' | '外' => b'S',
        '夢' | '夜' | '雪' | '優' | '約' | '弱' | '山' | '勇' => b'Y',
        '恋' | '戀' | '風' | '君' | '黒' | '黑' | '心' | '声' | '聲' | '悲' | '孤' | '川' | '河'
        | '鍵' | '鏡' | '言' | '希' | '記' | '奇' | '北' | '木' | '氷' | '神' | '過' => b'K',
        '愛' | '雨' | '青' | '蒼' | '秋' | '朝' | '暁' | '明' | '新' => b'A',
        '星' | '花' | '光' | '春' | '昼' | '炎' | '火' | '林' | '始' | '走' | '秘' | '日' => {
            b'H'
        }
        '海' | '歌' | '上' | '後' | '美' | '運' | '宇' => b'U',
        '月' | '時' | '天' | '旅' | '扉' | '遠' | '強' | '高' | '魂' | '太' | '東' | '飛' | '年' => {
            b'T'
        }
        '僕' | '秒' => b'B',
        '私' | '忘' | '笑' | '悪' => b'W',
        '今' | '生' | '命' | '家' | '祈' | '偽' => b'I',
        '夏' | '涙' | '淚' | '泣' | '願' | '西' | '中' | '長' => b'N',
        '冬' | '分' => b'F',
        '俺' | '思' | '音' | '終' | '大' | '鬼' => b'O',
        '未' | '真' | '水' | '森' | '街' | '町' | '道' | '窓' | '物' | '魔' | '南' | '前' | '右' => {
            b'M'
        }
        '永' => b'E',
        '絶' | '善' => b'Z',
        '銀' => b'G',
        '地' | '近' | '小' => b'C',
        _ => return None,
    })
}

/// Extracts the canonical `0..=26` (`A..=Z`, `#`) index bucket for any artist, album, or song title.
/// Supports Latin (+ accents + fullwidth), Chinese Pinyin (all 20,992 CJK Unified Ideographs
/// `U+4E00..=U+9FFF`), Japanese Kana & Kana-context Kanji, Korean Hangul, and digits/symbols (`#`).
pub fn alpha_bucket_for_label(raw: &str) -> usize {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return 26;
    }
    let has_kana = trimmed.chars().any(is_japanese_kana);
    let mut first_char: Option<char> = None;
    for ch in trimmed.chars() {
        if ch.is_whitespace()
            || matches!(
                ch,
                '"' | '\'' | '“' | '”' | '‘' | '’' | '「' | '」' | '『' | '』' | '【' | '】'
                    | '《' | '》' | '(' | ')' | '[' | ']' | '（' | '）' | '·' | '•'
            )
        {
            continue;
        }
        first_char = Some(ch);
        break;
    }
    let Some(ch) = first_char else {
        return 26;
    };

    if ch.is_ascii() {
        return ascii_letter_to_bucket(ch as u8).unwrap_or(26);
    }
    // Fullwidth ASCII letters / digits (`Ａ..Ｚ`, `ａ..ｚ`, `０..９`)
    let cp = ch as u32;
    if (0xFF21..=0xFF3A).contains(&cp) {
        return (cp - 0xFF21) as usize;
    }
    if (0xFF41..=0xFF5A).contains(&cp) {
        return (cp - 0xFF41) as usize;
    }
    if (0xFF10..=0xFF19).contains(&cp) {
        return 26;
    }
    if let Some(b) = latin_extended_bucket(ch) {
        return b;
    }
    if let Some(b) = japanese_kana_bucket(ch) {
        return b;
    }
    if let Some(b) = korean_hangul_bucket(ch) {
        return b;
    }
    if (0x4E00..=0x9FFF).contains(&cp) {
        if has_kana {
            if let Some(jp) = japanese_context_kanji_initial(ch) {
                if let Some(b) = ascii_letter_to_bucket(jp) {
                    return b;
                }
            }
        }
        let idx = (cp - 0x4E00) as usize;
        if let Some(&b) = table::HANZI_PINYIN_INITIALS.get(idx) {
            if let Some(bucket) = ascii_letter_to_bucket(b) {
                return bucket;
            }
        }
        return 26;
    }
    26
}

/// Groups item indices `0..len` into the 27 canonical A–Z `#` buckets, sorting each bucket
/// naturally and case-insensitively by label.
pub fn group_indices_by_alpha<'a, F>(len: usize, label_at: F) -> AlphaGroupedIndices
where
    F: Fn(usize) -> &'a str,
{
    let mut grouped = AlphaGroupedIndices::default();
    for i in 0..len {
        let b = alpha_bucket_for_label(label_at(i)).min(ALPHA_BUCKET_COUNT - 1);
        grouped.buckets[b].push(i);
    }
    for bucket in &mut grouped.buckets {
        if bucket.len() > 1 {
            bucket.sort_by(|&a, &b| natural_cmp_ci(label_at(a), label_at(b)).then_with(|| a.cmp(&b)));
        }
    }
    grouped
}

/// Shared card-grid column/pitch metrics for Library Artists and Albums (matches `draw_media_card_grid`).
#[inline]
pub fn alpha_card_grid_metrics(w: f32) -> (usize, f32, f32, f32, f32) {
    let gap = 18.0f32;
    let cols = ((w + gap) / 184.0).floor().clamp(2.0, 7.0) as usize;
    let card_w = (w - gap * ((cols - 1) as f32)) / (cols as f32);
    let card_h = card_w + 48.0;
    let row_pitch = card_h + 14.0;
    (cols, gap, card_w, card_h, row_pitch)
}

/// Computes exact scroll-space Y offsets (`[Option<f32>; 27]`) and total content height for an
/// A–Z grouped card grid (`LibArtists` / `LibAlbums`), using the exact same pitch math as rendering.
pub fn compute_card_grid_section_offsets(
    grouped: &AlphaGroupedIndices,
    header_h: f32,
    w: f32,
) -> ([Option<f32>; ALPHA_BUCKET_COUNT], f32) {
    let (cols, _, _, _, row_pitch) = alpha_card_grid_metrics(w);
    let mut offsets = [None; ALPHA_BUCKET_COUNT];
    let mut cur_y = header_h;
    for (b, idxs) in grouped.buckets.iter().enumerate() {
        if idxs.is_empty() {
            continue;
        }
        offsets[b] = Some(cur_y.max(0.0));
        cur_y += ALPHA_CARD_SECTION_HDR_H;
        let rows = (idxs.len() + cols - 1) / cols;
        cur_y += (rows as f32) * row_pitch + ALPHA_CARD_SECTION_GAP_H;
    }
    (offsets, cur_y)
}

/// Computes exact scroll-space Y offsets (`[Option<f32>; 27]`) and total content height for an
/// A–Z grouped tracklist (`LibSongs`), using the exact same row pitch as rendering.
pub fn compute_song_list_section_offsets(
    grouped: &AlphaGroupedIndices,
    header_h: f32,
    row_h: f32,
) -> ([Option<f32>; ALPHA_BUCKET_COUNT], f32) {
    let mut offsets = [None; ALPHA_BUCKET_COUNT];
    let mut cur_y = header_h;
    for (b, idxs) in grouped.buckets.iter().enumerate() {
        if idxs.is_empty() {
            continue;
        }
        offsets[b] = Some(cur_y.max(0.0));
        cur_y += ALPHA_SONG_SECTION_HDR_H;
        cur_y += (idxs.len() as f32) * row_h + ALPHA_SONG_SECTION_GAP_H;
    }
    (offsets, cur_y)
}

/// Builds the vertical display slots for the right-edge A–Z `#` strip given `avail_h` DIPs.
/// - Tall viewport (`avail_h >= 418.5 DIP`): shows all 27 labels `A B C ... Z #`.
/// - Tight viewport (`avail_h < 418.5 DIP`): compresses alternating intermediate letters into `•`
///   bullets while preserving `A`, `Z`, and `#` (matching iPadOS Apple Music Artists view).
pub fn build_alpha_strip_slots(avail_h: f32) -> Vec<AlphaStripSlot> {
    if !avail_h.is_finite() || avail_h <= 1.0 {
        return Vec::new();
    }
    if avail_h >= (ALPHA_BUCKET_COUNT as f32) * ALPHA_FULL_ROW_PITCH_DIP {
        return (0..ALPHA_BUCKET_COUNT)
            .map(|b| AlphaStripSlot {
                bucket: b,
                is_dot: false,
            })
            .collect();
    }

    // Reserve 1 slot for '#' at the bottom; remaining slots hold alternating Letter / `•` across A..=Z.
    // Every shown letter interval adds 2 slots (`•` + next letter), so count = 2*k - 1 letters/dots + 1 ('#').
    let max_total = (avail_h / 15.0).floor().clamp(6.0, 26.0) as usize;
    let az_budget = max_total.saturating_sub(1); // slots for A..=Z
    let letter_count = ((az_budget + 1) / 2).clamp(3, 13);

    // Evenly distribute `letter_count` visible letters spanning exact endpoints `0 ('A') ..= 25 ('Z')`
    let mut shown_letters: Vec<usize> = Vec::with_capacity(letter_count);
    for i in 0..letter_count {
        let b = ((i * 25) + (letter_count - 1) / 2) / (letter_count - 1);
        if shown_letters.last().copied() != Some(b) {
            shown_letters.push(b);
        }
    }
    if shown_letters.first().copied() != Some(0) {
        shown_letters.insert(0, 0);
    }
    if shown_letters.last().copied() != Some(25) {
        shown_letters.push(25);
    }

    let mut slots = Vec::with_capacity(shown_letters.len() * 2);
    for (idx, &letter_b) in shown_letters.iter().enumerate() {
        slots.push(AlphaStripSlot {
            bucket: letter_b,
            is_dot: false,
        });
        if let Some(&next_b) = shown_letters.get(idx + 1) {
            if next_b > letter_b + 1 {
                slots.push(AlphaStripSlot {
                    bucket: (letter_b + next_b) / 2,
                    is_dot: true,
                });
            }
        }
    }
    slots.push(AlphaStripSlot {
        bucket: 26,
        is_dot: false,
    });
    slots
}

/// Computes the visual & hit rectangles for the right-edge A–Z `#` strip inside `content_area`,
/// staying strictly below the floating top bar and above the bottom floating MiniPlayer.
pub fn compute_alpha_strip_rects(content_area: RectF) -> Option<(RectF, RectF)> {
    let top_y = content_area.y + TOP_BAR_GUARD_H + 14.0;
    let bot_y = content_area.bottom() - Theme::MINI_PLAYER_HEIGHT - Theme::MINI_PLAYER_BOTTOM_MARGIN - 14.0;
    let avail_h = bot_y - top_y;
    if avail_h < 100.0 || content_area.w < 160.0 {
        return None;
    }
    let slots = build_alpha_strip_slots(avail_h);
    let desired_h = ((slots.len() as f32) * 16.5).min(avail_h);
    let strip_y = top_y + ((avail_h - desired_h) * 0.5).max(0.0);
    let strip_x = (content_area.right() - ALPHA_STRIP_VISUAL_W_DIP - 4.0).max(content_area.x + 2.0);
    let strip_rect = RectF::new(strip_x, strip_y, ALPHA_STRIP_VISUAL_W_DIP, desired_h);
    let hit_x = (content_area.right() - ALPHA_STRIP_HIT_W_DIP).max(content_area.x);
    let hit_rect = RectF::new(hit_x, strip_y - 6.0, ALPHA_STRIP_HIT_W_DIP, desired_h + 12.0);
    Some((strip_rect, hit_rect))
}

/// Maps a vertical pointer coordinate `mouse_y` along `strip_rect` smoothly into a bucket `0..=26`.
#[inline]
pub fn alpha_bucket_from_strip_y(strip_rect: RectF, mouse_y: f32) -> usize {
    if strip_rect.h <= 1.0 {
        return 0;
    }
    let t = ((mouse_y - strip_rect.y) / strip_rect.h).clamp(0.0, 1.0);
    (t * ((ALPHA_BUCKET_COUNT - 1) as f32))
        .round()
        .clamp(0.0, (ALPHA_BUCKET_COUNT - 1) as f32) as usize
}

/// Resolves the scroll target for `requested_bucket` against `section_offsets`.
/// If `requested_bucket` is empty, selects the nearest populated bucket (breaking ties toward the
/// preceding bucket, matching iOS/iPadOS `UITableView` section index behavior) and clamps to `0..=max_scroll_y`.
pub fn resolve_alpha_scroll_target(
    offsets: &[Option<f32>; ALPHA_BUCKET_COUNT],
    requested_bucket: usize,
    max_scroll_y: f32,
) -> Option<(usize, f32)> {
    let req = requested_bucket.min(ALPHA_BUCKET_COUNT - 1);
    let clamp_y = |y: f32| y.clamp(0.0, max_scroll_y.max(0.0));
    if let Some(y) = offsets[req] {
        return Some((req, clamp_y(y)));
    }
    for delta in 1..ALPHA_BUCKET_COUNT {
        if let Some(prev) = req.checked_sub(delta) {
            if let Some(y) = offsets[prev] {
                return Some((prev, clamp_y(y)));
            }
        }
        let next = req + delta;
        if next < ALPHA_BUCKET_COUNT {
            if let Some(y) = offsets[next] {
                return Some((next, clamp_y(y)));
            }
        }
    }
    None
}

impl AppUi {
    /// Returns a cached `Arc<AlphaGroupedIndices>` for the given card slice (`LibArtists` or `LibAlbums`).
    pub(in crate::app_ui) fn get_or_build_alpha_card_groups(
        &mut self,
        route_tag: u8,
        cards: &[MediaCardItem],
    ) -> std::sync::Arc<AlphaGroupedIndices> {
        let key = (
            route_tag,
            self.lib_cards_rev,
            cards.len(),
            backend_to_u8(self.settings.playback_backend),
        );
        if self.alpha_index.cached_key == Some(key) {
            return std::sync::Arc::clone(&self.alpha_index.cached_buckets);
        }
        let grouped = std::sync::Arc::new(group_indices_by_alpha(cards.len(), |i| {
            cards[i].title.as_str()
        }));
        self.alpha_index.cached_key = Some(key);
        self.alpha_index.cached_buckets = std::sync::Arc::clone(&grouped);
        grouped
    }

    /// Returns a cached `Arc<AlphaGroupedIndices>` for Library Songs (`LibSongs`).
    pub(in crate::app_ui) fn get_or_build_alpha_song_groups(
        &mut self,
        songs: &[AgentTrackInput],
    ) -> std::sync::Arc<AlphaGroupedIndices> {
        use std::collections::hash_map::DefaultHasher;
        use std::hash::{Hash, Hasher};
        let mut h = DefaultHasher::new();
        track_slice_o1_sig(songs, self.lib_songs_rev).hash(&mut h);
        pending_sync_o1_sig(&self.am_pending_sync).hash(&mut h);
        let rev = h.finish();
        let key = (
            3u8,
            rev,
            songs.len(),
            backend_to_u8(self.settings.playback_backend),
        );
        if self.alpha_index.cached_key == Some(key) {
            return std::sync::Arc::clone(&self.alpha_index.cached_buckets);
        }
        let grouped = std::sync::Arc::new(group_indices_by_alpha(songs.len(), |i| {
            songs[i].name.as_str()
        }));
        self.alpha_index.cached_key = Some(key);
        self.alpha_index.cached_buckets = std::sync::Arc::clone(&grouped);
        grouped
    }

    /// Draws an iPadOS-style crisp section header (`A`, `B`, ..., `#`) with subtle hairline rule.
    pub(in crate::app_ui) fn draw_alpha_section_header(
        r: &mut D2DRenderer,
        x0: f32,
        y: f32,
        w: f32,
        hdr_h: f32,
        bucket: usize,
        win_h: f32,
    ) {
        if y + hdr_h < 0.0 || y > win_h {
            return;
        }
        let lbl = alpha_bucket_label(bucket);
        r.draw_text(
            lbl,
            RectF::new(x0, y + 2.0, 48.0, hdr_h - 6.0),
            16.5,
            700,
            Theme::text_primary(),
            TextAlign::Left,
            true,
            false,
        );
        r.draw_line(
            x0,
            y + hdr_h - 4.0,
            x0 + w,
            y + hdr_h - 4.0,
            Theme::separator(),
            1.0,
        );
    }

    /// Draws Library Artists (`route_tag = 1`) or Library Albums (`route_tag = 2`) grouped cleanly
    /// by A–Z `#` section headers and populates `self.alpha_index.section_offsets` with exact scroll targets.
    pub(in crate::app_ui) fn draw_alpha_grouped_cards_page(
        &mut self,
        r: &mut D2DRenderer,
        x0: f32,
        start_y: f32,
        w: f32,
        heading: &str,
        cards: &[MediaCardItem],
        route_tag: u8,
    ) -> f32 {
        let mut y = start_y;
        r.draw_text(
            heading,
            RectF::new(x0, y, w, 38.0),
            28.0,
            700,
            Theme::text_primary(),
            TextAlign::Left,
            true,
            false,
        );
        y += 48.0;

        if self.settings.playback_backend.is_apple_music() && self.settings.user_token.is_empty() {
            self.alpha_index.visible = false;
            return self.draw_connect_account_prompt(r, x0, y, w);
        }

        if cards.is_empty() {
            self.alpha_index.visible = false;
            if self.is_showing_loading_skeleton() || self.local_scanning {
                return self.draw_skeleton_card_grid(r, x0, y, w, 2);
            }
            if self.settings.playback_backend == PlaybackBackend::Local
                && self.settings.local_sources.is_empty()
            {
                return self.draw_local_nas_empty_prompt(r, x0, y, w);
            }
            if self.settings.playback_backend == PlaybackBackend::Spotify
                && self.settings.spotify_token.trim().is_empty()
                && !spotify_api::has_saved_session()
            {
                return self.draw_spotify_empty_prompt(r, x0, y, w);
            }
            r.draw_text(
                "暂无内容",
                RectF::new(x0, y + 20.0, w, 28.0),
                14.5,
                400,
                Theme::text_secondary(),
                TextAlign::Left,
                true,
                false,
            );
            return y + 80.0;
        }

        let grouped = self.get_or_build_alpha_card_groups(route_tag, cards);
        let (offsets, _total_h) = compute_card_grid_section_offsets(&grouped, 48.0, w);
        self.alpha_index.section_offsets = offsets;
        self.alpha_index.visible = true;

        let (cols, gap, card_w, card_h, row_pitch) = alpha_card_grid_metrics(w);
        let win_h = r.logical_height();
        let pre_top = if self.scroll_vel_y < -40.0 {
            -(560.0 + self.scroll_vel_y.abs() * 0.65).min(2200.0)
        } else {
            -360.0
        };
        let pre_bot = if self.scroll_vel_y > 40.0 {
            win_h + (560.0 + self.scroll_vel_y * 0.65).min(2200.0)
        } else {
            win_h + 560.0
        };

        for (b, idxs) in grouped.buckets.iter().enumerate() {
            if idxs.is_empty() {
                continue;
            }
            let rows = (idxs.len() + cols - 1) / cols;
            let section_h =
                ALPHA_CARD_SECTION_HDR_H + (rows as f32) * row_pitch + ALPHA_CARD_SECTION_GAP_H;
            let sec_y = y;

            // O(1) section culling when entirely outside prefetch window
            if sec_y + section_h >= pre_top && sec_y <= pre_bot {
                Self::draw_alpha_section_header(r, x0, sec_y, w, ALPHA_CARD_SECTION_HDR_H, b, win_h);
                let grid_y = sec_y + ALPHA_CARD_SECTION_HDR_H;

                let start_row = (((pre_top - grid_y) / row_pitch).floor() as isize)
                    .clamp(0, rows as isize) as usize;
                let end_row = ((((pre_bot - grid_y) / row_pitch).ceil() as isize) + 1)
                    .clamp(start_row as isize, rows as isize) as usize;
                let start_i = (start_row * cols).min(idxs.len());
                let end_i = (end_row * cols).min(idxs.len());

                for local_i in start_i..end_i {
                    let item = &cards[idxs[local_i]];
                    let col = local_i % cols;
                    let row_idx = local_i / cols;
                    let cx = x0 + (col as f32) * (card_w + gap);
                    let cy = grid_y + (row_idx as f32) * row_pitch;

                    if cy + card_h < 0.0 || cy > win_h {
                        if cy + card_h >= pre_top && cy <= pre_bot {
                            if let Some(ref u) = item.artwork_url {
                                self.request_artwork_with_priority(r, u, false, false);
                            }
                        }
                        continue;
                    }
                    if let Some(ref u) = item.artwork_url {
                        self.request_artwork_with_priority(r, u, false, true);
                    } else {
                        self.enqueue_viewport_coverless_local_card(item);
                    }

                    let art_r = RectF::new(cx, cy, card_w, card_w);
                    let full_r = RectF::new(cx, cy, card_w, card_h);
                    let is_hov = self.mouse_pos.1 >= TOP_BAR_GUARD_H
                        && full_r.contains(self.mouse_pos.0, self.mouse_pos.1);
                    let is_artist = is_artist_media_kind(&item.kind);
                    if is_hov {
                        self.hover_card_seen_this_frame = true;
                        if self.settings.page_cache_enabled
                            && !is_artist
                            && !matches!(
                                item.kind.as_str(),
                                "stations" | "station" | "songs" | "ne-station" | "am-virtual-playlist"
                            )
                            && !am_import::is_virtual_playlist_id(&item.id)
                        {
                            let same = self
                                .hover_prefetch_candidate
                                .as_ref()
                                .is_some_and(|(ck, cid, _, _)| ck == &item.kind && cid == &item.id);
                            if !same {
                                self.hover_prefetch_candidate = Some((
                                    item.kind.clone(),
                                    item.id.clone(),
                                    item.title.clone(),
                                    Instant::now(),
                                ));
                            }
                        }
                    }
                    let hov_t = self.eval_hover_alpha(
                        fnv1a_hover_key("card", &item.id) ^ ((idxs[local_i] as u64) << 32),
                        is_hov,
                    );
                    if hov_t > 0.008 {
                        r.fill_rounded_rect(
                            full_r.inset(-6.0, -6.0),
                            14.0,
                            Theme::ink(0.052 * hov_t),
                        );
                    }

                    let art_rad = if is_artist { card_w * 0.5 } else { 11.0 };
                    let hide_for_return = self.track_cover_return_card_slot(&item.id, art_r, art_rad);
                    if hide_for_return {
                        r.fill_rounded_rect(art_r, art_rad, Theme::bg_elevated().with_alpha(0.28));
                    } else {
                        let mut drew = false;
                        if let Some(ref u) = item.artwork_url {
                            drew = r.draw_rounded_artwork(u, false, art_r, art_rad, 1.0);
                        }
                        if !drew {
                            r.fill_rounded_rect(art_r, art_rad, Theme::bg_elevated());
                            r.draw_icon(
                                if is_artist {
                                    SfIcon::PersonSquare
                                } else {
                                    SfIcon::Albums
                                },
                                art_r.inset(card_w * 0.34, card_w * 0.34),
                                Theme::text_muted(),
                            );
                        }
                    }
                    r.stroke_rounded_rect(art_r, art_rad, Theme::ink(0.08 + 0.16 * hov_t), 1.0);

                    let play_circle =
                        RectF::new(art_r.right() - 40.0, art_r.bottom() - 40.0, 32.0, 32.0);
                    if hov_t > 0.08 {
                        let pc_hov = play_circle.contains(self.mouse_pos.0, self.mouse_pos.1);
                        r.draw_liquid_glass_button(
                            play_circle,
                            16.0,
                            GlassBtnVariant::Regular,
                            pc_hov,
                            self.mouse_down,
                            self.mouse_pos,
                            self.glass_off(),
                        );
                        r.draw_icon(
                            SfIcon::Play,
                            play_circle.inset(8.0, 8.0),
                            Theme::text_primary().with_alpha(hov_t),
                        );
                    }

                    r.draw_text(
                        &item.title,
                        RectF::new(cx, art_r.bottom() + 7.0, card_w, 19.0),
                        13.5,
                        600,
                        Theme::text_primary(),
                        if is_artist {
                            TextAlign::Center
                        } else {
                            TextAlign::Left
                        },
                        true,
                        false,
                    );
                    r.draw_text(
                        &item.subtitle,
                        RectF::new(cx, art_r.bottom() + 26.0, card_w, 17.0),
                        12.2,
                        400,
                        Theme::text_secondary(),
                        if is_artist {
                            TextAlign::Center
                        } else {
                            TextAlign::Left
                        },
                        true,
                        false,
                    );

                    self.hit_regions.push(HitRegion {
                        rect: full_r,
                        action: UiAction::OpenContainerFromCard {
                            kind: item.kind.clone(),
                            id: item.id.clone(),
                            title_hint: item.title.clone(),
                            artwork_url: item.artwork_url.clone(),
                            motion_video_url: None,
                            card_rect: art_r,
                            card_radius: art_rad,
                        },
                    });
                    self.hit_regions.push(HitRegion {
                        rect: play_circle,
                        action: UiAction::PlayContainer {
                            kind: item.kind.clone(),
                            id: item.id.clone(),
                            shuffle: false,
                        },
                    });
                }
            }
            y += section_h;
        }
        y
    }

    /// Draws the grouped A–Z `#` tracklist body for `LibSongs`, preserving each track's authoritative
    /// `orig_idx` in `PlayTrackList { source: TrackListSource::LibrarySongs, index: orig_idx }` so
    /// clicking any track in any alphabetical section always plays the exact selected song.
    pub(in crate::app_ui) fn draw_alpha_grouped_songs_body(
        &mut self,
        r: &mut D2DRenderer,
        x0: f32,
        body_start_y: f32,
        w: f32,
        songs: &[AgentTrackInput],
        header_h: f32,
    ) -> f32 {
        let grouped = self.get_or_build_alpha_song_groups(songs);
        let row_h = Theme::TRACK_ROW_HEIGHT;
        let (offsets, _total_h) = compute_song_list_section_offsets(&grouped, header_h, row_h);
        self.alpha_index.section_offsets = offsets;
        self.alpha_index.visible = true;

        let win_h = r.logical_height();
        let pre_top = if self.scroll_vel_y < -40.0 {
            -960.0
        } else {
            -360.0
        };
        let pre_bot = if self.scroll_vel_y > 40.0 {
            win_h + 1080.0
        } else {
            win_h + 560.0
        };
        let bars5 = self.eq_bars_smooth;
        let is_playing_now = self.smtc.status == "Playing";
        let allow_page_hov = self.mouse_pos.1 >= TOP_BAR_GUARD_H;
        let glass_off = self.glass_off();
        let show_source_badge = self.settings.playback_backend.is_apple_music();
        let reserve_upload_col = show_source_badge
            && songs.iter().take(40).any(|t| {
                (t.id.starts_with("ne:") || t.kind.as_deref() == Some("ne-song"))
                    && !t.audio_traits.iter().any(|a| a == "am-pending-sync")
            });

        let mut y = body_start_y;
        let mut visual_seq = 0usize;
        for (b, idxs) in grouped.buckets.iter().enumerate() {
            if idxs.is_empty() {
                continue;
            }
            let section_h = ALPHA_SONG_SECTION_HDR_H
                + (idxs.len() as f32) * row_h
                + ALPHA_SONG_SECTION_GAP_H;
            let sec_y = y;

            if sec_y + section_h >= pre_top && sec_y <= pre_bot {
                Self::draw_alpha_section_header(r, x0, sec_y, w, ALPHA_SONG_SECTION_HDR_H, b, win_h);
                let rows_y = sec_y + ALPHA_SONG_SECTION_HDR_H;

                let start_local = (((pre_top - rows_y) / row_h).floor() as isize)
                    .clamp(0, idxs.len() as isize) as usize;
                let end_local = ((((pre_bot - rows_y) / row_h).ceil() as isize) + 1)
                    .clamp(start_local as isize, idxs.len() as isize) as usize;

                for local_i in start_local..end_local {
                    let orig_idx = idxs[local_i];
                    let tr = &songs[orig_idx];
                    let ry = rows_y + (local_i as f32) * row_h;

                    if ry + row_h >= pre_top && ry <= pre_bot {
                        if let Some(ref u) = tr.artwork_url {
                            self.request_artwork_sized(r, u, false, 160);
                        }
                    }
                    if ry + row_h < 0.0 || ry > win_h {
                        continue;
                    }
                    if tr.artwork_url.is_none() {
                        self.enqueue_viewport_coverless_local_track(tr);
                    }

                    let row = RectF::new(x0 - 8.0, ry, w + 16.0, row_h);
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
                    let is_hov =
                        allow_page_hov && row.contains(self.mouse_pos.0, self.mouse_pos.1);
                    let dots = RectF::new(x0 + w - 28.0, ry + 14.0, 28.0, 28.0);
                    self.maybe_record_live_track_ctx_anchor(tr, dots);
                    let dots_hov =
                        allow_page_hov && dots.contains(self.mouse_pos.0, self.mouse_pos.1);
                    let hov_key = fnv1a_hover_key(
                        "tr_lib",
                        if eff_id.is_empty() { &tr.name } else { eff_id },
                    ) ^ (orig_idx as u64);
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
                    let up_btn = RectF::new(x0 + w - 60.0, ry + 14.0, 28.0, 28.0);
                    let upload_hov = (is_ne_inline || show_quick_download)
                        && allow_page_hov
                        && up_btn.contains(self.mouse_pos.0, self.mouse_pos.1);
                    let upload_hov_t = self.eval_hover_alpha(hov_key ^ 0x5550_4C44, upload_hov);
                    let dots_hov_t = self.eval_hover_alpha(hov_key ^ 0x444F_5453, dots_hov);

                    Self::render_track_row_visuals(
                        r,
                        x0,
                        ry,
                        w,
                        visual_seq + local_i + 1,
                        tr,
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

                    let right_controls_w = if is_ne_inline || show_quick_download {
                        68.0
                    } else {
                        36.0
                    };
                    let play_row_rect =
                        RectF::new(row.x, row.y, (row.w - right_controls_w).max(80.0), row.h);
                    self.hit_regions.push(HitRegion {
                        rect: play_row_rect,
                        action: UiAction::PlayTrackList {
                            source: TrackListSource::LibrarySongs,
                            index: orig_idx,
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
            }
            visual_seq += idxs.len();
            y += section_h;
        }
        y
    }

    /// Applies an A–Z index click or vertical drag at `mouse_y` along `strip_rect`.
    pub(in crate::app_ui) fn apply_alpha_index_scrub(&mut self, strip_rect: RectF, mouse_y: f32) {
        if !self.alpha_index.visible {
            return;
        }
        let requested = alpha_bucket_from_strip_y(strip_rect, mouse_y);
        self.alpha_index.indicator_y = mouse_y.clamp(strip_rect.y, strip_rect.bottom());
        if let Some((resolved_bucket, target_y)) =
            resolve_alpha_scroll_target(&self.alpha_index.section_offsets, requested, self.max_scroll_y)
        {
            self.alpha_index.active_bucket = Some(resolved_bucket);
            self.scroll_y = target_y;
            self.scroll_target_y = target_y;
            self.scroll_vel_y = 0.0;
            self.page_scrollbar
                .note_scroll_activity(self.settings.reduce_motion);
        } else {
            self.alpha_index.active_bucket = Some(requested);
        }
    }

    /// Draws the right-edge vertical `A B C ... Z #` accent strip + floating Liquid Glass letter
    /// pill indicator when dragging, and registers its click/drag hit region.
    pub(in crate::app_ui) fn draw_alpha_index_overlay(
        &mut self,
        r: &mut D2DRenderer,
        content_area: RectF,
    ) {
        if self.show_lyrics_overlay
            || self.minimal_mode
            || !self.alpha_index.visible
            || !route_supports_alpha_index(&self.route, self.albums_cover_flow)
            || (self.settings.playback_backend == PlaybackBackend::Bilibili
                && self.route == PageRoute::LibAlbums)
        {
            self.alpha_index.strip_rect = RectF::default();
            self.alpha_index.hit_rect = RectF::default();
            self.alpha_index.hover_bucket = None;
            return;
        }

        let Some((strip_rect, hit_rect)) = compute_alpha_strip_rects(content_area) else {
            self.alpha_index.strip_rect = RectF::default();
            self.alpha_index.hit_rect = RectF::default();
            self.alpha_index.hover_bucket = None;
            return;
        };
        self.alpha_index.strip_rect = strip_rect;
        self.alpha_index.hit_rect = hit_rect;

        let is_dragging = matches!(self.active_drag, Some(ActiveDrag::AlphaIndexScrub(_)));
        let is_hov = hit_rect.contains(self.mouse_pos.0, self.mouse_pos.1);
        self.alpha_index.hover_bucket = if is_hov && !is_dragging {
            Some(alpha_bucket_from_strip_y(strip_rect, self.mouse_pos.1))
        } else {
            None
        };

        // Subtle vertical glass backing capsule only while hovering or dragging the strip
        if is_dragging || is_hov {
            let cap = RectF::new(
                strip_rect.x - 1.0,
                strip_rect.y - 4.0,
                strip_rect.w + 2.0,
                strip_rect.h + 8.0,
            );
            let bg_a = if is_dragging { 0.085 } else { 0.05 };
            r.fill_rounded_rect(cap, cap.w * 0.5, Theme::ink(bg_a));
        }

        let slots = build_alpha_strip_slots(strip_rect.h);
        let n = slots.len().max(1);
        let slot_h = strip_rect.h / (n as f32);
        let accent = Theme::accent();
        let active_b = self.alpha_index.active_bucket;
        let hov_b = self.alpha_index.hover_bucket;

        for (i, slot) in slots.iter().enumerate() {
            let sy = strip_rect.y + (i as f32) * slot_h;
            let row_rect = RectF::new(strip_rect.x, sy, strip_rect.w, slot_h);
            let populated = self.alpha_index.section_offsets[slot.bucket].is_some();
            let is_active = (is_dragging && active_b == Some(slot.bucket))
                || (!is_dragging && hov_b == Some(slot.bucket));

            if slot.is_dot {
                let dot_a = if is_active { 1.0 } else { 0.72 };
                r.fill_circle(
                    row_rect.center_x(),
                    row_rect.center_y(),
                    if is_active { 2.3 } else { 1.65 },
                    accent.with_alpha(dot_a),
                );
            } else {
                if is_active {
                    let badge_sz = slot_h.clamp(13.0, 16.0);
                    r.fill_circle(
                        row_rect.center_x(),
                        row_rect.center_y(),
                        badge_sz * 0.5,
                        accent.with_alpha(0.16),
                    );
                }
                let col_a = if is_active {
                    1.0
                } else if populated {
                    0.96
                } else {
                    0.56
                };
                r.draw_text(
                    alpha_bucket_label(slot.bucket),
                    row_rect,
                    10.5,
                    if is_active { 700 } else { 600 },
                    accent.with_alpha(col_a),
                    TextAlign::Center,
                    true,
                    false,
                );
            }
        }

        // Crisp floating Liquid Glass letter pill indicator beside the cursor while dragging / fading out
        let pill_a = self.alpha_index.indicator_alpha.clamp(0.0, 1.0);
        if pill_a > 0.01 {
            if let Some(b) = self.alpha_index.active_bucket {
                let pill_sz = 46.0f32;
                let pill_x = (strip_rect.x - pill_sz - 14.0).max(content_area.x + 12.0);
                let min_cy = strip_rect.y + pill_sz * 0.5;
                let max_cy = (strip_rect.bottom() - pill_sz * 0.5).max(min_cy);
                let pill_cy = self.alpha_index.indicator_y.clamp(min_cy, max_cy);
                let pill_rect = RectF::new(pill_x, pill_cy - pill_sz * 0.5, pill_sz, pill_sz);

                let pushed = if pill_a < 0.995 {
                    r.push_opacity_layer(pill_rect.inset(-16.0, -16.0), pill_a)
                } else {
                    false
                };
                r.draw_liquid_glass_button(
                    pill_rect,
                    15.0,
                    GlassBtnVariant::Regular,
                    false,
                    false,
                    self.mouse_pos,
                    self.glass_off(),
                );
                r.stroke_rounded_rect(pill_rect, 15.0, accent.with_alpha(0.32), 1.0);
                r.draw_text(
                    alpha_bucket_label(b),
                    pill_rect,
                    22.0,
                    700,
                    accent,
                    TextAlign::Center,
                    true,
                    false,
                );
                if pushed {
                    r.pop_layer();
                }
            }
        }

        self.hit_regions.push(HitRegion {
            rect: hit_rect,
            action: UiAction::ScrubAlphaIndex(strip_rect),
        });
    }
}
