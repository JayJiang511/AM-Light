//! Dedicated UI module for Custom Audio Sources (`自定义音源`) & Track Download Manager (`支持下载`).
//!
//! Exposes [`AppUi::draw_custom_sources_section`] so both the `PlaybackBackend::CustomSource` Home page
//! and the Settings -> Sources sub-page can mount the exact same Apple-HIG inset-grouped management UI
//! with minimal edits to shared files.

use super::*;
use crate::custom_sources::downloader::{self, DownloadTaskSnapshot, DownloadTaskStatus};
use crate::custom_sources::{CustomSourceFormat, CustomSourceQuality, CustomSourceRegistry};

/// Self-contained UI state for the Custom Audio Sources & Track Download Manager panel.
#[derive(Clone, Debug, Default)]
pub struct CustomSourceUiState {
    pub registry: CustomSourceRegistry,
    pub url_input: String,
    pub url_focused: bool,
    pub url_box_rect: RectF,
    pub importing: bool,
    pub refreshing_id: Option<String>,
    pub status_msg: Option<(String, bool)>,
    pub last_download_rev: u64,
    pub download_tasks: Vec<DownloadTaskSnapshot>,
}

/// Opens a native Win32 Open File Dialog filtered strictly to `.js` Custom Source scripts.
pub(in crate::app_ui) fn pick_custom_source_js_file_dialog() -> Option<PathBuf> {
    unsafe {
        use windows::core::{PCWSTR, PWSTR};
        use windows::Win32::Foundation::HWND;
        use windows::Win32::UI::Controls::Dialogs::{
            GetOpenFileNameW, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR, OFN_PATHMUSTEXIST, OPENFILENAMEW,
        };

        let mut file_buf = [0u16; 1024];
        let filter: Vec<u16> = "JavaScript 音源 (*.js)\0*.js\0All Files (*.*)\0*.*\0\0"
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

fn format_bytes_human(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

fn format_badge_palette(fmt: CustomSourceFormat, is_light: bool) -> (Color, Color) {
    match (fmt, is_light) {
        (CustomSourceFormat::LxMusic, true) => {
            (Color::rgba(124, 58, 237, 0.14), Color::rgb(109, 40, 217))
        }
        (CustomSourceFormat::LxMusic, false) => {
            (Color::rgba(139, 92, 246, 0.22), Color::rgb(196, 181, 253))
        }
        (CustomSourceFormat::MusicFree, true) => {
            (Color::rgba(13, 148, 136, 0.14), Color::rgb(15, 118, 110))
        }
        (CustomSourceFormat::MusicFree, false) => {
            (Color::rgba(20, 184, 166, 0.22), Color::rgb(94, 234, 212))
        }
        (CustomSourceFormat::SimpleJs, true) => {
            (Color::rgba(217, 119, 6, 0.14), Color::rgb(180, 83, 9))
        }
        (CustomSourceFormat::SimpleJs, false) => {
            (Color::rgba(245, 158, 11, 0.22), Color::rgb(252, 211, 77))
        }
    }
}

impl AppUi {
    /// Syncs live track download task snapshots whenever the global downloader revision increments.
    pub(in crate::app_ui) fn sync_custom_download_tasks(&mut self) -> bool {
        let rev = downloader::download_state_rev();
        if rev != self.custom_source_ui.last_download_rev {
            self.custom_source_ui.last_download_rev = rev;
            self.custom_source_ui.download_tasks = downloader::list_download_tasks();
            return true;
        }
        false
    }

    /// Reloads persisted custom source registry from disk (safe in both normal and sandbox modes).
    pub(in crate::app_ui) fn reload_custom_source_registry(&mut self) {
        self.custom_source_ui.registry = crate::custom_sources::load_registry();
    }

    /// Returns `true` if `track` can be downloaded via AM-Light's Track Download Manager.
    pub(in crate::app_ui) fn is_track_downloadable(&self, tr: &AgentTrackInput) -> bool {
        let id = tr.id.trim();
        if id.starts_with("local:")
            || id.starts_with("webdav:")
            || id.starts_with("subsonic:")
            || id.starts_with(am_import::AM_PENDING_ID_PREFIX)
        {
            return false;
        }
        id.starts_with(crate::custom_sources::CUSTOM_TRACK_ID_PREFIX)
            || id.starts_with("ne:")
            || id.starts_with("qq:")
            || id.starts_with("kg:")
            || id.starts_with("bili:")
            || id.starts_with("http://")
            || id.starts_with("https://")
            || matches!(
                self.settings.playback_backend,
                PlaybackBackend::CustomSource
                    | PlaybackBackend::NetEase
                    | PlaybackBackend::QQMusic
                    | PlaybackBackend::KuGou
                    | PlaybackBackend::Bilibili
            )
            || self.custom_source_ui.registry.active_source().is_some()
    }

    /// Enqueues a background track download for `track` and notifies the UI thread on chunk progress.
    pub(in crate::app_ui) fn enqueue_track_download(&mut self, track: AgentTrackInput) {
        let target_dir = downloader::resolve_download_dir(&self.settings.download_dir);
        let quality = self.settings.custom_source_quality.api_str().to_string();
        let (ne_ck, ne_q) = runtime_ctx::netease_stream_creds();
        let (qq_ck, qq_q) = runtime_ctx::qq_stream_creds();
        let (kg_ck, kg_q) = runtime_ctx::kugou_stream_creds();
        let (bili_ck, bili_q, bili_cdn, bili_dolby) = runtime_ctx::bili_stream_creds();
        let spec = downloader::DownloadStreamSpec::ResolveByTrack {
            quality: quality.clone(),
            netease_cookie: ne_ck,
            netease_quality: ne_q,
            qq_cookie: qq_ck,
            qq_quality: qq_q,
            kugou_cookie: kg_ck,
            kugou_quality: kg_q,
            bili_cookie: bili_ck,
            bili_quality: bili_q,
            bili_cdn_pref: bili_cdn,
            bili_prefer_dolby: bili_dolby,
        };
        let hwnd = self.wake_hwnd;
        let snap = downloader::enqueue_download_task(
            self.rt.handle(),
            track.clone(),
            target_dir,
            quality,
            spec,
            move || {
                Self::post_ui_wake(hwnd);
            },
        );
        self.sync_custom_download_tasks();
        self.set_banner(format!("已加入下载队列：{}", snap.track.name), false);
    }

    /// Renders the dedicated Home page when `PlaybackBackend::CustomSource` is active.
    pub(in crate::app_ui) fn draw_custom_sources_home_page(
        &mut self,
        r: &mut D2DRenderer,
        x0: f32,
        mut y: f32,
        w: f32,
    ) -> f32 {
        let view_h = r.logical_height();
        let cw = w.min(760.0);
        let cx = x0 + ((w - cw) * 0.5).max(0.0);
        let accent = PlaybackBackend::CustomSource.accent_color();
        let is_light = Theme::is_light();

        // Page Header
        r.draw_text(
            "自定义音源与下载",
            RectF::new(cx, y, (cw - 190.0).max(160.0), 38.0),
            28.0,
            700,
            Theme::text_primary(),
            TextAlign::Left,
            true,
            false,
        );

        // Active source status pill on top right
        let active_opt = self.custom_source_ui.registry.active_source().cloned();
        let (pill_lbl, pill_bg, pill_fg) = if let Some(ref act) = active_opt {
            (
                format!("当前：{}", act.meta.name),
                if is_light {
                    accent.with_alpha(0.13)
                } else {
                    accent.with_alpha(0.22)
                },
                if is_light {
                    Color::rgb(109, 40, 217)
                } else {
                    Color::rgb(216, 180, 254)
                },
            )
        } else {
            (
                "未启用音源".to_string(),
                Theme::ink(0.08),
                Theme::text_secondary(),
            )
        };
        let status_pill = RectF::new(cx + cw - 182.0, y + 6.0, 182.0, 28.0);
        r.fill_rounded_rect(status_pill, 14.0, pill_bg);
        r.stroke_rounded_rect(status_pill, 14.0, pill_fg.with_alpha(0.28), 0.85);
        r.draw_text(
            &pill_lbl,
            status_pill.inset(10.0, 0.0),
            11.8,
            600,
            pill_fg,
            TextAlign::Center,
            true,
            false,
        );

        y += 38.0;
        r.draw_text(
            "兼容社区洛雪音源 (LX) 与 MusicFree 插件 · 隔离 QuickJS 沙箱运行 · 原生 WASAPI 播放与本地高速下载",
            RectF::new(cx, y, cw, 20.0),
            12.4,
            400,
            Theme::text_secondary(),
            TextAlign::Left,
            true,
            false,
        );
        y += 24.0;

        self.draw_custom_sources_section(r, cx, y, cw, view_h)
    }

    /// Reusable Apple-HIG inset-grouped Custom Audio Sources & Downloads section.
    /// Mounted both on `PlaybackBackend::CustomSource` Home AND inside Settings -> Sources!
    pub(in crate::app_ui) fn draw_custom_sources_section(
        &mut self,
        r: &mut D2DRenderer,
        cx: f32,
        mut y: f32,
        cw: f32,
        view_h: f32,
    ) -> f32 {
        let is_light = Theme::is_light();
        let accent = PlaybackBackend::CustomSource.accent_color();
        self.custom_source_ui.url_box_rect = RectF::default();
        self.sync_custom_download_tasks();

        // --------------------------------------------------------------------
        // 1. Import Card: Online URL + Local .js Picker + Quality Selector
        // --------------------------------------------------------------------
        {
            let has_status = self.custom_source_ui.importing
                || self.custom_source_ui.status_msg.is_some();
            let card_h = if has_status { 134.0f32 } else { 108.0f32 };
            let foot_h = 24.0f32;
            let sec_h = 25.0 + card_h + 6.0 + foot_h + 10.0;
            if y + sec_h >= -80.0 && y <= view_h + 80.0 {
                let cy = Self::draw_ipad_section_header(r, cx, y, cw, "导入自定义音源 (.js)");
                let card = RectF::new(cx, cy, cw, card_h);
                Self::draw_ipad_card_box(r, card, false);

                // Row 1: URL input box + Online Import + Local Import .js
                let local_btn_w = 104.0f32;
                let online_btn_w = 84.0f32;
                let gap = 8.0f32;
                let input_w = (cw - 36.0 - local_btn_w - online_btn_w - gap * 2.0).max(150.0);
                let input_r = RectF::new(cx + 18.0, cy + 12.0, input_w, 34.0);
                self.custom_source_ui.url_box_rect = input_r;

                let input_bg = if is_light {
                    Color::rgba(118, 118, 128, 0.10)
                } else {
                    Color::rgba(255, 255, 255, 0.07)
                };
                let input_border = if self.custom_source_ui.url_focused {
                    accent.with_alpha(0.85)
                } else {
                    Theme::card_border()
                };
                r.fill_rounded_rect(input_r, 9.0, input_bg);
                r.stroke_rounded_rect(
                    input_r,
                    9.0,
                    input_border,
                    if self.custom_source_ui.url_focused { 1.4 } else { 1.0 },
                );

                let display_url = if self.custom_source_ui.url_input.is_empty() {
                    if self.custom_source_ui.url_focused {
                        "|".to_string()
                    } else {
                        "粘贴在线 .js 音源链接 (https://...)，回车或点击在线导入".to_string()
                    }
                } else if self.custom_source_ui.url_focused {
                    format!("{}|", self.custom_source_ui.url_input)
                } else {
                    self.custom_source_ui.url_input.clone()
                };
                let url_col = if self.custom_source_ui.url_input.is_empty()
                    && !self.custom_source_ui.url_focused
                {
                    Theme::text_muted()
                } else {
                    Theme::text_primary()
                };
                r.draw_text(
                    &display_url,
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
                    action: UiAction::FocusCustomSourceUrlInput,
                });

                let online_r = RectF::new(input_r.right() + gap, cy + 13.0, online_btn_w, 32.0);
                let import_lbl = if self.custom_source_ui.importing {
                    "导入中..."
                } else {
                    "在线导入"
                };
                let can_online = !self.custom_source_ui.importing;
                self.draw_ipad_pill_btn(
                    r,
                    online_r,
                    import_lbl,
                    Some(accent),
                    false,
                    can_online.then_some(UiAction::CustomSourceImportUrl),
                );

                let local_r = RectF::new(online_r.right() + gap, cy + 13.0, local_btn_w, 32.0);
                self.draw_ipad_pill_btn(
                    r,
                    local_r,
                    "本地导入 .js",
                    None,
                    false,
                    can_online.then_some(UiAction::CustomSourceImportLocalFile),
                );

                Self::draw_ipad_divider(r, cx, cw, cy + 58.0);

                // Row 2: Preferred Quality selector
                r.draw_text(
                    "偏好音质",
                    RectF::new(cx + 18.0, cy + 62.0, 96.0, 44.0),
                    13.8,
                    500,
                    Theme::text_primary(),
                    TextAlign::Left,
                    true,
                    false,
                );
                let cur_q = self.settings.custom_source_quality;
                let q_items: [(&str, bool, UiAction); 4] = std::array::from_fn(|i| {
                    let q = CustomSourceQuality::ALL[i];
                    (q.label(), cur_q == q, UiAction::SetCustomSourceQuality(q))
                });
                self.draw_ipad_segmented(
                    r,
                    RectF::new(cx + 124.0, cy + 68.0, (cw - 142.0).max(240.0), 32.0),
                    q_items,
                    11.8,
                    false,
                );

                if has_status {
                    Self::draw_ipad_divider(r, cx, cw, cy + 106.0);
                    let (msg_text, msg_col) = if self.custom_source_ui.importing {
                        ("正在安全沙箱中校验音源脚本...", accent)
                    } else if let Some((ref txt, is_err)) = self.custom_source_ui.status_msg {
                        (
                            txt.as_str(),
                            if is_err {
                                if is_light {
                                    Color::rgb(205, 32, 44)
                                } else {
                                    Color::rgb(255, 105, 97)
                                }
                            } else {
                                Theme::signal_green()
                            },
                        )
                    } else {
                        ("", Theme::text_secondary())
                    };
                    r.draw_text(
                        msg_text,
                        RectF::new(cx + 18.0, cy + 109.0, cw - 36.0, 22.0),
                        11.8,
                        500,
                        msg_col,
                        TextAlign::Left,
                        true,
                        false,
                    );
                }

                Self::draw_ipad_section_footer(
                    r,
                    cx,
                    cy + card_h,
                    cw,
                    "支持洛雪音源 (LX) 与 MusicFree 插件格式。脚本运行在 32 MiB 内存 / 12 秒超时隔离沙箱中，禁用本地文件与系统命令访问。",
                    foot_h,
                );
            }
            y += sec_h;
        }

        // --------------------------------------------------------------------
        // 2. Imported Sources List Card
        // --------------------------------------------------------------------
        {
            let sources = self.custom_source_ui.registry.sources.clone();
            let active_id = self
                .custom_source_ui
                .registry
                .active_source()
                .map(|s| s.id.clone());
            let row_h = 66.0f32;
            let card_h = if sources.is_empty() {
                68.0f32
            } else {
                (sources.len() as f32) * row_h
            };
            let hdr_title = format!("已导入音源 ({})", sources.len());
            let sec_h = 25.0 + card_h + 12.0;
            if y + sec_h >= -80.0 && y <= view_h + 80.0 {
                let cy = Self::draw_ipad_section_header(r, cx, y, cw, &hdr_title);
                let card = RectF::new(cx, cy, cw, card_h);
                Self::draw_ipad_card_box(r, card, sources.len() <= 1);

                if sources.is_empty() {
                    r.draw_text(
                        "尚未导入自定义音源 · 粘贴在线 .js 链接或点击上方「本地导入 .js」即可开始",
                        RectF::new(cx + 20.0, cy, cw - 40.0, card_h),
                        13.0,
                        400,
                        Theme::text_secondary(),
                        TextAlign::Center,
                        true,
                        false,
                    );
                } else {
                    for (idx, src) in sources.iter().enumerate() {
                        let ry = cy + (idx as f32) * row_h;
                        if idx > 0 {
                            Self::draw_ipad_divider(r, cx, cw, ry);
                        }
                        if ry + row_h < -40.0 || ry > view_h + 40.0 {
                            continue;
                        }

                        let is_active = active_id.as_deref() == Some(src.id.as_str());
                        let dot_cx = cx + 24.0;
                        let dot_cy = ry + row_h * 0.5;
                        if is_active {
                            r.fill_circle(dot_cx, dot_cy, 5.0, Theme::signal_green());
                        } else if src.enabled {
                            r.stroke_circle(dot_cx, dot_cy, 4.5, Theme::text_muted(), 1.2);
                        } else {
                            r.fill_circle(dot_cx, dot_cy, 4.0, Theme::ink(0.18));
                        }

                        // Format badge (LX / MusicFree / JS)
                        let badge_lbl = src.meta.format.badge_label();
                        let badge_w = if badge_lbl.len() > 4 { 66.0 } else { 34.0 };
                        let badge_r = RectF::new(cx + 38.0, ry + 13.0, badge_w, 20.0);
                        let (b_bg, b_fg) = format_badge_palette(src.meta.format, is_light);
                        r.fill_rounded_rect(badge_r, 6.0, b_bg);
                        r.stroke_rounded_rect(badge_r, 6.0, b_fg.with_alpha(0.32), 0.75);
                        r.draw_text(
                            badge_lbl,
                            badge_r,
                            10.4,
                            700,
                            b_fg,
                            TextAlign::Center,
                            true,
                            false,
                        );

                        // Right action buttons
                        let has_url = src.source_url.is_some();
                        let del_w = 50.0f32;
                        let upd_w = if has_url { 52.0f32 } else { 0.0f32 };
                        let en_w = 52.0f32;
                        let act_w = 66.0f32;
                        let btn_gap = 6.0f32;
                        let mut rx = cx + cw - 16.0 - del_w;
                        let btn_y = ry + (row_h - 28.0) * 0.5;

                        self.draw_ipad_pill_btn(
                            r,
                            RectF::new(rx, btn_y, del_w, 28.0),
                            "删除",
                            None,
                            true,
                            Some(UiAction::CustomSourceDelete(src.id.clone())),
                        );

                        if has_url {
                            rx -= btn_gap + upd_w;
                            let is_ref = self
                                .custom_source_ui
                                .refreshing_id
                                .as_deref()
                                == Some(src.id.as_str());
                            self.draw_ipad_pill_btn(
                                r,
                                RectF::new(rx, btn_y, upd_w, 28.0),
                                if is_ref { "..." } else { "更新" },
                                None,
                                false,
                                (!is_ref)
                                    .then(|| UiAction::CustomSourceRefreshOnline(src.id.clone())),
                            );
                        }

                        rx -= btn_gap + en_w;
                        self.draw_ipad_pill_btn(
                            r,
                            RectF::new(rx, btn_y, en_w, 28.0),
                            if src.enabled { "已启" } else { "已停" },
                            if src.enabled {
                                Some(Theme::signal_green())
                            } else {
                                None
                            },
                            false,
                            Some(UiAction::CustomSourceToggleEnabled(
                                src.id.clone(),
                                !src.enabled,
                            )),
                        );

                        rx -= btn_gap + act_w;
                        self.draw_ipad_pill_btn(
                            r,
                            RectF::new(rx, btn_y, act_w, 28.0),
                            if is_active { "当前" } else { "设为当前" },
                            if is_active { Some(accent) } else { None },
                            false,
                            (!is_active)
                                .then(|| UiAction::CustomSourceSetActive(src.id.clone())),
                        );

                        let text_left = badge_r.right() + 10.0;
                        let text_w = (rx - 12.0 - text_left).max(120.0);

                        // Line 1: Name + version + author
                        let mut title_line = src.meta.name.clone();
                        if !src.meta.version.is_empty() {
                            title_line.push_str(&format!("  v{}", src.meta.version));
                        }
                        if !src.meta.author.is_empty() {
                            title_line.push_str(&format!(" · {}", src.meta.author));
                        }
                        r.draw_text(
                            &title_line,
                            RectF::new(text_left, ry + 12.0, text_w, 22.0),
                            13.8,
                            600,
                            if src.enabled {
                                Theme::text_primary()
                            } else {
                                Theme::text_muted()
                            },
                            TextAlign::Left,
                            true,
                            false,
                        );

                        // Line 2: Origin + platforms + supported qualities
                        let origin = if src.source_url.is_some() {
                            "在线导入"
                        } else {
                            "本地脚本"
                        };
                        let plats = if src.meta.supported_platforms.is_empty() {
                            String::new()
                        } else {
                            format!(" · 平台: {}", src.meta.supported_platforms.join("/"))
                        };
                        let quals = if src.meta.supported_qualities.is_empty() {
                            String::new()
                        } else {
                            format!(" · 音质: {}", src.meta.supported_qualities.join(" / "))
                        };
                        let sub_line = format!("{origin}{plats}{quals}");
                        r.draw_text(
                            &sub_line,
                            RectF::new(cx + 38.0, ry + 36.0, (rx - 12.0 - (cx + 38.0)).max(120.0), 20.0),
                            11.5,
                            400,
                            Theme::text_secondary(),
                            TextAlign::Left,
                            true,
                            false,
                        );
                    }
                }
            }
            y += sec_h;
        }

        // --------------------------------------------------------------------
        // 3. Track Download Directory & Live Download Queue Card
        // --------------------------------------------------------------------
        {
            let tasks = self.custom_source_ui.download_tasks.clone();
            let active_cnt = tasks.iter().filter(|t| t.status.is_active()).count();
            let done_cnt = tasks.len().saturating_sub(active_cnt);
            let dir_row_h = 50.0f32;
            let task_row_h = 60.0f32;
            let body_h = if tasks.is_empty() {
                60.0f32
            } else {
                (tasks.len() as f32) * task_row_h
            };
            let card_h = dir_row_h + body_h;
            let hdr_title = if active_cnt > 0 {
                format!("歌曲下载管理 · 正在下载 {active_cnt} 首")
            } else {
                format!("歌曲下载管理 ({})", tasks.len())
            };
            let sec_h = 27.0 + card_h + 24.0;

            if y + sec_h >= -80.0 && y <= view_h + 80.0 {
                let cy = Self::draw_ipad_section_header(r, cx, y, cw, &hdr_title);
                let card = RectF::new(cx, cy, cw, card_h);
                Self::draw_ipad_card_box(r, card, false);

                // Directory header row
                let dir_path = downloader::resolve_download_dir(&self.settings.download_dir);
                let dir_str = dir_path.to_string_lossy().to_string();
                let open_w = 78.0f32;
                let pick_w = 78.0f32;
                let clr_w = if done_cnt > 0 { 82.0f32 } else { 0.0f32 };
                let mut rx = cx + cw - 16.0 - open_w;
                self.draw_ipad_pill_btn(
                    r,
                    RectF::new(rx, cy + 11.0, open_w, 28.0),
                    "打开目录",
                    None,
                    false,
                    Some(UiAction::OpenTrackDownloadDir),
                );
                rx -= 6.0 + pick_w;
                self.draw_ipad_pill_btn(
                    r,
                    RectF::new(rx, cy + 11.0, pick_w, 28.0),
                    "更改目录",
                    None,
                    false,
                    Some(UiAction::PickDownloadDir),
                );
                if done_cnt > 0 {
                    rx -= 6.0 + clr_w;
                    self.draw_ipad_pill_btn(
                        r,
                        RectF::new(rx, cy + 11.0, clr_w, 28.0),
                        "清空已完成",
                        None,
                        false,
                        Some(UiAction::ClearFinishedDownloads),
                    );
                }

                let dir_lbl_w = (rx - 14.0 - (cx + 18.0)).max(120.0);
                r.draw_text(
                    "下载目录",
                    RectF::new(cx + 18.0, cy + 6.0, dir_lbl_w, 18.0),
                    12.6,
                    600,
                    Theme::text_primary(),
                    TextAlign::Left,
                    true,
                    false,
                );
                r.draw_text(
                    &dir_str,
                    RectF::new(cx + 18.0, cy + 25.0, dir_lbl_w, 18.0),
                    11.2,
                    400,
                    Theme::text_secondary(),
                    TextAlign::Left,
                    true,
                    false,
                );

                Self::draw_ipad_divider(r, cx, cw, cy + dir_row_h);

                if tasks.is_empty() {
                    r.draw_text(
                        "暂无下载任务 · 在歌曲行或右键菜单点击「下载歌曲」即可保存到本地（最多 2 首并发）",
                        RectF::new(cx + 20.0, cy + dir_row_h, cw - 40.0, body_h),
                        12.6,
                        400,
                        Theme::text_secondary(),
                        TextAlign::Center,
                        true,
                        false,
                    );
                } else {
                    for (idx, task) in tasks.iter().enumerate() {
                        let ty = cy + dir_row_h + (idx as f32) * task_row_h;
                        if idx > 0 {
                            Self::draw_ipad_divider(r, cx, cw, ty);
                        }
                        if ty + task_row_h < -40.0 || ty > view_h + 40.0 {
                            continue;
                        }

                        // Action pill on right
                        let act_w = 72.0f32;
                        let act_r = RectF::new(cx + cw - 16.0 - act_w, ty + 16.0, act_w, 28.0);
                        match &task.status {
                            DownloadTaskStatus::Queued | DownloadTaskStatus::Downloading { .. } => {
                                self.draw_ipad_pill_btn(
                                    r,
                                    act_r,
                                    "取消",
                                    None,
                                    true,
                                    Some(UiAction::CancelDownloadTask(task.task_id)),
                                );
                            }
                            DownloadTaskStatus::Completed { path } => {
                                self.draw_ipad_pill_btn(
                                    r,
                                    act_r,
                                    "定位文件",
                                    Some(Theme::signal_green()),
                                    false,
                                    Some(UiAction::RevealDownloadedFile(path.clone())),
                                );
                            }
                            DownloadTaskStatus::Failed { .. } | DownloadTaskStatus::Cancelled => {
                                self.draw_ipad_pill_btn(
                                    r,
                                    act_r,
                                    "重试",
                                    Some(accent),
                                    false,
                                    Some(UiAction::RetryDownloadTask(task.task_id)),
                                );
                            }
                        }

                        let info_w = (act_r.x - 14.0 - (cx + 18.0)).max(140.0);
                        let title_str = if task.track.artist_name.trim().is_empty() {
                            task.track.name.clone()
                        } else {
                            format!("{} — {}", task.track.name, task.track.artist_name)
                        };
                        r.draw_text(
                            &title_str,
                            RectF::new(cx + 18.0, ty + 8.0, info_w, 20.0),
                            13.2,
                            600,
                            Theme::text_primary(),
                            TextAlign::Left,
                            true,
                            false,
                        );

                        let (status_lbl, status_col) = match &task.status {
                            DownloadTaskStatus::Queued => {
                                ("排队等待下载...".to_string(), Theme::text_secondary())
                            }
                            DownloadTaskStatus::Downloading {
                                received_bytes,
                                total_bytes: Some(total),
                            } if *total > 0 => {
                                let pct = ((*received_bytes as f64 / *total as f64) * 100.0)
                                    .clamp(0.0, 100.0);
                                (
                                    format!(
                                        "下载中 · {} / {} ({:.0}%) · {}",
                                        format_bytes_human(*received_bytes),
                                        format_bytes_human(*total),
                                        pct,
                                        task.quality
                                    ),
                                    accent,
                                )
                            }
                            DownloadTaskStatus::Downloading { received_bytes, .. } => (
                                format!(
                                    "下载中 · 已接收 {} · {}",
                                    format_bytes_human(*received_bytes),
                                    task.quality
                                ),
                                accent,
                            ),
                            DownloadTaskStatus::Completed { .. } => (
                                format!("已完成 · {}", task.file_name),
                                Theme::signal_green(),
                            ),
                            DownloadTaskStatus::Failed { error } => (
                                format!("失败 · {error}"),
                                if is_light {
                                    Color::rgb(205, 32, 44)
                                } else {
                                    Color::rgb(255, 105, 97)
                                },
                            ),
                            DownloadTaskStatus::Cancelled => {
                                ("已取消下载".to_string(), Theme::text_muted())
                            }
                        };

                        r.draw_text(
                            &status_lbl,
                            RectF::new(cx + 18.0, ty + 29.0, info_w, 17.0),
                            11.3,
                            500,
                            status_col,
                            TextAlign::Left,
                            true,
                            false,
                        );

                        // Crisp linear progress bar for active & completed tasks
                        let bar_r = RectF::new(cx + 18.0, ty + 47.0, info_w, 5.0);
                        let frac = task.status.progress_fraction();
                        r.fill_rounded_rect(bar_r, 2.5, Theme::ink(0.10));
                        if frac > 0.005 {
                            let fill_col = match &task.status {
                                DownloadTaskStatus::Completed { .. } => Theme::signal_green(),
                                _ => accent,
                            };
                            r.fill_rounded_rect(
                                RectF::new(bar_r.x, bar_r.y, (bar_r.w * frac).max(6.0), bar_r.h),
                                2.5,
                                fill_col,
                            );
                        }
                    }
                }
            }
            y += sec_h;
        }

        y
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::custom_sources::{CustomSourceMeta, CustomSourceRecord};

    #[test]
    fn custom_sources_panel_renders_dark_and_light_offscreen_d2d_proofs_with_zero_errors() {
        let _sandbox = crate::paths::ScopedTestDataDir::temp_unique("cs_ui_proof");
        let mut ui = AppUi::new(0);
        ui.settings.playback_backend = PlaybackBackend::CustomSource;
        ui.settings.custom_source_quality = CustomSourceQuality::Flac;
        ui.settings.download_dir = r"C:\Users\Demo\Music\AM-Light Downloads".to_string();
        ui.route = PageRoute::Home;
        ui.custom_source_ui.url_input =
            "https://cdn.example.com/lx-hi-res-source-v2.js".to_string();
        ui.custom_source_ui.status_msg = Some((
            "已导入 2 个音源，当前活跃：洛雪无损聚合源 (LX)".to_string(),
            false,
        ));
        ui.custom_source_ui.registry = CustomSourceRegistry {
            active_source_id: Some("src_lx_demo".to_string()),
            sources: vec![
                CustomSourceRecord {
                    id: "src_lx_demo".to_string(),
                    meta: CustomSourceMeta {
                        name: "洛雪无损聚合源".to_string(),
                        description: "多平台无损解析".to_string(),
                        version: "2.4.1".to_string(),
                        author: "CommunityLX".to_string(),
                        homepage: "https://example.com/lx".to_string(),
                        format: CustomSourceFormat::LxMusic,
                        supported_platforms: vec![
                            "wy".to_string(),
                            "tx".to_string(),
                            "kw".to_string(),
                        ],
                        supported_qualities: vec![
                            "128k".to_string(),
                            "320k".to_string(),
                            "flac".to_string(),
                            "flac24bit".to_string(),
                        ],
                        has_search: false,
                        has_media_source: true,
                        has_lyric: false,
                    },
                    enabled: true,
                    source_url: Some("https://cdn.example.com/lx-hi-res-source-v2.js".to_string()),
                    local_origin_name: None,
                    script_file: "src_lx_demo.js".to_string(),
                    imported_at_unix: 1_700_000_000,
                    updated_at_unix: 1_700_000_100,
                },
                CustomSourceRecord {
                    id: "src_mf_demo".to_string(),
                    meta: CustomSourceMeta {
                        name: "MusicFree 全网搜索插件".to_string(),
                        description: "支持搜索、播放与歌词".to_string(),
                        version: "1.8.0".to_string(),
                        author: "MFAuthor".to_string(),
                        homepage: String::new(),
                        format: CustomSourceFormat::MusicFree,
                        supported_platforms: vec!["musicfree".to_string()],
                        supported_qualities: vec![
                            "128k".to_string(),
                            "320k".to_string(),
                            "flac".to_string(),
                        ],
                        has_search: true,
                        has_media_source: true,
                        has_lyric: true,
                    },
                    enabled: true,
                    source_url: None,
                    local_origin_name: Some("musicfree_plugin.js".to_string()),
                    script_file: "src_mf_demo.js".to_string(),
                    imported_at_unix: 1_700_000_200,
                    updated_at_unix: 1_700_000_200,
                },
            ],
        };

        downloader::set_tasks_for_preview(vec![
            DownloadTaskSnapshot {
                task_id: 101,
                track: AgentTrackInput {
                    id: "cs:src_lx_demo:wy:186016".to_string(),
                    name: "晴天".to_string(),
                    artist_name: "周杰伦".to_string(),
                    album_name: "叶惠美".to_string(),
                    duration_sec: 269.0,
                    ..Default::default()
                },
                quality: "flac".to_string(),
                target_dir: r"C:\Users\Demo\Music\AM-Light Downloads".to_string(),
                file_name: "周杰伦 - 晴天.flac".to_string(),
                status: DownloadTaskStatus::Completed {
                    path: r"C:\Users\Demo\Music\AM-Light Downloads\周杰伦 - 晴天.flac".to_string(),
                },
                created_at_unix: 1_700_000_300,
            },
            DownloadTaskSnapshot {
                task_id: 102,
                track: AgentTrackInput {
                    id: "cs:src_mf_demo:musicfree:mf_202".to_string(),
                    name: "夜曲 (Hi-Res Master)".to_string(),
                    artist_name: "周杰伦".to_string(),
                    album_name: "十一月的萧邦".to_string(),
                    duration_sec: 226.0,
                    ..Default::default()
                },
                quality: "flac24bit".to_string(),
                target_dir: r"C:\Users\Demo\Music\AM-Light Downloads".to_string(),
                file_name: "周杰伦 - 夜曲 (Hi-Res Master).flac".to_string(),
                status: DownloadTaskStatus::Downloading {
                    received_bytes: 28_400_000,
                    total_bytes: Some(42_600_000),
                },
                created_at_unix: 1_700_000_310,
            },
        ]);
        ui.sync_custom_download_tasks();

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
                w!("AMLightCustomSourceProof"),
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
        ui.settings.reduce_motion = true;
        ui.settings.sidebar_collapsed = false;
        ui.sidebar_open_spring.snap(1.0);
        ui.smtc.active = true;
        ui.smtc.status = "Playing".to_string();
        ui.smtc.title = "晴天".to_string();
        ui.smtc.artist = "周杰伦".to_string();
        ui.smtc.album = "叶惠美".to_string();
        ui.smtc.audio_quality = Some("洛雪无损聚合源 · flac".to_string());
        ui.smtc.duration_sec = 269.0;
        ui.smtc.position_sec = 94.0;
        let proof_dir = std::env::var("AM_LIGHT_CUSTOM_SOURCE_PROOF_DIR").ok();

        // Dark mode render
        ui.settings.theme_mode = AppThemeMode::Dark;
        ui.step_and_render_ex(&mut renderer, 0.016, false);
        ui.step_and_render_ex(&mut renderer, 0.016, false);
        assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
        assert!(
            ui.hit_regions
                .iter()
                .any(|h| matches!(h.action, UiAction::CustomSourceImportUrl)),
            "Online import button hit region must be registered"
        );
        assert!(
            ui.hit_regions
                .iter()
                .any(|h| matches!(h.action, UiAction::CustomSourceImportLocalFile)),
            "Local .js import button hit region must be registered"
        );
        assert!(
            ui.hit_regions
                .iter()
                .any(|h| matches!(h.action, UiAction::CancelDownloadTask(102))),
            "Active download task cancel button must be registered"
        );
        if let Some(ref dir) = proof_dir {
            let dir_path = std::path::PathBuf::from(dir);
            let _ = std::fs::create_dir_all(&dir_path);
            let out = dir_path.join("01_custom_sources_panel_dark_1280x820.png");
            renderer
                .save_backbuffer_to_png(&out)
                .expect("save dark proof PNG");
        }

        // Light mode render
        ui.settings.theme_mode = AppThemeMode::Light;
        ui.step_and_render_ex(&mut renderer, 0.016, false);
        ui.step_and_render_ex(&mut renderer, 0.016, false);
        assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
        if let Some(ref dir) = proof_dir {
            let dir_path = std::path::PathBuf::from(dir);
            let out = dir_path.join("02_custom_sources_panel_light_1280x820.png");
            renderer
                .save_backbuffer_to_png(&out)
                .expect("save light proof PNG");
        }

        // Verify track context menu exposes `下载歌曲` (`UiAction::DownloadTrack`) for CustomSource track
        let demo_track = AgentTrackInput {
            id: "cs:src_lx_demo:wy:186016".to_string(),
            name: "晴天".to_string(),
            artist_name: "周杰伦".to_string(),
            ..Default::default()
        };
        ui.execute_action(UiAction::OpenTrackContextMenu {
            track: demo_track,
            anchor: RectF::new(600.0, 300.0, 28.0, 28.0),
        });
        ui.step_and_render_ex(&mut renderer, 0.016, false);
        assert!(
            ui.hit_regions
                .iter()
                .any(|h| matches!(h.action, UiAction::DownloadTrack(_))),
            "Track context menu must expose UiAction::DownloadTrack"
        );

        // Clean up global preview tasks & offscreen HWND so other tests stay spotless
        downloader::set_tasks_for_preview(Vec::new());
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

