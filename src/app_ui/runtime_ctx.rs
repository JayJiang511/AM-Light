//! Unified runtime context for cross-thread playback backend credentials, audio preferences,
//! active backend selectors, and disk persistence locks.
//!
//! Converges the previously scattered per-platform global `RwLock`/`Mutex` statics under
//! [`crate::sync_guard::TrackedMutex`] so the UI freeze watchdog can inspect lock ownership
//! lock-free and prevent unbounded deadlocks.

use crate::am_agent;
use crate::am_import;
use crate::audio_viz;
use crate::backends::{
    BackendFetchContext, BackendId, BilibiliCdnPref, BilibiliQuality, KuGouQuality, LocalNasSource,
    NetEaseQuality, PlaybackBackend, QQQuality, SpotifyQuality,
};
use crate::native_player;
use crate::spotify_player;
use crate::sync_guard::{TrackedGuard, TrackedMutex};
use crate::web_am_player;
use once_cell::sync::Lazy;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU16, Ordering};
use std::time::Duration;

use super::AppSettings;

const DISK_LOCK_TIMEOUT: Duration = Duration::from_secs(15);

static ACTIVE_PLAYBACK_BACKEND: AtomicU16 = AtomicU16::new(0);
static ACTIVE_PLAYING_BACKEND: AtomicU16 = AtomicU16::new(0);

/// Consolidated runtime credentials & quality preferences synchronized from [`AppSettings`].
///
/// Accessed exclusively through short-lived snapshots (never held across `.await` or I/O).
#[derive(Clone, Debug)]
pub(in crate::app_ui) struct BackendRuntimeContext {
    pub am_pending_paths: HashMap<String, PathBuf>,
    pub ne_cookie: String,
    pub ne_quality: NetEaseQuality,
    pub qq_cookie: String,
    pub qq_quality: QQQuality,
    pub kugou_cookie: String,
    pub kugou_quality: KuGouQuality,
    pub kugou_uid: u64,
    pub local_sources: Vec<LocalNasSource>,
    pub bili_cookie: String,
    pub bili_quality: BilibiliQuality,
    pub bili_cdn_pref: BilibiliCdnPref,
    pub bili_prefer_dolby: bool,
    pub spotify_token: String,
    pub spotify_quality: SpotifyQuality,
    pub custom_source_quality: crate::custom_sources::CustomSourceQuality,
}

impl Default for BackendRuntimeContext {
    fn default() -> Self {
        Self {
            am_pending_paths: HashMap::new(),
            ne_cookie: String::new(),
            ne_quality: NetEaseQuality::ExHigh,
            qq_cookie: String::new(),
            qq_quality: QQQuality::Mp3_320,
            kugou_cookie: String::new(),
            kugou_quality: KuGouQuality::Mp3_320,
            kugou_uid: 0,
            local_sources: Vec::new(),
            bili_cookie: String::new(),
            bili_quality: BilibiliQuality::High192k,
            bili_cdn_pref: BilibiliCdnPref::Auto,
            bili_prefer_dolby: false,
            spotify_token: String::new(),
            spotify_quality: SpotifyQuality::High256,
            custom_source_quality: crate::custom_sources::CustomSourceQuality::K320,
        }
    }
}

static BACKEND_RUNTIME_CTX: Lazy<TrackedMutex<BackendRuntimeContext>> = Lazy::new(|| {
    TrackedMutex::new(
        "app_ui::BACKEND_RUNTIME_CTX",
        BackendRuntimeContext::default(),
    )
});

static PENDING_SYNC_DISK_LOCK: Lazy<TrackedMutex<()>> =
    Lazy::new(|| TrackedMutex::new("app_ui::PENDING_SYNC_DISK", ()));

static VIRTUAL_PL_DISK_LOCK: Lazy<TrackedMutex<()>> =
    Lazy::new(|| TrackedMutex::new("app_ui::VIRTUAL_PL_DISK", ()));

#[inline]
fn with_ctx<R>(site: &'static str, f: impl FnOnce(&BackendRuntimeContext) -> R) -> Option<R> {
    BACKEND_RUNTIME_CTX
        .recover_poisoned_and_log(site)
        .ok()
        .map(|guard| f(&guard))
}

