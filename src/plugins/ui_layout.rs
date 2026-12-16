//! Declarative JSON UI slot layout engine (`layout.json`) with `ReadDirectoryChangesW`
//! hot-reload and non-destructive Safe Mode fallback.
//!
//! Controls ordering, visibility (`hidden`), and plugin button injection for four chrome surfaces:
//! - `sidebar` (`AppUi::draw_ipad_sidebar`)
//! - `top_floating_nav` (`AppUi::draw_top_floating_nav`)
//! - `player_bar` (`AppUi::draw_floating_mini_player`)
//! - `mini_capsule` (`AppUi::draw_minimal_now_playing_bar`)
//!
//! Hot-path rendering performs zero disk I/O, zero JSON parsing, and zero heap allocation:
//! `UiLayoutManager::poll_hot_reload` checks a single `AtomicBool` and atomically swaps an
//! `Arc<ResolvedUiLayout>` only when the file changes (debounced).

use crate::d2d_renderer::SfIcon;
use crate::plugins::discovery::is_reparse_point;
use crate::plugins::js_host::PluginMenuTarget;
use crate::plugins::secret_store::{
    atomic_write_bytes, ensure_not_prod_appdata_in_sandbox, read_bounded_utf8_file,
};
use crate::plugins::PluginId;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Current supported `schema_version` for `layout.json`.
pub const UI_LAYOUT_SCHEMA_VERSION: u32 = 1;
/// Hard byte cap enforced when reading `layout.json` from disk.
pub const MAX_LAYOUT_FILE_BYTES: usize = 256 * 1024;
/// Maximum character count preserved for a plugin button label.
pub const MAX_PLUGIN_LABEL_CHARS: usize = 32;
/// Debounce window applied after a filesystem notification before re-reading `layout.json`.
const HOT_RELOAD_DEBOUNCE: Duration = Duration::from_millis(65);

pub const MAX_PLUGIN_BUTTONS_SIDEBAR: usize = 16;
pub const MAX_PLUGIN_BUTTONS_TOP_LEFT: usize = 6;
pub const MAX_PLUGIN_BUTTONS_TOP_RIGHT: usize = 8;
pub const MAX_PLUGIN_BUTTONS_PLAYER_LEFT: usize = 4;
pub const MAX_PLUGIN_BUTTONS_PLAYER_RIGHT: usize = 4;
pub const MAX_PLUGIN_BUTTONS_MINI: usize = 2;

pub const SIDEBAR_SECTION_DEFAULTS: [&str; 4] =
    ["primary", "library", "playlists", "bili_seasons"];
pub const SIDEBAR_PRIMARY_DEFAULTS: [&str; 4] = ["home", "browse", "radio", "viz"];
pub const SIDEBAR_LIBRARY_DEFAULTS: [&str; 7] = [
    "lib_recent",
    "lib_artists",
    "lib_albums",
    "lib_songs",
    "lib_foryou",
    "lib_local",
    "lib_dl",
];
pub const SIDEBAR_LIBRARY_BILI_DEFAULTS: [&str; 4] = [
    "bili_lib_history",
    "bili_lib_following",
    "bili_lib_dynamic",
    "bili_lib_sleep",
];
pub const TOP_NAV_LEFT_DEFAULTS: [&str; 2] = ["sidebar_toggle", "back"];
pub const TOP_NAV_RIGHT_DEFAULTS: [&str; 5] = [
    "heartbeat",
    "listen_together",
    "fullscreen",
    "minimal_mode",
    "settings",
];
pub const TOP_NAV_WINDOW_DEFAULTS: [&str; 3] = ["minimize", "maximize", "close"];
pub const PLAYER_BAR_LEFT_DEFAULTS: [&str; 5] =
    ["shuffle", "prev", "play_pause", "next", "repeat"];
pub const PLAYER_BAR_RIGHT_DEFAULTS: [&str; 4] = ["more", "desktop_lyrics", "lyrics", "queue"];
pub const MINI_CAPSULE_DEFAULTS: [&str; 3] = ["cover", "meta", "play_pause"];

static NEXT_LAYOUT_REV: AtomicU64 = AtomicU64::new(1);

fn next_revision() -> u64 {
    NEXT_LAYOUT_REV.fetch_add(1, Ordering::Relaxed)
}

fn default_schema_version() -> u32 {
    UI_LAYOUT_SCHEMA_VERSION
}

fn default_plugin_entry_type() -> String {
    "plugin".to_string()
}

// ============================================================================
// Declarative On-Disk Schema (`layout.json`)
// ============================================================================

/// Top-level `layout.json` document.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UiLayoutConfig {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    pub sidebar: SidebarLayoutSpec,
    pub top_floating_nav: TopFloatingNavLayoutSpec,
    pub player_bar: PlayerBarLayoutSpec,
    pub mini_capsule: MiniCapsuleLayoutSpec,
}

impl Default for UiLayoutConfig {
    fn default() -> Self {
        Self {
            schema_version: UI_LAYOUT_SCHEMA_VERSION,
            sidebar: SidebarLayoutSpec::default(),
            top_floating_nav: TopFloatingNavLayoutSpec::default(),
            player_bar: PlayerBarLayoutSpec::default(),
            mini_capsule: MiniCapsuleLayoutSpec::default(),
        }
    }
}

/// Slot specification for the left sidebar (`draw_ipad_sidebar`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SidebarLayoutSpec {
    pub sections: Vec<String>,
    pub primary: Vec<SlotEntry>,
    pub library: Vec<SlotEntry>,
    pub hidden: Vec<String>,
}

/// Slot specification for the top floating navigation bar (`draw_top_floating_nav`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TopFloatingNavLayoutSpec {
    pub left: Vec<SlotEntry>,
    pub right: Vec<SlotEntry>,
    pub window_controls: Vec<String>,
    pub hidden: Vec<String>,
}

/// Slot specification for the floating bottom playback bar (`draw_floating_mini_player`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PlayerBarLayoutSpec {
    pub left: Vec<SlotEntry>,
    pub right: Vec<SlotEntry>,
    pub hidden: Vec<String>,
}

