#![cfg(target_os = "windows")]

use crate::am_agent::{
    self, format_artwork_template, format_audio_traits_badge, parse_track_from_am_json,
    AgentStatus, AgentTrackInput, AudioPrefs, CachedTrackMeta, PlaybackMismatchEvent,
};
use crate::am_api::{self, AuthVerifyResult, EditorialShelf, EditorialShelfKind};
use crate::am_import;
use crate::amp_compat::{self, AmpCompatReport, AmpProfileId, CommandResolutionSource};
use crate::audio_viz::{self, AudioOutputDevice, LiveVisualizerSnapshot};
use crate::backends::{
    self, hot_disable_shuffle, hot_enable_shuffle, merge_play_history_entries, BilibiliCdnPref,
    BilibiliQuality, HomePageData, HomeSection, HomeSectionLayout, KuGouQuality, LibraryTabKind,
    LocalNasSource, LocalSourceKind, NetEaseQrState, NetEaseQuality, PlayHistoryBundle, PlayHistoryEntry,
    PlayHistoryTab, PlayReportEvent, PlaybackBackend, PlatformCard, PlatformDetail,
    PlatformReleaseSection, QQQuality, RepeatMode, ShelfMoreTarget, SpotifyQuality, WebAmStatus,
};
use crate::bilibili_api;
use crate::binaural_dsp::{self, BinauralConfig, BinauralStatus};
use crate::custom_bg::{self, CustomBgConfig, CustomBgMediaKind, CustomBgMode};
use crate::d2d_renderer::{
    self, D2DRenderer, DirtyFramePlan, GlassBtnVariant, LyricsAuroraPipeline,
    LyricsLatinLetterSpacing, SfIcon, TextAlign, UiSurfaceStyle, BACKDROP_DIRTY_ALL,
    BACKDROP_DIRTY_BOTTOM, BACKDROP_DIRTY_TOP,
};
use crate::liquid_glass_gpu::{GlassUserTint, LiquidGlassStyle, LiquidGlassTuning};
use crate::downloads::{self, DownloadsOverview};
use crate::drm_fix::{self, DrmDiagReport};
use crate::i18n::{self, AppLanguage};
use crate::kugou_api;
use crate::listen_together::{
    self, ListenTogetherFriend, ListenTogetherInvite, ListenTogetherStatus, ListenTogetherUser,
    ParsedListenInvite, RemoteSyncAction,
};
use crate::local_media;
use crate::lyrics::{self, LyricsLiftDistance, NonEmphasisLyricsEffect, ParsedLyrics};
use crate::lyrics_view::{lyrics_click_seek_margin_sec, LyricsHitAction, LyricsViewState};
use crate::motion_art::{self, MotionArtManager, MotionTelemetry, MAX_VIEWPORT_SLOTS};
use windows::Win32::Graphics::Direct3D11::ID3D11Device;
use windows::Win32::Media::MediaFoundation::IMFDXGIDeviceManager;
use crate::native_player;
use crate::netease_api;
use crate::perf_policy::{
    self, EffectivePerfDirectives, PerfPolicyConfig, PerfPolicyEngine, PerfPolicyMode,
    PerfTelemetryMonitor, PerfTelemetrySnapshot, CPU_AMPLE_CEILING_MAX_PCT,
    CPU_AMPLE_CEILING_MIN_PCT, DROP_WINDOW_MAX_SEC, DROP_WINDOW_MIN_SEC,
    HW_LOAD_THRESHOLD_PRESETS, MEM_PRESSURE_THRESHOLD_MAX_PCT, MEM_PRESSURE_THRESHOLD_MIN_PCT,
};
use crate::playlist_export;
use crate::qq_api;
use crate::smtc::{self, SmtcSessionFilter, SmtcState};
use crate::spotify_api;
use crate::spotify_player;
use crate::theme::{
    Color, CustomThemePalette, RectF, ScopedDarkTheme, Theme, ThemeColorRole, THEME_PRESETS,
};
use crate::updater::{self, PendingUpdateManifest, PostUpdateSummary, ReleaseUpdateInfo};
use crate::visualizers::{VizHitAction, VizStyle, VisualizerState};
use crate::web_am_player;

/// Custom Win32 message posted when toggling Minimal Mode so `wnd_proc` resizes to/from the square window.
pub const WM_APP_SYNC_MINIMAL_WINDOW: u32 = 0x801B;
/// Custom Win32 message posted when minimizing main window to the Windows System Tray (`SW_HIDE`).
pub const WM_APP_TRAY_HIDE_WINDOW: u32 = 0x801C;
/// Custom Win32 message posted when confirmed exit bypasses the close prompt (`force_exit = true` + `DestroyWindow`).
pub const WM_APP_TRAY_FORCE_EXIT: u32 = 0x801D;
/// Custom Win32 message posted when playing track changes so `wnd_proc` refreshes the tray tooltip.
pub const WM_APP_TRAY_UPDATE_TOOLTIP: u32 = 0x801E;
/// Custom Win32 message posted by single-instance handoff so `wnd_proc` restores & focuses a tray-hidden window cleanly.
pub const WM_APP_TRAY_RESTORE_WINDOW: u32 = 0x801F;
/// Custom Win32 message posted when toggling borderless fullscreen mode on Lyrics or Visualizer.
pub const WM_APP_SYNC_FULLSCREEN_WINDOW: u32 = 0x8020;
/// Custom Win32 message posted when switching Light / Dark / System appearance so `wnd_proc` updates DWM theme.
pub const WM_APP_SYNC_WINDOW_THEME: u32 = 0x8021;
/// Custom Win32 message posted when toggling or editing independent system-wide global media hotkeys.
pub const WM_APP_SYNC_GLOBAL_HOTKEYS: u32 = 0x8022;
/// Custom Win32 message posted by the opt-in `WH_KEYBOARD_LL` fallback hook when a bound slot fires.
pub const WM_APP_GLOBAL_HOTKEY_FALLBACK: u32 = 0x8030;
/// Open or focus the native Settings window.
pub const WM_APP_SETTINGS_WINDOW: u32 = 0x8036;

