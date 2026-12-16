//! Polymorphic [`MusicBackend`] capability trait and request/context types.
//!
//! Designed around zero-sized static adapters (`&'static dyn MusicBackend`) so UI code
//! dispatches cleanly across all 8 backends without per-call heap allocations for adapter
//! instances, while preserving full async flexibility via [`BoxFuture`].

use super::{
    BackendCapabilities, BackendId, HomePageData, LocalNasSource, PlayHistoryBundle,
    PlaybackBackend, PlatformCard, PlatformDetail, ResolvedAudioStream,
};
use crate::am_agent::AgentTrackInput;
use crate::lyrics::LyricsSourcePref;
use crate::smtc::SmtcState;
use crate::theme::Color;
use serde::{Deserialize, Serialize};
use std::future::Future;
use std::pin::Pin;

/// Heap-boxed `Send` future returned by async [`MusicBackend`] trait methods.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Snapshot of user credentials/configuration passed to [`MusicBackend::auth_status`].
#[derive(Clone, Debug, Default)]
pub struct BackendAuthInput {
    pub am_user_token: String,
    pub am_official_signed_in: bool,
    pub web_am_authorized: bool,
    pub netease_cookie: String,
    pub qq_cookie: String,
    pub kugou_cookie: String,
    pub bili_cookie: String,
    pub spotify_token: String,
    pub spotify_user_session: bool,
    pub local_sources_count: usize,
    pub custom_sources_count: usize,
}

/// Normalized authentication/readiness state across all backends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BackendAuthStatus {
    Authenticated,
    GuestAvailable,
    NeedsSetup,
}

/// Shared credential & source snapshot passed to async catalog/history/search trait methods.
#[derive(Clone, Debug, Default)]
pub struct BackendFetchContext {
    pub cookie_or_token: Option<String>,
    pub uid: u64,
    pub local_sources: Vec<LocalNasSource>,
    pub force_refresh: bool,
    /// Optional entry cap for `fetch_history` (`0` uses the backend's default limit).
    pub history_limit: usize,
}

/// Normalized catalog search response shared across non-Apple-Music backends.
#[derive(Clone, Debug, Default)]
pub struct PlatformSearchResult {
    pub artists: Vec<PlatformCard>,
    pub albums: Vec<PlatformCard>,
    pub playlists: Vec<PlatformCard>,
    pub songs: Vec<AgentTrackInput>,
    /// Direct container detail returned when the search query resolves to a platform URL/ID.
    pub direct_detail: Option<PlatformDetail>,
}

/// Parameters for unified transport control dispatch (`play`, `pause`, `next`, `prev`, `seek`, `volume`).
#[derive(Clone, Debug)]
pub struct TransportControlRequest {
    pub action: String,
    pub seek_sec: Option<f64>,
    pub spotify_token: Option<String>,
    pub am_builtin_enabled: bool,
}

/// Normalized track metadata envelope passed to [`MusicBackend::resolve_stream`].
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct TrackRecord {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration_ms: u64,
    pub backend_id: BackendId,
    #[serde(default)]
    pub source_platform: Option<String>,
    #[serde(default)]
    pub opaque_json: Option<serde_json::Value>,
}

impl TrackRecord {
    pub fn from_agent_track(track: &AgentTrackInput, backend_id: BackendId) -> Self {
        let duration_ms = if track.duration_sec.is_finite() && track.duration_sec > 0.0 {
            (track.duration_sec * 1000.0).round() as u64
        } else {
            0
        };
        let source_platform =
            if let Some((_, plat, _)) = crate::custom_sources::parse_custom_track_id(&track.id) {
                (!plat.is_empty()).then(|| plat.to_string())
            } else if track.id.starts_with("ne:") {
                Some("netease".to_string())
            } else if track.id.starts_with("qq:") {
                Some("qqmusic".to_string())
            } else if track.id.starts_with("kg:") {
                Some("kugou".to_string())
            } else if track.id.starts_with("bili:") {
                Some("bilibili".to_string())
            } else if track.id.starts_with("sp:") {
                Some("spotify".to_string())
            } else {
                backend_id.as_builtin().map(|b| b.mode_tag().to_string())
            };
        Self {
            id: track.id.clone(),
            title: track.name.clone(),
            artist: track.artist_name.clone(),
            album: track.album_name.clone(),
            duration_ms,
            backend_id,
            source_platform,
            opaque_json: None,
        }
    }

