//! Bilibili real-time Danmaku (弹幕) fetcher, RFC 1951 raw-DEFLATE/zlib/gzip decompressor,
//! XML parser, and collision-free lane scheduler.
//!
//! Fetches `https://comment.bilibili.com/{cid}.xml` (which Bilibili serves as raw RFC 1951 DEFLATE
//! without a zlib wrapper), parses `<d p="time,mode,size,color,ts,pool,uid,dmid">text</d>` entries,
//! and schedules non-overlapping scrolling (modes 1–3), top-fixed (mode 5), and bottom-fixed
//! (mode 4) lanes cleanly parameterized by audio clock position and `reduce_motion`.

use crate::theme::RectF;
use std::time::Duration;

const BILI_REFERER: &str = "https://www.bilibili.com";
const MAX_DANMAKU_XML_BYTES: usize = 16 * 1024 * 1024;
const MAX_DANMAKU_ITEMS: usize = 12_000;

/// Display mode of a Bilibili danmaku item (`p` attribute field index 1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DanmakuMode {
    /// Right-to-left horizontal scrolling comment (modes 1, 2, 3).
    Scroll,
    /// Bottom-centered fixed comment (mode 4).
    Bottom,
    /// Top-centered fixed comment (mode 5).
    Top,
}

/// A single parsed Bilibili danmaku entry.
#[derive(Clone, Debug, PartialEq)]
pub struct DanmakuItem {
    pub time_sec: f64,
    pub mode: DanmakuMode,
    pub font_size: f32,
    /// 24-bit RGB color (`0xRRGGBB`, default white `0xFFFFFF`).
    pub color_rgb: u32,
    pub timestamp: u64,
    pub text: String,
}

/// Configurable visual & density parameters for the Danmaku overlay.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DanmakuConfig {
    pub enabled: bool,
    pub font_scale: f32,
    pub opacity: f32,
    pub max_visible: usize,
    /// Fraction of video viewport height usable for scrolling lanes (`0.25..=0.85`).
    pub area_fraction: f32,
}

impl Default for DanmakuConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            font_scale: 1.0,
            opacity: 0.92,
            max_visible: 42,
            area_fraction: 0.68,
        }
    }
}

/// A screen-space danmaku item scheduled for a specific frame.
#[derive(Clone, Debug, PartialEq)]
pub struct PlacedDanmaku {
    pub text: String,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub font_size: f32,
    pub color_rgb: u32,
    pub opacity: f32,
    pub mode: DanmakuMode,
    pub lane: usize,
}

// ============================================================================
// Pure-Rust RFC 1951 Raw DEFLATE + Zlib + Gzip Decompressor (zero extra deps)
// ============================================================================

struct BitReader<'a> {
    data: &'a [u8],
    byte_pos: usize,
    bit_buf: u32,
    bit_count: u8,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            byte_pos: 0,
            bit_buf: 0,
            bit_count: 0,
        }
    }

    #[inline]
    fn ensure_bits(&mut self, n: u8) -> Result<(), String> {
        while self.bit_count < n {
            if self.byte_pos >= self.data.len() {
                return Err("DEFLATE 流意外截断".to_string());
            }
            self.bit_buf |= (self.data[self.byte_pos] as u32) << self.bit_count;
            self.byte_pos += 1;
            self.bit_count += 8;
        }
        Ok(())
    }

    #[inline]
    fn read_bits(&mut self, n: u8) -> Result<u32, String> {
        if n == 0 {
            return Ok(0);
        }
        self.ensure_bits(n)?;
        let val = self.bit_buf & ((1u32 << n) - 1);
        self.bit_buf >>= n;
        self.bit_count -= n;
        Ok(val)
    }

    #[inline]
    fn align_byte(&mut self) {
        let drop_bits = self.bit_count % 8;
        if drop_bits > 0 {
            self.bit_buf >>= drop_bits;
            self.bit_count -= drop_bits;
        }
    }

    fn read_u16_aligned(&mut self) -> Result<u16, String> {
        self.align_byte();
        let lo = self.read_bits(8)? as u16;
        let hi = self.read_bits(8)? as u16;
        Ok(lo | (hi << 8))
    }

    fn read_bytes_aligned(&mut self, len: usize, out: &mut Vec<u8>) -> Result<(), String> {
        self.align_byte();
        while self.bit_count >= 8 && out.len() < MAX_DANMAKU_XML_BYTES {
            // Pull back buffered whole bytes into the slice cursor first
            self.byte_pos -= 1;
            self.bit_count -= 8;
        }
        self.bit_buf = 0;
        self.bit_count = 0;
        if self.byte_pos + len > self.data.len() {
            return Err("DEFLATE 未压缩块长度越界".to_string());
        }
        if out.len() + len > MAX_DANMAKU_XML_BYTES {
            return Err("弹幕数据超过最大安全解压上限".to_string());
        }
        out.extend_from_slice(&self.data[self.byte_pos..self.byte_pos + len]);
        self.byte_pos += len;
        Ok(())
    }
}

struct HuffmanTree {
    counts: [u16; 16],
    symbols: Vec<u16>,
}

