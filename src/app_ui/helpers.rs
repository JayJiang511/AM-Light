use super::*;

// ============================================================================
// Pure Helper Functions
// ============================================================================

pub(in crate::app_ui) const LOCAL_SEARCH_IDLE_W: f32 = 138.0;
pub(in crate::app_ui) const LOCAL_SEARCH_ACTIVE_MIN_W: f32 = 176.0;

/// Computes the target width (DIP) for the Local Music toolbar search pill.
/// Expands to fit typed text up to `max_w` before clipping leading overflow.
#[inline]
pub fn compute_local_search_target_width(
    focused: bool,
    has_query: bool,
    query_text_w: f32,
    max_w: f32,
) -> f32 {
    let cap = max_w.max(96.0);
    if !focused && !has_query {
        return LOCAL_SEARCH_IDLE_W.min(cap);
    }
    let min_active = LOCAL_SEARCH_ACTIVE_MIN_W.min(cap);
    if !has_query {
        return min_active;
    }
    (query_text_w.max(0.0).ceil() + 68.0).clamp(min_active, cap)
}

/// Computes a safe banner toast width for any window/area width (including 264 DIP Minimal Mode)
/// without ever violating `f32::clamp(min <= max)`.
pub fn banner_toast_width_for_area(area_w: f32, msg: &str) -> f32 {
    let margin = if area_w < 360.0 { 24.0 } else { 60.0 };
    let max_w = (area_w - margin).max(120.0);
    let min_w = 220.0f32.min(max_w);
    (msg.chars().count() as f32 * 14.0 + 48.0).clamp(min_w, max_w)
}

#[inline]
pub(in crate::app_ui) fn fnv1a_64_bytes(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// Builds a collision-free GPU artwork key for an SMTC base64 thumbnail.
/// Incorporates content hash + byte length + album so delayed thumbnail refreshes on the same
/// track ALWAYS replace stale GPU bitmaps and two tracks with identical title/artist never collide.
pub fn make_smtc_artwork_key(title: &str, artist: &str, album: &str, thumb_b64: &str) -> String {
    let h = fnv1a_64_bytes(thumb_b64.as_bytes());
    format!(
        "smtc://{h:016x}:{}\x1f{}\x1f{}\x1f{}",
        thumb_b64.len(),
        title.trim(),
        artist.trim(),
        album.trim()
    )
}

/// Catalog-enrichment cache key including album so single vs. album / deluxe / live editions
/// of the same song never cross-contaminate cover artwork.
pub fn smtc_catalog_cache_key(title: &str, artist: &str, album: &str) -> String {
    format!(
        "{}\x1f{}\x1f{}",
        title.trim().to_lowercase(),
        artist.trim().to_lowercase(),
        album.trim().to_lowercase()
    )
}

/// Album-scoped fallback cache key for Apple Music track editorial motion videos.
pub fn meta_motion_cache_key(title: &str, artist: &str, album: &str) -> String {
    format!(
        "meta_motion:{}|{}|{}",
        title.trim().to_lowercase(),
        artist.trim().to_lowercase(),
        album.trim().to_lowercase()
    )
}

/// Returns `true` when `key` carries an authoritative numeric Apple Music catalog ID (`id:<digits>`).
#[inline]
pub fn is_numeric_catalog_track_key(key: &str) -> bool {
    key.strip_prefix("id:")
        .is_some_and(|id| !id.is_empty() && id.chars().all(|c| c.is_ascii_digit()))
}

/// Returns `true` when `fetch_key` already has a resolved motion artwork probe and can skip re-probing.
/// Numeric catalog ID keys (`id:<digits>`) NEVER skip probing because of an earlier `meta_motion:` entry.
pub fn is_track_motion_probe_cached(
    cache: &HashMap<String, Option<String>>,
    fetch_key: &str,
    meta_motion_key: &str,
) -> bool {
    if cache.contains_key(fetch_key) {
        return true;
    }
    if is_numeric_catalog_track_key(fetch_key) {
        return false;
    }
    !meta_motion_key.is_empty()
        && cache
            .get(meta_motion_key)
            .and_then(|o| o.as_ref())
            .is_some()
}

/// Resolves the cached motion artwork URL for the current track.
/// Once an authoritative numeric catalog ID key (`id:<digits>`) is present in `cache` —
/// even when its cached value is `None` (confirmed no motion video) — NEVER fall back to `meta_motion_key`!
pub fn lookup_cached_track_motion_url<'a>(
    cache: &'a HashMap<String, Option<String>>,
    current_key: &str,
    meta_motion_key: &str,
) -> Option<&'a str> {
    if !current_key.is_empty() {
        if let Some(entry) = cache.get(current_key) {
            if is_numeric_catalog_track_key(current_key) || entry.is_some() {
                return entry.as_deref();
            }
        }
    }
    if meta_motion_key.is_empty() {
        None
    } else {
        cache.get(meta_motion_key).and_then(|o| o.as_deref())
    }
}

/// Zero-allocation case-insensitive substring check where `needle_lower` is already
/// ASCII-lowercased. Compares UTF-8 bytes directly while folding ASCII `A..=Z` -> `a..=z`
/// on the fly (exact match for UTF-8 multi-byte CJK/Unicode sequences since ASCII bytes
/// `0x00..=0x7F` never appear inside multi-byte UTF-8 sequences).
#[inline]
pub fn contains_ascii_icase(haystack: &str, needle_lower: &str) -> bool {
    let nb = needle_lower.as_bytes();
    if nb.is_empty() {
        return true;
    }
    let hb = haystack.as_bytes();
    if nb.len() > hb.len() {
        return false;
    }
    let first = nb[0];
    let limit = hb.len() - nb.len();
    let mut i = 0usize;
    while i <= limit {
        if hb[i].to_ascii_lowercase() == first {
            let mut matched = true;
            let mut j = 1usize;
            while j < nb.len() {
                if hb[i + j].to_ascii_lowercase() != nb[j] {
                    matched = false;
                    break;
                }
                j += 1;
            }
            if matched {
                return true;
            }
        }
        i += 1;
    }
    false
}

/// Safely upgrades requested cover resolution ONLY on Apple Music `mzstatic.com` trailing
/// `<w>x<h>...` segments (leaving NetEase, QQ Music, and custom CDN URLs untouched so
/// blind `.replace("360x360", ...)` can never corrupt non-Apple URLs).
pub fn upgrade_artwork_request_url(url: &str, hero: bool) -> String {
    let trimmed = url.trim();
    if !trimmed.contains("mzstatic.com") || trimmed.contains('?') {
        return trimmed.to_string();
    }
    let Some(slash) = trimmed.rfind('/') else {
        return trimmed.to_string();
    };
    let (prefix, tail) = trimmed.split_at(slash + 1);
    let upgraded_tail = if hero {
        tail.replace("360x360", "720x720")
            .replace("240x240", "720x720")
            .replace("120x120", "720x720")
            .replace("480x480", "720x720")
    } else {
        tail.replace("120x120", "480x480")
            .replace("240x240", "480x480")
            .replace("360x360", "480x480")
    };
    format!("{prefix}{upgraded_tail}")
}

/// Dimension-tiered cover URL helper for Apple Music `mzstatic.com` trailing `<w>x<h>...`
/// segments: requests `240x240` for <=200px small thumbs (lists/sidebar/MiniPlayer),
/// `480x480` for cards, and `720x720` for hero covers; leaves NetEase/QQ/query URLs untouched.
pub fn upgrade_artwork_request_url_dim(url: &str, target_dim: u32) -> String {
    let trimmed = url.trim();
    if !trimmed.contains("mzstatic.com") || trimmed.contains('?') {
        return trimmed.to_string();
    }
    if target_dim > 720 {
        return am_api::upscale_apple_artwork_url_for_lyrics(trimmed, target_dim);
    }
    if target_dim >= 512 {
        return upgrade_artwork_request_url(trimmed, true);
    }
    if target_dim > 200 {
        return upgrade_artwork_request_url(trimmed, false);
    }
    let Some(slash) = trimmed.rfind('/') else {
        return trimmed.to_string();
    };
    let (prefix, tail) = trimmed.split_at(slash + 1);
    let sized_tail = tail
        .replace("120x120", "240x240")
        .replace("360x360", "240x240")
        .replace("480x480", "240x240")
        .replace("600x600", "240x240")
        .replace("720x720", "240x240");
    format!("{prefix}{sized_tail}")
}

pub(in crate::app_ui) fn smtc_meta_key(title: &str, artist: &str) -> String {
    format!("{}\x1f{}", title.trim().to_lowercase(), artist.trim().to_lowercase())
}

pub(in crate::app_ui) fn random_start_index(len: usize) -> usize {
    crate::backends::random_start_index(len)
}

pub(in crate::app_ui) fn intersect_rect(a: RectF, b: RectF) -> Option<RectF> {
    let x1 = a.x.max(b.x);
    let y1 = a.y.max(b.y);
    let x2 = a.right().min(b.right());
    let y2 = a.bottom().min(b.bottom());
    if x2 > x1 + 1.0 && y2 > y1 + 1.0 {
        Some(RectF::new(x1, y1, x2 - x1, y2 - y1))
    } else {
        None
    }
}

/// Scores Apple Music Catalog search candidates for External SMTC enrichment using
/// `lyrics::strict_catalog_match_score` (edition-preserving filter + hard artist overlap +
/// `|Δdur| <= 2.2s` gate), NEVER falling back to `arr[0]` on mismatches.
pub fn pick_best_smtc_catalog_candidate<'a>(
    arr: &'a [Value],
    title: &str,
    artist: &str,
    album: &str,
    duration_sec: f64,
) -> Option<&'a Value> {
    let mut best: Option<(f64, &'a Value)> = None;
    for item in arr {
        let attrs = item.get("attributes").unwrap_or(item);
        let c_title = attrs.get("name").and_then(Value::as_str).unwrap_or("");
        let c_artist = attrs.get("artistName").and_then(Value::as_str).unwrap_or("");
        let c_album = attrs.get("albumName").and_then(Value::as_str).unwrap_or("");
        let c_dur = attrs
            .get("durationInMillis")
            .and_then(Value::as_f64)
            .map(|ms| ms / 1000.0)
            .unwrap_or(0.0);

        if lyrics::has_mismatched_edition_tag(title, album, &format!("{c_title} {c_album}")) {
            continue;
        }
        let Some(mut score) =
            lyrics::strict_catalog_match_score(title, artist, duration_sec, c_title, c_artist, c_dur)
        else {
            continue;
        };
        if !album.trim().is_empty() && !c_album.trim().is_empty() {
            let a_low = album.trim().to_lowercase();
            let ca_low = c_album.trim().to_lowercase();
            if a_low == ca_low || ca_low.contains(&a_low) {
                score += 12.0;
            }
        }
        if best.as_ref().is_none_or(|(bs, _)| score > *bs) {
            best = Some((score, item));
        }
    }
    best.map(|(_, item)| item)
}

