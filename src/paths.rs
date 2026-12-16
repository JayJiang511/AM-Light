//! Centralized filesystem path resolution and test-sandbox isolation for AM-Light.
//!
//! Preserves 100% backward compatibility with existing on-disk layouts:
//! - Primary config/state/logs/cache root: `%APPDATA%\AMLight` / `%LOCALAPPDATA%\AMLight`
//! - Legacy hyphenated media/font caches: `%LOCALAPPDATA%\AM-Light` / `%APPDATA%\AM-Light`
//!
//! Any test can install a [`ScopedTestDataDir`] guard (or set `AM_LIGHT_TEST_SANDBOX=1`) to
//! redirect all AM-Light paths into a `%TEMP%` sandbox without touching real `%APPDATA%`.

use once_cell::sync::Lazy;
use std::path::{Path, PathBuf};
use std::sync::RwLock;

/// Process-wide test sandbox override root. When `Some(root)`, all AM-Light roaming/local
/// paths resolve under `root/{roaming,local}/...` so tests never touch `%APPDATA%`.
static TEST_DATA_ROOT_OVERRIDE: Lazy<RwLock<Option<PathBuf>>> = Lazy::new(|| RwLock::new(None));

/// RAII guard redirecting all [`crate::paths`] queries to an isolated directory (typically under `%TEMP%`)
/// and restoring the previous override on [`Drop`].
pub struct ScopedTestDataDir {
    prev: Option<PathBuf>,
    root: PathBuf,
    cleanup_on_drop: bool,
}

impl ScopedTestDataDir {
    /// Redirects all [`crate::paths`] functions into `root`. Does not delete `root` on drop.
    pub fn new(root: PathBuf) -> Self {
        let _ = std::fs::create_dir_all(&root);
        let prev = TEST_DATA_ROOT_OVERRIDE
            .write()
            .ok()
            .and_then(|mut g| g.replace(root.clone()));
        Self {
            prev,
            root,
            cleanup_on_drop: false,
        }
    }

    /// Creates a unique directory under `%TEMP%`, activates it as the process data root,
    /// and deletes it on drop.
    pub fn temp_unique(tag: &str) -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "amlight_paths_sandbox_{}_{}_{}",
            tag,
            std::process::id(),
            nanos
        ));
        let mut guard = Self::new(dir);
        guard.cleanup_on_drop = true;
        guard
    }

    pub fn root(&self) -> &Path {
        &self.root
    }
}

impl Drop for ScopedTestDataDir {
    fn drop(&mut self) {
        if let Ok(mut g) = TEST_DATA_ROOT_OVERRIDE.write() {
            *g = self.prev.take();
        }
        if self.cleanup_on_drop {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }
}

#[inline]
fn active_test_override() -> Option<PathBuf> {
    TEST_DATA_ROOT_OVERRIDE
        .read()
        .ok()
        .and_then(|g| g.clone())
}

pub(crate) fn is_cargo_test_exe_path(exe: &std::path::Path) -> bool {
    let norm = exe.to_string_lossy().replace('/', "\\").to_ascii_lowercase();
    let in_cargo_output_dir = norm.contains("\\target\\")
        || norm.contains("\\debug\\deps\\")
        || norm.contains("\\release\\deps\\")
        || norm.contains("\\debug\\build\\")
        || norm.contains("\\release\\build\\");
    if !in_cargo_output_dir {
        return false;
    }
    let fname = exe
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if matches!(
        fname.as_str(),
        "am-light.exe" | "am-light-setup.exe" | "am-light-viz.exe" | "viz_studio.exe"
    ) {
        return false;
    }
    norm.contains("\\deps\\") || norm.contains("\\build\\") || fname.contains('-')
}

/// Returns `true` when running inside a test harness or sandboxed verification process.
pub fn is_test_sandbox() -> bool {
    if cfg!(test) || active_test_override().is_some() {
        return true;
    }
    if std::env::var_os("AM_LIGHT_TEST_SANDBOX").is_some()
        || std::env::var_os("RUST_TEST_THREADS").is_some()
    {
        return true;
    }
    if let Ok(exe) = std::env::current_exe() {
        if is_cargo_test_exe_path(&exe) {
            return true;
        }
    }
    false
}

fn fallback_local_appdata_base() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("USERPROFILE")
                .map(|u| PathBuf::from(u).join("AppData").join("Local"))
        })
}

