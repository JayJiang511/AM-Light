//! Repository-wide recursive source hygiene and structural invariant gates.
//!
//! All checks walk `src/**/*.rs` recursively so splitting monolithic files (`src/app_ui.rs`,
//! `src/d2d_renderer.rs`, `src/am_agent.rs`, `src/backends.rs`, etc.) into directory modules
//! NEVER weakens or breaks any hygiene gate.

use std::path::{Path, PathBuf};

fn walk_rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            walk_rs_files(&path, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
            out.push(path);
        }
    }
}

fn strip_inline_test_module(full: &str) -> &str {
    // Only strip a trailing column-0 `#[cfg(test)]\nmod *test* {` block, never mid-file
    // `#[cfg(test)]` helper fields/functions!
    let mut offset = 0usize;
    while let Some(pos) = full[offset..].find("#[cfg(test)]") {
        let abs = offset + pos;
        let line_start = full[..abs].rfind('\n').map(|i| i + 1).unwrap_or(0);
        if full[line_start..abs].trim().is_empty() {
            let after = full[abs + "#[cfg(test)]".len()..].trim_start();
            if let Some(rest) = after.strip_prefix("mod ") {
                let mod_name = rest
                    .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                    .next()
                    .unwrap_or("");
                let tail = rest[mod_name.len()..].trim_start();
                if mod_name.contains("test") && tail.starts_with('{') {
                    return &full[..line_start];
                }
            }
        }
        offset = abs + "#[cfg(test)]".len();
        if offset >= full.len() {
            break;
        }
    }
    full
}

fn collect_module_prod_sources(module_stem: &str) -> Vec<(PathBuf, String)> {
    let single = PathBuf::from(format!("src/{module_stem}.rs"));
    let dir = PathBuf::from(format!("src/{module_stem}"));
    let mut paths = Vec::new();
    if single.is_file() {
        paths.push(single);
    }
    if dir.is_dir() {
        walk_rs_files(&dir, &mut paths);
    }
    assert!(
        !paths.is_empty(),
        "expected either src/{module_stem}.rs or src/{module_stem}/**/*.rs to exist"
    );
    paths
        .into_iter()
        .filter(|p| p.file_name().and_then(|n| n.to_str()) != Some("tests.rs"))
        .map(|p| {
            let full = std::fs::read_to_string(&p).expect("read rs source");
            let prod = strip_inline_test_module(&full).to_string();
            (p, prod)
        })
        .collect()
}

#[test]
fn recursive_src_forbidden_copy_gate() {
    let mut files = Vec::new();
    walk_rs_files(Path::new("src"), &mut files);
    assert!(
        files.len() >= 35,
        "recursive src scan unexpectedly found only {} files",
        files.len()
    );

    for path in files {
        let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if file_name == "tests.rs" {
            continue;
        }
        let full_txt = std::fs::read_to_string(&path).expect("read rs");
        let prod_txt = strip_inline_test_module(&full_txt);

        for forbidden in ["无头", "Headless", "原装无损引擎直出"] {
            assert!(
                !prod_txt.contains(forbidden),
                "forbidden copy '{forbidden}' found in {:?}",
                path
            );
        }

        let norm = path.to_string_lossy().replace('\\', "/");
        let allow_chromium_switch = norm.contains("web_am_player") || norm.contains("spotify_player");
        let headless_scan = if allow_chromium_switch {
            prod_txt.replace("--headless=new", "")
        } else {
            prod_txt.to_string()
        };
        assert!(
            !headless_scan.contains("headless"),
            "forbidden copy 'headless' found in {:?}",
            path
        );
    }
}

#[test]
fn recursive_library_artists_requests_always_include_catalog() {
    let legacy_pat = concat!("v1/me/library/artists?", "limit=100&l=");
    let mut files = Vec::new();
    walk_rs_files(Path::new("src"), &mut files);
    for path in files {
        if path.file_name().and_then(|n| n.to_str()) == Some("tests.rs") {
            continue;
        }
        let full = std::fs::read_to_string(&path).expect("read rs");
        let prod = strip_inline_test_module(&full);
        assert!(
            !prod.contains(legacy_pat),
            "legacy library/artists request without include=catalog found in {:?}",
            path
        );
    }
}