    pub fn to_agent_track(&self) -> AgentTrackInput {
        AgentTrackInput {
            id: self.id.clone(),
            name: self.title.clone(),
            artist_name: self.artist.clone(),
            album_name: self.album.clone(),
            duration_sec: self.duration_ms as f64 / 1000.0,
            ..AgentTrackInput::default()
        }
    }
}

/// Request options passed to [`MusicBackend::resolve_stream`] and multi-source fallback resolution.
#[derive(Clone, Debug, Default)]
pub struct StreamResolveRequest {
    pub quality_hint: String,
    pub cookie_or_token: Option<String>,
    pub allow_fallback: bool,
}

/// Unified object-safe backend abstraction covering metadata, auth readiness, live playback
/// snapshot/control, home recommendations, search, container detail, play history, and lyrics hints.
pub trait MusicBackend: Send + Sync {
    // ---- Identity & UI Metadata ----
    fn id(&self) -> PlaybackBackend;

    fn backend_id(&self) -> BackendId {
        BackendId::from_builtin(self.id())
    }

    fn short_label(&self) -> &str {
        self.id().short_label()
    }

    fn display_name(&self) -> &str {
        self.id().display_name()
    }

    fn mode_tag(&self) -> &str {
        self.id().mode_tag()
    }

    fn accent_color(&self) -> Color {
        self.id().accent_color()
    }

    fn capabilities(&self) -> &BackendCapabilities {
        self.id().capabilities()
    }

    fn search_placeholder(&self) -> &str {
        self.id().search_placeholder()
    }

    fn home_heading(&self) -> &str {
        self.id().home_heading()
    }

    fn home_error_label(&self) -> &str {
        "获取主页内容失败"
    }

    fn browse_heading(&self) -> &str {
        self.id().browse_heading()
    }

    fn radio_heading(&self) -> &str {
        self.id().radio_heading()
    }

    fn sidebar_radio_label(&self) -> &str {
        "广播"
    }

    fn sidebar_for_you_label(&self) -> &str {
        "专属推荐"
    }

    fn sidebar_recent_label(&self) -> &str {
        if self.id().is_apple_music() {
            "最近添加"
        } else {
            "听歌记录"
        }
    }

    /// Returns `true` if a `ContainerDetail` route with `kind` belongs to (or is universally
    /// playable under, e.g. `local-*`) this backend.
    fn is_detail_kind_compatible(&self, kind: &str) -> bool;

    /// Preferred default lyrics provider hint for tracks originating from this backend.
    fn preferred_lyrics_source(&self) -> LyricsSourcePref {
        LyricsSourcePref::Auto
    }

    // ---- Auth Status ----
    fn auth_status(&self, input: &BackendAuthInput) -> BackendAuthStatus;

    // ---- Playback Snapshot & Transport Control ----
    fn is_player_active(&self) -> bool;

    fn playback_snapshot(&self) -> SmtcState;

    fn control_transport<'a>(
        &'a self,
        req: TransportControlRequest,
    ) -> BoxFuture<'a, Result<SmtcState, String>>;

    // ---- Catalog, Search, Detail & Play History ----
    fn fetch_home<'a>(
        &'a self,
        ctx: BackendFetchContext,
    ) -> BoxFuture<'a, Result<HomePageData, String>>;

    fn search_tracks<'a>(
        &'a self,
        query: String,
        ctx: BackendFetchContext,
    ) -> BoxFuture<'a, Result<Vec<AgentTrackInput>, String>>;

    fn search_catalog<'a>(
        &'a self,
        query: String,
        ctx: BackendFetchContext,
    ) -> BoxFuture<'a, Result<PlatformSearchResult, String>>;

    fn fetch_detail<'a>(
        &'a self,
        kind: String,
        id: String,
        title_hint: String,
        ctx: BackendFetchContext,
    ) -> BoxFuture<'a, Result<PlatformDetail, String>>;

    fn fetch_history<'a>(
        &'a self,
        ctx: BackendFetchContext,
    ) -> BoxFuture<'a, Result<PlayHistoryBundle, String>>;

    // ---- Stream Resolution ----
    fn resolve_stream<'a>(
        &'a self,
        _track: &'a TrackRecord,
        _req: &'a StreamResolveRequest,
    ) -> BoxFuture<'a, Result<ResolvedAudioStream, String>> {
        Box::pin(async move {
            Err(format!(
                "backend `{}` does not support resolve_stream",
                self.mode_tag()
            ))
        })
    }
}
