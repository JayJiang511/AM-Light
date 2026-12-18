mod index;
use super::*;
use index::Setting;
use settings_nav::SettingsSectionId as Section;

impl AppUi {
    pub(super) fn request_settings_window(&mut self, section: Option<Section>) -> bool {
        if self.wake_hwnd == 0 || self.settings_window_view {
            return false;
        }
        if section.is_some() {
            self.pending_settings_section = section;
        }
        Self::post_win_msg(self.wake_hwnd, WM_APP_SETTINGS_WINDOW);
        true
    }
}

pub(crate) const SETTINGS_TITLEBAR_H: f32 = 52.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SettingsWindowCmd {
    Minimize,
    ToggleMaximize,
    Close,
}

#[derive(Clone, Copy)]
enum Link {
    Search,
    Clear,
    Category(Section),
    Target(&'static Setting),
    WindowControl(SettingsWindowCmd),
}

#[derive(Default)]
pub(crate) struct SettingsSurface {
    query: String,
    proxy_editor: Option<(NetworkProxyTarget, String)>,
    plugin_focus: Option<PluginFocusedInput>,
    source_focus: bool,
    nas_focus: Option<u8>,
    token_focus: bool,
    focused: bool,
    scroll: f32,
    scroll_target: f32,
    scroll_vel: f32,
    last_frame_at: Option<Instant>,
    max_scroll: f32,
    pointer: (f32, f32),
    pressed: bool,
    drag: Option<ActiveDrag>,
    hits: Vec<HitRegion>,
    links: Vec<(RectF, Link)>,
    target: Option<&'static Setting>,
    highlight: Option<(&'static Setting, Instant)>,
    section_fade_since: Option<Instant>,
    open_fade_since: Option<Instant>,
    pending_window_cmd: Option<SettingsWindowCmd>,
    pub(crate) surrogate: Option<u16>,
    pub(crate) animating: bool,
}

impl SettingsSurface {
    // Borrow the player's live model on the UI thread. Route, input and scroll belong
    // to this HWND only. The same typed actions still have a single settings writer.
    fn scoped<T>(&mut self, ui: &mut AppUi, run: impl FnOnce(&mut Self, &mut AppUi) -> T) -> T {
        use std::mem::{replace, swap};
        let route = replace(&mut ui.route, PageRoute::Settings);
        let previous_scroll = (ui.scroll_target_y, ui.scroll_vel_y);
        let main_search = std::mem::take(&mut ui.search_box_rect);
        let main_flags = (
            ui.show_lyrics_overlay,
            ui.minimal_mode,
            ui.search_focused,
            ui.narrow_sidebar_overlay_open,
            ui.show_more_popover,
            ui.show_queue_popover,
        );
        ui.show_lyrics_overlay = false;
        ui.minimal_mode = false;
        ui.search_focused = false;
        ui.narrow_sidebar_overlay_open = false;
        ui.show_more_popover = false;
        ui.show_queue_popover = false;
        ui.settings_window_view = true;
        swap(&mut self.proxy_editor, &mut ui.network_proxy_editor);
        swap(&mut self.plugin_focus, &mut ui.plugins_ui.focused_input);
        swap(&mut self.source_focus, &mut ui.custom_source_ui.url_focused);
        swap(&mut self.nas_focus, &mut ui.nas_editor.focused_field);
        swap(&mut self.token_focus, &mut ui.token_box_focused);
        swap(&mut self.hits, &mut ui.hit_regions);
        swap(&mut self.pointer, &mut ui.mouse_pos);
        swap(&mut self.pressed, &mut ui.mouse_down);
        swap(&mut self.drag, &mut ui.active_drag);
        swap(&mut self.scroll, &mut ui.scroll_y);
        swap(&mut self.max_scroll, &mut ui.max_scroll_y);
        ui.scroll_target_y = ui.scroll_y;
        ui.scroll_vel_y = 0.;
        let result = run(self, ui);
        swap(&mut self.max_scroll, &mut ui.max_scroll_y);
        swap(&mut self.scroll, &mut ui.scroll_y);
        swap(&mut self.drag, &mut ui.active_drag);
        swap(&mut self.pressed, &mut ui.mouse_down);
        swap(&mut self.pointer, &mut ui.mouse_pos);
        swap(&mut self.proxy_editor, &mut ui.network_proxy_editor);
        swap(&mut self.plugin_focus, &mut ui.plugins_ui.focused_input);
        swap(&mut self.source_focus, &mut ui.custom_source_ui.url_focused);
        swap(&mut self.nas_focus, &mut ui.nas_editor.focused_field);
        swap(&mut self.token_focus, &mut ui.token_box_focused);
        swap(&mut self.hits, &mut ui.hit_regions);
        ui.settings_window_view = false;
        ui.search_box_rect = main_search;
        (ui.scroll_target_y, ui.scroll_vel_y) = previous_scroll;
        (
            ui.show_lyrics_overlay,
            ui.minimal_mode,
            ui.search_focused,
            ui.narrow_sidebar_overlay_open,
            ui.show_more_popover,
            ui.show_queue_popover,
        ) = main_flags;
        ui.route = route;
        result
    }

