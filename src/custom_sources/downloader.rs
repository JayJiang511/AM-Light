//! Concurrent streaming Track Download Manager (`支持下载`) for AM-Light.
//!
//! Features:
//! - Downloads tracks from Custom Audio Sources (resolving real URL + headers via QuickJS) AND
//!   built-in direct-stream backends (NetEase, QQ Music, Bilibili, or direct HTTP(S) URLs).
//! - Max 2 concurrent downloads guarded by a `tokio::sync::Semaphore`.
//! - Streaming chunked download via `reqwest` with live progress updates (`received_bytes` / `total_bytes`).
//! - Atomic `.part` staging + `std::fs::rename` on completion so interrupted/cancelled downloads
//!   never leave corrupted audio files behind.
//! - Windows-safe filename sanitization (`<Artist> - <Title>.<ext>`) stripping illegal characters,
//!   handling reserved device names (`CON`, `PRN`, `AUX`, `NUL`, `COM1..9`, `LPT1..9`), and
//!   automatically deduplicating colliding filenames (`(1)`, `(2)`, ...).

use crate::am_agent::AgentTrackInput;
use crate::backends::ResolvedAudioStream;
use once_cell::sync::Lazy;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::Semaphore;

/// Maximum concurrent track downloads allowed at once.
pub const MAX_CONCURRENT_DOWNLOADS: usize = 2;

static NEXT_DOWNLOAD_TASK_ID: AtomicU64 = AtomicU64::new(1);
static DOWNLOAD_SEMAPHORE: Lazy<Arc<Semaphore>> =
    Lazy::new(|| Arc::new(Semaphore::new(MAX_CONCURRENT_DOWNLOADS)));

/// Live lifecycle status of a track download task.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DownloadTaskStatus {
    Queued,
    Downloading {
        received_bytes: u64,
        total_bytes: Option<u64>,
    },
    Completed {
        path: String,
    },
    Failed {
        error: String,
    },
    Cancelled,
}

impl DownloadTaskStatus {
    pub fn is_active(&self) -> bool {
        matches!(self, Self::Queued | Self::Downloading { .. })
    }

    pub fn progress_fraction(&self) -> f32 {
        match self {
            Self::Queued => 0.0,
            Self::Downloading {
                received_bytes,
                total_bytes: Some(total),
            } if *total > 0 => (*received_bytes as f32 / *total as f32).clamp(0.0, 1.0),
            Self::Downloading { .. } => 0.15,
            Self::Completed { .. } => 1.0,
            Self::Failed { .. } | Self::Cancelled => 0.0,
        }
    }
}

/// Snapshot of one track download task rendered in the Download Queue UI.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DownloadTaskSnapshot {
    pub task_id: u64,
    pub track: AgentTrackInput,
    pub quality: String,
    pub target_dir: String,
    pub file_name: String,
    pub status: DownloadTaskStatus,
    pub created_at_unix: u64,
}

/// Source stream resolution mode for a download request.
#[derive(Clone, Debug)]
pub enum DownloadStreamSpec {
    /// Already resolved stream (used by direct URL downloads and deterministic tests).
    Resolved(ResolvedAudioStream),
    /// Resolve dynamically using track ID prefix (CustomSource / NetEase / QQ / Bilibili).
    ResolveByTrack {
        quality: String,
        netease_cookie: Option<String>,
        netease_quality: crate::backends::NetEaseQuality,
        qq_cookie: Option<String>,
        qq_quality: crate::backends::QQQuality,
        kugou_cookie: Option<String>,
        kugou_quality: crate::backends::KuGouQuality,
        bili_cookie: Option<String>,
        bili_quality: crate::backends::BilibiliQuality,
        bili_cdn_pref: crate::backends::BilibiliCdnPref,
        bili_prefer_dolby: bool,
    },
}

struct ManagedTaskEntry {
    snapshot: DownloadTaskSnapshot,
    cancel: Arc<AtomicBool>,
    spec: DownloadStreamSpec,
}

