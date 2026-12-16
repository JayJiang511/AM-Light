//! Multi-platform song comments (NetEase Cloud Music / QQ Music / Kugou / Bilibili).
//!
//! Resolves the currently playing track on each platform (direct id when the track already comes
//! from that platform, otherwise a scored `title + artist` search), then fetches one page of hot or
//! latest comments. Parsers are pure functions over `serde_json::Value` so every response shape is
//! unit-tested offline; all network traffic goes through `crate::http_client`.

use crate::backends::PlaybackBackend;
use serde_json::{json, Value};
use std::time::Duration;

pub const COMMENTS_PAGE_SIZE: u32 = 20;
const MATCH_MIN_SCORE: f32 = 0.54;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const KG_COMMENT_CODE: &str = "fc4be23b4e972707f36b8a828a93ba8a";
const QQ_REFERER: &str = "https://y.qq.com/";
const NE_REFERER: &str = "https://music.163.com/";
const BILI_REFERER: &str = "https://www.bilibili.com";

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum CommentPlatform {
    Ncm,
    Qm,
    Kg,
    Bili,
    Plugin { id: String, label: String },
}

impl CommentPlatform {
    pub const ALL: [CommentPlatform; 4] = [Self::Ncm, Self::Qm, Self::Kg, Self::Bili];

    pub fn short_label(&self) -> &str {
        match self {
            Self::Ncm => "NCM",
            Self::Qm => "QM",
            Self::Kg => "KG",
            Self::Bili => "BILI",
            Self::Plugin { id, label } => {
                let t = label.trim();
                if t.is_empty() { id.as_str() } else { t }
            }
        }
    }

    pub fn display_name(&self) -> &str {
        match self {
            Self::Ncm => "网易云音乐",
            Self::Qm => "QQ 音乐",
            Self::Kg => "酷狗音乐",
            Self::Bili => "哔哩哔哩",
            Self::Plugin { id, label } => {
                let t = label.trim();
                if t.is_empty() { id.as_str() } else { t }
            }
        }
    }
}

/// Returns the built-in comment platforms followed by every currently enabled `CommentSource` plugin.
pub fn available_platforms() -> Vec<CommentPlatform> {
    let mut out = Vec::with_capacity(CommentPlatform::ALL.len());
    out.extend(CommentPlatform::ALL);
    for (id, label) in crate::plugins::bridge::comment_sources_snapshot() {
        out.push(CommentPlatform::Plugin { id, label });
    }
    out
}

