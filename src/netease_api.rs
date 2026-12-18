use crate::am_agent::AgentTrackInput;
use crate::am_api::{EditorialItem, EditorialShelf, EditorialShelfKind};
use crate::backends::{
    HomePageData, HomeSection, HomeSectionLayout, LibraryTabKind, NetEaseQrState, NetEaseQuality,
    PlatformCard, PlatformDetail, PlatformReleaseSection, PlayHistoryBundle, PlayHistoryEntry,
    PlayRecordPeriod, PlayReportEvent, ResolvedAudioStream, ShelfMoreTarget,
};
use crate::lyrics::{self, ParsedLyrics};
use base64::{engine::general_purpose, Engine as _};
use once_cell::sync::Lazy;
use qrcode::{Color as QrColor, QrCode};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const NE_REFERER: &str = "https://music.163.com/";
const NE_BASE_COOKIE: &str = "os=pc; appver=3.1.17.204416; channel=netease";
const NE_EAPI_PRIMARY: &str = "https://interfacepc.music.163.com";
const NE_EAPI_FALLBACK: &str = "https://interface.music.163.com";

static NE_EAPI_REQ_SEQ: AtomicU32 = AtomicU32::new(1);

/// Maximum song IDs sent per `/api/v3/song/detail` POST chunk.
pub const NE_SONG_DETAIL_CHUNK_SIZE: usize = 300;
/// Safe upper cap on tracks hydrated for a single NetEase playlist or batch request.
pub const NE_PLAYLIST_MAX_TRACKS: usize = 5000;
/// Inline tracks requested from `/api/v6/playlist/detail` before hydrating remaining `trackIds`.
const NE_PLAYLIST_INLINE_N: usize = 1000;
/// Bounded concurrency for `/api/v3/song/detail` chunk waves.
const NE_SONG_DETAIL_CONCURRENCY: usize = 3;
/// Fallback sub-chunk size if a full 300-ID `/api/v3/song/detail` chunk is rejected or times out.
const NE_SONG_DETAIL_FALLBACK_CHUNK_SIZE: usize = 100;
/// Known NetEase generic disc placeholder image ID returned by legacy/unhydrated song nodes.
const NE_PLACEHOLDER_PIC_ID: &str = "5639395138885805";

static NE_HTTP: Lazy<crate::http_client::ProxyAwareClient> =
    Lazy::new(crate::http_client::ProxyAwareClient::browser_api);

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct NetEaseAccountInfo {
    pub logged_in: bool,
    pub uid: u64,
    pub nickname: String,
    pub vip_type: i64,
    #[serde(default)]
    pub vip_level: i64,
    #[serde(default)]
    pub vip_label: String,
    #[serde(default)]
    pub is_vip: bool,
    pub message: String,
}

#[derive(Clone, Debug, Default)]
pub struct NetEaseCard {
    pub id: String,
    pub kind: String, // "ne-playlist", "ne-album", "ne-artist", "ne-daily", "ne-station"
    pub title: String,
    pub subtitle: String,
    pub description: String,
    pub artwork_url: Option<String>,
    pub badge: Option<String>,
    pub track_input: Option<AgentTrackInput>,
}

impl NetEaseCard {
    pub fn to_platform_card(&self) -> PlatformCard {
        PlatformCard {
            id: self.id.clone(),
            kind: self.kind.clone(),
            title: self.title.clone(),
            subtitle: self.subtitle.clone(),
            description: self.description.clone(),
            artwork_url: self.artwork_url.clone(),
            badge: self.badge.clone(),
            track_input: self.track_input.clone(),
            play_count: None,
            item_count: None,
            motion_video_url: None,
            motion_tall_video_url: None,
        }
    }

