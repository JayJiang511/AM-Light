use super::*;

// ============================================================================
// Pure-Rust Audio Tag, Duration & Artwork Parsers (Zero External Crates)
// ============================================================================

#[derive(Clone, Debug, Default)]
pub(super) struct ParsedAudioMeta {
    pub(super) title: Option<String>,
    pub(super) artist: Option<String>,
    pub(super) album: Option<String>,
    pub(super) track_number: Option<u32>,
    pub(super) year: Option<String>,
    pub(super) duration_sec: f64,
    pub(super) sample_rate: u32,
    pub(super) bit_depth: u32,
    pub(super) channels: u32,
    pub(super) bitrate_kbps: u32,
    pub(super) codec: String,
    pub(super) audio_traits: Vec<String>,
    pub(super) embedded_artwork: Option<Vec<u8>>,
}

pub(super) fn push_unique_trait(traits: &mut Vec<String>, label: &str) {
    if !traits.iter().any(|t| t == label) {
        traits.push(label.to_string());
    }
}

pub(super) fn clean_tag_string(raw: &str) -> Option<String> {
    let trimmed = raw.trim_matches(|c: char| c == '\0' || c.is_whitespace());
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

pub(super) fn parse_track_number_str(raw: &str) -> Option<u32> {
    let first = raw.trim().split('/').next()?.trim();
    let digits: String = first.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse::<u32>().ok().filter(|&n| n > 0)
}

pub(super) fn parse_year_str(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.len() >= 4 && trimmed.as_bytes()[..4].iter().all(|b| b.is_ascii_digit()) {
        Some(trimmed[..4].to_string())
    } else {
        clean_tag_string(trimmed)
    }
}

/// Filename fallback parser supporting:
/// Strips ONLY an explicit leading track-number prefix from a filename stem or metadata title:
/// - `[01] Title` / `(01) Title` (1–3 digits inside brackets)
/// - `01. Title` / `01.Title` (without splitting decimals like `3.14`)
/// - `01 - Title` / `01 – Title` / `01 — Title` / `01 － Title`
/// - `01-Title` (without splitting numeric ranges like `9-5` or `24-7`)
/// - `01_Title` / `01、Title` / `01．Title`
///
/// Legitimate numeric titles without an explicit separator (e.g. `"21 Guns"`, `"1989"`,
/// `"99 Red Balloons"`) are ALWAYS preserved intact.
pub(crate) fn strip_leading_track_number(raw: &str) -> (Option<u32>, &str) {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return (None, trimmed);
    }

    // Handle leading `[01] ` or `(01) `
    if (trimmed.starts_with('[') || trimmed.starts_with('(')) && trimmed.len() >= 4 {
        let close = if trimmed.starts_with('[') { ']' } else { ')' };
        if let Some(pos) = trimmed.find(close) {
            let inner = trimmed[1..pos].trim();
            if !inner.is_empty() && inner.len() <= 3 && inner.bytes().all(|b| b.is_ascii_digit()) {
                let rest = trimmed[pos + 1..].trim_start_matches(|c: char| {
                    c.is_whitespace() || matches!(c, '.' | '-' | '–' | '—' | '－' | '_' | '、' | '．')
                });
                if !rest.is_empty() {
                    let track_no = inner.parse::<u32>().ok().filter(|&n| n > 0);
                    return (track_no, rest.trim());
                }
            }
        }
    }

    // Handle leading `01. `, `01 - `, `01_`, `01、`, `01．`, `01.Title`, `01-Title`
    // Require an explicit separator — NEVER strip bare-space prefixes like `"21 Guns"`!
    let digits_len = trimmed.bytes().take_while(|b| b.is_ascii_digit()).count();
    if (1..=3).contains(&digits_len) && digits_len < trimmed.len() {
        let after = &trimmed[digits_len..];
        let sep_matched = if let Some(rest) = after.strip_prefix(". ") {
            Some(rest)
        } else if let Some(rest) = after.strip_prefix(" - ") {
            Some(rest)
        } else if let Some(rest) = after.strip_prefix(" – ") {
            Some(rest)
        } else if let Some(rest) = after.strip_prefix(" — ") {
            Some(rest)
        } else if let Some(rest) = after.strip_prefix(" － ") {
            Some(rest)
        } else if let Some(rest) = after.strip_prefix('_') {
            Some(rest.trim_start())
        } else if let Some(rest) = after.strip_prefix('、') {
            Some(rest.trim_start())
        } else if let Some(rest) = after.strip_prefix('．') {
            Some(rest.trim_start())
        } else if let Some(rest) = after.strip_prefix('.') {
            // Avoid eating decimal titles like `"3.14"`
            (!rest.starts_with(|c: char| c.is_ascii_digit())).then(|| rest.trim_start())
        } else if let Some(rest) = after.strip_prefix('-') {
            // Avoid eating numeric ranges like `"9-5"` or `"24-7"`
            (!rest.starts_with(|c: char| c.is_ascii_digit())).then(|| rest.trim_start())
        } else {
            None
        };
        if let Some(rest) = sep_matched {
            let rest_trimmed = rest.trim();
            if !rest_trimmed.is_empty() {
                let track_no = trimmed[..digits_len].parse::<u32>().ok().filter(|&n| n > 0);
                return (track_no, rest_trimmed);
            }
        }
    }

    (None, trimmed)
}

/// Parses clean `(track_no, artist, title)` from common filename stems:
/// - `"Artist - Title"` / `"Artist – Title"`
/// - `"01. Title"` / `"01 - Title"` / `"01_Title"` / `"01、Title"` / `"[01] Title"`
/// - `"01. Artist - Title"` / `"01 - Artist - Title"`
pub(super) fn parse_filename_fallback(stem: &str) -> (Option<u32>, Option<String>, String) {
    let trimmed = stem.trim();
    if trimmed.is_empty() {
        return (None, None, "未知曲目".to_string());
    }

    let (mut track_no, work) = strip_leading_track_number(trimmed);

    // Split `Artist - Title` (or `Artist – Title`, `Artist — Title`, `Artist － Title`)
    for sep in [" - ", " – ", " — ", " － "] {
        if let Some((left, right)) = work.split_once(sep) {
            let l = left.trim();
            let r = right.trim();
            if !l.is_empty() && !r.is_empty() {
                if l.len() <= 3 && l.bytes().all(|b| b.is_ascii_digit()) && track_no.is_none() {
                    track_no = l.parse::<u32>().ok().filter(|&n| n > 0);
                    return (track_no, None, r.to_string());
                }
                return (track_no, Some(l.to_string()), r.to_string());
            }
        }
    }

    // Compact `Artist-Title` (no spaces) when CJK is present and not a hyphenated compound/date
    if work.matches('-').count() == 1 {
        if let Some((left, right)) = work.split_once('-') {
            let l = left.trim();
            let r = right.trim();
            let l_low = l.to_ascii_lowercase();
            let r_low = r.to_ascii_lowercase();
            let is_compound = matches!(
                (l_low.as_str(), r_low.as_str()),
                ("hi", "res")
                    | ("lo", "fi")
                    | ("k", "pop")
                    | ("j", "pop")
                    | ("c", "pop")
                    | ("r", "b")
                    | ("ac", "dc")
                    | ("tv", "size")
                    | ("off", "vocal")
                    | ("non", "stop")
                    | ("x", "mas")
            ) || (l.bytes().all(|b| b.is_ascii_digit())
                && r.bytes().all(|b| b.is_ascii_digit()));
            if !is_compound
                && !l.is_empty()
                && !r.is_empty()
                && (contains_cjk(l) || contains_cjk(r))
            {
                return (track_no, Some(l.to_string()), r.to_string());
            }
        }
    }

    // Compact `Artist_Title` (single underscore with CJK so snake_case English files stay intact)
    if work.matches('_').count() == 1 {
        if let Some((left, right)) = work.split_once('_') {
            let l = left.trim();
            let r = right.trim();
            if !l.is_empty()
                && !r.is_empty()
                && !(l.len() <= 3 && l.bytes().all(|b| b.is_ascii_digit()))
                && (contains_cjk(l) || contains_cjk(r))
            {
                return (track_no, Some(l.to_string()), r.to_string());
            }
        }
    }

    let title = if work.is_empty() {
        trimmed.to_string()
    } else {
        work.to_string()
    };
    (track_no, None, title)
}

pub(crate) fn split_artist_title_from_stem(stem: &str) -> (Option<u32>, Option<String>, String) {
    parse_filename_fallback(stem)
}

#[inline]
pub(super) fn has_cjk_or_kana_or_cjk_punct(s: &str) -> bool {
    s.chars().any(|c| {
        ('\u{4E00}'..='\u{9FFF}').contains(&c)
            || ('\u{3400}'..='\u{4DBF}').contains(&c)
            || ('\u{3040}'..='\u{30FF}').contains(&c)
            || ('\u{3000}'..='\u{303F}').contains(&c)
            || ('\u{FF01}'..='\u{FF60}').contains(&c)
    })
}

#[inline]
pub(super) fn looks_like_gbk_multibyte(slice: &[u8]) -> bool {
    let mut i = 0usize;
    let mut gb2312_pairs = 0usize;
    let mut ext_pairs = 0usize;
    while i < slice.len() {
        let b0 = slice[i];
        if b0 < 0x80 {
            i += 1;
            continue;
        }
        if i + 1 >= slice.len() {
            return false;
        }
        let b1 = slice[i + 1];
        if (0xA1..=0xFE).contains(&b0) && (0xA1..=0xFE).contains(&b1) {
            gb2312_pairs += 1;
            i += 2;
        } else if (0x81..=0xFE).contains(&b0)
            && ((0x40..=0x7E).contains(&b1) || (0x80..=0xFE).contains(&b1))
        {
            ext_pairs += 1;
            i += 2;
        } else {
            return false;
        }
    }
    gb2312_pairs > 0 && gb2312_pairs >= ext_pairs
}