static DOWNLOAD_TASKS: Lazy<Mutex<Vec<ManagedTaskEntry>>> = Lazy::new(|| Mutex::new(Vec::new()));
static DOWNLOAD_STATE_REV: AtomicU64 = AtomicU64::new(0);

/// Returns a monotonically increasing revision counter bumped on every download state change.
pub fn download_state_rev() -> u64 {
    DOWNLOAD_STATE_REV.load(Ordering::Acquire)
}

fn bump_rev() {
    DOWNLOAD_STATE_REV.fetch_add(1, Ordering::AcqRel);
}

fn now_unix_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Resolves the effective download directory from user setting (falling back to sandbox-safe default).
pub fn resolve_download_dir(configured: &str) -> PathBuf {
    let trimmed = configured.trim();
    if !trimmed.is_empty() {
        return PathBuf::from(trimmed);
    }
    crate::paths::default_track_downloads_dir()
}

fn is_windows_reserved_name(stem: &str) -> bool {
    let upper = stem.trim().trim_end_matches('.').to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

/// Sanitizes a single filename component (artist or title) for Windows NTFS/FAT filesystems.
pub fn sanitize_filename_component(raw: &str, fallback: &str) -> String {
    let mut cleaned = String::with_capacity(raw.len());
    let mut prev_space = false;
    for ch in raw.chars() {
        let mapped = if ch.is_control()
            || matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
        {
            '_'
        } else {
            ch
        };
        if mapped.is_whitespace() {
            if !prev_space {
                cleaned.push(' ');
                prev_space = true;
            }
        } else {
            cleaned.push(mapped);
            prev_space = false;
        }
    }
    let trimmed = cleaned
        .trim()
        .trim_matches('.')
        .trim_end_matches(|c: char| c == ' ' || c == '.');
    let mut out: String = trimmed.chars().take(68).collect();
    out = out.trim().trim_end_matches('.').to_string();
    if out.is_empty() || out.chars().all(|c| c == '_') {
        fallback.to_string()
    } else if is_windows_reserved_name(&out) {
        format!("{out}_track")
    } else {
        out
    }
}

/// Sanitizes an audio file extension (`flac`, `mp3`, `m4a`, `ogg`, `wav`, `aac`, `opus`).
pub fn sanitize_audio_ext(raw_ext: &str) -> String {
    let cleaned: String = raw_ext
        .trim()
        .trim_start_matches('.')
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    match cleaned.as_str() {
        "mp3" | "flac" | "m4a" | "aac" | "ogg" | "opus" | "wav" | "alac" => cleaned,
        "mp4" => "m4a".to_string(),
        _ => "mp3".to_string(),
    }
}

/// Builds a sanitized `<Artist> - <Title>.<ext>` filename (without directory).
pub fn build_sanitized_track_filename(artist: &str, title: &str, ext: &str) -> String {
    let safe_artist = sanitize_filename_component(artist, "未知艺人");
    let safe_title = sanitize_filename_component(title, "未命名曲目");
    let safe_ext = sanitize_audio_ext(ext);
    let mut stem = format!("{safe_artist} - {safe_title}");
    if is_windows_reserved_name(&stem) {
        stem.push_str("_track");
    }
    format!("{stem}.{safe_ext}")
}

/// Resolves a collision-free final path inside `dir`, appending ` (1)`, ` (2)`, ... if the file
/// or its `.part` temp staging file already exists.
pub fn allocate_unique_download_path(dir: &Path, artist: &str, title: &str, ext: &str) -> PathBuf {
    let safe_ext = sanitize_audio_ext(ext);
    let base_name = build_sanitized_track_filename(artist, title, &safe_ext);
    let stem = base_name
        .strip_suffix(&format!(".{safe_ext}"))
        .unwrap_or(&base_name);

    let first = dir.join(&base_name);
    if !first.exists() && !part_path_for(&first).exists() {
        return first;
    }
    for n in 1..=999u32 {
        let candidate = dir.join(format!("{stem} ({n}).{safe_ext}"));
        if !candidate.exists() && !part_path_for(&candidate).exists() {
            return candidate;
        }
    }
    dir.join(format!("{stem}_{}.{safe_ext}", now_unix_secs()))
}

/// Returns the `.part` atomic staging path corresponding to `final_path`.
pub fn part_path_for(final_path: &Path) -> PathBuf {
    let mut os = final_path.as_os_str().to_os_string();
    os.push(".part");
    PathBuf::from(os)
}

/// Lists all tracked download tasks (newest first).
pub fn list_download_tasks() -> Vec<DownloadTaskSnapshot> {
    let guard = DOWNLOAD_TASKS
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let mut out: Vec<DownloadTaskSnapshot> = guard.iter().map(|e| e.snapshot.clone()).collect();
    out.reverse();
    out
}

/// Replaces task list (test/proof-shot helper only).
pub fn set_tasks_for_preview(tasks: Vec<DownloadTaskSnapshot>) {
    let mut guard = DOWNLOAD_TASKS
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    guard.clear();
    for snap in tasks {
        guard.push(ManagedTaskEntry {
            snapshot: snap,
            cancel: Arc::new(AtomicBool::new(false)),
            spec: DownloadStreamSpec::Resolved(ResolvedAudioStream::default()),
        });
    }
    bump_rev();
}

/// Cancels an active or queued download task by `task_id`.
pub fn cancel_download_task(task_id: u64) -> bool {
    let mut guard = DOWNLOAD_TASKS
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if let Some(entry) = guard.iter_mut().find(|e| e.snapshot.task_id == task_id) {
        entry.cancel.store(true, Ordering::Release);
        if matches!(entry.snapshot.status, DownloadTaskStatus::Queued) {
            entry.snapshot.status = DownloadTaskStatus::Cancelled;
        }
        bump_rev();
        return true;
    }
    false
}

/// Clears finished (`Completed`, `Failed`, `Cancelled`) entries from the queue view.
pub fn clear_finished_downloads() -> usize {
    let mut guard = DOWNLOAD_TASKS
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let before = guard.len();
    guard.retain(|e| e.snapshot.status.is_active());
    let removed = before.saturating_sub(guard.len());
    if removed > 0 {
        bump_rev();
    }
    removed
}

fn update_task_status(
    task_id: u64,
    status: DownloadTaskStatus,
    file_name: Option<String>,
) {
    let mut guard = DOWNLOAD_TASKS
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if let Some(entry) = guard.iter_mut().find(|e| e.snapshot.task_id == task_id) {
        entry.snapshot.status = status;
        if let Some(fname) = file_name {
            entry.snapshot.file_name = fname;
        }
        bump_rev();
    }
}

/// Resolves a direct stream for any supported track backend (`cs:`, `ne:`, `qq:`, `bili:`, or `http(s)://`).
async fn resolve_download_stream(
    track: &AgentTrackInput,
    spec: &DownloadStreamSpec,
) -> Result<ResolvedAudioStream, String> {
    match spec {
        DownloadStreamSpec::Resolved(stream) => Ok(stream.clone()),
        DownloadStreamSpec::ResolveByTrack {
            quality,
            netease_cookie,
            netease_quality,
            qq_cookie,
            qq_quality,
            kugou_cookie,
            kugou_quality,
            bili_cookie,
            bili_quality,
            bili_cdn_pref,
            bili_prefer_dolby,
        } => {
            let id = track.id.trim();
            if id.starts_with("http://") || id.starts_with("https://") {
                let _ = super::js_runtime::validate_http_url(id)?;
                return Ok(ResolvedAudioStream {
                    url: id.to_string(),
                    file_ext: "mp3".to_string(),
                    quality_label: quality.clone(),
                    ..Default::default()
                });
            }
            if id.starts_with("cs:") {
                return super::resolve_track_stream_for_playback(track, quality).await;
            }
            if id.starts_with("ne:") || track.kind.as_deref() == Some("ne-song") {
                match crate::netease_api::resolve_song_stream(
                    id,
                    *netease_quality,
                    netease_cookie.as_deref(),
                )
                .await
                {
                    Ok(s) if !s.is_trial => return Ok(s),
                    Ok(trial_stream) => {
                        if let Ok(cs) =
                            super::try_resolve_with_active_custom_source(track, quality).await
                        {
                            return Ok(cs);
                        }
                        return Ok(trial_stream);
                    }
                    Err(e) => {
                        if let Ok(cs) =
                            super::try_resolve_with_active_custom_source(track, quality).await
                        {
                            return Ok(cs);
                        }
                        return Err(e);
                    }
                }
            }
            if id.starts_with("qq:") || track.kind.as_deref() == Some("qq-song") {
                match crate::qq_api::resolve_song_stream(
                    id,
                    track.catalog_id.as_deref(),
                    *qq_quality,
                    qq_cookie.as_deref(),
                )
                .await
                {
                    Ok(s) if !s.is_trial => return Ok(s),
                    Ok(trial_stream) => {
                        if let Ok(cs) =
                            super::try_resolve_with_active_custom_source(track, quality).await
                        {
                            return Ok(cs);
                        }
                        return Ok(trial_stream);
                    }
                    Err(e) => {
                        if let Ok(cs) =
                            super::try_resolve_with_active_custom_source(track, quality).await
                        {
                            return Ok(cs);
                        }
                        return Err(e);
                    }
                }
            }
            if id.starts_with("kg:") || track.kind.as_deref() == Some("kg-song") {
                return crate::kugou_api::resolve_song_stream(
                    id,
                    track.catalog_id.as_deref(),
                    *kugou_quality,
                    kugou_cookie.as_deref(),
                )
                .await;
            }
            if id.starts_with("bili:") || track.kind.as_deref() == Some("bili-audio") {
                let opts = crate::bilibili_api::BiliStreamResolveOpts {
                    quality: *bili_quality,
                    cdn_pref: *bili_cdn_pref,
                    prefer_dolby: *bili_prefer_dolby,
                };
                return crate::bilibili_api::resolve_audio_stream_with_opts(
                    id,
                    bili_cookie.as_deref(),
                    opts,
                )
                .await;
            }
            // Fallback: try active custom JS source if enabled
            super::try_resolve_with_active_custom_source(track, quality)
                .await
                .map_err(|_| "当前曲目暂不支持直接下载（请切换至自定义音源 / 网易云 / QQ / B 站）".to_string())
        }
    }
}

/// Streams `stream` to `target_dir/<Artist> - <Title>.<ext>` via a `.part` temp file + atomic rename,
/// invoking `on_progress(received_bytes, total_bytes)` on every chunk and honoring `cancel`.
pub async fn download_stream_to_dir<F>(
    stream: &ResolvedAudioStream,
    artist: &str,
    title: &str,
    target_dir: &Path,
    cancel: Arc<AtomicBool>,
    mut on_progress: F,
) -> Result<PathBuf, String>
where
    F: FnMut(u64, Option<u64>),
{
    if cancel.load(Ordering::Acquire) {
        return Err("CANCELLED".to_string());
    }
    let parsed_url = super::js_runtime::validate_http_url(&stream.url)?;
    fs::create_dir_all(target_dir).map_err(|e| format!("无法创建下载目录: {e}"))?;

    let ext = if !stream.file_ext.trim().is_empty() {
        sanitize_audio_ext(&stream.file_ext)
    } else {
        let low_path = parsed_url.path().to_ascii_lowercase();
        let inferred = low_path
            .rsplit('.')
            .next()
            .unwrap_or("mp3");
        sanitize_audio_ext(inferred)
    };
    let final_path = allocate_unique_download_path(target_dir, artist, title, &ext);
    let part_path = part_path_for(&final_path);

    let is_loopback = parsed_url
        .host_str()
        .is_some_and(|h| h.eq_ignore_ascii_case("localhost") || h == "127.0.0.1" || h == "[::1]");
    let client = if is_loopback {
        crate::http_client::local_cdp()
    } else {
        crate::http_client::long_transfer()
    };

    let mut req = client.get(parsed_url);
    if !stream.referer.trim().is_empty() {
        req = req.header(reqwest::header::REFERER, stream.referer.trim());
    }
    if let Some(ref cookie) = stream.cookie {
        if !cookie.trim().is_empty() {
            req = req.header(reqwest::header::COOKIE, cookie.trim());
        }
    }
    let mut seen_headers: HashMap<String, ()> = HashMap::new();
    for (k, v) in &stream.extra_headers {
        let key = k.trim();
        if key.is_empty() || seen_headers.contains_key(&key.to_ascii_lowercase()) {
            continue;
        }
        seen_headers.insert(key.to_ascii_lowercase(), ());
        if let (Ok(hn), Ok(hv)) = (
            reqwest::header::HeaderName::from_bytes(key.as_bytes()),
            reqwest::header::HeaderValue::from_str(v),
        ) {
            req = req.header(hn, hv);
        }
    }

    let mut resp = req
        .send()
        .await
        .map_err(|e| format!("连接音频流失败: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("下载失败：HTTP {}", resp.status().as_u16()));
    }
    let total_bytes = resp.content_length();
    on_progress(0, total_bytes);

    let raw_file = fs::File::create(&part_path)
        .map_err(|e| format!("创建临时下载文件失败: {e}"))?;
    let mut file = BufWriter::with_capacity(64 * 1024, raw_file);

    let mut received: u64 = 0;
    let write_res: Result<(), String> = async {
        while let Some(chunk) = resp
            .chunk()
            .await
            .map_err(|e| format!("下载数据中断: {e}"))?
        {
            if cancel.load(Ordering::Acquire) {
                return Err("CANCELLED".to_string());
            }
            file.write_all(&chunk)
                .map_err(|e| format!("写入本地文件失败: {e}"))?;
            received = received.saturating_add(chunk.len() as u64);
            on_progress(received, total_bytes);
        }
        file.flush()
            .map_err(|e| format!("刷新文件缓冲失败: {e}"))?;
        Ok(())
    }
    .await;

    // Close file handle before rename or cleanup (required on Windows!)
    drop(file);

    if let Err(err) = write_res {
        let _ = fs::remove_file(&part_path);
        return Err(err);
    }
    if received == 0 {
        let _ = fs::remove_file(&part_path);
        return Err("下载内容为空（0 字节）".to_string());
    }
    if cancel.load(Ordering::Acquire) {
        let _ = fs::remove_file(&part_path);
        return Err("CANCELLED".to_string());
    }

    fs::rename(&part_path, &final_path).map_err(|e| {
        let _ = fs::remove_file(&part_path);
        format!("完成下载后重命名文件失败: {e}")
    })?;

    Ok(final_path)
}

/// Enqueues a track download task onto `rt_handle`, enforcing max 2 concurrent downloads and
/// invoking `on_notify()` whenever task status or chunk progress updates.
pub fn enqueue_download_task<N>(
    rt_handle: &tokio::runtime::Handle,
    track: AgentTrackInput,
    target_dir: PathBuf,
    quality: String,
    spec: DownloadStreamSpec,
    on_notify: N,
) -> DownloadTaskSnapshot
where
    N: Fn() + Send + Sync + 'static,
{
    let task_id = NEXT_DOWNLOAD_TASK_ID.fetch_add(1, Ordering::AcqRel);
    let initial_name = build_sanitized_track_filename(&track.artist_name, &track.name, "mp3");
    let snapshot = DownloadTaskSnapshot {
        task_id,
        track: track.clone(),
        quality: quality.clone(),
        target_dir: target_dir.to_string_lossy().to_string(),
        file_name: initial_name,
        status: DownloadTaskStatus::Queued,
        created_at_unix: now_unix_secs(),
    };
    let cancel = Arc::new(AtomicBool::new(false));
    {
        let mut guard = DOWNLOAD_TASKS
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        guard.push(ManagedTaskEntry {
            snapshot: snapshot.clone(),
            cancel: Arc::clone(&cancel),
            spec: spec.clone(),
        });
        // Keep queue list bounded at 64 entries (evicting oldest non-active entries first)
        while guard.len() > 64 {
            if let Some(pos) = guard.iter().position(|e| !e.snapshot.status.is_active()) {
                guard.remove(pos);
            } else {
                break;
            }
        }
        bump_rev();
    }

    let notify = Arc::new(on_notify);
    notify();

    rt_handle.spawn(async move {
        let permit = match Arc::clone(&DOWNLOAD_SEMAPHORE).acquire_owned().await {
            Ok(p) => p,
            Err(_) => {
                update_task_status(
                    task_id,
                    DownloadTaskStatus::Failed {
                        error: "下载调度队列不可用".to_string(),
                    },
                    None,
                );
                notify();
                return;
            }
        };
        let _permit = permit;
        if cancel.load(Ordering::Acquire) {
            update_task_status(task_id, DownloadTaskStatus::Cancelled, None);
            notify();
            return;
        }

        update_task_status(
            task_id,
            DownloadTaskStatus::Downloading {
                received_bytes: 0,
                total_bytes: None,
            },
            None,
        );
        notify();

        let stream = match resolve_download_stream(&track, &spec).await {
            Ok(s) => s,
            Err(err) => {
                update_task_status(
                    task_id,
                    DownloadTaskStatus::Failed { error: err },
                    None,
                );
                notify();
                return;
            }
        };

        let mut last_notify = std::time::Instant::now() - std::time::Duration::from_secs(1);
        let notify_prog = Arc::clone(&notify);
        let res = download_stream_to_dir(
            &stream,
            &track.artist_name,
            &track.name,
            &target_dir,
            Arc::clone(&cancel),
            move |received, total| {
                let now = std::time::Instant::now();
                let is_done = total.is_some_and(|t| received >= t);
                if received == 0
                    || is_done
                    || now.duration_since(last_notify) >= std::time::Duration::from_millis(60)
                {
                    last_notify = now;
                    update_task_status(
                        task_id,
                        DownloadTaskStatus::Downloading {
                            received_bytes: received,
                            total_bytes: total,
                        },
                        None,
                    );
                    notify_prog();
                }
            },
        )
        .await;

        match res {
            Ok(final_path) => {
                let fname = final_path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .map(|s| s.to_string());
                update_task_status(
                    task_id,
                    DownloadTaskStatus::Completed {
                        path: final_path.to_string_lossy().to_string(),
                    },
                    fname,
                );
            }
            Err(e) if e == "CANCELLED" => {
                update_task_status(task_id, DownloadTaskStatus::Cancelled, None);
            }
            Err(error) => {
                update_task_status(task_id, DownloadTaskStatus::Failed { error }, None);
            }
        }
        notify();
    });

    snapshot
}

/// Retries an existing failed/cancelled download task by `task_id`.
pub fn retry_download_task<N>(
    rt_handle: &tokio::runtime::Handle,
    task_id: u64,
    on_notify: N,
) -> Option<DownloadTaskSnapshot>
where
    N: Fn() + Send + Sync + 'static,
{
    let cloned = {
        let guard = DOWNLOAD_TASKS
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        guard
            .iter()
            .find(|e| e.snapshot.task_id == task_id && !e.snapshot.status.is_active())
            .map(|e| {
                (
                    e.snapshot.track.clone(),
                    PathBuf::from(&e.snapshot.target_dir),
                    e.snapshot.quality.clone(),
                    e.spec.clone(),
                )
            })
    }?;
    Some(enqueue_download_task(
        rt_handle, cloned.0, cloned.1, cloned.2, cloned.3, on_notify,
    ))
}

/// Opens the configured track download directory in Windows Explorer (creates it if absent).
pub fn open_download_directory(configured: &str) -> Result<String, String> {
    let dir = resolve_download_dir(configured);
    let _ = std::fs::create_dir_all(&dir);
    #[cfg(target_os = "windows")]
    {
        if !crate::paths::is_test_sandbox() {
            std::process::Command::new("explorer.exe")
                .arg(&dir)
                .spawn()
                .map_err(|e| format!("打开下载目录失败: {e}"))?;
        }
        Ok(dir.to_string_lossy().to_string())
    }
    #[cfg(not(target_os = "windows"))]
    {
        Err("仅支持 Windows 平台".to_string())
    }
}
