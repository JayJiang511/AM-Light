//! Song Comments modal (NetEase / QQ Music / Kugou / Bilibili) opened from the Lyrics & Video overlays.
//!
//! [`CommentsModalState`] is a pure reducer: every user action returns at most one
//! [`CommentsFetchRequest`] tagged with a request epoch. Results are cached per
//! `(track, platform, tab, page)` regardless of epoch, but only the result matching the current
//! epoch and track is displayed, so rapid track / tab / platform / page switches never show stale
//! comments.

use super::*;
use crate::comments::{
    self, CommentPlatform, CommentSortTab, CommentTrackQuery, CommentsFetchRequest,
    CommentsPageResult, SongCommentItem, COMMENTS_PAGE_SIZE,
};

const PAGE_CACHE_CAP: usize = 64;

#[derive(Clone, Debug, PartialEq)]
pub enum CommentsModalAction {
    Close,
    SetTab(CommentSortTab),
    ToggleDropdown,
    CloseDropdown,
    SelectPlatform(CommentPlatform),
    Refresh,
    PrevPage,
    NextPage,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct PageKey {
    track: String,
    platform: CommentPlatform,
    tab: CommentSortTab,
    page: u32,
}

type TrackPlatformKey = (String, CommentPlatform);

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct CommentsLayoutCacheKey {
    epoch: u64,
    item_count: usize,
    content_sig: u64,
    body_w_q: u32,
}

#[derive(Clone, Debug, Default)]
struct CachedCommentCard {
    y_offset: f32,
    height: f32,
    body_h: f32,
    like_txt: String,
    like_w: f32,
    sub_txt: String,
}

fn hash_comments_page_sig(cur: &CommentsPageResult) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mix = |h: &mut u64, bytes: &[u8]| {
        for &b in bytes {
            *h ^= b as u64;
            *h = h.wrapping_mul(0x0100_0000_01b3);
        }
    };
    mix(&mut h, cur.platform.short_label().as_bytes());
    mix(&mut h, &[cur.tab as u8]);
    mix(&mut h, &cur.page.to_le_bytes());
    mix(&mut h, &(cur.items.len() as u64).to_le_bytes());
    if let Some(first) = cur.items.first() {
        mix(&mut h, first.id.as_bytes());
        mix(&mut h, &(first.content.len() as u64).to_le_bytes());
        mix(&mut h, &(first.liked_count).to_le_bytes());
    }
    if let Some(last) = cur.items.last() {
        mix(&mut h, last.id.as_bytes());
        mix(&mut h, &(last.content.len() as u64).to_le_bytes());
        mix(&mut h, &(last.liked_count).to_le_bytes());
    }
    h
}

pub struct CommentsModalState {
    pub open: bool,
    pub query: CommentTrackQuery,
    pub track_key: String,
    pub platform: CommentPlatform,
    pub tab: CommentSortTab,
    pub page: u32,
    pub dropdown_open: bool,
    pub epoch: u64,
    pub loading: bool,
    pub current: Option<CommentsPageResult>,
    page_cache: HashMap<PageKey, CommentsPageResult>,
    resolved_ids: HashMap<TrackPlatformKey, String>,
    totals: HashMap<TrackPlatformKey, (Option<u64>, Option<u64>)>,
    cached_totals: (Option<u64>, Option<u64>),
    layout_cache_key: CommentsLayoutCacheKey,
    cached_cards: Vec<CachedCommentCard>,
    cached_content_h: f32,
    synced_track_sig: (String, String, Option<String>, Option<PlaybackBackend>),
    pub scroll_y: f32,
    pub scroll_target_y: f32,
    pub max_scroll_y: f32,
    pub open_t: f32,
    pub modal_rect: RectF,
    pub list_rect: RectF,
    /// Effective Light/Dark appearance for this frame (the Lyrics page itself is always dark).
    pub light: bool,
    last_frame_at: Option<Instant>,
}

impl Default for CommentsModalState {
    fn default() -> Self {
        Self {
            open: false,
            query: CommentTrackQuery::default(),
            track_key: String::new(),
            platform: CommentPlatform::Ncm,
            tab: CommentSortTab::Hot,
            page: 1,
            dropdown_open: false,
            epoch: 0,
            loading: false,
            current: None,
            page_cache: HashMap::new(),
            resolved_ids: HashMap::new(),
            totals: HashMap::new(),
            cached_totals: (None, None),
            layout_cache_key: CommentsLayoutCacheKey::default(),
            cached_cards: Vec::new(),
            cached_content_h: 0.0,
            synced_track_sig: (String::new(), String::new(), None, None),
            scroll_y: 0.0,
            scroll_target_y: 0.0,
            max_scroll_y: 0.0,
            open_t: 0.0,
            modal_rect: RectF::default(),
            list_rect: RectF::default(),
            light: false,
            last_frame_at: None,
        }
    }
}

impl CommentsModalState {
    /// Opens (or retargets) the modal for `query`, starting on the hot tab, page 1.
    pub fn open_for(
        &mut self,
        query: CommentTrackQuery,
        platform: CommentPlatform,
    ) -> Option<(u64, CommentsFetchRequest)> {
        if !self.open {
            self.open_t = 0.0;
            self.last_frame_at = None;
        }
        self.open = true;
        self.dropdown_open = false;
        self.track_key = query.track_key();
        self.query = query;
        self.platform = platform;
        self.tab = CommentSortTab::Hot;
        self.page = 1;
        self.request(false)
    }

