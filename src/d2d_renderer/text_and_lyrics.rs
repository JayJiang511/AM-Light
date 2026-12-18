use super::*;

impl D2DRenderer {
    /// Renders the user's configured custom background (SolidColor with zero-banding GPU dither,
    /// static/animated WIC bitmap, static/animated Vector SVG with SMIL & CSS `@keyframes`, or
    /// looping video) into `area`. Returns `true` when a custom background was rendered.
    #[cfg(feature = "full-app")]
    pub fn draw_custom_background(
        &mut self,
        area: RectF,
        cfg: &CustomBgConfig,
        reduce_motion: bool,
    ) -> bool {
        let t = self.custom_bg_engine.elapsed_sec();
        self.draw_custom_background_at_time(area, cfg, t, reduce_motion)
    }

    /// Deterministic timestamp variant of `draw_custom_background` for animated SVG / GIF QA tests.
    #[cfg(feature = "full-app")]
    pub fn draw_custom_background_at_time(
        &mut self,
        area: RectF,
        cfg: &CustomBgConfig,
        time_sec: f64,
        reduce_motion: bool,
    ) -> bool {
        if area.w <= 1.0 || area.h <= 1.0 {
            return false;
        }
        let clean = cfg.sanitized();
        match clean.mode {
            CustomBgMode::Default => {
                if self.custom_bg_engine.media_kind() != CustomBgMediaKind::None {
                    self.custom_bg_engine.release_all();
                }
                false
            }
            CustomBgMode::SolidColor => {
                if self.custom_bg_engine.media_kind() != CustomBgMediaKind::None {
                    self.custom_bg_engine.release_all();
                }
                let s = self.dpi_scale.max(1.0);
                let w_px = (area.w * s).ceil().clamp(2.0, 4096.0) as u32;
                let h_px = (area.h * s).ceil().clamp(2.0, 4096.0) as u32;
                if clean.solid_gradient_enabled {
                    // Apply user's `dim` slider smoothly in FP32 to all 2 or 3 gradient stops,
                    // then evaluate the angled linear gradient in HLSL Mode 3 with IGN TPDF dither!
                    let dim_veil = Color::rgb(10, 10, 14);
                    let start_c = clean.solid_color().lerp(dim_veil, clean.dim);
                    let end_c = clean.solid_gradient_end_color().lerp(dim_veil, clean.dim);
                    let mid_opt = clean
                        .solid_gradient_mid_color()
                        .map(|m| m.lerp(dim_veil, clean.dim));
                    let angle_rad = clean.solid_gradient_angle_deg.to_radians();
                    let (sin_a, cos_a) = angle_rad.sin_cos();
                    let mut orb_col = [Color::rgba(0, 0, 0, 0.0); 4];
                    if let Some(mc) = mid_opt {
                        orb_col[0] = mc.with_alpha(1.0);
                    }
                    let params = DitherAmbientParams {
                        width_px: w_px,
                        height_px: h_px,
                        mode: 3,
                        dpr: s,
                        base_top: start_c,
                        base_bot: end_c,
                        orb_pos_rad: [[0.0; 4]; 4],
                        orb_col,
                        top_sheen_h_px: 0.0,
                        top_sheen_alpha: 0.0,
                        dither_amp_lsb: 1.20,
                        global_alpha: 1.0,
                        origin_geom_px: [0.0; 4],
                        expand_params: [cos_a, sin_a, 0.0, 0.0],
                    };
                    if !self.draw_dithered_surface_to_rect(
                        DitherSurfaceSlot::SolidCustomBg,
                        area,
                        params,
                    ) {
                        let span = (cos_a.abs() + sin_a.abs()).max(1e-4);
                        let dx = (area.w * 0.5) * (cos_a / span);
                        let dy = (area.h * 0.5) * (sin_a / span);
                        self.fill_linear_gradient_rect(
                            area,
                            0.0,
                            area.center_x() - dx,
                            area.center_y() - dy,
                            area.center_x() + dx,
                            area.center_y() + dy,
                            start_c,
                            end_c,
                        );
                    }
                } else {
                    // Apply user's `dim` slider smoothly in FP32 so even vivid jewel swatches preserve
                    // WCAG AA foreground legibility with zero 8-bit banding!
                    let base = clean.solid_color().lerp(Color::rgb(10, 10, 14), clean.dim);
                    // Subtle zero-banding vertical atmospheric depth polish (+/- 3%) + IGN TPDF dither
                    let top_c = base.lerp(Color::rgb(255, 255, 255), 0.025);
                    let bot_c = base.lerp(Color::rgb(0, 0, 0), 0.06);
                    let params = DitherAmbientParams {
                        width_px: w_px,
                        height_px: h_px,
                        mode: 0,
                        dpr: s,
                        base_top: top_c,
                        base_bot: bot_c,
                        orb_pos_rad: [[0.0; 4]; 4],
                        orb_col: [Color::rgba(0, 0, 0, 0.0); 4],
                        top_sheen_h_px: 0.0,
                        top_sheen_alpha: 0.0,
                        dither_amp_lsb: 1.15,
                        global_alpha: 1.0,
                        origin_geom_px: [0.0; 4],
                        expand_params: [0.0; 4],
                    };
                    // Dedicated slot: never collides with `draw_album_expand_color_backdrop`'s
                    // `AmbientExpand` cache (which would thrash the cached dithered surface per frame).
                    if !self.draw_dithered_surface_to_rect(
                        DitherSurfaceSlot::SolidCustomBg,
                        area,
                        params,
                    ) {
                        self.fill_rect(area, base);
                    }
                }
                true
            }
            CustomBgMode::CustomMedia => {
                if clean.media_path.is_empty() {
                    return false;
                }
                let Some(active_tgt) = self.active_draw_target().cloned() else {
                    return false;
                };
                let need_blur = clean.blur_dip > 0.25;
                if need_blur {
                    self.suspend_dirty_clip();
                    self.custom_bg_engine.prepare_blur_if_needed(
                        area,
                        &clean,
                        time_sec,
                        reduce_motion,
                        self.dpi_scale,
                        &active_tgt,
                        &self.wic,
                        &self.d2d_factory,
                        &self.dc,
                        &self.solid_brush,
                        &self.round_stroke,
                    );
                    self.resume_dirty_clip();
                }
                self.custom_bg_engine.draw_media(
                    area,
                    &clean,
                    time_sec,
                    reduce_motion,
                    self.dpi_scale,
                    &active_tgt,
                    &self.wic,
                    &self.d2d_factory,
                    &self.dc,
                    &self.solid_brush,
                    &self.round_stroke,
                )
            }
        }
    }

    /// Returns `true` when the active custom background requires live animation frames
    /// (animated SVG, GIF, animated WebP, or looping video) and `!reduce_motion`.
    #[cfg(feature = "full-app")]
    pub fn has_active_custom_bg_animation(
        &self,
        cfg: &CustomBgConfig,
        reduce_motion: bool,
    ) -> bool {
        self.custom_bg_engine.has_active_animation(cfg, reduce_motion)
    }

    /// Returns the detected media kind of the currently loaded custom background asset.
    #[cfg(feature = "full-app")]
    #[inline]
    pub fn loaded_custom_bg_media_kind(&self) -> CustomBgMediaKind {
        self.custom_bg_engine.media_kind()
    }

    /// Releases custom background GPU bitmaps, blur scratch surfaces, and background video workers.
    #[cfg(feature = "full-app")]
    pub fn release_custom_bg_resources(&mut self) {
        self.custom_bg_engine.release_all();
    }

    // ========================================================================
    // Typography & Exact DirectWrite Layout / Syllable Hit-Testing
    // ========================================================================

    /// Validates the bundled OFL Inter Variable TTF magic header (`00 01 00 00`) and non-empty payload.
    pub fn verify_inter_font_bundle() -> bool {
        INTER_FONT_BYTES.len() > 100_000 && INTER_FONT_BYTES.starts_with(&[0x00, 0x01, 0x00, 0x00])
    }

    /// Returns `true` when the bundled OFL Inter Variable font was registered in-memory with DirectWrite.
    pub fn has_bundled_inter_font(&self) -> bool {
        self.bundled_inter_loaded
    }

    /// Active primary UI font family (`"Inter Variable Text"` when bundled Inter loaded, else `"Segoe UI Variable Display"`).
    pub fn active_ui_font_family(&self) -> &str {
        &self.bundled_inter_family
    }

    /// Font family used by `draw_mono_text` (`mono: true`) — uses Inter with OpenType `tnum=1` + `zero=0`
    /// tabular unslashed figures (NEVER `"Consolas"`!).
    pub fn mono_font_family(&self) -> &str {
        &self.bundled_inter_family
    }

    /// Verifies that DirectWrite creates Inter-backed `IDWriteTextFormat` instances across all
    /// standard UI weights (`400`, `500`, `600`, `700`) for both regular and `mono` text paths.
    pub fn verify_inter_formats_all_weights(&mut self) -> bool {
        if !self.bundled_inter_loaded {
            return false;
        }
        for weight in [400u16, 500, 600, 700] {
            for mono in [false, true] {
                let Some((fmt, _)) =
                    self.get_or_create_format(14.0, weight, TextAlign::Left, true, false, mono)
                else {
                    return false;
                };
                unsafe {
                    let len = fmt.GetFontFamilyNameLength();
                    if len == 0 {
                        return false;
                    }
                    let mut buf = vec![0u16; (len as usize) + 1];
                    if fmt.GetFontFamilyName(&mut buf).is_err() {
                        return false;
                    }
                    let fam = String::from_utf16_lossy(&buf[..(len as usize)]);
                    if !fam.contains("Inter") {
                        return false;
                    }
                }
            }
        }
        true
    }

    /// Active resolved CJK fallback font chain for lyrics (empty only if no preferred system CJK fonts exist).
    pub fn lyrics_cjk_fallback_chain(&self) -> &[String] {
        &self.lyrics_cjk_fallback_chain
    }

    pub(in crate::d2d_renderer) fn get_or_create_format(
        &mut self,
        size: f32,
        weight: u16,
        align: TextAlign,
        vcenter: bool,
        wrap: bool,
        mono: bool,
    ) -> Option<(IDWriteTextFormat, IDWriteInlineObject)> {
        self.get_or_create_format_ex(size, weight, align, vcenter, wrap, mono, false)
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::d2d_renderer) fn get_or_create_format_ex(
        &mut self,
        size: f32,
        weight: u16,
        align: TextAlign,
        vcenter: bool,
        wrap: bool,
        mono: bool,
        lyrics_cjk: bool,
    ) -> Option<(IDWriteTextFormat, IDWriteInlineObject)> {
        self.get_or_create_format_full(size, weight, false, align, vcenter, wrap, mono, lyrics_cjk)
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::d2d_renderer) fn get_or_create_format_full(
        &mut self,
        size: f32,
        weight: u16,
        italic: bool,
        align: TextAlign,
        vcenter: bool,
        wrap: bool,
        mono: bool,
        lyrics_cjk: bool,
    ) -> Option<(IDWriteTextFormat, IDWriteInlineObject)> {
        let eff_italic = lyrics_cjk && italic;
        let custom_font_rev = if lyrics_cjk {
            self.lyrics_custom_font_rev
        } else {
            0
        };
        let key = FontKey {
            size_tenths: (size * 10.0).round().clamp(60.0, 1600.0) as u16,
            weight,
            italic: eff_italic,
            align,
            vcenter,
            wrap,
            mono,
            lyrics_cjk,
            custom_font_rev,
        };
        if let (Some(fmt), Some(ell)) = (self.font_cache.get(&key), self.ellipsis_cache.get(&key)) {
            return Some((fmt.clone(), ell.clone()));
        }

        unsafe {
            let locale = HSTRING::from("zh-CN");
            let dwrite_style = if eff_italic {
                DWRITE_FONT_STYLE_ITALIC
            } else {
                DWRITE_FONT_STYLE_NORMAL
            };

            let custom_try = if lyrics_cjk {
                if !self.lyrics_font_style.lyrics_custom_font_family.is_empty()
                    && (self.lyrics_custom_font_collection.is_some()
                        || self.lyrics_gdi_private_font_path.is_some())
                {
                    let custom_fam = HSTRING::from(
                        self.lyrics_font_style.lyrics_custom_font_family.as_str(),
                    );
                    self.dwrite
                        .CreateTextFormat(
                            &custom_fam,
                            self.lyrics_custom_font_collection.as_ref(),
                            DWRITE_FONT_WEIGHT(weight as i32),
                            dwrite_style,
                            DWRITE_FONT_STRETCH_NORMAL,
                            size,
                            &locale,
                        )
                        .ok()
                } else if self.lyrics_custom_font_collection.is_none()
                    && self.lyrics_latin_gdi_private_font_path.is_some()
                    && !self
                        .lyrics_font_style
                        .lyrics_latin_custom_font_family
                        .is_empty()
                {
                    let latin_fam = HSTRING::from(
                        self.lyrics_font_style
                            .lyrics_latin_custom_font_family
                            .as_str(),
                    );
                    self.dwrite
                        .CreateTextFormat(
                            &latin_fam,
                            None,
                            DWRITE_FONT_WEIGHT(weight as i32),
                            dwrite_style,
                            DWRITE_FONT_STRETCH_NORMAL,
                            size,
                            &locale,
                        )
                        .ok()
                } else {
                    None
                }
            } else {
                None
            };

            // Both regular UI text and `mono: true` timestamps use bundled OFL Inter (with OpenType
            // `tnum=1` + `zero=0` applied on `IDWriteTextLayout` for `mono: true`), NEVER `"Consolas"`!
            let fmt = if let Some(cf) = custom_try {
                cf
            } else {
                let primary_family = HSTRING::from(self.bundled_inter_family.as_str());
                let font_coll = self
                    .lyrics_custom_font_collection
                    .as_ref()
                    .or(self.custom_font_collection.as_ref());
                self.dwrite
                    .CreateTextFormat(
                        &primary_family,
                        font_coll,
                        DWRITE_FONT_WEIGHT(weight as i32),
                        dwrite_style,
                        DWRITE_FONT_STRETCH_NORMAL,
                        size,
                        &locale,
                    )
                    .or_else(|_| {
                        let fb1 = HSTRING::from("Segoe UI Variable Display");
                        self.dwrite.CreateTextFormat(
                            &fb1,
                            None,
                            DWRITE_FONT_WEIGHT(weight as i32),
                            dwrite_style,
                            DWRITE_FONT_STRETCH_NORMAL,
                            size,
                            &locale,
                        )
                    })
                    .or_else(|_| {
                        let fb2 = HSTRING::from("Microsoft YaHei UI");
                        self.dwrite.CreateTextFormat(
                            &fb2,
                            None,
                            DWRITE_FONT_WEIGHT(weight as i32),
                            dwrite_style,
                            DWRITE_FONT_STRETCH_NORMAL,
                            size,
                            &locale,
                        )
                    })
                    .ok()?
            };

            // Guarantee seamless Windows CJK / Emoji fallback alongside our merged Inter or
            // imported custom font collection. For synced lyrics (`lyrics_cjk == true`), bind the
            // prioritized clean CJK sans-serif fallback chain so Latin-only custom fonts NEVER
            // render CJK as tofu boxes!
            let fallback_opt = if lyrics_cjk {
                self.lyrics_font_fallback
                    .as_ref()
                    .or(self.system_font_fallback.as_ref())
            } else {
                self.system_font_fallback.as_ref()
            };
            if let Some(fb) = fallback_opt {
                if let Ok(fmt1) = fmt.cast::<IDWriteTextFormat1>() {
                    let _ = fmt1.SetFontFallback(fb);
                }
            }
            // Enable automatic optical sizing (`opsz` 14..32) on Inter Variable across UI labels & large titles
            if let Ok(fmt3) = fmt.cast::<IDWriteTextFormat3>() {
                let _ = fmt3.SetAutomaticFontAxes(DWRITE_AUTOMATIC_FONT_AXES_OPTICAL_SIZE);
            }

            let _ = fmt.SetTextAlignment(match align {
                TextAlign::Left => DWRITE_TEXT_ALIGNMENT_LEADING,
                TextAlign::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
                TextAlign::Right => DWRITE_TEXT_ALIGNMENT_TRAILING,
            });
            let _ = fmt.SetParagraphAlignment(if vcenter {
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER
            } else {
                DWRITE_PARAGRAPH_ALIGNMENT_NEAR
            });
            let _ = fmt.SetWordWrapping(if wrap {
                DWRITE_WORD_WRAPPING_WRAP
            } else {
                DWRITE_WORD_WRAPPING_NO_WRAP
            });

            let ell = self.dwrite.CreateEllipsisTrimmingSign(&fmt).ok()?;
            if !wrap {
                let trim = DWRITE_TRIMMING {
                    granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                    delimiter: 0,
                    delimiterCount: 0,
                };
                let _ = fmt.SetTrimming(&trim, &ell);
            }

            self.font_cache.insert(key.clone(), fmt.clone());
            self.ellipsis_cache.insert(key, ell.clone());
            Some((fmt, ell))
        }
    }

    pub fn draw_text(
        &mut self,
        text: &str,
        rect: RectF,
        size: f32,
        weight: u16,
        color: Color,
        align: TextAlign,
        vcenter: bool,
        wrap: bool,
    ) {
        self.draw_text_ex(text, rect, size, weight, color, align, vcenter, wrap, false);
    }

