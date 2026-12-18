use super::settings_model::TOP_BAR_GUARD_H;
use super::types::UiAction;
use crate::backends::PlaybackBackend;
use crate::d2d_renderer::SfIcon;
use crate::lyrics;
use crate::theme::{Color, RectF};

pub const SETTINGS_HOME_CARD_RADIUS: f32 = 16.0;
pub const SETTINGS_SUBPAGE_HEADER_H: f32 = 46.0;
pub const CATEGORY_GRID_TWO_COL_BREAKPOINT_W: f32 = 440.0;
pub const SETTINGS_WINDOW_INITIAL_WIDTH: f32 = 980.0;
pub const SETTINGS_WINDOW_INITIAL_HEIGHT: f32 = 720.0;
pub const SETTINGS_WINDOW_MIN_WIDTH: f32 = 760.0;
pub const SETTINGS_WINDOW_MIN_HEIGHT: f32 = 560.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(usize)]
pub enum SettingsSectionId {
    General = 0,
    Sources = 1,
    Audio = 2,
    Appearance = 3,
    Performance = 4,
    Lyrics = 5,
    Visualizer = 6,
    Plugins = 7,
    About = 8,
}

impl SettingsSectionId {
    pub const COUNT: usize = 9;

    /// Discriminant-ordered array (indexed by `SettingsSectionId::index()`).
    pub const ALL: [SettingsSectionId; Self::COUNT] = [
        SettingsSectionId::General,
        SettingsSectionId::Sources,
        SettingsSectionId::Audio,
        SettingsSectionId::Appearance,
        SettingsSectionId::Performance,
        SettingsSectionId::Lyrics,
        SettingsSectionId::Visualizer,
        SettingsSectionId::Plugins,
        SettingsSectionId::About,
    ];

    /// Visual display order for the Settings Home 2-column category card grid.
    pub const HOME_ORDER: [SettingsSectionId; Self::COUNT] = [
        SettingsSectionId::General,
        SettingsSectionId::Sources,
        SettingsSectionId::Audio,
        SettingsSectionId::Appearance,
        SettingsSectionId::Lyrics,
        SettingsSectionId::Visualizer,
        SettingsSectionId::Performance,
        SettingsSectionId::Plugins,
        SettingsSectionId::About,
    ];

    #[inline]
    pub const fn index(self) -> usize {
        self as usize
    }