#[inline]
fn with_ctx_mut<R>(
    site: &'static str,
    f: impl FnOnce(&mut BackendRuntimeContext) -> R,
) -> Option<R> {
    BACKEND_RUNTIME_CTX
        .recover_poisoned_and_log(site)
        .ok()
        .map(|mut guard| f(&mut guard))
}

pub fn set_active_playback_backend_id(id: BackendId) {
    ACTIVE_PLAYBACK_BACKEND.store(id.raw(), Ordering::Release);
}

pub fn get_active_playback_backend_id() -> BackendId {
    BackendId(ACTIVE_PLAYBACK_BACKEND.load(Ordering::Acquire))
}

pub fn set_active_playing_backend_id(id: BackendId) {
    ACTIVE_PLAYING_BACKEND.store(id.raw(), Ordering::Release);
}

pub fn get_active_playing_backend_id() -> BackendId {
    BackendId(ACTIVE_PLAYING_BACKEND.load(Ordering::Acquire))
}

pub fn set_active_playback_backend(b: PlaybackBackend) {
    set_active_playback_backend_id(BackendId::from_builtin(b));
}

pub fn get_active_playback_backend() -> PlaybackBackend {
    get_active_playback_backend_id()
        .as_builtin()
        .unwrap_or(PlaybackBackend::CustomSource)
}

pub fn set_active_playing_backend(b: PlaybackBackend) {
    set_active_playing_backend_id(BackendId::from_builtin(b));
}

pub fn get_active_playing_backend() -> PlaybackBackend {
    get_active_playing_backend_id()
        .as_builtin()
        .unwrap_or(PlaybackBackend::CustomSource)
}

pub fn active_netease_cookie() -> Option<String> {
    with_ctx("runtime_ctx::active_netease_cookie", |c| {
        c.ne_cookie.clone()
    })
    .filter(|s| !s.trim().is_empty())
}

pub fn active_qq_cookie() -> Option<String> {
    with_ctx("runtime_ctx::active_qq_cookie", |c| c.qq_cookie.clone())
        .filter(|s| !s.trim().is_empty())
}

pub fn active_bili_cookie() -> Option<String> {
    with_ctx("runtime_ctx::active_bili_cookie", |c| c.bili_cookie.clone())
        .filter(|s| !s.trim().is_empty())
}

pub fn active_bili_cdn_pref() -> BilibiliCdnPref {
    with_ctx("runtime_ctx::active_bili_cdn_pref", |c| c.bili_cdn_pref)
        .unwrap_or(BilibiliCdnPref::Auto)
}

pub fn active_bili_prefer_dolby() -> bool {
    with_ctx("runtime_ctx::active_bili_prefer_dolby", |c| {
        c.bili_prefer_dolby
    })
    .unwrap_or(false)
}

pub fn active_spotify_quality() -> SpotifyQuality {
    with_ctx("runtime_ctx::active_spotify_quality", |c| c.spotify_quality)
        .unwrap_or(SpotifyQuality::High256)
}

pub fn sync_am_pending_runtime_paths(entries: &[am_import::AmPendingSyncEntry]) {
    let _ = with_ctx_mut("runtime_ctx::sync_am_pending_runtime_paths", |c| {
        c.am_pending_paths.clear();
        for e in entries {
            let trimmed = e.staged_path.trim();
            if !e.id.is_empty() && !trimmed.is_empty() {
                c.am_pending_paths
                    .insert(e.id.clone(), PathBuf::from(trimmed));
            }
        }
    });
}

pub(in crate::app_ui) fn am_pending_path(entry_id: &str) -> Option<PathBuf> {
    with_ctx("runtime_ctx::am_pending_path", |c| {
        c.am_pending_paths.get(entry_id).cloned()
    })
    .flatten()
}

pub(in crate::app_ui) fn local_sources_snapshot() -> Vec<LocalNasSource> {
    with_ctx("runtime_ctx::local_sources_snapshot", |c| {
        c.local_sources.clone()
    })
    .unwrap_or_default()
}