    pub fn from_platform_card(c: &PlatformCard) -> Self {
        Self {
            id: c.id.clone(),
            kind: c.kind.clone(),
            title: c.title.clone(),
            subtitle: c.subtitle.clone(),
            description: c.description.clone(),
            artwork_url: c.artwork_url.clone(),
            badge: c.badge.clone(),
            track_input: c.track_input.clone(),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct NetEaseDetail {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub subtitle: String,
    pub description: String,
    pub artwork_url: Option<String>,
    pub tracks: Vec<AgentTrackInput>,
    pub related_albums: Vec<NetEaseCard>,
    pub release_sections: Vec<PlatformReleaseSection>,
    pub creator_name: Option<String>,
    pub creator_id: Option<String>,
    pub creator_kind: Option<String>,
    pub extra_tags: Vec<String>,
    pub is_subscribed: Option<bool>,
    pub total_track_count: Option<usize>,
}

impl NetEaseDetail {
    pub fn to_platform_detail(&self) -> PlatformDetail {
        PlatformDetail {
            id: self.id.clone(),
            kind: self.kind.clone(),
            title: self.title.clone(),
            subtitle: self.subtitle.clone(),
            description: self.description.clone(),
            artwork_url: self.artwork_url.clone(),
            motion_video_url: None,
            tracks: self.tracks.clone(),
            related_cards: self
                .related_albums
                .iter()
                .map(NetEaseCard::to_platform_card)
                .collect(),
            release_sections: self.release_sections.clone(),
            creator_name: self.creator_name.clone(),
            creator_id: self.creator_id.clone(),
            creator_kind: self.creator_kind.clone(),
            extra_tags: self.extra_tags.clone(),
            initial_track_index: None,
            total_track_count: self.total_track_count.or(Some(self.tracks.len())),
            is_subscribed: self.is_subscribed,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct NetEaseHomeBundle {
    pub shelves: Vec<EditorialShelf>,
    pub browse_shelves: Vec<EditorialShelf>,
    pub playlists: Vec<NetEaseCard>,
    pub albums: Vec<NetEaseCard>,
    pub songs: Vec<AgentTrackInput>,
    pub home_data: HomePageData,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct NetEaseDailySong {
    pub track: AgentTrackInput,
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct NetEaseUserPlaylists {
    pub liked: Option<PlatformCard>,
    pub created: Vec<PlatformCard>,
    pub subscribed: Vec<PlatformCard>,
}

#[derive(Clone, Debug)]
pub struct NetEaseQrPollResult {
    pub code: i64,
    pub message: String,
    pub cookie: Option<String>,
}

/// Returns true if the cookie string contains a non-empty `MUSIC_U=` credential.
pub fn has_music_u_cookie(cookie: &str) -> bool {
    for seg in cookie.split(';') {
        if let Some(val) = seg.trim().strip_prefix("MUSIC_U=") {
            if !val.trim().is_empty() {
                return true;
            }
        }
    }
    false
}

/// Normalizes ANY pasted NetEase cookie format into canonical `"MUSIC_U=<val>"` (plus optional
/// `"; __csrf=<val>"`), returning an empty string if no valid `MUSIC_U` credential is present.
/// Supports:
/// - Full browser cookie strings (`foo=1; MUSIC_U=...; __csrf=...`)
/// - DevTools Request/Response Headers (`Cookie: MUSIC_U=...`, multi-line `Set-Cookie: MUSIC_U=...`)
/// - DevTools Cookie table copy (`MUSIC_U\t<value>` or `MUSIC_U: <value>`)
/// - Bare `MUSIC_U` token values (>= 40 chars without whitespace or `=`)
pub fn normalize_netease_cookie(raw: &str) -> String {
    let trimmed = raw
        .trim()
        .trim_matches(|c| c == '"' || c == '\'' || c == '`')
        .trim();
    if trimmed.is_empty() {
        return String::new();
    }

    let mut music_u = String::new();
    let mut csrf = String::new();

    for line in trimmed.lines() {
        let mut l = line.trim();
        if l.is_empty() {
            continue;
        }
        // Strip leading `Cookie:` or `Set-Cookie:` header prefix (case-insensitive)
        let low = l.to_ascii_lowercase();
        if low.starts_with("set-cookie:") {
            l = l[11..].trim();
        } else if low.starts_with("cookie:") {
            l = l[7..].trim();
        }

        // Handle DevTools Application -> Cookies row copy: `MUSIC_U\t<value>\t.music.163.com...`
        if l.contains('\t') {
            let cols: Vec<&str> = l.split('\t').map(str::trim).filter(|s| !s.is_empty()).collect();
            if cols.len() >= 2 {
                if cols[0].eq_ignore_ascii_case("MUSIC_U") && !cols[1].is_empty() {
                    music_u = cols[1].trim_matches('"').to_string();
                    continue;
                }
                if cols[0].eq_ignore_ascii_case("__csrf") && !cols[1].is_empty() {
                    csrf = cols[1].trim_matches('"').to_string();
                    continue;
                }
            }
        }

        // Handle `MUSIC_U: <value>` colon format
        if let Some((k, v)) = l.split_once(':') {
            let kt = k.trim();
            let vt = v.trim().split(';').next().unwrap_or("").trim().trim_matches('"');
            if kt.eq_ignore_ascii_case("MUSIC_U") && !vt.is_empty() && !vt.contains('=') {
                music_u = vt.to_string();
                continue;
            }
            if kt.eq_ignore_ascii_case("__csrf") && !vt.is_empty() && !vt.contains('=') {
                csrf = vt.to_string();
                continue;
            }
        }

        for seg in l.split(';') {
            let mut s = seg.trim();
            let slow = s.to_ascii_lowercase();
            if slow.starts_with("set-cookie:") {
                s = s[11..].trim();
            } else if slow.starts_with("cookie:") {
                s = s[7..].trim();
            }
            if let Some((k, v)) = s.split_once('=') {
                let kt = k.trim();
                let vt = v.trim().trim_matches('"').trim();
                if kt.eq_ignore_ascii_case("MUSIC_U") && !vt.is_empty() {
                    music_u = vt.to_string();
                } else if kt.eq_ignore_ascii_case("__csrf") && !vt.is_empty() {
                    csrf = vt.to_string();
                }
            }
        }
    }

    if !music_u.is_empty() {
        return if csrf.is_empty() {
            format!("MUSIC_U={music_u}")
        } else {
            format!("MUSIC_U={music_u}; __csrf={csrf}")
        };
    }

    // Bare MUSIC_U value pasted directly without `MUSIC_U=` prefix
    if trimmed.len() >= 40
        && !trimmed.contains(char::is_whitespace)
        && !trimmed.contains('=')
        && !trimmed.contains(':')
        && !trimmed.contains('/')
        && trimmed
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '+' | '~'))
    {
        return format!("MUSIC_U={trimmed}");
    }

    String::new()
}

pub fn build_cookie_header(user_cookie: Option<&str>) -> String {
    match user_cookie.map(str::trim).filter(|s| !s.is_empty()) {
        Some(c) => format!("{NE_BASE_COOKIE}; {c}"),
        None => NE_BASE_COOKIE.to_string(),
    }
}

pub fn strip_ne_id(raw: &str) -> String {
    let t = raw.trim();
    t.strip_prefix("ne:")
        .or_else(|| t.strip_prefix("ne-song:"))
        .or_else(|| t.strip_prefix("ne-playlist:"))
        .or_else(|| t.strip_prefix("ne-album:"))
        .or_else(|| t.strip_prefix("ne-artist:"))
        .unwrap_or(t)
        .trim()
        .to_string()
}

pub fn is_valid_iso_date(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() != 10
        || b[4] != b'-'
        || b[7] != b'-'
        || !b[..4].iter().all(u8::is_ascii_digit)
        || !b[5..7].iter().all(u8::is_ascii_digit)
        || !b[8..10].iter().all(u8::is_ascii_digit)
    {
        return false;
    }
    let month = (b[5] - b'0') * 10 + (b[6] - b'0');
    let day = (b[8] - b'0') * 10 + (b[9] - b'0');
    (1..=12).contains(&month) && (1..=31).contains(&day)
}

fn is_valid_ne_numeric_id(id: &str) -> bool {
    !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit())
}

pub fn is_netease_placeholder_cover(url: &str) -> bool {
    let u = url.trim();
    u.is_empty() || u.contains(NE_PLACEHOLDER_PIC_ID)
}

fn upgrade_https_cover(url: &str, dim: u32) -> String {
    let u = url.trim();
    if u.is_empty() {
        return String::new();
    }
    let https = if let Some(rest) = u.strip_prefix("https://") {
        if rest.trim().is_empty() {
            return String::new();
        }
        u.to_string()
    } else if let Some(rest) = u.strip_prefix("http://") {
        if rest.trim().is_empty() {
            return String::new();
        }
        format!("https://{rest}")
    } else if let Some(rest) = u.strip_prefix("//") {
        if rest.trim().is_empty() {
            return String::new();
        }
        format!("https://{rest}")
    } else {
        return String::new();
    };
    if https.contains('?') {
        https
    } else {
        format!("{https}?param={dim}y{dim}")
    }
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Computes the canonical NetEase CDN cover URL from a numeric `pic_str` / `pic` ID
/// when an API song payload omits `al.picUrl`.
pub fn cover_url_from_pic_id(pic_id: &str, dim: u32) -> Option<String> {
    let pid = pic_id.trim();
    if pid.is_empty()
        || pid == "0"
        || pid == NE_PLACEHOLDER_PIC_ID
        || !pid.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    const MAGIC: &[u8] = b"3go8&$8*3*3h0k(2)2";
    let xored: Vec<u8> = pid
        .as_bytes()
        .iter()
        .enumerate()
        .map(|(i, &b)| b ^ MAGIC[i % MAGIC.len()])
        .collect();
    let md5_hex = crate::listen_together::md5_hex(&xored);
    let hex_bytes = md5_hex.as_bytes();
    if hex_bytes.len() != 32 {
        return None;
    }
    let mut digest = [0u8; 16];
    for i in 0..16 {
        let hi = hex_nibble(hex_bytes[i * 2])?;
        let lo = hex_nibble(hex_bytes[i * 2 + 1])?;
        digest[i] = (hi << 4) | lo;
    }
    let enc = general_purpose::STANDARD
        .encode(digest)
        .replace('/', "_")
        .replace('+', "-");
    Some(format!(
        "https://p1.music.126.net/{enc}/{pid}.jpg?param={dim}y{dim}"
    ))
}

fn extract_positive_i64(v: &Value) -> Option<i64> {
    v.as_i64()
        .or_else(|| v.as_u64().and_then(|u| i64::try_from(u).ok()))
        .or_else(|| v.as_str().and_then(|s| s.trim().parse::<i64>().ok()))
        .filter(|&id| id > 0)
}

fn non_placeholder_cover_url(raw: Option<&str>, dim: u32) -> Option<String> {
    let s = raw?.trim();
    if is_netease_placeholder_cover(s) {
        return None;
    }
    let upgraded = upgrade_https_cover(s, dim);
    if upgraded.is_empty() {
        None
    } else {
        Some(upgraded)
    }
}

fn track_numeric_id(tr: &AgentTrackInput) -> Option<i64> {
    strip_ne_id(&tr.id)
        .parse::<i64>()
        .ok()
        .filter(|&id| id > 0)
        .or_else(|| {
            tr.catalog_id
                .as_deref()
                .and_then(|s| strip_ne_id(s).parse::<i64>().ok())
                .filter(|&id| id > 0)
        })
}

fn format_play_count(n: u64) -> String {
    if n >= 100_000_000 {
        format!("{:.1}亿次播放", n as f64 / 100_000_000.0)
    } else if n >= 10_000 {
        format!("{:.1}万次播放", n as f64 / 10_000.0)
    } else if n > 0 {
        format!("{n}次播放")
    } else {
        "网易云精选".to_string()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NePlayAccess {
    Full,
    TrialOnly,
    Unavailable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NeDownloadAccess {
    Downloadable,
    Restricted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NetEaseTrackAccess {
    pub is_netease: bool,
    pub requires_vip: bool,
    pub is_paid_album: bool,
    pub play: NePlayAccess,
    pub download: NeDownloadAccess,
}

impl NetEaseTrackAccess {
    /// Short pill label displayed on track rows when notable (returns `None` for normal free tracks).
    pub fn row_badge_text(self) -> Option<&'static str> {
        if !self.is_netease {
            return None;
        }
        match (self.play, self.download, self.requires_vip, self.is_paid_album) {
            (NePlayAccess::Unavailable, _, _, _) => Some("无版权"),
            (NePlayAccess::TrialOnly, _, _, true) => Some("付费试听"),
            (NePlayAccess::TrialOnly, _, _, false) => Some("VIP 试听"),
            (NePlayAccess::Full, NeDownloadAccess::Restricted, true, true) => Some("付费·不可下"),
            (NePlayAccess::Full, NeDownloadAccess::Restricted, true, false) => Some("VIP·不可下"),
            (NePlayAccess::Full, NeDownloadAccess::Restricted, false, _) => Some("不可下载"),
            (NePlayAccess::Full, NeDownloadAccess::Downloadable, true, true) => Some("数字专辑"),
            (NePlayAccess::Full, NeDownloadAccess::Downloadable, true, false) => Some("VIP"),
            (NePlayAccess::Full, NeDownloadAccess::Downloadable, false, _) => None,
        }
    }

    /// Detailed Chinese status summary for context menus and user reminders.
    pub fn detail_summary(self) -> &'static str {
        if !self.is_netease {
            return "";
        }
        match (self.play, self.download, self.requires_vip, self.is_paid_album) {
            (NePlayAccess::Unavailable, _, _, _) => "网易云音源 · 暂无版权 / 不可播放 / 不可下载",
            (NePlayAccess::TrialOnly, _, _, true) => "网易云数字专辑 · 仅可试听片段 · 不可下载",
            (NePlayAccess::TrialOnly, _, _, false) => "网易云 VIP · 仅可试听片段 · 不可下载",
            (NePlayAccess::Full, NeDownloadAccess::Restricted, true, true) => {
                "网易云数字专辑 · 可完整播放 · 不可下载"
            }
            (NePlayAccess::Full, NeDownloadAccess::Restricted, true, false) => {
                "网易云 VIP · 可完整播放 · 不可下载"
            }
            (NePlayAccess::Full, NeDownloadAccess::Restricted, false, _) => {
                "网易云音源 · 可完整播放 · 不可下载"
            }
            (NePlayAccess::Full, NeDownloadAccess::Downloadable, true, true) => {
                "网易云数字专辑 · 可完整播放 · 可下载"
            }
            (NePlayAccess::Full, NeDownloadAccess::Downloadable, true, false) => {
                "网易云 VIP · 可完整播放 · 可下载"
            }
            (NePlayAccess::Full, NeDownloadAccess::Downloadable, false, _) => {
                "网易云音源 · 可完整播放 · 可下载"
            }
        }
    }
}

/// Inspects structured NetEase VIP / playback / download privilege traits embedded on a track.
pub fn inspect_ne_track_access(tr: &AgentTrackInput) -> NetEaseTrackAccess {
    let is_ne = tr.id.starts_with("ne:") || tr.kind.as_deref() == Some("ne-song");
    if !is_ne {
        return NetEaseTrackAccess {
            is_netease: false,
            requires_vip: false,
            is_paid_album: false,
            play: NePlayAccess::Full,
            download: NeDownloadAccess::Downloadable,
        };
    }
    let has = |tag: &str| tr.audio_traits.iter().any(|t| t == tag);
    let requires_vip = has("vip") || has("ne:paid-album");
    let is_paid_album = has("ne:paid-album");
    let play = if has("ne:play-none") {
        NePlayAccess::Unavailable
    } else if has("ne:play-trial") {
        NePlayAccess::TrialOnly
    } else {
        NePlayAccess::Full
    };
    let download = if has("ne:dl-none") || play != NePlayAccess::Full {
        NeDownloadAccess::Restricted
    } else {
        NeDownloadAccess::Downloadable
    };
    NetEaseTrackAccess {
        is_netease: true,
        requires_vip,
        is_paid_album,
        play,
        download,
    }
}

pub fn parse_ne_song(v: &Value, fallback_art: Option<&str>) -> Option<AgentTrackInput> {
    parse_ne_song_with_privilege(v, v.get("privilege"), fallback_art)
}

pub fn parse_ne_song_with_privilege(
    v: &Value,
    privilege_opt: Option<&Value>,
    fallback_art: Option<&str>,
) -> Option<AgentTrackInput> {
    let raw_id = v.get("id").and_then(extract_positive_i64)?;
    let name = v.get("name").and_then(Value::as_str)?.trim().to_string();
    if name.is_empty() {
        return None;
    }
    let artists_arr = v
        .get("ar")
        .or_else(|| v.get("artists"))
        .and_then(Value::as_array);
    let artist_name = artists_arr
        .map(|arr| {
            arr.iter()
                .filter_map(|a| a.get("name").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join(" / ")
        })
        .unwrap_or_default();

    let album_obj = v.get("al").or_else(|| v.get("album"));
    let album_name = album_obj
        .and_then(|a| a.get("name"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();

    let artwork_url = album_obj
        .and_then(|a| non_placeholder_cover_url(a.get("picUrl").and_then(Value::as_str), 480))
        .or_else(|| {
            album_obj.and_then(|a| {
                non_placeholder_cover_url(a.get("blurPicUrl").and_then(Value::as_str), 480)
            })
        })
        .or_else(|| {
            album_obj
                .and_then(|a| a.get("pic_str").and_then(Value::as_str))
                .and_then(|pid| cover_url_from_pic_id(pid, 480))
        })
        .or_else(|| {
            album_obj
                .and_then(|a| a.get("pic"))
                .and_then(|p| {
                    p.as_u64()
                        .filter(|&n| n > 0)
                        .map(|n| n.to_string())
                        .or_else(|| p.as_i64().filter(|&n| n > 0).map(|n| n.to_string()))
                        .or_else(|| p.as_str().map(|s| s.to_string()))
                })
                .and_then(|pid| cover_url_from_pic_id(&pid, 480))
        })
        .or_else(|| non_placeholder_cover_url(v.get("picUrl").and_then(Value::as_str), 480))
        .or_else(|| non_placeholder_cover_url(fallback_art, 480));

    let dur_ms = v
        .get("dt")
        .or_else(|| v.get("duration"))
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    let duration_sec = if dur_ms > 1000.0 { dur_ms / 1000.0 } else { dur_ms };

    let mut audio_traits = Vec::new();
    if v.get("hr").is_some_and(|x| !x.is_null()) {
        audio_traits.push("hi-res-lossless".to_string());
    } else if v.get("sq").is_some_and(|x| !x.is_null()) {
        audio_traits.push("lossless".to_string());
    }

    let priv_v = privilege_opt.filter(|p| p.is_object());
    let fee = priv_v
        .and_then(|p| p.get("fee").and_then(Value::as_i64))
        .or_else(|| v.get("fee").and_then(Value::as_i64))
        .unwrap_or(0);
    let no_copyright = v.get("noCopyrightRcmd").is_some_and(|x| !x.is_null());

    if fee == 1 || fee == 4 {
        audio_traits.push("vip".to_string());
    }
    if fee == 4 {
        audio_traits.push("ne:paid-album".to_string());
    }

    let (play_tag, dl_tag) = if let Some(p) = priv_v {
        let st = p.get("st").and_then(Value::as_i64).unwrap_or(0);
        let pl = p.get("pl").and_then(Value::as_i64).unwrap_or(-1);
        let dl = p.get("dl").and_then(Value::as_i64).unwrap_or(-1);
        let payed = p.get("payed").and_then(Value::as_i64).unwrap_or(0);
        let has_trial_priv = match p.get("freeTrialPrivilege").and_then(Value::as_object) {
            Some(ft) => {
                let cannot_listen = ft.get("cannotListenReason").is_some_and(|x| !x.is_null());
                !cannot_listen
                    && (ft.get("resConsumable").and_then(Value::as_bool) != Some(true)
                        || ft.get("listenType").is_some_and(|x| !x.is_null()))
            }
            None => true,
        };

        if st < 0 || (no_copyright && pl <= 0) {
            ("ne:play-none", "ne:dl-none")
        } else if pl > 0 {
            let can_dl = if dl > 0 {
                true
            } else if dl == 0 {
                fee == 0 || fee == 8 || payed > 0
            } else {
                true
            };
            ("ne:play-full", if can_dl { "ne:dl-ok" } else { "ne:dl-none" })
        } else if pl == 0 {
            if (fee == 1 || fee == 4) && payed == 0 && has_trial_priv {
                ("ne:play-trial", "ne:dl-none")
            } else {
                ("ne:play-none", "ne:dl-none")
            }
        } else if fee == 1 || fee == 4 {
            ("ne:play-trial", "ne:dl-none")
        } else {
            ("ne:play-full", "ne:dl-ok")
        }
    } else if no_copyright {
        ("ne:play-none", "ne:dl-none")
    } else if fee == 1 || fee == 4 {
        ("ne:play-trial", "ne:dl-none")
    } else {
        ("ne:play-full", "ne:dl-ok")
    };

    audio_traits.push(play_tag.to_string());
    audio_traits.push(dl_tag.to_string());

    Some(AgentTrackInput {
        id: format!("ne:{raw_id}"),
        catalog_id: Some(raw_id.to_string()),
        kind: Some("ne-song".to_string()),
        name,
        artist_name,
        album_name,
        duration_sec,
        artwork_url,
        audio_traits,
    })
}

async fn ne_get_json(url: &str, cookie: Option<&str>) -> Result<Value, String> {
    let resp = NE_HTTP
        .get(url)
        .header("Referer", NE_REFERER)
        .header("Origin", "https://music.163.com")
        .header("Cookie", build_cookie_header(cookie))
        .send()
        .await
        .map_err(|e| format!("网易云请求失败: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("网易云接口 HTTP {}", resp.status().as_u16()));
    }
    resp.json::<Value>()
        .await
        .map_err(|e| format!("网易云 JSON 解析失败: {e}"))
}

async fn ne_post_form_json(
    url: &str,
    form: &[(&str, String)],
    cookie: Option<&str>,
) -> Result<Value, String> {
    let resp = NE_HTTP
        .post(url)
        .header("Referer", NE_REFERER)
        .header("Origin", "https://music.163.com")
        .header("Cookie", build_cookie_header(cookie))
        .form(form)
        .send()
        .await
        .map_err(|e| format!("网易云请求失败: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("网易云接口 HTTP {}", resp.status().as_u16()));
    }
    resp.json::<Value>()
        .await
        .map_err(|e| format!("网易云 JSON 解析失败: {e}"))
}

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Converts a millisecond Unix timestamp to a 4-digit UTC+8 release year when plausible (1900..=2100).
fn format_year_from_ms(ms: i64) -> Option<String> {
    if ms == 0 {
        return None;
    }
    // Shift to UTC+8 (28_800 seconds) and convert days since 1970-01-01 using civil-date arithmetic.
    let secs = ms.div_euclid(1000).saturating_add(28_800);
    let days = secs.div_euclid(86_400);
    // Howard Hinnant's civil_from_days algorithm (public domain)
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let mut y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    if m <= 2 {
        y += 1;
    }
    if (1900..=2100).contains(&y) {
        Some(y.to_string())
    } else {
        None
    }
}

fn build_eapi_header_json(cookie: Option<&str>) -> Value {
    let norm = cookie.map(normalize_netease_cookie).unwrap_or_default();
    let eff = if !norm.is_empty() {
        norm.as_str()
    } else {
        cookie.map(str::trim).unwrap_or_default()
    };
    let music_u = extract_cookie_kv_value(eff, "MUSIC_U");
    let csrf = extract_cookie_kv_value(eff, "__csrf");
    let nmtid = extract_cookie_kv_value(eff, "NMTID");
    let now_ms = crate::listen_together::now_unix_ms();
    let seq = NE_EAPI_REQ_SEQ.fetch_add(1, Ordering::Relaxed) % 1000;
    let req_id = format!("{now_ms}_{seq:04}");
    let mut hdr = json!({
        "osver": "Microsoft-Windows-10-Professional-build-22631-64bit",
        "deviceId": "amlight-win-desktop",
        "os": "pc",
        "appver": "3.1.17.204416",
        "versioncode": "140",
        "mobilename": "",
        "buildver": (now_ms / 1000).to_string(),
        "resolution": "1920x1080",
        "__csrf": csrf,
        "channel": "netease",
        "requestId": req_id,
    });
    if let Some(obj) = hdr.as_object_mut() {
        if !music_u.is_empty() {
            obj.insert("MUSIC_U".to_string(), Value::String(music_u));
        }
        if !nmtid.is_empty() {
            obj.insert("NMTID".to_string(), Value::String(nmtid));
        }
    }
    hdr
}

/// Unified pure-Rust NetEase EAPI POST helper reusing `listen_together::eapi_encrypt_params`
/// (zero external crypto crates) with automatic `interfacepc` -> `interface` host failover.
pub async fn ne_eapi_post_json(
    api_path: &str,
    mut body: Value,
    cookie: Option<&str>,
) -> Result<Value, String> {
    let norm = cookie
        .map(normalize_netease_cookie)
        .filter(|s| !s.is_empty());
    let eff_cookie = norm
        .as_deref()
        .or_else(|| cookie.map(str::trim).filter(|s| !s.is_empty()));

    let header_obj = build_eapi_header_json(eff_cookie);
    if !body.is_object() {
        body = json!({});
    }
    if let Some(obj) = body.as_object_mut() {
        obj.insert("e_r".to_string(), Value::Bool(false));
        obj.insert("header".to_string(), header_obj);
    }
    let payload_str =
        serde_json::to_string(&body).map_err(|e| format!("序列化网易云 EAPI 请求失败: {e}"))?;
    let params_hex = crate::listen_together::eapi_encrypt_params(api_path, &payload_str);
    let eapi_sub = api_path
        .strip_prefix("/api/")
        .unwrap_or(api_path.trim_start_matches('/'));
    let cookie_hdr = build_cookie_header(eff_cookie);

    let mut last_err = String::from("网易云 EAPI 请求失败");
    let mut last_val: Option<Value> = None;
    for domain in [NE_EAPI_PRIMARY, NE_EAPI_FALLBACK] {
        let url = format!("{domain}/eapi/{eapi_sub}");
        let res = NE_HTTP
            .post(&url)
            .header("Referer", NE_REFERER)
            .header("Origin", "https://music.163.com")
            .header("Cookie", &cookie_hdr)
            .form(&[("params", params_hex.as_str())])
            .send()
            .await;
        match res {
            Ok(resp) if resp.status().is_success() => match resp.json::<Value>().await {
                Ok(v) => {
                    let code = v.get("code").and_then(Value::as_i64).unwrap_or(200);
                    if code == 200 || code == 301 || code == 502 {
                        return Ok(v);
                    }
                    last_err = format!("网易云 EAPI 返回状态 {code}");
                    last_val = Some(v);
                }
                Err(e) => {
                    last_err = format!("网易云 EAPI JSON 解析失败: {e}");
                }
            },
            Ok(resp) => {
                last_err = format!("网易云 EAPI HTTP {}", resp.status().as_u16());
            }
            Err(e) => {
                last_err = format!("网易云 EAPI 请求失败: {e}");
            }
        }
    }
    if let Some(v) = last_val {
        return Ok(v);
    }
    Err(last_err)
}

/// Calls EAPI first and transparently falls back to plain `/api/...` GET on transport/risk-control errors.
async fn ne_eapi_or_get_json(
    api_path: &str,
    body: Value,
    plain_url: &str,
    cookie: Option<&str>,
) -> Result<Value, String> {
    if let Ok(v) = ne_eapi_post_json(api_path, body, cookie).await {
        if v.get("code").and_then(Value::as_i64).unwrap_or(200) == 200 {
            return Ok(v);
        }
    }
    ne_get_json(plain_url, cookie).await
}

/// Calls EAPI first and transparently falls back to plain `/api/...` POST form on transport/risk-control errors.
async fn ne_eapi_or_post_json(
    api_path: &str,
    body: Value,
    plain_url: &str,
    plain_form: &[(&str, String)],
    cookie: Option<&str>,
) -> Result<Value, String> {
    if let Ok(v) = ne_eapi_post_json(api_path, body, cookie).await {
        if v.get("code").and_then(Value::as_i64).unwrap_or(200) == 200 {
            return Ok(v);
        }
    }
    ne_post_form_json(plain_url, plain_form, cookie).await
}

// ============================================================================
// Account & Native QR Code Login (Rendered in Direct2D!)
// ============================================================================

pub async fn start_qr_login() -> Result<NetEaseQrState, String> {
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let url = format!("https://music.163.com/api/login/qrcode/unikey?type=1&timestamp={ts}");
    let json = ne_get_json(&url, None).await?;
    let unikey = json
        .get("unikey")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "获取网易云登录二维码 Key 失败".to_string())?
        .to_string();
    let qr_url = format!("https://music.163.com/login?codekey={unikey}");
    let code = QrCode::new(qr_url.as_bytes()).map_err(|e| format!("生成二维码矩阵失败: {e}"))?;
    let w = code.width();
    let mut modules = Vec::with_capacity(w * w);
    for y in 0..w {
        for x in 0..w {
            modules.push(code[(x, y)] == QrColor::Dark);
        }
    }
    Ok(NetEaseQrState {
        unikey,
        qr_url,
        qr_width: w,
        qr_modules: modules,
        status_code: 801,
        status_text: "请使用网易云音乐 App 扫码登录".to_string(),
    })
}

pub async fn poll_qr_login(unikey: &str) -> Result<NetEaseQrPollResult, String> {
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let url = format!(
        "https://music.163.com/api/login/qrcode/client/login?key={unikey}&type=1&timestamp={ts}"
    );
    let resp = NE_HTTP
        .get(&url)
        .header("Referer", NE_REFERER)
        .header("Cookie", NE_BASE_COOKIE)
        .send()
        .await
        .map_err(|e| format!("轮询扫码状态失败: {e}"))?;

    // Extract MUSIC_U & __csrf cookies from Set-Cookie headers AND JSON `cookie` field on login success
    let mut raw_cookie_lines = Vec::new();
    for val in resp.headers().get_all(reqwest::header::SET_COOKIE) {
        if let Ok(s) = val.to_str() {
            raw_cookie_lines.push(s.to_string());
        }
    }
    let json = resp
        .json::<Value>()
        .await
        .map_err(|e| format!("解析扫码响应失败: {e}"))?;
    if let Some(jc) = json.get("cookie").and_then(Value::as_str) {
        if !jc.trim().is_empty() {
            raw_cookie_lines.push(jc.to_string());
        }
    }
    let code = json.get("code").and_then(Value::as_i64).unwrap_or(0);
    let msg = json
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or(match code {
            800 => "二维码已过期，请点击刷新",
            801 => "等待网易云 App 扫码...",
            802 => "已扫码，请在手机端确认登录",
            803 => "登录成功！正在同步个人歌单...",
            _ => "等待扫码响应...",
        })
        .to_string();

    let normalized_cookie = normalize_netease_cookie(&raw_cookie_lines.join("\n"));
    let cookie = if code == 803 && has_music_u_cookie(&normalized_cookie) {
        Some(normalized_cookie)
    } else {
        None
    };

    Ok(NetEaseQrPollResult {
        code,
        message: msg,
        cookie,
    })
}

pub fn parse_vip_info_json(vip_json: &Value, fallback_vip_type: i64) -> (bool, i64, String) {
    let data = vip_json.get("data").unwrap_or(vip_json);
    let red_lvl = data
        .get("redVipLevel")
        .and_then(Value::as_i64)
        .unwrap_or(0)
        .max(0);
    let redplus_rights_opt = data.pointer("/redplus/rights").and_then(Value::as_bool);
    let assoc_rights_opt = data.pointer("/associator/rights").and_then(Value::as_bool);
    let pkg_rights_opt = data
        .pointer("/musicPackage/rights")
        .and_then(Value::as_bool);
    let has_explicit_rights =
        redplus_rights_opt.is_some() || assoc_rights_opt.is_some() || pkg_rights_opt.is_some();

    let redplus_rights = redplus_rights_opt.unwrap_or(false);
    let assoc_rights = assoc_rights_opt.unwrap_or(false);
    let pkg_rights = pkg_rights_opt.unwrap_or(false);

    let fallback_assoc = !has_explicit_rights && fallback_vip_type >= 11;
    let fallback_pkg = !has_explicit_rights && fallback_vip_type > 0 && fallback_vip_type < 11;
    let is_vip = redplus_rights || assoc_rights || pkg_rights || fallback_assoc;

    let base_name = if redplus_rights {
        "黑胶 SVIP"
    } else if assoc_rights || fallback_assoc {
        "黑胶 VIP"
    } else if pkg_rights || fallback_pkg {
        "音乐包"
    } else {
        "普通用户"
    };
    let label = if red_lvl > 0 && is_vip {
        format!("{base_name} Lv.{red_lvl}")
    } else if red_lvl > 0 {
        format!("{base_name} (CVIP Lv.{red_lvl})")
    } else {
        base_name.to_string()
    };
    (is_vip, red_lvl, label)
}

pub async fn verify_account(cookie: &str) -> Result<NetEaseAccountInfo, String> {
    let norm = normalize_netease_cookie(cookie);
    if !has_music_u_cookie(&norm) {
        return Ok(NetEaseAccountInfo {
            logged_in: false,
            message: "未登录网易云账号（游客模式仍可浏览全部榜单并试听免费曲目）".to_string(),
            ..Default::default()
        });
    }
    let (acct_res, vip_res) = tokio::join!(
        ne_get_json("https://music.163.com/api/nuser/account/get", Some(&norm)),
        ne_get_json(
            "https://music.163.com/api/music-vip-membership/front/vip/info",
            Some(&norm)
        ),
    );
    let mut json = match acct_res {
        Ok(v) if v.get("profile").is_some_and(Value::is_object) => v,
        _ => match crate::listen_together::fetch_account_eapi(&norm).await {
            Ok(ev) => ev,
            Err(e) => return Err(e),
        },
    };
    let code = json.get("code").and_then(Value::as_i64).unwrap_or(200);
    if code != 200 && code != 301 {
        // Retry once via EAPI if direct GET hit transient risk-control (-460 / 5xx)
        if let Ok(ev) = crate::listen_together::fetch_account_eapi(&norm).await {
            json = ev;
        } else {
            return Err(format!("网易云账号状态校验暂时受限 (code {code})"));
        }
    }
    let final_code = json.get("code").and_then(Value::as_i64).unwrap_or(200);
    if final_code != 200 && final_code != 301 {
        return Err(format!("网易云账号状态校验暂时受限 (code {final_code})"));
    }

    let profile = json.get("profile").filter(|v| v.is_object());
    let account = json.get("account").filter(|v| v.is_object());
    let is_anon = account
        .and_then(|a| a.get("anonimousUser"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let uid = profile
        .and_then(|p| p.get("userId").and_then(Value::as_u64))
        .or_else(|| {
            if !is_anon {
                account.and_then(|a| a.get("id").and_then(Value::as_u64))
            } else {
                None
            }
        })
        .unwrap_or(0);

    if uid > 0 {
        let nickname = profile
            .and_then(|p| p.get("nickname").and_then(Value::as_str))
            .or_else(|| account.and_then(|a| a.get("userName").and_then(Value::as_str)))
            .unwrap_or("网易云用户")
            .to_string();
        let vip_type = profile
            .and_then(|p| p.get("vipType").and_then(Value::as_i64))
            .or_else(|| account.and_then(|a| a.get("vipType").and_then(Value::as_i64)))
            .unwrap_or(0);
        let mut vip_json = vip_res.unwrap_or(Value::Null);
        if vip_json.get("data").filter(|v| v.is_object()).is_none() {
            if let Ok(eapi_vip) = crate::listen_together::fetch_vip_info_eapi(uid, &norm).await {
                vip_json = eapi_vip;
            }
        }
        let (is_vip, vip_level, vip_label) = parse_vip_info_json(&vip_json, vip_type);
        Ok(NetEaseAccountInfo {
            logged_in: true,
            uid,
            nickname: nickname.clone(),
            vip_type,
            vip_level,
            vip_label: vip_label.clone(),
            is_vip,
            message: format!("已登录：{nickname} · {vip_label} (UID {uid})"),
        })
    } else {
        Ok(NetEaseAccountInfo {
            logged_in: false,
            message: "Cookie 已过期或无效，请重新扫码登录或粘贴最新 MUSIC_U".to_string(),
            ..Default::default()
        })
    }
}

// ============================================================================
// Home / Discover / Radio / Search / Library / Details
// ============================================================================

fn parse_toplist_cards(json: &Value, max_items: usize) -> Vec<PlatformCard> {
    let Some(arr) = json.get("list").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(arr.len().min(max_items));
    for item in arr.iter().take(max_items) {
        let Some(id) = item.get("id").and_then(extract_positive_i64) else {
            continue;
        };
        let title = item
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        if title.is_empty() {
            continue;
        }
        let freq = item
            .get("updateFrequency")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("官方榜单")
            .to_string();
        let previews: Vec<String> = item
            .get("tracks")
            .and_then(Value::as_array)
            .map(|tracks| {
                tracks
                    .iter()
                    .take(3)
                    .enumerate()
                    .filter_map(|(i, t)| {
                        let first = t.get("first").and_then(Value::as_str)?.trim();
                        if first.is_empty() {
                            return None;
                        }
                        let second = t
                            .get("second")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .unwrap_or("");
                        if second.is_empty() {
                            Some(format!("{}. {first}", i + 1))
                        } else {
                            Some(format!("{}. {first} - {second}", i + 1))
                        }
                    })
                    .collect()
            })
            .unwrap_or_default();
        let is_official = !previews.is_empty();
        let description = if is_official {
            previews.join(" · ")
        } else {
            item.get("description")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string()
        };
        let subtitle = if is_official {
            format!("{freq} · {}", previews[0])
        } else {
            freq
        };
        let art = upgrade_https_cover(
            item.get("coverImgUrl")
                .and_then(Value::as_str)
                .unwrap_or_default(),
            480,
        );
        let play_count = item
            .get("playCount")
            .and_then(Value::as_f64)
            .filter(|&v| v > 0.0)
            .map(|v| v as u64);
        let item_count = item
            .get("trackCount")
            .and_then(Value::as_u64)
            .and_then(|v| u32::try_from(v).ok());
        out.push(PlatformCard {
            id: id.to_string(),
            kind: "ne-playlist".to_string(),
            title,
            subtitle,
            description,
            artwork_url: (!art.is_empty()).then_some(art),
            badge: Some(if is_official { "官方榜" } else { "榜单" }.to_string()),
            track_input: None,
            play_count,
            item_count,
            motion_video_url: None,
            motion_tall_video_url: None,
        });
    }
    out
}

fn parse_popular_artists_cards(json: &Value, max_items: usize) -> Vec<PlatformCard> {
    let Some(arr) = json.get("artists").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(arr.len().min(max_items));
    for item in arr.iter().take(max_items) {
        let Some(id) = item.get("id").and_then(extract_positive_i64) else {
            continue;
        };
        let name = item
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string();
        if name.is_empty() {
            continue;
        }
        let alb_cnt = item.get("albumSize").and_then(Value::as_u64).unwrap_or(0);
        let song_cnt = item.get("musicSize").and_then(Value::as_u64).unwrap_or(0);
        let subtitle = if alb_cnt > 0 && song_cnt > 0 {
            format!("{song_cnt} 首单曲 · {alb_cnt} 张专辑")
        } else if alb_cnt > 0 {
            format!("{alb_cnt} 张专辑")
        } else {
            "网易云热门歌手".to_string()
        };
        let art = upgrade_https_cover(
            item.get("img1v1Url")
                .or_else(|| item.get("picUrl"))
                .and_then(Value::as_str)
                .unwrap_or_default(),
            480,
        );
        out.push(PlatformCard {
            id: id.to_string(),
            kind: "ne-artist".to_string(),
            title: name,
            subtitle,
            description: String::new(),
            artwork_url: (!art.is_empty()).then_some(art),
            badge: Some("歌手".to_string()),
            track_input: None,
            play_count: None,
            item_count: u32::try_from(alb_cnt).ok().filter(|&v| v > 0),
            motion_video_url: None,
            motion_tall_video_url: None,
        });
    }
    out
}

fn parse_daily_recommended_playlists_response(json: &Value) -> Vec<PlatformCard> {
    let Some(arr) = json.get("recommend").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(arr.len());
    for item in arr.iter().take(16) {
        let Some(id) = item.get("id").and_then(extract_positive_i64) else {
            continue;
        };
        let title = item
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string();
        if title.is_empty() {
            continue;
        }
        let pc = item
            .get("playcount")
            .or_else(|| item.get("playCount"))
            .and_then(Value::as_f64)
            .unwrap_or(0.0) as u64;
        let cw = item
            .get("copywriter")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format_play_count(pc));
        let art = upgrade_https_cover(
            item.get("picUrl")
                .or_else(|| item.get("coverImgUrl"))
                .and_then(Value::as_str)
                .unwrap_or_default(),
            480,
        );
        let badge = if title.contains("雷达") || title.contains("私人") {
            "私人雷达"
        } else {
            "每日推荐"
        };
        out.push(PlatformCard {
            id: id.to_string(),
            kind: "ne-playlist".to_string(),
            title,
            subtitle: cw,
            description: String::new(),
            artwork_url: (!art.is_empty()).then_some(art),
            badge: Some(badge.to_string()),
            track_input: None,
            play_count: (pc > 0).then_some(pc),
            item_count: item
                .get("trackCount")
                .and_then(Value::as_u64)
                .and_then(|v| u32::try_from(v).ok()),
            motion_video_url: None,
            motion_tall_video_url: None,
        });
    }
    out
}

fn parse_community_playlists_cards(
    json: &Value,
    default_badge: &str,
    max_items: usize,
) -> Vec<PlatformCard> {
    let Some(arr) = json.get("playlists").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(arr.len().min(max_items));
    for item in arr.iter().take(max_items) {
        let Some(id) = item.get("id").and_then(extract_positive_i64) else {
            continue;
        };
        let title = item
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string();
        if title.is_empty() {
            continue;
        }
        let creator = item
            .pointer("/creator/nickname")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("网友精选");
        let cw = item
            .get("copywriter")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let tag = item
            .get("tag")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let subtitle = cw
            .map(str::to_string)
            .unwrap_or_else(|| format!("by {creator}"));
        let art = upgrade_https_cover(
            item.get("coverImgUrl")
                .and_then(Value::as_str)
                .unwrap_or_default(),
            480,
        );
        let pc = item
            .get("playCount")
            .and_then(Value::as_f64)
            .filter(|&v| v > 0.0)
            .map(|v| v as u64);
        out.push(PlatformCard {
            id: id.to_string(),
            kind: "ne-playlist".to_string(),
            title,
            subtitle,
            description: item
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            artwork_url: (!art.is_empty()).then_some(art),
            badge: Some(tag.unwrap_or(default_badge).to_string()),
            track_input: None,
            play_count: pc,
            item_count: item
                .get("trackCount")
                .and_then(Value::as_u64)
                .and_then(|v| u32::try_from(v).ok()),
            motion_video_url: None,
            motion_tall_video_url: None,
        });
    }
    out
}

/// Fetches the rich parallel NetEase Home & Browse bundle (populating both unified `HomePageData`
/// sections and legacy `EditorialShelf` fields). When `cookie` contains `MUSIC_U`, also fetches
/// personalized Daily Songs (with real cover art), Daily Recommended Playlists/Radar, Recent Songs,
/// and Weekly Listening Ranking (when `uid > 0`) in the same concurrent wave.
pub async fn fetch_home_bundle(
    cookie: Option<&str>,
    uid: u64,
) -> Result<NetEaseHomeBundle, String> {
    let norm_ck = cookie
        .map(normalize_netease_cookie)
        .filter(|s| !s.is_empty());
    let eff_cookie = norm_ck
        .as_deref()
        .or_else(|| cookie.map(str::trim).filter(|s| !s.is_empty()));
    let has_login = eff_cookie.is_some_and(has_music_u_cookie);

    let pers_fut = ne_eapi_or_post_json(
        "/api/personalized/playlist",
        json!({"limit": 12, "total": true, "n": 1000}),
        "https://music.163.com/api/personalized/playlist?limit=12",
        &[],
        eff_cookie,
    );
    let top_fut = async {
        match ne_eapi_or_get_json(
            "/api/toplist/detail",
            json!({}),
            "https://music.163.com/api/toplist/detail",
            eff_cookie,
        )
        .await
        {
            Ok(j) if j.get("list").and_then(Value::as_array).is_some_and(|a| !a.is_empty()) => {
                Ok(j)
            }
            _ => ne_get_json("https://music.163.com/api/toplist", eff_cookie).await,
        }
    };
    let newsong_fut = ne_eapi_or_post_json(
        "/api/personalized/newsong",
        json!({"limit": 16, "areaId": 0}),
        "https://music.163.com/api/personalized/newsong?limit=16",
        &[],
        eff_cookie,
    );
    let newalb_fut = ne_eapi_or_get_json(
        "/api/album/new",
        json!({"area": "ALL", "limit": 12, "offset": 0, "total": true}),
        "https://music.163.com/api/album/new?limit=12&offset=0",
        eff_cookie,
    );
    let artists_fut = ne_eapi_or_get_json(
        "/api/artist/top",
        json!({"limit": 12, "offset": 0, "total": true}),
        "https://music.163.com/api/artist/top?limit=12&offset=0",
        eff_cookie,
    );
    let hqpl_fut = ne_eapi_or_get_json(
        "/api/playlist/highquality/list",
        json!({"cat": "全部", "limit": 12, "lasttime": 0, "total": true}),
        "https://music.163.com/api/playlist/highquality/list?cat=%E5%85%A8%E9%83%A8&limit=12",
        eff_cookie,
    );
    let hotpl_fut = ne_eapi_or_get_json(
        "/api/playlist/list",
        json!({"cat": "全部", "order": "hot", "limit": 12, "offset": 0, "total": true}),
        "https://music.163.com/api/playlist/list?cat=%E5%85%A8%E9%83%A8&order=hot&limit=12&offset=0",
        eff_cookie,
    );
    let daily_songs_fut = async {
        if has_login {
            fetch_daily_songs_detailed(eff_cookie.unwrap_or_default())
                .await
                .ok()
        } else {
            None
        }
    };
    let daily_pls_fut = async {
        if has_login {
            fetch_daily_recommended_playlists(eff_cookie.unwrap_or_default())
                .await
                .ok()
        } else {
            None
        }
    };
    let recent_songs_fut = async {
        if has_login {
            fetch_recent_songs(eff_cookie.unwrap_or_default(), 12)
                .await
                .ok()
        } else {
            None
        }
    };
    let week_rank_fut = async {
        if has_login && uid > 0 {
            fetch_play_record(uid, PlayRecordPeriod::Week, eff_cookie.unwrap_or_default())
                .await
                .ok()
        } else {
            None
        }
    };

    let (
        pers_res,
        top_res,
        newsong_res,
        newalb_res,
        artists_res,
        hqpl_res,
        hotpl_res,
        daily_songs_opt,
        daily_pls_opt,
        recent_songs_opt,
        week_rank_opt,
    ) = tokio::join!(
        pers_fut,
        top_fut,
        newsong_fut,
        newalb_fut,
        artists_fut,
        hqpl_fut,
        hotpl_fut,
        daily_songs_fut,
        daily_pls_fut,
        recent_songs_fut,
        week_rank_fut,
    );

    let mut home_sections: Vec<HomeSection> = Vec::new();
    let mut browse_sections: Vec<HomeSection> = Vec::new();
    let mut playlists_cards: Vec<PlatformCard> = Vec::new();
    let mut albums_cards: Vec<PlatformCard> = Vec::new();
    let mut songs: Vec<AgentTrackInput> = Vec::new();

    let daily_songs = daily_songs_opt.unwrap_or_default();
    let daily_pls = daily_pls_opt.unwrap_or_default();
    let recent_songs = recent_songs_opt.unwrap_or_default();
    let week_rank = week_rank_opt.unwrap_or_default();

    // 1. Logged-in Quick Action Grid (Daily Rec w/ real first-song artwork, Personal FM, Recent, Play Ranking)
    if has_login {
        let daily_cover = daily_songs
            .first()
            .and_then(|d| d.track.artwork_url.clone())
            .or_else(|| daily_pls.first().and_then(|p| p.artwork_url.clone()));
        let daily_sub = if let Some(first) = daily_songs.first() {
            format!("{} 首 · 首推《{}》", daily_songs.len(), first.track.name)
        } else {
            "根据你的听歌口味每日 6:00 更新".to_string()
        };
        let recent_cover = recent_songs
            .first()
            .and_then(|e| e.track.artwork_url.clone())
            .or_else(|| daily_cover.clone());
        let recent_sub = if let Some(first) = recent_songs.first() {
            format!("上次听：{} · {}", first.track.name, first.track.artist_name)
        } else {
            "查看网易云云端最近播放".to_string()
        };
        let rank_cover = week_rank
            .first()
            .and_then(|e| e.track.artwork_url.clone())
            .or_else(|| recent_cover.clone());
        let rank_sub = if let Some(first) = week_rank.first() {
            format!("本周常听：{}", first.track.name)
        } else {
            "最近一周与所有时间听歌排行".to_string()
        };
        let fm_cover = daily_songs
            .get(1)
            .and_then(|d| d.track.artwork_url.clone())
            .or_else(|| daily_cover.clone());

        home_sections.push(HomeSection {
            id: "ne-quick-actions".to_string(),
            title: "为你定制".to_string(),
            subtitle: "每日推荐 · 私人 FM · 听歌记录".to_string(),
            layout: HomeSectionLayout::QuickActionGrid,
            items: vec![
                PlatformCard {
                    id: "daily".to_string(),
                    kind: "ne-daily".to_string(),
                    title: "每日歌曲推荐".to_string(),
                    subtitle: daily_sub,
                    description: "每日 6:00 更新的专属歌单".to_string(),
                    artwork_url: daily_cover,
                    badge: Some("每日推荐".to_string()),
                    item_count: u32::try_from(daily_songs.len()).ok().filter(|&n| n > 0),
                    ..Default::default()
                },
                PlatformCard {
                    id: "fm".to_string(),
                    kind: "ne-station".to_string(),
                    title: "私人 FM".to_string(),
                    subtitle: "实时随机推送符合口味的单曲流".to_string(),
                    description: String::new(),
                    artwork_url: fm_cover,
                    badge: Some("电台".to_string()),
                    ..Default::default()
                },
                PlatformCard {
                    id: "recent".to_string(),
                    kind: "ne-recent".to_string(),
                    title: "最近播放".to_string(),
                    subtitle: recent_sub,
                    description: String::new(),
                    artwork_url: recent_cover,
                    badge: Some("云端足迹".to_string()),
                    item_count: u32::try_from(recent_songs.len()).ok().filter(|&n| n > 0),
                    ..Default::default()
                },
                PlatformCard {
                    id: "week".to_string(),
                    kind: "ne-ranking-week".to_string(),
                    title: "听歌排行".to_string(),
                    subtitle: rank_sub,
                    description: String::new(),
                    artwork_url: rank_cover,
                    badge: Some("听歌榜".to_string()),
                    item_count: u32::try_from(week_rank.len()).ok().filter(|&n| n > 0),
                    ..Default::default()
                },
            ],
            tracks: Vec::new(),
            more: ShelfMoreTarget::OpenRoute(LibraryTabKind::ForYou),
        });
    }

    // 2. Daily Recommended Playlists & Private Radar (logged-in)
    if !daily_pls.is_empty() {
        for c in &daily_pls {
            playlists_cards.push(c.clone());
        }
        home_sections.push(HomeSection {
            id: "ne-daily-playlists".to_string(),
            title: "每日推荐歌单 · 私人雷达".to_string(),
            subtitle: "基于近期听歌品味实时生成".to_string(),
            layout: HomeSectionLayout::HomeTopPicks,
            items: daily_pls,
            tracks: Vec::new(),
            more: ShelfMoreTarget::ExpandInline,
        });
    }

    // 3. Personalized Playlists
    let mut pers_cards = Vec::new();
    if let Ok(j) = pers_res {
        if let Some(arr) = j.get("result").and_then(Value::as_array) {
            for item in arr.iter().take(12) {
                let Some(id) = item.get("id").and_then(extract_positive_i64) else {
                    continue;
                };
                let title = item
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                if title.is_empty() {
                    continue;
                }
                let pic = item.get("picUrl").and_then(Value::as_str).unwrap_or_default();
                let art = upgrade_https_cover(pic, 480);
                let pc = item.get("playCount").and_then(Value::as_f64).unwrap_or(0.0) as u64;
                let cw = item
                    .get("copywriter")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| format_play_count(pc));
                let card = PlatformCard {
                    id: id.to_string(),
                    kind: "ne-playlist".to_string(),
                    title,
                    subtitle: cw,
                    description: String::new(),
                    artwork_url: (!art.is_empty()).then_some(art),
                    badge: Some("推荐歌单".to_string()),
                    track_input: None,
                    play_count: (pc > 0).then_some(pc),
                    item_count: item
                        .get("trackCount")
                        .and_then(Value::as_u64)
                        .and_then(|v| u32::try_from(v).ok()),
                    motion_video_url: None,
                    motion_tall_video_url: None,
                };
                pers_cards.push(card.clone());
                playlists_cards.push(card);
            }
        }
    }
    if !pers_cards.is_empty() {
        let layout = if has_login && !home_sections.iter().any(|s| s.id == "ne-daily-playlists") {
            HomeSectionLayout::HomeTopPicks
        } else if !has_login {
            HomeSectionLayout::HomeTopPicks
        } else {
            HomeSectionLayout::SquareShelf
        };
        home_sections.push(HomeSection {
            id: "ne-personalized-playlists".to_string(),
            title: "为你推荐 · 网易云精选".to_string(),
            subtitle: "热门精选歌单与个性化推荐".to_string(),
            layout,
            items: pers_cards,
            tracks: Vec::new(),
            more: ShelfMoreTarget::ExpandInline,
        });
    }

    // 4. Recent Songs shelf (logged-in)
    if !recent_songs.is_empty() {
        let recent_tracks: Vec<AgentTrackInput> = recent_songs
            .iter()
            .take(12)
            .map(|e| e.track.clone())
            .collect();
        let recent_items: Vec<PlatformCard> = recent_songs
            .iter()
            .take(12)
            .map(|e| PlatformCard {
                id: e.track.id.clone(),
                kind: "ne-song".to_string(),
                title: e.track.name.clone(),
                subtitle: e.track.artist_name.clone(),
                description: e.subtitle_badge.clone().unwrap_or_default(),
                artwork_url: e.track.artwork_url.clone(),
                badge: e.subtitle_badge.clone().or_else(|| Some("最近".to_string())),
                track_input: Some(e.track.clone()),
                ..Default::default()
            })
            .collect();
        home_sections.push(HomeSection {
            id: "ne-recent-songs".to_string(),
            title: "最近听过".to_string(),
            subtitle: "同步自网易云各端最近播放".to_string(),
            layout: HomeSectionLayout::TrackGrid,
            items: recent_items,
            tracks: recent_tracks,
            more: ShelfMoreTarget::OpenRoute(LibraryTabKind::RecentHistory),
        });
    }

    // 5. Weekly Play Ranking shelf (logged-in with uid)
    if !week_rank.is_empty() {
        let rank_tracks: Vec<AgentTrackInput> =
            week_rank.iter().take(8).map(|e| e.track.clone()).collect();
        let rank_items: Vec<PlatformCard> = week_rank
            .iter()
            .take(8)
            .enumerate()
            .map(|(idx, e)| PlatformCard {
                id: e.track.id.clone(),
                kind: "ne-song".to_string(),
                title: e.track.name.clone(),
                subtitle: e.track.artist_name.clone(),
                description: e.subtitle_badge.clone().unwrap_or_default(),
                artwork_url: e.track.artwork_url.clone(),
                badge: e
                    .subtitle_badge
                    .clone()
                    .or_else(|| Some(format!("#{}", idx + 1))),
                track_input: Some(e.track.clone()),
                play_count: e.play_count,
                ..Default::default()
            })
            .collect();
        home_sections.push(HomeSection {
            id: "ne-week-ranking".to_string(),
            title: "本周听歌排行".to_string(),
            subtitle: "近 7 天你单曲循环最多的歌".to_string(),
            layout: HomeSectionLayout::RankedTracks,
            items: rank_items,
            tracks: rank_tracks,
            more: ShelfMoreTarget::OpenRoute(LibraryTabKind::RecentHistory),
        });
    }

    // 6. Official Toplists Shelf (with Top-3 track previews from /api/toplist/detail)
    let all_charts = top_res
        .as_ref()
        .map(|j| parse_toplist_cards(j, 32))
        .unwrap_or_default();
    if !all_charts.is_empty() {
        let home_charts: Vec<PlatformCard> = all_charts.iter().take(12).cloned().collect();
        home_sections.push(HomeSection {
            id: "ne-official-charts".to_string(),
            title: "官方排行榜".to_string(),
            subtitle: "飙升榜 · 新歌榜 · 热歌榜 · 原创榜".to_string(),
            layout: HomeSectionLayout::SquareShelf,
            items: home_charts,
            tracks: Vec::new(),
            more: ShelfMoreTarget::ExpandInline,
        });
    }

    // 7. Recommended New Songs
    if let Ok(j) = newsong_res {
        if let Some(arr) = j.get("result").and_then(Value::as_array) {
            let mut tr_items = Vec::new();
            let mut tr_list = Vec::new();
            for item in arr.iter().take(12) {
                let Some(song_v) = item.get("song") else {
                    continue;
                };
                let fallback = item
                    .get("picUrl")
                    .and_then(Value::as_str)
                    .map(|u| upgrade_https_cover(u, 480));
                if let Some(tr) = parse_ne_song(song_v, fallback.as_deref()) {
                    tr_items.push(PlatformCard {
                        id: tr.id.clone(),
                        kind: "ne-song".to_string(),
                        title: tr.name.clone(),
                        subtitle: tr.artist_name.clone(),
                        description: tr.album_name.clone(),
                        artwork_url: tr.artwork_url.clone(),
                        badge: Some("新歌".to_string()),
                        track_input: Some(tr.clone()),
                        ..Default::default()
                    });
                    tr_list.push(tr.clone());
                    songs.push(tr);
                }
            }
            if !tr_items.is_empty() {
                home_sections.push(HomeSection {
                    id: "ne-new-songs".to_string(),
                    title: "推荐新音乐".to_string(),
                    subtitle: "最新上线单曲 · 点击即播".to_string(),
                    layout: HomeSectionLayout::TrackGrid,
                    items: tr_items,
                    tracks: tr_list,
                    more: ShelfMoreTarget::ExpandInline,
                });
            }
        }
    }

    // Fallback hot songs from 热歌榜 only if newsong yielded zero tracks
    if songs.is_empty() {
        if let Ok(j) = ne_get_json(
            "https://music.163.com/api/v6/playlist/detail?id=3778678&n=16",
            eff_cookie,
        )
        .await
        {
            songs.extend(parse_playlist_detail_inline_tracks(&j).into_iter().take(16));
        }
    }

    // 8. New Albums (Browse Hero + Home SquareShelf)
    if let Ok(j) = newalb_res {
        if let Some(arr) = j.get("albums").and_then(Value::as_array) {
            let mut alb_items = Vec::new();
            for item in arr.iter().take(12) {
                let Some(id) = item.get("id").and_then(extract_positive_i64) else {
                    continue;
                };
                let title = item
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                if title.is_empty() {
                    continue;
                }
                let artist = item
                    .pointer("/artist/name")
                    .and_then(Value::as_str)
                    .unwrap_or("新碟首发")
                    .to_string();
                let art = upgrade_https_cover(
                    item.get("picUrl")
                        .or_else(|| item.get("blurPicUrl"))
                        .and_then(Value::as_str)
                        .unwrap_or_default(),
                    480,
                );
                let card = PlatformCard {
                    id: id.to_string(),
                    kind: "ne-album".to_string(),
                    title,
                    subtitle: artist,
                    description: String::new(),
                    artwork_url: (!art.is_empty()).then_some(art),
                    badge: Some("新碟".to_string()),
                    track_input: None,
                    play_count: None,
                    item_count: item
                        .get("size")
                        .and_then(Value::as_u64)
                        .and_then(|v| u32::try_from(v).ok()),
                    motion_video_url: None,
                    motion_tall_video_url: None,
                };
                alb_items.push(card.clone());
                albums_cards.push(card);
            }
            if !alb_items.is_empty() {
                browse_sections.push(HomeSection {
                    id: "ne-browse-new-albums".to_string(),
                    title: "新碟上架".to_string(),
                    subtitle: "网易云最新发行专辑".to_string(),
                    layout: HomeSectionLayout::NewFeatureHero,
                    items: alb_items.clone(),
                    tracks: Vec::new(),
                    more: ShelfMoreTarget::ExpandInline,
                });
                home_sections.push(HomeSection {
                    id: "ne-home-new-albums".to_string(),
                    title: "新碟首发".to_string(),
                    subtitle: "近期热门新专辑".to_string(),
                    layout: HomeSectionLayout::SquareShelf,
                    items: alb_items,
                    tracks: Vec::new(),
                    more: ShelfMoreTarget::ExpandInline,
                });
            }
        }
    }

    // 9. Popular Artists (CircularArtists on Home & Browse)
    let artist_cards = artists_res
        .as_ref()
        .map(|j| parse_popular_artists_cards(j, 12))
        .unwrap_or_default();
    if !artist_cards.is_empty() {
        home_sections.push(HomeSection {
            id: "ne-popular-artists".to_string(),
            title: "热门歌手".to_string(),
            subtitle: "人气华语与全球音乐人".to_string(),
            layout: HomeSectionLayout::CircularArtists,
            items: artist_cards.clone(),
            tracks: Vec::new(),
            more: ShelfMoreTarget::ExpandInline,
        });
    }

    // 10. High-Quality Playlists (Browse)
    let hq_cards = hqpl_res
        .as_ref()
        .map(|j| parse_community_playlists_cards(j, "精品歌单", 12))
        .unwrap_or_default();
    if !hq_cards.is_empty() {
        browse_sections.push(HomeSection {
            id: "ne-browse-hq-playlists".to_string(),
            title: "精品歌单".to_string(),
            subtitle: "官方编辑严选高口碑歌单".to_string(),
            layout: HomeSectionLayout::SquareShelf,
            items: hq_cards,
            tracks: Vec::new(),
            more: ShelfMoreTarget::ExpandInline,
        });
    }

    // 11. Hot Community Playlists (Browse)
    let hot_cards = hotpl_res
        .as_ref()
        .map(|j| parse_community_playlists_cards(j, "热歌单", 12))
        .unwrap_or_default();
    if !hot_cards.is_empty() {
        browse_sections.push(HomeSection {
            id: "ne-browse-hot-playlists".to_string(),
            title: "网友精选碟 · 歌单广场".to_string(),
            subtitle: "按热度实时更新".to_string(),
            layout: HomeSectionLayout::SquareShelf,
            items: hot_cards,
            tracks: Vec::new(),
            more: ShelfMoreTarget::ExpandInline,
        });
    }

    // 12. Full Charts & Popular Artists on Browse
    if !all_charts.is_empty() {
        browse_sections.push(HomeSection {
            id: "ne-browse-all-charts".to_string(),
            title: "全部排行榜".to_string(),
            subtitle: "官方榜与全球特色音乐榜".to_string(),
            layout: HomeSectionLayout::SquareShelf,
            items: all_charts,
            tracks: Vec::new(),
            more: ShelfMoreTarget::ExpandInline,
        });
    }
    if !artist_cards.is_empty() {
        browse_sections.push(HomeSection {
            id: "ne-browse-artists".to_string(),
            title: "热门歌手榜".to_string(),
            subtitle: "发现人气歌手与代表专辑".to_string(),
            layout: HomeSectionLayout::CircularArtists,
            items: artist_cards,
            tracks: Vec::new(),
            more: ShelfMoreTarget::ExpandInline,
        });
    }

    let home_shelves: Vec<EditorialShelf> = home_sections
        .iter()
        .map(HomeSection::to_editorial_shelf)
        .collect();
    let browse_shelves: Vec<EditorialShelf> = browse_sections
        .iter()
        .map(HomeSection::to_editorial_shelf)
        .collect();
    let playlists: Vec<NetEaseCard> = playlists_cards
        .iter()
        .map(NetEaseCard::from_platform_card)
        .collect();
    let albums: Vec<NetEaseCard> = albums_cards
        .iter()
        .map(NetEaseCard::from_platform_card)
        .collect();
    let home_data = HomePageData {
        home_sections,
        browse_sections,
        albums: albums_cards,
        playlists: playlists_cards,
        songs: songs.clone(),
    };

    Ok(NetEaseHomeBundle {
        shelves: home_shelves,
        browse_shelves,
        playlists,
        albums,
        songs,
        home_data,
    })
}

/// Backwards-compatible entry point delegating to `fetch_home_bundle(cookie, 0)`.
pub async fn fetch_home_and_browse(cookie: Option<&str>) -> Result<NetEaseHomeBundle, String> {
    fetch_home_bundle(cookie, 0).await
}

pub async fn fetch_radio_shelves(cookie: Option<&str>) -> Result<(Vec<EditorialShelf>, Vec<NetEaseCard>), String> {
    let mut shelves = Vec::new();
    let mut cards = Vec::new();

    // Fixed personal FM & curated NetEase station channels (all directly playable!)
    let stations = [
        ("fm", "私人 FM", "实时随机推送符合口味的单曲流", "https://p2.music.126.net/6y-UleORITEDbvrOLV0Q8A==/5639395138885805.jpg?param=480y480"),
        ("19723756", "云音乐飙升电台", "全网实时飙升热曲连播", "https://p2.music.126.net/pcYHpMkdC69VVvWiynNklA==/109951166952713766.jpg?param=480y480"),
        ("3778678", "热歌连播电台", "网易云热门单曲不间断", "https://p1.music.126.net/ZyUjc7K_GDpD8MO1-GQkmA==/109951166952706664.jpg?param=480y480"),
        ("2884035", "独立原创电台", "发掘宝藏独立音乐人作品", "https://p1.music.126.net/iFZ_nw2V86IFk90dc50kdQ==/109951166961388699.jpg?param=480y480"),
        ("3779629", "新歌速递电台", "第一时间听见华语与全球新声", "https://p2.music.126.net/wVmyNS6b_0Nn-y6AX8UbpQ==/109951166952686384.jpg?param=480y480"),
    ];
    let mut st_items = Vec::new();
    for (id, title, sub, art) in stations {
        st_items.push(EditorialItem {
            id: id.to_string(),
            kind: "ne-station".to_string(),
            play_kind: "ne-station".to_string(),
            title: title.to_string(),
            subtitle: sub.to_string(),
            badge: "电台".to_string(),
            artwork_url: art.to_string(),
            motion_video_url: None,
            motion_tall_video_url: None,
            storefront: "ne".to_string(),
        });
        cards.push(NetEaseCard {
            id: id.to_string(),
            kind: "ne-station".to_string(),
            title: title.to_string(),
            subtitle: sub.to_string(),
            description: String::new(),
            artwork_url: Some(art.to_string()),
            badge: Some("电台".to_string()),
            track_input: None,
        });
    }
    shelves.push(EditorialShelf {
        title: "私人 FM 与主题电台".to_string(),
        subtitle: "点击立即播放连续电台曲目流".to_string(),
        kind: EditorialShelfKind::RadioStationRow,
        items: st_items,
    });

    if let Ok(j) = ne_get_json("https://music.163.com/api/personalized/djprogram", cookie).await {
        if let Some(arr) = j.get("result").and_then(Value::as_array) {
            let mut dj_items = Vec::new();
            for item in arr.iter().take(10) {
                let main_song = item.pointer("/program/mainSong");
                let Some(song_id) = main_song.and_then(|s| s.get("id")).and_then(Value::as_i64) else {
                    continue;
                };
                let title = item.get("name").and_then(Value::as_str).unwrap_or_default().to_string();
                let sub = item
                    .pointer("/program/radio/name")
                    .and_then(Value::as_str)
                    .or_else(|| item.get("copywriter").and_then(Value::as_str))
                    .unwrap_or("播客电台")
                    .to_string();
                let art = upgrade_https_cover(
                    item.get("picUrl").and_then(Value::as_str).unwrap_or_default(),
                    480,
                );
                dj_items.push(EditorialItem {
                    id: format!("ne:{song_id}"),
                    kind: "ne-song".to_string(),
                    play_kind: "ne-song".to_string(),
                    title,
                    subtitle: sub,
                    badge: "播客".to_string(),
                    artwork_url: art,
                    motion_video_url: None,
                    motion_tall_video_url: None,
                    storefront: "ne".to_string(),
                });
            }
            if !dj_items.is_empty() {
                shelves.push(EditorialShelf {
                    title: "推荐播客节目".to_string(),
                    subtitle: "网易云精选声音电台".to_string(),
                    kind: EditorialShelfKind::SquareShelf,
                    items: dj_items,
                });
            }
        }
    }

    Ok((shelves, cards))
}

/// Parses tracks from a single `/api/v1/radio/get` JSON payload.
pub fn parse_personal_fm_response(json: &Value) -> Vec<AgentTrackInput> {
    json.get("data")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| parse_ne_song_with_privilege(v, v.get("privilege"), None))
                .collect()
        })
        .unwrap_or_default()
}

/// Filters and appends fresh tracks from one FM batch into `out`, skipping any track whose
/// canonical ID is already in `seen_ids` (supporting both `"ne:123"` and `"123"`),
/// returning how many new unique tracks were added.
pub fn merge_fresh_fm_tracks(
    incoming: Vec<AgentTrackInput>,
    seen_ids: &mut HashSet<String>,
    out: &mut Vec<AgentTrackInput>,
) -> usize {
    let mut added = 0usize;
    for tr in incoming {
        let key = strip_ne_id(&tr.id);
        if key.is_empty() {
            continue;
        }
        if seen_ids.insert(key) {
            out.push(tr);
            added += 1;
        }
    }
    added
}

/// Builds a canonical exclusion set from mixed `"ne:123"` / `"123"` IDs.
fn build_fm_seen_set(exclude_ids: &[String], extra_cap: usize) -> HashSet<String> {
    let mut seen = HashSet::with_capacity(exclude_ids.len().saturating_add(extra_cap));
    for raw in exclude_ids {
        let key = strip_ne_id(raw);
        if !key.is_empty() {
            seen.insert(key);
        }
    }
    seen
}

/// Fetches a deduplicated batch of NetEase Personal FM tracks (`/api/v1/radio/get`),
/// calling the endpoint multiple times (with short ~80ms spacing so NetEase rotates recommendations)
/// until `target_count` fresh tracks (not in `exclude_ids`) are gathered or max rounds (5) reached.
pub async fn fetch_personal_fm_batch(
    cookie: Option<&str>,
    exclude_ids: &[String],
    target_count: usize,
) -> Result<Vec<AgentTrackInput>, String> {
    if target_count == 0 {
        return Ok(Vec::new());
    }
    const MAX_ROUNDS: usize = 5;
    let target = target_count.min(30);

    let norm_cookie = cookie
        .map(normalize_netease_cookie)
        .filter(|s| !s.is_empty());
    let eff_cookie = norm_cookie
        .as_deref()
        .or_else(|| cookie.map(str::trim).filter(|s| !s.is_empty()));

    let mut seen_ids = build_fm_seen_set(exclude_ids, target);
    let mut out = Vec::with_capacity(target);
    let mut last_err: Option<String> = None;
    let mut consecutive_errs = 0usize;

    for round in 0..MAX_ROUNDS {
        if round > 0 {
            tokio::time::sleep(Duration::from_millis(80)).await;
        }
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let url = format!("https://music.163.com/api/v1/radio/get?timestamp={ts}&r={round}");
        let res = match ne_eapi_post_json("/api/v1/radio/get", json!({}), eff_cookie).await {
            Ok(j) if !parse_personal_fm_response(&j).is_empty() => Ok(j),
            _ => ne_get_json(&url, eff_cookie).await,
        };
        match res {
            Ok(j) => {
                consecutive_errs = 0;
                let batch = parse_personal_fm_response(&j);
                if batch.is_empty() {
                    let code = j.get("code").and_then(Value::as_i64).unwrap_or(200);
                    if code == 301 {
                        last_err = Some("请先登录网易云音乐账号以获取私人 FM 推荐".to_string());
                    } else if code != 200 {
                        last_err = Some(format!("网易云私人 FM 接口返回异常 (code {code})"));
                    }
                } else {
                    merge_fresh_fm_tracks(batch, &mut seen_ids, &mut out);
                }
                if out.len() >= target {
                    break;
                }
            }
            Err(e) => {
                if last_err.is_none() {
                    last_err = Some(e);
                }
                consecutive_errs += 1;
                if out.is_empty() && consecutive_errs >= 2 {
                    break;
                }
            }
        }
    }

    if out.is_empty() {
        if let Some(err) = last_err {
            return Err(err);
        }
        return Ok(Vec::new());
    }

    Ok(enrich_tracks_missing_artwork(out, eff_cookie).await)
}

/// Marks a Personal FM track as disliked / moved to trash (`/api/radio/trash/add`).
pub async fn fm_trash_song(song_id: &str, cookie: &str) -> Result<(), String> {
    let norm = normalize_netease_cookie(cookie);
    if !has_music_u_cookie(&norm) {
        return Err("请先登录网易云账号后再操作私人 FM 不感兴趣".to_string());
    }
    let sid = strip_ne_id(song_id);
    if sid.is_empty() || !sid.chars().all(|c| c.is_ascii_digit()) {
        return Err(format!("无效的网易云歌曲 ID: {song_id}"));
    }
    let body = json!({
        "songId": sid,
        "alg": "RT",
        "time": 25,
    });
    let plain_url = format!("https://music.163.com/api/radio/trash/add?alg=RT&songId={sid}&time=25");
    let json = ne_eapi_or_get_json("/api/radio/trash/add", body, &plain_url, Some(&norm)).await?;
    let code = json.get("code").and_then(Value::as_i64).unwrap_or(-1);
    if code == 200 {
        Ok(())
    } else {
        let msg = json
            .get("message")
            .or_else(|| json.get("msg"))
            .and_then(Value::as_str)
            .unwrap_or("操作失败");
        Err(format!("私人 FM 移入垃圾桶失败 ({code}): {msg}"))
    }
}

pub async fn fetch_station_tracks(station_id: &str, cookie: Option<&str>) -> Result<Vec<AgentTrackInput>, String> {
    if station_id == "fm" {
        let tracks = fetch_personal_fm_batch(cookie, &[], 9).await?;
        if !tracks.is_empty() {
            return Ok(tracks);
        }
        return Err("未能获取网易云私人 FM 曲目，请稍后重试".to_string());
    }
    // Numeric playlist-backed radio channel (e.g. 19723756 / 3778678)
    let det = fetch_container_detail("ne-playlist", station_id, "网易云电台", cookie).await?;
    Ok(det.tracks)
}

/// Returns `true` if a NetEase playlist represents the user's "我喜欢的音乐" (Liked Songs).
/// NetEase marks the user's liked playlist with `specialType == 5`.
/// When `special_type` is `None`, falls back to matching standard NetEase liked-playlist titles.
pub fn is_liked_music_playlist(title: &str, special_type: Option<i64>) -> bool {
    if let Some(st) = special_type {
        return st == 5;
    }
    let t = title.trim();
    if t.is_empty() || t.contains("不喜欢") || t.contains("不喜歡") {
        return false;
    }
    if t == "我喜欢的音乐"
        || t == "我喜歡的音樂"
        || t.ends_with("喜欢的音乐")
        || t.ends_with("喜歡的音樂")
        || t == "お気に入りの音楽"
        || t == "좋아요 표시한 음악"
    {
        return true;
    }
    let low = t.to_ascii_lowercase();
    low == "my favorite music" || low == "liked songs" || low == "favorite songs"
}

fn extract_cookie_kv_value(cookie: &str, key: &str) -> String {
    let prefix = format!("{key}=");
    for seg in cookie.split(';') {
        let t = seg.trim();
        if let Some(v) = t.strip_prefix(&prefix) {
            return v.trim().to_string();
        }
    }
    String::new()
}

fn parse_heartbeat_response_with_meta(
    json: &Value,
) -> Result<(Vec<AgentTrackInput>, Vec<i64>, HashSet<i64>), String> {
    let code = json.get("code").and_then(Value::as_i64).unwrap_or(200);
    if code == 301 {
        return Err("请先登录网易云音乐账号后再开启心动模式".to_string());
    }
    let arr_opt = json
        .get("data")
        .and_then(Value::as_array)
        .or_else(|| json.pointer("/data/list").and_then(Value::as_array));

    let Some(arr) = arr_opt else {
        if code != 200 {
            let msg = json
                .get("message")
                .or_else(|| json.get("msg"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("网易云心动模式接口返回异常");
            return Err(format!("开启心动模式失败 (code {code}): {msg}"));
        }
        return Ok((Vec::new(), Vec::new(), HashSet::new()));
    };

    if arr.is_empty() && code != 200 {
        let msg = json
            .get("message")
            .or_else(|| json.get("msg"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("网易云心动模式接口返回异常");
        return Err(format!("开启心动模式失败 (code {code}): {msg}"));
    }

    let mut seen_ids = HashSet::with_capacity(arr.len());
    let mut tracks = Vec::with_capacity(arr.len());
    let mut need_enrich_ids = Vec::new();
    let mut missing_priv_ids = HashSet::new();

    for item in arr {
        let song_v = if let Some(si) = item.get("songInfo") {
            if si.is_object() {
                si
            } else if item.get("name").is_some() {
                item
            } else {
                continue;
            }
        } else {
            item
        };
        let priv_v = song_v
            .get("privilege")
            .filter(|p| p.is_object())
            .or_else(|| item.get("privilege").filter(|p| p.is_object()));

        let Some(tr) = parse_ne_song_with_privilege(song_v, priv_v, None) else {
            continue;
        };
        let key = strip_ne_id(&tr.id);
        if key.is_empty() || !seen_ids.insert(key) {
            continue;
        }
        let lacking_priv = priv_v.is_none();
        let lacking_art = tr.artwork_url.is_none();
        if lacking_priv || lacking_art {
            if let Some(num_id) = track_numeric_id(&tr) {
                need_enrich_ids.push(num_id);
                if lacking_priv {
                    missing_priv_ids.insert(num_id);
                }
            }
        }
        tracks.push(tr);
    }

    Ok((tracks, need_enrich_ids, missing_priv_ids))
}

/// Parses a `/api/playmode/intelligence/list` JSON response into deduplicated tracks,
/// supporting both wrapped `data[].songInfo` entries and direct song objects.
pub fn parse_heartbeat_tracks_json(json: &Value) -> Result<Vec<AgentTrackInput>, String> {
    parse_heartbeat_response_with_meta(json).map(|(tracks, _, _)| tracks)
}

async fn enrich_heartbeat_tracks(
    tracks: Vec<AgentTrackInput>,
    need_enrich_ids: &[i64],
    missing_priv_ids: &HashSet<i64>,
    cookie: Option<&str>,
) -> Vec<AgentTrackInput> {
    if need_enrich_ids.is_empty() {
        return tracks;
    }
    let Ok(fetched) = fetch_songs_detail_batch(need_enrich_ids, cookie).await else {
        return tracks;
    };
    let mut by_id: HashMap<i64, AgentTrackInput> = HashMap::with_capacity(fetched.len());
    for tr in fetched {
        if let Some(id) = track_numeric_id(&tr) {
            by_id.insert(id, tr);
        }
    }
    tracks
        .into_iter()
        .map(|mut tr| {
            if let Some(id) = track_numeric_id(&tr) {
                if let Some(rich) = by_id.get(&id) {
                    if tr.artwork_url.is_none() && rich.artwork_url.is_some() {
                        tr.artwork_url = rich.artwork_url.clone();
                    }
                    if missing_priv_ids.contains(&id) && !rich.audio_traits.is_empty() {
                        tr.audio_traits = rich.audio_traits.clone();
                    }
                    if tr.artist_name.trim().is_empty() && !rich.artist_name.trim().is_empty() {
                        tr.artist_name = rich.artist_name.clone();
                    }
                    if tr.album_name.trim().is_empty() && !rich.album_name.trim().is_empty() {
                        tr.album_name = rich.album_name.clone();
                    }
                    if tr.duration_sec <= 0.5 && rich.duration_sec > 0.5 {
                        tr.duration_sec = rich.duration_sec;
                    }
                }
            }
            tr
        })
        .collect()
}

async fn fetch_heartbeat_eapi_fallback(
    clean_sid: &str,
    clean_pid: &str,
    clean_start: &str,
    norm_cookie: &str,
) -> Result<Value, String> {
    let music_u = extract_cookie_kv_value(norm_cookie, "MUSIC_U");
    let csrf = extract_cookie_kv_value(norm_cookie, "__csrf");
    let now_ms = crate::listen_together::now_unix_ms();
    let req_id = format!("{}_{:04}", now_ms, now_ms % 10_000);
    let body = serde_json::json!({
        "songId": clean_sid,
        "type": "fromPlayOne",
        "playlistId": clean_pid,
        "startMusicId": clean_start,
        "count": 1,
        "header": {
            "osver": "Microsoft-Windows-10-Professional-build-22631-64bit",
            "deviceId": "amlight-win-desktop",
            "os": "pc",
            "appver": "3.0.18.203152",
            "versioncode": "140",
            "mobilename": "",
            "buildver": (now_ms / 1000).to_string(),
            "resolution": "1920x1080",
            "__csrf": csrf,
            "channel": "netease",
            "requestId": req_id,
            "MUSIC_U": music_u,
        }
    });
    let payload_str =
        serde_json::to_string(&body).map_err(|e| format!("序列化心动模式请求失败: {e}"))?;
    let params_hex =
        crate::listen_together::eapi_encrypt_params("/api/playmode/intelligence/list", &payload_str);

    let mut last_err = String::from("网易云心动模式 EAPI 请求失败");
    for endpoint in [
        "https://interfacepc.music.163.com/eapi/playmode/intelligence/list",
        "https://interface.music.163.com/eapi/playmode/intelligence/list",
    ] {
        match ne_post_form_json(endpoint, &[("params", params_hex.clone())], Some(norm_cookie))
            .await
        {
            Ok(v) => return Ok(v),
            Err(e) => last_err = e,
        }
    }
    Err(last_err)
}

/// Fetches NetEase Heartbeat / Intelligence Mode tracks (`/api/playmode/intelligence/list`).
/// Requires logged-in NetEase cookie + liked playlist ID (`pid`) + seed song ID (`song_id`, raw numeric or `ne:...`).
pub async fn fetch_heartbeat_tracks(
    song_id: &str,
    playlist_id: &str,
    start_song_id: Option<&str>,
    cookie: &str,
) -> Result<Vec<AgentTrackInput>, String> {
    let norm_cookie = normalize_netease_cookie(cookie);
    if !has_music_u_cookie(&norm_cookie) {
        return Err("请先登录网易云音乐账号后再开启心动模式".to_string());
    }

    let clean_sid = strip_ne_id(song_id);
    let clean_pid = strip_ne_id(playlist_id);
    if clean_pid.is_empty() || !clean_pid.chars().all(|c| c.is_ascii_digit()) {
        return Err("未找到有效的「我喜欢的音乐」歌单 ID".to_string());
    }
    if clean_sid.is_empty() || !clean_sid.chars().all(|c| c.is_ascii_digit()) {
        return Err("「我喜欢的音乐」歌单中暂无可用于开启心动模式的歌曲".to_string());
    }
    let clean_start = start_song_id
        .map(strip_ne_id)
        .filter(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit()))
        .unwrap_or_else(|| clean_sid.clone());

    let mut last_err: Option<String> = None;

    // 1. Primary: POST form to `/api/playmode/intelligence/list`
    let form = [
        ("songId", clean_sid.clone()),
        ("type", "fromPlayOne".to_string()),
        ("playlistId", clean_pid.clone()),
        ("startMusicId", clean_start.clone()),
        ("count", "1".to_string()),
    ];
    match ne_post_form_json(
        "https://music.163.com/api/playmode/intelligence/list",
        &form,
        Some(&norm_cookie),
    )
    .await
    {
        Ok(json) => match parse_heartbeat_response_with_meta(&json) {
            Ok((tracks, enrich_ids, missing_priv)) if !tracks.is_empty() => {
                return Ok(
                    enrich_heartbeat_tracks(tracks, &enrich_ids, &missing_priv, Some(&norm_cookie))
                        .await,
                );
            }
            Ok(_) => {}
            Err(e) => {
                if json.get("code").and_then(Value::as_i64) == Some(301) {
                    return Err(e);
                }
                last_err = Some(e);
            }
        },
        Err(e) => {
            last_err = Some(e);
        }
    }

    // 2. Fallback: GET `/api/playmode/intelligence/list` with `id`/`pid`/`sid` query params
    let query_url = format!(
        "https://music.163.com/api/playmode/intelligence/list?id={clean_sid}&pid={clean_pid}&sid={clean_start}&songId={clean_sid}&playlistId={clean_pid}&startMusicId={clean_start}&type=fromPlayOne&count=1"
    );
    match ne_get_json(&query_url, Some(&norm_cookie)).await {
        Ok(json) => match parse_heartbeat_response_with_meta(&json) {
            Ok((tracks, enrich_ids, missing_priv)) if !tracks.is_empty() => {
                return Ok(
                    enrich_heartbeat_tracks(tracks, &enrich_ids, &missing_priv, Some(&norm_cookie))
                        .await,
                );
            }
            Ok(_) => {}
            Err(e) => {
                if json.get("code").and_then(Value::as_i64) == Some(301) {
                    return Err(e);
                }
                if last_err.is_none() {
                    last_err = Some(e);
                }
            }
        },
        Err(e) => {
            if last_err.is_none() {
                last_err = Some(e);
            }
        }
    }

    // 3. Fallback: PC EAPI `/eapi/playmode/intelligence/list`
    match fetch_heartbeat_eapi_fallback(&clean_sid, &clean_pid, &clean_start, &norm_cookie).await {
        Ok(json) => match parse_heartbeat_response_with_meta(&json) {
            Ok((tracks, enrich_ids, missing_priv)) if !tracks.is_empty() => {
                return Ok(
                    enrich_heartbeat_tracks(tracks, &enrich_ids, &missing_priv, Some(&norm_cookie))
                        .await,
                );
            }
            Ok(_) => {}
            Err(e) => {
                if json.get("code").and_then(Value::as_i64) == Some(301) {
                    return Err(e);
                }
                if last_err.is_none() {
                    last_err = Some(e);
                }
            }
        },
        Err(e) => {
            if last_err.is_none() {
                last_err = Some(e);
            }
        }
    }

    Err(last_err.unwrap_or_else(|| {
        "未能获取心动模式歌单，请确认已登录且「我喜欢的音乐」中有歌曲".to_string()
    }))
}

fn extract_liked_playlist_id_from_user_playlists(json: &Value, uid: u64) -> Option<String> {
    let arr = json.get("playlist").and_then(Value::as_array)?;
    let item_uid = |item: &Value| item.pointer("/creator/userId").and_then(Value::as_u64);
    let item_id = |item: &Value| item.get("id").and_then(extract_positive_i64).map(|n| n.to_string());
    let item_st = |item: &Value| item.get("specialType").and_then(Value::as_i64);
    fn item_name(item: &Value) -> &str {
        item.get("name").and_then(Value::as_str).unwrap_or_default()
    }

    // 1. Owned playlist with specialType == 5
    if let Some(found) = arr.iter().find(|it| item_st(it) == Some(5) && item_uid(it) == Some(uid)) {
        if let Some(id) = item_id(found) {
            return Some(id);
        }
    }
    // 2. Any playlist with specialType == 5
    if let Some(found) = arr.iter().find(|it| item_st(it) == Some(5)) {
        if let Some(id) = item_id(found) {
            return Some(id);
        }
    }
    // 3. Owned playlist matching liked title
    if let Some(found) = arr
        .iter()
        .find(|it| item_uid(it) == Some(uid) && is_liked_music_playlist(item_name(it), None))
    {
        if let Some(id) = item_id(found) {
            return Some(id);
        }
    }
    // 4. Fallback title match
    arr.iter()
        .find(|it| is_liked_music_playlist(item_name(it), None))
        .and_then(item_id)
}

/// Finds the logged-in user's "我喜欢的音乐" (`specialType == 5`) playlist ID + first song ID for 1-click Heartbeat launch.
pub async fn fetch_user_liked_playlist_seed(
    uid: u64,
    cookie: &str,
) -> Result<Option<(String, Option<String>)>, String> {
    let norm_cookie = normalize_netease_cookie(cookie);
    if !has_music_u_cookie(&norm_cookie) {
        return Err("请先登录网易云音乐账号后再开启心动模式".to_string());
    }
    let effective_uid = if uid > 0 {
        uid
    } else {
        let acct = verify_account(&norm_cookie).await?;
        if !acct.logged_in || acct.uid == 0 {
            return Err("请先登录网易云音乐账号后再开启心动模式".to_string());
        }
        acct.uid
    };

    let url = format!("https://music.163.com/api/user/playlist?uid={effective_uid}&limit=50&offset=0");
    let json = ne_get_json(&url, Some(&norm_cookie)).await?;
    if json.get("code").and_then(Value::as_i64) == Some(301) {
        return Err("请先登录网易云音乐账号后再开启心动模式".to_string());
    }
    let Some(liked_pid) = extract_liked_playlist_id_from_user_playlists(&json, effective_uid)
    else {
        return Ok(None);
    };

    let det_url = format!("https://music.163.com/api/v6/playlist/detail?id={liked_pid}&n=10&s=0");
    let first_song_id = match ne_get_json(&det_url, Some(&norm_cookie)).await {
        Ok(det_json) => select_liked_playlist_seed_track_id(&det_json),
        Err(_) => None,
    };

    Ok(Some((liked_pid, first_song_id)))
}

/// Fast single-roundtrip NetEase song search used when merging NetEase songs into Apple Music search.
pub async fn search_songs_only(
    query: &str,
    limit: usize,
    cookie: Option<&str>,
) -> Result<Vec<AgentTrackInput>, String> {
    let clean = query.trim();
    if clean.is_empty() {
        return Ok(Vec::new());
    }
    let lim = limit.clamp(1, 30);
    let enc: String = url::form_urlencoded::byte_serialize(clean.as_bytes()).collect();
    let u_songs = format!("https://music.163.com/api/cloudsearch/pc?s={enc}&type=1&limit={lim}&offset=0");
    let mut songs = Vec::new();
    let eapi_res = ne_eapi_post_json(
        "/api/cloudsearch/pc",
        json!({"s": clean, "type": 1, "limit": lim, "offset": 0, "total": true}),
        cookie,
    )
    .await;
    let first_json = match eapi_res {
        Ok(j) if j.pointer("/result/songs").and_then(Value::as_array).is_some_and(|a| !a.is_empty()) => {
            Ok(j)
        }
        _ => ne_post_form_json(&u_songs, &[], cookie).await,
    };
    if let Ok(j) = first_json {
        if let Some(arr) = j.pointer("/result/songs").and_then(Value::as_array) {
            for v in arr {
                if let Some(tr) = parse_ne_song(v, None) {
                    songs.push(tr);
                }
            }
        }
    }
    if songs.is_empty() {
        let u_legacy = format!("https://music.163.com/api/search/get/?s={enc}&type=1&limit={lim}&offset=0");
        if let Ok(j) = ne_post_form_json(&u_legacy, &[], cookie).await {
            if let Some(arr) = j.pointer("/result/songs").and_then(Value::as_array) {
                let ids: Vec<i64> = arr
                    .iter()
                    .filter_map(|v| v.get("id").and_then(Value::as_i64))
                    .take(lim)
                    .collect();
                if !ids.is_empty() {
                    if let Ok(enriched) = fetch_songs_detail_batch(&ids, cookie).await {
                        if !enriched.is_empty() {
                            return Ok(enriched);
                        }
                    }
                }
                for v in arr {
                    if let Some(tr) = parse_ne_song(v, None) {
                        songs.push(tr);
                    }
                }
            }
        }
    }
    Ok(songs)
}

#[derive(Clone, Debug, PartialEq)]
pub struct NetEaseLyricSearchCandidate {
    pub id: i64,
    pub name: String,
    pub artists: String,
    pub album: String,
    pub alias: String,
    pub duration_sec: f64,
}

/// Parses NetEase `/api/cloudsearch/pc` (`ar`/`al`/`dt`/`alia`) or legacy `/api/search/get`
/// (`artists`/`album`/`duration`/`alias`) song arrays into lightweight lyric-matching candidates.
pub fn parse_netease_search_candidates_json(json: &Value) -> Vec<NetEaseLyricSearchCandidate> {
    let Some(songs) = json.pointer("/result/songs").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(songs.len());
    for s in songs {
        let Some(id) = s.get("id").and_then(extract_positive_i64) else {
            continue;
        };
        let name = s
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string();
        if name.is_empty() {
            continue;
        }
        let artists = s
            .get("ar")
            .or_else(|| s.get("artists"))
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|a| a.get("name").and_then(Value::as_str))
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join(", ")
            })
            .unwrap_or_default();
        let album = s
            .get("al")
            .or_else(|| s.get("album"))
            .and_then(|a| a.get("name"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string();
        let alias = s
            .get("alia")
            .or_else(|| s.get("alias"))
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .unwrap_or_default();
        let dur_ms = s
            .get("dt")
            .or_else(|| s.get("duration"))
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        let duration_sec = if dur_ms.is_finite() && dur_ms > 0.0 {
            if dur_ms > 1000.0 {
                dur_ms / 1000.0
            } else {
                dur_ms
            }
        } else {
            0.0
        };
        out.push(NetEaseLyricSearchCandidate {
            id,
            name,
            artists,
            album,
            alias,
            duration_sec,
        });
    }
    out
}

/// Authenticated EAPI `/api/cloudsearch/pc` candidate search for strict lyrics matching
/// (using active NetEase cookie, with plain `/api/cloudsearch/pc` and `/api/search/get` fallbacks).
pub async fn search_song_candidates_for_match(
    query: &str,
    limit: usize,
    cookie: Option<&str>,
) -> Result<Vec<NetEaseLyricSearchCandidate>, String> {
    let clean = query.trim();
    if clean.is_empty() {
        return Ok(Vec::new());
    }
    let lim = limit.clamp(1, 30);
    let eapi_res = ne_eapi_post_json(
        "/api/cloudsearch/pc",
        json!({"s": clean, "type": 1, "limit": lim, "offset": 0, "total": true}),
        cookie,
    )
    .await;
    if let Ok(j) = eapi_res {
        let cands = parse_netease_search_candidates_json(&j);
        if !cands.is_empty() {
            return Ok(cands);
        }
    }
    let enc: String = url::form_urlencoded::byte_serialize(clean.as_bytes()).collect();
    let u_cloud =
        format!("https://music.163.com/api/cloudsearch/pc?s={enc}&type=1&limit={lim}&offset=0");
    if let Ok(j) = ne_post_form_json(&u_cloud, &[], cookie).await {
        let cands = parse_netease_search_candidates_json(&j);
        if !cands.is_empty() {
            return Ok(cands);
        }
    }
    let u_legacy =
        format!("https://music.163.com/api/search/get/?s={enc}&type=1&limit={lim}&offset=0");
    let j = ne_post_form_json(&u_legacy, &[], cookie).await?;
    Ok(parse_netease_search_candidates_json(&j))
}

pub async fn search_catalog(
    query: &str,
    cookie: Option<&str>,
) -> Result<(Vec<NetEaseCard>, Vec<NetEaseCard>, Vec<NetEaseCard>, Vec<AgentTrackInput>), String> {
    let enc: String = url::form_urlencoded::byte_serialize(query.trim().as_bytes()).collect();
    // Use `/api/cloudsearch/pc` so song results ALREADY carry full album cover (`al.picUrl`),
    // duration (`dt`), and Hi-Res/Lossless flags in ONE single round-trip (eliminating the
    // previous blocking sequential `/api/v3/song/detail` round-trip!).
    let u_songs = format!("https://music.163.com/api/cloudsearch/pc?s={enc}&type=1&limit=15&offset=0");
    let u_artists = format!("https://music.163.com/api/cloudsearch/pc?s={enc}&type=100&limit=8&offset=0");
    let u_albums = format!("https://music.163.com/api/cloudsearch/pc?s={enc}&type=10&limit=10&offset=0");
    let u_pls = format!("https://music.163.com/api/cloudsearch/pc?s={enc}&type=1000&limit=10&offset=0");

    let (r_s, r_ar, r_a, r_p) = tokio::join!(
        ne_eapi_or_post_json(
            "/api/cloudsearch/pc",
            json!({"s": query.trim(), "type": 1, "limit": 15, "offset": 0, "total": true}),
            &u_songs,
            &[],
            cookie
        ),
        ne_eapi_or_post_json(
            "/api/cloudsearch/pc",
            json!({"s": query.trim(), "type": 100, "limit": 8, "offset": 0, "total": true}),
            &u_artists,
            &[],
            cookie
        ),
        ne_eapi_or_post_json(
            "/api/cloudsearch/pc",
            json!({"s": query.trim(), "type": 10, "limit": 10, "offset": 0, "total": true}),
            &u_albums,
            &[],
            cookie
        ),
        ne_eapi_or_post_json(
            "/api/cloudsearch/pc",
            json!({"s": query.trim(), "type": 1000, "limit": 10, "offset": 0, "total": true}),
            &u_pls,
            &[],
            cookie
        ),
    );

    let mut songs = Vec::new();
    if let Ok(j) = r_s {
        if let Some(arr) = j.pointer("/result/songs").and_then(Value::as_array) {
            for v in arr {
                if let Some(tr) = parse_ne_song(v, None) {
                    songs.push(tr);
                }
            }
        }
    }
    // Graceful fallback to legacy `/api/search/get` only if `cloudsearch/pc` yielded zero songs
    if songs.is_empty() {
        let u_legacy = format!("https://music.163.com/api/search/get/?s={enc}&type=1&limit=15&offset=0");
        if let Ok(j) = ne_post_form_json(&u_legacy, &[], cookie).await {
            if let Some(arr) = j.pointer("/result/songs").and_then(Value::as_array) {
                let ids: Vec<i64> = arr
                    .iter()
                    .filter_map(|v| v.get("id").and_then(Value::as_i64))
                    .take(15)
                    .collect();
                if !ids.is_empty() {
                    if let Ok(enriched) = fetch_songs_detail_batch(&ids, cookie).await {
                        if !enriched.is_empty() {
                            songs = enriched;
                        }
                    }
                }
                if songs.is_empty() {
                    for v in arr {
                        if let Some(tr) = parse_ne_song(v, None) {
                            songs.push(tr);
                        }
                    }
                }
            }
        }
    }

    let mut artists = Vec::new();
    if let Ok(j) = r_ar {
        if let Some(arr) = j.pointer("/result/artists").and_then(Value::as_array) {
            for v in arr {
                let Some(id) = v.get("id").and_then(Value::as_i64) else { continue };
                let title = v.get("name").and_then(Value::as_str).unwrap_or_default().to_string();
                let alb_cnt = v.get("albumSize").and_then(Value::as_u64).unwrap_or(0);
                let subtitle = if alb_cnt > 0 {
                    format!("艺人 · {alb_cnt} 张专辑")
                } else {
                    "网易云艺人".to_string()
                };
                let art = upgrade_https_cover(
                    v.get("img1v1Url")
                        .or_else(|| v.get("picUrl"))
                        .and_then(Value::as_str)
                        .unwrap_or_default(),
                    480,
                );
                artists.push(NetEaseCard {
                    id: id.to_string(),
                    kind: "ne-artist".to_string(),
                    title,
                    subtitle,
                    description: String::new(),
                    artwork_url: if art.is_empty() { None } else { Some(art) },
                    badge: Some("艺人".to_string()),
                    track_input: None,
                });
            }
        }
    }

    let mut albums = Vec::new();
    if let Ok(j) = r_a {
        if let Some(arr) = j.pointer("/result/albums").and_then(Value::as_array) {
            for v in arr {
                let Some(id) = v.get("id").and_then(Value::as_i64) else { continue };
                let title = v.get("name").and_then(Value::as_str).unwrap_or_default().to_string();
                let artist = v
                    .pointer("/artist/name")
                    .and_then(Value::as_str)
                    .unwrap_or("网易云专辑")
                    .to_string();
                let art = upgrade_https_cover(
                    v.get("picUrl")
                        .or_else(|| v.get("blurPicUrl"))
                        .and_then(Value::as_str)
                        .unwrap_or_default(),
                    480,
                );
                albums.push(NetEaseCard {
                    id: id.to_string(),
                    kind: "ne-album".to_string(),
                    title,
                    subtitle: artist,
                    description: String::new(),
                    artwork_url: if art.is_empty() { None } else { Some(art) },
                    badge: Some("专辑".to_string()),
                    track_input: None,
                });
            }
        }
    }

    let mut playlists = Vec::new();
    if let Ok(j) = r_p {
        if let Some(arr) = j.pointer("/result/playlists").and_then(Value::as_array) {
            for v in arr {
                let Some(id) = v.get("id").and_then(Value::as_i64) else { continue };
                let title = v.get("name").and_then(Value::as_str).unwrap_or_default().to_string();
                let creator = v
                    .pointer("/creator/nickname")
                    .and_then(Value::as_str)
                    .unwrap_or("网易云歌单")
                    .to_string();
                let art = upgrade_https_cover(
                    v.get("coverImgUrl").and_then(Value::as_str).unwrap_or_default(),
                    480,
                );
                playlists.push(NetEaseCard {
                    id: id.to_string(),
                    kind: "ne-playlist".to_string(),
                    title,
                    subtitle: creator,
                    description: String::new(),
                    artwork_url: if art.is_empty() { None } else { Some(art) },
                    badge: Some("歌单".to_string()),
                    track_input: None,
                });
            }
        }
    }

    Ok((artists, albums, playlists, songs))
}

/// Extracts ordered, deduplicated positive numeric track IDs from a NetEase
/// `/api/v6/playlist/detail` `playlist` object's `trackIds` array, capped at `max_tracks`.
pub fn extract_playlist_track_ids(playlist: &Value, max_tracks: usize) -> Vec<i64> {
    if max_tracks == 0 {
        return Vec::new();
    }
    let Some(arr) = playlist.get("trackIds").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut seen = HashSet::with_capacity(arr.len().min(max_tracks));
    let mut out = Vec::with_capacity(arr.len().min(max_tracks));
    for item in arr {
        let Some(id) = item.get("id").and_then(extract_positive_i64) else {
            continue;
        };
        if seen.insert(id) {
            out.push(id);
            if out.len() >= max_tracks {
                break;
            }
        }
    }
    out
}

/// Splits an ordered slice of NetEase song IDs into deduplicated request chunks
/// (skipping non-positive IDs and capping total IDs at `max_tracks`).
pub fn plan_song_detail_chunks(ids: &[i64], chunk_size: usize, max_tracks: usize) -> Vec<Vec<i64>> {
    if ids.is_empty() || max_tracks == 0 {
        return Vec::new();
    }
    let step = chunk_size.max(1);
    let mut seen = HashSet::with_capacity(ids.len().min(max_tracks));
    let mut unique = Vec::with_capacity(ids.len().min(max_tracks));
    for &id in ids {
        if id > 0 && seen.insert(id) {
            unique.push(id);
            if unique.len() >= max_tracks {
                break;
            }
        }
    }
    unique.chunks(step).map(|c| c.to_vec()).collect()
}

/// Builds the `/api/v3/song/detail` `c` form parameter JSON array for one chunk of song IDs.
pub fn build_song_detail_c_param(chunk_ids: &[i64]) -> String {
    let mut out = String::with_capacity(chunk_ids.len() * 18 + 2);
    out.push('[');
    for (idx, &id) in chunk_ids.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        out.push_str(r#"{"id":"#);
        out.push_str(&id.to_string());
        out.push('}');
    }
    out.push(']');
    out
}

fn build_privilege_map(json: &Value) -> HashMap<i64, &Value> {
    let mut priv_by_id: HashMap<i64, &Value> = HashMap::new();
    if let Some(parr) = json.get("privileges").and_then(Value::as_array) {
        for p in parr {
            if let Some(pid) = p.get("id").and_then(extract_positive_i64) {
                priv_by_id.insert(pid, p);
            }
        }
    }
    priv_by_id
}

/// Parses inline tracks from a `/api/v6/playlist/detail` response while joining the top-level
/// `privileges` array by song ID (never stamping the playlist cover onto individual tracks).
pub fn parse_playlist_detail_inline_tracks(json: &Value) -> Vec<AgentTrackInput> {
    let priv_by_id = build_privilege_map(json);
    json.pointer("/playlist/tracks")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| {
                    let pid = v.get("id").and_then(extract_positive_i64);
                    let priv_opt = v
                        .get("privilege")
                        .filter(|p| p.is_object())
                        .or_else(|| pid.and_then(|id| priv_by_id.get(&id).copied()));
                    parse_ne_song_with_privilege(v, priv_opt, None)
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Picks the first playable seed track ID from a `/api/v6/playlist/detail` payload by checking
/// both per-track `privilege.st` and top-level `privileges[id].st >= 0`.
fn select_liked_playlist_seed_track_id(det_json: &Value) -> Option<String> {
    let pl = det_json.get("playlist")?;
    let priv_by_id = build_privilege_map(det_json);
    if let Some(tracks) = pl.get("tracks").and_then(Value::as_array) {
        if let Some(id) = tracks
            .iter()
            .find(|t| {
                let tid = t.get("id").and_then(extract_positive_i64);
                let st = t
                    .get("privilege")
                    .filter(|p| p.is_object())
                    .or_else(|| tid.and_then(|id| priv_by_id.get(&id).copied()))
                    .and_then(|p| p.get("st"))
                    .and_then(Value::as_i64)
                    .unwrap_or(0);
                st >= 0
            })
            .and_then(|t| t.get("id").and_then(extract_positive_i64))
        {
            return Some(id.to_string());
        }
        if let Some(id) = tracks
            .iter()
            .find_map(|t| t.get("id").and_then(extract_positive_i64))
        {
            return Some(id.to_string());
        }
    }
    extract_playlist_track_ids(pl, 1)
        .first()
        .map(|id| id.to_string())
}

/// Parses tracks from a `/api/v3/song/detail` JSON response (never stamping a shared fallback cover)
/// and joins matching entries from the sibling `privileges` array for accurate VIP/play/download status.
pub fn parse_song_detail_response(json: &Value) -> Vec<AgentTrackInput> {
    let priv_by_id = build_privilege_map(json);
    json.get("songs")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| {
                    let pid = v.get("id").and_then(extract_positive_i64);
                    let priv_opt = v
                        .get("privilege")
                        .filter(|p| p.is_object())
                        .or_else(|| pid.and_then(|id| priv_by_id.get(&id).copied()));
                    parse_ne_song_with_privilege(v, priv_opt, None)
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Reorders a collection of parsed NetEase tracks to match `ordered_ids` exactly
/// (deduplicating repeated IDs and keeping whichever duplicate carries valid artwork).
pub fn order_tracks_by_ids(
    ordered_ids: &[i64],
    tracks: Vec<AgentTrackInput>,
) -> Vec<AgentTrackInput> {
    if ordered_ids.is_empty() {
        return tracks;
    }
    let mut by_id: HashMap<i64, AgentTrackInput> = HashMap::with_capacity(tracks.len());
    for tr in tracks {
        let Some(id) = track_numeric_id(&tr) else {
            continue;
        };
        match by_id.get(&id) {
            Some(existing) if existing.artwork_url.is_some() || tr.artwork_url.is_none() => {}
            _ => {
                by_id.insert(id, tr);
            }
        }
    }
    let mut seen = HashSet::with_capacity(ordered_ids.len());
    let mut out = Vec::with_capacity(ordered_ids.len().min(by_id.len()));
    for &id in ordered_ids {
        if seen.insert(id) {
            if let Some(tr) = by_id.remove(&id) {
                out.push(tr);
            }
        }
    }
    out
}

/// Computes which ordered playlist track IDs still need `/api/v3/song/detail` hydration:
/// any ID absent from `inline_tracks` OR present inline without a valid album cover URL.
pub fn compute_missing_playlist_track_ids(
    ordered_ids: &[i64],
    inline_tracks: &[AgentTrackInput],
) -> Vec<i64> {
    if ordered_ids.is_empty() {
        return Vec::new();
    }
    let mut hydrated_with_art: HashSet<i64> = HashSet::with_capacity(inline_tracks.len());
    for tr in inline_tracks {
        if tr.artwork_url.is_some() {
            if let Some(id) = track_numeric_id(tr) {
                hydrated_with_art.insert(id);
            }
        }
    }
    let mut seen = HashSet::new();
    let mut missing = Vec::new();
    for &id in ordered_ids {
        if id > 0 && !hydrated_with_art.contains(&id) && seen.insert(id) {
            missing.push(id);
        }
    }
    missing
}

/// Merges inline `playlist.tracks` with batch-hydrated `song/detail` tracks in exact `ordered_ids`
/// order, preferring entries that have valid album cover artwork and gracefully preserving
/// available tracks on partial batch failure.
pub fn merge_playlist_tracks_in_order(
    ordered_ids: &[i64],
    inline_tracks: Vec<AgentTrackInput>,
    fetched_tracks: Vec<AgentTrackInput>,
) -> Vec<AgentTrackInput> {
    if ordered_ids.is_empty() {
        return if !inline_tracks.is_empty() {
            inline_tracks
        } else {
            fetched_tracks
        };
    }
    let mut by_id: HashMap<i64, AgentTrackInput> =
        HashMap::with_capacity(inline_tracks.len() + fetched_tracks.len());
    for tr in inline_tracks {
        if let Some(id) = track_numeric_id(&tr) {
            by_id.entry(id).or_insert(tr);
        }
    }
    for tr in fetched_tracks {
        let Some(id) = track_numeric_id(&tr) else {
            continue;
        };
        match by_id.get(&id) {
            Some(existing) if existing.artwork_url.is_some() => {}
            Some(_) if tr.artwork_url.is_none() => {}
            _ => {
                by_id.insert(id, tr);
            }
        }
    }
    let mut seen = HashSet::with_capacity(ordered_ids.len());
    let mut out = Vec::with_capacity(ordered_ids.len().min(by_id.len()));
    for &id in ordered_ids {
        if seen.insert(id) {
            if let Some(tr) = by_id.remove(&id) {
                out.push(tr);
            }
        }
    }
    out
}

async fn fetch_songs_detail_single_chunk(
    chunk_ids: &[i64],
    cookie: Option<&str>,
) -> Result<Vec<AgentTrackInput>, String> {
    if chunk_ids.is_empty() {
        return Ok(Vec::new());
    }
    let c_param = build_song_detail_c_param(chunk_ids);
    let json = ne_post_form_json(
        "https://music.163.com/api/v3/song/detail",
        &[("c", c_param)],
        cookie,
    )
    .await?;
    let parsed = parse_song_detail_response(&json);
    if parsed.is_empty() {
        if let Some(code) = json.get("code").and_then(Value::as_i64) {
            if code != 200 {
                return Err(format!("网易云曲目详情接口返回异常 (code {code})"));
            }
        }
    }
    Ok(parsed)
}

async fn fetch_songs_detail_chunk_with_retry(
    chunk_ids: &[i64],
    cookie: Option<&str>,
) -> Result<Vec<AgentTrackInput>, String> {
    let first_err = match fetch_songs_detail_single_chunk(chunk_ids, cookie).await {
        Ok(tracks) => return Ok(tracks),
        Err(e) => e,
    };
    tokio::time::sleep(Duration::from_millis(180)).await;
    if let Ok(tracks) = fetch_songs_detail_single_chunk(chunk_ids, cookie).await {
        return Ok(tracks);
    }
    if chunk_ids.len() > NE_SONG_DETAIL_FALLBACK_CHUNK_SIZE {
        let mut partial = Vec::new();
        let mut sub_err: Option<String> = None;
        for sub in chunk_ids.chunks(NE_SONG_DETAIL_FALLBACK_CHUNK_SIZE) {
            match fetch_songs_detail_single_chunk(sub, cookie).await {
                Ok(batch) => partial.extend(batch),
                Err(e) => {
                    if sub_err.is_none() {
                        sub_err = Some(e);
                    }
                }
            }
        }
        if !partial.is_empty() {
            return Ok(partial);
        }
        if let Some(e) = sub_err {
            return Err(e);
        }
    }
    Err(first_err)
}

async fn enrich_tracks_missing_artwork(
    tracks: Vec<AgentTrackInput>,
    cookie: Option<&str>,
) -> Vec<AgentTrackInput> {
    let missing_ids: Vec<i64> = tracks
        .iter()
        .filter(|t| t.artwork_url.is_none())
        .filter_map(track_numeric_id)
        .collect();
    if missing_ids.is_empty() {
        return tracks;
    }
    let Ok(fetched) = fetch_songs_detail_batch(&missing_ids, cookie).await else {
        return tracks;
    };
    let mut fetched_art: HashMap<i64, String> = HashMap::with_capacity(fetched.len());
    for tr in fetched {
        if let (Some(id), Some(art)) = (track_numeric_id(&tr), tr.artwork_url) {
            fetched_art.insert(id, art);
        }
    }
    tracks
        .into_iter()
        .map(|mut tr| {
            if tr.artwork_url.is_none() {
                if let Some(id) = track_numeric_id(&tr) {
                    if let Some(art) = fetched_art.get(&id) {
                        tr.artwork_url = Some(art.clone());
                    }
                }
            }
            tr
        })
        .collect()
}

pub async fn fetch_songs_detail_batch(
    ids: &[i64],
    cookie: Option<&str>,
) -> Result<Vec<AgentTrackInput>, String> {
    let chunks = plan_song_detail_chunks(ids, NE_SONG_DETAIL_CHUNK_SIZE, NE_PLAYLIST_MAX_TRACKS);
    if chunks.is_empty() {
        return Ok(Vec::new());
    }
    let ordered_ids: Vec<i64> = chunks.iter().flat_map(|c| c.iter().copied()).collect();
    if chunks.len() == 1 {
        let tracks = fetch_songs_detail_chunk_with_retry(&chunks[0], cookie).await?;
        return Ok(order_tracks_by_ids(&ordered_ids, tracks));
    }

    let cookie_owned = cookie.map(|s| s.to_string());
    let mut collected = Vec::with_capacity(ordered_ids.len());
    let mut first_err: Option<String> = None;

    for wave in chunks.chunks(NE_SONG_DETAIL_CONCURRENCY) {
        let mut handles = Vec::with_capacity(wave.len());
        for chunk in wave {
            let chunk_ids = chunk.clone();
            let ck = cookie_owned.clone();
            handles.push(tokio::spawn(async move {
                fetch_songs_detail_chunk_with_retry(&chunk_ids, ck.as_deref()).await
            }));
        }
        for handle in handles {
            match handle.await {
                Ok(Ok(batch)) => collected.extend(batch),
                Ok(Err(e)) => {
                    if first_err.is_none() {
                        first_err = Some(e);
                    }
                }
                Err(e) => {
                    if first_err.is_none() {
                        first_err = Some(format!("网易云曲目详情并发任务失败: {e}"));
                    }
                }
            }
        }
    }

    if collected.is_empty() {
        if let Some(err) = first_err {
            return Err(err);
        }
    }
    Ok(order_tracks_by_ids(&ordered_ids, collected))
}

// ============================================================================
// Listening History / Play Records (最近播放 / 听歌排行) & Scrobble Reporting
// ============================================================================

fn format_relative_play_badge(play_time_ms: i64, now_ms: i64) -> Option<String> {
    if play_time_ms <= 0 || now_ms <= 0 {
        return None;
    }
    let diff_secs = (now_ms - play_time_ms).max(0) / 1000;
    let text = if diff_secs < 60 {
        "刚刚".to_string()
    } else if diff_secs < 3600 {
        format!("{} 分钟前", diff_secs / 60)
    } else if diff_secs < 86_400 {
        format!("{} 小时前", diff_secs / 3600)
    } else if diff_secs < 30 * 86_400 {
        format!("{} 天前", diff_secs / 86_400)
    } else {
        format_year_from_ms(play_time_ms)?
    };
    Some(text)
}

/// Parses `/api/play-record/song/list` into ordered `PlayHistoryEntry` items (newest first).
pub fn parse_recent_songs_response(json: &Value, limit: usize) -> Vec<PlayHistoryEntry> {
    let Some(arr) = json.pointer("/data/list").and_then(Value::as_array) else {
        return Vec::new();
    };
    let now_ms = crate::listen_together::now_unix_ms() as i64;
    let cap = limit.clamp(1, 200);
    let mut out = Vec::with_capacity(arr.len().min(cap));
    for row in arr.iter().take(cap) {
        let song_obj = row.get("data").filter(|v| v.is_object()).unwrap_or(row);
        let Some(track) = parse_ne_song(song_obj, None) else {
            continue;
        };
        let play_ms = row.get("playTime").and_then(extract_positive_i64);
        let play_unix = play_ms.map(|ms| (ms / 1000) as u64);
        let badge = play_ms.and_then(|ms| format_relative_play_badge(ms, now_ms));
        out.push(PlayHistoryEntry {
            track,
            played_at_unix: play_unix,
            played_at_ms: play_ms,
            progress_sec: None,
            play_count: None,
            score: None,
            reason: None,
            subtitle_badge: badge,
            context_kind: None,
            context_id: None,
            context_title: None,
        });
    }
    out
}

/// Parses `/api/play-record/playlist/list` or `/api/play-record/album/list` into `(play_time_ms, PlatformCard)`.
pub fn parse_recent_containers_response(
    json: &Value,
    card_kind: &str,
    limit: usize,
) -> Vec<(i64, PlatformCard)> {
    let Some(arr) = json.pointer("/data/list").and_then(Value::as_array) else {
        return Vec::new();
    };
    let cap = limit.clamp(1, 100);
    let mut out = Vec::with_capacity(arr.len().min(cap));
    for row in arr.iter().take(cap) {
        let Some(data) = row.get("data").filter(|v| v.is_object()) else {
            continue;
        };
        let Some(id) = data
            .get("id")
            .and_then(extract_positive_i64)
            .or_else(|| row.get("resourceId").and_then(extract_positive_i64))
        else {
            continue;
        };
        let title = data
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string();
        if title.is_empty() {
            continue;
        }
        let play_ms = row.get("playTime").and_then(extract_positive_i64).unwrap_or(0);
        if card_kind == "ne-album" {
            let artist = data
                .pointer("/artist/name")
                .and_then(Value::as_str)
                .or_else(|| data.pointer("/artists/0/name").and_then(Value::as_str))
                .unwrap_or("网易云专辑")
                .to_string();
            let art = upgrade_https_cover(
                data.get("picUrl")
                    .or_else(|| data.get("blurPicUrl"))
                    .and_then(Value::as_str)
                    .unwrap_or_default(),
                480,
            );
            let sz = data
                .get("size")
                .and_then(Value::as_u64)
                .and_then(|v| u32::try_from(v).ok());
            out.push((
                play_ms,
                PlatformCard {
                    id: id.to_string(),
                    kind: "ne-album".to_string(),
                    title,
                    subtitle: artist,
                    description: String::new(),
                    artwork_url: (!art.is_empty()).then_some(art),
                    badge: Some("最近专辑".to_string()),
                    item_count: sz,
                    ..Default::default()
                },
            ));
        } else {
            let creator = data
                .pointer("/creator/nickname")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("网易云歌单");
            let cnt = data.get("trackCount").and_then(Value::as_u64).unwrap_or(0);
            let subtitle = if cnt > 0 {
                format!("{creator} · {cnt} 首")
            } else {
                creator.to_string()
            };
            let art = upgrade_https_cover(
                data.get("coverImgUrl")
                    .or_else(|| data.get("picUrl"))
                    .and_then(Value::as_str)
                    .unwrap_or_default(),
                480,
            );
            let pc = data
                .get("playCount")
                .and_then(Value::as_f64)
                .filter(|&v| v > 0.0)
                .map(|v| v as u64);
            out.push((
                play_ms,
                PlatformCard {
                    id: id.to_string(),
                    kind: "ne-playlist".to_string(),
                    title,
                    subtitle,
                    description: String::new(),
                    artwork_url: (!art.is_empty()).then_some(art),
                    badge: Some("最近歌单".to_string()),
                    play_count: pc,
                    item_count: u32::try_from(cnt).ok().filter(|&v| v > 0),
                    ..Default::default()
                },
            ));
        }
    }
    out
}

/// Parses `/api/v1/play/record` (`weekData` for `Week`, `allData` for `AllTime`) into ranked
/// `PlayHistoryEntry` rows carrying `play_count`, normalized `score`, and compact right-side badge.
pub fn parse_play_record_response(json: &Value, period: PlayRecordPeriod) -> Vec<PlayHistoryEntry> {
    let key = match period {
        PlayRecordPeriod::Week => "weekData",
        PlayRecordPeriod::AllTime => "allData",
    };
    let Some(arr) = json.get(key).and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(arr.len());
    for row in arr.iter().take(100) {
        let Some(song_v) = row.get("song").filter(|v| v.is_object()) else {
            continue;
        };
        let Some(track) = parse_ne_song(song_v, None) else {
            continue;
        };
        let play_count = row
            .get("playCount")
            .and_then(Value::as_u64)
            .filter(|&c| c > 0);
        let score = row
            .get("score")
            .and_then(Value::as_f64)
            .filter(|s| s.is_finite() && *s >= 0.0)
            .map(|s| s.clamp(0.0, 100.0) as f32);
        let subtitle_badge = if let Some(cnt) = play_count {
            Some(format!("播放 {cnt} 次"))
        } else {
            score.map(|s| format!("热度 {:.0}%", s))
        };
        out.push(PlayHistoryEntry {
            track,
            played_at_unix: None,
            played_at_ms: None,
            progress_sec: None,
            play_count,
            score,
            reason: None,
            subtitle_badge,
            context_kind: None,
            context_id: None,
            context_title: None,
        });
    }
    out
}

pub async fn fetch_recent_songs(
    cookie: &str,
    limit: usize,
) -> Result<Vec<PlayHistoryEntry>, String> {
    let norm = normalize_netease_cookie(cookie);
    if !has_music_u_cookie(&norm) {
        return Err("请先登录网易云音乐账号以查看最近播放".to_string());
    }
    let lim = limit.clamp(1, 100);
    let plain_url = format!("https://music.163.com/api/play-record/song/list?limit={lim}");
    let json = ne_eapi_or_get_json(
        "/api/play-record/song/list",
        json!({"limit": lim}),
        &plain_url,
        Some(&norm),
    )
    .await?;
    let code = json.get("code").and_then(Value::as_i64).unwrap_or(200);
    if code == 301 {
        return Err("请先登录网易云音乐账号以查看最近播放".to_string());
    }
    let mut entries = parse_recent_songs_response(&json, lim);
    let missing_art = entries.iter().any(|e| e.track.artwork_url.is_none());
    if missing_art {
        let tracks: Vec<AgentTrackInput> = entries.iter().map(|e| e.track.clone()).collect();
        let enriched = enrich_tracks_missing_artwork(tracks, Some(&norm)).await;
        for (entry, tr) in entries.iter_mut().zip(enriched.into_iter()) {
            entry.track = tr;
        }
    }
    Ok(entries)
}

pub async fn fetch_recent_playlists(
    cookie: &str,
    limit: usize,
) -> Result<Vec<PlatformCard>, String> {
    let norm = normalize_netease_cookie(cookie);
    if !has_music_u_cookie(&norm) {
        return Ok(Vec::new());
    }
    let lim = limit.clamp(1, 50);
    let plain_url = format!("https://music.163.com/api/play-record/playlist/list?limit={lim}");
    let json = ne_eapi_or_get_json(
        "/api/play-record/playlist/list",
        json!({"limit": lim}),
        &plain_url,
        Some(&norm),
    )
    .await?;
    Ok(parse_recent_containers_response(&json, "ne-playlist", lim)
        .into_iter()
        .map(|(_, c)| c)
        .collect())
}

pub async fn fetch_recent_albums(
    cookie: &str,
    limit: usize,
) -> Result<Vec<PlatformCard>, String> {
    let norm = normalize_netease_cookie(cookie);
    if !has_music_u_cookie(&norm) {
        return Ok(Vec::new());
    }
    let lim = limit.clamp(1, 50);
    let plain_url = format!("https://music.163.com/api/play-record/album/list?limit={lim}");
    let json = ne_eapi_or_get_json(
        "/api/play-record/album/list",
        json!({"limit": lim}),
        &plain_url,
        Some(&norm),
    )
    .await?;
    Ok(parse_recent_containers_response(&json, "ne-album", lim)
        .into_iter()
        .map(|(_, c)| c)
        .collect())
}

pub async fn fetch_play_record(
    uid: u64,
    period: PlayRecordPeriod,
    cookie: &str,
) -> Result<Vec<PlayHistoryEntry>, String> {
    let norm = normalize_netease_cookie(cookie);
    if !has_music_u_cookie(&norm) {
        return Err("请先登录网易云音乐账号以查看听歌排行".to_string());
    }
    let effective_uid = if uid > 0 {
        uid
    } else {
        let acct = verify_account(&norm).await?;
        if !acct.logged_in || acct.uid == 0 {
            return Err("请先登录网易云音乐账号以查看听歌排行".to_string());
        }
        acct.uid
    };
    let type_code: i64 = match period {
        PlayRecordPeriod::Week => 1,
        PlayRecordPeriod::AllTime => 0,
    };
    let plain_url =
        format!("https://music.163.com/api/v1/play/record?uid={effective_uid}&type={type_code}");
    let json = ne_eapi_or_get_json(
        "/api/v1/play/record",
        json!({"uid": effective_uid.to_string(), "type": type_code}),
        &plain_url,
        Some(&norm),
    )
    .await?;
    let code = json.get("code").and_then(Value::as_i64).unwrap_or(200);
    if code == -2 {
        return Ok(Vec::new());
    }
    if code == 301 {
        return Err("请先登录网易云音乐账号以查看听歌排行".to_string());
    }
    let mut entries = parse_play_record_response(&json, period);
    if entries.iter().any(|e| e.track.artwork_url.is_none()) {
        let tracks: Vec<AgentTrackInput> = entries.iter().map(|e| e.track.clone()).collect();
        let enriched = enrich_tracks_missing_artwork(tracks, Some(&norm)).await;
        for (entry, tr) in entries.iter_mut().zip(enriched.into_iter()) {
            entry.track = tr;
        }
    }
    Ok(entries)
}

/// Fetches the complete NetEase cloud listening history bundle (Recent Songs, Recent Playlists &
/// Albums merged chronologically, Weekly Play Ranking, and All-Time Play Ranking) in parallel.
pub async fn fetch_play_history_bundle(
    cookie: Option<&str>,
    uid: u64,
) -> Result<PlayHistoryBundle, String> {
    let norm = cookie
        .map(normalize_netease_cookie)
        .filter(|s| !s.is_empty());
    let Some(norm_ck) = norm else {
        return Ok(PlayHistoryBundle {
            recent_tracks: Vec::new(),
            recent_containers: Vec::new(),
            top_week: Vec::new(),
            top_all_time: Vec::new(),
            supports_cloud_history: true,
            supports_top_rank: true,
            note: Some("登录网易云音乐账号后可同步云端最近播放与听歌排行".to_string()),
        });
    };

    let effective_uid = if uid > 0 {
        uid
    } else {
        verify_account(&norm_ck)
            .await
            .ok()
            .filter(|a| a.logged_in)
            .map(|a| a.uid)
            .unwrap_or(0)
    };

    let recent_songs_fut = fetch_recent_songs(&norm_ck, 100);
    let recent_pl_fut = ne_eapi_or_get_json(
        "/api/play-record/playlist/list",
        json!({"limit": 24}),
        "https://music.163.com/api/play-record/playlist/list?limit=24",
        Some(&norm_ck),
    );
    let recent_alb_fut = ne_eapi_or_get_json(
        "/api/play-record/album/list",
        json!({"limit": 24}),
        "https://music.163.com/api/play-record/album/list?limit=24",
        Some(&norm_ck),
    );
    let week_fut = async {
        if effective_uid > 0 {
            fetch_play_record(effective_uid, PlayRecordPeriod::Week, &norm_ck)
                .await
                .unwrap_or_default()
        } else {
            Vec::new()
        }
    };
    let all_fut = async {
        if effective_uid > 0 {
            fetch_play_record(effective_uid, PlayRecordPeriod::AllTime, &norm_ck)
                .await
                .unwrap_or_default()
        } else {
            Vec::new()
        }
    };

    let (songs_res, pl_res, alb_res, top_week, top_all_time) =
        tokio::join!(recent_songs_fut, recent_pl_fut, recent_alb_fut, week_fut, all_fut);

    let recent_tracks = songs_res.unwrap_or_default();
    let mut timed_containers: Vec<(i64, PlatformCard)> = Vec::new();
    if let Ok(j) = pl_res {
        timed_containers.extend(parse_recent_containers_response(&j, "ne-playlist", 24));
    }
    if let Ok(j) = alb_res {
        timed_containers.extend(parse_recent_containers_response(&j, "ne-album", 24));
    }
    timed_containers.sort_by(|a, b| b.0.cmp(&a.0));
    let recent_containers: Vec<PlatformCard> =
        timed_containers.into_iter().map(|(_, c)| c).collect();

    let note = if recent_tracks.is_empty() && top_week.is_empty() && top_all_time.is_empty() {
        Some("暂无云端听歌记录（若在网易云隐私设置中隐藏了听歌排行，排行将为空）".to_string())
    } else {
        None
    };

    Ok(PlayHistoryBundle {
        recent_tracks,
        recent_containers,
        top_week,
        top_all_time,
        supports_cloud_history: true,
        supports_top_rank: true,
        note,
    })
}

/// Builds the `/api/feedback/weblog` JSON payload for a `PlayReportEvent` (validated numeric song ID).
pub fn build_scrobble_weblog_payload(event: &PlayReportEvent) -> Option<Value> {
    let sid = strip_ne_id(&event.track.id);
    let sid_num = sid.parse::<i64>().ok().filter(|&id| id > 0)?;
    let played_secs = (event.played_sec.round() as i64).clamp(1, 86_400);
    let source = match event.source_kind.as_deref().unwrap_or("") {
        "ne-album" | "albums" => "album",
        "ne-artist" | "artists" => "artist",
        "ne-daily" | "ne-daily-history" => "dailyrecommend",
        "ne-station" => "fm",
        _ => "list",
    };
    let source_id = event
        .source_id
        .as_deref()
        .map(strip_ne_id)
        .filter(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit()))
        .unwrap_or_else(|| "0".to_string());
    let end = if event.completed { "playend" } else { "ui" };

    let logs = json!([{
        "action": "play",
        "json": {
            "download": 0,
            "end": end,
            "id": sid_num,
            "sourceId": source_id,
            "time": played_secs,
            "type": "song",
            "wifi": 0,
            "source": source,
            "mainsite": 1,
            "content": "",
        }
    }]);
    Some(json!({ "logs": logs.to_string() }))
}

/// Reports a completed or switched NetEase track play to `/api/feedback/weblog` via EAPI
/// (with plain POST fallback). Designed to be called asynchronously off the UI thread.
pub async fn report_play_scrobble(event: &PlayReportEvent, cookie: &str) -> Result<(), String> {
    let norm = normalize_netease_cookie(cookie);
    if !has_music_u_cookie(&norm) {
        return Err("未登录网易云账号，跳过听歌打卡上报".to_string());
    }
    let payload = build_scrobble_weblog_payload(event)
        .ok_or_else(|| format!("无效的网易云上报歌曲 ID: {}", event.track.id))?;
    let logs_str = payload
        .get("logs")
        .and_then(Value::as_str)
        .unwrap_or("[]")
        .to_string();
    let json = ne_eapi_or_post_json(
        "/api/feedback/weblog",
        payload,
        "https://music.163.com/api/feedback/weblog",
        &[("logs", logs_str)],
        Some(&norm),
    )
    .await?;
    let code = json.get("code").and_then(Value::as_i64).unwrap_or(200);
    if code == 200 {
        Ok(())
    } else {
        Err(format!("网易云听歌记录上报失败 (code {code})"))
    }
}

// ============================================================================
// User Library, Liked Songs, Categorized Playlists & Collection Writes
// ============================================================================

/// Categorizes a raw `/api/user/playlist` JSON array into Liked (`specialType == 5`), Created, and Subscribed.
pub fn parse_user_playlists_categorized(json: &Value, uid: u64) -> NetEaseUserPlaylists {
    let mut result = NetEaseUserPlaylists::default();
    let Some(arr) = json.get("playlist").and_then(Value::as_array) else {
        return result;
    };
    let mut seen = HashSet::new();
    for item in arr {
        let Some(id) = item.get("id").and_then(extract_positive_i64) else {
            continue;
        };
        if !seen.insert(id) {
            continue;
        }
        let title = item
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let cnt = item.get("trackCount").and_then(Value::as_u64).unwrap_or(0);
        let creator_uid = item.pointer("/creator/userId").and_then(Value::as_u64);
        let subscribed_flag = item
            .get("subscribed")
            .and_then(Value::as_bool)
            .unwrap_or_else(|| uid > 0 && creator_uid.is_some_and(|c| c != uid));
        let special_type = item.get("specialType").and_then(Value::as_i64);
        let is_owned = uid == 0 || creator_uid == Some(uid);
        let is_liked = is_owned && is_liked_music_playlist(&title, special_type);
        let art = upgrade_https_cover(
            item.get("coverImgUrl")
                .and_then(Value::as_str)
                .unwrap_or_default(),
            480,
        );
        let play_count = item
            .get("playCount")
            .and_then(Value::as_f64)
            .filter(|&v| v > 0.0)
            .map(|v| v as u64);
        let badge = if is_liked {
            "我喜欢"
        } else if !subscribed_flag && is_owned {
            "自建歌单"
        } else {
            "收藏歌单"
        };
        let card = PlatformCard {
            id: id.to_string(),
            kind: "ne-playlist".to_string(),
            title,
            subtitle: format!("{cnt} 首歌曲"),
            description: item
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            artwork_url: (!art.is_empty()).then_some(art),
            badge: Some(badge.to_string()),
            track_input: None,
            play_count,
            item_count: u32::try_from(cnt).ok().filter(|&v| v > 0),
            motion_video_url: None,
            motion_tall_video_url: None,
        };
        if is_liked && result.liked.is_none() {
            result.liked = Some(card);
        } else if !subscribed_flag && is_owned {
            result.created.push(card);
        } else {
            result.subscribed.push(card);
        }
    }
    result
}

pub async fn fetch_user_playlists_categorized(
    uid: u64,
    cookie: &str,
) -> Result<NetEaseUserPlaylists, String> {
    let norm = normalize_netease_cookie(cookie);
    if !has_music_u_cookie(&norm) {
        return Ok(NetEaseUserPlaylists::default());
    }
    let effective_uid = if uid > 0 {
        uid
    } else {
        let acct = verify_account(&norm).await?;
        if !acct.logged_in || acct.uid == 0 {
            return Ok(NetEaseUserPlaylists::default());
        }
        acct.uid
    };
    let mut all_raw: Vec<Value> = Vec::new();
    let mut offset = 0usize;
    for _page in 0..20 {
        let plain_url = format!(
            "https://music.163.com/api/user/playlist?uid={effective_uid}&limit=100&offset={offset}"
        );
        let json = match ne_eapi_or_get_json(
            "/api/user/playlist",
            json!({
                "uid": effective_uid.to_string(),
                "limit": 100,
                "offset": offset,
                "includeVideo": false,
            }),
            &plain_url,
            Some(&norm),
        )
        .await
        {
            Ok(j) => j,
            Err(e) if all_raw.is_empty() => return Err(e),
            Err(_) => break,
        };
        let Some(arr) = json.get("playlist").and_then(Value::as_array) else {
            break;
        };
        if arr.is_empty() {
            break;
        }
        let batch_len = arr.len();
        all_raw.extend(arr.iter().cloned());
        let more = json.get("more").and_then(Value::as_bool).unwrap_or(false);
        if !more || batch_len < 100 {
            break;
        }
        offset += 100;
    }
    Ok(parse_user_playlists_categorized(
        &json!({ "playlist": all_raw }),
        effective_uid,
    ))
}

pub async fn fetch_user_playlists(uid: u64, cookie: &str) -> Result<Vec<NetEaseCard>, String> {
    if uid == 0 || cookie.trim().is_empty() {
        return Ok(Vec::new());
    }
    let cat = fetch_user_playlists_categorized(uid, cookie).await?;
    let mut out = Vec::with_capacity(
        cat.created.len() + cat.subscribed.len() + usize::from(cat.liked.is_some()),
    );
    if let Some(liked) = cat.liked {
        out.push(NetEaseCard::from_platform_card(&liked));
    }
    for c in cat.created {
        out.push(NetEaseCard::from_platform_card(&c));
    }
    for c in cat.subscribed {
        out.push(NetEaseCard::from_platform_card(&c));
    }
    Ok(out)
}

/// Returns the set of canonical numeric song IDs liked ("红心") by the logged-in user (`/api/song/like/get`).
pub async fn fetch_liked_song_ids(uid: u64, cookie: &str) -> Result<HashSet<String>, String> {
    let norm = normalize_netease_cookie(cookie);
    if !has_music_u_cookie(&norm) {
        return Ok(HashSet::new());
    }
    let effective_uid = if uid > 0 {
        uid
    } else {
        let acct = verify_account(&norm).await?;
        if !acct.logged_in || acct.uid == 0 {
            return Ok(HashSet::new());
        }
        acct.uid
    };
    let plain_url = format!("https://music.163.com/api/song/like/get?uid={effective_uid}");
    let json = ne_eapi_or_get_json(
        "/api/song/like/get",
        json!({"uid": effective_uid.to_string()}),
        &plain_url,
        Some(&norm),
    )
    .await?;
    let mut out = HashSet::new();
    if let Some(arr) = json.get("ids").and_then(Value::as_array) {
        for v in arr {
            if let Some(id) = extract_positive_i64(v) {
                out.insert(id.to_string());
            }
        }
    }
    Ok(out)
}

/// Checks whether a NetEase track ID (either `"ne:123"` or `"123"`) is present in `liked_ids`.
pub fn is_song_id_liked(liked_ids: &HashSet<String>, raw_id: &str) -> bool {
    let clean = strip_ne_id(raw_id);
    !clean.is_empty() && liked_ids.contains(&clean)
}

/// Fetches the logged-in user's "我喜欢的音乐" tracks (`specialType == 5`).
pub async fn fetch_liked_songs(uid: u64, cookie: &str) -> Result<Vec<AgentTrackInput>, String> {
    let norm = normalize_netease_cookie(cookie);
    if !has_music_u_cookie(&norm) {
        return Err("请先登录网易云音乐账号以查看我喜欢的音乐".to_string());
    }
    let cat = fetch_user_playlists_categorized(uid, &norm).await?;
    if let Some(liked) = cat.liked {
        let det = fetch_playlist_detail_inner(&liked.id, &liked.title, Some(&norm)).await?;
        return Ok(det.tracks);
    }
    // Fallback via liked song IDs directly if playlist list was empty
    let ids_set = fetch_liked_song_ids(uid, &norm).await?;
    let ids: Vec<i64> = ids_set
        .into_iter()
        .filter_map(|s| s.parse::<i64>().ok())
        .collect();
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    fetch_songs_detail_batch(&ids, Some(&norm)).await
}

/// Likes (`liked = true`) or unlikes (`liked = false`) a NetEase track (`/api/radio/like`).
pub async fn set_song_liked(song_id: &str, liked: bool, cookie: &str) -> Result<(), String> {
    let norm = normalize_netease_cookie(cookie);
    if !has_music_u_cookie(&norm) {
        return Err("红心收藏歌曲需要先登录网易云账号".to_string());
    }
    let sid = strip_ne_id(song_id);
    if sid.is_empty() || !sid.chars().all(|c| c.is_ascii_digit()) {
        return Err(format!("无效的网易云歌曲 ID: {song_id}"));
    }
    let body = json!({
        "trackId": sid,
        "like": liked,
        "alg": "itembased",
        "time": "3",
    });
    let plain_url =
        format!("https://music.163.com/api/radio/like?trackId={sid}&like={liked}&alg=itembased&time=3");
    let json = ne_eapi_or_get_json("/api/radio/like", body, &plain_url, Some(&norm)).await?;
    let code = json.get("code").and_then(Value::as_i64).unwrap_or(-1);
    if code == 200 {
        Ok(())
    } else {
        let msg = json
            .get("message")
            .or_else(|| json.get("msg"))
            .and_then(Value::as_str)
            .unwrap_or("操作失败");
        Err(format!("网易云红心操作失败 ({code}): {msg}"))
    }
}

/// Fetches the user's subscribed albums (`/api/album/sublist`).
pub async fn fetch_subscribed_albums(
    cookie: &str,
    limit: usize,
    offset: usize,
) -> Result<Vec<PlatformCard>, String> {
    let norm = normalize_netease_cookie(cookie);
    if !has_music_u_cookie(&norm) {
        return Ok(Vec::new());
    }
    let lim = limit.clamp(1, 100);
    let plain_url =
        format!("https://music.163.com/api/album/sublist?limit={lim}&offset={offset}&total=true");
    let json = ne_eapi_or_get_json(
        "/api/album/sublist",
        json!({"limit": lim, "offset": offset, "total": true}),
        &plain_url,
        Some(&norm),
    )
    .await?;
    let mut out = Vec::new();
    if let Some(arr) = json.get("data").and_then(Value::as_array) {
        for item in arr {
            let Some(id) = item.get("id").and_then(extract_positive_i64) else {
                continue;
            };
            let title = item
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim()
                .to_string();
            if title.is_empty() {
                continue;
            }
            let artist = item
                .get("artists")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|x| x.get("name").and_then(Value::as_str))
                        .collect::<Vec<_>>()
                        .join(" / ")
                })
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "网易云专辑".to_string());
            let cnt = item.get("size").and_then(Value::as_u64).unwrap_or(0);
            let subtitle = if cnt > 0 {
                format!("{artist} · {cnt} 首")
            } else {
                artist
            };
            let art = upgrade_https_cover(
                item.get("picUrl")
                    .and_then(Value::as_str)
                    .unwrap_or_default(),
                480,
            );
            out.push(PlatformCard {
                id: id.to_string(),
                kind: "ne-album".to_string(),
                title,
                subtitle,
                description: String::new(),
                artwork_url: (!art.is_empty()).then_some(art),
                badge: Some("已收藏专辑".to_string()),
                item_count: u32::try_from(cnt).ok().filter(|&v| v > 0),
                ..Default::default()
            });
        }
    }
    Ok(out)
}

/// Fetches the user's followed/subscribed artists (`/api/artist/sublist`).
pub async fn fetch_subscribed_artists(
    cookie: &str,
    limit: usize,
    offset: usize,
) -> Result<Vec<PlatformCard>, String> {
    let norm = normalize_netease_cookie(cookie);
    if !has_music_u_cookie(&norm) {
        return Ok(Vec::new());
    }
    let lim = limit.clamp(1, 100);
    let plain_url =
        format!("https://music.163.com/api/artist/sublist?limit={lim}&offset={offset}&total=true");
    let json = ne_eapi_or_get_json(
        "/api/artist/sublist",
        json!({"limit": lim, "offset": offset, "total": true}),
        &plain_url,
        Some(&norm),
    )
    .await?;
    let mut out = Vec::new();
    if let Some(arr) = json.get("data").and_then(Value::as_array) {
        for item in arr {
            let Some(id) = item.get("id").and_then(extract_positive_i64) else {
                continue;
            };
            let name = item
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim()
                .to_string();
            if name.is_empty() {
                continue;
            }
            let alb_cnt = item.get("albumSize").and_then(Value::as_u64).unwrap_or(0);
            let subtitle = if alb_cnt > 0 {
                format!("{alb_cnt} 张专辑")
            } else {
                "已关注歌手".to_string()
            };
            let art = upgrade_https_cover(
                item.get("picUrl")
                    .or_else(|| item.get("img1v1Url"))
                    .and_then(Value::as_str)
                    .unwrap_or_default(),
                480,
            );
            out.push(PlatformCard {
                id: id.to_string(),
                kind: "ne-artist".to_string(),
                title: name,
                subtitle,
                description: String::new(),
                artwork_url: (!art.is_empty()).then_some(art),
                badge: Some("已关注".to_string()),
                item_count: u32::try_from(alb_cnt).ok().filter(|&v| v > 0),
                ..Default::default()
            });
        }
    }
    Ok(out)
}

// ============================================================================
// Daily Recommendations (+ Reason Badges + Historical Daily Recs) & Radar
// ============================================================================

/// Parses `/api/v3/discovery/recommend/songs` preserving per-song `reason` and joining
/// sibling `data.recommendReasons[]` entries by `songId`.
pub fn parse_daily_songs_response(json: &Value) -> Vec<NetEaseDailySong> {
    let mut reasons_by_id: HashMap<i64, String> = HashMap::new();
    if let Some(rarr) = json
        .pointer("/data/recommendReasons")
        .and_then(Value::as_array)
    {
        for r in rarr {
            if let (Some(sid), Some(text)) = (
                r.get("songId").and_then(extract_positive_i64),
                r.get("reason")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty()),
            ) {
                reasons_by_id.insert(sid, text.to_string());
            }
        }
    }
    let Some(arr) = json
        .pointer("/data/dailySongs")
        .or_else(|| json.get("recommend"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(arr.len());
    for v in arr {
        let Some(track) = parse_ne_song(v, None) else {
            continue;
        };
        let inline_reason = v
            .get("reason")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let reason = inline_reason.or_else(|| {
            track_numeric_id(&track).and_then(|id| reasons_by_id.get(&id).cloned())
        });
        out.push(NetEaseDailySong { track, reason });
    }
    out
}

pub async fn fetch_daily_songs_detailed(cookie: &str) -> Result<Vec<NetEaseDailySong>, String> {
    let norm = normalize_netease_cookie(cookie);
    if !has_music_u_cookie(&norm) {
        return Err("请先在设置中扫码或粘贴 MUSIC_U 登录网易云账号".to_string());
    }
    let json = ne_eapi_or_get_json(
        "/api/v3/discovery/recommend/songs",
        json!({"afresh": false}),
        "https://music.163.com/api/v3/discovery/recommend/songs",
        Some(&norm),
    )
    .await?;
    let out = parse_daily_songs_response(&json);
    if out.is_empty() {
        return Err("未能拉取每日推荐，请检查网易云登录 Cookie 是否有效".to_string());
    }
    Ok(out)
}

pub async fn fetch_daily_songs(cookie: &str) -> Result<Vec<AgentTrackInput>, String> {
    let items = fetch_daily_songs_detailed(cookie).await?;
    Ok(items.into_iter().map(|d| d.track).collect())
}

/// Fetches available dates (`YYYY-MM-DD`) for NetEase Historical Daily Recommendations (`历史日推`).
pub async fn fetch_daily_history_dates(cookie: &str) -> Result<Vec<String>, String> {
    let norm = normalize_netease_cookie(cookie);
    if !has_music_u_cookie(&norm) {
        return Err("请先登录网易云音乐账号以查看历史日推".to_string());
    }
    let json = ne_eapi_or_get_json(
        "/api/discovery/recommend/songs/history/recent",
        json!({}),
        "https://music.163.com/api/discovery/recommend/songs/history/recent",
        Some(&norm),
    )
    .await?;
    let dates = json
        .pointer("/data/dates")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(|s| s.trim().to_string())
                .filter(|s| is_valid_iso_date(s))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    Ok(dates)
}

/// Fetches tracks for a specific historical daily recommendation date (`YYYY-MM-DD`).
pub async fn fetch_daily_history_songs(
    date: &str,
    cookie: &str,
) -> Result<Vec<AgentTrackInput>, String> {
    let norm = normalize_netease_cookie(cookie);
    if !has_music_u_cookie(&norm) {
        return Err("请先登录网易云音乐账号以查看历史日推".to_string());
    }
    let d = date.trim();
    if !is_valid_iso_date(d) {
        return Err(format!("无效的历史日推日期格式: {date}"));
    }
    let plain_url =
        format!("https://music.163.com/api/discovery/recommend/songs/history/detail?date={d}");
    let json = ne_eapi_or_get_json(
        "/api/discovery/recommend/songs/history/detail",
        json!({"date": d}),
        &plain_url,
        Some(&norm),
    )
    .await?;
    let tracks: Vec<AgentTrackInput> = json
        .pointer("/data/songs")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(|v| parse_ne_song(v, None)).collect())
        .unwrap_or_default();
    if tracks.is_empty() {
        return Err(format!("未找到 {d} 的历史日推歌曲"));
    }
    Ok(tracks)
}

/// Fetches logged-in user's Daily Recommended Playlists & Private Radar (`/api/v1/discovery/recommend/resource`).
pub async fn fetch_daily_recommended_playlists(cookie: &str) -> Result<Vec<PlatformCard>, String> {
    let norm = normalize_netease_cookie(cookie);
    if !has_music_u_cookie(&norm) {
        return Ok(Vec::new());
    }
    let json = ne_eapi_or_get_json(
        "/api/v1/discovery/recommend/resource",
        json!({}),
        "https://music.163.com/api/v1/discovery/recommend/resource",
        Some(&norm),
    )
    .await?;
    Ok(parse_daily_recommended_playlists_response(&json))
}

// ============================================================================
// Rich Container Details (Artist Release Sections, Bio, Similar Artists, Album/Playlist)
// ============================================================================

/// Categorizes raw NetEase artist album JSON items into `Albums`, `Singles & EPs`, and
/// `Live & Compilations` `PlatformReleaseSection`s, plus an optional `Similar Artists` section.
pub fn group_artist_release_sections(
    albums_arr: &[Value],
    artist_name: &str,
    similar_artists: Vec<PlatformCard>,
) -> (Vec<NetEaseCard>, Vec<PlatformReleaseSection>) {
    let mut all_cards = Vec::with_capacity(albums_arr.len());
    let mut full_albums = Vec::new();
    let mut singles_eps = Vec::new();
    let mut live_comps = Vec::new();

    for a in albums_arr {
        let Some(aid) = a.get("id").and_then(extract_positive_i64) else {
            continue;
        };
        let aname = a
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("未知专辑")
            .trim()
            .to_string();
        let aart = a
            .get("picUrl")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(|u| upgrade_https_cover(u, 360))
            .filter(|s| !s.is_empty());
        let sz = a.get("size").and_then(Value::as_u64).unwrap_or(0);
        let pub_year = a
            .get("publishTime")
            .and_then(Value::as_i64)
            .and_then(format_year_from_ms);
        let alb_type = a
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim();
        let sub_type = a
            .get("subType")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim();

        let mut sub_parts = Vec::new();
        if let Some(ref y) = pub_year {
            sub_parts.push(y.clone());
        }
        if sz > 0 {
            sub_parts.push(format!("{sz} 首"));
        }
        let subtitle = if sub_parts.is_empty() {
            artist_name.to_string()
        } else {
            sub_parts.join(" · ")
        };

        let type_low = alb_type.to_ascii_lowercase();
        let sub_low = sub_type.to_ascii_lowercase();
        let name_low = aname.to_ascii_lowercase();
        let is_live_or_comp = sub_low.contains("现场")
            || sub_low.contains("live")
            || sub_low.contains("合辑")
            || type_low.contains("精选")
            || type_low.contains("合集")
            || type_low.contains("合辑")
            || name_low.contains("live")
            || aname.contains("现场")
            || aname.contains("演唱会");
        let is_single_ep = !is_live_or_comp
            && (type_low.contains("single")
                || type_low.contains("ep")
                || alb_type.contains("单曲")
                || (sz > 0 && sz <= 6));

        let badge = if is_live_or_comp {
            Some("现场/合辑".to_string())
        } else if is_single_ep {
            Some("单曲/EP".to_string())
        } else {
            Some("专辑".to_string())
        };

        let pcard = PlatformCard {
            id: aid.to_string(),
            kind: "ne-album".to_string(),
            title: aname,
            subtitle,
            description: String::new(),
            artwork_url: aart,
            badge,
            track_input: None,
            play_count: None,
            item_count: u32::try_from(sz).ok().filter(|&v| v > 0),
            motion_video_url: None,
            motion_tall_video_url: None,
        };
        all_cards.push(NetEaseCard::from_platform_card(&pcard));
        if is_live_or_comp {
            live_comps.push(pcard);
        } else if is_single_ep {
            singles_eps.push(pcard);
        } else {
            full_albums.push(pcard);
        }
    }

    let mut sections = Vec::new();
    if !full_albums.is_empty() {
        sections.push(PlatformReleaseSection {
            key: "albums".to_string(),
            title: "专辑".to_string(),
            items: full_albums,
        });
    }
    if !singles_eps.is_empty() {
        sections.push(PlatformReleaseSection {
            key: "singles".to_string(),
            title: "单曲与 EP".to_string(),
            items: singles_eps,
        });
    }
    if !live_comps.is_empty() {
        sections.push(PlatformReleaseSection {
            key: "live".to_string(),
            title: "现场与合辑".to_string(),
            items: live_comps,
        });
    }
    if !similar_artists.is_empty() {
        sections.push(PlatformReleaseSection {
            key: "similar".to_string(),
            title: "相似歌手".to_string(),
            items: similar_artists,
        });
    }
    (all_cards, sections)
}

pub async fn fetch_container_detail(
    kind: &str,
    id: &str,
    title_hint: &str,
    cookie: Option<&str>,
) -> Result<NetEaseDetail, String> {
    if kind == "ne-daily" {
        let detailed = fetch_daily_songs_detailed(cookie.unwrap_or_default()).await?;
        let reasons_preview: Vec<String> = detailed
            .iter()
            .filter_map(|d| d.reason.as_deref())
            .take(3)
            .map(str::to_string)
            .collect();
        let tracks: Vec<AgentTrackInput> = detailed.into_iter().map(|d| d.track).collect();
        let art = tracks.first().and_then(|t| t.artwork_url.clone());
        let description = if reasons_preview.is_empty() {
            "根据你的网易云听歌偏好每日 6:00 更新".to_string()
        } else {
            format!(
                "根据你的网易云听歌偏好每日 6:00 更新 · 推荐理由：{}",
                reasons_preview.join(" / ")
            )
        };
        return Ok(NetEaseDetail {
            id: "daily".to_string(),
            kind: "ne-daily".to_string(),
            title: "每日歌曲推荐".to_string(),
            subtitle: format!("网易云每日定制 · {} 首歌曲", tracks.len()),
            description,
            artwork_url: art,
            total_track_count: Some(tracks.len()),
            tracks,
            ..Default::default()
        });
    }

    if kind == "ne-daily-history" || kind.starts_with("ne-daily-history:") {
        let date = kind.strip_prefix("ne-daily-history:").unwrap_or(id).trim();
        let tracks = fetch_daily_history_songs(date, cookie.unwrap_or_default()).await?;
        let art = tracks.first().and_then(|t| t.artwork_url.clone());
        return Ok(NetEaseDetail {
            id: date.to_string(),
            kind: "ne-daily-history".to_string(),
            title: format!("{date} 历史日推"),
            subtitle: format!("网易云历史每日推荐 · {} 首歌曲", tracks.len()),
            description: format!("{date} 根据你的网易云口味生成的推荐歌曲"),
            artwork_url: art,
            total_track_count: Some(tracks.len()),
            tracks,
            ..Default::default()
        });
    }

    if kind == "ne-recent" {
        let entries = fetch_recent_songs(cookie.unwrap_or_default(), 100).await?;
        let tracks: Vec<AgentTrackInput> = entries.into_iter().map(|e| e.track).collect();
        let art = tracks.first().and_then(|t| t.artwork_url.clone());
        return Ok(NetEaseDetail {
            id: "recent".to_string(),
            kind: "ne-recent".to_string(),
            title: "最近播放".to_string(),
            subtitle: format!("网易云云端最近播放 · {} 首歌曲", tracks.len()),
            description: "同步自网易云音乐各端的近期听歌记录".to_string(),
            artwork_url: art,
            total_track_count: Some(tracks.len()),
            tracks,
            ..Default::default()
        });
    }

    if kind == "ne-ranking-week" || kind == "ne-ranking-all" {
        let period = if kind == "ne-ranking-all" {
            PlayRecordPeriod::AllTime
        } else {
            PlayRecordPeriod::Week
        };
        let uid = id.trim().parse::<u64>().unwrap_or(0);
        let entries = fetch_play_record(uid, period, cookie.unwrap_or_default()).await?;
        let tracks: Vec<AgentTrackInput> = entries.into_iter().map(|e| e.track).collect();
        let art = tracks.first().and_then(|t| t.artwork_url.clone());
        let title = if period == PlayRecordPeriod::AllTime {
            "听歌排行 · 所有时间"
        } else {
            "听歌排行 · 最近一周"
        };
        return Ok(NetEaseDetail {
            id: id.to_string(),
            kind: kind.to_string(),
            title: title.to_string(),
            subtitle: format!("网易云听歌统计 · {} 首歌曲", tracks.len()),
            description: "根据网易云音乐累计播放次数排序".to_string(),
            artwork_url: art,
            total_track_count: Some(tracks.len()),
            tracks,
            ..Default::default()
        });
    }

    if kind == "ne-liked" {
        let uid = id.trim().parse::<u64>().unwrap_or(0);
        let tracks = fetch_liked_songs(uid, cookie.unwrap_or_default()).await?;
        let art = tracks.first().and_then(|t| t.artwork_url.clone());
        return Ok(NetEaseDetail {
            id: "liked".to_string(),
            kind: "ne-liked".to_string(),
            title: "我喜欢的音乐".to_string(),
            subtitle: format!("红心收藏 · {} 首歌曲", tracks.len()),
            description: "网易云账号红心收藏的全部歌曲".to_string(),
            artwork_url: art,
            total_track_count: Some(tracks.len()),
            tracks,
            ..Default::default()
        });
    }

    if kind == "ne-album" {
        let clean_id = strip_ne_id(id);
        if !is_valid_ne_numeric_id(&clean_id) {
            return Err(format!("无效的网易云专辑 ID: {id}"));
        }
        let plain_url = format!("https://music.163.com/api/v1/album/{clean_id}");
        let json = ne_eapi_or_get_json(
            &format!("/api/v1/album/{clean_id}"),
            json!({}),
            &plain_url,
            cookie,
        )
        .await?;
        let alb = json.get("album").unwrap_or(&Value::Null);
        let title = alb
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or(title_hint)
            .to_string();
        let artist_name = alb
            .pointer("/artist/name")
            .and_then(Value::as_str)
            .unwrap_or("网易云专辑")
            .to_string();
        let artist_id = alb
            .pointer("/artist/id")
            .and_then(extract_positive_i64)
            .map(|n| n.to_string());
        let pub_year = alb
            .get("publishTime")
            .and_then(Value::as_i64)
            .and_then(format_year_from_ms);
        let company = alb
            .get("company")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let sub_type = alb
            .get("subType")
            .or_else(|| alb.get("type"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let description = alb
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let artwork_url = alb
            .get("picUrl")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(|u| upgrade_https_cover(u, 600))
            .filter(|s| !s.is_empty());
        let tracks: Vec<AgentTrackInput> = json
            .get("songs")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| parse_ne_song(v, artwork_url.as_deref()))
                    .collect()
            })
            .unwrap_or_default();
        let mut sub_parts = vec![artist_name.clone()];
        if let Some(y) = pub_year {
            sub_parts.push(y);
        }
        if let Some(c) = company {
            sub_parts.push(c.to_string());
        }
        if !tracks.is_empty() {
            sub_parts.push(format!("{} 首", tracks.len()));
        }
        let mut extra_tags = Vec::new();
        if let Some(st) = sub_type {
            extra_tags.push(st.to_string());
        }
        return Ok(NetEaseDetail {
            id: clean_id,
            kind: kind.to_string(),
            title,
            subtitle: sub_parts.join(" · "),
            description,
            artwork_url,
            total_track_count: Some(tracks.len()),
            tracks,
            related_albums: Vec::new(),
            release_sections: Vec::new(),
            creator_name: Some(artist_name),
            creator_id: artist_id,
            creator_kind: Some("ne-artist".to_string()),
            extra_tags,
            is_subscribed: alb.get("isSub").and_then(Value::as_bool),
        });
    }

    if kind == "ne-artist" {
        let clean_id = strip_ne_id(id);
        if !is_valid_ne_numeric_id(&clean_id) {
            return Err(format!("无效的网易云歌手 ID: {id}"));
        }
        let legacy_url = format!("https://music.163.com/api/v1/artist/{clean_id}");
        let albums_eapi_path = format!("/api/artist/albums/{clean_id}");
        let albums_plain_url =
            format!("https://music.163.com/api/artist/albums/{clean_id}?offset=0&limit=40");
        let intro_form = [("id", clean_id.clone())];
        let simi_form = [("artistid", clean_id.clone())];
        let head_fut = ne_eapi_post_json(
            "/api/artist/head/info/get",
            json!({"id": clean_id}),
            cookie,
        );
        let legacy_fut = ne_get_json(&legacy_url, cookie);
        let songs_fut = ne_eapi_post_json(
            "/api/v1/artist/songs",
            json!({
                "id": clean_id,
                "order": "hot",
                "limit": 50,
                "offset": 0,
                "private_cloud": "true",
                "work_type": 1,
            }),
            cookie,
        );
        let albums_fut = ne_eapi_or_get_json(
            &albums_eapi_path,
            json!({"limit": 40, "offset": 0, "total": true}),
            &albums_plain_url,
            cookie,
        );
        let intro_fut = ne_eapi_or_post_json(
            "/api/artist/introduction",
            json!({"id": clean_id}),
            "https://music.163.com/api/artist/introduction",
            &intro_form,
            cookie,
        );
        let simi_fut = ne_eapi_or_post_json(
            "/api/discovery/simiArtist",
            json!({"artistid": clean_id}),
            "https://music.163.com/api/discovery/simiArtist",
            &simi_form,
            cookie,
        );

        let (head_res, legacy_res, songs_res, albums_res, intro_res, simi_res) =
            tokio::join!(head_fut, legacy_fut, songs_fut, albums_fut, intro_fut, simi_fut);

        let head_artist = head_res
            .as_ref()
            .ok()
            .and_then(|j| j.pointer("/data/artist"))
            .filter(|v| v.is_object());
        let legacy_json = legacy_res.ok();
        let legacy_artist = legacy_json
            .as_ref()
            .and_then(|j| j.get("artist"))
            .filter(|v| v.is_object());
        if head_artist.is_none() && legacy_artist.is_none() {
            return Err("未能加载网易云歌手详情".to_string());
        }

        let title = head_artist
            .and_then(|a| a.get("name").and_then(Value::as_str))
            .or_else(|| legacy_artist.and_then(|a| a.get("name").and_then(Value::as_str)))
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(title_hint)
            .to_string();

        let artwork_url = head_artist
            .and_then(|a| {
                a.get("avatar")
                    .or_else(|| a.get("cover"))
                    .and_then(Value::as_str)
            })
            .or_else(|| {
                legacy_artist.and_then(|a| {
                    a.get("picUrl")
                        .or_else(|| a.get("img1v1Url"))
                        .and_then(Value::as_str)
                })
            })
            .filter(|s| !s.is_empty())
            .map(|u| upgrade_https_cover(u, 600))
            .filter(|s| !s.is_empty());

        let mut extra_tags: Vec<String> = head_artist
            .and_then(|a| a.get("alias").and_then(Value::as_array))
            .or_else(|| legacy_artist.and_then(|a| a.get("alias").and_then(Value::as_array)))
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .take(4)
                    .collect()
            })
            .unwrap_or_default();

        // Combine briefDesc + full introduction sections
        let brief = head_artist
            .and_then(|a| a.get("briefDesc").and_then(Value::as_str))
            .or_else(|| legacy_artist.and_then(|a| a.get("briefDesc").and_then(Value::as_str)))
            .map(str::trim)
            .unwrap_or("");
        let mut desc_parts = Vec::new();
        if !brief.is_empty() {
            desc_parts.push(brief.to_string());
        }
        if let Ok(ij) = intro_res {
            if desc_parts.is_empty() {
                if let Some(ib) = ij
                    .get("briefDesc")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    desc_parts.push(ib.to_string());
                }
            }
            if let Some(secs) = ij.get("introduction").and_then(Value::as_array) {
                for sec in secs.iter().take(4) {
                    let ti = sec
                        .get("ti")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .unwrap_or("");
                    let txt = sec
                        .get("txt")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .unwrap_or("");
                    if !ti.is_empty() && !txt.is_empty() {
                        desc_parts.push(format!("【{ti}】\n{txt}"));
                    }
                }
            }
        }
        let description = desc_parts.join("\n\n");

        // Top songs: prefer `/api/v1/artist/songs`, fall back to legacy `hotSongs`
        let raw_tracks: Vec<AgentTrackInput> = songs_res
            .ok()
            .and_then(|j| {
                j.get("songs").and_then(Value::as_array).map(|arr| {
                    arr.iter()
                        .filter_map(|v| parse_ne_song(v, None))
                        .collect::<Vec<_>>()
                })
            })
            .filter(|v| !v.is_empty())
            .or_else(|| {
                legacy_json.as_ref().and_then(|j| {
                    j.get("hotSongs").and_then(Value::as_array).map(|arr| {
                        arr.iter()
                            .filter_map(|v| parse_ne_song(v, None))
                            .collect::<Vec<_>>()
                    })
                })
            })
            .unwrap_or_default();
        let tracks = enrich_tracks_missing_artwork(raw_tracks, cookie).await;

        let similar_artists = simi_res
            .as_ref()
            .map(|j| parse_popular_artists_cards(j, 12))
            .unwrap_or_default();

        let empty_arr = Vec::new();
        let albums_slice = albums_res
            .as_ref()
            .ok()
            .and_then(|aj| aj.get("hotAlbums").and_then(Value::as_array))
            .map(Vec::as_slice)
            .unwrap_or(&empty_arr);
        let (related_albums, release_sections) =
            group_artist_release_sections(albums_slice, &title, similar_artists);

        let music_size = head_artist
            .and_then(|a| a.get("musicSize").and_then(Value::as_u64))
            .or_else(|| legacy_artist.and_then(|a| a.get("musicSize").and_then(Value::as_u64)))
            .unwrap_or(tracks.len() as u64);
        let album_size = head_artist
            .and_then(|a| a.get("albumSize").and_then(Value::as_u64))
            .or_else(|| legacy_artist.and_then(|a| a.get("albumSize").and_then(Value::as_u64)))
            .unwrap_or(related_albums.len() as u64);

        if let Some(ident) = head_res
            .as_ref()
            .ok()
            .and_then(|j| j.pointer("/data/identify/imageDesc").and_then(Value::as_str))
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            extra_tags.insert(0, ident.to_string());
        }

        return Ok(NetEaseDetail {
            id: clean_id,
            kind: kind.to_string(),
            title,
            subtitle: format!("网易云音乐 · {music_size} 首单曲 · {album_size} 张专辑"),
            description,
            artwork_url,
            total_track_count: Some(music_size as usize),
            tracks,
            related_albums,
            release_sections,
            creator_name: None,
            creator_id: head_res
                .as_ref()
                .ok()
                .and_then(|j| j.pointer("/data/user/userId").and_then(extract_positive_i64))
                .map(|u| u.to_string()),
            creator_kind: None,
            extra_tags,
            is_subscribed: legacy_artist
                .and_then(|a| a.get("followed").and_then(Value::as_bool)),
        });
    }

    // Default: ne-playlist / toplist (EAPI primary + plain fallback, full 5000-track chunked hydration)
    fetch_playlist_detail_inner(id, title_hint, cookie).await
}

async fn fetch_playlist_detail_inner(
    id: &str,
    title_hint: &str,
    cookie: Option<&str>,
) -> Result<NetEaseDetail, String> {
    let clean_id = strip_ne_id(id);
    if !is_valid_ne_numeric_id(&clean_id) {
        return Err(format!("无效的网易云歌单 ID: {id}"));
    }
    let plain_url = format!(
        "https://music.163.com/api/v6/playlist/detail?id={clean_id}&n={NE_PLAYLIST_INLINE_N}&s=0"
    );
    let json = ne_eapi_or_get_json(
        "/api/v6/playlist/detail",
        json!({"id": clean_id, "n": NE_PLAYLIST_INLINE_N, "s": 0}),
        &plain_url,
        cookie,
    )
    .await?;
    let pl = json
        .get("playlist")
        .filter(|v| v.is_object())
        .ok_or_else(|| "未能加载网易云歌单详情".to_string())?;
    let title = pl
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or(title_hint)
        .to_string();
    let creator = pl
        .pointer("/creator/nickname")
        .and_then(Value::as_str)
        .unwrap_or("网易云歌单");
    let creator_id = pl
        .pointer("/creator/userId")
        .and_then(extract_positive_i64)
        .map(|u| u.to_string());
    let description = pl
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let artwork_url = pl
        .get("coverImgUrl")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(|u| upgrade_https_cover(u, 600))
        .filter(|s| !s.is_empty());
    let extra_tags: Vec<String> = pl
        .get("tags")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let play_count = pl.get("playCount").and_then(Value::as_f64).unwrap_or(0.0) as u64;
    let total_track_count = pl
        .get("trackCount")
        .and_then(Value::as_u64)
        .map(|n| n as usize);
    let is_subscribed = pl.get("subscribed").and_then(Value::as_bool);

    // Never stamp the playlist's coverImgUrl onto individual tracks — each track must carry its own album cover.
    // Join sibling top-level `json["privileges"]` by ID so VIP/SVIP & no-copyright flags stay accurate.
    let inline_tracks: Vec<AgentTrackInput> = parse_playlist_detail_inline_tracks(&json);

    let ordered_ids = extract_playlist_track_ids(pl, NE_PLAYLIST_MAX_TRACKS);
    let missing_ids = compute_missing_playlist_track_ids(&ordered_ids, &inline_tracks);
    let fetched_tracks = if !missing_ids.is_empty() {
        match fetch_songs_detail_batch(&missing_ids, cookie).await {
            Ok(batch) => batch,
            Err(e) if inline_tracks.is_empty() => return Err(e),
            Err(_) => Vec::new(),
        }
    } else {
        Vec::new()
    };
    let tracks = merge_playlist_tracks_in_order(&ordered_ids, inline_tracks, fetched_tracks);

    let subtitle = if play_count > 0 {
        format!("{creator} · {} 首歌曲 · {}", tracks.len(), format_play_count(play_count))
    } else {
        format!("{creator} · {} 首歌曲", tracks.len())
    };

    Ok(NetEaseDetail {
        id: clean_id,
        kind: "ne-playlist".to_string(),
        title,
        subtitle,
        description,
        artwork_url,
        total_track_count: total_track_count.or(Some(tracks.len())),
        tracks,
        related_albums: Vec::new(),
        release_sections: Vec::new(),
        creator_name: Some(creator.to_string()),
        creator_id,
        creator_kind: None,
        extra_tags,
        is_subscribed,
    })
}

/// Unified `PlatformDetail` wrapper for `arch-ui` Phase 2C wiring.
pub async fn fetch_platform_detail(
    kind: &str,
    id: &str,
    title_hint: &str,
    cookie: Option<&str>,
) -> Result<PlatformDetail, String> {
    let det = fetch_container_detail(kind, id, title_hint, cookie).await?;
    Ok(det.to_platform_detail())
}

// ============================================================================
// Similar Discovery, Browse Tags & Search Assist
// ============================================================================

/// Fetches songs similar to `song_id` (`/api/v1/discovery/simiSong`).
pub async fn fetch_similar_songs(
    song_id: &str,
    cookie: Option<&str>,
) -> Result<Vec<AgentTrackInput>, String> {
    let sid = strip_ne_id(song_id);
    if sid.is_empty() || !sid.chars().all(|c| c.is_ascii_digit()) {
        return Ok(Vec::new());
    }
    let json = ne_eapi_or_post_json(
        "/api/v1/discovery/simiSong",
        json!({"songid": sid, "limit": 20, "offset": 0}),
        "https://music.163.com/api/v1/discovery/simiSong",
        &[("songid", sid.clone()), ("limit", "20".to_string()), ("offset", "0".to_string())],
        cookie,
    )
    .await?;
    let tracks: Vec<AgentTrackInput> = json
        .get("songs")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(|v| parse_ne_song(v, None)).collect())
        .unwrap_or_default();
    Ok(enrich_tracks_missing_artwork(tracks, cookie).await)
}

/// Fetches playlists containing `song_id` (`/api/discovery/simiPlaylist`).
pub async fn fetch_similar_playlists(
    song_id: &str,
    cookie: Option<&str>,
) -> Result<Vec<PlatformCard>, String> {
    let sid = strip_ne_id(song_id);
    if sid.is_empty() || !sid.chars().all(|c| c.is_ascii_digit()) {
        return Ok(Vec::new());
    }
    let json = ne_eapi_or_post_json(
        "/api/discovery/simiPlaylist",
        json!({"songid": sid, "limit": 12, "offset": 0}),
        "https://music.163.com/api/discovery/simiPlaylist",
        &[("songid", sid.clone()), ("limit", "12".to_string()), ("offset", "0".to_string())],
        cookie,
    )
    .await?;
    Ok(parse_community_playlists_cards(&json, "相似歌单", 12))
}

/// Fetches high-quality community playlists (`/api/playlist/highquality/list`) with category/cursor.
pub async fn fetch_highquality_playlists(
    cat: &str,
    limit: usize,
    before: i64,
    cookie: Option<&str>,
) -> Result<Vec<PlatformCard>, String> {
    let clean_cat = if cat.trim().is_empty() { "全部" } else { cat.trim() };
    let lim = limit.clamp(1, 50);
    let enc_cat: String = url::form_urlencoded::byte_serialize(clean_cat.as_bytes()).collect();
    let plain_url = format!(
        "https://music.163.com/api/playlist/highquality/list?cat={enc_cat}&limit={lim}&lasttime={before}"
    );
    let json = ne_eapi_or_get_json(
        "/api/playlist/highquality/list",
        json!({"cat": clean_cat, "limit": lim, "lasttime": before, "total": true}),
        &plain_url,
        cookie,
    )
    .await?;
    Ok(parse_community_playlists_cards(&json, "精品歌单", lim))
}

/// Fetches hot playlist category tags (`/api/playlist/hottags`).
pub async fn fetch_playlist_hot_tags(cookie: Option<&str>) -> Result<Vec<String>, String> {
    let json = ne_eapi_or_get_json(
        "/api/playlist/hottags",
        json!({}),
        "https://music.163.com/api/playlist/hottags",
        cookie,
    )
    .await?;
    let tags = json
        .get("tags")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|t| t.get("name").and_then(Value::as_str))
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();
    Ok(tags)
}

/// Fetches trending NetEase search keywords `(keyword, description)` (`/api/hotsearchlist/get`
/// with `/api/search/hot` fallback).
pub async fn fetch_search_hot(cookie: Option<&str>) -> Result<Vec<(String, String)>, String> {
    if let Ok(json) = ne_eapi_or_get_json(
        "/api/hotsearchlist/get",
        json!({}),
        "https://music.163.com/api/hotsearchlist/get",
        cookie,
    )
    .await
    {
        if let Some(arr) = json.get("data").and_then(Value::as_array) {
            let items: Vec<(String, String)> = arr
                .iter()
                .filter_map(|row| {
                    let word = row.get("searchWord").and_then(Value::as_str)?.trim();
                    if word.is_empty() {
                        return None;
                    }
                    let desc = row
                        .get("content")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .unwrap_or("")
                        .to_string();
                    Some((word.to_string(), desc))
                })
                .take(20)
                .collect();
            if !items.is_empty() {
                return Ok(items);
            }
        }
    }
    let json = ne_eapi_or_get_json(
        "/api/search/hot",
        json!({"type": 1111}),
        "https://music.163.com/api/search/hot?type=1111",
        cookie,
    )
    .await?;
    let items = json
        .pointer("/result/hots")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|row| {
                    let word = row.get("first").and_then(Value::as_str)?.trim();
                    (!word.is_empty()).then(|| (word.to_string(), String::new()))
                })
                .take(20)
                .collect()
        })
        .unwrap_or_default();
    Ok(items)
}