pub(in crate::app_ui) async fn lookup_smtc_track_in_catalog(
    title: &str,
    artist: &str,
    album: &str,
    duration_sec: f64,
    sf: &str,
    utok: Option<String>,
    prefs: &AudioPrefs,
) -> Option<(
    String,
    Option<String>,
    Option<String>,
    Option<audio_viz::StreamAudioSpecs>,
)> {
    let q_raw = format!("{} {}", title.trim(), artist.trim());
    let enc: String = url::form_urlencoded::byte_serialize(q_raw.trim().as_bytes()).collect();
    let search_primary = format!(
        "v1/catalog/{sf}/search?term={enc}&types=songs&extend=extendedAssetUrls,audioTraits&limit=10"
    );
    let json = match am_api::fetch_am_api(
        search_primary,
        utok.clone(),
        None,
        Some(sf.to_string()),
    )
    .await
    {
        Ok(j) => j,
        Err(_) => {
            let fallback_path = format!(
                "v1/catalog/cn/search?term={enc}&types=songs&extend=extendedAssetUrls,audioTraits&limit=10&l=zh-Hans-CN"
            );
            am_api::fetch_am_api(fallback_path, utok, None, Some("cn".to_string()))
                .await
                .ok()?
        }
    };
    let arr = json.pointer("/results/songs/data")?.as_array()?;
    if arr.is_empty() {
        return None;
    }
    let best = pick_best_smtc_catalog_candidate(arr, title, artist, album, duration_sec)?;

    let parsed = parse_track_from_am_json(best, None, None)?;
    let aid = parsed.effective_adam_id();
    let badge = format_audio_traits_badge(&parsed.audio_traits);
    let art = parsed.artwork_url.clone();

    let has_hires_trait = parsed.audio_traits.iter().any(|t| t == "hi-res-lossless");
    let spatial_ready = audio_viz::is_default_endpoint_spatial_ready();
    let mut specs = None;
    if let Some(hls_url) = best
        .pointer("/attributes/extendedAssetUrls/enhancedHls")
        .and_then(Value::as_str)
    {
        if let Ok(m3u8) = am_api::fetch_enhanced_hls_manifest(hls_url).await {
            specs = audio_viz::parse_enhanced_hls_variants_with_endpoint(
                &m3u8,
                prefs.lossless_enabled,
                prefs.streaming_audio_quality,
                prefs.dolby_atmos_setting,
                spatial_ready,
            );
        }
    } else if !aid.is_empty() {
        let song_path = format!(
            "v1/catalog/{sf}/songs/{aid}?extend=extendedAssetUrls,audioTraits"
        );
        if let Ok(sj) = am_api::fetch_am_api(song_path, None, None, Some(sf.to_string())).await {
            if let Some(hls_url) = sj
                .pointer("/data/0/attributes/extendedAssetUrls/enhancedHls")
                .and_then(Value::as_str)
            {
                if let Ok(m3u8) = am_api::fetch_enhanced_hls_manifest(hls_url).await {
                    specs = audio_viz::parse_enhanced_hls_variants_with_endpoint(
                        &m3u8,
                        prefs.lossless_enabled,
                        prefs.streaming_audio_quality,
                        prefs.dolby_atmos_setting,
                        spatial_ready,
                    );
                }
            }
        }
    }
    specs = audio_viz::enrich_stream_specs_with_live_and_traits(
        specs,
        None,
        None,
        None,
        has_hires_trait,
        prefs.lossless_enabled,
        prefs.streaming_audio_quality,
        prefs.dolby_atmos_setting,
    );

    Some((aid, art, badge, specs))
}

