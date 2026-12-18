use super::*;

struct Face {
    collection: Option<IDWriteFontCollection>,
    family: HSTRING,
    private_path: Option<HSTRING>,
}

impl Drop for Face {
    fn drop(&mut self) {
        if let Some(path) = &self.private_path {
            unsafe {
                let _ = RemoveFontResourceExW(path, FR_PRIVATE.0, None);
            }
        }
    }
}

/// Per-file collections disambiguate variants sharing a DirectWrite family name.
#[derive(Default)]
pub(crate) struct LanguageFontSet {
    faces: Vec<Face>,
    by_language: HashMap<String, usize>,
}

impl LanguageFontSet {
    pub(crate) fn load(
        dwrite: &IDWriteFactory,
        profiles: &[LanguageLyricsFont],
    ) -> (Self, Option<String>) {
        let mut fonts = Self::default();
        let mut by_path = HashMap::new();
        let mut error = None;
        for profile in profiles {
            let tag = normalized_tag(&profile.language_tag);
            let path = Path::new(profile.font_path.trim());
            if tag.is_empty() || path.as_os_str().is_empty() || fonts.by_language.contains_key(&tag)
            {
                continue;
            }
            let index = if let Some(&index) = by_path.get(path) {
                index
            } else {
                let (collection, family, _, gdi) =
                    match load_custom_font_into_dwrite(dwrite, path, true) {
                        Ok(face) => face,
                        Err(e) => {
                            error.get_or_insert(e);
                            continue;
                        }
                    };
                let index = fonts.faces.len();
                fonts.faces.push(Face {
                    collection,
                    family: HSTRING::from(family),
                    private_path: gdi.then(|| HSTRING::from(path.as_os_str())),
                });
                by_path.insert(path, index);
                index
            };
            fonts.by_language.insert(tag, index);
        }
        (fonts, error)
    }

    pub(crate) fn apply(
        &self,
        layout: &IDWriteTextLayout,
        text: &str,
        language: Option<&str>,
        spans: &[(u32, u32, String)],
    ) {
        if self.faces.is_empty() {
            return;
        }
        for (start, len, tag) in language_runs(text, language, spans) {
            let mut key = tag.as_str();
            while !key.is_empty() {
                if let Some(index) = self.by_language.get(key) {
                    let face = &self.faces[*index];
                    let range = DWRITE_TEXT_RANGE {
                        startPosition: start,
                        length: len,
                    };
                    unsafe {
                        let _ = layout.SetFontCollection(face.collection.as_ref(), range);
                        let _ = layout.SetFontFamilyName(&face.family, range);
                        let _ = layout.SetLocaleName(&HSTRING::from(tag.as_str()), range);
                    }
                    break;
                }
                key = key.rsplit_once('-').map_or("", |(base, _)| base);
            }
        }
    }
}

fn normalized_tag(tag: &str) -> String {
    tag.trim().replace('_', "-").to_ascii_lowercase()
}

fn is_kana(ch: char) -> bool {
    matches!(ch as u32, 0x3040..=0x30ff | 0x31f0..=0x31ff | 0xff66..=0xff9f | 0x1b000..=0x1b16f)
}

/// Only trust a language hint for a compatible script. Embedded Latin in Japanese
/// songs retains the existing Western font, even when the Japanese face has Latin.
fn language_for(ch: char, hint: &str, has_kana: bool) -> &str {
    let base = hint.split('-').next().unwrap_or_default();
    let detected = match ch as u32 {
        _ if is_kana(ch) => "ja",
        0xac00..=0xd7ff | 0x1100..=0x11ff | 0x3130..=0x318f | 0xa960..=0xa97f => "ko",
        0x4e00..=0x9fff
        | 0x3400..=0x4dbf
        | 0xf900..=0xfaff
        | 0x20000..=0x323af
        | 0x3000..=0x303f
        | 0xff01..=0xff60 => match base {
            "ja" | "ko" | "zh" | "yue" => return hint,
            _ if has_kana => "ja",
            _ => "zh",
        },
        0x0400..=0x052f | 0x2de0..=0x2dff | 0xa640..=0xa69f => {
            if base == "uk" {
                return hint;
            }
            "ru"
        }
        0x0370..=0x03ff | 0x1f00..=0x1fff => "el",
        0x0e00..=0x0e7f => "th",
        0x0590..=0x05ff | 0xfb1d..=0xfb4f => "he",
        0x0600..=0x06ff | 0x0750..=0x077f | 0x0870..=0x08ff | 0xfb50..=0xfdff | 0xfe70..=0xfefc => {
            if base == "fa" {
                return hint;
            }
            "ar"
        }
        0x0900..=0x097f | 0xa8e0..=0xa8ff => "hi",
        0x0980..=0x09ff => "bn",
        0x0b80..=0x0bff => "ta",
        0x10a0..=0x10ff | 0x1c90..=0x1cbf | 0x2d00..=0x2d2f => "ka",
        0x0530..=0x058f => "hy",
        0x0021..=0x007e | 0x00c0..=0x024f | 0x1e00..=0x1eff => match base {
            "en" | "de" | "fr" | "es" | "it" | "pt" | "vi" | "id" => return hint,
            _ => return "",
        },
        _ => return "",
    };
    if base == detected {
        hint
    } else {
        detected
    }
}

