//! Clean-room pure-Rust Spotify catalog, library, search, detail, radio, lyrics, and
//! mutation client built exclusively on Spotify Web Player's Pathfinder GraphQL gateway
//! (`api-partner.spotify.com/pathfinder/v2/query`) and `spclient.wg.spotify.com`.
//!
//! Zero `api.spotify.com/v1` endpoints are used (Spotify blocks Web Player tokens on the
//! public Web API with HTTP 429).

#[path = "spotify_auth.rs"]
pub mod auth;

use crate::am_agent::AgentTrackInput;
use crate::am_api::EditorialShelf;
use crate::backends::{
    match_track_score, HomePageData, HomeSection, HomeSectionLayout, LibraryTabKind, PlatformCard,
    PlatformDetail, PlatformReleaseSection, PlayHistoryBundle, ShelfMoreTarget,
};
use crate::lyrics::ParsedLyrics;
use once_cell::sync::Lazy;
use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use regex::Regex;
use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const PATHFINDER_URL: &str = "https://api-partner.spotify.com/pathfinder/v2/query";
pub const SPCLIENT_BASE: &str = "https://spclient.wg.spotify.com";
const ACCOUNT_SETTINGS_URL: &str = "https://www.spotify.com/api/account-settings/v1/profile";

const LIKED_SONGS_URI: &str = "spotify:collection:tracks";
const MADE_FOR_YOU_PAGE_URI: &str = "spotify:page:0JQ5DAt0tbjZptfcdMSKl3";
const CHARTS_PAGE_URI: &str = "spotify:page:0JQ5DAudkNjCgYMM0TZXDw";
const CHARTS_FEATURED_SECTION_URI: &str = "spotify:section:0JQ5DAzQHECxDlYNI6xD1g";
const CHARTS_DAILY_SECTION_URI: &str = "spotify:section:0JQ5DAzQHECxDlYNI6xD1i";

const DETAIL_MAX_TRACKS: usize = 300;
const SAVED_MAX_TRACKS: usize = 200;
const MAX_ALBUM_PAGES: usize = 40;
const HASH_REFRESH_COOLDOWN_SECS: u64 = 600;
const HASH_REFRESH_FAILURE_BACKOFF_SECS: u64 = 15;
const MAX_WEBPACK_CHUNK_FETCHES: usize = 48;

fn next_paginated_cursor(
    tracks_len: usize,
    pages_fetched: usize,
    max_pages: usize,
    next_url: Option<String>,
    seen_urls: &mut HashSet<String>,
) -> Option<String> {
    if tracks_len >= DETAIL_MAX_TRACKS || pages_fetched >= max_pages {
        return None;
    }
    let next = next_url.filter(|u| u.starts_with("https://"))?;
    if !seen_urls.insert(next.clone()) {
        return None;
    }
    Some(next)
}

const RFC3986_SET: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'~');

static SP_HTTP: Lazy<crate::http_client::ProxyAwareClient> =
    Lazy::new(crate::http_client::ProxyAwareClient::spotify_api);

static SPOTIFY_URL_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(
        r"(?i)https?://(?:open|play)\.spotify\.com/(?:intl-[a-z]{2}(?:-[a-z]{2})?/)?(?:embed/)?(?:user/[^/\s?#]+/)?(track|album|playlist|artist|show|episode)/([0-9A-Za-z]{8,64})",
    )
    .expect("valid spotify url regex")
});

static SPOTIFY_URI_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(
        r"(?i)\bspotify:(?:user:[^:\s]+:)?(track|album|playlist|artist|show|episode):([0-9A-Za-z]{8,64})\b",
    )
    .expect("valid spotify uri regex")
});

static HTML_TAG_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"<[^>]+>").expect("valid html tag regex"));

static HEX64_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"^[0-9a-f]{64}$").expect("valid hex64 regex"));

// ============================================================================
// Public Types (Backwards-Compatible + Unified DTO Extensions)
// ============================================================================

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SpotifyAccountInfo {
    pub logged_in: bool,
    pub user_id: String,
    pub display_name: String,
    pub product: String,
    pub is_premium: bool,
    pub country: String,
    pub message: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SpotifyProfileExtra {
    pub user_id: String,
    pub display_name: String,
    pub avatar_url: Option<String>,
    pub email: Option<String>,
    pub is_premium: bool,
    pub country: String,
}

#[derive(Clone, Debug)]
pub struct SpotifyCard {
    pub id: String,
    pub kind: String, // "sp-playlist", "sp-album", "sp-artist", "sp-liked", "sp-category", "sp-section"
    pub title: String,
    pub subtitle: String,
    pub description: String,
    pub artwork_url: Option<String>,
    pub badge: Option<String>,
    pub track_input: Option<AgentTrackInput>,
}

#[derive(Clone, Debug)]
pub struct SpotifyDetail {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub subtitle: String,
    pub description: String,
    pub artwork_url: Option<String>,
    pub tracks: Vec<AgentTrackInput>,
    pub related_albums: Vec<SpotifyCard>,
    pub release_sections: Vec<PlatformReleaseSection>,
    pub related_artists: Vec<SpotifyCard>,
    pub creator_name: Option<String>,
    pub creator_id: Option<String>,
    pub extra_tags: Vec<String>,
    pub total_track_count: Option<usize>,
    pub is_subscribed: Option<bool>,
}

#[derive(Clone, Debug)]
pub struct SpotifyHomeBundle {
    pub shelves: Vec<EditorialShelf>,
    pub browse_shelves: Vec<EditorialShelf>,
    pub playlists: Vec<SpotifyCard>,
    pub albums: Vec<SpotifyCard>,
    pub songs: Vec<AgentTrackInput>,
    pub home_page: HomePageData,
}

#[derive(Clone, Debug, Default)]
pub struct SpotifySearchResult {
    pub songs: Vec<AgentTrackInput>,
    pub albums: Vec<SpotifyCard>,
    pub artists: Vec<SpotifyCard>,
    pub playlists: Vec<SpotifyCard>,
    pub direct_detail: Option<SpotifyDetail>,
}

#[derive(Clone, Debug, Default)]
pub struct SpotifyLibrarySnapshot {
    pub made_playlists: Vec<SpotifyCard>,
    pub saved_playlists: Vec<SpotifyCard>,
    pub albums: Vec<SpotifyCard>,
    pub artists: Vec<SpotifyCard>,
    pub liked_count: Option<usize>,
}

// Cached account profile for endpoints requiring username (e.g. recently-played, rootlist).
static CACHED_PROFILE: Lazy<RwLock<Option<SpotifyProfileExtra>>> = Lazy::new(|| RwLock::new(None));

pub fn cached_account_profile() -> Option<SpotifyProfileExtra> {
    CACHED_PROFILE.read().ok().and_then(|g| g.clone())
}

pub fn cached_account_user_id() -> Option<String> {
    CACHED_PROFILE
        .read()
        .ok()
        .and_then(|g| g.as_ref().map(|p| p.user_id.clone()))
        .filter(|s| !s.is_empty())
}

// ============================================================================
// Persisted Query Hash Registry with 412 Auto-Scrape & On-Disk Cache
// ============================================================================

struct OpsRegistry {
    hashes: HashMap<String, String>,
    loaded_disk: bool,
    next_refresh_allowed_at: Option<Instant>,
}

impl OpsRegistry {
    fn can_refresh_at(&self, now: Instant) -> bool {
        self.next_refresh_allowed_at
            .map_or(true, |until| now >= until)
    }

    fn record_refresh_outcome(&mut self, now: Instant, completed_scrape: bool) {
        let delay_secs = if completed_scrape {
            HASH_REFRESH_COOLDOWN_SECS
        } else {
            HASH_REFRESH_FAILURE_BACKOFF_SECS
        };
        self.next_refresh_allowed_at = Some(now + Duration::from_secs(delay_secs));
    }
}

fn baseline_pathfinder_hashes() -> HashMap<String, String> {
    let entries: &[(&str, &str)] = &[
        (
            "profileAttributes",
            "08ffb4730af3746e04a8301396f20875dbbce10c75243803091a9274eacc8ac0",
        ),
        (
            "home",
            "5fb7da7a03ee2776c0670856609cb85a189a3cecc36cc160b91cde79063b9cf1",
        ),
        // Scraped dynamically from Spotify web-player chunks on first use (never alias `home`).
        ("homeSection", ""),
        (
            "browseAll",
            "dbd8b55e09a58afc52eab438bc228ba28fd72ac2f2148c6c26354980e4579001",
        ),
        (
            "browsePage",
            "f5c4e6d668f5716464a231c1cc8b22c1cbf6ad68b09929fd7de813a30581298b",
        ),
        (
            "libraryV3",
            "390c78e5b951029bad359785e69b07b536a509c581cbcd0aded5e5067f187455",
        ),
        (
            "fetchLibraryTracks",
            "087278b20b743578a6262c2b0b4bcd20d879c503cc359a2285baf083ef944240",
        ),
        (
            "fetchPlaylist",
            "21ea11a6ac75a5f3e01fd365d29c18e0a4a8b7dc09f89bbb5d73910190c6acaf",
        ),
        (
            "getAlbum",
            "0b6ce3511e1b02e4a40fa95440f992acbe85080eb308af9194322d708fc1914f",
        ),
        (
            "getTrack",
            "fe16b8083eec2305854db612ca75589bcb71e009dc7a4d014f29bd534a4c01f5",
        ),
        (
            "queryArtistOverview",
            "1ac33ddab5d39a3a9c27802774e6d78b9405cc188c6f75aed007df2a32737c72",
        ),
        (
            "queryArtistDiscographyAlbums",
            "5e07d323febb57b4a56a42abbf781490e58764aa45feb6e3dc0591564fc56599",
        ),
        // Scraped dynamically from Spotify web-player chunks on first use (never alias Albums).
        ("queryArtistDiscographySingles", ""),
        ("queryArtistDiscographyCompilations", ""),
        (
            "searchTracks",
            "b02683192a98dde7966b5e6655a79eeb62713eab703eda9902c932818dd52751",
        ),
        (
            "searchAlbums",
            "202cb3305e31e5a0767ba7925f28bd728cf8f8b0217e6da43909056071cd70e9",
        ),
        (
            "searchArtists",
            "7bf95d754fdbe32c8b161fbbe54d1ae50974900df4dce4c8f1afcbcad153224d",
        ),
        (
            "searchPlaylists",
            "d520014e748f9ea44f7707d8df1819867ac1205e8b7f3e28f22fe5fc858921b1",
        ),
        (
            "decorateContextTracks",
            "383de00240775c39a6afe0b1055dc562b2a3930894201f9762f3fc32a74971c7",
        ),
        (
            "internalLinkRecommenderTrack",
            "642923b2e705fceb9984697c1620fecd42615fd8b116b8a9faf2786b389d3e4a",
        ),
        (
            "queryTrackCreditsGroupedModal",
            "f135fb9be58a72d041ab5d214d817021a272405d883860468e2627afb01a3ca9",
        ),
        (
            "fetchEntitiesForRecentlyPlayed",
            "cf5d2e94ffd82788470788ae1f6090cc3e9e774fb8fd383580634c6e6f50f7be",
        ),
        (
            "addToLibrary",
            "896ebcb47815681340860d121cb5d494e157e2a78d3950385cd54e0393c67148",
        ),
        // Scraped dynamically from Spotify web-player chunks on first use (never alias `addToLibrary`).
        ("removeFromLibrary", ""),
        (
            "addToPlaylist",
            "b907ad6b088d5bf7680fa81198996d58398c2d55dfcdf59fcc959e0be98a418a",
        ),
        // Scraped dynamically from Spotify web-player chunks on first use (never alias `addToPlaylist`).
        ("removeFromPlaylist", ""),
    ];
    entries
        .iter()
        .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
        .collect()
}

static OPS_REGISTRY: Lazy<RwLock<OpsRegistry>> = Lazy::new(|| {
    RwLock::new(OpsRegistry {
        hashes: baseline_pathfinder_hashes(),
        loaded_disk: false,
        next_refresh_allowed_at: None,
    })
});

static OPS_REFRESH_LOCK: Lazy<tokio::sync::Mutex<()>> = Lazy::new(|| tokio::sync::Mutex::new(()));

fn ops_cache_path() -> PathBuf {
    auth::spotify_data_dir().join("spotify_ops.json")
}

fn ensure_ops_loaded() {
    if OPS_REGISTRY.read().ok().is_some_and(|g| g.loaded_disk) {
        return;
    }
    let disk_map: Option<HashMap<String, String>> = std::fs::read_to_string(ops_cache_path())
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok());
    if let Ok(mut g) = OPS_REGISTRY.write() {
        if !g.loaded_disk {
            if let Some(map) = disk_map {
                // Reject cross-operation duplicate hashes (e.g. from pre-fix disk caches).
                let mut hash_counts: HashMap<&str, usize> = HashMap::new();
                for (op, h) in &map {
                    if g.hashes.contains_key(op) && HEX64_RE.is_match(h) {
                        *hash_counts.entry(h.as_str()).or_insert(0) += 1;
                    }
                }
                for (op, h) in &map {
                    if !g.hashes.contains_key(op) || !HEX64_RE.is_match(h) {
                        continue;
                    }
                    if hash_counts.get(h.as_str()).copied().unwrap_or(0) > 1 {
                        continue;
                    }
                    let collides_other = g
                        .hashes
                        .iter()
                        .any(|(other_op, other_h)| other_op != op && other_h == h);
                    if !collides_other {
                        g.hashes.insert(op.clone(), h.clone());
                    }
                }
            }
            g.loaded_disk = true;
        }
    }
}

fn is_known_pathfinder_op(op_name: &str) -> bool {
    ensure_ops_loaded();
    OPS_REGISTRY
        .read()
        .ok()
        .is_some_and(|g| g.hashes.contains_key(op_name))
}

pub fn get_persisted_query_hash(op_name: &str) -> Option<String> {
    ensure_ops_loaded();
    OPS_REGISTRY
        .read()
        .ok()
        .and_then(|g| {
            g.hashes
                .get(op_name)
                .filter(|h| HEX64_RE.is_match(h))
                .cloned()
        })
}