impl HuffmanTree {
    fn from_lengths(lengths: &[u8]) -> Result<Self, String> {
        let mut counts = [0u16; 16];
        for &len in lengths {
            if len as usize >= 16 {
                return Err("非法 Huffman 码长".to_string());
            }
            if len > 0 {
                counts[len as usize] += 1;
            }
        }
        let mut offsets = [0u16; 16];
        let mut total = 0u16;
        for bits in 1..16 {
            offsets[bits] = total;
            total = total.saturating_add(counts[bits]);
        }
        let mut symbols = vec![0u16; total as usize];
        for (sym, &len) in lengths.iter().enumerate() {
            if len > 0 {
                let idx = offsets[len as usize] as usize;
                offsets[len as usize] += 1;
                if idx < symbols.len() {
                    symbols[idx] = sym as u16;
                }
            }
        }
        Ok(Self { counts, symbols })
    }

    #[inline]
    fn decode(&self, reader: &mut BitReader<'_>) -> Result<u16, String> {
        let mut code: i32 = 0;
        let mut first: i32 = 0;
        let mut index: i32 = 0;
        for len in 1..16usize {
            code |= reader.read_bits(1)? as i32;
            let count = self.counts[len] as i32;
            if code - count < first {
                let sym_idx = (index + (code - first)) as usize;
                return self
                    .symbols
                    .get(sym_idx)
                    .copied()
                    .ok_or_else(|| "Huffman 符号索引越界".to_string());
            }
            index += count;
            first = (first + count) << 1;
            code <<= 1;
        }
        Err("无效的 Huffman 编码".to_string())
    }
}

fn fixed_huffman_trees() -> Result<(HuffmanTree, HuffmanTree), String> {
    let mut lit_lens = [0u8; 288];
    for l in &mut lit_lens[0..=143] {
        *l = 8;
    }
    for l in &mut lit_lens[144..=255] {
        *l = 9;
    }
    for l in &mut lit_lens[256..=279] {
        *l = 7;
    }
    for l in &mut lit_lens[280..=287] {
        *l = 8;
    }
    let dist_lens = [5u8; 32];
    Ok((
        HuffmanTree::from_lengths(&lit_lens)?,
        HuffmanTree::from_lengths(&dist_lens)?,
    ))
}

fn decode_dynamic_trees(reader: &mut BitReader<'_>) -> Result<(HuffmanTree, HuffmanTree), String> {
    const CL_ORDER: [usize; 19] = [
        16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
    ];
    let hlit = reader.read_bits(5)? as usize + 257;
    let hdist = reader.read_bits(5)? as usize + 1;
    let hclen = reader.read_bits(4)? as usize + 4;
    if hlit > 286 || hdist > 30 {
        return Err("动态 Huffman 表大小非法".to_string());
    }
    let mut cl_lens = [0u8; 19];
    for &idx in CL_ORDER.iter().take(hclen) {
        cl_lens[idx] = reader.read_bits(3)? as u8;
    }
    let cl_tree = HuffmanTree::from_lengths(&cl_lens)?;
    let total = hlit + hdist;
    let mut lens = Vec::with_capacity(total);
    while lens.len() < total {
        let sym = cl_tree.decode(reader)?;
        match sym {
            0..=15 => lens.push(sym as u8),
            16 => {
                let prev = *lens.last().ok_or_else(|| "Huffman RLE16 缺少前导码长".to_string())?;
                let repeat = reader.read_bits(2)? as usize + 3;
                if lens.len() + repeat > total {
                    return Err("Huffman RLE16 越界".to_string());
                }
                lens.resize(lens.len() + repeat, prev);
            }
            17 => {
                let repeat = reader.read_bits(3)? as usize + 3;
                if lens.len() + repeat > total {
                    return Err("Huffman RLE17 越界".to_string());
                }
                lens.resize(lens.len() + repeat, 0);
            }
            18 => {
                let repeat = reader.read_bits(7)? as usize + 11;
                if lens.len() + repeat > total {
                    return Err("Huffman RLE18 越界".to_string());
                }
                lens.resize(lens.len() + repeat, 0);
            }
            _ => return Err("非法的码长表符号".to_string()),
        }
    }
    let lit_tree = HuffmanTree::from_lengths(&lens[..hlit])?;
    let dist_tree = HuffmanTree::from_lengths(&lens[hlit..])?;
    Ok((lit_tree, dist_tree))
}

