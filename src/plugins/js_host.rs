//! Resident QuickJS 5-in-1 script plugin host (Phase 2a).
//!
//! Architecture & isolation guarantees:
//! - A **single lazy resident OS thread** named `"amlight-qjs-host"` (4 MiB stack) owns every
//!   QuickJS `Runtime` and `Context` in the process — both registered 5-in-1 script plugins and
//!   ephemeral `custom_sources` (LX Music / MusicFree / SimpleJs) scripts.
//! - Each plugin and each cached custom-source script runs inside its **own** `(Runtime, Context)`
//!   with a strict `32 MiB` heap limit (`JS_MEMORY_LIMIT_BYTES`) and `512 KiB` stack limit
//!   (`JS_MAX_STACK_BYTES`), so one plugin's OOM or infinite loop can never poison another.
//! - A fast step-counted monotonic deadline interrupt handler checks `Instant::now()` only once
//!   every 64 QuickJS polls (`count & 0x3F == 0`) while aborting tight loops promptly; `0` means
//!   no active deadline. Any slot that hits timeout or OOM is immediately evicted (freeing its
//!   entire QuickJS heap) and recreated cleanly on the next call.
//! - Registered plugins receive only a frozen, controlled `am.*` host object (`am.plugin`,
//!   `am.fetch` with strict `allow_hosts` whitelist and redirect verification, pure-Rust
//!   `am.crypto`, plugin-scoped `am.storage`, plugin-scoped DPAPI `am.secrets`, read-only
//!   `am.config`, `am.log`, and `am.register`) — zero `fs`, `process`, `child_process`, `os`,
//!   or arbitrary `require`.

use crate::am_agent::AgentTrackInput;
use crate::backends::{
    BackendAuthInput, BackendAuthStatus, BackendCapabilities, BackendFetchContext, BackendId,
    BoxFuture, HomePageData, HomeSection, HomeSectionLayout, MusicBackend, PlayHistoryBundle,
    PlaybackBackend, PlatformCard, PlatformDetail, PlatformSearchResult, ResolvedAudioStream,
    ShelfMoreTarget, StreamResolveRequest, TrackRecord, TransportControlRequest,
};
use crate::custom_sources::js_runtime::{
    aes128_decrypt_bytes, aes128_encrypt_bytes, execute_bridged_http_with_policy,
    extract_js_error, hmac_sha256_hex, install_rust_bridges, settle_js_value_to_json,
    validate_http_url, JS_BOOTSTRAP_SHIM, JS_HTTP_RUNTIME,
};
use crate::plugins::discovery::is_reparse_point;
use crate::plugins::secret_store::{
    atomic_write_bytes, ensure_not_prod_appdata_in_sandbox, read_bounded_utf8_file,
};
use crate::plugins::{
    PluginConfigStore, PluginId, PluginKind, PluginManifest, PluginRegistry, SecretStore,
};
use crate::smtc::SmtcState;
use crate::theme::Color;
use base64::Engine as _;
use once_cell::sync::Lazy;
use rquickjs::context::EvalOptions;
use rquickjs::{Context, Ctx, Exception, Function, Object, Persistent, Promise, Runtime, Value};
use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::net::{Ipv4Addr, Ipv6Addr};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Sender, SyncSender};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Hard per-plugin QuickJS heap limit (`32 MiB`).
pub const JS_MEMORY_LIMIT_BYTES: usize = crate::custom_sources::js_runtime::JS_MEMORY_LIMIT_BYTES;
/// Hard per-plugin QuickJS call stack limit (`512 KiB`).
pub const JS_MAX_STACK_BYTES: usize = crate::custom_sources::js_runtime::JS_MAX_STACK_BYTES;
/// Wall-clock deadline for hot/interactive hooks (`lyrics_transform`, `extension_hooks`, menus).
pub const HOT_HOOK_TIMEOUT: Duration = Duration::from_millis(50);
/// Wall-clock deadline for network-capable hooks (`music_source`, `lyrics_source`, `comment_source`,
/// menu/settings actions).
pub const NETWORK_HOOK_TIMEOUT: Duration = Duration::from_secs(10);
/// Maximum script source size loaded by the plugin host (`2 MiB`).
pub const MAX_PLUGIN_SCRIPT_BYTES: usize = 2 * 1024 * 1024;
/// Maximum serialized JSON size for per-plugin `am.storage` (`4 MiB`).
pub const MAX_PLUGIN_STORAGE_BYTES: usize = 4 * 1024 * 1024;
/// Maximum number of cached ephemeral `custom_sources` `(Runtime, Context)` slots (LRU-evicted).
pub const EPHEMERAL_SLOT_CAP: usize = 16;

const WORKER_STACK_BYTES: usize = 4 * 1024 * 1024;
const INIT_HOOK_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_LOG_MESSAGE_BYTES: usize = 2048;

static MONOTONIC_EPOCH: Lazy<Instant> = Lazy::new(Instant::now);
static NEXT_HOST_ID: AtomicU64 = AtomicU64::new(1);
static LAST_CUSTOM_SOURCE_TID: AtomicU64 = AtomicU64::new(0);
static LAST_PLUGIN_HOOK_TID: AtomicU64 = AtomicU64::new(0);

#[inline]
fn now_epoch_ns() -> u64 {
    let nanos = Instant::now()
        .saturating_duration_since(*MONOTONIC_EPOCH)
        .as_nanos();
    let clamped = nanos.min(u64::MAX as u128) as u64;
    // Reserve `0` strictly for "no active deadline".
    clamped.max(1)
}

#[cfg(target_os = "windows")]
#[inline]
fn current_os_thread_id() -> u64 {
    // SAFETY: `GetCurrentThreadId` has no preconditions and is always safe to call.
    unsafe { u64::from(windows::Win32::System::Threading::GetCurrentThreadId()) }
}

#[cfg(not(target_os = "windows"))]
#[inline]
fn current_os_thread_id() -> u64 {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    let mut h = DefaultHasher::new();
    std::thread::current().id().hash(&mut h);
    h.finish()
}

/// Shared per-slot atomic state controlling deadline interrupts and per-call HTTP budgets.
pub(crate) struct CallGuardState {
    /// Monotonic nanoseconds since [`MONOTONIC_EPOCH`]; `0` = no active deadline.
    pub(crate) deadline_ns: AtomicU64,
    /// Step counter so the interrupt handler reads `Instant::now()` only when `count & 0x3F == 0`.
    pub(crate) poll_count: AtomicU32,
    /// Set to `true` by the interrupt handler when `deadline_ns` expires.
    pub(crate) timed_out: AtomicBool,
    /// Outbound HTTP request count for the current call (reset to `0` before every call).
    pub(crate) http_requests: AtomicUsize,
}

impl CallGuardState {
    fn new() -> Self {
        Self {
            deadline_ns: AtomicU64::new(0),
            poll_count: AtomicU32::new(0),
            timed_out: AtomicBool::new(false),
            http_requests: AtomicUsize::new(0),
        }
    }

    fn arm(&self, timeout: Duration) -> ActiveCallGuard<'_> {
        let now = now_epoch_ns();
        let timeout_ns = timeout.as_nanos().min(u64::MAX as u128) as u64;
        let deadline = now.saturating_add(timeout_ns.max(1)).max(1);
        self.timed_out.store(false, Ordering::Release);
        self.poll_count.store(0, Ordering::Release);
        self.http_requests.store(0, Ordering::Release);
        self.deadline_ns.store(deadline, Ordering::Release);
        ActiveCallGuard { state: self }
    }

    pub(crate) fn remaining_or(&self, fallback: Duration) -> Duration {
        let dl = self.deadline_ns.load(Ordering::Acquire);
        if dl == 0 {
            return fallback;
        }
        let now = now_epoch_ns();
        if now >= dl {
            Duration::ZERO
        } else {
            Duration::from_nanos(dl - now)
        }
    }
}

struct ActiveCallGuard<'a> {
    state: &'a CallGuardState,
}

impl Drop for ActiveCallGuard<'_> {
    fn drop(&mut self) {
        self.state.deadline_ns.store(0, Ordering::Release);
    }
}

fn install_interrupt_handler(rt: &Runtime, guard: &Arc<CallGuardState>) {
    let g = Arc::clone(guard);
    rt.set_interrupt_handler(Some(Box::new(move || {
        let dl = g.deadline_ns.load(Ordering::Relaxed);
        if dl == 0 {
            return false;
        }
        let c = g.poll_count.fetch_add(1, Ordering::Relaxed);
        if (c & 0x3F) != 0 {
            return false;
        }
        if now_epoch_ns() >= dl {
            g.timed_out.store(true, Ordering::Release);
            true
        } else {
            false
        }
    })));
}

fn is_poisoning_error(timed_out: bool, err: Option<&rquickjs::Error>, msg: &str) -> bool {
    if timed_out {
        return true;
    }
    if matches!(err, Some(rquickjs::Error::Allocation)) {
        return true;
    }
    let low = msg.to_ascii_lowercase();
    low.contains("out of memory")
        || low.contains("interrupted")
        || low.contains("stack overflow")
        || low.contains("maximum call stack")
        || low.contains("allocation")
        || msg.contains("超时")
        || msg.contains("被中断")
        || msg.contains("内存超出")
        || msg.contains("内存溢出")
}

// ============================================================================
// Strict `allow_hosts` Hostname Matcher
// ============================================================================

#[derive(Debug, PartialEq, Eq)]
enum AllowHostPattern {
    ExactDomain(String),
    /// Lowercase suffix after `"*."`, without trailing dot.
    WildcardDomain(String),
    Ipv4(Ipv4Addr),
    Ipv6(Ipv6Addr),
}

fn parse_allow_pattern(raw: &str) -> Option<(AllowHostPattern, Option<u16>)> {
    let s = raw.trim();
    if s.is_empty()
        || s.bytes()
            .any(|b| b.is_ascii_whitespace() || matches!(b, b'/' | b'\\' | b'@' | b'?' | b'#'))
    {
        return None;
    }

    // Bracketed IPv6, with optional `:port` (e.g. `[::1]` or `[::1]:8080`).
    if let Some(rest) = s.strip_prefix('[') {
        let (inside, after) = rest.split_once(']')?;
        let port = if after.is_empty() {
            None
        } else {
            let p = after.strip_prefix(':')?;
            if p.is_empty() {
                return None;
            }
            Some(p.parse::<u16>().ok()?)
        };
        let v6 = inside.parse::<Ipv6Addr>().ok()?;
        return Some((AllowHostPattern::Ipv6(v6), port));
    }

    // Bare unbracketed IPv6 literal (e.g. `::1`).
    if s.bytes().filter(|&b| b == b':').count() >= 2 {
        let v6 = s.parse::<Ipv6Addr>().ok()?;
        return Some((AllowHostPattern::Ipv6(v6), None));
    }

    // Domain or IPv4, optionally followed by `:port`.
    let (host_part, port) = if let Some((h, p)) = s.split_once(':') {
        if p.is_empty() {
            return None;
        }
        (h, Some(p.parse::<u16>().ok()?))
    } else {
        (s, None)
    };

    let host_clean = host_part.trim_end_matches('.');
    if host_clean.is_empty() || host_clean.starts_with('.') || host_clean.contains("..") {
        return None;
    }

    if let Some(base) = host_clean.strip_prefix("*.") {
        if base.is_empty() || base.contains('*') || base.starts_with('.') || base.contains("..") {
            return None;
        }
        return Some((
            AllowHostPattern::WildcardDomain(base.to_ascii_lowercase()),
            port,
        ));
    }

    if host_clean.contains('*') {
        return None;
    }

    if let Ok(v4) = host_clean.parse::<Ipv4Addr>() {
        return Some((AllowHostPattern::Ipv4(v4), port));
    }

    Some((
        AllowHostPattern::ExactDomain(host_clean.to_ascii_lowercase()),
        port,
    ))
}

/// Returns `true` iff `url` uses `http` or `https` and its host (plus optional port when a
/// pattern explicitly specifies `:port`) matches at least one entry in `allow_hosts`.
///
/// Rules:
/// - Empty `allow_hosts` always returns `false`.
/// - Only `http://` and `https://` URLs are permitted.
/// - Matches the parsed URL host only (ignores userinfo, path, query, and fragment).
/// - Domain comparison is ASCII case-insensitive and strips trailing dots.
/// - Wildcard `*.example.com` matches `api.example.com` and `a.b.example.com`, and does NOT
///   match `example.com`, `evil-example.com`, `example.com.evil.com`, or any IP literal.
/// - IPv6 entries accept both bracketed (`[::1]`, `[::1]:8080`) and bare (`::1`) forms.
/// - Loopback/link-local addresses (`127.0.0.1`, `localhost`, `::1`, `169.254.169.254`) are
///   denied unless explicitly matched by an entry in `allow_hosts`.
pub fn host_matches_allowlist(url: &url::Url, allow_hosts: &[String]) -> bool {
    if allow_hosts.is_empty() {
        return false;
    }
    if !matches!(url.scheme(), "http" | "https") {
        return false;
    }
    let Some(host) = url.host() else {
        return false;
    };
    let url_port = url.port_or_known_default();

    let norm_domain = match &host {
        url::Host::Domain(d) => {
            let trimmed = d.trim_end_matches('.');
            if trimmed.is_empty() {
                return false;
            }
            Some(trimmed.to_ascii_lowercase())
        }
        _ => None,
    };

    for raw in allow_hosts {
        let Some((pat, pat_port)) = parse_allow_pattern(raw) else {
            continue;
        };
        if let Some(expected_port) = pat_port {
            if url_port != Some(expected_port) {
                continue;
            }
        }
        let matched = match (&pat, &host) {
            (AllowHostPattern::ExactDomain(p), url::Host::Domain(_)) => {
                norm_domain.as_deref() == Some(p.as_str())
            }
            (AllowHostPattern::WildcardDomain(base), url::Host::Domain(_)) => {
                if let Some(h) = norm_domain.as_deref() {
                    h.len() > base.len() + 1
                        && h.ends_with(base.as_str())
                        && h.as_bytes()[h.len() - base.len() - 1] == b'.'
                } else {
                    false
                }
            }
            (AllowHostPattern::Ipv4(p), url::Host::Ipv4(u)) => p == u,
            (AllowHostPattern::Ipv6(p), url::Host::Ipv6(u)) => p == u,
            _ => false,
        };
        if matched {
            return true;
        }
    }
    false
}

// ============================================================================
// Public 5-in-1 Plugin Capability DTOs
// ============================================================================

/// Normalized track DTO exchanged with JS/RPC plugins across music, lyrics, and lifecycle hooks.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PluginTrack {
    pub id: String,
    #[serde(alias = "name")]
    pub title: String,
    #[serde(alias = "singer")]
    pub artist: String,
    #[serde(alias = "albumName")]
    pub album: String,
    pub duration_ms: u64,
    #[serde(alias = "artwork", alias = "cover", alias = "pic")]
    pub artwork_url: Option<String>,
    pub qualities: Vec<String>,
    pub source_platform: Option<String>,
    pub opaque_json: Option<JsonValue>,
}

impl PluginTrack {
    pub fn to_agent_track(&self) -> AgentTrackInput {
        AgentTrackInput {
            id: self.id.clone(),
            catalog_id: Some(self.id.clone()),
            kind: Some("plugin-song".to_string()),
            name: self.title.clone(),
            artist_name: self.artist.clone(),
            album_name: self.album.clone(),
            duration_sec: self.duration_ms as f64 / 1000.0,
            artwork_url: self.artwork_url.clone(),
            audio_traits: self
                .qualities
                .iter()
                .filter(|q| {
                    let l = q.to_ascii_lowercase();
                    l.contains("flac") || l.contains("hires") || l.contains("lossless")
                })
                .take(1)
                .map(|_| "lossless".to_string())
                .collect(),
        }
    }