/// Fetches autocomplete search suggestions (`/api/search/suggest/web`).
pub async fn fetch_search_suggest(
    query: &str,
    cookie: Option<&str>,
) -> Result<Vec<String>, String> {
    let clean = query.trim();
    if clean.is_empty() {
        return Ok(Vec::new());
    }
    let enc: String = url::form_urlencoded::byte_serialize(clean.as_bytes()).collect();
    let plain_url = format!("https://music.163.com/api/search/suggest/web?s={enc}");
    let json = ne_eapi_or_post_json(
        "/api/search/suggest/web",
        json!({"s": clean}),
        &plain_url,
        &[("s", clean.to_string())],
        cookie,
    )
    .await?;
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let push_unique = |text: String, out: &mut Vec<String>, seen: &mut HashSet<String>| {
        let t = text.trim().to_string();
        if !t.is_empty() && seen.insert(t.to_lowercase()) {
            out.push(t);
        }
    };
    if let Some(res) = json.get("result").and_then(Value::as_object) {
        if let Some(songs) = res.get("songs").and_then(Value::as_array) {
            for s in songs.iter().take(5) {
                if let Some(name) = s.get("name").and_then(Value::as_str) {
                    let ar = s
                        .pointer("/artists/0/name")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let label = if ar.is_empty() {
                        name.to_string()
                    } else {
                        format!("{name} - {ar}")
                    };
                    push_unique(label, &mut out, &mut seen);
                }
            }
        }
        for key in ["artists", "albums", "playlists"] {
            if let Some(arr) = res.get(key).and_then(Value::as_array) {
                for item in arr.iter().take(3) {
                    if let Some(name) = item.get("name").and_then(Value::as_str) {
                        push_unique(name.to_string(), &mut out, &mut seen);
                    }
                }
            }
        }
    }
    Ok(out)
}