/// Slot specification for the Minimal Mode now-playing capsule (`draw_minimal_now_playing_bar`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MiniCapsuleLayoutSpec {
    pub order: Vec<SlotEntry>,
    pub hidden: Vec<String>,
}

/// Single entry inside a reorderable slot list: either a built-in ID string or an inline plugin button.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SlotEntry {
    Builtin(String),
    Plugin(PluginSlotButton),
}

/// Declarative plugin action button injected directly into a UI chrome slot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PluginSlotButton {
    #[serde(rename = "type", default = "default_plugin_entry_type")]
    pub entry_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub plugin_id: String,
    pub action_id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default)]
    pub show_label: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
}

impl Default for PluginSlotButton {
    fn default() -> Self {
        Self {
            entry_type: default_plugin_entry_type(),
            id: None,
            plugin_id: String::new(),
            action_id: String::new(),
            label: String::new(),
            icon: None,
            show_label: false,
            target: None,
        }
    }
}

// ============================================================================
// Resolved Zero-Allocation Runtime Snapshot
// ============================================================================

/// Validated, pre-parsed plugin button ready for immediate rendering.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedPluginButton {
    pub id: String,
    pub plugin_id: String,
    pub action_id: String,
    pub label: String,
    pub icon: SfIcon,
    pub show_label: bool,
    pub target: PluginMenuTarget,
}

