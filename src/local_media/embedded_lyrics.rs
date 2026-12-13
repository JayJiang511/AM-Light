use super::*;

// ============================================================================
// Pure-Rust Embedded Audio Lyrics Extraction (ID3v2 USLT/SYLT, Vorbis, MP4 ©lyr)
// ============================================================================

pub(super) fn clean_embedded_lyrics(raw: &str) -> Option<String> {
    let normalized = raw
        .trim_matches('\0')
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    let trimmed = normalized.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

pub(super) fn looks_like_syllable_synced_lyrics_text(text: &str) -> bool {
    let trimmed = text.trim_start_matches('\u{feff}').trim();
    if trimmed.contains("<tt") && trimmed.contains("<p") && trimmed.contains("<span") {
        return true;
    }
    for line in trimmed.lines().take(96) {
        let l = line.trim();
        let b = l.as_bytes();
        // YRC line: `[startMs,durMs](wStart,wDur,0)...`
        if b.len() >= 10 && b[0] == b'[' && b[1].is_ascii_digit() {
            if let Some(close) = l.find(']') {
                let inner = &l[1..close];
                let after = &l[close + 1..];
                if inner.contains(',') && after.contains('(') && after.contains(',') && after.contains(')') {
                    return true;
                }
                // Enhanced LRC inline word tag: `[mm:ss.xx]<mm:ss.xx>...`
                if inner.contains(':') {
                    if let Some(lt) = after.find('<') {
                        if let Some(rel_gt) = after[lt + 1..].find('>') {
                            let tag = &after[lt + 1..lt + 1 + rel_gt];
                            if tag.bytes().next().is_some_and(|c| c.is_ascii_digit()) && tag.contains(':') {
                                return true;
                            }
                        }
                    }
                }
            }
        }
    }
    false
}

pub(super) fn looks_like_synced_lyrics_text(text: &str) -> bool {
    let trimmed = text.trim_start_matches('\u{feff}').trim();
    if trimmed.contains("<tt") && trimmed.contains("<p") {
        return true;
    }
    for line in trimmed.lines().take(64) {
        let l = line.trim();
        let b = l.as_bytes();
        if b.len() >= 6 && b[0] == b'[' && b[1].is_ascii_digit() {
            if let Some(close) = l.find(']') {
                let inner = &l[1..close];
                if inner.contains(':') || inner.contains(',') {
                    return true;
                }
            }
        }
    }
    false
}

pub(super) fn decode_id3_utf16_with_endian(bytes: &[u8], default_be: bool) -> (String, bool) {
    if bytes.len() < 2 {
        return (String::new(), default_be);
    }
    let (is_be, body) = if bytes[0] == 0xFE && bytes[1] == 0xFF {
        (true, &bytes[2..])
    } else if bytes[0] == 0xFF && bytes[1] == 0xFE {
        (false, &bytes[2..])
    } else {
        (default_be, bytes)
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
    (String::from_utf16_lossy(&u16s), is_be)
}

pub(super) fn decode_id3_text_ex(enc: u8, bytes: &[u8], default_utf16_be: bool) -> (String, bool) {
    match enc {
        0 => (decode_id3_latin1_or_gbk(bytes), default_utf16_be),
        1 => decode_id3_utf16_with_endian(bytes, default_utf16_be),
        2 => decode_id3_utf16_with_endian(bytes, true),
        _ => {
            let slice = bytes.split(|&b| b == 0).next().unwrap_or(bytes);
            (
                String::from_utf8_lossy(slice).into_owned(),
                default_utf16_be,
            )
        }
    }
}

/// Finds `(content_end, next_start)` for a null-terminated ID3 string in encoding `enc`.
pub(super) fn find_id3_null_terminator(enc: u8, bytes: &[u8]) -> Option<(usize, usize)> {
    match enc {
        1 | 2 => {
            let mut k = 0usize;
            while k + 1 < bytes.len() {
                if bytes[k] == 0 && bytes[k + 1] == 0 {
                    return Some((k, k + 2));
                }
                k += 2;
            }
            None
        }
        _ => bytes.iter().position(|&b| b == 0).map(|pos| (pos, pos + 1)),
    }
}

pub(super) fn format_lrc_timestamp(ms: u32) -> String {
    let mins = ms / 60_000;
    let secs = (ms / 1000) % 60;
    let cs = (ms % 1000) / 10;
    format!("{mins:02}:{secs:02}.{cs:02}")
}

pub(super) fn parse_id3_uslt_payload(payload: &[u8]) -> Option<String> {
    if payload.len() < 5 {
        return None;
    }
    let enc = payload[0];
    // Bytes 1..4 are 3-byte ISO-639-2 language code; descriptor starts at byte 4.
    let rest = &payload[4..];
    let (desc_end, body_start) = find_id3_null_terminator(enc, rest)?;
    if body_start >= rest.len() {
        return None;
    }
    let mut default_be = enc == 2;
    if enc == 1 && desc_end >= 2 {
        if rest[0] == 0xFE && rest[1] == 0xFF {
            default_be = true;
        } else if rest[0] == 0xFF && rest[1] == 0xFE {
            default_be = false;
        }
    }
    let (decoded, _) = decode_id3_text_ex(enc, &rest[body_start..], default_be);
    clean_embedded_lyrics(&decoded)
}

pub(super) fn parse_id3_sylt_payload(payload: &[u8]) -> Option<String> {
    if payload.len() < 7 {
        return None;
    }
    let enc = payload[0];
    // Bytes 1..4 = language, byte 4 = timestamp format (2 = milliseconds), byte 5 = content type
    let ts_fmt = payload[4];
    let content_type = payload[5];
    if ts_fmt != 2 || !matches!(content_type, 0 | 1 | 2) {
        return None;
    }
    let rest = &payload[6..];
    let (desc_end, mut pos) = find_id3_null_terminator(enc, rest)?;
    let mut cur_be = enc == 2;
    if enc == 1 && desc_end >= 2 {
        if rest[0] == 0xFE && rest[1] == 0xFF {
            cur_be = true;
        } else if rest[0] == 0xFF && rest[1] == 0xFE {
            cur_be = false;
        }
    }

    let mut entries: Vec<(String, u32)> = Vec::new();
    while pos < rest.len() {
        let Some((txt_end, after_null)) = find_id3_null_terminator(enc, &rest[pos..]) else {
            break;
        };
        let ts_start = pos + after_null;
        if ts_start + 4 > rest.len() {
            break;
        }
        let (chunk, next_be) = decode_id3_text_ex(enc, &rest[pos..pos + txt_end], cur_be);
        cur_be = next_be;
        let ms = u32::from_be_bytes([
            rest[ts_start],
            rest[ts_start + 1],
            rest[ts_start + 2],
            rest[ts_start + 3],
        ]);
        entries.push((chunk, ms));
        pos = ts_start + 4;
    }

    if entries.is_empty() {
        return None;
    }

    let has_newlines = entries
        .iter()
        .any(|(s, _)| s.contains('\n') || s.contains('\r'));
    let mut out_lines: Vec<String> = Vec::new();

    if !has_newlines {
        for (chunk, ms) in entries {
            let clean = chunk.trim();
            if !clean.is_empty() {
                out_lines.push(format!("[{}]{clean}", format_lrc_timestamp(ms)));
            }
        }
    } else {
        let mut cur_line: Vec<(String, u32)> = Vec::new();
        let flush_line = |buf: &mut Vec<(String, u32)>, end_ms_opt: Option<u32>, dst: &mut Vec<String>| {
            if buf.is_empty() {
                return;
            }
            let first_ms = buf[0].1;
            let non_ws_count = buf.iter().filter(|(p, _)| !p.trim().is_empty()).count();
            let has_distinct_ts = buf.iter().any(|(_, ms)| *ms != first_ms);
            if non_ws_count < 2 || !has_distinct_ts {
                let mut joined = String::new();
                for (part, _) in buf.iter() {
                    joined.push_str(part);
                }
                let txt = joined.trim();
                if !txt.is_empty() {
                    dst.push(format!("[{}]{txt}", format_lrc_timestamp(first_ms)));
                }
            } else {
                let mut line = format!("[{}]", format_lrc_timestamp(first_ms));
                let mut any_text = false;
                let mut last_ms = first_ms;
                for (part, ms) in buf.iter() {
                    if !part.is_empty() {
                        any_text = true;
                        last_ms = last_ms.max(*ms);
                        line.push_str(&format!("<{}>{}", format_lrc_timestamp(*ms), part));
                    }
                }
                if any_text {
                    if let Some(end_ms) = end_ms_opt.filter(|&e| e > last_ms) {
                        line.push_str(&format!("<{}>", format_lrc_timestamp(end_ms)));
                    }
                    dst.push(line);
                }
            }
            buf.clear();
        };

        for (raw_chunk, ms) in entries {
            let norm = raw_chunk.replace("\r\n", "\n").replace('\r', "\n");
            let mut parts = norm.split('\n');
            if let Some(first_part) = parts.next() {
                if !first_part.is_empty() {
                    cur_line.push((first_part.to_string(), ms));
                }
            }
            let trailing: Vec<&str> = parts.collect();
            for (idx, next_part) in trailing.iter().enumerate() {
                let is_pure_end_marker = idx == 0 && next_part.is_empty();
                flush_line(
                    &mut cur_line,
                    is_pure_end_marker.then_some(ms),
                    &mut out_lines,
                );
                if !next_part.is_empty() {
                    cur_line.push(((*next_part).to_string(), ms));
                }
            }
        }
        flush_line(&mut cur_line, None, &mut out_lines);
    }

    if out_lines.is_empty() {
        None
    } else {
        Some(out_lines.join("\n"))
    }
}

pub(super) fn extract_id3v2_lyrics_bytes(data: &[u8]) -> Option<String> {
    if data.len() < 10 || &data[0..3] != b"ID3" {
        return None;
    }
    let ver_major = data[3];
    if ver_major != 3 && ver_major != 4 {
        return None;
    }
    let flags = data[5];
    let tag_unsync = (flags & 0x80) != 0;
    let has_ext_header = (flags & 0x40) != 0;
    let tag_size = decode_synchsafe_u32([data[6], data[7], data[8], data[9]]) as usize;
    let body_end = 10usize
        .saturating_add(tag_size)
        .min(data.len())
        .min(MAX_EMBEDDED_LYRICS_TAG_BYTES);
    if body_end <= 10 {
        return None;
    }

    let raw_body = &data[10..body_end];
    let owned_body: Vec<u8>;
    let body: &[u8] = if tag_unsync && ver_major == 3 {
        owned_body = deunsynchronize(raw_body);
        &owned_body
    } else {
        raw_body
    };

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

    let mut syllable_best: Option<String> = None;
    let mut sylt_best: Option<String> = None;
    let mut uslt_synced: Option<String> = None;
    let mut uslt_plain: Option<String> = None;

    while pos + 10 <= body.len() {
        let fid = &body[pos..pos + 4];
        if fid[0] == 0 || !fid.iter().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit()) {
            break;
        }
        let sz_bytes = [body[pos + 4], body[pos + 5], body[pos + 6], body[pos + 7]];
        let f1 = body[pos + 9];
        let mut frame_size = if ver_major == 4 {
            let ss = decode_synchsafe_u32(sz_bytes) as usize;
            let raw_u32 = u32::from_be_bytes(sz_bytes) as usize;
            if sz_bytes.iter().any(|&b| (b & 0x80) != 0) && pos + 10 + raw_u32 <= body.len() {
                raw_u32
            } else {
                ss
            }
        } else {
            u32::from_be_bytes(sz_bytes) as usize
        };

        pos += 10;
        if frame_size == 0 {
            break;
        }
        if pos + frame_size > body.len() {
            frame_size = body.len().saturating_sub(pos);
        }
        let mut payload = &body[pos..pos + frame_size];
        pos += frame_size;

        if fid != b"USLT" && fid != b"SYLT" {
            continue;
        }

        let deunsync_buf: Vec<u8>;
        if ver_major == 4 && ((f1 & 0x02) != 0 || tag_unsync) {
            deunsync_buf = deunsynchronize(payload);
            payload = &deunsync_buf;
        }
        if ver_major == 4 && (f1 & 0x01) != 0 && payload.len() >= 4 {
            payload = &payload[4..];
        }

        match fid {
            b"SYLT" => {
                if let Some(lrc) = parse_id3_sylt_payload(payload) {
                    if looks_like_syllable_synced_lyrics_text(&lrc) {
                        if syllable_best.is_none() {
                            syllable_best = Some(lrc);
                        }
                    } else if sylt_best.is_none() {
                        sylt_best = Some(lrc);
                    }
                }
            }
            b"USLT" => {
                if let Some(txt) = parse_id3_uslt_payload(payload) {
                    if looks_like_syllable_synced_lyrics_text(&txt) {
                        if syllable_best.is_none() {
                            syllable_best = Some(txt);
                        }
                    } else if looks_like_synced_lyrics_text(&txt) {
                        if uslt_synced.is_none() {
                            uslt_synced = Some(txt);
                        }
                    } else if uslt_plain.is_none() {
                        uslt_plain = Some(txt);
                    }
                }
            }
            _ => {}
        }
    }

    syllable_best.or(sylt_best).or(uslt_synced).or(uslt_plain)
}

pub(super) fn extract_vorbis_comment_lyrics_block(block: &[u8]) -> Option<String> {
    if block.len() < 8 {
        return None;
    }
    let vendor_len = u32::from_le_bytes([block[0], block[1], block[2], block[3]]) as usize;
    let mut pos = 4usize.saturating_add(vendor_len);
    if pos + 4 > block.len() {
        return None;
    }
    let count = u32::from_le_bytes([block[pos], block[pos + 1], block[pos + 2], block[pos + 3]])
        as usize;
    pos += 4;

    let mut syllable_best: Option<String> = None;
    let mut synced_best: Option<String> = None;
    let mut lyrics_primary: Option<String> = None;
    let mut lyrics_unsynced: Option<String> = None;

    for _ in 0..count.min(2048) {
        if pos + 4 > block.len() {
            break;
        }
        let len =
            u32::from_le_bytes([block[pos], block[pos + 1], block[pos + 2], block[pos + 3]])
                as usize;
        pos += 4;
        if len > MAX_EMBEDDED_LYRICS_TAG_BYTES || pos + len > block.len() {
            break;
        }
        let kv = String::from_utf8_lossy(&block[pos..pos + len]);
        pos += len;
        if let Some((k, v)) = kv.split_once('=') {
            let key = k.trim().to_ascii_uppercase();
            if matches!(
                key.as_str(),
                "LYRICS" | "UNSYNCEDLYRICS" | "UNSYNCED LYRICS" | "SYNCEDLYRICS"
            ) {
                if let Some(cleaned) = clean_embedded_lyrics(v) {
                    if looks_like_syllable_synced_lyrics_text(&cleaned) {
                        if syllable_best.is_none() {
                            syllable_best = Some(cleaned);
                        }
                    } else if looks_like_synced_lyrics_text(&cleaned) {
                        if synced_best.is_none() {
                            synced_best = Some(cleaned);
                        }
                    } else if key == "LYRICS" || key == "SYNCEDLYRICS" {
                        if lyrics_primary.is_none() {
                            lyrics_primary = Some(cleaned);
                        }
                    } else if lyrics_unsynced.is_none() {
                        lyrics_unsynced = Some(cleaned);
                    }
                }
            }
        }
    }

    syllable_best.or(synced_best).or(lyrics_primary).or(lyrics_unsynced)
}

pub(super) fn extract_mp3_embedded_lyrics<R: Read + Seek>(reader: &mut R) -> Option<String> {
    let mut head10 = [0u8; 10];
    if reader.read_exact(&mut head10).is_err() || &head10[0..3] != b"ID3" {
        return None;
    }
    let tag_size = decode_synchsafe_u32([head10[6], head10[7], head10[8], head10[9]]) as usize;
    let to_read = 10usize
        .saturating_add(tag_size)
        .min(MAX_EMBEDDED_LYRICS_TAG_BYTES);
    let mut tag_buf = vec![0u8; to_read];
    tag_buf[..10].copy_from_slice(&head10);
    let mut filled = 10usize;
    while filled < to_read {
        match reader.read(&mut tag_buf[filled..]) {
            Ok(0) | Err(_) => break,
            Ok(n) => filled += n,
        }
    }
    tag_buf.truncate(filled);
    extract_id3v2_lyrics_bytes(&tag_buf)
}

pub(super) fn extract_flac_embedded_lyrics<R: Read + Seek>(reader: &mut R) -> Option<String> {
    let mut magic = [0u8; 4];
    if reader.read_exact(&mut magic).is_err() {
        return None;
    }

    let mut id3_fallback: Option<String> = None;
    if &magic[0..3] == b"ID3" {
        let mut rest6 = [0u8; 6];
        if reader.read_exact(&mut rest6).is_ok() {
            let tag_size = decode_synchsafe_u32([rest6[2], rest6[3], rest6[4], rest6[5]]) as usize;
            let to_read = 10usize
                .saturating_add(tag_size)
                .min(MAX_EMBEDDED_LYRICS_TAG_BYTES);
            let mut buf = vec![0u8; to_read];
            buf[0..4].copy_from_slice(&magic);
            buf[4..10].copy_from_slice(&rest6);
            let _ = reader.read_exact(&mut buf[10..]);
            id3_fallback = extract_id3v2_lyrics_bytes(&buf);
            let _ = reader.seek(SeekFrom::Start(10u64.saturating_add(tag_size as u64)));
            if reader.read_exact(&mut magic).is_err() {
                return id3_fallback;
            }
        }
    }

    if &magic != b"fLaC" {
        return id3_fallback;
    }

    for _ in 0..128 {
        let mut hdr = [0u8; 4];
        if reader.read_exact(&mut hdr).is_err() {
            break;
        }
        let is_last = (hdr[0] & 0x80) != 0;
        let block_type = hdr[0] & 0x7F;
        let block_len = ((hdr[1] as usize) << 16) | ((hdr[2] as usize) << 8) | (hdr[3] as usize);

        if block_type == 4 && block_len > 0 && block_len <= MAX_EMBEDDED_LYRICS_TAG_BYTES {
            let mut block = vec![0u8; block_len];
            if reader.read_exact(&mut block).is_ok() {
                if let Some(found) = extract_vorbis_comment_lyrics_block(&block) {
                    return Some(found);
                }
            }
        } else if reader.seek(SeekFrom::Current(block_len as i64)).is_err() {
            break;
        }

        if is_last {
            break;
        }
    }

    id3_fallback
}

pub(super) fn extract_ogg_embedded_lyrics<R: Read + Seek>(reader: &mut R, file_size: u64) -> Option<String> {
    // Reassemble logical Ogg packets across pages up to MAX_EMBEDDED_LYRICS_TAG_BYTES
    let mut cur_packet: Vec<u8> = Vec::new();
    let mut packets_seen = 0usize;
    let mut total_read = 0usize;
    let mut valid_ogg = false;

    for _ in 0..128 {
        if total_read >= MAX_EMBEDDED_LYRICS_TAG_BYTES {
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
        if total_read.saturating_add(page_payload_len) > MAX_EMBEDDED_LYRICS_TAG_BYTES {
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
            if cur_packet.len().saturating_add(seg_len) <= MAX_EMBEDDED_LYRICS_TAG_BYTES {
                cur_packet.extend_from_slice(&page_data[offset..offset + seg_len]);
            }
            offset += seg_len;
            if seg_len < 255 {
                packets_seen += 1;
                if cur_packet.starts_with(b"\x03vorbis") {
                    if let Some(found) = extract_vorbis_comment_lyrics_block(&cur_packet[7..]) {
                        return Some(found);
                    }
                } else if cur_packet.starts_with(b"OpusTags") {
                    if let Some(found) = extract_vorbis_comment_lyrics_block(&cur_packet[8..]) {
                        return Some(found);
                    }
                }
                cur_packet.clear();
                if packets_seen >= 3 {
                    return None;
                }
            }
        }
    }

    if !valid_ogg && reader.seek(SeekFrom::Start(0)).is_ok() {
        let cap = (file_size as usize).min(MAX_EMBEDDED_LYRICS_TAG_BYTES);
        let mut buf = vec![0u8; cap];
        if let Ok(n) = reader.read(&mut buf) {
            buf.truncate(n);
            if let Some(pos) = buf.windows(7).position(|w| w == b"\x03vorbis") {
                return extract_vorbis_comment_lyrics_block(&buf[pos + 7..]);
            }
            if let Some(pos) = buf.windows(8).position(|w| w == b"OpusTags") {
                return extract_vorbis_comment_lyrics_block(&buf[pos + 8..]);
            }
        }
    }

    None
}

pub(super) fn parse_mp4_ilst_lyrics(data: &[u8]) -> Option<String> {
    let mut pos = 0usize;
    while pos + 8 <= data.len() {
        let size = u32::from_be_bytes([data[pos], data[pos + 1], data[pos + 2], data[pos + 3]])
            as usize;
        let atom = &data[pos + 4..pos + 8];
        if size < 8 || pos + size > data.len() {
            break;
        }
        let body = &data[pos + 8..pos + size];
        pos += size;

        if atom != b"\xA9lyr" {
            continue;
        }

        let mut cpos = 0usize;
        while cpos + 8 <= body.len() {
            let csize = u32::from_be_bytes([
                body[cpos],
                body[cpos + 1],
                body[cpos + 2],
                body[cpos + 3],
            ]) as usize;
            let catom = &body[cpos + 4..cpos + 8];
            if csize < 8 || cpos + csize > body.len() {
                break;
            }
            if catom == b"data" && csize >= 16 {
                let type_ind = u32::from_be_bytes([
                    body[cpos + 8],
                    body[cpos + 9],
                    body[cpos + 10],
                    body[cpos + 11],
                ]);
                let payload = &body[cpos + 16..cpos + csize];
                let decoded = if type_ind == 2 {
                    let units: Vec<u16> = payload
                        .chunks_exact(2)
                        .map(|c| u16::from_be_bytes([c[0], c[1]]))
                        .collect();
                    String::from_utf16_lossy(&units)
                } else {
                    String::from_utf8_lossy(payload).into_owned()
                };
                if let Some(cleaned) = clean_embedded_lyrics(&decoded) {
                    return Some(cleaned);
                }
            }
            cpos += csize;
        }
    }
    None
}

pub(super) fn walk_mp4_boxes_for_lyrics<R: Read + Seek>(
    reader: &mut R,
    start: u64,
    end: u64,
    depth: usize,
) -> Option<String> {
    if depth > 8 || start + 8 > end {
        return None;
    }
    let mut pos = start;
    for _ in 0..512 {
        if pos + 8 > end {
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
            if pos + 16 > end {
                break;
            }
            let mut ext = [0u8; 8];
            if reader.read_exact(&mut ext).is_err() {
                break;
            }
            (16u64, u64::from_be_bytes(ext))
        } else if size32 == 0 {
            (8u64, end.saturating_sub(pos))
        } else {
            (8u64, size32)
        };
        if box_size < hdr_len || pos.saturating_add(box_size) > end {
            break;
        }
        let body_start = pos + hdr_len;
        let box_end = pos + box_size;
        pos = box_end;

        match &atom {
            b"moov" | b"udta" => {
                if let Some(found) = walk_mp4_boxes_for_lyrics(reader, body_start, box_end, depth + 1)
                {
                    return Some(found);
                }
            }
            b"meta" => {
                // Standard MP4 `meta` FullBox has 4 bytes version/flags; tolerate non-standard encoders omitting them.
                let body_len = box_end.saturating_sub(body_start);
                if body_len >= 12 {
                    let mut peek = [0u8; 12];
                    let skip4_looks_valid = reader.seek(SeekFrom::Start(body_start)).is_ok()
                        && reader.read_exact(&mut peek).is_ok()
                        && peek[8..12]
                            .iter()
                            .all(|b| b.is_ascii_alphanumeric() || *b == b' ');
                    if skip4_looks_valid {
                        if let Some(found) =
                            walk_mp4_boxes_for_lyrics(reader, body_start + 4, box_end, depth + 1)
                        {
                            return Some(found);
                        }
                    }
                }
                if let Some(found) =
                    walk_mp4_boxes_for_lyrics(reader, body_start, box_end, depth + 1)
                {
                    return Some(found);
                }
            }
            b"ilst" => {
                let ilst_len = box_end.saturating_sub(body_start) as usize;
                if ilst_len > 0 && ilst_len <= MAX_EMBEDDED_LYRICS_TAG_BYTES {
                    let mut ilst = vec![0u8; ilst_len];
                    if reader.seek(SeekFrom::Start(body_start)).is_ok()
                        && reader.read_exact(&mut ilst).is_ok()
                    {
                        if let Some(found) = parse_mp4_ilst_lyrics(&ilst) {
                            return Some(found);
                        }
                    }
                }
            }
            _ => {}
        }
    }
    None
}

pub(super) fn extract_wav_embedded_lyrics<R: Read + Seek>(reader: &mut R, file_size: u64) -> Option<String> {
    let mut riff = [0u8; 12];
    if reader.read_exact(&mut riff).is_err() || &riff[0..4] != b"RIFF" || &riff[8..12] != b"WAVE" {
        return None;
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
        let csize = u32::from_le_bytes([chdr[4], chdr[5], chdr[6], chdr[7]]) as u64;
        let data_pos = pos + 8;
        let padded = csize.saturating_add(csize & 1);
        pos = data_pos.saturating_add(padded);

        if (&cid == b"id3 " || &cid == b"ID3 ")
            && csize >= 10
            && csize <= MAX_EMBEDDED_LYRICS_TAG_BYTES as u64
        {
            let mut id3_buf = vec![0u8; csize as usize];
            if reader.read_exact(&mut id3_buf).is_ok() {
                if let Some(found) = extract_id3v2_lyrics_bytes(&id3_buf) {
                    return Some(found);
                }
            }
        }
    }
    None
}

pub(super) fn extract_aiff_embedded_lyrics<R: Read + Seek>(reader: &mut R, file_size: u64) -> Option<String> {
    let mut form = [0u8; 12];
    if reader.read_exact(&mut form).is_err()
        || &form[0..4] != b"FORM"
        || (&form[8..12] != b"AIFF" && &form[8..12] != b"AIFC")
    {
        return None;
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

        if (&cid == b"ID3 " || &cid == b"id3 ")
            && csize >= 10
            && csize <= MAX_EMBEDDED_LYRICS_TAG_BYTES as u64
        {
            let mut id3_buf = vec![0u8; csize as usize];
            if reader.read_exact(&mut id3_buf).is_ok() {
                if let Some(found) = extract_id3v2_lyrics_bytes(&id3_buf) {
                    return Some(found);
                }
            }
        }
    }
    None
}

pub(super) fn extract_embedded_lyrics_from_reader<R: Read + Seek>(
    reader: &mut R,
    ext: &str,
    file_size: u64,
) -> Option<String> {
    if file_size == 0 {
        return None;
    }
    match ext {
        "mp3" | "aac" => extract_mp3_embedded_lyrics(reader),
        "flac" => extract_flac_embedded_lyrics(reader),
        "m4a" | "mp4" | "alac" | "m4b" => walk_mp4_boxes_for_lyrics(reader, 0, file_size, 0),
        "wav" => extract_wav_embedded_lyrics(reader, file_size),
        "aif" | "aiff" => extract_aiff_embedded_lyrics(reader, file_size),
        "ogg" | "oga" | "opus" => extract_ogg_embedded_lyrics(reader, file_size),
        _ => {
            let mut magic = [0u8; 12];
            let n = reader.read(&mut magic).unwrap_or(0);
            let _ = reader.seek(SeekFrom::Start(0));
            if n >= 4 && &magic[..4] == b"fLaC" {
                extract_flac_embedded_lyrics(reader)
            } else if n >= 12 && &magic[..4] == b"RIFF" && &magic[8..12] == b"WAVE" {
                extract_wav_embedded_lyrics(reader, file_size)
            } else if n >= 12
                && &magic[..4] == b"FORM"
                && (&magic[8..12] == b"AIFF" || &magic[8..12] == b"AIFC")
            {
                extract_aiff_embedded_lyrics(reader, file_size)
            } else if n >= 8 && &magic[4..8] == b"ftyp" {
                walk_mp4_boxes_for_lyrics(reader, 0, file_size, 0)
            } else if n >= 3 && &magic[..3] == b"ID3" {
                extract_mp3_embedded_lyrics(reader)
            } else if n >= 4 && &magic[..4] == b"OggS" {
                extract_ogg_embedded_lyrics(reader, file_size)
            } else {
                None
            }
        }
    }
}

/// Pure-Rust embedded audio lyrics extractor supporting:
/// - ID3v2 `USLT` (UTF-8 / UTF-16 BOM / UTF-16BE / Latin-1) and `SYLT` (converted to `[mm:ss.xx]` LRC) in MP3/WAV/AIFF/FLAC,
/// - FLAC & Ogg Vorbis Comment `LYRICS` / `UNSYNCEDLYRICS`,
/// - MP4 / M4A / ALAC `©lyr` atom inside `moov/udta/meta/ilst`.
/// Strictly bounded to `2 MiB` tag reads so corrupted files can never OOM.
pub fn extract_embedded_lyrics(path: &Path) -> Option<String> {
    let file_size = fs::metadata(path).ok()?.len();
    if file_size == 0 {
        return None;
    }
    let mut file = fs::File::open(path).ok()?;
    let ext = path_ext_lower(path);
    extract_embedded_lyrics_from_reader(&mut file, &ext, file_size)
}

#[derive(Clone, Debug)]
pub(super) struct DirImageCandidate {
    pub(super) rank: usize,
    pub(super) file_name: String,
    pub(super) path: PathBuf,
    pub(super) file_size: u64,
}

/// Per-directory image inventory built ONCE per directory from a single `read_dir` pass
/// (or directly from the scanner's own `read_dir` entries with ZERO extra `stat()` syscalls!).
#[derive(Clone, Debug, Default)]
pub(super) struct DirImageInventory {
    /// Lowercased stem -> candidate images sorted by `SIDECAR_ARTWORK_EXTS` priority (`jpg < jpeg < png < webp`).
    pub(super) by_stem: HashMap<String, Vec<DirImageCandidate>>,
    /// Folder-cover candidates matching `SIDECAR_ARTWORK_NAMES`, sorted by priority.
    pub(super) folder_covers: Vec<DirImageCandidate>,
    /// All valid image files in this directory (for single-image album folder fallback, e.g. `专辑名.jpg`).
    pub(super) all_images: Vec<DirImageCandidate>,
    /// Lowercased stems of audio files in this directory so per-track stem sidecars (e.g.
    /// `03 - Track Three.webp` next to `03 - Track Three.mp3`) are never mistaken for folder covers.
    pub(super) audio_stems: HashSet<String>,
    /// Lazily resolved folder cover (`Some(Some(url))` / `Some(None)` once checked).
    pub(super) resolved_folder_cover: Option<Option<String>>,
    /// Lazily resolved single-image fallback cover.
    pub(super) resolved_single_image: Option<Option<String>>,
    /// Lazily resolved stem covers keyed by lowercased stem.
    pub(super) resolved_stem_covers: HashMap<String, Option<String>>,
}

impl DirImageInventory {
    #[inline]
    pub(super) fn image_ext_rank(ext_lower: &str) -> Option<usize> {
        SIDECAR_ARTWORK_EXTS.iter().position(|&e| e == ext_lower)
    }

    #[inline]
    pub(super) fn folder_cover_rank(file_name_lower: &str) -> Option<usize> {
        SIDECAR_ARTWORK_NAMES
            .iter()
            .position(|&name| name == file_name_lower)
    }

    pub(super) fn ingest_file(&mut self, path: &Path, file_size: u64) {
        let ext_lower = path_ext_lower(path);
        if is_audio_extension(&ext_lower) {
            if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                let stem_lower = stem.to_ascii_lowercase();
                if !stem_lower.is_empty() {
                    self.audio_stems.insert(stem_lower);
                }
            }
            return;
        }
        if !(16..=MAX_EMBEDDED_ART_BYTES as u64).contains(&file_size) {
            return;
        }
        let Some(ext_rank) = Self::image_ext_rank(&ext_lower) else {
            return;
        };
        let Some(file_name) = path.file_name().and_then(|s| s.to_str()) else {
            return;
        };
        let file_name_lower = file_name.to_ascii_lowercase();
        if let Some(folder_rank) = Self::folder_cover_rank(&file_name_lower) {
            self.folder_covers.push(DirImageCandidate {
                rank: folder_rank,
                file_name: file_name_lower.clone(),
                path: path.to_path_buf(),
                file_size,
            });
        }
        if self.all_images.len() < 4 {
            self.all_images.push(DirImageCandidate {
                rank: ext_rank,
                file_name: file_name_lower.clone(),
                path: path.to_path_buf(),
                file_size,
            });
        }
        if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
            let stem_lower = stem.to_ascii_lowercase();
            if !stem_lower.is_empty() {
                self.by_stem
                    .entry(stem_lower)
                    .or_default()
                    .push(DirImageCandidate {
                        rank: ext_rank,
                        file_name: file_name_lower,
                        path: path.to_path_buf(),
                        file_size,
                    });
            }
        }
    }

    pub(super) fn finalize(&mut self) {
        self.folder_covers.sort_by_key(|c| c.rank);
        for list in self.by_stem.values_mut() {
            if list.len() > 1 {
                list.sort_by_key(|c| c.rank);
            }
        }
    }

    pub(super) fn from_dir_entries(entries: &[(PathBuf, fs::Metadata)]) -> Self {
        let mut inv = Self::default();
        for (path, meta) in entries {
            if meta.is_file() {
                inv.ingest_file(path, meta.len());
            }
        }
        inv.finalize();
        inv
    }

    pub(super) fn from_folder_read_dir(folder: &Path) -> Self {
        let mut inv = Self::default();
        let Ok(rd) = fs::read_dir(folder) else {
            return inv;
        };
        for entry in rd.flatten() {
            let path = entry.path();
            // Quick extension filter before inspecting metadata so non-image/non-audio files do zero extra work
            let ext_lower = path_ext_lower(&path);
            if is_audio_extension(&ext_lower) {
                if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                    let stem_lower = stem.to_ascii_lowercase();
                    if !stem_lower.is_empty() {
                        inv.audio_stems.insert(stem_lower);
                    }
                }
                continue;
            }
            if Self::image_ext_rank(&ext_lower).is_none() {
                continue;
            }
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if meta.is_file() {
                inv.ingest_file(&path, meta.len());
            }
        }
        inv.finalize();
        inv
    }

    pub(super) fn resolve_stem_cover(&mut self, parent_key: &str, stem_lower: &str) -> Option<String> {
        if !self.by_stem.contains_key(stem_lower) {
            return None;
        }
        if let Some(cached) = self.resolved_stem_covers.get(stem_lower) {
            return cached.clone();
        }
        let mut found = None;
        if let Some(candidates) = self.by_stem.get(stem_lower) {
            for cand in candidates {
                if let Ok(bytes) = fs::read(&cand.path) {
                    if looks_like_image_bytes(&bytes) {
                        let art_key = format!(
                            "stem-{}",
                            &md5_hex(
                                format!("{parent_key}|{}|{}", cand.file_name, cand.file_size)
                                    .as_bytes()
                            )[..20]
                        );
                        if let Some(url) = cache_local_artwork_bytes(&art_key, &bytes) {
                            found = Some(url);
                            break;
                        }
                    }
                }
            }
        }
        self.resolved_stem_covers
            .insert(stem_lower.to_string(), found.clone());
        found
    }

    pub(super) fn resolve_folder_cover(&mut self, parent_key: &str) -> Option<String> {
        if let Some(ref cached) = self.resolved_folder_cover {
            return cached.clone();
        }
        let mut found = None;
        for cand in &self.folder_covers {
            if let Ok(bytes) = fs::read(&cand.path) {
                if looks_like_image_bytes(&bytes) {
                    let art_key = format!(
                        "dir-{}",
                        &md5_hex(
                            format!("{parent_key}|{}|{}", cand.file_name, cand.file_size)
                                .as_bytes()
                        )[..20]
                    );
                    if let Some(url) = cache_local_artwork_bytes(&art_key, &bytes) {
                        found = Some(url);
                        break;
                    }
                }
            }
        }
        self.resolved_folder_cover = Some(found.clone());
        found
    }

    pub(super) fn resolve_single_image_fallback(&mut self, parent_key: &str) -> Option<String> {
        if let Some(ref cached) = self.resolved_single_image {
            return cached.clone();
        }
        let mut found = None;
        // Only apply when the folder contains literally ONE image file (e.g. `叶惠美.jpg` / `00.png`)
        // AND that image is NOT an individual track's stem sidecar (matching an audio file's stem),
        // so single-track sidecars never hijack sibling album cover inheritance!
        if self.all_images.len() == 1 {
            let cand = &self.all_images[0];
            let cand_stem = cand
                .path
                .file_stem()
                .and_then(|s| s.to_str())
                .map(|s| s.to_ascii_lowercase())
                .unwrap_or_default();
            if !cand_stem.is_empty() && self.audio_stems.contains(&cand_stem) {
                self.resolved_single_image = Some(None);
                return None;
            }
            if let Ok(bytes) = fs::read(&cand.path) {
                if looks_like_image_bytes(&bytes) {
                    let art_key = format!(
                        "dir-{}",
                        &md5_hex(
                            format!("{parent_key}|{}|{}", cand.file_name, cand.file_size)
                                .as_bytes()
                        )[..20]
                    );
                    if let Some(url) = cache_local_artwork_bytes(&art_key, &bytes) {
                        found = Some(url);
                    }
                }
            }
        }
        self.resolved_single_image = Some(found.clone());
        found
    }
}

