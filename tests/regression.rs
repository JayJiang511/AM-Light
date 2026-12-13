//! Unified integration regression test harness for AM-Light.
//!
//! Grouping domain suites as submodules under a single `tests/regression.rs` entry crate
//! keeps each domain isolated in its own file under `tests/regression/` while performing
//! a single Fat-LTO link under `cargo test --release`.

#[path = "regression/common.rs"]
mod common;

#[path = "regression/audio_dsp_and_viz.rs"]
mod audio_dsp_and_viz;
#[path = "regression/auth_and_api.rs"]
mod auth_and_api;
#[path = "regression/bili_pro_suite.rs"]
mod bili_pro_suite;
#[path = "regression/lyrics_regression.rs"]
mod lyrics_regression;
#[path = "regression/repo_hygiene_gates.rs"]
mod repo_hygiene_gates;
#[path = "regression/settings_compat.rs"]
mod settings_compat;
#[path = "regression/ui_state_and_settings.rs"]
mod ui_state_and_settings;
#[path = "regression/ui_visual_and_glass.rs"]
mod ui_visual_and_glass;