pub(in crate::app_ui) fn non_empty_opt(s: &str) -> Option<String> {
    let t = s.trim();
    if t.is_empty() {
        None
    } else {
        Some(t.to_string())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum QueueJumpTarget {
    PlayNext(usize),
    Base(usize),
}

pub(crate) fn combine_queue_with_play_next(
    base: Vec<AgentTrackInput>,
    play_next: &std::collections::VecDeque<AgentTrackInput>,
    cur_adam_id: Option<&str>,
    cur_title: &str,
    cur_artist: &str,
) -> (Vec<AgentTrackInput>, usize) {
    if play_next.is_empty() {
        return (base, 0);
    }
    if base.is_empty() {
        return (play_next.iter().cloned().collect(), 0);
    }
    let clean_aid = cur_adam_id.map(str::trim).filter(|s| !s.is_empty());
    let clean_title = cur_title.trim();
    let clean_artist = cur_artist.trim();
    let cur_idx = clean_aid
        .and_then(|aid| {
            base.iter().position(|t| {
                t.effective_adam_id_str() == aid
                    || t.id.trim() == aid
                    || t.catalog_id.as_deref().map(str::trim) == Some(aid)
            })
        })
        .or_else(|| {
            if clean_title.is_empty() {
                None
            } else {
                base.iter()
                    .position(|t| {
                        t.name.trim().eq_ignore_ascii_case(clean_title)
                            && (clean_artist.is_empty()
                                || t.artist_name.trim().eq_ignore_ascii_case(clean_artist))
                    })
                    .or_else(|| {
                        if clean_artist.is_empty() {
                            None
                        } else {
                            base.iter()
                                .position(|t| t.name.trim().eq_ignore_ascii_case(clean_title))
                        }
                    })
            }
        });
    let insert_at = cur_idx.map(|i| (i + 1).min(base.len())).unwrap_or(0);
    let mut combined = Vec::with_capacity(base.len() + play_next.len());
    let mut base_iter = base.into_iter();
    combined.extend(base_iter.by_ref().take(insert_at));
    combined.extend(play_next.iter().cloned());
    combined.extend(base_iter);
    (combined, insert_at)
}

pub(crate) fn resolve_queue_jump_target(
    idx: usize,
    insert_at: usize,
    pn_len: usize,
    base_len: usize,
) -> Option<QueueJumpTarget> {
    if idx < insert_at {
        (idx < base_len).then_some(QueueJumpTarget::Base(idx))
    } else if idx < insert_at + pn_len {
        Some(QueueJumpTarget::PlayNext(idx - insert_at))
    } else {
        let base_idx = idx - pn_len;
        (base_idx < base_len).then_some(QueueJumpTarget::Base(base_idx))
    }
}

pub(in crate::app_ui) fn is_release_date_or_year(s: &str) -> bool {
    let s = s.trim();
    if s.len() == 4 && s.bytes().all(|b| b.is_ascii_digit()) {
        return true;
    }
    for sep in ['-', '/', '.'] {
        if !s.contains(sep) {
            continue;
        }
        let mut parts = s.split(sep);
        let Some(year) = parts.next() else {
            continue;
        };
        let Some(month) = parts.next() else {
            continue;
        };
        let day = parts.next();
        if parts.next().is_some() {
            continue;
        }
        let year_ok = year.len() == 4 && year.bytes().all(|b| b.is_ascii_digit());
        let month_ok = (1..=2).contains(&month.len())
            && month.bytes().all(|b| b.is_ascii_digit())
            && month.parse::<u32>().is_ok_and(|m| (1..=12).contains(&m));
        let day_ok = match day {
            None => true,
            Some(d) => {
                (1..=2).contains(&d.len())
                    && d.bytes().all(|b| b.is_ascii_digit())
                    && d.parse::<u32>().is_ok_and(|v| (1..=31).contains(&v))
            }
        };
        if year_ok && month_ok && day_ok {
            return true;
        }
    }
    false
}

pub(in crate::app_ui) fn is_track_count_subtitle_label(s: &str) -> bool {
    let rest = s.trim();
    let rest = rest.strip_prefix("共").map(str::trim_start).unwrap_or(rest);
    let num_len = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
    if num_len == 0 {
        return false;
    }
    let unit = rest[num_len..].trim();
    matches!(unit, "首" | "首曲目" | "首歌曲" | "首单曲" | "首音频" | "个音频")
        || unit.eq_ignore_ascii_case("track")
        || unit.eq_ignore_ascii_case("tracks")
        || unit.eq_ignore_ascii_case("song")
        || unit.eq_ignore_ascii_case("songs")
}

/// Extracts the artist portion of an album subtitle before `" · "` metadata suffixes
/// (such as release dates or track counts), returning `""` for empty, pure date/count,
/// or generic non-artist labels.
pub(crate) fn album_subtitle_artist_segment(subtitle: &str) -> &str {
    let seg = subtitle.split(" · ").next().unwrap_or(subtitle).trim();
    if seg.is_empty()
        || seg.eq_ignore_ascii_case("Apple Music")
        || seg == "资料库"
        || seg == "Spotify 专辑"
        || is_release_date_or_year(seg)
        || is_track_count_subtitle_label(seg)
    {
        return "";
    }
    seg
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct ArtistPickerLayout {
    pub modal: RectF,
    pub header_rect: RectF,
    pub subtitle_rect: Option<RectF>,
    pub list_rect: RectF,
    pub cancel_btn: RectF,
    pub row_stride: f32,
    pub row_h: f32,
    pub total_list_h: f32,
    pub max_scroll_y: f32,
    pub compact: bool,
}

pub(crate) fn compute_artist_picker_modal_layout(
    win_rect: RectF,
    artist_count: usize,
    has_subtitle: bool,
) -> ArtistPickerLayout {
    let max_w = (win_rect.w - 24.0).max(160.0).min(win_rect.w.max(120.0));
    let mw = 400.0f32.min(max_w);
    let compact = mw < 300.0 || win_rect.h < 320.0;
    let pad_x = if compact { 14.0 } else { 22.0 };
    let top_pad = if compact { 14.0 } else { 20.0 };
    let title_h = if compact { 22.0 } else { 26.0 };
    let sub_gap = if has_subtitle {
        if compact { 2.0 } else { 4.0 }
    } else {
        0.0
    };
    let sub_h = if has_subtitle {
        if compact { 16.0 } else { 19.0 }
    } else {
        0.0
    };
    let list_top_gap = if compact { 10.0 } else { 14.0 };
    let header_block_h = top_pad + title_h + sub_gap + sub_h + list_top_gap;

    let row_h = if compact { 36.0 } else { 42.0 };
    let row_stride = if compact { 40.0 } else { 46.0 };
    let btn_h = if compact { 30.0 } else { 34.0 };
    let footer_top_gap = if compact { 10.0 } else { 14.0 };
    let bottom_pad = if compact { 12.0 } else { 18.0 };
    let footer_h = footer_top_gap + btn_h + bottom_pad;

    let total_list_h = (artist_count.max(1) as f32) * row_stride;
    let max_modal_h = (win_rect.h - 24.0)
        .min(460.0)
        .max(160.0)
        .min(win_rect.h.max(120.0));
    let min_h = (header_block_h + row_stride + footer_h).min(max_modal_h);
    let mh = (header_block_h + total_list_h + footer_h).clamp(min_h, max_modal_h);

    let modal = RectF::new(
        win_rect.center_x() - mw * 0.5,
        win_rect.center_y() - mh * 0.5,
        mw,
        mh,
    );
    let inner_x = modal.x + pad_x;
    let inner_w = (modal.w - pad_x * 2.0).max(80.0);
    let header_rect = RectF::new(inner_x, modal.y + top_pad, inner_w, title_h);
    let subtitle_rect = if has_subtitle {
        Some(RectF::new(
            inner_x,
            header_rect.bottom() + sub_gap,
            inner_w,
            sub_h,
        ))
    } else {
        None
    };

    let list_y = modal.y + header_block_h;
    let list_h = (modal.bottom() - footer_h - list_y).max(row_h);
    let list_rect = RectF::new(inner_x, list_y, inner_w, list_h);
    let max_scroll_y = (total_list_h - list_rect.h).max(0.0);

    let btn_w = if compact {
        inner_w.min(120.0)
    } else {
        132.0f32.min(inner_w)
    };
    let cancel_btn = RectF::new(
        modal.center_x() - btn_w * 0.5,
        modal.bottom() - bottom_pad - btn_h,
        btn_w,
        btn_h,
    );

    ArtistPickerLayout {
        modal,
        header_rect,
        subtitle_rect,
        list_rect,
        cancel_btn,
        row_stride,
        row_h,
        total_list_h,
        max_scroll_y,
        compact,
    }
}

#[derive(Debug, Clone, Copy)]
pub struct TransferModalBottomButtons {
    pub close_btn: RectF,
    pub dir_btn: Option<RectF>,
    pub sync_btn: Option<RectF>,
    pub play_btn: Option<RectF>,
}

/// Computes non-overlapping bottom-bar button rects for the cross-platform transfer modal.
/// Guarantees that 「同步至 Apple Music」 (`sync_btn`) is ALWAYS placed whenever `has_fallback` is true,
/// even when `has_matched` is also true (so all 4 buttons fit cleanly inside the modal padding).
pub fn compute_transfer_modal_bottom_buttons(
    modal: RectF,
    has_fallback: bool,
    has_matched: bool,
    running: bool,
) -> TransferModalBottomButtons {
    let pad = 24.0f32;
    let px = modal.x + pad;
    let pw = (modal.w - pad * 2.0).max(200.0);
    let btn_y = modal.bottom() - 52.0;
    let btn_h = 34.0f32;

    if has_fallback && has_matched {
        let gap = 8.0f32;
        let ideal = [68.0f32, 104.0, 140.0, 140.0];
        let total_ideal: f32 = ideal.iter().sum::<f32>() + gap * 3.0;
        let scale = if pw < total_ideal {
            ((pw - gap * 3.0) / ideal.iter().sum::<f32>()).clamp(0.55, 1.0)
        } else {
            1.0
        };
        let cw = (ideal[0] * scale).floor();
        let dw = (ideal[1] * scale).floor();
        let sw = (ideal[2] * scale).floor();
        let plw = (ideal[3] * scale).floor();

        let close_btn = RectF::new(px, btn_y, cw, btn_h);
        let dir_btn = RectF::new(close_btn.right() + gap, btn_y, dw, btn_h);
        let sync_btn = RectF::new(dir_btn.right() + gap, btn_y, sw, btn_h);
        let play_x = (modal.right() - pad - plw).max(sync_btn.right() + gap);
        let play_w = (modal.right() - pad - play_x).max(60.0);
        let play_btn = RectF::new(play_x, btn_y, play_w, btn_h);
        return TransferModalBottomButtons {
            close_btn,
            dir_btn: Some(dir_btn),
            sync_btn: Some(sync_btn),
            play_btn: Some(play_btn),
        };
    }

    let close_w = if running { 116.0 } else { 90.0 };
    let close_btn = RectF::new(px, btn_y, close_w, btn_h);

    if has_fallback {
        let gap = 8.0f32;
        let avail = (pw - close_w - gap * 2.0).max(120.0);
        let dir_w = 108.0f32.min(avail * 0.42);
        let sync_w = 148.0f32.min((avail - dir_w).max(80.0));
        let dir_btn = RectF::new(close_btn.right() + gap, btn_y, dir_w, btn_h);
        let sync_btn = RectF::new(dir_btn.right() + gap, btn_y, sync_w, btn_h);
        return TransferModalBottomButtons {
            close_btn,
            dir_btn: Some(dir_btn),
            sync_btn: Some(sync_btn),
            play_btn: None,
        };
    }

    let play_btn = if has_matched {
        let play_w = 168.0f32.min((pw - close_w - 12.0).max(100.0));
        Some(RectF::new(modal.right() - pad - play_w, btn_y, play_w, btn_h))
    } else {
        None
    };

    TransferModalBottomButtons {
        close_btn,
        dir_btn: None,
        sync_btn: None,
        play_btn,
    }
}

pub(in crate::app_ui) fn unified_playback_snapshot() -> SmtcState {
    backends::backend_for(get_active_playing_backend()).playback_snapshot()
}

pub(in crate::app_ui) async fn resolve_and_start_native_track(
    backend_tag: &str,
    queue_replace: Option<(Vec<AgentTrackInput>, usize)>,
    jump_index: Option<usize>,
    track: &AgentTrackInput,
    expected_gen: Option<u64>,
) -> Result<SmtcState, String> {
    if let Some(eg) = expected_gen {
        if native_player::current_session_gen() != eg {
            return Err(native_player::DOWNLOAD_CANCELLED_ERR.to_string());
        }
    }
    if let Some(entry_id) = track.id.strip_prefix(am_import::AM_PENDING_ID_PREFIX) {
        let cached_opt = runtime_ctx::am_pending_path(entry_id);
        let entry_id_owned = entry_id.to_string();
        let (staged_opt, fallback_source_id) = tokio::task::spawn_blocking(move || {
            let mut staged = cached_opt.filter(|p| p.is_file());
            let mut fallback: Option<String> = None;
            if staged.is_none() {
                if let Some(entry) = am_import::load_pending_sync_entries()
                    .into_iter()
                    .find(|e| e.id == entry_id_owned)
                {
                    if !entry.staged_path.trim().is_empty() {
                        let p = PathBuf::from(&entry.staged_path);
                        if p.is_file() {
                            staged = Some(p);
                        }
                    }
                    if !entry.source_track_id.trim().is_empty()
                        && !entry
                            .source_track_id
                            .starts_with(am_import::AM_PENDING_ID_PREFIX)
                    {
                        fallback = Some(entry.source_track_id);
                    }
                }
            }
            (staged, fallback)
        })
        .await
        .unwrap_or((None, None));
        if let Some(local_path) = staged_opt {
            let ext = local_path
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("m4a")
                .to_ascii_lowercase();
            let quality_label = if ext == "m4a" || ext == "flac" || ext == "wav" {
                "本地无损".to_string()
            } else {
                ext.to_ascii_uppercase()
            };
            let stream = crate::backends::ResolvedAudioStream {
                url: format!("file:///{}", local_path.to_string_lossy().replace('\\', "/")),
                file_ext: ext,
                quality_label,
                nominal_bitrate_kbps: 0,
                is_trial: false,
                referer: String::new(),
                cookie: None,
                ..Default::default()
            };
            return tokio::task::spawn_blocking(move || {
                native_player::start_playback_file_for_gen(
                    "am-pending",
                    queue_replace,
                    jump_index,
                    stream,
                    local_path,
                    expected_gen,
                )
            })
            .await
            .map_err(|e| e.to_string())?;
        }
        if let Some(src_id) = fallback_source_id {
            if src_id.starts_with("ne:") || src_id.starts_with("qq:") {
                let mut fb_track = track.clone();
                fb_track.id = src_id.clone();
                if src_id.starts_with("qq:") {
                    fb_track.catalog_id = None;
                }
                let fb_tag = if src_id.starts_with("ne:") {
                    "netease"
                } else {
                    "qqmusic"
                };
                return Box::pin(resolve_and_start_native_track(
                    fb_tag,
                    queue_replace,
                    jump_index,
                    &fb_track,
                    expected_gen,
                ))
                .await;
            }
        }
        return Err("本地待同步音频文件已移入 Apple Music，请点击同步刷新".to_string());
    }

    if backend_tag == "local"
        || track.id.starts_with("local:")
        || track.id.starts_with("webdav:")
        || track.id.starts_with("subsonic:")
    {
        let sources = runtime_ctx::local_sources_snapshot();
        let stream = local_media::resolve_track_stream(&sources, &track.id).await?;
        if let Some(eg) = expected_gen {
            if native_player::current_session_gen() != eg {
                return Err(native_player::DOWNLOAD_CANCELLED_ERR.to_string());
            }
        }
        if let Some(ref p) = stream.local_path {
            let path = PathBuf::from(p);
            return tokio::task::spawn_blocking(move || {
                native_player::start_playback_file_for_gen(
                    "local",
                    queue_replace,
                    jump_index,
                    stream,
                    path,
                    expected_gen,
                )
            })
            .await
            .map_err(|e| e.to_string())?;
        }
        if stream.use_range_stream {
            return tokio::task::spawn_blocking(move || {
                native_player::start_playback_range_stream_for_gen(
                    "local",
                    queue_replace,
                    jump_index,
                    stream,
                    expected_gen,
                )
            })
            .await
            .map_err(|e| e.to_string())?;
        }
        let local_path = native_player::download_stream_to_cache_keyed_for_gen(
            &stream,
            "local",
            &track.id,
            &stream.quality_label,
            expected_gen,
        )
        .await?;
        return tokio::task::spawn_blocking(move || {
            native_player::start_playback_file_for_gen(
                "local",
                queue_replace,
                jump_index,
                stream,
                local_path,
                expected_gen,
            )
        })
        .await
        .map_err(|e| e.to_string())?;
    }

    if backend_tag == "custom-source"
        || track.id.starts_with(crate::custom_sources::CUSTOM_TRACK_ID_PREFIX)
    {
        let q = runtime_ctx::custom_source_quality();
        let record =
            backends::TrackRecord::from_agent_track(track, backends::BackendId::CUSTOM_SOURCE);
        let req = backends::StreamResolveRequest {
            quality_hint: q.api_str().to_string(),
            cookie_or_token: None,
            allow_fallback: false,
        };
        let (_resolved_id, stream) = backends::resolve_stream_with_fallback(
            backends::BackendId::CUSTOM_SOURCE,
            &record,
            &req,
            &[],
        )
        .await?;
        if let Some(eg) = expected_gen {
            if native_player::current_session_gen() != eg {
                return Err(native_player::DOWNLOAD_CANCELLED_ERR.to_string());
            }
        }
        let cache_key = native_player::stream_cache_key_for(
            &stream,
            "custom-source",
            &track.id,
            q.api_str(),
        );
        if let Some(local_path) =
            tokio::task::spawn_blocking(move || native_player::find_cached_stream_for_key(cache_key))
                .await
                .ok()
                .flatten()
        {
            return tokio::task::spawn_blocking(move || {
                native_player::start_playback_file_for_gen(
                    "custom-source",
                    queue_replace,
                    jump_index,
                    stream,
                    local_path,
                    expected_gen,
                )
            })
            .await
            .map_err(|e| e.to_string())?;
        }
        let local_path = native_player::download_stream_to_cache_keyed_for_gen(
            &stream,
            "custom-source",
            &track.id,
            q.api_str(),
            expected_gen,
        )
        .await?;
        return tokio::task::spawn_blocking(move || {
            native_player::start_playback_file_for_gen(
                "custom-source",
                queue_replace,
                jump_index,
                stream,
                local_path,
                expected_gen,
            )
        })
        .await
        .map_err(|e| e.to_string())?;
    }

    if backend_tag == "bilibili" || track.id.starts_with("bili:") {
        let (ck, q, cdn_pref, prefer_dolby) = runtime_ctx::bili_stream_creds();
        let opts = bilibili_api::BiliStreamResolveOpts {
            quality: q,
            cdn_pref,
            prefer_dolby,
        };
        let stream = bilibili_api::resolve_audio_stream_with_opts(&track.id, ck.as_deref(), opts).await?;
        if let Some(eg) = expected_gen {
            if native_player::current_session_gen() != eg {
                return Err(native_player::DOWNLOAD_CANCELLED_ERR.to_string());
            }
        }
        return tokio::task::spawn_blocking(move || {
            native_player::start_playback_range_stream_for_gen(
                "bilibili",
                queue_replace,
                jump_index,
                stream,
                expected_gen,
            )
        })
        .await
        .map_err(|e| e.to_string())?;
    }

    let is_ne = backend_tag == "netease" || track.id.starts_with("ne:");
    let is_kg = backend_tag == "kugou" || track.id.starts_with("kg:");
    let (stream, quality_tag) = if is_ne {
        let (ck, q) = runtime_ctx::netease_stream_creds();
        let q_tag = format!("{q:?}");
        (
            netease_api::resolve_song_stream(&track.id, q, ck.as_deref()).await?,
            q_tag,
        )
    } else if is_kg {
        let (ck, q) = runtime_ctx::kugou_stream_creds();
        let q_tag = format!("{q:?}");
        (
            kugou_api::resolve_song_stream(
                &track.id,
                track.catalog_id.as_deref(),
                q,
                ck.as_deref(),
            )
            .await?,
            q_tag,
        )
    } else {
        let (ck, q) = runtime_ctx::qq_stream_creds();
        let q_tag = format!("{q:?}");
        (
            qq_api::resolve_song_stream(&track.id, track.catalog_id.as_deref(), q, ck.as_deref())
                .await?,
            q_tag,
        )
    };

    if let Some(eg) = expected_gen {
        if native_player::current_session_gen() != eg {
            return Err(native_player::DOWNLOAD_CANCELLED_ERR.to_string());
        }
    }

    let tag_str = if is_ne {
        "netease"
    } else if is_kg {
        "kugou"
    } else {
        "qqmusic"
    };

    // 1. Persistent keyed cache hit -> play the local file immediately (no audio download).
    let cache_key = native_player::stream_cache_key_for(&stream, tag_str, &track.id, &quality_tag);
    let cached_hit = tokio::task::spawn_blocking(move || native_player::find_cached_stream_for_key(cache_key))
        .await
        .ok()
        .flatten();
    if let Some(local_path) = cached_hit {
        let tag_s = tag_str.to_string();
        return tokio::task::spawn_blocking(move || {
            native_player::start_playback_file_for_gen(
                &tag_s,
                queue_replace,
                jump_index,
                stream,
                local_path,
                expected_gen,
            )
        })
        .await
        .map_err(|e| e.to_string())?;
    }

    // 2. Direct plaintext HTTP(S) audio -> progressive playback through the keep-alive range proxy
    //    (first block validated up front; every fetched block is written through to the keyed cache).
    //    Any setup failure keeps the blocking full-download fallback below.
    if native_player::is_progressive_stream_eligible(&stream) {
        match native_player::probe_progressive_stream(&stream, expected_gen).await {
            Ok(seed) => {
                let tag_s = tag_str.to_string();
                let stream_p = stream.clone();
                let queue_p = queue_replace.clone();
                let started = tokio::task::spawn_blocking(move || {
                    native_player::start_playback_progressive_for_gen(
                        &tag_s,
                        queue_p,
                        jump_index,
                        stream_p,
                        cache_key,
                        seed,
                        expected_gen,
                    )
                })
                .await
                .map_err(|e| e.to_string());
                match started {
                    Ok(Ok(snap)) => return Ok(snap),
                    Ok(Err(e)) if native_player::is_download_cancelled_err(&e) => return Err(e),
                    Ok(Err(_)) | Err(_) => {}
                }
            }
            Err(e) if native_player::is_download_cancelled_err(&e) => return Err(e),
            Err(_) => {}
        }
        if let Some(eg) = expected_gen {
            if native_player::current_session_gen() != eg {
                return Err(native_player::DOWNLOAD_CANCELLED_ERR.to_string());
            }
        }
    }

    let local_path = native_player::download_stream_to_cache_keyed_for_gen(
        &stream,
        tag_str,
        &track.id,
        &quality_tag,
        expected_gen,
    )
    .await?;
    let tag_s = tag_str.to_string();
    tokio::task::spawn_blocking(move || {
        native_player::start_playback_file_for_gen(
            &tag_s,
            queue_replace,
            jump_index,
            stream,
            local_path,
            expected_gen,
        )
    })
    .await
    .map_err(|e| e.to_string())?
}

pub(in crate::app_ui) async fn enrich_track_hls_and_meta(aid: &str, sf_primary: &str) {
    let mut sfs = vec![sf_primary.to_string()];
    for fb in ["cn", "us"] {
        if !sfs.iter().any(|s| s == fb) {
            sfs.push(fb.to_string());
        }
    }
    for sf in sfs {
        let path =
            format!("v1/catalog/{sf}/songs/{aid}?extend=extendedAssetUrls,audioTraits&l=zh-Hans-CN");
        let Ok(json) = am_api::fetch_am_api(path, None, None, Some(sf)).await else {
            continue;
        };
        let Some(item) = json.pointer("/data/0") else {
            continue;
        };
        if let Some(parsed) = parse_track_from_am_json(item, None, None) {
            if !parsed.audio_traits.is_empty() {
                am_agent::set_track_audio_traits(aid, parsed.audio_traits.clone());
            }
            am_agent::enrich_cached_track(
                aid,
                CachedTrackMeta {
                    title: parsed.name,
                    artist: parsed.artist_name,
                    album: parsed.album_name,
                    duration_sec: parsed.duration_sec,
                    artwork_url: parsed.artwork_url,
                    audio_quality: format_audio_traits_badge(&parsed.audio_traits),
                },
            );
        }
        if let Some(hls_url) = item
            .pointer("/attributes/extendedAssetUrls/enhancedHls")
            .and_then(Value::as_str)
        {
            if let Ok(m3u8) = am_api::fetch_enhanced_hls_manifest(hls_url).await {
                am_agent::set_track_hls_manifest(aid, m3u8);
            }
        }
        break;
    }
}

pub(in crate::app_ui) fn parse_media_cards_array(val: Option<&Value>, fallback_kind: &str) -> Vec<MediaCardItem> {
    let Some(arr) = val.and_then(Value::as_array) else {
        return Vec::new();
    };
    parse_media_cards_slice(arr, fallback_kind)
}

pub(in crate::app_ui) fn parse_media_cards_slice(arr: &[Value], fallback_kind: &str) -> Vec<MediaCardItem> {
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let Some(id) = item.get("id").and_then(Value::as_str) else {
            continue;
        };
        let item_type = item
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or(fallback_kind);
        if item_type == "library-playlist-folders" {
            continue;
        }
        let attrs = item.get("attributes").unwrap_or(item);
        if attrs.get("isFolder").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        let title = attrs
            .get("name")
            .and_then(Value::as_str)
            .or_else(|| {
                item.pointer("/relationships/catalog/data/0/attributes/name")
                    .and_then(Value::as_str)
            })
            .unwrap_or("未知标题")
            .to_string();
        let subtitle = attrs
            .get("artistName")
            .or_else(|| attrs.get("curatorName"))
            .or_else(|| {
                item.pointer("/relationships/catalog/data/0/attributes/curatorName")
            })
            .or_else(|| {
                item.pointer("/relationships/catalog/data/0/attributes/artistName")
            })
            .and_then(Value::as_str)
            .unwrap_or(if item_type == "artists" || item_type == "library-artists" {
                "艺人"
            } else if item_type == "library-playlists" {
                "资料库播放列表"
            } else {
                "Apple Music"
            })
            .to_string();
        let artwork_url = if is_artist_media_kind(item_type) {
            am_api::extract_artist_avatar_url(item, None, 600)
        } else {
            attrs
                .pointer("/artwork/url")
                .or_else(|| {
                    item.pointer("/relationships/catalog/data/0/attributes/artwork/url")
                })
                .and_then(Value::as_str)
                .map(|u| format_artwork_template(u, 360))
        };
        let badge = attrs
            .get("audioTraits")
            .and_then(Value::as_array)
            .and_then(|tr| {
                let v: Vec<String> = tr
                    .iter()
                    .filter_map(Value::as_str)
                    .map(|s| s.to_string())
                    .collect();
                format_audio_traits_badge(&v)
            });

        out.push(MediaCardItem {
            id: id.to_string(),
            kind: item_type.to_string(),
            title,
            subtitle,
            description: String::new(),
            artwork_url,
            badge,
            track_input: None,
        });
    }
    out
}

pub(in crate::app_ui) fn parse_artist_release_cards_slice(arr: &[Value]) -> Vec<MediaCardItem> {
    let mut out = Vec::with_capacity(arr.len());
    let mut seen_ids: HashSet<String> = HashSet::with_capacity(arr.len());
    for item in arr {
        let Some(id) = item.get("id").and_then(Value::as_str) else {
            continue;
        };
        if !seen_ids.insert(id.to_string()) {
            continue;
        }
        let item_type = item
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("albums");
        if item_type == "library-playlist-folders" {
            continue;
        }
        let attrs = item.get("attributes").unwrap_or(item);
        if attrs.get("isFolder").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        let title = attrs
            .get("name")
            .and_then(Value::as_str)
            .or_else(|| {
                item.pointer("/relationships/catalog/data/0/attributes/name")
                    .and_then(Value::as_str)
            })
            .unwrap_or("未知标题")
            .to_string();
        let subtitle = am_api::extract_release_year(item).unwrap_or_else(|| {
            attrs
                .get("artistName")
                .or_else(|| attrs.get("curatorName"))
                .or_else(|| {
                    item.pointer("/relationships/catalog/data/0/attributes/artistName")
                })
                .and_then(Value::as_str)
                .unwrap_or("Apple Music")
                .to_string()
        });
        let artwork_url = if is_artist_media_kind(item_type) {
            am_api::extract_artist_avatar_url(item, None, 600)
        } else {
            attrs
                .pointer("/artwork/url")
                .or_else(|| {
                    item.pointer("/relationships/catalog/data/0/attributes/artwork/url")
                })
                .and_then(Value::as_str)
                .map(|u| format_artwork_template(u, 360))
        };
        let badge = attrs
            .get("audioTraits")
            .and_then(Value::as_array)
            .and_then(|tr| {
                let v: Vec<String> = tr
                    .iter()
                    .filter_map(Value::as_str)
                    .map(|s| s.to_string())
                    .collect();
                format_audio_traits_badge(&v)
            });

        out.push(MediaCardItem {
            id: id.to_string(),
            kind: item_type.to_string(),
            title,
            subtitle,
            description: String::new(),
            artwork_url,
            badge,
            track_input: None,
        });
    }
    out
}

pub(in crate::app_ui) fn strip_html_tags(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut inside = false;
    for c in raw.chars() {
        match c {
            '<' => inside = true,
            '>' => inside = false,
            _ if !inside => out.push(c),
            _ => {}
        }
    }
    out.replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&quot;", "\"")
        .trim()
        .to_string()
}

pub(in crate::app_ui) fn format_dur(sec: f64) -> String {
    let s = sec.max(0.0).floor() as u64;
    format!("{}:{:02}", s / 60, s % 60)
}

/// Critically-damped 2nd-order smooth scroll integrator (`zeta = 1.0`, `omega = 21.5`).
/// Builds velocity smoothly without instantaneous jumps and settles with zero overshoot or steppiness!
pub(in crate::app_ui) fn step_critically_damped_scroll(pos: &mut f32, vel: &mut f32, target: f32, dt_sec: f32) {
    let dt = dt_sec.clamp(0.001, 0.05);
    if (*pos - target).abs() < 0.12 && vel.abs() < 0.8 {
        *pos = target;
        *vel = 0.0;
        return;
    }
    let steps = ((dt / 0.004).ceil() as usize).clamp(1, 16);
    let h = dt / (steps as f32);
    let omega = 21.5f32;
    let k = omega * omega;
    let c = 2.0 * omega;
    for _ in 0..steps {
        let err = *pos - target;
        let acc = -k * err - c * (*vel);
        *vel += acc * h;
        *pos += (*vel) * h;
    }
    if (*pos - target).abs() < 0.12 && vel.abs() < 0.8 {
        *pos = target;
        *vel = 0.0;
    }
}

pub(in crate::app_ui) fn fnv1a_hover_key(ns: &str, id: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in ns.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h ^= 0xff;
    h = h.wrapping_mul(0x0000_0100_0000_01b3);
    for b in id.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

pub(in crate::app_ui) fn read_clipboard_unicode_text() -> Option<String> {
    unsafe {
        use windows::Win32::System::DataExchange::{
            CloseClipboard, GetClipboardData, OpenClipboard,
        };
        use windows::Win32::System::Memory::{GlobalLock, GlobalUnlock};
        use windows::Win32::System::Ole::CF_UNICODETEXT;

        let mut opened = false;
        for _ in 0..6 {
            if OpenClipboard(None).is_ok() {
                opened = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(8));
        }
        if !opened {
            return None;
        }
        let mut res = None;
        if let Ok(hmem) = GetClipboardData(CF_UNICODETEXT.0 as u32) {
            let hglobal = windows::Win32::Foundation::HGLOBAL(hmem.0);
            let ptr = GlobalLock(hglobal) as *const u16;
            if !ptr.is_null() {
                let mut len = 0usize;
                while *ptr.add(len) != 0 && len < 65_536 {
                    len += 1;
                }
                res = Some(String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len)));
                let _ = GlobalUnlock(hglobal);
            }
        } else if let Ok(hmem) = GetClipboardData(1 /* CF_TEXT */) {
            let hglobal = windows::Win32::Foundation::HGLOBAL(hmem.0);
            let ptr = GlobalLock(hglobal) as *const u8;
            if !ptr.is_null() {
                let mut len = 0usize;
                while *ptr.add(len) != 0 && len < 65_536 {
                    len += 1;
                }
                res = Some(String::from_utf8_lossy(std::slice::from_raw_parts(ptr, len)).into_owned());
                let _ = GlobalUnlock(hglobal);
            }
        }
        let _ = CloseClipboard();
        res
    }
}