pub async fn resolve_artist_by_name(name: &str, cookie: Option<&str>) -> Option<(String, String)> {
    let clean = name.trim();
    if clean.is_empty() {
        return None;
    }
    let mut queries = vec![clean.to_string()];
    let parsed = crate::backends::split_artist_names(clean, None);
    if let Some(first) = parsed.first() {
        if !first.eq_ignore_ascii_case(clean) {
            queries.push(first.clone());
        }
    }
    for term in queries {
        let Ok(json) = ne_eapi_or_post_json(
            "/api/cloudsearch/pc",
            json!({"s": term, "type": 100, "limit": 10, "offset": 0, "total": true}),
            "https://music.163.com/api/cloudsearch/pc",
            &[
                ("s", term.clone()),
                ("type", "100".to_string()),
                ("limit", "10".to_string()),
                ("offset", "0".to_string()),
            ],
            cookie,
        )
        .await
        else {
            continue;
        };
        let Some(arr) = json.pointer("/result/artists").and_then(Value::as_array) else {
            continue;
        };
        if arr.is_empty() {
            continue;
        }
        let want_ed = crate::backends::normalize_edition_preserving_text(&term);
        let want = crate::backends::normalize_match_text(&term);
        let best = arr
            .iter()
            .find(|v| {
                v.get("name").and_then(Value::as_str).is_some_and(|nm| {
                    !want_ed.is_empty()
                        && crate::backends::normalize_edition_preserving_text(nm) == want_ed
                })
            })
            .or_else(|| {
                arr.iter().find(|v| {
                    v.get("name").and_then(Value::as_str).is_some_and(|nm| {
                        !want.is_empty() && crate::backends::normalize_match_text(nm) == want
                    })
                })
            })
            .or_else(|| arr.first());
        let Some(best) = best else {
            continue;
        };
        let Some(id) = best.get("id").and_then(Value::as_i64).map(|i| i.to_string()) else {
            continue;
        };
        let nm = best
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or(&term)
            .to_string();
        return Some((id, nm));
    }
    None
}

