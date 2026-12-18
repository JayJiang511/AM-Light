use super::*;

const ROW: f32 = 58.0;
const DOCK_HEIGHT: f32 = 136.0;

fn visible_rows(y: f32, count: usize, clip: RectF) -> std::ops::Range<usize> {
    let first = ((clip.y - y) / ROW).floor().max(0.0) as usize;
    let end = ((clip.bottom() - y) / ROW).ceil().max(0.0) as usize;
    first.min(count)..end.min(count)
}

impl AppUi {
    pub(super) fn draw_compact_content(&mut self, r: &mut D2DRenderer, win: RectF) {
        self.sidebar_nav_rect = RectF::default();
        self.local_master_rect = RectF::default();
        self.local_filter_rect = RectF::default();
        self.detail_desc_rect = RectF::default();
        self.search_box_rect = RectF::default();
        let route = self.route.clone();
        let search = route == PageRoute::Search;
        let top = if search { 106.0 } else { TOP_BAR_GUARD_H };
        let clip = RectF::new(0.0, top, win.w, (win.h - top - DOCK_HEIGHT).max(1.0));
        let begin = self.hit_regions.len();
        r.push_clip(clip);
        let origin = top - self.scroll_y;
        let mut y = origin;
        let custom = matches!(route, PageRoute::Home | PageRoute::Browse)
            && self.settings.playback_backend == PlaybackBackend::CustomSource;
        if !search && !custom && !matches!(route, PageRoute::ContainerDetail { .. }) {
            let title = if route == PageRoute::LibPlaylists {
                "资料库".to_owned()
            } else {
                self.minimal_route_title(&route)
            };
            r.draw_text(
                &title,
                RectF::new(22.0, y, win.w - 44.0, 42.0),
                26.0,
                700,
                Theme::text_primary(),
                TextAlign::Left,
                true,
                false,
            );
            y += 46.0;
        }
        let start = y;
        match &route {
            _ if custom => y = self.draw_custom_sources_home_page(r, 14.0, y, win.w - 28.0),
            PageRoute::ContainerDetail { .. } => {
                if let Some(detail) = self.detail_data.take() {
                    y = self.compact_detail(r, clip, y, &detail);
                    self.detail_data = Some(detail);
                }
            }
            PageRoute::Search => y = self.compact_search(r, clip, y),
            PageRoute::LibPlaylists => {
                for (_, label, icon, dest) in self.sidebar_library_items_for() {
                    let row = RectF::new(14.0, y, win.w - 28.0, 42.0);
                    if row.contains(self.mouse_pos.0, self.mouse_pos.1) {
                        r.fill_rounded_rect(row, 10.0, Theme::row_hover());
                    }
                    r.draw_icon(
                        icon,
                        RectF::new(22.0, y + 11.0, 20.0, 20.0),
                        Theme::accent(),
                    );
                    r.draw_text(
                        label,
                        RectF::new(56.0, y, win.w - 100.0, 42.0),
                        15.0,
                        500,
                        Theme::text_primary(),
                        TextAlign::Left,
                        true,
                        false,
                    );
                    r.draw_icon(
                        SfIcon::ChevronRight,
                        RectF::new(win.w - 36.0, y + 14.0, 14.0, 14.0),
                        Theme::text_muted(),
                    );
                    self.hit_regions.push(HitRegion {
                        rect: row,
                        action: UiAction::Navigate(dest),
                    });
                    y += 42.0;
                }
                let title = self.minimal_route_title(&route);
                r.draw_text(
                    &title,
                    RectF::new(22.0, y + 8.0, win.w - 44.0, 38.0),
                    19.0,
                    650,
                    Theme::text_primary(),
                    TextAlign::Left,
                    true,
                    false,
                );
                y += 48.0;
                let cards = self
                    .lib_cards
                    .get("playlists")
                    .filter(|c| !c.is_empty())
                    .unwrap_or(&self.sidebar_playlists);
                let extras = self.sidebar_virtual_playlist_extras(cards);
                let count = cards.len();
                let visible = visible_rows(y, count, clip);
                let offset = visible.start;
                let shown = cards[visible].to_vec();
                self.compact_cards(r, clip, y + offset as f32 * ROW, &shown);
                y += count as f32 * ROW;
                y = self.compact_cards(r, clip, y, &extras);
            }
            PageRoute::Home | PageRoute::Browse
                if (route == PageRoute::Home && !self.home_sections.is_empty())
                    || (route == PageRoute::Browse && !self.browse_sections.is_empty()) =>
            {
                let sections = if route == PageRoute::Home {
                    std::mem::take(&mut self.home_sections)
                } else {
                    std::mem::take(&mut self.browse_sections)
                };
                for section in &sections {
                    if !section.title.is_empty() {
                        r.draw_text(
                            &section.title,
                            RectF::new(22.0, y, win.w - 44.0, 36.0),
                            17.0,
                            650,
                            Theme::text_primary(),
                            TextAlign::Left,
                            true,
                            false,
                        );
                        y += 36.0;
                    }
                    if !section.tracks.is_empty() {
                        y = self.compact_tracks(r, clip, y, &section.tracks, None);
                    } else {
                        for index in visible_rows(y, section.items.len(), clip) {
                            let card = platform_card_to_media_card(section.items[index].clone());
                            self.compact_card(r, clip, y + index as f32 * ROW, &card);
                        }
                        y += section.items.len() as f32 * ROW;
                    }
                }
                if route == PageRoute::Home {
                    self.home_sections = sections;
                } else {
                    self.browse_sections = sections;
                }
            }
            PageRoute::Home if self.home_shelves.is_empty() && !self.home_songs.is_empty() => {
                let songs = std::mem::take(&mut self.home_songs);
                y = self.compact_tracks(r, clip, y, &songs, Some(TrackListSource::HomeSongs));
                self.home_songs = songs;
            }
            PageRoute::LibSongs => {
                let songs = std::mem::take(&mut self.lib_songs);
                y = self.compact_tracks(r, clip, y, &songs, Some(TrackListSource::LibrarySongs));
                self.lib_songs = songs;
            }
            PageRoute::LocalMusic => {
                let tracks = self.filtered_local_songs_arc();
                y = self.compact_tracks(
                    r,
                    clip,
                    y,
                    &tracks,
                    Some(TrackListSource::LocalMusicSongs),
                );
            }
            PageRoute::LibRecent => {
                let key = Some((self.recent_history_rev, self.settings.playback_backend));
                if self.cached_merged_recent_key != key {
                    self.cached_merged_recent_tracks = self.merged_recent_history_tracks();
                    self.cached_merged_recent_key = key;
                }
                let recent = std::mem::take(&mut self.cached_merged_recent_tracks);
                for index in visible_rows(y, recent.len(), clip) {
                    self.compact_track(
                        r,
                        clip,
                        y + index as f32 * ROW,
                        &recent[index].track,
                        None,
                        index,
                    );
                }
                y += recent.len() as f32 * ROW;
                self.cached_merged_recent_tracks = recent;
            }
            PageRoute::Settings => y = self.draw_settings_page(r, 14.0, y, win.w - 28.0),
            _ => {
                // The square player's editorial renderer already understands backend-specific routes.
                let saved_scroll = self.minimal_scroll_y;
                self.minimal_scroll_y = self.scroll_y;
                self.minimal_scroll_y -= start - origin;
                let height = self.draw_minimal_list_view(r, clip, &route);
                self.minimal_scroll_y = saved_scroll;
                y += height;
                for hit in &mut self.hit_regions[begin..] {
                    if let UiAction::MinimalOpenRoute(ref route) = hit.action {
                        hit.action = UiAction::Navigate(route.clone());
                    }
                }
            }
        }
        if y == start && !search {
            let message = if self.detail_loading || self.local_scanning {
                "加载中…"
            } else {
                "暂无内容"
            };
            r.draw_text(
                message,
                clip,
                15.0,
                500,
                Theme::text_secondary(),
                TextAlign::Center,
                true,
                false,
            );
        }
        r.pop_clip();
        let mut next = begin;
        for i in begin..self.hit_regions.len() {
            if let Some(rect) = intersect_rect(clip, self.hit_regions[i].rect) {
                self.hit_regions[i].rect = rect;
                self.hit_regions.swap(next, i);
                next += 1;
            }
        }
        self.hit_regions.truncate(next);
        self.max_scroll_y = (y - origin + 16.0 - clip.h).max(0.0);
        self.scroll_target_y = self.scroll_target_y.min(self.max_scroll_y);
        if search {
            self.draw_music_search_box(r, RectF::new(16.0, 60.0, win.w - 32.0, 36.0));
        }
    }

