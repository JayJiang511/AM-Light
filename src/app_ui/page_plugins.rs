//! Native Direct2D "插件与扩展" Settings sub-page and declarative `SettingsSchema` renderer (Phase 1b).
//!
//! Strictly uses AM-Light's existing iPadOS inset-grouped card/pill/slider primitives and semantic
//! `Theme` tokens so every surface adapts cleanly across `LiquidGlass`, `FrostedGlass`, and `Solid`
//! in both Dark and Light appearance with Apple HIG restraint.
//!
//! Dynamic plugin toggles animate inside [`PluginsUiState::toggle_anims`] keyed by unique string
//! identifiers (`en::{id}`, `cfg::{id}::{key}`) and never share slots with [`SettingsToggleId`],
//! eliminating cross-row collision and oscillation by construction.

use super::settings_nav::SettingsSectionId;
use super::settings_widgets::SettingsToggleId;
use super::*;
use crate::plugins::{
    PluginCapability, PluginKind, PluginRegistry, PluginRuntimeStatus, PluginSummary,
    SafeModePolicy, SafeModeReason, SettingControl, SettingField, SettingOption, SettingsSchema,
};
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::Path;
use std::sync::Arc;

const MAX_URL_INPUT_BYTES: usize = 2048;
const MAX_FIELD_INPUT_BYTES: usize = 4096;
const TOGGLE_SETTLE_EPS: f32 = 0.001;
const TOGGLE_W: f32 = 48.0;
const TOGGLE_H: f32 = 28.0;

/// Active inline text input target on the Plugins & Extensions sub-page.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum PluginFocusedInput {
    Url,
    TextField { plugin_id: String, key: String },
    SecretField { plugin_id: String, key: String },
}

/// Active pointer-drag descriptor for a declarative `SettingControl::Slider`.
#[derive(Clone, Debug)]
pub struct PluginSliderDrag {
    pub plugin_id: String,
    pub key: String,
    pub bar: RectF,
    pub min: f64,
    pub max: f64,
    pub step: f64,
}

/// Recorded invocation of a declarative `SettingControl::Action` button (consumed by Phase 2 runtime hooks).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginPendingAction {
    pub plugin_id: String,
    pub key: String,
    pub label: String,
    pub seq: u64,
}

/// Self-contained UI state for the Settings -> Plugins & Extensions sub-page.
#[derive(Default)]
pub struct PluginsUiState {
    pub plugins: Vec<PluginSummary>,
    pub configs: HashMap<String, serde_json::Map<String, serde_json::Value>>,
    /// Presence flags for DPAPI-encrypted secrets (`(plugin_id, field_key) -> bool`).
    /// Never caches plaintext secrets for idle display.
    pub secret_present: HashMap<(String, String), bool>,
    /// Uncommitted inline edit buffers for `SettingControl::Text` fields.
    pub text_drafts: HashMap<(String, String), String>,
    /// Uncommitted masked input buffers for `SettingControl::Secret` fields (cleared after save/delete).
    pub secret_drafts: HashMap<(String, String), String>,
    pub expanded_ids: HashSet<String>,
    pub url_input: String,
    pub focused_input: Option<PluginFocusedInput>,
    pub url_box_rect: RectF,
    pub field_input_rects: Vec<(PluginFocusedInput, RectF)>,
    pub active_slider_drag: Option<PluginSliderDrag>,
    pub importing: bool,
    pub scanning: bool,
    pub loaded_once: bool,
    pub status_msg: Option<(String, bool)>,
    /// Explicit Safe Mode override (when `None`, reads `crate::plugins::safe_mode_policy()`).
    pub safe_mode_override: Option<SafeModePolicy>,
    /// Dedicated string-keyed toggle slide positions (`en::{id}`, `cfg::{id}::{key}`) in `0.0..=1.0`.
    pub toggle_anims: HashMap<String, f32>,
    /// Monotonic exponential targets paired with [`Self::toggle_anims`].
    pub toggle_targets: HashMap<String, f32>,
    /// Dedicated string-keyed segmented thumb positions (`seg::{id}::{key}`).
    pub seg_anims: HashMap<String, f32>,
    /// Monotonic exponential targets paired with [`Self::seg_anims`].
    pub seg_targets: HashMap<String, f32>,
    /// Pending declarative `Action` button invocations for downstream runtime hooks.
    pub pending_actions: Vec<PluginPendingAction>,
    pub next_action_seq: u64,
    /// Monotonic UI state revision for reliable Settings content-fingerprint invalidation.
    pub revision: u64,
    /// When `true`, all edits stay strictly in-memory without touching `global_registry()`.
    pub test_only: bool,
    /// Optional isolated registry (e.g. opened under `ScopedTestDataDir`).
    pub registry_override: Option<Arc<PluginRegistry>>,
    /// Display-safe masked companion gateway Bearer token (never stores plaintext).
    pub companion_token_masked: Option<String>,
    /// Last companion gateway startup/DPAPI error message, if any.
    pub companion_error: Option<String>,
    #[cfg(test)]
    pub(crate) seen_toggle_keys_this_frame: HashSet<String>,
}

impl PluginsUiState {
    pub fn new() -> Self {
        Self::default()
    }

    #[inline]
    pub fn bump_rev(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }

    /// Returns the active Safe Mode policy (honoring [`Self::safe_mode_override`]).
    pub fn effective_safe_mode(&self) -> SafeModePolicy {
        self.safe_mode_override
            .clone()
            .unwrap_or_else(crate::plugins::safe_mode_policy)
    }

    /// Sets the target for a string-keyed toggle (`en::{id}` or `cfg::{id}::{key}`).
    /// Initializes an unseen toggle directly at `target` so initial page open never flashes.
    pub fn set_toggle_target(&mut self, key: &str, is_on: bool, reduce_motion: bool) {
        let tgt = if is_on { 1.0f32 } else { 0.0f32 };
        self.toggle_targets.insert(key.to_string(), tgt);
        if reduce_motion {
            self.toggle_anims.insert(key.to_string(), tgt);
        } else {
            self.toggle_anims.entry(key.to_string()).or_insert(tgt);
        }
        self.bump_rev();
    }

    /// Sets the target index for a string-keyed segmented control (`seg::{id}::{key}`).
    pub fn set_seg_target(&mut self, key: &str, idx: usize, reduce_motion: bool) {
        let tgt = idx as f32;
        self.seg_targets.insert(key.to_string(), tgt);
        if reduce_motion {
            self.seg_anims.insert(key.to_string(), tgt);
        } else {
            self.seg_anims.entry(key.to_string()).or_insert(tgt);
        }
        self.bump_rev();
    }

    /// Steps all dynamic plugin toggle and segmented-control animations with clamped `dt`.
    /// Uses strictly monotonic exponential ease-out (instant when `reduce_motion`) and snaps
    /// once within `0.001` of target so zero oscillation or idle redraws can occur.
    /// Returns `true` while any animation is still moving.
    pub fn step_animations(&mut self, dt_sec: f32, reduce_motion: bool) -> bool {
        let dt = if dt_sec.is_finite() {
            dt_sec.clamp(0.0, 0.08)
        } else {
            1.0 / 60.0
        };
        let k = (1.0 - (-22.0 * dt).exp()).clamp(0.10, 1.0);
        let mut any_moving = false;

        for (key, &target) in &self.toggle_targets {
            let cur = self.toggle_anims.entry(key.clone()).or_insert(target);
            if reduce_motion || (*cur - target).abs() <= TOGGLE_SETTLE_EPS {
                *cur = target;
            } else {
                *cur = (*cur + (target - *cur) * k).clamp(0.0, 1.0);
                if (*cur - target).abs() <= TOGGLE_SETTLE_EPS {
                    *cur = target;
                } else {
                    any_moving = true;
                }
            }
        }

        for (key, &target) in &self.seg_targets {
            let cur = self.seg_anims.entry(key.clone()).or_insert(target);
            if reduce_motion || (*cur - target).abs() <= TOGGLE_SETTLE_EPS {
                *cur = target;
            } else {
                *cur += (target - *cur) * k;
                if (*cur - target).abs() <= TOGGLE_SETTLE_EPS {
                    *cur = target;
                } else {
                    any_moving = true;
                }
            }
        }

        any_moving
    }

    /// Returns `true` if any dynamic toggle or segmented animation has not yet settled within `0.001`.
    pub fn has_settling_anims(&self) -> bool {
        for (key, &target) in &self.toggle_targets {
            if let Some(&cur) = self.toggle_anims.get(key) {
                if (cur - target).abs() > TOGGLE_SETTLE_EPS {
                    return true;
                }
            }
        }
        for (key, &target) in &self.seg_targets {
            if let Some(&cur) = self.seg_anims.get(key) {
                if (cur - target).abs() > TOGGLE_SETTLE_EPS {
                    return true;
                }
            }
        }
        false
    }

    /// Reads the current snapshot of plugins, configs, and secret presence from `reg`.
    pub fn load_from_registry(&mut self, reg: &PluginRegistry) {
        let (plugins, configs, secret_present) = snapshot_registry(reg);
        self.apply_snapshot(plugins, configs, secret_present);
    }

    pub fn apply_snapshot(
        &mut self,
        plugins: Vec<PluginSummary>,
        configs: HashMap<String, serde_json::Map<String, serde_json::Value>>,
        secret_present: HashMap<(String, String), bool>,
    ) {
        let valid_ids: HashSet<&str> = plugins.iter().map(|p| p.id.as_str()).collect();
        self.expanded_ids.retain(|id| valid_ids.contains(id.as_str()));
        self.text_drafts
            .retain(|(id, _), _| valid_ids.contains(id.as_str()));
        self.secret_drafts
            .retain(|(id, _), _| valid_ids.contains(id.as_str()));
        for p in &plugins {
            let en_key = format!("en::{}", p.id);
            let tgt = if p.enabled { 1.0 } else { 0.0 };
            self.toggle_targets.insert(en_key.clone(), tgt);
            self.toggle_anims.entry(en_key).or_insert(tgt);
            if let Some(ref manifest) = p.manifest {
                let cfg = configs.get(&p.id);
                for field in manifest.settings_schema.all_fields() {
                    if let SettingControl::Toggle { default } = field.control {
                        let val = cfg
                            .and_then(|m| m.get(&field.key))
                            .and_then(|v| v.as_bool())
                            .unwrap_or(default);
                        let fk = format!("cfg::{}::{}", p.id, field.key);
                        let ft = if val { 1.0 } else { 0.0 };
                        self.toggle_targets.insert(fk.clone(), ft);
                        self.toggle_anims.entry(fk).or_insert(ft);
                    }
                }
            }
        }
        self.plugins = plugins;
        self.configs = configs;
        self.secret_present = secret_present;
        self.loaded_once = true;
        self.bump_rev();
    }

    /// Hashes visible plugin UI state into the Settings frame fingerprint without hashing secret text.
    pub fn hash_fingerprint<H: Hasher>(&self, state: &mut H) {
        self.revision.hash(state);
        self.plugins.len().hash(state);
        self.importing.hash(state);
        self.scanning.hash(state);
        self.expanded_ids.len().hash(state);
        self.focused_input.hash(state);
        self.url_input.len().hash(state);
        self.active_slider_drag.is_some().hash(state);
        self.status_msg.hash(state);
        self.companion_token_masked.hash(state);
        self.companion_error.hash(state);
        crate::plugins::companion_gateway::is_running().hash(state);
        crate::plugins::companion_gateway::active_client_count().hash(state);
        let sm = self.effective_safe_mode();
        sm.active.hash(state);
        std::mem::discriminant(&sm.reason).hash(state);

        let mut tog_fold = self.toggle_anims.len() as u64;
        for (k, &v) in &self.toggle_anims {
            let mut kh = DefaultHasher::new();
            k.hash(&mut kh);
            let q = (v.clamp(0.0, 1.0) * 1000.0).round() as u64;
            tog_fold ^= kh.finish().rotate_left((q & 31) as u32) ^ (q << 40);
        }
        tog_fold.hash(state);

        let mut seg_fold = self.seg_anims.len() as u64;
        for (k, &v) in &self.seg_anims {
            let mut kh = DefaultHasher::new();
            k.hash(&mut kh);
            let q = (v.clamp(0.0, 32.0) * 1000.0).round() as u64;
            seg_fold ^= kh.finish().rotate_left((q & 31) as u32) ^ (q << 36);
        }
        seg_fold.hash(state);
    }

    pub fn hit_test_input(&self, x: f32, y: f32) -> Option<PluginFocusedInput> {
        if self.url_box_rect.w > 10.0 && self.url_box_rect.contains(x, y) {
            return Some(PluginFocusedInput::Url);
        }
        for (target, rect) in self.field_input_rects.iter().rev() {
            if rect.w > 10.0 && rect.contains(x, y) {
                return Some(target.clone());
            }
        }
        None
    }

    pub fn config_bool(&self, plugin_id: &str, key: &str, default: bool) -> bool {
        self.configs
            .get(plugin_id)
            .and_then(|m| m.get(key))
            .and_then(|v| v.as_bool())
            .unwrap_or(default)
    }

    pub fn config_f64(&self, plugin_id: &str, key: &str, default: f64) -> f64 {
        self.configs
            .get(plugin_id)
            .and_then(|m| m.get(key))
            .and_then(|v| v.as_f64())
            .filter(|v| v.is_finite())
            .unwrap_or(default)
    }

    pub fn config_str<'a>(&'a self, plugin_id: &str, key: &str, default: &'a str) -> &'a str {
        self.configs
            .get(plugin_id)
            .and_then(|m| m.get(key))
            .and_then(|v| v.as_str())
            .unwrap_or(default)
    }

    pub fn has_secret(&self, plugin_id: &str, key: &str) -> bool {
        self.secret_present
            .get(&(plugin_id.to_string(), key.to_string()))
            .copied()
            .unwrap_or(false)
    }
}

pub(in crate::app_ui) fn snapshot_registry(
    reg: &PluginRegistry,
) -> (
    Vec<PluginSummary>,
    HashMap<String, serde_json::Map<String, serde_json::Value>>,
    HashMap<(String, String), bool>,
) {
    let plugins = reg.list();
    let mut configs = HashMap::with_capacity(plugins.len());
    let mut secret_present = HashMap::new();
    for p in &plugins {
        if let Some(ref manifest) = p.manifest {
            let cfg = reg.read_config(&p.id);
            if !cfg.is_empty() {
                configs.insert(p.id.clone(), cfg);
            }
            for field in manifest.settings_schema.all_fields() {
                if matches!(field.control, SettingControl::Secret { .. }) {
                    let present = reg.has_secret(&p.id, &field.key);
                    secret_present.insert((p.id.clone(), field.key.clone()), present);
                }
            }
        }
    }
    (plugins, configs, secret_present)
}

/// Opens a native Win32 Open File Dialog for importing a plugin file (`.js`, `.amtheme.json`, `.json`).
pub(in crate::app_ui) fn pick_plugin_file_dialog() -> Option<PathBuf> {
    let _com = StaComGuard::init();
    unsafe {
        use windows::core::{PCWSTR, PWSTR};
        use windows::Win32::Foundation::HWND;
        use windows::Win32::UI::Controls::Dialogs::{
            GetOpenFileNameW, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR, OFN_PATHMUSTEXIST, OPENFILENAMEW,
        };

        let mut file_buf = [0u16; 2048];
        let filter: Vec<u16> =
            "插件文件 (*.js;*.json)\0*.js;*.json\0JavaScript 插件 (*.js)\0*.js\0主题与清单 (*.json)\0*.json\0所有文件 (*.*)\0*.*\0\0"
                .encode_utf16()
                .collect();

        let mut ofn = OPENFILENAMEW {
            lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
            hwndOwner: HWND::default(),
            lpstrFilter: PCWSTR(filter.as_ptr()),
            lpstrFile: PWSTR(file_buf.as_mut_ptr()),
            nMaxFile: file_buf.len() as u32,
            Flags: OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR,
            ..Default::default()
        };

        if GetOpenFileNameW(&mut ofn).as_bool() {
            let end = file_buf.iter().position(|&c| c == 0).unwrap_or(0);
            if end > 0 {
                return Some(PathBuf::from(String::from_utf16_lossy(&file_buf[..end])));
            }
        }
        None
    }
}

fn compute_trust_fingerprint(summary: &PluginSummary) -> String {
    let target = summary
        .manifest
        .as_ref()
        .and_then(|m| m.command.as_deref().or(m.entry.as_deref()))
        .unwrap_or("none");
    let kind_tag = match summary.kind {
        PluginKind::Subprocess => "subprocess",
        PluginKind::AudioDsp => "audio_dsp",
        PluginKind::ScriptJs => "script_js",
        PluginKind::Theme => "theme",
        PluginKind::LyricsPreset => "lyrics_preset",
        PluginKind::Visualizer => "visualizer",
        PluginKind::LyricsCanvas => "lyrics_canvas",
        PluginKind::LyricsWebView => "lyrics_webview",
        PluginKind::Bundle => "bundle",
    };
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for part in [summary.id.as_str(), summary.version.as_str(), kind_tag, target] {
        for &b in part.as_bytes() {
            h ^= b as u64;
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
        h ^= 0x1f;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    format!("manifest-v1:{kind_tag}:{}:{h:016x}", summary.version)
}

#[inline]
fn snap_slider_value(raw: f64, min: f64, max: f64, step: f64) -> f64 {
    if !min.is_finite() || !max.is_finite() {
        return raw;
    }
    let (lo, hi) = if min <= max { (min, max) } else { (max, min) };
    let clamped = if raw.is_finite() {
        raw.clamp(lo, hi)
    } else {
        lo
    };
    if step.is_finite() && step > 1e-9 && hi > lo {
        let steps = ((clamped - lo) / step).round();
        let snapped = lo + steps * step;
        // Trim IEEE-754 decimal drift (e.g. 0.30000000000000004)
        let rounded = (snapped * 1_000_000.0).round() / 1_000_000.0;
        rounded.clamp(lo, hi)
    } else {
        clamped
    }
}

fn slider_decimals(step: f64) -> usize {
    if !step.is_finite() || step <= 1e-9 {
        return 2;
    }
    for d in 0..=3 {
        let scaled = step * 10f64.powi(d as i32);
        if (scaled - scaled.round()).abs() < 1e-4 {
            return d;
        }
    }
    3
}

fn format_slider_value(val: f64, step: f64, unit: Option<&str>) -> String {
    let d = slider_decimals(step);
    let clean = if val.abs() < 1e-9 { 0.0 } else { val };
    let num = match d {
        0 => format!("{clean:.0}"),
        1 => format!("{clean:.1}"),
        2 => format!("{clean:.2}"),
        _ => format!("{clean:.3}"),
    };
    match unit.map(str::trim).filter(|u| !u.is_empty()) {
        Some("%") => format!("{num}%"),
        Some(u) => format!("{num} {u}"),
        None => num,
    }
}

fn truncate_path_middle(path: &str, max_chars: usize) -> String {
    let chars: Vec<char> = path.chars().collect();
    if chars.len() <= max_chars || max_chars < 10 {
        return path.to_string();
    }
    let head = (max_chars - 1) * 2 / 5;
    let tail = (max_chars - 1).saturating_sub(head);
    let mut out = String::with_capacity(path.len());
    for &c in &chars[..head] {
        out.push(c);
    }
    out.push('…');
    for &c in &chars[chars.len() - tail..] {
        out.push(c);
    }
    out
}

fn capability_label(cap: PluginCapability) -> &'static str {
    match cap {
        PluginCapability::MusicSource => "音源",
        PluginCapability::LyricsSource => "歌词",
        PluginCapability::LyricsTransform => "转换",
        PluginCapability::CommentSource => "评论",
        PluginCapability::ExtensionHooks => "扩展",
        PluginCapability::Theme => "主题",
        PluginCapability::LyricsPreset => "预设",
        PluginCapability::Visualizer => "着色器",
        PluginCapability::LyricsCanvas => "画布歌词",
        PluginCapability::LyricsWebView => "网页歌词",
        PluginCapability::AudioDsp => "DSP",
    }
}

fn plugin_kind_label(kind: PluginKind) -> &'static str {
    match kind {
        PluginKind::ScriptJs => "JS 脚本",
        PluginKind::Subprocess => "子进程扩展",
        PluginKind::Theme => "主题包 (.amtheme.json)",
        PluginKind::LyricsPreset => "歌词预设 (.amlyrics.json)",
        PluginKind::Visualizer => "HLSL 着色器 (.amviz)",
        PluginKind::LyricsCanvas => "原生画布歌词",
        PluginKind::LyricsWebView => "WebView2 网页歌词",
        PluginKind::AudioDsp => "原生音频 DSP (.clap)",
        PluginKind::Bundle => "扩展包",
    }
}

/// Returns the primary contextual settings/feature destination for a plugin card, if applicable.
pub(in crate::app_ui) fn plugin_jump_target(
    summary: &PluginSummary,
) -> Option<(&'static str, UiAction)> {
    let has = |cap: PluginCapability| summary.capabilities.contains(&cap);
    if summary.kind == PluginKind::Theme || has(PluginCapability::Theme) {
        Some((
            "前往外观",
            UiAction::OpenSettingsSubpage(SettingsSectionId::Appearance),
        ))
    } else if matches!(
        summary.kind,
        PluginKind::LyricsPreset | PluginKind::LyricsCanvas | PluginKind::LyricsWebView
    ) || has(PluginCapability::LyricsPreset)
        || has(PluginCapability::LyricsCanvas)
        || has(PluginCapability::LyricsWebView)
    {
        Some((
            "前往歌词",
            UiAction::OpenSettingsSubpage(SettingsSectionId::Lyrics),
        ))
    } else if summary.kind == PluginKind::Visualizer || has(PluginCapability::Visualizer) {
        Some(("打开可视化", UiAction::Navigate(PageRoute::Visualizer)))
    } else if has(PluginCapability::MusicSource) {
        Some((
            "前往音源",
            UiAction::OpenSettingsSubpage(SettingsSectionId::Sources),
        ))
    } else if has(PluginCapability::CommentSource)
        || has(PluginCapability::LyricsTransform)
        || has(PluginCapability::LyricsSource)
    {
        Some((
            "前往歌词",
            UiAction::OpenSettingsSubpage(SettingsSectionId::Lyrics),
        ))
    } else {
        None
    }
}

