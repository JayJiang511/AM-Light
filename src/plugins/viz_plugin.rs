//! Phase 3 `.amviz` HLSL visualizer shader plugin system.
//!
//! Compiles under BOTH `full-app` and standalone `--no-default-features --features viz-studio`
//! (zero optional Cargo dependencies). Provides:
//! - Unified `plugin.json` and standalone `.amviz` descriptor parsing with strict lexical and
//!   canonical directory containment (rejecting `..`, absolute paths, and symlinks/junctions).
//! - [`VizGuardLock`]: persistent `viz_guard.lock` 3-frame GPU TDR circuit breaker and
//!   `viz_quarantine.json` isolation per `(plugin_id, source_hash)`.
//! - [`VizHotReloadWatcher`]: lazy overlapped `ReadDirectoryChangesW` watcher with instant
//!   `CreateEventW` + `CancelIoEx` teardown on [`Drop`] and debounced dirty plugin tracking.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Maximum number of `user_params` floats bound into constant buffer `b1` (4 x `float4`).
pub const MAX_VIZ_USER_PARAMS: usize = 16;
/// Maximum ping-pong `RGBA16F` feedback texture width in pixels.
pub const MAX_VIZ_FEEDBACK_W: u32 = 1280;
/// Maximum ping-pong `RGBA16F` feedback texture height in pixels.
pub const MAX_VIZ_FEEDBACK_H: u32 = 720;
/// Maximum permitted `.hlsl` / `.amviz` source file size (512 KiB).
pub const MAX_VIZ_SHADER_BYTES: usize = 512 * 1024;
/// Maximum permitted `plugin.json` manifest size (256 KiB).
pub const MAX_VIZ_MANIFEST_BYTES: usize = 256 * 1024;
/// Maximum permitted guard/quarantine JSON state file size (512 KiB).
const MAX_GUARD_STATE_BYTES: usize = 512 * 1024;
/// Consecutive successful rendered frames required before clearing `viz_guard.lock`.
pub const TDR_STABLE_FRAMES_REQUIRED: u32 = 3;
/// Default HLSL pixel shader entry point when `entry_point` is omitted.
pub const DEFAULT_VIZ_ENTRY_POINT: &str = "PSMain";
/// Default debounce window for file-change hot-reload notifications.
const DEFAULT_HOT_RELOAD_DEBOUNCE: Duration = Duration::from_millis(60);

const FNV1A_64_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
const FNV1A_64_PRIME: u64 = 0x0000_0100_0000_01b3;
static TMP_FILE_COUNTER: AtomicU64 = AtomicU64::new(1);

/// Computes a deterministic 64-bit FNV-1a hash over HLSL source and entry point.
pub fn compute_viz_source_hash(source: &str, entry_point: &str) -> u64 {
    let mut h = FNV1A_64_OFFSET_BASIS;
    for b in entry_point.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(FNV1A_64_PRIME);
    }
    h ^= 0xff;
    h = h.wrapping_mul(FNV1A_64_PRIME);
    for b in source.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(FNV1A_64_PRIME);
    }
    h
}

/// Validates that `entry_point` is a safe ASCII HLSL identifier (`[A-Za-z_][A-Za-z0-9_]*`).
pub fn is_valid_hlsl_identifier(name: &str) -> bool {
    let mut bytes = name.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == b'_') || name.len() > 128 {
        return false;
    }
    bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// Single numeric slider parameter exposed by a `.amviz` shader plugin (`b1`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct VizUserParamSpec {
    pub id: String,
    pub label: String,
    pub min: f32,
    pub max: f32,
    pub default: f32,
    pub step: f32,
}

impl VizUserParamSpec {
    /// Produces a sanitized parameter specification with finite bounds (`min < max`),
    /// clamped `default`, and non-negative `step`.
    pub fn sanitized(
        idx: usize,
        id: String,
        label: String,
        min: f32,
        max: f32,
        default: f32,
        step: f32,
    ) -> Self {
        let mut lo = if min.is_finite() { min } else { 0.0 };
        let mut hi = if max.is_finite() { max } else { lo + 1.0 };
        if lo > hi {
            std::mem::swap(&mut lo, &mut hi);
        }
        if (hi - lo) <= 1e-6 || !(hi - lo).is_finite() {
            lo = if lo.is_finite() { lo } else { 0.0 };
            hi = lo + 1.0;
        }
        let span = hi - lo;
        let clean_step = if step.is_finite() && step > 0.0 {
            step.min(span)
        } else {
            0.0
        };
        let clean_id = {
            let t = id.trim();
            if t.is_empty() {
                format!("param_{idx}")
            } else {
                t.chars().take(48).collect()
            }
        };
        let clean_label = {
            let t = label.trim();
            if t.is_empty() {
                clean_id.clone()
            } else {
                t.chars().take(48).collect()
            }
        };
        let raw_default = if default.is_finite() { default } else { lo };
        let spec = Self {
            id: clean_id,
            label: clean_label,
            min: lo,
            max: hi,
            default: raw_default.clamp(lo, hi),
            step: clean_step,
        };
        let quantized_default = spec.clamp_and_quantize(spec.default);
        Self {
            default: quantized_default,
            ..spec
        }
    }

    /// Clamps `value` into `[min, max]` and snaps to `step` when `step > 0`.
    #[inline]
    pub fn clamp_and_quantize(&self, value: f32) -> f32 {
        let v = if value.is_finite() {
            value.clamp(self.min, self.max)
        } else {
            self.default
        };
        if self.step > 1e-6 {
            let snapped = self.min + ((v - self.min) / self.step).round() * self.step;
            snapped.clamp(self.min, self.max)
        } else {
            v
        }
    }

    /// Maps `value` linearly to `0.0..=1.0`.
    #[inline]
    pub fn normalized(&self, value: f32) -> f32 {
        let span = self.max - self.min;
        if !span.is_finite() || span <= 1e-6 {
            return 0.0;
        }
        ((self.clamp_and_quantize(value) - self.min) / span).clamp(0.0, 1.0)
    }

    /// Maps normalized `t` in `0.0..=1.0` back to a quantized parameter value.
    #[inline]
    pub fn from_normalized(&self, t: f32) -> f32 {
        let u = if t.is_finite() { t.clamp(0.0, 1.0) } else { 0.0 };
        self.clamp_and_quantize(self.min + u * (self.max - self.min))
    }

    /// Formats `value` with decimal precision matching `self.step`.
    pub fn format_value(&self, value: f32) -> String {
        let v = self.clamp_and_quantize(value);
        if self.step >= 1.0 && (self.step - self.step.round()).abs() < 1e-4 {
            format!("{v:.0}")
        } else if self.step >= 0.1 && (self.step * 10.0 - (self.step * 10.0).round()).abs() < 1e-3 {
            format!("{v:.1}")
        } else {
            format!("{v:.2}")
        }
    }
}

/// Parsed descriptor for an installed `.amviz` HLSL visualizer plugin.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct VizPluginDescriptor {
    pub id: String,
    pub name: String,
    pub version: String,
    pub author: String,
    pub description: String,
    pub dir: PathBuf,
    pub shader_path: PathBuf,
    pub entry_point: String,
    pub uses_feedback: bool,
    pub uses_cover: bool,
    pub user_params: Vec<VizUserParamSpec>,
}

impl VizPluginDescriptor {
    /// Returns the 16-float default parameter array aligned with `b1`.
    pub fn default_param_values(&self) -> [f32; MAX_VIZ_USER_PARAMS] {
        let mut out = [0.0f32; MAX_VIZ_USER_PARAMS];
        for (i, spec) in self.user_params.iter().take(MAX_VIZ_USER_PARAMS).enumerate() {
            out[i] = spec.default;
        }
        out
    }

