//! Boot crash-loop detection and non-destructive Safe Mode policy.
//!
//! Tracks recent unclean startup timestamps in milliseconds. If `BOOT_CRASH_THRESHOLD` (2) prior
//! unclean starts fall within `BOOT_CRASH_WINDOW_SEC` (10 seconds), Safe Mode activates
//! automatically without clearing or mutating persisted user plugin settings.

use crate::plugins::secret_store::{
    atomic_write_bytes, ensure_not_prod_appdata_in_sandbox, read_bounded_utf8_file,
};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Sliding window (seconds) in which repeated unclean starts auto-trigger Safe Mode.
pub const BOOT_CRASH_WINDOW_SEC: u64 = 10;
/// Number of prior unclean starts within `BOOT_CRASH_WINDOW_SEC` required to auto-trigger Safe Mode.
pub const BOOT_CRASH_THRESHOLD: u32 = 2;

const MAX_BOOT_GUARD_BYTES: usize = 64 * 1024;
const MAX_RECORDED_STARTS: usize = 16;

/// Reason why Safe Mode was activated for the current process.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SafeModeReason {
    CliFlag,
    BootCrashLoop { unclean_starts: u32, window_sec: u64 },
}

/// Active Safe Mode policy and its per-subsystem bypass flags.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SafeModePolicy {
    pub active: bool,
    pub reason: Option<SafeModeReason>,
    pub bypass_third_party_plugins: bool,
    pub bypass_custom_shaders: bool,
    pub bypass_custom_lyrics_pages: bool,
    pub bypass_native_dsp: bool,
}

impl SafeModePolicy {
    pub fn inactive() -> Self {
        Self::default()
    }

