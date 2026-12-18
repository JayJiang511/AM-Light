use super::*;

struct Language {
    tag: &'static str,
    name: &'static str,
    names: [&'static str; 5],
    sample: &'static str,
}

impl Language {
    fn localized_name(&self) -> &'static str {
        self.names[i18n::active_resolved_language() as usize]
    }
}

const LANGUAGES: &[Language] = &[
    Language {
        tag: "ja",
        name: "日本語",
        names: ["日语", "日語", "Japanese", "日本語", "일본어"],
        sample: "夜空の歌",
    },
    Language {
        tag: "ko",
        name: "한국어",
        names: ["韩语", "韓語", "Korean", "韓国語", "한국어"],
        sample: "밤하늘의 노래",
    },
    Language {
        tag: "ru",
        name: "Русский",
        names: ["俄语", "俄語", "Russian", "ロシア語", "러시아어"],
        sample: "Звёздная ночь",
    },
    Language {
        tag: "el",
        name: "Ελληνικά",
        names: ["希腊语", "希臘語", "Greek", "ギリシャ語", "그리스어"],
        sample: "Τραγούδι",
    },
    Language {
        tag: "th",
        name: "ไทย",
        names: ["泰语", "泰語", "Thai", "タイ語", "태국어"],
        sample: "เพลงยามค่ำ",
    },
    Language {
        tag: "ar",
        name: "العربية",
        names: ["阿拉伯语", "阿拉伯語", "Arabic", "アラビア語", "아랍어"],
        sample: "أغنية الليل",
    },
    Language {
        tag: "he",
        name: "עברית",
        names: ["希伯来语", "希伯來語", "Hebrew", "ヘブライ語", "히브리어"],
        sample: "שיר לילה",
    },
    Language {
        tag: "hi",
        name: "हिन्दी",
        names: ["印地语", "印地語", "Hindi", "ヒンディー語", "힌디어"],
        sample: "रात का गीत",
    },
    Language {
        tag: "bn",
        name: "বাংলা",
        names: ["孟加拉语", "孟加拉語", "Bengali", "ベンガル語", "벵골어"],
        sample: "রাতের গান",
    },
    Language {
        tag: "ta",
        name: "தமிழ்",
        names: ["泰米尔语", "坦米爾語", "Tamil", "タミル語", "타밀어"],
        sample: "இரவுப் பாடல்",
    },
    Language {
        tag: "ka",
        name: "ქართული",
        names: [
            "格鲁吉亚语",
            "喬治亞語",
            "Georgian",
            "ジョージア語",
            "조지아어",
        ],
        sample: "ღამის სიმღერა",
    },
    Language {
        tag: "hy",
        name: "Հայերեն",
        names: [
            "亚美尼亚语",
            "亞美尼亞語",
            "Armenian",
            "アルメニア語",
            "아르메니아어",
        ],
        sample: "Գիշերվա երգ",
    },
    Language {
        tag: "fa",
        name: "فارسی",
        names: ["波斯语", "波斯語", "Persian", "ペルシャ語", "페르시아어"],
        sample: "آواز شب",
    },
    Language {
        tag: "uk",
        name: "Українська",
        names: [
            "乌克兰语",
            "烏克蘭語",
            "Ukrainian",
            "ウクライナ語",
            "우크라이나어",
        ],
        sample: "Нічна пісня",
    },
    Language {
        tag: "en",
        name: "English",
        names: ["英语", "英語", "English", "英語", "영어"],
        sample: "Night song",
    },
    Language {
        tag: "de",
        name: "Deutsch",
        names: ["德语", "德語", "German", "ドイツ語", "독일어"],
        sample: "Nachtlied",
    },
    Language {
        tag: "fr",
        name: "Français",
        names: ["法语", "法語", "French", "フランス語", "프랑스어"],
        sample: "Chanson de nuit",
    },
    Language {
        tag: "es",
        name: "Español",
        names: ["西班牙语", "西班牙語", "Spanish", "スペイン語", "스페인어"],
        sample: "Canción de noche",
    },
    Language {
        tag: "it",
        name: "Italiano",
        names: [
            "意大利语",
            "義大利語",
            "Italian",
            "イタリア語",
            "이탈리아어",
        ],
        sample: "Canto di notte",
    },
    Language {
        tag: "pt",
        name: "Português",
        names: [
            "葡萄牙语",
            "葡萄牙語",
            "Portuguese",
            "ポルトガル語",
            "포르투갈어",
        ],
        sample: "Canção da noite",
    },
    Language {
        tag: "vi",
        name: "Tiếng Việt",
        names: ["越南语", "越南語", "Vietnamese", "ベトナム語", "베트남어"],
        sample: "Bài hát đêm",
    },
    Language {
        tag: "id",
        name: "Bahasa Indonesia",
        names: [
            "印尼语",
            "印尼語",
            "Indonesian",
            "インドネシア語",
            "인도네시아어",
        ],
        sample: "Lagu malam",
    },
];