pub async fn resolve_album_by_name(
    album_name: &str,
    artist_name: &str,
    cookie: Option<&str>,
) -> Option<(String, String)> {
    let alb = album_name.trim();
    if alb.is_empty() {
        return None;
    }
    let q = if artist_name.trim().is_empty() {
        alb.to_string()
    } else {
        format!("{alb} {}", artist_name.trim())
    };
    let json = ne_eapi_or_post_json(
        "/api/cloudsearch/pc",
        json!({"s": q, "type": 10, "limit": 5, "offset": 0, "total": true}),
        "https://music.163.com/api/cloudsearch/pc",
        &[
            ("s", q),
            ("type", "10".to_string()),
            ("limit", "5".to_string()),
            ("offset", "0".to_string()),
        ],
        cookie,
    )
    .await
    .ok()?;
    let arr = json.pointer("/result/albums").and_then(Value::as_array)?;
    let want = crate::backends::normalize_match_text(alb);
    let best = arr
        .iter()
        .find(|v| {
            v.get("name")
                .and_then(Value::as_str)
                .is_some_and(|nm| crate::backends::normalize_match_text(nm) == want)
        })
        .or_else(|| arr.first())?;
    let id = best.get("id").and_then(Value::as_i64)?.to_string();
    let nm = best
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or(alb)
        .to_string();
    Some((id, nm))
}

