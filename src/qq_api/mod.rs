use crate::am_agent::AgentTrackInput;
use crate::am_api::{EditorialItem, EditorialShelf, EditorialShelfKind};
use crate::backends::{
    edition_tag_mask, HomePageData, HomeSection, HomeSectionLayout, LibraryTabKind, PlatformCard,
    PlatformDetail, PlatformReleaseSection, PlayHistoryBundle, PlayHistoryEntry, QQQuality,
    ResolvedAudioStream, ShelfMoreTarget, EDITION_TAG_CONCERT, EDITION_TAG_EP, EDITION_TAG_LIVE,
    EDITION_TAG_OST, EDITION_TAG_SINGLE, EDITION_TAG_SOUNDTRACK,
};
use crate::lyrics::{self, ParsedLyrics};
use base64::{engine::general_purpose, Engine as _};
use once_cell::sync::Lazy;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::RwLock;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const QQ_REFERER: &str = "https://y.qq.com/";
const QQ_ORIGIN: &str = "https://y.qq.com";
const QQ_MUSICU_URL: &str = "https://u.y.qq.com/cgi-bin/musicu.fcg";
const QQ_PLACEHOLDER_ALBUM_MID: &str = "000MkMni19ClKG";
const QQ_DEFAULT_STREAM_SIP: &str = "https://ws.stream.qqmusic.qq.com/";

/// Safe upper cap on tracks hydrated for a single QQ Music playlist (aligned with NetEase's 5,000 cap).
pub const QQ_PLAYLIST_MAX_TRACKS: usize = 5000;
/// Page size requested per `uniform_get_Dissinfo` / `CgiGetDiss` `song_begin` batch.
pub const QQ_PLAYLIST_PAGE_SIZE: usize = 100;
/// Safe upper cap on tracks hydrated for an album detail page.
const QQ_ALBUM_MAX_TRACKS: usize = 500;
/// Safe upper cap on tracks hydrated for a toplist detail page.
const QQ_TOPLIST_MAX_TRACKS: usize = 300;
/// Safe upper cap on albums hydrated for an artist discography page.
const QQ_ARTIST_MAX_ALBUMS: usize = 120;

static QQ_HTTP: Lazy<crate::http_client::ProxyAwareClient> =
    Lazy::new(crate::http_client::ProxyAwareClient::browser_api);

/// Dedicated no-redirect HTTP client for QQ / WeChat QR login so every redirect host is validated
/// against official Tencent auth domains and every `Set-Cookie` header is captured cleanly.
static QQ_QR_HTTP: Lazy<crate::http_client::ProxyAwareClient> =
    Lazy::new(crate::http_client::ProxyAwareClient::browser_no_redirect);

/// Per-process pseudo-random 10-digit numeric GUID used by `musicu.fcg` stream & search requests.
static QQ_SESSION_GUID: Lazy<String> = Lazy::new(|| {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0x5A3C_91D7);
    let pid = std::process::id() as u64;
    let mixed = nanos
        .wrapping_mul(6_364_136_223_846_793_005)
        .wrapping_add(pid.wrapping_mul(1_442_695_040_888_963_407));
    let num = 1_000_000_000u64 + (mixed % 8_999_999_999u64);
    num.to_string()
});

// ============================================================================
// Public Types (Backwards-Compatible + Unified DTO Bridges)
// ============================================================================

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct QQAccountInfo {
    pub logged_in: bool,
    pub uin: String,
    pub nickname: String,
    pub message: String,
}

/// Extended QQ Music account profile including VIP entitlement, avatar, and encrypted UIN.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct QQAccountProfile {
    pub logged_in: bool,
    pub uin: String,
    pub encrypt_uin: String,
    pub nickname: String,
    pub avatar_url: Option<String>,
    pub is_vip: bool,
    pub vip_level: i64,
    pub vip_label: String,
    /// `1` = WeChat, `2` = QQ, `0` = unknown.
    pub login_type: u8,
    pub message: String,
}

impl QQAccountProfile {
    pub fn into_account_info(self) -> QQAccountInfo {
        QQAccountInfo {
            logged_in: self.logged_in,
            uin: self.uin,
            nickname: self.nickname,
            message: self.message,
        }
    }
}

