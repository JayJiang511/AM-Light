//! Single-binary layered third-party plugin core foundation for AM-Light (Phase 1a).
//!
//! Provides strict `PluginId` validation, `plugin.json` manifest & settings schema types,
//! non-destructive Safe Mode / boot crash-loop protection, Windows DPAPI secret storage,
//! directory scanning with symlink/junction containment, and the `PluginRegistry`.

pub mod viz_plugin;

#[cfg(feature = "full-app")]
pub mod audio_dsp;
#[cfg(feature = "full-app")]
pub mod bridge;
#[cfg(feature = "full-app")]
pub mod clock_shm;
#[cfg(feature = "full-app")]
pub mod companion_gateway;
#[cfg(feature = "full-app")]
pub mod crash_guard;
#[cfg(feature = "full-app")]
pub mod discovery;
#[cfg(feature = "full-app")]
pub mod js_host;
#[cfg(feature = "full-app")]
pub mod lyrics_canvas;
#[cfg(feature = "full-app")]
pub mod lyrics_webview;
#[cfg(feature = "full-app")]
pub mod rpc_adapter;
#[cfg(feature = "full-app")]
pub mod secret_store;
#[cfg(feature = "full-app")]
pub mod theme_and_presets;
#[cfg(feature = "full-app")]
pub mod ui_layout;

#[cfg(feature = "full-app")]
pub(crate) use full_app_impl::is_windows_reserved_stem;
#[cfg(feature = "full-app")]
pub use full_app_impl::*;