static SMTC_POLL_RESET_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static WIC_DECODE_SEM: once_cell::sync::Lazy<tokio::sync::Semaphore> =
    once_cell::sync::Lazy::new(|| tokio::sync::Semaphore::new(8));
static PENDING_SYNC_SAVE_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static PENDING_SYNC_DIRTY: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
static VIRTUAL_PL_SAVE_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static VIRTUAL_PL_DIRTY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static FILE_DIALOG_OPEN: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

pub use runtime_ctx::{
    active_bili_cdn_pref, active_bili_cookie, active_bili_prefer_dolby, active_netease_cookie,
    active_qq_cookie, active_spotify_quality, get_active_playback_backend,
    get_active_playback_backend_id, get_active_playing_backend, get_active_playing_backend_id,
    set_active_playback_backend, set_active_playback_backend_id, set_active_playing_backend,
    set_active_playing_backend_id, sync_am_pending_runtime_paths,
};
use runtime_ctx::sync_backend_runtime_globals;
pub use page_local::{
    apply_local_folder_modal_entries, build_local_folder_modal_entries,
    detect_windows_standard_music_dirs, extract_media_card_year, format_local_file_size,
    group_local_tracks_by_album, group_local_tracks_by_artist, group_local_tracks_by_folder,
    natural_cmp_ci, sort_detail_tracks_in_place, sort_local_tracks_in_place, sort_media_cards,
};
pub use context_menu::{compute_cascading_submenu_rect, is_in_submenu_hover_corridor};
pub use sidebar::{concentric_top_bar_metrics, sidebar_footer_corner_radii};
pub(in crate::app_ui) use sidebar::SidebarBackdropMode;

/// 3-tier visual rendering optimization profile persisted in `AppSettings::visual_render_tier`.
pub use crate::d2d_renderer::VisualRenderTier;
/// Application Light / Dark / System appearance mode persisted in `AppSettings::theme_mode`.
pub use crate::theme::AppThemeMode;
/// Independent visual effect controls for tagged vs. auto-detected emphasized lyrics.
pub use crate::lyrics::LyricsEmphasisEffectConfig;
/// Unified DirectComposition window transition state machine & sample types.
pub use crate::window_transition::{
    MinimizeCommandDecision, WindowRectDip, WindowTransitionKind, WindowTransitionSample,
    WindowTransitionState,
};

fn backend_to_u8(b: PlaybackBackend) -> u8 {
    b.to_u8()
}

#[cfg(test)]
fn backend_from_u8(v: u8) -> PlaybackBackend {
    PlaybackBackend::from_u8(v)
}

pub fn native_tag_to_backend(tag: &str) -> PlaybackBackend {
    match tag {
        "qqmusic" => PlaybackBackend::QQMusic,
        "kugou" => PlaybackBackend::KuGou,
        "local" | "am-pending" => PlaybackBackend::Local,
        "bilibili" => PlaybackBackend::Bilibili,
        "custom-source" => PlaybackBackend::CustomSource,
        _ => PlaybackBackend::NetEase,
    }
}

pub fn track_playback_backend(tr: &AgentTrackInput, fallback: PlaybackBackend) -> PlaybackBackend {
    if tr.id.starts_with(am_import::AM_PENDING_ID_PREFIX)
        || tr.id.starts_with("local:")
        || tr.id.starts_with("webdav:")
        || tr.id.starts_with("subsonic:")
    {
        PlaybackBackend::Local
    } else if tr.id.starts_with(crate::custom_sources::CUSTOM_TRACK_ID_PREFIX) {
        PlaybackBackend::CustomSource
    } else if tr.id.starts_with("bili:") {
        PlaybackBackend::Bilibili
    } else if tr.id.starts_with("ne:") {
        PlaybackBackend::NetEase
    } else if tr.id.starts_with("qq:") {
        PlaybackBackend::QQMusic
    } else if tr.id.starts_with("kg:") {
        PlaybackBackend::KuGou
    } else if tr.id.starts_with("sp:") {
        PlaybackBackend::Spotify
    } else {
        fallback
    }
}

pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

pub fn parse_semver_tuple(raw: &str) -> Option<(u32, u32, u32)> {
    let cleaned = raw
        .trim()
        .trim_start_matches('v')
        .trim_start_matches('V')
        .split('-')
        .next()?
        .trim();
    let mut parts = cleaned.split('.');
    let major = parts.next()?.parse::<u32>().ok()?;
    let minor = parts.next().unwrap_or("0").parse::<u32>().ok()?;
    let patch = parts.next().unwrap_or("0").parse::<u32>().ok()?;
    Some((major, minor, patch))
}

pub fn is_remote_version_newer(current: &str, remote_tag: &str) -> bool {
    match (parse_semver_tuple(current), parse_semver_tuple(remote_tag)) {
        (Some(cur), Some(rem)) => rem > cur,
        _ => false,
    }
}

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Instant;