    pub fn close(&mut self) {
        self.open = false;
        self.dropdown_open = false;
        self.loading = false;
        self.epoch = self.epoch.wrapping_add(1);
        self.synced_track_sig.3 = None;
    }

    pub fn apply(&mut self, action: CommentsModalAction) -> Option<(u64, CommentsFetchRequest)> {
        match action {
            CommentsModalAction::Close => {
                self.close();
                None
            }
            CommentsModalAction::ToggleDropdown => {
                self.dropdown_open = !self.dropdown_open;
                None
            }
            CommentsModalAction::CloseDropdown => {
                self.dropdown_open = false;
                None
            }
            CommentsModalAction::SetTab(tab) => {
                self.dropdown_open = false;
                if tab == self.tab {
                    return None;
                }
                self.tab = tab;
                self.page = 1;
                self.request(false)
            }
            CommentsModalAction::SelectPlatform(p) => {
                self.dropdown_open = false;
                if p == self.platform {
                    return None;
                }
                self.platform = p;
                self.page = 1;
                self.request(false)
            }
            CommentsModalAction::Refresh => {
                self.dropdown_open = false;
                let key = self.page_key();
                self.page_cache.remove(&key);
                self.totals.remove(&(self.track_key.clone(), self.platform.clone()));
                self.cached_totals = (None, None);
                self.request(true)
            }
            CommentsModalAction::PrevPage => {
                if self.loading || self.page <= 1 {
                    return None;
                }
                self.page -= 1;
                self.request(false)
            }
            CommentsModalAction::NextPage => {
                if self.loading || self.page >= self.total_pages() {
                    return None;
                }
                self.page += 1;
                self.request(false)
            }
        }
    }

    /// Stores `result` in the per-track cache and displays it only when it answers the latest request.
    pub fn ingest(&mut self, epoch: u64, track_key: &str, result: CommentsPageResult) -> bool {
        if result.error.is_none() {
            let tp = (track_key.to_string(), result.platform.clone());
            if !result.resolved_song_id.is_empty() {
                self.resolved_ids
                    .insert(tp.clone(), result.resolved_song_id.clone());
            }
            let entry = self.totals.entry(tp).or_insert((None, None));
            if result.hot_total.is_some() {
                entry.0 = result.hot_total;
            }
            if result.latest_total.is_some() {
                entry.1 = result.latest_total;
            }
            let updated_totals = *entry;
            if track_key == self.track_key && result.platform == self.platform {
                self.cached_totals = updated_totals;
            }
            if self.page_cache.len() >= PAGE_CACHE_CAP {
                self.page_cache.clear();
            }
            self.page_cache.insert(
                PageKey {
                    track: track_key.to_string(),
                    platform: result.platform.clone(),
                    tab: result.tab,
                    page: result.page,
                },
                result.clone(),
            );
        }
        if !self.open || epoch != self.epoch || track_key != self.track_key {
            return false;
        }
        self.loading = false;
        self.current = Some(result);
        self.sync_cached_totals();
        true
    }

    fn sync_cached_totals(&mut self) {
        self.cached_totals = self
            .totals
            .get(&(self.track_key.clone(), self.platform.clone()))
            .copied()
            .unwrap_or((None, None));
    }

    pub fn tab_total(&self, tab: CommentSortTab) -> Option<u64> {
        let (hot, latest) = self.cached_totals;
        match tab {
            CommentSortTab::Hot => hot,
            CommentSortTab::Latest => latest,
        }
    }

    pub fn total_pages(&self) -> u32 {
        match self.tab_total(self.tab) {
            Some(t) => comments::total_pages(t, COMMENTS_PAGE_SIZE),
            None => self.current.as_ref().map_or(1, |c| c.total_pages.max(1)),
        }
    }

    pub fn is_animating(&self) -> bool {
        self.open
            && (self.loading
                || self.open_t < 0.999
                || (self.scroll_y - self.scroll_target_y).abs() > 0.25)
    }

    pub fn scroll_by(&mut self, px: f32, reduce_motion: bool) {
        self.scroll_target_y = (self.scroll_target_y - px).clamp(0.0, self.max_scroll_y.max(0.0));
        if reduce_motion {
            self.scroll_y = self.scroll_target_y;
        }
    }

    fn page_key(&self) -> PageKey {
        PageKey {
            track: self.track_key.clone(),
            platform: self.platform.clone(),
            tab: self.tab,
            page: self.page,
        }
    }

