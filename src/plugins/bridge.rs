//! Unified Phase 2b runtime coordinator connecting AM-Light's [`PluginRegistry`], resident
//! QuickJS 5-in-1 host ([`JsPluginHost`]), and async JSON-RPC subprocess manager
//! ([`RpcPluginManager`]) to live playback backends, lyrics, comments, context menus,
//! lifecycle hooks, and Settings actions.
//!
//! UI-thread guarantee: Direct2D render paths only read lock-free atomic fast-path flags and
//! brief `RwLock` snapshots of pre-fetched metadata; they never block on QuickJS or RPC I/O.

use crate::backends::{
    self, BackendCapabilities, BackendId, PlaybackBackend, TrackRecord,
};
use crate::comments::{
    self, CommentPlatform, CommentSortTab, CommentsPageResult, SongCommentItem, COMMENTS_PAGE_SIZE,
};
use crate::lyrics::{
    build_char_units_from_syllables, build_word_cjk_units_from_syllables, parse_any_lyrics_file,
    parse_lrc_lyrics, parse_ttml_lyrics, parse_yrc_lyrics, LyricLine, LyricSyllable, ParsedLyrics,
};
use crate::plugins::js_host::{
    JsMusicBackendAdapter, JsPluginHost, PluginCommentQuery, PluginCommentsPage,
    PluginLifecycleEvent, PluginLyricLine, PluginLyricWord, PluginLyricsDoc, PluginLyricsFormat,
    PluginLyricsQuery, PluginMenuItem, PluginMenuTarget, PluginTrack, HOT_HOOK_TIMEOUT,
    NETWORK_HOOK_TIMEOUT,
};
use crate::plugins::rpc_adapter::{
    RpcMusicBackendAdapter, RpcPluginConfig, RpcPluginManager,
};
use crate::plugins::{
    global_registry, safe_mode_policy, PluginCapability, PluginKind, PluginManifest,
    PluginRegistry, PluginRuntimeStatus, CIRCUIT_BREAKER_THRESHOLD,
};
use crate::theme::Color;
use once_cell::sync::Lazy;
use regex::Regex;
use serde_json::{json, Value as JsonValue};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, SyncSender};
use std::sync::{Arc, RwLock};
use std::time::Duration;

const ALL_MENU_TARGETS: [PluginMenuTarget; 5] = [
    PluginMenuTarget::Track,
    PluginMenuTarget::Playlist,
    PluginMenuTarget::Album,
    PluginMenuTarget::NowPlaying,
    PluginMenuTarget::StatusPill,
];

const EVENT_QUEUE_CAPACITY: usize = 256;
const MAX_MENU_ITEMS_PER_TARGET: usize = 32;

static HAS_MUSIC_BACKENDS: AtomicBool = AtomicBool::new(false);
static HAS_LYRICS_SOURCES: AtomicBool = AtomicBool::new(false);
static HAS_LYRICS_TRANSFORMS: AtomicBool = AtomicBool::new(false);
static HAS_COMMENT_SOURCES: AtomicBool = AtomicBool::new(false);
static HAS_EXTENSION_HOOKS: AtomicBool = AtomicBool::new(false);
static HAS_STATUS_PILLS: AtomicBool = AtomicBool::new(false);

static GLOBAL_RPC_MANAGER: Lazy<Arc<RpcPluginManager>> =
    Lazy::new(|| Arc::new(RpcPluginManager::new()));

/// Returns the process-wide [`RpcPluginManager`] used by the runtime bridge.
pub fn global_rpc_manager() -> &'static Arc<RpcPluginManager> {
    &GLOBAL_RPC_MANAGER
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PluginTransport {
    Js,
    Rpc,
}

#[derive(Clone, Debug)]
struct PluginEndpoint {
    id: String,
    name: String,
    short_label: String,
    transport: PluginTransport,
}

struct BridgeState {
    js_host: Option<Arc<JsPluginHost>>,
    rpc_mgr: Option<Arc<RpcPluginManager>>,
    use_global_registry: bool,
    registered_backend_keys: HashSet<String>,
    active_backends: Vec<(BackendId, String, String, Color)>,
    lyrics_sources: Vec<PluginEndpoint>,
    lyrics_transforms: Vec<PluginEndpoint>,
    comment_sources: Vec<PluginEndpoint>,
    extension_hooks: Vec<PluginEndpoint>,
    all_endpoints: HashMap<String, PluginTransport>,
    menu_cache: HashMap<PluginMenuTarget, Vec<PluginMenuItem>>,
    last_queue_event: Option<(usize, Option<usize>)>,
}

impl Default for BridgeState {
    fn default() -> Self {
        Self {
            js_host: None,
            rpc_mgr: None,
            use_global_registry: false,
            registered_backend_keys: HashSet::new(),
            active_backends: Vec::new(),
            lyrics_sources: Vec::new(),
            lyrics_transforms: Vec::new(),
            comment_sources: Vec::new(),
            extension_hooks: Vec::new(),
            all_endpoints: HashMap::new(),
            menu_cache: HashMap::new(),
            last_queue_event: None,
        }
    }
}

static GLOBAL_BRIDGE: Lazy<RwLock<BridgeState>> = Lazy::new(|| RwLock::new(BridgeState::default()));

enum WorkerJob {
    EmitEvent {
        js_host: Option<Arc<JsPluginHost>>,
        rpc_mgr: Option<Arc<RpcPluginManager>>,
        endpoints: Vec<PluginEndpoint>,
        event: PluginLifecycleEvent,
        use_global_reg: bool,
    },
    RefreshMenus {
        targets: Vec<(PluginMenuTarget, JsonValue)>,
        wake_hwnd: usize,
    },
    #[cfg(test)]
    Flush(mpsc::Sender<()>),
}

static EVENT_WORKER: Lazy<SyncSender<WorkerJob>> = Lazy::new(|| {
    let (tx, rx) = mpsc::sync_channel::<WorkerJob>(EVENT_QUEUE_CAPACITY);
    let _ = std::thread::Builder::new()
        .name("amlight-plugin-events".to_string())
        .spawn(move || {
            let rpc_rt = tokio::runtime::Builder::new_current_thread()
                .enable_time()
                .build()
                .ok();
            while let Ok(job) = rx.recv() {
                match job {
                    WorkerJob::EmitEvent {
                        js_host,
                        rpc_mgr,
                        endpoints,
                        event,
                        use_global_reg,
                    } => {
                        dispatch_event_blocking(
                            js_host.as_deref(),
                            rpc_mgr.as_deref(),
                            rpc_rt.as_ref(),
                            &endpoints,
                            &event,
                            use_global_reg,
                        );
                    }
                    WorkerJob::RefreshMenus { targets, wake_hwnd } => {
                        refresh_menu_targets_blocking(&targets, rpc_rt.as_ref());
                        wake_ui_window(wake_hwnd);
                    }
                    #[cfg(test)]
                    WorkerJob::Flush(done) => {
                        let _ = done.send(());
                    }
                }
            }
        });
    tx
});

#[inline]
fn wake_ui_window(wake_hwnd: usize) {
    #[cfg(target_os = "windows")]
    if wake_hwnd != 0 {
        crate::app_ui::AppUi::post_ui_wake(wake_hwnd);
    }
    #[cfg(not(target_os = "windows"))]
    let _ = wake_hwnd;
}

// ============================================================================
// O(1) Lock-Free Fast-Path Queries
// ============================================================================

#[inline]
pub fn has_music_backends() -> bool {
    HAS_MUSIC_BACKENDS.load(Ordering::Acquire)
}

#[inline]
pub fn has_lyrics_sources() -> bool {
    HAS_LYRICS_SOURCES.load(Ordering::Acquire)
}

#[inline]
pub fn has_lyrics_transforms() -> bool {
    HAS_LYRICS_TRANSFORMS.load(Ordering::Acquire)
}

#[inline]
pub fn has_comment_sources() -> bool {
    HAS_COMMENT_SOURCES.load(Ordering::Acquire)
}

#[inline]
pub fn has_extension_hooks() -> bool {
    HAS_EXTENSION_HOOKS.load(Ordering::Acquire)
}

#[inline]
pub fn has_status_pills() -> bool {
    HAS_STATUS_PILLS.load(Ordering::Acquire)
}

#[inline]
fn is_global_safe_mode() -> bool {
    safe_mode_policy().bypass_third_party_plugins
}

fn update_fast_flags(state: &BridgeState) {
    HAS_MUSIC_BACKENDS.store(!state.active_backends.is_empty(), Ordering::Release);
    HAS_LYRICS_SOURCES.store(!state.lyrics_sources.is_empty(), Ordering::Release);
    HAS_LYRICS_TRANSFORMS.store(!state.lyrics_transforms.is_empty(), Ordering::Release);
    HAS_COMMENT_SOURCES.store(!state.comment_sources.is_empty(), Ordering::Release);
    HAS_EXTENSION_HOOKS.store(!state.extension_hooks.is_empty(), Ordering::Release);
    let has_pills = state
        .menu_cache
        .get(&PluginMenuTarget::StatusPill)
        .is_some_and(|v| !v.is_empty());
    HAS_STATUS_PILLS.store(has_pills, Ordering::Release);
}

// ============================================================================
// Manifest Helpers
// ============================================================================

fn is_js_plugin_manifest(manifest: &PluginManifest) -> bool {
    match manifest.kind {
        PluginKind::ScriptJs | PluginKind::LyricsCanvas => true,
        PluginKind::Bundle => manifest
            .entry
            .as_deref()
            .is_some_and(|e| e.trim().to_ascii_lowercase().ends_with(".js")),
        _ => false,
    }
}

