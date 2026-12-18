use super::settings_widgets::SettingsToggleId;
use super::*;
const PROXY_HINT: &str = "播放代理仅用于音乐源请求和音频流。更新代理仅用于检查、下载更新。输入代理地址后按 Enter 保存。";


impl AppUi {
    pub(in crate::app_ui) fn draw_settings_page(
        &mut self,
        r: &mut D2DRenderer,
        x0: f32,
        y: f32,
        w: f32,
    ) -> f32 {
        let cw = w.min(700.0);
        let trans_t = self.settings_nav.subpage_trans_spring.value.clamp(0.0, 1.0);
        let slide_dx = if trans_t >= 0.998 || self.settings.reduce_motion {
            0.0
        } else {
            (1.0 - trans_t) * 20.0 * self.settings_nav.subpage_trans_dir
        };
        let cx = x0 + ((w - cw) * 0.5).max(0.0) + slide_dx;
        let view_h = if self.settings_window_view && self.settings_locating {
            f32::MAX
        } else {
            r.logical_height()
        };
        self.token_box_rect = RectF::default();
        self.nas_editor.field_rects = [RectF::default(); 3];

        if let Some(subpage) = self.settings_nav.active_subpage {
            self.draw_settings_subpage(r, subpage, cx, y, cw, view_h)
        } else {
            self.draw_settings_home(r, cx, y, cw, view_h)
        }
    }

    fn draw_settings_home(
        &mut self,
        r: &mut D2DRenderer,
        cx: f32,
        mut y: f32,
        cw: f32,
        view_h: f32,
    ) -> f32 {
        if y + 40.0 >= -40.0 && y <= view_h + 40.0 {
            r.draw_text(
                "设置",
                RectF::new(cx + 4.0, y, cw - 8.0, 36.0),
                24.0,
                700,
                Theme::text_primary(),
                TextAlign::Left,
                true,
                false,
            );
        }
        y += 42.0;
        y = self.draw_settings_home_backend_card(r, cx, y, cw, view_h);
        y = self.draw_settings_home_category_grid(r, cx, y, cw, view_h);
        y + 12.0
    }

    fn draw_settings_subpage(
        &mut self,
        r: &mut D2DRenderer,
        subpage: settings_nav::SettingsSectionId,
        cx: f32,
        mut y: f32,
        cw: f32,
        view_h: f32,
    ) -> f32 {
        use settings_nav::SettingsSectionId;
        if !self.settings_window_view {
            y = self.draw_settings_subpage_header(r, subpage, cx, y, cw, view_h);
        } else if subpage == SettingsSectionId::Sources {
            y = self.draw_settings_home_backend_card(r, cx, y, cw, view_h);
        }
        match subpage {
            SettingsSectionId::General => {
                self.draw_settings_subpage_general(r, cx, y, cw, view_h)
            }
            SettingsSectionId::Sources => self.draw_settings_subpage_sources(r, cx, y, cw, view_h),
            SettingsSectionId::Appearance => {
                self.draw_settings_subpage_appearance(r, cx, y, cw, view_h)
            }
            SettingsSectionId::Audio => self.draw_settings_subpage_audio(r, cx, y, cw, view_h),
            SettingsSectionId::Lyrics => self.draw_settings_subpage_lyrics(r, cx, y, cw, view_h),
            SettingsSectionId::Visualizer => {
                self.draw_settings_subpage_visualizer(r, cx, y, cw, view_h)
            }
            SettingsSectionId::Performance => {
                self.draw_settings_subpage_performance(r, cx, y, cw, view_h)
            }
            SettingsSectionId::Plugins => self.draw_settings_subpage_plugins(r, cx, y, cw, view_h),
            SettingsSectionId::About => self.draw_settings_subpage_about(r, cx, y, cw, view_h),
        }
    }

    fn draw_settings_subpage_general(
        &mut self,
        r: &mut D2DRenderer,
        cx: f32,
        mut y: f32,
        cw: f32,
        view_h: f32,
    ) -> f32 {
        let card_h = 54.0 + 52.0;
        let section_h = 27.0 + card_h + 20.0;
        if y + section_h >= -60.0 && y <= view_h + 60.0 {
            let cy = Self::draw_ipad_section_header(r, cx, y, cw, "语言与窗口");
            Self::draw_ipad_card_box(r, RectF::new(cx, cy, cw, card_h), false);
            let mut row_y = cy;
            r.draw_text(
                "界面语言",
                RectF::new(cx + 18.0, row_y, 104.0, 54.0),
                14.2,
                400,
                Theme::text_primary(),
                TextAlign::Left,
                true,
                false,
            );
            let languages: [(&str, bool, UiAction); 6] = std::array::from_fn(|index| {
                let language = AppLanguage::ALL[index];
                (
                    language.autonym(),
                    self.settings.language == language,
                    UiAction::SetAppLanguage(language),
                )
            });
            self.draw_ipad_segmented(
                r,
                RectF::new(cx + 128.0, row_y + 10.0, (cw - 146.0).max(180.0), 34.0),
                languages,
                11.8,
                false,
            );
            row_y += 54.0;
            Self::draw_ipad_divider(r, cx, cw, row_y);
            r.draw_text(
                "关闭主窗口",
                RectF::new(cx + 18.0, row_y, 148.0, 52.0),
                14.2,
                400,
                Theme::text_primary(),
                TextAlign::Left,
                true,
                false,
            );
            self.draw_ipad_segmented(
                r,
                RectF::new(cx + 172.0, row_y + 10.0, (cw - 190.0).max(180.0), 32.0),
                [
                    (
                        "每次询问",
                        self.settings.close_window_action == CloseWindowAction::Ask,
                        UiAction::SetCloseWindowAction(CloseWindowAction::Ask),
                    ),
                    (
                        "最小化到托盘",
                        self.settings.close_window_action == CloseWindowAction::MinimizeToTray,
                        UiAction::SetCloseWindowAction(CloseWindowAction::MinimizeToTray),
                    ),
                    (
                        "直接退出",
                        self.settings.close_window_action == CloseWindowAction::Exit,
                        UiAction::SetCloseWindowAction(CloseWindowAction::Exit),
                    ),
                ],
                11.5,
                false,
            );
        }
        y += section_h;
        let cy=Self::draw_ipad_section_header(r,cx,y,cw,"快捷键");
        let hotkeys_h=if self.settings.global_hotkeys_enabled {228.0} else {54.0};
        Self::draw_ipad_card_box(r, RectF::new(cx,cy,cw,hotkeys_h),false);
        y=self.draw_hotkeys(r,cx,cy,cw)+22.0;
        let cy=Self::draw_ipad_section_header(r,cx,y,cw,"网络代理");
        Self::draw_ipad_card_box(r,RectF::new(cx,cy,cw,192.0),false);
        self.draw_proxy_rows(r,cx,cy,cw);
        Self::draw_ipad_section_footer(r,cx,cy+192.0,cw,PROXY_HINT,44.0);
        cy+252.0
    }

    fn draw_hotkeys(&mut self,r:&mut D2DRenderer,cx:f32,mut ry:f32,cw:f32)->f32 {
        let is_light = Theme::is_light();
        // Row 7: System-Wide Global Media Hotkeys (independent of Windows SMTC, default OFF)
        self.draw_ipad_toggle_row(
            r,
            RectF::new(cx, ry, cw, 54.0),
            SettingsToggleId::AudioGlobalHotkeys,
            "全局媒体快捷键",
            "独立于 Windows 媒体键，后台或托盘时直接控制播放",
            self.settings.global_hotkeys_enabled,
            UiAction::ToggleGlobalHotkeys,
        );
        ry += 54.0;
        if self.settings.global_hotkeys_enabled {
            for slot in GlobalHotkeySlot::ALL {
                Self::draw_ipad_divider(r, cx, cw, ry);
                let row_r = RectF::new(cx, ry, cw, 44.0);
                let is_recording = self.recording_global_hotkey == Some(slot);
                let has_conflict = self.global_hotkey_conflicts[slot.index()];
                let is_compat_fallback =
                    !has_conflict && self.global_hotkey_fallback_active[slot.index()];
                let binding = self.settings.global_hotkey_for(slot);

                r.draw_text(
                    slot.label(),
                    RectF::new(cx + 32.0, ry, 180.0, 44.0),
                    13.8,
                    400,
                    Theme::text_primary(),
                    TextAlign::Left,
                    true,
                    false,
                );

                let pill_w = 172.0f32.min((cw - 210.0).max(118.0));
                let pill_r = RectF::new(cx + cw - 18.0 - pill_w, ry + 7.0, pill_w, 30.0);

                if has_conflict && !is_recording {
                    r.draw_text(
                        "已被占用",
                        RectF::new(pill_r.x - 80.0, ry, 72.0, 44.0),
                        11.4,
                        500,
                        Theme::signal_amber(),
                        TextAlign::Right,
                        true,
                        false,
                    );
                } else if is_compat_fallback && !is_recording {
                    let badge_w = 112.0f32.min((pill_r.x - (cx + 150.0) - 8.0).max(72.0));
                    r.draw_text(
                        "兼容模式已生效",
                        RectF::new(pill_r.x - 8.0 - badge_w, ry, badge_w, 44.0),
                        11.4,
                        500,
                        Theme::signal_green(),
                        TextAlign::Right,
                        true,
                        false,
                    );
                }
                let pill_hov = self.mouse_pos.1 >= self.settings_top_guard_y()
                    && pill_r.contains(self.mouse_pos.0, self.mouse_pos.1);
                let (pill_bg, pill_border, pill_fg) = if is_recording {
                    (
                        Theme::accent().with_alpha(if is_light { 0.14 } else { 0.22 }),
                        Theme::accent().with_alpha(0.75),
                        Theme::accent(),
                    )
                } else if has_conflict {
                    (
                        Theme::signal_amber().with_alpha(if is_light { 0.12 } else { 0.18 }),
                        Theme::signal_amber().with_alpha(0.60),
                        Theme::signal_amber(),
                    )
                } else {
                    (
                        Theme::ink(if pill_hov { 0.11 } else { 0.065 }),
                        Theme::ink(if pill_hov { 0.20 } else { 0.12 }),
                        if binding.is_bound() {
                            Theme::text_primary()
                        } else {
                            Theme::text_muted()
                        },
                    )
                };
                r.fill_rounded_rect(pill_r, 8.0, pill_bg);
                r.stroke_rounded_rect(pill_r, 8.0, pill_border, 1.0);
                if is_recording {
                    r.draw_text(
                        "请按下快捷键…",
                        pill_r,
                        12.0,
                        500,
                        pill_fg,
                        TextAlign::Center,
                        true,
                        false,
                    );
                } else if !binding.is_bound() {
                    r.draw_text(
                        "未设置",
                        pill_r,
                        12.0,
                        400,
                        pill_fg,
                        TextAlign::Center,
                        true,
                        false,
                    );
                } else {
                    let label = binding.display_label();
                    r.draw_mono_text(
                        &label,
                        pill_r,
                        12.0,
                        500,
                        pill_fg,
                        TextAlign::Center,
                        true,
                    );
                }
                self.hit_regions.push(HitRegion {
                    rect: pill_r,
                    action: UiAction::StartRecordGlobalHotkey(slot),
                });
                let _ = row_r;
                ry += 44.0;
            }

            Self::draw_ipad_divider(r, cx, cw, ry);
            let any_conflict = self.global_hotkey_conflicts.iter().any(|&c| c);
            let any_compat = !any_conflict
                && self.global_hotkey_fallback_active.iter().any(|&c| c);
            let hint_txt = if any_conflict {
                "部分快捷键被其他程序占用，请点击按键框更换组合键"
            } else if any_compat {
                "兼容模式已生效：部分快捷键已自动通过兼容模式接管"
            } else {
                "点击按键框自定义，Esc 取消，Backspace 清除单个键位"
            };
            r.draw_text(
                hint_txt,
                RectF::new(cx + 32.0, ry, (cw - 168.0).max(120.0), 42.0),
                11.6,
                400,
                if any_conflict {
                    Theme::signal_amber()
                } else if any_compat {
                    Theme::signal_green()
                } else {
                    Theme::text_muted()
                },
                TextAlign::Left,
                true,
                false,
            );
            let rst_r = RectF::new(cx + cw - 18.0 - 108.0, ry + 7.0, 108.0, 28.0);
            let rst_hov = self.mouse_pos.1 >= self.settings_top_guard_y()
                && rst_r.contains(self.mouse_pos.0, self.mouse_pos.1);
            if rst_hov {
                r.fill_rounded_rect(rst_r, 8.0, Theme::ink(0.08));
            }
            r.draw_text(
                "恢复默认",
                rst_r,
                12.4,
                500,
                Theme::accent(),
                TextAlign::Center,
                true,
                false,
            );
            self.hit_regions.push(HitRegion {
                rect: rst_r,
                action: UiAction::ResetGlobalHotkeys,
            });
            ry += 42.0;
        }
        ry
    }

    fn draw_proxy_rows(&mut self,r:&mut D2DRenderer,cx:f32,mut ay:f32,cw:f32) {
        let ios_blue=if Theme::is_light(){Color::rgb(0,113,227)} else {Color::rgb(10,132,255)};
        self.draw_ipad_toggle_row(
            r,
            RectF::new(cx, ay, cw, 48.0),
            SettingsToggleId::PlaybackProxy,
            "播放代理服务器",
            "",
            self.settings.playback_proxy_enabled,
            UiAction::TogglePlaybackProxy,
        );
        ay += 48.0;
        Self::draw_ipad_divider(r, cx, cw, ay);

        let playback_url = self
            .network_proxy_editor
            .as_ref()
            .filter(|(target, _)| *target == NetworkProxyTarget::Playback)
            .map(|(_, url)| format!("{url}▏"))
            .unwrap_or_else(|| {
                if self.settings.playback_proxy_url.is_empty() {
                    "点击编辑，支持 HTTP 或 HTTPS".to_string()
                } else {
                    self.settings.playback_proxy_url.clone()
                }
            });
        self.draw_ipad_action_link_row(
            r,
            RectF::new(cx, ay, cw, 48.0),
            "播放代理地址",
            &playback_url,
            ios_blue,
            false,
            Some(UiAction::FocusNetworkProxyUrl(NetworkProxyTarget::Playback)),
        );
        ay += 48.0;
        Self::draw_ipad_divider(r, cx, cw, ay);

        self.draw_ipad_toggle_row(
            r,
            RectF::new(cx, ay, cw, 48.0),
            SettingsToggleId::UpdateProxy,
            "检查更新使用代理",
            "",
            self.settings.update_proxy_enabled,
            UiAction::ToggleUpdateProxy,
        );
        ay += 48.0;
        Self::draw_ipad_divider(r, cx, cw, ay);

        let update_url = self
            .network_proxy_editor
            .as_ref()
            .filter(|(target, _)| *target == NetworkProxyTarget::Updates)
            .map(|(_, url)| format!("{url}▏"))
            .unwrap_or_else(|| {
                if self.settings.update_proxy_url.is_empty() {
                    "点击编辑，支持 HTTP 或 HTTPS".to_string()
                } else {
                    self.settings.update_proxy_url.clone()
                }
            });
        self.draw_ipad_action_link_row(
            r,
            RectF::new(cx, ay, cw, 48.0),
            "更新代理地址",
            &update_url,
            ios_blue,
            false,
            Some(UiAction::FocusNetworkProxyUrl(NetworkProxyTarget::Updates)),
        );
    }