    /// Draws user-authored text verbatim without running `i18n::translate_ui_text`.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_text_raw(
        &mut self,
        text: &str,
        rect: RectF,
        size: f32,
        weight: u16,
        color: Color,
        align: TextAlign,
        vcenter: bool,
        wrap: bool,
    ) {
        self.draw_text_ex_inner(
            text, rect, size, weight, color, align, vcenter, wrap, false, false, false,
        );
    }

    /// Returns `true` ONLY for truly ticking numeric readouts (`-mm:ss` countdown timers and live
    /// telemetry readouts like `143.8 FPS`, `-12.4 dB`, `6.9 ms`, `-14.2 LUFS`) so static track
    /// durations (`"3:42"`), row indices (`"1"`), sample rates (`"44.1 kHz"`), and sync offsets
    /// (`"0.0s"`) remain cached in `text_layout_cache`!
    #[inline]
    pub fn is_volatile_telemetry_mono_text(text: &str) -> bool {
        let trimmed = text.trim();
        if trimmed.is_empty() || trimmed.len() > 28 {
            return false;
        }
        let bytes = trimmed.as_bytes();
        // Remaining-time countdown readouts: "-03:45", "-1:02:03"
        if bytes[0] == b'-'
            && bytes.len() >= 4
            && bytes.contains(&b':')
            && bytes[1..].iter().all(|b| b.is_ascii_digit() || *b == b':')
        {
            return true;
        }
        // Live numeric telemetry units (FPS / dB / dBFS / LUFS / LKFS / ms)
        if bytes.iter().any(|b| b.is_ascii_digit()) {
            let is_live_unit = trimmed.ends_with("dB")
                || trimmed.ends_with("dBFS")
                || trimmed.ends_with("LUFS")
                || trimmed.ends_with("LKFS")
                || trimmed.ends_with("FPS")
                || trimmed.ends_with("fps")
                || trimmed.ends_with("ms")
                || trimmed.ends_with("MS");
            if is_live_unit {
                return true;
            }
        }
        false
    }

    pub fn draw_mono_text(
        &mut self,
        text: &str,
        rect: RectF,
        size: f32,
        weight: u16,
        color: Color,
        align: TextAlign,
        vcenter: bool,
    ) {
        self.draw_text_ex(text, rect, size, weight, color, align, vcenter, false, true);
    }

    /// Explicit cache-bypassing monospace draw for ticking playback timers (`01:23`, `-03:45`) and
    /// live numeric meters so they never allocate or evict entries in `text_layout_cache`.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_mono_text_volatile(
        &mut self,
        text: &str,
        rect: RectF,
        size: f32,
        weight: u16,
        color: Color,
        align: TextAlign,
        vcenter: bool,
    ) {
        self.draw_text_ex_inner(
            text, rect, size, weight, color, align, vcenter, false, true, true, true,
        );
    }

    pub fn draw_text_ex(
        &mut self,
        text: &str,
        rect: RectF,
        size: f32,
        weight: u16,
        color: Color,
        align: TextAlign,
        vcenter: bool,
        wrap: bool,
        mono: bool,
    ) {
        let bypass_cache = mono && Self::is_volatile_telemetry_mono_text(text);
        self.draw_text_ex_inner(
            text,
            rect,
            size,
            weight,
            color,
            align,
            vcenter,
            wrap,
            mono,
            bypass_cache,
            true,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::d2d_renderer) fn draw_text_ex_inner(
        &mut self,
        text: &str,
        rect: RectF,
        size: f32,
        weight: u16,
        color: Color,
        align: TextAlign,
        vcenter: bool,
        wrap: bool,
        mono: bool,
        bypass_cache: bool,
        translate: bool,
    ) {
        if text.is_empty() || rect.w <= 1.0 || rect.h <= 1.0 || color.a <= 0.001 {
            return;
        }
        let translated;
        let text = if translate {
            translated = crate::i18n::translate_ui_text(text);
            translated.as_ref()
        } else {
            text
        };
        let size_tenths = (size * 10.0).round().clamp(60.0, 1200.0) as u16;
        let w_q = (rect.w * 2.0).round().clamp(2.0, 16_000.0) as u32;
        let h_q = (rect.h * 2.0).round().clamp(2.0, 8_000.0) as u32;

        // Fast 64-bit FNV-1a key over text + typography + quantized layout box
        let mut h64: u64 = 0xcbf2_9ce4_8422_2325;
        if !bypass_cache {
            for &b in text.as_bytes() {
                h64 ^= b as u64;
                h64 = h64.wrapping_mul(0x0100_0000_01b3);
            }
            let meta_bits: u64 = ((size_tenths as u64) << 48)
                | ((weight as u64) << 32)
                | ((w_q as u64 & 0xFFFF) << 16)
                | (h_q as u64 & 0x0FFF)
                | ((align as u64) << 12)
                | ((vcenter as u64) << 14)
                | ((wrap as u64) << 15)
                | ((mono as u64) << 63);
            h64 ^= meta_bits;
            h64 = h64.wrapping_mul(0x0100_0000_01b3);
        }

        let on_live_glass = color.a > 0.45
            && (color.r + color.g + color.b) > 1.75
            && self.is_point_on_live_glass(rect.center_x(), rect.center_y());

        if !bypass_cache {
            if let Some(cached_layout) = self.text_layout_cache.get_touch(&h64).cloned() {
                unsafe {
                    if on_live_glass {
                        let sh_brush = self.brush(Color::rgba(0, 0, 0, 0.42 * color.a));
                        self.dc.DrawTextLayout(
                            pt2(rect.x, rect.y + 1.0),
                            &cached_layout,
                            sh_brush,
                            D2D1_DRAW_TEXT_OPTIONS_CLIP | D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
                        );
                    }
                    let brush = self.brush(color);
                    self.dc.DrawTextLayout(
                        pt2(rect.x, rect.y),
                        &cached_layout,
                        brush,
                        D2D1_DRAW_TEXT_OPTIONS_CLIP | D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
                    );
                }
                return;
            }
        }

        let Some((fmt, _)) = self.get_or_create_format(size, weight, align, vcenter, wrap, mono)
        else {
            return;
        };
        let utf16: Vec<u16> = text.encode_utf16().collect();
        unsafe {
            if let Ok(layout) =
                self.dwrite
                    .CreateTextLayout(&utf16, &fmt, (w_q as f32) * 0.5, (h_q as f32) * 0.5)
            {
                if mono {
                    if let Some(ref typo) = self.mono_typography {
                        let _ = layout.SetTypography(
                            typo,
                            DWRITE_TEXT_RANGE {
                                startPosition: 0,
                                length: utf16.len() as u32,
                            },
                        );
                    }
                }
                if on_live_glass {
                    let sh_brush = self.brush(Color::rgba(0, 0, 0, 0.42 * color.a));
                    self.dc.DrawTextLayout(
                        pt2(rect.x, rect.y + 1.0),
                        &layout,
                        sh_brush,
                        D2D1_DRAW_TEXT_OPTIONS_CLIP | D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
                    );
                }
                let brush = self.brush(color);
                self.dc.DrawTextLayout(
                    pt2(rect.x, rect.y),
                    &layout,
                    brush,
                    D2D1_DRAW_TEXT_OPTIONS_CLIP | D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
                );
                if !bypass_cache {
                    let max_layouts = if self.aggressive_memory_release { 320 } else { 1024 };
                    self.text_layout_cache.insert(h64, layout, max_layouts);
                }
            } else {
                let brush = self.brush(color);
                self.dc.DrawText(
                    &utf16,
                    &fmt,
                    &to_d2d_rect(rect),
                    brush,
                    D2D1_DRAW_TEXT_OPTIONS_CLIP | D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
                    Default::default(),
                );
            }
        }
    }

    /// Computes exact DirectWrite sub-pixel X positions (in DIPs) for every UTF-8 char boundary
    /// (`0..=text.len()`) of a single-line text string, preserving trailing whitespace width.
    pub fn compute_single_line_char_xs(
        &mut self,
        text: &str,
        size: f32,
        weight: u16,
    ) -> Vec<(usize, f32)> {
        if text.is_empty() {
            return vec![(0, 0.0)];
        }
        let Some((fmt, _)) = self.get_or_create_format(size, weight, TextAlign::Left, true, false, false)
        else {
            let mut out = Vec::new();
            let mut x = 0.0f32;
            for (b_idx, ch) in text.char_indices() {
                out.push((b_idx, x));
                x += if ch.is_ascii() { size * 0.56 } else { size };
            }
            out.push((text.len(), x));
            return out;
        };
        let utf16: Vec<u16> = text.encode_utf16().collect();
        unsafe {
            let Ok(layout) = self.dwrite.CreateTextLayout(&utf16, &fmt, 16_000.0, 64.0) else {
                return vec![(0, 0.0), (text.len(), (text.chars().count() as f32) * size * 0.7)];
            };
            let mut out = Vec::with_capacity(text.chars().count() + 1);
            let mut u16_pos = 0u32;
            for (b_idx, ch) in text.char_indices() {
                let mut px = 0.0f32;
                let mut py = 0.0f32;
                let mut htm = DWRITE_HIT_TEST_METRICS::default();
                let _ = layout.HitTestTextPosition(u16_pos, false, &mut px, &mut py, &mut htm);
                out.push((b_idx, px.max(0.0)));
                u16_pos += ch.len_utf16() as u32;
            }
            let mut metrics = DWRITE_TEXT_METRICS::default();
            let end_x = if layout.GetMetrics(&mut metrics).is_ok() {
                metrics.widthIncludingTrailingWhitespace.max(0.0)
            } else {
                out.last().map(|&(_, x)| x + size * 0.6).unwrap_or(0.0)
            };
            out.push((text.len(), end_x));
            out
        }
    }

    pub(in crate::d2d_renderer) fn get_or_create_marquee_layout(
        &mut self,
        text: &str,
        size: f32,
        weight: u16,
        vcenter: bool,
        box_h: f32,
    ) -> Option<(IDWriteTextLayout, f32)> {
        if text.is_empty() {
            return None;
        }
        let size_tenths = (size * 10.0).round().clamp(60.0, 1200.0) as u16;
        let h_q = (box_h.max(8.0) * 2.0).round().clamp(16.0, 8000.0) as u32;
        let mut h64: u64 = 0xcbf2_9ce4_8422_2325;
        for &b in text.as_bytes() {
            h64 ^= b as u64;
            h64 = h64.wrapping_mul(0x0100_0000_01b3);
        }
        let meta: u64 = ((size_tenths as u64) << 48)
            | ((weight as u64) << 32)
            | ((h_q as u64) << 1)
            | (vcenter as u64);
        h64 ^= meta;
        h64 = h64.wrapping_mul(0x0100_0000_01b3);

        if let Some(hit) = self.marquee_layout_cache.get_touch(&h64) {
            return Some(hit.clone());
        }

        let (fmt, _) =
            self.get_or_create_format(size, weight, TextAlign::Left, vcenter, false, false)?;
        let utf16: Vec<u16> = text.encode_utf16().collect();
        unsafe {
            // Wide maxWidth prevents ellipsis trimming so we capture the full untruncated width!
            let layout = self
                .dwrite
                .CreateTextLayout(&utf16, &fmt, 16_384.0, (h_q as f32) * 0.5)
                .ok()?;
            let mut metrics = DWRITE_TEXT_METRICS::default();
            let text_w = if layout.GetMetrics(&mut metrics).is_ok() {
                metrics.widthIncludingTrailingWhitespace.max(metrics.width).max(0.0)
            } else {
                0.0
            };
            let entry = (layout, text_w);
            self.marquee_layout_cache.insert(h64, entry.clone(), 32);
            Some(entry)
        }
    }

    /// Measures exact untruncated DirectWrite single-line text width (in DIPs) using a lightweight
    /// 512-slot numeric-only LRU cache (zero COM objects retained, never evicts active marquees!).
    pub fn measure_single_line_text_width(
        &mut self,
        text: &str,
        size: f32,
        weight: u16,
    ) -> f32 {
        if text.is_empty() {
            return 0.0;
        }
        let size_tenths = (size * 10.0).round().clamp(60.0, 1200.0) as u16;
        let mut h64: u64 = 0xcbf2_9ce4_8422_2325;
        for &b in text.as_bytes() {
            h64 ^= b as u64;
            h64 = h64.wrapping_mul(0x0100_0000_01b3);
        }
        let meta: u64 = ((size_tenths as u64) << 48) | ((weight as u64) << 32) | (text.len() as u64);
        h64 ^= meta;
        h64 = h64.wrapping_mul(0x0100_0000_01b3);

        if let Some(&cached_w) = self.text_width_cache.get_touch(&h64) {
            return cached_w;
        }
        let Some((fmt, _)) =
            self.get_or_create_format(size, weight, TextAlign::Left, true, false, false)
        else {
            return 0.0;
        };
        let utf16: Vec<u16> = text.encode_utf16().collect();
        let text_w = unsafe {
            let Ok(layout) = self
                .dwrite
                .CreateTextLayout(&utf16, &fmt, 16_384.0, (size + 12.0).max(20.0))
            else {
                return 0.0;
            };
            let mut metrics = DWRITE_TEXT_METRICS::default();
            if layout.GetMetrics(&mut metrics).is_ok() {
                metrics
                    .widthIncludingTrailingWhitespace
                    .max(metrics.width)
                    .max(0.0)
            } else {
                0.0
            }
        };
        self.text_width_cache.insert(h64, text_w, 512);
        text_w
    }

    /// Measures the exact DirectWrite height (in DIPs) of `text` word-wrapped to `max_w`, using the
    /// same text format `draw_text(.., vcenter = false, wrap = true)` lays out with, so a draw rect
    /// of this height never clips or overlaps the following content.
    pub fn measure_wrapped_text_height(
        &mut self,
        text: &str,
        max_w: f32,
        size: f32,
        weight: u16,
    ) -> f32 {
        self.measure_wrapped_text_height_inner(text, max_w, size, weight, true)
    }

    /// Measures word-wrapped height of user-authored text without running `i18n::translate_ui_text`.
    pub fn measure_wrapped_text_height_raw(
        &mut self,
        text: &str,
        max_w: f32,
        size: f32,
        weight: u16,
    ) -> f32 {
        self.measure_wrapped_text_height_inner(text, max_w, size, weight, false)
    }

    fn measure_wrapped_text_height_inner(
        &mut self,
        text: &str,
        max_w: f32,
        size: f32,
        weight: u16,
        translate: bool,
    ) -> f32 {
        if text.is_empty() || max_w <= 1.0 {
            return 0.0;
        }
        let translated;
        let text = if translate {
            translated = crate::i18n::translate_ui_text(text);
            translated.as_ref()
        } else {
            text
        };
        let size_tenths = (size * 10.0).round().clamp(60.0, 1200.0) as u16;
        let w_q = (max_w * 2.0).round().clamp(2.0, 32_000.0) as u64;
        let mut h64: u64 = 0x84222325_cbf29ce4;
        for &b in text.as_bytes() {
            h64 ^= b as u64;
            h64 = h64.wrapping_mul(0x0100_0000_01b3);
        }
        let meta: u64 =
            ((size_tenths as u64) << 48) | ((weight as u64) << 32) | (w_q << 1) | 1;
        h64 ^= meta;
        h64 = h64.wrapping_mul(0x0100_0000_01b3);
        if let Some(&cached_h) = self.text_width_cache.get_touch(&h64) {
            return cached_h;
        }
        let Some((fmt, _)) =
            self.get_or_create_format(size, weight, TextAlign::Left, false, true, false)
        else {
            return 0.0;
        };
        let utf16: Vec<u16> = text.encode_utf16().collect();
        let text_h = unsafe {
            let Ok(layout) = self.dwrite.CreateTextLayout(&utf16, &fmt, max_w, 100_000.0) else {
                return 0.0;
            };
            let mut metrics = DWRITE_TEXT_METRICS::default();
            if layout.GetMetrics(&mut metrics).is_ok() {
                metrics.height.max(0.0)
            } else {
                0.0
            }
        };
        self.text_width_cache.insert(h64, text_h, 512);
        text_h
    }

    /// Renders a single-line track title inside `rect` with seamless right-to-left marquee scrolling
    /// and smooth horizontal edge alpha gradient (`ID2D1Layer` + linear-gradient `opacityBrush`)
    /// whenever the measured DirectWrite width overflows `rect.w`.
    ///
    /// - When the text fits inside `rect.w`: draws normally with zero layer/mask overhead, returns `false`.
    /// - When overflowing: scrolls smoothly right-to-left (`30 DIP/s`, `44 DIP` gap) and rests at
    ///   `offset == 0.0` for `3.0s` after every full revolution.
    /// - Returns `true` ONLY while actively scrolling (returns `false` when fitting, `reduce_motion`,
    ///   or resting during the 3-second pause).
    #[allow(clippy::too_many_arguments)]
    pub fn draw_marquee_text(
        &mut self,
        text: &str,
        rect: RectF,
        size: f32,
        weight: u16,
        color: Color,
        vcenter: bool,
        elapsed_sec: f32,
        reduce_motion: bool,
    ) -> bool {
        if text.is_empty() || rect.w <= 2.0 || rect.h <= 2.0 || color.a <= 0.001 {
            return false;
        }
        let Some((layout, text_w)) =
            self.get_or_create_marquee_layout(text, size, weight, vcenter, rect.h)
        else {
            return false;
        };

        let on_live_glass = color.a > 0.45
            && (color.r + color.g + color.b) > 1.75
            && self.is_point_on_live_glass(rect.center_x(), rect.center_y());

        // Static fast-path when title fits comfortably inside `rect.w` (no scroll, no edge fade)
        if text_w <= rect.w + 0.5 {
            self.push_clip(rect);
            unsafe {
                if on_live_glass {
                    let sh_brush = self.brush(Color::rgba(0, 0, 0, 0.42 * color.a));
                    self.dc.DrawTextLayout(
                        pt2(rect.x, rect.y + 1.0),
                        &layout,
                        sh_brush,
                        D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
                    );
                }
                let brush = self.brush(color);
                self.dc.DrawTextLayout(
                    pt2(rect.x, rect.y),
                    &layout,
                    brush,
                    D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
                );
            }
            self.pop_clip();
            return false;
        }

        let (offset, is_scrolling) = if reduce_motion {
            (0.0, false)
        } else {
            eval_marquee_scroll(
                elapsed_sec,
                text_w,
                rect.w,
                MARQUEE_DEFAULT_SPEED_DIP_S,
                MARQUEE_DEFAULT_GAP_DIP,
                MARQUEE_DEFAULT_PAUSE_SEC,
            )
        };
        let (left_fade, right_fade) = eval_marquee_edge_fades(
            offset,
            text_w,
            rect.w,
            MARQUEE_DEFAULT_GAP_DIP,
            MARQUEE_EDGE_FADE_DIP,
        );

        let color_key: u32 = ((color.r.clamp(0.0, 1.0) * 255.0).round() as u32)
            | (((color.g.clamp(0.0, 1.0) * 255.0).round() as u32) << 8)
            | (((color.b.clamp(0.0, 1.0) * 255.0).round() as u32) << 16)
            | (((color.a.clamp(0.0, 1.0) * 255.0).round() as u32) << 24);
        let mask_key = (
            (rect.x * 2.0).round() as i32,
            (rect.y * 2.0).round() as i32,
            (rect.w * 2.0).round() as i32,
            (left_fade * 2.0).round() as i32,
            (right_fade * 2.0).round() as i32,
            color_key,
            on_live_glass,
        );

        // Zero-`PushLayer` horizontal edge-fade marquee: hardware axis-aligned clip + cached
        // foreground horizontal linear-gradient brush (0 offscreen GPU layer allocs per frame!).
        let loop_span = text_w + MARQUEE_DEFAULT_GAP_DIP;
        let x1 = rect.x - offset;
        let x2 = x1 + loop_span;
        let opts = D2D1_DRAW_TEXT_OPTIONS_NO_SNAP | D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT;
        self.push_clip(rect);
        unsafe {
            if self.marquee_mask_key != Some(mask_key)
                || self.marquee_mask_brush.is_none()
                || (on_live_glass && self.marquee_shadow_brush.is_none())
            {
                let lf = (left_fade / rect.w).clamp(0.0, 0.42);
                let rf = (right_fade / rect.w).clamp(0.0, 0.42);
                let p1 = lf.max(0.001);
                let p2 = (1.0 - rf).clamp(p1 + 0.01, 0.999);
                let a_left = if lf > 0.002 { 0.0 } else { 1.0 };
                let a_right = if rf > 0.002 { 0.0 } else { 1.0 };
                let make_grad = |c: Color| -> Option<ID2D1LinearGradientBrush> {
                    let stops = [
                        D2D1_GRADIENT_STOP {
                            position: 0.0,
                            color: D2D1_COLOR_F {
                                r: c.r,
                                g: c.g,
                                b: c.b,
                                a: c.a * a_left,
                            },
                        },
                        D2D1_GRADIENT_STOP {
                            position: p1,
                            color: D2D1_COLOR_F {
                                r: c.r,
                                g: c.g,
                                b: c.b,
                                a: c.a,
                            },
                        },
                        D2D1_GRADIENT_STOP {
                            position: p2,
                            color: D2D1_COLOR_F {
                                r: c.r,
                                g: c.g,
                                b: c.b,
                                a: c.a,
                            },
                        },
                        D2D1_GRADIENT_STOP {
                            position: 1.0,
                            color: D2D1_COLOR_F {
                                r: c.r,
                                g: c.g,
                                b: c.b,
                                a: c.a * a_right,
                            },
                        },
                    ];
                    let coll = ID2D1RenderTarget::CreateGradientStopCollection(
                        &self.dc,
                        &stops,
                        D2D1_GAMMA_2_2,
                        D2D1_EXTEND_MODE_CLAMP,
                    )
                    .ok()?;
                    let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                        startPoint: pt2(rect.x, rect.y),
                        endPoint: pt2(rect.right(), rect.y),
                    };
                    self.dc.CreateLinearGradientBrush(&props, None, &coll).ok()
                };
                self.marquee_mask_brush = make_grad(color);
                self.marquee_shadow_brush = if on_live_glass {
                    make_grad(Color::rgba(0, 0, 0, 0.42 * color.a))
                } else {
                    None
                };
                if self.marquee_mask_brush.is_some() {
                    self.marquee_mask_key = Some(mask_key);
                } else {
                    self.marquee_mask_key = None;
                }
            }
            if on_live_glass {
                if let Some(ref sh_grad) = self.marquee_shadow_brush {
                    self.dc
                        .DrawTextLayout(pt2(x1, rect.y + 1.0), &layout, sh_grad, opts);
                    if x2 < rect.right() + 2.0 {
                        self.dc
                            .DrawTextLayout(pt2(x2, rect.y + 1.0), &layout, sh_grad, opts);
                    }
                } else {
                    let sh_brush = self.brush(Color::rgba(0, 0, 0, 0.42 * color.a));
                    self.dc
                        .DrawTextLayout(pt2(x1, rect.y + 1.0), &layout, sh_brush, opts);
                    if x2 < rect.right() + 2.0 {
                        self.dc
                            .DrawTextLayout(pt2(x2, rect.y + 1.0), &layout, sh_brush, opts);
                    }
                }
            }
            if let Some(ref fg_grad) = self.marquee_mask_brush {
                self.dc
                    .DrawTextLayout(pt2(x1, rect.y), &layout, fg_grad, opts);
                if x2 < rect.right() + 2.0 {
                    self.dc
                        .DrawTextLayout(pt2(x2, rect.y), &layout, fg_grad, opts);
                }
            } else {
                let brush = self.brush(color);
                self.dc
                    .DrawTextLayout(pt2(x1, rect.y), &layout, brush, opts);
                if x2 < rect.right() + 2.0 {
                    self.dc
                        .DrawTextLayout(pt2(x2, rect.y), &layout, brush, opts);
                }
            }
        }
        self.pop_clip();
        is_scrolling
    }

    fn apply_lyrics_range_overrides(
        &self,
        layout: &IDWriteTextLayout,
        text: &str,
        utf16_len: usize,
        eff_cjk_weight: u16,
        cjk_size: f32,
        has_custom_cjk: bool,
    ) {
        unsafe {
            let has_any_cjk = text.chars().any(crate::viz_support::is_cjk_char);
            if has_any_cjk && !has_custom_cjk && utf16_len > 0 {
                let has_latin_alnum = text
                    .chars()
                    .any(|c| c.is_alphanumeric() && !crate::viz_support::is_cjk_char(c));
                if !has_latin_alnum {
                    let full_range = DWRITE_TEXT_RANGE {
                        startPosition: 0,
                        length: utf16_len as u32,
                    };
                    let _ =
                        layout.SetFontWeight(DWRITE_FONT_WEIGHT(eff_cjk_weight as i32), full_range);
                    let _ = layout.SetFontSize(cjk_size, full_range);
                } else {
                    // Mixed CJK + Latin line: keep Latin in primary Inter/custom font
                    // (`eff_latin_weight` / `eff_size`) while styling fallback CJK
                    // ideographs/kana/hangul/CJK-punctuation at `eff_cjk_weight` and +14%
                    // optical scale.
                    let mut u16_pos = 0u32;
                    let mut run_start: Option<u32> = None;
                    let mut run_len = 0u32;
                    for ch in text.chars() {
                        let ch_u16 = ch.len_utf16() as u32;
                        if is_cjk_lyrics_glyph(ch) {
                            if run_start.is_none() {
                                run_start = Some(u16_pos);
                                run_len = ch_u16;
                            } else {
                                run_len += ch_u16;
                            }
                        } else if let Some(rs) = run_start.take() {
                            let rng = DWRITE_TEXT_RANGE {
                                startPosition: rs,
                                length: run_len,
                            };
                            let _ = layout
                                .SetFontWeight(DWRITE_FONT_WEIGHT(eff_cjk_weight as i32), rng);
                            let _ = layout.SetFontSize(cjk_size, rng);
                            run_len = 0;
                        }
                        u16_pos += ch_u16;
                    }
                    if let Some(rs) = run_start {
                        let rng = DWRITE_TEXT_RANGE {
                            startPosition: rs,
                            length: run_len,
                        };
                        let _ =
                            layout.SetFontWeight(DWRITE_FONT_WEIGHT(eff_cjk_weight as i32), rng);
                        let _ = layout.SetFontSize(cjk_size, rng);
                    }
                }
            }
            let has_custom_latin = !self
                .lyrics_font_style
                .lyrics_latin_custom_font_family
                .is_empty()
                && (self.lyrics_custom_font_collection.is_some()
                    || self.lyrics_latin_gdi_private_font_path.is_some());
            if has_custom_latin {
                let latin_family = HSTRING::from(
                    self.lyrics_font_style
                        .lyrics_latin_custom_font_family
                        .as_str(),
                );
                for (start, len) in compute_latin_font_runs(text) {
                    let rng = DWRITE_TEXT_RANGE {
                        startPosition: start,
                        length: len,
                    };
                    let _ = layout.SetFontFamilyName(&latin_family, rng);
                }
            }
        }
    }

    /// Draws text using the active Lyrics typography configuration (`lyrics_font_scale`,
    /// `lyrics_font_weight`, `lyrics_font_italic`, and imported custom font with full
    /// CJK + Latin + Emoji fallback). Does NOT alter or translate non-lyrics UI `draw_text`.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_lyrics_text(
        &mut self,
        text: &str,
        rect: RectF,
        size: f32,
        weight: u16,
        color: Color,
        align: TextAlign,
        vcenter: bool,
        wrap: bool,
    ) {
        if text.is_empty() || rect.w <= 1.0 || rect.h <= 1.0 || color.a <= 0.001 {
            return;
        }
        let scale = self.lyrics_font_style.lyrics_font_scale;
        let eff_size = (size * scale).clamp(10.0, 120.0);
        let preset = self.lyrics_font_style.weight_preset();
        let eff_latin_weight = if weight >= 650 {
            preset.as_u16()
        } else {
            preset.secondary_weight(weight)
        };
        let eff_cjk_weight = if weight >= 650 {
            preset.cjk_weight()
        } else {
            preset.secondary_weight(weight).min(preset.cjk_weight().max(LYRICS_CJK_FONT_WEIGHT))
        };
        let eff_italic = self.lyrics_font_style.lyrics_font_italic;
        let has_custom_cjk = !self.lyrics_font_style.lyrics_custom_font_family.is_empty()
            && self.lyrics_custom_font_has_cjk;
        let opts = if self.lyrics_subpixel_mode {
            D2D1_DRAW_TEXT_OPTIONS_CLIP
                | D2D1_DRAW_TEXT_OPTIONS_NO_SNAP
                | D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT
        } else {
            D2D1_DRAW_TEXT_OPTIONS_CLIP | D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT
        };

        // Cache lyrics text layouts keyed by text + box + active lyrics_font_rev for O(1) 120Hz redraws
        let size_tenths = (eff_size * 10.0).round().clamp(60.0, 1600.0) as u64;
        let w_q = (rect.w * 2.0).round().clamp(2.0, 16_000.0) as u64;
        let h_q = (rect.h * 2.0).round().clamp(2.0, 8_000.0) as u64;
        let mut h64: u64 = 0x9e37_79b9_7f4a_7c15;
        for &b in text.as_bytes() {
            h64 ^= b as u64;
            h64 = h64.wrapping_mul(0x0100_0000_01b3);
        }
        h64 ^= (size_tenths << 48)
            | ((eff_latin_weight as u64) << 32)
            | ((w_q & 0xFFFF) << 16)
            | (h_q & 0x0FFF)
            | ((align as u64) << 12)
            | ((vcenter as u64) << 14)
            | ((wrap as u64) << 15)
            | ((eff_italic as u64) << 62);
        h64 = h64.wrapping_mul(0x0100_0000_01b3);
        h64 ^= self.lyrics_font_rev.wrapping_add(1);
        h64 = h64.wrapping_mul(0x0100_0000_01b3);

        if let Some(cached) = self.text_layout_cache.get_touch(&h64).cloned() {
            unsafe {
                let brush = self.brush(color);
                self.dc
                    .DrawTextLayout(pt2(rect.x, rect.y), &cached, brush, opts);
            }
            return;
        }

        let Some((fmt, _)) = self.get_or_create_format_full(
            eff_size,
            eff_latin_weight,
            eff_italic,
            align,
            vcenter,
            wrap,
            false,
            true,
        ) else {
            return;
        };
        let utf16: Vec<u16> = text.encode_utf16().collect();
        if utf16.is_empty() {
            return;
        }
        let cjk_size = (eff_size * LYRICS_CJK_SIZE_SCALE).clamp(eff_size, 128.0);
        unsafe {
            let Ok(layout) = self.dwrite.CreateTextLayout(&utf16, &fmt, rect.w, rect.h) else {
                return;
            };
            self.apply_lyrics_range_overrides(
                &layout,
                text,
                utf16.len(),
                eff_cjk_weight,
                cjk_size,
                has_custom_cjk,
            );
            self.language_fonts.apply(&layout, text, None, &[]);
            let brush = self.brush(color);
            self.dc.DrawTextLayout(pt2(rect.x, rect.y), &layout, brush, opts);
            let max_layouts = if self.aggressive_memory_release { 160 } else { 512 };
            self.text_layout_cache.insert(h64, layout, max_layouts);
        }
    }

    pub fn create_lyrics_text_layout(
        &mut self,
        text: &str,
        font_size: f32,
        weight: u16,
        max_width: f32,
        align: TextAlign,
    ) -> Option<(IDWriteTextLayout, f32)> {
        let spacing = self.lyrics_latin_letter_spacing;
        self.create_lyrics_text_layout_with_spacing(
            text, font_size, weight, max_width, align, spacing,
        )
    }

    pub fn create_lyrics_text_layout_with_spacing(
        &mut self,
        text: &str,
        font_size: f32,
        weight: u16,
        max_width: f32,
        align: TextAlign,
        latin_spacing: LyricsLatinLetterSpacing,
    ) -> Option<(IDWriteTextLayout, f32)> {
        self.create_lyrics_text_layout_localized(
            text, font_size, weight, max_width, align, latin_spacing, None, &[],
        )
    }

    pub fn create_lyrics_text_layout_localized(
        &mut self,
        text: &str,
        font_size: f32,
        weight: u16,
        max_width: f32,
        align: TextAlign,
        latin_spacing: LyricsLatinLetterSpacing,
        language: Option<&str>,
        spans: &[(u32, u32, String)],
    ) -> Option<(IDWriteTextLayout, f32)> {
        let eff_size = (font_size * self.lyrics_font_style.lyrics_font_scale).clamp(10.0, 120.0);
        let preset = self.lyrics_font_style.weight_preset();
        let eff_latin_weight = if weight >= 650 {
            preset.as_u16()
        } else {
            preset.secondary_weight(weight)
        };
        let eff_cjk_weight = if weight >= 650 {
            preset.cjk_weight()
        } else {
            preset
                .secondary_weight(weight)
                .min(preset.cjk_weight().max(LYRICS_CJK_FONT_WEIGHT))
        };
        let eff_italic = self.lyrics_font_style.lyrics_font_italic;
        let has_custom_cjk = !self.lyrics_font_style.lyrics_custom_font_family.is_empty()
            && self.lyrics_custom_font_has_cjk;

        let (fmt, _) = self.get_or_create_format_full(
            eff_size,
            eff_latin_weight,
            eff_italic,
            align,
            false,
            true,
            false,
            true,
        )?;
        let utf16: Vec<u16> = text.encode_utf16().collect();
        let has_any_cjk = text.chars().any(crate::viz_support::is_cjk_char);
        let cjk_size = (eff_size * LYRICS_CJK_SIZE_SCALE).clamp(eff_size, 128.0);
        let spacing_runs = compute_latin_spacing_runs(text, eff_size, latin_spacing);
        unsafe {
            let layout = self
                .dwrite
                .CreateTextLayout(&utf16, &fmt, max_width.max(40.0), 2400.0)
                .ok()?;
            self.apply_lyrics_range_overrides(
                &layout,
                text,
                utf16.len(),
                eff_cjk_weight,
                cjk_size,
                has_custom_cjk,
            );
            self.language_fonts.apply(&layout, text, language, spans);
            // Apply 3-tier optical English letter spacing strictly to non-CJK Latin UTF-16 runs
            // BEFORE measuring metrics / HitTestTextRange so sweep & per-char float align 1:1!
            if !spacing_runs.is_empty() {
                if let Ok(layout1) = layout.cast::<IDWriteTextLayout1>() {
                    for (start, len, trailing) in spacing_runs {
                        let rng = DWRITE_TEXT_RANGE {
                            startPosition: start,
                            length: len,
                        };
                        let _ = layout1.SetCharacterSpacing(0.0, trailing, 0.0, rng);
                    }
                }
            }
            let mut metrics = DWRITE_TEXT_METRICS::default();
            let _ = layout.GetMetrics(&mut metrics);
            let min_h = if has_any_cjk && !has_custom_cjk {
                cjk_size * 1.22
            } else {
                eff_size * 1.18
            };
            Some((layout, metrics.height.max(min_h)))
        }
    }

    /// Queries DirectWrite `HitTestTextRange` for the exact bounding boxes of a UTF-16 syllable range!
    pub fn hit_test_syllable_rects(
        layout: &IDWriteTextLayout,
        utf16_start: u32,
        utf16_len: u32,
        origin_x: f32,
        origin_y: f32,
    ) -> Vec<RectF> {
        if utf16_len == 0 {
            return Vec::new();
        }
        unsafe {
            let mut buf = [DWRITE_HIT_TEST_METRICS::default(); 8];
            let mut actual = 0u32;
            let hr = layout.HitTestTextRange(
                utf16_start,
                utf16_len,
                origin_x,
                origin_y,
                Some(&mut buf),
                &mut actual,
            );
            let mut out = Vec::new();
            if hr.is_ok() {
                for m in &buf[..(actual as usize).min(buf.len())] {
                    if m.width > 0.1 && m.height > 0.1 {
                        out.push(RectF::new(m.left, m.top, m.width, m.height));
                    }
                }
            } else if actual > 8 && actual <= 64 {
                let mut dyn_buf = vec![DWRITE_HIT_TEST_METRICS::default(); actual as usize];
                if layout
                    .HitTestTextRange(
                        utf16_start,
                        utf16_len,
                        origin_x,
                        origin_y,
                        Some(&mut dyn_buf),
                        &mut actual,
                    )
                    .is_ok()
                {
                    for m in &dyn_buf[..(actual as usize).min(dyn_buf.len())] {
                        if m.width > 0.1 && m.height > 0.1 {
                            out.push(RectF::new(m.left, m.top, m.width, m.height));
                        }
                    }
                }
            }
            out
        }
    }

    pub fn set_lyrics_subpixel_text_mode(&mut self, enabled: bool) {
        self.lyrics_subpixel_mode = enabled;
        unsafe {
            self.dc
                .SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            if enabled {
                self.dc
                    .SetTextRenderingParams(self.lyrics_text_params.as_ref());
            } else {
                self.dc
                    .SetTextRenderingParams(None::<&IDWriteRenderingParams>);
            }
        }
    }

    /// Shapes `layout` once into a zero-clip [`lyrics_glyphs::ShapedLyricLine`] using the shared
    /// DirectWrite factory (so color emoji runs are detected during shaping, not per frame).
    pub fn shape_text_layout(
        &self,
        layout: &IDWriteTextLayout,
    ) -> Option<lyrics_glyphs::ShapedLyricLine> {
        lyrics_glyphs::shape_text_layout(layout, Some(&self.dwrite))
    }

    pub fn draw_text_layout_solid(&self, layout: &IDWriteTextLayout, x: f32, y: f32, color: Color) {
        if color.a <= 0.001 {
            return;
        }
        unsafe {
            self.dc.DrawTextLayout(
                pt2(x, y),
                layout,
                self.brush(color),
                D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
            );
        }
    }

    /// Draws `IDWriteTextLayout` without vertical pixel-grid snapping (`D2D1_DRAW_TEXT_OPTIONS_NO_SNAP`)
    /// so sub-pixel vertical spring motion during character/syllable float-up renders fluidly without 1px jumps.
    pub fn draw_text_layout_subpixel(
        &self,
        layout: &IDWriteTextLayout,
        x: f32,
        y: f32,
        color: Color,
    ) {
        if color.a <= 0.001 {
            return;
        }
        unsafe {
            self.dc.DrawTextLayout(
                pt2(x, y),
                layout,
                self.brush(color),
                D2D1_DRAW_TEXT_OPTIONS_NO_SNAP | D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
            );
        }
    }

    /// Draws a shaped glyph span with a solid color and **no** rectangular clipping.
    #[inline]
    pub fn draw_glyph_span_solid(
        &self,
        run: &lyrics_glyphs::ShapedGlyphRun,
        glyph_range: std::ops::Range<usize>,
        origin_x: f32,
        origin_y: f32,
        color: Color,
    ) {
        if color.a <= 0.001 || glyph_range.is_empty() {
            return;
        }
        let rt: &ID2D1RenderTarget = &self.dc;
        let brush: &windows::Win32::Graphics::Direct2D::ID2D1Brush = self.brush(color);
        lyrics_glyphs::draw_glyph_span(rt, run, glyph_range, (origin_x, origin_y), brush);
    }

    /// Draws a single color-emoji / COLR glyph cluster without falling back for the whole line.
    pub fn draw_color_glyph_cluster_solid(
        &self,
        layout: &IDWriteTextLayout,
        run: &lyrics_glyphs::ShapedGlyphRun,
        cluster: &lyrics_glyphs::GlyphCluster,
        origin_x: f32,
        origin_y: f32,
        color: Color,
    ) {
        if color.a <= 0.001 || cluster.glyph_range.is_empty() {
            return;
        }
        let rt: &ID2D1RenderTarget = &self.dc;
        let solid = self.brush(color);
        lyrics_glyphs::draw_color_glyph_cluster(
            rt,
            Some(&self.dwrite),
            Some(layout),
            run,
            cluster,
            (origin_x, origin_y),
            None,
            to_d2d_color(color),
            solid,
        );
    }

    /// Draws a single color-emoji / COLR glyph cluster's monochrome silhouette (for glow emission).
    pub fn draw_color_glyph_cluster_monochrome(
        &self,
        run: &lyrics_glyphs::ShapedGlyphRun,
        cluster: &lyrics_glyphs::GlyphCluster,
        origin_x: f32,
        origin_y: f32,
        color: Color,
    ) {
        if color.a <= 0.001 || cluster.glyph_range.is_empty() {
            return;
        }
        let rt: &ID2D1RenderTarget = &self.dc;
        let brush: &windows::Win32::Graphics::Direct2D::ID2D1Brush = self.brush(color);
        lyrics_glyphs::draw_color_glyph_cluster_monochrome(
            rt,
            Some(&self.dwrite),
            run,
            cluster,
            (origin_x, origin_y),
            brush,
        );
    }

    /// Draws a shaped glyph span with a horizontal feathered karaoke sweep gradient.
    ///
    /// `sweep_rc` is used **only** to compute the linear gradient endpoints — no clip is pushed so
    /// overhanging strokes and negative-kerned arms (e.g. `You`, `Wave`, italics) are never cut.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_glyph_span_feathered_sweep(
        &self,
        run: &lyrics_glyphs::ShapedGlyphRun,
        glyph_range: std::ops::Range<usize>,
        origin_x: f32,
        origin_y: f32,
        sweep_rc: RectF,
        progress: f32,
        feather_px: f32,
        is_rtl: bool,
        sung_color: Color,
        upcoming_color: Color,
    ) {
        if glyph_range.is_empty() || sweep_rc.w <= 0.2 || sweep_rc.h <= 0.2 {
            return;
        }
        if progress <= 0.001 {
            self.draw_glyph_span_solid(run, glyph_range, origin_x, origin_y, upcoming_color);
            return;
        }
        if progress >= 0.999 {
            self.draw_glyph_span_solid(run, glyph_range, origin_x, origin_y, sung_color);
            return;
        }
        let feather = feather_px.min(sweep_rc.w * 0.85).max(8.0);
        let total_travel = sweep_rc.w + feather;
        let (start_pt, end_pt) = if is_rtl {
            let edge_center = (sweep_rc.x + sweep_rc.w + feather * 0.5) - progress * total_travel;
            let gx0 = edge_center + feather * 0.5;
            let gx1 = (edge_center - feather * 0.5).min(gx0 - 1.0);
            (pt2(gx0, sweep_rc.y), pt2(gx1, sweep_rc.y))
        } else {
            let edge_center = sweep_rc.x - feather * 0.5 + progress * total_travel;
            let gx0 = edge_center - feather * 0.5;
            let gx1 = (edge_center + feather * 0.5).max(gx0 + 1.0);
            (pt2(gx0, sweep_rc.y), pt2(gx1, sweep_rc.y))
        };
        if let Some(grad) = self.get_or_create_linear_grad_2stop(
            start_pt.X,
            start_pt.Y,
            end_pt.X,
            end_pt.Y,
            sung_color,
            upcoming_color,
        ) {
            let rt: &ID2D1RenderTarget = &self.dc;
            let brush: &windows::Win32::Graphics::Direct2D::ID2D1Brush = &grad;
            lyrics_glyphs::draw_glyph_span(rt, run, glyph_range, (origin_x, origin_y), brush);
        }
    }

    /// Draws glowing emission for a shaped glyph span along the active sweep frontier without
    /// pushing a rectangular clip (`sweep_rc` only computes the gradient endpoints).
    #[allow(clippy::too_many_arguments)]
    pub fn draw_glyph_span_frontier_glow_sweep(
        &self,
        run: &lyrics_glyphs::ShapedGlyphRun,
        glyph_range: std::ops::Range<usize>,
        origin_x: f32,
        origin_y: f32,
        sweep_rc: RectF,
        progress: f32,
        feather_px: f32,
        is_rtl: bool,
        body_alpha: f32,
        peak_alpha: f32,
    ) {
        if glyph_range.is_empty() || sweep_rc.w <= 0.2 || sweep_rc.h <= 0.2 {
            return;
        }
        let body_a = body_alpha.clamp(0.0, 1.0);
        let peak_a = peak_alpha.clamp(0.0, 1.0);
        if (body_a <= 0.005 && peak_a <= 0.005) || progress <= 0.002 {
            return;
        }
        if progress >= 0.996 && (peak_a - body_a).abs() <= 0.015 {
            self.draw_glyph_span_solid(
                run,
                glyph_range,
                origin_x,
                origin_y,
                Color::rgba(255, 255, 255, peak_a),
            );
            return;
        }

        let p = progress.clamp(0.0, 1.0);
        let w = sweep_rc.w.max(2.0);
        let band_back = (feather_px * 0.72 / w).clamp(0.12, 0.55);
        let band_front = (feather_px * 0.34 / w).clamp(0.06, 0.32);
        let p_back = (p - band_back).clamp(0.0, 1.0);
        let start_a = if p_back <= 0.001 { peak_a } else { body_a };
        let front_a = if p >= 0.996 { peak_a } else { 0.0 };

        let back_px = (band_back * w).max(1.0);
        let front_px = (band_front * w).max(1.0);
        let peak_pos = (back_px / (back_px + front_px)).clamp(0.15, 0.90);
        let (x_back, x_front) = if is_rtl {
            let fx = sweep_rc.right() - p * w;
            (fx + back_px, fx - front_px)
        } else {
            let fx = sweep_rc.x + p * w;
            (fx - back_px, fx + front_px)
        };

        if let Some(grad) = self.get_or_create_frontier_glow_grad(
            x_back,
            sweep_rc.y,
            x_front,
            sweep_rc.y,
            start_a,
            peak_a,
            front_a,
            peak_pos,
        ) {
            let rt: &ID2D1RenderTarget = &self.dc;
            let brush: &windows::Win32::Graphics::Direct2D::ID2D1Brush = &grad;
            lyrics_glyphs::draw_glyph_span(rt, run, glyph_range, (origin_x, origin_y), brush);
        }
    }

    /// Pushes an `ID2D1Layer` with a cached smooth cubic vertical alpha-gradient mask
    /// (`0 -> 1 -> 1 -> 0`) covering the full `rect`.
    pub fn push_vertical_fade_layer(
        &mut self,
        rect: RectF,
        top_fade_dip: f32,
        bot_fade_dip: f32,
    ) -> bool {
        self.push_vertical_fade_layer_bounds(rect, rect, top_fade_dip, bot_fade_dip)
    }

    /// Pushes an `ID2D1Layer` whose vertical smoothstep opacity gradient is anchored to `fade_rect`
    /// while allocating scratch pixels strictly for `content_bounds ∩ fade_rect`.
    /// This lets scrolling lyrics dissolve pixel-smoothly to exact zero alpha at both clip edges
    /// while keeping interior lines at zero `PushLayer` cost and boundary lines to tiny tiles.
    pub fn push_vertical_fade_layer_bounds(
        &mut self,
        fade_rect: RectF,
        content_bounds: RectF,
        top_fade_dip: f32,
        bot_fade_dip: f32,
    ) -> bool {
        if fade_rect.w <= 2.0 || fade_rect.h <= 8.0 {
            return false;
        }
        let cx0 = content_bounds.x.max(fade_rect.x);
        let cy0 = content_bounds.y.max(fade_rect.y);
        let cx1 = content_bounds.right().min(fade_rect.right());
        let cy1 = content_bounds.bottom().min(fade_rect.bottom());
        if cx1 - cx0 <= 0.5 || cy1 - cy0 <= 0.5 {
            return false;
        }
        let clipped_bounds = RectF::new(cx0, cy0, cx1 - cx0, cy1 - cy0);

        let key = (
            (fade_rect.x * 2.0).round() as i32,
            (fade_rect.y * 2.0).round() as i32,
            (fade_rect.w * 2.0).round() as i32,
            (fade_rect.h * 2.0).round() as i32,
            (top_fade_dip * 2.0).round() as i32,
            (bot_fade_dip * 2.0).round() as i32,
        );
        unsafe {
            if self.fade_mask_key != Some(key) || self.fade_mask_brush.is_none() {
                // Reserve a 3 DIP zero-alpha safety apron inside both edges so glyphs, blur skirts,
                // and glow halos always reach exact alpha = 0 before meeting the hardware clip.
                let guard = (3.0 / fade_rect.h).clamp(0.0, 0.015);
                let t_end = (top_fade_dip / fade_rect.h).clamp(guard + 0.02, 0.35);
                let b_start =
                    (1.0 - (bot_fade_dip / fade_rect.h)).clamp(t_end + 0.05, 1.0 - guard - 0.02);
                let b_end = (1.0 - guard).max(b_start + 0.02);
                let stop = |pos: f32, a: f32| D2D1_GRADIENT_STOP {
                    position: pos.clamp(0.0, 1.0),
                    color: D2D1_COLOR_F {
                        r: 1.0,
                        g: 1.0,
                        b: 1.0,
                        a,
                    },
                };
                let t_span = t_end - guard;
                let b_span = b_end - b_start;
                // Cubic smoothstep S(u) = u^2 * (3 - 2u) at u = 0, 0.25, 0.50, 0.75, 1.0
                let stops = [
                    stop(0.0, 0.0),
                    stop(guard, 0.0),
                    stop(guard + t_span * 0.25, 0.15625),
                    stop(guard + t_span * 0.50, 0.5),
                    stop(guard + t_span * 0.75, 0.84375),
                    stop(t_end, 1.0),
                    stop(b_start, 1.0),
                    stop(b_start + b_span * 0.25, 0.84375),
                    stop(b_start + b_span * 0.50, 0.5),
                    stop(b_start + b_span * 0.75, 0.15625),
                    stop(b_end, 0.0),
                    stop(1.0, 0.0),
                ];
                let Ok(coll) = ID2D1RenderTarget::CreateGradientStopCollection(
                    &self.dc,
                    &stops,
                    D2D1_GAMMA_1_0,
                    D2D1_EXTEND_MODE_CLAMP,
                ) else {
                    return false;
                };
                let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                    startPoint: pt2(fade_rect.x, fade_rect.y),
                    endPoint: pt2(fade_rect.x, fade_rect.bottom()),
                };
                let Ok(mask_brush) = self.dc.CreateLinearGradientBrush(&props, None, &coll) else {
                    return false;
                };
                self.fade_mask_brush = Some(mask_brush);
                self.fade_mask_key = Some(key);
            }

            let Some(ref mask_brush) = self.fade_mask_brush else {
                return false;
            };
            let layer_params = D2D1_LAYER_PARAMETERS1 {
                contentBounds: to_d2d_rect(clipped_bounds),
                geometricMask: std::mem::ManuallyDrop::new(None),
                maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                maskTransform: Matrix3x2::identity(),
                opacity: 1.0,
                opacityBrush: std::mem::ManuallyDrop::new(Some(mask_brush.cast().unwrap())),
                layerOptions: D2D1_LAYER_OPTIONS1_NONE,
            };
            self.dc.PushLayer(&layer_params, None);
            let _ = std::mem::ManuallyDrop::into_inner(layer_params.opacityBrush);
            true
        }
    }

    /// Pushes an `ID2D1Layer` with a cached smooth cubic vertical alpha-gradient mask for an
    /// overflowing scrollable text box (e.g. Album / Artist hero description):
    /// - `top_fade_dip <= 0.1`: top starts at exact `alpha = 1.0` (first line stays crisp at `scroll == 0`).
    /// - `bot_fade_dip <= 0.1`: bottom ends at exact `alpha = 1.0` (last line stays crisp at `scroll == max`).
    pub fn push_scroll_box_fade_layer(
        &mut self,
        rect: RectF,
        top_fade_dip: f32,
        bot_fade_dip: f32,
    ) -> bool {
        if rect.w <= 2.0 || rect.h <= 8.0 || (top_fade_dip <= 0.1 && bot_fade_dip <= 0.1) {
            return false;
        }
        let key = (
            (rect.x * 2.0).round() as i32,
            (rect.y * 2.0).round() as i32,
            (rect.w * 2.0).round() as i32,
            (rect.h * 2.0).round() as i32,
            ((top_fade_dip * 2.0).round() as i32) | 0x4000_0000,
            (bot_fade_dip * 2.0).round() as i32,
        );
        unsafe {
            if self.fade_mask_key != Some(key) || self.fade_mask_brush.is_none() {
                let stop = |pos: f32, a: f32| D2D1_GRADIENT_STOP {
                    position: pos.clamp(0.0, 1.0),
                    color: D2D1_COLOR_F {
                        r: 1.0,
                        g: 1.0,
                        b: 1.0,
                        a,
                    },
                };
                let t_end = if top_fade_dip > 0.1 {
                    (top_fade_dip / rect.h).clamp(0.04, 0.36)
                } else {
                    0.0
                };
                let b_start = if bot_fade_dip > 0.1 {
                    (1.0 - (bot_fade_dip / rect.h)).clamp((t_end + 0.08).min(0.92), 0.96)
                } else {
                    1.0
                };
                let mut stops = Vec::with_capacity(10);
                if t_end > 0.0 {
                    stops.push(stop(0.0, 0.0));
                    stops.push(stop(t_end * 0.25, 0.15625));
                    stops.push(stop(t_end * 0.50, 0.5));
                    stops.push(stop(t_end * 0.75, 0.84375));
                    stops.push(stop(t_end, 1.0));
                } else {
                    stops.push(stop(0.0, 1.0));
                }
                if b_start < 1.0 {
                    let b_span = 1.0 - b_start;
                    stops.push(stop(b_start, 1.0));
                    stops.push(stop(b_start + b_span * 0.25, 0.84375));
                    stops.push(stop(b_start + b_span * 0.50, 0.5));
                    stops.push(stop(b_start + b_span * 0.75, 0.15625));
                    stops.push(stop(1.0, 0.0));
                } else {
                    stops.push(stop(1.0, 1.0));
                }
                let Ok(coll) = ID2D1RenderTarget::CreateGradientStopCollection(
                    &self.dc,
                    &stops,
                    D2D1_GAMMA_1_0,
                    D2D1_EXTEND_MODE_CLAMP,
                ) else {
                    return false;
                };
                let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                    startPoint: pt2(rect.x, rect.y),
                    endPoint: pt2(rect.x, rect.bottom()),
                };
                let Ok(mask_brush) = self.dc.CreateLinearGradientBrush(&props, None, &coll) else {
                    return false;
                };
                self.fade_mask_brush = Some(mask_brush);
                self.fade_mask_key = Some(key);
            }
            let Some(ref mask_brush) = self.fade_mask_brush else {
                return false;
            };
            let layer_params = D2D1_LAYER_PARAMETERS1 {
                contentBounds: to_d2d_rect(rect),
                geometricMask: std::mem::ManuallyDrop::new(None),
                maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                maskTransform: Matrix3x2::identity(),
                opacity: 1.0,
                opacityBrush: std::mem::ManuallyDrop::new(Some(mask_brush.cast().unwrap())),
                layerOptions: D2D1_LAYER_OPTIONS1_NONE,
            };
            self.dc.PushLayer(&layer_params, None);
            let _ = std::mem::ManuallyDrop::into_inner(layer_params.opacityBrush);
            true
        }
    }

    pub fn push_opacity_layer(&self, bounds: RectF, opacity: f32) -> bool {
        let a = opacity.clamp(0.0, 1.0);
        if bounds.w <= 1.0 || bounds.h <= 1.0 {
            return false;
        }
        unsafe {
            let lp = D2D1_LAYER_PARAMETERS1 {
                contentBounds: to_d2d_rect(bounds),
                geometricMask: std::mem::ManuallyDrop::new(None),
                maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                maskTransform: Matrix3x2::identity(),
                opacity: a,
                opacityBrush: std::mem::ManuallyDrop::new(None),
                layerOptions: D2D1_LAYER_OPTIONS1_NONE,
            };
            self.dc.PushLayer(&lp, None);
            true
        }
    }

    /// Pushes an anti-aliased Direct2D continuous-curvature squircle geometric mask + opacity layer
    /// (`ID2D1PathGeometry`) so morphing popover / expanding sheet content clips cleanly to Apple
    /// continuous corners with zero text/thumbnail spill. Pair with `pop_layer()` ONLY when this
    /// returns `true`.
    pub fn push_rounded_opacity_layer(&self, rect: RectF, radius: f32, opacity: f32) -> bool {
        let a = if opacity.is_finite() {
            opacity.clamp(0.0, 1.0)
        } else {
            1.0
        };
        if !rect.w.is_finite() || !rect.h.is_finite() || rect.w <= 1.0 || rect.h <= 1.0 {
            return false;
        }
        let rad = squircle::clamp_continuous_radius(rect.w, rect.h, radius);
        if rad <= 0.25 {
            return self.push_opacity_layer(rect, a);
        }
        unsafe {
            let Some((unit_geom, qw, qh)) =
                self.get_or_create_unit_squircle_geometry(rect.w, rect.h, rad)
            else {
                return self.push_opacity_layer(rect, a);
            };
            let mask_geom: ID2D1Geometry = unit_geom.into();
            let mask_xf = squircle::unit_squircle_to_rect_matrix(rect, qw, qh);
            let lp = D2D1_LAYER_PARAMETERS1 {
                contentBounds: to_d2d_rect(rect),
                geometricMask: std::mem::ManuallyDrop::new(Some(mask_geom)),
                maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                maskTransform: mask_xf,
                opacity: a,
                opacityBrush: std::mem::ManuallyDrop::new(None),
                layerOptions: D2D1_LAYER_OPTIONS1_NONE,
            };
            self.dc.PushLayer(&lp, None);
            let _ = std::mem::ManuallyDrop::into_inner(lp.geometricMask);
            true
        }
    }

    /// Pushes an anti-aliased Direct2D rounded-rectangle geometric clip (`opacity = 1.0`).
    /// Pair with `pop_layer()` ONLY when this returns `true`.
    pub fn push_rounded_clip(&self, rect: RectF, radius: f32) -> bool {
        self.push_rounded_opacity_layer(rect, radius, 1.0)
    }

    pub fn pop_layer(&self) {
        unsafe {
            self.dc.PopLayer();
        }
    }

    pub fn clear_lyrics_line_cache(&mut self) {
        self.lyrics_bmp_cache.clear();
    }

    pub fn release_lyrics_gpu_surfaces(&mut self) {
        let had_any = !self.lyrics_bmp_cache.is_empty()
            || self.active_glow_slots.iter().any(|s| s.bitmap.is_some())
            || self.lyrics_mesh_bmp.is_some()
            || self.lyrics_mesh_out_bmp.is_some();
        if !had_any {
            return;
        }
        self.lyrics_bmp_track.clear();
        self.clear_lyrics_line_cache();
        for slot in &mut self.active_glow_slots {
            slot.bitmap = None;
            slot.baked_bitmap = None;
            slot.alloc_w = 0;
            slot.alloc_h = 0;
            slot.used_dip_w = 0.0;
            slot.used_dip_h = 0.0;
            for eff in [
                &slot.outer_blur_effect,
                &slot.inner_blur_effect,
                &slot.outer_alpha_effect,
                &slot.inner_alpha_effect,
            ] {
                if let Some(ref e) = eff {
                    unsafe {
                        e.SetInput(0, None::<&ID2D1Image>, true);
                    }
                }
            }
        }
        self.lyrics_mesh_bmp = None;
        self.lyrics_mesh_out_bmp = None;
        self.aurora_opt.reset();
        for slot in &mut self.row_fx_slots {
            slot.bitmap = None;
            slot.alloc_w = 0;
            slot.alloc_h = 0;
            slot.used_dip_w = 0.0;
            slot.used_dip_h = 0.0;
        }
        for eff in [
            &self.blur_effect,
            &self.line_blur_effect,
            &self.line_blur_effect_2,
            &self.trans_bg_blur_effect,
            &self.trans_fg_blur_effect,
            &self.glow_blur_effect,
            &self.glow_inner_blur_effect,
            &self.glow_outer_alpha_effect,
            &self.glow_inner_alpha_effect,
            &self.mesh_blur_effect,
            &self.mesh_vibrancy_effect,
            &self.mesh_upscale_effect,
            &self.mesh_dither_border_effect,
            &self.mesh_dither_composite_effect,
        ] {
            if let Some(ref blur) = eff {
                unsafe {
                    blur.SetInput(0, None::<&ID2D1Image>, true);
                }
            }
        }
        if let Some(ref comp) = self.mesh_dither_composite_effect {
            unsafe {
                comp.SetInput(1, None::<&ID2D1Image>, true);
            }
        }
        self.mesh_dither_bound.set(false);
        self.mesh_last_fallback_bake_at = None;
        self.gpu_staging_dirty = true;
    }

    pub fn set_aggressive_memory_release(&mut self, enabled: bool) {
        if self.aggressive_memory_release != enabled {
            self.aggressive_memory_release = enabled;
            if enabled {
                // P1-6: never stall active foreground rendering with synchronous
                // `SetProcessWorkingSetSize` or `IDXGIDevice3::Trim()` on mode entry;
                // perform a zero-stall lightweight cache shrink only.
                self.trim_gpu_caches_lightweight();
            }
        }
    }

    /// Reclaims excess artwork (true LRU), text layouts (O(1) LRU), D2D staging resources, DXGI GPU memory,
    /// and optionally trims the Win32 process working set when「增强内存释放」is enabled.
    pub fn perform_aggressive_memory_trim(&mut self, keep_lyrics_caches: bool) {
        let max_thumbs = if self.aggressive_memory_release { 84 } else { 220 };
        while self.thumb_cache.len() > max_thumbs {
            if let Some(old) = self
                .thumb_cache
                .iter()
                .min_by_key(|(_, v)| v.last_used.get())
                .map(|(k, _)| k.clone())
            {
                self.thumb_cache.remove(&old);
            } else {
                break;
            }
        }
        let max_heroes = if self.aggressive_memory_release { 8 } else { 24 };
        while self.hero_cache.len() > max_heroes {
            if let Some(old) = self
                .hero_cache
                .iter()
                .min_by_key(|(_, v)| v.last_used.get())
                .map(|(k, _)| k.clone())
            {
                self.hero_cache.remove(&old);
            } else {
                break;
            }
        }
        let max_layouts = if self.aggressive_memory_release { 220 } else { 1024 };
        self.text_layout_cache.trim_to(max_layouts);
        self.marquee_layout_cache.trim_to(16);
        if !keep_lyrics_caches {
            self.release_lyrics_gpu_surfaces();
            self.release_lyrics_transition_surfaces();
            self.release_row_fx_surfaces();
        } else if self.aggressive_memory_release {
            self.lyrics_bmp_cache.trim_to(18);
        }
        if self.aggressive_memory_release {
            // Never wipe `seen_art_stems` on route-switch trims: forgetting already-displayed
            // stems causes re-fetched album track covers to flash `BG_ELEVATED` black and fade in twice!
            if self.seen_art_stems.len() > 2048 {
                let tc = &self.thumb_cache;
                let hc = &self.hero_cache;
                self.seen_art_stems
                    .retain(|s| tc.contains_key(s) || hc.contains_key(s));
            }
            self.glass_capture_bmp = None;
            self.glass_cap_w = 0;
            self.glass_cap_h = 0;
            self.glass_local_half_blurred = None;
            self.glass_local_half_w = 0;
            self.glass_local_half_h = 0;
            unsafe {
                if let Some(ref e) = self.sidebar_reflect_blur_effect {
                    e.SetInput(0, None::<&ID2D1Image>, true);
                }
                if let Some(ref e) = self.sidebar_reflect_vibrancy_effect {
                    e.SetInput(0, None::<&ID2D1Image>, true);
                }
            }
            self.sidebar_reflect_cap_bmp = None;
            self.sidebar_reflect_cap_w = 0;
            self.sidebar_reflect_cap_h = 0;
            self.sidebar_reflect_down_bmp = None;
            self.sidebar_reflect_down_w = 0;
            self.sidebar_reflect_down_h = 0;
            self.sidebar_reflect_baked_bmp = None;
            self.sidebar_reflect_baked_w = 0;
            self.sidebar_reflect_baked_h = 0;
            self.sidebar_reflect_baked_key = None;
            self.glass_frame_snapshot = None;
            self.glass_snap_w = 0;
            self.glass_snap_h = 0;
            self.glass_blurred_snapshot = None;
            self.glass_half_w = 0;
            self.glass_half_h = 0;
            self.glass_top_snap = None;
            self.glass_top_snap_w = 0;
            self.glass_top_snap_h = 0;
            self.glass_top_blurred = None;
            self.glass_top_half_w = 0;
            self.glass_top_half_h = 0;
            self.glass_bot_snap = None;
            self.glass_bot_snap_w = 0;
            self.glass_bot_snap_h = 0;
            self.glass_bot_blurred = None;
            self.glass_bot_half_w = 0;
            self.glass_bot_half_h = 0;
            self.glass_snapshot_active = false;
            self.glass_snapshot_strip_mode = false;
            if let Some(ref mut gpu) = self.liquid_glass_gpu {
                gpu.release_surfaces(true);
            }
            self.invalidate_glass_snapshot_cache();
            self.glass_disp_maps.clear();
            self.linear_grad_cache.borrow_mut().clear();
            self.radial_glow_cache.borrow_mut().clear();
            self.squircle_geom_cache.borrow_mut().clear();
        }
        self.gpu_staging_dirty = true;
        self.trim_gpu_staging_if_dirty();
        if self.aggressive_memory_release {
            Self::trim_process_working_set();
        }
    }

    pub fn trim_process_working_set() {
        unsafe {
            let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
        }
    }

    /// Lightweight, zero-stall GPU/LRU cache shrink safe during active playback & scrolling
    /// (e.g. Rule B rising edge): evicts inactive/excess artwork, stale motion textures, and
    /// secondary LRU caches WITHOUT invoking `IDXGIDevice3::Trim()`, `ID2D1Device::ClearResources()`,
    /// or `SetProcessWorkingSetSize()`.
    pub fn trim_gpu_caches_lightweight(&mut self) {
        let max_thumbs = 48usize;
        while self.thumb_cache.len() > max_thumbs {
            if let Some(old) = self
                .thumb_cache
                .iter()
                .min_by_key(|(_, v)| v.last_used.get())
                .map(|(k, _)| k.clone())
            {
                self.thumb_cache.remove(&old);
            } else {
                break;
            }
        }
        let max_heroes = 4usize;
        while self.hero_cache.len() > max_heroes {
            if let Some(old) = self
                .hero_cache
                .iter()
                .min_by_key(|(_, v)| v.last_used.get())
                .map(|(k, _)| k.clone())
            {
                self.hero_cache.remove(&old);
            } else {
                break;
            }
        }
        let recent_cutoff = self.motion_lru_clock.saturating_sub(4);
        self.motion_textures
            .retain(|_, entry| entry.last_used_frame >= recent_cutoff);
        self.text_layout_cache.trim_to(192);
        self.marquee_layout_cache.trim_to(12);
        self.text_width_cache.trim_to(256);
        self.lyrics_bmp_cache.trim_to(14);
        self.glass_disp_maps.trim_to(8);
        self.linear_grad_cache.borrow_mut().trim_to(16);
        self.radial_glow_cache.borrow_mut().trim_to(16);
        self.squircle_geom_cache.borrow_mut().trim_to(64);
    }

    /// Heavy GPU/DXGI memory trim (reserved ONLY for window minimize, route switch, or sustained
    /// `>= 30s` idle): runs lightweight cache eviction PLUS unbinds effect inputs, releases D2D
    /// intermediate resources, and invokes `IDXGIDevice3::Trim()`.
    pub fn trim_gpu_memory(&mut self) {
        self.trim_gpu_caches_lightweight();
        if let Some(ref mut gpu) = self.viz_shaders_gpu {
            gpu.release_surfaces();
        }
        if let Some(ref mut gpu) = self.audiolink_gpu {
            gpu.release_surfaces();
        }
        if let Some(ref mut gpu) = self.liquid_glass_gpu {
            gpu.release_dither_surfaces();
        }
        self.viz_surfaces.clear();
        self.waterfall_bmp = None;
        self.waterfall_w = 0;
        self.waterfall_h = 0;
        self.gpu_staging_dirty = true;
        self.trim_gpu_staging_if_dirty();
    }

    pub fn trim_gpu_staging_if_dirty(&mut self) {
        if !self.gpu_staging_dirty {
            return;
        }
        self.gpu_staging_dirty = false;
        self.unbind_glass_effect_inputs();
        unsafe {
            for eff in [
                &self.line_blur_effect,
                &self.line_blur_effect_2,
                &self.trans_bg_blur_effect,
                &self.trans_fg_blur_effect,
                &self.glow_blur_effect,
                &self.glow_inner_blur_effect,
                &self.glow_outer_alpha_effect,
                &self.glow_inner_alpha_effect,
                &self.mesh_blur_effect,
                &self.mesh_vibrancy_effect,
                &self.mesh_upscale_effect,
                &self.mesh_dither_border_effect,
                &self.mesh_dither_composite_effect,
            ] {
                if let Some(ref e) = eff {
                    e.SetInput(0, None::<&ID2D1Image>, true);
                }
            }
            if let Some(ref e) = self.mesh_dither_composite_effect {
                e.SetInput(1, None::<&ID2D1Image>, true);
            }
            self.mesh_dither_bound.set(false);
            for slot in &self.active_glow_slots {
                for eff in [
                    &slot.outer_blur_effect,
                    &slot.inner_blur_effect,
                    &slot.outer_alpha_effect,
                    &slot.inner_alpha_effect,
                ] {
                    if let Some(ref e) = eff {
                        e.SetInput(0, None::<&ID2D1Image>, true);
                    }
                }
            }
            self.d2d_device.ClearResources(0);
            if let Ok(dxgi3) = self.dxgi_device.cast::<IDXGIDevice3>() {
                dxgi3.Trim();
            }
        }
    }

    pub fn set_lyrics_bmp_track(&mut self, track_key: &str) {
        if self.lyrics_bmp_track != track_key {
            self.lyrics_bmp_track = track_key.to_string();
            self.clear_lyrics_line_cache();
        }
    }

    pub fn set_lyrics_blur_downsample(&mut self, enabled: bool) {
        let prev_scale = self.effective_lyrics_blur_scale();
        if enabled {
            self.lyrics_blur_downsample_explicit_off = false;
        } else if self.lyrics_blur_downsample {
            self.lyrics_blur_downsample_explicit_off = true;
        }
        self.lyrics_blur_downsample = enabled;
        if (self.effective_lyrics_blur_scale() - prev_scale).abs() > 0.005 {
            self.clear_lyrics_line_cache();
        }
    }

    /// Opt-in explicit setter distinguishing a user disabling downsample (`user_explicit = true`,
    /// which locks `1.0x` even on wide `>1400px` windows) from default startup (`false`).
    pub fn set_lyrics_blur_downsample_explicit(&mut self, enabled: bool, user_explicit: bool) {
        let prev_scale = self.effective_lyrics_blur_scale();
        self.lyrics_blur_downsample = enabled;
        self.lyrics_blur_downsample_explicit_off = user_explicit && !enabled;
        if (self.effective_lyrics_blur_scale() - prev_scale).abs() > 0.005 {
            self.clear_lyrics_line_cache();
        }
    }

    /// Adaptive lyrics offscreen blur resolution scale:
    /// - Wide windows (`> 1400 px`, e.g. 1440p/4K) automatically use `0.67x` (~2.2x fewer blur pixels & VRAM)
    ///   unless the user explicitly disabled downsampling.
    /// - Compact windows (`<= 1400 px`) use `0.75x` when power-save downsample is enabled, else `1.0x`.
    #[inline]
    pub fn effective_lyrics_blur_scale(&self) -> f32 {
        if self.lyrics_blur_downsample {
            if self.width_px > 1400 {
                0.67
            } else {
                0.75
            }
        } else if !self.lyrics_blur_downsample_explicit_off && self.width_px > 1400 {
            0.67
        } else {
            1.0
        }
    }

    /// Pre-bakes a crisp premultiplied offscreen bitmap for an inactive lyric line (main + bg + translation).
    /// MUST be called when clip/layer depth on `self.dc` is 0!
    /// Uses `effective_lyrics_blur_scale()` (`0.67x` on wide windows >1400px unless explicitly disabled,
    /// `0.75x` in compact power-save mode, else `1.0x`) at `96.0 DPI` for 100% DPI-invariance.
    pub fn ensure_lyrics_line_bitmap(
        &mut self,
        key: LyricsLineBmpKey,
        vocal_max_w: f32,
        total_h: f32,
        align: TextAlign,
        main_layout: &IDWriteTextLayout,
        bg_layout: Option<(&IDWriteTextLayout, f32)>,
        trans_layout: Option<(&IDWriteTextLayout, f32)>,
    ) {
        let scale = self.effective_lyrics_blur_scale();
        if let Some(existing) = self.lyrics_bmp_cache.get_touch(&key) {
            if (existing.scale - scale).abs() < 0.01 {
                return;
            }
            self.lyrics_bmp_cache.remove(&key);
        }
        if self.target_bitmap.is_none() {
            return;
        }

        let pad_dip = 24.0f32;
        let dip_w = (vocal_max_w + pad_dip * 2.0).clamp(64.0, 2400.0);
        let dip_h = (total_h + pad_dip * 2.0).clamp(32.0, 820.0);
        let px_w = ((dip_w * scale).ceil() as u32).clamp(32, 2400);
        let px_h = ((dip_h * scale).ceil() as u32).clamp(24, 880);

        unsafe {
            let props = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET,
                colorContext: std::mem::ManuallyDrop::new(None),
            };
            let Ok(bmp) = self.dc.CreateBitmap(
                D2D_SIZE_U {
                    width: px_w,
                    height: px_h,
                },
                None,
                0,
                &props,
            ) else {
                return;
            };

            let scale_xf = Matrix3x2 {
                M11: scale,
                M12: 0.0,
                M21: 0.0,
                M22: scale,
                M31: 0.0,
                M32: 0.0,
            };
            self.suspend_dirty_clip();
            self.dc.SetTarget(&bmp);
            self.dc.SetDpi(96.0, 96.0);
            self.dc
                .SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            if self.lyrics_subpixel_mode {
                self.dc
                    .SetTextRenderingParams(self.lyrics_text_params.as_ref());
            }
            self.dc.SetTransform(&scale_xf);
            self.dc.Clear(Some(&D2D1_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.0,
            }));

            self.draw_text_layout_subpixel(
                main_layout,
                pad_dip,
                pad_dip,
                Color::rgba(255, 255, 255, 1.0),
            );

            if let Some((bg_lay, bg_dy)) = bg_layout {
                // `Specs.backgroundVocalsDeselectedTransform = scale(0.9, 0.9)`
                let bg_scale = 0.90f32;
                let bg_piv_x = if align == TextAlign::Right {
                    pad_dip + vocal_max_w
                } else {
                    pad_dip
                };
                let bg_piv_y = pad_dip + bg_dy;
                let bg_xf = Matrix3x2 {
                    M11: bg_scale * scale,
                    M12: 0.0,
                    M21: 0.0,
                    M22: bg_scale * scale,
                    M31: bg_piv_x * (1.0 - bg_scale) * scale,
                    M32: bg_piv_y * (1.0 - bg_scale) * scale,
                };
                self.dc.SetTransform(&bg_xf);
                self.draw_text_layout_subpixel(
                    bg_lay,
                    pad_dip,
                    pad_dip + bg_dy,
                    Color::rgba(255, 255, 255, 0.72),
                );
                self.dc.SetTransform(&scale_xf);
            }

            if let Some((tr_lay, tr_dy)) = trans_layout {
                self.draw_text_layout_subpixel(
                    tr_lay,
                    pad_dip,
                    pad_dip + tr_dy,
                    Color::rgba(255, 255, 255, 0.68),
                );
            }

            if let Some(main_tgt) = self.active_draw_target() {
                let main_dpi = 96.0 * self.dpi_scale;
                self.dc.SetTarget(main_tgt);
                self.dc.SetDpi(main_dpi, main_dpi);
            }
            if self.lyrics_subpixel_mode {
                self.dc
                    .SetTextRenderingParams(self.lyrics_text_params.as_ref());
            }
            self.dc.SetTransform(&Matrix3x2::identity());
            self.resume_dirty_clip();

            let max_lines = if self.aggressive_memory_release { 18 } else { 44 };
            self.lyrics_bmp_cache.insert(
                key,
                CachedLyricsLineBmp {
                    bitmap: bmp,
                    blurred_bmp: None,
                    blurred_sigma_q: 0,
                    dip_w,
                    dip_h,
                    pad_dip,
                    scale,
                    written_at_flush_seq: self.dc_flush_seq.get(),
                },
                max_lines,
            );
            self.gpu_staging_dirty = true;
        }
    }

    /// Pre-bakes smooth GPU Gaussian depth-of-field blur (`0.5 DIP` increments, `BALANCED` kernel,
    /// `96 DPI` at adaptive scale) in Pass 1 using 2 ping-pong blur effect slots (`line_blur_effect` /
    /// `line_blur_effect_2`) so steady-state `blur_spring` transitions run with **0 `dc.Flush()` calls**!
    /// Returns `true` if a GPU blur pass ran (so caller can budget max bakes per frame).
    pub fn prepare_lyrics_line_blurred(&mut self, key: LyricsLineBmpKey, sigma_dip: f32) -> bool {
        if sigma_dip <= 0.04 || self.blur_effect.is_none() || self.target_bitmap.is_none() {
            return false;
        }
        // 0.5 DIP quantization bucket halves rebake churn during blur_spring transitions while remaining silky!
        let sigma_q = (sigma_dip.clamp(0.25, 24.0) * 2.0).round().max(1.0) as u16;
        let Some((src_bmp, existing_blurred, prev_q, dip_w, dip_h, scale, written_seq)) =
            self.lyrics_bmp_cache.get_touch(&key).map(|e| {
                (
                    e.bitmap.clone(),
                    e.blurred_bmp.clone(),
                    e.blurred_sigma_q,
                    e.dip_w,
                    e.dip_h,
                    e.scale,
                    e.written_at_flush_seq,
                )
            })
        else {
            return false;
        };
        if existing_blurred.is_some() && prev_q == sigma_q {
            return false;
        }

        let b_px_w = ((dip_w * scale).ceil() as u32).clamp(32, 2400);
        let b_px_h = ((dip_h * scale).ceil() as u32).clamp(24, 720);
        let sigma_px = ((sigma_q as f32) * 0.5) * scale;

        unsafe {
            let target_bmp = if let Some(prev_b) = existing_blurred {
                let sz = prev_b.GetPixelSize();
                if sz.width == b_px_w && sz.height == b_px_h {
                    Some(prev_b)
                } else {
                    None
                }
            } else {
                None
            };

            let b_bmp = match target_bmp {
                Some(b) => b,
                None => {
                    let props = D2D1_BITMAP_PROPERTIES1 {
                        pixelFormat: D2D1_PIXEL_FORMAT {
                            format: DXGI_FORMAT_B8G8R8A8_UNORM,
                            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                        },
                        dpiX: 96.0,
                        dpiY: 96.0,
                        bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET,
                        colorContext: std::mem::ManuallyDrop::new(None),
                    };
                    let Ok(b) = self.dc.CreateBitmap(
                        D2D_SIZE_U {
                            width: b_px_w,
                            height: b_px_h,
                        },
                        None,
                        0,
                        &props,
                    ) else {
                        return false;
                    };
                    self.gpu_staging_dirty = true;
                    b
                }
            };

            // Pick dedicated effect slot 0 or 1 so up to 2 steady-state line bakes/frame run with
            // ZERO `dc.Flush()`! Only flush if `src_bmp` was newly rasterized since the last Flush/EndDraw
            // (D2D1 Target->Effect barrier) or a 3rd+ bake reuses an already-queued effect instance.
            let slot_idx = self.line_blur_slot_cursor.get();
            let src_needs_flush = written_seq == self.dc_flush_seq.get();
            let need_flush_for_reuse =
                slot_idx >= 2 || (slot_idx == 1 && self.line_blur_effect_2.is_none());
            if src_needs_flush || need_flush_for_reuse {
                self.flush_dc();
            }
            let blur_opt = if slot_idx % 2 == 1 {
                self.line_blur_effect_2
                    .as_ref()
                    .or(self.line_blur_effect.as_ref())
                    .or(self.blur_effect.as_ref())
            } else {
                self.line_blur_effect.as_ref().or(self.blur_effect.as_ref())
            };
            let Some(ref blur) = blur_opt else {
                return false;
            };
            blur.SetInput(0, &src_bmp, true);
            let _ = blur.SetValue(
                D2D1_GAUSSIANBLUR_PROP_STANDARD_DEVIATION.0 as u32,
                D2D1_PROPERTY_TYPE_FLOAT,
                &sigma_px.to_le_bytes(),
            );
            let opt = D2D1_GAUSSIANBLUR_OPTIMIZATION_BALANCED.0 as u32;
            let _ = blur.SetValue(
                D2D1_GAUSSIANBLUR_PROP_OPTIMIZATION.0 as u32,
                D2D1_PROPERTY_TYPE_UINT32,
                &opt.to_le_bytes(),
            );
            let border = D2D1_BORDER_MODE_SOFT.0 as u32;
            let _ = blur.SetValue(
                D2D1_GAUSSIANBLUR_PROP_BORDER_MODE.0 as u32,
                D2D1_PROPERTY_TYPE_UINT32,
                &border.to_le_bytes(),
            );

            self.suspend_dirty_clip();
            self.dc.SetTarget(&b_bmp);
            self.dc.SetDpi(96.0, 96.0);
            self.dc.SetTransform(&Matrix3x2::identity());
            self.dc.Clear(Some(&D2D1_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.0,
            }));
            if let Ok(out_img) = blur.GetOutput() {
                self.dc.DrawImage(
                    &out_img,
                    Some(&pt2(0.0, 0.0)),
                    None,
                    D2D1_INTERPOLATION_MODE_LINEAR,
                    D2D1_COMPOSITE_MODE_SOURCE_OVER,
                );
            }
            self.line_blur_slot_cursor.set(slot_idx.saturating_add(1));

            if let Some(main_tgt) = self.active_draw_target() {
                self.dc.SetTarget(main_tgt);
                let dpi = 96.0 * self.dpi_scale;
                self.dc.SetDpi(dpi, dpi);
            }
            self.dc.SetTransform(&Matrix3x2::identity());
            self.resume_dirty_clip();

            if let Some(entry) = self.lyrics_bmp_cache.get_mut_peek(&key) {
                entry.blurred_bmp = Some(b_bmp);
                entry.blurred_sigma_q = sigma_q;
            }
        }
        true
    }

    /// Draws a pre-baked (`96 DPI`) blurred lyric line cleanly mapped onto exact DIP bounds
    /// with zero live blur and zero `PushLayer` in Pass 2!
    pub fn draw_cached_lyrics_line_blurred(
        &self,
        key: LyricsLineBmpKey,
        origin_x: f32,
        screen_y: f32,
        sigma_dip: f32,
        alpha: f32,
    ) -> bool {
        let Some(entry) = self.lyrics_bmp_cache.get_peek(&key) else {
            return false;
        };
        let a = alpha.clamp(0.0, 1.0);
        if a <= 0.004 {
            return true;
        }
        let dst = RectF::new(
            origin_x - entry.pad_dip,
            screen_y - entry.pad_dip,
            entry.dip_w,
            entry.dip_h,
        );
        unsafe {
            let bmp_ref = if sigma_dip > 0.04 {
                entry.blurred_bmp.as_ref().unwrap_or(&entry.bitmap)
            } else {
                &entry.bitmap
            };
            self.dc.DrawBitmap(
                bmp_ref,
                Some(&to_d2d_rect(dst)),
                a,
                D2D1_INTERPOLATION_MODE_LINEAR,
                None,
                None,
            );
            true
        }
    }

    /// Begins offscreen glyph emission capture into `active_glow_slots[slot]` (0 or 1).
    /// Uses native `1.0x` DIP resolution at `96.0 DPI` so emphasized glow has crisp optical smooth
    /// falloff with zero magnification mosaic across 100%..300% monitors.
    pub fn begin_active_lyrics_glow_slot(
        &mut self,
        slot: usize,
        vocal_max_w: f32,
        total_h: f32,
    ) -> Option<f32> {
        if slot >= 2 || self.target_bitmap.is_none() {
            return None;
        }
        let pad_dip = 56.0f32;
        let dip_w = (vocal_max_w + pad_dip * 2.0).clamp(64.0, 2600.0);
        let dip_h = (total_h + pad_dip * 2.0).clamp(48.0, 860.0);
        // Always render active-line glyph glow at full 1.0x native DIP resolution (unaffected by
        // `VisualRenderTier`, matching v0.3.0 optical bloom fidelity).
        let scale = Self::active_glow_scale_for_tier(self.visual_render_tier);
        let req_px_w = ((dip_w * scale).ceil() as u32).clamp(64, 2560);
        let req_px_h = ((dip_h * scale).ceil() as u32).clamp(48, 896);

        unsafe {
            let need_alloc = {
                let s = &self.active_glow_slots[slot];
                s.bitmap.is_none()
                    || s.baked_bitmap.is_none()
                    || req_px_w > s.alloc_w
                    || req_px_h > s.alloc_h
            };
            if need_alloc {
                let alloc_w = ((req_px_w + 127) & !127).clamp(128, 2560);
                let alloc_h = ((req_px_h + 63) & !63).clamp(64, 896);
                let props = D2D1_BITMAP_PROPERTIES1 {
                    pixelFormat: D2D1_PIXEL_FORMAT {
                        format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                    },
                    dpiX: 96.0,
                    dpiY: 96.0,
                    bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET,
                    colorContext: std::mem::ManuallyDrop::new(None),
                };
                let bmp = self
                    .dc
                    .CreateBitmap(
                        D2D_SIZE_U {
                            width: alloc_w,
                            height: alloc_h,
                        },
                        None,
                        0,
                        &props,
                    )
                    .ok()?;
                let baked = self
                    .dc
                    .CreateBitmap(
                        D2D_SIZE_U {
                            width: alloc_w,
                            height: alloc_h,
                        },
                        None,
                        0,
                        &props,
                    )
                    .ok()?;
                self.active_glow_slots[slot].alloc_w = alloc_w;
                self.active_glow_slots[slot].alloc_h = alloc_h;
                self.active_glow_slots[slot].bitmap = Some(bmp);
                self.active_glow_slots[slot].baked_bitmap = Some(baked);
                self.gpu_staging_dirty = true;
            }

            self.active_glow_slots[slot].used_dip_w = dip_w;
            self.active_glow_slots[slot].used_dip_h = dip_h;
            self.active_glow_slots[slot].pad_dip = pad_dip;
            self.aurora_opt.set_glow_slot_scale(slot, scale);
            self.offscreen_base_scale = scale;

            if self.active_glow_slots[slot].bitmap.is_none() {
                return None;
            }
            self.suspend_dirty_clip();
            let bmp_ref = self.active_glow_slots[slot].bitmap.as_ref()?;
            self.dc.SetTarget(bmp_ref);
            self.dc.SetDpi(96.0, 96.0);
            self.dc
                .SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            if self.lyrics_subpixel_mode {
                self.dc
                    .SetTextRenderingParams(self.lyrics_text_params.as_ref());
            }
            self.reset_transform();
            self.dc.Clear(Some(&D2D1_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.0,
            }));
        }
        Some(pad_dip)
    }

    /// Active-line glow emission resolution scale (always `1.0x`, decoupled from `VisualRenderTier`).
    #[inline]
    pub(in crate::d2d_renderer) fn active_glow_scale_for_tier(_tier: VisualRenderTier) -> f32 {
        1.0
    }

    pub fn end_active_lyrics_glow_slot(&mut self) {
        self.offscreen_base_scale = 1.0;
        unsafe {
            let restored = if let Some(main_tgt) = self.active_draw_target() {
                self.dc.SetTarget(main_tgt);
                let dpi = 96.0 * self.dpi_scale;
                self.dc.SetDpi(dpi, dpi);
                true
            } else {
                false
            };
            if self.lyrics_subpixel_mode {
                self.dc
                    .SetTextRenderingParams(self.lyrics_text_params.as_ref());
            } else {
                self.dc
                    .SetTextRenderingParams(None::<&IDWriteRenderingParams>);
            }
            self.dc.SetTransform(&Matrix3x2::identity());
            if restored {
                self.resume_dirty_clip();
            }
        }
    }

    /// Finishes Pass 1 emission capture and pre-bakes smooth dual-sigma `1.0x` (`96 DPI`) optical
    /// bloom using dedicated per-slot outer/inner blur + ColorMatrix opacity effects (`0 dc.Flush()`
    /// calls across both active glow slots; `SetTarget` provides the GPU RT barrier automatically!).
    pub fn finish_and_bake_active_lyrics_glow_slot(
        &mut self,
        slot: usize,
        inner_sigma: f32,
        inner_alpha: f32,
        outer_sigma: f32,
        outer_alpha: f32,
    ) -> bool {
        if slot >= 2 {
            self.end_active_lyrics_glow_slot();
            return false;
        }
        let scale = self.aurora_opt.glow_slot_scale(slot);
        let s = &self.active_glow_slots[slot];
        let dedicated_outer = s.outer_blur_effect.is_some() && s.outer_alpha_effect.is_some();
        let dedicated_inner = s.inner_blur_effect.is_some() && s.inner_alpha_effect.is_some();
        let outer_blur_opt = s.outer_blur_effect.as_ref().or(self.glow_blur_effect.as_ref());
        let outer_alpha_opt = s
            .outer_alpha_effect
            .as_ref()
            .or(self.glow_outer_alpha_effect.as_ref());
        let inner_blur_opt = s
            .inner_blur_effect
            .as_ref()
            .or(self.glow_inner_blur_effect.as_ref());
        let inner_alpha_opt = s
            .inner_alpha_effect
            .as_ref()
            .or(self.glow_inner_alpha_effect.as_ref());
        let (Some(ref src_bmp), Some(ref baked_bmp), Some(outer_blur)) =
            (&s.bitmap, &s.baked_bitmap, outer_blur_opt)
        else {
            self.end_active_lyrics_glow_slot();
            return false;
        };

        // Pixel-space bake rect (`used_dip * scale`) at 96 DPI.
        let full_rc = D2D_RECT_F {
            left: 0.0,
            top: 0.0,
            right: (s.used_dip_w * scale).min(s.alloc_w as f32),
            bottom: (s.used_dip_h * scale).min(s.alloc_h as f32),
        };
        let outer_sig = outer_sigma.clamp(4.5, 22.0) * scale;
        let inner_sig = inner_sigma.clamp(2.4, 8.5) * scale;
        let oa = outer_alpha.clamp(0.0, 0.48);
        let ia = inner_alpha.clamp(0.0, 0.36);

        // Note: Direct2D `CLSID_D2D1ColorMatrix` defaults to `D2D1_COLORMATRIX_ALPHA_MODE_PREMULTIPLIED`,
        // which un-premultiplies RGB, multiplies by the 5x4 matrix, and re-premultiplies by the new A.
        // Keeping RGB diagonals at 1.0 and scaling only M44 by `a` preserves pure white optical bloom
        // at exact linear intensity `a` (avoiding `a^2` darkening/graying).
        let build_alpha_mat_bytes = |a: f32| -> [u8; 80] {
            let m: [f32; 20] = [
                1.0, 0.0, 0.0, 0.0,
                0.0, 1.0, 0.0, 0.0,
                0.0, 0.0, 1.0, 0.0,
                0.0, 0.0, 0.0, a,
                0.0, 0.0, 0.0, 0.0,
            ];
            let mut bytes = [0u8; 80];
            for (i, f) in m.iter().enumerate() {
                bytes[i * 4..(i + 1) * 4].copy_from_slice(&f.to_le_bytes());
            }
            bytes
        };

        unsafe {
            // No explicit `Flush` needed before sampling `src_bmp`: switching `SetTarget` away from it
            // makes Direct2D resolve the Pass 1 glyph emission before the GaussianBlur reads it.
            self.suspend_dirty_clip();
            self.dc.SetTarget(baked_bmp);
            self.dc.SetDpi(96.0, 96.0);
            self.dc.SetTransform(&Matrix3x2::identity());
            self.dc.Clear(Some(&D2D1_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.0,
            }));

            let opt = D2D1_GAUSSIANBLUR_OPTIMIZATION_BALANCED.0 as u32;
            let border = D2D1_BORDER_MODE_SOFT.0 as u32;

            // Pass A: Soft wide atmospheric bloom (per-slot `outer_blur_effect` + exact `oa` attenuation)
            if oa > 0.02 {
                outer_blur.SetInput(0, src_bmp, true);
                let _ = outer_blur.SetValue(
                    D2D1_GAUSSIANBLUR_PROP_OPTIMIZATION.0 as u32,
                    D2D1_PROPERTY_TYPE_UINT32,
                    &opt.to_le_bytes(),
                );
                let _ = outer_blur.SetValue(
                    D2D1_GAUSSIANBLUR_PROP_BORDER_MODE.0 as u32,
                    D2D1_PROPERTY_TYPE_UINT32,
                    &border.to_le_bytes(),
                );
                let _ = outer_blur.SetValue(
                    D2D1_GAUSSIANBLUR_PROP_STANDARD_DEVIATION.0 as u32,
                    D2D1_PROPERTY_TYPE_FLOAT,
                    &outer_sig.to_le_bytes(),
                );
                if let (Some(alpha_eff), Ok(blur_out)) = (outer_alpha_opt, outer_blur.GetOutput()) {
                    alpha_eff.SetInput(0, &blur_out, true);
                    let mat_b = build_alpha_mat_bytes(oa);
                    let _ = alpha_eff.SetValue(
                        D2D1_COLORMATRIX_PROP_COLOR_MATRIX.0 as u32,
                        D2D1_PROPERTY_TYPE_BLOB,
                        &mat_b,
                    );
                    if let Ok(out_img) = alpha_eff.GetOutput() {
                        self.dc.DrawImage(
                            &out_img,
                            Some(&pt2(0.0, 0.0)),
                            Some(&full_rc),
                            D2D1_INTERPOLATION_MODE_LINEAR,
                            D2D1_COMPOSITE_MODE_SOURCE_OVER,
                        );
                    }
                } else if let Ok(out_img) = outer_blur.GetOutput() {
                    let lp = D2D1_LAYER_PARAMETERS1 {
                        contentBounds: full_rc,
                        geometricMask: std::mem::ManuallyDrop::new(None),
                        maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                        maskTransform: Matrix3x2::identity(),
                        opacity: oa,
                        opacityBrush: std::mem::ManuallyDrop::new(None),
                        layerOptions: D2D1_LAYER_OPTIONS1_NONE,
                    };
                    self.dc.PushLayer(&lp, None);
                    self.dc.DrawImage(
                        &out_img,
                        Some(&pt2(0.0, 0.0)),
                        Some(&full_rc),
                        D2D1_INTERPOLATION_MODE_LINEAR,
                        D2D1_COMPOSITE_MODE_SOURCE_OVER,
                    );
                    self.dc.PopLayer();
                }
            }

            // Pass B: Smooth tight inner halo (per-slot `inner_blur_effect` + exact `ia` attenuation!)
            if ia > 0.02 {
                let inner_blur = inner_blur_opt.unwrap_or(outer_blur);
                if inner_blur_opt.is_none() {
                    let _ = self.dc.Flush(None, None);
                }
                inner_blur.SetInput(0, src_bmp, true);
                let _ = inner_blur.SetValue(
                    D2D1_GAUSSIANBLUR_PROP_OPTIMIZATION.0 as u32,
                    D2D1_PROPERTY_TYPE_UINT32,
                    &opt.to_le_bytes(),
                );
                let _ = inner_blur.SetValue(
                    D2D1_GAUSSIANBLUR_PROP_BORDER_MODE.0 as u32,
                    D2D1_PROPERTY_TYPE_UINT32,
                    &border.to_le_bytes(),
                );
                let _ = inner_blur.SetValue(
                    D2D1_GAUSSIANBLUR_PROP_STANDARD_DEVIATION.0 as u32,
                    D2D1_PROPERTY_TYPE_FLOAT,
                    &inner_sig.to_le_bytes(),
                );
                // Use SOURCE_OVER (never additive PLUS) so dense CJK Kanji/Hanzi inner strokes never blow out to solid white!
                let comp_mode = D2D1_COMPOSITE_MODE_SOURCE_OVER;
                if let (Some(alpha_eff), Ok(blur_out)) = (inner_alpha_opt, inner_blur.GetOutput()) {
                    alpha_eff.SetInput(0, &blur_out, true);
                    let mat_b = build_alpha_mat_bytes(ia);
                    let _ = alpha_eff.SetValue(
                        D2D1_COLORMATRIX_PROP_COLOR_MATRIX.0 as u32,
                        D2D1_PROPERTY_TYPE_BLOB,
                        &mat_b,
                    );
                    if let Ok(in_img) = alpha_eff.GetOutput() {
                        self.dc.DrawImage(
                            &in_img,
                            Some(&pt2(0.0, 0.0)),
                            Some(&full_rc),
                            D2D1_INTERPOLATION_MODE_LINEAR,
                            comp_mode,
                        );
                    }
                } else if let Ok(in_img) = inner_blur.GetOutput() {
                    let lp = D2D1_LAYER_PARAMETERS1 {
                        contentBounds: full_rc,
                        geometricMask: std::mem::ManuallyDrop::new(None),
                        maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                        maskTransform: Matrix3x2::identity(),
                        opacity: ia,
                        opacityBrush: std::mem::ManuallyDrop::new(None),
                        layerOptions: D2D1_LAYER_OPTIONS1_NONE,
                    };
                    self.dc.PushLayer(&lp, None);
                    self.dc.DrawImage(
                        &in_img,
                        Some(&pt2(0.0, 0.0)),
                        Some(&full_rc),
                        D2D1_INTERPOLATION_MODE_LINEAR,
                        comp_mode,
                    );
                    self.dc.PopLayer();
                }
            }
            // Only flush when falling back to shared glow effects across slots!
            if !(dedicated_outer && dedicated_inner) {
                let _ = self.dc.Flush(None, None);
            }
        }
        self.end_active_lyrics_glow_slot();
        true
    }

    /// Composites a pre-baked Pass 1 active-line glyph glow bitmap (`96 DPI`, `1.0x`) in Pass 2
    /// with a single additive `DrawImage` call (`D2D1_COMPOSITE_MODE_PLUS`, `LINEAR`, zero live blur/PushLayer).
    #[allow(clippy::too_many_arguments)]
    pub fn composite_active_lyrics_glow_slot(
        &self,
        slot: usize,
        origin_x: f32,
        screen_y: f32,
        _inner_sigma: f32,
        _inner_alpha: f32,
        _outer_sigma: f32,
        _outer_alpha: f32,
    ) {
        if slot >= 2 {
            return;
        }
        let s = &self.active_glow_slots[slot];
        let Some(ref baked) = s.baked_bitmap else {
            return;
        };
        let scale = self.aurora_opt.glow_slot_scale(slot).max(0.05);
        let inv = 1.0 / scale;
        let dst_x = origin_x - s.pad_dip;
        let dst_y = screen_y - s.pad_dip;
        let full_rc = D2D_RECT_F {
            left: 0.0,
            top: 0.0,
            right: (s.used_dip_w * scale).min(s.alloc_w as f32),
            bottom: (s.used_dip_h * scale).min(s.alloc_h as f32),
        };
        unsafe {
            let mut cur_xf = Matrix3x2::identity();
            self.dc.GetTransform(&mut cur_xf);
            // Compose `Scale(1/scale) * Translate(dst_x, dst_y) * cur_xf` in D2D row-vector order
            // (exact 1:1 DIP at `scale == 1.0`; Eco's half-res bloom is upsampled to full size).
            let glow_xf = Matrix3x2 {
                M11: cur_xf.M11 * inv,
                M12: cur_xf.M12 * inv,
                M21: cur_xf.M21 * inv,
                M22: cur_xf.M22 * inv,
                M31: dst_x * cur_xf.M11 + dst_y * cur_xf.M21 + cur_xf.M31,
                M32: dst_x * cur_xf.M12 + dst_y * cur_xf.M22 + cur_xf.M32,
            };
            self.dc.SetTransform(&glow_xf);
            // Use SOURCE_OVER behind foreground crisp glyphs so bright aurora covers + dense CJK
            // ideographs retain strong stroke contrast and never clip to unreadable pure white!
            self.dc.DrawImage(
                baked,
                Some(&pt2(0.0, 0.0)),
                Some(&full_rc),
                D2D1_INTERPOLATION_MODE_LINEAR,
                D2D1_COMPOSITE_MODE_SOURCE_OVER,
            );
            self.dc.SetTransform(&cur_xf);
        }
    }

    #[inline]
    pub(in crate::d2d_renderer) fn active_draw_target(&self) -> Option<&ID2D1Bitmap1> {
        if self.in_lyrics_transition_sheet {
            self.lyrics_trans_fg_bmp
                .as_ref()
                .or(self.target_bitmap.as_ref())
        } else {
            self.target_bitmap.as_ref()
        }
    }

    pub fn release_lyrics_transition_surfaces(&mut self) {
        self.in_lyrics_transition_sheet = false;
        unsafe {
            // CRITICAL: unbind effect graph inputs BEFORE dropping transition bitmaps so D2D COM
            // effects do not permanently pin full-screen VRAM surfaces!
            if let Some(ref eff) = self.trans_bg_blur_effect {
                eff.SetInput(0, None, true);
            }
            if let Some(ref eff) = self.trans_fg_blur_effect {
                eff.SetInput(0, None, true);
            }
        }
        if self.lyrics_trans_bg_96.is_none()
            && self.lyrics_trans_fg_bmp.is_none()
            && self.lyrics_trans_half_bg.is_none()
            && self.lyrics_trans_half_fg.is_none()
        {
            return;
        }
        self.lyrics_trans_bg_96 = None;
        self.lyrics_trans_fg_bmp = None;
        self.lyrics_trans_half_bg = None;
        self.lyrics_trans_half_fg = None;
        self.lyrics_trans_w = 0;
        self.lyrics_trans_h = 0;
        self.lyrics_trans_half_w = 0;
        self.lyrics_trans_half_h = 0;
        self.gpu_staging_dirty = true;
    }

    pub(in crate::d2d_renderer) fn ensure_lyrics_transition_surfaces(&mut self) -> bool {
        let w = self.width_px.max(64);
        let h = self.height_px.max(64);
        let half_w = (w / 2).max(32);
        let half_h = (h / 2).max(32);
        if self.lyrics_trans_w == w
            && self.lyrics_trans_h == h
            && self.lyrics_trans_half_w == half_w
            && self.lyrics_trans_half_h == half_h
            && self.lyrics_trans_bg_96.is_some()
            && self.lyrics_trans_fg_bmp.is_some()
            && self.lyrics_trans_half_bg.is_some()
            && self.lyrics_trans_half_fg.is_some()
        {
            return true;
        }
        let main_dpi = 96.0 * self.dpi_scale;
        unsafe {
            let props_96 = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                bitmapOptions: D2D1_BITMAP_OPTIONS_NONE,
                colorContext: std::mem::ManuallyDrop::new(None),
            };
            let props_fg = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: main_dpi,
                dpiY: main_dpi,
                bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET,
                colorContext: std::mem::ManuallyDrop::new(None),
            };
            let props_half = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET,
                colorContext: std::mem::ManuallyDrop::new(None),
            };
            let sz = D2D_SIZE_U { width: w, height: h };
            let hsz = D2D_SIZE_U {
                width: half_w,
                height: half_h,
            };
            let (Ok(bg96), Ok(fg), Ok(hbg), Ok(hfg)) = (
                self.dc.CreateBitmap(sz, None, 0, &props_96),
                self.dc.CreateBitmap(sz, None, 0, &props_fg),
                self.dc.CreateBitmap(hsz, None, 0, &props_half),
                self.dc.CreateBitmap(hsz, None, 0, &props_half),
            ) else {
                return false;
            };
            self.lyrics_trans_bg_96 = Some(bg96);
            self.lyrics_trans_fg_bmp = Some(fg);
            self.lyrics_trans_half_bg = Some(hbg);
            self.lyrics_trans_half_fg = Some(hfg);
            self.lyrics_trans_w = w;
            self.lyrics_trans_h = h;
            self.lyrics_trans_half_w = half_w;
            self.lyrics_trans_half_h = half_h;
            self.gpu_staging_dirty = true;
            true
        }
    }

    /// Smoothly blurs the already-rendered main UI on `target_bitmap` during Lyrics open/close
    /// transitions at **0.5x resolution** (4x fewer blur pixels, 1 flush instead of 2, `96 DPI -> 96 DPI`
    /// for 100% DPI-invariance, zero edge halo via `BORDER_MODE_HARD`).
    pub fn blur_current_backbuffer_in_place(&mut self, sigma_dip: f32) {
        if sigma_dip <= 0.25 || self.target_bitmap.is_none() {
            return;
        }
        if !self.ensure_lyrics_transition_surfaces() {
            return;
        }
        let Some(ref blur) = self
            .trans_bg_blur_effect
            .as_ref()
            .or(self.blur_effect.as_ref())
        else {
            return;
        };
        let (Some(ref main_tgt), Some(ref bg96), Some(ref half_bg)) = (
            &self.target_bitmap,
            &self.lyrics_trans_bg_96,
            &self.lyrics_trans_half_bg,
        ) else {
            return;
        };
        let main_dpi = 96.0 * self.dpi_scale;
        let w_px = self.width_px as f32;
        let h_px = self.height_px as f32;
        let half_w = self.lyrics_trans_half_w.max(1) as f32;
        let half_h = self.lyrics_trans_half_h.max(1) as f32;
        let sigma_half = (sigma_dip * self.dpi_scale * 0.5).clamp(0.4, 21.0);
        let full_px = D2D_RECT_F {
            left: 0.0,
            top: 0.0,
            right: w_px,
            bottom: h_px,
        };
        let half_rc = D2D_RECT_F {
            left: 0.0,
            top: 0.0,
            right: half_w,
            bottom: half_h,
        };
        unsafe {
            // Flush all queued main UI draws (sidebar, top nav, miniplayer) into `main_tgt`
            // BEFORE `CopyFromBitmap` executes on the GPU copy queue!
            self.flush_dc();
            if bg96.CopyFromBitmap(None, main_tgt, None).is_err() {
                return;
            }
            self.suspend_dirty_clip();

            // 1. Hardware 0.5x downsample into `half_bg`
            blur.SetInput(0, None::<&ID2D1Image>, true);
            self.dc.SetTarget(half_bg);
            self.dc.SetDpi(96.0, 96.0);
            self.dc.SetTransform(&Matrix3x2::identity());
            self.dc.DrawBitmap(
                bg96,
                Some(&half_rc),
                1.0,
                D2D1_INTERPOLATION_MODE_LINEAR,
                Some(&full_px),
                None,
            );
            // Commit `half_bg` before `trans_bg_blur_effect` (ID2D1Effect) reads it!
            self.flush_dc();

            // 2. Blur at 0.5x (4x fewer pixels!) and upscale straight onto `main_tgt`
            self.dc.SetTarget(main_tgt);
            self.dc.SetDpi(96.0, 96.0);
            self.dc.SetTransform(&Matrix3x2 {
                M11: w_px / half_w,
                M12: 0.0,
                M21: 0.0,
                M22: h_px / half_h,
                M31: 0.0,
                M32: 0.0,
            });
            blur.SetInput(0, half_bg, true);
            let _ = blur.SetValue(
                D2D1_GAUSSIANBLUR_PROP_STANDARD_DEVIATION.0 as u32,
                D2D1_PROPERTY_TYPE_FLOAT,
                &sigma_half.to_le_bytes(),
            );
            let opt = D2D1_GAUSSIANBLUR_OPTIMIZATION_SPEED.0 as u32;
            let _ = blur.SetValue(
                D2D1_GAUSSIANBLUR_PROP_OPTIMIZATION.0 as u32,
                D2D1_PROPERTY_TYPE_UINT32,
                &opt.to_le_bytes(),
            );
            let border = D2D1_BORDER_MODE_HARD.0 as u32;
            let _ = blur.SetValue(
                D2D1_GAUSSIANBLUR_PROP_BORDER_MODE.0 as u32,
                D2D1_PROPERTY_TYPE_UINT32,
                &border.to_le_bytes(),
            );
            if let Ok(out_img) = blur.GetOutput() {
                self.dc.DrawImage(
                    &out_img,
                    Some(&pt2(0.0, 0.0)),
                    Some(&half_rc),
                    D2D1_INTERPOLATION_MODE_LINEAR,
                    windows::Win32::Graphics::Direct2D::Common::D2D1_COMPOSITE_MODE_SOURCE_COPY,
                );
            }
            self.dc.SetDpi(main_dpi, main_dpi);
            self.dc.SetTransform(&Matrix3x2::identity());
            self.resume_dirty_clip();
        }
    }

    /// Binds an offscreen native-DPI target so the entire Lyrics overlay can be rendered as one
    /// unified sheet (after Pass 1 caches are pre-baked at depth 0!) and composited with true
    /// opacity fade + 0.5x Gaussian blur.
    pub fn begin_lyrics_transition_sheet(&mut self) -> bool {
        if self.target_bitmap.is_none() || !self.ensure_lyrics_transition_surfaces() {
            return false;
        }
        let Some(ref fg) = self.lyrics_trans_fg_bmp else {
            return false;
        };
        let main_dpi = 96.0 * self.dpi_scale;
        unsafe {
            self.suspend_dirty_clip();
            self.dc.SetTarget(fg);
            self.dc.SetDpi(main_dpi, main_dpi);
            self.dc.SetTransform(&Matrix3x2::identity());
            self.dc.Clear(Some(&D2D1_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.0,
            }));
        }
        self.in_lyrics_transition_sheet = true;
        true
    }

    /// Restores `target_bitmap` at layer depth 0 and composites the captured Lyrics sheet with
    /// unified opacity fade (`alpha`), **0.5x Gaussian blur** (`blur_sigma_dip`), vertical slide
    /// (`slide_y_dip`), subtle centered scale, and rounded-corner geometric mask (zero `CopyFromBitmap`,
    /// zero `dc.Flush()`, 4x fewer blur pixels!).
    pub fn end_and_composite_lyrics_transition_sheet(
        &mut self,
        alpha: f32,
        blur_sigma_dip: f32,
        slide_y_dip: f32,
        scale: f32,
        corner_radius_dip: f32,
        is_maximized: bool,
    ) {
        self.in_lyrics_transition_sheet = false;
        let main_dpi = 96.0 * self.dpi_scale;
        let a = alpha.clamp(0.0, 1.0);
        let sc = scale.clamp(0.85, 1.08);
        let w_px = self.width_px as f32;
        let h_px = self.height_px as f32;
        let slide_px = slide_y_dip * self.dpi_scale;

        unsafe {
            self.suspend_dirty_clip();
            let Some(ref main_tgt) = self.target_bitmap else {
                return;
            };
            let Some(ref fg_bmp) = self.lyrics_trans_fg_bmp else {
                self.dc.SetTarget(main_tgt);
                self.dc.SetDpi(main_dpi, main_dpi);
                self.dc.SetTransform(&Matrix3x2::identity());
                self.resume_dirty_clip();
                return;
            };
            if a <= 0.004 {
                self.dc.SetTarget(main_tgt);
                self.dc.SetDpi(main_dpi, main_dpi);
                self.dc.SetTransform(&Matrix3x2::identity());
                self.resume_dirty_clip();
                return;
            }

            let half_w = self.lyrics_trans_half_w.max(1) as f32;
            let half_h = self.lyrics_trans_half_h.max(1) as f32;
            let half_rc = D2D_RECT_F {
                left: 0.0,
                top: 0.0,
                right: half_w,
                bottom: half_h,
            };
            let full_px = D2D_RECT_F {
                left: 0.0,
                top: 0.0,
                right: w_px,
                bottom: h_px,
            };

            let want_half_blur = blur_sigma_dip > 0.25
                && self.lyrics_trans_half_fg.is_some()
                && self
                    .trans_fg_blur_effect
                    .as_ref()
                    .or(self.blur_effect.as_ref())
                    .is_some();

            // 1. When blurring, hardware-downsample `fg_bmp` directly into `half_fg` and flush before Effect read
            if want_half_blur {
                if let Some(ref eff) = self.trans_fg_blur_effect {
                    eff.SetInput(0, None::<&ID2D1Image>, true);
                }
                if let Some(ref half_fg) = self.lyrics_trans_half_fg {
                    self.dc.SetTarget(half_fg);
                    self.dc.SetDpi(96.0, 96.0);
                    self.dc.SetTransform(&Matrix3x2::identity());
                    self.dc.Clear(Some(&D2D1_COLOR_F {
                        r: 0.0,
                        g: 0.0,
                        b: 0.0,
                        a: 0.0,
                    }));
                    self.dc.DrawBitmap(
                        fg_bmp,
                        Some(&half_rc),
                        1.0,
                        D2D1_INTERPOLATION_MODE_LINEAR,
                        None,
                        None,
                    );
                    self.flush_dc();
                }
            }

            self.dc.SetTarget(main_tgt);
            self.dc.SetDpi(96.0, 96.0);
            self.dc.SetTransform(&Matrix3x2::identity());

            let cx = w_px * 0.5;
            let cy = h_px * 0.5;
            let sheet_xf = Matrix3x2 {
                M11: sc,
                M12: 0.0,
                M21: 0.0,
                M22: sc,
                M31: cx * (1.0 - sc),
                M32: cy * (1.0 - sc) + slide_px,
            };

            // Rounded-corner geometric mask matching window silhouette so the scaling/sliding
            // transition sheet NEVER exposes sharp 90° rectangular corners!
            let sheet_rad_dip = if is_maximized {
                (14.0 * (1.0 - a)).max(0.0)
            } else {
                corner_radius_dip.clamp(0.0, 36.0).max(10.0 * (1.0 - a))
            };
            let sheet_rad_px = sheet_rad_dip * self.dpi_scale;
            let (mask_geom, mask_xf): (Option<ID2D1Geometry>, Matrix3x2) = if sheet_rad_px > 0.5 {
                if let Some((unit_geom, qw, qh)) =
                    self.get_or_create_unit_squircle_geometry(w_px, h_px, sheet_rad_px)
                {
                    let local_xf = squircle::unit_squircle_to_rect_matrix(
                        RectF::new(0.0, 0.0, w_px, h_px),
                        qw,
                        qh,
                    );
                    (Some(unit_geom.into()), mat3x2_mul(&local_xf, &sheet_xf))
                } else {
                    (None, sheet_xf)
                }
            } else {
                (None, sheet_xf)
            };

            let params = D2D1_LAYER_PARAMETERS1 {
                contentBounds: full_px,
                geometricMask: std::mem::ManuallyDrop::new(mask_geom),
                maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                maskTransform: mask_xf,
                opacity: a,
                opacityBrush: std::mem::ManuallyDrop::new(None),
                layerOptions: D2D1_LAYER_OPTIONS1_NONE,
            };
            self.dc.PushLayer(&params, None);

            let mut drew_blurred = false;
            if want_half_blur {
                if let (Some(ref half_fg), Some(ref blur)) = (
                    &self.lyrics_trans_half_fg,
                    self.trans_fg_blur_effect
                        .as_ref()
                        .or(self.blur_effect.as_ref()),
                ) {
                    let ups_sheet_xf = Matrix3x2 {
                        M11: (w_px / half_w) * sc,
                        M12: 0.0,
                        M21: 0.0,
                        M22: (h_px / half_h) * sc,
                        M31: sheet_xf.M31,
                        M32: sheet_xf.M32,
                    };
                    self.dc.SetTransform(&ups_sheet_xf);
                    let sigma_half = (blur_sigma_dip * self.dpi_scale * 0.5).clamp(0.3, 18.0);
                    blur.SetInput(0, half_fg, true);
                    let _ = blur.SetValue(
                        D2D1_GAUSSIANBLUR_PROP_STANDARD_DEVIATION.0 as u32,
                        D2D1_PROPERTY_TYPE_FLOAT,
                        &sigma_half.to_le_bytes(),
                    );
                    let opt = D2D1_GAUSSIANBLUR_OPTIMIZATION_SPEED.0 as u32;
                    let _ = blur.SetValue(
                        D2D1_GAUSSIANBLUR_PROP_OPTIMIZATION.0 as u32,
                        D2D1_PROPERTY_TYPE_UINT32,
                        &opt.to_le_bytes(),
                    );
                    let border = D2D1_BORDER_MODE_HARD.0 as u32;
                    let _ = blur.SetValue(
                        D2D1_GAUSSIANBLUR_PROP_BORDER_MODE.0 as u32,
                        D2D1_PROPERTY_TYPE_UINT32,
                        &border.to_le_bytes(),
                    );
                    if let Ok(out_img) = blur.GetOutput() {
                        self.dc.DrawImage(
                            &out_img,
                            Some(&pt2(0.0, 0.0)),
                            Some(&half_rc),
                            D2D1_INTERPOLATION_MODE_LINEAR,
                            D2D1_COMPOSITE_MODE_SOURCE_OVER,
                        );
                        drew_blurred = true;
                    }
                }
            }
            if !drew_blurred {
                self.dc.SetTransform(&sheet_xf);
                self.dc.DrawBitmap(
                    fg_bmp,
                    Some(&full_px),
                    1.0,
                    D2D1_INTERPOLATION_MODE_LINEAR,
                    None,
                    None,
                );
            }

            self.dc.PopLayer();
            let _ = std::mem::ManuallyDrop::into_inner(params.geometricMask);
            self.dc.SetDpi(main_dpi, main_dpi);
            self.dc.SetTransform(&Matrix3x2::identity());
            self.resume_dirty_clip();
        }
    }

    pub fn release_row_fx_surfaces(&mut self) {
        if self.row_fx_slots.iter().all(|s| s.bitmap.is_none()) {
            return;
        }
        for s in &mut self.row_fx_slots {
            s.bitmap = None;
            s.alloc_w = 0;
            s.alloc_h = 0;
            s.used_dip_w = 0.0;
            s.used_dip_h = 0.0;
        }
        self.gpu_staging_dirty = true;
    }

    /// Begins offscreen playlist row capture for diff fade/blur animation at clip/layer depth == 0.
    /// Draws inside `(pad_dip, pad_dip)`..`(pad_dip + dip_w, pad_dip + dip_h)`.
    pub fn begin_row_fx_bake(&mut self, slot: usize, dip_w: f32, dip_h: f32) -> Option<f32> {
        if slot >= 24 || self.target_bitmap.is_none() {
            return None;
        }
        while self.row_fx_slots.len() <= slot {
            self.row_fx_slots.push(RowFxSlot::default());
        }
        let pad_dip = 18.0f32;
        let total_dip_w = (dip_w + pad_dip * 2.0).clamp(64.0, 2600.0);
        let total_dip_h = (dip_h + pad_dip * 2.0).clamp(32.0, 220.0);
        let scale = self.dpi_scale.max(1.0);
        let req_px_w = ((total_dip_w * scale).ceil() as u32).clamp(64, 4096);
        let req_px_h = ((total_dip_h * scale).ceil() as u32).clamp(32, 512);
        let dpi = 96.0 * scale;

        unsafe {
            let need_alloc = {
                let s = &self.row_fx_slots[slot];
                s.bitmap.is_none() || req_px_w > s.alloc_w || req_px_h > s.alloc_h
            };
            if need_alloc {
                let alloc_w = ((req_px_w + 255) & !255).clamp(256, 4096);
                let alloc_h = ((req_px_h + 63) & !63).clamp(64, 512);
                let props = D2D1_BITMAP_PROPERTIES1 {
                    pixelFormat: D2D1_PIXEL_FORMAT {
                        format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                    },
                    dpiX: dpi,
                    dpiY: dpi,
                    bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET,
                    colorContext: std::mem::ManuallyDrop::new(None),
                };
                let bmp = self
                    .dc
                    .CreateBitmap(
                        D2D_SIZE_U {
                            width: alloc_w,
                            height: alloc_h,
                        },
                        None,
                        0,
                        &props,
                    )
                    .ok()?;
                self.row_fx_slots[slot].alloc_w = alloc_w;
                self.row_fx_slots[slot].alloc_h = alloc_h;
                self.row_fx_slots[slot].bitmap = Some(bmp);
                self.gpu_staging_dirty = true;
            }
            self.row_fx_slots[slot].used_dip_w = total_dip_w;
            self.row_fx_slots[slot].used_dip_h = total_dip_h;
            self.row_fx_slots[slot].pad_dip = pad_dip;

            if self.row_fx_slots[slot].bitmap.is_none() {
                return None;
            }
            self.suspend_dirty_clip();
            let bmp_ref = self.row_fx_slots[slot].bitmap.as_ref()?;
            self.dc.SetTarget(bmp_ref);
            self.dc.SetDpi(dpi, dpi);
            self.dc.SetTransform(&Matrix3x2::identity());
            self.dc.Clear(Some(&D2D1_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.0,
            }));
        }
        Some(pad_dip)
    }

    pub fn end_row_fx_bake(&mut self) {
        self.end_active_lyrics_glow_slot();
    }

    pub fn draw_row_fx_blurred(&self, slot: usize, row_x: f32, row_y: f32, sigma: f32, alpha: f32) {
        let a = alpha.clamp(0.0, 1.0);
        if a <= 0.008 || slot >= self.row_fx_slots.len() {
            return;
        }
        let s = &self.row_fx_slots[slot];
        let Some(ref bmp) = s.bitmap else {
            return;
        };
        let dst_x = row_x - s.pad_dip;
        let dst_y = row_y - s.pad_dip;
        let src_rc = D2D_RECT_F {
            left: 0.0,
            top: 0.0,
            right: s.used_dip_w,
            bottom: s.used_dip_h,
        };
        unsafe {
            if sigma <= 0.25 || self.blur_effect.is_none() {
                let dst_rc = D2D_RECT_F {
                    left: dst_x,
                    top: dst_y,
                    right: dst_x + s.used_dip_w,
                    bottom: dst_y + s.used_dip_h,
                };
                self.dc.DrawBitmap(
                    bmp,
                    Some(&dst_rc),
                    a,
                    D2D1_INTERPOLATION_MODE_LINEAR,
                    Some(&src_rc),
                    None,
                );
                return;
            }
            let Some(ref blur) = self.blur_effect else {
                return;
            };
            blur.SetInput(0, bmp, true);
            let sig = sigma.clamp(0.25, 24.0);
            let _ = blur.SetValue(
                D2D1_GAUSSIANBLUR_PROP_STANDARD_DEVIATION.0 as u32,
                D2D1_PROPERTY_TYPE_FLOAT,
                &sig.to_le_bytes(),
            );
            let opt = D2D1_GAUSSIANBLUR_OPTIMIZATION_SPEED.0 as u32;
            let _ = blur.SetValue(
                D2D1_GAUSSIANBLUR_PROP_OPTIMIZATION.0 as u32,
                D2D1_PROPERTY_TYPE_UINT32,
                &opt.to_le_bytes(),
            );
            let border = D2D1_BORDER_MODE_SOFT.0 as u32;
            let _ = blur.SetValue(
                D2D1_GAUSSIANBLUR_PROP_BORDER_MODE.0 as u32,
                D2D1_PROPERTY_TYPE_UINT32,
                &border.to_le_bytes(),
            );
            if let Ok(out_img) = blur.GetOutput() {
                if a < 0.995 {
                    let bounds = RectF::new(
                        dst_x - 24.0,
                        dst_y - 24.0,
                        s.used_dip_w + 48.0,
                        s.used_dip_h + 48.0,
                    );
                    let lp = D2D1_LAYER_PARAMETERS1 {
                        contentBounds: to_d2d_rect(bounds),
                        geometricMask: std::mem::ManuallyDrop::new(None),
                        maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                        maskTransform: Matrix3x2::identity(),
                        opacity: a,
                        opacityBrush: std::mem::ManuallyDrop::new(None),
                        layerOptions: D2D1_LAYER_OPTIONS1_NONE,
                    };
                    self.dc.PushLayer(&lp, None);
                    self.dc.DrawImage(
                        &out_img,
                        Some(&pt2(dst_x, dst_y)),
                        Some(&src_rc),
                        D2D1_INTERPOLATION_MODE_LINEAR,
                        D2D1_COMPOSITE_MODE_SOURCE_OVER,
                    );
                    self.dc.PopLayer();
                } else {
                    self.dc.DrawImage(
                        &out_img,
                        Some(&pt2(dst_x, dst_y)),
                        Some(&src_rc),
                        D2D1_INTERPOLATION_MODE_LINEAR,
                        D2D1_COMPOSITE_MODE_SOURCE_OVER,
                    );
                }
            }
        }
    }

    pub(in crate::d2d_renderer) const LYRICS_AURORA_MESH_DIM_FP16: u32 = 384;
    pub(in crate::d2d_renderer) const LYRICS_AURORA_MESH_DIM_LEGACY: u32 = 320;

    /// Active aurora offscreen mesh dimension for the active pipeline (always full `384x384` in
    /// FP16 / `320x320` in Legacy, decoupled from `VisualRenderTier`).
    #[inline]
    pub(in crate::d2d_renderer) fn lyrics_aurora_mesh_dim(&self) -> u32 {
        if self.use_fp16_aurora() {
            Self::LYRICS_AURORA_MESH_DIM_FP16
        } else {
            Self::LYRICS_AURORA_MESH_DIM_LEGACY
        }
    }

    /// Ensures the offscreen Lyrics aurora surfaces match the active pipeline:
    /// - `HighPrecision`: `384x384` `DXGI_FORMAT_R16G16B16A16_FLOAT` (fallback BGRA8)
    /// - `Legacy`: `320x320` `DXGI_FORMAT_B8G8R8A8_UNORM`
    /// Returns `(ready, newly_allocated)`.
    pub(in crate::d2d_renderer) unsafe fn ensure_lyrics_mesh_surfaces(&mut self) -> (bool, bool) {
        let use_fp16 = self.use_fp16_aurora();
        let dim = self.lyrics_aurora_mesh_dim();
        let need_alloc = self.lyrics_mesh_bmp.is_none()
            || self.lyrics_mesh_out_bmp.is_none()
            || self
                .lyrics_mesh_out_bmp
                .as_ref()
                .is_some_and(|b| b.GetPixelSize().width != dim || b.GetPixelSize().height != dim)
            || self.lyrics_mesh_bmp.as_ref().is_some_and(|b| {
                let wrong_sz = b.GetPixelSize().width != dim || b.GetPixelSize().height != dim;
                let wrong_fmt = if !use_fp16 {
                    b.GetPixelFormat().format != DXGI_FORMAT_B8G8R8A8_UNORM
                } else {
                    false
                };
                wrong_sz || wrong_fmt
            });
        if need_alloc {
            let sz = D2D_SIZE_U {
                width: dim,
                height: dim,
            };
            let create_pair = |fmt| {
                let props = D2D1_BITMAP_PROPERTIES1 {
                    pixelFormat: D2D1_PIXEL_FORMAT {
                        format: fmt,
                        alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                    },
                    dpiX: 96.0,
                    dpiY: 96.0,
                    bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET,
                    colorContext: std::mem::ManuallyDrop::new(None),
                };
                match (
                    self.dc.CreateBitmap(sz, None, 0, &props).ok(),
                    self.dc.CreateBitmap(sz, None, 0, &props).ok(),
                ) {
                    (Some(a), Some(b)) => Some((a, b)),
                    _ => None,
                }
            };
            let pair = if use_fp16 {
                create_pair(DXGI_FORMAT_R16G16B16A16_FLOAT)
                    .or_else(|| create_pair(DXGI_FORMAT_B8G8R8A8_UNORM))
            } else {
                create_pair(DXGI_FORMAT_B8G8R8A8_UNORM)
            };
            if let Some((src, out)) = pair {
                self.lyrics_mesh_bmp = Some(src);
                self.lyrics_mesh_out_bmp = Some(out);
            } else {
                self.lyrics_mesh_bmp = None;
                self.lyrics_mesh_out_bmp = None;
            }
            self.gpu_staging_dirty = true;
            self.mesh_last_bake_at = None;
            self.mesh_last_fallback_bake_at = None;
            // New mesh surfaces: drop the composited output cache (and SRV pinning the old texture).
            self.aurora_opt.reset();
        }
        (
            self.lyrics_mesh_bmp.is_some() && self.lyrics_mesh_out_bmp.is_some(),
            need_alloc,
        )
    }

    /// Composites `out_bmp` (cropped by `crop_src`) onto the active backbuffer through a full-FP16
    /// linear upscale + 1:1 physical-pixel wrapped triangular-PDF spatial dither pass,
    /// cleanly restoring DPI and transform afterwards. Falls back to `DrawBitmap` if FP16 effects
    /// are unavailable or Legacy mode is active.
    pub(in crate::d2d_renderer) unsafe fn composite_lyrics_mesh_dithered(
        &self,
        out_bmp: &ID2D1Bitmap1,
        win_rect: RectF,
        crop_src: D2D_RECT_F,
    ) {
        if win_rect.w <= 0.5 || win_rect.h <= 0.5 {
            return;
        }
        if self.use_fp16_aurora() {
            if let (
                Some(ref upscale),
                Some(ref dither_border),
                Some(ref dither_comp),
                Some(ref dither_bmp),
            ) = (
                &self.mesh_upscale_effect,
                &self.mesh_dither_border_effect,
                &self.mesh_dither_composite_effect,
                &self.mesh_dither_bmp,
            ) {
                let mut orig_dpi_x = 96.0f32;
                let mut orig_dpi_y = 96.0f32;
                self.dc.GetDpi(&mut orig_dpi_x, &mut orig_dpi_y);
                let mut orig_xform = Matrix3x2::identity();
                self.dc.GetTransform(&mut orig_xform);

                let sx_dpi = (orig_dpi_x / 96.0).max(0.5);
                let sy_dpi = (orig_dpi_y / 96.0).max(0.5);
                let dst_x = win_rect.x * sx_dpi;
                let dst_y = win_rect.y * sy_dpi;
                let dst_w = (win_rect.w * sx_dpi).max(1.0);
                let dst_h = (win_rect.h * sy_dpi).max(1.0);
                let src_w = (crop_src.right - crop_src.left).max(1.0);
                let src_h = (crop_src.bottom - crop_src.top).max(1.0);
                let ux = dst_w / src_w;
                let uy = dst_h / src_h;

                let up_mat = Matrix3x2 {
                    M11: ux,
                    M12: 0.0,
                    M21: 0.0,
                    M22: uy,
                    M31: dst_x - crop_src.left * ux,
                    M32: dst_y - crop_src.top * uy,
                };
                let up_bytes = mat3x2_bytes(up_mat);
                upscale.SetInput(0, out_bmp, true);
                let _ = upscale.SetValue(
                    D2D1_2DAFFINETRANSFORM_PROP_TRANSFORM_MATRIX.0 as u32,
                    D2D1_PROPERTY_TYPE_MATRIX_3X2,
                    &up_bytes,
                );
                if !self.mesh_dither_bound.get() {
                    dither_border.SetInput(0, dither_bmp, true);
                    if let Ok(dither_img) = dither_border.GetOutput() {
                        dither_comp.SetInput(1, &dither_img, true);
                        self.mesh_dither_bound.set(true);
                    }
                }

                if self.mesh_dither_bound.get() {
                    if let Ok(up_img) = upscale.GetOutput() {
                        dither_comp.SetInput(0, &up_img, true);
                        if let Ok(comp_img) = dither_comp.GetOutput() {
                            // Switch to 96 DPI physical-pixel space so the 128x128 signed TPDF tile
                            // aligns strictly 1:1 with physical pixels on 125%/150%/200% HiDPI displays.
                            self.dc.SetDpi(96.0, 96.0);
                            self.dc.SetTransform(&Matrix3x2::identity());
                            let dst_phys_rc = D2D_RECT_F {
                                left: dst_x,
                                top: dst_y,
                                right: dst_x + dst_w,
                                bottom: dst_y + dst_h,
                            };
                            self.dc.DrawImage(
                                &comp_img,
                                Some(&pt2(dst_x, dst_y)),
                                Some(&dst_phys_rc),
                                D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
                                D2D1_COMPOSITE_MODE_SOURCE_OVER,
                            );
                            self.dc.SetDpi(orig_dpi_x, orig_dpi_y);
                            self.dc.SetTransform(&orig_xform);
                            return;
                        }
                    }
                }
                self.dc.SetDpi(orig_dpi_x, orig_dpi_y);
                self.dc.SetTransform(&orig_xform);
            }
        }

        self.dc.DrawBitmap(
            out_bmp,
            Some(&to_d2d_rect(win_rect)),
            1.0,
            D2D1_INTERPOLATION_MODE_LINEAR,
            Some(&crop_src),
            None,
        );
    }

}