/// Extracts persisted GraphQL operation hashes (`"opName","query|mutation","<64-hex>"`)
/// from a JavaScript bundle text.
pub fn extract_ops_from_js(js: &str, out: &mut HashMap<String, String>) {
    static OP_DECL_RE: Lazy<Regex> = Lazy::new(|| {
        Regex::new(r#""([A-Za-z0-9_]+)","(?:query|mutation)","([0-9a-f]{64})""#)
            .expect("valid op decl regex")
    });
    for cap in OP_DECL_RE.captures_iter(js) {
        if let (Some(op), Some(hash)) = (cap.get(1), cap.get(2)) {
            out.insert(op.as_str().to_string(), hash.as_str().to_string());
        }
    }
}

/// Extracts Webpack chunk asset URLs relative to the main `web-player.*.js` URL.
pub fn extract_webpack_chunk_urls(main_js: &str, main_js_url: &str) -> Vec<String> {
    static CHUNK_MAP_RE: Lazy<Regex> = Lazy::new(|| {
        Regex::new(
            r#"\.u=[A-Za-z_$][\w$]*=>""\+\(\(\{([^}]*)\}\)\[[A-Za-z_$][\w$]*\]\|\|[A-Za-z_$][\w$]*\)\+"\."\+\(\{([^}]*)\}\)\[[A-Za-z_$][\w$]*\]\+"\.js""#,
        )
        .expect("valid chunk map regex")
    });
    static PAIR_RE: Lazy<Regex> =
        Lazy::new(|| Regex::new(r#"(\d+):"([^"]+)""#).expect("valid chunk pair regex"));

    let Ok(base) = url::Url::parse(main_js_url) else {
        return Vec::new();
    };
    let Some(caps) = CHUNK_MAP_RE.captures(main_js) else {
        return Vec::new();
    };
    let names_raw = caps.get(1).map(|m| m.as_str()).unwrap_or_default();
    let hashes_raw = caps.get(2).map(|m| m.as_str()).unwrap_or_default();

    let mut names: HashMap<&str, &str> = HashMap::new();
    for p in PAIR_RE.captures_iter(names_raw) {
        if let (Some(id), Some(name)) = (p.get(1), p.get(2)) {
            names.insert(id.as_str(), name.as_str());
        }
    }

    let mut urls = Vec::new();
    for p in PAIR_RE.captures_iter(hashes_raw) {
        if let (Some(id), Some(hash)) = (p.get(1), p.get(2)) {
            let chunk_name = names.get(id.as_str()).copied().unwrap_or(id.as_str());
            let rel = format!("{chunk_name}.{}.js", hash.as_str());
            if let Ok(full) = base.join(&rel) {
                urls.push(full.to_string());
            }
        }
    }
    urls
}

async fn scrape_pathfinder_ops(
    needed: &HashSet<String>,
    priority_op: Option<&str>,
) -> Option<HashMap<String, String>> {
    let page_resp = SP_HTTP.get(auth::SPOTIFY_WEB_ORIGIN).send().await.ok()?;
    if page_resp.status().as_u16() != 200 {
        return None;
    }
    let page_html = page_resp.text().await.ok()?;

    static SCRIPT_RE: Lazy<Regex> = Lazy::new(|| {
        Regex::new(r#"<script[^>]+src="([^"]+/web-player\.[^"]+\.js)""#).expect("script regex")
    });
    let main_rel = SCRIPT_RE
        .captures(&page_html)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_string())?;
    let origin_url = url::Url::parse(auth::SPOTIFY_WEB_ORIGIN).ok()?;
    let main_url = origin_url.join(&main_rel).ok()?;
    let main_js = SP_HTTP.get(main_url.as_str()).send().await.ok()?;
    if main_js.status().as_u16() != 200 {
        return None;
    }
    let main_text = main_js.text().await.ok()?;

    let found = Arc::new(Mutex::new(HashMap::<String, String>::new()));
    if let Ok(mut f) = found.lock() {
        extract_ops_from_js(&main_text, &mut f);
    }

    let is_satisfied = |map: &HashMap<String, String>| -> bool {
        if let Some(op) = priority_op.filter(|s| !s.is_empty()) {
            if map.contains_key(op) {
                return true;
            }
        }
        needed.iter().all(|k| map.contains_key(k))
    };

    let still_missing = found
        .lock()
        .map(|f| !is_satisfied(&f))
        .unwrap_or(false);

    if still_missing {
        let mut chunks = extract_webpack_chunk_urls(&main_text, main_url.as_str());
        // Scan Spotify route/xpui bundles before anonymous numeric vendor chunks so the needed
        // persisted-query hash resolves in the first few requests.
        chunks.sort_by_key(|u| {
            let low = u.to_ascii_lowercase();
            if low.contains("xpui-routes") || low.contains("web-player") {
                0u8
            } else if low.contains("xpui") {
                1u8
            } else {
                2u8
            }
        });
        let sem = Arc::new(tokio::sync::Semaphore::new(6));
        let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let mut handles = Vec::new();
        for chunk_url in chunks.into_iter().take(MAX_WEBPACK_CHUNK_FETCHES) {
            if done.load(std::sync::atomic::Ordering::Acquire) {
                break;
            }
            let Ok(permit) = sem.clone().acquire_owned().await else {
                break;
            };
            if done.load(std::sync::atomic::Ordering::Acquire) {
                drop(permit);
                break;
            }
            let found_c = found.clone();
            let done_c = done.clone();
            let prio_owned = priority_op.map(str::to_string);
            let needed_c = needed.clone();
            handles.push(tokio::spawn(async move {
                let _p = permit;
                if done_c.load(std::sync::atomic::Ordering::Acquire) {
                    return;
                }
                if let Ok(resp) = SP_HTTP.get(&chunk_url).send().await {
                    if resp.status().as_u16() == 200 {
                        if let Ok(js) = resp.text().await {
                            if let Ok(mut f) = found_c.lock() {
                                extract_ops_from_js(&js, &mut f);
                                let satisfied = prio_owned
                                    .as_deref()
                                    .filter(|s| !s.is_empty())
                                    .is_some_and(|op| f.contains_key(op))
                                    || needed_c.iter().all(|k| f.contains_key(k));
                                if satisfied {
                                    done_c.store(true, std::sync::atomic::Ordering::Release);
                                }
                            }
                        }
                    }
                }
            }));
        }
        // Abort any trailing in-flight chunk fetches as soon as the priority op is satisfied!
        for h in handles {
            if done.load(std::sync::atomic::Ordering::Acquire) {
                h.abort();
            } else {
                let _ = h.await;
            }
        }
    }

    let found_map = found.lock().ok()?.clone();
    if found_map.is_empty() {
        return None;
    }
    Some(found_map)
}

async fn refresh_persisted_hashes(stale_op: &str, stale_hash: &str) -> bool {
    let _lock = OPS_REFRESH_LOCK.lock().await;
    if get_persisted_query_hash(stale_op).as_deref().unwrap_or("") != stale_hash {
        return true;
    }
    if let Ok(g) = OPS_REGISTRY.read() {
        if !g.can_refresh_at(Instant::now()) {
            return false;
        }
    }

    let needed: HashSet<String> = OPS_REGISTRY
        .read()
        .ok()
        .map(|g| g.hashes.keys().cloned().collect())
        .unwrap_or_default();

    let scraped = scrape_pathfinder_ops(&needed, Some(stale_op)).await;
    let mut updated = false;
    if let Ok(mut reg) = OPS_REGISTRY.write() {
        match scraped {
            Some(found_map) => {
                for (op, h) in found_map.iter() {
                    if reg.hashes.contains_key(op) && HEX64_RE.is_match(h) {
                        let collides_other = reg
                            .hashes
                            .iter()
                            .any(|(other_op, other_h)| other_op != op && other_h == h);
                        if !collides_other
                            && reg.hashes.get(op).map(String::as_str) != Some(h.as_str())
                        {
                            reg.hashes.insert(op.clone(), h.clone());
                            if op == stale_op {
                                updated = true;
                            }
                        }
                    }
                }
                reg.record_refresh_outcome(Instant::now(), true);
                let persistable: HashMap<&String, &String> = reg
                    .hashes
                    .iter()
                    .filter(|(_, v)| HEX64_RE.is_match(v))
                    .collect();
                if let Ok(bytes) = serde_json::to_vec_pretty(&persistable) {
                    let _ = auth::write_file_atomic(&ops_cache_path(), &bytes);
                }
            }
            None => {
                // Transient fetch/parse failure: apply short backoff instead of 10-minute lockout.
                reg.record_refresh_outcome(Instant::now(), false);
            }
        }
    }
    updated
}

// ============================================================================
// Credential, Prefix, URI & Text Helpers
// ============================================================================

/// Normalizes pasted or captured Spotify credentials. Accepts Bearer tokens (`Authorization: Bearer ...`,
/// `Bearer ...`, raw token) AND `sp_dc` cookies (returning the normalized string for backwards
/// compatibility with existing `app_ui.rs` callers).
pub fn clean_bearer_token(raw: &str) -> Result<String, String> {
    match auth::parse_spotify_credential(raw) {
        auth::ParsedSpotifyCredential::BearerToken(t) => Ok(t),
        auth::ParsedSpotifyCredential::Cookie(c) => Ok(c),
        auth::ParsedSpotifyCredential::Invalid => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                Err("未提供 Spotify 凭证，请点击「登录 Spotify」或粘贴 sp_dc Cookie".to_string())
            } else {
                Err("Spotify 凭证格式无效（包含空白或长度不足），请重新登录或粘贴有效 sp_dc Cookie".to_string())
            }
        }
    }
}

pub fn parse_spotify_credential(raw: &str) -> auth::ParsedSpotifyCredential {
    auth::parse_spotify_credential(raw)
}

/// Parses Spotify URLs (`https://open.spotify.com/...`, regional `/intl-xx/...`, legacy `/user/.../playlist/...`)
/// or Spotify URIs (`spotify:track:...`, `spotify:user:...:playlist:...`) into `(kind, id)`.
pub fn parse_spotify_uri_or_url(raw: &str) -> Option<(String, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(caps) = SPOTIFY_URL_RE.captures(trimmed) {
        let kind = caps.get(1)?.as_str().to_ascii_lowercase();
        let id = caps.get(2)?.as_str().to_string();
        return Some((kind, id));
    }
    if let Some(caps) = SPOTIFY_URI_RE.captures(trimmed) {
        let kind = caps.get(1)?.as_str().to_ascii_lowercase();
        let id = caps.get(2)?.as_str().to_string();
        return Some((kind, id));
    }
    None
}

/// Strips `sp:` / `sp-track:` / `sp-song:` / `sp-album:` / `sp-playlist:` / `sp-artist:` /
/// `spotify:<kind>:` prefixes from an ID.
pub fn strip_sp_prefix(id: &str) -> &str {
    let s = id.trim();
    s.strip_prefix("sp:")
        .or_else(|| s.strip_prefix("sp-track:"))
        .or_else(|| s.strip_prefix("sp-song:"))
        .or_else(|| s.strip_prefix("sp-album:"))
        .or_else(|| s.strip_prefix("sp-playlist:"))
        .or_else(|| s.strip_prefix("sp-artist:"))
        .or_else(|| s.strip_prefix("spotify:track:"))
        .or_else(|| s.strip_prefix("spotify:album:"))
        .or_else(|| s.strip_prefix("spotify:playlist:"))
        .or_else(|| s.strip_prefix("spotify:artist:"))
        .or_else(|| s.strip_prefix("spotify:episode:"))
        .or_else(|| s.strip_prefix("spotify:show:"))
        .unwrap_or(s)
}

fn uri_tail_id(uri: &str) -> &str {
    uri.rsplit(':').next().unwrap_or(uri).trim()
}

fn encode_path_segment(raw: &str) -> String {
    utf8_percent_encode(raw, RFC3986_SET).to_string()
}

fn clean_html_description(raw: &str) -> String {
    let stripped = HTML_TAG_RE.replace_all(raw, "");
    stripped
        .replace("&amp;", "&")
        .replace("&quot;", "\"")
        .replace("&#x27;", "'")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .trim()
        .to_string()
}

pub fn normalize_spotify_image_url(raw: &str) -> Option<String> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    if let Some(hex_id) = s.strip_prefix("spotify:image:") {
        if !hex_id.is_empty() {
            return Some(format!("https://i.scdn.co/image/{hex_id}"));
        }
    }
    if let Some(mosaic_ids) = s.strip_prefix("spotify:mosaic:") {
        let joined = mosaic_ids.replace(':', "");
        if !joined.is_empty() {
            return Some(format!("https://mosaic.scdn.co/640/{joined}"));
        }
    }
    if let Some(rest) = s.strip_prefix("http://") {
        return Some(format!("https://{rest}"));
    }
    if s.starts_with("https://") {
        return Some(s.to_string());
    }
    None
}

fn pick_gql_image(node: Option<&Value>) -> Option<String> {
    let node = node?;
    // Handle `{ items: [{ sources: [...] }] }` (playlists / visuals)
    if let Some(first_item) = node
        .get("items")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first())
    {
        if let Some(u) = pick_gql_image(Some(first_item)) {
            return Some(u);
        }
    }
    // Handle `{ sources: [{ url, width, maxWidth }] }`
    if let Some(sources) = node.get("sources").and_then(Value::as_array) {
        let mut best_med: Option<(u64, String)> = None;
        let mut best_any: Option<(u64, String)> = None;
        for src in sources {
            let Some(url) = src
                .get("url")
                .and_then(Value::as_str)
                .and_then(normalize_spotify_image_url)
            else {
                continue;
            };
            let w = src
                .get("width")
                .and_then(Value::as_u64)
                .or_else(|| src.get("maxWidth").and_then(Value::as_u64))
                .unwrap_or(0);
            if (300..=640).contains(&w) {
                if best_med.as_ref().is_none_or(|(bw, _)| w >= *bw) {
                    best_med = Some((w, url.clone()));
                }
            }
            if best_any.as_ref().is_none_or(|(bw, _)| w >= *bw) {
                best_any = Some((w, url));
            }
        }
        return best_med.or(best_any).map(|(_, u)| u);
    }
    // Handle plain string URL
    node.as_str().and_then(normalize_spotify_image_url)
}

fn format_count_zh(n: u64, unit: &str) -> String {
    if n >= 100_000_000 {
        format!("{:.1} 亿{unit}", n as f64 / 100_000_000.0)
    } else if n >= 10_000 {
        format!("{:.1} 万{unit}", n as f64 / 10_000.0)
    } else if n > 0 {
        format!("{n} {unit}")
    } else {
        String::new()
    }
}

fn release_type_label(ty: &str) -> &'static str {
    match ty.trim().to_ascii_uppercase().as_str() {
        "SINGLE" => "单曲",
        "EP" => "EP",
        "COMPILATION" => "合辑",
        _ => "专辑",
    }
}

fn local_iana_timezone() -> &'static str {
    match crate::i18n::active_resolved_language() {
        crate::i18n::ResolvedLang::ZhCn => "Asia/Shanghai",
        crate::i18n::ResolvedLang::ZhTw => "Asia/Taipei",
        crate::i18n::ResolvedLang::Ja => "Asia/Tokyo",
        crate::i18n::ResolvedLang::Ko => "Asia/Seoul",
        crate::i18n::ResolvedLang::En => "America/New_York",
    }
}

fn now_unix_ms_u64() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

// ============================================================================
// Unified Pathfinder & `spclient` Authenticated Transport
// ============================================================================

#[derive(Debug)]
enum TransportError {
    StaleQuery(String),
    NotFound,
    RateLimited(Option<String>),
    AuthRequired(String),
    Other(String),
}

impl TransportError {
    fn into_message(self) -> String {
        match self {
            Self::StaleQuery(m) => format!("Spotify 查询接口版本已更新，请稍后重试 ({m})"),
            Self::NotFound => "Spotify 目标资源不存在或已下架 (404)".to_string(),
            Self::RateLimited(Some(ra)) => {
                format!("Spotify 请求过于频繁 (429 限流)，请等待 {ra} 秒后重试")
            }
            Self::RateLimited(None) => "Spotify 请求过于频繁 (429 限流)，请稍候几秒再试".to_string(),
            Self::AuthRequired(m) => m,
            Self::Other(m) => m,
        }
    }
}

fn map_spotify_http_error(status: u16, body: &str, retry_after: Option<&str>) -> String {
    let parsed = serde_json::from_str::<Value>(body).ok();
    let api_msg = parsed
        .as_ref()
        .and_then(|v| {
            v.pointer("/error/message")
                .or_else(|| v.get("message"))
                .and_then(Value::as_str)
        })
        .unwrap_or_default();

    match status {
        401 => "Spotify 会话已过期，请点击「登录 Spotify」或粘贴 sp_dc Cookie 重新登录".to_string(),
        403 => {
            if !api_msg.is_empty() {
                format!("Spotify 权限受限 (403)：{api_msg}")
            } else {
                "Spotify 拒绝访问 (403)：当前账号或区域无权访问此内容".to_string()
            }
        }
        404 => "Spotify 目标资源不存在或已下架 (404)".to_string(),
        412 => "Spotify 查询哈希已更新，正在自动同步接口...".to_string(),
        429 => {
            if let Some(ra) = retry_after.filter(|s| !s.trim().is_empty()) {
                format!("Spotify 请求过于频繁 (429 限流)，请等待 {ra} 秒后重试")
            } else {
                "Spotify 请求过于频繁 (429 限流)，请稍候几秒再试".to_string()
            }
        }
        _ => {
            if !api_msg.is_empty() {
                format!("Spotify 服务错误 (HTTP {status})：{api_msg}")
            } else {
                format!("Spotify 请求失败 (HTTP {status})")
            }
        }
    }
}

async fn send_webplayer_request(
    method: Method,
    url: &str,
    body: Option<&[u8]>,
    content_type: Option<&str>,
    accept: &str,
    require_user: bool,
    explicit_cred: Option<&str>,
) -> Result<Vec<u8>, TransportError> {
    for attempt in 0..2u8 {
        let force_refresh = attempt > 0;
        let (identity, is_guest) = if require_user {
            let id = auth::get_user_identity(force_refresh, explicit_cred)
                .await
                .map_err(TransportError::AuthRequired)?;
            (id, false)
        } else {
            auth::get_browse_identity(force_refresh, explicit_cred)
                .await
                .map_err(TransportError::AuthRequired)?
        };

        let mut req = SP_HTTP
            .request(method.clone(), url)
            .header("Authorization", format!("Bearer {}", identity.access_token))
            .header("app-platform", "WebPlayer")
            .header("Accept", accept)
            .header("Accept-Language", auth::spotify_accept_language())
            .header("Origin", auth::SPOTIFY_WEB_ORIGIN)
            .header("Referer", "https://open.spotify.com/");

        if !identity.client_token.is_empty() {
            req = req.header("client-token", identity.client_token);
        }
        if let Some(ct) = content_type {
            req = req.header("Content-Type", ct);
        }
        if let Some(b) = body {
            req = req.body(b.to_vec());
        }

        let resp = req
            .send()
            .await
            .map_err(|e| TransportError::Other(format!("连接 Spotify 服务失败，请检查网络或代理: {e}")))?;

        let status = resp.status().as_u16();
        let retry_after = resp
            .headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);

        let bytes = resp
            .bytes()
            .await
            .map_err(|e| TransportError::Other(format!("读取 Spotify 响应失败: {e}")))?
            .to_vec();

        if (200..300).contains(&status) {
            return Ok(bytes);
        }

        if status == 401 && attempt == 0 {
            auth::invalidate_client_token();
            if is_guest {
                auth::invalidate_guest_identity();
            }
            continue;
        }
        if status == 404 {
            return Err(TransportError::NotFound);
        }
        if status == 429 {
            return Err(TransportError::RateLimited(retry_after));
        }
        if status == 412 {
            let snippet = String::from_utf8_lossy(&bytes);
            return Err(TransportError::StaleQuery(
                snippet.chars().take(120).collect(),
            ));
        }
        let body_txt = String::from_utf8_lossy(&bytes);
        return Err(TransportError::Other(map_spotify_http_error(
            status,
            &body_txt,
            retry_after.as_deref(),
        )));
    }

    Err(TransportError::AuthRequired(
        "Spotify 认证重试失败，请重新登录".to_string(),
    ))
}