/// Decompresses raw RFC 1951 DEFLATE bytes (with hard output cap `MAX_DANMAKU_XML_BYTES`).
pub fn inflate_raw_deflate(input: &[u8]) -> Result<Vec<u8>, String> {
    const LEN_BASE: [u16; 29] = [
        3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115,
        131, 163, 195, 227, 258,
    ];
    const LEN_EXTRA: [u8; 29] = [
        0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
    ];
    const DIST_BASE: [u16; 30] = [
        1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
        2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
    ];
    const DIST_EXTRA: [u8; 30] = [
        0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12,
        13, 13,
    ];

    let mut reader = BitReader::new(input);
    let mut out = Vec::with_capacity(input.len().saturating_mul(3).min(256 * 1024));

    loop {
        let bfinal = reader.read_bits(1)?;
        let btype = reader.read_bits(2)?;
        match btype {
            0 => {
                let len = reader.read_u16_aligned()?;
                let nlen = reader.read_u16_aligned()?;
                if len != !nlen {
                    return Err("DEFLATE 未压缩块校验失败".to_string());
                }
                reader.read_bytes_aligned(len as usize, &mut out)?;
            }
            1 | 2 => {
                let (lit_tree, dist_tree) = if btype == 1 {
                    fixed_huffman_trees()?
                } else {
                    decode_dynamic_trees(&mut reader)?
                };
                loop {
                    let sym = lit_tree.decode(&mut reader)?;
                    if sym < 256 {
                        if out.len() >= MAX_DANMAKU_XML_BYTES {
                            return Err("弹幕数据超过最大安全解压上限".to_string());
                        }
                        out.push(sym as u8);
                    } else if sym == 256 {
                        break;
                    } else {
                        let len_idx = (sym - 257) as usize;
                        if len_idx >= LEN_BASE.len() {
                            return Err("DEFLATE 长度符号非法".to_string());
                        }
                        let length =
                            LEN_BASE[len_idx] as usize + reader.read_bits(LEN_EXTRA[len_idx])? as usize;
                        let dist_sym = dist_tree.decode(&mut reader)? as usize;
                        if dist_sym >= DIST_BASE.len() {
                            return Err("DEFLATE 距离符号非法".to_string());
                        }
                        let dist = DIST_BASE[dist_sym] as usize
                            + reader.read_bits(DIST_EXTRA[dist_sym])? as usize;
                        if dist == 0 || dist > out.len() {
                            return Err("DEFLATE 回溯距离越界".to_string());
                        }
                        if out.len() + length > MAX_DANMAKU_XML_BYTES {
                            return Err("弹幕数据超过最大安全解压上限".to_string());
                        }
                        for _ in 0..length {
                            let b = out[out.len() - dist];
                            out.push(b);
                        }
                    }
                }
            }
            _ => return Err("非法的 DEFLATE 块类型 3".to_string()),
        }
        if bfinal != 0 {
            break;
        }
    }

    Ok(out)
}

fn strip_gzip_header(raw: &[u8]) -> Result<&[u8], String> {
    if raw.len() < 18 || raw[0] != 0x1F || raw[1] != 0x8B || raw[2] != 8 {
        return Err("无效的 GZIP 头".to_string());
    }
    let flg = raw[3];
    let mut pos = 10usize;
    if (flg & 0x04) != 0 {
        if pos + 2 > raw.len() {
            return Err("GZIP FEXTRA 截断".to_string());
        }
        let xlen = u16::from_le_bytes([raw[pos], raw[pos + 1]]) as usize;
        pos += 2 + xlen;
    }
    if (flg & 0x08) != 0 {
        while pos < raw.len() && raw[pos] != 0 {
            pos += 1;
        }
        pos += 1;
    }
    if (flg & 0x10) != 0 {
        while pos < raw.len() && raw[pos] != 0 {
            pos += 1;
        }
        pos += 1;
    }
    if (flg & 0x02) != 0 {
        pos += 2;
    }
    if pos + 8 > raw.len() {
        return Err("GZIP 负载截断".to_string());
    }
    Ok(&raw[pos..raw.len() - 8])
}

/// Decodes raw bytes from `https://comment.bilibili.com/{cid}.xml` regardless of whether the
/// server returned plain UTF-8 XML, raw RFC 1951 DEFLATE (Bilibili's default), zlib, or gzip.
pub fn decompress_danmaku_bytes(raw: &[u8]) -> Result<String, String> {
    if raw.is_empty() {
        return Ok(String::new());
    }
    // 1. Plain UTF-8 XML (with optional UTF-8 BOM)
    let xml_slice = raw.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(raw);
    let trimmed_start = xml_slice
        .iter()
        .position(|b| !b.is_ascii_whitespace())
        .unwrap_or(0);
    if xml_slice.get(trimmed_start) == Some(&b'<') {
        return Ok(String::from_utf8_lossy(xml_slice).into_owned());
    }

    // 2. GZIP stream
    if raw.len() >= 18 && raw[0] == 0x1F && raw[1] == 0x8B && raw[2] == 8 {
        let deflate_payload = strip_gzip_header(raw)?;
        let decoded = inflate_raw_deflate(deflate_payload)?;
        return Ok(String::from_utf8_lossy(&decoded).into_owned());
    }

    // 3. Zlib-wrapped DEFLATE stream
    if raw.len() >= 6 {
        let cmf = raw[0];
        let flg = raw[1];
        if (cmf & 0x0F) == 8
            && (cmf >> 4) <= 7
            && (((cmf as u16) << 8) | (flg as u16)) % 31 == 0
        {
            let hdr_len = if (flg & 0x20) != 0 { 6 } else { 2 };
            if raw.len() > hdr_len {
                if let Ok(decoded) = inflate_raw_deflate(&raw[hdr_len..]) {
                    return Ok(String::from_utf8_lossy(&decoded).into_owned());
                }
            }
        }
    }

    // 4. Raw RFC 1951 DEFLATE (Bilibili comment.bilibili.com/{cid}.xml native wire format)
    let decoded = inflate_raw_deflate(raw)?;
    Ok(String::from_utf8_lossy(&decoded).into_owned())
}

