//! Zero-sized static [`MusicBackend`] adapter implementations for all 8 playback backends.

use super::traits::{
    BackendAuthInput, BackendAuthStatus, BackendFetchContext, BoxFuture, MusicBackend,
    PlatformSearchResult, TransportControlRequest,
};
use super::{HomePageData, PlayHistoryBundle, PlaybackBackend, PlatformCard, PlatformDetail};
use crate::am_agent::{self, AgentTrackInput};
use crate::bilibili_api;
use crate::local_media;
use crate::lyrics::LyricsSourcePref;
use crate::netease_api;
use crate::qq_api;
use crate::smtc::{self, SmtcSessionFilter, SmtcState};
use crate::spotify_api;

#[cfg(target_os = "windows")]
use crate::{native_player, spotify_player, web_am_player};

pub struct AppleMusicNativeBackend;
pub struct AppleMusicWebBackend;
pub struct NetEaseBackend;
pub struct QQMusicBackend;
pub struct LocalBackend;
pub struct BilibiliBackend;
pub struct SpotifyBackend;
pub struct CustomSourceBackend;
pub struct ExternalSmtcBackend;

static AM_NATIVE: AppleMusicNativeBackend = AppleMusicNativeBackend;
static AM_WEB: AppleMusicWebBackend = AppleMusicWebBackend;
static NETEASE: NetEaseBackend = NetEaseBackend;
static QQ: QQMusicBackend = QQMusicBackend;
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
        PlaybackBackend::Local => &LOCAL,
        PlaybackBackend::Bilibili => &BILIBILI,
        PlaybackBackend::Spotify => &SPOTIFY,
        PlaybackBackend::CustomSource => &CUSTOM_SOURCE,
        PlaybackBackend::ExternalSmtc => &EXTERNAL_SMTC,
    }
}

#[inline]
fn is_universal_local_kind(kind: &str) -> bool {
    kind.starts_with("local-") || kind.starts_with("webdav-") || kind.starts_with("subsonic-")
}

#[inline]
fn is_apple_music_or_generic_kind(kind: &str) -> bool {
    !kind.starts_with("ne-")
        && !kind.starts_with("qq-")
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

    fn home_error_label(&self) -> &'static str {
        "获取网易云精选失败"
    }

    fn sidebar_radio_label(&self) -> &'static str {
        "私人 FM"
    }

    fn sidebar_for_you_label(&self) -> &'static str {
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

    fn home_error_label(&self) -> &'static str {
        "获取 QQ 音乐主页失败"
    }

    fn sidebar_radio_label(&self) -> &'static str {
        "QQ 电台"
    }

    fn sidebar_for_you_label(&self) -> &'static str {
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
// 5. Local / NAS
// ============================================================================
impl MusicBackend for LocalBackend {
    fn id(&self) -> PlaybackBackend {
        PlaybackBackend::Local
    }

    fn sidebar_radio_label(&self) -> &'static str {
        "随机漫游"
    }

    fn sidebar_for_you_label(&self) -> &'static str {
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

    fn sidebar_radio_label(&self) -> &'static str {
        "声音电台"
    }

    fn sidebar_for_you_label(&self) -> &'static str {
        "助眠精选"
    }

    fn sidebar_recent_label(&self) -> &'static str {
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

    fn sidebar_radio_label(&self) -> &'static str {
        "随心听"
    }

    fn sidebar_for_you_label(&self) -> &'static str {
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
}
