//! Zero-sized static [`MusicBackend`] adapter implementations for all 8 playback backends.

use super::traits::{
    BackendAuthInput, BackendAuthStatus, BackendFetchContext, BoxFuture, MusicBackend,
    PlatformSearchResult, StreamResolveRequest, TrackRecord, TransportControlRequest,
};
use super::{
    BackendId, HomePageData, PlayHistoryBundle, PlaybackBackend, PlatformCard, PlatformDetail,
    ResolvedAudioStream,
};
use crate::am_agent::{self, AgentTrackInput};
use crate::bilibili_api;
use crate::kugou_api;
use crate::local_media;
use crate::lyrics::LyricsSourcePref;
use crate::netease_api;
use crate::qq_api;
use crate::smtc::{self, SmtcSessionFilter, SmtcState};
use crate::spotify_api;
use once_cell::sync::Lazy;
use std::collections::HashMap;
use std::sync::{Arc, RwLock};

#[cfg(target_os = "windows")]
use crate::{native_player, spotify_player, web_am_player};

pub struct AppleMusicNativeBackend;
pub struct AppleMusicWebBackend;
pub struct NetEaseBackend;
pub struct QQMusicBackend;
pub struct KuGouBackend;
pub struct LocalBackend;
pub struct BilibiliBackend;
pub struct SpotifyBackend;
pub struct CustomSourceBackend;
pub struct ExternalSmtcBackend;

static AM_NATIVE: AppleMusicNativeBackend = AppleMusicNativeBackend;
static AM_WEB: AppleMusicWebBackend = AppleMusicWebBackend;
static NETEASE: NetEaseBackend = NetEaseBackend;
static QQ: QQMusicBackend = QQMusicBackend;
static KUGOU: KuGouBackend = KuGouBackend;
static LOCAL: LocalBackend = LocalBackend;
static BILIBILI: BilibiliBackend = BilibiliBackend;
static SPOTIFY: SpotifyBackend = SpotifyBackend;
static CUSTOM_SOURCE: CustomSourceBackend = CustomSourceBackend;
static EXTERNAL_SMTC: ExternalSmtcBackend = ExternalSmtcBackend;

/// Returns the zero-cost static [`MusicBackend`] adapter for `backend`.
#[inline]
pub fn backend_for(backend: PlaybackBackend) -> &'static dyn MusicBackend {
    match backend {
        PlaybackBackend::AppleMusicNative => &AM_NATIVE,
        PlaybackBackend::AppleMusicWeb => &AM_WEB,
        PlaybackBackend::NetEase => &NETEASE,
        PlaybackBackend::QQMusic => &QQ,
        PlaybackBackend::KuGou => &KUGOU,
        PlaybackBackend::Local => &LOCAL,
        PlaybackBackend::Bilibili => &BILIBILI,
        PlaybackBackend::Spotify => &SPOTIFY,
        PlaybackBackend::CustomSource => &CUSTOM_SOURCE,
        PlaybackBackend::ExternalSmtc => &EXTERNAL_SMTC,
    }
}

/// Zero-allocation handle for built-in backends (`Static`) and reference-counted handle for
/// dynamically registered third-party plugin backends (`Dynamic`).
#[derive(Clone)]
pub enum BackendHandle {
    Static(&'static dyn MusicBackend),
    Dynamic(Arc<dyn MusicBackend>),
}

impl std::ops::Deref for BackendHandle {
    type Target = dyn MusicBackend;

    #[inline]
    fn deref(&self) -> &Self::Target {
        match self {
            Self::Static(b) => *b,
            Self::Dynamic(b) => &**b,
        }
    }
}

impl std::fmt::Debug for BackendHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Static(b) => f.debug_tuple("Static").field(&b.backend_id()).finish(),
            Self::Dynamic(b) => f.debug_tuple("Dynamic").field(&b.backend_id()).finish(),
        }
    }
}

/// Standalone registry store mapping plugin backend keys to monotonically interned [`BackendId`]s
/// (`>= BackendId::FIRST_DYNAMIC_ID`) and their currently active [`MusicBackend`] implementations.
pub struct DynamicBackendStore {
    key_to_id: HashMap<String, BackendId>,
    id_to_key: HashMap<BackendId, String>,
    backends: HashMap<BackendId, Arc<dyn MusicBackend>>,
    next_id: Option<u16>,
}

impl Default for DynamicBackendStore {
    fn default() -> Self {
        Self::new()
    }
}

impl DynamicBackendStore {
    pub fn new() -> Self {
        Self {
            key_to_id: HashMap::new(),
            id_to_key: HashMap::new(),
            backends: HashMap::new(),
            next_id: Some(BackendId::FIRST_DYNAMIC_ID),
        }
    }

    /// Returns the existing [`BackendId`] for `key` or assigns the next sequential ID, returning
    /// `None` if the `u16` dynamic ID space is exhausted.
    pub fn try_intern_id(&mut self, key: &str) -> Option<BackendId> {
        if let Some(&existing) = self.key_to_id.get(key) {
            return Some(existing);
        }
        let raw = self.next_id?;
        self.next_id = raw.checked_add(1);
        let id = BackendId(raw);
        let owned = key.to_string();
        self.key_to_id.insert(owned.clone(), id);
        self.id_to_key.insert(id, owned);
        Some(id)
    }

    pub fn intern_id(&mut self, key: &str) -> BackendId {
        self.try_intern_id(key)
            .expect("dynamic backend ID space (u16::MAX) exhausted")
    }

    pub fn register(&mut self, key: &str, backend: Arc<dyn MusicBackend>) -> BackendId {
        let id = self.intern_id(key);
        self.backends.insert(id, backend);
        id
    }

    pub fn unregister(&mut self, id: BackendId) -> bool {
        if id.is_builtin() {
            return false;
        }
        self.backends.remove(&id).is_some()
    }

    pub fn unregister_by_key(&mut self, key: &str) -> bool {
        self.key_to_id
            .get(key)
            .copied()
            .is_some_and(|id| self.backends.remove(&id).is_some())
    }

    pub fn id_for_key(&self, key: &str) -> Option<BackendId> {
        self.key_to_id.get(key).copied()
    }

    pub fn key_for_id(&self, id: BackendId) -> Option<String> {
        self.id_to_key.get(&id).cloned()
    }

    pub fn get(&self, id: BackendId) -> Option<Arc<dyn MusicBackend>> {
        self.backends.get(&id).cloned()
    }

    pub fn resolve(&self, id: BackendId) -> Option<BackendHandle> {
        if let Some(b) = id.as_builtin() {
            return Some(BackendHandle::Static(backend_for(b)));
        }
        self.backends.get(&id).cloned().map(BackendHandle::Dynamic)
    }

    pub fn list(&self) -> Vec<(BackendId, String, Arc<dyn MusicBackend>)> {
        let mut out: Vec<_> = self
            .backends
            .iter()
            .filter_map(|(&id, be)| {
                self.id_to_key
                    .get(&id)
                    .cloned()
                    .map(|key| (id, key, Arc::clone(be)))
            })
            .collect();
        out.sort_by_key(|(id, _, _)| *id);
        out
    }
}

static DYNAMIC_BACKENDS: Lazy<RwLock<DynamicBackendStore>> =
    Lazy::new(|| RwLock::new(DynamicBackendStore::new()));

pub fn intern_plugin_backend_id(key: &str) -> BackendId {
    DYNAMIC_BACKENDS
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .intern_id(key)
}

pub fn register_plugin_backend(key: &str, backend: Arc<dyn MusicBackend>) -> BackendId {
    DYNAMIC_BACKENDS
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .register(key, backend)
}

pub fn unregister_plugin_backend(id: BackendId) -> bool {
    if id.is_builtin() {
        return false;
    }
    DYNAMIC_BACKENDS
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .unregister(id)
}

pub fn unregister_plugin_backend_by_key(key: &str) -> bool {
    DYNAMIC_BACKENDS
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .unregister_by_key(key)
}

pub fn backend_id_for_key(key: &str) -> Option<BackendId> {
    DYNAMIC_BACKENDS
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .id_for_key(key)
}

pub fn backend_key_for_id(id: BackendId) -> Option<String> {
    if id.is_builtin() {
        return None;
    }
    DYNAMIC_BACKENDS
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .key_for_id(id)
}