    pub fn from_track_record(rec: &TrackRecord) -> Self {
        Self {
            id: rec.id.clone(),
            title: rec.title.clone(),
            artist: rec.artist.clone(),
            album: rec.album.clone(),
            duration_ms: rec.duration_ms,
            artwork_url: None,
            qualities: Vec::new(),
            source_platform: rec.source_platform.clone(),
            opaque_json: rec.opaque_json.clone(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PluginCard {
    pub id: String,
    pub kind: String,
    #[serde(alias = "name")]
    pub title: String,
    pub subtitle: String,
    pub description: String,
    #[serde(alias = "artwork", alias = "cover", alias = "pic")]
    pub artwork_url: Option<String>,
    pub badge: Option<String>,
    pub play_count: Option<u64>,
    pub item_count: Option<u32>,
    pub track: Option<PluginTrack>,
}

impl PluginCard {
    pub fn to_platform_card(&self) -> PlatformCard {
        PlatformCard {
            id: self.id.clone(),
            kind: self.kind.clone(),
            title: self.title.clone(),
            subtitle: self.subtitle.clone(),
            description: self.description.clone(),
            artwork_url: self.artwork_url.clone(),
            badge: self.badge.clone(),
            track_input: self.track.as_ref().map(PluginTrack::to_agent_track),
            play_count: self.play_count,
            item_count: self.item_count,
            ..PlatformCard::default()
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PluginHomeSection {
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub layout: String,
    pub items: Vec<PluginCard>,
    #[serde(alias = "songs")]
    pub tracks: Vec<PluginTrack>,
}

impl PluginHomeSection {
    pub fn to_home_section(&self) -> HomeSection {
        let layout = match self.layout.trim().to_ascii_lowercase().as_str() {
            "home_top_picks" | "top_picks" => HomeSectionLayout::HomeTopPicks,
            "new_feature_hero" => HomeSectionLayout::NewFeatureHero,
            "hero_flowcase" | "hero" => HomeSectionLayout::HeroFlowcase,
            "track_grid" | "tracks" => HomeSectionLayout::TrackGrid,
            "ranked_tracks" | "ranked" => HomeSectionLayout::RankedTracks,
            "circular_artists" | "artists" => HomeSectionLayout::CircularArtists,
            "quick_action_grid" => HomeSectionLayout::QuickActionGrid,
            "radio_station_row" | "radio" => HomeSectionLayout::RadioStationRow,
            _ => HomeSectionLayout::SquareShelf,
        };
        HomeSection {
            id: if self.id.is_empty() {
                self.title.clone()
            } else {
                self.id.clone()
            },
            title: self.title.clone(),
            subtitle: self.subtitle.clone(),
            layout,
            items: self.items.iter().map(PluginCard::to_platform_card).collect(),
            tracks: self.tracks.iter().map(PluginTrack::to_agent_track).collect(),
            more: ShelfMoreTarget::None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PluginHomePage {
    pub sections: Vec<PluginHomeSection>,
    pub albums: Vec<PluginCard>,
    pub playlists: Vec<PluginCard>,
    #[serde(alias = "tracks")]
    pub songs: Vec<PluginTrack>,
}

impl PluginHomePage {
    pub fn to_home_page_data(&self) -> HomePageData {
        HomePageData {
            home_sections: self
                .sections
                .iter()
                .map(PluginHomeSection::to_home_section)
                .collect(),
            browse_sections: Vec::new(),
            albums: self.albums.iter().map(PluginCard::to_platform_card).collect(),
            playlists: self
                .playlists
                .iter()
                .map(PluginCard::to_platform_card)
                .collect(),
            songs: self.songs.iter().map(PluginTrack::to_agent_track).collect(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PluginSearchPage {
    pub page: u32,
    pub page_size: u32,
    #[serde(alias = "isEnd")]
    pub is_end: bool,
    pub total: Option<u64>,
    #[serde(alias = "songs", alias = "data", alias = "items")]
    pub tracks: Vec<PluginTrack>,
    pub artists: Vec<PluginCard>,
    pub albums: Vec<PluginCard>,
    pub playlists: Vec<PluginCard>,
}

impl PluginSearchPage {
    pub fn to_platform_search_result(&self) -> PlatformSearchResult {
        PlatformSearchResult {
            artists: self.artists.iter().map(PluginCard::to_platform_card).collect(),
            albums: self.albums.iter().map(PluginCard::to_platform_card).collect(),
            playlists: self
                .playlists
                .iter()
                .map(PluginCard::to_platform_card)
                .collect(),
            songs: self.tracks.iter().map(PluginTrack::to_agent_track).collect(),
            direct_detail: None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PluginContainerDetail {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub subtitle: String,
    pub description: String,
    #[serde(alias = "artwork", alias = "cover", alias = "pic")]
    pub artwork_url: Option<String>,
    pub creator_name: Option<String>,
    pub creator_id: Option<String>,
    #[serde(alias = "songs")]
    pub tracks: Vec<PluginTrack>,
    pub related_cards: Vec<PluginCard>,
    pub total_track_count: Option<usize>,
}

impl PluginContainerDetail {
    pub fn to_platform_detail(&self) -> PlatformDetail {
        PlatformDetail {
            id: self.id.clone(),
            kind: self.kind.clone(),
            title: self.title.clone(),
            subtitle: self.subtitle.clone(),
            description: self.description.clone(),
            artwork_url: self.artwork_url.clone(),
            tracks: self.tracks.iter().map(PluginTrack::to_agent_track).collect(),
            related_cards: self
                .related_cards
                .iter()
                .map(PluginCard::to_platform_card)
                .collect(),
            creator_name: self.creator_name.clone(),
            creator_id: self.creator_id.clone(),
            total_track_count: self.total_track_count.or(Some(self.tracks.len())),
            ..PlatformDetail::default()
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PluginAuthChallenge {
    QrCode {
        url: String,
        #[serde(default)]
        hint: String,
    },
    Cookie {
        #[serde(default)]
        hint: String,
    },
    Token {
        #[serde(default)]
        hint: String,
    },
}

/// First-class `music_source` capability contract implemented by [`JsMusicBackendAdapter`]
/// (and reusable by downstream RPC/wiring adapters).
pub trait PluginMusicSource: Send + Sync {
    fn home(&self) -> Result<PluginHomePage, String>;
    fn search(&self, query: &str, page: u32, page_size: u32) -> Result<PluginSearchPage, String>;
    fn detail(&self, kind: &str, id: &str) -> Result<PluginContainerDetail, String>;
    fn resolve_stream(
        &self,
        track: &TrackRecord,
        quality: &str,
    ) -> Result<ResolvedAudioStream, String>;
    fn auth_challenge(&self) -> Result<Option<PluginAuthChallenge>, String>;
    fn auth_submit(&self, payload: JsonValue) -> Result<bool, String>;
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PluginLyricsQuery {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration_ms: u64,
    pub track_id: String,
    pub backend_tag: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginLyricsFormat {
    Ttml,
    Yrc,
    Qrc,
    Lrc,
    #[default]
    Structured,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PluginLyricWord {
    pub text: String,
    pub start_ms: u64,
    pub end_ms: u64,
    pub emphasized: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PluginLyricLine {
    pub start_ms: u64,
    pub end_ms: u64,
    pub text: String,
    pub translation: Option<String>,
    pub romaji: Option<String>,
    pub vocal_part: Option<String>,
    pub is_bg: bool,
    pub words: Vec<PluginLyricWord>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PluginLyricsDoc {
    pub format: PluginLyricsFormat,
    pub raw: String,
    pub lines: Vec<PluginLyricLine>,
    pub source_plugin_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PluginCommentQuery {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub track_id: String,
    /// `"hot"` or `"latest"`.
    pub sort: String,
    pub page: u32,
    pub page_size: u32,
}

impl Default for PluginCommentQuery {
    fn default() -> Self {
        Self {
            title: String::new(),
            artist: String::new(),
            album: String::new(),
            track_id: String::new(),
            sort: "hot".to_string(),
            page: 1,
            page_size: 20,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PluginCommentItem {
    pub id: String,
    #[serde(alias = "author", alias = "nickname")]
    pub user_name: String,
    #[serde(alias = "avatar")]
    pub avatar_url: String,
    #[serde(alias = "text")]
    pub content: String,
    #[serde(alias = "time")]
    pub time_text: String,
    pub ip_location: String,
    #[serde(alias = "likes", alias = "like_count")]
    pub liked_count: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PluginCommentsPage {
    pub page: u32,
    pub page_size: u32,
    pub total_pages: u32,
    pub total: Option<u64>,
    pub items: Vec<PluginCommentItem>,
    pub source_plugin_id: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PluginLifecycleEvent {
    TrackChanged {
        track: Option<PluginTrack>,
        #[serde(default)]
        backend_tag: String,
    },
    PlaybackStateChanged {
        is_playing: bool,
        #[serde(default)]
        position_ms: u64,
    },
    TrackCompleted {
        track: PluginTrack,
        #[serde(default)]
        played_ms: u64,
    },
    QueueChanged {
        len: usize,
        #[serde(default)]
        current_index: Option<usize>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginMenuTarget {
    Track,
    Playlist,
    Album,
    NowPlaying,
    StatusPill,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PluginMenuItem {
    pub id: String,
    pub label: String,
    pub icon: Option<String>,
    pub plugin_id: String,
}

// ============================================================================
// Scoped Storage / Secrets / Config / File Helpers
// ============================================================================

#[derive(Clone, Debug)]
enum DataRoot {
    DefaultPaths,
    Explicit(PathBuf),
}

impl DataRoot {
    fn configs_dir(&self) -> PathBuf {
        match self {
            Self::DefaultPaths => crate::paths::plugin_configs_dir(),
            Self::Explicit(root) => root.join("plugin_configs"),
        }
    }

    fn secrets_path(&self) -> PathBuf {
        match self {
            Self::DefaultPaths => crate::paths::plugin_secrets_path(),
            Self::Explicit(root) => root.join("secrets_dpapi.json"),
        }
    }
}

fn storage_path_for(root: &DataRoot, plugin_id: &str) -> Result<PathBuf, String> {
    let pid = PluginId::parse(plugin_id)?;
    Ok(root
        .configs_dir()
        .join(format!("{}.storage.json", pid.as_str())))
}

fn read_storage_map(root: &DataRoot, plugin_id: &str) -> Result<BTreeMap<String, JsonValue>, String> {
    let path = storage_path_for(root, plugin_id)?;
    if !path.exists() {
        return Ok(BTreeMap::new());
    }
    let raw = read_bounded_utf8_file(&path, MAX_PLUGIN_STORAGE_BYTES)?;
    Ok(
        serde_json::from_str::<BTreeMap<String, JsonValue>>(raw.trim_start_matches('\u{feff}'))
            .unwrap_or_default(),
    )
}

fn write_storage_map(
    root: &DataRoot,
    plugin_id: &str,
    map: &BTreeMap<String, JsonValue>,
) -> Result<(), String> {
    let path = storage_path_for(root, plugin_id)?;
    ensure_not_prod_appdata_in_sandbox(&path)?;
    let bytes =
        serde_json::to_vec(map).map_err(|e| format!("failed to serialize plugin storage: {e}"))?;
    if bytes.len() > MAX_PLUGIN_STORAGE_BYTES {
        return Err(format!(
            "plugin storage exceeds {} MiB limit",
            MAX_PLUGIN_STORAGE_BYTES / (1024 * 1024)
        ));
    }
    atomic_write_bytes(&path, &bytes)
}

fn validate_key(label: &str, key: &str) -> Result<(), String> {
    if key.trim().is_empty() || key.contains('\0') {
        return Err(format!("{label} key must be non-empty without NUL bytes"));
    }
    Ok(())
}

fn read_plugin_entry_safe(dir: &Path, rel: &str) -> Result<String, String> {
    let trimmed = rel.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return Err("manifest.entry must be a non-empty relative path".to_string());
    }
    let rel_path = Path::new(trimmed);
    if rel_path.is_absolute() {
        return Err(format!("manifest.entry must be relative: '{trimmed}'"));
    }
    let mut saw_normal = false;
    for comp in rel_path.components() {
        match comp {
            Component::Normal(_) => saw_normal = true,
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(format!("manifest.entry escapes plugin directory: '{trimmed}'"));
            }
        }
    }
    if !saw_normal {
        return Err(format!(
            "manifest.entry must refer to a file inside the plugin directory: '{trimmed}'"
        ));
    }
    let canon_dir = std::fs::canonicalize(dir)
        .map_err(|e| format!("failed to canonicalize plugin dir {}: {e}", dir.display()))?;
    let candidate = dir.join(rel_path);
    let sym_meta = std::fs::symlink_metadata(&candidate)
        .map_err(|e| format!("failed to inspect manifest.entry '{trimmed}': {e}"))?;
    if is_reparse_point(&sym_meta) {
        return Err(format!(
            "manifest.entry cannot be a symlink or junction: '{trimmed}'"
        ));
    }
    let canon_entry = std::fs::canonicalize(&candidate)
        .map_err(|e| format!("failed to resolve manifest.entry '{trimmed}': {e}"))?;
    if !canon_entry.starts_with(&canon_dir) || canon_entry == canon_dir {
        return Err(format!(
            "manifest.entry resolves outside plugin directory: '{trimmed}'"
        ));
    }
    read_bounded_utf8_file(&canon_entry, MAX_PLUGIN_SCRIPT_BYTES)
}

fn truncate_utf8(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

fn is_js_host_plugin(manifest: &PluginManifest) -> bool {
    match manifest.kind {
        PluginKind::ScriptJs | PluginKind::LyricsCanvas => true,
        PluginKind::Bundle => manifest
            .entry
            .as_deref()
            .is_some_and(|e| e.trim().to_ascii_lowercase().ends_with(".js")),
        _ => false,
    }
}

fn parse_resolved_audio_stream(
    plugin_id: &str,
    quality: &str,
    val: JsonValue,
) -> Result<ResolvedAudioStream, String> {
    if let Some(url_str) = val.as_str() {
        let trimmed = url_str.trim().to_string();
        let _ = validate_http_url(&trimmed)
            .map_err(|e| format!("plugin '{plugin_id}' returned invalid stream URL: {e}"))?;
        let ext = infer_ext(&trimmed, quality);
        return Ok(ResolvedAudioStream {
            url: trimmed,
            file_ext: ext,
            quality_label: quality.to_string(),
            nominal_bitrate_kbps: nominal_kbps(quality),
            ..ResolvedAudioStream::default()
        });
    }

    let obj = val
        .as_object()
        .ok_or_else(|| format!("plugin '{plugin_id}' resolveStream returned invalid value"))?;

    let url = obj
        .get("url")
        .or_else(|| obj.get("src"))
        .and_then(JsonValue::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let _ = validate_http_url(&url)
        .map_err(|e| format!("plugin '{plugin_id}' returned invalid stream URL: {e}"))?;

    let mut referer = obj
        .get("referer")
        .and_then(JsonValue::as_str)
        .unwrap_or("")
        .to_string();
    let mut cookie = obj
        .get("cookie")
        .and_then(JsonValue::as_str)
        .map(str::to_string)
        .filter(|s| !s.is_empty());
    let mut extra_headers: Vec<(String, String)> = Vec::new();

    if let Some(hdrs) = obj.get("headers").and_then(JsonValue::as_object) {
        for (k, v) in hdrs {
            if let Some(vs) = v.as_str() {
                let kt = k.trim();
                if kt.is_empty() {
                    continue;
                }
                if kt.eq_ignore_ascii_case("referer") && referer.is_empty() {
                    referer = vs.to_string();
                } else if kt.eq_ignore_ascii_case("cookie") && cookie.is_none() {
                    cookie = Some(vs.to_string());
                } else {
                    extra_headers.push((kt.to_string(), vs.to_string()));
                }
            }
        }
    }
    if let Some(arr) = obj.get("extra_headers").and_then(JsonValue::as_array) {
        for entry in arr {
            if let Some(pair) = entry.as_array() {
                if pair.len() == 2 {
                    if let (Some(k), Some(v)) = (pair[0].as_str(), pair[1].as_str()) {
                        if !k.trim().is_empty() {
                            extra_headers.push((k.trim().to_string(), v.to_string()));
                        }
                    }
                }
            }
        }
    }

    let quality_label = obj
        .get("quality_label")
        .or_else(|| obj.get("quality"))
        .and_then(JsonValue::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(quality)
        .to_string();

    let raw_ext = obj
        .get("file_ext")
        .or_else(|| obj.get("format"))
        .or_else(|| obj.get("ext"))
        .and_then(JsonValue::as_str)
        .unwrap_or("")
        .trim()
        .trim_start_matches('.')
        .to_ascii_lowercase();
    let file_ext = if raw_ext.is_empty() {
        infer_ext(&url, &quality_label)
    } else {
        raw_ext
    };

    let nominal_bitrate_kbps = obj
        .get("nominal_bitrate_kbps")
        .or_else(|| obj.get("bitrate_kbps"))
        .and_then(JsonValue::as_u64)
        .map(|v| v.min(u32::MAX as u64) as u32)
        .filter(|&v| v > 0)
        .unwrap_or_else(|| nominal_kbps(&quality_label));

    let fallback_urls = obj
        .get("fallback_urls")
        .and_then(JsonValue::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(JsonValue::as_str)
                .map(|s| s.trim().to_string())
                .filter(|s| validate_http_url(s).is_ok())
                .collect()
        })
        .unwrap_or_default();

    Ok(ResolvedAudioStream {
        url,
        referer,
        cookie,
        file_ext,
        quality_label,
        nominal_bitrate_kbps,
        is_trial: obj
            .get("is_trial")
            .and_then(JsonValue::as_bool)
            .unwrap_or(false),
        codec: obj
            .get("codec")
            .and_then(JsonValue::as_str)
            .unwrap_or("")
            .to_string(),
        extra_headers,
        fallback_urls,
        local_path: None,
        use_range_stream: obj
            .get("use_range_stream")
            .and_then(JsonValue::as_bool)
            .unwrap_or(false),
        loudness_lufs: obj
            .get("loudness_lufs")
            .and_then(JsonValue::as_f64)
            .map(|v| v as f32),
        gain_db: obj
            .get("gain_db")
            .and_then(JsonValue::as_f64)
            .map(|v| v as f32),
        peak: obj
            .get("peak")
            .and_then(JsonValue::as_f64)
            .map(|v| v as f32),
        expires_at_unix: obj.get("expires_at_unix").and_then(JsonValue::as_u64),
        trial_start_ms: obj.get("trial_start_ms").and_then(JsonValue::as_u64),
        trial_end_ms: obj.get("trial_end_ms").and_then(JsonValue::as_u64),
    })
}

fn infer_ext(url: &str, quality: &str) -> String {
    let low = url.to_ascii_lowercase();
    let path_part = low.split('?').next().unwrap_or(&low);
    for ext in ["flac", "mp3", "m4a", "aac", "ogg", "opus", "wav"] {
        if path_part.ends_with(&format!(".{ext}")) {
            return ext.to_string();
        }
    }
    let q = quality.to_ascii_lowercase();
    if q.contains("flac") || q.contains("hires") || q.contains("lossless") {
        "flac".to_string()
    } else {
        "mp3".to_string()
    }
}

fn nominal_kbps(quality: &str) -> u32 {
    match quality.trim().to_ascii_lowercase().as_str() {
        "128k" | "low" => 128,
        "320k" | "standard" => 320,
        "flac" | "high" | "sq" | "lossless" => 960,
        "flac24bit" | "super" | "hires" | "hi-res" => 1920,
        _ => 320,
    }
}

// ============================================================================
// Plugin Bootstrap JS (Strictly isolated closure — zero bridge globals leaked)
// ============================================================================

const PLUGIN_BOOTSTRAP_JS: &str = r#"
(function(bridge, pluginId, pluginVersion) {
  'use strict';
  const __parse = JSON.parse;
  const __stringify = JSON.stringify;
  const __Promise = Promise;
  const __freeze = Object.freeze;
  const __keys = Object.keys;
  const __hasOwn = Object.prototype.hasOwnProperty;

  let __registered = null;
  let __timerSeq = 1;
  const __cancelled = Object.create(null);

  function toQuery(params) {
    if (!params || typeof params !== 'object') return '';
    const parts = [];
    const ks = __keys(params);
    for (let i = 0; i < ks.length; i++) {
      const k = ks[i];
      const v = params[k];
      if (v === undefined || v === null) continue;
      if (Array.isArray(v)) {
        for (let j = 0; j < v.length; j++) {
          parts.push(encodeURIComponent(k) + '=' + encodeURIComponent(String(v[j])));
        }
      } else {
        parts.push(encodeURIComponent(k) + '=' + encodeURIComponent(String(v)));
      }
    }
    return parts.join('&');
  }

  function normHeaders(h) {
    const out = {};
    if (!h || typeof h !== 'object') return out;
    const ks = __keys(h);
    for (let i = 0; i < ks.length; i++) {
      const k = ks[i];
      const v = h[k];
      if (v !== undefined && v !== null) out[String(k)] = String(v);
    }
    return out;
  }

  function joinArgs(args) {
    const parts = [];
    for (let i = 0; i < args.length; i++) {
      const a = args[i];
      if (typeof a === 'string') parts.push(a);
      else {
        try { parts.push(__stringify(a)); } catch (_) { parts.push(String(a)); }
      }
    }
    return parts.join(' ');
  }

  globalThis.console = __freeze({
    log: function() { bridge.log('info', joinArgs(arguments)); },
    info: function() { bridge.log('info', joinArgs(arguments)); },
    warn: function() { bridge.log('warn', joinArgs(arguments)); },
    error: function() { bridge.log('error', joinArgs(arguments)); },
    debug: function() { bridge.log('debug', joinArgs(arguments)); }
  });

  globalThis.setTimeout = function(fn) {
    const id = __timerSeq++;
    const args = Array.prototype.slice.call(arguments, 2);
    __Promise.resolve().then(function() {
      if (!__cancelled[id] && typeof fn === 'function') {
        fn.apply(null, args);
      }
    });
    return id;
  };
  globalThis.clearTimeout = function(id) {
    __cancelled[id] = true;
  };

  globalThis.module = { exports: {} };
  globalThis.exports = globalThis.module.exports;

  const amPlugin = __freeze({
    id: String(pluginId),
    version: String(pluginVersion)
  });

  function amFetch(url, options) {
    const opts = options && typeof options === 'object' ? options : {};
    return __Promise.resolve().then(function() {
      let finalUrl = String(url == null ? '' : url);
      if (opts.params) {
        const qs = toQuery(opts.params);
        if (qs) finalUrl += (finalUrl.indexOf('?') >= 0 ? '&' : '?') + qs;
      }
      const method = String(opts.method || 'GET').toUpperCase();
      const headers = normHeaders(opts.headers);
      let body = null;
      if (opts.json !== undefined) {
        body = __stringify(opts.json);
        if (!headers['Content-Type'] && !headers['content-type']) {
          headers['Content-Type'] = 'application/json';
        }
      } else if (opts.body !== undefined && opts.body !== null) {
        if (typeof opts.body === 'string') {
          body = opts.body;
        } else {
          body = __stringify(opts.body);
          if (!headers['Content-Type'] && !headers['content-type']) {
            headers['Content-Type'] = 'application/json';
          }
        }
      }
      const rawTimeout = opts.timeoutMs !== undefined
        ? opts.timeoutMs
        : (opts.timeout_ms !== undefined ? opts.timeout_ms : opts.timeout);
      const timeoutMs = typeof rawTimeout === 'number' && rawTimeout > 0
        ? Math.floor(rawTimeout)
        : undefined;
      const rawResp = bridge.http(__stringify({
        url: finalUrl,
        method: method,
        headers: headers,
        body: body,
        timeout_ms: timeoutMs
      }));
      const r = __parse(rawResp);
      if (r.error) {
        throw new Error(String(r.error));
      }
      let parsedJson = null;
      if (typeof r.body === 'string' && r.body.length > 0) {
        try { parsedJson = __parse(r.body); } catch (_) { parsedJson = null; }
      }
      const text = typeof r.body === 'string' ? r.body : '';
      return {
        ok: r.status_code >= 200 && r.status_code < 300,
        status: r.status_code,
        statusCode: r.status_code,
        headers: r.headers || {},
        text: text,
        body: text,
        json: parsedJson
      };
    });
  }

  const amCrypto = __freeze({
    md5: function(str) { return bridge.md5(String(str == null ? '' : str)); },
    sha256: function(str) { return bridge.sha256(String(str == null ? '' : str)); },
    hmacSha256: function(key, msg) {
      return bridge.hmacSha256(String(key == null ? '' : key), String(msg == null ? '' : msg));
    },
    aesEncrypt: function(plain, key, iv, mode) {
      return bridge.aesEncrypt(
        String(plain == null ? '' : plain),
        String(key == null ? '' : key),
        String(iv == null ? '' : iv),
        String(mode == null || mode === '' ? 'aes-128-cbc' : mode)
      );
    },
    aesDecrypt: function(b64, key, iv, mode) {
      return bridge.aesDecrypt(
        String(b64 == null ? '' : b64),
        String(key == null ? '' : key),
        String(iv == null ? '' : iv),
        String(mode == null || mode === '' ? 'aes-128-cbc' : mode)
      );
    },
    base64Encode: function(str) { return bridge.base64Encode(String(str == null ? '' : str)); },
    base64Decode: function(b64) { return bridge.base64Decode(String(b64 == null ? '' : b64)); }
  });

  const amStorage = __freeze({
    get: function(key) {
      const raw = bridge.storageGet(String(key == null ? '' : key));
      return raw === '' ? null : __parse(raw);
    },
    set: function(key, value) {
      const k = String(key == null ? '' : key);
      if (value === undefined) {
        bridge.storageRemove(k);
        return;
      }
      const encoded = __stringify(value);
      bridge.storageSet(k, encoded === undefined ? 'null' : encoded);
    },
    remove: function(key) {
      return !!bridge.storageRemove(String(key == null ? '' : key));
    },
    keys: function() {
      return bridge.storageKeys();
    }
  });

  const amSecrets = __freeze({
    get: function(key) {
      const v = bridge.secretGet(String(key == null ? '' : key));
      return v == null ? null : String(v);
    },
    set: function(key, value) {
      bridge.secretSet(String(key == null ? '' : key), String(value == null ? '' : value));
    },
    has: function(key) {
      return !!bridge.secretHas(String(key == null ? '' : key));
    },
    delete: function(key) {
      return !!bridge.secretDelete(String(key == null ? '' : key));
    }
  });

  const amConfig = __freeze({
    get: function(key) {
      const raw = bridge.configGet(String(key == null ? '' : key));
      return raw === '' ? null : __parse(raw);
    },
    all: function() {
      return __parse(bridge.configAll());
    }
  });

  const am = __freeze({
    plugin: amPlugin,
    fetch: amFetch,
    crypto: amCrypto,
    storage: amStorage,
    secrets: amSecrets,
    config: amConfig,
    log: function(level, message) {
      bridge.log(String(level == null ? 'info' : level), String(message == null ? '' : message));
    },
    register: function(def) {
      if (!def || typeof def !== 'object') {
        throw new TypeError('am.register expects an object');
      }
      __registered = def;
      return def;
    }
  });

  Object.defineProperty(globalThis, 'am', {
    value: am,
    writable: false,
    enumerable: true,
    configurable: false
  });

  function getExport() {
    if (__registered && typeof __registered === 'object') return __registered;
    const exp = globalThis.module && globalThis.module.exports;
    if (exp && typeof exp === 'object') {
      if (exp.default && typeof exp.default === 'object' && __keys(exp).length === 1) {
        return exp.default;
      }
      return exp;
    }
    return {};
  }

  function pickFn(obj, names) {
    if (!obj || typeof obj !== 'object') return null;
    for (let i = 0; i < names.length; i++) {
      const fn = obj[names[i]];
      if (typeof fn === 'function') return { owner: obj, fn: fn };
    }
    return null;
  }

  function resetTimers() {
    for (const k in __cancelled) {
      if (__hasOwn.call(__cancelled, k)) delete __cancelled[k];
    }
  }

  return function __dispatch(op, payloadJson) {
    resetTimers();
    const plugin = getExport();

    if (op === 'canvas.render') {
      const state = payloadJson ? __parse(payloadJson) : {};
      const lc = plugin.lyrics_canvas || plugin.lyricsCanvas;
      const found =
        pickFn(plugin, ['renderCanvas', 'render_canvas']) ||
        (lc ? pickFn(lc, ['render', 'renderCanvas', 'render_canvas']) : null);
      if (!found) {
        throw new Error('plugin does not export renderCanvas / lyricsCanvas.render');
      }
      const res = found.fn.call(found.owner, state);
      if (res && typeof res.then === 'function') {
        return res.then(function(v) {
          return typeof v === 'string' ? v : __stringify(v == null ? [] : v);
        });
      }
      return typeof res === 'string' ? res : __stringify(res == null ? [] : res);
    }

    const args = payloadJson ? __parse(payloadJson) : {};

    if (op.indexOf('music.') === 0) {
      const ms = plugin.music_source || plugin.musicSource || plugin;
      if (op === 'music.home') {
        const f = pickFn(ms, ['home', 'getHome']);
        if (!f) throw new Error('plugin does not implement music_source.home');
        return f.fn.call(f.owner);
      }
      if (op === 'music.search') {
        const f = pickFn(ms, ['search']);
        if (!f) throw new Error('plugin does not implement music_source.search');
        return f.fn.call(f.owner, args.query, args.page, args.page_size);
      }
      if (op === 'music.detail') {
        const f = pickFn(ms, ['detail', 'getDetail']);
        if (!f) throw new Error('plugin does not implement music_source.detail');
        return f.fn.call(f.owner, args.kind, args.id);
      }
      if (op === 'music.resolve_stream') {
        const f = pickFn(ms, ['resolveStream', 'resolve_stream']);
        if (!f) throw new Error('plugin does not implement music_source.resolve_stream');
        return f.fn.call(f.owner, args.track, args.quality);
      }
      if (op === 'music.auth_challenge') {
        const f = pickFn(ms, ['authChallenge', 'auth_challenge']) ||
          (ms.auth ? pickFn(ms.auth, ['challenge']) : null);
        if (!f) return null;
        return f.fn.call(f.owner);
      }
      if (op === 'music.auth_submit') {
        const f = pickFn(ms, ['authSubmit', 'auth_submit']) ||
          (ms.auth ? pickFn(ms.auth, ['submit']) : null);
        if (!f) throw new Error('plugin does not implement music_source.auth_submit');
        return f.fn.call(f.owner, args.payload);
      }
    }

    if (op === 'lyrics.fetch') {
      const ls = plugin.lyrics_source || plugin.lyricsSource || plugin;
      const names = ls !== plugin
        ? ['fetchLyrics', 'fetch_lyrics', 'fetch', 'getLyrics']
        : ['fetchLyrics', 'fetch_lyrics', 'getLyrics'];
      const f = pickFn(ls, names);
      if (!f) return null;
      return f.fn.call(f.owner, args.query);
    }

    if (op === 'lyrics.transform') {
      const lt = plugin.lyrics_transform || plugin.lyricsTransform || plugin;
      if (typeof lt === 'function') return lt.call(plugin, args.doc);
      const names = lt !== plugin
        ? ['transformLyrics', 'transform_lyrics', 'transform']
        : ['transformLyrics', 'transform_lyrics'];
      const f = pickFn(lt, names);
      if (!f) return args.doc;
      return f.fn.call(f.owner, args.doc);
    }

    if (op === 'comments.fetch') {
      const cs = plugin.comment_source || plugin.commentSource || plugin;
      const names = cs !== plugin
        ? ['fetchComments', 'fetch_comments', 'fetch', 'getComments']
        : ['fetchComments', 'fetch_comments', 'getComments'];
      const f = pickFn(cs, names);
      if (!f) throw new Error('plugin does not implement comment_source.fetch_comments');
      return f.fn.call(f.owner, args.query);
    }

    if (op === 'ext.emit_event') {
      const eh = plugin.extension_hooks || plugin.extensionHooks || plugin;
      const f = pickFn(eh, ['onEvent', 'on_event', 'emitEvent', 'emit_event', 'handleEvent']);
      if (!f) return null;
      return f.fn.call(f.owner, args.event);
    }

    if (op === 'ext.menu_items') {
      const eh = plugin.extension_hooks || plugin.extensionHooks || plugin;
      const f = pickFn(eh, ['getMenuItems', 'get_menu_items', 'menuItems', 'menu_items', 'collectMenuItems']);
      if (f) return f.fn.call(f.owner, args.target, args.context);
      if (Array.isArray(eh.menuItems)) return eh.menuItems;
      if (Array.isArray(eh.menu_items)) return eh.menu_items;
      return [];
    }

    if (op === 'ext.menu_action') {
      const eh = plugin.extension_hooks || plugin.extensionHooks || plugin;
      const f = pickFn(eh, ['onMenuAction', 'on_menu_action', 'invokeMenuAction', 'invoke_menu_action']);
      if (!f) throw new Error('plugin does not implement extension_hooks.onMenuAction');
      return f.fn.call(f.owner, args.item_id, args.target, args.context);
    }

    if (op === 'settings.action') {
      const eh = plugin.extension_hooks || plugin.extensionHooks;
      const f =
        pickFn(plugin, ['onSettingsAction', 'on_settings_action', 'invokeSettingsAction', 'invoke_settings_action']) ||
        (eh ? pickFn(eh, ['onSettingsAction', 'on_settings_action', 'invokeSettingsAction', 'invoke_settings_action']) : null);
      if (!f) throw new Error('plugin does not implement onSettingsAction');
      return f.fn.call(f.owner, args.key);
    }

    throw new Error('unknown plugin host operation: ' + op);
  };
})
"#;

// ============================================================================
// Resident Worker Thread & Isolated Per-Plugin Slots
// ============================================================================

struct JsPluginSlot {
    // Field drop order is significant: dispatch -> context -> runtime.
    dispatch: Option<Persistent<Function<'static>>>,
    context: Option<Context>,
    runtime: Runtime,
    guard: Arc<CallGuardState>,
}

impl Drop for JsPluginSlot {
    fn drop(&mut self) {
        self.runtime.set_interrupt_handler(None);
        let _ = self.dispatch.take();
        let _ = self.context.take();
    }
}

#[derive(Clone)]
struct RegisteredPluginSpec {
    plugin_id: String,
    dir: PathBuf,
    manifest: PluginManifest,
    code: String,
    code_sha256: String,
    data_root: DataRoot,
}

struct RegisteredPluginEntry {
    spec: RegisteredPluginSpec,
    slot: Option<JsPluginSlot>,
}

struct CustomSourceSlot {
    // Field drop order is significant: context -> runtime.
    context: Option<Context>,
    runtime: Runtime,
    guard: Arc<CallGuardState>,
    last_used: u64,
}

impl Drop for CustomSourceSlot {
    fn drop(&mut self) {
        self.runtime.set_interrupt_handler(None);
        let _ = self.context.take();
    }
}

enum HostCmd {
    Ping {
        reply: SyncSender<u64>,
    },
    LoadPlugin {
        host_id: u64,
        spec: RegisteredPluginSpec,
        reply: SyncSender<Result<(), String>>,
    },
    UnloadPlugin {
        host_id: u64,
        plugin_id: String,
        reply: SyncSender<bool>,
    },
    ReloadPlugin {
        host_id: u64,
        plugin_id: String,
        code: Option<String>,
        manifest: Option<PluginManifest>,
        reply: SyncSender<Result<(), String>>,
    },
    ListPlugins {
        host_id: u64,
        reply: SyncSender<Vec<String>>,
    },
    SyncPluginIfChanged {
        host_id: u64,
        spec: RegisteredPluginSpec,
        reply: SyncSender<Result<bool, String>>,
    },
    CallPlugin {
        host_id: u64,
        plugin_id: String,
        op: String,
        payload_json: String,
        timeout: Duration,
        reply: SyncSender<Result<JsonValue, String>>,
    },
    CallPluginRaw {
        host_id: u64,
        plugin_id: String,
        op: String,
        payload_json: String,
        timeout: Duration,
        reply: SyncSender<Result<String, String>>,
    },
    WarmSlotCount {
        host_id: u64,
        reply: SyncSender<usize>,
    },
    DropHost {
        host_id: u64,
    },
    RunCustomSource {
        script_code: String,
        header_meta: HashMap<String, String>,
        driver_js: String,
        timeout: Duration,
        reply: SyncSender<Result<JsonValue, String>>,
    },
}

struct WorkerState {
    plugins: HashMap<(u64, String), RegisteredPluginEntry>,
    ephemeral: HashMap<String, CustomSourceSlot>,
    lru_seq: u64,
    rt_handle: tokio::runtime::Handle,
}

impl WorkerState {
    fn new() -> Self {
        Self {
            plugins: HashMap::new(),
            ephemeral: HashMap::new(),
            lru_seq: 0,
            rt_handle: JS_HTTP_RUNTIME.handle().clone(),
        }
    }

    fn next_lru(&mut self) -> u64 {
        self.lru_seq = self.lru_seq.wrapping_add(1);
        self.lru_seq
    }

    fn handle_cmd(&mut self, cmd: HostCmd) {
        match cmd {
            HostCmd::Ping { reply } => {
                let _ = reply.send(current_os_thread_id());
            }
            HostCmd::LoadPlugin {
                host_id,
                spec,
                reply,
            } => {
                let res = self.build_plugin_slot(&spec, INIT_HOOK_TIMEOUT).map(|slot| {
                    let key = (host_id, spec.plugin_id.clone());
                    self.plugins.insert(
                        key,
                        RegisteredPluginEntry {
                            spec,
                            slot: Some(slot),
                        },
                    );
                });
                let _ = reply.send(res);
            }
            HostCmd::UnloadPlugin {
                host_id,
                plugin_id,
                reply,
            } => {
                let removed = self.plugins.remove(&(host_id, plugin_id)).is_some();
                let _ = reply.send(removed);
            }
            HostCmd::ReloadPlugin {
                host_id,
                plugin_id,
                code,
                manifest,
                reply,
            } => {
                let key = (host_id, plugin_id.clone());
                let res = match self.plugins.get(&key).map(|e| e.spec.clone()) {
                    None => Err(format!("plugin '{plugin_id}' is not loaded")),
                    Some(mut spec) => {
                        if let Some(m) = manifest {
                            spec.manifest = m;
                        }
                        let new_code_res = match code {
                            Some(c) => {
                                if c.len() > MAX_PLUGIN_SCRIPT_BYTES {
                                    Err(format!(
                                        "plugin script exceeds {} MiB limit",
                                        MAX_PLUGIN_SCRIPT_BYTES / (1024 * 1024)
                                    ))
                                } else {
                                    Ok(c)
                                }
                            }
                            None => match spec.manifest.entry.as_deref() {
                                Some(entry) => read_plugin_entry_safe(&spec.dir, entry),
                                None => Ok(spec.code.clone()),
                            },
                        };
                        match new_code_res {
                            Ok(c) => {
                                spec.code_sha256 = crate::updater::sha256_hex(c.as_bytes());
                                spec.code = c;
                                // Drop old slot before creating the replacement to avoid peak 2x heap.
                                if let Some(entry) = self.plugins.get_mut(&key) {
                                    entry.slot = None;
                                }
                                self.build_plugin_slot(&spec, INIT_HOOK_TIMEOUT).map(|slot| {
                                    self.plugins.insert(
                                        key,
                                        RegisteredPluginEntry {
                                            spec,
                                            slot: Some(slot),
                                        },
                                    );
                                })
                            }
                            Err(e) => Err(e),
                        }
                    }
                };
                let _ = reply.send(res);
            }
            HostCmd::ListPlugins { host_id, reply } => {
                let mut ids: Vec<String> = self
                    .plugins
                    .keys()
                    .filter(|(hid, _)| *hid == host_id)
                    .map(|(_, pid)| pid.clone())
                    .collect();
                ids.sort();
                let _ = reply.send(ids);
            }
            HostCmd::SyncPluginIfChanged {
                host_id,
                spec,
                reply,
            } => {
                let key = (host_id, spec.plugin_id.clone());
                if let Some(existing) = self.plugins.get(&key) {
                    if existing.spec.code_sha256 == spec.code_sha256
                        && existing.spec.manifest == spec.manifest
                        && existing.spec.dir == spec.dir
                    {
                        let _ = reply.send(Ok(false));
                        return;
                    }
                }
                if let Some(entry) = self.plugins.get_mut(&key) {
                    entry.slot = None;
                }
                let res = match self.build_plugin_slot(&spec, INIT_HOOK_TIMEOUT) {
                    Ok(slot) => {
                        self.plugins.insert(
                            key,
                            RegisteredPluginEntry {
                                spec,
                                slot: Some(slot),
                            },
                        );
                        Ok(true)
                    }
                    Err(e) => {
                        self.plugins.remove(&key);
                        Err(e)
                    }
                };
                let _ = reply.send(res);
            }
            HostCmd::CallPlugin {
                host_id,
                plugin_id,
                op,
                payload_json,
                timeout,
                reply,
            } => {
                LAST_PLUGIN_HOOK_TID.store(current_os_thread_id(), Ordering::Release);
                let res = self.invoke_plugin_json(host_id, &plugin_id, &op, &payload_json, timeout);
                let _ = reply.send(res);
            }
            HostCmd::CallPluginRaw {
                host_id,
                plugin_id,
                op,
                payload_json,
                timeout,
                reply,
            } => {
                LAST_PLUGIN_HOOK_TID.store(current_os_thread_id(), Ordering::Release);
                let res = self.invoke_plugin_raw(host_id, &plugin_id, &op, &payload_json, timeout);
                let _ = reply.send(res);
            }
            HostCmd::WarmSlotCount { host_id, reply } => {
                let count = self
                    .plugins
                    .iter()
                    .filter(|((hid, _), entry)| *hid == host_id && entry.slot.is_some())
                    .count();
                let _ = reply.send(count);
            }
            HostCmd::DropHost { host_id } => {
                self.plugins.retain(|(hid, _), _| *hid != host_id);
            }
            HostCmd::RunCustomSource {
                script_code,
                header_meta,
                driver_js,
                timeout,
                reply,
            } => {
                LAST_CUSTOM_SOURCE_TID.store(current_os_thread_id(), Ordering::Release);
                let res = self.run_custom_source(&script_code, &header_meta, &driver_js, timeout);
                let _ = reply.send(res);
            }
        }
    }

    fn build_plugin_slot(
        &self,
        spec: &RegisteredPluginSpec,
        timeout: Duration,
    ) -> Result<JsPluginSlot, String> {
        let rt = Runtime::new().map_err(|e| format!("failed to create QuickJS runtime: {e}"))?;
        rt.set_memory_limit(JS_MEMORY_LIMIT_BYTES);
        rt.set_max_stack_size(JS_MAX_STACK_BYTES);
        let guard = Arc::new(CallGuardState::new());
        install_interrupt_handler(&rt, &guard);

        let ctx = Context::full(&rt).map_err(|e| {
            rt.set_interrupt_handler(None);
            format!("failed to create QuickJS context: {e}")
        })?;

        let init_res: Result<Persistent<Function<'static>>, String> = {
            let _active = guard.arm(timeout);
            ctx.with(|ctx| {
                let bridge = build_plugin_bridge_object(
                    &ctx,
                    &spec.plugin_id,
                    &spec.manifest.allow_hosts,
                    &spec.data_root,
                    Arc::clone(&guard),
                    self.rt_handle.clone(),
                )?;

                let mut boot_opts = EvalOptions::default();
                boot_opts.global = true;
                boot_opts.strict = true;
                boot_opts.filename = Some("amlight_plugin_bootstrap.js".to_string());
                let bootstrap_fn: Function<'_> = ctx
                    .eval_with_options(PLUGIN_BOOTSTRAP_JS, boot_opts)
                    .map_err(|e| extract_plugin_error(&ctx, e, &guard.timed_out).0)?;

                let dispatch_fn: Function<'_> = bootstrap_fn
                    .call((
                        bridge,
                        spec.plugin_id.clone(),
                        spec.manifest.version.clone(),
                    ))
                    .map_err(|e| extract_plugin_error(&ctx, e, &guard.timed_out).0)?;

                let mut user_opts = EvalOptions::default();
                user_opts.global = true;
                user_opts.strict = false;
                user_opts.filename = Some(format!("{}.js", spec.plugin_id));
                ctx.eval_with_options::<Value<'_>, _>(spec.code.as_str(), user_opts)
                    .map_err(|e| extract_plugin_error(&ctx, e, &guard.timed_out).0)?;

                drain_plugin_jobs(&ctx, &guard.timed_out).map_err(|(msg, _)| msg)?;

                Ok(Persistent::save(&ctx, dispatch_fn))
            })
        };

        match init_res {
            Ok(dispatch) => Ok(JsPluginSlot {
                dispatch: Some(dispatch),
                context: Some(ctx),
                runtime: rt,
                guard,
            }),
            Err(err) => {
                rt.set_interrupt_handler(None);
                drop(ctx);
                drop(rt);
                Err(err)
            }
        }
    }

    fn ensure_plugin_slot(&mut self, host_id: u64, plugin_id: &str) -> Result<(), String> {
        let key = (host_id, plugin_id.to_string());
        let needs_build = match self.plugins.get(&key) {
            None => return Err(format!("plugin '{plugin_id}' is not loaded")),
            Some(entry) => entry.slot.is_none(),
        };
        if needs_build {
            let spec = self
                .plugins
                .get(&key)
                .map(|e| e.spec.clone())
                .ok_or_else(|| format!("plugin '{plugin_id}' is not loaded"))?;
            let slot = self.build_plugin_slot(&spec, INIT_HOOK_TIMEOUT)?;
            if let Some(entry) = self.plugins.get_mut(&key) {
                entry.slot = Some(slot);
            }
        }
        Ok(())
    }

    fn invoke_plugin_json(
        &mut self,
        host_id: u64,
        plugin_id: &str,
        op: &str,
        payload_json: &str,
        timeout: Duration,
    ) -> Result<JsonValue, String> {
        self.ensure_plugin_slot(host_id, plugin_id)?;
        let key = (host_id, plugin_id.to_string());
        let (outcome, poisoned) = {
            let entry = self
                .plugins
                .get(&key)
                .ok_or_else(|| format!("plugin '{plugin_id}' is not loaded"))?;
            let slot = entry
                .slot
                .as_ref()
                .ok_or_else(|| format!("plugin '{plugin_id}' slot unavailable"))?;
            let ctx = slot
                .context
                .as_ref()
                .ok_or_else(|| format!("plugin '{plugin_id}' context unavailable"))?;
            let dispatch = slot
                .dispatch
                .as_ref()
                .ok_or_else(|| format!("plugin '{plugin_id}' dispatch unavailable"))?;
            let _active = slot.guard.arm(timeout);
            let res: Result<JsonValue, (String, bool)> = ctx.with(|ctx| {
                let func = dispatch
                    .clone()
                    .restore(&ctx)
                    .map_err(|e| extract_plugin_error(&ctx, e, &slot.guard.timed_out))?;
                let val: Value<'_> = func
                    .call((op, payload_json))
                    .map_err(|e| extract_plugin_error(&ctx, e, &slot.guard.timed_out))?;
                settle_plugin_json(&ctx, val, &slot.guard.timed_out)
            });
            match res {
                Ok(v) => (Ok(v), false),
                Err((msg, poison)) => (Err(msg), poison),
            }
        };
        if poisoned {
            self.evict_and_log_plugin(&key, plugin_id, outcome.as_ref().err().map(String::as_str));
        }
        outcome
    }

    fn invoke_plugin_raw(
        &mut self,
        host_id: u64,
        plugin_id: &str,
        op: &str,
        payload_json: &str,
        timeout: Duration,
    ) -> Result<String, String> {
        self.ensure_plugin_slot(host_id, plugin_id)?;
        let key = (host_id, plugin_id.to_string());
        let (outcome, poisoned) = {
            let entry = self
                .plugins
                .get(&key)
                .ok_or_else(|| format!("plugin '{plugin_id}' is not loaded"))?;
            let slot = entry
                .slot
                .as_ref()
                .ok_or_else(|| format!("plugin '{plugin_id}' slot unavailable"))?;
            let ctx = slot
                .context
                .as_ref()
                .ok_or_else(|| format!("plugin '{plugin_id}' context unavailable"))?;
            let dispatch = slot
                .dispatch
                .as_ref()
                .ok_or_else(|| format!("plugin '{plugin_id}' dispatch unavailable"))?;
            let _active = slot.guard.arm(timeout);
            let res: Result<String, (String, bool)> = ctx.with(|ctx| {
                let func = dispatch
                    .clone()
                    .restore(&ctx)
                    .map_err(|e| extract_plugin_error(&ctx, e, &slot.guard.timed_out))?;
                let val: Value<'_> = func
                    .call((op, payload_json))
                    .map_err(|e| extract_plugin_error(&ctx, e, &slot.guard.timed_out))?;
                let resolved = if let Some(promise) = val.as_promise() {
                    let p: Promise<'_> = promise.clone();
                    p.finish::<Value<'_>>()
                        .map_err(|e| extract_plugin_error(&ctx, e, &slot.guard.timed_out))?
                } else {
                    val
                };
                drain_plugin_jobs(&ctx, &slot.guard.timed_out)?;
                if resolved.is_undefined() || resolved.is_null() {
                    return Ok("[]".to_string());
                }
                if let Ok(s) = resolved.get::<String>() {
                    return Ok(s);
                }
                ctx.json_stringify(resolved)
                    .map_err(|e| extract_plugin_error(&ctx, e, &slot.guard.timed_out))?
                    .map(|s| s.to_string())
                    .transpose()
                    .map_err(|e| (format!("failed to read JS string: {e}"), false))
                    .map(|opt| opt.unwrap_or_else(|| "[]".to_string()))
            });
            match res {
                Ok(v) => (Ok(v), false),
                Err((msg, poison)) => (Err(msg), poison),
            }
        };
        if poisoned {
            self.evict_and_log_plugin(&key, plugin_id, outcome.as_ref().err().map(String::as_str));
        }
        outcome
    }

    fn evict_and_log_plugin(&mut self, key: &(u64, String), plugin_id: &str, reason: Option<&str>) {
        if let Some(entry) = self.plugins.get_mut(key) {
            entry.slot = None;
        }
        let tag = format!("plugin:{plugin_id}");
        crate::logger::warn(
            &tag,
            &format!(
                "evicted poisoned QuickJS slot (will recreate cleanly on next call): {}",
                reason.unwrap_or("timeout/OOM")
            ),
        );
    }

    fn run_custom_source(
        &mut self,
        script_code: &str,
        header_meta: &HashMap<String, String>,
        driver_js: &str,
        timeout: Duration,
    ) -> Result<JsonValue, String> {
        let cache_key = crate::updater::sha256_hex(script_code.as_bytes());
        let lru = self.next_lru();

        if !self.ephemeral.contains_key(&cache_key) {
            let slot = self.build_custom_source_slot(script_code, header_meta, timeout, lru)?;
            if self.ephemeral.len() >= EPHEMERAL_SLOT_CAP {
                if let Some(oldest_key) = self
                    .ephemeral
                    .iter()
                    .min_by_key(|(_, s)| s.last_used)
                    .map(|(k, _)| k.clone())
                {
                    self.ephemeral.remove(&oldest_key);
                }
            }
            self.ephemeral.insert(cache_key.clone(), slot);
        }

        let (outcome, should_evict) = {
            let slot = self
                .ephemeral
                .get_mut(&cache_key)
                .ok_or_else(|| "custom source slot missing".to_string())?;
            slot.last_used = lru;
            let ctx = slot
                .context
                .as_ref()
                .ok_or_else(|| "custom source context unavailable".to_string())?;
            let _active = slot.guard.arm(timeout);
            let res = ctx.with(|ctx| -> Result<JsonValue, String> {
                let _ = ctx.eval::<(), _>(
                    "if (typeof globalThis.__amlight_reset_call === 'function') globalThis.__amlight_reset_call();",
                );
                let mut drv_opts = EvalOptions::default();
                drv_opts.global = true;
                drv_opts.strict = false;
                drv_opts.filename = Some("amlight_driver.js".to_string());
                let val = ctx
                    .eval_with_options::<Value<'_>, _>(driver_js, drv_opts)
                    .map_err(|e| extract_js_error(&ctx, e, &slot.guard.timed_out))?;
                settle_js_value_to_json(&ctx, val, &slot.guard.timed_out)
            });
            let poison = match &res {
                Ok(_) => false,
                Err(msg) => {
                    is_poisoning_error(slot.guard.timed_out.load(Ordering::Acquire), None, msg)
                        || msg.contains("异步任务执行失败")
                }
            };
            (res, poison)
        };

        if should_evict {
            self.ephemeral.remove(&cache_key);
        }
        outcome
    }

    fn build_custom_source_slot(
        &self,
        script_code: &str,
        header_meta: &HashMap<String, String>,
        timeout: Duration,
        lru: u64,
    ) -> Result<CustomSourceSlot, String> {
        let rt = Runtime::new().map_err(|e| format!("创建 QuickJS 引擎失败: {e}"))?;
        rt.set_memory_limit(JS_MEMORY_LIMIT_BYTES);
        rt.set_max_stack_size(JS_MAX_STACK_BYTES);
        let guard = Arc::new(CallGuardState::new());
        install_interrupt_handler(&rt, &guard);

        let ctx = Context::full(&rt).map_err(|e| {
            rt.set_interrupt_handler(None);
            format!("创建 QuickJS 上下文失败: {e}")
        })?;

        let init_res = {
            let _active = guard.arm(timeout);
            ctx.with(|ctx| -> Result<(), String> {
                install_rust_bridges(&ctx, Arc::clone(&guard), self.rt_handle.clone())?;

                let mut shim_opts = EvalOptions::default();
                shim_opts.global = true;
                shim_opts.strict = false;
                shim_opts.filename = Some("amlight_shim.js".to_string());
                ctx.eval_with_options::<(), _>(JS_BOOTSTRAP_SHIM, shim_opts)
                    .map_err(|e| extract_js_error(&ctx, e, &guard.timed_out))?;

                let info_json = serde_json::json!({
                    "name": header_meta.get("name").cloned().unwrap_or_default(),
                    "description": header_meta.get("description").cloned().unwrap_or_default(),
                    "version": header_meta.get("version").cloned().unwrap_or_default(),
                    "author": header_meta.get("author").cloned().unwrap_or_default(),
                    "homepage": header_meta.get("homepage").cloned().unwrap_or_default(),
                });
                let set_info_script = format!(
                    "Object.assign(globalThis.lx.currentScriptInfo, {}); globalThis.__amlight_state.headerMeta = {};",
                    info_json, info_json
                );
                ctx.eval::<(), _>(set_info_script)
                    .map_err(|e| extract_js_error(&ctx, e, &guard.timed_out))?;

                let mut user_opts = EvalOptions::default();
                user_opts.global = true;
                user_opts.strict = false;
                user_opts.filename = Some("custom_source.js".to_string());
                ctx.eval_with_options::<Value<'_>, _>(script_code, user_opts)
                    .map_err(|e| extract_js_error(&ctx, e, &guard.timed_out))?;

                if let Err(job_err) = ctx.drain_jobs() {
                    if guard.timed_out.load(Ordering::Acquire) {
                        return Err("脚本初始化超时，已安全终止".to_string());
                    }
                    if let Ok(v) = job_err.into_value(&ctx) {
                        let _ = ctx.throw(v);
                        return Err(extract_js_error(
                            &ctx,
                            rquickjs::Error::Exception,
                            &guard.timed_out,
                        ));
                    }
                    return Err("脚本初始化异步任务失败".to_string());
                }
                Ok(())
            })
        };

        match init_res {
            Ok(()) => Ok(CustomSourceSlot {
                context: Some(ctx),
                runtime: rt,
                guard,
                last_used: lru,
            }),
            Err(err) => {
                rt.set_interrupt_handler(None);
                drop(ctx);
                drop(rt);
                Err(err)
            }
        }
    }
}

fn extract_plugin_error(ctx: &Ctx<'_>, err: rquickjs::Error, timed_out: &AtomicBool) -> (String, bool) {
    let is_timed_out = timed_out.load(Ordering::Acquire);
    if is_timed_out {
        return ("plugin execution timed out".to_string(), true);
    }
    match &err {
        rquickjs::Error::Allocation => (
            "plugin exceeded 32 MiB memory limit (out of memory)".to_string(),
            true,
        ),
        rquickjs::Error::Exception => {
            let exc = ctx.catch();
            if exc.is_null() || exc.is_undefined() {
                return (
                    "plugin exception (possible out of memory)".to_string(),
                    true,
                );
            }
            if let Some(obj) = exc.as_object() {
                let name: Option<String> = obj.get("name").ok();
                let msg: Option<String> = obj.get("message").ok();
                if let Some(m) = msg {
                    let full = match name {
                        Some(n) if !n.is_empty() => format!("{n}: {m}"),
                        _ => m,
                    };
                    let poison = is_poisoning_error(false, None, &full);
                    return (full, poison);
                }
            }
            if let Ok(s) = exc.get::<String>() {
                let poison = is_poisoning_error(false, None, &s);
                return (s, poison);
            }
            ("plugin JavaScript exception".to_string(), false)
        }
        other => {
            let msg = format!("plugin QuickJS error: {other}");
            let poison = is_poisoning_error(false, Some(&err), &msg);
            (msg, poison)
        }
    }
}

fn drain_plugin_jobs(ctx: &Ctx<'_>, timed_out: &AtomicBool) -> Result<(), (String, bool)> {
    if let Err(job_err) = ctx.drain_jobs() {
        if timed_out.load(Ordering::Acquire) {
            return Err(("plugin execution timed out".to_string(), true));
        }
        if let Ok(v) = job_err.into_value(ctx) {
            let _ = ctx.throw(v);
            let (msg, poison) = extract_plugin_error(ctx, rquickjs::Error::Exception, timed_out);
            return Err((msg, poison || true));
        }
        return Err(("plugin async job execution failed".to_string(), true));
    }
    Ok(())
}

fn settle_plugin_json<'js>(
    ctx: &Ctx<'js>,
    val: Value<'js>,
    timed_out: &AtomicBool,
) -> Result<JsonValue, (String, bool)> {
    let resolved = if let Some(promise) = val.as_promise() {
        let p: Promise<'_> = promise.clone();
        p.finish::<Value<'_>>()
            .map_err(|e| extract_plugin_error(ctx, e, timed_out))?
    } else {
        val
    };
    drain_plugin_jobs(ctx, timed_out)?;
    if resolved.is_undefined() || resolved.is_null() {
        return Ok(JsonValue::Null);
    }
    let json_str = ctx
        .json_stringify(resolved)
        .map_err(|e| extract_plugin_error(ctx, e, timed_out))?
        .map(|s| s.to_string())
        .transpose()
        .map_err(|e| (format!("failed to read plugin JSON string: {e}"), false))?;
    match json_str {
        Some(s) => serde_json::from_str(&s)
            .map_err(|e| (format!("failed to parse plugin return JSON: {e}"), false)),
        None => Ok(JsonValue::Null),
    }
}

fn build_plugin_bridge_object<'js>(
    ctx: &Ctx<'js>,
    plugin_id: &str,
    allow_hosts: &[String],
    data_root: &DataRoot,
    guard: Arc<CallGuardState>,
    rt_handle: tokio::runtime::Handle,
) -> Result<Object<'js>, String> {
    let obj = Object::new(ctx.clone()).map_err(|e| e.to_string())?;

    let allow_owned = allow_hosts.to_vec();
    let http_fn = Function::new(ctx.clone(), move |req_json: String| -> String {
        let remaining = guard.remaining_or(NETWORK_HOOK_TIMEOUT);
        let deadline = Instant::now() + remaining;
        execute_bridged_http_with_policy(
            &req_json,
            deadline,
            &guard.http_requests,
            &rt_handle,
            Some(&allow_owned),
        )
    })
    .map_err(|e| e.to_string())?;
    obj.set("http", http_fn).map_err(|e| e.to_string())?;

    let md5_fn = Function::new(ctx.clone(), |s: String| -> String {
        crate::listen_together::md5_hex(s.as_bytes())
    })
    .map_err(|e| e.to_string())?;
    obj.set("md5", md5_fn).map_err(|e| e.to_string())?;

    let sha256_fn = Function::new(ctx.clone(), |s: String| -> String {
        crate::updater::sha256_hex(s.as_bytes())
    })
    .map_err(|e| e.to_string())?;
    obj.set("sha256", sha256_fn).map_err(|e| e.to_string())?;

    let hmac_fn = Function::new(ctx.clone(), |key: String, msg: String| -> String {
        hmac_sha256_hex(key.as_bytes(), msg.as_bytes())
    })
    .map_err(|e| e.to_string())?;
    obj.set("hmacSha256", hmac_fn).map_err(|e| e.to_string())?;

    let aes_enc = Function::new(
        ctx.clone(),
        |ctx: Ctx<'_>, plain: String, key: String, iv: String, mode: String| -> rquickjs::Result<String> {
            let out = aes128_encrypt_bytes(plain.as_bytes(), &mode, key.as_bytes(), iv.as_bytes())
                .map_err(|e| Exception::throw_message(&ctx, &e))?;
            Ok(base64::engine::general_purpose::STANDARD.encode(out))
        },
    )
    .map_err(|e| e.to_string())?;
    obj.set("aesEncrypt", aes_enc).map_err(|e| e.to_string())?;

    let aes_dec = Function::new(
        ctx.clone(),
        |ctx: Ctx<'_>, b64: String, key: String, iv: String, mode: String| -> rquickjs::Result<String> {
            let raw = base64::engine::general_purpose::STANDARD
                .decode(b64.trim())
                .map_err(|e| Exception::throw_message(&ctx, &format!("invalid base64: {e}")))?;
            let plain = aes128_decrypt_bytes(&raw, &mode, key.as_bytes(), iv.as_bytes())
                .map_err(|e| Exception::throw_message(&ctx, &e))?;
            String::from_utf8(plain)
                .map_err(|e| Exception::throw_message(&ctx, &format!("decrypted bytes are not UTF-8: {e}")))
        },
    )
    .map_err(|e| e.to_string())?;
    obj.set("aesDecrypt", aes_dec).map_err(|e| e.to_string())?;

    let b64_enc = Function::new(ctx.clone(), |s: String| -> String {
        base64::engine::general_purpose::STANDARD.encode(s.as_bytes())
    })
    .map_err(|e| e.to_string())?;
    obj.set("base64Encode", b64_enc)
        .map_err(|e| e.to_string())?;

    let b64_dec = Function::new(ctx.clone(), |ctx: Ctx<'_>, b64: String| -> rquickjs::Result<String> {
        let raw = base64::engine::general_purpose::STANDARD
            .decode(b64.trim())
            .map_err(|e| Exception::throw_message(&ctx, &format!("invalid base64: {e}")))?;
        String::from_utf8(raw)
            .map_err(|e| Exception::throw_message(&ctx, &format!("decoded bytes are not UTF-8: {e}")))
    })
    .map_err(|e| e.to_string())?;
    obj.set("base64Decode", b64_dec)
        .map_err(|e| e.to_string())?;

    // Scoped `am.storage`
    let pid_sg = plugin_id.to_string();
    let root_sg = data_root.clone();
    let storage_get = Function::new(ctx.clone(), move |ctx: Ctx<'_>, key: String| -> rquickjs::Result<String> {
        validate_key("storage", &key).map_err(|e| Exception::throw_message(&ctx, &e))?;
        let map = read_storage_map(&root_sg, &pid_sg)
            .map_err(|e| Exception::throw_message(&ctx, &e))?;
        match map.get(&key) {
            Some(v) => serde_json::to_string(v)
                .map_err(|e| Exception::throw_message(&ctx, &e.to_string())),
            None => Ok(String::new()),
        }
    })
    .map_err(|e| e.to_string())?;
    obj.set("storageGet", storage_get)
        .map_err(|e| e.to_string())?;

    let pid_ss = plugin_id.to_string();
    let root_ss = data_root.clone();
    let storage_set = Function::new(
        ctx.clone(),
        move |ctx: Ctx<'_>, key: String, val_json: String| -> rquickjs::Result<()> {
            validate_key("storage", &key).map_err(|e| Exception::throw_message(&ctx, &e))?;
            if val_json.len() > MAX_PLUGIN_STORAGE_BYTES {
                return Err(Exception::throw_message(
                    &ctx,
                    "plugin storage exceeds 4 MiB limit",
                ));
            }
            let val: JsonValue = serde_json::from_str(&val_json)
                .map_err(|e| Exception::throw_message(&ctx, &format!("invalid JSON value: {e}")))?;
            let mut map = read_storage_map(&root_ss, &pid_ss)
                .map_err(|e| Exception::throw_message(&ctx, &e))?;
            map.insert(key, val);
            write_storage_map(&root_ss, &pid_ss, &map)
                .map_err(|e| Exception::throw_message(&ctx, &e))
        },
    )
    .map_err(|e| e.to_string())?;
    obj.set("storageSet", storage_set)
        .map_err(|e| e.to_string())?;

    let pid_sr = plugin_id.to_string();
    let root_sr = data_root.clone();
    let storage_remove = Function::new(ctx.clone(), move |ctx: Ctx<'_>, key: String| -> rquickjs::Result<bool> {
        validate_key("storage", &key).map_err(|e| Exception::throw_message(&ctx, &e))?;
        let mut map = read_storage_map(&root_sr, &pid_sr)
            .map_err(|e| Exception::throw_message(&ctx, &e))?;
        let removed = map.remove(&key).is_some();
        if removed {
            write_storage_map(&root_sr, &pid_sr, &map)
                .map_err(|e| Exception::throw_message(&ctx, &e))?;
        }
        Ok(removed)
    })
    .map_err(|e| e.to_string())?;
    obj.set("storageRemove", storage_remove)
        .map_err(|e| e.to_string())?;

    let pid_sk = plugin_id.to_string();
    let root_sk = data_root.clone();
    let storage_keys = Function::new(ctx.clone(), move |ctx: Ctx<'_>| -> rquickjs::Result<Vec<String>> {
        let map = read_storage_map(&root_sk, &pid_sk)
            .map_err(|e| Exception::throw_message(&ctx, &e))?;
        Ok(map.into_keys().collect())
    })
    .map_err(|e| e.to_string())?;
    obj.set("storageKeys", storage_keys)
        .map_err(|e| e.to_string())?;

    // Scoped `am.secrets` (DPAPI per-plugin entropy via `SecretStore`)
    let pid_sec_g = plugin_id.to_string();
    let root_sec_g = data_root.clone();
    let secret_get = Function::new(ctx.clone(), move |ctx: Ctx<'_>, key: String| -> rquickjs::Result<Option<String>> {
        validate_key("secret", &key).map_err(|e| Exception::throw_message(&ctx, &e))?;
        let store = SecretStore::load_from(root_sec_g.secrets_path());
        Ok(store.get_secret(&pid_sec_g, &key))
    })
    .map_err(|e| e.to_string())?;
    obj.set("secretGet", secret_get)
        .map_err(|e| e.to_string())?;

    let pid_sec_s = plugin_id.to_string();
    let root_sec_s = data_root.clone();
    let secret_set = Function::new(
        ctx.clone(),
        move |ctx: Ctx<'_>, key: String, value: String| -> rquickjs::Result<()> {
            validate_key("secret", &key).map_err(|e| Exception::throw_message(&ctx, &e))?;
            let mut store = SecretStore::load_from(root_sec_s.secrets_path());
            store
                .set_secret(&pid_sec_s, &key, &value)
                .map_err(|e| Exception::throw_message(&ctx, &e))?;
            store
                .save_atomic()
                .map_err(|e| Exception::throw_message(&ctx, &e))
        },
    )
    .map_err(|e| e.to_string())?;
    obj.set("secretSet", secret_set)
        .map_err(|e| e.to_string())?;

    let pid_sec_h = plugin_id.to_string();
    let root_sec_h = data_root.clone();
    let secret_has = Function::new(ctx.clone(), move |ctx: Ctx<'_>, key: String| -> rquickjs::Result<bool> {
        validate_key("secret", &key).map_err(|e| Exception::throw_message(&ctx, &e))?;
        let store = SecretStore::load_from(root_sec_h.secrets_path());
        Ok(store.has_secret(&pid_sec_h, &key))
    })
    .map_err(|e| e.to_string())?;
    obj.set("secretHas", secret_has)
        .map_err(|e| e.to_string())?;

    let pid_sec_d = plugin_id.to_string();
    let root_sec_d = data_root.clone();
    let secret_del = Function::new(ctx.clone(), move |ctx: Ctx<'_>, key: String| -> rquickjs::Result<bool> {
        validate_key("secret", &key).map_err(|e| Exception::throw_message(&ctx, &e))?;
        let mut store = SecretStore::load_from(root_sec_d.secrets_path());
        let removed = store.delete_secret(&pid_sec_d, &key);
        if removed {
            store
                .save_atomic()
                .map_err(|e| Exception::throw_message(&ctx, &e))?;
        }
        Ok(removed)
    })
    .map_err(|e| e.to_string())?;
    obj.set("secretDelete", secret_del)
        .map_err(|e| e.to_string())?;

    // Read-only `am.config`
    let pid_cg = plugin_id.to_string();
    let root_cg = data_root.clone();
    let config_get = Function::new(ctx.clone(), move |ctx: Ctx<'_>, key: String| -> rquickjs::Result<String> {
        validate_key("config", &key).map_err(|e| Exception::throw_message(&ctx, &e))?;
        let store = PluginConfigStore::new(root_cg.configs_dir());
        let map = store
            .read(&pid_cg)
            .map_err(|e| Exception::throw_message(&ctx, &e))?;
        match map.get(&key) {
            Some(v) => serde_json::to_string(v)
                .map_err(|e| Exception::throw_message(&ctx, &e.to_string())),
            None => Ok(String::new()),
        }
    })
    .map_err(|e| e.to_string())?;
    obj.set("configGet", config_get)
        .map_err(|e| e.to_string())?;

    let pid_ca = plugin_id.to_string();
    let root_ca = data_root.clone();
    let config_all = Function::new(ctx.clone(), move |ctx: Ctx<'_>| -> rquickjs::Result<String> {
        let store = PluginConfigStore::new(root_ca.configs_dir());
        let map = store
            .read(&pid_ca)
            .map_err(|e| Exception::throw_message(&ctx, &e))?;
        serde_json::to_string(&map).map_err(|e| Exception::throw_message(&ctx, &e.to_string()))
    })
    .map_err(|e| e.to_string())?;
    obj.set("configAll", config_all)
        .map_err(|e| e.to_string())?;

    // Tagged `am.log`
    let log_tag = format!("plugin:{plugin_id}");
    let log_fn = Function::new(ctx.clone(), move |level: String, message: String| {
        let msg = truncate_utf8(&message, MAX_LOG_MESSAGE_BYTES);
        match level.trim().to_ascii_lowercase().as_str() {
            "error" | "err" => crate::logger::error(&log_tag, msg),
            "warn" | "warning" => crate::logger::warn(&log_tag, msg),
            _ => crate::logger::info(&log_tag, msg),
        }
    })
    .map_err(|e| e.to_string())?;
    obj.set("log", log_fn).map_err(|e| e.to_string())?;

    Ok(obj)
}

struct ResidentWorkerHandle {
    tx: Sender<HostCmd>,
    thread_id: u64,
}

static RESIDENT_WORKER: Lazy<ResidentWorkerHandle> = Lazy::new(|| {
    Lazy::force(&MONOTONIC_EPOCH);
    let (tx, rx) = mpsc::channel::<HostCmd>();
    let (ready_tx, ready_rx) = mpsc::sync_channel::<u64>(1);
    std::thread::Builder::new()
        .name("amlight-qjs-host".to_string())
        .stack_size(WORKER_STACK_BYTES)
        .spawn(move || {
            let tid = current_os_thread_id();
            let _ = ready_tx.send(tid);
            let mut state = WorkerState::new();
            while let Ok(cmd) = rx.recv() {
                state.handle_cmd(cmd);
            }
        })
        .expect("spawn resident QuickJS host thread");
    let thread_id = ready_rx
        .recv()
        .expect("resident QuickJS host thread startup");
    ResidentWorkerHandle { tx, thread_id }
});

fn send_and_recv<T, F>(make_cmd: F) -> Result<T, String>
where
    F: FnOnce(SyncSender<T>) -> HostCmd,
{
    let (reply_tx, reply_rx) = mpsc::sync_channel(1);
    RESIDENT_WORKER
        .tx
        .send(make_cmd(reply_tx))
        .map_err(|_| "resident QuickJS host thread is unavailable".to_string())?;
    reply_rx
        .recv()
        .map_err(|_| "resident QuickJS host thread terminated before replying".to_string())
}

/// Returns the OS thread ID of the single lazy resident QuickJS worker thread (`amlight-qjs-host`).
pub fn global_resident_worker_thread_id() -> u64 {
    RESIDENT_WORKER.thread_id
}

/// Dispatches an ephemeral `custom_sources` script (LX Music / MusicFree / SimpleJs) onto the
/// single resident QuickJS worker thread, reusing a SHA-256-cached isolated `(Runtime, Context)`.
pub(crate) fn run_custom_source_js(
    script_code: &str,
    header_meta: &HashMap<String, String>,
    driver_js: &str,
    timeout: Duration,
) -> Result<JsonValue, String> {
    send_and_recv(|reply| HostCmd::RunCustomSource {
        script_code: script_code.to_string(),
        header_meta: header_meta.clone(),
        driver_js: driver_js.to_string(),
        timeout,
        reply,
    })?
}

// ============================================================================
// Public `JsPluginHost` Handle
// ============================================================================

/// Thread-safe handle to the single resident QuickJS 5-in-1 script plugin host.
///
/// Multiple isolated hosts created via [`JsPluginHost::new_for_test`] share the exact same single
/// `"amlight-qjs-host"` OS worker thread while keeping completely separate plugin slots (keyed by
/// unique `host_id`) and isolated storage/secrets/config directories.
pub struct JsPluginHost {
    host_id: u64,
    data_root: DataRoot,
}

static GLOBAL_JS_HOST: Lazy<Arc<JsPluginHost>> = Lazy::new(|| {
    Arc::new(JsPluginHost {
        host_id: 0,
        data_root: DataRoot::DefaultPaths,
    })
});

impl JsPluginHost {
    /// Returns the process-wide default [`JsPluginHost`] (backed by `crate::paths` plugin dirs).
    pub fn global() -> &'static Arc<Self> {
        &GLOBAL_JS_HOST
    }

    /// Creates an isolated [`JsPluginHost`] whose `am.storage`, `am.secrets`, and `am.config` live
    /// under `base_data_dir` (matching [`PluginRegistry::open_at`]), never touching `%APPDATA%`.
    /// Dropping the returned host automatically unloads all of its plugin slots from the shared
    /// resident worker thread.
    pub fn new_for_test(base_data_dir: impl AsRef<Path>) -> Self {
        let host_id = NEXT_HOST_ID.fetch_add(1, Ordering::Relaxed);
        Self {
            host_id,
            data_root: DataRoot::Explicit(base_data_dir.as_ref().to_path_buf()),
        }
    }

    /// Returns the OS thread ID of the underlying `"amlight-qjs-host"` worker thread (verified via
    /// live round-trip ping).
    pub fn resident_worker_thread_id(&self) -> u64 {
        send_and_recv(|reply| HostCmd::Ping { reply }).unwrap_or(RESIDENT_WORKER.thread_id)
    }

    /// Loads (or replaces) a JS plugin from its validated `manifest` and UTF-8 `code`.
    pub fn load_plugin_from_manifest(
        &self,
        dir: impl AsRef<Path>,
        manifest: PluginManifest,
        code: impl Into<String>,
    ) -> Result<(), String> {
        let pid = PluginId::parse(&manifest.id)?;
        let code = code.into();
        if code.len() > MAX_PLUGIN_SCRIPT_BYTES {
            return Err(format!(
                "plugin '{}' script exceeds {} MiB limit",
                pid.as_str(),
                MAX_PLUGIN_SCRIPT_BYTES / (1024 * 1024)
            ));
        }
        let code_sha256 = crate::updater::sha256_hex(code.as_bytes());
        let spec = RegisteredPluginSpec {
            plugin_id: pid.as_str().to_string(),
            dir: dir.as_ref().to_path_buf(),
            manifest,
            code,
            code_sha256,
            data_root: self.data_root.clone(),
        };
        send_and_recv(|reply| HostCmd::LoadPlugin {
            host_id: self.host_id,
            spec,
            reply,
        })?
    }

    /// Unloads a registered plugin and immediately drops its QuickJS `Runtime` and `Context`.
    pub fn unload_plugin(&self, plugin_id: &str) -> bool {
        send_and_recv(|reply| HostCmd::UnloadPlugin {
            host_id: self.host_id,
            plugin_id: plugin_id.to_string(),
            reply,
        })
        .unwrap_or(false)
    }

    /// Reloads a registered plugin cleanly (re-reading `manifest.entry` when `code` is `None`).
    pub fn reload_plugin(
        &self,
        plugin_id: &str,
        code: Option<String>,
        manifest: Option<PluginManifest>,
    ) -> Result<(), String> {
        send_and_recv(|reply| HostCmd::ReloadPlugin {
            host_id: self.host_id,
            plugin_id: plugin_id.to_string(),
            code,
            manifest,
            reply,
        })?
    }

    /// Returns the sorted list of currently registered plugin IDs on this host.
    pub fn loaded_plugin_ids(&self) -> Vec<String> {
        send_and_recv(|reply| HostCmd::ListPlugins {
            host_id: self.host_id,
            reply,
        })
        .unwrap_or_default()
    }

    /// Returns `true` if `plugin_id` is currently registered on this host.
    pub fn is_plugin_loaded(&self, plugin_id: &str) -> bool {
        self.loaded_plugin_ids().iter().any(|id| id == plugin_id)
    }

    /// Returns the number of registered plugins that currently have a live (warm) QuickJS runtime.
    pub fn warm_slot_count(&self) -> usize {
        send_and_recv(|reply| HostCmd::WarmSlotCount {
            host_id: self.host_id,
            reply,
        })
        .unwrap_or(0)
    }

    /// Synchronizes loaded JS plugins with `registry`, strictly honoring
    /// [`PluginRegistry::is_effectively_enabled`] (so Safe Mode leaves zero plugins loaded).
    ///
    /// Returns `(plugin_id, error)` for any enabled JS plugin whose script failed to read or load.
    pub fn sync_from_registry(&self, registry: &PluginRegistry) -> Vec<(String, String)> {
        let summaries = registry.list();
        let mut desired: HashSet<String> = HashSet::new();
        let mut errors: Vec<(String, String)> = Vec::new();

        for summary in &summaries {
            if !registry.is_effectively_enabled(&summary.id) {
                continue;
            }
            let Some(manifest) = summary.manifest.as_ref() else {
                continue;
            };
            if !is_js_host_plugin(manifest) {
                continue;
            }
            let Some(entry) = manifest.entry.as_deref() else {
                continue;
            };
            desired.insert(summary.id.clone());

            match read_plugin_entry_safe(&summary.dir, entry) {
                Ok(code) => {
                    let code_sha256 = crate::updater::sha256_hex(code.as_bytes());
                    let spec = RegisteredPluginSpec {
                        plugin_id: summary.id.clone(),
                        dir: summary.dir.clone(),
                        manifest: manifest.clone(),
                        code,
                        code_sha256,
                        data_root: self.data_root.clone(),
                    };
                    match send_and_recv(|reply| HostCmd::SyncPluginIfChanged {
                        host_id: self.host_id,
                        spec,
                        reply,
                    }) {
                        Ok(Ok(_)) => {}
                        Ok(Err(e)) | Err(e) => {
                            crate::logger::warn(
                                &format!("plugin:{}", summary.id),
                                &format!("failed to load JS plugin during sync: {e}"),
                            );
                            errors.push((summary.id.clone(), e));
                        }
                    }
                }
                Err(e) => {
                    let _ = self.unload_plugin(&summary.id);
                    crate::logger::warn(
                        &format!("plugin:{}", summary.id),
                        &format!("failed to read JS plugin entry during sync: {e}"),
                    );
                    errors.push((summary.id.clone(), e));
                }
            }
        }

        for loaded_id in self.loaded_plugin_ids() {
            if !desired.contains(&loaded_id) {
                let _ = self.unload_plugin(&loaded_id);
            }
        }

        errors
    }

    fn call_json(
        &self,
        plugin_id: &str,
        op: &str,
        payload: &JsonValue,
        timeout: Duration,
    ) -> Result<JsonValue, String> {
        let payload_json = serde_json::to_string(payload)
            .map_err(|e| format!("failed to serialize plugin hook payload: {e}"))?;
        send_and_recv(|reply| HostCmd::CallPlugin {
            host_id: self.host_id,
            plugin_id: plugin_id.to_string(),
            op: op.to_string(),
            payload_json,
            timeout,
            reply,
        })?
    }

    // ---- 1. `music_source` ----

    pub fn music_home(&self, plugin_id: &str) -> Result<PluginHomePage, String> {
        let val = self.call_json(
            plugin_id,
            "music.home",
            &JsonValue::Null,
            NETWORK_HOOK_TIMEOUT,
        )?;
        if val.is_null() {
            return Ok(PluginHomePage::default());
        }
        serde_json::from_value(val)
            .map_err(|e| format!("plugin '{plugin_id}' invalid music.home response: {e}"))
    }

    pub fn music_search(
        &self,
        plugin_id: &str,
        query: &str,
        page: u32,
        page_size: u32,
    ) -> Result<PluginSearchPage, String> {
        let page = page.max(1);
        let page_size = page_size.clamp(1, 200);
        let payload = serde_json::json!({
            "query": query,
            "page": page,
            "page_size": page_size,
        });
        let val = self.call_json(plugin_id, "music.search", &payload, NETWORK_HOOK_TIMEOUT)?;
        if val.is_null() {
            return Ok(PluginSearchPage {
                page,
                page_size,
                is_end: true,
                ..PluginSearchPage::default()
            });
        }
        if let Some(arr) = val.as_array() {
            let tracks: Vec<PluginTrack> = serde_json::from_value(JsonValue::Array(arr.clone()))
                .map_err(|e| format!("plugin '{plugin_id}' invalid music.search array: {e}"))?;
            return Ok(PluginSearchPage {
                page,
                page_size,
                is_end: tracks.len() < page_size as usize,
                total: None,
                tracks,
                ..PluginSearchPage::default()
            });
        }
        let mut parsed: PluginSearchPage = serde_json::from_value(val)
            .map_err(|e| format!("plugin '{plugin_id}' invalid music.search response: {e}"))?;
        if parsed.page == 0 {
            parsed.page = page;
        }
        if parsed.page_size == 0 {
            parsed.page_size = page_size;
        }
        Ok(parsed)
    }

    pub fn music_detail(
        &self,
        plugin_id: &str,
        kind: &str,
        id: &str,
    ) -> Result<PluginContainerDetail, String> {
        let payload = serde_json::json!({ "kind": kind, "id": id });
        let val = self.call_json(plugin_id, "music.detail", &payload, NETWORK_HOOK_TIMEOUT)?;
        let mut parsed: PluginContainerDetail = serde_json::from_value(val)
            .map_err(|e| format!("plugin '{plugin_id}' invalid music.detail response: {e}"))?;
        if parsed.id.is_empty() {
            parsed.id = id.to_string();
        }
        if parsed.kind.is_empty() {
            parsed.kind = kind.to_string();
        }
        Ok(parsed)
    }

    pub fn music_resolve_stream(
        &self,
        plugin_id: &str,
        track: &TrackRecord,
        quality: &str,
    ) -> Result<ResolvedAudioStream, String> {
        let payload = serde_json::json!({
            "track": track,
            "quality": quality,
        });
        let val = self.call_json(
            plugin_id,
            "music.resolve_stream",
            &payload,
            NETWORK_HOOK_TIMEOUT,
        )?;
        parse_resolved_audio_stream(plugin_id, quality, val)
    }

    pub fn music_auth_challenge(
        &self,
        plugin_id: &str,
    ) -> Result<Option<PluginAuthChallenge>, String> {
        let val = self.call_json(
            plugin_id,
            "music.auth_challenge",
            &JsonValue::Null,
            NETWORK_HOOK_TIMEOUT,
        )?;
        if val.is_null() {
            return Ok(None);
        }
        serde_json::from_value(val)
            .map(Some)
            .map_err(|e| format!("plugin '{plugin_id}' invalid music.auth_challenge response: {e}"))
    }

    pub fn music_auth_submit(&self, plugin_id: &str, payload: JsonValue) -> Result<bool, String> {
        let val = self.call_json(
            plugin_id,
            "music.auth_submit",
            &serde_json::json!({ "payload": payload }),
            NETWORK_HOOK_TIMEOUT,
        )?;
        Ok(val.as_bool().unwrap_or(false))
    }

    // ---- 2. `lyrics_source` ----

    pub fn fetch_lyrics(
        &self,
        plugin_id: &str,
        query: &PluginLyricsQuery,
    ) -> Result<Option<PluginLyricsDoc>, String> {
        let val = self.call_json(
            plugin_id,
            "lyrics.fetch",
            &serde_json::json!({ "query": query }),
            NETWORK_HOOK_TIMEOUT,
        )?;
        if val.is_null() {
            return Ok(None);
        }
        if let Some(raw) = val.as_str() {
            let trimmed = raw.trim().to_string();
            if trimmed.is_empty() {
                return Ok(None);
            }
            return Ok(Some(PluginLyricsDoc {
                format: PluginLyricsFormat::Lrc,
                raw: trimmed,
                lines: Vec::new(),
                source_plugin_id: plugin_id.to_string(),
            }));
        }
        let mut doc: PluginLyricsDoc = serde_json::from_value(val)
            .map_err(|e| format!("plugin '{plugin_id}' invalid lyrics.fetch response: {e}"))?;
        if doc.source_plugin_id.trim().is_empty() {
            doc.source_plugin_id = plugin_id.to_string();
        }
        Ok(Some(doc))
    }

    // ---- 3. `lyrics_transform` ----

    /// Runs each plugin in `plugin_ids` sequentially under [`HOT_HOOK_TIMEOUT`] (50 ms).
    /// Any plugin that errors, times out, or returns `null` is logged and skipped so the prior
    /// [`PluginLyricsDoc`] passes through uninterrupted.
    pub fn transform_lyrics_chain(
        &self,
        plugin_ids: &[String],
        mut doc: PluginLyricsDoc,
    ) -> PluginLyricsDoc {
        for plugin_id in plugin_ids {
            match self.call_json(
                plugin_id,
                "lyrics.transform",
                &serde_json::json!({ "doc": &doc }),
                HOT_HOOK_TIMEOUT,
            ) {
                Ok(val) if !val.is_null() => {
                    match serde_json::from_value::<PluginLyricsDoc>(val) {
                        Ok(mut next) => {
                            if next.source_plugin_id.trim().is_empty() {
                                next.source_plugin_id = doc.source_plugin_id.clone();
                            }
                            doc = next;
                        }
                        Err(e) => {
                            crate::logger::warn(
                                &format!("plugin:{plugin_id}"),
                                &format!("lyrics_transform returned invalid doc; keeping prior: {e}"),
                            );
                        }
                    }
                }
                Ok(_) => {}
                Err(e) => {
                    crate::logger::warn(
                        &format!("plugin:{plugin_id}"),
                        &format!("lyrics_transform failed; keeping prior doc: {e}"),
                    );
                }
            }
        }
        doc
    }

    // ---- 4. `comment_source` ----

    pub fn fetch_comments(
        &self,
        plugin_id: &str,
        query: &PluginCommentQuery,
    ) -> Result<PluginCommentsPage, String> {
        let val = self.call_json(
            plugin_id,
            "comments.fetch",
            &serde_json::json!({ "query": query }),
            NETWORK_HOOK_TIMEOUT,
        )?;
        let mut page: PluginCommentsPage = serde_json::from_value(val)
            .map_err(|e| format!("plugin '{plugin_id}' invalid comments.fetch response: {e}"))?;
        if page.page == 0 {
            page.page = query.page.max(1);
        }
        if page.page_size == 0 {
            page.page_size = query.page_size.max(1);
        }
        if page.total_pages == 0 {
            let total = page.total.unwrap_or(page.items.len() as u64);
            page.total_pages = total.div_ceil(u64::from(page.page_size)).max(1) as u32;
        }
        if page.source_plugin_id.trim().is_empty() {
            page.source_plugin_id = plugin_id.to_string();
        }
        Ok(page)
    }

    // ---- 5. `extension_hooks` & Settings Actions ----

    pub fn emit_event(
        &self,
        plugin_id: &str,
        event: &PluginLifecycleEvent,
    ) -> Result<(), String> {
        let _ = self.call_json(
            plugin_id,
            "ext.emit_event",
            &serde_json::json!({ "event": event }),
            HOT_HOOK_TIMEOUT,
        )?;
        Ok(())
    }

    pub fn emit_event_to_all(&self, plugin_ids: &[String], event: &PluginLifecycleEvent) {
        for plugin_id in plugin_ids {
            if let Err(e) = self.emit_event(plugin_id, event) {
                crate::logger::warn(
                    &format!("plugin:{plugin_id}"),
                    &format!("emit_event failed: {e}"),
                );
            }
        }
    }

    pub fn collect_menu_items(
        &self,
        plugin_ids: &[String],
        target: PluginMenuTarget,
        context: &JsonValue,
    ) -> Vec<PluginMenuItem> {
        let payload = serde_json::json!({
            "target": target,
            "context": context,
        });
        let mut out = Vec::new();
        for plugin_id in plugin_ids {
            match self.call_json(plugin_id, "ext.menu_items", &payload, HOT_HOOK_TIMEOUT) {
                Ok(val) if !val.is_null() => {
                    match serde_json::from_value::<Vec<PluginMenuItem>>(val) {
                        Ok(items) => {
                            for mut item in items {
                                if item.id.trim().is_empty() || item.label.trim().is_empty() {
                                    continue;
                                }
                                // Stamp authoritative owning plugin_id so plugins cannot spoof peers.
                                item.plugin_id = plugin_id.clone();
                                out.push(item);
                            }
                        }
                        Err(e) => {
                            crate::logger::warn(
                                &format!("plugin:{plugin_id}"),
                                &format!("collect_menu_items invalid payload: {e}"),
                            );
                        }
                    }
                }
                Ok(_) => {}
                Err(e) => {
                    crate::logger::warn(
                        &format!("plugin:{plugin_id}"),
                        &format!("collect_menu_items failed: {e}"),
                    );
                }
            }
        }
        out
    }

    pub fn invoke_menu_action(
        &self,
        plugin_id: &str,
        item_id: &str,
        target: PluginMenuTarget,
        context: &JsonValue,
    ) -> Result<Option<String>, String> {
        let payload = serde_json::json!({
            "item_id": item_id,
            "target": target,
            "context": context,
        });
        let val = self.call_json(plugin_id, "ext.menu_action", &payload, NETWORK_HOOK_TIMEOUT)?;
        Ok(extract_optional_message(val))
    }

    pub fn invoke_settings_action(
        &self,
        plugin_id: &str,
        key: &str,
    ) -> Result<Option<String>, String> {
        let val = self.call_json(
            plugin_id,
            "settings.action",
            &serde_json::json!({ "key": key }),
            NETWORK_HOOK_TIMEOUT,
        )?;
        Ok(extract_optional_message(val))
    }

    // ---- Phase 4 Canvas Hook ----

    /// Invokes `plugin.renderCanvas(state)` / `lyricsCanvas.render(state)` inside the plugin's
    /// warm QuickJS context under a strict `budget` (e.g. `2 ms`), returning serialized
    /// draw-command JSON.
    pub fn eval_canvas_frame(
        &self,
        plugin_id: &str,
        frame_state_json: &str,
        budget: Duration,
    ) -> Result<String, String> {
        send_and_recv(|reply| HostCmd::CallPluginRaw {
            host_id: self.host_id,
            plugin_id: plugin_id.to_string(),
            op: "canvas.render".to_string(),
            payload_json: frame_state_json.to_string(),
            timeout: budget,
            reply,
        })?
    }
}

impl Drop for JsPluginHost {
    fn drop(&mut self) {
        if self.host_id != 0 {
            let _ = RESIDENT_WORKER.tx.send(HostCmd::DropHost {
                host_id: self.host_id,
            });
        }
    }
}

fn extract_optional_message(val: JsonValue) -> Option<String> {
    if val.is_null() {
        return None;
    }
    if let Some(s) = val.as_str() {
        let trimmed = s.trim();
        return (!trimmed.is_empty()).then(|| trimmed.to_string());
    }
    if let Some(msg) = val.get("message").and_then(JsonValue::as_str) {
        let trimmed = msg.trim();
        return (!trimmed.is_empty()).then(|| trimmed.to_string());
    }
    None
}

// ============================================================================
// `MusicBackend` Adapter for JS `music_source` Plugins
// ============================================================================

/// Polymorphic [`MusicBackend`] adapter backed by a loaded JS plugin on [`JsPluginHost`].
#[derive(Clone)]
pub struct JsMusicBackendAdapter {
    pub plugin_id: String,
    pub backend_id: BackendId,
    pub display_name: String,
    pub short_label: String,
    pub accent: Color,
    pub capabilities: BackendCapabilities,
    pub host: Arc<JsPluginHost>,
}

impl JsMusicBackendAdapter {
    pub fn new(
        plugin_id: impl Into<String>,
        backend_id: BackendId,
        display_name: impl Into<String>,
        short_label: impl Into<String>,
        accent: Color,
        capabilities: BackendCapabilities,
        host: Arc<JsPluginHost>,
    ) -> Self {
        Self {
            plugin_id: plugin_id.into(),
            backend_id,
            display_name: display_name.into(),
            short_label: short_label.into(),
            accent,
            capabilities,
            host,
        }
    }

    pub fn from_manifest(
        manifest: &PluginManifest,
        backend_id: BackendId,
        host: Arc<JsPluginHost>,
    ) -> Self {
        let display = if manifest.name.trim().is_empty() {
            manifest.id.clone()
        } else {
            manifest.name.trim().to_string()
        };
        let short = manifest
            .extra
            .get("short_label")
            .and_then(JsonValue::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(|s| s.trim().to_string())
            .unwrap_or_else(|| display.clone());
        let accent = PlaybackBackend::CustomSource.accent_color();
        let capabilities = BackendCapabilities {
            supports_guest_browse: true,
            supports_quality_select: true,
            ..BackendCapabilities::default()
        };
        Self::new(
            manifest.id.clone(),
            backend_id,
            display,
            short,
            accent,
            capabilities,
            host,
        )
    }
}

impl PluginMusicSource for JsMusicBackendAdapter {
    fn home(&self) -> Result<PluginHomePage, String> {
        self.host.music_home(&self.plugin_id)
    }

    fn search(&self, query: &str, page: u32, page_size: u32) -> Result<PluginSearchPage, String> {
        self.host.music_search(&self.plugin_id, query, page, page_size)
    }

    fn detail(&self, kind: &str, id: &str) -> Result<PluginContainerDetail, String> {
        self.host.music_detail(&self.plugin_id, kind, id)
    }

    fn resolve_stream(
        &self,
        track: &TrackRecord,
        quality: &str,
    ) -> Result<ResolvedAudioStream, String> {
        self.host.music_resolve_stream(&self.plugin_id, track, quality)
    }

    fn auth_challenge(&self) -> Result<Option<PluginAuthChallenge>, String> {
        self.host.music_auth_challenge(&self.plugin_id)
    }

    fn auth_submit(&self, payload: JsonValue) -> Result<bool, String> {
        self.host.music_auth_submit(&self.plugin_id, payload)
    }
}

impl MusicBackend for JsMusicBackendAdapter {
    fn id(&self) -> PlaybackBackend {
        PlaybackBackend::CustomSource
    }

    fn backend_id(&self) -> BackendId {
        self.backend_id
    }

    fn short_label(&self) -> &str {
        &self.short_label
    }

    fn display_name(&self) -> &str {
        &self.display_name
    }

    fn mode_tag(&self) -> &str {
        &self.plugin_id
    }

    fn accent_color(&self) -> Color {
        self.accent
    }

    fn capabilities(&self) -> &BackendCapabilities {
        &self.capabilities
    }

    fn is_detail_kind_compatible(&self, kind: &str) -> bool {
        kind.starts_with("local-")
            || kind.starts_with("webdav-")
            || kind.starts_with("subsonic-")
            || kind.starts_with("plugin-")
            || kind.starts_with(&self.plugin_id)
    }

    fn auth_status(&self, _input: &BackendAuthInput) -> BackendAuthStatus {
        BackendAuthStatus::GuestAvailable
    }

    fn is_player_active(&self) -> bool {
        #[cfg(target_os = "windows")]
        {
            crate::native_player::is_active()
        }
        #[cfg(not(target_os = "windows"))]
        {
            false
        }
    }

    fn playback_snapshot(&self) -> SmtcState {
        #[cfg(target_os = "windows")]
        {
            if crate::native_player::is_active() {
                return crate::native_player::get_playback_state();
            }
        }
        SmtcState::default()
    }

    fn control_transport<'a>(
        &'a self,
        req: TransportControlRequest,
    ) -> BoxFuture<'a, Result<SmtcState, String>> {
        Box::pin(async move {
            #[cfg(target_os = "windows")]
            {
                let act = req.action;
                let seek_sec = req.seek_sec;
                tokio::task::spawn_blocking(move || crate::native_player::control(&act, seek_sec))
                    .await
                    .map_err(|e| e.to_string())
                    .and_then(|r| r)
            }
            #[cfg(not(target_os = "windows"))]
            {
                let _ = req;
                Err("native player is only available on Windows".to_string())
            }
        })
    }

    fn fetch_home<'a>(
        &'a self,
        _ctx: BackendFetchContext,
    ) -> BoxFuture<'a, Result<HomePageData, String>> {
        let host = Arc::clone(&self.host);
        let pid = self.plugin_id.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || host.music_home(&pid).map(|p| p.to_home_page_data()))
                .await
                .map_err(|e| format!("plugin home task failed: {e}"))?
        })
    }

    fn search_tracks<'a>(
        &'a self,
        query: String,
        _ctx: BackendFetchContext,
    ) -> BoxFuture<'a, Result<Vec<AgentTrackInput>, String>> {
        let host = Arc::clone(&self.host);
        let pid = self.plugin_id.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                host.music_search(&pid, &query, 1, 30)
                    .map(|p| p.tracks.iter().map(PluginTrack::to_agent_track).collect())
            })
            .await
            .map_err(|e| format!("plugin search task failed: {e}"))?
        })
    }

    fn search_catalog<'a>(
        &'a self,
        query: String,
        _ctx: BackendFetchContext,
    ) -> BoxFuture<'a, Result<PlatformSearchResult, String>> {
        let host = Arc::clone(&self.host);
        let pid = self.plugin_id.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                host.music_search(&pid, &query, 1, 30)
                    .map(|p| p.to_platform_search_result())
            })
            .await
            .map_err(|e| format!("plugin catalog search task failed: {e}"))?
        })
    }

    fn fetch_detail<'a>(
        &'a self,
        kind: String,
        id: String,
        _title_hint: String,
        _ctx: BackendFetchContext,
    ) -> BoxFuture<'a, Result<PlatformDetail, String>> {
        let host = Arc::clone(&self.host);
        let pid = self.plugin_id.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                host.music_detail(&pid, &kind, &id)
                    .map(|d| d.to_platform_detail())
            })
            .await
            .map_err(|e| format!("plugin detail task failed: {e}"))?
        })
    }

    fn fetch_history<'a>(
        &'a self,
        _ctx: BackendFetchContext,
    ) -> BoxFuture<'a, Result<PlayHistoryBundle, String>> {
        Box::pin(async { Ok(PlayHistoryBundle::default()) })
    }

    fn resolve_stream<'a>(
        &'a self,
        track: &'a TrackRecord,
        req: &'a StreamResolveRequest,
    ) -> BoxFuture<'a, Result<ResolvedAudioStream, String>> {
        let host = Arc::clone(&self.host);
        let pid = self.plugin_id.clone();
        let track_owned = track.clone();
        let quality = req.quality_hint.trim().to_string();
        let quality = if quality.is_empty() {
            "320k".to_string()
        } else {
            quality
        };
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                host.music_resolve_stream(&pid, &track_owned, &quality)
            })
            .await
            .map_err(|e| format!("plugin resolve_stream task failed: {e}"))?
        })
    }
}

