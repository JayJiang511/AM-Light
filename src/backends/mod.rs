pub mod adapters;
pub mod traits;

pub use adapters::{
    backend_by_id, backend_for, backend_id_for_key, backend_key_for_id, intern_plugin_backend_id,
    register_plugin_backend, registered_plugin_backends, resolve_stream_across_handles,
    resolve_stream_with_fallback, unregister_plugin_backend, unregister_plugin_backend_by_key,
    BackendHandle, DynamicBackendStore,
};
pub use traits::{
    BackendAuthInput, BackendAuthStatus, BackendFetchContext, BoxFuture, MusicBackend,
    PlatformSearchResult, StreamResolveRequest, TrackRecord, TransportControlRequest,
};
use crate::am_agent::AgentTrackInput;
use crate::am_api::{EditorialItem, EditorialShelf, EditorialShelfKind};
use crate::theme::Color;
use serde::{Deserialize, Serialize};

/// Three-state playback repeat mode shared across UI and all playback backends.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum RepeatMode {
    #[default]
    Off,
    All,
    One,
}

impl RepeatMode {
    #[inline]
    pub const fn cycle(self) -> Self {
        match self {
            Self::Off => Self::All,
            Self::All => Self::One,
            Self::One => Self::Off,
        }
    }

    #[inline]
    pub const fn to_u8(self) -> u8 {
        match self {
            Self::Off => 0,
            Self::All => 1,
            Self::One => 2,
        }
    }

    #[inline]
    pub const fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::All,
            2 => Self::One,
            _ => Self::Off,
        }
    }

    #[inline]
    pub const fn is_active(self) -> bool {
        !matches!(self, Self::Off)
    }

    #[inline]
    pub const fn is_one(self) -> bool {
        matches!(self, Self::One)
    }

    #[inline]
    pub const fn is_all(self) -> bool {
        matches!(self, Self::All)
    }

    #[inline]
    pub const fn amp_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::All => "all",
            Self::One => "one",
        }
    }

    #[inline]
    pub fn from_amp_str(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "off" | "none" | "disabled" => Some(Self::Off),
            "all" => Some(Self::All),
            "one" => Some(Self::One),
            _ => None,
        }
    }

    /// MusicKit JS v3 `repeatMode`: `0` = none, `1` = one, `2` = all.
    #[inline]
    pub const fn musickit_code(self) -> u8 {
        match self {
            Self::Off => 0,
            Self::One => 1,
            Self::All => 2,
        }
    }

    #[inline]
    pub const fn from_musickit_code(v: i64) -> Option<Self> {
        match v {
            0 => Some(Self::Off),
            1 => Some(Self::One),
            2 => Some(Self::All),
            _ => None,
        }
    }
}

/// Picks a pseudo-random starting index in `0..len` for container/playlist shuffle playback.
pub fn random_start_index(len: usize) -> usize {
    if len <= 1 {
        return 0;
    }
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let seq = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let state = (std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos() as u64)
        .wrapping_add(seq.wrapping_mul(0x9E37_79B9_7F4A_7C15))
        .wrapping_mul(6_364_136_223_846_793_005)
        .wrapping_add(1_442_695_040_888_963_407)
        ^ ((len as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15));
    ((state >> 32) % (len as u64)) as usize
}

/// Live-shuffles `queue` in place without interrupting the currently playing track at `cur_idx`:
/// saves the original unshuffled order into `original_queue` (if empty), moves the current track
/// to index `0`, and Fisher-Yates shuffles all remaining tracks into `1..`, returning the new
/// active index (`0`).
pub fn hot_enable_shuffle<T: Clone>(
    queue: &mut Vec<T>,
    original_queue: &mut Vec<T>,
    cur_idx: usize,
    seed: u64,
) -> usize {
    if queue.len() <= 1 {
        if original_queue.is_empty() && !queue.is_empty() {
            *original_queue = queue.clone();
        }
        return cur_idx.min(queue.len().saturating_sub(1));
    }
    if original_queue.is_empty() {
        *original_queue = queue.clone();
    }
    let clamped = cur_idx.min(queue.len() - 1);
    if clamped != 0 {
        queue.swap(0, clamped);
    }
    let mut s = if seed == 0 {
        0x9e37_79b9_7f4a_7c15
    } else {
        seed
    };
    let tail_len = queue.len() - 1;
    if tail_len >= 2 {
        for i in (2..queue.len()).rev() {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            let j = 1 + ((s as usize) % i);
            queue.swap(i, j);
        }
    }
    0
}

/// Restores `original_queue` into `queue` when disabling shuffle live while playing, locating the
/// currently playing track via `is_same` so playback continues uninterrupted from its original index.
pub fn hot_disable_shuffle<T: Clone, F: Fn(&T, &T) -> bool>(
    queue: &mut Vec<T>,
    original_queue: &mut Vec<T>,
    cur_idx: usize,
    is_same: F,
) -> usize {
    if original_queue.is_empty() {
        return cur_idx.min(queue.len().saturating_sub(1));
    }
    let current = queue.get(cur_idx).cloned();
    let restored = std::mem::take(original_queue);
    *queue = restored;
    if let Some(cur) = current {
        if let Some(pos) = queue.iter().position(|item| is_same(item, &cur)) {
            return pos;
        }
    }
    cur_idx.min(queue.len().saturating_sub(1))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum PlaybackBackend {
    /// Apple Music 原生内置播放服务 (`AMPLibraryAgent`) / 官方桌面端
    #[default]
    AppleMusicNative,
    /// 网页版 Apple Music (不推荐：内置 Edge 后台零渲染引擎 MusicKit JS / Widevine，音质上限 AAC 256kbps)
    AppleMusicWeb,
    /// 网易云音乐 (原生 MediaFoundation + WASAPI 直出播放，支持扫码登录与 YRC 逐字歌词)
    NetEase,
    /// QQ 音乐 (原生 MediaFoundation + WASAPI 直出播放，支持巅峰榜/电台与 Cookie 高音质)
    QQMusic,
    /// 酷狗音乐 (原生流媒体直出播放，支持排行榜/歌单/电台、扫码登录与 KRC 逐字歌词)
    KuGou,
    /// 本地硬盘与 NAS 曲库 (SMB / WebDAV / Subsonic / Navidrome，原生 MediaFoundation + WASAPI 直出)
    Local,
    /// B 站纯音频流播放 (仅拉取 DASH 音频轨，支持音乐区推荐、ASMR/播客、观看历史与多 P 合集)
    Bilibili,
    /// Spotify 原生曲库与轻量 Widevine 音频引擎 (纯 Rust Pathfinder/spclient + 后台音频解码)
    Spotify,
    /// 自定义 JS 音源 (沙箱 QuickJS 引擎，兼容洛雪音源 / MusicFree 插件，支持原生播放与歌曲下载)
    CustomSource,
    /// 通用外置播放器接管 (Windows SMTC：兼容任意桌面/网页播放器 + 歌词与可视化)
    ExternalSmtc,
}

impl PlaybackBackend {
    pub const ALL: [PlaybackBackend; 10] = [
        PlaybackBackend::AppleMusicNative,
        PlaybackBackend::AppleMusicWeb,
        PlaybackBackend::NetEase,
        PlaybackBackend::QQMusic,
        PlaybackBackend::KuGou,
        PlaybackBackend::Local,
        PlaybackBackend::Bilibili,
        PlaybackBackend::Spotify,
        PlaybackBackend::CustomSource,
        PlaybackBackend::ExternalSmtc,
    ];

    pub fn short_label(self) -> &'static str {
        match self {
            Self::AppleMusicNative => "Apple Music 原生",
            Self::AppleMusicWeb => "AM 网页 (不推荐)",
            Self::NetEase => "网易云音乐",
            Self::QQMusic => "QQ 音乐",
            Self::KuGou => "酷狗音乐",
            Self::Local => "本地与 NAS",
            Self::Bilibili => "B 站音频",
            Self::Spotify => "Spotify",
            Self::CustomSource => "自定义音源",
            Self::ExternalSmtc => "外置 SMTC",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::AppleMusicNative => "Apple Music",
            Self::AppleMusicWeb => "Apple Music 网页版 (不推荐)",
            Self::NetEase => "网易云音乐",
            Self::QQMusic => "QQ 音乐",
            Self::KuGou => "酷狗音乐",
            Self::Local => "本地与 NAS",
            Self::Bilibili => "B 站音频",
            Self::Spotify => "Spotify",
            Self::CustomSource => "自定义音源",
            Self::ExternalSmtc => "外置媒体接管",
        }
    }

    pub fn mode_tag(self) -> &'static str {
        match self {
            Self::AppleMusicNative => "agent",
            Self::AppleMusicWeb => "web-am",
            Self::NetEase => "netease",
            Self::QQMusic => "qqmusic",
            Self::KuGou => "kugou",
            Self::Local => "local",
            Self::Bilibili => "bilibili",
            Self::Spotify => "spotify",
            Self::CustomSource => "custom-source",
            Self::ExternalSmtc => "smtc",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::AppleMusicNative => "通过本机 Apple Music 后台服务播放 Hi-Res / 无损 ALAC，主页与资料库同步官方目录",
            Self::AppleMusicWeb => "不推荐：通过内置 Edge 后台零渲染引擎（MusicKit JS / Widevine）播放，音质上限为 AAC 256kbps 且依赖浏览器进程；建议优先使用 Apple Music 原生无损后端",
            Self::NetEase => "原生流媒体解码直出，主页/发现/电台/搜索全面切换为网易云曲库，支持内置扫码登录与 YRC 逐字歌词",
            Self::QQMusic => "原生流媒体解码直出，主页/发现/电台/搜索全面切换为 QQ 音乐巅峰榜与歌单，支持扫码登录与 Cookie 解锁高音质",
            Self::KuGou => "原生流媒体解码直出，主页/发现/电台/搜索切换为酷狗音乐榜单与歌单，支持内置扫码登录、Cookie 凭证与 KRC 逐字歌词",
            Self::Local => "播放本机硬盘、SMB 共享 (\\\\nas\\share)、WebDAV 与 Subsonic/Navidrome 曲库，原生 MediaFoundation + WASAPI 直出",
            Self::Bilibili => "仅提取纯音频流播放（不下载视频画面），支持音乐区推荐、ASMR/播客、观看历史同步、多 P 合集与无损 FLAC",
            Self::Spotify => "纯 Rust Pathfinder/spclient 曲库与轻量 Widevine 音频引擎，支持主页推荐、最近播放、歌词同步与完整播放控制",
            Self::CustomSource => "在沙箱 QuickJS 引擎中运行在线或本地 .js 音源（兼容洛雪 LX / MusicFree），原生 WASAPI 播放并支持歌曲下载",
            Self::ExternalSmtc => "只读/控制当前系统正在播放的任意音乐软件（Spotify / 客户端 / 浏览器），专注歌词与音频可视化",
        }
    }

    pub fn accent_color(self) -> Color {
        match self {
            Self::AppleMusicNative | Self::AppleMusicWeb => Color::rgba(250, 45, 72, 1.0),
            Self::NetEase => Color::rgba(236, 65, 65, 1.0),
            Self::QQMusic => Color::rgba(34, 197, 94, 1.0),
            Self::KuGou => Color::rgba(12, 143, 255, 1.0),
            Self::Local => Color::rgba(20, 184, 166, 1.0),
            Self::Bilibili => Color::rgba(251, 114, 153, 1.0),
            Self::Spotify => Color::rgba(29, 185, 84, 1.0),
            Self::CustomSource => Color::rgba(139, 92, 246, 1.0),
            Self::ExternalSmtc => Color::rgba(56, 189, 248, 1.0),
        }
    }

    pub fn is_apple_music(self) -> bool {
        matches!(self, Self::AppleMusicNative | Self::AppleMusicWeb)
    }

    pub fn uses_native_stream_player(self) -> bool {
        matches!(
            self,
            Self::NetEase
                | Self::QQMusic
                | Self::KuGou
                | Self::Local
                | Self::Bilibili
                | Self::CustomSource
        )
    }

    pub fn supports_motion_artwork(self) -> bool {
        self.is_apple_music()
    }

    pub fn search_placeholder(self) -> &'static str {
        match self {
            Self::AppleMusicNative | Self::AppleMusicWeb => "搜索 Apple Music",
            Self::NetEase => "搜索网易云歌曲、专辑、歌单",
            Self::QQMusic => "搜索 QQ 音乐歌曲、专辑、歌单",
            Self::KuGou => "搜索酷狗音乐歌曲、专辑、歌单、歌手",
            Self::Local => "搜索本地与 NAS 歌曲、专辑、艺人、目录",
            Self::Bilibili => "搜索 B 站音频，或粘贴 BV 号 / b23.tv / 收藏夹 / UP 主链接",
            Self::Spotify => "搜索 Spotify 歌曲、专辑、艺人，或粘贴 Spotify 链接",
            Self::CustomSource => "搜索自定义音源歌曲、艺人、专辑",
            Self::ExternalSmtc => "搜索曲库（切换对应后端播放）",
        }
    }

    pub fn home_heading(self) -> &'static str {
        match self {
            Self::AppleMusicNative | Self::AppleMusicWeb => "主页",
            Self::NetEase => "网易云 · 发现主页",
            Self::QQMusic => "QQ 音乐 · 推荐主页",
            Self::KuGou => "酷狗音乐 · 推荐主页",
            Self::Local => "本地与 NAS 音乐库",
            Self::Bilibili => "B 站音频 · 音乐与电台",
            Self::Spotify => "Spotify · 主页",
            Self::CustomSource => "自定义音源与下载",
            Self::ExternalSmtc => "主页",
        }
    }

    pub fn browse_heading(self) -> &'static str {
        match self {
            Self::AppleMusicNative | Self::AppleMusicWeb => "新发现",
            Self::NetEase => "新碟与热歌广场",
            Self::QQMusic => "新碟首发与广场",
            Self::KuGou => "新碟上架与榜单广场",
            Self::Local => "目录与网络源",
            Self::Bilibili => "新发现",
            Self::Spotify => "Spotify · 发现与新发行",
            Self::CustomSource => "自定义音源管理",
            Self::ExternalSmtc => "新发现",
        }
    }

    pub fn radio_heading(self) -> &'static str {
        match self {
            Self::AppleMusicNative | Self::AppleMusicWeb => "广播",
            Self::NetEase => "私人 FM 与电台",
            Self::QQMusic => "QQ 音乐电台",
            Self::KuGou => "酷狗音乐电台",
            Self::Local => "本地随机漫游",
            Self::Bilibili => "B 站声音电台",
            Self::Spotify => "Spotify · 随心听",
            Self::CustomSource => "自定义音源",
            Self::ExternalSmtc => "广播",
        }
    }

    pub const fn to_u8(self) -> u8 {
        match self {
            Self::AppleMusicNative => 0,
            Self::AppleMusicWeb => 1,
            Self::NetEase => 2,
            Self::QQMusic => 3,
            Self::ExternalSmtc => 4,
            Self::Local => 5,
            Self::Bilibili => 6,
            Self::Spotify => 7,
            Self::CustomSource => 8,
            Self::KuGou => 9,
        }
    }

    pub const fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::AppleMusicWeb,
            2 => Self::NetEase,
            3 => Self::QQMusic,
            4 => Self::ExternalSmtc,
            5 => Self::Local,
            6 => Self::Bilibili,
            7 => Self::Spotify,
            8 => Self::CustomSource,
            9 => Self::KuGou,
            _ => Self::AppleMusicNative,
        }
    }

    pub fn next_backend(self) -> Self {
        match self {
            Self::AppleMusicNative => Self::AppleMusicWeb,
            Self::AppleMusicWeb => Self::NetEase,
            Self::NetEase => Self::QQMusic,
            Self::QQMusic => Self::KuGou,
            Self::KuGou => Self::Local,
            Self::Local => Self::Bilibili,
            Self::Bilibili => Self::Spotify,
            Self::Spotify => Self::CustomSource,
            Self::CustomSource => Self::ExternalSmtc,
            Self::ExternalSmtc => Self::AppleMusicNative,
        }
    }

    pub const fn capabilities(self) -> &'static BackendCapabilities {
        const CAPS_APPLE_MUSIC_NATIVE: BackendCapabilities = BackendCapabilities {
            has_cloud_history: false,
            has_top_rank: false,
            has_scrobble_report: false,
            has_daily_recs: false,
            has_personal_fm: false,
            supports_guest_browse: true,
            supports_playlist_write: true,
            supports_like_track: false,
            supports_artist_tabs: true,
            supports_user_albums: true,
            supports_user_artists: true,
            supports_quality_select: false,
        };
        const CAPS_APPLE_MUSIC_WEB: BackendCapabilities = CAPS_APPLE_MUSIC_NATIVE;
        const CAPS_NETEASE: BackendCapabilities = BackendCapabilities {
            has_cloud_history: true,
            has_top_rank: true,
            has_scrobble_report: true,
            has_daily_recs: true,
            has_personal_fm: true,
            supports_guest_browse: true,
            supports_playlist_write: true,
            supports_like_track: true,
            supports_artist_tabs: true,
            supports_user_albums: true,
            supports_user_artists: true,
            supports_quality_select: true,
        };
        const CAPS_QQ_MUSIC: BackendCapabilities = BackendCapabilities {
            has_cloud_history: true,
            has_top_rank: false,
            has_scrobble_report: false,
            has_daily_recs: true,
            has_personal_fm: true,
            supports_guest_browse: true,
            supports_playlist_write: true,
            supports_like_track: true,
            supports_artist_tabs: true,
            supports_user_albums: false,
            supports_user_artists: true,
            supports_quality_select: true,
        };
        const CAPS_KUGOU: BackendCapabilities = BackendCapabilities {
            has_cloud_history: true,
            has_top_rank: false,
            has_scrobble_report: false,
            has_daily_recs: true,
            has_personal_fm: false,
            supports_guest_browse: true,
            supports_playlist_write: true,
            supports_like_track: true,
            supports_artist_tabs: true,
            supports_user_albums: false,
            supports_user_artists: true,
            supports_quality_select: true,
        };
        const CAPS_LOCAL: BackendCapabilities = BackendCapabilities {
            has_cloud_history: false,
            has_top_rank: false,
            has_scrobble_report: false,
            has_daily_recs: false,
            has_personal_fm: false,
            supports_guest_browse: true,
            supports_playlist_write: false,
            supports_like_track: false,
            supports_artist_tabs: true,
            supports_user_albums: true,
            supports_user_artists: true,
            supports_quality_select: false,
        };
        const CAPS_BILIBILI: BackendCapabilities = BackendCapabilities {
            has_cloud_history: true,
            has_top_rank: false,
            has_scrobble_report: true,
            has_daily_recs: true,
            has_personal_fm: false,
            supports_guest_browse: true,
            supports_playlist_write: true,
            supports_like_track: false,
            supports_artist_tabs: true,
            supports_user_albums: false,
            supports_user_artists: true,
            supports_quality_select: true,
        };
        const CAPS_SPOTIFY: BackendCapabilities = BackendCapabilities {
            has_cloud_history: true,
            has_top_rank: true,
            has_scrobble_report: false,
            has_daily_recs: true,
            has_personal_fm: false,
            supports_guest_browse: true,
            supports_playlist_write: true,
            supports_like_track: true,
            supports_artist_tabs: true,
            supports_user_albums: true,
            supports_user_artists: true,
            supports_quality_select: true,
        };
        const CAPS_CUSTOM_SOURCE: BackendCapabilities = BackendCapabilities {
            has_cloud_history: false,
            has_top_rank: false,
            has_scrobble_report: false,
            has_daily_recs: false,
            has_personal_fm: false,
            supports_guest_browse: true,
            supports_playlist_write: false,
            supports_like_track: false,
            supports_artist_tabs: false,
            supports_user_albums: false,
            supports_user_artists: false,
            supports_quality_select: true,
        };
        const CAPS_EXTERNAL_SMTC: BackendCapabilities = BackendCapabilities {
            has_cloud_history: false,
            has_top_rank: false,
            has_scrobble_report: false,
            has_daily_recs: false,
            has_personal_fm: false,
            supports_guest_browse: false,
            supports_playlist_write: false,
            supports_like_track: false,
            supports_artist_tabs: false,
            supports_user_albums: false,
            supports_user_artists: false,
            supports_quality_select: false,
        };

        match self {
            Self::AppleMusicNative => &CAPS_APPLE_MUSIC_NATIVE,
            Self::AppleMusicWeb => &CAPS_APPLE_MUSIC_WEB,
            Self::NetEase => &CAPS_NETEASE,
            Self::QQMusic => &CAPS_QQ_MUSIC,
            Self::KuGou => &CAPS_KUGOU,
            Self::Local => &CAPS_LOCAL,
            Self::Bilibili => &CAPS_BILIBILI,
            Self::Spotify => &CAPS_SPOTIFY,
            Self::CustomSource => &CAPS_CUSTOM_SOURCE,
            Self::ExternalSmtc => &CAPS_EXTERNAL_SMTC,
        }
    }
}

