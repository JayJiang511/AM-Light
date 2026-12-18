use super::*;

impl AppUi {
    // ========================================================================
    // Input & Action Dispatch
    // ========================================================================

    pub fn on_wheel(&mut self, delta_notches: f32) {
        let now = Instant::now();
        self.last_user_interaction_at = now;
        let dt_ms = self
            .last_wheel_inst
            .map(|t| now.duration_since(t).as_millis() as f32)
            .unwrap_or(500.0);
        self.last_wheel_inst = Some(now);
        if dt_ms < 95.0 {
            self.wheel_streak = (self.wheel_streak + 0.24).min(1.92);
        } else if dt_ms > 220.0 {
            self.wheel_streak = 1.0;
        } else {
            self.wheel_streak = (self.wheel_streak * 0.85).max(1.0);
        }
        let px = delta_notches * 84.0 * self.wheel_streak;

        if self.close_prompt_open {
            return;
        }
        if let Some(ref mut fm) = self.local_folder_modal {
            fm.scroll_y = (fm.scroll_y - px).clamp(0.0, fm.max_scroll_y);
            return;
        }
        if self.local_more_menu_open || self.local_batch.playlist_menu_open {
            return;
        }
        if let Some(ref mut ap) = self.artist_picker_modal {
            ap.scroll_y = (ap.scroll_y - px).clamp(0.0, ap.max_scroll_y);
            return;
        }
        if let Some(ref mut cm) = self.context_menu {
            if cm.has_floating_submenu()
                && cm.submenu_max_scroll_y > 0.0
                && cm.submenu_rect.contains(self.mouse_pos.0, self.mouse_pos.1)
            {
                cm.submenu_scroll_y =
                    (cm.submenu_scroll_y - px).clamp(0.0, cm.submenu_max_scroll_y);
                return;
            }
            if cm.max_scroll_y > 0.0 && cm.menu_rect.contains(self.mouse_pos.0, self.mouse_pos.1) {
                cm.scroll_y = (cm.scroll_y - px).clamp(0.0, cm.max_scroll_y);
                return;
            }
        }
        if self.show_more_popover
            && self.more_popover_artist_submenu_open
            && self.more_popover_submenu_max_scroll_y > 0.0
            && self
                .more_popover_submenu_rect
                .contains(self.mouse_pos.0, self.mouse_pos.1)
        {
            self.more_popover_submenu_scroll_y = (self.more_popover_submenu_scroll_y - px)
                .clamp(0.0, self.more_popover_submenu_max_scroll_y);
            return;
        }
        if self.listen_together.modal_open {
            if self
                .listen_together
                .modal_rect
                .contains(self.mouse_pos.0, self.mouse_pos.1)
            {
                self.listen_together.modal_scroll_target_y =
                    (self.listen_together.modal_scroll_target_y - px)
                        .clamp(0.0, self.listen_together.modal_max_scroll_y);
                if self.settings.reduce_motion {
                    self.listen_together.modal_scroll_y =
                        self.listen_together.modal_scroll_target_y;
                    self.listen_together.modal_scroll_vel_y = 0.0;
                }
            }
            return;
        }
        if self.comments_modal.open {
            if self
                .comments_modal
                .modal_rect
                .contains(self.mouse_pos.0, self.mouse_pos.1)
            {
                self.comments_modal.scroll_by(px, self.settings.reduce_motion);
            }
            return;
        }
        if self.bili_video_stage.open {
            return;
        }
        if self.show_lyrics_overlay {
            if matches!(
                self.effective_lyrics_view_engine(),
                crate::plugins::lyrics_canvas::LyricsViewEngine::Canvas { .. }
            ) {
                let _ = self.lyrics_canvas_host.handle_pointer_event(
                    crate::plugins::lyrics_canvas::CanvasPointerEvent::Wheel {
                        x: self.mouse_pos.0,
                        y: self.mouse_pos.1,
                        delta_y: px,
                    },
                );
                return;
            }
            if self.lyrics_view.show_queue
                && self
                    .lyrics_view
                    .queue_column_rect
                    .contains(self.mouse_pos.0, self.mouse_pos.1)
            {
                self.lyrics_view.on_queue_wheel(px);
                return;
            }
            if self
                .lyrics_view
                .lyrics_column_rect
                .contains(self.mouse_pos.0, self.mouse_pos.1)
            {
                self.lyrics_view.animator.on_user_wheel(px);
            }
            return;
        }
        if self.show_output_device_popover
            && self.output_device_popover_rect.w > 0.0
            && self
                .output_device_popover_rect
                .contains(self.mouse_pos.0, self.mouse_pos.1)
        {
            self.output_device_scroll_target_y = (self.output_device_scroll_target_y - px)
                .clamp(0.0, self.output_device_max_scroll_y);
            if self.settings.reduce_motion {
                self.output_device_scroll_y = self.output_device_scroll_target_y;
                self.output_device_scroll_vel_y = 0.0;
            }
            return;
        }
        if self.show_queue_popover
            && self.queue_popover_rect.w > 0.0
            && self
                .queue_popover_rect
                .contains(self.mouse_pos.0, self.mouse_pos.1)
        {
            self.queue_scroll_target_y =
                (self.queue_scroll_target_y - px).clamp(0.0, self.queue_max_scroll_y);
            if self.settings.reduce_motion {
                self.queue_scroll_y = self.queue_scroll_target_y;
                self.queue_scroll_vel_y = 0.0;
            }
            return;
        }
        if self.minimal_mode && self.context_menu.is_none() {
            if self.minimal_list_rect.w <= 0.0
                || self
                    .minimal_list_rect
                    .contains(self.mouse_pos.0, self.mouse_pos.1)
            {
                self.minimal_scroll_target_y =
                    (self.minimal_scroll_target_y - px).clamp(0.0, self.minimal_max_scroll_y);
                if self.settings.reduce_motion {
                    self.minimal_scroll_y = self.minimal_scroll_target_y;
                    self.minimal_scroll_vel_y = 0.0;
                }
            }
            return;
        }
        if self.sidebar_nav_rect.w > 0.0
            && self
                .sidebar_nav_rect
                .contains(self.mouse_pos.0, self.mouse_pos.1)
        {
            self.sidebar_scroll_target_y =
                (self.sidebar_scroll_target_y - px).clamp(0.0, self.sidebar_max_scroll_y);
            if self.settings.reduce_motion {
                self.sidebar_scroll_y = self.sidebar_scroll_target_y;
            }
            return;
        }
        if self.route == PageRoute::LocalMusic
            && self.local_master_rect.w > 0.0
            && self
                .local_master_rect
                .contains(self.mouse_pos.0, self.mouse_pos.1)
        {
            self.local_master_scroll_target_y = (self.local_master_scroll_target_y - px)
                .clamp(0.0, self.local_master_max_scroll_y);
            if self.settings.reduce_motion {
                self.local_master_scroll_y = self.local_master_scroll_target_y;
                self.local_master_scroll_vel_y = 0.0;
            }
            return;
        }
        if matches!(self.route, PageRoute::ContainerDetail { .. })
            && self.detail_desc_max_scroll_y > 1.0
            && self.detail_desc_rect.w > 0.0
            && self.mouse_pos.1 >= TOP_BAR_GUARD_H
            && self
                .detail_desc_rect
                .contains(self.mouse_pos.0, self.mouse_pos.1)
        {
            self.detail_desc_scroll_target_y = (self.detail_desc_scroll_target_y - px * 0.65)
                .clamp(0.0, self.detail_desc_max_scroll_y);
            if self.settings.reduce_motion {
                self.detail_desc_scroll_y = self.detail_desc_scroll_target_y;
                self.detail_desc_scroll_vel_y = 0.0;
            }
            return;
        }
        if self.last_win_w >= Theme::COMPACT_WIDTH
            && self.route == PageRoute::LibAlbums
            && self.albums_cover_flow
        {
            if self.mouse_pos.0 > 0.0 && self.mouse_pos.0 < self.last_sb_right_x {
                return;
            }
            let count = self.lib_cards.get("albums").map(|v| v.len()).unwrap_or(0);
            if count > 0 {
                let step = if delta_notches > 0.0 { -1 } else { 1 };
                let max_i = (count - 1) as i32;
                self.cover_flow_target = (self.cover_flow_target + step).clamp(0, max_i);
                if self.settings.reduce_motion {
                    self.cover_flow_index = self.cover_flow_target as f32;
                }
            }
            return;
        }
        if self.last_win_w >= Theme::COMPACT_WIDTH
            && self.route == PageRoute::LibPlaylists
            && self.playlists_cover_flow
        {
            if self.mouse_pos.0 > 0.0 && self.mouse_pos.0 < self.last_sb_right_x {
                return;
            }
            let count = self.playlist_cover_flow_count();
            if count > 0 {
                let step = if delta_notches > 0.0 { -1 } else { 1 };
                let max_i = (count - 1) as i32;
                self.playlists_cover_flow_target =
                    (self.playlists_cover_flow_target + step).clamp(0, max_i);
                if self.settings.reduce_motion {
                    self.playlists_cover_flow_index = self.playlists_cover_flow_target as f32;
                }
            }
            return;
        }
        if self.route != PageRoute::Visualizer {
            self.scroll_target_y = (self.scroll_target_y - px).clamp(0.0, self.max_scroll_y);
            self.page_scrollbar
                .note_scroll_activity(self.settings.reduce_motion);
            if self.settings.reduce_motion {
                self.scroll_y = self.scroll_target_y;
            }
        }
    }

    pub(in crate::app_ui) fn clamp_search_byte_idx(&self, raw: usize) -> usize {
        let len = self.search_query.len();
        let mut idx = raw.min(len);
        while idx > 0 && !self.search_query.is_char_boundary(idx) {
            idx -= 1;
        }
        idx
    }

    pub(in crate::app_ui) fn prev_search_char_boundary(&self, cur: usize) -> usize {
        let c = self.clamp_search_byte_idx(cur);
        if c == 0 {
            return 0;
        }
        self.search_query[..c]
            .char_indices()
            .next_back()
            .map(|(i, _)| i)
            .unwrap_or(0)
    }

    pub(in crate::app_ui) fn next_search_char_boundary(&self, cur: usize) -> usize {
        let c = self.clamp_search_byte_idx(cur);
        if c >= self.search_query.len() {
            return self.search_query.len();
        }
        self.search_query[c..]
            .chars()
            .next()
            .map(|ch| c + ch.len_utf8())
            .unwrap_or(self.search_query.len())
    }

    pub(in crate::app_ui) fn prev_search_word_boundary(&self, cur: usize) -> usize {
        let mut idx = self.clamp_search_byte_idx(cur);
        while idx > 0 {
            let prev = self.prev_search_char_boundary(idx);
            let ch = self.search_query[prev..idx].chars().next().unwrap_or(' ');
            idx = prev;
            if !ch.is_whitespace() {
                break;
            }
        }
        while idx > 0 {
            let prev = self.prev_search_char_boundary(idx);
            let ch = self.search_query[prev..idx].chars().next().unwrap_or(' ');
            if ch.is_whitespace() {
                break;
            }
            idx = prev;
        }
        idx
    }