mod actions;
mod alpha_index;
mod comments_modal;
mod compact;
mod context_menu;
mod fetch;
mod helpers;
mod input;
mod lifecycle;
mod messages;
mod modals;
mod navigation;
mod page_bili_video;
mod page_custom_sources;
mod page_detail;
mod page_home;
mod page_local;
mod page_plugins;
mod page_settings;
mod language_fonts;
mod playback_and_sync;
mod render_loop;
mod runtime_ctx;
mod scrollbar;
mod settings_home;
mod settings_model;
pub mod settings_nav;
mod settings_widgets;
mod settings_window;
pub(crate) use settings_window::{SettingsSurface, SettingsWindowCmd, SETTINGS_TITLEBAR_H};
mod sidebar;
mod types;

pub use alpha_index::*;
pub use comments_modal::{CommentsModalAction, CommentsModalState};
pub use helpers::*;
pub use page_bili_video::{eval_bili_video_hud_target, BiliVideoStageState};
pub use page_detail::{
    draw_detail_loading_dots, eval_detail_loading_dots, eval_detail_track_row_reveal,
    DetailLoadTransition, DETAIL_LOADER_EXIT_DURATION_SEC, DETAIL_TRACKS_REVEAL_DURATION_SEC,
    DETAIL_TRACK_MAX_STAGGER_SLOTS, DETAIL_TRACK_ROW_FADE_SEC, DETAIL_TRACK_ROW_STAGGER_SEC,
};
pub use page_plugins::{
    PluginFocusedInput, PluginPendingAction, PluginSliderDrag, PluginsUiState,
};
pub use scrollbar::*;
pub use settings_model::*;
pub use types::*;

pub struct AppUi {
    pub settings: AppSettings,
    pub rt: ManagedRuntime,
    pub tx: Sender<AsyncMsg>,
    pub rx: Receiver<AsyncMsg>,
    pub wake_hwnd: usize,

    // Navigation, Page Transitions & Smooth Inertial Scroll
    pub route: PageRoute,
    pub nav_history: Vec<NavHistoryEntry>,
    detail_history_cache: Vec<(String, ContainerDetailData, Option<DetailExtraMeta>)>,
    pub route_trans: f32,
    pub route_trans_dir: f32,
    pub lyrics_open_spring: lyrics::Spring1D,
    pub scroll_y: f32,
    pub scroll_target_y: f32,
    pub scroll_vel_y: f32,
    pub max_scroll_y: f32,
    pub page_scrollbar: PageScrollbarState,
    pub alpha_index: AlphaIndexState,
    pub detail_load_fx: DetailLoadTransition,
    pub sidebar_scroll_y: f32,
    pub sidebar_scroll_target_y: f32,
    pub sidebar_scroll_vel_y: f32,
    pub sidebar_max_scroll_y: f32,
    last_wheel_inst: Option<Instant>,
    wheel_streak: f32,
    pub sidebar_nav_rect: RectF,
    pub sidebar_edit_mode: bool,
    pub sec_library_open: bool,
    pub sec_playlists_open: bool,
    pub sec_bili_seasons_open: bool,
    pub sidebar_open_spring: lyrics::Spring1D,
    pub sec_library_spring: lyrics::Spring1D,
    pub sec_playlists_spring: lyrics::Spring1D,
    pub sec_bili_seasons_spring: lyrics::Spring1D,
    pub sidebar_edit_spring: lyrics::Spring1D,
    pub sidebar_sel_y_spring: lyrics::Spring1D,
    pub sidebar_sel_alpha_spring: lyrics::Spring1D,
    sidebar_sel_initialized: bool,
    last_hovered_interactive: bool,
    last_comments_hover_hit: Option<usize>,

    // Minimal Mode (compact sidebar-width square window: sidebar + drill-down list + bottom Now Playing bar)
    pub minimal_mode: bool,
    pub minimal_nav_stack: Vec<MinimalNavPage>,
    pub minimal_sec_discover_open: bool,
    pub minimal_sec_library_open: bool,
    pub minimal_sec_playlists_open: bool,
    pub minimal_sec_bili_seasons_open: bool,
    pub minimal_sec_discover_spring: lyrics::Spring1D,
    pub minimal_sec_library_spring: lyrics::Spring1D,
    pub minimal_sec_playlists_spring: lyrics::Spring1D,
    pub minimal_sec_bili_seasons_spring: lyrics::Spring1D,
    pub minimal_scroll_y: f32,
    pub minimal_scroll_target_y: f32,
    pub minimal_scroll_vel_y: f32,
    pub minimal_max_scroll_y: f32,
    pub minimal_list_rect: RectF,
    pub minimal_pill_rect: RectF,

    // Search & Input
    pub search_focused: bool,
    pub search_query: String,
    pub search_cursor: usize,
    pub search_sel_anchor: Option<usize>,
    pub search_scroll_x: f32,
    pub search_char_xs: Vec<(usize, f32)>,
    pub search_char_xs_query: String,
    pub search_caret_screen_x: f32,
    pub search_last_click_at: Option<Instant>,
    pub search_filter: u8, // 0=All, 1=Songs, 2=Artists, 3=Albums, 4=Playlists
    pub last_search_typed: Option<Instant>,
    pub last_dispatched_query: String,
    pub search_loading: bool,
    pub search_error: Option<String>,
    pub search_req_seq: u64,
    pub search_completed_query: String,
    pub search_recent_queries: Vec<String>,
    pub search_cache: HashMap<String, CachedSearchEntry>,
    search_debounce_gen: u64,
    search_debounce_abort: Option<tokio::task::AbortHandle>,
    search_task_abort: Option<tokio::task::AbortHandle>,