    fn compact_art(&mut self, r: &mut D2DRenderer, url: Option<&str>, rect: RectF) {
        let radius = (rect.w * 0.12).min(14.0);
        if let Some(url) = url.filter(|u| !u.is_empty()) {
            self.request_artwork_sized(r, url, false, if rect.w > 100.0 { 480 } else { 160 });
            if r.draw_rounded_artwork(url, false, rect, radius, 1.0) {
                return;
            }
        }
        r.fill_rounded_rect(rect, radius, Theme::control_fill());
        r.draw_icon(
            SfIcon::MusicNote,
            rect.inset(rect.w * 0.29, rect.h * 0.29),
            Theme::text_muted(),
        );
    }

    fn compact_row(
        &mut self,
        r: &mut D2DRenderer,
        clip: RectF,
        y: f32,
        title: &str,
        subtitle: &str,
        art: Option<&str>,
        action: UiAction,
    ) {
        let rect = RectF::new(10.0, y, clip.w - 20.0, ROW);
        if rect.contains(self.mouse_pos.0, self.mouse_pos.1) {
            r.fill_rounded_rect(rect, 10.0, Theme::row_hover());
        }
        self.compact_art(r, art, RectF::new(20.0, y + 7.0, 44.0, 44.0));
        let text_w = clip.w - 136.0;
        let primary = if !self.smtc.title.is_empty()
            && title == self.smtc.title
            && subtitle == self.smtc.artist
        {
            Theme::accent()
        } else {
            Theme::text_primary()
        };
        if subtitle.is_empty() {
            r.draw_text(
                title,
                RectF::new(76.0, y, text_w, ROW),
                15.0,
                500,
                primary,
                TextAlign::Left,
                true,
                false,
            );
        } else {
            r.draw_text(
                title,
                RectF::new(76.0, y + 6.0, text_w, 24.0),
                15.0,
                500,
                primary,
                TextAlign::Left,
                true,
                false,
            );
            r.draw_text(
                subtitle,
                RectF::new(76.0, y + 29.0, text_w, 21.0),
                13.0,
                400,
                Theme::text_secondary(),
                TextAlign::Left,
                true,
                false,
            );
        }
        r.draw_line(
            76.0,
            y + ROW - 0.5,
            clip.w - 20.0,
            y + ROW - 0.5,
            Theme::separator(),
            0.75,
        );
        self.hit_regions.push(HitRegion { rect, action });
    }

