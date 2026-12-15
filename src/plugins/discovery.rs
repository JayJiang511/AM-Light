//! Plugin directory scanning, path-containment verification, and local/URL import helpers.
//!
//! No untrusted plugin code is ever executed during discovery or import.

use crate::plugins::secret_store::{ensure_not_prod_appdata_in_sandbox, read_bounded_utf8_file};
use crate::plugins::{
    is_windows_reserved_stem, PluginCapability, PluginId, PluginKind, PluginManifest,
};
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Maximum permitted size of a `plugin.json` manifest (256 KiB).
pub const MAX_MANIFEST_BYTES: usize = 256 * 1024;
/// Maximum permitted download size for `import_url_into` (4 MiB).
pub const MAX_IMPORT_URL_BYTES: usize = 4 * 1024 * 1024;

const MAX_IMPORT_DIR_DEPTH: usize = 16;
const MAX_IMPORT_DIR_FILES: usize = 512;
const MAX_IMPORT_DIR_BYTES: u64 = 64 * 1024 * 1024;
const SUPPORTED_SCHEMA_VERSION: u32 = 1;
static STAGE_COUNTER: AtomicU64 = AtomicU64::new(1);

/// Result of inspecting a single child entry inside `plugins_dir`.
#[derive(Clone, Debug, PartialEq)]
pub struct DiscoveredPlugin {
    pub id: String,
    pub dir: PathBuf,
    pub manifest: Option<PluginManifest>,
    pub entry_path: Option<PathBuf>,
    pub error: Option<String>,
}

impl DiscoveredPlugin {
    pub fn is_valid(&self) -> bool {
        self.manifest.is_some() && self.error.is_none()
    }

    fn invalid(id: String, dir: PathBuf, error: impl Into<String>) -> Self {
        Self {
            id,
            dir,
            manifest: None,
            entry_path: None,
            error: Some(error.into()),
        }
    }
}

#[cfg(target_os = "windows")]
pub(crate) fn is_reparse_point(meta: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
    meta.file_type().is_symlink() || (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
}

#[cfg(not(target_os = "windows"))]
pub(crate) fn is_reparse_point(meta: &std::fs::Metadata) -> bool {
    meta.file_type().is_symlink()
}

fn validate_relative_components(label: &str, rel: &str) -> Result<PathBuf, String> {
    if rel.contains('\0') {
        return Err(format!("{label} contains NUL byte"));
    }
    let path = Path::new(rel);
    if path.is_absolute() {
        return Err(format!("{label} must be relative: '{rel}'"));
    }
    let mut saw_normal = false;
    for comp in path.components() {
        match comp {
            Component::Normal(_) => saw_normal = true,
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(format!("{label} escapes plugin directory: '{rel}'"));
            }
        }
    }
    if !saw_normal {
        return Err(format!("{label} must refer to a file inside the plugin directory: '{rel}'"));
    }
    Ok(path.to_path_buf())
}

fn verify_contained_target(
    label: &str,
    canon_plugin_dir: &Path,
    plugin_dir: &Path,
    rel: &str,
    must_exist: bool,
    must_be_file: bool,
) -> Result<PathBuf, String> {
    let rel_path = validate_relative_components(label, rel)?;
    let candidate = plugin_dir.join(rel_path);
    match std::fs::symlink_metadata(&candidate) {
        Ok(meta) => {
            let canon = std::fs::canonicalize(&candidate)
                .map_err(|e| format!("{label} cannot be resolved: {e}"))?;
            if !canon.starts_with(canon_plugin_dir) || canon == canon_plugin_dir {
                return Err(format!("{label} resolves outside plugin directory: '{rel}'"));
            }
            if is_reparse_point(&meta) {
                return Err(format!("{label} cannot be a symlink or junction: '{rel}'"));
            }
            if must_be_file {
                let target_meta = std::fs::metadata(&canon)
                    .map_err(|e| format!("{label} metadata error: {e}"))?;
                if !target_meta.is_file() {
                    return Err(format!("{label} must be a regular file: '{rel}'"));
                }
            }
            Ok(candidate)
        }
        Err(_) if must_exist => Err(format!("{label} file does not exist: '{rel}'")),
        Err(_) => Ok(candidate),
    }
}