pub(super) fn get_or_load_dir_inventory<'a>(
    folder: &Path,
    dir_cache: &'a mut HashMap<String, DirImageInventory>,
) -> (String, &'a mut DirImageInventory) {
    let key = canonical_path_key(folder);
    let inv = dir_cache
        .entry(key.clone())
        .or_insert_with(|| DirImageInventory::from_folder_read_dir(folder));
    (key, inv)
}

pub(super) fn is_disc_subfolder_name(name: &str) -> bool {
    let compact: String = name
        .trim()
        .to_ascii_lowercase()
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '_' && *c != '-')
        .collect();
    for prefix in ["cd", "disc", "disk"] {
        if let Some(rest) = compact.strip_prefix(prefix) {
            if !rest.is_empty() && rest.len() <= 2 && rest.bytes().all(|b| b.is_ascii_digit()) {
                return true;
            }
        }
    }
    false
}

/// Resolves local artwork in strict priority order using O(1) per-directory cached image
/// inventories (ZERO per-track `stat()` probes during cold library scan):
/// 1. Embedded audio tag artwork (`APIC`/`PIC`/`PICTURE`/`METADATA_BLOCK_PICTURE`/`covr`)
/// 2. Track-stem sidecar image (`<song_stem>.jpg/.jpeg/.png/.webp`)
/// 3. Folder sidecar cover (`cover/folder/front/album/artwork/albumart.*`), plus 1-level parent
///    folder sidecar for multi-disc subfolders (`CD1`, `Disc 2`, etc.)
pub(super) fn find_local_artwork_for_path(
    audio_path: &Path,
    embedded: Option<&[u8]>,
    dir_cache: &mut HashMap<String, DirImageInventory>,
) -> Option<String> {
    if let Some(img_bytes) = embedded {
        let art_key = format!("emb-{}", &md5_hex(img_bytes)[..20]);
        if let Some(url) = cache_local_artwork_bytes(&art_key, img_bytes) {
            return Some(url);
        }
    }
    let parent_dir = audio_path.parent()?;
    let stem_lower = audio_path
        .file_stem()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .filter(|s| !s.trim().is_empty());

    let parent_name = parent_dir
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or_default();

    {
        let (parent_key, inv) = get_or_load_dir_inventory(parent_dir, dir_cache);
        if let Some(ref sl) = stem_lower {
            if let Some(stem_url) = inv.resolve_stem_cover(&parent_key, sl) {
                return Some(stem_url);
            }
        }
        if let Some(dir_url) = inv.resolve_folder_cover(&parent_key) {
            return Some(dir_url);
        }
        if !is_generic_album_name(parent_name) {
            if let Some(single_url) = inv.resolve_single_image_fallback(&parent_key) {
                return Some(single_url);
            }
        }
    }

    if is_disc_subfolder_name(parent_name) {
        if let Some(grand_parent) = parent_dir.parent() {
            let gp_name = grand_parent
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or_default();
            let (gp_key, gp_inv) = get_or_load_dir_inventory(grand_parent, dir_cache);
            if let Some(dir_url) = gp_inv.resolve_folder_cover(&gp_key) {
                return Some(dir_url);
            }
            if !is_generic_album_name(gp_name) {
                return gp_inv.resolve_single_image_fallback(&gp_key);
            }
        }
    }
    None
}