fn is_stale_pathfinder_graphql_error(errs: &[Value]) -> bool {
    errs.iter().any(|err| {
        if let Some(code) = err.pointer("/extensions/code").and_then(Value::as_str) {
            let cu = code.trim().to_ascii_uppercase();
            if matches!(
                cu.as_str(),
                "PERSISTED_QUERY_NOT_FOUND"
                    | "PERSISTED_QUERY_NOT_SUPPORTED"
                    | "UNKNOWN_OPERATION"
                    | "OPERATION_NOT_FOUND"
            ) {
                return true;
            }
        }
        let msg = err
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_ascii_lowercase();
        msg.contains("persistedquerynotfound")
            || msg.contains("persistedquerynotsupported")
            || msg.contains("invalid query hash")
            || msg.contains("unknown operation")
            || msg.contains("operation not found")
            || msg.contains("query not found")
            || msg.contains("cannot query field")
            || (msg.contains("operation")
                && (msg.contains("mismatch")
                    || msg.contains("does not match")
                    || msg.contains("not found")
                    || msg.contains("unknown")))
    })
}

async fn pathfinder_query_once(
    op_name: &str,
    hash: &str,
    variables: &Value,
    require_user: bool,
    explicit_cred: Option<&str>,
) -> Result<Value, TransportError> {
    let payload = json!({
        "operationName": op_name,
        "variables": variables,
        "extensions": {
            "persistedQuery": {
                "version": 1,
                "sha256Hash": hash
            }
        }
    });
    let raw_body =
        serde_json::to_vec(&payload).map_err(|e| TransportError::Other(e.to_string()))?;

    let resp_bytes = send_webplayer_request(
        Method::POST,
        PATHFINDER_URL,
        Some(&raw_body),
        Some("application/json;charset=UTF-8"),
        "application/json",
        require_user,
        explicit_cred,
    )
    .await?;

    let val: Value = serde_json::from_slice(&resp_bytes)
        .map_err(|e| TransportError::Other(format!("解析 Pathfinder JSON 失败 ({op_name}): {e}")))?;

    if let Some(errs) = val.get("errors").and_then(Value::as_array) {
        if !errs.is_empty() {
            let first_msg = errs[0]
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("GraphQL error");
            let data_usable = val
                .get("data")
                .and_then(Value::as_object)
                .is_some_and(|obj| obj.values().any(|v| !v.is_null()));
            if !data_usable {
                if is_stale_pathfinder_graphql_error(errs) {
                    return Err(TransportError::StaleQuery(first_msg.to_string()));
                }
                return Err(TransportError::Other(format!(
                    "Spotify Pathfinder 错误 ({op_name}): {first_msg}"
                )));
            }
        }
    }

    Ok(val.get("data").cloned().unwrap_or(Value::Null))
}

async fn pathfinder_query(
    op_name: &str,
    variables: Value,
    require_user: bool,
    explicit_cred: Option<&str>,
) -> Result<Value, String> {
    let hash = match get_persisted_query_hash(op_name) {
        Some(h) => h,
        None => {
            if !is_known_pathfinder_op(op_name) {
                return Err(format!("未知的 Spotify Pathfinder 操作: {op_name}"));
            }
            if refresh_persisted_hashes(op_name, "").await {
                get_persisted_query_hash(op_name)
                    .ok_or_else(|| format!("Spotify 查询哈希缺失且刷新失败 ({op_name})"))?
            } else {
                return Err(format!("Spotify 查询哈希缺失且刷新失败 ({op_name})"));
            }
        }
    };

    match pathfinder_query_once(op_name, &hash, &variables, require_user, explicit_cred).await {
        Ok(data) => Ok(data),
        Err(TransportError::StaleQuery(_)) => {
            if refresh_persisted_hashes(op_name, &hash).await {
                if let Some(new_hash) = get_persisted_query_hash(op_name) {
                    return pathfinder_query_once(
                        op_name,
                        &new_hash,
                        &variables,
                        require_user,
                        explicit_cred,
                    )
                    .await
                    .map_err(TransportError::into_message);
                }
            }
            Err(format!("Spotify 查询哈希已失效且刷新失败 ({op_name})"))
        }
        Err(e) => Err(e.into_message()),
    }
}

/// Low-level authenticated `spclient.wg.spotify.com` GET returning `(status, body, retry_after)`.
/// Used by `spotify_player` for `track-playback/v1/media`, `sneaktables/v2/hls`,
/// `storage-resolve`, and Widevine certificate requests.
pub async fn spclient_get_raw(
    path: &str,
    accept: &str,
    require_user: bool,
    explicit_cred: Option<&str>,
) -> Result<(u16, Vec<u8>, Option<String>), String> {
    let url = if path.starts_with("https://") {
        path.to_string()
    } else {
        format!("{SPCLIENT_BASE}{path}")
    };

    for attempt in 0..2u8 {
        let force_refresh = attempt > 0;
        let (identity, is_guest) = if require_user {
            (auth::get_user_identity(force_refresh, explicit_cred).await?, false)
        } else {
            auth::get_browse_identity(force_refresh, explicit_cred).await?
        };

        let mut req = SP_HTTP
            .get(&url)
            .header("Authorization", format!("Bearer {}", identity.access_token))
            .header("app-platform", "WebPlayer")
            .header("Accept", accept)
            .header("Accept-Language", auth::spotify_accept_language())
            .header("Origin", auth::SPOTIFY_WEB_ORIGIN)
            .header("Referer", "https://open.spotify.com/");
        if !identity.client_token.is_empty() {
            req = req.header("client-token", identity.client_token);
        }

        let resp = req
            .send()
            .await
            .map_err(|e| format!("连接 Spotify spclient 失败: {e}"))?;
        let status = resp.status().as_u16();
        let retry_after = resp
            .headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        let bytes = resp
            .bytes()
            .await
            .map_err(|e| format!("读取 spclient 响应失败: {e}"))?
            .to_vec();

        if status == 401 && attempt == 0 {
            auth::invalidate_client_token();
            if is_guest {
                auth::invalidate_guest_identity();
            }
            continue;
        }
        return Ok((status, bytes, retry_after));
    }

    Err("Spotify spclient 认证失败".to_string())
}

/// Authenticated `spclient.wg.spotify.com` binary POST (used by `spotify_player` for
/// Widevine license exchange with automatic 401 token renewal + 1 retry).
pub async fn spclient_post_bytes(
    path: &str,
    body: &[u8],
    content_type: &str,
    explicit_cred: Option<&str>,
) -> Result<(u16, Vec<u8>, Option<String>), String> {
    let url = if path.starts_with("https://") {
        path.to_string()
    } else {
        format!("{SPCLIENT_BASE}{path}")
    };

    for attempt in 0..2u8 {
        let identity = auth::get_user_identity(attempt > 0, explicit_cred).await?;
        let mut req = SP_HTTP
            .post(&url)
            .header("Authorization", format!("Bearer {}", identity.access_token))
            .header("app-platform", "WebPlayer")
            .header("Content-Type", content_type)
            .header("Origin", auth::SPOTIFY_WEB_ORIGIN)
            .header("Referer", "https://open.spotify.com/")
            .body(body.to_vec());
        if !identity.client_token.is_empty() {
            req = req.header("client-token", identity.client_token);
        }

        let resp = req
            .send()
            .await
            .map_err(|e| format!("连接 Spotify 授权服务失败: {e}"))?;
        let status = resp.status().as_u16();
        let retry_after = resp
            .headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        let bytes = resp
            .bytes()
            .await
            .map_err(|e| format!("读取授权服务响应失败: {e}"))?
            .to_vec();

        if status == 401 && attempt == 0 {
            auth::invalidate_client_token();
            continue;
        }
        return Ok((status, bytes, retry_after));
    }

    Err("Spotify Widevine 授权认证失败".to_string())
}

async fn spclient_get_json(
    path: &str,
    require_user: bool,
    explicit_cred: Option<&str>,
) -> Result<Value, String> {
    let url = format!("{SPCLIENT_BASE}{path}");
    let bytes = send_webplayer_request(
        Method::GET,
        &url,
        None,
        None,
        "application/json",
        require_user,
        explicit_cred,
    )
    .await
    .map_err(TransportError::into_message)?;
    if bytes.is_empty() {
        return Ok(Value::Null);
    }
    serde_json::from_slice(&bytes).map_err(|e| format!("解析 spclient JSON 失败: {e}"))
}

async fn spclient_post_json(
    path: &str,
    payload: Value,
    explicit_cred: Option<&str>,
) -> Result<Value, String> {
    let url = format!("{SPCLIENT_BASE}{path}");
    let body = serde_json::to_vec(&payload).map_err(|e| e.to_string())?;
    let bytes = send_webplayer_request(
        Method::POST,
        &url,
        Some(&body),
        Some("application/json;charset=UTF-8"),
        "application/json",
        true,
        explicit_cred,
    )
    .await
    .map_err(TransportError::into_message)?;
    if bytes.is_empty() {
        return Ok(Value::Null);
    }
    serde_json::from_slice(&bytes).map_err(|e| format!("解析 spclient POST JSON 失败: {e}"))
}

// ============================================================================
// Pathfinder GraphQL Model Parsers
// ============================================================================