    /// Reads the bounded HLSL source (`<= 512 KiB`) from `shader_path`, re-verifying containment
    /// and unwrapping `.amviz` JSON wrappers when present. Returns `(hlsl_source, source_hash)`.
    pub fn read_shader_source(&self) -> Result<(String, u64), String> {
        let canon_dir = std::fs::canonicalize(&self.dir)
            .map_err(|e| format!("failed to canonicalize plugin dir: {e}"))?;
        let sym_meta = std::fs::symlink_metadata(&self.shader_path)
            .map_err(|e| format!("failed to stat shader file: {e}"))?;
        if is_reparse_point(&sym_meta) {
            return Err("shader file cannot be a symlink or junction".to_string());
        }
        let canon_shader = std::fs::canonicalize(&self.shader_path)
            .map_err(|e| format!("failed to resolve shader file: {e}"))?;
        if !canon_shader.starts_with(&canon_dir) || canon_shader == canon_dir {
            return Err("shader file resolves outside plugin directory".to_string());
        }
        let raw = read_bounded_utf8_file(&self.shader_path, MAX_VIZ_SHADER_BYTES)?;
        let stripped = raw.trim_start_matches('\u{feff}');
        let is_amviz = self
            .shader_path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("amviz"));
        let source = if is_amviz && stripped.trim_start().starts_with('{') {
            let val: Value = serde_json::from_str(stripped)
                .map_err(|e| format!("invalid .amviz JSON wrapper: {e}"))?;
            extract_amviz_hlsl(&val)
                .ok_or_else(|| ".amviz JSON wrapper missing 'hlsl' or 'source' string".to_string())?
        } else {
            stripped.to_string()
        };
        let hash = compute_viz_source_hash(&source, &self.entry_point);
        Ok((source, hash))
    }
}

fn is_windows_reserved_stem(stem: &str) -> bool {
    let upper = stem.to_ascii_uppercase();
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

fn validate_viz_plugin_id(raw: &str) -> Result<String, String> {
    if raw.contains('/') || raw.contains('\\') || raw.contains('\0') {
        return Err(format!(
            "plugin id '{raw}' cannot contain path separators or NUL"
        ));
    }
    if raw.to_ascii_lowercase().starts_with("builtin.") {
        return Err(format!(
            "plugin id '{raw}' cannot use reserved 'builtin.' prefix"
        ));
    }
    if raw.len() < 2 || raw.len() > 64 {
        return Err(format!(
            "plugin id '{raw}' must be between 2 and 64 ASCII characters"
        ));
    }
    if raw.starts_with('.') || raw.ends_with('.') || raw.starts_with('-') || raw.ends_with('-') {
        return Err(format!(
            "plugin id '{raw}' cannot start or end with '.' or '-'"
        ));
    }
    if raw.contains("..") {
        return Err(format!("plugin id '{raw}' cannot contain '..'"));
    }
    if !raw
        .bytes()
        .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'.' | b'_' | b'-'))
    {
        return Err(format!(
            "plugin id '{raw}' may only contain lowercase ASCII letters, digits, '.', '_', or '-'"
        ));
    }
    let stem = raw.split('.').next().unwrap_or(raw);
    if is_windows_reserved_stem(stem) {
        return Err(format!(
            "plugin id '{raw}' uses Windows reserved device name '{stem}'"
        ));
    }
    Ok(raw.to_string())
}

#[cfg(target_os = "windows")]
fn is_reparse_point(meta: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
    meta.file_type().is_symlink() || (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
}

#[cfg(not(target_os = "windows"))]
fn is_reparse_point(meta: &std::fs::Metadata) -> bool {
    meta.file_type().is_symlink()
}

fn ensure_not_prod_appdata_in_sandbox(path: &Path) -> Result<(), String> {
    if !crate::paths::is_test_sandbox() {
        return Ok(());
    }
    let lower = path
        .to_string_lossy()
        .replace('/', "\\")
        .to_ascii_lowercase();
    let is_prod_appdata = (lower.contains("\\appdata\\roaming\\amlight\\")
        || lower.contains("\\appdata\\local\\amlight\\"))
        && !lower.contains("\\temp\\")
        && !lower.contains("\\amlight_paths_sandbox_")
        && !lower.contains("\\amlight_test_sandbox\\");
    if is_prod_appdata {
        return Err(format!(
            "refusing to touch production AppData path inside test sandbox: {}",
            path.display()
        ));
    }
    Ok(())
}

fn read_bounded_utf8_file(path: &Path, max_bytes: usize) -> Result<String, String> {
    let file = std::fs::File::open(path)
        .map_err(|e| format!("failed to open {}: {e}", path.display()))?;
    let meta = file
        .metadata()
        .map_err(|e| format!("failed to stat {}: {e}", path.display()))?;
    if !meta.is_file() {
        return Err(format!("{} is not a regular file", path.display()));
    }
    if meta.len() > max_bytes as u64 {
        return Err(format!(
            "{} exceeds maximum size of {max_bytes} bytes ({} bytes)",
            path.display(),
            meta.len()
        ));
    }
    let mut buf = Vec::with_capacity((meta.len() as usize).min(max_bytes));
    file.take((max_bytes as u64) + 1)
        .read_to_end(&mut buf)
        .map_err(|e| format!("failed to read {}: {e}", path.display()))?;
    if buf.len() > max_bytes {
        return Err(format!(
            "{} exceeds maximum size of {max_bytes} bytes",
            path.display()
        ));
    }
    String::from_utf8(buf).map_err(|e| format!("{} is not valid UTF-8: {e}", path.display()))
}

fn atomic_write_bytes(path: &Path, data: &[u8]) -> Result<(), String> {
    ensure_not_prod_appdata_in_sandbox(path)?;
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create directory {}: {e}", parent.display()))?;
    }
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let seq = TMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| "viz".to_string());
    let tmp_name = format!("{file_name}.{}.{nanos}.{seq}.tmp", std::process::id());
    let tmp = match path.parent().filter(|p| !p.as_os_str().is_empty()) {
        Some(parent) => parent.join(tmp_name),
        None => PathBuf::from(tmp_name),
    };
    let write_res = (|| -> Result<(), String> {
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .map_err(|e| format!("failed to create temp file {}: {e}", tmp.display()))?;
        f.write_all(data)
            .map_err(|e| format!("failed to write temp file {}: {e}", tmp.display()))?;
        let _ = f.sync_all();
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = std::fs::remove_file(&tmp);
        return Err(err);
    }
    if let Err(err) = replace_file_atomic(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(err);
    }
    Ok(())
}