/// Resolves a backend handle by [`BackendId`]. Built-in IDs (`0..=8`) return
/// [`BackendHandle::Static`] directly without locking or heap allocation.
#[inline]
pub fn backend_by_id(id: BackendId) -> Option<BackendHandle> {
    if let Some(b) = id.as_builtin() {
        return Some(BackendHandle::Static(backend_for(b)));
    }
    DYNAMIC_BACKENDS
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .get(id)
        .map(BackendHandle::Dynamic)
}

pub fn registered_plugin_backends() -> Vec<(BackendId, String, Arc<dyn MusicBackend>)> {
    DYNAMIC_BACKENDS
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .list()
}

/// Resolves a playable stream across `primary` and (when `req.allow_fallback` is `true` and
/// `fallback_order` is non-empty) each unique fallback [`BackendId`] in order using `lookup`.
pub async fn resolve_stream_across_handles<F>(
    primary: BackendId,
    track: &TrackRecord,
    req: &StreamResolveRequest,
    fallback_order: &[BackendId],
    mut lookup: F,
) -> Result<(BackendId, ResolvedAudioStream), String>
where
    F: FnMut(BackendId) -> Option<BackendHandle>,
{
    let mut candidates = Vec::with_capacity(
        1 + if req.allow_fallback {
            fallback_order.len()
        } else {
            0
        },
    );
    candidates.push(primary);
    if req.allow_fallback && !fallback_order.is_empty() {
        for &fb in fallback_order {
            if !candidates.contains(&fb) {
                candidates.push(fb);
            }
        }
    }

    let mut errors: Vec<(BackendId, String)> = Vec::new();
    for id in candidates {
        match lookup(id) {
            Some(handle) => match handle.resolve_stream(track, req).await {
                Ok(stream) => return Ok((id, stream)),
                Err(err) => errors.push((id, err)),
            },
            None => errors.push((id, format!("backend {id} is not registered"))),
        }
    }

    if errors.len() == 1 {
        return Err(errors.pop().map(|(_, e)| e).unwrap_or_default());
    }
    let summary = errors
        .into_iter()
        .map(|(id, e)| format!("{id}: {e}"))
        .collect::<Vec<_>>()
        .join("; ");
    Err(format!("all stream resolvers failed: {summary}"))
}

/// Resolves a playable stream via the global backend registry, starting with `primary` and falling
/// back across unique IDs in `fallback_order` when `req.allow_fallback` is `true`.
pub async fn resolve_stream_with_fallback(
    primary: BackendId,
    track: &TrackRecord,
    req: &StreamResolveRequest,
    fallback_order: &[BackendId],
) -> Result<(BackendId, ResolvedAudioStream), String> {
    resolve_stream_across_handles(primary, track, req, fallback_order, backend_by_id).await
}

#[inline]
fn is_universal_local_kind(kind: &str) -> bool {
    kind.starts_with("local-") || kind.starts_with("webdav-") || kind.starts_with("subsonic-")
}

#[inline]
fn is_apple_music_or_generic_kind(kind: &str) -> bool {
    !kind.starts_with("ne-")
        && !kind.starts_with("qq-")
        && !kind.starts_with("kg-")
        && !kind.starts_with("bili-")
        && !kind.eq_ignore_ascii_case("hires")
        && !kind.starts_with("sp-")
}

fn native_player_is_active() -> bool {
    #[cfg(target_os = "windows")]
    {
        native_player::is_active()
    }
    #[cfg(not(target_os = "windows"))]
    {
        false
    }
}

fn native_player_snapshot() -> SmtcState {
    #[cfg(target_os = "windows")]
    {
        if native_player::is_active() {
            return native_player::get_playback_state();
        }
    }
    SmtcState::default()
}

fn control_native_stream<'a>(
    req: TransportControlRequest,
) -> BoxFuture<'a, Result<SmtcState, String>> {
    Box::pin(async move {
        #[cfg(target_os = "windows")]
        {
            let act = req.action;
            let seek_sec = req.seek_sec;
            tokio::task::spawn_blocking(move || native_player::control(&act, seek_sec))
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

fn local_card_to_platform_card(c: local_media::LocalCard) -> PlatformCard {
    PlatformCard {
        id: c.id,
        kind: c.kind,
        title: c.title,
        subtitle: c.subtitle,
        description: c.description,
        artwork_url: c.artwork_url,
        badge: c.badge,
        track_input: c.track_input,
        ..PlatformCard::default()
    }
}

fn spotify_card_to_platform_card(c: spotify_api::SpotifyCard) -> PlatformCard {
    PlatformCard {
        id: c.id,
        kind: c.kind,
        title: c.title,
        subtitle: c.subtitle,
        description: c.description,
        artwork_url: c.artwork_url,
        badge: c.badge,
        track_input: c.track_input,
        ..PlatformCard::default()
    }
}

fn apple_music_native_snapshot() -> SmtcState {
    if am_agent::is_agent_active() {
        return am_agent::get_playback_state();
    }
    let os = smtc::get_smtc_state_for(SmtcSessionFilter::AppleMusicOnly);
    if os.active {
        return os;
    }
    if am_agent::is_agent_connected() {
        return am_agent::get_playback_state();
    }
    os
}

// ============================================================================
// 1. AppleMusicNative
// ============================================================================
impl MusicBackend for AppleMusicNativeBackend {
    fn id(&self) -> PlaybackBackend {
        PlaybackBackend::AppleMusicNative
    }

    fn is_detail_kind_compatible(&self, kind: &str) -> bool {
        is_universal_local_kind(kind) || is_apple_music_or_generic_kind(kind)
    }

    fn preferred_lyrics_source(&self) -> LyricsSourcePref {
        LyricsSourcePref::AppleMusic
    }

    fn auth_status(&self, input: &BackendAuthInput) -> BackendAuthStatus {
        if !input.am_user_token.trim().is_empty() || input.am_official_signed_in {
            BackendAuthStatus::Authenticated
        } else {
            BackendAuthStatus::GuestAvailable
        }
    }

    fn is_player_active(&self) -> bool {
        am_agent::is_agent_active()
            || smtc::get_smtc_state_for(SmtcSessionFilter::AppleMusicOnly).active
    }

    fn playback_snapshot(&self) -> SmtcState {
        apple_music_native_snapshot()
    }

    fn control_transport<'a>(
        &'a self,
        req: TransportControlRequest,
    ) -> BoxFuture<'a, Result<SmtcState, String>> {
        Box::pin(async move {
            let act = req.action;
            let seek_sec = req.seek_sec;
            let builtin = req.am_builtin_enabled;
            tokio::task::spawn_blocking(move || {
                if am_agent::is_agent_active()
                    || am_agent::is_agent_connected()
                    || (builtin && !am_agent::get_queue_tracks().is_empty())
                {
                    am_agent::control(&act, seek_sec)
                } else {
                    smtc::control_playback_for(
                        SmtcSessionFilter::AppleMusicOnly,
                        &act,
                        seek_sec,
                    )?;
                    Ok(apple_music_native_snapshot())
                }
            })
            .await
            .map_err(|e| e.to_string())
            .and_then(|r| r)
        })
    }

    fn fetch_home<'a>(
        &'a self,
        _ctx: BackendFetchContext,
    ) -> BoxFuture<'a, Result<HomePageData, String>> {
        Box::pin(async { Err("Apple Music home uses storefront editorial loader".to_string()) })
    }

    fn search_tracks<'a>(
        &'a self,
        _query: String,
        _ctx: BackendFetchContext,
    ) -> BoxFuture<'a, Result<Vec<AgentTrackInput>, String>> {
        Box::pin(async { Err("Apple Music search uses storefront catalog loader".to_string()) })
    }

    fn search_catalog<'a>(
        &'a self,
        _query: String,
        _ctx: BackendFetchContext,
    ) -> BoxFuture<'a, Result<PlatformSearchResult, String>> {
        Box::pin(async { Err("Apple Music search uses storefront catalog loader".to_string()) })
    }

    fn fetch_detail<'a>(
        &'a self,
        _kind: String,
        _id: String,
        _title_hint: String,
        _ctx: BackendFetchContext,
    ) -> BoxFuture<'a, Result<PlatformDetail, String>> {
        Box::pin(async { Err("Apple Music detail uses storefront AMP API loader".to_string()) })
    }

    fn fetch_history<'a>(
        &'a self,
        _ctx: BackendFetchContext,
    ) -> BoxFuture<'a, Result<PlayHistoryBundle, String>> {
        Box::pin(async { Ok(PlayHistoryBundle::default()) })
    }
}