pub(in crate::app_ui) fn write_clipboard_unicode_text(text: &str) -> bool {
    unsafe {
        use windows::Win32::Foundation::{GlobalFree, HANDLE};
        use windows::Win32::System::DataExchange::{
            CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
        };
        use windows::Win32::System::Memory::{
            GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE,
        };
        use windows::Win32::System::Ole::CF_UNICODETEXT;

        let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        let bytes = wide.len() * std::mem::size_of::<u16>();
        let Ok(hmem) = GlobalAlloc(GMEM_MOVEABLE, bytes) else {
            return false;
        };
        let ptr = GlobalLock(hmem) as *mut u16;
        if ptr.is_null() {
            let _ = GlobalFree(Some(hmem));
            return false;
        }
        std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr, wide.len());
        let _ = GlobalUnlock(hmem);

        let mut opened = false;
        for _ in 0..6 {
            if OpenClipboard(None).is_ok() {
                opened = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(8));
        }
        if !opened {
            let _ = GlobalFree(Some(hmem));
            return false;
        }
        let _ = EmptyClipboard();
        let ok = SetClipboardData(CF_UNICODETEXT.0 as u32, Some(HANDLE(hmem.0))).is_ok();
        if !ok {
            let _ = GlobalFree(Some(hmem));
        }
        let _ = CloseClipboard();
        ok
    }
}