/// Picks the comment source matching the active playback backend (NetEase, QQ Music, and Bilibili
/// map to their own comment sections; everything else starts on NetEase).
pub fn default_platform_for_backend(backend: PlaybackBackend) -> CommentPlatform {
    match backend {
        PlaybackBackend::QQMusic => CommentPlatform::Qm,
        PlaybackBackend::KuGou => CommentPlatform::Kg,
        PlaybackBackend::Bilibili => CommentPlatform::Bili,
        _ => CommentPlatform::Ncm,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CommentSortTab {
    Hot,
    Latest,
}

impl CommentSortTab {
    pub fn label(self) -> &'static str {
        match self {
            Self::Hot => "热门评论",
            Self::Latest => "最新评论",
        }
    }

    pub fn other(self) -> Self {
        match self {
            Self::Hot => Self::Latest,
            Self::Latest => Self::Hot,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SongCommentItem {
    pub id: String,
    pub user_name: String,
    pub avatar_url: String,
    pub content: String,
    /// `YYYY/MM/DD` (China Standard Time).
    pub time_text: String,
    /// Display-ready location such as `来自浙江`, empty when the platform does not expose one.
    pub ip_location: String,
    pub liked_count: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CommentsPageResult {
    pub platform: CommentPlatform,
    pub tab: CommentSortTab,
    pub resolved_song_id: String,
    pub hot_total: Option<u64>,
    pub latest_total: Option<u64>,
    pub page: u32,
    pub page_size: u32,
    pub total_pages: u32,
    pub items: Vec<SongCommentItem>,
    pub error: Option<String>,
}

impl CommentsPageResult {
    pub fn tab_total(&self, tab: CommentSortTab) -> Option<u64> {
        match tab {
            CommentSortTab::Hot => self.hot_total,
            CommentSortTab::Latest => self.latest_total,
        }
    }
}

/// Number of pages for `total` items (always at least one page so `第 1 / 1 页` renders for empty lists).
pub fn total_pages(total: u64, page_size: u32) -> u32 {
    let ps = u64::from(page_size.max(1));
    total.div_ceil(ps).clamp(1, u64::from(u32::MAX)) as u32
}

/// Identity of the track whose comments are shown, carrying any platform-native ids already known.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CommentTrackQuery {
    pub title: String,
    pub artist: String,
    pub duration_sec: f64,
    pub ncm_song_id: Option<u64>,
    pub qm_song_id: Option<u64>,
    pub qm_song_mid: Option<String>,
    pub kg_hash: Option<String>,
    pub bili_bvid: Option<String>,
    pub bili_aid: Option<u64>,
}

impl CommentTrackQuery {
    /// Builds the query from the now-playing metadata. `track_id` is the backend track id
    /// (`ne:123`, `qq:<mid>`, `bili:BV...:cid`, or a bare catalog id) and only trusted for the matching backend.
    pub fn from_now_playing(
        title: &str,
        artist: &str,
        duration_sec: f64,
        track_id: Option<&str>,
        backend: PlaybackBackend,
    ) -> Self {
        let mut q = Self {
            title: title.trim().to_string(),
            artist: artist.trim().to_string(),
            duration_sec: if duration_sec.is_finite() { duration_sec.max(0.0) } else { 0.0 },
            ..Self::default()
        };
        let raw = track_id.map(str::trim).unwrap_or("");
        match backend {
            PlaybackBackend::NetEase => {
                let id = raw.strip_prefix("ne:").unwrap_or(raw);
                q.ncm_song_id = id.parse::<u64>().ok().filter(|v| *v > 0);
            }
            PlaybackBackend::QQMusic => {
                let id = raw.strip_prefix("qq:").unwrap_or(raw);
                if let Ok(num) = id.parse::<u64>() {
                    q.qm_song_id = Some(num).filter(|v| *v > 0);
                } else if !id.is_empty() {
                    q.qm_song_mid = Some(id.to_string());
                }
            }
            PlaybackBackend::KuGou => {
                q.kg_hash = crate::kugou_api::parse_kugou_track_id(raw);
            }
            PlaybackBackend::Bilibili => {
                if let Ok((vid, _cid)) = crate::bilibili_api::parse_bili_track_id_bvid_cid(raw) {
                    if vid.starts_with("BV") {
                        q.bili_aid = crate::bilibili_api::bv2av(&vid);
                        q.bili_bvid = Some(vid);
                    } else if let Some(av_rest) = vid.strip_prefix("av").or_else(|| vid.strip_prefix("AV")) {
                        q.bili_aid = av_rest.parse::<u64>().ok().filter(|&v| v > 0);
                    }
                }
            }
            _ => {}
        }
        q
    }

    /// Stable per-track cache key (case-insensitive title + artist).
    pub fn track_key(&self) -> String {
        format!(
            "{}\u{1f}{}",
            self.title.to_lowercase(),
            self.artist.to_lowercase()
        )
    }

    /// `title + primary artist` search keyword.
    pub fn search_keyword(&self) -> String {
        let primary = self
            .artist
            .split(['/', ',', '&', '、', '，'])
            .next()
            .unwrap_or("")
            .trim();
        if primary.is_empty() {
            self.title.clone()
        } else {
            format!("{} {}", self.title, primary)
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct CommentSongCandidate {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub duration_sec: f64,
}

/// Highest-scoring candidate at or above the solid-match threshold.
pub fn pick_best_candidate<'a>(
    query: &CommentTrackQuery,
    candidates: &'a [CommentSongCandidate],
) -> Option<&'a CommentSongCandidate> {
    let mut best: Option<(f32, &CommentSongCandidate)> = None;
    for c in candidates {
        let score = crate::backends::match_track_score(
            &query.title,
            &query.artist,
            query.duration_sec,
            &c.title,
            &c.artist,
            c.duration_sec,
        );
        if score >= MATCH_MIN_SCORE && best.is_none_or(|(b, _)| score > b) {
            best = Some((score, c));
        }
    }
    best.map(|(_, c)| c)
}

// ============================================================================
// Formatting helpers
// ============================================================================

const CST_OFFSET_SECS: i64 = 8 * 3600;

/// Formats a unix timestamp (seconds) as `YYYY/MM/DD` in China Standard Time.
pub fn format_comment_date(unix_secs: i64) -> String {
    let days = (unix_secs + CST_OFFSET_SECS).div_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}/{month:02}/{day:02}")
}

fn format_location(raw: &str) -> String {
    let t = raw.trim();
    if t.is_empty() {
        String::new()
    } else if let Some(rest) = t
        .strip_prefix("IP属地：")
        .or_else(|| t.strip_prefix("IP属地:"))
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        format!("来自{rest}")
    } else if t.starts_with("来自") {
        t.to_string()
    } else {
        format!("来自{t}")
    }
}

/// Drops QQ Music inline emoticon markup (`[em]e400846[/em]`) and trims surrounding whitespace.
fn clean_comment_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(start) = rest.find("[em]") {
        out.push_str(&rest[..start]);
        match rest[start..].find("[/em]") {
            Some(end) => rest = &rest[start + end + "[/em]".len()..],
            None => {
                rest = "";
                break;
            }
        }
    }
    out.push_str(rest);
    out.trim().to_string()
}

fn str_field(v: &Value, key: &str) -> String {
    match v.get(key) {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

fn u64_field(v: Option<&Value>) -> Option<u64> {
    match v? {
        Value::Number(n) => n.as_u64().or_else(|| n.as_f64().map(|f| f.max(0.0) as u64)),
        Value::String(s) => s.trim().parse::<u64>().ok(),
        _ => None,
    }
}

// ============================================================================
// Comment parsers
// ============================================================================

/// Parses NetEase `/api/v1/resource/comments` (latest, `comments`) or `/hotcomments` (hot,
/// `hotComments`) responses into `(items, total)`.
pub fn parse_ncm_comments(json: &Value, tab: CommentSortTab) -> Result<(Vec<SongCommentItem>, u64), String> {
    if let Some(code) = json.get("code").and_then(Value::as_i64) {
        if code != 200 {
            return Err(format!("网易云评论接口返回错误码 {code}"));
        }
    }
    let key = match tab {
        CommentSortTab::Hot => "hotComments",
        CommentSortTab::Latest => "comments",
    };
    let items = json
        .get(key)
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(parse_ncm_comment).collect())
        .unwrap_or_default();
    let total = u64_field(json.get("total")).unwrap_or(0);
    Ok((items, total))
}

fn parse_ncm_comment(v: &Value) -> Option<SongCommentItem> {
    let content = clean_comment_text(v.get("content").and_then(Value::as_str)?);
    if content.is_empty() {
        return None;
    }
    let user = v.get("user");
    let time_ms = v.get("time").and_then(Value::as_i64).unwrap_or(0);
    Some(SongCommentItem {
        id: str_field(v, "commentId"),
        user_name: user.map(|u| str_field(u, "nickname")).unwrap_or_default(),
        avatar_url: user.map(|u| str_field(u, "avatarUrl")).unwrap_or_default(),
        content,
        time_text: if time_ms > 0 {
            format_comment_date(time_ms / 1000)
        } else {
            String::new()
        },
        ip_location: v
            .pointer("/ipLocation/location")
            .and_then(Value::as_str)
            .map(format_location)
            .unwrap_or_default(),
        liked_count: u64_field(v.get("likedCount")).unwrap_or(0),
    })
}

/// Parses QQ Music `fcg_global_comment_h5.fcg` (`cmd=8` latest / `cmd=6` hot) responses.
pub fn parse_qm_comments(json: &Value) -> Result<(Vec<SongCommentItem>, u64), String> {
    let code = json.get("code").and_then(Value::as_i64).unwrap_or(0);
    if code != 0 {
        return Err(format!("QQ 音乐评论接口返回错误码 {code}"));
    }
    let block = json.get("comment");
    let items = block
        .and_then(|b| b.get("commentlist"))
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(parse_qm_comment).collect())
        .unwrap_or_default();
    let total = u64_field(block.and_then(|b| b.get("commenttotal"))).unwrap_or(0);
    Ok((items, total))
}

fn parse_qm_comment(v: &Value) -> Option<SongCommentItem> {
    let raw = v
        .get("rootcommentcontent")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .or_else(|| v.get("middlecommentcontent").and_then(Value::as_str))?;
    let content = clean_comment_text(&raw.replace("\\n", "\n"));
    if content.is_empty() {
        return None;
    }
    let time = v.get("time").and_then(Value::as_i64).unwrap_or(0);
    Some(SongCommentItem {
        id: str_field(v, "commentid"),
        user_name: str_field(v, "nick"),
        avatar_url: str_field(v, "avatarurl"),
        content,
        time_text: if time > 0 { format_comment_date(time) } else { String::new() },
        ip_location: format_location(&str_field(v, "ip_location")),
        liked_count: u64_field(v.get("praisenum")).unwrap_or(0),
    })
}

/// Parses Kugou `commentsv2/getCommentWithLike` (latest) or `/r/v1/rank/topliked` (hot) responses.
pub fn parse_kg_comments(json: &Value) -> Result<(Vec<SongCommentItem>, u64), String> {
    let err = json.get("err_code").and_then(Value::as_i64).unwrap_or(0);
    if err != 0 {
        let msg = json.get("msg").and_then(Value::as_str).unwrap_or("");
        return Err(format!("酷狗评论接口返回错误 {err} {msg}").trim().to_string());
    }
    let items = json
        .get("list")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(parse_kg_comment).collect())
        .unwrap_or_default();
    let total = u64_field(json.get("count")).unwrap_or(0);
    Ok((items, total))
}

fn parse_kg_comment(v: &Value) -> Option<SongCommentItem> {
    let content = clean_comment_text(v.get("content").and_then(Value::as_str)?);
    if content.is_empty() {
        return None;
    }
    let time_text = match v.get("addtimestamp").and_then(Value::as_i64) {
        Some(ts) if ts > 0 => format_comment_date(ts),
        _ => {
            let add = str_field(v, "addtime");
            add.split(' ').next().unwrap_or("").replace('-', "/")
        }
    };
    Some(SongCommentItem {
        id: str_field(v, "id"),
        user_name: str_field(v, "user_name"),
        avatar_url: str_field(v, "user_pic"),
        content,
        time_text,
        ip_location: format_location(&str_field(v, "location")),
        liked_count: u64_field(v.pointer("/like/count"))
            .or_else(|| u64_field(v.pointer("/like/likenum")))
            .unwrap_or(0),
    })
}

/// Parses Bilibili `/x/v2/reply/wbi/main` or `/x/v2/reply` responses into `(items, total)`.
pub fn parse_bili_comments_page(json: &Value) -> Result<(Vec<SongCommentItem>, u64), String> {
    let code = json.get("code").and_then(Value::as_i64).unwrap_or(-1);
    if code != 0 {
        let msg = json
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("未知错误");
        return Err(format!("B 站评论接口返回错误 ({code}) {msg}").trim().to_string());
    }
    let data = json.get("data");
    let mut items = Vec::new();
    let mut seen_ids = std::collections::HashSet::new();

    if let Some(top_arr) = data.and_then(|d| d.get("top_replies")).and_then(Value::as_array) {
        for node in top_arr {
            if let Some(item) = parse_bili_comment(node) {
                if item.id.is_empty() || seen_ids.insert(item.id.clone()) {
                    items.push(item);
                }
            }
        }
    }
    if let Some(upper_top) = data.and_then(|d| d.pointer("/top/upper")).filter(|v| v.is_object()) {
        if let Some(item) = parse_bili_comment(upper_top) {
            if item.id.is_empty() || seen_ids.insert(item.id.clone()) {
                items.push(item);
            }
        }
    }
    if let Some(arr) = data.and_then(|d| d.get("replies")).and_then(Value::as_array) {
        for node in arr {
            if let Some(item) = parse_bili_comment(node) {
                if item.id.is_empty() || seen_ids.insert(item.id.clone()) {
                    items.push(item);
                }
            }
        }
    }
    let total = u64_field(data.and_then(|d| d.pointer("/cursor/all_count")))
        .or_else(|| u64_field(data.and_then(|d| d.pointer("/page/count"))))
        .or_else(|| u64_field(data.and_then(|d| d.pointer("/page/acount"))))
        .unwrap_or(items.len() as u64);
    Ok((items, total))
}

fn parse_bili_comment(v: &Value) -> Option<SongCommentItem> {
    let raw_msg = v
        .pointer("/content/message")
        .and_then(Value::as_str)?;
    let content = clean_comment_text(raw_msg);
    if content.is_empty() {
        return None;
    }
    let id = {
        let s = str_field(v, "rpid_str");
        if s.is_empty() {
            str_field(v, "rpid")
        } else {
            s
        }
    };
    let member = v.get("member");
    let user_name = member.map(|m| str_field(m, "uname")).unwrap_or_default();
    let avatar_url = member
        .and_then(|m| m.get("avatar").and_then(Value::as_str))
        .and_then(|u| crate::bilibili_api::normalize_bili_cover_url(Some(u)))
        .unwrap_or_default();
    let ctime = v.get("ctime").and_then(Value::as_i64).unwrap_or(0);
    let ip_location = v
        .pointer("/reply_control/location")
        .and_then(Value::as_str)
        .map(format_location)
        .unwrap_or_default();
    Some(SongCommentItem {
        id,
        user_name,
        avatar_url,
        content,
        time_text: if ctime > 0 {
            format_comment_date(ctime)
        } else {
            String::new()
        },
        ip_location,
        liked_count: u64_field(v.get("like")).unwrap_or(0),
    })
}

// ============================================================================
// Search parsers (track matching)
// ============================================================================

/// Parses QQ Music `DoSearchForQQMusicDesktop` results keeping the numeric `id` the comment API needs.
pub fn parse_qm_search_candidates(json: &Value) -> Vec<CommentSongCandidate> {
    let Some(arr) = json
        .pointer("/search/data/body/song/list")
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|s| {
            let id = u64_field(s.get("id")).filter(|v| *v > 0)?;
            let title = str_field(s, "name");
            if title.is_empty() {
                return None;
            }
            let artist = s
                .get("singer")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .map(|x| str_field(x, "name"))
                        .filter(|n| !n.is_empty())
                        .collect::<Vec<_>>()
                        .join(" / ")
                })
                .unwrap_or_default();
            Some(CommentSongCandidate {
                id: id.to_string(),
                title,
                artist,
                duration_sec: s.get("interval").and_then(Value::as_f64).unwrap_or(0.0),
            })
        })
        .collect()
}