    fn draw_settings_subpage_sources(
        &mut self,
        r: &mut D2DRenderer,
        cx: f32,
        mut y: f32,
        cw: f32,
        view_h: f32,
    ) -> f32 {
        let is_light = Theme::is_light();
        let ios_blue = if is_light {
            Color::rgb(0, 113, 227)
        } else {
            Color::rgb(10, 132, 255)
        };
        let muted_56 = if is_light {
            Theme::text_secondary()
        } else {
            Color::rgba(255, 255, 255, 0.56)
        };
        let muted_50 = if is_light {
            Theme::text_secondary()
        } else {
            Color::rgba(255, 255, 255, 0.50)
        };
        let muted_62 = if is_light {
            Theme::text_secondary()
        } else {
            Color::rgba(255, 255, 255, 0.62)
        };
        let muted_46 = if is_light {
            Theme::text_muted()
        } else {
            Color::rgba(255, 255, 255, 0.46)
        };
        let active_be = self.settings.playback_backend;
        let be_accent = active_be.accent_color();
        let sec1_base_y = y;

        // Unified 3-step visual onboarding & login guidance card for the active backend
        y = self.draw_backend_onboarding_guide_card(r, cx, y, cw, view_h);

        // Backend-Adaptive Account & Engine Card
        match active_be {
            PlaybackBackend::AppleMusicWeb => {
                let card_h = 98.0f32;
                let foot_h = 52.0f32;
                let sec_h = 27.0 + card_h + 6.0 + foot_h + 14.0;
                if y + sec_h >= -60.0 && y <= view_h + 60.0 {
                    let cy = Self::draw_ipad_section_header(
                        r,
                        cx,
                        y,
                        cw,
                        "网页版 Apple Music 播放引擎 (不推荐 · 后台零渲染引擎)",
                    );
                    let card = RectF::new(cx, cy, cw, card_h);
                    Self::draw_ipad_card_box(r, card, false);

                    let st_col = if self.web_am_status.authorized {
                        Theme::signal_green()
                    } else if self.web_am_status.running {
                        Theme::signal_amber()
                    } else {
                        muted_56
                    };
                    r.draw_text(
                        &self.web_am_status.status_text,
                        RectF::new(cx + 18.0, cy, cw - 36.0, 48.0),
                        13.0,
                        500,
                        st_col,
                        TextAlign::Left,
                        true,
                        false,
                    );
                    Self::draw_ipad_divider(r, cx, cw, cy + 48.0);

                    let vis_lbl = if self.web_am_status.window_visible {
                        "切回后台无窗"
                    } else {
                        "显示网页窗口"
                    };
                    let mut wx = cx + 18.0;
                    for (lbl, bw, acc, dest, act) in [
                        ("启动 / 网页登录", 128.0f32, Some(be_accent), false, UiAction::StartWebAmLogin),
                        (vis_lbl, 128.0, None, false, UiAction::ToggleWebAmWindow),
                        ("同步网页 Token", 116.0, None, false, UiAction::SyncWebAmToken),
                        ("关闭引擎", 92.0, None, true, UiAction::ShutdownWebAm),
                    ] {
                        let br = RectF::new(wx, cy + 59.0, bw, 28.0);
                        self.draw_ipad_pill_btn(r, br, lbl, acc, dest, Some(act));
                        wx += bw + 8.0;
                    }

                    Self::draw_ipad_section_footer(
                        r,
                        cx,
                        cy + card_h,
                        cw,
                        "不推荐：音质上限为 AAC 256kbps 且依赖本机 Edge 进程，建议优先使用 Apple Music 原生无损后端。默认无窗后台运行 MusicKit JS（Widevine 完整曲库），登录后自动切回后台零渲染引擎并同步 Token。",
                        foot_h,
                    );
                }
                y += sec_h;
            }
            PlaybackBackend::NetEase => {
                let has_qr = self.netease_qr.is_some();
                let ne_actions: [(&str, f32, Option<Color>, bool, UiAction); 7] = [
                    ("扫码登录", 78.0, Some(be_accent), false, UiAction::StartNetEaseQrLogin),
                    ("粘贴 Cookie", 88.0, None, false, UiAction::PasteNetEaseCookie),
                    ("刷新歌单", 78.0, None, false, UiAction::RefreshPlaylistsManual),
                    (
                        "清除歌单缓存",
                        104.0,
                        None,
                        false,
                        UiAction::ClearSourcePlaylistCacheAndRefresh,
                    ),
                    (
                        "一起听",
                        66.0,
                        if self.listen_together.in_room {
                            Some(be_accent)
                        } else {
                            None
                        },
                        false,
                        UiAction::OpenListenTogetherModal,
                    ),
                    ("网页端", 60.0, None, false, UiAction::OpenWebNetEase),
                    ("退出", 52.0, None, true, UiAction::ClearNetEaseAuth),
                ];
                let max_btn_row_w = (cw - 36.0).max(200.0);
                let mut placed_ne_btns: [(f32, f32, f32); 7] = [(0.0, 0.0, 0.0); 7];
                let mut row_x = 0.0f32;
                let mut row_idx = 0usize;
                for (i, (lbl, min_bw, _, _, _)) in ne_actions.iter().enumerate() {
                    let tr = i18n::translate_ui_text(lbl);
                    let bw = (r.measure_single_line_text_width(&tr, 12.0, 600).ceil() + 24.0)
                        .max(*min_bw)
                        .min(max_btn_row_w);
                    if row_x > 0.0 && row_x + bw > max_btn_row_w {
                        row_x = 0.0;
                        row_idx += 1;
                    }
                    placed_ne_btns[i] = (row_x, (row_idx as f32) * 36.0, bw);
                    row_x += bw + 8.0;
                }
                let extra_action_h = (row_idx as f32) * 36.0;
                let card_h = (if has_qr { 374.0f32 } else { 206.0f32 }) + extra_action_h;
                let foot_h = 32.0f32;
                let sec_h = 27.0 + card_h + 6.0 + foot_h + 14.0;
                if y + sec_h >= -60.0 && y <= view_h + 60.0 {
                    let cy = Self::draw_ipad_section_header(r, cx, y, cw, "网易云音乐账号与音质");
                    let card = RectF::new(cx, cy, cw, card_h);
                    Self::draw_ipad_card_box(r, card, false);

                    // Row 1: Account status + VIP pill
                    r.draw_text(
                        "网易云账号",
                        RectF::new(cx + 18.0, cy + 8.0, 120.0, 22.0),
                        14.5,
                        500,
                        Theme::text_primary(),
                        TextAlign::Left,
                        true,
                        false,
                    );
                    let mut st_x = cx + 18.0;
                    let st_y = cy + 31.0;
                    if self.netease_account.logged_in {
                        let vip_lbl = if self.netease_account.vip_label.trim().is_empty() {
                            if self.netease_account.is_vip {
                                "黑胶 VIP"
                            } else {
                                "普通用户"
                            }
                        } else {
                            self.netease_account.vip_label.as_str()
                        };
                        let pill_w = (vip_lbl.chars().count() as f32 * 9.6 + 18.0).clamp(62.0, 144.0);
                        let pill = RectF::new(st_x, st_y + 1.0, pill_w, 20.0);
                        if self.netease_account.is_vip {
                            r.fill_rounded_rect(
                                pill,
                                10.0,
                                if is_light {
                                    Color::rgba(217, 146, 0, 0.14)
                                } else {
                                    Color::rgba(232, 178, 68, 0.22)
                                },
                            );
                            r.stroke_rounded_rect(
                                pill,
                                10.0,
                                if is_light {
                                    Color::rgba(184, 118, 0, 0.42)
                                } else {
                                    Color::rgba(246, 198, 96, 0.55)
                                },
                                1.0,
                            );
                            r.draw_text(
                                vip_lbl,
                                pill,
                                10.8,
                                700,
                                if is_light {
                                    Color::rgb(154, 96, 0)
                                } else {
                                    Color::rgb(252, 214, 124)
                                },
                                TextAlign::Center,
                                true,
                                false,
                            );
                        } else {
                            r.fill_rounded_rect(pill, 10.0, Theme::control_fill());
                            r.draw_text(
                                vip_lbl,
                                pill,
                                10.8,
                                500,
                                muted_62,
                                TextAlign::Center,
                                true,
                                false,
                            );
                        }
                        st_x = pill.right() + 8.0;
                    }
                    r.draw_text(
                        &self.netease_account.message,
                        RectF::new(st_x, st_y, (cx + cw - 18.0 - st_x).max(120.0), 22.0),
                        12.2,
                        400,
                        if self.netease_account.logged_in {
                            Theme::signal_green()
                        } else {
                            muted_50
                        },
                        TextAlign::Left,
                        true,
                        false,
                    );
                    Self::draw_ipad_divider(r, cx, cw, cy + 58.0);

                    // Row 2: Action pills (wrap cleanly onto a 2nd row if total width exceeds cw - 36.0)
                    for (i, (lbl, _, acc, dest, act)) in ne_actions.into_iter().enumerate() {
                        let (dx, dy, bw) = placed_ne_btns[i];
                        let br = RectF::new(cx + 18.0 + dx, cy + 69.0 + dy, bw, 28.0);
                        self.draw_ipad_pill_btn(r, br, lbl, acc, dest, Some(act));
                    }

                    // Optional Inline QR Panel
                    let mut q_row_y = cy + 106.0 + extra_action_h;
                    let mut qr_btn_origin: Option<(f32, f32)> = None;
                    if let Some(ref qr) = self.netease_qr {
                        Self::draw_ipad_divider(r, cx, cw, q_row_y);
                        let qr_box = RectF::new(cx + 22.0, q_row_y + 12.0, 144.0, 144.0);
                        r.fill_rounded_rect(qr_box, 10.0, Color::rgba(255, 255, 255, 0.98));
                        if qr.qr_width > 0 && qr.qr_modules.len() == qr.qr_width * qr.qr_width {
                            let quiet = 10.0;
                            let cell = (qr_box.w - quiet * 2.0) / (qr.qr_width as f32);
                            let dark = Color::rgb(14, 16, 20);
                            for row_i in 0..qr.qr_width {
                                for col_i in 0..qr.qr_width {
                                    if qr.qr_modules[row_i * qr.qr_width + col_i] {
                                        r.fill_rect(
                                            RectF::new(
                                                qr_box.x + quiet + (col_i as f32) * cell,
                                                qr_box.y + quiet + (row_i as f32) * cell,
                                                cell + 0.25,
                                                cell + 0.25,
                                            ),
                                            dark,
                                        );
                                    }
                                }
                            }
                        }
                        let info_x = qr_box.right() + 18.0;
                        let info_w = (cx + cw - 18.0 - info_x).max(160.0);
                        r.draw_text(
                            "打开手机「网易云音乐」扫一扫",
                            RectF::new(info_x, q_row_y + 18.0, info_w, 22.0),
                            14.5,
                            600,
                            Theme::text_primary(),
                            TextAlign::Left,
                            true,
                            false,
                        );
                        r.draw_text(
                            &qr.status_text,
                            RectF::new(info_x, q_row_y + 46.0, info_w, 22.0),
                            12.8,
                            500,
                            if qr.status_code == 802 {
                                Theme::signal_green()
                            } else if qr.status_code == 800 {
                                Theme::accent()
                            } else {
                                Theme::signal_amber()
                            },
                            TextAlign::Left,
                            true,
                            false,
                        );
                        r.draw_text(
                            "扫码确认后自动获取 MUSIC_U 并同步你的自建/收藏歌单、每日推荐与 VIP 音质。",
                            RectF::new(info_x, q_row_y + 74.0, info_w, 36.0),
                            11.6,
                            400,
                            muted_50,
                            TextAlign::Left,
                            false,
                            true,
                        );
                        qr_btn_origin = Some((info_x, q_row_y + 120.0));
                        q_row_y += 168.0;
                    }
                    if let Some((bx0, by0)) = qr_btn_origin {
                        let ref_btn = RectF::new(bx0, by0, 96.0, 28.0);
                        self.draw_ipad_pill_btn(
                            r,
                            ref_btn,
                            "刷新二维码",
                            None,
                            false,
                            Some(UiAction::StartNetEaseQrLogin),
                        );
                        let cls_btn = RectF::new(ref_btn.right() + 8.0, by0, 68.0, 28.0);
                        self.draw_ipad_pill_btn(
                            r,
                            cls_btn,
                            "收起",
                            None,
                            false,
                            Some(UiAction::CancelNetEaseQrLogin),
                        );
                    }

                    Self::draw_ipad_divider(r, cx, cw, q_row_y);
                    r.draw_text(
                        "网易云音质",
                        RectF::new(cx + 18.0, q_row_y, 120.0, 52.0),
                        14.5,
                        400,
                        Theme::text_primary(),
                        TextAlign::Left,
                        true,
                        false,
                    );
                    let ne_q_items: [(&str, bool, UiAction); 4] = std::array::from_fn(|i| {
                        let q = NetEaseQuality::ALL[i];
                        (
                            q.label(),
                            self.settings.netease_quality == q,
                            UiAction::SetNetEaseQuality(q),
                        )
                    });
                    let q_seg_w = (cw - 160.0).min(420.0).max(240.0);
                    self.draw_ipad_segmented(
                        r,
                        RectF::new(cx + cw - 18.0 - q_seg_w, q_row_y + 10.0, q_seg_w, 32.0),
                        ne_q_items,
                        11.8,
                        false,
                    );
                    let scrobble_y = q_row_y + 52.0;
                    Self::draw_ipad_divider(r, cx, cw, scrobble_y);
                    self.draw_ipad_toggle_row(
                        r,
                        RectF::new(cx, scrobble_y, cw, 48.0),
                        SettingsToggleId::BackendNetEaseScrobble,
                        "听歌记录上报 (Scrobble)",
                        "",
                        self.settings.netease_scrobble,
                        UiAction::ToggleNetEaseScrobble,
                    );

                    Self::draw_ipad_section_footer(
                        r,
                        cx,
                        cy + card_h,
                        cw,
                        "音频通过 MediaFoundation + WASAPI 原生直出，自动优先加载网易云精确曲目 ID 逐字歌词 (YRC) 与翻译。",
                        foot_h,
                    );
                }
                y += sec_h;
            }
            PlaybackBackend::QQMusic => {
                let has_qr = self.qq_qr_session.is_some();
                let card_h = if has_qr { 326.0f32 } else { 158.0f32 };
                let foot_h = 34.0f32;
                let sec_h = 27.0 + card_h + 6.0 + foot_h + 14.0;
                if y + sec_h >= -60.0 && y <= view_h + 60.0 {
                    let cy = Self::draw_ipad_section_header(r, cx, y, cw, "QQ 音乐账号与音质");
                    let card = RectF::new(cx, cy, cw, card_h);
                    Self::draw_ipad_card_box(r, card, false);

                    r.draw_text(
                        "QQ 音乐账号",
                        RectF::new(cx + 18.0, cy + 8.0, 120.0, 22.0),
                        14.5,
                        500,
                        Theme::text_primary(),
                        TextAlign::Left,
                        true,
                        false,
                    );
                    r.draw_text(
                        &self.qq_account.message,
                        RectF::new(cx + 18.0, cy + 31.0, cw - 36.0, 22.0),
                        12.2,
                        400,
                        if self.qq_account.logged_in {
                            Theme::signal_green()
                        } else {
                            muted_50
                        },
                        TextAlign::Left,
                        true,
                        false,
                    );
                    Self::draw_ipad_divider(r, cx, cw, cy + 58.0);

                    let mut qbx = cx + 18.0;
                    for (lbl, bw, acc, dest, act) in [
                        (
                            "QQ 扫码登录",
                            96.0f32,
                            Some(be_accent),
                            false,
                            UiAction::StartQQQrLogin(qq_api::QQQrLoginMode::QQ),
                        ),
                        (
                            "微信扫码登录",
                            100.0,
                            Some(Color::rgb(7, 193, 96)),
                            false,
                            UiAction::StartQQQrLogin(qq_api::QQQrLoginMode::WeChat),
                        ),
                        ("粘贴 Cookie", 90.0, None, false, UiAction::PasteQQCookie),
                        ("打开 y.qq.com", 98.0, None, false, UiAction::OpenWebQQMusic),
                        ("清除", 56.0, None, true, UiAction::ClearQQAuth),
                    ] {
                        let br = RectF::new(qbx, cy + 69.0, bw, 28.0);
                        self.draw_ipad_pill_btn(r, br, lbl, acc, dest, Some(act));
                        qbx += bw + 8.0;
                    }

                    let mut q_row_y = cy + 106.0;
                    let mut qr_btn_origin: Option<(f32, f32, qq_api::QQQrLoginMode)> = None;
                    if let Some(ref sess) = self.qq_qr_session {
                        Self::draw_ipad_divider(r, cx, cw, q_row_y);
                        let qr_box = RectF::new(cx + 22.0, q_row_y + 12.0, 144.0, 144.0);
                        r.fill_rounded_rect(qr_box, 10.0, Color::rgba(255, 255, 255, 0.98));
                        if let Some(ref art_key) = self.qq_qr_art_key {
                            let _ = r.draw_rounded_artwork(
                                art_key,
                                true,
                                qr_box.inset(8.0, 8.0),
                                6.0,
                                1.0,
                            );
                        }
                        let info_x = qr_box.right() + 18.0;
                        let info_w = (cx + cw - 18.0 - info_x).max(160.0);
                        let scan_title = match sess.mode {
                            qq_api::QQQrLoginMode::QQ => "打开手机「QQ」扫一扫",
                            qq_api::QQQrLoginMode::WeChat => "打开手机「微信」扫一扫",
                        };
                        r.draw_text(
                            scan_title,
                            RectF::new(info_x, q_row_y + 18.0, info_w, 22.0),
                            14.5,
                            600,
                            Theme::text_primary(),
                            TextAlign::Left,
                            true,
                            false,
                        );
                        let status_col = match sess.status {
                            qq_api::QQQrStatus::Scanned | qq_api::QQQrStatus::Confirmed => {
                                Theme::signal_green()
                            }
                            qq_api::QQQrStatus::Expired | qq_api::QQQrStatus::Error => {
                                Theme::accent()
                            }
                            qq_api::QQQrStatus::Waiting => Theme::signal_amber(),
                        };
                        r.draw_text(
                            &sess.status_text,
                            RectF::new(info_x, q_row_y + 46.0, info_w, 22.0),
                            12.8,
                            500,
                            status_col,
                            TextAlign::Left,
                            true,
                            false,
                        );
                        r.draw_text(
                            "扫码确认后自动获取完整登录凭证并同步个人「我喜欢」与歌单。",
                            RectF::new(info_x, q_row_y + 74.0, info_w, 36.0),
                            11.6,
                            400,
                            muted_50,
                            TextAlign::Left,
                            false,
                            true,
                        );
                        qr_btn_origin = Some((info_x, q_row_y + 120.0, sess.mode));
                        q_row_y += 168.0;
                    }
                    if let Some((bx0, by0, mode)) = qr_btn_origin {
                        let ref_btn = RectF::new(bx0, by0, 96.0, 28.0);
                        self.draw_ipad_pill_btn(
                            r,
                            ref_btn,
                            "刷新二维码",
                            None,
                            false,
                            Some(UiAction::StartQQQrLogin(mode)),
                        );
                        let cls_btn = RectF::new(ref_btn.right() + 8.0, by0, 68.0, 28.0);
                        self.draw_ipad_pill_btn(
                            r,
                            cls_btn,
                            "收起",
                            None,
                            false,
                            Some(UiAction::CancelQQQrLogin),
                        );
                    }

                    Self::draw_ipad_divider(r, cx, cw, q_row_y);

                    r.draw_text(
                        "QQ 音乐音质",
                        RectF::new(cx + 18.0, q_row_y, 120.0, 52.0),
                        14.5,
                        400,
                        Theme::text_primary(),
                        TextAlign::Left,
                        true,
                        false,
                    );
                    let qq_q_items: [(&str, bool, UiAction); 5] = std::array::from_fn(|i| {
                        let q = QQQuality::ALL[i];
                        (
                            q.label(),
                            self.settings.qq_quality == q,
                            UiAction::SetQQQuality(q),
                        )
                    });
                    let q_seg_w = (cw - 146.0).min(476.0).max(280.0);
                    self.draw_ipad_segmented(
                        r,
                        RectF::new(cx + cw - 18.0 - q_seg_w, q_row_y + 10.0, q_seg_w, 32.0),
                        qq_q_items,
                        11.0,
                        false,
                    );

                    Self::draw_ipad_section_footer(
                        r,
                        cx,
                        cy + card_h,
                        cw,
                        "推荐使用 QQ / 微信扫码登录；若手动粘贴，需从 F12 → Network 复制包含 qm_keyst 的完整 Cookie 请求头。",
                        foot_h,
                    );
                }
                y += sec_h;
            }
            PlaybackBackend::KuGou => {
                let has_qr = self.kugou_qr.is_some();
                let card_h = if has_qr { 326.0f32 } else { 158.0f32 };
                let foot_h = 34.0f32;
                let sec_h = 27.0 + card_h + 6.0 + foot_h + 14.0;
                if y + sec_h >= -60.0 && y <= view_h + 60.0 {
                    let cy = Self::draw_ipad_section_header(r, cx, y, cw, "酷狗音乐账号与音质");
                    let card = RectF::new(cx, cy, cw, card_h);
                    Self::draw_ipad_card_box(r, card, false);

                    r.draw_text(
                        "酷狗账号",
                        RectF::new(cx + 18.0, cy + 8.0, 140.0, 22.0),
                        14.5,
                        500,
                        Theme::text_primary(),
                        TextAlign::Left,
                        true,
                        false,
                    );
                    if self.kugou_account.logged_in
                        && self.kugou_account.is_vip
                        && !self.kugou_account.vip_label.trim().is_empty()
                    {
                        let badge = RectF::new(cx + cw - 102.0, cy + 9.0, 84.0, 20.0);
                        r.fill_rounded_rect(badge, 10.0, be_accent.with_alpha(0.18));
                        r.draw_text(
                            &self.kugou_account.vip_label,
                            badge,
                            10.6,
                            600,
                            be_accent,
                            TextAlign::Center,
                            true,
                            false,
                        );
                    }
                    r.draw_text(
                        &self.kugou_account.message,
                        RectF::new(cx + 18.0, cy + 31.0, cw - 36.0, 22.0),
                        12.2,
                        400,
                        if self.kugou_account.logged_in {
                            Theme::signal_green()
                        } else {
                            muted_50
                        },
                        TextAlign::Left,
                        true,
                        false,
                    );
                    Self::draw_ipad_divider(r, cx, cw, cy + 58.0);

                    let mut kbx = cx + 18.0;
                    for (lbl, bw, acc, dest, act) in [
                        ("扫码登录", 78.0f32, Some(be_accent), false, UiAction::StartKuGouQrLogin),
                        ("粘贴 Cookie", 88.0, None, false, UiAction::PasteKuGouCookie),
                        ("验证账号", 76.0, None, false, UiAction::VerifyKuGouAccount),
                        ("酷狗网页端", 82.0, None, false, UiAction::OpenWebKuGou),
                        ("退出登录", 72.0, None, true, UiAction::ClearKuGouAuth),
                    ] {
                        let br = RectF::new(kbx, cy + 69.0, bw, 28.0);
                        self.draw_ipad_pill_btn(r, br, lbl, acc, dest, Some(act));
                        kbx += bw + 8.0;
                    }

                    let mut q_row_y = cy + 106.0;
                    let mut qr_btn_origin: Option<(f32, f32)> = None;
                    if let Some(ref qr) = self.kugou_qr {
                        Self::draw_ipad_divider(r, cx, cw, q_row_y);
                        let qr_box = RectF::new(cx + 22.0, q_row_y + 12.0, 144.0, 144.0);
                        r.fill_rounded_rect(qr_box, 10.0, Color::rgba(255, 255, 255, 0.98));
                        if qr.qr_width > 0 && qr.qr_modules.len() == qr.qr_width * qr.qr_width {
                            let quiet = 10.0;
                            let cell = (qr_box.w - quiet * 2.0) / (qr.qr_width as f32);
                            let dark = Color::rgb(14, 16, 20);
                            for row_i in 0..qr.qr_width {
                                for col_i in 0..qr.qr_width {
                                    if qr.qr_modules[row_i * qr.qr_width + col_i] {
                                        r.fill_rect(
                                            RectF::new(
                                                qr_box.x + quiet + (col_i as f32) * cell,
                                                qr_box.y + quiet + (row_i as f32) * cell,
                                                cell + 0.25,
                                                cell + 0.25,
                                            ),
                                            dark,
                                        );
                                    }
                                }
                            }
                        }
                        let info_x = qr_box.right() + 18.0;
                        let info_w = (cx + cw - 18.0 - info_x).max(160.0);
                        r.draw_text(
                            "打开手机「酷狗音乐」扫一扫",
                            RectF::new(info_x, q_row_y + 18.0, info_w, 22.0),
                            14.5,
                            600,
                            Theme::text_primary(),
                            TextAlign::Left,
                            true,
                            false,
                        );
                        r.draw_text(
                            &qr.status_text,
                            RectF::new(info_x, q_row_y + 46.0, info_w, 22.0),
                            12.8,
                            500,
                            if qr.status_code == 2 || qr.status_code == 4 {
                                Theme::signal_green()
                            } else if qr.status_code == 0 {
                                Theme::accent()
                            } else {
                                Theme::signal_amber()
                            },
                            TextAlign::Left,
                            true,
                            false,
                        );
                        r.draw_text(
                            "扫码确认后自动保存登录态并同步个人歌单、每日推荐与账号对应的音质权益。",
                            RectF::new(info_x, q_row_y + 74.0, info_w, 36.0),
                            11.6,
                            400,
                            muted_50,
                            TextAlign::Left,
                            false,
                            true,
                        );
                        qr_btn_origin = Some((info_x, q_row_y + 120.0));
                        q_row_y += 168.0;
                    }
                    if let Some((bx0, by0)) = qr_btn_origin {
                        let ref_btn = RectF::new(bx0, by0, 96.0, 28.0);
                        self.draw_ipad_pill_btn(
                            r,
                            ref_btn,
                            "刷新二维码",
                            None,
                            false,
                            Some(UiAction::StartKuGouQrLogin),
                        );
                        let cls_btn = RectF::new(ref_btn.right() + 8.0, by0, 68.0, 28.0);
                        self.draw_ipad_pill_btn(
                            r,
                            cls_btn,
                            "收起",
                            None,
                            false,
                            Some(UiAction::CancelKuGouQrLogin),
                        );
                    }

                    Self::draw_ipad_divider(r, cx, cw, q_row_y);
                    r.draw_text(
                        "酷狗音乐音质",
                        RectF::new(cx + 18.0, q_row_y, 120.0, 52.0),
                        14.5,
                        400,
                        Theme::text_primary(),
                        TextAlign::Left,
                        true,
                        false,
                    );
                    let kg_q_items: [(&str, bool, UiAction); 4] = std::array::from_fn(|i| {
                        let q = KuGouQuality::ALL[i];
                        (
                            q.label(),
                            self.settings.kugou_quality == q,
                            UiAction::SetKuGouQuality(q),
                        )
                    });
                    let q_seg_w = (cw - 146.0).min(430.0).max(260.0);
                    self.draw_ipad_segmented(
                        r,
                        RectF::new(cx + cw - 18.0 - q_seg_w, q_row_y + 10.0, q_seg_w, 32.0),
                        kg_q_items,
                        11.2,
                        false,
                    );

                    Self::draw_ipad_section_footer(
                        r,
                        cx,
                        cy + card_h,
                        cw,
                        "未登录可游客浏览榜单与播放免费曲目；VIP 曲目仅提供官方试听，登录对应权益账号后可播放完整无损音质。",
                        foot_h,
                    );
                }
                y += sec_h;
            }
            PlaybackBackend::Local => {
                y = self.draw_local_nas_and_lyrics_settings_section(r, cx, y, sec1_base_y, cw, view_h);
            }
            PlaybackBackend::Bilibili => {
                let has_qr = self.bili_qr.is_some();
                let card_h = if has_qr { 474.0f32 } else { 306.0f32 };
                let foot_h = 34.0f32;
                let sec_h = 27.0 + card_h + 6.0 + foot_h + 14.0;
                if y + sec_h >= -60.0 && y <= view_h + 60.0 {
                    let cy = Self::draw_ipad_section_header(r, cx, y, cw, "B 站音频账号与音质");
                    let card = RectF::new(cx, cy, cw, card_h);
                    Self::draw_ipad_card_box(r, card, false);

                    // Row 1: Account status + VIP badge
                    r.draw_text(
                        "B 站账号（可选）",
                        RectF::new(cx + 18.0, cy + 8.0, 160.0, 22.0),
                        14.5,
                        500,
                        Theme::text_primary(),
                        TextAlign::Left,
                        true,
                        false,
                    );
                    let mut st_x = cx + 18.0;
                    let st_y = cy + 31.0;
                    if self.bili_account.logged_in {
                        let vip_lbl = if !self.bili_account.vip_label.trim().is_empty() {
                            self.bili_account.vip_label.as_str()
                        } else if self.bili_account.is_vip {
                            "大会员"
                        } else {
                            "普通用户"
                        };
                        let pill_w = (vip_lbl.chars().count() as f32 * 9.6 + 18.0).clamp(62.0, 144.0);
                        let pill = RectF::new(st_x, st_y + 1.0, pill_w, 20.0);
                        if self.bili_account.is_vip {
                            r.fill_rounded_rect(
                                pill,
                                10.0,
                                be_accent.with_alpha(if is_light { 0.14 } else { 0.24 }),
                            );
                            r.stroke_rounded_rect(
                                pill,
                                10.0,
                                be_accent.with_alpha(if is_light { 0.42 } else { 0.60 }),
                                1.0,
                            );
                            r.draw_text(
                                vip_lbl,
                                pill,
                                10.8,
                                700,
                                if is_light {
                                    Color::rgb(208, 42, 102)
                                } else {
                                    Color::rgb(255, 168, 196)
                                },
                                TextAlign::Center,
                                true,
                                false,
                            );
                        } else {
                            r.fill_rounded_rect(pill, 10.0, Theme::control_fill());
                            r.draw_text(
                                vip_lbl,
                                pill,
                                10.8,
                                500,
                                muted_62,
                                TextAlign::Center,
                                true,
                                false,
                            );
                        }
                        st_x = pill.right() + 8.0;
                    }
                    r.draw_text(
                        &self.bili_account.message,
                        RectF::new(st_x, st_y, (cx + cw - 18.0 - st_x).max(120.0), 22.0),
                        12.2,
                        400,
                        if self.bili_account.logged_in {
                            Theme::signal_green()
                        } else {
                            muted_50
                        },
                        TextAlign::Left,
                        true,
                        false,
                    );
                    Self::draw_ipad_divider(r, cx, cw, cy + 58.0);

                    // Row 2: Action pills
                    let mut bx = cx + 18.0;
                    for (lbl, bw, acc, dest, act) in [
                        ("扫码登录", 78.0f32, Some(be_accent), false, UiAction::StartBiliQrLogin),
                        ("粘贴 Cookie", 88.0, None, false, UiAction::PasteBiliCookie),
                        ("验证账号", 76.0, None, false, UiAction::VerifyBiliAccount),
                        ("B 站首页", 72.0, None, false, UiAction::OpenWebBilibili),
                        ("退出登录", 72.0, None, true, UiAction::ClearBiliAuth),
                    ] {
                        let br = RectF::new(bx, cy + 69.0, bw, 28.0);
                        self.draw_ipad_pill_btn(r, br, lbl, acc, dest, Some(act));
                        bx += bw + 8.0;
                    }

                    // Optional Inline QR Login Panel (Direct2D native QR matrix)
                    let mut q_row_y = cy + 106.0;
                    let mut qr_btn_origin: Option<(f32, f32)> = None;
                    if let Some(ref qr) = self.bili_qr {
                        Self::draw_ipad_divider(r, cx, cw, q_row_y);
                        let qr_box = RectF::new(cx + 22.0, q_row_y + 12.0, 144.0, 144.0);
                        r.fill_rounded_rect(qr_box, 10.0, Color::rgba(255, 255, 255, 0.98));
                        if qr.qr_width > 0 && qr.qr_modules.len() == qr.qr_width * qr.qr_width {
                            let quiet = 10.0;
                            let cell = (qr_box.w - quiet * 2.0) / (qr.qr_width as f32);
                            let dark = Color::rgb(14, 16, 20);
                            for row_i in 0..qr.qr_width {
                                for col_i in 0..qr.qr_width {
                                    if qr.qr_modules[row_i * qr.qr_width + col_i] {
                                        r.fill_rect(
                                            RectF::new(
                                                qr_box.x + quiet + (col_i as f32) * cell,
                                                qr_box.y + quiet + (row_i as f32) * cell,
                                                cell + 0.25,
                                                cell + 0.25,
                                            ),
                                            dark,
                                        );
                                    }
                                }
                            }
                        }
                        let info_x = qr_box.right() + 18.0;
                        let info_w = (cx + cw - 18.0 - info_x).max(160.0);
                        r.draw_text(
                            "打开手机「哔哩哔哩」扫一扫",
                            RectF::new(info_x, q_row_y + 18.0, info_w, 22.0),
                            14.5,
                            600,
                            Theme::text_primary(),
                            TextAlign::Left,
                            true,
                            false,
                        );
                        r.draw_text(
                            &qr.status_text,
                            RectF::new(info_x, q_row_y + 46.0, info_w, 22.0),
                            12.8,
                            500,
                            if qr.status_code == 86090 || qr.status_code == 0 {
                                Theme::signal_green()
                            } else if qr.status_code == 86038 {
                                Theme::accent()
                            } else {
                                Theme::signal_amber()
                            },
                            TextAlign::Left,
                            true,
                            false,
                        );
                        r.draw_text(
                            "扫码确认后自动保存登录态并同步 B 站收藏夹；大会员可解锁无损 FLAC 与杜比纯音频流。",
                            RectF::new(info_x, q_row_y + 74.0, info_w, 36.0),
                            11.6,
                            400,
                            muted_50,
                            TextAlign::Left,
                            false,
                            true,
                        );
                        qr_btn_origin = Some((info_x, q_row_y + 120.0));
                        q_row_y += 168.0;
                    }
                    if let Some((bx0, by0)) = qr_btn_origin {
                        let ref_btn = RectF::new(bx0, by0, 96.0, 28.0);
                        self.draw_ipad_pill_btn(
                            r,
                            ref_btn,
                            "刷新二维码",
                            None,
                            false,
                            Some(UiAction::StartBiliQrLogin),
                        );
                        let cls_btn = RectF::new(ref_btn.right() + 8.0, by0, 68.0, 28.0);
                        self.draw_ipad_pill_btn(
                            r,
                            cls_btn,
                            "收起",
                            None,
                            false,
                            Some(UiAction::CancelBiliQrLogin),
                        );
                    }

                    // Row 3: Audio quality 4-segment bar
                    Self::draw_ipad_divider(r, cx, cw, q_row_y);
                    r.draw_text(
                        "音频音质档位",
                        RectF::new(cx + 18.0, q_row_y, 120.0, 52.0),
                        14.5,
                        400,
                        Theme::text_primary(),
                        TextAlign::Left,
                        true,
                        false,
                    );
                    let bili_q_items: [(&str, bool, UiAction); 4] = std::array::from_fn(|i| {
                        let q = BilibiliQuality::ALL[i];
                        (
                            q.label(),
                            self.settings.bili_quality == q,
                            UiAction::SetBiliQuality(q),
                        )
                    });
                    let q_seg_w = (cw - 154.0).min(450.0).max(260.0);
                    self.draw_ipad_segmented(
                        r,
                        RectF::new(cx + cw - 18.0 - q_seg_w, q_row_y + 10.0, q_seg_w, 32.0),
                        bili_q_items,
                        11.6,
                        false,
                    );

                    // Row 4: CDN node preference 5-segment bar
                    let cdn_row_y = q_row_y + 52.0;
                    Self::draw_ipad_divider(r, cx, cw, cdn_row_y);
                    r.draw_text(
                        "CDN 节点优选",
                        RectF::new(cx + 18.0, cdn_row_y, 120.0, 52.0),
                        14.5,
                        400,
                        Theme::text_primary(),
                        TextAlign::Left,
                        true,
                        false,
                    );
                    let bili_cdn_items: [(&str, bool, UiAction); 5] = std::array::from_fn(|i| {
                        let pref = BilibiliCdnPref::ALL[i];
                        (
                            pref.label(),
                            self.settings.bili_cdn_pref == pref,
                            UiAction::SetBiliCdnPref(pref),
                        )
                    });
                    let cdn_seg_w = (cw - 146.0).min(476.0).max(280.0);
                    self.draw_ipad_segmented(
                        r,
                        RectF::new(cx + cw - 18.0 - cdn_seg_w, cdn_row_y + 10.0, cdn_seg_w, 32.0),
                        bili_cdn_items,
                        11.0,
                        false,
                    );

                    // Row 5: Prefer Dolby Atmos audio stream toggle
                    let dolby_row_y = cdn_row_y + 52.0;
                    Self::draw_ipad_divider(r, cx, cw, dolby_row_y);
                    self.draw_ipad_toggle_row(
                        r,
                        RectF::new(cx, dolby_row_y, cw, 48.0),
                        SettingsToggleId::BackendBiliPreferDolby,
                        "优先杜比音轨 (Dolby)",
                        "",
                        self.settings.bili_prefer_dolby,
                        UiAction::ToggleBiliPreferDolby,
                    );

                    // Row 6: Sync Bilibili watch history toggle
                    let hist_row_y = dolby_row_y + 48.0;
                    Self::draw_ipad_divider(r, cx, cw, hist_row_y);
                    self.draw_ipad_toggle_row(
                        r,
                        RectF::new(cx, hist_row_y, cw, 48.0),
                        SettingsToggleId::BackendBiliSyncHistory,
                        "同步观看历史至 B 站",
                        "",
                        self.settings.bili_report_history,
                        UiAction::ToggleBiliReportHistory,
                    );

                    Self::draw_ipad_section_footer(
                        r,
                        cx,
                        cy + card_h,
                        cw,
                        "仅提取纯音频流播放（不下载视频画面），支持分片流式秒开与秒拖进度；大会员可解锁无损 FLAC。",
                        foot_h,
                    );
                }
                y += sec_h;
            }
            PlaybackBackend::Spotify => {
                let card_h = 202.0f32;
                let foot_h = 34.0f32;
                let sec_h = 27.0 + card_h + 6.0 + foot_h + 14.0;
                if y + sec_h >= -60.0 && y <= view_h + 60.0 {
                    let cy = Self::draw_ipad_section_header(
                        r,
                        cx,
                        y,
                        cw,
                        "Spotify 账号与音频引擎",
                    );
                    let card = RectF::new(cx, cy, cw, card_h);
                    Self::draw_ipad_card_box(r, card, false);

                    // Row 1: Account tier badge + live account / device summary
                    let acct = self.spotify_account.as_ref();
                    let logged_in = acct.is_some_and(|a| a.logged_in) || self.spotify_status.logged_in;
                    let is_premium = acct.map(|a| a.is_premium).unwrap_or(self.settings.spotify_is_premium);
                    let has_tok = !self.settings.spotify_token.trim().is_empty()
                        || self.spotify_status.token_captured
                        || spotify_api::has_saved_session();
                    let badge_lbl = if logged_in {
                        if is_premium { "Premium" } else { "Free" }
                    } else if self.spotify_status.running {
                        "运行中"
                    } else {
                        "未登录"
                    };
                    let badge_w = (badge_lbl.chars().count() as f32 * 9.5 + 20.0).clamp(58.0, 94.0);
                    let badge_r = RectF::new(cx + 18.0, cy + 12.0, badge_w, 20.0);
                    if logged_in && is_premium {
                        r.fill_rounded_rect(
                            badge_r,
                            10.0,
                            be_accent.with_alpha(if is_light { 0.14 } else { 0.24 }),
                        );
                        r.stroke_rounded_rect(
                            badge_r,
                            10.0,
                            be_accent.with_alpha(if is_light { 0.42 } else { 0.62 }),
                            1.0,
                        );
                        r.draw_text(
                            badge_lbl,
                            badge_r,
                            10.8,
                            700,
                            if is_light {
                                Theme::signal_green()
                            } else {
                                Color::rgb(134, 239, 172)
                            },
                            TextAlign::Center,
                            true,
                            false,
                        );
                    } else if logged_in || self.spotify_status.running {
                        r.fill_rounded_rect(
                            badge_r,
                            10.0,
                            Theme::signal_amber().with_alpha(if is_light { 0.14 } else { 0.20 }),
                        );
                        r.stroke_rounded_rect(
                            badge_r,
                            10.0,
                            Theme::signal_amber().with_alpha(if is_light { 0.40 } else { 0.50 }),
                            1.0,
                        );
                        r.draw_text(
                            badge_lbl,
                            badge_r,
                            10.8,
                            600,
                            if is_light {
                                Theme::signal_amber()
                            } else {
                                Color::rgb(255, 214, 130)
                            },
                            TextAlign::Center,
                            true,
                            false,
                        );
                    } else {
                        r.fill_rounded_rect(badge_r, 10.0, Theme::control_fill());
                        r.draw_text(
                            badge_lbl,
                            badge_r,
                            10.8,
                            500,
                            muted_62,
                            TextAlign::Center,
                            true,
                            false,
                        );
                    }

                    let mut summary_parts: Vec<String> = Vec::new();
                    let sp_name = self.settings.spotify_display_name.trim();
                    let sp_uid = self.settings.spotify_user_id.trim();
                    if !sp_name.is_empty() {
                        if !sp_uid.is_empty() && sp_uid != sp_name {
                            summary_parts.push(format!("已登录：{sp_name} ({sp_uid})"));
                        } else {
                            summary_parts.push(format!("已登录：{sp_name}"));
                        }
                    } else if !sp_uid.is_empty() {
                        summary_parts.push(format!("已登录：{sp_uid}"));
                    } else if let Some(a) = acct {
                        if !a.message.trim().is_empty() {
                            summary_parts.push(a.message.trim().to_string());
                        }
                    }
                    if let Some(ref dev) = self.spotify_status.device_name {
                        if !dev.trim().is_empty() {
                            summary_parts.push(format!("设备：{dev}"));
                        }
                    }
                    summary_parts.push(if has_tok {
                        "令牌已同步".to_string()
                    } else {
                        "未获取令牌".to_string()
                    });
                    let top_status = summary_parts.join(" · ");
                    r.draw_text(
                        &top_status,
                        RectF::new(
                            badge_r.right() + 10.0,
                            cy + 11.0,
                            (cx + cw - 18.0 - (badge_r.right() + 10.0)).max(120.0),
                            22.0,
                        ),
                        12.6,
                        500,
                        if logged_in {
                            Theme::signal_green()
                        } else if self.spotify_status.running {
                            Theme::signal_amber()
                        } else {
                            muted_62
                        },
                        TextAlign::Left,
                        true,
                        false,
                    );

                    let engine_line = if let Some(ref err) = self.spotify_status.last_error {
                        if !err.trim().is_empty() {
                            err.clone()
                        } else {
                            self.spotify_status.status_text.clone()
                        }
                    } else if !self.spotify_status.status_text.trim().is_empty() {
                        self.spotify_status.status_text.clone()
                    } else if self.spotify_status.running {
                        "Spotify 音频引擎运行中".to_string()
                    } else {
                        "Spotify 音频引擎未启动（点击下方「打开 Spotify 登录窗口」一键启动）".to_string()
                    };
                    let engine_col = if self.spotify_status.last_error.as_deref().is_some_and(|e| !e.trim().is_empty()) {
                        Theme::signal_amber()
                    } else {
                        muted_56
                    };
                    r.draw_text(
                        &engine_line,
                        RectF::new(cx + 18.0, cy + 37.0, cw - 36.0, 20.0),
                        11.8,
                        400,
                        engine_col,
                        TextAlign::Left,
                        true,
                        false,
                    );

                    Self::draw_ipad_divider(r, cx, cw, cy + 64.0);

                    // Row 2A & 2B: Action pills
                    let vis_lbl = if self.spotify_status.window_visible {
                        "隐藏网页窗口"
                    } else {
                        "显示网页窗口"
                    };
                    let mut wx = cx + 18.0;
                    for (lbl, bw, acc, dest, act) in [
                        ("打开 Spotify 登录窗口", 156.0f32, Some(be_accent), false, UiAction::StartSpotifyLogin),
                        (vis_lbl, 104.0, None, false, UiAction::ToggleSpotifyWindow),
                        ("同步网页令牌", 100.0, None, false, UiAction::SyncSpotifyToken),
                    ] {
                        let br = RectF::new(wx, cy + 74.0, bw, 28.0);
                        self.draw_ipad_pill_btn(r, br, lbl, acc, dest, Some(act));
                        wx += bw + 8.0;
                    }
                    let mut wx2 = cx + 18.0;
                    for (lbl, bw, acc, dest, act) in [
                        ("粘贴令牌 / sp_dc", 120.0f32, None, false, UiAction::PasteSpotifyToken),
                        ("验证账号", 78.0, None, false, UiAction::VerifySpotifyAccount),
                        ("退出登录", 78.0, None, true, UiAction::LogoutSpotify),
                        ("关闭音频引擎", 98.0, None, true, UiAction::ShutdownSpotify),
                    ] {
                        let br = RectF::new(wx2, cy + 112.0, bw, 28.0);
                        self.draw_ipad_pill_btn(r, br, lbl, acc, dest, Some(act));
                        wx2 += bw + 8.0;
                    }

                    // Row 3: Spotify audio quality 2-segment bar
                    let sp_q_y = cy + 150.0;
                    Self::draw_ipad_divider(r, cx, cw, sp_q_y);
                    r.draw_text(
                        "Spotify 音质",
                        RectF::new(cx + 18.0, sp_q_y, 120.0, 52.0),
                        14.5,
                        400,
                        Theme::text_primary(),
                        TextAlign::Left,
                        true,
                        false,
                    );
                    let sp_q_items: [(&str, bool, UiAction); 2] = std::array::from_fn(|i| {
                        let q = SpotifyQuality::ALL[i];
                        (
                            q.label(),
                            self.settings.spotify_quality == q,
                            UiAction::SetSpotifyQuality(q),
                        )
                    });
                    let sp_seg_w = (cw - 160.0).min(300.0).max(200.0);
                    self.draw_ipad_segmented(
                        r,
                        RectF::new(cx + cw - 18.0 - sp_seg_w, sp_q_y + 10.0, sp_seg_w, 32.0),
                        sp_q_items,
                        11.8,
                        false,
                    );

                    Self::draw_ipad_section_footer(
                        r,
                        cx,
                        cy + card_h,
                        cw,
                        "使用独立 Edge 配置文件运行 open.spotify.com（支持 Widevine 完整曲库播放），支持令牌 / sp_dc 自动续期与进度同步。",
                        foot_h,
                    );
                }
                y += sec_h;
            }
            PlaybackBackend::CustomSource => {
                y = self.draw_custom_sources_section(r, cx, y, cw, view_h);
            }
            PlaybackBackend::ExternalSmtc => {
                let card_h = 52.0f32;
                let foot_h = 32.0f32;
                let sec_h = 27.0 + card_h + 6.0 + foot_h + 14.0;
                if y + sec_h >= -60.0 && y <= view_h + 60.0 {
                    let cy = Self::draw_ipad_section_header(
                        r,
                        cx,
                        y,
                        cw,
                        "通用外置播放器接管 (Windows SMTC)",
                    );
                    let card = RectF::new(cx, cy, cw, card_h);
                    Self::draw_ipad_card_box(r, card, true);

                    let live_lbl = if self.smtc.active && !self.smtc.title.is_empty() {
                        format!(
                            "当前接管：{} — {} ({})",
                            self.smtc.title,
                            self.smtc.artist,
                            if self.smtc.app_id.is_empty() {
                                "系统媒体"
                            } else {
                                &self.smtc.app_id
                            }
                        )
                    } else {
                        "尚未检测到活跃的外部媒体会话（在 Spotify / 网易云客户端 / QQ 音乐客户端 / 浏览器播放即可自动接管）".to_string()
                    };
                    r.draw_text(
                        &live_lbl,
                        RectF::new(cx + 18.0, cy, cw - 36.0, card_h),
                        13.0,
                        500,
                        if self.smtc.active {
                            Theme::signal_green()
                        } else {
                            muted_56
                        },
                        TextAlign::Left,
                        true,
                        false,
                    );
                    Self::draw_ipad_section_footer(
                        r,
                        cx,
                        cy + card_h,
                        cw,
                        "此模式不会抢占音频焦点，完整保留 AM Light 的逐字滚动歌词与实时音频可视化分析。",
                        foot_h,
                    );
                }
                y += sec_h;
            }
            PlaybackBackend::AppleMusicNative => {}
        }

        // Apple Music Account & Storefront Card (Native + Web)
        if active_be.is_apple_music() {
            let has_auth_msg = self.auth_result.is_some();
            let card_h = if has_auth_msg { 224.0f32 } else { 204.0f32 };
            let sec_h = 27.0 + card_h + 20.0;
            if y + sec_h >= -60.0 && y <= view_h + 60.0 {
                let cy = Self::draw_ipad_section_header(r, cx, y, cw, "Apple Music 账号与地区");
                let card = RectF::new(cx, cy, cw, card_h);
                Self::draw_ipad_card_box(r, card, false);

                // Row 1: Official Apple Music Desktop Client status + Sync pill
                r.draw_text(
                    "原装客户端账号",
                    RectF::new(cx + 18.0, cy + 7.0, cw - 144.0, 20.0),
                    14.2,
                    500,
                    Theme::text_primary(),
                    TextAlign::Left,
                    true,
                    false,
                );
                let off_desc = if self.official_account.signed_in {
                    let mut parts = Vec::new();
                    parts.push("已读取登录".to_string());
                    if let Some(ref n) = self.official_account.display_name {
                        parts.push(n.clone());
                    }
                    if let Some(ref sf) = self.official_account.storefront {
                        parts.push(format!("{} 区", sf.to_uppercase()));
                    }
                    if self.official_account.subscription_active {
                        parts.push("订阅有效（可直接播放）".to_string());
                    }
                    parts.join(" · ")
                } else {
                    "未检测到桌面版 Apple Music 登录记录".to_string()
                };
                r.draw_text(
                    &off_desc,
                    RectF::new(cx + 18.0, cy + 28.0, cw - 144.0, 18.0),
                    11.8,
                    400,
                    if self.official_account.signed_in {
                        Theme::signal_green()
                    } else {
                        muted_46
                    },
                    TextAlign::Left,
                    true,
                    false,
                );
                let sync_btn = RectF::new(cx + cw - 18.0 - 94.0, cy + 13.0, 94.0, 28.0);
                self.draw_ipad_pill_btn(
                    r,
                    sync_btn,
                    "同步原装端",
                    None,
                    false,
                    Some(UiAction::SyncOfficialClientAccount),
                );
                Self::draw_ipad_divider(r, cx, cw, cy + 54.0);

                // Row 2: Storefront 8-segment control
                r.draw_text(
                    "内容地区",
                    RectF::new(cx + 18.0, cy + 54.0, 108.0, 52.0),
                    14.5,
                    400,
                    Theme::text_primary(),
                    TextAlign::Left,
                    true,
                    false,
                );
                let regions: [(&str, &str); 8] = [
                    ("cn", "CN"),
                    ("hk", "HK"),
                    ("tw", "TW"),
                    ("jp", "JP"),
                    ("kr", "KR"),
                    ("us", "US"),
                    ("gb", "GB"),
                    ("sg", "SG"),
                ];
                let reg_items: [(&str, bool, UiAction); 8] = std::array::from_fn(|i| {
                    let (code, lbl) = regions[i];
                    (
                        lbl,
                        self.settings.storefront == code,
                        UiAction::SetStorefront(code.to_string()),
                    )
                });
                let reg_w = (cw - 144.0).min(384.0).max(260.0);
                self.draw_ipad_segmented(
                    r,
                    RectF::new(cx + cw - 18.0 - reg_w, cy + 64.0, reg_w, 32.0),
                    reg_items,
                    11.4,
                    true,
                );
                Self::draw_ipad_divider(r, cx, cw, cy + 106.0);

                // Row 3: Personal Library Token + Flat Dark Input Box
                let tok_y = cy + 115.0;
                let tok_status = if self.settings.user_token.is_empty() {
                    "个人资料库授权 (Media-User-Token)：未配置".to_string()
                } else {
                    format!(
                        "个人资料库授权：已持久保存 ({} 字符)",
                        self.settings.user_token.len()
                    )
                };
                r.draw_text(
                    &tok_status,
                    RectF::new(cx + 18.0, tok_y, (cw - 320.0).max(160.0), 26.0),
                    13.2,
                    500,
                    Theme::text_primary(),
                    TextAlign::Left,
                    true,
                    false,
                );
                let mut bx = cx + cw - 18.0;
                for (lbl, bw, acc, dest, act) in [
                    ("清除", 48.0f32, None, true, UiAction::ClearUserToken),
                    ("验证", 48.0, None, false, UiAction::VerifyUserToken),
                    ("打开网页端", 80.0, None, false, UiAction::OpenWebAppleMusic),
                    ("粘贴保存", 76.0, Some(Theme::accent()), false, UiAction::PasteUserToken),
                ] {
                    bx -= bw;
                    let br = RectF::new(bx, tok_y - 1.0, bw, 27.0);
                    self.draw_ipad_pill_btn(r, br, lbl, acc, dest, Some(act));
                    bx -= 6.0;
                }

                let tbox = RectF::new(cx + 18.0, cy + 150.0, cw - 36.0, 36.0);
                self.token_box_rect = tbox;
                let tbox_hov = self.mouse_pos.1 >= self.settings_top_guard_y()
                    && tbox.contains(self.mouse_pos.0, self.mouse_pos.1);
                r.fill_rounded_rect(
                    tbox,
                    9.0,
                    if is_light {
                        if tbox_hov || self.token_box_focused {
                            Color::rgb(255, 255, 255)
                        } else {
                            Color::rgb(245, 245, 247)
                        }
                    } else if tbox_hov {
                        Color::rgb(22, 22, 26)
                    } else {
                        Color::rgb(16, 16, 18)
                    },
                );
                r.stroke_rounded_rect(
                    tbox,
                    9.0,
                    if self.token_box_focused {
                        ios_blue
                    } else if tbox_hov {
                        Theme::ink(0.24)
                    } else if !self.settings.user_token.is_empty() {
                        Theme::signal_green().with_alpha(0.45)
                    } else {
                        Theme::ink(0.11)
                    },
                    if self.token_box_focused || tbox_hov { 1.3 } else { 1.0 },
                );
                let box_text = if !self.settings.user_token.is_empty() {
                    let masked = am_api::mask_user_token_preview(&self.settings.user_token);
                    if self.token_box_focused {
                        format!("{masked}   (按 Ctrl+V 可覆盖更新)")
                    } else {
                        format!("已保存：{masked}   (重启后自动保留 · 点击可按 Ctrl+V 更新)")
                    }
                } else if self.token_box_focused {
                    "请按 Ctrl+V 粘贴 Media-User-Token 或完整 Cookie 字符串...".to_string()
                } else {
                    "点击此处按 Ctrl+V 粘贴 Media-User-Token（用于同步云端歌单与收藏专辑）".to_string()
                };
                r.draw_mono_text(
                    &box_text,
                    tbox.inset(12.0, 0.0),
                    11.8,
                    if self.settings.user_token.is_empty() { 400 } else { 500 },
                    if !self.settings.user_token.is_empty() {
                        Theme::signal_green()
                    } else if self.token_box_focused || tbox_hov {
                        Theme::text_primary()
                    } else {
                        muted_50
                    },
                    TextAlign::Left,
                    true,
                );
                self.hit_regions.push(HitRegion {
                    rect: tbox,
                    action: UiAction::FocusTokenBox,
                });

                if let Some(ref ar) = self.auth_result {
                    r.draw_text(
                        &ar.message,
                        RectF::new(cx + 18.0, cy + 194.0, cw - 36.0, 18.0),
                        11.6,
                        400,
                        if ar.user_token_ok {
                            Theme::signal_green()
                        } else {
                            muted_56
                        },
                        TextAlign::Left,
                        true,
                        false,
                    );
                }
            }
            y += sec_h;
        }

        // Diagnostics & Repair progressive disclosure (folds DRM + AMP Core Version / Mismatches)
        if active_be == PlaybackBackend::AppleMusicNative
            || !self.recent_playback_mismatches.is_empty()
        {
            if self.settings_scroll_to_compat_diag {
                self.settings_scroll_to_compat_diag = false;
                self.settings_nav.set_disclosure_open(
                    settings_nav::SettingsDisclosureSection::Diagnostics,
                    true,
                );
                self.settings_nav
                    .open_subpage_instant(settings_nav::SettingsSectionId::Sources);
                let diag_rel_y = (y - sec1_base_y - 10.0).max(0.0);
                self.scroll_target_y = diag_rel_y;
                if self.settings.reduce_motion {
                    self.scroll_y = diag_rel_y;
                    self.scroll_vel_y = 0.0;
                }
            }

            let diag_open = self
                .settings_nav
                .is_disclosure_open(settings_nav::SettingsDisclosureSection::Diagnostics);
            let has_mismatches = !self.recent_playback_mismatches.is_empty();
            let drm_unhealthy = self.drm_diag.checked && !self.drm_diag.healthy;
            let drm_redirect =
                self.drm_diag.checked && !self.drm_diag.hklm_redirections.is_empty();
            let amp_problem = self
                .amp_compat
                .as_ref()
                .is_some_and(|rep| !rep.installed || rep.is_outdated);
            let amp_ok = self
                .amp_compat
                .as_ref()
                .is_some_and(|rep| rep.installed && !rep.is_outdated);
            let drm_ok = self.drm_diag.checked
                && self.drm_diag.healthy
                && self.drm_diag.hklm_redirections.is_empty();
            let diag_summary = if has_mismatches {
                "有播放异常"
            } else if drm_unhealthy || drm_redirect || amp_problem {
                "发现异常"
            } else if drm_ok && amp_ok {
                "正常"
            } else {
                "检测中"
            };
            let diag_dot_col = if has_mismatches || drm_unhealthy {
                Some(Theme::accent())
            } else if drm_redirect || amp_problem {
                Some(Theme::signal_amber())
            } else {
                None
            };

            {
                let hdr_h = 48.0f32;
                let sec_h = hdr_h + 16.0;
                if y + sec_h >= -60.0 && y <= view_h + 60.0 {
                    let card = RectF::new(cx, y, cw, hdr_h);
                    Self::draw_ipad_card_box(r, card, true);
                    if has_mismatches {
                        r.stroke_rounded_rect(card, 18.0, Theme::accent().with_alpha(0.36), 1.0);
                    }
                    self.draw_ipad_value_row(
                        r,
                        card,
                        "诊断与修复",
                        diag_summary,
                        Some(if diag_open {
                            SfIcon::ChevronDown
                        } else {
                            SfIcon::ChevronRight
                        }),
                        Some(UiAction::ToggleSettingsDisclosure(
                            settings_nav::SettingsDisclosureSection::Diagnostics,
                        )),
                    );
                    if let Some(dot_col) = diag_dot_col {
                        r.fill_circle(cx + 9.0, y + 24.0, 3.5, dot_col);
                    }
                }
                y += sec_h;
            }

            if diag_open {
                // Apple Music Native DRM Diagnostics Card
                if active_be == PlaybackBackend::AppleMusicNative {
                    let card_h = 104.0f32;
                    let sec_h = 27.0 + card_h + 20.0;
                    if y + sec_h >= -60.0 && y <= view_h + 60.0 {
                        let cy = Self::draw_ipad_section_header(
                            r,
                            cx,
                            y,
                            cw,
                            "播放故障诊断与 DRM 修复",
                        );
                        let card = RectF::new(cx, cy, cw, card_h);
                        Self::draw_ipad_card_box(r, card, false);

                        r.draw_text(
                            "原版 Apple Music 无法播放 / 点歌秒切修复",
                            RectF::new(cx + 18.0, cy, (cw - 280.0).max(150.0), 48.0),
                            14.0,
                            500,
                            Theme::text_primary(),
                            TextAlign::Left,
                            true,
                            false,
                        );
                        let need_fix = self.drm_diag.checked
                            && (!self.drm_diag.healthy
                                || !self.drm_diag.hklm_redirections.is_empty());
                        let repair_lbl = if self.drm_repair_running {
                            "修复中..."
                        } else {
                            "一键修复"
                        };
                        let mut dx = cx + cw - 18.0;
                        for (lbl, bw, acc, act) in [
                            ("项目主页", 72.0f32, None, UiAction::OpenDrmFixRepo),
                            ("重新检测", 72.0, None, UiAction::CheckDrmHealth),
                            (
                                repair_lbl,
                                80.0,
                                if need_fix { Some(Theme::accent()) } else { None },
                                UiAction::RunDrmRepair,
                            ),
                        ] {
                            dx -= bw;
                            let br = RectF::new(dx, cy + 10.0, bw, 28.0);
                            self.draw_ipad_pill_btn(r, br, lbl, acc, false, Some(act));
                            dx -= 6.0;
                        }
                        Self::draw_ipad_divider(r, cx, cw, cy + 48.0);

                        let (sum_txt, sum_col) = if !self.drm_diag.checked {
                            ("正在检测 Anisette / ADI 设备身份与权限状态...", muted_56)
                        } else if !self.drm_diag.healthy {
                            (self.drm_diag.summary.as_str(), Theme::accent())
                        } else if !self.drm_diag.hklm_redirections.is_empty() {
                            (self.drm_diag.summary.as_str(), Theme::signal_amber())
                        } else {
                            (self.drm_diag.summary.as_str(), Theme::signal_green())
                        };
                        r.draw_text(
                            sum_txt,
                            RectF::new(cx + 18.0, cy + 56.0, cw - 36.0, 20.0),
                            12.2,
                            500,
                            sum_col,
                            TextAlign::Left,
                            true,
                            false,
                        );
                        let det_txt = if self.drm_diag.checked {
                            self.drm_diag.detail.as_str()
                        } else {
                            "支持无管理员权限快速检测，或一键备份并修复目录写入权限与第三方重定向"
                        };
                        r.draw_text(
                            det_txt,
                            RectF::new(cx + 18.0, cy + 77.0, cw - 36.0, 18.0),
                            11.4,
                            400,
                            muted_46,
                            TextAlign::Left,
                            true,
                            false,
                        );
                    }
                    y += sec_h;
                }

                // Apple Music Core Version & Command Table + Detailed Playback Mismatch Panel
                {
                    let compat_opt = self.amp_compat.clone();
                    let mismatch_cnt = self.recent_playback_mismatches.len();
                    let has_mismatches = mismatch_cnt > 0;
                    let has_extra_compat_note = compat_opt.as_ref().is_some_and(|rep| {
                        rep.installed
                            && !rep.is_outdated
                            && (!rep.profile_diff_notes.is_empty()
                                || (!rep.live_verified
                                    && rep
                                        .live_probe_note
                                        .as_deref()
                                        .is_some_and(|n| !n.trim().is_empty())))
                    });
                    let base_h: f32 = match &compat_opt {
                        None => 104.0,
                        Some(rep) if !rep.installed => 122.0,
                        Some(rep) if rep.is_outdated => 146.0,
                        Some(_) if has_extra_compat_note => 126.0,
                        Some(_) => 104.0,
                    };
                    let err_box_h: f32 = if mismatch_cnt > 1 { 184.0 } else { 162.0 };
                    let err_panel_h: f32 = if has_mismatches {
                        10.0 + 34.0 + err_box_h + 14.0
                    } else {
                        0.0
                    };
                    let card_h = base_h + err_panel_h;
                    let sec_h = 27.0 + card_h + 20.0;
                    if y + sec_h >= -60.0 && y <= view_h + 60.0 {
                        let cy = Self::draw_ipad_section_header(
                            r,
                            cx,
                            y,
                            cw,
                            "Apple Music 内核版本与命令表",
                        );
                        let card = RectF::new(cx, cy, cw, card_h);
                        Self::draw_ipad_card_box(r, card, false);
                        if has_mismatches {
                            r.stroke_rounded_rect(
                                card,
                                16.0,
                                Theme::accent().with_alpha(0.36),
                                1.0,
                            );
                        }

                        // Header row right-side action pills
                        let show_upgrade_btn = compat_opt
                            .as_ref()
                            .is_some_and(|rep| rep.is_outdated || !rep.installed);
                        let verify_lbl = if self.amp_compat_checking {
                            "检测中..."
                        } else {
                            "检测命令表"
                        };
                        let mut rx = cx + cw - 18.0;
                        let verify_w = 98.0f32;
                        rx -= verify_w;
                        let verify_rect = RectF::new(rx, cy + 10.0, verify_w, 28.0);
                        self.draw_ipad_pill_btn(
                            r,
                            verify_rect,
                            verify_lbl,
                            None,
                            false,
                            if self.amp_compat_checking {
                                None
                            } else {
                                Some(UiAction::VerifyAmpCommandTable)
                            },
                        );
                        if show_upgrade_btn {
                            let upg_lbl =
                                if compat_opt.as_ref().is_some_and(|rep| !rep.installed) {
                                    "安装 Apple Music"
                                } else {
                                    "升级 Apple Music"
                                };
                            let upg_w = 136.0f32;
                            rx -= 6.0 + upg_w;
                            let upg_rect = RectF::new(rx, cy + 10.0, upg_w, 28.0);
                            // High-contrast warm amber-orange accent (>= 4.7:1 with white 600pt label)
                            self.draw_ipad_pill_btn(
                                r,
                                upg_rect,
                                upg_lbl,
                                Some(Color::rgb(188, 86, 6)),
                                false,
                                Some(UiAction::OpenAppleMusicStore),
                            );
                        }
                        let title_w = (rx - (cx + 18.0) - 10.0).max(140.0);
                        r.draw_text(
                            "AMPLibraryAgent 版本与控制指令映射",
                            RectF::new(cx + 18.0, cy, title_w, 48.0),
                            14.0,
                            500,
                            Theme::text_primary(),
                            TextAlign::Left,
                            true,
                            false,
                        );
                        Self::draw_ipad_divider(r, cx, cw, cy + 48.0);

                        // Status & Command Summary body
                        match &compat_opt {
                            None => {
                                r.draw_text(
                                    "正在检测本机 Apple Music 版本与命令表...",
                                    RectF::new(cx + 18.0, cy + 56.0, cw - 36.0, 20.0),
                                    12.2,
                                    500,
                                    muted_56,
                                    TextAlign::Left,
                                    true,
                                    false,
                                );
                                r.draw_text(
                                    "启动时自动静态解析 AMPLibraryAgent 命令表，支持 1.1792+ 与旧版自动兼容",
                                    RectF::new(cx + 18.0, cy + 78.0, cw - 36.0, 18.0),
                                    11.4,
                                    400,
                                    muted_46,
                                    TextAlign::Left,
                                    true,
                                    false,
                                );
                            }
                            Some(rep) if !rep.installed => {
                                r.draw_text(
                                    "未检测到微软商店版 Apple Music 客户端",
                                    RectF::new(cx + 18.0, cy + 56.0, cw - 36.0, 20.0),
                                    12.4,
                                    600,
                                    Theme::signal_amber(),
                                    TextAlign::Left,
                                    true,
                                    false,
                                );
                                r.draw_text(
                                    "原生 Apple Music 后端依赖微软商店版客户端（建议安装 1.1792+ 最新版）；也可点击上方「安装 Apple Music」前往商店安装，或切换为 Apple Music 网页后端。",
                                    RectF::new(cx + 18.0, cy + 78.0, cw - 36.0, 36.0),
                                    11.5,
                                    400,
                                    muted_62,
                                    TextAlign::Left,
                                    false,
                                    true,
                                );
                            }
                            Some(rep) if rep.is_outdated => {
                                let top_line = format!(
                                    "{} · 已切换旧版兼容模式（建议升级至 1.1792+）",
                                    rep.version_display()
                                );
                                r.draw_text(
                                    &top_line,
                                    RectF::new(cx + 18.0, cy + 56.0, cw - 36.0, 20.0),
                                    12.4,
                                    600,
                                    Theme::signal_amber(),
                                    TextAlign::Left,
                                    true,
                                    false,
                                );
                                r.draw_text(
                                    "检测到旧版 Apple Music，已自动切换旧版兼容模式；旧版 AMPLibraryAgent 调试与维护成本较高，建议通过微软商店升级至 1.1792+。",
                                    RectF::new(cx + 18.0, cy + 78.0, cw - 36.0, 36.0),
                                    11.5,
                                    400,
                                    muted_62,
                                    TextAlign::Left,
                                    false,
                                    true,
                                );
                                let cmd_line = format!(
                                    "{} · {}",
                                    Self::format_compat_source(rep),
                                    rep.core_cmd_summary()
                                );
                                r.draw_text(
                                    &cmd_line,
                                    RectF::new(cx + 18.0, cy + 118.0, cw - 36.0, 18.0),
                                    11.2,
                                    400,
                                    muted_46,
                                    TextAlign::Left,
                                    true,
                                    false,
                                );
                            }
                            Some(rep) => {
                                let status_line = format!(
                                    "{} · {} · {}",
                                    rep.version_display(),
                                    Self::format_compat_profile(rep.profile_id),
                                    Self::format_compat_source(rep)
                                );
                                r.draw_text(
                                    &status_line,
                                    RectF::new(cx + 18.0, cy + 56.0, cw - 36.0, 20.0),
                                    12.3,
                                    500,
                                    Theme::signal_green(),
                                    TextAlign::Left,
                                    true,
                                    false,
                                );
                                let cmd_line = if rep.live_verified {
                                    format!("{} · 运行时探针已校验", rep.core_cmd_summary())
                                } else {
                                    rep.core_cmd_summary()
                                };
                                r.draw_text(
                                    &cmd_line,
                                    RectF::new(cx + 18.0, cy + 78.0, cw - 36.0, 18.0),
                                    11.4,
                                    400,
                                    muted_50,
                                    TextAlign::Left,
                                    true,
                                    false,
                                );
                                if !rep.profile_diff_notes.is_empty() {
                                    r.draw_text(
                                        "命令表与内置版本记录存在差异，已优先采用静态解析结果（点击「检测命令表」导出明细）",
                                        RectF::new(cx + 18.0, cy + 99.0, cw - 36.0, 18.0),
                                        11.2,
                                        500,
                                        Theme::signal_amber(),
                                        TextAlign::Left,
                                        true,
                                        false,
                                    );
                                } else if !rep.live_verified {
                                    if let Some(note) = rep
                                        .live_probe_note
                                        .as_deref()
                                        .filter(|n| !n.trim().is_empty())
                                    {
                                        r.draw_text(
                                            note,
                                            RectF::new(cx + 18.0, cy + 99.0, cw - 36.0, 18.0),
                                            11.2,
                                            400,
                                            muted_46,
                                            TextAlign::Left,
                                            true,
                                            false,
                                        );
                                    }
                                }
                            }
                        }

                        // Detailed Playback Mismatch Error Panel (attached inside card whenever mismatches exist)
                        if let Some(latest) = self.recent_playback_mismatches.last().cloned() {
                            let div_y = cy + base_h;
                            Self::draw_ipad_divider(r, cx, cw, div_y);
                            let py = div_y + 10.0;

                            let mut ex = cx + cw - 18.0;
                            let clr_w = 100.0f32;
                            ex -= clr_w;
                            self.draw_ipad_pill_btn(
                                r,
                                RectF::new(ex, py, clr_w, 26.0),
                                "清除错误提示",
                                None,
                                true,
                                Some(UiAction::ClearPlaybackMismatchErrors),
                            );
                            let log_w = 118.0f32;
                            ex -= 6.0 + log_w;
                            self.draw_ipad_pill_btn(
                                r,
                                RectF::new(ex, py, log_w, 26.0),
                                "打开日志目录",
                                None,
                                false,
                                Some(UiAction::OpenLogsFolder),
                            );

                            // Error sub-header with crisp red indicator dot
                            r.fill_circle(cx + 23.0, py + 13.0, 4.2, Theme::accent());
                            let total_cnt =
                                mismatch_cnt.max(self.playback_mismatch_unread_count as usize);
                            let hdr_txt = format!(
                                "播放异常详情 ({} 条 · {})",
                                total_cnt, latest.timestamp_display
                            );
                            r.draw_text(
                                &hdr_txt,
                                RectF::new(
                                    cx + 34.0,
                                    py,
                                    (ex - (cx + 34.0) - 8.0).max(120.0),
                                    26.0,
                                ),
                                12.8,
                                600,
                                if is_light {
                                    Color::rgb(200, 20, 44)
                                } else {
                                    Color::rgb(255, 105, 97)
                                },
                                TextAlign::Left,
                                true,
                                false,
                            );

                            let box_rect = RectF::new(cx + 18.0, py + 34.0, cw - 36.0, err_box_h);
                            r.fill_rounded_rect(box_rect, 10.0, Theme::accent().with_alpha(0.085));
                            r.stroke_rounded_rect(
                                box_rect,
                                10.0,
                                Theme::accent().with_alpha(0.26),
                                1.0,
                            );

                            let ix = box_rect.x + 12.0;
                            let iw = (box_rect.w - 24.0).max(120.0);
                            let mut iy = box_rect.y + 10.0;

                            let cmd_txt = if latest.err_code != 0 {
                                format!(
                                    "发送指令：{} (ID {}) · 返回错误码：{}",
                                    latest.command_name, latest.command_id, latest.err_code
                                )
                            } else {
                                format!(
                                    "发送指令：{} (ID {})",
                                    latest.command_name, latest.command_id
                                )
                            };
                            r.draw_text(
                                &cmd_txt,
                                RectF::new(ix, iy, iw, 18.0),
                                11.6,
                                500,
                                Theme::text_primary(),
                                TextAlign::Left,
                                true,
                                false,
                            );
                            iy += 20.0;

                            let exp_txt = format!(
                                "预期曲目：{}",
                                Self::format_track_id_pair(
                                    &latest.expected_title,
                                    &latest.expected_adam_id
                                )
                            );
                            r.draw_text(
                                &exp_txt,
                                RectF::new(ix, iy, iw, 18.0),
                                11.4,
                                400,
                                Theme::ink(0.78),
                                TextAlign::Left,
                                true,
                                false,
                            );
                            iy += 20.0;

                            let act_txt = format!(
                                "实际播放：{}",
                                Self::format_track_id_pair(
                                    &latest.actual_title,
                                    &latest.actual_adam_id
                                )
                            );
                            r.draw_text(
                                &act_txt,
                                RectF::new(ix, iy, iw, 18.0),
                                11.4,
                                400,
                                Theme::ink(0.78),
                                TextAlign::Left,
                                true,
                                false,
                            );
                            iy += 22.0;

                            if !latest.summary.trim().is_empty() {
                                r.draw_text(
                                    &latest.summary,
                                    RectF::new(ix, iy, iw, 30.0),
                                    11.8,
                                    500,
                                    if is_light {
                                        Color::rgb(184, 24, 46)
                                    } else {
                                        Color::rgb(255, 168, 162)
                                    },
                                    TextAlign::Left,
                                    false,
                                    true,
                                );
                            }
                            iy += 32.0;

                            if !latest.detail.trim().is_empty() {
                                r.draw_text(
                                    &latest.detail,
                                    RectF::new(ix, iy, iw, 46.0),
                                    11.1,
                                    400,
                                    muted_56,
                                    TextAlign::Left,
                                    false,
                                    true,
                                );
                            }
                            iy += 48.0;

                            if mismatch_cnt > 1 {
                                let hist_txt = format!(
                                    "会话内已记录最近 {} 条异常，完整诊断上下文均已写入 amlight.log",
                                    mismatch_cnt
                                );
                                r.draw_text(
                                    &hist_txt,
                                    RectF::new(ix, iy, iw, 18.0),
                                    10.8,
                                    400,
                                    muted_46,
                                    TextAlign::Left,
                                    true,
                                    false,
                                );
                            }
                        }
                    }
                    y += sec_h;
                }
            }
        }

        // Dedicated hook for Custom Audio Sources (slotted cleanly during swarm merge)
        y = self.draw_settings_custom_sources_hook(r, cx, y, cw, view_h);

        if active_be != PlaybackBackend::Local {
            y = self.draw_local_nas_and_lyrics_settings_section(r, cx, y, sec1_base_y, cw, view_h);
        }

        y
    }

