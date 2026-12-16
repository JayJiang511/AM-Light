use super::*;

impl AppUi {
    pub(in crate::app_ui) fn draw_playlist_transfer_modal(&mut self, r: &mut D2DRenderer, win_rect: RectF) {
        let is_closing = self.transfer_modal.is_none();
        let Some(tm) = (if is_closing {
            self.closing_transfer_modal.take()
        } else {
            self.transfer_modal.take()
        }) else {
            return;
        };
        let open_t = if self.settings.reduce_motion {
            if is_closing { 0.0 } else { 1.0 }
        } else {
            self.transfer_modal_open_spring.value
        };
        if open_t <= 0.012 {
            if !is_closing {
                self.transfer_modal = Some(tm);
            }
            return;
        }
        let scrim_a = open_t.clamp(0.0, 1.0);
        let hit_mark = self.hit_regions.len();
        let is_light = Theme::is_light();

        // Backdrop dimming scrim
        r.fill_rect(win_rect, Theme::scrim(0.56 * scrim_a));
        if !is_closing {
            self.hit_regions.push(HitRegion {
                rect: win_rect,
                action: if tm.running {
                    UiAction::SwallowClick
                } else {
                    UiAction::ClosePlaylistTransferModal
                },
            });
        }

        let is_am_target = tm.target_backend.is_apple_music();
        let mw = 560.0f32.min(win_rect.w - 40.0);
        let mh = if is_am_target { 392.0f32 } else { 314.0f32 };
        let modal = RectF::new(
            win_rect.center_x() - mw * 0.5,
            win_rect.center_y() - mh * 0.5,
            mw,
            mh,
        );
        if !is_closing {
            self.hit_regions.push(HitRegion {
                rect: modal,
                action: UiAction::SwallowClick,
            });
        }
        let morph = compute_popover_morph(modal, RectF::default(), 20.0, open_t, is_closing, true);
        r.draw_liquid_glass_ex(
            morph.rect,
            morph.radius,
            22.0,
            if is_light {
                Color::rgba(252, 252, 255, 0.80)
            } else {
                Color::rgba(24, 26, 34, 0.28)
            },
            Theme::glass_rim_light(),
            morph.glass_alpha,
            morph.shadow_scale,
            morph.blur_boost,
            self.glass_off(),
        );
        if morph.content_alpha <= 0.015 {
            if is_closing {
                self.hit_regions.truncate(hit_mark);
                self.closing_transfer_modal = Some(tm);
            } else {
                self.transfer_modal = Some(tm);
            }
            return;
        }
        let morph_guard = self.begin_popover_morph_content(r, modal, &morph);

        let px = modal.x + 24.0;
        let pw = modal.w - 48.0;
        r.draw_text(
            "跨平台歌单复制",
            RectF::new(px, modal.y + 20.0, pw, 26.0),
            19.0,
            700,
            Theme::text_primary(),
            TextAlign::Left,
            true,
            false,
        );
        r.draw_text(
            &format!("源歌单：「{}」 · 共 {} 首歌曲", tm.source_title, tm.total),
            RectF::new(px, modal.y + 50.0, pw, 20.0),
            13.0,
            400,
            Theme::text_secondary(),
            TextAlign::Left,
            true,
            false,
        );

        r.draw_text(
            "选择目标平台：",
            RectF::new(px, modal.y + 84.0, pw, 18.0),
            12.2,
            600,
            Theme::text_muted(),
            TextAlign::Left,
            true,
            false,
        );

        let targets = [
            (PlaybackBackend::AppleMusicNative, "Apple Music 云端歌单"),
            (PlaybackBackend::NetEase, "网易云云端歌单"),
            (PlaybackBackend::QQMusic, "QQ 音乐匹配队列"),
            (PlaybackBackend::Spotify, "Spotify 歌单"),
        ];
        let gap = 8.0;
        let bw = (pw - gap * 3.0) / 4.0;
        let mut bx = px;
        for (be, lbl) in targets {
            let br = RectF::new(bx, modal.y + 108.0, bw, 34.0);
            let sel = tm.target_backend == be;
            let hov = !tm.running && br.contains(self.mouse_pos.0, self.mouse_pos.1);
            r.draw_liquid_glass_button(
                br,
                10.0,
                if sel {
                    GlassBtnVariant::Tinted(be.accent_color())
                } else {
                    GlassBtnVariant::Regular
                },
                hov,
                self.mouse_down,
                self.mouse_pos,
                self.glass_off(),
            );
            r.draw_text(
                lbl,
                br.inset(4.0, 0.0),
                11.0,
                if sel || hov { 600 } else { 500 },
                if sel {
                    Theme::on_accent(be.accent_color())
                } else {
                    Theme::text_primary()
                },
                TextAlign::Center,
                true,
                false,
            );
            if !tm.running {
                self.hit_regions.push(HitRegion {
                    rect: br,
                    action: UiAction::SelectTransferTarget(be),
                });
            }
            bx += bw + gap;
        }

        let mut status_y = modal.y + 158.0;
        if is_am_target {
            let opt_r = RectF::new(px, status_y, pw, 58.0);
            let opt_hov = !tm.running && opt_r.contains(self.mouse_pos.0, self.mouse_pos.1);
            let is_on = tm.fallback_download_to_am_library;
            r.fill_rounded_rect(
                opt_r,
                12.0,
                Theme::ink(if opt_hov { 0.09 } else { 0.055 }),
            );
            r.stroke_rounded_rect(
                opt_r,
                12.0,
                if is_on {
                    Theme::accent().with_alpha(0.42)
                } else {
                    Theme::ink(0.09)
                },
                1.0,
            );
            r.draw_text(
                "多源上传资料库 (实验性)",
                RectF::new(opt_r.x + 14.0, opt_r.y + 9.0, opt_r.w - 72.0, 19.0),
                12.8,
                600,
                Theme::text_primary(),
                TextAlign::Left,
                true,
                false,
            );
            r.draw_text(
                "未命中自动下载 · NCM解密 · FLAC转ALAC · 写入资料库目录（测试阶段）",
                RectF::new(opt_r.x + 14.0, opt_r.y + 30.0, opt_r.w - 72.0, 18.0),
                11.0,
                400,
                Theme::text_secondary(),
                TextAlign::Left,
                true,
                false,
            );
            // Crisp iPadOS pill toggle switch
            let sw = RectF::new(opt_r.right() - 52.0, opt_r.center_y() - 11.0, 38.0, 22.0);
            r.fill_rounded_rect(
                sw,
                11.0,
                if is_on {
                    Color::rgba(52, 199, 89, 0.96)
                } else {
                    Theme::ink(0.18)
                },
            );
            let knob_x = if is_on { sw.right() - 11.0 } else { sw.x + 11.0 };
            if is_light && r.surface_style() != UiSurfaceStyle::FrostedGlass {
                r.fill_circle(knob_x, sw.center_y() + 0.8, 8.7, Color::rgba(0, 0, 0, 0.07));
            }
            r.fill_circle(knob_x, sw.center_y(), 8.4, Color::rgb(255, 255, 255));
            if !tm.running {
                self.hit_regions.push(HitRegion {
                    rect: opt_r,
                    action: UiAction::ToggleTransferFallbackUpload,
                });
            }
            status_y += 70.0;
        }

        // Auth readiness / progress / result status box
        let status_r = RectF::new(px, status_y, pw, 78.0);
        r.fill_rounded_rect(status_r, 12.0, Theme::ink(0.055));
        if tm.running {
            let progress_num = tm.completed.max(tm.matched);
            let pct = if tm.total > 0 {
                ((progress_num as f32) / (tm.total as f32)).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let run_hdr = if tm.fallback_imported > 0 || tm.fallback_failed > 0 {
                format!(
                    "正在补录未命中歌曲... 曲库命中 {}/{} · 转码导入 {} 首",
                    tm.matched, tm.total, tm.fallback_imported
                )
            } else {
                format!("正在匹配歌曲... 已命中 {}/{}", tm.matched, tm.total)
            };
            r.draw_text(
                &run_hdr,
                RectF::new(status_r.x + 14.0, status_r.y + 10.0, status_r.w - 28.0, 18.0),
                12.5,
                600,
                Theme::text_primary(),
                TextAlign::Left,
                true,
                false,
            );
            r.draw_text(
                &tm.current_track_name,
                RectF::new(status_r.x + 14.0, status_r.y + 32.0, status_r.w - 28.0, 16.0),
                11.5,
                400,
                Theme::text_secondary(),
                TextAlign::Left,
                true,
                false,
            );
            let bar = RectF::new(status_r.x + 14.0, status_r.y + 58.0, status_r.w - 28.0, 6.0);
            r.fill_rounded_rect(bar, 3.0, Theme::ink(0.14));
            let sweep_w = (bar.w * pct.max(0.06)).min(bar.w);
            r.fill_rounded_rect(
                RectF::new(bar.x, bar.y, sweep_w, bar.h),
                3.0,
                tm.target_backend.accent_color(),
            );
        } else if let Some(ref err) = tm.error_msg {
            r.draw_text(
                err,
                status_r.inset(14.0, 10.0),
                12.2,
                500,
                Theme::accent(),
                TextAlign::Left,
                false,
                true,
            );
        } else if let Some(ref ok_msg) = tm.result_msg {
            r.draw_text(
                ok_msg,
                status_r.inset(14.0, 10.0),
                12.2,
                600,
                Theme::signal_green(),
                TextAlign::Left,
                false,
                true,
            );
        } else {
            let ready_hint = match tm.target_backend {
                PlaybackBackend::AppleMusicNative | PlaybackBackend::AppleMusicWeb => {
                    if self.settings.user_token.trim().is_empty() && !tm.fallback_download_to_am_library {
                        "提示：尚未绑定 Apple Music Media-User-Token，请先前往「设置」绑定后再复制。"
                    } else if tm.fallback_download_to_am_library {
                        "已开启未命中自动补录：曲库命中的歌曲直接写入云端歌单，未命中歌曲自动下载并转为 ALAC/MP3 导入 Apple Music 资料库。"
                    } else {
                        "已连接 Apple Music 账号：将自动逐首匹配曲库歌曲并新建 Apple Music 云端歌单。"
                    }
                }
                PlaybackBackend::NetEase => {
                    if self.settings.netease_cookie.trim().is_empty() {
                        "提示：尚未登录网易云音乐账号，请先前往「设置」扫码或粘贴 Cookie 登录。"
                    } else {
                        "已连接网易云音乐账号：将自动逐首匹配网易云曲库并新建云端歌单。"
                    }
                }
                PlaybackBackend::Spotify => {
                    if self.settings.spotify_token.trim().is_empty()
                        && !spotify_api::has_saved_session()
                    {
                        "提示：尚未登录 Spotify 账号，将先在 Spotify 曲库逐首匹配（登录后可自动写入云端歌单）。"
                    } else {
                        "已连接 Spotify 账号：将自动逐首匹配 Spotify 曲库并新建云端歌单。"
                    }
                }
                _ => "将在 QQ 音乐全库逐首匹配并生成可一键切换直出播放的跨平台队列。",
            };
            r.draw_text(
                ready_hint,
                status_r.inset(14.0, 12.0),
                12.0,
                400,
                Theme::text_secondary(),
                TextAlign::Left,
                false,
                true,
            );
        }

        // Bottom Action Buttons (Cancel remains interactive while running to immediately abort workers!)
        // Layout uses `compute_transfer_modal_bottom_buttons` so 「同步至 Apple Music」 ALWAYS renders with zero overlap!
        let has_fallback = tm.done && tm.fallback_imported > 0;
        let has_matched = tm.done && !tm.matched_tracks.is_empty();
        let btns = compute_transfer_modal_bottom_buttons(modal, has_fallback, has_matched, tm.running);
        let close_btn = btns.close_btn;
        let close_hov = close_btn.contains(self.mouse_pos.0, self.mouse_pos.1);
        r.draw_liquid_glass_button(
            close_btn,
            10.0,
            if tm.running {
                GlassBtnVariant::Tinted(Theme::accent())
            } else {
                GlassBtnVariant::Regular
            },
            close_hov,
            self.mouse_down,
            self.mouse_pos,
            self.glass_off(),
        );
        r.draw_text(
            if tm.done {
                "完成"
            } else if tm.running {
                "停止并关闭"
            } else {
                "取消"
            },
            close_btn,
            12.8,
            500,
            if tm.running {
                Color::rgb(255, 255, 255)
            } else {
                Theme::text_primary()
            },
            TextAlign::Center,
            true,
            false,
        );
        self.hit_regions.push(HitRegion {
            rect: close_btn,
            action: UiAction::ClosePlaylistTransferModal,
        });

        if let Some(dir_btn) = btns.dir_btn {
            let dir_hov = dir_btn.contains(self.mouse_pos.0, self.mouse_pos.1);
            r.draw_liquid_glass_button(
                dir_btn,
                10.0,
                GlassBtnVariant::Regular,
                dir_hov,
                self.mouse_down,
                self.mouse_pos,
                self.glass_off(),
            );
            r.draw_text(
                "打开导入目录",
                dir_btn,
                12.0,
                500,
                Theme::text_primary(),
                TextAlign::Center,
                true,
                false,
            );
            self.hit_regions.push(HitRegion {
                rect: dir_btn,
                action: UiAction::OpenAmAutoAddFolder,
            });
        }

        if let Some(sync_btn) = btns.sync_btn {
            let sync_hov = sync_btn.contains(self.mouse_pos.0, self.mouse_pos.1);
            r.draw_liquid_glass_button(
                sync_btn,
                10.0,
                GlassBtnVariant::Tinted(Theme::accent()),
                sync_hov,
                self.mouse_down,
                self.mouse_pos,
                self.glass_off(),
            );
            r.draw_text(
                "同步至 Apple Music",
                sync_btn,
                12.0,
                600,
                Color::rgb(255, 255, 255),
                TextAlign::Center,
                true,
                false,
            );
            self.hit_regions.push(HitRegion {
                rect: sync_btn,
                action: UiAction::SyncAmLibraryAndVerify {
                    playlist_id: tm.created_playlist_id.clone(),
                },
            });
        }

        if let Some(play_btn) = btns.play_btn {
            let play_hov = play_btn.contains(self.mouse_pos.0, self.mouse_pos.1);
            let target_acc = tm.target_backend.accent_color();
            r.draw_liquid_glass_button(
                play_btn,
                10.0,
                GlassBtnVariant::Tinted(target_acc),
                play_hov,
                self.mouse_down,
                self.mouse_pos,
                self.glass_off(),
            );
            r.draw_text(
                "切换平台并播放",
                play_btn,
                12.4,
                600,
                Theme::on_accent(target_acc),
                TextAlign::Center,
                true,
                false,
            );
            self.hit_regions.push(HitRegion {
                rect: play_btn,
                action: UiAction::PlayTransferMatchedTracks,
            });
        } else if !tm.running && !tm.done {
            let go_btn = RectF::new(modal.right() - 24.0 - 156.0, modal.bottom() - 52.0, 156.0, 34.0);
            let go_hov = go_btn.contains(self.mouse_pos.0, self.mouse_pos.1);
            let target_acc = tm.target_backend.accent_color();
            r.draw_liquid_glass_button(
                go_btn,
                10.0,
                GlassBtnVariant::Tinted(target_acc),
                go_hov,
                self.mouse_down,
                self.mouse_pos,
                self.glass_off(),
            );
            r.draw_text(
                "开始跨平台复制",
                go_btn,
                13.0,
                600,
                Theme::on_accent(target_acc),
                TextAlign::Center,
                true,
                false,
            );
            self.hit_regions.push(HitRegion {
                rect: go_btn,
                action: UiAction::StartPlaylistTransfer,
            });
        }
        Self::end_popover_morph_content(r, morph_guard);
        if is_closing {
            self.hit_regions.truncate(hit_mark);
            self.closing_transfer_modal = Some(tm);
        } else {
            self.transfer_modal = Some(tm);
        }
    }

    // ========================================================================
    // Apple-Style Update Available & Post-Update What's New (更新概要) Modals
    // ========================================================================
    pub(in crate::app_ui) fn draw_update_available_modal(&mut self, r: &mut D2DRenderer, win_rect: RectF) {
        let is_closing = self.update_modal.is_none();
        let Some(modal_st) = (if is_closing {
            self.closing_update_modal.take()
        } else {
            self.update_modal.take()
        }) else {
            return;
        };
        let open_t = if self.settings.reduce_motion {
            if is_closing { 0.0 } else { 1.0 }
        } else {
            self.update_modal_open_spring.value
        };
        if open_t <= 0.012 {
            if !is_closing {
                self.update_modal = Some(modal_st);
            }
            return;
        }
        let scrim_a = open_t.clamp(0.0, 1.0);
        let hit_mark = self.hit_regions.len();
        let is_light = Theme::is_light();

        // Backdrop dimming scrim
        r.fill_rect(win_rect, Theme::scrim(0.58 * scrim_a));
        if !is_closing {
            self.hit_regions.push(HitRegion {
                rect: win_rect,
                action: if modal_st.downloading {
                    UiAction::SwallowClick
                } else {
                    UiAction::CloseUpdateModal
                },
            });
        }

        let mw = 516.0f32.min(win_rect.w - 40.0);
        let mh = 376.0f32.min(win_rect.h - 48.0).max(310.0);
        let modal = RectF::new(
            win_rect.center_x() - mw * 0.5,
            win_rect.center_y() - mh * 0.5,
            mw,
            mh,
        );
        if !is_closing {
            self.hit_regions.push(HitRegion {
                rect: modal,
                action: UiAction::SwallowClick,
            });
        }
        let morph = compute_popover_morph(modal, RectF::default(), 20.0, open_t, is_closing, true);
        r.draw_liquid_glass_ex(
            morph.rect,
            morph.radius,
            22.0,
            if is_light {
                Color::rgba(252, 252, 255, 0.80)
            } else {
                Color::rgba(24, 26, 34, 0.28)
            },
            Theme::glass_rim_light(),
            morph.glass_alpha,
            morph.shadow_scale,
            morph.blur_boost,
            self.glass_off(),
        );
        if morph.content_alpha <= 0.015 {
            if is_closing {
                self.hit_regions.truncate(hit_mark);
                self.closing_update_modal = Some(modal_st);
            } else {
                self.update_modal = Some(modal_st);
            }
            return;
        }
        let morph_guard = self.begin_popover_morph_content(r, modal, &morph);

        let ios_blue = if is_light {
            Color::rgb(0, 113, 227)
        } else {
            Color::rgb(10, 132, 255)
        };
        let px = modal.x + 24.0;
        let pw = modal.w - 48.0;

        r.draw_text(
            &format!("发现新版本 {}", modal_st.info.tag),
            RectF::new(px, modal.y + 20.0, pw - 92.0, 28.0),
            19.5,
            700,
            Theme::text_primary(),
            TextAlign::Left,
            true,
            false,
        );
        let badge_r = RectF::new(modal.right() - 24.0 - 84.0, modal.y + 22.0, 84.0, 24.0);
        r.fill_rounded_rect(
            badge_r,
            12.0,
            ios_blue.with_alpha(if is_light { 0.14 } else { 0.24 }),
        );
        r.draw_mono_text(
            &modal_st.info.tag,
            badge_r,
            11.8,
            600,
            if is_light {
                ios_blue
            } else {
                Color::rgb(110, 185, 255)
            },
            TextAlign::Center,
            true,
        );

        r.draw_text(
            &format!("当前版本 v{APP_VERSION} → {}", modal_st.info.tag),
            RectF::new(px, modal.y + 52.0, pw, 20.0),
            12.8,
            400,
            Theme::text_secondary(),
            TextAlign::Left,
            true,
            false,
        );

        // Release notes preview card
        let notes_y = modal.y + 82.0;
        let status_h = 54.0;
        let notes_h = (modal.bottom() - 68.0 - status_h - 10.0 - notes_y).max(96.0);
        let notes_box = RectF::new(px, notes_y, pw, notes_h);
        r.fill_rounded_rect(notes_box, 12.0, Theme::ink(0.055));
        let mut ly = notes_box.y + 12.0;
        for line in &modal_st.notes_lines {
            if ly + 22.0 > notes_box.bottom() - 8.0 {
                break;
            }
            r.draw_text(
                line,
                RectF::new(notes_box.x + 14.0, ly, notes_box.w - 28.0, 20.0),
                12.6,
                400,
                Theme::ink(0.88),
                TextAlign::Left,
                true,
                false,
            );
            ly += 23.0;
        }

        // Download progress / ready / error status strip
        let st_box = RectF::new(px, notes_box.bottom() + 10.0, pw, status_h);
        r.fill_rounded_rect(st_box, 10.0, Theme::ink(0.05));
        if modal_st.downloading {
            let pct_i = (modal_st.download_progress.clamp(0.0, 1.0) * 100.0).round() as u32;
            let dl_mb = (modal_st.downloaded_bytes as f64) / (1024.0 * 1024.0);
            let lbl = match modal_st.total_bytes {
                Some(tot) if tot > 0 => {
                    let tot_mb = (tot as f64) / (1024.0 * 1024.0);
                    format!("正在下载更新 {pct_i}% ({dl_mb:.1} / {tot_mb:.1} MB)")
                }
                _ => format!("正在下载更新 {pct_i}% ({dl_mb:.1} MB)"),
            };
            r.draw_text(
                &lbl,
                RectF::new(st_box.x + 14.0, st_box.y + 9.0, st_box.w - 28.0, 18.0),
                12.2,
                500,
                Theme::text_primary(),
                TextAlign::Left,
                true,
                false,
            );
            let bar = RectF::new(st_box.x + 14.0, st_box.y + 34.0, st_box.w - 28.0, 6.0);
            r.fill_rounded_rect(bar, 3.0, Theme::ink(0.14));
            let fill_w = (bar.w * modal_st.download_progress.clamp(0.06, 1.0)).min(bar.w);
            r.fill_rounded_rect(RectF::new(bar.x, bar.y, fill_w, bar.h), 3.0, ios_blue);
        } else if let Some(ref err) = modal_st.error_msg {
            r.draw_text(
                err,
                st_box.inset(12.0, 8.0),
                12.2,
                500,
                Theme::accent(),
                TextAlign::Left,
                false,
                true,
            );
        } else if let Some(ref st_txt) = modal_st.status_text {
            r.draw_text(
                st_txt,
                st_box.inset(14.0, 0.0),
                12.5,
                500,
                Theme::signal_green(),
                TextAlign::Left,
                true,
                false,
            );
        } else {
            r.draw_text(
                "点击「自动更新」下载并静默安装最新安装包，更新完成后自动重启。",
                st_box.inset(14.0, 8.0),
                12.0,
                400,
                Theme::text_secondary(),
                TextAlign::Left,
                false,
                true,
            );
        }

        // Bottom 3-button row: [不再提示]  [跳过本次更新]  [自动更新]
        let btn_y = modal.bottom() - 52.0;
        let btn_h = 34.0;
        let gap = 10.0;
        let remind_w = 104.0;
        let skip_w = 128.0;
        let auto_w = (pw - remind_w - skip_w - gap * 2.0).max(120.0);

        let remind_btn = RectF::new(px, btn_y, remind_w, btn_h);
        let skip_btn = RectF::new(remind_btn.right() + gap, btn_y, skip_w, btn_h);
        let auto_btn = RectF::new(skip_btn.right() + gap, btn_y, auto_w, btn_h);

        let remind_hov = remind_btn.contains(self.mouse_pos.0, self.mouse_pos.1);
        r.draw_liquid_glass_button(
            remind_btn,
            10.0,
            GlassBtnVariant::Subtle,
            remind_hov,
            self.mouse_down,
            self.mouse_pos,
            self.glass_off(),
        );
        r.draw_text(
            "不再提示",
            remind_btn,
            12.8,
            500,
            Theme::text_secondary(),
            TextAlign::Center,
            true,
            false,
        );
        self.hit_regions.push(HitRegion {
            rect: remind_btn,
            action: UiAction::DisableAutoCheckUpdates,
        });

        let skip_hov = skip_btn.contains(self.mouse_pos.0, self.mouse_pos.1);
        r.draw_liquid_glass_button(
            skip_btn,
            10.0,
            GlassBtnVariant::Regular,
            skip_hov,
            self.mouse_down,
            self.mouse_pos,
            self.glass_off(),
        );
        r.draw_text(
            "跳过本次更新",
            skip_btn,
            12.8,
            500,
            Theme::text_primary(),
            TextAlign::Center,
            true,
            false,
        );
        self.hit_regions.push(HitRegion {
            rect: skip_btn,
            action: UiAction::SkipThisUpdateVersion,
        });

        let auto_hov = !modal_st.downloading && auto_btn.contains(self.mouse_pos.0, self.mouse_pos.1);
        r.draw_liquid_glass_button(
            auto_btn,
            10.0,
            GlassBtnVariant::Tinted(ios_blue),
            auto_hov,
            self.mouse_down,
            self.mouse_pos,
            self.glass_off(),
        );
        r.draw_text(
            if modal_st.downloading {
                "下载中..."
            } else {
                "自动更新"
            },
            auto_btn,
            13.2,
            600,
            Color::rgb(255, 255, 255),
            TextAlign::Center,
            true,
            false,
        );
        if !modal_st.downloading {
            self.hit_regions.push(HitRegion {
                rect: auto_btn,
                action: UiAction::StartAutoUpdateNow,
            });
        }

        Self::end_popover_morph_content(r, morph_guard);
        if is_closing {
            self.hit_regions.truncate(hit_mark);
            self.closing_update_modal = Some(modal_st);
        } else {
            self.update_modal = Some(modal_st);
        }
    }

    pub(in crate::app_ui) fn draw_whats_new_modal(&mut self, r: &mut D2DRenderer, win_rect: RectF) {
        let is_closing = self.whats_new_modal.is_none();
        let Some(wn) = (if is_closing {
            self.closing_whats_new_modal.take()
        } else {
            self.whats_new_modal.take()
        }) else {
            return;
        };
        let open_t = if self.settings.reduce_motion {
            if is_closing { 0.0 } else { 1.0 }
        } else {
            self.whats_new_modal_open_spring.value
        };
        if open_t <= 0.012 {
            if !is_closing {
                self.whats_new_modal = Some(wn);
            }
            return;
        }
        let scrim_a = open_t.clamp(0.0, 1.0);
        let hit_mark = self.hit_regions.len();
        let is_light = Theme::is_light();

        // Backdrop dimming scrim (clicking outside dismisses cleanly)
        r.fill_rect(win_rect, Theme::scrim(0.58 * scrim_a));
        if !is_closing {
            self.hit_regions.push(HitRegion {
                rect: win_rect,
                action: UiAction::DismissWhatsNewModal,
            });
        }

        let line_n = wn.summary_lines.len().clamp(1, 8) as f32;
        let mw = 488.0f32.min(win_rect.w - 40.0);
        let mh = (182.0 + line_n * 24.0).clamp(256.0, 412.0).min(win_rect.h - 48.0);
        let modal = RectF::new(
            win_rect.center_x() - mw * 0.5,
            win_rect.center_y() - mh * 0.5,
            mw,
            mh,
        );
        if !is_closing {
            self.hit_regions.push(HitRegion {
                rect: modal,
                action: UiAction::SwallowClick,
            });
        }
        let morph = compute_popover_morph(modal, RectF::default(), 20.0, open_t, is_closing, true);
        r.draw_liquid_glass_ex(
            morph.rect,
            morph.radius,
            22.0,
            if is_light {
                Color::rgba(252, 252, 255, 0.80)
            } else {
                Color::rgba(24, 26, 34, 0.28)
            },
            Theme::glass_rim_light(),
            morph.glass_alpha,
            morph.shadow_scale,
            morph.blur_boost,
            self.glass_off(),
        );
        if morph.content_alpha <= 0.015 {
            if is_closing {
                self.hit_regions.truncate(hit_mark);
                self.closing_whats_new_modal = Some(wn);
            } else {
                self.whats_new_modal = Some(wn);
            }
            return;
        }
        let morph_guard = self.begin_popover_morph_content(r, modal, &morph);

        let ios_blue = if is_light {
            Color::rgb(0, 113, 227)
        } else {
            Color::rgb(10, 132, 255)
        };
        let px = modal.x + 24.0;
        let pw = modal.w - 48.0;
        let ver_tag = format!("v{}", updater::normalize_version(&wn.version));

        r.draw_text(
            "更新概要",
            RectF::new(px, modal.y + 20.0, pw - 92.0, 28.0),
            20.0,
            700,
            Theme::text_primary(),
            TextAlign::Left,
            true,
            false,
        );
        let ver_pill = RectF::new(modal.right() - 24.0 - 82.0, modal.y + 22.0, 82.0, 24.0);
        r.fill_rounded_rect(
            ver_pill,
            12.0,
            Theme::signal_green().with_alpha(if is_light { 0.14 } else { 0.22 }),
        );
        r.draw_mono_text(
            &ver_tag,
            ver_pill,
            11.8,
            600,
            Theme::signal_green(),
            TextAlign::Center,
            true,
        );
        r.draw_text(
            &format!("已更新至 {ver_tag}"),
            RectF::new(px, modal.y + 52.0, pw, 20.0),
            12.8,
            400,
            Theme::text_secondary(),
            TextAlign::Left,
            true,
            false,
        );

        let box_y = modal.y + 82.0;
        let box_h = (modal.bottom() - 68.0 - box_y).max(88.0);
        let summary_box = RectF::new(px, box_y, pw, box_h);
        r.fill_rounded_rect(summary_box, 12.0, Theme::ink(0.055));
        let mut sy = summary_box.y + 12.0;
        for line in &wn.summary_lines {
            if sy + 22.0 > summary_box.bottom() - 8.0 {
                break;
            }
            r.draw_text(
                line,
                RectF::new(summary_box.x + 14.0, sy, summary_box.w - 28.0, 21.0),
                12.8,
                400,
                Theme::ink(0.90),
                TextAlign::Left,
                true,
                false,
            );
            sy += 24.0;
        }

        let btn_w = 136.0;
        let ok_btn = RectF::new(modal.center_x() - btn_w * 0.5, modal.bottom() - 52.0, btn_w, 34.0);
        let ok_hov = ok_btn.contains(self.mouse_pos.0, self.mouse_pos.1);
        r.draw_liquid_glass_button(
            ok_btn,
            10.0,
            GlassBtnVariant::Tinted(ios_blue),
            ok_hov,
            self.mouse_down,
            self.mouse_pos,
            self.glass_off(),
        );
        r.draw_text(
            "知道了",
            ok_btn,
            13.2,
            600,
            Color::rgb(255, 255, 255),
            TextAlign::Center,
            true,
            false,
        );
        self.hit_regions.push(HitRegion {
            rect: ok_btn,
            action: UiAction::DismissWhatsNewModal,
        });

        Self::end_popover_morph_content(r, morph_guard);
        if is_closing {
            self.hit_regions.truncate(hit_mark);
            self.closing_whats_new_modal = Some(wn);
        } else {
            self.whats_new_modal = Some(wn);
        }
    }

    pub(in crate::app_ui) fn draw_artist_picker_modal(&mut self, r: &mut D2DRenderer, win_rect: RectF) {
        let is_closing = self.artist_picker_modal.is_none();
        let Some(mut ap) = (if is_closing {
            self.closing_artist_picker_modal.take()
        } else {
            self.artist_picker_modal.take()
        }) else {
            return;
        };
        let open_t = if self.settings.reduce_motion {
            if is_closing { 0.0 } else { 1.0 }
        } else {
            self.artist_picker_modal_open_spring.value
        };
        if open_t <= 0.012 {
            if !is_closing {
                self.artist_picker_modal = Some(ap);
            }
            return;
        }
        let scrim_a = open_t.clamp(0.0, 1.0);
        let hit_mark = self.hit_regions.len();
        let is_light = Theme::is_light();

        let has_subtitle = !ap.source_title.trim().is_empty();
        let layout = compute_artist_picker_modal_layout(win_rect, ap.artists.len(), has_subtitle);
        ap.max_scroll_y = layout.max_scroll_y;
        ap.scroll_y = ap.scroll_y.clamp(0.0, ap.max_scroll_y);

        // Backdrop dimming scrim (clicking outside dismisses cleanly)
        r.fill_rect(win_rect, Theme::scrim(0.58 * scrim_a));
        if !is_closing {
            self.hit_regions.push(HitRegion {
                rect: win_rect,
                action: UiAction::CloseArtistPicker,
            });
        }

        let modal = layout.modal;
        if !is_closing {
            self.hit_regions.push(HitRegion {
                rect: modal,
                action: UiAction::SwallowClick,
            });
        }

        let morph = compute_popover_morph(modal, RectF::default(), 20.0, open_t, is_closing, true);
        r.draw_liquid_glass_ex(
            morph.rect,
            morph.radius,
            22.0,
            if is_light {
                Color::rgba(252, 252, 255, 0.80)
            } else {
                Color::rgba(24, 26, 34, 0.28)
            },
            Theme::glass_rim_light(),
            morph.glass_alpha,
            morph.shadow_scale,
            morph.blur_boost,
            self.glass_off(),
        );
        if morph.content_alpha <= 0.015 {
            if is_closing {
                self.hit_regions.truncate(hit_mark);
                self.closing_artist_picker_modal = Some(ap);
            } else {
                self.artist_picker_modal = Some(ap);
            }
            return;
        }
        let morph_guard = self.begin_popover_morph_content(r, modal, &morph);

        r.draw_text(
            "选择要前往的艺人",
            layout.header_rect,
            if layout.compact { 16.0 } else { 19.0 },
            700,
            Theme::text_primary(),
            TextAlign::Left,
            true,
            false,
        );
        if let Some(sub_rect) = layout.subtitle_rect {
            r.draw_text(
                ap.source_title.trim(),
                sub_rect,
                if layout.compact { 11.4 } else { 12.6 },
                400,
                Theme::text_secondary(),
                TextAlign::Left,
                true,
                false,
            );
        }

        let list_rect = layout.list_rect;
        let div_y = list_rect.y - if layout.compact { 5.0 } else { 7.0 };
        r.draw_line(
            layout.header_rect.x,
            div_y,
            layout.header_rect.right(),
            div_y,
            Theme::separator(),
            1.0,
        );

        let right_pad = if ap.max_scroll_y > 1.0 { 10.0 } else { 0.0 };
        let badge_sz = if layout.compact { 19.0 } else { 22.0 };
        let icon_sz = if layout.compact { 15.0 } else { 17.0 };
        let chev_sz = if layout.compact { 11.0 } else { 12.5 };

        r.push_clip(list_rect);
        for (idx, artist) in ap.artists.iter().enumerate() {
            let y = list_rect.y + (idx as f32) * layout.row_stride - ap.scroll_y;
            if y + layout.row_h < list_rect.y || y > list_rect.bottom() {
                continue;
            }
            let row = RectF::new(
                list_rect.x,
                y,
                (list_rect.w - right_pad).max(80.0),
                layout.row_h,
            );
            let clip_y0 = row.y.max(list_rect.y);
            let clip_y1 = row.bottom().min(list_rect.bottom());
            let hit_r = RectF::new(row.x, clip_y0, row.w, (clip_y1 - clip_y0).max(0.0));
            let hov = hit_r.h > 1.0 && hit_r.contains(self.mouse_pos.0, self.mouse_pos.1);

            r.fill_rounded_rect(
                row,
                10.0,
                Theme::ink(if hov {
                    if is_light { 0.09 } else { 0.14 }
                } else {
                    0.055
                }),
            );
            if hov {
                r.stroke_rounded_rect(row, 10.0, Theme::ink(0.16), 1.0);
            }

            let badge_r = RectF::new(
                row.x + if layout.compact { 8.0 } else { 10.0 },
                row.center_y() - badge_sz * 0.5,
                badge_sz,
                badge_sz,
            );
            r.fill_rounded_rect(
                badge_r,
                badge_sz * 0.5,
                if hov {
                    Theme::accent().with_alpha(if is_light { 0.16 } else { 0.28 })
                } else {
                    Theme::ink(0.09)
                },
            );
            r.draw_mono_text(
                &format!("{}", idx + 1),
                badge_r,
                if layout.compact { 10.5 } else { 11.4 },
                600,
                if hov {
                    if is_light {
                        Theme::accent()
                    } else {
                        Theme::accent().lerp(Theme::TEXT_PRIMARY, 0.35)
                    }
                } else {
                    Theme::text_secondary()
                },
                TextAlign::Center,
                true,
            );

            let icon_r = RectF::new(
                badge_r.right() + if layout.compact { 7.0 } else { 9.0 },
                row.center_y() - icon_sz * 0.5,
                icon_sz,
                icon_sz,
            );
            r.draw_icon(
                SfIcon::PersonSquare,
                icon_r,
                if hov {
                    Theme::text_primary()
                } else {
                    Theme::text_secondary()
                },
            );

            let chev_r = RectF::new(
                row.right() - if layout.compact { 8.0 } else { 11.0 } - chev_sz,
                row.center_y() - chev_sz * 0.5,
                chev_sz,
                chev_sz,
            );
            r.draw_icon(
                SfIcon::ChevronRight,
                chev_r,
                if hov {
                    Theme::text_primary()
                } else {
                    Theme::text_muted()
                },
            );

            let name_x = icon_r.right() + if layout.compact { 7.0 } else { 9.0 };
            let name_w = (chev_r.x - name_x - 6.0).max(40.0);
            r.draw_text(
                artist,
                RectF::new(name_x, row.y, name_w, row.h),
                if layout.compact { 12.6 } else { 13.6 },
                if hov { 600 } else { 500 },
                Theme::text_primary(),
                TextAlign::Left,
                true,
                false,
            );

            if hit_r.h > 2.0 {
                self.hit_regions.push(HitRegion {
                    rect: hit_r,
                    action: UiAction::GoToArtistExact(artist.clone()),
                });
            }
        }
        r.pop_clip();

        if ap.max_scroll_y > 1.0 {
            let track_h = (list_rect.h - 4.0).max(20.0);
            let thumb_h = ((list_rect.h / layout.total_list_h.max(1.0)) * track_h)
                .clamp(20.0f32.min(track_h), track_h);
            let frac = (ap.scroll_y / ap.max_scroll_y).clamp(0.0, 1.0);
            let thumb_y = list_rect.y + 2.0 + frac * (track_h - thumb_h);
            r.fill_rounded_rect(
                RectF::new(list_rect.right() - 4.0, list_rect.y + 2.0, 3.5, track_h),
                2.0,
                Theme::ink(0.08),
            );
            r.fill_rounded_rect(
                RectF::new(list_rect.right() - 4.0, thumb_y, 3.5, thumb_h),
                2.0,
                Theme::ink(0.32),
            );
        }

        let cancel_hov = layout.cancel_btn.contains(self.mouse_pos.0, self.mouse_pos.1);
        r.draw_liquid_glass_button(
            layout.cancel_btn,
            10.0,
            GlassBtnVariant::Regular,
            cancel_hov,
            self.mouse_down,
            self.mouse_pos,
            self.glass_off(),
        );
        r.draw_text(
            "取消",
            layout.cancel_btn,
            if layout.compact { 12.2 } else { 13.0 },
            500,
            if cancel_hov {
                Theme::text_primary()
            } else {
                Theme::text_secondary()
            },
            TextAlign::Center,
            true,
            false,
        );
        self.hit_regions.push(HitRegion {
            rect: layout.cancel_btn,
            action: UiAction::CloseArtistPicker,
        });

        Self::end_popover_morph_content(r, morph_guard);
        if is_closing {
            self.hit_regions.truncate(hit_mark);
            self.closing_artist_picker_modal = Some(ap);
        } else {
            self.artist_picker_modal = Some(ap);
        }
    }

    pub(in crate::app_ui) fn draw_close_prompt_modal(&mut self, r: &mut D2DRenderer, win_rect: RectF) {
        let is_closing = !self.close_prompt_open;
        let open_t = if self.settings.reduce_motion {
            if is_closing { 0.0 } else { 1.0 }
        } else {
            self.close_prompt_open_spring.value
        };
        if open_t <= 0.012 {
            return;
        }
        let scrim_a = open_t.clamp(0.0, 1.0);
        let hit_mark = self.hit_regions.len();
        let is_light = Theme::is_light();
        let ios_blue = if is_light {
            Color::rgb(0, 113, 227)
        } else {
            Color::rgb(10, 132, 255)
        };

        // Backdrop dimming scrim (clicking outside cancels cleanly)
        r.fill_rect(win_rect, Theme::scrim(0.60 * scrim_a));
        if !is_closing {
            self.hit_regions.push(HitRegion {
                rect: win_rect,
                action: UiAction::ClosePromptCancel,
            });
        }

        let mw = if win_rect.w >= 312.0 {
            442.0f32.min(win_rect.w - 32.0)
        } else {
            (win_rect.w - 12.0).max(200.0)
        };
        let mh = if win_rect.h >= 244.0 {
            232.0f32.min(win_rect.h - 40.0)
        } else {
            (win_rect.h - 16.0).max(196.0)
        };
        let modal = RectF::new(
            win_rect.center_x() - mw * 0.5,
            win_rect.center_y() - mh * 0.5,
            mw,
            mh,
        );
        if !is_closing {
            self.hit_regions.push(HitRegion {
                rect: modal,
                action: UiAction::SwallowClick,
            });
        }

        let morph = compute_popover_morph(modal, RectF::default(), 20.0, open_t, is_closing, true);
        r.draw_liquid_glass_ex(
            morph.rect,
            morph.radius,
            22.0,
            if is_light {
                Color::rgba(252, 252, 255, 0.80)
            } else {
                Color::rgba(24, 26, 34, 0.28)
            },
            Theme::glass_rim_light(),
            morph.glass_alpha,
            morph.shadow_scale,
            morph.blur_boost,
            self.glass_off(),
        );
        if morph.content_alpha <= 0.015 {
            if is_closing {
                self.hit_regions.truncate(hit_mark);
            }
            return;
        }
        let morph_guard = self.begin_popover_morph_content(r, modal, &morph);

        let pad_x = if mw < 340.0 { 14.0 } else { 24.0 };
        let px = modal.x + pad_x;
        let pw = modal.w - pad_x * 2.0;

        r.draw_text(
            "关闭 AM Light",
            RectF::new(px, modal.y + 20.0, pw, 28.0),
            19.5,
            700,
            Theme::text_primary(),
            TextAlign::Left,
            true,
            false,
        );
        r.draw_text(
            "您希望最小化到系统托盘继续在后台运行，还是直接退出程序？",
            RectF::new(px, modal.y + 56.0, pw, 52.0),
            13.4,
            400,
            Theme::text_secondary(),
            TextAlign::Left,
            false,
            true,
        );

        // Remember choice checkbox row (default checked!)
        let cb_row = RectF::new(px - 6.0, modal.bottom() - 98.0, pw + 12.0, 32.0);
        let cb_hov = cb_row.contains(self.mouse_pos.0, self.mouse_pos.1);
        if cb_hov {
            r.fill_rounded_rect(cb_row, 8.0, Theme::row_hover());
        }
        let cb_box = RectF::new(px, cb_row.center_y() - 9.0, 18.0, 18.0);
        if self.close_prompt_remember {
            r.fill_rounded_rect(cb_box, 5.0, ios_blue);
            r.draw_icon(SfIcon::Check, cb_box.inset(3.0, 3.0), Color::rgb(255, 255, 255));
        } else {
            r.fill_rounded_rect(cb_box, 5.0, Theme::ink(0.05));
            r.stroke_rounded_rect(cb_box, 5.0, Theme::ink(0.32), 1.2);
        }
        r.draw_text(
            "记住我的选择（可在设置中修改）",
            RectF::new(cb_box.right() + 10.0, cb_row.y, (cb_row.right() - cb_box.right() - 14.0).max(80.0), cb_row.h),
            12.8,
            400,
            Theme::ink(0.86),
            TextAlign::Left,
            true,
            false,
        );
        self.hit_regions.push(HitRegion {
            rect: cb_row,
            action: UiAction::ClosePromptToggleRemember,
        });

        // Bottom action buttons: [取消]    [直接退出] [最小化到托盘]
        let btn_y = modal.bottom() - 52.0;
        let btn_h = 34.0;
        let gap = if mw < 300.0 { 6.0 } else { 10.0 };
        let (cancel_w, exit_w, tray_w) = if pw >= 340.0 {
            (80.0, 102.0, 134.0)
        } else {
            let avail = (pw - gap * 2.0).max(120.0);
            (avail * 0.24, avail * 0.32, avail * 0.44)
        };
        let cancel_btn = RectF::new(px, btn_y, cancel_w, btn_h);
        let tray_btn = RectF::new(px + pw - tray_w, btn_y, tray_w, btn_h);
        let exit_btn = RectF::new(tray_btn.x - gap - exit_w, btn_y, exit_w, btn_h);

        let cancel_hov = cancel_btn.contains(self.mouse_pos.0, self.mouse_pos.1);
        r.draw_liquid_glass_button(
            cancel_btn,
            10.0,
            GlassBtnVariant::Regular,
            cancel_hov,
            self.mouse_down,
            self.mouse_pos,
            self.glass_off(),
        );
        r.draw_text(
            "取消",
            cancel_btn,
            13.0,
            500,
            Theme::text_secondary(),
            TextAlign::Center,
            true,
            false,
        );
        self.hit_regions.push(HitRegion {
            rect: cancel_btn,
            action: UiAction::ClosePromptCancel,
        });

        let exit_hov = exit_btn.contains(self.mouse_pos.0, self.mouse_pos.1);
        r.draw_liquid_glass_button(
            exit_btn,
            10.0,
            GlassBtnVariant::Regular,
            exit_hov,
            self.mouse_down,
            self.mouse_pos,
            self.glass_off(),
        );
        r.draw_text(
            "直接退出",
            exit_btn,
            13.0,
            600,
            Theme::text_primary(),
            TextAlign::Center,
            true,
            false,
        );
        self.hit_regions.push(HitRegion {
            rect: exit_btn,
            action: UiAction::ClosePromptChoose(CloseWindowAction::Exit),
        });

        let tray_hov = tray_btn.contains(self.mouse_pos.0, self.mouse_pos.1);
        r.draw_liquid_glass_button(
            tray_btn,
            10.0,
            GlassBtnVariant::Tinted(ios_blue),
            tray_hov,
            self.mouse_down,
            self.mouse_pos,
            self.glass_off(),
        );
        r.draw_text(
            "最小化到托盘",
            tray_btn,
            13.0,
            600,
            Color::rgb(255, 255, 255),
            TextAlign::Center,
            true,
            false,
        );
        self.hit_regions.push(HitRegion {
            rect: tray_btn,
            action: UiAction::ClosePromptChoose(CloseWindowAction::MinimizeToTray),
        });
        Self::end_popover_morph_content(r, morph_guard);
        if is_closing {
            self.hit_regions.truncate(hit_mark);
        }
    }

    // ========================================================================
    // NetEase Listen Together (网易云「一起听」) Sync Engine & Modal UI
    // ========================================================================

    pub fn build_listen_together_pill_info(&self) -> Option<(bool, String)> {
        if self.show_lyrics_overlay || self.settings.playback_backend != PlaybackBackend::NetEase {
            return None;
        }
        let lt_active = self.listen_together.in_room;
        let lt_lbl = if lt_active {
            let partner = self
                .listen_together
                .users
                .iter()
                .find(|u| u.user_id != self.settings.netease_uid && !u.nickname.is_empty())
                .map(|u| u.nickname.as_str());
            if let Some(name) = partner {
                format!("一起听 · {name}")
            } else {
                format!("一起听 · {}人", self.listen_together.users.len().max(1))
            }
        } else {
            "一起听".to_string()
        };
        Some((lt_active, lt_lbl))
    }

    pub fn stop_listen_together_poller(&mut self) {
        if let Some(flag) = self.listen_together.poller_stop.take() {
            flag.store(true, std::sync::atomic::Ordering::Release);
        }
    }

    pub(in crate::app_ui) fn start_listen_together_poller(&mut self) {
        self.stop_listen_together_poller();
        if self.wake_hwnd == 0
            || !self.listen_together.in_room
            || self.listen_together.room_id.is_empty()
            || self.settings.netease_cookie.trim().is_empty()
        {
            return;
        }
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        self.listen_together.poller_stop = Some(stop.clone());
        let room_id = self.listen_together.room_id.clone();
        let cookie = self.settings.netease_cookie.clone();
        let tx = self.tx.clone();
        let hwnd = self.wake_hwnd;
        self.rt.spawn(async move {
            let mut tick: u64 = 0;
            let mut adaptive = listen_together::AdaptivePollState::new();
            let mut next_delay_ms: u64 = listen_together::POLL_INTERVAL_ACTIVE_MS;
            loop {
                tokio::time::sleep(std::time::Duration::from_millis(next_delay_ms)).await;
                if stop.load(std::sync::atomic::Ordering::Acquire) {
                    break;
                }
                let snap = native_player::get_playback_state();
                let sid = snap.adam_id.as_deref().unwrap_or("0");
                let local_playing = snap.status == "Playing";
                let play_st = if local_playing { "PLAY" } else { "PAUSE" };
                let prog_ms = (snap.position_sec.max(0.0) * 1000.0).round() as i64;
                // Adaptive cadence: 750ms while playing/active; backs off 2s -> 3s when paused & unchanged!
                let fetch_users = adaptive.should_fetch_users(tick, local_playing);
                tick = tick.wrapping_add(1);
                let st = listen_together::poll_room_sync(
                    &room_id,
                    sid,
                    play_st,
                    prog_ms,
                    fetch_users,
                    false,
                    &cookie,
                )
                .await;
                if stop.load(std::sync::atomic::Ordering::Acquire) {
                    break;
                }
                next_delay_ms = adaptive.next_delay_ms(local_playing, st.as_ref().ok());
                let closed = st
                    .as_ref()
                    .is_ok_and(|s| s.room_closed || (s.code == 200 && !s.in_room));
                let _ = tx.send(AsyncMsg::ListenTogetherStatusPolled(st));
                Self::post_ui_wake(hwnd);
                if closed {
                    break;
                }
            }
        });
    }

    pub fn join_listen_together_from_text(&mut self, raw: &str) -> bool {
        if let Some(parsed) = listen_together::parse_invite_input(raw) {
            self.execute_action(UiAction::LtJoinInvite {
                room_id: parsed.room_id,
                inviter_id: parsed.inviter_id,
            });
            return true;
        }
        // Support NetEase mobile share copy containing short links like `https://163cn.tv/blBIyEiR`!
        if listen_together::extract_first_http_url(raw).is_some() {
            if self.settings.netease_cookie.trim().is_empty() {
                self.set_banner("请先在「设置 -> 网易云音乐」登录账号后再加入房间".to_string(), true);
                return true;
            }
            self.listen_together.busy = true;
            self.listen_together.status_text = "正在解析网易云一起听短链...".to_string();
            let raw_owned = raw.to_string();
            let tx = self.tx.clone();
            let hwnd = self.wake_hwnd;
            self.rt.spawn(async move {
                let res = listen_together::resolve_invite_input(&raw_owned).await;
                let _ = tx.send(AsyncMsg::ListenTogetherShortLinkResolved(res));
                Self::post_ui_wake(hwnd);
            });
            return true;
        }
        false
    }

    pub(in crate::app_ui) fn report_listen_together_local_play(
        &mut self,
        tracks: &[AgentTrackInput],
        start_idx: usize,
    ) {
        if !self.listen_together.in_room
            || self.listen_together.room_id.is_empty()
            || self.settings.netease_cookie.trim().is_empty()
        {
            return;
        }
        let Some(target) = tracks.get(start_idx) else {
            return;
        };
        let target_id = netease_api::strip_ne_id(&target.effective_adam_id());
        if target_id.is_empty() || !target_id.chars().all(|c| c.is_ascii_digit()) {
            return;
        }
        let former_id = self
            .smtc
            .adam_id
            .as_deref()
            .map(netease_api::strip_ne_id)
            .unwrap_or_else(|| "-1".to_string());
        self.listen_together.client_seq += 1;
        self.listen_together.list_version += 1;
        self.listen_together.last_local_cmd_at = Instant::now();
        self.listen_together.last_synced_song_id = target_id.clone();
        self.listen_together.pending_local_track_broadcast = false;

        let room_id = self.listen_together.room_id.clone();
        let uid = self.settings.netease_uid;
        let seq = self.listen_together.client_seq;
        let ver = self.listen_together.list_version;
        let cookie = self.settings.netease_cookie.clone();
        let ids: Vec<String> = tracks
            .iter()
            .map(|t| netease_api::strip_ne_id(&t.effective_adam_id()))
            .filter(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit()))
            .collect();
        self.listen_together.room_tracks = tracks.iter().take(60).cloned().collect();
        if self.wake_hwnd == 0 {
            return;
        }
        self.rt.spawn(async move {
            let _ = listen_together::sync_list_command(&room_id, uid, ver, &ids, &cookie).await;
            let _ = listen_together::send_play_command(
                &room_id,
                "GOTO",
                &target_id,
                &former_id,
                "PLAY",
                0,
                seq,
                &cookie,
            )
            .await;
        });
    }