/// Parses Kugou `mobilecdn.kugou.com/api/v3/search/song` results (`hash` is the comment `extdata`).
pub fn parse_kg_search_candidates(json: &Value) -> Vec<CommentSongCandidate> {
    let Some(arr) = json.pointer("/data/info").and_then(Value::as_array) else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|s| {
            let hash = str_field(s, "hash");
            let title = str_field(s, "songname");
            if hash.is_empty() || title.is_empty() {
                return None;
            }
            Some(CommentSongCandidate {
                id: hash.to_ascii_lowercase(),
                title,
                artist: str_field(s, "singername"),
                duration_sec: s.get("duration").and_then(Value::as_f64).unwrap_or(0.0),
            })
        })
        .collect()
}

// ============================================================================
// Endpoint builders
// ============================================================================

pub fn ncm_comments_url(song_id: &str, tab: CommentSortTab, page: u32, page_size: u32) -> String {
    let offset = page.saturating_sub(1) * page_size;
    let kind = match tab {
        CommentSortTab::Hot => "hotcomments",
        CommentSortTab::Latest => "comments",
    };
    format!(
        "https://music.163.com/api/v1/resource/{kind}/R_SO_4_{song_id}?limit={page_size}&offset={offset}"
    )
}

pub fn qm_comments_url(song_id: &str, tab: CommentSortTab, page: u32, page_size: u32) -> String {
    let cmd = match tab {
        CommentSortTab::Hot => 6,
        CommentSortTab::Latest => 8,
    };
    format!(
        "https://c.y.qq.com/base/fcgi-bin/fcg_global_comment_h5.fcg?biztype=1&topid={song_id}&cmd={cmd}&pagenum={}&pagesize={page_size}&format=json&reqtype=2&needmusiccrit=0&domain=qq.com",
        page.saturating_sub(1)
    )
}