    fn request(&mut self, force: bool) -> Option<(u64, CommentsFetchRequest)> {
        self.epoch = self.epoch.wrapping_add(1);
        self.scroll_y = 0.0;
        self.scroll_target_y = 0.0;
        self.sync_cached_totals();
        if !force {
            if let Some(hit) = self.page_cache.get(&self.page_key()) {
                self.current = Some(hit.clone());
                self.loading = false;
                return None;
            }
        }
        self.loading = true;
        self.current = None;
        let tp = (self.track_key.clone(), self.platform.clone());
        let (hot, latest) = self.cached_totals;
        let want_other_total = match self.tab {
            CommentSortTab::Hot => latest.is_none(),
            CommentSortTab::Latest => hot.is_none(),
        };
        Some((
            self.epoch,
            CommentsFetchRequest {
                query: self.query.clone(),
                platform: self.platform.clone(),
                tab: self.tab,
                page: self.page,
                resolved_song_id: self.resolved_ids.get(&tp).cloned(),
                want_other_total,
                ncm_cookie: None,
                bili_cookie: None,
            },
        ))
    }
}

// ============================================================================
// Layout & palette
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::app_ui) struct CommentsModalLayout {
    pub modal: RectF,
    pub title: RectF,
    pub close_btn: RectF,
    pub tabs_row: RectF,
    pub refresh_btn: RectF,
    pub platform_pill: RectF,
    pub dropdown: RectF,
    pub list: RectF,
    pub page_label: RectF,
    pub prev_btn: RectF,
    pub next_btn: RectF,
}

pub(in crate::app_ui) const COMMENTS_DROPDOWN_ROW_H: f32 = 36.0;

fn compute_comments_modal_layout(
    win: RectF,
    platforms: Option<&[CommentPlatform]>,
) -> CommentsModalLayout {
    let w = 860.0f32.min(win.w - 64.0).max(420.0);
    let h = 680.0f32.min(win.h - 56.0).max(360.0);
    let modal = RectF::new(win.center_x() - w * 0.5, win.center_y() - h * 0.5, w, h);
    let close_btn = RectF::new(modal.right() - 26.0 - 32.0, modal.y + 18.0, 32.0, 32.0);
    let title = RectF::new(modal.x + 28.0, modal.y + 17.0, close_btn.x - 12.0 - (modal.x + 28.0), 34.0);
    let platform_pill = RectF::new(modal.right() - 22.0 - 112.0, modal.y + 64.0, 112.0, 36.0);
    let refresh_btn = RectF::new(
        platform_pill.x - 14.0 - 34.0,
        platform_pill.center_y() - 17.0,
        34.0,
        34.0,
    );
    let tabs_row = RectF::new(modal.x + 28.0, modal.y + 66.0, refresh_btn.x - 16.0 - (modal.x + 28.0), 32.0);
    let dropdown = if let Some(platforms) = platforms {
        let max_label_chars = platforms
            .iter()
            .map(|p| p.short_label().chars().count())
            .max()
            .unwrap_or(4);
        let dropdown_w = if platforms.len() > CommentPlatform::ALL.len() && max_label_chars > 6 {
            148.0f32.max(platform_pill.w)
        } else {
            platform_pill.w
        };
        RectF::new(
            platform_pill.right() - dropdown_w,
            platform_pill.bottom() + 6.0,
            dropdown_w,
            8.0 + COMMENTS_DROPDOWN_ROW_H * platforms.len().max(CommentPlatform::ALL.len()) as f32 + 8.0,
        )
    } else {
        RectF::default()
    };
    let footer_top = modal.bottom() - 62.0;
    let list = RectF::new(modal.x + 20.0, modal.y + 112.0, modal.w - 40.0, footer_top - (modal.y + 112.0));
    let next_btn = RectF::new(modal.right() - 22.0 - 66.0, footer_top + 13.0, 66.0, 36.0);
    let prev_btn = RectF::new(next_btn.x - 10.0 - 66.0, next_btn.y, 66.0, 36.0);
    let page_label = RectF::new(modal.x + 24.0, next_btn.y, 200.0, 36.0);
    CommentsModalLayout {
        modal,
        title,
        close_btn,
        tabs_row,
        refresh_btn,
        platform_pill,
        dropdown,
        list,
        page_label,
        prev_btn,
        next_btn,
    }
}

#[derive(Clone, Copy, Debug)]
struct CommentsPalette {
    panel_tint: Color,
    panel_rim: Color,
    text_primary: Color,
    text_secondary: Color,
    text_tertiary: Color,
    card_fill: Color,
    card_border: Color,
    control_fill: Color,
    control_hover: Color,
    control_border: Color,
    control_border_strong: Color,
    disabled_fill: Color,
    menu_fill: Color,
    menu_border: Color,
    menu_hover: Color,
    avatar_fallback: Color,
    scrollbar: Color,
}

fn comments_palette(light: bool) -> CommentsPalette {
    let t = Theme::modal_tokens_for(light);
    CommentsPalette {
        panel_tint: t.panel_tint,
        panel_rim: t.panel_rim,
        text_primary: t.text_primary,
        text_secondary: t.text_secondary,
        text_tertiary: t.text_tertiary,
        card_fill: t.card_fill,
        card_border: t.card_border,
        control_fill: t.control_fill,
        control_hover: t.control_hover,
        control_border: t.control_border,
        control_border_strong: t.control_border_strong,
        disabled_fill: t.disabled_fill,
        menu_fill: t.menu_fill,
        menu_border: t.menu_border,
        menu_hover: t.menu_hover,
        avatar_fallback: t.avatar_fallback,
        scrollbar: t.scrollbar,
    }
}