fn inspect_plugin_dir_with_expected_id(
    canon_root: &Path,
    plugin_dir: &Path,
    folder_name: &str,
) -> DiscoveredPlugin {
    let sym_meta = match std::fs::symlink_metadata(plugin_dir) {
        Ok(m) => m,
        Err(e) => {
            return DiscoveredPlugin::invalid(
                folder_name.to_string(),
                plugin_dir.to_path_buf(),
                format!("failed to inspect plugin directory: {e}"),
            );
        }
    };

    let reparse = is_reparse_point(&sym_meta);
    let canon_dir = match std::fs::canonicalize(plugin_dir) {
        Ok(c) => c,
        Err(e) => {
            let msg = if reparse {
                format!("plugin directory symlink/junction cannot be resolved: {e}")
            } else {
                format!("failed to canonicalize plugin directory: {e}")
            };
            return DiscoveredPlugin::invalid(folder_name.to_string(), plugin_dir.to_path_buf(), msg);
        }
    };

    if !canon_dir.starts_with(canon_root) || canon_dir == canon_root {
        return DiscoveredPlugin::invalid(
            folder_name.to_string(),
            plugin_dir.to_path_buf(),
            "plugin directory escapes plugins root via symlink or junction",
        );
    }
    if reparse {
        return DiscoveredPlugin::invalid(
            folder_name.to_string(),
            plugin_dir.to_path_buf(),
            "plugin directory cannot be a symlink or directory junction",
        );
    }

    if let Err(err) = PluginId::parse(folder_name) {
        return DiscoveredPlugin::invalid(folder_name.to_string(), plugin_dir.to_path_buf(), err);
    }

    // Lexical parent consistency check against the root's child name.
    if plugin_dir.file_name().and_then(|n| n.to_str()) != Some(folder_name) {
        return DiscoveredPlugin::invalid(
            folder_name.to_string(),
            plugin_dir.to_path_buf(),
            "plugin folder name is not valid UTF-8",
        );
    }

    let manifest_path = plugin_dir.join("plugin.json");
    let manifest_meta = match std::fs::symlink_metadata(&manifest_path) {
        Ok(m) => m,
        Err(_) => {
            return DiscoveredPlugin::invalid(
                folder_name.to_string(),
                plugin_dir.to_path_buf(),
                "missing plugin.json",
            );
        }
    };
    if is_reparse_point(&manifest_meta) {
        return DiscoveredPlugin::invalid(
            folder_name.to_string(),
            plugin_dir.to_path_buf(),
            "plugin.json cannot be a symlink or junction",
        );
    }
    match std::fs::canonicalize(&manifest_path) {
        Ok(canon_manifest) if canon_manifest.starts_with(&canon_dir) => {}
        _ => {
            return DiscoveredPlugin::invalid(
                folder_name.to_string(),
                plugin_dir.to_path_buf(),
                "plugin.json resolves outside plugin directory",
            );
        }
    }

    let raw = match read_bounded_utf8_file(&manifest_path, MAX_MANIFEST_BYTES) {
        Ok(s) => s,
        Err(e) => {
            return DiscoveredPlugin::invalid(folder_name.to_string(), plugin_dir.to_path_buf(), e);
        }
    };

    let manifest: PluginManifest = match serde_json::from_str(raw.trim_start_matches('\u{feff}')) {
        Ok(m) => m,
        Err(e) => {
            return DiscoveredPlugin::invalid(
                folder_name.to_string(),
                plugin_dir.to_path_buf(),
                format!("invalid plugin.json: {e}"),
            );
        }
    };

    if manifest.schema_version != SUPPORTED_SCHEMA_VERSION {
        return DiscoveredPlugin::invalid(
            folder_name.to_string(),
            plugin_dir.to_path_buf(),
            format!(
                "unsupported schema_version {} (expected {SUPPORTED_SCHEMA_VERSION})",
                manifest.schema_version
            ),
        );
    }

    if let Err(err) = PluginId::parse(&manifest.id) {
        return DiscoveredPlugin::invalid(
            folder_name.to_string(),
            plugin_dir.to_path_buf(),
            format!("invalid manifest.id: {err}"),
        );
    }
    if manifest.id != folder_name {
        return DiscoveredPlugin::invalid(
            folder_name.to_string(),
            plugin_dir.to_path_buf(),
            format!(
                "manifest.id '{}' does not match folder name '{folder_name}'",
                manifest.id
            ),
        );
    }

    let entry_path = match manifest.entry.as_deref().map(str::trim) {
        Some(rel) if !rel.is_empty() => {
            match verify_contained_target(
                "manifest.entry",
                &canon_dir,
                plugin_dir,
                rel,
                manifest.kind.requires_existing_entry(),
                true,
            ) {
                Ok(p) => Some(p),
                Err(err) => {
                    return DiscoveredPlugin::invalid(
                        folder_name.to_string(),
                        plugin_dir.to_path_buf(),
                        err,
                    );
                }
            }
        }
        _ if manifest.kind.requires_existing_entry() => {
            return DiscoveredPlugin::invalid(
                folder_name.to_string(),
                plugin_dir.to_path_buf(),
                format!("manifest.entry is required for plugin kind {:?}", manifest.kind),
            );
        }
        _ => None,
    };

    if let Some(cmd) = manifest.command.as_deref().map(str::trim) {
        if !cmd.is_empty() {
            if let Err(err) =
                verify_contained_target("manifest.command", &canon_dir, plugin_dir, cmd, false, true)
            {
                return DiscoveredPlugin::invalid(
                    folder_name.to_string(),
                    plugin_dir.to_path_buf(),
                    err,
                );
            }
        }
    }

    DiscoveredPlugin {
        id: manifest.id.clone(),
        dir: plugin_dir.to_path_buf(),
        manifest: Some(manifest),
        entry_path,
        error: None,
    }
}