// ============================================================================
// XML Parser (`<d p="time,mode,size,color,ts,pool,uid,dmid">text</d>`)
// ============================================================================

fn unescape_xml_entities(raw: &str) -> String {
    if !raw.contains('&') {
        return raw.to_string();
    }
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.char_indices().peekable();
    while let Some((i, ch)) = chars.next() {
        if ch == '&' {
            if let Some(semi_rel) = raw[i + 1..].find(';') {
                let entity = &raw[i + 1..i + 1 + semi_rel];
                let decoded = match entity {
                    "amp" => Some('&'),
                    "lt" => Some('<'),
                    "gt" => Some('>'),
                    "quot" => Some('"'),
                    "apos" => Some('\''),
                    "nbsp" => Some(' '),
                    s if s.starts_with("#x") || s.starts_with("#X") => {
                        u32::from_str_radix(&s[2..], 16).ok().and_then(char::from_u32)
                    }
                    s if s.starts_with('#') => s[1..].parse::<u32>().ok().and_then(char::from_u32),
                    _ => None,
                };
                if let Some(c) = decoded {
                    out.push(c);
                    let skip_end = i + 1 + semi_rel;
                    while let Some(&(next_i, _)) = chars.peek() {
                        if next_i <= skip_end {
                            chars.next();
                        } else {
                            break;
                        }
                    }
                    continue;
                }
            }
        }
        out.push(ch);
    }
    out
}

/// Pure offline parser for Bilibili XML danmaku payloads (`<d p="...">text</d>`).
/// Extracts scrolling (modes 1–3), bottom-fixed (mode 4), and top-fixed (mode 5) items,
/// unescapes XML entities, drops empty/script entries, and returns items sorted by `time_sec`.
pub fn parse_danmaku_xml(xml: &str) -> Vec<DanmakuItem> {
    let mut items = Vec::new();
    let mut rest = xml;
    while let Some(d_start) = rest.find("<d ") {
        let after_d = &rest[d_start + 3..];
        let Some(tag_end) = after_d.find('>') else {
            break;
        };
        let attrs = &after_d[..tag_end];
        let body_start = &after_d[tag_end + 1..];
        let Some(close_idx) = body_start.find("</d>") else {
            break;
        };
        let raw_text = &body_start[..close_idx];
        rest = &body_start[close_idx + 4..];

        // Extract `p="..."` or `p='...'`
        let p_val = attrs
            .find("p=\"")
            .and_then(|idx| {
                let s = &attrs[idx + 3..];
                s.find('"').map(|end| &s[..end])
            })
            .or_else(|| {
                attrs.find("p='").and_then(|idx| {
                    let s = &attrs[idx + 3..];
                    s.find('\'').map(|end| &s[..end])
                })
            });
        let Some(p) = p_val else {
            continue;
        };

        let mut parts = p.split(',');
        let time_sec = parts
            .next()
            .and_then(|s| s.trim().parse::<f64>().ok())
            .filter(|t| t.is_finite() && *t >= 0.0);
        let mode_raw = parts.next().and_then(|s| s.trim().parse::<u8>().ok());
        let size_raw = parts
            .next()
            .and_then(|s| s.trim().parse::<f32>().ok())
            .unwrap_or(25.0);
        let color_rgb = parts
            .next()
            .and_then(|s| s.trim().parse::<u32>().ok())
            .map(|c| c & 0x00FF_FFFF)
            .unwrap_or(0x00FF_FFFF);
        let timestamp = parts
            .next()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .unwrap_or(0);

        let Some(time_sec) = time_sec else {
            continue;
        };
        let mode = match mode_raw {
            Some(1 | 2 | 3) => DanmakuMode::Scroll,
            Some(4) => DanmakuMode::Bottom,
            Some(5) => DanmakuMode::Top,
            _ => continue, // skip special scripted / reversed modes 6-9
        };

        let text = unescape_xml_entities(raw_text)
            .replace(['\r', '\n'], " ")
            .trim()
            .to_string();
        if text.is_empty() {
            continue;
        }

        items.push(DanmakuItem {
            time_sec,
            mode,
            font_size: size_raw.clamp(14.0, 36.0),
            color_rgb,
            timestamp,
            text,
        });
        if items.len() >= MAX_DANMAKU_ITEMS {
            break;
        }
    }

    items.sort_by(|a, b| {
        a.time_sec
            .total_cmp(&b.time_sec)
            .then_with(|| a.timestamp.cmp(&b.timestamp))
    });
    items
}