#[test]
fn recursive_d2d_renderer_typography_and_dirty_clip_gates() {
    let sources = collect_module_prod_sources("d2d_renderer");
    let mut has_tnum = false;
    let mut has_slashed_zero = false;
    let mut suspend_calls = 0usize;
    let mut resume_calls = 0usize;

    for (path, prod) in &sources {
        let has_consolas_code = prod.lines().any(|line| {
            let trimmed = line.trim_start();
            !trimmed.starts_with("//") && line.contains("\"Consolas\"")
        });
        assert!(
            !has_consolas_code,
            "Consolas must be completely eliminated in favor of Inter + tnum/zero=0 (found in {:?})",
            path
        );
        if prod.contains("DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES") {
            has_tnum = true;
        }
        if prod.contains("DWRITE_FONT_FEATURE_TAG_SLASHED_ZERO") {
            has_slashed_zero = true;
        }
        suspend_calls += prod.matches("suspend_dirty_clip(").count();
        resume_calls += prod.matches("resume_dirty_clip(").count();
    }

    assert!(
        has_tnum && has_slashed_zero,
        "DirectWrite mono typography must configure tnum=1 and zero=0 across d2d_renderer"
    );
    assert!(
        suspend_calls >= 10 && resume_calls >= 10 && suspend_calls.abs_diff(resume_calls) <= 2,
        "suspend_dirty_clip ({suspend_calls}) and resume_dirty_clip ({resume_calls}) fell out of balance"
    );
}

#[test]
fn recursive_app_ui_settings_spatial_disclosure_gate() {
    let sources = collect_module_prod_sources("app_ui");
    let settings_file = sources
        .iter()
        .find(|(_, prod)| prod.contains("fn draw_settings_page"))
        .expect("fn draw_settings_page must exist in app_ui module");
    let src = &settings_file.1;
    let settings_pos = src
        .find("fn draw_settings_page")
        .expect("draw_settings_page");
    let spatial_pos = src[settings_pos..]
        .find("if self.show_advanced_spatial")
        .expect("show_advanced_spatial gate")
        + settings_pos;
    let atmos_pos = src[spatial_pos..]
        .find("\"杜比全景声\"")
        .expect("Dolby Atmos title inside spatial disclosure")
        + spatial_pos;
    let note_pos = src[atmos_pos..]
        .find("\"(搁置功能 大概率不能用)\"")
        .expect("Dolby Atmos shelved subtitle")
        + atmos_pos;
    assert!(
        note_pos > atmos_pos && note_pos - atmos_pos < 600,
        "Atmos shelved subtitle must appear immediately after Dolby Atmos title"
    );
    let section_slice = &src[spatial_pos.saturating_sub(600)..(note_pos + 600).min(src.len())];
    assert!(
        section_slice.contains("56.0 + 54.0 + 52.0 + 72.0"),
        "Section 8 expanded_h must account for 56px Row A height"
    );
}

#[test]
fn recursive_lib_com_security_init_order_and_visualizer_isolation() {
    let lib_sources = collect_module_prod_sources("lib");
    let (_, lib_src) = lib_sources
        .iter()
        .find(|(_, p)| p.contains("pub fn run_native_app()"))
        .expect("pub fn run_native_app() in src/lib.rs");
    let fn_start = lib_src
        .find("pub fn run_native_app()")
        .expect("run_native_app");
    let run_body = &lib_src[fn_start..];
    let sec_pos = run_body
        .find("init_process_com_security()")
        .expect("init_process_com_security call");
    let restore_pos = run_body
        .find("restore_stale_routing_on_startup()")
        .expect("restore_stale_routing_on_startup call");
    let d2d_pos = run_body
        .find("D2DRenderer::new")
        .expect("D2DRenderer::new call");
    let ui_pos = run_body.find("AppUi::new").expect("AppUi::new call");
    assert!(
        sec_pos < restore_pos && sec_pos < d2d_pos && sec_pos < ui_pos,
        "init_process_com_security must execute before any COM consumer in run_native_app"
    );

    let viz_sources = collect_module_prod_sources("visualizers");
    let (_, viz_src) = viz_sources
        .iter()
        .find(|(_, p)| p.contains("fn draw_osu_circle"))
        .expect("draw_osu_circle in visualizers");
    let split_pos = viz_src
        .find("fn draw_osu_circle")
        .expect("draw_osu_circle function");
    let non_inspector_src = &viz_src[split_pos..];
    assert!(
        !non_inspector_src.contains("应有音质") && !non_inspector_src.contains("实测音质"),
        "detailed audio quality cards must ONLY be shown in AudioInspector style"
    );
}