struct PluginDetailInfo {
    rows: Vec<(&'static str, String)>,
    hint: &'static str,
    has_entry: bool,
}

fn build_plugin_detail_info(summary: &PluginSummary) -> PluginDetailInfo {
    let mut rows = Vec::with_capacity(4);
    let kind_txt = i18n::translate_ui_text(plugin_kind_label(summary.kind)).into_owned();
    let entry_opt = summary
        .manifest
        .as_ref()
        .and_then(|m| m.entry.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let has_entry = entry_opt.is_some();
    let entry_txt = match entry_opt {
        Some(e) => format!("{kind_txt} · {e}"),
        None => summary
            .manifest
            .as_ref()
            .and_then(|m| m.command.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|c| format!("{kind_txt} · {c}"))
            .unwrap_or(kind_txt),
    };
    rows.push(("类型与入口", entry_txt));

    let hosts = summary
        .manifest
        .as_ref()
        .map(|m| m.allow_hosts.as_slice())
        .unwrap_or(&[]);
    let perm_txt = if hosts.is_empty() {
        i18n::translate_ui_text("仅离线 · 无外网权限").into_owned()
    } else {
        hosts.join(", ")
    };
    rows.push(("网络权限", perm_txt));

    if summary.kind == PluginKind::Visualizer {
        if let Some(params) = summary
            .manifest
            .as_ref()
            .and_then(|m| m.extra.get("visualizer"))
            .and_then(|v| v.get("user_params"))
            .and_then(|v| v.as_array())
        {
            if !params.is_empty() {
                let names: Vec<&str> = params
                    .iter()
                    .filter_map(|p| {
                        p.get("label")
                            .or_else(|| p.get("id"))
                            .and_then(|s| s.as_str())
                    })
                    .take(8)
                    .collect();
                if !names.is_empty() {
                    let suffix = if params.len() > 8 { "…" } else { "" };
                    rows.push((
                        "可调参数",
                        format!("({}) {}{suffix}", params.len(), names.join("、")),
                    ));
                }
            }
        }
    }

    let hint = match summary.kind {
        PluginKind::Theme => "此主题包无独立表单，点击「前往外观」即可在主题包列表中点选应用。",
        PluginKind::LyricsPreset => "此预设无独立表单，点击「前往歌词」即可在歌词预设列表中点选应用。",
        PluginKind::LyricsCanvas | PluginKind::LyricsWebView => {
            "启用后点击「前往歌词」或在歌词页「•••」菜单的「歌词视图引擎」中切换。"
        }
        PluginKind::Visualizer => {
            "点击「打开可视化」并在 AudioLink 模式的「着色器」行点选，参数滑块在右侧抽屉实时调节。"
        }
        PluginKind::AudioDsp => "原生 DSP 插件需先信任后才会加载；可点击下方按钮查看目录或配置文件。",
        _ => "此插件未声明自定义设置项，可直接打开目录或入口文件查看与编辑。",
    };

    PluginDetailInfo {
        rows,
        hint,
        has_entry,
    }
}

fn status_pill_style(
    status: &PluginRuntimeStatus,
    is_light: bool,
) -> (&'static str, Color, Color, Color) {
    // Returns (label, dot_color, bg_color, fg_color)
    match status {
        PluginRuntimeStatus::Active | PluginRuntimeStatus::Ready => {
            let dot = Theme::signal_green();
            (
                "已启用",
                dot,
                dot.with_alpha(if is_light { 0.12 } else { 0.18 }),
                if is_light {
                    Color::rgb(21, 128, 61)
                } else {
                    Color::rgb(134, 239, 172)
                },
            )
        }
        PluginRuntimeStatus::Disabled => (
            "已停用",
            Theme::text_muted(),
            Theme::ink(if is_light { 0.06 } else { 0.09 }),
            Theme::text_secondary(),
        ),
        PluginRuntimeStatus::BypassedSafeMode => {
            let dot = Theme::signal_amber();
            (
                "安全模式旁路",
                dot,
                dot.with_alpha(if is_light { 0.13 } else { 0.18 }),
                if is_light {
                    Color::rgb(161, 98, 7)
                } else {
                    Color::rgb(253, 224, 71)
                },
            )
        }
        PluginRuntimeStatus::AwaitingTrust => {
            let dot = Theme::signal_amber();
            (
                "待信任",
                dot,
                dot.with_alpha(if is_light { 0.13 } else { 0.18 }),
                if is_light {
                    Color::rgb(161, 98, 7)
                } else {
                    Color::rgb(253, 224, 71)
                },
            )
        }
        PluginRuntimeStatus::Tripped { .. } => {
            let dot = if is_light {
                Color::rgb(220, 38, 38)
            } else {
                Color::rgb(248, 113, 113)
            };
            (
                "已熔断",
                dot,
                dot.with_alpha(if is_light { 0.12 } else { 0.18 }),
                if is_light {
                    Color::rgb(185, 28, 28)
                } else {
                    Color::rgb(252, 165, 165)
                },
            )
        }
        PluginRuntimeStatus::InvalidManifest { .. } => {
            let dot = if is_light {
                Color::rgb(220, 38, 38)
            } else {
                Color::rgb(248, 113, 113)
            };
            (
                "清单无效",
                dot,
                dot.with_alpha(if is_light { 0.12 } else { 0.18 }),
                if is_light {
                    Color::rgb(185, 28, 28)
                } else {
                    Color::rgb(252, 165, 165)
                },
            )
        }
    }
}

/// Primary button accent chosen for WCAG AA white-text contrast in both Light and Dark modes.
#[inline]
fn plugin_primary_btn_accent(is_light: bool) -> Color {
    if is_light {
        Color::rgb(147, 51, 234)
    } else {
        Color::rgb(139, 92, 246)
    }
}

fn estimate_wrapped_lines(
    r: &mut D2DRenderer,
    text: &str,
    size: f32,
    weight: u16,
    max_w: f32,
    max_lines: usize,
) -> usize {
    if text.trim().is_empty() {
        return 0;
    }
    let translated = i18n::translate_ui_text(text);
    let single_w = r.measure_single_line_text_width(&translated, size, weight);
    let safe_w = (max_w * 0.99).max(40.0);
    ((single_w / safe_w).ceil() as usize).clamp(1, max_lines)
}

#[derive(Clone, Debug)]
struct ChipLayout {
    label: &'static str,
    dx: f32,
    dy: f32,
    w: f32,
}

fn layout_chips(
    r: &mut D2DRenderer,
    caps: &[PluginCapability],
    max_w: f32,
) -> (Vec<ChipLayout>, f32) {
    if caps.is_empty() {
        return (Vec::new(), 0.0);
    }
    let chip_h = 20.0f32;
    let gap_x = 6.0f32;
    let gap_y = 5.0f32;
    let mut out = Vec::with_capacity(caps.len());
    let mut dx = 0.0f32;
    let mut dy = 0.0f32;
    for &cap in caps {
        let lbl = capability_label(cap);
        let tr = i18n::translate_ui_text(lbl);
        let w = (r.measure_single_line_text_width(&tr, 10.8, 500) + 14.0).clamp(36.0, max_w);
        if dx > 0.0 && dx + w > max_w {
            dx = 0.0;
            dy += chip_h + gap_y;
        }
        out.push(ChipLayout {
            label: lbl,
            dx,
            dy,
            w,
        });
        dx += w + gap_x;
    }
    (out, dy + chip_h)
}

fn measure_segmented_inline_width(r: &mut D2DRenderer, options: &[SettingOption]) -> f32 {
    if options.is_empty() {
        return 0.0;
    }
    let mut max_lbl = 0.0f32;
    for opt in options {
        let tr = i18n::translate_ui_text(&opt.label);
        let w = r.measure_single_line_text_width(&tr, 12.0, 600);
        if w > max_lbl {
            max_lbl = w;
        }
    }
    let seg_w = (max_lbl + 22.0).max(58.0);
    seg_w * (options.len() as f32) + 6.0
}

fn field_subtitle_text(field: &SettingField) -> &str {
    field.description.as_deref().map(str::trim).unwrap_or("")
}

fn measure_schema_field_height(r: &mut D2DRenderer, field: &SettingField, cw: f32) -> f32 {
    let inner_w = (cw - 36.0).max(160.0);
    let has_desc = !field_subtitle_text(field).is_empty();
    match &field.control {
        SettingControl::Toggle { .. } => {
            if has_desc {
                50.0
            } else {
                44.0
            }
        }
        SettingControl::Slider { .. } => {
            if has_desc {
                66.0
            } else {
                56.0
            }
        }
        SettingControl::Segmented { options, .. } => {
            if options.is_empty() {
                return if has_desc { 46.0 } else { 40.0 };
            }
            let inline_w = measure_segmented_inline_width(r, options);
            let inline_fits = options.len() <= 3 && inline_w <= (inner_w - 190.0).max(140.0);
            if inline_fits {
                if has_desc {
                    50.0
                } else {
                    46.0
                }
            } else {
                let rows = if options.len() > 6 {
                    (options.len() + 3) / 4
                } else {
                    1
                };
                let tracks_h = (rows as f32) * 34.0 + ((rows - 1) as f32) * 6.0;
                (if has_desc { 42.0 } else { 30.0 }) + tracks_h + 8.0
            }
        }
        SettingControl::Text { multiline, .. } => {
            let box_h = if *multiline { 46.0 } else { 32.0 };
            (if has_desc { 42.0 } else { 29.0 }) + box_h + 8.0
        }
        SettingControl::Secret { .. } => (if has_desc { 42.0 } else { 29.0 }) + 32.0 + 8.0,
        SettingControl::Folder { .. } => (if has_desc { 42.0 } else { 29.0 }) + 32.0 + 8.0,
        SettingControl::Action { .. } => {
            if has_desc {
                50.0
            } else {
                46.0
            }
        }
    }
}

const SCHEMA_FOOTER_H: f32 = 44.0;

fn measure_schema_height(r: &mut D2DRenderer, schema: &SettingsSchema, cw: f32) -> f32 {
    let mut h = 28.0f32; // schema title strip
    for f in &schema.fields {
        h += measure_schema_field_height(r, f, cw);
    }
    for sec in &schema.sections {
        if sec.fields.is_empty() && sec.title.trim().is_empty() {
            continue;
        }
        let has_desc = sec
            .description
            .as_deref()
            .is_some_and(|d| !d.trim().is_empty());
        h += if has_desc { 42.0 } else { 28.0 };
        for f in &sec.fields {
            h += measure_schema_field_height(r, f, cw);
        }
    }
    h + SCHEMA_FOOTER_H
}

fn measure_plugin_detail_height(r: &mut D2DRenderer, info: &PluginDetailInfo, cw: f32) -> f32 {
    let inner_w = (cw - 36.0).max(160.0);
    let hint_lines = estimate_wrapped_lines(r, info.hint, 11.8, 400, inner_w, 3);
    let mut h = 10.0 + (info.rows.len() as f32) * 24.0;
    if hint_lines > 0 {
        h += 4.0 + (hint_lines as f32) * 16.5;
    }
    h + 10.0 + 28.0 + 12.0 // gap + utility button row + bottom pad
}

fn pill_btn_width(r: &mut D2DRenderer, label: &str, min_w: f32, max_w: f32) -> f32 {
    let tr = i18n::translate_ui_text(label);
    (r.measure_single_line_text_width(&tr, 12.0, 600) + 22.0).clamp(min_w, max_w)
}

struct SafeModeBannerText {
    reason_line: String,
    detail_line: String,
}

fn build_safe_mode_banner_text(policy: &SafeModePolicy) -> SafeModeBannerText {
    let reason_line = match policy.reason {
        Some(SafeModeReason::CliFlag) => {
            i18n::translate_ui_text("本次通过 --safe-mode 启动参数进入安全模式").into_owned()
        }
        Some(SafeModeReason::BootCrashLoop {
            unclean_starts,
            window_sec,
        }) => {
            if i18n::active_resolved_language() == i18n::ResolvedLang::En {
                format!(
                    "Detected {unclean_starts} unclean starts within {window_sec}s; Safe Mode activated automatically"
                )
            } else {
                format!("检测到 {window_sec} 秒内连续 {unclean_starts} 次异常启动，已自动进入安全模式")
            }
        }
        None => i18n::translate_ui_text("安全模式已激活").into_owned(),
    };
    let mut bypassed: Vec<String> = Vec::new();
    if policy.bypass_third_party_plugins {
        bypassed.push(i18n::translate_ui_text("第三方插件").into_owned());
    }
    if policy.bypass_custom_shaders {
        bypassed.push(i18n::translate_ui_text("自定义着色器").into_owned());
    }
    if policy.bypass_custom_lyrics_pages {
        bypassed.push(i18n::translate_ui_text("自定义歌词页").into_owned());
    }
    if policy.bypass_native_dsp {
        bypassed.push(i18n::translate_ui_text("原生 DSP").into_owned());
    }
    let sep = if i18n::active_resolved_language() == i18n::ResolvedLang::En {
        ", "
    } else {
        "、"
    };
    let layers = if bypassed.is_empty() {
        i18n::translate_ui_text("第三方扩展").into_owned()
    } else {
        bypassed.join(sep)
    };
    let detail_line = if i18n::active_resolved_language() == i18n::ResolvedLang::En {
        format!(
            "Bypassed: {layers}. All persisted enable switches were preserved without overwriting."
        )
    } else {
        format!("已旁路：{layers}。所有已保存的启用开关均已保留，未被修改或覆盖。")
    };
    SafeModeBannerText {
        reason_line,
        detail_line,
    }
}

enum RegistryRef<'a> {
    Global(&'static PluginRegistry),
    Override(&'a PluginRegistry),
}

impl RegistryRef<'_> {
    fn as_ref(&self) -> &PluginRegistry {
        match self {
            Self::Global(r) => r,
            Self::Override(r) => r,
        }
    }
}

#[derive(Clone, Copy)]
enum PluginLocalOpenKind {
    Dir,
    Config,
    Entry,
}

impl AppUi {
    #[inline]
    pub(in crate::app_ui) fn is_plugins_live_io_allowed(&self) -> bool {
        self.wake_hwnd != 0 && !crate::paths::is_test_sandbox() && !self.plugins_ui.test_only
    }

    fn active_plugin_registry(&self) -> Option<RegistryRef<'_>> {
        if self.plugins_ui.test_only {
            return None;
        }
        if let Some(ref ov) = self.plugins_ui.registry_override {
            return Some(RegistryRef::Override(ov.as_ref()));
        }
        if self.wake_hwnd != 0 && !crate::paths::is_test_sandbox() {
            return Some(RegistryRef::Global(crate::plugins::global_registry()));
        }
        None
    }

    /// Loads installed plugins once when live (never touches host `%APPDATA%` when `wake_hwnd == 0`
    /// or inside a test sandbox).
    pub(in crate::app_ui) fn ensure_plugins_loaded(&mut self) {
        if self.plugins_ui.loaded_once || self.plugins_ui.scanning {
            return;
        }
        if let Some(ov) = self.plugins_ui.registry_override.clone() {
            if !self.plugins_ui.test_only {
                self.plugins_ui.load_from_registry(&ov);
            }
            return;
        }
        if self.is_plugins_live_io_allowed() {
            self.spawn_plugins_reload(false, false);
        }
    }

    /// Spawns a non-blocking plugin scan/snapshot on the tokio blocking pool.
    pub(in crate::app_ui) fn spawn_plugins_reload(&mut self, rescan: bool, announce: bool) {
        if self.plugins_ui.scanning {
            return;
        }
        if let Some(ov) = self.plugins_ui.registry_override.clone() {
            if !self.plugins_ui.test_only {
                if rescan {
                    ov.reload();
                }
                let (plugins, configs, secret_present) = snapshot_registry(&ov);
                self.handle_plugins_reloaded(plugins, configs, secret_present, announce);
            }
            return;
        }
        if !self.is_plugins_live_io_allowed() {
            if announce {
                self.plugins_ui.status_msg = Some(("测试沙箱模式已跳过磁盘扫描".to_string(), false));
                self.plugins_ui.bump_rev();
            }
            return;
        }
        self.plugins_ui.scanning = true;
        self.plugins_ui.bump_rev();
        let tx = self.tx.clone();
        let hwnd = self.wake_hwnd;
        self.rt.spawn(async move {
            let res = tokio::task::spawn_blocking(move || {
                let reg = crate::plugins::global_registry();
                if rescan {
                    reg.reload();
                }
                crate::plugins::bridge::sync_runtime_from_registry();
                snapshot_registry(reg)
            })
            .await;
            if let Ok((plugins, configs, secret_present)) = res {
                let _ = tx.send(AsyncMsg::PluginsReloaded {
                    plugins,
                    configs,
                    secret_present,
                    announce,
                });
                Self::post_ui_wake(hwnd);
            }
        });
    }

    /// Synchronizes the global plugin runtime bridge on a background thread after live registry
    /// mutations (enable/disable, trust, reset-breaker, remove). No-op in offscreen/test sandboxes.
    pub(in crate::app_ui) fn spawn_plugin_runtime_sync(&self) {
        if !self.is_plugins_live_io_allowed() || self.plugins_ui.registry_override.is_some() {
            return;
        }
        let tx = self.tx.clone();
        let hwnd = self.wake_hwnd;
        self.rt.spawn(async move {
            let _ = tokio::task::spawn_blocking(crate::plugins::bridge::sync_runtime_from_registry)
                .await;
            let _ = tx.send(AsyncMsg::PluginRuntimeSynced);
            Self::post_ui_wake(hwnd);
        });
    }

    pub(in crate::app_ui) fn handle_plugins_reloaded(
        &mut self,
        plugins: Vec<PluginSummary>,
        configs: HashMap<String, serde_json::Map<String, serde_json::Value>>,
        secret_present: HashMap<(String, String), bool>,
        announce: bool,
    ) {
        self.plugins_ui.scanning = false;
        let count = plugins.len();
        self.plugins_ui
            .apply_snapshot(plugins, configs, secret_present);
        if announce {
            let msg = format!("已完成重新扫描，共发现 {count} 个插件");
            self.plugins_ui.status_msg = Some((msg.clone(), false));
            self.set_banner(msg, false);
        }
    }

    pub(in crate::app_ui) fn handle_plugin_imported(&mut self, res: Result<PluginSummary, String>) {
        self.plugins_ui.importing = false;
        match res {
            Ok(summary) => {
                self.plugins_ui.url_input.clear();
                if matches!(self.plugins_ui.focused_input, Some(PluginFocusedInput::Url)) {
                    self.plugins_ui.focused_input = None;
                }
                let msg = format!("已导入插件「{}」", summary.name);
                self.plugins_ui.status_msg = Some((msg.clone(), false));
                self.plugins_ui.bump_rev();
                self.set_banner(msg, false);
                self.spawn_plugins_reload(false, false);
            }
            Err(err) => {
                self.plugins_ui.status_msg = Some((err.clone(), true));
                self.plugins_ui.bump_rev();
                self.set_banner(err, true);
            }
        }
    }

    fn set_plugin_feedback(&mut self, msg: String, is_err: bool, banner: bool) {
        self.plugins_ui.status_msg = Some((msg.clone(), is_err));
        self.plugins_ui.bump_rev();
        if banner {
            self.set_banner(msg, is_err);
        }
    }

    /// Commits a buffered `SettingControl::Text` field to local state and `PluginRegistry`.
    pub(in crate::app_ui) fn commit_plugin_text_field(
        &mut self,
        plugin_id: &str,
        key: &str,
        notify: bool,
    ) {
        let Some(draft) = self
            .plugins_ui
            .text_drafts
            .remove(&(plugin_id.to_string(), key.to_string()))
        else {
            return;
        };
        let prev = self
            .plugins_ui
            .configs
            .get(plugin_id)
            .and_then(|m| m.get(key))
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if draft == prev {
            return;
        }
        self.set_plugin_config_string(plugin_id, key, draft, notify);
    }

    pub(in crate::app_ui) fn set_plugin_config_string(
        &mut self,
        plugin_id: &str,
        key: &str,
        value: String,
        notify: bool,
    ) {
        if let Some(reg) = self.active_plugin_registry() {
            if let Err(err) = reg.as_ref().write_config_value(
                plugin_id,
                key,
                serde_json::Value::String(value.clone()),
            ) {
                self.set_plugin_feedback(format!("保存配置失败：{err}"), true, true);
                return;
            }
        }
        self.plugins_ui
            .configs
            .entry(plugin_id.to_string())
            .or_default()
            .insert(key.to_string(), serde_json::Value::String(value));
        self.plugins_ui
            .text_drafts
            .remove(&(plugin_id.to_string(), key.to_string()));
        self.plugins_ui.bump_rev();
        if notify {
            self.set_plugin_feedback("配置已保存".to_string(), false, false);
        }
    }

    fn set_plugin_config_bool(&mut self, plugin_id: &str, key: &str, value: bool) {
        if let Some(reg) = self.active_plugin_registry() {
            if let Err(err) =
                reg.as_ref()
                    .write_config_value(plugin_id, key, serde_json::Value::Bool(value))
            {
                self.set_plugin_feedback(format!("保存配置失败：{err}"), true, true);
                return;
            }
        }
        self.plugins_ui
            .configs
            .entry(plugin_id.to_string())
            .or_default()
            .insert(key.to_string(), serde_json::Value::Bool(value));
        let anim_key = format!("cfg::{plugin_id}::{key}");
        self.plugins_ui
            .set_toggle_target(&anim_key, value, self.settings.reduce_motion);
    }

    fn set_plugin_config_number(&mut self, plugin_id: &str, key: &str, value: f64, persist: bool) {
        let Some(num) = serde_json::Number::from_f64(value) else {
            return;
        };
        if persist {
            if let Some(reg) = self.active_plugin_registry() {
                if let Err(err) = reg.as_ref().write_config_value(
                    plugin_id,
                    key,
                    serde_json::Value::Number(num.clone()),
                ) {
                    self.set_plugin_feedback(format!("保存配置失败：{err}"), true, true);
                    return;
                }
            }
        }
        self.plugins_ui
            .configs
            .entry(plugin_id.to_string())
            .or_default()
            .insert(key.to_string(), serde_json::Value::Number(num));
        self.plugins_ui.bump_rev();
    }

    /// Updates the currently dragged plugin slider from pointer `x` and commits to disk on `commit`.
    pub(in crate::app_ui) fn apply_plugin_slider_drag(&mut self, x: f32, commit: bool) {
        let Some(drag) = self.plugins_ui.active_slider_drag.clone() else {
            return;
        };
        let t = ((x - drag.bar.x) / drag.bar.w.max(1.0)).clamp(0.0, 1.0) as f64;
        let raw = drag.min + t * (drag.max - drag.min);
        let snapped = snap_slider_value(raw, drag.min, drag.max, drag.step);
        self.set_plugin_config_number(&drag.plugin_id, &drag.key, snapped, commit);
    }

    /// Handles `WM_CHAR` input when a plugin URL or schema text/secret input is focused.
    pub(in crate::app_ui) fn handle_plugin_char_input(&mut self, ch: char) -> bool {
        let Some(target) = self.plugins_ui.focused_input.clone() else {
            return false;
        };
        if ch == '\u{1b}' {
            self.plugins_ui.focused_input = None;
            self.plugins_ui.bump_rev();
            return true;
        }
        if ch == '\r' || ch == '\n' {
            match target {
                PluginFocusedInput::Url => {
                    self.execute_action(UiAction::PluginImportUrl);
                }
                PluginFocusedInput::TextField { plugin_id, key } => {
                    self.commit_plugin_text_field(&plugin_id, &key, true);
                    self.plugins_ui.focused_input = None;
                    self.plugins_ui.bump_rev();
                }
                PluginFocusedInput::SecretField { plugin_id, key } => {
                    self.execute_action(UiAction::PluginSaveSecret { id: plugin_id, key });
                }
            }
            return true;
        }
        let (buf, limit) = match target {
            PluginFocusedInput::Url => (&mut self.plugins_ui.url_input, MAX_URL_INPUT_BYTES),
            PluginFocusedInput::TextField { plugin_id, key } => {
                let k = (plugin_id.clone(), key.clone());
                if !self.plugins_ui.text_drafts.contains_key(&k) {
                    let seed = self
                        .plugins_ui
                        .configs
                        .get(&plugin_id)
                        .and_then(|m| m.get(&key))
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    self.plugins_ui.text_drafts.insert(k.clone(), seed);
                }
                (
                    self.plugins_ui.text_drafts.get_mut(&k).expect("seeded"),
                    MAX_FIELD_INPUT_BYTES,
                )
            }
            PluginFocusedInput::SecretField { plugin_id, key } => (
                self.plugins_ui
                    .secret_drafts
                    .entry((plugin_id, key))
                    .or_default(),
                MAX_FIELD_INPUT_BYTES,
            ),
        };
        if ch == '\u{08}' {
            buf.pop();
            self.plugins_ui.bump_rev();
            return true;
        }
        if !ch.is_control() && buf.len() + ch.len_utf8() <= limit {
            buf.push(ch);
            self.plugins_ui.bump_rev();
            return true;
        }
        false
    }

    /// Handles `Ctrl+V` clipboard paste when a plugin URL or schema text/secret input is focused.
    pub(in crate::app_ui) fn handle_plugin_paste_text(&mut self, clean: &str) -> bool {
        let Some(target) = self.plugins_ui.focused_input.clone() else {
            return false;
        };
        let trimmed = clean.trim();
        if trimmed.is_empty() {
            return true;
        }
        let (buf, limit) = match target {
            PluginFocusedInput::Url => (&mut self.plugins_ui.url_input, MAX_URL_INPUT_BYTES),
            PluginFocusedInput::TextField { plugin_id, key } => {
                let k = (plugin_id.clone(), key.clone());
                if !self.plugins_ui.text_drafts.contains_key(&k) {
                    let seed = self
                        .plugins_ui
                        .configs
                        .get(&plugin_id)
                        .and_then(|m| m.get(&key))
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    self.plugins_ui.text_drafts.insert(k.clone(), seed);
                }
                (
                    self.plugins_ui.text_drafts.get_mut(&k).expect("seeded"),
                    MAX_FIELD_INPUT_BYTES,
                )
            }
            PluginFocusedInput::SecretField { plugin_id, key } => (
                self.plugins_ui
                    .secret_drafts
                    .entry((plugin_id, key))
                    .or_default(),
                MAX_FIELD_INPUT_BYTES,
            ),
        };
        if buf.len() + trimmed.len() <= limit {
            buf.push_str(trimmed);
            self.plugins_ui.bump_rev();
        } else {
            let mut remain = limit.saturating_sub(buf.len());
            for ch in trimmed.chars() {
                let n = ch.len_utf8();
                if n > remain {
                    break;
                }
                buf.push(ch);
                remain -= n;
            }
            self.plugins_ui.bump_rev();
        }
        true
    }

    /// Updates `plugins_ui.focused_input` on mouse-down inside the Plugins sub-page.
    /// Commits any edited `TextField` draft when focus moves away.
    pub(in crate::app_ui) fn update_plugin_focus_on_click(&mut self, x: f32, y: f32) -> bool {
        let on_plugins = self.route == PageRoute::Settings
            && self.settings_nav.active_subpage() == Some(SettingsSectionId::Plugins);
        let prev = self.plugins_ui.focused_input.clone();
        let next = if on_plugins {
            self.plugins_ui.hit_test_input(x, y)
        } else {
            None
        };
        if prev != next {
            if let Some(PluginFocusedInput::TextField { plugin_id, key }) = prev {
                self.commit_plugin_text_field(&plugin_id, &key, false);
            }
            if let Some(PluginFocusedInput::TextField {
                ref plugin_id,
                ref key,
            }) = next
            {
                let k = (plugin_id.clone(), key.clone());
                if !self.plugins_ui.text_drafts.contains_key(&k) {
                    let seed = self
                        .plugins_ui
                        .configs
                        .get(plugin_id)
                        .and_then(|m| m.get(key))
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    self.plugins_ui.text_drafts.insert(k, seed);
                }
            }
            self.plugins_ui.focused_input = next;
            self.plugins_ui.bump_rev();
            true
        } else {
            false
        }
    }

    fn open_plugin_local_target(&mut self, id: &str, kind: PluginLocalOpenKind) {
        if !self.is_plugins_live_io_allowed() {
            self.set_plugin_feedback(
                "测试沙箱模式已禁用打开本地插件文件".to_string(),
                false,
                false,
            );
            return;
        }
        let plugins_root = self
            .plugins_ui
            .registry_override
            .as_ref()
            .map(|r| r.plugins_dir().to_path_buf())
            .unwrap_or_else(|| crate::plugins::global_registry().plugins_dir().to_path_buf());
        let summary_opt = self.plugins_ui.plugins.iter().find(|p| p.id == id).cloned();
        let Some(summary) = summary_opt else {
            self.set_plugin_feedback("未找到对应插件".to_string(), true, false);
            return;
        };
        let target_path = match kind {
            PluginLocalOpenKind::Dir => summary.dir.clone(),
            PluginLocalOpenKind::Config => {
                if crate::plugins::PluginId::parse(id).is_err() {
                    self.set_plugin_feedback("插件 ID 无效，无法打开配置".to_string(), true, false);
                    return;
                }
                let cfg_dir = crate::paths::plugin_configs_dir();
                let cfg_path = cfg_dir.join(format!("{id}.json"));
                if !cfg_path.exists() {
                    let _ = std::fs::create_dir_all(&cfg_dir);
                    if let Ok(map) = self
                        .plugins_ui
                        .configs
                        .get(id)
                        .cloned()
                        .map(serde_json::Value::Object)
                        .map(|v| serde_json::to_vec_pretty(&v))
                        .unwrap_or_else(|| Ok(b"{}\n".to_vec()))
                    {
                        let _ = std::fs::write(&cfg_path, map);
                    }
                }
                cfg_path
            }
            PluginLocalOpenKind::Entry => {
                let rel = summary
                    .manifest
                    .as_ref()
                    .and_then(|m| m.entry.as_deref())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("plugin.json");
                let rel_path = Path::new(rel);
                if rel_path.is_absolute()
                    || rel_path.components().any(|c| {
                        matches!(
                            c,
                            std::path::Component::ParentDir
                                | std::path::Component::RootDir
                                | std::path::Component::Prefix(_)
                        )
                    })
                {
                    self.set_plugin_feedback("插件入口路径不安全，已拒绝打开".to_string(), true, false);
                    return;
                }
                let candidate = summary.dir.join(rel_path);
                if candidate.is_file() {
                    candidate
                } else {
                    summary.dir.join("plugin.json")
                }
            }
        };
        if !matches!(kind, PluginLocalOpenKind::Config) {
            if let Ok(meta) = std::fs::symlink_metadata(&target_path) {
                if crate::plugins::discovery::is_reparse_point(&meta) {
                    self.set_plugin_feedback("拒绝打开符号链接或目录联接".to_string(), true, false);
                    return;
                }
            }
            let Ok(canon_root) = std::fs::canonicalize(&plugins_root) else {
                self.set_plugin_feedback("插件根目录不可访问".to_string(), true, false);
                return;
            };
            let Ok(canon_target) = std::fs::canonicalize(&target_path) else {
                self.set_plugin_feedback("目标文件不存在".to_string(), true, false);
                return;
            };
            if !canon_target.starts_with(&canon_root) {
                self.set_plugin_feedback("目标路径超出插件目录边界，已拒绝打开".to_string(), true, false);
                return;
            }
        }
        self.rt.spawn(async move {
            let _ = tokio::task::spawn_blocking(move || {
                let s = target_path.to_string_lossy().to_string();
                open_external_browser(&s);
            })
            .await;
        });
    }

    pub(in crate::app_ui) fn execute_plugin_action(&mut self, action: UiAction) {
        match action {
            UiAction::PluginFocusInput(target) => {
                self.search_focused = false;
                self.token_box_focused = false;
                self.custom_source_ui.url_focused = false;
                if let PluginFocusedInput::TextField {
                    ref plugin_id,
                    ref key,
                } = target
                {
                    let k = (plugin_id.clone(), key.clone());
                    if !self.plugins_ui.text_drafts.contains_key(&k) {
                        let seed = self
                            .plugins_ui
                            .configs
                            .get(plugin_id)
                            .and_then(|m| m.get(key))
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        self.plugins_ui.text_drafts.insert(k, seed);
                    }
                }
                self.plugins_ui.focused_input = Some(target);
                self.plugins_ui.bump_rev();
            }
            UiAction::PluginImportUrl => {
                let url = self.plugins_ui.url_input.trim().to_string();
                if url.is_empty() {
                    self.set_plugin_feedback(
                        "请先输入插件 .js / .amtheme.json / plugin.json 链接".to_string(),
                        true,
                        false,
                    );
                    return;
                }
                if self.wake_hwnd == 0 || crate::paths::is_test_sandbox() || self.plugins_ui.test_only
                {
                    self.set_plugin_feedback(
                        "测试沙箱模式已禁用在线导入".to_string(),
                        true,
                        false,
                    );
                    return;
                }
                if self.plugins_ui.importing {
                    return;
                }
                self.plugins_ui.importing = true;
                self.plugins_ui.status_msg = None;
                self.plugins_ui.bump_rev();
                let tx = self.tx.clone();
                let hwnd = self.wake_hwnd;
                self.rt.spawn(async move {
                    let res = tokio::task::spawn_blocking(move || {
                        crate::plugins::global_registry().import_from_url(&url)
                    })
                    .await
                    .map_err(|e| format!("导入线程失败：{e}"))
                    .and_then(|r| r);
                    let _ = tx.send(AsyncMsg::PluginImported(res));
                    Self::post_ui_wake(hwnd);
                });
            }
            UiAction::PluginImportFile => {
                if self.wake_hwnd == 0 || crate::paths::is_test_sandbox() || self.plugins_ui.test_only
                {
                    self.set_plugin_feedback(
                        "测试沙箱模式已禁用本地文件导入".to_string(),
                        true,
                        false,
                    );
                    return;
                }
                if !self.plugins_ui.importing
                    && FILE_DIALOG_OPEN
                        .compare_exchange(
                            false,
                            true,
                            std::sync::atomic::Ordering::AcqRel,
                            std::sync::atomic::Ordering::Acquire,
                        )
                        .is_ok()
                {
                    let tx = self.tx.clone();
                    let hwnd = self.wake_hwnd;
                    self.rt.spawn(async move {
                        let picked = tokio::task::spawn_blocking(pick_plugin_file_dialog)
                            .await
                            .ok()
                            .flatten();
                        FILE_DIALOG_OPEN.store(false, std::sync::atomic::Ordering::Release);
                        if let Some(path) = picked {
                            let res = tokio::task::spawn_blocking(move || {
                                crate::plugins::global_registry().import_local_path(&path)
                            })
                            .await
                            .map_err(|e| format!("导入线程失败：{e}"))
                            .and_then(|r| r);
                            let _ = tx.send(AsyncMsg::PluginImported(res));
                            Self::post_ui_wake(hwnd);
                        }
                    });
                }
            }
            UiAction::PluginImportFolder => {
                if self.wake_hwnd == 0 || crate::paths::is_test_sandbox() || self.plugins_ui.test_only
                {
                    self.set_plugin_feedback(
                        "测试沙箱模式已禁用本地目录导入".to_string(),
                        true,
                        false,
                    );
                    return;
                }
                if !self.plugins_ui.importing
                    && FILE_DIALOG_OPEN
                        .compare_exchange(
                            false,
                            true,
                            std::sync::atomic::Ordering::AcqRel,
                            std::sync::atomic::Ordering::Acquire,
                        )
                        .is_ok()
                {
                    let tx = self.tx.clone();
                    let hwnd = self.wake_hwnd;
                    self.rt.spawn(async move {
                        let picked = tokio::task::spawn_blocking(|| {
                            let _com = StaComGuard::init();
                            pick_local_folder_dialog()
                        })
                        .await
                        .ok()
                        .flatten();
                        FILE_DIALOG_OPEN.store(false, std::sync::atomic::Ordering::Release);
                        if let Some(path) = picked {
                            let res = tokio::task::spawn_blocking(move || {
                                crate::plugins::global_registry().import_local_path(&path)
                            })
                            .await
                            .map_err(|e| format!("导入线程失败：{e}"))
                            .and_then(|r| r);
                            let _ = tx.send(AsyncMsg::PluginImported(res));
                            Self::post_ui_wake(hwnd);
                        }
                    });
                }
            }
            UiAction::PluginRescan => {
                self.spawn_plugins_reload(true, true);
            }
            UiAction::PluginOpenDir => {
                if self.wake_hwnd == 0 || crate::paths::is_test_sandbox() {
                    self.set_plugin_feedback(
                        "测试沙箱模式已禁用打开插件目录".to_string(),
                        false,
                        false,
                    );
                    return;
                }
                let dir = self
                    .plugins_ui
                    .registry_override
                    .as_ref()
                    .map(|r| r.plugins_dir().to_path_buf())
                    .unwrap_or_else(|| crate::plugins::global_registry().plugins_dir().to_path_buf());
                self.rt.spawn(async move {
                    let _ = tokio::task::spawn_blocking(move || {
                        let _ = std::fs::create_dir_all(&dir);
                        let target = dir.to_string_lossy().to_string();
                        open_external_browser(&target);
                    })
                    .await;
                });
            }
            UiAction::PluginOpenItemDir(id) => {
                self.open_plugin_local_target(&id, PluginLocalOpenKind::Dir);
            }
            UiAction::PluginOpenConfigFile(id) => {
                self.open_plugin_local_target(&id, PluginLocalOpenKind::Config);
            }
            UiAction::PluginOpenEntryFile(id) => {
                self.open_plugin_local_target(&id, PluginLocalOpenKind::Entry);
            }
            UiAction::PluginSetEnabled { id, enabled } => {
                if let Some(reg) = self.active_plugin_registry() {
                    if let Err(err) = reg.as_ref().set_enabled(&id, enabled) {
                        self.set_plugin_feedback(err, true, true);
                        return;
                    }
                    if let Some(updated) = reg.as_ref().get(&id) {
                        if let Some(slot) = self.plugins_ui.plugins.iter_mut().find(|p| p.id == id) {
                            *slot = updated;
                        }
                    }
                } else if let Some(slot) = self.plugins_ui.plugins.iter_mut().find(|p| p.id == id) {
                    slot.enabled = enabled;
                    if !matches!(
                        slot.status,
                        PluginRuntimeStatus::InvalidManifest { .. }
                            | PluginRuntimeStatus::BypassedSafeMode
                    ) {
                        slot.status = if !enabled {
                            PluginRuntimeStatus::Disabled
                        } else if slot.requires_trust && !slot.trusted {
                            PluginRuntimeStatus::AwaitingTrust
                        } else {
                            PluginRuntimeStatus::Ready
                        };
                    }
                }
                let en_key = format!("en::{id}");
                self.plugins_ui
                    .set_toggle_target(&en_key, enabled, self.settings.reduce_motion);
                self.spawn_plugin_runtime_sync();
                self.set_plugin_feedback(
                    if enabled {
                        "已启用插件".to_string()
                    } else {
                        "已停用插件".to_string()
                    },
                    false,
                    false,
                );
            }
            UiAction::PluginToggleExpand(id) => {
                if !self.plugins_ui.expanded_ids.remove(&id) {
                    self.plugins_ui.expanded_ids.insert(id);
                }
                self.plugins_ui.bump_rev();
            }
            UiAction::PluginTrust(id) => {
                let fp = self
                    .plugins_ui
                    .plugins
                    .iter()
                    .find(|p| p.id == id)
                    .map(compute_trust_fingerprint)
                    .unwrap_or_else(|| format!("manifest-v1:{id}"));
                if let Some(reg) = self.active_plugin_registry() {
                    if let Err(err) = reg.as_ref().mark_trusted(&id, &fp) {
                        self.set_plugin_feedback(err, true, true);
                        return;
                    }
                    if let Some(updated) = reg.as_ref().get(&id) {
                        if let Some(slot) = self.plugins_ui.plugins.iter_mut().find(|p| p.id == id) {
                            *slot = updated;
                        }
                    }
                } else if let Some(slot) = self.plugins_ui.plugins.iter_mut().find(|p| p.id == id) {
                    slot.trusted = true;
                    if matches!(slot.status, PluginRuntimeStatus::AwaitingTrust) && slot.enabled {
                        slot.status = PluginRuntimeStatus::Ready;
                    }
                }
                self.spawn_plugin_runtime_sync();
                self.set_plugin_feedback("已信任此插件".to_string(), false, true);
            }
            UiAction::PluginResetBreaker(id) => {
                if let Some(reg) = self.active_plugin_registry() {
                    reg.as_ref().reset_circuit_breaker(&id);
                    if let Some(updated) = reg.as_ref().get(&id) {
                        if let Some(slot) = self.plugins_ui.plugins.iter_mut().find(|p| p.id == id) {
                            *slot = updated;
                        }
                    }
                } else if let Some(slot) = self.plugins_ui.plugins.iter_mut().find(|p| p.id == id) {
                    if matches!(slot.status, PluginRuntimeStatus::Tripped { .. }) {
                        slot.status = if slot.enabled {
                            PluginRuntimeStatus::Ready
                        } else {
                            PluginRuntimeStatus::Disabled
                        };
                    }
                }
                self.spawn_plugin_runtime_sync();
                self.set_plugin_feedback("已重置插件熔断状态".to_string(), false, true);
            }
            UiAction::PluginReloadOne(id) => {
                if let Some(ov) = self.plugins_ui.registry_override.clone() {
                    if !self.plugins_ui.test_only {
                        ov.reload();
                        let (plugins, configs, secret_present) = snapshot_registry(&ov);
                        self.handle_plugins_reloaded(plugins, configs, secret_present, false);
                    }
                } else if self.is_plugins_live_io_allowed() {
                    self.spawn_plugins_reload(true, false);
                }
                let name = self
                    .plugins_ui
                    .plugins
                    .iter()
                    .find(|p| p.id == id)
                    .map(|p| p.name.clone())
                    .unwrap_or(id);
                self.set_plugin_feedback(format!("已重载插件「{name}」"), false, false);
            }
            UiAction::PluginRemove(id) => {
                if let Some(reg) = self.active_plugin_registry() {
                    if let Err(err) = reg.as_ref().remove_plugin(&id) {
                        self.set_plugin_feedback(format!("移除插件失败：{err}"), true, true);
                        return;
                    }
                }
                self.plugins_ui.plugins.retain(|p| p.id != id);
                self.plugins_ui.configs.remove(&id);
                self.plugins_ui.expanded_ids.remove(&id);
                self.plugins_ui.secret_present.retain(|(pid, _), _| pid != &id);
                self.plugins_ui.text_drafts.retain(|(pid, _), _| pid != &id);
                self.plugins_ui.secret_drafts.retain(|(pid, _), _| pid != &id);
                let en_key = format!("en::{id}");
                self.plugins_ui.toggle_anims.remove(&en_key);
                self.plugins_ui.toggle_targets.remove(&en_key);
                let cfg_prefix = format!("cfg::{id}::");
                self.plugins_ui
                    .toggle_anims
                    .retain(|k, _| !k.starts_with(&cfg_prefix));
                self.plugins_ui
                    .toggle_targets
                    .retain(|k, _| !k.starts_with(&cfg_prefix));
                self.spawn_plugin_runtime_sync();
                self.set_plugin_feedback("已移除插件".to_string(), false, true);
            }
            UiAction::PluginSetConfigBool { id, key, value } => {
                self.set_plugin_config_bool(&id, &key, value);
            }
            UiAction::PluginSetConfigNumber { id, key, value } => {
                self.set_plugin_config_number(&id, &key, value, true);
            }
            UiAction::PluginScrubSlider {
                id,
                key,
                bar,
                min,
                max,
                step,
            } => {
                self.plugins_ui.active_slider_drag = Some(PluginSliderDrag {
                    plugin_id: id,
                    key,
                    bar,
                    min,
                    max,
                    step,
                });
                let mx = self.mouse_pos.0;
                self.apply_plugin_slider_drag(mx, true);
                self.plugins_ui.active_slider_drag = None;
            }
            UiAction::PluginSetConfigString { id, key, value } => {
                self.set_plugin_config_string(&id, &key, value, false);
            }
            UiAction::PluginSaveSecret { id, key } => {
                let draft = self
                    .plugins_ui
                    .secret_drafts
                    .get(&(id.clone(), key.clone()))
                    .cloned()
                    .unwrap_or_default();
                if draft.trim().is_empty() {
                    self.set_plugin_feedback("请先输入密钥内容".to_string(), true, false);
                    return;
                }
                if let Some(reg) = self.active_plugin_registry() {
                    if let Err(err) = reg.as_ref().set_secret(&id, &key, draft.trim()) {
                        self.set_plugin_feedback(format!("保存密钥失败：{err}"), true, true);
                        return;
                    }
                }
                self.plugins_ui
                    .secret_drafts
                    .remove(&(id.clone(), key.clone()));
                self.plugins_ui
                    .secret_present
                    .insert((id.clone(), key.clone()), true);
                if matches!(
                    self.plugins_ui.focused_input,
                    Some(PluginFocusedInput::SecretField {
                        ref plugin_id,
                        key: ref fk,
                    }) if plugin_id == &id && fk == &key
                ) {
                    self.plugins_ui.focused_input = None;
                }
                self.set_plugin_feedback("密钥已加密保存".to_string(), false, true);
            }
            UiAction::PluginDeleteSecret { id, key } => {
                if let Some(reg) = self.active_plugin_registry() {
                    if let Err(err) = reg.as_ref().delete_secret(&id, &key) {
                        self.set_plugin_feedback(format!("清除密钥失败：{err}"), true, true);
                        return;
                    }
                }
                self.plugins_ui
                    .secret_drafts
                    .remove(&(id.clone(), key.clone()));
                self.plugins_ui
                    .secret_present
                    .insert((id.clone(), key.clone()), false);
                self.set_plugin_feedback("已清除已保存的密钥".to_string(), false, false);
            }
            UiAction::PluginPickFolderField { id, key } => {
                if self.wake_hwnd == 0 || crate::paths::is_test_sandbox() || self.plugins_ui.test_only
                {
                    self.set_plugin_feedback(
                        "测试沙箱模式已禁用目录选择器".to_string(),
                        false,
                        false,
                    );
                    return;
                }
                if FILE_DIALOG_OPEN
                    .compare_exchange(
                        false,
                        true,
                        std::sync::atomic::Ordering::AcqRel,
                        std::sync::atomic::Ordering::Acquire,
                    )
                    .is_ok()
                {
                    let tx = self.tx.clone();
                    let hwnd = self.wake_hwnd;
                    self.rt.spawn(async move {
                        let picked = tokio::task::spawn_blocking(|| {
                            let _com = StaComGuard::init();
                            pick_local_folder_dialog()
                        })
                        .await
                        .ok()
                        .flatten();
                        FILE_DIALOG_OPEN.store(false, std::sync::atomic::Ordering::Release);
                        if let Some(path) = picked {
                            let _ = tx.send(AsyncMsg::PluginFolderFieldPicked { id, key, path });
                            Self::post_ui_wake(hwnd);
                        }
                    });
                }
            }
            UiAction::PluginClearFolderField { id, key } => {
                self.set_plugin_config_string(&id, &key, String::new(), false);
                self.set_plugin_feedback("已清除目录路径".to_string(), false, false);
            }
            UiAction::PluginInvokeSchemaAction { id, key, label } => {
                self.plugins_ui.next_action_seq = self.plugins_ui.next_action_seq.wrapping_add(1);
                let seq = self.plugins_ui.next_action_seq;
                self.plugins_ui.pending_actions.push(PluginPendingAction {
                    plugin_id: id.clone(),
                    key: key.clone(),
                    label: label.clone(),
                    seq,
                });
                if self.plugins_ui.pending_actions.len() > 64 {
                    let drop_n = self.plugins_ui.pending_actions.len() - 64;
                    self.plugins_ui.pending_actions.drain(..drop_n);
                }
                if self.is_plugins_live_io_allowed() && self.plugins_ui.registry_override.is_none()
                {
                    crate::plugins::bridge::invoke_settings_action_async(
                        self.rt.handle(),
                        id,
                        key,
                        self.tx.clone(),
                        self.wake_hwnd,
                    );
                }
                self.set_plugin_feedback(format!("已触发操作「{label}」"), false, false);
            }
            UiAction::PluginSchemaAction { plugin_id, key } => {
                if self.is_plugins_live_io_allowed() && self.plugins_ui.registry_override.is_none()
                {
                    crate::plugins::bridge::invoke_settings_action_async(
                        self.rt.handle(),
                        plugin_id,
                        key,
                        self.tx.clone(),
                        self.wake_hwnd,
                    );
                }
            }
            UiAction::PluginInvokeMenuAction {
                plugin_id,
                action_id,
                target,
                payload_json,
            } => {
                self.context_menu = None;
                if self.wake_hwnd != 0 && crate::plugins::bridge::has_extension_hooks() {
                    let payload = serde_json::from_str::<serde_json::Value>(&payload_json)
                        .unwrap_or(serde_json::Value::Null);
                    crate::plugins::bridge::invoke_menu_action_async(
                        self.rt.handle(),
                        plugin_id,
                        action_id,
                        target,
                        payload,
                        self.tx.clone(),
                        self.wake_hwnd,
                    );
                }
            }
            UiAction::SelectPluginBackend(backend_id) => {
                self.switch_plugin_backend(backend_id);
            }
            UiAction::LayoutOpenFile => {
                if !self.is_plugins_live_io_allowed() {
                    self.set_plugin_feedback(
                        "测试沙箱模式已禁用打开 layout.json".to_string(),
                        false,
                        false,
                    );
                    return;
                }
                let path = self
                    .ui_layout
                    .path()
                    .map(Path::to_path_buf)
                    .unwrap_or_else(crate::paths::ui_layout_path);
                if let Err(err) =
                    crate::plugins::ui_layout::write_default_layout_template(&path, false)
                {
                    self.set_plugin_feedback(err, true, true);
                    return;
                }
                if self.ui_layout.path().is_none() {
                    let sm = self.plugins_ui.effective_safe_mode().bypass_third_party_plugins;
                    self.ui_layout.attach_file(path.clone(), sm, true, self.wake_hwnd);
                }
                self.rt.spawn(async move {
                    let _ = tokio::task::spawn_blocking(move || {
                        let s = path.to_string_lossy().to_string();
                        open_external_browser(&s);
                    })
                    .await;
                });
                self.set_plugin_feedback("已打开 layout.json，保存后自动热重载".to_string(), false, false);
            }
            UiAction::LayoutReload => {
                let sm = self.plugins_ui.effective_safe_mode().bypass_third_party_plugins;
                if self.ui_layout.path().is_none() && self.is_plugins_live_io_allowed() {
                    self.ui_layout.attach_file(
                        crate::paths::ui_layout_path(),
                        sm,
                        true,
                        self.wake_hwnd,
                    );
                } else {
                    let _ = self.ui_layout.reload_now(sm);
                }
                self.plugins_ui.bump_rev();
                self.backdrop_fp.valid = false;
                let (msg, is_err) = match &self.ui_layout.active(sm).source {
                    crate::plugins::ui_layout::LayoutSource::Default => {
                        ("当前使用内置默认布局（未找到 layout.json）".to_string(), false)
                    }
                    crate::plugins::ui_layout::LayoutSource::Custom => {
                        let wc = self.ui_layout.active(sm).warnings.len();
                        if wc > 0 {
                            (format!("已重载 layout.json（含 {wc} 条警告）"), false)
                        } else {
                            ("已重载 layout.json".to_string(), false)
                        }
                    }
                    crate::plugins::ui_layout::LayoutSource::SafeModeFallback => {
                        ("安全模式已激活，已临时回退至默认布局".to_string(), false)
                    }
                    crate::plugins::ui_layout::LayoutSource::ErrorFallback(err) => {
                        (err.clone(), true)
                    }
                };
                self.set_plugin_feedback(msg, is_err, is_err);
            }
            UiAction::LayoutResetDefault => {
                let sm = self.plugins_ui.effective_safe_mode().bypass_third_party_plugins;
                if let Some(path) = self.ui_layout.path().map(Path::to_path_buf) {
                    if self.is_plugins_live_io_allowed()
                        || crate::plugins::secret_store::ensure_not_prod_appdata_in_sandbox(&path)
                            .is_ok()
                    {
                        if path.exists() {
                            if let Err(err) = std::fs::remove_file(&path) {
                                self.set_plugin_feedback(
                                    format!("移除 layout.json 失败: {err}"),
                                    true,
                                    true,
                                );
                                return;
                            }
                        }
                        self.ui_layout.reset_in_memory();
                        let _ = self.ui_layout.reload_now(sm);
                    } else {
                        self.ui_layout.reset_in_memory();
                    }
                } else {
                    self.ui_layout.reset_in_memory();
                }
                self.plugins_ui.bump_rev();
                self.backdrop_fp.valid = false;
                self.set_plugin_feedback("已恢复界面槽位默认布局".to_string(), false, false);
            }
            _ => {}
        }
    }

    /// Renders a string-keyed iOS toggle switch backed exclusively by `PluginsUiState::toggle_anims`.
    #[allow(clippy::too_many_arguments)]
    fn draw_plugin_toggle_switch(
        &mut self,
        r: &mut D2DRenderer,
        sw: RectF,
        hit_rect: RectF,
        anim_key: &str,
        is_on: bool,
        disabled: bool,
        hovered: bool,
        action: Option<UiAction>,
    ) {
        #[cfg(test)]
        assert!(
            self.plugins_ui
                .seen_toggle_keys_this_frame
                .insert(anim_key.to_string()),
            "Duplicate plugin toggle key '{anim_key}' drawn twice in one frame!"
        );

        let tgt = if is_on { 1.0f32 } else { 0.0f32 };
        self.plugins_ui
            .toggle_targets
            .insert(anim_key.to_string(), tgt);
        let pos = if self.settings.reduce_motion {
            self.plugins_ui
                .toggle_anims
                .insert(anim_key.to_string(), tgt);
            tgt
        } else {
            let entry = self
                .plugins_ui
                .toggle_anims
                .entry(anim_key.to_string())
                .or_insert(tgt);
            let cur = *entry;
            if (cur - tgt).abs() > TOGGLE_SETTLE_EPS {
                self.has_settling_toggle = true;
            }
            cur
        };

        let is_light = Theme::is_light();
        let off_col = if is_light {
            if hovered && !disabled {
                Color::rgba(120, 120, 128, 0.32)
            } else {
                Color::rgba(120, 120, 128, 0.22)
            }
        } else if hovered && !disabled {
            Color::rgba(134, 134, 142, 0.44)
        } else {
            Color::rgba(120, 120, 128, 0.36)
        };
        let on_col = Color::rgb(52, 199, 89);
        let mut track_col = off_col.lerp(on_col, pos);
        let alpha_mul = if disabled { 0.44 } else { 1.0 };
        track_col = track_col.with_alpha(track_col.a * alpha_mul);
        r.fill_rounded_rect(sw, sw.h * 0.5, track_col);

        let knob_r = 11.5f32;
        let knob_x = sw.x + 14.0 + pos * (sw.w - 28.0);
        let knob_y = sw.center_y();
        if r.surface_style() != UiSurfaceStyle::FrostedGlass && !disabled {
            r.fill_circle(
                knob_x,
                knob_y + 1.0,
                knob_r + 0.3,
                Color::rgba(0, 0, 0, if is_light { 0.07 } else { 0.24 }),
            );
        }
        r.fill_circle(
            knob_x,
            knob_y,
            knob_r,
            Color::rgba(255, 255, 255, if disabled { 0.72 } else { 1.0 }),
        );

        if !disabled {
            if let Some(act) = action {
                self.hit_regions.push(HitRegion {
                    rect: hit_rect,
                    action: act,
                });
            }
        }
    }

    /// Renders a dynamic-length segmented capsule track matching Settings' iPadOS segmented style.
    #[allow(clippy::too_many_arguments)]
    fn draw_plugin_segmented_track(
        &mut self,
        r: &mut D2DRenderer,
        rect: RectF,
        plugin_id: &str,
        key: &str,
        anim_key: &str,
        options: &[SettingOption],
        selected_value: &str,
        font_size: f32,
    ) {
        if options.is_empty() {
            return;
        }
        let is_light = Theme::is_light();
        let outer_rad = rect.h * 0.5;
        let track_fill = if is_light {
            Color::rgba(238, 242, 247, 0.92)
        } else {
            Color::rgba(255, 255, 255, 0.08)
        };
        let track_border = if is_light {
            Color::rgba(148, 163, 184, 0.28)
        } else {
            Color::rgba(255, 255, 255, 0.12)
        };
        r.fill_rounded_rect(rect, outer_rad, track_fill);
        r.stroke_rounded_rect(rect, outer_rad, track_border, 1.0);

        let pad = 3.0f32;
        let n = options.len();
        let seg_w = ((rect.w - pad * 2.0) / (n as f32)).max(16.0);
        let seg_h = (rect.h - pad * 2.0).max(16.0);
        let pill_rad = seg_h * 0.5;
        let sel_idx = options.iter().position(|o| o.value == selected_value);
        let top_guard = self.settings_top_guard_y();

        let mut hov_alphas = vec![0.0f32; n];
        for (i, opt) in options.iter().enumerate() {
            let sr = RectF::new(rect.x + pad + (i as f32) * seg_w, rect.y + pad, seg_w, seg_h);
            let sel = sel_idx == Some(i);
            let hov = self.mouse_pos.1 >= top_guard
                && sr.contains(self.mouse_pos.0, self.mouse_pos.1);
            let hk = fnv1a_hover_key("plugin_seg", anim_key)
                ^ fnv1a_hover_key("opt", &opt.value).rotate_left((i as u32) * 3 + 1);
            let ht = self.eval_hover_alpha(hk, !sel && hov);
            hov_alphas[i] = ht;
            if !sel && ht > 0.005 {
                let hf = if is_light {
                    Color::rgba(15, 23, 42, 0.055 * ht)
                } else {
                    Color::rgba(255, 255, 255, 0.065 * ht)
                };
                r.fill_rounded_rect(sr, pill_rad, hf);
            }
        }

        if let Some(idx) = sel_idx {
            let tgt = idx as f32;
            self.plugins_ui.seg_targets.insert(anim_key.to_string(), tgt);
            let anim_pos = if self.settings.reduce_motion {
                self.plugins_ui.seg_anims.insert(anim_key.to_string(), tgt);
                tgt
            } else {
                let cur = *self
                    .plugins_ui
                    .seg_anims
                    .entry(anim_key.to_string())
                    .or_insert(tgt);
                if (cur - tgt).abs() > TOGGLE_SETTLE_EPS {
                    self.has_settling_toggle = true;
                }
                cur
            };
            let clamped = anim_pos.clamp(0.0, (n.saturating_sub(1)) as f32);
            let thumb = RectF::new(rect.x + pad + clamped * seg_w, rect.y + pad, seg_w, seg_h);
            if is_light {
                if r.surface_style() != UiSurfaceStyle::FrostedGlass {
                    r.fill_rounded_rect(
                        RectF::new(thumb.x, thumb.y + 1.0, thumb.w, thumb.h),
                        pill_rad,
                        Color::rgba(15, 23, 42, 0.05),
                    );
                }
                r.fill_rounded_rect(thumb, pill_rad, Color::rgb(255, 255, 255));
                r.stroke_rounded_rect(thumb, pill_rad, Color::rgba(15, 23, 42, 0.07), 1.0);
            } else {
                r.fill_rounded_rect(thumb, pill_rad, Color::rgba(255, 255, 255, 0.18));
                r.stroke_rounded_rect(thumb, pill_rad, Color::rgba(255, 255, 255, 0.22), 1.0);
            }
        } else {
            self.plugins_ui.seg_targets.remove(anim_key);
            self.plugins_ui.seg_anims.remove(anim_key);
        }

        let active_fg = if is_light {
            Color::rgb(15, 23, 42)
        } else {
            Color::rgb(255, 255, 255)
        };
        let inactive_fg = if is_light {
            Color::rgb(82, 96, 116)
        } else {
            Color::rgba(255, 255, 255, 0.68)
        };
        for (i, opt) in options.iter().enumerate() {
            let sr = RectF::new(rect.x + pad + (i as f32) * seg_w, rect.y + pad, seg_w, seg_h);
            let sel = sel_idx == Some(i);
            let fg = if sel {
                active_fg
            } else {
                inactive_fg.lerp(active_fg, hov_alphas[i])
            };
            r.draw_text(
                &opt.label,
                sr.inset(5.0, 0.0),
                font_size,
                if sel { 600 } else { 500 },
                fg,
                TextAlign::Center,
                true,
                false,
            );
            self.hit_regions.push(HitRegion {
                rect: sr,
                action: UiAction::PluginSetConfigString {
                    id: plugin_id.to_string(),
                    key: key.to_string(),
                    value: opt.value.clone(),
                },
            });
        }
    }

    fn draw_soft_tinted_pill_btn(
        &mut self,
        r: &mut D2DRenderer,
        rect: RectF,
        label: &str,
        tint: Color,
        fg: Color,
        action: UiAction,
    ) {
        let hov = self.mouse_pos.1 >= self.settings_top_guard_y()
            && rect.contains(self.mouse_pos.0, self.mouse_pos.1);
        let key = fnv1a_hover_key("plugin_soft_pill", label)
            ^ (((rect.x.round() as i32 as u64) & 0xFFFF) << 16)
            ^ (((rect.y + self.scroll_y).round() as i32 as u64) & 0xFFFF);
        let ht = self.eval_hover_alpha(key, hov);
        let pressed = hov && self.mouse_down;
        let is_light = Theme::is_light();
        let bg_a = if pressed {
            0.28
        } else if is_light {
            0.13 + 0.08 * ht
        } else {
            0.18 + 0.08 * ht
        };
        r.fill_rounded_rect(rect, 8.5, tint.with_alpha(bg_a));
        r.stroke_rounded_rect(rect, 8.5, tint.with_alpha(if is_light { 0.34 } else { 0.40 }), 0.9);
        r.draw_text(
            label,
            rect.inset(4.0, 0.0),
            12.0,
            600,
            fg,
            TextAlign::Center,
            true,
            false,
        );
        self.hit_regions.push(HitRegion { rect, action });
    }

    fn draw_schema_field(
        &mut self,
        r: &mut D2DRenderer,
        plugin_id: &str,
        field: &SettingField,
        cx: f32,
        py: f32,
        cw: f32,
        row_h: f32,
        view_h: f32,
    ) {
        if py + row_h < -60.0 || py > view_h + 60.0 {
            return;
        }
        let is_light = Theme::is_light();
        let accent = plugin_primary_btn_accent(is_light);
        let inner_x = cx + 18.0;
        let inner_w = (cw - 36.0).max(160.0);
        let desc = field_subtitle_text(field);
        let has_desc = !desc.is_empty();
        let desc_col = if is_light {
            Theme::text_secondary()
        } else {
            Color::rgba(255, 255, 255, 0.52)
        };
        let input_bg = if is_light {
            Color::rgba(118, 118, 128, 0.095)
        } else {
            Color::rgba(255, 255, 255, 0.065)
        };

        match &field.control {
            SettingControl::Toggle { default } => {
                let row_r = RectF::new(cx, py, cw, row_h);
                let hov = self.mouse_pos.1 >= self.settings_top_guard_y()
                    && row_r.contains(self.mouse_pos.0, self.mouse_pos.1);
                if hov {
                    r.fill_rounded_rect(
                        RectF::new(cx + 6.0, py + 3.0, cw - 12.0, row_h - 6.0),
                        10.0,
                        Theme::row_hover(),
                    );
                }
                let text_w = (inner_w - TOGGLE_W - 14.0).max(80.0);
                if has_desc {
                    r.draw_text(
                        &field.label,
                        RectF::new(inner_x, py + 6.0, text_w, 19.0),
                        13.6,
                        500,
                        Theme::text_primary(),
                        TextAlign::Left,
                        true,
                        false,
                    );
                    r.draw_text(
                        desc,
                        RectF::new(inner_x, py + 26.0, text_w, 16.0),
                        11.3,
                        400,
                        desc_col,
                        TextAlign::Left,
                        true,
                        false,
                    );
                } else {
                    r.draw_text(
                        &field.label,
                        RectF::new(inner_x, py, text_w, row_h),
                        13.8,
                        500,
                        Theme::text_primary(),
                        TextAlign::Left,
                        true,
                        false,
                    );
                }
                let cur = self.plugins_ui.config_bool(plugin_id, &field.key, *default);
                let sw = RectF::new(
                    cx + cw - 18.0 - TOGGLE_W,
                    py + (row_h - TOGGLE_H) * 0.5,
                    TOGGLE_W,
                    TOGGLE_H,
                );
                let anim_key = format!("cfg::{plugin_id}::{}", field.key);
                self.draw_plugin_toggle_switch(
                    r,
                    sw,
                    row_r,
                    &anim_key,
                    cur,
                    false,
                    hov,
                    Some(UiAction::PluginSetConfigBool {
                        id: plugin_id.to_string(),
                        key: field.key.clone(),
                        value: !cur,
                    }),
                );
            }
            SettingControl::Slider {
                min,
                max,
                step,
                default,
                unit,
            } => {
                let raw = self.plugins_ui.config_f64(plugin_id, &field.key, *default);
                let cur = snap_slider_value(raw, *min, *max, *step);
                let eff_step = if step.is_finite() && *step > 1e-9 {
                    *step
                } else {
                    ((*max - *min).abs() / 20.0).max(0.01)
                };
                let val_str = format_slider_value(cur, *step, unit.as_deref());
                let val_w = (r.measure_single_line_text_width(&val_str, 12.2, 500) + 12.0)
                    .clamp(46.0, 96.0);
                let inc_r = RectF::new(cx + cw - 18.0 - 26.0, py + 8.0, 26.0, 22.0);
                let val_r = RectF::new(inc_r.x - 4.0 - val_w, py + 8.0, val_w, 22.0);
                let dec_r = RectF::new(val_r.x - 4.0 - 26.0, py + 8.0, 26.0, 22.0);
                let lbl_w = (dec_r.x - 10.0 - inner_x).max(80.0);
                r.draw_text(
                    &field.label,
                    RectF::new(inner_x, py + 8.0, lbl_w, 22.0),
                    13.8,
                    500,
                    Theme::text_primary(),
                    TextAlign::Left,
                    true,
                    false,
                );
                let down = snap_slider_value(cur - eff_step, *min, *max, *step);
                let up = snap_slider_value(cur + eff_step, *min, *max, *step);
                self.draw_ipad_pill_btn(
                    r,
                    dec_r,
                    "-",
                    None,
                    false,
                    Some(UiAction::PluginSetConfigNumber {
                        id: plugin_id.to_string(),
                        key: field.key.clone(),
                        value: down,
                    }),
                );
                r.draw_mono_text(
                    &val_str,
                    val_r,
                    12.2,
                    500,
                    desc_col,
                    TextAlign::Center,
                    true,
                );
                self.draw_ipad_pill_btn(
                    r,
                    inc_r,
                    "+",
                    None,
                    false,
                    Some(UiAction::PluginSetConfigNumber {
                        id: plugin_id.to_string(),
                        key: field.key.clone(),
                        value: up,
                    }),
                );
                let bar_y = if has_desc {
                    r.draw_text(
                        desc,
                        RectF::new(inner_x, py + 29.0, inner_w, 16.0),
                        11.4,
                        400,
                        desc_col,
                        TextAlign::Left,
                        true,
                        false,
                    );
                    py + 50.0
                } else {
                    py + 39.0
                };
                let span = (*max - *min).abs();
                let norm = if span > 1e-9 {
                    ((cur - *min) / (*max - *min)).clamp(0.0, 1.0) as f32
                } else {
                    0.0
                };
                let bar = RectF::new(cx + 22.0, bar_y, (cw - 44.0).max(120.0), 4.0);
                let hit = RectF::new(bar.x - 6.0, bar_y - 12.0, bar.w + 12.0, 28.0);
                let is_dragging = self
                    .plugins_ui
                    .active_slider_drag
                    .as_ref()
                    .is_some_and(|d| d.plugin_id == plugin_id && d.key == field.key);
                self.draw_ipad_slider(
                    r,
                    bar,
                    hit,
                    norm,
                    is_dragging,
                    UiAction::PluginScrubSlider {
                        id: plugin_id.to_string(),
                        key: field.key.clone(),
                        bar,
                        min: *min,
                        max: *max,
                        step: *step,
                    },
                );
            }
            SettingControl::Segmented { options, default } => {
                if options.is_empty() {
                    r.draw_text(
                        &field.label,
                        RectF::new(inner_x, py, inner_w * 0.5, row_h),
                        13.8,
                        500,
                        Theme::text_primary(),
                        TextAlign::Left,
                        true,
                        false,
                    );
                    r.draw_text(
                        "无可用选项",
                        RectF::new(inner_x + inner_w * 0.5, py, inner_w * 0.5, row_h),
                        12.0,
                        400,
                        Theme::text_muted(),
                        TextAlign::Right,
                        true,
                        false,
                    );
                    return;
                }
                let cur = self
                    .plugins_ui
                    .config_str(plugin_id, &field.key, default)
                    .to_string();
                let inline_w = measure_segmented_inline_width(r, options);
                let max_inline = (inner_w - 190.0).max(140.0);
                let inline_fits = options.len() <= 3 && inline_w <= max_inline;
                if inline_fits {
                    let seg_w = inline_w.clamp(124.0, max_inline);
                    let seg_x = cx + cw - 18.0 - seg_w;
                    let lbl_w = (seg_x - 12.0 - inner_x).max(80.0);
                    if has_desc {
                        r.draw_text(
                            &field.label,
                            RectF::new(inner_x, py + 7.0, lbl_w, 20.0),
                            13.8,
                            500,
                            Theme::text_primary(),
                            TextAlign::Left,
                            true,
                            false,
                        );
                        r.draw_text(
                            desc,
                            RectF::new(inner_x, py + 28.0, lbl_w, 17.0),
                            11.4,
                            400,
                            desc_col,
                            TextAlign::Left,
                            true,
                            false,
                        );
                    } else {
                        r.draw_text(
                            &field.label,
                            RectF::new(inner_x, py, lbl_w, row_h),
                            13.8,
                            500,
                            Theme::text_primary(),
                            TextAlign::Left,
                            true,
                            false,
                        );
                    }
                    let anim_key = format!("seg::{plugin_id}::{}", field.key);
                    self.draw_plugin_segmented_track(
                        r,
                        RectF::new(seg_x, py + (row_h - 34.0) * 0.5, seg_w, 34.0),
                        plugin_id,
                        &field.key,
                        &anim_key,
                        options,
                        &cur,
                        12.0,
                    );
                } else {
                    r.draw_text(
                        &field.label,
                        RectF::new(inner_x, py + 8.0, inner_w, 20.0),
                        13.8,
                        500,
                        Theme::text_primary(),
                        TextAlign::Left,
                        true,
                        false,
                    );
                    let mut ty = py + 30.0;
                    if has_desc {
                        r.draw_text(
                            desc,
                            RectF::new(inner_x, py + 25.0, inner_w, 15.0),
                            11.3,
                            400,
                            desc_col,
                            TextAlign::Left,
                            true,
                            false,
                        );
                        ty = py + 42.0;
                    }
                    let chunk_sz = if options.len() > 6 { 4 } else { options.len() };
                    let fs = if chunk_sz >= 5 { 11.4 } else { 12.0 };
                    for (ci, chunk) in options.chunks(chunk_sz).enumerate() {
                        let anim_key = format!("seg::{plugin_id}::{}::{ci}", field.key);
                        self.draw_plugin_segmented_track(
                            r,
                            RectF::new(inner_x, ty, inner_w, 34.0),
                            plugin_id,
                            &field.key,
                            &anim_key,
                            chunk,
                            &cur,
                            fs,
                        );
                        ty += 40.0;
                    }
                }
            }
            SettingControl::Text {
                default,
                placeholder,
                multiline,
            } => {
                r.draw_text(
                    &field.label,
                    RectF::new(inner_x, py + 6.0, inner_w, 19.0),
                    13.6,
                    500,
                    Theme::text_primary(),
                    TextAlign::Left,
                    true,
                    false,
                );
                let box_y = if has_desc {
                    r.draw_text(
                        desc,
                        RectF::new(inner_x, py + 25.0, inner_w, 15.0),
                        11.3,
                        400,
                        desc_col,
                        TextAlign::Left,
                        true,
                        false,
                    );
                    py + 42.0
                } else {
                    py + 29.0
                };
                let box_h = if *multiline { 46.0 } else { 32.0 };
                let target = PluginFocusedInput::TextField {
                    plugin_id: plugin_id.to_string(),
                    key: field.key.clone(),
                };
                let focused = self.plugins_ui.focused_input.as_ref() == Some(&target);
                let box_r = RectF::new(inner_x, box_y, inner_w, box_h);
                self.plugins_ui
                    .field_input_rects
                    .push((target.clone(), box_r));
                let border = if focused {
                    accent.with_alpha(0.85)
                } else {
                    Theme::card_border()
                };
                r.fill_rounded_rect(box_r, 9.0, input_bg);
                r.stroke_rounded_rect(box_r, 9.0, border, if focused { 1.4 } else { 1.0 });

                let stored = self
                    .plugins_ui
                    .config_str(plugin_id, &field.key, default)
                    .to_string();
                let active_val = self
                    .plugins_ui
                    .text_drafts
                    .get(&(plugin_id.to_string(), field.key.clone()))
                    .cloned()
                    .unwrap_or(stored);
                let ph = placeholder.as_deref().unwrap_or("输入文本，按 Enter 保存…");
                let (display, fg) = if focused {
                    (format!("{active_val}|"), Theme::text_primary())
                } else if active_val.is_empty() {
                    (ph.to_string(), Theme::text_muted())
                } else {
                    (active_val, Theme::text_primary())
                };
                r.draw_text(
                    &display,
                    box_r.inset(11.0, if *multiline { 6.0 } else { 0.0 }),
                    12.4,
                    400,
                    fg,
                    TextAlign::Left,
                    !*multiline,
                    *multiline,
                );
                self.hit_regions.push(HitRegion {
                    rect: box_r,
                    action: UiAction::PluginFocusInput(target),
                });
            }
            SettingControl::Secret { placeholder } => {
                let has_secret = self.plugins_ui.has_secret(plugin_id, &field.key);
                let lbl_tr = i18n::translate_ui_text(&field.label);
                let lbl_w = r
                    .measure_single_line_text_width(&lbl_tr, 13.8, 500)
                    .min(inner_w - 108.0);
                r.draw_text(
                    &field.label,
                    RectF::new(inner_x, py + 6.0, lbl_w + 4.0, 19.0),
                    13.6,
                    500,
                    Theme::text_primary(),
                    TextAlign::Left,
                    true,
                    false,
                );
                if has_secret {
                    let badge_lbl = "已加密保存";
                    let badge_tr = i18n::translate_ui_text(badge_lbl);
                    let bw = (r.measure_single_line_text_width(&badge_tr, 10.6, 600) + 20.0)
                        .clamp(68.0, 128.0);
                    let br = RectF::new(inner_x + lbl_w + 10.0, py + 6.0, bw, 18.5);
                    let g = Theme::signal_green();
                    r.fill_rounded_rect(br, 9.5, g.with_alpha(if is_light { 0.12 } else { 0.18 }));
                    r.fill_circle(br.x + 8.5, br.center_y(), 2.8, g);
                    r.draw_text(
                        badge_lbl,
                        RectF::new(br.x + 14.0, br.y, br.w - 17.0, br.h),
                        10.6,
                        600,
                        if is_light {
                            Color::rgb(21, 128, 61)
                        } else {
                            Color::rgb(134, 239, 172)
                        },
                        TextAlign::Left,
                        true,
                        false,
                    );
                }
                let box_y = if has_desc {
                    r.draw_text(
                        desc,
                        RectF::new(inner_x, py + 25.0, inner_w, 15.0),
                        11.3,
                        400,
                        desc_col,
                        TextAlign::Left,
                        true,
                        false,
                    );
                    py + 42.0
                } else {
                    py + 29.0
                };
                let clear_w = pill_btn_width(r, "清除", 56.0, 76.0);
                let save_w = pill_btn_width(r, "保存", 56.0, 76.0);
                let gap = 7.0f32;
                let box_w = (inner_w - clear_w - save_w - gap * 2.0).max(120.0);
                let box_r = RectF::new(inner_x, box_y, box_w, 32.0);
                let target = PluginFocusedInput::SecretField {
                    plugin_id: plugin_id.to_string(),
                    key: field.key.clone(),
                };
                let focused = self.plugins_ui.focused_input.as_ref() == Some(&target);
                self.plugins_ui
                    .field_input_rects
                    .push((target.clone(), box_r));
                let border = if focused {
                    accent.with_alpha(0.85)
                } else {
                    Theme::card_border()
                };
                r.fill_rounded_rect(box_r, 9.0, input_bg);
                r.stroke_rounded_rect(box_r, 9.0, border, if focused { 1.4 } else { 1.0 });

                let draft_len = self
                    .plugins_ui
                    .secret_drafts
                    .get(&(plugin_id.to_string(), field.key.clone()))
                    .map(|s| s.chars().count())
                    .unwrap_or(0);
                let ph = placeholder
                    .as_deref()
                    .unwrap_or("输入密钥（Windows DPAPI 加密保存）");
                let (display, fg) = if focused {
                    (format!("{}|", "•".repeat(draft_len.min(32))), Theme::text_primary())
                } else if draft_len > 0 {
                    ("•".repeat(draft_len.min(32)), Theme::text_primary())
                } else if has_secret {
                    ("••••••••".to_string(), Theme::text_secondary())
                } else {
                    (ph.to_string(), Theme::text_muted())
                };
                r.draw_text(
                    &display,
                    box_r.inset(11.0, 0.0),
                    12.6,
                    400,
                    fg,
                    TextAlign::Left,
                    true,
                    false,
                );
                self.hit_regions.push(HitRegion {
                    rect: box_r,
                    action: UiAction::PluginFocusInput(target),
                });

                let save_r = RectF::new(box_r.right() + gap, box_y, save_w, 32.0);
                self.draw_ipad_pill_btn(
                    r,
                    save_r,
                    "保存",
                    (draft_len > 0).then_some(accent),
                    false,
                    Some(UiAction::PluginSaveSecret {
                        id: plugin_id.to_string(),
                        key: field.key.clone(),
                    }),
                );
                let clear_r = RectF::new(save_r.right() + gap, box_y, clear_w, 32.0);
                self.draw_ipad_pill_btn(
                    r,
                    clear_r,
                    "清除",
                    None,
                    false,
                    (has_secret || draft_len > 0).then_some(UiAction::PluginDeleteSecret {
                        id: plugin_id.to_string(),
                        key: field.key.clone(),
                    }),
                );
            }
            SettingControl::Folder {
                default,
                placeholder,
            } => {
                r.draw_text(
                    &field.label,
                    RectF::new(inner_x, py + 6.0, inner_w, 19.0),
                    13.6,
                    500,
                    Theme::text_primary(),
                    TextAlign::Left,
                    true,
                    false,
                );
                let box_y = if has_desc {
                    r.draw_text(
                        desc,
                        RectF::new(inner_x, py + 25.0, inner_w, 15.0),
                        11.3,
                        400,
                        desc_col,
                        TextAlign::Left,
                        true,
                        false,
                    );
                    py + 42.0
                } else {
                    py + 29.0
                };
                let clear_w = pill_btn_width(r, "清除", 56.0, 76.0);
                let pick_w = pill_btn_width(r, "选择目录", 78.0, 118.0);
                let gap = 7.0f32;
                let box_w = (inner_w - clear_w - pick_w - gap * 2.0).max(120.0);
                let box_r = RectF::new(inner_x, box_y, box_w, 32.0);
                r.fill_rounded_rect(box_r, 9.0, input_bg);
                r.stroke_rounded_rect(box_r, 9.0, Theme::card_border(), 1.0);

                let cur_path = self
                    .plugins_ui
                    .config_str(plugin_id, &field.key, default.as_deref().unwrap_or(""))
                    .trim()
                    .to_string();
                let max_chars = ((box_w - 24.0) / 7.2).floor().clamp(16.0, 72.0) as usize;
                let (display, fg) = if cur_path.is_empty() {
                    (
                        placeholder.as_deref().unwrap_or("未选择目录").to_string(),
                        Theme::text_muted(),
                    )
                } else {
                    (truncate_path_middle(&cur_path, max_chars), Theme::text_primary())
                };
                r.draw_text(
                    &display,
                    box_r.inset(11.0, 0.0),
                    12.2,
                    400,
                    fg,
                    TextAlign::Left,
                    true,
                    false,
                );
                let pick_r = RectF::new(box_r.right() + gap, box_y, pick_w, 32.0);
                self.draw_ipad_pill_btn(
                    r,
                    pick_r,
                    "选择目录",
                    None,
                    false,
                    Some(UiAction::PluginPickFolderField {
                        id: plugin_id.to_string(),
                        key: field.key.clone(),
                    }),
                );
                let clear_r = RectF::new(pick_r.right() + gap, box_y, clear_w, 32.0);
                self.draw_ipad_pill_btn(
                    r,
                    clear_r,
                    "清除",
                    None,
                    false,
                    (!cur_path.is_empty()).then_some(UiAction::PluginClearFolderField {
                        id: plugin_id.to_string(),
                        key: field.key.clone(),
                    }),
                );
            }
            SettingControl::Action {
                button_label,
                destructive,
            } => {
                let lbl = if button_label.trim().is_empty() {
                    "执行"
                } else {
                    button_label.as_str()
                };
                let btn_w = pill_btn_width(r, lbl, 76.0, 180.0);
                let btn_r = RectF::new(
                    cx + cw - 18.0 - btn_w,
                    py + (row_h - 30.0) * 0.5,
                    btn_w,
                    30.0,
                );
                let text_w = (btn_r.x - 12.0 - inner_x).max(80.0);
                if has_desc {
                    r.draw_text(
                        &field.label,
                        RectF::new(inner_x, py + 6.0, text_w, 19.0),
                        13.6,
                        500,
                        Theme::text_primary(),
                        TextAlign::Left,
                        true,
                        false,
                    );
                    r.draw_text(
                        desc,
                        RectF::new(inner_x, py + 26.0, text_w, 16.0),
                        11.3,
                        400,
                        desc_col,
                        TextAlign::Left,
                        true,
                        false,
                    );
                } else {
                    r.draw_text(
                        &field.label,
                        RectF::new(inner_x, py, text_w, row_h),
                        13.8,
                        500,
                        Theme::text_primary(),
                        TextAlign::Left,
                        true,
                        false,
                    );
                }
                self.draw_ipad_pill_btn(
                    r,
                    btn_r,
                    lbl,
                    None,
                    *destructive,
                    Some(UiAction::PluginInvokeSchemaAction {
                        id: plugin_id.to_string(),
                        key: field.key.clone(),
                        label: lbl.to_string(),
                    }),
                );
            }
        }
    }

    fn draw_plugin_settings_schema(
        &mut self,
        r: &mut D2DRenderer,
        plugin_id: &str,
        schema: &SettingsSchema,
        cx: f32,
        mut py: f32,
        cw: f32,
        view_h: f32,
    ) -> f32 {
        Self::draw_ipad_divider(r, cx, cw, py);
        let title = schema
            .title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("插件设置");
        if py + 28.0 >= -60.0 && py <= view_h + 60.0 {
            r.draw_text(
                title,
                RectF::new(cx + 18.0, py + 6.0, cw - 36.0, 18.0),
                11.6,
                600,
                Theme::text_muted(),
                TextAlign::Left,
                true,
                false,
            );
        }
        py += 28.0;

        for (i, field) in schema.fields.iter().enumerate() {
            if i > 0 && py >= -60.0 && py <= view_h + 60.0 {
                Self::draw_ipad_divider(r, cx, cw, py);
            }
            let fh = measure_schema_field_height(r, field, cw);
            self.draw_schema_field(r, plugin_id, field, cx, py, cw, fh, view_h);
            py += fh;
        }

        let is_light = Theme::is_light();
        let desc_col = if is_light {
            Theme::text_secondary()
        } else {
            Color::rgba(255, 255, 255, 0.50)
        };
        for sec in &schema.sections {
            if sec.fields.is_empty() && sec.title.trim().is_empty() {
                continue;
            }
            if py >= -60.0 && py <= view_h + 60.0 {
                Self::draw_ipad_divider(r, cx, cw, py);
            }
            let sec_desc = sec.description.as_deref().map(str::trim).unwrap_or("");
            let has_desc = !sec_desc.is_empty();
            let hdr_h = if has_desc { 42.0 } else { 28.0 };
            if py + hdr_h >= -60.0 && py <= view_h + 60.0 {
                r.draw_text(
                    &sec.title,
                    RectF::new(cx + 18.0, py + 7.0, cw - 36.0, 17.0),
                    11.8,
                    600,
                    Theme::text_secondary(),
                    TextAlign::Left,
                    true,
                    false,
                );
                if has_desc {
                    r.draw_text(
                        sec_desc,
                        RectF::new(cx + 18.0, py + 24.0, cw - 36.0, 15.0),
                        11.1,
                        400,
                        desc_col,
                        TextAlign::Left,
                        true,
                        false,
                    );
                }
            }
            py += hdr_h;
            for (i, field) in sec.fields.iter().enumerate() {
                if i > 0 && py >= -60.0 && py <= view_h + 60.0 {
                    Self::draw_ipad_divider(r, cx, cw, py);
                }
                let fh = measure_schema_field_height(r, field, cw);
                self.draw_schema_field(r, plugin_id, field, cx, py, cw, fh, view_h);
                py += fh;
            }
        }
        // Compact footer utility strip: open config JSON or this plugin's folder.
        Self::draw_ipad_divider(r, cx, cw, py);
        if py + SCHEMA_FOOTER_H >= -60.0 && py <= view_h + 60.0 {
            let bh = 26.0f32;
            let by = py + (SCHEMA_FOOTER_H - bh) * 0.5;
            let gap = 7.0f32;
            let mut bx = cx + 18.0;
            let cfg_w = pill_btn_width(r, "打开配置", 72.0, 120.0);
            self.draw_ipad_pill_btn(
                r,
                RectF::new(bx, by, cfg_w, bh),
                "打开配置",
                None,
                false,
                Some(UiAction::PluginOpenConfigFile(plugin_id.to_string())),
            );
            bx += cfg_w + gap;
            let dir_w = pill_btn_width(r, "打开目录", 72.0, 120.0);
            self.draw_ipad_pill_btn(
                r,
                RectF::new(bx, by, dir_w, bh),
                "打开目录",
                None,
                false,
                Some(UiAction::PluginOpenItemDir(plugin_id.to_string())),
            );
        }
        py + SCHEMA_FOOTER_H
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_plugin_detail_drawer(
        &mut self,
        r: &mut D2DRenderer,
        summary: &PluginSummary,
        info: &PluginDetailInfo,
        cx: f32,
        mut py: f32,
        cw: f32,
        view_h: f32,
    ) -> f32 {
        Self::draw_ipad_divider(r, cx, cw, py);
        py += 10.0;
        let inner_x = cx + 18.0;
        let inner_w = (cw - 36.0).max(160.0);
        let lbl_w = 78.0f32;
        let val_w = (inner_w - lbl_w - 8.0).max(80.0);
        for (lbl, val) in &info.rows {
            if py + 24.0 >= -60.0 && py <= view_h + 60.0 {
                r.draw_text(
                    lbl,
                    RectF::new(inner_x, py, lbl_w, 22.0),
                    11.8,
                    500,
                    Theme::text_muted(),
                    TextAlign::Left,
                    true,
                    false,
                );
                r.draw_mono_text(
                    val,
                    RectF::new(inner_x + lbl_w + 8.0, py, val_w, 22.0),
                    11.6,
                    400,
                    Theme::text_secondary(),
                    TextAlign::Left,
                    true,
                );
            }
            py += 24.0;
        }
        let hint_lines = estimate_wrapped_lines(r, info.hint, 11.8, 400, inner_w, 3);
        if hint_lines > 0 {
            py += 4.0;
            let hh = (hint_lines as f32) * 16.5;
            if py + hh >= -60.0 && py <= view_h + 60.0 {
                r.draw_text(
                    info.hint,
                    RectF::new(inner_x, py, inner_w, hh + 2.0),
                    11.8,
                    400,
                    Theme::text_muted(),
                    TextAlign::Left,
                    false,
                    true,
                );
            }
            py += hh;
        }
        py += 10.0;
        if py + 28.0 >= -60.0 && py <= view_h + 60.0 {
            let bh = 28.0f32;
            let gap = 7.0f32;
            let mut bx = inner_x;
            let dir_w = pill_btn_width(r, "打开目录", 74.0, 120.0);
            self.draw_ipad_pill_btn(
                r,
                RectF::new(bx, py, dir_w, bh),
                "打开目录",
                None,
                false,
                Some(UiAction::PluginOpenItemDir(summary.id.clone())),
            );
            bx += dir_w + gap;
            let entry_lbl = if info.has_entry {
                "打开入口文件"
            } else {
                "打开清单"
            };
            let entry_w = pill_btn_width(r, entry_lbl, 76.0, 132.0);
            self.draw_ipad_pill_btn(
                r,
                RectF::new(bx, py, entry_w, bh),
                entry_lbl,
                None,
                false,
                Some(UiAction::PluginOpenEntryFile(summary.id.clone())),
            );
        }
        py + 28.0 + 12.0
    }

    /// Renders the Settings -> Plugins & Extensions (`插件与扩展`) sub-page and returns the exact bottom `y`.
    pub(in crate::app_ui) fn draw_settings_subpage_plugins(
        &mut self,
        r: &mut D2DRenderer,
        cx: f32,
        mut y: f32,
        cw: f32,
        view_h: f32,
    ) -> f32 {
        self.plugins_ui.url_box_rect = RectF::default();
        self.plugins_ui.field_input_rects.clear();
        #[cfg(test)]
        self.plugins_ui.seen_toggle_keys_this_frame.clear();

        let is_light = Theme::is_light();
        let accent = plugin_primary_btn_accent(is_light);
        let safe_mode = self.plugins_ui.effective_safe_mode();

        // --------------------------------------------------------------------
        // 1. Safe Mode Banner (shown only when Safe Mode is active)
        // --------------------------------------------------------------------
        if safe_mode.active {
            let banner = build_safe_mode_banner_text(&safe_mode);
            let inner_w = (cw - 36.0).max(160.0);
            let reason_lines = estimate_wrapped_lines(r, &banner.reason_line, 12.6, 500, inner_w, 3);
            let detail_lines = estimate_wrapped_lines(r, &banner.detail_line, 11.8, 400, inner_w, 3);
            let reason_h = (reason_lines as f32) * 17.0;
            let detail_h = (detail_lines as f32) * 16.0;
            let card_h = 12.0 + 21.0 + 4.0 + reason_h + 3.0 + detail_h + 12.0;
            if y + card_h >= -60.0 && y <= view_h + 60.0 {
                let card = RectF::new(cx, y, cw, card_h);
                let amber = Theme::signal_amber();
                r.fill_rounded_rect(
                    card,
                    14.0,
                    amber.with_alpha(if is_light { 0.11 } else { 0.15 }),
                );
                r.stroke_rounded_rect(
                    card,
                    14.0,
                    amber.with_alpha(if is_light { 0.36 } else { 0.44 }),
                    1.0,
                );
                let title_fg = if is_light {
                    Color::rgb(146, 64, 14)
                } else {
                    Color::rgb(253, 224, 71)
                };
                let body_fg = if is_light {
                    Color::rgb(120, 53, 15)
                } else {
                    Color::rgba(254, 243, 199, 0.88)
                };
                r.fill_circle(cx + 24.0, y + 22.5, 4.0, amber);
                r.draw_text(
                    "安全模式已启用",
                    RectF::new(cx + 35.0, y + 12.0, inner_w - 18.0, 21.0),
                    13.6,
                    600,
                    title_fg,
                    TextAlign::Left,
                    true,
                    false,
                );
                let ry = y + 37.0;
                r.draw_text(
                    &banner.reason_line,
                    RectF::new(cx + 18.0, ry, inner_w, reason_h + 2.0),
                    12.4,
                    500,
                    body_fg,
                    TextAlign::Left,
                    false,
                    true,
                );
                r.draw_text(
                    &banner.detail_line,
                    RectF::new(cx + 18.0, ry + reason_h + 3.0, inner_w, detail_h + 2.0),
                    11.8,
                    400,
                    if is_light {
                        Color::rgba(120, 53, 15, 0.86)
                    } else {
                        Color::rgba(254, 243, 199, 0.74)
                    },
                    TextAlign::Left,
                    false,
                    true,
                );
            }
            y += card_h + 10.0;
        }

        // --------------------------------------------------------------------
        // 2. Import & Management Toolbar Card
        // --------------------------------------------------------------------
        {
            let has_status = self.plugins_ui.importing
                || self.plugins_ui.scanning
                || self.plugins_ui.status_msg.is_some();
            let card_h = if has_status { 146.0f32 } else { 110.0f32 };
            let footer_text = "支持导入 .js 脚本、.amtheme.json 主题与包含 plugin.json 的插件目录。子进程与原生 DSP 插件需手动信任后才会运行。";
            let foot_lines =
                estimate_wrapped_lines(r, footer_text, 11.8, 400, (cw - 36.0).max(160.0), 3);
            let foot_h = (foot_lines as f32) * 16.5;
            let sec_h = 27.0 + card_h + 6.0 + foot_h + 14.0;

            if y + sec_h >= -60.0 && y <= view_h + 60.0 {
                let cy = Self::draw_ipad_section_header(r, cx, y, cw, "导入与管理");
                let card = RectF::new(cx, cy, cw, card_h);
                Self::draw_ipad_card_box(r, card, false);

                // Row 1: Inline URL input + Online Import button
                let import_lbl = if self.plugins_ui.importing {
                    "导入中…"
                } else {
                    "在线导入"
                };
                let online_w = pill_btn_width(r, import_lbl, 86.0, 126.0);
                let gap = 8.0f32;
                let input_w = (cw - 36.0 - online_w - gap).max(140.0);
                let input_r = RectF::new(cx + 18.0, cy + 12.0, input_w, 34.0);
                self.plugins_ui.url_box_rect = input_r;

                let url_focused =
                    matches!(self.plugins_ui.focused_input, Some(PluginFocusedInput::Url));
                let input_bg = if is_light {
                    Color::rgba(118, 118, 128, 0.095)
                } else {
                    Color::rgba(255, 255, 255, 0.065)
                };
                let input_border = if url_focused {
                    accent.with_alpha(0.85)
                } else {
                    Theme::card_border()
                };
                r.fill_rounded_rect(input_r, 9.0, input_bg);
                r.stroke_rounded_rect(input_r, 9.0, input_border, if url_focused { 1.4 } else { 1.0 });

                let (disp_url, url_col) = if self.plugins_ui.url_input.is_empty() {
                    if url_focused {
                        ("|".to_string(), Theme::text_primary())
                    } else {
                        (
                            "输入插件 .js / .amtheme.json / plugin.json 链接…".to_string(),
                            Theme::text_muted(),
                        )
                    }
                } else if url_focused {
                    (format!("{}|", self.plugins_ui.url_input), Theme::text_primary())
                } else {
                    (self.plugins_ui.url_input.clone(), Theme::text_primary())
                };
                r.draw_text(
                    &disp_url,
                    input_r.inset(11.0, 0.0),
                    12.4,
                    400,
                    url_col,
                    TextAlign::Left,
                    true,
                    false,
                );
                self.hit_regions.push(HitRegion {
                    rect: input_r,
                    action: UiAction::PluginFocusInput(PluginFocusedInput::Url),
                });

                let online_r = RectF::new(input_r.right() + gap, cy + 13.0, online_w, 32.0);
                let can_import = !self.plugins_ui.importing;
                self.draw_ipad_pill_btn(
                    r,
                    online_r,
                    import_lbl,
                    Some(accent),
                    false,
                    can_import.then_some(UiAction::PluginImportUrl),
                );

                Self::draw_ipad_divider(r, cx, cw, cy + 58.0);

                // Row 2: Management glass pill buttons
                let rescan_lbl = if self.plugins_ui.scanning {
                    "扫描中…"
                } else {
                    "重新扫描"
                };
                let mut bx = cx + 18.0;
                let by = cy + 69.0;
                let bh = 30.0f32;
                let max_right = cx + cw - 18.0;
                let buttons: [(&str, Option<UiAction>); 4] = [
                    ("导入文件", can_import.then_some(UiAction::PluginImportFile)),
                    ("导入文件夹", can_import.then_some(UiAction::PluginImportFolder)),
                    (
                        rescan_lbl,
                        (!self.plugins_ui.scanning).then_some(UiAction::PluginRescan),
                    ),
                    ("打开目录", Some(UiAction::PluginOpenDir)),
                ];
                let total_btn_w: f32 = buttons
                    .iter()
                    .map(|(lbl, _)| pill_btn_width(r, lbl, 76.0, 128.0))
                    .sum::<f32>()
                    + gap * 3.0;
                let avail_w = (max_right - bx).max(160.0);
                let scale = if total_btn_w > avail_w {
                    ((avail_w - gap * 3.0) / (total_btn_w - gap * 3.0)).max(0.6)
                } else {
                    1.0
                };
                for (lbl, act) in buttons {
                    let bw = pill_btn_width(r, lbl, 76.0, 128.0) * scale;
                    self.draw_ipad_pill_btn(r, RectF::new(bx, by, bw, bh), lbl, None, false, act);
                    bx += bw + gap;
                }

                // Subtle right-aligned live summary count when space permits
                let count_space = max_right - bx - 8.0;
                if count_space >= 76.0 {
                    let total = self.plugins_ui.plugins.len();
                    let enabled = self.plugins_ui.plugins.iter().filter(|p| p.enabled).count();
                    let summary_txt = if safe_mode.active {
                        i18n::translate_ui_text("安全模式已旁路").into_owned()
                    } else if total == 0 {
                        i18n::translate_ui_text("未安装插件").into_owned()
                    } else {
                        format!("{} {enabled} / {total}", i18n::translate_ui_text("已启用"))
                    };
                    r.draw_text(
                        &summary_txt,
                        RectF::new(bx + 8.0, by, count_space, bh),
                        11.6,
                        500,
                        if safe_mode.active {
                            Theme::signal_amber()
                        } else {
                            Theme::text_muted()
                        },
                        TextAlign::Right,
                        true,
                        false,
                    );
                }

                // Row 3: Optional inline status feedback
                if has_status {
                    Self::draw_ipad_divider(r, cx, cw, cy + 110.0);
                    let (msg_text, dot_col, msg_col) = if self.plugins_ui.importing {
                        ("正在校验并导入插件…", accent, accent)
                    } else if self.plugins_ui.scanning {
                        ("正在扫描插件目录…", accent, accent)
                    } else if let Some((ref txt, is_err)) = self.plugins_ui.status_msg {
                        if is_err {
                            let c = if is_light {
                                Color::rgb(205, 32, 44)
                            } else {
                                Color::rgb(255, 105, 97)
                            };
                            (txt.as_str(), c, c)
                        } else {
                            let c = Theme::signal_green();
                            let fg = if is_light {
                                Color::rgb(21, 128, 61)
                            } else {
                                Color::rgb(134, 239, 172)
                            };
                            (txt.as_str(), c, fg)
                        }
                    } else {
                        ("", Theme::text_muted(), Theme::text_secondary())
                    };
                    r.fill_circle(cx + 23.0, cy + 128.0, 3.2, dot_col);
                    r.draw_text(
                        msg_text,
                        RectF::new(cx + 33.0, cy + 116.0, cw - 51.0, 24.0),
                        12.0,
                        500,
                        msg_col,
                        TextAlign::Left,
                        true,
                        false,
                    );
                }

                Self::draw_ipad_section_footer(r, cx, cy + card_h, cw, footer_text, foot_h);
            }
            y += sec_h;
        }

        // --------------------------------------------------------------------
        // 3. Installed Plugins List & Cards
        // --------------------------------------------------------------------
        let plugins = self.plugins_ui.plugins.clone();
        let hdr_title = if plugins.is_empty() {
            "已安装插件".to_string()
        } else {
            format!("已安装插件 ({})", plugins.len())
        };
        if y + 27.0 >= -60.0 && y <= view_h + 60.0 {
            y = Self::draw_ipad_section_header(r, cx, y, cw, &hdr_title);
        } else {
            y += 27.0;
        }

        if plugins.is_empty() {
            let empty_h = 98.0f32;
            if y + empty_h >= -60.0 && y <= view_h + 60.0 {
                let card = RectF::new(cx, y, cw, empty_h);
                Self::draw_ipad_card_box(r, card, true);
                r.draw_icon(
                    SfIcon::Layers,
                    RectF::new(cx + cw * 0.5 - 11.0, y + 18.0, 22.0, 22.0),
                    Theme::ink(0.32),
                );
                r.draw_text(
                    "未安装插件",
                    RectF::new(cx + 24.0, y + 44.0, cw - 48.0, 20.0),
                    13.8,
                    600,
                    Theme::text_primary(),
                    TextAlign::Center,
                    true,
                    false,
                );
                r.draw_text(
                    "点击上方「导入文件」「导入文件夹」，或粘贴插件链接即可安装。",
                    RectF::new(cx + 24.0, y + 66.0, cw - 48.0, 18.0),
                    11.8,
                    400,
                    Theme::text_muted(),
                    TextAlign::Center,
                    true,
                    false,
                );
            }
            y += empty_h + 18.0;
        } else {
        let inner_w = (cw - 36.0).max(160.0);
        let desc_col = if is_light {
            Theme::text_secondary()
        } else {
            Color::rgba(255, 255, 255, 0.64)
        };
        let err_col = if is_light {
            Color::rgb(185, 28, 28)
        } else {
            Color::rgb(252, 165, 165)
        };
        let warn_fg = if is_light {
            Color::rgb(161, 98, 7)
        } else {
            Color::rgb(253, 224, 71)
        };

        for summary in &plugins {
            let is_invalid = matches!(summary.status, PluginRuntimeStatus::InvalidManifest { .. });
            let is_bypassed = matches!(summary.status, PluginRuntimeStatus::BypassedSafeMode);
            let is_tripped = matches!(summary.status, PluginRuntimeStatus::Tripped { .. });
            let toggle_disabled = is_invalid || is_bypassed;
            let schema_opt = summary
                .manifest
                .as_ref()
                .map(|m| &m.settings_schema)
                .filter(|s| !s.all_fields().is_empty());
            let has_settings = schema_opt.is_some();
            let expanded = self.plugins_ui.expanded_ids.contains(&summary.id);
            let detail_info = (!has_settings && expanded).then(|| build_plugin_detail_info(summary));

            let (subtitle_text, subtitle_col) = match &summary.status {
                PluginRuntimeStatus::InvalidManifest { error } => {
                    (format!("清单错误：{error}"), err_col)
                }
                PluginRuntimeStatus::Tripped {
                    consecutive_failures,
                    last_error,
                } => (
                    format!("已连续失败 {consecutive_failures} 次：{last_error}"),
                    err_col,
                ),
                _ => (summary.description.trim().to_string(), desc_col),
            };

            let sub_lines = estimate_wrapped_lines(r, &subtitle_text, 12.4, 400, inner_w, 3);
            let sub_h = if sub_lines > 0 {
                (sub_lines as f32) * 17.0
            } else {
                0.0
            };
            let (chips, chips_h) = layout_chips(r, &summary.capabilities, inner_w);

            // Prepare left action pills + wrapped row count so pills never collide with "移除".
            #[derive(Clone, Copy)]
            enum PillTint {
                Neutral,
                Accent,
                Warn,
            }
            let bh = 28.0f32;
            let gap = 7.0f32;
            let row_gap = 6.0f32;
            let rm_w = pill_btn_width(r, "移除", 56.0, 88.0);
            let mut left_pills: Vec<(&'static str, f32, PillTint, UiAction)> = Vec::with_capacity(5);
            let exp_lbl = match (has_settings, expanded) {
                (true, true) => "收起设置",
                (true, false) => "设置",
                (false, true) => "收起详情",
                (false, false) => "详情",
            };
            left_pills.push((
                exp_lbl,
                pill_btn_width(r, exp_lbl, if expanded { 78.0 } else { 58.0 }, 128.0),
                if expanded {
                    PillTint::Accent
                } else {
                    PillTint::Neutral
                },
                UiAction::PluginToggleExpand(summary.id.clone()),
            ));
            if !is_invalid {
                if let Some((jump_lbl, jump_act)) = plugin_jump_target(summary) {
                    left_pills.push((
                        jump_lbl,
                        pill_btn_width(r, jump_lbl, 72.0, 124.0),
                        PillTint::Neutral,
                        jump_act,
                    ));
                }
            }
            if summary.requires_trust && !summary.trusted && !is_invalid {
                left_pills.push((
                    "信任此插件",
                    pill_btn_width(r, "信任此插件", 86.0, 136.0),
                    PillTint::Warn,
                    UiAction::PluginTrust(summary.id.clone()),
                ));
            }
            if is_tripped {
                left_pills.push((
                    "重置熔断",
                    pill_btn_width(r, "重置熔断", 78.0, 128.0),
                    PillTint::Warn,
                    UiAction::PluginResetBreaker(summary.id.clone()),
                ));
            }
            left_pills.push((
                "重载",
                pill_btn_width(r, "重载", 56.0, 88.0),
                PillTint::Neutral,
                UiAction::PluginReloadOne(summary.id.clone()),
            ));
            let mut pill_pos: Vec<(f32, f32)> = Vec::with_capacity(left_pills.len());
            let mut px = 0.0f32;
            let mut p_row = 0usize;
            for &(_, bw, _, _) in &left_pills {
                if px > 0.0 && px + bw > inner_w {
                    px = 0.0;
                    p_row += 1;
                }
                pill_pos.push((px, p_row as f32 * (bh + row_gap)));
                px += bw + gap;
            }
            let rm_row = if px + rm_w <= inner_w {
                p_row
            } else {
                p_row + 1
            };
            let rm_dy = rm_row as f32 * (bh + row_gap);
            let actions_h = (rm_row + 1) as f32 * bh + (rm_row as f32) * row_gap;

            // Compute header block height precisely so card_box wraps content cleanly
            let mut header_h = 13.0 + 24.0 + 2.0 + 16.0; // top pad + title row + gap + author/id
            if sub_h > 0.0 {
                header_h += 5.0 + sub_h;
            }
            if chips_h > 0.0 {
                header_h += 6.0 + chips_h;
            }
            header_h += 8.0 + actions_h + 12.0; // gap + actions row(s) + bottom pad

            let schema_h = if expanded {
                if let Some(schema) = schema_opt {
                    measure_schema_height(r, schema, cw)
                } else if let Some(ref info) = detail_info {
                    measure_plugin_detail_height(r, info, cw)
                } else {
                    0.0
                }
            } else {
                0.0
            };
            let card_h = header_h + schema_h;

            if y + card_h >= -60.0 && y <= view_h + 60.0 {
                let card = RectF::new(cx, y, cw, card_h);
                Self::draw_ipad_card_box(r, card, false);

                let inner_x = cx + 18.0;
                let mut py = y + 13.0;

                // Row 1: Plugin name + version + status pill + right enable toggle
                let sw = RectF::new(
                    cx + cw - 18.0 - TOGGLE_W,
                    py + (24.0 - TOGGLE_H) * 0.5 + 1.0,
                    TOGGLE_W,
                    TOGGLE_H,
                );
                let (st_lbl, st_dot, st_bg, st_fg) = status_pill_style(&summary.status, is_light);
                let st_tr = i18n::translate_ui_text(st_lbl);
                let st_w = (r.measure_single_line_text_width(&st_tr, 10.8, 600) + 21.0)
                    .clamp(54.0, 128.0);
                let ver_txt = if summary.version.trim().is_empty() {
                    String::new()
                } else {
                    format!("v{}", summary.version.trim())
                };
                let ver_w = if ver_txt.is_empty() {
                    0.0
                } else {
                    r.measure_single_line_text_width(&ver_txt, 11.6, 500) + 8.0
                };
                let row1_right = sw.x - 14.0;
                let max_name_w = (row1_right - inner_x - ver_w - st_w - 8.0).max(80.0);
                let raw_name_w = r.measure_single_line_text_width(&summary.name, 15.0, 600);
                let name_w = raw_name_w.min(max_name_w);

                r.draw_text(
                    &summary.name,
                    RectF::new(inner_x, py, name_w + 2.0, 24.0),
                    15.0,
                    600,
                    Theme::text_primary(),
                    TextAlign::Left,
                    true,
                    false,
                );
                let mut rx = inner_x + name_w + 7.0;
                if !ver_txt.is_empty() && rx + ver_w <= row1_right - st_w {
                    r.draw_mono_text(
                        &ver_txt,
                        RectF::new(rx, py + 2.0, ver_w, 21.0),
                        11.6,
                        500,
                        Theme::text_muted(),
                        TextAlign::Left,
                        true,
                    );
                    rx += ver_w;
                }
                let pill_r = RectF::new(
                    rx.min(row1_right - st_w),
                    py + 1.5,
                    st_w,
                    21.0,
                );
                r.fill_rounded_rect(pill_r, 10.5, st_bg);
                r.stroke_rounded_rect(pill_r, 10.5, st_dot.with_alpha(0.28), 0.8);
                r.fill_circle(pill_r.x + 8.5, pill_r.center_y(), 2.8, st_dot);
                r.draw_text(
                    st_lbl,
                    RectF::new(pill_r.x + 14.5, pill_r.y, pill_r.w - 18.0, pill_r.h),
                    10.8,
                    600,
                    st_fg,
                    TextAlign::Left,
                    true,
                    false,
                );

                let sw_hit = RectF::new(sw.x - 6.0, sw.y - 6.0, sw.w + 12.0, sw.h + 12.0);
                let sw_hov = self.mouse_pos.1 >= self.settings_top_guard_y()
                    && sw_hit.contains(self.mouse_pos.0, self.mouse_pos.1);
                let en_key = format!("en::{}", summary.id);
                self.draw_plugin_toggle_switch(
                    r,
                    sw,
                    sw_hit,
                    &en_key,
                    summary.enabled,
                    toggle_disabled,
                    sw_hov,
                    (!toggle_disabled).then_some(UiAction::PluginSetEnabled {
                        id: summary.id.clone(),
                        enabled: !summary.enabled,
                    }),
                );

                py += 26.0;

                // Row 2: Author + plugin ID metadata
                let author = summary.author.trim();
                let meta = if !author.is_empty() && summary.name != summary.id {
                    format!("{author} · {}", summary.id)
                } else if !author.is_empty() {
                    author.to_string()
                } else {
                    summary.id.clone()
                };
                r.draw_text(
                    &meta,
                    RectF::new(inner_x, py, (row1_right - inner_x).max(80.0), 16.0),
                    11.4,
                    400,
                    Theme::text_muted(),
                    TextAlign::Left,
                    true,
                    false,
                );
                py += 16.0;

                // Row 3: Description or InvalidManifest / Tripped error
                if sub_h > 0.0 {
                    py += 5.0;
                    r.draw_text(
                        &subtitle_text,
                        RectF::new(inner_x, py, inner_w, sub_h + 2.0),
                        12.4,
                        if is_invalid || is_tripped { 500 } else { 400 },
                        subtitle_col,
                        TextAlign::Left,
                        false,
                        true,
                    );
                    py += sub_h;
                }

                // Row 4: Capability chips (restrained translucent pills)
                if chips_h > 0.0 {
                    py += 6.0;
                    let chip_bg = accent.with_alpha(if is_light { 0.075 } else { 0.125 });
                    let chip_border = accent.with_alpha(if is_light { 0.18 } else { 0.24 });
                    let chip_fg = if is_light {
                        Color::rgb(107, 33, 168)
                    } else {
                        Color::rgb(216, 180, 254)
                    };
                    for chip in &chips {
                        let cr = RectF::new(inner_x + chip.dx, py + chip.dy, chip.w, 20.0);
                        r.fill_rounded_rect(cr, 6.0, chip_bg);
                        r.stroke_rounded_rect(cr, 6.0, chip_border, 0.75);
                        r.draw_text(
                            chip.label,
                            cr.inset(4.0, 0.0),
                            10.8,
                            500,
                            chip_fg,
                            TextAlign::Center,
                            true,
                            false,
                        );
                    }
                    py += chips_h;
                }

                // Row 5: Action pills (wrapped left controls + right-aligned destructive "移除")
                py += 8.0;
                for ((lbl, bw, tint, act), (dx, dy)) in
                    left_pills.into_iter().zip(pill_pos.into_iter())
                {
                    let br = RectF::new(inner_x + dx, py + dy, bw, bh);
                    match tint {
                        PillTint::Neutral => {
                            self.draw_ipad_pill_btn(r, br, lbl, None, false, Some(act));
                        }
                        PillTint::Accent => {
                            self.draw_soft_tinted_pill_btn(
                                r,
                                br,
                                lbl,
                                accent,
                                if is_light {
                                    Color::rgb(107, 33, 168)
                                } else {
                                    Color::rgb(216, 180, 254)
                                },
                                act,
                            );
                        }
                        PillTint::Warn => {
                            self.draw_soft_tinted_pill_btn(
                                r,
                                br,
                                lbl,
                                Theme::signal_amber(),
                                warn_fg,
                                act,
                            );
                        }
                    }
                }
                let rm_x = (cx + cw - 18.0 - rm_w).max(inner_x);
                self.draw_ipad_pill_btn(
                    r,
                    RectF::new(rm_x, py + rm_dy, rm_w, bh),
                    "移除",
                    None,
                    true,
                    Some(UiAction::PluginRemove(summary.id.clone())),
                );

                if expanded {
                    if let Some(schema) = schema_opt {
                        let _ = self.draw_plugin_settings_schema(
                            r,
                            &summary.id,
                            schema,
                            cx,
                            y + header_h,
                            cw,
                            view_h,
                        );
                    } else if let Some(ref info) = detail_info {
                        let _ = self.draw_plugin_detail_drawer(
                            r,
                            summary,
                            info,
                            cx,
                            y + header_h,
                            cw,
                            view_h,
                        );
                    }
                }
            }

            y += card_h + 12.0;
        }
        y += 8.0;
        }

        let y = self.draw_ui_layout_card(r, cx, y, cw, view_h);
        self.draw_companion_gateway_card(r, cx, y, cw, view_h)
    }

    /// Renders the compact `"界面槽位布局"` inset-grouped card controlling `layout.json`.
    fn draw_ui_layout_card(
        &mut self,
        r: &mut D2DRenderer,
        cx: f32,
        y: f32,
        cw: f32,
        view_h: f32,
    ) -> f32 {
        use crate::plugins::ui_layout::LayoutSource;
        let is_light = Theme::is_light();
        let safe_mode = self.plugins_ui.effective_safe_mode().bypass_third_party_plugins;
        let snap = Arc::clone(self.ui_layout.active(safe_mode));
        let (dot_col, status_txt, is_err) = match &snap.source {
            LayoutSource::Default => (Theme::text_muted(), "内置默认布局".to_string(), false),
            LayoutSource::Custom => {
                let wc = snap.warnings.len();
                let s = if wc > 0 {
                    format!("已加载自定义布局 · {wc} 条警告")
                } else {
                    "已加载自定义布局 · 热重载已启用".to_string()
                };
                (Theme::signal_green(), s, false)
            }
            LayoutSource::SafeModeFallback => (
                Theme::signal_amber(),
                "安全模式已旁路（已回退默认布局）".to_string(),
                false,
            ),
            LayoutSource::ErrorFallback(_) => (
                if is_light {
                    Color::rgb(220, 38, 38)
                } else {
                    Color::rgb(248, 113, 113)
                },
                "解析失败（已回退默认布局）".to_string(),
                true,
            ),
        };
        let footer_text = match &snap.source {
            LayoutSource::ErrorFallback(err) => err.clone(),
            _ => "编辑 layout.json 可重排/隐藏侧栏、顶栏浮动导航、底部播放栏与迷你胶囊，并注入插件按钮；安全模式下自动回退且不改写原文件。".to_string(),
        };
        let row1_h = 44.0f32;
        let row2_h = 48.0f32;
        let card_h = row1_h + row2_h;
        let foot_lines =
            estimate_wrapped_lines(r, &footer_text, 11.8, 400, (cw - 36.0).max(160.0), 3);
        let foot_h = (foot_lines as f32) * 16.5;
        let sec_h = 27.0 + card_h + 6.0 + foot_h + 14.0;

        if y + sec_h >= -60.0 && y <= view_h + 60.0 {
            let cy = Self::draw_ipad_section_header(r, cx, y, cw, "界面槽位布局");
            let card = RectF::new(cx, cy, cw, card_h);
            Self::draw_ipad_card_box(r, card, false);

            // Row 1: File & live status
            r.fill_circle(cx + 23.0, cy + row1_h * 0.5, 3.5, dot_col);
            let file_w = (r.measure_single_line_text_width("layout.json", 12.2, 500) + 10.0)
                .clamp(78.0, 120.0);
            r.draw_mono_text(
                "layout.json",
                RectF::new(cx + 34.0, cy, file_w, row1_h),
                12.2,
                500,
                Theme::text_primary(),
                TextAlign::Left,
                true,
            );
            let st_x = cx + 34.0 + file_w + 8.0;
            let st_w = (cx + cw - 18.0 - st_x).max(80.0);
            r.draw_text(
                &status_txt,
                RectF::new(st_x, cy, st_w, row1_h),
                11.8,
                500,
                if is_err { dot_col } else { Theme::text_muted() },
                TextAlign::Right,
                true,
                false,
            );

            // Row 2: Action buttons
            let r2_y = cy + row1_h;
            Self::draw_ipad_divider(r, cx, cw, r2_y);
            let bh = 28.0f32;
            let by = r2_y + (row2_h - bh) * 0.5;
            let gap = 7.0f32;
            let mut bx = cx + 18.0;
            let open_w = pill_btn_width(r, "打开 layout.json", 108.0, 168.0);
            self.draw_ipad_pill_btn(
                r,
                RectF::new(bx, by, open_w, bh),
                "打开 layout.json",
                None,
                false,
                Some(UiAction::LayoutOpenFile),
            );
            bx += open_w + gap;
            let reload_w = pill_btn_width(r, "重载布局", 72.0, 116.0);
            self.draw_ipad_pill_btn(
                r,
                RectF::new(bx, by, reload_w, bh),
                "重载布局",
                None,
                false,
                Some(UiAction::LayoutReload),
            );
            let reset_w = pill_btn_width(r, "恢复默认", 72.0, 116.0);
            let reset_x = (cx + cw - 18.0 - reset_w).max(bx + reload_w + gap);
            self.draw_ipad_pill_btn(
                r,
                RectF::new(reset_x, by, reset_w, bh),
                "恢复默认",
                None,
                true,
                Some(UiAction::LayoutResetDefault),
            );

            Self::draw_ipad_section_footer(r, cx, cy + card_h, cw, &footer_text, foot_h);
        }

        y + sec_h
    }

    /// Renders the compact `"外部挂件与直播接口"` inset-grouped card at the bottom of the
    /// Settings -> Plugins & Extensions sub-page.
    fn draw_companion_gateway_card(
        &mut self,
        r: &mut D2DRenderer,
        cx: f32,
        y: f32,
        cw: f32,
        view_h: f32,
    ) -> f32 {
        use crate::plugins::companion_gateway as gw;
        let is_light = Theme::is_light();
        let row1_h = 56.0f32;
        let row2_h = 42.0f32;
        let row3_h = 48.0f32;
        let card_h = row1_h + row2_h + row3_h;
        let footer_text = self
            .plugins_ui
            .companion_error
            .clone()
            .unwrap_or_else(|| {
                "默认关闭且零后台开销。令牌使用 Windows DPAPI 加密保存，仅接受本机 Host 与 Origin 请求。"
                    .to_string()
            });
        let foot_lines =
            estimate_wrapped_lines(r, &footer_text, 11.8, 400, (cw - 36.0).max(160.0), 3);
        let foot_h = (foot_lines as f32) * 16.5;
        let sec_h = 27.0 + card_h + 6.0 + foot_h + 14.0;

        if y + sec_h >= -60.0 && y <= view_h + 60.0 {
            let cy = Self::draw_ipad_section_header(r, cx, y, cw, "外部挂件与直播接口");
            let card = RectF::new(cx, cy, cw, card_h);
            Self::draw_ipad_card_box(r, card, false);

            // Row 1: Default-OFF toggle
            self.draw_ipad_toggle_row(
                r,
                RectF::new(cx, cy, cw, row1_h),
                SettingsToggleId::CompanionGateway,
                "启用本地挂件网关",
                "仅监听 127.0.0.1，用于 OBS 浏览器源与桌面挂件",
                self.settings.companion_gateway_enabled,
                UiAction::ToggleCompanionGateway,
            );

            // Row 2: Listen address & live client / telemetry lease count
            let r2_y = cy + row1_h;
            Self::draw_ipad_divider(r, cx, cw, r2_y);
            let running = gw::is_running();
            let clients = gw::active_client_count();
            let has_err = self.plugins_ui.companion_error.is_some();
            let port = if self.settings.companion_gateway_port == 0 {
                gw::DEFAULT_COMPANION_PORT
            } else {
                self.settings.companion_gateway_port
            };
            let addr_str = gw::bound_addr()
                .map(|a| a.to_string())
                .unwrap_or_else(|| format!("127.0.0.1:{port}"));
            let (dot_col, state_lbl) = if has_err {
                let c = if is_light {
                    Color::rgb(220, 38, 38)
                } else {
                    Color::rgb(248, 113, 113)
                };
                (c, "启动失败")
            } else if running {
                (Theme::signal_green(), "运行中")
            } else if self.settings.companion_gateway_enabled {
                (Theme::signal_amber(), "等待启动")
            } else {
                (Theme::text_muted(), "已关闭")
            };
            let clients_txt = if running {
                if clients > 0 {
                    format!("WS 连接 {clients} · 60Hz 遥测中")
                } else {
                    "WS 连接 0 · 遥测休眠".to_string()
                }
            } else {
                "WS 连接 0 · 租约 0".to_string()
            };
            let right_w = (r.measure_single_line_text_width(&clients_txt, 11.8, 500) + 6.0)
                .clamp(90.0, (cw * 0.48).max(90.0));
            let dot_y = r2_y + row2_h * 0.5;
            r.fill_circle(cx + 23.0, dot_y, 3.5, dot_col);
            let status_line = format!("{addr_str} · {state_lbl}");
            let left_x = cx + 34.0;
            let left_w = (cw - 52.0 - right_w - 8.0).max(80.0);
            r.draw_mono_text(
                &status_line,
                RectF::new(left_x, r2_y, left_w, row2_h),
                12.2,
                500,
                Theme::text_primary(),
                TextAlign::Left,
                true,
            );
            r.draw_text(
                &clients_txt,
                RectF::new(cx + cw - 18.0 - right_w, r2_y, right_w, row2_h),
                11.8,
                500,
                if running && clients > 0 {
                    Theme::signal_green()
                } else {
                    Theme::text_muted()
                },
                TextAlign::Right,
                true,
                false,
            );

            // Row 3: Masked OBS Browser Source token + Copy / Reset buttons
            let r3_y = r2_y + row2_h;
            Self::draw_ipad_divider(r, cx, cw, r3_y);
            let gap = 7.0f32;
            let bh = 28.0f32;
            let by = r3_y + (row3_h - bh) * 0.5;
            let reset_w = pill_btn_width(r, "重置令牌", 76.0, 116.0);
            let copy_w = pill_btn_width(r, "复制令牌", 76.0, 116.0);
            let reset_x = cx + cw - 18.0 - reset_w;
            let copy_x = reset_x - gap - copy_w;
            self.draw_ipad_pill_btn(
                r,
                RectF::new(copy_x, by, copy_w, bh),
                "复制令牌",
                None,
                false,
                Some(UiAction::CopyCompanionToken),
            );
            self.draw_ipad_pill_btn(
                r,
                RectF::new(reset_x, by, reset_w, bh),
                "重置令牌",
                None,
                true,
                Some(UiAction::ResetCompanionToken),
            );

            let lbl_text = "访问令牌";
            let lbl_tr = i18n::translate_ui_text(lbl_text);
            let lbl_w = (r.measure_single_line_text_width(&lbl_tr, 13.0, 500) + 8.0).clamp(54.0, 110.0);
            r.draw_text(
                lbl_text,
                RectF::new(cx + 18.0, r3_y, lbl_w, row3_h),
                13.0,
                500,
                Theme::text_secondary(),
                TextAlign::Left,
                true,
                false,
            );
            let masked_display = self
                .plugins_ui
                .companion_token_masked
                .as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or(if self.settings.companion_gateway_token_enc.is_some() {
                    "••••••••••••"
                } else {
                    "未生成"
                });
            let pill_x = cx + 18.0 + lbl_w + 6.0;
            let pill_max_w = (copy_x - 10.0 - pill_x).max(60.0);
            let pill_w = (r.measure_single_line_text_width(masked_display, 11.8, 500) + 18.0)
                .clamp(60.0, pill_max_w);
            let pill_r = RectF::new(pill_x, by, pill_w, bh);
            r.fill_rounded_rect(
                pill_r,
                8.0,
                if is_light {
                    Color::rgba(118, 118, 128, 0.095)
                } else {
                    Color::rgba(255, 255, 255, 0.065)
                },
            );
            r.stroke_rounded_rect(pill_r, 8.0, Theme::card_border(), 0.9);
            r.draw_mono_text(
                masked_display,
                pill_r.inset(9.0, 0.0),
                11.8,
                500,
                Theme::text_primary(),
                TextAlign::Left,
                true,
            );

            Self::draw_ipad_section_footer(r, cx, cy + card_h, cw, &footer_text, foot_h);
        }

        y + sec_h
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::{PluginManifest, SettingsGroup};

    fn demo_plugins_fixture() -> Vec<PluginSummary> {
        let schema = SettingsSchema {
            title: Some("扩展偏好设置".to_string()),
            fields: vec![
                SettingField {
                    key: "auto_match".to_string(),
                    label: "自动匹配高解析音源".to_string(),
                    description: Some("优先检索无损与母带音轨".to_string()),
                    control: SettingControl::Toggle { default: true },
                },
                SettingField {
                    key: "timeout_ms".to_string(),
                    label: "请求超时阈值".to_string(),
                    description: Some("单次解析等待上限".to_string()),
                    control: SettingControl::Slider {
                        min: 500.0,
                        max: 5000.0,
                        step: 250.0,
                        default: 1750.0,
                        unit: Some("ms".to_string()),
                    },
                },
                SettingField {
                    key: "quality".to_string(),
                    label: "默认音质".to_string(),
                    description: None,
                    control: SettingControl::Segmented {
                        options: vec![
                            SettingOption {
                                value: "std".to_string(),
                                label: "标准".to_string(),
                            },
                            SettingOption {
                                value: "hq".to_string(),
                                label: "高品".to_string(),
                            },
                            SettingOption {
                                value: "hires".to_string(),
                                label: "Hi-Res".to_string(),
                            },
                        ],
                        default: "hires".to_string(),
                    },
                },
            ],
            sections: vec![SettingsGroup {
                id: "credentials".to_string(),
                title: "连接与本地缓存".to_string(),
                description: Some("非敏感项写入独立配置 JSON，密钥仅存 Windows DPAPI 保险库".to_string()),
                fields: vec![
                    SettingField {
                        key: "endpoint".to_string(),
                        label: "自定义接口地址".to_string(),
                        description: None,
                        control: SettingControl::Text {
                            default: "https://api.example.com/v2".to_string(),
                            placeholder: Some("https://api.example.com".to_string()),
                            multiline: false,
                        },
                    },
                    SettingField {
                        key: "api_token".to_string(),
                        label: "访问令牌".to_string(),
                        description: Some("留空则使用公开配额".to_string()),
                        control: SettingControl::Secret {
                            placeholder: Some("粘贴令牌…".to_string()),
                        },
                    },
                    SettingField {
                        key: "cache_dir".to_string(),
                        label: "缓存目录".to_string(),
                        description: None,
                        control: SettingControl::Folder {
                            default: Some(r"D:\MusicCache\AMLight\DemoPlugin".to_string()),
                            placeholder: Some("选择本地缓存目录".to_string()),
                        },
                    },
                    SettingField {
                        key: "purge_cache".to_string(),
                        label: "清空插件缓存".to_string(),
                        description: Some("仅清理临时元数据与索引文件".to_string()),
                        control: SettingControl::Action {
                            button_label: "立即清理".to_string(),
                            destructive: true,
                        },
                    },
                ],
            }],
        };

        let demo_manifest = PluginManifest {
            id: "com.example.demo".to_string(),
            name: "Aurora 扩展套件".to_string(),
            version: "2.1.0".to_string(),
            author: "AM-Light Lab".to_string(),
            description: "演示 5 合 1 插件能力与全部 7 种声明式设置控件。".to_string(),
            kind: PluginKind::ScriptJs,
            capabilities: vec![
                PluginCapability::MusicSource,
                PluginCapability::LyricsSource,
                PluginCapability::LyricsTransform,
                PluginCapability::CommentSource,
                PluginCapability::ExtensionHooks,
            ],
            entry: Some("index.js".to_string()),
            settings_schema: schema,
            ..Default::default()
        };

        let rpc_manifest = PluginManifest {
            id: "com.example.native-rpc".to_string(),
            name: "Native RPC Bridge".to_string(),
            version: "0.9.4".to_string(),
            author: "Community".to_string(),
            description: "通过独立子进程 JSON-RPC 提供外部音频检索与 DSP 管线。".to_string(),
            kind: PluginKind::Subprocess,
            capabilities: vec![PluginCapability::MusicSource, PluginCapability::AudioDsp],
            command: Some("bridge.exe".to_string()),
            ..Default::default()
        };

        let broken_manifest = PluginManifest {
            id: "com.example.broken".to_string(),
            name: "Legacy Lyrics Filter".to_string(),
            version: "1.0.2".to_string(),
            author: "OldDev".to_string(),
            description: "旧版歌词正则清洗脚本。".to_string(),
            kind: PluginKind::ScriptJs,
            capabilities: vec![PluginCapability::LyricsTransform, PluginCapability::Visualizer],
            entry: Some("filter.js".to_string()),
            ..Default::default()
        };

        vec![
            PluginSummary {
                id: demo_manifest.id.clone(),
                name: demo_manifest.name.clone(),
                version: demo_manifest.version.clone(),
                author: demo_manifest.author.clone(),
                description: demo_manifest.description.clone(),
                kind: demo_manifest.kind,
                capabilities: demo_manifest.capabilities.clone(),
                dir: PathBuf::from(r"plugins\com.example.demo"),
                manifest: Some(demo_manifest),
                enabled: true,
                trusted: true,
                status: PluginRuntimeStatus::Active,
                requires_trust: false,
            },
            PluginSummary {
                id: rpc_manifest.id.clone(),
                name: rpc_manifest.name.clone(),
                version: rpc_manifest.version.clone(),
                author: rpc_manifest.author.clone(),
                description: rpc_manifest.description.clone(),
                kind: rpc_manifest.kind,
                capabilities: rpc_manifest.capabilities.clone(),
                dir: PathBuf::from(r"plugins\com.example.native-rpc"),
                manifest: Some(rpc_manifest),
                enabled: true,
                trusted: false,
                status: PluginRuntimeStatus::AwaitingTrust,
                requires_trust: true,
            },
            PluginSummary {
                id: broken_manifest.id.clone(),
                name: broken_manifest.name.clone(),
                version: broken_manifest.version.clone(),
                author: broken_manifest.author.clone(),
                description: broken_manifest.description.clone(),
                kind: broken_manifest.kind,
                capabilities: broken_manifest.capabilities.clone(),
                dir: PathBuf::from(r"plugins\com.example.broken"),
                manifest: Some(broken_manifest),
                enabled: true,
                trusted: true,
                status: PluginRuntimeStatus::Tripped {
                    consecutive_failures: 3,
                    last_error: "Hook exceeded 50ms budget".to_string(),
                },
                requires_trust: false,
            },
        ]
    }

    fn resolve_proof_dir() -> Option<PathBuf> {
        if let Ok(explicit) = std::env::var("AM_LIGHT_PLUGINS_PROOF_DIR") {
            if !explicit.trim().is_empty() {
                return Some(PathBuf::from(explicit));
            }
        }
        let default_parent = PathBuf::from(
            r"C:\Users\h2358\.gemini\antigravity\brain\bae21918-c6af-49a1-a22c-dedf9fee6749",
        );
        if default_parent.is_dir() {
            Some(default_parent.join("proof_shots").join("phase1"))
        } else {
            None
        }
    }

    #[test]
    fn settings_section_id_has_symmetrical_eight_entries() {
        assert_eq!(SettingsSectionId::COUNT, 8);
        assert_eq!(SettingsSectionId::ALL.len(), 8);
        assert_eq!(SettingsSectionId::HOME_ORDER.len(), 8);
        assert_eq!(SettingsSectionId::Plugins.index(), 7);
        assert_eq!(SettingsSectionId::HOME_ORDER[5], SettingsSectionId::Performance);
        assert_eq!(SettingsSectionId::HOME_ORDER[6], SettingsSectionId::Plugins);
        assert_eq!(SettingsSectionId::HOME_ORDER[7], SettingsSectionId::About);

        let (rects, grid_h) = super::super::settings_nav::SettingsNavState::compute_category_grid_layout(
            0.0, 0.0, 700.0,
        );
        let plugins_r = rects[SettingsSectionId::Plugins.index()];
        let about_r = rects[SettingsSectionId::About.index()];
        assert!((plugins_r.y - about_r.y).abs() < 0.01);
        assert!((plugins_r.w - about_r.w).abs() < 0.01);
        assert!((plugins_r.h - about_r.h).abs() < 0.01);
        assert!((grid_h - 310.0).abs() < 0.01);
    }

    #[test]
    fn dynamic_plugin_toggles_converge_within_45_frames_without_oscillation() {
        let mut st = PluginsUiState::new();
        st.set_toggle_target("en::com.example.a", false, true);
        st.set_toggle_target("cfg::com.example.a::flag", true, true);
        assert!(!st.has_settling_anims());

        // Flip both in opposite directions simultaneously and assert strict monotonicity
        st.set_toggle_target("en::com.example.a", true, false);
        st.set_toggle_target("cfg::com.example.a::flag", false, false);
        assert!(st.has_settling_anims());

        let mut prev_a = st.toggle_anims["en::com.example.a"];
        let mut prev_b = st.toggle_anims["cfg::com.example.a::flag"];
        for frame in 0..45 {
            let _ = st.step_animations(1.0 / 60.0, false);
            let cur_a = st.toggle_anims["en::com.example.a"];
            let cur_b = st.toggle_anims["cfg::com.example.a::flag"];
            assert!(
                cur_a >= prev_a - 1e-6 && cur_a <= 1.0,
                "toggle A oscillated at frame {frame}: {prev_a} -> {cur_a}"
            );
            assert!(
                cur_b <= prev_b + 1e-6 && cur_b >= 0.0,
                "toggle B oscillated at frame {frame}: {prev_b} -> {cur_b}"
            );
            prev_a = cur_a;
            prev_b = cur_b;
        }
        assert!((st.toggle_anims["en::com.example.a"] - 1.0).abs() <= 0.001);
        assert!((st.toggle_anims["cfg::com.example.a::flag"] - 0.0).abs() <= 0.001);
        assert!(!st.has_settling_anims());

        // Reduce-motion snaps immediately in 1 step
        st.set_toggle_target("en::com.example.a", false, false);
        assert!(!st.step_animations(1.0 / 60.0, true));
        assert_eq!(st.toggle_anims["en::com.example.a"], 0.0);
    }

    #[test]
    fn plugins_ui_persists_through_isolated_registry_without_leaking_secrets() {
        let dir = crate::paths::ScopedTestDataDir::temp_unique("page_plugins_ui");
        let pdir = dir.root().join("plugins").join("com.example.demo");
        std::fs::create_dir_all(&pdir).expect("create plugin dir");
        std::fs::write(pdir.join("index.js"), "export const ok = 1;").expect("write entry");
        let manifest = serde_json::json!({
            "id": "com.example.demo",
            "name": "Demo",
            "version": "1.0.0",
            "author": "Tester",
            "kind": "script_js",
            "entry": "index.js",
            "capabilities": ["music_source"],
            "settings_schema": {
                "fields": [
                    { "key": "flag", "label": "Flag", "control": { "type": "toggle", "default": false } },
                    { "key": "endpoint", "label": "Endpoint", "control": { "type": "text", "default": "" } },
                    { "key": "token", "label": "Token", "control": { "type": "secret" } },
                    { "key": "ping", "label": "Ping", "control": { "type": "action", "button_label": "Run" } }
                ]
            }
        });
        std::fs::write(pdir.join("plugin.json"), manifest.to_string()).expect("write manifest");

        let reg = Arc::new(PluginRegistry::open_at(dir.root()));
        let mut ui = AppUi::new(0);
        ui.plugins_ui.registry_override = Some(reg.clone());
        ui.ensure_plugins_loaded();
        assert_eq!(ui.plugins_ui.plugins.len(), 1);

        // Toggle enable
        ui.execute_action(UiAction::PluginSetEnabled {
            id: "com.example.demo".to_string(),
            enabled: true,
        });
        assert!(reg.is_enabled("com.example.demo"));

        // Text focus + type + Enter persists
        ui.execute_action(UiAction::PluginFocusInput(PluginFocusedInput::TextField {
            plugin_id: "com.example.demo".to_string(),
            key: "endpoint".to_string(),
        }));
        assert!(ui.handle_plugin_paste_text("https://a.test"));
        assert!(ui.handle_plugin_char_input('\u{08}'));
        assert!(ui.handle_plugin_char_input('t'));
        assert!(ui.handle_plugin_char_input('\r'));
        assert_eq!(
            reg.read_config("com.example.demo")
                .get("endpoint")
                .and_then(|v| v.as_str()),
            Some("https://a.test")
        );

        // Secret save stores via DPAPI, clears draft, never writes to plaintext config
        ui.execute_action(UiAction::PluginFocusInput(PluginFocusedInput::SecretField {
            plugin_id: "com.example.demo".to_string(),
            key: "token".to_string(),
        }));
        assert!(ui.handle_plugin_paste_text("super-secret-value"));
        ui.execute_action(UiAction::PluginSaveSecret {
            id: "com.example.demo".to_string(),
            key: "token".to_string(),
        });
        assert!(reg.has_secret("com.example.demo", "token"));
        assert!(!ui
            .plugins_ui
            .secret_drafts
            .contains_key(&("com.example.demo".to_string(), "token".to_string())));
        assert!(reg.read_config("com.example.demo").get("token").is_none());

        // Action dispatch records pending action
        ui.execute_action(UiAction::PluginInvokeSchemaAction {
            id: "com.example.demo".to_string(),
            key: "ping".to_string(),
            label: "Run".to_string(),
        });
        assert_eq!(ui.plugins_ui.pending_actions.len(), 1);
    }

    #[test]
    fn offscreen_d2d_plugins_page_proof_renders_cleanly() {
        let mut ui = AppUi::new(0);
        ui.settings.language = AppLanguage::ZhCn;
        i18n::set_active_language(AppLanguage::ZhCn);
        ui.settings.reduce_motion = true;
        ui.settings.sidebar_collapsed = false;
        ui.settings.reduce_transparency = false;
        ui.settings.playback_backend = PlaybackBackend::AppleMusicNative;
        ui.sidebar_open_spring.snap(1.0);
        ui.route = PageRoute::Settings;
        ui.route_trans = 1.0;

        ui.plugins_ui.test_only = true;
        let mut configs = HashMap::new();
        let mut demo_cfg = serde_json::Map::new();
        demo_cfg.insert("auto_match".to_string(), serde_json::Value::Bool(true));
        demo_cfg.insert(
            "timeout_ms".to_string(),
            serde_json::Value::from(2250.0f64),
        );
        demo_cfg.insert(
            "quality".to_string(),
            serde_json::Value::String("hires".to_string()),
        );
        demo_cfg.insert(
            "endpoint".to_string(),
            serde_json::Value::String("https://api.example.com/v2".to_string()),
        );
        demo_cfg.insert(
            "cache_dir".to_string(),
            serde_json::Value::String(r"D:\MusicCache\AMLight\DemoPlugin".to_string()),
        );
        configs.insert("com.example.demo".to_string(), demo_cfg);

        let mut secrets = HashMap::new();
        secrets.insert(
            ("com.example.demo".to_string(), "api_token".to_string()),
            true,
        );
        ui.plugins_ui
            .apply_snapshot(demo_plugins_fixture(), configs, secrets);
        ui.plugins_ui
            .expanded_ids
            .insert("com.example.demo".to_string());
        ui.plugins_ui.status_msg = Some(("已同步 3 个已安装插件 · 配置已就绪".to_string(), false));

        // Verify Settings Home summary string
        assert_eq!(
            ui.settings_section_summary(SettingsSectionId::Plugins),
            "已启用 3 / 3"
        );

        let (hwnd, com_init) = unsafe {
            use windows::core::w;
            use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
            use windows::Win32::UI::WindowsAndMessaging::{
                CreateWindowExW, WS_EX_TOOLWINDOW, WS_POPUP,
            };
            let com_init = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                w!("STATIC"),
                w!("AMLightPluginsProof"),
                WS_POPUP,
                -32000,
                -32000,
                1280,
                820,
                None,
                None,
                None,
                None,
            )
            .expect("CreateWindowExW");
            (hwnd, com_init)
        };
        let mut renderer = D2DRenderer::new(hwnd, 1280, 820, 1.0).expect("D2DRenderer::new");
        renderer.resize(1280, 820, 1.0);
        let proof_dir = resolve_proof_dir();
        if let Some(ref dir) = proof_dir {
            let _ = std::fs::create_dir_all(dir);
        }

        // 1. Settings Home (Dark LiquidGlass, symmetrical 4x2 category grid)
        ui.settings.set_surface_style(UiSurfaceStyle::LiquidGlass);
        ui.settings.theme_mode = AppThemeMode::Dark;
        Theme::set_light_mode(false);
        renderer.set_light_mode(false);
        ui.settings_nav.reset_to_root_instant();
        ui.banner_text = None;
        ui.banner_toast_spring.snap(0.0);
        ui.step_and_render_ex(&mut renderer, 0.016, false);
        ui.step_and_render_ex(&mut renderer, 0.016, false);
        assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
        assert!(ui.hit_regions.iter().any(|h| matches!(
            h.action,
            UiAction::SettingsJumpSection(SettingsSectionId::Plugins)
        )));
        if let Some(ref dir) = proof_dir {
            renderer
                .save_backbuffer_to_png(&dir.join("p1_settings_home_dark_1280x820.png"))
                .expect("save p1_settings_home_dark_1280x820.png");
        }

        // 2. Plugins Sub-page (Dark LiquidGlass, expanded 7-control schema framed cleanly)
        ui.settings_nav
            .open_subpage_instant(SettingsSectionId::Plugins);
        ui.scroll_y = 0.0;
        ui.scroll_target_y = 0.0;
        ui.step_and_render_ex(&mut renderer, 0.016, false);
        ui.scroll_y = 296.0;
        ui.scroll_target_y = 296.0;
        ui.step_and_render_ex(&mut renderer, 0.016, false);
        ui.step_and_render_ex(&mut renderer, 0.016, false);
        assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
        assert!(ui
            .hit_regions
            .iter()
            .any(|h| matches!(h.action, UiAction::PluginSetConfigBool { .. })));
        assert!(ui
            .hit_regions
            .iter()
            .any(|h| matches!(h.action, UiAction::PluginScrubSlider { .. })));
        assert!(ui
            .hit_regions
            .iter()
            .any(|h| matches!(h.action, UiAction::PluginSaveSecret { .. })));
        assert!(ui
            .hit_regions
            .iter()
            .any(|h| matches!(h.action, UiAction::PluginPickFolderField { .. })));
        assert!(ui
            .hit_regions
            .iter()
            .any(|h| matches!(h.action, UiAction::PluginInvokeSchemaAction { .. })));
        if let Some(ref dir) = proof_dir {
            renderer
                .save_backbuffer_to_png(&dir.join("p1_plugins_dark_1280x820.png"))
                .expect("save p1_plugins_dark_1280x820.png");
        }

        // 3. Plugins Sub-page (Light LiquidGlass, expanded 7-control schema)
        ui.settings.theme_mode = AppThemeMode::Light;
        Theme::set_light_mode(true);
        renderer.set_light_mode(true);
        ui.banner_text = None;
        ui.banner_toast_spring.snap(0.0);
        ui.step_and_render_ex(&mut renderer, 0.016, false);
        ui.step_and_render_ex(&mut renderer, 0.016, false);
        assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
        if let Some(ref dir) = proof_dir {
            renderer
                .save_backbuffer_to_png(&dir.join("p1_plugins_light_1280x820.png"))
                .expect("save p1_plugins_light_1280x820.png");
        }

        // 4. Plugins Sub-page (Dark FrostedGlass, Safe Mode banner + Bypassed + AwaitingTrust + Tripped)
        ui.settings.set_surface_style(UiSurfaceStyle::FrostedGlass);
        ui.settings.theme_mode = AppThemeMode::Dark;
        Theme::set_light_mode(false);
        renderer.set_light_mode(false);
        ui.plugins_ui.safe_mode_override = Some(SafeModePolicy::active_with(
            SafeModeReason::BootCrashLoop {
                unclean_starts: 2,
                window_sec: 10,
            },
        ));
        assert_eq!(
            ui.settings_section_summary(SettingsSectionId::Plugins),
            "安全模式已旁路"
        );
        if let Some(first) = ui.plugins_ui.plugins.first_mut() {
            first.status = PluginRuntimeStatus::BypassedSafeMode;
            first.enabled = true;
        }
        // Surface AwaitingTrust & Tripped directly beneath the toolbar so the banner + both
        // alert cards (plus BypassedSafeMode dimmed toggle) are simultaneously visible at 1280x820.
        if ui.plugins_ui.plugins.len() == 3 {
            ui.plugins_ui.plugins.rotate_left(1);
        }
        ui.plugins_ui.expanded_ids.clear();
        ui.plugins_ui.status_msg = None;
        ui.plugins_ui.bump_rev();
        ui.scroll_y = 56.0;
        ui.scroll_target_y = 56.0;
        ui.step_and_render_ex(&mut renderer, 0.016, false);
        ui.step_and_render_ex(&mut renderer, 0.016, false);
        assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
        assert!(ui
            .hit_regions
            .iter()
            .any(|h| matches!(h.action, UiAction::PluginTrust(_))));
        assert!(ui
            .hit_regions
            .iter()
            .any(|h| matches!(h.action, UiAction::PluginResetBreaker(_))));
        if let Some(ref dir) = proof_dir {
            renderer
                .save_backbuffer_to_png(&dir.join("p1_plugins_safemode_frosted_1280x820.png"))
                .expect("save p1_plugins_safemode_frosted_1280x820.png");
        }

        drop(renderer);
        unsafe {
            use windows::Win32::System::Com::CoUninitialize;
            use windows::Win32::UI::WindowsAndMessaging::DestroyWindow;
            let _ = DestroyWindow(hwnd);
            if com_init {
                CoUninitialize();
            }
        }
    }

    #[test]
    fn plugin_jump_target_maps_all_plugin_kinds() {
        let mk = |kind: PluginKind, caps: Vec<PluginCapability>| PluginSummary {
            id: "com.example.j".to_string(),
            name: "J".to_string(),
            version: "1.0.0".to_string(),
            author: String::new(),
            description: String::new(),
            kind,
            capabilities: caps,
            dir: PathBuf::from("plugins/com.example.j"),
            manifest: None,
            enabled: true,
            trusted: true,
            status: PluginRuntimeStatus::Active,
            requires_trust: false,
        };
        assert!(matches!(
            plugin_jump_target(&mk(PluginKind::Theme, vec![])),
            Some((
                "前往外观",
                UiAction::OpenSettingsSubpage(SettingsSectionId::Appearance)
            ))
        ));
        for k in [
            PluginKind::LyricsPreset,
            PluginKind::LyricsCanvas,
            PluginKind::LyricsWebView,
        ] {
            assert!(matches!(
                plugin_jump_target(&mk(k, vec![])),
                Some((
                    "前往歌词",
                    UiAction::OpenSettingsSubpage(SettingsSectionId::Lyrics)
                ))
            ));
        }
        assert!(matches!(
            plugin_jump_target(&mk(PluginKind::Visualizer, vec![])),
            Some(("打开可视化", UiAction::Navigate(PageRoute::Visualizer)))
        ));
        assert!(matches!(
            plugin_jump_target(&mk(PluginKind::ScriptJs, vec![PluginCapability::MusicSource])),
            Some((
                "前往音源",
                UiAction::OpenSettingsSubpage(SettingsSectionId::Sources)
            ))
        ));
        for cap in [
            PluginCapability::CommentSource,
            PluginCapability::LyricsTransform,
            PluginCapability::LyricsSource,
        ] {
            assert!(matches!(
                plugin_jump_target(&mk(PluginKind::ScriptJs, vec![cap])),
                Some((
                    "前往歌词",
                    UiAction::OpenSettingsSubpage(SettingsSectionId::Lyrics)
                ))
            ));
        }
        assert!(plugin_jump_target(&mk(
            PluginKind::ScriptJs,
            vec![PluginCapability::ExtensionHooks]
        ))
        .is_none());
    }

    #[test]
    fn offscreen_d2d_plugin_detail_drawer_and_layout_card_proof() {
        let mut ui = AppUi::new(0);
        ui.settings.language = AppLanguage::ZhCn;
        i18n::set_active_language(AppLanguage::ZhCn);
        ui.settings.reduce_motion = true;
        ui.settings.sidebar_collapsed = false;
        ui.settings.reduce_transparency = false;
        ui.settings.playback_backend = PlaybackBackend::AppleMusicNative;
        ui.sidebar_open_spring.snap(1.0);
        ui.route = PageRoute::Settings;
        ui.route_trans = 1.0;
        ui.settings_nav
            .open_subpage_instant(SettingsSectionId::Plugins);
        ui.plugins_ui.test_only = true;

        let viz_manifest: PluginManifest = serde_json::from_value(serde_json::json!({
            "id": "com.example.silk",
            "name": "Silk Wave",
            "version": "1.2.0",
            "author": "AM-Light Lab",
            "description": "响应 AudioLink 频谱的柔和丝带着色器。",
            "kind": "visualizer",
            "entry": "shader.hlsl",
            "capabilities": ["visualizer"],
            "visualizer": {
                "user_params": [
                    { "key": "u_speed", "label": "流速", "min": 0.1, "max": 3.0, "default": 1.0 },
                    { "key": "u_glow", "label": "辉光", "min": 0.0, "max": 2.0, "default": 0.8 }
                ]
            }
        }))
        .expect("parse viz manifest");
        let wv_manifest = PluginManifest {
            id: "com.example.stage".to_string(),
            name: "Aurora 歌词舞台".to_string(),
            version: "1.0.0".to_string(),
            author: "AM-Light Lab".to_string(),
            description: "按需 WebView2 网页歌词舞台示例。".to_string(),
            kind: PluginKind::LyricsWebView,
            capabilities: vec![PluginCapability::LyricsWebView],
            entry: Some("index.html".to_string()),
            ..Default::default()
        };
        let mut demo_list = demo_plugins_fixture();
        let demo_item = demo_list.remove(0);
        let plugins = vec![
            PluginSummary {
                id: viz_manifest.id.clone(),
                name: viz_manifest.name.clone(),
                version: viz_manifest.version.clone(),
                author: viz_manifest.author.clone(),
                description: viz_manifest.description.clone(),
                kind: viz_manifest.kind,
                capabilities: viz_manifest.capabilities.clone(),
                dir: PathBuf::from(r"plugins\com.example.silk"),
                manifest: Some(viz_manifest),
                enabled: true,
                trusted: true,
                status: PluginRuntimeStatus::Active,
                requires_trust: false,
            },
            PluginSummary {
                id: wv_manifest.id.clone(),
                name: wv_manifest.name.clone(),
                version: wv_manifest.version.clone(),
                author: wv_manifest.author.clone(),
                description: wv_manifest.description.clone(),
                kind: wv_manifest.kind,
                capabilities: wv_manifest.capabilities.clone(),
                dir: PathBuf::from(r"plugins\com.example.stage"),
                manifest: Some(wv_manifest),
                enabled: true,
                trusted: true,
                status: PluginRuntimeStatus::Active,
                requires_trust: false,
            },
            demo_item,
        ];
        ui.plugins_ui
            .apply_snapshot(plugins, HashMap::new(), HashMap::new());
        // Toggle expand on schema-less Visualizer plugin via real UiAction
        ui.execute_action(UiAction::PluginToggleExpand("com.example.silk".to_string()));
        assert!(ui.plugins_ui.expanded_ids.contains("com.example.silk"));
        // Also expand schema-backed plugin
        ui.execute_action(UiAction::PluginToggleExpand("com.example.demo".to_string()));
        assert!(ui.plugins_ui.expanded_ids.contains("com.example.demo"));
        // Apply a valid custom layout.json in memory so the card shows green live status
        ui.ui_layout
            .apply_json_str(r#"{"schema_version":1,"sidebar":{"hidden":["radio"]}}"#)
            .expect("apply custom layout");

        let (hwnd, com_init) = unsafe {
            use windows::core::w;
            use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
            use windows::Win32::UI::WindowsAndMessaging::{
                CreateWindowExW, WS_EX_TOOLWINDOW, WS_POPUP,
            };
            let com_init = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                w!("STATIC"),
                w!("AMLightPluginDetailProof"),
                WS_POPUP,
                -32000,
                -32000,
                1280,
                820,
                None,
                None,
                None,
                None,
            )
            .expect("CreateWindowExW");
            (hwnd, com_init)
        };
        let mut renderer = D2DRenderer::new(hwnd, 1280, 820, 1.0).expect("D2DRenderer::new");
        renderer.resize(1280, 820, 1.0);
        let proof_dir = std::env::var("AM_LIGHT_PROOF_DIR")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from);
        if let Some(ref dir) = proof_dir {
            let _ = std::fs::create_dir_all(dir);
        }

        // Frame 1 (Dark): schema-less detail drawer + jump pills visible
        ui.settings.set_surface_style(UiSurfaceStyle::LiquidGlass);
        ui.settings.theme_mode = AppThemeMode::Dark;
        Theme::set_light_mode(false);
        renderer.set_light_mode(false);
        ui.step_and_render_ex(&mut renderer, 0.016, false);
        ui.scroll_y = 210.0;
        ui.scroll_target_y = 210.0;
        ui.step_and_render_ex(&mut renderer, 0.016, false);
        assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
        assert!(ui.hit_regions.iter().any(|h| matches!(
            &h.action,
            UiAction::PluginOpenEntryFile(id) if id == "com.example.silk"
        )));
        assert!(ui.hit_regions.iter().any(|h| matches!(
            &h.action,
            UiAction::PluginOpenItemDir(id) if id == "com.example.silk"
        )));
        assert!(ui.hit_regions.iter().any(|h| matches!(
            h.action,
            UiAction::Navigate(PageRoute::Visualizer)
        )));
        assert!(ui.hit_regions.iter().any(|h| matches!(
            h.action,
            UiAction::OpenSettingsSubpage(SettingsSectionId::Lyrics)
        )));
        if let Some(ref dir) = proof_dir {
            renderer
                .save_backbuffer_to_png(&dir.join("plugins_center_detail_dark_1280x820.png"))
                .expect("save plugins_center_detail_dark_1280x820.png");
        }

        // Frame 2 (Light): scroll down to show schema footer ("打开配置" / "打开目录") + UI layout card
        ui.settings.theme_mode = AppThemeMode::Light;
        Theme::set_light_mode(true);
        renderer.set_light_mode(true);
        ui.scroll_y = 1120.0;
        ui.scroll_target_y = 1120.0;
        ui.step_and_render_ex(&mut renderer, 0.016, false);
        ui.step_and_render_ex(&mut renderer, 0.016, false);
        assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
        assert!(ui.hit_regions.iter().any(|h| matches!(
            &h.action,
            UiAction::PluginOpenConfigFile(id) if id == "com.example.demo"
        )));
        assert!(ui
            .hit_regions
            .iter()
            .any(|h| matches!(h.action, UiAction::LayoutOpenFile)));
        assert!(ui
            .hit_regions
            .iter()
            .any(|h| matches!(h.action, UiAction::LayoutReload)));
        assert!(ui
            .hit_regions
            .iter()
            .any(|h| matches!(h.action, UiAction::LayoutResetDefault)));
        if let Some(ref dir) = proof_dir {
            renderer
                .save_backbuffer_to_png(&dir.join("plugins_center_layout_card_light_1280x820.png"))
                .expect("save plugins_center_layout_card_light_1280x820.png");
        }

        // Verify LayoutResetDefault clears custom layout back to Default
        ui.execute_action(UiAction::LayoutResetDefault);
        assert!(matches!(
            ui.ui_layout.active(false).source,
            crate::plugins::ui_layout::LayoutSource::Default
        ));

        drop(renderer);
        unsafe {
            use windows::Win32::System::Com::CoUninitialize;
            use windows::Win32::UI::WindowsAndMessaging::DestroyWindow;
            let _ = DestroyWindow(hwnd);
            if com_init {
                CoUninitialize();
            }
        }
    }
}