    pub(in crate::app_ui) fn next_search_word_boundary(&self, cur: usize) -> usize {
        let len = self.search_query.len();
        let mut idx = self.clamp_search_byte_idx(cur);
        while idx < len {
            let next = self.next_search_char_boundary(idx);
            let ch = self.search_query[idx..next].chars().next().unwrap_or(' ');
            if ch.is_whitespace() {
                break;
            }
            idx = next;
        }
        while idx < len {
            let next = self.next_search_char_boundary(idx);
            let ch = self.search_query[idx..next].chars().next().unwrap_or(' ');
            if !ch.is_whitespace() {
                break;
            }
            idx = next;
        }
        idx
    }

    pub fn search_selection_range(&self) -> Option<(usize, usize)> {
        let anchor = self.clamp_search_byte_idx(self.search_sel_anchor?);
        let cursor = self.clamp_search_byte_idx(self.search_cursor);
        if anchor == cursor {
            None
        } else {
            Some((anchor.min(cursor), anchor.max(cursor)))
        }
    }

    pub fn search_selected_text(&self) -> Option<String> {
        let (a, b) = self.search_selection_range()?;
        Some(self.search_query[a..b].to_string())
    }

    pub fn search_select_all(&mut self) {
        self.search_sel_anchor = Some(0);
        self.search_cursor = self.search_query.len();
    }

    pub(in crate::app_ui) fn search_delete_selection(&mut self) -> bool {
        let Some((a, b)) = self.search_selection_range() else {
            self.search_sel_anchor = None;
            return false;
        };
        self.search_query.replace_range(a..b, "");
        self.search_cursor = a;
        self.search_sel_anchor = None;
        self.mark_search_query_edited();
        true
    }

    pub(in crate::app_ui) fn search_insert_str(&mut self, s: &str) {
        if s.is_empty() {
            return;
        }
        let _ = self.search_delete_selection();
        let pos = self.clamp_search_byte_idx(self.search_cursor);
        self.search_query.insert_str(pos, s);
        self.search_cursor = pos + s.len();
        self.search_sel_anchor = None;
        self.mark_search_query_edited();
    }

    pub(in crate::app_ui) fn search_hit_test_x(&self, mouse_x: f32) -> usize {
        if self.search_query.is_empty() {
            return 0;
        }
        let text_left = self.search_box_rect.x + 36.0;
        let rel_x = (mouse_x - text_left + self.search_scroll_x).max(0.0);
        if self.search_char_xs.len() >= 2 {
            let mut best_idx = 0usize;
            let mut best_dist = f32::MAX;
            for &(b_idx, cx) in &self.search_char_xs {
                let d = (cx - rel_x).abs();
                if d < best_dist {
                    best_dist = d;
                    best_idx = b_idx;
                }
            }
            return self.clamp_search_byte_idx(best_idx);
        }
        self.search_query.len()
    }

    pub(in crate::app_ui) fn search_byte_to_x(&self, byte_idx: usize) -> f32 {
        let target = self.clamp_search_byte_idx(byte_idx);
        if target == 0 {
            return 0.0;
        }
        if let Some(&(_, x)) = self.search_char_xs.iter().find(|&&(b, _)| b == target) {
            return x;
        }
        self.search_char_xs
            .iter()
            .rev()
            .find(|&&(b, _)| b <= target)
            .map(|&(_, x)| x)
            .unwrap_or(0.0)
    }

    /// Handles navigation, selection, copy/cut/select-all and delete keys inside the search box.
    /// Returns `(handled, clipboard_text_to_write)`.
    pub fn on_search_key_down(
        &mut self,
        vk: u16,
        ctrl: bool,
        shift: bool,
    ) -> (bool, Option<String>) {
        self.note_user_interaction();
        if !self.search_focused {
            return (false, None);
        }
        self.search_cursor = self.clamp_search_byte_idx(self.search_cursor);
        if let Some(a) = self.search_sel_anchor {
            self.search_sel_anchor = Some(self.clamp_search_byte_idx(a));
        }

        // Ctrl+A: Select All
        if ctrl && (vk == b'A' as u16) {
            self.search_select_all();
            return (true, None);
        }
        // Ctrl+C: Copy selection
        if ctrl && (vk == b'C' as u16) {
            let copied = self.search_selected_text();
            return (true, copied);
        }
        // Ctrl+X: Cut selection
        if ctrl && (vk == b'X' as u16) {
            let cut = self.search_selected_text();
            if cut.is_some() {
                self.search_delete_selection();
            }
            return (true, cut);
        }
        // Ctrl+Backspace: Delete previous word (or active selection)
        if ctrl && vk == 0x08 {
            if !self.search_delete_selection() && self.search_cursor > 0 {
                let prev = self.prev_search_word_boundary(self.search_cursor);
                self.search_query.replace_range(prev..self.search_cursor, "");
                self.search_cursor = prev;
                self.mark_search_query_edited();
            }
            return (true, None);
        }

        match vk {
            0x25 /* VK_LEFT */ => {
                if shift {
                    if self.search_sel_anchor.is_none() {
                        self.search_sel_anchor = Some(self.search_cursor);
                    }
                    self.search_cursor = if ctrl {
                        self.prev_search_word_boundary(self.search_cursor)
                    } else {
                        self.prev_search_char_boundary(self.search_cursor)
                    };
                } else if let Some((a, _)) = self.search_selection_range() {
                    self.search_cursor = a;
                    self.search_sel_anchor = None;
                } else {
                    self.search_cursor = if ctrl {
                        self.prev_search_word_boundary(self.search_cursor)
                    } else {
                        self.prev_search_char_boundary(self.search_cursor)
                    };
                    self.search_sel_anchor = None;
                }
                (true, None)
            }
            0x27 /* VK_RIGHT */ => {
                if shift {
                    if self.search_sel_anchor.is_none() {
                        self.search_sel_anchor = Some(self.search_cursor);
                    }
                    self.search_cursor = if ctrl {
                        self.next_search_word_boundary(self.search_cursor)
                    } else {
                        self.next_search_char_boundary(self.search_cursor)
                    };
                } else if let Some((_, b)) = self.search_selection_range() {
                    self.search_cursor = b;
                    self.search_sel_anchor = None;
                } else {
                    self.search_cursor = if ctrl {
                        self.next_search_word_boundary(self.search_cursor)
                    } else {
                        self.next_search_char_boundary(self.search_cursor)
                    };
                    self.search_sel_anchor = None;
                }
                (true, None)
            }
            0x24 /* VK_HOME */ => {
                if shift {
                    if self.search_sel_anchor.is_none() {
                        self.search_sel_anchor = Some(self.search_cursor);
                    }
                } else {
                    self.search_sel_anchor = None;
                }
                self.search_cursor = 0;
                (true, None)
            }
            0x23 /* VK_END */ => {
                if shift {
                    if self.search_sel_anchor.is_none() {
                        self.search_sel_anchor = Some(self.search_cursor);
                    }
                } else {
                    self.search_sel_anchor = None;
                }
                self.search_cursor = self.search_query.len();
                (true, None)
            }
            0x2E /* VK_DELETE */ => {
                if !self.search_delete_selection() && self.search_cursor < self.search_query.len() {
                    let next = if ctrl {
                        self.next_search_word_boundary(self.search_cursor)
                    } else {
                        self.next_search_char_boundary(self.search_cursor)
                    };
                    self.search_query.replace_range(self.search_cursor..next, "");
                    self.mark_search_query_edited();
                }
                (true, None)
            }
            _ => (false, None),
        }
    }

    pub fn on_char_input(&mut self, ch: char) -> bool {
        self.note_user_interaction();
        if self.language_picker_focused() {
            self.language_picker_input(ch);
            return true;
        }
        if self.handle_plugin_char_input(ch) {
            return true;
        }
        if let Some((target, _)) = self.network_proxy_editor.as_ref() {
            if ch == '\u{1b}' {
                self.network_proxy_editor = None;
                return true;
            }
            if ch == '\r' || ch == '\n' {
                let target = *target;
                self.execute_action(UiAction::SaveNetworkProxyUrl(target));
                return true;
            }
        }
        if let Some((_, url)) = self.network_proxy_editor.as_mut() {
            if ch == '\u{08}' {
                url.pop();
                return true;
            }
            if !ch.is_control() && url.len() < 512 {
                url.push(ch);
                return true;
            }
            return false;
        }
        if self.custom_source_ui.url_focused {
            if ch == '\u{1b}' {
                self.custom_source_ui.url_focused = false;
                return true;
            }
            if ch == '\r' || ch == '\n' {
                self.execute_action(UiAction::CustomSourceImportUrl);
                return true;
            }
            if ch == '\u{08}' {
                self.custom_source_ui.url_input.pop();
                return true;
            }
            if !ch.is_control() && self.custom_source_ui.url_input.len() < 1024 {
                self.custom_source_ui.url_input.push(ch);
                return true;
            }
            return false;
        }
        if self.has_nas_editor_focus() {
            if ch == '\u{1b}' {
                self.nas_editor.focused_field = None;
                return true;
            }
            if ch == '\t' {
                let next = (self.nas_editor.focused_field.unwrap_or(0) + 1) % 3;
                self.nas_editor.focused_field = Some(next);
                return true;
            }
            if ch == '\r' || ch == '\n' {
                self.execute_action(UiAction::SaveNasSource);
                return true;
            }
            let target = match self.nas_editor.focused_field {
                Some(0) => &mut self.nas_editor.path_or_url,
                Some(1) => &mut self.nas_editor.username,
                Some(2) => &mut self.nas_editor.password,
                _ => return false,
            };
            if ch == '\u{08}' {
                target.pop();
                return true;
            }
            if !ch.is_control() && target.len() < 1024 {
                target.push(ch);
                return true;
            }
            return false;
        }
        if self.route == PageRoute::LocalMusic && self.local_filter_focused {
            if ch == '\u{1b}' || ch == '\r' || ch == '\n' {
                self.local_filter_focused = false;
                return true;
            }
            if ch == '\u{08}' {
                self.local_filter_query.pop();
                self.local_lib_rev = self.local_lib_rev.wrapping_add(1);
                return true;
            }
            if !ch.is_control() && self.local_filter_query.len() < 256 {
                self.local_filter_query.push(ch);
                self.local_lib_rev = self.local_lib_rev.wrapping_add(1);
                return true;
            }
            return false;
        }
        if !self.search_focused {
            // Global shortcuts when not typing in search box
            match ch {
                ' ' => {
                    self.execute_action(UiAction::TogglePlayPause);
                    return true;
                }
                'l' | 'L' => {
                    self.execute_action(UiAction::ToggleLyricsOverlay);
                    return true;
                }
                _ => return false,
            }
        }
        if ch == '\u{08}' {
            // Backspace
            if !self.search_delete_selection() {
                let cur = self.clamp_search_byte_idx(self.search_cursor);
                if cur > 0 {
                    let prev = self.prev_search_char_boundary(cur);
                    self.search_query.replace_range(prev..cur, "");
                    self.search_cursor = prev;
                    self.mark_search_query_edited();
                }
            }
            return true;
        }
        if ch == '\r' || ch == '\n' {
            if let Some(h) = self.search_debounce_abort.take() {
                h.abort();
            }
            self.last_search_typed = None;
            let q = self.search_query.trim().to_string();
            if !q.is_empty() {
                self.dispatch_search(q);
            }
            return true;
        }
        if ch == '\u{1b}' {
            self.search_focused = false;
            self.search_sel_anchor = None;
            return true;
        }
        if !ch.is_control() {
            let mut buf = [0u8; 4];
            let s = ch.encode_utf8(&mut buf);
            self.search_insert_str(s);
            return true;
        }
        false
    }