#[cfg(target_os = "windows")]
fn replace_file_atomic(src: &Path, dst: &Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::{
        MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
    };
    let src_w: Vec<u16> = src.as_os_str().encode_wide().chain(Some(0)).collect();
    let dst_w: Vec<u16> = dst.as_os_str().encode_wide().chain(Some(0)).collect();
    // SAFETY: Both UTF-16 buffers are NUL-terminated and live for the duration of the call.
    if unsafe {
        MoveFileExW(
            PCWSTR(src_w.as_ptr()),
            PCWSTR(dst_w.as_ptr()),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    }
    .is_ok()
    {
        return Ok(());
    }
    // SAFETY: Same live NUL-terminated UTF-16 buffers.
    unsafe {
        MoveFileExW(
            PCWSTR(src_w.as_ptr()),
            PCWSTR(dst_w.as_ptr()),
            MOVEFILE_REPLACE_EXISTING,
        )
    }
    .map_err(|e| format!("failed to replace {} atomically: {e}", dst.display()))
}

#[cfg(not(target_os = "windows"))]
fn replace_file_atomic(src: &Path, dst: &Path) -> Result<(), String> {
    std::fs::rename(src, dst)
        .map_err(|e| format!("failed to replace {} atomically: {e}", dst.display()))
}

fn unix_now_sec() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn validate_contained_shader_path(
    canon_plugin_dir: &Path,
    plugin_dir: &Path,
    rel: &str,
) -> Result<PathBuf, String> {
    let trimmed = rel.trim();
    if trimmed.is_empty() {
        return Err("shader_path is empty".to_string());
    }
    if trimmed.contains('\0') {
        return Err("shader_path contains NUL byte".to_string());
    }
    let rel_path = Path::new(trimmed);
    if rel_path.is_absolute() {
        return Err(format!("shader_path must be relative: '{trimmed}'"));
    }
    let mut saw_normal = false;
    for comp in rel_path.components() {
        match comp {
            Component::Normal(_) => saw_normal = true,
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(format!(
                    "shader_path escapes plugin directory: '{trimmed}'"
                ));
            }
        }
    }
    if !saw_normal {
        return Err(format!(
            "shader_path must refer to a file inside plugin directory: '{trimmed}'"
        ));
    }
    let candidate = plugin_dir.join(rel_path);
    let sym_meta = std::fs::symlink_metadata(&candidate)
        .map_err(|_| format!("shader_path file does not exist: '{trimmed}'"))?;
    if is_reparse_point(&sym_meta) {
        return Err(format!(
            "shader_path cannot be a symlink or junction: '{trimmed}'"
        ));
    }
    let canon = std::fs::canonicalize(&candidate)
        .map_err(|e| format!("shader_path cannot be resolved: {e}"))?;
    if !canon.starts_with(canon_plugin_dir) || canon == canon_plugin_dir {
        return Err(format!(
            "shader_path resolves outside plugin directory: '{trimmed}'"
        ));
    }
    let target_meta =
        std::fs::metadata(&canon).map_err(|e| format!("shader_path metadata error: {e}"))?;
    if !target_meta.is_file() {
        return Err(format!("shader_path must be a regular file: '{trimmed}'"));
    }
    Ok(candidate)
}

fn value_as_f32(v: Option<&Value>, fallback: f32) -> f32 {
    match v {
        Some(Value::Number(n)) => n.as_f64().map(|x| x as f32).unwrap_or(fallback),
        Some(Value::String(s)) => s.trim().parse::<f32>().unwrap_or(fallback),
        _ => fallback,
    }
}