    // Data Caches
    pub home_albums: Vec<MediaCardItem>,
    pub home_playlists: Vec<MediaCardItem>,
    pub home_songs: Vec<AgentTrackInput>,
    pub radio_cards: Vec<MediaCardItem>,
    pub home_shelves: Vec<EditorialShelf>,
    pub browse_shelves: Vec<EditorialShelf>,
    pub radio_shelves: Vec<EditorialShelf>,
    pub home_sections: Vec<HomeSection>,
    pub browse_sections: Vec<HomeSection>,
    pub expanded_shelf_ids: HashSet<String>,
    pub expanded_shelves_rev: u64,
    pub recent_history_bundle: PlayHistoryBundle,
    pub active_history_tab: PlayHistoryTab,
    pub recent_history_rev: u64,
    cached_merged_recent_key: Option<(u64, PlaybackBackend)>,
    cached_merged_recent_tracks: Vec<PlayHistoryEntry>,
    cached_recent_containers_key: Option<(u64, PlaybackBackend)>,
    cached_recent_containers: Vec<MediaCardItem>,
    pub play_history_store: PlayHistoryDiskStore,
    play_history_save_gen: std::sync::Arc<std::sync::atomic::AtomicU64>,
    play_history_dirty: std::sync::Arc<std::sync::atomic::AtomicBool>,
    pending_play_history_disk: std::sync::Arc<std::sync::Mutex<Option<PlayHistoryDiskStore>>>,
    active_play_session: Option<ActivePlaySession>,
    pub detail_initial_track_index: Option<usize>,
    pub detail_creator: Option<(String, String, String)>, // (name, kind, id)
    pub detail_extra_tags: Vec<String>,
    pub detail_is_subscribed: Option<bool>,
    pub search_artists: Vec<MediaCardItem>,
    pub search_albums: Vec<MediaCardItem>,
    pub search_playlists: Vec<MediaCardItem>,
    pub search_songs: Vec<AgentTrackInput>,
    pub search_page: u32,
    pub search_num_pages: u32,
    pub search_total_results: u32,
    pub search_has_more: bool,
    pub search_local_cards: Vec<MediaCardItem>,
    pub search_local_songs: Vec<AgentTrackInput>,
    pub lib_cards: HashMap<String, Vec<MediaCardItem>>,
    pub lib_songs: Vec<AgentTrackInput>,
    pub sidebar_playlists: Vec<MediaCardItem>,
    pub sidebar_epoch: u64,
    pub sidebar_playlists_refreshing: bool,
    pub last_manual_playlist_refresh: Option<Instant>,
    pub last_manual_detail_refresh: Option<Instant>,
    pub detail_refresh_anim: RefreshBtnAnim,
    pub detail_refresh_target_id: Option<String>,
    pub sidebar_refresh_anim: RefreshBtnAnim,
    pub last_detail_play_pill_layout: Option<(RectF, RectF, RectF)>,
    pub last_detail_hb_pill_layout: Option<(RectF, RectF, RectF)>,
    spotify_auth_epoch: u64,
    pub detail_data: Option<ContainerDetailData>,
    pub detail_loading: bool,
    pub artist_release_tab: usize, // 0 = 全部, 1..=N = specific ArtistReleaseSection
    pub detail_sort_mode: DetailSortMode,
    detail_sort_overrides: HashMap<String, DetailSortMode>,
    home_shelves_rev: u64,
    browse_shelves_rev: u64,
    radio_shelves_rev: u64,
    home_fallback_rev: u64,
    radio_cards_rev: u64,
    detail_data_rev: u64,
    lib_cards_rev: u64,
    lib_songs_rev: u64,
    search_results_rev: u64,
    downloads_rev: u64,
    detail_task_abort: Option<tokio::task::AbortHandle>,
    track_motion_task_abort: Option<(String, tokio::task::AbortHandle)>,
    home_in_flight: std::sync::Arc<std::sync::atomic::AtomicU32>,
    browse_in_flight: std::sync::Arc<std::sync::atomic::AtomicU32>,
    radio_in_flight: std::sync::Arc<std::sync::atomic::AtomicU32>,
    lib_in_flight: HashMap<&'static str, std::sync::Arc<std::sync::atomic::AtomicU32>>,
    pub detail_mem_cache: HashMap<String, (std::sync::Arc<ContainerDetailData>, Instant)>,
    detail_mem_meta_cache: HashMap<String, DetailExtraMeta>,
    pub lib_route_fetched_at: HashMap<String, Instant>,
    detail_mem_lru: HashMap<String, u64>,
    detail_mem_lru_seq: u64,
    lyrics_queue_version: u64,
    lyrics_queue_sync_epoch: u64,
    last_lyrics_queue_sig: (u8, u64, u64, usize, u64, bool, u64, usize),
    last_queue_backend: Option<PlaybackBackend>,
    pub downloads_info: DownloadsOverview,
    pub downloads_paused: bool,

    // Playback, Audio, Visualizer, Lyrics
    /// Pinned active audio playback engine (`None` follows browse `settings.playback_backend` when idle).
    /// Allows seamless cross-source playback (e.g. NetEase song inside AM search) and preserves active
    /// playback + queue across UI source switches until the user plays a track on the new source.
    pub playing_backend: Option<PlaybackBackend>,
    /// Unified mixed-source queue for hybrid/virtual AM playlists & merged search so clicking Play/Shuffle
    /// never drops other-source tracks and Next/Prev/auto-advance seamlessly cross playback engines!
    pub hybrid_queue: Vec<AgentTrackInput>,
    pub hybrid_original_queue: Vec<AgentTrackInput>,
    pub hybrid_queue_index: usize,
    pub hybrid_queue_active: bool,
    hybrid_queue_ver: u64,
    pub smtc: SmtcState,
    pub agent_status: AgentStatus,
    pub audio_prefs: AudioPrefs,
    pub devices: Vec<AudioOutputDevice>,
    pub binaural: BinauralStatus,
    pub am_exclusive_status: crate::am_exclusive::ExclusiveStatusSnapshot,
    last_am_exclusive_rev: u64,
    /// Must stay `false` by default per requirement: "空间音频风味等的开关和设置默认隐藏"
    pub show_advanced_spatial: bool,
    pub shuffle_on: bool,
    pub repeat_on: bool,
    pub repeat_mode: RepeatMode,
    pub show_lyrics_overlay: bool,
    pub show_queue_popover: bool,
    pub show_more_popover: bool,