    fn draw_settings_subpage_audio(
        &mut self,
        r: &mut D2DRenderer,
        cx: f32,
        mut y: f32,
        cw: f32,
        view_h: f32,
    ) -> f32 {
        let is_light = Theme::is_light();
        let muted_46 = if is_light {
            Theme::text_muted()
        } else {
            Color::rgba(255, 255, 255, 0.46)
        };
        let active_be = self.settings.playback_backend;

        // --------------------------------------------------------------------
        // Section 3: 音频 (Authentic iPadOS Settings -> Music Audio Group)
        // --------------------------------------------------------------------
        {
            let show_am_exclusive = active_be == PlaybackBackend::AppleMusicNative;
            let exclusive_rows_h = if show_am_exclusive {
                54.0 + if self.settings.am_exclusive_enabled {
                    54.0 + 52.0
                } else {
                    0.0
                }
            } else {
                0.0
            };
            let global_hotkey_rows_h = if self.settings_window_view {
                0.0
            } else if self.settings.global_hotkeys_enabled {
                228.0
            } else {
                54.0
            };
            // Full bit-perfect status under its toggle row, wrapped so error guidance and the
            // end-of-track summary are never cut off.
            let bitperfect_status = if self.settings.local_bitperfect_enabled {
                let s = crate::native_player::bitperfect_status_text();
                if s.is_empty() {
                    "等待播放无损音轨".to_string()
                } else {
                    s
                }
            } else {
                String::new()
            };
            let bitperfect_detail_h = if bitperfect_status.is_empty() {
                0.0
            } else {
                r.measure_wrapped_text_height(&bitperfect_status, (cw - 36.0).max(80.0), 11.6, 400)
                    .ceil()
                    + 12.0
            };
            let bitperfect_row_h = 54.0 + bitperfect_detail_h;
            let card_h = 52.0
                + 48.0
                + 54.0
                + exclusive_rows_h
                + bitperfect_row_h
                + 48.0
                + 48.0
                + 48.0
                + global_hotkey_rows_h;
            let foot_h = 32.0f32;
            let sec_h = 27.0 + card_h + 6.0 + foot_h + 14.0;
            if y + sec_h >= -60.0 && y <= view_h + 60.0 {
                let cy = Self::draw_ipad_section_header(r, cx, y, cw, "音频");
                let card = RectF::new(cx, cy, cw, card_h);
                Self::draw_ipad_card_box(r, card, false);
                let mut ry = cy;

                // Row 1: Streaming Quality 3-segment control
                r.draw_text(
                    "音频质量",
                    RectF::new(cx + 18.0, ry, 132.0, 52.0),
                    14.5,
                    400,
                    Theme::text_primary(),
                    TextAlign::Left,
                    true,
                    false,
                );
                let q_seg_w = (cw - 170.0).min(380.0).max(240.0);
                let q_items = [
                    (
                        "Hi-Res 24/192",
                        self.audio_prefs.lossless_enabled
                            && self.audio_prefs.streaming_audio_quality == 20,
                        UiAction::SetStreamingQuality {
                            lossless: true,
                            quality: 20,
                        },
                    ),
                    (
                        "无损 24/48",
                        self.audio_prefs.lossless_enabled
                            && self.audio_prefs.streaming_audio_quality == 15,
                        UiAction::SetStreamingQuality {
                            lossless: true,
                            quality: 15,
                        },
                    ),
                    (
                        "高质量 AAC",
                        !self.audio_prefs.lossless_enabled,
                        UiAction::SetStreamingQuality {
                            lossless: false,
                            quality: 10,
                        },
                    ),
                ];
                self.draw_ipad_segmented(
                    r,
                    RectF::new(cx + cw - 18.0 - q_seg_w, ry + 10.0, q_seg_w, 32.0),
                    q_items,
                    11.8,
                    false,
                );
                ry += 52.0;
                Self::draw_ipad_divider(r, cx, cw, ry);

                // Row 2: Output Audio Device value row + floating Popover trigger (never cycles on click!)
                let dev_row_rect = RectF::new(cx, ry, cw, 48.0);
                self.output_device_popover_anchor = dev_row_rect;
                let dev_disp = self.output_device_row_display_value();
                self.draw_ipad_value_row(
                    r,
                    dev_row_rect,
                    "音频输出设备",
                    &dev_disp,
                    Some(if self.show_output_device_popover {
                        SfIcon::ChevronDown
                    } else {
                        SfIcon::ChevronRight
                    }),
                    Some(UiAction::ToggleOutputDevicePopover),
                );
                ry += 48.0;
                Self::draw_ipad_divider(r, cx, cw, ry);

                // Row 3: Playback Mode (`内置播放服务` / `Apple Music 应用`) + optional session release
                r.draw_text(
                    "播放方式",
                    RectF::new(cx + 18.0, ry + 7.0, 120.0, 20.0),
                    14.2,
                    400,
                    Theme::text_primary(),
                    TextAlign::Left,
                    true,
                    false,
                );
                let svc_sub = if self.agent_status.connected {
                    "内置服务已连接"
                } else {
                    "按需自动连接"
                };
                r.draw_text(
                    svc_sub,
                    RectF::new(cx + 18.0, ry + 28.0, 112.0, 18.0),
                    11.6,
                    400,
                    muted_46,
                    TextAlign::Left,
                    true,
                    false,
                );
                if self.agent_status.connected {
                    let rel_btn = RectF::new(cx + 128.0, ry + 24.0, 68.0, 22.0);
                    self.draw_ipad_pill_btn(
                        r,
                        rel_btn,
                        "释放会话",
                        None,
                        false,
                        Some(UiAction::DisconnectBuiltinService),
                    );
                }
                let mode_w = 264.0f32.min(cw - 210.0).max(204.0);
                self.draw_ipad_segmented_icons(
                    r,
                    RectF::new(cx + cw - 18.0 - mode_w, ry + 10.0, mode_w, 34.0),
                    [
                        (
                            Some(SfIcon::Speaker),
                            "内置播放服务",
                            self.settings.use_builtin_service,
                            UiAction::SetUseBuiltinService(true),
                        ),
                        (
                            Some(SfIcon::MusicNote),
                            "Apple Music 应用",
                            !self.settings.use_builtin_service,
                            UiAction::SetUseBuiltinService(false),
                        ),
                    ],
                    11.8,
                    false,
                );
                ry += 54.0;
                Self::draw_ipad_divider(r, cx, cw, ry);

                // Optional AMExclusive WASAPI Exclusive (SRC Bypass) rows for Apple Music Native
                if show_am_exclusive {
                    let (ex_sub, _) = self.am_exclusive_status_summary();
                    self.draw_ipad_toggle_row(
                        r,
                        RectF::new(cx, ry, cw, 54.0),
                        SettingsToggleId::AudioAmExclusive,
                        "WASAPI 独占输出 (绕过 SRC)",
                        &ex_sub,
                        self.settings.am_exclusive_enabled,
                        UiAction::ToggleAmExclusiveMode,
                    );
                    ry += 54.0;
                    Self::draw_ipad_divider(r, cx, cw, ry);

                    if self.settings.am_exclusive_enabled {
                        self.draw_ipad_toggle_row(
                            r,
                            RectF::new(cx, ry, cw, 54.0),
                            SettingsToggleId::AudioAmExclusiveResample,
                            "允许兼容转换",
                            "设备不支持原始采样率或位深时自动回退至兼容独占格式",
                            self.settings.am_exclusive_allow_resampling,
                            UiAction::ToggleAmExclusiveAllowResampling,
                        );
                        ry += 54.0;
                        Self::draw_ipad_divider(r, cx, cw, ry);

                        r.draw_text(
                            "独占硬件缓冲区",
                            RectF::new(cx + 18.0, ry, 148.0, 52.0),
                            14.2,
                            400,
                            Theme::text_primary(),
                            TextAlign::Left,
                            true,
                            false,
                        );
                        let buf_w = (cw - 186.0).clamp(210.0, 310.0);
                        let cur_buf = self.settings.am_exclusive_hardware_buffer_ms;
                        self.draw_ipad_segmented(
                            r,
                            RectF::new(cx + cw - 18.0 - buf_w, ry + 10.0, buf_w, 32.0),
                            [
                                ("10ms", cur_buf == 10, UiAction::SetAmExclusiveHardwareBufferMs(10)),
                                ("20ms", cur_buf == 20, UiAction::SetAmExclusiveHardwareBufferMs(20)),
                                ("30ms", cur_buf == 30, UiAction::SetAmExclusiveHardwareBufferMs(30)),
                                ("50ms", cur_buf == 50, UiAction::SetAmExclusiveHardwareBufferMs(50)),
                            ],
                            11.8,
                            true,
                        );
                        ry += 52.0;
                        Self::draw_ipad_divider(r, cx, cw, ry);
                    }
                }

                // Bit-perfect lossless output for the native player (local, NAS, online lossless)
                {
                    self.draw_ipad_toggle_row(
                        r,
                        RectF::new(cx, ry, cw, 54.0),
                        SettingsToggleId::AudioLocalBitPerfect,
                        "无损直通",
                        "无损音轨不经系统混音、重采样和音效处理，以原始数据送往设备",
                        self.settings.local_bitperfect_enabled,
                        UiAction::ToggleLocalBitPerfect,
                    );
                    if bitperfect_detail_h > 0.0 {
                        r.draw_text(
                            &bitperfect_status,
                            RectF::new(cx + 18.0, ry + 50.0, (cw - 36.0).max(80.0), bitperfect_detail_h - 6.0),
                            11.6,
                            400,
                            Theme::text_primary(),
                            TextAlign::Left,
                            false,
                            true,
                        );
                    }
                    ry += bitperfect_row_h;
                    Self::draw_ipad_divider(r, cx, cw, ry);
                }

                // Row 4: Sound Check toggle
                self.draw_ipad_toggle_row(
                    r,
                    RectF::new(cx, ry, cw, 48.0),
                    SettingsToggleId::AudioSoundCheck,
                    "音量平衡",
                    "",
                    self.audio_prefs.sound_check_enabled,
                    UiAction::ToggleSoundCheck,
                );
                ry += 48.0;
                Self::draw_ipad_divider(r, cx, cw, ry);

                // Row 5: Crossfade toggle
                self.draw_ipad_toggle_row(
                    r,
                    RectF::new(cx, ry, cw, 48.0),
                    SettingsToggleId::AudioCrossfade,
                    "歌曲交叉渐入渐出",
                    "",
                    self.audio_prefs.crossfade_songs_enabled,
                    UiAction::ToggleCrossfade,
                );
                ry += 48.0;
                Self::draw_ipad_divider(r, cx, cw, ry);

                // Row 6: Windows SMTC Publishing toggle
                self.draw_ipad_toggle_row(
                    r,
                    RectF::new(cx, ry, cw, 48.0),
                    SettingsToggleId::AudioSmtcPublish,
                    "系统媒体控制发布 (SMTC)",
                    "",
                    self.settings.smtc_publish_enabled,
                    UiAction::ToggleSmtcPublish,
                );
                ry += 48.0;
                Self::draw_ipad_divider(r, cx, cw, ry);

                if !self.settings_window_view {
                    ry = self.draw_hotkeys(r, cx, ry, cw);
                }
                debug_assert!((ry - (cy + card_h)).abs() < 0.01);

                Self::draw_ipad_section_footer(
                    r,
                    cx,
                    cy + card_h,
                    cw,
                    "更改音频质量后将在下一首播放或重新缓冲时生效；开启 SMTC 发布可联动系统媒体卡片、耳机播控与 Lyricify 等外部歌词工具。",
                    foot_h,
                );
            }
            y += sec_h;
        }

        // Spatial Audio & Binaural HRTF progressive disclosure belongs inside Audio sub-page
        y = self.draw_settings_spatial_audio_disclosure(r, cx, y, cw, view_h);
        y
    }