/// Scans `root` for plugin subdirectories (`<root>/<plugin_id>/plugin.json`) without creating
/// or modifying `root`. Returns an empty `Vec` if `root` does not exist.
///
/// Invalid directories (bad ID, `builtin.*`, symlink/junction escape, oversized or malformed
/// `plugin.json`, ID mismatch, unsafe `entry`/`command`) are returned with `manifest: None` and
/// `error: Some(...)` so the registry can surface `PluginRuntimeStatus::InvalidManifest` without
/// ever executing or enabling them.
pub fn scan_plugins_dir(root: &Path) -> Vec<DiscoveredPlugin> {
    if !root.exists() {
        return Vec::new();
    }
    let Ok(canon_root) = std::fs::canonicalize(root) else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(root) else {
        return Vec::new();
    };

    let mut results = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(sym_meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        let reparse = is_reparse_point(&sym_meta);
        if !sym_meta.is_dir() && !reparse {
            continue;
        }
        let folder_name = entry.file_name().to_string_lossy().into_owned();
        if entry.file_name().to_str().is_none() {
            results.push(DiscoveredPlugin::invalid(
                folder_name,
                path,
                "plugin folder name is not valid UTF-8",
            ));
            continue;
        }
        results.push(inspect_plugin_dir_with_expected_id(
            &canon_root,
            &path,
            &folder_name,
        ));
    }

    results.sort_by(|a, b| a.id.cmp(&b.id));
    results
}

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn create_in(parent: &Path, prefix: &str) -> Result<Self, String> {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create directory {}: {e}", parent.display()))?;
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let seq = STAGE_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = parent.join(format!("{prefix}_{}_{nanos}_{seq}", std::process::id()));
        std::fs::create_dir(&dir)
            .map_err(|e| format!("failed to create temp directory {}: {e}", dir.display()))?;
        Ok(Self(dir))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        if self.0.exists() {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}

fn staging_parent_for(root: &Path) -> PathBuf {
    root.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| root.to_path_buf())
}

struct CopyBudget {
    files: usize,
    bytes: u64,
}

fn copy_dir_no_symlinks(
    canon_src_root: &Path,
    src_dir: &Path,
    dst_dir: &Path,
    depth: usize,
    budget: &mut CopyBudget,
) -> Result<(), String> {
    if depth > MAX_IMPORT_DIR_DEPTH {
        return Err("plugin directory exceeds maximum nesting depth".to_string());
    }
    std::fs::create_dir_all(dst_dir)
        .map_err(|e| format!("failed to create {}: {e}", dst_dir.display()))?;

    let entries = std::fs::read_dir(src_dir)
        .map_err(|e| format!("failed to read {}: {e}", src_dir.display()))?;
    for entry_res in entries {
        let entry = entry_res.map_err(|e| format!("failed to iterate plugin directory: {e}"))?;
        let src_path = entry.path();
        let sym_meta = std::fs::symlink_metadata(&src_path)
            .map_err(|e| format!("failed to stat {}: {e}", src_path.display()))?;
        if is_reparse_point(&sym_meta) {
            return Err(format!(
                "refusing to import symlink or junction inside plugin directory: {}",
                src_path.display()
            ));
        }
        let canon = std::fs::canonicalize(&src_path)
            .map_err(|e| format!("failed to canonicalize {}: {e}", src_path.display()))?;
        if !canon.starts_with(canon_src_root) {
            return Err(format!(
                "refusing to import entry escaping source directory: {}",
                src_path.display()
            ));
        }

        let dst_path = dst_dir.join(entry.file_name());
        if sym_meta.is_dir() {
            copy_dir_no_symlinks(canon_src_root, &src_path, &dst_path, depth + 1, budget)?;
        } else if sym_meta.is_file() {
            budget.files = budget.files.saturating_add(1);
            if budget.files > MAX_IMPORT_DIR_FILES {
                return Err(format!(
                    "plugin directory exceeds maximum file count ({MAX_IMPORT_DIR_FILES})"
                ));
            }
            let remaining = MAX_IMPORT_DIR_BYTES.saturating_sub(budget.bytes);
            if sym_meta.len() > remaining {
                return Err(format!(
                    "plugin directory exceeds maximum total size ({MAX_IMPORT_DIR_BYTES} bytes)"
                ));
            }
            let mut reader = std::fs::File::open(&src_path)
                .map_err(|e| format!("failed to open {}: {e}", src_path.display()))?
                .take(remaining.saturating_add(1));
            let mut writer = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&dst_path)
                .map_err(|e| format!("failed to create {}: {e}", dst_path.display()))?;
            let copied = std::io::copy(&mut reader, &mut writer)
                .map_err(|e| format!("failed to copy {}: {e}", src_path.display()))?;
            if copied > remaining {
                return Err(format!(
                    "plugin directory exceeds maximum total size ({MAX_IMPORT_DIR_BYTES} bytes)"
                ));
            }
            budget.bytes = budget.bytes.saturating_add(copied);
        } else {
            return Err(format!(
                "unsupported special file in plugin directory: {}",
                src_path.display()
            ));
        }
    }
    Ok(())
}