#[cfg(feature = "full-app")]
mod full_app_impl {
pub use super::crash_guard::{
    BootCrashGuard, SafeModePolicy, SafeModeReason, BOOT_CRASH_THRESHOLD, BOOT_CRASH_WINDOW_SEC,
};
pub use super::discovery::{
    import_local_path_into, import_url_into, import_url_into_blocking, scan_plugins_dir,
    DiscoveredPlugin, MAX_IMPORT_URL_BYTES, MAX_MANIFEST_BYTES,
};
pub use super::secret_store::{
    protect_secret_for_plugin, unprotect_secret_for_plugin, PluginConfigStore, SecretStore,
};

use crate::plugins::discovery::is_reparse_point;
use crate::plugins::secret_store::{
    atomic_write_bytes, ensure_not_prod_appdata_in_sandbox, read_bounded_utf8_file,
};
use crate::sync_guard::TrackedMutex;
use once_cell::sync::Lazy;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Consecutive failure count at which a plugin's circuit breaker trips.
pub const CIRCUIT_BREAKER_THRESHOLD: u32 = 3;

const STATE_SCHEMA_VERSION: u32 = 1;
const MAX_STATE_BYTES: usize = 2 * 1024 * 1024;
const REGISTRY_LOCK_TIMEOUT: Duration = Duration::from_secs(3);

pub(crate) fn is_windows_reserved_stem(stem: &str) -> bool {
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

/// Validated canonical third-party plugin identifier.
///
/// Rules: lowercase ASCII `[a-z0-9._-]`, length `2..=64`, no leading/trailing `.` or `-`,
/// no `..`, no `/` or `\`, no `builtin.` prefix (case-insensitive), and no Windows reserved
/// device name (including the stem before the first `.`).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct PluginId(String);

impl PluginId {
    pub fn parse(raw: &str) -> Result<Self, String> {
        if raw.contains('/') || raw.contains('\\') || raw.contains('\0') {
            return Err(format!("plugin id '{raw}' cannot contain path separators or NUL"));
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
        if raw.starts_with('.') || raw.ends_with('.') || raw.starts_with('-') || raw.ends_with('-')
        {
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
        Ok(Self(raw.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for PluginId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl AsRef<str> for PluginId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl From<PluginId> for String {
    fn from(id: PluginId) -> Self {
        id.0
    }
}

impl TryFrom<String> for PluginId {
    type Error = String;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(&value)
    }
}

/// Convenience validator checking whether `raw` is a valid [`PluginId`].
pub fn validate_plugin_id(raw: &str) -> Result<(), String> {
    PluginId::parse(raw).map(|_| ())
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginKind {
    ScriptJs,
    Subprocess,
    Theme,
    LyricsPreset,
    Visualizer,
    LyricsCanvas,
    #[serde(alias = "lyrics_webview")]
    LyricsWebView,
    AudioDsp,
    #[default]
    Bundle,
}

impl PluginKind {
    /// Returns `true` for native/out-of-process plugin kinds requiring explicit user trust.
    pub fn requires_trust(self) -> bool {
        matches!(self, Self::Subprocess | Self::AudioDsp)
    }

    /// Returns `true` for plugin kinds whose `manifest.entry` file must exist on disk.
    pub fn requires_existing_entry(self) -> bool {
        matches!(
            self,
            Self::ScriptJs
                | Self::Theme
                | Self::LyricsPreset
                | Self::Visualizer
                | Self::LyricsCanvas
                | Self::LyricsWebView
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginCapability {
    MusicSource,
    LyricsSource,
    LyricsTransform,
    CommentSource,
    ExtensionHooks,
    Theme,
    LyricsPreset,
    Visualizer,
    LyricsCanvas,
    #[serde(alias = "lyrics_webview")]
    LyricsWebView,
    AudioDsp,
}

fn default_schema_version() -> u32 {
    1
}

fn default_step() -> f64 {
    1.0
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SettingsSchema {
    pub title: Option<String>,
    pub sections: Vec<SettingsGroup>,
    pub fields: Vec<SettingField>,
}

impl SettingsSchema {
    pub fn all_fields(&self) -> Vec<&SettingField> {
        let mut out: Vec<&SettingField> = self.fields.iter().collect();
        for section in &self.sections {
            out.extend(section.fields.iter());
        }
        out
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SettingsGroup {
    pub id: String,
    pub title: String,
    pub description: Option<String>,
    pub fields: Vec<SettingField>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SettingField {
    pub key: String,
    pub label: String,
    #[serde(default)]
    pub description: Option<String>,
    pub control: SettingControl,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SettingOption {
    pub value: String,
    pub label: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SettingControl {
    Toggle {
        #[serde(default)]
        default: bool,
    },
    Slider {
        min: f64,
        max: f64,
        #[serde(default = "default_step")]
        step: f64,
        #[serde(default)]
        default: f64,
        #[serde(default)]
        unit: Option<String>,
    },
    Segmented {
        options: Vec<SettingOption>,
        #[serde(default)]
        default: String,
    },
    Text {
        #[serde(default)]
        default: String,
        #[serde(default)]
        placeholder: Option<String>,
        #[serde(default)]
        multiline: bool,
    },
    Secret {
        #[serde(default)]
        placeholder: Option<String>,
    },
    Folder {
        #[serde(default)]
        default: Option<String>,
        #[serde(default)]
        placeholder: Option<String>,
    },
    Action {
        button_label: String,
        #[serde(default)]
        destructive: bool,
    },
}

/// On-disk `plugin.json` manifest. Unknown fields are preserved in `extra` across round-trips.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PluginManifest {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    pub id: String,
    pub name: String,
    pub version: String,
    pub author: String,
    pub description: String,
    pub homepage: Option<String>,
    pub min_app_version: Option<String>,
    pub kind: PluginKind,
    pub capabilities: Vec<PluginCapability>,
    pub entry: Option<String>,
    pub command: Option<String>,
    pub args: Vec<String>,
    pub allow_hosts: Vec<String>,
    pub settings_schema: SettingsSchema,
    #[serde(flatten, default)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

impl Default for PluginManifest {
    fn default() -> Self {
        Self {
            schema_version: default_schema_version(),
            id: String::new(),
            name: String::new(),
            version: String::new(),
            author: String::new(),
            description: String::new(),
            homepage: None,
            min_app_version: None,
            kind: PluginKind::default(),
            capabilities: Vec::new(),
            entry: None,
            command: None,
            args: Vec::new(),
            allow_hosts: Vec::new(),
            settings_schema: SettingsSchema::default(),
            extra: serde_json::Map::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum PluginRuntimeStatus {
    Disabled,
    Ready,
    Active,
    BypassedSafeMode,
    AwaitingTrust,
    Tripped {
        consecutive_failures: u32,
        last_error: String,
    },
    InvalidManifest {
        error: String,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PluginSummary {
    pub id: String,
    pub name: String,
    pub version: String,
    pub author: String,
    pub description: String,
    pub kind: PluginKind,
    pub capabilities: Vec<PluginCapability>,
    pub dir: PathBuf,
    pub manifest: Option<PluginManifest>,
    pub enabled: bool,
    pub trusted: bool,
    pub status: PluginRuntimeStatus,
    pub requires_trust: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
struct PersistedPluginState {
    #[serde(default = "default_schema_version")]
    schema_version: u32,
    enabled_ids: BTreeSet<String>,
    trusted_ids: BTreeMap<String, String>,
}

impl Default for PersistedPluginState {
    fn default() -> Self {
        Self {
            schema_version: STATE_SCHEMA_VERSION,
            enabled_ids: BTreeSet::new(),
            trusted_ids: BTreeMap::new(),
        }
    }
}

#[derive(Clone, Debug, Default)]
struct BreakerEntry {
    consecutive_failures: u32,
    last_error: String,
}

struct PluginRegistryInner {
    discovered: BTreeMap<String, DiscoveredPlugin>,
    state: PersistedPluginState,
    secrets: SecretStore,
    breakers: BTreeMap<String, BreakerEntry>,
    active_ids: BTreeSet<String>,
    safe_mode_override: Option<SafeModePolicy>,
}

impl PluginRegistryInner {
    fn is_trusted(&self, id: &str) -> bool {
        self.state
            .trusted_ids
            .get(id)
            .is_some_and(|fp| !fp.trim().is_empty())
    }

    fn build_summary(&self, item: &DiscoveredPlugin, safe_mode: &SafeModePolicy) -> PluginSummary {
        let enabled = self.state.enabled_ids.contains(&item.id);
        let trusted = self.is_trusted(&item.id);
        match (&item.manifest, &item.error) {
            (Some(manifest), None) => {
                let requires_trust = manifest.kind.requires_trust();
                let status = if !enabled {
                    PluginRuntimeStatus::Disabled
                } else if safe_mode.bypass_third_party_plugins {
                    PluginRuntimeStatus::BypassedSafeMode
                } else if requires_trust && !trusted {
                    PluginRuntimeStatus::AwaitingTrust
                } else if let Some(br) = self.breakers.get(&item.id) {
                    if br.consecutive_failures >= CIRCUIT_BREAKER_THRESHOLD {
                        PluginRuntimeStatus::Tripped {
                            consecutive_failures: br.consecutive_failures,
                            last_error: br.last_error.clone(),
                        }
                    } else if self.active_ids.contains(&item.id) {
                        PluginRuntimeStatus::Active
                    } else {
                        PluginRuntimeStatus::Ready
                    }
                } else if self.active_ids.contains(&item.id) {
                    PluginRuntimeStatus::Active
                } else {
                    PluginRuntimeStatus::Ready
                };
                PluginSummary {
                    id: manifest.id.clone(),
                    name: if manifest.name.trim().is_empty() {
                        manifest.id.clone()
                    } else {
                        manifest.name.clone()
                    },
                    version: manifest.version.clone(),
                    author: manifest.author.clone(),
                    description: manifest.description.clone(),
                    kind: manifest.kind,
                    capabilities: manifest.capabilities.clone(),
                    dir: item.dir.clone(),
                    manifest: Some(manifest.clone()),
                    enabled,
                    trusted,
                    status,
                    requires_trust,
                }
            }
            (_, err) => PluginSummary {
                id: item.id.clone(),
                name: item.id.clone(),
                version: String::new(),
                author: String::new(),
                description: String::new(),
                kind: PluginKind::Bundle,
                capabilities: Vec::new(),
                dir: item.dir.clone(),
                manifest: None,
                enabled,
                trusted,
                status: PluginRuntimeStatus::InvalidManifest {
                    error: err
                        .clone()
                        .unwrap_or_else(|| "invalid plugin manifest".to_string()),
                },
                requires_trust: false,
            },
        }
    }

    fn is_effectively_enabled(&self, id: &str, safe_mode: &SafeModePolicy) -> bool {
        let Some(item) = self.discovered.get(id) else {
            return false;
        };
        let Some(manifest) = item.manifest.as_ref() else {
            return false;
        };
        if item.error.is_some() || !self.state.enabled_ids.contains(id) {
            return false;
        }
        if safe_mode.bypass_third_party_plugins {
            return false;
        }
        if manifest.kind.requires_trust() && !self.is_trusted(id) {
            return false;
        }
        if self
            .breakers
            .get(id)
            .is_some_and(|br| br.consecutive_failures >= CIRCUIT_BREAKER_THRESHOLD)
        {
            return false;
        }
        true
    }
}

/// Thread-safe registry managing discovered plugins, persisted enablement/trust state,
/// per-plugin non-secret configs, DPAPI secrets, and circuit-breaker status.
pub struct PluginRegistry {
    plugins_dir: PathBuf,
    state_path: PathBuf,
    config_store: PluginConfigStore,
    inner: TrackedMutex<PluginRegistryInner>,
}

impl PluginRegistry {
    fn with_paths(
        plugins_dir: PathBuf,
        configs_dir: PathBuf,
        state_path: PathBuf,
        secrets_path: PathBuf,
        lock_name: &'static str,
    ) -> Self {
        let state = read_bounded_utf8_file(&state_path, MAX_STATE_BYTES)
            .ok()
            .and_then(|s| {
                serde_json::from_str::<PersistedPluginState>(s.trim_start_matches('\u{feff}')).ok()
            })
            .unwrap_or_default();
        let secrets = SecretStore::load_from(secrets_path);
        let discovered = scan_plugins_dir(&plugins_dir)
            .into_iter()
            .map(|p| (p.id.clone(), p))
            .collect();
        Self {
            plugins_dir,
            state_path,
            config_store: PluginConfigStore::new(configs_dir),
            inner: TrackedMutex::new(
                lock_name,
                PluginRegistryInner {
                    discovered,
                    state,
                    secrets,
                    breakers: BTreeMap::new(),
                    active_ids: BTreeSet::new(),
                    safe_mode_override: None,
                },
            ),
        }
    }

    /// Opens the registry at the standard AM-Light paths (honoring `ScopedTestDataDir` and sandbox).
    pub fn open_default() -> Self {
        Self::with_paths(
            crate::paths::plugins_dir(),
            crate::paths::plugin_configs_dir(),
            crate::paths::plugin_state_path(),
            crate::paths::plugin_secrets_path(),
            "plugins::GLOBAL_REGISTRY",
        )
    }

    /// Opens an isolated registry rooted at `root` (for tests and standalone tooling).
    pub fn open_at(root: impl AsRef<Path>) -> Self {
        let root = root.as_ref();
        let configs_dir = root.join("plugin_configs");
        let state_path = configs_dir.join("_state.json");
        let secrets_path = root.join("secrets_dpapi.json");
        Self::with_paths(
            root.join("plugins"),
            configs_dir,
            state_path,
            secrets_path,
            "plugins::ISOLATED_REGISTRY",
        )
    }

    pub fn plugins_dir(&self) -> &Path {
        &self.plugins_dir
    }

    pub fn state_path(&self) -> &Path {
        &self.state_path
    }

    /// Overrides the Safe Mode policy for this registry instance only (`None` falls back to the
    /// process-wide [`safe_mode_policy`]). Never mutates persisted `enabled_ids`.
    pub fn set_safe_mode(&self, policy: Option<SafeModePolicy>) {
        if let Ok(mut guard) = self.inner.recover_poisoned_and_log("plugins::set_safe_mode") {
            guard.safe_mode_override = policy;
        }
    }

    fn save_state(&self, state: &PersistedPluginState) -> Result<(), String> {
        let json = serde_json::to_string_pretty(state)
            .map_err(|e| format!("failed to serialize plugin state: {e}"))?;
        atomic_write_bytes(&self.state_path, json.as_bytes())
    }

    /// Re-scans `plugins_dir` and updates the cached discovery table without holding the lock
    /// during filesystem traversal and without modifying persisted `enabled_ids`.
    pub fn reload(&self) {
        let scanned: BTreeMap<String, DiscoveredPlugin> = scan_plugins_dir(&self.plugins_dir)
            .into_iter()
            .map(|p| (p.id.clone(), p))
            .collect();
        if let Ok(mut guard) = self.inner.recover_poisoned_and_log("plugins::reload") {
            guard.discovered = scanned;
            let discovered_keys: BTreeSet<String> = guard.discovered.keys().cloned().collect();
            guard.active_ids.retain(|id| discovered_keys.contains(id));
        }
    }

    pub fn list(&self) -> Vec<PluginSummary> {
        let global_sm = safe_mode_policy();
        let Ok(guard) = self.inner.recover_poisoned_and_log("plugins::list") else {
            return Vec::new();
        };
        let sm = guard.safe_mode_override.as_ref().unwrap_or(&global_sm);
        guard
            .discovered
            .values()
            .map(|item| guard.build_summary(item, sm))
            .collect()
    }

    pub fn get(&self, id: &str) -> Option<PluginSummary> {
        let global_sm = safe_mode_policy();
        let guard = self.inner.recover_poisoned_and_log("plugins::get").ok()?;
        let item = guard.discovered.get(id)?;
        let sm = guard.safe_mode_override.as_ref().unwrap_or(&global_sm);
        Some(guard.build_summary(item, sm))
    }

    pub fn set_enabled(&self, id: &str, enabled: bool) -> Result<(), String> {
        let pid = PluginId::parse(id)?;
        let mut guard = self
            .inner
            .lock_timeout(REGISTRY_LOCK_TIMEOUT, "plugins::set_enabled")?;

        if enabled {
            let item = guard
                .discovered
                .get(pid.as_str())
                .ok_or_else(|| format!("plugin not found: {}", pid.as_str()))?;
            if let Some(err) = &item.error {
                return Err(format!(
                    "cannot enable plugin '{}' with invalid manifest: {err}",
                    pid.as_str()
                ));
            }
            if item.manifest.is_none() {
                return Err(format!(
                    "cannot enable plugin '{}' without a valid manifest",
                    pid.as_str()
                ));
            }
        }

        let prev = guard.state.enabled_ids.clone();
        if enabled {
            guard.state.enabled_ids.insert(pid.as_str().to_string());
        } else {
            guard.state.enabled_ids.remove(pid.as_str());
            guard.active_ids.remove(pid.as_str());
        }
        guard.state.schema_version = STATE_SCHEMA_VERSION;
        if let Err(err) = self.save_state(&guard.state) {
            guard.state.enabled_ids = prev;
            return Err(err);
        }
        Ok(())
    }

    pub fn is_enabled(&self, id: &str) -> bool {
        self.inner
            .recover_poisoned_and_log("plugins::is_enabled")
            .is_ok_and(|g| g.state.enabled_ids.contains(id))
    }

    pub fn is_effectively_enabled(&self, id: &str) -> bool {
        let global_sm = safe_mode_policy();
        self.inner
            .recover_poisoned_and_log("plugins::is_effectively_enabled")
            .is_ok_and(|g| {
                let sm = g.safe_mode_override.as_ref().unwrap_or(&global_sm);
                g.is_effectively_enabled(id, sm)
            })
    }

    pub fn set_active(&self, id: &str, active: bool) {
        if let Ok(mut guard) = self.inner.recover_poisoned_and_log("plugins::set_active") {
            if active {
                guard.active_ids.insert(id.to_string());
            } else {
                guard.active_ids.remove(id);
            }
        }
    }

    pub fn mark_trusted(&self, id: &str, fingerprint: &str) -> Result<(), String> {
        let pid = PluginId::parse(id)?;
        let fp = fingerprint.trim();
        if fp.is_empty() {
            return Err("trust fingerprint must not be empty".to_string());
        }
        let mut guard = self
            .inner
            .lock_timeout(REGISTRY_LOCK_TIMEOUT, "plugins::mark_trusted")?;
        let prev = guard.state.trusted_ids.clone();
        guard
            .state
            .trusted_ids
            .insert(pid.as_str().to_string(), fp.to_string());
        guard.state.schema_version = STATE_SCHEMA_VERSION;
        if let Err(err) = self.save_state(&guard.state) {
            guard.state.trusted_ids = prev;
            return Err(err);
        }
        Ok(())
    }

    pub fn revoke_trust(&self, id: &str) -> Result<(), String> {
        let pid = PluginId::parse(id)?;
        let mut guard = self
            .inner
            .lock_timeout(REGISTRY_LOCK_TIMEOUT, "plugins::revoke_trust")?;
        let prev = guard.state.trusted_ids.clone();
        guard.state.trusted_ids.remove(pid.as_str());
        guard.active_ids.remove(pid.as_str());
        guard.state.schema_version = STATE_SCHEMA_VERSION;
        if let Err(err) = self.save_state(&guard.state) {
            guard.state.trusted_ids = prev;
            return Err(err);
        }
        Ok(())
    }

    pub fn is_trusted(&self, id: &str) -> bool {
        self.inner
            .recover_poisoned_and_log("plugins::is_trusted")
            .is_ok_and(|g| g.is_trusted(id))
    }

    pub fn record_failure(&self, id: &str, err: impl Into<String>) -> u32 {
        let err_str = err.into();
        let Ok(mut guard) = self
            .inner
            .recover_poisoned_and_log("plugins::record_failure")
        else {
            return 0;
        };
        let entry = guard.breakers.entry(id.to_string()).or_default();
        entry.consecutive_failures = entry.consecutive_failures.saturating_add(1);
        entry.last_error = err_str;
        let count = entry.consecutive_failures;
        if count >= CIRCUIT_BREAKER_THRESHOLD {
            guard.active_ids.remove(id);
        }
        count
    }

    pub fn record_success(&self, id: &str) {
        if let Ok(mut guard) = self
            .inner
            .recover_poisoned_and_log("plugins::record_success")
        {
            guard.breakers.remove(id);
        }
    }

    pub fn reset_circuit_breaker(&self, id: &str) {
        if let Ok(mut guard) = self
            .inner
            .recover_poisoned_and_log("plugins::reset_circuit_breaker")
        {
            guard.breakers.remove(id);
        }
    }

    pub fn read_config(&self, id: &str) -> serde_json::Map<String, serde_json::Value> {
        self.config_store.read(id).unwrap_or_default()
    }

    pub fn write_config_value(
        &self,
        id: &str,
        key: &str,
        value: serde_json::Value,
    ) -> Result<(), String> {
        let pid = PluginId::parse(id)?;
        if key.trim().is_empty() || key.contains('\0') {
            return Err("config key must be non-empty without NUL bytes".to_string());
        }
        let guard = self
            .inner
            .lock_timeout(REGISTRY_LOCK_TIMEOUT, "plugins::write_config_value")?;
        if let Some(manifest) = guard
            .discovered
            .get(pid.as_str())
            .and_then(|d| d.manifest.as_ref())
        {
            let is_secret = manifest
                .settings_schema
                .all_fields()
                .into_iter()
                .any(|f| f.key == key && matches!(f.control, SettingControl::Secret { .. }));
            if is_secret {
                return Err(format!(
                    "refusing to write secret field '{key}' for plugin '{}' to plaintext config; use SecretStore (PluginRegistry::set_secret) instead",
                    pid.as_str()
                ));
            }
        }
        let mut map = self.config_store.read(pid.as_str())?;
        map.insert(key.to_string(), value);
        self.config_store.write(pid.as_str(), &map)
    }

    pub fn set_secret(&self, id: &str, key: &str, value: &str) -> Result<(), String> {
        let pid = PluginId::parse(id)?;
        let mut guard = self
            .inner
            .lock_timeout(REGISTRY_LOCK_TIMEOUT, "plugins::set_secret")?;
        let prev = guard.secrets.clone();
        guard.secrets.set_secret(pid.as_str(), key, value)?;
        if let Err(err) = guard.secrets.save_atomic() {
            guard.secrets = prev;
            return Err(err);
        }
        Ok(())
    }

    pub fn get_secret(&self, id: &str, key: &str) -> Option<String> {
        let pid = PluginId::parse(id).ok()?;
        let guard = self
            .inner
            .recover_poisoned_and_log("plugins::get_secret")
            .ok()?;
        guard.secrets.get_secret(pid.as_str(), key)
    }

    pub fn has_secret(&self, id: &str, key: &str) -> bool {
        let Ok(pid) = PluginId::parse(id) else {
            return false;
        };
        self.inner
            .recover_poisoned_and_log("plugins::has_secret")
            .is_ok_and(|g| g.secrets.has_secret(pid.as_str(), key))
    }

    pub fn delete_secret(&self, id: &str, key: &str) -> Result<(), String> {
        let pid = PluginId::parse(id)?;
        let mut guard = self
            .inner
            .lock_timeout(REGISTRY_LOCK_TIMEOUT, "plugins::delete_secret")?;
        let prev = guard.secrets.clone();
        if guard.secrets.delete_secret(pid.as_str(), key) {
            if let Err(err) = guard.secrets.save_atomic() {
                guard.secrets = prev;
                return Err(err);
            }
        }
        Ok(())
    }

    pub fn remove_plugin(&self, id: &str) -> Result<(), String> {
        let pid = PluginId::parse(id)?;
        let mut guard = self
            .inner
            .lock_timeout(REGISTRY_LOCK_TIMEOUT, "plugins::remove_plugin")?;

        let target = self.plugins_dir.join(pid.as_str());
        ensure_not_prod_appdata_in_sandbox(&target)?;
        let sym_meta = std::fs::symlink_metadata(&target)
            .map_err(|_| format!("plugin directory not found: {}", pid.as_str()))?;
        if is_reparse_point(&sym_meta) {
            return Err(format!(
                "refusing to remove symlink or junction plugin entry: {}",
                pid.as_str()
            ));
        }
        let canon_root = std::fs::canonicalize(&self.plugins_dir)
            .map_err(|e| format!("failed to canonicalize plugins root: {e}"))?;
        let canon_target = std::fs::canonicalize(&target)
            .map_err(|e| format!("failed to canonicalize plugin directory: {e}"))?;
        if !canon_target.starts_with(&canon_root) || canon_target == canon_root {
            return Err(format!("plugin path escapes plugins root: {}", pid.as_str()));
        }

        std::fs::remove_dir_all(&target)
            .map_err(|e| format!("failed to remove plugin directory {}: {e}", target.display()))?;

        let prev_state = guard.state.clone();
        guard.state.enabled_ids.remove(pid.as_str());
        guard.state.trusted_ids.remove(pid.as_str());
        guard.breakers.remove(pid.as_str());
        guard.active_ids.remove(pid.as_str());
        guard.discovered.remove(pid.as_str());
        if let Err(err) = self.save_state(&guard.state) {
            guard.state = prev_state;
            return Err(err);
        }
        let _ = self.config_store.delete(pid.as_str());
        if guard.secrets.delete_all_for_plugin(pid.as_str()) {
            let _ = guard.secrets.save_atomic();
        }
        Ok(())
    }

    pub fn import_local_path(&self, src: &Path) -> Result<PluginSummary, String> {
        let imported = import_local_path_into(&self.plugins_dir, src)?;
        self.reload();
        self.get(&imported.id)
            .ok_or_else(|| format!("imported plugin '{}' missing after reload", imported.id))
    }

    pub fn import_from_url(&self, url: &str) -> Result<PluginSummary, String> {
        let imported = import_url_into_blocking(&self.plugins_dir, url)?;
        self.reload();
        self.get(&imported.id)
            .ok_or_else(|| format!("imported plugin '{}' missing after reload", imported.id))
    }
}

static GLOBAL_REGISTRY: Lazy<PluginRegistry> = Lazy::new(PluginRegistry::open_default);
static SAFE_MODE_POLICY: Lazy<TrackedMutex<SafeModePolicy>> = Lazy::new(|| {
    TrackedMutex::new("plugins::SAFE_MODE_POLICY", SafeModePolicy::inactive())
});

pub fn global_registry() -> &'static PluginRegistry {
    &GLOBAL_REGISTRY
}

pub fn safe_mode_policy() -> SafeModePolicy {
    SAFE_MODE_POLICY
        .recover_poisoned_and_log("plugins::safe_mode_policy")
        .map(|g| g.clone())
        .unwrap_or_default()
}

pub fn set_safe_mode_policy(policy: SafeModePolicy) {
    if let Ok(mut g) = SAFE_MODE_POLICY.recover_poisoned_and_log("plugins::set_safe_mode_policy") {
        *g = policy;
    }
}

/// Evaluates startup crash-loop / CLI Safe Mode and stores the active policy globally.
/// Never touches `boot_guard.json` when running inside a test sandbox.
pub fn init_boot_crash_guard(cli_safe_mode: bool) -> SafeModePolicy {
    let policy = if crate::paths::is_test_sandbox() {
        if cli_safe_mode {
            SafeModePolicy::active_with(SafeModeReason::CliFlag)
        } else {
            SafeModePolicy::inactive()
        }
    } else {
        BootCrashGuard::default_guard().record_startup_and_evaluate(cli_safe_mode)
    };
    set_safe_mode_policy(policy.clone());
    if policy.bypass_native_dsp {
        let _ = crate::plugins::audio_dsp::DspHost::apply_safe_mode_policy(&policy);
    }
    policy
}

/// Clears the boot crash-loop guard after a clean shutdown (no-op in test sandbox).
pub fn mark_clean_shutdown() {
    if crate::paths::is_test_sandbox() {
        return;
    }
    BootCrashGuard::default_guard().mark_clean_shutdown();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::ScopedTestDataDir;

    fn install_sample_script_plugin(root: &Path, id: &str) {
        let dir = root.join("plugins").join(id);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("index.js"), "export const ok = true;").unwrap();
        let manifest = serde_json::json!({
            "id": id,
            "name": "Sample Plugin",
            "version": "1.2.3",
            "author": "AM-Light",
            "kind": "script_js",
            "capabilities": ["music_source"],
            "entry": "index.js",
            "settings_schema": {
                "title": "Settings",
                "fields": [
                    {
                        "key": "quality",
                        "label": "Quality",
                        "control": {
                            "type": "segmented",
                            "options": [
                                { "value": "std", "label": "Standard" },
                                { "value": "hi", "label": "Hi-Res" }
                            ],
                            "default": "std"
                        }
                    }
                ],
                "sections": [
                    {
                        "id": "auth",
                        "title": "Auth",
                        "fields": [
                            {
                                "key": "api_token",
                                "label": "API Token",
                                "control": { "type": "secret", "placeholder": "Paste token" }
                            }
                        ]
                    }
                ]
            },
            "custom_phase3_shader": { "fps": 60 }
        });
        std::fs::write(dir.join("plugin.json"), manifest.to_string()).unwrap();
    }

    #[test]
    fn manifest_roundtrip_preserves_extra_fields_and_settings_schema() {
        let raw = serde_json::json!({
            "id": "com.example.roundtrip",
            "name": "RT",
            "version": "0.1.0",
            "author": "Dev",
            "future_flag": true,
            "future_list": [1, 2, 3],
            "settings_schema": {
                "fields": [
                    { "key": "a", "label": "A", "control": { "type": "toggle", "default": true } },
                    { "key": "b", "label": "B", "control": { "type": "slider", "min": 0.0, "max": 10.0 } }
                ],
                "sections": [
                    {
                        "id": "s1",
                        "title": "S1",
                        "fields": [
                            { "key": "c", "label": "C", "control": { "type": "action", "button_label": "Reset", "destructive": true } }
                        ]
                    }
                ]
            }
        });
        let parsed: PluginManifest = serde_json::from_value(raw).unwrap();
        assert_eq!(parsed.schema_version, 1);
        assert_eq!(parsed.kind, PluginKind::Bundle);
        assert_eq!(parsed.settings_schema.all_fields().len(), 3);
        let reserialized = serde_json::to_value(&parsed).unwrap();
        assert_eq!(reserialized["future_flag"], true);
        assert_eq!(reserialized["future_list"], serde_json::json!([1, 2, 3]));
    }

    #[test]
    fn registry_enable_persists_and_safe_mode_does_not_clear_enabled_ids() {
        let guard = ScopedTestDataDir::temp_unique("reg_safe_mode");
        install_sample_script_plugin(guard.root(), "com.example.demo");

        let reg = PluginRegistry::open_at(guard.root());
        assert!(!reg.is_enabled("com.example.demo"));
        assert!(!reg.is_effectively_enabled("com.example.demo"));
        assert_eq!(
            reg.get("com.example.demo").unwrap().status,
            PluginRuntimeStatus::Disabled
        );

        reg.set_enabled("com.example.demo", true).unwrap();
        assert!(reg.is_enabled("com.example.demo"));
        assert!(reg.is_effectively_enabled("com.example.demo"));
        assert_eq!(
            reg.get("com.example.demo").unwrap().status,
            PluginRuntimeStatus::Ready
        );

        // Activate Safe Mode -> bypassed, NOT removed from persisted state!
        struct ResetSafeModeGuard;
        impl Drop for ResetSafeModeGuard {
            fn drop(&mut self) {
                set_safe_mode_policy(SafeModePolicy::inactive());
            }
        }
        let _reset_sm = ResetSafeModeGuard;
        set_safe_mode_policy(SafeModePolicy::active_with(SafeModeReason::CliFlag));
        reg.reload();
        let summary_sm = reg.get("com.example.demo").unwrap();
        assert_eq!(summary_sm.status, PluginRuntimeStatus::BypassedSafeMode);
        assert!(summary_sm.enabled);
        assert!(reg.is_enabled("com.example.demo"));
        assert!(!reg.is_effectively_enabled("com.example.demo"));

        // Verify disk _state.json still holds enabled_ids.
        let disk = std::fs::read_to_string(reg.state_path()).unwrap();
        assert!(disk.contains("com.example.demo"));

        // Clear Safe Mode and reopen -> still enabled and Ready.
        set_safe_mode_policy(SafeModePolicy::inactive());
        let reopened = PluginRegistry::open_at(guard.root());
        assert!(reopened.is_enabled("com.example.demo"));
        assert!(reopened.is_effectively_enabled("com.example.demo"));
        assert_eq!(
            reopened.get("com.example.demo").unwrap().status,
            PluginRuntimeStatus::Ready
        );

        reopened.set_enabled("com.example.demo", false).unwrap();
        let reopened2 = PluginRegistry::open_at(guard.root());
        assert!(!reopened2.is_enabled("com.example.demo"));
    }

    #[test]
    fn registry_rejects_secret_in_plaintext_config_and_routes_to_vault() {
        let guard = ScopedTestDataDir::temp_unique("reg_secret");
        install_sample_script_plugin(guard.root(), "com.example.demo");
        let reg = PluginRegistry::open_at(guard.root());

        // Non-secret field succeeds.
        reg.write_config_value(
            "com.example.demo",
            "quality",
            serde_json::Value::String("hi".into()),
        )
        .unwrap();
        assert_eq!(reg.read_config("com.example.demo")["quality"], "hi");

        // Secret field (inside nested section) is rejected.
        let err = reg
            .write_config_value(
                "com.example.demo",
                "api_token",
                serde_json::Value::String("plaintext-leak".into()),
            )
            .unwrap_err();
        assert!(err.contains("SecretStore"), "unexpected error: {err}");
        assert!(!reg
            .read_config("com.example.demo")
            .contains_key("api_token"));

        // Storing via SecretStore API succeeds and persists.
        reg.set_secret("com.example.demo", "api_token", "dpapi-protected-value")
            .unwrap();
        assert!(reg.has_secret("com.example.demo", "api_token"));
        assert_eq!(
            reg.get_secret("com.example.demo", "api_token").as_deref(),
            Some("dpapi-protected-value")
        );
        reg.delete_secret("com.example.demo", "api_token").unwrap();
        assert!(!reg.has_secret("com.example.demo", "api_token"));
    }

    #[test]
    fn registry_circuit_breaker_trips_at_three_and_resets() {
        let guard = ScopedTestDataDir::temp_unique("reg_breaker");
        install_sample_script_plugin(guard.root(), "com.example.flaky");
        let reg = PluginRegistry::open_at(guard.root());
        reg.set_enabled("com.example.flaky", true).unwrap();

        assert_eq!(reg.record_failure("com.example.flaky", "err 1"), 1);
        assert!(reg.is_effectively_enabled("com.example.flaky"));
        assert_eq!(reg.record_failure("com.example.flaky", "err 2"), 2);
        assert!(reg.is_effectively_enabled("com.example.flaky"));

        assert_eq!(reg.record_failure("com.example.flaky", "err 3"), 3);
        assert!(!reg.is_effectively_enabled("com.example.flaky"));
        assert_eq!(
            reg.get("com.example.flaky").unwrap().status,
            PluginRuntimeStatus::Tripped {
                consecutive_failures: 3,
                last_error: "err 3".to_string(),
            }
        );

        reg.reset_circuit_breaker("com.example.flaky");
        assert!(reg.is_effectively_enabled("com.example.flaky"));
        assert_eq!(
            reg.get("com.example.flaky").unwrap().status,
            PluginRuntimeStatus::Ready
        );

        // record_success also clears partial failure count.
        reg.record_failure("com.example.flaky", "transient");
        reg.record_success("com.example.flaky");
        assert_eq!(reg.record_failure("com.example.flaky", "fresh"), 1);
    }

    #[test]
    fn registry_trust_gate_and_remove_plugin() {
        let guard = ScopedTestDataDir::temp_unique("reg_trust");
        let dir = guard.root().join("plugins").join("com.example.dsp");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("plugin.json"),
            serde_json::json!({
                "id": "com.example.dsp",
                "name": "Native DSP",
                "kind": "audio_dsp",
                "capabilities": ["audio_dsp"]
            })
            .to_string(),
        )
        .unwrap();

        let reg = PluginRegistry::open_at(guard.root());
        reg.set_enabled("com.example.dsp", true).unwrap();
        let s = reg.get("com.example.dsp").unwrap();
        assert!(s.requires_trust);
        assert!(!s.trusted);
        assert_eq!(s.status, PluginRuntimeStatus::AwaitingTrust);
        assert!(!reg.is_effectively_enabled("com.example.dsp"));

        reg.mark_trusted("com.example.dsp", "sha256:deadbeef").unwrap();
        assert!(reg.is_trusted("com.example.dsp"));
        assert!(reg.is_effectively_enabled("com.example.dsp"));

        reg.revoke_trust("com.example.dsp").unwrap();
        assert!(!reg.is_trusted("com.example.dsp"));
        assert!(!reg.is_effectively_enabled("com.example.dsp"));

        // remove_plugin refuses invalid IDs / escapes and cleanly removes valid plugin.
        assert!(reg.remove_plugin("../outside").is_err());
        assert!(reg.remove_plugin("builtin.core").is_err());
        #[cfg(target_os = "windows")]
        {
            let outside = guard.root().join("outside_keep");
            std::fs::create_dir_all(&outside).unwrap();
            std::fs::write(outside.join("keep.txt"), "safe").unwrap();
            let jlink = reg.plugins_dir().join("com.example.jlink");
            let out = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J", jlink.to_str().unwrap(), outside.to_str().unwrap()])
                .output()
                .unwrap();
            assert!(out.status.success());
            assert!(reg.remove_plugin("com.example.jlink").is_err());
            assert!(outside.join("keep.txt").is_file());
            let _ = std::fs::remove_dir(&jlink);
        }
        reg.remove_plugin("com.example.dsp").unwrap();
        assert!(reg.get("com.example.dsp").is_none());
        assert!(!dir.exists());
    }

    #[test]
    fn registry_import_local_single_js_and_directory() {
        let guard = ScopedTestDataDir::temp_unique("reg_import");
        let reg = PluginRegistry::open_at(guard.root());

        // 1. Single .js file wrapped cleanly.
        let js_src = guard.root().join("My Cool Source!.js");
        std::fs::write(&js_src, "export function search() { return []; }").unwrap();
        let wrapped = reg.import_local_path(&js_src).expect("import single js");
        assert_eq!(wrapped.id, "local.my-cool-source");
        assert_eq!(wrapped.kind, PluginKind::ScriptJs);
        assert_eq!(wrapped.capabilities, vec![PluginCapability::MusicSource]);
        assert!(wrapped.dir.join("plugin.json").is_file());
        assert!(wrapped.dir.join("my-cool-source.js").is_file());

        // 2. Directory plugin copied safely.
        let src_dir = guard.root().join("incoming_bundle");
        std::fs::create_dir_all(src_dir.join("sub")).unwrap();
        std::fs::write(src_dir.join("sub").join("theme.amtheme.json"), "{}").unwrap();
        std::fs::write(
            src_dir.join("plugin.json"),
            serde_json::json!({
                "id": "com.example.copied_theme",
                "name": "Copied Theme",
                "version": "2.0.0",
                "author": "Author",
                "kind": "theme",
                "capabilities": ["theme"],
                "entry": "sub/theme.amtheme.json"
            })
            .to_string(),
        )
        .unwrap();
        let copied = reg.import_local_path(&src_dir).expect("import dir");
        assert_eq!(copied.id, "com.example.copied_theme");
        assert_eq!(copied.kind, PluginKind::Theme);
        assert!(copied.dir.join("sub").join("theme.amtheme.json").is_file());

        // 3. Directory containing a junction pointing outside is rejected.
        #[cfg(target_os = "windows")]
        {
            let outside = guard.root().join("outside_for_import");
            std::fs::create_dir_all(&outside).unwrap();
            let evil_dir = guard.root().join("evil_import");
            std::fs::create_dir_all(&evil_dir).unwrap();
            std::fs::write(
                evil_dir.join("plugin.json"),
                serde_json::json!({ "id": "com.example.evil_import", "name": "Evil" }).to_string(),
            )
            .unwrap();
            let link = evil_dir.join("linked");
            let status = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J", link.to_str().unwrap(), outside.to_str().unwrap()])
                .status()
                .unwrap();
            assert!(status.success());
            assert!(reg.import_local_path(&evil_dir).is_err());
            assert!(!reg.plugins_dir().join("com.example.evil_import").exists());
            let _ = std::fs::remove_dir(&link);
        }
    }
}
}