fn push_gql_artist_names(arr: &[Value], out: &mut Vec<String>) {
    for item in arr {
        let n = item
            .pointer("/profile/name")
            .or_else(|| item.get("name"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if let Some(name) = n {
            if !out.iter().any(|existing| existing == name) {
                out.push(name.to_string());
            }
        }
    }
}

fn extract_gql_artists(node: &Value) -> String {
    let mut names = Vec::new();
    if let Some(arr) = node.pointer("/artists/items").and_then(Value::as_array) {
        push_gql_artist_names(arr, &mut names);
    }
    if names.is_empty() {
        if let Some(arr) = node.pointer("/firstArtist/items").and_then(Value::as_array) {
            push_gql_artist_names(arr, &mut names);
        }
        if let Some(arr) = node
            .pointer("/otherArtists/items")
            .and_then(Value::as_array)
        {
            push_gql_artist_names(arr, &mut names);
        }
    }
    names.join(" / ")
}

/// Parses a Pathfinder GraphQL Track object into AM-Light's canonical `AgentTrackInput`
/// (`id = "sp:<base62>"`).
pub fn parse_gql_track(
    node: &Value,
    fallback_album: Option<&str>,
    fallback_art: Option<&str>,
) -> Option<AgentTrackInput> {
    if !node.is_object() {
        return None;
    }
    let typename = node
        .get("__typename")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if typename.eq_ignore_ascii_case("Episode") || typename.eq_ignore_ascii_case("LocalTrack") {
        return None;
    }

    let uri = node
        .get("uri")
        .or_else(|| node.get("_uri"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim();
    if !uri.is_empty() && !uri.starts_with("spotify:track:") {
        return None;
    }
    let raw_id = if !uri.is_empty() {
        uri_tail_id(uri)
    } else {
        node.get("id").and_then(Value::as_str).unwrap_or_default().trim()
    };
    if raw_id.is_empty() {
        return None;
    }

    let name = node
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .to_string();

    let artist_name = extract_gql_artists(node);

    let album_name = node
        .pointer("/albumOfTrack/name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or(fallback_album.map(str::trim).filter(|s| !s.is_empty()))
        .unwrap_or_default()
        .to_string();

    let artwork_url = pick_gql_image(node.pointer("/albumOfTrack/coverArt")).or_else(|| {
        fallback_art
            .and_then(normalize_spotify_image_url)
    });

    let duration_ms = node
        .pointer("/duration/totalMilliseconds")
        .or_else(|| node.pointer("/trackDuration/totalMilliseconds"))
        .and_then(Value::as_f64)
        .unwrap_or(0.0);

    Some(AgentTrackInput {
        id: format!("sp:{raw_id}"),
        catalog_id: Some(raw_id.to_string()),
        kind: Some("sp-song".to_string()),
        name,
        artist_name,
        album_name,
        duration_sec: (duration_ms / 1000.0).max(0.0),
        artwork_url,
        audio_traits: Vec::new(),
    })
}

fn liked_songs_card(count: Option<usize>, artwork_url: Option<String>) -> SpotifyCard {
    let subtitle = match count {
        Some(n) if n > 0 => format!("已收藏 {n} 首喜爱歌曲"),
        _ => "你的 Spotify 喜爱歌曲".to_string(),
    };
    SpotifyCard {
        id: "liked".to_string(),
        kind: "sp-liked".to_string(),
        title: "已点赞的歌曲".to_string(),
        subtitle,
        description: "你在 Spotify 收藏的所有喜爱单曲".to_string(),
        artwork_url,
        badge: Some("喜欢".to_string()),
        track_input: None,
    }
}

/// Parses a Pathfinder GraphQL entity (`Playlist`, `Album`, `Artist`, `PseudoPlaylist`,
/// `BrowseSectionContainer`) into a `SpotifyCard`.
pub fn parse_gql_entity_card(node: &Value, outer_uri: Option<&str>) -> Option<SpotifyCard> {
    if !node.is_object() {
        return None;
    }
    let typename = node
        .get("__typename")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let uri = node
        .get("uri")
        .and_then(Value::as_str)
        .or(outer_uri)
        .unwrap_or_default()
        .trim();

    if uri == LIKED_SONGS_URI || typename == "PseudoPlaylist" {
        let count = node
            .pointer("/content/totalCount")
            .and_then(Value::as_u64)
            .map(|n| n as usize);
        return Some(liked_songs_card(count, None));
    }

    match typename {
        "Playlist" => {
            let id = uri_tail_id(uri);
            if id.is_empty() {
                return None;
            }
            let title = node
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())?
                .to_string();
            let owner = node
                .pointer("/ownerV2/data/name")
                .or_else(|| node.pointer("/ownerV2/data/username"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("Spotify");
            let total = node.pointer("/content/totalCount").and_then(Value::as_u64);
            let subtitle = match total {
                Some(n) if n > 0 => format!("{owner} · {n} 首"),
                _ => owner.to_string(),
            };
            let description = node
                .get("description")
                .and_then(Value::as_str)
                .map(clean_html_description)
                .unwrap_or_default();
            let artwork_url = pick_gql_image(node.get("images"));
            Some(SpotifyCard {
                id: id.to_string(),
                kind: "sp-playlist".to_string(),
                title,
                subtitle,
                description,
                artwork_url,
                badge: Some("歌单".to_string()),
                track_input: None,
            })
        }
        "Album" => {
            let id = uri_tail_id(uri);
            if id.is_empty() {
                return None;
            }
            let title = node
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())?
                .to_string();
            let artists = extract_gql_artists(node);
            let year = node
                .pointer("/date/year")
                .and_then(Value::as_u64)
                .map(|y| y.to_string())
                .unwrap_or_default();
            let badge = release_type_label(
                node.get("type").and_then(Value::as_str).unwrap_or("ALBUM"),
            );
            let subtitle = match (!artists.is_empty(), !year.is_empty()) {
                (true, true) => format!("{artists} · {year}"),
                (true, false) => artists,
                (false, true) => format!("{year} · {badge}"),
                (false, false) => format!("Spotify {badge}"),
            };
            let artwork_url = pick_gql_image(node.get("coverArt"));
            Some(SpotifyCard {
                id: id.to_string(),
                kind: "sp-album".to_string(),
                title,
                subtitle,
                description: badge.to_string(),
                artwork_url,
                badge: Some(badge.to_string()),
                track_input: None,
            })
        }
        "Artist" => {
            let id = uri_tail_id(uri);
            if id.is_empty() {
                return None;
            }
            let title = node
                .pointer("/profile/name")
                .or_else(|| node.get("name"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())?
                .to_string();
            let artwork_url = pick_gql_image(node.pointer("/visuals/avatarImage"));
            Some(SpotifyCard {
                id: id.to_string(),
                kind: "sp-artist".to_string(),
                title,
                subtitle: "Spotify 艺人".to_string(),
                description: "点击进入艺人主页查看热门歌曲与发行专辑".to_string(),
                artwork_url,
                badge: Some("艺人".to_string()),
                track_input: None,
            })
        }
        "BrowseSectionContainer" => {
            if !uri.starts_with("spotify:page:") {
                return None;
            }
            let card_rep = node.pointer("/data/cardRepresentation")?;
            let title = card_rep
                .pointer("/title/transformedLabel")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())?
                .to_string();
            let artwork_url = pick_gql_image(card_rep.get("artwork"));
            Some(SpotifyCard {
                id: uri.to_string(),
                kind: "sp-category".to_string(),
                title,
                subtitle: "探索分类与精选歌单".to_string(),
                description: String::new(),
                artwork_url,
                badge: Some("分类".to_string()),
                track_input: None,
            })
        }
        _ => None,
    }
}

fn spotify_card_to_platform_card(c: &SpotifyCard) -> PlatformCard {
    PlatformCard {
        id: c.id.clone(),
        kind: c.kind.clone(),
        title: c.title.clone(),
        subtitle: c.subtitle.clone(),
        description: c.description.clone(),
        artwork_url: c.artwork_url.clone(),
        badge: c.badge.clone(),
        track_input: c.track_input.clone(),
        play_count: None,
        item_count: None,
        motion_video_url: None,
        motion_tall_video_url: None,
    }
}

fn track_to_platform_card(track: &AgentTrackInput, badge: Option<&str>) -> PlatformCard {
    PlatformCard {
        id: track.id.clone(),
        kind: "sp-song".to_string(),
        title: track.name.clone(),
        subtitle: if track.album_name.is_empty() {
            track.artist_name.clone()
        } else {
            format!("{} · {}", track.artist_name, track.album_name)
        },
        description: track.album_name.clone(),
        artwork_url: track.artwork_url.clone(),
        badge: badge.map(str::to_string),
        track_input: Some(track.clone()),
        play_count: None,
        item_count: None,
        motion_video_url: None,
        motion_tall_video_url: None,
    }
}

fn pseudo_shuffle_tracks(tracks: &mut [AgentTrackInput]) {
    if tracks.len() <= 1 {
        return;
    }
    let mut seed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0x9E37_79B9_7F4A_7C15);
    if seed == 0 {
        seed = 0x9E37_79B9_7F4A_7C15;
    }
    for i in (1..tracks.len()).rev() {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        let j = (seed as usize) % (i + 1);
        tracks.swap(i, j);
    }
}

// ============================================================================
// Account & Session Management
// ============================================================================

/// Imports a raw `sp_dc` cookie string, seals it into Windows DPAPI, renews the session,
/// and verifies the signed-in account profile.
pub async fn apply_user_cookie(raw_cookie: &str) -> Result<SpotifyAccountInfo, String> {
    let _id = auth::import_sp_dc_cookie(raw_cookie).await?;
    verify_account("").await
}

/// Clears saved Spotify cookies, in-memory identities, and cached account profile.
pub fn logout_account() {
    auth::sign_out();
    if let Ok(mut g) = CACHED_PROFILE.write() {
        *g = None;
    }
}

pub fn has_saved_session() -> bool {
    auth::has_user_session()
}

async fn probe_account_settings_meta() -> (Option<String>, Option<String>, Option<bool>) {
    let Some(cookies) = auth::load_sealed_cookies() else {
        return (None, None, None);
    };
    let Ok(resp) = SP_HTTP
        .get(ACCOUNT_SETTINGS_URL)
        .header("Cookie", cookies)
        .header("Accept", "application/json")
        .send()
        .await
    else {
        return (None, None, None);
    };
    if resp.status().as_u16() != 200 {
        return (None, None, None);
    }
    let Ok(v) = resp.json::<Value>().await else {
        return (None, None, None);
    };
    let email = v
        .pointer("/profile/email")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let country = v
        .pointer("/profile/country")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let plan = v
        .pointer("/plan/name")
        .or_else(|| v.pointer("/profile/product"))
        .and_then(Value::as_str)
        .map(|p| {
            let low = p.to_ascii_lowercase();
            low.contains("premium") || low.contains("family") || low.contains("duo") || low.contains("student")
        });
    (email, country, plan)
}

/// Verifies the signed-in Spotify account via Pathfinder `profileAttributes`.
/// Accepts either an empty string (uses DPAPI-sealed session), an `sp_dc` cookie, or a
/// legacy Bearer token.
pub async fn verify_account(cred: &str) -> Result<SpotifyAccountInfo, String> {
    let trimmed = cred.trim();
    let explicit_opt = (!trimmed.is_empty()).then_some(trimmed);
    if let Some(c) = explicit_opt {
        if let auth::ParsedSpotifyCredential::Cookie(_) = auth::parse_spotify_credential(c) {
            let _ = auth::import_sp_dc_cookie(c).await?;
        } else if let auth::ParsedSpotifyCredential::BearerToken(ref t) =
            auth::parse_spotify_credential(c)
        {
            auth::seed_legacy_bearer_token(t);
        }
    }

    let data = pathfinder_query("profileAttributes", json!({}), true, explicit_opt).await?;
    let profile = data.pointer("/me/profile").unwrap_or(&Value::Null);
    let user_id = profile
        .get("username")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
        .to_string();
    if user_id.is_empty() {
        return Err("未检测到有效的 Spotify 登录账号（当前为访客状态）".to_string());
    }
    let display_name = profile
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| user_id.clone());
    let avatar_url = pick_gql_image(profile.get("avatar"));

    let (email, country_opt, plan_premium) = probe_account_settings_meta().await;
    let country = country_opt.unwrap_or_default();
    let is_premium = plan_premium.unwrap_or(false);
    let product = if is_premium {
        "premium".to_string()
    } else {
        "free".to_string()
    };

    if let Ok(mut g) = CACHED_PROFILE.write() {
        *g = Some(SpotifyProfileExtra {
            user_id: user_id.clone(),
            display_name: display_name.clone(),
            avatar_url,
            email,
            is_premium,
            country: country.clone(),
        });
    }

    let plan_tag = if is_premium { "Premium" } else { "Free" };
    let message = if country.is_empty() {
        format!("已登录 Spotify · {display_name} ({plan_tag})")
    } else {
        format!("已登录 Spotify · {display_name} ({plan_tag} · {country})")
    };

    Ok(SpotifyAccountInfo {
        logged_in: true,
        user_id,
        display_name,
        product,
        is_premium,
        country,
        message,
    })
}

// ============================================================================
// User Library (`libraryV3` + `fetchLibraryTracks`)
// ============================================================================

pub async fn fetch_user_library_full(cred: &str) -> Result<SpotifyLibrarySnapshot, String> {
    let explicit_opt = (!cred.trim().is_empty()).then_some(cred.trim());
    let my_username = cached_account_user_id().unwrap_or_default();

    let mut snap = SpotifyLibrarySnapshot::default();
    let mut offset = 0usize;

    loop {
        let data = pathfinder_query(
            "libraryV3",
            json!({
                "filters": [],
                "order": Value::Null,
                "textFilter": "",
                "features": ["LIKED_SONGS"],
                "limit": 50,
                "offset": offset,
                "flatten": true,
                "expandedFolders": [],
                "folderUri": Value::Null,
                "includeFoldersWhenFlattening": false
            }),
            true,
            explicit_opt,
        )
        .await?;

        let lib_node = data.pointer("/me/libraryV3").unwrap_or(&Value::Null);
        let total = lib_node
            .get("totalCount")
            .and_then(Value::as_u64)
            .unwrap_or(0) as usize;
        let items = lib_node
            .get("items")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let batch_len = items.len();

        for entry in &items {
            let entity = entry.pointer("/item/data").unwrap_or(&Value::Null);
            let typename = entity
                .get("__typename")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let uri = entity.get("uri").and_then(Value::as_str).unwrap_or_default();

            if typename == "PseudoPlaylist" || uri == LIKED_SONGS_URI {
                snap.liked_count = entity
                    .pointer("/content/totalCount")
                    .and_then(Value::as_u64)
                    .map(|n| n as usize);
                continue;
            }
            let Some(card) = parse_gql_entity_card(entity, None) else {
                continue;
            };
            match card.kind.as_str() {
                "sp-artist" => snap.artists.push(card),
                "sp-album" => snap.albums.push(card),
                "sp-playlist" => {
                    let owner_u = entity
                        .pointer("/ownerV2/data/username")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    if !my_username.is_empty() && owner_u == my_username {
                        snap.made_playlists.push(card);
                    } else {
                        snap.saved_playlists.push(card);
                    }
                }
                _ => {}
            }
        }

        offset += batch_len;
        if batch_len == 0 || offset >= total || offset >= 250 {
            break;
        }
    }

    Ok(snap)
}

pub async fn fetch_user_library_playlists(cred: &str) -> Result<Vec<SpotifyCard>, String> {
    let snap = fetch_user_library_full(cred).await?;
    let mut out = vec![liked_songs_card(snap.liked_count, None)];
    out.extend(snap.made_playlists);
    out.extend(snap.saved_playlists);
    Ok(out)
}

pub async fn fetch_user_library_albums(cred: &str) -> Result<Vec<SpotifyCard>, String> {
    let snap = fetch_user_library_full(cred).await?;
    Ok(snap.albums)
}

pub async fn fetch_user_library_artists(cred: &str) -> Result<Vec<SpotifyCard>, String> {
    let snap = fetch_user_library_full(cred).await?;
    Ok(snap.artists)
}

fn parse_library_track_entry(entry: &Value) -> Option<AgentTrackInput> {
    let track_obj = entry.pointer("/track/data")?;
    let mut merged = track_obj.clone();
    if merged
        .get("uri")
        .and_then(Value::as_str)
        .unwrap_or("")
        .is_empty()
    {
        if let Some(u) = entry.pointer("/track/_uri").and_then(Value::as_str) {
            if let Some(obj) = merged.as_object_mut() {
                obj.insert("uri".to_string(), Value::String(u.to_string()));
            }
        }
    }
    parse_gql_track(&merged, None, None)
}

fn extract_home_saved_tracks(saved_data: &Value) -> (Vec<AgentTrackInput>, Option<String>) {
    let mut songs = Vec::new();
    let mut liked_art: Option<String> = None;
    if let Some(items) = saved_data
        .pointer("/me/library/tracks/items")
        .and_then(Value::as_array)
    {
        for entry in items {
            if let Some(tr) = parse_library_track_entry(entry) {
                if liked_art.is_none() {
                    liked_art = tr.artwork_url.clone();
                }
                songs.push(tr);
            }
        }
    }
    (songs, liked_art)
}

pub async fn fetch_user_saved_tracks(cred: &str) -> Result<Vec<AgentTrackInput>, String> {
    let explicit_opt = (!cred.trim().is_empty()).then_some(cred.trim());
    let mut tracks = Vec::new();
    let mut offset = 0usize;
    let mut pages_fetched = 0usize;
    let mut seen_next = HashSet::new();
    let mut next_cursor = Some(format!(
        "{PATHFINDER_URL}?op=fetchLibraryTracks&offset=0"
    ));

    while tracks.len() < SAVED_MAX_TRACKS
        && next_paginated_cursor(
            tracks.len(),
            pages_fetched,
            MAX_ALBUM_PAGES,
            next_cursor.take(),
            &mut seen_next,
        )
        .is_some()
    {
        pages_fetched += 1;
        let data = pathfinder_query(
            "fetchLibraryTracks",
            json!({ "offset": offset, "limit": 50 }),
            true,
            explicit_opt,
        )
        .await?;

        let items = data
            .pointer("/me/library/tracks/items")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if items.is_empty() {
            break;
        }
        let batch_len = items.len();
        for entry in &items {
            if let Some(tr) = parse_library_track_entry(entry) {
                tracks.push(tr);
            }
        }
        offset += batch_len;
        if batch_len < 50 {
            break;
        }
        next_cursor = Some(format!(
            "{PATHFINDER_URL}?op=fetchLibraryTracks&offset={offset}"
        ));
    }

    Ok(tracks)
}

// ============================================================================
// Home Feed, Browse Categories, Official Charts & Recently Played
// ============================================================================

fn parse_section_cards(items: &[Value]) -> Vec<SpotifyCard> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for item in items {
        let outer_uri = item.get("uri").and_then(Value::as_str);
        let entity = item.pointer("/content/data").unwrap_or(item);
        if let Some(card) = parse_gql_entity_card(entity, outer_uri) {
            let key = format!("{}:{}", card.kind, card.id);
            if seen.insert(key) {
                out.push(card);
            }
        }
    }
    out
}

fn chart_locale_priority(name: &str) -> usize {
    const PRIORITY_PREFIXES: &[&str] = &[
        "全球",
        "Global",
        "台湾",
        "台灣",
        "Taiwan",
        "香港",
        "Hong Kong",
        "日本",
        "Japan",
        "韩国",
        "韓國",
        "South Korea",
        "美国",
        "美國",
        "USA",
        "英国",
        "英國",
        "United Kingdom",
        "新加坡",
        "Singapore",
        "马来西亚",
        "Malaysia",
    ];
    for (idx, p) in PRIORITY_PREFIXES.iter().enumerate() {
        if name.contains(p) {
            return idx;
        }
    }
    PRIORITY_PREFIXES.len()
}

/// Fetches official Spotify Charts (Global/Regional Top 50 & Viral 50) via Pathfinder `browsePage`.
/// Works for both signed-in users and guests.
pub async fn fetch_charts(cred: &str) -> Result<Vec<PlatformCard>, String> {
    let explicit_opt = (!cred.trim().is_empty()).then_some(cred.trim());
    let data = pathfinder_query(
        "browsePage",
        json!({
            "uri": CHARTS_PAGE_URI,
            "pagePagination": { "offset": 0, "limit": 10 },
            "sectionPagination": { "offset": 0, "limit": 60 },
            "browseEndUserIntegration": "INTEGRATION_WEB_PLAYER"
        }),
        false,
        explicit_opt,
    )
    .await?;

    let sections = data
        .pointer("/browse/sections/items")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    let mut featured = Vec::new();
    let mut daily = Vec::new();
    let mut seen = HashSet::new();

    for sec in &sections {
        let sec_uri = sec.get("uri").and_then(Value::as_str).unwrap_or_default();
        let items = sec
            .pointer("/sectionItems/items")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        for card in parse_section_cards(&items) {
            if card.kind != "sp-playlist" || !seen.insert(card.id.clone()) {
                continue;
            }
            let mut pc = spotify_card_to_platform_card(&card);
            pc.badge = Some("排行榜".to_string());
            if sec_uri == CHARTS_FEATURED_SECTION_URI {
                featured.push(pc);
            } else if sec_uri == CHARTS_DAILY_SECTION_URI || featured.is_empty() {
                daily.push(pc);
            }
        }
    }

    daily.sort_by_key(|c| chart_locale_priority(&c.title));
    featured.extend(daily);
    Ok(featured)
}

/// Fetches Browse Categories (Genres & Moods) via Pathfinder `browseAll`. Works for guests too.
pub async fn fetch_browse_categories(cred: &str) -> Result<Vec<PlatformCard>, String> {
    let explicit_opt = (!cred.trim().is_empty()).then_some(cred.trim());
    let data = pathfinder_query(
        "browseAll",
        json!({
            "pagePagination": { "offset": 0, "limit": 10 },
            "sectionPagination": { "offset": 0, "limit": 60 },
            "browseEndUserIntegration": "INTEGRATION_WEB_PLAYER"
        }),
        false,
        explicit_opt,
    )
    .await?;

    let sections = data
        .pointer("/browseStart/sections/items")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    let mut out = Vec::new();
    let mut seen_titles = HashSet::new();
    for sec in &sections {
        let items = sec
            .pointer("/sectionItems/items")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        for card in parse_section_cards(&items) {
            if card.kind == "sp-category" && seen_titles.insert(card.title.clone()) {
                out.push(spotify_card_to_platform_card(&card));
            }
        }
    }
    Ok(out)
}

async fn fetch_made_for_you_cards(explicit_opt: Option<&str>) -> Vec<SpotifyCard> {
    let Ok(data) = pathfinder_query(
        "browsePage",
        json!({
            "uri": MADE_FOR_YOU_PAGE_URI,
            "pagePagination": { "offset": 0, "limit": 8 },
            "sectionPagination": { "offset": 0, "limit": 16 },
            "browseEndUserIntegration": "INTEGRATION_WEB_PLAYER"
        }),
        true,
        explicit_opt,
    )
    .await
    else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    if let Some(sections) = data
        .pointer("/browse/sections/items")
        .and_then(Value::as_array)
    {
        for sec in sections {
            if let Some(items) = sec.pointer("/sectionItems/items").and_then(Value::as_array) {
                for card in parse_section_cards(items) {
                    if seen.insert(card.id.clone()) {
                        out.push(card);
                    }
                }
            }
        }
    }
    out
}

/// Fetches the user's cloud Recently Played contexts (playlists, albums, artists) via
/// `spclient /recently-played/v3` + Pathfinder `fetchEntitiesForRecentlyPlayed`.
pub async fn fetch_recently_played(cred: &str) -> Result<PlayHistoryBundle, String> {
    let explicit_opt = (!cred.trim().is_empty()).then_some(cred.trim());
    let username = match cached_account_user_id() {
        Some(u) => u,
        None => verify_account(cred).await?.user_id,
    };

    let path = format!(
        "/recently-played/v3/user/{}/recently-played?format=json&offset=0&limit=50&filter=default,collection-new-episodes",
        encode_path_segment(&username)
    );
    let recent_json = match spclient_get_json(&path, true, explicit_opt).await {
        Ok(v) => v,
        Err(e) if e.contains("404") => {
            return Ok(PlayHistoryBundle {
                supports_cloud_history: true,
                note: Some("暂无 Spotify 云端最近播放记录".to_string()),
                ..Default::default()
            });
        }
        Err(e) => return Err(e),
    };

    let uris: Vec<String> = recent_json
        .get("playContexts")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|c| c.get("uri").and_then(Value::as_str))
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();

    if uris.is_empty() {
        return Ok(PlayHistoryBundle {
            supports_cloud_history: true,
            note: Some("暂无 Spotify 云端最近播放记录".to_string()),
            ..Default::default()
        });
    }

    let lookup_data = pathfinder_query(
        "fetchEntitiesForRecentlyPlayed",
        json!({ "uris": uris }),
        true,
        explicit_opt,
    )
    .await?;

    let mut containers = Vec::new();
    let mut seen = HashSet::new();
    if let Some(arr) = lookup_data.get("lookup").and_then(Value::as_array) {
        for item in arr {
            let entity = item.get("data").unwrap_or(item);
            if let Some(card) = parse_gql_entity_card(entity, None) {
                let key = format!("{}:{}", card.kind, card.id);
                if seen.insert(key) {
                    containers.push(spotify_card_to_platform_card(&card));
                }
            }
        }
    }

    Ok(PlayHistoryBundle {
        recent_tracks: Vec::new(),
        recent_containers: containers,
        top_week: Vec::new(),
        top_all_time: Vec::new(),
        supports_cloud_history: true,
        supports_top_rank: false,
        note: Some("已同步 Spotify 最近播放的歌单、专辑与艺人（单曲记录将自动合并本机播放历史）".to_string()),
    })
}

/// Fetches rich Spotify Home + Browse sections, charts, categories, and (when signed in)
/// user library & saved tracks in a single parallel wave. Works seamlessly for BOTH
/// signed-in users and guests (zero login required to browse!).
pub async fn fetch_home_bundle(cred: &str) -> Result<SpotifyHomeBundle, String> {
    let trimmed = cred.trim();
    let explicit_opt = (!trimmed.is_empty()).then_some(trimmed);
    let is_logged_in = explicit_opt.is_some() || auth::has_user_session();

    let home_fut = pathfinder_query(
        "home",
        json!({
            "timeZone": local_iana_timezone(),
            "sp_t": "",
            "facet": "",
            "sectionItemsLimit": 20,
            "homeEndUserIntegration": "INTEGRATION_WEB_PLAYER"
        }),
        false,
        explicit_opt,
    );
    let charts_fut = fetch_charts(trimmed);
    let cats_fut = fetch_browse_categories(trimmed);

    let (home_res, charts_res, cats_res, lib_res, saved_res) = if is_logged_in {
        let lib_fut = fetch_user_library_full(trimmed);
        let saved_fut = async {
            pathfinder_query(
                "fetchLibraryTracks",
                json!({ "offset": 0, "limit": 25 }),
                true,
                explicit_opt,
            )
            .await
        };
        let (h, ch, ca, lb, sv) = tokio::join!(home_fut, charts_fut, cats_fut, lib_fut, saved_fut);
        (h, ch, ca, Some(lb), Some(sv))
    } else {
        let (h, ch, ca) = tokio::join!(home_fut, charts_fut, cats_fut);
        (h, ch, ca, None, None)
    };

    let mut home_sections: Vec<HomeSection> = Vec::new();
    let mut browse_sections: Vec<HomeSection> = Vec::new();
    let mut all_playlists: Vec<SpotifyCard> = Vec::new();
    let mut all_albums: Vec<SpotifyCard> = Vec::new();
    let mut songs: Vec<AgentTrackInput> = Vec::new();
    let mut has_daily_mix = false;

    // 1. Saved songs & user library playlists/albums (when signed in).
    let mut liked_art: Option<String> = None;
    if let Some(Ok(saved_data)) = saved_res {
        let (extracted_songs, extracted_art) = extract_home_saved_tracks(&saved_data);
        liked_art = extracted_art;
        songs.extend(extracted_songs);
    }

    if let Some(Ok(lib)) = lib_res {
        all_playlists.push(liked_songs_card(lib.liked_count, liked_art.clone()));
        all_playlists.extend(lib.made_playlists);
        all_playlists.extend(lib.saved_playlists);
        all_albums.extend(lib.albums);

        if !lib.artists.is_empty() {
            // Keep followed artists handy for Browse/Home if feed has no artist row.
            let artist_cards: Vec<PlatformCard> = lib
                .artists
                .iter()
                .take(16)
                .map(spotify_card_to_platform_card)
                .collect();
            browse_sections.push(HomeSection {
                id: "sp-followed-artists".to_string(),
                title: "关注的艺人".to_string(),
                subtitle: "你在 Spotify 关注的音乐人".to_string(),
                layout: HomeSectionLayout::CircularArtists,
                items: artist_cards,
                tracks: Vec::new(),
                more: ShelfMoreTarget::OpenRoute(LibraryTabKind::Artists),
            });
        }
    }

    // 2. Parse Pathfinder Home sections (Greeting, Shortcuts, Recently Played, Personalized Rows).
    if let Ok(home_data) = home_res {
        let greeting = home_data
            .pointer("/home/greeting/transformedLabel")
            .and_then(Value::as_str)
            .unwrap_or("为你推荐")
            .trim()
            .to_string();

        if let Some(sections) = home_data
            .pointer("/home/sectionContainer/sections/items")
            .and_then(Value::as_array)
        {
            let mut baseline_groups: Vec<(String, Vec<PlatformCard>)> = Vec::new();

            for (sec_idx, sec) in sections.iter().enumerate() {
                let sec_uri = sec.get("uri").and_then(Value::as_str).unwrap_or_default();
                let sec_type = sec
                    .pointer("/data/__typename")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let sec_title = sec
                    .pointer("/data/title/transformedLabel")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or_default();
                let raw_items = sec
                    .pointer("/sectionItems/items")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let cards = parse_section_cards(&raw_items);
                if cards.is_empty() {
                    continue;
                }

                for c in &cards {
                    if c.id.starts_with("37i9dQZF1E3") {
                        has_daily_mix = true;
                    }
                }
                let pcards: Vec<PlatformCard> =
                    cards.iter().map(spotify_card_to_platform_card).collect();

                match sec_type {
                    "HomeShortsSectionData" => {
                        home_sections.insert(
                            0,
                            HomeSection {
                                id: "sp-shortcuts".to_string(),
                                title: if greeting.is_empty() {
                                    "快捷入口".to_string()
                                } else {
                                    greeting.clone()
                                },
                                subtitle: "继续收听你常听的歌单、专辑与合辑".to_string(),
                                layout: HomeSectionLayout::HomeTopPicks,
                                items: pcards,
                                tracks: Vec::new(),
                                more: ShelfMoreTarget::None,
                            },
                        );
                    }
                    "HomeRecentlyPlayedSectionData" => {
                        home_sections.push(HomeSection {
                            id: if sec_uri.is_empty() {
                                "sp-recent".to_string()
                            } else {
                                sec_uri.to_string()
                            },
                            title: if sec_title.is_empty() {
                                "最近播放".to_string()
                            } else {
                                sec_title.to_string()
                            },
                            subtitle: "你在 Spotify 最近收听的歌单与专辑".to_string(),
                            layout: HomeSectionLayout::SquareShelf,
                            items: pcards,
                            tracks: Vec::new(),
                            more: ShelfMoreTarget::OpenRoute(LibraryTabKind::RecentHistory),
                        });
                    }
                    "HomeFeedBaselineSectionData" => {
                        let group_title = if sec_title.is_empty() {
                            "更多推荐".to_string()
                        } else {
                            sec_title.to_string()
                        };
                        if let Some((_, existing)) =
                            baseline_groups.iter_mut().find(|(t, _)| t == &group_title)
                        {
                            for c in pcards {
                                if !existing.iter().any(|e| e.id == c.id && e.kind == c.kind) {
                                    existing.push(c);
                                }
                            }
                        } else {
                            baseline_groups.push((group_title, pcards));
                        }
                    }
                    _ => {
                        let all_artists = pcards.iter().all(|c| c.kind == "sp-artist");
                        let layout = if all_artists {
                            HomeSectionLayout::CircularArtists
                        } else if home_sections.is_empty() {
                            HomeSectionLayout::HomeTopPicks
                        } else {
                            HomeSectionLayout::SquareShelf
                        };
                        let title = if sec_title.is_empty() {
                            format!("精选推荐 {}", sec_idx + 1)
                        } else {
                            sec_title.to_string()
                        };
                        let more = if !sec_uri.is_empty() {
                            ShelfMoreTarget::OpenContainer {
                                kind: "sp-section".to_string(),
                                id: sec_uri.to_string(),
                                title: title.clone(),
                            }
                        } else {
                            ShelfMoreTarget::ExpandInline
                        };
                        home_sections.push(HomeSection {
                            id: if sec_uri.is_empty() {
                                format!("sp-home-{sec_idx}")
                            } else {
                                sec_uri.to_string()
                            },
                            title,
                            subtitle: String::new(),
                            layout,
                            items: pcards,
                            tracks: Vec::new(),
                            more,
                        });
                    }
                }
            }

            for (idx, (title, items)) in baseline_groups.into_iter().enumerate() {
                if !items.is_empty() {
                    home_sections.push(HomeSection {
                        id: format!("sp-feed-{idx}"),
                        title,
                        subtitle: String::new(),
                        layout: HomeSectionLayout::SquareShelf,
                        items,
                        tracks: Vec::new(),
                        more: ShelfMoreTarget::ExpandInline,
                    });
                }
            }
        }
    }

    // 3. Made For You / Daily Mixes fallback for signed-in users if Home omitted Daily Mix.
    if is_logged_in && !has_daily_mix {
        let mfy = fetch_made_for_you_cards(explicit_opt).await;
        if !mfy.is_empty() {
            let pcards: Vec<PlatformCard> = mfy
                .iter()
                .take(12)
                .map(spotify_card_to_platform_card)
                .collect();
            home_sections.push(HomeSection {
                id: "sp-made-for-you".to_string(),
                title: "为你打造 · Daily Mix".to_string(),
                subtitle: "根据你的收听品味每日更新的专属合辑".to_string(),
                layout: HomeSectionLayout::SquareShelf,
                items: pcards,
                tracks: Vec::new(),
                more: ShelfMoreTarget::OpenContainer {
                    kind: "sp-category".to_string(),
                    id: MADE_FOR_YOU_PAGE_URI.to_string(),
                    title: "为你打造".to_string(),
                },
            });
        }
    }

    // 4. Add Liked Songs quick track grid if signed in and we have saved tracks.
    if !songs.is_empty() {
        let track_cards: Vec<PlatformCard> = songs
            .iter()
            .take(12)
            .map(|t| track_to_platform_card(t, Some("喜欢")))
            .collect();
        home_sections.push(HomeSection {
            id: "sp-liked-tracks".to_string(),
            title: "已点赞的歌曲".to_string(),
            subtitle: "来自你的 Spotify 喜爱曲库".to_string(),
            layout: HomeSectionLayout::TrackGrid,
            items: track_cards,
            tracks: songs.iter().take(12).cloned().collect(),
            more: ShelfMoreTarget::OpenContainer {
                kind: "sp-liked".to_string(),
                id: "liked".to_string(),
                title: "已点赞的歌曲".to_string(),
            },
        });
    }

    // 5. Build Browse sections: Official Charts + Categories.
    if let Ok(charts) = charts_res {
        if !charts.is_empty() {
            browse_sections.insert(
                0,
                HomeSection {
                    id: "sp-charts".to_string(),
                    title: "Spotify 排行榜".to_string(),
                    subtitle: "全球及各地区 Top 50 与飙升热歌榜".to_string(),
                    layout: HomeSectionLayout::NewFeatureHero,
                    items: charts.iter().take(18).cloned().collect(),
                    tracks: Vec::new(),
                    more: ShelfMoreTarget::OpenContainer {
                        kind: "sp-category".to_string(),
                        id: CHARTS_PAGE_URI.to_string(),
                        title: "Spotify 排行榜".to_string(),
                    },
                },
            );
            // If guest Home had no personalized rows, show Charts right on Home!
            if home_sections.is_empty() {
                home_sections.push(HomeSection {
                    id: "sp-guest-charts".to_string(),
                    title: "Spotify 热门排行榜".to_string(),
                    subtitle: "无需登录即可浏览全球热门榜单（登录可同步个人推荐与播放完整曲目）".to_string(),
                    layout: HomeSectionLayout::HomeTopPicks,
                    items: charts.iter().take(12).cloned().collect(),
                    tracks: Vec::new(),
                    more: ShelfMoreTarget::OpenContainer {
                        kind: "sp-category".to_string(),
                        id: CHARTS_PAGE_URI.to_string(),
                        title: "Spotify 排行榜".to_string(),
                    },
                });
            }
        }
    }

    if let Ok(cats) = cats_res {
        if !cats.is_empty() {
            browse_sections.push(HomeSection {
                id: "sp-categories".to_string(),
                title: "浏览分类与流派".to_string(),
                subtitle: "按风格、心情与场景探索 Spotify 歌单".to_string(),
                layout: HomeSectionLayout::SquareShelf,
                items: cats.iter().take(24).cloned().collect(),
                tracks: Vec::new(),
                more: ShelfMoreTarget::ExpandInline,
            });
            if home_sections.len() < 2 {
                home_sections.push(HomeSection {
                    id: "sp-guest-cats".to_string(),
                    title: "探索分类与流派".to_string(),
                    subtitle: "点击进入查看精选歌单与专辑".to_string(),
                    layout: HomeSectionLayout::SquareShelf,
                    items: cats.iter().take(12).cloned().collect(),
                    tracks: Vec::new(),
                    more: ShelfMoreTarget::ExpandInline,
                });
            }
        }
    }

    if home_sections.is_empty() && browse_sections.is_empty() {
        return Err("未能从 Spotify 获取主页数据，请检查网络连接或代理设置".to_string());
    }

    let shelves: Vec<EditorialShelf> = home_sections
        .iter()
        .map(HomeSection::to_editorial_shelf)
        .collect();
    let browse_shelves: Vec<EditorialShelf> = browse_sections
        .iter()
        .map(HomeSection::to_editorial_shelf)
        .collect();

    let home_page = HomePageData {
        home_sections,
        browse_sections,
        albums: all_albums.iter().map(spotify_card_to_platform_card).collect(),
        playlists: all_playlists
            .iter()
            .map(spotify_card_to_platform_card)
            .collect(),
        songs: songs.clone(),
    };

    Ok(SpotifyHomeBundle {
        shelves,
        browse_shelves,
        playlists: all_playlists,
        albums: all_albums,
        songs,
        home_page,
    })
}

pub async fn fetch_home_page_data(cred: &str) -> Result<HomePageData, String> {
    fetch_home_bundle(cred).await.map(|b| b.home_page)
}

// ============================================================================
// Algorithmic Spotify Radio (`/inspiredby-mix/v2/seed_to_playlist`)
// ============================================================================

/// Fetches 50 algorithmic radio tracks seeded by a Spotify track or artist URI
/// (e.g. `spotify:track:<id>` or `spotify:artist:<id>`).
pub async fn fetch_radio_tracks_for_seed(
    seed_uri: &str,
    cred: &str,
) -> Result<Vec<AgentTrackInput>, String> {
    let trimmed = cred.trim();
    let explicit_opt = (!trimmed.is_empty()).then_some(trimmed);
    let uri = if seed_uri.starts_with("spotify:") {
        seed_uri.to_string()
    } else {
        format!("spotify:track:{}", strip_sp_prefix(seed_uri))
    };

    let path = format!("/inspiredby-mix/v2/seed_to_playlist/{uri}?response-format=json");
    let json = spclient_get_json(&path, false, explicit_opt).await?;
    let pl_uri = json
        .pointer("/mediaItems/0/uri")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "未找到该曲目的 Spotify 相似电台".to_string())?;

    let detail = fetch_detail("sp-playlist", uri_tail_id(pl_uri), trimmed).await?;
    if detail.tracks.is_empty() {
        return Err("Spotify 相似电台暂未返回曲目".to_string());
    }
    Ok(detail.tracks)
}