fn classify_single_plugin_file(
    file_name: &str,
) -> Option<(PluginKind, Vec<PluginCapability>, &'static str, &str)> {
    let lower = file_name.to_ascii_lowercase();
    if lower.ends_with(".amtheme.json") {
        let stem = &file_name[..file_name.len() - ".amtheme.json".len()];
        Some((
            PluginKind::Theme,
            vec![PluginCapability::Theme],
            ".amtheme.json",
            stem,
        ))
    } else if lower.ends_with(".amlyrics.json") {
        let stem = &file_name[..file_name.len() - ".amlyrics.json".len()];
        Some((
            PluginKind::LyricsPreset,
            vec![PluginCapability::LyricsPreset],
            ".amlyrics.json",
            stem,
        ))
    } else if lower.ends_with(".js") {
        let stem = &file_name[..file_name.len() - ".js".len()];
        Some((
            PluginKind::ScriptJs,
            vec![PluginCapability::MusicSource],
            ".js",
            stem,
        ))
    } else if lower.ends_with(".clap") {
        let stem = &file_name[..file_name.len() - ".clap".len()];
        Some((
            PluginKind::AudioDsp,
            vec![PluginCapability::AudioDsp],
            ".clap",
            stem,
        ))
    } else {
        None
    }
}

fn sanitize_local_slug(raw_stem: &str) -> String {
    let mut slug = String::new();
    let mut prev_dash = false;
    for ch in raw_stem.chars() {
        let lower = ch.to_ascii_lowercase();
        if matches!(lower, 'a'..='z' | '0'..='9' | '_') {
            slug.push(lower);
            prev_dash = false;
        } else if !prev_dash && !slug.is_empty() {
            slug.push('-');
            prev_dash = true;
        }
    }
    let max_slug_len = 64 - "local.".len();
    if slug.len() > max_slug_len {
        slug.truncate(max_slug_len);
    }
    while slug.ends_with('-') || slug.ends_with('.') {
        slug.pop();
    }
    if slug.is_empty() {
        "plugin".to_string()
    } else {
        slug
    }
}

fn rename_dir_retry(src: &Path, dst: &Path) -> std::io::Result<()> {
    let mut last_err = None;
    for attempt in 0..5u64 {
        match std::fs::rename(src, dst) {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied && attempt < 4 => {
                last_err = Some(e);
                std::thread::sleep(Duration::from_millis(20 * (attempt + 1)));
            }
            Err(e) => return Err(e),
        }
    }
    Err(last_err.expect("retry loop recorded error"))
}

fn commit_staged_plugin(
    root: &Path,
    plugin_id: &str,
    stage_plugin_dir: &Path,
) -> Result<DiscoveredPlugin, String> {
    let dest = root.join(plugin_id);
    ensure_not_prod_appdata_in_sandbox(&dest)?;
    let canon_root = std::fs::canonicalize(root)
        .map_err(|e| format!("failed to canonicalize plugins root {}: {e}", root.display()))?;

    let mut backup: Option<PathBuf> = None;
    if let Ok(existing_meta) = std::fs::symlink_metadata(&dest) {
        if is_reparse_point(&existing_meta) {
            return Err(format!(
                "refusing to overwrite symlink or junction at {}",
                dest.display()
            ));
        }
        let canon_dest = std::fs::canonicalize(&dest)
            .map_err(|e| format!("failed to canonicalize destination {}: {e}", dest.display()))?;
        if !canon_dest.starts_with(&canon_root) || canon_dest == canon_root {
            return Err("destination escapes plugins root".to_string());
        }
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let seq = STAGE_COUNTER.fetch_add(1, Ordering::Relaxed);
        let bak_path = staging_parent_for(root).join(format!(
            ".amlight_plugin_bak_{}_{nanos}_{seq}",
            std::process::id()
        ));
        rename_dir_retry(&dest, &bak_path)
            .map_err(|e| format!("failed to back up existing plugin {}: {e}", dest.display()))?;
        backup = Some(bak_path);
    }

    if let Err(e) = rename_dir_retry(stage_plugin_dir, &dest) {
        if let Some(ref bak) = backup {
            let _ = rename_dir_retry(bak, &dest);
        }
        return Err(format!(
            "failed to move staged plugin into {}: {e}",
            dest.display()
        ));
    }

    if let Some(bak) = backup {
        let _ = std::fs::remove_dir_all(bak);
    }

    let inspected = inspect_plugin_dir_with_expected_id(&canon_root, &dest, plugin_id);
    if !inspected.is_valid() {
        let err = inspected
            .error
            .unwrap_or_else(|| "imported plugin failed validation".to_string());
        let _ = std::fs::remove_dir_all(&dest);
        return Err(err);
    }
    Ok(inspected)
}