    #[inline]
    pub const fn full_title(self) -> &'static str {
        match self {
            Self::General => "常规设置",
            Self::Sources => "音源与账号",
            Self::Appearance => "外观与主题",
            Self::Audio => "播放与音频",
            Self::Lyrics => "歌词与桌面歌词",
            Self::Visualizer => "可视化与动态封面",
            Self::Performance => "性能与缓存",
            Self::Plugins => "插件",
            Self::About => "关于与更新",
        }
    }

    #[inline]
    pub const fn short_title(self) -> &'static str {
        match self {
            Self::General => "常规设置",
            Self::Sources => "音乐源",
            Self::Audio => "音频",
            Self::Appearance => "外观",
            Self::Performance => "性能",
            Self::Lyrics => "歌词",
            Self::Visualizer => "可视化",
            Self::Plugins => "插件",
            Self::About => "关于",
        }
    }

    #[inline]
    pub const fn icon(self) -> SfIcon {
        match self {
            Self::General => SfIcon::Gear,
            Self::Sources => SfIcon::MusicNote,
            Self::Audio => SfIcon::Speaker,
            Self::Appearance => SfIcon::SparklesOutline,
            Self::Performance => SfIcon::Heartbeat,
            Self::Lyrics => SfIcon::LyricsBubble,
            Self::Visualizer => SfIcon::Visualizer,
            Self::Plugins => SfIcon::Layers,
            Self::About => SfIcon::Gear,
        }
    }

    #[inline]
    pub const fn badge_accent(self, is_light: bool) -> Color {
        match self {
            Self::General => {
                if is_light {
                    Color::rgb(71, 85, 105)
                } else {
                    Color::rgb(148, 163, 184)
                }
            }
            Self::Sources => {
                if is_light {
                    Color::rgb(225, 45, 74)
                } else {
                    Color::rgb(255, 69, 96)
                }
            }
            Self::Appearance => {
                if is_light {
                    Color::rgb(88, 86, 214)
                } else {
                    Color::rgb(122, 118, 255)
                }
            }
            Self::Audio => {
                if is_light {
                    Color::rgb(0, 122, 255)
                } else {
                    Color::rgb(56, 152, 255)
                }
            }
            Self::Lyrics => {
                if is_light {
                    Color::rgb(217, 119, 6)
                } else {
                    Color::rgb(251, 176, 59)
                }
            }
            Self::Visualizer => {
                if is_light {
                    Color::rgb(13, 148, 136)
                } else {
                    Color::rgb(45, 212, 191)
                }
            }
            Self::Performance => {
                if is_light {
                    Color::rgb(22, 163, 74)
                } else {
                    Color::rgb(52, 211, 153)
                }
            }
            Self::Plugins => {
                if is_light {
                    Color::rgb(147, 51, 234)
                } else {
                    Color::rgb(192, 132, 252)
                }
            }
            Self::About => {
                if is_light {
                    Color::rgb(100, 116, 139)
                } else {
                    Color::rgb(148, 163, 184)
                }
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(usize)]
pub enum SettingsDisclosureSection {
    Diagnostics = 0,
    AppearanceAdvanced = 1,
    LyricsTypography = 2,
    LyricsMotion = 3,
    DesktopLyricsStyle = 4,
    OnboardingFaq = 5,
}

impl SettingsDisclosureSection {
    pub const COUNT: usize = 6;

    pub const ALL: [SettingsDisclosureSection; Self::COUNT] = [
        SettingsDisclosureSection::Diagnostics,
        SettingsDisclosureSection::AppearanceAdvanced,
        SettingsDisclosureSection::LyricsTypography,
        SettingsDisclosureSection::LyricsMotion,
        SettingsDisclosureSection::DesktopLyricsStyle,
        SettingsDisclosureSection::OnboardingFaq,
    ];

    #[inline]
    pub const fn index(self) -> usize {
        self as usize
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OnboardingStepStatus {
    Completed,
    Active,
    Pending,
}

#[derive(Clone, Debug)]
pub struct BackendOnboardingStep {
    pub step_num: u8,
    pub title: &'static str,
    pub detail: String,
    pub status: OnboardingStepStatus,
    pub action_label: Option<&'static str>,
    pub action: Option<UiAction>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BackendFaqItem {
    pub question: &'static str,
    pub answer: &'static str,
}

#[derive(Clone, Debug)]
pub struct BackendOnboardingPlan {
    pub backend: PlaybackBackend,
    pub headline: &'static str,
    pub ready: bool,
    pub completed_steps: usize,
    pub steps: [BackendOnboardingStep; 3],
    pub primary_cta_label: Option<&'static str>,
    pub primary_cta_action: Option<UiAction>,
    pub faqs: Vec<BackendFaqItem>,
}

/// Two-level Settings navigation state:
/// - `active_subpage == None` => Level 1 (`SettingsHome`: Playback Backend Switcher + Category Cards ONLY)
/// - `active_subpage == Some(section)` => Level 2 (`SettingsSubPage`: `< 设置` back header + dedicated sub-page)
#[derive(Clone, Debug)]
pub struct SettingsNavState {
    pub active_subpage: Option<SettingsSectionId>,
    pub home_scroll_y: f32,
    pub subpage_trans_spring: lyrics::Spring1D,
    pub subpage_trans_dir: f32,
    pub category_card_rects: [RectF; SettingsSectionId::COUNT],
    pub category_grid_height: f32,
    pub disclosures: [bool; SettingsDisclosureSection::COUNT],
    pub lyrics_font_language_tag: String,
    pub lyrics_font_language_picker_open: bool,
    pub lyrics_font_show_all: bool,
    pub lyrics_font_language_query: String,
    pub lyrics_font_language_search_focused: bool,
}

impl Default for SettingsNavState {
    fn default() -> Self {
        Self::new()
    }
}

impl SettingsNavState {
    pub fn new() -> Self {
        let mut spring = lyrics::Spring1D::new(1.0, 1.0, 360.0, 36.0);
        spring.snap(1.0);
        Self {
            active_subpage: None,
            home_scroll_y: 0.0,
            subpage_trans_spring: spring,
            subpage_trans_dir: 1.0,
            category_card_rects: [RectF::default(); SettingsSectionId::COUNT],
            category_grid_height: 310.0,
            disclosures: [false; SettingsDisclosureSection::COUNT],
            lyrics_font_language_tag: "ja".to_string(),
            lyrics_font_language_picker_open: false,
            lyrics_font_show_all: false,
            lyrics_font_language_query: String::new(),
            lyrics_font_language_search_focused: false,
        }
    }

    #[inline]
    pub fn is_on_home(&self) -> bool {
        self.active_subpage.is_none()
    }

    #[inline]
    pub fn active_subpage(&self) -> Option<SettingsSectionId> {
        self.active_subpage
    }

    #[inline]
    pub fn is_disclosure_open(&self, sec: SettingsDisclosureSection) -> bool {
        self.disclosures[sec.index()]
    }

    #[inline]
    pub fn toggle_disclosure(&mut self, sec: SettingsDisclosureSection) {
        let idx = sec.index();
        self.set_disclosure_open(sec, !self.disclosures[idx]);
    }

    #[inline]
    pub fn set_disclosure_open(&mut self, sec: SettingsDisclosureSection, open: bool) {
        self.disclosures[sec.index()] = open;
        if sec == SettingsDisclosureSection::LyricsTypography && !open {
            self.close_language_picker();
        }
    }

    pub(super) fn close_language_picker(&mut self) {
        self.lyrics_font_language_picker_open = false;
        self.lyrics_font_show_all = false;
        self.lyrics_font_language_search_focused = false;
        self.lyrics_font_language_query.clear();
    }

    /// Computes the Settings Home category grid layout, indexed by `SettingsSectionId::index()`
    /// and arranged visually in `SettingsSectionId::HOME_ORDER`.
    pub fn compute_category_grid_layout(
        cx: f32,
        top_y: f32,
        cw: f32,
    ) -> ([RectF; SettingsSectionId::COUNT], f32) {
        let width = cw.max(180.0);
        let right = cx + width;
        let mut rects = [RectF::default(); SettingsSectionId::COUNT];

        if width >= CATEGORY_GRID_TWO_COL_BREAKPOINT_W {
            let gap = 10.0f32;
            let card_h = 70.0f32;
            let last_h = 60.0f32;
            let col_w = ((width - gap) * 0.5).max(80.0);
            let is_odd = SettingsSectionId::COUNT % 2 == 1;
            let paired_count = if is_odd {
                SettingsSectionId::COUNT - 1
            } else {
                SettingsSectionId::COUNT
            };
            let paired_rows = paired_count / 2;
            for (vis_idx, &sec) in SettingsSectionId::HOME_ORDER.iter().enumerate() {
                if vis_idx < paired_count {
                    let row = vis_idx / 2;
                    let col = vis_idx % 2;
                    let x = cx + (col as f32) * (col_w + gap);
                    let w = if col == 1 { (right - x).max(1.0) } else { col_w };
                    let y = top_y + (row as f32) * (card_h + gap);
                    rects[sec.index()] = RectF::new(x, y, w, card_h);
                } else {
                    let y = top_y + (paired_rows as f32) * (card_h + gap);
                    rects[sec.index()] = RectF::new(cx, y, width, last_h);
                }
            }
            let total = if is_odd {
                (paired_rows as f32) * (card_h + gap) + last_h
            } else if paired_rows > 0 {
                (paired_rows as f32) * card_h + ((paired_rows - 1) as f32) * gap
            } else {
                0.0
            };
            (rects, total)
        } else {
            let gap = 10.0f32;
            let card_h = 66.0f32;
            for (vis_idx, &sec) in SettingsSectionId::HOME_ORDER.iter().enumerate() {
                let y = top_y + (vis_idx as f32) * (card_h + gap);
                rects[sec.index()] = RectF::new(cx, y, width, card_h);
            }
            let total = (SettingsSectionId::COUNT as f32) * card_h
                + ((SettingsSectionId::COUNT - 1) as f32) * gap;
            (rects, total)
        }
    }

    pub fn sync_category_grid_layout(
        &mut self,
        rects: [RectF; SettingsSectionId::COUNT],
        grid_h: f32,
    ) {
        self.category_card_rects = rects;
        self.category_grid_height = grid_h.max(64.0);
    }

    pub fn open_subpage(
        &mut self,
        section: SettingsSectionId,
        scroll_y: &mut f32,
        scroll_target_y: &mut f32,
        scroll_vel_y: &mut f32,
        reduce_motion: bool,
    ) {
        if self.active_subpage.is_none() {
            self.home_scroll_y = (*scroll_y).max(0.0);
        }
        let changed = self.active_subpage != Some(section);
        self.close_language_picker();
        self.active_subpage = Some(section);
        *scroll_y = 0.0;
        *scroll_target_y = 0.0;
        *scroll_vel_y = 0.0;
        if reduce_motion || !changed {
            self.subpage_trans_spring.snap(1.0);
        } else {
            self.subpage_trans_dir = 1.0;
            self.subpage_trans_spring = lyrics::Spring1D::new(0.0, 1.0, 360.0, 36.0);
            self.subpage_trans_spring.target = 1.0;
        }
    }

    pub fn open_subpage_instant(&mut self, section: SettingsSectionId) {
        self.close_language_picker();
        self.active_subpage = Some(section);
        self.subpage_trans_dir = 1.0;
        self.subpage_trans_spring.snap(1.0);
    }

    pub fn navigate_root(
        &mut self,
        scroll_y: &mut f32,
        scroll_target_y: &mut f32,
        scroll_vel_y: &mut f32,
        reduce_motion: bool,
    ) -> bool {
        if self.active_subpage.is_none() {
            return false;
        }
        self.active_subpage = None;
        let restored = self.home_scroll_y.max(0.0);
        self.close_language_picker();
        *scroll_y = restored;
        *scroll_target_y = restored;
        *scroll_vel_y = 0.0;
        if reduce_motion {
            self.subpage_trans_spring.snap(1.0);
        } else {
            self.subpage_trans_dir = -1.0;
            self.subpage_trans_spring = lyrics::Spring1D::new(0.0, 1.0, 360.0, 36.0);
            self.subpage_trans_spring.target = 1.0;
        }
        true
    }

    pub fn reset_to_root_instant(&mut self) {
        self.active_subpage = None;
        self.home_scroll_y = 0.0;
        self.subpage_trans_dir = 1.0;
        self.subpage_trans_spring.snap(1.0);
    }

    pub fn step(&mut self, dt_sec: f32, reduce_motion: bool) {
        if reduce_motion {
            self.subpage_trans_spring.snap(1.0);
            return;
        }
        let dt = dt_sec.clamp(0.0, 0.08);
        self.subpage_trans_spring.target = 1.0;
        self.subpage_trans_spring.step(dt);
        if self.subpage_trans_spring.is_settled_norm() {
            self.subpage_trans_spring.snap(1.0);
        }
    }

    #[inline]
    pub fn is_animating(&self) -> bool {
        !self.subpage_trans_spring.is_settled_norm()
    }

    #[inline]
    pub fn top_guard_bottom(&self) -> f32 {
        TOP_BAR_GUARD_H
    }

    pub fn on_leave_settings(&mut self) {
        self.subpage_trans_spring.snap(1.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn category_grid_never_overlaps_or_overflows_across_widths() {
        for &win_w in &[1280.0f32, 960.0, 760.0, 560.0, 440.0, 420.0, 320.0] {
            let inner_w = (win_w - 64.0).max(200.0);
            let cw = inner_w.min(700.0);
            let cx = 32.0 + ((inner_w - cw) * 0.5).max(0.0);
            let top_y = 260.0f32;
            let (rects, grid_h) = SettingsNavState::compute_category_grid_layout(cx, top_y, cw);
            assert!(grid_h > 200.0);
            for i in 0..SettingsSectionId::COUNT {
                assert!(rects[i].w >= 80.0, "card {i} width too narrow at w={win_w}");
                assert!(rects[i].h >= 60.0, "card {i} height too small at w={win_w}");
                assert!(rects[i].x >= cx - 0.01);
                assert!(rects[i].right() <= cx + cw + 0.01);
                assert!(rects[i].y >= top_y - 0.01);
                assert!(rects[i].bottom() <= top_y + grid_h + 0.01);
                for j in (i + 1)..SettingsSectionId::COUNT {
                    let ox = rects[i].x < rects[j].right() - 0.5
                        && rects[j].x < rects[i].right() - 0.5;
                    let oy = rects[i].y < rects[j].bottom() - 0.5
                        && rects[j].y < rects[i].bottom() - 0.5;
                    assert!(!(ox && oy), "category cards {i} and {j} overlap at w={win_w}");
                }
            }
        }
    }

    #[test]
    fn open_subpage_and_navigate_root_preserve_home_scroll_and_settle() {
        let mut nav = SettingsNavState::new();
        assert!(nav.is_on_home());
        assert!(!nav.is_animating());

        let mut scroll_y = 148.0f32;
        let mut scroll_target_y = 148.0f32;
        let mut scroll_vel_y = 12.0f32;

        nav.open_subpage(
            SettingsSectionId::Appearance,
            &mut scroll_y,
            &mut scroll_target_y,
            &mut scroll_vel_y,
            false,
        );
        assert_eq!(nav.active_subpage(), Some(SettingsSectionId::Appearance));
        assert!(!nav.is_on_home());
        assert!((nav.home_scroll_y - 148.0).abs() < 0.01);
        assert!(scroll_y.abs() < 0.01);
        assert!(scroll_target_y.abs() < 0.01);
        assert!(scroll_vel_y.abs() < 0.01);
        assert!(nav.is_animating());

        for _ in 0..90 {
            nav.step(0.016, false);
        }
        assert!(!nav.is_animating());
        assert!((nav.subpage_trans_spring.value - 1.0).abs() < 0.001);

        scroll_y = 420.0;
        scroll_target_y = 420.0;
        assert!(nav.navigate_root(
            &mut scroll_y,
            &mut scroll_target_y,
            &mut scroll_vel_y,
            false,
        ));
        assert!(nav.is_on_home());
        assert!((scroll_y - 148.0).abs() < 0.01);
        assert!((scroll_target_y - 148.0).abs() < 0.01);
        assert!(nav.is_animating());

        for _ in 0..90 {
            nav.step(0.016, false);
        }
        assert!(!nav.is_animating());
        assert!(!nav.navigate_root(
            &mut scroll_y,
            &mut scroll_target_y,
            &mut scroll_vel_y,
            false,
        ));
    }

    #[test]
    fn reduce_motion_snaps_subpage_transitions_immediately() {
        let mut nav = SettingsNavState::new();
        let mut scroll_y = 40.0;
        let mut scroll_target_y = 40.0;
        let mut scroll_vel_y = 0.0;

        nav.open_subpage(
            SettingsSectionId::Lyrics,
            &mut scroll_y,
            &mut scroll_target_y,
            &mut scroll_vel_y,
            true,
        );
        assert_eq!(nav.active_subpage(), Some(SettingsSectionId::Lyrics));
        assert!(!nav.is_animating());
        assert!((nav.subpage_trans_spring.value - 1.0).abs() < 1e-4);

        assert!(nav.navigate_root(
            &mut scroll_y,
            &mut scroll_target_y,
            &mut scroll_vel_y,
            true,
        ));
        assert!(nav.is_on_home());
        assert!(!nav.is_animating());
        assert!((scroll_y - 40.0).abs() < 1e-4);
    }

    #[test]
    fn disclosures_default_collapsed_and_toggle_independently() {
        let mut nav = SettingsNavState::new();
        for sec in SettingsDisclosureSection::ALL {
            assert!(!nav.is_disclosure_open(sec), "{sec:?} must default collapsed");
        }
        assert_eq!(nav.disclosures, [false; SettingsDisclosureSection::COUNT]);

        nav.toggle_disclosure(SettingsDisclosureSection::AppearanceAdvanced);
        nav.toggle_disclosure(SettingsDisclosureSection::OnboardingFaq);
        assert!(nav.is_disclosure_open(SettingsDisclosureSection::AppearanceAdvanced));
        assert!(nav.is_disclosure_open(SettingsDisclosureSection::OnboardingFaq));
        assert!(!nav.is_disclosure_open(SettingsDisclosureSection::Diagnostics));
        assert!(!nav.is_disclosure_open(SettingsDisclosureSection::LyricsTypography));

        nav.set_disclosure_open(SettingsDisclosureSection::Diagnostics, true);
        assert!(nav.is_disclosure_open(SettingsDisclosureSection::Diagnostics));
        nav.toggle_disclosure(SettingsDisclosureSection::OnboardingFaq);
        assert!(!nav.is_disclosure_open(SettingsDisclosureSection::OnboardingFaq));
    }
}