pub(super) fn build_local_track_record(
    path: &Path,
    prefetched_meta: Option<&fs::Metadata>,
    source_id: &str,
    source_kind: LocalSourceKind,
    disk_index: Option<&mut DiskIndexFile>,
    dir_cache: &mut HashMap<String, DirImageInventory>,
    index_dirty: &mut bool,
    mut local_art_keys: Option<&mut HashSet<String>>,
) -> Option<TrackRecord> {
    let owned_meta;
    let meta_fs = match prefetched_meta {
        Some(m) => m,
        None => {
            owned_meta = fs::metadata(path).ok()?;
            &owned_meta
        }
    };
    if !meta_fs.is_file() {
        return None;
    }
    let ext = path_ext_lower(path);
    if !is_audio_extension(&ext) {
        return None;
    }

    let file_size = meta_fs.len();
    let mtime_secs = mtime_secs_from_meta(meta_fs);
    let canon_key = canonical_path_key(path);
    let track_id = make_local_track_id(path);
    let parent_dir = path.parent().unwrap_or_else(|| Path::new(""));
    let folder_name = parent_dir
        .file_name()
        .and_then(|s| s.to_str())
        .filter(|s| !s.trim().is_empty())
        .map(|s| s.to_string())
        .unwrap_or_else(|| parent_dir.to_string_lossy().to_string());
    let folder_id = format!("fld-{}", &md5_hex(canonical_path_key(parent_dir).as_bytes())[..16]);

    // Try incremental disk cache first (self-healing if cached `local-art://` file was pruned!).
    // Scans pass a once-per-scan `local_art_cache` key snapshot so liveness is an O(1) RAM lookup
    // instead of one `fs::metadata` syscall per track.
    let keys_snapshot = local_art_keys.as_deref();
    let cached_hit = disk_index
        .as_deref()
        .and_then(|idx| idx.entries.get(&canon_key))
        .filter(|e| {
            e.file_size == file_size
                && e.mtime_secs == mtime_secs
                && e.artwork_url
                    .as_deref()
                    .is_none_or(|u| local_art_url_is_live(u, keys_snapshot))
        })
        .cloned();

    let entry = if let Some(mut hit) = cached_hit {
        if hit.artwork_url.is_none() {
            hit.artwork_url = find_local_artwork_for_path(path, None, dir_cache);
        }
        hit
    } else {
        let parsed = parse_audio_file_metadata(path, &ext, file_size);
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("未知曲目");
        let (fn_track_no, fn_artist, fn_title) = parse_filename_fallback(stem);

        let title = parsed.title.unwrap_or(fn_title);
        let artist = parsed
            .artist
            .or(fn_artist)
            .unwrap_or_else(|| "未知艺人".to_string());
        let album_from_tag = parsed.album.is_some();
        let album = parsed.album.unwrap_or_else(|| {
            if folder_name.is_empty() || folder_name.ends_with(':') {
                "未知专辑".to_string()
            } else {
                folder_name.clone()
            }
        });
        let track_number = parsed.track_number.or(fn_track_no);
        let codec = if parsed.codec.is_empty() {
            codec_from_ext(&ext)
        } else {
            parsed.codec
        };

        let artwork_url = find_local_artwork_for_path(
            path,
            parsed.embedded_artwork.as_deref(),
            dir_cache,
        );

        let new_entry = DiskIndexEntry {
            file_size,
            mtime_secs,
            title,
            artist,
            album,
            track_number,
            year: parsed.year,
            duration_sec: parsed.duration_sec,
            sample_rate: parsed.sample_rate,
            bit_depth: parsed.bit_depth,
            bitrate_kbps: parsed.bitrate_kbps,
            codec,
            audio_traits: parsed.audio_traits,
            artwork_url,
            album_from_tag,
        };
        if let Some(idx) = disk_index {
            idx.entries.insert(canon_key, new_entry.clone());
            *index_dirty = true;
        }
        new_entry
    };

    // Keep the scan's key snapshot current so sibling tracks sharing a freshly re-extracted cover
    // hit the O(1) fast path instead of re-parsing their audio files too.
    if let Some(keys) = local_art_keys.as_deref_mut() {
        if let Some(k) = entry
            .artwork_url
            .as_deref()
            .and_then(crate::am_api::local_artwork_url_cache_key)
        {
            keys.insert(k);
        }
    }

    register_local_path_and_lyrics(&track_id, path);

    let effective_artwork = entry.artwork_url.or_else(|| {
        lookup_cached_online_cover_ex(
            &entry.title,
            &entry.artist,
            &entry.album,
            entry.album_from_tag,
        )
    });

    let track = AgentTrackInput {
        id: track_id,
        catalog_id: None,
        kind: Some("local-song".to_string()),
        name: entry.title,
        artist_name: entry.artist,
        album_name: entry.album,
        duration_sec: entry.duration_sec,
        artwork_url: effective_artwork,
        audio_traits: entry.audio_traits,
    };

    let rec = TrackRecord {
        track,
        source_id: source_id.to_string(),
        source_kind,
        file_ext: ext,
        codec: entry.codec,
        bitrate_kbps: entry.bitrate_kbps,
        sample_rate: entry.sample_rate,
        bit_depth: entry.bit_depth,
        track_number: entry.track_number,
        file_size_bytes: if entry.file_size > 0 {
            entry.file_size
        } else {
            file_size
        },
        mtime_secs,
        folder_id,
        folder_name: if folder_name.is_empty() {
            "根目录".to_string()
        } else {
            folder_name
        },
        folder_kind: "local-folder".to_string(),
        album_from_tag: entry.album_from_tag,
        local_path: Some(path.to_path_buf()),
        webdav_url: None,
    };
    store_track_record(&rec);
    Some(rec)
}