pub fn kg_comments_url(hash: &str, tab: CommentSortTab, page: u32, page_size: u32) -> String {
    let page = page.max(1);
    match tab {
        CommentSortTab::Hot => format!(
            "http://m.comment.service.kugou.com/r/v1/rank/topliked?code={KG_COMMENT_CODE}&extdata={hash}&p={page}&pagesize={page_size}&ver=10&clientver=10547"
        ),
        CommentSortTab::Latest => format!(
            "http://m.comment.service.kugou.com/index.php?r=commentsv2/getCommentWithLike&code={KG_COMMENT_CODE}&extdata={hash}&p={page}&pagesize={page_size}&clientver=10547"
        ),
    }
}

pub fn bili_comments_legacy_url(oid: &str, tab: CommentSortTab, page: u32, page_size: u32) -> String {
    let sort = match tab {
        CommentSortTab::Hot => 2,
        CommentSortTab::Latest => 0,
    };
    let page = page.max(1);
    let ps = page_size.clamp(1, 49);
    format!(
        "https://api.bilibili.com/x/v2/reply?type=1&oid={oid}&sort={sort}&pn={page}&ps={ps}&nohot=1"
    )
}

fn comments_url(platform: &CommentPlatform, id: &str, tab: CommentSortTab, page: u32, ps: u32) -> String {
    match platform {
        CommentPlatform::Ncm => ncm_comments_url(id, tab, page, ps),
        CommentPlatform::Qm => qm_comments_url(id, tab, page, ps),
        CommentPlatform::Kg => kg_comments_url(id, tab, page, ps),
        CommentPlatform::Bili => bili_comments_legacy_url(id, tab, page, ps),
        CommentPlatform::Plugin { .. } => String::new(),
    }
}

fn referer_for(platform: &CommentPlatform) -> Option<&'static str> {
    match platform {
        CommentPlatform::Ncm => Some(NE_REFERER),
        CommentPlatform::Qm => Some(QQ_REFERER),
        CommentPlatform::Kg => None,
        CommentPlatform::Bili => Some(BILI_REFERER),
        CommentPlatform::Plugin { .. } => None,
    }
}