    fn draw_settings_subpage_appearance(
        &mut self,
        r: &mut D2DRenderer,
        cx: f32,
        mut y: f32,
        cw: f32,
        view_h: f32,
    ) -> f32 {
        let is_light = Theme::is_light();
        let ios_blue = if is_light {
            Color::rgb(0, 113, 227)
        } else {
            Color::rgb(10, 132, 255)
        };
        let muted_56 = if is_light {
            Theme::text_secondary()
        } else {
            Color::rgba(255, 255, 255, 0.56)
        };
        let muted_50 = if is_light {
            Theme::text_secondary()
        } else {
            Color::rgba(255, 255, 255, 0.50)
        };
        let muted_62 = if is_light {
            Theme::text_secondary()
        } else {
            Color::rgba(255, 255, 255, 0.62)
        };

        // --------------------------------------------------------------------
        // Section 4: 外观与显示 (Theme Mode, Language, Surface Style, 4-Slot Custom Theme, Custom Gradient/Media Bg, Close Action + 高级显示与动效)
        // --------------------------------------------------------------------
        {
            let adv_open = self
                .settings_nav
                .is_disclosure_open(settings_nav::SettingsDisclosureSection::AppearanceAdvanced);
            let surface_style = self.surface_style();
            let show_glass_tuning = surface_style == UiSurfaceStyle::LiquidGlass;
            let frosted_opacity_h = Self::settings_frosted_opacity_hook_height(surface_style);
            let discovered_theme_plugins: Vec<(String, String)> = self
                .plugins_ui
                .plugins
                .iter()
                .filter(|p| crate::plugins::theme_and_presets::is_loadable_theme_plugin(p))
                .map(|p| (p.id.clone(), p.name.clone()))
                .collect();
            let theme_pack_hints = if self.settings.active_theme_pack_id.is_some() {
                crate::plugins::theme_and_presets::check_palettes_contrast(
                    &self.settings.custom_theme_dark,
                    &self.settings.custom_theme_light,
                )
            } else {
                Vec::new()
            };
            let theme_pack_h = 54.0f32
                + if discovered_theme_plugins.is_empty() {
                    0.0
                } else {
                    34.0
                }
                + if theme_pack_hints.is_empty() {
                    0.0
                } else {
                    34.0
                };
            let custom_theme_h = 74.0
                + theme_pack_h
                + 48.0
                + Self::theme_color_block_height(false, self.accent_rgb_expanded);
            let show_glass_tint_alpha =
                show_glass_tuning && self.settings.liquid_glass_tint_rgb.is_some();
            let glass_tint_h = if show_glass_tuning {
                Self::theme_color_block_height(show_glass_tint_alpha, self.glass_tint_rgb_expanded)
            } else {
                0.0
            };
            let glass_tuning_h = if show_glass_tuning {
                52.0 + 62.0 + 62.0
            } else {
                0.0
            };
            let custom_bg_detail_h = match self.settings.custom_bg_mode {
                CustomBgMode::Default => 0.0,
                CustomBgMode::SolidColor => {
                    if self.settings.custom_bg_gradient_enabled {
                        48.0 + 52.0 + 76.0 + 126.0 + 94.0 + 60.0
                    } else {
                        48.0 + 76.0 + 126.0 + 60.0
                    }
                }
                CustomBgMode::CustomMedia => 76.0 + 60.0 + 60.0,
            };
            let custom_bg_h = 52.0 + custom_bg_detail_h;
            let adv_expanded_h = if adv_open {
                glass_tuning_h + 48.0 + 82.0
            } else {
                0.0
            };
            let card_h = 56.0
                + if self.settings_window_view { 0.0 } else { 54.0 }
                + custom_theme_h
                + 56.0
                + frosted_opacity_h
                + glass_tint_h
                + custom_bg_h
                + if self.settings_window_view { 0.0 } else { 52.0 }
                + 48.0
                + adv_expanded_h;
            let foot_h = 34.0f32;
            let sec_h = 27.0 + card_h + 6.0 + foot_h + 14.0;
            if y + sec_h >= -60.0 && y <= view_h + 60.0 {
                let cy = Self::draw_ipad_section_header(r, cx, y, cw, "外观与显示");
                let card = RectF::new(cx, cy, cw, card_h);
                Self::draw_ipad_card_box(r, card, false);
                let mut py = cy;
                let top_guard = self.settings_top_guard_y();

                // Row 0: Appearance Mode (`外观模式`: 浅色 / 跟随系统 / 深色) with Reference Image 1 pill icons
                r.draw_text(
                    "外观模式",
                    RectF::new(cx + 18.0, py, 148.0, 56.0),
                    14.2,
                    400,
                    Theme::text_primary(),
                    TextAlign::Left,
                    true,
                    false,
                );
                let theme_seg_w = (cw - 178.0).clamp(248.0, 356.0);
                self.draw_ipad_segmented_icons(
                    r,
                    RectF::new(cx + cw - 18.0 - theme_seg_w, py + 10.0, theme_seg_w, 36.0),
                    [
                        (
                            Some(SfIcon::Sun),
                            "浅色",
                            self.settings.theme_mode == AppThemeMode::Light,
                            UiAction::SetThemeMode(AppThemeMode::Light),
                        ),
                        (
                            Some(SfIcon::Monitor),
                            "跟随系统",
                            self.settings.theme_mode == AppThemeMode::System,
                            UiAction::SetThemeMode(AppThemeMode::System),
                        ),
                        (
                            Some(SfIcon::Moon),
                            "深色",
                            self.settings.theme_mode == AppThemeMode::Dark,
                            UiAction::SetThemeMode(AppThemeMode::Dark),
                        ),
                    ],
                    12.2,
                    false,
                );
                py += 56.0;
                Self::draw_ipad_divider(r, cx, cw, py);

                // Row 0b: Interface Language (`界面语言` 6-segment pill bar)
                if !self.settings_window_view {
                    let lbl_w = 104.0f32;
                    r.draw_text(
                        "界面语言",
                        RectF::new(cx + 18.0, py, lbl_w, 54.0),
                        14.2,
                        400,
                        Theme::text_primary(),
                        TextAlign::Left,
                        true,
                        false,
                    );
                    let lang_items: [(&str, bool, UiAction); 6] = std::array::from_fn(|i| {
                        let lang = AppLanguage::ALL[i];
                        (
                            lang.autonym(),
                            self.settings.language == lang,
                            UiAction::SetAppLanguage(lang),
                        )
                    });
                    let lang_seg_x = cx + 18.0 + lbl_w + 8.0;
                    let lang_seg_w = (cx + cw - 18.0 - lang_seg_x).max(260.0);
                    self.draw_ipad_segmented(
                        r,
                        RectF::new(lang_seg_x, py + 10.0, lang_seg_w, 34.0),
                        lang_items,
                        11.8,
                        false,
                    );
                    py += 54.0;
                    Self::draw_ipad_divider(r, cx, cw, py);
                }

                // Row 1a: Curated 1-Click Theme Presets (`主题预设`: 6 presets + 1-click Reset) — 74px
                let active_pal = *self.settings.theme_palette(is_light);
                r.draw_text(
                    "主题预设",
                    RectF::new(cx + 18.0, py + 8.0, 160.0, 22.0),
                    14.2,
                    400,
                    Theme::text_primary(),
                    TextAlign::Left,
                    true,
                    false,
                );
                if !active_pal.is_empty() {
                    let rst_w = 72.0f32;
                    let rst_r = RectF::new(cx + cw - 18.0 - rst_w, py + 7.0, rst_w, 24.0);
                    let hov = self.mouse_pos.1 >= top_guard
                        && rst_r.contains(self.mouse_pos.0, self.mouse_pos.1);
                    r.fill_rounded_rect(
                        rst_r,
                        12.0,
                        if hov {
                            Theme::control_fill_hover()
                        } else {
                            Theme::control_fill()
                        },
                    );
                    r.stroke_rounded_rect(rst_r, 12.0, Theme::control_border(), 1.0);
                    r.draw_text(
                        "重置主题",
                        rst_r,
                        11.4,
                        500,
                        Theme::text_secondary(),
                        TextAlign::Center,
                        true,
                        false,
                    );
                    self.hit_regions.push(HitRegion {
                        rect: rst_r,
                        action: UiAction::ResetCustomTheme,
                    });
                }
                let preset_gap = 8.0f32;
                let preset_count = THEME_PRESETS.len() as f32;
                let preset_w = ((cw - 36.0 - preset_gap * (preset_count - 1.0)) / preset_count).max(58.0);
                let preset_y = py + 36.0;
                for (idx, preset) in THEME_PRESETS.iter().enumerate() {
                    let pr = RectF::new(
                        cx + 18.0 + (idx as f32) * (preset_w + preset_gap),
                        preset_y,
                        preset_w,
                        28.0,
                    );
                    let pal_p = preset.palette_for(is_light);
                    let active = active_pal == pal_p;
                    let hov = self.mouse_pos.1 >= top_guard
                        && pr.contains(self.mouse_pos.0, self.mouse_pos.1);
                    r.fill_rounded_rect(
                        pr,
                        9.0,
                        if active {
                            Theme::accent_soft()
                        } else if hov {
                            Theme::control_fill_hover()
                        } else {
                            Theme::control_fill()
                        },
                    );
                    r.stroke_rounded_rect(
                        pr,
                        9.0,
                        if active {
                            Theme::accent().with_alpha(0.65)
                        } else {
                            Theme::control_border()
                        },
                        if active { 1.2 } else { 1.0 },
                    );
                    let dot_rgb = pal_p.effective_rgb(ThemeColorRole::Accent, is_light);
                    let dot_bg = pal_p.effective_rgb(ThemeColorRole::Canvas, is_light);
                    let dot_cx = pr.x + 12.5;
                    let dot_cy = pr.center_y();
                    r.fill_circle(dot_cx, dot_cy, 6.2, Color::rgb(dot_bg[0], dot_bg[1], dot_bg[2]));
                    r.fill_circle(dot_cx + 3.2, dot_cy, 4.4, Color::rgb(dot_rgb[0], dot_rgb[1], dot_rgb[2]));
                    r.draw_text(
                        preset.name,
                        RectF::new(pr.x + 21.0, pr.y, (pr.w - 24.0).max(24.0), pr.h),
                        11.6,
                        if active { 600 } else { 500 },
                        if active {
                            Theme::accent()
                        } else {
                            Theme::text_primary()
                        },
                        TextAlign::Center,
                        true,
                        false,
                    );
                    self.hit_regions.push(HitRegion {
                        rect: pr,
                        action: UiAction::ApplyThemePreset(idx),
                    });
                }
                py += 74.0;
                Self::draw_ipad_divider(r, cx, cw, py);

                // Row 1a+: Declarative `.amtheme.json` v2 import/export, discovered plugins & WCAG hint pill
                {
                    let btn_w = 138.0f32;
                    let btn_gap = 8.0f32;
                    let btns_w = btn_w * 2.0 + btn_gap;
                    let lbl_max_w = (cw - 36.0 - btns_w - 12.0).max(120.0);
                    if let Some(ref pack_name) = self.settings.active_theme_pack_name {
                        r.draw_text(
                            "主题包 (.amtheme.json)",
                            RectF::new(cx + 18.0, py + 8.0, lbl_max_w, 20.0),
                            14.2,
                            400,
                            Theme::text_primary(),
                            TextAlign::Left,
                            true,
                            false,
                        );
                        r.draw_text(
                            &format!("当前：{pack_name}"),
                            RectF::new(cx + 18.0, py + 29.0, lbl_max_w, 16.0),
                            11.4,
                            400,
                            Theme::text_secondary(),
                            TextAlign::Left,
                            true,
                            false,
                        );
                    } else {
                        r.draw_text(
                            "主题包 (.amtheme.json)",
                            RectF::new(cx + 18.0, py, lbl_max_w, 54.0),
                            14.2,
                            400,
                            Theme::text_primary(),
                            TextAlign::Left,
                            true,
                            false,
                        );
                    }
                    let export_r = RectF::new(cx + cw - 18.0 - btn_w, py + 13.0, btn_w, 28.0);
                    let import_r = RectF::new(export_r.x - btn_gap - btn_w, py + 13.0, btn_w, 28.0);
                    self.draw_ipad_pill_btn(
                        r,
                        import_r,
                        "导入 .amtheme.json",
                        None,
                        false,
                        Some(UiAction::ImportThemePackFile),
                    );
                    self.draw_ipad_pill_btn(
                        r,
                        export_r,
                        "导出 .amtheme.json",
                        None,
                        false,
                        Some(UiAction::ExportThemePackFile),
                    );
                    py += 54.0;

                    if !discovered_theme_plugins.is_empty() {
                        r.draw_text(
                            "已发现",
                            RectF::new(cx + 18.0, py + 2.0, 44.0, 24.0),
                            11.4,
                            500,
                            Theme::text_secondary(),
                            TextAlign::Left,
                            true,
                            false,
                        );
                        let mut chip_x = cx + 66.0;
                        let max_x = cx + cw - 18.0;
                        let accent_readable =
                            Theme::accent().contrast_ratio(Theme::bg_elevated()) >= 3.0;
                        for (pid, pname) in &discovered_theme_plugins {
                            let tw = r.measure_single_line_text_width(pname, 11.4, 550).ceil();
                            let chip_w = (tw + 24.0).clamp(58.0, 176.0);
                            if chip_x + chip_w > max_x {
                                break;
                            }
                            let cr = RectF::new(chip_x, py + 2.0, chip_w, 24.0);
                            let active =
                                self.settings.active_theme_pack_id.as_deref() == Some(pid.as_str());
                            let hov = self.mouse_pos.1 >= top_guard
                                && cr.contains(self.mouse_pos.0, self.mouse_pos.1);
                            r.fill_rounded_rect(
                                cr,
                                12.0,
                                if active {
                                    Theme::accent_soft()
                                } else if hov {
                                    Theme::control_fill_hover()
                                } else {
                                    Theme::control_fill()
                                },
                            );
                            r.stroke_rounded_rect(
                                cr,
                                12.0,
                                if active {
                                    Theme::accent().with_alpha(0.68)
                                } else {
                                    Theme::control_border()
                                },
                                if active { 1.2 } else { 1.0 },
                            );
                            r.draw_text(
                                pname,
                                cr.inset(8.0, 0.0),
                                11.4,
                                if active { 600 } else { 500 },
                                if active && accent_readable {
                                    Theme::accent()
                                } else {
                                    Theme::text_primary()
                                },
                                TextAlign::Center,
                                true,
                                false,
                            );
                            self.hit_regions.push(HitRegion {
                                rect: cr,
                                action: UiAction::ApplyDiscoveredThemePlugin(pid.clone()),
                            });
                            chip_x += chip_w + 8.0;
                        }
                        py += 34.0;
                    }

                    if !theme_pack_hints.is_empty() {
                        let amber = Theme::signal_amber();
                        let pill = RectF::new(cx + 18.0, py + 1.0, (cw - 36.0).max(120.0), 26.0);
                        r.fill_rounded_rect(
                            pill,
                            13.0,
                            amber.with_alpha(if is_light { 0.14 } else { 0.16 }),
                        );
                        r.stroke_rounded_rect(pill, 13.0, amber.with_alpha(0.55), 1.0);
                        r.fill_circle(pill.x + 12.0, pill.center_y(), 3.5, amber);
                        let hint_txt = format!(
                            "对比度提示 ({}) · {} · 已保留作者原色",
                            theme_pack_hints.len(),
                            theme_pack_hints[0].message
                        );
                        r.draw_text(
                            &hint_txt,
                            RectF::new(pill.x + 22.0, pill.y, (pill.w - 32.0).max(60.0), pill.h),
                            11.3,
                            500,
                            Theme::text_primary(),
                            TextAlign::Left,
                            true,
                            false,
                        );
                        py += 34.0;
                    }
                }
                Self::draw_ipad_divider(r, cx, cw, py);

                // Row 1b: 4-Slot Custom Theme Role Selector (`强调色 | 背景 | 表面 | 文字`) — 48px
                r.draw_text(
                    "自定义配色",
                    RectF::new(cx + 18.0, py, 148.0, 48.0),
                    14.2,
                    400,
                    Theme::text_primary(),
                    TextAlign::Left,
                    true,
                    false,
                );
                let role_seg_w = (cw - 184.0).clamp(240.0, 340.0);
                self.draw_ipad_segmented(
                    r,
                    RectF::new(cx + cw - 18.0 - role_seg_w, py + 8.0, role_seg_w, 32.0),
                    [
                        (
                            ThemeColorRole::Accent.label(),
                            self.active_theme_role == ThemeColorRole::Accent,
                            UiAction::SetActiveThemeRole(ThemeColorRole::Accent),
                        ),
                        (
                            ThemeColorRole::Canvas.label(),
                            self.active_theme_role == ThemeColorRole::Canvas,
                            UiAction::SetActiveThemeRole(ThemeColorRole::Canvas),
                        ),
                        (
                            ThemeColorRole::Surface.label(),
                            self.active_theme_role == ThemeColorRole::Surface,
                            UiAction::SetActiveThemeRole(ThemeColorRole::Surface),
                        ),
                        (
                            ThemeColorRole::Text.label(),
                            self.active_theme_role == ThemeColorRole::Text,
                            UiAction::SetActiveThemeRole(ThemeColorRole::Text),
                        ),
                    ],
                    11.8,
                    false,
                );
                py += 48.0;
                Self::draw_ipad_divider(r, cx, cw, py);

                // Row 1c: Active Theme Role Swatches + #RRGGBB + RGB Sliders + Reset
                let (role_title, role_swatches) = match self.active_theme_role {
                    ThemeColorRole::Accent => ("强调色", ACCENT_SWATCHES),
                    ThemeColorRole::Canvas => (
                        "主背景画布色",
                        if is_light {
                            CANVAS_SWATCHES_LIGHT
                        } else {
                            CANVAS_SWATCHES_DARK
                        },
                    ),
                    ThemeColorRole::Surface => (
                        "侧栏与卡片表面色",
                        if is_light {
                            SURFACE_SWATCHES_LIGHT
                        } else {
                            SURFACE_SWATCHES_DARK
                        },
                    ),
                    ThemeColorRole::Text => (
                        "主文字基色",
                        if is_light {
                            TEXT_SWATCHES_LIGHT
                        } else {
                            TEXT_SWATCHES_DARK
                        },
                    ),
                };
                py = self.draw_theme_color_picker_block(
                    r,
                    cx,
                    py,
                    cw,
                    ThemeColorTarget::from_role(self.active_theme_role),
                    role_title,
                    role_swatches,
                    false,
                    self.accent_rgb_expanded,
                );
                Self::draw_ipad_divider(r, cx, cw, py);

                // Row 2: Unified 3-Way Surface Style (`表面材质`: 液态玻璃 | 毛玻璃 | Solid) — 56px with Reference Image 1 pill icons
                r.draw_text(
                    "表面材质",
                    RectF::new(cx + 18.0, py, 148.0, 56.0),
                    14.2,
                    400,
                    Theme::text_primary(),
                    TextAlign::Left,
                    true,
                    false,
                );
                let surf_seg_w = (cw - 178.0).clamp(256.0, 368.0);
                self.draw_ipad_segmented_icons(
                    r,
                    RectF::new(cx + cw - 18.0 - surf_seg_w, py + 10.0, surf_seg_w, 36.0),
                    [
                        (
                            Some(SfIcon::SparklesOutline),
                            UiSurfaceStyle::LiquidGlass.label(),
                            surface_style == UiSurfaceStyle::LiquidGlass,
                            UiAction::SetUiSurfaceStyle(UiSurfaceStyle::LiquidGlass),
                        ),
                        (
                            Some(SfIcon::Layers),
                            UiSurfaceStyle::FrostedGlass.label(),
                            surface_style == UiSurfaceStyle::FrostedGlass,
                            UiAction::SetUiSurfaceStyle(UiSurfaceStyle::FrostedGlass),
                        ),
                        (
                            Some(SfIcon::SquareBox),
                            UiSurfaceStyle::Solid.label(),
                            surface_style == UiSurfaceStyle::Solid,
                            UiAction::SetUiSurfaceStyle(UiSurfaceStyle::Solid),
                        ),
                    ],
                    12.2,
                    false,
                );
                py += 56.0;
                Self::draw_ipad_divider(r, cx, cw, py);

                // Dedicated merge hook for FrostedGlass Opacity slider (`glass-motion`)
                py = self.draw_settings_frosted_opacity_hook(r, cx, py, cw, surface_style);

                if show_glass_tuning {
                    // Row 3: Custom Liquid Glass Base Tint (`液态玻璃底色`: Auto/presets + alpha + RGB + Reset)
                    py = self.draw_theme_color_picker_block(
                        r,
                        cx,
                        py,
                        cw,
                        ThemeColorTarget::GlassTint,
                        "液态玻璃底色",
                        GLASS_TINT_SWATCHES,
                        show_glass_tint_alpha,
                        self.glass_tint_rgb_expanded,
                    );
                    Self::draw_ipad_divider(r, cx, cw, py);
                }

                // Row 4: Custom Background Mode (`应用背景`: 默认深黑 / 纯色 / 渐变 / 图片与矢量)
                r.draw_text(
                    "应用背景",
                    RectF::new(cx + 18.0, py, 148.0, 52.0),
                    14.2,
                    400,
                    Theme::text_primary(),
                    TextAlign::Left,
                    true,
                    false,
                );
                let bg_seg_w = (cw - 184.0).clamp(236.0, 340.0);
                self.draw_ipad_segmented(
                    r,
                    RectF::new(cx + cw - 18.0 - bg_seg_w, py + 10.0, bg_seg_w, 32.0),
                    [
                        (
                            if is_light { "默认浅色" } else { "默认深黑" },
                            self.settings.custom_bg_mode == CustomBgMode::Default,
                            UiAction::SetCustomBgMode(CustomBgMode::Default),
                        ),
                        (
                            "纯色 / 渐变",
                            self.settings.custom_bg_mode == CustomBgMode::SolidColor,
                            UiAction::SetCustomBgMode(CustomBgMode::SolidColor),
                        ),
                        (
                            "图片 / 矢量",
                            self.settings.custom_bg_mode == CustomBgMode::CustomMedia,
                            UiAction::SetCustomBgMode(CustomBgMode::CustomMedia),
                        ),
                    ],
                    11.8,
                    false,
                );
                py += 52.0;
                Self::draw_ipad_divider(r, cx, cw, py);

                match self.settings.custom_bg_mode {
                    CustomBgMode::Default => {}
                    CustomBgMode::SolidColor => {
                        // Gradient toggle row (48px)
                        self.draw_ipad_toggle_row(
                            r,
                            RectF::new(cx, py, cw, 48.0),
                            SettingsToggleId::AppearanceCustomBgGradient,
                            "启用自定义渐变",
                            "",
                            self.settings.custom_bg_gradient_enabled,
                            UiAction::ToggleCustomBgGradient,
                        );
                        py += 48.0;
                        Self::draw_ipad_divider(r, cx, cw, py);

                        if self.settings.custom_bg_gradient_enabled {
                            // Stop selector (`起点色 | 中间色 | 终点色`) + Mid toggle pill (52px)
                            let has_mid = self.settings.custom_bg_gradient_mid_color.is_some();
                            let mid_btn_w = 78.0f32;
                            let mid_btn_r =
                                RectF::new(cx + cw - 18.0 - mid_btn_w, py + 11.0, mid_btn_w, 30.0);
                            let mid_hov = self.mouse_pos.1 >= top_guard
                                && mid_btn_r.contains(self.mouse_pos.0, self.mouse_pos.1);
                            r.fill_rounded_rect(
                                mid_btn_r,
                                9.0,
                                if has_mid {
                                    Theme::accent_soft()
                                } else if mid_hov {
                                    Theme::control_fill_hover()
                                } else {
                                    Theme::control_fill()
                                },
                            );
                            r.stroke_rounded_rect(
                                mid_btn_r,
                                9.0,
                                if has_mid {
                                    Theme::accent().with_alpha(0.50)
                                } else {
                                    Theme::control_border()
                                },
                                1.0,
                            );
                            r.draw_text(
                                if has_mid { "移除中间色" } else { "+ 中间色" },
                                mid_btn_r,
                                11.2,
                                500,
                                if has_mid {
                                    Theme::accent()
                                } else {
                                    Theme::text_secondary()
                                },
                                TextAlign::Center,
                                true,
                                false,
                            );
                            self.hit_regions.push(HitRegion {
                                rect: mid_btn_r,
                                action: UiAction::ToggleCustomBgGradientMid,
                            });

                            // Gradient preview bar + stop segmented selector
                            let prev_bar = RectF::new(cx + 18.0, py + 15.0, 64.0, 22.0);
                            let sc = Color::rgb(
                                self.settings.custom_bg_color[0],
                                self.settings.custom_bg_color[1],
                                self.settings.custom_bg_color[2],
                            );
                            let ec = Color::rgb(
                                self.settings.custom_bg_gradient_end_color[0],
                                self.settings.custom_bg_gradient_end_color[1],
                                self.settings.custom_bg_gradient_end_color[2],
                            );
                            if let Some([mr, mg, mb]) = self.settings.custom_bg_gradient_mid_color {
                                let mc = Color::rgb(mr, mg, mb);
                                let half_w = prev_bar.w * 0.5;
                                let left_clip = RectF::new(prev_bar.x, prev_bar.y, half_w + 0.5, prev_bar.h);
                                let right_clip = RectF::new(prev_bar.x + half_w, prev_bar.y, half_w + 0.5, prev_bar.h);
                                r.push_clip(left_clip);
                                r.fill_linear_gradient_rect(
                                    prev_bar,
                                    8.0,
                                    prev_bar.x,
                                    prev_bar.center_y(),
                                    prev_bar.x + half_w,
                                    prev_bar.center_y(),
                                    sc,
                                    mc,
                                );
                                r.pop_clip();
                                r.push_clip(right_clip);
                                r.fill_linear_gradient_rect(
                                    prev_bar,
                                    8.0,
                                    prev_bar.x + half_w,
                                    prev_bar.center_y(),
                                    prev_bar.right(),
                                    prev_bar.center_y(),
                                    mc,
                                    ec,
                                );
                                r.pop_clip();
                            } else {
                                r.fill_linear_gradient_rect(
                                    prev_bar,
                                    8.0,
                                    prev_bar.x,
                                    prev_bar.center_y(),
                                    prev_bar.right(),
                                    prev_bar.center_y(),
                                    sc,
                                    ec,
                                );
                            }
                            r.stroke_rounded_rect(prev_bar, 8.0, Theme::ink(0.24), 1.0);

                            let stop_seg_x = prev_bar.right() + 12.0;
                            let stop_seg_w = (mid_btn_r.x - 10.0 - stop_seg_x).clamp(160.0, 260.0);
                            self.draw_ipad_segmented(
                                r,
                                RectF::new(stop_seg_x, py + 10.0, stop_seg_w, 32.0),
                                [
                                    (
                                        CustomBgGradientStop::Start.label(),
                                        self.active_custom_bg_stop == CustomBgGradientStop::Start,
                                        UiAction::SetCustomBgGradientStop(
                                            CustomBgGradientStop::Start,
                                        ),
                                    ),
                                    (
                                        CustomBgGradientStop::Mid.label(),
                                        self.active_custom_bg_stop == CustomBgGradientStop::Mid,
                                        UiAction::SetCustomBgGradientStop(
                                            CustomBgGradientStop::Mid,
                                        ),
                                    ),
                                    (
                                        CustomBgGradientStop::End.label(),
                                        self.active_custom_bg_stop == CustomBgGradientStop::End,
                                        UiAction::SetCustomBgGradientStop(
                                            CustomBgGradientStop::End,
                                        ),
                                    ),
                                ],
                                11.4,
                                false,
                            );
                            py += 52.0;
                            Self::draw_ipad_divider(r, cx, cw, py);
                        }

                        let active_rgb = self.active_custom_bg_stop_rgb();
                        let [cr, cg, cb] = active_rgb;
                        let preview_col = Color::rgb(cr, cg, cb);
                        let hex_str = format!("#{cr:02X}{cg:02X}{cb:02X}");

                        // Swatches + live color preview pill & #RRGGBB readout (76px)
                        let swatch_hdr = if self.settings.custom_bg_gradient_enabled {
                            match self.active_custom_bg_stop {
                                CustomBgGradientStop::Start => "起点色预设与自定义",
                                CustomBgGradientStop::Mid => "中间色预设与自定义",
                                CustomBgGradientStop::End => "终点色预设与自定义",
                            }
                        } else {
                            "预设与自定义颜色"
                        };
                        r.draw_text(
                            swatch_hdr,
                            RectF::new(cx + 18.0, py + 9.0, 210.0, 22.0),
                            13.6,
                            500,
                            Theme::ink(0.86),
                            TextAlign::Left,
                            true,
                            false,
                        );
                        let pill_w = 104.0f32;
                        let pill_r = RectF::new(cx + cw - 18.0 - pill_w, py + 8.0, pill_w, 24.0);
                        r.fill_rounded_rect(pill_r, 12.0, Theme::control_fill());
                        r.stroke_rounded_rect(pill_r, 12.0, Theme::control_border(), 1.0);
                        r.fill_circle(pill_r.x + 13.0, pill_r.center_y(), 7.0, preview_col);
                        r.stroke_rounded_rect(
                            RectF::new(pill_r.x + 6.0, pill_r.center_y() - 7.0, 14.0, 14.0),
                            7.0,
                            Theme::ink(0.36),
                            1.0,
                        );
                        r.draw_mono_text(
                            &hex_str,
                            RectF::new(pill_r.x + 24.0, pill_r.y, pill_r.w - 30.0, pill_r.h),
                            11.5,
                            600,
                            Theme::text_primary(),
                            TextAlign::Center,
                            true,
                        );

                        let sw_sz = 26.0f32;
                        let sw_gap = 12.0f32;
                        let sw_y = py + 41.0;
                        let mut sx = cx + 18.0;
                        for (rgb, _name) in CUSTOM_BG_SWATCHES {
                            let sr = RectF::new(sx, sw_y, sw_sz, sw_sz);
                            let selected = active_rgb == rgb;
                            let hov = self.mouse_pos.1 >= top_guard
                                && sr.contains(self.mouse_pos.0, self.mouse_pos.1);
                            let col = Color::rgb(rgb[0], rgb[1], rgb[2]);
                            if selected {
                                r.fill_circle(
                                    sr.center_x(),
                                    sr.center_y(),
                                    sw_sz * 0.5 + 2.5,
                                    Theme::ink(0.88),
                                );
                                r.fill_circle(
                                    sr.center_x(),
                                    sr.center_y(),
                                    sw_sz * 0.5 + 0.5,
                                    Theme::card_surface(),
                                );
                            }
                            r.fill_circle(
                                sr.center_x(),
                                sr.center_y(),
                                sw_sz * 0.5 - if selected { 1.5 } else { 0.0 },
                                col,
                            );
                            r.stroke_rounded_rect(
                                sr,
                                sw_sz * 0.5,
                                if hov && !selected {
                                    Theme::ink(0.65)
                                } else {
                                    Theme::ink(0.22)
                                },
                                1.0,
                            );
                            self.hit_regions.push(HitRegion {
                                rect: sr.inset(-3.0, -3.0),
                                action: UiAction::SetCustomBgColor(rgb),
                            });
                            sx += sw_sz + sw_gap;
                        }
                        py += 76.0;
                        Self::draw_ipad_divider(r, cx, cw, py);

                        // R / G / B sliders (3 * 40.0 + 6.0 = 126px)
                        let rgb_specs: [(&str, u8, Color, bool, fn(RectF) -> UiAction); 3] = [
                            (
                                "R",
                                cr,
                                Color::rgb(255, 69, 58),
                                matches!(self.active_drag, Some(ActiveDrag::CustomBgRed(_))),
                                UiAction::ScrubCustomBgRed,
                            ),
                            (
                                "G",
                                cg,
                                Color::rgb(48, 209, 88),
                                matches!(self.active_drag, Some(ActiveDrag::CustomBgGreen(_))),
                                UiAction::ScrubCustomBgGreen,
                            ),
                            (
                                "B",
                                cb,
                                Color::rgb(10, 132, 255),
                                matches!(self.active_drag, Some(ActiveDrag::CustomBgBlue(_))),
                                UiAction::ScrubCustomBgBlue,
                            ),
                        ];
                        let mut ry = py + 3.0;
                        for (lbl, val, tint, dragging, mk_act) in rgb_specs {
                            r.draw_mono_text(
                                lbl,
                                RectF::new(cx + 18.0, ry, 24.0, 40.0),
                                12.8,
                                700,
                                tint,
                                TextAlign::Left,
                                true,
                            );
                            let bar_x = cx + 48.0;
                            let bar_w = (cw - 114.0).max(100.0);
                            let bar = RectF::new(bar_x, ry + 18.0, bar_w, 4.0);
                            let hit = RectF::new(bar.x - 6.0, ry + 5.0, bar.w + 12.0, 30.0);
                            self.draw_ipad_slider_tinted(
                                r,
                                bar,
                                hit,
                                (val as f32) / 255.0,
                                dragging,
                                tint,
                                mk_act(bar),
                            );
                            r.draw_mono_text(
                                &format!("{val:>3}"),
                                RectF::new(cx + cw - 58.0, ry, 40.0, 40.0),
                                12.2,
                                500,
                                Theme::ink(0.72),
                                TextAlign::Right,
                                true,
                            );
                            ry += 40.0;
                        }
                        py += 126.0;
                        Self::draw_ipad_divider(r, cx, cw, py);

                        if self.settings.custom_bg_gradient_enabled {
                            // Gradient Angle Presets (`0° / 45° / 90° / 135° / 180°`) + Slider (94px)
                            let cur_ang = self.settings.custom_bg_gradient_angle_deg.rem_euclid(360.0);
                            r.draw_text(
                                "渐变角度",
                                RectF::new(cx + 18.0, py + 8.0, 140.0, 22.0),
                                13.8,
                                400,
                                Theme::text_primary(),
                                TextAlign::Left,
                                true,
                                false,
                            );
                            r.draw_mono_text(
                                &format!("{:.0}°", cur_ang),
                                RectF::new(cx + cw - 82.0, py + 8.0, 64.0, 22.0),
                                12.6,
                                500,
                                muted_62,
                                TextAlign::Right,
                                true,
                            );
                            let ang_seg_w = (cw - 36.0).min(300.0);
                            self.draw_ipad_segmented(
                                r,
                                RectF::new(cx + 18.0, py + 34.0, ang_seg_w, 28.0),
                                [
                                    (
                                        "0°",
                                        (cur_ang - 0.0).abs() < 1.5,
                                        UiAction::SetCustomBgGradientAngle(0.0),
                                    ),
                                    (
                                        "45°",
                                        (cur_ang - 45.0).abs() < 1.5,
                                        UiAction::SetCustomBgGradientAngle(45.0),
                                    ),
                                    (
                                        "90°",
                                        (cur_ang - 90.0).abs() < 1.5,
                                        UiAction::SetCustomBgGradientAngle(90.0),
                                    ),
                                    (
                                        "135°",
                                        (cur_ang - 135.0).abs() < 1.5,
                                        UiAction::SetCustomBgGradientAngle(135.0),
                                    ),
                                    (
                                        "180°",
                                        (cur_ang - 180.0).abs() < 1.5,
                                        UiAction::SetCustomBgGradientAngle(180.0),
                                    ),
                                ],
                                11.4,
                                true,
                            );
                            let ang_bar = RectF::new(cx + 22.0, py + 74.0, (cw - 44.0).max(120.0), 4.0);
                            let ang_hit =
                                RectF::new(ang_bar.x - 6.0, py + 62.0, ang_bar.w + 12.0, 28.0);
                            self.draw_ipad_slider(
                                r,
                                ang_bar,
                                ang_hit,
                                cur_ang / 360.0,
                                matches!(self.active_drag, Some(ActiveDrag::CustomBgGradientAngle(_))),
                                UiAction::ScrubCustomBgGradientAngle(ang_bar),
                            );
                            py += 94.0;
                            Self::draw_ipad_divider(r, cx, cw, py);
                        }

                        // Dimming scrim slider (60px)
                        let cur_dim = self.settings.custom_bg_dim.clamp(0.0, 0.85);
                        r.draw_text(
                            "背景压暗强度",
                            RectF::new(cx + 18.0, py + 8.0, 220.0, 22.0),
                            13.8,
                            400,
                            Theme::text_primary(),
                            TextAlign::Left,
                            true,
                            false,
                        );
                        r.draw_mono_text(
                            &format!("{:.0}%", cur_dim * 100.0),
                            RectF::new(cx + cw - 92.0, py + 8.0, 74.0, 22.0),
                            12.6,
                            500,
                            muted_62,
                            TextAlign::Right,
                            true,
                        );
                        let dim_bar = RectF::new(cx + 22.0, py + 40.0, (cw - 44.0).max(120.0), 4.0);
                        let dim_hit = RectF::new(dim_bar.x - 6.0, py + 27.0, dim_bar.w + 12.0, 30.0);
                        self.draw_ipad_slider(
                            r,
                            dim_bar,
                            dim_hit,
                            cur_dim / 0.85,
                            matches!(self.active_drag, Some(ActiveDrag::CustomBgDim(_))),
                            UiAction::ScrubCustomBgDim(dim_bar),
                        );
                        py += 60.0;
                        Self::draw_ipad_divider(r, cx, cw, py);
                    }
                    CustomBgMode::CustomMedia => {
                        // File Picker + filename + media kind badge + Clear (76px)
                        let trimmed_path = self.settings.custom_bg_path.trim().to_string();
                        let has_file = !trimmed_path.is_empty();
                        let loaded_kind = r.loaded_custom_bg_media_kind();
                        let kind = if loaded_kind != CustomBgMediaKind::None {
                            loaded_kind
                        } else if has_file {
                            custom_bg::detect_media_kind_from_path(&trimmed_path)
                        } else {
                            CustomBgMediaKind::None
                        };
                        let (kind_lbl, kind_col) = match kind {
                            CustomBgMediaKind::StaticImage => ("位图", ios_blue),
                            CustomBgMediaKind::AnimatedImage => ("动图", Theme::signal_green()),
                            CustomBgMediaKind::StaticSvg => ("矢量 SVG", Theme::signal_purple()),
                            CustomBgMediaKind::AnimatedSvg => ("动态 SVG", Theme::signal_amber()),
                            CustomBgMediaKind::Video => ("视频", Theme::accent()),
                            CustomBgMediaKind::None => ("", Theme::text_muted()),
                        };

                        r.draw_text(
                            "背景文件",
                            RectF::new(cx + 18.0, py + 11.0, 110.0, 24.0),
                            14.0,
                            500,
                            Theme::text_primary(),
                            TextAlign::Left,
                            true,
                            false,
                        );
                        if !kind_lbl.is_empty() {
                            let bw = 72.0f32;
                            let br = RectF::new(cx + 110.0, py + 13.0, bw, 20.0);
                            r.fill_rounded_rect(
                                br,
                                10.0,
                                kind_col.with_alpha(if is_light { 0.14 } else { 0.22 }),
                            );
                            r.stroke_rounded_rect(
                                br,
                                10.0,
                                kind_col.with_alpha(if is_light { 0.40 } else { 0.55 }),
                                1.0,
                            );
                            r.draw_text(
                                kind_lbl,
                                br.inset(4.0, 0.0),
                                10.8,
                                600,
                                kind_col.lerp(Theme::text_primary(), 0.35),
                                TextAlign::Center,
                                true,
                                false,
                            );
                        }

                        let pick_w = 88.0f32;
                        let clr_w = 64.0f32;
                        let right_edge = cx + cw - 18.0;
                        if has_file {
                            let clr_r = RectF::new(right_edge - clr_w, py + 10.0, clr_w, 28.0);
                            let pick_r = RectF::new(clr_r.x - 8.0 - pick_w, py + 10.0, pick_w, 28.0);
                            self.draw_ipad_pill_btn(
                                r,
                                pick_r,
                                "选择文件",
                                Some(ios_blue),
                                false,
                                Some(UiAction::PickCustomBgFile),
                            );
                            self.draw_ipad_pill_btn(
                                r,
                                clr_r,
                                "清除",
                                None,
                                true,
                                Some(UiAction::ClearCustomBgFile),
                            );
                        } else {
                            let pick_r = RectF::new(right_edge - pick_w, py + 10.0, pick_w, 28.0);
                            self.draw_ipad_pill_btn(
                                r,
                                pick_r,
                                "选择文件",
                                Some(ios_blue),
                                false,
                                Some(UiAction::PickCustomBgFile),
                            );
                        }

                        let file_disp = if has_file {
                            std::path::Path::new(&trimmed_path)
                                .file_name()
                                .and_then(|n| n.to_str())
                                .unwrap_or(&trimmed_path)
                                .to_string()
                        } else {
                            "支持 PNG / JPG / WebP / GIF / 静态与动态 SVG / MP4".to_string()
                        };
                        r.draw_text(
                            &file_disp,
                            RectF::new(cx + 18.0, py + 44.0, cw - 36.0, 20.0),
                            11.8,
                            400,
                            if has_file {
                                Theme::ink(0.74)
                            } else {
                                muted_50
                            },
                            TextAlign::Left,
                            true,
                            false,
                        );
                        py += 76.0;
                        Self::draw_ipad_divider(r, cx, cw, py);

                        // Dimming scrim slider (60px)
                        let cur_dim = self.settings.custom_bg_dim.clamp(0.0, 0.85);
                        r.draw_text(
                            "背景压暗强度",
                            RectF::new(cx + 18.0, py + 8.0, 220.0, 22.0),
                            13.8,
                            400,
                            Theme::text_primary(),
                            TextAlign::Left,
                            true,
                            false,
                        );
                        r.draw_mono_text(
                            &format!("{:.0}%", cur_dim * 100.0),
                            RectF::new(cx + cw - 92.0, py + 8.0, 74.0, 22.0),
                            12.6,
                            500,
                            muted_62,
                            TextAlign::Right,
                            true,
                        );
                        let dim_bar = RectF::new(cx + 22.0, py + 40.0, (cw - 44.0).max(120.0), 4.0);
                        let dim_hit = RectF::new(dim_bar.x - 6.0, py + 27.0, dim_bar.w + 12.0, 30.0);
                        self.draw_ipad_slider(
                            r,
                            dim_bar,
                            dim_hit,
                            cur_dim / 0.85,
                            matches!(self.active_drag, Some(ActiveDrag::CustomBgDim(_))),
                            UiAction::ScrubCustomBgDim(dim_bar),
                        );
                        py += 60.0;
                        Self::draw_ipad_divider(r, cx, cw, py);

                        // Background softness blur slider (60px)
                        let cur_blur = self.settings.custom_bg_blur.clamp(0.0, 24.0);
                        r.draw_text(
                            "背景柔和模糊",
                            RectF::new(cx + 18.0, py + 8.0, 220.0, 22.0),
                            13.8,
                            400,
                            Theme::text_primary(),
                            TextAlign::Left,
                            true,
                            false,
                        );
                        r.draw_mono_text(
                            &format!("{:.0} px", cur_blur),
                            RectF::new(cx + cw - 92.0, py + 8.0, 74.0, 22.0),
                            12.6,
                            500,
                            muted_62,
                            TextAlign::Right,
                            true,
                        );
                        let blur_bar = RectF::new(cx + 22.0, py + 40.0, (cw - 44.0).max(120.0), 4.0);
                        let blur_hit = RectF::new(blur_bar.x - 6.0, py + 27.0, blur_bar.w + 12.0, 30.0);
                        self.draw_ipad_slider(
                            r,
                            blur_bar,
                            blur_hit,
                            cur_blur / 24.0,
                            matches!(self.active_drag, Some(ActiveDrag::CustomBgBlur(_))),
                            UiAction::ScrubCustomBgBlur(blur_bar),
                        );
                        py += 60.0;
                        Self::draw_ipad_divider(r, cx, cw, py);
                    }
                }

                // Row 3: Close Window Behavior (`关闭窗口时`: 每次询问 / 最小化到托盘 / 直接退出)
                if !self.settings_window_view {
                    r.draw_text(
                        "关闭窗口时",
                        RectF::new(cx + 18.0, py, 148.0, 52.0),
                        14.2,
                        400,
                        Theme::text_primary(),
                        TextAlign::Left,
                        true,
                        false,
                    );
                    let close_seg_w = (cw - 184.0).clamp(220.0, 326.0);
                    self.draw_ipad_segmented(
                        r,
                        RectF::new(cx + cw - 18.0 - close_seg_w, py + 10.0, close_seg_w, 32.0),
                        [
                            (
                                "每次询问",
                                self.settings.close_window_action == CloseWindowAction::Ask,
                                UiAction::SetCloseWindowAction(CloseWindowAction::Ask),
                            ),
                            (
                                "最小化到托盘",
                                self.settings.close_window_action == CloseWindowAction::MinimizeToTray,
                                UiAction::SetCloseWindowAction(CloseWindowAction::MinimizeToTray),
                            ),
                            (
                                "直接退出",
                                self.settings.close_window_action == CloseWindowAction::Exit,
                                UiAction::SetCloseWindowAction(CloseWindowAction::Exit),
                            ),
                        ],
                        11.8,
                        false,
                    );
                    py += 52.0;
                    Self::draw_ipad_divider(r, cx, cw, py);
                }

                // Row 4: Progressive Disclosure (`高级显示与动效`)
                let cur_rad = self.settings.window_corner_radius.clamp(0.0, 28.0);
                let mut adv_parts: Vec<String> = Vec::with_capacity(4);
                if show_glass_tuning {
                    let style_zh = match self.settings.liquid_glass_style {
                        LiquidGlassStyle::Auto => "自适应",
                        LiquidGlassStyle::Clear => "清澈通透",
                        LiquidGlassStyle::Frosted => "柔和磨砂",
                    };
                    adv_parts.push(i18n::translate_ui_text(style_zh).into_owned());
                }
                adv_parts.push(format!("{:.0}px", cur_rad));
                if self.settings.reduce_motion {
                    adv_parts.push(i18n::translate_ui_text("已减弱动效").into_owned());
                }
                let adv_summary = adv_parts.join(" · ");
                self.draw_ipad_value_row(
                    r,
                    RectF::new(cx, py, cw, 48.0),
                    "高级显示与动效",
                    &adv_summary,
                    Some(if adv_open {
                        SfIcon::ChevronDown
                    } else {
                        SfIcon::ChevronRight
                    }),
                    Some(UiAction::ToggleSettingsDisclosure(
                        settings_nav::SettingsDisclosureSection::AppearanceAdvanced,
                    )),
                );
                py += 48.0;

                if adv_open {
                    Self::draw_ipad_divider(r, cx, cw, py);

                    if show_glass_tuning {
                        // Liquid Glass optical style preset (`自适应` / `清澈通透` / `柔和磨砂`)
                        r.draw_text(
                            "液态玻璃风格",
                            RectF::new(cx + 18.0, py, 156.0, 52.0),
                            14.2,
                            400,
                            Theme::text_primary(),
                            TextAlign::Left,
                            true,
                            false,
                        );
                        let style_seg_w = (cw - 190.0).clamp(220.0, 326.0);
                        self.draw_ipad_segmented(
                            r,
                            RectF::new(cx + cw - 18.0 - style_seg_w, py + 10.0, style_seg_w, 32.0),
                            [
                                (
                                    "自适应",
                                    self.settings.liquid_glass_style == LiquidGlassStyle::Auto,
                                    UiAction::SetLiquidGlassStyle(LiquidGlassStyle::Auto),
                                ),
                                (
                                    "清澈通透",
                                    self.settings.liquid_glass_style == LiquidGlassStyle::Clear,
                                    UiAction::SetLiquidGlassStyle(LiquidGlassStyle::Clear),
                                ),
                                (
                                    "柔和磨砂",
                                    self.settings.liquid_glass_style == LiquidGlassStyle::Frosted,
                                    UiAction::SetLiquidGlassStyle(LiquidGlassStyle::Frosted),
                                ),
                            ],
                            11.8,
                            false,
                        );
                        py += 52.0;
                        Self::draw_ipad_divider(r, cx, cw, py);

                        // Optical refraction & edge-capture strength slider (`0%..=180%`)
                        let cur_refr = self.settings.liquid_glass_refraction.clamp(0.0, 1.8);
                        r.draw_text(
                            "光学折射强度",
                            RectF::new(cx + 18.0, py + 9.0, 220.0, 22.0),
                            14.0,
                            400,
                            Theme::text_primary(),
                            TextAlign::Left,
                            true,
                            false,
                        );
                        r.draw_mono_text(
                            &format!("{:.0}%", cur_refr * 100.0),
                            RectF::new(cx + cw - 92.0, py + 9.0, 74.0, 22.0),
                            12.8,
                            500,
                            muted_56,
                            TextAlign::Right,
                            true,
                        );
                        let refr_bar = RectF::new(cx + 22.0, py + 41.0, (cw - 44.0).max(120.0), 4.0);
                        let refr_hit =
                            RectF::new(refr_bar.x - 6.0, py + 28.0, refr_bar.w + 12.0, 30.0);
                        self.draw_ipad_slider(
                            r,
                            refr_bar,
                            refr_hit,
                            cur_refr / 1.8,
                            matches!(self.active_drag, Some(ActiveDrag::LiquidGlassRefraction(_))),
                            UiAction::ScrubLiquidGlassRefraction(refr_bar),
                        );
                        py += 62.0;
                        Self::draw_ipad_divider(r, cx, cw, py);

                        // Edge RGB chromatic dispersion strength slider (`0%..=200%`)
                        let cur_disp = self.settings.liquid_glass_dispersion.clamp(0.0, 2.0);
                        r.draw_text(
                            "边缘色散强度",
                            RectF::new(cx + 18.0, py + 9.0, 220.0, 22.0),
                            14.0,
                            400,
                            Theme::text_primary(),
                            TextAlign::Left,
                            true,
                            false,
                        );
                        r.draw_mono_text(
                            &format!("{:.0}%", cur_disp * 100.0),
                            RectF::new(cx + cw - 92.0, py + 9.0, 74.0, 22.0),
                            12.8,
                            500,
                            muted_56,
                            TextAlign::Right,
                            true,
                        );
                        let disp_bar = RectF::new(cx + 22.0, py + 41.0, (cw - 44.0).max(120.0), 4.0);
                        let disp_hit =
                            RectF::new(disp_bar.x - 6.0, py + 28.0, disp_bar.w + 12.0, 30.0);
                        self.draw_ipad_slider(
                            r,
                            disp_bar,
                            disp_hit,
                            cur_disp / 2.0,
                            matches!(self.active_drag, Some(ActiveDrag::LiquidGlassDispersion(_))),
                            UiAction::ScrubLiquidGlassDispersion(disp_bar),
                        );
                        py += 62.0;
                        Self::draw_ipad_divider(r, cx, cw, py);
                    }

                    self.draw_ipad_toggle_row(
                        r,
                        RectF::new(cx, py, cw, 48.0),
                        SettingsToggleId::AppearanceReduceMotion,
                        "减弱动态效果",
                        "",
                        self.settings.reduce_motion,
                        UiAction::ToggleReduceMotion,
                    );
                    py += 48.0;
                    Self::draw_ipad_divider(r, cx, cw, py);

                    // Window Corner Radius presets + flat slider
                    r.draw_text(
                        "沉浸式窗口边框圆角",
                        RectF::new(cx + 18.0, py + 11.0, 220.0, 22.0),
                        14.2,
                        400,
                        Theme::text_primary(),
                        TextAlign::Left,
                        true,
                        false,
                    );
                    r.draw_mono_text(
                        &format!("{:.0} px", cur_rad),
                        RectF::new(cx + cw - 92.0, py + 11.0, 74.0, 22.0),
                        12.8,
                        500,
                        muted_50,
                        TextAlign::Right,
                        true,
                    );
                    let rad_seg_w = 248.0f32.min(cw * 0.44);
                    self.draw_ipad_segmented(
                        r,
                        RectF::new(cx + 18.0, py + 41.0, rad_seg_w, 30.0),
                        [
                            (
                                "直角 0px",
                                (cur_rad - 0.0).abs() < 0.45,
                                UiAction::SetWindowCornerRadius(0.0),
                            ),
                            (
                                "默认 12px",
                                (cur_rad - 12.0).abs() < 0.45,
                                UiAction::SetWindowCornerRadius(12.0),
                            ),
                            (
                                "大圆角 22px",
                                (cur_rad - 22.0).abs() < 0.45,
                                UiAction::SetWindowCornerRadius(22.0),
                            ),
                        ],
                        11.5,
                        false,
                    );
                    let rad_bar_x = cx + 18.0 + rad_seg_w + 16.0;
                    let rad_bar_w = (cx + cw - 24.0 - rad_bar_x).max(80.0);
                    let rad_bar = RectF::new(rad_bar_x, py + 54.0, rad_bar_w, 4.0);
                    let rad_hit = RectF::new(rad_bar.x - 6.0, py + 40.0, rad_bar.w + 12.0, 32.0);
                    self.draw_ipad_slider(
                        r,
                        rad_bar,
                        rad_hit,
                        cur_rad / 28.0,
                        matches!(self.active_drag, Some(ActiveDrag::WindowCornerRadius(_))),
                        UiAction::ScrubWindowCornerRadius(rad_bar),
                    );
                    py += 82.0;
                }
                debug_assert!((py - (cy + card_h)).abs() < 0.01);

                Self::draw_ipad_section_footer(
                    r,
                    cx,
                    cy + card_h,
                    cw,
                    "液态玻璃默认开启，在主界面与设置页的侧栏和浮层控件上实时折射背景；支持自定义纯色、图片、矢量 SVG 与动态背景。",
                    foot_h,
                );
            }
            y += sec_h;
        }
        y
    }