    pub(in crate::app_ui) fn report_listen_together_local_track_switch(&mut self, target_id: &str, former_id: &str) {
        if !self.listen_together.in_room
            || self.listen_together.room_id.is_empty()
            || self.settings.netease_cookie.trim().is_empty()
            || target_id.is_empty()
            || !target_id.chars().all(|c| c.is_ascii_digit())
        {
            return;
        }
        self.listen_together.client_seq += 1;
        self.listen_together.list_version += 1;
        self.listen_together.last_local_cmd_at = Instant::now();
        self.listen_together.last_synced_song_id = target_id.to_string();

        let room_id = self.listen_together.room_id.clone();
        let uid = self.settings.netease_uid;
        let seq = self.listen_together.client_seq;
        let ver = self.listen_together.list_version;
        let cookie = self.settings.netease_cookie.clone();
        let tgt = target_id.to_string();
        let frm = if former_id.is_empty() || !former_id.chars().all(|c| c.is_ascii_digit()) {
            "-1".to_string()
        } else {
            former_id.to_string()
        };
        let cur_q = native_player::get_queue_tracks();
        let ids: Vec<String> = cur_q
            .iter()
            .map(|t| netease_api::strip_ne_id(&t.effective_adam_id()))
            .filter(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit()))
            .collect();
        if self.wake_hwnd == 0 {
            return;
        }
        self.rt.spawn(async move {
            if !ids.is_empty() {
                let _ = listen_together::sync_list_command(&room_id, uid, ver, &ids, &cookie).await;
            }
            let _ = listen_together::send_play_command(
                &room_id,
                "GOTO",
                &tgt,
                &frm,
                "PLAY",
                0,
                seq,
                &cookie,
            )
            .await;
        });
    }

    pub(in crate::app_ui) fn report_listen_together_local_control(&mut self, action: &str, seek_sec: Option<f64>) {
        if !self.listen_together.in_room
            || self.listen_together.room_id.is_empty()
            || self.settings.netease_cookie.trim().is_empty()
        {
            return;
        }
        let cur_id = self
            .smtc
            .adam_id
            .as_deref()
            .map(netease_api::strip_ne_id)
            .unwrap_or_default();
        if cur_id.is_empty() || !cur_id.chars().all(|c| c.is_ascii_digit()) {
            return;
        }
        let act_low = action.trim().to_ascii_lowercase();
        let (cmd_type, play_status, prog_ms) = match act_low.as_str() {
            "play" => ("PLAY", "PLAY", (self.smtc.position_sec.max(0.0) * 1000.0).round() as i64),
            "pause" => ("PAUSE", "PAUSE", (self.smtc.position_sec.max(0.0) * 1000.0).round() as i64),
            "toggle" => {
                if self.smtc.status == "Playing" {
                    ("PAUSE", "PAUSE", (self.smtc.position_sec.max(0.0) * 1000.0).round() as i64)
                } else {
                    ("PLAY", "PLAY", (self.smtc.position_sec.max(0.0) * 1000.0).round() as i64)
                }
            }
            "seek" => {
                let st = if self.smtc.status == "Playing" { "PLAY" } else { "PAUSE" };
                let ms = (seek_sec.unwrap_or(self.smtc.position_sec).max(0.0) * 1000.0).round() as i64;
                ("seek", st, ms)
            }
            "next" => ("NEXT", "PLAY", 0),
            "prev" => ("PREV", "PLAY", 0),
            _ => return,
        };
        self.listen_together.client_seq += 1;
        self.listen_together.last_local_cmd_at = Instant::now();
        let seq = self.listen_together.client_seq;
        let room_id = self.listen_together.room_id.clone();
        let cookie = self.settings.netease_cookie.clone();
        let cmd_owned = cmd_type.to_string();
        let ps_owned = play_status.to_string();
        if self.wake_hwnd == 0 {
            return;
        }
        self.rt.spawn(async move {
            let _ = listen_together::send_play_command(
                &room_id,
                &cmd_owned,
                &cur_id,
                &cur_id,
                &ps_owned,
                prog_ms,
                seq,
                &cookie,
            )
            .await;
        });
    }

    pub(in crate::app_ui) fn refresh_listen_together_vip_warning(&mut self) {
        if !self.listen_together.in_room {
            self.listen_together.vip_warning = None;
            return;
        }
        let cur_sid = self
            .smtc
            .adam_id
            .as_deref()
            .map(netease_api::strip_ne_id)
            .unwrap_or_default();
        let is_trial_stream = self
            .smtc
            .audio_quality
            .as_deref()
            .is_some_and(|q| q.contains("试听") || q.contains("VIP 试听"));
        let active_q = self.active_queue_tracks();
        let track_has_vip_trait = !cur_sid.is_empty()
            && self
                .listen_together
                .room_tracks
                .iter()
                .chain(active_q.iter())
                .any(|t| {
                    netease_api::strip_ne_id(&t.effective_adam_id()) == cur_sid
                        && t.audio_traits.iter().any(|tr| tr.eq_ignore_ascii_case("vip"))
                });
        let song_needs_vip = is_trial_stream || track_has_vip_trait;

        let self_is_vip = self.netease_account.is_vip || self.settings.netease_is_vip;
        let non_vip_partners: Vec<String> = self
            .listen_together
            .users
            .iter()
            .filter(|u| u.user_id != self.settings.netease_uid && !u.is_vip)
            .map(|u| u.nickname.clone())
            .collect();

        let warning = if is_trial_stream {
            Some(
                "VIP 权限提示：当前曲目为黑胶 VIP 歌曲，你的账号仅能播放试听片段，可能与对方进度不同步。"
                    .to_string(),
            )
        } else if song_needs_vip && !self_is_vip && !non_vip_partners.is_empty() {
            Some(format!(
                "VIP 权限提示：当前为 VIP 歌曲，你与「{}」均无黑胶 VIP，双方可能仅能试听或进度偏差。",
                non_vip_partners.join("、")
            ))
        } else if song_needs_vip && !non_vip_partners.is_empty() {
            Some(format!(
                "VIP 权限提示：当前为 VIP 歌曲，对方「{}」暂无黑胶 VIP，可能仅能试听导致进度不同步。",
                non_vip_partners.join("、")
            ))
        } else if song_needs_vip && !self_is_vip {
            Some(
                "VIP 权限提示：当前为 VIP 歌曲，你的账号暂无黑胶 VIP，可能仅能试听片段导致进度不同步。"
                    .to_string(),
            )
        } else {
            None
        };

        self.listen_together.vip_warning = warning.clone();
        if let Some(warn_msg) = warning {
            if !cur_sid.is_empty() && cur_sid != self.listen_together.last_vip_warned_song_id {
                self.listen_together.last_vip_warned_song_id = cur_sid;
                self.set_banner(warn_msg, true);
            }
        }
    }

    pub(in crate::app_ui) fn apply_listen_together_remote_status(
        &mut self,
        st: ListenTogetherStatus,
        r: &mut D2DRenderer,
    ) {
        if !st.users.is_empty() {
            for u in &st.users {
                if let Some(ref av) = u.avatar_url {
                    self.request_artwork_sized(r, av, false, 160);
                }
            }
            self.listen_together.users = st.users.clone();
        }
        if st.creator_id != 0 {
            self.listen_together.creator_id = st.creator_id;
        }
        // Adopt server's latest monotonic `clientSeq` & `list_version` so our next local command is NEVER dropped!
        if st.remote_client_seq > self.listen_together.client_seq {
            self.listen_together.client_seq = st.remote_client_seq;
        }
        if st.remote_list_version > self.listen_together.list_version {
            self.listen_together.list_version = st.remote_list_version;
        }
        if !st.remote_playlist_ids.is_empty() && self.listen_together.room_tracks.is_empty() {
            self.execute_action(UiAction::LtSyncRoomPlaylist);
        }

        let online_n = self.listen_together.users.len().max(1);
        self.listen_together.status_text = format!("实时双向同步中 · {online_n} 人在线");

        let since_local = self.listen_together.last_local_cmd_at.elapsed().as_secs_f32();
        let local_playing = self.smtc.status == "Playing";
        let local_ms = (self.smtc.position_sec.max(0.0) * 1000.0).round() as i64;
        let act = listen_together::evaluate_remote_sync_action(
            self.smtc.adam_id.as_deref(),
            local_playing,
            local_ms,
            &st,
            since_local,
            self.listen_together.last_applied_remote_seq,
            self.settings.netease_uid,
        );
        if st.remote_client_seq > self.listen_together.last_applied_remote_seq {
            self.listen_together.last_applied_remote_seq = st.remote_client_seq;
        }
        match act {
            RemoteSyncAction::Noop => {
                if st.force_resync {
                    self.set_banner("播放进度已与对方同步".to_string(), false);
                }
            }
            RemoteSyncAction::RoomClosed => {
                self.stop_listen_together_poller();
                self.listen_together.in_room = false;
                self.listen_together.room_id.clear();
                self.listen_together.share_url.clear();
                self.listen_together.users.clear();
                self.listen_together.room_tracks.clear();
                self.listen_together.vip_warning = None;
                self.listen_together.last_vip_warned_song_id.clear();
                self.listen_together.last_applied_remote_seq = 0;
                self.listen_together.status_text = "对方已结束一起听房间".to_string();
                self.set_banner("对方已结束网易云一起听房间".to_string(), false);
            }
            RemoteSyncAction::SwitchTrack {
                song_id,
                play,
                progress_ms,
            } => {
                self.play_remote_listen_together_track(song_id, play, progress_ms);
            }
            RemoteSyncAction::SetPlayPause { play, progress_ms } => {
                let cmd = if play { "play" } else { "pause" };
                let target_sec = (progress_ms as f64 / 1000.0).max(0.0);
                let drift_ms = (progress_ms - local_ms).abs();
                let seek_opt = if progress_ms >= 0 && (st.force_resync || drift_ms > 900) {
                    Some(target_sec)
                } else {
                    None
                };
                self.smtc.status = if play { "Playing" } else { "Paused" }.to_string();
                if let Some(s) = seek_opt {
                    self.smtc.position_sec = s;
                    self.playhead_anchor_sec = s;
                    self.playhead_anchor_inst = Instant::now();
                }
                let tx = self.tx.clone();
                let hwnd = self.wake_hwnd;
                self.rt.spawn(async move {
                    let res = tokio::task::spawn_blocking(move || {
                        if let Some(s) = seek_opt {
                            let _ = native_player::control("seek", Some(s));
                        }
                        native_player::control(cmd, None)
                    })
                    .await;
                    if let Ok(Ok(nst)) = res {
                        let _ = tx.send(AsyncMsg::PlaybackUpdated(nst));
                        Self::post_ui_wake(hwnd);
                    }
                });
            }
            RemoteSyncAction::SeekTo { progress_ms } => {
                let target_sec = (progress_ms as f64 / 1000.0).max(0.0);
                self.smtc.position_sec = target_sec;
                self.playhead_anchor_sec = target_sec;
                self.playhead_anchor_inst = Instant::now();
                self.lyrics_view.animator.reset_word_clamps();
                if st.force_resync {
                    self.set_banner("已将进度校准至对方当前位置".to_string(), false);
                }
                let tx = self.tx.clone();
                let hwnd = self.wake_hwnd;
                self.rt.spawn(async move {
                    if let Ok(Ok(nst)) = tokio::task::spawn_blocking(move || {
                        native_player::control("seek", Some(target_sec))
                    })
                    .await
                    {
                        let _ = tx.send(AsyncMsg::PlaybackUpdated(nst));
                        Self::post_ui_wake(hwnd);
                    }
                });
            }
        }
        self.refresh_listen_together_vip_warning();
    }

    pub(in crate::app_ui) fn play_remote_listen_together_track(
        &mut self,
        song_id: String,
        play: bool,
        progress_ms: i64,
    ) {
        if song_id == self.listen_together.last_synced_song_id && self.playback_loading {
            return;
        }
        self.listen_together.last_synced_song_id = song_id.clone();
        self.listen_together.pending_local_track_broadcast = false;
        let room_q = self.listen_together.room_tracks.clone();
        let existing_idx = room_q
            .iter()
            .position(|t| netease_api::strip_ne_id(&t.effective_adam_id()) == song_id);
        let cookie = self.settings.netease_cookie.clone();
        let tx = self.tx.clone();
        let hwnd = self.wake_hwnd;

        self.activate_playing_backend(PlaybackBackend::NetEase);
        let transition_gen = native_player::begin_track_transition_gen();
        if let Some(idx) = existing_idx {
            let tr = room_q[idx].clone();
            self.begin_optimistic_playback_loading(Some(&tr), None);
        }
        self.rt.spawn(async move {
            let resolved_queue = if let Some(idx) = existing_idx {
                Some((room_q, idx))
            } else if let Ok(id_num) = song_id.parse::<i64>() {
                match netease_api::fetch_songs_detail_batch(&[id_num], Some(&cookie)).await {
                    Ok(mut v) if !v.is_empty() => {
                        let t = v.remove(0);
                        Some((vec![t], 0))
                    }
                    _ => None,
                }
            } else {
                None
            };
            let Some((q, idx)) = resolved_queue else {
                let _ = tx.send(AsyncMsg::BannerError(
                    "无法解析一起听房间曲目信息，请稍后重试".to_string(),
                ));
                Self::post_ui_wake(hwnd);
                return;
            };
            let target = q[idx].clone();
            match tokio::time::timeout(
                std::time::Duration::from_secs(25),
                resolve_and_start_native_track(
                    "netease",
                    Some((q, idx)),
                    None,
                    &target,
                    Some(transition_gen),
                ),
            )
            .await
            {
                Ok(Ok(mut st)) => {
                    if progress_ms > 800 {
                        let s = progress_ms as f64 / 1000.0;
                        if let Ok(Ok(sk_st)) =
                            tokio::task::spawn_blocking(move || native_player::control("seek", Some(s)))
                                .await
                        {
                            st = sk_st;
                        }
                    }
                    if !play {
                        if let Ok(Ok(p_st)) =
                            tokio::task::spawn_blocking(|| native_player::control("pause", None))
                                .await
                        {
                            st = p_st;
                        }
                    }
                    let _ = tx.send(AsyncMsg::PlaybackUpdated(st));
                }
                Ok(Err(e)) => {
                    if !native_player::is_download_cancelled_err(&e) {
                        let _ = tx.send(AsyncMsg::BannerError(e));
                    }
                }
                Err(_) => {
                    crate::logger::error(
                        "playback",
                        "play_remote_listen_together_track timed out after 25s",
                    );
                    let _ = tx.send(AsyncMsg::ClearPlaybackLoading);
                    let _ = tx.send(AsyncMsg::BannerError(
                        "播放启动超时，已自动恢复界面，请在设置查看日志".to_string(),
                    ));
                }
            }
            Self::post_ui_wake(hwnd);
        });
    }

    pub(in crate::app_ui) fn draw_listen_together_modal(&mut self, r: &mut D2DRenderer, win_rect: RectF) {
        let is_closing = !self.listen_together.modal_open;
        let open_t = if self.settings.reduce_motion {
            if is_closing { 0.0 } else { 1.0 }
        } else {
            self.lt_modal_open_spring.value
        };
        if open_t <= 0.012 {
            return;
        }
        let scrim_a = open_t.clamp(0.0, 1.0);
        let hit_mark = self.hit_regions.len();
        let is_light = Theme::is_light();
        let vip_gold_fg = if is_light {
            Color::rgb(154, 96, 0)
        } else {
            Color::rgb(252, 214, 124)
        };
        // Backdrop scrim (click outside to dismiss)
        r.fill_rect(win_rect, Theme::scrim(0.56 * scrim_a));
        if !is_closing {
            self.hit_regions.push(HitRegion {
                rect: win_rect,
                action: UiAction::CloseListenTogetherModal,
            });
        }

        let mw = 584.0f32.min(win_rect.w - 40.0);
        let mh = 528.0f32.min(win_rect.h - 40.0);
        let modal = RectF::new(
            win_rect.center_x() - mw * 0.5,
            win_rect.center_y() - mh * 0.5,
            mw,
            mh,
        );
        self.listen_together.modal_rect = modal;
        if !is_closing {
            self.hit_regions.push(HitRegion {
                rect: modal,
                action: UiAction::SwallowClick,
            });
        }

        let morph = compute_popover_morph(
            modal,
            self.lt_btn_anchor,
            20.0,
            open_t,
            is_closing,
            true,
        );
        r.draw_liquid_glass_ex(
            morph.rect,
            morph.radius,
            22.0,
            if is_light {
                Color::rgba(252, 252, 255, 0.80)
            } else {
                Color::rgba(24, 26, 34, 0.28)
            },
            Theme::glass_rim_light(),
            morph.glass_alpha,
            morph.shadow_scale,
            morph.blur_boost,
            self.glass_off(),
        );
        if morph.content_alpha <= 0.015 {
            if is_closing {
                self.hit_regions.truncate(hit_mark);
            }
            return;
        }
        let morph_guard = self.begin_popover_morph_content(r, modal, &morph);

        let px = modal.x + 24.0;
        let pw = modal.w - 48.0;
        let accent = PlaybackBackend::NetEase.accent_color();

        // Header row + signed-in user VIP level pill
        r.draw_text(
            "网易云 · 一起听",
            RectF::new(px, modal.y + 18.0, 200.0, 28.0),
            19.0,
            700,
            Theme::text_primary(),
            TextAlign::Left,
            true,
            false,
        );
        let close_r = RectF::new(modal.right() - 48.0, modal.y + 16.0, 30.0, 30.0);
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
            let vw = (vip_lbl.chars().count() as f32 * 9.8 + 20.0).clamp(64.0, 148.0);
            let vr = RectF::new(close_r.x - 10.0 - vw, modal.y + 20.0, vw, 22.0);
            if self.netease_account.is_vip {
                r.fill_rounded_rect(
                    vr,
                    11.0,
                    if is_light {
                        Color::rgba(217, 146, 0, 0.14)
                    } else {
                        Color::rgba(232, 178, 68, 0.22)
                    },
                );
                r.stroke_rounded_rect(
                    vr,
                    11.0,
                    if is_light {
                        Color::rgba(184, 118, 0, 0.42)
                    } else {
                        Color::rgba(246, 198, 96, 0.65)
                    },
                    1.0,
                );
                r.draw_text(
                    vip_lbl,
                    vr,
                    11.0,
                    700,
                    vip_gold_fg,
                    TextAlign::Center,
                    true,
                    false,
                );
            } else {
                r.fill_rounded_rect(vr, 11.0, Theme::control_fill());
                r.stroke_rounded_rect(vr, 11.0, Theme::separator(), 1.0);
                r.draw_text(
                    vip_lbl,
                    vr,
                    11.0,
                    500,
                    Theme::text_secondary(),
                    TextAlign::Center,
                    true,
                    false,
                );
            }
        }
        let close_hov = close_r.contains(self.mouse_pos.0, self.mouse_pos.1);
        r.draw_liquid_glass_button(
            close_r,
            15.0,
            GlassBtnVariant::Regular,
            close_hov,
            self.mouse_down,
            self.mouse_pos,
            self.glass_off(),
        );
        r.draw_icon(SfIcon::WinClose, close_r.inset(8.0, 8.0), Theme::text_secondary());
        self.hit_regions.push(HitRegion {
            rect: close_r,
            action: UiAction::CloseListenTogetherModal,
        });

        let mut cy = modal.y + 52.0;

        if !self.netease_account.logged_in || self.settings.netease_cookie.trim().is_empty() {
            self.listen_together.modal_max_scroll_y = 0.0;
            r.draw_text(
                "使用网易云「一起听」需要先登录网易云账号（支持扫码或粘贴 Cookie）。",
                RectF::new(px, cy + 28.0, pw, 42.0),
                13.5,
                500,
                Theme::text_secondary(),
                TextAlign::Left,
                false,
                true,
            );
            let go_btn = RectF::new(px, cy + 86.0, 152.0, 36.0);
            let go_hov = go_btn.contains(self.mouse_pos.0, self.mouse_pos.1);
            r.draw_liquid_glass_button(
                go_btn,
                10.0,
                GlassBtnVariant::Tinted(accent),
                go_hov,
                self.mouse_down,
                self.mouse_pos,
                self.glass_off(),
            );
            r.draw_text(
                "前往设置登录",
                go_btn,
                13.0,
                600,
                Theme::on_accent(accent),
                TextAlign::Center,
                true,
                false,
            );
            self.hit_regions.push(HitRegion {
                rect: go_btn,
                action: UiAction::OpenSettingsSubpage(settings_nav::SettingsSectionId::Sources),
            });
            Self::end_popover_morph_content(r, morph_guard);
            if is_closing {
                self.hit_regions.truncate(hit_mark);
            }
            return;
        }

        let lt = self.listen_together.clone();
        if !lt.status_text.is_empty() {
            r.draw_text(
                &lt.status_text,
                RectF::new(px, cy, pw, 20.0),
                12.2,
                500,
                if lt.in_room {
                    Theme::signal_green()
                } else {
                    Theme::text_secondary()
                },
                TextAlign::Left,
                true,
                false,
            );
            cy += 24.0;
        }

        // VIP insufficiency warning alert strip (shown whenever playing a VIP song and self or partner lacks VIP!)
        if let Some(ref warn) = lt.vip_warning {
            let warn_box = RectF::new(px, cy, pw, 36.0);
            r.fill_rounded_rect(
                warn_box,
                10.0,
                Color::rgba(245, 166, 35, if is_light { 0.14 } else { 0.16 }),
            );
            r.stroke_rounded_rect(
                warn_box,
                10.0,
                Color::rgba(245, 166, 35, if is_light { 0.45 } else { 0.55 }),
                1.0,
            );
            r.draw_text(
                warn,
                warn_box.inset(12.0, 4.0),
                11.6,
                600,
                if is_light {
                    Color::rgb(148, 86, 0)
                } else {
                    Color::rgb(255, 210, 118)
                },
                TextAlign::Left,
                false,
                true,
            );
            cy += 44.0;
        }

        // 2-Tab Switcher (`房间与互关` | `私信邀请 (N)`)
        let tab_bg = RectF::new(px, cy, pw, 32.0);
        r.fill_rounded_rect(tab_bg, 10.0, Theme::ink(0.055));
        let tab_w = (pw - 6.0) * 0.5;
        let t0_lbl = if lt.in_room {
            "房间控制与互关邀请".to_string()
        } else {
            "创建房间与邀请互关".to_string()
        };
        let t1_lbl = if lt.inbox_invites.is_empty() {
            "私信邀请".to_string()
        } else {
            format!("私信邀请 ({})", lt.inbox_invites.len())
        };
        for (ti, tlbl) in [(0u8, t0_lbl), (1u8, t1_lbl)] {
            let tr = RectF::new(px + 3.0 + (ti as f32) * tab_w, cy + 3.0, tab_w, 26.0);
            let sel = lt.modal_tab == ti;
            let thov = tr.contains(self.mouse_pos.0, self.mouse_pos.1);
            if sel {
                r.fill_rounded_rect(
                    tr,
                    8.0,
                    accent.with_alpha(if is_light { 0.16 } else { 0.32 }),
                );
                r.stroke_rounded_rect(
                    tr,
                    8.0,
                    accent.with_alpha(if is_light { 0.48 } else { 0.65 }),
                    1.0,
                );
            } else if thov {
                r.fill_rounded_rect(tr, 8.0, Theme::row_hover());
            }
            r.draw_text(
                &tlbl,
                tr,
                12.2,
                if sel { 600 } else { 500 },
                if sel {
                    if is_light {
                        accent
                    } else {
                        Theme::TEXT_PRIMARY
                    }
                } else {
                    Theme::text_secondary()
                },
                TextAlign::Center,
                true,
                false,
            );
            self.hit_regions.push(HitRegion {
                rect: tr,
                action: UiAction::LtSetModalTab(ti),
            });
        }
        cy += 42.0;

        // Clipped scrollable body viewport
        let body_rect = RectF::new(px - 2.0, cy, pw + 4.0, (modal.bottom() - 16.0 - cy).max(120.0));
        let scroll_y = self
            .listen_together
            .modal_scroll_y
            .clamp(0.0, self.listen_together.modal_max_scroll_y);
        let content_start_y = body_rect.y - scroll_y;
        let mut y = content_start_y;
        let inner_w = pw - 8.0;

        let push_clipped_hit = |hits: &mut Vec<HitRegion>, rect: RectF, action: UiAction| {
            let y0 = rect.y.max(body_rect.y);
            let y1 = rect.bottom().min(body_rect.bottom());
            if y1 > y0 + 2.0 {
                hits.push(HitRegion {
                    rect: RectF::new(rect.x, y0, rect.w, y1 - y0),
                    action,
                });
            }
        };

        r.push_clip(body_rect);
        if lt.modal_tab == 1 {
            // ================= TAB 1: INBOX INVITES =================
            r.draw_text(
                "私信一起听邀请",
                RectF::new(px, y + 2.0, inner_w - 96.0, 24.0),
                13.5,
                600,
                Theme::text_primary(),
                TextAlign::Left,
                true,
                false,
            );
            let ref_btn = RectF::new(px + inner_w - 86.0, y, 86.0, 26.0);
            let ref_hov = body_rect.contains(self.mouse_pos.0, self.mouse_pos.1)
                && ref_btn.contains(self.mouse_pos.0, self.mouse_pos.1);
            r.draw_liquid_glass_button(
                ref_btn,
                7.5,
                GlassBtnVariant::Regular,
                ref_hov,
                self.mouse_down,
                self.mouse_pos,
                self.glass_off(),
            );
            r.draw_text(
                "刷新私信",
                ref_btn,
                11.6,
                500,
                Theme::text_primary(),
                TextAlign::Center,
                true,
                false,
            );
            push_clipped_hit(&mut self.hit_regions, ref_btn, UiAction::LtFetchInboxInvites);
            y += 36.0;

            if lt.inbox_invites.is_empty() {
                let empty_card = RectF::new(px, y, inner_w, 84.0);
                r.fill_rounded_rect(empty_card, 12.0, Theme::ink(0.04));
                r.stroke_rounded_rect(empty_card, 12.0, Theme::separator(), 1.0);
                r.draw_text(
                    "暂无私信邀请 · 可直接复制好友分享口令（如 https://163cn.tv/...）按 Ctrl+V 加入",
                    empty_card.inset(16.0, 8.0),
                    12.2,
                    400,
                    Theme::text_muted(),
                    TextAlign::Center,
                    false,
                    true,
                );
                y += 94.0;
            } else {
                for inv in &lt.inbox_invites {
                    let row = RectF::new(px, y, inner_w, 54.0);
                    if row.bottom() >= body_rect.y && row.y <= body_rect.bottom() {
                        r.fill_rounded_rect(row, 11.0, Theme::ink(0.05));
                        r.stroke_rounded_rect(row, 11.0, Theme::separator(), 1.0);
                        let av_r = RectF::new(row.x + 10.0, row.y + 9.0, 36.0, 36.0);
                        if let Some(ref av) = inv.inviter_avatar {
                            r.draw_rounded_artwork(av, false, av_r, 18.0, 1.0);
                        } else {
                            r.fill_rounded_rect(av_r, 18.0, accent.with_alpha(0.35));
                        }
                        r.draw_text(
                            &inv.inviter_name,
                            RectF::new(av_r.right() + 12.0, row.y + 8.0, inner_w - 165.0, 20.0),
                            13.5,
                            600,
                            Theme::text_primary(),
                            TextAlign::Left,
                            true,
                            false,
                        );
                        r.draw_text(
                            &format!("房间号：{}", inv.room_id),
                            RectF::new(av_r.right() + 12.0, row.y + 29.0, inner_w - 165.0, 16.0),
                            11.2,
                            400,
                            Theme::text_muted(),
                            TextAlign::Left,
                            true,
                            false,
                        );
                        let join_btn = RectF::new(row.right() - 88.0, row.y + 12.0, 76.0, 30.0);
                        let jhov = body_rect.contains(self.mouse_pos.0, self.mouse_pos.1)
                            && join_btn.contains(self.mouse_pos.0, self.mouse_pos.1);
                        r.draw_liquid_glass_button(
                            join_btn,
                            8.0,
                            GlassBtnVariant::Tinted(accent),
                            jhov,
                            self.mouse_down,
                            self.mouse_pos,
                            self.glass_off(),
                        );
                        r.draw_text(
                            "加入房间",
                            join_btn,
                            12.0,
                            600,
                            Theme::on_accent(accent),
                            TextAlign::Center,
                            true,
                            false,
                        );
                        push_clipped_hit(
                            &mut self.hit_regions,
                            join_btn,
                            UiAction::LtJoinInvite {
                                room_id: inv.room_id.clone(),
                                inviter_id: Some(inv.inviter_id),
                            },
                        );
                    }
                    y += 62.0;
                }
            }
        } else if !lt.in_room {
            // ================= TAB 0 (IDLE): CREATE / PASTE / INVITE MUTUAL FRIENDS =================
            let gap = 8.0f32;
            let bw = (inner_w - gap * 2.0) / 3.0;
            for (i, (lbl, tinted, act)) in [
                ("创建一起听房间", true, UiAction::LtCreateRoom),
                ("粘贴口令/链接加入", false, UiAction::LtJoinFromClipboard),
                ("同步手机当前房间", false, UiAction::LtRefreshStatus),
            ]
            .into_iter()
            .enumerate()
            {
                let br = RectF::new(px + (bw + gap) * (i as f32), y, bw, 36.0);
                let bhov = body_rect.contains(self.mouse_pos.0, self.mouse_pos.1)
                    && br.contains(self.mouse_pos.0, self.mouse_pos.1);
                r.draw_liquid_glass_button(
                    br,
                    10.0,
                    if tinted {
                        GlassBtnVariant::Tinted(accent)
                    } else {
                        GlassBtnVariant::Regular
                    },
                    bhov,
                    self.mouse_down,
                    self.mouse_pos,
                    self.glass_off(),
                );
                r.draw_text(
                    lbl,
                    br.inset(4.0, 0.0),
                    12.2,
                    if tinted || bhov { 600 } else { 500 },
                    if tinted {
                        Theme::on_accent(accent)
                    } else {
                        Theme::text_primary()
                    },
                    TextAlign::Center,
                    true,
                    false,
                );
                push_clipped_hit(&mut self.hit_regions, br, act);
            }
            y += 46.0;

            r.draw_text(
                "支持网易云手机口令短链（如 https://163cn.tv/...）、完整分享链接或房间号，可直接按 Ctrl+V 加入。",
                RectF::new(px, y, inner_w, 32.0),
                11.5,
                400,
                Theme::text_muted(),
                TextAlign::Left,
                false,
                true,
            );
            y += 38.0;

            r.draw_line(px, y, px + inner_w, y, Theme::separator(), 1.0);
            y += 12.0;

            // Mutual Friends 1-click invite list!
            r.draw_text(
                &format!("主动邀请互关好友 ({})", lt.mutual_friends.len()),
                RectF::new(px, y + 2.0, inner_w - 96.0, 22.0),
                13.4,
                600,
                Theme::text_primary(),
                TextAlign::Left,
                true,
                false,
            );
            let rf_btn = RectF::new(px + inner_w - 84.0, y, 84.0, 26.0);
            let rf_hov = body_rect.contains(self.mouse_pos.0, self.mouse_pos.1)
                && rf_btn.contains(self.mouse_pos.0, self.mouse_pos.1);
            r.draw_liquid_glass_button(
                rf_btn,
                7.5,
                GlassBtnVariant::Regular,
                rf_hov,
                self.mouse_down,
                self.mouse_pos,
                self.glass_off(),
            );
            r.draw_text(
                "刷新互关",
                rf_btn,
                11.5,
                500,
                Theme::text_primary(),
                TextAlign::Center,
                true,
                false,
            );
            push_clipped_hit(&mut self.hit_regions, rf_btn, UiAction::LtFetchMutualFriends);
            y += 34.0;

            if lt.mutual_friends.is_empty() {
                let empty_f = RectF::new(px, y, inner_w, 64.0);
                r.fill_rounded_rect(empty_f, 11.0, Theme::ink(0.04));
                r.stroke_rounded_rect(empty_f, 11.0, Theme::separator(), 1.0);
                r.draw_text(
                    "暂未拉取到互关好友 · 点击右上角「刷新互关」或先创建房间复制链接发给好友",
                    empty_f.inset(14.0, 6.0),
                    12.0,
                    400,
                    Theme::text_muted(),
                    TextAlign::Center,
                    false,
                    true,
                );
                y += 74.0;
            } else {
                for fr in &lt.mutual_friends {
                    let row = RectF::new(px, y, inner_w, 48.0);
                    if row.bottom() >= body_rect.y && row.y <= body_rect.bottom() {
                        r.fill_rounded_rect(row, 10.0, Theme::ink(0.045));
                        r.stroke_rounded_rect(row, 10.0, Theme::separator(), 1.0);
                        let av_r = RectF::new(row.x + 10.0, row.y + 8.0, 32.0, 32.0);
                        if let Some(ref av) = fr.avatar_url {
                            r.draw_rounded_artwork(av, false, av_r, 16.0, 1.0);
                        } else {
                            r.fill_rounded_rect(av_r, 16.0, accent.with_alpha(0.35));
                        }
                        let tag = match (fr.mutual, fr.is_vip) {
                            (true, true) => "互关 · VIP",
                            (true, false) => "互关好友",
                            (false, true) => "关注 · VIP",
                            (false, false) => "关注好友",
                        };
                        r.draw_text(
                            &fr.nickname,
                            RectF::new(av_r.right() + 10.0, row.y + 6.0, inner_w - 166.0, 19.0),
                            13.0,
                            600,
                            Theme::text_primary(),
                            TextAlign::Left,
                            true,
                            false,
                        );
                        r.draw_text(
                            tag,
                            RectF::new(av_r.right() + 10.0, row.y + 26.0, inner_w - 166.0, 15.0),
                            11.0,
                            400,
                            if fr.is_vip {
                                vip_gold_fg
                            } else {
                                Theme::text_muted()
                            },
                            TextAlign::Left,
                            true,
                            false,
                        );
                        let invited = lt.invited_friend_ids.contains(&fr.user_id);
                        let inv_btn = RectF::new(row.right() - 94.0, row.y + 10.0, 82.0, 28.0);
                        let ihov = body_rect.contains(self.mouse_pos.0, self.mouse_pos.1)
                            && inv_btn.contains(self.mouse_pos.0, self.mouse_pos.1);
                        r.draw_liquid_glass_button(
                            inv_btn,
                            8.0,
                            if invited {
                                GlassBtnVariant::Regular
                            } else {
                                GlassBtnVariant::Tinted(accent)
                            },
                            ihov,
                            self.mouse_down,
                            self.mouse_pos,
                            self.glass_off(),
                        );
                        r.draw_text(
                            if invited { "再次邀请" } else { "邀请一起听" },
                            inv_btn,
                            11.6,
                            600,
                            if invited {
                                Theme::signal_green()
                            } else {
                                Theme::on_accent(accent)
                            },
                            TextAlign::Center,
                            true,
                            false,
                        );
                        push_clipped_hit(
                            &mut self.hit_regions,
                            inv_btn,
                            UiAction::LtInviteFriend {
                                friend_uid: fr.user_id,
                                friend_name: fr.nickname.clone(),
                            },
                        );
                    }
                    y += 54.0;
                }
            }
        } else {
            // ================= TAB 0 (ACTIVE ROOM): INFO + CONTROLS + QUEUE + INVITE MUTUALS =================
            let info_card = RectF::new(px, y, inner_w, 102.0);
            r.fill_rounded_rect(info_card, 12.0, Theme::ink(0.05));
            r.stroke_rounded_rect(info_card, 12.0, Theme::separator(), 1.0);

            r.fill_circle(info_card.x + 18.0, info_card.y + 22.0, 4.5, Theme::signal_green());
            r.draw_text(
                &format!("房间号：{}", lt.room_id),
                RectF::new(info_card.x + 30.0, info_card.y + 12.0, inner_w - 150.0, 20.0),
                13.2,
                600,
                Theme::text_primary(),
                TextAlign::Left,
                true,
                false,
            );
            let copy_btn = RectF::new(info_card.right() - 112.0, info_card.y + 10.0, 100.0, 28.0);
            let copy_hov = body_rect.contains(self.mouse_pos.0, self.mouse_pos.1)
                && copy_btn.contains(self.mouse_pos.0, self.mouse_pos.1);
            r.draw_liquid_glass_button(
                copy_btn,
                8.0,
                GlassBtnVariant::Tinted(accent),
                copy_hov,
                self.mouse_down,
                self.mouse_pos,
                self.glass_off(),
            );
            r.draw_text(
                "复制邀请链接",
                copy_btn,
                11.8,
                600,
                Theme::on_accent(accent),
                TextAlign::Center,
                true,
                false,
            );
            push_clipped_hit(&mut self.hit_regions, copy_btn, UiAction::LtCopyShareUrl);

            // Online participants avatars + names + VIP / 非VIP indicator
            let mut ux = info_card.x + 14.0;
            let uy = info_card.y + 48.0;
            if lt.users.is_empty() {
                r.draw_text(
                    "等待好友通过邀请链接或私信加入房间...",
                    RectF::new(ux, uy + 8.0, inner_w - 28.0, 22.0),
                    12.2,
                    400,
                    Theme::text_muted(),
                    TextAlign::Left,
                    true,
                    false,
                );
            } else {
                for u in lt.users.iter().take(3) {
                    let chip_w = 160.0f32.min((inner_w - 44.0) / (lt.users.len().min(3) as f32));
                    let chip = RectF::new(ux, uy, chip_w, 40.0);
                    r.fill_rounded_rect(chip, 18.0, Theme::ink(0.06));
                    let av_r = RectF::new(chip.x + 5.0, chip.y + 6.0, 28.0, 28.0);
                    if let Some(ref av) = u.avatar_url {
                        r.draw_rounded_artwork(av, false, av_r, 14.0, 1.0);
                    } else {
                        r.fill_rounded_rect(av_r, 14.0, accent.with_alpha(0.42));
                    }
                    let nm = if u.is_host {
                        format!("{} (房主)", u.nickname)
                    } else {
                        u.nickname.clone()
                    };
                    r.draw_text(
                        &nm,
                        RectF::new(av_r.right() + 7.0, chip.y + 4.0, chip_w - 44.0, 17.0),
                        11.5,
                        600,
                        Theme::text_primary(),
                        TextAlign::Left,
                        true,
                        false,
                    );
                    let u_vip = if u.is_vip { "黑胶 VIP" } else { "非 VIP" };
                    r.draw_text(
                        u_vip,
                        RectF::new(av_r.right() + 7.0, chip.y + 21.0, chip_w - 44.0, 14.0),
                        10.2,
                        500,
                        if u.is_vip {
                            vip_gold_fg
                        } else {
                            Theme::text_muted()
                        },
                        TextAlign::Left,
                        true,
                        false,
                    );
                    ux += chip_w + 8.0;
                }
            }
            y += 112.0;

            // Room Controls Row (with fixed `LtForceResync`!)
            let gap = 8.0f32;
            let bw = (inner_w - gap * 2.0) / 3.0;
            for (i, (lbl, danger, act)) in [
                ("同步房主歌单", false, UiAction::LtSyncRoomPlaylist),
                ("立即校准进度", false, UiAction::LtForceResync),
                ("退出 / 结束房间", true, UiAction::LtEndOrLeaveRoom),
            ]
            .into_iter()
            .enumerate()
            {
                let br = RectF::new(px + (bw + gap) * (i as f32), y, bw, 34.0);
                let bhov = body_rect.contains(self.mouse_pos.0, self.mouse_pos.1)
                    && br.contains(self.mouse_pos.0, self.mouse_pos.1);
                r.draw_liquid_glass_button(
                    br,
                    9.0,
                    if danger {
                        GlassBtnVariant::Tinted(Theme::accent())
                    } else {
                        GlassBtnVariant::Regular
                    },
                    bhov,
                    self.mouse_down,
                    self.mouse_pos,
                    self.glass_off(),
                );
                r.draw_text(
                    lbl,
                    br,
                    12.2,
                    if danger || bhov { 600 } else { 500 },
                    if danger {
                        Color::rgb(255, 255, 255)
                    } else {
                        Theme::text_primary()
                    },
                    TextAlign::Center,
                    true,
                    false,
                );
                push_clipped_hit(&mut self.hit_regions, br, act);
            }
            y += 44.0;

            // Scrollable Room Shared Queue
            r.draw_text(
                &format!("房间共享队列 ({} 首)", lt.room_tracks.len()),
                RectF::new(px, y, inner_w, 20.0),
                12.8,
                600,
                Theme::text_secondary(),
                TextAlign::Left,
                true,
                false,
            );
            y += 24.0;

            if lt.room_tracks.is_empty() {
                r.draw_text(
                    "在 AM Light 任意播放一首网易云歌曲，将自动同步到一起听房间队列。",
                    RectF::new(px, y + 4.0, inner_w, 32.0),
                    12.0,
                    400,
                    Theme::text_muted(),
                    TextAlign::Left,
                    false,
                    true,
                );
                y += 40.0;
            } else {
                for (ti, tr) in lt.room_tracks.iter().enumerate() {
                    let row = RectF::new(px, y, inner_w, 32.0);
                    if row.bottom() >= body_rect.y && row.y <= body_rect.bottom() {
                        let is_cur = self
                            .smtc
                            .adam_id
                            .as_deref()
                            .is_some_and(|a| netease_api::strip_ne_id(a) == netease_api::strip_ne_id(&tr.effective_adam_id()));
                        let rhov = body_rect.contains(self.mouse_pos.0, self.mouse_pos.1)
                            && row.contains(self.mouse_pos.0, self.mouse_pos.1);
                        if is_cur {
                            r.fill_rounded_rect(row, 8.0, accent.with_alpha(0.16));
                        } else if rhov {
                            r.fill_rounded_rect(row, 8.0, Theme::ink(0.075));
                        }
                        let vip_mark = if tr.audio_traits.iter().any(|t| t.eq_ignore_ascii_case("vip")) {
                            " [VIP]"
                        } else {
                            ""
                        };
                        r.draw_text(
                            &format!("{}.  {}{}", ti + 1, tr.name, vip_mark),
                            RectF::new(row.x + 8.0, row.y, inner_w * 0.64, 32.0),
                            12.4,
                            if is_cur { 600 } else { 500 },
                            if is_cur {
                                accent
                            } else {
                                Theme::text_primary()
                            },
                            TextAlign::Left,
                            true,
                            false,
                        );
                        r.draw_text(
                            &tr.artist_name,
                            RectF::new(row.x + inner_w * 0.66, row.y, inner_w * 0.32, 32.0),
                            11.5,
                            400,
                            Theme::text_muted(),
                            TextAlign::Right,
                            true,
                            false,
                        );
                        push_clipped_hit(&mut self.hit_regions, row, UiAction::LtPlayRoomTrack(ti));
                    }
                    y += 34.0;
                }
            }

            // Invite Mutual Friends into Current Active Room!
            y += 10.0;
            r.draw_line(px, y, px + inner_w, y, Theme::separator(), 1.0);
            y += 12.0;
            r.draw_text(
                &format!("邀请互关好友加入当前房间 ({})", lt.mutual_friends.len()),
                RectF::new(px, y + 2.0, inner_w - 92.0, 22.0),
                12.8,
                600,
                Theme::text_secondary(),
                TextAlign::Left,
                true,
                false,
            );
            let rf_btn = RectF::new(px + inner_w - 84.0, y, 84.0, 24.0);
            let rf_hov = body_rect.contains(self.mouse_pos.0, self.mouse_pos.1)
                && rf_btn.contains(self.mouse_pos.0, self.mouse_pos.1);
            r.draw_liquid_glass_button(
                rf_btn,
                7.0,
                GlassBtnVariant::Regular,
                rf_hov,
                self.mouse_down,
                self.mouse_pos,
                self.glass_off(),
            );
            r.draw_text(
                "刷新互关",
                rf_btn,
                11.2,
                500,
                Theme::text_primary(),
                TextAlign::Center,
                true,
                false,
            );
            push_clipped_hit(&mut self.hit_regions, rf_btn, UiAction::LtFetchMutualFriends);
            y += 32.0;

            for fr in &lt.mutual_friends {
                let row = RectF::new(px, y, inner_w, 44.0);
                if row.bottom() >= body_rect.y && row.y <= body_rect.bottom() {
                    r.fill_rounded_rect(row, 9.0, Theme::ink(0.045));
                    let av_r = RectF::new(row.x + 8.0, row.y + 7.0, 30.0, 30.0);
                    if let Some(ref av) = fr.avatar_url {
                        r.draw_rounded_artwork(av, false, av_r, 15.0, 1.0);
                    } else {
                        r.fill_rounded_rect(av_r, 15.0, accent.with_alpha(0.35));
                    }
                    r.draw_text(
                        &fr.nickname,
                        RectF::new(av_r.right() + 10.0, row.y + 5.0, inner_w - 146.0, 18.0),
                        12.5,
                        600,
                        Theme::text_primary(),
                        TextAlign::Left,
                        true,
                        false,
                    );
                    r.draw_text(
                        if fr.is_vip { "互关 · VIP" } else { "互关好友" },
                        RectF::new(av_r.right() + 10.0, row.y + 23.0, inner_w - 146.0, 14.0),
                        10.6,
                        400,
                        if fr.is_vip {
                            vip_gold_fg
                        } else {
                            Theme::text_muted()
                        },
                        TextAlign::Left,
                        true,
                        false,
                    );
                    let invited = lt.invited_friend_ids.contains(&fr.user_id);
                    let inv_btn = RectF::new(row.right() - 78.0, row.y + 9.0, 68.0, 26.0);
                    let ihov = body_rect.contains(self.mouse_pos.0, self.mouse_pos.1)
                        && inv_btn.contains(self.mouse_pos.0, self.mouse_pos.1);
                    r.draw_liquid_glass_button(
                        inv_btn,
                        7.5,
                        if invited {
                            GlassBtnVariant::Regular
                        } else {
                            GlassBtnVariant::Tinted(accent)
                        },
                        ihov,
                        self.mouse_down,
                        self.mouse_pos,
                        self.glass_off(),
                    );
                    r.draw_text(
                        if invited { "已邀请" } else { "邀请" },
                        inv_btn,
                        11.5,
                        600,
                        if invited {
                            Theme::signal_green()
                        } else {
                            Theme::on_accent(accent)
                        },
                        TextAlign::Center,
                        true,
                        false,
                    );
                    push_clipped_hit(
                        &mut self.hit_regions,
                        inv_btn,
                        UiAction::LtInviteFriend {
                            friend_uid: fr.user_id,
                            friend_name: fr.nickname.clone(),
                        },
                    );
                }
                y += 50.0;
            }
        }
        r.pop_clip();

        let total_content_h = (y - content_start_y).max(0.0);
        self.listen_together.modal_max_scroll_y = (total_content_h - body_rect.h).max(0.0);
        self.listen_together.modal_scroll_target_y = self
            .listen_together
            .modal_scroll_target_y
            .clamp(0.0, self.listen_together.modal_max_scroll_y);
        self.listen_together.modal_scroll_y = self
            .listen_together
            .modal_scroll_y
            .clamp(0.0, self.listen_together.modal_max_scroll_y);

        // Draw subtle right-edge scrollbar when modal body scrolls
        if self.listen_together.modal_max_scroll_y > 1.0 {
            let track_h = (body_rect.h - 6.0).max(20.0);
            let thumb_h =
                ((body_rect.h / total_content_h.max(1.0)) * track_h).clamp(24.0, track_h);
            let frac =
                (self.listen_together.modal_scroll_y / self.listen_together.modal_max_scroll_y)
                    .clamp(0.0, 1.0);
            let thumb_y = body_rect.y + 3.0 + frac * (track_h - thumb_h);
            r.fill_rounded_rect(
                RectF::new(modal.right() - 14.0, body_rect.y + 3.0, 3.5, track_h),
                2.0,
                Theme::ink(0.08),
            );
            r.fill_rounded_rect(
                RectF::new(modal.right() - 14.0, thumb_y, 3.5, thumb_h),
                2.0,
                Theme::ink(0.32),
            );
        }
        Self::end_popover_morph_content(r, morph_guard);
        if is_closing {
            self.hit_regions.truncate(hit_mark);
        }
    }

    pub(in crate::app_ui) fn draw_banner_toast(&mut self, r: &mut D2DRenderer, area: RectF, msg: &str, is_err: bool) {
        let is_closing = self.banner_text.is_none();
        let open_t = if self.settings.reduce_motion {
            if is_closing { 0.0 } else { 1.0 }
        } else {
            self.banner_toast_spring.value
        };
        if open_t <= 0.012 {
            self.banner_toast_rect = RectF::default();
            self.banner_hovered = false;
            self.banner_can_expand = false;
            return;
        }
        let u = open_t.max(0.0);
        let tc = open_t.clamp(0.0, 1.0);
        let translated = i18n::translate_ui_text(msg);
        let tr = translated.as_ref();
        let single_w = r.measure_single_line_text_width(tr, 12.8, 500).ceil();
        let compact_cap = if area.w < 360.0 {
            (area.w - 24.0).max(120.0)
        } else {
            (area.w - 60.0).min(560.0).max(220.0)
        };
        let base_w = banner_toast_width_for_area(area.w, msg).min(compact_cap);
        let exp_max_w = (area.w - if area.w < 360.0 { 16.0 } else { 40.0 }).max(base_w);
        let exp_w = (single_w + 36.0).clamp(base_w, exp_max_w);
        let wrap_w = (exp_w - 32.0).max(40.0);
        let wrapped_h = r
            .measure_wrapped_text_height_raw(tr, wrap_w, 12.8, 500)
            .ceil();
        let exp_h = (wrapped_h + 18.0).clamp(36.0, 220.0);
        let can_expand = !is_closing && (single_w > (base_w - 32.0) + 1.0 || exp_h > 38.0);
        self.banner_can_expand = can_expand;

        let expand_t = if self.settings.reduce_motion {
            if can_expand && self.banner_hovered { 1.0 } else { 0.0 }
        } else {
            self.banner_expand_spring.value.clamp(0.0, 1.0)
        };
        let bw = base_w + (exp_w - base_w) * expand_t;
        let bh = 36.0 + (exp_h - 36.0) * expand_t;
        let cur_w = (bw * (0.78 + 0.22 * u)).max(84.0);
        let cur_h = (bh * (0.82 + 0.18 * u)).max(24.0);
        let cur_y = -24.0 + (16.0 - (-24.0)) * u;
        let toast = RectF::new(area.center_x() - cur_w * 0.5, cur_y, cur_w, cur_h);
        let rad = (cur_h * 0.5).min(18.0 - 4.0 * ((cur_h - 36.0) / 24.0).clamp(0.0, 1.0));
        self.banner_toast_rect = if is_closing { RectF::default() } else { toast };

        let glass_alpha = smoothstep(0.0, 0.22, open_t);
        let content_alpha = if is_closing {
            smoothstep(0.45, 0.90, open_t)
        } else {
            smoothstep(0.18, 0.65, open_t)
        };
        let blur_boost = (1.0 - tc).powf(1.4) * 5.0;
        let tint = if is_err {
            Color::rgba(195, 36, 54, 0.86)
        } else {
            Theme::glass_regular_fill()
        };
        r.draw_liquid_glass_ex(
            toast,
            rad,
            16.0,
            tint,
            Theme::glass_rim_light(),
            glass_alpha,
            0.75 * glass_alpha,
            blur_boost,
            self.glass_off(),
        );
        if content_alpha > 0.015 {
            let toast_fg = if is_err {
                Color::rgba(255, 255, 255, content_alpha)
            } else {
                Theme::text_primary().with_alpha(content_alpha)
            };
            if expand_t > 0.08 && exp_h > 38.0 {
                // Keep final wrapped line breaks centered and clipped so lines do not reflow mid-spring.
                let clip_r = toast.inset(12.0, 4.0);
                let text_r = RectF::new(
                    toast.center_x() - wrap_w * 0.5,
                    toast.y + ((toast.h - wrapped_h) * 0.5).max(8.0),
                    wrap_w,
                    (wrapped_h + 4.0).max(16.0),
                );
                r.push_clip(clip_r);
                r.draw_text_raw(tr, text_r, 12.8, 500, toast_fg, TextAlign::Center, false, true);
                r.pop_clip();
            } else {
                r.draw_text_raw(
                    tr,
                    toast.inset(16.0, 0.0),
                    12.8,
                    500,
                    toast_fg,
                    TextAlign::Center,
                    true,
                    false,
                );
            }
        }
        if !is_closing {
            self.hit_regions.push(HitRegion {
                rect: toast,
                action: UiAction::DismissBanner,
            });
        }
    }

    /// Centered frosted `选择本地文件夹` directory checklist modal matching the Local Music redesign.
    pub(in crate::app_ui) fn draw_local_folder_picker_modal(
        &mut self,
        r: &mut D2DRenderer,
        win_rect: RectF,
    ) {
        let Some(mut modal_state) = self.local_folder_modal.take() else {
            return;
        };

        // Backdrop dimming scrim
        r.fill_rect(win_rect, Theme::scrim(0.48));
        self.hit_regions.push(HitRegion {
            rect: win_rect,
            action: UiAction::CloseLocalFolderPickerModal,
        });

        let mw = 460.0f32.min((win_rect.w - 40.0).max(280.0));
        let mh = 446.0f32.min((win_rect.h - 60.0).max(280.0));
        let modal = RectF::new(
            win_rect.center_x() - mw * 0.5,
            win_rect.center_y() - mh * 0.5,
            mw,
            mh,
        );
        self.hit_regions.push(HitRegion {
            rect: modal,
            action: UiAction::SwallowClick,
        });

        // Frosted surface routed strictly through semantic Theme tokens
        r.draw_liquid_glass_ex(
            modal,
            18.0,
            22.0,
            Theme::modal_surface(),
            Theme::glass_rim_light(),
            1.0,
            1.0,
            0.0,
            self.glass_off(),
        );
        r.stroke_rounded_rect(modal, 18.0, Theme::separator(), 1.0);

        // Top header: centered bold title + top-right close `×`
        let close_r = RectF::new(modal.right() - 42.0, modal.y + 14.0, 28.0, 28.0);
        let close_hov = close_r.contains(self.mouse_pos.0, self.mouse_pos.1);
        if close_hov {
            r.fill_rounded_rect(close_r, 14.0, Theme::row_hover());
        }
        r.draw_text(
            "×",
            close_r,
            17.5,
            500,
            if close_hov {
                Theme::text_primary()
            } else {
                Theme::text_secondary()
            },
            TextAlign::Center,
            true,
            false,
        );
        self.hit_regions.push(HitRegion {
            rect: close_r,
            action: UiAction::CloseLocalFolderPickerModal,
        });

        r.draw_text(
            "选择本地文件夹",
            RectF::new(modal.x + 48.0, modal.y + 16.0, modal.w - 96.0, 26.0),
            17.5,
            700,
            Theme::text_primary(),
            TextAlign::Center,
            true,
            false,
        );

        // Subtitle
        r.draw_text(
            "将自动扫描您勾选的目录。",
            RectF::new(modal.x + 24.0, modal.y + 52.0, modal.w - 48.0, 22.0),
            12.6,
            400,
            Theme::text_secondary(),
            TextAlign::Left,
            true,
            false,
        );

        // Scrollable checklist area
        let list_top = modal.y + 84.0;
        let footer_h = 74.0f32;
        let list_h = (modal.bottom() - footer_h - list_top).max(80.0);
        let list_rect = RectF::new(modal.x + 18.0, list_top, modal.w - 36.0, list_h);
        modal_state.list_rect = list_rect;

        let row_h = 38.0f32;
        let row_stride = 40.0f32;
        let total_list_h = (modal_state.entries.len() as f32) * row_stride + 8.0;
        modal_state.max_scroll_y = (total_list_h - list_rect.h).max(0.0);
        modal_state.scroll_y = modal_state.scroll_y.clamp(0.0, modal_state.max_scroll_y);

        r.push_clip(list_rect);
        if modal_state.entries.is_empty() {
            r.draw_text(
                "暂无可选目录，点击下方「添加文件夹」添加本地音乐目录。",
                RectF::new(list_rect.x + 8.0, list_rect.y + 16.0, list_rect.w - 16.0, 40.0),
                12.8,
                400,
                Theme::text_muted(),
                TextAlign::Center,
                false,
                true,
            );
        } else {
            let in_list = list_rect.contains(self.mouse_pos.0, self.mouse_pos.1);
            let white_fg = Color::rgb(255, 255, 255);
            for (idx, ent) in modal_state.entries.iter().enumerate() {
                let ry = list_rect.y + 2.0 + (idx as f32) * row_stride - modal_state.scroll_y;
                if ry + row_h < list_rect.y || ry > list_rect.bottom() {
                    continue;
                }
                let row_r = RectF::new(list_rect.x, ry, list_rect.w - 8.0, row_h);
                let row_hov = in_list && row_r.contains(self.mouse_pos.0, self.mouse_pos.1);
                if row_hov {
                    r.fill_rounded_rect(row_r, 8.0, Theme::row_hover());
                }

                // Rounded checkbox
                let cb_sz = 18.0f32;
                let cb_r = RectF::new(
                    row_r.x + 8.0,
                    row_r.center_y() - cb_sz * 0.5,
                    cb_sz,
                    cb_sz,
                );
                if ent.checked {
                    r.fill_rounded_rect(cb_r, 5.0, Theme::accent());
                    r.draw_icon(SfIcon::Check, cb_r.inset(3.2, 3.2), white_fg);
                } else {
                    r.fill_rounded_rect(cb_r, 5.0, Theme::bg_primary().with_alpha(0.30));
                    r.stroke_rounded_rect(
                        cb_r,
                        5.0,
                        if row_hov {
                            Theme::text_secondary()
                        } else {
                            Theme::text_muted()
                        },
                        1.3,
                    );
                }

                // Folder label / path
                r.draw_text(
                    &ent.label,
                    RectF::new(
                        cb_r.right() + 12.0,
                        row_r.y,
                        (row_r.right() - (cb_r.right() + 12.0) - 8.0).max(40.0),
                        row_r.h,
                    ),
                    13.2,
                    if ent.checked { 500 } else { 400 },
                    if ent.checked {
                        Theme::text_primary()
                    } else {
                        Theme::text_secondary()
                    },
                    TextAlign::Left,
                    true,
                    false,
                );

                let hit_y1 = row_r.y.max(list_rect.y);
                let hit_y2 = row_r.bottom().min(list_rect.bottom());
                if hit_y2 > hit_y1 + 1.0 {
                    self.hit_regions.push(HitRegion {
                        rect: RectF::new(row_r.x, hit_y1, row_r.w, hit_y2 - hit_y1),
                        action: UiAction::ToggleLocalFolderModalEntry(idx),
                    });
                }
            }
        }
        if modal_state.max_scroll_y > 0.5 {
            let track_h = (list_rect.h - 8.0).max(20.0);
            let ratio = (list_rect.h / total_list_h.max(1.0)).clamp(0.12, 0.92);
            let thumb_h = (track_h * ratio).max(22.0);
            let frac = (modal_state.scroll_y / modal_state.max_scroll_y).clamp(0.0, 1.0);
            let thumb_y = list_rect.y + 4.0 + (track_h - thumb_h) * frac;
            r.fill_rounded_rect(
                RectF::new(list_rect.right() - 4.0, thumb_y, 3.0, thumb_h),
                1.5,
                Theme::text_muted().with_alpha(0.45),
            );
        }
        r.pop_clip();

        // Bottom hairline + action buttons: secondary `添加文件夹` + primary accent `确认`
        r.draw_line(
            modal.x + 20.0,
            modal.bottom() - footer_h + 4.0,
            modal.right() - 20.0,
            modal.bottom() - footer_h + 4.0,
            Theme::separator(),
            1.0,
        );
        let btn_w = 136.0f32;
        let btn_h = 38.0f32;
        let btn_gap = 16.0f32;
        let total_bw = btn_w * 2.0 + btn_gap;
        let bx0 = modal.center_x() - total_bw * 0.5;
        let by = modal.bottom() - footer_h + 20.0;

        let add_btn = RectF::new(bx0, by, btn_w, btn_h);
        let add_hov = add_btn.contains(self.mouse_pos.0, self.mouse_pos.1);
        r.fill_rounded_rect(
            add_btn,
            btn_h * 0.5,
            if add_hov {
                Theme::row_hover()
            } else {
                Theme::bg_tertiary()
            },
        );
        r.stroke_rounded_rect(add_btn, btn_h * 0.5, Theme::separator(), 1.0);
        r.draw_text(
            "添加文件夹",
            add_btn,
            13.2,
            600,
            Theme::text_primary(),
            TextAlign::Center,
            true,
            false,
        );
        self.hit_regions.push(HitRegion {
            rect: add_btn,
            action: UiAction::AddFolderInLocalFolderModal,
        });

        let ok_btn = RectF::new(add_btn.right() + btn_gap, by, btn_w, btn_h);
        let ok_hov = ok_btn.contains(self.mouse_pos.0, self.mouse_pos.1);
        r.fill_rounded_rect(
            ok_btn,
            btn_h * 0.5,
            if ok_hov && self.mouse_down {
                Theme::accent().with_alpha(0.84)
            } else if ok_hov {
                Theme::accent_hover()
            } else {
                Theme::accent()
            },
        );
        r.draw_text(
            "确认",
            ok_btn,
            13.2,
            600,
            Color::rgb(255, 255, 255),
            TextAlign::Center,
            true,
            false,
        );
        self.hit_regions.push(HitRegion {
            rect: ok_btn,
            action: UiAction::ConfirmLocalFolderPickerModal,
        });

        self.local_folder_modal = Some(modal_state);
    }
}