const POPULAR_LANGUAGES: &[&str] = &["ja", "ko", "ru", "el", "th", "ar", "hi", "en"];

fn language_matches(ui: &AppUi) -> impl Iterator<Item = &'static Language> + '_ {
    let query = ui
        .settings_nav
        .lyrics_font_language_query
        .trim()
        .to_lowercase()
        .replace('文', "语");
    let exact_tag = LANGUAGES.iter().any(|language| language.tag == query);
    LANGUAGES.iter().filter(move |language| {
        if query.is_empty() {
            ui.settings_nav.lyrics_font_show_all
                || POPULAR_LANGUAGES.contains(&language.tag)
                || language.tag == ui.settings_nav.lyrics_font_language_tag
                || ui
                    .settings
                    .lyrics_font_style
                    .language_font(language.tag)
                    .is_some()
        } else if exact_tag {
            language.tag == query
        } else {
            language.name.to_lowercase().contains(&query)
                || language
                    .names
                    .iter()
                    .any(|name| name.to_lowercase().contains(&query))
        }
    })
}

fn columns(width: f32) -> usize {
    ((width - 36.0) / 125.0).floor().clamp(2.0, 5.0) as usize
}

impl AppUi {
    pub(super) fn language_font_height(&self, width: f32) -> f32 {
        if !self.settings_nav.lyrics_font_language_picker_open {
            return 104.0;
        }
        let count = language_matches(self).count();
        104.0 + 46.0 + 38.0 * count.max(1).div_ceil(columns(width)) as f32
    }

    pub(super) fn language_picker_focused(&self) -> bool {
        self.route == PageRoute::Settings
            && self.settings_nav.active_subpage == Some(settings_nav::SettingsSectionId::Lyrics)
            && self
                .settings_nav
                .is_disclosure_open(settings_nav::SettingsDisclosureSection::LyricsTypography)
            && self.settings_nav.lyrics_font_language_picker_open
            && self.settings_nav.lyrics_font_language_search_focused
    }

    pub(super) fn language_picker_input(&mut self, ch: char) {
        match ch {
            '\u{1b}' => self.execute_action(UiAction::ToggleLyricsLanguageFontPicker),
            '\r' | '\n' => {
                let choice = language_matches(self).next();
                if let Some(language) = choice {
                    self.execute_action(UiAction::SelectLyricsFontLanguage(language.tag.into()));
                }
            }
            '\u{8}' => {
                self.settings_nav.lyrics_font_language_query.pop();
            }
            _ if !ch.is_control() && self.settings_nav.lyrics_font_language_query.len() < 80 => {
                self.settings_nav.lyrics_font_language_query.push(ch);
            }
            _ => {}
        }
    }