fn language_runs(
    text: &str,
    language: Option<&str>,
    spans: &[(u32, u32, String)],
) -> Vec<(u32, u32, String)> {
    let line = normalized_tag(language.unwrap_or_default());
    let has_kana = text.chars().any(is_kana);
    let mut runs: Vec<(u32, u32, String)> = Vec::new();
    let mut span_index = 0usize;
    let mut offset = 0u32;
    let mut active: Option<u32> = None;
    let mut tag = String::new();
    for ch in text.chars() {
        let len = ch.len_utf16() as u32;
        if active.is_some_and(|end| offset >= end) {
            active = None;
        }
        while let Some((start, length, language)) = spans.get(span_index) {
            if *start > offset {
                break;
            }
            let end = start.saturating_add(*length);
            if end > offset {
                active = Some(end);
                tag = normalized_tag(language);
            }
            span_index += 1;
        }
        let hint = if active.is_some() { &tag } else { &line };
        let language = language_for(ch, hint, has_kana);
        let combining = matches!(ch as u32, 0x0300..=0x036f | 0x1ab0..=0x1aff | 0x1dc0..=0x1dff | 0x200c..=0x200d | 0xfe00..=0xfe0f | 0xe0100..=0xe01ef);
        if let Some((_, length, _)) = runs.last_mut().filter(|(start, length, last)| {
            *start + *length == offset && (last == language || combining)
        }) {
            *length += len;
        } else if !language.is_empty() {
            runs.push((offset, len, language.to_owned()));
        }
        offset += len;
    }
    runs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixed_scripts_keep_language_ranges_without_claiming_embedded_latin() {
        assert_eq!(
            language_runs("夜空のSky", Some("ja"), &[]),
            vec![(0, 3, "ja".to_string())]
        );
        assert_eq!(
            language_runs("你好 Hello", Some("zh-Hans"), &[]),
            vec![(0, 2, "zh-hans".to_string())]
        );
        assert_eq!(
            language_runs("Їжа", Some("uk-UA"), &[]),
            vec![(0, 3, "uk-ua".to_string())]
        );
        assert_eq!(
            language_runs("И Hello", Some("ru"), &[]),
            vec![(0, 1, "ru".to_string())]
        );
        assert_eq!(
            language_runs("कला", None, &[]),
            vec![(0, 3, "hi".to_string())]
        );
    }

    #[test]
    fn inline_language_spans_override_parent_only_for_their_utf16_range() {
        assert_eq!(
            language_runs("夜😀青空", Some("ja"), &[(4, 1, "zh-Hant".to_string())]),
            vec![
                (0, 1, "ja".to_string()),
                (3, 1, "ja".to_string()),
                (4, 1, "zh-hant".to_string()),
            ]
        );
    }

    #[test]
    fn base_language_fallback_is_case_insensitive() {
        let style = LyricsFontStyle {
            language_fonts: vec![LanguageLyricsFont {
                language_tag: "ja".to_string(),
                font_path: "C:/fonts/japanese.ttf".to_string(),
                font_family: "Japanese Sans".to_string(),
            }],
            ..Default::default()
        };
        assert_eq!(
            style.language_font("ja-JP").unwrap().font_family,
            "Japanese Sans"
        );
    }
}