// ============================================================================
// Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::custom_sources::{js_runtime, CustomSourceFormat, CustomSourceTrack};
    use crate::paths::ScopedTestDataDir;
    use crate::plugins::{PluginCapability, SafeModePolicy, SafeModeReason};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn make_manifest(id: &str, allow_hosts: &[&str]) -> PluginManifest {
        PluginManifest {
            id: id.to_string(),
            name: format!("Test {id}"),
            version: "1.0.0".to_string(),
            author: "QA".to_string(),
            kind: PluginKind::ScriptJs,
            capabilities: vec![
                PluginCapability::MusicSource,
                PluginCapability::LyricsSource,
                PluginCapability::LyricsTransform,
                PluginCapability::CommentSource,
                PluginCapability::ExtensionHooks,
                PluginCapability::LyricsCanvas,
            ],
            entry: Some("index.js".to_string()),
            allow_hosts: allow_hosts.iter().map(|s| s.to_string()).collect(),
            ..PluginManifest::default()
        }
    }

    async fn spawn_local_server(
        body: &'static str,
    ) -> (String, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let handle = tokio::spawn(async move {
            for _ in 0..8 {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let mut buf = [0u8; 2048];
                    let _ = sock.read(&mut buf).await;
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nX-Demo: yes\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                    let _ = sock.shutdown().await;
                });
            }
        });
        (format!("http://{addr}"), handle)
    }

    #[test]
    fn single_resident_worker_thread_across_custom_sources_and_plugin_host() {
        let guard = ScopedTestDataDir::temp_unique("qjs_tid");
        let host = JsPluginHost::new_for_test(guard.root());
        let expected_tid = global_resident_worker_thread_id();
        assert_ne!(expected_tid, 0);
        assert_eq!(host.resident_worker_thread_id(), expected_tid);
        assert_eq!(js_runtime::worker_thread_id(), expected_tid);

        let cs_script = r#"
module.exports = {
  platform: 'TidCheck',
  search(q) { return [{ id: '1', title: q, artist: 'A' }]; }
};
"#;
        for _ in 0..3 {
            let meta = js_runtime::inspect_and_validate_script(cs_script).unwrap();
            assert_eq!(meta.name, "TidCheck");
            assert_eq!(LAST_CUSTOM_SOURCE_TID.load(Ordering::Acquire), expected_tid);
        }

        host.load_plugin_from_manifest(
            guard.root(),
            make_manifest("com.example.tid", &[]),
            "module.exports = { renderCanvas(s) { return { ok: true, t: s.t }; } };",
        )
        .unwrap();

        for i in 0..3 {
            let out = host
                .eval_canvas_frame("com.example.tid", &format!(r#"{{"t":{i}}}"#), Duration::from_secs(1))
                .unwrap();
            assert!(out.contains(&format!("\"t\":{i}")));
            assert_eq!(LAST_PLUGIN_HOOK_TID.load(Ordering::Acquire), expected_tid);
        }

        // Another isolated host still shares the exact same single resident OS thread.
        let guard2 = ScopedTestDataDir::temp_unique("qjs_tid2");
        let host2 = JsPluginHost::new_for_test(guard2.root());
        assert_eq!(host2.resident_worker_thread_id(), expected_tid);
    }

    #[test]
    fn infinite_loop_interrupted_under_hot_budget_and_sibling_stays_healthy() {
        let guard = ScopedTestDataDir::temp_unique("qjs_loop");
        let host = JsPluginHost::new_for_test(guard.root());

        host.load_plugin_from_manifest(
            guard.root(),
            make_manifest("com.example.spinner", &[]),
            r#"
globalThis.__gen = (globalThis.__gen || 0) + 1;
module.exports = {
  lyricsTransform(doc) {
    while (true) {}
  },
  onSettingsAction(key) {
    if (key === 'gen') return String(globalThis.__gen);
    return null;
  }
};
"#,
        )
        .unwrap();

        host.load_plugin_from_manifest(
            guard.root(),
            make_manifest("com.example.healthy", &[]),
            r#"
module.exports = {
  lyricsTransform(doc) {
    doc.raw = 'ok-from-healthy';
    return doc;
  }
};
"#,
        )
        .unwrap();

        let start = Instant::now();
        let err = host
            .call_json(
                "com.example.spinner",
                "lyrics.transform",
                &serde_json::json!({ "doc": PluginLyricsDoc::default() }),
                HOT_HOOK_TIMEOUT,
            )
            .unwrap_err();
        let elapsed = start.elapsed();
        assert!(
            err.to_ascii_lowercase().contains("timed out")
                || err.to_ascii_lowercase().contains("interrupted"),
            "unexpected timeout err: {err}"
        );
        assert!(
            elapsed < Duration::from_millis(500),
            "infinite loop should abort promptly under 50ms budget, took {elapsed:?}"
        );

        // Spinner's poisoned slot was evicted while healthy sibling remains warm and fast.
        assert_eq!(host.warm_slot_count(), 1);
        let chained = host.transform_lyrics_chain(
            &[
                "com.example.spinner".to_string(),
                "com.example.healthy".to_string(),
            ],
            PluginLyricsDoc {
                raw: "initial".to_string(),
                ..PluginLyricsDoc::default()
            },
        );
        assert_eq!(chained.raw, "ok-from-healthy");

        // Next call to spinner cleanly recreates its slot (fresh `__gen === 1`).
        let gen = host
            .invoke_settings_action("com.example.spinner", "gen")
            .unwrap();
        assert_eq!(gen.as_deref(), Some("1"));
        assert_eq!(host.warm_slot_count(), 2);
    }

    #[test]
    fn memory_cap_stops_runaway_allocation_without_affecting_sibling() {
        let guard = ScopedTestDataDir::temp_unique("qjs_oom");
        let host = JsPluginHost::new_for_test(guard.root());

        host.load_plugin_from_manifest(
            guard.root(),
            make_manifest("com.example.hog", &[]),
            r#"
globalThis.__dirty = false;
module.exports = {
  onSettingsAction(key) {
    if (key === 'oom') {
      globalThis.__dirty = true;
      const chunks = [];
      for (let i = 0; i < 128; i++) {
        chunks.push(new Uint8Array(1024 * 1024).fill(i & 0xff));
      }
      return String(chunks.length);
    }
    return globalThis.__dirty ? 'dirty' : 'clean';
  }
};
"#,
        )
        .unwrap();

        host.load_plugin_from_manifest(
            guard.root(),
            make_manifest("com.example.peer", &[]),
            r#"
module.exports = {
  onSettingsAction() { return 'alive'; }
};
"#,
        )
        .unwrap();

        let err = host
            .invoke_settings_action("com.example.hog", "oom")
            .unwrap_err();
        assert!(
            err.to_ascii_lowercase().contains("memory"),
            "expected OOM error, got: {err}"
        );

        // Peer plugin is untouched and hog's slot was evicted & recreates clean.
        assert_eq!(
            host.invoke_settings_action("com.example.peer", "ping")
                .unwrap()
                .as_deref(),
            Some("alive")
        );
        assert_eq!(
            host.invoke_settings_action("com.example.hog", "check")
                .unwrap()
                .as_deref(),
            Some("clean")
        );
    }

    #[test]
    fn host_matches_allowlist_edge_cases() {
        let u = |s: &str| url::Url::parse(s).unwrap();
        let list = |items: &[&str]| items.iter().map(|s| s.to_string()).collect::<Vec<_>>();

        // Empty denies everything.
        assert!(!host_matches_allowlist(&u("https://example.com"), &[]));
        assert!(!host_matches_allowlist(&u("http://127.0.0.1"), &[]));

        // Non-http(s) rejected even if hostname matches.
        assert!(!host_matches_allowlist(
            &u("file:///C:/Windows/win.ini"),
            &list(&["localhost", "example.com"])
        ));
        assert!(!host_matches_allowlist(
            &u("ftp://example.com/file"),
            &list(&["example.com"])
        ));
        assert!(!host_matches_allowlist(
            &u("ws://example.com/sock"),
            &list(&["example.com"])
        ));

        // Exact match: case-insensitive, trailing dot stripped, userinfo/path ignored.
        assert!(host_matches_allowlist(
            &u("https://API.EXAMPLE.COM./v1/test?x=1"),
            &list(&["api.example.com"])
        ));
        assert!(host_matches_allowlist(
            &u("https://api.example.com/v1"),
            &list(&["API.Example.COM."])
        ));
        assert!(!host_matches_allowlist(
            &u("https://api.example.com@evil.com/"),
            &list(&["api.example.com"])
        ));
        assert!(!host_matches_allowlist(
            &u("https://evil.com/api.example.com"),
            &list(&["api.example.com"])
        ));

        // Wildcard `*.example.com`.
        let wc = list(&["*.example.com"]);
        assert!(host_matches_allowlist(&u("https://a.example.com/"), &wc));
        assert!(host_matches_allowlist(&u("https://x.y.example.com/"), &wc));
        assert!(host_matches_allowlist(&u("https://A.B.EXAMPLE.COM./"), &wc));
        assert!(!host_matches_allowlist(&u("https://example.com/"), &wc));
        assert!(!host_matches_allowlist(&u("https://evil-example.com/"), &wc));
        assert!(!host_matches_allowlist(&u("https://example.com.evil.com/"), &wc));

        // Blanket `*` and malformed patterns rejected.
        assert!(!host_matches_allowlist(
            &u("https://example.com/"),
            &list(&["*", "*.", "foo*.example.com", "https://example.com", "example.com/path"])
        ));

        // Port handling.
        assert!(host_matches_allowlist(
            &u("https://api.example.com:8443/"),
            &list(&["api.example.com"])
        ));
        assert!(host_matches_allowlist(
            &u("https://api.example.com:8443/"),
            &list(&["api.example.com:8443"])
        ));
        assert!(host_matches_allowlist(
            &u("https://api.example.com/"),
            &list(&["api.example.com:443"])
        ));
        assert!(!host_matches_allowlist(
            &u("https://api.example.com/"),
            &list(&["api.example.com:8443"])
        ));
        assert!(!host_matches_allowlist(
            &u("http://api.example.com/"),
            &list(&["api.example.com:443"])
        ));

        // IPv6 brackets and canonical equivalence.
        assert!(host_matches_allowlist(
            &u("http://[::1]:8080/"),
            &list(&["[::1]"])
        ));
        assert!(host_matches_allowlist(
            &u("http://[::1]:8080/"),
            &list(&["::1"])
        ));
        assert!(host_matches_allowlist(
            &u("http://[::1]:8080/"),
            &list(&["[0:0:0:0:0:0:0:1]:8080"])
        ));
        assert!(!host_matches_allowlist(
            &u("http://[::1]:8080/"),
            &list(&["[::1]:9090"])
        ));

        // Loopback & link-local denied unless explicitly listed.
        assert!(!host_matches_allowlist(&u("http://127.0.0.1:80/"), &wc));
        assert!(!host_matches_allowlist(&u("http://localhost/"), &wc));
        assert!(!host_matches_allowlist(&u("http://169.254.169.254/"), &wc));
        assert!(!host_matches_allowlist(
            &u("http://169.254.169.254/"),
            &list(&["*.254"])
        ));
        assert!(host_matches_allowlist(
            &u("http://127.0.0.1:12345/"),
            &list(&["127.0.0.1"])
        ));
        assert!(host_matches_allowlist(
            &u("http://localhost:3000/"),
            &list(&["localhost"])
        ));
        assert!(host_matches_allowlist(
            &u("http://169.254.169.254/"),
            &list(&["169.254.169.254"])
        ));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn am_fetch_enforces_allow_hosts_from_js() {
        let guard = ScopedTestDataDir::temp_unique("qjs_fetch");
        let host = JsPluginHost::new_for_test(guard.root());
        let (base_url, srv) = spawn_local_server(r#"{"hello":"world"}"#).await;

        // Plugin with empty allow_hosts is denied with exact message.
        host.load_plugin_from_manifest(
            guard.root(),
            make_manifest("com.example.nonet", &[]),
            &format!(
                "module.exports = {{ async onSettingsAction() {{ await am.fetch('{base_url}/x'); return 'ok'; }} }};"
            ),
        )
        .unwrap();
        let err = host
            .invoke_settings_action("com.example.nonet", "go")
            .unwrap_err();
        assert!(
            err.contains("plugin manifest allow_hosts is empty; outbound network denied"),
            "unexpected err: {err}"
        );

        // Plugin allowing only `api.example.com` is blocked from hitting 127.0.0.1.
        host.load_plugin_from_manifest(
            guard.root(),
            make_manifest("com.example.otherhost", &["api.example.com"]),
            &format!(
                "module.exports = {{ async onSettingsAction() {{ await am.fetch('{base_url}/x'); return 'ok'; }} }};"
            ),
        )
        .unwrap();
        let err2 = host
            .invoke_settings_action("com.example.otherhost", "go")
            .unwrap_err();
        assert!(err2.contains("allow_hosts"), "unexpected err: {err2}");

        // Plugin explicitly allowing `127.0.0.1` succeeds and sees `{ ok, status, statusCode, headers, text, body, json }`.
        host.load_plugin_from_manifest(
            guard.root(),
            make_manifest("com.example.localok", &["127.0.0.1"]),
            &format!(
                r#"
module.exports = {{
  async onSettingsAction() {{
    const r = await am.fetch('{base_url}/ok');
    if (!r.ok || r.status !== 200 || r.statusCode !== 200) throw new Error('bad status');
    if (r.text !== r.body) throw new Error('body mismatch');
    if (!r.json || r.json.hello !== 'world') throw new Error('json mismatch');
    if (r.headers['x-demo'] !== 'yes') throw new Error('header mismatch');
    return 'fetched:' + r.json.hello;
  }}
}};
"#
            ),
        )
        .unwrap();
        let ok = host
            .invoke_settings_action("com.example.localok", "go")
            .unwrap();
        assert_eq!(ok.as_deref(), Some("fetched:world"));

        srv.abort();
    }

    #[test]
    fn am_crypto_roundtrip_and_sandbox_surface() {
        let guard = ScopedTestDataDir::temp_unique("qjs_crypto");
        let host = JsPluginHost::new_for_test(guard.root());
        host.load_plugin_from_manifest(
            guard.root(),
            make_manifest("com.example.crypto", &[]),
            r#"
module.exports = {
  onSettingsAction() {
    if (typeof fs !== 'undefined' || typeof process !== 'undefined' ||
        typeof child_process !== 'undefined' || typeof os !== 'undefined' ||
        typeof require !== 'undefined') {
      throw new Error('forbidden host global leaked');
    }
    if (!Object.isFrozen(am) || !Object.isFrozen(am.plugin)) {
      throw new Error('am or am.plugin not frozen');
    }
    if (am.plugin.id !== 'com.example.crypto' || am.plugin.version !== '1.0.0') {
      throw new Error('bad am.plugin');
    }
    const md5 = am.crypto.md5('hello');
    if (md5 !== '5d41402abc4b2a76b9719d911017c592') throw new Error('md5:' + md5);
    const sha = am.crypto.sha256('hello');
    if (sha !== '2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824') {
      throw new Error('sha:' + sha);
    }
    const hmac = am.crypto.hmacSha256('key', 'The quick brown fox jumps over the lazy dog');
    if (hmac !== 'f7bc83f430538424b13298e6aa6fb143ef4d59a14946175997479dbc2d1a3cd8') {
      throw new Error('hmac:' + hmac);
    }
    const b64 = am.crypto.base64Encode('AM-Light 音乐');
    if (am.crypto.base64Decode(b64) !== 'AM-Light 音乐') throw new Error('b64');

    const key = '0123456789abcdef';
    const iv = 'abcdef0123456789';
    const msg = 'Hello QuickJS AES-128 roundtrip! 你好世界';
    const cbc = am.crypto.aesEncrypt(msg, key, iv, 'aes-128-cbc');
    if (am.crypto.aesDecrypt(cbc, key, iv, 'aes-128-cbc') !== msg) throw new Error('cbc');
    const defCbc = am.crypto.aesEncrypt(msg, key);
    if (am.crypto.aesDecrypt(defCbc, key) !== msg) throw new Error('default cbc');
    const ecb = am.crypto.aesEncrypt(msg, key, '', 'aes-128-ecb');
    if (am.crypto.aesDecrypt(ecb, key, '', 'aes-128-ecb') !== msg) throw new Error('ecb');
    return 'crypto-ok';
  }
};
"#,
        )
        .unwrap();

        let res = host
            .invoke_settings_action("com.example.crypto", "run")
            .unwrap();
        assert_eq!(res.as_deref(), Some("crypto-ok"));
    }

    #[test]
    fn am_storage_secrets_and_config_isolation() {
        let guard = ScopedTestDataDir::temp_unique("qjs_iso");
        let cfg_store = PluginConfigStore::new(guard.root().join("plugin_configs"));
        let mut cfg_a = serde_json::Map::new();
        cfg_a.insert("region".to_string(), JsonValue::String("jp".to_string()));
        cfg_store.write("com.example.alpha", &cfg_a).unwrap();

        let host = JsPluginHost::new_for_test(guard.root());
        host.load_plugin_from_manifest(
            guard.root(),
            make_manifest("com.example.alpha", &[]),
            r#"
module.exports = {
  onSettingsAction(key) {
    if (key === 'write') {
      am.storage.set('k', { owner: 'alpha', n: 42 });
      am.storage.set('temp', 'x');
      am.storage.remove('temp');
      am.secrets.set('token', 'alpha-secret-xyz');
      am.log('info', 'alpha wrote state');
      return 'wrote';
    }
    if (key === 'read') {
      return JSON.stringify({
        val: am.storage.get('k'),
        keys: am.storage.keys(),
        hasSec: am.secrets.has('token'),
        sec: am.secrets.get('token'),
        region: am.config.get('region'),
        allCfg: am.config.all()
      });
    }
    return null;
  }
};
"#,
        )
        .unwrap();

        host.load_plugin_from_manifest(
            guard.root(),
            make_manifest("com.example.beta", &[]),
            r#"
module.exports = {
  onSettingsAction(key) {
    if (key === 'check') {
      return JSON.stringify({
        val: am.storage.get('k'),
        keys: am.storage.keys(),
        hasSec: am.secrets.has('token'),
        sec: am.secrets.get('token'),
        region: am.config.get('region'),
        hasConfigSet: typeof am.config.set
      });
    }
    if (key === 'write_and_del') {
      am.secrets.set('token', 'beta-only');
      const got = am.secrets.get('token');
      const deleted = am.secrets.delete('token');
      return JSON.stringify({ got, deleted, after: am.secrets.has('token') });
    }
    return null;
  }
};
"#,
        )
        .unwrap();

        assert_eq!(
            host.invoke_settings_action("com.example.alpha", "write")
                .unwrap()
                .as_deref(),
            Some("wrote")
        );

        let beta_raw = host
            .invoke_settings_action("com.example.beta", "check")
            .unwrap()
            .unwrap();
        let beta: JsonValue = serde_json::from_str(&beta_raw).unwrap();
        assert!(beta["val"].is_null());
        assert_eq!(beta["keys"], serde_json::json!([]));
        assert_eq!(beta["hasSec"], false);
        assert!(beta["sec"].is_null());
        assert!(beta["region"].is_null());
        assert_eq!(beta["hasConfigSet"], "undefined");

        // Vault file exists inside isolated temp dir and contains no plaintext secret.
        let vault_path = guard.root().join("secrets_dpapi.json");
        let vault_raw = std::fs::read_to_string(&vault_path).unwrap();
        assert!(!vault_raw.contains("alpha-secret-xyz"));
        assert!(guard
            .root()
            .join("plugin_configs")
            .join("com.example.alpha.storage.json")
            .is_file());

        let alpha_raw = host
            .invoke_settings_action("com.example.alpha", "read")
            .unwrap()
            .unwrap();
        let alpha: JsonValue = serde_json::from_str(&alpha_raw).unwrap();
        assert_eq!(alpha["val"]["owner"], "alpha");
        assert_eq!(alpha["keys"], serde_json::json!(["k"]));
        assert_eq!(alpha["hasSec"], true);
        assert_eq!(alpha["sec"], "alpha-secret-xyz");
        assert_eq!(alpha["region"], "jp");

        let bdel_raw = host
            .invoke_settings_action("com.example.beta", "write_and_del")
            .unwrap()
            .unwrap();
        let bdel: JsonValue = serde_json::from_str(&bdel_raw).unwrap();
        assert_eq!(bdel["got"], "beta-only");
        assert_eq!(bdel["deleted"], true);
        assert_eq!(bdel["after"], false);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn full_five_in_one_plugin_and_two_plugin_lyrics_chain() {
        let guard = ScopedTestDataDir::temp_unique("qjs_5in1");
        let host = Arc::new(JsPluginHost::new_for_test(guard.root()));

        let five_in_one = r#"
const events = [];
am.register({
  music_source: {
    home() {
      return {
        sections: [{ id: 's1', title: 'Featured', layout: 'square_shelf', items: [{ id: 'pl1', kind: 'plugin-playlist', title: 'Mix 1' }] }],
        songs: [{ id: 't1', title: 'Song One', artist: 'Artist A', album: 'Alb', duration_ms: 210000 }]
      };
    },
    search(query, page, pageSize) {
      return {
        page,
        page_size: pageSize,
        is_end: true,
        total: 1,
        tracks: [{ id: 't1', title: query + ' Hit', artist: 'Artist A', duration_ms: 180000 }]
      };
    },
    detail(kind, id) {
      return {
        id,
        kind,
        title: 'Detail ' + id,
        tracks: [{ id: 't1', title: 'Song One', artist: 'Artist A', duration_ms: 210000 }]
      };
    },
    resolveStream(track, quality) {
      return {
        url: 'https://cdn.example.com/' + track.id + '_' + quality + '.flac',
        headers: { Referer: 'https://example.com/', 'X-Custom': '1' },
        quality_label: quality
      };
    },
    authChallenge() {
      return { type: 'qr_code', url: 'https://example.com/qr/123', hint: 'Scan me' };
    },
    authSubmit(payload) {
      return !!(payload && payload.code === 'ok');
    }
  },
  lyrics_source: {
    fetchLyrics(query) {
      return {
        format: 'structured',
        lines: [{
          start_ms: 1000,
          end_ms: 3000,
          text: query.title,
          words: [
            { text: 'さくら', start_ms: 1000, end_ms: 2000, emphasized: true },
            { text: '咲く', start_ms: 2000, end_ms: 3000, emphasized: false }
          ]
        }]
      };
    }
  },
  lyrics_transform: {
    transform(doc) {
      for (const line of doc.lines) {
        line.romaji = 'sakura saku';
      }
      return doc;
    }
  },
  comment_source: {
    fetchComments(query) {
      return {
        page: query.page,
        page_size: query.page_size,
        total: 1,
        items: [{ id: 'c1', user_name: 'Alice', content: 'Great ' + query.title, liked_count: 99 }]
      };
    }
  },
  extension_hooks: {
    onEvent(ev) {
      events.push(ev.type);
    },
    getMenuItems(target) {
      return [{ id: 'scrobble', label: 'Scrobble on ' + target, icon: 'star', plugin_id: 'spoofed' }];
    },
    onMenuAction(itemId) {
      return 'ran:' + itemId + ':' + events.join(',');
    }
  },
  lyricsCanvas: {
    render(state) {
      return [{ op: 'clear' }, { op: 'text', value: state.line, t: state.ms }];
    }
  }
});
"#;

        let manifest = make_manifest("com.example.omni", &[]);
        host.load_plugin_from_manifest(guard.root(), manifest.clone(), five_in_one)
            .unwrap();

        host.load_plugin_from_manifest(
            guard.root(),
            make_manifest("com.example.translate", &[]),
            r#"
module.exports = {
  transformLyrics(doc) {
    for (const line of doc.lines) {
      line.translation = '樱花盛开';
    }
    return doc;
  }
};
"#,
        )
        .unwrap();

        let adapter = JsMusicBackendAdapter::from_manifest(&manifest, BackendId(9), Arc::clone(&host));
        assert_eq!(adapter.backend_id(), BackendId(9));

        // 1. music_source via trait and async MusicBackend.
        let home = PluginMusicSource::home(&adapter).unwrap();
        assert_eq!(home.sections.len(), 1);
        assert_eq!(home.songs.len(), 1);
        let search = adapter
            .search_tracks("Sakura".to_string(), BackendFetchContext::default())
            .await
            .unwrap();
        assert_eq!(search[0].name, "Sakura Hit");
        let detail = adapter
            .fetch_detail(
                "plugin-playlist".to_string(),
                "pl1".to_string(),
                String::new(),
                BackendFetchContext::default(),
            )
            .await
            .unwrap();
        assert_eq!(detail.title, "Detail pl1");
        let track = TrackRecord {
            id: "t1".to_string(),
            title: "Song One".to_string(),
            backend_id: BackendId(9),
            ..TrackRecord::default()
        };
        let stream = MusicBackend::resolve_stream(
            &adapter,
            &track,
            &StreamResolveRequest {
                quality_hint: "flac".to_string(),
                ..StreamResolveRequest::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(stream.url, "https://cdn.example.com/t1_flac.flac");
        assert_eq!(stream.referer, "https://example.com/");
        assert_eq!(stream.file_ext, "flac");
        assert_eq!(
            PluginMusicSource::auth_challenge(&adapter).unwrap(),
            Some(PluginAuthChallenge::QrCode {
                url: "https://example.com/qr/123".to_string(),
                hint: "Scan me".to_string(),
            })
        );
        assert!(PluginMusicSource::auth_submit(&adapter, serde_json::json!({ "code": "ok" })).unwrap());
        assert!(!PluginMusicSource::auth_submit(&adapter, serde_json::json!({ "code": "no" })).unwrap());

        // 2 & 3. lyrics_source + 2-plugin chained lyrics_transform.
        let doc = host
            .fetch_lyrics(
                "com.example.omni",
                &PluginLyricsQuery {
                    title: "さくら咲く".to_string(),
                    ..PluginLyricsQuery::default()
                },
            )
            .unwrap()
            .unwrap();
        assert_eq!(doc.format, PluginLyricsFormat::Structured);
        assert_eq!(doc.lines[0].words.len(), 2);
        assert!(doc.lines[0].words[0].emphasized);
        assert_eq!(doc.source_plugin_id, "com.example.omni");

        let transformed = host.transform_lyrics_chain(
            &[
                "com.example.omni".to_string(),
                "com.example.translate".to_string(),
            ],
            doc,
        );
        assert_eq!(transformed.lines[0].romaji.as_deref(), Some("sakura saku"));
        assert_eq!(transformed.lines[0].translation.as_deref(), Some("樱花盛开"));

        // 4. comment_source.
        let comments = host
            .fetch_comments(
                "com.example.omni",
                &PluginCommentQuery {
                    title: "さくら咲く".to_string(),
                    sort: "hot".to_string(),
                    page: 1,
                    page_size: 20,
                    ..PluginCommentQuery::default()
                },
            )
            .unwrap();
        assert_eq!(comments.items.len(), 1);
        assert_eq!(comments.items[0].user_name, "Alice");
        assert_eq!(comments.items[0].liked_count, 99);
        assert_eq!(comments.source_plugin_id, "com.example.omni");

        // 5. extension_hooks (event + menu item spoof stamping + action).
        host.emit_event(
            "com.example.omni",
            &PluginLifecycleEvent::PlaybackStateChanged {
                is_playing: true,
                position_ms: 1500,
            },
        )
        .unwrap();
        let menus = host.collect_menu_items(
            &["com.example.omni".to_string()],
            PluginMenuTarget::Track,
            &serde_json::json!({ "track_id": "t1" }),
        );
        assert_eq!(menus.len(), 1);
        assert_eq!(menus[0].plugin_id, "com.example.omni");
        assert_eq!(menus[0].label, "Scrobble on track");
        let action_msg = host
            .invoke_menu_action(
                "com.example.omni",
                "scrobble",
                PluginMenuTarget::Track,
                &JsonValue::Null,
            )
            .unwrap();
        assert_eq!(
            action_msg.as_deref(),
            Some("ran:scrobble:playback_state_changed")
        );

        // 6. Phase 4 eval_canvas_frame.
        let cmds = host
            .eval_canvas_frame(
                "com.example.omni",
                r#"{"line":"hello","ms":420}"#,
                Duration::from_millis(50),
            )
            .unwrap();
        let parsed: JsonValue = serde_json::from_str(&cmds).unwrap();
        assert_eq!(parsed[0]["op"], "clear");
        assert_eq!(parsed[1]["value"], "hello");
        assert_eq!(parsed[1]["t"], 420);
    }

    #[test]
    fn backward_compat_lx_and_musicfree_on_resident_worker() {
        let lx = r#"
/**
 * @name CompatLX
 * @version 1.0.0
 */
const { EVENT_NAMES, on, send } = globalThis.lx;
on(EVENT_NAMES.request, ({ source, info }) => {
  return Promise.resolve('https://cdn.example.com/' + source + '/' + info.musicInfo.id + '.flac');
});
send(EVENT_NAMES.inited, {
  status: true,
  sources: { wy: { type: 'music', actions: ['musicUrl'], qualitys: ['320k', 'flac'] } }
});
"#;
        let lx_meta = js_runtime::inspect_and_validate_script(lx).unwrap();
        assert_eq!(lx_meta.format, CustomSourceFormat::LxMusic);
        assert_eq!(lx_meta.name, "CompatLX");
        let lx_url = js_runtime::resolve_audio_url(
            lx,
            CustomSourceFormat::LxMusic,
            &CustomSourceTrack {
                id: "99".to_string(),
                platform: "wy".to_string(),
                ..Default::default()
            },
            "flac",
        )
        .unwrap();
        assert_eq!(lx_url.url, "https://cdn.example.com/wy/99.flac");
        let tid_after_lx = LAST_CUSTOM_SOURCE_TID.load(Ordering::Acquire);

        let mf = r#"
module.exports = {
  platform: 'CompatMF',
  version: '2.0.0',
  search(q) { return { isEnd: true, data: [{ id: 'm1', title: q, artist: 'Singer' }] }; },
  getMediaSource(item, quality) { return { url: 'https://cdn.example.com/' + item.id + '_' + quality + '.mp3' }; },
  getLyric(item) { return { rawLrc: '[00:00.00]' + item.title }; }
};
"#;
        let mf_meta = js_runtime::inspect_and_validate_script(mf).unwrap();
        assert_eq!(mf_meta.format, CustomSourceFormat::MusicFree);
        let tracks = js_runtime::search_tracks(mf, "CompatMF", "Moon", 1).unwrap();
        assert_eq!(tracks.len(), 1);
        let media = js_runtime::resolve_audio_url(mf, CustomSourceFormat::MusicFree, &tracks[0], "320k").unwrap();
        assert_eq!(media.url, "https://cdn.example.com/m1_standard.mp3");
        let lyric = js_runtime::resolve_lyric(mf, &tracks[0]).unwrap().unwrap();
        assert_eq!(lyric, "[00:00.00]Moon");
        assert_eq!(LAST_CUSTOM_SOURCE_TID.load(Ordering::Acquire), tid_after_lx);
    }

    #[test]
    fn sync_from_registry_respects_safe_mode() {
        let guard = ScopedTestDataDir::temp_unique("qjs_safemode");
        let pdir = guard.root().join("plugins").join("com.example.demo");
        std::fs::create_dir_all(&pdir).unwrap();
        std::fs::write(pdir.join("index.js"), "module.exports = {};").unwrap();
        std::fs::write(
            pdir.join("plugin.json"),
            serde_json::json!({
                "id": "com.example.demo",
                "name": "Demo",
                "version": "1.0.0",
                "kind": "script_js",
                "capabilities": ["extension_hooks"],
                "entry": "index.js"
            })
            .to_string(),
        )
        .unwrap();

        let reg = PluginRegistry::open_at(guard.root());
        reg.set_enabled("com.example.demo", true).unwrap();
        let host = JsPluginHost::new_for_test(guard.root());

        // Normal mode loads the enabled plugin.
        let errs = host.sync_from_registry(&reg);
        assert!(errs.is_empty(), "unexpected errs: {errs:?}");
        assert_eq!(host.loaded_plugin_ids(), vec!["com.example.demo"]);

        // Safe Mode unloads everything -> 0 plugins loaded.
        reg.set_safe_mode(Some(SafeModePolicy::active_with(SafeModeReason::CliFlag)));
        let errs_sm = host.sync_from_registry(&reg);
        assert!(errs_sm.is_empty());
        assert!(host.loaded_plugin_ids().is_empty());
        assert_eq!(host.warm_slot_count(), 0);

        // Fresh host synced under Safe Mode also loads 0 plugins.
        let host2 = JsPluginHost::new_for_test(guard.root());
        assert!(host2.sync_from_registry(&reg).is_empty());
        assert!(host2.loaded_plugin_ids().is_empty());
    }
}