/// Open 16-bit backend identifier spanning the 9 built-in backends (`0..=8`) and dynamically
/// interned third-party plugin backends (`9..=u16::MAX`).
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, Default,
)]
#[repr(transparent)]
pub struct BackendId(pub u16);

const _: () = assert!(std::mem::size_of::<BackendId>() == 2);

impl BackendId {
    pub const APPLE_MUSIC_NATIVE: Self = Self(0);
    pub const APPLE_MUSIC_WEB: Self = Self(1);
    pub const NETEASE: Self = Self(2);
    pub const QQ_MUSIC: Self = Self(3);
    pub const EXTERNAL_SMTC: Self = Self(4);
    pub const LOCAL: Self = Self(5);
    pub const BILIBILI: Self = Self(6);
    pub const SPOTIFY: Self = Self(7);
    pub const CUSTOM_SOURCE: Self = Self(8);
    pub const KUGOU: Self = Self(9);

    pub const FIRST_DYNAMIC_ID: u16 = 10;

    #[inline]
    pub const fn from_builtin(b: PlaybackBackend) -> Self {
        Self(b.to_u8() as u16)
    }

    #[inline]
    pub const fn as_builtin(self) -> Option<PlaybackBackend> {
        match self.0 {
            0 => Some(PlaybackBackend::AppleMusicNative),
            1 => Some(PlaybackBackend::AppleMusicWeb),
            2 => Some(PlaybackBackend::NetEase),
            3 => Some(PlaybackBackend::QQMusic),
            4 => Some(PlaybackBackend::ExternalSmtc),
            5 => Some(PlaybackBackend::Local),
            6 => Some(PlaybackBackend::Bilibili),
            7 => Some(PlaybackBackend::Spotify),
            8 => Some(PlaybackBackend::CustomSource),
            9 => Some(PlaybackBackend::KuGou),
            _ => None,
        }
    }

    #[inline]
    pub const fn is_builtin(self) -> bool {
        self.0 < Self::FIRST_DYNAMIC_ID
    }

    #[inline]
    pub const fn is_plugin(self) -> bool {
        self.0 >= Self::FIRST_DYNAMIC_ID
    }

    #[inline]
    pub const fn raw(self) -> u16 {
        self.0
    }
}

impl From<PlaybackBackend> for BackendId {
    #[inline]
    fn from(b: PlaybackBackend) -> Self {
        Self::from_builtin(b)
    }
}

impl std::fmt::Display for BackendId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.as_builtin() {
            Some(b) => f.write_str(b.mode_tag()),
            None => write!(f, "plugin:{}", self.0),
        }
    }
}

/// Capability matrix describing what catalog, history, library, and write actions a backend supports.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackendCapabilities {
    pub has_cloud_history: bool,
    pub has_top_rank: bool,
    pub has_scrobble_report: bool,
    pub has_daily_recs: bool,
    pub has_personal_fm: bool,
    pub supports_guest_browse: bool,
    pub supports_playlist_write: bool,
    pub supports_like_track: bool,
    pub supports_artist_tabs: bool,
    pub supports_user_albums: bool,
    pub supports_user_artists: bool,
    pub supports_quality_select: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum NetEaseQuality {
    Standard,
    #[default]
    ExHigh,
    Lossless,
    HiRes,
}

impl NetEaseQuality {
    pub const ALL: [NetEaseQuality; 4] = [
        NetEaseQuality::Standard,
        NetEaseQuality::ExHigh,
        NetEaseQuality::Lossless,
        NetEaseQuality::HiRes,
    ];