fn parse_user_params_value(raw: Option<&Value>) -> Vec<VizUserParamSpec> {
    let Some(arr) = raw.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(arr.len().min(MAX_VIZ_USER_PARAMS));
    for (idx, item) in arr.iter().take(MAX_VIZ_USER_PARAMS).enumerate() {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let id = obj
            .get("id")
            .or_else(|| obj.get("key"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let label = obj
            .get("label")
            .or_else(|| obj.get("name"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let min = value_as_f32(obj.get("min"), 0.0);
        let max = value_as_f32(obj.get("max"), 1.0);
        let default = value_as_f32(obj.get("default"), min);
        let step = value_as_f32(obj.get("step"), 0.0);
        out.push(VizUserParamSpec::sanitized(
            idx, id, label, min, max, default, step,
        ));
    }
    out
}

fn extract_amviz_hlsl(val: &Value) -> Option<String> {
    val.get("hlsl")
        .or_else(|| val.get("source"))
        .or_else(|| val.get("shader"))
        .and_then(Value::as_str)
        .map(ToString::to_string)
}

fn str_field<'a>(obj: &'a serde_json::Map<String, Value>, key: &str) -> Option<&'a str> {
    obj.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn bool_field(obj: &serde_json::Map<String, Value>, key: &str) -> Option<bool> {
    obj.get(key).and_then(Value::as_bool)
}

fn is_visualizer_manifest(obj: &serde_json::Map<String, Value>) -> bool {
    if str_field(obj, "kind").is_some_and(|k| k.eq_ignore_ascii_case("visualizer")) {
        return true;
    }
    obj.get("capabilities")
        .and_then(Value::as_array)
        .is_some_and(|caps| {
            caps.iter()
                .filter_map(Value::as_str)
                .any(|c| c.eq_ignore_ascii_case("visualizer"))
        })
}

/// Parses a unified `plugin.json` manifest string for `plugin_dir`.
///
/// Returns `Ok(None)` when the manifest describes a non-visualizer plugin (neither
/// `kind == "visualizer"` nor `capabilities` containing `"visualizer"`).
pub fn parse_viz_manifest_json(
    plugin_dir: &Path,
    json_str: &str,
) -> Result<Option<VizPluginDescriptor>, String> {
    let dir_meta = std::fs::symlink_metadata(plugin_dir)
        .map_err(|e| format!("failed to inspect plugin dir: {e}"))?;
    if is_reparse_point(&dir_meta) {
        return Err("plugin directory cannot be a symlink or junction".to_string());
    }
    let canon_dir = std::fs::canonicalize(plugin_dir)
        .map_err(|e| format!("failed to canonicalize plugin dir: {e}"))?;
    if !canon_dir.is_dir() {
        return Err("plugin path is not a directory".to_string());
    }

    let root_val: Value = serde_json::from_str(json_str.trim_start_matches('\u{feff}'))
        .map_err(|e| format!("invalid plugin.json: {e}"))?;
    let obj = root_val
        .as_object()
        .ok_or_else(|| "plugin.json root must be a JSON object".to_string())?;
    if !is_visualizer_manifest(obj) {
        return Ok(None);
    }

    let folder_name = plugin_dir
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("");
    let raw_id = str_field(obj, "id").unwrap_or(folder_name);
    let id = validate_viz_plugin_id(raw_id)?;

    let viz_obj = obj.get("visualizer").and_then(Value::as_object);
    let entry_rel = str_field(obj, "entry")
        .or_else(|| viz_obj.and_then(|v| str_field(v, "entry")))
        .or_else(|| viz_obj.and_then(|v| str_field(v, "shader")))
        .ok_or_else(|| "visualizer plugin.json missing 'entry' shader path".to_string())?;
    let shader_path = validate_contained_shader_path(&canon_dir, plugin_dir, entry_rel)?;

    // Optional `.amviz` JSON wrapper metadata fallback when entry points at a JSON `.amviz`.
    let wrapper_val: Option<Value> = if shader_path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("amviz"))
    {
        read_bounded_utf8_file(&shader_path, MAX_VIZ_SHADER_BYTES)
            .ok()
            .and_then(|raw| {
                let s = raw.trim_start_matches('\u{feff}').trim_start();
                if s.starts_with('{') {
                    serde_json::from_str::<Value>(s).ok()
                } else {
                    None
                }
            })
    } else {
        None
    };
    let wrapper_obj = wrapper_val.as_ref().and_then(Value::as_object);

    let name = str_field(obj, "name")
        .or_else(|| wrapper_obj.and_then(|w| str_field(w, "name")))
        .unwrap_or(&id)
        .to_string();
    let version = str_field(obj, "version")
        .or_else(|| wrapper_obj.and_then(|w| str_field(w, "version")))
        .unwrap_or("0.0.0")
        .to_string();
    let author = str_field(obj, "author")
        .or_else(|| wrapper_obj.and_then(|w| str_field(w, "author")))
        .unwrap_or("")
        .to_string();
    let description = str_field(obj, "description")
        .or_else(|| wrapper_obj.and_then(|w| str_field(w, "description")))
        .unwrap_or("")
        .to_string();

    let entry_point = viz_obj
        .and_then(|v| str_field(v, "entry_point"))
        .or_else(|| str_field(obj, "entry_point"))
        .or_else(|| wrapper_obj.and_then(|w| str_field(w, "entry_point")))
        .unwrap_or(DEFAULT_VIZ_ENTRY_POINT)
        .to_string();
    if !is_valid_hlsl_identifier(&entry_point) {
        return Err(format!("invalid HLSL entry_point '{entry_point}'"));
    }

    let uses_feedback = viz_obj
        .and_then(|v| bool_field(v, "uses_feedback"))
        .or_else(|| bool_field(obj, "uses_feedback"))
        .or_else(|| wrapper_obj.and_then(|w| bool_field(w, "uses_feedback")))
        .unwrap_or(false);
    let uses_cover = viz_obj
        .and_then(|v| bool_field(v, "uses_cover"))
        .or_else(|| bool_field(obj, "uses_cover"))
        .or_else(|| wrapper_obj.and_then(|w| bool_field(w, "uses_cover")))
        .unwrap_or(false);

    let params_val = viz_obj
        .and_then(|v| v.get("user_params"))
        .or_else(|| obj.get("user_params"))
        .or_else(|| wrapper_obj.and_then(|w| w.get("user_params")));
    let user_params = parse_user_params_value(params_val);

    Ok(Some(VizPluginDescriptor {
        id,
        name,
        version,
        author,
        description,
        dir: plugin_dir.to_path_buf(),
        shader_path,
        entry_point,
        uses_feedback,
        uses_cover,
        user_params,
    }))
}

fn parse_standalone_amviz_in_dir(
    canon_dir: &Path,
    plugin_dir: &Path,
) -> Result<Option<VizPluginDescriptor>, String> {
    let Ok(rd) = std::fs::read_dir(plugin_dir) else {
        return Ok(None);
    };
    let mut amviz_files: Vec<String> = Vec::new();
    for entry in rd.flatten() {
        let fname = entry.file_name();
        let Some(name_str) = fname.to_str() else {
            continue;
        };
        if Path::new(name_str)
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("amviz"))
        {
            amviz_files.push(name_str.to_string());
        }
    }
    amviz_files.sort();
    let Some(first_rel) = amviz_files.into_iter().next() else {
        return Ok(None);
    };
    let shader_path = validate_contained_shader_path(canon_dir, plugin_dir, &first_rel)?;
    let raw = read_bounded_utf8_file(&shader_path, MAX_VIZ_SHADER_BYTES)?;
    let stripped = raw.trim_start_matches('\u{feff}').trim_start();
    let folder_name = plugin_dir
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("");

    if stripped.starts_with('{') {
        let val: Value = serde_json::from_str(stripped)
            .map_err(|e| format!("invalid standalone .amviz JSON: {e}"))?;
        let obj = val
            .as_object()
            .ok_or_else(|| "standalone .amviz JSON must be an object".to_string())?;
        if extract_amviz_hlsl(&val).is_none() {
            return Err("standalone .amviz JSON missing 'hlsl' or 'source' string".to_string());
        }
        let id = validate_viz_plugin_id(str_field(obj, "id").unwrap_or(folder_name))?;
        let entry_point = str_field(obj, "entry_point")
            .unwrap_or(DEFAULT_VIZ_ENTRY_POINT)
            .to_string();
        if !is_valid_hlsl_identifier(&entry_point) {
            return Err(format!("invalid HLSL entry_point '{entry_point}'"));
        }
        Ok(Some(VizPluginDescriptor {
            name: str_field(obj, "name").unwrap_or(&id).to_string(),
            version: str_field(obj, "version").unwrap_or("0.0.0").to_string(),
            author: str_field(obj, "author").unwrap_or("").to_string(),
            description: str_field(obj, "description").unwrap_or("").to_string(),
            dir: plugin_dir.to_path_buf(),
            shader_path,
            entry_point,
            uses_feedback: bool_field(obj, "uses_feedback").unwrap_or(false),
            uses_cover: bool_field(obj, "uses_cover").unwrap_or(false),
            user_params: parse_user_params_value(obj.get("user_params")),
            id,
        }))
    } else {
        let id = validate_viz_plugin_id(folder_name)?;
        let stem = Path::new(&first_rel)
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(&id)
            .to_string();
        Ok(Some(VizPluginDescriptor {
            id,
            name: stem,
            version: "0.0.0".to_string(),
            author: String::new(),
            description: String::new(),
            dir: plugin_dir.to_path_buf(),
            shader_path,
            entry_point: DEFAULT_VIZ_ENTRY_POINT.to_string(),
            uses_feedback: false,
            uses_cover: false,
            user_params: Vec::new(),
        }))
    }
}

/// Inspects `plugin_dir` for a visualizer `plugin.json` or standalone `.amviz` shader.
pub fn parse_viz_plugin_dir(plugin_dir: &Path) -> Result<Option<VizPluginDescriptor>, String> {
    let dir_meta = std::fs::symlink_metadata(plugin_dir)
        .map_err(|e| format!("failed to inspect plugin dir: {e}"))?;
    if is_reparse_point(&dir_meta) {
        return Err("plugin directory cannot be a symlink or junction".to_string());
    }
    let canon_dir = std::fs::canonicalize(plugin_dir)
        .map_err(|e| format!("failed to canonicalize plugin dir: {e}"))?;
    if !canon_dir.is_dir() {
        return Ok(None);
    }

    let manifest_path = plugin_dir.join("plugin.json");
    if let Ok(m_meta) = std::fs::symlink_metadata(&manifest_path) {
        if is_reparse_point(&m_meta) {
            return Err("plugin.json cannot be a symlink or junction".to_string());
        }
        let canon_manifest = std::fs::canonicalize(&manifest_path)
            .map_err(|e| format!("failed to canonicalize plugin.json: {e}"))?;
        if !canon_manifest.starts_with(&canon_dir) {
            return Err("plugin.json resolves outside plugin directory".to_string());
        }
        let json_str = read_bounded_utf8_file(&manifest_path, MAX_VIZ_MANIFEST_BYTES)?;
        parse_viz_manifest_json(plugin_dir, &json_str)
    } else {
        parse_standalone_amviz_in_dir(&canon_dir, plugin_dir)
    }
}

/// Scans immediate subdirectories of `plugins_dir` for valid `.amviz` visualizer plugins.
///
/// Never creates `plugins_dir` and skips symlinks/junctions escaping `plugins_dir`.
pub fn discover_viz_plugins(plugins_dir: &Path) -> Vec<VizPluginDescriptor> {
    let Ok(canon_root) = std::fs::canonicalize(plugins_dir) else {
        return Vec::new();
    };
    if !canon_root.is_dir() {
        return Vec::new();
    }
    let Ok(rd) = std::fs::read_dir(plugins_dir) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for entry in rd.flatten() {
        let path = entry.path();
        let Ok(sym_meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if is_reparse_point(&sym_meta) || !sym_meta.is_dir() {
            continue;
        }
        let Ok(canon_child) = std::fs::canonicalize(&path) else {
            continue;
        };
        if !canon_child.starts_with(&canon_root) || canon_child == canon_root {
            continue;
        }
        match parse_viz_plugin_dir(&path) {
            Ok(Some(desc)) => found.push(desc),
            Ok(None) => {}
            Err(err) => {
                crate::logger::warn(
                    "viz_plugin",
                    &format!("skipping invalid visualizer plugin {}: {err}", path.display()),
                );
            }
        }
    }
    found.sort_by(|a, b| {
        a.name
            .to_ascii_lowercase()
            .cmp(&b.name.to_ascii_lowercase())
            .then_with(|| a.id.cmp(&b.id))
    });
    found
}

// ============================================================================
// Persistent 3-Frame GPU TDR Circuit Breaker (`viz_guard.lock`)
// ============================================================================

/// On-disk JSON payload written to `viz_guard.lock` while a shader revision is proving stability.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VizGuardLockRecord {
    pub plugin_id: String,
    pub source_hash: u64,
    pub timestamp_unix: u64,
}

/// Persisted quarantine record in `viz_quarantine.json` for a shader revision that crashed/TDR'd.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VizQuarantineEntry {
    pub plugin_id: String,
    pub source_hash: u64,
    pub quarantined_at_unix: u64,
    pub reason: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct VizQuarantineFile {
    entries: Vec<VizQuarantineEntry>,
}

/// Persistent 3-frame GPU TDR circuit breaker managing `viz_guard.lock` and `viz_quarantine.json`.
///
/// Intentionally does NOT delete `viz_guard.lock` on [`Drop`] so an unclean crash or simulated
/// abort leaves the lock file intact for [`Self::check_and_quarantine_stale`] on next startup.
#[derive(Clone, Debug)]
pub struct VizGuardLock {
    dir: PathBuf,
    armed: Option<(String, u64)>,
    consecutive_stable: u32,
    verified: HashSet<(String, u64)>,
    quarantined: BTreeMap<(String, u64), VizQuarantineEntry>,
}

impl VizGuardLock {
    /// Opens a guard rooted at `guard_dir` and loads any existing `viz_quarantine.json`.
    pub fn new(guard_dir: impl Into<PathBuf>) -> Self {
        let dir = guard_dir.into();
        let quarantined = Self::load_quarantine_map(&dir.join("viz_quarantine.json"));
        Self {
            dir,
            armed: None,
            consecutive_stable: 0,
            verified: HashSet::new(),
            quarantined,
        }
    }

    /// Opens the default guard under [`crate::paths::plugin_configs_dir`] (sandbox-aware).
    pub fn default_guard() -> Self {
        Self::new(crate::paths::plugin_configs_dir())
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn lock_path(&self) -> PathBuf {
        self.dir.join("viz_guard.lock")
    }

    pub fn quarantine_path(&self) -> PathBuf {
        self.dir.join("viz_quarantine.json")
    }

    fn load_quarantine_map(path: &Path) -> BTreeMap<(String, u64), VizQuarantineEntry> {
        let mut map = BTreeMap::new();
        let Ok(raw) = read_bounded_utf8_file(path, MAX_GUARD_STATE_BYTES) else {
            return map;
        };
        let Ok(parsed) = serde_json::from_str::<VizQuarantineFile>(raw.trim_start_matches('\u{feff}'))
        else {
            return map;
        };
        for entry in parsed.entries {
            map.insert((entry.plugin_id.clone(), entry.source_hash), entry);
        }
        map
    }

    fn save_quarantine_map(&self) -> Result<(), String> {
        let file = VizQuarantineFile {
            entries: self.quarantined.values().cloned().collect(),
        };
        let bytes = serde_json::to_vec_pretty(&file)
            .map_err(|e| format!("failed to serialize viz_quarantine.json: {e}"))?;
        atomic_write_bytes(&self.quarantine_path(), &bytes)
    }

    fn remove_lock_file(&self) {
        let lp = self.lock_path();
        if ensure_not_prod_appdata_in_sandbox(&lp).is_ok() {
            let _ = std::fs::remove_file(&lp);
        }
    }

    /// Inspects `viz_guard.lock` on startup/load. If present (previous run terminated mid-draw),
    /// quarantines `(plugin_id, source_hash)` in `viz_quarantine.json` and removes `viz_guard.lock`.
    pub fn check_and_quarantine_stale(&mut self) -> Option<VizQuarantineEntry> {
        let lp = self.lock_path();
        if !lp.exists() {
            return None;
        }
        let record = read_bounded_utf8_file(&lp, MAX_GUARD_STATE_BYTES)
            .ok()
            .and_then(|s| serde_json::from_str::<VizGuardLockRecord>(s.trim_start_matches('\u{feff}')).ok());
        self.remove_lock_file();
        let rec = record?;
        let entry = VizQuarantineEntry {
            plugin_id: rec.plugin_id.clone(),
            source_hash: rec.source_hash,
            quarantined_at_unix: unix_now_sec(),
            reason: "上次渲染未完成连续 3 帧稳定校验（可能触发 GPU TDR），已自动隔离。修改着色器或点击重置隔离可重新启用。".to_string(),
        };
        self.quarantined
            .insert((rec.plugin_id, rec.source_hash), entry.clone());
        let _ = self.save_quarantine_map();
        crate::logger::warn(
            "viz_plugin",
            &format!(
                "quarantined stale shader '{}' (hash={:016x}) from viz_guard.lock",
                entry.plugin_id, entry.source_hash
            ),
        );
        Some(entry)
    }

    /// Returns `true` when `(plugin_id, source_hash)` is currently quarantined.
    pub fn is_quarantined(&self, plugin_id: &str, source_hash: u64) -> bool {
        self.quarantined
            .contains_key(&(plugin_id.to_string(), source_hash))
    }

    /// Returns the persisted quarantine reason for `(plugin_id, source_hash)`, if any.
    pub fn quarantine_reason(&self, plugin_id: &str, source_hash: u64) -> Option<&str> {
        self.quarantined
            .get(&(plugin_id.to_string(), source_hash))
            .map(|e| e.reason.as_str())
    }

    /// Immediately adds `(plugin_id, source_hash)` to the persisted quarantine and clears the lock.
    pub fn quarantine_now(
        &mut self,
        plugin_id: &str,
        source_hash: u64,
        reason: impl Into<String>,
    ) -> Result<(), String> {
        let entry = VizQuarantineEntry {
            plugin_id: plugin_id.to_string(),
            source_hash,
            quarantined_at_unix: unix_now_sec(),
            reason: reason.into(),
        };
        self.quarantined
            .insert((plugin_id.to_string(), source_hash), entry);
        self.verified.remove(&(plugin_id.to_string(), source_hash));
        self.armed = None;
        self.consecutive_stable = 0;
        self.remove_lock_file();
        self.save_quarantine_map()
    }

    /// Removes all quarantined hashes for `plugin_id` (e.g. when the user clicks Reset).
    pub fn clear_quarantine_for(&mut self, plugin_id: &str) -> Result<bool, String> {
        let before = self.quarantined.len();
        self.quarantined.retain(|(id, _), _| id != plugin_id);
        let removed = self.quarantined.len() != before;
        if removed {
            self.save_quarantine_map()?;
        }
        Ok(removed)
    }

    /// Arms `viz_guard.lock` before drawing a newly loaded/reloaded `(plugin_id, source_hash)`.
    ///
    /// Returns `Ok(false)` if this revision is quarantined (caller must skip drawing),
    /// or `Ok(true)` when safe to proceed. Once a revision passes [`TDR_STABLE_FRAMES_REQUIRED`]
    /// frames, subsequent calls are zero-I/O cache hits for the session.
    pub fn arm_before_draw(&mut self, plugin_id: &str, source_hash: u64) -> Result<bool, String> {
        let key = (plugin_id.to_string(), source_hash);
        if self.quarantined.contains_key(&key) {
            return Ok(false);
        }
        if self.verified.contains(&key) {
            return Ok(true);
        }
        if self.armed.as_ref() == Some(&key) && self.lock_path().exists() {
            return Ok(true);
        }
        let rec = VizGuardLockRecord {
            plugin_id: plugin_id.to_string(),
            source_hash,
            timestamp_unix: unix_now_sec(),
        };
        let bytes = serde_json::to_vec(&rec)
            .map_err(|e| format!("failed to serialize viz_guard.lock: {e}"))?;
        atomic_write_bytes(&self.lock_path(), &bytes)?;
        self.armed = Some(key);
        self.consecutive_stable = 0;
        Ok(true)
    }

    /// Records a completed `Draw` with no `DXGI_ERROR_DEVICE_REMOVED`.
    /// Removes `viz_guard.lock` once `consecutive_stable >= TDR_STABLE_FRAMES_REQUIRED` (3).
    pub fn record_stable_frame(&mut self, plugin_id: &str, source_hash: u64) -> u32 {
        let key = (plugin_id.to_string(), source_hash);
        if self.verified.contains(&key) {
            return TDR_STABLE_FRAMES_REQUIRED;
        }
        if self.armed.as_ref() != Some(&key) {
            return 0;
        }
        self.consecutive_stable = self.consecutive_stable.saturating_add(1);
        if self.consecutive_stable >= TDR_STABLE_FRAMES_REQUIRED {
            self.remove_lock_file();
            self.armed = None;
            self.verified.insert(key);
            return TDR_STABLE_FRAMES_REQUIRED;
        }
        self.consecutive_stable
    }

    /// Returns `true` if `viz_guard.lock` is currently armed (awaiting remaining stable frames).
    #[inline]
    pub fn is_armed(&self) -> bool {
        self.armed.is_some()
    }
}

// ============================================================================
// Live Hot-Reload Watcher (Overlapped `ReadDirectoryChangesW`)
// ============================================================================

#[derive(Default)]
struct WatcherShared {
    revision: AtomicU64,
    stop_flag: AtomicBool,
    dirty: Mutex<BTreeMap<String, Instant>>,
}

#[cfg(target_os = "windows")]
#[derive(Clone, Copy)]
struct SendHandle(isize);

#[cfg(target_os = "windows")]
impl SendHandle {
    #[inline]
    fn from_handle(h: windows::Win32::Foundation::HANDLE) -> Self {
        Self(h.0 as isize)
    }

    #[inline]
    fn to_handle(self) -> windows::Win32::Foundation::HANDLE {
        windows::Win32::Foundation::HANDLE(self.0 as *mut std::ffi::c_void)
    }
}

/// Lazy recursive directory watcher for `.hlsl`, `.amviz`, and `plugin.json` edits.
///
/// Spawned only while a `.amviz` shader is actively displayed; dropping signals the stop event
/// and calls `CancelIoEx` so shutdown finishes almost instantaneously without blocking.
pub struct VizHotReloadWatcher {
    dir: PathBuf,
    debounce: Duration,
    shared: Arc<WatcherShared>,
    #[cfg(target_os = "windows")]
    dir_handle: SendHandle,
    #[cfg(target_os = "windows")]
    io_event: SendHandle,
    #[cfg(target_os = "windows")]
    stop_event: SendHandle,
    thread: Option<std::thread::JoinHandle<()>>,
}

#[cfg(target_os = "windows")]
fn is_watched_viz_rel_path(rel: &str) -> bool {
    let lower = rel.replace('\\', "/").to_ascii_lowercase();
    let file_name = lower.rsplit('/').next().unwrap_or(&lower);
    file_name == "plugin.json" || file_name.ends_with(".hlsl") || file_name.ends_with(".amviz")
}

#[cfg(target_os = "windows")]
fn extract_plugin_id_from_rel_path(rel: &str) -> String {
    rel.replace('\\', "/")
        .split('/')
        .find(|seg| !seg.is_empty() && *seg != ".")
        .unwrap_or("")
        .to_string()
}

impl VizHotReloadWatcher {
    /// Starts watching `plugins_dir` recursively using overlapped `ReadDirectoryChangesW`.
    pub fn watch(plugins_dir: &Path) -> Result<Self, String> {
        Self::watch_with_debounce(plugins_dir, DEFAULT_HOT_RELOAD_DEBOUNCE)
    }

    /// Starts watching `plugins_dir` recursively with an explicit debounce window.
    #[cfg(target_os = "windows")]
    pub fn watch_with_debounce(plugins_dir: &Path, debounce: Duration) -> Result<Self, String> {
        use std::ffi::c_void;
        use std::os::windows::ffi::OsStrExt;
        use windows::core::PCWSTR;
        use windows::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
        use windows::Win32::Storage::FileSystem::{
            CreateFileW, ReadDirectoryChangesW, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OVERLAPPED,
            FILE_LIST_DIRECTORY, FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE,
            FILE_NOTIFY_CHANGE_SIZE, FILE_NOTIFY_INFORMATION, FILE_SHARE_DELETE, FILE_SHARE_READ,
            FILE_SHARE_WRITE, OPEN_EXISTING,
        };
        use windows::Win32::System::Threading::{
            CreateEventW, ResetEvent, WaitForMultipleObjects, INFINITE,
        };
        use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};

        if !plugins_dir.is_dir() {
            return Err(format!(
                "hot-reload watch target is not a directory: {}",
                plugins_dir.display()
            ));
        }

        let wide: Vec<u16> = plugins_dir
            .as_os_str()
            .encode_wide()
            .chain(Some(0))
            .collect();
        // SAFETY: `wide` is a valid NUL-terminated UTF-16 path.
        let dir_raw = unsafe {
            CreateFileW(
                PCWSTR(wide.as_ptr()),
                FILE_LIST_DIRECTORY.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                None,
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OVERLAPPED,
                None,
            )
        }
        .map_err(|e| format!("CreateFileW({}) failed: {e}", plugins_dir.display()))?;

        // SAFETY: Standard manual-reset unnamed Win32 events.
        let io_raw = match unsafe { CreateEventW(None, true, false, None) } {
            Ok(h) => h,
            Err(e) => {
                unsafe { let _ = CloseHandle(dir_raw); }
                return Err(format!("CreateEventW(io) failed: {e}"));
            }
        };
        let stop_raw = match unsafe { CreateEventW(None, true, false, None) } {
            Ok(h) => h,
            Err(e) => {
                unsafe {
                    let _ = CloseHandle(io_raw);
                    let _ = CloseHandle(dir_raw);
                }
                return Err(format!("CreateEventW(stop) failed: {e}"));
            }
        };

        let dir_handle = SendHandle::from_handle(dir_raw);
        let io_event = SendHandle::from_handle(io_raw);
        let stop_event = SendHandle::from_handle(stop_raw);
        let shared = Arc::new(WatcherShared::default());
        let shared_bg = Arc::clone(&shared);

        let notify_filter =
            FILE_NOTIFY_CHANGE_LAST_WRITE | FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_SIZE;

        let thread_res = std::thread::Builder::new()
            .name("viz-hot-reload".to_string())
            .stack_size(512 * 1024)
            .spawn(move || {
                // 4-byte aligned 64 KiB buffer as required by `FILE_NOTIFY_INFORMATION`.
                let mut buf = vec![0u32; 16 * 1024];
                let buf_bytes = (buf.len() * std::mem::size_of::<u32>()) as u32;
                let dir_h = dir_handle.to_handle();
                let io_h = io_event.to_handle();
                let stop_h = stop_event.to_handle();
                let wait_handles = [stop_h, io_h];
                let mut overlapped = Box::new(OVERLAPPED::default());

                loop {
                    if shared_bg.stop_flag.load(Ordering::Acquire) {
                        break;
                    }
                    unsafe {
                        let _ = ResetEvent(io_h);
                        *overlapped = OVERLAPPED::default();
                        overlapped.hEvent = io_h;
                        let issue = ReadDirectoryChangesW(
                            dir_h,
                            buf.as_mut_ptr() as *mut c_void,
                            buf_bytes,
                            true,
                            notify_filter,
                            None,
                            Some(&mut *overlapped),
                            None,
                        );
                        if let Err(err) = issue {
                            if !shared_bg.stop_flag.load(Ordering::Acquire) {
                                crate::logger::warn(
                                    "viz_plugin",
                                    &format!("ReadDirectoryChangesW stopped: {err}"),
                                );
                            }
                            break;
                        }

                        let wait = WaitForMultipleObjects(&wait_handles, false, INFINITE);
                        if wait == WAIT_OBJECT_0 || shared_bg.stop_flag.load(Ordering::Acquire) {
                            let _ = CancelIoEx(dir_h, Some(&*overlapped));
                            let mut cancelled_bytes = 0u32;
                            // Wait for cancelled I/O to complete before freeing `buf`/`overlapped`.
                            let _ = GetOverlappedResult(
                                dir_h,
                                &*overlapped,
                                &mut cancelled_bytes,
                                true,
                            );
                            break;
                        }
                        if wait.0 == WAIT_OBJECT_0.0 + 1 {
                            let mut returned = 0u32;
                            if GetOverlappedResult(dir_h, &*overlapped, &mut returned, false)
                                .is_err()
                            {
                                if shared_bg.stop_flag.load(Ordering::Acquire) {
                                    break;
                                }
                                continue;
                            }
                            let returned = (returned as usize).min(buf_bytes as usize);
                            let base = buf.as_ptr() as *const u8;
                            let mut offset = 0usize;
                            let mut touched: BTreeSet<String> = BTreeSet::new();
                            let header_len = std::mem::size_of::<FILE_NOTIFY_INFORMATION>();
                            while offset + header_len <= returned {
                                let info = &*(base.add(offset) as *const FILE_NOTIFY_INFORMATION);
                                let name_bytes = info.FileNameLength as usize;
                                let name_u16_len = name_bytes / 2;
                                let name_ptr = info.FileName.as_ptr();
                                let name_start_off = (name_ptr as usize).saturating_sub(base as usize);
                                if name_u16_len > 0
                                    && name_start_off + name_u16_len * 2 <= returned
                                {
                                    let slice = std::slice::from_raw_parts(name_ptr, name_u16_len);
                                    let rel = String::from_utf16_lossy(slice);
                                    if is_watched_viz_rel_path(&rel) {
                                        let pid = extract_plugin_id_from_rel_path(&rel);
                                        if !pid.is_empty() {
                                            touched.insert(pid);
                                        }
                                    }
                                }
                                if info.NextEntryOffset == 0 {
                                    break;
                                }
                                let next = offset.saturating_add(info.NextEntryOffset as usize);
                                if next <= offset || next % 4 != 0 {
                                    break;
                                }
                                offset = next;
                            }
                            if !touched.is_empty() {
                                let now = Instant::now();
                                if let Ok(mut dirty) = shared_bg.dirty.lock() {
                                    for pid in touched {
                                        dirty.insert(pid, now);
                                    }
                                }
                                shared_bg.revision.fetch_add(1, Ordering::AcqRel);
                                crate::audio_viz::wake_registered_ui_window();
                            }
                        } else {
                            let _ = CancelIoEx(dir_h, Some(&*overlapped));
                            let mut cancelled_bytes = 0u32;
                            let _ = GetOverlappedResult(
                                dir_h,
                                &*overlapped,
                                &mut cancelled_bytes,
                                true,
                            );
                            break;
                        }
                    }
                }
            });

        match thread_res {
            Ok(thread) => Ok(Self {
                dir: plugins_dir.to_path_buf(),
                debounce,
                shared,
                dir_handle,
                io_event,
                stop_event,
                thread: Some(thread),
            }),
            Err(e) => {
                unsafe {
                    let _ = CloseHandle(stop_raw);
                    let _ = CloseHandle(io_raw);
                    let _ = CloseHandle(dir_raw);
                }
                Err(format!("failed to spawn viz-hot-reload thread: {e}"))
            }
        }
    }

    #[cfg(not(target_os = "windows"))]
    pub fn watch_with_debounce(plugins_dir: &Path, debounce: Duration) -> Result<Self, String> {
        Ok(Self {
            dir: plugins_dir.to_path_buf(),
            debounce,
            shared: Arc::new(WatcherShared::default()),
            thread: None,
        })
    }

    #[inline]
    pub fn watched_dir(&self) -> &Path {
        &self.dir
    }

    #[inline]
    pub fn revision(&self) -> u64 {
        self.shared.revision.load(Ordering::Acquire)
    }

    /// Returns `true` when at least one dirty plugin change is queued (including debouncing).
    pub fn has_pending_dirty(&self) -> bool {
        self.shared
            .dirty
            .lock()
            .map(|d| !d.is_empty())
            .unwrap_or(false)
    }

    /// Drains plugin IDs whose latest file change has aged past the debounce window.
    pub fn take_ready_dirty_plugins(&self) -> Vec<String> {
        let now = Instant::now();
        let Ok(mut dirty) = self.shared.dirty.lock() else {
            return Vec::new();
        };
        if dirty.is_empty() {
            return Vec::new();
        }
        let mut ready = Vec::new();
        dirty.retain(|pid, ts| {
            if now.saturating_duration_since(*ts) >= self.debounce {
                ready.push(pid.clone());
                false
            } else {
                true
            }
        });
        ready
    }
}

impl Drop for VizHotReloadWatcher {
    fn drop(&mut self) {
        self.shared.stop_flag.store(true, Ordering::Release);
        #[cfg(target_os = "windows")]
        unsafe {
            use windows::Win32::Foundation::CloseHandle;
            use windows::Win32::System::Threading::SetEvent;
            use windows::Win32::System::IO::CancelIoEx;
            let _ = SetEvent(self.stop_event.to_handle());
            let _ = CancelIoEx(self.dir_handle.to_handle(), None);
            if let Some(jh) = self.thread.take() {
                let _ = jh.join();
            }
            let _ = CloseHandle(self.stop_event.to_handle());
            let _ = CloseHandle(self.io_event.to_handle());
            let _ = CloseHandle(self.dir_handle.to_handle());
        }
        #[cfg(not(target_os = "windows"))]
        if let Some(jh) = self.thread.take() {
            let _ = jh.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::ScopedTestDataDir;

    #[test]
    fn manifest_caps_20_params_to_16_and_rejects_escaping_shader_path() {
        let guard = ScopedTestDataDir::temp_unique("viz_manifest");
        let plugin_dir = guard.root().join("plugins").join("com.example.rings");
        std::fs::create_dir_all(&plugin_dir).unwrap();
        std::fs::write(plugin_dir.join("shader.hlsl"), "float4 PSMain() : SV_Target { return 1; }")
            .unwrap();
        std::fs::write(guard.root().join("evil.hlsl"), "float4 PSMain() : SV_Target { return 0; }")
            .unwrap();

        let params: Vec<Value> = (0..20)
            .map(|i| {
                serde_json::json!({
                    "id": format!("p{i}"),
                    "label": format!("Param {i}"),
                    "min": if i == 1 { 5.0 } else { 0.0 },
                    "max": if i == 1 { 5.0 } else { 1.0 },
                    "default": if i == 2 { 99.0 } else { 0.5 },
                    "step": 0.1
                })
            })
            .collect();

        let manifest = serde_json::json!({
            "id": "com.example.rings",
            "name": "Neon Rings",
            "version": "1.2.0",
            "author": "AM-Light",
            "kind": "visualizer",
            "capabilities": ["visualizer"],
            "entry": "shader.hlsl",
            "visualizer": {
                "entry_point": "PSMain",
                "uses_feedback": true,
                "uses_cover": false,
                "user_params": params
            }
        });
        std::fs::write(plugin_dir.join("plugin.json"), manifest.to_string()).unwrap();

        let desc = parse_viz_plugin_dir(&plugin_dir)
            .expect("valid manifest")
            .expect("is visualizer");
        assert_eq!(desc.id, "com.example.rings");
        assert_eq!(desc.name, "Neon Rings");
        assert_eq!(desc.entry_point, "PSMain");
        assert!(desc.uses_feedback);
        assert!(!desc.uses_cover);
        assert_eq!(desc.user_params.len(), MAX_VIZ_USER_PARAMS);
        assert!(desc.user_params[1].max > desc.user_params[1].min);
        assert_eq!(desc.user_params[2].default, 1.0);

        // NaN bounds sanitize cleanly.
        let nan_param = VizUserParamSpec::sanitized(
            0,
            String::new(),
            String::new(),
            f32::NAN,
            f32::INFINITY,
            f32::NAN,
            -1.0,
        );
        assert!(nan_param.min.is_finite() && nan_param.max > nan_param.min);
        assert_eq!(nan_param.id, "param_0");
        assert_eq!(nan_param.step, 0.0);

        // Escaping shader_path must be rejected.
        let evil_manifest = serde_json::json!({
            "id": "com.example.evil",
            "name": "Evil",
            "kind": "visualizer",
            "entry": "../../evil.hlsl"
        });
        let err = parse_viz_manifest_json(&plugin_dir, &evil_manifest.to_string())
            .expect_err("must reject escaping shader_path");
        assert!(
            err.contains("escapes"),
            "expected escape error message, got: {err}"
        );

        // Non-visualizer plugin returns Ok(None).
        let other = serde_json::json!({
            "id": "com.example.script",
            "name": "Music",
            "kind": "script_js",
            "capabilities": ["music_source"]
        });
        assert!(parse_viz_manifest_json(&plugin_dir, &other.to_string())
            .unwrap()
            .is_none());
    }

    #[test]
    fn guard_lock_quarantines_stale_crash_and_clears_after_three_stable_frames() {
        let dir = ScopedTestDataDir::temp_unique("viz_guard");
        let guard_root = dir.root().join("guard");
        let id = "com.example.tdr";
        let hash_v1 = compute_viz_source_hash("float4 PSMain() : SV_Target { return 1; }", "PSMain");
        let hash_v2 = compute_viz_source_hash("float4 PSMain() : SV_Target { return 2; }", "PSMain");

        // 1. Arm and simulate abrupt crash without recording 3 stable frames.
        {
            let mut g = VizGuardLock::new(&guard_root);
            assert!(g.arm_before_draw(id, hash_v1).unwrap());
            assert!(g.lock_path().is_file());
            assert_eq!(g.record_stable_frame(id, hash_v1), 1);
            assert!(g.lock_path().is_file(), "lock must remain after 1 stable frame");
            assert_eq!(g.record_stable_frame(id, hash_v1), 2);
            assert!(g.lock_path().is_file(), "lock must remain after 2 stable frames");
        }

        // 2. Reopen -> stale lock must quarantine (id, hash_v1) and remove lock file.
        let mut g2 = VizGuardLock::new(&guard_root);
        let q = g2
            .check_and_quarantine_stale()
            .expect("stale viz_guard.lock must trigger quarantine");
        assert_eq!(q.plugin_id, id);
        assert_eq!(q.source_hash, hash_v1);
        assert!(!g2.lock_path().exists(), "stale lock file must be removed");
        assert!(g2.is_quarantined(id, hash_v1));
        assert!(
            !g2.arm_before_draw(id, hash_v1).unwrap(),
            "quarantined revision must refuse to arm"
        );

        // 3. Editing shader (new source_hash) immediately unquarantines and passes after 3 frames.
        assert!(!g2.is_quarantined(id, hash_v2));
        assert!(g2.arm_before_draw(id, hash_v2).unwrap());
        assert!(g2.lock_path().is_file());
        assert_eq!(g2.record_stable_frame(id, hash_v2), 1);
        assert!(g2.lock_path().is_file());
        assert_eq!(g2.record_stable_frame(id, hash_v2), 2);
        assert!(g2.lock_path().is_file());
        assert_eq!(g2.record_stable_frame(id, hash_v2), 3);
        assert!(!g2.lock_path().exists(), "lock must be removed on 3rd stable frame");
        assert!(!g2.is_armed());

        // 4. Subsequent frame stays zero-I/O verified without recreating lock.
        assert!(g2.arm_before_draw(id, hash_v2).unwrap());
        assert!(!g2.lock_path().exists());

        // 5. Quarantine persists across reopen and clears via clear_quarantine_for.
        let mut g3 = VizGuardLock::new(&guard_root);
        assert!(g3.is_quarantined(id, hash_v1));
        assert!(g3.clear_quarantine_for(id).unwrap());
        assert!(!g3.is_quarantined(id, hash_v1));
    }

    #[test]
    fn hot_reload_watcher_detects_edit_and_drops_fast() {
        let dir = ScopedTestDataDir::temp_unique("viz_watch");
        let plugins_root = dir.root().join("plugins");
        let plugin_dir = plugins_root.join("com.example.live");
        std::fs::create_dir_all(&plugin_dir).unwrap();
        let shader = plugin_dir.join("main.hlsl");
        std::fs::write(&shader, "float4 PSMain() : SV_Target { return 0; }").unwrap();

        let watcher = VizHotReloadWatcher::watch_with_debounce(
            &plugins_root,
            Duration::from_millis(25),
        )
        .expect("watcher must start");
        let initial_rev = watcher.revision();

        // Write updated shader and wait up to 1.5s for debounced dirty plugin notification.
        std::thread::sleep(Duration::from_millis(30));
        std::fs::write(&shader, "float4 PSMain() : SV_Target { return 1; }").unwrap();

        let deadline = Instant::now() + Duration::from_millis(1500);
        let mut detected = false;
        while Instant::now() < deadline {
            if watcher.revision() > initial_rev {
                let dirty = watcher.take_ready_dirty_plugins();
                if dirty.iter().any(|id| id == "com.example.live") {
                    detected = true;
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        assert!(detected, "watcher must detect edited .hlsl within 1.5s");

        let drop_start = Instant::now();
        drop(watcher);
        let drop_ms = drop_start.elapsed().as_millis();
        assert!(
            drop_ms < 200,
            "watcher Drop must finish in < 200ms (took {drop_ms}ms)"
        );
    }

    #[test]
    fn standalone_amviz_json_wrapper_and_discover_work() {
        let dir = ScopedTestDataDir::temp_unique("viz_standalone");
        let plugins_root = dir.root().join("plugins");
        let pdir = plugins_root.join("com.example.wrap");
        std::fs::create_dir_all(&pdir).unwrap();
        std::fs::write(
            pdir.join("aurora.amviz"),
            serde_json::json!({
                "id": "com.example.wrap",
                "name": "Wrapped Aurora",
                "entry_point": "PSCustom",
                "uses_cover": true,
                "hlsl": "float4 PSCustom() : SV_Target { return float4(1,0,1,1); }",
                "user_params": [
                    { "id": "gain", "label": "Gain", "min": 0.0, "max": 2.0, "default": 1.0, "step": 0.25 }
                ]
            })
            .to_string(),
        )
        .unwrap();

        let list = discover_viz_plugins(&plugins_root);
        assert_eq!(list.len(), 1);
        let d = &list[0];
        assert_eq!(d.id, "com.example.wrap");
        assert_eq!(d.name, "Wrapped Aurora");
        assert_eq!(d.entry_point, "PSCustom");
        assert!(d.uses_cover);
        let (src, hash) = d.read_shader_source().unwrap();
        assert!(src.contains("PSCustom"));
        assert_eq!(hash, compute_viz_source_hash(&src, "PSCustom"));
    }
}