// ============================================================================
// 2. AppleMusicWeb
// ============================================================================
impl MusicBackend for AppleMusicWebBackend {
    fn id(&self) -> PlaybackBackend {
        PlaybackBackend::AppleMusicWeb
    }

    fn is_detail_kind_compatible(&self, kind: &str) -> bool {
        is_universal_local_kind(kind) || is_apple_music_or_generic_kind(kind)
    }

    fn preferred_lyrics_source(&self) -> LyricsSourcePref {
        LyricsSourcePref::AppleMusic
    }

    fn auth_status(&self, input: &BackendAuthInput) -> BackendAuthStatus {
        if input.web_am_authorized || !input.am_user_token.trim().is_empty() {
            BackendAuthStatus::Authenticated
        } else {
            BackendAuthStatus::GuestAvailable
        }
    }

    fn is_player_active(&self) -> bool {
        #[cfg(target_os = "windows")]
        {
            web_am_player::is_active()
        }
        #[cfg(not(target_os = "windows"))]
        {
            false
        }
    }

    fn playback_snapshot(&self) -> SmtcState {
        #[cfg(target_os = "windows")]
        {
            if web_am_player::is_active() {
                return web_am_player::get_playback_state();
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
                web_am_player::control(&req.action, req.seek_sec).await
            }
            #[cfg(not(target_os = "windows"))]
            {
                let _ = req;
                Err("Apple Music Web player is only available on Windows".to_string())
            }
        })
    }

    fn fetch_home<'a>(
        &'a self,
        ctx: BackendFetchContext,
    ) -> BoxFuture<'a, Result<HomePageData, String>> {
        AM_NATIVE.fetch_home(ctx)
    }

    fn search_tracks<'a>(
        &'a self,
        query: String,
        ctx: BackendFetchContext,
    ) -> BoxFuture<'a, Result<Vec<AgentTrackInput>, String>> {
        AM_NATIVE.search_tracks(query, ctx)
    }

    fn search_catalog<'a>(
        &'a self,
        query: String,
        ctx: BackendFetchContext,
    ) -> BoxFuture<'a, Result<PlatformSearchResult, String>> {
        AM_NATIVE.search_catalog(query, ctx)
    }

    fn fetch_detail<'a>(
        &'a self,
        kind: String,
        id: String,
        title_hint: String,
        ctx: BackendFetchContext,
    ) -> BoxFuture<'a, Result<PlatformDetail, String>> {
        AM_NATIVE.fetch_detail(kind, id, title_hint, ctx)
    }

    fn fetch_history<'a>(
        &'a self,
        ctx: BackendFetchContext,
    ) -> BoxFuture<'a, Result<PlayHistoryBundle, String>> {
        AM_NATIVE.fetch_history(ctx)
    }
}

// ============================================================================
// 3. NetEase
// ============================================================================
impl MusicBackend for NetEaseBackend {
    fn id(&self) -> PlaybackBackend {
        PlaybackBackend::NetEase
    }

    fn home_error_label(&self) -> &str {
        "获取网易云精选失败"
    }

    fn sidebar_radio_label(&self) -> &str {
        "私人 FM"
    }

    fn sidebar_for_you_label(&self) -> &str {
        "每日推荐"
    }

    fn is_detail_kind_compatible(&self, kind: &str) -> bool {
        is_universal_local_kind(kind) || kind.starts_with("ne-")
    }

    fn preferred_lyrics_source(&self) -> LyricsSourcePref {
        LyricsSourcePref::NetEase
    }

    fn auth_status(&self, input: &BackendAuthInput) -> BackendAuthStatus {
        if netease_api::has_music_u_cookie(&input.netease_cookie) {
            BackendAuthStatus::Authenticated
        } else {
            BackendAuthStatus::GuestAvailable
        }
    }

    fn is_player_active(&self) -> bool {
        native_player_is_active()
    }

    fn playback_snapshot(&self) -> SmtcState {
        native_player_snapshot()
    }

    fn control_transport<'a>(
        &'a self,
        req: TransportControlRequest,
    ) -> BoxFuture<'a, Result<SmtcState, String>> {
        control_native_stream(req)
    }

    fn fetch_home<'a>(
        &'a self,
        ctx: BackendFetchContext,
    ) -> BoxFuture<'a, Result<HomePageData, String>> {
        Box::pin(async move {
            let bundle =
                netease_api::fetch_home_bundle(ctx.cookie_or_token.as_deref(), ctx.uid).await?;
            Ok(bundle.home_data)
        })
    }

    fn search_tracks<'a>(
        &'a self,
        query: String,
        ctx: BackendFetchContext,
    ) -> BoxFuture<'a, Result<Vec<AgentTrackInput>, String>> {
        Box::pin(async move {
            netease_api::search_songs_only(&query, 30, ctx.cookie_or_token.as_deref()).await
        })
    }

    fn search_catalog<'a>(
        &'a self,
        query: String,
        ctx: BackendFetchContext,
    ) -> BoxFuture<'a, Result<PlatformSearchResult, String>> {
        Box::pin(async move {
            let (arts, albs, pls, songs) =
                netease_api::search_catalog(&query, ctx.cookie_or_token.as_deref()).await?;
            Ok(PlatformSearchResult {
                artists: arts.iter().map(|c| c.to_platform_card()).collect(),
                albums: albs.iter().map(|c| c.to_platform_card()).collect(),
                playlists: pls.iter().map(|c| c.to_platform_card()).collect(),
                songs,
                direct_detail: None,
            })
        })
    }

    fn fetch_detail<'a>(
        &'a self,
        kind: String,
        id: String,
        title_hint: String,
        ctx: BackendFetchContext,
    ) -> BoxFuture<'a, Result<PlatformDetail, String>> {
        Box::pin(async move {
            netease_api::fetch_platform_detail(
                &kind,
                &id,
                &title_hint,
                ctx.cookie_or_token.as_deref(),
            )
            .await
        })
    }

    fn fetch_history<'a>(
        &'a self,
        ctx: BackendFetchContext,
    ) -> BoxFuture<'a, Result<PlayHistoryBundle, String>> {
        Box::pin(async move {
            netease_api::fetch_play_history_bundle(ctx.cookie_or_token.as_deref(), ctx.uid).await
        })
    }
}

// ============================================================================
// 4. QQMusic
// ============================================================================
impl MusicBackend for QQMusicBackend {
    fn id(&self) -> PlaybackBackend {
        PlaybackBackend::QQMusic
    }

    fn home_error_label(&self) -> &str {
        "获取 QQ 音乐主页失败"
    }

    fn sidebar_radio_label(&self) -> &str {
        "QQ 电台"
    }

    fn sidebar_for_you_label(&self) -> &str {
        "精选推荐"
    }

    fn is_detail_kind_compatible(&self, kind: &str) -> bool {
        is_universal_local_kind(kind) || kind.starts_with("qq-")
    }

    fn preferred_lyrics_source(&self) -> LyricsSourcePref {
        LyricsSourcePref::QQMusic
    }

    fn auth_status(&self, input: &BackendAuthInput) -> BackendAuthStatus {
        if qq_api::parse_qq_cookie_auth(&input.qq_cookie).has_auth() {
            BackendAuthStatus::Authenticated
        } else {
            BackendAuthStatus::GuestAvailable
        }
    }

    fn is_player_active(&self) -> bool {
        native_player_is_active()
    }

    fn playback_snapshot(&self) -> SmtcState {
        native_player_snapshot()
    }