pub async fn fetch_radio_tracks(cred: &str) -> Result<Vec<AgentTrackInput>, String> {
    let trimmed = cred.trim();
    let is_logged_in = !trimmed.is_empty() || auth::has_user_session();

    if is_logged_in {
        if let Ok(saved) = fetch_user_saved_tracks(trimmed).await {
            if let Some(first) = saved.first() {
                let seed = format!("spotify:track:{}", strip_sp_prefix(&first.id));
                if let Ok(mut radio) = fetch_radio_tracks_for_seed(&seed, trimmed).await {
                    if !radio.is_empty() {
                        pseudo_shuffle_tracks(&mut radio);
                        radio.truncate(50);
                        return Ok(radio);
                    }
                }
            }
            if !saved.is_empty() {
                let mut tracks = saved;
                pseudo_shuffle_tracks(&mut tracks);
                tracks.truncate(40);
                return Ok(tracks);
            }
        }
    }

    // Guest / empty-library fallback: load Spotify Global Top 50 chart tracks.
    let charts = fetch_charts(trimmed).await?;
    if let Some(first_chart) = charts.first() {
        let det = fetch_detail("sp-playlist", &first_chart.id, trimmed).await?;
        if !det.tracks.is_empty() {
            let mut tracks = det.tracks;
            pseudo_shuffle_tracks(&mut tracks);
            tracks.truncate(40);
            return Ok(tracks);
        }
    }

    Err("未能获取 Spotify 随心听曲目，请检查网络或先登录账号".to_string())
}

// ============================================================================
// Search & Cross-Platform Track Matching (Works for Logged-in AND Guest)
// ============================================================================