/// Primary Roaming root: `%APPDATA%\AMLight` (no fallback to `%LOCALAPPDATA%`).
pub fn roaming_root_strict() -> Option<PathBuf> {
    if let Some(ov) = active_test_override() {
        return Some(ov.join("roaming").join("AMLight"));
    }
    std::env::var_os("APPDATA").map(|b| PathBuf::from(b).join("AMLight"))
}

/// Primary Roaming root with Local fallback: `%APPDATA%\AMLight` -> `%LOCALAPPDATA%\AMLight`.
pub fn roaming_root() -> Option<PathBuf> {
    if let Some(ov) = active_test_override() {
        return Some(ov.join("roaming").join("AMLight"));
    }
    std::env::var_os("APPDATA")
        .or_else(|| std::env::var_os("LOCALAPPDATA"))
        .map(|b| PathBuf::from(b).join("AMLight"))
}

/// Primary Local root: `%LOCALAPPDATA%\AMLight` (no fallback to `%APPDATA%`).
pub fn local_root_strict() -> Option<PathBuf> {
    if let Some(ov) = active_test_override() {
        return Some(ov.join("local").join("AMLight"));
    }
    std::env::var_os("LOCALAPPDATA").map(|b| PathBuf::from(b).join("AMLight"))
}

/// Primary Local root with Roaming fallback: `%LOCALAPPDATA%\AMLight` -> `%APPDATA%\AMLight`.
pub fn local_root() -> Option<PathBuf> {
    if let Some(ov) = active_test_override() {
        return Some(ov.join("local").join("AMLight"));
    }
    std::env::var_os("LOCALAPPDATA")
        .or_else(|| std::env::var_os("APPDATA"))
        .map(|b| PathBuf::from(b).join("AMLight"))
}

/// Legacy hyphenated Local root (`%LOCALAPPDATA%\AM-Light`, fallback `%APPDATA%\AM-Light`).
pub fn legacy_hyphen_local_root() -> Option<PathBuf> {
    if let Some(ov) = active_test_override() {
        return Some(ov.join("local").join("AM-Light"));
    }
    fallback_local_appdata_base()
        .or_else(|| std::env::var_os("APPDATA").map(PathBuf::from))
        .map(|b| b.join("AM-Light"))
}

/// Legacy hyphenated Roaming root (`%APPDATA%\AM-Light`, fallback `%LOCALAPPDATA%\AM-Light`).
pub fn legacy_hyphen_roaming_root() -> Option<PathBuf> {
    if let Some(ov) = active_test_override() {
        return Some(ov.join("roaming").join("AM-Light"));
    }
    std::env::var_os("APPDATA")
        .or_else(|| std::env::var_os("LOCALAPPDATA"))
        .map(|b| PathBuf::from(b).join("AM-Light"))
}

/// Ordered candidate paths for `settings_v2.json` (Roaming primary + Local mirror).
pub fn settings_v2_paths(create_dirs: bool) -> Vec<PathBuf> {
    if let Some(ov) = active_test_override() {
        let mut out = Vec::with_capacity(2);
        for sub in ["roaming", "local"] {
            let dir = ov.join(sub).join("AMLight");
            if create_dirs {
                let _ = std::fs::create_dir_all(&dir);
            }
            out.push(dir.join("settings_v2.json"));
        }
        return out;
    }
    let mut paths = Vec::with_capacity(2);
    for key in ["APPDATA", "LOCALAPPDATA"] {
        if let Some(base) = std::env::var_os(key) {
            let dir = PathBuf::from(base).join("AMLight");
            if create_dirs {
                let _ = std::fs::create_dir_all(&dir);
            }
            let p = dir.join("settings_v2.json");
            if !paths.contains(&p) {
                paths.push(p);
            }
        }
    }
    paths
}

pub fn logs_dir() -> Option<PathBuf> {
    roaming_root().map(|r| r.join("logs"))
}

pub fn art_cache_dir() -> Option<PathBuf> {
    legacy_hyphen_local_root().map(|r| r.join("art_cache"))
}

pub fn motion_art_cache_dir() -> Option<PathBuf> {
    if let Some(ov) = active_test_override() {
        return Some(ov.join("local").join("AM-Light").join("cache").join("motion_art"));
    }
    fallback_local_appdata_base().map(|b| b.join("AM-Light").join("cache").join("motion_art"))
}

pub fn shader_cache_dir() -> Option<PathBuf> {
    if let Some(ov) = active_test_override() {
        return Some(ov.join("local").join("AM-Light").join("shader_cache"));
    }
    if is_test_sandbox() {
        return None;
    }
    std::env::var_os("LOCALAPPDATA")
        .filter(|v| !v.is_empty())
        .map(|b| PathBuf::from(b).join("AM-Light").join("shader_cache"))
}

