use super::*;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PageRoute {
    Home,
    Browse,
    Radio,
    Visualizer,
    Search,
    LibRecent,
    LibArtists,
    LibAlbums,
    LibSongs,
    LibForYou,
    LibDownloads,
    LocalMusic,
    LibPlaylists,
    ContainerDetail {
        kind: String, // "albums", "playlists", "library-albums", "library-playlists"
        id: String,
        title_hint: String,
    },
    Settings,
}

#[derive(Clone, Debug, PartialEq)]
pub struct NavHistoryEntry {
    pub route: PageRoute,
    pub scroll_y: f32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MinimalNavPage {
    /// Root Minimal Mode sidebar: Discover (collapsed), Library (collapsed), Playlists (expanded).
    Root,
    /// Drilled-in sidebar-style list view for any route (`Home`, `Browse`, `Radio`, Library, or `ContainerDetail`).
    List(PageRoute),
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct MediaCardItem {
    pub id: String,
    pub kind: String, // "albums", "playlists", "songs", "library-albums", "library-playlists"
    pub title: String,
    pub subtitle: String,
    pub description: String,
    pub artwork_url: Option<String>,
    pub badge: Option<String>,
    pub track_input: Option<AgentTrackInput>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ArtistReleaseSection {
    pub key: String,
    pub title: String,
    pub items: Vec<MediaCardItem>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ContainerDetailData {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub subtitle: String,
    pub description: String,
    pub artwork_url: Option<String>,
    pub motion_video_url: Option<String>,
    pub tracks: Vec<AgentTrackInput>,
    pub related_albums: Vec<MediaCardItem>,
    #[serde(default)]
    pub release_sections: Vec<ArtistReleaseSection>,
}

#[derive(Clone, Debug)]
pub enum ContextMenuTarget {
    Track(AgentTrackInput),
    Container {
        kind: String,
        id: String,
        title: String,
        subtitle: String,
        artwork_url: Option<String>,
        tracks: std::sync::Arc<[AgentTrackInput]>,
    },
    PlaylistCard {
        backend: PlaybackBackend,
        card: MediaCardItem,
    },
    NowPlaying,
    LyricsTranslate,
    MinimalNowPlaying,
}

#[derive(Clone, Debug)]
pub struct ContextMenuState {
    pub anchor: RectF,
    pub target: ContextMenuTarget,
    pub show_playlist_submenu: bool,
    pub show_display_submenu: bool,
    pub show_artist_submenu: bool,
    pub show_sort_submenu: bool,
    /// `0` = none, `1` = sort, `2` = artist, `3` = display (tracks the last floating submenu for smooth close morphs).
    pub last_floating_submenu: u8,
    pub from_lyrics: bool,
    pub scroll_y: f32,
    pub max_scroll_y: f32,
    pub menu_rect: RectF,
    pub sort_row_rect: RectF,
    pub artist_row_rect: RectF,
    pub display_row_rect: RectF,
    pub submenu_anchor_row: RectF,
    pub submenu_rect: RectF,
    pub submenu_scroll_y: f32,
    pub submenu_max_scroll_y: f32,
}

impl ContextMenuState {
    pub fn new(anchor: RectF, target: ContextMenuTarget, from_lyrics: bool) -> Self {
        Self {
            anchor,
            target,
            show_playlist_submenu: false,
            show_display_submenu: false,
            show_artist_submenu: false,
            show_sort_submenu: false,
            last_floating_submenu: 0,
            from_lyrics,
            scroll_y: 0.0,
            max_scroll_y: 0.0,
            menu_rect: RectF::default(),
            sort_row_rect: RectF::default(),
            artist_row_rect: RectF::default(),
            display_row_rect: RectF::default(),
            submenu_anchor_row: RectF::default(),
            submenu_rect: RectF::default(),
            submenu_scroll_y: 0.0,
            submenu_max_scroll_y: 0.0,
        }
    }

    #[inline]
    pub fn has_floating_submenu(&self) -> bool {
        self.show_sort_submenu || self.show_artist_submenu || self.show_display_submenu
    }
}

#[derive(Clone, Debug)]
pub struct ArtistPickerModal {
    pub artists: Vec<String>,
    pub source_title: String,
    pub scroll_y: f32,
    pub max_scroll_y: f32,
}

pub const PLAYLIST_TRANSFER_CONCURRENCY: usize = 6;

#[derive(Clone, Debug)]
pub struct PlaylistTransferState {
    pub source_title: String,
    pub source_kind: String,
    pub source_tracks: Vec<AgentTrackInput>,
    pub target_backend: PlaybackBackend,
    pub fallback_download_to_am_library: bool,
    pub running: bool,
    pub done: bool,
    pub completed: usize,
    pub matched: usize,
    pub fallback_imported: usize,
    pub fallback_failed: usize,
    pub total: usize,
    pub current_track_name: String,
    pub result_msg: Option<String>,
    pub error_msg: Option<String>,
    pub created_playlist_id: Option<String>,
    pub matched_tracks: Vec<AgentTrackInput>,
}

#[derive(Clone, Debug)]
pub struct UpdateAvailableModalState {
    pub info: ReleaseUpdateInfo,
    pub notes_lines: Vec<String>,
    pub downloading: bool,
    pub download_progress: f32,
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
    pub staged_installer_path: Option<PathBuf>,
    pub error_msg: Option<String>,
    pub status_text: Option<String>,
}

#[derive(Clone, Debug)]
pub struct WhatsNewModalState {
    pub version: String,
    pub summary_lines: Vec<String>,
}

/// Formats raw GitHub release notes or embedded changelog text into concise display lines
/// suitable for Apple-style Update Available & Post-Update Summary modals.
pub fn format_release_notes_preview(notes: &str, max_lines: usize) -> Vec<String> {
    let mut out = Vec::new();
    for raw in notes.lines() {
        if out.len() >= max_lines {
            break;
        }
        let line = raw.trim();
        if line.is_empty()
            || line.starts_with("---")
            || line.starts_with("```")
            || line.starts_with("| ")
            || line.starts_with("|---")
        {
            continue;
        }
        let low = line.to_ascii_lowercase();
        if low.contains("sha256") || low.contains("sha-256") || low.contains("checksum") {
            continue;
        }
        let cleaned = line
            .trim_start_matches('#')
            .trim()
            .trim_start_matches("- ")
            .trim_start_matches("* ")
            .trim_start_matches("• ")
            .replace("**", "")
            .replace('`', "");
        let cleaned = cleaned.trim();
        if cleaned.is_empty() {
            continue;
        }
        let is_bullet = line.starts_with("- ") || line.starts_with("* ") || line.starts_with("• ");
        let formatted = if is_bullet {
            format!("• {cleaned}")
        } else {
            cleaned.to_string()
        };
        out.push(formatted);
    }
    if out.is_empty() {
        out.push("• 体验优化与问题修复".to_string());
    }
    out
}

/// Bounded concurrent cross-platform playlist track matcher (`Semaphore` + `JoinSet`).
/// Preserves exact source track ordering via original indices, reports live per-track progress,
/// and immediately aborts all in-flight worker tasks on cancellation or task abort (`JoinSet` drop).
pub async fn match_playlist_tracks_concurrent<F, Fut, P>(
    tracks: Vec<AgentTrackInput>,
    concurrency: usize,
    cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    matcher: F,
    mut on_progress: P,
) -> Option<Vec<AgentTrackInput>>
where
    F: Fn(AgentTrackInput) -> Fut + Send + Sync + 'static,
    Fut: std::future::Future<Output = Option<AgentTrackInput>> + Send + 'static,
    P: FnMut(usize, usize, usize, &str, &str),
{
    let total = tracks.len();
    if total == 0 {
        return Some(Vec::new());
    }
    let limit = concurrency.max(1);
    let sem = std::sync::Arc::new(tokio::sync::Semaphore::new(limit));
    let matcher = std::sync::Arc::new(matcher);
    let mut join_set: tokio::task::JoinSet<(usize, String, String, Option<AgentTrackInput>)> =
        tokio::task::JoinSet::new();
    let mut ordered: Vec<Option<AgentTrackInput>> = vec![None; total];
    let mut next_idx = 0usize;
    let mut completed = 0usize;
    let mut matched = 0usize;

    while next_idx < total || !join_set.is_empty() {
        if cancel.load(std::sync::atomic::Ordering::Acquire) {
            join_set.abort_all();
            return None;
        }
        while next_idx < total && join_set.len() < limit {
            if cancel.load(std::sync::atomic::Ordering::Acquire) {
                join_set.abort_all();
                return None;
            }
            let Ok(permit) = sem.clone().acquire_owned().await else {
                join_set.abort_all();
                return None;
            };
            let idx = next_idx;
            next_idx += 1;
            let src = tracks[idx].clone();
            let name = src.name.clone();
            let artist = src.artist_name.clone();
            let m = std::sync::Arc::clone(&matcher);
            let cancel_c = std::sync::Arc::clone(&cancel);
            join_set.spawn(async move {
                let _permit = permit;
                if cancel_c.load(std::sync::atomic::Ordering::Acquire) {
                    return (idx, name, artist, None);
                }
                let hit = m(src).await;
                (idx, name, artist, hit)
            });
        }
        if let Some(joined) = join_set.join_next().await {
            if cancel.load(std::sync::atomic::Ordering::Acquire) {
                join_set.abort_all();
                return None;
            }
            if let Ok((idx, name, artist, hit)) = joined {
                completed += 1;
                if let Some(track) = hit {
                    matched += 1;
                    ordered[idx] = Some(track);
                }
                on_progress(completed, matched, total, &name, &artist);
            }
        }
    }
    if cancel.load(std::sync::atomic::Ordering::Acquire) {
        return None;
    }
    Some(ordered.into_iter().flatten().collect())
}

/// Same bounded concurrent matcher as `match_playlist_tracks_concurrent`, but also preserves the
/// exact ordered list of unmatched source tracks so Apple Music batch import can optionally
/// check existing library songs, download, decrypt (NCM), transcode (FLAC -> ALAC), and stage them.
pub async fn match_playlist_tracks_with_unmatched<F, Fut, P>(
    tracks: Vec<AgentTrackInput>,
    concurrency: usize,
    cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    matcher: F,
    mut on_progress: P,
) -> Option<(Vec<AgentTrackInput>, Vec<AgentTrackInput>)>
where
    F: Fn(AgentTrackInput) -> Fut + Send + Sync + 'static,
    Fut: std::future::Future<Output = Option<AgentTrackInput>> + Send + 'static,
    P: FnMut(usize, usize, usize, &str, &str),
{
    let total = tracks.len();
    if total == 0 {
        return Some((Vec::new(), Vec::new()));
    }
    let limit = concurrency.max(1);
    let sem = std::sync::Arc::new(tokio::sync::Semaphore::new(limit));
    let matcher = std::sync::Arc::new(matcher);
    let mut join_set: tokio::task::JoinSet<(usize, String, String, Option<AgentTrackInput>)> =
        tokio::task::JoinSet::new();
    let mut ordered_hits: Vec<Option<AgentTrackInput>> = vec![None; total];
    let mut next_idx = 0usize;
    let mut completed = 0usize;
    let mut matched = 0usize;

    while next_idx < total || !join_set.is_empty() {
        if cancel.load(std::sync::atomic::Ordering::Acquire) {
            join_set.abort_all();
            return None;
        }
        while next_idx < total && join_set.len() < limit {
            if cancel.load(std::sync::atomic::Ordering::Acquire) {
                join_set.abort_all();
                return None;
            }
            let Ok(permit) = sem.clone().acquire_owned().await else {
                join_set.abort_all();
                return None;
            };
            let idx = next_idx;
            next_idx += 1;
            let src = tracks[idx].clone();
            let name = src.name.clone();
            let artist = src.artist_name.clone();
            let m = std::sync::Arc::clone(&matcher);
            let cancel_c = std::sync::Arc::clone(&cancel);
            join_set.spawn(async move {
                let _permit = permit;
                if cancel_c.load(std::sync::atomic::Ordering::Acquire) {
                    return (idx, name, artist, None);
                }
                let hit = m(src).await;
                (idx, name, artist, hit)
            });
        }
        if let Some(joined) = join_set.join_next().await {
            if cancel.load(std::sync::atomic::Ordering::Acquire) {
                join_set.abort_all();
                return None;
            }
            if let Ok((idx, name, artist, hit)) = joined {
                completed += 1;
                if let Some(track) = hit {
                    matched += 1;
                    ordered_hits[idx] = Some(track);
                }
                on_progress(completed, matched, total, &name, &artist);
            }
        }
    }
    if cancel.load(std::sync::atomic::Ordering::Acquire) {
        return None;
    }
    let mut matched_tracks = Vec::with_capacity(matched);
    let mut unmatched_tracks = Vec::with_capacity(total.saturating_sub(matched));
    for (src, hit) in tracks.into_iter().zip(ordered_hits.into_iter()) {
        match hit {
            Some(m) => matched_tracks.push(m),
            None => unmatched_tracks.push(src),
        }
    }
    Some((matched_tracks, unmatched_tracks))
}

/// Minimum interval (ms) between UI progress wakeups during 6-way playlist transfer so 5,000-track
/// playlists never flood the Win32 message queue while ALWAYS emitting the final completion update.
pub const PLAYLIST_TRANSFER_PROGRESS_THROTTLE_MS: u64 = 40;

/// Unified async seek anti-bounce window (ms) shared across all playback backends so stale poll
/// snapshots never snap lyrics or playhead back to the prior line after clicking a lyric line.
pub const UNIFIED_SEEK_ANTIBOUNCE_MS: u64 = 450;

/// Maximum number of top warning banner toasts shown per session for Apple Music playback
/// command/state mismatches; subsequent occurrences still log & update the bottom-left error badge.
pub const PLAYBACK_MISMATCH_MAX_TOASTS: u32 = 3;
pub const BANNER_DEFAULT_DURATION_MS: u64 = 4500;
pub const BANNER_MISMATCH_DURATION_MS: u64 = 7500;
/// Polite cooldown (seconds) between manual playlist / detail refreshes to avoid cloud API rate-limit risk control.
pub const MANUAL_REFRESH_COOLDOWN_SEC: f64 = 3.0;
/// Minimum crisp clockwise spin duration for manual refresh buttons so fast responses still animate cleanly.
pub const REFRESH_BTN_MIN_SPIN_SEC: f32 = 0.45;
/// Brief local spin duration when clicking again during the 3s anti-risk-control cooldown while idle.
pub const REFRESH_BTN_COOLDOWN_SPIN_SEC: f32 = 0.35;
/// Duration the completion checkmark remains visible before reverting to `SfIcon::Refresh`.
pub const REFRESH_BTN_CHECK_HOLD_SEC: f32 = 1.1;
/// Safety ceiling so an abandoned refresh never spins indefinitely.
pub const REFRESH_BTN_MAX_SPIN_SEC: f32 = 20.0;
/// Clockwise angular velocity (`360 deg/s`) while spinning.
pub const REFRESH_BTN_SPIN_SPEED_RAD: f32 = std::f32::consts::TAU;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum RefreshBtnPhase {
    #[default]
    Idle,
    Spinning,
    Checkmark,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct RefreshBtnAnim {
    pub phase: RefreshBtnPhase,
    pub angle_rad: f32,
    pub spin_elapsed: f32,
    pub min_spin_sec: f32,
    pub completed: bool,
    pub check_elapsed: f32,
}

impl RefreshBtnAnim {
    #[inline]
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    #[inline]
    pub fn is_active(&self) -> bool {
        self.phase != RefreshBtnPhase::Idle
    }

    #[inline]
    pub fn is_network_spinning(&self) -> bool {
        self.phase == RefreshBtnPhase::Spinning && !self.completed
    }

    pub fn start_spinning(&mut self) {
        let keep_angle = if self.phase == RefreshBtnPhase::Spinning {
            self.angle_rad
        } else {
            0.0
        };
        self.phase = RefreshBtnPhase::Spinning;
        self.angle_rad = keep_angle;
        self.spin_elapsed = 0.0;
        self.min_spin_sec = REFRESH_BTN_MIN_SPIN_SEC;
        self.completed = false;
        self.check_elapsed = 0.0;
    }

    /// Brief local visual spin -> checkmark feedback when clicking during cooldown while idle
    /// (zero network hit, zero popup toast).
    pub fn start_local_feedback(&mut self, reduce_motion: bool) {
        if reduce_motion {
            self.phase = RefreshBtnPhase::Checkmark;
            self.angle_rad = 0.0;
            self.spin_elapsed = 0.0;
            self.min_spin_sec = 0.0;
            self.completed = true;
            self.check_elapsed = 0.0;
        } else {
            self.phase = RefreshBtnPhase::Spinning;
            self.angle_rad = 0.0;
            self.spin_elapsed = 0.0;
            self.min_spin_sec = REFRESH_BTN_COOLDOWN_SPIN_SEC;
            self.completed = true;
            self.check_elapsed = 0.0;
        }
    }

    pub fn mark_completed(&mut self, reduce_motion: bool) {
        if self.phase != RefreshBtnPhase::Spinning {
            return;
        }
        self.completed = true;
        if reduce_motion || self.spin_elapsed >= self.min_spin_sec {
            self.phase = RefreshBtnPhase::Checkmark;
            self.angle_rad = 0.0;
            self.check_elapsed = 0.0;
        }
    }

    pub fn step(&mut self, anim_dt: f32, timer_dt: f32, reduce_motion: bool) {
        match self.phase {
            RefreshBtnPhase::Idle => {}
            RefreshBtnPhase::Spinning => {
                self.spin_elapsed += timer_dt;
                if reduce_motion {
                    self.angle_rad = 0.0;
                } else {
                    self.angle_rad = (self.angle_rad + anim_dt * REFRESH_BTN_SPIN_SPEED_RAD)
                        % std::f32::consts::TAU;
                }
                if self.completed && (reduce_motion || self.spin_elapsed >= self.min_spin_sec) {
                    self.phase = RefreshBtnPhase::Checkmark;
                    self.angle_rad = 0.0;
                    self.check_elapsed = 0.0;
                } else if !self.completed && self.spin_elapsed >= REFRESH_BTN_MAX_SPIN_SEC {
                    self.reset();
                }
            }
            RefreshBtnPhase::Checkmark => {
                self.check_elapsed += timer_dt;
                if self.check_elapsed >= REFRESH_BTN_CHECK_HOLD_SEC {
                    self.reset();
                }
            }
        }
    }

    #[inline]
    pub fn fingerprint_hash(&self) -> u64 {
        match self.phase {
            RefreshBtnPhase::Idle => 0,
            RefreshBtnPhase::Spinning => {
                let ang_q = (self.angle_rad * 256.0).round() as u64;
                let el_q = (self.spin_elapsed * 60.0).round() as u64;
                1 | ((ang_q & 0x00FF_FFFF) << 8) | (el_q << 32)
            }
            RefreshBtnPhase::Checkmark => {
                let el_q = (self.check_elapsed * 60.0).round() as u64;
                2 | (el_q << 8)
            }
        }
    }
}

/// Computes horizontally and vertically centered `(icon_rect, text_draw_rect, text_ink_rect)` for
/// an `[icon + gap + label]` pill button so the combined ink bounding box `[icon_rect, text_ink_rect]`
/// centers accurately inside `pill` across all locales while `text_draw_rect` retains slight trailing
/// slack to avoid spurious DirectWrite ellipsis clipping.
#[inline]
pub fn compute_centered_icon_label_layout(
    pill: RectF,
    icon_w: f32,
    icon_h: f32,
    gap: f32,
    measured_text_w: f32,
    min_pad_x: f32,
) -> (RectF, RectF, RectF) {
    let avail_text_w = (pill.w - min_pad_x * 2.0 - icon_w - gap).max(12.0);
    let fitted_text_w = measured_text_w.max(0.0).min(avail_text_w);
    let total_w = icon_w + gap + fitted_text_w;
    let start_x = pill.x + (pill.w - total_w) * 0.5;
    let icon_rect = RectF::new(start_x, pill.center_y() - icon_h * 0.5, icon_w, icon_h);
    let text_x = start_x + icon_w + gap;
    let max_draw_w = (pill.right() - text_x - 2.0).max(fitted_text_w);
    let text_draw_rect = RectF::new(
        text_x,
        pill.y,
        (fitted_text_w + 4.0).min(max_draw_w),
        pill.h,
    );
    let text_ink_rect = RectF::new(text_x, pill.y, fitted_text_w, pill.h);
    (icon_rect, text_draw_rect, text_ink_rect)
}

#[derive(Clone, Copy, Debug)]
pub struct PlaylistProgressThrottle {
    pub(in crate::app_ui) interval: std::time::Duration,
    pub(in crate::app_ui) last_emit: Option<Instant>,
}

impl PlaylistProgressThrottle {
    pub fn new(interval_ms: u64) -> Self {
        Self {
            interval: std::time::Duration::from_millis(interval_ms),
            last_emit: None,
        }
    }

    pub fn should_emit_at(&mut self, now: Instant, completed: usize, total: usize) -> bool {
        if total == 0 || completed >= total {
            self.last_emit = Some(now);
            return true;
        }
        match self.last_emit {
            None => {
                self.last_emit = Some(now);
                true
            }
            Some(prev) if now.saturating_duration_since(prev) >= self.interval => {
                self.last_emit = Some(now);
                true
            }
            Some(_) => false,
        }
    }

    pub fn should_emit(&mut self, completed: usize, total: usize) -> bool {
        self.should_emit_at(Instant::now(), completed, total)
    }
}

pub enum AsyncMsg {
    HomeLoaded {
        albums: Vec<MediaCardItem>,
        playlists: Vec<MediaCardItem>,
        songs: Vec<AgentTrackInput>,
    },
    RadioLoaded(Vec<MediaCardItem>),
    // --- Phase 3 Theme & Lyrics Presets ---
    ThemePackImported(Result<(crate::plugins::theme_and_presets::AmThemePackV2, PathBuf), String>),
    ThemePackExported(Result<PathBuf, String>),
    LyricsPresetImported(Result<(crate::plugins::theme_and_presets::AmLyricsPreset, PathBuf), String>),
    LyricsPresetExported(Result<PathBuf, String>),
    SearchDebounceDue {
        gen: u64,
    },
    SearchCompleted {
        seq: u64,
        backend: PlaybackBackend,
        cache_key: String,
        query: String,
        res: Result<SearchCatalogPayload, String>,
    },
    LibraryCardsLoaded {
        backend: PlaybackBackend,
        epoch: u64,
        route_key: String,
        cards: Vec<MediaCardItem>,
    },
    LibrarySongsLoaded {
        backend: PlaybackBackend,
        songs: Vec<AgentTrackInput>,
    },
    SidebarPlaylistsLoaded {
        backend: PlaybackBackend,
        epoch: u64,
        playlists: Vec<MediaCardItem>,
    },
    SidebarPlaylistsRefreshDone {
        backend: PlaybackBackend,
        epoch: u64,
        res: Result<Vec<MediaCardItem>, String>,
    },
    ContainerLoaded {
        seq: u64,
        backend: PlaybackBackend,
        req_kind: String,
        expected_id: String,
        res: Result<ContainerDetailData, String>,
        extra_meta: Option<DetailExtraMeta>,
    },
    PlaylistBackgroundUpdated {
        backend: PlaybackBackend,
        data: ContainerDetailData,
    },
    PeriodicPlaylistSyncDue,
    DownloadsLoaded(Result<DownloadsOverview, String>),
    CustomSourceImported(Result<crate::custom_sources::CustomSourceRecord, String>),
    CustomSourceRefreshed {
        id: String,
        res: Result<crate::custom_sources::CustomSourceRecord, String>,
    },
    CustomSourceDownloadDirPicked(PathBuf),
    PluginsReloaded {
        plugins: Vec<crate::plugins::PluginSummary>,
        configs: HashMap<String, serde_json::Map<String, serde_json::Value>>,
        secret_present: HashMap<(String, String), bool>,
        announce: bool,
    },
    PluginImported(Result<crate::plugins::PluginSummary, String>),
    PluginFolderFieldPicked {
        id: String,
        key: String,
        path: PathBuf,
    },
    PluginActionResult {
        plugin_id: String,
        message: String,
        is_error: bool,
    },
    PluginRuntimeSynced,
    WebViewCoverBytes {
        url: String,
        bytes: Vec<u8>,
    },
    PlaybackUpdated(SmtcState),
    AgentStatusUpdated(AgentStatus),
    AudioPrefsLoaded(AudioPrefs),
    DevicesLoaded(Vec<AudioOutputDevice>),
    BinauralUpdated(BinauralStatus),
    AuthVerified(AuthVerifyResult),
    ArtworkBytes {
        url: String,
        hero: bool,
        bytes: Vec<u8>,
    },
    ArtworkDecoded {
        req_key: String,
        url: String,
        hero: bool,
        priority: bool,
        req_epoch: u64,
        decoded: crate::d2d_renderer::DecodedArtworkCpu,
    },
    DetailPrefetched {
        backend: PlaybackBackend,
        req_kind: String,
        expected_id: String,
        res: Result<(ContainerDetailData, Option<DetailExtraMeta>), String>,
    },
    ArtworkFailed {
        req_key: String,
    },
    ArtworkCancelled {
        req_key: String,
    },
    OfficialAccountDetected {
        official: am_api::OfficialClientAccountInfo,
        legacy_token: Option<String>,
        legacy_storefront: Option<String>,
        show_banner: bool,
    },
    SmtcCatalogEnriched {
        meta_key: String,
        adam_id: String,
        artwork_url: Option<String>,
        audio_quality: Option<String>,
        stream_specs: Option<audio_viz::StreamAudioSpecs>,
        validated_with_dur: bool,
    },
    SmtcThumbnailBytesReady {
        track_key: String,
        bytes: Vec<u8>,
    },
    LyricsFetched {
        key: String,
        seq: u64,
        lyrics: Option<ParsedLyrics>,
    },
    BannerNotice(String),
    BannerError(String),
    DrmDiagUpdated {
        report: DrmDiagReport,
        banner: Option<(String, bool)>,
    },
    AmpCompatUpdated {
        report: AmpCompatReport,
        banner: Option<(String, bool)>,
    },
    HomeShelvesLoaded(Vec<EditorialShelf>),
    BrowseShelvesLoaded(Vec<EditorialShelf>),
    RadioShelvesLoaded(Vec<EditorialShelf>),
    TrackMotionVideoResolved {
        track_key: String,
        video_url: Option<String>,
    },
    UpdateCheckResult {
        latest_tag: Option<String>,
        release_url: Option<String>,
        release_info: Option<ReleaseUpdateInfo>,
        message: String,
        is_newer: bool,
        manual: bool,
    },
    UpdateDownloadProgress {
        tag: String,
        downloaded: u64,
        total: Option<u64>,
    },
    UpdateDownloadFinished {
        tag: String,
        info: ReleaseUpdateInfo,
        auto_launch: bool,
        result: Result<PendingUpdateManifest, String>,
    },
    BackendHomeLoaded {
        backend: PlaybackBackend,
        home_shelves: Vec<EditorialShelf>,
        browse_shelves: Vec<EditorialShelf>,
        albums: Vec<MediaCardItem>,
        playlists: Vec<MediaCardItem>,
        songs: Vec<AgentTrackInput>,
    },
    BackendRadioLoaded {
        backend: PlaybackBackend,
        shelves: Vec<EditorialShelf>,
        cards: Vec<MediaCardItem>,
    },
    NetEaseAccountVerified {
        cookie: String,
        info: netease_api::NetEaseAccountInfo,
    },
    NetEaseQrStarted(NetEaseQrState),
    NetEaseQrPolled {
        unikey: String,
        code: i64,
        message: String,
        cookie: Option<String>,
    },
    QQAccountVerified {
        cookie: String,
        info: qq_api::QQAccountInfo,
    },
    QQQrSessionCreated(u64, Result<qq_api::QQQrSession, String>),
    QQQrPolled(String, Result<qq_api::QQQrPollResult, String>),
    LocalHomeLoaded(local_media::LocalHomeBundle),
    LocalCoversMatched(HashMap<String, String>),
    LocalViewportCoversFinished,
    LocalTrackCoverRematched {
        track_id: String,
        artwork_url: Option<String>,
        title: String,
    },
    LocalCoversBatchRematchFinished {
        matched_count: usize,
    },
    PlaybackControlRejected {
        error: String,
        refresh: Option<SmtcState>,
    },
    PlayingLocalTrackCoverMatched {
        track_id: String,
        artwork_url: String,
    },
    LocalLibraryWatchTriggered(local_media::WatchEvent),
    LyricsLibraryIndexed {
        count: usize,
        refetch_playing: bool,
    },
    LyricsLibraryDirPicked(PathBuf),
    LocalSourceTested {
        ok: bool,
        message: String,
    },
    LocalFolderPicked(PathBuf),
    LocalAudioFilesPicked(Vec<PathBuf>),
    LocalAudioTracksResolved {
        tracks: Vec<AgentTrackInput>,
        from_drop: bool,
    },
    LocalLyricsFilePicked(PathBuf),
    LocalLyricsFileParsed(Result<ParsedLyrics, String>),
    LyricsCustomFontImported(Result<(PathBuf, String), String>),
    LyricsLatinCustomFontImported(Result<(PathBuf, String), String>),
    LyricsLanguageCustomFontImported {
        language_tag: String,
        result: Result<(PathBuf, String), String>,
    },
    CustomBgFilePicked(PathBuf),
    AmUploadAudioFilesPicked {
        target_playlist_id: Option<String>,
        paths: Vec<PathBuf>,
    },
    UnseenDiagLogDetected {
        mtime: u64,
        is_hang: bool,
    },
    ClearPlaybackLoading,
    BiliAccountVerified {
        cookie: String,
        info: bilibili_api::BiliAccountInfo,
    },
    BiliQrStarted(NetEaseQrState),
    BiliQrPolled {
        unikey: String,
        code: i64,
        message: String,
        cookie: Option<String>,
    },
    KuGouAccountVerified {
        cookie: String,
        info: kugou_api::KuGouAccountInfo,
    },
    KuGouQrStarted(NetEaseQrState),
    KuGouQrPolled {
        unikey: String,
        res: kugou_api::KuGouQrPollResult,
    },
    BiliDirectDetailOpened {
        seq: u64,
        backend: PlaybackBackend,
        detail: ContainerDetailData,
        extra_meta: Option<DetailExtraMeta>,
    },
    SleepTimerCheckDue {
        gen: u64,
    },
    WebAmStatusUpdated(WebAmStatus),
    SpotifyStatusUpdated(spotify_player::SpotifyWebStatus),
    SpotifyAccountVerified {
        token: String,
        auth_epoch: u64,
        info: spotify_api::SpotifyAccountInfo,
    },
    SpotifyDirectDetailOpened {
        seq: u64,
        backend: PlaybackBackend,
        detail: ContainerDetailData,
    },
    ResolvedArtistNav {
        backend: PlaybackBackend,
        kind: String,
        id: String,
        name: String,
    },
    ResolvedAlbumNav {
        backend: PlaybackBackend,
        kind: String,
        id: String,
        name: String,
    },
    PlaylistTransferProgress {
        gen: u64,
        completed: usize,
        matched: usize,
        fallback_imported: usize,
        fallback_failed: usize,
        total: usize,
        current_name: String,
    },
    PlaylistTransferDone {
        gen: u64,
        ok: bool,
        message: String,
        target_backend: PlaybackBackend,
        created_playlist_id: Option<String>,
        matched_tracks: Vec<AgentTrackInput>,
        fallback_imported: usize,
        fallback_failed: usize,
    },
    ListenTogetherCreated(Result<ListenTogetherStatus, String>),
    ListenTogetherJoined(Result<(ListenTogetherStatus, Vec<AgentTrackInput>), String>),
    ListenTogetherStatusPolled(Result<ListenTogetherStatus, String>),
    ListenTogetherPlaylistLoaded(Result<Vec<AgentTrackInput>, String>),
    ListenTogetherInvitesLoaded(Result<Vec<ListenTogetherInvite>, String>),
    ListenTogetherMutualFriendsLoaded(Result<Vec<ListenTogetherFriend>, String>),
    ListenTogetherFriendInvited {
        friend_uid: u64,
        friend_name: String,
        res: Result<Option<ListenTogetherStatus>, String>,
    },
    ListenTogetherShortLinkResolved(Result<ParsedListenInvite, String>),
    ListenTogetherEnded(Result<bool, String>),
    AmAutoAddPendingCountUpdated(usize),
    AmPendingSyncUpserted(am_import::AmPendingSyncEntry),
    AmVirtualPlaylistCreated(am_import::VirtualPlaylist),
    AmPlaylistTracksMutated {
        playlist_id: String,
        notice: String,
    },
    AmSidebarPlaylistsCacheRefreshed(Vec<MediaCardItem>),
    AmSyncEntryStatusUpdated {
        entry_id: String,
        status: am_import::AmSyncVerifyStatus,
        synced_lib_id: Option<String>,
        linked_playlist_ids: Vec<String>,
        auto_add_filename: Option<String>,
        last_error: Option<String>,
    },
    AmSyncVerifyProgress {
        status_text: String,
    },
    AmSyncVerifyFinished {
        verified_count: usize,
        local_only_count: usize,
        failed_count: usize,
        playlist_linked_count: usize,
        playlist_id: Option<String>,
        affected_playlist_ids: Vec<String>,
        summary: String,
        is_err: bool,
    },
    LocalAmUploadDone {
        ok_count: usize,
        fail_count: usize,
        alac_count: usize,
        skipped_existing_count: usize,
        first_title: String,
        err_summary: Option<String>,
    },
    NetEasePersonalFmBatchLoaded {
        gen: u64,
        is_initial: bool,
        result: Result<Vec<AgentTrackInput>, String>,
    },
    LocalPlayHistoryLoaded(PlayHistoryDiskStore),
    PlayHistoryLoaded {
        backend: PlaybackBackend,
        bundle: PlayHistoryBundle,
    },
    BackendHomeSectionsLoaded {
        backend: PlaybackBackend,
        data: HomePageData,
    },
    CommentsLoaded {
        epoch: u64,
        track_key: String,
        result: crate::comments::CommentsPageResult,
    },
    BiliVideoMetaLoaded {
        epoch: u64,
        track_id: String,
        res: Result<crate::bilibili_api::BiliVideoAndDanmakuMeta, String>,
    },
    BiliDanmakuLoaded {
        epoch: u64,
        cid: u64,
        res: Result<Vec<crate::bili_danmaku::DanmakuItem>, String>,
    },
}

#[derive(Clone, Debug, Default)]
pub struct DetailExtraMeta {
    pub creator: Option<(String, String, String)>, // (name, kind, id)
    pub extra_tags: Vec<String>,
    pub initial_track_index: Option<usize>,
    pub is_subscribed: Option<bool>,
}

impl DetailExtraMeta {
    pub(in crate::app_ui) fn from_platform_detail(det: &PlatformDetail) -> Self {
        let creator = det
            .creator_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .and_then(|name| {
                let kind = det.creator_kind.as_deref().unwrap_or("").trim();
                let id = det.creator_id.as_deref().unwrap_or("").trim();
                if !kind.is_empty() && !id.is_empty() {
                    Some((name.to_string(), kind.to_string(), id.to_string()))
                } else {
                    None
                }
            });
        Self {
            creator,
            extra_tags: det.extra_tags.clone(),
            initial_track_index: det.initial_track_index,
            is_subscribed: det.is_subscribed,
        }
    }
}

#[derive(Clone, Debug)]
pub struct CachedSmtcEnrichment {
    pub adam_id: String,
    pub artwork_url: Option<String>,
    pub audio_quality: Option<String>,
    pub stream_specs: Option<audio_viz::StreamAudioSpecs>,
    pub validated_with_dur: bool,
}

#[derive(Clone, Copy, Debug)]
pub enum ActiveDrag {
    LyricsSeek(RectF),
    LyricsVolume(RectF),
    MiniPlayerSeek(RectF),
    PopoverVolume(RectF),
    BinauralWidth(RectF),
    BinauralRoom(RectF),
    WindowCornerRadius(RectF),
    LiquidGlassRefraction(RectF),
    LiquidGlassDispersion(RectF),
    FrostedGlassOpacity(RectF),
    FrostedGlassResolution(RectF),
    CustomBgRed(RectF),
    CustomBgGreen(RectF),
    CustomBgBlue(RectF),
    CustomBgDim(RectF),
    CustomBgBlur(RectF),
    CustomBgGradientAngle(RectF),
    VizCustomFps(RectF),
    LyricsCustomFps(RectF),
    LyricsFontScale(RectF),
    PerfMemPressureThreshold(RectF),
    PerfCpuAmpleCeiling(RectF),
    PluginSlider,
    ThemeColorChannel(ThemeColorTarget, RgbChannel, RectF),
    LiquidGlassTintAlpha(RectF),
    DesktopLyricsOpacity(RectF),
    DesktopLyricsGlowIntensity(RectF),
    PageScrollbar {
        track: RectF,
        thumb_h: f32,
        grab_offset_y: f32,
    },
    AlphaIndexScrub(RectF),
    SearchTextSelect,
}

/// Which user-customizable color slot a Settings control edits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThemeColorTarget {
    /// Primary accent (`强调色`).
    Accent,
    /// Primary canvas background (`背景`).
    Canvas,
    /// Sidebar & card surface (`表面`).
    Surface,
    /// Primary & derived text ink (`文字`).
    Text,
    /// `液态玻璃底色` (`AppSettings::liquid_glass_tint_rgb`).
    GlassTint,
    /// `已唱歌词颜色` (`AppSettings::desktop_lyrics_sung_color`).
    DesktopLyricsSung,
    /// `未唱歌词颜色` (`AppSettings::desktop_lyrics_unsung_color`).
    DesktopLyricsUnsung,
}

impl ThemeColorTarget {
    #[inline]
    pub const fn from_role(role: ThemeColorRole) -> Self {
        match role {
            ThemeColorRole::Accent => Self::Accent,
            ThemeColorRole::Canvas => Self::Canvas,
            ThemeColorRole::Surface => Self::Surface,
            ThemeColorRole::Text => Self::Text,
        }
    }

    #[inline]
    pub const fn as_role(self) -> Option<ThemeColorRole> {
        match self {
            Self::Accent => Some(ThemeColorRole::Accent),
            Self::Canvas => Some(ThemeColorRole::Canvas),
            Self::Surface => Some(ThemeColorRole::Surface),
            Self::Text => Some(ThemeColorRole::Text),
            Self::GlassTint | Self::DesktopLyricsSung | Self::DesktopLyricsUnsung => None,
        }
    }
}

/// Active gradient stop being edited in Settings -> Appearance -> Solid / Gradient background.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum CustomBgGradientStop {
    #[default]
    Start,
    Mid,
    End,
}

impl CustomBgGradientStop {
    #[inline]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Start => "起点色",
            Self::Mid => "中间色",
            Self::End => "终点色",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RgbChannel {
    R,
    G,
    B,
}

impl RgbChannel {
    pub const ALL: [Self; 3] = [Self::R, Self::G, Self::B];

    #[inline]
    pub const fn index(self) -> usize {
        match self {
            Self::R => 0,
            Self::G => 1,
            Self::B => 2,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum SleepTimerMode {
    #[default]
    Off,
    Minutes {
        total_minutes: u32,
        deadline: Instant,
    },
    EndOfTrack {
        armed_track_key: String,
    },
}

impl SleepTimerMode {
    pub fn is_active(&self) -> bool {
        !matches!(self, Self::Off)
    }

    pub fn remaining_sec(&self) -> Option<u64> {
        match self {
            Self::Minutes { deadline, .. } => {
                let now = Instant::now();
                Some(deadline.saturating_duration_since(now).as_secs())
            }
            _ => None,
        }
    }

    pub fn short_badge(&self) -> Option<String> {
        match self {
            Self::Off => None,
            Self::Minutes { .. } => {
                let rem = self.remaining_sec().unwrap_or(0);
                let m = rem / 60;
                let s = rem % 60;
                Some(format!("⏱ {:02}:{:02}", m, s))
            }
            Self::EndOfTrack { .. } => Some("⏱ 播完停".to_string()),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct NasEditorState {
    pub open: bool,
    pub kind: LocalSourceKind,
    pub path_or_url: String,
    pub username: String,
    pub password: String,
    /// `Some(0)`=path/url, `Some(1)`=username, `Some(2)`=password
    pub focused_field: Option<u8>,
    pub field_rects: [RectF; 3],
    pub testing: bool,
    pub test_result: Option<(bool, String)>,
}

#[derive(Clone, Debug)]
pub enum UiAction {
    SwallowClick,
    WindowMinimize,
    WindowToggleMaximize,
    WindowClose,
    ToggleFullscreen,
    ToggleMinimalMode,
    ExitMinimalModeAndOpenLyrics,
    ToggleMinimalSectionDiscover,
    ToggleMinimalSectionLibrary,
    ToggleMinimalSectionPlaylists,
    ToggleMinimalSectionBiliSeasons,
    MinimalOpenRoute(PageRoute),
    MinimalNavigateBack,
    Navigate(PageRoute),
    OpenContainerFromCard {
        kind: String,
        id: String,
        title_hint: String,
        artwork_url: Option<String>,
        motion_video_url: Option<String>,
        card_rect: RectF,
        card_radius: f32,
    },
    CoverFlowSelect(i32),
    ToggleAlbumsCoverFlow,
    NavigateBack,
    ToggleSidebar,
    ToggleSidebarEdit,
    ToggleSidebarItemHidden(String),
    ToggleSectionLibrary,
    ToggleSectionPlaylists,
    ToggleSectionBiliSeasons,
    FocusSearch,
    ClearSearch,
    SetSearchFilter(u8),
    SetArtistReleaseTab(usize),
    RunSearchQuery(String),
    ClearRecentSearches,
    PlayContainer {
        kind: String,
        id: String,
        shuffle: bool,
    },
    PlayDetailTracks {
        start_index: usize,
        shuffle: bool,
    },
    PlayTrackList {
        source: TrackListSource,
        index: usize,
    },
    PlaySingleTrack(AgentTrackInput),
    AddContainerToLibrary {
        kind: String,
        id: String,
    },
    AddSongToLibrary(String),
    TogglePlayPause,
    PrevTrack,
    NextTrack,
    SeekRatio(f64),
    SetVolumeRatio(f64),
    ScrubMiniPlayerSeek(RectF),
    ScrubPopoverVolume(RectF),
    ScrubPageScrollbar {
        track: RectF,
        thumb: RectF,
    },
    ScrubAlphaIndex(RectF),
    ToggleShuffleMode,
    ToggleRepeatMode,
    ToggleLyricsOverlay,
    ToggleQueuePopover,
    ToggleMorePopover,
    JumpQueueIndex(usize),
    RefreshCurrentView,
    RefreshPlaylistsManual,
    ClearSourcePlaylistCacheAndRefresh,
    RefreshCurrentDetail,
    // Downloads actions
    OpenDownloadsFolder,
    OpenLogsFolder,
    TogglePauseDownloads(bool),
    RevealDownload(String),
    DeleteDownload(String),
    // Custom Audio Sources & Track Download Manager actions
    FocusCustomSourceUrlInput,
    CustomSourceImportUrl,
    CustomSourceImportLocalFile,
    CustomSourceSetActive(String),
    CustomSourceToggleEnabled(String, bool),
    CustomSourceRefreshOnline(String),
    CustomSourceDelete(String),
    SetCustomSourceQuality(crate::custom_sources::CustomSourceQuality),
    DownloadTrack(AgentTrackInput),
    CancelDownloadTask(u64),
    RetryDownloadTask(u64),
    ClearFinishedDownloads,
    PickDownloadDir,
    OpenTrackDownloadDir,
    RevealDownloadedFile(String),
    // Plugins & Extensions actions (Phase 1b)
    PluginFocusInput(page_plugins::PluginFocusedInput),
    PluginImportUrl,
    PluginImportFile,
    PluginImportFolder,
    PluginRescan,
    PluginOpenDir,
    PluginOpenItemDir(String),
    PluginOpenConfigFile(String),
    PluginOpenEntryFile(String),
    PluginSetEnabled {
        id: String,
        enabled: bool,
    },
    PluginToggleExpand(String),
    PluginTrust(String),
    PluginResetBreaker(String),
    PluginReloadOne(String),
    PluginRemove(String),
    PluginSetConfigBool {
        id: String,
        key: String,
        value: bool,
    },
    PluginSetConfigNumber {
        id: String,
        key: String,
        value: f64,
    },
    PluginScrubSlider {
        id: String,
        key: String,
        bar: RectF,
        min: f64,
        max: f64,
        step: f64,
    },
    PluginSetConfigString {
        id: String,
        key: String,
        value: String,
    },
    PluginSaveSecret {
        id: String,
        key: String,
    },
    PluginDeleteSecret {
        id: String,
        key: String,
    },
    PluginPickFolderField {
        id: String,
        key: String,
    },
    PluginClearFolderField {
        id: String,
        key: String,
    },
    PluginInvokeSchemaAction {
        id: String,
        key: String,
        label: String,
    },
    // Plugins & Extensions runtime wiring actions (Phase 2b)
    PluginInvokeMenuAction {
        plugin_id: String,
        action_id: String,
        target: crate::plugins::js_host::PluginMenuTarget,
        payload_json: String,
    },
    PluginSchemaAction {
        plugin_id: String,
        key: String,
    },
    SelectPluginBackend(backends::BackendId),
    // Declarative JSON UI slot layout actions
    LayoutOpenFile,
    LayoutReload,
    LayoutResetDefault,
    // --- Phase 5 Companion Gateway ---
    ToggleCompanionGateway,
    CopyCompanionToken,
    ResetCompanionToken,
    // Settings actions
    SettingsJumpSection(settings_nav::SettingsSectionId),
    SettingsNavigateRoot,
    OpenSettingsSubpage(settings_nav::SettingsSectionId),
    // --- Phase 3 Theme & Lyrics Presets ---
    ImportThemePackFile,
    ExportThemePackFile,
    ApplyDiscoveredThemePlugin(String),
    ImportLyricsPresetFile,
    ExportLyricsPresetFile,
    ApplyDiscoveredLyricsPlugin(String),
    // --- Phase 4 Lyrics View Engine ---
    SetLyricsViewEngine(crate::plugins::lyrics_canvas::LyricsViewEngine),
    ToggleSettingsDisclosure(settings_nav::SettingsDisclosureSection),
    SetAppLanguage(AppLanguage),
    SetThemeMode(AppThemeMode),
    SetPlaybackBackend(PlaybackBackend),
    StartWebAmLogin,
    ToggleWebAmWindow,
    SyncWebAmToken,
    ShutdownWebAm,
    StartSpotifyLogin,
    ToggleSpotifyWindow,
    SyncSpotifyToken,
    PasteSpotifyToken,
    VerifySpotifyAccount,
    ShutdownSpotify,
    LogoutSpotify,
    SetSpotifyQuality(SpotifyQuality),
    StartNetEaseQrLogin,
    CancelNetEaseQrLogin,
    PasteNetEaseCookie,
    ClearNetEaseAuth,
    SetNetEaseQuality(NetEaseQuality),
    ToggleNetEaseScrobble,
    OpenWebNetEase,
    OpenWebQQMusic,
    StartQQQrLogin(qq_api::QQQrLoginMode),
    CancelQQQrLogin,
    PasteQQCookie,
    ClearQQAuth,
    SetQQQuality(QQQuality),
    // Local / NAS source manager & standalone Local Music actions
    PickLocalFolder,
    PickLyricsLibraryDir,
    RemoveLyricsLibraryDir(String),
    PickLocalAudioFiles,
    SetLocalMusicSubTab(LocalMusicSubTab),
    SetLocalMusicTab(LocalMusicTab),
    SelectLocalMasterGroup {
        tab: LocalMusicTab,
        key: String,
    },
    PlayLocalVisibleTracks {
        index: usize,
    },
    OpenLocalVisibleTrackContextMenu {
        index: usize,
        anchor: RectF,
    },
    CycleLocalSortColumn(LocalMusicSortColumn),
    SetLocalSortMode(LocalMusicSortMode),
    EnterLocalBatchMode,
    ExitLocalBatchMode,
    LocalBatchToggleTrack(String),
    LocalBatchToggleSelectAll,
    LocalBatchPlaySelected,
    LocalBatchQueueNextSelected,
    LocalBatchTogglePlaylistMenu,
    LocalBatchClosePlaylistMenu,
    LocalBatchAddToPlaylist {
        playlist_id: Option<String>,
        playlist_name: String,
    },
    LocalBatchRemoveSelected,
    PlayLocalMusicShuffled,
    FocusLocalFilter,
    ClearLocalFilter,
    ToggleLocalSourcesChips,
    ToggleLocalMoreMenu,
    CloseLocalMoreMenu,
    BatchMatchLocalMetadata,
    OpenLocalFolderPickerModal,
    CloseLocalFolderPickerModal,
    ToggleLocalFolderModalEntry(usize),
    AddFolderInLocalFolderModal,
    ConfirmLocalFolderPickerModal,
    RevealLocalTrackInExplorer(String),
    ToggleNasEditor,
    SetNasEditorKind(LocalSourceKind),
    FocusNasField(u8),
    TestNasConnection,
    SaveNasSource,
    RemoveLocalSource(String),
    RescanLocalLibrary,
    RescanLocalMedia,
    OpenSettingsForLocalNas,
    // Bilibili Audio actions
    StartBiliQrLogin,
    CancelBiliQrLogin,
    PasteBiliCookie,
    VerifyBiliAccount,
    ClearBiliAuth,
    SetBiliQuality(BilibiliQuality),
    SetBiliCdnPref(BilibiliCdnPref),
    ToggleBiliPreferDolby,
    ToggleBiliReportHistory,
    OpenWebBilibili,
    // KuGou Music actions
    StartKuGouQrLogin,
    CancelKuGouQrLogin,
    PasteKuGouCookie,
    VerifyKuGouAccount,
    ClearKuGouAuth,
    SetKuGouQuality(KuGouQuality),
    OpenWebKuGou,
    // Unified HomeSection & Listening History actions
    ToggleHomeShelfExpand(String),
    OpenShelfMore(ShelfMoreTarget),
    PlayShelfTrack {
        from_browse: bool,
        section_index: usize,
        track_index: usize,
    },
    SetPlayHistoryTab(PlayHistoryTab),
    ClearLocalPlayHistory,
    PlayHistoryTrackList {
        tab: PlayHistoryTab,
        index: usize,
    },
    // Sleep timer (`0`=off, `15`/`30`/`45`/`60`=minutes, `999`=end of track)
    SetSleepTimer(u32),
    SetStorefront(String),
    ToggleAmNativeGuideExpanded,
    SyncOfficialClientAccount,
    CheckDrmHealth,
    RunDrmRepair,
    OpenDrmFixRepo,
    OpenSettingsToDiagnostics,
    VerifyAmpCommandTable,
    OpenAppleMusicStore,
    ClearPlaybackMismatchErrors,
    FocusTokenBox,
    PasteUserToken,
    OpenWebAppleMusic,
    VerifyUserToken,
    ClearUserToken,
    SetUseBuiltinService(bool),
    DisconnectBuiltinService,
    SetStreamingQuality {
        lossless: bool,
        quality: i64,
    },
    SetAtmosMode(i64),
    ToggleSoundCheck,
    ToggleCrossfade,
    ToggleSmtcPublish,
    ToggleGlobalHotkeys,
    StartRecordGlobalHotkey(GlobalHotkeySlot),
    ResetGlobalHotkeys,
    ToggleAmExclusiveMode,
    ToggleLocalBitPerfect,
    SetAmExclusiveHardwareBufferMs(u32),
    ToggleAmExclusiveAllowResampling,
    SelectOutputDevice(String),
    ToggleOutputDevicePopover,
    CloseOutputDevicePopover,
    SelectFollowSystemDefaultOutput,
    SetCloseWindowAction(CloseWindowAction),
    ClosePromptToggleRemember,
    ClosePromptChoose(CloseWindowAction),
    ClosePromptCancel,
    StartNetEaseHeartbeatMode {
        song_id: Option<String>,
        playlist_id: Option<String>,
    },
    SetVizFpsCap(FpsCap),
    SetLyricsFpsCap(FpsCap),
    SetVizCustomFps(u32),
    ScrubVizCustomFps(RectF),
    SetLyricsCustomFps(u32),
    ScrubLyricsCustomFps(RectF),
    ToggleLyricsLimitUnfocusedFps,
    SetWindowCornerRadius(f32),
    ScrubWindowCornerRadius(RectF),
    ToggleLiquidGlass,
    SetUiSurfaceStyle(UiSurfaceStyle),
    SetFrostedGlassOpacity(f32),
    ScrubFrostedGlassOpacity(RectF),
    SetFrostedGlassResolution(f32),
    ScrubFrostedGlassResolution(RectF),
    SetFrostedGlassBorderLightInDark(bool),
    SetFrostedGlassBorderLightInLight(bool),
    SetLiquidGlassStyle(LiquidGlassStyle),
    ScrubLiquidGlassRefraction(RectF),
    ScrubLiquidGlassDispersion(RectF),
    SetCustomBgMode(CustomBgMode),
    SetCustomBgColor([u8; 3]),
    ToggleCustomBgGradient,
    SetCustomBgGradientStop(CustomBgGradientStop),
    ToggleCustomBgGradientMid,
    SetCustomBgGradientAngle(f32),
    ScrubCustomBgGradientAngle(RectF),
    ScrubCustomBgRed(RectF),
    ScrubCustomBgGreen(RectF),
    ScrubCustomBgBlue(RectF),
    ScrubCustomBgDim(RectF),
    ScrubCustomBgBlur(RectF),
    /// Applies one of the curated 1-click theme presets (`THEME_PRESETS[idx]`).
    ApplyThemePreset(usize),
    /// Switches the active 4-slot theme color editor tab (`强调色 | 背景 | 表面 | 文字`).
    SetActiveThemeRole(ThemeColorRole),
    /// Resets all 4 custom theme slots for the active appearance back to built-in defaults.
    ResetCustomTheme,
    /// Sets (`Some`) or resets to default (`None`) the accent, palette slot, or Liquid Glass tint color.
    SetThemeColor(ThemeColorTarget, Option<[u8; 3]>),
    ToggleThemeColorRgb(ThemeColorTarget),
    ScrubThemeColorChannel(ThemeColorTarget, RgbChannel, RectF),
    ScrubLiquidGlassTintAlpha(RectF),
    PickCustomBgFile,
    ClearCustomBgFile,
    TogglePageCache,
    ClearPageCache,
    NudgeLyricsOffset(f64),
    ResetLyricsOffset,
    ToggleLyricsLeftEnlarged,
    ToggleLyricsCenterAxis,
    CycleLyricsSourceFromMenu,
    ToggleLyricsLatinByWord,
    SetLyricsNonEmphasisEffect(NonEmphasisLyricsEffect),
    ToggleLyricsAutoEmphasis,
    /// Toggles an individual visual effect (`0 = glow`, `1 = scale`, `2 = float_lift`)
    /// for tagged (`auto_detected == false`) or auto-detected (`auto_detected == true`) emphasis.
    ToggleLyricsEmphasisFx {
        auto_detected: bool,
        effect: u8,
    },
    ToggleLyricsAudioQualityBadge,
    /// Toggles an individual audio quality badge field (`0 = codec`, `1 = spec`, `2 = bitrate`).
    ToggleLyricsQualityField(u8),
    SetLyricsLosslessIconStyle(d2d_renderer::QualityIconStyle),
    SetLyricsHiResIconStyle(d2d_renderer::QualityIconStyle),
    ToggleLyricsHiResIconGold,
    ToggleLyricsQualityShowIcon,
    ToggleLyricsQualityShowBorder,
    SetLyricsQualityFillOpacity(u8),
    SetLyricsQualityFillColor(d2d_renderer::QualityBadgeFillColor),
    ToggleLyricsLatinLongWordFloat,
    SetLyricsLatinLetterSpacing(LyricsLatinLetterSpacing),
    SetLyricsLiftDistance(LyricsLiftDistance),
    ToggleLyricsFrontierWave,
    ToggleLyricsCjkWaveShear,
    ToggleLyricsEndHoldGlow,
    ToggleLyricsBlurDownsample,
    SetLyricsCoverClarity(LyricsCoverClarityMode),
    // Collapsible Adaptive Performance Policy actions
    TogglePerfPolicyExpanded,
    SetPerfPolicyMode(PerfPolicyMode),
    TogglePerfHighLoadGuard,
    SetPerfDropWindowSec(f32),
    SetPerfHwLoadThresholdPct(u8),
    TogglePerfWatchGpu,
    TogglePerfWatchCpu,
    TogglePerfWatchVram,
    TogglePerfWatchRam,
    TogglePerfDegradeDisableGlass,
    TogglePerfDegradeLyricsBlurDownsample,
    TogglePerfDegradeLimitHomeMotionSlots,
    TogglePerfMemPressureGuard,
    SetPerfMemPressureThresholdPct(u8),
    ScrubPerfMemPressureThreshold(RectF),
    SetPerfCpuAmpleCeilingPct(u8),
    ScrubPerfCpuAmpleCeiling(RectF),
    TogglePerfMemEnableAggressiveTrim,
    TogglePerfMemDisableHomeMotion,
    TogglePerfMemDisableLyricsMotion,
    ToggleMotionArtwork,
    ToggleLiveEqIconSpectrum,
    ToggleAggressiveMemoryRelease,
    ToggleLyricsBlurMode,
    SetLyricsAuroraPipeline(LyricsAuroraPipeline),
    SetVisualRenderTier(VisualRenderTier),
    ToggleLyricsAuroraPipeline,
    ToggleLyricsImmersiveMode,
    ToggleLyricsAutoHideTradZhTranslation,
    ToggleLyricsShowTranslation,
    ToggleLyricsShowRomaji,
    ToggleDesktopLyrics,
    ToggleDesktopLyricsLocked,
    SetDesktopLyricsLocked(bool),
    ToggleDesktopLyricsAboveTaskbar,
    SetDesktopLyricsFontSize(f32),
    ResetDesktopLyricsPos,
    ToggleDesktopLyricsShowTranslation,
    ToggleDesktopLyricsFloat,
    ToggleDesktopLyricsGlow,
    SetDesktopLyricsGlowIntensity(f32),
    ScrubDesktopLyricsGlowIntensity(RectF),
    ToggleDesktopLyricsMultiVocal,
    SetDesktopLyricsSingleLine(bool),
    SetDesktopLyricsAlign(crate::desktop_lyrics::DesktopLyricsAlign),
    SetDesktopLyricsFontWeight(u16),
    SetDesktopLyricsOpacity(f32),
    ScrubDesktopLyricsOpacity(RectF),
    ToggleDesktopLyricsOutline,
    SetLyricsFontScale(f32),
    ScrubLyricsFontScale(RectF),
    SetLyricsFontWeight(d2d_renderer::LyricsFontWeightPreset),
    ToggleLyricsFontItalic,
    ImportLyricsCustomFont,
    ResetLyricsCustomFont,
    ImportLyricsLatinCustomFont,
    ResetLyricsLatinCustomFont,
    ToggleLyricsLanguageFontPicker,
    ToggleAllLyricsLanguages,
    FocusLyricsLanguageSearch,
    SelectLyricsFontLanguage(String),
    ImportLyricsLanguageCustomFont(String),
    ResetLyricsLanguageCustomFont(String),
    ToggleReduceMotion,
    ToggleReduceTransparency,
    CloseNarrowSidebarOverlay,
    // Context menus (`•••`), Artist/Album quick nav, Play Next, Add to Playlist, Cross-Platform Transfer
    OpenTrackContextMenu {
        track: AgentTrackInput,
        anchor: RectF,
    },
    OpenDetailContextMenu {
        anchor: RectF,
    },
    OpenPlaylistCardContextMenu {
        card: MediaCardItem,
        anchor: RectF,
    },
    ExportCurrentDetailJson,
    ExportPlaylistCardJson {
        backend: PlaybackBackend,
        card: MediaCardItem,
    },
    CloseContextMenu,
    PlayNextTrack(AgentTrackInput),
    ToggleContextPlaylistSubmenu,
    ToggleContextDisplaySubmenu,
    ToggleContextArtistSubmenu,
    ToggleContextSortSubmenu,
    ToggleMorePopoverArtistSubmenu,
    SetDetailSortField(DetailSortField),
    SetDetailSortDescending(bool),
    AddTrackToPlaylist {
        playlist_id: String,
        playlist_name: String,
        track: AgentTrackInput,
    },
    GoToArtistByName(String),
    GoToArtistExact(String),
    OpenArtistPicker {
        artists: Vec<String>,
        source_title: String,
    },
    CloseArtistPicker,
    GoToAlbumByName {
        album_name: String,
        artist_name: String,
    },
    OpenPlaylistTransferModal,
    ClosePlaylistTransferModal,
    SelectTransferTarget(PlaybackBackend),
    ToggleTransferFallbackUpload,
    OpenAmAutoAddFolder,
    UploadLocalFilesToAmLibrary,
    SyncStagedFilesToAppleMusic,
    SyncAmLibraryAndVerify {
        playlist_id: Option<String>,
    },
    CancelAmLibrarySync,
    RetrySyncSinglePendingTrack(String),
    RemovePendingTrackFromPlaylist {
        entry_id: String,
        playlist_id: String,
    },
    DeletePendingSyncEntry(String),
    DeleteVirtualPlaylist(String),
    StartPlaylistTransfer,
    PlayTransferMatchedTracks,
    ImportTrackToAmLibrary {
        track: AgentTrackInput,
        target_playlist: Option<(String, String)>,
    },
    OpenListenTogetherModal,
    CloseListenTogetherModal,
    OpenCommentsModal,
    Comments(CommentsModalAction),
    SearchSetPage(u32),
    SearchNextPage,
    SearchPrevPage,
    ToggleBiliVideoStage,
    OpenBiliVideoStage,
    CloseBiliVideoStage,
    RetryBiliVideoStage,
    ToggleBiliDanmaku,
    SwitchBiliVideoToLyrics,
    LtCreateRoom,
    LtJoinFromClipboard,
    LtJoinInvite {
        room_id: String,
        inviter_id: Option<u64>,
    },
    LtRefreshStatus,
    LtForceResync,
    LtFetchInboxInvites,
    LtFetchMutualFriends,
    LtInviteFriend {
        friend_uid: u64,
        friend_name: String,
    },
    LtSetModalTab(u8),
    LtCopyShareUrl,
    LtSyncRoomPlaylist,
    LtPlayRoomTrack(usize),
    LtEndOrLeaveRoom,
    ImportLocalLyricsFromMenu,
    RematchLocalTrackCover(AgentTrackInput),
    RematchAllLocalCovers,
    RematchCurrentLyrics,
    RematchLocalTrackLyrics(AgentTrackInput),
    CheckForUpdates,
    TogglePlaybackProxy,
    ToggleUpdateProxy,
    FocusNetworkProxyUrl(NetworkProxyTarget),
    SaveNetworkProxyUrl(NetworkProxyTarget),
    ToggleAutoCheckUpdates,
    ToggleAutoDownloadSilentInstall,
    OpenUpdateAvailableModal,
    CloseUpdateModal,
    StartAutoUpdateNow,
    SkipThisUpdateVersion,
    DisableAutoCheckUpdates,
    DismissWhatsNewModal,
    OpenUrl(String),
    // Hidden-by-default spatial audio flavor disclosure
    ToggleAdvancedSpatialDisclosure,
    ToggleBinauralEnabled,
    ToggleBinauralBypass,
    SetBinauralPreset(String),
    AdjustBinauralWidth(f32),
    AdjustBinauralRoom(f32),
    ScrubBinauralWidth(RectF),
    ScrubBinauralRoom(RectF),
    DismissBanner,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NetworkProxyTarget {
    Playback,
    Updates,
}

#[derive(Clone, Debug, Default)]
pub struct SearchCatalogPayload {
    pub artists: Vec<MediaCardItem>,
    pub albums: Vec<MediaCardItem>,
    pub playlists: Vec<MediaCardItem>,
    pub songs: Vec<AgentTrackInput>,
    pub page: u32,
    pub page_size: u32,
    pub num_pages: u32,
    pub total_results: u32,
    pub has_more: bool,
}

#[derive(Clone, Debug)]
pub struct CachedSearchEntry {
    pub payload: SearchCatalogPayload,
    pub fetched_at: Instant,
    pub last_used: Instant,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Hash)]
pub enum LocalMusicSubTab {
    #[default]
    Songs,
    Albums,
    Artists,
    Folders,
    Playlists,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Hash)]
pub enum LocalMusicTab {
    #[default]
    Default,
    Artists,
    Albums,
    Folders,
}

impl LocalMusicTab {
    #[inline]
    pub fn from_subtab(sub: LocalMusicSubTab) -> Self {
        match sub {
            LocalMusicSubTab::Songs | LocalMusicSubTab::Playlists => Self::Default,
            LocalMusicSubTab::Artists => Self::Artists,
            LocalMusicSubTab::Albums => Self::Albums,
            LocalMusicSubTab::Folders => Self::Folders,
        }
    }

    #[inline]
    pub fn to_subtab(self) -> LocalMusicSubTab {
        match self {
            Self::Default => LocalMusicSubTab::Songs,
            Self::Artists => LocalMusicSubTab::Artists,
            Self::Albums => LocalMusicSubTab::Albums,
            Self::Folders => LocalMusicSubTab::Folders,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Hash, Serialize, Deserialize)]
pub enum DetailSortField {
    #[default]
    Default,
    Title,
    Artist,
    Album,
    Duration,
    Year,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Hash, Serialize, Deserialize)]
pub struct DetailSortMode {
    pub field: DetailSortField,
    pub descending: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Hash)]
pub enum LocalMusicSortMode {
    #[default]
    Default,
    TitleAsc,
    TitleDesc,
    ArtistAsc,
    ArtistDesc,
    AlbumAsc,
    AlbumDesc,
    DurationAsc,
    DurationDesc,
    SizeAsc,
    SizeDesc,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LocalMusicSortColumn {
    Title,
    Album,
    Duration,
    Size,
}

impl LocalMusicSortMode {
    /// Cycles sort mode when clicking a Local Music table column header:
    /// - `Title`: Default -> TitleAsc -> TitleDesc -> ArtistAsc -> ArtistDesc -> Default
    /// - `Album` / `Duration` / `Size`: Default -> Asc -> Desc -> Default
    #[inline]
    pub const fn cycle_column(self, col: LocalMusicSortColumn) -> Self {
        match col {
            LocalMusicSortColumn::Title => match self {
                Self::TitleAsc => Self::TitleDesc,
                Self::TitleDesc => Self::ArtistAsc,
                Self::ArtistAsc => Self::ArtistDesc,
                Self::ArtistDesc => Self::Default,
                _ => Self::TitleAsc,
            },
            LocalMusicSortColumn::Album => match self {
                Self::AlbumAsc => Self::AlbumDesc,
                Self::AlbumDesc => Self::Default,
                _ => Self::AlbumAsc,
            },
            LocalMusicSortColumn::Duration => match self {
                Self::DurationAsc => Self::DurationDesc,
                Self::DurationDesc => Self::Default,
                _ => Self::DurationAsc,
            },
            LocalMusicSortColumn::Size => match self {
                Self::SizeAsc => Self::SizeDesc,
                Self::SizeDesc => Self::Default,
                _ => Self::SizeAsc,
            },
        }
    }

    #[inline]
    pub const fn active_column(self) -> Option<LocalMusicSortColumn> {
        match self {
            Self::Default => None,
            Self::TitleAsc | Self::TitleDesc | Self::ArtistAsc | Self::ArtistDesc => {
                Some(LocalMusicSortColumn::Title)
            }
            Self::AlbumAsc | Self::AlbumDesc => Some(LocalMusicSortColumn::Album),
            Self::DurationAsc | Self::DurationDesc => Some(LocalMusicSortColumn::Duration),
            Self::SizeAsc | Self::SizeDesc => Some(LocalMusicSortColumn::Size),
        }
    }

    /// Returns `(base_label, optional_arrow)` for a given column header.
    #[inline]
    pub const fn column_header_parts(
        self,
        col: LocalMusicSortColumn,
    ) -> (&'static str, Option<&'static str>) {
        match col {
            LocalMusicSortColumn::Title => match self {
                Self::TitleAsc => ("标题", Some("↑")),
                Self::TitleDesc => ("标题", Some("↓")),
                Self::ArtistAsc => ("歌手", Some("↑")),
                Self::ArtistDesc => ("歌手", Some("↓")),
                _ => ("标题", None),
            },
            LocalMusicSortColumn::Album => match self {
                Self::AlbumAsc => ("专辑", Some("↑")),
                Self::AlbumDesc => ("专辑", Some("↓")),
                _ => ("专辑", None),
            },
            LocalMusicSortColumn::Duration => match self {
                Self::DurationAsc => ("时长", Some("↑")),
                Self::DurationDesc => ("时长", Some("↓")),
                _ => ("时长", None),
            },
            LocalMusicSortColumn::Size => match self {
                Self::SizeAsc => ("大小", Some("↑")),
                Self::SizeDesc => ("大小", Some("↓")),
                _ => ("大小", None),
            },
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct LocalBatchState {
    pub active: bool,
    pub selected_ids: HashSet<String>,
    pub playlist_menu_open: bool,
    pub playlist_btn_rect: RectF,
    pub playlist_menu_rect: RectF,
}

#[derive(Clone, Debug)]
pub struct LocalUiAnimState {
    /// 0.0 = normal toolbar, 1.0 = batch operations toolbar
    pub batch_t: f32,
    /// Smoothly sliding segmented tab capsule (`x`, `w`)
    pub tab_pill_x: f32,
    pub tab_pill_w: f32,
    pub tab_pill_target_x: f32,
    pub tab_pill_target_w: f32,
    pub tab_pill_init: bool,
    /// Subtle sort-change row reorder reveal (`0.0` on sort click -> `1.0` settled)
    pub sort_reveal_t: f32,
    /// `•••` popover open/close animation progress (`0.0..=1.0`)
    pub more_popover_t: f32,
    /// Search pill focus/blur blend (`0.0..=1.0`) and animated width (DIP)
    pub search_focus_t: f32,
    pub search_w: f32,
    pub search_w_target: f32,
    pub search_w_init: bool,
}

impl Default for LocalUiAnimState {
    fn default() -> Self {
        Self {
            batch_t: 0.0,
            tab_pill_x: 0.0,
            tab_pill_w: 0.0,
            tab_pill_target_x: 0.0,
            tab_pill_target_w: 0.0,
            tab_pill_init: false,
            sort_reveal_t: 1.0,
            more_popover_t: 0.0,
            search_focus_t: 0.0,
            search_w: 138.0,
            search_w_target: 138.0,
            search_w_init: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct LocalMusicGroup {
    pub key: String,
    pub label: String,
    pub track_count: usize,
    pub artwork_url: Option<String>,
    pub tracks: Vec<AgentTrackInput>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalFolderModalEntry {
    pub label: String,
    pub path: String,
    pub checked: bool,
    pub is_standard: bool,
    pub existing_source_id: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct LocalFolderPickerModalState {
    pub entries: Vec<LocalFolderModalEntry>,
    pub scroll_y: f32,
    pub max_scroll_y: f32,
    pub list_rect: RectF,
}

#[derive(Clone, Copy, Debug)]
pub enum TrackListSource {
    HomeSongs,
    SearchSongs,
    SearchLocalSongs,
    LibrarySongs,
    LocalMusicSongs,
    DetailTracks,
}

#[derive(Clone, Debug)]
pub struct HitRegion {
    pub rect: RectF,
    pub action: UiAction,
}

/// Tokio runtime wrapper whose `Drop` uses a bounded shutdown timeout (`450ms`) so blocked
/// background `spawn_blocking` I/O or COM calls can never leave zombie processes on exit.
pub struct ManagedRuntime(pub(in crate::app_ui) Option<tokio::runtime::Runtime>);

impl ManagedRuntime {
    pub fn new(rt: tokio::runtime::Runtime) -> Self {
        Self(Some(rt))
    }
}

impl std::ops::Deref for ManagedRuntime {
    type Target = tokio::runtime::Runtime;
    #[inline]
    fn deref(&self) -> &Self::Target {
        self.0.as_ref().expect("ManagedRuntime active before drop")
    }
}

impl Drop for ManagedRuntime {
    fn drop(&mut self) {
        if let Some(rt) = self.0.take() {
            rt.shutdown_timeout(std::time::Duration::from_millis(450));
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CadenceStats {
    pub home_full_redraw_count: u64,
    pub home_video_frame_present_count: u64,
    pub home_non_video_playing_redraws: u64,
    pub home_dirty_rect_frames: u64,
}

type TrackSliceO1Sig = (u64, usize, usize, u64, u64);
type PendingSyncO1Sig = (usize, usize, u64);

#[inline]
pub(in crate::app_ui) fn track_slice_o1_sig(tracks: &[AgentTrackInput], rev: u64) -> TrackSliceO1Sig {
    let first_h = tracks
        .first()
        .map_or(0, |t| fnv1a_hover_key(&t.id, &t.name));
    let last_h = tracks
        .last()
        .map_or(0, |t| fnv1a_hover_key(&t.id, &t.name));
    (rev, tracks.len(), tracks.as_ptr() as usize, first_h, last_h)
}

#[inline]
pub(in crate::app_ui) fn card_slice_o1_sig(cards: &[MediaCardItem], rev: u64) -> TrackSliceO1Sig {
    let first_h = cards
        .first()
        .map_or(0, |c| fnv1a_hover_key(&c.id, &c.title));
    let last_h = cards
        .last()
        .map_or(0, |c| fnv1a_hover_key(&c.id, &c.title));
    (rev, cards.len(), cards.as_ptr() as usize, first_h, last_h)
}

#[inline]
pub(in crate::app_ui) fn pending_sync_o1_sig(entries: &[am_import::AmPendingSyncEntry]) -> PendingSyncO1Sig {
    let mut h = 0xcbf29ce484222325u64;
    for e in entries.iter().take(4).chain(entries.iter().rev().take(4)) {
        h ^= fnv1a_hover_key(&e.id, &e.staged_path);
        h = h.rotate_left(7) ^ (e.target_playlists.len() as u64);
    }
    (entries.len(), entries.as_ptr() as usize, h)
}

pub(in crate::app_ui) struct CachedLibSongsHybrid {
    pub(in crate::app_ui) sig: Option<(TrackSliceO1Sig, PendingSyncO1Sig, u8)>,
    pub(in crate::app_ui) tracks: std::sync::Arc<[AgentTrackInput]>,
}

impl Default for CachedLibSongsHybrid {
    fn default() -> Self {
        Self {
            sig: None,
            tracks: std::sync::Arc::from(Vec::<AgentTrackInput>::new()),
        }
    }
}

pub(in crate::app_ui) struct CachedDetailTracksHybrid {
    pub(in crate::app_ui) sig: Option<(String, TrackSliceO1Sig, PendingSyncO1Sig, u8)>,
    pub(in crate::app_ui) tracks: std::sync::Arc<[AgentTrackInput]>,
}

#[derive(Default)]
pub(in crate::app_ui) struct CachedDetailTracksSorted {
    pub(in crate::app_ui) sig:
        Option<(String, TrackSliceO1Sig, PendingSyncO1Sig, u8, DetailSortMode)>,
    pub(in crate::app_ui) tracks: std::sync::Arc<[AgentTrackInput]>,
}

impl Default for CachedDetailTracksHybrid {
    fn default() -> Self {
        Self {
            sig: None,
            tracks: std::sync::Arc::from(Vec::<AgentTrackInput>::new()),
        }
    }
}

pub(in crate::app_ui) type LocalSortedVisibleKey = (
    u64,
    TrackSliceO1Sig,
    usize,
    usize,
    String,
    LocalMusicSortMode,
    LocalMusicTab,
    Option<String>,
);

pub(in crate::app_ui) struct LocalSearchCache {
    pub(in crate::app_ui) index_sig: Option<TrackSliceO1Sig>,
    pub(in crate::app_ui) haystack: Vec<String>,
    pub(in crate::app_ui) songs_key: Option<(TrackSliceO1Sig, String)>,
    pub(in crate::app_ui) songs_arc: std::sync::Arc<[AgentTrackInput]>,
    pub(in crate::app_ui) cards_key: Option<(LocalMusicSubTab, TrackSliceO1Sig, String)>,
    pub(in crate::app_ui) cards_arc: std::sync::Arc<[MediaCardItem]>,
    pub(in crate::app_ui) groups_key: Option<(LocalMusicTab, TrackSliceO1Sig, usize, String)>,
    pub(in crate::app_ui) groups_arc: std::sync::Arc<[LocalMusicGroup]>,
    pub(in crate::app_ui) sorted_visible_key: Option<LocalSortedVisibleKey>,
    pub(in crate::app_ui) sorted_visible_arc: std::sync::Arc<[AgentTrackInput]>,
}

impl Default for LocalSearchCache {
    fn default() -> Self {
        Self {
            index_sig: None,
            haystack: Vec::new(),
            songs_key: None,
            songs_arc: std::sync::Arc::from(Vec::<AgentTrackInput>::new()),
            cards_key: None,
            cards_arc: std::sync::Arc::from(Vec::<MediaCardItem>::new()),
            groups_key: None,
            groups_arc: std::sync::Arc::from(Vec::<LocalMusicGroup>::new()),
            sorted_visible_key: None,
            sorted_visible_arc: std::sync::Arc::from(Vec::<AgentTrackInput>::new()),
        }
    }
}

pub(in crate::app_ui) const HOVER_BAND_TOP: u8 = 1 << 0;
pub(in crate::app_ui) const HOVER_BAND_BOTTOM: u8 = 1 << 1;
pub(in crate::app_ui) const HOVER_BAND_SIDEBAR_REFL: u8 = 1 << 2;

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(in crate::app_ui) struct BackdropFingerprint {
    pub(in crate::app_ui) valid: bool,
    pub(in crate::app_ui) width_px: u32,
    pub(in crate::app_ui) height_px: u32,
    pub(in crate::app_ui) dpi_bits: u32,
    pub(in crate::app_ui) route_hash: u64,
    pub(in crate::app_ui) scroll_y_bits: u32,
    pub(in crate::app_ui) sb_layout_w_bits: u32,
    pub(in crate::app_ui) trans_dy_bits: u32,
    pub(in crate::app_ui) tb_guard_bits: u32,
    pub(in crate::app_ui) content_hash: u64,
    pub(in crate::app_ui) hover_top_hash: u64,
    pub(in crate::app_ui) hover_bottom_hash: u64,
    pub(in crate::app_ui) motion_top_hash: u64,
    pub(in crate::app_ui) motion_bottom_hash: u64,
    pub(in crate::app_ui) eq_top_hash: u64,
    pub(in crate::app_ui) eq_bottom_hash: u64,
}

#[derive(Clone, Debug)]
pub struct ListenTogetherUiState {
    pub modal_open: bool,
    pub modal_tab: u8, // 0 = 房间与互关邀请, 1 = 私信邀请
    pub modal_rect: RectF,
    pub modal_scroll_y: f32,
    pub modal_scroll_target_y: f32,
    pub modal_scroll_vel_y: f32,
    pub modal_max_scroll_y: f32,
    pub in_room: bool,
    pub busy: bool,
    pub room_id: String,
    pub creator_id: u64,
    pub share_url: String,
    pub users: Vec<ListenTogetherUser>,
    pub room_tracks: Vec<AgentTrackInput>,
    pub inbox_invites: Vec<ListenTogetherInvite>,
    pub mutual_friends: Vec<ListenTogetherFriend>,
    pub invited_friend_ids: HashSet<u64>,
    pub vip_warning: Option<String>,
    pub last_vip_warned_song_id: String,
    pub status_text: String,
    pub client_seq: i64,
    pub last_applied_remote_seq: i64,
    pub list_version: i64,
    pub last_local_cmd_at: Instant,
    pub last_synced_song_id: String,
    pub pending_local_track_broadcast: bool,
    pub poller_stop: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
}

impl Default for ListenTogetherUiState {
    fn default() -> Self {
        Self {
            modal_open: false,
            modal_tab: 0,
            modal_rect: RectF::default(),
            modal_scroll_y: 0.0,
            modal_scroll_target_y: 0.0,
            modal_scroll_vel_y: 0.0,
            modal_max_scroll_y: 0.0,
            in_room: false,
            busy: false,
            room_id: String::new(),
            creator_id: 0,
            share_url: String::new(),
            users: Vec::new(),
            room_tracks: Vec::new(),
            inbox_invites: Vec::new(),
            mutual_friends: Vec::new(),
            invited_friend_ids: HashSet::new(),
            vip_warning: None,
            last_vip_warned_song_id: String::new(),
            status_text: String::new(),
            client_seq: 1,
            last_applied_remote_seq: 0,
            list_version: 1,
            last_local_cmd_at: Instant::now() - std::time::Duration::from_secs(10),
            last_synced_song_id: String::new(),
            pending_local_track_broadcast: false,
            poller_stop: None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct CoverLaunchAnimState {
    pub target_id: String,
    pub artwork_url: Option<String>,
    pub from_rect: RectF,
    pub from_radius: f32,
    pub started_at: Instant,
    pub duration_sec: f32,
    pub shown_loading_skeleton: bool,
}

#[derive(Clone, Debug)]
pub struct CoverReturnAnimState {
    pub target_id: String,
    pub target_kind: String,
    pub artwork_url: Option<String>,
    pub fallback_artwork_url: Option<String>,
    pub is_artist: bool,
    pub from_rect: RectF,
    pub from_radius: f32,
    pub to_rect: RectF,
    pub to_radius: f32,
    pub start_expand_t: f32,
    pub started_at: Instant,
    pub duration_sec: f32,
    pub linked_album_expand: bool,
    pub seen_target_card_this_frame: bool,
}

#[derive(Clone, Debug)]
pub struct AlbumBgExpandState {
    pub target_id: String,
    pub artwork_url: Option<String>,
    pub origin_rect: RectF,
    pub origin_radius: f32,
    pub origin_from_card: bool,
    pub palette: [Color; 4],
    pub palette_resolved: bool,
    /// Outgoing detail backdrop palette retained beneath an in-page card-expand transition
    /// so Detail A -> Detail B card transitions never flash back to black.
    pub underlay_palette: Option<[Color; 4]>,
    /// True while `palette` is smoothly lerping toward a newly resolved container palette
    /// (e.g. sidebar switch between two detail views with no card-expand replay).
    pub palette_transitioning: bool,
    pub is_closing: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct PopoverMorphFrame {
    pub rect: RectF,
    pub radius: f32,
    pub glass_alpha: f32,
    pub content_alpha: f32,
    pub blur_boost: f32,
    pub shadow_scale: f32,
    pub is_settled: bool,
}

#[inline]
pub(crate) fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    if (edge1 - edge0).abs() < 1e-6 {
        return if x >= edge1 { 1.0 } else { 0.0 };
    }
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Animated frame pose ported from `LiquidGlassDeliverable/demos/rust/src/anim.rs`:
/// glass frame scales about the `•••` anchor with a 1.030 open overshoot (`440ms` open / `220ms` close)
/// while menu content scales and shifts upward independently and gets clipped by the rounded glass boundary.
#[derive(Clone, Copy, Debug)]
pub struct LiquidGlassMorePose {
    pub rect: RectF,
    pub radius: f32,
    pub alpha: f32,
    pub content_scale: f32,
    pub content_ty: f32,
    pub blur_boost: f32,
    pub shadow_scale: f32,
    pub is_settled: bool,
}

const LGD_OPEN_SCALE_TABLE: [(f32, f32); 22] = [
    (0.000, 0.190),
    (0.038, 0.328),
    (0.077, 0.430),
    (0.115, 0.585),
    (0.154, 0.713),
    (0.192, 0.785),
    (0.269, 0.870),
    (0.308, 0.915),
    (0.346, 0.964),
    (0.385, 0.998),
    (0.423, 1.013),
    (0.462, 1.026),
    (0.500, 1.030),
    (0.538, 1.030),
    (0.577, 1.028),
    (0.654, 1.023),
    (0.692, 1.019),
    (0.769, 1.011),
    (0.846, 1.009),
    (0.923, 1.005),
    (0.962, 1.003),
    (1.000, 1.000),
];

const LGD_CLOSE_SCALE_TABLE: [(f32, f32); 13] = [
    (0.000, 1.000),
    (0.076, 0.972),
    (0.152, 0.900),
    (0.227, 0.836),
    (0.303, 0.731),
    (0.379, 0.655),
    (0.455, 0.582),
    (0.530, 0.482),
    (0.606, 0.420),
    (0.682, 0.339),
    (0.758, 0.294),
    (0.909, 0.235),
    (1.000, 0.190),
];

#[inline]
fn lgd_table_lookup(tab: &[(f32, f32)], u: f32) -> f32 {
    if u <= tab[0].0 {
        return tab[0].1;
    }
    for i in 1..tab.len() {
        if u <= tab[i].0 {
            let (ua, sa) = tab[i - 1];
            let (ub, sb) = tab[i];
            return sa + (sb - sa) * (u - ua) / (ub - ua);
        }
    }
    tab[tab.len() - 1].1
}

/// Evaluates the LiquidGlassDeliverable open/close popover pose for normalized progress `open_t`.
pub fn compute_liquid_glass_more_pose(
    target: RectF,
    anchor_rect: RectF,
    target_radius: f32,
    open_t: f32,
    is_closing: bool,
) -> LiquidGlassMorePose {
    let tc = open_t.clamp(0.0, 1.0);
    if !is_closing && (open_t - 1.0).abs() < 0.004 && open_t >= 0.996 {
        return LiquidGlassMorePose {
            rect: target,
            radius: target_radius.min(target.w * 0.5).min(target.h * 0.5),
            alpha: 1.0,
            content_scale: 1.0,
            content_ty: 0.0,
            blur_boost: 0.0,
            shadow_scale: 1.0,
            is_settled: true,
        };
    }

    let (scale, alpha, content_scale, content_ty_ratio, radius_add) = if is_closing {
        let v = (1.0 - tc).clamp(0.0, 1.0);
        let c = 1.0 + 1.41 * v.powf(1.41);
        (
            lgd_table_lookup(&LGD_CLOSE_SCALE_TABLE, v),
            (1.0 - v).clamp(0.0, 1.0),
            c,
            -0.274 * v.powf(0.75),
            1.5 * v.powf(4.0),
        )
    } else {
        let u = tc;
        let c = 1.0 + 1.41 * (1.0 - u).powf(6.7);
        (
            lgd_table_lookup(&LGD_OPEN_SCALE_TABLE, u),
            smoothstep(0.0, 0.06, u),
            c,
            -0.244 * (1.0 - u).powf(3.0),
            1.5 * (1.0 - u).powf(4.0),
        )
    };

    let has_anchor = anchor_rect.w > 4.0 && anchor_rect.h > 4.0;
    let ax = if has_anchor {
        anchor_rect.center_x()
    } else {
        target.right() - 24.0
    };
    let ay = if has_anchor {
        anchor_rect.center_y()
    } else {
        target.bottom() + 14.0
    };

    let x = ax + scale * (target.x - ax);
    let y = ay + scale * (target.y - ay);
    let w = (target.w * scale).max(16.0);
    let h = (target.h * scale).max(16.0);
    let rect = RectF::new(x, y, w, h);
    let radius = (target_radius * (1.0 + radius_add) * scale)
        .min(w * 0.5)
        .min(h * 0.5);
    let blur_t = ((content_scale - 1.0) / 0.35).clamp(0.0, 1.0);

    LiquidGlassMorePose {
        rect,
        radius,
        alpha,
        content_scale,
        content_ty: content_ty_ratio * target.h,
        blur_boost: blur_t * 1.45,
        shadow_scale: (0.35 + 0.65 * tc) * alpha,
        is_settled: false,
    }
}

/// Computes the fluid iPadOS 26 trigger-origin droplet -> squircle morph geometry,
/// uncapped spring overshoot (`+3..5%` width/height), separate glass vs content opacity
/// (fast content fade-out during close suck-back), and dynamic blur boost.
pub fn compute_popover_morph(
    target: RectF,
    anchor_rect: RectF,
    target_radius: f32,
    t: f32,
    is_closing: bool,
    is_modal: bool,
) -> PopoverMorphFrame {
    let tc = t.clamp(0.0, 1.0);
    if !is_closing && (t - 1.0).abs() < 0.002 {
        return PopoverMorphFrame {
            rect: target,
            radius: target_radius,
            glass_alpha: 1.0,
            content_alpha: 1.0,
            blur_boost: 0.0,
            shadow_scale: 1.0,
            is_settled: true,
        };
    }
    // Uncapped above 1.0 so spring overshoot expands width/height organically by +3..5%!
    let u = t.max(0.0);
    if is_modal {
        let w = (target.w * (0.76 + 0.24 * u)).max(40.0);
        let h = (target.h * (0.76 + 0.24 * u)).max(40.0);
        let has_anchor = anchor_rect.w > 4.0 && anchor_rect.h > 4.0;
        let travel = smoothstep(0.0, 0.85, tc);
        let cx = if has_anchor {
            anchor_rect.center_x() + (target.center_x() - anchor_rect.center_x()) * travel
        } else {
            target.center_x()
        };
        let cy = if has_anchor {
            anchor_rect.center_y() + (target.center_y() - anchor_rect.center_y()) * travel
        } else {
            target.center_y() + (1.0 - u) * 18.0
        };
        let rect = RectF::new(cx - w * 0.5, cy - h * 0.5, w, h);
        let start_r = (target_radius + 14.0).min(w.min(h) * 0.5);
        let radius = start_r + (target_radius - start_r) * smoothstep(0.25, 0.90, tc);
        let glass_alpha = smoothstep(0.0, 0.18, t);
        let content_alpha = if is_closing {
            smoothstep(0.50, 0.90, t)
        } else {
            smoothstep(0.16, 0.62, t)
        };
        let blur_boost = (1.0 - tc).powf(1.4) * 6.0;
        let shadow_scale = (0.40 + 0.60 * tc) * glass_alpha;
        PopoverMorphFrame {
            rect,
            radius,
            glass_alpha,
            content_alpha,
            blur_boost,
            shadow_scale,
            is_settled: false,
        }
    } else {
        let has_anchor = anchor_rect.w > 4.0 && anchor_rect.h > 4.0;
        let (ax, ay, aw, ah) = if has_anchor {
            (
                anchor_rect.center_x(),
                anchor_rect.center_y(),
                anchor_rect.w,
                anchor_rect.h,
            )
        } else {
            (anchor_rect.x, anchor_rect.y, 34.0, 34.0)
        };
        let start_w = aw.clamp(28.0, (target.w * 0.34).max(28.0));
        let start_h = ah.clamp(28.0, (target.h * 0.24).max(28.0));
        let w = (start_w + (target.w - start_w) * u).max(16.0);
        let h = (start_h + (target.h - start_h) * u).max(16.0);
        let x0 = ax - start_w * 0.5;
        let y0 = ay - start_h * 0.5;
        let sign_y = if target.center_y() < ay { 1.0 } else { -1.0 };
        let elastic_kick = (1.0 - tc) * (1.0 - tc) * sign_y * 6.0;
        let x = x0 + (target.x - x0) * u;
        let y = y0 + (target.y - y0) * u + elastic_kick;
        let rect = RectF::new(x, y, w, h);
        let pill_r = w.min(h) * 0.5;
        let radius = pill_r + (target_radius - pill_r) * smoothstep(0.32, 0.90, tc);
        let glass_alpha = smoothstep(0.0, 0.16, t);
        let content_alpha = if is_closing {
            smoothstep(0.58, 0.92, t)
        } else {
            smoothstep(0.32, 0.76, t)
        };
        let blur_boost = (1.0 - tc).powf(1.5) * 8.0;
        let shadow_scale = (0.32 + 0.68 * tc) * glass_alpha;
        PopoverMorphFrame {
            rect,
            radius,
            glass_alpha,
            content_alpha,
            blur_boost,
            shadow_scale,
            is_settled: false,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq)]
pub struct CachedPlaylistSummary {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub subtitle: String,
    pub description: String,
    pub artwork_url: Option<String>,
    pub badge: Option<String>,
}

impl CachedPlaylistSummary {
    pub fn from_card(c: &MediaCardItem) -> Self {
        Self {
            id: c.id.clone(),
            kind: c.kind.clone(),
            title: c.title.clone(),
            subtitle: c.subtitle.clone(),
            description: c.description.clone(),
            artwork_url: c.artwork_url.clone(),
            badge: c.badge.clone(),
        }
    }

    pub fn to_card(&self) -> MediaCardItem {
        MediaCardItem {
            id: self.id.clone(),
            kind: self.kind.clone(),
            title: self.title.clone(),
            subtitle: self.subtitle.clone(),
            description: self.description.clone(),
            artwork_url: self.artwork_url.clone(),
            badge: self.badge.clone(),
            track_input: None,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq)]
pub struct CachedPlaylistDetail {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub subtitle: String,
    pub description: String,
    pub artwork_url: Option<String>,
    pub tracks: Vec<AgentTrackInput>,
    pub updated_unix_sec: u64,
    /// Apple Music `attributes.lastModifiedDate` observed for this library playlist when it was
    /// last synced. Used to skip refetching unchanged playlists during background sync.
    /// `#[serde(default)]` keeps legacy `playlists_cache_v1.json` files loading cleanly.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_modified_date: Option<String>,
}

/// Process-wide hand-off of Apple Music `lastModifiedDate` values captured by the background
/// playlist sync, consumed by `PlaylistDiskCache::upsert_detail` when the matching detail lands.
static NOTED_PLAYLIST_LAST_MODIFIED: once_cell::sync::Lazy<
    std::sync::Mutex<HashMap<String, String>>,
> = once_cell::sync::Lazy::new(|| std::sync::Mutex::new(HashMap::new()));

/// Records the remote `lastModifiedDate` of a playlist whose detail is about to be delivered via
/// `AsyncMsg::PlaylistBackgroundUpdated`, so the next cache upsert persists it.
pub(crate) fn note_playlist_last_modified(id: &str, ts: &str) {
    if id.is_empty() || ts.is_empty() {
        return;
    }
    let mut g = NOTED_PLAYLIST_LAST_MODIFIED
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    // Bounded: stale notes (backend switched before delivery) never grow without limit.
    if g.len() >= 512 && !g.contains_key(id) {
        g.clear();
    }
    g.insert(id.to_string(), ts.to_string());
}

fn take_noted_playlist_last_modified(id: &str) -> Option<String> {
    NOTED_PLAYLIST_LAST_MODIFIED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(id)
}

impl CachedPlaylistDetail {
    pub fn from_detail(d: &ContainerDetailData, now_unix: u64) -> Self {
        Self {
            id: d.id.clone(),
            kind: d.kind.clone(),
            title: d.title.clone(),
            subtitle: d.subtitle.clone(),
            description: d.description.clone(),
            artwork_url: d.artwork_url.clone(),
            tracks: d.tracks.clone(),
            updated_unix_sec: now_unix,
            last_modified_date: None,
        }
    }

    pub fn to_detail(&self) -> ContainerDetailData {
        ContainerDetailData {
            id: self.id.clone(),
            kind: self.kind.clone(),
            title: self.title.clone(),
            subtitle: self.subtitle.clone(),
            description: self.description.clone(),
            artwork_url: self.artwork_url.clone(),
            motion_video_url: None,
            tracks: self.tracks.clone(),
            related_albums: Vec::new(),
            release_sections: Vec::new(),
        }
    }
}

/// `Arc`-backed serde-transparent wrapper around `CachedPlaylistDetail` so cloning
/// `PlaylistDiskCache` for debounced async disk writes bumps at most 64 refcounts (<20 µs)
/// instead of deep-cloning tens of thousands of `AgentTrackInput`s on the UI thread, while
/// keeping `playlists_cache_v1.json` 100% backwards-compatible.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SharedPlaylistDetail(pub std::sync::Arc<CachedPlaylistDetail>);

impl std::ops::Deref for SharedPlaylistDetail {
    type Target = CachedPlaylistDetail;
    #[inline]
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl Serialize for SharedPlaylistDetail {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.as_ref().serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for SharedPlaylistDetail {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        CachedPlaylistDetail::deserialize(deserializer).map(|d| Self(std::sync::Arc::new(d)))
    }
}

pub const PLAYLIST_CACHE_SCHEMA_VERSION: u32 = 4;

/// Single source of truth for which sidebar / playlist cache `kind` values belong to a given
/// `PlaybackBackend`. The six cacheable backends form an exact partition of all `kind` strings,
/// while `ExternalSmtc` owns no sidebar playlists.
pub fn is_sidebar_playlist_kind_for_backend(kind: &str, backend: PlaybackBackend) -> bool {
    match backend {
        PlaybackBackend::AppleMusicNative | PlaybackBackend::AppleMusicWeb => {
            !kind.starts_with("ne-")
                && !kind.starts_with("qq-")
                && !kind.starts_with("kg-")
                && !kind.starts_with("bili-")
                && kind != bilibili_api::BILI_HIRES_KIND
                && !kind.eq_ignore_ascii_case("hires")
                && !kind.starts_with("sp-")
                && !kind.starts_with("local-")
                && !kind.starts_with("webdav-")
                && !kind.starts_with("subsonic-")
                && !kind.starts_with("cs-")
        }
        PlaybackBackend::NetEase => kind.starts_with("ne-"),
        PlaybackBackend::QQMusic => kind.starts_with("qq-"),
        PlaybackBackend::KuGou => kind.starts_with("kg-"),
        PlaybackBackend::Bilibili => {
            kind.starts_with("bili-")
                || kind == bilibili_api::BILI_HIRES_KIND
                || kind.eq_ignore_ascii_case("hires")
        }
        PlaybackBackend::Spotify => kind.starts_with("sp-"),
        PlaybackBackend::Local => {
            kind.starts_with("local-")
                || kind.starts_with("webdav-")
                || kind.starts_with("subsonic-")
        }
        PlaybackBackend::CustomSource => kind.starts_with("cs-"),
        PlaybackBackend::ExternalSmtc => false,
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq)]
pub struct PlaylistDiskCache {
    #[serde(default)]
    pub schema_version: u32,
    #[serde(default)]
    pub sidebar_by_backend: HashMap<String, Vec<CachedPlaylistSummary>>,
    /// Legacy v3 unpartitioned sidebar playlist list retained solely for backward-compatible
    /// deserialization of pre-v4 `playlists_cache_v1.json` files.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sidebar_playlists: Vec<CachedPlaylistSummary>,
    #[serde(default)]
    pub details: HashMap<String, SharedPlaylistDetail>,
    #[serde(default)]
    pub last_sync_unix_sec: u64,
}

impl PlaylistDiskCache {
    pub fn backend_key(backend: PlaybackBackend) -> Option<&'static str> {
        match backend {
            PlaybackBackend::AppleMusicNative | PlaybackBackend::AppleMusicWeb => {
                Some("apple_music")
            }
            PlaybackBackend::NetEase => Some("netease"),
            PlaybackBackend::QQMusic => Some("qqmusic"),
            PlaybackBackend::KuGou => Some("kugou"),
            PlaybackBackend::Local => Some("local"),
            PlaybackBackend::Bilibili => Some("bilibili"),
            PlaybackBackend::Spotify => Some("spotify"),
            PlaybackBackend::CustomSource => None,
            PlaybackBackend::ExternalSmtc => None,
        }
    }

    pub fn cache_path() -> Option<PathBuf> {
        AppSettings::config_paths()
            .into_iter()
            .next()
            .and_then(|p| p.parent().map(|dir| dir.join("playlists_cache_v1.json")))
    }

    pub fn load_from_path(path: &std::path::Path) -> Self {
        fs::read_to_string(path)
            .ok()
            .and_then(|txt| serde_json::from_str::<Self>(&txt).ok())
            .unwrap_or_default()
    }

    pub fn save_to_path(&self, path: &std::path::Path) {
        if let Ok(txt) = serde_json::to_string(self) {
            // Non-critical rebuildable cache: keep atomic tmp+rename without blocking `sync_all()`.
            AppSettings::write_file_atomically_ex(&path.to_path_buf(), &txt, false);
        }
    }

    pub fn load() -> Self {
        Self::cache_path()
            .map(|p| Self::load_from_path(&p))
            .unwrap_or_default()
    }

    pub fn upsert_detail(&mut self, detail: &ContainerDetailData, now_unix: u64) {
        // A freshly noted remote `lastModifiedDate` wins; otherwise keep the previous value. The
        // incoming detail is always at least as fresh as the previously recorded timestamp, so a
        // retained timestamp can only cause an extra (never a missed) refetch on the next sync.
        let prev_lmd = self
            .details
            .get(&detail.id)
            .and_then(|p| p.last_modified_date.clone());
        let mut entry = CachedPlaylistDetail::from_detail(detail, now_unix);
        entry.last_modified_date = take_noted_playlist_last_modified(&detail.id).or(prev_lmd);
        self.details.insert(
            detail.id.clone(),
            SharedPlaylistDetail(std::sync::Arc::new(entry)),
        );
        if self.details.len() > 64 {
            let mut ages: Vec<(String, u64)> = self
                .details
                .iter()
                .map(|(k, v)| (k.clone(), v.updated_unix_sec))
                .collect();
            ages.sort_by_key(|x| x.1);
            let drop_n = self.details.len() - 64;
            for (old_k, _) in ages.into_iter().take(drop_n) {
                self.details.remove(&old_k);
            }
        }
        self.schema_version = PLAYLIST_CACHE_SCHEMA_VERSION;
        self.last_sync_unix_sec = now_unix;
    }

    fn migrate_legacy_sidebar(&mut self) {
        if self.sidebar_playlists.is_empty() {
            return;
        }
        let legacy = std::mem::take(&mut self.sidebar_playlists);
        const PARTITIONED_BACKENDS: [PlaybackBackend; 6] = [
            PlaybackBackend::AppleMusicNative,
            PlaybackBackend::NetEase,
            PlaybackBackend::QQMusic,
            PlaybackBackend::Local,
            PlaybackBackend::Bilibili,
            PlaybackBackend::Spotify,
        ];
        for backend in PARTITIONED_BACKENDS {
            let Some(key) = Self::backend_key(backend) else {
                continue;
            };
            if self.sidebar_by_backend.contains_key(key) {
                continue;
            }
            let matched: Vec<CachedPlaylistSummary> = legacy
                .iter()
                .filter(|p| is_sidebar_playlist_kind_for_backend(&p.kind, backend))
                .cloned()
                .collect();
            if !matched.is_empty() {
                self.sidebar_by_backend.insert(key.to_string(), matched);
            }
        }
    }

    pub fn upsert_sidebar_for(
        &mut self,
        backend: PlaybackBackend,
        pls: &[MediaCardItem],
        now_unix: u64,
    ) {
        let Some(key) = Self::backend_key(backend) else {
            return;
        };
        self.migrate_legacy_sidebar();
        let filtered: Vec<CachedPlaylistSummary> = pls
            .iter()
            .filter(|c| is_sidebar_playlist_kind_for_backend(&c.kind, backend))
            .map(CachedPlaylistSummary::from_card)
            .collect();
        self.sidebar_by_backend.insert(key.to_string(), filtered);
        self.schema_version = PLAYLIST_CACHE_SCHEMA_VERSION;
        self.last_sync_unix_sec = now_unix;
    }

    pub fn sidebar_for(&self, backend: PlaybackBackend) -> Vec<MediaCardItem> {
        let Some(key) = Self::backend_key(backend) else {
            return Vec::new();
        };
        let source = self
            .sidebar_by_backend
            .get(key)
            .map(Vec::as_slice)
            .unwrap_or(self.sidebar_playlists.as_slice());
        source
            .iter()
            .filter(|p| is_sidebar_playlist_kind_for_backend(&p.kind, backend))
            .map(CachedPlaylistSummary::to_card)
            .collect()
    }

    pub fn clear_sidebar_for(&mut self, backend: PlaybackBackend) {
        let Some(key) = Self::backend_key(backend) else {
            return;
        };
        self.migrate_legacy_sidebar();
        self.sidebar_by_backend.remove(key);
    }

    pub fn clear_for_backend(&mut self, backend: PlaybackBackend) {
        self.clear_sidebar_for(backend);
        if Self::backend_key(backend).is_some() {
            self.details
                .retain(|_, v| !is_sidebar_playlist_kind_for_backend(&v.kind, backend));
            self.schema_version = PLAYLIST_CACHE_SCHEMA_VERSION;
        }
    }
}

pub const PLAY_HISTORY_SCHEMA_VERSION: u32 = 1;
pub const PLAY_HISTORY_MAX_PER_BACKEND: usize = 300;
/// Minimum active playback seconds before recording/scrobbling a track into listening history.
pub const PLAY_HISTORY_REPORT_MIN_SEC: f64 = 15.0;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PlayHistoryDiskStore {
    pub schema_version: u32,
    pub by_backend: HashMap<String, Vec<PlayHistoryEntry>>,
}

impl PlayHistoryDiskStore {
    pub fn cache_path() -> Option<PathBuf> {
        AppSettings::config_paths()
            .into_iter()
            .next()
            .and_then(|p| p.parent().map(|dir| dir.join("play_history.json")))
    }

    pub fn load_from_path(path: &std::path::Path) -> Self {
        fs::read_to_string(path)
            .ok()
            .and_then(|txt| serde_json::from_str::<Self>(&txt).ok())
            .unwrap_or_default()
    }

    pub fn save_to_path(&self, path: &std::path::Path) {
        if let Ok(txt) = serde_json::to_string(self) {
            // Non-critical rebuildable cache: keep atomic tmp+rename without blocking `sync_all()`.
            AppSettings::write_file_atomically_ex(&path.to_path_buf(), &txt, false);
        }
    }

    pub fn load() -> Self {
        Self::cache_path()
            .map(|p| Self::load_from_path(&p))
            .unwrap_or_default()
    }

    pub fn entries_for(&self, backend: PlaybackBackend) -> &[PlayHistoryEntry] {
        self.by_backend
            .get(backend.mode_tag())
            .map(|v| v.as_slice())
            .unwrap_or(&[])
    }

    pub fn record_play(
        &mut self,
        backend: PlaybackBackend,
        track: AgentTrackInput,
        now_unix: u64,
        progress_sec: Option<f64>,
    ) {
        if track.name.trim().is_empty() && track.id.trim().is_empty() {
            return;
        }
        let key = backend.mode_tag().to_string();
        let list = self.by_backend.entry(key).or_default();
        let incoming_id = track.id.trim().to_string();
        let incoming_norm = (
            backends::normalize_match_text(&track.name),
            backends::normalize_match_text(&track.artist_name),
        );
        let existing_pos = list.iter().position(|e| {
            if !incoming_id.is_empty() && !e.track.id.trim().is_empty() {
                e.track.id.trim() == incoming_id
            } else {
                backends::normalize_match_text(&e.track.name) == incoming_norm.0
                    && backends::normalize_match_text(&e.track.artist_name) == incoming_norm.1
            }
        });
        let prev_count = existing_pos
            .and_then(|idx| list.remove(idx).play_count)
            .unwrap_or(0);
        let mut entry = PlayHistoryEntry::from_track(track, now_unix);
        entry.play_count = Some(prev_count.saturating_add(1));
        entry.progress_sec = progress_sec;
        list.insert(0, entry);
        if list.len() > PLAY_HISTORY_MAX_PER_BACKEND {
            list.truncate(PLAY_HISTORY_MAX_PER_BACKEND);
        }
        self.schema_version = PLAY_HISTORY_SCHEMA_VERSION;
    }

    pub fn clear_backend(&mut self, backend: PlaybackBackend) {
        self.by_backend.remove(backend.mode_tag());
    }
}

#[derive(Clone, Debug)]
pub(in crate::app_ui) struct ActivePlaySession {
    pub(in crate::app_ui) backend: PlaybackBackend,
    pub(in crate::app_ui) track_key: String,
    pub(in crate::app_ui) track: AgentTrackInput,
    pub(in crate::app_ui) accumulated_sec: f64,
    pub(in crate::app_ui) last_pos_sec: f64,
    pub(in crate::app_ui) last_tick: Instant,
    pub(in crate::app_ui) reported_local: bool,
    pub(in crate::app_ui) reported_cloud: bool,
    pub(in crate::app_ui) source_kind: Option<String>,
    pub(in crate::app_ui) source_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlaylistDiffKind {
    KeptOrMoved { old_idx: usize, new_idx: usize },
    Added { new_idx: usize },
    Removed { old_idx: usize },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaylistDiffEntry {
    pub track_key: String,
    pub kind: PlaylistDiffKind,
}

#[derive(Clone, Debug)]
pub struct PlaylistDiffAnimState {
    pub container_id: String,
    pub started_at: Instant,
    pub duration_sec: f32,
    pub old_tracks: Vec<AgentTrackInput>,
    pub new_tracks: Vec<AgentTrackInput>,
    pub entries: Vec<PlaylistDiffEntry>,
    pub bake_slots: HashMap<usize, usize>,
}

pub(in crate::app_ui) fn track_diff_base_key(t: &AgentTrackInput) -> String {
    if !t.id.trim().is_empty() {
        format!("id:{}", t.id.trim())
    } else if !t.effective_adam_id().is_empty() {
        format!("aid:{}", t.effective_adam_id())
    } else {
        format!(
            "meta:{}|{}|{}",
            t.name.trim(),
            t.artist_name.trim(),
            t.album_name.trim()
        )
    }
}

pub(in crate::app_ui) fn make_unique_diff_keys(tracks: &[AgentTrackInput]) -> Vec<String> {
    let mut counts: HashMap<String, usize> = HashMap::new();
    tracks
        .iter()
        .map(|t| {
            let base = track_diff_base_key(t);
            let occ = counts.entry(base.clone()).or_insert(0);
            *occ += 1;
            format!("{base}#{occ}")
        })
        .collect()
}

pub fn compute_playlist_diff(
    old_tracks: &[AgentTrackInput],
    new_tracks: &[AgentTrackInput],
) -> Option<Vec<PlaylistDiffEntry>> {
    let old_keys = make_unique_diff_keys(old_tracks);
    let new_keys = make_unique_diff_keys(new_tracks);
    if old_keys == new_keys {
        return None;
    }
    let old_pos: HashMap<&str, usize> = old_keys
        .iter()
        .enumerate()
        .map(|(i, k)| (k.as_str(), i))
        .collect();
    let new_pos: HashMap<&str, usize> = new_keys
        .iter()
        .enumerate()
        .map(|(i, k)| (k.as_str(), i))
        .collect();

    let mut entries = Vec::with_capacity(old_keys.len() + new_keys.len());
    for (old_idx, key) in old_keys.iter().enumerate() {
        if !new_pos.contains_key(key.as_str()) {
            entries.push(PlaylistDiffEntry {
                track_key: key.clone(),
                kind: PlaylistDiffKind::Removed { old_idx },
            });
        }
    }
    for (new_idx, key) in new_keys.iter().enumerate() {
        if let Some(&old_idx) = old_pos.get(key.as_str()) {
            entries.push(PlaylistDiffEntry {
                track_key: key.clone(),
                kind: PlaylistDiffKind::KeptOrMoved { old_idx, new_idx },
            });
        } else {
            entries.push(PlaylistDiffEntry {
                track_key: key.clone(),
                kind: PlaylistDiffKind::Added { new_idx },
            });
        }
    }
    Some(entries)
}

pub fn clip_hit_regions_below_topbar(regions: &mut Vec<HitRegion>, min_y: f32) {
    regions.retain_mut(|hr| {
        if hr.rect.bottom() <= min_y {
            return false;
        }
        if hr.rect.y < min_y {
            let new_h = hr.rect.bottom() - min_y;
            if new_h <= 1.0 {
                return false;
            }
            hr.rect = RectF::new(hr.rect.x, min_y, hr.rect.w, new_h);
        }
        true
    });
}

pub(in crate::app_ui) fn current_unix_sec() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// RAII guard for active background page-load requests. Guarantees the counter always
/// returns to `0` on completion, error, empty result, or cancellation so idle CPU hits 0%.
pub(in crate::app_ui) struct InFlightGuard {
    pub(in crate::app_ui) counter: std::sync::Arc<std::sync::atomic::AtomicU32>,
    pub(in crate::app_ui) wake_hwnd: usize,
}

impl InFlightGuard {
    pub(in crate::app_ui) fn acquire(counter: &std::sync::Arc<std::sync::atomic::AtomicU32>, wake_hwnd: usize) -> Self {
        counter.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        Self {
            counter: counter.clone(),
            wake_hwnd,
        }
    }
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        self.counter
            .fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
        AppUi::post_ui_wake(self.wake_hwnd);
    }
}

#[cfg(test)]
mod playlist_cache_lmd_tests {
    use super::*;

    #[test]
    fn legacy_cached_playlist_detail_json_without_last_modified_loads() {
        let legacy = r#"{
            "schema_version": 3,
            "sidebar_playlists": [],
            "details": {
                "p.legacy": {
                    "id": "p.legacy",
                    "kind": "library-playlists",
                    "title": "Legacy",
                    "subtitle": "",
                    "description": "",
                    "artwork_url": null,
                    "tracks": [],
                    "updated_unix_sec": 42
                }
            },
            "last_sync_unix_sec": 42
        }"#;
        let cache: PlaylistDiskCache = serde_json::from_str(legacy).expect("legacy cache parses");
        let det = cache.details.get("p.legacy").expect("legacy detail present");
        assert_eq!(det.title, "Legacy");
        assert_eq!(det.updated_unix_sec, 42);
        assert_eq!(det.last_modified_date, None);

        // Round-trip: absent value is not serialized, present value survives.
        let txt = serde_json::to_string(&cache).expect("serialize");
        assert!(!txt.contains("last_modified_date"));
        let mut d2 = (**det).clone();
        d2.last_modified_date = Some("2026-01-02T03:04:05Z".to_string());
        let back: CachedPlaylistDetail =
            serde_json::from_str(&serde_json::to_string(&d2).unwrap()).unwrap();
        assert_eq!(back.last_modified_date.as_deref(), Some("2026-01-02T03:04:05Z"));
    }

    #[test]
    fn upsert_detail_persists_noted_last_modified_and_retains_previous() {
        let id = "p.lmd-upsert-test";
        let detail = CachedPlaylistDetail {
            id: id.to_string(),
            kind: "library-playlists".to_string(),
            tracks: vec![AgentTrackInput::default()],
            ..Default::default()
        }
        .to_detail();
        let mut cache = PlaylistDiskCache::default();
        cache.upsert_detail(&detail, 1);
        assert_eq!(cache.details[id].last_modified_date, None);

        note_playlist_last_modified(id, "2026-05-05T00:00:00Z");
        cache.upsert_detail(&detail, 2);
        assert_eq!(
            cache.details[id].last_modified_date.as_deref(),
            Some("2026-05-05T00:00:00Z")
        );

        // Note consumed; a later (user-opened) refresh keeps the recorded timestamp.
        cache.upsert_detail(&detail, 3);
        assert_eq!(
            cache.details[id].last_modified_date.as_deref(),
            Some("2026-05-05T00:00:00Z")
        );
        assert_eq!(cache.details[id].updated_unix_sec, 3);
    }

    #[test]
    fn playlist_disk_cache_partitions_backends_and_heals_legacy_v3_poisoning() {
        let legacy_bili_poisoned = r#"{
            "schema_version": 3,
            "sidebar_playlists": [
                {"id": "toview", "kind": "bili-toview", "title": "稍后再看", "subtitle": "B 站", "description": "", "artwork_url": null, "badge": null},
                {"id": "history", "kind": "bili-history", "title": "观看历史", "subtitle": "B 站", "description": "", "artwork_url": null, "badge": null},
                {"id": "fav-1", "kind": "bili-fav", "title": "我的音乐收藏夹", "subtitle": "B 站", "description": "", "artwork_url": null, "badge": null},
                {"id": "hires-1", "kind": "bili-hires", "title": "Hi-Res 精选", "subtitle": "B 站", "description": "", "artwork_url": null, "badge": null}
            ],
            "details": {},
            "last_sync_unix_sec": 100
        }"#;
        let mut cache: PlaylistDiskCache =
            serde_json::from_str(legacy_bili_poisoned).expect("legacy v3 cache parses");

        assert!(cache.sidebar_for(PlaybackBackend::NetEase).is_empty());
        assert!(cache.sidebar_for(PlaybackBackend::QQMusic).is_empty());
        assert!(cache.sidebar_for(PlaybackBackend::AppleMusicNative).is_empty());
        assert!(cache.sidebar_for(PlaybackBackend::AppleMusicWeb).is_empty());
        assert!(cache.sidebar_for(PlaybackBackend::Spotify).is_empty());
        assert!(cache.sidebar_for(PlaybackBackend::Local).is_empty());
        assert!(cache.sidebar_for(PlaybackBackend::ExternalSmtc).is_empty());
        assert_eq!(cache.sidebar_for(PlaybackBackend::Bilibili).len(), 4);

        let mk_card = |id: &str, kind: &str, title: &str| MediaCardItem {
            id: id.to_string(),
            kind: kind.to_string(),
            title: title.to_string(),
            subtitle: String::new(),
            description: String::new(),
            artwork_url: None,
            badge: None,
            track_input: None,
        };

        // Writing NetEase migrates legacy Bilibili entries into their own bucket, clears legacy
        // unkeyed `sidebar_playlists`, and rejects foreign kinds from the NetEase bucket.
        cache.upsert_sidebar_for(
            PlaybackBackend::NetEase,
            &[
                mk_card("ne-1", "ne-playlist", "我喜欢的音乐"),
                mk_card("fav-rogue", "bili-fav", "不应混入网易云"),
            ],
            200,
        );
        assert_eq!(cache.schema_version, PLAYLIST_CACHE_SCHEMA_VERSION);
        assert!(cache.sidebar_playlists.is_empty());
        let ne_cards = cache.sidebar_for(PlaybackBackend::NetEase);
        assert_eq!(ne_cards.len(), 1);
        assert_eq!(ne_cards[0].id, "ne-1");
        assert_eq!(cache.sidebar_for(PlaybackBackend::Bilibili).len(), 4);

        let serialized = serde_json::to_string(&cache).expect("serialize v4 cache");
        assert!(
            !serialized.contains("\"sidebar_playlists\""),
            "clean v4 cache must omit empty legacy sidebar_playlists field"
        );

        // Apple Music Native & Web share the apple_music partition; ExternalSmtc never stores.
        cache.upsert_sidebar_for(
            PlaybackBackend::AppleMusicNative,
            &[mk_card("p.am1", "library-playlists", "AM 歌单")],
            201,
        );
        assert_eq!(cache.sidebar_for(PlaybackBackend::AppleMusicWeb).len(), 1);
        cache.upsert_sidebar_for(
            PlaybackBackend::ExternalSmtc,
            &[mk_card("p.ext", "library-playlists", "Should Ignore")],
            202,
        );
        assert!(cache.sidebar_for(PlaybackBackend::ExternalSmtc).is_empty());

        // Clearing Bilibili removes only Bilibili's partition and leaves NetEase / AM untouched.
        cache.clear_sidebar_for(PlaybackBackend::Bilibili);
        assert!(cache.sidebar_for(PlaybackBackend::Bilibili).is_empty());
        assert_eq!(cache.sidebar_for(PlaybackBackend::NetEase).len(), 1);
        assert_eq!(cache.sidebar_for(PlaybackBackend::AppleMusicNative).len(), 1);
    }
}