pub async fn search(query: &str, cred: &str) -> Result<SpotifySearchResult, String> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return Ok(SpotifySearchResult::default());
    }
    let cred_trim = cred.trim();
    let explicit_opt = (!cred_trim.is_empty()).then_some(cred_trim);

    // Direct Spotify URL or URI resolution.
    if let Some((kind, id)) = parse_spotify_uri_or_url(trimmed) {
        if kind == "track" {
            let det = fetch_detail("sp-song", &id, cred_trim).await?;
            return Ok(SpotifySearchResult {
                songs: det.tracks.clone(),
                albums: det.related_albums.clone(),
                artists: det.related_artists.clone(),
                playlists: Vec::new(),
                direct_detail: None,
            });
        } else {
            let sp_kind = match kind.as_str() {
                "album" => "sp-album",
                "playlist" => "sp-playlist",
                "artist" => "sp-artist",
                _ => "sp-playlist",
            };
            let det = fetch_detail(sp_kind, &id, cred_trim).await?;
            return Ok(SpotifySearchResult {
                songs: det.tracks.clone(),
                albums: det.related_albums.clone(),
                artists: det.related_artists.clone(),
                playlists: Vec::new(),
                direct_detail: Some(det),
            });
        }
    }

    let track_vars = json!({
        "searchTerm": trimmed,
        "offset": 0,
        "limit": 20,
        "numberOfTopResults": 20,
        "includeAudiobooks": false,
        "includePreReleases": false,
        "includeAuthors": false
    });
    let list_vars = json!({
        "searchTerm": trimmed,
        "offset": 0,
        "limit": 12,
        "numberOfTopResults": 5,
        "includeAudiobooks": false,
        "includePreReleases": false,
        "includeAuthors": false
    });

    let (tr_res, alb_res, art_res, pl_res) = tokio::join!(
        pathfinder_query("searchTracks", track_vars, false, explicit_opt),
        pathfinder_query("searchAlbums", list_vars.clone(), false, explicit_opt),
        pathfinder_query("searchArtists", list_vars.clone(), false, explicit_opt),
        pathfinder_query("searchPlaylists", list_vars, false, explicit_opt),
    );

    if tr_res.is_err() && alb_res.is_err() && art_res.is_err() && pl_res.is_err() {
        return Err(tr_res.unwrap_err());
    }

    let songs: Vec<AgentTrackInput> = tr_res
        .ok()
        .and_then(|v| v.pointer("/searchV2/tracksV2/items").and_then(Value::as_array).cloned())
        .map(|arr| {
            arr.iter()
                .filter_map(|it| it.pointer("/item/data"))
                .filter_map(|t| parse_gql_track(t, None, None))
                .collect()
        })
        .unwrap_or_default();

    let albums: Vec<SpotifyCard> = alb_res
        .ok()
        .and_then(|v| v.pointer("/searchV2/albumsV2/items").and_then(Value::as_array).cloned())
        .map(|arr| {
            arr.iter()
                .filter_map(|it| it.get("data"))
                .filter_map(|d| parse_gql_entity_card(d, None))
                .collect()
        })
        .unwrap_or_default();

    let artists: Vec<SpotifyCard> = art_res
        .ok()
        .and_then(|v| v.pointer("/searchV2/artists/items").and_then(Value::as_array).cloned())
        .map(|arr| {
            arr.iter()
                .filter_map(|it| it.get("data"))
                .filter_map(|d| {
                    let mut copy = d.clone();
                    if let Some(obj) = copy.as_object_mut() {
                        obj.entry("__typename").or_insert_with(|| Value::String("Artist".to_string()));
                    }
                    parse_gql_entity_card(&copy, None)
                })
                .collect()
        })
        .unwrap_or_default();

    let playlists: Vec<SpotifyCard> = pl_res
        .ok()
        .and_then(|v| v.pointer("/searchV2/playlists/items").and_then(Value::as_array).cloned())
        .map(|arr| {
            arr.iter()
                .filter_map(|it| it.get("data"))
                .filter_map(|d| parse_gql_entity_card(d, None))
                .collect()
        })
        .unwrap_or_default();

    Ok(SpotifySearchResult {
        songs,
        albums,
        artists,
        playlists,
        direct_detail: None,
    })
}

/// Finds the best matching Spotify track for cross-platform playlist transfer.
pub async fn search_best_song_match(
    title: &str,
    artist: &str,
    duration_sec: f64,
    cred: &str,
) -> Option<AgentTrackInput> {
    let q = format!("{} {}", title.trim(), artist.trim());
    let trimmed_q = q.trim();
    if trimmed_q.is_empty() {
        return None;
    }
    let explicit_opt = (!cred.trim().is_empty()).then_some(cred.trim());
    let data = pathfinder_query(
        "searchTracks",
        json!({
            "searchTerm": trimmed_q,
            "offset": 0,
            "limit": 8,
            "numberOfTopResults": 8,
            "includeAudiobooks": false,
            "includePreReleases": false,
            "includeAuthors": false
        }),
        false,
        explicit_opt,
    )
    .await
    .ok()?;

    let items = data.pointer("/searchV2/tracksV2/items")?.as_array()?;
    let mut best: Option<(f32, AgentTrackInput)> = None;
    for entry in items {
        let Some(tr) = entry
            .pointer("/item/data")
            .and_then(|d| parse_gql_track(d, None, None))
        else {
            continue;
        };
        let sc = match_track_score(
            title,
            artist,
            duration_sec,
            &tr.name,
            &tr.artist_name,
            tr.duration_sec,
        );
        if sc >= 0.55 && best.as_ref().is_none_or(|(bs, _)| sc > *bs) {
            best = Some((sc, tr));
        }
    }
    best.map(|(_, tr)| tr)
}

// ============================================================================
// Rich Details (Playlist, Liked, Album, Artist, Track, Category, HomeSection)
// ============================================================================

fn parse_release_group_cards(group_node: Option<&Value>, artist_name: &str) -> Vec<SpotifyCard> {
    let Some(items) = group_node
        .and_then(|g| g.get("items"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for item in items {
        let rel = item
            .pointer("/releases/items/0")
            .unwrap_or(item);
        let uri = rel.get("uri").and_then(Value::as_str).unwrap_or_default();
        let id = uri_tail_id(uri);
        if id.is_empty() || !seen.insert(id.to_string()) {
            continue;
        }
        let Some(title) = rel
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let year = rel
            .pointer("/date/year")
            .and_then(Value::as_u64)
            .map(|y| y.to_string())
            .unwrap_or_default();
        let badge = release_type_label(rel.get("type").and_then(Value::as_str).unwrap_or("ALBUM"));
        let subtitle = match (!artist_name.is_empty(), !year.is_empty()) {
            (true, true) => format!("{artist_name} · {year}"),
            (true, false) => artist_name.to_string(),
            (false, true) => format!("{year} · {badge}"),
            (false, false) => badge.to_string(),
        };
        out.push(SpotifyCard {
            id: id.to_string(),
            kind: "sp-album".to_string(),
            title: title.to_string(),
            subtitle,
            description: if year.is_empty() {
                badge.to_string()
            } else {
                format!("{year} · {badge}")
            },
            artwork_url: pick_gql_image(rel.get("coverArt")),
            badge: Some(badge.to_string()),
            track_input: None,
        });
    }
    out
}

pub async fn fetch_detail(kind: &str, id: &str, cred: &str) -> Result<SpotifyDetail, String> {
    let trimmed_cred = cred.trim();
    let explicit_opt = (!trimmed_cred.is_empty()).then_some(trimmed_cred);
    let norm_kind = kind.trim().to_ascii_lowercase();
    let clean_id = strip_sp_prefix(id);

    if norm_kind == "sp-liked" || norm_kind == "liked" || clean_id.eq_ignore_ascii_case("liked") {
        let tracks = fetch_user_saved_tracks(trimmed_cred).await?;
        let artwork_url = tracks.first().and_then(|t| t.artwork_url.clone());
        let total = tracks.len();
        return Ok(SpotifyDetail {
            id: "liked".to_string(),
            kind: "sp-liked".to_string(),
            title: "已点赞的歌曲".to_string(),
            subtitle: format!("Spotify 喜爱歌曲 · {total} 首"),
            description: "你在 Spotify 收藏的喜爱歌曲曲库".to_string(),
            artwork_url,
            tracks,
            related_albums: Vec::new(),
            release_sections: Vec::new(),
            related_artists: Vec::new(),
            creator_name: None,
            creator_id: None,
            extra_tags: Vec::new(),
            total_track_count: Some(total),
            is_subscribed: Some(true),
        });
    }

    if clean_id.is_empty() {
        return Err("Spotify 资源 ID 为空".to_string());
    }

    match norm_kind.as_str() {
        "sp-playlist" | "playlist" => {
            let uri = format!("spotify:playlist:{clean_id}");
            let mut tracks = Vec::new();
            let mut offset = 0usize;
            let mut title = "Spotify 歌单".to_string();
            let mut owner_name = "Spotify".to_string();
            let mut owner_id: Option<String> = None;
            let mut description = String::new();
            let mut artwork_url = None;
            let mut total_reported = 0usize;
            let mut pages_fetched = 0usize;
            let mut seen_next = HashSet::new();
            let mut next_cursor = Some(format!(
                "{PATHFINDER_URL}?op=fetchPlaylist&uri={uri}&offset=0"
            ));

            while next_paginated_cursor(
                tracks.len(),
                pages_fetched,
                MAX_ALBUM_PAGES,
                next_cursor.take(),
                &mut seen_next,
            )
            .is_some()
            {
                pages_fetched += 1;
                let data = pathfinder_query(
                    "fetchPlaylist",
                    json!({
                        "uri": uri,
                        "offset": offset,
                        "limit": 100,
                        "enableWatchFeedEntrypoint": false
                    }),
                    false,
                    explicit_opt,
                )
                .await?;

                let pl = data.get("playlistV2").unwrap_or(&Value::Null);
                if pl.get("uri").and_then(Value::as_str).unwrap_or("").is_empty() {
                    if offset == 0 {
                        return Err("Spotify 歌单不存在或无权访问 (404)".to_string());
                    }
                    break;
                }
                if offset == 0 {
                    if let Some(n) = pl.get("name").and_then(Value::as_str).filter(|s| !s.trim().is_empty()) {
                        title = n.trim().to_string();
                    }
                    if let Some(o) = pl
                        .pointer("/ownerV2/data/name")
                        .or_else(|| pl.pointer("/ownerV2/data/username"))
                        .and_then(Value::as_str)
                        .filter(|s| !s.trim().is_empty())
                    {
                        owner_name = o.trim().to_string();
                    }
                    owner_id = pl
                        .pointer("/ownerV2/data/username")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string);
                    description = pl
                        .get("description")
                        .and_then(Value::as_str)
                        .map(clean_html_description)
                        .unwrap_or_default();
                    artwork_url = pick_gql_image(pl.get("images"));
                    total_reported = pl
                        .pointer("/content/totalCount")
                        .and_then(Value::as_u64)
                        .unwrap_or(0) as usize;
                }

                let items = pl
                    .pointer("/content/items")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let fetched = items.len();
                for entry in &items {
                    if let Some(tr_node) = entry.pointer("/itemV2/data") {
                        if let Some(tr) = parse_gql_track(tr_node, None, None) {
                            tracks.push(tr);
                        }
                    }
                }
                offset += fetched;
                if fetched == 0 || offset >= total_reported {
                    break;
                }
                next_cursor = Some(format!(
                    "{PATHFINDER_URL}?op=fetchPlaylist&uri={uri}&offset={offset}"
                ));
            }

            let count = total_reported.max(tracks.len());
            Ok(SpotifyDetail {
                id: clean_id.to_string(),
                kind: "sp-playlist".to_string(),
                title,
                subtitle: format!("{owner_name} · {count} 首"),
                description,
                artwork_url,
                tracks,
                related_albums: Vec::new(),
                release_sections: Vec::new(),
                related_artists: Vec::new(),
                creator_name: Some(owner_name),
                creator_id: owner_id,
                extra_tags: Vec::new(),
                total_track_count: Some(count),
                is_subscribed: None,
            })
        }
        "sp-album" | "album" => {
            let uri = format!("spotify:album:{clean_id}");
            let mut tracks = Vec::new();
            let mut offset = 0usize;
            let mut title = "Spotify 专辑".to_string();
            let mut artists = String::new();
            let mut first_artist_id: Option<String> = None;
            let mut year = String::new();
            let mut label = String::new();
            let mut artwork_url: Option<String> = None;
            let mut total_reported = 0usize;
            let mut pages_fetched = 0usize;
            let mut seen_next = HashSet::new();
            let mut next_cursor = Some(format!(
                "{PATHFINDER_URL}?op=getAlbum&uri={uri}&offset=0"
            ));

            while next_paginated_cursor(
                tracks.len(),
                pages_fetched,
                MAX_ALBUM_PAGES,
                next_cursor.take(),
                &mut seen_next,
            )
            .is_some()
            {
                pages_fetched += 1;
                let data = pathfinder_query(
                    "getAlbum",
                    json!({
                        "uri": uri,
                        "locale": "",
                        "offset": offset,
                        "limit": 50
                    }),
                    false,
                    explicit_opt,
                )
                .await?;

                let alb = data.get("albumUnion").unwrap_or(&Value::Null);
                if alb.get("uri").and_then(Value::as_str).unwrap_or("").is_empty() {
                    if offset == 0 {
                        return Err("Spotify 专辑不存在 (404)".to_string());
                    }
                    break;
                }
                if offset == 0 {
                    if let Some(n) = alb.get("name").and_then(Value::as_str).filter(|s| !s.trim().is_empty()) {
                        title = n.trim().to_string();
                    }
                    artists = extract_gql_artists(alb);
                    first_artist_id = alb
                        .pointer("/artists/items/0/uri")
                        .and_then(Value::as_str)
                        .map(|u| uri_tail_id(u).to_string())
                        .filter(|s| !s.is_empty());
                    year = alb
                        .pointer("/date/isoString")
                        .and_then(Value::as_str)
                        .and_then(|s| s.get(..10))
                        .map(str::to_string)
                        .or_else(|| {
                            alb.pointer("/date/year")
                                .and_then(Value::as_u64)
                                .map(|y| y.to_string())
                        })
                        .unwrap_or_default();
                    label = alb
                        .get("label")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .trim()
                        .to_string();
                    artwork_url = pick_gql_image(alb.get("coverArt"));
                    total_reported = alb
                        .pointer("/tracksV2/totalCount")
                        .and_then(Value::as_u64)
                        .unwrap_or(0) as usize;
                }

                let items = alb
                    .pointer("/tracksV2/items")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let fetched = items.len();
                for entry in &items {
                    if let Some(tr_node) = entry.get("track") {
                        if let Some(tr) =
                            parse_gql_track(tr_node, Some(&title), artwork_url.as_deref())
                        {
                            tracks.push(tr);
                        }
                    }
                }
                offset += fetched;
                if fetched == 0 || offset >= total_reported {
                    break;
                }
                next_cursor = Some(format!(
                    "{PATHFINDER_URL}?op=getAlbum&uri={uri}&offset={offset}"
                ));
            }

            let count = total_reported.max(tracks.len());
            let subtitle = match (!artists.is_empty(), !year.is_empty()) {
                (true, true) => format!("{artists} · {year}"),
                (true, false) => artists.clone(),
                (false, true) => year,
                (false, false) => format!("{count} 首曲目"),
            };
            let description = if !label.is_empty() {
                format!("{label} · 共 {count} 首曲目")
            } else {
                format!("共 {count} 首曲目")
            };

            Ok(SpotifyDetail {
                id: clean_id.to_string(),
                kind: "sp-album".to_string(),
                title,
                subtitle,
                description,
                artwork_url,
                tracks,
                related_albums: Vec::new(),
                release_sections: Vec::new(),
                related_artists: Vec::new(),
                creator_name: (!artists.is_empty()).then_some(artists),
                creator_id: first_artist_id,
                extra_tags: Vec::new(),
                total_track_count: Some(count),
                is_subscribed: None,
            })
        }
        "sp-artist" | "artist" => {
            let uri = format!("spotify:artist:{clean_id}");
            let data = pathfinder_query(
                "queryArtistOverview",
                json!({ "uri": uri, "locale": "" }),
                false,
                explicit_opt,
            )
            .await?;

            let artist = data.get("artistUnion").unwrap_or(&Value::Null);
            if artist
                .get("uri")
                .and_then(Value::as_str)
                .unwrap_or("")
                .is_empty()
            {
                return Err("Spotify 艺人不存在 (404)".to_string());
            }

            let title = artist
                .pointer("/profile/name")
                .and_then(Value::as_str)
                .unwrap_or("Spotify 艺人")
                .trim()
                .to_string();
            let verified = artist
                .pointer("/profile/verified")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let bio = artist
                .pointer("/profile/biography/text")
                .and_then(Value::as_str)
                .map(clean_html_description)
                .unwrap_or_default();
            let followers = artist
                .pointer("/stats/followers")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let monthly = artist
                .pointer("/stats/monthlyListeners")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let is_saved = artist.get("saved").and_then(Value::as_bool);
            let artwork_url = pick_gql_image(artist.pointer("/visuals/avatarImage"));

            let popular = parse_release_group_cards(
                artist.pointer("/discography/popularReleasesAlbums"),
                &title,
            );
            let albums =
                parse_release_group_cards(artist.pointer("/discography/albums"), &title);
            let singles =
                parse_release_group_cards(artist.pointer("/discography/singles"), &title);
            let compilations =
                parse_release_group_cards(artist.pointer("/discography/compilations"), &title);

            // Album title lookup table for topTracks (Pathfinder omits album name on topTracks).
            let mut album_titles: HashMap<String, String> = HashMap::new();
            for c in popular
                .iter()
                .chain(albums.iter())
                .chain(singles.iter())
                .chain(compilations.iter())
            {
                album_titles.insert(format!("spotify:album:{}", c.id), c.title.clone());
            }

            let mut tracks: Vec<AgentTrackInput> = artist
                .pointer("/discography/topTracks/items")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|it| it.get("track"))
                        .filter_map(|t| {
                            let alb_uri = t
                                .pointer("/albumOfTrack/uri")
                                .and_then(Value::as_str)
                                .unwrap_or_default();
                            let fb_alb = album_titles.get(alb_uri).map(String::as_str);
                            parse_gql_track(t, fb_alb, artwork_url.as_deref())
                        })
                        .collect()
                })
                .unwrap_or_default();
            for tr in &mut tracks {
                if tr.artist_name.is_empty() {
                    tr.artist_name = title.clone();
                }
            }

            let related_artists: Vec<SpotifyCard> = artist
                .pointer("/relatedContent/relatedArtists/items")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|it| {
                            let mut copy = it.clone();
                            if let Some(obj) = copy.as_object_mut() {
                                obj.entry("__typename")
                                    .or_insert_with(|| Value::String("Artist".to_string()));
                            }
                            parse_gql_entity_card(&copy, None)
                        })
                        .collect()
                })
                .unwrap_or_default();

            let mut release_sections = Vec::new();
            if !popular.is_empty() {
                release_sections.push(PlatformReleaseSection {
                    key: "popular".to_string(),
                    title: "热门发行".to_string(),
                    items: popular.iter().map(spotify_card_to_platform_card).collect(),
                });
            }
            if !albums.is_empty() {
                release_sections.push(PlatformReleaseSection {
                    key: "albums".to_string(),
                    title: "专辑".to_string(),
                    items: albums.iter().map(spotify_card_to_platform_card).collect(),
                });
            }
            if !singles.is_empty() {
                release_sections.push(PlatformReleaseSection {
                    key: "singles".to_string(),
                    title: "单曲与 EP".to_string(),
                    items: singles.iter().map(spotify_card_to_platform_card).collect(),
                });
            }
            if !compilations.is_empty() {
                release_sections.push(PlatformReleaseSection {
                    key: "compilations".to_string(),
                    title: "合辑".to_string(),
                    items: compilations
                        .iter()
                        .map(spotify_card_to_platform_card)
                        .collect(),
                });
            }
            if !related_artists.is_empty() {
                release_sections.push(PlatformReleaseSection {
                    key: "related".to_string(),
                    title: "相似艺人".to_string(),
                    items: related_artists
                        .iter()
                        .map(spotify_card_to_platform_card)
                        .collect(),
                });
            }

            let mut related_albums = Vec::new();
            let mut seen_rel = HashSet::new();
            for c in popular
                .into_iter()
                .chain(albums.into_iter())
                .chain(singles.into_iter())
            {
                if seen_rel.insert(c.id.clone()) {
                    related_albums.push(c);
                }
            }

            let mut stat_parts = Vec::new();
            if verified {
                stat_parts.push("认证艺人".to_string());
            }
            if monthly > 0 {
                stat_parts.push(format_count_zh(monthly, "月听众"));
            }
            if followers > 0 {
                stat_parts.push(format_count_zh(followers, "关注者"));
            }
            let subtitle = if stat_parts.is_empty() {
                "Spotify 艺人".to_string()
            } else {
                stat_parts.join(" · ")
            };
            let description = if !bio.is_empty() {
                bio
            } else {
                format!(
                    "热门歌曲 {} 首 · 专辑与单曲 {} 张",
                    tracks.len(),
                    related_albums.len()
                )
            };

            Ok(SpotifyDetail {
                id: clean_id.to_string(),
                kind: "sp-artist".to_string(),
                title,
                subtitle,
                description,
                artwork_url,
                tracks,
                related_albums,
                release_sections,
                related_artists,
                creator_name: None,
                creator_id: None,
                extra_tags: if verified {
                    vec!["认证艺人".to_string()]
                } else {
                    Vec::new()
                },
                total_track_count: None,
                is_subscribed: is_saved,
            })
        }
        "sp-song" | "sp-track" | "track" => {
            let uri = format!("spotify:track:{clean_id}");
            let (tr_res, rec_res, cred_res) = tokio::join!(
                pathfinder_query("getTrack", json!({ "uri": uri }), false, explicit_opt),
                pathfinder_query(
                    "internalLinkRecommenderTrack",
                    json!({ "uri": uri, "limit": 20 }),
                    false,
                    explicit_opt
                ),
                pathfinder_query(
                    "queryTrackCreditsGroupedModal",
                    json!({
                        "trackUri": uri,
                        "contributorsLimit": 30,
                        "contributorsOffset": 0
                    }),
                    false,
                    explicit_opt
                ),
            );
            let tr_data = tr_res?;
            let tu = tr_data.get("trackUnion").unwrap_or(&Value::Null);
            let primary = parse_gql_track(tu, None, None)
                .ok_or_else(|| "解析 Spotify 单曲详情失败".to_string())?;
            let plays = tu
                .get("playcount")
                .and_then(Value::as_str)
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(0);

            let mut tracks = vec![primary.clone()];
            if let Ok(rec_data) = rec_res {
                if let Some(items) = rec_data
                    .pointer("/seoRecommendedTrack/items")
                    .and_then(Value::as_array)
                {
                    for it in items {
                        if let Some(t) = it
                            .get("data")
                            .and_then(|d| parse_gql_track(d, None, None))
                        {
                            if t.id != primary.id {
                                tracks.push(t);
                            }
                        }
                    }
                }
            }

            let mut extra_tags = Vec::new();
            if plays > 0 {
                extra_tags.push(format_count_zh(plays, "次播放"));
            }
            let mut credit_summary = Vec::new();
            if let Ok(cred_data) = cred_res {
                if let Some(contribs) = cred_data
                    .pointer("/trackUnion/creditsTrait/contributors/items")
                    .and_then(Value::as_array)
                {
                    for c in contribs.iter().take(6) {
                        if let Some(name) = c.get("name").and_then(Value::as_str) {
                            let role = c
                                .pointer("/roleGroup/name")
                                .or_else(|| c.get("role"))
                                .and_then(Value::as_str)
                                .unwrap_or("");
                            if !role.is_empty() {
                                credit_summary.push(format!("{role}: {name}"));
                            } else {
                                credit_summary.push(name.to_string());
                            }
                        }
                    }
                }
            }
            let description = if !credit_summary.is_empty() {
                credit_summary.join(" · ")
            } else {
                primary.album_name.clone()
            };

            Ok(SpotifyDetail {
                id: clean_id.to_string(),
                kind: "sp-song".to_string(),
                title: primary.name.clone(),
                subtitle: primary.artist_name.clone(),
                description,
                artwork_url: primary.artwork_url.clone(),
                tracks,
                related_albums: Vec::new(),
                release_sections: Vec::new(),
                related_artists: Vec::new(),
                creator_name: Some(primary.artist_name),
                creator_id: tu
                    .pointer("/firstArtist/items/0/uri")
                    .and_then(Value::as_str)
                    .map(|u| uri_tail_id(u).to_string()),
                extra_tags,
                total_track_count: Some(1),
                is_subscribed: None,
            })
        }
        "sp-category" | "category" => {
            let page_uri = if id.starts_with("spotify:page:") {
                id.to_string()
            } else {
                format!("spotify:page:{clean_id}")
            };
            let data = pathfinder_query(
                "browsePage",
                json!({
                    "uri": page_uri,
                    "pagePagination": { "offset": 0, "limit": 10 },
                    "sectionPagination": { "offset": 0, "limit": 24 },
                    "browseEndUserIntegration": "INTEGRATION_WEB_PLAYER"
                }),
                false,
                explicit_opt,
            )
            .await?;

            let title = data
                .pointer("/browse/header/title/transformedLabel")
                .and_then(Value::as_str)
                .unwrap_or("Spotify 探索分类")
                .trim()
                .to_string();

            let mut all_cards = Vec::new();
            let mut release_sections = Vec::new();
            if let Some(sections) = data
                .pointer("/browse/sections/items")
                .and_then(Value::as_array)
            {
                for (i, sec) in sections.iter().enumerate() {
                    let stitle = sec
                        .pointer("/data/title/transformedLabel")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or("精选");
                    let items = sec
                        .pointer("/sectionItems/items")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    let cards = parse_section_cards(&items);
                    if !cards.is_empty() {
                        release_sections.push(PlatformReleaseSection {
                            key: format!("cat-{i}"),
                            title: stitle.to_string(),
                            items: cards.iter().map(spotify_card_to_platform_card).collect(),
                        });
                        all_cards.extend(cards);
                    }
                }
            }
            let artwork_url = all_cards.first().and_then(|c| c.artwork_url.clone());
            Ok(SpotifyDetail {
                id: page_uri,
                kind: "sp-category".to_string(),
                title,
                subtitle: format!("{} 个精选歌单与合辑", all_cards.len()),
                description: "点击任意歌单或专辑开始收听".to_string(),
                artwork_url,
                tracks: Vec::new(),
                related_albums: all_cards,
                release_sections,
                related_artists: Vec::new(),
                creator_name: None,
                creator_id: None,
                extra_tags: Vec::new(),
                total_track_count: None,
                is_subscribed: None,
            })
        }
        "sp-section" | "section" => {
            let sec_uri = if id.starts_with("spotify:section:") {
                id.to_string()
            } else {
                format!("spotify:section:{clean_id}")
            };
            let data = pathfinder_query(
                "homeSection",
                json!({
                    "uri": sec_uri,
                    "timeZone": local_iana_timezone(),
                    "sp_t": "",
                    "sectionItemsOffset": 0,
                    "sectionItemsLimit": 40,
                    "homeEndUserIntegration": "INTEGRATION_WEB_PLAYER",
                    "includeHomeChapterVideoCards": false,
                    "includeEpisodeContentRatingsV2": false
                }),
                false,
                explicit_opt,
            )
            .await?;

            let sec = data
                .pointer("/homeSections/sections/0")
                .unwrap_or(&Value::Null);
            let title = sec
                .pointer("/data/title/transformedLabel")
                .and_then(Value::as_str)
                .unwrap_or("推荐全部内容")
                .trim()
                .to_string();
            let items = sec
                .pointer("/sectionItems/items")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let cards = parse_section_cards(&items);
            let artwork_url = cards.first().and_then(|c| c.artwork_url.clone());

            Ok(SpotifyDetail {
                id: sec_uri,
                kind: "sp-section".to_string(),
                title,
                subtitle: format!("共 {} 项推荐", cards.len()),
                description: String::new(),
                artwork_url,
                tracks: Vec::new(),
                related_albums: cards,
                release_sections: Vec::new(),
                related_artists: Vec::new(),
                creator_name: None,
                creator_id: None,
                extra_tags: Vec::new(),
                total_track_count: None,
                is_subscribed: None,
            })
        }
        _ => Err(format!("不支持的 Spotify 详情类型: {kind}")),
    }
}