pub async fn create_playlist(name: &str, cookie: &str) -> Result<String, String> {
    let norm = normalize_netease_cookie(cookie);
    if !has_music_u_cookie(&norm) {
        return Err("创建网易云歌单需要先扫码或粘贴 Cookie 登录网易云账号".to_string());
    }
    let trimmed = name.trim().to_string();
    let json = ne_eapi_or_post_json(
        "/api/playlist/create",
        json!({"name": trimmed, "privacy": "0", "type": "NORMAL"}),
        "https://music.163.com/api/playlist/create",
        &[
            ("name", trimmed),
            ("privacy", "0".to_string()),
            ("type", "NORMAL".to_string()),
        ],
        Some(&norm),
    )
    .await?;
    let code = json.get("code").and_then(Value::as_i64).unwrap_or(-1);
    if code != 200 {
        let msg = json
            .get("message")
            .or_else(|| json.get("msg"))
            .and_then(Value::as_str)
            .unwrap_or("创建歌单失败，请确认 Cookie 登录态有效");
        return Err(format!("网易云创建歌单失败 ({code}): {msg}"));
    }
    let pid = json
        .get("id")
        .and_then(Value::as_i64)
        .or_else(|| json.pointer("/playlist/id").and_then(Value::as_i64))
        .ok_or_else(|| "网易云未返回新建歌单 ID".to_string())?;
    Ok(pid.to_string())
}

async fn manipulate_playlist_tracks(
    op: &str,
    playlist_id: &str,
    song_ids: &[String],
    cookie: &str,
) -> Result<(), String> {
    let norm = normalize_netease_cookie(cookie);
    if !has_music_u_cookie(&norm) {
        return Err("修改网易云歌单曲目需要先登录网易云账号".to_string());
    }
    let clean_pid = strip_ne_id(playlist_id);
    if clean_pid.is_empty() || !clean_pid.chars().all(|c| c.is_ascii_digit()) {
        return Err(format!("无效的网易云歌单 ID: {playlist_id}"));
    }
    let mut seen = HashSet::new();
    let clean_ids: Vec<String> = song_ids
        .iter()
        .map(|s| strip_ne_id(s))
        .filter(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit()))
        .filter(|s| seen.insert(s.clone()))
        .collect();
    if clean_ids.is_empty() {
        return Err("没有有效的网易云歌曲 ID".to_string());
    }
    for (idx, chunk) in clean_ids.chunks(50).enumerate() {
        if idx > 0 {
            tokio::time::sleep(Duration::from_millis(120)).await;
        }
        let arr_str = format!("[{}]", chunk.join(","));
        let mut last_err: Option<String> = None;
        let mut ok = false;
        for attempt in 0..2 {
            if attempt > 0 {
                tokio::time::sleep(Duration::from_millis(300)).await;
            }
            let eapi_res = ne_eapi_post_json(
                "/api/playlist/manipulate/tracks",
                json!({
                    "op": op,
                    "pid": clean_pid,
                    "trackIds": arr_str,
                    "imme": "true",
                }),
                Some(&norm),
            )
            .await;
            let res = match eapi_res {
                Ok(j)
                    if matches!(
                        j.get("code")
                            .or_else(|| j.pointer("/body/code"))
                            .and_then(Value::as_i64),
                        Some(200) | Some(502)
                    ) =>
                {
                    Ok(j)
                }
                _ => {
                    ne_post_form_json(
                        "https://music.163.com/api/playlist/tracks",
                        &[
                            ("op", op.to_string()),
                            ("pid", clean_pid.clone()),
                            ("trackIds", arr_str.clone()),
                            ("imme", "true".to_string()),
                        ],
                        Some(&norm),
                    )
                    .await
                }
            };
            match res {
                Ok(json) => {
                    let code = json
                        .get("code")
                        .or_else(|| json.pointer("/body/code"))
                        .and_then(Value::as_i64)
                        .unwrap_or(-1);
                    if code == 200 || code == 502 {
                        ok = true;
                        break;
                    }
                    let msg = json
                        .get("message")
                        .or_else(|| json.get("msg"))
                        .and_then(Value::as_str)
                        .unwrap_or("修改歌单曲目失败");
                    last_err = Some(format!("网易云歌单操作失败 ({code}): {msg}"));
                }
                Err(e) => {
                    last_err = Some(e);
                }
            }
        }
        if !ok {
            return Err(last_err.unwrap_or_else(|| "网易云修改歌单曲目失败".to_string()));
        }
    }
    Ok(())
}

pub async fn add_tracks_to_playlist(
    playlist_id: &str,
    song_ids: &[String],
    cookie: &str,
) -> Result<(), String> {
    manipulate_playlist_tracks("add", playlist_id, song_ids, cookie).await
}

/// Removes one or more songs from a user-owned NetEase playlist (`/api/playlist/manipulate/tracks`, `op=del`).
pub async fn remove_tracks_from_playlist(
    playlist_id: &str,
    song_ids: &[String],
    cookie: &str,
) -> Result<(), String> {
    manipulate_playlist_tracks("del", playlist_id, song_ids, cookie).await
}

/// Subscribes (`subscribed = true`) or unsubscribes (`subscribed = false`) a playlist.
pub async fn set_playlist_subscribed(
    playlist_id: &str,
    subscribed: bool,
    cookie: &str,
) -> Result<(), String> {
    let norm = normalize_netease_cookie(cookie);
    if !has_music_u_cookie(&norm) {
        return Err("收藏歌单需要先登录网易云账号".to_string());
    }
    let pid = strip_ne_id(playlist_id);
    if pid.is_empty() || !pid.chars().all(|c| c.is_ascii_digit()) {
        return Err(format!("无效的网易云歌单 ID: {playlist_id}"));
    }
    let path = if subscribed {
        "/api/playlist/subscribe"
    } else {
        "/api/playlist/unsubscribe"
    };
    let body = if subscribed {
        json!({"id": pid, "checkToken": ""})
    } else {
        json!({"id": pid})
    };
    let json = ne_eapi_post_json(path, body, Some(&norm)).await?;
    let code = json.get("code").and_then(Value::as_i64).unwrap_or(-1);
    if code == 200 {
        Ok(())
    } else {
        Err(format!("网易云歌单收藏状态更新失败 (code {code})"))
    }
}

/// Subscribes (`subscribed = true`) or unsubscribes (`subscribed = false`) an album.
pub async fn set_album_subscribed(
    album_id: &str,
    subscribed: bool,
    cookie: &str,
) -> Result<(), String> {
    let norm = normalize_netease_cookie(cookie);
    if !has_music_u_cookie(&norm) {
        return Err("收藏专辑需要先登录网易云账号".to_string());
    }
    let aid = strip_ne_id(album_id);
    if aid.is_empty() || !aid.chars().all(|c| c.is_ascii_digit()) {
        return Err(format!("无效的网易云专辑 ID: {album_id}"));
    }
    let path = if subscribed {
        "/api/album/sub"
    } else {
        "/api/album/unsub"
    };
    let json = ne_eapi_or_post_json(
        path,
        json!({"id": aid}),
        &format!("https://music.163.com{path}"),
        &[("id", aid)],
        Some(&norm),
    )
    .await?;
    let code = json.get("code").and_then(Value::as_i64).unwrap_or(-1);
    if code == 200 {
        Ok(())
    } else {
        Err(format!("网易云专辑收藏状态更新失败 (code {code})"))
    }
}

/// Follows (`subscribed = true`) or unfollows (`subscribed = false`) an artist.
pub async fn set_artist_subscribed(
    artist_id: &str,
    subscribed: bool,
    cookie: &str,
) -> Result<(), String> {
    let norm = normalize_netease_cookie(cookie);
    if !has_music_u_cookie(&norm) {
        return Err("关注歌手需要先登录网易云账号".to_string());
    }
    let aid = strip_ne_id(artist_id);
    if aid.is_empty() || !aid.chars().all(|c| c.is_ascii_digit()) {
        return Err(format!("无效的网易云歌手 ID: {artist_id}"));
    }
    let path = if subscribed {
        "/api/artist/sub"
    } else {
        "/api/artist/unsub"
    };
    let ids_arr = format!("[{aid}]");
    let json = ne_eapi_or_post_json(
        path,
        json!({"artistId": aid, "artistIds": ids_arr}),
        &format!("https://music.163.com{path}"),
        &[("artistId", aid), ("artistIds", ids_arr)],
        Some(&norm),
    )
    .await?;
    let code = json.get("code").and_then(Value::as_i64).unwrap_or(-1);
    if code == 200 {
        Ok(())
    } else {
        Err(format!("网易云歌手关注状态更新失败 (code {code})"))
    }
}

/// Deletes a user-owned NetEase playlist (`/api/playlist/remove`).
pub async fn delete_playlist(playlist_id: &str, cookie: &str) -> Result<(), String> {
    let norm = normalize_netease_cookie(cookie);
    if !has_music_u_cookie(&norm) {
        return Err("删除歌单需要先登录网易云账号".to_string());
    }
    let pid = strip_ne_id(playlist_id);
    if pid.is_empty() || !pid.chars().all(|c| c.is_ascii_digit()) {
        return Err(format!("无效的网易云歌单 ID: {playlist_id}"));
    }
    let ids = format!("[{pid}]");
    let json = ne_eapi_or_post_json(
        "/api/playlist/remove",
        json!({"ids": ids}),
        "https://music.163.com/api/playlist/remove",
        &[("ids", ids)],
        Some(&norm),
    )
    .await?;
    let code = json.get("code").and_then(Value::as_i64).unwrap_or(-1);
    if code == 200 {
        Ok(())
    } else {
        Err(format!("网易云删除歌单失败 (code {code})"))
    }
}

pub async fn search_best_song_match(
    title: &str,
    artist: &str,
    duration_sec: f64,
    cookie: Option<&str>,
) -> Option<AgentTrackInput> {
    let clean_t = title.trim();
    if clean_t.is_empty() {
        return None;
    }
    let primary_artist = artist
        .split(&['/', ',', '&', '、', '，'][..])
        .next()
        .unwrap_or(artist)
        .trim();
    let q = if primary_artist.is_empty() {
        clean_t.to_string()
    } else {
        format!("{clean_t} {primary_artist}")
    };
    let json = ne_post_form_json(
        "https://music.163.com/api/cloudsearch/pc",
        &[
            ("s", q),
            ("type", "1".to_string()),
            ("limit", "8".to_string()),
            ("offset", "0".to_string()),
        ],
        cookie,
    )
    .await
    .ok()?;
    let arr = json.pointer("/result/songs").and_then(Value::as_array)?;
    let mut best: Option<(f32, AgentTrackInput)> = None;
    for node in arr {
        let Some(tr) = parse_ne_song(node, None) else {
            continue;
        };
        let sc = crate::backends::match_track_score(
            clean_t,
            artist,
            duration_sec,
            &tr.name,
            &tr.artist_name,
            tr.duration_sec,
        );
        if sc >= 0.54 && best.as_ref().is_none_or(|(bs, _)| sc > *bs) {
            best = Some((sc, tr));
        }
    }
    best.map(|(_, tr)| tr)
}

// ============================================================================
// Audio Stream URL Resolver (EAPI + Quality Downgrade Ladder) & Upgraded Lyrics
// ============================================================================