    fn control_transport<'a>(
        &'a self,
        req: TransportControlRequest,
    ) -> BoxFuture<'a, Result<SmtcState, String>> {
        control_native_stream(req)
    }

    fn fetch_home<'a>(
        &'a self,
        ctx: BackendFetchContext,
    ) -> BoxFuture<'a, Result<HomePageData, String>> {
        Box::pin(async move { qq_api::fetch_home_page_data(ctx.cookie_or_token.as_deref()).await })
    }

    fn search_tracks<'a>(
        &'a self,
        query: String,
        ctx: BackendFetchContext,
    ) -> BoxFuture<'a, Result<Vec<AgentTrackInput>, String>> {
        Box::pin(async move {
            let (_, _, _, songs) =
                qq_api::search_catalog(&query, ctx.cookie_or_token.as_deref()).await?;
            Ok(songs)
        })
    }

    fn search_catalog<'a>(
        &'a self,
        query: String,
        ctx: BackendFetchContext,
    ) -> BoxFuture<'a, Result<PlatformSearchResult, String>> {
        Box::pin(async move {
            let (arts, albs, pls, songs) =
                qq_api::search_catalog(&query, ctx.cookie_or_token.as_deref()).await?;
            Ok(PlatformSearchResult {
                artists: arts.into_iter().map(|c| c.into_platform_card()).collect(),
                albums: albs.into_iter().map(|c| c.into_platform_card()).collect(),
                playlists: pls.into_iter().map(|c| c.into_platform_card()).collect(),
                songs,
                direct_detail: None,
            })
        })
    }

    fn fetch_detail<'a>(
        &'a self,
        kind: String,
        id: String,
        title_hint: String,
        ctx: BackendFetchContext,
    ) -> BoxFuture<'a, Result<PlatformDetail, String>> {
        Box::pin(async move {
            qq_api::fetch_platform_detail(&kind, &id, &title_hint, ctx.cookie_or_token.as_deref())
                .await
        })
    }

    fn fetch_history<'a>(
        &'a self,
        ctx: BackendFetchContext,
    ) -> BoxFuture<'a, Result<PlayHistoryBundle, String>> {
        Box::pin(async move {
            let limit = if ctx.history_limit > 0 {
                ctx.history_limit
            } else {
                80
            };
            qq_api::fetch_recent_plays(ctx.cookie_or_token.as_deref(), limit).await
        })
    }
}

// ============================================================================
// 4b. KuGou Music
// ============================================================================
impl MusicBackend for KuGouBackend {
    fn id(&self) -> PlaybackBackend {
        PlaybackBackend::KuGou
    }

    fn home_error_label(&self) -> &str {
        "获取酷狗音乐主页失败"
    }

    fn sidebar_radio_label(&self) -> &str {
        "酷狗电台"
    }

    fn sidebar_for_you_label(&self) -> &str {
        "每日推荐"
    }

    fn is_detail_kind_compatible(&self, kind: &str) -> bool {
        is_universal_local_kind(kind) || kind.starts_with("kg-")
    }

    fn preferred_lyrics_source(&self) -> LyricsSourcePref {
        LyricsSourcePref::Kugou
    }

    fn auth_status(&self, input: &BackendAuthInput) -> BackendAuthStatus {
        if kugou_api::parse_kugou_cookie(&input.kugou_cookie).has_auth() {
            BackendAuthStatus::Authenticated
        } else {
            BackendAuthStatus::GuestAvailable
        }
    }

    fn is_player_active(&self) -> bool {
        native_player_is_active()
    }

    fn playback_snapshot(&self) -> SmtcState {
        native_player_snapshot()
    }

    fn control_transport<'a>(
        &'a self,
        req: TransportControlRequest,
    ) -> BoxFuture<'a, Result<SmtcState, String>> {
        control_native_stream(req)
    }

    fn fetch_home<'a>(
        &'a self,
        ctx: BackendFetchContext,
    ) -> BoxFuture<'a, Result<HomePageData, String>> {
        Box::pin(async move {
            kugou_api::fetch_home_page_data(ctx.cookie_or_token.as_deref()).await
        })
    }

    fn search_tracks<'a>(
        &'a self,
        query: String,
        ctx: BackendFetchContext,
    ) -> BoxFuture<'a, Result<Vec<AgentTrackInput>, String>> {
        Box::pin(async move {
            kugou_api::search_songs_only(&query, 30, ctx.cookie_or_token.as_deref()).await
        })
    }

    fn search_catalog<'a>(
        &'a self,
        query: String,
        ctx: BackendFetchContext,
    ) -> BoxFuture<'a, Result<PlatformSearchResult, String>> {
        Box::pin(async move {
            let sr = kugou_api::search_catalog(&query, ctx.cookie_or_token.as_deref()).await?;
            Ok(PlatformSearchResult {
                artists: sr.artists,
                albums: sr.albums,
                playlists: sr.playlists,
                songs: sr.songs,
                direct_detail: None,
            })
        })
    }

    fn fetch_detail<'a>(
        &'a self,
        kind: String,
        id: String,
        title_hint: String,
        ctx: BackendFetchContext,
    ) -> BoxFuture<'a, Result<PlatformDetail, String>> {
        Box::pin(async move {
            kugou_api::fetch_platform_detail(
                &kind,
                &id,
                &title_hint,
                ctx.cookie_or_token.as_deref(),
            )
            .await
        })
    }

    fn fetch_history<'a>(
        &'a self,
        ctx: BackendFetchContext,
    ) -> BoxFuture<'a, Result<PlayHistoryBundle, String>> {
        Box::pin(async move {
            let limit = if ctx.history_limit > 0 {
                ctx.history_limit
            } else {
                80
            };
            kugou_api::fetch_recent_plays(ctx.cookie_or_token.as_deref(), limit).await
        })
    }

    fn resolve_stream<'a>(
        &'a self,
        track: &'a TrackRecord,
        req: &'a StreamResolveRequest,
    ) -> BoxFuture<'a, Result<ResolvedAudioStream, String>> {
        Box::pin(async move {
            let q = match req.quality_hint.to_ascii_lowercase().as_str() {
                "hires" | "high" | "flac24bit" => super::KuGouQuality::HiRes,
                "flac" | "lossless" => super::KuGouQuality::Flac,
                "128" | "128k" | "standard" => super::KuGouQuality::Mp3_128,
                _ => super::KuGouQuality::Mp3_320,
            };
            let catalog_id = track
                .opaque_json
                .as_ref()
                .and_then(|v| v.get("catalog_id"))
                .and_then(|v| v.as_str());
            kugou_api::resolve_song_stream(
                &track.id,
                catalog_id,
                q,
                req.cookie_or_token.as_deref(),
            )
            .await
        })
    }
}

// ============================================================================
// 5. Local / NAS
// ============================================================================
impl MusicBackend for LocalBackend {
    fn id(&self) -> PlaybackBackend {
        PlaybackBackend::Local
    }

    fn sidebar_radio_label(&self) -> &str {
        "随机漫游"
    }

    fn sidebar_for_you_label(&self) -> &str {
        "音乐目录"
    }

    fn is_detail_kind_compatible(&self, kind: &str) -> bool {
        is_universal_local_kind(kind)
    }

    fn auth_status(&self, input: &BackendAuthInput) -> BackendAuthStatus {
        if input.local_sources_count > 0 {
            BackendAuthStatus::Authenticated
        } else {
            BackendAuthStatus::NeedsSetup
        }
    }

    fn is_player_active(&self) -> bool {
        native_player_is_active()
    }

    fn playback_snapshot(&self) -> SmtcState {
        native_player_snapshot()
    }

    fn control_transport<'a>(
        &'a self,
        req: TransportControlRequest,
    ) -> BoxFuture<'a, Result<SmtcState, String>> {
        control_native_stream(req)
    }

    fn fetch_home<'a>(
        &'a self,
        ctx: BackendFetchContext,
    ) -> BoxFuture<'a, Result<HomePageData, String>> {
        Box::pin(async move {
            let bundle =
                local_media::scan_and_fetch_home(&ctx.local_sources, ctx.force_refresh).await?;
            Ok(HomePageData {
                home_sections: bundle
                    .browse_shelves
                    .into_iter()
                    .map(super::HomeSection::from_editorial_shelf)
                    .collect(),
                songs: bundle.songs,
                ..HomePageData::default()
            })
        })
    }

    fn search_tracks<'a>(
        &'a self,
        query: String,
        ctx: BackendFetchContext,
    ) -> BoxFuture<'a, Result<Vec<AgentTrackInput>, String>> {
        Box::pin(async move {
            let res = local_media::search_library(&ctx.local_sources, &query).await?;
            Ok(res.songs)
        })
    }

    fn search_catalog<'a>(
        &'a self,
        query: String,
        ctx: BackendFetchContext,
    ) -> BoxFuture<'a, Result<PlatformSearchResult, String>> {
        Box::pin(async move {
            let sr = local_media::search_library(&ctx.local_sources, &query).await?;
            Ok(PlatformSearchResult {
                artists: sr
                    .artists
                    .into_iter()
                    .map(local_card_to_platform_card)
                    .collect(),
                albums: sr
                    .albums
                    .into_iter()
                    .map(local_card_to_platform_card)
                    .collect(),
                playlists: sr
                    .playlists
                    .into_iter()
                    .map(local_card_to_platform_card)
                    .collect(),
                songs: sr.songs,
                direct_detail: None,
            })
        })
    }

    fn fetch_detail<'a>(
        &'a self,
        kind: String,
        id: String,
        _title_hint: String,
        ctx: BackendFetchContext,
    ) -> BoxFuture<'a, Result<PlatformDetail, String>> {
        Box::pin(async move {
            let det = local_media::fetch_detail(&ctx.local_sources, &kind, &id).await?;
            Ok(PlatformDetail {
                kind: det.kind,
                id: det.id,
                title: det.title,
                subtitle: det.subtitle,
                description: det.description,
                artwork_url: det.artwork_url,
                tracks: det.tracks,
                ..PlatformDetail::default()
            })
        })
    }

    fn fetch_history<'a>(
        &'a self,
        _ctx: BackendFetchContext,
    ) -> BoxFuture<'a, Result<PlayHistoryBundle, String>> {
        Box::pin(async { Ok(PlayHistoryBundle::default()) })
    }
}