/// Unified `PlatformDetail` wrapper for `arch-ui` Phase 2C integration.
pub async fn fetch_platform_detail(
    kind: &str,
    id: &str,
    cred: &str,
) -> Result<PlatformDetail, String> {
    let det = fetch_detail(kind, id, cred).await?;
    let creator_kind = det.creator_id.as_ref().map(|_| {
        if det.kind == "sp-album" || det.kind == "sp-song" {
            "sp-artist".to_string()
        } else {
            "sp-user".to_string()
        }
    });
    Ok(PlatformDetail {
        id: det.id,
        kind: det.kind,
        title: det.title,
        subtitle: det.subtitle,
        description: det.description,
        artwork_url: det.artwork_url,
        motion_video_url: None,
        tracks: det.tracks,
        related_cards: det
            .related_albums
            .iter()
            .map(spotify_card_to_platform_card)
            .collect(),
        release_sections: det.release_sections,
        creator_name: det.creator_name,
        creator_id: det.creator_id,
        creator_kind,
        extra_tags: det.extra_tags,
        initial_track_index: None,
        total_track_count: det.total_track_count,
        is_subscribed: det.is_subscribed,
    })
}

// ============================================================================
// Library & Playlist Write Mutations (Pathfinder + `spclient /playlist/v2`)
// ============================================================================

/// Saves or removes a Spotify track, album, or artist (`spotify:<kind>:<id>`) in the user's library.
pub async fn set_saved(uri: &str, saved: bool, cred: &str) -> Result<(), String> {
    let explicit_opt = (!cred.trim().is_empty()).then_some(cred.trim());
    let op = if saved {
        "addToLibrary"
    } else {
        "removeFromLibrary"
    };
    let _ = pathfinder_query(
        op,
        json!({ "libraryItemUris": [uri.trim()] }),
        true,
        explicit_opt,
    )
    .await?;
    Ok(())
}

/// Likes or unlikes a Spotify track (`sp:<id>` or raw base62 ID).
pub async fn set_track_liked(track_id: &str, liked: bool, cred: &str) -> Result<(), String> {
    let cid = strip_sp_prefix(track_id);
    if cid.is_empty() {
        return Err("无效的 Spotify 歌曲 ID".to_string());
    }
    set_saved(&format!("spotify:track:{cid}"), liked, cred).await
}

/// Adds one or more Spotify tracks to the end of a playlist via Pathfinder `addToPlaylist`.
pub async fn add_to_playlist(
    playlist_id: &str,
    track_ids: &[String],
    cred: &str,
) -> Result<(), String> {
    let explicit_opt = (!cred.trim().is_empty()).then_some(cred.trim());
    let pid = strip_sp_prefix(playlist_id);
    if pid.is_empty() {
        return Err("无效的 Spotify 歌单 ID".to_string());
    }
    let uris: Vec<String> = track_ids
        .iter()
        .map(|id| strip_sp_prefix(id))
        .filter(|s| !s.is_empty())
        .map(|cid| format!("spotify:track:{cid}"))
        .collect();
    if uris.is_empty() {
        return Err("待添加的 Spotify 曲目列表为空".to_string());
    }
    let _ = pathfinder_query(
        "addToPlaylist",
        json!({
            "playlistUri": format!("spotify:playlist:{pid}"),
            "playlistItemUris": uris,
            "interactionId": Value::Null,
            "newPosition": {
                "moveType": "BOTTOM_OF_PLAYLIST",
                "fromUid": Value::Null
            }
        }),
        true,
        explicit_opt,
    )
    .await?;
    Ok(())
}

/// Removes playlist items by their Spotify item `uid`s via Pathfinder `removeFromPlaylist`.
pub async fn remove_from_playlist(
    playlist_id: &str,
    uids: &[String],
    cred: &str,
) -> Result<(), String> {
    let explicit_opt = (!cred.trim().is_empty()).then_some(cred.trim());
    let pid = strip_sp_prefix(playlist_id);
    if pid.is_empty() || uids.is_empty() {
        return Err("无效的 Spotify 歌单 ID 或条目 UID".to_string());
    }
    let _ = pathfinder_query(
        "removeFromPlaylist",
        json!({
            "playlistUri": format!("spotify:playlist:{pid}"),
            "uids": uids
        }),
        true,
        explicit_opt,
    )
    .await?;
    Ok(())
}

/// Creates a new Spotify playlist and adds it to the signed-in user's rootlist.
pub async fn create_playlist(name: &str, cred: &str) -> Result<SpotifyCard, String> {
    let clean_name = name.trim();
    if clean_name.is_empty() {
        return Err("歌单名称不能为空".to_string());
    }
    let trimmed_cred = cred.trim();
    let explicit_opt = (!trimmed_cred.is_empty()).then_some(trimmed_cred);
    let username = match cached_account_user_id() {
        Some(u) => u,
        None => verify_account(trimmed_cred).await?.user_id,
    };

    let created = spclient_post_json(
        "/playlist/v2/playlist",
        json!({
            "ops": [{
                "kind": "UPDATE_LIST_ATTRIBUTES",
                "updateListAttributes": {
                    "newAttributes": { "values": { "name": clean_name } }
                }
            }]
        }),
        explicit_opt,
    )
    .await?;

    let pl_uri = created
        .get("uri")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "创建 Spotify 歌单失败：响应缺少 URI".to_string())?;

    let rootlist_path = format!(
        "/playlist/v2/user/{}/rootlist/changes",
        encode_path_segment(&username)
    );
    let _ = spclient_post_json(
        &rootlist_path,
        json!({
            "deltas": [{
                "ops": [{
                    "kind": "ADD",
                    "add": {
                        "addFirst": true,
                        "items": [{
                            "uri": pl_uri,
                            "attributes": { "timestamp": now_unix_ms_u64().to_string() }
                        }]
                    }
                }],
                "info": { "source": { "client": "WEBPLAYER" } }
            }]
        }),
        explicit_opt,
    )
    .await?;

    Ok(SpotifyCard {
        id: uri_tail_id(pl_uri).to_string(),
        kind: "sp-playlist".to_string(),
        title: clean_name.to_string(),
        subtitle: format!("{username} · 0 首"),
        description: String::new(),
        artwork_url: None,
        badge: Some("歌单".to_string()),
        track_input: None,
    })
}

// ============================================================================
// Official Spotify Synced Lyrics (`spclient /color-lyrics/v2`)
// ============================================================================

/// Pure parser turning Spotify `color-lyrics/v2` JSON into AM-Light's `ParsedLyrics`.
pub fn parse_spotify_color_lyrics_json(val: &Value) -> Option<ParsedLyrics> {
    let lyrics = val.get("lyrics")?;
    let sync_type = lyrics
        .get("syncType")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if sync_type != "LINE_SYNCED" && sync_type != "SYLLABLE_SYNCED" {
        return None;
    }
    let lines = lyrics.get("lines")?.as_array()?;
    if lines.is_empty() {
        return None;
    }

    let mut lrc = String::with_capacity(lines.len() * 48);
    let mut non_empty = 0usize;
    for line in lines {
        let start_ms: i64 = match line.get("startTimeMs") {
            Some(Value::String(s)) => match s.trim().parse::<i64>() {
                Ok(v) => v,
                Err(_) => continue,
            },
            Some(Value::Number(n)) => match n.as_i64() {
                Some(v) => v,
                None => continue,
            },
            _ => continue,
        };
        if start_ms < 0 {
            continue;
        }
        let raw_words = line
            .get("words")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim();
        let text = if raw_words == "♪" || raw_words == "♫" {
            ""
        } else {
            raw_words
        };
        if !text.is_empty() {
            non_empty += 1;
        }
        let mins = start_ms / 60_000;
        let secs = (start_ms / 1000) % 60;
        let cs = (start_ms % 1000) / 10;
        lrc.push_str(&format!("[{mins:02}:{secs:02}.{cs:02}]{text}\n"));
    }
    if non_empty == 0 {
        return None;
    }
    crate::lyrics::parse_lrc_lyrics(&lrc, None, "Spotify 官方歌词")
}