    pub fn api_level(self) -> &'static str {
        match self {
            Self::Standard => "standard",
            Self::ExHigh => "exhigh",
            Self::Lossless => "lossless",
            Self::HiRes => "hires",
        }
    }

    pub fn bitrate_param(self) -> u32 {
        match self {
            Self::Standard => 128_000,
            Self::ExHigh => 320_000,
            Self::Lossless => 999_000,
            Self::HiRes => 1_999_000,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Standard => "标准 128k",
            Self::ExHigh => "极高 320k",
            Self::Lossless => "无损 FLAC",
            Self::HiRes => "Hi-Res 无损",
        }
    }

    /// Ordered downgrade ladder so VIP/Hi-Res tracks degrade gracefully without jumping to 30s trials.
    pub fn fallback_chain(self) -> &'static [NetEaseQuality] {
        match self {
            Self::HiRes => &[Self::HiRes, Self::Lossless, Self::ExHigh, Self::Standard],
            Self::Lossless => &[Self::Lossless, Self::ExHigh, Self::Standard],
            Self::ExHigh => &[Self::ExHigh, Self::Standard],
            Self::Standard => &[Self::Standard],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum QQQuality {
    M4a,
    Mp3_128,
    #[default]
    Mp3_320,
    Flac,
    HiRes,
}

impl QQQuality {
    pub const ALL: [QQQuality; 5] = [
        QQQuality::M4a,
        QQQuality::Mp3_128,
        QQQuality::Mp3_320,
        QQQuality::Flac,
        QQQuality::HiRes,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::M4a => "M4A 标准",
            Self::Mp3_128 => "MP3 128k",
            Self::Mp3_320 => "HQ 320k",
            Self::Flac => "SQ 无损 FLAC",
            Self::HiRes => "Hi-Res 无损",
        }
    }

    /// Ordered plaintext fallback chain `(prefix, ext, label, nominal_kbps)` so VIP-gated qualities degrade smoothly.
    /// Strictly plaintext streams only (never encrypted QMC `.mflac`/`.mgg`). Includes `RS02` trial as final fallback.
    pub fn fallback_chain(self) -> &'static [(&'static str, &'static str, &'static str, u32)] {
        match self {
            Self::HiRes => &[
                ("AI00", "flac", "臻品母带 FLAC", 2304),
                ("Q000", "flac", "Hi-Res FLAC", 1920),
                ("F000", "flac", "SQ 无损 FLAC", 960),
                ("M800", "mp3", "HQ 320k MP3", 320),
                ("O800", "ogg", "HQ 320k OGG", 320),
                ("C600", "m4a", "M4A 192k", 192),
                ("O600", "ogg", "标准 192k OGG", 192),
                ("M500", "mp3", "标准 128k MP3", 128),
                ("C400", "m4a", "M4A 96k", 96),
                ("RS02", "mp3", "试听 128k MP3", 128),
            ],
            Self::Flac => &[
                ("F000", "flac", "SQ 无损 FLAC", 960),
                ("M800", "mp3", "HQ 320k MP3", 320),
                ("O800", "ogg", "HQ 320k OGG", 320),
                ("C600", "m4a", "M4A 192k", 192),
                ("O600", "ogg", "标准 192k OGG", 192),
                ("M500", "mp3", "标准 128k MP3", 128),
                ("C400", "m4a", "M4A 96k", 96),
                ("RS02", "mp3", "试听 128k MP3", 128),
            ],
            Self::Mp3_320 => &[
                ("M800", "mp3", "HQ 320k MP3", 320),
                ("O800", "ogg", "HQ 320k OGG", 320),
                ("C600", "m4a", "M4A 192k", 192),
                ("O600", "ogg", "标准 192k OGG", 192),
                ("M500", "mp3", "标准 128k MP3", 128),
                ("C400", "m4a", "M4A 96k", 96),
                ("RS02", "mp3", "试听 128k MP3", 128),
            ],
            Self::Mp3_128 => &[
                ("M500", "mp3", "标准 128k MP3", 128),
                ("C600", "m4a", "M4A 192k", 192),
                ("O600", "ogg", "标准 192k OGG", 192),
                ("C400", "m4a", "M4A 96k", 96),
                ("RS02", "mp3", "试听 128k MP3", 128),
            ],
            Self::M4a => &[
                ("C600", "m4a", "M4A 192k", 192),
                ("C400", "m4a", "M4A 96k", 96),
                ("M500", "mp3", "标准 128k MP3", 128),
                ("O600", "ogg", "标准 192k OGG", 192),
                ("RS02", "mp3", "试听 128k MP3", 128),
            ],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum KuGouQuality {
    Mp3_128,
    #[default]
    Mp3_320,
    Flac,
    HiRes,
}

impl KuGouQuality {
    pub const ALL: [KuGouQuality; 4] = [
        KuGouQuality::Mp3_128,
        KuGouQuality::Mp3_320,
        KuGouQuality::Flac,
        KuGouQuality::HiRes,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Mp3_128 => "标准 128k",
            Self::Mp3_320 => "HQ 320k",
            Self::Flac => "SQ 无损 FLAC",
            Self::HiRes => "Hi-Res 无损",
        }
    }

    /// Ordered downgrade ladder `(api_quality_code, label, nominal_kbps)` for plaintext `/v5/url` streams.
    pub fn fallback_chain(self) -> &'static [(&'static str, &'static str, u32)] {
        match self {
            Self::HiRes => &[
                ("high", "Hi-Res 无损", 1920),
                ("flac", "SQ 无损 FLAC", 960),
                ("320", "HQ 320k MP3", 320),
                ("128", "标准 128k MP3", 128),
            ],
            Self::Flac => &[
                ("flac", "SQ 无损 FLAC", 960),
                ("320", "HQ 320k MP3", 320),
                ("128", "标准 128k MP3", 128),
            ],
            Self::Mp3_320 => &[
                ("320", "HQ 320k MP3", 320),
                ("128", "标准 128k MP3", 128),
            ],
            Self::Mp3_128 => &[("128", "标准 128k MP3", 128)],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum SpotifyQuality {
    Standard128,
    #[default]
    High256,
}

impl SpotifyQuality {
    pub const ALL: [SpotifyQuality; 2] = [SpotifyQuality::Standard128, SpotifyQuality::High256];

    pub fn label(self) -> &'static str {
        match self {
            Self::Standard128 => "标准 128k AAC",
            Self::High256 => "高音质 256k AAC",
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            Self::Standard128 => "128k",
            Self::High256 => "256k",
        }
    }

    pub fn bitrate_kbps(self) -> u32 {
        match self {
            Self::Standard128 => 128,
            Self::High256 => 256,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum BilibiliCdnPref {
    #[default]
    Auto,
    Ali,
    Tencent,
    Huawei,
    Akamai,
}

impl BilibiliCdnPref {
    pub const ALL: [BilibiliCdnPref; 5] = [
        BilibiliCdnPref::Auto,
        BilibiliCdnPref::Ali,
        BilibiliCdnPref::Tencent,
        BilibiliCdnPref::Huawei,
        BilibiliCdnPref::Akamai,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "自动优选",
            Self::Ali => "阿里云 UPOS",
            Self::Tencent => "腾讯云 UPOS",
            Self::Huawei => "华为云 UPOS",
            Self::Akamai => "海外 Akamai",
        }
    }

    pub fn host_keywords(self) -> &'static [&'static str] {
        match self {
            Self::Auto => &[],
            Self::Ali => &["mirrorali", "upos-sz-mirrorali", "ali"],
            Self::Tencent => &["mirrorcos", "upos-sz-mirrorcos", "cos"],
            Self::Huawei => &["mirrorhw", "upos-sz-mirrorhw", "hw"],
            Self::Akamai => &["akamaized", "akamai"],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum BilibiliQuality {
    Low64k,
    Standard132k,
    #[default]
    High192k,
    HiResFlac,
}

impl BilibiliQuality {
    pub const ALL: [BilibiliQuality; 4] = [
        BilibiliQuality::Low64k,
        BilibiliQuality::Standard132k,
        BilibiliQuality::High192k,
        BilibiliQuality::HiResFlac,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Low64k => "省流 64k",
            Self::Standard132k => "标准 132k",
            Self::High192k => "极高 192k",
            Self::HiResFlac => "无损 FLAC · 杜比",
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            Self::Low64k => "省流",
            Self::Standard132k => "标准",
            Self::High192k => "极高",
            Self::HiResFlac => "无损",
        }
    }

    pub fn preferred_dash_id(self) -> u32 {
        match self {
            Self::Low64k => 30216,
            Self::Standard132k => 30232,
            Self::High192k => 30280,
            Self::HiResFlac => 30251,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum LocalSourceKind {
    #[default]
    LocalFolder,
    SmbShare,
    WebDav,
    Subsonic,
}

impl LocalSourceKind {
    pub const ALL: [LocalSourceKind; 4] = [
        LocalSourceKind::LocalFolder,
        LocalSourceKind::SmbShare,
        LocalSourceKind::WebDav,
        LocalSourceKind::Subsonic,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::LocalFolder => "本地文件夹",
            Self::SmbShare => "SMB 共享",
            Self::WebDav => "WebDAV",
            Self::Subsonic => "Subsonic / Navidrome",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LocalNasSource {
    pub id: String,
    pub name: String,
    pub kind: LocalSourceKind,
    pub path_or_url: String,
    pub username: String,
    pub password: String,
    pub enabled: bool,
    pub recursive: bool,
}

/// Resolved direct-playable audio stream metadata returned by NetEase / QQ Music / Local & NAS / Bilibili resolvers.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ResolvedAudioStream {
    pub url: String,
    pub referer: String,
    pub cookie: Option<String>,
    pub file_ext: String,
    pub quality_label: String,
    pub nominal_bitrate_kbps: u32,
    pub is_trial: bool,
    #[serde(default)]
    pub codec: String,
    #[serde(default)]
    pub extra_headers: Vec<(String, String)>,
    #[serde(default)]
    pub fallback_urls: Vec<String>,
    #[serde(default)]
    pub local_path: Option<String>,
    #[serde(default)]
    pub use_range_stream: bool,
    #[serde(default)]
    pub loudness_lufs: Option<f32>,
    #[serde(default)]
    pub gain_db: Option<f32>,
    #[serde(default)]
    pub peak: Option<f32>,
    #[serde(default)]
    pub expires_at_unix: Option<u64>,
    #[serde(default)]
    pub trial_start_ms: Option<u64>,
    #[serde(default)]
    pub trial_end_ms: Option<u64>,
}

// ============================================================================
// Unified Multi-Platform Catalog, Home, Detail & Listening History DTOs
// ============================================================================

/// Canonical media card shared across Apple Music, NetEase, QQ Music, Bilibili, Spotify, and Local.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PlatformCard {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub subtitle: String,
    pub description: String,
    pub artwork_url: Option<String>,
    pub badge: Option<String>,
    pub track_input: Option<AgentTrackInput>,
    pub play_count: Option<u64>,
    pub item_count: Option<u32>,
    pub motion_video_url: Option<String>,
    pub motion_tall_video_url: Option<String>,
}

impl PlatformCard {
    pub fn from_editorial_item(it: EditorialItem) -> Self {
        let kind = if !it.play_kind.is_empty() {
            it.play_kind
        } else {
            it.kind
        };
        let artwork_url = (!it.artwork_url.is_empty()).then_some(it.artwork_url);
        let badge = (!it.badge.is_empty()).then_some(it.badge);
        let track_input = matches!(
            kind.as_str(),
            "songs"
                | "ne-song"
                | "qq-song"
                | "kg-song"
                | "local-song"
                | "bili-song"
                | "sp-song"
                | "sp-track"
        )
        .then(|| AgentTrackInput {
            id: it.id.clone(),
            catalog_id: None,
            kind: Some(kind.clone()),
            name: it.title.clone(),
            artist_name: it.subtitle.clone(),
            album_name: String::new(),
            duration_sec: 0.0,
            artwork_url: artwork_url.clone(),
            audio_traits: Vec::new(),
        });
        Self {
            id: it.id,
            kind,
            title: it.title,
            subtitle: it.subtitle,
            description: String::new(),
            artwork_url,
            badge,
            track_input,
            play_count: None,
            item_count: None,
            motion_video_url: it.motion_video_url,
            motion_tall_video_url: it.motion_tall_video_url,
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
            motion_video_url: self.motion_video_url.clone(),
            motion_tall_video_url: self.motion_tall_video_url.clone(),
            storefront: String::new(),
        }
    }
}

/// Categorized discography / collection tab inside artist, UP space, or container detail pages.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PlatformReleaseSection {
    pub key: String,
    pub title: String,
    pub items: Vec<PlatformCard>,
}

/// Visual layout hint for unified Home / Browse / Radio shelves.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum HomeSectionLayout {
    HomeTopPicks,
    NewFeatureHero,
    HeroFlowcase,
    TrackGrid,
    #[default]
    SquareShelf,
    RadioStationRow,
    /// Circular avatar row (artists / UP creators / followed channels).
    CircularArtists,
    /// Numbered track rows with optional play-count / rank score badge.
    RankedTracks,
    /// Compact 2-column quick entry cards (Daily Rec / Personal FM / Watch Later / Liked).
    QuickActionGrid,
}

impl From<EditorialShelfKind> for HomeSectionLayout {
    fn from(kind: EditorialShelfKind) -> Self {
        match kind {
            EditorialShelfKind::HomeTopPicks => Self::HomeTopPicks,
            EditorialShelfKind::NewFeatureHero => Self::NewFeatureHero,
            EditorialShelfKind::HeroFlowcase => Self::HeroFlowcase,
            EditorialShelfKind::TrackGrid => Self::TrackGrid,
            EditorialShelfKind::SquareShelf => Self::SquareShelf,
            EditorialShelfKind::RadioStationRow => Self::RadioStationRow,
        }
    }
}

impl HomeSectionLayout {
    pub fn to_editorial_kind(self) -> EditorialShelfKind {
        match self {
            Self::HomeTopPicks => EditorialShelfKind::HomeTopPicks,
            Self::NewFeatureHero => EditorialShelfKind::NewFeatureHero,
            Self::HeroFlowcase => EditorialShelfKind::HeroFlowcase,
            Self::TrackGrid | Self::RankedTracks => EditorialShelfKind::TrackGrid,
            Self::SquareShelf | Self::CircularArtists | Self::QuickActionGrid => {
                EditorialShelfKind::SquareShelf
            }
            Self::RadioStationRow => EditorialShelfKind::RadioStationRow,
        }
    }
}

/// Canonical sidebar Library tab target referenced by interactive shelf headers (`标题 ›`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum LibraryTabKind {
    #[default]
    RecentHistory,
    Playlists,
    Albums,
    Artists,
    Songs,
    ForYou,
}

/// Click target when a user activates a Home / Browse shelf header (`标题 ›`).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum ShelfMoreTarget {
    #[default]
    None,
    /// Toggle showing all items of this shelf inline without leaving Home/Browse.
    ExpandInline,
    /// Navigate directly to a container detail page (e.g. Daily Rec, Toplist, History, Category).
    OpenContainer {
        kind: String,
        id: String,
        title: String,
    },
    /// Jump to a Library tab (e.g. RecentHistory, Artists, Albums, Songs, Playlists, ForYou).
    OpenRoute(LibraryTabKind),
}

/// Unified typed Home / Browse / Radio section carrying full cards AND full track inputs.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct HomeSection {
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub layout: HomeSectionLayout,
    pub items: Vec<PlatformCard>,
    pub tracks: Vec<AgentTrackInput>,
    pub more: ShelfMoreTarget,
}

impl HomeSection {
    pub fn from_editorial_shelf(shelf: EditorialShelf) -> Self {
        let layout = HomeSectionLayout::from(shelf.kind);
        let items: Vec<PlatformCard> = shelf
            .items
            .into_iter()
            .map(PlatformCard::from_editorial_item)
            .collect();
        let tracks: Vec<AgentTrackInput> = if matches!(layout, HomeSectionLayout::TrackGrid) {
            items.iter().filter_map(|c| c.track_input.clone()).collect()
        } else {
            Vec::new()
        };
        let more = if items.len() > 6
            && matches!(
                layout,
                HomeSectionLayout::SquareShelf
                    | HomeSectionLayout::TrackGrid
                    | HomeSectionLayout::CircularArtists
            ) {
            ShelfMoreTarget::ExpandInline
        } else {
            ShelfMoreTarget::None
        };
        Self {
            id: shelf.title.clone(),
            title: shelf.title,
            subtitle: shelf.subtitle,
            layout,
            items,
            tracks,
            more,
        }
    }

    pub fn to_editorial_shelf(&self) -> EditorialShelf {
        let items: Vec<EditorialItem> = if !self.items.is_empty() {
            self.items.iter().map(PlatformCard::to_editorial_item).collect()
        } else {
            self.tracks
                .iter()
                .map(|t| EditorialItem {
                    id: t.id.clone(),
                    kind: t.kind.clone().unwrap_or_else(|| "songs".to_string()),
                    play_kind: t.kind.clone().unwrap_or_else(|| "songs".to_string()),
                    title: t.name.clone(),
                    subtitle: t.artist_name.clone(),
                    badge: String::new(),
                    artwork_url: t.artwork_url.clone().unwrap_or_default(),
                    motion_video_url: None,
                    motion_tall_video_url: None,
                    storefront: String::new(),
                })
                .collect()
        };
        EditorialShelf {
            title: self.title.clone(),
            subtitle: self.subtitle.clone(),
            kind: self.layout.to_editorial_kind(),
            items,
        }
    }
}

/// Unified Home + Browse payload returned by platform catalog backends.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct HomePageData {
    pub home_sections: Vec<HomeSection>,
    pub browse_sections: Vec<HomeSection>,
    pub albums: Vec<PlatformCard>,
    pub playlists: Vec<PlatformCard>,
    pub songs: Vec<AgentTrackInput>,
}

/// Active tab inside the unified Listening History / Recent Play view (`PageRoute::LibRecent`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum PlayHistoryTab {
    #[default]
    RecentTracks,
    RecentContainers,
    TopWeek,
    TopAllTime,
}

impl PlayHistoryTab {
    pub const ALL: [PlayHistoryTab; 4] = [
        PlayHistoryTab::RecentTracks,
        PlayHistoryTab::RecentContainers,
        PlayHistoryTab::TopWeek,
        PlayHistoryTab::TopAllTime,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::RecentTracks => "最近播放",
            Self::RecentContainers => "最近歌单与专辑",
            Self::TopWeek => "本周听歌排行",
            Self::TopAllTime => "所有时间排行",
        }
    }
}

/// Ranking window for platform play-count leaderboards (e.g. NetEase `user/record`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum PlayRecordPeriod {
    #[default]
    Week,
    AllTime,
}

/// Single listening-history or play-ranking entry shared across all platforms and local history.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PlayHistoryEntry {
    pub track: AgentTrackInput,
    /// Unix timestamp in seconds when last played (if known).
    pub played_at_unix: Option<u64>,
    /// Optional millisecond precision Unix timestamp (NetEase / Spotify).
    pub played_at_ms: Option<i64>,
    /// Resume position in seconds (e.g. Bilibili watch history progress).
    pub progress_sec: Option<f64>,
    /// Cumulative play count (e.g. NetEase `user/record` / local play counter).
    pub play_count: Option<u64>,
    /// Normalized relative rank score `0.0..=100.0` (e.g. NetEase play ranking bar).
    pub score: Option<f32>,
    /// Optional human-readable recommendation or play-history reason.
    pub reason: Option<String>,
    /// Optional compact right-side badge (e.g. "播放 18 次", "看到 04:12", "3 分钟前").
    pub subtitle_badge: Option<String>,
    /// Optional playback source container (`kind`, `id`, `title`).
    pub context_kind: Option<String>,
    pub context_id: Option<String>,
    pub context_title: Option<String>,
}

impl PlayHistoryEntry {
    pub fn from_track(track: AgentTrackInput, played_at_unix: u64) -> Self {
        Self {
            track,
            played_at_unix: Some(played_at_unix),
            played_at_ms: Some((played_at_unix as i64).saturating_mul(1000)),
            play_count: Some(1),
            ..Default::default()
        }
    }

    /// Best-available sort timestamp in milliseconds (0 when unknown).
    pub fn effective_played_at_ms(&self) -> i64 {
        if let Some(ms) = self.played_at_ms {
            if ms > 0 {
                return ms;
            }
        }
        self.played_at_unix
            .map(|s| (s as i64).saturating_mul(1000))
            .unwrap_or(0)
    }
}