/// Overall wall-clock budget for `resolve_song_stream` across EAPI, plain, and legacy fallbacks.
const NE_STREAM_RESOLVE_DEADLINE: Duration = Duration::from_secs(18);
/// Per-attempt cap inside `resolve_song_stream` so stalled connections fail fast within budget.
const NE_STREAM_PER_ATTEMPT_CAP: Duration = Duration::from_secs(8);
/// Consecutive transport timeouts before short-circuiting remaining stream probes.
const NE_STREAM_MAX_CONSECUTIVE_TIMEOUTS: usize = 2;

/// Validates that a NetEase media CDN host belongs exclusively to official NetEase domains.
fn is_allowed_ne_stream_host(host: &str) -> bool {
    let h = host.trim_end_matches('.').to_ascii_lowercase();
    h == "music.126.net"
        || h.ends_with(".music.126.net")
        || h == "126.net"
        || h.ends_with(".126.net")
        || h == "127.net"
        || h.ends_with(".127.net")
        || h == "music.163.com"
        || h.ends_with(".music.163.com")
}

/// Validates and upgrades a NetEase media CDN URL:
/// - allows only `http` / `https` on official NetEase CDN domains (rejecting raw IPs, loopback,
///   private hosts, userinfo, and non-standard ports),
/// - upgrades `http://` -> `https://` to prevent cleartext media fetches.
pub fn sanitize_ne_stream_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut parsed = url::Url::parse(trimmed).ok()?;
    let scheme = parsed.scheme();
    if scheme != "http" && scheme != "https" {
        return None;
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return None;
    }
    let host_domain = match parsed.host()? {
        url::Host::Domain(d) => d.trim_end_matches('.').to_ascii_lowercase(),
        url::Host::Ipv4(_) | url::Host::Ipv6(_) => return None,
    };
    if !is_allowed_ne_stream_host(&host_domain) {
        return None;
    }
    match (scheme, parsed.port()) {
        ("http", None | Some(80)) => {
            let _ = parsed.set_port(None);
            let _ = parsed.set_scheme("https");
        }
        ("https", None | Some(443)) => {
            if parsed.port() == Some(443) {
                let _ = parsed.set_port(None);
            }
        }
        _ => return None,
    }
    Some(parsed.to_string())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NeStreamDenial {
    None,
    /// Authoritative denial at the lowest tier (skip plain/legacy fallback endpoints, return `best_trial` if any).
    StopAfterChain,
    /// Authoritative copyright/VIP/paid-album denial (stop all remaining tiers and fallback endpoints immediately).
    StopImmediately,
}

fn classify_ne_stream_denial(
    d: &Value,
    is_authed: bool,
    is_lowest_tier: bool,
    candidate: Option<&ResolvedAudioStream>,
) -> NeStreamDenial {
    let row_code = d.get("code").and_then(Value::as_i64).unwrap_or(200);
    if matches!(row_code, -110 | -105 | 404) {
        return NeStreamDenial::StopImmediately;
    }
    if row_code != 200 {
        return NeStreamDenial::None;
    }
    let fee = d.get("fee").and_then(Value::as_i64).unwrap_or(0);
    let payed = d.get("payed").and_then(Value::as_i64).unwrap_or(0);
    let no_url = d
        .get("url")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .is_empty();
    let is_trial = candidate.is_some_and(|s| s.is_trial)
        || d.get("freeTrialInfo").is_some_and(|v| !v.is_null());
    let cannot_listen = d
        .pointer("/freeTrialPrivilege/cannotListenReason")
        .is_some_and(|v| !v.is_null());

    if cannot_listen && no_url {
        return NeStreamDenial::StopImmediately;
    }
    if fee == 4 && payed == 0 && (no_url || is_trial) {
        return NeStreamDenial::StopImmediately;
    }
    if fee == 1 && payed == 0 && !is_authed && (no_url || is_trial) {
        return NeStreamDenial::StopImmediately;
    }
    if is_lowest_tier && (fee == 1 || fee == 4) && payed == 0 && (no_url || is_trial) {
        return NeStreamDenial::StopAfterChain;
    }
    NeStreamDenial::None
}

struct NeResolveBudget {
    deadline: Instant,
    consecutive_timeouts: usize,
    aborted_by_timeout: bool,
}

impl NeResolveBudget {
    fn new(total: Duration) -> Self {
        Self {
            deadline: Instant::now() + total,
            consecutive_timeouts: 0,
            aborted_by_timeout: false,
        }
    }

    fn next_attempt_timeout(&mut self) -> Option<Duration> {
        if self.consecutive_timeouts >= NE_STREAM_MAX_CONSECUTIVE_TIMEOUTS {
            self.aborted_by_timeout = true;
            return None;
        }
        let rem = self.deadline.saturating_duration_since(Instant::now());
        if rem < Duration::from_millis(150) {
            self.aborted_by_timeout = true;
            return None;
        }
        Some(rem.min(NE_STREAM_PER_ATTEMPT_CAP))
    }

    fn record_response(&mut self) {
        self.consecutive_timeouts = 0;
    }

    fn record_timeout(&mut self) {
        self.consecutive_timeouts = self.consecutive_timeouts.saturating_add(1);
        if self.consecutive_timeouts >= NE_STREAM_MAX_CONSECUTIVE_TIMEOUTS
            || Instant::now() >= self.deadline
        {
            self.aborted_by_timeout = true;
        }
    }
}

async fn ne_eapi_post_json_budgeted(
    api_path: &str,
    mut body: Value,
    eff_cookie: Option<&str>,
    budget: &mut NeResolveBudget,
) -> Option<Value> {
    let header_obj = build_eapi_header_json(eff_cookie);
    if !body.is_object() {
        body = json!({});
    }
    if let Some(obj) = body.as_object_mut() {
        obj.insert("e_r".to_string(), Value::Bool(false));
        obj.insert("header".to_string(), header_obj);
    }
    let payload_str = serde_json::to_string(&body).ok()?;
    let params_hex = crate::listen_together::eapi_encrypt_params(api_path, &payload_str);
    let eapi_sub = api_path
        .strip_prefix("/api/")
        .unwrap_or(api_path.trim_start_matches('/'));
    let cookie_hdr = build_cookie_header(eff_cookie);

    let mut last_val: Option<Value> = None;
    for domain in [NE_EAPI_PRIMARY, NE_EAPI_FALLBACK] {
        let Some(cap) = budget.next_attempt_timeout() else {
            break;
        };
        let url = format!("{domain}/eapi/{eapi_sub}");
        let req = NE_HTTP
            .post(&url)
            .header("Referer", NE_REFERER)
            .header("Origin", "https://music.163.com")
            .header("Cookie", &cookie_hdr)
            .form(&[("params", params_hex.as_str())])
            .send();
        match tokio::time::timeout(cap, req).await {
            Ok(Ok(resp)) => {
                budget.record_response();
                if resp.status().is_success() {
                    let body_cap = budget
                        .deadline
                        .saturating_duration_since(Instant::now())
                        .min(NE_STREAM_PER_ATTEMPT_CAP);
                    match tokio::time::timeout(body_cap, resp.json::<Value>()).await {
                        Ok(Ok(v)) => {
                            let code = v.get("code").and_then(Value::as_i64).unwrap_or(200);
                            if code == 200 || code == 301 || code == 502 {
                                return Some(v);
                            }
                            last_val = Some(v);
                        }
                        Ok(Err(e)) if e.is_timeout() => budget.record_timeout(),
                        Ok(Err(_)) => {}
                        Err(_) => budget.record_timeout(),
                    }
                }
            }
            Ok(Err(e)) => {
                if e.is_timeout() {
                    budget.record_timeout();
                } else {
                    budget.record_response();
                }
            }
            Err(_) => {
                budget.record_timeout();
            }
        }
    }
    last_val
}

async fn ne_post_form_json_budgeted(
    url: &str,
    form: &[(&str, String)],
    eff_cookie: Option<&str>,
    budget: &mut NeResolveBudget,
) -> Option<Value> {
    let cap = budget.next_attempt_timeout()?;
    let req = NE_HTTP
        .post(url)
        .header("Referer", NE_REFERER)
        .header("Origin", "https://music.163.com")
        .header("Cookie", build_cookie_header(eff_cookie))
        .form(form)
        .send();
    match tokio::time::timeout(cap, req).await {
        Ok(Ok(resp)) => {
            budget.record_response();
            if !resp.status().is_success() {
                return None;
            }
            let body_cap = budget
                .deadline
                .saturating_duration_since(Instant::now())
                .min(NE_STREAM_PER_ATTEMPT_CAP);
            match tokio::time::timeout(body_cap, resp.json::<Value>()).await {
                Ok(Ok(v)) => Some(v),
                Ok(Err(e)) if e.is_timeout() => {
                    budget.record_timeout();
                    None
                }
                Ok(Err(_)) => None,
                Err(_) => {
                    budget.record_timeout();
                    None
                }
            }
        }
        Ok(Err(e)) => {
            if e.is_timeout() {
                budget.record_timeout();
            } else {
                budget.record_response();
            }
            None
        }
        Err(_) => {
            budget.record_timeout();
            None
        }
    }
}

async fn ne_get_json_budgeted(
    url: &str,
    eff_cookie: Option<&str>,
    budget: &mut NeResolveBudget,
) -> Option<Value> {
    let cap = budget.next_attempt_timeout()?;
    let req = NE_HTTP
        .get(url)
        .header("Referer", NE_REFERER)
        .header("Origin", "https://music.163.com")
        .header("Cookie", build_cookie_header(eff_cookie))
        .send();
    match tokio::time::timeout(cap, req).await {
        Ok(Ok(resp)) => {
            budget.record_response();
            if !resp.status().is_success() {
                return None;
            }
            let body_cap = budget
                .deadline
                .saturating_duration_since(Instant::now())
                .min(NE_STREAM_PER_ATTEMPT_CAP);
            match tokio::time::timeout(body_cap, resp.json::<Value>()).await {
                Ok(Ok(v)) => Some(v),
                Ok(Err(e)) if e.is_timeout() => {
                    budget.record_timeout();
                    None
                }
                Ok(Err(_)) => None,
                Err(_) => {
                    budget.record_timeout();
                    None
                }
            }
        }
        Ok(Err(e)) => {
            if e.is_timeout() {
                budget.record_timeout();
            } else {
                budget.record_response();
            }
            None
        }
        Err(_) => {
            budget.record_timeout();
            None
        }
    }
}

/// Parses a single NetEase `player/url/v1` (or legacy `player/url`) `data[0]` object into a
/// `ResolvedAudioStream`, including ReplayGain (`gain_db`/`peak`/`loudness_lufs`), URL expiry TTL,
/// and `freeTrialInfo` start/end timestamps.
///
/// Security: validates and upgrades official NetEase CDN hosts to HTTPS and never attaches
/// session cookies (`MUSIC_U` / `__csrf`) to media CDN streams (`cookie: None`).
pub fn parse_song_stream_candidate(
    d: &Value,
    requested_quality: NetEaseQuality,
    _cookie: Option<&str>,
    now_secs: u64,
) -> Option<ResolvedAudioStream> {
    let row_code = d.get("code").and_then(Value::as_i64).unwrap_or(200);
    if row_code != 200 {
        return None;
    }
    let raw_url = d.get("url").and_then(Value::as_str)?;
    let url = sanitize_ne_stream_url(raw_url)?;

    let br = d.get("br").and_then(Value::as_u64).unwrap_or(128_000) as u32;
    let default_ext = match requested_quality {
        NetEaseQuality::Lossless | NetEaseQuality::HiRes => "flac",
        _ => "mp3",
    };
    let ext = d
        .get("type")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(default_ext)
        .to_ascii_lowercase();

    let level_str = d
        .get("level")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_default();

    let trial_obj = d.get("freeTrialInfo").filter(|v| !v.is_null());
    let is_trial = trial_obj.is_some();
    let (trial_start_ms, trial_end_ms) = if let Some(ft) = trial_obj.and_then(Value::as_object) {
        let start = ft
            .get("start")
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite() && *v >= 0.0)
            .map(|s| (s * 1000.0).round() as u64);
        let end = ft
            .get("end")
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite() && *v > 0.0)
            .map(|s| (s * 1000.0).round() as u64);
        (start, end)
    } else {
        (None, None)
    };

    let gain_db = d
        .get("gain")
        .and_then(Value::as_f64)
        .filter(|g| g.is_finite() && g.abs() <= 40.0)
        .map(|g| g as f32);
    let peak = d
        .get("peak")
        .and_then(Value::as_f64)
        .filter(|p| p.is_finite() && *p > 0.0 && *p <= 2.0)
        .map(|p| (p as f32).min(1.0));
    let loudness_lufs = gain_db.map(|g| -18.0 - g);

    let expires_at_unix = d
        .get("expi")
        .and_then(Value::as_u64)
        .filter(|&ttl| ttl > 0 && ttl <= 86_400)
        .map(|ttl| now_secs.saturating_add(ttl));

    let quality_label = if is_trial {
        "VIP 试听".to_string()
    } else {
        match level_str.as_str() {
            "jymaster" => "超清母带".to_string(),
            "sky" => "沉浸环绕声".to_string(),
            "jyeffect" => "高清环绕声".to_string(),
            "hires" => "Hi-Res 无损".to_string(),
            "lossless" => "无损 FLAC".to_string(),
            "exhigh" => "极高 320k".to_string(),
            "higher" => "较高 192k".to_string(),
            "standard" => "标准 128k".to_string(),
            _ => {
                if ext == "flac" && br >= 1_200_000 {
                    "Hi-Res 无损".to_string()
                } else if ext == "flac" {
                    "无损 FLAC".to_string()
                } else if br >= 300_000 {
                    "极高 320k".to_string()
                } else {
                    "标准音质".to_string()
                }
            }
        }
    };

    Some(ResolvedAudioStream {
        url,
        referer: NE_REFERER.to_string(),
        cookie: None,
        file_ext: ext.clone(),
        quality_label,
        nominal_bitrate_kbps: (br / 1000).max(128),
        is_trial,
        codec: ext,
        loudness_lufs,
        gain_db,
        peak,
        expires_at_unix,
        trial_start_ms,
        trial_end_ms,
        ..Default::default()
    })
}

/// Chooses the better resolved stream candidate: always prefers a full (non-trial) stream over a
/// 30s trial preview, and among equal trial status prefers higher bitrate.
pub fn pick_preferred_stream(
    current: Option<ResolvedAudioStream>,
    candidate: ResolvedAudioStream,
) -> ResolvedAudioStream {
    match current {
        None => candidate,
        Some(prev) => {
            if prev.is_trial && !candidate.is_trial {
                candidate
            } else if !prev.is_trial && candidate.is_trial {
                prev
            } else if candidate.nominal_bitrate_kbps > prev.nominal_bitrate_kbps {
                candidate
            } else {
                prev
            }
        }
    }
}

pub(crate) fn ne_encode_type_for_quality(quality: NetEaseQuality) -> &'static str {
    match quality {
        NetEaseQuality::HiRes | NetEaseQuality::Lossless => "flac",
        NetEaseQuality::ExHigh | NetEaseQuality::Standard => "mp3",
    }
}

pub async fn resolve_song_stream(
    raw_song_id: &str,
    quality: NetEaseQuality,
    cookie: Option<&str>,
) -> Result<ResolvedAudioStream, String> {
    let sid = strip_ne_id(raw_song_id);
    if !is_valid_ne_numeric_id(&sid) {
        return Err(format!("无效的网易云歌曲 ID: {raw_song_id}"));
    }

    let norm_ck = cookie
        .map(normalize_netease_cookie)
        .filter(|s| !s.is_empty());
    let eff_cookie = norm_ck.as_deref().or_else(|| {
        cookie
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.bytes().any(|b| b < 0x20 || b == 0x7f))
    });
    let is_authed = eff_cookie.is_some_and(has_music_u_cookie);
    let ids_json = format!("[{sid}]");
    let now_s = now_unix_secs();
    let chain = quality.fallback_chain();
    let mut best_trial: Option<ResolvedAudioStream> = None;
    let mut budget = NeResolveBudget::new(NE_STREAM_RESOLVE_DEADLINE);
    let mut stop_all = false;
    let mut skip_fallbacks = false;

    // 1. Primary: PC EAPI `/eapi/song/enhance/player/url/v1` walking the full `quality.fallback_chain()`.
    // Stops immediately on the first full (non-trial) stream so Black Vinyl VIP accounts requesting
    // SVIP-gated `HiRes` gracefully downgrade to full `Lossless` / `ExHigh` instead of dropping to `Standard`.
    for (idx, &tier) in chain.iter().enumerate() {
        if budget.aborted_by_timeout || stop_all {
            break;
        }
        let body = json!({
            "ids": ids_json,
            "level": tier.api_level(),
            "encodeType": ne_encode_type_for_quality(tier),
        });
        if let Some(json) = ne_eapi_post_json_budgeted(
            "/api/song/enhance/player/url/v1",
            body,
            eff_cookie,
            &mut budget,
        )
        .await
        {
            let top_code = json.get("code").and_then(Value::as_i64).unwrap_or(200);
            if top_code == 200 {
                if let Some(d) = json.pointer("/data/0") {
                    let cand = parse_song_stream_candidate(d, tier, None, now_s);
                    let is_lowest = idx + 1 == chain.len() || tier == NetEaseQuality::Standard;
                    let denial = classify_ne_stream_denial(d, is_authed, is_lowest, cand.as_ref());
                    if let Some(stream) = cand {
                        if !stream.is_trial {
                            return Ok(stream);
                        }
                        best_trial = Some(pick_preferred_stream(best_trial, stream));
                    }
                    match denial {
                        NeStreamDenial::StopImmediately => {
                            stop_all = true;
                            break;
                        }
                        NeStreamDenial::StopAfterChain => {
                            skip_fallbacks = true;
                        }
                        NeStreamDenial::None => {}
                    }
                }
            }
        }
    }

    // 2. Fallback: Plain `interface3` / `music.163.com` `player/url/v1`.
    // Walk the full downgrade chain if EAPI produced no candidates at all; otherwise probe
    // requested tier + `Standard` as a secondary check.
    if !budget.aborted_by_timeout && !stop_all && !skip_fallbacks {
        let plain_tiers: Vec<NetEaseQuality> = if best_trial.is_none() {
            chain.to_vec()
        } else if quality == NetEaseQuality::Standard {
            vec![NetEaseQuality::Standard]
        } else {
            vec![quality, NetEaseQuality::Standard]
        };
        'plain: for (idx, &tier) in plain_tiers.iter().enumerate() {
            let encode_type = ne_encode_type_for_quality(tier);
            let is_lowest = idx + 1 == plain_tiers.len() || tier == NetEaseQuality::Standard;
            for endpoint in [
                "https://interface3.music.163.com/api/song/enhance/player/url/v1",
                "https://music.163.com/api/song/enhance/player/url/v1",
            ] {
                if budget.aborted_by_timeout || stop_all {
                    break 'plain;
                }
                if let Some(json) = ne_post_form_json_budgeted(
                    endpoint,
                    &[
                        ("ids", ids_json.clone()),
                        ("level", tier.api_level().to_string()),
                        ("encodeType", encode_type.to_string()),
                    ],
                    eff_cookie,
                    &mut budget,
                )
                .await
                {
                    let top_code = json.get("code").and_then(Value::as_i64).unwrap_or(200);
                    if top_code == 200 {
                        if let Some(d) = json.pointer("/data/0") {
                            let cand = parse_song_stream_candidate(d, tier, None, now_s);
                            let denial =
                                classify_ne_stream_denial(d, is_authed, is_lowest, cand.as_ref());
                            if let Some(stream) = cand {
                                if !stream.is_trial {
                                    return Ok(stream);
                                }
                                best_trial = Some(pick_preferred_stream(best_trial, stream));
                            }
                            if denial == NeStreamDenial::StopImmediately {
                                stop_all = true;
                                break 'plain;
                            }
                            if denial == NeStreamDenial::StopAfterChain {
                                skip_fallbacks = true;
                            }
                        }
                    }
                }
            }
        }
    }

    // 3. Secondary: legacy player/url with br parameter
    if !budget.aborted_by_timeout && !stop_all && !skip_fallbacks {
        let legacy_url = format!(
            "https://music.163.com/api/song/enhance/player/url?ids=[{sid}]&br={}",
            quality.bitrate_param()
        );
        if let Some(json) = ne_get_json_budgeted(&legacy_url, eff_cookie, &mut budget).await {
            if let Some(d) = json.pointer("/data/0") {
                if let Some(stream) = parse_song_stream_candidate(d, quality, None, now_s) {
                    if !stream.is_trial {
                        return Ok(stream);
                    }
                    best_trial = Some(pick_preferred_stream(best_trial, stream));
                }
            }
        }
    }

    if let Some(trial) = best_trial {
        return Ok(trial);
    }

    if budget.aborted_by_timeout {
        return Err("解析网易云音源超时，请检查网络连接后重试".to_string());
    }

    Err("该曲目在网易云需要 VIP 或暂无版权音源（可在设置登录黑胶 VIP 账号）".to_string())
}

/// Extracts NetEase inline JSON credit lines (e.g. `{"t":0,"c":[{"tx":"作词: "},{"tx":"方文山"}]}`)
/// embedded at the top of YRC/LRC payloads into clean songwriter/credit strings.
fn extract_netease_lyric_credits(raw: &str, out: &mut Vec<String>) {
    for line in raw.lines() {
        let t = line.trim().trim_start_matches('\u{feff}');
        if !t.starts_with('{') || !t.ends_with('}') {
            continue;
        }
        let Ok(obj) = serde_json::from_str::<Value>(t) else {
            continue;
        };
        let Some(parts) = obj.get("c").and_then(Value::as_array) else {
            continue;
        };
        let mut text = String::new();
        for p in parts.iter().take(64) {
            if let Some(tx) = p.get("tx").and_then(Value::as_str) {
                text.push_str(tx);
            }
        }
        let cleaned = text.trim();
        if !cleaned.is_empty() && !out.iter().any(|e| e == cleaned) {
            out.push(cleaned.to_string());
        }
    }
}

/// Converts NetEase YRC-style auxiliary lyric lines (`[startMs,durMs](wStart,wDur,0)word...`) into
/// standard `[mm:ss.xxx]text` LRC format so `ytlrc` and `yromalrc` align seamlessly with
/// `lyrics::parse_yrc_lyrics` and `lyrics::parse_lrc_lyrics`. Standard LRC lines pass through intact.
pub fn normalize_aux_lyric_to_lrc(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for line in raw.lines() {
        let t = line.trim().trim_start_matches('\u{feff}');
        if t.is_empty() || t.starts_with('{') {
            continue;
        }
        if let Some(rest) = t.strip_prefix('[') {
            if let Some((hdr, body)) = rest.split_once(']') {
                if let Some((start_s, dur_s)) = hdr.split_once(',') {
                    if let (Ok(start_ms), Ok(_dur_ms)) =
                        (start_s.trim().parse::<u64>(), dur_s.trim().parse::<u64>())
                    {
                        let mins = start_ms / 60_000;
                        let secs = (start_ms % 60_000) / 1000;
                        let millis = start_ms % 1000;
                        let stripped = strip_yrc_word_tags(body);
                        let trimmed_body = stripped.trim();
                        if !trimmed_body.is_empty() {
                            out.push_str(&format!("[{mins:02}:{secs:02}.{millis:03}]{trimmed_body}\n"));
                        }
                        continue;
                    }
                }
            }
        }
        out.push_str(t);
        out.push('\n');
    }
    out
}