pub fn tracks_from_local_file_paths(paths: &[PathBuf]) -> Vec<AgentTrackInput> {
    let mut dir_cache: HashMap<String, DirImageInventory> = HashMap::new();
    let mut dummy_dirty = false;
    let mut records = Vec::with_capacity(paths.len());
    for p in paths {
        if let Some(rec) = build_local_track_record(
            p,
            None,
            "direct-files",
            LocalSourceKind::LocalFolder,
            None,
            &mut dir_cache,
            &mut dummy_dirty,
            None,
        ) {
            records.push(rec);
        }
    }
    inherit_album_sibling_artwork(&mut records);
    records.into_iter().map(|r| r.track).collect()
}

pub(super) fn should_skip_dir_name(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    low.starts_with('.')
        || low == "$recycle.bin"
        || low == "system volume information"
        || low == "@eadir"
        || low == "#recycle"
        || low == "#snapshot"
        || low == "node_modules"
}

pub(super) fn parse_m3u_playlist(
    m3u_path: &Path,
    source_id: &str,
    source_kind: LocalSourceKind,
    track_lookup: &HashMap<String, AgentTrackInput>,
    extra_records: &mut Vec<TrackRecord>,
) -> Option<PlaylistRecord> {
    let text = fs::read_to_string(m3u_path).ok()?;
    let base_dir = m3u_path.parent().unwrap_or_else(|| Path::new(""));
    let mut tracks = Vec::new();
    let mut dir_cache: HashMap<String, DirImageInventory> = HashMap::new();
    let mut dummy_dirty = false;

    for raw_line in text.lines() {
        let line = raw_line.trim().trim_start_matches('\u{FEFF}');
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let candidate = {
            let p = PathBuf::from(line);
            if p.is_absolute() {
                p
            } else {
                base_dir.join(line)
            }
        };
        let key = canonical_path_key(&candidate);
        if let Some(tr) = track_lookup.get(&key) {
            tracks.push(tr.clone());
        } else if let Ok(meta) = fs::metadata(&candidate) {
            if meta.is_file() {
                if let Some(rec) = build_local_track_record(
                    &candidate,
                    Some(&meta),
                    source_id,
                    source_kind,
                    None,
                    &mut dir_cache,
                    &mut dummy_dirty,
                    None,
                ) {
                    tracks.push(rec.track.clone());
                    extra_records.push(rec);
                }
            }
        }
    }

    if tracks.is_empty() {
        return None;
    }

    let title = m3u_path
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("本地歌单")
        .to_string();
    let id = format!("pl-{}", &md5_hex(canonical_path_key(m3u_path).as_bytes())[..16]);
    let artwork_url = tracks.iter().find_map(|t| t.artwork_url.clone());
    let card = LocalCard {
        id,
        kind: "local-playlist".to_string(),
        title,
        subtitle: format!("{} 首曲目 · M3U 歌单", tracks.len()),
        description: m3u_path.to_string_lossy().to_string(),
        artwork_url,
        badge: Some("歌单".to_string()),
        track_input: tracks.first().cloned(),
    };
    Some(PlaylistRecord {
        card,
        source_id: source_id.to_string(),
        tracks,
    })
}