    pub(crate) fn trigger_open_transition(&mut self, reduce_motion: bool) {
        self.section_fade_since = None;
        self.open_fade_since = (!reduce_motion).then(Instant::now);
    }

    pub(crate) fn open(&mut self, ui: &mut AppUi) {
        if let Some(section) = ui.pending_settings_section.take() {
            let label = if std::mem::take(&mut ui.settings_scroll_to_compat_diag) {
                ui.settings_nav.set_disclosure_open(
                    settings_nav::SettingsDisclosureSection::Diagnostics,
                    true,
                );
                "诊断与修复"
            } else if ui.settings_scroll_to_local_nas {
                "添加网络源"
            } else {
                ""
            };
            self.select(
                ui,
                section,
                index::SETTINGS.iter().find(|s| s.label == label),
            );
            ui.settings_scroll_to_local_nas = false;
        } else if ui.settings_nav.active_subpage.is_none() {
            self.select(ui, Section::General, None);
        }
        if ui.wake_hwnd != 0 {
            ui.refresh_devices_and_prefs(false);
            ui.refresh_drm_health_async(false);
            ui.refresh_amp_compat_async(false);
            if ui.recent_playback_mismatches.is_empty() {
                ui.recent_playback_mismatches = am_agent::recent_playback_mismatches();
            }
        }
    }
    fn clear_editor(&mut self) {
        self.proxy_editor = None;
        self.plugin_focus = None;
        self.source_focus = false;
        self.nas_focus = None;
        self.token_focus = false;
    }
    pub(crate) fn reset_focus(ui: &mut AppUi) {
        ui.plugins_ui.focused_input = None;
        ui.plugins_ui.active_slider_drag = None;
        ui.settings_nav.lyrics_font_language_search_focused = false;
        ui.network_proxy_editor = None;
        ui.token_box_focused = false;
        ui.nas_editor.focused_field = None;
        ui.custom_source_ui.url_focused = false;
        ui.show_output_device_popover = false;
        if ui.recording_global_hotkey.take().is_some() {
            AppUi::post_win_msg(ui.wake_hwnd, WM_APP_SYNC_GLOBAL_HOTKEYS);
        }
    }
    fn select(&mut self, ui: &mut AppUi, section: Section, target: Option<&'static Setting>) {
        let prev_section = ui.settings_nav.active_subpage;
        let nas = ui.settings_scroll_to_local_nas;
        Self::reset_focus(ui);
        self.clear_editor();
        if nas {
            self.nas_focus = Some(0);
        }
        if matches!(
            section,
            Section::Plugins | Section::Appearance | Section::Lyrics
        ) {
            ui.ensure_plugins_loaded();
        }
        ui.settings_nav.open_subpage_instant(section);
        self.target = target;
        if let Some(item) = target {
            item.reveal(ui);
        }
        if prev_section.is_some() && prev_section != Some(section) && !ui.settings.reduce_motion {
            self.section_fade_since = Some(Instant::now());
        } else if ui.settings.reduce_motion {
            self.section_fade_since = None;
        }
        self.query.clear();
        self.focused = false;
        self.reset_scroll();
        self.highlight = None;
        self.links.clear();
        self.hits.clear();
    }
    fn reset_scroll(&mut self) {
        self.scroll = 0.;
        self.scroll_target = 0.;
        self.scroll_vel = 0.;
    }
    pub(crate) fn take_window_cmd(&mut self) -> Option<SettingsWindowCmd> {
        self.pending_window_cmd.take()
    }
    fn activate(&mut self, ui: &mut AppUi, link: Link) {
        match link {
            Link::Search | Link::Clear => {
                Self::reset_focus(ui);
                self.clear_editor();
                self.focused = true;
                if matches!(link, Link::Clear) {
                    self.query.clear();
                    self.reset_scroll();
                }
            }
            Link::Category(section) => self.select(ui, section, None),
            Link::Target(item) => self.select(ui, item.section, Some(item)),
            Link::WindowControl(cmd) => self.pending_window_cmd = Some(cmd),
        }
    }
    pub(crate) fn focus_search(&mut self, ui: &mut AppUi) {
        self.activate(ui, Link::Search);
    }
    pub(crate) fn text(&mut self, ui: &mut AppUi, ch: char) {
        if !self.focused {
            self.scoped(ui, |_, ui| ui.on_char_input(ch));
            return;
        }
        match ch {
            '\u{8}' => {
                self.query.pop();
            }
            '\r' => {
                if !self.query.trim().is_empty() {
                    if let Some(item) = index::results(&self.query).first() {
                        self.activate(ui, Link::Target(item));
                    }
                }
            }
            c if !c.is_control() && self.query.len() < 256 => self.query.push(c),
            _ => return,
        }
        self.reset_scroll();
    }
    pub(crate) fn paste(&mut self, ui: &mut AppUi, text: &str) {
        if self.focused {
            self.query = text.trim().chars().take(128).collect();
            self.reset_scroll();
        } else {
            self.scoped(ui, |_, ui| ui.on_paste_text(text));
        }
    }
    pub(crate) fn escape(&mut self, ui: &mut AppUi) -> bool {
        if self.focused || !self.query.is_empty() {
            self.query.clear();
            self.focused = false;
            self.reset_scroll();
            return true;
        }
        if self.proxy_editor.take().is_some() {
            return true;
        }
        if ui.settings_nav.lyrics_font_language_picker_open {
            ui.settings_nav.close_language_picker();
            return true;
        }
        if ui.show_output_device_popover
            || ui.recording_global_hotkey.is_some()
            || ui.local_folder_modal.is_some()
            || ui.update_modal.is_some()
            || ui.listen_together.modal_open
        {
            return self.scoped(ui, |_, ui| ui.handle_escape_key());
        }
        false
    }
    pub(crate) fn wheel(&mut self, ui: &mut AppUi, delta: f32) {
        if ui.show_output_device_popover
            || ui.local_folder_modal.is_some()
            || ui.listen_together.modal_open
        {
            self.scoped(ui, |_, ui| {
                ui.on_wheel(delta);
                ui.output_device_scroll_y = ui.output_device_scroll_target_y;
            });
        } else {
            let step = delta * 108.0;
            self.scroll_target = (self.scroll_target - step).clamp(0., self.max_scroll);
            if ui.settings.reduce_motion {
                self.scroll = self.scroll_target;
                self.scroll_vel = 0.;
            } else if !self.animating {
                self.last_frame_at = Some(Instant::now());
            }
        }
    }
    pub(crate) fn cancel_drag(&mut self, ui: &mut AppUi) {
        self.pressed = false;
        self.drag = None;
        ui.plugins_ui.active_slider_drag = None;
    }
    pub(crate) fn interactive(&self, x: f32, y: f32) -> bool {
        self.links.iter().any(|(rect, _)| rect.contains(x, y))
            || self.hits.iter().any(|h| h.rect.contains(x, y))
    }
    pub(crate) fn motion(&mut self, ui: &mut AppUi, x: f32, y: f32) {
        self.pointer = (x, y);
        if self.drag.is_some() {
            let is_sb = matches!(self.drag, Some(ActiveDrag::PageScrollbar { .. }));
            self.scoped(ui, |_, ui| ui.apply_drag_at_xy(x, y, false));
            if is_sb {
                self.scroll_target = self.scroll;
                self.scroll_vel = 0.;
            }
        }
    }
    pub(crate) fn down(&mut self, ui: &mut AppUi, x: f32, y: f32) {
        self.pointer = (x, y);
        self.pressed = true;
        if !self.links.iter().any(|(r, _)| r.contains(x, y)) {
            self.focused = false;
            self.scoped(ui, |_, ui| ui.on_mouse_down(x, y));
            if matches!(self.drag, Some(ActiveDrag::PageScrollbar { .. })) {
                self.scroll_target = self.scroll;
                self.scroll_vel = 0.;
            }
        }
    }
    pub(crate) fn up(&mut self, ui: &mut AppUi, x: f32, y: f32) {
        if !self.pressed {
            return;
        }
        self.pressed = false;
        self.pointer = (x, y);
        if let Some(drag) = self.drag.take() {
            let is_sb = matches!(drag, ActiveDrag::PageScrollbar { .. });
            self.scoped(ui, |_, ui| {
                ui.active_drag = Some(drag);
                ui.apply_drag_at_xy(x, y, true);
                ui.active_drag = None;
                ui.plugins_ui.active_slider_drag = None;
            });
            if is_sb {
                self.scroll_target = self.scroll;
                self.scroll_vel = 0.;
            }
            return;
        }
        if let Some(&(_, link)) = self
            .links
            .iter()
            .rev()
            .find(|(rect, _)| rect.contains(x, y))
        {
            self.activate(ui, link);
            return;
        }
        let act = self
            .hits
            .iter()
            .rev()
            .find(|hit| hit.rect.contains(x, y))
            .map(|hit| hit.action.clone());
        match act {
            Some(
                UiAction::SettingsJumpSection(section) | UiAction::OpenSettingsSubpage(section),
            ) => self.select(ui, section, None),
            Some(
                action @ (UiAction::SetPlaybackBackend(_)
                | UiAction::SelectPluginBackend(_)
                | UiAction::RefreshCurrentView),
            ) => ui.execute_action(action),
            Some(action) => self.scoped(ui, |_, ui| ui.execute_action(action)),
            None => ui.show_output_device_popover = false,
        }
    }