    fn draw_settings_subpage_performance(
        &mut self,
        r: &mut D2DRenderer,
        cx: f32,
        mut y: f32,
        cw: f32,
        view_h: f32,
    ) -> f32 {
        let is_light = Theme::is_light();
        let ios_blue = if is_light {
            Color::rgb(0, 113, 227)
        } else {
            Color::rgb(10, 132, 255)
        };
        let muted_56 = if is_light {
            Theme::text_secondary()
        } else {
            Color::rgba(255, 255, 255, 0.56)
        };

        // --------------------------------------------------------------------
        // Section 5: 性能与缓存 (SWR Page Cache, Memory Release, Collapsible 性能策略, Refresh, Clear)
        // --------------------------------------------------------------------
        {
            let perf_expanded_h = if self.perf_policy_expanded {
                72.0 + 318.0 + 274.0 + 44.0
            } else {
                0.0
            };
            // 3-tier visual render switch row: title + 3-segment control + 1-line description.
            const VISUAL_TIER_ROW_H: f32 = 106.0;
            let card_h = 48.0 * 5.0 + VISUAL_TIER_ROW_H + perf_expanded_h;
            let foot_h = 32.0f32;
            let sec_h = 27.0 + card_h + 6.0 + foot_h + 14.0;
            if y + sec_h >= -60.0 && y <= view_h + 60.0 {
                let cy = Self::draw_ipad_section_header(r, cx, y, cw, "性能与缓存");
                let card = RectF::new(cx, cy, cw, card_h);
                Self::draw_ipad_card_box(r, card, false);
                let mut py = cy;

                self.draw_ipad_toggle_row(
                    r,
                    RectF::new(cx, py, cw, 48.0),
                    SettingsToggleId::PerfPageCache,
                    "页面缓存与加载加速",
                    "",
                    self.settings.page_cache_enabled,
                    UiAction::TogglePageCache,
                );
                py += 48.0;
                Self::draw_ipad_divider(r, cx, cw, py);

                self.draw_ipad_toggle_row(
                    r,
                    RectF::new(cx, py, cw, 48.0),
                    SettingsToggleId::PerfAggressiveMemTrim,
                    "增强内存释放",
                    "",
                    self.settings.aggressive_memory_release,
                    UiAction::ToggleAggressiveMemoryRelease,
                );
                py += 48.0;
                Self::draw_ipad_divider(r, cx, cw, py);

                // 视觉渲染档位 (高 / 中 / 低) + live 1-line description
                let tier = self.settings.visual_render_tier;
                r.draw_text(
                    "视觉渲染档位",
                    RectF::new(cx + 18.0, py + 10.0, cw - 36.0, 22.0),
                    14.2,
                    400,
                    Theme::text_primary(),
                    TextAlign::Left,
                    true,
                    false,
                );
                self.draw_ipad_segmented_icons(
                    r,
                    RectF::new(cx + 18.0, py + 36.0, cw - 36.0, 36.0),
                    VisualRenderTier::all().map(|t| {
                        let ic = match t {
                            VisualRenderTier::Lossless => SfIcon::SparklesOutline,
                            VisualRenderTier::Balanced => SfIcon::Heartbeat,
                            VisualRenderTier::Eco => SfIcon::Clock,
                        };
                        (Some(ic), t.label_zh(), tier == t, UiAction::SetVisualRenderTier(t))
                    }),
                    12.0,
                    false,
                );
                r.draw_text(
                    visual_render_tier_description(tier),
                    RectF::new(cx + 18.0, py + 76.0, cw - 36.0, 20.0),
                    11.8,
                    400,
                    Theme::text_secondary(),
                    TextAlign::Left,
                    true,
                    false,
                );
                py += VISUAL_TIER_ROW_H;
                Self::draw_ipad_divider(r, cx, cw, py);

                // Collapsible 性能策略 row (collapsed by default, shows active mode + degradation badge)
                let pp = self.settings.perf_policy.sanitized();
                let pd = self.perf_directives;
                let mode_lbl = match pp.mode {
                    PerfPolicyMode::AutoBalanced => "自动均衡",
                    PerfPolicyMode::MaxVisuals => "极致视觉",
                    PerfPolicyMode::PowerSaver => "省电轻量",
                };
                let summary_val = match pp.mode {
                    PerfPolicyMode::AutoBalanced => {
                        if pd.rule_a_active && pd.rule_b_active {
                            "自动均衡 · 降级保护中"
                        } else if pd.rule_a_active {
                            "自动均衡 · 降级保护中"
                        } else if pd.rule_b_active {
                            "自动均衡 · 内存释放中"
                        } else {
                            mode_lbl
                        }
                    }
                    _ => mode_lbl,
                };
                let perf_row_rect = RectF::new(cx, py, cw, 48.0);
                self.draw_ipad_value_row(
                    r,
                    perf_row_rect,
                    "性能策略",
                    summary_val,
                    Some(if self.perf_policy_expanded {
                        SfIcon::ChevronDown
                    } else {
                        SfIcon::ChevronRight
                    }),
                    Some(UiAction::TogglePerfPolicyExpanded),
                );
                if pd.rule_a_active || pd.rule_b_active {
                    r.fill_circle(
                        cx + 9.0,
                        py + 24.0,
                        3.5,
                        Color::rgb(255, 159, 10),
                    );
                }
                py += 48.0;

                if self.perf_policy_expanded {
                    // 1. Top Segmented Mode Selector
                    Self::draw_ipad_divider(r, cx, cw, py);
                    r.draw_text(
                        "策略模式",
                        RectF::new(cx + 18.0, py + 9.0, 180.0, 20.0),
                        13.5,
                        500,
                        Theme::ink(0.86),
                        TextAlign::Left,
                        true,
                        false,
                    );
                    let (status_lbl, status_col) = match pp.mode {
                        PerfPolicyMode::MaxVisuals => ("常开不降级", ios_blue),
                        PerfPolicyMode::PowerSaver => ("省电轻量生效", Theme::signal_green()),
                        PerfPolicyMode::AutoBalanced => match (pd.rule_a_active, pd.rule_b_active) {
                            (true, true) => ("高负载 + 内存释放", Theme::signal_amber()),
                            (true, false) => ("高负载降级中", Theme::signal_amber()),
                            (false, true) => ("内存释放中", Theme::signal_amber()),
                            (false, false) => ("运行正常", Theme::signal_green()),
                        },
                    };
                    r.draw_text(
                        status_lbl,
                        RectF::new(cx + 200.0, py + 9.0, cw - 218.0, 20.0),
                        11.8,
                        600,
                        status_col,
                        TextAlign::Right,
                        true,
                        false,
                    );
                    self.draw_ipad_segmented(
                        r,
                        RectF::new(cx + 18.0, py + 34.0, cw - 36.0, 30.0),
                        [
                            (
                                "自动均衡",
                                pp.mode == PerfPolicyMode::AutoBalanced,
                                UiAction::SetPerfPolicyMode(PerfPolicyMode::AutoBalanced),
                            ),
                            (
                                "极致视觉",
                                pp.mode == PerfPolicyMode::MaxVisuals,
                                UiAction::SetPerfPolicyMode(PerfPolicyMode::MaxVisuals),
                            ),
                            (
                                "省电轻量",
                                pp.mode == PerfPolicyMode::PowerSaver,
                                UiAction::SetPerfPolicyMode(PerfPolicyMode::PowerSaver),
                            ),
                        ],
                        12.0,
                        false,
                    );
                    py += 72.0;

                    // 2. Rule Group A — 综合高负载掉帧保护
                    Self::draw_ipad_divider(r, cx, cw, py);
                    self.draw_ipad_toggle_row(
                        r,
                        RectF::new(cx, py, cw, 54.0),
                        SettingsToggleId::PerfDropGuard,
                        "综合高负载掉帧保护",
                        "连续掉帧且硬件负载达阈值时自动平滑降级",
                        pp.high_load_guard_enabled,
                        UiAction::TogglePerfHighLoadGuard,
                    );
                    py += 54.0;

                    // Drop window (1-5s)
                    r.draw_text(
                        "掉帧持续窗口",
                        RectF::new(cx + 28.0, py, 160.0, 44.0),
                        13.2,
                        400,
                        Theme::ink(0.80),
                        TextAlign::Left,
                        true,
                        false,
                    );
                    let cur_win = pp.drop_window_sec.round() as u32;
                    let win_seg_w = (cw - 216.0).min(240.0).max(170.0);
                    self.draw_ipad_segmented(
                        r,
                        RectF::new(cx + cw - 18.0 - win_seg_w, py + 8.0, win_seg_w, 28.0),
                        [
                            ("1s", cur_win == 1, UiAction::SetPerfDropWindowSec(1.0)),
                            ("2s", cur_win == 2, UiAction::SetPerfDropWindowSec(2.0)),
                            ("3s", cur_win == 3, UiAction::SetPerfDropWindowSec(3.0)),
                            ("4s", cur_win == 4, UiAction::SetPerfDropWindowSec(4.0)),
                            ("5s", cur_win == 5, UiAction::SetPerfDropWindowSec(5.0)),
                        ],
                        11.6,
                        true,
                    );
                    py += 44.0;

                    // Hardware load threshold (60/70/75/80/85/90%)
                    r.draw_text(
                        "硬件负载阈值",
                        RectF::new(cx + 28.0, py, 160.0, 44.0),
                        13.2,
                        400,
                        Theme::ink(0.80),
                        TextAlign::Left,
                        true,
                        false,
                    );
                    let hw_seg_w = (cw - 216.0).min(312.0).max(220.0);
                    let hw_items: [(&str, bool, UiAction); 6] = [
                        (
                            "60%",
                            pp.hw_load_threshold_pct == HW_LOAD_THRESHOLD_PRESETS[0],
                            UiAction::SetPerfHwLoadThresholdPct(HW_LOAD_THRESHOLD_PRESETS[0]),
                        ),
                        (
                            "70%",
                            pp.hw_load_threshold_pct == HW_LOAD_THRESHOLD_PRESETS[1],
                            UiAction::SetPerfHwLoadThresholdPct(HW_LOAD_THRESHOLD_PRESETS[1]),
                        ),
                        (
                            "75%",
                            pp.hw_load_threshold_pct == HW_LOAD_THRESHOLD_PRESETS[2],
                            UiAction::SetPerfHwLoadThresholdPct(HW_LOAD_THRESHOLD_PRESETS[2]),
                        ),
                        (
                            "80%",
                            pp.hw_load_threshold_pct == HW_LOAD_THRESHOLD_PRESETS[3],
                            UiAction::SetPerfHwLoadThresholdPct(HW_LOAD_THRESHOLD_PRESETS[3]),
                        ),
                        (
                            "85%",
                            pp.hw_load_threshold_pct == HW_LOAD_THRESHOLD_PRESETS[4],
                            UiAction::SetPerfHwLoadThresholdPct(HW_LOAD_THRESHOLD_PRESETS[4]),
                        ),
                        (
                            "90%",
                            pp.hw_load_threshold_pct == HW_LOAD_THRESHOLD_PRESETS[5],
                            UiAction::SetPerfHwLoadThresholdPct(HW_LOAD_THRESHOLD_PRESETS[5]),
                        ),
                    ];
                    self.draw_ipad_segmented(
                        r,
                        RectF::new(cx + cw - 18.0 - hw_seg_w, py + 8.0, hw_seg_w, 28.0),
                        hw_items,
                        11.2,
                        true,
                    );
                    py += 44.0;

                    // Monitored metrics (GPU / CPU / VRAM / RAM)
                    let pill_gap = 8.0f32;
                    let pill_w = ((cw - 216.0 - pill_gap * 3.0) / 4.0).clamp(44.0, 64.0);
                    let pills_total_w = pill_w * 4.0 + pill_gap * 3.0;
                    let mut px = cx + cw - 18.0 - pills_total_w;
                    let metrics_lbl_w = (px - (cx + 28.0) - 10.0).max(96.0);
                    r.draw_text(
                        "参与判定指标",
                        RectF::new(cx + 28.0, py, metrics_lbl_w, 44.0),
                        13.2,
                        400,
                        Theme::ink(0.80),
                        TextAlign::Left,
                        true,
                        false,
                    );
                    for (lbl, active, act) in [
                        ("GPU", pp.watch_gpu, UiAction::TogglePerfWatchGpu),
                        ("CPU", pp.watch_cpu, UiAction::TogglePerfWatchCpu),
                        ("VRAM", pp.watch_vram, UiAction::TogglePerfWatchVram),
                        ("RAM", pp.watch_ram, UiAction::TogglePerfWatchRam),
                    ] {
                        self.draw_ipad_pill_btn(
                            r,
                            RectF::new(px, py + 9.0, pill_w, 26.0),
                            lbl,
                            active.then_some(ios_blue),
                            false,
                            Some(act),
                        );
                        px += pill_w + pill_gap;
                    }
                    py += 44.0;

                    // 3 Rule A degradation switches
                    for (k, lbl, on, act) in [
                        (
                            SettingsToggleId::PerfDegradeGlass,
                            "自动关闭液态玻璃实时折射",
                            pp.degrade_disable_glass,
                            UiAction::TogglePerfDegradeDisableGlass,
                        ),
                        (
                            SettingsToggleId::PerfDegradeLyricsBlur,
                            "自动降低歌词离屏模糊采样率",
                            pp.degrade_lyrics_blur_downsample,
                            UiAction::TogglePerfDegradeLyricsBlurDownsample,
                        ),
                        (
                            SettingsToggleId::PerfDegradeHomeMotion,
                            "自动收缩主页并发动态封面路数",
                            pp.degrade_limit_home_motion_slots,
                            UiAction::TogglePerfDegradeLimitHomeMotionSlots,
                        ),
                    ] {
                        self.draw_ipad_toggle_row(
                            r,
                            RectF::new(cx + 10.0, py, cw - 10.0, 44.0),
                            k,
                            lbl,
                            "",
                            on,
                            act,
                        );
                        py += 44.0;
                    }

                    // 3. Rule Group B — 内存紧张但 CPU 充裕专项释放
                    Self::draw_ipad_divider(r, cx, cw, py);
                    self.draw_ipad_toggle_row(
                        r,
                        RectF::new(cx, py, cw, 54.0),
                        SettingsToggleId::PerfMemGuard,
                        "内存紧张但 CPU 充裕专项释放",
                        "内存或显存高压且 CPU 充裕时主动回收显存与动态封面",
                        pp.mem_pressure_guard_enabled,
                        UiAction::TogglePerfMemPressureGuard,
                    );
                    py += 54.0;

                    // Memory pressure threshold (65-92%)
                    let mem_cur = pp.mem_pressure_threshold_pct;
                    let mem_row = compute_perf_threshold_slider_row_layout(cx, py, cw);
                    r.draw_text(
                        "内存高压阈值",
                        mem_row.label_r,
                        13.2,
                        400,
                        Theme::ink(0.80),
                        TextAlign::Left,
                        true,
                        false,
                    );
                    self.draw_ipad_pill_btn(
                        r,
                        mem_row.dec_r,
                        "-",
                        None,
                        false,
                        Some(UiAction::SetPerfMemPressureThresholdPct(
                            mem_cur.saturating_sub(1).max(MEM_PRESSURE_THRESHOLD_MIN_PCT),
                        )),
                    );
                    let mem_norm = ((mem_cur as f32) - (MEM_PRESSURE_THRESHOLD_MIN_PCT as f32))
                        / ((MEM_PRESSURE_THRESHOLD_MAX_PCT - MEM_PRESSURE_THRESHOLD_MIN_PCT)
                            as f32);
                    self.draw_ipad_slider(
                        r,
                        mem_row.bar_r,
                        mem_row.hit_r,
                        mem_norm,
                        matches!(self.active_drag, Some(ActiveDrag::PerfMemPressureThreshold(_))),
                        UiAction::ScrubPerfMemPressureThreshold(mem_row.bar_r),
                    );
                    self.draw_ipad_pill_btn(
                        r,
                        mem_row.inc_r,
                        "+",
                        None,
                        false,
                        Some(UiAction::SetPerfMemPressureThresholdPct(
                            (mem_cur + 1).min(MEM_PRESSURE_THRESHOLD_MAX_PCT),
                        )),
                    );
                    r.draw_mono_text(
                        &format!("{}%", mem_cur),
                        mem_row.val_r,
                        12.0,
                        500,
                        Theme::ink(0.72),
                        TextAlign::Right,
                        true,
                    );
                    py += 44.0;

                    // CPU ample ceiling (40-80%)
                    let cpu_cur = pp.cpu_ample_ceiling_pct;
                    let cpu_row = compute_perf_threshold_slider_row_layout(cx, py, cw);
                    r.draw_text(
                        "CPU 充裕上限",
                        cpu_row.label_r,
                        13.2,
                        400,
                        Theme::ink(0.80),
                        TextAlign::Left,
                        true,
                        false,
                    );
                    self.draw_ipad_pill_btn(
                        r,
                        cpu_row.dec_r,
                        "-",
                        None,
                        false,
                        Some(UiAction::SetPerfCpuAmpleCeilingPct(
                            cpu_cur.saturating_sub(1).max(CPU_AMPLE_CEILING_MIN_PCT),
                        )),
                    );
                    let cpu_norm = ((cpu_cur as f32) - (CPU_AMPLE_CEILING_MIN_PCT as f32))
                        / ((CPU_AMPLE_CEILING_MAX_PCT - CPU_AMPLE_CEILING_MIN_PCT) as f32);
                    self.draw_ipad_slider(
                        r,
                        cpu_row.bar_r,
                        cpu_row.hit_r,
                        cpu_norm,
                        matches!(self.active_drag, Some(ActiveDrag::PerfCpuAmpleCeiling(_))),
                        UiAction::ScrubPerfCpuAmpleCeiling(cpu_row.bar_r),
                    );
                    self.draw_ipad_pill_btn(
                        r,
                        cpu_row.inc_r,
                        "+",
                        None,
                        false,
                        Some(UiAction::SetPerfCpuAmpleCeilingPct(
                            (cpu_cur + 1).min(CPU_AMPLE_CEILING_MAX_PCT),
                        )),
                    );
                    r.draw_mono_text(
                        &format!("{}%", cpu_cur),
                        cpu_row.val_r,
                        12.0,
                        500,
                        Theme::ink(0.72),
                        TextAlign::Right,
                        true,
                    );
                    py += 44.0;

                    // 3 Rule B action switches
                    for (k, lbl, on, act) in [
                        (
                            SettingsToggleId::PerfMemAggressiveTrim,
                            "自动开启激进内存释放",
                            pp.mem_enable_aggressive_trim,
                            UiAction::TogglePerfMemEnableAggressiveTrim,
                        ),
                        (
                            SettingsToggleId::PerfMemDisableHomeMotion,
                            "自动关闭主页动态封面",
                            pp.mem_disable_home_motion,
                            UiAction::TogglePerfMemDisableHomeMotion,
                        ),
                        (
                            SettingsToggleId::PerfMemDisableLyricsMotion,
                            "自动关闭歌词页动态封面",
                            pp.mem_disable_lyrics_motion,
                            UiAction::TogglePerfMemDisableLyricsMotion,
                        ),
                    ] {
                        self.draw_ipad_toggle_row(
                            r,
                            RectF::new(cx + 10.0, py, cw - 10.0, 44.0),
                            k,
                            lbl,
                            "",
                            on,
                            act,
                        );
                        py += 44.0;
                    }

                    // 4. Compact Live Telemetry Readout (lock-free read from perf_policy)
                    Self::draw_ipad_divider(r, cx, cw, py);
                    let snap = perf_policy::latest_telemetry_snapshot();
                    r.draw_text(
                        "实时硬件负载",
                        RectF::new(cx + 18.0, py, 130.0, 44.0),
                        12.5,
                        500,
                        muted_56,
                        TextAlign::Left,
                        true,
                        false,
                    );
                    r.draw_mono_text(
                        &format!(
                            "CPU {:>2}%  ·  RAM {:>2}%  ·  GPU {:>2}%  ·  VRAM {:>2}%",
                            snap.cpu_pct, snap.ram_pct, snap.gpu_pct, snap.vram_pct
                        ),
                        RectF::new(cx + 150.0, py, cw - 168.0, 44.0),
                        12.0,
                        500,
                        Theme::ink(0.74),
                        TextAlign::Right,
                        true,
                    );
                    py += 44.0;
                }

                Self::draw_ipad_divider(r, cx, cw, py);

                self.draw_ipad_action_link_row(
                    r,
                    RectF::new(cx, py, cw, 48.0),
                    "刷新当前页",
                    "F5",
                    ios_blue,
                    false,
                    Some(UiAction::RefreshCurrentView),
                );
                py += 48.0;
                Self::draw_ipad_divider(r, cx, cw, py);

                let cache_cnt = format!("已缓存 {} 项", self.detail_mem_cache.len());
                self.draw_ipad_action_link_row(
                    r,
                    RectF::new(cx, py, cw, 48.0),
                    "清空缓存",
                    &cache_cnt,
                    ios_blue,
                    false,
                    Some(UiAction::ClearPageCache),
                );

                Self::draw_ipad_section_footer(
                    r,
                    cx,
                    cy + card_h,
                    cw,
                    "开启后自动预热侧栏并秒开歌单/专辑详情（后台静默更新）；关闭则每次重新拉取。",
                    foot_h,
                );
            }
            y += sec_h;
        }
        y
    }