pub(in crate::app_ui) fn open_external_browser(url: &str) {
    let target_url = url.to_string();
    if let Err(err) = std::thread::Builder::new()
        .name("am-open-url".to_string())
        .spawn(move || {
            let _com = StaComGuard::init();
            unsafe {
                use windows::core::HSTRING;
                use windows::Win32::UI::Shell::ShellExecuteW;
                use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
                let op = HSTRING::from("open");
                let target = HSTRING::from(target_url);
                let _ = ShellExecuteW(None, &op, &target, None, None, SW_SHOWNORMAL);
            }
        })
    {
        crate::logger::warn(
            "ui",
            &format!("failed to spawn am-open-url thread: {err}"),
        );
    }
}

pub(in crate::app_ui) struct StaComGuard {
    pub(in crate::app_ui) initialized: bool,
}

impl StaComGuard {
    pub(in crate::app_ui) fn init() -> Self {
        let initialized = unsafe {
            windows::Win32::System::Com::CoInitializeEx(
                None,
                windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
            )
            .is_ok()
        };
        Self { initialized }
    }
}

impl Drop for StaComGuard {
    fn drop(&mut self) {
        if self.initialized {
            unsafe {
                windows::Win32::System::Com::CoUninitialize();
            }
        }
    }
}

pub(in crate::app_ui) fn restore_foreground_window_best_effort(hwnd_val: usize) {
    if hwnd_val != 0 {
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::SetForegroundWindow(
                windows::Win32::Foundation::HWND(hwnd_val as *mut std::ffi::c_void),
            );
        }
    }
}