    pub(in crate::app_ui) accent_rgb_expanded: bool,
    pub(in crate::app_ui) glass_tint_rgb_expanded: bool,
    pub(in crate::app_ui) active_theme_role: ThemeColorRole,
    pub(in crate::app_ui) active_custom_bg_stop: CustomBgGradientStop,
    pub(in crate::app_ui) dl_sung_rgb_expanded: bool,
    pub(in crate::app_ui) dl_unsung_rgb_expanded: bool,
    pub viz_state: VisualizerState,
    pub immersive_viz_hud_alpha: f32,
    pub latest_viz_snap: LiveVisualizerSnapshot,
    pub lyrics_view: LyricsViewState,
    pub desktop_lyrics: crate::desktop_lyrics::DesktopLyricsBridge,
    pub current_lyrics_key: String,
    pub current_lyrics: Option<ParsedLyrics>,
    current_lyrics_rev: u64,
    pub lyrics_loading: bool,
    pub auth_result: Option<AuthVerifyResult>,
    pub official_account: am_api::OfficialClientAccountInfo,
    pub netease_account: netease_api::NetEaseAccountInfo,
    pub netease_qr: Option<NetEaseQrState>,
    pub netease_qr_poll_in_flight: bool,
    pub netease_qr_last_poll: Instant,
    pub qq_account: qq_api::QQAccountInfo,
    pub qq_qr_session: Option<qq_api::QQQrSession>,
    pub qq_qr_poll_in_flight: bool,
    pub qq_qr_last_poll: Instant,
    pub qq_qr_art_key: Option<String>,
    qq_qr_art_seq: u64,
    qq_qr_create_seq: u64,
    pub kugou_account: kugou_api::KuGouAccountInfo,
    pub kugou_qr: Option<NetEaseQrState>,
    pub local_home_summary: String,
    pub local_scanning: bool,
    pub local_songs: Vec<AgentTrackInput>,
    pub local_track_file_sizes: HashMap<String, u64>,
    pub local_track_folder_paths: HashMap<String, String>,
    pub local_albums: Vec<MediaCardItem>,
    pub local_artists: Vec<MediaCardItem>,
    pub local_folders: Vec<MediaCardItem>,
    pub local_playlists: Vec<MediaCardItem>,
    pub local_filter_query: String,
    pub local_filter_focused: bool,
    pub local_filter_rect: RectF,
    pub local_music_subtab: LocalMusicSubTab,
    pub local_selected_artist_key: Option<String>,
    pub local_selected_album_key: Option<String>,
    pub local_selected_folder_key: Option<String>,
    pub local_master_scroll_y: f32,
    pub local_master_scroll_target_y: f32,
    pub local_master_scroll_vel_y: f32,
    pub local_master_max_scroll_y: f32,
    pub local_master_rect: RectF,
    pub local_more_menu_open: bool,
    pub local_more_btn_rect: RectF,
    pub local_more_menu_rect: RectF,
    pub local_sort_mode: LocalMusicSortMode,
    pub local_batch: LocalBatchState,
    pub local_anim: LocalUiAnimState,
    pub local_cover_match_running: bool,
    pub local_folder_modal: Option<LocalFolderPickerModalState>,
    pub comments_modal: CommentsModalState,
    pub bili_video_stage: BiliVideoStageState,
    pub bili_video_engine: crate::bili_video::BiliVideoEngine,
    pub local_lyrics_indexed_count: usize,
    pub local_lib_rev: u64,
    pub local_sources_panel_open: bool,
    local_viewport_cover_pending: std::collections::VecDeque<AgentTrackInput>,
    local_viewport_cover_enqueued: HashSet<String>,
    local_viewport_cover_last_flush: Instant,
    local_viewport_cover_inflight: bool,
    pub nas_editor: NasEditorState,
    pub bili_account: bilibili_api::BiliAccountInfo,
    pub bili_qr: Option<NetEaseQrState>,
    pub sleep_timer: SleepTimerMode,
    sleep_timer_gen: u64,
    sleep_timer_abort: Option<tokio::task::AbortHandle>,
    pub web_am_status: WebAmStatus,
    pub spotify_status: spotify_player::SpotifyWebStatus,
    pub spotify_account: Option<spotify_api::SpotifyAccountInfo>,
    pub spotify_token_box_focused: bool,
    pub token_box_focused: bool,
    pub token_box_rect: RectF,

    // Pending artwork downloads & catalog enrichment caches
    pending_art: HashSet<String>,
    failed_art: HashSet<String>,
    art_attempted_dims: HashMap<String, u32>,
    art_epoch: std::sync::Arc<std::sync::atomic::AtomicU64>,
    pending_art_uploads: std::collections::VecDeque<(
        String,
        String,
        bool,
        u64,
        crate::d2d_renderer::DecodedArtworkCpu,
    )>,
    pending_art_bytes: std::collections::VecDeque<(String, bool, Vec<u8>)>,
    enriched_adam_ids: HashSet<String>,
    smtc_catalog_cache: HashMap<String, CachedSmtcEnrichment>,