#[test]
fn recursive_http_client_centralization_and_cdn_isolation_gate() {
    let mut files = Vec::new();
    walk_rs_files(Path::new("src"), &mut files);
    for path in &files {
        if path.file_name().and_then(|n| n.to_str()) == Some("tests.rs") {
            continue;
        }
        let norm = path.to_string_lossy().replace('\\', "/");
        let full = std::fs::read_to_string(path).expect("read rs");
        let prod = strip_inline_test_module(&full);
        if norm.ends_with("src/http_client.rs") {
            let has_cookie_store_code = prod.lines().any(|line| {
                let t = line.trim_start();
                !t.starts_with("//") && t.contains("cookie_store(true)")
            });
            assert!(
                !has_cookie_store_code,
                "src/http_client.rs must never enable shared cookie_store (preserves CDN zero-cookie isolation)"
            );
            assert!(
                prod.contains("pub fn cdn_media()") && prod.contains("pub fn local_cdp()"),
                "src/http_client.rs must expose isolated cdn_media and local_cdp pools"
            );
        } else {
            let has_direct_builder = prod.lines().any(|line| {
                let t = line.trim_start();
                !t.starts_with("//")
                    && (t.contains("reqwest::Client::builder()")
                        || t.contains("reqwest::Client::new()"))
            });
            assert!(
                !has_direct_builder,
                "production HTTP client construction must be centralized in src/http_client.rs (found in {norm})"
            );
        }
    }
}

#[test]
fn recursive_app_paths_centralization_gate() {
    let mut files = Vec::new();
    walk_rs_files(Path::new("src"), &mut files);
    for path in &files {
        if path.file_name().and_then(|n| n.to_str()) == Some("tests.rs") {
            continue;
        }
        let norm = path.to_string_lossy().replace('\\', "/");
        if norm.ends_with("src/paths.rs") || norm.ends_with("src/binaural_dsp.rs") {
            continue;
        }
        let full = std::fs::read_to_string(path).expect("read rs");
        let prod = strip_inline_test_module(&full);
        assert!(
            !prod.contains(".join(\"AMLight\")") && !prod.contains(".join(\"AM-Light\")"),
            "production AM-Light data directory assembly must route through src/paths.rs (found in {norm})"
        );
    }
}

#[test]
fn recursive_dynamic_accent_token_gate() {
    // Accent-tinted UI must follow the user's custom accent (`Theme::accent()`), so the static
    // default tokens stay private to `src/theme.rs`. Fix offenders with:
    //   Theme::ACCENT_RED_HOVER -> Theme::accent_hover(), Theme::ACCENT_RED -> Theme::accent(),
    //   Theme::ROW_ACTIVE -> Theme::row_active()
    let mut files = Vec::new();
    walk_rs_files(Path::new("src"), &mut files);
    for path in files {
        let norm = path.to_string_lossy().replace('\\', "/");
        if norm.ends_with("src/theme.rs") {
            continue;
        }
        let txt = std::fs::read_to_string(&path).expect("read rs");
        for token in ["Theme::ACCENT_RED", "Theme::ROW_ACTIVE"] {
            assert!(
                !txt.contains(token),
                "{token} found in {norm}; use the dynamic accent getters instead"
            );
        }
    }
}