pub(in crate::app_ui) fn ui_action_label(act: &UiAction) -> &'static str {
    match act {
        UiAction::SwallowClick => "SwallowClick",
        UiAction::WindowMinimize => "WindowMinimize",
        UiAction::WindowToggleMaximize => "WindowToggleMaximize",
        UiAction::WindowClose => "WindowClose",
        UiAction::ToggleFullscreen => "ToggleFullscreen",
        UiAction::ToggleMinimalMode => "ToggleMinimalMode",
        UiAction::ExitMinimalModeAndOpenLyrics => "ExitMinimalModeAndOpenLyrics",
        UiAction::Navigate(_) => "Navigate",
        UiAction::OpenContainerFromCard { .. } => "OpenContainerFromCard",
        UiAction::NavigateBack => "NavigateBack",
        UiAction::FocusSearch | UiAction::ClearSearch | UiAction::RunSearchQuery(_) => "Search",
        UiAction::PlayContainer { .. } => "PlayContainer",
        UiAction::PlayDetailTracks { .. } => "PlayDetailTracks",
        UiAction::PlayTrackList { .. } => "PlayTrackList",
        UiAction::PlaySingleTrack(_) => "PlaySingleTrack",
        UiAction::TogglePlayPause => "TogglePlayPause",
        UiAction::PrevTrack => "PrevTrack",
        UiAction::NextTrack => "NextTrack",
        UiAction::SeekRatio(_) | UiAction::ScrubMiniPlayerSeek(_) => "Seek",
        UiAction::SetVolumeRatio(_) | UiAction::ScrubPopoverVolume(_) => "SetVolume",
        UiAction::ToggleShuffleMode => "ToggleShuffleMode",
        UiAction::ToggleRepeatMode => "ToggleRepeatMode",
        UiAction::ToggleLyricsOverlay => "ToggleLyricsOverlay",
        UiAction::ToggleQueuePopover => "ToggleQueuePopover",
        UiAction::ToggleMorePopover => "ToggleMorePopover",
        UiAction::JumpQueueIndex(_) => "JumpQueueIndex",
        UiAction::RefreshCurrentView => "RefreshCurrentView",
        UiAction::RefreshPlaylistsManual => "RefreshPlaylistsManual",
        UiAction::ClearSourcePlaylistCacheAndRefresh => "ClearSourcePlaylistCacheAndRefresh",
        UiAction::RefreshCurrentDetail => "RefreshCurrentDetail",
        UiAction::OpenDownloadsFolder => "OpenDownloadsFolder",
        UiAction::OpenLogsFolder => "OpenLogsFolder",
        UiAction::RevealDownload(_) => "RevealDownload",
        UiAction::DeleteDownload(_) => "DeleteDownload",
        UiAction::SetAppLanguage(_) => "SetAppLanguage",
        UiAction::SetThemeMode(_) => "SetThemeMode",
        UiAction::SettingsJumpSection(_) => "SettingsJumpSection",
        UiAction::SettingsNavigateRoot => "SettingsNavigateRoot",
        UiAction::OpenSettingsSubpage(_) => "OpenSettingsSubpage",
        UiAction::ToggleSettingsDisclosure(_) => "ToggleSettingsDisclosure",
        UiAction::SetPlaybackBackend(_) => "SetPlaybackBackend",
        UiAction::SelectPluginBackend(_) => "SelectPluginBackend",
        UiAction::PluginInvokeMenuAction { .. } => "PluginInvokeMenuAction",
        UiAction::PluginSchemaAction { .. } => "PluginSchemaAction",
        UiAction::StartWebAmLogin => "StartWebAmLogin",
        UiAction::ToggleWebAmWindow => "ToggleWebAmWindow",
        UiAction::SyncWebAmToken => "SyncWebAmToken",
        UiAction::ShutdownWebAm => "ShutdownWebAm",
        UiAction::StartSpotifyLogin => "StartSpotifyLogin",
        UiAction::ToggleSpotifyWindow => "ToggleSpotifyWindow",
        UiAction::SyncSpotifyToken => "SyncSpotifyToken",
        UiAction::ShutdownSpotify => "ShutdownSpotify",
        UiAction::LogoutSpotify => "LogoutSpotify",
        UiAction::PickLocalFolder => "PickLocalFolder",
        UiAction::PickLyricsLibraryDir => "PickLyricsLibraryDir",
        UiAction::RemoveLyricsLibraryDir(_) => "RemoveLyricsLibraryDir",
        UiAction::PickLocalAudioFiles => "PickLocalAudioFiles",
        UiAction::SetLocalMusicSubTab(_) => "SetLocalMusicSubTab",
        UiAction::SetLocalMusicTab(_) => "SetLocalMusicTab",
        UiAction::SelectLocalMasterGroup { .. } => "SelectLocalMasterGroup",
        UiAction::PlayLocalVisibleTracks { .. } => "PlayLocalVisibleTracks",
        UiAction::OpenLocalVisibleTrackContextMenu { .. } => "OpenLocalVisibleTrackContextMenu",
        UiAction::CycleLocalSortColumn(_) | UiAction::SetLocalSortMode(_) => "LocalSortMode",
        UiAction::EnterLocalBatchMode
        | UiAction::ExitLocalBatchMode
        | UiAction::LocalBatchToggleTrack(_)
        | UiAction::LocalBatchToggleSelectAll
        | UiAction::LocalBatchPlaySelected
        | UiAction::LocalBatchQueueNextSelected
        | UiAction::LocalBatchTogglePlaylistMenu
        | UiAction::LocalBatchClosePlaylistMenu
        | UiAction::LocalBatchAddToPlaylist { .. }
        | UiAction::LocalBatchRemoveSelected => "LocalBatchAction",
        UiAction::PlayLocalMusicShuffled => "PlayLocalMusicShuffled",
        UiAction::FocusLocalFilter | UiAction::ClearLocalFilter => "LocalFilter",
        UiAction::ToggleLocalSourcesChips => "ToggleLocalSourcesChips",
        UiAction::ToggleLocalMoreMenu | UiAction::CloseLocalMoreMenu => "LocalMoreMenu",
        UiAction::BatchMatchLocalMetadata => "BatchMatchLocalMetadata",
        UiAction::OpenLocalFolderPickerModal
        | UiAction::CloseLocalFolderPickerModal
        | UiAction::ToggleLocalFolderModalEntry(_)
        | UiAction::AddFolderInLocalFolderModal
        | UiAction::ConfirmLocalFolderPickerModal => "LocalFolderPickerModal",
        UiAction::RevealLocalTrackInExplorer(_) => "RevealLocalTrackInExplorer",
        UiAction::StartQQQrLogin(_) | UiAction::CancelQQQrLogin => "QQQrLogin",
        UiAction::ToggleLyricsAutoHideTradZhTranslation => "ToggleLyricsAutoHideTradZhTranslation",
        UiAction::ToggleLyricsShowTranslation => "ToggleLyricsShowTranslation",
        UiAction::ToggleLyricsShowRomaji => "ToggleLyricsShowRomaji",
        UiAction::SetLyricsFontScale(_) | UiAction::ScrubLyricsFontScale(_) => "LyricsFontScale",
        UiAction::SetLyricsFontWeight(_) => "SetLyricsFontWeight",
        UiAction::ToggleLyricsFontItalic => "ToggleLyricsFontItalic",
        UiAction::ImportLyricsCustomFont => "ImportLyricsCustomFont",
        UiAction::ResetLyricsCustomFont => "ResetLyricsCustomFont",
        UiAction::ImportLyricsLatinCustomFont => "ImportLyricsLatinCustomFont",
        UiAction::ResetLyricsLatinCustomFont => "ResetLyricsLatinCustomFont",
        UiAction::ToggleLyricsLanguageFontPicker => "ToggleLyricsLanguageFontPicker",
        UiAction::ToggleAllLyricsLanguages => "ToggleAllLyricsLanguages",
        UiAction::FocusLyricsLanguageSearch => "FocusLyricsLanguageSearch",
        UiAction::SelectLyricsFontLanguage(_) => "SelectLyricsFontLanguage",
        UiAction::ImportLyricsLanguageCustomFont(_) => "ImportLyricsLanguageCustomFont",
        UiAction::ResetLyricsLanguageCustomFont(_) => "ResetLyricsLanguageCustomFont",
        UiAction::RescanLocalLibrary | UiAction::RescanLocalMedia => "RescanLocalLibrary",
        UiAction::SelectOutputDevice(_) | UiAction::SelectFollowSystemDefaultOutput => {
            "SelectOutputDevice"
        }
        UiAction::ToggleOutputDevicePopover | UiAction::CloseOutputDevicePopover => {
            "OutputDevicePopover"
        }
        UiAction::StartNetEaseHeartbeatMode { .. } => "StartNetEaseHeartbeatMode",
        UiAction::PlayNextTrack(_) => "PlayNextTrack",
        UiAction::AddTrackToPlaylist { .. } => "AddTrackToPlaylist",
        UiAction::OpenAmAutoAddFolder => "OpenAmAutoAddFolder",
        UiAction::UploadLocalFilesToAmLibrary => "UploadLocalFilesToAmLibrary",
        UiAction::SyncStagedFilesToAppleMusic | UiAction::SyncAmLibraryAndVerify { .. } => {
            "SyncAmLibrary"
        }
        UiAction::CancelAmLibrarySync => "CancelAmLibrarySync",
        UiAction::StartPlaylistTransfer => "StartPlaylistTransfer",
        UiAction::OpenPlaylistCardContextMenu { .. } => "OpenPlaylistCardContextMenu",
        UiAction::ExportCurrentDetailJson => "ExportCurrentDetailJson",
        UiAction::ExportPlaylistCardJson { .. } => "ExportPlaylistCardJson",
        UiAction::ImportTrackToAmLibrary { .. } => "ImportTrackToAmLibrary",
        UiAction::ImportLocalLyricsFromMenu => "ImportLocalLyricsFromMenu",
        UiAction::RematchLocalTrackCover(_) => "RematchLocalTrackCover",
        UiAction::RematchAllLocalCovers => "RematchAllLocalCovers",
        UiAction::RematchCurrentLyrics => "RematchCurrentLyrics",
        UiAction::RematchLocalTrackLyrics(_) => "RematchLocalTrackLyrics",
        UiAction::ToggleBinauralEnabled
        | UiAction::ToggleBinauralBypass
        | UiAction::SetBinauralPreset(_) => "BinauralConfig",
        UiAction::CheckForUpdates | UiAction::StartAutoUpdateNow => "Updater",
        UiAction::SetUiSurfaceStyle(_) => "SetUiSurfaceStyle",
        UiAction::SetFrostedGlassOpacity(_) | UiAction::ScrubFrostedGlassOpacity(_) => {
            "SetFrostedGlassOpacity"
        }
        UiAction::SetFrostedGlassResolution(_) | UiAction::ScrubFrostedGlassResolution(_) => {
            "SetFrostedGlassResolution"
        }
        UiAction::SetCustomBgMode(_)
        | UiAction::SetCustomBgColor(_)
        | UiAction::ToggleCustomBgGradient
        | UiAction::SetCustomBgGradientStop(_)
        | UiAction::ToggleCustomBgGradientMid
        | UiAction::SetCustomBgGradientAngle(_)
        | UiAction::ScrubCustomBgGradientAngle(_)
        | UiAction::ScrubCustomBgRed(_)
        | UiAction::ScrubCustomBgGreen(_)
        | UiAction::ScrubCustomBgBlue(_)
        | UiAction::ScrubCustomBgDim(_)
        | UiAction::ScrubCustomBgBlur(_)
        | UiAction::PickCustomBgFile
        | UiAction::ClearCustomBgFile => "CustomBackground",
        UiAction::ApplyThemePreset(_)
        | UiAction::SetActiveThemeRole(_)
        | UiAction::ResetCustomTheme
        | UiAction::SetThemeColor(..)
        | UiAction::ToggleThemeColorRgb(_)
        | UiAction::ScrubThemeColorChannel(..)
        | UiAction::ScrubLiquidGlassTintAlpha(_) => "ThemeColors",
        UiAction::DismissBanner => "DismissBanner",
        _ => "UiAction",
    }
}