pub(in crate::app_ui) fn bili_stream_creds() -> (Option<String>, BilibiliQuality, BilibiliCdnPref, bool) {
    with_ctx("runtime_ctx::bili_stream_creds", |c| {
        let ck = if c.bili_cookie.is_empty() {
            None
        } else {
            Some(c.bili_cookie.clone())
        };
        (ck, c.bili_quality, c.bili_cdn_pref, c.bili_prefer_dolby)
    })
    .unwrap_or((
        None,
        BilibiliQuality::High192k,
        BilibiliCdnPref::Auto,
        false,
    ))
}

pub(in crate::app_ui) fn netease_stream_creds() -> (Option<String>, NetEaseQuality) {
    with_ctx("runtime_ctx::netease_stream_creds", |c| {
        let ck = if c.ne_cookie.is_empty() {
            None
        } else {
            Some(c.ne_cookie.clone())
        };
        (ck, c.ne_quality)
    })
    .unwrap_or((None, NetEaseQuality::ExHigh))
}

pub(in crate::app_ui) fn qq_stream_creds() -> (Option<String>, QQQuality) {
    with_ctx("runtime_ctx::qq_stream_creds", |c| {
        let ck = if c.qq_cookie.is_empty() {
            None
        } else {
            Some(c.qq_cookie.clone())
        };
        (ck, c.qq_quality)
    })
    .unwrap_or((None, QQQuality::Mp3_320))
}

pub(in crate::app_ui) fn kugou_stream_creds() -> (Option<String>, KuGouQuality) {
    with_ctx("runtime_ctx::kugou_stream_creds", |c| {
        let ck = if c.kugou_cookie.trim().is_empty() {
            None
        } else {
            Some(c.kugou_cookie.clone())
        };
        (ck, c.kugou_quality)
    })
    .unwrap_or((None, KuGouQuality::Mp3_320))
}

pub(in crate::app_ui) fn custom_source_quality() -> crate::custom_sources::CustomSourceQuality {
    with_ctx("runtime_ctx::custom_source_quality", |c| c.custom_source_quality)
        .unwrap_or(crate::custom_sources::CustomSourceQuality::K320)
}

pub(in crate::app_ui) fn fetch_context_for(backend: PlaybackBackend) -> BackendFetchContext {
    with_ctx("runtime_ctx::fetch_context_for", |c| match backend {
        PlaybackBackend::NetEase => BackendFetchContext {
            cookie_or_token: (!c.ne_cookie.trim().is_empty()).then(|| c.ne_cookie.clone()),
            ..BackendFetchContext::default()
        },
        PlaybackBackend::QQMusic => BackendFetchContext {
            cookie_or_token: (!c.qq_cookie.trim().is_empty()).then(|| c.qq_cookie.clone()),
            ..BackendFetchContext::default()
        },
        PlaybackBackend::KuGou => BackendFetchContext {
            cookie_or_token: (!c.kugou_cookie.trim().is_empty()).then(|| c.kugou_cookie.clone()),
            uid: c.kugou_uid,
            ..BackendFetchContext::default()
        },
        PlaybackBackend::Bilibili => BackendFetchContext {
            cookie_or_token: (!c.bili_cookie.trim().is_empty()).then(|| c.bili_cookie.clone()),
            ..BackendFetchContext::default()
        },
        PlaybackBackend::Spotify => {
            let trimmed = c.spotify_token.trim();
            BackendFetchContext {
                cookie_or_token: (!trimmed.is_empty()).then(|| trimmed.to_string()),
                ..BackendFetchContext::default()
            }
        }
        PlaybackBackend::Local => BackendFetchContext {
            local_sources: c.local_sources.clone(),
            ..BackendFetchContext::default()
        },
        PlaybackBackend::AppleMusicNative
        | PlaybackBackend::AppleMusicWeb
        | PlaybackBackend::CustomSource
        | PlaybackBackend::ExternalSmtc => BackendFetchContext::default(),
    })
    .unwrap_or_default()
}