/// Unified listening-history payload returned by cloud backends and merged with local play history.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PlayHistoryBundle {
    pub recent_tracks: Vec<PlayHistoryEntry>,
    pub recent_containers: Vec<PlatformCard>,
    pub top_week: Vec<PlayHistoryEntry>,
    pub top_all_time: Vec<PlayHistoryEntry>,
    pub supports_cloud_history: bool,
    pub supports_top_rank: bool,
    pub note: Option<String>,
}

/// Event emitted asynchronously off the UI thread when a track crosses play-report threshold / EOF.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PlayReportEvent {
    pub backend: PlaybackBackend,
    pub track: AgentTrackInput,
    pub played_sec: f64,
    pub duration_sec: f64,
    pub source_kind: Option<String>,
    pub source_id: Option<String>,
    pub completed: bool,
}

/// Unified detail payload for playlists, albums, artists, UP spaces, multi-P videos, and charts.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PlatformDetail {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub subtitle: String,
    pub description: String,
    pub artwork_url: Option<String>,
    pub motion_video_url: Option<String>,
    pub tracks: Vec<AgentTrackInput>,
    pub related_cards: Vec<PlatformCard>,
    pub release_sections: Vec<PlatformReleaseSection>,
    pub creator_name: Option<String>,
    pub creator_id: Option<String>,
    pub creator_kind: Option<String>,
    pub extra_tags: Vec<String>,
    pub initial_track_index: Option<usize>,
    pub total_track_count: Option<usize>,
    pub is_subscribed: Option<bool>,
}

/// Merges cloud and local play-history entries, deduplicating by track ID (or normalized title+artist)
/// while keeping the most recent timestamp and richest metadata, sorted newest-first.
pub fn merge_play_history_entries(
    cloud: Vec<PlayHistoryEntry>,
    local: &[PlayHistoryEntry],
    max_entries: usize,
) -> Vec<PlayHistoryEntry> {
    fn entry_key(e: &PlayHistoryEntry) -> String {
        let id = e.track.id.trim();
        if !id.is_empty() {
            format!("id:{id}")
        } else {
            format!(
                "meta:{}:{}",
                normalize_match_text(&e.track.name),
                normalize_match_text(&e.track.artist_name)
            )
        }
    }

    let cap = max_entries.max(1);
    let mut merged: Vec<(String, PlayHistoryEntry)> =
        Vec::with_capacity((cloud.len() + local.len()).min(cap));

    for incoming in cloud.into_iter().chain(local.iter().cloned()) {
        if incoming.track.name.trim().is_empty() && incoming.track.id.trim().is_empty() {
            continue;
        }
        let key = entry_key(&incoming);
        if let Some((_, existing)) = merged.iter_mut().find(|(k, _)| *k == key) {
            let inc_ts = incoming.effective_played_at_ms();
            let cur_ts = existing.effective_played_at_ms();
            if inc_ts > cur_ts {
                existing.played_at_unix = incoming.played_at_unix.or(existing.played_at_unix);
                existing.played_at_ms = Some(inc_ts);
            }
            if existing.track.artwork_url.is_none() {
                existing.track.artwork_url = incoming.track.artwork_url;
            }
            if existing.track.duration_sec <= 0.0 && incoming.track.duration_sec > 0.0 {
                existing.track.duration_sec = incoming.track.duration_sec;
            }
            if existing.progress_sec.is_none() {
                existing.progress_sec = incoming.progress_sec;
            }
            if existing.play_count.is_none() {
                existing.play_count = incoming.play_count;
            } else if let (Some(a), Some(b)) = (existing.play_count, incoming.play_count) {
                existing.play_count = Some(a.max(b));
            }
            if existing.score.is_none() {
                existing.score = incoming.score;
            }
            if existing.reason.is_none() {
                existing.reason = incoming.reason;
            }
            if existing.subtitle_badge.is_none() {
                existing.subtitle_badge = incoming.subtitle_badge;
            }
            if existing.context_id.is_none() {
                existing.context_kind = incoming.context_kind;
                existing.context_id = incoming.context_id;
                existing.context_title = incoming.context_title;
            }
        } else {
            merged.push((key, incoming));
        }
    }

    merged.sort_by(|(_, a), (_, b)| {
        b.effective_played_at_ms()
            .cmp(&a.effective_played_at_ms())
    });
    merged.truncate(cap);
    merged.into_iter().map(|(_, e)| e).collect()
}

#[derive(Clone, Debug, Default)]
pub struct NetEaseQrState {
    pub unikey: String,
    pub qr_url: String,
    /// Flattened `(width, modules_bool)` rendered natively via Direct2D rectangles!
    pub qr_width: usize,
    pub qr_modules: Vec<bool>,
    pub status_code: i64, // 800 expired, 801 waiting, 802 scanned, 803 logged in
    pub status_text: String,
}

#[derive(Clone, Debug, Default)]
pub struct WebAmStatus {
    pub running: bool,
    pub ready: bool,
    pub authorized: bool,
    pub window_visible: bool,
    pub zero_render_background: bool,
    pub storefront: String,
    pub status_text: String,
}

/// Bitmask flags representing distinguishing release/edition qualifiers across track and album names.
pub const EDITION_TAG_LIVE: u32 = 1 << 0;
pub const EDITION_TAG_VEVO: u32 = 1 << 1;
pub const EDITION_TAG_ACOUSTIC: u32 = 1 << 2;
pub const EDITION_TAG_UNPLUGGED: u32 = 1 << 3;
pub const EDITION_TAG_DELUXE: u32 = 1 << 4;
pub const EDITION_TAG_EDITION: u32 = 1 << 5;
pub const EDITION_TAG_REMIX: u32 = 1 << 6;
pub const EDITION_TAG_SESSION: u32 = 1 << 7;
pub const EDITION_TAG_CONCERT: u32 = 1 << 8;
pub const EDITION_TAG_TOUR: u32 = 1 << 9;
pub const EDITION_TAG_INSTRUMENTAL: u32 = 1 << 10;
pub const EDITION_TAG_KARAOKE: u32 = 1 << 11;
pub const EDITION_TAG_SOUNDTRACK: u32 = 1 << 12;
pub const EDITION_TAG_OST: u32 = 1 << 13;
pub const EDITION_TAG_DEMO: u32 = 1 << 14;
pub const EDITION_TAG_EP: u32 = 1 << 15;
pub const EDITION_TAG_SINGLE: u32 = 1 << 16;

#[inline]
fn fold_fullwidth_char(ch: char) -> char {
    match ch {
        '\u{3000}' => ' ',
        '\u{FF01}'..='\u{FF5E}' => char::from_u32(ch as u32 - 0xFEE0).unwrap_or(ch),
        _ => ch,
    }
}

/// Normalizes a title or album name for strict edition-preserving comparison:
/// - Folds fullwidth ASCII and ideographic space to ASCII
/// - Case-folds Unicode letters
/// - Normalizes apostrophes/quotes (omitting apostrophes so `Don't` == `Don’t`) and treats
///   punctuation/brackets/dashes as single-space token separators WITHOUT stripping words inside
///   `(...)` / `[...]` / `（...）` / `【...】` or `- EP` / `- Single` suffixes.
pub fn normalize_edition_preserving_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut pending_space = false;

    for ch in raw.chars() {
        let folded = fold_fullwidth_char(ch);
        if matches!(
            folded,
            '\'' | '\u{2018}' | '\u{2019}' | '\u{2032}' | '\u{02BC}' | '`'
        ) {
            continue;
        }
        for lc in folded.to_lowercase() {
            if lc.is_alphanumeric() {
                if pending_space && !out.is_empty() {
                    out.push(' ');
                }
                pending_space = false;
                out.push(lc);
            } else {
                pending_space = true;
            }
        }
    }

    if out.is_empty() {
        raw.trim().to_lowercase()
    } else {
        out
    }
}

/// Extracts a bitmask of distinguishing edition/release qualifiers (`live`, `vevo`, `acoustic`,
/// `unplugged`, `deluxe`, `edition`, `remix`/`remixed`, `session`/`sessions`, `concert`, `tour`,
/// `instrumental`, `karaoke`, `soundtrack`, `ost`, `demo`, `ep`, `single`, and CJK equivalents).
///
/// ASCII qualifiers are matched on ASCII-alphanumeric word boundaries (preventing false hits on
/// `"alive"`, `"deep"`, `"ghost"`, `"demon"`, etc., while still extracting `"live"` from `"Live版"`).
pub fn edition_tag_mask(raw: &str) -> u32 {
    let mut mask = 0u32;
    let mut ascii_tok = String::new();
    let flush_ascii = |tok: &mut String, mask: &mut u32| {
        if tok.is_empty() {
            return;
        }
        match tok.as_str() {
            "live" => *mask |= EDITION_TAG_LIVE,
            "vevo" => *mask |= EDITION_TAG_VEVO,
            "acoustic" => *mask |= EDITION_TAG_ACOUSTIC,
            "unplugged" => *mask |= EDITION_TAG_UNPLUGGED,
            "deluxe" => *mask |= EDITION_TAG_DELUXE,
            "edition" => *mask |= EDITION_TAG_EDITION,
            "remix" | "remixed" | "remixes" => *mask |= EDITION_TAG_REMIX,
            "session" | "sessions" => *mask |= EDITION_TAG_SESSION,
            "concert" => *mask |= EDITION_TAG_CONCERT,
            "tour" => *mask |= EDITION_TAG_TOUR,
            "instrumental" => *mask |= EDITION_TAG_INSTRUMENTAL,
            "karaoke" => *mask |= EDITION_TAG_KARAOKE,
            "soundtrack" => *mask |= EDITION_TAG_SOUNDTRACK,
            "ost" => *mask |= EDITION_TAG_OST,
            "demo" => *mask |= EDITION_TAG_DEMO,
            "ep" => *mask |= EDITION_TAG_EP,
            "single" => *mask |= EDITION_TAG_SINGLE,
            _ => {}
        }
        tok.clear();
    };

    for ch in raw.chars() {
        let folded = fold_fullwidth_char(ch);
        if folded.is_ascii_alphanumeric() {
            ascii_tok.push(folded.to_ascii_lowercase());
        } else {
            flush_ascii(&mut ascii_tok, &mut mask);
        }
    }
    flush_ascii(&mut ascii_tok, &mut mask);

    if raw.contains("现场") || raw.contains("現場") {
        mask |= EDITION_TAG_LIVE;
    }
    if raw.contains("演唱会") || raw.contains("演唱會") {
        mask |= EDITION_TAG_CONCERT;
    }
    if raw.contains("不插电") || raw.contains("不插電") {
        mask |= EDITION_TAG_UNPLUGGED;
    }
    if raw.contains("伴奏") || raw.contains("纯音乐") || raw.contains("純音樂") {
        mask |= EDITION_TAG_INSTRUMENTAL;
    }
    if raw.contains("豪华版") || raw.contains("豪華版") {
        mask |= EDITION_TAG_DELUXE;
    }
    mask
}

fn has_ascii_word(raw: &str, target_lower: &str) -> bool {
    let mut tok = String::new();
    for ch in raw.chars() {
        let folded = fold_fullwidth_char(ch);
        if folded.is_ascii_alphanumeric() {
            tok.push(folded.to_ascii_lowercase());
        } else if !tok.is_empty() {
            if tok == target_lower {
                return true;
            }
            tok.clear();
        }
    }
    tok == target_lower
}

/// Normalizes a song title or artist name for accurate cross-platform playlist transfer matching:
/// lowercases ASCII, folds common CJK/fullwidth punctuation, strips parenthetical decorations like
/// `(feat. ...)` / `（Live）`, and collapses whitespace.
pub fn normalize_match_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut depth_paren = 0u32;
    for ch in raw.chars() {
        match ch {
            '(' | '（' | '[' | '【' => {
                depth_paren = depth_paren.saturating_add(1);
                continue;
            }
            ')' | '）' | ']' | '】' => {
                depth_paren = depth_paren.saturating_sub(1);
                continue;
            }
            _ if depth_paren > 0 => continue,
            _ => {}
        }
        let lower = ch.to_ascii_lowercase();
        if lower.is_alphanumeric() || ('\u{4e00}'..='\u{9fff}').contains(&lower) || ('\u{3040}'..='\u{30ff}').contains(&lower) || ('\u{ac00}'..='\u{d7af}').contains(&lower) {
            out.push(lower);
        }
    }
    if out.is_empty() {
        raw.trim().to_ascii_lowercase()
    } else {
        out
    }
}

/// Scores how well a candidate track on a target platform matches a source track during
/// cross-platform playlist transfer (`>= 0.55` is a solid match; higher is better).
pub fn match_track_score(
    src_title: &str,
    src_artist: &str,
    src_dur: f64,
    cand_title: &str,
    cand_artist: &str,
    cand_dur: f64,
) -> f32 {
    let st = normalize_match_text(src_title);
    let ct = normalize_match_text(cand_title);
    if st.is_empty() || ct.is_empty() {
        return 0.0;
    }

    let mut score = if st == ct {
        0.65f32
    } else if ct.contains(&st) || st.contains(&ct) {
        let min_l = st.chars().count().min(ct.chars().count()) as f32;
        let max_l = st.chars().count().max(ct.chars().count()).max(1) as f32;
        0.42 + 0.18 * (min_l / max_l)
    } else {
        // Character overlap ratio
        let st_chars: Vec<char> = st.chars().collect();
        let ct_chars: Vec<char> = ct.chars().collect();
        let hits = st_chars.iter().filter(|c| ct_chars.contains(c)).count() as f32;
        let denom = st_chars.len().max(ct_chars.len()).max(1) as f32;
        0.45 * (hits / denom)
    };

    let sa = normalize_match_text(src_artist);
    let ca = normalize_match_text(cand_artist);
    if !sa.is_empty() && !ca.is_empty() {
        if sa == ca || ca.contains(&sa) || sa.contains(&ca) {
            score += 0.28;
        } else {
            // Check individual artist tokens split by `/`, `,`, `&`, `、`
            let src_parts: Vec<String> = src_artist
                .split(&['/', ',', '&', '、', '，'][..])
                .map(normalize_match_text)
                .filter(|s| !s.is_empty())
                .collect();
            let cand_parts: Vec<String> = cand_artist
                .split(&['/', ',', '&', '、', '，'][..])
                .map(normalize_match_text)
                .filter(|s| !s.is_empty())
                .collect();
            if src_parts
                .iter()
                .any(|sp| cand_parts.iter().any(|cp| cp == sp || cp.contains(sp) || sp.contains(cp)))
            {
                score += 0.24;
            }
        }
    }

    if src_dur > 10.0 && cand_dur > 10.0 {
        let diff = (src_dur - cand_dur).abs();
        if diff <= 3.5 {
            score += 0.12;
        } else if diff <= 8.0 {
            score += 0.06;
        } else if diff > 25.0 {
            score -= 0.18;
        }
    }

    // Bidirectionally penalize edition mismatches (DJ/remix/instrumental/karaoke/cover/live/
    // vevo/acoustic/unplugged/session/demo) in BOTH directions so live/remix/acoustic tracks
    // never tie with studio versions and studio tracks never tie with live/remix/acoustic ones.
    let src_tags = edition_tag_mask(src_title);
    let cand_tags = edition_tag_mask(cand_title);

    if has_ascii_word(src_title, "dj") != has_ascii_word(cand_title, "dj") {
        score -= 0.25;
    }
    if ((src_tags ^ cand_tags) & EDITION_TAG_REMIX) != 0 {
        score -= 0.25;
    }
    if ((src_tags ^ cand_tags) & EDITION_TAG_INSTRUMENTAL) != 0 {
        score -= 0.25;
    }
    if ((src_tags ^ cand_tags) & EDITION_TAG_KARAOKE) != 0 {
        score -= 0.25;
    }
    let src_cover = has_ascii_word(src_title, "cover") || src_title.contains("翻唱");
    let cand_cover = has_ascii_word(cand_title, "cover") || cand_title.contains("翻唱");
    if src_cover != cand_cover {
        score -= 0.25;
    }

    let src_live = (src_tags & (EDITION_TAG_LIVE | EDITION_TAG_CONCERT)) != 0;
    let cand_live = (cand_tags & (EDITION_TAG_LIVE | EDITION_TAG_CONCERT)) != 0;
    if src_live != cand_live {
        score -= 0.15;
    }
    if ((src_tags ^ cand_tags) & EDITION_TAG_VEVO) != 0 {
        score -= 0.15;
    }
    let src_acoustic = (src_tags & (EDITION_TAG_ACOUSTIC | EDITION_TAG_UNPLUGGED)) != 0;
    let cand_acoustic = (cand_tags & (EDITION_TAG_ACOUSTIC | EDITION_TAG_UNPLUGGED)) != 0;
    if src_acoustic != cand_acoustic {
        score -= 0.15;
    }
    if ((src_tags ^ cand_tags) & EDITION_TAG_SESSION) != 0 {
        score -= 0.12;
    }
    if ((src_tags ^ cand_tags) & EDITION_TAG_DEMO) != 0 {
        score -= 0.12;
    }

    score.clamp(0.0, 1.15)
}