    // Debounced async disk writers (eliminates blocking FlushFileBuffers on UI thread & 17x startup write storm!)
    settings_save_gen: std::sync::Arc<std::sync::atomic::AtomicU64>,
    settings_dirty: std::sync::Arc<std::sync::atomic::AtomicBool>,
    pending_settings_disk: std::sync::Arc<std::sync::Mutex<Option<AppSettings>>>,
    playlist_cache_save_gen: std::sync::Arc<std::sync::atomic::AtomicU64>,
    playlist_cache_dirty: std::sync::Arc<std::sync::atomic::AtomicBool>,
    pending_playlist_cache_disk: std::sync::Arc<std::sync::Mutex<Option<PlaylistDiskCache>>>,

    // Cached active queue slice (O(1) Arc clone instead of per-frame Vec<AgentTrackInput> deep clone!)
    play_next_queue_ver: u64,
    cached_queue_sig: (u8, u64, u64, usize, u64, bool, u64, usize),
    cached_queue_tracks: std::sync::Arc<[AgentTrackInput]>,
    // Zero-clone tracklist & precomputed lowercase local-search caches (O(1) Arc clone per frame!)
    cached_lib_songs_hybrid: std::cell::RefCell<CachedLibSongsHybrid>,
    cached_detail_tracks_hybrid: std::cell::RefCell<CachedDetailTracksHybrid>,
    cached_detail_tracks_sorted: std::cell::RefCell<CachedDetailTracksSorted>,
    cached_local_search: std::cell::RefCell<LocalSearchCache>,
    // Safe >=180ms hover album/playlist detail prefetch (aborted immediately on route change!)
    hover_prefetch_candidate: Option<(String, String, String, Instant)>,
    hover_prefetch_in_flight: Option<(String, tokio::task::AbortHandle)>,
    hover_card_seen_this_frame: bool,
    last_home_scroll_at: Instant,

    // Transient feedback banner & click-to-play buffering state
    pub banner_text: Option<(String, bool, Instant)>,
    pub banner_duration_ms: u64,
    pub banner_toast_rect: RectF,
    pub banner_hovered: bool,
    pub banner_can_expand: bool,
    banner_hover_last_at: Option<Instant>,
    pub playback_loading: bool,
    pub playback_loading_started: Option<Instant>,
    pub playback_loading_track_id: Option<String>,
    pub playback_loading_container_id: Option<String>,
    pub loading_cmd_epoch: u64,
    pub last_agent_seq: u64,
    pub last_native_seq: u64,
    pub last_spotify_seq: u64,
    last_smtc_event_seq: u64,
    smtc_event_pull_in_flight: std::sync::Arc<std::sync::atomic::AtomicBool>,
    smtc_pub_thumb_key: String,
    pub spinner_phase: f32,
    pub is_window_maximized: bool,
    pub is_window_fullscreen: bool,
    pub is_window_focused: bool,
    pub is_window_minimized: bool,
    pub current_monitor_hz: u32,
    pub current_monitor_phys_size: (u32, u32),
    pub latched_lyrics_uncompressed: bool,
    latched_lyrics_clarity_track_key: String,

    // Pointer, Dragging & Hit-testing
    pub mouse_pos: (f32, f32),
    pub mouse_down: bool,
    pub active_drag: Option<ActiveDrag>,
    last_drag_ipc: Instant,
    last_repeat_trigger: Option<Instant>,
    pub hit_regions: Vec<HitRegion>,
    pub search_box_rect: RectF,
    pub measured_fps: f32,
    fps_frames: u32,
    fps_window_start: Instant,