    fn compact_card(&mut self, r: &mut D2DRenderer, clip: RectF, y: f32, card: &MediaCardItem) {
        if let Some(song) = card.track_input.as_ref() {
            self.compact_track(r, clip, y, song, None, 0);
            return;
        }
        let direct = matches!(
            card.kind.as_str(),
            "song" | "songs" | "stations" | "station" | "ne-song" | "qq-song" | "kg-song" | "kg-fm"
        );
        let action = if direct {
            UiAction::PlayContainer {
                kind: card.kind.clone(),
                id: card.id.clone(),
                shuffle: false,
            }
        } else {
            UiAction::Navigate(PageRoute::ContainerDetail {
                kind: card.kind.clone(),
                id: card.id.clone(),
                title_hint: card.title.clone(),
            })
        };
        self.compact_row(
            r,
            clip,
            y,
            &card.title,
            &card.subtitle,
            card.artwork_url.as_deref(),
            action,
        );
        r.draw_icon(
            if direct {
                SfIcon::Play
            } else {
                SfIcon::ChevronRight
            },
            RectF::new(clip.w - 41.0, y + 22.0, 14.0, 14.0),
            Theme::text_secondary(),
        );
    }

    fn compact_cards(
        &mut self,
        r: &mut D2DRenderer,
        clip: RectF,
        y: f32,
        cards: &[MediaCardItem],
    ) -> f32 {
        for index in visible_rows(y, cards.len(), clip) {
            self.compact_card(r, clip, y + index as f32 * ROW, &cards[index]);
        }
        y + cards.len() as f32 * ROW
    }