/// Single resolved slot element (built-in slots store `&'static str` to avoid allocations).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResolvedSlot {
    Builtin(&'static str),
    Plugin(ResolvedPluginButton),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedSidebarLayout {
    pub sections: Vec<&'static str>,
    pub primary: Vec<ResolvedSlot>,
    pub library_standard: Vec<ResolvedSlot>,
    pub library_bilibili: Vec<ResolvedSlot>,
    pub hidden_keys: HashSet<String>,
    pub hide_edit: bool,
    pub hide_collapse: bool,
    pub hide_search: bool,
    pub hide_footer: bool,
}

impl ResolvedSidebarLayout {
    #[inline]
    pub fn is_hidden(&self, key: &str) -> bool {
        self.hidden_keys.contains(key)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedTopNavLayout {
    pub left: Vec<ResolvedSlot>,
    pub right: Vec<ResolvedSlot>,
    pub window_controls: Vec<&'static str>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedPlayerBarLayout {
    pub left: Vec<ResolvedSlot>,
    pub right: Vec<ResolvedSlot>,
    pub hide_cover: bool,
    pub hide_progress: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedMiniCapsuleLayout {
    pub order: Vec<ResolvedSlot>,
}

/// Provenance of the currently active [`ResolvedUiLayout`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LayoutSource {
    /// No `layout.json` present (or using the built-in template without overrides).
    Default,
    /// Successfully loaded and validated from `layout.json`.
    Custom,
    /// Safe Mode active: `layout.json` was left untouched on disk and bypassed.
    SafeModeFallback,
    /// `layout.json` failed validation or JSON parsing; built-in default is active.
    ErrorFallback(String),
}

/// Immutable, `Arc`-shared UI layout snapshot consumed by the Direct2D render loop.
#[derive(Clone, Debug)]
pub struct ResolvedUiLayout {
    pub revision: u64,
    pub source: LayoutSource,
    pub warnings: Vec<String>,
    pub is_custom: bool,
    pub sidebar: ResolvedSidebarLayout,
    pub top_floating_nav: ResolvedTopNavLayout,
    pub player_bar: ResolvedPlayerBarLayout,
    pub mini_capsule: ResolvedMiniCapsuleLayout,
}

impl ResolvedUiLayout {
    /// Constructs the canonical built-in default layout matching AM-Light's original geometry.
    pub fn default_with_source(source: LayoutSource) -> Self {
        Self {
            revision: next_revision(),
            source,
            warnings: Vec::new(),
            is_custom: false,
            sidebar: ResolvedSidebarLayout {
                sections: SIDEBAR_SECTION_DEFAULTS.to_vec(),
                primary: SIDEBAR_PRIMARY_DEFAULTS
                    .iter()
                    .copied()
                    .map(ResolvedSlot::Builtin)
                    .collect(),
                library_standard: SIDEBAR_LIBRARY_DEFAULTS
                    .iter()
                    .copied()
                    .map(ResolvedSlot::Builtin)
                    .collect(),
                library_bilibili: SIDEBAR_LIBRARY_BILI_DEFAULTS
                    .iter()
                    .copied()
                    .map(ResolvedSlot::Builtin)
                    .collect(),
                hidden_keys: HashSet::new(),
                hide_edit: false,
                hide_collapse: false,
                hide_search: false,
                hide_footer: false,
            },
            top_floating_nav: ResolvedTopNavLayout {
                left: TOP_NAV_LEFT_DEFAULTS
                    .iter()
                    .copied()
                    .map(ResolvedSlot::Builtin)
                    .collect(),
                right: TOP_NAV_RIGHT_DEFAULTS
                    .iter()
                    .copied()
                    .map(ResolvedSlot::Builtin)
                    .collect(),
                window_controls: TOP_NAV_WINDOW_DEFAULTS.to_vec(),
            },
            player_bar: ResolvedPlayerBarLayout {
                left: PLAYER_BAR_LEFT_DEFAULTS
                    .iter()
                    .copied()
                    .map(ResolvedSlot::Builtin)
                    .collect(),
                right: PLAYER_BAR_RIGHT_DEFAULTS
                    .iter()
                    .copied()
                    .map(ResolvedSlot::Builtin)
                    .collect(),
                hide_cover: false,
                hide_progress: false,
            },
            mini_capsule: ResolvedMiniCapsuleLayout {
                order: MINI_CAPSULE_DEFAULTS
                    .iter()
                    .copied()
                    .map(ResolvedSlot::Builtin)
                    .collect(),
            },
        }
    }

    pub fn default_builtin() -> Self {
        Self::default_with_source(LayoutSource::Default)
    }
}

/// Resolves a case-insensitive icon name (ignoring `_`, `-`, and whitespace) to an [`SfIcon`].
pub fn resolve_icon_name(raw: Option<&str>) -> SfIcon {
    let Some(raw) = raw else {
        return SfIcon::Sparkles;
    };
    let norm: String = raw
        .chars()
        .filter(|c| !matches!(c, '_' | '-' | ' ' | '\t'))
        .map(|c| c.to_ascii_lowercase())
        .collect();
    match norm.as_str() {
        "house" | "home" => SfIcon::House,
        "grid" | "browse" => SfIcon::Grid,
        "radio" => SfIcon::Radio,
        "visualizer" | "viz" => SfIcon::Visualizer,
        "clock" | "history" | "recent" => SfIcon::Clock,
        "mic" | "artist" | "artists" => SfIcon::Mic,
        "albums" | "album" => SfIcon::Albums,
        "musicnote" | "note" | "music" | "song" | "songs" => SfIcon::MusicNote,
        "person" | "personsquare" | "user" | "foryou" => SfIcon::PersonSquare,
        "download" | "downloadcircle" => SfIcon::DownloadCircle,
        "playlist" | "playlistgrid" => SfIcon::PlaylistGrid,
        "star" | "favorite" => SfIcon::Star,
        "search" => SfIcon::Search,
        "sidebar" | "sidebarleft" => SfIcon::SidebarLeft,
        "play" => SfIcon::Play,
        "pause" => SfIcon::Pause,
        "prev" | "previous" => SfIcon::Prev,
        "next" => SfIcon::Next,
        "shuffle" => SfIcon::Shuffle,
        "repeat" => SfIcon::Repeat,
        "repeatone" => SfIcon::RepeatOne,
        "translate" => SfIcon::Translate,
        "lyrics" | "lyricsbubble" => SfIcon::LyricsBubble,
        "queue" | "queuelist" => SfIcon::QueueList,
        "more" | "moredots" => SfIcon::MoreDots,
        "plus" | "add" => SfIcon::Plus,
        "check" => SfIcon::Check,
        "gear" | "settings" => SfIcon::Gear,
        "speaker" | "volume" | "audio" => SfIcon::Speaker,
        "folder" | "local" => SfIcon::Folder,
        "trash" | "delete" => SfIcon::Trash,
        "refresh" | "reload" => SfIcon::Refresh,
        "sparklesoutline" => SfIcon::SparklesOutline,
        "fullscreen" | "fullscreenenter" => SfIcon::FullscreenEnter,
        "fullscreenexit" => SfIcon::FullscreenExit,
        "minimal" | "minimalmode" => SfIcon::MinimalMode,
        "expand" | "expandwindow" => SfIcon::ExpandWindow,
        "cloud" | "neteasecloud" => SfIcon::NetEaseCloud,
        "upload" | "uploadcloud" => SfIcon::UploadCloud,
        "people" | "listentogether" | "listentogetherpeople" => SfIcon::ListenTogetherPeople,
        "heartbeat" | "heart" => SfIcon::Heartbeat,
        "comment" | "comments" => SfIcon::Comment,
        "thumbup" | "like" => SfIcon::ThumbUp,
        "sun" | "light" => SfIcon::Sun,
        "moon" | "dark" => SfIcon::Moon,
        "monitor" | "system" => SfIcon::Monitor,
        "layers" | "plugins" | "plugin" => SfIcon::Layers,
        "box" | "squarebox" => SfIcon::SquareBox,
        "alignleft" => SfIcon::AlignLeft,
        "aligncenter" => SfIcon::AlignCenter,
        "alignright" => SfIcon::AlignRight,
        _ => SfIcon::Sparkles,
    }
}

fn parse_menu_target(raw: Option<&str>) -> PluginMenuTarget {
    match raw.map(str::trim).unwrap_or("").to_ascii_lowercase().as_str() {
        "track" => PluginMenuTarget::Track,
        "playlist" => PluginMenuTarget::Playlist,
        "album" => PluginMenuTarget::Album,
        "status_pill" | "statuspill" => PluginMenuTarget::StatusPill,
        _ => PluginMenuTarget::NowPlaying,
    }
}

fn normalize_hidden_set(list: &[String]) -> HashSet<String> {
    list.iter()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect()
}

fn resolve_builtin_only(
    entries: &[String],
    defaults: &[&'static str],
    hidden: &HashSet<String>,
    scope: &str,
    warnings: &mut Vec<String>,
) -> Vec<&'static str> {
    let mut out = Vec::with_capacity(defaults.len());
    let mut seen: HashSet<&'static str> = HashSet::new();
    for raw in entries {
        let key = raw.trim().to_ascii_lowercase();
        if key.is_empty() {
            continue;
        }
        if let Some(&canonical) = defaults.iter().find(|&&d| d == key) {
            if seen.insert(canonical) && !hidden.contains(canonical) {
                out.push(canonical);
            }
        } else {
            warnings.push(format!("{scope}: 忽略未知槽位 '{raw}'"));
        }
    }
    for &canonical in defaults {
        if seen.insert(canonical) && !hidden.contains(canonical) {
            out.push(canonical);
        }
    }
    out
}

fn validate_plugin_button(
    btn: &PluginSlotButton,
    scope: &str,
    warnings: &mut Vec<String>,
) -> Option<ResolvedPluginButton> {
    if !btn.entry_type.trim().is_empty()
        && !btn.entry_type.trim().eq_ignore_ascii_case("plugin")
    {
        warnings.push(format!(
            "{scope}: 忽略不支持的槽位对象 type='{}'",
            btn.entry_type
        ));
        return None;
    }
    let pid = match PluginId::parse(btn.plugin_id.trim()) {
        Ok(id) => id.as_str().to_string(),
        Err(err) => {
            warnings.push(format!(
                "{scope}: 插件按钮 plugin_id 无效 ('{}'): {err}",
                btn.plugin_id
            ));
            return None;
        }
    };
    let action_id = btn.action_id.trim().to_string();
    if action_id.is_empty() || action_id.len() > 128 {
        warnings.push(format!("{scope}: 插件 '{pid}' 按钮缺少有效 action_id"));
        return None;
    }
    let id = btn
        .id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_else(|| format!("plugin:{pid}:{}", action_id.to_ascii_lowercase()));
    let label_src = btn.label.trim();
    let label: String = if label_src.is_empty() {
        action_id.chars().take(MAX_PLUGIN_LABEL_CHARS).collect()
    } else {
        label_src.chars().take(MAX_PLUGIN_LABEL_CHARS).collect()
    };
    Some(ResolvedPluginButton {
        id,
        plugin_id: pid,
        action_id,
        label,
        icon: resolve_icon_name(btn.icon.as_deref()),
        show_label: btn.show_label,
        target: parse_menu_target(btn.target.as_deref()),
    })
}

fn resolve_slot_list(
    entries: &[SlotEntry],
    defaults: &[&'static str],
    silently_skip_builtins: &[&'static str],
    hidden: &HashSet<String>,
    max_plugins: usize,
    scope: &str,
    warnings: &mut Vec<String>,
) -> Vec<ResolvedSlot> {
    let mut out = Vec::with_capacity(defaults.len() + entries.len().min(max_plugins));
    let mut seen_builtins: HashSet<&'static str> = HashSet::new();
    let mut seen_plugins: HashSet<String> = HashSet::new();
    let mut plugin_count = 0usize;

    for entry in entries {
        match entry {
            SlotEntry::Builtin(raw) => {
                let key = raw.trim().to_ascii_lowercase();
                if key.is_empty() {
                    continue;
                }
                if let Some(&canonical) = defaults.iter().find(|&&d| d == key) {
                    if seen_builtins.insert(canonical) && !hidden.contains(canonical) {
                        out.push(ResolvedSlot::Builtin(canonical));
                    }
                } else if !silently_skip_builtins.iter().any(|&s| s == key) {
                    warnings.push(format!("{scope}: 忽略未知槽位 '{raw}'"));
                }
            }
            SlotEntry::Plugin(btn) => {
                if let Some(resolved) = validate_plugin_button(btn, scope, warnings) {
                    if !seen_plugins.insert(resolved.id.clone()) {
                        continue;
                    }
                    if hidden.contains(&resolved.id) {
                        continue;
                    }
                    if plugin_count >= max_plugins {
                        warnings.push(format!(
                            "{scope}: 插件按钮数量超出上限 ({max_plugins})，已忽略 '{}'",
                            resolved.id
                        ));
                        continue;
                    }
                    plugin_count += 1;
                    out.push(ResolvedSlot::Plugin(resolved));
                }
            }
        }
    }

    for &canonical in defaults {
        if seen_builtins.insert(canonical) && !hidden.contains(canonical) {
            out.push(ResolvedSlot::Builtin(canonical));
        }
    }
    out
}

/// Parses and resolves raw `layout.json` UTF-8 text into a [`ResolvedUiLayout`].
pub fn parse_and_resolve_layout(raw: &str) -> Result<ResolvedUiLayout, String> {
    let cfg: UiLayoutConfig = serde_json::from_str(raw.trim_start_matches('\u{feff}'))
        .map_err(|e| format!("解析 layout.json 失败: {e}"))?;
    if cfg.schema_version != UI_LAYOUT_SCHEMA_VERSION {
        return Err(format!(
            "不支持的 layout.json schema_version: {}（需要 {UI_LAYOUT_SCHEMA_VERSION}）",
            cfg.schema_version
        ));
    }
    Ok(resolve_layout_config(&cfg))
}

/// Resolves an already-deserialized [`UiLayoutConfig`] into a [`ResolvedUiLayout`].
pub fn resolve_layout_config(cfg: &UiLayoutConfig) -> ResolvedUiLayout {
    let mut warnings = Vec::new();

    let sb_hidden = normalize_hidden_set(&cfg.sidebar.hidden);
    let sidebar = ResolvedSidebarLayout {
        sections: resolve_builtin_only(
            &cfg.sidebar.sections,
            &SIDEBAR_SECTION_DEFAULTS,
            &sb_hidden,
            "sidebar.sections",
            &mut warnings,
        ),
        primary: resolve_slot_list(
            &cfg.sidebar.primary,
            &SIDEBAR_PRIMARY_DEFAULTS,
            &[],
            &sb_hidden,
            MAX_PLUGIN_BUTTONS_SIDEBAR,
            "sidebar.primary",
            &mut warnings,
        ),
        library_standard: resolve_slot_list(
            &cfg.sidebar.library,
            &SIDEBAR_LIBRARY_DEFAULTS,
            &SIDEBAR_LIBRARY_BILI_DEFAULTS,
            &sb_hidden,
            MAX_PLUGIN_BUTTONS_SIDEBAR,
            "sidebar.library",
            &mut warnings,
        ),
        library_bilibili: resolve_slot_list(
            &cfg.sidebar.library,
            &SIDEBAR_LIBRARY_BILI_DEFAULTS,
            &SIDEBAR_LIBRARY_DEFAULTS,
            &sb_hidden,
            MAX_PLUGIN_BUTTONS_SIDEBAR,
            "sidebar.library",
            &mut warnings,
        ),
        hide_edit: sb_hidden.contains("edit"),
        hide_collapse: sb_hidden.contains("collapse"),
        hide_search: sb_hidden.contains("search"),
        hide_footer: sb_hidden.contains("footer"),
        hidden_keys: sb_hidden,
    };

    let tn_hidden = normalize_hidden_set(&cfg.top_floating_nav.hidden);
    let top_floating_nav = ResolvedTopNavLayout {
        left: resolve_slot_list(
            &cfg.top_floating_nav.left,
            &TOP_NAV_LEFT_DEFAULTS,
            &[],
            &tn_hidden,
            MAX_PLUGIN_BUTTONS_TOP_LEFT,
            "top_floating_nav.left",
            &mut warnings,
        ),
        right: resolve_slot_list(
            &cfg.top_floating_nav.right,
            &TOP_NAV_RIGHT_DEFAULTS,
            &[],
            &tn_hidden,
            MAX_PLUGIN_BUTTONS_TOP_RIGHT,
            "top_floating_nav.right",
            &mut warnings,
        ),
        window_controls: resolve_builtin_only(
            &cfg.top_floating_nav.window_controls,
            &TOP_NAV_WINDOW_DEFAULTS,
            &tn_hidden,
            "top_floating_nav.window_controls",
            &mut warnings,
        ),
    };

    let pb_hidden = normalize_hidden_set(&cfg.player_bar.hidden);
    let player_bar = ResolvedPlayerBarLayout {
        left: resolve_slot_list(
            &cfg.player_bar.left,
            &PLAYER_BAR_LEFT_DEFAULTS,
            &[],
            &pb_hidden,
            MAX_PLUGIN_BUTTONS_PLAYER_LEFT,
            "player_bar.left",
            &mut warnings,
        ),
        right: resolve_slot_list(
            &cfg.player_bar.right,
            &PLAYER_BAR_RIGHT_DEFAULTS,
            &[],
            &pb_hidden,
            MAX_PLUGIN_BUTTONS_PLAYER_RIGHT,
            "player_bar.right",
            &mut warnings,
        ),
        hide_cover: pb_hidden.contains("cover"),
        hide_progress: pb_hidden.contains("progress"),
    };

    let mc_hidden = normalize_hidden_set(&cfg.mini_capsule.hidden);
    let mini_capsule = ResolvedMiniCapsuleLayout {
        order: resolve_slot_list(
            &cfg.mini_capsule.order,
            &MINI_CAPSULE_DEFAULTS,
            &[],
            &mc_hidden,
            MAX_PLUGIN_BUTTONS_MINI,
            "mini_capsule.order",
            &mut warnings,
        ),
    };

    ResolvedUiLayout {
        revision: next_revision(),
        source: LayoutSource::Custom,
        warnings,
        is_custom: true,
        sidebar,
        top_floating_nav,
        player_bar,
        mini_capsule,
    }
}

/// Returns a complete, ready-to-edit default `layout.json` template string.
pub fn default_layout_json_pretty() -> String {
    let cfg = UiLayoutConfig {
        schema_version: UI_LAYOUT_SCHEMA_VERSION,
        sidebar: SidebarLayoutSpec {
            sections: SIDEBAR_SECTION_DEFAULTS
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
            primary: SIDEBAR_PRIMARY_DEFAULTS
                .iter()
                .map(|s| SlotEntry::Builtin((*s).to_string()))
                .collect(),
            library: SIDEBAR_LIBRARY_DEFAULTS
                .iter()
                .map(|s| SlotEntry::Builtin((*s).to_string()))
                .collect(),
            hidden: Vec::new(),
        },
        top_floating_nav: TopFloatingNavLayoutSpec {
            left: TOP_NAV_LEFT_DEFAULTS
                .iter()
                .map(|s| SlotEntry::Builtin((*s).to_string()))
                .collect(),
            right: TOP_NAV_RIGHT_DEFAULTS
                .iter()
                .map(|s| SlotEntry::Builtin((*s).to_string()))
                .collect(),
            window_controls: TOP_NAV_WINDOW_DEFAULTS
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
            hidden: Vec::new(),
        },
        player_bar: PlayerBarLayoutSpec {
            left: PLAYER_BAR_LEFT_DEFAULTS
                .iter()
                .map(|s| SlotEntry::Builtin((*s).to_string()))
                .collect(),
            right: PLAYER_BAR_RIGHT_DEFAULTS
                .iter()
                .map(|s| SlotEntry::Builtin((*s).to_string()))
                .collect(),
            hidden: Vec::new(),
        },
        mini_capsule: MiniCapsuleLayoutSpec {
            order: MINI_CAPSULE_DEFAULTS
                .iter()
                .map(|s| SlotEntry::Builtin((*s).to_string()))
                .collect(),
            hidden: Vec::new(),
        },
    };
    serde_json::to_string_pretty(&cfg).unwrap_or_else(|_| "{\"schema_version\":1}".to_string())
}

/// Writes the default `layout.json` template atomically if `path` does not exist yet (or always when `overwrite`).
pub fn write_default_layout_template(path: &Path, overwrite: bool) -> Result<(), String> {
    ensure_not_prod_appdata_in_sandbox(path)?;
    if !overwrite && path.exists() {
        return Ok(());
    }
    if let Ok(meta) = std::fs::symlink_metadata(path) {
        if is_reparse_point(&meta) {
            return Err(format!("拒绝写入符号链接或目录联接: {}", path.display()));
        }
    }
    let json = default_layout_json_pretty();
    atomic_write_bytes(path, json.as_bytes())
}

// ============================================================================
// Overlapped `ReadDirectoryChangesW` Single-File Hot-Reload Watcher
// ============================================================================

#[cfg(target_os = "windows")]
struct LayoutFileWatcher {
    stop_flag: Arc<AtomicBool>,
    stop_event: isize,
    thread: Option<std::thread::JoinHandle<()>>,
}

#[cfg(target_os = "windows")]
impl LayoutFileWatcher {
    fn start(
        layout_path: &Path,
        dirty: Arc<AtomicBool>,
        wake_hwnd: usize,
    ) -> Result<Self, String> {
        use std::ffi::c_void;
        use std::os::windows::ffi::OsStrExt;
        use windows::core::PCWSTR;
        use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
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

        let parent = layout_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .ok_or_else(|| "layout.json 缺少父目录".to_string())?;
        let target_name = layout_path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| "layout.json 文件名无效".to_string())?
            .to_ascii_lowercase();

        ensure_not_prod_appdata_in_sandbox(layout_path)?;
        if !parent.is_dir() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("创建布局目录失败 ({}): {e}", parent.display()))?;
        }

        let wide: Vec<u16> = parent
            .as_os_str()
            .encode_wide()
            .chain(Some(0))
            .collect();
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
        .map_err(|e| format!("CreateFileW({}) 失败: {e}", parent.display()))?;

        let io_raw = match unsafe { CreateEventW(None, true, false, None) } {
            Ok(h) => h,
            Err(e) => {
                unsafe {
                    let _ = CloseHandle(dir_raw);
                }
                return Err(format!("CreateEventW(io) 失败: {e}"));
            }
        };
        let stop_raw = match unsafe { CreateEventW(None, true, false, None) } {
            Ok(h) => h,
            Err(e) => {
                unsafe {
                    let _ = CloseHandle(io_raw);
                    let _ = CloseHandle(dir_raw);
                }
                return Err(format!("CreateEventW(stop) 失败: {e}"));
            }
        };

        let dir_val = dir_raw.0 as isize;
        let io_val = io_raw.0 as isize;
        let stop_val = stop_raw.0 as isize;
        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop_flag);
        let notify_filter =
            FILE_NOTIFY_CHANGE_LAST_WRITE | FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_SIZE;

        let thread = std::thread::Builder::new()
            .name("ui-layout-watch".to_string())
            .stack_size(256 * 1024)
            .spawn(move || {
                let dir_h = HANDLE(dir_val as *mut c_void);
                let io_h = HANDLE(io_val as *mut c_void);
                let stop_h = HANDLE(stop_val as *mut c_void);
                let wait_handles = [stop_h, io_h];
                let mut buf = vec![0u32; 2048];
                let buf_bytes = (buf.len() * std::mem::size_of::<u32>()) as u32;
                let mut overlapped = Box::new(OVERLAPPED::default());

                loop {
                    if stop_bg.load(Ordering::Acquire) {
                        break;
                    }
                    unsafe {
                        let _ = ResetEvent(io_h);
                        *overlapped = OVERLAPPED::default();
                        overlapped.hEvent = io_h;
                        if ReadDirectoryChangesW(
                            dir_h,
                            buf.as_mut_ptr() as *mut c_void,
                            buf_bytes,
                            false,
                            notify_filter,
                            None,
                            Some(&mut *overlapped),
                            None,
                        )
                        .is_err()
                        {
                            break;
                        }
                        let wait = WaitForMultipleObjects(&wait_handles, false, INFINITE);
                        if wait == WAIT_OBJECT_0 || stop_bg.load(Ordering::Acquire) {
                            let _ = CancelIoEx(dir_h, Some(&*overlapped));
                            let mut cancelled = 0u32;
                            let _ = GetOverlappedResult(dir_h, &*overlapped, &mut cancelled, true);
                            break;
                        }
                        let mut bytes_transferred = 0u32;
                        if GetOverlappedResult(dir_h, &*overlapped, &mut bytes_transferred, false)
                            .is_err()
                            || bytes_transferred == 0
                        {
                            continue;
                        }
                        let base = buf.as_ptr() as *const u8;
                        let total = (bytes_transferred as usize).min(buf_bytes as usize);
                        let mut offset = 0usize;
                        let mut matched = false;
                        while offset + std::mem::size_of::<FILE_NOTIFY_INFORMATION>() <= total {
                            let info = &*(base.add(offset) as *const FILE_NOTIFY_INFORMATION);
                            let name_bytes = info.FileNameLength as usize;
                            let name_off = offset
                                + std::mem::offset_of!(FILE_NOTIFY_INFORMATION, FileName);
                            if name_off + name_bytes <= total && name_bytes % 2 == 0 {
                                let slice = std::slice::from_raw_parts(
                                    base.add(name_off) as *const u16,
                                    name_bytes / 2,
                                );
                                let fname = String::from_utf16_lossy(slice);
                                if fname.eq_ignore_ascii_case(&target_name) {
                                    matched = true;
                                    break;
                                }
                            }
                            if info.NextEntryOffset == 0 {
                                break;
                            }
                            offset = offset.saturating_add(info.NextEntryOffset as usize);
                        }
                        if matched {
                            dirty.store(true, Ordering::Release);
                            if wake_hwnd != 0 {
                                crate::app_ui::AppUi::post_ui_wake(wake_hwnd);
                            }
                        }
                    }
                }
                unsafe {
                    let _ = CloseHandle(io_h);
                    let _ = CloseHandle(dir_h);
                }
            });

        match thread {
            Ok(handle) => Ok(Self {
                stop_flag,
                stop_event: stop_val,
                thread: Some(handle),
            }),
            Err(e) => {
                unsafe {
                    let _ = CloseHandle(stop_raw);
                    let _ = CloseHandle(io_raw);
                    let _ = CloseHandle(dir_raw);
                }
                Err(format!("启动 layout.json 监听线程失败: {e}"))
            }
        }
    }
}

#[cfg(target_os = "windows")]
impl Drop for LayoutFileWatcher {
    fn drop(&mut self) {
        use std::ffi::c_void;
        use windows::Win32::Foundation::{CloseHandle, HANDLE};
        use windows::Win32::System::Threading::SetEvent;
        self.stop_flag.store(true, Ordering::Release);
        let ev = HANDLE(self.stop_event as *mut c_void);
        unsafe {
            let _ = SetEvent(ev);
        }
        if let Some(th) = self.thread.take() {
            let _ = th.join();
        }
        unsafe {
            let _ = CloseHandle(ev);
        }
    }
}

// ============================================================================
// Manager (`UiLayoutManager`)
// ============================================================================

/// Owns the active `Arc<ResolvedUiLayout>`, Safe Mode default snapshot, and optional file watcher.
pub struct UiLayoutManager {
    path: Option<PathBuf>,
    current: Arc<ResolvedUiLayout>,
    safe_default: Arc<ResolvedUiLayout>,
    dirty: Arc<AtomicBool>,
    pending_since: Option<Instant>,
    #[cfg(target_os = "windows")]
    watcher: Option<LayoutFileWatcher>,
}

impl Default for UiLayoutManager {
    fn default() -> Self {
        Self::new_in_memory()
    }
}

impl UiLayoutManager {
    /// Creates an idle manager holding the built-in default layout with zero disk I/O or threads.
    pub fn new_in_memory() -> Self {
        Self {
            path: None,
            current: Arc::new(ResolvedUiLayout::default_builtin()),
            safe_default: Arc::new(ResolvedUiLayout::default_with_source(
                LayoutSource::SafeModeFallback,
            )),
            dirty: Arc::new(AtomicBool::new(false)),
            pending_since: None,
            #[cfg(target_os = "windows")]
            watcher: None,
        }
    }

    /// Attaches `path` (e.g. `%APPDATA%\AMLight\layout.json`), performs an initial load, and
    /// optionally starts the overlapped `ReadDirectoryChangesW` watcher.
    pub fn attach_file(&mut self, path: PathBuf, safe_mode: bool, watch: bool, wake_hwnd: usize) {
        self.stop_watching();
        self.path = Some(path.clone());
        self.reload_now(safe_mode);
        #[cfg(target_os = "windows")]
        if watch {
            match LayoutFileWatcher::start(&path, Arc::clone(&self.dirty), wake_hwnd) {
                Ok(w) => self.watcher = Some(w),
                Err(err) => {
                    crate::logger::warn("ui_layout", &err);
                }
            }
        }
        #[cfg(not(target_os = "windows"))]
        let _ = (watch, wake_hwnd);
    }

    /// Stops any active filesystem watcher thread without touching `layout.json` on disk.
    pub fn stop_watching(&mut self) {
        #[cfg(target_os = "windows")]
        {
            self.watcher = None;
        }
        self.dirty.store(false, Ordering::Release);
        self.pending_since = None;
    }

    /// Returns the attached `layout.json` path, if any.
    #[inline]
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// Returns the active layout snapshot (`safe_default` when `safe_mode` is active).
    #[inline]
    pub fn active(&self, safe_mode: bool) -> &Arc<ResolvedUiLayout> {
        if safe_mode {
            &self.safe_default
        } else {
            &self.current
        }
    }

    /// Applies an in-memory JSON string directly (useful for isolated tests and offscreen proofs).
    pub fn apply_json_str(&mut self, raw: &str) -> Result<Arc<ResolvedUiLayout>, String> {
        let resolved = Arc::new(parse_and_resolve_layout(raw)?);
        self.current = Arc::clone(&resolved);
        Ok(resolved)
    }

    /// Resets the in-memory layout to the built-in default (does not delete `layout.json`).
    pub fn reset_in_memory(&mut self) {
        self.current = Arc::new(ResolvedUiLayout::default_builtin());
    }

    /// Re-reads and validates the attached `layout.json` file (if present).
    /// Returns `true` when the layout snapshot revision changed.
    pub fn reload_now(&mut self, safe_mode: bool) -> bool {
        let Some(ref path) = self.path else {
            return false;
        };
        if ensure_not_prod_appdata_in_sandbox(path).is_err() {
            return false;
        }
        let next = match std::fs::symlink_metadata(path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if matches!(self.current.source, LayoutSource::Default) {
                    return false;
                }
                crate::logger::info("ui_layout", "layout.json removed; restored built-in default");
                ResolvedUiLayout::default_builtin()
            }
            Err(e) => {
                let msg = format!("读取 layout.json 失败: {e}");
                crate::logger::warn("ui_layout", &msg);
                ResolvedUiLayout::default_with_source(LayoutSource::ErrorFallback(msg))
            }
            Ok(meta) if is_reparse_point(&meta) => {
                let msg = "layout.json 不能是符号链接或目录联接，已回退默认布局".to_string();
                crate::logger::warn("ui_layout", &msg);
                ResolvedUiLayout::default_with_source(LayoutSource::ErrorFallback(msg))
            }
            Ok(_) => match read_bounded_utf8_file(path, MAX_LAYOUT_FILE_BYTES)
                .and_then(|raw| parse_and_resolve_layout(&raw))
            {
                Ok(resolved) => {
                    for w in &resolved.warnings {
                        crate::logger::warn("ui_layout", w);
                    }
                    crate::logger::info(
                        "ui_layout",
                        &format!(
                            "loaded layout.json (rev={}, warnings={}, safe_mode={safe_mode})",
                            resolved.revision,
                            resolved.warnings.len()
                        ),
                    );
                    resolved
                }
                Err(err) => {
                    crate::logger::warn("ui_layout", &err);
                    ResolvedUiLayout::default_with_source(LayoutSource::ErrorFallback(err))
                }
            },
        };
        self.current = Arc::new(next);
        true
    }

    /// Cheap per-frame poll (1 atomic load when idle). Reloads once the debounce window settles.
    #[inline]
    pub fn poll_hot_reload(&mut self, safe_mode: bool) -> bool {
        if !self.dirty.load(Ordering::Acquire) && self.pending_since.is_none() {
            return false;
        }
        self.poll_hot_reload_slow(safe_mode)
    }

    #[cold]
    fn poll_hot_reload_slow(&mut self, safe_mode: bool) -> bool {
        let now = Instant::now();
        if self.dirty.swap(false, Ordering::AcqRel) {
            self.pending_since = Some(now);
            return false;
        }
        if let Some(since) = self.pending_since {
            if now.duration_since(since) >= HOT_RELOAD_DEBOUNCE {
                self.pending_since = None;
                return self.reload_now(safe_mode);
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::ScopedTestDataDir;

    fn builtin_ids(slots: &[ResolvedSlot]) -> Vec<&str> {
        slots
            .iter()
            .filter_map(|s| match s {
                ResolvedSlot::Builtin(id) => Some(*id),
                ResolvedSlot::Plugin(_) => None,
            })
            .collect()
    }

    #[test]
    fn default_template_round_trips_with_exact_builtin_orders() {
        let raw = default_layout_json_pretty();
        let resolved = parse_and_resolve_layout(&raw).expect("default template must parse");
        assert!(resolved.warnings.is_empty(), "warnings: {:?}", resolved.warnings);
        assert_eq!(resolved.sidebar.sections, SIDEBAR_SECTION_DEFAULTS);
        assert_eq!(builtin_ids(&resolved.sidebar.primary), SIDEBAR_PRIMARY_DEFAULTS);
        assert_eq!(
            builtin_ids(&resolved.sidebar.library_standard),
            SIDEBAR_LIBRARY_DEFAULTS
        );
        assert_eq!(
            builtin_ids(&resolved.sidebar.library_bilibili),
            SIDEBAR_LIBRARY_BILI_DEFAULTS
        );
        assert_eq!(builtin_ids(&resolved.top_floating_nav.left), TOP_NAV_LEFT_DEFAULTS);
        assert_eq!(builtin_ids(&resolved.top_floating_nav.right), TOP_NAV_RIGHT_DEFAULTS);
        assert_eq!(
            resolved.top_floating_nav.window_controls,
            TOP_NAV_WINDOW_DEFAULTS
        );
        assert_eq!(builtin_ids(&resolved.player_bar.left), PLAYER_BAR_LEFT_DEFAULTS);
        assert_eq!(builtin_ids(&resolved.player_bar.right), PLAYER_BAR_RIGHT_DEFAULTS);
        assert_eq!(builtin_ids(&resolved.mini_capsule.order), MINI_CAPSULE_DEFAULTS);
    }

    #[test]
    fn reorder_hide_dedup_append_omitted_and_plugin_injection() {
        let raw = r#"{
            "schema_version": 1,
            "sidebar": {
                "sections": ["playlists", "primary"],
                "primary": [
                    "viz", "viz",
                    { "type": "plugin", "id": "note_btn", "plugin_id": "com.example.kit", "action_id": "save", "label": "记笔记", "icon": "star" }
                ],
                "hidden": ["radio", "search", "footer"]
            },
            "top_floating_nav": {
                "left": ["back"],
                "right": [
                    { "type": "plugin", "plugin_id": "com.example.kit", "action_id": "ping", "label": "Ping", "icon": "sparkles" },
                    "settings"
                ],
                "window_controls": ["close", "minimize"],
                "hidden": ["minimal_mode"]
            },
            "player_bar": {
                "left": ["play_pause", "prev", "next"],
                "hidden": ["shuffle", "cover", "progress"]
            },
            "mini_capsule": {
                "order": [
                    "play_pause",
                    "meta",
                    { "type": "plugin", "plugin_id": "com.example.kit", "action_id": "a1", "label": "1" },
                    { "type": "plugin", "plugin_id": "com.example.kit", "action_id": "a2", "label": "2" },
                    { "type": "plugin", "plugin_id": "com.example.kit", "action_id": "a3", "label": "3" }
                ],
                "hidden": ["cover"]
            }
        }"#;
        let r = parse_and_resolve_layout(raw).expect("valid custom layout");
        // Omitted sections/builtins append in default order; hidden items omitted.
        assert_eq!(
            r.sidebar.sections,
            vec!["playlists", "primary", "library", "bili_seasons"]
        );
        assert!(r.sidebar.hide_search && r.sidebar.hide_footer && !r.sidebar.hide_edit);
        assert_eq!(r.sidebar.primary.len(), 4); // viz, plugin, home, browse (radio hidden, dup viz dropped)
        assert!(matches!(r.sidebar.primary[0], ResolvedSlot::Builtin("viz")));
        assert!(matches!(r.sidebar.primary[1], ResolvedSlot::Plugin(ref b) if b.id == "note_btn" && b.icon == SfIcon::Star));

        assert_eq!(builtin_ids(&r.top_floating_nav.left), vec!["back", "sidebar_toggle"]);
        assert!(matches!(r.top_floating_nav.right[0], ResolvedSlot::Plugin(_)));
        assert_eq!(
            builtin_ids(&r.top_floating_nav.right),
            vec!["settings", "heartbeat", "listen_together", "fullscreen"]
        );
        assert_eq!(
            r.top_floating_nav.window_controls,
            vec!["close", "minimize", "maximize"]
        );

        assert!(r.player_bar.hide_cover && r.player_bar.hide_progress);
        assert_eq!(
            builtin_ids(&r.player_bar.left),
            vec!["play_pause", "prev", "next", "repeat"]
        );

        // Mini capsule caps plugin buttons at 2 (a3 dropped with warning).
        let mini_plugins = r
            .mini_capsule
            .order
            .iter()
            .filter(|s| matches!(s, ResolvedSlot::Plugin(_)))
            .count();
        assert_eq!(mini_plugins, MAX_PLUGIN_BUTTONS_MINI);
        assert_eq!(builtin_ids(&r.mini_capsule.order), vec!["play_pause", "meta"]);
        assert!(!r.warnings.is_empty());
    }

    #[test]
    fn invalid_schema_version_and_safe_mode_fallback_preserve_file() {
        let tmp = ScopedTestDataDir::temp_unique("ui_layout_safe");
        let path = tmp.root().join("layout.json");
        std::fs::write(&path, r#"{"schema_version": 99}"#).unwrap();

        let mut mgr = UiLayoutManager::new_in_memory();
        mgr.attach_file(path.clone(), false, false, 0);
        assert!(matches!(
            mgr.active(false).source,
            LayoutSource::ErrorFallback(_)
        ));
        assert_eq!(
            builtin_ids(&mgr.active(false).sidebar.primary),
            SIDEBAR_PRIMARY_DEFAULTS
        );

        std::fs::write(&path, r#"{"schema_version": 1, "sidebar": {"hidden": ["viz"]}}"#).unwrap();
        assert!(mgr.reload_now(false));
        assert_eq!(
            builtin_ids(&mgr.active(false).sidebar.primary),
            vec!["home", "browse", "radio"]
        );
        // Safe Mode bypasses custom layout without touching the file on disk.
        assert_eq!(mgr.active(true).source, LayoutSource::SafeModeFallback);
        assert_eq!(
            builtin_ids(&mgr.active(true).sidebar.primary),
            SIDEBAR_PRIMARY_DEFAULTS
        );
        assert!(path.is_file());
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn hot_reload_watcher_detects_disk_save() {
        let tmp = ScopedTestDataDir::temp_unique("ui_layout_watch");
        let path = tmp.root().join("layout.json");
        let mut mgr = UiLayoutManager::new_in_memory();
        mgr.attach_file(path.clone(), false, true, 0);
        assert_eq!(mgr.active(false).source, LayoutSource::Default);

        std::thread::sleep(Duration::from_millis(40));
        std::fs::write(
            &path,
            r#"{"schema_version":1,"top_floating_nav":{"hidden":["minimal_mode"]}}"#,
        )
        .unwrap();

        let deadline = Instant::now() + Duration::from_secs(3);
        let mut reloaded = false;
        while Instant::now() < deadline {
            if mgr.poll_hot_reload(false) {
                reloaded = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        mgr.stop_watching();
        assert!(reloaded, "expected ReadDirectoryChangesW to hot-reload layout.json");
        assert_eq!(mgr.active(false).source, LayoutSource::Custom);
        assert!(!builtin_ids(&mgr.active(false).top_floating_nav.right).contains(&"minimal_mode"));
    }
}