/// Fetches official Spotify synced lyrics for a track ID (`sp:<id>` or base62 ID).
/// Works with either user identity or guest identity.
pub async fn fetch_lyrics_by_id(track_id: &str) -> Option<ParsedLyrics> {
    let cid = strip_sp_prefix(track_id);
    if cid.is_empty() {
        return None;
    }
    let path = format!("/color-lyrics/v2/track/{cid}?format=json&vocalRemoval=false&market=from_token");
    let json = spclient_get_json(&path, false, None).await.ok()?;
    parse_spotify_color_lyrics_json(&json)
}

// ============================================================================
// Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_spotify_uri_and_url_variants() {
        assert_eq!(
            parse_spotify_uri_or_url(
                "https://open.spotify.com/track/4cOdK2wGLETKBW3PvgPWqT?si=12345"
            ),
            Some(("track".to_string(), "4cOdK2wGLETKBW3PvgPWqT".to_string()))
        );
        assert_eq!(
            parse_spotify_uri_or_url(
                "https://open.spotify.com/intl-zh/album/1DFixLWuPkv3KT3TnV35m3"
            ),
            Some(("album".to_string(), "1DFixLWuPkv3KT3TnV35m3".to_string()))
        );
        assert_eq!(
            parse_spotify_uri_or_url(
                "https://open.spotify.com/user/spotify/playlist/37i9dQZF1DXcBWIGoYBM5M?si=xyz"
            ),
            Some((
                "playlist".to_string(),
                "37i9dQZF1DXcBWIGoYBM5M".to_string()
            ))
        );
        assert_eq!(
            parse_spotify_uri_or_url("https://play.spotify.com/artist/0OdUWJ0sBjDrqHygGUXeCF"),
            Some(("artist".to_string(), "0OdUWJ0sBjDrqHygGUXeCF".to_string()))
        );
        assert_eq!(
            parse_spotify_uri_or_url("spotify:track:4cOdK2wGLETKBW3PvgPWqT"),
            Some(("track".to_string(), "4cOdK2wGLETKBW3PvgPWqT".to_string()))
        );
        assert_eq!(
            parse_spotify_uri_or_url("spotify:user:someone:playlist:37i9dQZF1DXcBWIGoYBM5M"),
            Some((
                "playlist".to_string(),
                "37i9dQZF1DXcBWIGoYBM5M".to_string()
            ))
        );
        assert_eq!(parse_spotify_uri_or_url("Daft Punk Get Lucky"), None);
        assert_eq!(parse_spotify_uri_or_url(""), None);
    }

    #[test]
    fn strip_sp_prefix_and_image_normalizer() {
        assert_eq!(
            strip_sp_prefix("sp:4cOdK2wGLETKBW3PvgPWqT"),
            "4cOdK2wGLETKBW3PvgPWqT"
        );
        assert_eq!(strip_sp_prefix("sp-song:abc123456789"), "abc123456789");
        assert_eq!(
            strip_sp_prefix("spotify:playlist:37i9dQZF1DXcBWIGoYBM5M"),
            "37i9dQZF1DXcBWIGoYBM5M"
        );
        assert_eq!(
            normalize_spotify_image_url("spotify:image:ab67616d0000b2731234"),
            Some("https://i.scdn.co/image/ab67616d0000b2731234".to_string())
        );
        assert_eq!(
            normalize_spotify_image_url("spotify:mosaic:aa:bb:cc:dd"),
            Some("https://mosaic.scdn.co/640/aabbccdd".to_string())
        );
    }

    #[test]
    fn ops_registry_has_all_core_hashes_and_parses_bundle_js() {
        for op in [
            "profileAttributes",
            "home",
            "browseAll",
            "browsePage",
            "libraryV3",
            "fetchLibraryTracks",
            "fetchPlaylist",
            "getAlbum",
            "getTrack",
            "queryArtistOverview",
            "queryArtistDiscographyAlbums",
            "searchTracks",
            "searchAlbums",
            "searchArtists",
            "searchPlaylists",
            "fetchEntitiesForRecentlyPlayed",
            "addToLibrary",
            "addToPlaylist",
        ] {
            let h = get_persisted_query_hash(op).expect("baseline hash present");
            assert!(HEX64_RE.is_match(&h), "invalid hash for {op}: {h}");
        }
        // Operations without statically pinned hashes remain registered for live chunk scraping.
        for dynamic_op in [
            "homeSection",
            "removeFromLibrary",
            "removeFromPlaylist",
            "queryArtistDiscographySingles",
            "queryArtistDiscographyCompilations",
        ] {
            assert!(
                is_known_pathfinder_op(dynamic_op),
                "dynamic op {dynamic_op} must be registered"
            );
        }

        let fake_js = r#"foo("home","query","aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"),bar("addToLibrary","mutation","bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb")"#;
        let mut out = HashMap::new();
        extract_ops_from_js(fake_js, &mut out);
        assert_eq!(
            out.get("home").map(String::as_str),
            Some("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
        );
        assert_eq!(
            out.get("addToLibrary").map(String::as_str),
            Some("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb")
        );

        let chunk_js = r#"n.u=e=>""+(({12:"xpui-routes-search"})[e]||e)+"."+({12:"deadbeef",99:"cafebabe"})[e]+".js""#;
        let urls = extract_webpack_chunk_urls(
            chunk_js,
            "https://open.spotifycdn.com/cdn/build/web-player/web-player.12345678.js",
        );
        assert!(urls.contains(&"https://open.spotifycdn.com/cdn/build/web-player/xpui-routes-search.deadbeef.js".to_string()));
        assert!(urls.contains(&"https://open.spotifycdn.com/cdn/build/web-player/99.cafebabe.js".to_string()));
    }

    #[test]
    fn parse_pathfinder_track_and_entities() {
        let gql_track = json!({
            "__typename": "Track",
            "uri": "spotify:track:4cOdK2wGLETKBW3PvgPWqT",
            "name": "Never Gonna Give You Up",
            "duration": { "totalMilliseconds": 213573 },
            "artists": { "items": [{ "uri": "spotify:artist:0gxyHStUsqpMadRV0Di1Qt", "profile": { "name": "Rick Astley" } }] },
            "albumOfTrack": {
                "uri": "spotify:album:5Z9iiGl2FcIfa3BMiv6OIw",
                "name": "Whenever You Need Somebody",
                "coverArt": {
                    "sources": [
                        { "url": "https://i.scdn.co/image/small", "width": 64 },
                        { "url": "https://i.scdn.co/image/med", "width": 300 },
                        { "url": "https://i.scdn.co/image/big", "width": 640 }
                    ]
                }
            }
        });
        let tr = parse_gql_track(&gql_track, None, None).expect("gql track parsed");
        assert_eq!(tr.id, "sp:4cOdK2wGLETKBW3PvgPWqT");
        assert_eq!(tr.catalog_id.as_deref(), Some("4cOdK2wGLETKBW3PvgPWqT"));
        assert_eq!(tr.artist_name, "Rick Astley");
        assert_eq!(tr.album_name, "Whenever You Need Somebody");
        assert!((tr.duration_sec - 213.573).abs() < 0.01);
        assert_eq!(
            tr.artwork_url.as_deref(),
            Some("https://i.scdn.co/image/big")
        );

        let ep = json!({
            "__typename": "Episode",
            "uri": "spotify:episode:1234567890",
            "name": "Podcast Ep"
        });
        assert!(parse_gql_track(&ep, None, None).is_none());

        let playlist_entity = json!({
            "__typename": "Playlist",
            "uri": "spotify:playlist:37i9dQZF1DXcBWIGoYBM5M",
            "name": "Today's Top Hits",
            "description": "Best <a href=\"x\">pop</a> &amp; dance",
            "ownerV2": { "data": { "name": "Spotify", "username": "spotify" } },
            "content": { "totalCount": 50 },
            "images": { "items": [{ "sources": [{ "url": "https://i.scdn.co/image/tth", "width": 640 }] }] }
        });
        let pc = parse_gql_entity_card(&playlist_entity, None).expect("playlist card");
        assert_eq!(pc.kind, "sp-playlist");
        assert_eq!(pc.id, "37i9dQZF1DXcBWIGoYBM5M");
        assert_eq!(pc.description, "Best pop & dance");
        assert_eq!(pc.subtitle, "Spotify · 50 首");

        let cat_entity = json!({
            "__typename": "BrowseSectionContainer",
            "data": {
                "cardRepresentation": {
                    "title": { "transformedLabel": "Pop" },
                    "artwork": { "sources": [{ "url": "https://t.scdn.co/images/pop.jpg", "width": 300 }] }
                }
            }
        });
        let cc = parse_gql_entity_card(&cat_entity, Some("spotify:page:0JQ5DAqbMKFEC4WFtoNRpw"))
            .expect("category card");
        assert_eq!(cc.kind, "sp-category");
        assert_eq!(cc.title, "Pop");
    }

    #[test]
    fn parse_spotify_color_lyrics_synced_and_rejects_unsynced() {
        let synced = json!({
            "lyrics": {
                "syncType": "LINE_SYNCED",
                "lines": [
                    { "startTimeMs": "12340", "words": "We're no strangers to love" },
                    { "startTimeMs": "16500", "words": "♪" },
                    { "startTimeMs": "18250", "words": "You know the rules and so do I" }
                ]
            }
        });
        let parsed = parse_spotify_color_lyrics_json(&synced).expect("synced lyrics parsed");
        assert_eq!(parsed.source_name, "Spotify 官方歌词");
        assert!(parsed.lines.len() >= 2);
        assert_eq!(parsed.lines[0].text, "We're no strangers to love");
        assert!((parsed.lines[0].start_sec - 12.34).abs() < 0.05);

        let unsynced = json!({
            "lyrics": {
                "syncType": "UNSYNCED",
                "lines": [{ "startTimeMs": "0", "words": "Plain lyrics" }]
            }
        });
        assert!(parse_spotify_color_lyrics_json(&unsynced).is_none());
    }

    #[test]
    fn ops_registry_failure_backoff_is_short_and_success_cooldown_is_long() {
        let mut reg = OpsRegistry {
            hashes: baseline_pathfinder_hashes(),
            loaded_disk: true,
            next_refresh_allowed_at: None,
        };
        let t0 = Instant::now();
        assert!(reg.can_refresh_at(t0));

        // Transient failure applies short 15s backoff, NOT 600s lockout.
        reg.record_refresh_outcome(t0, false);
        assert!(!reg.can_refresh_at(t0 + Duration::from_secs(5)));
        assert!(reg.can_refresh_at(t0 + Duration::from_secs(HASH_REFRESH_FAILURE_BACKOFF_SECS)));

        // Completed scrape applies full 600s cooldown.
        reg.record_refresh_outcome(t0, true);
        assert!(!reg.can_refresh_at(t0 + Duration::from_secs(HASH_REFRESH_COOLDOWN_SECS - 1)));
        assert!(reg.can_refresh_at(t0 + Duration::from_secs(HASH_REFRESH_COOLDOWN_SECS)));
    }

    #[test]
    fn parse_spotify_color_lyrics_skips_malformed_timestamps() {
        let mixed = json!({
            "lyrics": {
                "syncType": "LINE_SYNCED",
                "lines": [
                    { "startTimeMs": "not-a-number", "words": "Bad string ts" },
                    { "startTimeMs": 12.5, "words": "Non-integer float ts" },
                    { "startTimeMs": "-50", "words": "Negative ts" },
                    { "startTimeMs": "15000", "words": "Valid line one" },
                    { "startTimeMs": 22500, "words": "Valid line two" }
                ]
            }
        });
        let parsed =
            parse_spotify_color_lyrics_json(&mixed).expect("valid lines survive malformed rows");
        assert_eq!(parsed.lines.len(), 2);
        assert_eq!(parsed.lines[0].text, "Valid line one");
        assert_eq!(parsed.lines[1].text, "Valid line two");
    }

    #[test]
    fn http_error_messages_are_clear_chinese() {
        let e401 = map_spotify_http_error(401, "", None);
        assert!(e401.contains("过期") || e401.contains("登录"));
        let e429 = map_spotify_http_error(429, "", Some("12"));
        assert!(e429.contains("429") && e429.contains("12"));
    }

    #[test]
    fn album_pagination_caps_at_max_pages_and_breaks_self_referencing_cursor() {
        assert_eq!(MAX_ALBUM_PAGES, 40);

        // 1. Self-referencing `next` cursor stops immediately on the second iteration
        let mut seen = HashSet::new();
        let cyclic = "https://api.spotify.com/v1/albums/abc/tracks?offset=50";
        let first = next_paginated_cursor(0, 0, MAX_ALBUM_PAGES, Some(cyclic.to_string()), &mut seen);
        assert_eq!(first.as_deref(), Some(cyclic));
        let second = next_paginated_cursor(0, 1, MAX_ALBUM_PAGES, Some(cyclic.to_string()), &mut seen);
        assert!(second.is_none(), "self-referencing cursor must break immediately");

        // 2. Distinct cursors stop strictly at MAX_ALBUM_PAGES (40) even if tracks_len stays 0
        let mut seen_many = HashSet::new();
        let mut count = 0usize;
        for page in 0..100 {
            let url = format!("https://api.spotify.com/v1/albums/abc/tracks?offset={page}");
            if next_paginated_cursor(0, count, MAX_ALBUM_PAGES, Some(url), &mut seen_many).is_none()
            {
                break;
            }
            count += 1;
        }
        assert_eq!(count, MAX_ALBUM_PAGES);

        // 3. Non-HTTPS cursors are rejected
        let mut seen_http = HashSet::new();
        assert!(next_paginated_cursor(
            0,
            0,
            MAX_ALBUM_PAGES,
            Some("http://api.spotify.com/v1/albums/abc/tracks?offset=50".to_string()),
            &mut seen_http
        )
        .is_none());
    }

    #[test]
    fn baseline_pathfinder_hashes_have_zero_cross_op_collisions_and_stale_errors_detected() {
        let base = baseline_pathfinder_hashes();
        assert_ne!(base.get("removeFromLibrary"), base.get("addToLibrary"));
        assert_ne!(base.get("removeFromPlaylist"), base.get("addToPlaylist"));
        assert_ne!(base.get("homeSection"), base.get("home"));
        assert_ne!(
            base.get("queryArtistDiscographySingles"),
            base.get("queryArtistDiscographyAlbums")
        );
        assert_ne!(
            base.get("queryArtistDiscographyCompilations"),
            base.get("queryArtistDiscographyAlbums")
        );

        let mut seen_hashes: HashMap<&str, &str> = HashMap::new();
        for (op, hash) in &base {
            if hash.is_empty() {
                continue;
            }
            assert!(HEX64_RE.is_match(hash), "invalid baseline hash for {op}");
            if let Some(prev_op) = seen_hashes.insert(hash.as_str(), op.as_str()) {
                panic!("cross-op hash collision between {prev_op} and {op}: {hash}");
            }
        }

        assert!(is_stale_pathfinder_graphql_error(&[
            json!({ "message": "PersistedQueryNotFound" })
        ]));
        assert!(is_stale_pathfinder_graphql_error(&[
            json!({ "message": "failed", "extensions": { "code": "PERSISTED_QUERY_NOT_FOUND" } })
        ]));
        assert!(is_stale_pathfinder_graphql_error(&[
            json!({ "message": "Unknown operation name: removeFromLibrary" })
        ]));
        assert!(!is_stale_pathfinder_graphql_error(&[
            json!({ "message": "Unauthorized", "extensions": { "code": "UNAUTHENTICATED" } })
        ]));
    }

    #[test]
    fn extract_home_saved_tracks_merges_track_underscore_uri_and_populates_liked_art() {
        let saved_data = json!({
            "me": {
                "library": {
                    "tracks": {
                        "items": [
                            {
                                "track": {
                                    "_uri": "spotify:track:4cOdK2wGLETKBW3PvgPWqT",
                                    "data": {
                                        "__typename": "Track",
                                        "name": "Never Gonna Give You Up",
                                        "duration": { "totalMilliseconds": 213573 },
                                        "artists": {
                                            "items": [{ "profile": { "name": "Rick Astley" } }]
                                        },
                                        "albumOfTrack": {
                                            "name": "Whenever You Need Somebody",
                                            "coverArt": {
                                                "sources": [
                                                    { "url": "https://i.scdn.co/image/liked640", "width": 640 }
                                                ]
                                            }
                                        }
                                    }
                                }
                            }
                        ]
                    }
                }
            }
        });
        let (songs, liked_art) = extract_home_saved_tracks(&saved_data);
        assert_eq!(songs.len(), 1);
        assert_eq!(songs[0].id, "sp:4cOdK2wGLETKBW3PvgPWqT");
        assert_eq!(songs[0].catalog_id.as_deref(), Some("4cOdK2wGLETKBW3PvgPWqT"));
        assert_eq!(songs[0].name, "Never Gonna Give You Up");
        assert_eq!(liked_art.as_deref(), Some("https://i.scdn.co/image/liked640"));
    }
}