pub(in crate::app_ui) fn pick_local_lyrics_file_dialog() -> Option<PathBuf> {
    unsafe {
        use windows::core::PWSTR;
        use windows::Win32::Foundation::HWND;
        use windows::Win32::UI::Controls::Dialogs::{
            GetOpenFileNameW, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR, OFN_PATHMUSTEXIST, OPENFILENAMEW,
        };

        let mut file_buf = [0u16; 520];
        let filter: Vec<u16> = "歌词文件 (*.ttml;*.lrc;*.yrc)\0*.ttml;*.lrc;*.yrc\0所有文件 (*.*)\0*.*\0\0"
            .encode_utf16()
            .collect();

        let mut ofn = OPENFILENAMEW {
            lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
            hwndOwner: HWND::default(),
            lpstrFilter: windows::core::PCWSTR(filter.as_ptr()),
            lpstrFile: PWSTR(file_buf.as_mut_ptr()),
            nMaxFile: file_buf.len() as u32,
            Flags: OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR,
            ..Default::default()
        };

        if GetOpenFileNameW(&mut ofn).as_bool() {
            let end = file_buf.iter().position(|&c| c == 0).unwrap_or(0);
            if end > 0 {
                return Some(PathBuf::from(String::from_utf16_lossy(&file_buf[..end])));
            }
        }
        None
    }
}

pub(in crate::app_ui) fn pick_custom_bg_file_dialog() -> Option<PathBuf> {
    unsafe {
        use windows::core::PWSTR;
        use windows::Win32::Foundation::HWND;
        use windows::Win32::UI::Controls::Dialogs::{
            GetOpenFileNameW, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR, OFN_PATHMUSTEXIST, OPENFILENAMEW,
        };

        let mut file_buf = [0u16; 1024];
        let filter: Vec<u16> = "背景图片、矢量与动态文件 (*.png;*.jpg;*.jpeg;*.bmp;*.webp;*.gif;*.svg;*.mp4;*.webm;*.mov;*.m4v;*.mkv;*.avi)\0*.png;*.jpg;*.jpeg;*.bmp;*.webp;*.gif;*.svg;*.mp4;*.webm;*.mov;*.m4v;*.mkv;*.avi\0图片与动图 (*.png;*.jpg;*.jpeg;*.bmp;*.webp;*.gif)\0*.png;*.jpg;*.jpeg;*.bmp;*.webp;*.gif\0矢量 SVG (*.svg)\0*.svg\0视频 (*.mp4;*.webm;*.mov;*.m4v;*.mkv;*.avi)\0*.mp4;*.webm;*.mov;*.m4v;*.mkv;*.avi\0所有文件 (*.*)\0*.*\0\0"
            .encode_utf16()
            .collect();

        let mut ofn = OPENFILENAMEW {
            lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
            hwndOwner: HWND::default(),
            lpstrFilter: windows::core::PCWSTR(filter.as_ptr()),
            lpstrFile: PWSTR(file_buf.as_mut_ptr()),
            nMaxFile: file_buf.len() as u32,
            Flags: OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR,
            ..Default::default()
        };

        if GetOpenFileNameW(&mut ofn).as_bool() {
            let end = file_buf.iter().position(|&c| c == 0).unwrap_or(0);
            if end > 0 {
                return Some(PathBuf::from(String::from_utf16_lossy(&file_buf[..end])));
            }
        }
        None
    }
}

pub(in crate::app_ui) fn pick_local_folder_dialog() -> Option<PathBuf> {
    unsafe {
        use windows::Win32::System::Com::{
            CoCreateInstance, CoTaskMemFree, CLSCTX_INPROC_SERVER,
        };
        use windows::Win32::UI::Shell::{
            FileOpenDialog, IFileOpenDialog, FOS_FORCEFILESYSTEM, FOS_PATHMUSTEXIST,
            FOS_PICKFOLDERS, SIGDN_FILESYSPATH,
        };

        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let mut opts = dialog.GetOptions().ok()?;
        opts |= FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST;
        dialog.SetOptions(opts).ok()?;
        dialog.Show(None).ok()?;
        let item = dialog.GetResult().ok()?;
        let pwstr = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path = pwstr.to_string().ok().map(PathBuf::from);
        CoTaskMemFree(Some(pwstr.0 as *const std::ffi::c_void));
        path
    }
}

pub(in crate::app_ui) fn pick_local_audio_files_dialog() -> Vec<PathBuf> {
    unsafe {
        use windows::core::PWSTR;
        use windows::Win32::Foundation::HWND;
        use windows::Win32::UI::Controls::Dialogs::{
            GetOpenFileNameW, OFN_ALLOWMULTISELECT, OFN_EXPLORER, OFN_FILEMUSTEXIST,
            OFN_NOCHANGEDIR, OFN_PATHMUSTEXIST, OPENFILENAMEW,
        };

        let mut file_buf = vec![0u16; 32_768];
        let filter: Vec<u16> =
            "音频文件 (*.flac;*.mp3;*.wav;*.m4a;*.aac;*.alac;*.mp4;*.ogg;*.opus;*.wma;*.m4b)\0*.flac;*.mp3;*.wav;*.m4a;*.aac;*.alac;*.mp4;*.ogg;*.opus;*.wma;*.m4b\0所有文件 (*.*)\0*.*\0\0"
                .encode_utf16()
                .collect();

        let mut ofn = OPENFILENAMEW {
            lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
            hwndOwner: HWND::default(),
            lpstrFilter: windows::core::PCWSTR(filter.as_ptr()),
            lpstrFile: PWSTR(file_buf.as_mut_ptr()),
            nMaxFile: file_buf.len() as u32,
            Flags: OFN_ALLOWMULTISELECT
                | OFN_EXPLORER
                | OFN_FILEMUSTEXIST
                | OFN_PATHMUSTEXIST
                | OFN_NOCHANGEDIR,
            ..Default::default()
        };

        if !GetOpenFileNameW(&mut ofn).as_bool() {
            return Vec::new();
        }

        let mut parts: Vec<String> = Vec::new();
        let mut start = 0usize;
        while start < file_buf.len() {
            let rel_end = file_buf[start..]
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(file_buf.len() - start);
            if rel_end == 0 {
                break;
            }
            parts.push(String::from_utf16_lossy(&file_buf[start..start + rel_end]));
            start += rel_end + 1;
        }
        if parts.is_empty() {
            Vec::new()
        } else if parts.len() == 1 {
            vec![PathBuf::from(&parts[0])]
        } else {
            let dir = PathBuf::from(&parts[0]);
            parts[1..].iter().map(|name| dir.join(name)).collect()
        }
    }
}

pub(in crate::app_ui) fn pick_am_upload_audio_files_dialog() -> Vec<PathBuf> {
    unsafe {
        use windows::core::PWSTR;
        use windows::Win32::Foundation::HWND;
        use windows::Win32::UI::Controls::Dialogs::{
            GetOpenFileNameW, OFN_ALLOWMULTISELECT, OFN_EXPLORER, OFN_FILEMUSTEXIST,
            OFN_NOCHANGEDIR, OFN_PATHMUSTEXIST, OPENFILENAMEW,
        };

        let mut file_buf = vec![0u16; 32_768];
        let filter: Vec<u16> =
            "音频文件 (*.flac;*.ncm;*.mp3;*.m4a;*.wav;*.aiff;*.alac)\0*.flac;*.ncm;*.mp3;*.m4a;*.wav;*.aif;*.aiff;*.alac\0所有文件 (*.*)\0*.*\0\0"
                .encode_utf16()
                .collect();

        let mut ofn = OPENFILENAMEW {
            lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
            hwndOwner: HWND::default(),
            lpstrFilter: windows::core::PCWSTR(filter.as_ptr()),
            lpstrFile: PWSTR(file_buf.as_mut_ptr()),
            nMaxFile: file_buf.len() as u32,
            Flags: OFN_FILEMUSTEXIST
                | OFN_PATHMUSTEXIST
                | OFN_NOCHANGEDIR
                | OFN_ALLOWMULTISELECT
                | OFN_EXPLORER,
            ..Default::default()
        };

        if !GetOpenFileNameW(&mut ofn).as_bool() {
            return Vec::new();
        }

        let mut parts: Vec<String> = Vec::new();
        let mut pos = 0usize;
        while pos < file_buf.len() {
            let rel_end = file_buf[pos..]
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(file_buf.len() - pos);
            if rel_end == 0 {
                break;
            }
            parts.push(String::from_utf16_lossy(&file_buf[pos..pos + rel_end]));
            pos += rel_end + 1;
        }
        if parts.is_empty() {
            Vec::new()
        } else if parts.len() == 1 {
            vec![PathBuf::from(&parts[0])]
        } else {
            let dir = PathBuf::from(&parts[0]);
            parts[1..].iter().map(|name| dir.join(name)).collect()
        }
    }
}

pub(in crate::app_ui) fn infer_nas_source_name(kind: LocalSourceKind, path_or_url: &str) -> String {
    let trimmed = path_or_url.trim().trim_end_matches(&['/', '\\'][..]);
    if let Ok(parsed) = url::Url::parse(trimmed) {
        if let Some(host) = parsed.host_str() {
            let tail = parsed
                .path_segments()
                .and_then(|mut segs| segs.rfind(|s| !s.is_empty()))
                .unwrap_or("");
            if !tail.is_empty() {
                return format!("{} · {host}/{tail}", kind.label());
            }
            return format!("{} · {host}", kind.label());
        }
    }
    let last = trimmed
        .rsplit(&['\\', '/'][..])
        .find(|s| !s.is_empty())
        .unwrap_or(trimmed);
    if last.is_empty() {
        kind.label().to_string()
    } else {
        last.to_string()
    }
}

pub(in crate::app_ui) fn is_direct_song_kind(kind: &str) -> bool {
    matches!(
        kind,
        "songs"
            | "ne-song"
            | "qq-song"
            | "kg-song"
            | "local-song"
            | "bili-song"
            | "sp-song"
            | "sp-track"
    )
}

pub(in crate::app_ui) fn resolve_section_tracks(s: &HomeSection) -> Vec<AgentTrackInput> {
    if !s.tracks.is_empty() {
        return s.tracks.clone();
    }
    s.items
        .iter()
        .filter_map(|c| {
            c.track_input.clone().or_else(|| {
                is_direct_song_kind(c.kind.as_str()).then(|| AgentTrackInput {
                    id: c.id.clone(),
                    catalog_id: None,
                    kind: Some(c.kind.clone()),
                    name: c.title.clone(),
                    artist_name: c.subtitle.clone(),
                    album_name: String::new(),
                    duration_sec: 0.0,
                    artwork_url: c.artwork_url.clone(),
                    audio_traits: Vec::new(),
                })
            })
        })
        .collect()
}

pub(in crate::app_ui) fn platform_card_to_media_card(c: PlatformCard) -> MediaCardItem {
    MediaCardItem {
        id: c.id,
        kind: c.kind,
        title: c.title,
        subtitle: c.subtitle,
        description: c.description,
        artwork_url: c.artwork_url,
        badge: c.badge,
        track_input: c.track_input,
    }
}