    fn draw_settings_subpage_lyrics(
        &mut self,
        r: &mut D2DRenderer,
        cx: f32,
        mut y: f32,
        cw: f32,
        view_h: f32,
    ) -> f32 {
        let is_light = Theme::is_light();
        let ios_blue = if is_light {
            Color::rgb(0, 113, 227)
        } else {
            Color::rgb(10, 132, 255)
        };
        let muted_50 = if is_light {
            Theme::text_secondary()
        } else {
            Color::rgba(255, 255, 255, 0.50)
        };
        let muted_62 = if is_light {
            Theme::text_secondary()
        } else {
            Color::rgba(255, 255, 255, 0.62)
        };
        let muted_46 = if is_light {
            Theme::text_muted()
        } else {
            Color::rgba(255, 255, 255, 0.46)
        };
        let mon_hz = self.current_monitor_hz.clamp(30, 500);
        let lyr_custom_open = self.settings.lyrics_fps_cap == FpsCap::Custom;
        let lyr_extra = if lyr_custom_open { 40.0f32 } else { 0.0f32 };

        // --------------------------------------------------------------------
        // Section 6: 歌词显示与动效 (Core controls + Collapsible 排版与字体 & 动效与刷新率)
        // --------------------------------------------------------------------
        {
            let dl_style_open = self
                .settings_nav
                .is_disclosure_open(settings_nav::SettingsDisclosureSection::DesktopLyricsStyle);
            let typo_open = self
                .settings_nav
                .is_disclosure_open(settings_nav::SettingsDisclosureSection::LyricsTypography);
            let motion_open = self
                .settings_nav
                .is_disclosure_open(settings_nav::SettingsDisclosureSection::LyricsMotion);
            let dl_glow_slider_h = if self.settings.desktop_lyrics_glow_enabled {
                54.0f32
            } else {
                0.0f32
            };
            let dl_sung_h = Self::theme_color_block_height(false, self.dl_sung_rgb_expanded);
            let dl_unsung_h = Self::theme_color_block_height(false, self.dl_unsung_rgb_expanded);
            let dl_style_expanded_h = if dl_style_open {
                48.0 * 4.0 + 52.0 * 3.0 + 54.0 * 2.0 + dl_glow_slider_h + dl_sung_h + dl_unsung_h
            } else {
                0.0
            };
            let typo_expanded_h = if typo_open {
                78.0 + 48.0 + 54.0 * 2.0 + self.language_font_height(cw) + 52.0 + 48.0
            } else {
                0.0
            };
            let motion_expanded_h = if motion_open {
                82.0 + lyr_extra + 48.0 * 8.0 + 52.0 * 3.0
            } else {
                0.0
            };
            let engine_safe_mode = self
                .plugins_ui
                .effective_safe_mode()
                .bypass_third_party_plugins;
            let engine_effective = self
                .settings
                .lyrics_view_engine
                .effective_engine(engine_safe_mode);
            let engine_options =
                crate::plugins::lyrics_canvas::list_available_engines_from_snapshot(
                    &self.plugins_ui.plugins,
                    engine_safe_mode,
                );
            let engine_max_w = (cw - 36.0).max(160.0);
            let mut engine_chips: Vec<(
                f32,
                f32,
                f32,
                String,
                crate::plugins::lyrics_canvas::LyricsViewEngine,
                bool,
            )> = Vec::with_capacity(engine_options.len());
            let mut chip_rx = 0.0f32;
            let mut chip_ry = 0.0f32;
            for opt in &engine_options {
                let selected = opt.engine == engine_effective;
                let lbl = if opt.is_showcase {
                    format!("{} · 示例", opt.label)
                } else if opt.engine.is_builtin() {
                    opt.label.clone()
                } else {
                    format!("{} ({})", opt.label, opt.engine.kind_label_zh())
                };
                let tw = r
                    .measure_single_line_text_width(&lbl, 11.8, if selected { 600 } else { 500 })
                    .ceil();
                let chip_w = (tw + 26.0).min(engine_max_w).max(76.0);
                if chip_rx > 0.0 && chip_rx + chip_w > engine_max_w {
                    chip_rx = 0.0;
                    chip_ry += 36.0;
                }
                engine_chips.push((chip_rx, chip_ry, chip_w, lbl, opt.engine.clone(), selected));
                chip_rx += chip_w + 8.0;
            }
            let engine_chips_h = if engine_chips.is_empty() {
                0.0
            } else {
                chip_ry + 28.0 + 12.0
            };
            let engine_safe_note_h =
                if engine_safe_mode && !self.settings.lyrics_view_engine.is_builtin() {
                    30.0f32
                } else {
                    0.0f32
                };
            let engine_switcher_h = 52.0f32 + engine_chips_h + engine_safe_note_h;
            let discovered_lyrics_plugins: Vec<(String, String)> = self
                .plugins_ui
                .plugins
                .iter()
                .filter(|p| crate::plugins::theme_and_presets::is_loadable_lyrics_preset_plugin(p))
                .map(|p| (p.id.clone(), p.name.clone()))
                .collect();
            let lyrics_preset_h = 54.0f32
                + if discovered_lyrics_plugins.is_empty() {
                    0.0
                } else {
                    34.0
                };
            let desktop_lyrics_h = 54.0 * 3.0 + 48.0 * 3.0 + dl_style_expanded_h;
            let quality_badge_h = 48.0 * 9.0;
            let card_h = engine_switcher_h
                + lyrics_preset_h
                + desktop_lyrics_h
                + quality_badge_h
                + 48.0 * 4.0
                + 56.0
                + 48.0 * 2.0
                + typo_expanded_h
                + motion_expanded_h;
            let foot_h = 44.0f32;
            let sec_h = 27.0 + card_h + 6.0 + foot_h + 14.0;
            if y + sec_h >= -60.0 && y <= view_h + 60.0 {
                let cy = Self::draw_ipad_section_header(r, cx, y, cw, "歌词显示与动效");
                let card = RectF::new(cx, cy, cw, card_h);
                Self::draw_ipad_card_box(r, card, false);
                let mut ry = cy;
                let lyr_top_guard = self.settings_top_guard_y();

                // Unified Lyrics View Engine switcher (`Builtin` / `Canvas` / `WebView`)
                {
                    let badge_txt = engine_effective.kind_label_zh();
                    let badge_w = (r.measure_single_line_text_width(badge_txt, 11.2, 600).ceil()
                        + 18.0)
                        .clamp(56.0, 120.0);
                    r.draw_text(
                        "歌词视图引擎",
                        RectF::new(cx + 18.0, ry + 11.0, (cw - 36.0 - badge_w - 10.0).max(120.0), 20.0),
                        14.2,
                        400,
                        Theme::text_primary(),
                        TextAlign::Left,
                        true,
                        false,
                    );
                    let badge_r = RectF::new(cx + cw - 18.0 - badge_w, ry + 11.0, badge_w, 21.0);
                    r.fill_rounded_rect(badge_r, 10.5, Theme::control_fill());
                    r.stroke_rounded_rect(badge_r, 10.5, Theme::control_border(), 0.8);
                    r.draw_text(
                        badge_txt,
                        badge_r,
                        11.0,
                        600,
                        muted_62,
                        TextAlign::Center,
                        true,
                        false,
                    );
                    r.draw_text(
                        "选择全屏歌词页渲染引擎；安全模式下自动回退至内置原生，不覆盖已保存设置",
                        RectF::new(cx + 18.0, ry + 32.0, engine_max_w, 16.0),
                        11.3,
                        400,
                        muted_50,
                        TextAlign::Left,
                        true,
                        false,
                    );
                    let chips_base_y = ry + 52.0;
                    for (rx, oy, chip_w, lbl, eng, selected) in engine_chips {
                        let cr = RectF::new(cx + 18.0 + rx, chips_base_y + oy, chip_w, 28.0);
                        let hov = self.mouse_pos.1 >= lyr_top_guard
                            && cr.contains(self.mouse_pos.0, self.mouse_pos.1);
                        let (bg, border, fg) = if selected {
                            (
                                Theme::accent().with_alpha(if is_light { 0.14 } else { 0.24 }),
                                Theme::accent().with_alpha(0.75),
                                if is_light {
                                    Theme::accent()
                                } else {
                                    Color::rgb(255, 255, 255)
                                },
                            )
                        } else {
                            (
                                if hov {
                                    Theme::control_fill_hover()
                                } else {
                                    Theme::control_fill()
                                },
                                Theme::control_border(),
                                Theme::text_primary(),
                            )
                        };
                        r.fill_rounded_rect(cr, 14.0, bg);
                        r.stroke_rounded_rect(cr, 14.0, border, 1.0);
                        r.draw_text(
                            &lbl,
                            cr.inset(10.0, 0.0),
                            11.8,
                            if selected { 600 } else { 500 },
                            fg,
                            TextAlign::Center,
                            true,
                            false,
                        );
                        self.hit_regions.push(HitRegion {
                            rect: cr,
                            action: UiAction::SetLyricsViewEngine(eng),
                        });
                    }
                    if engine_safe_note_h > 0.0 {
                        let all_opts =
                            crate::plugins::lyrics_canvas::list_available_engines_from_snapshot(
                                &self.plugins_ui.plugins,
                                false,
                            );
                        let saved_lbl = crate::plugins::lyrics_canvas::display_label_for_engine(
                            &self.settings.lyrics_view_engine,
                            &all_opts,
                        );
                        let nr = RectF::new(
                            cx + 18.0,
                            chips_base_y + engine_chips_h - 4.0,
                            engine_max_w,
                            24.0,
                        );
                        let amber = Theme::signal_amber();
                        r.fill_rounded_rect(nr, 8.0, amber.with_alpha(0.14));
                        r.stroke_rounded_rect(nr, 8.0, amber.with_alpha(0.36), 0.8);
                        r.draw_text(
                            &format!("安全模式已生效：当前临时回退至内置原生（已保留「{saved_lbl}」）"),
                            nr.inset(10.0, 0.0),
                            11.2,
                            500,
                            amber,
                            TextAlign::Left,
                            true,
                            false,
                        );
                    }
                    ry += engine_switcher_h;
                }
                Self::draw_ipad_divider(r, cx, cw, ry);

                // Lyrics preset `.amlyrics.json` import / export & discovered preset plugins
                {
                    let btn_w = 138.0f32;
                    let btn_gap = 8.0f32;
                    let btns_w = btn_w * 2.0 + btn_gap;
                    let lbl_max_w = (cw - 36.0 - btns_w - 12.0).max(120.0);
                    r.draw_text(
                        "歌词预设 (.amlyrics.json)",
                        RectF::new(cx + 18.0, ry, lbl_max_w, 54.0),
                        14.2,
                        400,
                        Theme::text_primary(),
                        TextAlign::Left,
                        true,
                        false,
                    );
                    let export_r = RectF::new(cx + cw - 18.0 - btn_w, ry + 13.0, btn_w, 28.0);
                    let import_r = RectF::new(export_r.x - btn_gap - btn_w, ry + 13.0, btn_w, 28.0);
                    self.draw_ipad_pill_btn(
                        r,
                        import_r,
                        "导入 .amlyrics.json",
                        None,
                        false,
                        Some(UiAction::ImportLyricsPresetFile),
                    );
                    self.draw_ipad_pill_btn(
                        r,
                        export_r,
                        "导出 .amlyrics.json",
                        None,
                        false,
                        Some(UiAction::ExportLyricsPresetFile),
                    );
                    ry += 54.0;

                    if !discovered_lyrics_plugins.is_empty() {
                        r.draw_text(
                            "已发现",
                            RectF::new(cx + 18.0, ry + 2.0, 44.0, 24.0),
                            11.4,
                            500,
                            Theme::text_secondary(),
                            TextAlign::Left,
                            true,
                            false,
                        );
                        let mut chip_x = cx + 66.0;
                        let max_x = cx + cw - 18.0;
                        for (pid, pname) in &discovered_lyrics_plugins {
                            let tw = r.measure_single_line_text_width(pname, 11.4, 550).ceil();
                            let chip_w = (tw + 24.0).clamp(58.0, 176.0);
                            if chip_x + chip_w > max_x {
                                break;
                            }
                            let cr = RectF::new(chip_x, ry + 2.0, chip_w, 24.0);
                            let hov = self.mouse_pos.1 >= lyr_top_guard
                                && cr.contains(self.mouse_pos.0, self.mouse_pos.1);
                            r.fill_rounded_rect(
                                cr,
                                12.0,
                                if hov {
                                    Theme::control_fill_hover()
                                } else {
                                    Theme::control_fill()
                                },
                            );
                            r.stroke_rounded_rect(cr, 12.0, Theme::control_border(), 1.0);
                            r.draw_text(
                                pname,
                                cr.inset(8.0, 0.0),
                                11.4,
                                500,
                                Theme::text_primary(),
                                TextAlign::Center,
                                true,
                                false,
                            );
                            self.hit_regions.push(HitRegion {
                                rect: cr,
                                action: UiAction::ApplyDiscoveredLyricsPlugin(pid.clone()),
                            });
                            chip_x += chip_w + 8.0;
                        }
                        ry += 34.0;
                    }
                }
                Self::draw_ipad_divider(r, cx, cw, ry);

                // Desktop Lyrics Overlay: Enable toggle
                self.draw_ipad_toggle_row(
                    r,
                    RectF::new(cx, ry, cw, 54.0),
                    SettingsToggleId::LyricsDesktopOverlay,
                    "桌面悬浮歌词",
                    "独立置顶悬浮窗，支持自由拖动与逐字高亮",
                    self.settings.desktop_lyrics_enabled,
                    UiAction::ToggleDesktopLyrics,
                );
                ry += 54.0;

                // Desktop Lyrics Overlay: Click-through Lock toggle
                Self::draw_ipad_divider(r, cx, cw, ry);
                self.draw_ipad_toggle_row(
                    r,
                    RectF::new(cx, ry, cw, 54.0),
                    SettingsToggleId::LyricsDesktopLocked,
                    "锁定桌面歌词（鼠标穿透）",
                    "开启后鼠标点击穿透歌词窗，可在此或托盘解锁",
                    self.settings.desktop_lyrics_locked,
                    UiAction::ToggleDesktopLyricsLocked,
                );
                ry += 54.0;

                // Desktop Lyrics Overlay: Keep Above Windows Taskbar toggle
                Self::draw_ipad_divider(r, cx, cw, ry);
                self.draw_ipad_toggle_row(
                    r,
                    RectF::new(cx, ry, cw, 54.0),
                    SettingsToggleId::LyricsDesktopAboveTaskbar,
                    "置于任务栏上方",
                    "允许拖至任务栏区域并保持显示在任务栏上方",
                    self.settings.desktop_lyrics_above_taskbar,
                    UiAction::ToggleDesktopLyricsAboveTaskbar,
                );
                ry += 54.0;

                // Desktop Lyrics Overlay: Font Size stepper (`18..=48 px`)
                Self::draw_ipad_divider(r, cx, cw, ry);
                let dl_font =
                    crate::desktop_lyrics::clamp_font_size(self.settings.desktop_lyrics_font_size);
                r.draw_text(
                    "桌面歌词字号",
                    RectF::new(cx + 18.0, ry, (cw - 200.0).max(120.0), 48.0),
                    14.2,
                    400,
                    Theme::text_primary(),
                    TextAlign::Left,
                    true,
                    false,
                );
                let dl_inc_r = RectF::new(cx + cw - 18.0 - 30.0, ry + 11.0, 30.0, 26.0);
                let dl_val_r = RectF::new(dl_inc_r.x - 62.0, ry + 11.0, 56.0, 26.0);
                let dl_dec_r = RectF::new(dl_val_r.x - 36.0, ry + 11.0, 30.0, 26.0);
                self.draw_ipad_pill_btn(
                    r,
                    dl_dec_r,
                    "-",
                    None,
                    false,
                    Some(UiAction::SetDesktopLyricsFontSize(
                        (dl_font - crate::desktop_lyrics::FONT_SIZE_STEP)
                            .max(crate::desktop_lyrics::FONT_SIZE_MIN),
                    )),
                );
                r.draw_mono_text(
                    &format!("{} px", dl_font.round() as u32),
                    dl_val_r,
                    12.6,
                    500,
                    Theme::ink(0.76),
                    TextAlign::Center,
                    true,
                );
                self.draw_ipad_pill_btn(
                    r,
                    dl_inc_r,
                    "+",
                    None,
                    false,
                    Some(UiAction::SetDesktopLyricsFontSize(
                        (dl_font + crate::desktop_lyrics::FONT_SIZE_STEP)
                            .min(crate::desktop_lyrics::FONT_SIZE_MAX),
                    )),
                );
                ry += 48.0;

                // Desktop Lyrics Overlay: Reset saved screen position
                Self::draw_ipad_divider(r, cx, cw, ry);
                let dl_pos_lbl = match self.settings.desktop_lyrics_pos {
                    Some([px, py]) => format!("{px}, {py}"),
                    None => i18n::translate_ui_text("默认位置").into_owned(),
                };
                self.draw_ipad_action_link_row(
                    r,
                    RectF::new(cx, ry, cw, 48.0),
                    "重置桌面歌词位置",
                    &dl_pos_lbl,
                    ios_blue,
                    false,
                    Some(UiAction::ResetDesktopLyricsPos),
                );
                ry += 48.0;

                // Desktop Lyrics Overlay: Progressive Disclosure (`桌面歌词样式与特效`)
                Self::draw_ipad_divider(r, cx, cw, ry);
                let dl_mode_zh = if self.settings.desktop_lyrics_single_line {
                    "单行紧凑"
                } else {
                    "双行歌词"
                };
                let dl_weight_zh =
                    crate::desktop_lyrics::font_weight_label_zh(self.settings.desktop_lyrics_font_weight);
                let dl_style_summary = format!(
                    "{} · {} · {}",
                    i18n::translate_ui_text(dl_mode_zh),
                    i18n::translate_ui_text(self.settings.desktop_lyrics_align.label_zh()),
                    i18n::translate_ui_text(dl_weight_zh),
                );
                self.draw_ipad_value_row(
                    r,
                    RectF::new(cx, ry, cw, 48.0),
                    "桌面歌词样式与特效",
                    &dl_style_summary,
                    Some(if dl_style_open {
                        SfIcon::ChevronDown
                    } else {
                        SfIcon::ChevronRight
                    }),
                    Some(UiAction::ToggleSettingsDisclosure(
                        settings_nav::SettingsDisclosureSection::DesktopLyricsStyle,
                    )),
                );
                ry += 48.0;

                if dl_style_open {
                    // 1. Word / Syllable Float toggle
                    Self::draw_ipad_divider(r, cx, cw, ry);
                    self.draw_ipad_toggle_row(
                        r,
                        RectF::new(cx, ry, cw, 48.0),
                        SettingsToggleId::LyricsDesktopFloat,
                        "逐字上浮",
                        "",
                        self.settings.desktop_lyrics_float_enabled,
                        UiAction::ToggleDesktopLyricsFloat,
                    );
                    ry += 48.0;

                    // 2. Optical Glow toggle
                    Self::draw_ipad_divider(r, cx, cw, ry);
                    self.draw_ipad_toggle_row(
                        r,
                        RectF::new(cx, ry, cw, 48.0),
                        SettingsToggleId::LyricsDesktopGlow,
                        "逐字光学发光",
                        "",
                        self.settings.desktop_lyrics_glow_enabled,
                        UiAction::ToggleDesktopLyricsGlow,
                    );
                    ry += 48.0;

                    // 3. Glow Intensity slider (only visible when glow is enabled)
                    if self.settings.desktop_lyrics_glow_enabled {
                        Self::draw_ipad_divider(r, cx, cw, ry);
                        let glow_v = crate::desktop_lyrics::clamp_glow_intensity(
                            self.settings.desktop_lyrics_glow_intensity,
                        );
                        r.draw_text(
                            "发光强度",
                            RectF::new(cx + 18.0, ry + 7.0, 200.0, 20.0),
                            13.6,
                            400,
                            Theme::text_primary(),
                            TextAlign::Left,
                            true,
                            false,
                        );
                        r.draw_mono_text(
                            &format!("{:.0}%", glow_v * 100.0),
                            RectF::new(cx + cw - 82.0, ry + 7.0, 64.0, 20.0),
                            12.2,
                            500,
                            Theme::text_secondary(),
                            TextAlign::Right,
                            true,
                        );
                        let gbar = RectF::new(cx + 22.0, ry + 36.0, (cw - 44.0).max(120.0), 4.0);
                        let ghit = RectF::new(gbar.x - 6.0, ry + 23.0, gbar.w + 12.0, 28.0);
                        let [sr, sg, sb] =
                            self.effective_theme_color_rgb(ThemeColorTarget::DesktopLyricsSung);
                        self.draw_ipad_slider_tinted(
                            r,
                            gbar,
                            ghit,
                            glow_v,
                            matches!(
                                self.active_drag,
                                Some(ActiveDrag::DesktopLyricsGlowIntensity(_))
                            ),
                            Color::rgb(sr, sg, sb),
                            UiAction::ScrubDesktopLyricsGlowIntensity(gbar),
                        );
                        ry += 54.0;
                    }

                    // 4. Multi-Vocal / Duet / Background Vocal toggle
                    Self::draw_ipad_divider(r, cx, cw, ry);
                    self.draw_ipad_toggle_row(
                        r,
                        RectF::new(cx, ry, cw, 54.0),
                        SettingsToggleId::LyricsDesktopMultiVocal,
                        "多声部与和声显示",
                        "区分合唱声部并同步显示背景和声逐字高亮",
                        self.settings.desktop_lyrics_multi_vocal_enabled,
                        UiAction::ToggleDesktopLyricsMultiVocal,
                    );
                    ry += 54.0;

                    // 5. Dual-line / Single-line segmented control
                    Self::draw_ipad_divider(r, cx, cw, ry);
                    r.draw_text(
                        "显示模式",
                        RectF::new(cx + 18.0, ry, 148.0, 52.0),
                        14.2,
                        400,
                        Theme::text_primary(),
                        TextAlign::Left,
                        true,
                        false,
                    );
                    let dl_mode_w = (cw - 184.0).clamp(210.0, 280.0);
                    self.draw_ipad_segmented(
                        r,
                        RectF::new(cx + cw - 18.0 - dl_mode_w, ry + 10.0, dl_mode_w, 32.0),
                        [
                            (
                                "双行歌词",
                                !self.settings.desktop_lyrics_single_line,
                                UiAction::SetDesktopLyricsSingleLine(false),
                            ),
                            (
                                "单行紧凑",
                                self.settings.desktop_lyrics_single_line,
                                UiAction::SetDesktopLyricsSingleLine(true),
                            ),
                        ],
                        11.8,
                        false,
                    );
                    ry += 52.0;

                    // 6. Show Translation toggle
                    Self::draw_ipad_divider(r, cx, cw, ry);
                    self.draw_ipad_toggle_row(
                        r,
                        RectF::new(cx, ry, cw, 48.0),
                        SettingsToggleId::LyricsDesktopTranslation,
                        "显示歌词翻译",
                        "",
                        self.settings.desktop_lyrics_show_translation,
                        UiAction::ToggleDesktopLyricsShowTranslation,
                    );
                    ry += 48.0;

                    // 7. Horizontal Alignment segmented control
                    Self::draw_ipad_divider(r, cx, cw, ry);
                    r.draw_text(
                        "对齐方式",
                        RectF::new(cx + 18.0, ry, 148.0, 52.0),
                        14.2,
                        400,
                        Theme::text_primary(),
                        TextAlign::Left,
                        true,
                        false,
                    );
                    let dl_align_w = (cw - 184.0).clamp(240.0, 326.0);
                    let align_items: [(Option<SfIcon>, &str, bool, UiAction); 3] =
                        std::array::from_fn(|i| {
                            let al = crate::desktop_lyrics::DesktopLyricsAlign::ALL[i];
                            let ic = match al {
                                crate::desktop_lyrics::DesktopLyricsAlign::Left => SfIcon::AlignLeft,
                                crate::desktop_lyrics::DesktopLyricsAlign::Center => {
                                    SfIcon::AlignCenter
                                }
                                crate::desktop_lyrics::DesktopLyricsAlign::Right => {
                                    SfIcon::AlignRight
                                }
                            };
                            (
                                Some(ic),
                                al.label_zh(),
                                self.settings.desktop_lyrics_align == al,
                                UiAction::SetDesktopLyricsAlign(al),
                            )
                        });
                    self.draw_ipad_segmented_icons(
                        r,
                        RectF::new(cx + cw - 18.0 - dl_align_w, ry + 9.0, dl_align_w, 34.0),
                        align_items,
                        11.8,
                        false,
                    );
                    ry += 52.0;

                    // 8. Font Weight segmented control (`400` / `600` / `700`)
                    Self::draw_ipad_divider(r, cx, cw, ry);
                    r.draw_text(
                        "字体粗细",
                        RectF::new(cx + 18.0, ry, 148.0, 52.0),
                        14.2,
                        400,
                        Theme::text_primary(),
                        TextAlign::Left,
                        true,
                        false,
                    );
                    let dl_w_norm =
                        crate::desktop_lyrics::clamp_font_weight(self.settings.desktop_lyrics_font_weight);
                    let dl_weight_w = (cw - 184.0).clamp(220.0, 300.0);
                    self.draw_ipad_segmented(
                        r,
                        RectF::new(cx + cw - 18.0 - dl_weight_w, ry + 10.0, dl_weight_w, 32.0),
                        [
                            (
                                "常规",
                                dl_w_norm == crate::desktop_lyrics::FONT_WEIGHT_REGULAR,
                                UiAction::SetDesktopLyricsFontWeight(
                                    crate::desktop_lyrics::FONT_WEIGHT_REGULAR,
                                ),
                            ),
                            (
                                "半粗",
                                dl_w_norm == crate::desktop_lyrics::FONT_WEIGHT_SEMIBOLD,
                                UiAction::SetDesktopLyricsFontWeight(
                                    crate::desktop_lyrics::FONT_WEIGHT_SEMIBOLD,
                                ),
                            ),
                            (
                                "粗体",
                                dl_w_norm == crate::desktop_lyrics::FONT_WEIGHT_BOLD,
                                UiAction::SetDesktopLyricsFontWeight(
                                    crate::desktop_lyrics::FONT_WEIGHT_BOLD,
                                ),
                            ),
                        ],
                        11.8,
                        false,
                    );
                    ry += 52.0;

                    // 9. Opacity slider (`35%..=100%`)
                    Self::draw_ipad_divider(r, cx, cw, ry);
                    let dl_op =
                        crate::desktop_lyrics::clamp_opacity(self.settings.desktop_lyrics_opacity);
                    r.draw_text(
                        "不透明度",
                        RectF::new(cx + 18.0, ry + 7.0, 200.0, 20.0),
                        13.6,
                        400,
                        Theme::text_primary(),
                        TextAlign::Left,
                        true,
                        false,
                    );
                    r.draw_mono_text(
                        &format!("{:.0}%", dl_op * 100.0),
                        RectF::new(cx + cw - 82.0, ry + 7.0, 64.0, 20.0),
                        12.2,
                        500,
                        Theme::text_secondary(),
                        TextAlign::Right,
                        true,
                    );
                    let obar = RectF::new(cx + 22.0, ry + 36.0, (cw - 44.0).max(120.0), 4.0);
                    let ohit = RectF::new(obar.x - 6.0, ry + 23.0, obar.w + 12.0, 28.0);
                    let op_norm = ((dl_op - crate::desktop_lyrics::OPACITY_MIN)
                        / (crate::desktop_lyrics::OPACITY_MAX - crate::desktop_lyrics::OPACITY_MIN))
                        .clamp(0.0, 1.0);
                    self.draw_ipad_slider(
                        r,
                        obar,
                        ohit,
                        op_norm,
                        matches!(self.active_drag, Some(ActiveDrag::DesktopLyricsOpacity(_))),
                        UiAction::ScrubDesktopLyricsOpacity(obar),
                    );
                    ry += 54.0;

                    // 10. Outline & Shadow toggle
                    Self::draw_ipad_divider(r, cx, cw, ry);
                    self.draw_ipad_toggle_row(
                        r,
                        RectF::new(cx, ry, cw, 48.0),
                        SettingsToggleId::LyricsDesktopOutline,
                        "文字描边与阴影",
                        "",
                        self.settings.desktop_lyrics_outline_enabled,
                        UiAction::ToggleDesktopLyricsOutline,
                    );
                    ry += 48.0;

                    // 11. Sung Highlight Color (curated presets + RGB + Reset to theme accent)
                    Self::draw_ipad_divider(r, cx, cw, ry);
                    ry = self.draw_theme_color_picker_block(
                        r,
                        cx,
                        ry,
                        cw,
                        ThemeColorTarget::DesktopLyricsSung,
                        "已唱歌词颜色",
                        DESKTOP_LYRICS_SUNG_SWATCHES,
                        false,
                        self.dl_sung_rgb_expanded,
                    );

                    // 12. Unsung Text Color (curated presets + RGB + Reset to crisp white)
                    Self::draw_ipad_divider(r, cx, cw, ry);
                    ry = self.draw_theme_color_picker_block(
                        r,
                        cx,
                        ry,
                        cw,
                        ThemeColorTarget::DesktopLyricsUnsung,
                        "未唱歌词颜色",
                        DESKTOP_LYRICS_UNSUNG_SWATCHES,
                        false,
                        self.dl_unsung_rgb_expanded,
                    );
                }

                // Row 1: Immersive mode toggle (always visible)
                Self::draw_ipad_divider(r, cx, cw, ry);
                self.draw_ipad_toggle_row(
                    r,
                    RectF::new(cx, ry, cw, 48.0),
                    SettingsToggleId::LyricsImmersive,
                    "歌词页沉浸模式",
                    "",
                    self.settings.lyrics_immersive_mode,
                    UiAction::ToggleLyricsImmersiveMode,
                );
                ry += 48.0;
                // Audio Quality Badge section (unified normal & narrow lyrics display)
                {
                    let qcfg = self.settings.lyrics_audio_quality_badge;
                    Self::draw_ipad_divider(r, cx, cw, ry);
                    self.draw_ipad_toggle_row(
                        r,
                        RectF::new(cx, ry, cw, 48.0),
                        SettingsToggleId::LyricsAudioQualityBadge,
                        "显示音质标识",
                        "",
                        qcfg.enabled,
                        UiAction::ToggleLyricsAudioQualityBadge,
                    );
                    ry += 48.0;

                    let q_dimmed = !qcfg.enabled;
                    let q_lbl_col = if q_dimmed { muted_46 } else { Theme::ink(0.86) };
                    let q_accent = if q_dimmed {
                        Color::rgb(46, 84, 134)
                    } else {
                        ios_blue
                    };

                    // Individual field toggles: [显示编码] [编码规格] [码率]
                    Self::draw_ipad_divider(r, cx, cw, ry);
                    let f_pill_w = 78.0f32;
                    let f_pill_gap = 8.0f32;
                    let f_total_w = f_pill_w * 3.0 + f_pill_gap * 2.0;
                    r.draw_text(
                        "音质显示内容",
                        RectF::new(
                            cx + 28.0,
                            ry,
                            (cw - 46.0 - f_total_w - 12.0).max(120.0),
                            48.0,
                        ),
                        13.4,
                        400,
                        q_lbl_col,
                        TextAlign::Left,
                        true,
                        false,
                    );
                    let mut fpx = cx + cw - 18.0 - f_total_w;
                    for (idx, lbl, is_on) in [
                        (0u8, "显示编码", qcfg.show_codec),
                        (1u8, "编码规格", qcfg.show_spec),
                        (2u8, "码率", qcfg.show_bitrate),
                    ] {
                        self.draw_ipad_pill_btn(
                            r,
                            RectF::new(fpx, ry + 11.0, f_pill_w, 26.0),
                            lbl,
                            is_on.then_some(q_accent),
                            false,
                            Some(UiAction::ToggleLyricsQualityField(idx)),
                        );
                        fpx += f_pill_w + f_pill_gap;
                    }
                    ry += 48.0;

                    // Selectable icon styles for Lossless & Hi-Res Lossless with live vector preview
                    let st_pill_w = 74.0f32;
                    let st_pill_gap = 6.0f32;
                    let st_total_w = st_pill_w * 4.0 + st_pill_gap * 3.0;
                    for (row_lbl, tier, current_style, is_hires) in [
                        (
                            "无损图标样式",
                            d2d_renderer::AudioQualityTier::Lossless,
                            qcfg.lossless_icon_style,
                            false,
                        ),
                        (
                            "高解析度无损图标",
                            d2d_renderer::AudioQualityTier::HiResLossless,
                            qcfg.hires_icon_style,
                            true,
                        ),
                    ] {
                        Self::draw_ipad_divider(r, cx, cw, ry);
                        r.draw_text(
                            row_lbl,
                            RectF::new(
                                cx + 28.0,
                                ry,
                                (cw - 46.0 - st_total_w - 10.0).max(110.0),
                                48.0,
                            ),
                            13.4,
                            400,
                            q_lbl_col,
                            TextAlign::Left,
                            true,
                            false,
                        );
                        let mut sx = cx + cw - 18.0 - st_total_w;
                        for style in d2d_renderer::QualityIconStyle::ALL {
                            let selected = current_style == style;
                            let pr = RectF::new(sx, ry + 10.0, st_pill_w, 28.0);
                            let hov = pr.contains(self.mouse_pos.0, self.mouse_pos.1);
                            let bg = if selected {
                                q_accent.with_alpha(if is_light { 0.16 } else { 0.28 })
                            } else if hov {
                                Theme::control_fill_hover()
                            } else {
                                Theme::control_fill()
                            };
                            let border = if selected {
                                q_accent.with_alpha(0.75)
                            } else {
                                Theme::control_border()
                            };
                            r.fill_rounded_rect(pr, 9.0, bg);
                            r.stroke_rounded_rect(pr, 9.0, border, 1.0);
                            let icon_col = if selected {
                                if is_light {
                                    q_accent
                                } else {
                                    Color::rgb(255, 255, 255)
                                }
                            } else {
                                q_lbl_col
                            };
                            let icon_w = match style {
                                d2d_renderer::QualityIconStyle::Wave
                                | d2d_renderer::QualityIconStyle::Badge => 19.0,
                                _ => 14.0,
                            };
                            r.draw_quality_tier_icon(
                                RectF::new(pr.x + 7.0, pr.center_y() - 6.5, icon_w, 13.0),
                                tier,
                                style,
                                icon_col,
                                qcfg.hires_icon_gold,
                            );
                            let tx = pr.x + 7.0 + icon_w + 4.0;
                            r.draw_text(
                                style.label(),
                                RectF::new(tx, pr.y, (pr.right() - 5.0 - tx).max(20.0), pr.h),
                                11.4,
                                if selected { 600 } else { 500 },
                                if selected {
                                    if is_light { q_accent } else { Color::rgb(255, 255, 255) }
                                } else {
                                    q_lbl_col
                                },
                                TextAlign::Left,
                                true,
                                false,
                            );
                            let act = if is_hires {
                                UiAction::SetLyricsHiResIconStyle(style)
                            } else {
                                UiAction::SetLyricsLosslessIconStyle(style)
                            };
                            self.hit_regions.push(HitRegion {
                                rect: pr,
                                action: act,
                            });
                            sx += st_pill_w + st_pill_gap;
                        }
                        ry += 48.0;
                    }

                    // Show icon toggle
                    Self::draw_ipad_divider(r, cx, cw, ry);
                    self.draw_ipad_toggle_row(
                        r,
                        RectF::new(cx, ry, cw, 48.0),
                        SettingsToggleId::LyricsQualityShowIcon,
                        "显示音质图标",
                        "",
                        qcfg.show_icon,
                        UiAction::ToggleLyricsQualityShowIcon,
                    );
                    ry += 48.0;

                    // Gold vs monochrome toggle for Hi-Res Lossless icon
                    Self::draw_ipad_divider(r, cx, cw, ry);
                    self.draw_ipad_toggle_row(
                        r,
                        RectF::new(cx, ry, cw, 48.0),
                        SettingsToggleId::LyricsHiResIconGold,
                        "高解析度无损图标使用金色",
                        "",
                        qcfg.hires_icon_gold,
                        UiAction::ToggleLyricsHiResIconGold,
                    );
                    ry += 48.0;

                    // Show border toggle (default OFF: borderless)
                    Self::draw_ipad_divider(r, cx, cw, ry);
                    self.draw_ipad_toggle_row(
                        r,
                        RectF::new(cx, ry, cw, 48.0),
                        SettingsToggleId::LyricsQualityShowBorder,
                        "显示音质标识边框",
                        "",
                        qcfg.show_border,
                        UiAction::ToggleLyricsQualityShowBorder,
                    );
                    ry += 48.0;

                    // Translucent fill opacity presets
                    Self::draw_ipad_divider(r, cx, cw, ry);
                    let op_specs: [(&str, u8); 4] = [
                        ("无填充", 0),
                        ("轻透", 10),
                        ("半透明", 20),
                        ("浓郁", 36),
                    ];
                    let op_w = 64.0f32;
                    let op_gap = 6.0f32;
                    let op_total = op_w * 4.0 + op_gap * 3.0;
                    r.draw_text(
                        "边框填充透明度",
                        RectF::new(
                            cx + 28.0,
                            ry,
                            (cw - 46.0 - op_total - 10.0).max(110.0),
                            48.0,
                        ),
                        13.4,
                        400,
                        q_lbl_col,
                        TextAlign::Left,
                        true,
                        false,
                    );
                    let mut opx = cx + cw - 18.0 - op_total;
                    for (lbl, pct) in op_specs {
                        let active = qcfg.fill_opacity_pct == pct;
                        self.draw_ipad_pill_btn(
                            r,
                            RectF::new(opx, ry + 11.0, op_w, 26.0),
                            lbl,
                            active.then_some(q_accent),
                            false,
                            Some(UiAction::SetLyricsQualityFillOpacity(pct)),
                        );
                        opx += op_w + op_gap;
                    }
                    ry += 48.0;

                    // Fill & border color presets with live color swatch dot
                    Self::draw_ipad_divider(r, cx, cw, ry);
                    let col_w = 56.0f32;
                    let col_gap = 5.0f32;
                    let col_total = col_w * 6.0 + col_gap * 5.0;
                    r.draw_text(
                        "边框与填充颜色",
                        RectF::new(
                            cx + 28.0,
                            ry,
                            (cw - 46.0 - col_total - 10.0).max(100.0),
                            48.0,
                        ),
                        13.4,
                        400,
                        q_lbl_col,
                        TextAlign::Left,
                        true,
                        false,
                    );
                    let mut cpx = cx + cw - 18.0 - col_total;
                    for fcol in d2d_renderer::QualityBadgeFillColor::ALL {
                        let selected = qcfg.fill_color == fcol;
                        let pr = RectF::new(cpx, ry + 11.0, col_w, 26.0);
                        let hov = pr.contains(self.mouse_pos.0, self.mouse_pos.1);
                        let bg = if selected {
                            q_accent.with_alpha(if is_light { 0.16 } else { 0.28 })
                        } else if hov {
                            Theme::control_fill_hover()
                        } else {
                            Theme::control_fill()
                        };
                        let border = if selected {
                            q_accent.with_alpha(0.78)
                        } else {
                            Theme::control_border()
                        };
                        r.fill_rounded_rect(pr, 9.0, bg);
                        r.stroke_rounded_rect(pr, 9.0, border, 1.0);
                        let sw_col = fcol.swatch_color();
                        r.fill_circle(pr.x + 10.0, pr.center_y(), 4.2, sw_col);
                        r.stroke_circle(
                            pr.x + 10.0,
                            pr.center_y(),
                            4.2,
                            Theme::ink(0.28),
                            0.7,
                        );
                        r.draw_text(
                            fcol.label(),
                            RectF::new(pr.x + 17.0, pr.y, pr.w - 19.0, pr.h),
                            10.6,
                            if selected { 600 } else { 500 },
                            if selected {
                                if is_light { q_accent } else { Color::rgb(255, 255, 255) }
                            } else {
                                q_lbl_col
                            },
                            TextAlign::Left,
                            true,
                            false,
                        );
                        self.hit_regions.push(HitRegion {
                            rect: pr,
                            action: UiAction::SetLyricsQualityFillColor(fcol),
                        });
                        cpx += col_w + col_gap;
                    }
                    ry += 48.0;
                }

                // Row 2: Auto-detect lyrics emphasis toggle (always visible)
                Self::draw_ipad_divider(r, cx, cw, ry);
                self.draw_ipad_toggle_row(
                    r,
                    RectF::new(cx, ry, cw, 48.0),
                    SettingsToggleId::LyricsAutoEmphasis,
                    "自动检测歌词强调",
                    "",
                    self.settings.lyrics_auto_emphasis,
                    UiAction::ToggleLyricsAutoEmphasis,
                );
                ry += 48.0;

                // Rows 3–4: Independent Emphasis Effect Chips (`[发光] [放大] [飘动]`)
                let tagged_fx = self.settings.lyrics_tagged_emphasis_fx;
                let auto_fx = self.settings.lyrics_auto_emphasis_fx;
                let auto_emph_on = self.settings.lyrics_auto_emphasis;
                let emph_pill_w = 68.0f32;
                let emph_pill_gap = 8.0f32;
                let emph_pills_total_w = emph_pill_w * 3.0 + emph_pill_gap * 2.0;
                for (row_title, fx_cfg, auto_detected, dimmed) in [
                    ("歌词标注强调效果", tagged_fx, false, false),
                    ("自动检测强调效果", auto_fx, true, !auto_emph_on),
                ] {
                    Self::draw_ipad_divider(r, cx, cw, ry);
                    let lbl_col = if dimmed {
                        muted_46
                    } else {
                        Theme::ink(0.86)
                    };
                    let active_accent = if dimmed {
                        Color::rgb(46, 84, 134)
                    } else {
                        ios_blue
                    };
                    r.draw_text(
                        row_title,
                        RectF::new(
                            cx + 28.0,
                            ry,
                            (cw - 46.0 - emph_pills_total_w - 12.0).max(140.0),
                            48.0,
                        ),
                        13.4,
                        400,
                        lbl_col,
                        TextAlign::Left,
                        true,
                        false,
                    );
                    let mut px = cx + cw - 18.0 - emph_pills_total_w;
                    for (eff_idx, lbl, is_on) in [
                        (0u8, "发光", fx_cfg.glow),
                        (1u8, "放大", fx_cfg.scale),
                        (2u8, "飘动", fx_cfg.float_lift),
                    ] {
                        self.draw_ipad_pill_btn(
                            r,
                            RectF::new(px, ry + 11.0, emph_pill_w, 26.0),
                            lbl,
                            is_on.then_some(active_accent),
                            false,
                            Some(UiAction::ToggleLyricsEmphasisFx {
                                auto_detected,
                                effect: eff_idx,
                            }),
                        );
                        px += emph_pill_w + emph_pill_gap;
                    }
                    ry += 48.0;
                }

                // Row 5: Lyrics Font Size (`75% - 150%`, always visible)
                Self::draw_ipad_divider(r, cx, cw, ry);
                let cur_scale = self
                    .settings
                    .lyrics_font_style
                    .lyrics_font_scale
                    .clamp(
                        d2d_renderer::LYRICS_FONT_SCALE_MIN,
                        d2d_renderer::LYRICS_FONT_SCALE_MAX,
                    );
                r.draw_text(
                    "歌词字体大小",
                    RectF::new(cx + 18.0, ry, 140.0, 56.0),
                    14.2,
                    400,
                    Theme::text_primary(),
                    TextAlign::Left,
                    true,
                    false,
                );
                let scale_dec_x = cx + 164.0;
                let scale_dec_r = RectF::new(scale_dec_x, ry + 15.0, 28.0, 26.0);
                self.draw_ipad_pill_btn(
                    r,
                    scale_dec_r,
                    "-",
                    None,
                    false,
                    Some(UiAction::SetLyricsFontScale(
                        (cur_scale - 0.05).max(d2d_renderer::LYRICS_FONT_SCALE_MIN),
                    )),
                );
                let scale_val_w = 54.0f32;
                let scale_inc_r = RectF::new(
                    cx + cw - 18.0 - scale_val_w - 8.0 - 28.0,
                    ry + 15.0,
                    28.0,
                    26.0,
                );
                let scale_bar_x = scale_dec_r.right() + 10.0;
                let scale_bar_w = (scale_inc_r.x - 10.0 - scale_bar_x).max(80.0);
                let scale_bar = RectF::new(scale_bar_x, ry + 26.0, scale_bar_w, 4.0);
                let scale_hit = RectF::new(scale_bar_x - 6.0, ry + 12.0, scale_bar_w + 12.0, 32.0);
                let scale_t = ((cur_scale - d2d_renderer::LYRICS_FONT_SCALE_MIN)
                    / (d2d_renderer::LYRICS_FONT_SCALE_MAX
                        - d2d_renderer::LYRICS_FONT_SCALE_MIN))
                    .clamp(0.0, 1.0);
                self.draw_ipad_slider(
                    r,
                    scale_bar,
                    scale_hit,
                    scale_t,
                    matches!(self.active_drag, Some(ActiveDrag::LyricsFontScale(_))),
                    UiAction::ScrubLyricsFontScale(scale_bar),
                );
                self.draw_ipad_pill_btn(
                    r,
                    scale_inc_r,
                    "+",
                    None,
                    false,
                    Some(UiAction::SetLyricsFontScale(
                        (cur_scale + 0.05).min(d2d_renderer::LYRICS_FONT_SCALE_MAX),
                    )),
                );
                r.draw_mono_text(
                    &format!("{}%", (cur_scale * 100.0).round() as u32),
                    RectF::new(scale_inc_r.right() + 8.0, ry + 15.0, scale_val_w, 26.0),
                    12.4,
                    500,
                    Theme::ink(0.72),
                    TextAlign::Right,
                    true,
                );
                ry += 56.0;

                // Row 6: Progressive Disclosure (`排版与字体`)
                Self::draw_ipad_divider(r, cx, cw, ry);
                let cur_weight = self.settings.lyrics_font_style.weight_preset();
                let has_custom_font = self.settings.lyrics_font_style.has_custom_font();
                let has_latin_custom_font =
                    self.settings.lyrics_font_style.has_latin_custom_font();
                let font_display_label =
                    |has_custom: bool, family: &str, path: &str| -> String {
                        if has_custom {
                            if family.trim().is_empty() {
                                std::path::Path::new(path)
                                    .file_stem()
                                    .and_then(|s| s.to_str())
                                    .map(|s| s.to_string())
                                    .unwrap_or_else(|| {
                                        i18n::translate_ui_text("自定义字体").into_owned()
                                    })
                            } else {
                                family.trim().to_string()
                            }
                        } else {
                            i18n::translate_ui_text("系统默认").into_owned()
                        }
                    };
                let custom_font_lbl = font_display_label(
                    has_custom_font,
                    &self.settings.lyrics_font_style.lyrics_custom_font_family,
                    &self.settings.lyrics_font_style.lyrics_custom_font_path,
                );
                let latin_font_lbl = font_display_label(
                    has_latin_custom_font,
                    &self
                        .settings
                        .lyrics_font_style
                        .lyrics_latin_custom_font_family,
                    &self
                        .settings
                        .lyrics_font_style
                        .lyrics_latin_custom_font_path,
                );
                let typo_summary = format!(
                    "{} · {} / {}",
                    i18n::translate_ui_text(cur_weight.label_zh()),
                    custom_font_lbl,
                    latin_font_lbl
                );
                self.draw_ipad_value_row(
                    r,
                    RectF::new(cx, ry, cw, 48.0),
                    "排版与字体",
                    &typo_summary,
                    Some(if typo_open {
                        SfIcon::ChevronDown
                    } else {
                        SfIcon::ChevronRight
                    }),
                    Some(UiAction::ToggleSettingsDisclosure(
                        settings_nav::SettingsDisclosureSection::LyricsTypography,
                    )),
                );
                ry += 48.0;

                if typo_open {
                    // Lyrics Font Weight (`Light / Regular / Medium / SemiBold / Bold / ExtraBold`)
                    Self::draw_ipad_divider(r, cx, cw, ry);
                    r.draw_text(
                        "歌词字体粗细",
                        RectF::new(cx + 18.0, ry + 9.0, 180.0, 22.0),
                        14.2,
                        400,
                        Theme::text_primary(),
                        TextAlign::Left,
                        true,
                        false,
                    );
                    r.draw_mono_text(
                        &format!("{}", cur_weight.as_u16()),
                        RectF::new(cx + cw - 78.0, ry + 10.0, 60.0, 20.0),
                        11.8,
                        500,
                        muted_50,
                        TextAlign::Right,
                        true,
                    );
                    let weight_items: [(&str, bool, UiAction); 6] = std::array::from_fn(|i| {
                        let preset = d2d_renderer::LyricsFontWeightPreset::ALL[i];
                        (
                            preset.label_zh(),
                            cur_weight == preset,
                            UiAction::SetLyricsFontWeight(preset),
                        )
                    });
                    self.draw_ipad_segmented(
                        r,
                        RectF::new(cx + 18.0, ry + 37.0, cw - 36.0, 32.0),
                        weight_items,
                        11.6,
                        false,
                    );
                    ry += 78.0;

                    // Lyrics Font Italic Toggle
                    Self::draw_ipad_divider(r, cx, cw, ry);
                    self.draw_ipad_toggle_row(
                        r,
                        RectF::new(cx, ry, cw, 48.0),
                        SettingsToggleId::LyricsItalic,
                        "歌词斜体显示",
                        "",
                        self.settings.lyrics_font_style.lyrics_font_italic,
                        UiAction::ToggleLyricsFontItalic,
                    );
                    ry += 48.0;

                    // Independent Chinese (base) and Western/Latin custom lyrics fonts
                    for (font_title, has_font, font_label, is_latin) in [
                        (
                            "中文歌词字体",
                            has_custom_font,
                            custom_font_lbl.as_str(),
                            false,
                        ),
                        (
                            "西文歌词字体",
                            has_latin_custom_font,
                            latin_font_lbl.as_str(),
                            true,
                        ),
                    ] {
                        Self::draw_ipad_divider(r, cx, cw, ry);
                        let reset_w = if has_font { 82.0f32 } else { 0.0f32 };
                        let import_w = 96.0f32;
                        let btns_total_w =
                            import_w + if has_font { reset_w + 8.0 } else { 0.0 };
                        r.draw_text(
                            font_title,
                            RectF::new(
                                cx + 18.0,
                                ry + 7.0,
                                (cw - btns_total_w - 48.0).max(120.0),
                                22.0,
                            ),
                            14.2,
                            400,
                            Theme::text_primary(),
                            TextAlign::Left,
                            true,
                            false,
                        );
                        r.draw_text(
                            font_label,
                            RectF::new(
                                cx + 18.0,
                                ry + 29.0,
                                (cw - btns_total_w - 48.0).max(120.0),
                                18.0,
                            ),
                            11.8,
                            500,
                            if has_font {
                                Theme::accent().with_alpha(0.92)
                            } else {
                                Theme::text_secondary()
                            },
                            TextAlign::Left,
                            true,
                            false,
                        );
                        let import_x = cx + cw - 18.0 - btns_total_w;
                        let import_action = if is_latin {
                            UiAction::ImportLyricsLatinCustomFont
                        } else {
                            UiAction::ImportLyricsCustomFont
                        };
                        self.draw_ipad_pill_btn(
                            r,
                            RectF::new(import_x, ry + 12.0, import_w, 30.0),
                            "导入字体...",
                            None,
                            false,
                            Some(import_action),
                        );
                        if has_font {
                            let reset_action = if is_latin {
                                UiAction::ResetLyricsLatinCustomFont
                            } else {
                                UiAction::ResetLyricsCustomFont
                            };
                            self.draw_ipad_pill_btn(
                                r,
                                RectF::new(import_x + import_w + 8.0, ry + 12.0, reset_w, 30.0),
                                "恢复默认",
                                None,
                                false,
                                Some(reset_action),
                            );
                        }
                        ry += 54.0;
                    }

                    Self::draw_ipad_divider(r, cx, cw, ry);
                    self.draw_language_font_settings(r, cx, ry, cw);
                    ry += self.language_font_height(cw);

                    // Latin lyrics letter spacing
                    Self::draw_ipad_divider(r, cx, cw, ry);
                    r.draw_text(
                        "英文歌词字间距",
                        RectF::new(cx + 18.0, ry, 180.0, 52.0),
                        14.2,
                        400,
                        Theme::text_primary(),
                        TextAlign::Left,
                        true,
                        false,
                    );
                    let sp_w = (cw - 216.0).min(340.0).max(220.0);
                    self.draw_ipad_segmented(
                        r,
                        RectF::new(cx + cw - 18.0 - sp_w, ry + 10.0, sp_w, 32.0),
                        [
                            (
                                "标准 (0 px)",
                                self.settings.lyrics_latin_letter_spacing
                                    == LyricsLatinLetterSpacing::Standard,
                                UiAction::SetLyricsLatinLetterSpacing(
                                    LyricsLatinLetterSpacing::Standard,
                                ),
                            ),
                            (
                                "紧凑 (-1 px)",
                                self.settings.lyrics_latin_letter_spacing
                                    == LyricsLatinLetterSpacing::Compact,
                                UiAction::SetLyricsLatinLetterSpacing(
                                    LyricsLatinLetterSpacing::Compact,
                                ),
                            ),
                            (
                                "更紧 (-2 px)",
                                self.settings.lyrics_latin_letter_spacing
                                    == LyricsLatinLetterSpacing::Tighter,
                                UiAction::SetLyricsLatinLetterSpacing(
                                    LyricsLatinLetterSpacing::Tighter,
                                ),
                            ),
                        ],
                        11.5,
                        false,
                    );
                    ry += 52.0;

                    // Auto-hide Traditional Chinese translation toggle
                    Self::draw_ipad_divider(r, cx, cw, ry);
                    self.draw_ipad_toggle_row(
                        r,
                        RectF::new(cx, ry, cw, 48.0),
                        SettingsToggleId::LyricsHideTradTrans,
                        "繁体歌词自动隐藏翻译",
                        "",
                        self.settings.lyrics_auto_hide_trad_zh_translation,
                        UiAction::ToggleLyricsAutoHideTradZhTranslation,
                    );
                    ry += 48.0;
                }

                // Row 7: Progressive Disclosure (`动效与刷新率`)
                Self::draw_ipad_divider(r, cx, cw, ry);
                let fps_part = match self.settings.lyrics_fps_cap {
                    FpsCap::Hz60 => "60 Hz".to_string(),
                    FpsCap::Hz72 => "72 Hz".to_string(),
                    FpsCap::Adaptive60_72 => i18n::translate_ui_text("自适应 [60/72]").into_owned(),
                    FpsCap::VSync => i18n::translate_ui_text("垂直同步").into_owned(),
                    FpsCap::Custom => {
                        format!("{} Hz", self.settings.lyrics_custom_fps.clamp(30, 360))
                    }
                };
                let lift_zh = match self.settings.lyrics_lift_distance {
                    LyricsLiftDistance::Small => "轻柔",
                    LyricsLiftDistance::Medium => "适中",
                    LyricsLiftDistance::Large => "明显",
                };
                let motion_summary = format!("{} · {}", fps_part, i18n::translate_ui_text(lift_zh));
                self.draw_ipad_value_row(
                    r,
                    RectF::new(cx, ry, cw, 48.0),
                    "动效与刷新率",
                    &motion_summary,
                    Some(if motion_open {
                        SfIcon::ChevronDown
                    } else {
                        SfIcon::ChevronRight
                    }),
                    Some(UiAction::ToggleSettingsDisclosure(
                        settings_nav::SettingsDisclosureSection::LyricsMotion,
                    )),
                );
                ry += 48.0;

                if motion_open {
                    // Lyrics FPS Cap
                    Self::draw_ipad_divider(r, cx, cw, ry);
                    let lyr_resolved = self
                        .settings
                        .lyrics_fps_cap
                        .resolved_label(mon_hz, self.settings.lyrics_custom_fps);
                    r.draw_text(
                        "歌词页面刷新率",
                        RectF::new(cx + 18.0, ry + 11.0, 220.0, 22.0),
                        14.5,
                        400,
                        Theme::text_primary(),
                        TextAlign::Left,
                        true,
                        false,
                    );
                    r.draw_text(
                        &format!("当前屏幕 {} Hz · 目标刷新率：{}", mon_hz, lyr_resolved),
                        RectF::new(cx + 220.0, ry + 12.0, cw - 238.0, 20.0),
                        11.8,
                        400,
                        muted_46,
                        TextAlign::Right,
                        true,
                        false,
                    );
                    let lyr_cap_items: [(&str, bool, UiAction); 5] = std::array::from_fn(|i| {
                        let cap = FpsCap::ALL[i];
                        (
                            cap.label(),
                            self.settings.lyrics_fps_cap == cap,
                            UiAction::SetLyricsFpsCap(cap),
                        )
                    });
                    self.draw_ipad_segmented(
                        r,
                        RectF::new(cx + 18.0, ry + 41.0, cw - 36.0, 32.0),
                        lyr_cap_items,
                        11.8,
                        false,
                    );
                    ry += 82.0;

                    if lyr_custom_open {
                        let cur_fps = self.settings.lyrics_custom_fps.clamp(30, 360);
                        let fps_row = compute_custom_fps_slider_row_layout(cx, ry, cw);
                        self.draw_ipad_pill_btn(
                            r,
                            fps_row.dec_r,
                            "-",
                            None,
                            false,
                            Some(UiAction::SetLyricsCustomFps(
                                cur_fps.saturating_sub(1).max(30),
                            )),
                        );
                        self.draw_ipad_slider(
                            r,
                            fps_row.bar_r,
                            fps_row.hit_r,
                            (cur_fps as f32 - 30.0) / 330.0,
                            matches!(self.active_drag, Some(ActiveDrag::LyricsCustomFps(_))),
                            UiAction::ScrubLyricsCustomFps(fps_row.bar_r),
                        );
                        self.draw_ipad_pill_btn(
                            r,
                            fps_row.inc_r,
                            "+",
                            None,
                            false,
                            Some(UiAction::SetLyricsCustomFps((cur_fps + 1).min(360))),
                        );
                        r.draw_mono_text(
                            &format!("{} Hz", cur_fps),
                            fps_row.val_r,
                            12.4,
                            500,
                            muted_62,
                            TextAlign::Right,
                            true,
                        );
                        ry += 40.0;
                    }

                    for (k, title, on, act) in [
                        (
                            SettingsToggleId::LyricsLimitUnfocusedFps,
                            "后台失焦时歌词页自动降频（60/72 自适应）",
                            self.settings.lyrics_limit_unfocused_fps,
                            UiAction::ToggleLyricsLimitUnfocusedFps,
                        ),
                        (
                            SettingsToggleId::LyricsFreeBlur,
                            "歌词页流动封面纹理 (FreeBlur)",
                            self.settings.lyrics_free_blur,
                            UiAction::ToggleLyricsBlurMode,
                        ),
                        (
                            SettingsToggleId::LyricsLatinByWord,
                            "西文歌词按词律动",
                            self.settings.lyrics_latin_by_word,
                            UiAction::ToggleLyricsLatinByWord,
                        ),
                        (
                            SettingsToggleId::LyricsLatinFloat,
                            "英文长词单字符飘动",
                            self.settings.lyrics_latin_long_word_float,
                            UiAction::ToggleLyricsLatinLongWordFloat,
                        ),
                        (
                            SettingsToggleId::LyricsFrontierWave,
                            "歌词进度边界弹性波浪",
                            self.settings.lyrics_frontier_wave,
                            UiAction::ToggleLyricsFrontierWave,
                        ),
                        (
                            SettingsToggleId::LyricsCjkShear,
                            "中文/日文等方块字扭曲动效",
                            self.settings.lyrics_cjk_wave_shear,
                            UiAction::ToggleLyricsCjkWaveShear,
                        ),
                        (
                            SettingsToggleId::LyricsEndHoldGlow,
                            "末尾停留整词渐亮",
                            self.settings.lyrics_end_hold_glow,
                            UiAction::ToggleLyricsEndHoldGlow,
                        ),
                        (
                            SettingsToggleId::LyricsBlurDownsample,
                            "未唱歌词轻度降采样节能",
                            self.settings.lyrics_blur_downsample,
                            UiAction::ToggleLyricsBlurDownsample,
                        ),
                    ] {
                        Self::draw_ipad_divider(r, cx, cw, ry);
                        self.draw_ipad_toggle_row(
                            r,
                            RectF::new(cx, ry, cw, 48.0),
                            k,
                            title,
                            "",
                            on,
                            act,
                        );
                        ry += 48.0;
                    }

                    Self::draw_ipad_divider(r, cx, cw, ry);
                    r.draw_text(
                        "歌词上浮距离",
                        RectF::new(cx + 18.0, ry, 180.0, 52.0),
                        14.2,
                        400,
                        Theme::text_primary(),
                        TextAlign::Left,
                        true,
                        false,
                    );
                    let ld_w = (cw - 216.0).min(300.0).max(200.0);
                    self.draw_ipad_segmented(
                        r,
                        RectF::new(cx + cw - 18.0 - ld_w, ry + 10.0, ld_w, 32.0),
                        [
                            (
                                "轻柔",
                                self.settings.lyrics_lift_distance == LyricsLiftDistance::Small,
                                UiAction::SetLyricsLiftDistance(LyricsLiftDistance::Small),
                            ),
                            (
                                "适中",
                                self.settings.lyrics_lift_distance == LyricsLiftDistance::Medium,
                                UiAction::SetLyricsLiftDistance(LyricsLiftDistance::Medium),
                            ),
                            (
                                "明显",
                                self.settings.lyrics_lift_distance == LyricsLiftDistance::Large,
                                UiAction::SetLyricsLiftDistance(LyricsLiftDistance::Large),
                            ),
                        ],
                        11.8,
                        false,
                    );
                    ry += 52.0;

                    Self::draw_ipad_divider(r, cx, cw, ry);
                    r.draw_text(
                        "非强调歌词附加发光 / 放大",
                        RectF::new(cx + 18.0, ry, 210.0, 52.0),
                        14.2,
                        400,
                        Theme::text_primary(),
                        TextAlign::Left,
                        true,
                        false,
                    );
                    let fx_w = (cw - 246.0).min(340.0).max(220.0);
                    self.draw_ipad_segmented(
                        r,
                        RectF::new(cx + cw - 18.0 - fx_w, ry + 10.0, fx_w, 32.0),
                        [
                            (
                                "关闭",
                                self.settings.lyrics_non_emphasis_effect
                                    == NonEmphasisLyricsEffect::None,
                                UiAction::SetLyricsNonEmphasisEffect(NonEmphasisLyricsEffect::None),
                            ),
                            (
                                "仅发光",
                                self.settings.lyrics_non_emphasis_effect
                                    == NonEmphasisLyricsEffect::GlowOnly,
                                UiAction::SetLyricsNonEmphasisEffect(
                                    NonEmphasisLyricsEffect::GlowOnly,
                                ),
                            ),
                            (
                                "仅放大",
                                self.settings.lyrics_non_emphasis_effect
                                    == NonEmphasisLyricsEffect::ScaleOnly,
                                UiAction::SetLyricsNonEmphasisEffect(
                                    NonEmphasisLyricsEffect::ScaleOnly,
                                ),
                            ),
                            (
                                "发光 + 放大",
                                self.settings.lyrics_non_emphasis_effect
                                    == NonEmphasisLyricsEffect::Both,
                                UiAction::SetLyricsNonEmphasisEffect(NonEmphasisLyricsEffect::Both),
                            ),
                        ],
                        11.5,
                        false,
                    );
                    ry += 52.0;

                    Self::draw_ipad_divider(r, cx, cw, ry);
                    r.draw_text(
                        "歌词背景渲染管线",
                        RectF::new(cx + 18.0, ry, 210.0, 52.0),
                        14.2,
                        400,
                        Theme::text_primary(),
                        TextAlign::Left,
                        true,
                        false,
                    );
                    let pipe_w = (cw - 246.0).min(280.0).max(196.0);
                    self.draw_ipad_segmented(
                        r,
                        RectF::new(cx + cw - 18.0 - pipe_w, ry + 10.0, pipe_w, 32.0),
                        [
                            (
                                "新版高精度",
                                self.settings.lyrics_aurora_pipeline
                                    == LyricsAuroraPipeline::HighPrecision,
                                UiAction::SetLyricsAuroraPipeline(
                                    LyricsAuroraPipeline::HighPrecision,
                                ),
                            ),
                            (
                                "经典轻量",
                                self.settings.lyrics_aurora_pipeline
                                    == LyricsAuroraPipeline::Legacy,
                                UiAction::SetLyricsAuroraPipeline(LyricsAuroraPipeline::Legacy),
                            ),
                        ],
                        11.8,
                        false,
                    );
                    ry += 52.0;
                }
                debug_assert!((ry - (cy + card_h)).abs() < 0.01);

                Self::draw_ipad_section_footer(
                    r,
                    cx,
                    cy + card_h,
                    cw,
                    "沉浸模式隐藏歌词页四角控件并在鼠标靠近时自动渐显；旧显卡或核显卡顿时可将背景渲染管线切为「经典轻量」即时降载。",
                    foot_h,
                );
            }
            y += sec_h;
        }
        y
    }