pub(super) fn canonical_key_is_under_root(canon_key: &str, root_key: &str) -> bool {
    if canon_key == root_key {
        return true;
    }
    if root_key.ends_with('\\') {
        canon_key.starts_with(root_key)
    } else {
        canon_key.len() > root_key.len()
            && canon_key.starts_with(root_key)
            && canon_key.as_bytes()[root_key.len()] == b'\\'
    }
}

pub(super) fn scan_local_and_smb_sources_with_index(
    sources: Vec<LocalNasSource>,
    index_path: Option<PathBuf>,
) -> (Vec<TrackRecord>, Vec<PlaylistRecord>, Vec<String>, Vec<TrackRecord>) {
    let mut disk_index = index_path
        .as_deref()
        .map(load_disk_index_from_path)
        .unwrap_or(DiskIndexFile {
            version: DISK_INDEX_VERSION,
            entries: HashMap::new(),
        });
    let mut index_dirty = false;
    let mut dir_cache: HashMap<String, DirImageInventory> = HashMap::new();
    let mut records: Vec<TrackRecord> = Vec::new();
    let mut m3u_files: Vec<(PathBuf, String, LocalSourceKind)> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();
    let mut seen_files: HashSet<String> = HashSet::new();
    let mut unreachable_root_keys: Vec<String> = Vec::new();
    // ONE `read_dir` pass over `local_art_cache/` per scan (instead of one `stat` per track).
    let mut local_art_keys = crate::am_api::snapshot_local_artwork_cache_keys();
    // `local-art://` keys referenced by the index BEFORE this scan: the only candidates for orphan
    // pruning, so covers produced outside library scans (direct opens, imports) are never deleted.
    let pre_scan_art_keys: HashSet<String> = disk_index
        .entries
        .values()
        .filter_map(|e| e.artwork_url.as_deref())
        .filter_map(crate::am_api::local_artwork_url_cache_key)
        .collect();
    // Cleared on truncated / partially unreadable scans so orphan pruning never runs on them.
    let mut scan_complete = true;

    for src in sources {
        let root = normalize_local_or_smb_path(&src.path_or_url);
        let Ok(root_meta) = fs::metadata(&root) else {
            warnings.push(format!("{} 无法访问", source_display_name(&src)));
            unreachable_root_keys.push(canonical_path_key(&root));
            continue;
        };
        if root_meta.is_file() {
            let key = canonical_path_key(&root);
            if seen_files.insert(key) {
                if let Some(rec) = build_local_track_record(
                    &root,
                    Some(&root_meta),
                    &src.id,
                    src.kind,
                    Some(&mut disk_index),
                    &mut dir_cache,
                    &mut index_dirty,
                    Some(&mut local_art_keys),
                ) {
                    records.push(rec);
                }
            }
            continue;
        }

        let max_depth = if src.recursive { MAX_LOCAL_SCAN_DEPTH } else { 0 };
        let mut stack: Vec<(PathBuf, usize)> = vec![(root, 0)];
        let mut count_for_src = 0usize;

        while let Some((dir, depth)) = stack.pop() {
            let Ok(rd) = fs::read_dir(&dir) else {
                scan_complete = false;
                continue;
            };
            // Collect entries & reuse Windows FindNextFileW metadata with ZERO extra per-file stat() calls
            let mut entries: Vec<(PathBuf, fs::Metadata)> = Vec::new();
            for dirent in rd.flatten() {
                let path = dirent.path();
                let meta_res = match dirent.file_type() {
                    Ok(ft) if ft.is_symlink() => fs::metadata(&path),
                    _ => dirent.metadata().or_else(|_| fs::metadata(&path)),
                };
                if let Ok(meta) = meta_res {
                    entries.push((path, meta));
                }
            }
            entries.sort_by(|a, b| a.0.cmp(&b.0));

            // Pre-populate per-directory image inventory ONCE from this read_dir pass -> ZERO sidecar stat() probes!
            let dir_key = canonical_path_key(&dir);
            dir_cache
                .entry(dir_key)
                .or_insert_with(|| DirImageInventory::from_dir_entries(&entries));

            for (entry_path, meta) in entries {
                if count_for_src >= MAX_LOCAL_FILES_PER_SOURCE {
                    scan_complete = false;
                    break;
                }
                if meta.is_dir() {
                    if depth < max_depth {
                        let skip = entry_path
                            .file_name()
                            .and_then(|s| s.to_str())
                            .is_some_and(should_skip_dir_name);
                        if !skip {
                            stack.push((entry_path, depth + 1));
                        }
                    }
                    continue;
                }
                if !meta.is_file() {
                    continue;
                }

                let ext = path_ext_lower(&entry_path);
                if ext == "m3u" || ext == "m3u8" {
                    m3u_files.push((entry_path, src.id.clone(), src.kind));
                    continue;
                }
                if !is_audio_extension(&ext) {
                    continue;
                }
                let key = canonical_path_key(&entry_path);
                if !seen_files.insert(key) {
                    continue;
                }
                if let Some(rec) = build_local_track_record(
                    &entry_path,
                    Some(&meta),
                    &src.id,
                    src.kind,
                    Some(&mut disk_index),
                    &mut dir_cache,
                    &mut index_dirty,
                    Some(&mut local_art_keys),
                ) {
                    records.push(rec);
                    count_for_src += 1;
                }
            }
        }
    }

    let mut path_to_track: HashMap<String, AgentTrackInput> = HashMap::with_capacity(records.len());
    for rec in &records {
        if let Some(ref p) = rec.local_path {
            path_to_track.insert(canonical_path_key(p), rec.track.clone());
        }
    }

    let mut playlists = Vec::new();
    let mut m3u_extra_records = Vec::new();
    for (m3u_path, sid, skind) in m3u_files {
        if let Some(pl) = parse_m3u_playlist(
            &m3u_path,
            &sid,
            skind,
            &path_to_track,
            &mut m3u_extra_records,
        ) {
            playlists.push(pl);
        }
    }
    for extra in &m3u_extra_records {
        if let Some(ref p) = extra.local_path {
            seen_files.insert(canonical_path_key(p));
        }
    }

    // Prune deleted / renamed / removed-source entries from persisted DiskIndexFile (`local_library.json`)
    let before_entries = disk_index.entries.len();
    disk_index.entries.retain(|canon_key, _| {
        seen_files.contains(canon_key)
            || unreachable_root_keys
                .iter()
                .any(|rk| canonical_key_is_under_root(canon_key, rk))
    });
    if disk_index.entries.len() != before_entries {
        index_dirty = true;
    }

    if index_dirty {
        if let Some(ref idx_path) = index_path {
            let _ = save_disk_index_to_path(idx_path, &disk_index);
        }
    }

    if scan_complete {
        prune_retired_scan_artwork(&pre_scan_art_keys, &disk_index, &records, &m3u_extra_records);
    }

    (records, playlists, warnings, m3u_extra_records)
}

