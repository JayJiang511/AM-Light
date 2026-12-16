//! Universal Playlist JSON Exporter (`schema_version = 1`).
//!
//! Exports any AM-Light playlist, album, or track collection (across Apple Music,
//! NetEase, QQ Music, Spotify, Bilibili, Local/NAS, etc.) into a clean, versioned,
//! human-readable UTF-8 JSON document, with Windows-safe filename sanitization,
//! crash-safe atomic writes, and a native Win32 Save-As file picker.

use crate::am_agent::AgentTrackInput;
use crate::backends::PlaybackBackend;
use serde::{Deserialize, Serialize};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// Current exported playlist JSON schema version.
pub const PLAYLIST_EXPORT_SCHEMA_VERSION: u32 = 1;

/// Application identifier written into exported JSON documents.
pub const PLAYLIST_EXPORT_APP_NAME: &str = "AM-Light";

/// Maximum UTF-16 code units kept for the sanitized filename stem (before `.json`).
/// Kept conservatively below the 255-unit NTFS component limit so nested folders stay safe.
pub const MAX_EXPORT_FILENAME_STEM_UTF16: usize = 120;

/// Fallback filename stem when the playlist title is empty or consists solely of invalid chars.
pub const DEFAULT_EXPORT_FILENAME_STEM: &str = "playlist";

static ATOMIC_TMP_COUNTER: AtomicU64 = AtomicU64::new(1);

/// Top-level universal playlist JSON export document (`schema_version = 1`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PlaylistExportDocument {
    /// Schema format version (`1`).
    pub schema_version: u32,
    /// Producer application name (`"AM-Light"`).
    pub app: String,
    /// Producer application semantic version (from `Cargo.toml`).
    #[serde(default)]
    pub app_version: String,
    /// Export timestamp formatted as RFC 3339 / ISO-8601 UTC (`YYYY-MM-DDTHH:MM:SSZ`).
    pub exported_at_utc: String,
    /// Export timestamp as whole Unix seconds since `1970-01-01T00:00:00Z`.
    #[serde(default)]
    pub exported_at_unix_sec: u64,
    /// Canonical source backend identifier (e.g. `"apple_music_native"`, `"netease"`, `"spotify"`).
    pub source_backend: String,
    /// Playlist / container-level metadata.
    pub playlist: PlaylistExportMetadata,
    /// Ordered list of exported tracks (1-based `index`).
    pub tracks: Vec<PlaylistExportTrack>,
}

/// Container / playlist metadata block inside [`PlaylistExportDocument`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PlaylistExportMetadata {
    pub id: String,
    pub kind: String,
    pub title: String,
    #[serde(default)]
    pub subtitle: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub creator_name: Option<String>,
    #[serde(default)]
    pub artwork_url: Option<String>,
    pub track_count: usize,
}

/// Individual track record inside [`PlaylistExportDocument::tracks`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PlaylistExportTrack {
    /// 1-based position within the exported playlist (`1..=track_count`).
    pub index: usize,
    pub id: String,
    #[serde(default)]
    pub catalog_id: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub artist_name: String,
    #[serde(default)]
    pub album_name: String,
    #[serde(default)]
    pub duration_sec: f64,
    #[serde(default)]
    pub artwork_url: Option<String>,
    #[serde(default)]
    pub audio_traits: Vec<String>,
}

/// Borrowed input descriptor for constructing a [`PlaylistExportDocument`] cleanly from UI state.
#[derive(Clone, Copy, Debug)]
pub struct PlaylistExportInput<'a> {
    pub source_backend: &'a str,
    pub id: &'a str,
    pub kind: &'a str,
    pub title: &'a str,
    pub subtitle: &'a str,
    pub description: &'a str,
    pub creator_name: Option<&'a str>,
    pub artwork_url: Option<&'a str>,
    pub tracks: &'a [AgentTrackInput],
}

/// Maps a [`PlaybackBackend`] enum variant to its canonical, stable JSON `source_backend` identifier.
#[inline]
pub const fn backend_export_id(backend: PlaybackBackend) -> &'static str {
    match backend {
        PlaybackBackend::AppleMusicNative => "apple_music_native",
        PlaybackBackend::AppleMusicWeb => "apple_music_web",
        PlaybackBackend::NetEase => "netease",
        PlaybackBackend::QQMusic => "qq_music",
        PlaybackBackend::KuGou => "kugou",
        PlaybackBackend::Local => "local",
        PlaybackBackend::Bilibili => "bilibili",
        PlaybackBackend::Spotify => "spotify",
        PlaybackBackend::CustomSource => "custom_source",
        PlaybackBackend::ExternalSmtc => "external_smtc",
    }
}