    // Monotonic wall-clock playhead anchor, external SMTC phase/seek guards & lyrics duration guard
    playhead_anchor_sec: f64,
    playhead_anchor_inst: Instant,
    playhead_startup_floor_sec: f64,
    track_started_at: Option<Instant>,
    pending_open_lyrics_after_minimal_exit: bool,
    pub last_smtc_timeline_univ: i64,
    smtc_stale_prev_univ: Option<i64>,
    smtc_anchor_calibrated: bool,
    pub smtc_optimistic_seek: Option<(f64, Instant)>,
    pub seek_antibounce_lock: Option<(f64, Instant)>,
    pub optimistic_pause_until: Option<Instant>,
    pub post_resume_sync_until: Option<Instant>,
    control_dispatch_seq: std::sync::Arc<std::sync::atomic::AtomicU64>,
    smtc_seek_pre_univ: i64,
    native_seek_wait_seq: u64,
    pub lyrics_fetched_with_dur: f64,
    pub lyrics_manual_override_key: String,
    lyrics_req_seq: u64,
    eq_bars_smooth: [f32; 5],
    hover_alphas: HashMap<u64, f32>,
    hover_backdrop_bands: HashMap<u64, u8>,
    visited_hover_keys: HashSet<u64>,
    has_settling_hover: bool,
    drawing_sidebar: bool,
    pub narrow_sidebar_overlay_open: bool,
    pub last_win_w: f32,
    pub last_win_h: f32,
    last_sb_right_x: f32,
    motion_art: MotionArtManager,
    visible_home_motion_urls: Vec<String>,
    visible_home_motion_targets: Vec<(String, u32)>,
    prefetch_home_motion_targets: Vec<(String, u32)>,
    rendered_home_motion_urls: Vec<String>,
    rendered_home_motion_cards: Vec<(String, RectF)>,
    motion_fade_alphas: HashMap<String, f32>,
    visited_motion_fade_urls: HashSet<String>,
    detail_motion_fade: (String, f32),
    has_settling_motion_fade: bool,
    track_motion_urls: HashMap<String, Option<String>>,
    pending_motion_tracks: HashSet<String>,
    last_lyrics_motion_url: Option<String>,
    last_detail_motion_url: Option<String>,
    last_rendered_motion_seq: u64,
    last_card_motion_seqs: HashMap<String, u64>,
    drawn_home_motion_seqs: HashMap<String, u64>,
    last_progress_pixel_bucket: i32,
    last_progress_sec_bucket: i32,
    home_eq_cadence_accum_sec: f32,
    last_sidebar_eq_rect: Option<RectF>,
    last_visible_playing_row_rect: Option<RectF>,
    last_detail_hero_rect: Option<RectF>,
    last_detail_hero_radius: f32,
    last_detail_hero_id: String,
    last_detail_hero_kind: String,
    last_detail_hero_artwork: Option<String>,
    last_detail_hero_fallback_artwork: Option<String>,
    last_detail_hero_is_artist: bool,
    last_detail_dots_btn_rect: Option<(String, RectF)>,
    live_ctx_anchor_this_frame: Option<RectF>,
    last_home_scene_fp: u64,
    settled_home_baseline_valid: bool,
    last_dirty_plan: DirtyFramePlan,
    cadence_stats: CadenceStats,
    pub update_checking: bool,
    pub update_status_msg: Option<String>,
    pub update_latest_url: Option<String>,
    pub latest_release_info: Option<ReleaseUpdateInfo>,
    pub update_modal: Option<UpdateAvailableModalState>,
    pub whats_new_modal: Option<WhatsNewModalState>,
    update_download_tag: Option<String>,
    update_download_auto_launch: std::sync::Arc<std::sync::atomic::AtomicBool>,
    update_download_cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    update_download_abort: Option<tokio::task::AbortHandle>,
    startup_tasks_started: bool,
    art_fading_until: Option<Instant>,
    frame_dt: f32,
    pub playlist_cache: PlaylistDiskCache,
    pub playlist_diff_anim: Option<PlaylistDiffAnimState>,
    pub top_bar_guard_spring: lyrics::Spring1D,
    playlist_sync_in_flight: std::sync::Arc<std::sync::atomic::AtomicBool>,
    pub drm_diag: DrmDiagReport,
    pub drm_repair_running: bool,
    pub amp_compat: Option<AmpCompatReport>,
    pub amp_compat_checking: bool,
    pub playback_mismatch_toast_count: u32,
    pub playback_mismatch_unread_count: u32,
    pub recent_playback_mismatches: Vec<PlaybackMismatchEvent>,
    pub settings_scroll_to_compat_diag: bool,
    pub settings_scroll_to_local_nas: bool,
    pub settings_nav: settings_nav::SettingsNavState,
    /// True while the detached Settings window is using the shared settings renderer.
    pub(crate) settings_window_view: bool,
    settings_locating: bool,
    pub(crate) settings_hwnd: usize,
    pub(crate) pending_settings_section: Option<settings_nav::SettingsSectionId>,
    pub detail_req_seq: u64,
    pub detail_desc_scroll_y: f32,
    pub detail_desc_scroll_target_y: f32,
    pub detail_desc_scroll_vel_y: f32,
    pub detail_desc_max_scroll_y: f32,
    pub detail_desc_rect: RectF,
    pub albums_cover_flow: bool,
    pub cover_flow_index: f32,
    pub cover_flow_target: i32,
    pub playlists_cover_flow: bool,
    pub playlists_cover_flow_index: f32,
    pub playlists_cover_flow_target: i32,
    pub cover_launch_anim: Option<CoverLaunchAnimState>,
    pub cover_return_anim: Option<CoverReturnAnimState>,
    pub win_max_trans: f32,
    pub win_max_going_max: bool,
    pub window_transition: WindowTransitionState,
    last_mem_trim_at: Instant,
    pending_route_mem_trim: bool,
    pending_heavy_mem_trim: bool,
    prev_route: PageRoute,
    prev_window_minimized: bool,
    lightweight_mem_trim_count: u64,
    heavy_mem_trim_count: u64,
    // Seamless detail-page cover placeholder during async loading (eliminates black-frame disappearance!)
    pub pending_detail_id: String,
    pub pending_detail_title: String,
    pub pending_detail_artwork: Option<String>,
    pub pending_detail_motion_url: Option<String>,
    // Unified `•••` Liquid Glass Context Menu + Cross-Platform Playlist Transfer Modal + Play Next Queue
    pub context_menu: Option<ContextMenuState>,
    pub artist_picker_modal: Option<ArtistPickerModal>,
    pub transfer_modal: Option<PlaylistTransferState>,
    playlist_transfer_abort: Option<tokio::task::AbortHandle>,
    playlist_transfer_cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    playlist_transfer_gen: u64,
    pub am_auto_add_pending_count: usize,
    pub local_am_upload_running: bool,
    pub am_pending_sync: Vec<am_import::AmPendingSyncEntry>,
    pub am_virtual_playlists: Vec<am_import::VirtualPlaylist>,
    pub am_sync_running: bool,
    pub am_sync_status_text: Option<String>,
    pub am_sync_last_report: Option<(String, bool)>,
    am_sync_abort: Option<tokio::task::AbortHandle>,
    am_sync_cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    pub listen_together: ListenTogetherUiState,
    mini_marquee_title_key: String,
    mini_marquee_start: Instant,
    mini_marquee_text_w: f32,
    mini_marquee_box_w: f32,
    pub queue_popover_rect: RectF,
    pub queue_scroll_y: f32,
    pub queue_scroll_target_y: f32,
    pub queue_scroll_vel_y: f32,
    pub queue_max_scroll_y: f32,
    pub play_next_queue: std::collections::VecDeque<AgentTrackInput>,
    #[cfg(test)]
    test_base_queue: Option<Vec<AgentTrackInput>>,
    pub last_mouse_move_at: Instant,
    pub last_user_interaction_at: Instant,
    has_active_glass_motion: bool,
    pub last_glass_refraction_blend: f32,
    has_active_custom_bg_animation: bool,
    last_custom_bg_active: bool,
    toggle_slide_anims: HashMap<u64, f32>,
    seg_slide_anims: HashMap<u64, f32>,
    has_settling_toggle: bool,
    #[cfg(test)]
    seen_toggle_ids_this_frame: std::collections::HashSet<u64>,
    pub queue_popover_anchor: RectF,
    pub more_popover_anchor: RectF,
    pub more_popover_rect: RectF,
    pub more_popover_artist_submenu_open: bool,
    pub more_popover_artist_row_rect: RectF,
    pub more_popover_submenu_rect: RectF,
    pub more_popover_submenu_scroll_y: f32,
    pub more_popover_submenu_max_scroll_y: f32,
    pub lt_btn_anchor: RectF,
    pub context_menu_open_spring: lyrics::Spring1D,
    pub context_submenu_open_spring: lyrics::Spring1D,
    pub queue_popover_open_spring: lyrics::Spring1D,
    pub more_popover_open_spring: lyrics::Spring1D,
    pub more_popover_submenu_open_spring: lyrics::Spring1D,
    /// Linear wall-clock animation progress (`0.0..=1.0`, ~520ms open / ~280ms close)
    /// feeding `compute_liquid_glass_more_pose` without double-easing.
    pub more_popover_anim_t: f32,
    pub context_menu_anim_t: f32,
    pub lt_modal_open_spring: lyrics::Spring1D,
    pub transfer_modal_open_spring: lyrics::Spring1D,
    pub update_modal_open_spring: lyrics::Spring1D,
    pub whats_new_modal_open_spring: lyrics::Spring1D,
    pub artist_picker_modal_open_spring: lyrics::Spring1D,
    pub close_prompt_open_spring: lyrics::Spring1D,
    pub banner_toast_spring: lyrics::Spring1D,
    pub banner_expand_spring: lyrics::Spring1D,
    closing_context_menu: Option<ContextMenuState>,
    closing_transfer_modal: Option<PlaylistTransferState>,
    closing_update_modal: Option<UpdateAvailableModalState>,
    closing_whats_new_modal: Option<WhatsNewModalState>,
    closing_artist_picker_modal: Option<ArtistPickerModal>,
    closing_banner_toast: Option<(String, bool)>,
    pub album_bg_expand: Option<AlbumBgExpandState>,
    pub album_bg_expand_spring: lyrics::Spring1D,
    backdrop_fp: BackdropFingerprint,
    // Collapsible Apple Music Native Backend Setup Guide state
    pub am_native_guide_expanded: bool,
    // Collapsible Adaptive Performance Policy UI & Runtime State
    pub perf_policy_expanded: bool,
    perf_policy_engine: PerfPolicyEngine,
    perf_directives: EffectivePerfDirectives,
    perf_telemetry_monitor: Option<PerfTelemetryMonitor>,
    perf_telemetry_override: Option<PerfTelemetrySnapshot>,
    last_vram_poll_at: Instant,
    last_perf_frame_ms: f32,
    last_perf_telemetry: PerfTelemetrySnapshot,
    last_perf_target_hz: u32,
    last_perf_was_animating: bool,
    last_perf_sync_interval: u32,
    perf_high_hz_streak: u32,
    // System Tray Close Prompt Modal (`关闭 AM Light`)
    pub close_prompt_open: bool,
    pub close_prompt_remember: bool,
    last_tray_tooltip_title: String,
    // Floating Audio Output Device Popover (`跟随系统默认` + WASAPI render endpoints)
    pub show_output_device_popover: bool,
    pub output_device_popover_anchor: RectF,
    pub output_device_popover_rect: RectF,
    pub output_device_scroll_y: f32,
    pub output_device_scroll_target_y: f32,
    pub output_device_scroll_vel_y: f32,
    pub output_device_max_scroll_y: f32,
    pub output_device_popover_open_spring: lyrics::Spring1D,
    last_devices_refreshed_at: Option<Instant>,
    // Independent Win32 system-wide global media hotkeys (`WM_HOTKEY` / `WH_KEYBOARD_LL`) state
    pub recording_global_hotkey: Option<GlobalHotkeySlot>,
    pub global_hotkey_conflicts: [bool; 3],
    pub global_hotkey_fallback_active: [bool; 3],
    // NetEase Infinite Personal FM rolling deduplication & auto-refill state
    pub netease_personal_fm_active: bool,
    pub netease_personal_fm_seen_ids: std::collections::VecDeque<String>,
    pub netease_personal_fm_refilling: bool,
    netease_personal_fm_gen: u64,
    netease_personal_fm_last_err_at: Option<Instant>,
    pub custom_source_ui: page_custom_sources::CustomSourceUiState,
    pub(in crate::app_ui) network_proxy_editor: Option<(NetworkProxyTarget, String)>,
    pub plugins_ui: page_plugins::PluginsUiState,
    pub ui_layout: crate::plugins::ui_layout::UiLayoutManager,
    pub lyrics_canvas_host: crate::plugins::lyrics_canvas::LyricsCanvasHost,
    pub lyrics_webview_host: crate::plugins::lyrics_webview::LyricsWebViewHost,
    webview_last_plugin_id: String,
    webview_last_track_key: String,
    webview_last_lyrics_key: String,
    webview_last_cover_url: String,
    webview_last_theme_fp: u64,
    webview_last_clock_push: Option<Instant>,
    webview_last_audio_push: Option<Instant>,
    webview_fallback_notified: Option<String>,
}

#[cfg(test)]
mod tests;