/// Well-known single-entity bands/duos/artists whose canonical names contain `,`, `&`, `/`,
/// `+`, or `with`, sorted strictly longest-first so compound names (e.g. `"Crosby, Stills,
/// Nash & Young"` before `"Crosby, Stills & Nash"`, `"Daryl Hall & John Oates"` before
/// `"Hall & Oates"`) are masked before shorter substrings.
const PROTECTED_ARTIST_ENTITIES: &[&str] = &[
    "Bruce Springsteen & The E Street Band",
    "Edward Sharpe & The Magnetic Zeros",
    "Smokey Robinson & The Miracles",
    "Martha Reeves & The Vandellas",
    "Tom Petty & The Heartbreakers",
    "Crosby, Stills, Nash & Young",
    "Me First & the Gimme Gimmes",
    "Nick Cave & The Bad Seeds",
    "Bob Marley & The Wailers",
    "Gladys Knight & The Pips",
    "Daryl Hall & John Oates",
    "Siouxsie & the Banshees",
    "Emerson, Lake & Palmer",
    "Florence + The Machine",
    "Florence & The Machine",
    "KC & the Sunshine Band",
    "Martha & The Vandellas",
    "Sly & The Family Stone",
    "Crosby, Stills & Nash",
    "Hootie & the Blowfish",
    "Huey Lewis & The News",
    "Marina & the Diamonds",
    "Peter, Bjorn and John",
    "The Mamas & The Papas",
    "Blood, Sweat & Tears",
    "Earth, Wind and Fire",
    "Peter, Paul and Mary",
    "Sleeping With Sirens",
    "Angus & Julia Stone",
    "Dance With The Dead",
    "Derek & the Dominos",
    "Echo & The Bunnymen",
    "Fitz & The Tantrums",
    "Peter, Bjorn & John",
    "Captain & Tennille",
    "Earth, Wind & Fire",
    "Peter, Paul & Mary",
    "Tyler, The Creator",
    "Ashford & Simpson",
    "Belle & Sebastian",
    "Ike & Tina Turner",
    "Loggins & Messina",
    "Simon & Garfunkel",
    "Coheed & Cambria",
    "Kool & The Gang",
    "Above & Beyond",
    "Chase & Status",
    "Mumford & Sons",
    "Peaches & Herb",
    "Seals & Crofts",
    "Brooks & Dunn",
    "Of Mice & Men",
    "Years & Years",
    "Hall & Oates",
    "Sly & Robbie",
    "Sonny & Cher",
    "Tegan & Sara",
    "Iron & Wine",
    "Dan & Shay",
    "Sam & Dave",
    "Love/Hate",
    "Aly & AJ",
    "AC / DC",
    "AC/DC",
];

#[inline]
fn is_cjk_like(ch: char) -> bool {
    matches!(
        ch,
        '\u{3040}'..='\u{30FF}'
            | '\u{3400}'..='\u{4DBF}'
            | '\u{4E00}'..='\u{9FFF}'
            | '\u{AC00}'..='\u{D7AF}'
            | '\u{F900}'..='\u{FAFF}'
    )
}

#[inline]
fn is_artist_separator_punct(ch: char) -> bool {
    matches!(
        ch,
        ',' | '，' | '、' | ';' | '；' | '&' | '＆' | '/' | '／' | '×'
    )
}

fn mask_protected_entities(input: &str, masked: &mut Vec<String>) -> String {
    let has_candidate_char = input.bytes().any(|b| matches!(b, b'&' | b',' | b'/' | b'+'))
        || input.to_ascii_lowercase().contains("with");
    if !has_candidate_char {
        return input.to_string();
    }

    let mut work = input.to_string();
    for &entity in PROTECTED_ARTIST_ENTITIES {
        let ent_bytes = entity.as_bytes();
        let ent_len = ent_bytes.len();
        if work.len() < ent_len {
            continue;
        }
        let mut search_from = 0usize;
        while search_from + ent_len <= work.len() {
            let found = {
                let hay = work.as_bytes();
                let mut hit = None;
                let mut i = search_from;
                while i + ent_len <= hay.len() {
                    if hay[i].eq_ignore_ascii_case(&ent_bytes[0])
                        && hay[i..i + ent_len].eq_ignore_ascii_case(ent_bytes)
                    {
                        let left_ok = i == 0
                            || work[..i]
                                .chars()
                                .next_back()
                                .is_none_or(|c| !c.is_alphanumeric());
                        let right_ok = i + ent_len == hay.len()
                            || work[i + ent_len..]
                                .chars()
                                .next()
                                .is_none_or(|c| !c.is_alphanumeric());
                        if left_ok && right_ok {
                            hit = Some(i);
                            break;
                        }
                    }
                    i += 1;
                }
                hit
            };

            let Some(pos) = found else {
                break;
            };
            let orig = work[pos..pos + ent_len].to_string();
            let idx = masked.len();
            masked.push(orig);
            let placeholder = format!("\u{E000}{idx}\u{E001}");
            work.replace_range(pos..pos + ent_len, &placeholder);
            search_from = pos + placeholder.len();
        }
    }
    work
}

fn unmask_protected_entities(input: &str, masked: &[String]) -> String {
    if masked.is_empty() || !input.contains('\u{E000}') {
        return input.to_string();
    }
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find('\u{E000}') {
        out.push_str(&rest[..start]);
        let after_start = &rest[start + '\u{E000}'.len_utf8()..];
        if let Some(end) = after_start.find('\u{E001}') {
            let idx_str = &after_start[..end];
            if let Ok(idx) = idx_str.parse::<usize>() {
                if let Some(orig) = masked.get(idx) {
                    out.push_str(orig);
                    rest = &after_start[end + '\u{E001}'.len_utf8()..];
                    continue;
                }
            }
        }
        out.push('\u{E000}');
        rest = after_start;
    }
    out.push_str(rest);
    out
}

fn is_non_artist_with_phrase(rest: &str) -> bool {
    let lower = rest.trim().to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "lyrics"
            | "lyric"
            | "commentary"
            | "intro"
            | "outro"
            | "spoken intro"
            | "spoken outro"
            | "bonus track"
            | "bonus tracks"
            | "official video"
            | "official audio"
            | "music video"
            | "audio"
            | "video"
            | "instrumental"
            | "karaoke"
    )
}

fn strip_collab_keyword_prefix(inner: &str, from_title: bool) -> Option<&str> {
    let trimmed = inner.trim();
    if trimmed.is_empty() {
        return None;
    }

    const DOTTED: &[&str] = &["feat.", "ft."];
    for kw in DOTTED {
        if trimmed.len() > kw.len()
            && trimmed.as_bytes()[..kw.len()].eq_ignore_ascii_case(kw.as_bytes())
        {
            let after = &trimmed[kw.len()..];
            if after.starts_with('.') {
                continue;
            }
            let rest = after.trim_start_matches(|c: char| c.is_whitespace() || c == ':' || c == '：');
            if !rest.is_empty() {
                return Some(rest);
            }
        }
    }

    const UNDOTTED: &[(&str, bool)] = &[
        ("featuring", false),
        ("feat", false),
        ("ft", false),
        ("with", true),
    ];
    for &(kw, is_with) in UNDOTTED {
        if trimmed.len() > kw.len()
            && trimmed.as_bytes()[..kw.len()].eq_ignore_ascii_case(kw.as_bytes())
        {
            let after = &trimmed[kw.len()..];
            let Some(first) = after.chars().next() else {
                continue;
            };
            if !(first.is_whitespace() || first == ':' || first == '：') {
                continue;
            }
            let rest = after.trim_start_matches(|c: char| c.is_whitespace() || c == ':' || c == '：');
            if rest.is_empty() {
                continue;
            }
            if from_title && is_with && is_non_artist_with_phrase(rest) {
                return None;
            }
            return Some(rest);
        }
    }

    None
}

/// Scans `input` for parenthesized/bracketed collaboration credits such as `(feat. ...)`,
/// `[feat. ...]`, `(ft. ...)`, `(featuring ...)`, `(with ...)`, `（feat. ...）`, `【feat. ...】`.
/// Non-collaboration brackets (e.g. `(Live)`, `(Remastered)`, `[live from Vevo]`, `[nZk]`) are
/// preserved untouched, while nested collaboration parens inside non-collab parens are still found.
fn extract_bracketed_collabs(
    input: &str,
    keep_remainder: bool,
    from_title: bool,
) -> (String, Vec<String>) {
    let mut remainder = if keep_remainder {
        String::with_capacity(input.len())
    } else {
        String::new()
    };
    let mut collabs: Vec<String> = Vec::new();
    let mut i = 0usize;

    while i < input.len() {
        let ch = input[i..].chars().next().unwrap();
        let ch_len = ch.len_utf8();
        let is_paren = matches!(ch, '(' | '（');
        let is_square = matches!(ch, '[' | '【');
        if is_paren || is_square {
            let after_open = i + ch_len;
            let mut depth = 1usize;
            let mut close_pos: Option<(usize, usize)> = None;
            for (rel_idx, c) in input[after_open..].char_indices() {
                if is_paren {
                    if matches!(c, '(' | '（') {
                        depth += 1;
                    } else if matches!(c, ')' | '）') {
                        depth -= 1;
                        if depth == 0 {
                            close_pos = Some((after_open + rel_idx, c.len_utf8()));
                            break;
                        }
                    }
                } else if matches!(c, '[' | '【') {
                    depth += 1;
                } else if matches!(c, ']' | '】') {
                    depth -= 1;
                    if depth == 0 {
                        close_pos = Some((after_open + rel_idx, c.len_utf8()));
                        break;
                    }
                }
            }

            let (inner_end, next_i) = match close_pos {
                Some((pos, clen)) => (pos, pos + clen),
                None => (input.len(), input.len()),
            };
            let inner = &input[after_open..inner_end];
            if let Some(extracted) = strip_collab_keyword_prefix(inner, from_title) {
                collabs.push(extracted.to_string());
                if keep_remainder {
                    remainder.push(' ');
                }
                i = next_i;
                continue;
            }
        }

        if keep_remainder {
            remainder.push(ch);
        }
        i += ch_len;
    }

    (remainder, collabs)
}

fn is_generational_suffix_start(after_comma: &str) -> bool {
    let trimmed = after_comma.trim_start();
    const SUFFIXES: &[&str] = &["jr.", "jr", "sr.", "sr"];
    for sfx in SUFFIXES {
        if trimmed.len() >= sfx.len()
            && trimmed.as_bytes()[..sfx.len()].eq_ignore_ascii_case(sfx.as_bytes())
        {
            let rest = &trimmed[sfx.len()..];
            let boundary_ok = rest.is_empty()
                || rest
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_whitespace() || is_artist_separator_punct(c));
            if boundary_ok {
                return true;
            }
        }
    }
    false
}

fn match_bare_collab_keyword(s: &str, i: usize, seg_start: usize) -> Option<usize> {
    let tail = &s[i..];
    let prev_char = s[..i].chars().next_back();

    // Dotted keywords: `feat.` / `ft.` (allowed after whitespace, CJK, punctuation, or segment start)
    for kw in ["feat.", "ft."] {
        if tail.len() > kw.len()
            && tail.as_bytes()[..kw.len()].eq_ignore_ascii_case(kw.as_bytes())
        {
            let left_ok = prev_char.is_none_or(|c| !c.is_ascii_alphanumeric());
            if !left_ok {
                continue;
            }
            let after = &tail[kw.len()..];
            if after.starts_with('.') {
                continue;
            }
            let mut consumed = kw.len();
            let after_colon = if let Some(rest) = after.strip_prefix(':') {
                consumed += 1;
                rest
            } else if let Some(rest) = after.strip_prefix('：') {
                consumed += '：'.len_utf8();
                rest
            } else {
                after
            };
            let rest = after_colon.trim_start();
            if !rest.is_empty()
                && !rest.chars().next().is_some_and(is_artist_separator_punct)
            {
                return Some(consumed);
            }
        }
    }

    // Undotted keywords: `featuring`, `feat`, `ft`
    for kw in ["featuring", "feat", "ft"] {
        if tail.len() > kw.len()
            && tail.as_bytes()[..kw.len()].eq_ignore_ascii_case(kw.as_bytes())
        {
            let left_ok = prev_char.is_none_or(|c| c.is_whitespace() || is_artist_separator_punct(c));
            if !left_ok {
                continue;
            }
            let after = &tail[kw.len()..];
            let Some(first) = after.chars().next() else {
                continue;
            };
            if !(first.is_whitespace() || first == ':' || first == '：') {
                continue;
            }
            let mut consumed = kw.len();
            let after_colon = if let Some(rest) = after.strip_prefix(':') {
                consumed += 1;
                rest
            } else if let Some(rest) = after.strip_prefix('：') {
                consumed += '：'.len_utf8();
                rest
            } else {
                after
            };
            let rest = after_colon.trim_start();
            if !rest.is_empty()
                && !rest.chars().next().is_some_and(is_artist_separator_punct)
            {
                return Some(consumed);
            }
        }
    }

    // Bare `with`: requires non-empty artist on the left AND whitespace on both sides,
    // so bands starting with "With ..." (e.g. "With Confidence") stay intact.
    if tail.len() > 4 && tail.as_bytes()[..4].eq_ignore_ascii_case(b"with") {
        let left_ok =
            prev_char.is_some_and(char::is_whitespace) && !s[seg_start..i].trim().is_empty();
        if left_ok {
            let after = &tail[4..];
            if after.chars().next().is_some_and(char::is_whitespace) {
                let rest = after.trim_start();
                if !rest.is_empty()
                    && !rest.chars().next().is_some_and(is_artist_separator_punct)
                {
                    return Some(4);
                }
            }
        }
    }

    None
}