/// Sanitizes an optional string field (trims whitespace and converts empty strings to `None`).
#[inline]
fn normalize_optional_field(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// Ensures `duration_sec` is a finite, non-negative number safe for JSON round-trips.
#[inline]
fn sanitize_duration_sec(raw: f64) -> f64 {
    if raw.is_finite() && raw >= 0.0 {
        raw
    } else {
        0.0
    }
}

/// Returns current wall-clock Unix timestamp in whole seconds (0 if clock precedes epoch).
pub fn current_unix_timestamp_sec() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Formats whole Unix seconds since `1970-01-01T00:00:00Z` as ISO-8601 UTC (`YYYY-MM-DDTHH:MM:SSZ`)
/// using Howard Hinnant's exact proleptic Gregorian civil-from-days algorithm (zero external deps).
pub fn format_unix_secs_iso8601_utc(unix_secs: u64) -> String {
    let days = (unix_secs / 86_400) as i64;
    let sod = unix_secs % 86_400;
    let hour = sod / 3_600;
    let minute = (sod % 3_600) / 60;
    let second = sod % 60;

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64; // [0, 146096]
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365; // [0, 399]
    let mut year = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let day = doy - (153 * mp + 2) / 5 + 1; // [1, 31]
    let month = if mp < 10 { mp + 3 } else { mp - 9 }; // [1, 12]
    if month <= 2 {
        year += 1;
    }

    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

impl PlaylistExportTrack {
    /// Converts an [`AgentTrackInput`] into a [`PlaylistExportTrack`] at 1-based position `index`.
    pub fn from_agent_track(index: usize, track: &AgentTrackInput) -> Self {
        Self {
            index,
            id: track.id.clone(),
            catalog_id: normalize_optional_field(track.catalog_id.as_deref()),
            kind: normalize_optional_field(track.kind.as_deref()),
            name: track.name.clone(),
            artist_name: track.artist_name.clone(),
            album_name: track.album_name.clone(),
            duration_sec: sanitize_duration_sec(track.duration_sec),
            artwork_url: normalize_optional_field(track.artwork_url.as_deref()),
            audio_traits: track.audio_traits.clone(),
        }
    }

    /// Reconstructs an [`AgentTrackInput`] from this exported track record.
    pub fn to_agent_track(&self) -> AgentTrackInput {
        AgentTrackInput {
            id: self.id.clone(),
            catalog_id: self.catalog_id.clone(),
            kind: self.kind.clone(),
            name: self.name.clone(),
            artist_name: self.artist_name.clone(),
            album_name: self.album_name.clone(),
            duration_sec: sanitize_duration_sec(self.duration_sec),
            artwork_url: self.artwork_url.clone(),
            audio_traits: self.audio_traits.clone(),
        }
    }
}

impl PlaylistExportDocument {
    /// Builds a [`PlaylistExportDocument`] stamped with the current UTC system time.
    pub fn from_input(input: PlaylistExportInput<'_>) -> Self {
        Self::from_input_at(input, current_unix_timestamp_sec())
    }

    /// Builds a [`PlaylistExportDocument`] stamped with an explicit Unix timestamp (seconds).
    pub fn from_input_at(input: PlaylistExportInput<'_>, exported_at_unix_sec: u64) -> Self {
        let tracks: Vec<PlaylistExportTrack> = input
            .tracks
            .iter()
            .enumerate()
            .map(|(i, t)| PlaylistExportTrack::from_agent_track(i + 1, t))
            .collect();
        let track_count = tracks.len();
        Self {
            schema_version: PLAYLIST_EXPORT_SCHEMA_VERSION,
            app: PLAYLIST_EXPORT_APP_NAME.to_string(),
            app_version: env!("CARGO_PKG_VERSION").to_string(),
            exported_at_utc: format_unix_secs_iso8601_utc(exported_at_unix_sec),
            exported_at_unix_sec,
            source_backend: input.source_backend.trim().to_string(),
            playlist: PlaylistExportMetadata {
                id: input.id.trim().to_string(),
                kind: input.kind.trim().to_string(),
                title: input.title.trim().to_string(),
                subtitle: input.subtitle.trim().to_string(),
                description: input.description.trim().to_string(),
                creator_name: normalize_optional_field(input.creator_name),
                artwork_url: normalize_optional_field(input.artwork_url),
                track_count,
            },
            tracks,
        }
    }

    /// Returns the recommended Windows-safe `.json` filename for this document.
    pub fn default_filename(&self) -> String {
        sanitize_export_filename(&self.playlist.title)
    }
}

/// Returns `true` for characters forbidden in Windows path components (`<>:"/\|?*`).
#[inline]
fn is_windows_forbidden_char(ch: char) -> bool {
    matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
}

/// Returns `true` if `stem` collides with a Windows reserved DOS device name
/// (`CON`, `PRN`, `AUX`, `NUL`, `COM1..9`, `LPT1..9`, including dot-suffixed forms like `CON.txt`
/// or superscript variants `COM¹`/`COM²`/`COM³`/`LPT¹`/`LPT²`/`LPT³`).
fn is_windows_reserved_device_name(stem: &str) -> bool {
    let head = stem
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end_matches(|c: char| c == ' ' || c == '\t');
    if head.is_empty() {
        return false;
    }
    let upper = head.to_ascii_uppercase();
    if matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL") {
        return true;
    }
    if let Some(rest) = upper
        .strip_prefix("COM")
        .or_else(|| upper.strip_prefix("LPT"))
    {
        let mut chars = rest.chars();
        if let (Some(digit), None) = (chars.next(), chars.next()) {
            return matches!(digit, '1'..='9' | '¹' | '²' | '³');
        }
    }
    false
}

/// Truncates `s` to at most `max_units` UTF-16 code units without splitting any scalar value.
fn truncate_to_utf16_units(s: &str, max_units: usize) -> String {
    let mut out = String::with_capacity(s.len().min(max_units * 3));
    let mut units = 0usize;
    for ch in s.chars() {
        let u = ch.len_utf16();
        if units + u > max_units {
            break;
        }
        out.push(ch);
        units += u;
    }
    out
}

/// Sanitizes an arbitrary playlist title into a Windows-safe `.json` filename.
///
/// Guarantees:
/// - Strips a trailing `.json` suffix (case-insensitive) to avoid `.json.json` duplication.
/// - Replaces Windows forbidden characters `<>:"/\|?*` with `_` and control/line-separator chars with spaces.
/// - Collapses consecutive whitespace and trims leading whitespace plus trailing dots/spaces.
/// - Falls back to `"playlist"` when empty or composed solely of forbidden/whitespace/dot chars.
/// - Caps the filename stem to [`MAX_EXPORT_FILENAME_STEM_UTF16`] UTF-16 code units without splitting UTF-8/UTF-16 characters.
/// - Guards against Windows reserved device names (`CON`, `PRN`, `AUX`, `NUL`, `COM1..9`, `LPT1..9`, including dotted prefixes) by prefixing `_`.
/// - Always ends with `.json`.
pub fn sanitize_export_filename(title: &str) -> String {
    let trimmed = title.trim();
    // Strip a trailing ".json" (case-insensitive) so passing "My List.json" doesn't double-suffix.
    let without_ext = if trimmed.len() >= 5
        && trimmed.is_char_boundary(trimmed.len() - 5)
        && trimmed[trimmed.len() - 5..].eq_ignore_ascii_case(".json")
    {
        &trimmed[..trimmed.len() - 5]
    } else {
        trimmed
    };

    let mut buf = String::with_capacity(without_ext.len());
    let mut last_was_space = false;
    let mut has_real_char = false;

    for ch in without_ext.chars() {
        if ch.is_control() || matches!(ch, '\u{2028}' | '\u{2029}') {
            if !last_was_space && !buf.is_empty() {
                buf.push(' ');
                last_was_space = true;
            }
        } else if is_windows_forbidden_char(ch) {
            buf.push('_');
            last_was_space = false;
        } else if ch.is_whitespace() {
            if !last_was_space && !buf.is_empty() {
                buf.push(' ');
                last_was_space = true;
            }
        } else {
            if ch != '.' {
                has_real_char = true;
            }
            buf.push(ch);
            last_was_space = false;
        }
    }

    let mut stem = buf
        .trim_start_matches(' ')
        .trim_end_matches(|c: char| c == ' ' || c == '.')
        .to_string();

    if !has_real_char || stem.is_empty() || stem.chars().all(|c| c == '_' || c == ' ' || c == '.') {
        stem = DEFAULT_EXPORT_FILENAME_STEM.to_string();
    }

    if stem.encode_utf16().count() > MAX_EXPORT_FILENAME_STEM_UTF16 {
        stem = truncate_to_utf16_units(&stem, MAX_EXPORT_FILENAME_STEM_UTF16);
        stem = stem
            .trim_end_matches(|c: char| c == ' ' || c == '.')
            .to_string();
        if stem.is_empty() || stem.chars().all(|c| c == '_' || c == ' ' || c == '.') {
            stem = DEFAULT_EXPORT_FILENAME_STEM.to_string();
        }
    }

    if is_windows_reserved_device_name(&stem) {
        if stem.encode_utf16().count() >= MAX_EXPORT_FILENAME_STEM_UTF16 {
            stem = truncate_to_utf16_units(&stem, MAX_EXPORT_FILENAME_STEM_UTF16.saturating_sub(1));
        }
        stem.insert(0, '_');
    }

    format!("{stem}.json")
}

/// Serializes a [`PlaylistExportDocument`] into pretty-printed UTF-8 JSON (with trailing newline).
pub fn serialize_playlist_json(doc: &PlaylistExportDocument) -> Result<String, String> {
    let mut json =
        serde_json::to_string_pretty(doc).map_err(|e| format!("序列化歌单 JSON 失败: {e}"))?;
    json.push('\n');
    Ok(json)
}

/// Atomically writes a [`PlaylistExportDocument`] as pretty UTF-8 JSON to `path`.
///
/// Writes to a unique temporary sibling file in the same directory, flushes and syncs to disk,
/// closes the handle, and atomically replaces `path`. Cleans up the temporary file on any error
/// so neither partial target files nor stale `.tmp` files are left behind.
pub fn write_playlist_json_atomic(path: &Path, doc: &PlaylistExportDocument) -> Result<(), String> {
    if path.as_os_str().is_empty() {
        return Err("导出目标路径为空".to_string());
    }
    let json = serialize_playlist_json(doc)?;

    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)
        .map_err(|e| format!("创建导出目录失败 ({}): {e}", parent.display()))?;

    let base_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("playlist.json");
    let pid = std::process::id();

    let (tmp_path, mut tmp_file) = {
        let mut created = None;
        let mut last_err = None;
        for _ in 0..32 {
            let seq = ATOMIC_TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.subsec_nanos())
                .unwrap_or(0);
            let candidate = parent.join(format!(".{base_name}.{pid}.{seq}.{nanos}.tmp"));
            match OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&candidate)
            {
                Ok(f) => {
                    created = Some((candidate, f));
                    break;
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    last_err = Some(e);
                    continue;
                }
                Err(e) => {
                    return Err(format!("创建临时导出文件失败 ({}): {e}", candidate.display()));
                }
            }
        }
        match created {
            Some(pair) => pair,
            None => {
                let err_msg = last_err
                    .map(|e| e.to_string())
                    .unwrap_or_else(|| "文件名冲突".to_string());
                return Err(format!("创建临时导出文件失败: {err_msg}"));
            }
        }
    };

    let write_res = (|| -> Result<(), String> {
        tmp_file
            .write_all(json.as_bytes())
            .map_err(|e| format!("写入导出 JSON 失败: {e}"))?;
        tmp_file
            .sync_all()
            .map_err(|e| format!("刷新导出文件到磁盘失败: {e}"))?;
        Ok(())
    })();

    // Explicitly close file handle BEFORE rename/cleanup (required on Windows).
    drop(tmp_file);

    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    if let Err(e) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!("保存导出文件失败 ({}): {e}", path.display()));
    }

    Ok(())
}