/// Decodes ID3v2 `enc == 0` text frames:
/// 1. Pure ASCII fast path.
/// 2. Strict UTF-8 (handles taggers that write UTF-8 while setting encoding byte `0`).
/// 3. Strict Win32 GBK/GB18030 (`936` / `54936`, `MB_ERR_INVALID_CHARS`) accepted ONLY when byte
///    pairs match genuine GB2312/GBK distribution and decode to CJK/Kana/CJK punctuation so
///    Western Latin-1 (`Café`, `Björk`, `Motörhead`) stays intact!
/// 4. ISO-8859-1 fallback.
pub(super) fn decode_id3_latin1_or_gbk(bytes: &[u8]) -> String {
    let slice = bytes.split(|&b| b == 0).next().unwrap_or(bytes);
    if slice.is_empty() {
        return String::new();
    }
    if slice.iter().all(|&b| b < 0x80) {
        return String::from_utf8_lossy(slice).into_owned();
    }
    if let Ok(utf8) = std::str::from_utf8(slice) {
        return utf8.to_string();
    }
    #[cfg(target_os = "windows")]
    {
        use windows::Win32::Globalization::{MultiByteToWideChar, MB_ERR_INVALID_CHARS};
        if slice.len() <= (i32::MAX as usize) / 2 && looks_like_gbk_multibyte(slice) {
            for cp in [936u32, 54936u32] {
                let needed = unsafe { MultiByteToWideChar(cp, MB_ERR_INVALID_CHARS, slice, None) };
                if needed > 0 {
                    let mut wide = vec![0u16; needed as usize];
                    let written = unsafe {
                        MultiByteToWideChar(cp, MB_ERR_INVALID_CHARS, slice, Some(&mut wide))
                    };
                    if written > 0 {
                        wide.truncate(written as usize);
                        let decoded = String::from_utf16_lossy(&wide);
                        if has_cjk_or_kana_or_cjk_punct(&decoded) {
                            return decoded;
                        }
                    }
                }
            }
        }
    }
    slice.iter().map(|&b| b as char).collect()
}

// --- ID3v2.3 / v2.4 + MP3 Duration ---

pub(super) fn decode_synchsafe_u32(b: [u8; 4]) -> u32 {
    (((b[0] & 0x7F) as u32) << 21)
        | (((b[1] & 0x7F) as u32) << 14)
        | (((b[2] & 0x7F) as u32) << 7)
        | ((b[3] & 0x7F) as u32)
}

pub(super) fn deunsynchronize(raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(raw.len());
    let mut i = 0;
    while i < raw.len() {
        out.push(raw[i]);
        if raw[i] == 0xFF && i + 1 < raw.len() && raw[i + 1] == 0x00 {
            i += 2;
        } else {
            i += 1;
        }
    }
    out
}

pub(super) fn decode_id3_text(enc: u8, bytes: &[u8]) -> String {
    match enc {
        // ISO-8859-1 (with smart UTF-8 & GBK/GB18030 detection for legacy Chinese MP3 tags)
        0 => decode_id3_latin1_or_gbk(bytes),
        // UTF-16 with BOM (LE or BE)
        1 => {
            if bytes.len() < 2 {
                return String::new();
            }
            let (is_be, body) = if bytes[0] == 0xFE && bytes[1] == 0xFF {
                (true, &bytes[2..])
            } else if bytes[0] == 0xFF && bytes[1] == 0xFE {
                (false, &bytes[2..])
            } else {
                (false, bytes)
            };
            let mut u16s = Vec::with_capacity(body.len() / 2);
            for pair in body.chunks_exact(2) {
                let code = if is_be {
                    u16::from_be_bytes([pair[0], pair[1]])
                } else {
                    u16::from_le_bytes([pair[0], pair[1]])
                };
                if code == 0 {
                    break;
                }
                u16s.push(code);
            }
            String::from_utf16_lossy(&u16s)
        }
        // UTF-16BE without BOM
        2 => {
            let mut u16s = Vec::with_capacity(bytes.len() / 2);
            for pair in bytes.chunks_exact(2) {
                let code = u16::from_be_bytes([pair[0], pair[1]]);
                if code == 0 {
                    break;
                }
                u16s.push(code);
            }
            String::from_utf16_lossy(&u16s)
        }
        // UTF-8
        _ => {
            let slice = bytes.split(|&b| b == 0).next().unwrap_or(bytes);
            String::from_utf8_lossy(slice).into_owned()
        }
    }
}