    fn compact_track(
        &mut self,
        r: &mut D2DRenderer,
        clip: RectF,
        y: f32,
        song: &AgentTrackInput,
        source: Option<TrackListSource>,
        index: usize,
    ) {
        let action = match source {
            Some(source) => UiAction::PlayTrackList { source, index },
            None => UiAction::PlaySingleTrack(song.clone()),
        };
        self.compact_row(
            r,
            clip,
            y,
            &song.name,
            &song.artist_name,
            song.artwork_url.as_deref(),
            action,
        );
        let anchor = RectF::new(clip.w - 53.0, y + 10.0, 38.0, 38.0);
        r.draw_icon(
            SfIcon::MoreDots,
            anchor.inset(10.0, 10.0),
            Theme::text_secondary(),
        );
        self.hit_regions.push(HitRegion {
            rect: anchor,
            action: UiAction::OpenTrackContextMenu {
                track: song.clone(),
                anchor,
            },
        });
    }

    fn compact_tracks(
        &mut self,
        r: &mut D2DRenderer,
        clip: RectF,
        y: f32,
        tracks: &[AgentTrackInput],
        source: Option<TrackListSource>,
    ) -> f32 {
        for index in visible_rows(y, tracks.len(), clip) {
            self.compact_track(
                r,
                clip,
                y + index as f32 * ROW,
                &tracks[index],
                source,
                index,
            );
        }
        y + tracks.len() as f32 * ROW
    }

    fn compact_detail(
        &mut self,
        r: &mut D2DRenderer,
        clip: RectF,
        mut y: f32,
        detail: &ContainerDetailData,
    ) -> f32 {
        let side = (clip.h * 0.39).clamp(128.0, clip.w * 0.53);
        let art = RectF::new(clip.center_x() - side * 0.5, y + 8.0, side, side);
        if art.bottom() > clip.y {
            self.compact_art(r, detail.artwork_url.as_deref(), art);
        }
        y = art.bottom() + 12.0;
        r.draw_text(
            &detail.title,
            RectF::new(18.0, y, clip.w - 36.0, 28.0),
            20.0,
            700,
            Theme::text_primary(),
            TextAlign::Center,
            true,
            false,
        );
        y += 28.0;
        r.draw_text(
            &detail.subtitle,
            RectF::new(18.0, y, clip.w - 36.0, 22.0),
            14.0,
            500,
            Theme::text_secondary(),
            TextAlign::Center,
            true,
            false,
        );
        y += 32.0;
        if !detail.tracks.is_empty() {
            let play = RectF::new(clip.center_x() - 83.0, y, 166.0, 40.0);
            let color = Theme::text_primary();
            r.fill_rounded_rect(play, 20.0, color);
            r.draw_icon(
                SfIcon::Play,
                RectF::new(play.x + 29.0, y + 12.0, 16.0, 16.0),
                Theme::bg_primary(),
            );
            r.draw_text(
                "播放",
                RectF::new(play.x + 44.0, y, play.w - 64.0, 40.0),
                15.0,
                600,
                Theme::bg_primary(),
                TextAlign::Center,
                true,
                false,
            );
            self.hit_regions.push(HitRegion {
                rect: play,
                action: UiAction::PlayDetailTracks {
                    start_index: 0,
                    shuffle: false,
                },
            });
            let more = RectF::new(play.right() + 14.0, y, 40.0, 40.0);
            let shuffle = RectF::new(play.x - 54.0, y, 40.0, 40.0);
            for (rect, icon, action) in [
                (
                    shuffle,
                    SfIcon::Shuffle,
                    UiAction::PlayDetailTracks {
                        start_index: 0,
                        shuffle: true,
                    },
                ),
                (
                    more,
                    SfIcon::MoreDots,
                    UiAction::OpenDetailContextMenu { anchor: more },
                ),
            ] {
                r.fill_rounded_rect(rect, 20.0, Theme::control_fill());
                r.draw_icon(icon, rect.inset(10.0, 10.0), color);
                self.hit_regions.push(HitRegion { rect, action });
            }
            y += 54.0;
            y = self.compact_tracks(
                r,
                clip,
                y,
                &detail.tracks,
                Some(TrackListSource::DetailTracks),
            );
        }
        y = self.compact_cards(r, clip, y, &detail.related_albums);
        for section in &detail.release_sections {
            r.draw_text(
                &section.title,
                RectF::new(20.0, y, clip.w - 40.0, 36.0),
                16.0,
                600,
                Theme::text_primary(),
                TextAlign::Left,
                true,
                false,
            );
            y = self.compact_cards(r, clip, y + 36.0, &section.items);
        }
        y
    }