/// Encodes a sanitized default export filename into a NUL-terminated UTF-16 buffer of length
/// `max_units` (suitable for `OPENFILENAMEW.lpstrFile`), never splitting surrogate pairs.
pub fn encode_default_filename_utf16_buf(default_filename: &str, max_units: usize) -> Vec<u16> {
    let cap = max_units.max(1);
    let mut buf = vec![0u16; cap];
    if cap == 1 {
        return buf;
    }
    let clean = sanitize_export_filename(default_filename);
    let limit = cap - 1;
    let mut len = 0usize;
    let mut tmp = [0u16; 2];
    for ch in clean.chars() {
        let units = ch.encode_utf16(&mut tmp);
        if len + units.len() > limit {
            break;
        }
        for &u in units.iter() {
            buf[len] = u;
            len += 1;
        }
    }
    buf[len] = 0;
    buf
}

/// Opens the native Windows Save-As dialog (`GetSaveFileNameW`) pre-populated with a sanitized
/// `.json` filename, returning the chosen [`PathBuf`] or `None` if cancelled.
///
/// Safe to invoke either on a background thread or synchronously from the UI thread:
/// - Automatically enters [`crate::watchdog::enter_modal_pause`] while the modal OS dialog is open
///   so the UI hang watchdog never false-triggers while the user browses folders.
/// - Initializes apartment-threaded COM (`COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE`) on
///   threads without STA COM and balances `CoUninitialize` strictly when initialization succeeded.
/// - Uses `OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR` so the process working
///   directory is never mutated and accidental overwrites prompt the user.
#[cfg(target_os = "windows")]
pub fn pick_export_json_path(owner_hwnd: usize, default_filename: &str) -> Option<PathBuf> {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use windows::core::{PCWSTR, PWSTR};
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Com::{
        CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
    };
    use windows::Win32::UI::Controls::Dialogs::{
        GetSaveFileNameW, OFN_NOCHANGEDIR, OFN_OVERWRITEPROMPT, OFN_PATHMUSTEXIST, OPENFILENAMEW,
    };

    struct ComInitGuard(bool);
    impl Drop for ComInitGuard {
        fn drop(&mut self) {
            if self.0 {
                unsafe { CoUninitialize() };
            }
        }
    }

    let _modal_guard = crate::watchdog::enter_modal_pause();

    unsafe {
        let com_hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        let _com_guard = ComInitGuard(com_hr.is_ok());

        let mut file_buf = encode_default_filename_utf16_buf(default_filename, 4096);
        let filter: Vec<u16> = "JSON Files (*.json)\0*.json\0All Files (*.*)\0*.*\0\0"
            .encode_utf16()
            .collect();
        let def_ext: Vec<u16> = "json\0".encode_utf16().collect();

        let hwnd = if owner_hwnd != 0 {
            HWND(owner_hwnd as *mut std::ffi::c_void)
        } else {
            HWND::default()
        };

        let mut ofn = OPENFILENAMEW {
            lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
            hwndOwner: hwnd,
            lpstrFilter: PCWSTR(filter.as_ptr()),
            nFilterIndex: 1,
            lpstrFile: PWSTR(file_buf.as_mut_ptr()),
            nMaxFile: file_buf.len() as u32,
            lpstrDefExt: PCWSTR(def_ext.as_ptr()),
            Flags: OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR,
            ..Default::default()
        };

        if GetSaveFileNameW(&mut ofn).as_bool() {
            let end = file_buf
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(file_buf.len());
            if end > 0 {
                return Some(PathBuf::from(OsString::from_wide(&file_buf[..end])));
            }
        }
        None
    }
}