    fn draw_settings_subpage_visualizer(
        &mut self,
        r: &mut D2DRenderer,
        cx: f32,
        mut y: f32,
        cw: f32,
        view_h: f32,
    ) -> f32 {
        let is_light = Theme::is_light();
        let muted_62 = if is_light {
            Theme::text_secondary()
        } else {
            Color::rgba(255, 255, 255, 0.62)
        };
        let muted_46 = if is_light {
            Theme::text_muted()
        } else {
            Color::rgba(255, 255, 255, 0.46)
        };
        let mon_hz = self.current_monitor_hz.clamp(30, 500);
        let viz_custom_open = self.settings.viz_fps_cap == FpsCap::Custom;
        let viz_extra = if viz_custom_open { 40.0f32 } else { 0.0f32 };

        // --------------------------------------------------------------------
        // Section 7: 可视化与动态封面
        // --------------------------------------------------------------------
        {
            let card_h = 82.0 + viz_extra + 48.0 * 2.0 + 98.0;
            let foot_h = 32.0f32;
            let sec_h = 27.0 + card_h + 6.0 + foot_h + 14.0;
            if y + sec_h >= -60.0 && y <= view_h + 60.0 {
                let cy = Self::draw_ipad_section_header(r, cx, y, cw, "可视化与动态封面");
                let card = RectF::new(cx, cy, cw, card_h);
                Self::draw_ipad_card_box(r, card, false);
                let mut vy = cy;

                let viz_resolved = self
                    .settings
                    .viz_fps_cap
                    .resolved_label(mon_hz, self.settings.viz_custom_fps);
                r.draw_text(
                    "可视化页面刷新率",
                    RectF::new(cx + 18.0, vy + 11.0, 220.0, 22.0),
                    14.5,
                    400,
                    Theme::text_primary(),
                    TextAlign::Left,
                    true,
                    false,
                );
                r.draw_text(
                    &format!("当前屏幕 {} Hz · 目标刷新率：{}", mon_hz, viz_resolved),
                    RectF::new(cx + 220.0, vy + 12.0, cw - 238.0, 20.0),
                    11.8,
                    400,
                    muted_46,
                    TextAlign::Right,
                    true,
                    false,
                );
                let viz_cap_items: [(&str, bool, UiAction); 5] = std::array::from_fn(|i| {
                    let cap = FpsCap::ALL[i];
                    (
                        cap.label(),
                        self.settings.viz_fps_cap == cap,
                        UiAction::SetVizFpsCap(cap),
                    )
                });
                self.draw_ipad_segmented(
                    r,
                    RectF::new(cx + 18.0, vy + 41.0, cw - 36.0, 32.0),
                    viz_cap_items,
                    11.8,
                    false,
                );
                vy += 82.0;

                if viz_custom_open {
                    let cur_fps = self.settings.viz_custom_fps.clamp(30, 360);
                    let fps_row = compute_custom_fps_slider_row_layout(cx, vy, cw);
                    self.draw_ipad_pill_btn(
                        r,
                        fps_row.dec_r,
                        "-",
                        None,
                        false,
                        Some(UiAction::SetVizCustomFps(cur_fps.saturating_sub(1).max(30))),
                    );
                    self.draw_ipad_slider(
                        r,
                        fps_row.bar_r,
                        fps_row.hit_r,
                        (cur_fps as f32 - 30.0) / 330.0,
                        matches!(self.active_drag, Some(ActiveDrag::VizCustomFps(_))),
                        UiAction::ScrubVizCustomFps(fps_row.bar_r),
                    );
                    self.draw_ipad_pill_btn(
                        r,
                        fps_row.inc_r,
                        "+",
                        None,
                        false,
                        Some(UiAction::SetVizCustomFps((cur_fps + 1).min(360))),
                    );
                    r.draw_mono_text(
                        &format!("{} Hz", cur_fps),
                        fps_row.val_r,
                        12.4,
                        500,
                        muted_62,
                        TextAlign::Right,
                        true,
                    );
                    vy += 40.0;
                }

                Self::draw_ipad_divider(r, cx, cw, vy);
                self.draw_ipad_toggle_row(
                    r,
                    RectF::new(cx, vy, cw, 48.0),
                    SettingsToggleId::VisualLiveEqIcon,
                    "实时频谱播放图标",
                    "",
                    self.settings.live_eq_icon_spectrum,
                    UiAction::ToggleLiveEqIconSpectrum,
                );
                vy += 48.0;
                Self::draw_ipad_divider(r, cx, cw, vy);
                self.draw_ipad_toggle_row(
                    r,
                    RectF::new(cx, vy, cw, 48.0),
                    SettingsToggleId::VisualMotionArtwork,
                    "动态封面（实验性）",
                    "",
                    self.settings.motion_artwork_enabled,
                    UiAction::ToggleMotionArtwork,
                );
                vy += 48.0;
                Self::draw_ipad_divider(r, cx, cw, vy);
                r.draw_text(
                    "歌词页封面清晰度",
                    RectF::new(cx + 18.0, vy + 10.0, cw - 36.0, 20.0),
                    14.5,
                    400,
                    Theme::text_primary(),
                    TextAlign::Left,
                    true,
                    false,
                );
                r.draw_text(
                    "仅作用于歌词页（自动：2K 及以上物理分辨率关闭压缩，切歌时生效）",
                    RectF::new(cx + 18.0, vy + 31.0, cw - 36.0, 18.0),
                    11.8,
                    400,
                    muted_46,
                    TextAlign::Left,
                    true,
                    false,
                );
                self.draw_ipad_segmented(
                    r,
                    RectF::new(cx + 18.0, vy + 54.0, cw - 36.0, 32.0),
                    [
                        (
                            "自动",
                            self.settings.lyrics_cover_clarity == LyricsCoverClarityMode::Auto,
                            UiAction::SetLyricsCoverClarity(LyricsCoverClarityMode::Auto),
                        ),
                        (
                            "开启压缩",
                            self.settings.lyrics_cover_clarity == LyricsCoverClarityMode::Compressed,
                            UiAction::SetLyricsCoverClarity(LyricsCoverClarityMode::Compressed),
                        ),
                        (
                            "关闭压缩",
                            self.settings.lyrics_cover_clarity
                                == LyricsCoverClarityMode::Uncompressed,
                            UiAction::SetLyricsCoverClarity(LyricsCoverClarityMode::Uncompressed),
                        ),
                    ],
                    11.8,
                    false,
                );

                Self::draw_ipad_section_footer(
                    r,
                    cx,
                    cy + card_h,
                    cw,
                    "仅在主页与歌词页启用纯 Win32 硬件解码动态封面；关闭实时频谱播放图标可停用后台采样。",
                    foot_h,
                );
            }
            y += sec_h;
        }
        y
    }