    fn compact_search(&mut self, r: &mut D2DRenderer, clip: RectF, mut y: f32) -> f32 {
        if self.search_query.trim().is_empty() {
            for query in &self.search_recent_queries {
                let row = RectF::new(20.0, y, clip.w - 40.0, 40.0);
                r.draw_text(
                    query,
                    row,
                    15.0,
                    500,
                    Theme::text_primary(),
                    TextAlign::Left,
                    true,
                    false,
                );
                self.hit_regions.push(HitRegion {
                    rect: row,
                    action: UiAction::RunSearchQuery(query.clone()),
                });
                y += 40.0;
            }
            return y;
        }
        let col = (clip.w - 28.0) / 5.0;
        for (i, label) in ["全部", "歌曲", "艺人", "专辑", "播放列表"]
            .into_iter()
            .enumerate()
        {
            let rect = RectF::new(14.0 + col * i as f32, y, col - 2.0, 32.0);
            let active = self.search_filter == i as u8;
            if active {
                r.fill_rounded_rect(rect, 16.0, Theme::accent_soft());
            }
            r.draw_text(
                label,
                rect,
                13.0,
                600,
                if active {
                    Theme::accent()
                } else {
                    Theme::text_secondary()
                },
                TextAlign::Center,
                true,
                false,
            );
            self.hit_regions.push(HitRegion {
                rect,
                action: UiAction::SetSearchFilter(i as u8),
            });
        }
        y += 40.0;
        let start = y;
        if self.search_filter == 0 {
            let local = std::mem::take(&mut self.search_local_songs);
            y = self.compact_tracks(r, clip, y, &local, Some(TrackListSource::SearchLocalSongs));
            self.search_local_songs = local;
        }
        if self.search_filter <= 1 {
            let songs = std::mem::take(&mut self.search_songs);
            y = self.compact_tracks(r, clip, y, &songs, Some(TrackListSource::SearchSongs));
            self.search_songs = songs;
        }
        for filter in [0, 2, 3, 4] {
            if self.search_filter != 0 && self.search_filter != filter {
                continue;
            }
            let cards = match filter {
                0 => &self.search_local_cards,
                2 => &self.search_artists,
                3 => &self.search_albums,
                _ => &self.search_playlists,
            };
            let count = cards.len();
            let visible = visible_rows(y, count, clip);
            let offset = visible.start;
            let shown = cards[visible].to_vec();
            self.compact_cards(r, clip, y + offset as f32 * ROW, &shown);
            y += count as f32 * ROW;
        }
        if y == start {
            let status = if self.search_loading {
                "搜索中..."
            } else {
                self.search_error.as_deref().unwrap_or("暂无内容")
            };
            r.draw_text(
                status,
                clip,
                14.0,
                500,
                Theme::text_secondary(),
                TextAlign::Center,
                true,
                true,
            );
        }
        if self.settings.playback_backend == PlaybackBackend::Bilibili && self.search_num_pages > 1
        {
            y = self.draw_bili_search_pagination_bar(r, 16.0, y + 8.0, clip.w - 32.0);
        }
        y
    }