fn manifest_short_label(manifest: &PluginManifest, fallback_name: &str) -> String {
    manifest
        .extra
        .get("short_label")
        .and_then(JsonValue::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .unwrap_or_else(|| {
            let n = fallback_name.trim();
            if n.is_empty() {
                manifest.id.clone()
            } else {
                n.to_string()
            }
        })
}

fn parse_hex_color(raw: &str) -> Option<Color> {
    let hex = raw.trim().strip_prefix('#').unwrap_or(raw.trim());
    if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
    let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
    let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
    Some(Color::rgb(r, g, b))
}

fn manifest_accent_color(manifest: &PluginManifest) -> Color {
    manifest
        .extra
        .get("accent_color")
        .and_then(JsonValue::as_str)
        .and_then(parse_hex_color)
        .unwrap_or_else(|| PlaybackBackend::CustomSource.accent_color())
}

// ============================================================================
// Runtime Synchronization
// ============================================================================

/// Synchronizes the global [`JsPluginHost`], [`RpcPluginManager`], dynamic [`backends`], and
/// lock-free UI metadata snapshots from the global [`PluginRegistry`].
pub fn sync_runtime_from_registry() {
    sync_runtime_inner(global_registry(), JsPluginHost::global(), global_rpc_manager(), true);
}

/// Synchronizes an isolated `(reg, js_host, rpc_mgr)` tuple into the runtime bridge without
/// touching the process-wide `PluginRegistry` or host `%APPDATA%`.
pub fn sync_runtime_from(
    reg: &PluginRegistry,
    js_host: &Arc<JsPluginHost>,
    rpc_mgr: &Arc<RpcPluginManager>,
) {
    sync_runtime_inner(reg, js_host, rpc_mgr, false);
}

fn sync_runtime_inner(
    reg: &PluginRegistry,
    js_host: &Arc<JsPluginHost>,
    rpc_mgr: &Arc<RpcPluginManager>,
    use_global_registry: bool,
) {
    let prev_loaded_js: HashSet<String> = js_host.loaded_plugin_ids().into_iter().collect();
    let summaries = reg.list();
    let global_sm = is_global_safe_mode();

    // 1. Sync JS slots (also honors Safe Mode & effective enablement).
    let js_errors = if global_sm {
        for id in &prev_loaded_js {
            let _ = js_host.unload_plugin(id);
        }
        Vec::new()
    } else {
        js_host.sync_from_registry(reg)
    };

    let mut failed_js: HashSet<String> = HashSet::new();
    for (pid, err) in js_errors {
        let count = reg.record_failure(&pid, err);
        reg.set_active(&pid, false);
        if count >= CIRCUIT_BREAKER_THRESHOLD {
            let _ = js_host.unload_plugin(&pid);
        }
        failed_js.insert(pid);
    }

    let now_loaded_js: HashSet<String> = js_host.loaded_plugin_ids().into_iter().collect();

    let mut desired_rpc: HashSet<String> = HashSet::new();
    let mut desired_backends: HashSet<String> = HashSet::new();
    let mut active_backends: Vec<(BackendId, String, String, Color)> = Vec::new();
    let mut js_lyrics_sources: Vec<PluginEndpoint> = Vec::new();
    let mut rpc_lyrics_sources: Vec<PluginEndpoint> = Vec::new();
    let mut lyrics_transforms: Vec<PluginEndpoint> = Vec::new();
    let mut comment_sources: Vec<PluginEndpoint> = Vec::new();
    let mut extension_hooks: Vec<PluginEndpoint> = Vec::new();
    let mut all_endpoints: HashMap<String, PluginTransport> = HashMap::new();
    let mut all_known_ids: HashSet<String> = HashSet::new();

    for summary in &summaries {
        all_known_ids.insert(summary.id.clone());
        let effectively_enabled = !global_sm && reg.is_effectively_enabled(&summary.id);
        let Some(manifest) = summary.manifest.as_ref() else {
            reg.set_active(&summary.id, false);
            continue;
        };
        if !effectively_enabled {
            reg.set_active(&summary.id, false);
            continue;
        }

        let display_name = if summary.name.trim().is_empty() {
            summary.id.clone()
        } else {
            summary.name.trim().to_string()
        };
        let short_label = manifest_short_label(manifest, &display_name);
        let accent = manifest_accent_color(manifest);

        if is_js_plugin_manifest(manifest) && manifest.entry.is_some() {
            if failed_js.contains(&summary.id) || !now_loaded_js.contains(&summary.id) {
                continue;
            }
            if !prev_loaded_js.contains(&summary.id)
                && !matches!(summary.status, PluginRuntimeStatus::Active)
            {
                reg.record_success(&summary.id);
            }
            reg.set_active(&summary.id, true);
            all_endpoints.insert(summary.id.clone(), PluginTransport::Js);

            let ep = PluginEndpoint {
                id: summary.id.clone(),
                name: display_name.clone(),
                short_label: short_label.clone(),
                transport: PluginTransport::Js,
            };

            if manifest.capabilities.contains(&PluginCapability::MusicSource) {
                let bid = backends::intern_plugin_backend_id(&summary.id);
                let mut adapter =
                    JsMusicBackendAdapter::from_manifest(manifest, bid, Arc::clone(js_host));
                adapter.accent = accent;
                adapter.short_label = short_label.clone();
                adapter.display_name = display_name.clone();
                let registered_id = backends::register_plugin_backend(&summary.id, Arc::new(adapter));
                desired_backends.insert(summary.id.clone());
                active_backends.push((registered_id, summary.id.clone(), display_name.clone(), accent));
            }
            if manifest.capabilities.contains(&PluginCapability::LyricsSource) {
                js_lyrics_sources.push(ep.clone());
            }
            if manifest.capabilities.contains(&PluginCapability::LyricsTransform) {
                lyrics_transforms.push(ep.clone());
            }
            if manifest.capabilities.contains(&PluginCapability::CommentSource) {
                comment_sources.push(ep.clone());
            }
            if manifest.capabilities.contains(&PluginCapability::ExtensionHooks) {
                extension_hooks.push(ep);
            }
        } else if manifest.kind == PluginKind::Subprocess
            && manifest
                .command
                .as_deref()
                .is_some_and(|c| !c.trim().is_empty())
        {
            match RpcPluginConfig::from_manifest(manifest, &summary.dir) {
                Ok(cfg) => {
                    let reuse = rpc_mgr.get(&summary.id).filter(|existing| {
                        let ec = existing.config();
                        ec.executable == cfg.executable
                            && ec.args == cfg.args
                            && ec.working_dir == cfg.working_dir
                    });
                    let was_present = reuse.is_some();
                    let client = reuse.unwrap_or_else(|| rpc_mgr.register_config(cfg));
                    client.set_trusted(summary.trusted);
                    if !summary.trusted {
                        reg.set_active(&summary.id, false);
                        continue;
                    }
                    desired_rpc.insert(summary.id.clone());
                    if !was_present && !matches!(summary.status, PluginRuntimeStatus::Active) {
                        reg.record_success(&summary.id);
                    }
                    reg.set_active(&summary.id, true);
                    all_endpoints.insert(summary.id.clone(), PluginTransport::Rpc);

                    let ep = PluginEndpoint {
                        id: summary.id.clone(),
                        name: display_name.clone(),
                        short_label: short_label.clone(),
                        transport: PluginTransport::Rpc,
                    };

                    if manifest.capabilities.contains(&PluginCapability::MusicSource) {
                        let bid = backends::intern_plugin_backend_id(&summary.id);
                        let adapter = RpcMusicBackendAdapter::new(client, bid, display_name.clone())
                            .with_short_label(short_label.clone())
                            .with_accent_color(accent)
                            .with_capabilities(BackendCapabilities {
                                supports_guest_browse: true,
                                supports_quality_select: true,
                                ..BackendCapabilities::default()
                            });
                        let registered_id =
                            backends::register_plugin_backend(&summary.id, Arc::new(adapter));
                        desired_backends.insert(summary.id.clone());
                        active_backends.push((
                            registered_id,
                            summary.id.clone(),
                            display_name.clone(),
                            accent,
                        ));
                    }
                    if manifest.capabilities.contains(&PluginCapability::LyricsSource) {
                        rpc_lyrics_sources.push(ep.clone());
                    }
                    if manifest.capabilities.contains(&PluginCapability::LyricsTransform) {
                        lyrics_transforms.push(ep.clone());
                    }
                    if manifest.capabilities.contains(&PluginCapability::CommentSource) {
                        comment_sources.push(ep.clone());
                    }
                    if manifest.capabilities.contains(&PluginCapability::ExtensionHooks) {
                        extension_hooks.push(ep);
                    }
                }
                Err(err) => {
                    reg.record_failure(&summary.id, err.to_string());
                    reg.set_active(&summary.id, false);
                    let _ = rpc_mgr.remove(&summary.id);
                }
            }
        }
    }

    // 2. Shut down & remove stale / disabled / Safe-Mode RPC clients.
    for rpc_id in rpc_mgr.list_ids() {
        if !desired_rpc.contains(&rpc_id) {
            let _ = rpc_mgr.remove(&rpc_id);
        }
    }

    // 3. Unregister stale / disabled / Safe-Mode plugin backends.
    let prev_backend_keys: HashSet<String> = GLOBAL_BRIDGE
        .read()
        .map(|g| g.registered_backend_keys.clone())
        .unwrap_or_default();
    let mut keys_to_check = prev_backend_keys;
    keys_to_check.extend(all_known_ids);
    for key in keys_to_check {
        if !desired_backends.contains(&key) {
            if let Some(old_bid) = backends::backend_id_for_key(&key) {
                let _ = backends::unregister_plugin_backend_by_key(&key);
                #[cfg(target_os = "windows")]
                if crate::app_ui::get_active_playback_backend_id() == old_bid {
                    crate::app_ui::set_active_playback_backend(PlaybackBackend::CustomSource);
                }
                #[cfg(not(target_os = "windows"))]
                let _ = old_bid;
            }
        }
    }

    // 4. Keep lyrics sources ordered JS first, then trusted RPC (both deterministic by plugin_id).
    let mut lyrics_sources = js_lyrics_sources;
    lyrics_sources.extend(rpc_lyrics_sources);

    // 5. Refresh JS menu items synchronously while already off the UI thread.
    let js_ext_ids: Vec<String> = extension_hooks
        .iter()
        .filter(|e| e.transport == PluginTransport::Js)
        .map(|e| e.id.clone())
        .collect();
    let mut menu_cache: HashMap<PluginMenuTarget, Vec<PluginMenuItem>> = HashMap::new();
    if !js_ext_ids.is_empty() {
        for target in ALL_MENU_TARGETS {
            let mut items = js_host.collect_menu_items(&js_ext_ids, target, &JsonValue::Null);
            items.truncate(MAX_MENU_ITEMS_PER_TARGET);
            if !items.is_empty() {
                menu_cache.insert(target, items);
            }
        }
    }

    // 6. Commit snapshot & atomic fast-path flags.
    if let Ok(mut guard) = GLOBAL_BRIDGE.write() {
        guard.js_host = Some(Arc::clone(js_host));
        guard.rpc_mgr = Some(Arc::clone(rpc_mgr));
        guard.use_global_registry = use_global_registry;
        guard.registered_backend_keys = desired_backends;
        guard.active_backends = active_backends;
        guard.lyrics_sources = lyrics_sources;
        guard.lyrics_transforms = lyrics_transforms;
        guard.comment_sources = comment_sources;
        guard.extension_hooks = extension_hooks;
        guard.all_endpoints = all_endpoints;
        guard.menu_cache = menu_cache;
        guard.last_queue_event = None;
        update_fast_flags(&guard);
    }
}

/// Immediately terminates all running subprocess RPC plugins (e.g. during window shutdown).
pub fn shutdown_rpc_plugins() {
    if let Some(mgr) = Lazy::get(&GLOBAL_RPC_MANAGER) {
        mgr.shutdown_all();
    }
}

fn record_plugin_outcome(plugin_id: &str, res: Result<(), &str>, use_global_reg: bool) {
    if !use_global_reg {
        return;
    }
    let reg = global_registry();
    match res {
        Ok(()) => reg.record_success(plugin_id),
        Err(err) => {
            let count = reg.record_failure(plugin_id, err);
            if count >= CIRCUIT_BREAKER_THRESHOLD {
                let _ = JsPluginHost::global().unload_plugin(plugin_id);
                let _ = global_rpc_manager().remove(plugin_id);
                let _ = backends::unregister_plugin_backend_by_key(plugin_id);
                evict_plugin_from_snapshot(plugin_id);
                crate::logger::warn(
                    &format!("plugin:{plugin_id}"),
                    &format!(
                        "circuit breaker tripped after {count} consecutive failures; unloaded"
                    ),
                );
            }
        }
    }
}

fn evict_plugin_from_snapshot(plugin_id: &str) {
    if let Ok(mut guard) = GLOBAL_BRIDGE.write() {
        guard.registered_backend_keys.remove(plugin_id);
        guard.active_backends.retain(|(_, id, _, _)| id != plugin_id);
        guard.lyrics_sources.retain(|e| e.id != plugin_id);
        guard.lyrics_transforms.retain(|e| e.id != plugin_id);
        guard.comment_sources.retain(|e| e.id != plugin_id);
        guard.extension_hooks.retain(|e| e.id != plugin_id);
        guard.all_endpoints.remove(plugin_id);
        for items in guard.menu_cache.values_mut() {
            items.retain(|it| it.plugin_id != plugin_id);
        }
        update_fast_flags(&guard);
    }
}

// ============================================================================
// UI-Thread Non-Blocking Snapshot Getters
// ============================================================================

/// Returns active third-party `MusicSource` backends as `(backend_id, plugin_id, display_name, accent)`.
pub fn list_active_plugin_backends() -> Vec<(BackendId, String, String, Color)> {
    if !has_music_backends() || is_global_safe_mode() {
        return Vec::new();
    }
    GLOBAL_BRIDGE
        .read()
        .map(|g| g.active_backends.clone())
        .unwrap_or_default()
}

/// Returns enabled `CommentSource` plugins as `(plugin_id, short_label)` pairs.
pub fn comment_sources_snapshot() -> Vec<(String, String)> {
    if !has_comment_sources() || is_global_safe_mode() {
        return Vec::new();
    }
    GLOBAL_BRIDGE
        .read()
        .map(|g| {
            g.comment_sources
                .iter()
                .map(|e| (e.id.clone(), e.short_label.clone()))
                .collect()
        })
        .unwrap_or_default()
}

/// Returns cached menu items contributed by enabled `ExtensionHooks` plugins for `target`.
/// Never blocks on QuickJS or RPC I/O.
pub fn collect_menu_items_cached(target: PluginMenuTarget) -> Vec<PluginMenuItem> {
    if target == PluginMenuTarget::StatusPill {
        if !has_status_pills() || is_global_safe_mode() {
            return Vec::new();
        }
    } else if !has_extension_hooks() || is_global_safe_mode() {
        return Vec::new();
    }
    GLOBAL_BRIDGE
        .read()
        .ok()
        .and_then(|g| g.menu_cache.get(&target).cloned())
        .unwrap_or_default()
}

/// Convenience alias for [`collect_menu_items_cached`].
#[inline]
pub fn cached_menu_items(target: PluginMenuTarget) -> Vec<PluginMenuItem> {
    collect_menu_items_cached(target)
}

/// Returns cached `StatusPill` items contributed by enabled `ExtensionHooks` plugins.
#[inline]
pub fn cached_status_pills() -> Vec<PluginMenuItem> {
    collect_menu_items_cached(PluginMenuTarget::StatusPill)
}

// ============================================================================
// Lyrics Conversion, Source Fetch & Transform Chain
// ============================================================================

fn contains_rtl(s: &str) -> bool {
    crate::lyrics::contains_rtl_chars(s)
}

fn build_syllables_from_words(words: &[PluginLyricWord]) -> (String, Vec<LyricSyllable>) {
    let mut text = String::new();
    let mut syllables = Vec::with_capacity(words.len());
    for w in words {
        let start_sec = (w.start_ms as f64) / 1000.0;
        let end_sec = ((w.end_ms.max(w.start_ms)) as f64) / 1000.0;
        let utf16_start = text.encode_utf16().count() as u32;
        let utf16_len = w.text.encode_utf16().count() as u32;
        let is_sustained = w.emphasized || (end_sec - start_sec) >= 0.70;
        syllables.push(LyricSyllable {
            text: w.text.clone(),
            start_sec,
            end_sec,
            utf16_start,
            utf16_len,
            is_sustained,
            is_explicit_emphasis: w.emphasized,
        });
        text.push_str(&w.text);
    }
    (text, syllables)
}

fn parse_qrc_raw(raw: &str, label: &str) -> Option<ParsedLyrics> {
    static ATTR_RE: Lazy<Regex> =
        Lazy::new(|| Regex::new(r#"LyricContent="([^"]+)""#).expect("qrc attr re"));
    static LINE_RE: Lazy<Regex> =
        Lazy::new(|| Regex::new(r"^\[(\d+),(\d+)\](.*)$").expect("qrc line re"));
    static WORD_RE: Lazy<Regex> =
        Lazy::new(|| Regex::new(r"([^(]+)\((\d+),(\d+)\)").expect("qrc word re"));

    let trimmed = raw.trim_start_matches('\u{feff}').trim();
    if trimmed.is_empty() {
        return None;
    }
    let body = ATTR_RE
        .captures(trimmed)
        .and_then(|c| c.get(1))
        .map(|m| {
            m.as_str()
                .replace("&#10;", "\n")
                .replace("&#13;", "\r")
                .replace("&quot;", "\"")
                .replace("&amp;", "&")
                .replace("&lt;", "<")
                .replace("&gt;", ">")
        })
        .unwrap_or_else(|| trimmed.to_string());

    let mut lines = Vec::new();
    for raw_line in body.lines() {
        let Some(caps) = LINE_RE.captures(raw_line.trim()) else {
            continue;
        };
        let start_ms: u64 = caps.get(1)?.as_str().parse().ok()?;
        let dur_ms: u64 = caps.get(2)?.as_str().parse().ok()?;
        let rest = caps.get(3).map_or("", |m| m.as_str());

        let mut words = Vec::new();
        for wc in WORD_RE.captures_iter(rest) {
            let wt = wc.get(1).map_or("", |m| m.as_str());
            let ws: u64 = match wc.get(2).and_then(|m| m.as_str().parse().ok()) {
                Some(v) => v,
                None => continue,
            };
            let wd: u64 = wc
                .get(3)
                .and_then(|m| m.as_str().parse().ok())
                .unwrap_or(0);
            words.push(PluginLyricWord {
                text: wt.to_string(),
                start_ms: ws,
                end_ms: ws.saturating_add(wd),
                emphasized: false,
            });
        }
        let (text, syllables) = if !words.is_empty() {
            build_syllables_from_words(&words)
        } else {
            let plain = rest.trim().to_string();
            if plain.is_empty() {
                continue;
            }
            (plain, Vec::new())
        };
        let word_cjk_units = build_word_cjk_units_from_syllables(&syllables);
        let char_units = build_char_units_from_syllables(&syllables);
        let has_word_sync = !syllables.is_empty();
        let is_rtl = contains_rtl(&text);
        let start_sec = start_ms as f64 / 1000.0;
        let end_sec = start_ms.saturating_add(dur_ms.max(100)) as f64 / 1000.0;
        lines.push(LyricLine {
            start_sec,
            end_sec,
            text,
            syllables,
            word_cjk_units,
            char_units,
            has_word_sync,
            is_rtl,
            ..LyricLine::default()
        });
    }

    if !lines.is_empty() {
        let is_syllable_synced = lines.iter().any(|l| l.has_word_sync);
        return Some(ParsedLyrics {
            source_name: label.to_string(),
            is_syllable_synced,
            lines,
            songwriters: Vec::new(),
            source_lang: None,
        });
    }
    parse_yrc_lyrics(&body, None)
        .or_else(|| parse_lrc_lyrics(&body, None, label))
        .or_else(|| parse_any_lyrics_file(&body))
        .map(|mut p| {
            p.source_name = label.to_string();
            p
        })
}

fn is_secondary_vocal(vocal_part: Option<&str>) -> bool {
    vocal_part.is_some_and(|v| {
        matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "v2" | "secondary" | "duet" | "right"
        )
    })
}

fn clean_opt_text(opt: Option<String>) -> Option<String> {
    opt.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

/// Converts a [`PluginLyricsDoc`] into AM-Light's native [`ParsedLyrics`], preserving
/// word/syllable units, background vocals, duet alignment, translation, and romaji.
pub fn parse_plugin_lyrics_doc(
    plugin_id: &str,
    plugin_name: &str,
    doc: PluginLyricsDoc,
) -> Option<ParsedLyrics> {
    let label = if !plugin_name.trim().is_empty() {
        plugin_name.trim().to_string()
    } else if !plugin_id.trim().is_empty() {
        format!("插件 · {}", plugin_id.trim())
    } else {
        "插件歌词".to_string()
    };

    let parsed = match doc.format {
        PluginLyricsFormat::Ttml => parse_ttml_lyrics(&doc.raw, &label),
        PluginLyricsFormat::Yrc => parse_yrc_lyrics(&doc.raw, None).map(|mut p| {
            p.source_name = label.clone();
            p
        }),
        PluginLyricsFormat::Qrc => parse_qrc_raw(&doc.raw, &label),
        PluginLyricsFormat::Lrc => parse_lrc_lyrics(&doc.raw, None, &label),
        PluginLyricsFormat::Structured => {
            if doc.lines.is_empty() {
                parse_any_lyrics_file(&doc.raw).map(|mut p| {
                    p.source_name = label.clone();
                    p
                })
            } else {
                let mut lines: Vec<LyricLine> = Vec::with_capacity(doc.lines.len());
                for pl in doc.lines {
                    let (joined, syllables) = if !pl.words.is_empty() {
                        build_syllables_from_words(&pl.words)
                    } else {
                        (String::new(), Vec::new())
                    };
                    let text = if !pl.text.is_empty() {
                        pl.text
                    } else {
                        joined
                    };
                    if text.trim().is_empty() && syllables.is_empty() {
                        continue;
                    }
                    let word_cjk_units = build_word_cjk_units_from_syllables(&syllables);
                    let char_units = build_char_units_from_syllables(&syllables);
                    let start_sec = pl.start_ms as f64 / 1000.0;
                    let end_sec = if pl.end_ms > pl.start_ms {
                        pl.end_ms as f64 / 1000.0
                    } else if let Some(last) = syllables.last() {
                        last.end_sec.max(start_sec)
                    } else {
                        start_sec + 4.0
                    };

                    if pl.is_bg {
                        if let Some(prev) = lines.last_mut() {
                            if prev.bg_text.is_none() && start_sec <= prev.end_sec + 2.0 {
                                prev.bg_text = Some(text);
                                prev.bg_syllables = syllables;
                                prev.bg_word_cjk_units = word_cjk_units;
                                prev.bg_char_units = char_units;
                                continue;
                            }
                        }
                    }

                    let has_word_sync = !syllables.is_empty();
                    let is_rtl = contains_rtl(&text);
                    lines.push(LyricLine {
                        start_sec,
                        end_sec,
                        text,
                        language: None,
                        language_spans: Vec::new(),
                        syllables,
                        word_cjk_units,
                        char_units,
                        has_word_sync,
                        bg_text: None,
                        bg_syllables: Vec::new(),
                        bg_word_cjk_units: Vec::new(),
                        bg_char_units: Vec::new(),
                        translation: clean_opt_text(pl.translation),
                        translation_language: None,
                        romaji: clean_opt_text(pl.romaji),
                        is_duet_secondary: is_secondary_vocal(pl.vocal_part.as_deref()),
                        is_rtl,
                    });
                }
                if lines.is_empty() {
                    None
                } else {
                    lines.sort_by(|a, b| a.start_sec.total_cmp(&b.start_sec));
                    let is_syllable_synced = lines.iter().any(|l| l.has_word_sync);
                    Some(ParsedLyrics {
                        source_name: label,
                        is_syllable_synced,
                        lines,
                        songwriters: Vec::new(),
                        source_lang: None,
                    })
                }
            }
        }
    }?;

    if parsed.lines.is_empty() {
        None
    } else {
        Some(parsed)
    }
}

fn parsed_lyrics_to_plugin_doc(parsed: &ParsedLyrics) -> PluginLyricsDoc {
    let lines = parsed
        .lines
        .iter()
        .map(|l| PluginLyricLine {
            start_ms: (l.start_sec.max(0.0) * 1000.0).round() as u64,
            end_ms: (l.end_sec.max(l.start_sec.max(0.0)) * 1000.0).round() as u64,
            text: l.text.clone(),
            translation: l.translation.clone(),
            romaji: l.romaji.clone(),
            vocal_part: l.is_duet_secondary.then(|| "v2".to_string()),
            is_bg: false,
            words: l
                .syllables
                .iter()
                .map(|s| PluginLyricWord {
                    text: s.text.clone(),
                    start_ms: (s.start_sec.max(0.0) * 1000.0).round() as u64,
                    end_ms: (s.end_sec.max(s.start_sec.max(0.0)) * 1000.0).round() as u64,
                    emphasized: s.is_explicit_emphasis,
                })
                .collect(),
        })
        .collect();
    PluginLyricsDoc {
        format: PluginLyricsFormat::Structured,
        raw: String::new(),
        lines,
        source_plugin_id: parsed.source_name.clone(),
    }
}

fn merge_transformed_doc(mut parsed: ParsedLyrics, doc: PluginLyricsDoc) -> ParsedLyrics {
    if doc.lines.is_empty() {
        return parsed;
    }
    if doc.lines.len() == parsed.lines.len() {
        for (dst, src) in parsed.lines.iter_mut().zip(doc.lines.into_iter()) {
            let text_changed = !src.text.is_empty() && src.text != dst.text;
            if text_changed {
                dst.text = src.text;
                if !src.words.is_empty() {
                    let (_, syllables) = build_syllables_from_words(&src.words);
                    dst.word_cjk_units = build_word_cjk_units_from_syllables(&syllables);
                    dst.char_units = build_char_units_from_syllables(&syllables);
                    dst.syllables = syllables;
                    dst.has_word_sync = true;
                } else {
                    dst.syllables.clear();
                    dst.word_cjk_units.clear();
                    dst.char_units.clear();
                    dst.has_word_sync = false;
                }
                dst.is_rtl = contains_rtl(&dst.text);
            } else if dst.syllables.is_empty() && !src.words.is_empty() {
                let (_, syllables) = build_syllables_from_words(&src.words);
                dst.word_cjk_units = build_word_cjk_units_from_syllables(&syllables);
                dst.char_units = build_char_units_from_syllables(&syllables);
                dst.syllables = syllables;
                dst.has_word_sync = true;
            }
            dst.translation = clean_opt_text(src.translation);
            dst.romaji = clean_opt_text(src.romaji);
        }
        parsed.is_syllable_synced = parsed.lines.iter().any(|l| l.has_word_sync);
        return parsed;
    }

    let orig_source = parsed.source_name.clone();
    let orig_writers = parsed.songwriters.clone();
    let orig_lang = parsed.source_lang.clone();
    if let Some(mut rebuilt) = parse_plugin_lyrics_doc("", &orig_source, doc) {
        rebuilt.songwriters = orig_writers;
        rebuilt.source_lang = orig_lang;
        return rebuilt;
    }
    parsed
}

fn decode_rpc_lyrics_doc(plugin_id: &str, val: JsonValue) -> Result<Option<PluginLyricsDoc>, String> {
    if val.is_null() {
        return Ok(None);
    }
    if let Some(raw) = val.as_str() {
        let trimmed = raw.trim().to_string();
        if trimmed.is_empty() {
            return Ok(None);
        }
        return Ok(Some(PluginLyricsDoc {
            format: PluginLyricsFormat::Lrc,
            raw: trimmed,
            lines: Vec::new(),
            source_plugin_id: plugin_id.to_string(),
        }));
    }
    let mut doc: PluginLyricsDoc = serde_json::from_value(val)
        .map_err(|e| format!("invalid RPC lyrics payload: {e}"))?;
    if doc.source_plugin_id.trim().is_empty() {
        doc.source_plugin_id = plugin_id.to_string();
    }
    Ok(Some(doc))
}

/// Queries enabled `LyricsSource` plugins (JS first, then trusted RPC), honoring Safe Mode.
/// Returns `None` in O(1) when zero `LyricsSource` plugins are active.
pub async fn fetch_plugin_lyrics(query: &PluginLyricsQuery) -> Option<ParsedLyrics> {
    if !has_lyrics_sources() || is_global_safe_mode() {
        return None;
    }
    let (js_host, rpc_mgr, sources, use_global_reg) = {
        let guard = GLOBAL_BRIDGE.read().ok()?;
        (
            guard.js_host.clone(),
            guard.rpc_mgr.clone(),
            guard.lyrics_sources.clone(),
            guard.use_global_registry,
        )
    };
    if sources.is_empty() {
        return None;
    }

    for ep in sources {
        match ep.transport {
            PluginTransport::Js => {
                let Some(host) = js_host.clone() else {
                    continue;
                };
                let pid = ep.id.clone();
                let q = query.clone();
                let res = tokio::task::spawn_blocking(move || host.fetch_lyrics(&pid, &q))
                    .await
                    .map_err(|e| format!("JS lyrics task failed: {e}"))
                    .and_then(|r| r);
                match res {
                    Ok(Some(doc)) => {
                        record_plugin_outcome(&ep.id, Ok(()), use_global_reg);
                        if let Some(parsed) = parse_plugin_lyrics_doc(&ep.id, &ep.name, doc) {
                            return Some(parsed);
                        }
                    }
                    Ok(None) => {
                        record_plugin_outcome(&ep.id, Ok(()), use_global_reg);
                    }
                    Err(err) => {
                        crate::logger::warn(
                            &format!("plugin:{}", ep.id),
                            &format!("lyrics_source fetch failed: {err}"),
                        );
                        record_plugin_outcome(&ep.id, Err(&err), use_global_reg);
                    }
                }
            }
            PluginTransport::Rpc => {
                let Some(client) = rpc_mgr.as_ref().and_then(|m| m.get(&ep.id)) else {
                    continue;
                };
                if !client.is_trusted() {
                    continue;
                }
                let track = TrackRecord {
                    id: query.track_id.clone(),
                    title: query.title.clone(),
                    artist: query.artist.clone(),
                    album: query.album.clone(),
                    duration_ms: query.duration_ms,
                    source_platform: (!query.backend_tag.is_empty())
                        .then(|| query.backend_tag.clone()),
                    ..TrackRecord::default()
                };
                match client
                    .call(
                        "lyrics.fetch",
                        json!({ "query": query, "track": track }),
                        NETWORK_HOOK_TIMEOUT,
                    )
                    .await
                {
                    Ok(val) => match decode_rpc_lyrics_doc(&ep.id, val) {
                        Ok(Some(doc)) => {
                            record_plugin_outcome(&ep.id, Ok(()), use_global_reg);
                            if let Some(parsed) = parse_plugin_lyrics_doc(&ep.id, &ep.name, doc) {
                                return Some(parsed);
                            }
                        }
                        Ok(None) => record_plugin_outcome(&ep.id, Ok(()), use_global_reg),
                        Err(err) => {
                            crate::logger::warn(&format!("plugin:{}", ep.id), &err);
                            record_plugin_outcome(&ep.id, Err(&err), use_global_reg);
                        }
                    },
                    Err(err) => {
                        let msg = err.to_string();
                        crate::logger::warn(
                            &format!("plugin:{}", ep.id),
                            &format!("RPC lyrics.fetch failed: {msg}"),
                        );
                        record_plugin_outcome(&ep.id, Err(&msg), use_global_reg);
                    }
                }
            }
        }
    }
    None
}

/// Chains all enabled `LyricsTransform` plugins in deterministic order (`50 ms` budget each).
/// Failures or timeouts leave the prior document intact, and unchanged line `text` preserves
/// existing `syllables` and `word_cjk_units`.
pub async fn apply_plugin_lyrics_transforms(parsed: ParsedLyrics) -> ParsedLyrics {
    if !has_lyrics_transforms() || is_global_safe_mode() || parsed.lines.is_empty() {
        return parsed;
    }
    let (js_host, rpc_mgr, transforms, use_global_reg) = match GLOBAL_BRIDGE.read() {
        Ok(g) => (
            g.js_host.clone(),
            g.rpc_mgr.clone(),
            g.lyrics_transforms.clone(),
            g.use_global_registry,
        ),
        Err(_) => return parsed,
    };
    if transforms.is_empty() {
        return parsed;
    }

    let mut doc = parsed_lyrics_to_plugin_doc(&parsed);
    let mut i = 0;
    while i < transforms.len() {
        match transforms[i].transport {
            PluginTransport::Js => {
                let mut js_batch = Vec::new();
                while i < transforms.len() && transforms[i].transport == PluginTransport::Js {
                    js_batch.push(transforms[i].id.clone());
                    i += 1;
                }
                if let Some(host) = js_host.clone() {
                    let prev_doc = doc.clone();
                    doc = tokio::task::spawn_blocking(move || {
                        host.transform_lyrics_chain(&js_batch, doc)
                    })
                    .await
                    .unwrap_or(prev_doc);
                }
            }
            PluginTransport::Rpc => {
                let ep = &transforms[i];
                i += 1;
                let Some(client) = rpc_mgr.as_ref().and_then(|m| m.get(&ep.id)) else {
                    continue;
                };
                if !client.is_trusted() {
                    continue;
                }
                let payload = json!({ "doc": &doc, "lyrics": &doc, "track": JsonValue::Null });
                match client.call("lyrics.transform", payload, HOT_HOOK_TIMEOUT).await {
                    Ok(val) if !val.is_null() => match serde_json::from_value::<PluginLyricsDoc>(val)
                    {
                        Ok(mut next) => {
                            if next.source_plugin_id.trim().is_empty() {
                                next.source_plugin_id = doc.source_plugin_id.clone();
                            }
                            doc = next;
                            record_plugin_outcome(&ep.id, Ok(()), use_global_reg);
                        }
                        Err(err) => {
                            let msg = format!("RPC lyrics_transform invalid doc: {err}");
                            crate::logger::warn(&format!("plugin:{}", ep.id), &msg);
                            record_plugin_outcome(&ep.id, Err(&msg), use_global_reg);
                        }
                    },
                    Ok(_) => record_plugin_outcome(&ep.id, Ok(()), use_global_reg),
                    Err(err) => {
                        let msg = format!("RPC lyrics_transform failed: {err}");
                        crate::logger::warn(&format!("plugin:{}", ep.id), &msg);
                        record_plugin_outcome(&ep.id, Err(&msg), use_global_reg);
                    }
                }
            }
        }
    }

    merge_transformed_doc(parsed, doc)
}

// ============================================================================
// Comment Source Dispatch
// ============================================================================

fn plugin_comments_to_page_result(
    platform: CommentPlatform,
    tab: CommentSortTab,
    fallback_song_id: &str,
    page: PluginCommentsPage,
) -> CommentsPageResult {
    let page_size = if page.page_size == 0 {
        COMMENTS_PAGE_SIZE
    } else {
        page.page_size
    };
    let page_num = page.page.max(1);
    let items: Vec<SongCommentItem> = page
        .items
        .into_iter()
        .map(|it| SongCommentItem {
            id: it.id,
            user_name: it.user_name,
            avatar_url: it.avatar_url,
            content: it.content,
            time_text: it.time_text,
            ip_location: it.ip_location,
            liked_count: it.liked_count,
        })
        .collect();
    let total = page.total.or(Some(items.len() as u64));
    let total_pages = if page.total_pages > 0 {
        page.total_pages
    } else {
        comments::total_pages(total.unwrap_or(0), page_size)
    };
    let (hot_total, latest_total) = match tab {
        CommentSortTab::Hot => (total, None),
        CommentSortTab::Latest => (None, total),
    };
    CommentsPageResult {
        platform,
        tab,
        resolved_song_id: if !fallback_song_id.is_empty() {
            fallback_song_id.to_string()
        } else {
            page.source_plugin_id
        },
        hot_total,
        latest_total,
        page: page_num,
        page_size,
        total_pages,
        items,
        error: None,
    }
}

fn empty_comments_error(
    platform: CommentPlatform,
    tab: CommentSortTab,
    page: u32,
    err: String,
) -> CommentsPageResult {
    CommentsPageResult {
        platform,
        tab,
        resolved_song_id: String::new(),
        hot_total: None,
        latest_total: None,
        page: page.max(1),
        page_size: COMMENTS_PAGE_SIZE,
        total_pages: 1,
        items: Vec::new(),
        error: Some(err),
    }
}

/// Fetches a page of comments from the specified enabled `CommentSource` plugin.
pub async fn fetch_plugin_comments(
    plugin_id: &str,
    label: &str,
    tab: CommentSortTab,
    query: &PluginCommentQuery,
) -> CommentsPageResult {
    let platform = CommentPlatform::Plugin {
        id: plugin_id.to_string(),
        label: if label.trim().is_empty() {
            plugin_id.to_string()
        } else {
            label.to_string()
        },
    };
    if is_global_safe_mode() {
        return empty_comments_error(platform, tab, query.page, "安全模式已旁路第三方插件".to_string());
    }
    let (js_host, rpc_mgr, ep_opt, use_global_reg) = match GLOBAL_BRIDGE.read() {
        Ok(g) => (
            g.js_host.clone(),
            g.rpc_mgr.clone(),
            g.comment_sources.iter().find(|e| e.id == plugin_id).cloned(),
            g.use_global_registry,
        ),
        Err(_) => {
            return empty_comments_error(platform, tab, query.page, "插件桥接状态不可用".to_string());
        }
    };
    let Some(ep) = ep_opt else {
        return empty_comments_error(platform, tab, query.page, "该评论插件未启用或不存在".to_string());
    };

    let res: Result<PluginCommentsPage, String> = match ep.transport {
        PluginTransport::Js => {
            let Some(host) = js_host else {
                return empty_comments_error(platform, tab, query.page, "JS 插件宿主未初始化".to_string());
            };
            let pid = ep.id.clone();
            let q = query.clone();
            tokio::task::spawn_blocking(move || host.fetch_comments(&pid, &q))
                .await
                .map_err(|e| format!("JS 评论任务失败: {e}"))
                .and_then(|r| r)
        }
        PluginTransport::Rpc => {
            let Some(client) = rpc_mgr.as_ref().and_then(|m| m.get(&ep.id)) else {
                return empty_comments_error(platform, tab, query.page, "子进程评论插件未连接".to_string());
            };
            if !client.is_trusted() {
                return empty_comments_error(platform, tab, query.page, "子进程插件尚未信任".to_string());
            }
            let track = TrackRecord {
                id: query.track_id.clone(),
                title: query.title.clone(),
                artist: query.artist.clone(),
                album: query.album.clone(),
                ..TrackRecord::default()
            };
            client
                .call(
                    "comments.fetch",
                    json!({ "query": query, "track": track, "cursor": JsonValue::Null, "limit": query.page_size }),
                    NETWORK_HOOK_TIMEOUT,
                )
                .await
                .map_err(|e| e.to_string())
                .and_then(|val| {
                    serde_json::from_value::<PluginCommentsPage>(val)
                        .map_err(|e| format!("无效的 RPC 评论响应: {e}"))
                })
        }
    };

    match res {
        Ok(page) => {
            record_plugin_outcome(&ep.id, Ok(()), use_global_reg);
            plugin_comments_to_page_result(platform, tab, &query.track_id, page)
        }
        Err(err) => {
            record_plugin_outcome(&ep.id, Err(&err), use_global_reg);
            empty_comments_error(platform, tab, query.page, err)
        }
    }
}

// ============================================================================
// Extension Hooks: Lifecycle Events, Menu Refresh & Actions
// ============================================================================

fn event_name(ev: &PluginLifecycleEvent) -> &'static str {
    match ev {
        PluginLifecycleEvent::TrackChanged { .. } => "track_changed",
        PluginLifecycleEvent::PlaybackStateChanged { .. } => "playback_state_changed",
        PluginLifecycleEvent::TrackCompleted { .. } => "track_completed",
        PluginLifecycleEvent::QueueChanged { .. } => "queue_changed",
    }
}

fn dispatch_event_blocking(
    js_host: Option<&JsPluginHost>,
    rpc_mgr: Option<&RpcPluginManager>,
    rpc_rt: Option<&tokio::runtime::Runtime>,
    endpoints: &[PluginEndpoint],
    event: &PluginLifecycleEvent,
    use_global_reg: bool,
) {
    let ev_name = event_name(event);
    let ev_payload = serde_json::to_value(event).unwrap_or(JsonValue::Null);
    for ep in endpoints {
        match ep.transport {
            PluginTransport::Js => {
                if let Some(host) = js_host {
                    match host.emit_event(&ep.id, event) {
                        Ok(()) => record_plugin_outcome(&ep.id, Ok(()), use_global_reg),
                        Err(err) => {
                            crate::logger::warn(
                                &format!("plugin:{}", ep.id),
                                &format!("emit_event({ev_name}) failed: {err}"),
                            );
                            record_plugin_outcome(&ep.id, Err(&err), use_global_reg);
                        }
                    }
                }
            }
            PluginTransport::Rpc => {
                let (Some(mgr), Some(rt)) = (rpc_mgr, rpc_rt) else {
                    continue;
                };
                let Some(client) = mgr.get(&ep.id) else {
                    continue;
                };
                if !client.is_trusted() {
                    continue;
                }
                let payload = ev_payload.clone();
                let res = rt.block_on(async {
                    tokio::time::timeout(HOT_HOOK_TIMEOUT, client.emit_event(ev_name, payload)).await
                });
                match res {
                    Ok(Ok(())) => record_plugin_outcome(&ep.id, Ok(()), use_global_reg),
                    Ok(Err(err)) => {
                        let msg = err.to_string();
                        crate::logger::warn(
                            &format!("plugin:{}", ep.id),
                            &format!("RPC emit_event({ev_name}) failed: {msg}"),
                        );
                        record_plugin_outcome(&ep.id, Err(&msg), use_global_reg);
                    }
                    Err(_) => {
                        crate::logger::warn(
                            &format!("plugin:{}", ep.id),
                            &format!("RPC emit_event({ev_name}) timed out"),
                        );
                        record_plugin_outcome(&ep.id, Err("RPC emit_event timed out"), use_global_reg);
                    }
                }
            }
        }
    }
}

/// Dispatches a [`PluginLifecycleEvent`] asynchronously onto the background plugin event worker.
/// Strictly non-blocking on the UI thread (returns in O(1) when no extension plugins are enabled).
pub fn emit_lifecycle_event(event: PluginLifecycleEvent) {
    if !has_extension_hooks() || is_global_safe_mode() {
        return;
    }
    let (js_host, rpc_mgr, endpoints, use_global_reg) = match GLOBAL_BRIDGE.read() {
        Ok(g) => (
            g.js_host.clone(),
            g.rpc_mgr.clone(),
            g.extension_hooks.clone(),
            g.use_global_registry,
        ),
        Err(_) => return,
    };
    if endpoints.is_empty() {
        return;
    }
    let _ = EVENT_WORKER.try_send(WorkerJob::EmitEvent {
        js_host,
        rpc_mgr,
        endpoints,
        event,
        use_global_reg,
    });
}

/// Emits deduplicated `QueueChanged` lifecycle events only when extension plugins are enabled.
pub fn emit_queue_changed_if_enabled(len: usize, current_index: Option<usize>) {
    if !has_extension_hooks() || is_global_safe_mode() {
        return;
    }
    let should_emit = if let Ok(mut g) = GLOBAL_BRIDGE.write() {
        let key = Some((len, current_index));
        if g.last_queue_event == key {
            false
        } else {
            g.last_queue_event = key;
            true
        }
    } else {
        false
    };
    if should_emit {
        emit_lifecycle_event(PluginLifecycleEvent::QueueChanged { len, current_index });
    }
}

/// Converts a minimal playback snapshot into `TrackCompleted` / `TrackChanged` /
/// `PlaybackStateChanged` plugin lifecycle events. Call only when [`has_extension_hooks`] is true.
#[allow(clippy::too_many_arguments)]
pub fn notify_playback_transition(
    prev_track: Option<PluginTrack>,
    prev_playing: bool,
    prev_pos_sec: f64,
    prev_dur_sec: f64,
    prev_played_sec: f64,
    cur_track: Option<PluginTrack>,
    cur_playing: bool,
    cur_pos_sec: f64,
    same_song: bool,
    backend_tag: &str,
) {
    if !has_extension_hooks() || is_global_safe_mode() {
        return;
    }
    if !same_song {
        if let Some(prev) = prev_track {
            if prev_dur_sec > 4.0 && prev_pos_sec >= prev_dur_sec - 4.0 {
                let played_ms = (prev_played_sec.max(prev_pos_sec).max(0.0) * 1000.0).round() as u64;
                emit_lifecycle_event(PluginLifecycleEvent::TrackCompleted {
                    track: prev,
                    played_ms,
                });
            }
        }
        emit_lifecycle_event(PluginLifecycleEvent::TrackChanged {
            track: cur_track,
            backend_tag: backend_tag.to_string(),
        });
    }
    if prev_playing != cur_playing {
        emit_lifecycle_event(PluginLifecycleEvent::PlaybackStateChanged {
            is_playing: cur_playing,
            position_ms: (cur_pos_sec.max(0.0) * 1000.0).round() as u64,
        });
    }
}

fn refresh_menu_targets_blocking(
    targets: &[(PluginMenuTarget, JsonValue)],
    rpc_rt: Option<&tokio::runtime::Runtime>,
) {
    if is_global_safe_mode() {
        return;
    }
    let (js_host, rpc_mgr, endpoints) = match GLOBAL_BRIDGE.read() {
        Ok(g) => (
            g.js_host.clone(),
            g.rpc_mgr.clone(),
            g.extension_hooks.clone(),
        ),
        Err(_) => return,
    };
    if endpoints.is_empty() {
        return;
    }
    let js_ids: Vec<String> = endpoints
        .iter()
        .filter(|e| e.transport == PluginTransport::Js)
        .map(|e| e.id.clone())
        .collect();
    let rpc_ids: Vec<String> = endpoints
        .iter()
        .filter(|e| e.transport == PluginTransport::Rpc)
        .map(|e| e.id.clone())
        .collect();

    let mut updates: Vec<(PluginMenuTarget, Vec<PluginMenuItem>)> = Vec::with_capacity(targets.len());
    for (target, ctx) in targets {
        let mut collected = if !js_ids.is_empty() {
            js_host
                .as_deref()
                .map(|h| h.collect_menu_items(&js_ids, *target, ctx))
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        if !rpc_ids.is_empty() {
            if let (Some(mgr), Some(rt)) = (rpc_mgr.as_deref(), rpc_rt) {
                for pid in &rpc_ids {
                    let Some(client) = mgr.get(pid) else {
                        continue;
                    };
                    if !client.is_trusted() {
                        continue;
                    }
                    let params = json!({ "target": target, "context": ctx });
                    let res = rt.block_on(async {
                        client.call("hooks.menu_items", params, HOT_HOOK_TIMEOUT).await
                    });
                    if let Ok(val) = res {
                        if let Ok(items) = serde_json::from_value::<Vec<PluginMenuItem>>(val) {
                            for mut it in items {
                                if it.id.trim().is_empty() || it.label.trim().is_empty() {
                                    continue;
                                }
                                it.plugin_id = pid.clone();
                                collected.push(it);
                            }
                        }
                    }
                }
            }
        }
        collected.truncate(MAX_MENU_ITEMS_PER_TARGET);
        updates.push((*target, collected));
    }

    if let Ok(mut guard) = GLOBAL_BRIDGE.write() {
        for (target, items) in updates {
            if items.is_empty() {
                guard.menu_cache.remove(&target);
            } else {
                guard.menu_cache.insert(target, items);
            }
        }
        update_fast_flags(&guard);
    }
}

/// Refreshes cached menu items across all [`PluginMenuTarget`]s asynchronously without blocking.
pub fn refresh_menu_items_async() {
    if !has_extension_hooks() || is_global_safe_mode() {
        return;
    }
    let targets = ALL_MENU_TARGETS
        .into_iter()
        .map(|t| (t, JsonValue::Null))
        .collect();
    let _ = EVENT_WORKER.try_send(WorkerJob::RefreshMenus {
        targets,
        wake_hwnd: 0,
    });
}

/// Refreshes cached menu items for a single target with live context asynchronously.
pub fn refresh_menu_items_with_context_async(
    target: PluginMenuTarget,
    context: JsonValue,
    wake_hwnd: usize,
) {
    if !has_extension_hooks() || is_global_safe_mode() {
        return;
    }
    let _ = EVENT_WORKER.try_send(WorkerJob::RefreshMenus {
        targets: vec![(target, context)],
        wake_hwnd,
    });
}

fn extract_optional_rpc_message(val: JsonValue) -> Option<String> {
    if val.is_null() {
        return None;
    }
    if let Some(s) = val.as_str() {
        let t = s.trim();
        return (!t.is_empty()).then(|| t.to_string());
    }
    val.get("message")
        .and_then(JsonValue::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

/// Invokes a registered plugin context-menu or status-pill action.
pub async fn invoke_menu_action(
    plugin_id: &str,
    action_id: &str,
    target: PluginMenuTarget,
    payload: JsonValue,
) -> Result<Option<String>, String> {
    if is_global_safe_mode() {
        return Err("安全模式已旁路第三方插件".to_string());
    }
    let (js_host, rpc_mgr, transport_opt, use_global_reg) = {
        let guard = GLOBAL_BRIDGE
            .read()
            .map_err(|_| "插件桥接状态不可用".to_string())?;
        (
            guard.js_host.clone(),
            guard.rpc_mgr.clone(),
            guard.all_endpoints.get(plugin_id).copied(),
            guard.use_global_registry,
        )
    };
    let transport = transport_opt.ok_or_else(|| format!("插件 '{plugin_id}' 未启用"))?;
    let res = match transport {
        PluginTransport::Js => {
            let host = js_host.ok_or_else(|| "JS 插件宿主未初始化".to_string())?;
            let pid = plugin_id.to_string();
            let aid = action_id.to_string();
            tokio::task::spawn_blocking(move || host.invoke_menu_action(&pid, &aid, target, &payload))
                .await
                .map_err(|e| format!("菜单操作任务失败: {e}"))
                .and_then(|r| r)
        }
        PluginTransport::Rpc => {
            let client = rpc_mgr
                .as_ref()
                .and_then(|m| m.get(plugin_id))
                .ok_or_else(|| format!("子进程插件 '{plugin_id}' 未连接"))?;
            client
                .call(
                    "hooks.invoke_menu_action",
                    json!({ "action_id": action_id, "target": target, "context": payload }),
                    Duration::from_secs(10),
                )
                .await
                .map(extract_optional_rpc_message)
                .map_err(|e| e.to_string())
        }
    };
    match &res {
        Ok(_) => record_plugin_outcome(plugin_id, Ok(()), use_global_reg),
        Err(err) => record_plugin_outcome(plugin_id, Err(err), use_global_reg),
    }
    res
}

/// Invokes a declarative `SettingControl::Action` hook on an enabled plugin.
pub async fn invoke_settings_action(
    plugin_id: &str,
    key: &str,
) -> Result<Option<String>, String> {
    if is_global_safe_mode() {
        return Err("安全模式已旁路第三方插件".to_string());
    }
    let (js_host, rpc_mgr, transport_opt, use_global_reg) = {
        let guard = GLOBAL_BRIDGE
            .read()
            .map_err(|_| "插件桥接状态不可用".to_string())?;
        (
            guard.js_host.clone(),
            guard.rpc_mgr.clone(),
            guard.all_endpoints.get(plugin_id).copied(),
            guard.use_global_registry,
        )
    };
    let transport = transport_opt.ok_or_else(|| format!("插件 '{plugin_id}' 未启用"))?;
    let res = match transport {
        PluginTransport::Js => {
            let host = js_host.ok_or_else(|| "JS 插件宿主未初始化".to_string())?;
            let pid = plugin_id.to_string();
            let k = key.to_string();
            tokio::task::spawn_blocking(move || host.invoke_settings_action(&pid, &k))
                .await
                .map_err(|e| format!("设置操作任务失败: {e}"))
                .and_then(|r| r)
        }
        PluginTransport::Rpc => {
            let client = rpc_mgr
                .as_ref()
                .and_then(|m| m.get(plugin_id))
                .ok_or_else(|| format!("子进程插件 '{plugin_id}' 未连接"))?;
            client
                .call(
                    "settings.action",
                    json!({ "key": key }),
                    NETWORK_HOOK_TIMEOUT,
                )
                .await
                .map(extract_optional_rpc_message)
                .map_err(|e| e.to_string())
        }
    };
    match &res {
        Ok(_) => record_plugin_outcome(plugin_id, Ok(()), use_global_reg),
        Err(err) => record_plugin_outcome(plugin_id, Err(err), use_global_reg),
    }
    res
}

/// Runs [`invoke_menu_action`] on a background task and sends `AsyncMsg::PluginActionResult`.
#[cfg(target_os = "windows")]
pub fn invoke_menu_action_async(
    rt: &tokio::runtime::Handle,
    plugin_id: String,
    action_id: String,
    target: PluginMenuTarget,
    payload: JsonValue,
    tx: mpsc::Sender<crate::app_ui::AsyncMsg>,
    wake_hwnd: usize,
) {
    rt.spawn(async move {
        let res = invoke_menu_action(&plugin_id, &action_id, target, payload).await;
        match res {
            Ok(Some(message)) => {
                let _ = tx.send(crate::app_ui::AsyncMsg::PluginActionResult {
                    plugin_id,
                    message,
                    is_error: false,
                });
                wake_ui_window(wake_hwnd);
            }
            Ok(None) => {}
            Err(message) => {
                let _ = tx.send(crate::app_ui::AsyncMsg::PluginActionResult {
                    plugin_id,
                    message,
                    is_error: true,
                });
                wake_ui_window(wake_hwnd);
            }
        }
    });
}

/// Runs [`invoke_settings_action`] on a background task and sends `AsyncMsg::PluginActionResult`.
#[cfg(target_os = "windows")]
pub fn invoke_settings_action_async(
    rt: &tokio::runtime::Handle,
    plugin_id: String,
    key: String,
    tx: mpsc::Sender<crate::app_ui::AsyncMsg>,
    wake_hwnd: usize,
) {
    rt.spawn(async move {
        let res = invoke_settings_action(&plugin_id, &key).await;
        match res {
            Ok(Some(message)) => {
                let _ = tx.send(crate::app_ui::AsyncMsg::PluginActionResult {
                    plugin_id,
                    message,
                    is_error: false,
                });
                wake_ui_window(wake_hwnd);
            }
            Ok(None) => {}
            Err(message) => {
                let _ = tx.send(crate::app_ui::AsyncMsg::PluginActionResult {
                    plugin_id,
                    message,
                    is_error: true,
                });
                wake_ui_window(wake_hwnd);
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backends::StreamResolveRequest;
    use crate::comments::CommentTrackQuery;
    use crate::paths::ScopedTestDataDir;
    use crate::plugins::{SafeModePolicy, SafeModeReason};
    use std::path::Path;

    fn flush_event_worker() {
        let (tx, rx) = mpsc::channel();
        EVENT_WORKER.send(WorkerJob::Flush(tx)).expect("send flush");
        rx.recv_timeout(Duration::from_secs(5))
            .expect("flush event worker");
    }

    fn reset_bridge_state(reg: &PluginRegistry, js_host: &Arc<JsPluginHost>, rpc_mgr: &Arc<RpcPluginManager>) {
        reg.set_safe_mode(Some(SafeModePolicy::active_with(SafeModeReason::CliFlag)));
        sync_runtime_from(reg, js_host, rpc_mgr);
        reg.set_safe_mode(None);
    }

    fn install_five_in_one_js_plugin(root: &Path, id: &str) {
        let dir = root.join("plugins").join(id);
        std::fs::create_dir_all(&dir).unwrap();
        let manifest = json!({
            "id": id,
            "name": "Demo 5-in-1",
            "short_label": "Demo5",
            "accent_color": "#38bdf8",
            "version": "1.0.0",
            "author": "QA",
            "kind": "script_js",
            "capabilities": [
                "music_source",
                "lyrics_source",
                "lyrics_transform",
                "comment_source",
                "extension_hooks"
            ],
            "entry": "index.js",
            "settings_schema": {
                "fields": [
                    {
                        "key": "ping",
                        "label": "Ping",
                        "control": { "type": "action", "button_label": "Run Ping" }
                    }
                ]
            }
        });
        std::fs::write(dir.join("plugin.json"), manifest.to_string()).unwrap();

        let code = r#"
const seenEvents = [];
am.register({
  musicSource: {
    home() {
      return { sections: [], songs: [] };
    },
    search(query) {
      return { page: 1, page_size: 20, is_end: true, tracks: [] };
    },
    resolveStream(track, quality) {
      return {
        url: "https://example.invalid/stream/" + track.id + "/" + quality + ".flac",
        quality_label: "FLAC"
      };
    }
  },
  lyricsSource: {
    fetchLyrics(query) {
      return {
        format: "structured",
        lines: [
          {
            start_ms: 1000,
            end_ms: 3000,
            text: "こんにちは世界",
            translation: "你好世界",
            romaji: "konnichiwa sekai",
            vocal_part: "v2",
            words: [
              { text: "こんにちは", start_ms: 1000, end_ms: 2000, emphasized: true },
              { text: "世界", start_ms: 2000, end_ms: 3000, emphasized: false }
            ]
          },
          {
            start_ms: 2200,
            end_ms: 3000,
            text: "(yeah)",
            is_bg: true,
            words: [
              { text: "(yeah)", start_ms: 2200, end_ms: 3000, emphasized: false }
            ]
          }
        ]
      };
    }
  },
  lyricsTransform: {
    transformLyrics(doc) {
      doc.lines = doc.lines.map(function(l) {
        l.romaji = l.romaji || ("rom:" + l.text);
        l.translation = l.translation || ("tr:" + l.text);
        return l;
      });
      return doc;
    }
  },
  commentSource: {
    fetchComments(query) {
      return {
        page: query.page,
        page_size: query.page_size,
        total: 42,
        items: [
          {
            id: "c1",
            user_name: "Listener",
            avatar_url: "",
            content: "Great song: " + query.title,
            time_text: "2026/01/01",
            ip_location: "来自上海",
            liked_count: 99
          }
        ]
      };
    }
  },
  extensionHooks: {
    onEvent(ev) {
      seenEvents.push(ev.type);
    },
    getMenuItems(target) {
      if (target === "track") {
        return [{ id: "copy_meta", label: "复制插件信息" }];
      }
      if (target === "status_pill") {
        return [{ id: "pill_ok", label: "Demo5 Ready" }];
      }
      return [];
    },
    onMenuAction(itemId, target, ctx) {
      return { message: "menu:" + itemId + ":" + target + ":" + seenEvents.length };
    },
    onSettingsAction(key) {
      return "settings:" + key + ":ok";
    }
  }
});
"#;
        std::fs::write(dir.join("index.js"), code).unwrap();
    }

    #[tokio::test]
    async fn five_in_one_js_plugin_end_to_end_and_safe_mode() {
        let guard = ScopedTestDataDir::temp_unique("bridge_e2e_5in1");
        let pid = "com.example.bridge_five_in_one";
        install_five_in_one_js_plugin(guard.root(), pid);

        let reg = PluginRegistry::open_at(guard.root());
        reg.set_enabled(pid, true).unwrap();
        let js_host = Arc::new(JsPluginHost::new_for_test(guard.root()));
        let rpc_mgr = Arc::new(RpcPluginManager::new());

        struct BridgeCleanup<'a> {
            reg: &'a PluginRegistry,
            js_host: Arc<JsPluginHost>,
            rpc_mgr: Arc<RpcPluginManager>,
        }
        impl Drop for BridgeCleanup<'_> {
            fn drop(&mut self) {
                reset_bridge_state(self.reg, &self.js_host, &self.rpc_mgr);
            }
        }
        let _cleanup = BridgeCleanup {
            reg: &reg,
            js_host: Arc::clone(&js_host),
            rpc_mgr: Arc::clone(&rpc_mgr),
        };

        sync_runtime_from(&reg, &js_host, &rpc_mgr);

        // 1. Dynamic BackendId >= 9 registered and resolves stream
        let backends_list = list_active_plugin_backends();
        let (bid, _, disp, accent) = backends_list
            .iter()
            .find(|(_, id, _, _)| id == pid)
            .cloned()
            .expect("plugin backend registered");
        assert!(bid.raw() >= BackendId::FIRST_DYNAMIC_ID);
        assert_eq!(disp, "Demo 5-in-1");
        assert_eq!(accent, Color::rgb(0x38, 0xbd, 0xf8));

        let handle = backends::backend_by_id(bid).expect("backend_by_id handle");
        let stream = handle
            .resolve_stream(
                &TrackRecord {
                    id: "trk-7".into(),
                    title: "Song".into(),
                    ..Default::default()
                },
                &StreamResolveRequest {
                    quality_hint: "flac".into(),
                    ..Default::default()
                },
            )
            .await
            .expect("resolve stream");
        assert_eq!(stream.url, "https://example.invalid/stream/trk-7/flac.flac");

        // 2. LyricsSource structured word-by-word lyrics
        let fetched = fetch_plugin_lyrics(&PluginLyricsQuery {
            title: "Hello".into(),
            artist: "World".into(),
            ..Default::default()
        })
        .await
        .expect("plugin lyrics");
        assert!(fetched.is_syllable_synced);
        assert_eq!(fetched.lines.len(), 1);
        let l0 = &fetched.lines[0];
        assert_eq!(l0.romaji.as_deref(), Some("konnichiwa sekai"));
        assert_eq!(l0.translation.as_deref(), Some("你好世界"));
        assert!(l0.is_duet_secondary);
        assert_eq!(l0.syllables.len(), 2);
        assert_eq!(l0.syllables[0].utf16_start, 0);
        assert_eq!(l0.syllables[0].utf16_len, 5);
        assert!(l0.syllables[0].is_explicit_emphasis);
        assert!(!l0.word_cjk_units.is_empty());
        assert_eq!(l0.bg_text.as_deref(), Some("(yeah)"));
        assert_eq!(l0.bg_syllables.len(), 1);

        // 3. LyricsTransform adds romaji + translation while preserving existing syllables
        let orig_syls = vec![
            LyricSyllable {
                text: "青".into(),
                start_sec: 0.0,
                end_sec: 0.5,
                utf16_start: 0,
                utf16_len: 1,
                is_sustained: false,
                is_explicit_emphasis: true,
            },
            LyricSyllable {
                text: "空".into(),
                start_sec: 0.5,
                end_sec: 1.2,
                utf16_start: 1,
                utf16_len: 1,
                is_sustained: true,
                is_explicit_emphasis: false,
            },
        ];
        let base_doc = ParsedLyrics {
            source_name: "BuiltIn".into(),
            is_syllable_synced: true,
            lines: vec![LyricLine {
                start_sec: 0.0,
                end_sec: 1.2,
                text: "青空".into(),
                word_cjk_units: build_word_cjk_units_from_syllables(&orig_syls),
                char_units: build_char_units_from_syllables(&orig_syls),
                syllables: orig_syls,
                has_word_sync: true,
                ..LyricLine::default()
            }],
            songwriters: vec!["Composer".into()],
            source_lang: Some("ja".into()),
        };
        let orig_hash = base_doc.content_hash();
        let transformed = apply_plugin_lyrics_transforms(base_doc).await;
        assert_eq!(transformed.lines[0].romaji.as_deref(), Some("rom:青空"));
        assert_eq!(transformed.lines[0].translation.as_deref(), Some("tr:青空"));
        assert_eq!(transformed.lines[0].syllables.len(), 2);
        assert!(transformed.lines[0].syllables[0].is_explicit_emphasis);
        assert_eq!(transformed.lines[0].word_cjk_units.len(), 2);
        assert_eq!(transformed.songwriters, vec!["Composer".to_string()]);
        assert_ne!(transformed.content_hash(), orig_hash);

        // 4. CommentSource appears in available_platforms and returns parsed CommentsPageResult
        let platforms = comments::available_platforms();
        assert_eq!(platforms.len(), 5);
        assert_eq!(
            platforms[4],
            CommentPlatform::Plugin {
                id: pid.to_string(),
                label: "Demo5".to_string(),
            }
        );
        let cpage = comments::fetch_comments_page(comments::CommentsFetchRequest {
            query: CommentTrackQuery {
                title: "Aozora".into(),
                artist: "Artist".into(),
                ..Default::default()
            },
            platform: platforms[4].clone(),
            tab: CommentSortTab::Hot,
            page: 1,
            resolved_song_id: Some("song-99".into()),
            want_other_total: false,
            ncm_cookie: None,
            bili_cookie: None,
        })
        .await;
        assert_eq!(cpage.error, None);
        assert_eq!(cpage.hot_total, Some(42));
        assert_eq!(cpage.total_pages, 3);
        assert_eq!(cpage.items.len(), 1);
        assert_eq!(cpage.items[0].content, "Great song: Aozora");
        assert_eq!(cpage.items[0].liked_count, 99);

        // 5. ExtensionHooks: cached menus, lifecycle event, menu action, settings action
        let track_items = collect_menu_items_cached(PluginMenuTarget::Track);
        assert_eq!(track_items.len(), 1);
        assert_eq!(track_items[0].id, "copy_meta");
        assert_eq!(track_items[0].plugin_id, pid);
        let pills = cached_status_pills();
        assert_eq!(pills.len(), 1);
        assert_eq!(pills[0].label, "Demo5 Ready");

        emit_lifecycle_event(PluginLifecycleEvent::PlaybackStateChanged {
            is_playing: true,
            position_ms: 1234,
        });
        flush_event_worker();

        let menu_msg = invoke_menu_action(pid, "copy_meta", PluginMenuTarget::Track, json!({}))
            .await
            .expect("menu action");
        assert_eq!(menu_msg.as_deref(), Some("menu:copy_meta:track:1"));

        let settings_msg = invoke_settings_action(pid, "ping")
            .await
            .expect("settings action");
        assert_eq!(settings_msg.as_deref(), Some("settings:ping:ok"));

        // 6. Safe Mode unregisters backend and leaves 0 active lyrics/comments/extension plugins
        reset_bridge_state(&reg, &js_host, &rpc_mgr);
        assert!(backends::backend_by_id(bid).is_none());
        assert!(list_active_plugin_backends().is_empty());
        assert!(!has_lyrics_sources());
        assert!(!has_lyrics_transforms());
        assert!(!has_comment_sources());
        assert!(!has_extension_hooks());
        assert!(!has_status_pills());
        assert_eq!(comments::available_platforms().len(), 4);
        assert!(!js_host.is_plugin_loaded(pid));
    }

    #[test]
    fn romaji_line_parsing_and_qrc_conversion_and_comments_modal_plugin_select() {
        let qrc = r#"<Lyric_1 LyricType="1" LyricContent="[1000,2000]你(1000,800)好(1800,1200)"/>"#;
        let parsed = parse_plugin_lyrics_doc(
            "p.qrc",
            "QRC Plugin",
            PluginLyricsDoc {
                format: PluginLyricsFormat::Qrc,
                raw: qrc.to_string(),
                lines: Vec::new(),
                source_plugin_id: "p.qrc".to_string(),
            },
        )
        .expect("qrc parsed");
        assert_eq!(parsed.source_name, "QRC Plugin");
        assert!(parsed.is_syllable_synced);
        assert_eq!(parsed.lines[0].text, "你好");
        assert_eq!(parsed.lines[0].syllables.len(), 2);
        assert_eq!(parsed.lines[0].romaji, None);

        // Also confirm CommentsModalState::apply accepts CommentPlatform::Plugin
        #[cfg(target_os = "windows")]
        {
            use crate::app_ui::{CommentsModalAction, CommentsModalState};
            let mut modal = CommentsModalState::default();
            let q = CommentTrackQuery::from_now_playing(
                "Track",
                "Artist",
                180.0,
                None,
                PlaybackBackend::AppleMusicNative,
            );
            let _ = modal.open_for(q, CommentPlatform::Ncm);
            let plugin_plat = CommentPlatform::Plugin {
                id: "com.example.comments".into(),
                label: "ExCom".into(),
            };
            let (_, req) = modal
                .apply(CommentsModalAction::SelectPlatform(plugin_plat.clone()))
                .expect("plugin platform fetch plan");
            assert_eq!(modal.platform, plugin_plat);
            assert_eq!(req.platform, plugin_plat);
        }
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn desktop_lyrics_renders_romaji_with_zero_d2d_errors() {
        use crate::desktop_lyrics::{
            overlay_size_px, resolve_frame, DesktopLyricsStyle, DesktopLyricsTrack,
            OverlayRenderInput, OverlayRenderer,
        };
        use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};

        let com_hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        struct ComGuard(bool);
        impl Drop for ComGuard {
            fn drop(&mut self) {
                if self.0 {
                    unsafe { CoUninitialize() };
                }
            }
        }
        let _com = ComGuard(com_hr.is_ok());

        let parsed = ParsedLyrics {
            source_name: "Test".into(),
            is_syllable_synced: false,
            lines: vec![LyricLine {
                start_sec: 1.0,
                end_sec: 4.0,
                text: "こんにちは".into(),
                translation: Some("你好".into()),
                romaji: Some("konnichiwa".into()),
                ..LyricLine::default()
            }],
            songwriters: Vec::new(),
            source_lang: Some("ja".into()),
        };
        let track = DesktopLyricsTrack::from_parsed(&parsed);
        assert_eq!(track.lines[0].romaji.as_deref(), Some("konnichiwa"));
        let frame = resolve_frame(Some(&track), "T - A", 2.0, true);
        assert_eq!(frame.romaji, Some("konnichiwa"));
        assert_eq!(frame.secondary, Some("你好"));

        let style = DesktopLyricsStyle::default();
        let fonts = crate::desktop_lyrics::DesktopLyricsFonts::default();
        let (w, h) = overlay_size_px(style.font_size, 1.0);
        let mut renderer = OverlayRenderer::new().expect("overlay renderer");
        renderer
            .render(&OverlayRenderInput {
                width_px: w as u32,
                height_px: h as u32,
                scale: 1.0,
                style,
                fonts: &fonts,
                frame,
                track: Some(&track),
                hover_t: 0.0,
                hovered_button: None,
                pressed_button: None,
                playing: true,
            })
            .expect("render romaji desktop lyrics");
    }
}