// ============================================================================
// 6. Bilibili
// ============================================================================
impl MusicBackend for BilibiliBackend {
    fn id(&self) -> PlaybackBackend {
        PlaybackBackend::Bilibili
    }

    fn sidebar_radio_label(&self) -> &str {
        "声音电台"
    }

    fn sidebar_for_you_label(&self) -> &str {
        "助眠精选"
    }

    fn sidebar_recent_label(&self) -> &str {
        "历史记录"
    }

    fn is_detail_kind_compatible(&self, kind: &str) -> bool {
        is_universal_local_kind(kind)
            || kind.starts_with("bili-")
            || kind == bilibili_api::BILI_HIRES_KIND
            || kind.eq_ignore_ascii_case("hires")
    }

    fn auth_status(&self, input: &BackendAuthInput) -> BackendAuthStatus {
        if !input.bili_cookie.trim().is_empty() {
            BackendAuthStatus::Authenticated
        } else {
            BackendAuthStatus::GuestAvailable
        }
    }

    fn is_player_active(&self) -> bool {
        native_player_is_active()
    }

    fn playback_snapshot(&self) -> SmtcState {
        native_player_snapshot()
    }

    fn control_transport<'a>(
        &'a self,
        req: TransportControlRequest,
    ) -> BoxFuture<'a, Result<SmtcState, String>> {
        control_native_stream(req)
    }

    fn fetch_home<'a>(
        &'a self,
        ctx: BackendFetchContext,
    ) -> BoxFuture<'a, Result<HomePageData, String>> {
        Box::pin(async move {
            let bundle = bilibili_api::fetch_home_bundle(ctx.cookie_or_token.as_deref()).await?;
            Ok(bundle.into_home_page_data())
        })
    }

    fn search_tracks<'a>(
        &'a self,
        query: String,
        ctx: BackendFetchContext,
    ) -> BoxFuture<'a, Result<Vec<AgentTrackInput>, String>> {
        Box::pin(async move {
            let res = bilibili_api::search(&query, ctx.cookie_or_token.as_deref()).await?;
            Ok(res.songs)
        })
    }

    fn search_catalog<'a>(
        &'a self,
        query: String,
        ctx: BackendFetchContext,
    ) -> BoxFuture<'a, Result<PlatformSearchResult, String>> {
        Box::pin(async move {
            let sr = bilibili_api::search(&query, ctx.cookie_or_token.as_deref()).await?;
            if let Some(det) = sr.direct_detail {
                return Ok(PlatformSearchResult {
                    direct_detail: Some(det.into_platform_detail()),
                    ..PlatformSearchResult::default()
                });
            }
            let mut artists = Vec::new();
            let mut albums = Vec::new();
            let mut playlists = Vec::new();
            for c in sr.cards {
                let pc = c.to_platform_card();
                match pc.kind.as_str() {
                    "bili-up" => artists.push(pc),
                    "bili-fav" | "bili-season" | "bili-series" | "bili-channel" => {
                        playlists.push(pc)
                    }
                    _ => albums.push(pc),
                }
            }
            Ok(PlatformSearchResult {
                artists,
                albums,
                playlists,
                songs: sr.songs,
                direct_detail: None,
            })
        })
    }

    fn fetch_detail<'a>(
        &'a self,
        kind: String,
        id: String,
        _title_hint: String,
        ctx: BackendFetchContext,
    ) -> BoxFuture<'a, Result<PlatformDetail, String>> {
        Box::pin(async move {
            bilibili_api::fetch_platform_detail(&kind, &id, ctx.cookie_or_token.as_deref()).await
        })
    }

    fn fetch_history<'a>(
        &'a self,
        ctx: BackendFetchContext,
    ) -> BoxFuture<'a, Result<PlayHistoryBundle, String>> {
        Box::pin(async move {
            let ck = ctx.cookie_or_token.as_deref().unwrap_or("").trim();
            if ck.is_empty() {
                return Ok(PlayHistoryBundle::default());
            }
            bilibili_api::fetch_watch_history(ck, 60).await
        })
    }
}

// ============================================================================
// 7. Spotify
// ============================================================================
impl MusicBackend for SpotifyBackend {
    fn id(&self) -> PlaybackBackend {
        PlaybackBackend::Spotify
    }

    fn sidebar_radio_label(&self) -> &str {
        "随心听"
    }

    fn sidebar_for_you_label(&self) -> &str {
        "为你推荐"
    }

    fn is_detail_kind_compatible(&self, kind: &str) -> bool {
        is_universal_local_kind(kind) || kind.starts_with("sp-")
    }

    fn auth_status(&self, input: &BackendAuthInput) -> BackendAuthStatus {
        if !input.spotify_token.trim().is_empty() || input.spotify_user_session {
            BackendAuthStatus::Authenticated
        } else {
            BackendAuthStatus::GuestAvailable
        }
    }

    fn is_player_active(&self) -> bool {
        #[cfg(target_os = "windows")]
        {
            spotify_player::is_active()
        }
        #[cfg(not(target_os = "windows"))]
        {
            false
        }
    }

    fn playback_snapshot(&self) -> SmtcState {
        #[cfg(target_os = "windows")]
        {
            if spotify_player::is_active() {
                return spotify_player::get_playback_state();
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
                spotify_player::control(&req.action, req.seek_sec, req.spotify_token.as_deref())
                    .await
            }
            #[cfg(not(target_os = "windows"))]
            {
                let _ = req;
                Err("Spotify player is only available on Windows".to_string())
            }
        })
    }

    fn fetch_home<'a>(
        &'a self,
        ctx: BackendFetchContext,
    ) -> BoxFuture<'a, Result<HomePageData, String>> {
        Box::pin(async move {
            let cred = ctx.cookie_or_token.unwrap_or_default();
            spotify_api::fetch_home_page_data(&cred).await
        })
    }

    fn search_tracks<'a>(
        &'a self,
        query: String,
        ctx: BackendFetchContext,
    ) -> BoxFuture<'a, Result<Vec<AgentTrackInput>, String>> {
        Box::pin(async move {
            let cred = ctx.cookie_or_token.unwrap_or_default();
            let res = spotify_api::search(&query, &cred).await?;
            Ok(res.songs)
        })
    }

    fn search_catalog<'a>(
        &'a self,
        query: String,
        ctx: BackendFetchContext,
    ) -> BoxFuture<'a, Result<PlatformSearchResult, String>> {
        Box::pin(async move {
            let cred = ctx.cookie_or_token.unwrap_or_default();
            let sr = spotify_api::search(&query, &cred).await?;
            if let Some(det) = sr.direct_detail {
                return Ok(PlatformSearchResult {
                    direct_detail: Some(PlatformDetail {
                        id: det.id,
                        kind: det.kind,
                        title: det.title,
                        subtitle: det.subtitle,
                        description: det.description,
                        artwork_url: det.artwork_url,
                        tracks: det.tracks,
                        related_cards: det
                            .related_albums
                            .into_iter()
                            .map(spotify_card_to_platform_card)
                            .collect(),
                        release_sections: det.release_sections,
                        ..PlatformDetail::default()
                    }),
                    ..PlatformSearchResult::default()
                });
            }
            Ok(PlatformSearchResult {
                artists: sr
                    .artists
                    .into_iter()
                    .map(spotify_card_to_platform_card)
                    .collect(),
                albums: sr
                    .albums
                    .into_iter()
                    .map(spotify_card_to_platform_card)
                    .collect(),
                playlists: sr
                    .playlists
                    .into_iter()
                    .map(spotify_card_to_platform_card)
                    .collect(),
                songs: sr.songs,
                direct_detail: None,
            })
        })
    }

    fn fetch_detail<'a>(
        &'a self,
        kind: String,
        id: String,
        _title_hint: String,
        ctx: BackendFetchContext,
    ) -> BoxFuture<'a, Result<PlatformDetail, String>> {
        Box::pin(async move {
            let cred = ctx.cookie_or_token.unwrap_or_default();
            spotify_api::fetch_platform_detail(&kind, &id, &cred).await
        })
    }

    fn fetch_history<'a>(
        &'a self,
        ctx: BackendFetchContext,
    ) -> BoxFuture<'a, Result<PlayHistoryBundle, String>> {
        Box::pin(async move {
            let cred = ctx.cookie_or_token.unwrap_or_default();
            spotify_api::fetch_recently_played(&cred).await
        })
    }
}