pub(in crate::app_ui) fn sync_backend_runtime_globals(s: &AppSettings) {
    set_active_playback_backend(s.playback_backend);
    crate::kugou_api::seed_device_identity(&s.kugou_dfid, &s.kugou_mid);
    let _ = with_ctx_mut("runtime_ctx::sync_backend_runtime_globals", |c| {
        c.ne_cookie = s.netease_cookie.clone();
        c.ne_quality = s.netease_quality;
        c.qq_cookie = s.qq_cookie.clone();
        c.qq_quality = s.qq_quality;
        c.kugou_cookie = s.kugou_cookie.clone();
        c.kugou_quality = s.kugou_quality;
        c.kugou_uid = s.kugou_uid;
        c.local_sources = s.local_sources.clone();
        c.bili_cookie = s.bili_cookie.clone();
        c.bili_quality = s.bili_quality;
        c.bili_cdn_pref = s.bili_cdn_pref;
        c.bili_prefer_dolby = s.bili_prefer_dolby;
        c.spotify_token = s.spotify_token.clone();
        c.spotify_quality = s.spotify_quality;
        c.custom_source_quality = s.custom_source_quality;
    });
    let vol = if s.playback_volume.is_finite() {
        s.playback_volume.clamp(0.0, 1.0)
    } else {
        0.75
    };
    am_agent::set_saved_volume(vol);
    crate::native_player::set_bitperfect_enabled(s.local_bitperfect_enabled);
    native_player::set_saved_volume(vol);
    web_am_player::set_saved_volume(vol);
    spotify_player::set_saved_volume(vol);
    spotify_player::set_quality(s.spotify_quality);
    if s.follow_system_default_output || s.preferred_output_device_id.trim().is_empty() {
        audio_viz::set_preferred_output_device_id(None);
    } else {
        audio_viz::set_preferred_output_device_id(Some(s.preferred_output_device_id.clone()));
    }
}

pub(in crate::app_ui) fn lock_pending_sync_disk(
    site: &'static str,
) -> Option<TrackedGuard<'static, ()>> {
    PENDING_SYNC_DISK_LOCK
        .recover_poisoned_timeout(DISK_LOCK_TIMEOUT, site)
        .ok()
}