/// Non-Windows stub returning `None`.
#[cfg(not(target_os = "windows"))]
pub fn pick_export_json_path(_owner_hwnd: usize, _default_filename: &str) -> Option<PathBuf> {
    None
}

#[cfg(test)]
pub mod tests {
    use super::*;

    fn sample_track(idx: usize) -> AgentTrackInput {
        AgentTrackInput {
            id: format!("trk_{idx}"),
            catalog_id: Some(format!("{}", 1_440_000_000 + idx)),
            kind: Some("songs".to_string()),
            name: format!("晴天 · Track {idx}"),
            artist_name: "周杰伦 / Jay Chou".to_string(),
            album_name: "叶惠美 (2003)".to_string(),
            duration_sec: 269.5,
            artwork_url: Some(format!("https://example.com/art/{idx}.jpg")),
            audio_traits: vec!["lossless".to_string(), "atmos".to_string()],
        }
    }

    fn make_temp_test_dir(tag: &str) -> PathBuf {
        let seq = ATOMIC_TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "am_light_playlist_export_{tag}_{}_{}",
            std::process::id(),
            seq
        ));
        fs::create_dir_all(&dir).expect("create temp test dir");
        dir
    }

    #[test]
    fn schema_round_trip_preserves_all_metadata_and_track_fields() {
        let tracks = vec![
            sample_track(1),
            AgentTrackInput {
                id: "local:C:/Music/02.flac".to_string(),
                catalog_id: Some("   ".to_string()),
                kind: None,
                name: "夜曲".to_string(),
                artist_name: "周杰伦".to_string(),
                album_name: "十一月的萧邦".to_string(),
                duration_sec: f64::NAN, // must sanitize to 0.0 for valid JSON round-trip
                artwork_url: Some("".to_string()),
                audio_traits: vec!["hi-res-lossless".to_string()],
            },
        ];

        let doc = PlaylistExportDocument::from_input_at(
            PlaylistExportInput {
                source_backend: backend_export_id(PlaybackBackend::AppleMusicNative),
                id: "p.O123456789".to_string().as_str(),
                kind: "library-playlists",
                title: "华语经典 · 深夜歌单",
                subtitle: "42 首歌曲",
                description: "精选深夜循环曲目\n支持多行简介",
                creator_name: Some("AM-Light User"),
                artwork_url: Some("https://is1-ssl.mzstatic.com/image/thumb/cover/600x600bb.jpg"),
                tracks: &tracks,
            },
            1_735_689_600, // 2025-01-01T00:00:00Z
        );

        assert_eq!(doc.schema_version, PLAYLIST_EXPORT_SCHEMA_VERSION);
        assert_eq!(doc.schema_version, 1);
        assert_eq!(doc.app, "AM-Light");
        assert_eq!(doc.exported_at_utc, "2025-01-01T00:00:00Z");
        assert_eq!(doc.exported_at_unix_sec, 1_735_689_600);
        assert_eq!(doc.source_backend, "apple_music_native");
        assert_eq!(doc.playlist.track_count, 2);
        assert_eq!(doc.tracks.len(), 2);
        assert_eq!(doc.tracks[0].index, 1);
        assert_eq!(doc.tracks[1].index, 2);
        assert_eq!(doc.tracks[1].catalog_id, None);
        assert_eq!(doc.tracks[1].artwork_url, None);
        assert_eq!(doc.tracks[1].duration_sec, 0.0);

        let json = serialize_playlist_json(&doc).expect("serialize pretty json");
        assert!(json.ends_with('\n'));
        assert!(json.contains("\"schema_version\": 1"));
        assert!(json.contains("\"app\": \"AM-Light\""));
        assert!(json.contains("\"exported_at_utc\": \"2025-01-01T00:00:00Z\""));
        assert!(json.contains("\"creator_name\": \"AM-Light User\""));
        assert!(json.contains("\"audio_traits\""));

        let parsed: PlaylistExportDocument =
            serde_json::from_str(&json).expect("deserialize round-trip");
        assert_eq!(parsed, doc);

        // Verify track -> AgentTrackInput round-trip
        let round_tripped_agent = parsed.tracks[0].to_agent_track();
        assert_eq!(round_tripped_agent.id, tracks[0].id);
        assert_eq!(round_tripped_agent.catalog_id, tracks[0].catalog_id);
        assert_eq!(round_tripped_agent.kind, tracks[0].kind);
        assert_eq!(round_tripped_agent.name, tracks[0].name);
        assert_eq!(round_tripped_agent.artist_name, tracks[0].artist_name);
        assert_eq!(round_tripped_agent.album_name, tracks[0].album_name);
        assert_eq!(round_tripped_agent.duration_sec, tracks[0].duration_sec);
        assert_eq!(round_tripped_agent.artwork_url, tracks[0].artwork_url);
        assert_eq!(round_tripped_agent.audio_traits, tracks[0].audio_traits);
    }

    #[test]
    fn iso8601_utc_formatting_handles_epoch_and_leap_years() {
        assert_eq!(format_unix_secs_iso8601_utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(
            format_unix_secs_iso8601_utc(951_827_696),
            "2000-02-29T12:34:56Z"
        );
        assert_eq!(
            format_unix_secs_iso8601_utc(1_709_251_199),
            "2024-02-29T23:59:59Z"
        );
        assert_eq!(
            format_unix_secs_iso8601_utc(1_767_225_600),
            "2026-01-01T00:00:00Z"
        );
    }

    #[test]
    fn sanitize_export_filename_handles_unicode_cjk_special_chars_and_length_cap() {
        // Unicode / CJK / Japanese / Korean / emoji preserved cleanly
        assert_eq!(
            sanitize_export_filename("周杰伦 · 深夜电台"),
            "周杰伦 · 深夜电台.json"
        );
        assert_eq!(
            sanitize_export_filename("アニメOST 🎵 플레이리스트"),
            "アニメOST 🎵 플레이리스트.json"
        );

        // Windows forbidden characters <>:"/\|?* replaced, never kept
        let sanitized = sanitize_export_filename(r#"Rock<2026>:Best "Mix"/A\B|C?D*E"#);
        assert!(sanitized.ends_with(".json"));
        for forbidden in ['<', '>', ':', '"', '/', '\\', '|', '?', '*'] {
            assert!(
                !sanitized.contains(forbidden),
                "forbidden char `{forbidden}` leaked into `{sanitized}`"
            );
        }
        assert_eq!(sanitized, "Rock_2026__Best _Mix__A_B_C_D_E.json");

        // Control chars and newlines normalized
        assert_eq!(
            sanitize_export_filename("Line1\r\n\tLine2\x00End"),
            "Line1 Line2 End.json"
        );

        // Trailing dots & spaces stripped iteratively
        assert_eq!(sanitize_export_filename("My Playlist...  . "), "My Playlist.json");

        // Existing .json suffix (any case) not duplicated
        assert_eq!(sanitize_export_filename("Favorites.json"), "Favorites.json");
        assert_eq!(sanitize_export_filename("Favorites.JSON"), "Favorites.json");
        assert_eq!(sanitize_export_filename(".json"), "playlist.json");

        // Empty / whitespace / all-dots / all-forbidden fallback to "playlist.json"
        for empty_like in ["", "   \t\n ", "...", ". . .", r#"<>:"/\|?*"#, "???"] {
            assert_eq!(
                sanitize_export_filename(empty_like),
                "playlist.json",
                "expected fallback for input `{empty_like:?}`"
            );
        }

        // Length cap for ASCII, CJK, and 4-byte emoji (UTF-16 surrogate pairs never split)
        let long_ascii = "a".repeat(300);
        let out_ascii = sanitize_export_filename(&long_ascii);
        assert!(out_ascii.ends_with(".json"));
        assert_eq!(
            out_ascii.strip_suffix(".json").unwrap().encode_utf16().count(),
            MAX_EXPORT_FILENAME_STEM_UTF16
        );

        let long_cjk = "音".repeat(200);
        let out_cjk = sanitize_export_filename(&long_cjk);
        assert!(out_cjk.ends_with(".json"));
        assert_eq!(
            out_cjk.strip_suffix(".json").unwrap().chars().count(),
            MAX_EXPORT_FILENAME_STEM_UTF16
        );

        let long_emoji = "🎵".repeat(100); // each emoji is 2 UTF-16 code units
        let out_emoji = sanitize_export_filename(&long_emoji);
        assert!(out_emoji.ends_with(".json"));
        let emoji_stem = out_emoji.strip_suffix(".json").unwrap();
        assert!(emoji_stem.encode_utf16().count() <= MAX_EXPORT_FILENAME_STEM_UTF16);
        assert_eq!(emoji_stem.chars().count(), MAX_EXPORT_FILENAME_STEM_UTF16 / 2);

        // Truncation landing on trailing dots/spaces must strip them cleanly
        let dot_boundary = format!("{}....tail", "x".repeat(MAX_EXPORT_FILENAME_STEM_UTF16 - 2));
        let out_dot = sanitize_export_filename(&dot_boundary);
        assert!(!out_dot.strip_suffix(".json").unwrap().ends_with('.'));
    }

    #[test]
    fn sanitize_export_filename_guards_all_windows_reserved_device_names() {
        let reserved_cases = [
            "CON", "con", "Con", "PRN", "prn", "AUX", "aux", "NUL", "nul", "COM1", "com1",
            "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8", "COM9", "LPT1", "lpt1",
            "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9", "CON.backup",
            "nul.txt", "COM1.json", "lpt9   ...", "COM¹", "LPT²",
        ];

        for raw in reserved_cases {
            let out = sanitize_export_filename(raw);
            assert!(out.ends_with(".json"), "missing .json for `{raw}` -> `{out}`");
            let stem = out.strip_suffix(".json").unwrap();
            assert!(
                !is_windows_reserved_device_name(stem),
                "reserved device name was NOT neutralized for `{raw}` -> `{out}`"
            );
            assert!(
                stem.starts_with('_'),
                "expected underscore guard for reserved `{raw}` -> `{out}`"
            );
        }

        // Non-reserved lookalikes should NOT be needlessly prefixed
        assert_eq!(sanitize_export_filename("CONCERT"), "CONCERT.json");
        assert_eq!(sanitize_export_filename("COM10"), "COM10.json");
        assert_eq!(sanitize_export_filename("LPT0"), "LPT0.json");
        assert_eq!(sanitize_export_filename("My CON List"), "My CON List.json");
    }

    #[test]
    fn write_playlist_json_atomic_creates_overwrites_and_leaves_no_tmp_files() {
        let dir = make_temp_test_dir("atomic");
        let target = dir.join("nested").join("周杰伦歌单.json");

        let doc_v1 = PlaylistExportDocument::from_input_at(
            PlaylistExportInput {
                source_backend: backend_export_id(PlaybackBackend::NetEase),
                id: "ne:1001",
                kind: "playlists",
                title: "初版歌单",
                subtitle: "NetEase",
                description: "v1",
                creator_name: Some("Alice"),
                artwork_url: None,
                tracks: &[sample_track(1)],
            },
            1_700_000_000,
        );

        write_playlist_json_atomic(&target, &doc_v1).expect("atomic initial write");
        assert!(target.exists());
        let raw_v1 = fs::read_to_string(&target).expect("read v1");
        let parsed_v1: PlaylistExportDocument = serde_json::from_str(&raw_v1).expect("parse v1");
        assert_eq!(parsed_v1, doc_v1);

        // Overwrite existing file atomically with v2
        let doc_v2 = PlaylistExportDocument::from_input_at(
            PlaylistExportInput {
                source_backend: backend_export_id(PlaybackBackend::Spotify),
                id: "sp:2002",
                kind: "playlists",
                title: "更新版歌单",
                subtitle: "Spotify",
                description: "v2",
                creator_name: Some("Bob"),
                artwork_url: Some("https://i.scdn.co/image/test"),
                tracks: &[sample_track(1), sample_track(2), sample_track(3)],
            },
            1_700_000_999,
        );
        write_playlist_json_atomic(&target, &doc_v2).expect("atomic overwrite");
        let raw_v2 = fs::read_to_string(&target).expect("read v2");
        let parsed_v2: PlaylistExportDocument = serde_json::from_str(&raw_v2).expect("parse v2");
        assert_eq!(parsed_v2, doc_v2);

        // Verify zero leftover `.tmp` files in target directory
        let entries: Vec<String> = fs::read_dir(target.parent().unwrap())
            .expect("read dir")
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(entries, vec!["周杰伦歌单.json".to_string()]);

        // Empty target path must fail cleanly
        assert!(write_playlist_json_atomic(Path::new(""), &doc_v2).is_err());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn handles_empty_and_large_playlists_cleanly() {
        // 1. Empty playlist
        let empty_doc = PlaylistExportDocument::from_input_at(
            PlaylistExportInput {
                source_backend: backend_export_id(PlaybackBackend::Local),
                id: "local:empty",
                kind: "playlists",
                title: "",
                subtitle: "",
                description: "",
                creator_name: None,
                artwork_url: None,
                tracks: &[],
            },
            1_750_000_000,
        );
        assert_eq!(empty_doc.playlist.track_count, 0);
        assert!(empty_doc.tracks.is_empty());
        assert_eq!(empty_doc.default_filename(), "playlist.json");
        let empty_json = serialize_playlist_json(&empty_doc).expect("serialize empty");
        let parsed_empty: PlaylistExportDocument =
            serde_json::from_str(&empty_json).expect("parse empty");
        assert_eq!(parsed_empty, empty_doc);

        // 2. Large playlist (10,000 tracks) round-trip + atomic write
        let large_tracks: Vec<AgentTrackInput> = (1..=10_000).map(sample_track).collect();
        let large_doc = PlaylistExportDocument::from_input_at(
            PlaylistExportInput {
                source_backend: backend_export_id(PlaybackBackend::QQMusic),
                id: "qq:mega_10k",
                kind: "playlists",
                title: "万首收藏大歌单",
                subtitle: "10000 首歌曲",
                description: "Large playlist export verification",
                creator_name: Some("Collector"),
                artwork_url: Some("https://y.gtimg.cn/music/cover.jpg"),
                tracks: &large_tracks,
            },
            1_760_000_000,
        );
        assert_eq!(large_doc.playlist.track_count, 10_000);
        assert_eq!(large_doc.tracks.len(), 10_000);
        assert_eq!(large_doc.tracks.first().unwrap().index, 1);
        assert_eq!(large_doc.tracks.last().unwrap().index, 10_000);

        let dir = make_temp_test_dir("large");
        let path = dir.join(large_doc.default_filename());
        write_playlist_json_atomic(&path, &large_doc).expect("atomic write 10k tracks");
        let raw = fs::read_to_string(&path).expect("read 10k json");
        let parsed: PlaylistExportDocument = serde_json::from_str(&raw).expect("parse 10k json");
        assert_eq!(parsed.playlist.track_count, 10_000);
        assert_eq!(parsed.tracks.len(), 10_000);
        assert_eq!(parsed.tracks[0], large_doc.tracks[0]);
        assert_eq!(parsed.tracks[9_999], large_doc.tracks[9_999]);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn default_filename_utf16_buf_respects_capacity_and_surrogates() {
        let buf = encode_default_filename_utf16_buf("CON", 64);
        let end = buf.iter().position(|&c| c == 0).unwrap();
        assert_eq!(String::from_utf16(&buf[..end]).unwrap(), "_CON.json");

        // Tight capacity on 4-byte emoji (2 UTF-16 units each) must never split a surrogate pair
        let tight = encode_default_filename_utf16_buf("🎵🎵🎵", 6);
        let end_tight = tight.iter().position(|&c| c == 0).unwrap();
        assert!(end_tight < 6);
        assert!(String::from_utf16(&tight[..end_tight]).is_ok());

        // All backend IDs are non-empty snake_case identifiers
        for be in [
            PlaybackBackend::AppleMusicNative,
            PlaybackBackend::AppleMusicWeb,
            PlaybackBackend::NetEase,
            PlaybackBackend::QQMusic,
            PlaybackBackend::KuGou,
            PlaybackBackend::Local,
            PlaybackBackend::Bilibili,
            PlaybackBackend::Spotify,
            PlaybackBackend::ExternalSmtc,
        ] {
            let id = backend_export_id(be);
            assert!(!id.is_empty());
            assert!(id.bytes().all(|b| b.is_ascii_lowercase() || b == b'_'));
        }
    }
}