const CARD_PAD: f32 = 14.0;
const CARD_AVATAR: f32 = 38.0;
const CARD_HEADER_H: f32 = 56.0;
const CARD_GAP: f32 = 8.0;
const CARD_BODY_SIZE: f32 = 14.0;
const SCROLLBAR_GUTTER: f32 = 12.0;

fn card_text_x(card_x: f32) -> f32 {
    card_x + CARD_PAD + CARD_AVATAR + 12.0
}

fn format_like_count(n: u64) -> String {
    if n >= 100_000 {
        format!("{:.1}w", n as f64 / 10_000.0)
    } else {
        n.to_string()
    }
}

fn tab_label(tab: CommentSortTab, total: Option<u64>) -> String {
    match total {
        Some(t) => format!("{} ({t})", tab.label()),
        None => tab.label().to_string(),
    }
}

// ============================================================================
// AppUi glue: open, dispatch, draw
// ============================================================================

impl AppUi {
    fn effective_comments_backend(&self) -> PlaybackBackend {
        if self.is_playing_bilibili_track() {
            PlaybackBackend::Bilibili
        } else {
            self.effective_playing_backend()
        }
    }

    fn now_playing_comment_query(&self) -> CommentTrackQuery {
        CommentTrackQuery::from_now_playing(
            &self.smtc.title,
            &self.smtc.artist,
            self.smtc.duration_sec,
            self.smtc.adam_id.as_deref(),
            self.effective_comments_backend(),
        )
    }

    pub(in crate::app_ui) fn open_comments_modal(&mut self) {
        let query = self.now_playing_comment_query();
        if query.title.is_empty() {
            self.set_banner("当前没有正在播放的歌曲".to_string(), true);
            return;
        }
        self.context_menu = None;
        let platform = comments::default_platform_for_backend(self.effective_comments_backend());
        if let Some(plan) = self.comments_modal.open_for(query, platform) {
            self.dispatch_comments_fetch(plan);
        }
    }

    pub(in crate::app_ui) fn handle_comments_action(&mut self, action: CommentsModalAction) {
        if let Some(plan) = self.comments_modal.apply(action) {
            self.dispatch_comments_fetch(plan);
        }
    }

    fn dispatch_comments_fetch(&mut self, (epoch, mut req): (u64, CommentsFetchRequest)) {
        // Offscreen / unit-test instances (no window) never touch the network.
        if self.wake_hwnd == 0 {
            return;
        }
        let cookie = self.settings.netease_cookie.trim();
        req.ncm_cookie = (!cookie.is_empty()).then(|| cookie.to_string());
        let bili_cookie = self.settings.bili_cookie.trim();
        req.bili_cookie = (!bili_cookie.is_empty()).then(|| bili_cookie.to_string());
        let track_key = self.comments_modal.track_key.clone();
        let tx = self.tx.clone();
        let hwnd = self.wake_hwnd;
        self.rt.spawn(async move {
            let result = comments::fetch_comments_page(req).await;
            let _ = tx.send(AsyncMsg::CommentsLoaded {
                epoch,
                track_key,
                result,
            });
            Self::post_ui_wake(hwnd);
        });
    }

    /// Retargets an open modal when the playing track changes underneath it.
    fn sync_comments_modal_track(&mut self) {
        let backend = self.effective_comments_backend();
        {
            let sig = &self.comments_modal.synced_track_sig;
            if sig.3 == Some(backend)
                && sig.0 == self.smtc.title
                && sig.1 == self.smtc.artist
                && sig.2.as_deref() == self.smtc.adam_id.as_deref()
            {
                return;
            }
        }
        self.comments_modal.synced_track_sig = (
            self.smtc.title.clone(),
            self.smtc.artist.clone(),
            self.smtc.adam_id.clone(),
            Some(backend),
        );
        let query = self.now_playing_comment_query();
        if query.title.is_empty() || query.track_key() == self.comments_modal.track_key {
            return;
        }
        let platform = self.comments_modal.platform.clone();
        if let Some(plan) = self.comments_modal.open_for(query, platform) {
            self.dispatch_comments_fetch(plan);
        }
    }

    pub(in crate::app_ui) fn draw_comments_modal(&mut self, r: &mut D2DRenderer, win_rect: RectF) {
        if !self.comments_modal.open {
            return;
        }
        self.sync_comments_modal_track();

        let now = Instant::now();
        let dt = self
            .comments_modal
            .last_frame_at
            .map_or(0.016, |t| now.duration_since(t).as_secs_f32())
            .clamp(0.0, 0.05);
        self.comments_modal.last_frame_at = Some(now);
        let reduce_motion = self.settings.reduce_motion;
        {
            let st = &mut self.comments_modal;
            if reduce_motion {
                st.open_t = 1.0;
                st.scroll_y = st.scroll_target_y;
            } else {
                st.open_t = (st.open_t + dt / 0.22).min(1.0);
                let k = 1.0 - (-18.0 * dt).exp();
                st.scroll_y += (st.scroll_target_y - st.scroll_y) * k;
                if (st.scroll_y - st.scroll_target_y).abs() < 0.25 {
                    st.scroll_y = st.scroll_target_y;
                }
            }
        }

        let light = self.comments_modal.light;
        let prev_theme_light = Theme::is_light();
        let prev_r_light = r.is_light_mode();
        Theme::set_light_mode(light);
        r.set_light_mode(light);
        self.draw_comments_modal_inner(r, win_rect, light);
        Theme::set_light_mode(prev_theme_light);
        r.set_light_mode(prev_r_light);
    }