#[cfg(test)]
mod active_glow_tier_tests {
    use super::*;
    use windows::core::{w, PCWSTR};
    use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassW, CS_HREDRAW, CS_VREDRAW,
        WNDCLASSW, WS_EX_NOREDIRECTIONBITMAP, WS_POPUP,
    };

    fn luma_at(px: &[u8], w: u32, x: u32, y: u32) -> f32 {
        let i = ((y * w + x) * 4) as usize;
        0.114 * px[i] as f32 + 0.587 * px[i + 1] as f32 + 0.299 * px[i + 2] as f32
    }

    #[test]
    fn active_lyrics_glow_three_tiers_bake_and_composite_cleanly() {
        unsafe extern "system" fn test_wnd_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
            DefWindowProcW(h, m, w, l)
        }
        let hwnd = unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let hinst: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
            let cls = w!("AMLightActiveGlowTierUnitTestHost");
            let wc = WNDCLASSW {
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(test_wnd_proc),
                hInstance: hinst,
                lpszClassName: cls,
                ..Default::default()
            };
            let _ = RegisterClassW(&wc);
            CreateWindowExW(
                WS_EX_NOREDIRECTIONBITMAP,
                cls,
                PCWSTR(w!("AM Light Active Glow Tier Test").as_ptr()),
                WS_POPUP,
                0,
                0,
                640,
                360,
                None,
                None,
                Some(hinst),
                None,
            )
            .expect("CreateWindowExW for active glow tier test")
        };
        let mut renderer = D2DRenderer::new(hwnd, 640, 360, 1.0).expect("D2DRenderer::new");

        let mut glow_lumas = Vec::new();
        for tier in VisualRenderTier::all() {
            renderer.set_visual_render_tier(tier);
            let expect_scale = 1.0f32;
            for frame in 0..3 {
                renderer.begin_draw(Color::rgb(0, 0, 0));
                let pad = renderer
                    .begin_active_lyrics_glow_slot(0, 300.0, 60.0)
                    .expect("begin glow slot");
                assert_eq!(renderer.aurora_opt.glow_slot_scale(0), expect_scale);
                // Pass 1 emission in DIP space (always full 1.0x across all visual render tiers).
                renderer.fill_rect(RectF::new(pad + 40.0, pad + 10.0, 220.0, 40.0), Color::rgb(255, 255, 255));
                assert!(renderer.finish_and_bake_active_lyrics_glow_slot(0, 5.0, 0.30, 14.0, 0.40));
                assert!(renderer.has_active_lyrics_glow_slot_baked(0));
                unsafe {
                    let (mut dx, mut dy) = (0.0f32, 0.0f32);
                    renderer.dc.GetDpi(&mut dx, &mut dy);
                    assert!((dx - 96.0).abs() < 0.1 && (dy - 96.0).abs() < 0.1);
                }
                renderer.composite_active_lyrics_glow_slot(0, 100.0, 120.0, 5.0, 0.30, 14.0, 0.40);
                if frame < 2 {
                    unsafe {
                        assert!(renderer.dc.EndDraw(None, None).is_ok(), "{tier:?}");
                    }
                } else {
                    renderer.end_draw_and_present(false);
                }
            }
            let s = &renderer.active_glow_slots[0];
            assert!(s.alloc_w as f32 >= (s.used_dip_w * expect_scale).floor());
            assert!(s.alloc_h as f32 >= (s.used_dip_h * expect_scale).floor());

            // Read back one more composited frame (EndDraw keeps the backbuffer readable).
            renderer.begin_draw(Color::rgb(0, 0, 0));
            renderer.composite_active_lyrics_glow_slot(0, 100.0, 120.0, 5.0, 0.30, 14.0, 0.40);
            unsafe {
                assert!(renderer.dc.EndDraw(None, None).is_ok());
            }
            let (bw, _, px) = renderer.readback_backbuffer_bgra().expect("readback glow");
            // Glow centered on emission rect at (100+40 .. 100+260, 120+10 .. 120+50) DIP.
            let center = luma_at(&px, bw, 250, 150);
            let edge_halo = luma_at(&px, bw, 250, 176);
            let far = luma_at(&px, bw, 600, 330);
            assert!(center > 20.0, "{tier:?} glow center too dark: {center}");
            assert!(edge_halo > 3.0, "{tier:?} glow halo missing: {edge_halo}");
            assert!(far < 2.0, "{tier:?} glow leaked far away: {far}");
            glow_lumas.push(center);
        }
        // All 3 visual render tiers must render active lyrics glow identically (1.0x BALANCED).
        let lossless_luma = glow_lumas[0];
        for (idx, &luma) in glow_lumas.iter().enumerate() {
            assert!(
                (lossless_luma - luma).abs() < 0.01,
                "tier[{idx}] glow luma {luma} diverged from Lossless {lossless_luma}"
            );
        }
        assert_eq!(renderer.total_d2d_end_draw_errors(), 0);

        drop(renderer);
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
    }
}