    pub fn apply_pasted_user_token(&mut self, raw: &str) -> bool {
        let norm = am_api::normalize_user_token(raw);
        if norm.is_empty() {
            return false;
        }
        self.settings.user_token = norm.clone();
        self.settings.token_cleared_by_user = false;
        web_am_player::set_seed_user_token(&self.settings.user_token);
        self.bump_sidebar_epoch();
        self.save_settings();
        self.token_box_focused = false;

        let cur_route = self.route.clone();
        self.dispatch_background_playlist_sync();
        if matches!(
            cur_route,
            PageRoute::LibRecent
                | PageRoute::LibArtists
                | PageRoute::LibAlbums
                | PageRoute::LibSongs
                | PageRoute::LibForYou
                | PageRoute::LibPlaylists
        ) {
            self.fetch_library_route(&cur_route);
        }

        // Automatically verify & detect account storefront on paste
        let sf = Some(self.settings.storefront.clone());
        let tx = self.tx.clone();
        let hwnd = self.wake_hwnd;
        let utok_verify = Some(norm.clone());
        self.rt.spawn(async move {
            if let Ok(res) = am_api::verify_am_auth(utok_verify, sf).await {
                let _ = tx.send(AsyncMsg::AuthVerified(res));
                Self::post_ui_wake(hwnd);
            }
        });

        self.set_banner(
            format!(
                "已保存 Media-User-Token（{} 字符，重启后自动保留）",
                norm.len()
            ),
            false,
        );
        true
    }