    fn draw_comments_modal_inner(&mut self, r: &mut D2DRenderer, win_rect: RectF, light: bool) {
        let pal = comments_palette(light);
        let dropdown_open = self.comments_modal.dropdown_open;
        let dropdown_platforms = dropdown_open.then(comments::available_platforms);
        let lay = compute_comments_modal_layout(win_rect, dropdown_platforms.as_deref());
        let t = self.comments_modal.open_t.clamp(0.0, 1.0);
        let ease = 1.0 - (1.0 - t).powi(3);
        let (mx, my) = self.mouse_pos;
        let mouse_down = self.mouse_down;
        self.comments_modal.modal_rect = lay.modal;
        self.comments_modal.list_rect = lay.list;

        r.fill_rect(win_rect, Color::rgba(0, 0, 0, (if light { 0.32 } else { 0.48 }) * ease));
        self.hit_regions.push(HitRegion {
            rect: win_rect,
            action: UiAction::Comments(CommentsModalAction::Close),
        });

        let lift = (1.0 - ease) * 14.0;
        let modal = RectF::new(lay.modal.x, lay.modal.y + lift, lay.modal.w, lay.modal.h);
        let dy = modal.y - lay.modal.y;
        let shift = |rc: RectF| RectF::new(rc.x, rc.y + dy, rc.w, rc.h);

        // Render with solid semantic surface + soft exterior shadow instead of a full-modal
        // LocalRegion glass capture (panel_tint is already 0.90-0.95 opaque over a dim scrim),
        // avoiding a mid-frame flush_dc, blur pyramid, and live-glass double DrawTextLayout pass.
        for (spread_px, a) in [(18.0f32, 0.08f32), (8.0, 0.09)] {
            let spread = modal.inset(-spread_px * 0.5, -spread_px * 0.5);
            r.fill_rounded_rect(
                RectF::new(spread.x, spread.y + spread_px * 0.35, spread.w, spread.h),
                18.0 + spread_px * 0.5,
                Color::rgba(0, 0, 0, (if light { a } else { a * 2.2 }) * ease),
            );
        }
        r.fill_rounded_rect(modal, 18.0, pal.panel_tint.with_alpha(pal.panel_tint.a * ease));
        r.stroke_rounded_rect(
            modal.inset(0.5, 0.5),
            17.5,
            pal.panel_rim.with_alpha(pal.panel_rim.a * ease),
            1.0,
        );
        let pushed = ease < 0.995 && r.push_opacity_layer(modal.inset(-2.0, -2.0), ease);
        self.hit_regions.push(HitRegion {
            rect: modal,
            action: if dropdown_open {
                UiAction::Comments(CommentsModalAction::CloseDropdown)
            } else {
                UiAction::SwallowClick
            },
        });

        // Header: 「曲名」的评论 + close
        let title = format!("「{}」的评论", self.comments_modal.query.title);
        r.draw_text(&title, shift(lay.title), 19.0, 700, pal.text_primary, TextAlign::Left, true, false);
        let close_r = shift(lay.close_btn);
        let close_hov = close_r.contains(mx, my);
        if close_hov {
            r.fill_circle(
                close_r.center_x(),
                close_r.center_y(),
                close_r.w * 0.5,
                if mouse_down { pal.control_hover } else { pal.control_fill },
            );
        }
        r.draw_icon(SfIcon::WinClose, close_r.inset(10.0, 10.0), pal.text_primary);
        self.hit_regions.push(HitRegion {
            rect: close_r,
            action: UiAction::Comments(CommentsModalAction::Close),
        });

        // Tabs with active underline
        let row = shift(lay.tabs_row);
        let mut tx = row.x;
        for tab in [CommentSortTab::Hot, CommentSortTab::Latest] {
            let label = tab_label(tab, self.comments_modal.tab_total(tab));
            let active = tab == self.comments_modal.tab;
            let weight = if active { 650 } else { 450 };
            let tw = r.measure_single_line_text_width(&label, 14.5, weight).ceil();
            let rect = RectF::new(tx, row.y, tw + 2.0, row.h);
            let hit = rect.inset(-8.0, -2.0);
            let hov = hit.contains(mx, my);
            let col = if active {
                pal.text_primary
            } else if hov {
                pal.text_primary.with_alpha(0.86)
            } else {
                pal.text_secondary
            };
            r.draw_text(&label, rect, 14.5, weight, col, TextAlign::Left, true, false);
            if active {
                let uw = 22.0f32.min(tw);
                r.fill_rounded_rect(
                    RectF::new(rect.center_x() - uw * 0.5, row.bottom() + 1.0, uw, 3.0),
                    1.5,
                    pal.text_primary,
                );
            }
            self.hit_regions.push(HitRegion {
                rect: hit,
                action: UiAction::Comments(CommentsModalAction::SetTab(tab)),
            });
            tx = rect.right() + 36.0;
        }

        // Refresh + platform pill
        let refresh_r = shift(lay.refresh_btn);
        let refresh_hov = refresh_r.contains(mx, my);
        if refresh_hov {
            r.fill_rounded_rect(
                refresh_r,
                9.0,
                if mouse_down { pal.control_hover } else { pal.control_fill },
            );
        }
        r.draw_icon(SfIcon::Refresh, refresh_r.inset(8.5, 8.5), pal.text_primary);
        self.hit_regions.push(HitRegion {
            rect: refresh_r,
            action: UiAction::Comments(CommentsModalAction::Refresh),
        });

        let pill = shift(lay.platform_pill);
        let pill_hov = pill.contains(mx, my);
        r.fill_rounded_rect(pill, 10.0, if pill_hov { pal.menu_hover } else { pal.menu_fill.with_alpha(if light { 1.0 } else { 0.0 }) });
        r.stroke_rounded_rect(
            pill.inset(0.5, 0.5),
            9.5,
            if dropdown_open { pal.control_border_strong } else { pal.control_border },
            if dropdown_open { 1.4 } else { 1.0 },
        );
        r.draw_text(
            self.comments_modal.platform.short_label(),
            RectF::new(pill.x + 14.0, pill.y, pill.w - 44.0, pill.h),
            14.0,
            500,
            pal.text_primary,
            TextAlign::Left,
            true,
            false,
        );
        let chev = RectF::new(pill.right() - 28.0, pill.center_y() - 6.0, 12.0, 12.0);
        let (cx, cy) = (chev.center_x(), chev.center_y());
        let (dy_edge, dy_tip) = if dropdown_open { (2.0, -2.5) } else { (-2.0, 2.5) };
        r.draw_line(cx - 4.2, cy + dy_edge, cx, cy + dy_tip, pal.text_secondary, 1.45);
        r.draw_line(cx, cy + dy_tip, cx + 4.2, cy + dy_edge, pal.text_secondary, 1.45);
        self.hit_regions.push(HitRegion {
            rect: pill,
            action: UiAction::Comments(CommentsModalAction::ToggleDropdown),
        });

        // Scrollable comments list
        let list = shift(lay.list);
        self.draw_comments_list(r, list, &pal);

        // Footer pagination
        let page = self.comments_modal.page;
        let pages = self.comments_modal.total_pages().max(page);
        r.draw_text(
            &format!("第 {page} / {pages} 页"),
            shift(lay.page_label),
            13.0,
            450,
            pal.text_secondary,
            TextAlign::Left,
            true,
            false,
        );
        let loading = self.comments_modal.loading;
        for (rect, label, enabled, action) in [
            (shift(lay.prev_btn), "上一页", !loading && page > 1, CommentsModalAction::PrevPage),
            (shift(lay.next_btn), "下一页", !loading && page < pages, CommentsModalAction::NextPage),
        ] {
            let hov = enabled && rect.contains(mx, my);
            let fill = if !enabled {
                pal.disabled_fill
            } else if hov && mouse_down {
                pal.control_hover.with_alpha(pal.control_hover.a * 1.4)
            } else if hov {
                pal.control_hover
            } else {
                pal.control_fill
            };
            r.fill_rounded_rect(rect, 9.0, fill);
            r.draw_text(
                label,
                rect,
                13.5,
                if enabled { 550 } else { 450 },
                if enabled { pal.text_primary } else { pal.text_tertiary },
                TextAlign::Center,
                true,
                false,
            );
            if enabled {
                self.hit_regions.push(HitRegion {
                    rect,
                    action: UiAction::Comments(action),
                });
            } else {
                self.hit_regions.push(HitRegion {
                    rect,
                    action: UiAction::SwallowClick,
                });
            }
        }

        if let Some(ref platforms) = dropdown_platforms {
            self.draw_comments_platform_dropdown(r, shift(lay.dropdown), &pal, light, platforms);
        }
        if pushed {
            r.pop_layer();
        }
    }