fn strip_yrc_word_tags(body: &str) -> String {
    let bytes = body.as_bytes();
    let mut out = String::with_capacity(body.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'(' {
            if let Some(rel_close) = body[i + 1..].find(')') {
                let inside = &body[i + 1..i + 1 + rel_close];
                let mut parts = inside.split(',');
                let p0 = parts.next().unwrap_or("");
                let p1 = parts.next().unwrap_or("");
                let p2 = parts.next().unwrap_or("");
                if parts.next().is_none()
                    && !p0.is_empty()
                    && !p1.is_empty()
                    && p0.bytes().all(|b| b.is_ascii_digit())
                    && p1.bytes().all(|b| b.is_ascii_digit())
                    && (p2.is_empty()
                        || p2
                            .trim_start_matches('-')
                            .bytes()
                            .all(|b| b.is_ascii_digit()))
                {
                    i += rel_close + 2;
                    continue;
                }
            }
        }
        let ch = body[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Parses a NetEase `/api/song/lyric/v1` (or legacy `/api/song/lyric`) JSON response into
/// `ParsedLyrics`, preferring syllable-synced `yrc` over line-synced `lrc`, aligning `ytlrc` /
/// `tlyric` translation (falling back to `yromalrc` / `romalrc` romanization when no translation
/// exists), extracting JSON credits into `songwriters`, and respecting `nolyric` / `pureMusic`.
pub fn parse_netease_lyrics_json(json: &Value) -> Option<ParsedLyrics> {
    let pick_str = |ptr: &str| {
        json.pointer(ptr)
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
    };
    let yrc = pick_str("/yrc/lyric");
    let lrc = pick_str("/lrc/lyric");
    let ytlrc = pick_str("/ytlrc/lyric");
    let tlyric = pick_str("/tlyric/lyric");
    let yromalrc = pick_str("/yromalrc/lyric");
    let romalrc = pick_str("/romalrc/lyric");

    let no_lyric = json.get("nolyric").and_then(Value::as_bool).unwrap_or(false);
    let pure_music = json.get("pureMusic").and_then(Value::as_bool).unwrap_or(false);
    if (no_lyric || pure_music) && yrc.is_none() && lrc.is_none() {
        return None;
    }

    let mut credits = Vec::new();
    if let Some(y) = yrc {
        extract_netease_lyric_credits(y, &mut credits);
    }
    if let Some(l) = lrc {
        extract_netease_lyric_credits(l, &mut credits);
    }

    let aux_selected: Option<(String, bool)> = [
        (ytlrc, false),
        (tlyric, false),
        (yromalrc, true),
        (romalrc, true),
    ]
    .into_iter()
    .find_map(|(raw, is_roma)| {
        let norm = normalize_aux_lyric_to_lrc(raw?);
        (!norm.trim().is_empty()).then_some((norm, is_roma))
    });
    let aux_ref = aux_selected.as_ref().map(|(s, _)| s.as_str());
    let used_roma_only = aux_selected
        .as_ref()
        .map(|(_, is_roma)| *is_roma)
        .unwrap_or(false);

    let mut parsed_opt = None;
    if let Some(y) = yrc {
        if let Some(mut parsed) = lyrics::parse_yrc_lyrics(y, aux_ref) {
            parsed.source_name = if used_roma_only {
                "网易云逐字歌词 (YRC·音译)".to_string()
            } else {
                "网易云逐字歌词 (YRC)".to_string()
            };
            parsed_opt = Some(parsed);
        }
    }
    if parsed_opt.is_none() {
        if let Some(l) = lrc {
            let label = if used_roma_only {
                "网易云歌词 (LRC·音译)"
            } else {
                "网易云歌词 (LRC)"
            };
            if let Some(parsed) = lyrics::parse_lrc_lyrics(l, aux_ref, label) {
                parsed_opt = Some(parsed);
            }
        }
    }

    if let Some(mut parsed) = parsed_opt {
        for c in credits {
            if !parsed.songwriters.iter().any(|s| s == &c) {
                parsed.songwriters.push(c);
            }
        }
        return Some(parsed);
    }
    None
}

/// Fetches exact NetEase YRC syllable-synced lyrics + translation/romanization via EAPI
/// `/api/song/lyric/v1` (with plain `/api/song/lyric` fallback) directly by song ID.
pub async fn fetch_lyrics_by_id(raw_song_id: &str, cookie: Option<&str>) -> Option<ParsedLyrics> {
    let sid = strip_ne_id(raw_song_id);
    if sid.is_empty() || !sid.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let eapi_body = json!({
        "id": sid,
        "cp": false,
        "tv": 0,
        "lv": 0,
        "rv": 0,
        "kv": 0,
        "yv": 0,
        "ytv": 0,
        "yrv": 0,
    });
    if let Ok(json) = ne_eapi_post_json("/api/song/lyric/v1", eapi_body, cookie).await {
        if let Some(parsed) = parse_netease_lyrics_json(&json) {
            return Some(parsed);
        }
        let no_lyric = json.get("nolyric").and_then(Value::as_bool).unwrap_or(false);
        let pure_music = json.get("pureMusic").and_then(Value::as_bool).unwrap_or(false);
        let has_yrc = json
            .pointer("/yrc/lyric")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty());
        let has_lrc = json
            .pointer("/lrc/lyric")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty());
        if (no_lyric || pure_music) && !has_yrc && !has_lrc {
            return None;
        }
    }
    let url = format!(
        "https://music.163.com/api/song/lyric?os=pc&id={sid}&lv=-1&kv=-1&tv=-1&rv=-1&yv=-1&ytv=-1&yrv=-1"
    );
    let json = ne_get_json(&url, cookie).await.ok()?;
    parse_netease_lyrics_json(&json)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn liked_music_playlist_detection_matches_special_type_and_titles() {
        assert!(is_liked_music_playlist("自定义歌单名", Some(5)));
        assert!(!is_liked_music_playlist("我喜欢的音乐", Some(0)));
        assert!(!is_liked_music_playlist("飙升榜", Some(10)));

        assert!(is_liked_music_playlist("我喜欢的音乐", None));
        assert!(is_liked_music_playlist("小明喜欢的音乐", None));
        assert!(is_liked_music_playlist("小美喜歡的音樂", None));
        assert!(is_liked_music_playlist("My Favorite Music", None));
        assert!(is_liked_music_playlist("Liked Songs", None));

        assert!(!is_liked_music_playlist("我不喜欢的音乐", None));
        assert!(!is_liked_music_playlist("华语流行热歌榜", None));
        assert!(!is_liked_music_playlist("   ", None));
    }

    #[test]
    fn parse_heartbeat_response_handles_song_info_direct_and_dedup() {
        let payload = json!({
            "code": 200,
            "message": "success",
            "data": [
                {
                    "id": 186016,
                    "recommended": false,
                    "songInfo": {
                        "id": 186016,
                        "name": "晴天",
                        "ar": [{"id": 6452, "name": "周杰伦"}],
                        "al": {
                            "id": 18905,
                            "name": "叶惠美",
                            "picUrl": "http://p1.music.126.net/abc/109951165.jpg"
                        },
                        "dt": 269000,
                        "fee": 1,
                        "privilege": {
                            "id": 186016,
                            "fee": 1,
                            "payed": 0,
                            "st": 0,
                            "pl": 320000,
                            "dl": 0
                        }
                    }
                },
                {
                    "id": 999999,
                    "recommended": true,
                    "songInfo": null
                },
                {
                    "id": 186016,
                    "recommended": true,
                    "songInfo": {
                        "id": 186016,
                        "name": "晴天 (duplicate)",
                        "ar": [{"name": "周杰伦"}],
                        "al": {"name": "叶惠美"},
                        "dt": 269000
                    }
                },
                {
                    "id": 27591651,
                    "recommended": true,
                    "privilege": {
                        "id": 27591651,
                        "fee": 0,
                        "st": 0,
                        "pl": 320000,
                        "dl": 320000
                    },
                    "songInfo": {
                        "id": 27591651,
                        "name": "夜曲",
                        "ar": [{"name": "周杰伦"}],
                        "al": {
                            "name": "十一月的萧邦",
                            "picUrl": "https://p2.music.126.net/def/209951165.jpg"
                        },
                        "dt": 226000,
                        "fee": 0
                    }
                },
                {
                    "id": 300123,
                    "name": "直出单曲",
                    "artists": [{"name": "测试歌手"}],
                    "album": {
                        "name": "测试专辑",
                        "picUrl": "https://p1.music.126.net/xyz/309951165.jpg"
                    },
                    "duration": 180000,
                    "fee": 0
                }
            ]
        });

        let tracks = parse_heartbeat_tracks_json(&payload).expect("parse heartbeat");
        assert_eq!(tracks.len(), 3);
        assert_eq!(tracks[0].id, "ne:186016");
        assert_eq!(tracks[0].name, "晴天");
        assert_eq!(tracks[0].artist_name, "周杰伦");
        assert_eq!(
            tracks[0].artwork_url.as_deref(),
            Some("https://p1.music.126.net/abc/109951165.jpg?param=480y480")
        );
        let access0 = inspect_ne_track_access(&tracks[0]);
        assert!(access0.requires_vip);
        assert_eq!(access0.play, NePlayAccess::Full);
        assert_eq!(access0.download, NeDownloadAccess::Restricted);

        assert_eq!(tracks[1].id, "ne:27591651");
        assert_eq!(tracks[1].name, "夜曲");
        let access1 = inspect_ne_track_access(&tracks[1]);
        assert!(!access1.requires_vip);
        assert_eq!(access1.play, NePlayAccess::Full);
        assert_eq!(access1.download, NeDownloadAccess::Downloadable);

        assert_eq!(tracks[2].id, "ne:300123");
        assert_eq!(tracks[2].name, "直出单曲");
        assert_eq!(tracks[2].artist_name, "测试歌手");
    }

    #[test]
    fn parse_heartbeat_response_handles_login_required_and_error_codes() {
        let unauth = json!({ "code": 301, "msg": "需要登录" });
        let err = parse_heartbeat_tracks_json(&unauth).unwrap_err();
        assert!(err.contains("请先登录网易云音乐账号"));

        let failed = json!({ "code": 400, "message": "参数错误" });
        let err2 = parse_heartbeat_tracks_json(&failed).unwrap_err();
        assert!(err2.contains("400"));
        assert!(err2.contains("参数错误"));
    }

    #[test]
    fn extract_liked_playlist_prefers_owned_special_type_5() {
        let playlists = json!({
            "code": 200,
            "playlist": [
                {
                    "id": 1111,
                    "name": "朋友喜欢的音乐",
                    "specialType": 5,
                    "creator": { "userId": 99999 }
                },
                {
                    "id": 2222,
                    "name": "我的红心歌单",
                    "specialType": 5,
                    "creator": { "userId": 42 }
                },
                {
                    "id": 3333,
                    "name": "通勤歌单",
                    "specialType": 0,
                    "creator": { "userId": 42 }
                }
            ]
        });
        assert_eq!(
            extract_liked_playlist_id_from_user_playlists(&playlists, 42).as_deref(),
            Some("2222")
        );
    }

    #[test]
    fn personal_fm_batch_dedup_excludes_both_prefixed_and_raw_ids() {
        let r1 = json!({
            "code": 200,
            "data": [
                { "id": 101, "name": "Song 101", "artists": [{"name": "A"}], "album": {"name": "Alb"}, "duration": 200000 },
                { "id": 102, "name": "Song 102", "artists": [{"name": "A"}], "album": {"name": "Alb"}, "duration": 200000 },
                { "id": 103, "name": "Song 103", "artists": [{"name": "A"}], "album": {"name": "Alb"}, "duration": 200000 }
            ]
        });
        let r2 = json!({
            "code": 200,
            "data": [
                { "id": 102, "name": "Song 102 dup", "artists": [{"name": "A"}], "album": {"name": "Alb"}, "duration": 200000 },
                { "id": 104, "name": "Song 104", "artists": [{"name": "B"}], "album": {"name": "Alb"}, "duration": 210000 },
                { "id": 105, "name": "Song 105", "artists": [{"name": "B"}], "album": {"name": "Alb"}, "duration": 210000 }
            ]
        });
        let r3 = json!({
            "code": 200,
            "data": [
                { "id": 105, "name": "Song 105 dup", "artists": [{"name": "B"}], "album": {"name": "Alb"}, "duration": 210000 },
                { "id": 106, "name": "Song 106", "artists": [{"name": "C"}], "album": {"name": "Alb"}, "duration": 220000 },
                { "id": 107, "name": "Song 107", "artists": [{"name": "C"}], "album": {"name": "Alb"}, "duration": 220000 }
            ]
        });

        let exclude = vec!["ne:101".to_string(), "103".to_string()];
        let mut seen = build_fm_seen_set(&exclude, 9);
        let mut out = Vec::new();

        assert_eq!(merge_fresh_fm_tracks(parse_personal_fm_response(&r1), &mut seen, &mut out), 1);
        assert_eq!(merge_fresh_fm_tracks(parse_personal_fm_response(&r2), &mut seen, &mut out), 2);
        assert_eq!(merge_fresh_fm_tracks(parse_personal_fm_response(&r3), &mut seen, &mut out), 2);

        let ids: Vec<&str> = out.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(ids, vec!["ne:102", "ne:104", "ne:105", "ne:106", "ne:107"]);
    }

    #[test]
    fn fetch_heartbeat_rejects_empty_cookie_immediately() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("rt");
        let err = rt
            .block_on(fetch_heartbeat_tracks("ne:186016", "12345", None, ""))
            .unwrap_err();
        assert!(err.contains("请先登录网易云音乐账号"));
    }

    #[test]
    fn parse_song_stream_candidate_extracts_loudness_ttl_trial_and_labels() {
        let full_hires = json!({
            "id": 186016,
            "code": 200,
            "url": "https://m8.music.126.net/test/track.flac",
            "br": 1_850_000,
            "type": "flac",
            "level": "hires",
            "expi": 1200,
            "gain": -7.5,
            "peak": 0.98,
            "freeTrialInfo": null
        });
        let s = parse_song_stream_candidate(&full_hires, NetEaseQuality::HiRes, None, 1_700_000_000)
            .expect("valid hi-res candidate");
        assert_eq!(s.file_ext, "flac");
        assert_eq!(s.codec, "flac");
        assert_eq!(s.quality_label, "Hi-Res 无损");
        assert_eq!(s.nominal_bitrate_kbps, 1850);
        assert!(!s.is_trial);
        assert_eq!(s.expires_at_unix, Some(1_700_001_200));
        assert!((s.gain_db.unwrap() - (-7.5)).abs() < 1e-4);
        assert!((s.peak.unwrap() - 0.98).abs() < 1e-4);
        assert!((s.loudness_lufs.unwrap() - (-10.5)).abs() < 1e-4);
        assert!(s.trial_start_ms.is_none());
        assert!(s.trial_end_ms.is_none());

        let trial = json!({
            "id": 186016,
            "code": 200,
            "url": "https://m7.music.126.net/test/preview.mp3",
            "br": 128_000,
            "type": "mp3",
            "level": "standard",
            "expi": 600,
            "freeTrialInfo": { "start": 30.0, "end": 60.5 }
        });
        let ts = parse_song_stream_candidate(&trial, NetEaseQuality::ExHigh, None, 1_700_000_000)
            .expect("valid trial candidate");
        assert!(ts.is_trial);
        assert_eq!(ts.quality_label, "VIP 试听");
        assert_eq!(ts.trial_start_ms, Some(30_000));
        assert_eq!(ts.trial_end_ms, Some(60_500));

        let rejected = json!({ "id": 186016, "code": 404, "url": null });
        assert!(parse_song_stream_candidate(&rejected, NetEaseQuality::Standard, None, 0).is_none());
    }

    #[test]
    fn pick_preferred_stream_prefers_full_over_trial_and_higher_bitrate() {
        let trial_320 = ResolvedAudioStream {
            url: "https://a/t.mp3".to_string(),
            nominal_bitrate_kbps: 320,
            is_trial: true,
            ..Default::default()
        };
        let full_128 = ResolvedAudioStream {
            url: "https://a/f128.mp3".to_string(),
            nominal_bitrate_kbps: 128,
            is_trial: false,
            ..Default::default()
        };
        let full_999 = ResolvedAudioStream {
            url: "https://a/f999.flac".to_string(),
            nominal_bitrate_kbps: 999,
            is_trial: false,
            ..Default::default()
        };
        let picked = pick_preferred_stream(Some(trial_320.clone()), full_128.clone());
        assert!(!picked.is_trial);
        assert_eq!(picked.url, "https://a/f128.mp3");

        let picked2 = pick_preferred_stream(Some(full_128), trial_320);
        assert!(!picked2.is_trial);
        assert_eq!(picked2.url, "https://a/f128.mp3");

        let picked3 = pick_preferred_stream(Some(picked2), full_999);
        assert_eq!(picked3.nominal_bitrate_kbps, 999);
    }

    #[test]
    fn parse_netease_lyrics_handles_yrc_ytlrc_romalrc_credits_and_pure_music() {
        let yrc_payload = json!({
            "code": 200,
            "yrc": {
                "lyric": "{\"t\":0,\"c\":[{\"tx\":\"作词: \"},{\"tx\":\"方文山\"}]}\n[1000,2000](1000,1000,0)晴(2000,1000,0)天\n[4000,2000](4000,1000,0)刮(5000,1000,0)风"
            },
            "ytlrc": {
                "lyric": "[1000,2000](1000,2000,0)Sunny Day\n[4000,2000](4000,2000,0)Windy"
            }
        });
        let parsed = parse_netease_lyrics_json(&yrc_payload).expect("yrc parsed");
        assert!(parsed.is_syllable_synced);
        assert_eq!(parsed.source_name, "网易云逐字歌词 (YRC)");
        assert_eq!(parsed.songwriters, vec!["作词: 方文山".to_string()]);
        assert_eq!(parsed.lines.len(), 2);
        assert_eq!(parsed.lines[0].text, "晴天");
        assert_eq!(parsed.lines[0].translation.as_deref(), Some("Sunny Day"));

        let roma_only = json!({
            "code": 200,
            "lrc": { "lyric": "[00:01.00]夜に駆ける\n[00:05.00]沈むように" },
            "romalrc": { "lyric": "[00:01.00]yo ru ni ka ke ru\n[00:05.00]shi zu mu yo u ni" }
        });
        let parsed_roma = parse_netease_lyrics_json(&roma_only).expect("lrc + roma parsed");
        assert_eq!(parsed_roma.source_name, "网易云歌词 (LRC·音译)");
        assert_eq!(
            parsed_roma.lines[0].translation.as_deref(),
            Some("yo ru ni ka ke ru")
        );

        let pure = json!({ "code": 200, "pureMusic": true, "nolyric": true });
        assert!(parse_netease_lyrics_json(&pure).is_none());
    }

    #[test]
    fn parse_recent_songs_containers_and_play_record_week_alltime() {
        let recent_songs_json = json!({
            "code": 200,
            "data": {
                "total": 2,
                "list": [
                    {
                        "resourceId": "186016",
                        "playTime": 1_700_000_000_000i64,
                        "resourceType": "SONG",
                        "data": {
                            "id": 186016,
                            "name": "晴天",
                            "ar": [{"id": 6452, "name": "周杰伦"}],
                            "al": {"id": 18905, "name": "叶惠美", "picUrl": "https://p1.music.126.net/a/1.jpg"},
                            "dt": 269000
                        }
                    }
                ]
            }
        });
        let recent = parse_recent_songs_response(&recent_songs_json, 10);
        assert_eq!(recent.len(), 1);
        assert_eq!(recent[0].track.id, "ne:186016");
        assert_eq!(recent[0].played_at_ms, Some(1_700_000_000_000));
        assert_eq!(recent[0].played_at_unix, Some(1_700_000_000));

        let recent_pl_json = json!({
            "code": 200,
            "data": {
                "list": [{
                    "resourceId": "5001",
                    "playTime": 1_700_000_500_000i64,
                    "resourceType": "PLAYLIST",
                    "data": {
                        "id": 5001,
                        "name": "深夜歌单",
                        "trackCount": 42,
                        "coverImgUrl": "https://p1.music.126.net/p/1.jpg",
                        "creator": { "nickname": "小云" }
                    }
                }]
            }
        });
        let pls = parse_recent_containers_response(&recent_pl_json, "ne-playlist", 10);
        assert_eq!(pls.len(), 1);
        assert_eq!(pls[0].0, 1_700_000_500_000);
        assert_eq!(pls[0].1.kind, "ne-playlist");
        assert_eq!(pls[0].1.title, "深夜歌单");
        assert_eq!(pls[0].1.item_count, Some(42));

        let record_json = json!({
            "code": 200,
            "weekData": [{
                "playCount": 18,
                "score": 100,
                "song": {
                    "id": 27591651,
                    "name": "夜曲",
                    "ar": [{"name": "周杰伦"}],
                    "al": {"name": "十一月的萧邦", "picUrl": "https://p2.music.126.net/b/2.jpg"},
                    "dt": 226000
                }
            }],
            "allData": [{
                "playCount": 95,
                "score": 88,
                "song": {
                    "id": 186016,
                    "name": "晴天",
                    "ar": [{"name": "周杰伦"}],
                    "al": {"name": "叶惠美"},
                    "dt": 269000
                }
            }]
        });
        let week = parse_play_record_response(&record_json, PlayRecordPeriod::Week);
        assert_eq!(week.len(), 1);
        assert_eq!(week[0].play_count, Some(18));
        assert_eq!(week[0].score, Some(100.0));
        assert_eq!(week[0].subtitle_badge.as_deref(), Some("播放 18 次"));

        let all = parse_play_record_response(&record_json, PlayRecordPeriod::AllTime);
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].play_count, Some(95));
        assert_eq!(all[0].track.id, "ne:186016");
    }

    #[test]
    fn build_scrobble_weblog_payload_maps_sources_and_rejects_invalid_ids() {
        let ev = PlayReportEvent {
            backend: crate::backends::PlaybackBackend::NetEase,
            track: AgentTrackInput {
                id: "ne:186016".to_string(),
                name: "晴天".to_string(),
                ..Default::default()
            },
            played_sec: 192.6,
            duration_sec: 269.0,
            source_kind: Some("ne-album".to_string()),
            source_id: Some("18905".to_string()),
            completed: true,
        };
        let payload = build_scrobble_weblog_payload(&ev).expect("valid weblog payload");
        let logs_str = payload.get("logs").and_then(Value::as_str).unwrap();
        let logs: Value = serde_json::from_str(logs_str).unwrap();
        assert_eq!(logs[0]["action"], "play");
        assert_eq!(logs[0]["json"]["id"], 186016);
        assert_eq!(logs[0]["json"]["time"], 193);
        assert_eq!(logs[0]["json"]["source"], "album");
        assert_eq!(logs[0]["json"]["sourceId"], "18905");
        assert_eq!(logs[0]["json"]["end"], "playend");

        let bad = PlayReportEvent {
            track: AgentTrackInput {
                id: "not-a-number".to_string(),
                ..Default::default()
            },
            ..ev
        };
        assert!(build_scrobble_weblog_payload(&bad).is_none());
    }

    #[test]
    fn parse_daily_songs_joins_inline_and_recommend_reasons() {
        let payload = json!({
            "code": 200,
            "data": {
                "dailySongs": [
                    {
                        "id": 1001,
                        "name": "歌一",
                        "reason": "超 85% 人播放",
                        "ar": [{"name": "歌手甲"}],
                        "al": {"name": "专一"},
                        "dt": 210000
                    },
                    {
                        "id": 1002,
                        "name": "歌二",
                        "ar": [{"name": "歌手乙"}],
                        "al": {"name": "专二"},
                        "dt": 220000
                    }
                ],
                "recommendReasons": [
                    { "songId": 1002, "reason": "根据你常听的华语流行" }
                ]
            }
        });
        let items = parse_daily_songs_response(&payload);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].reason.as_deref(), Some("超 85% 人播放"));
        assert_eq!(items[1].reason.as_deref(), Some("根据你常听的华语流行"));
    }

    #[test]
    fn parse_user_playlists_categorized_splits_liked_created_subscribed() {
        let payload = json!({
            "playlist": [
                {
                    "id": 10,
                    "name": "我喜欢的音乐",
                    "specialType": 5,
                    "subscribed": false,
                    "trackCount": 120,
                    "creator": { "userId": 77 }
                },
                {
                    "id": 20,
                    "name": "深夜编码",
                    "specialType": 0,
                    "subscribed": false,
                    "trackCount": 35,
                    "creator": { "userId": 77 }
                },
                {
                    "id": 30,
                    "name": "官方热歌合集",
                    "specialType": 0,
                    "subscribed": true,
                    "trackCount": 200,
                    "creator": { "userId": 999 }
                }
            ]
        });
        let cat = parse_user_playlists_categorized(&payload, 77);
        assert_eq!(cat.liked.as_ref().map(|p| p.id.as_str()), Some("10"));
        assert_eq!(cat.liked.as_ref().and_then(|p| p.badge.as_deref()), Some("我喜欢"));
        assert_eq!(cat.created.len(), 1);
        assert_eq!(cat.created[0].id, "20");
        assert_eq!(cat.created[0].badge.as_deref(), Some("自建歌单"));
        assert_eq!(cat.subscribed.len(), 1);
        assert_eq!(cat.subscribed[0].id, "30");
        assert_eq!(cat.subscribed[0].badge.as_deref(), Some("收藏歌单"));
    }

    #[test]
    fn group_artist_release_sections_classifies_albums_singles_live_and_similar() {
        let albums = vec![
            json!({ "id": 1, "name": "叶惠美", "size": 11, "type": "专辑", "subType": "录音室版", "publishTime": 1_059_580_800_000i64 }),
            json!({ "id": 2, "name": "Mojito", "size": 1, "type": "Single", "publishTime": 1_591_891_200_000i64 }),
            json!({ "id": 3, "name": "无与伦比演唱会 Live", "size": 24, "type": "专辑", "subType": "现场版", "publishTime": 1_106_236_800_000i64 }),
        ];
        let simi = vec![PlatformCard {
            id: "6453".to_string(),
            kind: "ne-artist".to_string(),
            title: "林俊杰".to_string(),
            ..Default::default()
        }];
        let (all, sections) = group_artist_release_sections(&albums, "周杰伦", simi);
        assert_eq!(all.len(), 3);
        assert_eq!(sections.len(), 4);
        assert_eq!(sections[0].key, "albums");
        assert_eq!(sections[0].items[0].title, "叶惠美");
        assert!(sections[0].items[0].subtitle.contains("2003"));
        assert_eq!(sections[1].key, "singles");
        assert_eq!(sections[1].items[0].title, "Mojito");
        assert_eq!(sections[2].key, "live");
        assert_eq!(sections[2].items[0].title, "无与伦比演唱会 Live");
        assert_eq!(sections[3].key, "similar");
        assert_eq!(sections[3].items[0].title, "林俊杰");
    }

    #[test]
    fn parse_toplist_cards_and_liked_id_helpers() {
        let top_json = json!({
            "list": [
                {
                    "id": 19723756,
                    "name": "飙升榜",
                    "updateFrequency": "每天更新",
                    "coverImgUrl": "http://p1.music.126.net/top/1.jpg",
                    "tracks": [
                        { "first": "晴天", "second": "周杰伦" },
                        { "first": "夜曲", "second": "周杰伦" }
                    ]
                },
                {
                    "id": 991319590,
                    "name": "云音乐说唱榜",
                    "updateFrequency": "每周五更新",
                    "coverImgUrl": "https://p2.music.126.net/top/2.jpg"
                }
            ]
        });
        let cards = parse_toplist_cards(&top_json, 10);
        assert_eq!(cards.len(), 2);
        assert_eq!(cards[0].badge.as_deref(), Some("官方榜"));
        assert!(cards[0].subtitle.contains("1. 晴天 - 周杰伦"));
        assert!(cards[0].description.contains("2. 夜曲 - 周杰伦"));
        assert_eq!(cards[1].badge.as_deref(), Some("榜单"));

        let mut liked = HashSet::new();
        liked.insert("186016".to_string());
        assert!(is_song_id_liked(&liked, "ne:186016"));
        assert!(is_song_id_liked(&liked, "186016"));
        assert!(!is_song_id_liked(&liked, "ne:999"));
        assert_eq!(format_year_from_ms(1_704_067_200_000).as_deref(), Some("2024"));
        assert_eq!(format_year_from_ms(0), None);
    }

    #[test]
    fn parse_netease_lyrics_falls_through_credit_only_aux_to_tlyric_and_romalrc() {
        // Credit-only ytlrc normalizes to empty and must fall through to valid tlyric (not roma-only).
        let credit_only_ytlrc = json!({
            "code": 200,
            "yrc": {
                "lyric": "[1000,2000](1000,1000,0)晴(2000,1000,0)天\n[4000,2000](4000,1000,0)刮(5000,1000,0)风"
            },
            "ytlrc": {
                "lyric": "{\"t\":0,\"c\":[{\"tx\":\"翻译: 网易云\"}]}\n   "
            },
            "tlyric": {
                "lyric": "[00:01.00]Sunny Day\n[00:04.00]Windy"
            }
        });
        let parsed = parse_netease_lyrics_json(&credit_only_ytlrc).expect("yrc + fallback tlyric");
        assert_eq!(parsed.source_name, "网易云逐字歌词 (YRC)");
        assert_eq!(parsed.lines[0].translation.as_deref(), Some("Sunny Day"));
        assert_eq!(parsed.lines[1].translation.as_deref(), Some("Windy"));

        // Credit-only ytlrc + credit-only tlyric must fall through to romalrc and mark `·音译`.
        let fallback_to_roma = json!({
            "code": 200,
            "lrc": { "lyric": "[00:01.00]夜に駆ける\n[00:05.00]沈むように" },
            "ytlrc": { "lyric": "{\"t\":0,\"c\":[{\"tx\":\"翻译贡献者\"}]}" },
            "tlyric": { "lyric": "{\"t\":0,\"c\":[{\"tx\":\"翻译: 无\"}]}\n" },
            "romalrc": { "lyric": "[00:01.00]yo ru ni ka ke ru\n[00:05.00]shi zu mu yo u ni" }
        });
        let parsed_roma =
            parse_netease_lyrics_json(&fallback_to_roma).expect("lrc + fallback romalrc");
        assert_eq!(parsed_roma.source_name, "网易云歌词 (LRC·音译)");
        assert_eq!(
            parsed_roma.lines[0].translation.as_deref(),
            Some("yo ru ni ka ke ru")
        );
    }

    #[test]
    fn ne_encode_type_matches_quality_tier_and_full_fallback_chain() {
        assert_eq!(ne_encode_type_for_quality(NetEaseQuality::HiRes), "flac");
        assert_eq!(ne_encode_type_for_quality(NetEaseQuality::Lossless), "flac");
        assert_eq!(ne_encode_type_for_quality(NetEaseQuality::ExHigh), "mp3");
        assert_eq!(ne_encode_type_for_quality(NetEaseQuality::Standard), "mp3");
        assert_eq!(
            NetEaseQuality::HiRes.fallback_chain(),
            &[
                NetEaseQuality::HiRes,
                NetEaseQuality::Lossless,
                NetEaseQuality::ExHigh,
                NetEaseQuality::Standard,
            ]
        );
    }

    #[test]
    fn validate_iso_date_strip_ne_id_and_reject_invalid_container_ids() {
        assert!(is_valid_iso_date("2026-12-04"));
        assert!(is_valid_iso_date("2024-01-31"));
        assert!(!is_valid_iso_date("2026-ab-04"));
        assert!(!is_valid_iso_date("2026-13-04"));
        assert!(!is_valid_iso_date("2026-12-00"));
        assert!(!is_valid_iso_date("2026-12-04&x=1"));
        assert!(!is_valid_iso_date("2026-1-4"));
        assert!(!is_valid_iso_date(""));

        assert_eq!(strip_ne_id("ne:186016"), "186016");
        assert_eq!(strip_ne_id("ne-song:186016"), "186016");
        assert_eq!(strip_ne_id("ne-playlist:19723756"), "19723756");
        assert_eq!(strip_ne_id("ne-album:18905"), "18905");
        assert_eq!(strip_ne_id("ne-artist:6452"), "6452");

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("rt");
        let album_err = rt
            .block_on(fetch_container_detail("ne-album", "../evil?x=1", "", None))
            .unwrap_err();
        assert!(album_err.contains("无效的网易云专辑 ID"));
        let artist_err = rt
            .block_on(fetch_container_detail("ne-artist", "6452&foo=bar", "", None))
            .unwrap_err();
        assert!(artist_err.contains("无效的网易云歌手 ID"));
        let pl_err = rt
            .block_on(fetch_container_detail("ne-playlist", "not-a-number", "", None))
            .unwrap_err();
        assert!(pl_err.contains("无效的网易云歌单 ID"));
        let date_err = rt
            .block_on(fetch_daily_history_songs("2026-ab-04", "MUSIC_U=dummy"))
            .unwrap_err();
        assert!(date_err.contains("无效的历史日推日期格式"));
    }

    #[test]
    fn parse_song_stream_candidate_strips_cookie_upgrades_https_and_rejects_untrusted_hosts() {
        let http_official = json!({
            "id": 186016,
            "code": 200,
            "url": "http://m701.music.126.net/2026/track.flac?auth=1",
            "br": 999_000,
            "type": "flac",
            "level": "lossless"
        });
        let s = parse_song_stream_candidate(
            &http_official,
            NetEaseQuality::Lossless,
            Some("MUSIC_U=secret_token; __csrf=csrf123"),
            1_700_000_000,
        )
        .expect("official NetEase CDN must pass and upgrade to HTTPS");
        assert_eq!(s.url, "https://m701.music.126.net/2026/track.flac?auth=1");
        assert_eq!(s.cookie, None, "session cookies must never attach to CDN streams");

        for bad_url in [
            "http://127.0.0.1:8080/song.mp3",
            "http://192.168.1.5/song.mp3",
            "http://[::1]/song.mp3",
            "https://evil.example.com/song.mp3",
            "https://music.126.net.evil.com/song.mp3",
            "file:///C:/Windows/win.ini",
            "https://user:pass@m8.music.126.net/song.mp3",
            "https://m8.music.126.net:8443/song.mp3",
        ] {
            let bad = json!({ "id": 186016, "code": 200, "url": bad_url, "br": 128_000, "type": "mp3" });
            assert!(
                parse_song_stream_candidate(&bad, NetEaseQuality::Standard, Some("MUSIC_U=x"), 0)
                    .is_none(),
                "must reject untrusted stream URL: {bad_url}"
            );
        }
    }

    #[test]
    fn playlist_detail_joins_top_level_privileges_and_seed_skips_no_copyright() {
        let payload = json!({
            "code": 200,
            "playlist": {
                "id": 999,
                "tracks": [
                    {
                        "id": 1001,
                        "name": "无版权曲目",
                        "ar": [{"name": "歌手甲"}],
                        "al": {"name": "专甲"},
                        "dt": 200000,
                        "fee": 1
                    },
                    {
                        "id": 1002,
                        "name": "VIP 完整曲目",
                        "ar": [{"name": "歌手乙"}],
                        "al": {"name": "专乙"},
                        "dt": 210000,
                        "fee": 1
                    }
                ]
            },
            "privileges": [
                { "id": 1001, "fee": 1, "payed": 0, "st": -200, "pl": 0, "dl": 0 },
                { "id": 1002, "fee": 1, "payed": 0, "st": 0, "pl": 999000, "dl": 999000 }
            ]
        });

        let tracks = parse_playlist_detail_inline_tracks(&payload);
        assert_eq!(tracks.len(), 2);
        let acc0 = inspect_ne_track_access(&tracks[0]);
        assert_eq!(acc0.play, NePlayAccess::Unavailable);
        assert_eq!(acc0.download, NeDownloadAccess::Restricted);

        let acc1 = inspect_ne_track_access(&tracks[1]);
        assert!(acc1.requires_vip);
        assert_eq!(acc1.play, NePlayAccess::Full);
        assert_eq!(acc1.download, NeDownloadAccess::Downloadable);

        assert_eq!(
            select_liked_playlist_seed_track_id(&payload).as_deref(),
            Some("1002")
        );
    }

    #[test]
    fn stream_denial_and_timeout_budget_short_circuit_correctly() {
        // Authoritative copyright / not-found codes stop immediately
        assert_eq!(
            classify_ne_stream_denial(&json!({"code": -110, "url": null}), true, false, None),
            NeStreamDenial::StopImmediately
        );
        assert_eq!(
            classify_ne_stream_denial(&json!({"code": 404, "url": null}), true, false, None),
            NeStreamDenial::StopImmediately
        );
        // Unpurchased paid album stops immediately
        assert_eq!(
            classify_ne_stream_denial(
                &json!({"code": 200, "fee": 4, "payed": 0, "url": null}),
                true,
                false,
                None
            ),
            NeStreamDenial::StopImmediately
        );
        // Guest hitting VIP-only trial stops immediately
        assert_eq!(
            classify_ne_stream_denial(
                &json!({"code": 200, "fee": 1, "payed": 0, "freeTrialInfo": {"start": 0, "end": 30}}),
                false,
                false,
                None
            ),
            NeStreamDenial::StopImmediately
        );
        // Authenticated VIP hitting trial on HiRes must continue downgrading to Lossless/ExHigh
        assert_eq!(
            classify_ne_stream_denial(
                &json!({"code": 200, "fee": 1, "payed": 0, "freeTrialInfo": {"start": 0, "end": 30}}),
                true,
                false,
                None
            ),
            NeStreamDenial::None
        );
        // Authenticated user still getting trial at lowest Standard tier skips plain/legacy fallback
        assert_eq!(
            classify_ne_stream_denial(
                &json!({"code": 200, "fee": 1, "payed": 0, "freeTrialInfo": {"start": 0, "end": 30}}),
                true,
                true,
                None
            ),
            NeStreamDenial::StopAfterChain
        );

        // Consecutive timeout short-circuiting
        let mut budget = NeResolveBudget::new(Duration::from_secs(18));
        assert!(budget.next_attempt_timeout().is_some());
        budget.record_timeout();
        assert!(!budget.aborted_by_timeout);
        budget.record_response();
        assert_eq!(budget.consecutive_timeouts, 0);
        budget.record_timeout();
        budget.record_timeout();
        assert!(budget.aborted_by_timeout);
        assert!(budget.next_attempt_timeout().is_none());
    }

    #[test]
    fn privilege_no_trial_and_expired_vip_classification() {
        // Explicit no-trial VIP track (`resConsumable: true, listenType: null`) must be Unavailable
        let no_trial_vip = parse_ne_song(
            &json!({
                "id": 5001,
                "name": "无试听 VIP 曲",
                "ar": [{"name": "歌手"}],
                "al": {"name": "专辑"},
                "dt": 200000,
                "fee": 1,
                "privilege": {
                    "id": 5001,
                    "st": 0,
                    "pl": 0,
                    "dl": 0,
                    "fee": 1,
                    "payed": 0,
                    "freeTrialPrivilege": {
                        "resConsumable": true,
                        "userConsumable": false,
                        "listenType": null
                    }
                }
            }),
            None,
        )
        .unwrap();
        assert_eq!(
            inspect_ne_track_access(&no_trial_vip).play,
            NePlayAccess::Unavailable
        );

        // Track with `cannotListenReason` must also be Unavailable
        let cannot_listen = parse_ne_song(
            &json!({
                "id": 5002,
                "name": "不可听曲",
                "ar": [{"name": "歌手"}],
                "al": {"name": "专辑"},
                "dt": 200000,
                "fee": 1,
                "privilege": {
                    "id": 5002,
                    "st": 0,
                    "pl": 0,
                    "dl": 0,
                    "fee": 1,
                    "payed": 0,
                    "freeTrialPrivilege": {
                        "resConsumable": false,
                        "listenType": null,
                        "cannotListenReason": 1
                    }
                }
            }),
            None,
        )
        .unwrap();
        assert_eq!(
            inspect_ne_track_access(&cannot_listen).play,
            NePlayAccess::Unavailable
        );

        // Expired VIP (`rights: false, vipCode: 100`) must NOT be labeled "黑胶 VIP"
        let expired_vip = json!({
            "data": {
                "redVipLevel": 4,
                "associator": { "vipCode": 100, "rights": false },
                "redplus": { "rights": false },
                "musicPackage": { "rights": false }
            }
        });
        let (is_vip, lvl, lbl) = parse_vip_info_json(&expired_vip, 0);
        assert!(!is_vip);
        assert_eq!(lvl, 4);
        assert!(!lbl.contains("黑胶 VIP"));
        assert!(lbl.starts_with("普通用户"));

        // Even with stale fallback vipType=11, explicit `rights: false` wins
        let (is_vip2, _, lbl2) = parse_vip_info_json(&expired_vip, 11);
        assert!(!is_vip2);
        assert!(!lbl2.contains("黑胶 VIP"));
    }

    #[test]
    fn parse_netease_search_candidates_handles_eapi_cloudsearch_and_legacy_shapes() {
        let eapi_json = json!({
            "code": 200,
            "result": {
                "songs": [{
                    "id": 186016,
                    "name": "晴天",
                    "ar": [{"id": 6452, "name": "周杰伦"}],
                    "al": {"id": 18905, "name": "叶惠美"},
                    "alia": ["专辑版"],
                    "dt": 269000
                }]
            }
        });
        let c1 = parse_netease_search_candidates_json(&eapi_json);
        assert_eq!(c1.len(), 1);
        assert_eq!(c1[0].id, 186016);
        assert_eq!(c1[0].name, "晴天");
        assert_eq!(c1[0].artists, "周杰伦");
        assert_eq!(c1[0].album, "叶惠美");
        assert_eq!(c1[0].alias, "专辑版");
        assert!((c1[0].duration_sec - 269.0).abs() < 1e-6);

        let legacy_json = json!({
            "code": 200,
            "result": {
                "songs": [{
                    "id": 27591651,
                    "name": "21 Guns",
                    "artists": [{"name": "Green Day"}],
                    "album": {"name": "21st Century Breakdown"},
                    "alias": ["Studio"],
                    "duration": 321200
                }]
            }
        });
        let c2 = parse_netease_search_candidates_json(&legacy_json);
        assert_eq!(c2.len(), 1);
        assert_eq!(c2[0].id, 27591651);
        assert_eq!(c2[0].name, "21 Guns");
        assert_eq!(c2[0].artists, "Green Day");
        assert_eq!(c2[0].album, "21st Century Breakdown");
        assert!((c2[0].duration_sec - 321.2).abs() < 1e-6);
    }
}