pub fn dev_token_disk_path() -> Option<PathBuf> {
    let dir = roaming_root_strict()?;
    let _ = std::fs::create_dir_all(&dir);
    Some(dir.join("dev_token.json"))
}

pub fn am_import_root_dir() -> PathBuf {
    if let Some(ov) = active_test_override() {
        return ov.join("roaming").join("AMLight");
    }
    if is_test_sandbox() {
        return std::env::temp_dir()
            .join("AMLight_test_sandbox")
            .join(format!("pid_{}", std::process::id()));
    }
    roaming_root_strict().unwrap_or_else(|| std::env::temp_dir().join("AMLight"))
}

pub fn custom_fonts_dir() -> PathBuf {
    legacy_hyphen_roaming_root()
        .unwrap_or_else(|| std::env::temp_dir().join("AM-Light"))
        .join("fonts")
}

pub fn drm_fix_root_dir() -> PathBuf {
    local_root_strict().unwrap_or_else(|| std::env::temp_dir().join("AMLight"))
}

pub fn local_library_index_path() -> Option<PathBuf> {
    let dir = local_root()?;
    let _ = std::fs::create_dir_all(&dir);
    Some(dir.join("local_library.json"))
}

pub fn local_lyrics_library_dir() -> Option<PathBuf> {
    let dir = local_root()?.join("lyrics");
    let _ = std::fs::create_dir_all(&dir);
    Some(dir)
}

pub fn local_cover_cache_path() -> Option<PathBuf> {
    let dir = legacy_hyphen_roaming_root()?;
    let _ = std::fs::create_dir_all(&dir);
    Some(dir.join("local_cover_cache.json"))
}

pub fn lyrics_online_cache_dir() -> Option<PathBuf> {
    let dir = local_root()?.join("lyrics_online_cache");
    let _ = std::fs::create_dir_all(&dir);
    Some(dir)
}