    fn draw_comments_platform_dropdown(
        &mut self,
        r: &mut D2DRenderer,
        menu: RectF,
        pal: &CommentsPalette,
        light: bool,
        platforms: &[CommentPlatform],
    ) {
        let (mx, my) = self.mouse_pos;
        for (i, a) in [(10.0f32, 0.05f32), (4.0, 0.06)] {
            let spread = menu.inset(-i * 0.5, -i * 0.5);
            r.fill_rounded_rect(
                RectF::new(spread.x, spread.y + i * 0.4, spread.w, spread.h),
                12.0 + i * 0.5,
                Color::rgba(0, 0, 0, if light { a } else { a * 3.0 }),
            );
        }
        r.fill_rounded_rect(menu, 12.0, pal.menu_fill);
        r.stroke_rounded_rect(menu.inset(0.5, 0.5), 11.5, pal.menu_border, 1.0);
        self.hit_regions.push(HitRegion {
            rect: menu,
            action: UiAction::SwallowClick,
        });
        for (i, p) in platforms.iter().enumerate() {
            let row = RectF::new(
                menu.x + 6.0,
                menu.y + 8.0 + i as f32 * COMMENTS_DROPDOWN_ROW_H,
                menu.w - 12.0,
                COMMENTS_DROPDOWN_ROW_H,
            );
            if row.contains(mx, my) {
                r.fill_rounded_rect(row, 8.0, pal.menu_hover);
            }
            r.draw_text(
                p.short_label(),
                RectF::new(row.x + 10.0, row.y, row.w - 40.0, row.h),
                14.0,
                500,
                pal.text_primary,
                TextAlign::Left,
                true,
                false,
            );
            if *p == self.comments_modal.platform {
                r.draw_icon(
                    SfIcon::Check,
                    RectF::new(row.right() - 26.0, row.center_y() - 7.0, 14.0, 14.0),
                    pal.text_primary,
                );
            }
            self.hit_regions.push(HitRegion {
                rect: row,
                action: UiAction::Comments(CommentsModalAction::SelectPlatform(p.clone())),
            });
        }
    }