fn clean_artist_token(raw: &str) -> String {
    let mut s = raw
        .trim_matches(|c: char| c.is_whitespace() || is_artist_separator_punct(c))
        .to_string();

    loop {
        let before_len = s.len();
        s = s
            .trim_matches(|c: char| c.is_whitespace() || is_artist_separator_punct(c))
            .to_string();

        // Trim obviously stray unmatched closing/opening brackets without harming balanced
        // artist names like `SawanoHiroyuki[nZk]` or `宇多田光 (Utada Hikaru)`.
        while s.starts_with(|c: char| matches!(c, ')' | '）' | ']' | '】')) {
            s.remove(0);
        }
        while s.ends_with(|c: char| matches!(c, '(' | '（' | '[' | '【')) {
            s.pop();
        }
        for (open, close) in [('(', ')'), ('（', '）'), ('[', ']'), ('【', '】')] {
            while s.ends_with(close)
                && s.chars().filter(|&c| c == close).count()
                    > s.chars().filter(|&c| c == open).count()
            {
                s.pop();
            }
            while s.starts_with(open)
                && s.chars().filter(|&c| c == open).count()
                    > s.chars().filter(|&c| c == close).count()
            {
                s.remove(0);
            }
        }

        s = s
            .trim_matches(|c: char| c.is_whitespace() || is_artist_separator_punct(c))
            .to_string();
        if s.len() == before_len {
            break;
        }
    }

    if s.is_empty() {
        return String::new();
    }

    // Collapse consecutive whitespace runs into a single ASCII space.
    let mut normalized = String::with_capacity(s.len());
    let mut pending_space = false;
    for ch in s.chars() {
        if ch.is_whitespace() {
            pending_space = true;
            continue;
        }
        if pending_space && !normalized.is_empty() {
            normalized.push(' ');
        }
        pending_space = false;
        normalized.push(ch);
    }
    normalized
}

fn split_and_push_artist_segment(segment: &str, out: &mut Vec<String>) {
    let trimmed = segment.trim();
    if trimmed.is_empty() {
        return;
    }
    let mut masked: Vec<String> = Vec::new();
    let s = mask_protected_entities(trimmed, &mut masked);

    let mut pieces: Vec<&str> = Vec::new();
    let mut seg_start = 0usize;
    let mut i = 0usize;

    while i < s.len() {
        let ch = s[i..].chars().next().unwrap();
        let ch_len = ch.len_utf8();

        // 1. Unconditional single-char delimiters (`/`, `／`, `、`, `，`, `;`, `；`, `＆`, `×`)
        if matches!(ch, '/' | '／' | '、' | '，' | ';' | '；' | '＆' | '×') {
            pieces.push(&s[seg_start..i]);
            i += ch_len;
            seg_start = i;
            continue;
        }

        // 2. ASCII `&` when spaced or adjacent to CJK/Kana/Hangul (leaves unspaced `R&B` intact)
        if ch == '&' {
            let prev = s[..i].chars().next_back();
            let next = s[i + 1..].chars().next();
            if prev.is_some_and(|c| c.is_whitespace() || is_cjk_like(c))
                || next.is_some_and(|c| c.is_whitespace() || is_cjk_like(c))
            {
                pieces.push(&s[seg_start..i]);
                i += 1;
                seg_start = i;
                continue;
            }
        }

        // 3. ASCII `,` when spaced or adjacent to CJK (skipping digit groups like `3,000`
        //    and generational suffixes like `Grover Washington, Jr.`)
        if ch == ',' {
            let prev = s[..i].chars().next_back();
            let next = s[i + 1..].chars().next();
            let between_digits =
                prev.is_some_and(|c| c.is_ascii_digit()) && next.is_some_and(|c| c.is_ascii_digit());
            if !between_digits
                && (next.is_some_and(|c| c.is_whitespace() || is_cjk_like(c))
                    || prev.is_some_and(|c| c.is_whitespace() || is_cjk_like(c)))
                && !is_generational_suffix_start(&s[i + 1..])
            {
                pieces.push(&s[seg_start..i]);
                i += 1;
                seg_start = i;
                continue;
            }
        }

        // 4. Spaced lowercase ` x ` collaboration mark (never splits `Max`, `Lil Nas X`, `X Japan`,
        //    `The xx`, `Charli XCX`)
        if ch == 'x' {
            let prev = s[..i].chars().next_back();
            let next = s[i + 1..].chars().next();
            if prev.is_some_and(char::is_whitespace)
                && next.is_some_and(char::is_whitespace)
                && !s[seg_start..i].trim().is_empty()
            {
                let rest = s[i + 1..].trim_start();
                if !rest.is_empty()
                    && !rest.chars().next().is_some_and(is_artist_separator_punct)
                {
                    pieces.push(&s[seg_start..i]);
                    i += 1;
                    seg_start = i;
                    continue;
                }
            }
        }

        // 5. Bare collaboration keywords (`feat.`, `feat`, `ft.`, `ft`, `featuring`, `with`)
        if matches!(ch, 'f' | 'F' | 'w' | 'W') {
            if let Some(kw_len) = match_bare_collab_keyword(&s, i, seg_start) {
                pieces.push(&s[seg_start..i]);
                i += kw_len;
                seg_start = i;
                continue;
            }
        }

        i += ch_len;
    }

    pieces.push(&s[seg_start..]);

    for piece in pieces {
        let unmasked = unmask_protected_entities(piece, &masked);
        let cleaned = clean_artist_token(&unmasked);
        if !cleaned.is_empty() {
            out.push(cleaned);
        }
    }
}

fn artist_dedup_key(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut pending_space = false;
    for ch in name.chars() {
        let folded = match fold_fullwidth_char(ch) {
            '\u{2018}' | '\u{2019}' | '\u{2032}' | '\u{02BC}' | '`' => '\'',
            other => other,
        };
        if folded.is_whitespace() {
            pending_space = true;
            continue;
        }
        if pending_space && !out.is_empty() {
            out.push(' ');
        }
        pending_space = false;
        for lc in folded.to_lowercase() {
            out.push(lc);
        }
    }
    out
}

fn is_generic_placeholder_artist(name: &str) -> bool {
    let key = artist_dedup_key(name);
    matches!(
        key.as_str(),
        "various artists" | "unknown artist" | "群星" | "未知艺人" | "未知艺术家" | "未知歌手"
    )
}