pub(in crate::app_ui) fn lock_virtual_pl_disk(
    site: &'static str,
) -> Option<TrackedGuard<'static, ()>> {
    VIRTUAL_PL_DISK_LOCK
        .recover_poisoned_timeout(DISK_LOCK_TIMEOUT, site)
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync_guard;

    #[test]
    fn runtime_ctx_sync_roundtrip_and_tracked_mutex_telemetry() {
        let prev_be = get_active_playback_backend();
        let prev_ctx = with_ctx("test::snapshot_prev", |c| c.clone()).unwrap_or_default();

        let mut s = AppSettings::default();
        s.playback_backend = PlaybackBackend::Bilibili;
        s.netease_cookie = "MUSIC_U=ne_test".to_string();
        s.netease_quality = NetEaseQuality::Lossless;
        s.qq_cookie = "uin=12345; qm_keyst=qq_test".to_string();
        s.qq_quality = QQQuality::Flac;
        s.bili_cookie = "SESSDATA=bili_test".to_string();
        s.bili_quality = BilibiliQuality::HiResFlac;
        s.bili_cdn_pref = BilibiliCdnPref::Ali;
        s.bili_prefer_dolby = true;
        s.spotify_token = "  sp_token_123  ".to_string();
        s.spotify_quality = SpotifyQuality::Standard128;

        sync_backend_runtime_globals(&s);

        assert_eq!(get_active_playback_backend(), PlaybackBackend::Bilibili);
        assert_eq!(active_netease_cookie().as_deref(), Some("MUSIC_U=ne_test"));
        assert_eq!(
            active_qq_cookie().as_deref(),
            Some("uin=12345; qm_keyst=qq_test")
        );
        assert_eq!(active_bili_cookie().as_deref(), Some("SESSDATA=bili_test"));
        assert_eq!(active_bili_cdn_pref(), BilibiliCdnPref::Ali);
        assert!(active_bili_prefer_dolby());
        assert_eq!(active_spotify_quality(), SpotifyQuality::Standard128);

        assert_eq!(
            netease_stream_creds(),
            (Some("MUSIC_U=ne_test".to_string()), NetEaseQuality::Lossless)
        );
        assert_eq!(
            qq_stream_creds(),
            (
                Some("uin=12345; qm_keyst=qq_test".to_string()),
                QQQuality::Flac
            )
        );
        assert_eq!(
            bili_stream_creds(),
            (
                Some("SESSDATA=bili_test".to_string()),
                BilibiliQuality::HiResFlac,
                BilibiliCdnPref::Ali,
                true
            )
        );

        let sp_ctx = fetch_context_for(PlaybackBackend::Spotify);
        assert_eq!(sp_ctx.cookie_or_token.as_deref(), Some("sp_token_123"));
        let ne_ctx = fetch_context_for(PlaybackBackend::NetEase);
        assert_eq!(ne_ctx.cookie_or_token.as_deref(), Some("MUSIC_U=ne_test"));

        {
            let _g = BACKEND_RUNTIME_CTX
                .recover_poisoned_and_log("test::inspect_held_ctx")
                .expect("acquire BACKEND_RUNTIME_CTX");
            let held = sync_guard::snapshot_held_locks();
            assert!(
                held.iter().any(|h| h.name == "app_ui::BACKEND_RUNTIME_CTX"
                    && h.held_at == "test::inspect_held_ctx"),
                "BACKEND_RUNTIME_CTX must appear in lock-free watchdog telemetry while held"
            );
        }

        // Restore previous state so single-threaded sibling tests see clean defaults.
        set_active_playback_backend(prev_be);
        let _ = with_ctx_mut("test::restore_prev", |c| *c = prev_ctx);
    }

    #[test]
    fn disk_locks_report_watchdog_telemetry_and_release_cleanly() {
        {
            let _g1 = lock_pending_sync_disk("test::pending_sync_disk")
                .expect("acquire PENDING_SYNC_DISK");
            let _g2 = lock_virtual_pl_disk("test::virtual_pl_disk")
                .expect("acquire VIRTUAL_PL_DISK");
            let held = sync_guard::snapshot_held_locks();
            assert!(
                held.iter().any(|h| h.name == "app_ui::PENDING_SYNC_DISK"
                    && h.held_at == "test::pending_sync_disk"),
                "PENDING_SYNC_DISK must be visible in TrackedMutex registry"
            );
            assert!(
                held.iter().any(|h| h.name == "app_ui::VIRTUAL_PL_DISK"
                    && h.held_at == "test::virtual_pl_disk"),
                "VIRTUAL_PL_DISK must be visible in TrackedMutex registry"
            );
        }

        let after = sync_guard::snapshot_held_locks();
        assert!(!after.iter().any(|h| h.name == "app_ui::PENDING_SYNC_DISK"));
        assert!(!after.iter().any(|h| h.name == "app_ui::VIRTUAL_PL_DISK"));
    }

    #[test]
    fn runtime_ctx_backend_id_roundtrip_and_dynamic_fallback() {
        struct RestoreGuard {
            playback: BackendId,
            playing: BackendId,
        }
        impl Drop for RestoreGuard {
            fn drop(&mut self) {
                set_active_playback_backend_id(self.playback);
                set_active_playing_backend_id(self.playing);
            }
        }
        let _guard = RestoreGuard {
            playback: get_active_playback_backend_id(),
            playing: get_active_playing_backend_id(),
        };

        for b in PlaybackBackend::ALL {
            let id = BackendId::from_builtin(b);
            set_active_playback_backend_id(id);
            assert_eq!(get_active_playback_backend_id(), id);
            assert_eq!(get_active_playback_backend(), b);

            set_active_playing_backend(b);
            assert_eq!(get_active_playing_backend_id(), id);
            assert_eq!(get_active_playing_backend(), b);
        }

        for dyn_id in [BackendId(42), BackendId(1024), BackendId(u16::MAX)] {
            set_active_playback_backend_id(dyn_id);
            assert_eq!(get_active_playback_backend_id(), dyn_id);
            assert_eq!(get_active_playback_backend(), PlaybackBackend::CustomSource);

            set_active_playing_backend_id(dyn_id);
            assert_eq!(get_active_playing_backend_id(), dyn_id);
            assert_eq!(get_active_playing_backend(), PlaybackBackend::CustomSource);
        }
    }
}