/// Parsed QQ Music cookie credentials extracted from any supported pasted cookie format.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct QQCookieAuth {
    pub uin: String,
    pub keyst: String,
    pub encrypt_uin: String,
    pub p_skey: String,
    pub g_tk: u64,
    /// `1` = WeChat (`wxuin`/`wxopenid`), `2` = QQ (`uin`/`p_uin`), `0` = unknown.
    pub login_type: u8,
    pub normalized_cookie: String,
}

impl QQCookieAuth {
    #[inline]
    pub fn has_auth(&self) -> bool {
        !self.uin.is_empty() && !self.keyst.is_empty()
    }
}

/// Lightweight diagnostic summary of a pasted QQ Music cookie string (used by UI to warn when
/// `document.cookie` omitted HttpOnly `qm_keyst` / `qqmusic_key`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct QQCookieDiag {
    pub has_uin: bool,
    pub has_keyst: bool,
    pub is_wechat: bool,
}

/// Supported QR code login providers for QQ Music.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum QQQrLoginMode {
    #[default]
    QQ,
    WeChat,
}

/// State of an active QQ Music QR code login session.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum QQQrStatus {
    #[default]
    Waiting,
    Scanned,
    Confirmed,
    Expired,
    Error,
}

/// Active QR code login session returned by [`create_qq_qr_session`].
/// `qr_png_bytes` contains raw WIC-decodable QR image bytes (PNG for QQ, JPEG for WeChat) suitable
/// for direct upload via `D2DRenderer::insert_artwork_bytes`.
#[derive(Clone, Debug, Default)]
pub struct QQQrSession {
    /// `qrsig` cookie token for QQ QR login, or WeChat QR `uuid` for WeChat QR login.
    pub qrsig: String,
    pub qr_png_bytes: Vec<u8>,
    pub mode: QQQrLoginMode,
    pub status: QQQrStatus,
    pub status_text: String,
    /// Last WeChat long-poll status code (e.g. `Some(404)` after scan) forwarded via `&last=...`.
    pub last_code: Option<i64>,
}

impl QQQrSession {
    /// Applies a [`QQQrPollResult`] to update local session status and long-poll cursor.
    pub fn apply_poll_result(&mut self, res: &QQQrPollResult) {
        self.status = res.status;
        self.status_text = res.message.clone();
        if res.next_last_code.is_some() {
            self.last_code = res.next_last_code;
        }
    }
}

/// Result of a single [`poll_qq_qr_session`] check.
#[derive(Clone, Debug, Default)]
pub struct QQQrPollResult {
    pub status: QQQrStatus,
    pub message: String,
    pub cookie: Option<String>,
    pub nickname: Option<String>,
    pub next_last_code: Option<i64>,
}

#[derive(Clone, Debug, Default)]
pub struct QQCard {
    pub id: String,
    pub kind: String, // "qq-playlist", "qq-toplist", "qq-album", "qq-artist", "qq-radio", "qq-daily", "qq-liked", "qq-radar", "qq-recent"
    pub title: String,
    pub subtitle: String,
    pub description: String,
    pub artwork_url: Option<String>,
    pub badge: Option<String>,
    pub track_input: Option<AgentTrackInput>,
    pub play_count: Option<u64>,
    pub item_count: Option<u32>,
}

impl QQCard {
    pub fn into_platform_card(self) -> PlatformCard {
        PlatformCard {
            id: self.id,
            kind: self.kind,
            title: self.title,
            subtitle: self.subtitle,
            description: self.description,
            artwork_url: self.artwork_url,
            badge: self.badge,
            track_input: self.track_input,
            play_count: self.play_count,
            item_count: self.item_count,
            motion_video_url: None,
            motion_tall_video_url: None,
        }
    }