    pub(super) fn draw_compact_dock(&mut self, r: &mut D2DRenderer, win: RectF) {
        let now = RectF::new(14.0, win.bottom() - DOCK_HEIGHT + 5.0, win.w - 28.0, 56.0);
        let tabs = RectF::new(14.0, now.bottom() + 7.0, now.w, 56.0);
        for rect in [now, tabs] {
            r.draw_liquid_glass(
                rect,
                rect.h * 0.5,
                20.0,
                Theme::sidebar_opaque().with_alpha(0.84),
                Theme::glass_rim_light(),
                self.glass_off(),
            );
        }
        self.hit_regions.push(HitRegion {
            rect: now,
            action: UiAction::ToggleLyricsOverlay,
        });
        let art = self.smtc.artwork_url.clone();
        self.compact_art(
            r,
            art.as_deref(),
            RectF::new(now.x + 10.0, now.y + 8.0, 40.0, 40.0),
        );
        let text_w = now.w - 195.0;
        let title = if self.smtc.title.is_empty() {
            "未在播放"
        } else {
            &self.smtc.title
        };
        r.draw_text(
            title,
            RectF::new(now.x + 60.0, now.y + 7.0, text_w, 22.0),
            14.0,
            600,
            Theme::text_primary(),
            TextAlign::Left,
            true,
            false,
        );
        r.draw_text(
            &self.smtc.artist,
            RectF::new(now.x + 60.0, now.y + 28.0, text_w, 20.0),
            12.5,
            400,
            Theme::text_secondary(),
            TextAlign::Left,
            true,
            false,
        );
        let play_icon = if self.smtc.status == "Playing" {
            SfIcon::Pause
        } else {
            SfIcon::Play
        };
        for (i, (icon, action)) in [
            (SfIcon::Prev, UiAction::PrevTrack),
            (play_icon, UiAction::TogglePlayPause),
            (SfIcon::Next, UiAction::NextTrack),
        ]
        .into_iter()
        .enumerate()
        {
            let rect = RectF::new(
                now.right() - 132.0 + i as f32 * 40.0,
                now.y + 8.0,
                40.0,
                40.0,
            );
            if rect.contains(self.mouse_pos.0, self.mouse_pos.1) {
                r.fill_rounded_rect(rect, 20.0, Theme::control_fill_hover());
            }
            r.draw_icon(icon, rect.inset(10.0, 10.0), Theme::text_primary());
            self.hit_regions.push(HitRegion { rect, action });
        }
        let col = (tabs.w - 12.0) / 5.0;
        let radio = backends::backend_for(self.settings.playback_backend).sidebar_radio_label();
        for (i, (label, icon, route)) in [
            ("主页", SfIcon::House, PageRoute::Home),
            ("新发现", SfIcon::Grid, PageRoute::Browse),
            (radio, SfIcon::Radio, PageRoute::Radio),
            ("资料库", SfIcon::MusicNote, PageRoute::LibPlaylists),
            ("搜索", SfIcon::Search, PageRoute::Search),
        ]
        .into_iter()
        .enumerate()
        {
            let rect = RectF::new(tabs.x + 6.0 + i as f32 * col, tabs.y + 4.0, col, 48.0);
            let current = self.route == route
                || (route == PageRoute::LibPlaylists
                    && !matches!(
                        self.route,
                        PageRoute::Home | PageRoute::Browse | PageRoute::Radio | PageRoute::Search
                    ));
            if current || rect.contains(self.mouse_pos.0, self.mouse_pos.1) {
                r.fill_rounded_rect(rect, 24.0, Theme::control_fill_hover());
            }
            let color = if current {
                Theme::accent()
            } else {
                Theme::text_primary()
            };
            r.draw_icon(
                icon,
                RectF::new(rect.center_x() - 10.0, rect.y + 5.0, 20.0, 20.0),
                color,
            );
            r.draw_text(
                label,
                RectF::new(rect.x, rect.y + 26.0, col, 18.0),
                11.5,
                600,
                color,
                TextAlign::Center,
                true,
                false,
            );
            let action = if route == PageRoute::Search {
                UiAction::FocusSearch
            } else {
                UiAction::Navigate(route)
            };
            self.hit_regions.push(HitRegion { rect, action });
        }
    }

}