/// `local-art://` liveness check: O(1) lookup in a per-scan key snapshot when available, otherwise
/// a single `fs::metadata` probe. Non-`local-art://` URLs are always considered live.
pub(super) fn local_art_url_is_live(url: &str, keys: Option<&HashSet<String>>) -> bool {
    match keys {
        Some(set) => crate::am_api::local_artwork_url_cache_key(url).is_none_or(|k| set.contains(&k)),
        None => local_artwork_cache_exists(url),
    }
}

/// After a COMPLETE scan, deletes `local_art_cache/` files for keys the index referenced before the
/// scan but nothing references anymore (deleted / retagged / removed-source tracks). Keys still used
/// by retained index entries (incl. unreachable roots), this scan's records, M3U extras, or
/// direct-file tracks are kept.
pub(super) fn prune_retired_scan_artwork(
    pre_scan_art_keys: &HashSet<String>,
    disk_index: &DiskIndexFile,
    records: &[TrackRecord],
    m3u_extra_records: &[TrackRecord],
) -> usize {
    if pre_scan_art_keys.is_empty() {
        return 0;
    }
    let key_of = crate::am_api::local_artwork_url_cache_key;
    let mut live: HashSet<String> = disk_index
        .entries
        .values()
        .filter_map(|e| e.artwork_url.as_deref())
        .filter_map(key_of)
        .collect();
    for rec in records.iter().chain(m3u_extra_records.iter()) {
        if let Some(k) = rec.track.artwork_url.as_deref().and_then(key_of) {
            live.insert(k);
        }
    }
    if let Ok(guard) = TRACK_RECORDS_BY_ID.read() {
        for rec in guard.values() {
            if rec.source_id == "direct-files" {
                if let Some(k) = rec.track.artwork_url.as_deref().and_then(key_of) {
                    live.insert(k);
                }
            }
        }
    }
    let retired: HashSet<String> = pre_scan_art_keys.difference(&live).cloned().collect();
    if retired.is_empty() {
        return 0;
    }
    crate::am_api::prune_retired_local_artwork_keys(&retired, &live)
}