/// Extracts an ordered, case-insensitively deduplicated list of individual artist names from
/// combined artist metadata (`artist_str`) plus any explicit parenthesized/bracketed featured
/// artist credits in `track_title` (such as `(feat. ...)`, `[ft. ...]`, `(with ...)`, `（feat. ...）`).
///
/// Protects well-known single-entity bands/duos/artists whose names contain `,`, `&`, `/`, `+`,
/// or `with` (e.g. `"Tyler, The Creator"`, `"AC/DC"`, `"Simon & Garfunkel"`, `"Earth, Wind & Fire"`)
/// both solo and in collaborations, and drops generic placeholders (`"Various Artists"`, `"群星"`,
/// `"未知艺人"`, `"Unknown Artist"`) whenever real artists are present.
pub fn split_artist_names(artist_str: &str, track_title: Option<&str>) -> Vec<String> {
    let mut raw_artists: Vec<String> = Vec::new();

    let artist_trimmed = artist_str.trim();
    if !artist_trimmed.is_empty() {
        let (primary_part, artist_collabs) =
            extract_bracketed_collabs(artist_trimmed, true, false);
        split_and_push_artist_segment(&primary_part, &mut raw_artists);
        for collab in artist_collabs {
            split_and_push_artist_segment(&collab, &mut raw_artists);
        }
    }

    if let Some(title) = track_title {
        let title_trimmed = title.trim();
        if !title_trimmed.is_empty() {
            let (_, title_collabs) = extract_bracketed_collabs(title_trimmed, false, true);
            for collab in title_collabs {
                split_and_push_artist_segment(&collab, &mut raw_artists);
            }
        }
    }

    let mut seen: Vec<String> = Vec::with_capacity(raw_artists.len());
    let mut out: Vec<String> = Vec::with_capacity(raw_artists.len());
    for name in raw_artists {
        let key = artist_dedup_key(&name);
        if key.is_empty() || seen.iter().any(|k| k == &key) {
            continue;
        }
        seen.push(key);
        out.push(name);
    }

    if out.iter().any(|a| !is_generic_placeholder_artist(a)) {
        out.retain(|a| !is_generic_placeholder_artist(a));
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edition_preserving_normalizer_retains_qualifiers_and_folds_punctuation() {
        assert_eq!(
            normalize_edition_preserving_text("Positions (Deluxe)"),
            normalize_edition_preserving_text("positions（Deluxe）")
        );
        assert_eq!(
            normalize_edition_preserving_text("Positions (Vevo Live Performances) - EP"),
            normalize_edition_preserving_text("Positions (Vevo Live Performances) – EP")
        );
        assert_eq!(
            normalize_edition_preserving_text("1989 (Taylor's Version)"),
            normalize_edition_preserving_text("1989 (Taylor’s Version)")
        );
        assert_ne!(
            normalize_edition_preserving_text("Positions"),
            normalize_edition_preserving_text("Positions (Deluxe)")
        );
        assert_ne!(
            normalize_edition_preserving_text("Positions (Vevo Live Performances) - EP"),
            normalize_edition_preserving_text("Positions")
        );
        assert_ne!(
            normalize_edition_preserving_text("Midnights"),
            normalize_edition_preserving_text("Midnights (3am Edition)")
        );
        assert_ne!(
            normalize_edition_preserving_text("叶惠美"),
            normalize_edition_preserving_text("叶惠美（豪华版）")
        );
    }

    #[test]
    fn edition_tag_mask_extracts_all_qualifiers_without_substring_false_positives() {
        let vevo_ep = edition_tag_mask("Positions (Vevo Live Performances) - EP");
        assert_ne!(vevo_ep & EDITION_TAG_VEVO, 0);
        assert_ne!(vevo_ep & EDITION_TAG_LIVE, 0);
        assert_ne!(vevo_ep & EDITION_TAG_EP, 0);
        assert_eq!(vevo_ep & EDITION_TAG_DELUXE, 0);

        let live_track = edition_tag_mask("safety net (feat. Ty Dolla $ign) [live from Vevo]");
        assert_ne!(live_track & EDITION_TAG_LIVE, 0);
        assert_ne!(live_track & EDITION_TAG_VEVO, 0);
        assert_eq!(edition_tag_mask("safety net (feat. Ty Dolla $ign)"), 0);

        // CJK + mixed CJK/ASCII tokens
        assert_ne!(edition_tag_mask("晴天 (Live版)") & EDITION_TAG_LIVE, 0);
        assert_ne!(edition_tag_mask("七里香 (现场)") & EDITION_TAG_LIVE, 0);
        assert_ne!(edition_tag_mask("地表最強演唱會") & EDITION_TAG_CONCERT, 0);
        assert_ne!(edition_tag_mask("情歌（不插电）") & EDITION_TAG_UNPLUGGED, 0);
        assert_ne!(edition_tag_mask("晴天（伴奏）") & EDITION_TAG_INSTRUMENTAL, 0);
        assert_ne!(edition_tag_mask("夜曲 (纯音乐)") & EDITION_TAG_INSTRUMENTAL, 0);
        assert_ne!(edition_tag_mask("叶惠美（豪华版）") & EDITION_TAG_DELUXE, 0);
        assert_ne!(edition_tag_mask("Song (Remixed)") & EDITION_TAG_REMIX, 0);
        assert_ne!(edition_tag_mask("Abbey Road Sessions") & EDITION_TAG_SESSION, 0);

        // Word-boundary protection: normal English words must not false-trigger
        assert_eq!(edition_tag_mask("Alive and Deep Ghost Demon"), 0);
        assert_eq!(edition_tag_mask("Deliver Keep Detour"), 0);
    }

    #[test]
    fn match_track_score_penalizes_edition_mismatches_bidirectionally() {
        let live_title = "safety net (feat. Ty Dolla $ign) [live from Vevo]";
        let studio_title = "safety net (feat. Ty Dolla $ign)";

        // Live source must prefer live candidate over studio candidate (even when duration is within 3.5s)
        let live_to_live =
            match_track_score(live_title, "Ariana Grande", 211.9, live_title, "Ariana Grande", 211.9);
        let live_to_studio =
            match_track_score(live_title, "Ariana Grande", 211.9, studio_title, "Ariana Grande", 208.5);
        assert!(
            live_to_live > live_to_studio + 0.25,
            "live source must penalize studio candidate: live={live_to_live}, studio={live_to_studio}"
        );

        // Studio source must equally penalize live candidate
        let studio_to_studio = match_track_score(
            studio_title,
            "Ariana Grande",
            208.5,
            studio_title,
            "Ariana Grande",
            208.5,
        );
        let studio_to_live = match_track_score(
            studio_title,
            "Ariana Grande",
            208.5,
            live_title,
            "Ariana Grande",
            211.9,
        );
        assert!((live_to_studio - studio_to_live).abs() < 1e-5);
        assert!(studio_to_studio > studio_to_live + 0.25);

        // Bidirectional remix / acoustic / instrumental penalties
        let remix_to_studio = match_track_score(
            "Positions (Remix)",
            "Ariana Grande",
            172.0,
            "Positions",
            "Ariana Grande",
            172.0,
        );
        let studio_to_remix = match_track_score(
            "Positions",
            "Ariana Grande",
            172.0,
            "Positions (Remix)",
            "Ariana Grande",
            172.0,
        );
        assert!((remix_to_studio - studio_to_remix).abs() < 1e-5);
        assert!(remix_to_studio < 0.85);

        let acoustic_to_studio = match_track_score(
            "Hello (Acoustic)",
            "Adele",
            295.0,
            "Hello",
            "Adele",
            295.0,
        );
        let studio_to_acoustic = match_track_score(
            "Hello",
            "Adele",
            295.0,
            "Hello (Acoustic)",
            "Adele",
            295.0,
        );
        assert!((acoustic_to_studio - studio_to_acoustic).abs() < 1e-5);
        assert!(acoustic_to_studio < 0.95);
    }

    #[test]
    fn playback_backend_cycle_and_native_stream_flags() {
        assert_eq!(PlaybackBackend::ALL.len(), 10);
        let mut cur = PlaybackBackend::AppleMusicNative;
        for expected in PlaybackBackend::ALL {
            assert_eq!(cur, expected);
            assert!(!cur.short_label().is_empty());
            assert!(!cur.display_name().is_empty());
            assert!(!cur.mode_tag().is_empty());
            assert!(!cur.description().is_empty());
            assert!(!cur.search_placeholder().is_empty());
            assert!(!cur.home_heading().is_empty());
            assert!(!cur.browse_heading().is_empty());
            assert!(!cur.radio_heading().is_empty());
            cur = cur.next_backend();
        }
        assert_eq!(cur, PlaybackBackend::AppleMusicNative);

        assert!(PlaybackBackend::NetEase.uses_native_stream_player());
        assert!(PlaybackBackend::QQMusic.uses_native_stream_player());
        assert!(PlaybackBackend::KuGou.uses_native_stream_player());
        assert!(PlaybackBackend::Local.uses_native_stream_player());
        assert!(PlaybackBackend::Bilibili.uses_native_stream_player());
        assert!(PlaybackBackend::CustomSource.uses_native_stream_player());
        assert!(!PlaybackBackend::AppleMusicNative.uses_native_stream_player());
        assert!(!PlaybackBackend::AppleMusicWeb.uses_native_stream_player());
        assert!(!PlaybackBackend::Spotify.uses_native_stream_player());
        assert!(!PlaybackBackend::ExternalSmtc.uses_native_stream_player());

        assert!(!PlaybackBackend::Spotify.is_apple_music());
        assert!(!PlaybackBackend::Spotify.supports_motion_artwork());
        assert_eq!(PlaybackBackend::Local.mode_tag(), "local");
        assert_eq!(PlaybackBackend::Bilibili.mode_tag(), "bilibili");
        assert_eq!(PlaybackBackend::Spotify.mode_tag(), "spotify");
        assert_eq!(PlaybackBackend::Spotify.short_label(), "Spotify");
        assert_eq!(PlaybackBackend::Spotify.display_name(), "Spotify");
        assert_eq!(PlaybackBackend::AppleMusicWeb.short_label(), "AM 网页 (不推荐)");
        assert_eq!(
            PlaybackBackend::AppleMusicWeb.display_name(),
            "Apple Music 网页版 (不推荐)"
        );
        assert!(PlaybackBackend::AppleMusicWeb.description().contains("不推荐"));
        assert!(PlaybackBackend::AppleMusicWeb.description().contains("AAC 256kbps"));
        assert_eq!(
            PlaybackBackend::Spotify.home_heading(),
            "Spotify · 主页"
        );
        assert_eq!(
            PlaybackBackend::Bilibili.home_heading(),
            "B 站音频 · 音乐与电台"
        );
        assert_eq!(
            PlaybackBackend::Spotify.browse_heading(),
            "Spotify · 发现与新发行"
        );
        assert_eq!(PlaybackBackend::Spotify.radio_heading(), "Spotify · 随心听");
        assert_eq!(
            PlaybackBackend::Spotify.accent_color(),
            Color::rgba(29, 185, 84, 1.0)
        );
        assert!(PlaybackBackend::NetEase.capabilities().has_top_rank);
        assert!(PlaybackBackend::NetEase.capabilities().has_scrobble_report);
        assert!(PlaybackBackend::QQMusic.capabilities().has_cloud_history);
        assert!(PlaybackBackend::Bilibili.capabilities().has_scrobble_report);
        assert!(PlaybackBackend::Spotify.capabilities().supports_guest_browse);
        assert!(PlaybackBackend::Spotify.capabilities().has_cloud_history);
    }

    #[test]
    fn unified_quality_enums_and_history_dtos_roundtrip() {
        assert_eq!(
            NetEaseQuality::HiRes.fallback_chain(),
            &[
                NetEaseQuality::HiRes,
                NetEaseQuality::Lossless,
                NetEaseQuality::ExHigh,
                NetEaseQuality::Standard,
            ]
        );
        assert_eq!(QQQuality::ALL.len(), 5);
        assert_eq!(QQQuality::HiRes.label(), "Hi-Res 无损");
        let hi_chain = QQQuality::HiRes.fallback_chain();
        assert_eq!(hi_chain[0].0, "AI00");
        assert_eq!(hi_chain[1].0, "Q000");
        assert_eq!(hi_chain[2].0, "F000");
        assert!(hi_chain.iter().any(|t| t.0 == "C600" && t.1 == "m4a"));
        assert!(hi_chain.iter().any(|t| t.0 == "O800" && t.1 == "ogg"));
        assert!(hi_chain.iter().any(|t| t.0 == "O600" && t.1 == "ogg"));
        assert_eq!(hi_chain.last().map(|t| t.0), Some("RS02"));
        for q in QQQuality::ALL {
            for &(prefix, ext, _, _) in q.fallback_chain() {
                assert!(
                    !matches!(ext, "mflac" | "mgg" | "qmc" | "mmp4"),
                    "QQQuality fallback chain must stay strictly plaintext: {prefix}.{ext}"
                );
            }
            assert_eq!(q.fallback_chain().last().map(|t| t.0), Some("RS02"));
        }

        assert_eq!(SpotifyQuality::default(), SpotifyQuality::High256);
        assert_eq!(SpotifyQuality::Standard128.bitrate_kbps(), 128);
        assert_eq!(SpotifyQuality::High256.bitrate_kbps(), 256);

        assert_eq!(BilibiliCdnPref::default(), BilibiliCdnPref::Auto);
        assert_eq!(BilibiliCdnPref::ALL.len(), 5);
        assert!(!BilibiliCdnPref::Ali.host_keywords().is_empty());

        let t1 = AgentTrackInput {
            id: "ne:101".to_string(),
            name: "Track One".to_string(),
            artist_name: "Artist A".to_string(),
            duration_sec: 200.0,
            ..Default::default()
        };
        let t2 = AgentTrackInput {
            id: "ne:202".to_string(),
            name: "Track Two".to_string(),
            artist_name: "Artist B".to_string(),
            duration_sec: 180.0,
            ..Default::default()
        };
        let cloud = vec![
            PlayHistoryEntry {
                track: t1.clone(),
                played_at_unix: Some(1_700_000_100),
                play_count: Some(5),
                ..Default::default()
            },
        ];
        let local = vec![
            PlayHistoryEntry {
                track: t1,
                played_at_unix: Some(1_700_000_200),
                progress_sec: Some(42.0),
                ..Default::default()
            },
            PlayHistoryEntry::from_track(t2, 1_700_000_150),
        ];
        let merged = merge_play_history_entries(cloud, &local, 10);
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[0].track.id, "ne:101");
        assert_eq!(merged[0].played_at_unix, Some(1_700_000_200));
        assert_eq!(merged[0].play_count, Some(5));
        assert_eq!(merged[0].progress_sec, Some(42.0));
        assert_eq!(merged[1].track.id, "ne:202");

        let shelf = EditorialShelf {
            title: "热门单曲".to_string(),
            subtitle: "实时更新".to_string(),
            kind: EditorialShelfKind::TrackGrid,
            items: vec![EditorialItem {
                id: "ne:101".to_string(),
                kind: "ne-song".to_string(),
                play_kind: "ne-song".to_string(),
                title: "Track One".to_string(),
                subtitle: "Artist A".to_string(),
                ..Default::default()
            }],
        };
        let sec = HomeSection::from_editorial_shelf(shelf);
        assert_eq!(sec.layout, HomeSectionLayout::TrackGrid);
        assert_eq!(sec.tracks.len(), 1);
        assert_eq!(sec.to_editorial_shelf().items.len(), 1);
    }

    #[test]
    fn bilibili_quality_and_local_nas_source_defaults() {
        assert_eq!(BilibiliQuality::ALL.len(), 4);
        assert_eq!(BilibiliQuality::default(), BilibiliQuality::High192k);
        assert_eq!(BilibiliQuality::Low64k.preferred_dash_id(), 30216);
        assert_eq!(BilibiliQuality::Standard132k.preferred_dash_id(), 30232);
        assert_eq!(BilibiliQuality::High192k.preferred_dash_id(), 30280);
        assert_eq!(BilibiliQuality::HiResFlac.preferred_dash_id(), 30251);
        assert_eq!(BilibiliQuality::HiResFlac.short_label(), "无损");

        let src: LocalNasSource = serde_json::from_str(r#"{"id":"s1","path_or_url":"\\\\nas\\music"}"#)
            .expect("LocalNasSource serde default");
        assert_eq!(src.id, "s1");
        assert_eq!(src.kind, LocalSourceKind::LocalFolder);
        assert!(!src.enabled);
        assert_eq!(LocalSourceKind::Subsonic.label(), "Subsonic / Navidrome");

        let legacy_stream: ResolvedAudioStream = serde_json::from_str(
            r#"{"url":"https://example.com/a.m4a","referer":"","cookie":null,"file_ext":"m4a","quality_label":"192k","nominal_bitrate_kbps":192,"is_trial":false}"#,
        )
        .expect("ResolvedAudioStream serde default");
        assert!(legacy_stream.codec.is_empty());
        assert!(legacy_stream.extra_headers.is_empty());
        assert!(legacy_stream.fallback_urls.is_empty());
        assert!(legacy_stream.local_path.is_none());
        assert!(!legacy_stream.use_range_stream);
        assert!(legacy_stream.loudness_lufs.is_none());
        assert!(legacy_stream.gain_db.is_none());
        assert!(legacy_stream.peak.is_none());
        assert!(legacy_stream.expires_at_unix.is_none());
        assert!(legacy_stream.trial_start_ms.is_none());
        assert!(legacy_stream.trial_end_ms.is_none());
    }

    #[test]
    fn protected_artist_entities_are_sorted_longest_first() {
        for pair in PROTECTED_ARTIST_ENTITIES.windows(2) {
            assert!(
                pair[0].len() >= pair[1].len(),
                "PROTECTED_ARTIST_ENTITIES out of order: {:?} ({}) before {:?} ({})",
                pair[0],
                pair[0].len(),
                pair[1],
                pair[1].len()
            );
        }
    }

    #[test]
    fn split_artist_names_keeps_single_artists_and_word_x_intact() {
        for single in [
            "周杰伦",
            "Taylor Swift",
            "Lil Nas X",
            "Charli XCX",
            "X Japan",
            "The xx",
            "Max",
            "With Confidence",
            "Little Feat",
            "R.E.M.",
            "H.E.R.",
            "SawanoHiroyuki[nZk]",
            "Gnarls Barkley",
            "Disclosure",
            "Honne",
            "Oh Wonder",
            "The Chainsmokers",
            "YOASOBI",
            "R&B",
        ] {
            assert_eq!(
                split_artist_names(single, None),
                vec![single.to_string()],
                "single artist must not split: {single}"
            );
        }
        assert!(split_artist_names("", None).is_empty());
        assert!(split_artist_names("   \u{3000} ", Some("Song (Live)")).is_empty());
    }

    #[test]
    fn split_artist_names_protects_known_entities_solo_and_in_collaborations() {
        for protected in [
            "Tyler, The Creator",
            "AC/DC",
            "Simon & Garfunkel",
            "Earth, Wind & Fire",
            "Above & Beyond",
            "Hall & Oates",
            "Daryl Hall & John Oates",
            "Mumford & Sons",
            "Iron & Wine",
            "Angus & Julia Stone",
            "Tom Petty & The Heartbreakers",
            "Bob Marley & The Wailers",
            "Bruce Springsteen & The E Street Band",
            "Kool & The Gang",
            "Brooks & Dunn",
            "Nick Cave & The Bad Seeds",
            "Echo & The Bunnymen",
            "Hootie & the Blowfish",
            "Florence + The Machine",
            "Crosby, Stills & Nash",
            "Crosby, Stills, Nash & Young",
            "Peter, Paul and Mary",
            "Peter, Bjorn and John",
            "Belle and Sebastian",
            "Tegan and Sara",
            "The Mamas & The Papas",
            "The Mamas & the Papas",
            "Sly & The Family Stone",
            "Huey Lewis & The News",
            "Siouxsie and the Banshees",
            "KC and the Sunshine Band",
            "Gladys Knight & The Pips",
            "Martha & The Vandellas",
            "Smokey Robinson & The Miracles",
            "Derek and the Dominos",
            "Me First and the Gimme Gimmes",
            "Coheed and Cambria",
            "Of Mice & Men",
            "Chase & Status",
            "Years & Years",
            "Sleeping With Sirens",
        ] {
            assert_eq!(
                split_artist_names(protected, None),
                vec![protected.to_string()],
                "protected single entity must remain 1 item: {protected}"
            );
        }

        // Protected entities collaborating with other artists must stay intact while splitting peers
        assert_eq!(
            split_artist_names("Tyler, The Creator & Kali Uchis", None),
            vec!["Tyler, The Creator", "Kali Uchis"]
        );
        assert_eq!(
            split_artist_names("Kali Uchis, Tyler, The Creator & Bootsy Collins", None),
            vec!["Kali Uchis", "Tyler, The Creator", "Bootsy Collins"]
        );
        assert_eq!(
            split_artist_names("AC/DC / Metallica", None),
            vec!["AC/DC", "Metallica"]
        );
        assert_eq!(
            split_artist_names("Earth, Wind & Fire & The Emotions", None),
            vec!["Earth, Wind & Fire", "The Emotions"]
        );
        assert_eq!(
            split_artist_names("Above & Beyond feat. Zoë Johnston", None),
            vec!["Above & Beyond", "Zoë Johnston"]
        );
        assert_eq!(
            split_artist_names("Grover Washington, Jr. & Bill Withers", None),
            vec!["Grover Washington, Jr.", "Bill Withers"]
        );
        assert_eq!(
            split_artist_names("Lil Nas X & Jack Harlow", None),
            vec!["Lil Nas X", "Jack Harlow"]
        );
        assert_eq!(
            split_artist_names("Little Feat & Bonnie Raitt", None),
            vec!["Little Feat", "Bonnie Raitt"]
        );
    }

    #[test]
    fn split_artist_names_splits_all_multi_artist_delimiters_and_collab_keywords() {
        assert_eq!(
            split_artist_names("周杰伦 & 费玉清", None),
            vec!["周杰伦", "费玉清"]
        );
        assert_eq!(
            split_artist_names("周杰伦&费玉清", None),
            vec!["周杰伦", "费玉清"]
        );
        assert_eq!(
            split_artist_names("Lady Gaga & Bruno Mars", None),
            vec!["Lady Gaga", "Bruno Mars"]
        );
        assert_eq!(
            split_artist_names("ROSÉ & Bruno Mars", None),
            vec!["ROSÉ", "Bruno Mars"]
        );
        assert_eq!(
            split_artist_names("Kendrick Lamar & SZA", None),
            vec!["Kendrick Lamar", "SZA"]
        );
        assert_eq!(
            split_artist_names("Drake, 21 Savage", None),
            vec!["Drake", "21 Savage"]
        );
        assert_eq!(
            split_artist_names("周杰伦、温岚", None),
            vec!["周杰伦", "温岚"]
        );
        assert_eq!(
            split_artist_names("周杰伦，温岚", None),
            vec!["周杰伦", "温岚"]
        );
        assert_eq!(
            split_artist_names("林俊杰 / 蔡卓妍", None),
            vec!["林俊杰", "蔡卓妍"]
        );
        assert_eq!(
            split_artist_names("林俊杰/蔡卓妍", None),
            vec!["林俊杰", "蔡卓妍"]
        );
        assert_eq!(
            split_artist_names("周杰伦; 费玉清", None),
            vec!["周杰伦", "费玉清"]
        );
        assert_eq!(
            split_artist_names("Aimer × SawanoHiroyuki[nZk]", None),
            vec!["Aimer", "SawanoHiroyuki[nZk]"]
        );
        assert_eq!(
            split_artist_names("Marshmello x Bastille", None),
            vec!["Marshmello", "Bastille"]
        );
        assert_eq!(
            split_artist_names("A, B & C", None),
            vec!["A", "B", "C"]
        );
        assert_eq!(
            split_artist_names("Drake feat. Rihanna", None),
            vec!["Drake", "Rihanna"]
        );
        assert_eq!(
            split_artist_names("Drake feat Rihanna", None),
            vec!["Drake", "Rihanna"]
        );
        assert_eq!(
            split_artist_names("Drake ft. Rihanna", None),
            vec!["Drake", "Rihanna"]
        );
        assert_eq!(
            split_artist_names("Drake ft Rihanna", None),
            vec!["Drake", "Rihanna"]
        );
        assert_eq!(
            split_artist_names("Drake featuring Rihanna", None),
            vec!["Drake", "Rihanna"]
        );
        assert_eq!(
            split_artist_names("Lady Gaga with Bruno Mars", None),
            vec!["Lady Gaga", "Bruno Mars"]
        );
        assert_eq!(
            split_artist_names("Ariana Grande (feat. Ty Dolla $ign)", None),
            vec!["Ariana Grande", "Ty Dolla $ign"]
        );
        assert_eq!(
            split_artist_names("Artist A [feat. B & C]", None),
            vec!["Artist A", "B", "C"]
        );
        assert_eq!(
            split_artist_names("Artist A (ft. C)", None),
            vec!["Artist A", "C"]
        );
        assert_eq!(
            split_artist_names("Artist A (with D)", None),
            vec!["Artist A", "D"]
        );
        assert_eq!(
            split_artist_names("周杰伦（feat. 费玉清）", None),
            vec!["周杰伦", "费玉清"]
        );
    }

    #[test]
    fn split_artist_names_extracts_title_credits_dedups_and_handles_placeholders() {
        assert_eq!(
            split_artist_names(
                "Ariana Grande",
                Some("safety net (feat. Ty Dolla $ign) [live from Vevo]")
            ),
            vec!["Ariana Grande", "Ty Dolla $ign"]
        );
        // Deduplicate case-insensitively when featured artist is already in artist_str
        assert_eq!(
            split_artist_names(
                "Ariana Grande & Ty Dolla $ign",
                Some("safety net (feat. Ty Dolla $ign)")
            ),
            vec!["Ariana Grande", "Ty Dolla $ign"]
        );
        assert_eq!(
            split_artist_names("Kendrick Lamar & SZA", Some("luther (with sza)")),
            vec!["Kendrick Lamar", "SZA"]
        );
        assert_eq!(
            split_artist_names("ROSÉ & Bruno Mars", Some("APT. (feat. rosé)")),
            vec!["ROSÉ", "Bruno Mars"]
        );

        // Regular song titles containing `with`, `&`, `,` or non-collab parens must NOT trigger false splits
        assert_eq!(
            split_artist_names("U2", Some("With or Without You")),
            vec!["U2"]
        );
        assert_eq!(
            split_artist_names(
                "Queen",
                Some("Bohemian Rhapsody (Remastered 2011) (Official Audio) [Live]")
            ),
            vec!["Queen"]
        );
        assert_eq!(
            split_artist_names("Adele", Some("Hello (Acoustic) (from Live Session)")),
            vec!["Adele"]
        );
        assert_eq!(
            split_artist_names("Artist", Some("Track (with lyrics)")),
            vec!["Artist"]
        );

        // Explicit parenthesized/bracketed credits in track_title
        assert_eq!(
            split_artist_names("Lady Gaga", Some("Die With A Smile (with Bruno Mars)")),
            vec!["Lady Gaga", "Bruno Mars"]
        );
        assert_eq!(
            split_artist_names("Travis Scott", Some("SICKO MODE [feat. Drake & Swae Lee]")),
            vec!["Travis Scott", "Drake", "Swae Lee"]
        );
        assert_eq!(
            split_artist_names("周杰伦", Some("珊瑚海（ft. 梁心颐）")),
            vec!["周杰伦", "梁心颐"]
        );
        assert_eq!(
            split_artist_names(
                "Taylor Swift",
                Some("Florida!!! (feat. Florence + The Machine)")
            ),
            vec!["Taylor Swift", "Florence + The Machine"]
        );
        assert_eq!(
            split_artist_names("Artist", Some("Song (feat. SawanoHiroyuki[nZk])")),
            vec!["Artist", "SawanoHiroyuki[nZk]"]
        );

        // Generic placeholders ignored ONLY when real artists exist
        assert_eq!(
            split_artist_names("Various Artists", Some("Track (feat. Billie Eilish)")),
            vec!["Billie Eilish"]
        );
        assert_eq!(
            split_artist_names("周杰伦 / 群星", None),
            vec!["周杰伦"]
        );
        assert_eq!(
            split_artist_names("未知艺人, 费玉清", None),
            vec!["费玉清"]
        );
        assert_eq!(
            split_artist_names("Various Artists", None),
            vec!["Various Artists"]
        );
        assert_eq!(
            split_artist_names("Unknown Artist", None),
            vec!["Unknown Artist"]
        );

        // Stray punctuation trimmed cleanly without breaking valid names
        assert_eq!(
            split_artist_names("  Artist A ,  Artist B )  ", None),
            vec!["Artist A", "Artist B"]
        );
    }

    #[test]
    fn repeat_mode_cycle_and_hot_shuffle_preserve_active_and_restore_order() {
        assert_eq!(RepeatMode::default(), RepeatMode::Off);
        assert_eq!(RepeatMode::Off.cycle(), RepeatMode::All);
        assert_eq!(RepeatMode::All.cycle(), RepeatMode::One);
        assert_eq!(RepeatMode::One.cycle(), RepeatMode::Off);

        for m in [RepeatMode::Off, RepeatMode::All, RepeatMode::One] {
            assert_eq!(RepeatMode::from_u8(m.to_u8()), m);
            assert_eq!(RepeatMode::from_amp_str(m.amp_str()), Some(m));
            assert_eq!(
                RepeatMode::from_musickit_code(m.musickit_code() as i64),
                Some(m)
            );
        }

        let mut q = vec!["t0", "t1", "t2", "t3", "t4", "t5", "t6", "t7"];
        let mut orig = Vec::new();
        let new_idx = hot_enable_shuffle(&mut q, &mut orig, 4, 0xDEAD_BEEF_1234_5678);
        assert_eq!(new_idx, 0);
        assert_eq!(q[0], "t4", "active track must move to index 0");
        assert_eq!(orig, vec!["t0", "t1", "t2", "t3", "t4", "t5", "t6", "t7"]);
        let mut sorted = q.clone();
        sorted.sort();
        assert_eq!(sorted, orig, "shuffle must be a permutation with zero lost tracks");

        // Advance to some track in shuffled queue (say q[2]) and disable shuffle:
        let playing = q[2];
        let restored_idx = hot_disable_shuffle(&mut q, &mut orig, 2, |a, b| a == b);
        assert_eq!(q, vec!["t0", "t1", "t2", "t3", "t4", "t5", "t6", "t7"]);
        assert_eq!(q[restored_idx], playing);
        assert!(orig.is_empty());
    }

    #[test]
    fn backend_id_layout_constants_and_builtin_roundtrip() {
        assert_eq!(std::mem::size_of::<BackendId>(), 2);
        assert_eq!(BackendId::default(), BackendId::APPLE_MUSIC_NATIVE);
        assert_eq!(BackendId::APPLE_MUSIC_NATIVE.raw(), 0);
        assert_eq!(BackendId::APPLE_MUSIC_WEB.raw(), 1);
        assert_eq!(BackendId::NETEASE.raw(), 2);
        assert_eq!(BackendId::QQ_MUSIC.raw(), 3);
        assert_eq!(BackendId::EXTERNAL_SMTC.raw(), 4);
        assert_eq!(BackendId::LOCAL.raw(), 5);
        assert_eq!(BackendId::BILIBILI.raw(), 6);
        assert_eq!(BackendId::SPOTIFY.raw(), 7);
        assert_eq!(BackendId::CUSTOM_SOURCE.raw(), 8);
        assert_eq!(BackendId::KUGOU.raw(), 9);
        assert_eq!(BackendId::FIRST_DYNAMIC_ID, 10);

        let mut seen = [false; 10];
        for b in PlaybackBackend::ALL {
            let id = BackendId::from_builtin(b);
            let from_id: BackendId = b.into();
            assert_eq!(id, from_id);
            assert_eq!(id.raw(), b.to_u8() as u16);
            assert!(id.is_builtin());
            assert!(!id.is_plugin());
            assert_eq!(id.as_builtin(), Some(b));
            assert_eq!(id.to_string(), b.mode_tag());
            seen[id.raw() as usize] = true;

            let json = serde_json::to_string(&id).expect("serialize BackendId");
            let back: BackendId = serde_json::from_str(&json).expect("deserialize BackendId");
            assert_eq!(back, id);
        }
        assert!(seen.iter().all(|&v| v), "all 0..=9 builtin slots must be covered");

        for raw in [BackendId::FIRST_DYNAMIC_ID, 42, 300, u16::MAX] {
            let dyn_id = BackendId(raw);
            assert_eq!(dyn_id.raw(), raw);
            assert!(!dyn_id.is_builtin());
            assert!(dyn_id.is_plugin());
            assert_eq!(dyn_id.as_builtin(), None);
            assert_eq!(dyn_id.to_string(), format!("plugin:{raw}"));
        }
    }

    #[test]
    fn capabilities_returns_borrowed_static_parity_for_all_builtins() {
        let expected_am = BackendCapabilities {
            has_cloud_history: false,
            has_top_rank: false,
            has_scrobble_report: false,
            has_daily_recs: false,
            has_personal_fm: false,
            supports_guest_browse: true,
            supports_playlist_write: true,
            supports_like_track: false,
            supports_artist_tabs: true,
            supports_user_albums: true,
            supports_user_artists: true,
            supports_quality_select: false,
        };
        let expected: [(PlaybackBackend, BackendCapabilities); 10] = [
            (PlaybackBackend::AppleMusicNative, expected_am),
            (PlaybackBackend::AppleMusicWeb, expected_am),
            (
                PlaybackBackend::NetEase,
                BackendCapabilities {
                    has_cloud_history: true,
                    has_top_rank: true,
                    has_scrobble_report: true,
                    has_daily_recs: true,
                    has_personal_fm: true,
                    supports_guest_browse: true,
                    supports_playlist_write: true,
                    supports_like_track: true,
                    supports_artist_tabs: true,
                    supports_user_albums: true,
                    supports_user_artists: true,
                    supports_quality_select: true,
                },
            ),
            (
                PlaybackBackend::QQMusic,
                BackendCapabilities {
                    has_cloud_history: true,
                    has_top_rank: false,
                    has_scrobble_report: false,
                    has_daily_recs: true,
                    has_personal_fm: true,
                    supports_guest_browse: true,
                    supports_playlist_write: true,
                    supports_like_track: true,
                    supports_artist_tabs: true,
                    supports_user_albums: false,
                    supports_user_artists: true,
                    supports_quality_select: true,
                },
            ),
            (
                PlaybackBackend::KuGou,
                BackendCapabilities {
                    has_cloud_history: true,
                    has_top_rank: false,
                    has_scrobble_report: false,
                    has_daily_recs: true,
                    has_personal_fm: false,
                    supports_guest_browse: true,
                    supports_playlist_write: true,
                    supports_like_track: true,
                    supports_artist_tabs: true,
                    supports_user_albums: false,
                    supports_user_artists: true,
                    supports_quality_select: true,
                },
            ),
            (
                PlaybackBackend::Local,
                BackendCapabilities {
                    has_cloud_history: false,
                    has_top_rank: false,
                    has_scrobble_report: false,
                    has_daily_recs: false,
                    has_personal_fm: false,
                    supports_guest_browse: true,
                    supports_playlist_write: false,
                    supports_like_track: false,
                    supports_artist_tabs: true,
                    supports_user_albums: true,
                    supports_user_artists: true,
                    supports_quality_select: false,
                },
            ),
            (
                PlaybackBackend::Bilibili,
                BackendCapabilities {
                    has_cloud_history: true,
                    has_top_rank: false,
                    has_scrobble_report: true,
                    has_daily_recs: true,
                    has_personal_fm: false,
                    supports_guest_browse: true,
                    supports_playlist_write: true,
                    supports_like_track: false,
                    supports_artist_tabs: true,
                    supports_user_albums: false,
                    supports_user_artists: true,
                    supports_quality_select: true,
                },
            ),
            (
                PlaybackBackend::Spotify,
                BackendCapabilities {
                    has_cloud_history: true,
                    has_top_rank: true,
                    has_scrobble_report: false,
                    has_daily_recs: true,
                    has_personal_fm: false,
                    supports_guest_browse: true,
                    supports_playlist_write: true,
                    supports_like_track: true,
                    supports_artist_tabs: true,
                    supports_user_albums: true,
                    supports_user_artists: true,
                    supports_quality_select: true,
                },
            ),
            (
                PlaybackBackend::CustomSource,
                BackendCapabilities {
                    has_cloud_history: false,
                    has_top_rank: false,
                    has_scrobble_report: false,
                    has_daily_recs: false,
                    has_personal_fm: false,
                    supports_guest_browse: true,
                    supports_playlist_write: false,
                    supports_like_track: false,
                    supports_artist_tabs: false,
                    supports_user_albums: false,
                    supports_user_artists: false,
                    supports_quality_select: true,
                },
            ),
            (PlaybackBackend::ExternalSmtc, BackendCapabilities::default()),
        ];

        for (b, want) in expected {
            let c1: &BackendCapabilities = b.capabilities();
            let c2: &BackendCapabilities = b.capabilities();
            assert!(std::ptr::eq(c1, c2), "capabilities must return static ref for {b:?}");
            assert_eq!(c1, &want, "capabilities mismatch for {b:?}");
            let adapter_caps: &BackendCapabilities = backend_for(b).capabilities();
            assert!(std::ptr::eq(adapter_caps, c1));
        }
    }
}