    fn draw_settings_spatial_audio_disclosure(
        &mut self,
        r: &mut D2DRenderer,
        cx: f32,
        mut y: f32,
        cw: f32,
        view_h: f32,
    ) -> f32 {
        let is_light = Theme::is_light();
        let muted_56 = if is_light {
            Theme::text_secondary()
        } else {
            Color::rgba(255, 255, 255, 0.56)
        };
        let muted_46 = if is_light {
            Theme::text_muted()
        } else {
            Color::rgba(255, 255, 255, 0.46)
        };

        // --------------------------------------------------------------------
        // Section 8: Hidden-by-Default Spatial Audio & Flavor Disclosure
        // --------------------------------------------------------------------
        {
            let expanded_h = 56.0 + 54.0 + 52.0 + 72.0;
            let card_h = if self.show_advanced_spatial {
                48.0 + expanded_h
            } else {
                48.0
            };
            let sec_h = card_h + 22.0;
            if y + sec_h >= -60.0 && y <= view_h + 60.0 {
                let card = RectF::new(cx, y, cw, card_h);
                Self::draw_ipad_card_box(r, card, !self.show_advanced_spatial);

                self.draw_ipad_value_row(
                    r,
                    RectF::new(cx, y, cw, 48.0),
                    "空间音频与声场选项",
                    if self.show_advanced_spatial { "已展开" } else { "" },
                    Some(if self.show_advanced_spatial {
                        SfIcon::ChevronDown
                    } else {
                        SfIcon::ChevronRight
                    }),
                    Some(UiAction::ToggleAdvancedSpatialDisclosure),
                );

                if self.show_advanced_spatial {
                    let mut sy = y + 48.0;
                    Self::draw_ipad_divider(r, cx, cw, sy);

                    // Row A: Atmos mode (strictly inside `if self.show_advanced_spatial`)
                    let at_w = 248.0f32.min(cw - 176.0).max(180.0);
                    let at_text_w = (cw - 18.0 - 18.0 - at_w - 12.0).max(150.0);
                    r.draw_text(
                        "杜比全景声",
                        RectF::new(cx + 18.0, sy + 8.0, at_text_w, 21.0),
                        14.5,
                        400,
                        Theme::text_primary(),
                        TextAlign::Left,
                        true,
                        false,
                    );
                    r.draw_text(
                        "(搁置功能 大概率不能用)",
                        RectF::new(cx + 18.0, sy + 29.0, at_text_w, 18.0),
                        11.8,
                        400,
                        muted_46,
                        TextAlign::Left,
                        true,
                        false,
                    );
                    self.draw_ipad_segmented(
                        r,
                        RectF::new(cx + cw - 18.0 - at_w, sy + 12.0, at_w, 32.0),
                        [
                            ("自动", self.audio_prefs.dolby_atmos_setting == 10, UiAction::SetAtmosMode(10)),
                            ("始终开启", self.audio_prefs.dolby_atmos_setting == 20, UiAction::SetAtmosMode(20)),
                            ("关闭", self.audio_prefs.dolby_atmos_setting == 30, UiAction::SetAtmosMode(30)),
                        ],
                        12.0,
                        false,
                    );
                    sy += 56.0;
                    Self::draw_ipad_divider(r, cx, cw, sy);

                    // Row B: Binaural HRTF toggle + Bypass pill
                    self.draw_ipad_toggle_row(
                        r,
                        RectF::new(cx, sy, cw - 92.0, 54.0),
                        SettingsToggleId::SpatialHrtf,
                        "本地双耳空间渲染 (HRTF)",
                        "外化头影与早期反射渲染（需两路可用输出端点）",
                        self.binaural.active,
                        UiAction::ToggleBinauralEnabled,
                    );
                    let byp_btn = RectF::new(cx + cw - 18.0 - 78.0, sy + 13.0, 78.0, 28.0);
                    self.draw_ipad_pill_btn(
                        r,
                        byp_btn,
                        if self.binaural.config.bypass {
                            "直通中"
                        } else {
                            "直通对比"
                        },
                        if self.binaural.config.bypass {
                            Some(Theme::SIGNAL_AMBER)
                        } else {
                            None
                        },
                        false,
                        Some(UiAction::ToggleBinauralBypass),
                    );
                    sy += 54.0;
                    Self::draw_ipad_divider(r, cx, cw, sy);

                    // Row C: Spatial Flavor Presets
                    r.draw_text(
                        "声场风味预设",
                        RectF::new(cx + 18.0, sy, 128.0, 52.0),
                        14.2,
                        400,
                        Theme::text_primary(),
                        TextAlign::Left,
                        true,
                        false,
                    );
                    let sp_w = (cw - 166.0).min(360.0).max(220.0);
                    self.draw_ipad_segmented(
                        r,
                        RectF::new(cx + cw - 18.0 - sp_w, sy + 10.0, sp_w, 32.0),
                        [
                            (
                                "影院空间",
                                self.binaural.config.preset == "apple_spatial",
                                UiAction::SetBinauralPreset("apple_spatial".to_string()),
                            ),
                            (
                                "近场监听",
                                self.binaural.config.preset == "studio_nearfield",
                                UiAction::SetBinauralPreset("studio_nearfield".to_string()),
                            ),
                            (
                                "音乐厅",
                                self.binaural.config.preset == "concert_hall",
                                UiAction::SetBinauralPreset("concert_hall".to_string()),
                            ),
                            (
                                "人声聚焦",
                                self.binaural.config.preset == "intimate_vocal",
                                UiAction::SetBinauralPreset("intimate_vocal".to_string()),
                            ),
                        ],
                        11.6,
                        false,
                    );
                    sy += 52.0;
                    Self::draw_ipad_divider(r, cx, cw, sy);

                    // Row D: Spatial Width & Room Ambience flat sliders
                    let half_w = (cw - 56.0) * 0.5;
                    let cur_w = self.binaural.config.spatial_width.clamp(0.6, 1.6);
                    r.draw_text(
                        &format!("声场宽度  {:.2}x", cur_w),
                        RectF::new(cx + 18.0, sy + 12.0, half_w, 20.0),
                        12.4,
                        500,
                        muted_56,
                        TextAlign::Left,
                        true,
                        false,
                    );
                    let w_bar = RectF::new(cx + 18.0, sy + 42.0, half_w, 4.0);
                    let w_hit = RectF::new(w_bar.x - 4.0, sy + 30.0, w_bar.w + 8.0, 28.0);
                    self.draw_ipad_slider(
                        r,
                        w_bar,
                        w_hit,
                        (cur_w - 0.6) / 1.0,
                        matches!(self.active_drag, Some(ActiveDrag::BinauralWidth(_))),
                        UiAction::ScrubBinauralWidth(w_bar),
                    );

                    let rx0 = cx + cw * 0.5 + 10.0;
                    let cur_rm = self.binaural.config.room_ambience.clamp(0.0, 0.8);
                    r.draw_text(
                        &format!("房间混响  {:.0}%", cur_rm * 100.0),
                        RectF::new(rx0, sy + 12.0, half_w, 20.0),
                        12.4,
                        500,
                        muted_56,
                        TextAlign::Left,
                        true,
                        false,
                    );
                    let rm_bar = RectF::new(rx0, sy + 42.0, half_w, 4.0);
                    let rm_hit = RectF::new(rm_bar.x - 4.0, sy + 30.0, rm_bar.w + 8.0, 28.0);
                    self.draw_ipad_slider(
                        r,
                        rm_bar,
                        rm_hit,
                        cur_rm / 0.8,
                        matches!(self.active_drag, Some(ActiveDrag::BinauralRoom(_))),
                        UiAction::ScrubBinauralRoom(rm_bar),
                    );
                }
            }
            y += sec_h;
        }
        y
    }

    fn draw_settings_subpage_about(
        &mut self,
        r: &mut D2DRenderer,
        cx: f32,
        mut y: f32,
        cw: f32,
        view_h: f32,
    ) -> f32 {
        let is_light = Theme::is_light();
        let ios_blue = if is_light {
            Color::rgb(0, 113, 227)
        } else {
            Color::rgb(10, 132, 255)
        };

        // --------------------------------------------------------------------
        // Section 9: 关于与更新
        // --------------------------------------------------------------------
        {
            let has_dl = self.latest_release_info.is_some() || self.update_latest_url.is_some();
            let row_count = (if self.settings_window_view { 7 } else { 11 }) + usize::from(has_dl);
            let card_h = 48.0 * (row_count as f32);
            let foot_h = 42.0f32;
            let sec_h = 27.0 + card_h + 6.0 + foot_h + 14.0;
            if y + sec_h >= -60.0 && y <= view_h + 60.0 {
                let cy = Self::draw_ipad_section_header(r, cx, y, cw, "关于与更新");
                let card = RectF::new(cx, cy, cw, card_h);
                Self::draw_ipad_card_box(r, card, false);
                let mut ay = cy;

                self.draw_ipad_value_row(
                    r,
                    RectF::new(cx, ay, cw, 48.0),
                    "AM Light",
                    &format!("v{APP_VERSION} · MIT License"),
                    None,
                    None,
                );
                ay += 48.0;
                Self::draw_ipad_divider(r, cx, cw, ay);

                if !self.settings_window_view {
                    self.draw_proxy_rows(r, cx, ay, cw);
                    ay += 192.0;
                }
                self.draw_ipad_toggle_row(
                    r,
                    RectF::new(cx, ay, cw, 48.0),
                    SettingsToggleId::UpdaterAutoCheck,
                    "启动时自动检查更新",
                    "",
                    self.settings.auto_check_updates,
                    UiAction::ToggleAutoCheckUpdates,
                );
                ay += 48.0;
                Self::draw_ipad_divider(r, cx, cw, ay);

                self.draw_ipad_toggle_row(
                    r,
                    RectF::new(cx, ay, cw, 48.0),
                    SettingsToggleId::UpdaterAutoDownload,
                    "自动下载更新并在下次启动时静默安装",
                    "",
                    self.settings.auto_download_silent_install,
                    UiAction::ToggleAutoDownloadSilentInstall,
                );
                ay += 48.0;
                Self::draw_ipad_divider(r, cx, cw, ay);

                let chk_lbl = if self.update_checking {
                    "正在检查..."
                } else {
                    "检查更新"
                };
                let status_detail = self
                    .update_status_msg
                    .clone()
                    .unwrap_or_else(|| "GitHub Releases".to_string());
                self.draw_ipad_action_link_row(
                    r,
                    RectF::new(cx, ay, cw, 48.0),
                    chk_lbl,
                    &status_detail,
                    ios_blue,
                    false,
                    if self.update_checking {
                        None
                    } else {
                        Some(UiAction::CheckForUpdates)
                    },
                );
                ay += 48.0;

                let rel_tag = self
                    .latest_release_info
                    .as_ref()
                    .map(|rel| rel.tag.clone());
                if let Some(rel_tag) = rel_tag {
                    Self::draw_ipad_divider(r, cx, cw, ay);
                    self.draw_ipad_action_link_row(
                        r,
                        RectF::new(cx, ay, cw, 48.0),
                        "立即自动更新",
                        &rel_tag,
                        Theme::signal_green(),
                        true,
                        Some(UiAction::OpenUpdateAvailableModal),
                    );
                    ay += 48.0;
                } else if let Some(dl_url) = self.update_latest_url.clone() {
                    Self::draw_ipad_divider(r, cx, cw, ay);
                    self.draw_ipad_action_link_row(
                        r,
                        RectF::new(cx, ay, cw, 48.0),
                        "前往下载新版本",
                        "",
                        Theme::signal_green(),
                        true,
                        Some(UiAction::OpenUrl(dl_url)),
                    );
                    ay += 48.0;
                }

                Self::draw_ipad_divider(r, cx, cw, ay);
                let has_crash = crate::logger::has_recent_crash_log();
                self.draw_ipad_action_link_row(
                    r,
                    RectF::new(cx, ay, cw, 48.0),
                    "运行与崩溃日志",
                    if has_crash {
                        "存在崩溃记录"
                    } else {
                        "打开日志目录"
                    },
                    if has_crash {
                        Theme::signal_amber()
                    } else {
                        ios_blue
                    },
                    true,
                    Some(UiAction::OpenLogsFolder),
                );
                ay += 48.0;

                Self::draw_ipad_divider(r, cx, cw, ay);
                self.draw_ipad_action_link_row(
                    r,
                    RectF::new(cx, ay, cw, 48.0),
                    "GitHub 仓库",
                    "N20xDuli/AM-Light",
                    ios_blue,
                    true,
                    Some(UiAction::OpenUrl(
                        "https://github.com/N20xDuli/AM-Light".to_string(),
                    )),
                );
                ay += 48.0;

                Self::draw_ipad_divider(r, cx, cw, ay);
                self.draw_ipad_action_link_row(
                    r,
                    RectF::new(cx, ay, cw, 48.0),
                    "开源致谢 · AMExclusive",
                    "AntiOblivionis/AMExclusive · MIT",
                    ios_blue,
                    true,
                    Some(UiAction::OpenUrl(
                        "https://github.com/AntiOblivionis/AMExclusive".to_string(),
                    )),
                );

                Self::draw_ipad_section_footer(
                    r,
                    cx,
                    cy + card_h,
                    cw,
                    if self.settings_window_view { "" } else { PROXY_HINT },
                    foot_h,
                );
            }
            y += sec_h;
        }

        y
    }

}

/// Geometry for an inset-grouped settings slider row (`label | [-] | track | [+] | value`).
#[derive(Clone, Copy, Debug)]
pub(in crate::app_ui) struct SettingsSliderRowLayout {
    pub label_r: RectF,
    pub dec_r: RectF,
    pub bar_r: RectF,
    pub hit_r: RectF,
    pub inc_r: RectF,
    pub val_r: RectF,
}

/// Computes a right-anchored performance threshold slider row (`内存高压阈值` / `CPU 充裕上限`)
/// whose trailing percentage label aligns flush with the standard `18.0 DIP` right card inset.
pub(in crate::app_ui) fn compute_perf_threshold_slider_row_layout(
    cx: f32,
    py: f32,
    cw: f32,
) -> SettingsSliderRowLayout {
    const RIGHT_PAD: f32 = 18.0;
    const LABEL_X_INSET: f32 = 28.0;
    const BTN_W: f32 = 26.0;
    const BTN_H: f32 = 24.0;
    const VAL_W: f32 = 38.0;
    const VAL_GAP: f32 = 8.0;
    const BAR_GAP: f32 = 10.0;
    const MIN_BAR_W: f32 = 60.0;

    let val_x = cx + cw - RIGHT_PAD - VAL_W;
    let inc_x = val_x - VAL_GAP - BTN_W;
    let max_dec_x = inc_x - BAR_GAP - MIN_BAR_W - BAR_GAP - BTN_W;
    let dec_x = (cx + 186.0).min(max_dec_x).max(cx + 132.0);
    let bar_x = dec_x + BTN_W + BAR_GAP;
    let bar_w = (inc_x - BAR_GAP - bar_x).max(MIN_BAR_W);
    let label_x = cx + LABEL_X_INSET;
    let label_w = (dec_x - label_x - 10.0).max(96.0);

    SettingsSliderRowLayout {
        label_r: RectF::new(label_x, py, label_w, 44.0),
        dec_r: RectF::new(dec_x, py + 10.0, BTN_W, BTN_H),
        bar_r: RectF::new(bar_x, py + 20.0, bar_w, 4.0),
        hit_r: RectF::new(bar_x - 6.0, py + 6.0, bar_w + 12.0, 32.0),
        inc_r: RectF::new(inc_x, py + 10.0, BTN_W, BTN_H),
        val_r: RectF::new(val_x, py + 10.0, VAL_W, BTN_H),
    }
}

impl AppUi {
    pub(in crate::app_ui) const fn theme_color_block_height(
        show_alpha: bool,
        rgb_expanded: bool,
    ) -> f32 {
        76.0 + if show_alpha { 54.0 } else { 0.0 } + if rgb_expanded { 114.0 } else { 0.0 }
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::app_ui) fn draw_theme_color_picker_block(
        &mut self,
        r: &mut D2DRenderer,
        cx: f32,
        py: f32,
        cw: f32,
        target: ThemeColorTarget,
        title: &str,
        swatches: [([u8; 3], &str); 8],
        show_alpha: bool,
        rgb_expanded: bool,
    ) -> f32 {
        let is_light = self.active_theme_is_light();
        let custom_opt = match target {
            ThemeColorTarget::GlassTint => self.settings.liquid_glass_tint_rgb,
            ThemeColorTarget::DesktopLyricsSung => self.settings.desktop_lyrics_sung_color,
            ThemeColorTarget::DesktopLyricsUnsung => self.settings.desktop_lyrics_unsung_color,
            _ => {
                let role = target.as_role().unwrap_or(ThemeColorRole::Accent);
                self.settings.theme_palette(is_light).slot(role)
            }
        };
        let eff_rgb = self.effective_theme_color_rgb(target);
        let [cr, cg, cb] = eff_rgb;
        let preview_col = Color::rgb(cr, cg, cb);
        let hex_str = format!("#{cr:02X}{cg:02X}{cb:02X}");
        let top_guard = self.settings_top_guard_y();

        // Header line: title on left, [Hex/Auto readout] [RGB toggle] [Reset] packed on right
        r.draw_text(
            title,
            RectF::new(cx + 18.0, py + 9.0, 180.0, 22.0),
            14.2,
            400,
            Theme::text_primary(),
            TextAlign::Left,
            true,
            false,
        );

        let mut right_x = cx + cw - 18.0;
        if custom_opt.is_some() {
            let rst_w = 48.0f32;
            let rst_r = RectF::new(right_x - rst_w, py + 8.0, rst_w, 24.0);
            let hov = self.mouse_pos.1 >= top_guard && rst_r.contains(self.mouse_pos.0, self.mouse_pos.1);
            r.fill_rounded_rect(
                rst_r,
                12.0,
                if hov { Theme::control_fill_hover() } else { Theme::control_fill() },
            );
            r.stroke_rounded_rect(rst_r, 12.0, Theme::control_border(), 1.0);
            r.draw_text(
                "重置",
                rst_r,
                11.4,
                500,
                Theme::text_secondary(),
                TextAlign::Center,
                true,
                false,
            );
            self.hit_regions.push(HitRegion {
                rect: rst_r,
                action: UiAction::SetThemeColor(target, None),
            });
            right_x = rst_r.x - 6.0;
        }

        let rgb_w = 56.0f32;
        let rgb_r = RectF::new(right_x - rgb_w, py + 8.0, rgb_w, 24.0);
        let rgb_hov = self.mouse_pos.1 >= top_guard && rgb_r.contains(self.mouse_pos.0, self.mouse_pos.1);
        r.fill_rounded_rect(
            rgb_r,
            12.0,
            if rgb_expanded {
                Theme::accent_soft()
            } else if rgb_hov {
                Theme::control_fill_hover()
            } else {
                Theme::control_fill()
            },
        );
        r.stroke_rounded_rect(
            rgb_r,
            12.0,
            if rgb_expanded {
                Theme::accent().with_alpha(0.45)
            } else {
                Theme::control_border()
            },
            1.0,
        );
        r.draw_text(
            if rgb_expanded { "RGB ▴" } else { "RGB ▾" },
            rgb_r,
            11.2,
            600,
            if rgb_expanded {
                Theme::accent()
            } else {
                Theme::text_secondary()
            },
            TextAlign::Center,
            true,
            false,
        );
        self.hit_regions.push(HitRegion {
            rect: rgb_r,
            action: UiAction::ToggleThemeColorRgb(target),
        });
        right_x = rgb_r.x - 6.0;

        let is_auto_glass = target == ThemeColorTarget::GlassTint && custom_opt.is_none();
        let pill_w = if is_auto_glass { 64.0f32 } else { 94.0f32 };
        let pill_r = RectF::new(right_x - pill_w, py + 8.0, pill_w, 24.0);
        r.fill_rounded_rect(pill_r, 12.0, Theme::control_fill());
        r.stroke_rounded_rect(pill_r, 12.0, Theme::control_border(), 1.0);
        if is_auto_glass {
            r.draw_text(
                "自动",
                pill_r,
                11.4,
                500,
                Theme::text_secondary(),
                TextAlign::Center,
                true,
                false,
            );
        } else {
            r.fill_circle(pill_r.x + 12.0, pill_r.center_y(), 6.5, preview_col);
            r.stroke_rounded_rect(
                RectF::new(pill_r.x + 5.5, pill_r.center_y() - 6.5, 13.0, 13.0),
                6.5,
                Theme::ink(0.28),
                1.0,
            );
            r.draw_mono_text(
                &hex_str,
                RectF::new(pill_r.x + 22.0, pill_r.y, pill_r.w - 26.0, pill_r.h),
                11.2,
                600,
                Theme::text_primary(),
                TextAlign::Center,
                true,
            );
        }

        // Swatch strip (8 curated presets)
        let sw_sz = 24.0f32;
        let sw_gap = 12.0f32;
        let sw_y = py + 41.0;
        let mut sx = cx + 18.0;
        for (rgb, _name) in swatches {
            let sr = RectF::new(sx, sw_y, sw_sz, sw_sz);
            let default_rgb = target
                .as_role()
                .map(|role| CustomThemePalette::default().effective_rgb(role, is_light));
            let selected = match target {
                ThemeColorTarget::GlassTint | ThemeColorTarget::DesktopLyricsSung => {
                    custom_opt == Some(rgb)
                }
                ThemeColorTarget::DesktopLyricsUnsung => match custom_opt {
                    None => rgb == crate::desktop_lyrics::DEFAULT_UNSUNG_RGB,
                    Some(cur) => cur == rgb,
                },
                _ => match custom_opt {
                    None => default_rgb == Some(rgb),
                    Some(cur) => cur == rgb,
                },
            };
            let hov = self.mouse_pos.1 >= top_guard && sr.contains(self.mouse_pos.0, self.mouse_pos.1);
            let col = Color::rgb(rgb[0], rgb[1], rgb[2]);
            if selected {
                r.fill_circle(
                    sr.center_x(),
                    sr.center_y(),
                    sw_sz * 0.5 + 2.5,
                    Theme::ink(0.86),
                );
                r.fill_circle(
                    sr.center_x(),
                    sr.center_y(),
                    sw_sz * 0.5 + 0.6,
                    Theme::card_surface(),
                );
            }
            r.fill_circle(
                sr.center_x(),
                sr.center_y(),
                sw_sz * 0.5 - if selected { 1.4 } else { 0.0 },
                col,
            );
            r.stroke_rounded_rect(
                sr,
                sw_sz * 0.5,
                if hov && !selected {
                    Theme::ink(0.62)
                } else {
                    Theme::ink(0.20)
                },
                1.0,
            );
            let click_val = if (default_rgb == Some(rgb)
                && !matches!(
                    target,
                    ThemeColorTarget::GlassTint
                        | ThemeColorTarget::DesktopLyricsSung
                        | ThemeColorTarget::DesktopLyricsUnsung
                ))
                || (target == ThemeColorTarget::DesktopLyricsUnsung
                    && rgb == crate::desktop_lyrics::DEFAULT_UNSUNG_RGB)
            {
                None
            } else {
                Some(rgb)
            };
            self.hit_regions.push(HitRegion {
                rect: sr.inset(-3.0, -3.0),
                action: UiAction::SetThemeColor(target, click_val),
            });
            sx += sw_sz + sw_gap;
        }

        let mut cur_y = py + 76.0;

        if show_alpha {
            Self::draw_ipad_divider(r, cx, cw, cur_y);
            let cur_a = GlassUserTint::clamped_alpha(self.settings.liquid_glass_tint_alpha);
            r.draw_text(
                "底色浓度",
                RectF::new(cx + 18.0, cur_y + 7.0, 200.0, 20.0),
                13.4,
                400,
                Theme::text_primary(),
                TextAlign::Left,
                true,
                false,
            );
            r.draw_mono_text(
                &format!("{:.0}%", cur_a * 100.0),
                RectF::new(cx + cw - 82.0, cur_y + 7.0, 64.0, 20.0),
                12.2,
                500,
                Theme::text_secondary(),
                TextAlign::Right,
                true,
            );
            let bar = RectF::new(cx + 22.0, cur_y + 36.0, (cw - 44.0).max(120.0), 4.0);
            let hit = RectF::new(bar.x - 6.0, cur_y + 23.0, bar.w + 12.0, 28.0);
            self.draw_ipad_slider_tinted(
                r,
                bar,
                hit,
                cur_a / GlassUserTint::MAX_ALPHA,
                matches!(self.active_drag, Some(ActiveDrag::LiquidGlassTintAlpha(_))),
                preview_col,
                UiAction::ScrubLiquidGlassTintAlpha(bar),
            );
            cur_y += 54.0;
        }

        if rgb_expanded {
            Self::draw_ipad_divider(r, cx, cw, cur_y);
            let rgb_specs = [
                ("R", RgbChannel::R, cr, Color::rgb(255, 69, 58)),
                ("G", RgbChannel::G, cg, Color::rgb(48, 209, 88)),
                ("B", RgbChannel::B, cb, Color::rgb(10, 132, 255)),
            ];
            let mut ry = cur_y + 3.0;
            for (lbl, ch, val, tint) in rgb_specs {
                r.draw_mono_text(
                    lbl,
                    RectF::new(cx + 18.0, ry, 24.0, 36.0),
                    12.4,
                    700,
                    tint,
                    TextAlign::Left,
                    true,
                );
                let bar_x = cx + 48.0;
                let bar_w = (cw - 114.0).max(100.0);
                let bar = RectF::new(bar_x, ry + 16.0, bar_w, 4.0);
                let hit = RectF::new(bar.x - 6.0, ry + 4.0, bar.w + 12.0, 28.0);
                let dragging = matches!(
                    self.active_drag,
                    Some(ActiveDrag::ThemeColorChannel(t, c, _)) if t == target && c == ch
                );
                self.draw_ipad_slider_tinted(
                    r,
                    bar,
                    hit,
                    (val as f32) / 255.0,
                    dragging,
                    tint,
                    UiAction::ScrubThemeColorChannel(target, ch, bar),
                );
                r.draw_mono_text(
                    &format!("{val:>3}"),
                    RectF::new(cx + cw - 58.0, ry, 40.0, 36.0),
                    12.0,
                    500,
                    Theme::ink(0.72),
                    TextAlign::Right,
                    true,
                );
                ry += 36.0;
            }
            cur_y += 114.0;
        }

        cur_y
    }
}

/// Computes a right-anchored custom FPS slider row (`[-] | track | [+] | {} Hz`) whose trailing
/// Hz readout aligns flush with the standard `18.0 DIP` right card inset.
pub(in crate::app_ui) fn compute_custom_fps_slider_row_layout(
    cx: f32,
    ry: f32,
    cw: f32,
) -> SettingsSliderRowLayout {
    const EDGE_PAD: f32 = 18.0;
    const BTN_W: f32 = 28.0;
    const BTN_H: f32 = 26.0;
    const VAL_W: f32 = 62.0;
    const VAL_GAP: f32 = 8.0;
    const BAR_GAP: f32 = 10.0;
    const MIN_BAR_W: f32 = 60.0;

    let dec_x = cx + EDGE_PAD;
    let val_x = cx + cw - EDGE_PAD - VAL_W;
    let inc_x = val_x - VAL_GAP - BTN_W;
    let bar_x = dec_x + BTN_W + BAR_GAP;
    let bar_w = (inc_x - BAR_GAP - bar_x).max(MIN_BAR_W);

    SettingsSliderRowLayout {
        label_r: RectF::new(dec_x, ry + 4.0, 0.0, BTN_H),
        dec_r: RectF::new(dec_x, ry + 4.0, BTN_W, BTN_H),
        bar_r: RectF::new(bar_x, ry + 15.0, bar_w, 4.0),
        hit_r: RectF::new(bar_x - 6.0, ry + 1.0, bar_w + 12.0, 32.0),
        inc_r: RectF::new(inc_x, ry + 4.0, BTN_W, BTN_H),
        val_r: RectF::new(val_x, ry + 4.0, VAL_W, BTN_H),
    }
}

/// One-line description of what the active 3-tier visual render profile does (zh-CN source;
/// translated at draw time via `i18n::translate_ui_text`).
pub(in crate::app_ui) const fn visual_render_tier_description(tier: VisualRenderTier) -> &'static str {
    match tier {
        VisualRenderTier::Lossless => "高：完整液态玻璃折射与色散采样，保留原始画质（不影响歌词）",
        VisualRenderTier::Balanced => "中：视觉接近无损，适度降低液态玻璃 GPU 占用（不影响歌词）",
        VisualRenderTier::Eco => "低（默认）：轻量液态玻璃采样，更省电流畅（不影响歌词）",
    }
}