    pub fn active_with(reason: SafeModeReason) -> Self {
        Self {
            active: true,
            reason: Some(reason),
            bypass_third_party_plugins: true,
            bypass_custom_shaders: true,
            bypass_custom_lyrics_pages: true,
            bypass_native_dsp: true,
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct BootGuardFile {
    /// Recent startup timestamps (Unix milliseconds) not yet cleared by a clean shutdown.
    unclean_start_ms: Vec<u64>,
}

/// File-backed boot crash-loop detector.
#[derive(Clone, Debug)]
pub struct BootCrashGuard {
    path: PathBuf,
}

impl BootCrashGuard {
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    pub fn default_guard() -> Self {
        Self::new(crate::paths::boot_guard_path())
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Returns `true` if CLI arguments explicitly request Safe Mode (`--safe-mode` / `/safe-mode`).
    pub fn parse_safe_mode_flag<I, S>(args: I) -> bool
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        args.into_iter().any(|raw| {
            let a = raw.as_ref().trim();
            a.eq_ignore_ascii_case("--safe-mode") || a.eq_ignore_ascii_case("/safe-mode")
        })
    }

    /// Records the current startup using wall-clock Unix milliseconds and evaluates Safe Mode.
    pub fn record_startup_and_evaluate(&self, cli_safe_mode: bool) -> SafeModePolicy {
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        self.record_startup_and_evaluate_at(now_ms, cli_safe_mode)
    }

    /// Deterministic startup evaluation operating on an explicit Unix-millisecond timestamp.
    pub fn record_startup_and_evaluate_at(
        &self,
        now_ms: u64,
        cli_safe_mode: bool,
    ) -> SafeModePolicy {
        if cli_safe_mode {
            return SafeModePolicy::active_with(SafeModeReason::CliFlag);
        }

        let mut state: BootGuardFile = read_bounded_utf8_file(&self.path, MAX_BOOT_GUARD_BYTES)
            .ok()
            .and_then(|s| {
                serde_json::from_str::<BootGuardFile>(s.trim_start_matches('\u{feff}')).ok()
            })
            .unwrap_or_default();

        let window_ms = BOOT_CRASH_WINDOW_SEC.saturating_mul(1_000);
        // Ignore stale entries and future-skewed timestamps so a corrupt `u64::MAX` cannot stick.
        state
            .unclean_start_ms
            .retain(|&ts| ts <= now_ms && now_ms.saturating_sub(ts) <= window_ms);

        let prior_unclean = state.unclean_start_ms.len().min(u32::MAX as usize) as u32;
        state.unclean_start_ms.push(now_ms);
        if state.unclean_start_ms.len() > MAX_RECORDED_STARTS {
            let drain = state.unclean_start_ms.len() - MAX_RECORDED_STARTS;
            state.unclean_start_ms.drain(..drain);
        }

        if let Ok(json) = serde_json::to_string(&state) {
            let _ = atomic_write_bytes(&self.path, json.as_bytes());
        }

        if prior_unclean >= BOOT_CRASH_THRESHOLD {
            SafeModePolicy::active_with(SafeModeReason::BootCrashLoop {
                unclean_starts: prior_unclean,
                window_sec: BOOT_CRASH_WINDOW_SEC,
            })
        } else {
            SafeModePolicy::inactive()
        }
    }

    /// Clears recorded unclean startup timestamps after an orderly shutdown.
    pub fn mark_clean_shutdown(&self) {
        if ensure_not_prod_appdata_in_sandbox(&self.path).is_err() {
            return;
        }
        let _ = std::fs::remove_file(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::ScopedTestDataDir;

    fn assert_all_bypasses(policy: &SafeModePolicy, expected: bool) {
        assert_eq!(policy.active, expected);
        assert_eq!(policy.bypass_third_party_plugins, expected);
        assert_eq!(policy.bypass_custom_shaders, expected);
        assert_eq!(policy.bypass_custom_lyrics_pages, expected);
        assert_eq!(policy.bypass_native_dsp, expected);
    }

    #[test]
    fn cli_flag_activates_safe_mode_immediately() {
        assert!(BootCrashGuard::parse_safe_mode_flag(["--safe-mode"]));
        assert!(BootCrashGuard::parse_safe_mode_flag(["--foo", "--SAFE-MODE"]));
        assert!(BootCrashGuard::parse_safe_mode_flag(["/safe-mode"]));
        assert!(!BootCrashGuard::parse_safe_mode_flag(["--normal"]));

        let dir = ScopedTestDataDir::temp_unique("guard_cli");
        let guard = BootCrashGuard::new(dir.root().join("boot_guard.json"));
        let policy = guard.record_startup_and_evaluate_at(1_000, true);
        assert_all_bypasses(&policy, true);
        assert_eq!(policy.reason, Some(SafeModeReason::CliFlag));
    }

    #[test]
    fn two_unclean_starts_within_10s_triggers_and_clean_shutdown_resets() {
        let dir = ScopedTestDataDir::temp_unique("guard_loop");
        let guard = BootCrashGuard::new(dir.root().join("boot_guard.json"));

        // Start 1 (t=100s) -> normal; then crashes uncleanly (1 unclean start).
        assert_all_bypasses(&guard.record_startup_and_evaluate_at(100_000, false), false);

        // Start 2 (t=104s, 1 prior unclean start) -> stays normal; crashes uncleanly (2 unclean starts).
        assert_all_bypasses(&guard.record_startup_and_evaluate_at(104_000, false), false);

        // Start 3 (t=109s, 2 prior unclean starts within 10s) -> activates Safe Mode with all 4 bypasses!
        let tripped = guard.record_startup_and_evaluate_at(109_000, false);
        assert_all_bypasses(&tripped, true);
        assert_eq!(
            tripped.reason,
            Some(SafeModeReason::BootCrashLoop {
                unclean_starts: 2,
                window_sec: BOOT_CRASH_WINDOW_SEC,
            })
        );

        // Clean shutdown resets state.
        guard.mark_clean_shutdown();
        assert!(!guard.path().exists());
        assert_all_bypasses(&guard.record_startup_and_evaluate_at(110_000, false), false);
    }

    #[test]
    fn unclean_starts_more_than_10s_apart_stay_normal() {
        let dir = ScopedTestDataDir::temp_unique("guard_window");
        let guard = BootCrashGuard::new(dir.root().join("boot_guard.json"));

        assert!(!guard.record_startup_and_evaluate_at(100_000, false).active);
        // 10_001 ms later -> first entry expired.
        assert!(!guard.record_startup_and_evaluate_at(110_001, false).active);
        // 5s after second -> only 1 prior entry inside window -> still normal.
        assert!(!guard.record_startup_and_evaluate_at(115_000, false).active);
    }

    #[test]
    fn corrupt_boot_guard_json_recovers_safely() {
        let dir = ScopedTestDataDir::temp_unique("guard_corrupt");
        let path = dir.root().join("boot_guard.json");
        std::fs::write(&path, "{not valid json!!!").expect("write corrupt");

        let guard = BootCrashGuard::new(path.clone());
        let policy = guard.record_startup_and_evaluate_at(50_000, false);
        assert_all_bypasses(&policy, false);

        let rewritten = std::fs::read_to_string(&path).expect("read recovered");
        assert!(rewritten.contains("50000"));
    }
}