// ============================================================================
// 8. CustomSource (Sandboxed QuickJS LX / MusicFree / JS Audio Sources)
// ============================================================================
impl MusicBackend for CustomSourceBackend {
    fn id(&self) -> PlaybackBackend {
        PlaybackBackend::CustomSource
    }

    fn is_detail_kind_compatible(&self, kind: &str) -> bool {
        is_universal_local_kind(kind) || kind.starts_with("cs-")
    }

    fn auth_status(&self, input: &BackendAuthInput) -> BackendAuthStatus {
        if input.custom_sources_count > 0 {
            BackendAuthStatus::Authenticated
        } else {
            BackendAuthStatus::NeedsSetup
        }
    }

    fn is_player_active(&self) -> bool {
        native_player_is_active()
    }

    fn playback_snapshot(&self) -> SmtcState {
        native_player_snapshot()
    }

    fn control_transport<'a>(
        &'a self,
        req: TransportControlRequest,
    ) -> BoxFuture<'a, Result<SmtcState, String>> {
        control_native_stream(req)
    }

    fn fetch_home<'a>(
        &'a self,
        _ctx: BackendFetchContext,
    ) -> BoxFuture<'a, Result<HomePageData, String>> {
        Box::pin(async { Ok(HomePageData::default()) })
    }

    fn search_tracks<'a>(
        &'a self,
        query: String,
        _ctx: BackendFetchContext,
    ) -> BoxFuture<'a, Result<Vec<AgentTrackInput>, String>> {
        Box::pin(async move { crate::custom_sources::search_active_source(&query, 1).await })
    }

    fn search_catalog<'a>(
        &'a self,
        query: String,
        _ctx: BackendFetchContext,
    ) -> BoxFuture<'a, Result<PlatformSearchResult, String>> {
        Box::pin(async move {
            let songs = crate::custom_sources::search_active_source(&query, 1).await?;
            Ok(PlatformSearchResult {
                songs,
                ..PlatformSearchResult::default()
            })
        })
    }

    fn fetch_detail<'a>(
        &'a self,
        _kind: String,
        _id: String,
        _title_hint: String,
        _ctx: BackendFetchContext,
    ) -> BoxFuture<'a, Result<PlatformDetail, String>> {
        Box::pin(async { Err("自定义音源暂不支持容器详情页".to_string()) })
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
        Box::pin(async move {
            let agent_track = track.to_agent_track();
            let quality = req.quality_hint.trim();
            let quality = if quality.is_empty() {
                crate::custom_sources::CustomSourceQuality::default().api_str()
            } else {
                quality
            };
            crate::custom_sources::resolve_track_stream_for_playback(&agent_track, quality).await
        })
    }
}

// ============================================================================
// 9. ExternalSmtc
// ============================================================================
impl MusicBackend for ExternalSmtcBackend {
    fn id(&self) -> PlaybackBackend {
        PlaybackBackend::ExternalSmtc
    }

    fn is_detail_kind_compatible(&self, kind: &str) -> bool {
        is_universal_local_kind(kind) || is_apple_music_or_generic_kind(kind)
    }

    fn auth_status(&self, _input: &BackendAuthInput) -> BackendAuthStatus {
        BackendAuthStatus::GuestAvailable
    }

    fn is_player_active(&self) -> bool {
        smtc::get_smtc_state_for(SmtcSessionFilter::AnyExternal).active
    }

    fn playback_snapshot(&self) -> SmtcState {
        smtc::get_smtc_state_for(SmtcSessionFilter::AnyExternal)
    }