fn parse_page(
    platform: &CommentPlatform,
    json: &Value,
    tab: CommentSortTab,
) -> Result<(Vec<SongCommentItem>, u64), String> {
    match platform {
        CommentPlatform::Ncm => parse_ncm_comments(json, tab),
        CommentPlatform::Qm => parse_qm_comments(json),
        CommentPlatform::Kg => parse_kg_comments(json),
        CommentPlatform::Bili => parse_bili_comments_page(json),
        CommentPlatform::Plugin { .. } => Err("插件评论平台由插件桥接直接处理".to_string()),
    }
}

// ============================================================================
// Network
// ============================================================================

async fn get_json(url: &str, referer: Option<&str>) -> Result<Value, String> {
    let mut req = crate::http_client::browser_api()
        .get(url)
        .timeout(REQUEST_TIMEOUT);
    if let Some(r) = referer {
        req = req.header("Referer", r);
    }
    let resp = req.send().await.map_err(|e| format!("网络请求失败: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("接口 HTTP {}", resp.status().as_u16()));
    }
    let text = resp.text().await.map_err(|e| format!("读取响应失败: {e}"))?;
    serde_json::from_str::<Value>(text.trim()).map_err(|e| format!("响应解析失败: {e}"))
}

async fn qq_musicu(body: Value) -> Result<Value, String> {
    let resp = crate::http_client::browser_api()
        .post("https://u.y.qq.com/cgi-bin/musicu.fcg")
        .timeout(REQUEST_TIMEOUT)
        .header("Referer", QQ_REFERER)
        .json(&body)
        .send()
        .await
        .map_err(|e| format!("网络请求失败: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("接口 HTTP {}", resp.status().as_u16()));
    }
    resp.json::<Value>()
        .await
        .map_err(|e| format!("响应解析失败: {e}"))
}

const NO_MATCH_ERR: &str = "未在该平台找到匹配的歌曲";

async fn resolve_song_id(
    platform: &CommentPlatform,
    query: &CommentTrackQuery,
    ncm_cookie: Option<&str>,
    bili_cookie: Option<&str>,
) -> Result<String, String> {
    let keyword = query.search_keyword();
    match platform {
        CommentPlatform::Ncm => {
            if let Some(id) = query.ncm_song_id {
                return Ok(id.to_string());
            }
            let cands: Vec<CommentSongCandidate> =
                crate::netease_api::search_song_candidates_for_match(&keyword, 10, ncm_cookie)
                    .await?
                    .into_iter()
                    .map(|c| CommentSongCandidate {
                        id: c.id.to_string(),
                        title: c.name,
                        artist: c.artists,
                        duration_sec: c.duration_sec,
                    })
                    .collect();
            pick_best_candidate(query, &cands)
                .map(|c| c.id.clone())
                .ok_or_else(|| NO_MATCH_ERR.to_string())
        }
        CommentPlatform::Qm => {
            if let Some(id) = query.qm_song_id {
                return Ok(id.to_string());
            }
            if let Some(mid) = query.qm_song_mid.as_deref() {
                let body = json!({
                    "comm": {"ct": 24, "cv": 0},
                    "songinfo": {
                        "module": "music.pf_song_detail_svr",
                        "method": "get_song_detail_yqq",
                        "param": {"song_type": 0, "song_mid": mid}
                    }
                });
                if let Ok(j) = qq_musicu(body).await {
                    if let Some(id) = u64_field(j.pointer("/songinfo/data/track_info/id")).filter(|v| *v > 0) {
                        return Ok(id.to_string());
                    }
                }
            }
            let body = json!({
                "comm": {"ct": 19, "cv": 1859},
                "search": {
                    "module": "music.search.SearchCgiService",
                    "method": "DoSearchForQQMusicDesktop",
                    "param": {"query": keyword, "page_num": 1, "num_per_page": 10, "search_type": 0}
                }
            });
            let cands = parse_qm_search_candidates(&qq_musicu(body).await?);
            pick_best_candidate(query, &cands)
                .map(|c| c.id.clone())
                .ok_or_else(|| NO_MATCH_ERR.to_string())
        }
        CommentPlatform::Kg => {
            if let Some(hash) = query.kg_hash.as_deref().filter(|s| !s.trim().is_empty()) {
                return Ok(hash.trim().to_string());
            }
            let enc: String = url::form_urlencoded::byte_serialize(keyword.as_bytes()).collect();
            let url = format!(
                "http://mobilecdn.kugou.com/api/v3/search/song?format=json&keyword={enc}&page=1&pagesize=10&showtype=1"
            );
            let cands = parse_kg_search_candidates(&get_json(&url, None).await?);
            pick_best_candidate(query, &cands)
                .map(|c| c.id.clone())
                .ok_or_else(|| NO_MATCH_ERR.to_string())
        }
        CommentPlatform::Bili => {
            if let Some(aid) = query.bili_aid.filter(|&a| a > 0) {
                return Ok(aid.to_string());
            }
            if let Some(bvid) = query.bili_bvid.as_deref() {
                if let Some(aid) = crate::bilibili_api::bv2av(bvid).filter(|&a| a > 0) {
                    return Ok(aid.to_string());
                }
            }
            let sr = crate::bilibili_api::search_page(&keyword, 1, 10, bili_cookie).await?;
            let cands: Vec<CommentSongCandidate> = sr
                .songs
                .iter()
                .filter_map(|t| {
                    let bv = t.catalog_id.as_deref().unwrap_or(&t.id);
                    let (vid, _) = crate::bilibili_api::parse_bili_track_id_bvid_cid(bv).ok()?;
                    let aid = crate::bilibili_api::bv2av(&vid)?;
                    Some(CommentSongCandidate {
                        id: aid.to_string(),
                        title: t.name.clone(),
                        artist: t.artist_name.clone(),
                        duration_sec: t.duration_sec,
                    })
                })
                .collect();
            pick_best_candidate(query, &cands)
                .or_else(|| cands.first())
                .map(|c| c.id.clone())
                .ok_or_else(|| NO_MATCH_ERR.to_string())
        }
        CommentPlatform::Plugin { .. } => Ok(String::new()),
    }
}

async fn fetch_bili_tab_page(
    oid: &str,
    tab: CommentSortTab,
    page: u32,
    page_size: u32,
    bili_cookie: Option<&str>,
) -> Result<(Vec<SongCommentItem>, u64), String> {
    if page <= 1 {
        let mode = match tab {
            CommentSortTab::Hot => "3",
            CommentSortTab::Latest => "2",
        };
        let params = [
            ("oid", oid.to_string()),
            ("type", "1".to_string()),
            ("mode", mode.to_string()),
            ("plat", "1".to_string()),
            ("seek_rpid", String::new()),
            ("web_location", "1315875".to_string()),
            ("pagination_str", r#"{"offset":""}"#.to_string()),
        ];
        if let Ok(json) = crate::bilibili_api::get_wbi_json_public(
            "https://api.bilibili.com/x/v2/reply/wbi/main",
            &params,
            bili_cookie,
        )
        .await
        {
            if let Ok(parsed) = parse_bili_comments_page(&json) {
                return Ok(parsed);
            }
        }
    }
    let url = bili_comments_legacy_url(oid, tab, page, page_size);
    let json = crate::bilibili_api::get_json_public(&url, bili_cookie).await?;
    parse_bili_comments_page(&json)
}

async fn fetch_tab_page(
    platform: &CommentPlatform,
    song_id: &str,
    tab: CommentSortTab,
    page: u32,
    page_size: u32,
    bili_cookie: Option<&str>,
) -> Result<(Vec<SongCommentItem>, u64), String> {
    if matches!(platform, CommentPlatform::Bili) {
        return fetch_bili_tab_page(song_id, tab, page, page_size, bili_cookie).await;
    }
    let url = comments_url(platform, song_id, tab, page, page_size);
    let json = get_json(&url, referer_for(platform)).await?;
    parse_page(platform, &json, tab)
}

/// One comment page request. `resolved_song_id` skips track matching when already known, and
/// `want_other_total` additionally fetches the other tab's total for the tab header counts.
#[derive(Clone, Debug, PartialEq)]
pub struct CommentsFetchRequest {
    pub query: CommentTrackQuery,
    pub platform: CommentPlatform,
    pub tab: CommentSortTab,
    pub page: u32,
    pub resolved_song_id: Option<String>,
    pub want_other_total: bool,
    pub ncm_cookie: Option<String>,
    pub bili_cookie: Option<String>,
}

pub async fn fetch_comments_page(req: CommentsFetchRequest) -> CommentsPageResult {
    let page = req.page.max(1);
    if let CommentPlatform::Plugin { ref id, ref label } = req.platform {
        let pq = crate::plugins::js_host::PluginCommentQuery {
            title: req.query.title.clone(),
            artist: req.query.artist.clone(),
            album: String::new(),
            track_id: req.resolved_song_id.clone().unwrap_or_default(),
            sort: match req.tab {
                CommentSortTab::Hot => "hot".to_string(),
                CommentSortTab::Latest => "latest".to_string(),
            },
            page,
            page_size: COMMENTS_PAGE_SIZE,
        };
        return crate::plugins::bridge::fetch_plugin_comments(id, label, req.tab, &pq).await;
    }
    let mut out = CommentsPageResult {
        platform: req.platform.clone(),
        tab: req.tab,
        resolved_song_id: req.resolved_song_id.clone().unwrap_or_default(),
        hot_total: None,
        latest_total: None,
        page,
        page_size: COMMENTS_PAGE_SIZE,
        total_pages: 1,
        items: Vec::new(),
        error: None,
    };
    let song_id = match req.resolved_song_id.clone() {
        Some(id) if !id.is_empty() => id,
        _ => match resolve_song_id(
            &req.platform,
            &req.query,
            req.ncm_cookie.as_deref(),
            req.bili_cookie.as_deref(),
        )
        .await
        {
            Ok(id) => id,
            Err(e) => {
                out.error = Some(e);
                return out;
            }
        },
    };
    out.resolved_song_id = song_id.clone();

    let bili_ck = req.bili_cookie.as_deref();
    let main = fetch_tab_page(&req.platform, &song_id, req.tab, page, COMMENTS_PAGE_SIZE, bili_ck);
    let other_tab = req.tab.other();
    let other = async {
        if req.want_other_total {
            fetch_tab_page(&req.platform, &song_id, other_tab, 1, 1, bili_ck)
                .await
                .ok()
                .map(|(_, total)| total)
        } else {
            None
        }
    };
    let (main_res, other_total) = tokio::join!(main, other);
    match main_res {
        Ok((items, total)) => {
            out.items = items;
            out.total_pages = total_pages(total, COMMENTS_PAGE_SIZE);
            match req.tab {
                CommentSortTab::Hot => {
                    out.hot_total = Some(total);
                    out.latest_total = other_total;
                }
                CommentSortTab::Latest => {
                    out.latest_total = Some(total);
                    out.hot_total = other_total;
                }
            }
        }
        Err(e) => out.error = Some(e),
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ncm_hot_and_latest_comments_parse_with_location_and_likes() {
        let j = json!({
            "code": 200,
            "total": 145681,
            "hotComments": [{
                "commentId": 7545546978u64,
                "content": "  热评内容  ",
                "time": 1739518819184i64,
                "likedCount": 125937,
                "user": {"nickname": "14why4i", "avatarUrl": "http://p2.music.126.net/a.jpg"},
                "ipLocation": {"location": "内蒙古"}
            }],
            "comments": [
                {"commentId": 1, "content": "最新", "time": 1682006400000i64, "likedCount": 0,
                 "user": {"nickname": "u"}, "ipLocation": {"location": ""}},
                {"commentId": 2, "content": null, "user": {"nickname": "deleted"}}
            ]
        });
        let (hot, total) = parse_ncm_comments(&j, CommentSortTab::Hot).unwrap();
        assert_eq!(total, 145681);
        assert_eq!(hot.len(), 1);
        assert_eq!(hot[0].id, "7545546978");
        assert_eq!(hot[0].user_name, "14why4i");
        assert_eq!(hot[0].content, "热评内容");
        assert_eq!(hot[0].time_text, "2025/02/14");
        assert_eq!(hot[0].ip_location, "来自内蒙古");
        assert_eq!(hot[0].liked_count, 125937);

        let (latest, _) = parse_ncm_comments(&j, CommentSortTab::Latest).unwrap();
        assert_eq!(latest.len(), 1, "null content entries are skipped");
        assert_eq!(latest[0].ip_location, "");
        assert_eq!(latest[0].time_text, "2023/04/21");

        assert!(parse_ncm_comments(&json!({"code": 400}), CommentSortTab::Hot).is_err());
    }

    #[test]
    fn qm_comments_parse_strips_emoticons_and_newline_escapes() {
        let j = json!({
            "code": 0,
            "comment": {
                "commentlist": [{
                    "commentid": "1!abc",
                    "nick": "林俊杰",
                    "avatarurl": "https://pic6.y.qq.com/a/140",
                    "rootcommentcontent": "能够穿越时间与空间的\\n唯有 爱[em]e400846[/em]",
                    "praisenum": 75480,
                    "time": 1681401660
                }, {
                    "commentid": "2", "nick": "x", "rootcommentcontent": "   ", "time": 0
                }],
                "commenttotal": 3470
            }
        });
        let (items, total) = parse_qm_comments(&j).unwrap();
        assert_eq!(total, 3470);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].content, "能够穿越时间与空间的\n唯有 爱");
        assert_eq!(items[0].liked_count, 75480);
        assert_eq!(items[0].time_text, "2023/04/14");
        assert_eq!(items[0].ip_location, "");
        assert!(parse_qm_comments(&json!({"code": 1000})).is_err());
    }

    #[test]
    fn kg_comments_parse_count_like_and_location() {
        let j = json!({
            "err_code": 0,
            "count": 8900,
            "list": [{
                "id": "1649341554",
                "user_name": "善于充数",
                "user_pic": "http://imge.kugou.com/a.jpg",
                "content": "这首歌应该大火的",
                "addtime": "2023-12-12 01:41:30",
                "addtimestamp": 1702316490,
                "location": "安徽",
                "like": {"count": 42425, "likenum": 42425}
            }, {
                "id": "2", "user_name": "n", "content": "留", "addtime": "2026-12-13 11:41:26",
                "location": "", "like": {"likenum": 3}
            }]
        });
        let (items, total) = parse_kg_comments(&j).unwrap();
        assert_eq!(total, 8900);
        assert_eq!(items[0].time_text, "2023/12/12");
        assert_eq!(items[0].ip_location, "来自安徽");
        assert_eq!(items[0].liked_count, 42425);
        assert_eq!(items[1].time_text, "2026/12/13");
        assert_eq!(items[1].liked_count, 3);
        assert!(parse_kg_comments(&json!({"err_code": 10002, "msg": "err base params"})).is_err());
    }

    #[test]
    fn search_candidates_parse_and_best_match_scoring() {
        let qm = json!({"search": {"data": {"body": {"song": {"list": [
            {"id": 405007729, "mid": "003N7EbT2mUdPG", "name": "愿与愁", "interval": 231,
             "singer": [{"name": "林俊杰"}]},
            {"id": 0, "name": "bad"}
        ]}}}}});
        let qm_c = parse_qm_search_candidates(&qm);
        assert_eq!(qm_c.len(), 1);
        assert_eq!(qm_c[0].id, "405007729");

        let kg = json!({"data": {"info": [
            {"hash": "4A2A7260442B0A5D5F17295F1DD7241B", "songname": "愿与愁 (伴奏)", "singername": "某翻唱", "duration": 231},
            {"hash": "D215C3C2462AAB38A0646EEDE1EF3BE6", "songname": "愿与愁", "singername": "林俊杰", "duration": 231}
        ]}});
        let kg_c = parse_kg_search_candidates(&kg);
        assert_eq!(kg_c.len(), 2);
        let q = CommentTrackQuery {
            title: "愿与愁".into(),
            artist: "林俊杰".into(),
            duration_sec: 231.0,
            ..Default::default()
        };
        let best = pick_best_candidate(&q, &kg_c).expect("match");
        assert_eq!(best.id, "d215c3c2462aab38a0646eede1ef3be6");

        let unrelated = vec![CommentSongCandidate {
            id: "1".into(),
            title: "完全不同的歌".into(),
            artist: "别人".into(),
            duration_sec: 100.0,
        }];
        assert!(pick_best_candidate(&q, &unrelated).is_none());
    }

    #[test]
    fn pagination_math_and_endpoint_offsets() {
        assert_eq!(total_pages(0, 20), 1);
        assert_eq!(total_pages(20, 20), 1);
        assert_eq!(total_pages(21, 20), 2);
        assert_eq!(total_pages(262, 20), 14);
        assert_eq!(total_pages(5, 0), 5);
        assert!(ncm_comments_url("9", CommentSortTab::Latest, 3, 20).ends_with("comments/R_SO_4_9?limit=20&offset=40"));
        assert!(ncm_comments_url("9", CommentSortTab::Hot, 1, 20).contains("/hotcomments/R_SO_4_9?limit=20&offset=0"));
        let qm = qm_comments_url("405007729", CommentSortTab::Hot, 2, 20);
        assert!(qm.contains("topid=405007729") && qm.contains("cmd=6") && qm.contains("pagenum=1"));
        assert!(qm_comments_url("1", CommentSortTab::Latest, 1, 20).contains("cmd=8&pagenum=0"));
        assert!(kg_comments_url("abc", CommentSortTab::Latest, 2, 20).contains("extdata=abc&p=2&pagesize=20"));
        assert!(kg_comments_url("abc", CommentSortTab::Hot, 1, 20).contains("/r/v1/rank/topliked?"));
    }

    #[test]
    fn now_playing_query_extracts_platform_ids_and_defaults() {
        let ne = CommentTrackQuery::from_now_playing("A", "B", 200.0, Some("ne:2041026502"), PlaybackBackend::NetEase);
        assert_eq!(ne.ncm_song_id, Some(2041026502));
        let qq = CommentTrackQuery::from_now_playing("A", "B", 200.0, Some("qq:003N7EbT2mUdPG"), PlaybackBackend::QQMusic);
        assert_eq!(qq.qm_song_mid.as_deref(), Some("003N7EbT2mUdPG"));
        assert_eq!(qq.ncm_song_id, None);
        let am = CommentTrackQuery::from_now_playing("A", "B / C", f64::NAN, Some("1440"), PlaybackBackend::AppleMusicNative);
        assert_eq!(am.ncm_song_id, None);
        assert_eq!(am.duration_sec, 0.0);
        assert_eq!(am.search_keyword(), "A B");
        assert_eq!(default_platform_for_backend(PlaybackBackend::NetEase), CommentPlatform::Ncm);
        assert_eq!(default_platform_for_backend(PlaybackBackend::QQMusic), CommentPlatform::Qm);
        assert_eq!(default_platform_for_backend(PlaybackBackend::Bilibili), CommentPlatform::Bili);
        assert_eq!(default_platform_for_backend(PlaybackBackend::Spotify), CommentPlatform::Ncm);
        let bili = CommentTrackQuery::from_now_playing(
            "百万录音棚 晴天",
            "JLRS-jayfm",
            268.0,
            Some("bili:BV1xx411c7mD:123456"),
            PlaybackBackend::Bilibili,
        );
        assert_eq!(bili.bili_bvid.as_deref(), Some("BV1xx411c7mD"));
        assert_eq!(bili.bili_aid, crate::bilibili_api::bv2av("BV1xx411c7mD"));
        assert_eq!(format_comment_date(0), "1970/01/01");
        assert_eq!(format_comment_date(951_782_400), "2000/02/29");
    }

    #[test]
    fn bili_comments_parse_wbi_main_and_legacy_with_top_dedupe_and_ip_location() {
        assert_eq!(CommentPlatform::ALL.len(), 4);
        assert_eq!(CommentPlatform::Bili.short_label(), "BILI");
        assert_eq!(CommentPlatform::Bili.display_name(), "哔哩哔哩");

        let wbi_json = json!({
            "code": 0,
            "data": {
                "cursor": { "all_count": 3240 },
                "top_replies": [{
                    "rpid_str": "9001",
                    "ctime": 1739518819i64,
                    "like": 18888,
                    "member": {
                        "uname": "JLRS-jayfm",
                        "avatar": "//i0.hdslb.com/bfs/face/jlrs.jpg"
                    },
                    "content": { "message": "欢迎来到百万录音棚母带试听！" },
                    "reply_control": { "location": "IP属地：广东" }
                }],
                "replies": [
                    {
                        "rpid_str": "9001",
                        "ctime": 1739518819i64,
                        "like": 18888,
                        "member": { "uname": "JLRS-jayfm", "avatar": "//i0.hdslb.com/bfs/face/jlrs.jpg" },
                        "content": { "message": "重复置顶应去重" }
                    },
                    {
                        "rpid": 9002u64,
                        "ctime": 1739605219i64,
                        "like": 520,
                        "member": {
                            "uname": "耳机发烧友",
                            "avatar": "http://i1.hdslb.com/bfs/face/u2.jpg"
                        },
                        "content": { "message": "声场太通透了，人声颗粒感拉满" },
                        "reply_control": { "location": "IP属地：上海" }
                    }
                ]
            }
        });
        let (items, total) = parse_bili_comments_page(&wbi_json).unwrap();
        assert_eq!(total, 3240);
        assert_eq!(items.len(), 2, "duplicate pinned rpid must be deduplicated");
        assert_eq!(items[0].id, "9001");
        assert_eq!(items[0].user_name, "JLRS-jayfm");
        assert_eq!(items[0].avatar_url, "https://i0.hdslb.com/bfs/face/jlrs.jpg");
        assert_eq!(items[0].ip_location, "来自广东");
        assert_eq!(items[0].liked_count, 18888);
        assert_eq!(items[1].id, "9002");
        assert_eq!(items[1].avatar_url, "https://i1.hdslb.com/bfs/face/u2.jpg");
        assert_eq!(items[1].ip_location, "来自上海");

        let legacy_json = json!({
            "code": 0,
            "data": {
                "page": { "count": 48 },
                "replies": [{
                    "rpid": 77,
                    "ctime": 1700000000i64,
                    "like": 12,
                    "member": { "uname": "听众", "avatar": "" },
                    "content": { "message": "翻页测试" }
                }]
            }
        });
        let (leg_items, leg_total) = parse_bili_comments_page(&legacy_json).unwrap();
        assert_eq!(leg_total, 48);
        assert_eq!(leg_items.len(), 1);
        assert!(parse_bili_comments_page(&json!({"code": -404, "message": "啥都木有"})).is_err());
    }
}
