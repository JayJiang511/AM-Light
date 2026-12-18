use crate::am_agent::AgentTrackInput;
use crate::am_api::EditorialShelf;
use crate::backends::{
    BilibiliCdnPref, BilibiliQuality, HomePageData, HomeSection, HomeSectionLayout, LibraryTabKind,
    NetEaseQrState, PlatformCard, PlatformDetail, PlatformReleaseSection, PlayHistoryBundle,
    PlayHistoryEntry, ResolvedAudioStream, ShelfMoreTarget,
};
use crate::listen_together::md5_hex;
use once_cell::sync::Lazy;
use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use qrcode::{Color as QrColor, QrCode};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::sync::RwLock;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const BILI_REFERER: &str = "https://www.bilibili.com";
const BILI_ORIGIN: &str = "https://www.bilibili.com";
const WBI_CACHE_TTL: Duration = Duration::from_secs(6 * 3600);
const BUVID_CACHE_TTL: Duration = Duration::from_secs(12 * 3600);
const CID_CACHE_TTL: Duration = Duration::from_secs(30 * 60);
const CID_CACHE_MAX_ENTRIES: usize = 512;
const B23_MAX_HTML_BYTES: usize = 256 * 1024;

/// Official Bilibili Base58 alphabet & bit-masks for pure-math `bv2av` / `av2bv` conversion.
const BV_XOR_CODE: u64 = 23_442_827_791_579;
const BV_MASK_CODE: u64 = 2_251_799_813_685_247; // (1 << 51) - 1
const BV_MAX_AID: u64 = 2_251_799_813_685_248; // 1 << 51
const BV_BASE: u64 = 58;
const BV_ALPHABET: &[u8; 58] = b"FcwAPNKTMug3GV5Lj7EJnHpWsx4tb8haYeviqBz6rkCy12mUSDQX9RdoZf";

/// Official Bilibili WBI mixin permutation table (64 entries -> first 32 characters form `mixin_key`).
const MIXIN_KEY_ENC_TAB: [usize; 64] = [
    46, 47, 18, 2, 53, 8, 23, 32, 15, 50, 10, 31, 58, 3, 45, 35,
    27, 43, 5, 49, 33, 9, 42, 19, 29, 28, 14, 39, 12, 38, 41, 13,
    37, 48, 7, 16, 24, 55, 40, 61, 26, 17, 0, 1, 60, 51, 30, 4,
    22, 25, 54, 21, 56, 59, 6, 63, 57, 62, 11, 36, 20, 34, 44, 52,
];

/// RFC 3986 unreserved characters (`A-Z`, `a-z`, `0-9`, `-`, `_`, `.`, `~`) left unencoded;
/// spaces encode as `%20` (required by Bilibili WBI signature verification).
const RFC3986_ENCODE_SET: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'~');

static BILI_HTTP: Lazy<crate::http_client::ProxyAwareClient> =
    Lazy::new(crate::http_client::ProxyAwareClient::browser_api);

static BILI_REDIRECT_HTTP: Lazy<crate::http_client::ProxyAwareClient> =
    Lazy::new(crate::http_client::ProxyAwareClient::browser_no_redirect);

#[derive(Clone, Debug)]
struct CachedBuvid {
    buvid3: String,
    buvid4: String,
    b_nut: String,
    fetched_at: Instant,
}

#[derive(Clone, Debug)]
struct CachedWbiKey {
    mixin_key: String,
    cst_day: u64,
    fetched_at: Instant,
}

static BUVID_CACHE: Lazy<RwLock<Option<CachedBuvid>>> = Lazy::new(|| RwLock::new(None));
static BUVID_FETCH_LOCK: Lazy<tokio::sync::Mutex<()>> = Lazy::new(|| tokio::sync::Mutex::new(()));

static WBI_KEY_CACHE: Lazy<RwLock<Option<CachedWbiKey>>> = Lazy::new(|| RwLock::new(None));
static WBI_FETCH_LOCK: Lazy<tokio::sync::Mutex<()>> = Lazy::new(|| tokio::sync::Mutex::new(()));

/// Bounded in-memory cache mapping normalized `BV...` -> `(first_cid, fetched_at)` to avoid
/// redundant `/x/player/pagelist` or `/x/web-interface/view` calls on replay or history reporting.
static CID_CACHE: Lazy<RwLock<HashMap<String, (u64, Instant)>>> =
    Lazy::new(|| RwLock::new(HashMap::new()));

/// In-memory TTL cache mapping curated channel / radio station ID -> `(cover_url, fetched_at)`
/// so Home, Browse, and Radio cards display real per-channel covers without repeated API calls.
const CHANNEL_COVER_CACHE_TTL: Duration = Duration::from_secs(60 * 60);
static CHANNEL_COVER_CACHE: Lazy<RwLock<HashMap<String, (String, Instant)>>> =
    Lazy::new(|| RwLock::new(HashMap::new()));

/// In-memory TTL cache for Bilibili Discover genre feeds & Sleep Picks (`15 min`) so
/// switching between `主页`, `新发现`, and `助眠精选` never spams Bilibili search APIs.
const DISCOVER_GENRE_CACHE_TTL: Duration = Duration::from_secs(15 * 60);
static DISCOVER_GENRE_CACHE: Lazy<RwLock<HashMap<String, (Vec<ParsedVideoItem>, Instant)>>> =
    Lazy::new(|| RwLock::new(HashMap::new()));

static SHORT_LINK_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)https?://(?:b23\.tv|bili2233\.cn)/[0-9A-Za-z_-]+")
        .expect("valid b23 short link regex")
});
static SERIES_URL_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)space\.bilibili\.com/(\d+)/(?:channel/seriesdetail\?(?:[^#\s]*&)?sid=(\d+)|lists/(\d+)\?(?:[^#\s]*&)?type=series(?:&|$|#|\s))")
        .expect("valid series url regex")
});
static SEASON_URL_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)space\.bilibili\.com/(\d+)/(?:channel/collectiondetail\?(?:[^#\s]*&)?sid=|lists/)(\d+)")
        .expect("valid season url regex")
});
static CTYPE_QUERY_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)[?&]ctype=(\d+)").expect("valid ctype query regex")
});
static FAV_FID_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)[?&]fid=(\d+)").expect("valid fav fid regex")
});
static FAV_ML_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)(?:^|[^0-9A-Za-z_])ml(\d+)(?:$|[^0-9A-Za-z_])").expect("valid fav ml regex")
});
static BV_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?:^|[^0-9A-Za-z_])([Bb][Vv][0-9A-Za-z]{10})(?:$|[^0-9A-Za-z_])")
        .expect("valid bvid regex")
});
static AV_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)(?:^|[^0-9A-Za-z_])av(\d+)(?:$|[^0-9A-Za-z_])").expect("valid aid regex")
});
static PAGE_QUERY_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)[?&]p=(\d+)").expect("valid page query regex")
});
static SPACE_URL_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)(?:space\.bilibili\.com/|bilibili\.com/space/)(\d+)").expect("valid space url regex")
});
static UID_PREFIX_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)^\s*uid\s*[:：]\s*(\d+)\s*$").expect("valid uid prefix regex")
});
static CANONICAL_LINK_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r#"(?i)<link\b[^>]*?(?:rel\s*=\s*["']canonical["'][^>]*?href\s*=\s*["']([^"']+)["']|href\s*=\s*["']([^"']+)["'][^>]*?rel\s*=\s*["']canonical["'])"#)
        .expect("valid canonical link regex")
});
static OG_URL_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r#"(?i)<meta\b[^>]*?(?:property\s*=\s*["']og:url["'][^>]*?content\s*=\s*["']([^"']+)["']|content\s*=\s*["']([^"']+)["'][^>]*?property\s*=\s*["']og:url["'])"#)
        .expect("valid og:url regex")
});

// ============================================================================
// Exact Public API Types
// ============================================================================

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct BiliAccountInfo {
    pub logged_in: bool,
    pub uid: u64,
    pub nickname: String,
    pub is_vip: bool,
    pub vip_label: String,
    pub avatar_url: Option<String>,
    pub message: String,
}

#[derive(Clone, Debug)]
pub struct BiliQrPollResult {
    pub code: i64, // 0=success, 86101=not scanned, 86090=scanned waiting confirm, 86038=expired
    pub message: String,
    pub cookie: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct BiliCard {
    pub id: String,
    pub kind: String, // "bili-video", "bili-fav", "bili-up", "bili-season", "bili-series", "bili-channel", "bili-hires", "bili-toview", "bili-history", "bili-dynamic", "bili-ranking", "bili-popular"
    pub title: String,
    pub subtitle: String,
    pub description: String,
    pub artwork_url: Option<String>,
    pub badge: Option<String>,
    pub track_input: Option<AgentTrackInput>,
}

impl BiliCard {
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
}

impl From<BiliCard> for PlatformCard {
    fn from(c: BiliCard) -> Self {
        PlatformCard {
            id: c.id,
            kind: c.kind,
            title: c.title,
            subtitle: c.subtitle,
            description: c.description,
            artwork_url: c.artwork_url,
            badge: c.badge,
            track_input: c.track_input,
            play_count: None,
            item_count: None,
            motion_video_url: None,
            motion_tall_video_url: None,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct BiliDetail {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub subtitle: String,
    pub description: String,
    pub artwork_url: Option<String>,
    pub tracks: Vec<AgentTrackInput>,
    pub related_cards: Vec<BiliCard>,
    pub release_sections: Vec<PlatformReleaseSection>,
    pub creator_name: Option<String>,
    pub creator_id: Option<String>,
    pub creator_kind: Option<String>,
    pub extra_tags: Vec<String>,
    pub initial_track_index: Option<usize>,
    pub total_track_count: Option<usize>,
}

impl BiliDetail {
    pub fn into_platform_detail(self) -> PlatformDetail {
        let total = self.total_track_count.or_else(|| Some(self.tracks.len()));
        PlatformDetail {
            id: self.id,
            kind: self.kind,
            title: self.title,
            subtitle: self.subtitle,
            description: self.description,
            artwork_url: self.artwork_url,
            motion_video_url: None,
            tracks: self.tracks,
            related_cards: self.related_cards.into_iter().map(PlatformCard::from).collect(),
            release_sections: self.release_sections,
            creator_name: self.creator_name,
            creator_id: self.creator_id,
            creator_kind: self.creator_kind,
            extra_tags: self.extra_tags,
            initial_track_index: self.initial_track_index,
            total_track_count: total,
            is_subscribed: None,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct BiliHomeBundle {
    pub shelves: Vec<EditorialShelf>,
    pub browse_shelves: Vec<EditorialShelf>,
    pub fav_folders: Vec<BiliCard>,
    pub tracks: Vec<AgentTrackInput>,
    pub home_page: HomePageData,
}

impl BiliHomeBundle {
    pub fn into_home_page_data(self) -> HomePageData {
        self.home_page
    }
}

/// Default page size for Bilibili search results (`36` divides evenly across 2/3/4/6-column grids).
pub const BILI_SEARCH_DEFAULT_PAGE_SIZE: u32 = 36;

#[derive(Clone, Debug, Default)]
pub struct BiliSearchResult {
    pub songs: Vec<AgentTrackInput>,
    pub cards: Vec<BiliCard>,
    pub direct_detail: Option<BiliDetail>, // populated when user pastes BV/av/b23.tv/ml/space/series URL directly!
    pub page: u32,
    pub page_size: u32,
    pub num_pages: u32,
    pub total_results: u32,
    pub has_more: bool,
}

/// Parsed direct link / ID target from the Search box.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BiliInputTarget {
    VideoBv { bvid: String, page: Option<u32> },
    VideoAv { aid: u64, page: Option<u32> },
    ShortLink { url: String },
    Favorite { media_id: String },
    UpSpace { mid: String },
    Season { mid: String, season_id: String },
    Series { mid: Option<String>, series_id: String },
}

/// Single page (分P) metadata returned by `/x/player/pagelist`.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct BiliVideoPage {
    pub cid: u64,
    pub page: u32,
    pub part: String,
    pub duration_sec: f64,
    pub first_frame: Option<String>,
}

/// Single CC / AI subtitle track entry returned by `/x/player/wbi/v2`.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct BiliSubtitleTrack {
    pub id: u64,
    pub lan: String,
    pub lan_doc: String,
    pub subtitle_url: String,
    pub is_ai: bool,
}

/// Video chapter / segment marker (`view_points`) returned by `/x/player/wbi/v2`.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct BiliViewPoint {
    pub from_sec: f64,
    pub to_sec: f64,
    pub content: String,
}

/// Recognized official BGM metadata returned by `/x/player/wbi/v2`.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct BiliBgmInfo {
    pub music_id: String,
    pub music_title: String,
    pub jump_url: Option<String>,
}

/// Combined player metadata (`subtitles`, `view_points`, `bgm_info`) from `/x/player/wbi/v2`.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct BiliPlayerMeta {
    pub bvid: String,
    pub cid: u64,
    pub subtitles: Vec<BiliSubtitleTrack>,
    pub view_points: Vec<BiliViewPoint>,
    pub bgm_info: Option<BiliBgmInfo>,
}

/// Trending search keyword entry from `/x/web-interface/search/square`.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct BiliHotSearchItem {
    pub keyword: String,
    pub show_name: String,
}

/// Favorite folder membership check entry for a target video.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct BiliFavStatus {
    pub id: u64,
    pub title: String,
    pub media_count: u64,
    pub contains_video: bool,
}

/// Extended options for resolving Bilibili DASH audio streams.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BiliStreamResolveOpts {
    pub quality: BilibiliQuality,
    pub cdn_pref: BilibiliCdnPref,
    pub prefer_dolby: bool,
}

impl Default for BiliStreamResolveOpts {
    fn default() -> Self {
        Self {
            quality: BilibiliQuality::High192k,
            cdn_pref: BilibiliCdnPref::Auto,
            prefer_dolby: false,
        }
    }
}

/// Canonical container kind for Bilibili Hi-Res Zone detail pages and cards.
pub const BILI_HIRES_KIND: &str = "bili-hires";
/// Canonical root container ID for the flagship Bilibili Hi-Res Zone.
pub const BILI_HIRES_DEFAULT_ID: &str = "hires";
/// Canonical category / channel ID for the "百万录音棚" Hi-Fi studio series.
pub const BILI_MILLION_STUDIO_ID: &str = "million-studio";
/// Featured UP host for the "百万录音棚" Hi-Fi studio series.
pub const BILI_MILLION_STUDIO_UP_NAME: &str = "JLRS-jayfm";

/// Minimum number of episodes/videos required for a Bilibili season or series to count as a
/// collection (`合集`). A single video (`0` or `1`) is NOT a collection.
pub const BILI_COLLECTION_MIN_EPISODES: u64 = 2;

/// Returns `true` only when `count >= 2` (single videos are excluded from Bilibili collections).
#[inline]
pub const fn is_valid_bili_collection_count(count: u64) -> bool {
    count >= BILI_COLLECTION_MIN_EPISODES
}

/// Returns `true` for Bilibili collection container kinds (`bili-season` / `bili-series`).
#[inline]
pub fn is_bili_collection_kind(kind: &str) -> bool {
    matches!(kind.trim(), "bili-season" | "bili-series")
}

/// Computes the effective episode count of a Bilibili `ugc_season` JSON object, taking the max of
/// the declared `ep_count` and the unique non-empty episode count inside `sections[*].episodes`.
pub(crate) fn count_ugc_season_episodes(season: &Value) -> u64 {
    let declared = season.get("ep_count").and_then(Value::as_u64).unwrap_or(0);
    let mut seen: HashSet<String> = HashSet::new();
    if let Some(sections) = season.get("sections").and_then(Value::as_array) {
        for sec in sections {
            if let Some(eps) = sec.get("episodes").and_then(Value::as_array) {
                for ep in eps {
                    if let Some(bv) = ep
                        .get("bvid")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        seen.insert(bv.to_ascii_lowercase());
                    } else if let Some(id) = ep.get("id").and_then(Value::as_u64).filter(|&x| x > 0)
                    {
                        seen.insert(format!("ep:{id}"));
                    }
                }
            }
        }
    }
    declared.max(seen.len() as u64)
}

/// Inferred lossless / Hi-Res audio tier for a Bilibili music archive.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum BiliHiResTier {
    Standard,
    LosslessFlac,
    HiRes,
}

/// Summary of `dash.flac` availability in a Bilibili `playurl` JSON payload.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BiliFlacAvailability {
    /// True when Bilibili advertises Hi-Res FLAC on this video (`dash.flac.display == true`
    /// or a playable FLAC/30251 stream is present).
    pub advertised: bool,
    /// True when the current account/session received a playable FLAC/30251 DASH URL.
    pub playable: bool,
    /// Nominal bitrate (kbps) of the playable FLAC stream when present.
    pub flac_bandwidth_kbps: Option<u32>,
}

/// Public metadata descriptor for a curated Bilibili Hi-Res Zone category.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BiliHiResCategoryInfo {
    pub id: &'static str,
    pub title: &'static str,
    pub subtitle: &'static str,
    pub badge: &'static str,
    pub tid: u32,
}

struct BiliHiResCategory {
    id: &'static str,
    title: &'static str,
    subtitle: &'static str,
    badge: &'static str,
    extra_tag: Option<&'static str>,
    tid: u32,
    fallback_rid: u32,
    preferred_typename: Option<&'static str>,
    primary_keyword: &'static str,
    secondary_keyword: &'static str,
    aliases: &'static [&'static str],
}

const BILI_HIRES_CATEGORIES: &[BiliHiResCategory] = &[
    BiliHiResCategory {
        id: BILI_HIRES_DEFAULT_ID,
        title: "Hi-Res 无损专区",
        subtitle: "B 站无损音质 · 精选 Hi-Res 音乐与现场",
        badge: "Hi-Res",
        extra_tag: None,
        tid: 3,
        fallback_rid: 3,
        preferred_typename: None,
        primary_keyword: "Hi-Res 无损 音乐",
        secondary_keyword: "Hi-Res FLAC 纯享",
        aliases: &["", "hires", "all", "default", "featured", "bili-hires", "hi-res", "hi-res 无损专区"],
    },
    BiliHiResCategory {
        id: "live",
        title: "Hi-Res 演唱会与现场",
        subtitle: "音乐现场 · 无损录音室与高能 Live",
        badge: "Hi-Res 现场",
        extra_tag: Some("音乐现场"),
        tid: 29,
        fallback_rid: 29,
        preferred_typename: Some("音乐现场"),
        primary_keyword: "Hi-Res 无损 现场 Live",
        secondary_keyword: "无损 演唱会 纯享",
        aliases: &["live", "concert", "现场", "音乐现场", "hi-res 演唱会与现场"],
    },
    BiliHiResCategory {
        id: "instrumental",
        title: "Hi-Res 器乐与古典",
        subtitle: "交响乐 · 钢琴独奏与发烧级器乐纯享",
        badge: "Hi-Res 器乐",
        extra_tag: Some("演奏"),
        tid: 59,
        fallback_rid: 59,
        preferred_typename: Some("演奏"),
        primary_keyword: "Hi-Res 无损 演奏 钢琴 古典",
        secondary_keyword: "FLAC 纯音乐 交响 演奏",
        aliases: &["instrumental", "classical", "perform", "器乐", "演奏", "古典", "hi-res 器乐与古典"],
    },
    BiliHiResCategory {
        id: "original",
        title: "Hi-Res 原创与翻唱",
        subtitle: "高规格原创词曲 · 人声无损翻唱精选",
        badge: "Hi-Res 原创",
        extra_tag: Some("原创音乐"),
        tid: 28,
        fallback_rid: 28,
        preferred_typename: Some("原创音乐"),
        primary_keyword: "Hi-Res 无损 原创 翻唱",
        secondary_keyword: "无损人声 翻唱 纯享",
        aliases: &["original", "cover", "vocal", "原创", "翻唱", "hi-res 原创与翻唱"],
    },
    BiliHiResCategory {
        id: "acg",
        title: "Hi-Res 动漫与原声 OST",
        subtitle: "ACG 燃曲 · 影视游戏无损原声合集",
        badge: "Hi-Res OST",
        extra_tag: Some("ACG 原声"),
        tid: 130,
        fallback_rid: 30,
        preferred_typename: Some("音乐综合"),
        primary_keyword: "Hi-Res 无损 OST 动漫 音乐",
        secondary_keyword: "FLAC 游戏 原声 动漫音乐",
        aliases: &["acg", "ost", "vocaloid", "动漫", "原声", "hi-res 动漫与原声 ost"],
    },
    BiliHiResCategory {
        id: BILI_MILLION_STUDIO_ID,
        title: "百万录音棚",
        subtitle: "百万级录音棚母带试听 · JLRS-jayfm 等发烧录音室现场",
        badge: "录音棚",
        extra_tag: Some("百万录音棚"),
        tid: 3,
        fallback_rid: 3,
        preferred_typename: Some("音乐现场"),
        primary_keyword: "百万录音棚",
        secondary_keyword: "JLRS-jayfm 百万录音棚",
        aliases: &[
            "million-studio",
            "million_studio",
            "百万录音棚",
            "jlrs-jayfm",
            "jlrs",
            "jayfm",
            "录音棚",
            "hires-studio",
            "hires录音室",
            "hi-res录音室",
        ],
    },
];

/// Returns all curated Bilibili Hi-Res Zone categories (root flagship + sub-categories).
pub fn list_hires_categories() -> Vec<BiliHiResCategoryInfo> {
    BILI_HIRES_CATEGORIES
        .iter()
        .map(|c| BiliHiResCategoryInfo {
            id: c.id,
            title: c.title,
            subtitle: c.subtitle,
            badge: c.badge,
            tid: c.tid,
        })
        .collect()
}

fn resolve_hires_category(raw_id: &str) -> Option<&'static BiliHiResCategory> {
    let norm = raw_id.trim().to_ascii_lowercase();
    BILI_HIRES_CATEGORIES.iter().find(|cat| {
        cat.id == norm
            || cat
                .aliases
                .iter()
                .any(|alias| alias.eq_ignore_ascii_case(&norm))
    })
}

/// Public descriptor for a curated Bilibili radio / audio-zone station.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BiliRadioStationSpec {
    pub id: &'static str,
    pub title: &'static str,
    pub subtitle: &'static str,
    pub badge: &'static str,
    pub keyword: &'static str,
    pub is_music: bool,
}

const BILI_CHANNEL_PRESETS: &[BiliRadioStationSpec] = &[
    // Music sub-zone curated presets
    BiliRadioStationSpec {
        id: BILI_MILLION_STUDIO_ID,
        title: "百万录音棚",
        subtitle: "百万级录音棚母带试听 · JLRS-jayfm 等发烧录音室现场",
        badge: "录音棚",
        keyword: "百万录音棚",
        is_music: true,
    },
    BiliRadioStationSpec {
        id: "原创音乐",
        title: "原创音乐",
        subtitle: "B 站原创词曲 · 独立音乐人与新作首发",
        badge: "原创",
        keyword: "原创音乐 纯享 高音质",
        is_music: true,
    },
    BiliRadioStationSpec {
        id: "翻唱现场",
        title: "翻唱与神级现场",
        subtitle: "开口跪翻唱 · 演唱会与高能 Live 现场",
        badge: "翻唱",
        keyword: "翻唱 Live 现场 音乐",
        is_music: true,
    },
    BiliRadioStationSpec {
        id: "演奏与器乐",
        title: "器乐演奏 · 钢琴吉他",
        subtitle: "指弹吉他 · 钢琴独奏与民乐合奏",
        badge: "演奏",
        keyword: "钢琴 吉他 演奏 纯音乐",
        is_music: true,
    },
    BiliRadioStationSpec {
        id: "电音与VOCALOID",
        title: "VOCALOID · 电音",
        subtitle: "电子节拍 · 术力口与二次元燃曲",
        badge: "电音",
        keyword: "VOCALOID 电音 音乐",
        is_music: true,
    },
    // Sleep / Focus / Radio / Podcast curated presets
    BiliRadioStationSpec {
        id: "ASMR 助眠",
        title: "ASMR 助眠",
        subtitle: "沉浸触发音 · 轻柔耳语与助眠音声",
        badge: "ASMR",
        keyword: "ASMR 助眠 无人声",
        is_music: false,
    },
    BiliRadioStationSpec {
        id: "雨声白噪音",
        title: "雨声白噪音",
        subtitle: "窗外落雨 · 雷雨夜与温柔环境音",
        badge: "白噪音",
        keyword: "雨声 白噪音 助眠 长音频",
        is_music: false,
    },
    BiliRadioStationSpec {
        id: "壁炉与自然声",
        title: "壁炉与自然声",
        subtitle: "木柴噼啪 · 溪流森林与海浪氛围",
        badge: "自然声",
        keyword: "壁炉 篝火 自然白噪音 助眠",
        is_music: false,
    },
    BiliRadioStationSpec {
        id: "睡前有声故事",
        title: "睡前有声故事",
        subtitle: "晚安有声书 · 温和朗读伴你入眠",
        badge: "有声书",
        keyword: "睡前故事 有声书 助眠",
        is_music: false,
    },
    BiliRadioStationSpec {
        id: "深夜情感电台",
        title: "深夜情感电台",
        subtitle: "城市夜话 · 陪伴解忧治愈播客",
        badge: "电台",
        keyword: "深夜电台 情感电台 治愈 助眠",
        is_music: false,
    },
    BiliRadioStationSpec {
        id: "Lo-Fi 专注学习",
        title: "Lo-Fi 专注学习",
        subtitle: "工作学习背景音 · 柔和节拍不打扰",
        badge: "专注",
        keyword: "lofi 纯音乐 学习 专注",
        is_music: false,
    },
    BiliRadioStationSpec {
        id: "国风纯音乐",
        title: "国风纯音乐",
        subtitle: "古筝竹笛 · 江南烟雨与禅意轻音",
        badge: "国风",
        keyword: "国风 纯音乐 古筝 助眠",
        is_music: false,
    },
    BiliRadioStationSpec {
        id: "相声评书与播客",
        title: "相声评书与播客",
        subtitle: "经典单口 · 历史评书与趣味闲谈",
        badge: "播客",
        keyword: "相声 评书 睡前 助眠",
        is_music: false,
    },
];

/// Returns all curated Bilibili radio / audio-zone station specs (including `million-studio`).
pub fn list_bili_radio_stations() -> &'static [BiliRadioStationSpec] {
    BILI_CHANNEL_PRESETS
}

/// Descriptor for the 5 fixed top-to-bottom genre recommendation shelves on Bilibili `新发现`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BiliDiscoverGenreSpec {
    pub section_id: &'static str,
    pub title: &'static str,
    pub subtitle: &'static str,
    pub more_kind: &'static str,
    pub more_id: &'static str,
    pub badge: &'static str,
    pub keyword: &'static str,
    pub fallback_preset_ids: &'static [&'static str],
}

/// Exact 5 top-to-bottom genre recommendation shelves for Bilibili `新发现` (`PageRoute::Browse`).
pub const BILI_DISCOVER_GENRES: &[BiliDiscoverGenreSpec; 5] = &[
    BiliDiscoverGenreSpec {
        section_id: "bili_discover_hires_studio",
        title: "HiRes录音室",
        subtitle: "百万录音棚母带实录 · JLRS-jayfm 与 Hi-Res 无损现场",
        more_kind: BILI_HIRES_KIND,
        more_id: BILI_MILLION_STUDIO_ID,
        badge: "Hi-Res 录音室",
        keyword: "Hi-Res 录音室 百万录音棚",
        fallback_preset_ids: &[BILI_MILLION_STUDIO_ID, "翻唱现场", "演奏与器乐"],
    },
    BiliDiscoverGenreSpec {
        section_id: "bili_discover_focus_whitenoise",
        title: "专注音频与白噪音",
        subtitle: "Lo-Fi 专注学习 · 雨声、壁炉与自然环境白噪音",
        more_kind: "bili-channel",
        more_id: "专注音频与白噪音",
        badge: "白噪音",
        keyword: "白噪音 专注 学习 lofi 雨声 长音频",
        fallback_preset_ids: &["Lo-Fi 专注学习", "雨声白噪音", "壁炉与自然声"],
    },
    BiliDiscoverGenreSpec {
        section_id: "bili_discover_asmr_sleep",
        title: "ASMR助眠",
        subtitle: "轻柔耳语 · 沉浸触发音与睡前放松音声",
        more_kind: "bili-channel",
        more_id: "ASMR助眠",
        badge: "ASMR",
        keyword: "ASMR 助眠 无人声 触发音",
        fallback_preset_ids: &["ASMR 助眠", "国风纯音乐", "雨声白噪音"],
    },
    BiliDiscoverGenreSpec {
        section_id: "bili_discover_podcast_talk",
        title: "博客杂谈",
        subtitle: "深度对谈 · 深夜电台与趣味闲谈播客",
        more_kind: "bili-channel",
        more_id: "博客杂谈",
        badge: "播客",
        keyword: "播客 杂谈 深夜电台 对谈 闲谈",
        fallback_preset_ids: &["深夜情感电台", "相声评书与播客"],
    },
    BiliDiscoverGenreSpec {
        section_id: "bili_discover_audiobook",
        title: "听书",
        subtitle: "有声小说 · 睡前故事与经典评书朗读",
        more_kind: "bili-channel",
        more_id: "听书",
        badge: "听书",
        keyword: "听书 有声书 睡前故事 评书 完整版",
        fallback_preset_ids: &["睡前有声故事", "相声评书与播客"],
    },
];

// ============================================================================
// Pure Helpers: Time, Cover URL, HTML Cleaning, Duration, Cookies, WBI, Input
// ============================================================================

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Normalizes Bilibili artwork/avatar URLs (`//i0.hdslb.com/...`, `http://...`, `HTTP://...`)
/// to `https://...` and rejects empty or scheme-less garbage values.
pub fn normalize_bili_cover_url(raw: Option<&str>) -> Option<String> {
    let s = raw?.trim();
    if s.is_empty() {
        return None;
    }
    if let Some(rest) = strip_prefix_ignore_ascii_case(s, b"https://") {
        let rest = rest.trim();
        if rest.is_empty() || !rest.contains('.') {
            None
        } else {
            Some(format!("https://{rest}"))
        }
    } else if let Some(rest) = strip_prefix_ignore_ascii_case(s, b"http://") {
        let rest = rest.trim();
        if rest.is_empty() || !rest.contains('.') {
            None
        } else {
            Some(format!("https://{rest}"))
        }
    } else if let Some(rest) = s.strip_prefix("//") {
        let rest = rest.trim();
        if rest.is_empty() || !rest.contains('.') {
            None
        } else {
            Some(format!("https://{rest}"))
        }
    } else {
        None
    }
}

#[inline]
fn is_cjk_or_kana_hangul(ch: char) -> bool {
    matches!(
        ch as u32,
        0x3040..=0x30FF // Hiragana & Katakana
            | 0x3400..=0x4DBF // CJK Extension A
            | 0x4E00..=0x9FFF // CJK Unified Ideographs
            | 0xAC00..=0xD7AF // Hangul Syllables
            | 0xF900..=0xFAFF // CJK Compatibility Ideographs
            | 0x20000..=0x2A6DF // CJK Extension B
    )
}

#[inline]
fn is_compact_separator_punct(ch: char) -> bool {
    matches!(ch, '-' | '_' | '/' | '.' | ':' | '&' | '+' | '·' | '—' | '–')
}

/// Strips every Unicode whitespace character (including ASCII spaces, tabs, and full-width `\u{3000}`).
pub fn compact_bili_search_query(raw: &str) -> String {
    raw.chars().filter(|c| !c.is_whitespace()).collect()
}

/// Normalizes a user-entered Bilibili search query so stray spaces never break search results:
/// - Trims leading/trailing whitespace and collapses full-width spaces (`\u{3000}`), tabs, and runs of spaces.
/// - Strips ALL spaces whenever the query contains CJK / Kana / Hangul characters (e.g. `"周 杰 伦"` -> `"周杰伦"`,
///   `"七\u{3000}里\u{3000}香"` -> `"七里香"`, `"周 杰 伦 Live"` -> `"周杰伦Live"`).
/// - For pure ASCII/Latin queries: strips spaces around separator punctuation (`"JLRS - jayfm"` -> `"JLRS-jayfm"`),
///   collapses spaced single-letter abbreviations (`"A S M R"` -> `"ASMR"`), and keeps single spaces between normal
///   multi-letter Latin words (`"Taylor   Swift"` -> `"Taylor Swift"`).
pub fn normalize_bili_search_query(raw: &str) -> String {
    let tokens: Vec<&str> = raw.split_whitespace().collect();
    if tokens.is_empty() {
        return String::new();
    }

    // If any CJK / Kana / Hangul character is present, strip all spaces cleanly.
    if tokens
        .iter()
        .any(|tok| tok.chars().any(is_cjk_or_kana_hangul))
    {
        return tokens.concat();
    }

    // Pure ASCII/non-CJK single-letter spaced queries (e.g. "A S M R", "L o F i") -> compact.
    if tokens.len() >= 2
        && tokens
            .iter()
            .all(|tok| tok.chars().count() == 1 && tok.chars().all(|c| c.is_ascii_alphanumeric()))
    {
        return tokens.concat();
    }

    // Pure Latin/ASCII: collapse spaces adjacent to connector punctuation (`"JLRS - jayfm"` -> `"JLRS-jayfm"`).
    let mut out = String::with_capacity(raw.len());
    for tok in tokens {
        if out.is_empty() {
            out.push_str(tok);
            continue;
        }
        let prev_punct = out.chars().last().is_some_and(is_compact_separator_punct);
        let next_punct = tok.chars().next().is_some_and(is_compact_separator_punct);
        if !prev_punct && !next_punct {
            out.push(' ');
        }
        out.push_str(tok);
    }
    out
}

/// Strips HTML tags (such as `<em class="keyword">...</em>`) and decodes named/numeric HTML entities.
pub fn strip_html_and_unescape(raw: &str) -> String {
    let mut no_tags = String::with_capacity(raw.len());
    let mut in_tag = false;
    for ch in raw.chars() {
        match ch {
            '<' => in_tag = true,
            '>' if in_tag => in_tag = false,
            _ if !in_tag => no_tags.push(ch),
            _ => {}
        }
    }

    let mut decoded = String::with_capacity(no_tags.len());
    let mut rest = no_tags.as_str();
    while let Some(amp_idx) = rest.find('&') {
        decoded.push_str(&rest[..amp_idx]);
        let after = &rest[amp_idx..];
        if let Some(semi) = after.find(';') {
            if semi <= 12 {
                let entity = &after[1..semi];
                if let Some(ch) = decode_html_entity(entity) {
                    decoded.push(ch);
                    rest = &after[semi + 1..];
                    continue;
                }
            }
        }
        decoded.push('&');
        rest = &after[1..];
    }
    decoded.push_str(rest);

    let mut collapsed = String::with_capacity(decoded.len());
    let mut prev_ws = false;
    for ch in decoded.chars() {
        if ch.is_whitespace() {
            if !prev_ws && !collapsed.is_empty() {
                collapsed.push(' ');
            }
            prev_ws = true;
        } else {
            prev_ws = false;
            collapsed.push(ch);
        }
    }
    collapsed.trim().to_string()
}

fn decode_html_entity(entity: &str) -> Option<char> {
    match entity {
        "amp" => Some('&'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "nbsp" => Some(' '),
        _ => {
            if let Some(hex) = entity
                .strip_prefix("#x")
                .or_else(|| entity.strip_prefix("#X"))
            {
                u32::from_str_radix(hex, 16).ok().and_then(char::from_u32)
            } else if let Some(dec) = entity.strip_prefix('#') {
                dec.parse::<u32>().ok().and_then(char::from_u32)
            } else {
                None
            }
        }
    }
}

/// Parses Bilibili duration strings (`"MM:SS"`, `"HH:MM:SS"`, `"120:05"`, `"360"`) into seconds.
pub fn parse_duration_str(raw: &str) -> f64 {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return 0.0;
    }
    if let Ok(secs) = trimmed.parse::<f64>() {
        return if secs.is_finite() && secs >= 0.0 {
            secs
        } else {
            0.0
        };
    }
    let parts: Vec<&str> = trimmed.split(':').map(str::trim).collect();
    match parts.as_slice() {
        [m, s] => {
            let mm = m.parse::<u64>().unwrap_or(0);
            let ss = s.parse::<u64>().unwrap_or(0);
            (mm.saturating_mul(60).saturating_add(ss)) as f64
        }
        [h, m, s] => {
            let hh = h.parse::<u64>().unwrap_or(0);
            let mm = m.parse::<u64>().unwrap_or(0);
            let ss = s.parse::<u64>().unwrap_or(0);
            (hh.saturating_mul(3600)
                .saturating_add(mm.saturating_mul(60))
                .saturating_add(ss)) as f64
        }
        _ => 0.0,
    }
}

fn parse_duration_value(v: Option<&Value>) -> f64 {
    match v {
        Some(Value::Number(n)) => n.as_f64().filter(|x| x.is_finite() && *x >= 0.0).unwrap_or(0.0),
        Some(Value::String(s)) => parse_duration_str(s),
        _ => 0.0,
    }
}

fn format_duration_brief(sec: f64) -> String {
    let total = sec.max(0.0).round() as u64;
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else if total > 0 {
        format!("{m:02}:{s:02}")
    } else {
        String::new()
    }
}

fn format_play_count(n: u64) -> String {
    if n >= 100_000_000 {
        format!("{:.1}亿播放", n as f64 / 100_000_000.0)
    } else if n >= 10_000 {
        format!("{:.1}万播放", n as f64 / 10_000.0)
    } else if n > 0 {
        format!("{n}播放")
    } else {
        String::new()
    }
}

fn format_video_subtitle(author: &str, duration_sec: f64, play_count: u64) -> String {
    let mut parts = Vec::new();
    let clean_author = author.trim();
    if !clean_author.is_empty() {
        parts.push(clean_author.to_string());
    }
    let dur = format_duration_brief(duration_sec);
    if !dur.is_empty() {
        parts.push(dur);
    }
    let plays = format_play_count(play_count);
    if !plays.is_empty() {
        parts.push(plays);
    }
    if parts.is_empty() {
        "B 站音频".to_string()
    } else {
        parts.join(" · ")
    }
}

/// Returns true if the cookie string contains a non-empty `SESSDATA` value.
pub fn has_sessdata_cookie(cookie: &str) -> bool {
    for seg in cookie.split(';') {
        if let Some((k, v)) = seg.trim().split_once('=') {
            if k.trim().eq_ignore_ascii_case("SESSDATA") && !v.trim().is_empty() {
                return true;
            }
        }
    }
    false
}

/// Extracts `DedeUserID` from a Bilibili cookie string when present.
fn extract_uid_from_cookie(cookie: &str) -> Option<u64> {
    for seg in cookie.split(';') {
        if let Some((k, v)) = seg.trim().split_once('=') {
            if k.trim().eq_ignore_ascii_case("DedeUserID") {
                if let Ok(uid) = v.trim().parse::<u64>() {
                    if uid > 0 {
                        return Some(uid);
                    }
                }
            }
        }
    }
    None
}

/// Extracts the `bili_jct` CSRF token from a raw or normalized Bilibili cookie string.
pub fn extract_csrf_from_cookie(cookie: &str) -> Option<String> {
    let norm = normalize_bili_cookie(cookie);
    let source = if norm.is_empty() { cookie } else { norm.as_str() };
    for seg in source.split(';') {
        if let Some((k, v)) = seg.trim().split_once('=') {
            if k.trim().eq_ignore_ascii_case("bili_jct") {
                let vt = v.trim();
                if !vt.is_empty() {
                    return Some(vt.to_string());
                }
            }
        }
    }
    None
}

/// Pure-math conversion from Bilibili `BV1...` ID to numeric `aid` (`av` number), zero network I/O.
pub fn bv2av(bvid: &str) -> Option<u64> {
    let clean = bvid.trim();
    if clean.len() != 12 || !clean.is_ascii() {
        return None;
    }
    let mut bytes = [0u8; 12];
    bytes.copy_from_slice(clean.as_bytes());
    if !bytes[0].eq_ignore_ascii_case(&b'B')
        || !bytes[1].eq_ignore_ascii_case(&b'V')
        || bytes[2] != b'1'
    {
        return None;
    }
    bytes.swap(3, 9);
    bytes.swap(4, 7);

    let mut acc: u64 = 0;
    for &b in &bytes[3..12] {
        let pos = BV_ALPHABET.iter().position(|&c| c == b)? as u64;
        acc = acc.checked_mul(BV_BASE)?.checked_add(pos)?;
    }
    let aid = (acc & BV_MASK_CODE) ^ BV_XOR_CODE;
    (aid > 0).then_some(aid)
}

/// Pure-math conversion from numeric Bilibili `aid` (`av` number) to canonical `BV1...` ID.
pub fn av2bv(aid: u64) -> String {
    let mut tmp = (aid | BV_MAX_AID) ^ BV_XOR_CODE;
    let mut buf = *b"BV1000000000";
    for i in (3..=11).rev() {
        buf[i] = BV_ALPHABET[(tmp % BV_BASE) as usize];
        tmp /= BV_BASE;
    }
    buf.swap(3, 9);
    buf.swap(4, 7);
    String::from_utf8(buf.to_vec()).unwrap_or_else(|_| format!("av{aid}"))
}

/// UTC+8 (China Standard Time) calendar day index used to rotate Bilibili WBI keys cleanly at 00:00 CST.
pub fn current_cst_day_for_ts(unix_secs: u64) -> u64 {
    unix_secs.saturating_add(8 * 3600) / 86_400
}

fn current_cst_day() -> u64 {
    current_cst_day_for_ts(now_unix_secs())
}

/// Cleans noisy Bilibili music video titles (e.g. `【4K60FPS】《稻香》周杰伦 现场版【无损】`)
/// for accurate music-lyrics search: prioritizes inner `《...》` / `「...」` / `『...』` titles
/// when non-tag, otherwise strips decorative `【...】` / `[...]` / quality-noise parentheses.
pub fn clean_bili_music_title(raw: &str) -> String {
    let plain = strip_html_and_unescape(raw);
    if plain.is_empty() {
        return String::new();
    }

    fn is_noise_tag(s: &str) -> bool {
        let low = s.trim().to_ascii_lowercase();
        if low.is_empty() {
            return true;
        }
        matches!(
            low.as_str(),
            "mv" | "4k"
                | "8k"
                | "hd"
                | "hq"
                | "hi-res"
                | "hires"
                | "flac"
                | "60fps"
                | "4k60fps"
                | "live"
                | "pv"
                | "ost"
                | "无损"
                | "高清"
                | "完整版"
                | "纯享"
                | "纯享版"
                | "官方"
                | "现场"
                | "现场版"
                | "歌词版"
                | "双语字幕"
                | "中日字幕"
                | "中文字幕"
        )
    }

    // 1. Priority title extraction from 《...》, 「...」, 『...』
    for (open, close) in [('《', '》'), ('「', '」'), ('『', '』')] {
        let mut search = plain.as_str();
        while let Some(s_idx) = search.find(open) {
            let after_open = &search[s_idx + open.len_utf8()..];
            let Some(e_idx) = after_open.find(close) else {
                break;
            };
            let inner = after_open[..e_idx].trim();
            if !inner.is_empty() && !is_noise_tag(inner) {
                return inner.to_string();
            }
            search = &after_open[e_idx + close.len_utf8()..];
        }
    }

    // 2. Strip 【...】, [...], and decorative Chinese/ASCII quality tags in (...)
    let mut cleaned = String::with_capacity(plain.len());
    let chars: Vec<char> = plain.chars().collect();
    let mut i = 0usize;
    while i < chars.len() {
        match chars[i] {
            '【' | '[' => {
                let close = if chars[i] == '【' { '】' } else { ']' };
                if let Some(rel_end) = chars[i + 1..].iter().position(|&c| c == close) {
                    i += rel_end + 2;
                    cleaned.push(' ');
                    continue;
                }
            }
            '(' | '（' => {
                let close = if chars[i] == '(' { ')' } else { '）' };
                if let Some(rel_end) = chars[i + 1..].iter().position(|&c| c == close) {
                    let inner: String = chars[i + 1..i + 1 + rel_end].iter().collect();
                    let low = inner.to_ascii_lowercase();
                    let looks_noisy = is_noise_tag(&inner)
                        || low.contains("official")
                        || low.contains("music video")
                        || low.contains("lyric")
                        || low.contains("4k")
                        || low.contains("60fps")
                        || low.contains("hi-res")
                        || low.contains("flac")
                        || inner.contains("无损")
                        || inner.contains("纯享")
                        || inner.contains("完整版")
                        || inner.contains("字幕")
                        || inner.contains("高清");
                    if looks_noisy {
                        i += rel_end + 2;
                        cleaned.push(' ');
                        continue;
                    }
                }
            }
            _ => {}
        }
        cleaned.push(chars[i]);
        i += 1;
    }

    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed = collapsed
        .trim_matches(|c: char| c.is_whitespace() || matches!(c, '-' | '—' | '|' | '/' | '·'))
        .trim()
        .to_string();
    if trimmed.is_empty() {
        plain
    } else {
        trimmed
    }
}

/// Formats actionable Bilibili API errors for common risk-control / auth codes.
fn format_bili_api_error(context: &str, code: i64, msg: &str) -> String {
    match code {
        -101 => format!("{context}失败 (-101): B 站登录状态已失效，请重新扫码登录"),
        -352 => format!("{context}失败 (-352): B 站风控校验未通过，请稍后重试或登录账号"),
        -403 => format!("{context}失败 (-403): 访问受限，可能需要登录或大会员权限"),
        -404 => format!("{context}失败 (-404): 目标内容不存在或已被删除"),
        -412 => format!("{context}失败 (-412): 触发 B 站访问频控/验证码，请稍后再试或重新登录"),
        -799 => format!("{context}失败 (-799): 请求过于频繁，请稍后重试"),
        _ => {
            let clean = msg.trim();
            if clean.is_empty() {
                format!("{context}失败 ({code})")
            } else {
                format!("{context}失败 ({code}): {clean}")
            }
        }
    }
}

/// Extracts canonical or `og:url` target URL from a `b23.tv` HTTP 200 HTML response.
pub fn extract_canonical_url_from_html(html: &str) -> Option<String> {
    if let Some(caps) = CANONICAL_LINK_RE.captures(html) {
        let matched = caps.get(1).or_else(|| caps.get(2)).map(|m| m.as_str().trim());
        if let Some(u) = matched.filter(|s| !s.is_empty()) {
            return Some(strip_html_and_unescape(u));
        }
    }
    if let Some(caps) = OG_URL_RE.captures(html) {
        let matched = caps.get(1).or_else(|| caps.get(2)).map(|m| m.as_str().trim());
        if let Some(u) = matched.filter(|s| !s.is_empty()) {
            return Some(strip_html_and_unescape(u));
        }
    }
    None
}

fn is_cookie_attribute_key(k: &str) -> bool {
    matches!(
        k.to_ascii_lowercase().as_str(),
        "path" | "domain" | "expires" | "max-age" | "samesite" | "priority"
    )
}

fn canonical_bili_cookie_key(k: &str) -> Option<&'static str> {
    match k.to_ascii_lowercase().as_str() {
        "sessdata" => Some("SESSDATA"),
        "bili_jct" => Some("bili_jct"),
        "dedeuserid" => Some("DedeUserID"),
        "dedeuserid__ckmd5" => Some("DedeUserID__ckMd5"),
        "sid" => Some("sid"),
        "buvid3" => Some("buvid3"),
        "buvid4" => Some("buvid4"),
        "b_nut" => Some("b_nut"),
        _ => None,
    }
}

/// Normalizes pasted Bilibili Cookie / Set-Cookie / DevTools cookie table text into a clean
/// `SESSDATA=...; bili_jct=...; DedeUserID=...` header value (stripping cookie attributes).
pub fn normalize_bili_cookie(raw: &str) -> String {
    let trimmed = raw
        .trim()
        .trim_matches(|c| c == '"' || c == '\'' || c == '`')
        .trim();
    if trimmed.is_empty() {
        return String::new();
    }

    let mut pairs: Vec<(&'static str, String)> = Vec::new();
    let mut upsert = |key: &'static str, val: &str| {
        let v = val.trim().trim_matches('"').trim();
        if v.is_empty() {
            return;
        }
        if let Some(slot) = pairs.iter_mut().find(|(k, _)| *k == key) {
            slot.1 = v.to_string();
        } else {
            pairs.push((key, v.to_string()));
        }
    };

    for line in trimmed.lines() {
        let mut l = line.trim();
        if l.is_empty() {
            continue;
        }
        let is_set_cookie = if let Some(rest) = strip_prefix_ignore_ascii_case(l, b"set-cookie:") {
            l = rest.trim();
            true
        } else {
            if let Some(rest) = strip_prefix_ignore_ascii_case(l, b"cookie:") {
                l = rest.trim();
            }
            false
        };

        // DevTools Application -> Cookies tab-separated row copy
        if l.contains('\t') {
            let cols: Vec<&str> = l.split('\t').map(str::trim).filter(|s| !s.is_empty()).collect();
            if cols.len() >= 2 {
                if let Some(ck) = canonical_bili_cookie_key(cols[0]) {
                    upsert(ck, cols[1]);
                    continue;
                }
            }
        }

        // For Set-Cookie lines, only inspect the first segment before `;` so attributes are ignored
        let iter_str = if is_set_cookie {
            l.split(';').next().unwrap_or("")
        } else {
            l
        };

        for seg in iter_str.split(';') {
            let mut s = seg.trim();
            if let Some(rest) = strip_prefix_ignore_ascii_case(s, b"set-cookie:") {
                s = rest.trim();
            } else if let Some(rest) = strip_prefix_ignore_ascii_case(s, b"cookie:") {
                s = rest.trim();
            }
            if let Some((k, v)) = s.split_once('=') {
                let kt = k.trim();
                if is_cookie_attribute_key(kt) {
                    continue;
                }
                if let Some(ck) = canonical_bili_cookie_key(kt) {
                    upsert(ck, v);
                }
            }
        }
    }

    if pairs.is_empty()
        && trimmed.len() >= 24
        && !trimmed.contains(char::is_whitespace)
        && !trimmed.contains('=')
        && !trimmed.contains(';')
    {
        return format!("SESSDATA={trimmed}");
    }

    pairs
        .into_iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("; ")
}

/// Merges optional user cookie with bootstrapped `buvid3`/`buvid4`/`b_nut` cleanly without duplicating keys.
fn merge_cookies_with_buvid(user_cookie: Option<&str>, buvid: Option<&CachedBuvid>) -> String {
    let mut ordered: Vec<(String, String)> = Vec::new();
    let mut upsert = |k: &str, v: &str, overwrite: bool| {
        let kt = k.trim();
        let vt = v.trim();
        if kt.is_empty() || vt.is_empty() || is_cookie_attribute_key(kt) {
            return;
        }
        if let Some(slot) = ordered
            .iter_mut()
            .find(|(ek, _)| ek.eq_ignore_ascii_case(kt))
        {
            if overwrite {
                slot.1 = vt.to_string();
            }
        } else {
            ordered.push((kt.to_string(), vt.to_string()));
        }
    };

    if let Some(raw) = user_cookie.map(str::trim).filter(|s| !s.is_empty()) {
        let norm = normalize_bili_cookie(raw);
        let source = if norm.is_empty() { raw } else { norm.as_str() };
        for seg in source.split(';') {
            if let Some((k, v)) = seg.trim().split_once('=') {
                upsert(k, v, true);
            }
        }
    }

    if let Some(b) = buvid {
        upsert("buvid3", &b.buvid3, false);
        upsert("buvid4", &b.buvid4, false);
        upsert("b_nut", &b.b_nut, false);
    }

    ordered
        .into_iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("; ")
}

/// Extracts filename stem from a WBI `img_url` or `sub_url`, e.g.
/// `"https://i0.hdslb.com/bfs/wbi/7cd084941338484aae1ad9425b84077c.png"` -> `"7cd084941338484aae1ad9425b84077c"`.
pub fn extract_wbi_key_stem(url: &str) -> String {
    let without_query = url.split('?').next().unwrap_or(url).trim();
    let file = without_query.rsplit('/').next().unwrap_or(without_query);
    file.split('.').next().unwrap_or(file).trim().to_string()
}

/// Computes the 32-character WBI `mixin_key` from `img_key` and `sub_key` using `MIXIN_KEY_ENC_TAB`.
pub fn compute_wbi_mixin_key(img_key: &str, sub_key: &str) -> String {
    let orig = format!("{img_key}{sub_key}");
    let bytes = orig.as_bytes();
    MIXIN_KEY_ENC_TAB
        .iter()
        .filter_map(|&idx| bytes.get(idx).map(|&b| b as char))
        .take(32)
        .collect()
}

fn filter_wbi_value(raw: &str) -> String {
    raw.chars()
        .filter(|c| !matches!(c, '!' | '\'' | '(' | ')' | '*'))
        .collect()
}

/// Deterministic WBI query signer: appends `wts`, sorts parameters by key, strips `!'()*` from
/// values, RFC 3986 percent-encodes (` ` -> `%20`), computes `w_rid = md5(query + mixin_key)`,
/// appends `w_rid` to `params`, and returns the final encoded query string.
pub fn sign_wbi_params_with_key(
    params: &mut Vec<(String, String)>,
    mixin_key: &str,
    wts: u64,
) -> String {
    params.retain(|(k, _)| k != "wts" && k != "w_rid");
    params.push(("wts".to_string(), wts.to_string()));
    params.sort_by(|a, b| a.0.cmp(&b.0));

    let query = params
        .iter()
        .map(|(k, v)| {
            let ek = utf8_percent_encode(k, RFC3986_ENCODE_SET);
            let clean_v = filter_wbi_value(v);
            let ev = utf8_percent_encode(&clean_v, RFC3986_ENCODE_SET);
            format!("{ek}={ev}")
        })
        .collect::<Vec<_>>()
        .join("&");

    let w_rid = md5_hex(format!("{query}{mixin_key}").as_bytes());
    params.push(("w_rid".to_string(), w_rid.clone()));
    format!("{query}&w_rid={w_rid}")
}

/// Signs WBI parameters using the cached WBI `mixin_key` (if already loaded) and current unix time.
/// Async callers should call [`ensure_wbi_mixin_key`] beforehand or use [`bili_get_wbi_json`].
pub fn sign_wbi_params(params: &mut Vec<(String, String)>, mixin_key: &str) -> String {
    sign_wbi_params_with_key(params, mixin_key, now_unix_secs())
}

fn extract_page_param(input: &str) -> Option<u32> {
    PAGE_QUERY_RE
        .captures(input)
        .and_then(|c| c.get(1))
        .and_then(|m| m.as_str().parse::<u32>().ok())
        .filter(|&p| p >= 1)
}

fn extract_ctype_param(input: &str) -> Option<&str> {
    CTYPE_QUERY_RE
        .captures(input)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str())
}

/// Parses direct Bilibili links and IDs pasted into Search:
/// - `https://b23.tv/...` short links (including inside mobile share text)
/// - `space.bilibili.com/{mid}/lists/{id}?type=series` / `channel/seriesdetail?sid={id}` (UP series)
/// - `space.bilibili.com/{mid}/channel/collectiondetail?sid={id}` / `.../lists/{id}` (UP season)
/// - `?ctype=21&fid={id}` (season/collection) vs `?ctype=11&fid={id}` / `?fid={id}` / `ml{id}` (favorite folder)
/// - `BV...` (bare or inside URL, optional `?p=N`)
/// - `av{id}` (bare or inside URL, optional `?p=N`)
/// - `space.bilibili.com/{mid}` / `bilibili.com/space/{mid}` / `uid:{mid}` UP space
pub fn parse_bili_input(raw: &str) -> Option<BiliInputTarget> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    if let Some(m) = SHORT_LINK_RE.find(trimmed) {
        return Some(BiliInputTarget::ShortLink {
            url: m.as_str().to_string(),
        });
    }

    if let Some(caps) = SERIES_URL_RE.captures(trimmed) {
        let mid = caps[1].to_string();
        if let Some(sid) = caps.get(2).or_else(|| caps.get(3)).map(|m| m.as_str()) {
            return Some(BiliInputTarget::Series {
                mid: Some(mid),
                series_id: sid.to_string(),
            });
        }
    }

    if let Some(caps) = SEASON_URL_RE.captures(trimmed) {
        return Some(BiliInputTarget::Season {
            mid: caps[1].to_string(),
            season_id: caps[2].to_string(),
        });
    }

    if let Some(caps) = FAV_FID_RE.captures(trimmed) {
        let id = caps[1].to_string();
        if extract_ctype_param(trimmed) == Some("21") {
            let mid = SPACE_URL_RE
                .captures(trimmed)
                .and_then(|c| c.get(1))
                .map(|m| m.as_str().to_string())
                .unwrap_or_else(|| "0".to_string());
            return Some(BiliInputTarget::Season { mid, season_id: id });
        }
        return Some(BiliInputTarget::Favorite { media_id: id });
    }

    if let Some(caps) = FAV_ML_RE.captures(trimmed) {
        return Some(BiliInputTarget::Favorite {
            media_id: caps[1].to_string(),
        });
    }

    if let Some(caps) = BV_RE.captures(trimmed) {
        let matched = &caps[1];
        // Normalize leading "bv" -> "BV" while preserving case-sensitive base58 suffix
        let bvid = format!("BV{}", &matched[2..]);
        return Some(BiliInputTarget::VideoBv {
            bvid,
            page: extract_page_param(trimmed),
        });
    }

    if let Some(caps) = AV_RE.captures(trimmed) {
        if let Ok(aid) = caps[1].parse::<u64>() {
            if aid > 0 {
                return Some(BiliInputTarget::VideoAv {
                    aid,
                    page: extract_page_param(trimmed),
                });
            }
        }
    }

    if let Some(caps) = SPACE_URL_RE.captures(trimmed) {
        return Some(BiliInputTarget::UpSpace {
            mid: caps[1].to_string(),
        });
    }

    if let Some(caps) = UID_PREFIX_RE.captures(trimmed) {
        return Some(BiliInputTarget::UpSpace {
            mid: caps[1].to_string(),
        });
    }

    // Fallback for direct IDs or URLs pasted with stray internal whitespace (e.g. "BV1xx 411c 7mD",
    // "av 170001", "ml 987654", "uid: 45678901", "https://www.bilibili.com/video/BV1xx411c7mD ?p=2").
    // Only triggers when the ENTIRE compacted string is a canonical direct target so normal text
    // like "have a nice sleep 2026" is never misparsed.
    if trimmed.chars().any(char::is_whitespace) {
        let compact = compact_bili_search_query(trimmed);
        if !compact.is_empty() && compact != trimmed {
            let is_pure_bv = compact.len() == 12
                && strip_prefix_ignore_ascii_case(&compact, b"bv")
                    .is_some_and(|r| r.bytes().all(|b| b.is_ascii_alphanumeric()));
            let is_pure_av = strip_prefix_ignore_ascii_case(&compact, b"av")
                .is_some_and(|r| !r.is_empty() && r.bytes().all(|b| b.is_ascii_digit()));
            let is_pure_ml = strip_prefix_ignore_ascii_case(&compact, b"ml")
                .is_some_and(|r| !r.is_empty() && r.bytes().all(|b| b.is_ascii_digit()));
            let is_pure_uid = strip_prefix_ignore_ascii_case(&compact, b"uid")
                .or_else(|| strip_prefix_ignore_ascii_case(&compact, b"mid"))
                .and_then(|r| r.strip_prefix(':').or_else(|| r.strip_prefix('：')))
                .is_some_and(|r| !r.is_empty() && r.bytes().all(|b| b.is_ascii_digit()));
            let is_bili_url = strip_prefix_ignore_ascii_case(&compact, b"http://").is_some()
                || strip_prefix_ignore_ascii_case(&compact, b"https://").is_some();
            if is_pure_bv || is_pure_av || is_pure_ml || is_pure_uid || is_bili_url {
                return parse_bili_input(&compact);
            }
        }
    }

    None
}

// ============================================================================
// Anti-Bot Bootstrap (buvid3/buvid4), UTC+8 WBI Cache, CID Cache & HTTP Helpers
// ============================================================================

fn lookup_cached_cid(bvid: &str) -> Option<u64> {
    let guard = CID_CACHE.read().ok()?;
    let &(cid, ts) = guard.get(bvid)?;
    (cid > 0 && ts.elapsed() < CID_CACHE_TTL).then_some(cid)
}

fn store_cached_cid(bvid: &str, cid: u64) {
    if bvid.is_empty() || cid == 0 {
        return;
    }
    if let Ok(mut guard) = CID_CACHE.write() {
        if guard.len() >= CID_CACHE_MAX_ENTRIES {
            let now = Instant::now();
            guard.retain(|_, (_, ts)| now.saturating_duration_since(*ts) < CID_CACHE_TTL);
            if guard.len() >= CID_CACHE_MAX_ENTRIES {
                guard.clear();
            }
        }
        guard.insert(bvid.to_string(), (cid, Instant::now()));
    }
}

async fn ensure_buvid() -> Option<CachedBuvid> {
    if let Ok(guard) = BUVID_CACHE.read() {
        if let Some(c) = guard.as_ref() {
            if c.fetched_at.elapsed() < BUVID_CACHE_TTL {
                return Some(c.clone());
            }
        }
    }

    let _lock = BUVID_FETCH_LOCK.lock().await;
    if let Ok(guard) = BUVID_CACHE.read() {
        if let Some(c) = guard.as_ref() {
            if c.fetched_at.elapsed() < BUVID_CACHE_TTL {
                return Some(c.clone());
            }
        }
    }

    let resp = BILI_HTTP
        .get("https://api.bilibili.com/x/frontend/finger/spi")
        .header("Referer", BILI_REFERER)
        .header("Origin", BILI_ORIGIN)
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let json = resp.json::<Value>().await.ok()?;
    let b3 = json
        .pointer("/data/b_3")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();
    let b4 = json
        .pointer("/data/b_4")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();
    if b3.is_empty() {
        return None;
    }
    let cached = CachedBuvid {
        buvid3: b3,
        buvid4: b4,
        b_nut: now_unix_secs().to_string(),
        fetched_at: Instant::now(),
    };
    if let Ok(mut guard) = BUVID_CACHE.write() {
        *guard = Some(cached.clone());
    }
    Some(cached)
}

fn cache_wbi_from_nav_json(json: &Value) -> Option<String> {
    let img_url = json.pointer("/data/wbi_img/img_url").and_then(Value::as_str)?;
    let sub_url = json.pointer("/data/wbi_img/sub_url").and_then(Value::as_str)?;
    let img_key = extract_wbi_key_stem(img_url);
    let sub_key = extract_wbi_key_stem(sub_url);
    if img_key.is_empty() || sub_key.is_empty() {
        return None;
    }
    let mixin = compute_wbi_mixin_key(&img_key, &sub_key);
    if mixin.len() < 16 {
        return None;
    }
    if let Ok(mut guard) = WBI_KEY_CACHE.write() {
        *guard = Some(CachedWbiKey {
            mixin_key: mixin.clone(),
            cst_day: current_cst_day(),
            fetched_at: Instant::now(),
        });
    }
    Some(mixin)
}

async fn ensure_wbi_mixin_key(cookie: Option<&str>, force_refresh: bool) -> Result<String, String> {
    let today_cst = current_cst_day();
    if !force_refresh {
        if let Ok(guard) = WBI_KEY_CACHE.read() {
            if let Some(c) = guard.as_ref() {
                if c.cst_day == today_cst && c.fetched_at.elapsed() < WBI_CACHE_TTL {
                    return Ok(c.mixin_key.clone());
                }
            }
        }
    }

    let _lock = WBI_FETCH_LOCK.lock().await;
    if !force_refresh {
        if let Ok(guard) = WBI_KEY_CACHE.read() {
            if let Some(c) = guard.as_ref() {
                if c.cst_day == today_cst && c.fetched_at.elapsed() < WBI_CACHE_TTL {
                    return Ok(c.mixin_key.clone());
                }
            }
        }
    }

    let buvid = ensure_buvid().await;
    let cookie_hdr = merge_cookies_with_buvid(cookie, buvid.as_ref());
    let mut req = BILI_HTTP
        .get("https://api.bilibili.com/x/web-interface/nav")
        .header("Referer", BILI_REFERER)
        .header("Origin", BILI_ORIGIN);
    if !cookie_hdr.is_empty() {
        req = req.header("Cookie", cookie_hdr);
    }
    let resp = req
        .send()
        .await
        .map_err(|e| format!("获取 B 站 WBI 密钥失败: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("B 站 nav 接口 HTTP {}", resp.status().as_u16()));
    }
    let json = resp
        .json::<Value>()
        .await
        .map_err(|e| format!("解析 B 站 nav 响应失败: {e}"))?;
    // Note: even when unauthenticated (`code == -101`), `data.wbi_img` is present and valid!
    cache_wbi_from_nav_json(&json)
        .ok_or_else(|| "未能从 B 站 nav 接口提取 WBI 签名密钥".to_string())
}

async fn bili_get_json(url: &str, cookie: Option<&str>) -> Result<Value, String> {
    let buvid = ensure_buvid().await;
    let cookie_hdr = merge_cookies_with_buvid(cookie, buvid.as_ref());
    let mut req = BILI_HTTP
        .get(url)
        .header("Referer", BILI_REFERER)
        .header("Origin", BILI_ORIGIN)
        .header("Accept", "application/json, text/plain, */*")
        .header("Accept-Language", "zh-CN,zh;q=0.9,en;q=0.8");
    if !cookie_hdr.is_empty() {
        req = req.header("Cookie", cookie_hdr);
    }
    let resp = req
        .send()
        .await
        .map_err(|e| format!("B 站请求失败: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("B 站接口 HTTP {}", resp.status().as_u16()));
    }
    resp.json::<Value>()
        .await
        .map_err(|e| format!("B 站 JSON 解析失败: {e}"))
}

async fn bili_post_csrf_json(
    url: &str,
    params: &[(&str, String)],
    cookie: &str,
) -> Result<Value, String> {
    let norm = normalize_bili_cookie(cookie);
    if !has_sessdata_cookie(&norm) {
        return Err("需要登录 B 站账号后才能执行该操作".to_string());
    }
    let csrf = extract_csrf_from_cookie(&norm)
        .ok_or_else(|| "B 站 Cookie 缺少 bili_jct (CSRF Token)，请重新扫码登录".to_string())?;
    let buvid = ensure_buvid().await;
    let cookie_hdr = merge_cookies_with_buvid(Some(&norm), buvid.as_ref());

    let mut form_pairs: Vec<(String, String)> = params
        .iter()
        .map(|(k, v)| ((*k).to_string(), v.clone()))
        .collect();
    form_pairs.retain(|(k, _)| k != "csrf");
    form_pairs.push(("csrf".to_string(), csrf));

    let resp = BILI_HTTP
        .post(url)
        .header("Referer", BILI_REFERER)
        .header("Origin", BILI_ORIGIN)
        .header("Accept", "application/json, text/plain, */*")
        .header("Accept-Language", "zh-CN,zh;q=0.9,en;q=0.8")
        .header("Cookie", cookie_hdr)
        .form(&form_pairs)
        .send()
        .await
        .map_err(|e| format!("B 站提交请求失败: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("B 站提交接口 HTTP {}", resp.status().as_u16()));
    }
    resp.json::<Value>()
        .await
        .map_err(|e| format!("B 站响应 JSON 解析失败: {e}"))
}

async fn bili_get_wbi_json(
    base_url: &str,
    params: &[(&str, String)],
    cookie: Option<&str>,
) -> Result<Value, String> {
    for attempt in 0..2 {
        let mixin_key = ensure_wbi_mixin_key(cookie, attempt == 1).await?;
        let mut owned: Vec<(String, String)> = params
            .iter()
            .map(|(k, v)| ((*k).to_string(), v.clone()))
            .collect();
        let query = sign_wbi_params(&mut owned, &mixin_key);
        let full_url = format!("{base_url}?{query}");
        let json = bili_get_json(&full_url, cookie).await?;
        let code = json.get("code").and_then(Value::as_i64).unwrap_or(0);
        if (code == -352 || code == -403) && attempt == 0 {
            continue;
        }
        if code == -799 && attempt == 0 {
            tokio::time::sleep(Duration::from_millis(280)).await;
            continue;
        }
        return Ok(json);
    }
    Err("B 站 WBI 签名请求失败".to_string())
}

pub(crate) async fn get_json_public(url: &str, cookie: Option<&str>) -> Result<Value, String> {
    bili_get_json(url, cookie).await
}

pub(crate) async fn get_wbi_json_public(
    base_url: &str,
    params: &[(&str, String)],
    cookie: Option<&str>,
) -> Result<Value, String> {
    bili_get_wbi_json(base_url, params, cookie).await
}

// ============================================================================
// QR Code Login & Account Verification
// ============================================================================

pub async fn generate_qr_login() -> Result<NetEaseQrState, String> {
    let json = bili_get_json(
        "https://passport.bilibili.com/x/passport-login/web/qrcode/generate",
        None,
    )
    .await?;
    let code = json.get("code").and_then(Value::as_i64).unwrap_or(-1);
    if code != 0 {
        let msg = json
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("未知错误");
        return Err(format!("获取 B 站登录二维码失败 ({code}): {msg}"));
    }
    let url = json
        .pointer("/data/url")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "B 站二维码 URL 为空".to_string())?
        .to_string();
    let qrcode_key = json
        .pointer("/data/qrcode_key")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "B 站 qrcode_key 为空".to_string())?
        .to_string();

    let qr = QrCode::new(url.as_bytes()).map_err(|e| format!("生成 B 站二维码矩阵失败: {e}"))?;
    let w = qr.width();
    let mut modules = Vec::with_capacity(w * w);
    for y in 0..w {
        for x in 0..w {
            modules.push(qr[(x, y)] == QrColor::Dark);
        }
    }

    Ok(NetEaseQrState {
        unikey: qrcode_key,
        qr_url: url,
        qr_width: w,
        qr_modules: modules,
        status_code: 86101,
        status_text: "请使用哔哩哔哩 App 扫码登录".to_string(),
    })
}

pub async fn poll_qr_login(qrcode_key: &str) -> Result<BiliQrPollResult, String> {
    let clean_key = qrcode_key.trim();
    if clean_key.is_empty() {
        return Err("无效的 B 站二维码 Key".to_string());
    }
    let encoded_key = utf8_percent_encode(clean_key, RFC3986_ENCODE_SET);
    let url = format!(
        "https://passport.bilibili.com/x/passport-login/web/qrcode/poll?qrcode_key={encoded_key}"
    );
    let buvid = ensure_buvid().await;
    let cookie_hdr = merge_cookies_with_buvid(None, buvid.as_ref());
    let mut req = BILI_HTTP
        .get(&url)
        .header("Referer", BILI_REFERER)
        .header("Origin", BILI_ORIGIN);
    if !cookie_hdr.is_empty() {
        req = req.header("Cookie", cookie_hdr);
    }
    let resp = req
        .send()
        .await
        .map_err(|e| format!("轮询 B 站扫码状态失败: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("B 站扫码轮询 HTTP {}", resp.status().as_u16()));
    }

    let mut cookie_lines = Vec::new();
    for val in resp.headers().get_all(reqwest::header::SET_COOKIE) {
        if let Ok(s) = val.to_str() {
            cookie_lines.push(format!("Set-Cookie: {s}"));
        }
    }

    let json = resp
        .json::<Value>()
        .await
        .map_err(|e| format!("解析 B 站扫码响应失败: {e}"))?;

    let poll_code = json
        .pointer("/data/code")
        .and_then(Value::as_i64)
        .unwrap_or_else(|| json.get("code").and_then(Value::as_i64).unwrap_or(86101));

    // Fallback: Bilibili also embeds auth tokens in `data.url` query parameters on code == 0
    if poll_code == 0 {
        if let Some(cross_url) = json.pointer("/data/url").and_then(Value::as_str) {
            if let Ok(parsed) = url::Url::parse(cross_url) {
                for (k, v) in parsed.query_pairs() {
                    if let Some(ck) = canonical_bili_cookie_key(&k) {
                        cookie_lines.push(format!("{ck}={v}"));
                    }
                }
            }
        }
    }

    let normalized = normalize_bili_cookie(&cookie_lines.join("\n"));
    let cookie = if poll_code == 0 && has_sessdata_cookie(&normalized) {
        Some(normalized)
    } else {
        None
    };

    let message = match poll_code {
        0 => "登录成功！正在同步 B 站账号与收藏夹...".to_string(),
        86101 => "请使用哔哩哔哩 App 扫码登录".to_string(),
        86090 => "已扫码，请在手机端确认登录".to_string(),
        86038 => "二维码已过期，请点击刷新".to_string(),
        _ => json
            .pointer("/data/message")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("等待扫码响应...")
            .to_string(),
    };

    Ok(BiliQrPollResult {
        code: poll_code,
        message,
        cookie,
    })
}

pub async fn verify_account(cookie: &str) -> Result<BiliAccountInfo, String> {
    let norm = normalize_bili_cookie(cookie);
    if !has_sessdata_cookie(&norm) {
        return Ok(BiliAccountInfo {
            logged_in: false,
            message: "未登录 B 站账号（免登录可正常收听纯音频流；登录大会员可解锁无损 FLAC / 杜比与个人收藏夹）".to_string(),
            ..Default::default()
        });
    }

    let json = bili_get_json("https://api.bilibili.com/x/web-interface/nav", Some(&norm)).await?;
    let _ = cache_wbi_from_nav_json(&json);

    let data = json.get("data").unwrap_or(&Value::Null);
    let is_login = data
        .get("isLogin")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let uid = data.get("mid").and_then(Value::as_u64).unwrap_or(0);

    if is_login && uid > 0 {
        let nickname = data
            .get("uname")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("B 站用户")
            .to_string();
        let is_vip = data
            .get("vipStatus")
            .and_then(Value::as_i64)
            .or_else(|| data.pointer("/vip/status").and_then(Value::as_i64))
            .unwrap_or(0)
            == 1;
        let vip_label = data
            .pointer("/vip_label/text")
            .and_then(Value::as_str)
            .or_else(|| data.pointer("/vip/label/text").and_then(Value::as_str))
            .filter(|s| !s.trim().is_empty())
            .map(|s| s.trim().to_string())
            .unwrap_or_else(|| {
                if is_vip {
                    "大会员".to_string()
                } else {
                    "普通用户".to_string()
                }
            });
        let avatar_url = normalize_bili_cover_url(data.get("face").and_then(Value::as_str));
        let message = format!("已登录：{nickname} · {vip_label} (UID {uid})");

        Ok(BiliAccountInfo {
            logged_in: true,
            uid,
            nickname,
            is_vip,
            vip_label,
            avatar_url,
            message,
        })
    } else {
        Ok(BiliAccountInfo {
            logged_in: false,
            message: "Cookie 已过期或无效，请重新扫码登录或粘贴最新 SESSDATA".to_string(),
            ..Default::default()
        })
    }
}

// ============================================================================
// Video Search, Ranking, Favorites, Home, Browse, Radio
// ============================================================================

fn canonical_bvid(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.len() == 12 {
        if let Some(rest) = strip_prefix_ignore_ascii_case(trimmed, b"bv") {
            if rest.bytes().all(|b| b.is_ascii_alphanumeric()) {
                return format!("BV{rest}");
            }
        }
    }
    trimmed.to_string()
}

fn normalize_hires_scan_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '·' | '•' | '－' | '—' | '–' | '_' => out.push('-'),
            _ => {
                for lc in ch.to_lowercase() {
                    out.push(lc);
                }
            }
        }
    }
    out
}

/// Checks whether `haystack` (already lowercased) contains an ASCII `token` on ASCII word
/// boundaries so English words like `"synthwave"` or `"landscape"` never false-match `"wav"`/`"ape"`,
/// while mixed CJK strings like `"无损FLAC纯享"` or `"Hi-Res无损"` match cleanly.
fn contains_ascii_token(haystack: &str, token: &str) -> bool {
    if token.is_empty() || haystack.len() < token.len() {
        return false;
    }
    let bytes = haystack.as_bytes();
    let mut start = 0usize;
    while let Some(rel) = haystack[start..].find(token) {
        let idx = start + rel;
        let end = idx + token.len();
        let left_ok = idx == 0 || !bytes[idx - 1].is_ascii_alphanumeric();
        let right_ok = end == bytes.len() || !bytes[end].is_ascii_alphanumeric();
        if left_ok && right_ok {
            return true;
        }
        start = idx + 1;
    }
    false
}

fn text_has_hires_marker(norm: &str) -> bool {
    const ASCII_HIRES: &[&str] = &[
        "hi-res",
        "hires",
        "hi res",
        "24bit",
        "24-bit",
        "24 bit",
        "96khz",
        "192khz",
        "88.2khz",
        "176.4khz",
        "dsd",
        "dsd64",
        "dsd128",
    ];
    const CJK_HIRES: &[&str] = &["母带", "高解析", "超高品质"];
    ASCII_HIRES.iter().any(|tok| contains_ascii_token(norm, tok))
        || CJK_HIRES.iter().any(|kw| norm.contains(kw))
}

fn text_has_lossless_marker(norm: &str) -> bool {
    const ASCII_LOSSLESS: &[&str] = &["flac", "alac", "wav", "ape", "lossless"];
    const CJK_LOSSLESS: &[&str] = &["无损"];
    ASCII_LOSSLESS
        .iter()
        .any(|tok| contains_ascii_token(norm, tok))
        || CJK_LOSSLESS.iter().any(|kw| norm.contains(kw))
}

fn text_has_dolby_marker(norm: &str) -> bool {
    const ASCII_DOLBY: &[&str] = &["dolby", "atmos"];
    const CJK_DOLBY: &[&str] = &["杜比", "全景声", "空间音频"];
    ASCII_DOLBY.iter().any(|tok| contains_ascii_token(norm, tok))
        || CJK_DOLBY.iter().any(|kw| norm.contains(kw))
}

/// Classifies a Bilibili music video into [`BiliHiResTier`] using title, description, tags,
/// and whether it was returned by a dedicated Hi-Res music zone query.
pub fn classify_bili_hires_tier(
    title: &str,
    description: &str,
    tags: &[String],
    from_hires_query: bool,
) -> BiliHiResTier {
    let title_norm = normalize_hires_scan_text(title);
    let desc_norm = normalize_hires_scan_text(description);
    let tag_norms: Vec<String> = tags
        .iter()
        .map(|t| normalize_hires_scan_text(t))
        .collect();

    if text_has_hires_marker(&title_norm)
        || tag_norms.iter().any(|t| text_has_hires_marker(t))
        || text_has_hires_marker(&desc_norm)
    {
        return BiliHiResTier::HiRes;
    }

    if text_has_lossless_marker(&title_norm)
        || tag_norms.iter().any(|t| text_has_lossless_marker(t))
        || text_has_lossless_marker(&desc_norm)
        || from_hires_query
    {
        return BiliHiResTier::LosslessFlac;
    }

    BiliHiResTier::Standard
}

/// Infers canonical AM-Light `audio_traits` (`"hi-res-lossless"`, `"lossless"`, `"atmos"`)
/// for a Bilibili video archive so quality pills and playback metadata integrate cleanly.
pub fn infer_bili_audio_traits(
    title: &str,
    description: &str,
    tags: &[String],
    from_hires_query: bool,
) -> Vec<String> {
    let mut traits = Vec::new();
    match classify_bili_hires_tier(title, description, tags, from_hires_query) {
        BiliHiResTier::HiRes => {
            traits.push("hi-res-lossless".to_string());
            traits.push("lossless".to_string());
        }
        BiliHiResTier::LosslessFlac => {
            traits.push("lossless".to_string());
        }
        BiliHiResTier::Standard => {}
    }

    let title_norm = normalize_hires_scan_text(title);
    let desc_norm = normalize_hires_scan_text(description);
    let has_dolby = text_has_dolby_marker(&title_norm)
        || text_has_dolby_marker(&desc_norm)
        || tags
            .iter()
            .any(|t| text_has_dolby_marker(&normalize_hires_scan_text(t)));
    if has_dolby {
        traits.push("atmos".to_string());
    }
    traits
}

/// Maps canonical `audio_traits` to a compact Bilibili card/row badge (`"Hi-Res"`, `"FLAC"`, `"杜比"`).
pub fn bili_audio_badge_from_traits(traits: &[String]) -> Option<&'static str> {
    if traits.iter().any(|t| t == "hi-res-lossless") {
        Some("Hi-Res")
    } else if traits.iter().any(|t| t == "lossless") {
        Some("FLAC")
    } else if traits.iter().any(|t| t == "atmos" || t == "spatial") {
        Some("杜比")
    } else {
        None
    }
}

fn parse_video_tags(v: &Value) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut push_clean = |raw: &str| {
        let clean = strip_html_and_unescape(raw);
        if !clean.is_empty() && seen.insert(clean.to_lowercase()) {
            out.push(clean);
        }
    };

    if let Some(tag_str) = v.get("tag").and_then(Value::as_str) {
        for part in tag_str.split([',', '，']) {
            push_clean(part);
        }
    }
    if let Some(arr) = v.get("tags").and_then(Value::as_array) {
        for entry in arr {
            if let Some(s) = entry.as_str() {
                push_clean(s);
            } else if let Some(s) = entry
                .get("tag_name")
                .or_else(|| entry.get("name"))
                .and_then(Value::as_str)
            {
                push_clean(s);
            }
        }
    }
    out
}

#[derive(Clone, Debug)]
pub(crate) struct ParsedVideoItem {
    bvid: String,
    cid: Option<u64>,
    title: String,
    author: String,
    description: String,
    artwork_url: Option<String>,
    duration_sec: f64,
    play_count: u64,
    reason: Option<String>,
    tags: Vec<String>,
    typename: String,
    audio_traits: Vec<String>,
}

impl ParsedVideoItem {
    fn to_track(&self) -> AgentTrackInput {
        let id = match self.cid.filter(|&c| c > 0) {
            Some(cid) => format!("bili:{}:{cid}", self.bvid),
            None => format!("bili:{}", self.bvid),
        };
        AgentTrackInput {
            id,
            catalog_id: Some(self.bvid.clone()),
            kind: Some("bili-video".to_string()),
            name: self.title.clone(),
            artist_name: self.author.clone(),
            album_name: self.title.clone(),
            duration_sec: self.duration_sec,
            artwork_url: self.artwork_url.clone(),
            audio_traits: self.audio_traits.clone(),
        }
    }

    fn to_card(&self, badge: Option<&str>) -> BiliCard {
        let eff_badge = self
            .reason
            .as_deref()
            .filter(|s| !s.is_empty())
            .or(badge)
            .or_else(|| bili_audio_badge_from_traits(&self.audio_traits))
            .map(|b| b.to_string());
        BiliCard {
            id: self.bvid.clone(),
            kind: "bili-video".to_string(),
            title: self.title.clone(),
            subtitle: format_video_subtitle(&self.author, self.duration_sec, self.play_count),
            description: self.description.clone(),
            artwork_url: self.artwork_url.clone(),
            badge: eff_badge,
            track_input: Some(self.to_track()),
        }
    }

    fn to_platform_card(&self, badge: Option<&str>) -> PlatformCard {
        let eff_badge = self
            .reason
            .as_deref()
            .filter(|s| !s.is_empty())
            .or(badge)
            .or_else(|| bili_audio_badge_from_traits(&self.audio_traits))
            .map(|b| b.to_string());
        PlatformCard {
            id: self.bvid.clone(),
            kind: "bili-video".to_string(),
            title: self.title.clone(),
            subtitle: format_video_subtitle(&self.author, self.duration_sec, self.play_count),
            description: self.description.clone(),
            artwork_url: self.artwork_url.clone(),
            badge: eff_badge,
            track_input: Some(self.to_track()),
            play_count: (self.play_count > 0).then_some(self.play_count),
            item_count: None,
            motion_video_url: None,
            motion_tall_video_url: None,
        }
    }

    fn to_hires_card(&self, fallback_badge: &str) -> BiliCard {
        let eff_badge = bili_audio_badge_from_traits(&self.audio_traits)
            .unwrap_or(fallback_badge)
            .to_string();
        BiliCard {
            id: self.bvid.clone(),
            kind: "bili-video".to_string(),
            title: self.title.clone(),
            subtitle: format_video_subtitle(&self.author, self.duration_sec, self.play_count),
            description: self.description.clone(),
            artwork_url: self.artwork_url.clone(),
            badge: Some(eff_badge),
            track_input: Some(self.to_track()),
        }
    }

    fn to_hires_platform_card(&self, fallback_badge: &str) -> PlatformCard {
        let eff_badge = bili_audio_badge_from_traits(&self.audio_traits)
            .unwrap_or(fallback_badge)
            .to_string();
        PlatformCard {
            id: self.bvid.clone(),
            kind: "bili-video".to_string(),
            title: self.title.clone(),
            subtitle: format_video_subtitle(&self.author, self.duration_sec, self.play_count),
            description: self.description.clone(),
            artwork_url: self.artwork_url.clone(),
            badge: Some(eff_badge),
            track_input: Some(self.to_track()),
            play_count: (self.play_count > 0).then_some(self.play_count),
            item_count: None,
            motion_video_url: None,
            motion_tall_video_url: None,
        }
    }
}

fn parse_play_count_value(v: Option<&Value>) -> u64 {
    match v {
        Some(Value::Number(n)) => n.as_u64().unwrap_or(0),
        Some(Value::String(s)) => {
            let t = s.trim();
            if let Ok(n) = t.parse::<u64>() {
                return n;
            }
            if let Some(num) = t.strip_suffix('万') {
                if let Ok(f) = num.trim().parse::<f64>() {
                    return (f * 10_000.0).max(0.0).round() as u64;
                }
            }
            if let Some(num) = t.strip_suffix('亿') {
                if let Ok(f) = num.trim().parse::<f64>() {
                    return (f * 100_000_000.0).max(0.0).round() as u64;
                }
            }
            0
        }
        _ => 0,
    }
}

fn parse_search_video_node(v: &Value) -> Option<ParsedVideoItem> {
    // Filter out non-archive entries such as B站课堂 (`type == "ketang"`) which lack playable bvid
    if v.get("type")
        .and_then(Value::as_str)
        .is_some_and(|t| t.eq_ignore_ascii_case("ketang"))
    {
        return None;
    }
    let bvid = canonical_bvid(v.get("bvid").and_then(Value::as_str)?);
    if bvid.is_empty() {
        return None;
    }
    let raw_title = v.get("title").and_then(Value::as_str).unwrap_or_default();
    let title = strip_html_and_unescape(raw_title);
    if title.is_empty() {
        return None;
    }
    let author = strip_html_and_unescape(
        v.get("author")
            .and_then(Value::as_str)
            .unwrap_or("B 站 UP 主"),
    );
    let description = strip_html_and_unescape(
        v.get("description")
            .and_then(Value::as_str)
            .unwrap_or_default(),
    );
    let artwork_url = normalize_bili_cover_url(v.get("pic").and_then(Value::as_str));
    let duration_sec = parse_duration_value(v.get("duration"));
    let play_count = parse_play_count_value(v.get("play"));
    let tags = parse_video_tags(v);
    let typename = strip_html_and_unescape(
        v.get("typename")
            .or_else(|| v.get("tname"))
            .and_then(Value::as_str)
            .unwrap_or_default(),
    );
    let audio_traits = infer_bili_audio_traits(&title, &description, &tags, false);

    Some(ParsedVideoItem {
        bvid,
        cid: None,
        title,
        author,
        description,
        artwork_url,
        duration_sec,
        play_count,
        reason: None,
        tags,
        typename,
        audio_traits,
    })
}

fn parse_ranking_video_node(v: &Value) -> Option<ParsedVideoItem> {
    // Skip non-video feed items (ads, live rooms, bangumi banners) in rcmd feeds
    if let Some(goto) = v.get("goto").and_then(Value::as_str) {
        if !goto.is_empty() && !goto.eq_ignore_ascii_case("av") {
            return None;
        }
    }
    let bvid = canonical_bvid(v.get("bvid").and_then(Value::as_str)?);
    if bvid.is_empty() {
        return None;
    }
    let title = strip_html_and_unescape(v.get("title").and_then(Value::as_str).unwrap_or_default());
    if title.is_empty() {
        return None;
    }
    let cid = v.get("cid").and_then(Value::as_u64).filter(|&c| c > 0);
    if let Some(c) = cid {
        store_cached_cid(&bvid, c);
    }
    let author = strip_html_and_unescape(
        v.pointer("/owner/name")
            .and_then(Value::as_str)
            .unwrap_or("B 站音乐人"),
    );
    let description = strip_html_and_unescape(v.get("desc").and_then(Value::as_str).unwrap_or_default());
    let artwork_url = normalize_bili_cover_url(v.get("pic").and_then(Value::as_str));
    let duration_sec = parse_duration_value(v.get("duration"));
    let play_count = parse_play_count_value(v.pointer("/stat/view"));
    let reason = v
        .pointer("/rcmd_reason/content")
        .and_then(Value::as_str)
        .map(strip_html_and_unescape)
        .filter(|s| !s.is_empty());
    let tags = parse_video_tags(v);
    let typename = strip_html_and_unescape(
        v.get("tname")
            .or_else(|| v.get("tname_v2"))
            .or_else(|| v.get("typename"))
            .and_then(Value::as_str)
            .unwrap_or_default(),
    );
    let audio_traits = infer_bili_audio_traits(&title, &description, &tags, false);

    Some(ParsedVideoItem {
        bvid,
        cid,
        title,
        author,
        description,
        artwork_url,
        duration_sec,
        play_count,
        reason,
        tags,
        typename,
        audio_traits,
    })
}

#[derive(Clone, Debug, Default)]
pub(crate) struct ParsedSearchVideoPage {
    pub items: Vec<ParsedVideoItem>,
    pub page: u32,
    pub page_size: u32,
    pub num_pages: u32,
    pub total_results: u32,
}

fn parse_u32_field(v: Option<&Value>) -> Option<u32> {
    match v? {
        Value::Number(n) => n.as_u64().map(|x| x.min(u32::MAX as u64) as u32),
        Value::String(s) => s.trim().parse::<u32>().ok(),
        _ => None,
    }
}

/// Pure offline parser for `/x/web-interface/wbi/search/type` video responses, extracting
/// deduplicated video items alongside `page`, `page_size`, `numPages`, and `numResults`.
pub(crate) fn parse_search_video_page_response(
    json: &Value,
    requested_page: u32,
    requested_page_size: u32,
) -> Result<ParsedSearchVideoPage, String> {
    let code = json.get("code").and_then(Value::as_i64).unwrap_or(0);
    if code != 0 {
        let msg = json
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("未知错误");
        return Err(format_bili_api_error("B 站视频搜索", code, msg));
    }
    let mut items = Vec::new();
    let mut seen = HashSet::new();
    if let Some(arr) = json.pointer("/data/result").and_then(Value::as_array) {
        for node in arr {
            if let Some(item) = parse_search_video_node(node) {
                if seen.insert(item.bvid.clone()) {
                    items.push(item);
                }
            }
        }
    }
    let page = parse_u32_field(json.pointer("/data/page"))
        .filter(|&p| p > 0)
        .unwrap_or_else(|| requested_page.max(1));
    let page_size = parse_u32_field(json.pointer("/data/pagesize"))
        .or_else(|| parse_u32_field(json.pointer("/data/page_size")))
        .filter(|&ps| ps > 0)
        .unwrap_or_else(|| requested_page_size.clamp(1, 50));
    let raw_total = parse_u32_field(json.pointer("/data/numResults"))
        .or_else(|| parse_u32_field(json.pointer("/data/num_results")))
        .unwrap_or(items.len() as u32);
    let total_results = raw_total.max(items.len() as u32);
    let raw_pages = parse_u32_field(json.pointer("/data/numPages"))
        .or_else(|| parse_u32_field(json.pointer("/data/num_pages")))
        .unwrap_or_else(|| {
            if total_results == 0 {
                0
            } else {
                total_results.div_ceil(page_size.max(1))
            }
        });
    // Bilibili's web search API caps deep pagination at 50 pages / 1000 results.
    let min_pages = if items.is_empty() && total_results == 0 {
        0
    } else {
        page.max(1)
    };
    let num_pages = raw_pages.max(min_pages).min(50);
    Ok(ParsedSearchVideoPage {
        items,
        page,
        page_size,
        num_pages,
        total_results,
    })
}

#[cfg(test)]
fn parse_search_video_response(json: &Value) -> Result<Vec<ParsedVideoItem>, String> {
    parse_search_video_page_response(json, 1, 24).map(|p| p.items)
}

fn parse_ranking_video_response(
    json: &Value,
    list_pointer: &str,
    limit: usize,
) -> Vec<ParsedVideoItem> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    if let Some(arr) = json.pointer(list_pointer).and_then(Value::as_array) {
        for node in arr.iter().take(limit) {
            if let Some(item) = parse_ranking_video_node(node) {
                if seen.insert(item.bvid.clone()) {
                    out.push(item);
                }
            }
        }
    }
    out
}

fn parse_search_user_node(v: &Value) -> Option<BiliCard> {
    let mid = v.get("mid").and_then(Value::as_u64).filter(|&m| m > 0)?;
    let uname = strip_html_and_unescape(v.get("uname").and_then(Value::as_str).unwrap_or_default());
    if uname.is_empty() {
        return None;
    }
    let sign = strip_html_and_unescape(v.get("usign").and_then(Value::as_str).unwrap_or_default());
    let fans = v.get("fans").and_then(Value::as_u64).unwrap_or(0);
    let videos = v.get("videos").and_then(Value::as_u64).unwrap_or(0);
    let face = normalize_bili_cover_url(v.get("upic").and_then(Value::as_str));
    let mut sub_parts = Vec::new();
    if fans > 0 {
        sub_parts.push(format!("{} 粉丝", format_play_count(fans).replace("播放", "")));
    }
    if videos > 0 {
        sub_parts.push(format!("{videos} 投稿"));
    }
    let subtitle = if sub_parts.is_empty() {
        format!("UID {mid} · B 站 UP 主")
    } else {
        sub_parts.join(" · ")
    };

    Some(BiliCard {
        id: mid.to_string(),
        kind: "bili-up".to_string(),
        title: uname,
        subtitle,
        description: sign,
        artwork_url: face,
        badge: Some("UP主".to_string()),
        track_input: None,
    })
}

async fn search_videos_wbi_page(
    keyword: &str,
    tids: Option<u32>,
    order: &str,
    page: u32,
    page_size: u32,
    cookie: Option<&str>,
) -> Result<ParsedSearchVideoPage, String> {
    let clean_kw = keyword.trim();
    if clean_kw.is_empty() {
        return Ok(ParsedSearchVideoPage::default());
    }
    let req_page = page.max(1);
    let req_size = page_size.clamp(1, 50);
    let mut params = vec![
        ("search_type", "video".to_string()),
        ("keyword", clean_kw.to_string()),
        ("page", req_page.to_string()),
        ("page_size", req_size.to_string()),
        ("order", order.to_string()),
    ];
    if let Some(tid) = tids.filter(|&t| t > 0) {
        params.push(("tids", tid.to_string()));
    }
    let json = bili_get_wbi_json(
        "https://api.bilibili.com/x/web-interface/wbi/search/type",
        &params,
        cookie,
    )
    .await?;
    parse_search_video_page_response(&json, req_page, req_size)
}

async fn search_videos_wbi_ex(
    keyword: &str,
    tids: Option<u32>,
    order: &str,
    page: u32,
    page_size: u32,
    cookie: Option<&str>,
) -> Result<Vec<ParsedVideoItem>, String> {
    search_videos_wbi_page(keyword, tids, order, page, page_size, cookie)
        .await
        .map(|p| p.items)
}

async fn search_videos_wbi(
    keyword: &str,
    page: u32,
    page_size: u32,
    cookie: Option<&str>,
) -> Result<Vec<ParsedVideoItem>, String> {
    search_videos_wbi_ex(keyword, None, "totalrank", page, page_size, cookie).await
}

async fn search_users_wbi(
    keyword: &str,
    page: u32,
    page_size: u32,
    cookie: Option<&str>,
) -> Result<Vec<BiliCard>, String> {
    let clean_kw = keyword.trim();
    if clean_kw.is_empty() {
        return Ok(Vec::new());
    }
    let params = [
        ("search_type", "bili_user".to_string()),
        ("keyword", clean_kw.to_string()),
        ("page", page.max(1).to_string()),
        ("page_size", page_size.clamp(1, 30).to_string()),
    ];
    let json = bili_get_wbi_json(
        "https://api.bilibili.com/x/web-interface/wbi/search/type",
        &params,
        cookie,
    )
    .await?;
    let code = json.get("code").and_then(Value::as_i64).unwrap_or(0);
    if code != 0 {
        let msg = json
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("未知错误");
        return Err(format_bili_api_error("B 站 UP 主搜索", code, msg));
    }

    let mut out = Vec::new();
    let mut seen = HashSet::new();
    if let Some(arr) = json.pointer("/data/result").and_then(Value::as_array) {
        for node in arr {
            if let Some(card) = parse_search_user_node(node) {
                if seen.insert(card.id.clone()) {
                    out.push(card);
                }
            }
        }
    }
    Ok(out)
}

/// Resolves a Bilibili UP host `(mid, uname)` by name via `search_type=bili_user` with exact-match priority.
pub async fn resolve_up_by_name(
    name: &str,
    cookie: Option<&str>,
) -> Result<Option<(String, String)>, String> {
    let clean = name.trim();
    if clean.is_empty() {
        return Ok(None);
    }
    let users = search_users_wbi(clean, 1, 8, cookie).await?;
    if users.is_empty() {
        return Ok(None);
    }
    let lower = clean.to_lowercase();
    if let Some(exact) = users.iter().find(|u| u.title.trim().to_lowercase() == lower) {
        return Ok(Some((exact.id.clone(), exact.title.clone())));
    }
    Ok(users.into_iter().next().map(|u| (u.id, u.title)))
}

/// Fetches Bilibili trending search keywords from `/x/web-interface/search/square`.
pub async fn fetch_hot_searches(cookie: Option<&str>) -> Result<Vec<BiliHotSearchItem>, String> {
    let json = bili_get_json(
        "https://api.bilibili.com/x/web-interface/search/square?limit=12",
        cookie,
    )
    .await?;
    let code = json.get("code").and_then(Value::as_i64).unwrap_or(0);
    if code != 0 {
        let msg = json.get("message").and_then(Value::as_str).unwrap_or("未知错误");
        return Err(format_bili_api_error("获取 B 站热搜", code, msg));
    }
    let mut out = Vec::new();
    if let Some(arr) = json.pointer("/data/trending/list").and_then(Value::as_array) {
        for node in arr {
            let kw = node
                .get("keyword")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or_default();
            if kw.is_empty() {
                continue;
            }
            let show = node
                .get("show_name")
                .and_then(Value::as_str)
                .map(strip_html_and_unescape)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| kw.to_string());
            out.push(BiliHotSearchItem {
                keyword: kw.to_string(),
                show_name: show,
            });
        }
    }
    Ok(out)
}

/// Fetches real-time Bilibili search suggestions from `s.search.bilibili.com/main/suggest`.
pub async fn fetch_search_suggestions(
    term: &str,
    cookie: Option<&str>,
) -> Result<Vec<String>, String> {
    let clean = term.trim();
    if clean.is_empty() {
        return Ok(Vec::new());
    }
    let encoded = utf8_percent_encode(clean, RFC3986_ENCODE_SET);
    let uid_suffix = cookie
        .and_then(|c| extract_uid_from_cookie(&normalize_bili_cookie(c)))
        .map(|uid| format!("&userid={uid}"))
        .unwrap_or_default();
    let url = format!("https://s.search.bilibili.com/main/suggest?main_ver=v1&term={encoded}{uid_suffix}");
    let resp = BILI_HTTP
        .get(&url)
        .header("Referer", BILI_REFERER)
        .header("Accept", "application/json, text/plain, */*")
        .send()
        .await
        .map_err(|e| format!("获取 B 站搜索建议失败: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("B 站搜索建议 HTTP {}", resp.status().as_u16()));
    }
    let json = resp
        .json::<Value>()
        .await
        .map_err(|e| format!("解析 B 站搜索建议失败: {e}"))?;
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    if let Some(arr) = json.pointer("/result/tag").and_then(Value::as_array) {
        for item in arr {
            let val = item
                .get("value")
                .or_else(|| item.get("term"))
                .or_else(|| item.get("name"))
                .and_then(Value::as_str)
                .map(strip_html_and_unescape)
                .unwrap_or_default();
            if !val.is_empty() && seen.insert(val.clone()) {
                out.push(val);
            }
        }
    }
    Ok(out)
}

async fn fetch_home_rcmd_feed(cookie: Option<&str>) -> Result<Vec<ParsedVideoItem>, String> {
    let params = [
        ("ps", "14".to_string()),
        ("fresh_type", "4".to_string()),
        ("feed_version", "V8".to_string()),
        ("fresh_idx", "1".to_string()),
        ("fresh_idx_1h", "1".to_string()),
        ("brush", "1".to_string()),
        ("fetch_row", "1".to_string()),
        ("homepage_ver", "1".to_string()),
    ];
    let json = bili_get_wbi_json(
        "https://api.bilibili.com/x/web-interface/wbi/index/top/feed/rcmd",
        &params,
        cookie,
    )
    .await?;
    let code = json.get("code").and_then(Value::as_i64).unwrap_or(-1);
    if code != 0 {
        let msg = json.get("message").and_then(Value::as_str).unwrap_or("未知错误");
        return Err(format_bili_api_error("获取 B 站首页推荐", code, msg));
    }
    Ok(parse_ranking_video_response(&json, "/data/item", usize::MAX))
}

async fn fetch_ranking_by_rid(
    rid: u32,
    limit: usize,
    cookie: Option<&str>,
) -> Result<Vec<ParsedVideoItem>, String> {
    let params = [("rid", rid.to_string()), ("type", "all".to_string())];
    let json = match bili_get_wbi_json(
        "https://api.bilibili.com/x/web-interface/ranking/v2",
        &params,
        cookie,
    )
    .await
    {
        Ok(v) if v.get("code").and_then(Value::as_i64) == Some(0) => v,
        _ => {
            bili_get_json(
                &format!("https://api.bilibili.com/x/web-interface/ranking/v2?rid={rid}&type=all"),
                cookie,
            )
            .await?
        }
    };
    Ok(parse_ranking_video_response(&json, "/data/list", limit))
}

async fn fetch_music_ranking(cookie: Option<&str>) -> Result<Vec<ParsedVideoItem>, String> {
    fetch_ranking_by_rid(3, 20, cookie).await
}

async fn fetch_music_region_dynamic(
    rid: u32,
    ps: u32,
    cookie: Option<&str>,
) -> Result<Vec<ParsedVideoItem>, String> {
    let url = format!(
        "https://api.bilibili.com/x/web-interface/dynamic/region?rid={rid}&ps={}",
        ps.clamp(1, 50)
    );
    let json = bili_get_json(&url, cookie).await?;
    let code = json.get("code").and_then(Value::as_i64).unwrap_or(-1);
    if code != 0 {
        let msg = json.get("message").and_then(Value::as_str).unwrap_or("未知错误");
        return Err(format_bili_api_error("获取 B 站音乐区动态", code, msg));
    }
    Ok(parse_ranking_video_response(&json, "/data/archives", usize::MAX))
}

async fn fetch_popular_videos(
    pn: u32,
    ps: u32,
    cookie: Option<&str>,
) -> Result<Vec<ParsedVideoItem>, String> {
    let url = format!(
        "https://api.bilibili.com/x/web-interface/popular?pn={}&ps={}",
        pn.max(1),
        ps.clamp(1, 50)
    );
    let json = bili_get_json(&url, cookie).await?;
    let code = json.get("code").and_then(Value::as_i64).unwrap_or(-1);
    if code != 0 {
        let msg = json.get("message").and_then(Value::as_str).unwrap_or("未知错误");
        return Err(format_bili_api_error("获取 B 站热门内容", code, msg));
    }
    Ok(parse_ranking_video_response(&json, "/data/list", usize::MAX))
}

async fn fetch_dynamic_video_feed(cookie: &str) -> Result<Vec<ParsedVideoItem>, String> {
    let norm = normalize_bili_cookie(cookie);
    if !has_sessdata_cookie(&norm) {
        return Ok(Vec::new());
    }
    let json = bili_get_json(
        "https://api.bilibili.com/x/polymer/web-dynamic/v1/feed/all?type=video&page=1",
        Some(&norm),
    )
    .await?;
    let code = json.get("code").and_then(Value::as_i64).unwrap_or(-1);
    if code != 0 {
        let msg = json.get("message").and_then(Value::as_str).unwrap_or("未知错误");
        return Err(format_bili_api_error("获取关注 UP 主动态", code, msg));
    }
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    if let Some(items) = json.pointer("/data/items").and_then(Value::as_array) {
        for node in items {
            let Some(archive) = node
                .pointer("/modules/module_dynamic/major/archive")
                .filter(|v| v.is_object())
            else {
                continue;
            };
            let bvid = archive
                .get("bvid")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim()
                .to_string();
            let title = strip_html_and_unescape(
                archive
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or_default(),
            );
            if bvid.is_empty() || title.is_empty() || !seen.insert(bvid.clone()) {
                continue;
            }
            let author = strip_html_and_unescape(
                node.pointer("/modules/module_author/name")
                    .and_then(Value::as_str)
                    .unwrap_or("关注的 UP 主"),
            );
            let artwork_url = normalize_bili_cover_url(archive.get("cover").and_then(Value::as_str));
            let duration_sec = parse_duration_value(archive.get("duration_text"));
            let play_count = parse_play_count_value(archive.pointer("/stat/play"));
            let description = strip_html_and_unescape(
                archive.get("desc").and_then(Value::as_str).unwrap_or_default(),
            );
            let audio_traits = infer_bili_audio_traits(&title, &description, &[], false);
            out.push(ParsedVideoItem {
                bvid: canonical_bvid(&bvid),
                cid: None,
                title,
                author,
                description,
                artwork_url,
                duration_sec,
                play_count,
                reason: Some("动态更新".to_string()),
                tags: Vec::new(),
                typename: String::new(),
                audio_traits,
            });
        }
    }
    Ok(out)
}

async fn resolve_uid_from_cookie_or_nav(norm_cookie: &str) -> Result<Option<u64>, String> {
    if let Some(id) = extract_uid_from_cookie(norm_cookie) {
        return Ok(Some(id));
    }
    let info = verify_account(norm_cookie).await?;
    Ok((info.logged_in && info.uid > 0).then_some(info.uid))
}

fn parse_history_cursor_entry(node: &Value) -> Option<PlayHistoryEntry> {
    let hist = node.get("history").filter(|v| v.is_object());
    let business = hist
        .and_then(|h| h.get("business"))
        .and_then(Value::as_str)
        .unwrap_or("archive");
    if !business.is_empty() && business != "archive" {
        return None;
    }
    let bvid = hist
        .and_then(|h| h.get("bvid"))
        .or_else(|| node.get("bvid"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();
    if bvid.is_empty() {
        return None;
    }
    let title = strip_html_and_unescape(node.get("title").and_then(Value::as_str).unwrap_or_default());
    if title.is_empty() {
        return None;
    }
    let cid = hist
        .and_then(|h| h.get("cid"))
        .or_else(|| node.get("cid"))
        .and_then(Value::as_u64)
        .filter(|&c| c > 0);
    let page_num = hist
        .and_then(|h| h.get("page"))
        .or_else(|| node.pointer("/page/page"))
        .and_then(Value::as_u64)
        .unwrap_or(1);
    if page_num == 1 {
        if let Some(c) = cid {
            store_cached_cid(&bvid, c);
        }
    }
    let total_pages = node.get("videos").and_then(Value::as_u64).unwrap_or(1);
    let part = hist
        .and_then(|h| h.get("part"))
        .and_then(Value::as_str)
        .map(strip_html_and_unescape)
        .unwrap_or_default();
    let author = strip_html_and_unescape(
        node.get("author_name")
            .or_else(|| node.pointer("/owner/name"))
            .and_then(Value::as_str)
            .unwrap_or("B 站 UP 主"),
    );
    let cover = normalize_bili_cover_url(
        node.get("cover")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .or_else(|| node.pointer("/covers/0").and_then(Value::as_str))
            .or_else(|| node.get("pic").and_then(Value::as_str)),
    );
    let duration_sec = parse_duration_value(node.get("duration"));
    let view_at = node.get("view_at").and_then(Value::as_u64).filter(|&t| t > 0);
    let raw_progress = node.get("progress").and_then(Value::as_i64);
    let (progress_sec, subtitle_badge) = match raw_progress {
        Some(-1) => (
            (duration_sec > 0.0).then_some(duration_sec),
            Some("已播完".to_string()),
        ),
        Some(sec) if sec > 0 => {
            let f = sec as f64;
            let dur_str = format_duration_brief(f);
            let badge = if total_pages > 1 {
                format!("P{page_num} · {dur_str}")
            } else {
                format!("听到 {dur_str}")
            };
            (Some(f), Some(badge))
        }
        _ => (
            None,
            (total_pages > 1).then(|| format!("P{page_num}/{total_pages}")),
        ),
    };

    let display_name = if total_pages > 1 && !part.is_empty() && part != title {
        format!("P{page_num} {part}")
    } else {
        title.clone()
    };
    let track_id = match cid {
        Some(c) => format!("bili:{bvid}:{c}"),
        None => format!("bili:{bvid}"),
    };
    let track = AgentTrackInput {
        id: track_id,
        catalog_id: Some(bvid.clone()),
        kind: Some("bili-video".to_string()),
        name: display_name,
        artist_name: author,
        album_name: title.clone(),
        duration_sec,
        artwork_url: cover,
        audio_traits: Vec::new(),
    };

    Some(PlayHistoryEntry {
        track,
        played_at_unix: view_at,
        played_at_ms: view_at.map(|s| (s as i64).saturating_mul(1000)),
        progress_sec,
        play_count: None,
        score: None,
        reason: None,
        subtitle_badge,
        context_kind: Some("bili-video".to_string()),
        context_id: Some(bvid),
        context_title: Some(title),
    })
}

/// Fetches cloud Bilibili archive watch/listening history via `/x/web-interface/history/cursor?business=archive`
/// (with `/x/v2/history` fallback) as a unified [`PlayHistoryBundle`].
pub async fn fetch_watch_history(cookie: &str, limit: usize) -> Result<PlayHistoryBundle, String> {
    let norm = normalize_bili_cookie(cookie);
    if !has_sessdata_cookie(&norm) {
        return Ok(PlayHistoryBundle {
            recent_tracks: Vec::new(),
            recent_containers: Vec::new(),
            top_week: Vec::new(),
            top_all_time: Vec::new(),
            supports_cloud_history: true,
            supports_top_rank: false,
            note: Some("登录 B 站账号即可同步云端观看与收听历史".to_string()),
        });
    }

    let cap = limit.clamp(1, 90);
    let mut entries: Vec<PlayHistoryEntry> = Vec::new();
    let mut seen_ids = HashSet::new();
    let mut cursor_max: u64 = 0;
    let mut cursor_view_at: u64 = 0;

    for page in 0..3u32 {
        if entries.len() >= cap {
            break;
        }
        let ps = (cap - entries.len()).min(30).max(1);
        let url = if page == 0 {
            format!("https://api.bilibili.com/x/web-interface/history/cursor?business=archive&ps={ps}")
        } else {
            format!(
                "https://api.bilibili.com/x/web-interface/history/cursor?business=archive&max={cursor_max}&view_at={cursor_view_at}&ps={ps}"
            )
        };
        let Ok(json) = bili_get_json(&url, Some(&norm)).await else {
            break;
        };
        let code = json.get("code").and_then(Value::as_i64).unwrap_or(-1);
        if code != 0 {
            if page == 0 {
                // Fallback to legacy `/x/v2/history`
                if let Ok(fb) = bili_get_json(
                    &format!("https://api.bilibili.com/x/v2/history?pn=1&ps={ps}"),
                    Some(&norm),
                )
                .await
                {
                    if fb.get("code").and_then(Value::as_i64) == Some(0) {
                        if let Some(arr) = fb.get("data").and_then(Value::as_array) {
                            for node in arr {
                                if entries.len() >= cap {
                                    break;
                                }
                                if let Some(entry) = parse_history_cursor_entry(node) {
                                    if seen_ids.insert(entry.track.id.clone()) {
                                        entries.push(entry);
                                    }
                                }
                            }
                        }
                    }
                }
            }
            break;
        }
        let Some(list) = json.pointer("/data/list").and_then(Value::as_array) else {
            break;
        };
        if list.is_empty() {
            break;
        }
        for node in list {
            if entries.len() >= cap {
                break;
            }
            if let Some(entry) = parse_history_cursor_entry(node) {
                if seen_ids.insert(entry.track.id.clone()) {
                    entries.push(entry);
                }
            }
        }
        cursor_max = json.pointer("/data/cursor/max").and_then(Value::as_u64).unwrap_or(0);
        cursor_view_at = json
            .pointer("/data/cursor/view_at")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        if cursor_max == 0 && cursor_view_at == 0 {
            break;
        }
    }

    // Build deduplicated recent container cards (clickable multi-P videos) from history entries
    let mut recent_containers = Vec::new();
    let mut seen_bv = HashSet::new();
    for e in &entries {
        if recent_containers.len() >= 18 {
            break;
        }
        let Some(bvid) = e.context_id.as_deref().filter(|s| !s.is_empty()) else {
            continue;
        };
        if !seen_bv.insert(bvid.to_string()) {
            continue;
        }
        recent_containers.push(PlatformCard {
            id: bvid.to_string(),
            kind: "bili-video".to_string(),
            title: e
                .context_title
                .clone()
                .unwrap_or_else(|| e.track.album_name.clone()),
            subtitle: format_video_subtitle(&e.track.artist_name, e.track.duration_sec, 0),
            description: String::new(),
            artwork_url: e.track.artwork_url.clone(),
            badge: e.subtitle_badge.clone().or_else(|| Some("历史".to_string())),
            track_input: Some(e.track.clone()),
            play_count: None,
            item_count: None,
            motion_video_url: None,
            motion_tall_video_url: None,
        });
    }

    Ok(PlayHistoryBundle {
        recent_tracks: entries,
        recent_containers,
        top_week: Vec::new(),
        top_all_time: Vec::new(),
        supports_cloud_history: true,
        supports_top_rank: false,
        note: None,
    })
}

/// Reports playback progress to Bilibili cloud watch history (`POST /x/v2/history/report`).
/// Uses pure-math `bv2av` and `CID_CACHE` -> `/x/player/pagelist` to avoid heavy `/view` calls.
pub async fn report_playback_history(
    track_id: &str,
    progress_sec: f64,
    cookie: &str,
) -> Result<(), String> {
    let norm = normalize_bili_cookie(cookie);
    if !has_sessdata_cookie(&norm) {
        return Err("未登录 B 站账号，跳过上报播放历史".to_string());
    }
    let (vid, cid_opt) = parse_track_id_bvid_cid(track_id)?;
    let (bvid, aid) = if let Some(aid) = bv2av(&vid) {
        (vid, aid)
    } else if let Some(rest) = vid.strip_prefix("av").or_else(|| vid.strip_prefix("AV")) {
        let aid = rest
            .parse::<u64>()
            .ok()
            .filter(|&a| a > 0)
            .ok_or_else(|| format!("无效的 B 站 AV 号: {vid}"))?;
        (av2bv(aid), aid)
    } else if let Ok(aid) = vid.parse::<u64>() {
        if aid == 0 {
            return Err(format!("无效的 B 站视频 ID: {track_id}"));
        }
        (av2bv(aid), aid)
    } else {
        return Err(format!("无法从 {track_id} 解析 B 站稿件 ID"));
    };

    let cid = if let Some(c) = cid_opt {
        c
    } else if let Some(c) = lookup_cached_cid(&bvid) {
        c
    } else {
        let pages = fetch_video_pages(&bvid, Some(&norm)).await?;
        pages
            .first()
            .map(|p| p.cid)
            .filter(|&c| c > 0)
            .ok_or_else(|| format!("稿件 {bvid} 缺少有效 cid，无法上报历史"))?
    };

    let progress = if progress_sec.is_finite() && progress_sec >= 0.0 {
        progress_sec.floor() as u64
    } else {
        0
    };
    let params = [
        ("aid", aid.to_string()),
        ("cid", cid.to_string()),
        ("progress", progress.to_string()),
    ];
    let json = bili_post_csrf_json(
        "https://api.bilibili.com/x/v2/history/report",
        &params,
        &norm,
    )
    .await?;
    let code = json.get("code").and_then(Value::as_i64).unwrap_or(-1);
    if code != 0 {
        let msg = json.get("message").and_then(Value::as_str).unwrap_or("未知错误");
        return Err(format_bili_api_error("上报 B 站播放进度", code, msg));
    }
    Ok(())
}

/// Fetches Bilibili Watch Later (`稍后再看`, `/x/v2/history/toview`) as a playable [`BiliDetail`].
pub async fn fetch_toview(cookie: &str) -> Result<BiliDetail, String> {
    let norm = normalize_bili_cookie(cookie);
    if !has_sessdata_cookie(&norm) {
        return Err("请先登录 B 站账号后再查看「稍后再看」".to_string());
    }
    let json = bili_get_json(
        "https://api.bilibili.com/x/v2/history/toview",
        Some(&norm),
    )
    .await?;
    let code = json.get("code").and_then(Value::as_i64).unwrap_or(-1);
    if code != 0 {
        let msg = json.get("message").and_then(Value::as_str).unwrap_or("未知错误");
        return Err(format_bili_api_error("获取 B 站稍后再看", code, msg));
    }

    let total_count = json.pointer("/data/count").and_then(Value::as_u64).unwrap_or(0);
    let mut tracks = Vec::new();
    let mut related_cards = Vec::new();
    let mut seen = HashSet::new();
    let mut cover_art = None;

    if let Some(arr) = json.pointer("/data/list").and_then(Value::as_array) {
        for item in arr {
            let bvid = item
                .get("bvid")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim()
                .to_string();
            let title = strip_html_and_unescape(
                item.get("title").and_then(Value::as_str).unwrap_or_default(),
            );
            if bvid.is_empty() || title.is_empty() || !seen.insert(bvid.clone()) {
                continue;
            }
            let cid = item.get("cid").and_then(Value::as_u64).filter(|&c| c > 0);
            if let Some(c) = cid {
                store_cached_cid(&bvid, c);
            }
            let owner = strip_html_and_unescape(
                item.pointer("/owner/name")
                    .and_then(Value::as_str)
                    .unwrap_or("B 站 UP 主"),
            );
            let pic = normalize_bili_cover_url(item.get("pic").and_then(Value::as_str));
            if cover_art.is_none() {
                cover_art = pic.clone();
            }
            let dur = parse_duration_value(item.get("duration"));
            let views = parse_play_count_value(item.pointer("/stat/view"));
            let page_cnt = item.get("count").and_then(Value::as_u64).unwrap_or(1);
            let prog = item.get("progress").and_then(Value::as_i64).unwrap_or(0);
            let track_id = match cid {
                Some(c) => format!("bili:{bvid}:{c}"),
                None => format!("bili:{bvid}"),
            };
            let tr = AgentTrackInput {
                id: track_id,
                catalog_id: Some(bvid.clone()),
                kind: Some("bili-video".to_string()),
                name: title.clone(),
                artist_name: owner.clone(),
                album_name: "稍后再看".to_string(),
                duration_sec: dur,
                artwork_url: pic.clone(),
                audio_traits: Vec::new(),
            };
            tracks.push(tr.clone());
            if related_cards.len() < 30 {
                let badge = if prog == -1 {
                    "已播完".to_string()
                } else if prog > 0 {
                    format!("听到 {}", format_duration_brief(prog as f64))
                } else if page_cnt > 1 {
                    format!("共 {page_cnt} P")
                } else {
                    "稍后再看".to_string()
                };
                related_cards.push(BiliCard {
                    id: bvid,
                    kind: "bili-video".to_string(),
                    title,
                    subtitle: format_video_subtitle(&owner, dur, views),
                    description: String::new(),
                    artwork_url: pic,
                    badge: Some(badge),
                    track_input: Some(tr),
                });
            }
        }
    }

    let count_display = if total_count > 0 {
        total_count as usize
    } else {
        tracks.len()
    };
    Ok(BiliDetail {
        id: "toview".to_string(),
        kind: "bili-toview".to_string(),
        title: "稍后再看".to_string(),
        subtitle: format!("B 站稍后再看队列 · 共 {count_display} 个内容"),
        description: "同步你在 B 站添加的稍后再看视频，仅提取纯音频流播放。".to_string(),
        artwork_url: cover_art,
        total_track_count: Some(count_display),
        tracks,
        related_cards,
        ..Default::default()
    })
}

/// Removes a single video (`BV...` / `bili:BV...` / `av...`) from Watch Later (`/x/v2/history/toview/del`).
pub async fn delete_toview(bvid_or_track_id: &str, cookie: &str) -> Result<(), String> {
    let (vid, _) = parse_track_id_bvid_cid(bvid_or_track_id)?;
    let aid = bv2av(&vid)
        .or_else(|| {
            vid.strip_prefix("av")
                .or_else(|| vid.strip_prefix("AV"))
                .unwrap_or(&vid)
                .parse::<u64>()
                .ok()
                .filter(|&a| a > 0)
        })
        .ok_or_else(|| format!("无效的 B 站视频 ID: {bvid_or_track_id}"))?;

    let params = [("aid", aid.to_string())];
    let json = bili_post_csrf_json(
        "https://api.bilibili.com/x/v2/history/toview/del",
        &params,
        cookie,
    )
    .await?;
    let code = json.get("code").and_then(Value::as_i64).unwrap_or(-1);
    if code != 0 {
        let msg = json.get("message").and_then(Value::as_str).unwrap_or("未知错误");
        return Err(format_bili_api_error("移除稍后再看条目", code, msg));
    }
    Ok(())
}

/// Clears all already-viewed items from Watch Later (`/x/v2/history/toview/del?viewed=true`).
pub async fn clear_viewed_toview(cookie: &str) -> Result<(), String> {
    let params = [("viewed", "true".to_string())];
    let json = bili_post_csrf_json(
        "https://api.bilibili.com/x/v2/history/toview/del",
        &params,
        cookie,
    )
    .await?;
    let code = json.get("code").and_then(Value::as_i64).unwrap_or(-1);
    if code != 0 {
        let msg = json.get("message").and_then(Value::as_str).unwrap_or("未知错误");
        return Err(format_bili_api_error("清理已播稍后再看", code, msg));
    }
    Ok(())
}

/// Fetches the logged-in user's followed UP hosts (`/x/relation/followings`).
pub async fn fetch_followed_ups(cookie: &str, page: u32) -> Result<Vec<BiliCard>, String> {
    let norm = normalize_bili_cookie(cookie);
    if !has_sessdata_cookie(&norm) {
        return Ok(Vec::new());
    }
    let Some(uid) = resolve_uid_from_cookie_or_nav(&norm).await? else {
        return Ok(Vec::new());
    };
    let url = format!(
        "https://api.bilibili.com/x/relation/followings?vmid={uid}&pn={}&ps=50&order=desc",
        page.max(1)
    );
    let json = bili_get_json(&url, Some(&norm)).await?;
    let code = json.get("code").and_then(Value::as_i64).unwrap_or(-1);
    if code != 0 {
        let msg = json.get("message").and_then(Value::as_str).unwrap_or("未知错误");
        return Err(format_bili_api_error("获取关注 UP 主列表", code, msg));
    }

    let mut out = Vec::new();
    let mut seen = HashSet::new();
    if let Some(arr) = json.pointer("/data/list").and_then(Value::as_array) {
        for u in arr {
            let Some(mid) = u.get("mid").and_then(Value::as_u64).filter(|&m| m > 0) else {
                continue;
            };
            let mid_str = mid.to_string();
            if !seen.insert(mid_str.clone()) {
                continue;
            }
            let uname = strip_html_and_unescape(
                u.get("uname")
                    .and_then(Value::as_str)
                    .unwrap_or("B 站 UP 主"),
            );
            let sign = strip_html_and_unescape(u.get("sign").and_then(Value::as_str).unwrap_or_default());
            let face = normalize_bili_cover_url(u.get("face").and_then(Value::as_str));
            let badge = if u.get("special").and_then(Value::as_i64) == Some(1) {
                "特别关注"
            } else {
                "已关注"
            };
            out.push(BiliCard {
                id: mid_str,
                kind: "bili-up".to_string(),
                title: uname,
                subtitle: if sign.is_empty() {
                    format!("UID {mid} · 点击浏览投稿音频")
                } else {
                    sign.clone()
                },
                description: sign,
                artwork_url: face,
                badge: Some(badge.to_string()),
                track_input: None,
            });
        }
    }
    Ok(out)
}

/// Adds and/or removes a Bilibili video (`BV...` / `bili:BV...` / `av...`) across user favorite folders
/// via `POST /x/v3/fav/resource/deal` with `bili_jct` CSRF token.
pub async fn deal_favorite_video(
    bvid_or_track_id: &str,
    add_fav_ids: &[String],
    del_fav_ids: &[String],
    cookie: &str,
) -> Result<(), String> {
    if add_fav_ids.is_empty() && del_fav_ids.is_empty() {
        return Ok(());
    }
    let (vid, _) = parse_track_id_bvid_cid(bvid_or_track_id)?;
    let aid = bv2av(&vid)
        .or_else(|| {
            vid.strip_prefix("av")
                .or_else(|| vid.strip_prefix("AV"))
                .unwrap_or(&vid)
                .parse::<u64>()
                .ok()
                .filter(|&a| a > 0)
        })
        .ok_or_else(|| format!("无效的 B 站视频 ID: {bvid_or_track_id}"))?;

    let add_str = add_fav_ids
        .iter()
        .map(|s| s.trim().trim_start_matches("ml").trim_start_matches("ML"))
        .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
        .collect::<Vec<_>>()
        .join(",");
    let del_str = del_fav_ids
        .iter()
        .map(|s| s.trim().trim_start_matches("ml").trim_start_matches("ML"))
        .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
        .collect::<Vec<_>>()
        .join(",");
    if add_str.is_empty() && del_str.is_empty() {
        return Err("未提供有效的 B 站收藏夹 ID".to_string());
    }

    let params = [
        ("rid", aid.to_string()),
        ("type", "2".to_string()),
        ("add_media_ids", add_str),
        ("del_media_ids", del_str),
    ];
    let json = bili_post_csrf_json(
        "https://api.bilibili.com/x/v3/fav/resource/deal",
        &params,
        cookie,
    )
    .await?;
    let code = json.get("code").and_then(Value::as_i64).unwrap_or(-1);
    if code != 0 {
        let msg = json.get("message").and_then(Value::as_str).unwrap_or("未知错误");
        return Err(format_bili_api_error("更新 B 站收藏夹", code, msg));
    }
    Ok(())
}

/// Checks which of the user's created favorite folders already contain the given video.
pub async fn check_video_fav_folders(
    bvid_or_track_id: &str,
    cookie: &str,
) -> Result<Vec<BiliFavStatus>, String> {
    let norm = normalize_bili_cookie(cookie);
    if !has_sessdata_cookie(&norm) {
        return Ok(Vec::new());
    }
    let Some(uid) = resolve_uid_from_cookie_or_nav(&norm).await? else {
        return Ok(Vec::new());
    };
    let (vid, _) = parse_track_id_bvid_cid(bvid_or_track_id)?;
    let aid = bv2av(&vid)
        .or_else(|| {
            vid.strip_prefix("av")
                .or_else(|| vid.strip_prefix("AV"))
                .unwrap_or(&vid)
                .parse::<u64>()
                .ok()
                .filter(|&a| a > 0)
        })
        .ok_or_else(|| format!("无效的 B 站视频 ID: {bvid_or_track_id}"))?;

    let url = format!(
        "https://api.bilibili.com/x/v3/fav/folder/created/list-all?up_mid={uid}&rid={aid}&type=2"
    );
    let json = bili_get_json(&url, Some(&norm)).await?;
    let code = json.get("code").and_then(Value::as_i64).unwrap_or(-1);
    if code != 0 {
        let msg = json.get("message").and_then(Value::as_str).unwrap_or("未知错误");
        return Err(format_bili_api_error("查询视频收藏状态", code, msg));
    }

    let mut out = Vec::new();
    if let Some(arr) = json.pointer("/data/list").and_then(Value::as_array) {
        for f in arr {
            let Some(id) = f.get("id").and_then(Value::as_u64).filter(|&x| x > 0) else {
                continue;
            };
            let title = strip_html_and_unescape(
                f.get("title").and_then(Value::as_str).unwrap_or("我的收藏夹"),
            );
            let media_count = f.get("media_count").and_then(Value::as_u64).unwrap_or(0);
            let contains_video = f.get("fav_state").and_then(Value::as_i64).unwrap_or(0) == 1;
            out.push(BiliFavStatus {
                id,
                title,
                media_count,
                contains_video,
            });
        }
    }
    Ok(out)
}

pub async fn fetch_user_favorites(cookie: &str) -> Result<Vec<BiliCard>, String> {
    let norm = normalize_bili_cookie(cookie);
    if !has_sessdata_cookie(&norm) {
        return Ok(Vec::new());
    }

    let Some(uid) = resolve_uid_from_cookie_or_nav(&norm).await? else {
        return Ok(Vec::new());
    };

    // Paginate both created folders and subscribed folders/seasons (up to 5 pages = 100 items each)
    let created_fut = async {
        let mut items: Vec<Value> = Vec::new();
        for pn in 1..=5u32 {
            let url = format!(
                "https://api.bilibili.com/x/v3/fav/folder/created/list?pn={pn}&ps=20&up_mid={uid}"
            );
            let Ok(j) = bili_get_json(&url, Some(&norm)).await else {
                break;
            };
            if j.get("code").and_then(Value::as_i64) != Some(0) {
                break;
            }
            let page_items = j
                .pointer("/data/list")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            if page_items.is_empty() {
                break;
            }
            items.extend(page_items);
            if !j
                .pointer("/data/has_more")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                break;
            }
        }
        if items.is_empty() {
            let all_url = format!(
                "https://api.bilibili.com/x/v3/fav/folder/created/list-all?up_mid={uid}"
            );
            if let Ok(j) = bili_get_json(&all_url, Some(&norm)).await {
                items = j
                    .pointer("/data/list")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
            }
        }
        items
    };

    let collected_fut = async {
        let mut items: Vec<Value> = Vec::new();
        for pn in 1..=5u32 {
            let url = format!(
                "https://api.bilibili.com/x/v3/fav/folder/collected/list?pn={pn}&ps=20&up_mid={uid}&platform=web"
            );
            let Ok(j) = bili_get_json(&url, Some(&norm)).await else {
                break;
            };
            if j.get("code").and_then(Value::as_i64) != Some(0) {
                break;
            }
            let page_items = j
                .pointer("/data/list")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            if page_items.is_empty() {
                break;
            }
            items.extend(page_items);
            if !j
                .pointer("/data/has_more")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                break;
            }
        }
        items
    };

    let (created_list, collected_list) = tokio::join!(created_fut, collected_fut);
    Ok(parse_user_favorites_lists(&created_list, &collected_list))
}

/// Pure offline parser turning `/x/v3/fav/folder/created/list` + `collected/list` JSON arrays
/// into `bili-fav` and `bili-season` cards. Subscribed collections (`bili-season`) require at
/// least `BILI_COLLECTION_MIN_EPISODES` (`2`) videos; single-video entries are excluded.
pub(crate) fn parse_user_favorites_lists(
    created_list: &[Value],
    collected_list: &[Value],
) -> Vec<BiliCard> {
    let mut cards = Vec::new();
    let mut seen_ids = HashSet::new();

    for f in created_list {
        let Some(id) = f.get("id").and_then(Value::as_u64).filter(|&x| x > 0) else {
            continue;
        };
        if f.get("state").and_then(Value::as_i64) == Some(1) {
            continue;
        }
        let id_str = id.to_string();
        if !seen_ids.insert(format!("fav:{id_str}")) {
            continue;
        }
        let title = strip_html_and_unescape(
            f.get("title")
                .and_then(Value::as_str)
                .unwrap_or("我的收藏夹"),
        );
        let count = f.get("media_count").and_then(Value::as_u64).unwrap_or(0);
        let cover = normalize_bili_cover_url(f.get("cover").and_then(Value::as_str));
        let intro = strip_html_and_unescape(f.get("intro").and_then(Value::as_str).unwrap_or_default());
        cards.push(BiliCard {
            id: id_str,
            kind: "bili-fav".to_string(),
            title,
            subtitle: format!("创建的收藏夹 · {count} 个内容"),
            description: intro,
            artwork_url: cover,
            badge: Some("收藏夹".to_string()),
            track_input: None,
        });
    }

    for item in collected_list {
        let Some(id) = item.get("id").and_then(Value::as_u64).filter(|&x| x > 0) else {
            continue;
        };
        // Skip invalidated/deleted subscribed folders or collections (`state == 1`)
        if item.get("state").and_then(Value::as_i64) == Some(1) {
            continue;
        }
        let item_type = item.get("type").and_then(Value::as_i64).unwrap_or(-1);
        let item_attr = item.get("attr").and_then(Value::as_i64);
        let is_season = item_type == 21 || (item_attr == Some(0) && item_type != 11);

        let title = strip_html_and_unescape(
            item.get("title").and_then(Value::as_str).unwrap_or("订阅收藏"),
        );
        let count = item.get("media_count").and_then(Value::as_u64).unwrap_or(0);
        if is_season && !is_valid_bili_collection_count(count) {
            // Single-video or empty season is NOT a collection (合集至少含有两集视频).
            continue;
        }
        let owner_name = strip_html_and_unescape(
            item.pointer("/upper/name")
                .and_then(Value::as_str)
                .unwrap_or("B 站"),
        );
        let owner_mid = item
            .get("mid")
            .and_then(Value::as_u64)
            .or_else(|| item.pointer("/upper/mid").and_then(Value::as_u64))
            .unwrap_or(0);
        let cover = normalize_bili_cover_url(item.get("cover").and_then(Value::as_str));
        let intro = strip_html_and_unescape(
            item.get("intro").and_then(Value::as_str).unwrap_or_default(),
        );

        if is_season {
            let season_key = if owner_mid > 0 {
                format!("{owner_mid}:{id}")
            } else {
                format!("0:{id}")
            };
            if !seen_ids.insert(format!("season:{id}")) {
                continue;
            }
            cards.push(BiliCard {
                id: season_key,
                kind: "bili-season".to_string(),
                title,
                subtitle: format!("订阅合集 · {owner_name} · {count} 集"),
                description: intro,
                artwork_url: cover,
                badge: Some("合集".to_string()),
                track_input: None,
            });
        } else {
            let id_str = id.to_string();
            if !seen_ids.insert(format!("fav:{id_str}")) {
                continue;
            }
            cards.push(BiliCard {
                id: id_str,
                kind: "bili-fav".to_string(),
                title,
                subtitle: format!("订阅收藏夹 · {owner_name} · {count} 个内容"),
                description: intro,
                artwork_url: cover,
                badge: Some("收藏夹".to_string()),
                track_input: None,
            });
        }
    }

    cards
}

// ============================================================================
// Bilibili Hi-Res Zone (Hi-Res 无损专区): Ranking, Merging, Shelves & Detail
// ============================================================================

fn is_music_typename(typename: &str) -> bool {
    let t = typename.trim();
    if t.is_empty() {
        return false;
    }
    matches!(
        t,
        "音乐"
            | "原创音乐"
            | "翻唱"
            | "演奏"
            | "音乐现场"
            | "MV"
            | "音乐综合"
            | "VOCALOID·UTAU"
            | "音乐教学"
            | "乐评盘点"
            | "电音"
            | "电台"
    ) || t.contains("音乐")
        || t.contains("演奏")
        || t.contains("翻唱")
}

fn score_hires_candidate(
    item: &ParsedVideoItem,
    from_hires_query: bool,
    preferred_typename: Option<&str>,
) -> i64 {
    let title_norm = normalize_hires_scan_text(&item.title);
    let desc_norm = normalize_hires_scan_text(&item.description);
    let tag_norms: Vec<String> = item
        .tags
        .iter()
        .map(|t| normalize_hires_scan_text(t))
        .collect();

    let title_hires = text_has_hires_marker(&title_norm);
    let tag_hires = tag_norms.iter().any(|t| text_has_hires_marker(t));
    let title_lossless = text_has_lossless_marker(&title_norm);
    let tier = classify_bili_hires_tier(&item.title, &item.description, &item.tags, from_hires_query);

    let mut score: i64 = match tier {
        BiliHiResTier::HiRes => {
            500 + if title_hires { 120 } else { 0 } + if tag_hires { 80 } else { 0 }
        }
        BiliHiResTier::LosslessFlac => 280 + if title_lossless { 70 } else { 0 },
        BiliHiResTier::Standard => 40,
    };

    if from_hires_query {
        score += 100;
    }

    if is_music_typename(&item.typename) {
        score += 90;
    }
    if let Some(pref) = preferred_typename {
        if !pref.is_empty() && item.typename.trim() == pref {
            score += 80;
        }
    }

    // Audiophile & live music signals (capped to prevent keyword stuffing from dominating)
    const MUSIC_HINTS: &[&str] = &[
        "纯享",
        "试音",
        "发烧",
        "live",
        "现场",
        "演唱会",
        "交响",
        "钢琴",
        "吉他",
        "原声",
        "ost",
        "翻唱",
        "原创",
        "专辑",
    ];
    let mut hint_bonus = 0i64;
    for kw in MUSIC_HINTS {
        let matched = if kw.is_ascii() {
            contains_ascii_token(&title_norm, kw)
                || tag_norms.iter().any(|t| contains_ascii_token(t, kw))
                || contains_ascii_token(&desc_norm, kw)
        } else {
            title_norm.contains(kw)
                || tag_norms.iter().any(|t| t.contains(kw))
                || desc_norm.contains(kw)
        };
        if matched {
            hint_bonus = (hint_bonus + 25).min(100);
        }
    }
    score += hint_bonus;

    // Duration hygiene: reward full-length music tracks & concerts, strongly demote short clips (<30s)
    if item.duration_sec >= 90.0 && item.duration_sec <= 5400.0 {
        score += 40;
    } else if item.duration_sec > 0.0 && item.duration_sec < 30.0 {
        score -= 400;
    }

    // Gentle logarithmic play-count tie-breaker
    if item.play_count > 0 {
        score += (((item.play_count as f64) + 1.0).log10() * 18.0).round() as i64;
    }

    if item.artwork_url.is_some() {
        score += 20;
    }

    score
}

/// Deduplicates, enriches metadata, annotates canonical Hi-Res/FLAC `audio_traits`, and deterministically
/// ranks candidates from primary Hi-Res queries and music-zone fallback pools.
fn merge_and_rank_hires_items(
    primary: &[ParsedVideoItem],
    fallbacks: &[&[ParsedVideoItem]],
    preferred_typename: Option<&str>,
    limit: usize,
) -> Vec<ParsedVideoItem> {
    if limit == 0 {
        return Vec::new();
    }

    struct MergedEntry {
        item: ParsedVideoItem,
        from_hires_query: bool,
        first_order: usize,
    }

    let mut entries: Vec<MergedEntry> = Vec::new();
    let mut index_by_bv: HashMap<String, usize> = HashMap::new();

    let mut ingest = |src: &[ParsedVideoItem], is_primary: bool| {
        for raw in src {
            let bvid = canonical_bvid(&raw.bvid);
            if bvid.is_empty() || raw.title.trim().is_empty() {
                continue;
            }
            if let Some(&idx) = index_by_bv.get(&bvid) {
                let slot = &mut entries[idx];
                slot.from_hires_query |= is_primary;
                if slot.item.cid.is_none() {
                    slot.item.cid = raw.cid;
                }
                if slot.item.artwork_url.is_none() {
                    slot.item.artwork_url = raw.artwork_url.clone();
                }
                if slot.item.duration_sec <= 0.0 && raw.duration_sec > 0.0 {
                    slot.item.duration_sec = raw.duration_sec;
                }
                if raw.play_count > slot.item.play_count {
                    slot.item.play_count = raw.play_count;
                }
                if slot.item.description.is_empty() && !raw.description.is_empty() {
                    slot.item.description = raw.description.clone();
                }
                if slot.item.typename.is_empty() && !raw.typename.is_empty() {
                    slot.item.typename = raw.typename.clone();
                }
                for tag in &raw.tags {
                    if !slot
                        .item
                        .tags
                        .iter()
                        .any(|existing| existing.eq_ignore_ascii_case(tag))
                    {
                        slot.item.tags.push(tag.clone());
                    }
                }
            } else {
                let mut item = raw.clone();
                item.bvid = bvid.clone();
                let order = entries.len();
                index_by_bv.insert(bvid, order);
                entries.push(MergedEntry {
                    item,
                    from_hires_query: is_primary,
                    first_order: order,
                });
            }
        }
    };

    ingest(primary, true);
    for pool in fallbacks {
        ingest(pool, false);
    }

    let mut scored: Vec<(i64, u64, usize, ParsedVideoItem)> = entries
        .into_iter()
        .map(|mut entry| {
            entry.item.audio_traits = infer_bili_audio_traits(
                &entry.item.title,
                &entry.item.description,
                &entry.item.tags,
                entry.from_hires_query,
            );
            let score =
                score_hires_candidate(&entry.item, entry.from_hires_query, preferred_typename);
            (score, entry.item.play_count, entry.first_order, entry.item)
        })
        .collect();

    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)).then_with(|| a.2.cmp(&b.2)));
    scored.into_iter().take(limit).map(|(_, _, _, item)| item).collect()
}

fn collect_unique_covers(pools: &[&[ParsedVideoItem]], limit: usize) -> Vec<Option<String>> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for pool in pools {
        for item in *pool {
            if out.len() >= limit {
                return out;
            }
            if let Some(url) = item.artwork_url.as_ref().filter(|u| !u.trim().is_empty()) {
                if seen.insert(url.clone()) {
                    out.push(Some(url.clone()));
                }
            }
        }
    }
    out
}

fn build_hires_category_cards(
    cover_pool: &[Option<String>],
    exclude_id: Option<&str>,
) -> Vec<BiliCard> {
    BILI_HIRES_CATEGORIES
        .iter()
        .filter(|cat| exclude_id.is_none_or(|ex| cat.id != ex))
        .enumerate()
        .map(|(idx, cat)| BiliCard {
            id: cat.id.to_string(),
            kind: BILI_HIRES_KIND.to_string(),
            title: cat.title.to_string(),
            subtitle: cat.subtitle.to_string(),
            description: String::new(),
            artwork_url: cover_pool
                .get(idx)
                .cloned()
                .flatten()
                .or_else(|| cover_pool.first().cloned().flatten()),
            badge: Some(cat.badge.to_string()),
            track_input: None,
        })
        .collect()
}

#[cfg(test)]
fn build_hires_home_section(hires_items: &[ParsedVideoItem], logged_in: bool) -> Option<HomeSection> {
    if hires_items.is_empty() {
        return None;
    }
    let hires_cards: Vec<PlatformCard> = hires_items
        .iter()
        .take(12)
        .map(|v| v.to_hires_platform_card("音乐精选"))
        .collect();
    let hires_tracks: Vec<AgentTrackInput> = hires_items
        .iter()
        .take(12)
        .map(ParsedVideoItem::to_track)
        .collect();
    Some(HomeSection {
        id: "bili_hires_zone".to_string(),
        title: "Hi-Res 无损专区".to_string(),
        subtitle: if logged_in {
            "B 站无损音质精选 · 优先拉取 FLAC 30251 纯音频流".to_string()
        } else {
            "B 站无损音质精选 · 登录大会员可解锁 FLAC 30251".to_string()
        },
        layout: HomeSectionLayout::NewFeatureHero,
        items: hires_cards,
        tracks: hires_tracks,
        more: ShelfMoreTarget::OpenContainer {
            kind: BILI_HIRES_KIND.to_string(),
            id: BILI_HIRES_DEFAULT_ID.to_string(),
            title: "Hi-Res 无损专区".to_string(),
        },
    })
}

fn build_hires_category_cards_with_covers(
    channel_covers: &HashMap<String, String>,
    exclude_id: Option<&str>,
) -> Vec<BiliCard> {
    BILI_HIRES_CATEGORIES
        .iter()
        .filter(|cat| exclude_id.is_none_or(|ex| cat.id != ex))
        .map(|cat| BiliCard {
            id: cat.id.to_string(),
            kind: BILI_HIRES_KIND.to_string(),
            title: cat.title.to_string(),
            subtitle: cat.subtitle.to_string(),
            description: String::new(),
            artwork_url: channel_covers
                .get(cat.id)
                .and_then(|u| normalize_bili_cover_url(Some(u))),
            badge: Some(cat.badge.to_string()),
            track_input: None,
        })
        .collect()
}

/// Pure helper mapping curated channel presets to `PlatformCard`s strictly using each channel's
/// OWN resolved cover URL from `channel_covers` (NEVER assigning unrelated shelf indices!).
pub(crate) fn build_channel_cards_with_covers(
    is_music: bool,
    channel_covers: &HashMap<String, String>,
) -> Vec<PlatformCard> {
    BILI_CHANNEL_PRESETS
        .iter()
        .filter(|p| p.is_music == is_music)
        .map(|preset| PlatformCard {
            id: preset.id.to_string(),
            kind: if preset.id == BILI_MILLION_STUDIO_ID {
                BILI_HIRES_KIND.to_string()
            } else {
                "bili-channel".to_string()
            },
            title: preset.title.to_string(),
            subtitle: preset.subtitle.to_string(),
            description: String::new(),
            artwork_url: channel_covers
                .get(preset.id)
                .and_then(|u| normalize_bili_cover_url(Some(u))),
            badge: Some(preset.badge.to_string()),
            track_input: None,
            play_count: None,
            item_count: None,
            motion_video_url: None,
            motion_tall_video_url: None,
        })
        .collect()
}

fn lookup_cached_channel_cover(channel_id: &str) -> Option<String> {
    let guard = CHANNEL_COVER_CACHE.read().ok()?;
    let (url, ts) = guard.get(channel_id)?;
    (ts.elapsed() < CHANNEL_COVER_CACHE_TTL).then(|| url.clone())
}

fn store_cached_channel_cover(channel_id: &str, url: &str) {
    let Some(norm) = normalize_bili_cover_url(Some(url)) else {
        return;
    };
    if let Ok(mut guard) = CHANNEL_COVER_CACHE.write() {
        if guard.len() > 128 {
            guard.retain(|_, (_, ts)| ts.elapsed() < CHANNEL_COVER_CACHE_TTL);
        }
        guard.insert(channel_id.to_string(), (norm, Instant::now()));
    }
}

/// Resolves each curated Bilibili radio/channel preset's OWN matching video cover via bounded
/// concurrency (`Semaphore(4)`) + in-memory TTL cache so distinct stations never inherit
/// mismatched covers from unrelated shelves.
pub async fn resolve_channel_covers(
    specs: &[(&str, &str)],
    cookie: Option<&str>,
) -> HashMap<String, String> {
    let mut resolved = HashMap::new();
    let mut missing: Vec<(String, String)> = Vec::new();
    for &(id, keyword) in specs {
        if let Some(hit) = lookup_cached_channel_cover(id) {
            resolved.insert(id.to_string(), hit);
        } else {
            missing.push((id.to_string(), keyword.to_string()));
        }
    }
    if missing.is_empty() {
        return resolved;
    }

    let sem = std::sync::Arc::new(tokio::sync::Semaphore::new(4));
    let cookie_owned = cookie.map(str::to_string);
    let mut handles = Vec::with_capacity(missing.len());
    for (id, keyword) in missing {
        let sem = std::sync::Arc::clone(&sem);
        let ck = cookie_owned.clone();
        handles.push(tokio::spawn(async move {
            let Ok(_permit) = sem.acquire().await else {
                return (id, Vec::new());
            };
            let candidates: Vec<String> = if id == BILI_MILLION_STUDIO_ID {
                fetch_million_studio_videos(ck.as_deref())
                    .await
                    .unwrap_or_default()
                    .into_iter()
                    .filter_map(|v| v.artwork_url)
                    .collect()
            } else {
                search_videos_wbi(&keyword, 1, 5, ck.as_deref())
                    .await
                    .unwrap_or_default()
                    .into_iter()
                    .filter_map(|v| v.artwork_url)
                    .collect()
            };
            (id, candidates)
        }));
    }

    let mut used_urls: HashSet<String> = resolved.values().cloned().collect();
    for h in handles {
        if let Ok((id, candidates)) = h.await {
            let picked = candidates
                .iter()
                .find(|u| !used_urls.contains(*u))
                .or_else(|| candidates.first())
                .and_then(|u| normalize_bili_cover_url(Some(u)));
            if let Some(url) = picked {
                used_urls.insert(url.clone());
                store_cached_channel_cover(&id, &url);
                resolved.insert(id, url);
            }
        }
    }
    resolved
}

fn is_million_studio_up_author(author: &str) -> bool {
    let low = author.trim().to_ascii_lowercase();
    low.contains("jlrs") || low.contains("jayfm")
}

fn score_million_studio_item(item: &ParsedVideoItem) -> i64 {
    let title_low = item.title.to_ascii_lowercase();
    let desc_low = item.description.to_ascii_lowercase();
    let mut score: i64 = 0;
    if is_million_studio_up_author(&item.author) {
        score += 500;
    }
    if item.title.contains("百万录音棚")
        || item.description.contains("百万录音棚")
        || item.tags.iter().any(|t| t.contains("百万录音棚"))
    {
        score += 360;
    } else if item.title.contains("录音棚") || item.title.contains("录音室") {
        score += 180;
    }
    if title_low.contains("hi-res")
        || title_low.contains("hires")
        || title_low.contains("flac")
        || item.title.contains("无损")
        || item.title.contains("母带")
        || desc_low.contains("hi-res")
        || item
            .audio_traits
            .iter()
            .any(|t| t == "hi-res-lossless" || t == "lossless")
    {
        score += 140;
    }
    if item.audio_traits.iter().any(|t| t == "dolby-atmos") {
        score += 40;
    }
    // Prefer full studio song recordings (>= 90s) over short teasers.
    if item.duration_sec >= 90.0 {
        score += 50;
    }
    score
}

/// Pure deterministic merge, deduplication (by `bvid`), and studio-priority ranking for the
/// "百万录音棚" Hi-Fi series combining UP `JLRS-jayfm` uploads and `"百万录音棚"` search results.
pub(crate) fn merge_and_rank_million_studio_items(
    up_videos: &[ParsedVideoItem],
    search_videos: &[ParsedVideoItem],
    limit: usize,
) -> Vec<ParsedVideoItem> {
    let mut by_bvid: HashMap<String, ParsedVideoItem> = HashMap::new();
    let mut order_seen: Vec<String> = Vec::new();
    for item in up_videos.iter().chain(search_videos.iter()) {
        let bv = canonical_bvid(&item.bvid);
        if bv.is_empty() || item.title.trim().is_empty() {
            continue;
        }
        if let Some(existing) = by_bvid.get_mut(&bv) {
            if existing.artwork_url.is_none() && item.artwork_url.is_some() {
                existing.artwork_url = item.artwork_url.clone();
            }
            if existing.cid.is_none() && item.cid.is_some() {
                existing.cid = item.cid;
            }
            if item.play_count > existing.play_count {
                existing.play_count = item.play_count;
            }
            for tr in &item.audio_traits {
                if !existing.audio_traits.contains(tr) {
                    existing.audio_traits.push(tr.clone());
                }
            }
            for tag in &item.tags {
                if !existing.tags.contains(tag) {
                    existing.tags.push(tag.clone());
                }
            }
        } else {
            let mut cloned = item.clone();
            cloned.bvid = bv.clone();
            order_seen.push(bv.clone());
            by_bvid.insert(bv, cloned);
        }
    }

    let mut ranked: Vec<(i64, u64, usize, ParsedVideoItem)> = order_seen
        .into_iter()
        .enumerate()
        .filter_map(|(idx, bv)| {
            let item = by_bvid.remove(&bv)?;
            let sc = score_million_studio_item(&item);
            let plays = item.play_count;
            Some((sc, plays, idx, item))
        })
        .collect();
    ranked.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)).then_with(|| a.2.cmp(&b.2)));
    ranked.into_iter().take(limit).map(|(_, _, _, item)| item).collect()
}

async fn fetch_up_space_videos(
    mid: &str,
    page_size: u32,
    cookie: Option<&str>,
) -> Result<Vec<ParsedVideoItem>, String> {
    let clean_mid = mid.trim();
    if clean_mid.is_empty() || !clean_mid.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!("无效的 B 站 UP 主 UID: {mid}"));
    }
    let arc_params = [
        ("mid", clean_mid.to_string()),
        ("ps", page_size.clamp(1, 50).to_string()),
        ("pn", "1".to_string()),
        ("order", "pubdate".to_string()),
    ];
    let aj = bili_get_wbi_json(
        "https://api.bilibili.com/x/space/wbi/arc/search",
        &arc_params,
        cookie,
    )
    .await?;
    let code = aj.get("code").and_then(Value::as_i64).unwrap_or(-1);
    if code != 0 {
        let msg = aj.get("message").and_then(Value::as_str).unwrap_or("风控拦截");
        return Err(format_bili_api_error("获取 UP 主投稿列表", code, msg));
    }
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    if let Some(vlist) = aj.pointer("/data/list/vlist").and_then(Value::as_array) {
        for v in vlist {
            let bvid = canonical_bvid(v.get("bvid").and_then(Value::as_str).unwrap_or_default());
            let title = strip_html_and_unescape(
                v.get("title").and_then(Value::as_str).unwrap_or_default(),
            );
            if bvid.is_empty() || title.is_empty() || !seen.insert(bvid.clone()) {
                continue;
            }
            let author = strip_html_and_unescape(
                v.get("author").and_then(Value::as_str).unwrap_or_default(),
            );
            let desc = strip_html_and_unescape(
                v.get("description")
                    .and_then(Value::as_str)
                    .unwrap_or_default(),
            );
            let cover = normalize_bili_cover_url(v.get("pic").and_then(Value::as_str));
            let dur = parse_duration_value(v.get("length"));
            let play_count = parse_play_count_value(v.get("play"));
            let tags = parse_video_tags(v);
            let audio_traits = infer_bili_audio_traits(&title, &desc, &tags, false);
            out.push(ParsedVideoItem {
                bvid,
                cid: None,
                title,
                author,
                description: desc,
                artwork_url: cover,
                duration_sec: dur,
                play_count,
                reason: Some("百万录音棚".to_string()),
                tags,
                typename: "音乐现场".to_string(),
                audio_traits,
            });
        }
    }
    Ok(out)
}

/// Fetches the "百万录音棚" Hi-Fi studio series by concurrently resolving UP host `JLRS-jayfm`'s
/// archive uploads AND searching `"百万录音棚"`, then deduplicating by `bvid` and prioritizing
/// `JLRS-jayfm` and high-bitrate / Hi-Res studio recordings.
pub(crate) async fn fetch_million_studio_videos(
    cookie: Option<&str>,
) -> Result<Vec<ParsedVideoItem>, String> {
    let _ = ensure_buvid().await;
    let _ = ensure_wbi_mixin_key(cookie, false).await;

    let up_fut = async {
        if let Ok(Some((mid, uname))) = resolve_up_by_name(BILI_MILLION_STUDIO_UP_NAME, cookie).await
        {
            match fetch_up_space_videos(&mid, 30, cookie).await {
                Ok(mut list) if !list.is_empty() => {
                    for item in &mut list {
                        if item.author.trim().is_empty() {
                            item.author = uname.clone();
                        }
                    }
                    return list;
                }
                _ => {}
            }
        }
        // Fallback when unauthenticated space archive search hits anti-bot risk control
        search_videos_wbi(BILI_MILLION_STUDIO_UP_NAME, 1, 24, cookie)
            .await
            .unwrap_or_default()
    };

    let (up_videos, search_res) = tokio::join!(
        up_fut,
        search_videos_wbi("百万录音棚", 1, 24, cookie),
    );
    let search_videos = search_res.unwrap_or_default();
    let merged = merge_and_rank_million_studio_items(&up_videos, &search_videos, 40);
    if merged.is_empty() {
        return Err("暂时无法加载百万录音棚系列，请稍后重试".to_string());
    }
    Ok(merged)
}

#[cfg(test)]
pub(crate) fn build_million_studio_home_section(
    studio_items: &[ParsedVideoItem],
) -> Option<HomeSection> {
    if studio_items.is_empty() {
        return None;
    }
    let cards: Vec<PlatformCard> = studio_items
        .iter()
        .take(12)
        .map(|v| {
            let badge = if is_million_studio_up_author(&v.author) {
                "JLRS 录音棚"
            } else {
                "百万录音棚"
            };
            v.to_hires_platform_card(badge)
        })
        .collect();
    let tracks: Vec<AgentTrackInput> = studio_items
        .iter()
        .take(12)
        .map(ParsedVideoItem::to_track)
        .collect();
    Some(HomeSection {
        id: "bili_million_studio".to_string(),
        title: "百万录音棚 · Hi-Fi 母带现场".to_string(),
        subtitle: "JLRS-jayfm 等百万级录音棚实录 · 发烧试音与 Hi-Res 纯享".to_string(),
        layout: HomeSectionLayout::SquareShelf,
        items: cards,
        tracks,
        more: ShelfMoreTarget::OpenContainer {
            kind: BILI_HIRES_KIND.to_string(),
            id: BILI_MILLION_STUDIO_ID.to_string(),
            title: "百万录音棚".to_string(),
        },
    })
}

#[cfg(test)]
fn build_hires_browse_section(cover_pool: &[Option<String>]) -> HomeSection {
    let cards: Vec<PlatformCard> = build_hires_category_cards(cover_pool, None)
        .into_iter()
        .map(PlatformCard::from)
        .collect();
    HomeSection {
        id: "bili_browse_hires_zone".to_string(),
        title: "Hi-Res 无损专区".to_string(),
        subtitle: "无损母带 · 音乐现场 · 器乐古典 · 原创翻唱 · ACG 原声".to_string(),
        layout: HomeSectionLayout::NewFeatureHero,
        items: cards,
        tracks: Vec::new(),
        more: ShelfMoreTarget::OpenContainer {
            kind: BILI_HIRES_KIND.to_string(),
            id: BILI_HIRES_DEFAULT_ID.to_string(),
            title: "Hi-Res 无损专区".to_string(),
        },
    }
}

fn build_hires_detail(
    category: Option<&BiliHiResCategory>,
    custom_id: &str,
    items: Vec<ParsedVideoItem>,
    cover_pool: &[Option<String>],
    logged_in: bool,
) -> BiliDetail {
    let (canonical_id, title, base_sub, extra_cat_tag) = match category {
        Some(cat) => (
            cat.id.to_string(),
            cat.title.to_string(),
            cat.subtitle.to_string(),
            cat.extra_tag,
        ),
        None => (
            custom_id.to_string(),
            format!("Hi-Res · {custom_id}"),
            "B 站 Hi-Res 精选 · 无损纯音频".to_string(),
            None,
        ),
    };

    let artwork_url = items
        .iter()
        .find_map(|v| v.artwork_url.clone())
        .or_else(|| cover_pool.first().cloned().flatten());
    let tracks: Vec<AgentTrackInput> = items.iter().map(ParsedVideoItem::to_track).collect();
    let total = tracks.len();
    let lossless_tagged_count = tracks
        .iter()
        .filter(|t| {
            t.audio_traits
                .iter()
                .any(|tr| tr == "hi-res-lossless" || tr == "lossless")
        })
        .count();

    let subtitle = if lossless_tagged_count > 0 {
        format!("{base_sub} · 共 {total} 首（{lossless_tagged_count} 首无损标识）")
    } else {
        format!("{base_sub} · 共 {total} 首音乐")
    };
    let description = if logged_in {
        "精选 B 站音乐区 Hi-Res / FLAC 无损音频内容；音质设为「无损 FLAC · 杜比」时大会员将优先解析 30251 无损流，非大会员自动回落至高码率纯音频。"
            .to_string()
    } else {
        "精选 B 站音乐区 Hi-Res / FLAC 无损音频内容；免登录即可收听纯音频流，登录 B 站大会员可进一步解锁 30251 无损 FLAC。"
            .to_string()
    };

    let mut extra_tags = vec![
        "Hi-Res".to_string(),
        "FLAC 30251".to_string(),
        if logged_in {
            "无损优先".to_string()
        } else {
            "免登录可播".to_string()
        },
    ];
    if let Some(tag) = extra_cat_tag {
        extra_tags.push(tag.to_string());
    }

    let exclude_id = category.map(|c| c.id);
    let sub_cat_cards = build_hires_category_cards(cover_pool, exclude_id);
    let video_cards: Vec<BiliCard> = items
        .iter()
        .take(20)
        .map(|v| v.to_hires_card("音乐精选"))
        .collect();

    let mut release_sections = Vec::new();
    if !sub_cat_cards.is_empty() {
        release_sections.push(PlatformReleaseSection {
            key: "hires-categories".to_string(),
            title: if exclude_id == Some(BILI_HIRES_DEFAULT_ID) {
                "Hi-Res 分类精选".to_string()
            } else {
                "更多 Hi-Res 分类".to_string()
            },
            items: sub_cat_cards.iter().map(BiliCard::to_platform_card).collect(),
        });
    }
    if !video_cards.is_empty() {
        release_sections.push(PlatformReleaseSection {
            key: "hires-videos".to_string(),
            title: "视频分 P 与合集".to_string(),
            items: video_cards.iter().map(BiliCard::to_platform_card).collect(),
        });
    }

    let mut related_cards = Vec::with_capacity(sub_cat_cards.len() + video_cards.len());
    related_cards.extend(sub_cat_cards);
    related_cards.extend(video_cards);

    BiliDetail {
        id: canonical_id,
        kind: BILI_HIRES_KIND.to_string(),
        title,
        subtitle,
        description,
        artwork_url,
        tracks,
        related_cards,
        release_sections,
        creator_name: None,
        creator_id: None,
        creator_kind: None,
        extra_tags,
        initial_track_index: None,
        total_track_count: Some(total),
    }
}

async fn fetch_hires_home_candidates(cookie: Option<&str>) -> Result<Vec<ParsedVideoItem>, String> {
    search_videos_wbi_ex("Hi-Res 无损 音乐", Some(3), "totalrank", 1, 20, cookie).await
}

/// Fetches the Bilibili Hi-Res Zone (`bili-hires`) detail container for the flagship root (`"hires"`/`"all"`/`""`),
/// a curated sub-category (`"live"`, `"instrumental"`, `"original"`, `"acg"`), or a custom music tag.
/// Uses WBI-signed music-zone search concurrently with official ranking/region dynamic feeds so it
/// stays populated and resilient both logged-in and logged-out.
pub async fn fetch_hires_detail(raw_id: &str, cookie: Option<&str>) -> Result<BiliDetail, String> {
    let clean = raw_id.trim();
    if clean.chars().any(char::is_control) || clean.chars().count() > 64 {
        return Err("无效的 B 站 Hi-Res 专区分类 ID".to_string());
    }

    let _ = ensure_buvid().await;
    let _ = ensure_wbi_mixin_key(cookie, false).await;

    let logged_in = cookie
        .map(normalize_bili_cookie)
        .is_some_and(|c| has_sessdata_cookie(&c));

    let category = resolve_hires_category(clean);
    if category.is_some_and(|c| c.id == BILI_MILLION_STUDIO_ID) {
        let studio_items = fetch_million_studio_videos(cookie).await?;
        let cover_pool = collect_unique_covers(&[&studio_items], 12);
        return Ok(build_hires_detail(category, clean, studio_items, &cover_pool, logged_in));
    }

    let (primary_res, secondary_res, region_res, rank_res) = if let Some(cat) = category {
        tokio::join!(
            search_videos_wbi_ex(cat.primary_keyword, Some(cat.tid), "totalrank", 1, 24, cookie),
            search_videos_wbi_ex(cat.secondary_keyword, Some(3), "click", 1, 20, cookie),
            fetch_music_region_dynamic(cat.fallback_rid, 20, cookie),
            fetch_music_ranking(cookie),
        )
    } else {
        let kw1 = format!("Hi-Res 无损 {clean}");
        let kw2 = format!("FLAC {clean}");
        tokio::join!(
            search_videos_wbi_ex(&kw1, Some(3), "totalrank", 1, 24, cookie),
            search_videos_wbi_ex(&kw2, Some(3), "click", 1, 20, cookie),
            fetch_music_region_dynamic(3, 16, cookie),
            fetch_music_ranking(cookie),
        )
    };

    let mut primary = primary_res.unwrap_or_default();
    primary.extend(secondary_res.unwrap_or_default());
    let region_items = region_res.unwrap_or_default();
    let rank_items = rank_res.unwrap_or_default();

    // Final resilience fallback when both WBI searches and primary music endpoints came back empty
    let (extra_dyn, extra_pop) = if primary.is_empty() && region_items.is_empty() && rank_items.is_empty() {
        let (d, p) = tokio::join!(
            fetch_music_region_dynamic(3, 24, cookie),
            fetch_popular_videos(1, 20, cookie),
        );
        (d.unwrap_or_default(), p.unwrap_or_default())
    } else {
        (Vec::new(), Vec::new())
    };

    let preferred_typename = category.and_then(|c| c.preferred_typename);
    let merged = merge_and_rank_hires_items(
        &primary,
        &[&region_items, &rank_items, &extra_dyn, &extra_pop],
        preferred_typename,
        40,
    );
    if merged.is_empty() {
        return Err("暂时无法加载 B 站 Hi-Res 无损专区，请检查网络后重试".to_string());
    }

    let cover_pool = collect_unique_covers(&[&merged, &rank_items, &region_items, &extra_pop], 12);
    Ok(build_hires_detail(category, clean, merged, &cover_pool, logged_in))
}

async fn fetch_discover_genre_items(
    cache_key: &str,
    keyword: &str,
    cookie: Option<&str>,
) -> Vec<ParsedVideoItem> {
    if let Ok(guard) = DISCOVER_GENRE_CACHE.read() {
        if let Some((items, ts)) = guard.get(cache_key) {
            if ts.elapsed() < DISCOVER_GENRE_CACHE_TTL && !items.is_empty() {
                return items.clone();
            }
        }
    }
    let items = search_videos_wbi(keyword, 1, 16, cookie)
        .await
        .unwrap_or_default();
    if !items.is_empty() {
        if let Ok(mut guard) = DISCOVER_GENRE_CACHE.write() {
            if guard.len() > 32 {
                guard.retain(|_, (_, ts)| ts.elapsed() < DISCOVER_GENRE_CACHE_TTL);
            }
            guard.insert(cache_key.to_string(), (items.clone(), Instant::now()));
        }
    }
    items
}

/// Fetches chronological video upload cards from followed UP hosts for Bilibili `资料库 -> 动态`.
pub async fn fetch_dynamic_cards(cookie: &str) -> Result<Vec<BiliCard>, String> {
    let norm = normalize_bili_cookie(cookie);
    if !has_sessdata_cookie(&norm) {
        return Ok(Vec::new());
    }
    let items = fetch_dynamic_video_feed(&norm).await?;
    Ok(items.iter().map(|v| v.to_card(Some("动态"))).collect())
}

/// Fetches curated sleep / ASMR / white-noise cards for Bilibili `资料库 -> 助眠精选`.
pub async fn fetch_sleep_picks(cookie: Option<&str>) -> Vec<BiliCard> {
    let asmr_spec = &BILI_DISCOVER_GENRES[2];
    let focus_spec = &BILI_DISCOVER_GENRES[1];
    let (asmr, focus, bedtime) = tokio::join!(
        fetch_discover_genre_items(asmr_spec.section_id, asmr_spec.keyword, cookie),
        fetch_discover_genre_items(focus_spec.section_id, focus_spec.keyword, cookie),
        fetch_discover_genre_items("bili_sleep_bedtime", "睡前故事 有声书 助眠", cookie),
    );
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let pools: [(&[ParsedVideoItem], &str); 3] = [
        (&asmr, "ASMR"),
        (&focus, "白噪音"),
        (&bedtime, "睡前故事"),
    ];
    let max_len = pools.iter().map(|(p, _)| p.len()).max().unwrap_or(0);
    for idx in 0..max_len {
        for (pool, badge) in &pools {
            if let Some(item) = pool.get(idx) {
                if seen.insert(item.bvid.clone()) {
                    out.push(item.to_card(Some(badge)));
                    if out.len() >= 24 {
                        return out;
                    }
                }
            }
        }
    }
    if out.is_empty() {
        let covers: HashMap<String, String> = HashMap::new();
        for card in build_channel_cards_with_covers(false, &covers) {
            out.push(BiliCard {
                id: card.id,
                kind: card.kind,
                title: card.title,
                subtitle: card.subtitle,
                description: card.description,
                artwork_url: card.artwork_url,
                badge: card.badge,
                track_input: card.track_input,
            });
        }
    }
    out
}

/// Pure offline builder for Bilibili's reorganized `主页` (`home_sections`):
/// single Hero anchor (`为你推荐` / `精选推荐`), `继续收听`, `关注动态`, `Hi-Res 精选`,
/// `音乐热门榜`, separate `我的收藏夹` & `订阅的合集`, and `音乐区新作`, with cross-shelf
/// `bvid` deduplication and zero redundant `快捷入口` or non-music noise.
#[allow(clippy::too_many_arguments)]
pub(crate) fn build_bili_home_sections(
    logged_in: bool,
    rcmd: &[ParsedVideoItem],
    hires_items: &[ParsedVideoItem],
    million_studio_items: &[ParsedVideoItem],
    music_rank: &[ParsedVideoItem],
    music_dyn: &[ParsedVideoItem],
    popular: &[ParsedVideoItem],
    fav_folders: &[BiliCard],
    history_bundle: &PlayHistoryBundle,
    dynamic_feed: &[ParsedVideoItem],
) -> (Vec<HomeSection>, Vec<AgentTrackInput>) {
    let mut home_sections: Vec<HomeSection> = Vec::new();
    let mut tracks: Vec<AgentTrackInput> = Vec::new();
    let mut seen_pool_bv: HashSet<String> = HashSet::new();
    let mut shown_bv: HashSet<String> = HashSet::new();

    fn push_tracks(
        items: &[ParsedVideoItem],
        limit: usize,
        seen_bv: &mut HashSet<String>,
        tracks: &mut Vec<AgentTrackInput>,
    ) {
        for item in items.iter().take(limit) {
            if seen_bv.insert(item.bvid.clone()) {
                tracks.push(item.to_track());
            }
        }
    }

    // 1. Single Hero Anchor: Personalized / Featured Recommendations
    let hero_source: Vec<ParsedVideoItem> = rcmd
        .iter()
        .chain(music_rank.iter())
        .filter(|v| shown_bv.insert(v.bvid.clone()))
        .take(12)
        .cloned()
        .collect();
    if !hero_source.is_empty() {
        push_tracks(&hero_source, 10, &mut seen_pool_bv, &mut tracks);
        let cards: Vec<PlatformCard> = hero_source
            .iter()
            .map(|v| v.to_platform_card(Some("推荐")))
            .collect();
        let sec_tracks: Vec<AgentTrackInput> =
            hero_source.iter().map(ParsedVideoItem::to_track).collect();
        home_sections.push(HomeSection {
            id: "bili_rcmd".to_string(),
            title: if logged_in {
                "为你推荐".to_string()
            } else {
                "精选推荐".to_string()
            },
            subtitle: if logged_in {
                "根据你的 B 站收听偏好推荐".to_string()
            } else {
                "登录后获取个性化推荐与云端同步".to_string()
            },
            layout: HomeSectionLayout::NewFeatureHero,
            items: cards,
            tracks: sec_tracks,
            more: ShelfMoreTarget::ExpandInline,
        });
    }

    // 2. Continue Listening (logged-in cloud history preview)
    if logged_in && !history_bundle.recent_tracks.is_empty() {
        let hist_tracks: Vec<AgentTrackInput> = history_bundle
            .recent_tracks
            .iter()
            .take(9)
            .map(|e| e.track.clone())
            .collect();
        let hist_cards: Vec<PlatformCard> = history_bundle
            .recent_tracks
            .iter()
            .take(9)
            .map(|e| PlatformCard {
                id: e.track.id.clone(),
                kind: "bili-song".to_string(),
                title: e.track.name.clone(),
                subtitle: match e.subtitle_badge.as_deref() {
                    Some(b) if !b.is_empty() => format!("{} · {b}", e.track.artist_name),
                    _ => e.track.artist_name.clone(),
                },
                description: String::new(),
                artwork_url: e.track.artwork_url.clone(),
                badge: e.subtitle_badge.clone(),
                track_input: Some(e.track.clone()),
                play_count: None,
                item_count: None,
                motion_video_url: None,
                motion_tall_video_url: None,
            })
            .collect();
        for tr in &hist_tracks {
            if let Some(bv) = tr.catalog_id.as_ref() {
                if seen_pool_bv.insert(bv.clone()) {
                    tracks.push(tr.clone());
                }
            }
        }
        home_sections.push(HomeSection {
            id: "bili_recent_history".to_string(),
            title: "继续收听".to_string(),
            subtitle: "最近观看与收听记录".to_string(),
            layout: HomeSectionLayout::TrackGrid,
            items: hist_cards,
            tracks: hist_tracks,
            more: ShelfMoreTarget::OpenRoute(LibraryTabKind::RecentHistory),
        });
    }

    // 3. Followed UP Dynamic Feed (logged-in)
    if logged_in && !dynamic_feed.is_empty() {
        let dyn_items: Vec<ParsedVideoItem> = dynamic_feed.iter().take(12).cloned().collect();
        push_tracks(&dyn_items, 8, &mut seen_pool_bv, &mut tracks);
        let feed_cards: Vec<PlatformCard> = dyn_items
            .iter()
            .map(|v| v.to_platform_card(Some("动态")))
            .collect();
        let feed_tracks: Vec<AgentTrackInput> =
            dyn_items.iter().map(ParsedVideoItem::to_track).collect();
        home_sections.push(HomeSection {
            id: "bili_dynamic_feed".to_string(),
            title: "关注动态".to_string(),
            subtitle: "你关注的 UP 主最新投稿".to_string(),
            layout: HomeSectionLayout::SquareShelf,
            items: feed_cards,
            tracks: feed_tracks,
            more: ShelfMoreTarget::OpenRoute(LibraryTabKind::Albums),
        });
    }

    // 4. Hi-Res Picks (merges Hi-Res + top million-studio recordings into one crisp shelf)
    let mut hires_picks: Vec<ParsedVideoItem> = hires_items
        .iter()
        .chain(million_studio_items.iter())
        .filter(|v| shown_bv.insert(v.bvid.clone()))
        .take(12)
        .cloned()
        .collect();
    if hires_picks.is_empty() {
        let mut local_seen = HashSet::new();
        hires_picks = hires_items
            .iter()
            .chain(million_studio_items.iter())
            .filter(|v| local_seen.insert(v.bvid.clone()))
            .take(12)
            .cloned()
            .collect();
    }
    if !hires_picks.is_empty() {
        push_tracks(&hires_picks, 10, &mut seen_pool_bv, &mut tracks);
        let cards: Vec<PlatformCard> = hires_picks
            .iter()
            .map(|v| {
                let badge = if is_million_studio_up_author(&v.author) {
                    "JLRS 录音棚"
                } else {
                    "Hi-Res"
                };
                v.to_hires_platform_card(badge)
            })
            .collect();
        let sec_tracks: Vec<AgentTrackInput> =
            hires_picks.iter().map(ParsedVideoItem::to_track).collect();
        home_sections.push(HomeSection {
            id: "bili_hires_zone".to_string(),
            title: "Hi-Res 精选".to_string(),
            subtitle: "高解析度音乐与录音室实录".to_string(),
            layout: HomeSectionLayout::SquareShelf,
            items: cards,
            tracks: sec_tracks,
            more: ShelfMoreTarget::OpenContainer {
                kind: BILI_HIRES_KIND.to_string(),
                id: BILI_HIRES_DEFAULT_ID.to_string(),
                title: "Hi-Res 精选".to_string(),
            },
        });
    }

    // 5. Music Zone Ranking (`rid=3`)
    if !music_rank.is_empty() {
        push_tracks(music_rank, 12, &mut seen_pool_bv, &mut tracks);
        let rank_tracks: Vec<AgentTrackInput> = music_rank
            .iter()
            .take(12)
            .map(ParsedVideoItem::to_track)
            .collect();
        let rank_cards: Vec<PlatformCard> = music_rank
            .iter()
            .take(12)
            .enumerate()
            .map(|(idx, v)| {
                let mut card = v.to_platform_card(Some(&format!("#{}", idx + 1)));
                card.id = v.to_track().id;
                card.kind = "bili-song".to_string();
                card
            })
            .collect();
        home_sections.push(HomeSection {
            id: "bili_music_ranking".to_string(),
            title: "音乐热门榜".to_string(),
            subtitle: "B 站音乐区排行榜".to_string(),
            layout: HomeSectionLayout::RankedTracks,
            items: rank_cards,
            tracks: rank_tracks,
            more: ShelfMoreTarget::OpenContainer {
                kind: "bili-ranking".to_string(),
                id: "3".to_string(),
                title: "音乐热门榜".to_string(),
            },
        });
    }

    // 6. Separate User Favorites (`bili-fav`) & Subscribed Collections (`bili-season` >= 2 eps)
    let only_favs: Vec<PlatformCard> = fav_folders
        .iter()
        .filter(|c| !is_bili_collection_kind(&c.kind) && c.kind != "bili-history")
        .take(12)
        .map(BiliCard::to_platform_card)
        .collect();
    if !only_favs.is_empty() {
        home_sections.push(HomeSection {
            id: "bili_favorites".to_string(),
            title: "我的收藏夹".to_string(),
            subtitle: "已同步的 B 站收藏夹".to_string(),
            layout: HomeSectionLayout::SquareShelf,
            items: only_favs,
            tracks: Vec::new(),
            more: ShelfMoreTarget::OpenRoute(LibraryTabKind::Playlists),
        });
    }

    let only_seasons: Vec<PlatformCard> = fav_folders
        .iter()
        .filter(|c| is_bili_collection_kind(&c.kind))
        .take(12)
        .map(BiliCard::to_platform_card)
        .collect();
    if !only_seasons.is_empty() {
        home_sections.push(HomeSection {
            id: "bili_seasons".to_string(),
            title: "订阅的合集".to_string(),
            subtitle: "已订阅的多集视频合集".to_string(),
            layout: HomeSectionLayout::SquareShelf,
            items: only_seasons,
            tracks: Vec::new(),
            more: ShelfMoreTarget::ExpandInline,
        });
    }

    // 7. Music Zone Fresh Releases (falls back to popular music items only when sparse)
    let mut fresh_items: Vec<ParsedVideoItem> = music_dyn
        .iter()
        .filter(|v| shown_bv.insert(v.bvid.clone()))
        .take(12)
        .cloned()
        .collect();
    if fresh_items.len() < 6 {
        for v in popular {
            if is_music_typename(&v.typename) && shown_bv.insert(v.bvid.clone()) {
                fresh_items.push(v.clone());
                if fresh_items.len() >= 12 {
                    break;
                }
            }
        }
    }
    if fresh_items.is_empty() {
        fresh_items = music_dyn.iter().take(12).cloned().collect();
    }
    if !fresh_items.is_empty() {
        push_tracks(&fresh_items, 10, &mut seen_pool_bv, &mut tracks);
        let dyn_cards: Vec<PlatformCard> = fresh_items
            .iter()
            .map(|v| v.to_platform_card(Some("音乐")))
            .collect();
        let dyn_tracks: Vec<AgentTrackInput> =
            fresh_items.iter().map(ParsedVideoItem::to_track).collect();
        home_sections.push(HomeSection {
            id: "bili_music_dynamic".to_string(),
            title: "音乐区新作".to_string(),
            subtitle: "音乐分区近期热门投稿".to_string(),
            layout: HomeSectionLayout::SquareShelf,
            items: dyn_cards,
            tracks: dyn_tracks,
            more: ShelfMoreTarget::ExpandInline,
        });
    }

    (home_sections, tracks)
}

/// Pure offline builder for Bilibili `新发现` (`browse_sections`): strictly the 5 genre
/// recommendation shelves in exact top-to-bottom order:
/// 1. `HiRes录音室`
/// 2. `专注音频与白噪音`
/// 3. `ASMR助眠`
/// 4. `博客杂谈`
/// 5. `听书`
pub(crate) fn build_bili_discover_sections(
    genre_items: [&[ParsedVideoItem]; 5],
    resolved_covers: &HashMap<String, String>,
) -> Vec<HomeSection> {
    let mut sections = Vec::with_capacity(5);
    for (idx, spec) in BILI_DISCOVER_GENRES.iter().enumerate() {
        let mut seen = HashSet::new();
        let raw_items: Vec<&ParsedVideoItem> = genre_items[idx]
            .iter()
            .filter(|v| seen.insert(v.bvid.clone()))
            .take(12)
            .collect();
        let (cards, tracks) = if !raw_items.is_empty() {
            let cards = raw_items
                .iter()
                .map(|v| {
                    if idx == 0 {
                        let badge = if is_million_studio_up_author(&v.author) {
                            "JLRS 录音棚"
                        } else {
                            spec.badge
                        };
                        v.to_hires_platform_card(badge)
                    } else {
                        v.to_platform_card(Some(spec.badge))
                    }
                })
                .collect();
            let tracks = raw_items.iter().map(|v| v.to_track()).collect();
            (cards, tracks)
        } else {
            // Curated preset fallback when search returns empty so all 5 genre rows stay visible.
            let mut fb: Vec<PlatformCard> = if idx == 0 {
                build_hires_category_cards_with_covers(resolved_covers, None)
                    .into_iter()
                    .map(PlatformCard::from)
                    .collect()
            } else {
                Vec::new()
            };
            for preset_id in spec.fallback_preset_ids {
                if fb.iter().any(|c| c.id == *preset_id) {
                    continue;
                }
                if let Some(p) = BILI_CHANNEL_PRESETS.iter().find(|p| p.id == *preset_id) {
                    fb.push(PlatformCard {
                        id: p.id.to_string(),
                        kind: if p.id == BILI_MILLION_STUDIO_ID {
                            BILI_HIRES_KIND.to_string()
                        } else {
                            "bili-channel".to_string()
                        },
                        title: p.title.to_string(),
                        subtitle: p.subtitle.to_string(),
                        description: String::new(),
                        artwork_url: resolved_covers
                            .get(p.id)
                            .and_then(|u| normalize_bili_cover_url(Some(u))),
                        badge: Some(p.badge.to_string()),
                        track_input: None,
                        play_count: None,
                        item_count: None,
                        motion_video_url: None,
                        motion_tall_video_url: None,
                    });
                }
            }
            (fb, Vec::new())
        };
        sections.push(HomeSection {
            id: spec.section_id.to_string(),
            title: spec.title.to_string(),
            subtitle: spec.subtitle.to_string(),
            layout: HomeSectionLayout::SquareShelf,
            items: cards,
            tracks,
            more: ShelfMoreTarget::OpenContainer {
                kind: spec.more_kind.to_string(),
                id: spec.more_id.to_string(),
                title: spec.title.to_string(),
            },
        });
    }
    sections
}

pub async fn fetch_home_bundle(cookie: Option<&str>) -> Result<BiliHomeBundle, String> {
    // Pre-warm buvid + WBI keys once before parallel fetches to avoid thundering-herd nav calls
    let _ = ensure_buvid().await;
    let _ = ensure_wbi_mixin_key(cookie, false).await;

    let norm_cookie = cookie.map(normalize_bili_cookie);
    let logged_in_cookie = norm_cookie.as_deref().filter(|c| has_sessdata_cookie(c));

    let focus_spec = &BILI_DISCOVER_GENRES[1];
    let asmr_spec = &BILI_DISCOVER_GENRES[2];
    let podcast_spec = &BILI_DISCOVER_GENRES[3];
    let audiobook_spec = &BILI_DISCOVER_GENRES[4];

    let (
        rcmd_res,
        music_rank_res,
        music_dyn_res,
        popular_res,
        hires_res,
        million_studio_res,
        focus_items,
        asmr_items,
        podcast_items,
        audiobook_items,
        fav_res,
        history_res,
        dynamic_res,
    ) = tokio::join!(
        fetch_home_rcmd_feed(cookie),
        fetch_music_ranking(cookie),
        fetch_music_region_dynamic(3, 16, cookie),
        fetch_popular_videos(1, 16, cookie),
        fetch_hires_home_candidates(cookie),
        fetch_million_studio_videos(cookie),
        fetch_discover_genre_items(focus_spec.section_id, focus_spec.keyword, cookie),
        fetch_discover_genre_items(asmr_spec.section_id, asmr_spec.keyword, cookie),
        fetch_discover_genre_items(podcast_spec.section_id, podcast_spec.keyword, cookie),
        fetch_discover_genre_items(audiobook_spec.section_id, audiobook_spec.keyword, cookie),
        async {
            if let Some(c) = logged_in_cookie {
                fetch_user_favorites(c).await
            } else {
                Ok(Vec::new())
            }
        },
        async {
            if let Some(c) = logged_in_cookie {
                fetch_watch_history(c, 12).await
            } else {
                Ok(PlayHistoryBundle::default())
            }
        },
        async {
            if let Some(c) = logged_in_cookie {
                fetch_dynamic_video_feed(c).await
            } else {
                Ok(Vec::new())
            }
        }
    );

    let rcmd = rcmd_res.unwrap_or_default();
    let music_rank = music_rank_res.unwrap_or_default();
    let music_dyn = music_dyn_res.unwrap_or_default();
    let popular = popular_res.unwrap_or_default();
    let hires_primary = hires_res.unwrap_or_default();
    let million_studio_items = million_studio_res.unwrap_or_default();
    let fav_folders = fav_res.unwrap_or_default();
    let history_bundle = history_res.unwrap_or_default();
    let dynamic_feed = dynamic_res.unwrap_or_default();

    let hires_items = merge_and_rank_hires_items(
        &hires_primary,
        &[&music_rank, &music_dyn, &rcmd, &popular],
        None,
        12,
    );
    let mut resolved_covers: HashMap<String, String> = HashMap::new();
    if let Some(hires_art) = hires_items.iter().find_map(|v| v.artwork_url.clone()) {
        store_cached_channel_cover(BILI_HIRES_DEFAULT_ID, &hires_art);
        resolved_covers.insert(BILI_HIRES_DEFAULT_ID.to_string(), hires_art);
    }
    if let Some(studio_art) = million_studio_items.iter().find_map(|v| v.artwork_url.clone()) {
        store_cached_channel_cover(BILI_MILLION_STUDIO_ID, &studio_art);
        resolved_covers.insert(BILI_MILLION_STUDIO_ID.to_string(), studio_art);
    }

    let (home_sections, tracks) = build_bili_home_sections(
        logged_in_cookie.is_some(),
        &rcmd,
        &hires_items,
        &million_studio_items,
        &music_rank,
        &music_dyn,
        &popular,
        &fav_folders,
        &history_bundle,
        &dynamic_feed,
    );

    // Build `HiRes录音室` feed prioritizing 百万录音棚 / JLRS-jayfm followed by Hi-Res studio tracks
    let mut studio_feed: Vec<ParsedVideoItem> = Vec::with_capacity(16);
    let mut studio_seen = HashSet::new();
    for v in million_studio_items.iter().chain(hires_items.iter()) {
        if studio_seen.insert(v.bvid.clone()) {
            studio_feed.push(v.clone());
            if studio_feed.len() >= 12 {
                break;
            }
        }
    }

    let browse_sections = build_bili_discover_sections(
        [
            &studio_feed,
            &focus_items,
            &asmr_items,
            &podcast_items,
            &audiobook_items,
        ],
        &resolved_covers,
    );

    if home_sections.is_empty() && tracks.is_empty() && fav_folders.is_empty() {
        return Err("暂时无法获取 B 站音频推荐，请检查网络后重试".to_string());
    }

    let shelves: Vec<EditorialShelf> = home_sections
        .iter()
        .map(HomeSection::to_editorial_shelf)
        .collect();
    let browse_shelves: Vec<EditorialShelf> = browse_sections
        .iter()
        .map(HomeSection::to_editorial_shelf)
        .collect();
    let albums: Vec<PlatformCard> = dynamic_feed
        .iter()
        .take(24)
        .map(|v| v.to_platform_card(Some("动态")))
        .collect();
    let playlists: Vec<PlatformCard> = fav_folders
        .iter()
        .filter(|c| !is_bili_collection_kind(&c.kind))
        .map(BiliCard::to_platform_card)
        .collect();

    let home_page = HomePageData {
        home_sections,
        browse_sections,
        albums,
        playlists,
        songs: tracks.clone(),
    };

    Ok(BiliHomeBundle {
        shelves,
        browse_shelves,
        fav_folders,
        tracks,
        home_page,
    })
}

pub async fn fetch_radio_tracks(
    cookie: Option<&str>,
    channel: Option<&str>,
) -> Result<Vec<AgentTrackInput>, String> {
    let _ = ensure_buvid().await;
    let _ = ensure_wbi_mixin_key(cookie, false).await;

    if let Some(ch) = channel.map(str::trim).filter(|s| !s.is_empty()) {
        let ch_low = ch.to_ascii_lowercase();
        if let Some(sub) = ch_low.strip_prefix("bili-hires:") {
            let detail = fetch_hires_detail(sub, cookie).await?;
            return Ok(detail.tracks);
        }
        if matches!(
            ch_low.as_str(),
            "hires" | "hi-res" | "bili-hires" | "hi-res 无损专区"
        ) {
            let detail = fetch_hires_detail(BILI_HIRES_DEFAULT_ID, cookie).await?;
            return Ok(detail.tracks);
        }
        if matches!(
            ch_low.as_str(),
            "million-studio" | "million_studio" | "百万录音棚" | "jlrs-jayfm" | "jlrs" | "jayfm"
        ) {
            let items = fetch_million_studio_videos(cookie).await?;
            return Ok(items.iter().map(ParsedVideoItem::to_track).collect());
        }
        let kw = BILI_CHANNEL_PRESETS
            .iter()
            .find(|p| p.id.eq_ignore_ascii_case(ch) || p.title.eq_ignore_ascii_case(ch))
            .map(|p| p.keyword)
            .unwrap_or(ch);
        let items = search_videos_wbi(kw, 1, 24, cookie).await?;
        let tracks: Vec<AgentTrackInput> = items.iter().map(ParsedVideoItem::to_track).collect();
        if tracks.is_empty() {
            return Err(format!("未找到「{ch}」频道的 B 站音频内容"));
        }
        return Ok(tracks);
    }

    let (r1, r2, r3) = tokio::join!(
        fetch_music_region_dynamic(3, 16, cookie),
        fetch_music_ranking(cookie),
        search_videos_wbi("深夜电台 轻音乐 助眠", 1, 12, cookie),
    );
    let a = r1.unwrap_or_default();
    let b = r2.unwrap_or_default();
    let c = r3.unwrap_or_default();

    let mut tracks = Vec::new();
    let mut seen = HashSet::new();
    let max_len = a.len().max(b.len()).max(c.len());
    for i in 0..max_len {
        for list in [&a, &b, &c] {
            if let Some(item) = list.get(i) {
                if seen.insert(item.bvid.clone()) {
                    tracks.push(item.to_track());
                }
            }
        }
    }

    if tracks.is_empty() {
        return Err("暂时无法加载 B 站声音电台，请稍后重试".to_string());
    }
    Ok(tracks)
}

/// Fetches both Bilibili Radio recommended tracks AND real per-station cover URLs for every
/// radio station card concurrently (bounded + cached) so Radio station cards never appear blank
/// or show unrelated shelf covers.
pub async fn fetch_radio_bundle(
    cookie: Option<&str>,
) -> Result<(HashMap<String, String>, Vec<AgentTrackInput>), String> {
    let _ = ensure_buvid().await;
    let _ = ensure_wbi_mixin_key(cookie, false).await;

    let specs: Vec<(&str, &str)> = BILI_CHANNEL_PRESETS
        .iter()
        .filter(|p| !p.is_music || p.id == BILI_MILLION_STUDIO_ID)
        .map(|p| (p.id, p.keyword))
        .collect();
    let (tracks_res, covers) = tokio::join!(
        fetch_radio_tracks(cookie, None),
        resolve_channel_covers(&specs, cookie),
    );
    let tracks = tracks_res?;
    Ok((covers, tracks))
}

// ============================================================================
// Smart Search & Short-Link Resolution
// ============================================================================

fn is_allowed_bili_redirect_host(host: &str) -> bool {
    let h = host.to_ascii_lowercase();
    h == "b23.tv"
        || h.ends_with(".b23.tv")
        || h == "bili2233.cn"
        || h.ends_with(".bili2233.cn")
        || h == "bilibili.com"
        || h.ends_with(".bilibili.com")
}

fn validate_short_link_url(raw: &str) -> Result<url::Url, String> {
    let parsed_url =
        url::Url::parse(raw.trim()).map_err(|e| format!("无效的 B 站短链接: {e}"))?;
    let host = parsed_url.host_str().unwrap_or_default();
    if !matches!(parsed_url.scheme(), "http" | "https")
        || !parsed_url.username().is_empty()
        || parsed_url.password().is_some()
        || !is_allowed_bili_redirect_host(host)
    {
        return Err(format!("不支持跳转到非 B 站域名或非法链接: {host}"));
    }
    Ok(parsed_url)
}

async fn resolve_short_link_target(short_url: &str) -> Result<BiliInputTarget, String> {
    let mut current = short_url.trim().to_string();
    for _ in 0..5 {
        let parsed_url = validate_short_link_url(&current)?;

        let mut resp = BILI_REDIRECT_HTTP
            .get(parsed_url.as_str())
            .header("Referer", BILI_REFERER)
            .send()
            .await
            .map_err(|e| format!("解析 b23.tv 短链接失败: {e}"))?;

        let status = resp.status();
        if status.is_redirection() {
            let Some(loc) = resp
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
            else {
                break;
            };
            let next_url = parsed_url
                .join(loc)
                .map(|u| u.to_string())
                .unwrap_or_else(|_| loc.to_string());

            if let Some(target) = parse_bili_input(&next_url) {
                if !matches!(target, BiliInputTarget::ShortLink { .. }) {
                    return Ok(target);
                }
            }
            current = next_url;
        } else if status.is_success() {
            // Bilibili's b23.tv occasionally serves HTTP 200 HTML containing `<link rel="canonical" href="...">`
            // instead of a 302 Location header. Stream incrementally capped at `B23_MAX_HTML_BYTES`
            // so oversized responses are never buffered into memory.
            let mut buf = Vec::with_capacity(
                resp.content_length()
                    .map(|n| (n as usize).min(B23_MAX_HTML_BYTES))
                    .unwrap_or(16 * 1024),
            );
            let mut read_ok = true;
            while buf.len() < B23_MAX_HTML_BYTES {
                match resp.chunk().await {
                    Ok(Some(chunk)) => {
                        let remaining = B23_MAX_HTML_BYTES - buf.len();
                        let take = chunk.len().min(remaining);
                        buf.extend_from_slice(&chunk[..take]);
                        if take < chunk.len() {
                            break;
                        }
                    }
                    Ok(None) => break,
                    Err(_) => {
                        read_ok = false;
                        break;
                    }
                }
            }
            if read_ok && !buf.is_empty() {
                let html = String::from_utf8_lossy(&buf);
                if let Some(canonical) = extract_canonical_url_from_html(&html) {
                    let resolved_url = parsed_url
                        .join(&canonical)
                        .map(|u| u.to_string())
                        .unwrap_or(canonical);
                    if let Some(target) = parse_bili_input(&resolved_url) {
                        if !matches!(target, BiliInputTarget::ShortLink { .. }) {
                            return Ok(target);
                        }
                    }
                }
            }
            break;
        } else {
            break;
        }
    }

    Err(format!("未能从短链接提取有效的 B 站视频/收藏夹/UP主地址: {short_url}"))
}

pub async fn search_page(
    query: &str,
    page: u32,
    page_size: u32,
    cookie: Option<&str>,
) -> Result<BiliSearchResult, String> {
    let raw_trimmed = query.trim();
    if raw_trimmed.is_empty() {
        return Ok(BiliSearchResult::default());
    }
    let req_page = page.max(1);
    let req_size = page_size.clamp(1, 50);

    // 1. Direct link / ID resolution on page 1 (handles stray spaces around/inside BV/AV/URLs!)
    if req_page == 1 {
        if let Some(mut target) = parse_bili_input(raw_trimmed) {
            if let BiliInputTarget::ShortLink { ref url } = target {
                target = resolve_short_link_target(url).await?;
            }
            let detail = match target {
                BiliInputTarget::VideoBv { bvid, page } => {
                    fetch_video_detail_with_page(&bvid, page, cookie).await?
                }
                BiliInputTarget::VideoAv { aid, page } => {
                    fetch_video_detail_with_page(&format!("av{aid}"), page, cookie).await?
                }
                BiliInputTarget::Favorite { media_id } => {
                    fetch_detail("bili-fav", &media_id, cookie).await?
                }
                BiliInputTarget::UpSpace { mid } => {
                    fetch_detail("bili-up", &mid, cookie).await?
                }
                BiliInputTarget::Season { mid, season_id } => {
                    fetch_detail("bili-season", &format!("{mid}:{season_id}"), cookie).await?
                }
                BiliInputTarget::Series { mid, series_id } => {
                    let key = match mid {
                        Some(m) if !m.is_empty() => format!("{m}:{series_id}"),
                        _ => series_id,
                    };
                    fetch_detail("bili-series", &key, cookie).await?
                }
                BiliInputTarget::ShortLink { url } => {
                    return Err(format!("无法继续解析短链接: {url}"));
                }
            };
            let total = detail.tracks.len() as u32;
            return Ok(BiliSearchResult {
                songs: detail.tracks.clone(),
                cards: detail.related_cards.clone(),
                direct_detail: Some(detail),
                page: 1,
                page_size: req_size,
                num_pages: 1,
                total_results: total,
                has_more: false,
            });
        }
    }

    // 2. Space-ignoring normalization + concurrent WBI video (+ page 1 UP host) search
    let norm_q = normalize_bili_search_query(raw_trimmed);
    if norm_q.is_empty() {
        return Ok(BiliSearchResult::default());
    }
    let _ = ensure_buvid().await;
    let _ = ensure_wbi_mixin_key(cookie, false).await;

    let (videos_res, users_res) = if req_page == 1 {
        tokio::join!(
            search_videos_wbi_page(&norm_q, None, "totalrank", req_page, req_size, cookie),
            search_users_wbi(&norm_q, 1, 10, cookie),
        )
    } else {
        let v = search_videos_wbi_page(&norm_q, None, "totalrank", req_page, req_size, cookie).await;
        (v, Ok(Vec::new()))
    };

    let mut page_res = match videos_res {
        Ok(v) => v,
        Err(e) => {
            if let Ok(users) = users_res {
                if !users.is_empty() {
                    let total = users.len() as u32;
                    return Ok(BiliSearchResult {
                        songs: Vec::new(),
                        cards: users,
                        direct_detail: None,
                        page: req_page,
                        page_size: req_size,
                        num_pages: 1,
                        total_results: total,
                        has_more: false,
                    });
                }
            }
            return Err(e);
        }
    };

    // Dual-query fallback: if the normalized query still contains ASCII spaces (e.g. "jay fm")
    // and yielded sparse/zero video hits, retry/merge with the fully space-stripped compact query.
    let compact_q = compact_bili_search_query(&norm_q);
    if page_res.items.len() < 6 && !compact_q.is_empty() && compact_q != norm_q {
        if let Ok(extra) =
            search_videos_wbi_page(&compact_q, None, "totalrank", req_page, req_size, cookie).await
        {
            if page_res.items.is_empty() {
                page_res = extra;
            } else {
                let mut seen: HashSet<String> =
                    page_res.items.iter().map(|i| i.bvid.clone()).collect();
                for it in extra.items {
                    if seen.insert(it.bvid.clone()) {
                        page_res.items.push(it);
                    }
                }
                page_res.total_results = page_res
                    .total_results
                    .max(extra.total_results)
                    .max(page_res.items.len() as u32);
                page_res.num_pages = page_res.num_pages.max(extra.num_pages);
            }
        }
    }

    let users = users_res.unwrap_or_default();
    let songs: Vec<AgentTrackInput> = page_res.items.iter().map(ParsedVideoItem::to_track).collect();
    let mut cards: Vec<BiliCard> = Vec::with_capacity(users.len() + page_res.items.len());
    cards.extend(users);
    cards.extend(page_res.items.iter().map(|item| {
        let badge = bili_audio_badge_from_traits(&item.audio_traits).or(Some("音频"));
        item.to_card(badge)
    }));
    let has_more = page_res.num_pages > page_res.page;

    Ok(BiliSearchResult {
        songs,
        cards,
        direct_detail: None,
        page: page_res.page,
        page_size: page_res.page_size,
        num_pages: page_res.num_pages,
        total_results: page_res.total_results,
        has_more,
    })
}

pub async fn search(query: &str, cookie: Option<&str>) -> Result<BiliSearchResult, String> {
    search_page(query, 1, BILI_SEARCH_DEFAULT_PAGE_SIZE, cookie).await
}

// ============================================================================
// Detail Views: bili-video (分P + 合集 + UP主), bili-fav, bili-up, bili-season,
// bili-series, bili-toview, bili-history, bili-dynamic, bili-ranking, bili-popular, bili-channel
// ============================================================================

#[inline]
fn strip_prefix_ignore_ascii_case<'a>(s: &'a str, prefix: &[u8]) -> Option<&'a str> {
    debug_assert!(prefix.is_ascii());
    if s.as_bytes()
        .get(..prefix.len())
        .is_some_and(|b| b.eq_ignore_ascii_case(prefix))
    {
        s.get(prefix.len()..)
    } else {
        None
    }
}

fn extract_video_lookup_query(raw_id: &str) -> Result<(String, String), String> {
    let without_query = raw_id.trim().split('?').next().unwrap_or(raw_id.trim());
    let clean = without_query
        .strip_prefix("bili:")
        .unwrap_or(without_query);
    let first_part = clean.split(':').next().unwrap_or(clean).trim();
    if first_part.len() == 12 {
        if let Some(rest) = strip_prefix_ignore_ascii_case(first_part, b"bv") {
            if rest.bytes().all(|b| b.is_ascii_alphanumeric()) {
                let bvid = format!("BV{rest}");
                return Ok(("bvid".to_string(), bvid));
            }
        }
    }
    if let Some(rest) = first_part
        .strip_prefix("av")
        .or_else(|| first_part.strip_prefix("AV"))
    {
        if !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()) {
            return Ok(("aid".to_string(), rest.to_string()));
        }
    }
    if !first_part.is_empty() && first_part.bytes().all(|b| b.is_ascii_digit()) {
        return Ok(("aid".to_string(), first_part.to_string()));
    }
    Err(format!("无效的 B 站视频 ID: {raw_id}"))
}

/// Fetches the multi-P (`pages`) list for a Bilibili video via lightweight `/x/player/pagelist`.
pub async fn fetch_video_pages(
    bvid_or_track_id: &str,
    cookie: Option<&str>,
) -> Result<Vec<BiliVideoPage>, String> {
    let (param_key, param_val) = extract_video_lookup_query(bvid_or_track_id)?;
    let bvid = if param_key == "bvid" {
        param_val
    } else {
        let aid = param_val
            .parse::<u64>()
            .map_err(|_| format!("无效的 B 站 AV 号: {bvid_or_track_id}"))?;
        av2bv(aid)
    };
    let url = format!(
        "https://api.bilibili.com/x/player/pagelist?bvid={}",
        utf8_percent_encode(&bvid, RFC3986_ENCODE_SET)
    );
    let json = bili_get_json(&url, cookie).await?;
    let code = json.get("code").and_then(Value::as_i64).unwrap_or(-1);
    if code != 0 {
        let msg = json.get("message").and_then(Value::as_str).unwrap_or("未知错误");
        return Err(format_bili_api_error("获取 B 站分 P 列表", code, msg));
    }

    let mut pages = Vec::new();
    if let Some(arr) = json.get("data").and_then(Value::as_array) {
        for (idx, p) in arr.iter().enumerate() {
            let cid = p.get("cid").and_then(Value::as_u64).unwrap_or(0);
            if cid == 0 {
                continue;
            }
            if pages.is_empty() {
                store_cached_cid(&bvid, cid);
            }
            let page = p
                .get("page")
                .and_then(Value::as_u64)
                .unwrap_or((idx + 1) as u64) as u32;
            let part = strip_html_and_unescape(p.get("part").and_then(Value::as_str).unwrap_or_default());
            let duration_sec = parse_duration_value(p.get("duration"));
            let first_frame = normalize_bili_cover_url(p.get("first_frame").and_then(Value::as_str));
            pages.push(BiliVideoPage {
                cid,
                page,
                part,
                duration_sec,
                first_frame,
            });
        }
    }
    Ok(pages)
}

async fn fetch_video_detail(id: &str, cookie: Option<&str>) -> Result<BiliDetail, String> {
    let page_hint = extract_page_param(id);
    fetch_video_detail_with_page(id, page_hint, cookie).await
}

async fn fetch_video_detail_with_page(
    id: &str,
    page_hint: Option<u32>,
    cookie: Option<&str>,
) -> Result<BiliDetail, String> {
    let (param_key, param_val) = extract_video_lookup_query(id)?;
    let url = format!(
        "https://api.bilibili.com/x/web-interface/view?{param_key}={}",
        utf8_percent_encode(&param_val, RFC3986_ENCODE_SET)
    );
    let json = bili_get_json(&url, cookie).await?;
    let code = json.get("code").and_then(Value::as_i64).unwrap_or(-1);
    if code != 0 {
        let msg = json
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("稿件不可用");
        return Err(format_bili_api_error("获取 B 站视频详情", code, msg));
    }

    let data = json
        .get("data")
        .filter(|v| v.is_object())
        .ok_or_else(|| "B 站视频详情为空".to_string())?;

    let bvid = data
        .get("bvid")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(&param_val)
        .to_string();
    let title = strip_html_and_unescape(
        data.get("title")
            .and_then(Value::as_str)
            .unwrap_or("B 站音频"),
    );
    let description = strip_html_and_unescape(
        data.get("desc")
            .and_then(Value::as_str)
            .unwrap_or_default(),
    );
    let artwork_url = normalize_bili_cover_url(data.get("pic").and_then(Value::as_str));
    let owner_mid = data.pointer("/owner/mid").and_then(Value::as_u64).unwrap_or(0);
    let owner_name = strip_html_and_unescape(
        data.pointer("/owner/name")
            .and_then(Value::as_str)
            .unwrap_or("B 站 UP 主"),
    );
    let owner_face = normalize_bili_cover_url(data.pointer("/owner/face").and_then(Value::as_str));
    let total_dur = parse_duration_value(data.get("duration"));
    let view_count = data.pointer("/stat/view").and_then(Value::as_u64).unwrap_or(0);
    let video_tags = parse_video_tags(data);
    let video_audio_traits = infer_bili_audio_traits(&title, &description, &video_tags, false);

    // Expand all 分P (pages[]) into playable audio tracks, with `/x/player/pagelist` fallback
    let mut tracks = Vec::new();
    let mut page_nums: Vec<u32> = Vec::new();
    if let Some(pages) = data.get("pages").and_then(Value::as_array) {
        let multi = pages.len() > 1;
        for (idx, p) in pages.iter().enumerate() {
            let cid = p.get("cid").and_then(Value::as_u64).unwrap_or(0);
            if cid == 0 {
                continue;
            }
            if idx == 0 {
                store_cached_cid(&bvid, cid);
            }
            let page_num = p
                .get("page")
                .and_then(Value::as_u64)
                .unwrap_or((idx + 1) as u64) as u32;
            let part = strip_html_and_unescape(p.get("part").and_then(Value::as_str).unwrap_or_default());
            let name = if multi {
                if part.is_empty() {
                    format!("P{page_num} {title}")
                } else {
                    format!("P{page_num} {part}")
                }
            } else {
                title.clone()
            };
            let dur = parse_duration_value(p.get("duration"));
            tracks.push(AgentTrackInput {
                id: format!("bili:{bvid}:{cid}"),
                catalog_id: Some(bvid.clone()),
                kind: Some("bili-video".to_string()),
                name,
                artist_name: owner_name.clone(),
                album_name: title.clone(),
                duration_sec: if dur > 0.0 { dur } else { total_dur },
                artwork_url: artwork_url.clone(),
                audio_traits: video_audio_traits.clone(),
            });
            page_nums.push(page_num);
        }
    }

    if tracks.is_empty() {
        if let Ok(fb_pages) = fetch_video_pages(&bvid, cookie).await {
            let multi = fb_pages.len() > 1;
            for p in fb_pages {
                let name = if multi {
                    if p.part.is_empty() {
                        format!("P{} {title}", p.page)
                    } else {
                        format!("P{} {}", p.page, p.part)
                    }
                } else {
                    title.clone()
                };
                tracks.push(AgentTrackInput {
                    id: format!("bili:{bvid}:{}", p.cid),
                    catalog_id: Some(bvid.clone()),
                    kind: Some("bili-video".to_string()),
                    name,
                    artist_name: owner_name.clone(),
                    album_name: title.clone(),
                    duration_sec: if p.duration_sec > 0.0 {
                        p.duration_sec
                    } else {
                        total_dur
                    },
                    artwork_url: artwork_url.clone(),
                    audio_traits: video_audio_traits.clone(),
                });
                page_nums.push(p.page);
            }
        }
    }

    if tracks.is_empty() {
        let fallback_cid = data.get("cid").and_then(Value::as_u64).unwrap_or(0);
        if fallback_cid > 0 {
            store_cached_cid(&bvid, fallback_cid);
        }
        let track_id = if fallback_cid > 0 {
            format!("bili:{bvid}:{fallback_cid}")
        } else {
            format!("bili:{bvid}")
        };
        tracks.push(AgentTrackInput {
            id: track_id,
            catalog_id: Some(bvid.clone()),
            kind: Some("bili-video".to_string()),
            name: title.clone(),
            artist_name: owner_name.clone(),
            album_name: title.clone(),
            duration_sec: total_dur,
            artwork_url: artwork_url.clone(),
            audio_traits: video_audio_traits.clone(),
        });
        page_nums.push(1);
    }

    // Resolve `?p=N` deep-link into 0-based `initial_track_index`
    let initial_track_index = page_hint.and_then(|p| {
        if tracks.is_empty() {
            return None;
        }
        page_nums
            .iter()
            .position(|&pn| pn == p)
            .or_else(|| {
                let idx = (p as usize).saturating_sub(1);
                (idx < tracks.len()).then_some(idx)
            })
    });

    let mut related_cards = Vec::new();
    if owner_mid > 0 {
        related_cards.push(BiliCard {
            id: owner_mid.to_string(),
            kind: "bili-up".to_string(),
            title: format!("UP 主 · {owner_name}"),
            subtitle: "点击查看该 UP 主的全部投稿音频".to_string(),
            description: String::new(),
            artwork_url: owner_face,
            badge: Some("UP主".to_string()),
            track_input: None,
        });
    }

    // Append 合集 (ugc_season) card + episodes ONLY when it contains >= 2 videos (单个视频不算合集)
    if let Some(season) = data
        .get("ugc_season")
        .filter(|v| v.is_object() && is_valid_bili_collection_count(count_ugc_season_episodes(v)))
    {
        let season_id = season.get("id").and_then(Value::as_u64).unwrap_or(0);
        let season_mid = season
            .get("mid")
            .and_then(Value::as_u64)
            .filter(|&m| m > 0)
            .unwrap_or(owner_mid);
        let season_title = strip_html_and_unescape(
            season
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("视频合集"),
        );
        let season_cover = normalize_bili_cover_url(season.get("cover").and_then(Value::as_str))
            .or_else(|| artwork_url.clone());
        let season_intro = strip_html_and_unescape(
            season
                .get("intro")
                .and_then(Value::as_str)
                .unwrap_or_default(),
        );
        let ep_count = count_ugc_season_episodes(season);

        if season_id > 0 {
            related_cards.push(BiliCard {
                id: format!("{season_mid}:{season_id}"),
                kind: "bili-season".to_string(),
                title: format!("合集 · {season_title}"),
                subtitle: if ep_count > 0 {
                    format!("{owner_name} · 共 {ep_count} 集")
                } else {
                    format!("{owner_name} · 打开完整合集")
                },
                description: season_intro,
                artwork_url: season_cover,
                badge: Some("合集".to_string()),
                track_input: None,
            });
        }

        if let Some(sections) = season.get("sections").and_then(Value::as_array) {
            let mut ep_added = 0usize;
            for sec in sections {
                if let Some(eps) = sec.get("episodes").and_then(Value::as_array) {
                    for ep in eps {
                        if ep_added >= 30 {
                            break;
                        }
                        let ep_bvid = ep
                            .get("bvid")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .trim()
                            .to_string();
                        if ep_bvid.is_empty() {
                            continue;
                        }
                        let ep_cid = ep.get("cid").and_then(Value::as_u64).unwrap_or(0);
                        if ep_cid > 0 {
                            store_cached_cid(&ep_bvid, ep_cid);
                        }
                        let ep_title = strip_html_and_unescape(
                            ep.get("title")
                                .or_else(|| ep.pointer("/arc/title"))
                                .and_then(Value::as_str)
                                .unwrap_or("合集分集"),
                        );
                        let ep_cover = normalize_bili_cover_url(
                            ep.pointer("/arc/pic").and_then(Value::as_str),
                        )
                        .or_else(|| artwork_url.clone());
                        let ep_dur = parse_duration_value(
                            ep.pointer("/arc/duration")
                                .or_else(|| ep.pointer("/page/duration")),
                        );
                        let ep_views = ep
                            .pointer("/arc/stat/view")
                            .and_then(Value::as_u64)
                            .unwrap_or(0);
                        let ep_track_id = if ep_cid > 0 {
                            format!("bili:{ep_bvid}:{ep_cid}")
                        } else {
                            format!("bili:{ep_bvid}")
                        };
                        related_cards.push(BiliCard {
                            id: ep_bvid.clone(),
                            kind: "bili-video".to_string(),
                            title: ep_title.clone(),
                            subtitle: format_video_subtitle(&owner_name, ep_dur, ep_views),
                            description: String::new(),
                            artwork_url: ep_cover.clone(),
                            badge: Some("合集分集".to_string()),
                            track_input: Some(AgentTrackInput {
                                id: ep_track_id,
                                catalog_id: Some(ep_bvid),
                                kind: Some("bili-video".to_string()),
                                name: ep_title,
                                artist_name: owner_name.clone(),
                                album_name: season_title.clone(),
                                duration_sec: ep_dur,
                                artwork_url: ep_cover,
                                audio_traits: Vec::new(),
                            }),
                        });
                        ep_added += 1;
                    }
                }
            }
        }
    }

    let subtitle = if tracks.len() > 1 {
        format!(
            "{} · 共 {} P",
            format_video_subtitle(&owner_name, total_dur, view_count),
            tracks.len()
        )
    } else {
        format_video_subtitle(&owner_name, total_dur, view_count)
    };
    let total_track_count = Some(tracks.len());
    let mut extra_tags = Vec::new();
    if let Some(badge) = bili_audio_badge_from_traits(&video_audio_traits) {
        extra_tags.push(badge.to_string());
    }
    if tracks.len() > 1 {
        extra_tags.push(format!("共 {} P", tracks.len()));
    }

    Ok(BiliDetail {
        id: bvid,
        kind: "bili-video".to_string(),
        title,
        subtitle,
        description,
        artwork_url,
        tracks,
        related_cards,
        release_sections: Vec::new(),
        creator_name: Some(owner_name),
        creator_id: (owner_mid > 0).then(|| owner_mid.to_string()),
        creator_kind: (owner_mid > 0).then(|| "bili-up".to_string()),
        extra_tags,
        initial_track_index,
        total_track_count,
    })
}

async fn fetch_fav_detail(media_id: &str, cookie: Option<&str>) -> Result<BiliDetail, String> {
    let clean_id = media_id
        .trim()
        .strip_prefix("ml")
        .or_else(|| media_id.trim().strip_prefix("ML"))
        .unwrap_or(media_id.trim());
    if clean_id.is_empty() || !clean_id.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!("无效的 B 站收藏夹 ID: {media_id}"));
    }

    let mut title = format!("B 站收藏夹 ml{clean_id}");
    let mut description = String::new();
    let mut owner_name = "B 站用户".to_string();
    let mut owner_mid = 0u64;
    let mut artwork_url = None;
    let mut total_count = 0u64;
    let mut tracks = Vec::new();
    let mut related_cards = Vec::new();
    let mut seen_bv = HashSet::new();

    for pn in 1..=5u32 {
        let url = format!(
            "https://api.bilibili.com/x/v3/fav/resource/list?media_id={clean_id}&pn={pn}&ps=40&platform=web"
        );
        let json = bili_get_json(&url, cookie).await?;
        let code = json.get("code").and_then(Value::as_i64).unwrap_or(-1);
        if code != 0 {
            if pn == 1 {
                let msg = json
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("收藏夹不可访问");
                return Err(format_bili_api_error("获取 B 站收藏夹", code, msg));
            }
            break;
        }

        if pn == 1 {
            if let Some(info) = json.pointer("/data/info").filter(|v| v.is_object()) {
                if let Some(t) = info.get("title").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    title = strip_html_and_unescape(t);
                }
                description = strip_html_and_unescape(
                    info.get("intro").and_then(Value::as_str).unwrap_or_default(),
                );
                if let Some(u) = info.pointer("/upper/name").and_then(Value::as_str) {
                    owner_name = strip_html_and_unescape(u);
                }
                owner_mid = info.pointer("/upper/mid").and_then(Value::as_u64).unwrap_or(0);
                artwork_url = normalize_bili_cover_url(info.get("cover").and_then(Value::as_str));
                total_count = info.get("media_count").and_then(Value::as_u64).unwrap_or(0);
            }
        }

        if let Some(medias) = json.pointer("/data/medias").and_then(Value::as_array) {
            for m in medias {
                let bvid = m
                    .get("bvid")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .trim()
                    .to_string();
                let item_title = strip_html_and_unescape(
                    m.get("title").and_then(Value::as_str).unwrap_or_default(),
                );
                let attr = m.get("attr").and_then(Value::as_i64).unwrap_or(0);
                if bvid.is_empty() || item_title.is_empty() || item_title == "已失效视频" || attr == 9 || attr == 1 {
                    continue;
                }
                if !seen_bv.insert(bvid.clone()) {
                    continue;
                }
                let upper = strip_html_and_unescape(
                    m.pointer("/upper/name")
                        .and_then(Value::as_str)
                        .unwrap_or(&owner_name),
                );
                let cover = normalize_bili_cover_url(m.get("cover").and_then(Value::as_str));
                if artwork_url.is_none() {
                    artwork_url = cover.clone();
                }
                let dur = parse_duration_value(m.get("duration"));
                let page_count = m.get("page").and_then(Value::as_u64).unwrap_or(1);
                let play_count = m.pointer("/cnt_info/play").and_then(Value::as_u64).unwrap_or(0);
                let first_cid = m.pointer("/ugc/first_cid").and_then(Value::as_u64).unwrap_or(0);
                if first_cid > 0 {
                    store_cached_cid(&bvid, first_cid);
                }
                let track_id = if first_cid > 0 {
                    format!("bili:{bvid}:{first_cid}")
                } else {
                    format!("bili:{bvid}")
                };

                let tr = AgentTrackInput {
                    id: track_id,
                    catalog_id: Some(bvid.clone()),
                    kind: Some("bili-video".to_string()),
                    name: item_title.clone(),
                    artist_name: upper.clone(),
                    album_name: title.clone(),
                    duration_sec: dur,
                    artwork_url: cover.clone(),
                    audio_traits: Vec::new(),
                };
                tracks.push(tr.clone());

                if related_cards.len() < 24 {
                    let badge = if page_count > 1 {
                        format!("共 {page_count} P")
                    } else {
                        "展开详情".to_string()
                    };
                    related_cards.push(BiliCard {
                        id: bvid,
                        kind: "bili-video".to_string(),
                        title: item_title,
                        subtitle: format_video_subtitle(&upper, dur, play_count),
                        description: strip_html_and_unescape(
                            m.get("intro").and_then(Value::as_str).unwrap_or_default(),
                        ),
                        artwork_url: cover,
                        badge: Some(badge),
                        track_input: Some(tr),
                    });
                }
            }
        }

        let has_more = json
            .pointer("/data/has_more")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if !has_more {
            break;
        }
    }

    if owner_mid > 0 {
        related_cards.insert(
            0,
            BiliCard {
                id: owner_mid.to_string(),
                kind: "bili-up".to_string(),
                title: format!("创建者 · {owner_name}"),
                subtitle: "查看 UP 主投稿音频".to_string(),
                description: String::new(),
                artwork_url: None,
                badge: Some("UP主".to_string()),
                track_input: None,
            },
        );
    }

    let subtitle = if total_count > 0 {
        format!("{owner_name} · 共 {total_count} 项（已加载 {} 首）", tracks.len())
    } else {
        format!("{owner_name} · 已加载 {} 首音频", tracks.len())
    };
    let total_track_count = Some((total_count as usize).max(tracks.len()));

    Ok(BiliDetail {
        id: clean_id.to_string(),
        kind: "bili-fav".to_string(),
        title,
        subtitle,
        description,
        artwork_url,
        tracks,
        related_cards,
        release_sections: Vec::new(),
        creator_name: Some(owner_name),
        creator_id: (owner_mid > 0).then(|| owner_mid.to_string()),
        creator_kind: (owner_mid > 0).then(|| "bili-up".to_string()),
        extra_tags: Vec::new(),
        initial_track_index: None,
        total_track_count,
    })
}

async fn fetch_up_detail(mid: &str, cookie: Option<&str>) -> Result<BiliDetail, String> {
    let clean_mid = mid.trim();
    if clean_mid.is_empty() || !clean_mid.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!("无效的 B 站 UP 主 UID: {mid}"));
    }

    let card_url = format!("https://api.bilibili.com/x/web-interface/card?mid={clean_mid}");
    let arc_params = [
        ("mid", clean_mid.to_string()),
        ("ps", "30".to_string()),
        ("pn", "1".to_string()),
        ("order", "pubdate".to_string()),
    ];
    let ss_url = format!(
        "https://api.bilibili.com/x/polymer/web-space/seasons_series_list?mid={clean_mid}&page_num=1&page_size=20"
    );

    let (card_res, arc_res, ss_res) = tokio::join!(
        bili_get_json(&card_url, cookie),
        bili_get_wbi_json(
            "https://api.bilibili.com/x/space/wbi/arc/search",
            &arc_params,
            cookie
        ),
        bili_get_json(&ss_url, cookie),
    );

    let mut up_name = format!("UP 主 {clean_mid}");
    let mut up_sign = String::new();
    let mut up_face = None;
    let mut fans = 0u64;

    if let Ok(cj) = card_res {
        if let Some(card) = cj.pointer("/data/card").filter(|v| v.is_object()) {
            if let Some(name) = card.get("name").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                up_name = strip_html_and_unescape(name);
            }
            up_sign = strip_html_and_unescape(
                card.get("sign").and_then(Value::as_str).unwrap_or_default(),
            );
            up_face = normalize_bili_cover_url(card.get("face").and_then(Value::as_str));
            fans = card
                .get("fans")
                .and_then(Value::as_u64)
                .or_else(|| cj.pointer("/data/follower").and_then(Value::as_u64))
                .unwrap_or(0);
        }
    }

    let mut tracks = Vec::new();
    let mut upload_cards = Vec::new();
    let mut seen_bv = HashSet::new();

    if let Ok(aj) = arc_res {
        if aj.get("code").and_then(Value::as_i64) == Some(0) {
            if let Some(vlist) = aj.pointer("/data/list/vlist").and_then(Value::as_array) {
                for v in vlist {
                    let bvid = v
                        .get("bvid")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .trim()
                        .to_string();
                    let title = strip_html_and_unescape(
                        v.get("title").and_then(Value::as_str).unwrap_or_default(),
                    );
                    if bvid.is_empty() || title.is_empty() || !seen_bv.insert(bvid.clone()) {
                        continue;
                    }
                    let author = strip_html_and_unescape(
                        v.get("author")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                            .unwrap_or(&up_name),
                    );
                    if up_name.starts_with("UP 主 ") && !author.is_empty() {
                        up_name = author.clone();
                    }
                    let cover = normalize_bili_cover_url(v.get("pic").and_then(Value::as_str));
                    let dur = parse_duration_value(v.get("length"));
                    let play_count = parse_play_count_value(v.get("play"));
                    let desc = strip_html_and_unescape(
                        v.get("description")
                            .and_then(Value::as_str)
                            .unwrap_or_default(),
                    );
                    let tr = AgentTrackInput {
                        id: format!("bili:{bvid}"),
                        catalog_id: Some(bvid.clone()),
                        kind: Some("bili-video".to_string()),
                        name: title.clone(),
                        artist_name: author.clone(),
                        album_name: up_name.clone(),
                        duration_sec: dur,
                        artwork_url: cover.clone(),
                        audio_traits: Vec::new(),
                    };
                    tracks.push(tr.clone());
                    if upload_cards.len() < 24 {
                        upload_cards.push(BiliCard {
                            id: bvid,
                            kind: "bili-video".to_string(),
                            title,
                            subtitle: format_video_subtitle(&author, dur, play_count),
                            description: desc,
                            artwork_url: cover,
                            badge: Some("投稿".to_string()),
                            track_input: Some(tr),
                        });
                    }
                }
            }
        }
    }

    // Fallback when unauthenticated `/x/space/wbi/arc/search` hits anti-bot risk control
    if tracks.is_empty() && !up_name.starts_with("UP 主 ") {
        if let Ok(found) = search_videos_wbi(&up_name, 1, 20, cookie).await {
            for item in found {
                if seen_bv.insert(item.bvid.clone()) {
                    tracks.push(item.to_track());
                    if upload_cards.len() < 24 {
                        upload_cards.push(item.to_card(Some("投稿")));
                    }
                }
            }
        }
    }

    // Parse UP's 合集 (`seasons_list`) & 系列 (`series_list`) for `release_sections` + `related_cards`
    let mut collection_cards: Vec<BiliCard> = Vec::new();
    if let Ok(sj) = ss_res {
        if sj.get("code").and_then(Value::as_i64) == Some(0) {
            if let Some(seasons) = sj
                .pointer("/data/items_lists/seasons_list")
                .and_then(Value::as_array)
            {
                for s in seasons {
                    let meta = s.get("meta").unwrap_or(s);
                    let Some(sid) = meta.get("season_id").and_then(Value::as_u64).filter(|&x| x > 0) else {
                        continue;
                    };
                    let title = strip_html_and_unescape(
                        meta.get("name").and_then(Value::as_str).unwrap_or("UP 主合集"),
                    );
                    let total = meta
                        .get("total")
                        .and_then(Value::as_u64)
                        .unwrap_or(0)
                        .max(
                            s.get("archives")
                                .and_then(Value::as_array)
                                .map(|a| a.len() as u64)
                                .unwrap_or(0),
                        );
                    if !is_valid_bili_collection_count(total) {
                        continue;
                    }
                    let cover = normalize_bili_cover_url(
                        meta.get("cover")
                            .and_then(Value::as_str)
                            .filter(|u| !u.trim().is_empty())
                            .or_else(|| s.pointer("/archives/0/pic").and_then(Value::as_str)),
                    );
                    let desc = strip_html_and_unescape(
                        meta.get("description").and_then(Value::as_str).unwrap_or_default(),
                    );
                    collection_cards.push(BiliCard {
                        id: format!("{clean_mid}:{sid}"),
                        kind: "bili-season".to_string(),
                        title,
                        subtitle: if total > 0 {
                            format!("{up_name} · 合集 · 共 {total} 集")
                        } else {
                            format!("{up_name} · 合集")
                        },
                        description: desc,
                        artwork_url: cover,
                        badge: Some("合集".to_string()),
                        track_input: None,
                    });
                }
            }
            if let Some(series_list) = sj
                .pointer("/data/items_lists/series_list")
                .and_then(Value::as_array)
            {
                for s in series_list {
                    let meta = s.get("meta").unwrap_or(s);
                    let Some(sid) = meta.get("series_id").and_then(Value::as_u64).filter(|&x| x > 0) else {
                        continue;
                    };
                    let title = strip_html_and_unescape(
                        meta.get("name").and_then(Value::as_str).unwrap_or("UP 主系列"),
                    );
                    let total = meta
                        .get("total")
                        .and_then(Value::as_u64)
                        .unwrap_or(0)
                        .max(
                            s.get("archives")
                                .and_then(Value::as_array)
                                .map(|a| a.len() as u64)
                                .unwrap_or(0),
                        );
                    if !is_valid_bili_collection_count(total) {
                        continue;
                    }
                    let cover = normalize_bili_cover_url(
                        s.pointer("/archives/0/pic").and_then(Value::as_str),
                    );
                    let desc = strip_html_and_unescape(
                        meta.get("description").and_then(Value::as_str).unwrap_or_default(),
                    );
                    collection_cards.push(BiliCard {
                        id: format!("{clean_mid}:{sid}"),
                        kind: "bili-series".to_string(),
                        title,
                        subtitle: if total > 0 {
                            format!("{up_name} · 系列 · 共 {total} 集")
                        } else {
                            format!("{up_name} · 视频系列")
                        },
                        description: desc,
                        artwork_url: cover,
                        badge: Some("系列".to_string()),
                        track_input: None,
                    });
                }
            }
        }
    }

    let mut release_sections = Vec::new();
    if !collection_cards.is_empty() {
        release_sections.push(PlatformReleaseSection {
            key: "collections".to_string(),
            title: "合集与系列".to_string(),
            items: collection_cards.iter().map(BiliCard::to_platform_card).collect(),
        });
    }
    if !upload_cards.is_empty() {
        release_sections.push(PlatformReleaseSection {
            key: "uploads".to_string(),
            title: "最新投稿".to_string(),
            items: upload_cards.iter().map(BiliCard::to_platform_card).collect(),
        });
    }

    let mut related_cards = Vec::with_capacity(collection_cards.len() + upload_cards.len());
    related_cards.extend(collection_cards);
    related_cards.extend(upload_cards);

    let subtitle = if fans > 0 {
        format!(
            "UID {clean_mid} · {} 粉丝 · {} 个投稿",
            format_play_count(fans).replace("播放", ""),
            tracks.len()
        )
    } else {
        format!("UID {clean_mid} · {} 个投稿音频", tracks.len())
    };
    let total_track_count = Some(tracks.len());

    Ok(BiliDetail {
        id: clean_mid.to_string(),
        kind: "bili-up".to_string(),
        title: up_name.clone(),
        subtitle,
        description: up_sign,
        artwork_url: up_face,
        tracks,
        related_cards,
        release_sections,
        creator_name: Some(up_name),
        creator_id: Some(clean_mid.to_string()),
        creator_kind: Some("bili-up".to_string()),
        extra_tags: Vec::new(),
        initial_track_index: None,
        total_track_count,
    })
}

async fn fetch_up_name_best_effort(mid: u64, cookie: Option<&str>) -> Option<String> {
    if mid == 0 {
        return None;
    }
    let url = format!("https://api.bilibili.com/x/web-interface/card?mid={mid}");
    let json = bili_get_json(&url, cookie).await.ok()?;
    json.pointer("/data/card/name")
        .and_then(Value::as_str)
        .map(strip_html_and_unescape)
        .filter(|s| !s.is_empty())
}

async fn fetch_season_detail_via_fav_endpoint(
    season_id: &str,
    cookie: Option<&str>,
) -> Result<BiliDetail, String> {
    let mut title = "B 站音频合集".to_string();
    let mut description = String::new();
    let mut artwork_url = None;
    let mut owner_name = "B 站 UP 主".to_string();
    let mut owner_mid = 0u64;
    let mut total = 0u64;
    let mut tracks = Vec::new();
    let mut related_cards = Vec::new();
    let mut seen_bv = HashSet::new();

    for pn in 1..=3u32 {
        let url = format!(
            "https://api.bilibili.com/x/space/fav/season/list?season_id={season_id}&pn={pn}&ps=50"
        );
        let json = bili_get_json(&url, cookie).await?;
        let code = json.get("code").and_then(Value::as_i64).unwrap_or(-1);
        if code != 0 {
            if pn == 1 {
                let msg = json.get("message").and_then(Value::as_str).unwrap_or("合集不可访问");
                return Err(format_bili_api_error("获取 B 站合集", code, msg));
            }
            break;
        }
        if pn == 1 {
            if let Some(info) = json.pointer("/data/info").filter(|v| v.is_object()) {
                if let Some(t) = info.get("title").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    title = strip_html_and_unescape(t);
                }
                description = strip_html_and_unescape(
                    info.get("intro").and_then(Value::as_str).unwrap_or_default(),
                );
                artwork_url = normalize_bili_cover_url(info.get("cover").and_then(Value::as_str));
                if let Some(u) = info.pointer("/upper/name").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    owner_name = strip_html_and_unescape(u);
                }
                owner_mid = info.pointer("/upper/mid").and_then(Value::as_u64).unwrap_or(0);
                total = info.get("media_count").and_then(Value::as_u64).unwrap_or(0);
            }
        }
        let Some(medias) = json.pointer("/data/medias").and_then(Value::as_array) else {
            break;
        };
        if medias.is_empty() {
            break;
        }
        let page_len = medias.len();
        for m in medias {
            let bvid = m
                .get("bvid")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim()
                .to_string();
            let ep_title = strip_html_and_unescape(
                m.get("title").and_then(Value::as_str).unwrap_or_default(),
            );
            if bvid.is_empty() || ep_title.is_empty() || !seen_bv.insert(bvid.clone()) {
                continue;
            }
            let ep_author = strip_html_and_unescape(
                m.pointer("/upper/name")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&owner_name),
            );
            let cover = normalize_bili_cover_url(m.get("cover").and_then(Value::as_str));
            if artwork_url.is_none() {
                artwork_url = cover.clone();
            }
            let dur = parse_duration_value(m.get("duration"));
            let views = m.pointer("/cnt_info/play").and_then(Value::as_u64).unwrap_or(0);
            let tr = AgentTrackInput {
                id: format!("bili:{bvid}"),
                catalog_id: Some(bvid.clone()),
                kind: Some("bili-video".to_string()),
                name: ep_title.clone(),
                artist_name: ep_author.clone(),
                album_name: title.clone(),
                duration_sec: dur,
                artwork_url: cover.clone(),
                audio_traits: Vec::new(),
            };
            tracks.push(tr.clone());
            if related_cards.len() < 30 {
                related_cards.push(BiliCard {
                    id: bvid,
                    kind: "bili-video".to_string(),
                    title: ep_title,
                    subtitle: format_video_subtitle(&ep_author, dur, views),
                    description: String::new(),
                    artwork_url: cover,
                    badge: Some("合集".to_string()),
                    track_input: Some(tr),
                });
            }
        }
        if page_len < 50 || (total > 0 && tracks.len() as u64 >= total) {
            break;
        }
    }

    if owner_mid > 0 {
        related_cards.insert(
            0,
            BiliCard {
                id: owner_mid.to_string(),
                kind: "bili-up".to_string(),
                title: format!("UP 主 · {owner_name}"),
                subtitle: "浏览该 UP 主全部投稿音频".to_string(),
                description: String::new(),
                artwork_url: None,
                badge: Some("UP主".to_string()),
                track_input: None,
            },
        );
    }

    let eff_total = total.max(tracks.len() as u64);
    let subtitle = if !is_valid_bili_collection_count(eff_total) {
        format!("{owner_name} · 单个视频")
    } else if total > 0 {
        format!("{owner_name} · 合集共 {total} 集（已加载 {} 集）", tracks.len())
    } else {
        format!("{owner_name} · 合集共 {} 集", tracks.len())
    };
    let total_track_count = Some((total as usize).max(tracks.len()));

    Ok(BiliDetail {
        id: format!("{owner_mid}:{season_id}"),
        kind: "bili-season".to_string(),
        title,
        subtitle,
        description,
        artwork_url,
        tracks,
        related_cards,
        release_sections: Vec::new(),
        creator_name: Some(owner_name),
        creator_id: (owner_mid > 0).then(|| owner_mid.to_string()),
        creator_kind: (owner_mid > 0).then(|| "bili-up".to_string()),
        extra_tags: Vec::new(),
        initial_track_index: None,
        total_track_count,
    })
}

async fn fetch_season_detail(raw_id: &str, cookie: Option<&str>) -> Result<BiliDetail, String> {
    let (mid, season_id) = match raw_id.trim().split_once(':') {
        Some((m, s)) => (m.trim(), s.trim()),
        None => ("0", raw_id.trim()),
    };
    if season_id.is_empty() || !season_id.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!("无效的 B 站合集 ID: {raw_id}"));
    }

    // When `mid` is missing (`0`), `/x/space/fav/season/list` works mid-independently and returns full UP metadata.
    if mid == "0" || mid.is_empty() {
        return fetch_season_detail_via_fav_endpoint(season_id, cookie).await;
    }

    if !mid.bytes().all(|b| b.is_ascii_digit()) || mid.parse::<u64>().is_err() {
        return Err(format!("无效的 B 站合集 UP 主 UID: {raw_id}"));
    }

    let mut title = "B 站音频合集".to_string();
    let mut description = String::new();
    let mut artwork_url = None;
    let mut owner_mid = mid.parse::<u64>().unwrap_or(0);
    let mut total = 0u64;
    let mut raw_items: Vec<(String, String, Option<String>, f64, u64)> = Vec::new();
    let mut seen_bv = HashSet::new();

    for pn in 1..=3u32 {
        let url = format!(
            "https://api.bilibili.com/x/polymer/web-space/seasons_archives_list?mid={mid}&season_id={season_id}&sort_reverse=false&page_num={pn}&page_size=50"
        );
        let Ok(json) = bili_get_json(&url, cookie).await else {
            if pn == 1 {
                return fetch_season_detail_via_fav_endpoint(season_id, cookie).await;
            }
            break;
        };
        let code = json.get("code").and_then(Value::as_i64).unwrap_or(-1);
        if code != 0 {
            if pn == 1 {
                return fetch_season_detail_via_fav_endpoint(season_id, cookie).await;
            }
            break;
        }
        if pn == 1 {
            let meta = json.pointer("/data/meta").unwrap_or(&Value::Null);
            if let Some(t) = meta.get("name").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                title = strip_html_and_unescape(t);
            }
            description = strip_html_and_unescape(
                meta.get("description")
                    .and_then(Value::as_str)
                    .unwrap_or_default(),
            );
            artwork_url = normalize_bili_cover_url(meta.get("cover").and_then(Value::as_str));
            if let Some(m) = meta.get("mid").and_then(Value::as_u64).filter(|&m| m > 0) {
                owner_mid = m;
            }
            total = meta.get("total").and_then(Value::as_u64).unwrap_or(0);
        }
        let Some(archives) = json.pointer("/data/archives").and_then(Value::as_array) else {
            break;
        };
        if archives.is_empty() {
            break;
        }
        let page_len = archives.len();
        for item in archives {
            let bvid = item
                .get("bvid")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim()
                .to_string();
            let ep_title = strip_html_and_unescape(
                item.get("title").and_then(Value::as_str).unwrap_or_default(),
            );
            if bvid.is_empty() || ep_title.is_empty() || !seen_bv.insert(bvid.clone()) {
                continue;
            }
            let cover = normalize_bili_cover_url(item.get("pic").and_then(Value::as_str));
            if artwork_url.is_none() {
                artwork_url = cover.clone();
            }
            let dur = parse_duration_value(item.get("duration"));
            let views = item.pointer("/stat/view").and_then(Value::as_u64).unwrap_or(0);
            raw_items.push((bvid, ep_title, cover, dur, views));
        }
        if page_len < 50 || (total > 0 && raw_items.len() as u64 >= total) {
            break;
        }
    }

    if raw_items.is_empty() {
        return fetch_season_detail_via_fav_endpoint(season_id, cookie).await;
    }

    let owner_name = fetch_up_name_best_effort(owner_mid, cookie)
        .await
        .unwrap_or_else(|| {
            if owner_mid > 0 {
                format!("UP 主 {owner_mid}")
            } else {
                "B 站 UP 主".to_string()
            }
        });

    let mut tracks = Vec::with_capacity(raw_items.len());
    let mut related_cards = Vec::new();

    if owner_mid > 0 {
        related_cards.push(BiliCard {
            id: owner_mid.to_string(),
            kind: "bili-up".to_string(),
            title: format!("UP 主 · {owner_name}"),
            subtitle: "浏览该 UP 主全部投稿音频".to_string(),
            description: String::new(),
            artwork_url: None,
            badge: Some("UP主".to_string()),
            track_input: None,
        });
    }

    for (bvid, ep_title, cover, dur, views) in raw_items {
        let tr = AgentTrackInput {
            id: format!("bili:{bvid}"),
            catalog_id: Some(bvid.clone()),
            kind: Some("bili-video".to_string()),
            name: ep_title.clone(),
            artist_name: owner_name.clone(),
            album_name: title.clone(),
            duration_sec: dur,
            artwork_url: cover.clone(),
            audio_traits: Vec::new(),
        };
        tracks.push(tr.clone());
        if related_cards.len() < 30 {
            related_cards.push(BiliCard {
                id: bvid,
                kind: "bili-video".to_string(),
                title: ep_title,
                subtitle: format_video_subtitle(&owner_name, dur, views),
                description: String::new(),
                artwork_url: cover,
                badge: Some("合集".to_string()),
                track_input: Some(tr),
            });
        }
    }

    let eff_total = total.max(tracks.len() as u64);
    let subtitle = if !is_valid_bili_collection_count(eff_total) {
        format!("{owner_name} · 单个视频")
    } else if total > 0 {
        format!("{owner_name} · 合集共 {total} 集（已加载 {} 集）", tracks.len())
    } else {
        format!("{owner_name} · 合集共 {} 集", tracks.len())
    };
    let total_track_count = Some((total as usize).max(tracks.len()));

    Ok(BiliDetail {
        id: format!("{owner_mid}:{season_id}"),
        kind: "bili-season".to_string(),
        title,
        subtitle,
        description,
        artwork_url,
        tracks,
        related_cards,
        release_sections: Vec::new(),
        creator_name: Some(owner_name),
        creator_id: (owner_mid > 0).then(|| owner_mid.to_string()),
        creator_kind: (owner_mid > 0).then(|| "bili-up".to_string()),
        extra_tags: Vec::new(),
        initial_track_index: None,
        total_track_count,
    })
}

async fn fetch_series_detail(raw_id: &str, cookie: Option<&str>) -> Result<BiliDetail, String> {
    let (mid_hint, series_id) = match raw_id.trim().split_once(':') {
        Some((m, s)) => (m.trim().parse::<u64>().ok().filter(|&x| x > 0), s.trim()),
        None => (None, raw_id.trim()),
    };
    if series_id.is_empty() || !series_id.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!("无效的 B 站系列 ID: {raw_id}"));
    }

    let meta_url = format!("https://api.bilibili.com/x/series/series?series_id={series_id}");
    let meta_json = bili_get_json(&meta_url, cookie).await?;
    let meta_code = meta_json.get("code").and_then(Value::as_i64).unwrap_or(-1);
    if meta_code != 0 {
        let msg = meta_json
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("系列不可访问");
        return Err(format_bili_api_error("获取 B 站系列信息", meta_code, msg));
    }

    let meta = meta_json.pointer("/data/meta").unwrap_or(&Value::Null);
    let owner_mid = meta
        .get("mid")
        .and_then(Value::as_u64)
        .filter(|&m| m > 0)
        .or(mid_hint)
        .unwrap_or(0);
    if owner_mid == 0 {
        return Err(format!("未能确定 B 站系列 {series_id} 所属 UP 主 UID"));
    }
    let title = strip_html_and_unescape(
        meta.get("name")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("B 站视频系列"),
    );
    let description = strip_html_and_unescape(
        meta.get("description")
            .and_then(Value::as_str)
            .unwrap_or_default(),
    );
    let total = meta.get("total").and_then(Value::as_u64).unwrap_or(0);

    let owner_name_fut = fetch_up_name_best_effort(owner_mid, cookie);
    let archives_fut = async {
        let mut raw_items: Vec<(String, String, Option<String>, f64, u64)> = Vec::new();
        let mut seen = HashSet::new();
        for pn in 1..=3u32 {
            let url = format!(
                "https://api.bilibili.com/x/series/archives?mid={owner_mid}&series_id={series_id}&pn={pn}&ps=100"
            );
            let Ok(j) = bili_get_json(&url, cookie).await else {
                break;
            };
            if j.get("code").and_then(Value::as_i64) != Some(0) {
                break;
            }
            let Some(arr) = j.pointer("/data/archives").and_then(Value::as_array) else {
                break;
            };
            if arr.is_empty() {
                break;
            }
            let page_len = arr.len();
            for item in arr {
                let bvid = item
                    .get("bvid")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .trim()
                    .to_string();
                let ep_title = strip_html_and_unescape(
                    item.get("title").and_then(Value::as_str).unwrap_or_default(),
                );
                if bvid.is_empty() || ep_title.is_empty() || !seen.insert(bvid.clone()) {
                    continue;
                }
                let cover = normalize_bili_cover_url(item.get("pic").and_then(Value::as_str));
                let dur = parse_duration_value(item.get("duration"));
                let views = item.pointer("/stat/view").and_then(Value::as_u64).unwrap_or(0);
                raw_items.push((bvid, ep_title, cover, dur, views));
            }
            let page_total = j.pointer("/data/page/total").and_then(Value::as_u64).unwrap_or(total);
            if page_len < 100 || (page_total > 0 && raw_items.len() as u64 >= page_total) {
                break;
            }
        }
        raw_items
    };

    let (owner_name_opt, raw_items) = tokio::join!(owner_name_fut, archives_fut);
    let owner_name = owner_name_opt.unwrap_or_else(|| format!("UP 主 {owner_mid}"));
    let mut artwork_url = None;
    let mut tracks = Vec::with_capacity(raw_items.len());
    let mut related_cards = vec![BiliCard {
        id: owner_mid.to_string(),
        kind: "bili-up".to_string(),
        title: format!("UP 主 · {owner_name}"),
        subtitle: "浏览该 UP 主全部投稿音频".to_string(),
        description: String::new(),
        artwork_url: None,
        badge: Some("UP主".to_string()),
        track_input: None,
    }];

    for (bvid, ep_title, cover, dur, views) in raw_items {
        if artwork_url.is_none() {
            artwork_url = cover.clone();
        }
        let tr = AgentTrackInput {
            id: format!("bili:{bvid}"),
            catalog_id: Some(bvid.clone()),
            kind: Some("bili-video".to_string()),
            name: ep_title.clone(),
            artist_name: owner_name.clone(),
            album_name: title.clone(),
            duration_sec: dur,
            artwork_url: cover.clone(),
            audio_traits: Vec::new(),
        };
        tracks.push(tr.clone());
        if related_cards.len() < 30 {
            related_cards.push(BiliCard {
                id: bvid,
                kind: "bili-video".to_string(),
                title: ep_title,
                subtitle: format_video_subtitle(&owner_name, dur, views),
                description: String::new(),
                artwork_url: cover,
                badge: Some("系列".to_string()),
                track_input: Some(tr),
            });
        }
    }

    let eff_total = total.max(tracks.len() as u64);
    let subtitle = if !is_valid_bili_collection_count(eff_total) {
        format!("{owner_name} · 单个视频")
    } else if total > 0 {
        format!("{owner_name} · 系列共 {total} 集（已加载 {} 集）", tracks.len())
    } else {
        format!("{owner_name} · 系列共 {} 集", tracks.len())
    };
    let total_track_count = Some((total as usize).max(tracks.len()));

    Ok(BiliDetail {
        id: format!("{owner_mid}:{series_id}"),
        kind: "bili-series".to_string(),
        title,
        subtitle,
        description,
        artwork_url,
        tracks,
        related_cards,
        release_sections: Vec::new(),
        creator_name: Some(owner_name),
        creator_id: Some(owner_mid.to_string()),
        creator_kind: Some("bili-up".to_string()),
        extra_tags: Vec::new(),
        initial_track_index: None,
        total_track_count,
    })
}

async fn fetch_history_detail(cookie: Option<&str>) -> Result<BiliDetail, String> {
    let ck = cookie.unwrap_or_default();
    let bundle = fetch_watch_history(ck, 60).await?;
    if bundle.recent_tracks.is_empty() {
        if let Some(note) = bundle.note {
            return Err(note);
        }
    }
    let artwork_url = bundle
        .recent_tracks
        .first()
        .and_then(|e| e.track.artwork_url.clone());
    let tracks: Vec<AgentTrackInput> = bundle
        .recent_tracks
        .iter()
        .map(|e| e.track.clone())
        .collect();
    let related_cards: Vec<BiliCard> = bundle
        .recent_containers
        .into_iter()
        .map(|c| BiliCard {
            id: c.id,
            kind: c.kind,
            title: c.title,
            subtitle: c.subtitle,
            description: c.description,
            artwork_url: c.artwork_url,
            badge: c.badge,
            track_input: c.track_input,
        })
        .collect();
    let total = tracks.len();

    Ok(BiliDetail {
        id: "history".to_string(),
        kind: "bili-history".to_string(),
        title: "B 站收听历史".to_string(),
        subtitle: format!("云端观看与收听记录 · 最近 {total} 条"),
        description: "同步你的 B 站云端视频观看历史，支持直接继续收听纯音频流。".to_string(),
        artwork_url,
        tracks,
        related_cards,
        total_track_count: Some(total),
        ..Default::default()
    })
}

async fn fetch_dynamic_detail(cookie: Option<&str>) -> Result<BiliDetail, String> {
    let ck = cookie
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "请先登录 B 站账号后再查看「关注 UP 主动态」".to_string())?;
    let items = fetch_dynamic_video_feed(ck).await?;
    let artwork_url = items.first().and_then(|v| v.artwork_url.clone());
    let tracks: Vec<AgentTrackInput> = items.iter().map(ParsedVideoItem::to_track).collect();
    let related_cards: Vec<BiliCard> = items
        .iter()
        .take(24)
        .map(|v| v.to_card(Some("动态")))
        .collect();
    let total = tracks.len();

    Ok(BiliDetail {
        id: "all".to_string(),
        kind: "bili-dynamic".to_string(),
        title: "关注 UP 主动态".to_string(),
        subtitle: format!("关注的 UP 主最新投稿 · 共 {total} 个视频"),
        description: "实时聚合你关注的 B 站 UP 主最新投稿视频，一键畅听纯音频流。".to_string(),
        artwork_url,
        tracks,
        related_cards,
        total_track_count: Some(total),
        ..Default::default()
    })
}

async fn fetch_ranking_detail(rid_str: &str, cookie: Option<&str>) -> Result<BiliDetail, String> {
    let rid = rid_str.trim().parse::<u32>().unwrap_or(3);
    let items = fetch_ranking_by_rid(rid, 50, cookie).await?;
    let artwork_url = items.first().and_then(|v| v.artwork_url.clone());
    let tracks: Vec<AgentTrackInput> = items.iter().map(ParsedVideoItem::to_track).collect();
    let related_cards: Vec<BiliCard> = items
        .iter()
        .take(24)
        .enumerate()
        .map(|(i, v)| v.to_card(Some(&format!("#{}", i + 1))))
        .collect();
    let total = tracks.len();
    let title = match rid {
        3 => "B 站音乐区热门榜".to_string(),
        0 => "B 站全站排行榜".to_string(),
        _ => format!("B 站分区排行榜 (rid={rid})"),
    };

    Ok(BiliDetail {
        id: rid.to_string(),
        kind: "bili-ranking".to_string(),
        title,
        subtitle: format!("实时热度排行 · 共 {total} 首"),
        description: "B 站官方分区排行榜，仅拉取纯音频流播放，点击卡片可展开分 P 与合集。".to_string(),
        artwork_url,
        tracks,
        related_cards,
        total_track_count: Some(total),
        ..Default::default()
    })
}

async fn fetch_popular_detail(page_str: &str, cookie: Option<&str>) -> Result<BiliDetail, String> {
    let pn = page_str.trim().parse::<u32>().unwrap_or(1).max(1);
    let items = fetch_popular_videos(pn, 40, cookie).await?;
    let artwork_url = items.first().and_then(|v| v.artwork_url.clone());
    let tracks: Vec<AgentTrackInput> = items.iter().map(ParsedVideoItem::to_track).collect();
    let related_cards: Vec<BiliCard> = items
        .iter()
        .take(24)
        .map(|v| v.to_card(Some("热门")))
        .collect();
    let total = tracks.len();

    Ok(BiliDetail {
        id: pn.to_string(),
        kind: "bili-popular".to_string(),
        title: "B 站全站热门".to_string(),
        subtitle: format!("当前热门精选 · 共 {total} 个内容"),
        description: "实时同步 B 站热门榜，仅拉取纯音频流，省流量且支持长音频拖动。".to_string(),
        artwork_url,
        tracks,
        related_cards,
        total_track_count: Some(total),
        ..Default::default()
    })
}

async fn fetch_channel_detail(channel_id: &str, cookie: Option<&str>) -> Result<BiliDetail, String> {
    let clean = channel_id.trim();
    if clean.is_empty() {
        return Err("频道关键词为空".to_string());
    }
    let clean_low = clean.to_ascii_lowercase();
    if matches!(
        clean_low.as_str(),
        "million-studio" | "million_studio" | "百万录音棚" | "jlrs-jayfm" | "jlrs" | "jayfm"
    ) {
        return fetch_hires_detail(BILI_MILLION_STUDIO_ID, cookie).await;
    }
    let discover_match = BILI_DISCOVER_GENRES
        .iter()
        .find(|g| g.more_id.eq_ignore_ascii_case(clean) || g.title.eq_ignore_ascii_case(clean));
    let preset = BILI_CHANNEL_PRESETS
        .iter()
        .find(|p| p.id.eq_ignore_ascii_case(clean) || p.title.eq_ignore_ascii_case(clean));
    let (title, subtitle, keyword) = match (discover_match, preset) {
        (Some(g), _) => (g.title.to_string(), g.subtitle.to_string(), g.keyword),
        (None, Some(p)) => (p.title.to_string(), p.subtitle.to_string(), p.keyword),
        (None, None) => (
            clean.to_string(),
            "B 站纯音频精选频道 · Range 秒开播放".to_string(),
            clean,
        ),
    };

    let items = search_videos_wbi(keyword, 1, 24, cookie).await?;
    let artwork_url = items.iter().find_map(|v| v.artwork_url.clone());
    if let (Some(p), Some(ref art)) = (preset, &artwork_url) {
        store_cached_channel_cover(p.id, art);
    }
    let tracks: Vec<AgentTrackInput> = items.iter().map(ParsedVideoItem::to_track).collect();
    let related_cards: Vec<BiliCard> = items
        .iter()
        .take(20)
        .map(|v| v.to_card(bili_audio_badge_from_traits(&v.audio_traits)))
        .collect();
    let total = tracks.len();

    Ok(BiliDetail {
        id: clean.to_string(),
        kind: "bili-channel".to_string(),
        title,
        subtitle: format!("{subtitle} · {total} 个音频"),
        description: "仅提取纯音频流播放，不下载视频画面；点击任意条目的卡片可展开多分 P 与 UP 主合集。".to_string(),
        artwork_url,
        tracks,
        related_cards,
        total_track_count: Some(total),
        ..Default::default()
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BiliDetailKind {
    Video,
    Fav,
    Up,
    Season,
    Series,
    Toview,
    History,
    Dynamic,
    Ranking,
    Popular,
    Channel,
    HiRes,
}

fn classify_detail_kind(kind: &str) -> Option<BiliDetailKind> {
    match kind.trim().to_ascii_lowercase().as_str() {
        "bili-video" | "video" => Some(BiliDetailKind::Video),
        "bili-fav" | "fav" => Some(BiliDetailKind::Fav),
        "bili-up" | "up" => Some(BiliDetailKind::Up),
        "bili-season" | "season" => Some(BiliDetailKind::Season),
        "bili-series" | "series" => Some(BiliDetailKind::Series),
        "bili-toview" | "toview" => Some(BiliDetailKind::Toview),
        "bili-history" | "history" => Some(BiliDetailKind::History),
        "bili-dynamic" | "dynamic" => Some(BiliDetailKind::Dynamic),
        "bili-ranking" | "ranking" => Some(BiliDetailKind::Ranking),
        "bili-popular" | "popular" => Some(BiliDetailKind::Popular),
        "bili-channel" | "channel" => Some(BiliDetailKind::Channel),
        "bili-hires" | "hires" => Some(BiliDetailKind::HiRes),
        _ => None,
    }
}

/// Returns true if `kind` is a supported Bilibili detail container kind (including `"bili-hires"`).
pub fn is_supported_bili_detail_kind(kind: &str) -> bool {
    classify_detail_kind(kind).is_some()
}

pub async fn fetch_detail(kind: &str, id: &str, cookie: Option<&str>) -> Result<BiliDetail, String> {
    match classify_detail_kind(kind) {
        Some(BiliDetailKind::Video) => fetch_video_detail(id, cookie).await,
        Some(BiliDetailKind::Fav) => fetch_fav_detail(id, cookie).await,
        Some(BiliDetailKind::Up) => fetch_up_detail(id, cookie).await,
        Some(BiliDetailKind::Season) => fetch_season_detail(id, cookie).await,
        Some(BiliDetailKind::Series) => fetch_series_detail(id, cookie).await,
        Some(BiliDetailKind::Toview) => fetch_toview(cookie.unwrap_or_default()).await,
        Some(BiliDetailKind::History) => fetch_history_detail(cookie).await,
        Some(BiliDetailKind::Dynamic) => fetch_dynamic_detail(cookie).await,
        Some(BiliDetailKind::Ranking) => fetch_ranking_detail(id, cookie).await,
        Some(BiliDetailKind::Popular) => fetch_popular_detail(id, cookie).await,
        Some(BiliDetailKind::Channel) => fetch_channel_detail(id, cookie).await,
        Some(BiliDetailKind::HiRes) => fetch_hires_detail(id, cookie).await,
        None => Err(format!("不支持的 B 站详情类型: {}", kind.trim().to_ascii_lowercase())),
    }
}

/// Fetches any Bilibili container detail directly as the unified [`PlatformDetail`] DTO.
pub async fn fetch_platform_detail(
    kind: &str,
    id: &str,
    cookie: Option<&str>,
) -> Result<PlatformDetail, String> {
    fetch_detail(kind, id, cookie)
        .await
        .map(BiliDetail::into_platform_detail)
}

// ============================================================================
// Audio-Only DASH Stream Extraction (NEVER touches dash.video / video streams!)
// ============================================================================

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DashAudioCandidate {
    pub id: u32,
    pub base_url: String,
    pub backup_urls: Vec<String>,
    pub bandwidth: u64,
    pub codecs: String,
    pub mime_type: String,
}

fn parse_dash_audio_node_with_default_id(
    node: &Value,
    default_id: Option<u32>,
) -> Option<DashAudioCandidate> {
    let parsed_id = node
        .get("id")
        .and_then(Value::as_u64)
        .filter(|&id| id > 0)
        .map(|id| id as u32);
    let id = parsed_id.or(default_id)?;
    let base_url = node
        .get("baseUrl")
        .or_else(|| node.get("base_url"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|u| u.starts_with("http://") || u.starts_with("https://"))?
        .to_string();

    let mut backup_urls = Vec::new();
    let backup_arr = node
        .get("backupUrl")
        .or_else(|| node.get("backup_url"))
        .and_then(Value::as_array);
    if let Some(arr) = backup_arr {
        for v in arr {
            if let Some(u) = v
                .as_str()
                .map(str::trim)
                .filter(|u| u.starts_with("http://") || u.starts_with("https://"))
            {
                if u != base_url && !backup_urls.iter().any(|existing| existing == u) {
                    backup_urls.push(u.to_string());
                }
            }
        }
    }

    let bandwidth = node.get("bandwidth").and_then(Value::as_u64).unwrap_or(0);
    let codecs = node
        .get("codecs")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();
    let mime_type = node
        .get("mimeType")
        .or_else(|| node.get("mime_type"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();

    Some(DashAudioCandidate {
        id,
        base_url,
        backup_urls,
        bandwidth,
        codecs,
        mime_type,
    })
}

/// Returns true if a DASH audio candidate represents a lossless Hi-Res FLAC stream
/// (`id == 30251`, `codecs` containing `flac`, or `mime_type` containing `flac`).
pub fn is_flac_dash_candidate(cand: &DashAudioCandidate) -> bool {
    let codecs_low = cand.codecs.to_ascii_lowercase();
    let mime_low = cand.mime_type.to_ascii_lowercase();
    cand.id == 30251 || codecs_low.contains("flac") || mime_low.contains("flac")
}

/// Inspects a Bilibili `playurl` JSON payload to report whether Hi-Res FLAC is advertised
/// (`dash.flac.display == true`) and whether a playable FLAC/30251 stream was granted for the session.
pub fn inspect_playurl_flac_availability(playurl_json: &Value) -> BiliFlacAvailability {
    let dash = playurl_json
        .pointer("/data/dash")
        .or_else(|| playurl_json.get("dash"))
        .filter(|v| v.is_object());
    let display_flag = dash
        .and_then(|d| d.pointer("/flac/display"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let candidates = extract_dash_audio_candidates(playurl_json);
    let best_flac = candidates
        .iter()
        .filter(|c| is_flac_dash_candidate(c))
        .max_by_key(|c| (c.id == 30251, c.bandwidth));
    let playable = best_flac.is_some();
    let flac_bandwidth_kbps = best_flac.map(|c| {
        if c.bandwidth >= 1000 {
            (c.bandwidth / 1000) as u32
        } else {
            1000
        }
    });
    BiliFlacAvailability {
        advertised: display_flag || playable,
        playable,
        flac_bandwidth_kbps,
    }
}

/// Extracts ONLY audio-only DASH streams (`dash.audio[]`, `dash.dolby.audio[]`, `dash.flac.audio`)
/// from a Bilibili playurl JSON payload. Video streams (`dash.video[]`) are NEVER read or returned.
pub fn extract_dash_audio_candidates(playurl_json: &Value) -> Vec<DashAudioCandidate> {
    let Some(dash) = playurl_json
        .pointer("/data/dash")
        .or_else(|| playurl_json.get("dash"))
        .filter(|v| v.is_object())
    else {
        return Vec::new();
    };

    let mut out: Vec<DashAudioCandidate> = Vec::new();
    let mut push_dedup = |cand: DashAudioCandidate| {
        if let Some(existing) = out
            .iter_mut()
            .find(|e| e.id == cand.id && e.base_url == cand.base_url)
        {
            if cand.bandwidth > existing.bandwidth {
                existing.bandwidth = cand.bandwidth;
            }
            if existing.codecs.is_empty() && !cand.codecs.is_empty() {
                existing.codecs = cand.codecs;
            }
            if existing.mime_type.is_empty() && !cand.mime_type.is_empty() {
                existing.mime_type = cand.mime_type;
            }
            for b in cand.backup_urls {
                if b != existing.base_url && !existing.backup_urls.iter().any(|u| u == &b) {
                    existing.backup_urls.push(b);
                }
            }
        } else {
            out.push(cand);
        }
    };

    if let Some(arr) = dash.get("audio").and_then(Value::as_array) {
        for node in arr {
            if let Some(c) = parse_dash_audio_node_with_default_id(node, None) {
                push_dedup(c);
            }
        }
    }

    if let Some(arr) = dash.pointer("/dolby/audio").and_then(Value::as_array) {
        for node in arr {
            if let Some(c) = parse_dash_audio_node_with_default_id(node, Some(30250)) {
                push_dedup(c);
            }
        }
    }

    if let Some(flac_audio) = dash.pointer("/flac/audio") {
        if let Some(arr) = flac_audio.as_array() {
            for node in arr {
                if let Some(c) = parse_dash_audio_node_with_default_id(node, Some(30251)) {
                    push_dedup(c);
                }
            }
        } else if flac_audio.is_object() {
            if let Some(c) = parse_dash_audio_node_with_default_id(flac_audio, Some(30251)) {
                push_dedup(c);
            }
        }
    }

    out
}

/// Returns true if a Bilibili media URL points to a PCDN/MCDN node (`?os=mcdn`,
/// `*.mcdn.bilivideo.*`, or raw IPv4 `/v<N>/resource/...`), which is typically slower and more
/// prone to 403/stalls than official UPOS mirror CDNs.
pub fn is_mcdn_url(raw_url: &str) -> bool {
    let Ok(parsed) = url::Url::parse(raw_url.trim()) else {
        return false;
    };
    if parsed
        .query_pairs()
        .any(|(k, v)| k.eq_ignore_ascii_case("os") && v.eq_ignore_ascii_case("mcdn"))
    {
        return true;
    }
    if let Some(host_str) = parsed.host_str() {
        let h = host_str.to_ascii_lowercase();
        if h == "mcdn.bilivideo.com"
            || h == "mcdn.bilivideo.cn"
            || h == "mcdn.bilivideo.net"
            || h.ends_with(".mcdn.bilivideo.com")
            || h.ends_with(".mcdn.bilivideo.cn")
            || h.ends_with(".mcdn.bilivideo.net")
        {
            return true;
        }
    }
    if matches!(parsed.host(), Some(url::Host::Ipv4(_))) {
        let path = parsed.path();
        if let Some(rest) = path.strip_prefix("/v") {
            let digits = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
            if digits > 0 && rest[digits..].starts_with("/resource") {
                return true;
            }
        }
    }
    false
}

fn matches_cdn_pref(host_lower: &str, pref: BilibiliCdnPref) -> bool {
    match pref {
        BilibiliCdnPref::Auto => false,
        BilibiliCdnPref::Akamai => {
            host_lower == "upos-hz-mirrorakam.akamaized.net" || host_lower.contains("akamai")
        }
        BilibiliCdnPref::Ali => {
            host_lower.ends_with(".bilivideo.com")
                && (host_lower.starts_with("upos-sz-mirrorali")
                    || pref.host_keywords().iter().any(|kw| host_lower.contains(kw)))
        }
        BilibiliCdnPref::Tencent => {
            host_lower.ends_with(".bilivideo.com")
                && (host_lower.starts_with("upos-sz-mirrorcos")
                    || host_lower == "upos-tf-all-tx.bilivideo.com"
                    || pref.host_keywords().iter().any(|kw| host_lower.contains(kw)))
        }
        BilibiliCdnPref::Huawei => {
            host_lower.ends_with(".bilivideo.com")
                && (host_lower.starts_with("upos-sz-mirrorhw")
                    || host_lower.starts_with("upos-sz-mirror08")
                    || host_lower == "upos-tf-all-hw.bilivideo.com"
                    || pref.host_keywords().iter().any(|kw| host_lower.contains(kw)))
        }
    }
}

/// Orders all signed mirror URLs for a single DASH audio representation:
/// 1. Deduplicates verbatim signed URLs while preserving HTTP(S) only
/// 2. Places preferred UPOS CDN mirrors first (when `cdn_pref != Auto`)
/// 3. Places remaining regular UPOS CDN mirrors next
/// 4. Demotes PCDN/MCDN URLs to the end as last-resort failover
pub fn order_dash_mirror_urls(
    primary: &str,
    backups: &[String],
    cdn_pref: BilibiliCdnPref,
) -> Vec<String> {
    let mut deduped: Vec<String> = Vec::with_capacity(1 + backups.len());
    for raw in std::iter::once(primary).chain(backups.iter().map(String::as_str)) {
        let u = raw.trim();
        if (u.starts_with("http://") || u.starts_with("https://"))
            && !deduped.iter().any(|existing| existing == u)
        {
            deduped.push(u.to_string());
        }
    }
    if deduped.len() <= 1 {
        return deduped;
    }

    let mut regular = Vec::with_capacity(deduped.len());
    let mut mcdn = Vec::new();
    for u in deduped {
        if is_mcdn_url(&u) {
            mcdn.push(u);
        } else {
            regular.push(u);
        }
    }

    if cdn_pref == BilibiliCdnPref::Auto {
        regular.extend(mcdn);
        return regular;
    }

    let mut preferred = Vec::new();
    let mut others = Vec::new();
    for u in regular {
        let host_lower = url::Url::parse(&u)
            .ok()
            .and_then(|p| p.host_str().map(|h| h.to_ascii_lowercase()))
            .unwrap_or_default();
        if matches_cdn_pref(&host_lower, cdn_pref) {
            preferred.push(u);
        } else {
            others.push(u);
        }
    }
    preferred.extend(others);
    preferred.extend(mcdn);
    preferred
}

/// Extracts signed URL expiration Unix timestamp (`deadline=<secs>`) from a Bilibili CDN URL.
pub fn parse_stream_deadline_unix(raw_url: &str) -> Option<u64> {
    let parsed = url::Url::parse(raw_url.trim()).ok()?;
    for (k, v) in parsed.query_pairs() {
        if k.eq_ignore_ascii_case("deadline") {
            if let Ok(ts) = v.trim().parse::<u64>() {
                if ts > 1_000_000_000 {
                    return Some(ts);
                }
            }
        }
    }
    None
}

/// Returns true if a Bilibili signed media URL's `deadline=` expires within `margin_secs`.
pub fn is_stream_url_expiring(raw_url: &str, margin_secs: u64) -> bool {
    let Some(deadline) = parse_stream_deadline_unix(raw_url) else {
        return false;
    };
    now_unix_secs().saturating_add(margin_secs) >= deadline
}

/// Extracts `(loudness_lufs, gain_db)` from playurl `data.volume` (populated when `voice_balance=1`).
pub fn extract_playurl_loudness(playurl_json: &Value) -> (Option<f32>, Option<f32>) {
    let Some(vol) = playurl_json
        .pointer("/data/volume")
        .or_else(|| playurl_json.get("volume"))
        .filter(|v| v.is_object())
    else {
        return (None, None);
    };
    let measured = vol
        .get("measured_i")
        .and_then(Value::as_f64)
        .filter(|x| x.is_finite() && *x > -70.0 && *x < 10.0)
        .map(|x| x as f32);
    let target = vol
        .get("target_i")
        .and_then(Value::as_f64)
        .filter(|x| x.is_finite() && *x > -70.0 && *x < 10.0)
        .map(|x| x as f32);
    let gain_db = match (measured, target) {
        (Some(m), Some(t)) => Some((t - m).clamp(-18.0, 12.0)),
        _ => None,
    };
    (measured, gain_db)
}

/// Selects the best audio-only DASH stream matching the requested [`BilibiliQuality`] and Dolby opt-in.
/// When `prefer_dolby == false` (default safe path for stock Windows Media Foundation), Dolby `30250`
/// (`ec-3`) is demoted below standard AAC streams (`30280`/`30232`/`30216`) so playback never fails
/// on PCs without a Dolby EAC-3 codec extension.
pub fn select_best_dash_audio_with_dolby<'a>(
    candidates: &'a [DashAudioCandidate],
    quality: BilibiliQuality,
    prefer_dolby: bool,
) -> Option<&'a DashAudioCandidate> {
    if candidates.is_empty() {
        return None;
    }

    if quality == BilibiliQuality::HiResFlac {
        if let Some(best_flac) = candidates
            .iter()
            .filter(|c| is_flac_dash_candidate(c))
            .max_by_key(|c| (c.id == 30251, c.bandwidth))
        {
            return Some(best_flac);
        }
    }

    let pref_order: &[u32] = match (quality, prefer_dolby) {
        (BilibiliQuality::HiResFlac, true) => &[30251, 30250, 30280, 30232, 30216],
        (BilibiliQuality::HiResFlac, false) => &[30251, 30280, 30232, 30216, 30250],
        (BilibiliQuality::High192k, true) => &[30280, 30250, 30232, 30216, 30251],
        (BilibiliQuality::High192k, false) => &[30280, 30232, 30216, 30251, 30250],
        (BilibiliQuality::Standard132k, true) => &[30232, 30280, 30216, 30250, 30251],
        (BilibiliQuality::Standard132k, false) => &[30232, 30280, 30216, 30251, 30250],
        (BilibiliQuality::Low64k, true) => &[30216, 30232, 30280, 30250, 30251],
        (BilibiliQuality::Low64k, false) => &[30216, 30232, 30280, 30251, 30250],
    };

    for &want_id in pref_order {
        if let Some(best) = candidates
            .iter()
            .filter(|c| c.id == want_id)
            .max_by_key(|c| c.bandwidth)
        {
            return Some(best);
        }
    }

    // Fallback for any non-standard audio IDs
    match quality {
        BilibiliQuality::Low64k => candidates.iter().min_by_key(|c| c.bandwidth),
        _ => candidates.iter().max_by_key(|c| c.bandwidth),
    }
}

/// Selects the best audio-only DASH stream matching the requested [`BilibiliQuality`]
/// using the safe Windows MF default (`prefer_dolby = false`).
pub fn select_best_dash_audio<'a>(
    candidates: &'a [DashAudioCandidate],
    quality: BilibiliQuality,
) -> Option<&'a DashAudioCandidate> {
    select_best_dash_audio_with_dolby(candidates, quality, false)
}

fn dash_candidate_to_stream_ex(
    cand: &DashAudioCandidate,
    _merged_cookie: Option<String>,
    cdn_pref: BilibiliCdnPref,
    loudness_lufs: Option<f32>,
    gain_db: Option<f32>,
) -> ResolvedAudioStream {
    let codecs_low = cand.codecs.to_ascii_lowercase();
    let mime_low = cand.mime_type.to_ascii_lowercase();
    let is_flac = is_flac_dash_candidate(cand);
    let is_dolby = cand.id == 30250
        || codecs_low.contains("ec-3")
        || codecs_low.contains("ac-3")
        || codecs_low.contains("eac3");

    let file_ext = if is_flac && mime_low.contains("flac") && !mime_low.contains("mp4") {
        "flac".to_string()
    } else {
        // Bilibili DASH .m4s (including MP4-wrapped 30251 fLaC) is ISO-BMFF audio (`ftypiso5`);
        // serving it as `.m4a` (`audio/mp4`) lets Windows MF demux the MP4 container cleanly!
        "m4a".to_string()
    };

    let codec = if is_flac {
        "FLAC".to_string()
    } else if is_dolby {
        "Dolby".to_string()
    } else {
        "AAC".to_string()
    };

    let nominal_bitrate_kbps = if cand.bandwidth >= 1000 {
        (cand.bandwidth / 1000) as u32
    } else if is_flac {
        1000
    } else {
        match cand.id {
            30251 => 1000,
            30250 => 384,
            30280 => 192,
            30232 => 132,
            30216 => 64,
            _ => 192,
        }
    };

    let quality_label = if is_flac {
        "B站无损 FLAC".to_string()
    } else {
        match cand.id {
            30250 => "B站杜比音频".to_string(),
            30280 => "B站音频 192k".to_string(),
            30232 => "B站音频 132k".to_string(),
            30216 => "B站音频 64k".to_string(),
            _ => format!("B站音频 {nominal_bitrate_kbps}k"),
        }
    };

    let ordered_urls = order_dash_mirror_urls(&cand.base_url, &cand.backup_urls, cdn_pref);
    let primary_url = ordered_urls
        .first()
        .cloned()
        .unwrap_or_else(|| cand.base_url.clone());
    let fallback_urls = if ordered_urls.len() > 1 {
        ordered_urls[1..].to_vec()
    } else {
        Vec::new()
    };
    let expires_at_unix = parse_stream_deadline_unix(&primary_url);

    ResolvedAudioStream {
        url: primary_url,
        referer: BILI_REFERER.to_string(),
        // DASH CDN / MCDN / PCDN nodes authenticate via signed query params + Referer/Origin
        // and must never receive `SESSDATA`/`bili_jct` session cookies.
        cookie: None,
        file_ext,
        quality_label,
        nominal_bitrate_kbps,
        is_trial: false,
        codec,
        extra_headers: vec![("Origin".to_string(), BILI_ORIGIN.to_string())],
        fallback_urls,
        local_path: None,
        use_range_stream: true,
        loudness_lufs,
        gain_db,
        expires_at_unix,
        ..Default::default()
    }
}

#[cfg(test)]
fn dash_candidate_to_stream(
    cand: &DashAudioCandidate,
    merged_cookie: Option<String>,
) -> ResolvedAudioStream {
    dash_candidate_to_stream_ex(cand, merged_cookie, BilibiliCdnPref::Auto, None, None)
}

fn parse_track_id_bvid_cid(track_id: &str) -> Result<(String, Option<u64>), String> {
    let stripped = track_id
        .trim()
        .strip_prefix("bili:")
        .unwrap_or(track_id.trim());
    let mut parts = stripped.split(':');
    let first = parts.next().unwrap_or_default().trim();
    if first.is_empty() {
        return Err(format!("无效的 B 站音频曲目 ID: {track_id}"));
    }
    let cid = parts
        .next()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .filter(|&c| c > 0);
    let normalized_vid = if first.len() == 12 {
        if let Some(rest) = strip_prefix_ignore_ascii_case(first, b"bv") {
            if rest.bytes().all(|b| b.is_ascii_alphanumeric()) {
                format!("BV{rest}")
            } else {
                first.to_string()
            }
        } else {
            first.to_string()
        }
    } else {
        first.to_string()
    };
    Ok((normalized_vid, cid))
}

async fn resolve_bvid_and_cid(
    vid: &str,
    cid_opt: Option<u64>,
    cookie: Option<&str>,
) -> Result<(String, u64), String> {
    if vid.starts_with("BV") {
        if let Some(cid) = cid_opt {
            return Ok((vid.to_string(), cid));
        }
        if let Some(cached_cid) = lookup_cached_cid(vid) {
            return Ok((vid.to_string(), cached_cid));
        }
        if let Ok(pages) = fetch_video_pages(vid, cookie).await {
            if let Some(first) = pages.first().filter(|p| p.cid > 0) {
                store_cached_cid(vid, first.cid);
                return Ok((vid.to_string(), first.cid));
            }
        }
    }
    let (param_key, param_val) = extract_video_lookup_query(vid)?;
    let url = format!(
        "https://api.bilibili.com/x/web-interface/view?{param_key}={}",
        utf8_percent_encode(&param_val, RFC3986_ENCODE_SET)
    );
    let json = bili_get_json(&url, cookie).await?;
    let code = json.get("code").and_then(Value::as_i64).unwrap_or(-1);
    if code != 0 {
        let msg = json
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("稿件不可用");
        return Err(format_bili_api_error("解析 B 站稿件 cid", code, msg));
    }
    let bvid = json
        .pointer("/data/bvid")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(&param_val)
        .to_string();
    let p1_cid = json
        .pointer("/data/cid")
        .and_then(Value::as_u64)
        .or_else(|| json.pointer("/data/pages/0/cid").and_then(Value::as_u64))
        .filter(|&c| c > 0);
    if let Some(first_cid) = p1_cid {
        store_cached_cid(&bvid, first_cid);
    }
    let cid = cid_opt
        .or(p1_cid)
        .ok_or_else(|| format!("稿件 {bvid} 缺少可播放的分 P cid"))?;
    Ok((bvid, cid))
}

/// Resolves an audio-only DASH stream with full CDN preference, Dolby opt-in, EBU-R128 loudness
/// (`voice_balance=1`), and signed `deadline=` expiry metadata.
pub async fn resolve_audio_stream_with_opts(
    track_id: &str,
    cookie: Option<&str>,
    opts: BiliStreamResolveOpts,
) -> Result<ResolvedAudioStream, String> {
    let (raw_vid, cid_opt) = parse_track_id_bvid_cid(track_id)?;
    let (bvid, cid) = resolve_bvid_and_cid(&raw_vid, cid_opt, cookie).await?;
    let qlt = opts.quality.preferred_dash_id().to_string();

    let params = [
        ("bvid", bvid.clone()),
        ("cid", cid.to_string()),
        ("fnval", "4048".to_string()),
        ("fnver", "0".to_string()),
        ("fourk", "1".to_string()),
        ("qn", "80".to_string()),
        ("qlt", qlt.clone()),
        ("voice_balance", "1".to_string()),
        ("try_look", "1".to_string()),
    ];

    let mut playurl_json = bili_get_wbi_json(
        "https://api.bilibili.com/x/player/wbi/playurl",
        &params,
        cookie,
    )
    .await
    .ok();

    let mut candidates = playurl_json
        .as_ref()
        .map(extract_dash_audio_candidates)
        .unwrap_or_default();

    // Fallback to unsigned playurl endpoint if WBI endpoint returned empty DASH audio
    if candidates.is_empty() {
        let fallback_url = format!(
            "https://api.bilibili.com/x/player/playurl?bvid={}&cid={cid}&fnval=4048&fnver=0&fourk=1&qn=80&qlt={qlt}&voice_balance=1&try_look=1",
            utf8_percent_encode(&bvid, RFC3986_ENCODE_SET)
        );
        let fb_json = bili_get_json(&fallback_url, cookie).await?;
        let fb_code = fb_json.get("code").and_then(Value::as_i64).unwrap_or(0);
        if fb_code != 0 {
            let msg = fb_json
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("无法获取音频流");
            return Err(format_bili_api_error("获取 B 站音频流", fb_code, msg));
        }
        candidates = extract_dash_audio_candidates(&fb_json);
        playurl_json = Some(fb_json);
    }

    let Some(best) =
        select_best_dash_audio_with_dolby(&candidates, opts.quality, opts.prefer_dolby)
    else {
        let api_msg = playurl_json
            .as_ref()
            .and_then(|j| j.get("message").and_then(Value::as_str))
            .unwrap_or("无可用纯音频 DASH 流");
        return Err(format!("稿件 {bvid} 未返回纯音频流（{api_msg}）"));
    };

    let (loudness_lufs, gain_db) = playurl_json
        .as_ref()
        .map(extract_playurl_loudness)
        .unwrap_or((None, None));

    Ok(dash_candidate_to_stream_ex(
        best,
        None,
        opts.cdn_pref,
        loudness_lufs,
        gain_db,
    ))
}

/// Backwards-compatible audio-only DASH stream resolver (defaults to `Auto` CDN + safe `prefer_dolby = false`).
pub async fn resolve_audio_stream(
    track_id: &str,
    cookie: Option<&str>,
    quality: BilibiliQuality,
) -> Result<ResolvedAudioStream, String> {
    resolve_audio_stream_with_opts(
        track_id,
        cookie,
        BiliStreamResolveOpts {
            quality,
            cdn_pref: BilibiliCdnPref::Auto,
            prefer_dolby: false,
        },
    )
    .await
}

// ============================================================================
// Opt-in DASH Video Stream & Danmaku Metadata Resolver (AVC / H.264 priority)
// ============================================================================

/// Public wrapper exposing `(bvid_or_av, optional_cid)` parsing from track IDs like `"bili:BV1xx:12345"`.
pub fn parse_bili_track_id_bvid_cid(track_id: &str) -> Result<(String, Option<u64>), String> {
    parse_track_id_bvid_cid(track_id)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DashVideoCandidate {
    /// Bilibili quality ID (`120`=4K, `116`=1080P60, `80`=1080P, `64`=720P, `32`=480P, `16`=360P).
    pub id: u32,
    pub base_url: String,
    pub backup_urls: Vec<String>,
    pub bandwidth: u64,
    pub width: u32,
    pub height: u32,
    pub frame_rate: String,
    pub codecs: String,
    /// Bilibili codec ID (`7`=AVC/H.264, `12`=HEVC, `13`=AV1).
    pub codec_id: u32,
    pub mime_type: String,
}

/// Returns `true` when `cand` uses H.264/AVC (`avc1` / `codec_id == 7`), which decodes reliably
/// out-of-the-box on every Windows 10/11 Media Foundation runtime without store codec extensions.
#[inline]
pub fn is_avc_h264_candidate(cand: &DashVideoCandidate) -> bool {
    cand.codec_id == 7 || cand.codecs.to_ascii_lowercase().starts_with("avc")
}

fn parse_dash_video_node(node: &Value) -> Option<DashVideoCandidate> {
    let id = node.get("id").and_then(Value::as_u64).unwrap_or(0) as u32;
    let base_url = node
        .get("baseUrl")
        .or_else(|| node.get("base_url"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|u| u.starts_with("http://") || u.starts_with("https://"))?
        .to_string();

    let mut backup_urls = Vec::new();
    let backup_arr = node
        .get("backupUrl")
        .or_else(|| node.get("backup_url"))
        .and_then(Value::as_array);
    if let Some(arr) = backup_arr {
        for v in arr {
            if let Some(u) = v
                .as_str()
                .map(str::trim)
                .filter(|u| u.starts_with("http://") || u.starts_with("https://"))
            {
                if u != base_url && !backup_urls.iter().any(|existing| existing == u) {
                    backup_urls.push(u.to_string());
                }
            }
        }
    }

    let bandwidth = node.get("bandwidth").and_then(Value::as_u64).unwrap_or(0);
    let width = node.get("width").and_then(Value::as_u64).unwrap_or(0) as u32;
    let height = node.get("height").and_then(Value::as_u64).unwrap_or(0) as u32;
    let frame_rate = node
        .get("frameRate")
        .or_else(|| node.get("frame_rate"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();
    let codecs = node
        .get("codecs")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();
    let codec_id = node
        .get("codecid")
        .or_else(|| node.get("codecId"))
        .and_then(Value::as_u64)
        .unwrap_or(0) as u32;
    let mime_type = node
        .get("mimeType")
        .or_else(|| node.get("mime_type"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();

    Some(DashVideoCandidate {
        id,
        base_url,
        backup_urls,
        bandwidth,
        width,
        height,
        frame_rate,
        codecs,
        codec_id,
        mime_type,
    })
}

/// Extracts DASH video stream candidates (`data.dash.video[]` or `dash.video[]`) from a Bilibili
/// `playurl` JSON payload. Only invoked when the user explicitly opens the Bilibili Video Stage.
pub fn extract_dash_video_candidates(playurl_json: &Value) -> Vec<DashVideoCandidate> {
    let Some(arr) = playurl_json
        .pointer("/data/dash/video")
        .or_else(|| playurl_json.pointer("/dash/video"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for node in arr {
        if let Some(cand) = parse_dash_video_node(node) {
            out.push(cand);
        }
    }
    out
}

/// Selects the optimal DASH video stream for Windows Media Foundation playback:
/// 1. Strictly prioritizes H.264/AVC (`avc1` / `codec_id == 7`) over HEVC/AV1 so playback never
///    fails on PCs without optional Store codec packs.
/// 2. Within the chosen codec tier, prefers the highest resolution `<= max_height` (e.g. 1080p -> 720p),
///    breaking ties by `id` (quality tier) then `bandwidth`.
/// 3. If every candidate exceeds `max_height`, picks the smallest exceeding resolution.
pub fn select_best_dash_video<'a>(
    candidates: &'a [DashVideoCandidate],
    max_height: u32,
) -> Option<&'a DashVideoCandidate> {
    if candidates.is_empty() {
        return None;
    }
    let cap_h = if max_height == 0 { 1080 } else { max_height };
    let avc_pool: Vec<&DashVideoCandidate> = candidates
        .iter()
        .filter(|c| is_avc_h264_candidate(c))
        .collect();
    let pool: Vec<&DashVideoCandidate> = if !avc_pool.is_empty() {
        avc_pool
    } else {
        candidates.iter().collect()
    };

    let within_cap = pool
        .iter()
        .copied()
        .filter(|c| c.height > 0 && c.height <= cap_h)
        .max_by_key(|c| (c.height, c.id, c.bandwidth));
    if within_cap.is_some() {
        return within_cap;
    }

    let smallest_above = pool
        .iter()
        .copied()
        .filter(|c| c.height > cap_h)
        .min_by_key(|c| (c.height, c.bandwidth));
    if smallest_above.is_some() {
        return smallest_above;
    }

    pool.into_iter().max_by_key(|c| (c.id, c.bandwidth))
}

/// Resolved Bilibili video stream mirror URLs + danmaku/comments identifiers (`bvid`, `cid`, `aid`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BiliVideoAndDanmakuMeta {
    pub bvid: String,
    pub aid: u64,
    pub cid: u64,
    pub width: u32,
    pub height: u32,
    pub codecs: String,
    pub video_urls: Vec<String>,
    pub referer: String,
    pub duration_sec: f64,
}

/// Resolves H.264/AVC DASH video mirror URLs, `cid` (for danmaku XML), and `aid` (for comments)
/// for a Bilibili video (`"bili:BV1...:cid"` or bare `"BV1..."`), with `Referer: https://www.bilibili.com`.
pub async fn resolve_video_and_danmaku_meta(
    bvid_or_track_id: &str,
    cid_opt: Option<u64>,
    cookie: Option<&str>,
    cdn_pref: BilibiliCdnPref,
) -> Result<BiliVideoAndDanmakuMeta, String> {
    let (raw_vid, parsed_cid) = parse_track_id_bvid_cid(bvid_or_track_id)?;
    let (bvid, cid) = resolve_bvid_and_cid(&raw_vid, cid_opt.or(parsed_cid), cookie).await?;
    let aid = bv2av(&bvid).unwrap_or(0);

    let params = [
        ("bvid", bvid.clone()),
        ("cid", cid.to_string()),
        ("fnval", "4048".to_string()),
        ("fnver", "0".to_string()),
        ("fourk", "0".to_string()),
        ("qn", "80".to_string()),
        ("try_look", "1".to_string()),
    ];

    let mut playurl_json = bili_get_wbi_json(
        "https://api.bilibili.com/x/player/wbi/playurl",
        &params,
        cookie,
    )
    .await
    .ok();

    let mut candidates = playurl_json
        .as_ref()
        .map(extract_dash_video_candidates)
        .unwrap_or_default();

    if candidates.is_empty() {
        let fallback_url = format!(
            "https://api.bilibili.com/x/player/playurl?bvid={}&cid={cid}&fnval=4048&fnver=0&qn=80&try_look=1",
            utf8_percent_encode(&bvid, RFC3986_ENCODE_SET)
        );
        if let Ok(fb_json) = bili_get_json(&fallback_url, cookie).await {
            if fb_json.get("code").and_then(Value::as_i64).unwrap_or(-1) == 0 {
                candidates = extract_dash_video_candidates(&fb_json);
                playurl_json = Some(fb_json);
            }
        }
    }

    let Some(best) = select_best_dash_video(&candidates, 1080) else {
        return Err(format!("稿件 {bvid} 未返回可用的 H.264 视频流"));
    };

    let video_urls = order_dash_mirror_urls(&best.base_url, &best.backup_urls, cdn_pref);
    let duration_sec = playurl_json
        .as_ref()
        .and_then(|j| {
            j.pointer("/data/dash/duration")
                .and_then(Value::as_f64)
                .or_else(|| j.pointer("/data/timelength").and_then(Value::as_f64).map(|ms| ms / 1000.0))
        })
        .unwrap_or(0.0);

    Ok(BiliVideoAndDanmakuMeta {
        bvid,
        aid,
        cid,
        width: best.width,
        height: best.height,
        codecs: best.codecs.clone(),
        video_urls,
        referer: BILI_REFERER.to_string(),
        duration_sec,
    })
}

// ============================================================================
// Subtitles, Chapters (view_points) & Recognized BGM Metadata (`/x/player/wbi/v2`)
// ============================================================================

/// Validates that a subtitle JSON URL belongs exclusively to official Bilibili / hdslb HTTPS hosts.
pub fn is_allowed_subtitle_host(host: &str) -> bool {
    let h = host.to_ascii_lowercase();
    h == "hdslb.com"
        || h.ends_with(".hdslb.com")
        || h == "bilibili.com"
        || h.ends_with(".bilibili.com")
}

/// Selects the best CC / AI subtitle track: prefers human Chinese -> any human -> AI Chinese -> first.
pub fn select_preferred_subtitle<'a>(
    tracks: &'a [BiliSubtitleTrack],
) -> Option<&'a BiliSubtitleTrack> {
    let valid: Vec<&BiliSubtitleTrack> = tracks
        .iter()
        .filter(|t| !t.subtitle_url.trim().is_empty())
        .collect();
    if valid.is_empty() {
        return None;
    }
    let is_zh = |lan: &str| {
        let low = lan.to_ascii_lowercase();
        let base = low.strip_prefix("ai-").unwrap_or(&low);
        base == "zh" || base.starts_with("zh-") || base == "cmn" || base.starts_with("cmn-")
    };

    valid
        .iter()
        .copied()
        .find(|t| !t.is_ai && is_zh(&t.lan))
        .or_else(|| valid.iter().copied().find(|t| !t.is_ai))
        .or_else(|| valid.iter().copied().find(|t| is_zh(&t.lan)))
        .or_else(|| valid.first().copied())
}

fn format_lrc_timestamp(sec: f64) -> String {
    let total_cs = (sec.max(0.0) * 100.0).floor() as u64;
    let mins = total_cs / 6000;
    let secs = (total_cs % 6000) / 100;
    let cs = total_cs % 100;
    format!("[{mins:02}:{secs:02}.{cs:02}]")
}

/// Converts a Bilibili CC/AI subtitle JSON (`{ "body": [{ "from", "to", "content" }] }`) into synced LRC.
pub fn subtitle_body_to_lrc(body_json: &Value, title: Option<&str>) -> Option<String> {
    let arr = body_json.get("body").and_then(Value::as_array)?;
    let mut cues: Vec<(f64, f64, String)> = arr
        .iter()
        .filter_map(|item| {
            let from = item.get("from").and_then(Value::as_f64)?;
            let to = item.get("to").and_then(Value::as_f64)?;
            let raw = item.get("content").and_then(Value::as_str)?;
            let content = raw
                .replace(['\r', '\n'], " ")
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            if !from.is_finite() || !to.is_finite() || from < 0.0 || to <= from || content.is_empty() {
                return None;
            }
            Some((from, to, content))
        })
        .collect();
    if cues.is_empty() {
        return None;
    }
    cues.sort_by(|a, b| a.0.total_cmp(&b.0));

    let mut lines = Vec::with_capacity(cues.len() * 2 + 2);
    if let Some(t) = title.map(str::trim).filter(|s| !s.is_empty()) {
        let safe_t = t.replace('[', "［").replace(']', "］");
        lines.push(format!("[ti:{safe_t}]"));
    }
    lines.push("[by:Bilibili CC]".to_string());

    for (idx, (from, to, content)) in cues.iter().enumerate() {
        lines.push(format!("{}{content}", format_lrc_timestamp(*from)));
        let next_from = cues.get(idx + 1).map(|c| c.0);
        // Emit empty clearing line when a meaningful silence gap exists after this subtitle cue
        if (*to - *from) >= 0.1 && next_from.is_none_or(|nf| nf - *to >= 0.4) {
            lines.push(format_lrc_timestamp(*to));
        }
    }
    Some(lines.join("\n"))
}

/// Fetches player metadata (`subtitles`, `view_points` chapters, and recognized `bgm_info`)
/// from `/x/player/wbi/v2`.
pub async fn fetch_player_meta(
    bvid_or_track_id: &str,
    cookie: Option<&str>,
) -> Result<BiliPlayerMeta, String> {
    let (raw_vid, cid_opt) = parse_track_id_bvid_cid(bvid_or_track_id)?;
    let (bvid, cid) = resolve_bvid_and_cid(&raw_vid, cid_opt, cookie).await?;
    let params = [("bvid", bvid.clone()), ("cid", cid.to_string())];
    let json = bili_get_wbi_json(
        "https://api.bilibili.com/x/player/wbi/v2",
        &params,
        cookie,
    )
    .await?;
    let code = json.get("code").and_then(Value::as_i64).unwrap_or(-1);
    if code != 0 {
        let msg = json.get("message").and_then(Value::as_str).unwrap_or("未知错误");
        return Err(format_bili_api_error("获取 B 站播放器字幕与章节信息", code, msg));
    }

    let mut subtitles = Vec::new();
    if let Some(arr) = json
        .pointer("/data/subtitle/subtitles")
        .and_then(Value::as_array)
    {
        for s in arr {
            let Some(url) = normalize_bili_cover_url(s.get("subtitle_url").and_then(Value::as_str)) else {
                continue;
            };
            let id = s.get("id").and_then(Value::as_u64).unwrap_or(0);
            let lan = s
                .get("lan")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim()
                .to_string();
            let lan_doc = s
                .get("lan_doc")
                .and_then(Value::as_str)
                .unwrap_or(&lan)
                .trim()
                .to_string();
            let ai_type = s.get("ai_type").and_then(Value::as_i64).unwrap_or(0);
            let is_ai = ai_type == 1 || lan.to_ascii_lowercase().starts_with("ai-");
            subtitles.push(BiliSubtitleTrack {
                id,
                lan,
                lan_doc,
                subtitle_url: url,
                is_ai,
            });
        }
    }

    let mut view_points = Vec::new();
    if let Some(arr) = json.pointer("/data/view_points").and_then(Value::as_array) {
        for vp in arr {
            let from_sec = vp.get("from").and_then(Value::as_f64).unwrap_or(0.0);
            let to_sec = vp.get("to").and_then(Value::as_f64).unwrap_or(0.0);
            let content = strip_html_and_unescape(
                vp.get("content").and_then(Value::as_str).unwrap_or_default(),
            );
            if !content.is_empty() && from_sec.is_finite() && to_sec.is_finite() {
                view_points.push(BiliViewPoint {
                    from_sec: from_sec.max(0.0),
                    to_sec: to_sec.max(from_sec.max(0.0)),
                    content,
                });
            }
        }
    }

    let bgm_info = json
        .pointer("/data/bgm_info")
        .filter(|v| v.is_object())
        .and_then(|bgm| {
            let title = strip_html_and_unescape(
                bgm.get("music_title").and_then(Value::as_str).unwrap_or_default(),
            );
            if title.is_empty() {
                return None;
            }
            let music_id = bgm
                .get("music_id")
                .map(|v| match v {
                    Value::String(s) => s.trim().to_string(),
                    Value::Number(n) => n.to_string(),
                    _ => String::new(),
                })
                .unwrap_or_default();
            let jump_url = normalize_bili_cover_url(bgm.get("jump_url").and_then(Value::as_str));
            Some(BiliBgmInfo {
                music_id,
                music_title: title,
                jump_url,
            })
        });

    Ok(BiliPlayerMeta {
        bvid,
        cid,
        subtitles,
        view_points,
        bgm_info,
    })
}

const BILI_SUBTITLE_MAX_BYTES: usize = 2 * 1024 * 1024;
const BILI_SUBTITLE_MAX_REDIRECTS: usize = 3;

fn validate_subtitle_url(raw: &str) -> Result<url::Url, String> {
    let parsed = url::Url::parse(raw.trim())
        .map_err(|e| format!("无效的 B 站字幕 URL: {e}"))?;
    if parsed.scheme() != "https"
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || !parsed.host_str().is_some_and(is_allowed_subtitle_host)
    {
        return Err("拒绝访问非官方域名的 B 站字幕地址".to_string());
    }
    Ok(parsed)
}

/// Fetches the best available Bilibili CC/AI subtitle for a video and converts it into synced LRC.
/// Enforces HTTPS-only + `hdslb.com`/`bilibili.com` host validation on the initial URL and every
/// redirect hop (`Policy::none()`), plus a hard 2 MiB streaming body cap before JSON parsing.
pub async fn fetch_subtitle_lrc(
    bvid_or_track_id: &str,
    cookie: Option<&str>,
) -> Result<Option<String>, String> {
    let meta = fetch_player_meta(bvid_or_track_id, cookie).await?;
    let Some(track) = select_preferred_subtitle(&meta.subtitles) else {
        return Ok(None);
    };
    let mut current_url = validate_subtitle_url(&track.subtitle_url)?;
    let mut final_resp = None;
    for _ in 0..=BILI_SUBTITLE_MAX_REDIRECTS {
        let resp = BILI_REDIRECT_HTTP
            .get(current_url.as_str())
            .header("Referer", BILI_REFERER)
            .header("Accept", "application/json, text/plain, */*")
            .send()
            .await
            .map_err(|e| format!("下载 B 站字幕失败: {e}"))?;
        if resp.status().is_redirection() {
            let loc = resp
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .ok_or_else(|| "B 站字幕重定向缺少 Location 头".to_string())?;
            let next = current_url
                .join(loc)
                .map_err(|e| format!("无效的 B 站字幕重定向 URL: {e}"))?;
            current_url = validate_subtitle_url(next.as_str())?;
            continue;
        }
        final_resp = Some(resp);
        break;
    }
    let mut resp = final_resp.ok_or_else(|| "B 站字幕重定向次数过多".to_string())?;
    if !resp.status().is_success() {
        return Err(format!("B 站字幕请求 HTTP {}", resp.status().as_u16()));
    }
    if let Some(len) = resp.content_length() {
        if len > BILI_SUBTITLE_MAX_BYTES as u64 {
            return Err("B 站字幕文件超过 2 MiB 安全上限".to_string());
        }
    }
    let mut buf = Vec::with_capacity(
        resp.content_length()
            .map(|n| (n as usize).min(BILI_SUBTITLE_MAX_BYTES))
            .unwrap_or(16 * 1024),
    );
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| format!("读取 B 站字幕响应失败: {e}"))?
    {
        if buf.len().saturating_add(chunk.len()) > BILI_SUBTITLE_MAX_BYTES {
            return Err("B 站字幕文件超过 2 MiB 安全上限".to_string());
        }
        buf.extend_from_slice(&chunk);
    }
    let body_json: Value = serde_json::from_slice(&buf)
        .map_err(|e| format!("解析 B 站字幕 JSON 失败: {e}"))?;
    Ok(subtitle_body_to_lrc(&body_json, None))
}

// ============================================================================
// Pure-Rust Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn wbi_mixin_key_and_signing_are_deterministic_and_spec_compliant() {
        // Official Bilibili WBI reference vector from bilibili-API-collect
        let img = extract_wbi_key_stem(
            "https://i0.hdslb.com/bfs/wbi/7cd084941338484aae1ad9425b84077c.png",
        );
        let sub = extract_wbi_key_stem(
            "https://i0.hdslb.com/bfs/wbi/4932caff0ff746eab6f01bf08b70ac45.png",
        );
        assert_eq!(img, "7cd084941338484aae1ad9425b84077c");
        assert_eq!(sub, "4932caff0ff746eab6f01bf08b70ac45");

        let mixin = compute_wbi_mixin_key(&img, &sub);
        assert_eq!(mixin, "ea1db124af3c7062474693fa704f4ff8");
        assert_eq!(mixin.len(), 32);

        // Verify sorting, filtering `!'()*`, space -> `%20` (not `+`), and determinism
        let mut p1 = vec![
            ("keyword".to_string(), "ASMR (助眠)!* '雨声'".to_string()),
            ("search_type".to_string(), "video".to_string()),
            ("page".to_string(), "1".to_string()),
        ];
        let mut p2 = vec![
            ("page".to_string(), "1".to_string()),
            ("search_type".to_string(), "video".to_string()),
            ("keyword".to_string(), "ASMR (助眠)!* '雨声'".to_string()),
        ];

        let q1 = sign_wbi_params_with_key(&mut p1, &mixin, 1700000000);
        let q2 = sign_wbi_params_with_key(&mut p2, &mixin, 1700000000);
        assert_eq!(q1, q2);
        assert!(q1.contains("keyword=ASMR%20%E5%8A%A9%E7%9C%A0%20%E9%9B%A8%E5%A3%B0"));
        assert!(!q1.contains('+'));
        assert!(q1.contains("&wts=1700000000&w_rid="));
        let expected_base = "keyword=ASMR%20%E5%8A%A9%E7%9C%A0%20%E9%9B%A8%E5%A3%B0&page=1&search_type=video&wts=1700000000";
        let expected_rid = md5_hex(format!("{expected_base}{mixin}").as_bytes());
        assert_eq!(q1, format!("{expected_base}&w_rid={expected_rid}"));

        // UTC+8 calendar day boundary: 2024-01-01 15:59:59 UTC == 23:59:59 CST vs +1s == 00:00:00 CST next day
        let before_cst_midnight = 1_704_124_799u64;
        let at_cst_midnight = 1_704_124_800u64;
        assert_eq!(
            current_cst_day_for_ts(before_cst_midnight) + 1,
            current_cst_day_for_ts(at_cst_midnight)
        );
    }

    #[test]
    fn bv2av_and_av2bv_are_exact_and_safe() {
        // Canonical Bilibili BV <-> AV test vectors
        assert_eq!(bv2av("BV17x411w7KC"), Some(170001));
        assert_eq!(av2bv(170001), "BV17x411w7KC");
        assert_eq!(bv2av("bv17x411w7KC"), Some(170001));

        for aid in [2u64, 7, 170001, 455017605, 1_123_456_789] {
            let bv = av2bv(aid);
            assert!(bv.starts_with("BV1") && bv.len() == 12);
            assert_eq!(bv2av(&bv), Some(aid));
        }

        // Invalid & multi-byte UTF-8 inputs must fail safely without panic
        assert_eq!(bv2av(""), None);
        assert_eq!(bv2av("中文测试"), None);
        assert_eq!(bv2av("BV27x411w7KC"), None);
        assert_eq!(bv2av("BV1000000000"), None); // '0' is not in Bilibili Base58 alphabet
    }

    #[test]
    fn parse_bili_input_handles_bv_av_shortlink_fav_space_season_series_and_ctype() {
        assert_eq!(
            parse_bili_input("BV1xx411c7mD"),
            Some(BiliInputTarget::VideoBv {
                bvid: "BV1xx411c7mD".to_string(),
                page: None,
            })
        );
        assert_eq!(
            parse_bili_input("https://www.bilibili.com/video/BV1GJ411x7h7/?p=3&spm_id_from=333"),
            Some(BiliInputTarget::VideoBv {
                bvid: "BV1GJ411x7h7".to_string(),
                page: Some(3),
            })
        );
        assert_eq!(
            parse_bili_input("bv1Ab411c7mD"),
            Some(BiliInputTarget::VideoBv {
                bvid: "BV1Ab411c7mD".to_string(),
                page: None,
            })
        );
        assert_eq!(
            parse_bili_input("av170001"),
            Some(BiliInputTarget::VideoAv {
                aid: 170001,
                page: None,
            })
        );
        assert_eq!(
            parse_bili_input("https://www.bilibili.com/video/av170001?p=2"),
            Some(BiliInputTarget::VideoAv {
                aid: 170001,
                page: Some(2),
            })
        );
        assert_eq!(
            parse_bili_input("【助眠ASMR】超放松雨声 https://b23.tv/AbCd123 快来看看"),
            Some(BiliInputTarget::ShortLink {
                url: "https://b23.tv/AbCd123".to_string(),
            })
        );
        assert_eq!(
            parse_bili_input("ml987654321"),
            Some(BiliInputTarget::Favorite {
                media_id: "987654321".to_string(),
            })
        );
        assert_eq!(
            parse_bili_input("https://space.bilibili.com/123456/favlist?fid=654321&ftype=create"),
            Some(BiliInputTarget::Favorite {
                media_id: "654321".to_string(),
            })
        );
        assert_eq!(
            parse_bili_input("https://space.bilibili.com/123456/favlist?fid=654321&ctype=11"),
            Some(BiliInputTarget::Favorite {
                media_id: "654321".to_string(),
            })
        );
        // ctype=21 with fid denotes a subscribed season/collection, not a favorite folder
        assert_eq!(
            parse_bili_input("https://space.bilibili.com/123456/favlist?fid=778899&ctype=21"),
            Some(BiliInputTarget::Season {
                mid: "123456".to_string(),
                season_id: "778899".to_string(),
            })
        );
        assert_eq!(
            parse_bili_input("https://www.bilibili.com/medialist/detail/ml?ctype=21&fid=889900"),
            Some(BiliInputTarget::Season {
                mid: "0".to_string(),
                season_id: "889900".to_string(),
            })
        );
        // Series URL (`lists/{id}?type=series`, with extra query params, & `channel/seriesdetail?sid={id}`)
        assert_eq!(
            parse_bili_input("https://space.bilibili.com/12345/lists/556677?type=series"),
            Some(BiliInputTarget::Series {
                mid: Some("12345".to_string()),
                series_id: "556677".to_string(),
            })
        );
        assert_eq!(
            parse_bili_input("https://space.bilibili.com/12345/lists/556677?from=share&type=series&ref=1"),
            Some(BiliInputTarget::Series {
                mid: Some("12345".to_string()),
                series_id: "556677".to_string(),
            })
        );
        assert_eq!(
            parse_bili_input("https://space.bilibili.com/12345/channel/seriesdetail?sid=556678"),
            Some(BiliInputTarget::Series {
                mid: Some("12345".to_string()),
                series_id: "556678".to_string(),
            })
        );
        // Season URL (`lists/{id}` without type=series & `channel/collectiondetail?sid={id}`)
        assert_eq!(
            parse_bili_input("https://space.bilibili.com/12345/lists/998877?type=season"),
            Some(BiliInputTarget::Season {
                mid: "12345".to_string(),
                season_id: "998877".to_string(),
            })
        );
        assert_eq!(
            parse_bili_input("https://space.bilibili.com/12345/channel/collectiondetail?sid=998877"),
            Some(BiliInputTarget::Season {
                mid: "12345".to_string(),
                season_id: "998877".to_string(),
            })
        );
        assert_eq!(
            parse_bili_input("https://space.bilibili.com/45678901/video"),
            Some(BiliInputTarget::UpSpace {
                mid: "45678901".to_string(),
            })
        );
        assert_eq!(
            parse_bili_input("https://m.bilibili.com/space/45678901"),
            Some(BiliInputTarget::UpSpace {
                mid: "45678901".to_string(),
            })
        );
        assert_eq!(
            parse_bili_input("uid:45678901"),
            Some(BiliInputTarget::UpSpace {
                mid: "45678901".to_string(),
            })
        );
        // Plain search keywords must NOT false-trigger direct input parsing
        assert_eq!(parse_bili_input("ASMR 助眠 雨声"), None);
        assert_eq!(parse_bili_input("have a nice sleep 2026"), None);
    }

    #[test]
    fn extract_canonical_url_from_b23_html_handles_canonical_and_og_url() {
        let html1 = r#"<html><head><link rel="canonical" href="https://www.bilibili.com/video/BV17x411w7KC/?p=2"></head></html>"#;
        assert_eq!(
            extract_canonical_url_from_html(html1).as_deref(),
            Some("https://www.bilibili.com/video/BV17x411w7KC/?p=2")
        );
        let html2 = r#"<html><head><link href="https://www.bilibili.com/video/BV1GJ411x7h7/" rel="canonical"></head></html>"#;
        assert_eq!(
            extract_canonical_url_from_html(html2).as_deref(),
            Some("https://www.bilibili.com/video/BV1GJ411x7h7/")
        );
        let html3 = r#"<html><head><meta property="og:url" content="https://space.bilibili.com/12345/lists/888?type=series"></head></html>"#;
        assert_eq!(
            extract_canonical_url_from_html(html3).as_deref(),
            Some("https://space.bilibili.com/12345/lists/888?type=series")
        );
        assert_eq!(extract_canonical_url_from_html("<html><body>ok</body></html>"), None);
    }

    #[test]
    fn strip_html_and_unescape_cleans_search_highlights_and_entities() {
        let raw = r#"【<em class="keyword">ASMR</em>】Rain &amp; Thunder &#39;Sleep&#39; &quot;100%&quot; &lt;3&gt; &#x266A;"#;
        assert_eq!(
            strip_html_and_unescape(raw),
            r#"【ASMR】Rain & Thunder 'Sleep' "100%" <3> ♪"#
        );
        assert_eq!(
            normalize_bili_cover_url(Some("//i0.hdslb.com/bfs/archive/test.jpg")),
            Some("https://i0.hdslb.com/bfs/archive/test.jpg".to_string())
        );
        assert_eq!(
            normalize_bili_cover_url(Some("http://i1.hdslb.com/bfs/face/avatar.jpg")),
            Some("https://i1.hdslb.com/bfs/face/avatar.jpg".to_string())
        );
        assert_eq!(normalize_bili_cover_url(Some("   ")), None);
    }

    #[test]
    fn clean_bili_music_title_extracts_song_names_and_strips_noise() {
        assert_eq!(
            clean_bili_music_title("【4K60FPS】《稻香》周杰伦 演唱会现场【Hi-Res无损】"),
            "稻香"
        );
        assert_eq!(
            clean_bili_music_title("【MV】YOASOBI「夜に駆ける」Official Music Video"),
            "夜に駆ける"
        );
        assert_eq!(
            clean_bili_music_title("【无损纯享】晴天 - 周杰伦 (4K Official MV)"),
            "晴天 - 周杰伦"
        );
        assert_eq!(clean_bili_music_title("【4K】"), "【4K】");
    }

    #[test]
    fn parse_duration_str_handles_mmss_hhmmss_and_long_minutes() {
        assert_eq!(parse_duration_str("03:45"), 225.0);
        assert_eq!(parse_duration_str("45:12"), 2712.0);
        assert_eq!(parse_duration_str("120:05"), 7205.0);
        assert_eq!(parse_duration_str("1:30:45"), 5445.0);
        assert_eq!(parse_duration_str("360"), 360.0);
        assert_eq!(parse_duration_str(""), 0.0);
    }

    #[test]
    fn search_parsers_filter_ketang_and_parse_bili_users() {
        let ketang = json!({
            "type": "ketang",
            "bvid": "",
            "title": "付费课程",
            "author": "讲师"
        });
        assert!(parse_search_video_node(&ketang).is_none());

        let normal = json!({
            "type": "video",
            "bvid": "BV17x411w7KC",
            "title": "<em class=\"keyword\">测试</em>歌曲",
            "author": "音乐UP",
            "duration": "04:20",
            "play": 123456
        });
        let item = parse_search_video_node(&normal).expect("valid video");
        assert_eq!(item.bvid, "BV17x411w7KC");
        assert_eq!(item.title, "测试歌曲");
        assert_eq!(item.duration_sec, 260.0);

        let user = json!({
            "mid": 946974,
            "uname": "影视飓风",
            "usign": "无限进步",
            "fans": 10_000_000,
            "videos": 520,
            "upic": "//i0.hdslb.com/bfs/face/test.jpg"
        });
        let card = parse_search_user_node(&user).expect("valid bili-up card");
        assert_eq!(card.kind, "bili-up");
        assert_eq!(card.id, "946974");
        assert_eq!(card.title, "影视飓风");
        assert_eq!(
            card.artwork_url.as_deref(),
            Some("https://i0.hdslb.com/bfs/face/test.jpg")
        );
    }

    #[test]
    fn history_cursor_parser_handles_progress_multipage_and_non_archive() {
        let live_item = json!({
            "title": "直播间",
            "history": { "business": "live", "bvid": "" }
        });
        assert!(parse_history_cursor_entry(&live_item).is_none());

        let finished = json!({
            "title": "周杰伦 演唱会",
            "cover": "//i0.hdslb.com/bfs/archive/a.jpg",
            "author_name": "音乐搬运",
            "duration": 300,
            "progress": -1,
            "view_at": 1700001234,
            "videos": 3,
            "history": {
                "business": "archive",
                "bvid": "BV17x411w7KC",
                "cid": 556677,
                "page": 2,
                "part": "夜曲"
            }
        });
        let entry = parse_history_cursor_entry(&finished).expect("valid archive history");
        assert_eq!(entry.track.id, "bili:BV17x411w7KC:556677");
        assert_eq!(entry.track.name, "P2 夜曲");
        assert_eq!(entry.played_at_unix, Some(1700001234));
        assert_eq!(entry.progress_sec, Some(300.0));
        assert_eq!(entry.subtitle_badge.as_deref(), Some("已播完"));

        let mid = json!({
            "title": "助眠雨声",
            "covers": ["http://i1.hdslb.com/bfs/archive/b.jpg"],
            "author_name": "白噪音台",
            "duration": 3600,
            "progress": 125,
            "view_at": 1700002000,
            "videos": 1,
            "history": {
                "business": "archive",
                "bvid": "BV1GJ411x7h7",
                "cid": 998877,
                "page": 1,
                "part": ""
            }
        });
        let mid_entry = parse_history_cursor_entry(&mid).expect("valid mid-progress history");
        assert_eq!(mid_entry.progress_sec, Some(125.0));
        assert_eq!(mid_entry.subtitle_badge.as_deref(), Some("听到 02:05"));
    }

    #[test]
    fn dash_audio_extraction_quality_dolby_gate_cdn_ordering_and_loudness() {
        let sample_playurl = json!({
            "code": 0,
            "data": {
                "volume": {
                    "measured_i": -11.5,
                    "target_i": -14.0
                },
                "dash": {
                    "video": [
                        {
                            "id": 80,
                            "baseUrl": "https://cdn.bilivideo.com/video-1080p.m4s",
                            "backupUrl": ["https://cdn2.bilivideo.com/video-1080p.m4s"],
                            "bandwidth": 4_000_000,
                            "codecs": "avc1.640028",
                            "mimeType": "video/mp4"
                        }
                    ],
                    "audio": [
                        {
                            "id": 30216,
                            "baseUrl": "https://upos-sz-mirrorali.bilivideo.com/audio-64k.m4s?deadline=1893456000",
                            "backupUrl": ["https://upos-sz-mirrorcos.bilivideo.com/audio-64k.m4s?deadline=1893456000"],
                            "bandwidth": 66_000,
                            "codecs": "mp4a.40.2",
                            "mimeType": "audio/mp4"
                        },
                        {
                            "id": 30232,
                            "baseUrl": "https://upos-sz-mirrorali.bilivideo.com/audio-132k.m4s?deadline=1893456000",
                            "backupUrl": ["https://upos-sz-mirrorcos.bilivideo.com/audio-132k.m4s?deadline=1893456000"],
                            "bandwidth": 134_000,
                            "codecs": "mp4a.40.2",
                            "mimeType": "audio/mp4"
                        },
                        {
                            "id": 30280,
                            "baseUrl": "https://xy1x2x3.mcdn.bilivideo.cn/audio-192k.m4s?os=mcdn&deadline=1893456000",
                            "backupUrl": [
                                "https://upos-sz-mirrorcos.bilivideo.com/audio-192k.m4s?deadline=1893456000",
                                "https://upos-sz-mirrorali.bilivideo.com/audio-192k.m4s?deadline=1893456000"
                            ],
                            "bandwidth": 195_000,
                            "codecs": "mp4a.40.2",
                            "mimeType": "audio/mp4"
                        }
                    ],
                    "dolby": {
                        "type": 2,
                        "audio": [
                            {
                                "id": 30250,
                                "base_url": "https://upos-sz-mirrorhw.bilivideo.com/audio-dolby.m4s?deadline=1893456000",
                                "backup_url": ["https://upos-sz-mirrorcos.bilivideo.com/audio-dolby.m4s?deadline=1893456000"],
                                "bandwidth": 388_000,
                                "codecs": "ec-3",
                                "mime_type": "audio/mp4"
                            }
                        ]
                    },
                    "flac": {
                        "display": true,
                        "audio": {
                            "id": 30251,
                            "baseUrl": "https://upos-sz-mirrorali.bilivideo.com/audio-flac.m4s?deadline=1893456000",
                            "backupUrl": ["https://upos-sz-mirrorcos.bilivideo.com/audio-flac.m4s?deadline=1893456000"],
                            "bandwidth": 1_240_000,
                            "codecs": "fLaC",
                            "mimeType": "audio/mp4"
                        }
                    }
                }
            }
        });

        let cands = extract_dash_audio_candidates(&sample_playurl);
        assert_eq!(cands.len(), 5);
        assert!(cands.iter().all(|c| !c.base_url.contains("video-1080p")));

        // Loudness extraction (`voice_balance=1`)
        let (lufs, gain) = extract_playurl_loudness(&sample_playurl);
        assert_eq!(lufs, Some(-11.5));
        assert_eq!(gain, Some(-2.5));

        // HiResFlac -> 30251 FLAC (MP4-wrapped ISO-BMFF `.m4s` must use `.m4a` so MF demuxes `audio/mp4`)
        let hires = select_best_dash_audio(&cands, BilibiliQuality::HiResFlac).unwrap();
        assert_eq!(hires.id, 30251);
        let hires_stream =
            dash_candidate_to_stream_ex(hires, None, BilibiliCdnPref::Auto, lufs, gain);
        assert_eq!(hires_stream.file_ext, "m4a");
        assert_eq!(hires_stream.codec, "FLAC");
        assert_eq!(hires_stream.quality_label, "B站无损 FLAC");
        assert_eq!(hires_stream.nominal_bitrate_kbps, 1240);
        assert_eq!(hires_stream.referer, "https://www.bilibili.com");
        assert_eq!(hires_stream.loudness_lufs, Some(-11.5));
        assert_eq!(hires_stream.gain_db, Some(-2.5));
        assert_eq!(hires_stream.expires_at_unix, Some(1_893_456_000));
        assert!(hires_stream.use_range_stream);
        assert_eq!(
            hires_stream.fallback_urls,
            vec!["https://upos-sz-mirrorcos.bilivideo.com/audio-flac.m4s?deadline=1893456000".to_string()]
        );

        // Raw native FLAC stream (`mimeType: "audio/flac"`) still uses `.flac`
        let raw_flac_cand = DashAudioCandidate {
            id: 30251,
            base_url: "https://cdn1.bilivideo.com/audio-raw.flac".to_string(),
            backup_urls: Vec::new(),
            bandwidth: 1_240_000,
            codecs: "flac".to_string(),
            mime_type: "audio/flac".to_string(),
        };
        let raw_flac_stream = dash_candidate_to_stream(&raw_flac_cand, None);
        assert_eq!(raw_flac_stream.file_ext, "flac");
        assert_eq!(raw_flac_stream.codec, "FLAC");

        // Dolby gating: without 30251 FLAC:
        // - prefer_dolby = false (default Windows MF safe) degrades to 30280 AAC!
        // - prefer_dolby = true selects 30250 Dolby!
        let no_flac: Vec<DashAudioCandidate> =
            cands.iter().filter(|c| c.id != 30251).cloned().collect();
        let safe_fallback =
            select_best_dash_audio_with_dolby(&no_flac, BilibiliQuality::HiResFlac, false).unwrap();
        assert_eq!(safe_fallback.id, 30280);
        let dolby =
            select_best_dash_audio_with_dolby(&no_flac, BilibiliQuality::HiResFlac, true).unwrap();
        assert_eq!(dolby.id, 30250);
        let dolby_stream = dash_candidate_to_stream(dolby, None);
        assert_eq!(dolby_stream.file_ext, "m4a");
        assert_eq!(dolby_stream.codec, "Dolby");
        assert_eq!(dolby_stream.quality_label, "B站杜比音频");

        // MCDN deprioritization & CDN preference ordering on 30280 (primary was mcdn!)
        let high = select_best_dash_audio(&cands, BilibiliQuality::High192k).unwrap();
        assert_eq!(high.id, 30280);
        let auto_stream = dash_candidate_to_stream_ex(high, None, BilibiliCdnPref::Auto, None, None);
        assert!(auto_stream.url.contains("upos-sz-mirrorcos"));
        assert!(auto_stream.fallback_urls.last().unwrap().contains("mcdn.bilivideo.cn"));

        let ali_stream = dash_candidate_to_stream_ex(high, None, BilibiliCdnPref::Ali, None, None);
        assert!(ali_stream.url.contains("upos-sz-mirrorali"));
        assert!(ali_stream.fallback_urls[0].contains("upos-sz-mirrorcos"));
        assert!(ali_stream.fallback_urls[1].contains("mcdn.bilivideo.cn"));

        // Raw IPv4 PCDN URL detection
        assert!(is_mcdn_url("http://112.90.139.21:4480/v1/resource/12345.m4s"));
        assert!(is_mcdn_url("https://upos-sz-mirror.bilivideo.com/a.m4s?os=mcdn"));
        assert!(!is_mcdn_url("https://upos-sz-mirrorali.bilivideo.com/a.m4s?os=upos"));

        // Standard132k -> 30232 & Low64k -> 30216
        assert_eq!(
            select_best_dash_audio(&cands, BilibiliQuality::Standard132k).unwrap().id,
            30232
        );
        assert_eq!(
            select_best_dash_audio(&cands, BilibiliQuality::Low64k).unwrap().id,
            30216
        );

        // Expiry detection
        assert!(is_stream_url_expiring(
            "https://upos-sz-mirrorali.bilivideo.com/a.m4s?deadline=1600000000",
            60
        ));
        assert!(!is_stream_url_expiring(
            "https://upos-sz-mirrorali.bilivideo.com/a.m4s?deadline=4102444800",
            60
        ));
    }

    #[test]
    fn subtitle_host_validation_selection_and_lrc_conversion() {
        assert!(is_allowed_subtitle_host("aisubtitle.hdslb.com"));
        assert!(is_allowed_subtitle_host("i0.hdslb.com"));
        assert!(is_allowed_subtitle_host("api.bilibili.com"));
        assert!(!is_allowed_subtitle_host("evil-hdslb.com"));
        assert!(!is_allowed_subtitle_host("hdslb.com.evil.com"));
        assert!(!is_allowed_subtitle_host("example.com"));
        assert!(validate_subtitle_url("https://aisubtitle.hdslb.com/bfs/subtitle/123.json").is_ok());
        assert!(validate_subtitle_url("http://aisubtitle.hdslb.com/bfs/subtitle/123.json").is_err());
        assert!(validate_subtitle_url("https://127.0.0.1/internal.json").is_err());
        assert!(validate_subtitle_url("https://hdslb.com.evil.com/sub.json").is_err());
        assert!(validate_subtitle_url("https://user@aisubtitle.hdslb.com/sub.json").is_err());
        let base = validate_subtitle_url("https://aisubtitle.hdslb.com/bfs/sub/a.json").unwrap();
        let ok_hop = base.join("https://i0.hdslb.com/bfs/sub/b.json").unwrap();
        assert!(validate_subtitle_url(ok_hop.as_str()).is_ok());
        let evil_hop = base.join("https://evil.example.com/pwn.json").unwrap();
        assert!(validate_subtitle_url(evil_hop.as_str()).is_err());
        let http_downgrade = base.join("http://i0.hdslb.com/bfs/sub/b.json").unwrap();
        assert!(validate_subtitle_url(http_downgrade.as_str()).is_err());

        let tracks = vec![
            BiliSubtitleTrack {
                id: 1,
                lan: "ai-zh".to_string(),
                lan_doc: "中文（自动生成）".to_string(),
                subtitle_url: "https://aisubtitle.hdslb.com/1.json".to_string(),
                is_ai: true,
            },
            BiliSubtitleTrack {
                id: 2,
                lan: "en-US".to_string(),
                lan_doc: "英语".to_string(),
                subtitle_url: "https://i0.hdslb.com/2.json".to_string(),
                is_ai: false,
            },
            BiliSubtitleTrack {
                id: 3,
                lan: "zh-CN".to_string(),
                lan_doc: "中文".to_string(),
                subtitle_url: "https://i0.hdslb.com/3.json".to_string(),
                is_ai: false,
            },
        ];
        assert_eq!(select_preferred_subtitle(&tracks).unwrap().id, 3);
        assert_eq!(select_preferred_subtitle(&tracks[..2]).unwrap().id, 2);
        assert_eq!(select_preferred_subtitle(&tracks[..1]).unwrap().id, 1);

        let body = json!({
            "body": [
                { "from": 12.34, "to": 15.0, "content": "第二句\n换行" },
                { "from": 1.25, "to": 3.5, "content": "第一句" }
            ]
        });
        let lrc = subtitle_body_to_lrc(&body, Some("测试[标题]")).expect("lrc generated");
        assert!(lrc.contains("[ti:测试［标题］]"));
        assert!(lrc.contains("[00:01.25]第一句"));
        assert!(lrc.contains("[00:03.50]"));
        assert!(lrc.contains("[00:12.34]第二句 换行"));
    }

    #[test]
    fn cookie_normalization_csrf_and_buvid_merge_strip_attributes() {
        let raw_set_cookies = "\
Set-Cookie: SESSDATA=abc%2C123%2Cxyz; Path=/; Domain=.bilibili.com; HttpOnly; Secure
Set-Cookie: bili_jct=csrf999; Path=/; Domain=.bilibili.com
Set-Cookie: DedeUserID=424242; Path=/; Domain=.bilibili.com
Set-Cookie: DedeUserID__ckMd5=deadbeef; Path=/";
        let norm = normalize_bili_cookie(raw_set_cookies);
        assert!(has_sessdata_cookie(&norm));
        assert_eq!(extract_uid_from_cookie(&norm), Some(424242));
        assert_eq!(extract_csrf_from_cookie(raw_set_cookies).as_deref(), Some("csrf999"));
        assert!(!norm.contains("Path="));
        assert!(!norm.contains("Domain="));
        assert!(!norm.contains("HttpOnly"));

        let buvid = CachedBuvid {
            buvid3: "TEST-BUVID3-infoc".to_string(),
            buvid4: "TEST-BUVID4".to_string(),
            b_nut: "1700000000".to_string(),
            fetched_at: Instant::now(),
        };
        let merged = merge_cookies_with_buvid(Some(&norm), Some(&buvid));
        assert!(merged.contains("SESSDATA=abc%2C123%2Cxyz"));
        assert!(merged.contains("buvid3=TEST-BUVID3-infoc"));
        assert!(merged.contains("buvid4=TEST-BUVID4"));
        assert!(merged.contains("b_nut=1700000000"));
    }

    #[test]
    fn video_id_and_track_id_parsers_do_not_panic_on_four_cjk_char_12_byte_strings() {
        // 4 CJK characters = 12 UTF-8 bytes; byte index 2 falls inside `'中'` (0..3)!
        let four_cjk = "中文测试";
        assert_eq!(four_cjk.len(), 12);

        assert!(extract_video_lookup_query(four_cjk).is_err());
        assert!(extract_video_lookup_query(&format!("bili:{four_cjk}:12345")).is_err());

        let (vid, cid) = parse_track_id_bvid_cid(four_cjk).expect("no slice panic");
        assert_eq!(vid, four_cjk);
        assert_eq!(cid, None);

        let (vid2, cid2) = parse_track_id_bvid_cid(&format!("bili:{four_cjk}:98765"))
            .expect("no slice panic with cid");
        assert_eq!(vid2, four_cjk);
        assert_eq!(cid2, Some(98765));

        // Valid lowercase bv IDs still normalize to uppercase BV prefix
        assert_eq!(
            extract_video_lookup_query("bili:bv1GJ411x7h7:12345").expect("valid bvid"),
            ("bvid".to_string(), "BV1GJ411x7h7".to_string())
        );
        assert_eq!(
            parse_track_id_bvid_cid("bili:bv1GJ411x7h7:12345").expect("valid track id"),
            ("BV1GJ411x7h7".to_string(), Some(12345))
        );

        // Multi-byte cookie string straddling byte index 7 / 11 must not panic
        assert_eq!(normalize_bili_cookie("中文测试全部媒体测试=123"), "");
    }

    #[test]
    fn dash_stream_never_attaches_session_cookies() {
        let cand = DashAudioCandidate {
            id: 30280,
            base_url: "http://112.90.139.21:4480/v1/resource/12345.m4s?deadline=1893456000"
                .to_string(),
            backup_urls: vec![
                "https://upos-sz-mirrorali.bilivideo.com/audio.m4s?deadline=1893456000".to_string(),
            ],
            bandwidth: 192_000,
            codecs: "mp4a.40.2".to_string(),
            mime_type: "audio/mp4".to_string(),
        };
        let secret = Some("SESSDATA=super_secret; bili_jct=csrf_token; DedeUserID=42".to_string());
        let stream_ex =
            dash_candidate_to_stream_ex(&cand, secret.clone(), BilibiliCdnPref::Auto, None, None);
        assert!(
            stream_ex.cookie.is_none(),
            "DASH CDN stream must never carry SESSDATA/bili_jct cookies"
        );
        let stream_compat = dash_candidate_to_stream(&cand, secret);
        assert!(stream_compat.cookie.is_none());
    }

    #[tokio::test]
    async fn non_p1_cid_does_not_poison_p1_cid_cache() {
        let bvid = "BV1AuditCidCache01";
        let p1_cid = 100_001u64;
        let p2_cid = 200_002u64;
        let p3_cid = 300_003u64;
        store_cached_cid(bvid, p1_cid);
        assert_eq!(lookup_cached_cid(bvid), Some(p1_cid));

        // 1. Caller-supplied non-P1 cid in resolve_bvid_and_cid must NOT overwrite P1 in CID_CACHE
        let (resolved_bv, resolved_cid) = resolve_bvid_and_cid(bvid, Some(p2_cid), None)
            .await
            .expect("explicit BV+cid resolves offline");
        assert_eq!(resolved_bv, bvid);
        assert_eq!(resolved_cid, p2_cid);
        assert_eq!(
            lookup_cached_cid(bvid),
            Some(p1_cid),
            "Explicit P2 cid must not overwrite P1 cid in CID_CACHE"
        );

        // 2. Cloud history cursor entry for page > 1 must NOT overwrite P1 in CID_CACHE
        let p2_hist = json!({
            "title": "Multi-P Concert",
            "videos": 3,
            "history": {
                "business": "archive",
                "bvid": bvid,
                "cid": p2_cid,
                "page": 2,
                "part": "Encore"
            }
        });
        let entry = parse_history_cursor_entry(&p2_hist).expect("p2 history entry parses");
        assert_eq!(entry.track.id, format!("bili:{bvid}:{p2_cid}"));
        assert_eq!(
            lookup_cached_cid(bvid),
            Some(p1_cid),
            "Non-P1 history entry must not poison P1 CID_CACHE"
        );

        // 3. Legacy /x/v2/history shape with nested page.page > 1 must NOT overwrite P1 either
        let legacy_p3 = json!({
            "bvid": bvid,
            "cid": p3_cid,
            "title": "Multi-P Concert",
            "videos": 3,
            "page": { "page": 3 }
        });
        assert!(parse_history_cursor_entry(&legacy_p3).is_some());
        assert_eq!(lookup_cached_cid(bvid), Some(p1_cid));

        // 4. Genuine P1 history entry on a new bvid DOES populate CID_CACHE
        let p1_only_bv = "BV1AuditCidCache02";
        let p1_hist = json!({
            "title": "Single-P Track",
            "videos": 1,
            "history": {
                "business": "archive",
                "bvid": p1_only_bv,
                "cid": 400_004u64,
                "page": 1
            }
        });
        assert!(parse_history_cursor_entry(&p1_hist).is_some());
        assert_eq!(lookup_cached_cid(p1_only_bv), Some(400_004));
    }

    #[test]
    fn short_link_url_validation_enforces_scheme_userinfo_and_host() {
        assert!(validate_short_link_url("https://b23.tv/abc123").is_ok());
        assert!(validate_short_link_url("http://b23.tv/abc123").is_ok());
        assert!(validate_short_link_url("https://www.bilibili.com/video/BV1GJ411x7h7").is_ok());
        assert!(validate_short_link_url("ftp://b23.tv/abc123").is_err());
        assert!(validate_short_link_url("file:///C:/Windows/win.ini").is_err());
        assert!(validate_short_link_url("https://user@b23.tv/abc123").is_err());
        assert!(validate_short_link_url("https://user:pass@www.bilibili.com/video/BV1GJ411x7h7").is_err());
        assert!(validate_short_link_url("https://evil.example.com/b23.tv").is_err());
    }

    #[tokio::test]
    async fn fetch_season_detail_rejects_invalid_mid() {
        assert!(fetch_season_detail("123&extra=1:456", None).await.is_err());
        assert!(fetch_season_detail("abc:456", None).await.is_err());
        assert!(fetch_season_detail("-1:456", None).await.is_err());
        assert!(fetch_season_detail("+123:456", None).await.is_err());
        assert!(fetch_season_detail("123:456&bad=1", None).await.is_err());
    }

    #[test]
    fn hires_tier_classification_audio_traits_and_word_boundary_safety() {
        // Explicit Hi-Res markers (ASCII variants, punctuation variants, bit-depth/sample-rate, CJK)
        assert_eq!(
            classify_bili_hires_tier("【Hi-Res无损】周杰伦《稻香》24bit/96kHz 现场", "", &[], false),
            BiliHiResTier::HiRes
        );
        assert_eq!(
            classify_bili_hires_tier("【Hi·Res】YOASOBI - 夜に駆ける", "", &[], false),
            BiliHiResTier::HiRes
        );
        assert_eq!(
            classify_bili_hires_tier("久石让交响音乐会", "母带级录音 192kHz", &[], false),
            BiliHiResTier::HiRes
        );
        assert_eq!(
            classify_bili_hires_tier("测试曲目", "", &["DSD64".to_string()], false),
            BiliHiResTier::HiRes
        );

        let hires_traits = infer_bili_audio_traits("【Hi-Res】月光奏鸣曲", "", &[], false);
        assert_eq!(
            hires_traits,
            vec!["hi-res-lossless".to_string(), "lossless".to_string()]
        );
        assert_eq!(bili_audio_badge_from_traits(&hires_traits), Some("Hi-Res"));

        // Explicit FLAC / lossless markers (including CJK adjacent to ASCII)
        let flac_traits = infer_bili_audio_traits("无损FLAC纯享 - 晴天", "", &[], false);
        assert_eq!(flac_traits, vec!["lossless".to_string()]);
        assert_eq!(bili_audio_badge_from_traits(&flac_traits), Some("FLAC"));

        // Hi-Res + Dolby Atmos combination vs Dolby only
        let combo_traits = infer_bili_audio_traits("【Hi-Res + 杜比全景声】光年之外", "", &[], false);
        assert_eq!(
            combo_traits,
            vec![
                "hi-res-lossless".to_string(),
                "lossless".to_string(),
                "atmos".to_string(),
            ]
        );
        assert_eq!(bili_audio_badge_from_traits(&combo_traits), Some("Hi-Res"));

        let dolby_traits = infer_bili_audio_traits("【杜比全景声】演唱会", "", &[], false);
        assert_eq!(dolby_traits, vec!["atmos".to_string()]);
        assert_eq!(bili_audio_badge_from_traits(&dolby_traits), Some("杜比"));

        // Track returned by Hi-Res zone query without visible title keyword still gets lossless trait
        let query_traits = infer_bili_audio_traits("陈奕迅 十年 演唱会", "", &[], true);
        assert_eq!(query_traits, vec!["lossless".to_string()]);
        assert_eq!(bili_audio_badge_from_traits(&query_traits), Some("FLAC"));

        // ASCII word-boundary immunity: ordinary English words must never false-trigger wav/ape/hi res
        for safe_title in [
            "Synthwave Chill Mix",
            "Landscape Tape Sessions",
            "Sushi Restaurant BGM",
            "New Wave Escape",
        ] {
            assert_eq!(
                classify_bili_hires_tier(safe_title, "", &[], false),
                BiliHiResTier::Standard,
                "false positive on '{safe_title}'"
            );
            assert!(infer_bili_audio_traits(safe_title, "", &[], false).is_empty());
        }
    }

    #[test]
    fn hires_search_and_ranking_json_parsing_extracts_tags_typename_and_traits() {
        let search_payload = json!({
            "code": 0,
            "data": {
                "result": [
                    {
                        "type": "ketang",
                        "bvid": "BV1BadKetang0",
                        "title": "声乐课程 Hi-Res"
                    },
                    {
                        "type": "video",
                        "bvid": "bv1GJ411x7h7",
                        "title": "【<em class=\"keyword\">Hi-Res</em>】演唱会无损纯享",
                        "author": "音乐现场君",
                        "description": "24bit/96kHz 录音室母带",
                        "pic": "//i0.hdslb.com/bfs/archive/hires1.jpg",
                        "duration": "05:18",
                        "play": 250000,
                        "tag": "Hi-Res,无损音质，音乐现场",
                        "typename": "音乐现场"
                    },
                    {
                        // Case-variant duplicate bvid must be deduplicated cleanly
                        "type": "video",
                        "bvid": "BV1GJ411x7h7",
                        "title": "Duplicate entry",
                        "author": "dup",
                        "duration": "05:18"
                    }
                ]
            }
        });
        let parsed = parse_search_video_response(&search_payload).expect("valid search json");
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].bvid, "BV1GJ411x7h7");
        assert_eq!(parsed[0].typename, "音乐现场");
        assert_eq!(parsed[0].tags, vec!["Hi-Res", "无损音质", "音乐现场"]);
        assert!(parsed[0].audio_traits.iter().any(|t| t == "hi-res-lossless"));
        let tr = parsed[0].to_track();
        assert_eq!(tr.audio_traits, parsed[0].audio_traits);

        // Non-zero Bilibili anti-bot error surfaces formatted error code
        let err_payload = json!({ "code": -352, "message": "风控校验失败" });
        let err = parse_search_video_response(&err_payload).unwrap_err();
        assert!(err.contains("-352"));

        // Ranking / region dynamic parser filters non-av items and extracts tname + object tags
        let rank_payload = json!({
            "code": 0,
            "data": {
                "list": [
                    { "goto": "live", "bvid": "BV1LiveRoom01", "title": "音乐直播间" },
                    {
                        "goto": "av",
                        "bvid": "BV17x411w7KC",
                        "cid": 88990011,
                        "title": "钢琴独奏《月光》",
                        "desc": "古典器乐纯享",
                        "pic": "http://i1.hdslb.com/bfs/archive/piano.jpg",
                        "duration": 312,
                        "tname": "演奏",
                        "owner": { "name": "钢琴家" },
                        "stat": { "view": 88000 },
                        "tags": [{ "tag_name": "FLAC" }, { "tag_name": "钢琴" }]
                    }
                ]
            }
        });
        let ranked = parse_ranking_video_response(&rank_payload, "/data/list", 10);
        assert_eq!(ranked.len(), 1);
        assert_eq!(ranked[0].bvid, "BV17x411w7KC");
        assert_eq!(ranked[0].cid, Some(88990011));
        assert_eq!(ranked[0].typename, "演奏");
        assert_eq!(ranked[0].audio_traits, vec!["lossless".to_string()]);
        assert_eq!(ranked[0].to_track().id, "bili:BV17x411w7KC:88990011");
    }

    #[test]
    fn hires_merge_dedup_ranking_and_fallback_resilience() {
        let mk = |bvid: &str,
                  cid: Option<u64>,
                  title: &str,
                  dur: f64,
                  plays: u64,
                  typename: &str,
                  tags: &[&str],
                  art: Option<&str>| ParsedVideoItem {
            bvid: bvid.to_string(),
            cid,
            title: title.to_string(),
            author: "测试音乐人".to_string(),
            description: String::new(),
            artwork_url: art.map(str::to_string),
            duration_sec: dur,
            play_count: plays,
            reason: None,
            tags: tags.iter().map(|s| s.to_string()).collect(),
            typename: typename.to_string(),
            audio_traits: Vec::new(),
        };

        let primary = vec![
            // Short 15s clip with Hi-Res tag -> should be demoted below full-length music tracks
            mk("BV1ShortClp1", None, "Hi-Res 15秒预告片", 15.0, 500_000, "音乐综合", &["Hi-Res"], Some("https://i0.hdslb.com/short.jpg")),
            // Full-length Hi-Res live track (lowercase bv1..., missing cid in search payload)
            mk("bv1LiveHiRe1", None, "【Hi-Res】神级演唱会现场 Live", 285.0, 45_000, "音乐现场", &["Hi-Res", "无损"], None),
            // Plain query hit without explicit Hi-Res title keyword
            mk("BV1FlacSng02", None, "吉他指弹纯音乐", 240.0, 80_000, "演奏", &[], Some("https://i0.hdslb.com/guitar.jpg")),
        ];
        let fallback_rank = vec![
            // Duplicate of bv1LiveHiRe1 carrying cid, higher play_count, and cover art
            mk("BV1LiveHiRe1", Some(776655), "【Hi-Res】神级演唱会现场 Live", 285.0, 320_000, "音乐现场", &["Live"], Some("https://i0.hdslb.com/live.jpg")),
            // Plain fallback track without Hi-Res/FLAC keywords
            mk("BV1PlainPp03", Some(112233), "热门音乐榜单曲", 210.0, 900_000, "原创音乐", &[], Some("https://i0.hdslb.com/pop.jpg")),
        ];

        let merged = merge_and_rank_hires_items(
            &primary,
            &[&fallback_rank],
            Some("音乐现场"),
            10,
        );
        assert_eq!(merged.len(), 4, "duplicate BV1LiveHiRe1 must be merged once");
        assert_eq!(merged[0].bvid, "BV1LiveHiRe1");
        assert_eq!(merged[0].cid, Some(776655), "cid must be preserved from fallback pool");
        assert_eq!(merged[0].play_count, 320_000, "max play_count preserved on merge");
        assert_eq!(merged[0].artwork_url.as_deref(), Some("https://i0.hdslb.com/live.jpg"));
        assert!(merged[0].audio_traits.iter().any(|t| t == "hi-res-lossless"));
        assert!(merged[0].tags.iter().any(|t| t == "Live"));
        // Strict ranking order: Full-length Hi-Res > Full-length Lossless > 15s Clip > Plain Fallback
        let short_pos = merged.iter().position(|x| x.bvid == "BV1ShortClp1").unwrap();
        let flac_pos = merged.iter().position(|x| x.bvid == "BV1FlacSng02").unwrap();
        assert!(
            flac_pos < short_pos,
            "full-length lossless track ({flac_pos}) must outrank 15s clip ({short_pos})"
        );
        assert_eq!(merged.last().unwrap().bvid, "BV1PlainPp03");

        // Determinism & limit enforcement
        let merged_repeat = merge_and_rank_hires_items(
            &primary,
            &[&fallback_rank],
            Some("音乐现场"),
            2,
        );
        assert_eq!(merged_repeat.len(), 2);
        assert_eq!(merged_repeat[0].bvid, merged[0].bvid);
        assert_eq!(merged_repeat[1].bvid, merged[1].bvid);

        // Fallback resilience when WBI search returns empty (e.g. guest -352 / -412)
        let fallback_only = vec![
            mk("BV1FbNorml01", Some(101), "本周新歌推荐", 210.0, 400_000, "原创音乐", &[], Some("https://i0.hdslb.com/n1.jpg")),
            mk("BV1FbFlac002", Some(202), "【FLAC 无损】夜曲钢琴版", 230.0, 50_000, "演奏", &["无损"], Some("https://i0.hdslb.com/n2.jpg")),
        ];
        let resilient = merge_and_rank_hires_items(&[], &[&fallback_only], None, 10);
        assert_eq!(resilient.len(), 2);
        assert_eq!(resilient[0].bvid, "BV1FbFlac002", "lossless fallback must rise to #1");
        assert_eq!(resilient[0].audio_traits, vec!["lossless".to_string()]);
        assert!(
            resilient[1].audio_traits.is_empty(),
            "plain fallback track must not falsely claim lossless traits"
        );
    }

    #[test]
    fn hires_home_and_browse_sections_construction() {
        // Empty input yields None so offline error reporting is never masked
        assert!(build_hires_home_section(&[], false).is_none());

        let items = vec![
            ParsedVideoItem {
                bvid: "BV1HiResItem1".to_string(),
                cid: Some(12345),
                title: "【Hi-Res】交响乐现场".to_string(),
                author: "爱乐乐团".to_string(),
                description: String::new(),
                artwork_url: Some("https://i0.hdslb.com/art1.jpg".to_string()),
                duration_sec: 300.0,
                play_count: 150_000,
                reason: Some("已关注".to_string()),
                tags: vec!["Hi-Res".to_string()],
                typename: "音乐现场".to_string(),
                audio_traits: vec!["hi-res-lossless".to_string(), "lossless".to_string()],
            },
            ParsedVideoItem {
                bvid: "BV1FlacItem02".to_string(),
                cid: None,
                title: "【FLAC】无损人声".to_string(),
                author: "独立音乐人".to_string(),
                description: String::new(),
                artwork_url: Some("https://i0.hdslb.com/art2.jpg".to_string()),
                duration_sec: 220.0,
                play_count: 80_000,
                reason: None,
                tags: vec!["FLAC".to_string()],
                typename: "翻唱".to_string(),
                audio_traits: vec!["lossless".to_string()],
            },
        ];

        let home_guest = build_hires_home_section(&items, false).expect("guest hires section");
        assert_eq!(home_guest.id, "bili_hires_zone");
        assert_eq!(home_guest.title, "Hi-Res 无损专区");
        assert_eq!(home_guest.layout, HomeSectionLayout::NewFeatureHero);
        assert!(home_guest.subtitle.contains("登录大会员"));
        assert_eq!(
            home_guest.more,
            ShelfMoreTarget::OpenContainer {
                kind: "bili-hires".to_string(),
                id: "hires".to_string(),
                title: "Hi-Res 无损专区".to_string(),
            }
        );
        assert_eq!(home_guest.items.len(), 2);
        assert_eq!(home_guest.tracks.len(), 2);
        assert_eq!(home_guest.items[0].badge.as_deref(), Some("Hi-Res"));
        assert_eq!(home_guest.items[1].badge.as_deref(), Some("FLAC"));
        assert!(home_guest.tracks[0].audio_traits.iter().any(|t| t == "hi-res-lossless"));

        let home_vip = build_hires_home_section(&items, true).expect("logged-in hires section");
        assert!(home_vip.subtitle.contains("优先拉取 FLAC 30251"));

        let covers = vec![
            Some("https://i0.hdslb.com/c1.jpg".to_string()),
            Some("https://i0.hdslb.com/c2.jpg".to_string()),
            Some("https://i0.hdslb.com/c3.jpg".to_string()),
            Some("https://i0.hdslb.com/c4.jpg".to_string()),
            Some("https://i0.hdslb.com/c5.jpg".to_string()),
            Some("https://i0.hdslb.com/c6.jpg".to_string()),
        ];
        let browse = build_hires_browse_section(&covers);
        assert_eq!(browse.id, "bili_browse_hires_zone");
        assert_eq!(browse.items.len(), list_hires_categories().len());
        assert_eq!(browse.items.len(), 6);
        assert!(browse.items.iter().all(|c| c.kind == "bili-hires" && c.track_input.is_none()));
        assert_eq!(browse.items[0].id, "hires");
        assert_eq!(browse.items[1].id, "live");
        assert_eq!(browse.items[2].id, "instrumental");
        assert_eq!(browse.items[3].id, "original");
        assert_eq!(browse.items[4].id, "acg");
        assert_eq!(browse.items[5].id, BILI_MILLION_STUDIO_ID);
        assert_eq!(browse.items[4].artwork_url.as_deref(), Some("https://i0.hdslb.com/c5.jpg"));
        assert_eq!(browse.items[5].artwork_url.as_deref(), Some("https://i0.hdslb.com/c6.jpg"));
    }

    #[tokio::test]
    async fn hires_container_routing_detail_building_and_invalid_input_rejection() {
        assert!(is_supported_bili_detail_kind("bili-hires"));
        assert!(is_supported_bili_detail_kind("BILI-HIRES"));
        assert!(is_supported_bili_detail_kind("hires"));
        assert!(is_supported_bili_detail_kind("bili-video"));
        assert!(!is_supported_bili_detail_kind("bili-unknown"));
        assert_eq!(classify_detail_kind("bili-hires"), Some(BiliDetailKind::HiRes));
        assert_eq!(classify_detail_kind("hires"), Some(BiliDetailKind::HiRes));

        // Category alias resolution
        assert_eq!(resolve_hires_category("").unwrap().id, "hires");
        assert_eq!(resolve_hires_category("all").unwrap().id, "hires");
        assert_eq!(resolve_hires_category("live").unwrap().id, "live");
        assert_eq!(resolve_hires_category("现场").unwrap().id, "live");
        assert_eq!(resolve_hires_category("classical").unwrap().id, "instrumental");
        assert_eq!(resolve_hires_category("原创").unwrap().id, "original");
        assert_eq!(resolve_hires_category("OST").unwrap().id, "acg");
        assert!(resolve_hires_category("爵士").is_none());

        // Detail DTO construction & PlatformDetail conversion
        let sample_items = vec![ParsedVideoItem {
            bvid: "BV1DetailHi01".to_string(),
            cid: Some(445566),
            title: "【Hi-Res】Live 录音室版本".to_string(),
            author: "乐队".to_string(),
            description: "无损音频".to_string(),
            artwork_url: Some("https://i0.hdslb.com/d1.jpg".to_string()),
            duration_sec: 260.0,
            play_count: 99_000,
            reason: None,
            tags: vec!["Hi-Res".to_string()],
            typename: "音乐现场".to_string(),
            audio_traits: vec!["hi-res-lossless".to_string(), "lossless".to_string()],
        }];
        let covers = vec![Some("https://i0.hdslb.com/d1.jpg".to_string())];

        let root_detail = build_hires_detail(
            resolve_hires_category("hires"),
            "hires",
            sample_items.clone(),
            &covers,
            true,
        )
        .into_platform_detail();
        assert_eq!(root_detail.kind, "bili-hires");
        assert_eq!(root_detail.id, "hires");
        assert_eq!(root_detail.title, "Hi-Res 无损专区");
        assert_eq!(root_detail.total_track_count, Some(1));
        assert!(root_detail.extra_tags.iter().any(|t| t == "Hi-Res"));
        assert!(root_detail.extra_tags.iter().any(|t| t == "FLAC 30251"));
        assert_eq!(root_detail.release_sections.len(), 2);
        assert_eq!(root_detail.release_sections[0].key, "hires-categories");
        // Root must exclude itself from sub-category cards (5 remaining sub-categories incl. million-studio)
        assert_eq!(root_detail.release_sections[0].items.len(), 5);
        assert!(root_detail.release_sections[0].items.iter().all(|c| c.id != "hires"));
        assert_eq!(root_detail.release_sections[1].key, "hires-videos");
        assert_eq!(root_detail.release_sections[1].items[0].badge.as_deref(), Some("Hi-Res"));

        let live_detail = build_hires_detail(
            resolve_hires_category("live"),
            "live",
            sample_items,
            &covers,
            false,
        )
        .into_platform_detail();
        assert_eq!(live_detail.id, "live");
        assert_eq!(live_detail.title, "Hi-Res 演唱会与现场");
        assert!(live_detail.extra_tags.iter().any(|t| t == "音乐现场"));
        assert!(live_detail.extra_tags.iter().any(|t| t == "免登录可播"));
        assert!(live_detail.release_sections[0].items.iter().any(|c| c.id == "hires"));
        assert!(live_detail.release_sections[0].items.iter().all(|c| c.id != "live"));

        // Offline invalid-input & unknown-kind rejection without network access
        assert!(fetch_detail("bili-hires", "bad\0id", None).await.is_err());
        assert!(fetch_detail("bili-hires", &"x".repeat(65), None).await.is_err());
        assert!(fetch_detail("bili-unsupported", "1", None).await.is_err());
    }

    #[test]
    fn dash_hires_flac_vip_vs_non_vip_fallback_and_idless_flac_object() {
        // 1. Non-VIP / Guest response: server advertises `dash.flac.display = true` with `audio: null`
        let guest_playurl = json!({
            "code": 0,
            "data": {
                "dash": {
                    "audio": [
                        {
                            "id": 30216,
                            "baseUrl": "https://upos-sz-mirrorali.bilivideo.com/a64.m4s?deadline=1893456000",
                            "bandwidth": 65_000,
                            "codecs": "mp4a.40.2",
                            "mimeType": "audio/mp4"
                        },
                        {
                            "id": 30280,
                            "baseUrl": "https://upos-sz-mirrorali.bilivideo.com/a192.m4s?deadline=1893456000",
                            "bandwidth": 195_000,
                            "codecs": "mp4a.40.2",
                            "mimeType": "audio/mp4"
                        }
                    ],
                    "flac": {
                        "display": true,
                        "audio": null
                    }
                }
            }
        });
        let guest_avail = inspect_playurl_flac_availability(&guest_playurl);
        assert!(guest_avail.advertised);
        assert!(!guest_avail.playable);
        assert_eq!(guest_avail.flac_bandwidth_kbps, None);

        let guest_cands = extract_dash_audio_candidates(&guest_playurl);
        assert_eq!(guest_cands.len(), 2);
        let guest_pick = select_best_dash_audio_with_dolby(
            &guest_cands,
            BilibiliQuality::HiResFlac,
            false,
        )
        .expect("graceful AAC fallback for non-VIP");
        assert_eq!(guest_pick.id, 30280);
        let guest_stream = dash_candidate_to_stream(guest_pick, None);
        assert_eq!(guest_stream.codec, "AAC");
        assert_eq!(guest_stream.quality_label, "B站音频 192k");

        // 2. VIP response: `dash.flac.audio` omits `id` (defaults to 30251) AND duplicates an entry in `dash.audio[]`
        let vip_playurl = json!({
            "code": 0,
            "data": {
                "dash": {
                    "audio": [
                        {
                            "id": 30280,
                            "baseUrl": "https://upos-sz-mirrorali.bilivideo.com/a192.m4s?deadline=1893456000",
                            "bandwidth": 195_000,
                            "codecs": "mp4a.40.2",
                            "mimeType": "audio/mp4"
                        },
                        {
                            "id": 30251,
                            "baseUrl": "https://upos-sz-mirrorali.bilivideo.com/flac.m4s?deadline=1893456000",
                            "backupUrl": ["https://upos-sz-mirrorhw.bilivideo.com/flac.m4s?deadline=1893456000"],
                            "bandwidth": 1_520_000,
                            "codecs": "fLaC",
                            "mimeType": "audio/mp4"
                        }
                    ],
                    "flac": {
                        "display": true,
                        "audio": {
                            "baseUrl": "https://upos-sz-mirrorali.bilivideo.com/flac.m4s?deadline=1893456000",
                            "backupUrl": ["https://upos-sz-mirrorcos.bilivideo.com/flac.m4s?deadline=1893456000"],
                            "bandwidth": 1_520_000,
                            "codecs": "fLaC",
                            "mimeType": "audio/mp4"
                        }
                    }
                }
            }
        });
        let vip_avail = inspect_playurl_flac_availability(&vip_playurl);
        assert!(vip_avail.advertised);
        assert!(vip_avail.playable);
        assert_eq!(vip_avail.flac_bandwidth_kbps, Some(1520));

        let vip_cands = extract_dash_audio_candidates(&vip_playurl);
        assert_eq!(vip_cands.len(), 2, "duplicate 30251 baseUrl must be deduplicated");
        let vip_pick = select_best_dash_audio(&vip_cands, BilibiliQuality::HiResFlac).unwrap();
        assert_eq!(vip_pick.id, 30251);
        assert_eq!(vip_pick.backup_urls.len(), 2, "backup URLs merged across duplicate 30251 entries");
        let vip_stream = dash_candidate_to_stream(vip_pick, None);
        assert_eq!(vip_stream.codec, "FLAC");
        assert_eq!(vip_stream.file_ext, "m4a");
        assert_eq!(vip_stream.quality_label, "B站无损 FLAC");

        // 3. Non-30251 FLAC codec stream is still preferred under HiResFlac
        let custom_flac = vec![
            DashAudioCandidate {
                id: 30280,
                base_url: "https://upos-sz-mirrorali.bilivideo.com/a192.m4s".to_string(),
                backup_urls: Vec::new(),
                bandwidth: 192_000,
                codecs: "mp4a.40.2".to_string(),
                mime_type: "audio/mp4".to_string(),
            },
            DashAudioCandidate {
                id: 30299,
                base_url: "https://upos-sz-mirrorali.bilivideo.com/hires.flac".to_string(),
                backup_urls: Vec::new(),
                bandwidth: 2_100_000,
                codecs: "fLaC".to_string(),
                mime_type: "audio/flac".to_string(),
            },
        ];
        assert!(is_flac_dash_candidate(&custom_flac[1]));
        let pick_custom = select_best_dash_audio(&custom_flac, BilibiliQuality::HiResFlac).unwrap();
        assert_eq!(pick_custom.id, 30299);
        let custom_stream = dash_candidate_to_stream(pick_custom, None);
        assert_eq!(custom_stream.codec, "FLAC");
        assert_eq!(custom_stream.file_ext, "flac");
        assert_eq!(custom_stream.quality_label, "B站无损 FLAC");
    }

    #[test]
    fn bili_search_query_normalizes_cjk_fullwidth_mixed_latin_and_spaced_bv_inputs() {
        assert_eq!(normalize_bili_search_query("周 杰 伦"), "周杰伦");
        assert_eq!(normalize_bili_search_query("七\u{3000}里\u{3000}香"), "七里香");
        assert_eq!(normalize_bili_search_query("  \t周杰伦\u{3000} 晴天  "), "周杰伦晴天");
        assert_eq!(normalize_bili_search_query("周 杰 伦 Live"), "周杰伦Live");
        assert_eq!(normalize_bili_search_query("JLRS - jayfm"), "JLRS-jayfm");
        assert_eq!(normalize_bili_search_query("A S M R"), "ASMR");
        assert_eq!(normalize_bili_search_query("  Taylor   Swift  "), "Taylor Swift");
        assert_eq!(normalize_bili_search_query("   \u{3000}\t  "), "");

        // Direct BV / AV / URL inputs with stray internal/surrounding spaces still parse cleanly
        assert_eq!(
            parse_bili_input("  BV1xx 411c 7mD  "),
            Some(BiliInputTarget::VideoBv {
                bvid: "BV1xx411c7mD".to_string(),
                page: None,
            })
        );
        assert_eq!(
            parse_bili_input(" av 170001 "),
            Some(BiliInputTarget::VideoAv {
                aid: 170001,
                page: None,
            })
        );
        assert_eq!(
            parse_bili_input(" https://www.bilibili.com/video/BV1GJ411x7h7 ?p=2 "),
            Some(BiliInputTarget::VideoBv {
                bvid: "BV1GJ411x7h7".to_string(),
                page: Some(2),
            })
        );
        // Normal English sentences must NOT falsely parse as AV/BV
        assert_eq!(parse_bili_input("have a nice sleep 2026"), None);
    }

    #[test]
    fn bili_search_pagination_parser_extracts_num_pages_total_and_caps_deep_pages() {
        let payload = json!({
            "code": 0,
            "data": {
                "page": 2,
                "pagesize": 36,
                "numPages": 28,
                "numResults": 1000,
                "result": [
                    {
                        "bvid": "BV1PageTest01",
                        "title": "<em>周杰伦</em> 晴天",
                        "author": "JLRS-jayfm",
                        "duration": "4:29",
                        "play": 120000,
                        "pic": "//i0.hdslb.com/bfs/archive/p1.jpg"
                    },
                    {
                        "bvid": "BV1PageTest02",
                        "title": "七里香 百万录音棚",
                        "author": "JLRS-jayfm",
                        "duration": "5:01",
                        "play": 88000,
                        "pic": "http://i1.hdslb.com/bfs/archive/p2.jpg"
                    }
                ]
            }
        });
        let parsed = parse_search_video_page_response(&payload, 2, 36).unwrap();
        assert_eq!(parsed.page, 2);
        assert_eq!(parsed.page_size, 36);
        assert_eq!(parsed.num_pages, 28);
        assert_eq!(parsed.total_results, 1000);
        assert_eq!(parsed.items.len(), 2);
        assert_eq!(
            parsed.items[0].artwork_url.as_deref(),
            Some("https://i0.hdslb.com/bfs/archive/p1.jpg")
        );

        // Deep pagination > 50 pages clamps at 50; non-zero API code returns error
        let huge = json!({"code": 0, "data": {"page": 1, "pagesize": 36, "numPages": 999, "numResults": 50000, "result": []}});
        assert_eq!(parse_search_video_page_response(&huge, 1, 36).unwrap().num_pages, 50);
        assert!(parse_search_video_page_response(&json!({"code": -412, "message": "风控"}), 1, 36).is_err());
    }

    #[test]
    fn bili_radio_channel_covers_never_receive_mismatched_unrelated_covers_and_normalize_urls() {
        assert_eq!(
            normalize_bili_cover_url(Some("//i0.hdslb.com/bfs/archive/a.jpg")),
            Some("https://i0.hdslb.com/bfs/archive/a.jpg".to_string())
        );
        assert_eq!(
            normalize_bili_cover_url(Some("HTTP://i1.hdslb.com/bfs/archive/b.jpg")),
            Some("https://i1.hdslb.com/bfs/archive/b.jpg".to_string())
        );
        assert_eq!(normalize_bili_cover_url(Some("https://")), None);
        assert_eq!(normalize_bili_cover_url(Some("")), None);
        assert_eq!(normalize_bili_cover_url(Some("relative/no-host.jpg")), None);

        let mut covers = HashMap::new();
        covers.insert(
            "ASMR 助眠".to_string(),
            "//i0.hdslb.com/bfs/archive/asmr_own.jpg".to_string(),
        );
        covers.insert(
            "雨声白噪音".to_string(),
            "http://i1.hdslb.com/bfs/archive/rain_own.jpg".to_string(),
        );
        // Intentionally omit "壁炉与自然声" to prove it stays `None` instead of stealing another station's cover!
        let cards = build_channel_cards_with_covers(false, &covers);
        let asmr = cards.iter().find(|c| c.id == "ASMR 助眠").expect("asmr station");
        let rain = cards.iter().find(|c| c.id == "雨声白噪音").expect("rain station");
        let fire = cards.iter().find(|c| c.id == "壁炉与自然声").expect("fire station");
        assert_eq!(
            asmr.artwork_url.as_deref(),
            Some("https://i0.hdslb.com/bfs/archive/asmr_own.jpg")
        );
        assert_eq!(
            rain.artwork_url.as_deref(),
            Some("https://i1.hdslb.com/bfs/archive/rain_own.jpg")
        );
        assert_ne!(asmr.artwork_url, rain.artwork_url);
        assert_eq!(
            fire.artwork_url, None,
            "missing station cover must stay None rather than borrowing an unrelated video cover"
        );
    }

    #[test]
    fn bili_million_studio_category_resolution_up_search_merge_dedupe_and_ranking() {
        assert!(list_hires_categories()
            .iter()
            .any(|c| c.id == BILI_MILLION_STUDIO_ID && c.title == "百万录音棚"));
        assert!(list_bili_radio_stations()
            .iter()
            .any(|s| s.id == BILI_MILLION_STUDIO_ID && s.title == "百万录音棚"));
        assert_eq!(
            resolve_hires_category("million-studio").unwrap().id,
            BILI_MILLION_STUDIO_ID
        );
        assert_eq!(
            resolve_hires_category("百万录音棚").unwrap().id,
            BILI_MILLION_STUDIO_ID
        );
        assert_eq!(
            resolve_hires_category("JLRS-jayfm").unwrap().id,
            BILI_MILLION_STUDIO_ID
        );

        let up_items = vec![
            ParsedVideoItem {
                bvid: "BV1Studio001".to_string(),
                cid: Some(111),
                title: "【百万录音棚】晴天 母带级试听 Hi-Res".to_string(),
                author: "JLRS-jayfm".to_string(),
                description: "百万级录音棚实录".to_string(),
                artwork_url: Some("https://i0.hdslb.com/jlrs1.jpg".to_string()),
                duration_sec: 268.0,
                play_count: 350_000,
                reason: None,
                tags: vec!["百万录音棚".to_string(), "Hi-Res".to_string()],
                typename: "音乐现场".to_string(),
                audio_traits: vec!["hi-res-lossless".to_string()],
            },
            ParsedVideoItem {
                bvid: "BV1Studio002".to_string(),
                cid: None,
                title: "录音室日常 Vlog".to_string(),
                author: "JLRS-jayfm".to_string(),
                description: String::new(),
                artwork_url: None,
                duration_sec: 120.0,
                play_count: 50_000,
                reason: None,
                tags: Vec::new(),
                typename: "音乐综合".to_string(),
                audio_traits: Vec::new(),
            },
        ];
        let search_items = vec![
            // Duplicate bvid with higher play count & extra trait -> must dedupe & merge!
            ParsedVideoItem {
                bvid: "bv1Studio001".to_string(),
                cid: None,
                title: "【百万录音棚】晴天".to_string(),
                author: "JLRS-jayfm".to_string(),
                description: String::new(),
                artwork_url: None,
                duration_sec: 268.0,
                play_count: 420_000,
                reason: None,
                tags: vec!["FLAC".to_string()],
                typename: "音乐现场".to_string(),
                audio_traits: vec!["lossless".to_string()],
            },
            ParsedVideoItem {
                bvid: "BV1Studio003".to_string(),
                cid: None,
                title: "百万录音棚 发烧人声试音".to_string(),
                author: "其他音频UP".to_string(),
                description: "无损录音".to_string(),
                artwork_url: Some("https://i0.hdslb.com/other.jpg".to_string()),
                duration_sec: 210.0,
                play_count: 900_000,
                reason: None,
                tags: vec!["百万录音棚".to_string()],
                typename: "音乐现场".to_string(),
                audio_traits: vec!["lossless".to_string()],
            },
        ];

        let merged = merge_and_rank_million_studio_items(&up_items, &search_items, 20);
        assert_eq!(merged.len(), 3, "duplicate bvid must be merged cleanly");
        assert_eq!(
            merged[0].bvid, "BV1Studio001",
            "JLRS-jayfm + 百万录音棚 + Hi-Res must rank #1"
        );
        assert_eq!(merged[0].play_count, 420_000);
        assert_eq!(merged[0].cid, Some(111));
        assert!(merged[0].audio_traits.iter().any(|t| t == "lossless"));

        let sec = build_million_studio_home_section(&merged).expect("million studio home shelf");
        assert_eq!(sec.id, "bili_million_studio");
        assert_eq!(sec.items[0].badge.as_deref(), Some("Hi-Res"));
        assert!(sec
            .items
            .iter()
            .any(|c| c.badge.as_deref() == Some("JLRS 录音棚")));
    }

    #[test]
    fn bili_dash_video_selector_prioritizes_avc_h264_1080p_over_av1_and_hevc() {
        let playurl = json!({
            "code": 0,
            "data": {
                "dash": {
                    "video": [
                        {
                            "id": 120,
                            "baseUrl": "https://upos-sz-mirrorali.bilivideo.com/4k_av1.m4s",
                            "bandwidth": 12_000_000,
                            "width": 3840,
                            "height": 2160,
                            "codecs": "av01.0.12M.08",
                            "codecid": 13,
                            "mimeType": "video/mp4"
                        },
                        {
                            "id": 80,
                            "baseUrl": "https://upos-sz-mirrorali.bilivideo.com/1080_hevc.m4s",
                            "bandwidth": 4_200_000,
                            "width": 1920,
                            "height": 1080,
                            "codecs": "hev1.1.6.L120.90",
                            "codecid": 12,
                            "mimeType": "video/mp4"
                        },
                        {
                            "id": 80,
                            "baseUrl": "https://upos-sz-mirrorali.bilivideo.com/1080_avc.m4s",
                            "backupUrl": ["https://upos-sz-mirrorcos.bilivideo.com/1080_avc.m4s"],
                            "bandwidth": 3_600_000,
                            "width": 1920,
                            "height": 1080,
                            "codecs": "avc1.640032",
                            "codecid": 7,
                            "mimeType": "video/mp4"
                        },
                        {
                            "id": 64,
                            "baseUrl": "https://upos-sz-mirrorali.bilivideo.com/720_avc.m4s",
                            "bandwidth": 1_800_000,
                            "width": 1280,
                            "height": 720,
                            "codecs": "avc1.640028",
                            "codecid": 7,
                            "mimeType": "video/mp4"
                        }
                    ]
                }
            }
        });
        let cands = extract_dash_video_candidates(&playurl);
        assert_eq!(cands.len(), 4);

        let best_1080 = select_best_dash_video(&cands, 1080).expect("1080p avc");
        assert!(is_avc_h264_candidate(best_1080));
        assert_eq!(best_1080.height, 1080);
        assert_eq!(best_1080.codecs, "avc1.640032");
        assert_eq!(best_1080.backup_urls.len(), 1);

        let best_720 = select_best_dash_video(&cands, 720).expect("720p avc");
        assert!(is_avc_h264_candidate(best_720));
        assert_eq!(best_720.height, 720);

        // Fallback to HEVC/AV1 only when zero AVC candidates exist
        let non_avc_only = &cands[0..2];
        let fb = select_best_dash_video(non_avc_only, 1080).expect("non-avc fallback");
        assert_eq!(fb.height, 1080);
        assert_eq!(fb.codec_id, 12);
    }

    #[test]
    fn bili_overhaul_home_discover_and_min_two_episode_collections() {
        assert!(!is_valid_bili_collection_count(0));
        assert!(!is_valid_bili_collection_count(1));
        assert!(is_valid_bili_collection_count(2));
        assert!(is_valid_bili_collection_count(12));

        // 1. parse_user_favorites_lists: created/subscribed fav folders kept, single-video seasons dropped
        let created = vec![
            serde_json::json!({"id": 101, "title": "默认收藏夹", "media_count": 1, "state": 0}),
            serde_json::json!({"id": 102, "title": "空收藏夹", "media_count": 0, "state": 0}),
        ];
        let collected = vec![
            serde_json::json!({"id": 201, "type": 11, "title": "他人精选收藏夹", "media_count": 1, "state": 0, "upper": {"name": "UP A", "mid": 10}}),
            serde_json::json!({"id": 301, "type": 21, "title": "单集伪合集", "media_count": 1, "state": 0, "upper": {"name": "UP B", "mid": 20}}),
            serde_json::json!({"id": 302, "type": 21, "title": "空合集", "media_count": 0, "state": 0, "upper": {"name": "UP B", "mid": 20}}),
            serde_json::json!({"id": 303, "type": 21, "title": "百万录音棚合集", "media_count": 2, "state": 0, "upper": {"name": "JLRS-jayfm", "mid": 30}}),
        ];
        let parsed = parse_user_favorites_lists(&created, &collected);
        let ids: Vec<(&str, &str)> = parsed
            .iter()
            .map(|c| (c.kind.as_str(), c.title.as_str()))
            .collect();
        assert_eq!(
            ids,
            vec![
                ("bili-fav", "默认收藏夹"),
                ("bili-fav", "空收藏夹"),
                ("bili-fav", "他人精选收藏夹"),
                ("bili-season", "百万录音棚合集"),
            ],
            "Only seasons with >= 2 episodes may be emitted as collections"
        );

        // 2. count_ugc_season_episodes
        let single_season = serde_json::json!({
            "id": 1,
            "ep_count": 1,
            "sections": [{"episodes": [{"bvid": "BV1single"}]}]
        });
        assert!(!is_valid_bili_collection_count(count_ugc_season_episodes(&single_season)));
        let two_ep_no_declared = serde_json::json!({
            "id": 2,
            "sections": [{"episodes": [{"bvid": "BV1a"}, {"bvid": "BV1b"}, {"bvid": "BV1a"}]}]
        });
        assert_eq!(count_ugc_season_episodes(&two_ep_no_declared), 2);
        assert!(is_valid_bili_collection_count(count_ugc_season_episodes(&two_ep_no_declared)));

        // 3. Discover sections: exact 5 genres in exact top-to-bottom order (populated AND fallback)
        let mk_vid = |bv: &str, title: &str, author: &str| ParsedVideoItem {
            bvid: bv.to_string(),
            cid: Some(100),
            title: title.to_string(),
            author: author.to_string(),
            description: String::new(),
            artwork_url: None,
            duration_sec: 240.0,
            play_count: 10_000,
            reason: None,
            tags: Vec::new(),
            typename: "音乐现场".to_string(),
            audio_traits: Vec::new(),
        };
        let empty_covers = HashMap::new();
        let fallback_disc = build_bili_discover_sections([&[], &[], &[], &[], &[]], &empty_covers);
        let expected_titles = [
            "HiRes录音室",
            "专注音频与白噪音",
            "ASMR助眠",
            "博客杂谈",
            "听书",
        ];
        let fb_titles: Vec<&str> = fallback_disc.iter().map(|s| s.title.as_str()).collect();
        assert_eq!(fb_titles, expected_titles);
        assert!(fallback_disc.iter().all(|s| !s.items.is_empty()));

        let s0 = vec![mk_vid("BV1st1", "录音棚母带", "JLRS-jayfm")];
        let s1 = vec![mk_vid("BV1fo1", "雨声白噪音", "Focus")];
        let s2 = vec![mk_vid("BV1as1", "轻语助眠", "ASMR")];
        let s3 = vec![mk_vid("BV1po1", "深夜播客", "Talk")];
        let s4 = vec![mk_vid("BV1ab1", "有声书", "Reader")];
        let pop_disc = build_bili_discover_sections([&s0, &s1, &s2, &s3, &s4], &empty_covers);
        let pop_titles: Vec<&str> = pop_disc.iter().map(|s| s.title.as_str()).collect();
        assert_eq!(pop_titles, expected_titles);
        assert_eq!(pop_disc[0].items[0].badge.as_deref(), Some("JLRS 录音棚"));

        // 4. Reorganized Home sections: no quick actions, single Hero, separate favs & seasons, dedup
        let rcmd = vec![mk_vid("BV1dup", "重复推荐", "U1"), mk_vid("BV1r2", "推荐二", "U2")];
        let hires = vec![mk_vid("BV1dup", "重复推荐", "U1"), mk_vid("BV1h1", "无损一", "U3")];
        let rank = vec![mk_vid("BV1rk1", "榜一", "U4")];
        let dyn_items = vec![mk_vid("BV1dup", "重复推荐", "U1"), mk_vid("BV1d1", "新作一", "U5")];
        let (home_secs, _) = build_bili_home_sections(
            true,
            &rcmd,
            &hires,
            &s0,
            &rank,
            &dyn_items,
            &[],
            &parsed,
            &PlayHistoryBundle::default(),
            &dyn_items,
        );
        assert!(home_secs.iter().all(|s| s.id != "bili_quick_actions"));
        let hero_cnt = home_secs
            .iter()
            .filter(|s| matches!(s.layout, HomeSectionLayout::NewFeatureHero))
            .count();
        assert_eq!(hero_cnt, 1, "Reorganized Home must keep a single hero anchor");
        let hires_sec = home_secs.iter().find(|s| s.id == "bili_hires_zone").expect("hires");
        assert!(hires_sec.items.iter().all(|i| i.id != "BV1dup"), "cross-shelf dedup");
        let fav_sec = home_secs.iter().find(|s| s.id == "bili_favorites").expect("favs");
        assert!(fav_sec.items.iter().all(|i| i.kind == "bili-fav"));
        let sea_sec = home_secs.iter().find(|s| s.id == "bili_seasons").expect("seasons");
        assert_eq!(sea_sec.items.len(), 1);
        assert_eq!(sea_sec.items[0].kind, "bili-season");
    }
}