pub(super) fn scan_local_and_smb_sources_blocking(
    sources: Vec<LocalNasSource>,
) -> (Vec<TrackRecord>, Vec<PlaylistRecord>, Vec<String>, Vec<TrackRecord>) {
    scan_local_and_smb_sources_with_index(sources, local_disk_index_path())
}

pub(super) fn prune_stale_runtime_caches(
    active_records: &[TrackRecord],
    m3u_extra_records: &[TrackRecord],
    active_source_ids: &HashSet<String>,
) {
    let mut active_ids: HashSet<String> =
        HashSet::with_capacity(active_records.len() + m3u_extra_records.len());
    let mut valid_local_paths: HashMap<String, PathBuf> = HashMap::new();

    for rec in active_records.iter().chain(m3u_extra_records.iter()) {
        active_ids.insert(rec.track.id.clone());
        if let Some(ref p) = rec.local_path {
            valid_local_paths.insert(rec.track.id.clone(), p.clone());
        }
    }

    if let Ok(mut guard) = TRACK_RECORDS_BY_ID.write() {
        for rec in active_records.iter().chain(m3u_extra_records.iter()) {
            guard.insert(rec.track.id.clone(), rec.clone());
        }
        guard.retain(|id, rec| {
            if active_ids.contains(id) {
                return true;
            }
            if rec.source_kind == LocalSourceKind::Subsonic
                && active_source_ids.contains(&rec.source_id)
            {
                return true;
            }
            if rec.source_id == "direct-files"
                && rec.local_path.as_ref().is_some_and(|p| p.exists())
            {
                if let Some(ref p) = rec.local_path {
                    valid_local_paths.insert(id.clone(), p.clone());
                }
                return true;
            }
            false
        });
    }

    if let Ok(mut guard) = LOCAL_TRACK_PATHS.write() {
        *guard = valid_local_paths.clone();
    }
    sync_local_track_paths(&valid_local_paths);
}