/// Imports a plugin from either:
/// - a directory containing `plugin.json` (copied without following symlinks/junctions), or
/// - a single `.js`, `.amtheme.json`, `.amlyrics.json`, or `.clap` file (wrapped inside
///   `root/local.<sanitized>/` with a generated `plugin.json`).
pub fn import_local_path_into(root: &Path, src: &Path) -> Result<DiscoveredPlugin, String> {
    ensure_not_prod_appdata_in_sandbox(root)?;
    let sym_meta = std::fs::symlink_metadata(src)
        .map_err(|e| format!("cannot access {}: {e}", src.display()))?;
    if is_reparse_point(&sym_meta) {
        return Err(format!(
            "refusing to import from symlink or junction: {}",
            src.display()
        ));
    }

    std::fs::create_dir_all(root)
        .map_err(|e| format!("failed to create plugins directory {}: {e}", root.display()))?;
    let canon_root = std::fs::canonicalize(root)
        .map_err(|e| format!("failed to canonicalize plugins root: {e}"))?;
    let stage_wrapper = TempDirGuard::create_in(&staging_parent_for(root), ".amlight_plugin_stage")?;

    if sym_meta.is_dir() {
        let manifest_path = src.join("plugin.json");
        let manifest_meta = std::fs::symlink_metadata(&manifest_path).map_err(|_| {
            format!(
                "source directory does not contain plugin.json: {}",
                src.display()
            )
        })?;
        if is_reparse_point(&manifest_meta) {
            return Err("source plugin.json cannot be a symlink or junction".to_string());
        }
        let raw = read_bounded_utf8_file(&manifest_path, MAX_MANIFEST_BYTES)?;
        let manifest: PluginManifest = serde_json::from_str(raw.trim_start_matches('\u{feff}'))
            .map_err(|e| format!("invalid source plugin.json: {e}"))?;
        let plugin_id = PluginId::parse(&manifest.id)
            .map_err(|e| format!("invalid manifest.id in source plugin.json: {e}"))?;

        let canon_src = std::fs::canonicalize(src)
            .map_err(|e| format!("failed to canonicalize source directory: {e}"))?;
        let dest = root.join(plugin_id.as_str());
        if let Ok(canon_dest) = std::fs::canonicalize(&dest) {
            if canon_src == canon_dest {
                let existing =
                    inspect_plugin_dir_with_expected_id(&canon_root, &dest, plugin_id.as_str());
                return if existing.is_valid() {
                    Ok(existing)
                } else {
                    Err(existing
                        .error
                        .unwrap_or_else(|| "existing plugin is invalid".to_string()))
                };
            }
        }

        let staged_plugin = stage_wrapper.path().join(plugin_id.as_str());
        let mut budget = CopyBudget { files: 0, bytes: 0 };
        copy_dir_no_symlinks(&canon_src, src, &staged_plugin, 0, &mut budget)?;

        let canon_stage_wrapper = std::fs::canonicalize(stage_wrapper.path())
            .map_err(|e| format!("failed to canonicalize staging directory: {e}"))?;
        let check = inspect_plugin_dir_with_expected_id(
            &canon_stage_wrapper,
            &staged_plugin,
            plugin_id.as_str(),
        );
        if !check.is_valid() {
            return Err(check
                .error
                .unwrap_or_else(|| "staged plugin failed validation".to_string()));
        }

        commit_staged_plugin(root, plugin_id.as_str(), &staged_plugin)
    } else if sym_meta.is_file() {
        let file_name = src
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| "source file name is not valid UTF-8".to_string())?;
        let (kind, capabilities, ext, raw_stem) =
            classify_single_plugin_file(file_name).ok_or_else(|| {
                format!(
                    "unsupported plugin file '{file_name}': expected .js, .amtheme.json, .amlyrics.json, or .clap"
                )
            })?;
        if sym_meta.len() > MAX_IMPORT_DIR_BYTES {
            return Err(format!(
                "plugin file exceeds maximum allowed size ({MAX_IMPORT_DIR_BYTES} bytes)"
            ));
        }

        let slug = sanitize_local_slug(raw_stem);
        let id_str = format!("local.{slug}");
        let plugin_id = PluginId::parse(&id_str)?;
        let entry_stem = if is_windows_reserved_stem(&slug) {
            "plugin".to_string()
        } else {
            slug
        };
        let entry_name = format!("{entry_stem}{ext}");
        let display_name = {
            let trimmed = raw_stem.trim();
            if trimmed.is_empty() {
                plugin_id.as_str().to_string()
            } else {
                trimmed.to_string()
            }
        };

        let staged_plugin = stage_wrapper.path().join(plugin_id.as_str());
        std::fs::create_dir_all(&staged_plugin)
            .map_err(|e| format!("failed to create staging dir: {e}"))?;

        let copied = {
            let mut reader = std::fs::File::open(src)
                .map_err(|e| format!("failed to open source file: {e}"))?
                .take(MAX_IMPORT_DIR_BYTES.saturating_add(1));
            let mut writer = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(staged_plugin.join(&entry_name))
                .map_err(|e| format!("failed to create staged entry file: {e}"))?;
            let n = std::io::copy(&mut reader, &mut writer)
                .map_err(|e| format!("failed to copy source file: {e}"))?;
            // Explicit drop releases the Windows file handle before renaming `staged_plugin`.
            drop(writer);
            drop(reader);
            n
        };
        if copied > MAX_IMPORT_DIR_BYTES {
            return Err(format!(
                "plugin file exceeds maximum allowed size ({MAX_IMPORT_DIR_BYTES} bytes)"
            ));
        }

        let manifest = PluginManifest {
            schema_version: SUPPORTED_SCHEMA_VERSION,
            id: plugin_id.as_str().to_string(),
            name: display_name,
            version: "0.1.0".to_string(),
            author: "Local Import".to_string(),
            kind,
            capabilities,
            entry: Some(entry_name),
            ..PluginManifest::default()
        };
        let manifest_json = serde_json::to_string_pretty(&manifest)
            .map_err(|e| format!("failed to serialize generated plugin.json: {e}"))?;
        std::fs::write(staged_plugin.join("plugin.json"), manifest_json.as_bytes())
            .map_err(|e| format!("failed to write generated plugin.json: {e}"))?;

        commit_staged_plugin(root, plugin_id.as_str(), &staged_plugin)
    } else {
        Err(format!(
            "unsupported plugin source path: {}",
            src.display()
        ))
    }
}