#[allow(dead_code)]
pub(in crate::app_ui) fn platform_detail_to_container(det: PlatformDetail) -> ContainerDetailData {
    ContainerDetailData {
        id: det.id,
        kind: det.kind,
        title: det.title,
        subtitle: det.subtitle,
        description: det.description,
        artwork_url: det.artwork_url,
        motion_video_url: det.motion_video_url,
        tracks: det.tracks,
        related_albums: det
            .related_cards
            .into_iter()
            .map(platform_card_to_media_card)
            .collect(),
        release_sections: det
            .release_sections
            .into_iter()
            .map(|s: PlatformReleaseSection| ArtistReleaseSection {
                key: s.key,
                title: s.title,
                items: s.items.into_iter().map(platform_card_to_media_card).collect(),
            })
            .collect(),
    }
}

pub(in crate::app_ui) fn local_card_to_media_card(c: local_media::LocalCard) -> MediaCardItem {
    MediaCardItem {
        id: c.id,
        kind: c.kind,
        title: c.title,
        subtitle: c.subtitle,
        description: c.description,
        artwork_url: c.artwork_url,
        badge: c.badge,
        track_input: c.track_input,
    }
}

pub(in crate::app_ui) fn local_detail_to_container(det: local_media::LocalDetail) -> ContainerDetailData {
    ContainerDetailData {
        id: det.id,
        kind: det.kind,
        title: det.title,
        subtitle: det.subtitle,
        description: det.description,
        artwork_url: det.artwork_url,
        motion_video_url: None,
        tracks: det.tracks,
        related_albums: det
            .related_albums
            .into_iter()
            .map(local_card_to_media_card)
            .collect(),
        release_sections: Vec::new(),
    }
}

pub(in crate::app_ui) fn bili_card_to_media_card(c: bilibili_api::BiliCard) -> MediaCardItem {
    MediaCardItem {
        id: c.id,
        kind: c.kind,
        title: c.title,
        subtitle: c.subtitle,
        description: c.description,
        artwork_url: c.artwork_url,
        badge: c.badge,
        track_input: c.track_input,
    }
}

pub(in crate::app_ui) fn build_bili_sidebar_playlists(
    favs: impl IntoIterator<Item = bilibili_api::BiliCard>,
) -> Vec<MediaCardItem> {
    let mut cards: Vec<MediaCardItem> = vec![MediaCardItem {
        id: "toview".to_string(),
        kind: "bili-toview".to_string(),
        title: "稍后再看".to_string(),
        subtitle: "B 站稍后再看列表".to_string(),
        description: String::new(),
        artwork_url: None,
        badge: Some("稍后再看".to_string()),
        track_input: None,
    }];
    cards.extend(
        favs.into_iter()
            .filter(|c| c.kind != "bili-history")
            .map(bili_card_to_media_card),
    );
    cards
}

pub(in crate::app_ui) fn spotify_card_to_media_card(c: spotify_api::SpotifyCard) -> MediaCardItem {
    MediaCardItem {
        id: c.id,
        kind: c.kind,
        title: c.title,
        subtitle: c.subtitle,
        description: c.description,
        artwork_url: c.artwork_url,
        badge: c.badge,
        track_input: c.track_input,
    }
}

pub(in crate::app_ui) fn build_spotify_radio_shelf(tracks: &[AgentTrackInput]) -> EditorialShelf {
    let items = tracks
        .iter()
        .take(24)
        .map(|t| am_api::EditorialItem {
            id: t.id.clone(),
            kind: "sp-song".to_string(),
            play_kind: "sp-song".to_string(),
            title: t.name.clone(),
            subtitle: if t.artist_name.is_empty() {
                t.album_name.clone()
            } else {
                t.artist_name.clone()
            },
            badge: String::new(),
            artwork_url: t.artwork_url.clone().unwrap_or_default(),
            motion_video_url: None,
            motion_tall_video_url: None,
            storefront: String::new(),
        })
        .collect();
    EditorialShelf {
        title: "Spotify · 随心听".to_string(),
        subtitle: String::new(),
        kind: EditorialShelfKind::TrackGrid,
        items,
    }
}

pub(in crate::app_ui) fn extract_cards_from_shelves(shelves: &[EditorialShelf], limit: usize) -> Vec<MediaCardItem> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for sh in shelves {
        for it in &sh.items {
            if out.len() >= limit {
                return out;
            }
            if it.id.is_empty() || !seen.insert((it.play_kind.clone(), it.id.clone())) {
                continue;
            }
            out.push(MediaCardItem {
                id: it.id.clone(),
                kind: it.play_kind.clone(),
                title: it.title.clone(),
                subtitle: it.subtitle.clone(),
                description: String::new(),
                artwork_url: (!it.artwork_url.is_empty()).then(|| it.artwork_url.clone()),
                badge: (!it.badge.is_empty()).then(|| it.badge.clone()),
                track_input: None,
            });
        }
    }
    out
}

pub(in crate::app_ui) fn build_local_radio_shelf(tracks: &[AgentTrackInput]) -> EditorialShelf {
    let items = tracks
        .iter()
        .take(24)
        .map(|t| am_api::EditorialItem {
            id: t.id.clone(),
            kind: "local-song".to_string(),
            play_kind: "local-song".to_string(),
            title: t.name.clone(),
            subtitle: if t.artist_name.is_empty() {
                t.album_name.clone()
            } else {
                t.artist_name.clone()
            },
            badge: String::new(),
            artwork_url: t.artwork_url.clone().unwrap_or_default(),
            motion_video_url: None,
            motion_tall_video_url: None,
            storefront: String::new(),
        })
        .collect();
    EditorialShelf {
        title: "本地随机漫游".to_string(),
        subtitle: String::new(),
        kind: EditorialShelfKind::TrackGrid,
        items,
    }
}

/// Builds the Bilibili Radio page shelves & station cards using each station's OWN resolved
/// cover URL from `station_covers` (never assigning unrelated shelf/track artwork by index!).
pub(in crate::app_ui) fn build_bili_radio_payload_with_covers(
    tracks: &[AgentTrackInput],
    station_covers: &HashMap<String, String>,
) -> (Vec<EditorialShelf>, Vec<MediaCardItem>) {
    let station_specs: Vec<bilibili_api::BiliRadioStationSpec> = bilibili_api::list_bili_radio_stations()
        .iter()
        .copied()
        .filter(|s| !s.is_music || s.id == bilibili_api::BILI_MILLION_STUDIO_ID)
        .collect();

    let channel_items: Vec<am_api::EditorialItem> = station_specs
        .iter()
        .map(|spec| {
            let cover = station_covers
                .get(spec.id)
                .and_then(|u| bilibili_api::normalize_bili_cover_url(Some(u)))
                .unwrap_or_default();
            let item_kind = if spec.id == bilibili_api::BILI_MILLION_STUDIO_ID {
                bilibili_api::BILI_HIRES_KIND
            } else {
                "bili-channel"
            };
            am_api::EditorialItem {
                id: spec.id.to_string(),
                kind: item_kind.to_string(),
                play_kind: item_kind.to_string(),
                title: spec.title.to_string(),
                subtitle: spec.subtitle.to_string(),
                badge: spec.badge.to_string(),
                artwork_url: cover,
                motion_video_url: None,
                motion_tall_video_url: None,
                storefront: String::new(),
            }
        })
        .collect();
    let cards: Vec<MediaCardItem> = station_specs
        .iter()
        .map(|spec| {
            let cover = station_covers
                .get(spec.id)
                .and_then(|u| bilibili_api::normalize_bili_cover_url(Some(u)));
            let item_kind = if spec.id == bilibili_api::BILI_MILLION_STUDIO_ID {
                bilibili_api::BILI_HIRES_KIND
            } else {
                "bili-channel"
            };
            MediaCardItem {
                id: spec.id.to_string(),
                kind: item_kind.to_string(),
                title: spec.title.to_string(),
                subtitle: spec.subtitle.to_string(),
                description: String::new(),
                artwork_url: cover,
                badge: Some(spec.badge.to_string()),
                track_input: None,
            }
        })
        .collect();
    let mut shelves = vec![EditorialShelf {
        title: "百万录音棚与场景声音电台".to_string(),
        subtitle: "JLRS-jayfm 百万录音棚 · 助眠 ASMR · 白噪音 · 深夜电台".to_string(),
        kind: EditorialShelfKind::RadioStationRow,
        items: channel_items,
    }];
    if !tracks.is_empty() {
        let track_items = tracks
            .iter()
            .take(24)
            .map(|t| am_api::EditorialItem {
                id: t.id.clone(),
                kind: "bili-song".to_string(),
                play_kind: "bili-song".to_string(),
                title: t.name.clone(),
                subtitle: t.artist_name.clone(),
                badge: String::new(),
                artwork_url: t.artwork_url.clone().unwrap_or_default(),
                motion_video_url: None,
                motion_tall_video_url: None,
                storefront: String::new(),
            })
            .collect();
        shelves.push(EditorialShelf {
            title: "为你推荐的助眠与电台音频".to_string(),
            subtitle: String::new(),
            kind: EditorialShelfKind::TrackGrid,
            items: track_items,
        });
    }
    (shelves, cards)
}

/// Evaluates target opacity (`0.0` or `1.0`) for the auto-hiding Visualizer HUD (top chrome,
/// style switcher bar, bottom mini player, and docked sidebar in windowed non-instrument mode).
/// - In Visualizer fullscreen (`viz_fullscreen == true`), honors `reduce_motion` by still
///   auto-hiding on idle (caller snaps alpha cleanly to the returned target instead of animating).
/// - Mouse movement reveals HUD (`idle_sec < 2.8`), edge proximity holds up to `6.0s`, and
///   popovers / mouse-down keep HUD pinned (`force_visible == true`).
pub fn eval_visualizer_hud_target(
    win_h: f32,
    mouse_pos: (f32, f32),
    idle_sec: f32,
    viz_fullscreen: bool,
    sidebar_visible: bool,
    reduce_motion: bool,
    force_visible: bool,
) -> f32 {
    if force_visible || (reduce_motion && !viz_fullscreen) {
        return 1.0;
    }
    let near_edges = mouse_pos.0 >= 0.0
        && mouse_pos.1 >= 0.0
        && (mouse_pos.1 < 146.0
            || mouse_pos.1 > (win_h - 110.0).max(0.0)
            || (!viz_fullscreen && sidebar_visible && mouse_pos.0 < Theme::SIDEBAR_WIDTH + 16.0));
    if idle_sec < 2.8 || (near_edges && idle_sec < 6.0) {
        1.0
    } else {
        0.0
    }
}