    pub fn to_editorial_item(&self) -> EditorialItem {
        EditorialItem {
            id: self.id.clone(),
            kind: self.kind.clone(),
            play_kind: self.kind.clone(),
            title: self.title.clone(),
            subtitle: self.subtitle.clone(),
            badge: self.badge.clone().unwrap_or_default(),
            artwork_url: self.artwork_url.clone().unwrap_or_default(),
            motion_video_url: None,
            motion_tall_video_url: None,
            storefront: "qq".to_string(),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct QQDetail {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub subtitle: String,
    pub description: String,
    pub artwork_url: Option<String>,
    pub tracks: Vec<AgentTrackInput>,
    pub related_albums: Vec<QQCard>,
    pub release_sections: Vec<PlatformReleaseSection>,
    pub similar_artists: Vec<QQCard>,
    pub creator_name: Option<String>,
    pub creator_id: Option<String>,
    pub extra_tags: Vec<String>,
    pub total_track_count: Option<usize>,
}

impl QQDetail {
    pub fn into_platform_detail(self) -> PlatformDetail {
        let mut related_cards: Vec<PlatformCard> = self
            .related_albums
            .into_iter()
            .map(QQCard::into_platform_card)
            .collect();
        for sim in self.similar_artists {
            related_cards.push(sim.into_platform_card());
        }
        let creator_kind = self.creator_id.as_ref().map(|_| "qq-artist".to_string());
        PlatformDetail {
            id: self.id,
            kind: self.kind,
            title: self.title,
            subtitle: self.subtitle,
            description: self.description,
            artwork_url: self.artwork_url,
            motion_video_url: None,
            tracks: self.tracks,
            related_cards,
            release_sections: self.release_sections,
            creator_name: self.creator_name,
            creator_id: self.creator_id,
            creator_kind,
            extra_tags: self.extra_tags,
            initial_track_index: None,
            total_track_count: self.total_track_count,
            is_subscribed: None,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct QQHomeBundle {
    pub shelves: Vec<EditorialShelf>,
    pub browse_shelves: Vec<EditorialShelf>,
    pub home_sections: Vec<HomeSection>,
    pub browse_sections: Vec<HomeSection>,
    pub playlists: Vec<QQCard>,
    pub albums: Vec<QQCard>,
    pub artists: Vec<QQCard>,
    pub songs: Vec<AgentTrackInput>,
    pub recent_tracks: Vec<PlayHistoryEntry>,
}

impl QQHomeBundle {
    pub fn into_home_page_data(self) -> HomePageData {
        HomePageData {
            home_sections: self.home_sections,
            browse_sections: self.browse_sections,
            albums: self
                .albums
                .into_iter()
                .map(QQCard::into_platform_card)
                .collect(),
            playlists: self
                .playlists
                .into_iter()
                .map(QQCard::into_platform_card)
                .collect(),
            songs: self.songs,
        }
    }
}

/// Detailed metadata for a single QQ Music song hydrated via `get_song_detail_yqq`.
#[derive(Clone, Debug, Default)]
pub struct QQSongMeta {
    pub track: AgentTrackInput,
    pub song_id: u64,
    pub song_type: i64,
    pub media_mid: String,
    pub album_mid: String,
    pub singer_mids: Vec<String>,
    pub is_vip: bool,
    pub has_hires: bool,
    pub has_flac: bool,
    pub has_320: bool,
    pub has_128: bool,
    pub publish_date: String,
    pub genre: String,
    pub company: String,
}

/// Hot search keyword entry from QQ Music's Hotkey service.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct QQSearchHotkey {
    pub query: String,
    pub title: String,
    pub description: String,
    pub score: u64,
    pub artwork_url: Option<String>,
}

// ============================================================================
// IDs, Covers, Text Sanitization & Cookie Normalization
// ============================================================================

pub fn strip_qq_id(raw: &str) -> String {
    raw.trim()
        .strip_prefix("qq:")
        .or_else(|| raw.trim().strip_prefix("qq-song:"))
        .unwrap_or(raw.trim())
        .trim()
        .to_string()
}

/// Computes QQ Music's standard hash33 `g_tk` token from `qm_keyst`, `p_skey`, or `skey`.
pub fn compute_qq_gtk(key: &str) -> u64 {
    let mut h: u64 = 5381;
    for &b in key.as_bytes() {
        h = h.wrapping_add(h << 5).wrapping_add(b as u64);
    }
    h & 0x7fff_ffff
}

/// Computes both legacy (`g_tk`, preferring `p_skey`/`skey` then `qm_keyst`) and modern
/// (`g_tk_new_20200303`, preferring `qm_keyst`/`qqmusic_key` then `p_skey`/`skey`) CSRF tokens.
/// WeChat and QR logins frequently omit `p_skey`; in that case both tokens derive from `keyst`.
pub fn compute_qq_gtk_pair(auth: &QQCookieAuth) -> (u64, u64) {
    let new_seed = if !auth.keyst.is_empty() {
        auth.keyst.as_str()
    } else if !auth.p_skey.is_empty() {
        auth.p_skey.as_str()
    } else {
        ""
    };
    let new_gtk = if new_seed.is_empty() {
        5381
    } else {
        compute_qq_gtk(new_seed)
    };
    let legacy_gtk = if !auth.p_skey.is_empty() {
        compute_qq_gtk(&auth.p_skey)
    } else {
        new_gtk
    };
    (legacy_gtk, new_gtk)
}

/// Computes QQ ptlogin2 `ptqrtoken` using hash33 seeded at `0` from the `qrsig` cookie value.
pub fn compute_qq_ptqrtoken(qrsig: &str) -> u64 {
    let mut e: u64 = 0;
    for &b in qrsig.as_bytes() {
        e = e.wrapping_add(e << 5).wrapping_add(b as u64);
    }
    e & 0x7fff_ffff
}

fn sanitize_uin_digits(raw: &str) -> String {
    let stripped = raw
        .trim()
        .trim_matches('"')
        .trim_start_matches(['o', 'O'])
        .trim_start_matches('0');
    if !stripped.is_empty() && stripped.bytes().all(|b| b.is_ascii_digit()) {
        stripped.to_string()
    } else {
        String::new()
    }
}

#[inline]
fn is_usable_qq_keyst(raw: &str) -> bool {
    let t = raw.trim();
    if t.is_empty() {
        return false;
    }
    !matches!(
        t.to_ascii_lowercase().as_str(),
        "null" | "undefined" | "none" | "deleted" | "0" | "false"
    )
}

#[inline]
fn is_prefixed_qq_keyst(raw: &str) -> bool {
    raw.starts_with("Q_H_L_") || raw.starts_with("W_X_")
}

/// Parses any pasted QQ Music cookie format (browser cookie string, `Cookie:`/`Set-Cookie:` header,
/// DevTools tab-separated rows, or `key: value` lines) into structured auth credentials.
pub fn parse_qq_cookie_auth(raw_cookie: &str) -> QQCookieAuth {
    let trimmed = raw_cookie
        .trim()
        .trim_matches(|c| c == '"' || c == '\'' || c == '`')
        .trim();
    if trimmed.is_empty() {
        return QQCookieAuth::default();
    }

    let mut pairs: Vec<(String, String)> = Vec::new();

    for line in trimmed.lines() {
        let mut l = line.trim();
        if l.is_empty() {
            continue;
        }
        let low = l.to_ascii_lowercase();
        if low.starts_with("set-cookie:") {
            l = l[11..].trim();
        } else if low.starts_with("cookie:") {
            l = l[7..].trim();
        }

        // DevTools Application -> Cookies table copy (`name\tvalue\tdomain...`)
        if l.contains('\t') {
            let cols: Vec<&str> = l
                .split('\t')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect();
            if cols.len() >= 2 && !cols[0].contains(' ') {
                pairs.push((
                    cols[0].to_string(),
                    cols[1].trim_matches('"').trim().to_string(),
                ));
                continue;
            }
        }

        // Single-line `key: value` format when no `=` precedes `:`
        if !l.contains(';') && !l.contains('=') {
            if let Some((k, v)) = l.split_once(':') {
                let kt = k.trim();
                let vt = v.trim().trim_matches('"').trim();
                if !kt.is_empty() && !vt.is_empty() && !kt.contains(' ') {
                    pairs.push((kt.to_string(), vt.to_string()));
                    continue;
                }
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
                if !kt.is_empty() && !vt.is_empty() {
                    pairs.push((kt.to_string(), vt.to_string()));
                }
            }
        }
    }

    let mut uin_direct = String::new();
    let mut qqmusic_uin = String::new();
    let mut musicid = String::new();
    let mut str_musicid = String::new();
    let mut p_uin = String::new();
    let mut o_cookie_uin = String::new();
    let mut wxuin = String::new();
    let mut qm_keyst_val = String::new();
    let mut qqmusic_key_val = String::new();
    let mut musickey_val = String::new();
    let mut last_any_keyst = String::new();
    let mut encrypt_uin = String::new();
    let mut p_skey = String::new();
    let mut skey = String::new();
    let mut explicit_login_type: Option<u8> = None;
    let mut saw_wx_marker = false;
    let mut saw_qq_marker = false;
    let mut norm_parts: Vec<String> = Vec::with_capacity(pairs.len() + 4);
    let mut key_index: HashMap<String, usize> = HashMap::with_capacity(pairs.len() + 4);

    for (k, v) in pairs {
        if k.bytes()
            .any(|b| b <= 0x20 || b == 0x7f || b == b';' || b == b'=')
            || v.bytes().any(|b| b < 0x20 || b == 0x7f || b == b';')
        {
            continue;
        }
        let kl = k.to_ascii_lowercase();
        match kl.as_str() {
            "uin" => {
                let d = sanitize_uin_digits(&v);
                if !d.is_empty() {
                    uin_direct = d;
                }
            }
            "qqmusic_uin" => {
                let d = sanitize_uin_digits(&v);
                if !d.is_empty() {
                    qqmusic_uin = d;
                }
            }
            "musicid" => {
                let d = sanitize_uin_digits(&v);
                if !d.is_empty() {
                    musicid = d;
                }
            }
            "str_musicid" => {
                let d = sanitize_uin_digits(&v);
                if !d.is_empty() {
                    str_musicid = d;
                }
            }
            "p_uin" => {
                let d = sanitize_uin_digits(&v);
                if !d.is_empty() {
                    p_uin = d;
                }
            }
            "o_cookie" => {
                let d = sanitize_uin_digits(&v);
                if !d.is_empty() {
                    o_cookie_uin = d;
                }
            }
            "wxuin" => {
                saw_wx_marker = true;
                let d = sanitize_uin_digits(&v);
                if !d.is_empty() {
                    wxuin = d;
                }
            }
            "wxopenid" | "wxrefresh_token" | "wxunionid" => {
                saw_wx_marker = true;
            }
            "psrf_qqaccess_token" | "psrf_qqopenid" | "psrf_qqrefresh_token" => {
                saw_qq_marker = true;
            }
            "qm_keyst" => {
                if is_usable_qq_keyst(&v) {
                    qm_keyst_val = v.clone();
                    last_any_keyst = v.clone();
                }
            }
            "qqmusic_key" => {
                if is_usable_qq_keyst(&v) {
                    qqmusic_key_val = v.clone();
                    last_any_keyst = v.clone();
                }
            }
            "musickey" => {
                if is_usable_qq_keyst(&v) {
                    musickey_val = v.clone();
                    last_any_keyst = v.clone();
                }
            }
            "euin" | "encrypt_uin" => {
                let ev = v.trim();
                if !ev.is_empty() && ev != "0" {
                    encrypt_uin = ev.to_string();
                }
            }
            "p_skey" => {
                if is_usable_qq_keyst(&v) {
                    p_skey = v.clone();
                }
            }
            "skey" => {
                if is_usable_qq_keyst(&v) {
                    skey = v.clone();
                }
            }
            "login_type" | "tmelogintype" => {
                if let Ok(n) = v.parse::<u8>() {
                    if n == 1 || n == 2 {
                        explicit_login_type = Some(n);
                    }
                }
            }
            _ => {}
        }
        // Skip Set-Cookie attribute tokens when assembling canonical Cookie header
        if matches!(
            kl.as_str(),
            "path" | "domain" | "expires" | "max-age" | "samesite" | "secure" | "httponly"
        ) {
            continue;
        }
        // Consistent last-wins deduplication matching `auth.keyst` and other extracted fields
        if let Some(&idx) = key_index.get(&kl) {
            norm_parts[idx] = format!("{k}={v}");
        } else {
            key_index.insert(kl, norm_parts.len());
            norm_parts.push(format!("{k}={v}"));
        }
    }

    // Prefer active prefixed keys (`Q_H_L_` / `W_X_`) over stale/unprefixed keys across
    // `qm_keyst`, `qqmusic_key`, and `musickey`, falling back to last usable non-empty key.
    let keyst = if is_prefixed_qq_keyst(&qm_keyst_val) {
        qm_keyst_val
    } else if is_prefixed_qq_keyst(&qqmusic_key_val) {
        qqmusic_key_val
    } else if is_prefixed_qq_keyst(&musickey_val) {
        musickey_val
    } else {
        last_any_keyst
    };

    // Explicit token prefix ALWAYS beats stale browser cookies (`wxuin`/`wxopenid`/stale `login_type`).
    let forced_login_type = if keyst.starts_with("Q_H_L_") {
        Some(2u8)
    } else if keyst.starts_with("W_X_") {
        Some(1u8)
    } else {
        None
    };

    let is_wechat_login = match forced_login_type {
        Some(1) => true,
        Some(2) => false,
        _ => {
            explicit_login_type == Some(1)
                || (explicit_login_type.is_none()
                    && saw_wx_marker
                    && (!saw_qq_marker || !wxuin.is_empty()))
        }
    };

    // Preserve non-digit `euin` fallback when numeric UIN fields are absent instead of wiping to "".
    let final_uin = if is_wechat_login {
        [
            &wxuin,
            &musicid,
            &str_musicid,
            &qqmusic_uin,
            &uin_direct,
            &p_uin,
            &o_cookie_uin,
            &encrypt_uin,
        ]
        .into_iter()
        .find(|s| !s.is_empty())
        .cloned()
        .unwrap_or_default()
    } else {
        [
            &uin_direct,
            &qqmusic_uin,
            &musicid,
            &str_musicid,
            &p_uin,
            &o_cookie_uin,
            &wxuin,
            &encrypt_uin,
        ]
        .into_iter()
        .find(|s| !s.is_empty())
        .cloned()
        .unwrap_or_default()
    };

    let effective_skey = if !p_skey.is_empty() { p_skey } else { skey };
    let gtk_seed = if !keyst.is_empty() {
        keyst.as_str()
    } else if !effective_skey.is_empty() {
        effective_skey.as_str()
    } else {
        ""
    };
    let g_tk = if gtk_seed.is_empty() {
        5381
    } else {
        compute_qq_gtk(gtk_seed)
    };
    let login_type = forced_login_type.unwrap_or_else(|| {
        explicit_login_type.unwrap_or_else(|| {
            if is_wechat_login {
                1
            } else if !final_uin.is_empty() || !keyst.is_empty() {
                2
            } else {
                0
            }
        })
    });

    // Mirror active key into both `qm_keyst` and `qqmusic_key`, ensure canonical `uin`/`wxuin`,
    // and keep `login_type`/`tmeLoginType` consistent when overridden by token prefix.
    fn upsert_norm(
        norm_parts: &mut Vec<String>,
        key_index: &mut HashMap<String, usize>,
        canonical_key: &str,
        value: &str,
    ) {
        if value.is_empty() {
            return;
        }
        let kl = canonical_key.to_ascii_lowercase();
        let entry = format!("{canonical_key}={value}");
        if let Some(&idx) = key_index.get(&kl) {
            norm_parts[idx] = entry;
        } else {
            key_index.insert(kl, norm_parts.len());
            norm_parts.push(entry);
        }
    }
    if !keyst.is_empty() {
        upsert_norm(&mut norm_parts, &mut key_index, "qm_keyst", &keyst);
        upsert_norm(&mut norm_parts, &mut key_index, "qqmusic_key", &keyst);
    }
    if !final_uin.is_empty() && final_uin.bytes().all(|b| b.is_ascii_digit()) {
        if is_wechat_login {
            if !key_index.contains_key("wxuin") {
                upsert_norm(&mut norm_parts, &mut key_index, "wxuin", &final_uin);
            }
            if !key_index.contains_key("uin") {
                upsert_norm(&mut norm_parts, &mut key_index, "uin", &final_uin);
            }
        } else if !key_index.contains_key("uin") {
            upsert_norm(&mut norm_parts, &mut key_index, "uin", &final_uin);
        }
    }
    if forced_login_type.is_some() {
        let lt_str = login_type.to_string();
        if key_index.contains_key("tmelogintype") {
            upsert_norm(&mut norm_parts, &mut key_index, "tmeLoginType", &lt_str);
        }
        if key_index.contains_key("login_type") {
            upsert_norm(&mut norm_parts, &mut key_index, "login_type", &lt_str);
        }
    }

    QQCookieAuth {
        uin: final_uin,
        keyst,
        encrypt_uin,
        p_skey: effective_skey,
        g_tk,
        login_type,
        normalized_cookie: norm_parts.join("; "),
    }
}

/// Inspects a raw QQ Music cookie string to report whether account identity (`uin`/`euin`),
/// HttpOnly auth key (`qm_keyst`/`qqmusic_key`/`musickey`), and WeChat login mode are present.
pub fn inspect_qq_cookie(raw: &str) -> QQCookieDiag {
    let auth = parse_qq_cookie_auth(raw);
    QQCookieDiag {
        has_uin: !auth.uin.is_empty(),
        has_keyst: !auth.keyst.is_empty(),
        is_wechat: auth.login_type == 1,
    }
}

/// Normalizes any pasted QQ Music cookie string into a canonical `k=v; ...` Cookie header.
/// Returns an empty string if neither `uin` nor `qm_keyst`/`qqmusic_key` is present.
pub fn normalize_qq_cookie(raw_cookie: &str) -> String {
    let auth = parse_qq_cookie_auth(raw_cookie);
    if auth.uin.is_empty() && auth.keyst.is_empty() {
        String::new()
    } else {
        auth.normalized_cookie
    }
}

pub fn parse_qq_cookie_fields(raw_cookie: &str) -> (String, String) {
    let auth = parse_qq_cookie_auth(raw_cookie);
    (auth.uin, auth.keyst)
}

/// Normalizes any raw/multi-line QQ Music cookie into a single-line HTTP-header-safe `Cookie` value.
fn safe_qq_cookie_header(raw_cookie: Option<&str>) -> Option<String> {
    let raw = raw_cookie?.trim();
    if raw.is_empty() {
        return None;
    }
    let norm = parse_qq_cookie_auth(raw).normalized_cookie;
    if norm.is_empty() || norm.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return None;
    }
    Some(norm)
}

/// Builds a clean HTTPS 500×500 QQ Music album cover URL, sanitizing `_N` revision suffixes on
/// `pmid` values and rejecting QQ's generic disc placeholder (`000MkMni19ClKG`).
pub fn qq_album_cover(album_mid: &str) -> Option<String> {
    let raw = album_mid.trim();
    if raw.is_empty() {
        return None;
    }
    let base = raw.split('_').next().unwrap_or(raw).trim();
    if base.is_empty() || base == QQ_PLACEHOLDER_ALBUM_MID {
        None
    } else {
        Some(format!(
            "https://y.gtimg.cn/music/photo_new/T002R500x500M000{base}.jpg"
        ))
    }
}

/// Builds a stock-WIC-compatible HTTPS artist avatar URL (`.jpg`, never `.webp`).
pub fn qq_artist_avatar(singer_mid: &str, raw_pic: Option<&str>) -> Option<String> {
    if let Some(pic) = raw_pic.map(str::trim).filter(|s| !s.is_empty()) {
        let mut https = upgrade_https(pic);
        if let Some(trimmed) = https.strip_suffix(".webp") {
            https = format!("{trimmed}.jpg");
        }
        if !https.is_empty() && !https.contains(QQ_PLACEHOLDER_ALBUM_MID) {
            return Some(https);
        }
    }
    let base = singer_mid
        .trim()
        .split('_')
        .next()
        .unwrap_or("")
        .trim();
    if base.is_empty() {
        None
    } else {
        Some(format!(
            "https://y.gtimg.cn/music/photo_new/T001R500x500M000{base}.jpg"
        ))
    }
}

fn non_placeholder_qq_fallback(fallback_art: Option<&str>) -> Option<String> {
    let u = fallback_art?.trim();
    if u.is_empty() || u.contains(QQ_PLACEHOLDER_ALBUM_MID) {
        None
    } else {
        let mut https = upgrade_https(u);
        if let Some(trimmed) = https.strip_suffix(".webp") {
            https = format!("{trimmed}.jpg");
        }
        Some(https)
    }
}

fn upgrade_https(url: &str) -> String {
    let u = url.trim();
    if let Some(rest) = u.strip_prefix("http://") {
        format!("https://{rest}")
    } else if let Some(rest) = u.strip_prefix("//") {
        format!("https://{rest}")
    } else {
        u.to_string()
    }
}

fn decode_html_entities(s: &str) -> String {
    s.replace("&apos;", "'")
        .replace("&#39;", "'")
        .replace("&#x27;", "'")
        .replace("&quot;", "\"")
        .replace("&nbsp;", " ")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

/// Strips QQ Music search highlight tags (`<em>...</em>`, `<br/>`, simple HTML tags) BEFORE
/// decoding HTML entities so literal angle-bracketed titles (`&lt;你的名字。&gt;`) survive intact.
pub fn strip_html_em_tags(s: &str) -> String {
    let has_raw_lt = s.contains('<');
    let stripped = if !has_raw_lt {
        s.to_string()
    } else {
        let mut out = String::with_capacity(s.len());
        let mut in_tag = false;
        let mut tag_buf = String::new();
        for ch in s.chars() {
            if in_tag {
                if ch == '>' {
                    let trimmed_tag = tag_buf.trim();
                    let first_b = trimmed_tag.as_bytes().first().copied();
                    let looks_like_html_tag = matches!(
                        first_b,
                        Some(b) if b.is_ascii_alphabetic() || b == b'/' || b == b'!'
                    );
                    if looks_like_html_tag {
                        let tl = trimmed_tag.to_ascii_lowercase();
                        if tl.starts_with("br") {
                            out.push(' ');
                        }
                    } else {
                        out.push('<');
                        out.push_str(&tag_buf);
                        out.push('>');
                    }
                    tag_buf.clear();
                    in_tag = false;
                } else {
                    tag_buf.push(ch);
                }
            } else if ch == '<' {
                in_tag = true;
                tag_buf.clear();
            } else {
                out.push(ch);
            }
        }
        if in_tag {
            out.push('<');
            out.push_str(&tag_buf);
        }
        out
    };
    let decoded = decode_html_entities(&stripped);
    if has_raw_lt {
        decoded.split_whitespace().collect::<Vec<_>>().join(" ")
    } else {
        decoded.trim().to_string()
    }
}

fn format_compact_count(count: u64) -> String {
    if count >= 100_000_000 {
        format!("{:.1}亿", count as f64 / 100_000_000.0)
    } else if count >= 10_000 {
        format!("{:.1}万", count as f64 / 10_000.0)
    } else {
        count.to_string()
    }
}

fn json_u64(v: &Value) -> Option<u64> {
    v.as_u64()
        .or_else(|| v.as_i64().filter(|&n| n >= 0).map(|n| n as u64))
        .or_else(|| v.as_str().and_then(|s| s.trim().parse::<u64>().ok()))
}

fn json_string_id(v: &Value) -> Option<String> {
    v.as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "0")
        .map(str::to_string)
        .or_else(|| v.as_u64().filter(|&n| n > 0).map(|n| n.to_string()))
        .or_else(|| v.as_i64().filter(|&n| n > 0).map(|n| n.to_string()))
}


mod account_and_writes;
mod detail_and_pagination;
mod home_and_search;
mod stream_lyrics_qr;
#[cfg(test)]
mod tests;

pub use account_and_writes::*;
pub use detail_and_pagination::*;
pub use home_and_search::*;
pub use stream_lyrics_qr::*;