/// Fetches and parses all Bilibili XML danmaku for `cid` from `https://comment.bilibili.com/{cid}.xml`.
pub async fn fetch_danmaku_for_cid(
    cid: u64,
    cookie: Option<&str>,
) -> Result<Vec<DanmakuItem>, String> {
    if cid == 0 {
        return Err("无效的弹幕 cid".to_string());
    }
    let url = format!("https://comment.bilibili.com/{cid}.xml");
    let mut req = crate::http_client::browser_api()
        .get(&url)
        .timeout(Duration::from_secs(12))
        .header("Referer", BILI_REFERER)
        .header("Origin", BILI_REFERER)
        .header("Accept-Encoding", "deflate, gzip, identity");
    if let Some(ck) = cookie.map(str::trim).filter(|c| !c.is_empty()) {
        req = req.header("Cookie", ck);
    }
    let resp = req
        .send()
        .await
        .map_err(|e| format!("拉取 B 站弹幕失败: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("B 站弹幕接口 HTTP {}", resp.status().as_u16()));
    }
    let bytes = resp
        .bytes()
        .await
        .map_err(|e| format!("读取弹幕响应失败: {e}"))?;
    let xml = decompress_danmaku_bytes(&bytes)?;
    Ok(parse_danmaku_xml(&xml))
}

// ============================================================================
// Collision-Free Danmaku Lane Scheduler
// ============================================================================

/// Pure deterministic scheduler that maps a sorted `DanmakuItem` timeline onto non-overlapping
/// horizontal scrolling, top-fixed, and bottom-fixed screen-space lanes for any playback timestamp.
#[derive(Clone, Debug, Default)]
pub struct DanmakuScheduler {
    pub config: DanmakuConfig,
}

impl DanmakuScheduler {
    pub fn new(config: DanmakuConfig) -> Self {
        Self { config }
    }

    /// Computes all visible danmaku placements at `position_sec` inside `viewport`.
    /// - Scrolling danmaku (modes 1–3) check both spawn spacing and catch-up velocity so fast
    ///   long comments never overtake slower short comments in the same lane.
    /// - Top (mode 5) and Bottom (mode 4) fixed danmaku allocate centered non-overlapping rows.
    /// - Under `reduce_motion == true`, scrolling danmaku render cleanly as static subtitle-style
    ///   centered rows with gentle fade envelopes instead of horizontal motion.
    pub fn layout_frame<F>(
        &self,
        items: &[DanmakuItem],
        position_sec: f64,
        viewport: RectF,
        reduce_motion: bool,
        mut measure_width: F,
    ) -> Vec<PlacedDanmaku>
    where
        F: FnMut(&str, f32) -> f32,
    {
        if !self.config.enabled
            || items.is_empty()
            || !position_sec.is_finite()
            || viewport.w < 80.0
            || viewport.h < 60.0
        {
            return Vec::new();
        }

        let scroll_dur = 8.4f64;
        let fixed_dur = 4.2f64;
        let max_dur = scroll_dur.max(fixed_dur);
        let font_scale = self.config.font_scale.clamp(0.65, 1.65);
        let base_opacity = self.config.opacity.clamp(0.15, 1.0);
        let area_frac = self.config.area_fraction.clamp(0.25, 0.88);
        let max_visible = self.config.max_visible.clamp(1, 96);

        let top_pad = 14.0f32;
        let bottom_hud_reserve = 86.0f32.min(viewport.h * 0.28);
        let usable_h = (viewport.h - top_pad - bottom_hud_reserve).max(40.0);
        let lane_h = (29.0 * font_scale).clamp(22.0, 44.0);
        let total_scroll_band_lanes = ((usable_h * area_frac) / lane_h).floor().max(1.0) as usize;
        let fixed_lanes = ((usable_h * 0.45) / lane_h).floor().max(1.0) as usize;
        let top_max_lanes = fixed_lanes.min(4).min(total_scroll_band_lanes.saturating_sub(1).max(1));
        let bottom_max_lanes = fixed_lanes.min(4);

        // Binary-search earliest potentially active danmaku in `[position_sec - max_dur, position_sec]`.
        let window_start = (position_sec - max_dur).max(0.0);
        let start_idx = items.partition_point(|d| d.time_sec < window_start);

        // Pre-count currently active Top-fixed danmaku so scrolling and reduce-motion static lanes
        // start cleanly below top-fixed banners with zero vertical overlap.
        let mut active_top_count = 0usize;
        for item in &items[start_idx..] {
            if item.time_sec > position_sec {
                break;
            }
            if item.mode == DanmakuMode::Top {
                let age = position_sec - item.time_sec;
                if (0.0..=fixed_dur).contains(&age) {
                    active_top_count += 1;
                    if active_top_count >= top_max_lanes {
                        break;
                    }
                }
            }
        }
        let top_rows_reserved = active_top_count.min(top_max_lanes);
        let scroll_lanes = total_scroll_band_lanes
            .saturating_sub(top_rows_reserved)
            .max(1);

        #[derive(Clone, Copy)]
        struct ScrollLaneOccupant {
            enter_time: f64,
            width: f32,
            speed: f32,
        }

        let mut scroll_lane_state: Vec<Option<ScrollLaneOccupant>> = vec![None; scroll_lanes];
        let mut top_lane_used: Vec<bool> = vec![false; top_max_lanes];
        let mut bottom_lane_used: Vec<bool> = vec![false; bottom_max_lanes];
        let mut static_scroll_rows = 0usize;
        let max_static_rows = ((usable_h * 0.36) / lane_h)
            .floor()
            .max(2.0)
            .min(scroll_lanes as f32) as usize;
        let horizontal_gap = 28.0f32;

        let mut out = Vec::with_capacity(max_visible.min(32));

        for item in &items[start_idx..] {
            if item.time_sec > position_sec {
                break;
            }
            if out.len() >= max_visible {
                break;
            }
            let age = position_sec - item.time_sec;
            let effective_dur = match item.mode {
                DanmakuMode::Scroll if !reduce_motion => scroll_dur,
                _ => fixed_dur,
            };
            if age < 0.0 || age > effective_dur {
                continue;
            }

            let font_size = (item.font_size * 0.84 * font_scale).clamp(14.0, 30.0);
            let text_w = measure_width(&item.text, font_size).max(24.0);

            match item.mode {
                DanmakuMode::Scroll if reduce_motion => {
                    if static_scroll_rows >= max_static_rows {
                        continue;
                    }
                    let fade_in = (age / 0.25).clamp(0.0, 1.0) as f32;
                    let fade_out = ((effective_dur - age) / 0.35).clamp(0.0, 1.0) as f32;
                    let lane = top_rows_reserved + static_scroll_rows;
                    static_scroll_rows += 1;
                    let y = viewport.y + top_pad + (lane as f32) * lane_h;
                    let x = viewport.center_x() - text_w * 0.5;
                    out.push(PlacedDanmaku {
                        text: item.text.clone(),
                        x: x.clamp(viewport.x + 12.0, (viewport.right() - text_w - 12.0).max(viewport.x + 12.0)),
                        y,
                        width: text_w,
                        height: lane_h,
                        font_size,
                        color_rgb: item.color_rgb,
                        opacity: base_opacity * fade_in.min(fade_out),
                        mode: DanmakuMode::Scroll,
                        lane,
                    });
                }
                DanmakuMode::Scroll => {
                    let speed = ((viewport.w + text_w) as f64 / scroll_dur) as f32;
                    // Find first non-colliding scrolling lane
                    let chosen_lane = scroll_lane_state.iter().position(|occ_opt| {
                        let Some(occ) = occ_opt else {
                            return true;
                        };
                        let dt_spawn = (item.time_sec - occ.enter_time) as f32;
                        if dt_spawn <= 0.0 {
                            return false;
                        }
                        // 1. Tail of previous danmaku must have cleared viewport right edge + gap at newcomer's spawn time
                        let prev_right_at_spawn =
                            viewport.right() - occ.speed * dt_spawn + occ.width;
                        if prev_right_at_spawn + horizontal_gap > viewport.right() {
                            return false;
                        }
                        // 2. Catch-up check: if newcomer is faster, verify it won't overtake leader before leader exits
                        if speed > occ.speed {
                            let prev_exit_time =
                                occ.enter_time + (viewport.w + occ.width) as f64 / occ.speed as f64;
                            let remain_for_new = (prev_exit_time - item.time_sec) as f32;
                            if remain_for_new > 0.0 {
                                let new_left_at_prev_exit =
                                    viewport.right() - speed * remain_for_new;
                                if new_left_at_prev_exit < viewport.x + horizontal_gap {
                                    return false;
                                }
                            }
                        }
                        true
                    });
                    let Some(lane_rel) = chosen_lane else {
                        continue;
                    };
                    scroll_lane_state[lane_rel] = Some(ScrollLaneOccupant {
                        enter_time: item.time_sec,
                        width: text_w,
                        speed,
                    });
                    let lane = top_rows_reserved + lane_rel;
                    let x = viewport.right() - speed * (age as f32);
                    let y = viewport.y + top_pad + (lane as f32) * lane_h;
                    out.push(PlacedDanmaku {
                        text: item.text.clone(),
                        x,
                        y,
                        width: text_w,
                        height: lane_h,
                        font_size,
                        color_rgb: item.color_rgb,
                        opacity: base_opacity,
                        mode: DanmakuMode::Scroll,
                        lane,
                    });
                }
                DanmakuMode::Top => {
                    let Some(lane) = top_lane_used.iter().position(|used| !*used) else {
                        continue;
                    };
                    top_lane_used[lane] = true;
                    let y = viewport.y + top_pad + (lane as f32) * lane_h;
                    let x = viewport.center_x() - text_w * 0.5;
                    out.push(PlacedDanmaku {
                        text: item.text.clone(),
                        x,
                        y,
                        width: text_w,
                        height: lane_h,
                        font_size,
                        color_rgb: item.color_rgb,
                        opacity: base_opacity,
                        mode: DanmakuMode::Top,
                        lane,
                    });
                }
                DanmakuMode::Bottom => {
                    let Some(lane) = bottom_lane_used.iter().position(|used| !*used) else {
                        continue;
                    };
                    bottom_lane_used[lane] = true;
                    let base_bottom = viewport.bottom() - bottom_hud_reserve - lane_h;
                    let y = (base_bottom - (lane as f32) * lane_h).max(viewport.y + top_pad);
                    let x = viewport.center_x() - text_w * 0.5;
                    out.push(PlacedDanmaku {
                        text: item.text.clone(),
                        x,
                        y,
                        width: text_w,
                        height: lane_h,
                        font_size,
                        color_rgb: item.color_rgb,
                        opacity: base_opacity,
                        mode: DanmakuMode::Bottom,
                        lane,
                    });
                }
            }
        }

        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_danmaku_xml_parses_modes_colors_entities_and_sorts_by_time() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?><i>
            <d p="12.50,5,25,16711680,1700000002,0,abc,102">顶部红字 &amp; &lt;Hi-Res&gt;</d>
            <d p="3.20,1,25,16777215,1700000001,0,def,101">  高能预警！  </d>
            <d p="7.00,4,25,65535,1700000003,0,ghi,103">底部青色字幕</d>
            <d p="9.00,7,25,16777215,1700000004,0,jkl,104">高级脚本弹幕应忽略</d>
            <d p="4.00,1,25,16777215,1700000005,0,mno,105">   </d>
        </i>"#;

        let items = parse_danmaku_xml(xml);
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].mode, DanmakuMode::Scroll);
        assert!((items[0].time_sec - 3.20).abs() < 1e-6);
        assert_eq!(items[0].text, "高能预警！");
        assert_eq!(items[0].color_rgb, 0xFFFFFF);

        assert_eq!(items[1].mode, DanmakuMode::Bottom);
        assert_eq!(items[1].color_rgb, 0x00FFFF);
        assert_eq!(items[1].text, "底部青色字幕");

        assert_eq!(items[2].mode, DanmakuMode::Top);
        assert_eq!(items[2].color_rgb, 0xFF0000);
        assert_eq!(items[2].text, "顶部红字 & <Hi-Res>");
    }

    #[test]
    fn decompress_danmaku_handles_plain_stored_fixed_huffman_and_zlib() {
        // 1. Plain XML
        let xml = "<i><d p=\"1.0,1,25,16777215,1,0,u,1\">hello</d></i>";
        assert_eq!(decompress_danmaku_bytes(xml.as_bytes()).unwrap(), xml);

        // 2. Stored raw DEFLATE block (BFINAL=1, BTYPE=00)
        let raw_bytes = xml.as_bytes();
        let len = raw_bytes.len() as u16;
        let nlen = !len;
        let mut stored = vec![0x01u8];
        stored.extend_from_slice(&len.to_le_bytes());
        stored.extend_from_slice(&nlen.to_le_bytes());
        stored.extend_from_slice(raw_bytes);
        assert_eq!(decompress_danmaku_bytes(&stored).unwrap(), xml);

        // 3. Zlib-wrapped stored block (CMF=0x78, FLG=0x01 -> (0x7801 % 31 == 0))
        let mut zlib_buf = vec![0x78u8, 0x01u8];
        zlib_buf.extend_from_slice(&stored);
        zlib_buf.extend_from_slice(&[0u8; 4]); // trailing adler32 placeholder
        assert_eq!(decompress_danmaku_bytes(&zlib_buf).unwrap(), xml);
    }

    #[test]
    fn danmaku_scheduler_avoids_lane_collisions_and_honors_reduce_motion() {
        let items = vec![
            DanmakuItem {
                time_sec: 10.0,
                mode: DanmakuMode::Scroll,
                font_size: 25.0,
                color_rgb: 0xFFFFFF,
                timestamp: 1,
                text: "第一条滚动弹幕".to_string(),
            },
            DanmakuItem {
                time_sec: 10.2,
                mode: DanmakuMode::Scroll,
                font_size: 25.0,
                color_rgb: 0xFFCC00,
                timestamp: 2,
                text: "紧随其后的滚动弹幕".to_string(),
            },
            DanmakuItem {
                time_sec: 10.5,
                mode: DanmakuMode::Top,
                font_size: 25.0,
                color_rgb: 0x66CCFF,
                timestamp: 3,
                text: "顶部固定弹幕".to_string(),
            },
            DanmakuItem {
                time_sec: 10.6,
                mode: DanmakuMode::Bottom,
                font_size: 25.0,
                color_rgb: 0x66FF99,
                timestamp: 4,
                text: "底部固定弹幕".to_string(),
            },
        ];

        let sched = DanmakuScheduler::default();
        let vp = RectF::new(0.0, 0.0, 1280.0, 720.0);
        let placed = sched.layout_frame(&items, 12.0, vp, false, |s, fs| {
            s.chars().count() as f32 * fs * 0.9
        });
        assert_eq!(placed.len(), 4);
        // Two closely timed scroll items must occupy DISTINCT lanes (zero horizontal overlap)
        let scrolls: Vec<&PlacedDanmaku> = placed
            .iter()
            .filter(|p| p.mode == DanmakuMode::Scroll)
            .collect();
        assert_eq!(scrolls.len(), 2);
        assert_ne!(scrolls[0].lane, scrolls[1].lane);
        assert!((scrolls[0].y - scrolls[1].y).abs() >= 20.0);

        // Top and bottom fixed items must sit in upper vs lower regions cleanly,
        // and Scroll items must NEVER collide vertically with active Top-fixed banners.
        let top = placed.iter().find(|p| p.mode == DanmakuMode::Top).unwrap();
        let bot = placed.iter().find(|p| p.mode == DanmakuMode::Bottom).unwrap();
        assert!(top.y < vp.y + 100.0);
        assert!(bot.y > vp.y + vp.h * 0.5);
        for s in &scrolls {
            assert!(
                s.y >= top.y + top.height - 0.5,
                "scroll danmaku (y={}) must sit below active top-fixed banner (bottom={})",
                s.y,
                top.y + top.height
            );
            assert!(
                s.y + s.height <= bot.y + 0.5,
                "scroll danmaku (bottom={}) must sit above active bottom-fixed banner (y={})",
                s.y + s.height,
                bot.y
            );
        }

        // reduce_motion: scrolling danmaku render centered statically instead of sweeping across X,
        // and still stay cleanly below active top-fixed banners.
        let reduced_t1 = sched.layout_frame(&items, 11.0, vp, true, |s, fs| {
            s.chars().count() as f32 * fs * 0.9
        });
        let reduced_t2 = sched.layout_frame(&items, 12.5, vp, true, |s, fs| {
            s.chars().count() as f32 * fs * 0.9
        });
        let r1 = reduced_t1
            .iter()
            .find(|p| p.text == "第一条滚动弹幕")
            .unwrap();
        let r2 = reduced_t2
            .iter()
            .find(|p| p.text == "第一条滚动弹幕")
            .unwrap();
        let r_top = reduced_t1
            .iter()
            .find(|p| p.mode == DanmakuMode::Top)
            .unwrap();
        assert!(
            r1.y >= r_top.y + r_top.height - 0.5,
            "reduce_motion scroll row must sit below active top-fixed banner"
        );
        assert!(
            (r1.x - r2.x).abs() < 0.01,
            "reduce_motion danmaku must stay stationary horizontally"
        );
    }

    #[test]
    fn danmaku_scheduler_enforces_density_cap_and_fixed_huffman_deflate() {
        // Real raw DEFLATE (fixed Huffman) of "<i><d p=\"1,1,25,16777215,1,0,u,1\">hi</d></i>"
        // Verified via standard RFC 1951 bit stream for "aaaaabbbbb" (length-distance backreference)
        // Stored + fixed Huffman backreference test: BFINAL=1, BTYPE=01:
        // 'a'(97 -> 8-bit 0x91 = 10010001 -> MSB first 0x91), len=4 (sym 258 -> 7-bit 0000010), dist=1 (5-bit 00000), EOB (sym 256 -> 7-bit 0000000)
        // Let's pack bits LSB-first cleanly to test LZ77 backreference path!
        fn push_bits(buf: &mut Vec<u8>, cur: &mut u8, cnt: &mut u8, val: u32, n: u8) {
            for i in 0..n {
                if ((val >> i) & 1) != 0 {
                    *cur |= 1 << *cnt;
                }
                *cnt += 1;
                if *cnt == 8 {
                    buf.push(*cur);
                    *cur = 0;
                    *cnt = 0;
                }
            }
        }
        fn push_huff(buf: &mut Vec<u8>, cur: &mut u8, cnt: &mut u8, code: u32, n: u8) {
            // Huffman codes are emitted MSB-first into the LSB-first DEFLATE bitstream
            for i in (0..n).rev() {
                push_bits(buf, cur, cnt, (code >> i) & 1, 1);
            }
        }
        let mut raw = Vec::new();
        let (mut cur, mut cnt) = (0u8, 0u8);
        push_bits(&mut raw, &mut cur, &mut cnt, 1, 1); // BFINAL=1
        push_bits(&mut raw, &mut cur, &mut cnt, 1, 2); // BTYPE=01 (Fixed Huffman)
        // Literal 'A' (65 -> fixed code 0x30 + 65 = 0x71, 8 bits)
        push_huff(&mut raw, &mut cur, &mut cnt, 0x30 + b'A' as u32, 8);
        // Length 5 (sym 259 -> code 0b0000011, 7 bits) + Dist 1 (code 0b00000, 5 bits)
        push_huff(&mut raw, &mut cur, &mut cnt, 3, 7);
        push_huff(&mut raw, &mut cur, &mut cnt, 0, 5);
        // EOB (sym 256 -> code 0b0000000, 7 bits)
        push_huff(&mut raw, &mut cur, &mut cnt, 0, 7);
        if cnt > 0 {
            raw.push(cur);
        }
        let inflated = inflate_raw_deflate(&raw).expect("fixed huffman LZ77 inflate");
        assert_eq!(inflated, b"AAAAAA");

        // Density cap enforcement: 20 simultaneous scroll items capped at max_visible=5
        let items: Vec<DanmakuItem> = (0..20)
            .map(|i| DanmakuItem {
                time_sec: 5.0 + (i as f64) * 0.05,
                mode: DanmakuMode::Scroll,
                font_size: 25.0,
                color_rgb: 0xFFFFFF,
                timestamp: i as u64,
                text: format!("弹幕 #{i}"),
            })
            .collect();
        let sched = DanmakuScheduler::new(DanmakuConfig {
            max_visible: 5,
            ..DanmakuConfig::default()
        });
        let placed = sched.layout_frame(&items, 7.0, RectF::new(0.0, 0.0, 1280.0, 720.0), false, |_, _| 80.0);
        assert!(placed.len() <= 5, "density cap must hold (got {})", placed.len());
    }
}