fn validate_import_url(url_str: &str) -> Result<(url::Url, String), String> {
    let trimmed = url_str.trim();
    let parsed = url::Url::parse(trimmed).map_err(|e| format!("invalid import URL: {e}"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(format!(
            "unsupported URL scheme '{}': only http and https are allowed",
            parsed.scheme()
        ));
    }
    if parsed.host().is_none() {
        return Err("import URL must include a host".to_string());
    }
    let last_seg = parsed
        .path_segments()
        .and_then(|mut s| s.rfind(|seg| !seg.is_empty()))
        .ok_or_else(|| "import URL must point to a plugin file".to_string())?;
    let decoded = percent_encoding::percent_decode_str(last_seg)
        .decode_utf8()
        .map_err(|_| "import URL filename is not valid UTF-8".to_string())?
        .into_owned();
    let (_, _, ext, raw_stem) = classify_single_plugin_file(&decoded).ok_or_else(|| {
        format!(
            "unsupported plugin URL file '{decoded}': expected .js, .amtheme.json, .amlyrics.json, or .clap"
        )
    })?;
    let slug = sanitize_local_slug(raw_stem);
    let safe_stem = if is_windows_reserved_stem(&slug) {
        "plugin".to_string()
    } else {
        slug
    };
    Ok((parsed, format!("{safe_stem}{ext}")))
}

/// Downloads a single-file plugin over `http`/`https` (capped at `4 MiB`) using AM-Light's
/// zero-cookie HTTP client and installs it into `root`.
pub async fn import_url_into(root: &Path, url_str: &str) -> Result<DiscoveredPlugin, String> {
    ensure_not_prod_appdata_in_sandbox(root)?;
    let (parsed, safe_filename) = validate_import_url(url_str)?;

    let client = crate::http_client::browser_api();
    let bytes = tokio::time::timeout(Duration::from_secs(30), async {
        let mut resp = client
            .get(parsed)
            .send()
            .await
            .map_err(|e| format!("failed to download plugin: {e}"))?;
        if !matches!(resp.url().scheme(), "http" | "https") {
            return Err("redirected to unsupported URL scheme".to_string());
        }
        if !resp.status().is_success() {
            return Err(format!(
                "plugin download returned HTTP {}",
                resp.status().as_u16()
            ));
        }
        if let Some(len) = resp.content_length() {
            if len > MAX_IMPORT_URL_BYTES as u64 {
                return Err(format!(
                    "plugin download exceeds maximum size of {MAX_IMPORT_URL_BYTES} bytes"
                ));
            }
        }
        let mut buf = Vec::new();
        while let Some(chunk) = resp
            .chunk()
            .await
            .map_err(|e| format!("failed to read plugin download body: {e}"))?
        {
            if buf.len().saturating_add(chunk.len()) > MAX_IMPORT_URL_BYTES {
                return Err(format!(
                    "plugin download exceeds maximum size of {MAX_IMPORT_URL_BYTES} bytes"
                ));
            }
            buf.extend_from_slice(&chunk);
        }
        Ok::<Vec<u8>, String>(buf)
    })
    .await
    .map_err(|_| "plugin download timed out".to_string())??;

    let dl_dir = TempDirGuard::create_in(&std::env::temp_dir(), "amlight_plugin_dl")?;
    let dl_file = dl_dir.path().join(safe_filename);
    std::fs::write(&dl_file, &bytes)
        .map_err(|e| format!("failed to write downloaded plugin: {e}"))?;
    import_local_path_into(root, &dl_file)
}

/// Synchronous wrapper around [`import_url_into`], safe to call from both non-async threads and
/// active Tokio worker threads.
pub fn import_url_into_blocking(root: &Path, url_str: &str) -> Result<DiscoveredPlugin, String> {
    // Validate URL before spinning up a runtime or thread.
    let _ = validate_import_url(url_str)?;
    let root_owned = root.to_path_buf();
    let url_owned = url_str.to_string();

    let run = move || -> Result<DiscoveredPlugin, String> {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| format!("failed to create tokio runtime for plugin import: {e}"))?;
        rt.block_on(import_url_into(&root_owned, &url_owned))
    };

    if tokio::runtime::Handle::try_current().is_ok() {
        std::thread::spawn(run)
            .join()
            .map_err(|_| "plugin download thread panicked".to_string())?
    } else {
        run()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::ScopedTestDataDir;

    #[test]
    fn scan_handles_missing_root_and_rejects_invalid_plugins() {
        let guard = ScopedTestDataDir::temp_unique("disc_scan");
        let root = guard.root().join("plugins");

        // Missing root returns empty without creating it.
        assert!(scan_plugins_dir(&root).is_empty());
        assert!(!root.exists());

        std::fs::create_dir_all(&root).unwrap();

        // 1. Valid script plugin with existing entry and extra unknown manifest fields.
        let valid_dir = root.join("com.example.valid");
        std::fs::create_dir_all(&valid_dir).unwrap();
        std::fs::write(valid_dir.join("index.js"), "export default {};").unwrap();
        std::fs::write(
            valid_dir.join("plugin.json"),
            serde_json::json!({
                "id": "com.example.valid",
                "name": "Valid Plugin",
                "version": "1.0.0",
                "author": "Tester",
                "kind": "script_js",
                "capabilities": ["music_source"],
                "entry": "index.js",
                "future_phase_field": { "nested": 42 }
            })
            .to_string(),
        )
        .unwrap();

        // 2. Spoofed builtin.* folder.
        let spoof_dir = root.join("builtin.spoof");
        std::fs::create_dir_all(&spoof_dir).unwrap();
        std::fs::write(
            spoof_dir.join("plugin.json"),
            serde_json::json!({ "id": "builtin.spoof", "name": "Spoof" }).to_string(),
        )
        .unwrap();

        // 3. Folder / manifest.id mismatch.
        let mismatch_dir = root.join("com.example.folder");
        std::fs::create_dir_all(&mismatch_dir).unwrap();
        std::fs::write(
            mismatch_dir.join("plugin.json"),
            serde_json::json!({ "id": "com.example.other", "name": "Mismatch" }).to_string(),
        )
        .unwrap();

        // 4. Oversized plugin.json (> 256 KiB).
        let huge_dir = root.join("com.example.huge");
        std::fs::create_dir_all(&huge_dir).unwrap();
        let huge_payload = " ".repeat(MAX_MANIFEST_BYTES + 128);
        std::fs::write(huge_dir.join("plugin.json"), huge_payload).unwrap();

        // 5. Path traversal in entry ("../escape.js").
        let escape_dir = root.join("com.example.escape");
        std::fs::create_dir_all(&escape_dir).unwrap();
        std::fs::write(
            escape_dir.join("plugin.json"),
            serde_json::json!({
                "id": "com.example.escape",
                "name": "Escape",
                "kind": "script_js",
                "entry": "../escape.js"
            })
            .to_string(),
        )
        .unwrap();

        // 6. Real Windows directory junction pointing outside plugins_dir.
        #[cfg(target_os = "windows")]
        {
            let outside = guard.root().join("outside_secret_plugin");
            std::fs::create_dir_all(&outside).unwrap();
            std::fs::write(outside.join("index.js"), "// outside").unwrap();
            std::fs::write(
                outside.join("plugin.json"),
                serde_json::json!({
                    "id": "com.example.junction",
                    "name": "Outside Junction",
                    "kind": "script_js",
                    "entry": "index.js"
                })
                .to_string(),
            )
            .unwrap();
            let junction_path = root.join("com.example.junction");
            let status = std::process::Command::new("cmd")
                .args([
                    "/C",
                    "mklink",
                    "/J",
                    junction_path.to_str().unwrap(),
                    outside.to_str().unwrap(),
                ])
                .status()
                .expect("run mklink /J");
            assert!(status.success(), "mklink /J must succeed on Windows");
        }

        let scanned = scan_plugins_dir(&root);
        let valid: Vec<&DiscoveredPlugin> = scanned.iter().filter(|p| p.is_valid()).collect();
        assert_eq!(valid.len(), 1, "expected only 1 valid plugin, got {scanned:?}");
        assert_eq!(valid[0].id, "com.example.valid");
        let manifest = valid[0].manifest.as_ref().unwrap();
        assert_eq!(manifest.schema_version, 1);
        assert_eq!(manifest.extra["future_phase_field"]["nested"], 42);

        let find_err = |id: &str| -> String {
            let entry = scanned
                .iter()
                .find(|p| p.id == id)
                .unwrap_or_else(|| panic!("expected entry for {id}"));
            assert!(!entry.is_valid(), "{id} must be rejected");
            entry.error.clone().expect("error message")
        };

        assert!(find_err("builtin.spoof").to_ascii_lowercase().contains("builtin"));
        assert!(find_err("com.example.folder").to_ascii_lowercase().contains("match"));
        assert!(find_err("com.example.huge").to_ascii_lowercase().contains("size"));
        assert!(find_err("com.example.escape").to_ascii_lowercase().contains("escape"));

        #[cfg(target_os = "windows")]
        {
            let jerr = find_err("com.example.junction").to_ascii_lowercase();
            assert!(
                jerr.contains("escape") || jerr.contains("junction") || jerr.contains("symlink"),
                "unexpected junction error: {jerr}"
            );
            // Clean up junction cleanly before ScopedTestDataDir drops.
            let _ = std::fs::remove_dir(root.join("com.example.junction"));
        }
    }

    #[test]
    fn import_url_rejects_disallowed_schemes_and_extensions() {
        let guard = ScopedTestDataDir::temp_unique("disc_url");
        let root = guard.root().join("plugins");
        assert!(import_url_into_blocking(&root, "file:///C:/Windows/win.ini").is_err());
        assert!(import_url_into_blocking(&root, "ftp://example.com/a.js").is_err());
        assert!(import_url_into_blocking(&root, "javascript:alert(1)").is_err());
        assert!(import_url_into_blocking(&root, "https://example.com/dropper.exe").is_err());
        assert!(import_url_into_blocking(&root, "https://example.com/").is_err());
    }

    #[test]
    fn plugin_id_validation_rules() {
        assert!(PluginId::parse("ab").is_ok());
        assert!(PluginId::parse("com.example.my_plugin-2").is_ok());
        assert!(PluginId::parse("console").is_ok());
        assert!(PluginId::parse("com10").is_ok());

        assert!(PluginId::parse("").is_err());
        assert!(PluginId::parse("a").is_err());
        assert!(PluginId::parse(&"a".repeat(65)).is_err());
        assert!(PluginId::parse("Upper").is_err());
        assert!(PluginId::parse(".leading").is_err());
        assert!(PluginId::parse("trailing.").is_err());
        assert!(PluginId::parse("-leading").is_err());
        assert!(PluginId::parse("trailing-").is_err());
        assert!(PluginId::parse("a..b").is_err());
        assert!(PluginId::parse("a/b").is_err());
        assert!(PluginId::parse("a\\b").is_err());
        assert!(PluginId::parse("builtin.netease").is_err());
        assert!(PluginId::parse("Builtin.netease").is_err());
        assert!(PluginId::parse("con").is_err());
        assert!(PluginId::parse("con.plugin").is_err());
        assert!(PluginId::parse("nul").is_err());
        assert!(PluginId::parse("prn").is_err());
        assert!(PluginId::parse("aux").is_err());
        assert!(PluginId::parse("com1").is_err());
        assert!(PluginId::parse("com9.test").is_err());
        assert!(PluginId::parse("lpt1").is_err());
        assert!(PluginId::parse("lpt9.js").is_err());
    }
}