    fn draw_comments_list(&mut self, r: &mut D2DRenderer, list: RectF, pal: &CommentsPalette) {
        if self.comments_modal.loading {
            self.comments_modal.max_scroll_y = 0.0;
            self.draw_comments_status(r, list, pal, "正在加载评论…", None, true);
            return;
        }
        let Some(cur) = self.comments_modal.current.take() else {
            self.comments_modal.max_scroll_y = 0.0;
            return;
        };
        self.draw_comments_list_page(r, list, &cur, pal);
        self.comments_modal.current = Some(cur);
    }

    fn draw_comments_list_page(
        &mut self,
        r: &mut D2DRenderer,
        list: RectF,
        cur: &CommentsPageResult,
        pal: &CommentsPalette,
    ) {
        if let Some(err) = cur.error.as_deref() {
            self.comments_modal.max_scroll_y = 0.0;
            let msg = format!("{} 评论加载失败", cur.platform.display_name());
            self.draw_comments_status(r, list, pal, &msg, Some(err), false);
            return;
        }
        if cur.items.is_empty() {
            self.comments_modal.max_scroll_y = 0.0;
            self.draw_comments_status(r, list, pal, "暂无评论", None, false);
            return;
        }

        let card_w = list.w - SCROLLBAR_GUTTER;
        let body_w = (list.x + card_w - CARD_PAD) - card_text_x(list.x);
        let cache_key = CommentsLayoutCacheKey {
            epoch: self.comments_modal.epoch,
            item_count: cur.items.len(),
            content_sig: hash_comments_page_sig(cur),
            body_w_q: (body_w * 2.0).round().max(2.0) as u32,
        };
        if self.comments_modal.layout_cache_key != cache_key {
            let mut cards = std::mem::take(&mut self.comments_modal.cached_cards);
            cards.clear();
            cards.reserve(cur.items.len());
            let mut y_off = 0.0f32;
            for it in &cur.items {
                let body_h =
                    r.measure_wrapped_text_height_raw(&it.content, body_w, CARD_BODY_SIZE, 400);
                let height = comment_card_height_from_body(body_h);
                let like_txt = format_like_count(it.liked_count);
                let like_w = r.measure_single_line_text_width(&like_txt, 12.5, 450).ceil();
                let sub_txt = if it.ip_location.is_empty() {
                    it.time_text.clone()
                } else {
                    format!("{}  {}", it.time_text, it.ip_location)
                };
                cards.push(CachedCommentCard {
                    y_offset: y_off,
                    height,
                    body_h,
                    like_txt,
                    like_w,
                    sub_txt,
                });
                y_off += height + CARD_GAP;
            }
            let content_h = (y_off - if cards.is_empty() { 0.0 } else { CARD_GAP }).max(0.0) + 2.0;
            self.comments_modal.cached_cards = cards;
            self.comments_modal.cached_content_h = content_h;
            self.comments_modal.layout_cache_key = cache_key;
        }

        let content_h = self.comments_modal.cached_content_h;
        let max_scroll = (content_h - list.h).max(0.0);
        {
            let st = &mut self.comments_modal;
            st.max_scroll_y = max_scroll;
            st.scroll_target_y = st.scroll_target_y.clamp(0.0, max_scroll);
            st.scroll_y = st.scroll_y.clamp(0.0, max_scroll);
        }
        let scroll_y = self.comments_modal.scroll_y;
        let cards = std::mem::take(&mut self.comments_modal.cached_cards);

        r.push_clip(list);
        let first_vis = cards.partition_point(|c| c.y_offset + c.height < scroll_y - 1.0);
        for (item, cached) in cur.items.iter().zip(cards.iter()).skip(first_vis) {
            let y = list.y + 1.0 + cached.y_offset - scroll_y;
            if y > list.bottom() {
                break;
            }
            let card = RectF::new(list.x, y, card_w, cached.height);
            if card.bottom() >= list.y {
                self.draw_comment_card(r, card, item, cached, body_w, pal);
            }
        }
        r.pop_clip();
        self.comments_modal.cached_cards = cards;

        if max_scroll > 0.5 {
            let track_h = list.h - 8.0;
            let thumb_h = (list.h / content_h * track_h).clamp(28.0, track_h);
            let frac = (scroll_y / max_scroll).clamp(0.0, 1.0);
            let thumb = RectF::new(
                list.right() - 5.0,
                list.y + 4.0 + frac * (track_h - thumb_h),
                4.0,
                thumb_h,
            );
            r.fill_rounded_rect(thumb, 2.0, pal.scrollbar);
        }
    }