/// Parses an ID3v2.2, ID3v2.3, or ID3v2.4 tag starting at byte 0 of `data`.
/// Returns total ID3v2 tag byte length (including 10-byte header) if valid.
pub(super) fn parse_id3v2_bytes(data: &[u8], meta: &mut ParsedAudioMeta) -> Option<usize> {
    if data.len() < 10 || &data[0..3] != b"ID3" {
        return None;
    }
    let ver_major = data[3];
    if ver_major != 2 && ver_major != 3 && ver_major != 4 {
        let tag_size = decode_synchsafe_u32([data[6], data[7], data[8], data[9]]) as usize;
        return Some(10 + tag_size);
    }
    let flags = data[5];
    let tag_unsync = (flags & 0x80) != 0;
    let has_ext_header = ver_major != 2 && (flags & 0x40) != 0;
    let has_footer = ver_major == 4 && (flags & 0x10) != 0;
    let tag_size = decode_synchsafe_u32([data[6], data[7], data[8], data[9]]) as usize;
    let body_total = 10usize.saturating_add(tag_size);
    let total_size = body_total.saturating_add(if has_footer { 10 } else { 0 });

    let body_end = body_total.min(data.len());
    if body_end <= 10 {
        return Some(total_size);
    }

    let raw_body = &data[10..body_end];
    let owned_body: Vec<u8>;
    let body: &[u8] = if tag_unsync && (ver_major == 2 || ver_major == 3) {
        owned_body = deunsynchronize(raw_body);
        &owned_body
    } else {
        raw_body
    };

    let mut has_front_cover = false;
    let mut fallback_artist: Option<String> = None;

    // ID3v2.2 uses 6-byte frame headers (3-byte ID + 3-byte big-endian size) and `PIC` frames
    if ver_major == 2 {
        let mut pos = 0usize;
        while pos + 6 <= body.len() {
            let fid = &body[pos..pos + 3];
            if fid[0] == 0 {
                break;
            }
            if !fid.iter().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit()) {
                break;
            }
            let frame_size = ((body[pos + 3] as usize) << 16)
                | ((body[pos + 4] as usize) << 8)
                | (body[pos + 5] as usize);
            pos += 6;
            if frame_size == 0 {
                break;
            }
            let actual_size = frame_size.min(body.len().saturating_sub(pos));
            let payload = &body[pos..pos + actual_size];
            pos += actual_size;

            match fid {
                b"TT2" | b"TP1" | b"TP2" | b"TAL" | b"TRK" | b"TYE" | b"TLE" => {
                    if payload.is_empty() {
                        continue;
                    }
                    let text = decode_id3_text(payload[0], &payload[1..]);
                    match fid {
                        b"TT2" => {
                            if let Some(s) = clean_tag_string(&text) {
                                meta.title = Some(s);
                            }
                        }
                        b"TP1" => {
                            if let Some(s) = clean_tag_string(&text) {
                                meta.artist = Some(s);
                            }
                        }
                        b"TP2" => {
                            if let Some(s) = clean_tag_string(&text) {
                                fallback_artist = Some(s);
                            }
                        }
                        b"TAL" => {
                            if let Some(s) = clean_tag_string(&text) {
                                meta.album = Some(s);
                            }
                        }
                        b"TRK" => {
                            if let Some(n) = parse_track_number_str(&text) {
                                meta.track_number = Some(n);
                            }
                        }
                        b"TYE" => {
                            if meta.year.is_none() {
                                meta.year = parse_year_str(&text);
                            }
                        }
                        b"TLE" => {
                            if meta.duration_sec <= 0.0 {
                                if let Ok(ms) = text.trim().parse::<f64>() {
                                    if ms > 0.0 && ms < 86_400_000.0 {
                                        meta.duration_sec = ms / 1000.0;
                                    }
                                }
                            }
                        }
                        _ => {}
                    }
                }
                b"PIC" => {
                    // enc (1) + image_format (3, e.g. "JPG"/"PNG") + pic_type (1) + desc + img
                    if payload.len() < 7 {
                        continue;
                    }
                    let enc = payload[0];
                    let pic_type = payload[4];
                    let desc_slice = &payload[5..];
                    let img_offset = match enc {
                        1 | 2 => {
                            let mut k = 0usize;
                            let mut found = None;
                            while k + 1 < desc_slice.len() {
                                if desc_slice[k] == 0 && desc_slice[k + 1] == 0 {
                                    found = Some(k + 2);
                                    break;
                                }
                                k += 2;
                            }
                            found.or_else(|| find_embedded_image_start(desc_slice, 512))
                        }
                        _ => desc_slice
                            .iter()
                            .position(|&b| b == 0)
                            .map(|off| off + 1)
                            .or_else(|| find_embedded_image_start(desc_slice, 512)),
                    };
                    let Some(mut off) = img_offset else {
                        continue;
                    };
                    if off >= desc_slice.len() {
                        continue;
                    }
                    if !looks_like_image_bytes(&desc_slice[off..]) {
                        if let Some(fallback_off) = find_embedded_image_start(desc_slice, 512) {
                            off = fallback_off;
                        }
                    }
                    let img = &desc_slice[off..];
                    if img.len() <= MAX_EMBEDDED_ART_BYTES && looks_like_image_bytes(img) {
                        if pic_type == 3 || (!has_front_cover && meta.embedded_artwork.is_none()) {
                            meta.embedded_artwork = Some(img.to_vec());
                            if pic_type == 3 {
                                has_front_cover = true;
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        if meta.artist.is_none() {
            meta.artist = fallback_artist;
        }
        return Some(total_size);
    }

    let mut pos = 0usize;
    if has_ext_header && body.len() >= 4 {
        let ext_len = if ver_major == 4 {
            decode_synchsafe_u32([body[0], body[1], body[2], body[3]]) as usize
        } else {
            let sz = u32::from_be_bytes([body[0], body[1], body[2], body[3]]) as usize;
            sz.saturating_add(4)
        };
        if ext_len > 0 && ext_len <= body.len() {
            pos = ext_len;
        }
    }

    while pos + 10 <= body.len() {
        let fid = &body[pos..pos + 4];
        if fid[0] == 0 {
            break;
        }
        if !fid.iter().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit()) {
            break;
        }
        let sz_bytes = [body[pos + 4], body[pos + 5], body[pos + 6], body[pos + 7]];
        let f1 = body[pos + 9];
        let mut frame_size = if ver_major == 4 {
            let ss = decode_synchsafe_u32(sz_bytes) as usize;
            let raw_u32 = u32::from_be_bytes(sz_bytes) as usize;
            // Some taggers mistakenly write non-synchsafe sizes in ID3v2.4
            if sz_bytes.iter().any(|&b| (b & 0x80) != 0) && pos + 10 + raw_u32 <= body.len() {
                raw_u32
            } else {
                ss
            }
        } else {
            u32::from_be_bytes(sz_bytes) as usize
        };

        pos += 10;
        if frame_size == 0 || pos + frame_size > body.len() {
            if frame_size == 0 {
                break;
            }
            frame_size = body.len().saturating_sub(pos);
        }

        let mut payload = &body[pos..pos + frame_size];
        pos += frame_size;

        // Skip compressed/encrypted frames we cannot safely decode raw
        if (ver_major == 3 && (f1 & 0xC0) != 0) || (ver_major == 4 && (f1 & 0x0C) != 0) {
            continue;
        }

        let deunsync_buf: Vec<u8>;
        if ver_major == 4 && ((f1 & 0x02) != 0 || tag_unsync) {
            deunsync_buf = deunsynchronize(payload);
            payload = &deunsync_buf;
        }
        // Data length indicator flag (ID3v2.4 bit 0)
        if ver_major == 4 && (f1 & 0x01) != 0 && payload.len() >= 4 {
            payload = &payload[4..];
        }

        match fid {
            b"TIT2" | b"TPE1" | b"TPE2" | b"TALB" | b"TRCK" | b"TYER" | b"TDRC" | b"TLEN" => {
                if payload.is_empty() {
                    continue;
                }
                let text = decode_id3_text(payload[0], &payload[1..]);
                match fid {
                    b"TIT2" => {
                        if let Some(s) = clean_tag_string(&text) {
                            meta.title = Some(s);
                        }
                    }
                    b"TPE1" => {
                        if let Some(s) = clean_tag_string(&text) {
                            meta.artist = Some(s);
                        }
                    }
                    b"TPE2" => {
                        if let Some(s) = clean_tag_string(&text) {
                            fallback_artist = Some(s);
                        }
                    }
                    b"TALB" => {
                        if let Some(s) = clean_tag_string(&text) {
                            meta.album = Some(s);
                        }
                    }
                    b"TRCK" => {
                        if let Some(n) = parse_track_number_str(&text) {
                            meta.track_number = Some(n);
                        }
                    }
                    b"TYER" | b"TDRC" => {
                        if meta.year.is_none() {
                            meta.year = parse_year_str(&text);
                        }
                    }
                    b"TLEN" => {
                        if meta.duration_sec <= 0.0 {
                            if let Ok(ms) = text.trim().parse::<f64>() {
                                if ms > 0.0 && ms < 86_400_000.0 {
                                    meta.duration_sec = ms / 1000.0;
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
            b"APIC" => {
                if payload.len() < 8 {
                    continue;
                }
                let enc = payload[0];
                let rest = &payload[1..];
                let Some(mime_end) = rest.iter().position(|&b| b == 0) else {
                    continue;
                };
                if mime_end + 2 >= rest.len() {
                    continue;
                }
                let pic_type = rest[mime_end + 1];
                let desc_start = mime_end + 2;
                let desc_slice = &rest[desc_start..];
                let img_offset = match enc {
                    1 | 2 => {
                        // UTF-16 null terminator is 2 zero bytes on a 2-byte boundary
                        let mut k = 0usize;
                        let mut found = None;
                        while k + 1 < desc_slice.len() {
                            if desc_slice[k] == 0 && desc_slice[k + 1] == 0 {
                                found = Some(k + 2);
                                break;
                            }
                            k += 2;
                        }
                        found.or_else(|| find_embedded_image_start(desc_slice, 512))
                    }
                    _ => desc_slice
                        .iter()
                        .position(|&b| b == 0)
                        .map(|off| off + 1)
                        .or_else(|| find_embedded_image_start(desc_slice, 512)),
                };
                let Some(mut off) = img_offset else {
                    continue;
                };
                if off >= desc_slice.len() {
                    continue;
                }
                if !looks_like_image_bytes(&desc_slice[off..]) {
                    if let Some(fallback_off) = find_embedded_image_start(desc_slice, 512) {
                        off = fallback_off;
                    }
                }
                let img = &desc_slice[off..];
                if img.len() <= MAX_EMBEDDED_ART_BYTES && looks_like_image_bytes(img) {
                    if pic_type == 3 || (!has_front_cover && meta.embedded_artwork.is_none()) {
                        meta.embedded_artwork = Some(img.to_vec());
                        if pic_type == 3 {
                            has_front_cover = true;
                        }
                    }
                }
            }
            _ => {}
        }
    }

    if meta.artist.is_none() {
        meta.artist = fallback_artist;
    }

    Some(total_size)
}

#[derive(Clone, Copy, Debug)]
pub(super) struct MpegFrameHeader {
    pub(super) mpeg_version: u8, // 1, 2, or 25 (for 2.5)
    pub(super) bitrate_kbps: u32,
    pub(super) sample_rate: u32,
    pub(super) channels: u32,
    pub(super) samples_per_frame: u32,
    pub(super) frame_len: usize,
}

pub(super) fn parse_mpeg_frame_header(b: &[u8]) -> Option<MpegFrameHeader> {
    if b.len() < 4 || b[0] != 0xFF || (b[1] & 0xE0) != 0xE0 {
        return None;
    }
    let ver_bits = (b[1] >> 3) & 0x03;
    let layer_bits = (b[1] >> 1) & 0x03;
    let br_idx = ((b[2] >> 4) & 0x0F) as usize;
    let sr_idx = ((b[2] >> 2) & 0x03) as usize;
    let padding = ((b[2] >> 1) & 0x01) as usize;
    let ch_mode = (b[3] >> 6) & 0x03;

    if ver_bits == 1 || layer_bits == 0 || br_idx == 0 || br_idx == 15 || sr_idx == 3 {
        return None;
    }

    let mpeg_version = match ver_bits {
        3 => 1,
        2 => 2,
        0 => 25,
        _ => return None,
    };
    let layer = match layer_bits {
        3 => 1,
        2 => 2,
        1 => 3,
        _ => return None,
    };

    const SR_V1: [u32; 3] = [44100, 48000, 32000];
    const SR_V2: [u32; 3] = [22050, 24000, 16000];
    const SR_V25: [u32; 3] = [11025, 12000, 8000];
    let sample_rate = match mpeg_version {
        1 => SR_V1[sr_idx],
        2 => SR_V2[sr_idx],
        _ => SR_V25[sr_idx],
    };

    const BR_V1_L1: [u32; 16] = [
        0, 32, 64, 96, 128, 160, 192, 224, 256, 288, 320, 352, 384, 416, 448, 0,
    ];
    const BR_V1_L2: [u32; 16] = [
        0, 32, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 384, 0,
    ];
    const BR_V1_L3: [u32; 16] = [
        0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 0,
    ];
    const BR_V2_L1: [u32; 16] = [
        0, 32, 48, 56, 64, 80, 96, 112, 128, 144, 160, 176, 192, 224, 256, 0,
    ];
    const BR_V2_L23: [u32; 16] = [
        0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160, 0,
    ];

    let bitrate_kbps = match (mpeg_version, layer) {
        (1, 1) => BR_V1_L1[br_idx],
        (1, 2) => BR_V1_L2[br_idx],
        (1, 3) => BR_V1_L3[br_idx],
        (_, 1) => BR_V2_L1[br_idx],
        (_, _) => BR_V2_L23[br_idx],
    };
    if bitrate_kbps == 0 {
        return None;
    }

    let samples_per_frame = match (mpeg_version, layer) {
        (_, 1) => 384,
        (_, 2) => 1152,
        (1, 3) => 1152,
        (_, 3) => 576,
        _ => 1152,
    };

    let frame_len = if layer == 1 {
        ((12 * (bitrate_kbps as usize * 1000) / sample_rate as usize) + padding) * 4
    } else if layer == 3 && mpeg_version != 1 {
        (72 * (bitrate_kbps as usize * 1000) / sample_rate as usize) + padding
    } else {
        (144 * (bitrate_kbps as usize * 1000) / sample_rate as usize) + padding
    };
    if frame_len < 24 {
        return None;
    }

    let channels = if ch_mode == 3 { 1 } else { 2 };
    Some(MpegFrameHeader {
        mpeg_version,
        bitrate_kbps,
        sample_rate,
        channels,
        samples_per_frame,
        frame_len,
    })
}

pub(super) fn inspect_mp3_audio_stream(buf: &[u8], audio_bytes: u64, meta: &mut ParsedAudioMeta) {
    let limit = buf.len().saturating_sub(4);
    let mut i = 0usize;
    while i < limit {
        if buf[i] == 0xFF && (buf[i + 1] & 0xE0) == 0xE0 {
            if let Some(hdr) = parse_mpeg_frame_header(&buf[i..]) {
                // Verify Xing / Info / VBRI header inside first frame
                let xing_off = i + 4
                    + match (hdr.mpeg_version, hdr.channels) {
                        (1, 1) => 17,
                        (1, _) => 32,
                        (_, 1) => 9,
                        (_, _) => 17,
                    };
                if xing_off + 12 <= buf.len()
                    && (&buf[xing_off..xing_off + 4] == b"Xing"
                        || &buf[xing_off..xing_off + 4] == b"Info")
                {
                    let flags = u32::from_be_bytes([
                        buf[xing_off + 4],
                        buf[xing_off + 5],
                        buf[xing_off + 6],
                        buf[xing_off + 7],
                    ]);
                    meta.sample_rate = hdr.sample_rate;
                    meta.channels = hdr.channels;
                    meta.bitrate_kbps = hdr.bitrate_kbps;
                    if (flags & 0x01) != 0 && xing_off + 12 <= buf.len() {
                        let frames = u32::from_be_bytes([
                            buf[xing_off + 8],
                            buf[xing_off + 9],
                            buf[xing_off + 10],
                            buf[xing_off + 11],
                        ]);
                        if frames > 0 && hdr.sample_rate > 0 {
                            let dur =
                                (frames as f64 * hdr.samples_per_frame as f64) / hdr.sample_rate as f64;
                            meta.duration_sec = dur;
                            if audio_bytes > 0 && dur > 0.5 {
                                meta.bitrate_kbps =
                                    ((audio_bytes as f64 * 8.0) / (dur * 1000.0)).round() as u32;
                            }
                        }
                    }
                    return;
                }

                let vbri_off = i + 36;
                if vbri_off + 18 <= buf.len() && &buf[vbri_off..vbri_off + 4] == b"VBRI" {
                    let frames = u32::from_be_bytes([
                        buf[vbri_off + 14],
                        buf[vbri_off + 15],
                        buf[vbri_off + 16],
                        buf[vbri_off + 17],
                    ]);
                    meta.sample_rate = hdr.sample_rate;
                    meta.channels = hdr.channels;
                    meta.bitrate_kbps = hdr.bitrate_kbps;
                    if frames > 0 && hdr.sample_rate > 0 {
                        let dur =
                            (frames as f64 * hdr.samples_per_frame as f64) / hdr.sample_rate as f64;
                        meta.duration_sec = dur;
                        if audio_bytes > 0 && dur > 0.5 {
                            meta.bitrate_kbps =
                                ((audio_bytes as f64 * 8.0) / (dur * 1000.0)).round() as u32;
                        }
                    }
                    return;
                }

                // Confirm a second valid sync right after frame_len when buffer allows, or accept single frame
                let next_ok = if i + hdr.frame_len + 4 <= buf.len() {
                    parse_mpeg_frame_header(&buf[i + hdr.frame_len..]).is_some()
                } else {
                    true
                };
                if next_ok {
                    meta.sample_rate = hdr.sample_rate;
                    meta.channels = hdr.channels;
                    meta.bitrate_kbps = hdr.bitrate_kbps;
                    if meta.duration_sec <= 0.0 && audio_bytes > 0 && hdr.bitrate_kbps > 0 {
                        meta.duration_sec =
                            (audio_bytes as f64 * 8.0) / (hdr.bitrate_kbps as f64 * 1000.0);
                    }
                    return;
                }
            }
        }
        i += 1;
    }
}

pub(super) fn parse_mp3_reader<R: Read + Seek>(reader: &mut R, file_size: u64) -> ParsedAudioMeta {
    let mut meta = ParsedAudioMeta {
        codec: "MP3".to_string(),
        ..Default::default()
    };

    let mut head10 = [0u8; 10];
    let mut audio_start = 0u64;
    if reader.read_exact(&mut head10).is_ok() && &head10[0..3] == b"ID3" {
        let tag_size = decode_synchsafe_u32([head10[6], head10[7], head10[8], head10[9]]) as usize;
        let to_read = (10usize.saturating_add(tag_size)).min(MAX_TAG_READ_BYTES);
        let mut tag_buf = vec![0u8; to_read];
        tag_buf[..10].copy_from_slice(&head10);
        let _ = reader.read_exact(&mut tag_buf[10..]);
        if let Some(total) = parse_id3v2_bytes(&tag_buf, &mut meta) {
            audio_start = total as u64;
        }
    }

    // Check optional 128-byte ID3v1 tail for fallback tags & accurate audio byte count
    let mut has_id3v1 = false;
    if file_size >= 128 && reader.seek(SeekFrom::End(-128)).is_ok() {
        let mut tail = [0u8; 128];
        if reader.read_exact(&mut tail).is_ok() && &tail[0..3] == b"TAG" {
            has_id3v1 = true;
            if meta.title.is_none() {
                meta.title = clean_tag_string(&decode_id3_text(0, &tail[3..33]));
            }
            if meta.artist.is_none() {
                meta.artist = clean_tag_string(&decode_id3_text(0, &tail[33..63]));
            }
            if meta.album.is_none() {
                meta.album = clean_tag_string(&decode_id3_text(0, &tail[63..93]));
            }
            if meta.year.is_none() {
                meta.year = parse_year_str(&decode_id3_text(0, &tail[93..97]));
            }
            if meta.track_number.is_none() && tail[125] == 0 && tail[126] > 0 {
                meta.track_number = Some(tail[126] as u32);
            }
        }
    }

    if reader.seek(SeekFrom::Start(audio_start)).is_ok() {
        let mut probe = vec![0u8; 65_536];
        let mut got = 0usize;
        while got < probe.len() {
            match reader.read(&mut probe[got..]) {
                Ok(0) | Err(_) => break,
                Ok(n) => got += n,
            }
        }
        probe.truncate(got);
        let audio_bytes = file_size
            .saturating_sub(audio_start)
            .saturating_sub(if has_id3v1 { 128 } else { 0 });
        inspect_mp3_audio_stream(&probe, audio_bytes, &mut meta);
    }

    meta
}

// --- FLAC Parser (STREAMINFO + VORBIS_COMMENT + PICTURE) ---

pub(super) fn decode_base64_relaxed(raw: &str) -> Option<Vec<u8>> {
    let cleaned: String = raw
        .chars()
        .filter(|c| !c.is_ascii_whitespace() && *c != '\0')
        .collect();
    if cleaned.is_empty() {
        return None;
    }
    general_purpose::STANDARD
        .decode(cleaned.as_bytes())
        .or_else(|_| general_purpose::STANDARD_NO_PAD.decode(cleaned.trim_end_matches('=').as_bytes()))
        .ok()
}

pub(super) fn parse_vorbis_comment_block(block: &[u8], meta: &mut ParsedAudioMeta) {
    if block.len() < 8 {
        return;
    }
    let vendor_len = u32::from_le_bytes([block[0], block[1], block[2], block[3]]) as usize;
    let mut pos = 4usize.saturating_add(vendor_len);
    if pos + 4 > block.len() {
        return;
    }
    let count = u32::from_le_bytes([block[pos], block[pos + 1], block[pos + 2], block[pos + 3]])
        as usize;
    pos += 4;

    let mut album_artist: Option<String> = None;
    let mut has_front_cover = false;
    for _ in 0..count.min(512) {
        if pos + 4 > block.len() {
            break;
        }
        let len =
            u32::from_le_bytes([block[pos], block[pos + 1], block[pos + 2], block[pos + 3]])
                as usize;
        pos += 4;
        if pos + len > block.len() {
            break;
        }
        let entry_bytes = &block[pos..pos + len];
        pos += len;
        let Some(eq_idx) = entry_bytes.iter().position(|&b| b == b'=') else {
            continue;
        };
        let key = String::from_utf8_lossy(&entry_bytes[..eq_idx])
            .trim()
            .to_ascii_uppercase();
        let val_bytes = &entry_bytes[eq_idx + 1..];
        match key.as_str() {
            "METADATA_BLOCK_PICTURE" => {
                if !has_front_cover && val_bytes.len() <= (MAX_EMBEDDED_ART_BYTES * 4 / 3) + 4096 {
                    if let Ok(b64_str) = std::str::from_utf8(val_bytes) {
                        if let Some(decoded) = decode_base64_relaxed(b64_str) {
                            if let Some((pic_type, img)) = parse_flac_picture_block(&decoded) {
                                if pic_type == 3 || meta.embedded_artwork.is_none() {
                                    meta.embedded_artwork = Some(img);
                                    if pic_type == 3 {
                                        has_front_cover = true;
                                    }
                                }
                            }
                        }
                    }
                }
            }
            "COVERART" => {
                if meta.embedded_artwork.is_none()
                    && val_bytes.len() <= (MAX_EMBEDDED_ART_BYTES * 4 / 3) + 4096
                {
                    if let Ok(b64_str) = std::str::from_utf8(val_bytes) {
                        if let Some(decoded) = decode_base64_relaxed(b64_str) {
                            if decoded.len() <= MAX_EMBEDDED_ART_BYTES
                                && looks_like_image_bytes(&decoded)
                            {
                                meta.embedded_artwork = Some(decoded);
                            }
                        }
                    }
                }
            }
            _ => {
                let v = String::from_utf8_lossy(val_bytes);
                match key.as_str() {
                    "TITLE" => {
                        if let Some(s) = clean_tag_string(&v) {
                            meta.title = Some(s);
                        }
                    }
                    "ARTIST" => {
                        if let Some(s) = clean_tag_string(&v) {
                            meta.artist = Some(s);
                        }
                    }
                    "ALBUMARTIST" | "ALBUM ARTIST" => {
                        if let Some(s) = clean_tag_string(&v) {
                            album_artist = Some(s);
                        }
                    }
                    "ALBUM" => {
                        if let Some(s) = clean_tag_string(&v) {
                            meta.album = Some(s);
                        }
                    }
                    "TRACKNUMBER" | "TRACK" => {
                        if let Some(n) = parse_track_number_str(&v) {
                            meta.track_number = Some(n);
                        }
                    }
                    "DATE" | "YEAR" => {
                        if meta.year.is_none() {
                            meta.year = parse_year_str(&v);
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    if meta.artist.is_none() {
        meta.artist = album_artist;
    }
}

pub(super) fn parse_flac_picture_block(block: &[u8]) -> Option<(u32, Vec<u8>)> {
    if block.len() < 32 {
        return None;
    }
    let pic_type = u32::from_be_bytes([block[0], block[1], block[2], block[3]]);
    let mime_len = u32::from_be_bytes([block[4], block[5], block[6], block[7]]) as usize;
    let mut pos = 8usize.saturating_add(mime_len);
    if pos + 4 > block.len() {
        return None;
    }
    let desc_len =
        u32::from_be_bytes([block[pos], block[pos + 1], block[pos + 2], block[pos + 3]]) as usize;
    pos = pos.saturating_add(4).saturating_add(desc_len);
    // width(4) + height(4) + color_depth(4) + indexed_colors(4) + data_len(4) = 20 bytes
    if pos + 20 > block.len() {
        return None;
    }
    pos += 16;
    let data_len =
        u32::from_be_bytes([block[pos], block[pos + 1], block[pos + 2], block[pos + 3]]) as usize;
    pos += 4;
    if data_len == 0 || data_len > MAX_EMBEDDED_ART_BYTES || pos + data_len > block.len() {
        return None;
    }
    let img = &block[pos..pos + data_len];
    if looks_like_image_bytes(img) {
        Some((pic_type, img.to_vec()))
    } else {
        None
    }
}

pub(super) fn parse_flac_reader<R: Read + Seek>(reader: &mut R, file_size: u64) -> ParsedAudioMeta {
    let mut meta = ParsedAudioMeta {
        codec: "FLAC".to_string(),
        ..Default::default()
    };
    push_unique_trait(&mut meta.audio_traits, "lossless");

    let mut magic = [0u8; 4];
    if reader.read_exact(&mut magic).is_err() {
        return meta;
    }

    // Handle optional leading ID3v2 tag before `fLaC`
    if &magic[0..3] == b"ID3" {
        let mut rest6 = [0u8; 6];
        if reader.read_exact(&mut rest6).is_ok() {
            let tag_size = decode_synchsafe_u32([rest6[2], rest6[3], rest6[4], rest6[5]]) as usize;
            let to_read = (10usize.saturating_add(tag_size)).min(MAX_TAG_READ_BYTES);
            let mut buf = vec![0u8; to_read];
            buf[0..4].copy_from_slice(&magic);
            buf[4..10].copy_from_slice(&rest6);
            let _ = reader.read_exact(&mut buf[10..]);
            let _ = parse_id3v2_bytes(&buf, &mut meta);
            let _ = reader.seek(SeekFrom::Start(10u64.saturating_add(tag_size as u64)));
            if reader.read_exact(&mut magic).is_err() {
                return meta;
            }
        }
    }

    if &magic != b"fLaC" {
        return meta;
    }

    let mut has_front_cover = false;
    for _ in 0..128 {
        let mut hdr = [0u8; 4];
        if reader.read_exact(&mut hdr).is_err() {
            break;
        }
        let is_last = (hdr[0] & 0x80) != 0;
        let block_type = hdr[0] & 0x7F;
        let block_len = ((hdr[1] as usize) << 16) | ((hdr[2] as usize) << 8) | (hdr[3] as usize);

        match block_type {
            // STREAMINFO
            0 if block_len >= 18 && block_len <= 4096 => {
                let mut block = vec![0u8; block_len];
                if reader.read_exact(&mut block).is_err() {
                    break;
                }
                let packed = u64::from_be_bytes([
                    block[10], block[11], block[12], block[13], block[14], block[15], block[16],
                    block[17],
                ]);
                let sample_rate = ((packed >> 44) & 0xFFFFF) as u32;
                let channels = (((packed >> 41) & 0x07) as u32) + 1;
                let bit_depth = (((packed >> 36) & 0x1F) as u32) + 1;
                let total_samples = packed & 0x000F_FFFF_FFFF;

                meta.sample_rate = sample_rate;
                meta.channels = channels;
                meta.bit_depth = bit_depth;
                if sample_rate > 0 && total_samples > 0 {
                    meta.duration_sec = total_samples as f64 / sample_rate as f64;
                    if file_size > 0 && meta.duration_sec > 0.1 {
                        meta.bitrate_kbps = ((file_size as f64 * 8.0)
                            / (meta.duration_sec * 1000.0))
                            .round() as u32;
                    }
                }
                if sample_rate > 48_000 || bit_depth >= 24 {
                    push_unique_trait(&mut meta.audio_traits, "hi-res-lossless");
                }
            }
            // VORBIS_COMMENT (allow up to MAX_TAG_READ_BYTES for base64 METADATA_BLOCK_PICTURE)
            4 if block_len <= MAX_TAG_READ_BYTES => {
                let mut block = vec![0u8; block_len];
                if reader.read_exact(&mut block).is_err() {
                    break;
                }
                parse_vorbis_comment_block(&block, &mut meta);
            }
            // PICTURE
            6 if block_len <= MAX_TAG_READ_BYTES && !has_front_cover => {
                let mut block = vec![0u8; block_len];
                if reader.read_exact(&mut block).is_err() {
                    break;
                }
                if let Some((pic_type, img)) = parse_flac_picture_block(&block) {
                    if pic_type == 3 || meta.embedded_artwork.is_none() {
                        meta.embedded_artwork = Some(img);
                        if pic_type == 3 {
                            has_front_cover = true;
                        }
                    }
                }
            }
            _ => {
                if reader.seek(SeekFrom::Current(block_len as i64)).is_err() {
                    break;
                }
            }
        }

        if is_last {
            break;
        }
    }

    meta
}

// --- MP4 / M4A / ALAC Parser ---

pub(super) fn parse_mp4_ilst(data: &[u8], meta: &mut ParsedAudioMeta) {
    let mut pos = 0usize;
    let mut album_artist: Option<String> = None;

    while pos + 8 <= data.len() {
        let size = u32::from_be_bytes([data[pos], data[pos + 1], data[pos + 2], data[pos + 3]])
            as usize;
        let atom = &data[pos + 4..pos + 8];
        if size < 8 || pos + size > data.len() {
            break;
        }
        let body = &data[pos + 8..pos + size];
        pos += size;

        // Walk child boxes looking for `data`
        let mut cpos = 0usize;
        while cpos + 8 <= body.len() {
            let csize32 = u32::from_be_bytes([
                body[cpos],
                body[cpos + 1],
                body[cpos + 2],
                body[cpos + 3],
            ]) as usize;
            let catom = &body[cpos + 4..cpos + 8];
            let (chdr_len, csize) = if csize32 == 1 && cpos + 16 <= body.len() {
                let s64 = u64::from_be_bytes([
                    body[cpos + 8],
                    body[cpos + 9],
                    body[cpos + 10],
                    body[cpos + 11],
                    body[cpos + 12],
                    body[cpos + 13],
                    body[cpos + 14],
                    body[cpos + 15],
                ]) as usize;
                (16usize, s64)
            } else {
                (8usize, csize32)
            };
            if csize < chdr_len || cpos + csize > body.len() {
                break;
            }
            if catom == b"data" && csize >= chdr_len + 8 {
                let data_hdr = cpos + chdr_len;
                let type_ind = u32::from_be_bytes([
                    body[data_hdr],
                    body[data_hdr + 1],
                    body[data_hdr + 2],
                    body[data_hdr + 3],
                ]);
                let payload = &body[data_hdr + 8..cpos + csize];
                match atom {
                    b"\xA9nam" => {
                        if let Some(s) = clean_tag_string(&String::from_utf8_lossy(payload)) {
                            meta.title = Some(s);
                        }
                    }
                    b"\xA9ART" => {
                        if let Some(s) = clean_tag_string(&String::from_utf8_lossy(payload)) {
                            meta.artist = Some(s);
                        }
                    }
                    b"aART" => {
                        if let Some(s) = clean_tag_string(&String::from_utf8_lossy(payload)) {
                            album_artist = Some(s);
                        }
                    }
                    b"\xA9alb" => {
                        if let Some(s) = clean_tag_string(&String::from_utf8_lossy(payload)) {
                            meta.album = Some(s);
                        }
                    }
                    b"\xA9day" => {
                        if let Some(s) = parse_year_str(&String::from_utf8_lossy(payload)) {
                            meta.year = Some(s);
                        }
                    }
                    b"trkn" => {
                        if payload.len() >= 4 {
                            let n = u16::from_be_bytes([payload[2], payload[3]]) as u32;
                            if n > 0 {
                                meta.track_number = Some(n);
                            }
                        }
                    }
                    b"covr" => {
                        if meta.embedded_artwork.is_none()
                            && payload.len() <= MAX_EMBEDDED_ART_BYTES
                            && looks_like_image_bytes(payload)
                            && matches!(type_ind, 0 | 13 | 14 | 27)
                        {
                            meta.embedded_artwork = Some(payload.to_vec());
                        }
                    }
                    _ => {}
                }
            }
            cpos += csize;
        }
    }

    if meta.artist.is_none() {
        meta.artist = album_artist;
    }
}

pub(super) fn parse_mp4_moov_bytes(moov: &[u8], meta: &mut ParsedAudioMeta) {
    fn walk_boxes(buf: &[u8], depth: usize, meta: &mut ParsedAudioMeta) {
        if depth > 8 {
            return;
        }
        let mut pos = 0usize;
        while pos + 8 <= buf.len() {
            let size32 =
                u32::from_be_bytes([buf[pos], buf[pos + 1], buf[pos + 2], buf[pos + 3]]) as usize;
            let atom = &buf[pos + 4..pos + 8];
            let (hdr_len, box_size) = if size32 == 1 {
                if pos + 16 > buf.len() {
                    break;
                }
                let s64 = u64::from_be_bytes([
                    buf[pos + 8],
                    buf[pos + 9],
                    buf[pos + 10],
                    buf[pos + 11],
                    buf[pos + 12],
                    buf[pos + 13],
                    buf[pos + 14],
                    buf[pos + 15],
                ]) as usize;
                (16usize, s64)
            } else if size32 == 0 {
                (8usize, buf.len().saturating_sub(pos))
            } else {
                (8usize, size32)
            };
            if box_size < hdr_len || pos + box_size > buf.len() {
                break;
            }
            let body = &buf[pos + hdr_len..pos + box_size];
            pos += box_size;

            match atom {
                b"mvhd" => {
                    if !body.is_empty() {
                        let ver = body[0];
                        if ver == 0 && body.len() >= 20 {
                            let timescale =
                                u32::from_be_bytes([body[12], body[13], body[14], body[15]]);
                            let dur =
                                u32::from_be_bytes([body[16], body[17], body[18], body[19]]);
                            if timescale > 0 && dur > 0 {
                                meta.duration_sec = dur as f64 / timescale as f64;
                            }
                        } else if ver == 1 && body.len() >= 32 {
                            let timescale =
                                u32::from_be_bytes([body[20], body[21], body[22], body[23]]);
                            let dur = u64::from_be_bytes([
                                body[24], body[25], body[26], body[27], body[28], body[29],
                                body[30], body[31],
                            ]);
                            if timescale > 0 && dur > 0 {
                                meta.duration_sec = dur as f64 / timescale as f64;
                            }
                        }
                    }
                }
                b"trak" | b"mdia" | b"minf" | b"stbl" | b"udta" => {
                    walk_boxes(body, depth + 1, meta);
                }
                b"meta" => {
                    // Standard MP4 `meta` FullBox has 4 bytes version/flags before child boxes;
                    // tolerate non-standard encoders that omit the 4 bytes.
                    if body.len() > 8 {
                        let skip4_looks_valid = body.len() >= 12
                            && body[8..12]
                                .iter()
                                .all(|b| b.is_ascii_alphanumeric() || *b == b' ');
                        if skip4_looks_valid {
                            walk_boxes(&body[4..], depth + 1, meta);
                        } else {
                            walk_boxes(body, depth + 1, meta);
                        }
                    }
                }
                b"ilst" => {
                    parse_mp4_ilst(body, meta);
                }
                b"stsd" => {
                    // FullBox: 4 bytes ver/flags + 4 bytes entry_count
                    if body.len() >= 16 {
                        let entries = &body[8..];
                        let mut epos = 0usize;
                        while epos + 8 <= entries.len() {
                            let esize = u32::from_be_bytes([
                                entries[epos],
                                entries[epos + 1],
                                entries[epos + 2],
                                entries[epos + 3],
                            ]) as usize;
                            let eatom = &entries[epos + 4..epos + 8];
                            if esize < 8 || epos + esize > entries.len() {
                                break;
                            }
                            let ebody = &entries[epos + 8..epos + esize];
                            epos += esize;

                            // AudioSampleEntry standard header is 28 bytes inside ebody
                            if ebody.len() >= 28 {
                                let ch = u16::from_be_bytes([ebody[16], ebody[17]]) as u32;
                                let bits = u16::from_be_bytes([ebody[18], ebody[19]]) as u32;
                                let sr = u32::from_be_bytes([
                                    ebody[24], ebody[25], ebody[26], ebody[27],
                                ]) >> 16;
                                if ch > 0 && meta.channels == 0 {
                                    meta.channels = ch;
                                }
                                if sr > 0 && meta.sample_rate == 0 {
                                    meta.sample_rate = sr;
                                }
                                if bits > 0 && meta.bit_depth == 0 {
                                    meta.bit_depth = bits;
                                }
                            }

                            match eatom {
                                b"alac" => {
                                    meta.codec = "ALAC".to_string();
                                    push_unique_trait(&mut meta.audio_traits, "lossless");
                                    // Inspect nested ALACSpecificConfig (`alac` child box after 28-byte header)
                                    if ebody.len() >= 28 + 36 {
                                        let inner = &ebody[28..];
                                        if inner.len() >= 36 && &inner[4..8] == b"alac" {
                                            // FullBox header 12 bytes -> ALACSpecificConfig(24 bytes)
                                            let cfg = &inner[12..];
                                            if cfg.len() >= 24 {
                                                let bd = cfg[5] as u32;
                                                let ch = cfg[9] as u32;
                                                let sr = u32::from_be_bytes([
                                                    cfg[20], cfg[21], cfg[22], cfg[23],
                                                ]);
                                                if bd > 0 {
                                                    meta.bit_depth = bd;
                                                }
                                                if ch > 0 {
                                                    meta.channels = ch;
                                                }
                                                if sr > 0 {
                                                    meta.sample_rate = sr;
                                                }
                                            }
                                        }
                                    }
                                    if meta.sample_rate > 48_000 || meta.bit_depth >= 24 {
                                        push_unique_trait(
                                            &mut meta.audio_traits,
                                            "hi-res-lossless",
                                        );
                                    }
                                }
                                b"fLaC" => {
                                    meta.codec = "FLAC".to_string();
                                    push_unique_trait(&mut meta.audio_traits, "lossless");
                                    if meta.sample_rate > 48_000 || meta.bit_depth >= 24 {
                                        push_unique_trait(
                                            &mut meta.audio_traits,
                                            "hi-res-lossless",
                                        );
                                    }
                                }
                                b"mp4a" => {
                                    if meta.codec.is_empty() {
                                        meta.codec = "AAC".to_string();
                                    }
                                }
                                b"Opus" => {
                                    meta.codec = "Opus".to_string();
                                }
                                _ => {}
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }

    walk_boxes(moov, 0, meta);
}

pub(super) fn parse_mp4_reader<R: Read + Seek>(reader: &mut R, file_size: u64) -> ParsedAudioMeta {
    let mut meta = ParsedAudioMeta {
        codec: "AAC".to_string(),
        ..Default::default()
    };

    let mut pos = 0u64;
    for _ in 0..256 {
        if pos + 8 > file_size {
            break;
        }
        if reader.seek(SeekFrom::Start(pos)).is_err() {
            break;
        }
        let mut hdr = [0u8; 8];
        if reader.read_exact(&mut hdr).is_err() {
            break;
        }
        let size32 = u32::from_be_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]) as u64;
        let atom = [hdr[4], hdr[5], hdr[6], hdr[7]];
        let (hdr_len, box_size) = if size32 == 1 {
            let mut ext = [0u8; 8];
            if reader.read_exact(&mut ext).is_err() {
                break;
            }
            (16u64, u64::from_be_bytes(ext))
        } else if size32 == 0 {
            (8u64, file_size.saturating_sub(pos))
        } else {
            (8u64, size32)
        };
        if box_size < hdr_len {
            break;
        }

        if &atom == b"moov" {
            let body_len = (box_size - hdr_len) as usize;
            if body_len > 0 && body_len <= MAX_TAG_READ_BYTES {
                let mut moov = vec![0u8; body_len];
                if reader.read_exact(&mut moov).is_ok() {
                    parse_mp4_moov_bytes(&moov, &mut meta);
                }
            }
            break;
        }

        pos = pos.saturating_add(box_size);
    }

    if meta.duration_sec > 0.1 && file_size > 0 && meta.bitrate_kbps == 0 {
        meta.bitrate_kbps = ((file_size as f64 * 8.0) / (meta.duration_sec * 1000.0)).round() as u32;
    }

    meta
}

// --- WAV Parser (fmt + data + LIST/INFO + optional ID3 chunk) ---

pub(super) fn parse_wav_reader<R: Read + Seek>(reader: &mut R, file_size: u64) -> ParsedAudioMeta {
    let mut meta = ParsedAudioMeta {
        codec: "WAV".to_string(),
        ..Default::default()
    };
    push_unique_trait(&mut meta.audio_traits, "lossless");

    let mut riff = [0u8; 12];
    if reader.read_exact(&mut riff).is_err() {
        return meta;
    }
    if &riff[0..4] != b"RIFF" || &riff[8..12] != b"WAVE" {
        return meta;
    }

    let mut byte_rate = 0u32;
    let mut data_size = 0u64;
    let mut pos = 12u64;

    for _ in 0..256 {
        if pos + 8 > file_size {
            break;
        }
        if reader.seek(SeekFrom::Start(pos)).is_err() {
            break;
        }
        let mut chdr = [0u8; 8];
        if reader.read_exact(&mut chdr).is_err() {
            break;
        }
        let cid = [chdr[0], chdr[1], chdr[2], chdr[3]];
        let csize = u32::from_le_bytes([chdr[4], chdr[5], chdr[6], chdr[7]]) as u64;
        let data_pos = pos + 8;
        let padded = csize.saturating_add(csize & 1);
        pos = data_pos.saturating_add(padded);

        match &cid {
            b"fmt " if csize >= 16 && csize <= 4096 => {
                let mut fmt = vec![0u8; csize as usize];
                if reader.read_exact(&mut fmt).is_ok() {
                    let audio_fmt = u16::from_le_bytes([fmt[0], fmt[1]]);
                    let channels = u16::from_le_bytes([fmt[2], fmt[3]]) as u32;
                    let sample_rate = u32::from_le_bytes([fmt[4], fmt[5], fmt[6], fmt[7]]);
                    byte_rate = u32::from_le_bytes([fmt[8], fmt[9], fmt[10], fmt[11]]);
                    let mut bits = u16::from_le_bytes([fmt[14], fmt[15]]) as u32;
                    if audio_fmt == 0xFFFE && fmt.len() >= 20 {
                        let valid_bits = u16::from_le_bytes([fmt[18], fmt[19]]) as u32;
                        if valid_bits > 0 {
                            bits = valid_bits;
                        }
                    }
                    meta.channels = channels;
                    meta.sample_rate = sample_rate;
                    meta.bit_depth = bits;
                    if byte_rate > 0 {
                        meta.bitrate_kbps = (byte_rate * 8) / 1000;
                    }
                    if sample_rate > 48_000 || bits >= 24 {
                        push_unique_trait(&mut meta.audio_traits, "hi-res-lossless");
                    }
                }
            }
            b"data" => {
                data_size = csize;
            }
            b"LIST" if csize >= 4 && csize <= 1024 * 1024 => {
                let mut list = vec![0u8; csize as usize];
                if reader.read_exact(&mut list).is_ok() && &list[0..4] == b"INFO" {
                    let mut ipos = 4usize;
                    while ipos + 8 <= list.len() {
                        let sub_id = &list[ipos..ipos + 4];
                        let sub_sz = u32::from_le_bytes([
                            list[ipos + 4],
                            list[ipos + 5],
                            list[ipos + 6],
                            list[ipos + 7],
                        ]) as usize;
                        ipos += 8;
                        if ipos + sub_sz > list.len() {
                            break;
                        }
                        let val = String::from_utf8_lossy(&list[ipos..ipos + sub_sz]);
                        match sub_id {
                            b"INAM" => {
                                if let Some(s) = clean_tag_string(&val) {
                                    meta.title = Some(s);
                                }
                            }
                            b"IART" => {
                                if let Some(s) = clean_tag_string(&val) {
                                    meta.artist = Some(s);
                                }
                            }
                            b"IPRD" => {
                                if let Some(s) = clean_tag_string(&val) {
                                    meta.album = Some(s);
                                }
                            }
                            b"ICRD" => {
                                if meta.year.is_none() {
                                    meta.year = parse_year_str(&val);
                                }
                            }
                            b"ITRK" | b"IPRT" => {
                                if meta.track_number.is_none() {
                                    meta.track_number = parse_track_number_str(&val);
                                }
                            }
                            _ => {}
                        }
                        ipos += sub_sz + (sub_sz & 1);
                    }
                }
            }
            b"id3 " | b"ID3 " | b"ID32" if csize >= 10 && csize <= MAX_TAG_READ_BYTES as u64 => {
                let mut id3_buf = vec![0u8; csize as usize];
                if reader.read_exact(&mut id3_buf).is_ok() {
                    let _ = parse_id3v2_bytes(&id3_buf, &mut meta);
                }
            }
            _ => {}
        }
    }

    if data_size > 0 {
        if byte_rate > 0 {
            meta.duration_sec = data_size as f64 / byte_rate as f64;
        } else if meta.sample_rate > 0 && meta.channels > 0 && meta.bit_depth >= 8 {
            let calc_br =
                meta.sample_rate as f64 * meta.channels as f64 * (meta.bit_depth as f64 / 8.0);
            if calc_br > 0.0 {
                meta.duration_sec = data_size as f64 / calc_br;
            }
        }
    }

    meta
}

// --- Ogg (Vorbis / Opus) Reader with Multi-Page Comment & Picture Reassembly ---

pub(super) fn parse_ogg_reader<R: Read + Seek>(reader: &mut R, file_size: u64, ext: &str) -> ParsedAudioMeta {
    let mut meta = ParsedAudioMeta {
        codec: if ext == "opus" {
            "Opus".to_string()
        } else {
            "Vorbis".to_string()
        },
        ..Default::default()
    };

    // Reassemble logical Ogg packets across OggS pages up to MAX_TAG_READ_BYTES so multi-page
    // Vorbis/Opus comment packets carrying base64 `METADATA_BLOCK_PICTURE` parse completely.
    let mut cur_packet: Vec<u8> = Vec::new();
    let mut packets_seen = 0usize;
    let mut total_read = 0usize;
    let mut valid_ogg = false;
    let mut parsed_comment = false;

    for _ in 0..512 {
        if total_read >= MAX_TAG_READ_BYTES || packets_seen >= 3 {
            break;
        }
        let mut hdr = [0u8; 27];
        if reader.read_exact(&mut hdr).is_err() {
            break;
        }
        if &hdr[0..4] != b"OggS" {
            break;
        }
        valid_ogg = true;
        let seg_count = hdr[26] as usize;
        let mut lacing = vec![0u8; seg_count];
        if reader.read_exact(&mut lacing).is_err() {
            break;
        }
        let page_payload_len: usize = lacing.iter().map(|&b| b as usize).sum();
        if total_read.saturating_add(page_payload_len) > MAX_TAG_READ_BYTES {
            break;
        }
        let mut page_data = vec![0u8; page_payload_len];
        if reader.read_exact(&mut page_data).is_err() {
            break;
        }
        total_read += 27 + seg_count + page_payload_len;

        let mut offset = 0usize;
        for &seg_len_u8 in &lacing {
            let seg_len = seg_len_u8 as usize;
            if offset + seg_len > page_data.len() {
                break;
            }
            if cur_packet.len().saturating_add(seg_len) <= MAX_TAG_READ_BYTES {
                cur_packet.extend_from_slice(&page_data[offset..offset + seg_len]);
            }
            offset += seg_len;
            if seg_len < 255 {
                packets_seen += 1;
                if cur_packet.starts_with(b"\x01vorbis") && cur_packet.len() >= 16 {
                    meta.channels = cur_packet[11] as u32;
                    meta.sample_rate = u32::from_le_bytes([
                        cur_packet[12],
                        cur_packet[13],
                        cur_packet[14],
                        cur_packet[15],
                    ]);
                } else if cur_packet.starts_with(b"OpusHead") && cur_packet.len() >= 16 {
                    meta.codec = "Opus".to_string();
                    meta.channels = cur_packet[9] as u32;
                    meta.sample_rate = 48_000;
                } else if cur_packet.starts_with(b"\x03vorbis") {
                    parse_vorbis_comment_block(&cur_packet[7..], &mut meta);
                    parsed_comment = true;
                } else if cur_packet.starts_with(b"OpusTags") {
                    parse_vorbis_comment_block(&cur_packet[8..], &mut meta);
                    parsed_comment = true;
                }
                cur_packet.clear();
                if packets_seen >= 3 {
                    break;
                }
            }
        }
    }

    // Fallback raw header probe when page lacing is non-standard or truncated
    if (!valid_ogg || !parsed_comment) && reader.seek(SeekFrom::Start(0)).is_ok() {
        let mut head = vec![0u8; (file_size as usize).min(65_536)];
        let got = reader.read(&mut head).unwrap_or(0);
        head.truncate(got);
        if got >= 32 && &head[0..4] == b"OggS" {
            if meta.sample_rate == 0 {
                if let Some(pos) = head.windows(7).position(|w| w == b"\x01vorbis") {
                    if pos + 16 <= head.len() {
                        meta.channels = head[pos + 11] as u32;
                        meta.sample_rate = u32::from_le_bytes([
                            head[pos + 12],
                            head[pos + 13],
                            head[pos + 14],
                            head[pos + 15],
                        ]);
                    }
                } else if let Some(pos) = head.windows(8).position(|w| w == b"OpusHead") {
                    if pos + 16 <= head.len() {
                        meta.codec = "Opus".to_string();
                        meta.channels = head[pos + 9] as u32;
                        meta.sample_rate = 48_000;
                    }
                }
            }
            if !parsed_comment {
                if let Some(pos) = head.windows(7).position(|w| w == b"\x03vorbis") {
                    parse_vorbis_comment_block(&head[pos + 7..], &mut meta);
                } else if let Some(pos) = head.windows(8).position(|w| w == b"OpusTags") {
                    parse_vorbis_comment_block(&head[pos + 8..], &mut meta);
                }
            }
        } else if !valid_ogg {
            return meta;
        }
    }

    // Estimate exact duration from last OggS page granule position
    let tail_len = (file_size as usize).min(65_536);
    if tail_len >= 27 && reader.seek(SeekFrom::End(-(tail_len as i64))).is_ok() {
        let mut tail = vec![0u8; tail_len];
        if let Ok(n) = reader.read(&mut tail) {
            tail.truncate(n);
            let mut last_granule: u64 = 0;
            let mut idx = 0usize;
            while idx + 14 <= tail.len() {
                if &tail[idx..idx + 4] == b"OggS" {
                    let g = u64::from_le_bytes([
                        tail[idx + 6],
                        tail[idx + 7],
                        tail[idx + 8],
                        tail[idx + 9],
                        tail[idx + 10],
                        tail[idx + 11],
                        tail[idx + 12],
                        tail[idx + 13],
                    ]);
                    if g != u64::MAX && g > last_granule {
                        last_granule = g;
                    }
                    idx += 27;
                } else {
                    idx += 1;
                }
            }
            let sr = if meta.codec == "Opus" {
                48_000
            } else {
                meta.sample_rate
            };
            if sr > 0 && last_granule > 0 {
                meta.duration_sec = last_granule as f64 / sr as f64;
                if meta.duration_sec > 0.1 {
                    meta.bitrate_kbps =
                        ((file_size as f64 * 8.0) / (meta.duration_sec * 1000.0)).round() as u32;
                }
            }
        }
    }

    meta
}

// --- AIFF / AIFC Parser (COMM + NAME/AUTH + ID3 chunk) ---

pub(super) fn decode_ieee_extended_80(b: &[u8]) -> f64 {
    if b.len() < 10 {
        return 0.0;
    }
    let sign = if (b[0] & 0x80) != 0 { -1.0 } else { 1.0 };
    let exp = (((b[0] & 0x7F) as i32) << 8) | (b[1] as i32);
    let mant = u64::from_be_bytes([b[2], b[3], b[4], b[5], b[6], b[7], b[8], b[9]]);
    if exp == 0 && mant == 0 {
        return 0.0;
    }
    if exp == 0x7FFF {
        return 0.0;
    }
    let f = (mant as f64) * 2.0f64.powi(exp - 16383 - 63);
    sign * f
}

pub(super) fn parse_aiff_reader<R: Read + Seek>(reader: &mut R, file_size: u64) -> ParsedAudioMeta {
    let mut meta = ParsedAudioMeta {
        codec: "AIFF".to_string(),
        ..Default::default()
    };
    push_unique_trait(&mut meta.audio_traits, "lossless");

    let mut form = [0u8; 12];
    if reader.read_exact(&mut form).is_err() {
        return meta;
    }
    if &form[0..4] != b"FORM" || (&form[8..12] != b"AIFF" && &form[8..12] != b"AIFC") {
        return meta;
    }

    let mut pos = 12u64;
    for _ in 0..256 {
        if pos + 8 > file_size {
            break;
        }
        if reader.seek(SeekFrom::Start(pos)).is_err() {
            break;
        }
        let mut chdr = [0u8; 8];
        if reader.read_exact(&mut chdr).is_err() {
            break;
        }
        let cid = [chdr[0], chdr[1], chdr[2], chdr[3]];
        let csize = u32::from_be_bytes([chdr[4], chdr[5], chdr[6], chdr[7]]) as u64;
        let data_pos = pos + 8;
        let padded = csize.saturating_add(csize & 1);
        pos = data_pos.saturating_add(padded);

        match &cid {
            b"COMM" if csize >= 18 && csize <= 4096 => {
                let mut comm = vec![0u8; csize as usize];
                if reader.read_exact(&mut comm).is_ok() {
                    let channels = u16::from_be_bytes([comm[0], comm[1]]) as u32;
                    let num_frames = u32::from_be_bytes([comm[2], comm[3], comm[4], comm[5]]) as u64;
                    let bit_depth = u16::from_be_bytes([comm[6], comm[7]]) as u32;
                    let sr = decode_ieee_extended_80(&comm[8..18]).round() as u32;
                    meta.channels = channels;
                    meta.bit_depth = bit_depth;
                    meta.sample_rate = sr;
                    if sr > 0 && num_frames > 0 {
                        meta.duration_sec = num_frames as f64 / sr as f64;
                        if file_size > 0 && meta.duration_sec > 0.1 {
                            meta.bitrate_kbps =
                                ((file_size as f64 * 8.0) / (meta.duration_sec * 1000.0)).round()
                                    as u32;
                        }
                    }
                    if sr > 48_000 || bit_depth >= 24 {
                        push_unique_trait(&mut meta.audio_traits, "hi-res-lossless");
                    }
                }
            }
            b"NAME" if csize > 0 && csize <= 65_536 => {
                let mut buf = vec![0u8; csize as usize];
                if reader.read_exact(&mut buf).is_ok() && meta.title.is_none() {
                    meta.title = clean_tag_string(&String::from_utf8_lossy(&buf));
                }
            }
            b"AUTH" if csize > 0 && csize <= 65_536 => {
                let mut buf = vec![0u8; csize as usize];
                if reader.read_exact(&mut buf).is_ok() && meta.artist.is_none() {
                    meta.artist = clean_tag_string(&String::from_utf8_lossy(&buf));
                }
            }
            b"ID3 " | b"id3 " | b"ID32" if csize >= 10 && csize <= MAX_TAG_READ_BYTES as u64 => {
                let mut id3_buf = vec![0u8; csize as usize];
                if reader.read_exact(&mut id3_buf).is_ok() {
                    let _ = parse_id3v2_bytes(&id3_buf, &mut meta);
                }
            }
            _ => {}
        }
    }

    meta
}

pub(super) fn parse_audio_file_metadata(path: &Path, ext: &str, file_size: u64) -> ParsedAudioMeta {
    let Ok(raw_file) = fs::File::open(path) else {
        return ParsedAudioMeta {
            codec: codec_from_ext(ext),
            ..Default::default()
        };
    };
    // 64 KiB read buffer collapses hundreds of tiny header/atom/frame `ReadFile` syscalls per
    // audio file into 1-2 sequential kernel reads during library scans.
    let mut file = std::io::BufReader::with_capacity(64 * 1024, raw_file);
    match ext {
        "mp3" => parse_mp3_reader(&mut file, file_size),
        "flac" => parse_flac_reader(&mut file, file_size),
        "m4a" | "mp4" | "alac" | "m4b" => parse_mp4_reader(&mut file, file_size),
        "wav" => parse_wav_reader(&mut file, file_size),
        "aif" | "aiff" => parse_aiff_reader(&mut file, file_size),
        "ogg" | "oga" | "opus" => parse_ogg_reader(&mut file, file_size, ext),
        "aac" => {
            let mut meta = parse_mp3_reader(&mut file, file_size);
            meta.codec = "AAC".to_string();
            meta
        }
        _ => {
            // Sniff container magic bytes when extension is missing or non-standard
            let mut magic = [0u8; 12];
            let n = file.read(&mut magic).unwrap_or(0);
            let _ = file.seek(SeekFrom::Start(0));
            if n >= 4 && &magic[..4] == b"fLaC" {
                parse_flac_reader(&mut file, file_size)
            } else if n >= 12 && &magic[..4] == b"RIFF" && &magic[8..12] == b"WAVE" {
                parse_wav_reader(&mut file, file_size)
            } else if n >= 12
                && &magic[..4] == b"FORM"
                && (&magic[8..12] == b"AIFF" || &magic[8..12] == b"AIFC")
            {
                parse_aiff_reader(&mut file, file_size)
            } else if n >= 8 && &magic[4..8] == b"ftyp" {
                parse_mp4_reader(&mut file, file_size)
            } else if n >= 3 && (&magic[..3] == b"ID3" || (magic[0] == 0xFF && (magic[1] & 0xE0) == 0xE0)) {
                parse_mp3_reader(&mut file, file_size)
            } else if n >= 4 && &magic[..4] == b"OggS" {
                parse_ogg_reader(&mut file, file_size, ext)
            } else {
                ParsedAudioMeta {
                    codec: codec_from_ext(ext),
                    ..Default::default()
                }
            }
        }
    }
}

/// Extracts real embedded tags (ID3v2/ID3v1, FLAC Vorbis/STREAMINFO, MP4/M4A `ilst`/`mvhd`,
/// WAV `fmt `/`data`/`LIST/INFO`/`ID3`, AIFF `COMM`/`ID3`, Ogg/Opus), duration, artwork URL,
/// and audio traits from a local audio file, falling back cleanly to filename parsing.
pub fn read_local_audio_metadata(path: &Path) -> LocalAudioMeta {
    let ext = path_ext_lower(path);
    let file_size = fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    let parsed = parse_audio_file_metadata(path, &ext, file_size);
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    let (_fn_track_no, fn_artist, fn_title) = parse_filename_fallback(stem);

    let title = parsed.title.unwrap_or_else(|| {
        if stem.trim().is_empty() {
            String::new()
        } else {
            fn_title
        }
    });
    let artist = parsed.artist.or(fn_artist).unwrap_or_default();
    let album = parsed.album.unwrap_or_default();

    let mut dir_cache = HashMap::new();
    let artwork_url = find_local_artwork_for_path(
        path,
        parsed.embedded_artwork.as_deref(),
        &mut dir_cache,
    )
    .or_else(|| lookup_cached_online_cover(&title, &artist, &album));

    LocalAudioMeta {
        title,
        artist,
        album,
        duration_sec: parsed.duration_sec,
        artwork_url,
        audio_traits: parsed.audio_traits,
    }
}