    fn control_transport<'a>(
        &'a self,
        req: TransportControlRequest,
    ) -> BoxFuture<'a, Result<SmtcState, String>> {
        Box::pin(async move {
            let act = req.action;
            let seek_sec = req.seek_sec;
            tokio::task::spawn_blocking(move || {
                let nav_settle =
                    act.eq_ignore_ascii_case("next") || act.eq_ignore_ascii_case("prev");
                smtc::control_playback_for(SmtcSessionFilter::AnyExternal, &act, seek_sec)?;
                if nav_settle {
                    std::thread::sleep(std::time::Duration::from_millis(75));
                }
                Ok(smtc::get_smtc_state_for(SmtcSessionFilter::AnyExternal))
            })
            .await
            .map_err(|e| e.to_string())
            .and_then(|r| r)
        })
    }

    fn fetch_home<'a>(
        &'a self,
        _ctx: BackendFetchContext,
    ) -> BoxFuture<'a, Result<HomePageData, String>> {
        Box::pin(async { Ok(HomePageData::default()) })
    }

    fn search_tracks<'a>(
        &'a self,
        _query: String,
        _ctx: BackendFetchContext,
    ) -> BoxFuture<'a, Result<Vec<AgentTrackInput>, String>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn search_catalog<'a>(
        &'a self,
        _query: String,
        _ctx: BackendFetchContext,
    ) -> BoxFuture<'a, Result<PlatformSearchResult, String>> {
        Box::pin(async { Ok(PlatformSearchResult::default()) })
    }

    fn fetch_detail<'a>(
        &'a self,
        _kind: String,
        _id: String,
        _title_hint: String,
        _ctx: BackendFetchContext,
    ) -> BoxFuture<'a, Result<PlatformDetail, String>> {
        Box::pin(async { Err("External SMTC mode has no catalog container detail".to_string()) })
    }

    fn fetch_history<'a>(
        &'a self,
        _ctx: BackendFetchContext,
    ) -> BoxFuture<'a, Result<PlayHistoryBundle, String>> {
        Box::pin(async { Ok(PlayHistoryBundle::default()) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backend_for_covers_all_variants_and_roundtrips_u8_identity() {
        for b in PlaybackBackend::ALL {
            let adapter = backend_for(b);
            assert_eq!(adapter.id(), b);
            assert_eq!(PlaybackBackend::from_u8(b.to_u8()), b);
            assert_eq!(adapter.short_label(), b.short_label());
            assert_eq!(adapter.display_name(), b.display_name());
            assert_eq!(adapter.mode_tag(), b.mode_tag());
            assert_eq!(adapter.capabilities(), b.capabilities());
            assert!(
                adapter.is_detail_kind_compatible("local-album"),
                "local-* containers must remain universally compatible under {:?}",
                b
            );
        }

        assert!(backend_for(PlaybackBackend::NetEase).is_detail_kind_compatible("ne-playlist"));
        assert!(!backend_for(PlaybackBackend::NetEase).is_detail_kind_compatible("qq-playlist"));
        assert!(backend_for(PlaybackBackend::QQMusic).is_detail_kind_compatible("qq-album"));
        assert!(backend_for(PlaybackBackend::Bilibili).is_detail_kind_compatible("bili-fav"));
        assert!(backend_for(PlaybackBackend::Bilibili).is_detail_kind_compatible("hires"));
        assert!(backend_for(PlaybackBackend::Spotify).is_detail_kind_compatible("sp-album"));
        assert!(!backend_for(PlaybackBackend::AppleMusicNative).is_detail_kind_compatible("sp-album"));
        assert!(backend_for(PlaybackBackend::AppleMusicNative).is_detail_kind_compatible("playlists"));
    }

    #[test]
    fn backend_adapters_report_consistent_sidebar_labels_and_auth_status() {
        assert_eq!(backend_for(PlaybackBackend::NetEase).sidebar_radio_label(), "私人 FM");
        assert_eq!(backend_for(PlaybackBackend::NetEase).sidebar_for_you_label(), "每日推荐");
        assert_eq!(backend_for(PlaybackBackend::QQMusic).sidebar_radio_label(), "QQ 电台");
        assert_eq!(backend_for(PlaybackBackend::QQMusic).sidebar_for_you_label(), "精选推荐");
        assert_eq!(backend_for(PlaybackBackend::Local).sidebar_radio_label(), "随机漫游");
        assert_eq!(backend_for(PlaybackBackend::Local).sidebar_for_you_label(), "音乐目录");
        assert_eq!(backend_for(PlaybackBackend::Bilibili).sidebar_radio_label(), "声音电台");
        assert_eq!(backend_for(PlaybackBackend::Bilibili).sidebar_for_you_label(), "助眠精选");
        assert_eq!(backend_for(PlaybackBackend::Spotify).sidebar_radio_label(), "随心听");
        assert_eq!(backend_for(PlaybackBackend::Spotify).sidebar_for_you_label(), "为你推荐");
        assert_eq!(backend_for(PlaybackBackend::AppleMusicNative).sidebar_recent_label(), "最近添加");
        assert_eq!(backend_for(PlaybackBackend::NetEase).sidebar_recent_label(), "听歌记录");

        let empty = BackendAuthInput::default();
        assert_eq!(
            backend_for(PlaybackBackend::Local).auth_status(&empty),
            BackendAuthStatus::NeedsSetup
        );
        assert_eq!(
            backend_for(PlaybackBackend::NetEase).auth_status(&empty),
            BackendAuthStatus::GuestAvailable
        );

        let authed = BackendAuthInput {
            local_sources_count: 1,
            bili_cookie: "SESSDATA=abc".to_string(),
            ..Default::default()
        };
        assert_eq!(
            backend_for(PlaybackBackend::Local).auth_status(&authed),
            BackendAuthStatus::Authenticated
        );
        assert_eq!(
            backend_for(PlaybackBackend::Bilibili).auth_status(&authed),
            BackendAuthStatus::Authenticated
        );
    }

    struct MockPluginBackend {
        backend_id: BackendId,
        label: String,
        caps: super::super::BackendCapabilities,
        calls: Arc<std::sync::atomic::AtomicUsize>,
        last_track: Arc<std::sync::Mutex<Option<TrackRecord>>>,
        outcome: Result<String, String>,
    }

    impl MockPluginBackend {
        fn new(backend_id: BackendId, label: &str, outcome: Result<&str, &str>) -> Arc<Self> {
            Arc::new(Self {
                backend_id,
                label: label.to_string(),
                caps: super::super::BackendCapabilities {
                    supports_guest_browse: true,
                    supports_quality_select: true,
                    ..Default::default()
                },
                calls: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
                last_track: Arc::new(std::sync::Mutex::new(None)),
                outcome: outcome.map(str::to_string).map_err(str::to_string),
            })
        }

        fn call_count(&self) -> usize {
            self.calls.load(std::sync::atomic::Ordering::SeqCst)
        }
    }

    impl MusicBackend for MockPluginBackend {
        fn id(&self) -> PlaybackBackend {
            PlaybackBackend::CustomSource
        }

        fn backend_id(&self) -> BackendId {
            self.backend_id
        }

        fn short_label(&self) -> &str {
            &self.label
        }

        fn display_name(&self) -> &str {
            &self.label
        }

        fn mode_tag(&self) -> &str {
            &self.label
        }

        fn capabilities(&self) -> &super::super::BackendCapabilities {
            &self.caps
        }

        fn is_detail_kind_compatible(&self, kind: &str) -> bool {
            is_universal_local_kind(kind)
        }

        fn auth_status(&self, _input: &BackendAuthInput) -> BackendAuthStatus {
            BackendAuthStatus::GuestAvailable
        }

        fn is_player_active(&self) -> bool {
            false
        }

        fn playback_snapshot(&self) -> SmtcState {
            SmtcState::default()
        }

        fn control_transport<'a>(
            &'a self,
            _req: TransportControlRequest,
        ) -> BoxFuture<'a, Result<SmtcState, String>> {
            Box::pin(async { Ok(SmtcState::default()) })
        }

        fn fetch_home<'a>(
            &'a self,
            _ctx: BackendFetchContext,
        ) -> BoxFuture<'a, Result<HomePageData, String>> {
            Box::pin(async { Ok(HomePageData::default()) })
        }

        fn search_tracks<'a>(
            &'a self,
            _query: String,
            _ctx: BackendFetchContext,
        ) -> BoxFuture<'a, Result<Vec<AgentTrackInput>, String>> {
            Box::pin(async { Ok(Vec::new()) })
        }

        fn search_catalog<'a>(
            &'a self,
            _query: String,
            _ctx: BackendFetchContext,
        ) -> BoxFuture<'a, Result<PlatformSearchResult, String>> {
            Box::pin(async { Ok(PlatformSearchResult::default()) })
        }

        fn fetch_detail<'a>(
            &'a self,
            _kind: String,
            _id: String,
            _title_hint: String,
            _ctx: BackendFetchContext,
        ) -> BoxFuture<'a, Result<PlatformDetail, String>> {
            Box::pin(async { Err("unsupported".to_string()) })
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
            _req: &'a StreamResolveRequest,
        ) -> BoxFuture<'a, Result<ResolvedAudioStream, String>> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            *self.last_track.lock().unwrap_or_else(|e| e.into_inner()) = Some(track.clone());
            let outcome = self.outcome.clone();
            Box::pin(async move {
                outcome.map(|url| ResolvedAudioStream {
                    url,
                    file_ext: "flac".to_string(),
                    ..Default::default()
                })
            })
        }
    }

    struct GlobalUnregisterGuard(Vec<BackendId>);
    impl Drop for GlobalUnregisterGuard {
        fn drop(&mut self) {
            for id in &self.0 {
                unregister_plugin_backend(*id);
            }
        }
    }

    #[test]
    fn dynamic_backend_store_starts_at_nine_interns_stably_and_unregisters() {
        let mut store = DynamicBackendStore::new();
        let id_a = store.intern_id("plugin.alpha");
        assert_eq!(id_a, BackendId(BackendId::FIRST_DYNAMIC_ID));
        assert_eq!(store.intern_id("plugin.alpha"), id_a);
        let id_b = store.intern_id("plugin.beta");
        assert_eq!(id_b, BackendId(BackendId::FIRST_DYNAMIC_ID + 1));
        assert_eq!(store.id_for_key("plugin.alpha"), Some(id_a));
        assert_eq!(store.key_for_id(id_b).as_deref(), Some("plugin.beta"));
        assert!(store.resolve(id_a).is_none());

        let mock_a = MockPluginBackend::new(id_a, "Alpha", Ok("https://a.example/1.flac"));
        let reg_id = store.register("plugin.alpha", mock_a);
        assert_eq!(reg_id, id_a);
        assert!(matches!(store.resolve(id_a), Some(BackendHandle::Dynamic(_))));
        assert!(matches!(
            store.resolve(BackendId::NETEASE),
            Some(BackendHandle::Static(_))
        ));
        assert_eq!(store.list().len(), 1);
        assert_eq!(store.list()[0].0, id_a);
        assert_eq!(store.list()[0].1, "plugin.alpha");

        assert!(!store.unregister(BackendId::NETEASE));
        assert!(store.unregister(id_a));
        assert!(!store.unregister(id_a));
        assert!(store.resolve(id_a).is_none());
        assert!(store.list().is_empty());

        let mock_b = MockPluginBackend::new(id_b, "Beta", Ok("https://b.example/1.flac"));
        store.register("plugin.beta", mock_b);
        assert!(store.unregister_by_key("plugin.beta"));
        assert!(!store.unregister_by_key("plugin.beta"));
        assert!(!store.unregister_by_key("plugin.missing"));

        // Re-registering preserves the previously interned ID.
        let mock_a2 = MockPluginBackend::new(id_a, "Alpha2", Ok("https://a.example/2.flac"));
        assert_eq!(store.register("plugin.alpha", mock_a2), id_a);

        // Overflow guard at u16::MAX avoids wraparound cleanly.
        let mut full = DynamicBackendStore::new();
        full.next_id = Some(u16::MAX);
        assert_eq!(full.try_intern_id("last"), Some(BackendId(u16::MAX)));
        assert_eq!(full.try_intern_id("overflow"), None);
        assert_eq!(full.try_intern_id("last"), Some(BackendId(u16::MAX)));
    }

    #[test]
    fn backend_by_id_returns_static_for_builtins_and_dynamic_for_plugins() {
        for b in PlaybackBackend::ALL {
            let id = BackendId::from_builtin(b);
            let handle = backend_by_id(id).expect("builtin handle must exist");
            assert!(matches!(handle, BackendHandle::Static(_)));
            assert_eq!(handle.id(), b);
            assert_eq!(handle.backend_id(), id);
        }
        assert!(backend_by_id(BackendId(60_001)).is_none());
        assert_eq!(backend_key_for_id(BackendId::SPOTIFY), None);
        assert!(!unregister_plugin_backend(BackendId::SPOTIFY));

        let key = "test.p1_backend.static_vs_dynamic";
        let interned = intern_plugin_backend_id(key);
        let mock = MockPluginBackend::new(interned, "TestDyn", Ok("https://dyn.example/a.flac"));
        let id = register_plugin_backend(key, mock);
        let _guard = GlobalUnregisterGuard(vec![id]);
        assert_eq!(id, interned);
        assert!(id.is_plugin());
        assert_eq!(backend_id_for_key(key), Some(id));
        assert_eq!(backend_key_for_id(id).as_deref(), Some(key));

        let handle = backend_by_id(id).expect("dynamic handle must exist");
        assert!(matches!(handle, BackendHandle::Dynamic(_)));
        assert_eq!(handle.short_label(), "TestDyn");
        assert!(handle.capabilities().supports_quality_select);
        assert!(registered_plugin_backends()
            .iter()
            .any(|(rid, rkey, _)| *rid == id && rkey == key));

        assert!(unregister_plugin_backend(id));
        assert!(!unregister_plugin_backend(id));
        assert!(backend_by_id(id).is_none());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn resolve_stream_passes_full_track_record_and_opaque_json() {
        let agent = AgentTrackInput {
            id: "cs:src1:wy:9988".to_string(),
            name: "Nocturne".to_string(),
            artist_name: "Chopin".to_string(),
            album_name: "Op. 9".to_string(),
            duration_sec: 273.5,
            ..Default::default()
        };
        let mut record = TrackRecord::from_agent_track(&agent, BackendId::CUSTOM_SOURCE);
        assert_eq!(record.id, "cs:src1:wy:9988");
        assert_eq!(record.title, "Nocturne");
        assert_eq!(record.artist, "Chopin");
        assert_eq!(record.album, "Op. 9");
        assert_eq!(record.duration_ms, 273_500);
        assert_eq!(record.backend_id, BackendId::CUSTOM_SOURCE);
        assert_eq!(record.source_platform.as_deref(), Some("wy"));
        let roundtrip = record.to_agent_track();
        assert_eq!(roundtrip.name, "Nocturne");
        assert!((roundtrip.duration_sec - 273.5).abs() < 1e-6);

        let opaque = serde_json::json!({
            "songmid": "001ABC",
            "hash": "deadbeef",
            "nested": { "tiers": [128, 320, 960] }
        });
        record.opaque_json = Some(opaque.clone());

        let mock = MockPluginBackend::new(BackendId(99), "Echo", Ok("https://cdn.example/nocturne.flac"));
        let handle = BackendHandle::Dynamic(mock.clone());
        let req = StreamResolveRequest {
            quality_hint: "flac".to_string(),
            cookie_or_token: Some("tok=1".to_string()),
            allow_fallback: false,
        };
        let stream = handle
            .resolve_stream(&record, &req)
            .await
            .expect("resolve_stream should succeed");
        assert_eq!(stream.url, "https://cdn.example/nocturne.flac");

        let captured = mock
            .last_track
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .expect("mock must receive TrackRecord");
        assert_eq!(captured.id, "cs:src1:wy:9988");
        assert_eq!(captured.title, "Nocturne");
        assert_eq!(captured.artist, "Chopin");
        assert_eq!(captured.album, "Op. 9");
        assert_eq!(captured.duration_ms, 273_500);
        assert_eq!(captured.opaque_json, Some(opaque));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn resolve_stream_with_fallback_orders_dedups_and_aggregates_errors() {
        let track = TrackRecord {
            id: "t-1".to_string(),
            title: "Song".to_string(),
            artist: "Artist".to_string(),
            album: "Album".to_string(),
            duration_ms: 180_000,
            backend_id: BackendId(50),
            source_platform: Some("mock".to_string()),
            opaque_json: None,
        };
        let allow_req = StreamResolveRequest {
            quality_hint: "320k".to_string(),
            cookie_or_token: None,
            allow_fallback: true,
        };

        // 1. Primary succeeds -> fallback is never called.
        let p_ok = MockPluginBackend::new(BackendId(50), "P", Ok("https://primary.example/ok.mp3"));
        let s_ok = MockPluginBackend::new(BackendId(51), "S", Ok("https://secondary.example/ok.mp3"));
        let (winner, stream) = resolve_stream_across_handles(
            BackendId(50),
            &track,
            &allow_req,
            &[BackendId(51)],
            |id| match id.raw() {
                50 => Some(BackendHandle::Dynamic(p_ok.clone())),
                51 => Some(BackendHandle::Dynamic(s_ok.clone())),
                _ => None,
            },
        )
        .await
        .expect("primary should succeed");
        assert_eq!(winner, BackendId(50));
        assert_eq!(stream.url, "https://primary.example/ok.mp3");
        assert_eq!(p_ok.call_count(), 1);
        assert_eq!(s_ok.call_count(), 0);

        // 2. Primary fails with allow_fallback=true -> secondary succeeds and duplicate IDs are skipped.
        let p_err = MockPluginBackend::new(BackendId(50), "P", Err("primary timeout"));
        let s_ok2 = MockPluginBackend::new(BackendId(51), "S", Ok("https://secondary.example/2.mp3"));
        let (winner2, stream2) = resolve_stream_across_handles(
            BackendId(50),
            &track,
            &allow_req,
            &[BackendId(50), BackendId(51), BackendId(51)],
            |id| match id.raw() {
                50 => Some(BackendHandle::Dynamic(p_err.clone())),
                51 => Some(BackendHandle::Dynamic(s_ok2.clone())),
                _ => None,
            },
        )
        .await
        .expect("secondary should succeed");
        assert_eq!(winner2, BackendId(51));
        assert_eq!(stream2.url, "https://secondary.example/2.mp3");
        assert_eq!(p_err.call_count(), 1);
        assert_eq!(s_ok2.call_count(), 1);

        // 3. allow_fallback=false -> secondary is not invoked.
        let no_fb_req = StreamResolveRequest {
            allow_fallback: false,
            ..allow_req.clone()
        };
        let p_err2 = MockPluginBackend::new(BackendId(50), "P", Err("vip only"));
        let s_unused = MockPluginBackend::new(BackendId(51), "S", Ok("https://unused.example/x.mp3"));
        let err_single = resolve_stream_across_handles(
            BackendId(50),
            &track,
            &no_fb_req,
            &[BackendId(51)],
            |id| match id.raw() {
                50 => Some(BackendHandle::Dynamic(p_err2.clone())),
                51 => Some(BackendHandle::Dynamic(s_unused.clone())),
                _ => None,
            },
        )
        .await
        .expect_err("must fail without fallback");
        assert_eq!(err_single, "vip only");
        assert_eq!(s_unused.call_count(), 0);

        // 4. All fail -> returns aggregated error covering each backend (and exercises global registry).
        let k1 = "test.p1_backend.fb_fail_primary";
        let k2 = "test.p1_backend.fb_fail_secondary";
        let id1 = intern_plugin_backend_id(k1);
        let id2 = intern_plugin_backend_id(k2);
        let g1 = MockPluginBackend::new(id1, "G1", Err("first broken"));
        let g2 = MockPluginBackend::new(id2, "G2", Err("second broken"));
        register_plugin_backend(k1, g1.clone());
        register_plugin_backend(k2, g2.clone());
        let _guard = GlobalUnregisterGuard(vec![id1, id2]);

        let agg = resolve_stream_with_fallback(id1, &track, &allow_req, &[id2, BackendId(60_099)])
            .await
            .expect_err("all resolvers must fail");
        assert!(agg.contains("first broken"), "missing primary error: {agg}");
        assert!(agg.contains("second broken"), "missing secondary error: {agg}");
        assert!(agg.contains("plugin:60099"), "missing unregistered error: {agg}");
        assert_eq!(g1.call_count(), 1);
        assert_eq!(g2.call_count(), 1);
    }
}