#[cfg(test)]
mod local_art_scan_tests {
    use super::*;

    fn tiny_wav() -> Vec<u8> {
        let data = vec![0u8; 1764];
        let mut wav = Vec::new();
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&2u16.to_le_bytes());
        wav.extend_from_slice(&44_100u32.to_le_bytes());
        wav.extend_from_slice(&(44_100u32 * 4).to_le_bytes());
        wav.extend_from_slice(&4u16.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&(data.len() as u32).to_le_bytes());
        wav.extend_from_slice(&data);
        wav
    }

    #[test]
    fn test_scan_uses_local_art_key_snapshot_self_heals_and_prunes_retired_covers() {
        let tmp_dir = std::env::temp_dir().join(format!(
            "amlight_local_art_scan_test_{}_{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(7)
        ));
        let lib_dir = tmp_dir.join("library");
        let album_dir = lib_dir.join("Sunset Album");
        let other_dir = lib_dir.join("Other Album");
        let art_dir = tmp_dir.join("local_art_cache");
        let legacy_dir = tmp_dir.join("legacy_art_cache");
        fs::create_dir_all(&album_dir).expect("album dir");
        fs::create_dir_all(&other_dir).expect("other dir");
        fs::create_dir_all(&art_dir).expect("art dir");
        fs::create_dir_all(&legacy_dir).expect("legacy dir");
        crate::am_api::set_test_local_art_dirs(Some(art_dir.clone()), Some(legacy_dir.clone()));

        let mut png = vec![
            0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 13, b'I', b'H', b'D', b'R',
        ];
        png.extend_from_slice(b"SCAN_SNAPSHOT_COVER_PNG");
        fs::write(album_dir.join("cover.png"), &png).expect("cover.png");
        let t1 = album_dir.join("01 - Dawn.wav");
        let t2 = album_dir.join("02 - Dusk.wav");
        let t3 = other_dir.join("01 - Lonely.wav");
        for p in [&t1, &t2, &t3] {
            fs::write(p, tiny_wav()).expect("write wav");
        }
        let idx_path = tmp_dir.join("local_library.json");
        let src = LocalNasSource {
            id: make_source_id(LocalSourceKind::LocalFolder, &lib_dir.to_string_lossy()),
            name: "ArtSnapshot".to_string(),
            kind: LocalSourceKind::LocalFolder,
            path_or_url: lib_dir.to_string_lossy().to_string(),
            username: String::new(),
            password: String::new(),
            enabled: true,
            recursive: true,
        };
        let art_of = |recs: &[TrackRecord], p: &Path| {
            recs.iter()
                .find(|r| r.local_path.as_deref() == Some(p))
                .and_then(|r| r.track.artwork_url.clone())
        };

        // 1. Cold scan writes the folder cover ONCE into isolated `local_art_cache/`
        let (recs1, _, _, _) =
            scan_local_and_smb_sources_with_index(vec![src.clone()], Some(idx_path.clone()));
        assert_eq!(recs1.len(), 3);
        let url = art_of(&recs1, &t1).expect("t1 art");
        assert!(url.starts_with("local-art://dir-"));
        assert_eq!(art_of(&recs1, &t2).as_deref(), Some(url.as_str()));
        let key = crate::am_api::local_artwork_url_cache_key(&url).expect("key");
        let art_file = art_dir.join(format!("{key}.img"));
        assert!(art_file.is_file());
        assert!(!legacy_dir.join(format!("{key}.img")).exists());
        assert!(crate::am_api::snapshot_local_artwork_cache_keys().contains(&key));

        // 2. Snapshot-based liveness: a missing cache file self-heals on the next scan
        let mut keys = crate::am_api::snapshot_local_artwork_cache_keys();
        assert!(local_art_url_is_live(&url, Some(&keys)));
        assert!(local_art_url_is_live("https://example.com/x.jpg", Some(&keys)));
        keys.remove(&key);
        assert!(!local_art_url_is_live(&url, Some(&keys)));
        fs::remove_file(&art_file).expect("remove cached art");
        assert!(!local_art_url_is_live(&url, None));
        let (recs2, _, _, _) =
            scan_local_and_smb_sources_with_index(vec![src.clone()], Some(idx_path.clone()));
        assert_eq!(art_of(&recs2, &t2).as_deref(), Some(url.as_str()));
        assert!(art_file.is_file(), "pruned local art must be re-extracted");

        // 3. Removing every track that referenced the cover retires (prunes) its cache file,
        //    while covers produced outside scans are never touched
        let foreign = crate::am_api::cache_local_artwork_bytes("emb-foreignforeignforeign", &png)
            .expect("foreign art");
        fs::remove_file(&t1).expect("rm t1");
        fs::remove_file(&t2).expect("rm t2");
        let (recs3, _, _, _) =
            scan_local_and_smb_sources_with_index(vec![src.clone()], Some(idx_path.clone()));
        assert_eq!(recs3.len(), 1);
        assert!(!art_file.exists(), "retired cover must be pruned after a complete scan");
        assert!(crate::am_api::local_artwork_cache_exists(&foreign));

        crate::am_api::set_test_local_art_dirs(None, None);
        let _ = fs::remove_dir_all(&tmp_dir);
    }
}