    pub(super) fn draw_language_font_settings(
        &mut self,
        r: &mut D2DRenderer,
        x: f32,
        mut y: f32,
        width: f32,
    ) {
        let language = LANGUAGES
            .iter()
            .find(|item| item.tag == self.settings_nav.lyrics_font_language_tag)
            .unwrap_or(&LANGUAGES[0]);
        let left = x + 18.0;
        let inner = width - 36.0;
        let right = left + inner;
        let open = self.settings_nav.lyrics_font_language_picker_open;
        let options_width = (inner * 0.56).clamp(202.0, 292.0);
        r.draw_text(
            "按语种设置字体",
            RectF::new(left, y, inner - options_width - 8.0, 48.0),
            14.0,
            500,
            Theme::text_primary(),
            TextAlign::Left,
            true,
            false,
        );
        self.draw_ipad_segmented(
            r,
            RectF::new(right - options_width, y + 7.0, options_width, 34.0),
            [
                (
                    LANGUAGES[0].localized_name(),
                    !open && language.tag == "ja",
                    UiAction::SelectLyricsFontLanguage("ja".into()),
                ),
                (
                    LANGUAGES[1].localized_name(),
                    !open && language.tag == "ko",
                    UiAction::SelectLyricsFontLanguage("ko".into()),
                ),
                (
                    "更多语种",
                    open || !matches!(language.tag, "ja" | "ko"),
                    UiAction::ToggleLyricsLanguageFontPicker,
                ),
            ],
            12.0,
            false,
        );
        y += 48.0;
        if open {
            let expanded = self.settings_nav.lyrics_font_show_all
                && self.settings_nav.lyrics_font_language_query.is_empty();
            self.draw_ipad_pill_btn(
                r,
                RectF::new(right - 100.0, y + 4.0, 100.0, 34.0),
                if expanded {
                    "常用语种"
                } else {
                    "全部语种"
                },
                None,
                false,
                Some(UiAction::ToggleAllLyricsLanguages),
            );
            let field = RectF::new(left, y + 4.0, inner - 108.0, 34.0);
            r.fill_rounded_rect(field, 10.0, Theme::control_fill());
            let focused = self.settings_nav.lyrics_font_language_search_focused;
            let border = if focused {
                Theme::accent()
            } else {
                Theme::control_border()
            };
            r.stroke_rounded_rect(field, 10.0, border, 1.2);
            r.draw_icon(
                SfIcon::Search,
                RectF::new(left + 10.0, y + 13.0, 16.0, 16.0),
                Theme::text_secondary(),
            );
            let query = &self.settings_nav.lyrics_font_language_query;
            let text = if query.is_empty() {
                i18n::translate_ui_text("搜索语种").into_owned()
            } else if focused {
                format!("{query}▏")
            } else {
                query.clone()
            };
            r.draw_text(
                &text,
                RectF::new(left + 34.0, y + 4.0, field.w - 46.0, 34.0),
                13.0,
                400,
                if query.is_empty() {
                    Theme::text_secondary()
                } else {
                    Theme::text_primary()
                },
                TextAlign::Left,
                true,
                false,
            );
            self.hit_regions.push(HitRegion {
                rect: field,
                action: UiAction::FocusLyricsLanguageSearch,
            });
            y += 46.0;
            let cols = columns(width);
            let cell = (inner + 6.0) / cols as f32;
            let results: Vec<_> = language_matches(self).collect();
            if results.is_empty() {
                r.draw_text(
                    "没有匹配的语种",
                    RectF::new(left, y, inner, 32.0),
                    13.0,
                    400,
                    Theme::text_secondary(),
                    TextAlign::Center,
                    true,
                    false,
                );
            }
            for (index, item) in results.iter().enumerate() {
                let rect = RectF::new(
                    left + (index % cols) as f32 * cell,
                    y + (index / cols) as f32 * 38.0,
                    cell - 6.0,
                    32.0,
                );
                let configured = self
                    .settings
                    .lyrics_font_style
                    .language_font(item.tag)
                    .is_some();
                let label = if configured {
                    format!("✓ {}", item.localized_name())
                } else {
                    item.localized_name().to_string()
                };
                self.draw_ipad_pill_btn(
                    r,
                    rect,
                    &label,
                    (item.tag == language.tag).then_some(Theme::accent()),
                    false,
                    Some(UiAction::SelectLyricsFontLanguage(item.tag.into())),
                );
            }
            y += 38.0 * results.len().max(1).div_ceil(cols) as f32;
        }
        let profile = self.settings.lyrics_font_style.language_font(language.tag);
        let import_x = if profile.is_some() {
            right - 186.0
        } else {
            right - 96.0
        };
        let text_width = import_x - left - 10.0;
        let family = profile
            .map(|font| font.font_family.as_str())
            .unwrap_or("系统默认");
        let label = format!(
            "{} · {}",
            language.localized_name(),
            i18n::translate_ui_text(family)
        );
        r.draw_text(
            &label,
            RectF::new(left, y, text_width, 19.0),
            12.0,
            500,
            Theme::text_secondary(),
            TextAlign::Left,
            true,
            false,
        );
        let sample = format!("{} · Hello", language.sample);
        let sample_span = [(
            0,
            language.sample.encode_utf16().count() as u32,
            language.tag.to_string(),
        )];
        let preview = RectF::new(left, y + 18.0, text_width, 34.0);
        if preview.bottom() > 0.0 && preview.y < r.logical_height() {
            let size = (text_width / 16.0).clamp(13.0, 18.0) / r.lyrics_font_scale();
            if let Some((layout, height)) = r.create_lyrics_text_layout_localized(
                &sample,
                size,
                700,
                text_width,
                TextAlign::Left,
                self.settings.lyrics_latin_letter_spacing,
                None,
                &sample_span,
            ) {
                r.push_clip(preview);
                r.draw_text_layout_subpixel(
                    &layout,
                    left,
                    preview.y + ((preview.h - height) * 0.5).max(0.0),
                    Theme::text_primary(),
                );
                r.pop_clip();
            }
        }
        let has_font = profile.is_some();
        self.draw_ipad_pill_btn(
            r,
            RectF::new(import_x, y + 10.0, 96.0, 30.0),
            "导入字体...",
            None,
            false,
            Some(UiAction::ImportLyricsLanguageCustomFont(
                language.tag.into(),
            )),
        );
        if has_font {
            self.draw_ipad_pill_btn(
                r,
                RectF::new(right - 82.0, y + 10.0, 82.0, 30.0),
                "恢复默认",
                None,
                false,
                Some(UiAction::ResetLyricsLanguageCustomFont(language.tag.into())),
            );
        }
    }
}