    fn draw_comment_card(
        &mut self,
        r: &mut D2DRenderer,
        card: RectF,
        item: &SongCommentItem,
        cached: &CachedCommentCard,
        body_w: f32,
        pal: &CommentsPalette,
    ) {
        r.fill_rounded_rect(card, 10.0, pal.card_fill);
        r.stroke_rounded_rect(card.inset(0.5, 0.5), 9.5, pal.card_border, 1.0);

        let av = RectF::new(card.x + CARD_PAD, card.y + 12.0, CARD_AVATAR, CARD_AVATAR);
        let mut drew_avatar = false;
        if !item.avatar_url.is_empty() {
            if !r.has_artwork(&item.avatar_url, false) {
                self.request_artwork_sized(r, &item.avatar_url, false, 128);
            }
            drew_avatar = r.draw_rounded_artwork(&item.avatar_url, false, av, av.w * 0.5, 1.0);
        }
        if !drew_avatar {
            r.fill_circle(av.center_x(), av.center_y(), av.w * 0.5, pal.avatar_fallback);
            if let Some(ch) = item.user_name.chars().next() {
                let initial = &item.user_name[..ch.len_utf8()];
                r.draw_text_raw(
                    initial,
                    av,
                    15.0,
                    600,
                    pal.text_secondary,
                    TextAlign::Center,
                    true,
                    false,
                );
            }
        }

        let tx = card_text_x(card.x);
        let like_r = RectF::new(
            card.right() - CARD_PAD - cached.like_w,
            card.y + 10.0,
            cached.like_w + 1.0,
            20.0,
        );
        r.draw_text_raw(
            &cached.like_txt,
            like_r,
            12.5,
            450,
            pal.text_secondary,
            TextAlign::Right,
            true,
            false,
        );
        r.draw_icon(
            SfIcon::ThumbUp,
            RectF::new(like_r.x - 19.0, like_r.center_y() - 7.5, 15.0, 15.0),
            pal.text_secondary,
        );

        let name_w = (like_r.x - 28.0 - tx).max(40.0);
        r.draw_text_raw(
            &item.user_name,
            RectF::new(tx, card.y + 10.0, name_w, 20.0),
            14.0,
            600,
            pal.text_primary,
            TextAlign::Left,
            true,
            false,
        );
        r.draw_text_raw(
            &cached.sub_txt,
            RectF::new(tx, card.y + 31.0, card.right() - CARD_PAD - tx, 18.0),
            12.0,
            400,
            pal.text_secondary,
            TextAlign::Left,
            true,
            false,
        );
        r.draw_text_raw(
            &item.content,
            RectF::new(tx, card.y + CARD_HEADER_H, body_w, cached.body_h + 2.0),
            CARD_BODY_SIZE,
            400,
            pal.text_primary,
            TextAlign::Left,
            false,
            true,
        );
    }

    fn draw_comments_status(
        &mut self,
        r: &mut D2DRenderer,
        list: RectF,
        pal: &CommentsPalette,
        title: &str,
        detail: Option<&str>,
        spinner: bool,
    ) {
        let cy = list.y + list.h * 0.42;
        if spinner {
            let phase = if self.settings.reduce_motion { 0.0 } else { self.spinner_phase * 1.6 };
            for i in 0..8 {
                let a = i as f32 / 8.0 * std::f32::consts::TAU + phase;
                let alpha = 0.18 + 0.72 * (((i as f32 / 8.0) + phase / std::f32::consts::TAU).fract());
                r.fill_circle(
                    list.center_x() + a.cos() * 11.0,
                    cy - 26.0 + a.sin() * 11.0,
                    2.2,
                    pal.text_secondary.with_alpha(pal.text_secondary.a * alpha),
                );
            }
        }
        r.draw_text(
            title,
            RectF::new(list.x, cy - 2.0, list.w, 24.0),
            15.0,
            600,
            pal.text_primary,
            TextAlign::Center,
            true,
            false,
        );
        if let Some(d) = detail {
            r.draw_text(
                d,
                RectF::new(list.x + 24.0, cy + 24.0, list.w - 48.0, 20.0),
                12.5,
                400,
                pal.text_secondary,
                TextAlign::Center,
                true,
                false,
            );
        }
        if !spinner && detail.is_some() {
            let (mx, my) = self.mouse_pos;
            let btn = RectF::new(list.center_x() - 44.0, cy + 56.0, 88.0, 34.0);
            let hov = btn.contains(mx, my);
            r.fill_rounded_rect(btn, 9.0, if hov { pal.control_hover } else { pal.control_fill });
            r.draw_text("重试", btn, 13.5, 550, pal.text_primary, TextAlign::Center, true, false);
            self.hit_regions.push(HitRegion {
                rect: btn,
                action: UiAction::Comments(CommentsModalAction::Refresh),
            });
        }
    }
}

#[inline]
fn comment_card_height_from_body(body_h: f32) -> f32 {
    (CARD_HEADER_H + body_h + CARD_PAD).max(CARD_HEADER_H + 22.0 + CARD_PAD)
}