    #[cfg(test)]
    pub(crate) fn draw(&mut self, ui: &mut AppUi, r: &mut D2DRenderer) {
        self.draw_ex(ui, r, false);
    }
    pub(crate) fn draw_ex(&mut self, ui: &mut AppUi, r: &mut D2DRenderer, maximized: bool) {
        let now = Instant::now();
        let dt = self
            .last_frame_at
            .map(|prev| now.duration_since(prev).as_secs_f32())
            .unwrap_or(1.0 / 60.0)
            .clamp(0.001, 0.05);
        self.last_frame_at = Some(now);
        self.scoped(ui, |surface, ui| surface.render(ui, r, maximized, dt));
    }
    fn render(&mut self, ui: &mut AppUi, r: &mut D2DRenderer, maximized: bool, dt: f32) {
        if ui.settings.reduce_motion {
            ui.scroll_y = self.scroll_target;
            self.scroll_vel = 0.;
        } else {
            step_critically_damped_scroll(
                &mut ui.scroll_y,
                &mut self.scroll_vel,
                self.scroll_target,
                dt,
            );
        }
        let w = r.logical_width();
        let h = r.logical_height();
        let sidebar = (w * 0.24).clamp(184., 234.);
        let width = (w - sidebar - 48.).min(700.);
        let x = sidebar + (w - sidebar - width) * 0.5;
        let light = Theme::is_light();
        r.set_light_mode(light);
        r.set_surface_style(ui.surface_style());
        r.set_frosted_glass_opacity(ui.settings.frosted_glass_opacity);
        r.set_frosted_glass_resolution(ui.settings.frosted_glass_resolution);
        let _ = r.set_lyrics_font_style(&ui.settings.lyrics_font_style);
        let section = ui.settings_nav.active_subpage.unwrap_or(Section::General);
        let searching = !self.query.trim().is_empty();
        let top = if section == Section::Plugins && !searching {
            94.
        } else {
            64.
        };
        let frame = RectF::new(0., 0., w, h);
        let body = RectF::new(sidebar, top, w - sidebar, h - top);
        let bg = Theme::settings_canvas_bg().with_alpha(1.);
        let ink = Theme::text_primary();
        let muted = Theme::text_secondary();
        self.links.clear();
        ui.hit_regions.clear();
        self.animating = false;
        let old_settling = ui.has_settling_toggle;
        ui.has_settling_toggle = false;
        ui.settings_nav.subpage_trans_spring.snap(1.);
        #[cfg(test)]
        ui.seen_toggle_ids_this_frame.clear();
        let (open_alpha, open_dy) = if !ui.settings.reduce_motion {
            if let Some(since) = self.open_fade_since {
                let raw = (since.elapsed().as_secs_f32() / 0.18).clamp(0.0, 1.0);
                if raw >= 1.0 {
                    self.open_fade_since = None;
                    (1.0f32, 0.0f32)
                } else {
                    let eased = 1.0 - (1.0 - raw).powi(3);
                    self.animating = true;
                    (0.08 + 0.92 * eased, (1.0 - eased) * 6.0)
                }
            } else {
                (1.0, 0.0)
            }
        } else {
            self.open_fade_since = None;
            (1.0, 0.0)
        };
        let use_premul_fade = r.premultiplied_swapchain && open_alpha < 0.995;
        if use_premul_fade {
            r.begin_draw(Color::rgba(0, 0, 0, 0.0));
        } else {
            r.begin_draw(bg);
        }
        let pushed_open_fade = use_premul_fade && r.push_opacity_layer(frame, open_alpha);
        if use_premul_fade {
            r.fill_rect(frame, bg);
        }
        let title = if searching {
            "搜索结果"
        } else {
            section.full_title()
        };
        let title_right_limit = (w - 134.).max(x + 120.);
        let title_w = (title_right_limit - (x + 4.)).min(width - 8.).max(80.);
        r.draw_text(
            title,
            RectF::new(x + 4., 8., title_w, 48.),
            23.,
            700,
            ink,
            TextAlign::Left,
            true,
            false,
        );
        if !searching && section == Section::Plugins {
            let red = if light {
                Color::rgb(180, 22, 40)
            } else {
                Color::rgb(255, 119, 126)
            };
            r.draw_text(
                "实验性功能，不保证在后续版本中继续可用",
                RectF::new(x + 4., 50., width - 8., 40.),
                13.5,
                600,
                red,
                TextAlign::Left,
                true,
                true,
            );
        }
        let (section_alpha, section_dy) = if !searching && !ui.settings.reduce_motion {
            if let Some(since) = self.section_fade_since {
                let raw = (since.elapsed().as_secs_f32() / 0.16).clamp(0.0, 1.0);
                if raw >= 1.0 {
                    self.section_fade_since = None;
                    (1.0f32, 0.0f32)
                } else {
                    let eased = 1.0 - (1.0 - raw).powi(3);
                    self.animating = true;
                    (0.32 + 0.68 * eased, (1.0 - eased) * 8.0)
                }
            } else {
                (1.0, 0.0)
            }
        } else {
            self.section_fade_since = None;
            (1.0, 0.0)
        };
        r.push_clip(body);
        let pushed_section_fade = section_alpha < 0.995 && r.push_opacity_layer(body, section_alpha);
        let mut y = top + 6. + section_dy + open_dy - ui.scroll_y;
        if searching {
            let matches = index::results(&self.query);
            if matches.is_empty() {
                r.draw_text(
                    "未找到匹配的设置",
                    RectF::new(x, y, width, 60.),
                    15.,
                    400,
                    muted,
                    TextAlign::Center,
                    true,
                    false,
                );
            }
            for setting in matches {
                if y + 60. > top && y < h {
                    self.link_row(ui, r, RectF::new(x, y, width, 56.), setting, true);
                }
                y += 62.;
            }
        } else {
            ui.settings_locating = self.target.is_some();
            y = ui.draw_settings_page(r, x, y, width) + 6.;
            ui.settings_locating = false;
            r.draw_text(
                "您可能在找",
                RectF::new(x + 12., y, width - 24., 32.),
                14.,
                600,
                muted,
                TextAlign::Left,
                true,
                false,
            );
            y += 34.;
            AppUi::draw_ipad_card_box(r, RectF::new(x, y, width, 3. * 44.), false);
            for (i, setting) in index::related(section).into_iter().enumerate() {
                if i > 0 {
                    AppUi::draw_ipad_divider(r, x, width, y);
                }
                self.link_row(ui, r, RectF::new(x, y, width, 44.), setting, false);
                y += 44.;
            }
        }
        ui.max_scroll_y = (y - section_dy - open_dy + 32. + ui.scroll_y - h).max(0.);
        let mut jumped = false;
        let mut desired = self.scroll_target;
        if let Some(setting) = self.target.take() {
            let mut anchor = setting.anchor(&ui.hit_regions);
            if anchor.is_none() {
                let parent = match section {
                    Section::Appearance
                        if setting.label.starts_with("背景") || setting.label.contains("渐变") =>
                    {
                        "应用背景"
                    }
                    Section::Appearance => "表面材质",
                    Section::Audio => "WASAPI 独占输出 (绕过 SRC)",
                    _ => "播放后端切换",
                };
                anchor = index::SETTINGS
                    .iter()
                    .find(|item| item.label == parent)
                    .and_then(|i| i.anchor(&ui.hit_regions));
                ui.set_banner("请先选择对应的音源或启用相关选项".to_string(), false);
            }
            if let Some(rect) = anchor {
                desired = ui.scroll_y + rect.center_y() - body.y - body.h * 0.4;
                self.highlight = Some((setting, Instant::now()));
                jumped = true;
            }
        }
        if let Some((setting, since)) = self.highlight.filter(|_| !searching) {
            let alpha = 1. - since.elapsed().as_secs_f32() / 1.8;
            if alpha <= 0. {
                self.highlight = None;
            } else if let Some(rect) = setting.anchor(&ui.hit_regions) {
                let row = RectF::new(x + 4., rect.center_y() - 21., width - 8., 42.);
                r.fill_rounded_rect(row, 9., Theme::accent().with_alpha(alpha * 0.10));
                r.stroke_rounded_rect(row, 9., Theme::accent().with_alpha(alpha * 0.8), 1.4);
                self.animating = true;
            }
        }
        if pushed_section_fade {
            r.pop_layer();
        }
        r.pop_clip();
        self.links.retain_mut(|(rect, _)| {
            let end = rect.bottom();
            rect.y = rect.y.max(top);
            rect.h = end - rect.y;
            rect.h > 0.
        });
        clip_hit_regions_below_topbar(&mut ui.hit_regions, top);
        let clamped_target = desired.clamp(0., ui.max_scroll_y);
        self.scroll_target = clamped_target;
        if ui.settings.reduce_motion {
            if (clamped_target - ui.scroll_y).abs() > 0.01 {
                ui.scroll_y = clamped_target;
                self.scroll_vel = 0.;
                self.animating = true;
            }
        } else {
            if ui.scroll_y > ui.max_scroll_y {
                ui.scroll_y = ui.max_scroll_y;
                if self.scroll_vel > 0. {
                    self.scroll_vel = 0.;
                }
            }
            if jumped || (self.scroll_target - ui.scroll_y).abs() > 0.12 || self.scroll_vel.abs() > 0.8 {
                self.animating = true;
            }
        }
        if ui.max_scroll_y > 0. {
            let track = RectF::new(w - 14., top, 14., body.h);
            let height = (body.h * body.h / (body.h + ui.max_scroll_y)).max(34.);
            let thumb = RectF::new(
                w - 8.,
                top + (body.h - height) * ui.scroll_y / ui.max_scroll_y,
                4.,
                height,
            );
            r.fill_rounded_rect(thumb, 2., Theme::ink(0.27));
            ui.hit_regions.push(HitRegion {
                rect: track,
                action: UiAction::ScrubPageScrollbar { track, thumb },
            });
        }
        r.fill_rect(
            RectF::new(0., 0., sidebar, h),
            Theme::sidebar_opaque().with_alpha(1.),
        );
        r.draw_line(sidebar, 0., sidebar, h, Theme::ink(0.10), 1.);
        r.draw_text(
            "设置",
            RectF::new(20., 9., sidebar - 36., 46.),
            21.,
            700,
            ink,
            TextAlign::Left,
            true,
            false,
        );
        let search = RectF::new(12., 61., sidebar - 24., 35.);
        let (mx, my) = ui.mouse_pos;
        r.draw_liquid_glass_button(
            search,
            13.,
            GlassBtnVariant::Regular,
            search.contains(mx, my) || self.focused,
            ui.mouse_down,
            ui.mouse_pos,
            ui.glass_off(),
        );
        if self.focused {
            r.stroke_rounded_rect(search, 13., Theme::accent(), 1.5);
        }
        r.draw_icon(SfIcon::Search, RectF::new(23., 71., 15., 15.), muted);
        let label = if self.focused {
            format!("{}▏", self.query)
        } else if self.query.is_empty() {
            i18n::translate_ui_text("搜索设置").into_owned()
        } else {
            self.query.clone()
        };
        r.draw_text_raw(
            &label,
            RectF::new(45., 61., sidebar - 85., 35.),
            13.,
            400,
            if self.query.is_empty() { muted } else { ink },
            TextAlign::Left,
            true,
            false,
        );
        self.links.push((search, Link::Search));
        if !self.query.is_empty() {
            let clear = RectF::new(search.right() - 29., 64., 28., 28.);
            r.draw_icon(SfIcon::WinClose, clear.inset(8., 8.), muted);
            self.links.push((clear, Link::Clear));
        }
        let pitch = ((h - 127.) / 9.).clamp(32., 46.);
        for (i, category) in Section::HOME_ORDER.into_iter().enumerate() {
            let rect = RectF::new(10., 114. + i as f32 * pitch, sidebar - 20., pitch - 4.);
            let selected = category == section && !searching;
            if selected || rect.contains(mx, my) {
                r.fill_rounded_rect(
                    rect,
                    10.,
                    if selected {
                        Theme::accent_soft()
                    } else {
                        Theme::row_hover()
                    },
                );
            }
            let icon = RectF::new(21., rect.center_y() - 9., 18., 18.);
            r.draw_icon(
                category.icon(),
                icon,
                if selected { Theme::accent() } else { muted },
            );
            let name = category.full_title();
            let name =
                if r.measure_single_line_text_width(&i18n::translate_ui_text(name), 13.5, 500)
                    > sidebar - 64.
                {
                    category.short_title()
                } else {
                    name
                };
            r.draw_text(
                name,
                RectF::new(49., rect.y, sidebar - 63., rect.h),
                13.5,
                if selected { 600 } else { 400 },
                ink,
                TextAlign::Left,
                true,
                false,
            );
            self.links.push((rect, Link::Category(category)));
        }
        if ui.show_output_device_popover
            || ui.local_folder_modal.is_some()
            || ui.listen_together.modal_open
            || ui.update_modal.is_some()
        {
            self.links.clear();
            ui.hit_regions.clear();
            if ui.show_output_device_popover {
                ui.output_device_popover_open_spring.snap(1.);
                ui.draw_output_device_popover(r, frame);
            }
            if ui.local_folder_modal.is_some() {
                ui.draw_local_folder_picker_modal(r, frame);
            }
            if ui.listen_together.modal_open {
                ui.lt_modal_open_spring.snap(1.);
                ui.draw_listen_together_modal(r, frame);
            }
            if ui.update_modal.is_some() {
                ui.update_modal_open_spring.snap(1.);
                ui.draw_update_available_modal(r, frame);
            }
        }
        if let Some((msg, err, time)) = &ui.banner_text {
            if time.elapsed().as_millis() < ui.banner_duration_ms as u128 {
                let bar_w = (w - 140. - x).min(width).max(160.);
                let bar = RectF::new(x, 7., bar_w, 44.);
                r.fill_rounded_rect(bar, 14., Theme::card_surface().with_alpha(1.));
                r.draw_text(
                    msg,
                    bar.inset(12., 0.),
                    13.,
                    500,
                    if *err { Theme::accent() } else { ink },
                    TextAlign::Center,
                    true,
                    true,
                );
            }
        }
        // Custom frameless window controls (Minimize / Maximize-Restore / Close)
        let ctrl_size = 32.;
        let ctrl_gap = 6.;
        let ctrl_y = 10.;
        let close_x = w - 14. - ctrl_size;
        let max_x = close_x - ctrl_gap - ctrl_size;
        let min_x = max_x - ctrl_gap - ctrl_size;
        let win_controls = [
            (min_x, SfIcon::WinMinimize, SettingsWindowCmd::Minimize, false),
            (
                max_x,
                if maximized {
                    SfIcon::WinRestore
                } else {
                    SfIcon::WinMaximize
                },
                SettingsWindowCmd::ToggleMaximize,
                false,
            ),
            (close_x, SfIcon::WinClose, SettingsWindowCmd::Close, true),
        ];
        for (cx, icon, cmd, is_close) in win_controls {
            let rect = RectF::new(cx, ctrl_y, ctrl_size, ctrl_size);
            let hovered = rect.contains(mx, my);
            if hovered {
                let fill = if is_close {
                    Color::rgba(232, 17, 35, if ui.mouse_down { 0.96 } else { 0.86 })
                } else {
                    Theme::ink(if ui.mouse_down { 0.16 } else { 0.09 })
                };
                r.fill_rounded_rect(rect, ctrl_size * 0.5, fill);
            }
            let icon_col = if is_close && hovered {
                Color::rgb(255, 255, 255)
            } else {
                ink.with_alpha(if hovered { 0.96 } else { 0.72 })
            };
            r.draw_icon(icon, rect.inset(9.5, 9.5), icon_col);
            self.links.push((rect, Link::WindowControl(cmd)));
        }
        if pushed_open_fade {
            r.pop_layer();
        }
        self.animating |= ui.has_settling_toggle
            || r.has_active_glass_motion()
            || (section == Section::Plugins && !searching && ui.plugins_ui.has_settling_anims());
        ui.has_settling_toggle = old_settling;
        let corner_r = if maximized {
            0.0
        } else {
            ui.settings.window_corner_radius.clamp(0.0, 28.0)
        };
        r.end_window_draw_and_present_alpha(corner_r, maximized, 0, open_alpha);
    }
    fn link_row(
        &mut self,
        ui: &AppUi,
        r: &mut D2DRenderer,
        rect: RectF,
        setting: &'static Setting,
        result: bool,
    ) {
        let hovered = rect.contains(ui.mouse_pos.0, ui.mouse_pos.1);
        if hovered || result {
            r.fill_rounded_rect(
                rect.inset(3., 1.),
                10.,
                if hovered {
                    Theme::row_hover()
                } else {
                    Theme::card_surface()
                },
            );
        }
        let label = RectF::new(
            rect.x + 17.,
            rect.y,
            rect.w - 55.,
            if result { 33. } else { rect.h },
        );
        r.draw_text(
            setting.label,
            label,
            14.,
            500,
            Theme::text_primary(),
            TextAlign::Left,
            true,
            false,
        );
        if result {
            r.draw_text(
                setting.section.full_title(),
                RectF::new(label.x, rect.y + 29., label.w, 20.),
                12.,
                400,
                Theme::text_secondary(),
                TextAlign::Left,
                true,
                false,
            );
        }
        r.draw_icon(
            SfIcon::ChevronRight,
            RectF::new(rect.right() - 28., rect.center_y() - 6., 12., 12.),
            Theme::text_muted(),
        );
        self.links.push((rect, Link::Target(setting)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, WS_EX_TOOLWINDOW, WS_POPUP,
    };
    #[test]
    fn detached_settings_navigation_search_and_real_d2d() {
        let _sandbox = crate::paths::ScopedTestDataDir::temp_unique("settings-window");
        let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW,
                windows::core::w!("STATIC"),
                windows::core::w!("Preferences proof"),
                WS_POPUP,
                0,
                0,
                980,
                720,
                None,
                None,
                None,
                None,
            )
        }
        .unwrap();
        let mut r = D2DRenderer::new(hwnd, 980, 720, 1.).unwrap();
        let mut ui = AppUi::new(0);
        let old_language = i18n::active_language();
        let light = Theme::is_light();
        Theme::set_light_mode(true);
        i18n::set_active_language(AppLanguage::ZhCn);
        ui.settings.reduce_motion = true;
        ui.route = PageRoute::LibSongs;
        ui.scroll_y = 230.;
        ui.show_lyrics_overlay = true;
        ui.search_query = "my song".into();
        let mut s = SettingsSurface::default();
        s.open(&mut ui);
        let save = |r: &D2DRenderer, name: &str| {
            if let Some(dir) = std::env::var_os("AM_SETTINGS_PROOF") {
                std::fs::create_dir_all(&dir).unwrap();
                r.save_backbuffer_to_png(&PathBuf::from(dir).join(format!("{name}.png")))
                    .unwrap();
            }
        };
        assert_eq!(ui.settings_nav.active_subpage, Some(Section::General));
        s.draw(&mut ui, &mut r);
        save(&r, "general");
        let proxy = s
            .hits
            .iter()
            .find(|hit| {
                matches!(
                    hit.action,
                    UiAction::FocusNetworkProxyUrl(NetworkProxyTarget::Playback)
                )
            })
            .unwrap()
            .rect;
        s.down(&mut ui, proxy.center_x(), proxy.center_y());
        s.up(&mut ui, proxy.center_x(), proxy.center_y());
        s.paste(&mut ui, "https://127.0.0.1:7890");
        assert!(ui.network_proxy_editor.is_none());
        s.text(&mut ui, '\r');
        assert_eq!(ui.settings.playback_proxy_url, "https://127.0.0.1:7890");
        ui.banner_text = None;
        let row = s
            .hits
            .iter()
            .find(|h| matches!(h.action, UiAction::ToggleGlobalHotkeys))
            .unwrap()
            .rect;
        let previous = ui.settings.global_hotkeys_enabled;
        s.down(&mut ui, row.center_x(), row.center_y());
        s.up(&mut ui, row.center_x(), row.center_y());
        assert_ne!(ui.settings.global_hotkeys_enabled, previous);
        for section in Section::HOME_ORDER {
            let rect = s
                .links
                .iter()
                .find(|(_, link)| matches!(link,Link::Category(c) if *c==section))
                .unwrap()
                .0;
            s.down(&mut ui, rect.center_x(), rect.center_y());
            s.up(&mut ui, rect.center_x(), rect.center_y());
            s.draw(&mut ui, &mut r);
            assert_eq!(ui.settings_nav.active_subpage, Some(section));
            assert_eq!(
                s.links
                    .iter()
                    .filter(|(_, link)| matches!(link, Link::Target(_)))
                    .count(),
                3
            );
            assert_eq!(ui.route, PageRoute::LibSongs);
            assert_eq!(ui.scroll_y, 230.);
            assert!(ui.show_lyrics_overlay);
            if section == Section::Appearance {
                s.wheel(&mut ui, -100.);
                s.draw(&mut ui, &mut r);
                save(&r, "related");
                let row=s.links.iter().find(|(_,link)|matches!(link,Link::Target(item) if item.label=="自动关闭液态玻璃实时折射")).unwrap().0;
                assert!(row.bottom() <= 720.);
                s.down(&mut ui, row.center_x(), row.center_y());
                s.up(&mut ui, row.center_x(), row.center_y());
                s.draw(&mut ui, &mut r);
                s.draw(&mut ui, &mut r);
                assert!(ui.perf_policy_expanded);
                assert!(s.hits.iter().any(|h| matches!(
                    h.action,
                    UiAction::TogglePerfDegradeDisableGlass
                ) && h.rect.y > 65.
                    && h.rect.bottom() < 720.));
                save(&r, "highlight");
            }
            if section == Section::Plugins {
                save(&r, "plugins");
            }
        }
        s.focus_search(&mut ui);
        s.paste(&mut ui, "字体");
        s.draw(&mut ui, &mut r);
        save(&r, "search");
        assert_eq!(ui.search_query, "my song");
        s.paste(&mut ui, "按语种设置字体");
        s.text(&mut ui, '\r');
        s.draw(&mut ui, &mut r);
        s.draw(&mut ui, &mut r);
        assert!(s
            .hits
            .iter()
            .any(
                |h| matches!(h.action, UiAction::ToggleLyricsLanguageFontPicker) && h.rect.y < 720.
            ));
        save(&r, "lyrics");
        // Smooth inertial scroll & custom frameless window controls verification
        ui.settings.reduce_motion = false;
        s.select(&mut ui, Section::Lyrics, None);
        s.draw_ex(&mut ui, &mut r, false);
        assert!(s.max_scroll > 50., "Lyrics settings should be scrollable");
        s.wheel(&mut ui, -2.0);
        assert!(s.scroll_target > 100., "wheel must advance smooth scroll target");
        assert_eq!(s.scroll, 0., "smooth scroll must not teleport immediately on wheel");
        s.draw_ex(&mut ui, &mut r, false);
        assert!(s.scroll > 0. && s.scroll < s.scroll_target, "first frame must glide smoothly toward target");
        assert!(s.animating, "smooth scroll must keep surface animating until settled");
        for _ in 0..80 {
            s.last_frame_at = Some(Instant::now() - std::time::Duration::from_millis(16));
            s.draw_ex(&mut ui, &mut r, false);
        }
        assert!((s.scroll - s.scroll_target).abs() < 1.0, "smooth scroll must settle cleanly onto target");
        // Custom window close button hit test
        let close_rect = s
            .links
            .iter()
            .find(|(_, link)| matches!(link, Link::WindowControl(SettingsWindowCmd::Close)))
            .expect("custom frameless Close button must be rendered")
            .0;
        assert!(s.interactive(close_rect.center_x(), close_rect.center_y()));
        s.down(&mut ui, close_rect.center_x(), close_rect.center_y());
        s.up(&mut ui, close_rect.center_x(), close_rect.center_y());
        assert_eq!(s.take_window_cmd(), Some(SettingsWindowCmd::Close));
        ui.settings.reduce_motion = true;
        let mut reopened = SettingsSurface::default();
        reopened.open(&mut ui);
        assert_eq!(ui.settings_nav.active_subpage, Some(Section::Lyrics));
        r.resize(1302, 903, 1.75);
        Theme::set_light_mode(false);
        i18n::set_active_language(AppLanguage::En);
        reopened.select(&mut ui, Section::Plugins, None);
        reopened.draw(&mut ui, &mut r);
        save(&r, "plugins-en");
        reopened.select(&mut ui, Section::General, None);
        reopened.draw(&mut ui, &mut r);
        save(&r, "general-en");
        assert_eq!(r.total_d2d_end_draw_errors(), 0);
        Theme::set_light_mode(light);
        i18n::set_active_language(old_language);
        drop(ui);
        drop(r);
        unsafe {
            let _ = DestroyWindow(hwnd);
            if com {
                CoUninitialize();
            }
        }
    }
}