pub fn stream_cache_dir() -> PathBuf {
    let dir = local_root()
        .unwrap_or_else(|| std::env::temp_dir().join("AMLight"))
        .join("stream_cache");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

pub fn spotify_data_dir_readonly() -> PathBuf {
    local_root().unwrap_or_else(|| std::env::temp_dir().join("AMLight"))
}

pub fn updates_dir() -> Option<PathBuf> {
    local_root_strict().map(|r| r.join("updates"))
}

pub fn post_update_summary_path(file_name: &str) -> Option<PathBuf> {
    roaming_root_strict().map(|r| r.join(file_name))
}

pub fn web_am_profile_dir() -> PathBuf {
    local_root()
        .unwrap_or_else(|| std::env::temp_dir().join("AMLight"))
        .join("web_am_profile")
}

pub fn am_exclusive_dir() -> PathBuf {
    local_root()
        .unwrap_or_else(|| std::env::temp_dir().join("AMLight"))
        .join("am_exclusive")
}

/// Managed storage directory for imported Custom Audio Source `.js` scripts & `registry.json`.
/// Strictly honors `ScopedTestDataDir` and `AM_LIGHT_TEST_SANDBOX=1` so tests never touch `%APPDATA%`.
pub fn custom_sources_dir() -> PathBuf {
    am_import_root_dir().join("custom_sources")
}

/// Root directory for installed third-party plugins (`%APPDATA%\AMLight\plugins`).
/// Strictly honors `ScopedTestDataDir` and `is_test_sandbox()`.
pub fn plugins_dir() -> PathBuf {
    am_import_root_dir().join("plugins")
}

/// Directory storing per-plugin non-secret JSON configs and `_state.json`
/// (`%APPDATA%\AMLight\plugin_configs`).
/// Strictly honors `ScopedTestDataDir` and `is_test_sandbox()`.
pub fn plugin_configs_dir() -> PathBuf {
    am_import_root_dir().join("plugin_configs")
}

/// Non-secret JSON config file path for `plugin_id` (`plugin_configs/<plugin_id>.json`).
/// Callers must validate `plugin_id` via `PluginId::parse` before performing filesystem I/O.
pub fn plugin_config_path(plugin_id: &str) -> PathBuf {
    plugin_configs_dir().join(format!("{plugin_id}.json"))
}

/// Persisted plugin enablement and trust state file (`plugin_configs/_state.json`).
/// Strictly honors `ScopedTestDataDir` and `is_test_sandbox()`.
pub fn plugin_state_path() -> PathBuf {
    plugin_configs_dir().join("_state.json")
}

/// Windows DPAPI encrypted per-plugin secret vault (`%APPDATA%\AMLight\secrets_dpapi.json`).
/// Strictly honors `ScopedTestDataDir` and `is_test_sandbox()`.
pub fn plugin_secrets_path() -> PathBuf {
    am_import_root_dir().join("secrets_dpapi.json")
}

/// Boot crash-loop guard state file (`%APPDATA%\AMLight\boot_guard.json`).
/// Strictly honors `ScopedTestDataDir` and `is_test_sandbox()`.
pub fn boot_guard_path() -> PathBuf {
    am_import_root_dir().join("boot_guard.json")
}

/// Declarative JSON UI slot layout file (`%APPDATA%\AMLight\layout.json`).
/// Strictly honors `ScopedTestDataDir` and `is_test_sandbox()`.
pub fn ui_layout_path() -> PathBuf {
    am_import_root_dir().join("layout.json")
}

/// Default directory for downloaded tracks (`%USERPROFILE%\Music\AM-Light Downloads`).
/// Strictly redirects into a temp sandbox when running under `ScopedTestDataDir` or `is_test_sandbox()`.
pub fn default_track_downloads_dir() -> PathBuf {
    if let Some(ov) = active_test_override() {
        return ov.join("downloads");
    }
    if is_test_sandbox() {
        return std::env::temp_dir()
            .join("AMLight_test_sandbox")
            .join(format!("pid_{}", std::process::id()))
            .join("downloads");
    }
    if let Some(profile) = std::env::var_os("USERPROFILE") {
        return PathBuf::from(profile)
            .join("Music")
            .join("AM-Light Downloads");
    }
    std::env::temp_dir().join("AM-Light Downloads")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scoped_test_data_dir_redirects_and_restores_all_app_paths() {
        let _guard = ScopedTestDataDir::temp_unique("unit");
        let root = _guard.root().to_path_buf();
        assert!(is_test_sandbox());

        let settings = settings_v2_paths(true);
        assert_eq!(settings.len(), 2);
        assert!(settings[0].starts_with(&root));
        assert!(settings[1].starts_with(&root));
        assert!(settings[0].ends_with("AMLight\\settings_v2.json") || settings[0].ends_with("AMLight/settings_v2.json"));

        assert!(logs_dir().unwrap().starts_with(&root));
        assert!(art_cache_dir().unwrap().starts_with(&root));
        assert!(motion_art_cache_dir().unwrap().starts_with(&root));
        assert!(shader_cache_dir().unwrap().starts_with(&root));
        assert!(custom_fonts_dir().starts_with(&root));
        assert!(stream_cache_dir().starts_with(&root));
        assert!(updates_dir().unwrap().starts_with(&root));
        assert!(web_am_profile_dir().starts_with(&root));
        assert!(am_exclusive_dir().starts_with(&root));
        assert!(plugins_dir().starts_with(&root));
        assert!(plugin_configs_dir().starts_with(&root));
        assert!(plugin_config_path("com.example.demo").starts_with(&root));
        assert!(plugin_state_path().starts_with(&root));
        assert!(plugin_secrets_path().starts_with(&root));
        assert!(boot_guard_path().starts_with(&root));
    }

    #[test]
    fn cargo_test_exe_detection_covers_custom_target_dir_and_excludes_app_bins() {
        assert!(is_cargo_test_exe_path(std::path::Path::new(
            r"E:\amlight-swarm-wt-target-issue4\debug\deps\regression-8f91ab2c.exe"
        )));
        assert!(is_cargo_test_exe_path(std::path::Path::new(
            r"E:\amlight-amlighter-target\debug\build\am-light\033ee7d0\out\am_light_lib-033ee7d0.exe"
        )));
        assert!(is_cargo_test_exe_path(std::path::Path::new(
            r"C:\repo\target\debug\deps\am_light_lib-deadbeef.exe"
        )));
        assert!(!is_cargo_test_exe_path(std::path::Path::new(
            r"C:\Program Files\AM-Light\AM-Light.exe"
        )));
        assert!(!is_cargo_test_exe_path(std::path::Path::new(
            r"E:\amlight-amlighter-target\release\AM-Light.exe"
        )));
        assert!(!is_cargo_test_exe_path(std::path::Path::new(
            r"C:\repo\target\release\AM-Light-Viz.exe"
        )));
    }
}