    pub fn on_paste_text(&mut self, pasted: &str) -> bool {
        self.note_user_interaction();
        if self.language_picker_focused() {
            self.settings_nav.lyrics_font_language_query = pasted.trim().chars()
                .filter(|c| !c.is_control()).take(24).collect();
            return true;
        }
        if self.listen_together.modal_open && !self.listen_together.in_room {
            if self.join_listen_together_from_text(pasted) {
                return true;
            }
        }
        if self.show_lyrics_overlay {
            let trimmed = pasted.trim().trim_matches('"');
            let looks_like_lyrics_path = !trimmed.is_empty()
                && !trimmed.contains('\n')
                && !trimmed.contains('\r')
                && (trimmed.contains('\\') || trimmed.contains('/') || trimmed.contains(':'))
                && std::path::Path::new(trimmed)
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| {
                        matches!(e.to_ascii_lowercase().as_str(), "ttml" | "lrc" | "yrc" | "txt")
                    });
            if looks_like_lyrics_path {
                return self.import_lyrics_from_path(std::path::Path::new(trimmed));
            }
            if let Some(parsed) = lyrics::parse_any_lyrics_file(pasted) {
                let key = if self.current_lyrics_key.is_empty() {
                    "manual:imported".to_string()
                } else {
                    self.current_lyrics_key.clone()
                };
                self.current_lyrics_key = key.clone();
                self.lyrics_manual_override_key = key.clone();
                self.lyrics_fetched_with_dur = self.smtc.duration_sec.max(2.0);
                self.lyrics_req_seq = self.lyrics_req_seq.wrapping_add(1);
                lyrics::put_custom_lyrics_in_cache(&key, parsed.clone());
                self.attach_current_lyrics(Some(parsed));
                self.lyrics_view.invalidate_layout_cache();
                self.lyrics_loading = false;
                self.set_banner("已从剪贴板载入同步歌词".to_string(), false);
                return true;
            }
        }
        let clean: String = pasted.chars().filter(|c| !c.is_control()).collect();
        if clean.is_empty() {
            return false;
        }
        if self.route == PageRoute::LocalMusic && self.local_filter_focused {
            let trimmed = clean.trim();
            if !trimmed.is_empty() && self.local_filter_query.len() + trimmed.len() <= 256 {
                self.local_filter_query.push_str(trimmed);
                self.local_lib_rev = self.local_lib_rev.wrapping_add(1);
            }
            return true;
        }
        if self.handle_plugin_paste_text(&clean) {
            return true;
        }
        if let Some((_, url)) = self.network_proxy_editor.as_mut() {
            let trimmed = clean.trim();
            if !trimmed.is_empty() && trimmed.len() <= 512 {
                url.clear();
                url.push_str(trimmed);
            }
            return true;
        }
        if self.custom_source_ui.url_focused {
            let trimmed = clean.trim();
            if !trimmed.is_empty() && self.custom_source_ui.url_input.len() + trimmed.len() <= 1024 {
                self.custom_source_ui.url_input.push_str(trimmed);
            }
            return true;
        }
        if self.has_nas_editor_focus() {
            let trimmed = clean.trim();
            match self.nas_editor.focused_field {
                Some(0) => self.nas_editor.path_or_url.push_str(trimmed),
                Some(1) => self.nas_editor.username.push_str(trimmed),
                Some(2) => self.nas_editor.password.push_str(trimmed),
                _ => {}
            }
            return true;
        }
        // Smart token/cookie paste: detect NetEase MUSIC_U, QQ Music uin/qm_keyst, Bilibili SESSDATA, or Apple Media-User-Token!
        if self.route == PageRoute::Settings && !self.search_focused {
            if self.settings.playback_backend == PlaybackBackend::NetEase || pasted.contains("MUSIC_U=") {
                if self.apply_pasted_netease_cookie(pasted) {
                    return true;
                }
            }
            if self.settings.playback_backend == PlaybackBackend::QQMusic
                || pasted.contains("qm_keyst=")
                || pasted.contains("qqmusic_key=")
            {
                if self.apply_pasted_qq_cookie(pasted) {
                    return true;
                }
            }
            if self.settings.playback_backend == PlaybackBackend::KuGou
                || kugou_api::looks_like_kugou_cookie(pasted)
            {
                if self.apply_pasted_kugou_cookie(pasted) {
                    return true;
                }
            }
            if self.settings.playback_backend == PlaybackBackend::Bilibili
                || pasted.contains("SESSDATA=")
            {
                if self.apply_pasted_bili_cookie(pasted) {
                    return true;
                }
            }
            if self.settings.playback_backend == PlaybackBackend::Spotify
                || self.spotify_token_box_focused
            {
                if self.apply_pasted_spotify_token(pasted) {
                    return true;
                }
            }
        }
        if self.token_box_focused || am_api::looks_like_media_user_token(pasted) {
            self.search_focused = false;
            return self.apply_pasted_user_token(pasted);
        }
        if self.search_focused {
            self.search_insert_str(&clean);
            return true;
        }
        if self.route == PageRoute::Settings
            || matches!(
                self.route,
                PageRoute::LibRecent
                    | PageRoute::LibArtists
                    | PageRoute::LibAlbums
                    | PageRoute::LibSongs
                    | PageRoute::LibForYou
                    | PageRoute::LibPlaylists
            )
        {
            return self.apply_pasted_user_token(pasted);
        }
        false
    }

    pub fn on_mouse_move(&mut self, x: f32, y: f32) -> bool {
        let prev = self.mouse_pos;
        let moved = (x - prev.0).abs() > 0.5 || (y - prev.1).abs() > 0.5;
        if moved {
            let now = Instant::now();
            self.last_mouse_move_at = now;
            if x >= 0.0 && y >= 0.0 {
                self.last_user_interaction_at = now;
            }
        }
        self.mouse_pos = (x, y);
        if self.mouse_down && self.active_drag.is_some() {
            self.note_user_interaction();
            self.apply_drag_at_xy(x, y, false);
            return true;
        }
        if moved
            && !self.mouse_down
            && !self.close_prompt_open
            && self.artist_picker_modal.is_none()
            && !self.comments_modal.open
            && !self.bili_video_stage.open
        {
            self.update_cascading_submenu_hover(x, y);
        }
        let was_in_banner = self.banner_hovered;
        let now_in_banner = self.banner_text.is_some()
            && self.banner_toast_rect.w > 0.0
            && x >= 0.0
            && y >= 0.0
            && self.banner_toast_rect.contains(x, y);
        let banner_hover_changed = was_in_banner != now_in_banner;
        if banner_hover_changed {
            self.banner_hovered = now_in_banner;
            self.banner_hover_last_at = if now_in_banner {
                Some(Instant::now())
            } else {
                None
            };
        }
        if self.comments_modal.open {
            let hit_idx = if x >= 0.0 && y >= 0.0 {
                self.hit_regions
                    .iter()
                    .enumerate()
                    .rev()
                    .find(|(_, hr)| hr.rect.contains(x, y))
                    .and_then(|(idx, hr)| {
                        let interactive = match &hr.action {
                            UiAction::Comments(CommentsModalAction::Close) => {
                                self.comments_modal.modal_rect.contains(x, y)
                            }
                            UiAction::Comments(CommentsModalAction::CloseDropdown) => false,
                            UiAction::Comments(_) => true,
                            _ => false,
                        };
                        interactive.then_some(idx)
                    })
            } else {
                None
            };
            let over = hit_idx.is_some();
            let changed =
                hit_idx != self.last_comments_hover_hit || over != self.last_hovered_interactive;
            self.last_comments_hover_hit = hit_idx;
            self.last_hovered_interactive = over;
            return changed || banner_hover_changed;
        }
        if self.bili_video_stage.open {
            self.last_mouse_move_at = Instant::now();
            let over = x >= 0.0 && y >= 0.0 && self.is_interactive_at(x, y);
            self.last_hovered_interactive = over;
            return true;
        }
        if self.show_lyrics_overlay {
            if moved
                && self.context_menu.is_none()
                && matches!(
                    self.effective_lyrics_view_engine(),
                    crate::plugins::lyrics_canvas::LyricsViewEngine::Canvas { .. }
                )
            {
                let was_hit = self.lyrics_canvas_host.is_interactive_at(prev.0, prev.1);
                let now_hit = self.lyrics_canvas_host.is_interactive_at(x, y);
                let _ = self.lyrics_canvas_host.handle_pointer_event(
                    crate::plugins::lyrics_canvas::CanvasPointerEvent::Hover { x, y },
                );
                if was_hit || now_hit {
                    return true;
                }
            }
            if self.settings.lyrics_immersive_mode || self.is_window_fullscreen {
                return true;
            }
            let was_in_pill = prev.0 >= 0.0
                && prev.1 >= 0.0
                && self.lyrics_view.is_bottom_pill_hotzone(prev.0, prev.1);
            let now_in_pill =
                x >= 0.0 && y >= 0.0 && self.lyrics_view.is_bottom_pill_hotzone(x, y);
            if was_in_pill != now_in_pill || now_in_pill {
                return true;
            }
            if banner_hover_changed {
                return true;
            }
        }
        let was_in_tb = prev.0 >= 0.0 && prev.1 >= 0.0 && prev.1 < TOP_BAR_GUARD_H;
        let now_in_tb = x >= 0.0 && y >= 0.0 && y < TOP_BAR_GUARD_H;
        if self.route == PageRoute::Visualizer
            && !self.show_lyrics_overlay
            && (!self.viz_state.style.is_instrument() || self.is_window_fullscreen)
            && self.immersive_viz_hud_alpha < 0.99
        {
            return true;
        }
        let tb_changed = was_in_tb != now_in_tb;
        let over_now = x >= 0.0 && y >= 0.0 && self.is_interactive_at(x, y);
        let changed_over = over_now != self.last_hovered_interactive;
        self.last_hovered_interactive = over_now;
        // Only wake idle/paused renders when pointer actually hits/leaves an interactive control,
        // enters/exits topbar or open glass popover, or while hover/toggle/glass springs are settling!
        // Never return unconditionally (eliminates paused 125-300+ FPS mouse storms!).
        let near_glass_overlay = now_in_tb
            || self.context_menu.is_some()
            || self.show_queue_popover
            || self.show_more_popover
            || self.show_output_device_popover
            || self.close_prompt_open
            || self.artist_picker_modal.is_some()
            || self.transfer_modal.is_some()
            || self.update_modal.is_some()
            || self.whats_new_modal.is_some();
        let was_in_sb = prev.0 >= 0.0
            && prev.1 >= 0.0
            && self.page_scrollbar.last_hit_rect.w > 0.0
            && self.page_scrollbar.last_hit_rect.contains(prev.0, prev.1);
        let now_in_sb = x >= 0.0
            && y >= 0.0
            && self.page_scrollbar.last_hit_rect.w > 0.0
            && self.page_scrollbar.last_hit_rect.contains(x, y);
        let was_in_az = prev.0 >= 0.0
            && prev.1 >= 0.0
            && self.alpha_index.hit_rect.w > 0.0
            && self.alpha_index.hit_rect.contains(prev.0, prev.1);
        let now_in_az = x >= 0.0
            && y >= 0.0
            && self.alpha_index.hit_rect.w > 0.0
            && self.alpha_index.hit_rect.contains(x, y);
        over_now
            || changed_over
            || tb_changed
            || banner_hover_changed
            || was_in_sb != now_in_sb
            || was_in_az != now_in_az
            || now_in_az
            || near_glass_overlay
            || (moved && !self.hover_alphas.is_empty())
            || !self.top_bar_guard_spring.is_settled_norm()
            || self.has_settling_hover
            || self.has_settling_toggle
            || self.has_active_glass_motion
    }

    /// Immediately clears pointer position to `(-9999.0, -9999.0)` when the cursor exits the
    /// window (`WM_MOUSELEAVE` / `WM_NCMOUSELEAVE`), waking the render loop so every active hover
    /// control starts its smooth ease-out fade on the very next frame.
    pub fn on_mouse_leave(&mut self) -> bool {
        let was_inside = self.mouse_pos.0 > -9000.0 || self.mouse_pos.1 > -9000.0;
        let has_active_hover = !self.hover_alphas.is_empty()
            || self.has_settling_hover
            || self.has_active_glass_motion
            || self.last_hovered_interactive
            || self.banner_hovered
            || self.top_bar_guard_spring.value > 0.004;
        self.mouse_pos = (-9999.0, -9999.0);
        self.last_hovered_interactive = false;
        self.last_comments_hover_hit = None;
        self.banner_hovered = false;
        self.banner_hover_last_at = None;
        was_inside || has_active_hover
    }

    pub fn on_mouse_down(&mut self, x: f32, y: f32) -> bool {
        if self.language_picker_focused() {
            self.settings_nav.lyrics_font_language_search_focused = false;
        }
        self.mouse_pos = (x, y);
        let now = Instant::now();
        self.last_mouse_move_at = now;
        self.last_user_interaction_at = now;
        self.mouse_down = true;
        self.active_drag = None;
        self.plugins_ui.active_slider_drag = None;

        if self.close_prompt_open
            || self.artist_picker_modal.is_some()
            || self.comments_modal.open
        {
            return true;
        }

        if self.show_lyrics_overlay {
            if self.context_menu.is_some()
                || self.listen_together.modal_open
                || self.update_modal.is_some()
                || self.whats_new_modal.is_some()
            {
                return true;
            }
            if let Some(hz) = self
                .lyrics_view
                .hit_zones
                .iter()
                .rev()
                .find(|hz| hz.rect.contains(x, y))
                .cloned()
            {
                match hz.action {
                    LyricsHitAction::ScrubProgressBar(bar_r) => {
                        self.active_drag = Some(ActiveDrag::LyricsSeek(bar_r));
                        self.last_drag_ipc = Instant::now();
                        self.apply_drag_at(x, false);
                        return true;
                    }
                    LyricsHitAction::ScrubVolumeBar(bar_r) => {
                        self.active_drag = Some(ActiveDrag::LyricsVolume(bar_r));
                        self.apply_drag_at(x, false);
                        return true;
                    }
                    _ => {
                        self.lyrics_view.animator.set_pressed_line(hz.line_idx);
                        return true;
                    }
                }
            }
            self.lyrics_view.animator.set_pressed_line(None);
            return true;
        }

        // Check interactive sliders for immediate mouse-down + drag scrubbing
        if let Some(act) = self
            .hit_regions
            .iter()
            .rev()
            .find(|hr| hr.rect.contains(x, y))
            .map(|hr| hr.action.clone())
        {
            match act {
                UiAction::ScrubMiniPlayerSeek(bar_r) => {
                    self.active_drag = Some(ActiveDrag::MiniPlayerSeek(bar_r));
                    self.last_drag_ipc = Instant::now();
                    self.apply_drag_at(x, false);
                    return true;
                }
                UiAction::ScrubPopoverVolume(bar_r) => {
                    self.active_drag = Some(ActiveDrag::PopoverVolume(bar_r));
                    self.apply_drag_at(x, false);
                    return true;
                }
                UiAction::ScrubPageScrollbar { track, thumb } => {
                    let grab_offset_y = compute_scrollbar_grab_offset(thumb, y);
                    self.active_drag = Some(ActiveDrag::PageScrollbar {
                        track,
                        thumb_h: thumb.h,
                        grab_offset_y,
                    });
                    self.apply_drag_at_xy(x, y, false);
                    return true;
                }
                UiAction::ScrubAlphaIndex(strip_r) => {
                    self.active_drag = Some(ActiveDrag::AlphaIndexScrub(strip_r));
                    self.apply_drag_at_xy(x, y, false);
                    return true;
                }
                UiAction::ScrubBinauralWidth(bar_r) => {
                    self.active_drag = Some(ActiveDrag::BinauralWidth(bar_r));
                    self.apply_drag_at(x, false);
                    return true;
                }
                UiAction::ScrubBinauralRoom(bar_r) => {
                    self.active_drag = Some(ActiveDrag::BinauralRoom(bar_r));
                    self.apply_drag_at(x, false);
                    return true;
                }
                UiAction::ScrubWindowCornerRadius(bar_r) => {
                    self.active_drag = Some(ActiveDrag::WindowCornerRadius(bar_r));
                    self.apply_drag_at(x, false);
                    return true;
                }
                UiAction::ScrubLiquidGlassRefraction(bar_r) => {
                    self.active_drag = Some(ActiveDrag::LiquidGlassRefraction(bar_r));
                    self.apply_drag_at(x, false);
                    return true;
                }
                UiAction::ScrubLiquidGlassDispersion(bar_r) => {
                    self.active_drag = Some(ActiveDrag::LiquidGlassDispersion(bar_r));
                    self.apply_drag_at(x, false);
                    return true;
                }
                UiAction::ScrubFrostedGlassOpacity(bar_r) => {
                    self.active_drag = Some(ActiveDrag::FrostedGlassOpacity(bar_r));
                    self.apply_drag_at(x, false);
                    return true;
                }
                UiAction::ScrubFrostedGlassResolution(bar_r) => {
                    self.active_drag = Some(ActiveDrag::FrostedGlassResolution(bar_r));
                    self.apply_drag_at(x, false);
                    return true;
                }
                UiAction::ScrubCustomBgRed(bar_r) => {
                    self.active_drag = Some(ActiveDrag::CustomBgRed(bar_r));
                    self.apply_drag_at(x, false);
                    return true;
                }
                UiAction::ScrubCustomBgGreen(bar_r) => {
                    self.active_drag = Some(ActiveDrag::CustomBgGreen(bar_r));
                    self.apply_drag_at(x, false);
                    return true;
                }
                UiAction::ScrubCustomBgBlue(bar_r) => {
                    self.active_drag = Some(ActiveDrag::CustomBgBlue(bar_r));
                    self.apply_drag_at(x, false);
                    return true;
                }
                UiAction::ScrubCustomBgDim(bar_r) => {
                    self.active_drag = Some(ActiveDrag::CustomBgDim(bar_r));
                    self.apply_drag_at(x, false);
                    return true;
                }
                UiAction::ScrubCustomBgBlur(bar_r) => {
                    self.active_drag = Some(ActiveDrag::CustomBgBlur(bar_r));
                    self.apply_drag_at(x, false);
                    return true;
                }
                UiAction::ScrubCustomBgGradientAngle(bar_r) => {
                    self.active_drag = Some(ActiveDrag::CustomBgGradientAngle(bar_r));
                    self.apply_drag_at(x, false);
                    return true;
                }
                UiAction::ScrubThemeColorChannel(target, ch, bar_r) => {
                    self.active_drag = Some(ActiveDrag::ThemeColorChannel(target, ch, bar_r));
                    self.apply_drag_at(x, false);
                    return true;
                }
                UiAction::ScrubLiquidGlassTintAlpha(bar_r) => {
                    self.active_drag = Some(ActiveDrag::LiquidGlassTintAlpha(bar_r));
                    self.apply_drag_at(x, false);
                    return true;
                }
                UiAction::ScrubDesktopLyricsOpacity(bar_r) => {
                    self.active_drag = Some(ActiveDrag::DesktopLyricsOpacity(bar_r));
                    self.apply_drag_at(x, false);
                    return true;
                }
                UiAction::ScrubDesktopLyricsGlowIntensity(bar_r) => {
                    self.active_drag = Some(ActiveDrag::DesktopLyricsGlowIntensity(bar_r));
                    self.apply_drag_at(x, false);
                    return true;
                }
                UiAction::ScrubVizCustomFps(bar_r) => {
                    self.active_drag = Some(ActiveDrag::VizCustomFps(bar_r));
                    self.apply_drag_at(x, false);
                    return true;
                }
                UiAction::ScrubLyricsCustomFps(bar_r) => {
                    self.active_drag = Some(ActiveDrag::LyricsCustomFps(bar_r));
                    self.apply_drag_at(x, false);
                    return true;
                }
                UiAction::ScrubLyricsFontScale(bar_r) => {
                    self.active_drag = Some(ActiveDrag::LyricsFontScale(bar_r));
                    self.apply_drag_at(x, false);
                    return true;
                }
                UiAction::ScrubPerfMemPressureThreshold(bar_r) => {
                    self.active_drag = Some(ActiveDrag::PerfMemPressureThreshold(bar_r));
                    self.apply_drag_at(x, false);
                    return true;
                }
                UiAction::ScrubPerfCpuAmpleCeiling(bar_r) => {
                    self.active_drag = Some(ActiveDrag::PerfCpuAmpleCeiling(bar_r));
                    self.apply_drag_at(x, false);
                    return true;
                }
                UiAction::PluginScrubSlider {
                    id,
                    key,
                    bar,
                    min,
                    max,
                    step,
                } => {
                    self.plugins_ui.active_slider_drag = Some(page_plugins::PluginSliderDrag {
                        plugin_id: id,
                        key,
                        bar,
                        min,
                        max,
                        step,
                    });
                    self.active_drag = Some(ActiveDrag::PluginSlider);
                    self.apply_drag_at(x, false);
                    return true;
                }
                _ => {}
            }
        }

        if self.close_prompt_open
            || self.show_output_device_popover
            || self.local_folder_modal.is_some()
        {
            return true;
        }

        let was_search = self.search_focused;
        let was_tok = self.token_box_focused;
        let was_nas = self.nas_editor.focused_field;
        let was_local_filter = self.local_filter_focused;
        let was_cs_url = self.custom_source_ui.url_focused;
        let in_search = self.search_box_rect.contains(x, y);
        let in_search_clear = in_search
            && !self.search_query.is_empty()
            && x >= self.search_box_rect.right() - 28.0;
        self.search_focused = in_search;
        self.token_box_focused =
            self.route == PageRoute::Settings && self.token_box_rect.contains(x, y);
        self.local_filter_focused =
            self.route == PageRoute::LocalMusic && self.local_filter_rect.contains(x, y);
        self.custom_source_ui.url_focused = self.custom_source_ui.url_box_rect.w > 10.0
            && self.custom_source_ui.url_box_rect.contains(x, y);
        let plugin_focus_changed = self.update_plugin_focus_on_click(x, y);
        if self.route == PageRoute::Settings && self.nas_editor.open {
            self.nas_editor.focused_field = self
                .nas_editor
                .field_rects
                .iter()
                .position(|fr| fr.contains(x, y))
                .map(|i| i as u8);
        } else {
            self.nas_editor.focused_field = None;
        }

        if in_search && !in_search_clear {
            let now = Instant::now();
            let is_dbl = self
                .search_last_click_at
                .is_some_and(|t| now.duration_since(t) <= std::time::Duration::from_millis(400));
            if is_dbl && !self.search_query.is_empty() {
                self.search_select_all();
                self.search_last_click_at = None;
            } else {
                let idx = self.search_hit_test_x(x);
                self.search_cursor = idx;
                self.search_sel_anchor = Some(idx);
                self.active_drag = Some(ActiveDrag::SearchTextSelect);
                self.search_last_click_at = Some(now);
            }
            return true;
        } else if !in_search {
            self.search_sel_anchor = None;
        }
        was_search != self.search_focused
            || was_tok != self.token_box_focused
            || was_nas != self.nas_editor.focused_field
            || was_local_filter != self.local_filter_focused
            || was_cs_url != self.custom_source_ui.url_focused
            || plugin_focus_changed
    }

    pub fn on_mouse_up(&mut self, x: f32, y: f32) -> bool {
        self.mouse_pos = (x, y);
        self.note_user_interaction();
        self.mouse_down = false;

        if self.active_drag.is_some() {
            self.apply_drag_at_xy(x, y, true);
            self.active_drag = None;
            self.plugins_ui.active_slider_drag = None;
            return true;
        }

        if self.close_prompt_open {
            let hit = self
                .hit_regions
                .iter()
                .rev()
                .find(|hr| hr.rect.contains(x, y))
                .map(|hr| hr.action.clone());
            if let Some(act) = hit {
                if matches!(
                    act,
                    UiAction::ClosePromptCancel
                        | UiAction::ClosePromptToggleRemember
                        | UiAction::ClosePromptChoose(_)
                        | UiAction::SwallowClick
                ) {
                    self.execute_action(act);
                }
            }
            return true;
        }

        if self.local_folder_modal.is_some() {
            let hit = self
                .hit_regions
                .iter()
                .rev()
                .find(|hr| hr.rect.contains(x, y))
                .map(|hr| hr.action.clone());
            if let Some(act) = hit {
                if matches!(
                    act,
                    UiAction::ToggleLocalFolderModalEntry(_)
                        | UiAction::AddFolderInLocalFolderModal
                        | UiAction::ConfirmLocalFolderPickerModal
                        | UiAction::CloseLocalFolderPickerModal
                        | UiAction::SwallowClick
                ) {
                    self.execute_action(act);
                }
            }
            return true;
        }

        if self.artist_picker_modal.is_some() {
            let hit = self
                .hit_regions
                .iter()
                .rev()
                .find(|hr| hr.rect.contains(x, y))
                .map(|hr| hr.action.clone());
            if let Some(act) = hit {
                if matches!(
                    act,
                    UiAction::GoToArtistExact(_)
                        | UiAction::CloseArtistPicker
                        | UiAction::SwallowClick
                ) {
                    self.execute_action(act);
                }
            }
            return true;
        }

        if self.comments_modal.open {
            let hit = self
                .hit_regions
                .iter()
                .rev()
                .find(|hr| hr.rect.contains(x, y))
                .map(|hr| hr.action.clone());
            if let Some(act) = hit {
                if matches!(act, UiAction::Comments(_) | UiAction::SwallowClick) {
                    self.execute_action(act);
                }
            }
            return true;
        }

        if self.bili_video_stage.open {
            self.last_mouse_move_at = Instant::now();
            let hit = self
                .hit_regions
                .iter()
                .rev()
                .find(|hr| hr.rect.contains(x, y))
                .map(|hr| hr.action.clone());
            if let Some(act) = hit {
                self.execute_action(act);
            }
            return true;
        }

        if self.show_lyrics_overlay {
            if self.context_menu.is_some()
                || self.listen_together.modal_open
                || self.update_modal.is_some()
                || self.whats_new_modal.is_some()
            {
                let hit = self
                    .hit_regions
                    .iter()
                    .rev()
                    .find(|hr| hr.rect.contains(x, y))
                    .map(|hr| hr.action.clone());
                if let Some(act) = hit {
                    self.execute_action(act);
                } else if self.update_modal.is_none() && self.whats_new_modal.is_none() {
                    self.context_menu = None;
                    self.listen_together.modal_open = false;
                }
                return true;
            }
            if let Some(act) = self
                .hit_regions
                .iter()
                .rev()
                .find(|hr| {
                    matches!(hr.action, UiAction::ToggleBiliVideoStage) && hr.rect.contains(x, y)
                })
                .map(|hr| hr.action.clone())
            {
                self.execute_action(act);
                return true;
            }
            self.lyrics_view.animator.set_pressed_line(None);
            if let Some(act) = self.lyrics_view.hit_test_click(x, y) {
                self.handle_lyrics_action(act);
                return true;
            }
            if matches!(
                self.effective_lyrics_view_engine(),
                crate::plugins::lyrics_canvas::LyricsViewEngine::Canvas { .. }
            ) {
                if let Some(cact) = self.lyrics_canvas_host.handle_pointer_event(
                    crate::plugins::lyrics_canvas::CanvasPointerEvent::Click { x, y },
                ) {
                    match cact {
                        crate::plugins::lyrics_canvas::CanvasAction::SeekSec(sec) => {
                            self.handle_lyrics_action(LyricsHitAction::SeekToSec(sec));
                        }
                        crate::plugins::lyrics_canvas::CanvasAction::TogglePlay => {
                            self.handle_lyrics_action(LyricsHitAction::TogglePlayPause);
                        }
                        crate::plugins::lyrics_canvas::CanvasAction::Next => {
                            self.handle_lyrics_action(LyricsHitAction::NextTrack);
                        }
                        crate::plugins::lyrics_canvas::CanvasAction::Prev => {
                            self.handle_lyrics_action(LyricsHitAction::PrevTrack);
                        }
                        crate::plugins::lyrics_canvas::CanvasAction::Custom(_) => {}
                    }
                    return true;
                }
            }
            return false;
        }

        // Check global & Layer 2+ chrome hit regions FIRST (reverse order so floating popovers,
        // Top Bar, Docked/Narrow Sidebar, MiniPlayer, and Exit Fullscreen always win over Layer 1
        // full-canvas visualizer hit zones like AudioLink's click-to-cycle backdrop!).
        let hit = self
            .hit_regions
            .iter()
            .rev()
            .find(|hr| hr.rect.contains(x, y))
            .map(|hr| hr.action.clone());

        if let Some(act) = hit {
            self.execute_action(act);
            return true;
        }

        // Check Layer 1 Visualizer-specific hit zones only when no chrome/overlay claimed the click
        if self.route == PageRoute::Visualizer
            && !self.narrow_sidebar_overlay_open
            && !self.show_queue_popover
            && !self.show_more_popover
            && !self.show_output_device_popover
            && !self.close_prompt_open
            && self.artist_picker_modal.is_none()
            && self.context_menu.is_none()
            && self.transfer_modal.is_none()
            && !self.listen_together.modal_open
            && self.update_modal.is_none()
            && self.whats_new_modal.is_none()
        {
            let vhit = self
                .viz_state
                .hit_zones
                .iter()
                .rev()
                .find(|z| z.rect.contains(x, y))
                .map(|z| z.action.clone());
            if let Some(vact) = vhit {
                self.handle_viz_action(vact);
                return true;
            }
        }

        if self.show_queue_popover
            || self.show_more_popover
            || self.show_output_device_popover
            || self.context_menu.is_some()
            || self.local_more_menu_open
            || self.local_batch.playlist_menu_open
        {
            self.show_queue_popover = false;
            self.show_more_popover = false;
            self.more_popover_artist_submenu_open = false;
            self.show_output_device_popover = false;
            self.context_menu = None;
            self.local_more_menu_open = false;
            self.local_batch.playlist_menu_open = false;
            return true;
        }

        false
    }

    pub fn on_right_click(&mut self, x: f32, y: f32) -> bool {
        self.mouse_pos = (x, y);
        self.note_user_interaction();
        if self.close_prompt_open
            || self.artist_picker_modal.is_some()
            || self.local_folder_modal.is_some()
            || self.comments_modal.open
            || self.update_modal.is_some()
            || self.whats_new_modal.is_some()
        {
            return false;
        }
        if self.minimal_mode
            && self.minimal_pill_rect.w > 4.0
            && self.minimal_pill_rect.contains(x, y)
        {
            if matches!(
                self.context_menu.as_ref().map(|c| &c.target),
                Some(ContextMenuTarget::MinimalNowPlaying)
            ) {
                self.context_menu = None;
            } else {
                self.context_menu = Some(ContextMenuState::new(
                    RectF::new(x, y, 1.0, 1.0),
                    ContextMenuTarget::MinimalNowPlaying,
                    false,
                ));
                self.context_submenu_open_spring.snap(0.0);
                Self::trigger_open_spring(
                    &mut self.context_menu_open_spring,
                    self.settings.reduce_motion,
                );
            }
            return true;
        }
        if self.context_menu.is_some() {
            self.context_menu = None;
            return true;
        }
        false
    }

    pub(in crate::app_ui) fn apply_drag_at(&mut self, x: f32, commit: bool) {
        self.apply_drag_at_xy(x, self.mouse_pos.1, commit);
    }

    pub(in crate::app_ui) fn apply_drag_at_xy(&mut self, x: f32, y: f32, commit: bool) {
        let Some(drag) = self.active_drag else {
            return;
        };
        self.note_user_interaction();
        let send_now = commit || self.last_drag_ipc.elapsed() >= std::time::Duration::from_millis(85);
        match drag {
            ActiveDrag::LyricsSeek(bar) | ActiveDrag::MiniPlayerSeek(bar) => {
                let ratio = ((x - bar.x) / bar.w.max(1.0)).clamp(0.0, 1.0) as f64;
                if self.smtc.duration_sec > 0.5 {
                    let sec = ratio * self.smtc.duration_sec;
                    self.smtc.position_sec = sec;
                    self.playhead_anchor_sec = sec;
                    self.playhead_anchor_inst = Instant::now();
                    self.reset_playhead_startup_floor(false);
                    // P2-7: Immediately fold manual wheel scroll offset & release 3.2s scroll lock on progress seek.
                    self.lyrics_view.release_user_scroll_for_seek();
                    self.lyrics_view.animator.reset_word_clamps();
                    // Coalesce scrubber drag: preview only while dragging; dispatch backend seek ONLY on release!
                    if commit {
                        self.last_drag_ipc = Instant::now();
                        self.control_player("seek", Some(sec));
                    }
                }
            }
            ActiveDrag::LyricsVolume(bar) | ActiveDrag::PopoverVolume(bar) => {
                let ratio = ((x - bar.x) / bar.w.max(1.0)).clamp(0.0, 1.0) as f64;
                self.settings.playback_volume = ratio;
                self.smtc.volume = Some(ratio);
                if send_now {
                    self.last_drag_ipc = Instant::now();
                    self.execute_action(UiAction::SetVolumeRatio(ratio));
                }
                if commit && self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            ActiveDrag::BinauralWidth(bar) => {
                let t = ((x - bar.x) / bar.w.max(1.0)).clamp(0.0, 1.0);
                let width = 0.60 + t * 1.00; // 0.60 .. 1.60
                self.binaural.config.spatial_width = width;
                if send_now {
                    self.last_drag_ipc = Instant::now();
                    self.execute_action(UiAction::AdjustBinauralWidth(width));
                }
            }
            ActiveDrag::BinauralRoom(bar) => {
                let t = ((x - bar.x) / bar.w.max(1.0)).clamp(0.0, 1.0);
                let room = t * 0.80; // 0.00 .. 0.80
                self.binaural.config.room_ambience = room;
                if send_now {
                    self.last_drag_ipc = Instant::now();
                    self.execute_action(UiAction::AdjustBinauralRoom(room));
                }
            }
            ActiveDrag::WindowCornerRadius(bar) => {
                let t = ((x - bar.x) / bar.w.max(1.0)).clamp(0.0, 1.0);
                let rad = (t * 28.0).round();
                self.settings.window_corner_radius = rad;
                if commit && self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            ActiveDrag::LiquidGlassRefraction(bar) => {
                let t = ((x - bar.x) / bar.w.max(1.0)).clamp(0.0, 1.0);
                let v = ((t * 1.8) * 20.0).round() / 20.0;
                self.settings.liquid_glass_refraction = v.clamp(0.0, 1.8);
                if commit && self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            ActiveDrag::LiquidGlassDispersion(bar) => {
                let t = ((x - bar.x) / bar.w.max(1.0)).clamp(0.0, 1.0);
                let v = ((t * 2.0) * 20.0).round() / 20.0;
                self.settings.liquid_glass_dispersion = v.clamp(0.0, 2.0);
                if commit && self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            ActiveDrag::FrostedGlassOpacity(bar) => {
                let t = ((x - bar.x) / bar.w.max(1.0)).clamp(0.0, 1.0);
                let span = d2d_renderer::MAX_FROSTED_GLASS_OPACITY
                    - d2d_renderer::MIN_FROSTED_GLASS_OPACITY;
                let raw = d2d_renderer::MIN_FROSTED_GLASS_OPACITY + t * span;
                let snapped = (raw * 100.0).round() / 100.0;
                self.settings.frosted_glass_opacity = clamp_frosted_glass_opacity(snapped);
                if commit && self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            ActiveDrag::FrostedGlassResolution(bar) => {
                let t = ((x - bar.x) / bar.w.max(1.0)).clamp(0.0, 1.0);
                let span = d2d_renderer::MAX_FROSTED_GLASS_RESOLUTION
                    - d2d_renderer::MIN_FROSTED_GLASS_RESOLUTION;
                let raw = d2d_renderer::MIN_FROSTED_GLASS_RESOLUTION + t * span;
                let snapped = (raw * 20.0).round() / 20.0;
                self.settings.frosted_glass_resolution = clamp_frosted_glass_resolution(snapped);
                if commit && self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            ActiveDrag::CustomBgRed(bar) => {
                self.apply_custom_bg_stop_channel(RgbChannel::R, bar, x, commit);
            }
            ActiveDrag::CustomBgGreen(bar) => {
                self.apply_custom_bg_stop_channel(RgbChannel::G, bar, x, commit);
            }
            ActiveDrag::CustomBgBlue(bar) => {
                self.apply_custom_bg_stop_channel(RgbChannel::B, bar, x, commit);
            }
            ActiveDrag::CustomBgDim(bar) => {
                let t = ((x - bar.x) / bar.w.max(1.0)).clamp(0.0, 1.0);
                let v = ((t * 0.85) * 100.0).round() / 100.0;
                self.settings.custom_bg_dim = v.clamp(0.0, 0.85);
                if commit && self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            ActiveDrag::CustomBgBlur(bar) => {
                let t = ((x - bar.x) / bar.w.max(1.0)).clamp(0.0, 1.0);
                let v = (t * 24.0).round();
                self.settings.custom_bg_blur = v.clamp(0.0, 24.0);
                if commit && self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            ActiveDrag::CustomBgGradientAngle(bar) => {
                let t = ((x - bar.x) / bar.w.max(1.0)).clamp(0.0, 1.0);
                let deg = (t * 360.0).round().clamp(0.0, 360.0);
                self.settings.custom_bg_gradient_angle_deg = if deg >= 360.0 { 0.0 } else { deg };
                self.settings.custom_bg_mode = CustomBgMode::SolidColor;
                self.settings.custom_bg_gradient_enabled = true;
                if commit && self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            ActiveDrag::ThemeColorChannel(target, ch, bar) => {
                self.apply_theme_color_channel(target, ch, bar, x, commit);
            }
            ActiveDrag::LiquidGlassTintAlpha(bar) => {
                self.apply_liquid_glass_tint_alpha(bar, x, commit);
            }
            ActiveDrag::DesktopLyricsOpacity(bar) => {
                let t = ((x - bar.x) / bar.w.max(1.0)).clamp(0.0, 1.0);
                let raw = crate::desktop_lyrics::OPACITY_MIN
                    + t * (crate::desktop_lyrics::OPACITY_MAX - crate::desktop_lyrics::OPACITY_MIN);
                let snapped = (raw * 20.0).round() / 20.0;
                self.settings.desktop_lyrics_opacity = crate::desktop_lyrics::clamp_opacity(snapped);
                self.sync_desktop_lyrics();
                if commit && self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            ActiveDrag::DesktopLyricsGlowIntensity(bar) => {
                let t = ((x - bar.x) / bar.w.max(1.0)).clamp(0.0, 1.0);
                let snapped = (t * 20.0).round() / 20.0;
                self.settings.desktop_lyrics_glow_intensity =
                    crate::desktop_lyrics::clamp_glow_intensity(snapped);
                self.sync_desktop_lyrics();
                if commit && self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            ActiveDrag::VizCustomFps(bar) => {
                let t = ((x - bar.x) / bar.w.max(1.0)).clamp(0.0, 1.0);
                let fps = (30.0 + t * 330.0).round() as u32;
                self.settings.viz_custom_fps = fps.clamp(30, 360);
                self.settings.viz_fps_cap = FpsCap::Custom;
                if commit && self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            ActiveDrag::LyricsCustomFps(bar) => {
                let t = ((x - bar.x) / bar.w.max(1.0)).clamp(0.0, 1.0);
                let fps = (30.0 + t * 330.0).round() as u32;
                self.settings.lyrics_custom_fps = fps.clamp(30, 360);
                self.settings.lyrics_fps_cap = FpsCap::Custom;
                if commit && self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            ActiveDrag::LyricsFontScale(bar) => {
                let t = ((x - bar.x) / bar.w.max(1.0)).clamp(0.0, 1.0);
                let raw = d2d_renderer::LYRICS_FONT_SCALE_MIN
                    + t * (d2d_renderer::LYRICS_FONT_SCALE_MAX
                        - d2d_renderer::LYRICS_FONT_SCALE_MIN);
                let snapped = (raw * 20.0).round() / 20.0;
                self.settings.lyrics_font_style.lyrics_font_scale = snapped.clamp(
                    d2d_renderer::LYRICS_FONT_SCALE_MIN,
                    d2d_renderer::LYRICS_FONT_SCALE_MAX,
                );
                self.lyrics_view.invalidate_layout_cache();
                if commit && self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            ActiveDrag::PerfMemPressureThreshold(bar) => {
                let t = ((x - bar.x) / bar.w.max(1.0)).clamp(0.0, 1.0);
                let lo = MEM_PRESSURE_THRESHOLD_MIN_PCT as f32;
                let hi = MEM_PRESSURE_THRESHOLD_MAX_PCT as f32;
                let pct = (lo + t * (hi - lo)).round() as u8;
                self.settings.perf_policy.mem_pressure_threshold_pct =
                    pct.clamp(MEM_PRESSURE_THRESHOLD_MIN_PCT, MEM_PRESSURE_THRESHOLD_MAX_PCT);
                if commit && self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            ActiveDrag::PerfCpuAmpleCeiling(bar) => {
                let t = ((x - bar.x) / bar.w.max(1.0)).clamp(0.0, 1.0);
                let lo = CPU_AMPLE_CEILING_MIN_PCT as f32;
                let hi = CPU_AMPLE_CEILING_MAX_PCT as f32;
                let pct = (lo + t * (hi - lo)).round() as u8;
                self.settings.perf_policy.cpu_ample_ceiling_pct =
                    pct.clamp(CPU_AMPLE_CEILING_MIN_PCT, CPU_AMPLE_CEILING_MAX_PCT);
                if commit && self.wake_hwnd != 0 {
                    self.save_settings();
                }
            }
            ActiveDrag::PluginSlider => {
                self.apply_plugin_slider_drag(x, commit);
            }
            ActiveDrag::PageScrollbar {
                track,
                thumb_h,
                grab_offset_y,
            } => {
                let target = scrub_scroll_y_from_pointer(
                    track,
                    thumb_h,
                    grab_offset_y,
                    y,
                    self.max_scroll_y,
                );
                self.scroll_y = target;
                self.scroll_target_y = target;
                self.scroll_vel_y = 0.0;
                self.page_scrollbar
                    .note_scroll_activity(self.settings.reduce_motion);
            }
            ActiveDrag::AlphaIndexScrub(strip_rect) => {
                self.apply_alpha_index_scrub(strip_rect, y);
            }
            ActiveDrag::SearchTextSelect => {
                let idx = self.search_hit_test_x(x);
                self.search_cursor = idx;
                if commit && self.search_sel_anchor == Some(self.search_cursor) {
                    self.search_sel_anchor = None;
                }
            }
        }
    }

    /// Handles `F11` and `Alt+Enter` fullscreen shortcuts cleanly.
    /// - If fullscreen is active -> exits fullscreen.
    /// - Otherwise, if no blocking modal is open and Lyrics overlay or Visualizer is active -> enters fullscreen.
    /// - Returns `true` when fullscreen state changed.
    pub fn toggle_fullscreen_from_shortcut(&mut self) -> bool {
        if self.is_window_fullscreen {
            return self.set_fullscreen_mode(false);
        }
        if self.close_prompt_open
            || self.artist_picker_modal.is_some()
            || self.update_modal.is_some()
            || self.whats_new_modal.is_some()
            || self.transfer_modal.is_some()
            || self.listen_together.modal_open
        {
            return false;
        }
        self.set_fullscreen_mode(true)
    }

    /// Unified layered `Esc` dismissal priority:
    /// 1. Modals, context menu, and floating popovers
    /// 2. Inline search / filter / NAS text editors
    /// 3. Borderless fullscreen (exits fullscreen FIRST while leaving Lyrics overlay open!)
    /// 4. Lyrics overlay (pressing `Esc` again closes Lyrics)
    /// 5. Minimal Mode subpage back / Albums Cover Flow / Settings docked overview
    pub fn handle_global_hotkey(&mut self, slot: GlobalHotkeySlot) -> bool {
        if !self.settings.global_hotkeys_enabled || self.recording_global_hotkey.is_some() {
            return false;
        }
        match slot {
            GlobalHotkeySlot::PlayPause => self.execute_action(UiAction::TogglePlayPause),
            GlobalHotkeySlot::NextTrack => self.execute_action(UiAction::NextTrack),
            GlobalHotkeySlot::PrevTrack => self.execute_action(UiAction::PrevTrack),
        }
        true
    }

    pub fn handle_global_hotkey_record_key(
        &mut self,
        vk: u16,
        ctrl: bool,
        alt: bool,
        shift: bool,
        win: bool,
    ) -> bool {
        let Some(slot) = self.recording_global_hotkey else {
            return false;
        };
        // Esc cancels recording and restores active hotkeys
        if vk == 0x1B {
            self.recording_global_hotkey = None;
            if self.wake_hwnd != 0 {
                Self::post_win_msg(self.wake_hwnd, WM_APP_SYNC_GLOBAL_HOTKEYS);
            }
            return true;
        }
        // Bare Backspace / Delete unbinds just this slot
        if (vk == 0x08 || vk == 0x2E) && !ctrl && !alt && !shift && !win {
            self.settings
                .set_global_hotkey_for(slot, GlobalHotkeyBinding::unbound());
            self.global_hotkey_conflicts[slot.index()] = false;
            self.global_hotkey_fallback_active[slot.index()] = false;
            self.recording_global_hotkey = None;
            if self.wake_hwnd != 0 {
                self.save_settings();
                Self::post_win_msg(self.wake_hwnd, WM_APP_SYNC_GLOBAL_HOTKEYS);
            }
            return true;
        }
        // Ignore pure modifier presses until the target key is struck
        if GlobalHotkeyBinding::is_modifier_vk(vk) {
            return true;
        }
        let Some(binding) = GlobalHotkeyBinding::from_capture(vk, ctrl, alt, shift, win) else {
            self.set_banner(
                "请搭配 Ctrl / Alt / Shift 等修饰键，或使用 F1-F12 / 媒体键".to_string(),
                true,
            );
            return true;
        };
        // Avoid self-conflict if another slot already held this exact key combo
        for other in GlobalHotkeySlot::ALL {
            if other != slot && self.settings.global_hotkey_for(other) == binding {
                self.settings
                    .set_global_hotkey_for(other, GlobalHotkeyBinding::unbound());
                self.global_hotkey_conflicts[other.index()] = false;
                self.global_hotkey_fallback_active[other.index()] = false;
            }
        }
        self.settings.set_global_hotkey_for(slot, binding);
        self.recording_global_hotkey = None;
        if self.wake_hwnd != 0 {
            self.save_settings();
            Self::post_win_msg(self.wake_hwnd, WM_APP_SYNC_GLOBAL_HOTKEYS);
        }
        true
    }

    pub fn handle_escape_key(&mut self) -> bool {
        if self.route == PageRoute::Settings && self.settings_nav.lyrics_font_language_picker_open {
            self.execute_action(UiAction::ToggleLyricsLanguageFontPicker);
            return true;
        }
        if self.recording_global_hotkey.is_some() {
            self.recording_global_hotkey = None;
            if self.wake_hwnd != 0 {
                Self::post_win_msg(self.wake_hwnd, WM_APP_SYNC_GLOBAL_HOTKEYS);
            }
            return true;
        }
        if self.close_prompt_open {
            self.execute_action(UiAction::ClosePromptCancel);
            return true;
        }
        if self.local_folder_modal.is_some() {
            self.execute_action(UiAction::CloseLocalFolderPickerModal);
            return true;
        }
        if self.local_more_menu_open {
            self.execute_action(UiAction::CloseLocalMoreMenu);
            return true;
        }
        if self.local_batch.playlist_menu_open {
            self.execute_action(UiAction::LocalBatchClosePlaylistMenu);
            return true;
        }
        if self.route == PageRoute::LocalMusic && self.local_batch.active {
            self.execute_action(UiAction::ExitLocalBatchMode);
            return true;
        }
        if self.artist_picker_modal.is_some() {
            self.execute_action(UiAction::CloseArtistPicker);
            return true;
        }
        if let Some(cm) = &mut self.context_menu {
            if cm.has_floating_submenu() {
                cm.show_sort_submenu = false;
                cm.show_artist_submenu = false;
                cm.show_display_submenu = false;
                return true;
            }
            self.execute_action(UiAction::CloseContextMenu);
            return true;
        }
        if self.show_output_device_popover {
            self.execute_action(UiAction::CloseOutputDevicePopover);
            return true;
        }
        if self.whats_new_modal.is_some() {
            self.execute_action(UiAction::DismissWhatsNewModal);
            return true;
        }
        if self.update_modal.is_some() {
            self.execute_action(UiAction::CloseUpdateModal);
            return true;
        }
        if self.transfer_modal.is_some() {
            self.execute_action(UiAction::ClosePlaylistTransferModal);
            return true;
        }
        if self.listen_together.modal_open {
            self.execute_action(UiAction::CloseListenTogetherModal);
            return true;
        }
        if self.comments_modal.open {
            if self.comments_modal.dropdown_open {
                self.execute_action(UiAction::Comments(CommentsModalAction::CloseDropdown));
            } else {
                self.execute_action(UiAction::Comments(CommentsModalAction::Close));
            }
            return true;
        }
        if self.show_queue_popover || self.show_more_popover {
            if self.show_more_popover && self.more_popover_artist_submenu_open {
                self.more_popover_artist_submenu_open = false;
                return true;
            }
            self.show_queue_popover = false;
            self.show_more_popover = false;
            self.more_popover_artist_submenu_open = false;
            return true;
        }
        if self.network_proxy_editor.is_some() {
            self.network_proxy_editor = None;
            return true;
        }
        if self.search_focused {
            self.search_focused = false;
            self.search_sel_anchor = None;
            return true;
        }
        if self.route == PageRoute::LocalMusic && self.local_filter_focused {
            self.local_filter_focused = false;
            return true;
        }
        if self.plugins_ui.focused_input.is_some() {
            self.plugins_ui.focused_input = None;
            self.plugins_ui.bump_rev();
            return true;
        }
        if self.has_nas_editor_focus() {
            self.blur_nas_editor();
            return true;
        }
        if self.is_window_fullscreen {
            let _ = self.set_fullscreen_mode(false);
            return true;
        }
        if self.bili_video_stage.open {
            self.close_bili_video_stage();
            return true;
        }
        if self.show_lyrics_overlay {
            self.show_lyrics_overlay = false;
            self.sync_fullscreen_eligibility();
            self.update_viz_subscription();
            return true;
        }
        if self.minimal_mode && self.minimal_nav_stack.len() > 1 {
            self.execute_action(UiAction::MinimalNavigateBack);
            return true;
        }
        if self.route == PageRoute::LibAlbums && self.albums_cover_flow {
            self.albums_cover_flow = false;
            return true;
        }
        if self.route == PageRoute::LibPlaylists && self.playlists_cover_flow {
            self.playlists_cover_flow = false;
            return true;
        }
        if self.route == PageRoute::Settings && self.settings_nav.active_subpage.is_some() {
            self.execute_action(UiAction::SettingsNavigateRoot);
            return true;
        }
        false
    }

    pub fn handle_lyrics_action(&mut self, act: LyricsHitAction) {
        match act {
            LyricsHitAction::CloseLyrics => {
                self.show_lyrics_overlay = false;
                self.sync_fullscreen_eligibility();
                self.update_viz_subscription();
            }
            LyricsHitAction::ToggleFullscreen => {
                self.execute_action(UiAction::ToggleFullscreen);
            }
            LyricsHitAction::WinMinimize => {
                self.execute_action(UiAction::WindowMinimize);
            }
            LyricsHitAction::WinToggleMaximize => {
                self.execute_action(UiAction::WindowToggleMaximize);
            }
            LyricsHitAction::WinClose => {
                self.execute_action(UiAction::WindowClose);
            }
            LyricsHitAction::SeekToSec(sec) => {
                let acoustic_lat = self.lyrics_view.current_acoustic_latency_sec();
                let margin = lyrics_click_seek_margin_sec(acoustic_lat);
                let mut target = (sec.max(0.0) + margin).max(0.0);
                if self.smtc.duration_sec > 0.5 {
                    target = target.min((self.smtc.duration_sec - 0.05).max(0.0));
                }
                self.lyrics_view.clear_end_latch();
                self.smtc.position_sec = target;
                self.playhead_anchor_sec = target;
                self.playhead_anchor_inst = Instant::now();
                self.control_player("seek", Some(target));
            }
            LyricsHitAction::ScrubProgressBar(bar) => {
                self.lyrics_view.clear_end_latch();
                let ratio = ((self.mouse_pos.0 - bar.x) / bar.w.max(1.0)).clamp(0.0, 1.0) as f64;
                self.execute_action(UiAction::SeekRatio(ratio));
            }
            LyricsHitAction::ScrubVolumeBar(bar) => {
                let ratio = ((self.mouse_pos.0 - bar.x) / bar.w.max(1.0)).clamp(0.0, 1.0) as f64;
                self.execute_action(UiAction::SetVolumeRatio(ratio));
            }
            LyricsHitAction::TogglePlayPause => {
                self.lyrics_view.clear_end_latch();
                self.execute_action(UiAction::TogglePlayPause);
            }
            LyricsHitAction::PrevTrack => {
                self.execute_action(UiAction::PrevTrack);
            }
            LyricsHitAction::NextTrack => {
                self.execute_action(UiAction::NextTrack);
            }
            LyricsHitAction::ToggleShuffle => {
                self.execute_action(UiAction::ToggleShuffleMode);
            }
            LyricsHitAction::ToggleRepeat => {
                self.execute_action(UiAction::ToggleRepeatMode);
            }
            LyricsHitAction::CycleLyricsSource => {
                self.lyrics_view.source_pref = self.lyrics_view.source_pref.next();
                self.lyrics_view.sync_offset_sec = 0.0;
                self.attach_current_lyrics(None);
                self.lyrics_view.invalidate_layout_cache();
                let lbl = self.lyrics_view.source_pref.label();
                if !self.smtc.title.is_empty() {
                    let key = lyrics::make_lyrics_cache_key(
                        self.smtc.adam_id.as_deref(),
                        &self.smtc.title,
                        &self.smtc.artist,
                    );
                    self.current_lyrics_key = key.clone();
                    self.dispatch_lyrics_fetch(
                        key,
                        self.smtc.adam_id.clone(),
                        self.smtc.title.clone(),
                        self.smtc.artist.clone(),
                        self.smtc.album.clone(),
                        self.smtc.duration_sec,
                        true,
                    );
                }
                self.set_banner(format!("歌词来源已切换为：{lbl}"), false);
            }
            LyricsHitAction::NudgeLyricsOffset(delta) => {
                let next = ((self.lyrics_view.sync_offset_sec + delta) * 10.0)
                    .round()
                    .clamp(-50.0, 50.0)
                    / 10.0;
                self.lyrics_view.sync_offset_sec = next;
            }
            LyricsHitAction::ResetLyricsOffset => {
                self.lyrics_view.sync_offset_sec = 0.0;
            }
            LyricsHitAction::ToggleTranslation => {
                if self.lyrics_view.toggle_translation_from_button() {
                    self.settings.lyrics_show_translation = self.lyrics_view.show_translation;
                    if self.wake_hwnd != 0 {
                        self.save_settings();
                    }
                }
            }
            LyricsHitAction::OpenTranslationMenu(anchor) => {
                if matches!(
                    self.context_menu.as_ref().map(|m| &m.target),
                    Some(ContextMenuTarget::LyricsTranslate)
                ) {
                    self.context_menu = None;
                } else {
                    self.context_menu = Some(ContextMenuState::new(
                        anchor,
                        ContextMenuTarget::LyricsTranslate,
                        true,
                    ));
                    self.context_submenu_open_spring.snap(0.0);
                    self.context_menu_anim_t = if self.settings.reduce_motion { 1.0 } else { 0.0 };
                    Self::trigger_open_spring(
                        &mut self.context_menu_open_spring,
                        self.settings.reduce_motion,
                    );
                }
            }
            LyricsHitAction::ToggleFreeBlur => {
                self.lyrics_view.music_free_blur = !self.lyrics_view.music_free_blur;
                self.settings.lyrics_free_blur = self.lyrics_view.music_free_blur;
                self.save_settings();
            }
            LyricsHitAction::ToggleImmersiveMode => {
                self.execute_action(UiAction::ToggleLyricsImmersiveMode);
            }
            LyricsHitAction::OpenMoreMenu(anchor) => {
                if self.context_menu.is_some() {
                    self.context_menu = None;
                } else {
                    self.context_menu = Some(ContextMenuState::new(
                        anchor,
                        ContextMenuTarget::NowPlaying,
                        true,
                    ));
                    self.context_submenu_open_spring.snap(0.0);
                    self.context_menu_anim_t = if self.settings.reduce_motion { 1.0 } else { 0.0 };
                    Self::trigger_open_spring(
                        &mut self.context_menu_open_spring,
                        self.settings.reduce_motion,
                    );
                }
            }
            LyricsHitAction::OpenListenTogether => {
                self.execute_action(UiAction::OpenListenTogetherModal);
            }
            LyricsHitAction::ImportLocalLyrics => {
                self.spawn_pick_local_lyrics_dialog();
            }
            LyricsHitAction::ToggleLyricsVisible => {
                if self.lyrics_view.show_queue {
                    self.lyrics_view.show_queue = false;
                    self.lyrics_view.show_lyrics = true;
                } else {
                    self.lyrics_view.show_lyrics = !self.lyrics_view.show_lyrics;
                }
            }
            LyricsHitAction::ToggleLyricsQueue => {
                self.lyrics_view.show_queue = !self.lyrics_view.show_queue;
                if self.lyrics_view.show_queue {
                    let q = self.active_queue_tracks();
                    let cur_idx = self
                        .smtc
                        .adam_id
                        .as_deref()
                        .and_then(|aid| q.iter().position(|t| t.effective_adam_id() == aid))
                        .or_else(|| {
                            if self.smtc.title.is_empty() {
                                None
                            } else {
                                q.iter().position(|t| {
                                    t.name.eq_ignore_ascii_case(&self.smtc.title)
                                        && (self.smtc.artist.is_empty()
                                            || t.artist_name.eq_ignore_ascii_case(&self.smtc.artist))
                                })
                            }
                        })
                        .unwrap_or(0);
                    let vis_h = if self.lyrics_view.queue_column_rect.h > 80.0 {
                        self.lyrics_view.queue_column_rect.h - 48.0
                    } else {
                        420.0
                    };
                    let row_h = 56.0f32;
                    let max_est = ((q.len() as f32) * row_h - vis_h).max(0.0);
                    self.lyrics_view.set_queue_tracks(q);
                    self.lyrics_queue_sync_epoch = self.lyrics_queue_version;
                    self.last_lyrics_queue_sig = self.compute_queue_sig();
                    self.lyrics_view.queue_max_scroll_y = max_est;
                    let init_q = ((cur_idx as f32) * row_h - vis_h * 0.30).clamp(0.0, max_est);
                    self.lyrics_view.queue_scroll_y = init_q;
                    self.lyrics_view.queue_scroll_target_y = init_q;
                    self.lyrics_view.queue_scroll_vel_y = 0.0;
                }
            }
            LyricsHitAction::JumpLyricsQueueIndex(idx) => {
                self.execute_action(UiAction::JumpQueueIndex(idx));
            }
            LyricsHitAction::OpenComments => {
                self.execute_action(UiAction::OpenCommentsModal);
            }
            LyricsHitAction::Swallow => {}
        }
    }

    pub(in crate::app_ui) fn spawn_sta_file_dialog<F>(&self, task: F)
    where
        F: FnOnce(mpsc::Sender<AsyncMsg>, usize) + Send + 'static,
    {
        if self.wake_hwnd == 0 {
            return;
        }
        if FILE_DIALOG_OPEN
            .compare_exchange(
                false,
                true,
                std::sync::atomic::Ordering::AcqRel,
                std::sync::atomic::Ordering::Acquire,
            )
            .is_err()
        {
            return;
        }
        let tx = self.tx.clone();
        let hwnd = self.wake_hwnd;
        let spawn_res = std::thread::Builder::new()
            .name("am-file-dialog".to_string())
            .spawn(move || {
                struct DialogOpenGuard;
                impl Drop for DialogOpenGuard {
                    fn drop(&mut self) {
                        FILE_DIALOG_OPEN.store(false, std::sync::atomic::Ordering::Release);
                    }
                }
                let _open_guard = DialogOpenGuard;
                let _com = StaComGuard::init();
                let _modal = crate::watchdog::enter_modal_pause();
                task(tx, hwnd);
                restore_foreground_window_best_effort(hwnd);
                Self::post_ui_wake(hwnd);
            });
        if let Err(e) = spawn_res {
            FILE_DIALOG_OPEN.store(false, std::sync::atomic::Ordering::Release);
            crate::logger::error("ui", &format!("Failed to spawn STA file dialog thread: {e}"));
        }
    }

    pub(in crate::app_ui) fn spawn_pick_local_lyrics_dialog(&self) {
        self.spawn_sta_file_dialog(|tx, _hwnd| {
            if let Some(path) = pick_local_lyrics_file_dialog() {
                let _ = tx.send(AsyncMsg::LocalLyricsFilePicked(path));
            }
        });
    }

    pub(in crate::app_ui) fn spawn_pick_custom_bg_dialog(&self) {
        self.spawn_sta_file_dialog(|tx, _hwnd| {
            if let Some(path) = pick_custom_bg_file_dialog() {
                let _ = tx.send(AsyncMsg::CustomBgFilePicked(path));
            }
        });
    }

    pub fn import_lyrics_from_path(&mut self, path: &std::path::Path) -> bool {
        if path.as_os_str().is_empty() {
            return false;
        }
        let path_owned = path.to_path_buf();
        let title = self.smtc.title.clone();
        let artist = self.smtc.artist.clone();
        let sources = self.settings.local_sources.clone();
        let lyrics_dirs = self.settings.lyrics_library_dirs.clone();
        let tx = self.tx.clone();
        let hwnd = self.wake_hwnd;
        self.rt.spawn(async move {
            let (res, indexed_opt) = tokio::task::spawn_blocking(move || {
                let bytes = match fs::read(&path_owned) {
                    Ok(b) => b,
                    Err(_) => return (Err("读取本地歌词文件失败".to_string()), None),
                };
                let txt = lyrics::decode_sidecar_lyrics_bytes(&bytes);
                let parsed = match lyrics::parse_any_lyrics_file(&txt) {
                    Some(p) => p,
                    None => return (Err("无法解析该歌词文件格式".to_string()), None),
                };
                let mut idx_cnt = None;
                if !title.trim().is_empty()
                    && lyrics::persist_imported_lyrics_to_library(&title, &artist, &path_owned)
                        .is_some()
                {
                    idx_cnt = Some(lyrics::refresh_lyrics_library_index(&sources, &lyrics_dirs));
                }
                (Ok(parsed), idx_cnt)
            })
            .await
            .unwrap_or_else(|_| (Err("读取本地歌词文件失败".to_string()), None));
            let _ = tx.send(AsyncMsg::LocalLyricsFileParsed(res));
            if let Some(cnt) = indexed_opt {
                let _ = tx.send(AsyncMsg::LyricsLibraryIndexed {
                    count: cnt,
                    refetch_playing: false,
                });
            }
            Self::post_ui_wake(hwnd);
        });
        true
    }

    pub(in crate::app_ui) fn handle_viz_action(&mut self, act: VizHitAction) {
        self.viz_state.apply_local_action(&act);
        match act {
            VizHitAction::SelectStyle(st) => {
                self.settings.viz_default_style = st;
                self.immersive_viz_hud_alpha = 1.0;
                self.last_mouse_move_at = Instant::now();
                self.save_settings();
            }
            VizHitAction::ToggleKiaiDetectorMode => {
                self.settings.kiai_detector_mode = crate::audio_viz::get_kiai_detector_mode();
                self.immersive_viz_hud_alpha = 1.0;
                self.last_mouse_move_at = Instant::now();
                self.save_settings();
            }
            VizHitAction::ToggleKiaiSensitivity => {
                self.settings.kiai_sensitivity = crate::audio_viz::get_kiai_sensitivity();
                self.immersive_viz_hud_alpha = 1.0;
                self.last_mouse_move_at = Instant::now();
                self.save_settings();
            }
            VizHitAction::ToggleOsuTriAudioLink => {
                self.settings.osu_tri_audiolink = self.viz_state.osu_tri_audiolink();
                self.immersive_viz_hud_alpha = 1.0;
                self.last_mouse_move_at = Instant::now();
                self.save_settings();
            }
            VizHitAction::InspectorReset => {
                audio_viz::trigger_inspector_reset();
            }
            VizHitAction::InspectorTogglePause => {
                let next = !audio_viz::is_inspector_paused();
                audio_viz::set_inspector_paused(next);
            }
            VizHitAction::InspectorToggleAutoReset => {
                let next = !audio_viz::is_auto_reset_silence();
                audio_viz::set_auto_reset_silence(next);
            }
            VizHitAction::SwitchQualityTier(q, lossless, atmos) => {
                let mut next = self.audio_prefs.clone();
                next.streaming_audio_quality = q;
                next.lossless_enabled = lossless;
                next.dolby_atmos_setting = atmos;
                self.save_audio_prefs_async(next);
                audio_viz::trigger_inspector_reset();
            }
            VizHitAction::CycleOutputDevice => {
                if self.devices.len() > 1 {
                    let cur_idx = self
                        .devices
                        .iter()
                        .position(|d| d.is_default)
                        .unwrap_or(0);
                    let next_id = self.devices[(cur_idx + 1) % self.devices.len()].id.clone();
                    self.execute_action(UiAction::SelectOutputDevice(next_id));
                }
            }
            VizHitAction::CycleCurvedStageBg
            | VizHitAction::CycleWmpAlchemyPreset
            | VizHitAction::CycleCloudyBackdropPreset
            | VizHitAction::CycleAudioLinkDemo
            | VizHitAction::SelectAudioLinkDemo(_)
            | VizHitAction::ToggleReactorSubStyle
            | VizHitAction::ToggleSoundstageColorMode => {}
        }
    }
}
