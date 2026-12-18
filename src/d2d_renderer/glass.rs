use super::*;

impl D2DRenderer {
    /// Light Mode ambient elevation for buttons, pills, popovers and cards: slate-tinted,
    /// Gaussian-diffused (`Theme::LIGHT_SHADOW_*`), peak alpha clamped to `0.04..=0.09`.
    /// Strictly suppressed when `UiSurfaceStyle::FrostedGlass` is active.
    pub fn draw_light_ambient_shadow(&self, r: RectF, rad: f32, hover_t: f32, press_t: f32, scale: f32) {
        if self.surface_style == UiSurfaceStyle::FrostedGlass {
            return;
        }
        let s = if scale.is_finite() { scale.clamp(0.0, 1.5) } else { 1.0 };
        if s <= 0.01 {
            return;
        }
        let a = ((Theme::LIGHT_SHADOW_ALPHA + hover_t * 0.012 - press_t * 0.02) * s.min(1.2))
            .clamp(0.0, 0.09);
        let dy = (Theme::LIGHT_SHADOW_DY + hover_t * 0.6 - press_t * 0.8).clamp(1.5, 3.0);
        let spread = Theme::LIGHT_SHADOW_SPREAD * (0.8 + 0.2 * s.min(1.0)) + hover_t;
        self.draw_ambient_shadow(r, rad, Theme::LIGHT_HAIRLINE_INK, a, dy, spread);
    }

    /// Resolves the effective 3-way [`UiSurfaceStyle`] for a surface call.
    /// When `self.surface_style` is explicitly `FrostedGlass` or `Solid`, it takes precedence;
    /// when `LiquidGlass`, a caller's legacy `reduce_transparency = true` degrades cleanly to `Solid`.
    #[inline]
    pub(in crate::d2d_renderer) fn resolve_surface_style(
        &self,
        reduce_transparency: bool,
    ) -> UiSurfaceStyle {
        match self.surface_style {
            UiSurfaceStyle::Solid => UiSurfaceStyle::Solid,
            UiSurfaceStyle::FrostedGlass => UiSurfaceStyle::FrostedGlass,
            UiSurfaceStyle::LiquidGlass => {
                if reduce_transparency {
                    UiSurfaceStyle::Solid
                } else {
                    UiSurfaceStyle::LiquidGlass
                }
            }
        }
    }

    /// Crisp dark outer perimeter border color for `Solid` surfaces (always dark/slate).
    #[inline]
    pub(in crate::d2d_renderer) fn solid_outer_rim_color(&self, opacity: f32) -> Color {
        let op = opacity.clamp(0.0, 1.0);
        if self.light_mode {
            Color::rgba(15, 23, 42, 0.22 * op)
        } else {
            Color::rgba(0, 0, 0, 0.42 * op)
        }
    }

    /// Single-layer perimeter border color for `FrostedGlass` across all 4 theme × tone combos:
    /// Dark+Black (`rgba(0,0,0,0.42)`), Dark+Light (`rgba(255,255,255,0.22)`),
    /// Light+Dark (`rgba(15,23,42,0.22)`), Light+Light (`rgba(255,255,255,0.68)`).
    #[inline]
    pub(in crate::d2d_renderer) fn frosted_outer_rim_color(&self, opacity: f32) -> Color {
        let op = opacity.clamp(0.0, 1.0);
        if self.frosted_glass_border_light {
            if self.light_mode {
                Color::rgba(255, 255, 255, 0.68 * op)
            } else {
                Color::rgba(255, 255, 255, 0.22 * op)
            }
        } else {
            self.solid_outer_rim_color(op)
        }
    }

    /// Resolves calibrated frosted glass fill alpha strictly monotonically from
    /// `self.frosted_glass_opacity` (`0.15..=0.95`, default `0.62`).
    #[inline]
    pub(in crate::d2d_renderer) fn frosted_fill_alpha(&self, role_scale: f32, hover_lift: f32) -> f32 {
        let base = self
            .frosted_glass_opacity
            .clamp(MIN_FROSTED_GLASS_OPACITY, MAX_FROSTED_GLASS_OPACITY);
        (base * role_scale + hover_lift).clamp(0.10, 0.97)
    }

    /// Computes D2D Gaussian blur standard deviation in the resolution-scaled frosted target,
    /// keeping perceptual world-space blur sigma invariant (`16.0 DIP * dpi_scale`) across all
    /// `frosted_glass_resolution` settings (`0.25..=1.00`) so fineness changes without altering blur radius.
    #[inline]
    pub(in crate::d2d_renderer) fn frosted_d2d_sigma_scaled(&self, dpi_scale: f32) -> f32 {
        let s = if dpi_scale.is_finite() {
            dpi_scale.clamp(1.0, 4.0)
        } else {
            1.0
        };
        let res = self.frosted_glass_resolution_clamped();
        let world_sigma = 16.0 * s;
        (world_sigma * res).clamp(2.4, 48.0)
    }

    /// Draws the hover border highlight for a floating `FrostedGlass` or `Solid` container
    /// surface (e.g. MiniPlayer capsule). No-op in `LiquidGlass`.
    /// `FrostedGlass` uses a strictly non-directional, cursor-independent uniform highlight;
    /// `Solid` retains its directional gradient highlight.
    pub fn draw_surface_hover_border_highlight(
        &self,
        rect: RectF,
        radius: f32,
        hovered: bool,
        pressed: bool,
        mouse_pos: (f32, f32),
    ) {
        if self.surface_style == UiSurfaceStyle::LiquidGlass || rect.w <= 2.0 || rect.h <= 2.0 {
            return;
        }
        let (_scale, hover_t, press_t, caustic_pt) =
            self.sample_glass_anim(rect, hovered, pressed, mouse_pos);
        let rad = radius.min(rect.w * 0.5).min(rect.h * 0.5).max(0.0);
        if self.surface_style == UiSurfaceStyle::FrostedGlass {
            self.draw_uniform_frosted_hover_highlight(rect, rad, hover_t, press_t, true);
        } else {
            self.draw_hover_border_gradient_highlight(rect, rad, hover_t, press_t, caustic_pt);
        }
    }

    /// Applies the user Liquid Glass tint to neutral (Regular/Subtle) D2D glass fills only.
    pub(in crate::d2d_renderer) fn glaze_neutral_glass(&self, variant: GlassBtnVariant, c: Color) -> Color {
        match (self.glass_tuning.user_tint, variant) {
            (Some(t), GlassBtnVariant::Regular | GlassBtnVariant::Subtle) => t.glaze_color(c),
            _ => c,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw_liquid_glass_button(
        &self,
        rect: RectF,
        radius: f32,
        variant: GlassBtnVariant,
        hovered: bool,
        pressed: bool,
        mouse_pos: (f32, f32),
        reduce_transparency: bool,
    ) {
        self.draw_liquid_glass_button_impl(
            rect,
            radius,
            variant,
            hovered,
            pressed,
            mouse_pos,
            reduce_transparency,
            true,
            None,
            1.0,
        );
    }

    /// Continuous-opacity variant of [`Self::draw_liquid_glass_button`] with zero `PushLayer`
    /// overhead — ideal for hover-revealed play buttons, MiniPlayer controls, and track-row pills
    /// that fade in/out smoothly from `0.0..=1.0`.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_liquid_glass_button_alpha(
        &self,
        rect: RectF,
        radius: f32,
        variant: GlassBtnVariant,
        hovered: bool,
        pressed: bool,
        mouse_pos: (f32, f32),
        reduce_transparency: bool,
        opacity: f32,
    ) {
        let op = if opacity.is_finite() {
            opacity.clamp(0.0, 1.0)
        } else {
            0.0
        };
        if op <= 0.004 {
            return;
        }
        self.draw_liquid_glass_button_impl(
            rect,
            radius,
            variant,
            hovered,
            pressed,
            mouse_pos,
            reduce_transparency,
            true,
            None,
            op,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::d2d_renderer) fn draw_liquid_glass_button_impl(
        &self,
        rect: RectF,
        radius: f32,
        variant: GlassBtnVariant,
        hovered: bool,
        pressed: bool,
        mouse_pos: (f32, f32),
        reduce_transparency: bool,
        draw_shadow: bool,
        pre_sampled_anim: Option<(f32, f32, f32, (f32, f32))>,
        opacity: f32,
    ) {
        let op = if opacity.is_finite() {
            opacity.clamp(0.0, 1.0)
        } else {
            0.0
        };
        if rect.w <= 1.0 || rect.h <= 1.0 || op <= 0.004 {
            return;
        }
        let style = self.resolve_surface_style(reduce_transparency);
        let (scale, hover_t, press_t, caustic_pt) = pre_sampled_anim
            .unwrap_or_else(|| self.sample_glass_anim(rect, hovered, pressed, mouse_pos));
        let rad_base = radius.min(rect.w * 0.5).min(rect.h * 0.5).max(0.0);
        let scaled_xf = (scale - 1.0).abs() > 1e-4;
        let mut saved_xf = Matrix3x2::identity();
        if scaled_xf {
            unsafe {
                self.dc.GetTransform(&mut saved_xf);
                let cx = rect.center_x();
                let cy = rect.center_y();
                let local_scale = Matrix3x2 {
                    M11: scale,
                    M12: 0.0,
                    M21: 0.0,
                    M22: scale,
                    M31: cx * (1.0 - scale),
                    M32: cy * (1.0 - scale),
                };
                let composed = mat3x2_mul(&local_scale, &saved_xf);
                self.dc.SetTransform(&composed);
            }
        }
        let r = rect;
        let rad = rad_base;

        if matches!(style, UiSurfaceStyle::Solid | UiSurfaceStyle::FrostedGlass) {
            let is_frosted = style == UiSurfaceStyle::FrostedGlass;
            let is_down = pressed && hovered;
            // FrostedGlass draws a translucent frosted glaze over the shared Gaussian-blurred
            // backdrop (or translucent frosted pill inline); Solid draws an opaque interior with
            // zero transparency and zero backdrop cost. Both share identical crisp dark outer
            // rim framing and smooth cursor-tracking directional hover border gradient highlight!
            let fill = if self.light_mode {
                let elevated = Theme::bg_elevated();
                let tertiary = Theme::bg_tertiary();
                match variant {
                    GlassBtnVariant::ProminentLight => {
                        let base = Theme::hero_play_bg();
                        let col = if is_down {
                            base.lerp(Color::rgb(0, 0, 0), 0.16)
                        } else if hover_t > 0.01 {
                            base.lerp(Color::rgb(255, 255, 255), 0.08 * hover_t)
                        } else {
                            base
                        };
                        col.with_alpha(if is_frosted { 0.94 } else { 1.0 })
                    }
                    GlassBtnVariant::Tinted(t) => {
                        let col = if is_down {
                            t.lerp(Color::rgb(0, 0, 0), 0.14)
                        } else if hover_t > 0.01 {
                            t.lerp(Color::rgb(255, 255, 255), 0.10 * hover_t)
                        } else {
                            t
                        };
                        col.with_alpha(if is_frosted {
                            (0.62 + self.frosted_glass_opacity * 0.36).clamp(0.66, 0.96)
                        } else {
                            1.0
                        })
                    }
                    GlassBtnVariant::Regular => {
                        let base = elevated.lerp(tertiary, if is_down { 0.72 } else { 0.18 - 0.12 * hover_t });
                        base.with_alpha(if is_frosted {
                            self.frosted_fill_alpha(1.0, hover_t * 0.08)
                        } else {
                            1.0
                        })
                    }
                    GlassBtnVariant::Subtle => {
                        let base = elevated.lerp(tertiary, if is_down { 0.85 } else { 0.36 - 0.14 * hover_t });
                        base.with_alpha(if is_frosted {
                            self.frosted_fill_alpha(0.84, hover_t * 0.10)
                        } else {
                            1.0
                        })
                    }
                }
            } else {
                let elevated = Theme::bg_elevated();
                let tertiary = Theme::bg_tertiary();
                match variant {
                    GlassBtnVariant::ProminentLight => {
                        let base = Theme::hero_play_bg();
                        let col = if is_down {
                            base.lerp(Color::rgb(180, 184, 196), 0.16)
                        } else if hover_t > 0.01 {
                            base.lerp(Color::rgb(255, 255, 255), 0.10 * hover_t)
                        } else {
                            base
                        };
                        col.with_alpha(if is_frosted { 0.94 } else { 1.0 })
                    }
                    GlassBtnVariant::Tinted(t) => {
                        let col = if is_down {
                            t.lerp(Color::rgb(0, 0, 0), 0.14)
                        } else if hover_t > 0.01 {
                            t.lerp(Color::rgb(255, 255, 255), 0.12 * hover_t)
                        } else {
                            t
                        };
                        col.with_alpha(if is_frosted {
                            (0.58 + self.frosted_glass_opacity * 0.38).clamp(0.62, 0.95)
                        } else {
                            1.0
                        })
                    }
                    GlassBtnVariant::Regular => {
                        let base = if is_down {
                            elevated.lerp(Color::rgb(0, 0, 0), 0.14)
                        } else {
                            tertiary.lerp(Color::rgb(255, 255, 255), 0.04 * hover_t)
                        };
                        base.with_alpha(if is_frosted {
                            self.frosted_fill_alpha(0.94, hover_t * 0.07)
                        } else {
                            1.0
                        })
                    }
                    GlassBtnVariant::Subtle => {
                        let base = if is_down {
                            elevated.lerp(Color::rgb(0, 0, 0), 0.16)
                        } else {
                            elevated.lerp(tertiary, 0.48 + 0.22 * hover_t)
                        };
                        base.with_alpha(if is_frosted {
                            self.frosted_fill_alpha(0.78, hover_t * 0.09)
                        } else {
                            1.0
                        })
                    }
                }
            };
            let fill = if is_frosted {
                self.glaze_neutral_glass(variant, fill)
            } else {
                fill
            };
            if draw_shadow && !is_frosted {
                if self.light_mode {
                    self.draw_light_ambient_shadow(
                        r,
                        rad,
                        hover_t * 0.5,
                        press_t,
                        self.glass_shadow_scale * 0.65 * op,
                    );
                } else {
                    let sh_s = self.glass_shadow_scale.clamp(0.0, 1.2) * op;
                    if sh_s > 0.01 {
                        self.draw_exterior_glass_shadow(
                            r,
                            rad,
                            (0.12 + hover_t * 0.05) * sh_s,
                            (0.05 + hover_t * 0.03) * sh_s,
                            1.4 + hover_t * 0.5,
                        );
                    }
                }
            }
            self.fill_rounded_rect(r, rad, fill.with_alpha(fill.a * op));
            if is_frosted {
                // Single-layer inset perimeter border for FrostedGlass (eliminating 2-layer white+black collision)
                let br = r.inset(0.5, 0.5);
                if br.w > 2.0 && br.h > 2.0 {
                    self.stroke_rounded_rect(
                        br,
                        (rad - 0.5).max(0.0),
                        self.frosted_outer_rim_color(op),
                        1.0,
                    );
                }
                self.draw_uniform_frosted_hover_highlight(r, rad, hover_t * op, press_t * op, false);
            } else {
                // Solid keeps its crisp inner bevel + outer perimeter rim + directional hover gradient.
                let ir = r.inset(1.0, 1.0);
                if ir.w > 4.0 && ir.h > 4.0 {
                    let inner_col = if self.light_mode {
                        Color::rgba(255, 255, 255, 0.44 * op)
                    } else {
                        Color::rgba(255, 255, 255, 0.08 * op)
                    };
                    self.stroke_rounded_rect(ir, (rad - 1.0).max(0.0), inner_col, 1.0);
                }
                self.stroke_rounded_rect(r, rad, self.solid_outer_rim_color(op), 1.1);
                self.draw_hover_border_gradient_highlight(r, rad, hover_t * op, press_t * op, caustic_pt);
            }
        } else {
            // 1. Exterior-only contact + ambient shadow (hardware DrawRoundedRectangle, 0 COM allocs)
            if draw_shadow && self.light_mode {
                self.draw_light_ambient_shadow(r, rad, hover_t, press_t, self.glass_shadow_scale * op);
            } else if draw_shadow {
                let sh_s = self.glass_shadow_scale.clamp(0.0, 1.5) * op;
                if sh_s > 0.01 {
                    let sh_close = (0.14 + hover_t * 0.08 - press_t * 0.05).clamp(0.06, 0.24) * sh_s;
                    let sh_far = (0.06 + hover_t * 0.04 - press_t * 0.02).clamp(0.02, 0.12) * sh_s;
                    let sh_dy = (1.5 + hover_t * 0.9 - press_t * 0.5) * (0.45 + 0.55 * sh_s);
                    self.draw_exterior_glass_shadow(r, rad, sh_close, sh_far, sh_dy);
                }
            }

            // 2. Crystal-Clear iPadOS 26 Translucent Optical Body
            // Quantize hover_t to 8 buckets for gradient stop caching so spring frames don't thrash
            // `linear_grad_cache` while caustic & rim still animate smoothly at full precision.
            let hq = (hover_t * 8.0).round() * 0.125;
            let frost_t = (1.0 - self.glass_refraction_blend).clamp(0.0, 1.0);
            let (c_top, c_bot, rim_op, dark_sep) = if self.light_mode {
                match variant {
                    GlassBtnVariant::ProminentLight => {
                        let boost = hq * 0.04;
                        (
                            Color::rgba(38, 38, 42, (0.95 + boost).min(0.99)),
                            Color::rgba(24, 24, 27, (0.97 + boost).min(0.99)),
                            1.0,
                            0.18,
                        )
                    }
                    GlassBtnVariant::Tinted(tint) => {
                        let h_add = hq * 0.08 + frost_t * 0.10;
                        let top_c = tint
                            .lerp(Color::rgb(255, 255, 255), 0.08 + hq * 0.08)
                            .with_alpha((0.86 + h_add).min(0.96));
                        let bot_c = tint
                            .lerp(Color::rgb(10, 10, 14), 0.08)
                            .with_alpha((0.92 + h_add).min(0.98));
                        (top_c, bot_c, 0.95, 0.14)
                    }
                    GlassBtnVariant::Regular => {
                        let top_a = (0.76 + hq * 0.14 + frost_t * 0.14).min(0.96);
                        let bot_a = (0.68 + hq * 0.14 + frost_t * 0.18).min(0.94);
                        (
                            Color::rgba(255, 255, 255, top_a),
                            Color::rgba(245, 246, 250, bot_a),
                            1.0,
                            0.13,
                        )
                    }
                    GlassBtnVariant::Subtle => {
                        let top_a = (0.60 + hq * 0.18 + frost_t * 0.22).min(0.92);
                        let bot_a = (0.52 + hq * 0.18 + frost_t * 0.24).min(0.90);
                        (
                            Color::rgba(255, 255, 255, top_a),
                            Color::rgba(242, 243, 248, bot_a),
                            0.92,
                            0.11,
                        )
                    }
                }
            } else {
                match variant {
                    GlassBtnVariant::ProminentLight => {
                        let boost = hq * 0.04;
                        (
                            Color::rgba(255, 255, 255, (0.94 + boost).min(0.99)),
                            Color::rgba(238, 240, 246, (0.89 + boost).min(0.96)),
                            1.25,
                            0.18,
                        )
                    }
                    GlassBtnVariant::Tinted(tint) => {
                        let h_add = hq * 0.10 + frost_t * 0.14;
                        let top_c = tint
                            .lerp(Color::rgb(255, 255, 255), 0.10 + hq * 0.10)
                            .with_alpha((0.58 + h_add).min(0.88));
                        let bot_c = tint
                            .lerp(Color::rgb(10, 10, 14), 0.10)
                            .with_alpha((0.66 + h_add).min(0.92));
                        (top_c, bot_c, 1.05, 0.24)
                    }
                    GlassBtnVariant::Regular => {
                        let clear_top = Color::rgba(255, 255, 255, (0.14 + hq * 0.09).min(0.32));
                        let clear_bot = Color::rgba(255, 255, 255, (0.07 + hq * 0.07).min(0.24));
                        if frost_t > 0.005 {
                            let frost_top = Color::rgba(56, 58, 68, (0.58 + hq * 0.10).min(0.80));
                            let frost_bot = Color::rgba(40, 42, 50, (0.64 + hq * 0.10).min(0.84));
                            (
                                clear_top.lerp(frost_top, frost_t),
                                clear_bot.lerp(frost_bot, frost_t),
                                1.04,
                                0.12 + frost_t * 0.12,
                            )
                        } else {
                            (clear_top, clear_bot, 1.04, 0.12)
                        }
                    }
                    GlassBtnVariant::Subtle => {
                        let clear_top = Color::rgba(255, 255, 255, (0.08 + hq * 0.09).min(0.24));
                        let clear_bot = Color::rgba(255, 255, 255, (0.035 + hq * 0.065).min(0.18));
                        if frost_t > 0.005 {
                            let frost_top = Color::rgba(50, 52, 62, (0.50 + hq * 0.10).min(0.74));
                            let frost_bot = Color::rgba(36, 38, 46, (0.56 + hq * 0.10).min(0.78));
                            (
                                clear_top.lerp(frost_top, frost_t),
                                clear_bot.lerp(frost_bot, frost_t),
                                0.80 + hover_t * 0.24,
                                0.10 + frost_t * 0.12,
                            )
                        } else {
                            (clear_top, clear_bot, 0.80 + hover_t * 0.24, 0.10)
                        }
                    }
                }
            };
            let (c_top, c_bot) = (
                self.glaze_neutral_glass(variant, c_top),
                self.glaze_neutral_glass(variant, c_bot),
            );
            let c_top = c_top.with_alpha(c_top.a * op);
            let c_bot = c_bot.with_alpha(c_bot.a * op);

            self.fill_linear_gradient_rect(r, rad, r.x, r.y, r.x, r.bottom(), c_top, c_bot);

            // 3. Smooth Cursor-Tracking Luminous Optical Caustic Glow (cached unit-alpha brush!)
            let near_box = r.inset(-40.0, -28.0);
            if near_box.contains(mouse_pos.0, mouse_pos.1) || hover_t > 0.02 {
                let caustic_a = (0.055 + hover_t * 0.16 + press_t * 0.06).clamp(0.0, 0.28) * op;
                if caustic_a > 0.008 {
                    if let Some(ref cb) = self.glass_caustic_brush {
                        let rad_glow = r.w.max(r.h) * 1.05 + 12.0;
                        unsafe {
                            cb.SetCenter(pt2(caustic_pt.0, caustic_pt.1));
                            cb.SetRadiusX(rad_glow);
                            cb.SetRadiusY(rad_glow);
                            cb.SetOpacity(caustic_a);
                            self.fill_continuous_rounded_rect_with_brush(r, rad, cb);
                        }
                    }
                }
            }

            // 4. Strictly VERTICAL Top & Bottom Specular Rim + LiquidGlassDeliverable side contour
            self.draw_vertical_glass_rim(r, rad, hover_t, rim_op * op, dark_sep * op);
            if style == UiSurfaceStyle::LiquidGlass {
                let side_dark = if self.light_mode {
                    Color::rgba(15, 20, 32, 0.065 * op)
                } else {
                    Color::rgba(0, 0, 0, 0.24 * op)
                };
                self.stroke_rounded_rect(r, rad, side_dark, 1.0);
            }
        }

        if scaled_xf {
            unsafe {
                self.dc.SetTransform(&saved_xf);
            }
        }
    }

    /// Standalone Floating Liquid Glass Button (Top Bar controls & Lyrics controls):
    /// renders via the single-pass native D3D11 HLSL Liquid Glass engine (SDF softMax normals,
    /// one-sided edge capture, RGB chromatic dispersion, press-squash lens, real-backdrop rim
    /// reflection, dual-arc specular highlights, adaptive contrast hairline, hover caustic &
    /// exterior drop shadow), falling back transparently to the D2D displacement pipeline if
    /// D3D11 shader compilation is unavailable.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_liquid_glass_floating_button(
        &mut self,
        rect: RectF,
        radius: f32,
        variant: GlassBtnVariant,
        hovered: bool,
        pressed: bool,
        mouse_pos: (f32, f32),
        reduce_transparency: bool,
    ) {
        let style = self.resolve_surface_style(reduce_transparency);
        let mut used_live_backdrop = false;
        let mut anim_sample = None;
        if style == UiSurfaceStyle::FrostedGlass && rect.w > 2.0 && rect.h > 2.0 {
            let anim = self.sample_glass_anim(rect, hovered, pressed, mouse_pos);
            let (scale, hover_t, press_t, _caustic_pt) = anim;
            anim_sample = Some(anim);
            let dx = rect.w * (scale - 1.0) * 0.5;
            let dy = rect.h * (scale - 1.0) * 0.5;
            let r_sc = RectF::new(
                rect.x - dx,
                rect.y - dy,
                (rect.w + dx * 2.0).max(2.0),
                (rect.h + dy * 2.0).max(2.0),
            );
            let rad_sc = (radius * scale).min(r_sc.w * 0.5).min(r_sc.h * 0.5).max(0.0);

            if self.liquid_glass_gpu.is_some() {
                let s = self.dpi_scale.max(1.0);
                let is_down = pressed || press_t > 0.35;
                let elevated = Theme::bg_elevated();
                let tertiary = Theme::bg_tertiary();
                let tint = if self.light_mode {
                    match variant {
                        GlassBtnVariant::ProminentLight => Color::rgba(29, 29, 31, 0.94),
                        GlassBtnVariant::Tinted(t) => t.with_alpha(
                            (0.62 + self.frosted_glass_opacity * 0.36).clamp(0.66, 0.96),
                        ),
                        GlassBtnVariant::Regular => elevated.with_alpha(if is_down {
                            self.frosted_fill_alpha(1.06, 0.0)
                        } else {
                            self.frosted_fill_alpha(0.96, hover_t * 0.08)
                        }),
                        GlassBtnVariant::Subtle => elevated.with_alpha(if is_down {
                            self.frosted_fill_alpha(0.92, 0.0)
                        } else {
                            self.frosted_fill_alpha(0.80, hover_t * 0.09)
                        }),
                    }
                } else {
                    match variant {
                        GlassBtnVariant::ProminentLight => Color::rgba(246, 247, 250, 0.94),
                        GlassBtnVariant::Tinted(t) => t.with_alpha(
                            (0.58 + self.frosted_glass_opacity * 0.38).clamp(0.62, 0.95),
                        ),
                        GlassBtnVariant::Regular => elevated.lerp(tertiary, 0.35).with_alpha(
                            if is_down {
                                self.frosted_fill_alpha(1.02, 0.0)
                            } else {
                                self.frosted_fill_alpha(0.90, hover_t * 0.07)
                            },
                        ),
                        GlassBtnVariant::Subtle => elevated.lerp(tertiary, 0.45).with_alpha(
                            if is_down {
                                self.frosted_fill_alpha(0.88, 0.0)
                            } else {
                                self.frosted_fill_alpha(0.74, hover_t * 0.08)
                            },
                        ),
                    }
                };
                let params = GlassSurfaceParams {
                    rect_px: RectF::new(r_sc.x * s, r_sc.y * s, (r_sc.w * s).max(2.0), (r_sc.h * s).max(2.0)),
                    radius_px: rad_sc * s,
                    dpr: s,
                    sigma_dip: 16.0,
                    tint,
                    rim_mul: 1.0,
                    refraction_blend: 0.0,
                    hover_t,
                    press_t,
                    caustic_px: (r_sc.center_x() * s, r_sc.center_y() * s),
                    caustic_strength: 0.0,
                    shadow_close_a: 0.0,
                    shadow_far_a: 0.0,
                    shadow_dy_dip: 0.0,
                    is_button: true,
                    is_prominent_light: matches!(variant, GlassBtnVariant::ProminentLight),
                    solid_bg: None,
                    blur_boost: 0.0,
                    tuning: if matches!(variant, GlassBtnVariant::Regular | GlassBtnVariant::Subtle) {
                        self.glass_tuning
                    } else {
                        LiquidGlassTuning {
                            user_tint: None,
                            ..self.glass_tuning
                        }
                    },
                    light_mode: self.light_mode,
                    frosted_only: true,
                };
                if self.try_draw_gpu_liquid_glass_surface(params, 1.0) {
                    return;
                }
            }

            let r_unscaled = rect;
            let rad_unscaled = radius.min(r_unscaled.w * 0.5).min(r_unscaled.h * 0.5).max(0.0);
            let use_xf = (scale - 1.0).abs() > 1e-4;
            let mut prev_xf = Matrix3x2::identity();
            if use_xf {
                unsafe {
                    self.dc.GetTransform(&mut prev_xf);
                    let cx = rect.center_x();
                    let cy = rect.center_y();
                    let sc = Matrix3x2 {
                        M11: scale,
                        M12: 0.0,
                        M21: 0.0,
                        M22: scale,
                        M31: cx * (1.0 - scale),
                        M32: cy * (1.0 - scale),
                    };
                    self.dc.SetTransform(&mat3x2_mul(&sc, &prev_xf));
                }
            }
            used_live_backdrop = self.draw_frosted_backdrop_only(r_unscaled, rad_unscaled, 1.0);
            if use_xf {
                unsafe {
                    self.dc.SetTransform(&prev_xf);
                }
            }
        } else if style == UiSurfaceStyle::LiquidGlass
            && self.glass_refraction_blend > 0.01
            && rect.w > 2.0
            && rect.h > 2.0
        {
            let anim = self.sample_glass_anim(rect, hovered, pressed, mouse_pos);
            let (scale, hover_t, press_t, caustic_pt) = anim;
            anim_sample = Some(anim);
            let dx = rect.w * (scale - 1.0) * 0.5;
            let dy = rect.h * (scale - 1.0) * 0.5;
            let r = RectF::new(
                rect.x - dx,
                rect.y - dy,
                (rect.w + dx * 2.0).max(2.0),
                (rect.h + dy * 2.0).max(2.0),
            );
            let rad = (radius * scale).min(r.w * 0.5).min(r.h * 0.5).max(0.0);

            if self.liquid_glass_gpu.is_some() {
                let s = self.dpi_scale.max(1.0);
                let (tint, rim_mul, is_prominent) = if self.light_mode {
                    match variant {
                        GlassBtnVariant::ProminentLight => (
                            Color::rgba(29, 29, 31, (0.94 + hover_t * 0.04).min(0.99)),
                            1.05,
                            true,
                        ),
                        GlassBtnVariant::Tinted(t) => (
                            t.lerp(Color::rgb(255, 255, 255), 0.04 + hover_t * 0.06)
                                .with_alpha((0.82 + hover_t * 0.10).min(0.94)),
                            1.04,
                            false,
                        ),
                        GlassBtnVariant::Regular => (
                            Color::rgba(255, 255, 255, (0.68 + hover_t * 0.14).min(0.88)),
                            1.05,
                            false,
                        ),
                        GlassBtnVariant::Subtle => (
                            Color::rgba(255, 255, 255, (0.58 + hover_t * 0.14).min(0.82)),
                            0.95,
                            false,
                        ),
                    }
                } else {
                    match variant {
                        GlassBtnVariant::ProminentLight => (
                            Color::rgba(248, 249, 253, (0.93 + hover_t * 0.04).min(0.98)),
                            1.15,
                            true,
                        ),
                        GlassBtnVariant::Tinted(t) => (
                            t.lerp(Color::rgb(255, 255, 255), 0.06 + hover_t * 0.08)
                                .with_alpha((0.58 + hover_t * 0.10).min(0.84)),
                            1.08,
                            false,
                        ),
                        GlassBtnVariant::Regular => (
                            Color::rgba(48, 50, 56, (0.36 + hover_t * 0.08).min(0.54)),
                            1.08,
                            false,
                        ),
                        GlassBtnVariant::Subtle => (
                            Color::rgba(48, 50, 56, (0.28 + hover_t * 0.07).min(0.46)),
                            0.96,
                            false,
                        ),
                    }
                };
                let near_box = r.inset(-40.0, -28.0);
                let caustic_strength = if near_box.contains(mouse_pos.0, mouse_pos.1) || hover_t > 0.02
                {
                    (0.055 + hover_t * 0.16 + press_t * 0.07).clamp(0.0, 0.30)
                } else {
                    0.0
                };
                // Light Mode floating buttons get a whisper-soft diffused ambient (peak <= ~9%)
                // instead of Dark Mode's deeper contact shadow.
                let sh_s = self.glass_shadow_scale.clamp(0.0, 1.5);
                let (sh_close, sh_far, sh_dy) = if sh_s <= 0.01 {
                    (0.0, 0.0, 0.0)
                } else if self.light_mode {
                    (
                        (0.030 + hover_t * 0.010 - press_t * 0.010).clamp(0.015, 0.04) * sh_s,
                        (0.045 + hover_t * 0.010 - press_t * 0.010).clamp(0.025, 0.055) * sh_s,
                        (2.0 + hover_t * 0.6 - press_t * 0.6) * (0.45 + 0.55 * sh_s),
                    )
                } else {
                    (
                        (0.20 + hover_t * 0.08 - press_t * 0.06).clamp(0.10, 0.30) * sh_s,
                        (0.10 + hover_t * 0.04 - press_t * 0.03).clamp(0.05, 0.16) * sh_s,
                        ((1.7 + hover_t * 0.8 - press_t * 0.5) * (0.45 + 0.55 * sh_s)).max(0.3),
                    )
                };
                let params = GlassSurfaceParams {
                    rect_px: RectF::new(r.x * s, r.y * s, (r.w * s).max(2.0), (r.h * s).max(2.0)),
                    radius_px: rad * s,
                    dpr: s,
                    sigma_dip: 14.0,
                    tint,
                    rim_mul,
                    refraction_blend: self.glass_refraction_blend.clamp(0.0, 1.0),
                    hover_t,
                    press_t,
                    caustic_px: (caustic_pt.0 * s, caustic_pt.1 * s),
                    caustic_strength,
                    shadow_close_a: sh_close,
                    shadow_far_a: sh_far,
                    shadow_dy_dip: sh_dy,
                    is_button: true,
                    is_prominent_light: is_prominent,
                    solid_bg: None,
                    blur_boost: 0.0,
                    // Accent-tinted and prominent buttons keep their own color; the user glass
                    // tint only glazes neutral Regular/Subtle glass.
                    tuning: if matches!(variant, GlassBtnVariant::Regular | GlassBtnVariant::Subtle) {
                        self.glass_tuning
                    } else {
                        LiquidGlassTuning {
                            user_tint: None,
                            ..self.glass_tuning
                        }
                    },
                    light_mode: self.light_mode,
                    frosted_only: false,
                };
                if self.try_draw_gpu_liquid_glass_surface(params, 1.0) {
                    if !is_prominent {
                        self.draw_lgd_directional_bezel(r, rad, 1.0, true);
                        self.record_live_glass_rect(r);
                    }
                    return;
                }
            }

            used_live_backdrop = self.draw_liquid_glass_backdrop_only(r, rad, 14.0, 1.0, false);
            if used_live_backdrop {
                if self.light_mode {
                    self.draw_light_ambient_shadow(r, rad, hover_t, press_t, self.glass_shadow_scale);
                } else {
                    let sh_s = self.glass_shadow_scale.clamp(0.0, 1.5);
                    let sc = (0.18 + hover_t * 0.08 - press_t * 0.06).clamp(0.10, 0.28) * sh_s;
                    let sf = (0.09 + hover_t * 0.04 - press_t * 0.03).clamp(0.05, 0.14) * sh_s;
                    let sh_dy = (1.6 + hover_t * 0.8 - press_t * 0.5) * (0.45 + 0.55 * sh_s);
                    self.draw_exterior_glass_shadow(r, rad, sc, sf, sh_dy);
                }
                if !matches!(variant, GlassBtnVariant::ProminentLight) {
                    self.record_live_glass_rect(r);
                }
            }
        }
        self.draw_liquid_glass_button_impl(
            rect,
            radius,
            variant,
            hovered,
            pressed,
            mouse_pos,
            reduce_transparency,
            !used_live_backdrop,
            anim_sample,
            1.0,
        );
    }

    /// Apple / Liquid Glass 10-spoke progressive luminance spinner + subtle sweeping orbital arc
    /// for track/album covers and bottom MiniPlayer buffering state!
    pub fn draw_loading_spinner(&self, cx: f32, cy: f32, radius: f32, phase: f32, tint: Color) {
        if radius <= 2.0 {
            return;
        }
        // Subtle outer orbital ring + sweeping arc
        self.stroke_circle(cx, cy, radius, tint.with_alpha(0.14), (radius * 0.14).clamp(1.1, 2.2));

        let spokes = 10usize;
        let r_in = radius * 0.44;
        let r_out = radius * 0.88;
        let sw = (radius * 0.17).clamp(1.4, 2.6);
        let head = phase.rem_euclid(1.0) * (spokes as f32);

        for i in 0..spokes {
            let dist = (head - (i as f32)).rem_euclid(spokes as f32);
            let trail = (1.0 - dist / (spokes as f32)).powf(1.85);
            let alpha = (0.14 + 0.86 * trail) * tint.a;
            let ang = -PI * 0.5 + (i as f32 / spokes as f32) * 2.0 * PI;
            let (sa, ca) = ang.sin_cos();
            self.draw_line(
                cx + r_in * ca,
                cy + r_in * sa,
                cx + r_out * ca,
                cy + r_out * sa,
                tint.with_alpha(alpha),
                sw,
            );
        }
    }

    pub fn set_glass_snapshot_x_rois(
        &mut self,
        top_spans_dip: [(f32, f32); 2],
        top_span_count: u8,
        bot_span_dip: Option<(f32, f32)>,
    ) {
        let s = self.dpi_scale.max(1.0);
        let merge_gap_px = (32.0 * s).ceil() as u32;
        let to_px_span = |a: f32, b: f32| -> Option<(u32, u32)> {
            let l = ((a * s).floor() as i32).clamp(0, self.width_px as i32) as u32;
            let r = ((b * s).ceil() as i32).clamp(0, self.width_px as i32) as u32;
            if r > l + 1 {
                Some((l, r))
            } else {
                None
            }
        };

        let mut spans = [(0u32, 0u32); 2];
        let mut cnt = 0u8;
        let max_in = (top_span_count as usize).min(2);
        for &(a, b) in &top_spans_dip[..max_in] {
            if let Some(sp) = to_px_span(a, b) {
                spans[cnt as usize] = sp;
                cnt += 1;
            }
        }
        if cnt == 2 {
            if spans[0].0 > spans[1].0 {
                spans.swap(0, 1);
            }
            if spans[0].1.saturating_add(merge_gap_px) >= spans[1].0 {
                spans[0] = (spans[0].0, spans[0].1.max(spans[1].1));
                spans[1] = (0, 0);
                cnt = 1;
            }
        }
        self.glass_top_x_spans_px = spans;
        self.glass_top_x_span_count = cnt;
        self.glass_bot_x_span_px = bot_span_dip.and_then(|(a, b)| to_px_span(a, b));
    }

    pub(in crate::d2d_renderer) fn ensure_glass_batch_bounded_top(&mut self, force_reattach: bool) {
        let (Some(ref blurred_top), Some(ref bg_scale)) =
            (&self.glass_top_blurred, &self.glass_bg_scale_effect)
        else {
            return;
        };
        if self.glass_top_half_w == 0 || self.glass_top_half_h == 0 || self.glass_top_snap_h == 0 {
            return;
        }
        let cur_key = (
            blurred_top.as_raw() as usize,
            self.width_px,
            self.glass_top_snap_h,
            self.glass_top_half_w,
            self.glass_top_half_h,
        );
        if !force_reattach
            && self.glass_batch_top_key == Some(cur_key)
            && self.glass_batch_bounded_top.is_some()
        {
            return;
        }
        unsafe {
            if self.glass_batch_top_key == Some(cur_key) && self.glass_batch_bounded_top.is_some() {
                bg_scale.SetInput(0, blurred_top, true);
                if let (Some(ref brd), Ok(scaled_img)) =
                    (&self.glass_border_effect, bg_scale.GetOutput())
                {
                    brd.SetInput(0, &scaled_img, true);
                }
                return;
            }
            let sx = (self.width_px as f32) / (self.glass_top_half_w as f32);
            let sy = (self.glass_top_snap_h as f32) / (self.glass_top_half_h as f32);
            let up_xf = Matrix3x2 {
                M11: sx,
                M12: 0.0,
                M21: 0.0,
                M22: sy,
                M31: 0.0,
                M32: 0.0,
            };
            bg_scale.SetInput(0, blurred_top, true);
            let interp_b = if self.surface_style == UiSurfaceStyle::FrostedGlass {
                (D2D1_2DAFFINETRANSFORM_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC.0 as u32).to_le_bytes()
            } else {
                (D2D1_2DAFFINETRANSFORM_INTERPOLATION_MODE_LINEAR.0 as u32).to_le_bytes()
            };
            let _ = bg_scale.SetValue(
                D2D1_2DAFFINETRANSFORM_PROP_INTERPOLATION_MODE.0 as u32,
                D2D1_PROPERTY_TYPE_ENUM,
                &interp_b,
            );
            let xf_b = mat3x2_bytes(up_xf);
            let _ = bg_scale.SetValue(
                D2D1_2DAFFINETRANSFORM_PROP_TRANSFORM_MATRIX.0 as u32,
                D2D1_PROPERTY_TYPE_MATRIX_3X2,
                &xf_b,
            );
            self.bump_stat(|st| st.glass_effect_rebinds += 1);
            let Ok(scaled_img) = bg_scale.GetOutput() else {
                self.glass_batch_bounded_top = None;
                self.glass_batch_top_key = None;
                return;
            };
            let bounded: ID2D1Image = if let Some(ref brd) = self.glass_border_effect {
                brd.SetInput(0, &scaled_img, true);
                self.bump_stat(|st| st.glass_effect_rebinds += 1);
                brd.GetOutput().unwrap_or(scaled_img)
            } else {
                scaled_img
            };
            self.glass_batch_bounded_top = Some(bounded);
            self.glass_batch_top_key = Some(cur_key);
        }
    }

    pub(in crate::d2d_renderer) fn ensure_glass_batch_bounded_bot(&mut self, force_reattach: bool) {
        let (Some(ref blurred_bot), Some(ref bg_scale)) =
            (&self.glass_bot_blurred, &self.glass_bot_bg_scale_effect)
        else {
            return;
        };
        if self.glass_bot_half_w == 0 || self.glass_bot_half_h == 0 || self.glass_bot_snap_h == 0 {
            return;
        }
        let cur_key = (
            blurred_bot.as_raw() as usize,
            self.width_px,
            self.glass_bot_snap_h,
            self.glass_copy_bot_px,
            self.glass_bot_half_w,
            self.glass_bot_half_h,
        );
        if !force_reattach
            && self.glass_batch_bot_key == Some(cur_key)
            && self.glass_batch_bounded_bot.is_some()
        {
            return;
        }
        unsafe {
            if self.glass_batch_bot_key == Some(cur_key) && self.glass_batch_bounded_bot.is_some() {
                bg_scale.SetInput(0, blurred_bot, true);
                if let (Some(ref brd), Ok(scaled_img)) =
                    (&self.glass_bot_border_effect, bg_scale.GetOutput())
                {
                    brd.SetInput(0, &scaled_img, true);
                }
                return;
            }
            let sx = (self.width_px as f32) / (self.glass_bot_half_w as f32);
            let sy = (self.glass_bot_snap_h as f32) / (self.glass_bot_half_h as f32);
            // Maps strip-local [0..half_w, 0..half_bot_h] directly into exact screen pixels
            // [0..width_px, copy_bot_px..height_px] before CLAMP border so displacement coords match 1:1!
            let up_xf = Matrix3x2 {
                M11: sx,
                M12: 0.0,
                M21: 0.0,
                M22: sy,
                M31: 0.0,
                M32: self.glass_copy_bot_px as f32,
            };
            bg_scale.SetInput(0, blurred_bot, true);
            let interp_b = if self.surface_style == UiSurfaceStyle::FrostedGlass {
                (D2D1_2DAFFINETRANSFORM_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC.0 as u32).to_le_bytes()
            } else {
                (D2D1_2DAFFINETRANSFORM_INTERPOLATION_MODE_LINEAR.0 as u32).to_le_bytes()
            };
            let _ = bg_scale.SetValue(
                D2D1_2DAFFINETRANSFORM_PROP_INTERPOLATION_MODE.0 as u32,
                D2D1_PROPERTY_TYPE_ENUM,
                &interp_b,
            );
            let xf_b = mat3x2_bytes(up_xf);
            let _ = bg_scale.SetValue(
                D2D1_2DAFFINETRANSFORM_PROP_TRANSFORM_MATRIX.0 as u32,
                D2D1_PROPERTY_TYPE_MATRIX_3X2,
                &xf_b,
            );
            self.bump_stat(|st| st.glass_effect_rebinds += 1);
            let Ok(scaled_img) = bg_scale.GetOutput() else {
                self.glass_batch_bounded_bot = None;
                self.glass_batch_bot_key = None;
                return;
            };
            let bounded: ID2D1Image = if let Some(ref brd) = self.glass_bot_border_effect {
                brd.SetInput(0, &scaled_img, true);
                self.bump_stat(|st| st.glass_effect_rebinds += 1);
                brd.GetOutput().unwrap_or(scaled_img)
            } else {
                scaled_img
            };
            self.glass_batch_bounded_bot = Some(bounded);
            self.glass_batch_bot_key = Some(cur_key);
        }
    }

    pub(in crate::d2d_renderer) fn ensure_glass_batch_bounded_bg(&mut self, force_reattach: bool) {
        let (Some(ref blurred_snap), Some(ref bg_scale)) =
            (&self.glass_blurred_snapshot, &self.glass_bg_scale_effect)
        else {
            return;
        };
        if self.glass_half_w == 0 || self.glass_half_h == 0 {
            return;
        }
        let cur_key = (
            blurred_snap.as_raw() as usize,
            self.width_px,
            self.height_px,
            self.glass_half_w,
            self.glass_half_h,
        );
        if !force_reattach
            && self.glass_batch_bg_key == Some(cur_key)
            && self.glass_batch_bounded_bg.is_some()
        {
            return;
        }
        unsafe {
            if self.glass_batch_bg_key == Some(cur_key) && self.glass_batch_bounded_bg.is_some() {
                bg_scale.SetInput(0, blurred_snap, true);
                if let (Some(ref brd), Ok(scaled_img)) =
                    (&self.glass_border_effect, bg_scale.GetOutput())
                {
                    brd.SetInput(0, &scaled_img, true);
                }
                return;
            }
            let sx_snap = (self.width_px as f32) / (self.glass_half_w as f32);
            let sy_snap = (self.height_px as f32) / (self.glass_half_h as f32);
            let up_xf = Matrix3x2 {
                M11: sx_snap,
                M12: 0.0,
                M21: 0.0,
                M22: sy_snap,
                M31: 0.0,
                M32: 0.0,
            };
            bg_scale.SetInput(0, blurred_snap, true);
            let interp_b = if self.surface_style == UiSurfaceStyle::FrostedGlass {
                (D2D1_2DAFFINETRANSFORM_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC.0 as u32).to_le_bytes()
            } else {
                (D2D1_2DAFFINETRANSFORM_INTERPOLATION_MODE_LINEAR.0 as u32).to_le_bytes()
            };
            let _ = bg_scale.SetValue(
                D2D1_2DAFFINETRANSFORM_PROP_INTERPOLATION_MODE.0 as u32,
                D2D1_PROPERTY_TYPE_ENUM,
                &interp_b,
            );
            let xf_b = mat3x2_bytes(up_xf);
            let _ = bg_scale.SetValue(
                D2D1_2DAFFINETRANSFORM_PROP_TRANSFORM_MATRIX.0 as u32,
                D2D1_PROPERTY_TYPE_MATRIX_3X2,
                &xf_b,
            );
            self.bump_stat(|st| st.glass_effect_rebinds += 1);
            let Ok(scaled_img) = bg_scale.GetOutput() else {
                self.glass_batch_bounded_bg = None;
                self.glass_batch_bg_key = None;
                return;
            };
            let bounded: ID2D1Image = if let Some(ref brd) = self.glass_border_effect {
                brd.SetInput(0, &scaled_img, true);
                self.bump_stat(|st| st.glass_effect_rebinds += 1);
                brd.GetOutput().unwrap_or(scaled_img)
            } else {
                scaled_img
            };
            self.glass_batch_bounded_bg = Some(bounded);
            self.glass_batch_bg_key = Some(cur_key);
        }
    }

    /// Captures ONLY the floating Liquid Glass horizontal ROI strips (`top_dip` + `bottom_dip`) ONCE per frame
    /// into strip-sized half-resolution offscreen targets (`W × top_px` + `W × bot_px` -> 5x VRAM reduction!)
    /// and executes ONE batched crystal-clear `GaussianBlur` + `1.26x` vibrancy pass strictly over dirty ROIs.
    pub fn begin_glass_backdrop_snapshot(&mut self, reduce_transparency: bool) {
        self.begin_glass_backdrop_snapshot_strips(reduce_transparency, 118.0, 144.0);
    }

    pub fn begin_glass_backdrop_snapshot_strips(
        &mut self,
        reduce_transparency: bool,
        top_dip: f32,
        bottom_dip: f32,
    ) {
        self.glass_top_x_spans_px = [(0, 0); 2];
        self.glass_top_x_span_count = 0;
        self.glass_bot_x_span_px = None;
        self.begin_glass_backdrop_snapshot_strips_ex(
            reduce_transparency,
            top_dip,
            bottom_dip,
            None,
            BACKDROP_DIRTY_ALL,
        );
    }

    pub fn begin_glass_backdrop_snapshot_strips_ex(
        &mut self,
        reduce_transparency: bool,
        top_dip: f32,
        bottom_dip: f32,
        top_bar_solid_bg: Option<Color>,
        backdrop_dirty_mask: u32,
    ) {
        self.glass_snapshot_active = false;
        self.glass_snapshot_strip_mode = false;
        self.glass_gpu_snapshot_ready = false;
        self.glass_strip_top_px = 0;
        self.glass_strip_bot_px = 0;
        self.glass_top_solid_bg = None;
        self.glass_effect_cursor = 0;
        self.glass_effect_overflow_used = false;
        let style = self.resolve_surface_style(reduce_transparency);
        let allow_refract_or_frost = match style {
            UiSurfaceStyle::Solid => false,
            UiSurfaceStyle::FrostedGlass => true,
            UiSurfaceStyle::LiquidGlass => self.glass_refraction_blend > 0.01,
        };
        if !allow_refract_or_frost
            || (self.blur_effect.is_none() && self.liquid_glass_gpu.is_none())
            || self.width_px < 4
            || self.height_px < 4
        {
            self.invalidate_glass_snapshot_cache();
            return;
        }
        let Some(active_tgt) = self.active_draw_target().cloned() else {
            return;
        };
        // Both LiquidGlass & FrostedGlass share the single-flush D3D11 mip-pyramid capture
        // (zero D2D SetTarget ping-pong, zero double Flush); FrostedGlass uses the 4-tap fast
        // pyramid downsample + zero-refraction Gaussian frosted shader!
        let fast_frosted = style == UiSurfaceStyle::FrostedGlass;
        let use_gpu_glass = self.liquid_glass_gpu.is_some() && !self.in_lyrics_transition_sheet;
        let d2d_scale = if fast_frosted {
            self.frosted_glass_resolution_clamped()
        } else {
            0.5
        };
        let frosted_res_q = (self.frosted_glass_resolution_clamped() * 100.0).round() as u32;
        let half_w = ((self.width_px as f32) * d2d_scale)
            .round()
            .clamp(16.0, self.width_px.max(16) as f32) as u32;
        let half_h = ((self.height_px as f32) * d2d_scale)
            .round()
            .clamp(16.0, self.height_px.max(16) as f32) as u32;
        let s = self.dpi_scale.max(1.0);
        let dpi_q = (s * 100.0).round() as u32;
        let pad_px = ((if use_gpu_glass { 28.0 } else { 24.0 }) * s).ceil() as u32;
        let blur_margin_half = (12.0 * s * d2d_scale).ceil().max(4.0);
        let raw_top_px = ((top_dip.max(0.0) * s).ceil() as u32).min(self.height_px);
        let raw_bot_h = ((bottom_dip.max(0.0) * s).ceil() as u32).min(self.height_px);
        let raw_bot_px = self.height_px.saturating_sub(raw_bot_h);
        if raw_top_px == 0 && raw_bot_h == 0 {
            return;
        }
        let copy_top_px = if raw_top_px > 0 {
            ((raw_top_px + pad_px + 1) & !1).min(self.height_px).max(2)
        } else {
            0
        };
        let copy_bot_px = if raw_bot_h > 0 {
            raw_bot_px.saturating_sub(pad_px) & !1
        } else {
            self.height_px
        };
        let bot_copy_h = self.height_px.saturating_sub(copy_bot_px);
        let use_strips = if raw_top_px > 0 && raw_bot_h > 0 {
            copy_top_px + 32 < copy_bot_px
        } else if raw_top_px > 0 {
            copy_top_px + 32 < self.height_px
        } else {
            copy_bot_px > 32
        };

        self.glass_top_solid_bg = if use_strips && raw_top_px > 0 {
            top_bar_solid_bg
        } else {
            None
        };

        let global_mismatch = !use_strips
            || self.glass_cache_w_px != self.width_px
            || self.glass_cache_h_px != self.height_px
            || self.glass_cache_dpi_q != dpi_q
            || self.glass_cache_lyrics_sheet != self.in_lyrics_transition_sheet
            || self.glass_cache_surface_style != style
            || (fast_frosted && self.glass_cache_frosted_res_q != frosted_res_q);
        if global_mismatch {
            self.glass_cache_valid_top = false;
            self.glass_cache_valid_bot = false;
        }

        let top_half_h = ((copy_top_px as f32) * d2d_scale)
            .round()
            .clamp(8.0, copy_top_px.max(8) as f32) as u32;
        let bot_half_h = ((bot_copy_h as f32) * d2d_scale)
            .round()
            .clamp(8.0, bot_copy_h.max(8) as f32) as u32;

        // Honor glass X-spans: capture only the padded horizontal union that glass surfaces
        // in each strip can sample (16 px snapped so mip texel phase matches full width).
        let top_span_n = (self.glass_top_x_span_count as usize).min(2);
        let (top_roi_x, top_roi_w) = crate::liquid_glass_gpu::strip_capture_roi_x(
            &self.glass_top_x_spans_px[..top_span_n],
            self.width_px,
            s,
        );
        let bot_spans: &[(u32, u32)] = match self.glass_bot_x_span_px {
            Some(ref sp) => std::slice::from_ref(sp),
            None => &[],
        };
        let (bot_roi_x, bot_roi_w) =
            crate::liquid_glass_gpu::strip_capture_roi_x(bot_spans, self.width_px, s);

        if use_strips {
            if use_gpu_glass {
                if let Some(ref mut gpu) = self.liquid_glass_gpu {
                    gpu.release_full_window_surface();
                    if !gpu.has_slot(GlassBackdropSlot::TopStrip)
                        || self.glass_gpu_top_w != top_roi_w
                        || self.glass_gpu_top_h != copy_top_px
                    {
                        self.glass_cache_valid_top = false;
                    }
                    if !gpu.has_slot(GlassBackdropSlot::BottomStrip)
                        || self.glass_gpu_bot_w != bot_roi_w
                        || self.glass_gpu_bot_h != bot_copy_h
                    {
                        self.glass_cache_valid_bot = false;
                    }
                }
            } else {
                // Release any stale full-window snapshot textures so strip mode stays at ~2.7 MB VRAM!
                if self.glass_frame_snapshot.is_some()
                    || self.glass_blurred_snapshot.is_some()
                {
                    self.glass_batch_bounded_bg = None;
                    self.glass_batch_bg_key = None;
                    self.glass_frame_snapshot = None;
                    self.glass_snap_w = 0;
                    self.glass_snap_h = 0;
                    self.glass_blurred_snapshot = None;
                    self.glass_half_w = 0;
                    self.glass_half_h = 0;
                    self.gpu_staging_dirty = true;
                }
                if self.glass_top_snap.is_none()
                    || self.glass_top_blurred.is_none()
                    || self.glass_top_snap_w != self.width_px
                    || self.glass_top_snap_h != copy_top_px
                    || self.glass_top_half_w != half_w
                    || self.glass_top_half_h != top_half_h
                {
                    self.glass_cache_valid_top = false;
                }
                if self.glass_bot_snap.is_none()
                    || self.glass_bot_blurred.is_none()
                    || self.glass_bot_snap_w != self.width_px
                    || self.glass_bot_snap_h != bot_copy_h
                    || self.glass_bot_half_w != half_w
                    || self.glass_bot_half_h != bot_half_h
                {
                    self.glass_cache_valid_bot = false;
                }
            }
        }

        let top_geom_match = self.glass_cache_top_px == raw_top_px
            && self.glass_cache_top_x_span_count == self.glass_top_x_span_count
            && self.glass_cache_top_x_spans_px == self.glass_top_x_spans_px;
        let bot_geom_match = self.glass_cache_bot_px == raw_bot_px
            && self.glass_cache_bot_x_span_px == self.glass_bot_x_span_px;

        if (backdrop_dirty_mask & BACKDROP_DIRTY_TOP) != 0 {
            self.glass_cache_valid_top = false;
        }
        if (backdrop_dirty_mask & BACKDROP_DIRTY_BOTTOM) != 0 {
            self.glass_cache_valid_bot = false;
        }

        let need_top_gpu = use_strips && raw_top_px > 0 && self.glass_top_solid_bg.is_none();
        let need_bot_gpu = use_strips && raw_bot_h > 0;
        let top_cache_hit = need_top_gpu
            && self.glass_cache_valid_top
            && top_geom_match
            && (backdrop_dirty_mask & BACKDROP_DIRTY_TOP) == 0;
        let bot_cache_hit = need_bot_gpu
            && self.glass_cache_valid_bot
            && bot_geom_match
            && (backdrop_dirty_mask & BACKDROP_DIRTY_BOTTOM) == 0;
        if top_cache_hit {
            self.bump_stat(|st| st.glass_snapshot_cache_hits += 1);
        }
        if bot_cache_hit {
            self.bump_stat(|st| st.glass_snapshot_cache_hits += 1);
        }

        let draw_top = need_top_gpu && !top_cache_hit;
        let draw_bot = need_bot_gpu && !bot_cache_hit;
        let draw_full = !use_strips;

        if !draw_top && !draw_bot && !draw_full {
            self.glass_strip_top_px = if raw_top_px > 0 { raw_top_px } else { 0 };
            self.glass_strip_bot_px = if raw_bot_h > 0 { raw_bot_px } else { self.height_px };
            self.glass_copy_top_px = copy_top_px;
            self.glass_copy_bot_px = copy_bot_px;
            self.glass_snapshot_strip_mode = true;
            self.glass_snapshot_active =
                self.glass_top_solid_bg.is_some() || top_cache_hit || bot_cache_hit;
            if use_gpu_glass {
                self.glass_gpu_snapshot_ready = self.glass_snapshot_active;
            } else {
                if top_cache_hit {
                    self.ensure_glass_batch_bounded_top(false);
                }
                if bot_cache_hit {
                    self.ensure_glass_batch_bounded_bot(false);
                }
            }
            return;
        }

        // Fast native D3D11 mip-pyramid capture path (1 single flush, zero D2D SetTarget switches!)
        if use_gpu_glass {
            self.flush_dc();
            self.glass_local_fallback_pending_flush.set(false);
            self.bump_stat(|st| st.glass_snapshot_flushes += 1);

            let mut gpu_ok = true;
            let mut did_pyramid = false;
            if let Some(ref mut gpu) = self.liquid_glass_gpu {
                gpu.set_dpi_scale(s);
                if use_strips {
                    if draw_top {
                        if gpu.capture_and_build_pyramid_ex(
                            GlassBackdropSlot::TopStrip,
                            &active_tgt,
                            top_roi_x,
                            0,
                            top_roi_w,
                            copy_top_px,
                            fast_frosted,
                        ) {
                            did_pyramid = true;
                        } else {
                            gpu_ok = false;
                        }
                    }
                    if gpu_ok && draw_bot {
                        if gpu.capture_and_build_pyramid_ex(
                            GlassBackdropSlot::BottomStrip,
                            &active_tgt,
                            bot_roi_x,
                            copy_bot_px,
                            bot_roi_w,
                            bot_copy_h,
                            fast_frosted,
                        ) {
                            did_pyramid = true;
                        } else {
                            gpu_ok = false;
                        }
                    }
                } else if gpu.capture_and_build_pyramid_ex(
                    GlassBackdropSlot::FullWindow,
                    &active_tgt,
                    0,
                    0,
                    self.width_px,
                    self.height_px,
                    fast_frosted,
                ) {
                    did_pyramid = true;
                } else {
                    gpu_ok = false;
                }
            } else {
                gpu_ok = false;
            }

            if gpu_ok && did_pyramid {
                self.bump_stat(|st| st.glass_snapshot_blurs += 1);
                self.glass_snapshot_write_gen = self.glass_snapshot_write_gen.wrapping_add(1);
                self.glass_strip_top_px = if raw_top_px > 0 { raw_top_px } else { 0 };
                self.glass_strip_bot_px = if raw_bot_h > 0 { raw_bot_px } else { self.height_px };
                self.glass_copy_top_px = copy_top_px;
                self.glass_copy_bot_px = copy_bot_px;
                self.glass_cache_w_px = self.width_px;
                self.glass_cache_h_px = self.height_px;
                self.glass_cache_dpi_q = dpi_q;
                self.glass_cache_lyrics_sheet = self.in_lyrics_transition_sheet;
                self.glass_cache_surface_style = style;
                self.glass_cache_frosted_res_q = frosted_res_q;
                if use_strips {
                    if draw_top {
                        self.glass_cache_valid_top = true;
                        self.glass_gpu_top_w = top_roi_w;
                        self.glass_gpu_top_h = copy_top_px;
                        self.glass_cache_top_px = raw_top_px;
                        self.glass_cache_top_x_spans_px = self.glass_top_x_spans_px;
                        self.glass_cache_top_x_span_count = self.glass_top_x_span_count;
                    }
                    if draw_bot {
                        self.glass_cache_valid_bot = true;
                        self.glass_gpu_bot_w = bot_roi_w;
                        self.glass_gpu_bot_h = bot_copy_h;
                        self.glass_cache_bot_px = raw_bot_px;
                        self.glass_cache_bot_x_span_px = self.glass_bot_x_span_px;
                    }
                }
                self.glass_snapshot_strip_mode = use_strips;
                self.glass_gpu_snapshot_ready = true;
                self.glass_snapshot_active = true;
                return;
            }
        }

        unsafe {
            let alpha_mode = if self.premultiplied_swapchain {
                D2D1_ALPHA_MODE_PREMULTIPLIED
            } else {
                D2D1_ALPHA_MODE_IGNORE
            };
            let snap_props = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: alpha_mode,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                bitmapOptions: D2D1_BITMAP_OPTIONS_NONE,
                colorContext: std::mem::ManuallyDrop::new(None),
            };
            let half_props = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET,
                colorContext: std::mem::ManuallyDrop::new(None),
            };

            if use_strips {
                if draw_top
                    && (self.glass_top_snap.is_none()
                        || self.glass_top_snap_w != self.width_px
                        || self.glass_top_snap_h != copy_top_px
                        || self.glass_top_blurred.is_none()
                        || self.glass_top_half_w != half_w
                        || self.glass_top_half_h != top_half_h)
                {
                    self.glass_batch_bounded_top = None;
                    self.glass_batch_top_key = None;
                    let snap_sz = D2D_SIZE_U {
                        width: self.width_px,
                        height: copy_top_px,
                    };
                    let half_sz = D2D_SIZE_U {
                        width: half_w,
                        height: top_half_h,
                    };
                    if let (Ok(tsnap), Ok(thblur)) = (
                        self.dc.CreateBitmap(snap_sz, None, 0, &snap_props),
                        self.dc.CreateBitmap(half_sz, None, 0, &half_props),
                    ) {
                        self.glass_top_snap_w = self.width_px;
                        self.glass_top_snap_h = copy_top_px;
                        self.glass_top_half_w = half_w;
                        self.glass_top_half_h = top_half_h;
                        self.glass_top_snap = Some(tsnap);
                        self.glass_top_blurred = Some(thblur);
                        self.gpu_staging_dirty = true;
                    }
                }
                if draw_bot
                    && (self.glass_bot_snap.is_none()
                        || self.glass_bot_snap_w != self.width_px
                        || self.glass_bot_snap_h != bot_copy_h
                        || self.glass_bot_blurred.is_none()
                        || self.glass_bot_half_w != half_w
                        || self.glass_bot_half_h != bot_half_h)
                {
                    self.glass_batch_bounded_bot = None;
                    self.glass_batch_bot_key = None;
                    let snap_sz = D2D_SIZE_U {
                        width: self.width_px,
                        height: bot_copy_h,
                    };
                    let half_sz = D2D_SIZE_U {
                        width: half_w,
                        height: bot_half_h,
                    };
                    if let (Ok(bsnap), Ok(bhblur)) = (
                        self.dc.CreateBitmap(snap_sz, None, 0, &snap_props),
                        self.dc.CreateBitmap(half_sz, None, 0, &half_props),
                    ) {
                        self.glass_bot_snap_w = self.width_px;
                        self.glass_bot_snap_h = bot_copy_h;
                        self.glass_bot_half_w = half_w;
                        self.glass_bot_half_h = bot_half_h;
                        self.glass_bot_snap = Some(bsnap);
                        self.glass_bot_blurred = Some(bhblur);
                        self.gpu_staging_dirty = true;
                    }
                }
            } else {
                if self.glass_frame_snapshot.is_none()
                    || self.glass_snap_w != self.width_px
                    || self.glass_snap_h != self.height_px
                {
                    if let Ok(bmp) = self.dc.CreateBitmap(
                        D2D_SIZE_U {
                            width: self.width_px,
                            height: self.height_px,
                        },
                        None,
                        0,
                        &snap_props,
                    ) {
                        self.glass_snap_w = self.width_px;
                        self.glass_snap_h = self.height_px;
                        self.glass_frame_snapshot = Some(bmp);
                        self.gpu_staging_dirty = true;
                    }
                }
                if self.glass_blurred_snapshot.is_none()
                    || self.glass_half_w != half_w
                    || self.glass_half_h != half_h
                {
                    self.invalidate_glass_snapshot_cache();
                    let half_sz = D2D_SIZE_U {
                        width: half_w,
                        height: half_h,
                    };
                    if let Ok(hblur) = self.dc.CreateBitmap(half_sz, None, 0, &half_props) {
                        self.glass_half_w = half_w;
                        self.glass_half_h = half_h;
                        self.glass_blurred_snapshot = Some(hblur);
                        self.gpu_staging_dirty = true;
                    }
                }
            }

            let mut top_spans = [(0u32, self.width_px); 2];
            let top_n: usize = if self.glass_top_x_span_count > 0 {
                let n = (self.glass_top_x_span_count as usize).min(2);
                top_spans[..n].copy_from_slice(&self.glass_top_x_spans_px[..n]);
                n
            } else {
                1
            };
            let bot_span = self.glass_bot_x_span_px.unwrap_or((0, self.width_px));

            self.flush_dc();
            self.glass_local_fallback_pending_flush.set(false);
            self.bump_stat(|st| st.glass_snapshot_flushes += 1);

            if use_strips {
                if draw_top {
                    let Some(ref tsnap) = self.glass_top_snap else {
                        return;
                    };
                    for &(xl, xr) in &top_spans[..top_n] {
                        let copy_l = xl.saturating_sub(pad_px) & !1;
                        let copy_r = ((xr + pad_px + 1) & !1).min(self.width_px);
                        if copy_r <= copy_l + 1 {
                            continue;
                        }
                        let top_u = D2D_RECT_U {
                            left: copy_l,
                            top: 0,
                            right: copy_r,
                            bottom: copy_top_px,
                        };
                        let dst_top = D2D_POINT_2U { x: copy_l, y: 0 };
                        if tsnap
                            .CopyFromBitmap(Some(&dst_top), &active_tgt, Some(&top_u))
                            .is_err()
                        {
                            return;
                        }
                    }
                }
                if draw_bot {
                    let Some(ref bsnap) = self.glass_bot_snap else {
                        return;
                    };
                    let (xl, xr) = bot_span;
                    let copy_l = xl.saturating_sub(pad_px) & !1;
                    let copy_r = ((xr + pad_px + 1) & !1).min(self.width_px);
                    if copy_r > copy_l + 1 {
                        let bot_u = D2D_RECT_U {
                            left: copy_l,
                            top: copy_bot_px,
                            right: copy_r,
                            bottom: self.height_px,
                        };
                        let dst_bot = D2D_POINT_2U { x: copy_l, y: 0 };
                        if bsnap
                            .CopyFromBitmap(Some(&dst_bot), &active_tgt, Some(&bot_u))
                            .is_err()
                        {
                            return;
                        }
                    }
                }
            } else {
                let Some(ref snap_bmp) = self.glass_frame_snapshot else {
                    return;
                };
                let src_u = D2D_RECT_U {
                    left: 0,
                    top: 0,
                    right: self.width_px,
                    bottom: self.height_px,
                };
                let dst_pt = D2D_POINT_2U { x: 0, y: 0 };
                if snap_bmp
                    .CopyFromBitmap(Some(&dst_pt), &active_tgt, Some(&src_u))
                    .is_err()
                {
                    return;
                }
            }

            let mut saved_xf = Matrix3x2::identity();
            self.dc.GetTransform(&mut saved_xf);
            let sx_to_half = (half_w as f32) / (self.width_px as f32);
            let sigma_half = if style == UiSurfaceStyle::FrostedGlass {
                self.frosted_d2d_sigma_scaled(self.dpi_scale)
            } else {
                (3.8 * self.dpi_scale * 0.5).clamp(1.6, 5.5)
            };
            let opt = D2D1_GAUSSIANBLUR_OPTIMIZATION_SPEED.0 as u32;
            let border_mode = D2D1_BORDER_MODE_HARD.0 as u32;
            let vib_mat = mat5x4_bytes(Self::build_glass_vibrancy_matrix(1.26, 1.03, 0.012));

            // Detach upstream/downstream effect inputs BEFORE binding `thblur`/`bhblur`/`blurred_snap`
            // as render targets so D2D1/D3D11 never sees RTV/SRV aliasing.
            if use_strips {
                if draw_top {
                    if let Some(ref e) = self.glass_top_downscale_effect {
                        e.SetInput(0, None::<&ID2D1Image>, true);
                    }
                    if let Some(ref e) = self.blur_effect {
                        e.SetInput(0, None::<&ID2D1Image>, true);
                    }
                    if let Some(ref e) = self.glass_vibrancy_effect {
                        e.SetInput(0, None::<&ID2D1Image>, true);
                    }
                    if let Some(ref e) = self.glass_bg_scale_effect {
                        e.SetInput(0, None::<&ID2D1Image>, true);
                    }
                }
                if draw_bot {
                    if let Some(ref e) = self.glass_bot_downscale_effect {
                        e.SetInput(0, None::<&ID2D1Image>, true);
                    }
                    if let Some(ref e) = self.glass_bot_blur_effect {
                        e.SetInput(0, None::<&ID2D1Image>, true);
                    }
                    if let Some(ref e) = self.glass_bot_vibrancy_effect {
                        e.SetInput(0, None::<&ID2D1Image>, true);
                    }
                    if let Some(ref e) = self.glass_bot_bg_scale_effect {
                        e.SetInput(0, None::<&ID2D1Image>, true);
                    }
                }
            } else {
                if let Some(ref e) = self.glass_top_downscale_effect {
                    e.SetInput(0, None::<&ID2D1Image>, true);
                }
                if let Some(ref e) = self.blur_effect {
                    e.SetInput(0, None::<&ID2D1Image>, true);
                }
                if let Some(ref e) = self.glass_vibrancy_effect {
                    e.SetInput(0, None::<&ID2D1Image>, true);
                }
                if let Some(ref e) = self.glass_bg_scale_effect {
                    e.SetInput(0, None::<&ID2D1Image>, true);
                }
            }

            // Suspend any active R4 dirty-rect clip before switching D2D render targets (`SetTarget`).
            self.suspend_dirty_clip();

            let mut did_blur_pass = false;
            if use_strips {
                // Top strip: single-pass GPU chain `tsnap (already materialized via CopyFromBitmap)
                // -> 0.5x AffineTransform -> GaussianBlur -> ColorMatrix -> thblur` (zero intermediate RT!)
                if draw_top {
                    if let (Some(ref tsnap), Some(ref thblur), Some(ref down), Some(ref blur)) = (
                        &self.glass_top_snap,
                        &self.glass_top_blurred,
                        &self.glass_top_downscale_effect,
                        &self.blur_effect,
                    ) {
                        let sy_top = (top_half_h as f32) / (copy_top_px.max(1) as f32);
                        let down_xf = mat3x2_bytes(Matrix3x2 {
                            M11: sx_to_half,
                            M12: 0.0,
                            M21: 0.0,
                            M22: sy_top,
                            M31: 0.0,
                            M32: 0.0,
                        });
                        down.SetInput(0, tsnap, true);
                        let _ = down.SetValue(
                            D2D1_2DAFFINETRANSFORM_PROP_TRANSFORM_MATRIX.0 as u32,
                            D2D1_PROPERTY_TYPE_MATRIX_3X2,
                            &down_xf,
                        );

                        self.dc.SetTarget(thblur);
                        self.dc.SetDpi(96.0, 96.0);
                        self.dc.SetTransform(&Matrix3x2::identity());
                        if let Ok(down_out) = down.GetOutput() {
                            blur.SetInput(0, &down_out, true);
                            let _ = blur.SetValue(
                                D2D1_GAUSSIANBLUR_PROP_STANDARD_DEVIATION.0 as u32,
                                D2D1_PROPERTY_TYPE_FLOAT,
                                &sigma_half.to_le_bytes(),
                            );
                            let _ = blur.SetValue(
                                D2D1_GAUSSIANBLUR_PROP_OPTIMIZATION.0 as u32,
                                D2D1_PROPERTY_TYPE_UINT32,
                                &opt.to_le_bytes(),
                            );
                            let _ = blur.SetValue(
                                D2D1_GAUSSIANBLUR_PROP_BORDER_MODE.0 as u32,
                                D2D1_PROPERTY_TYPE_UINT32,
                                &border_mode.to_le_bytes(),
                            );
                            let final_top = if let (Some(ref vib), Ok(b_out)) =
                                (&self.glass_vibrancy_effect, blur.GetOutput())
                            {
                                vib.SetInput(0, &b_out, true);
                                let _ = vib.SetValue(
                                    D2D1_COLORMATRIX_PROP_COLOR_MATRIX.0 as u32,
                                    D2D1_PROPERTY_TYPE_BLOB,
                                    &vib_mat,
                                );
                                vib.GetOutput().ok().or(Some(b_out))
                            } else {
                                blur.GetOutput().ok()
                            };
                            if let Some(img) = final_top {
                                for &(xl, xr) in &top_spans[..top_n] {
                                    let blur_l = ((xl as f32) * sx_to_half - blur_margin_half)
                                        .floor()
                                        .max(0.0);
                                    let blur_r = ((xr as f32) * sx_to_half + blur_margin_half)
                                        .ceil()
                                        .min(half_w as f32);
                                    if blur_r <= blur_l + 1.0 {
                                        continue;
                                    }
                                    let top_img_rc = D2D_RECT_F {
                                        left: blur_l,
                                        top: 0.0,
                                        right: blur_r,
                                        bottom: top_half_h as f32,
                                    };
                                    self.dc.DrawImage(
                                        &img,
                                        Some(&pt2(blur_l, 0.0)),
                                        Some(&top_img_rc),
                                        D2D1_INTERPOLATION_MODE_LINEAR,
                                        windows::Win32::Graphics::Direct2D::Common::D2D1_COMPOSITE_MODE_SOURCE_COPY,
                                    );
                                }
                                did_blur_pass = true;
                            }
                        }
                    }
                }

                // Bottom strip: single-pass GPU chain `bsnap -> 0.5x AffineTransform -> GaussianBlur
                // -> ColorMatrix -> bhblur` using independent effect instances (0 intermediate flush!).
                if draw_bot {
                    let shares_top_eff = self.glass_bot_blur_effect.is_none()
                        || self.glass_bot_downscale_effect.is_none();
                    if draw_top && shares_top_eff {
                        self.flush_dc();
                    }
                    let bot_down_eff = self
                        .glass_bot_downscale_effect
                        .as_ref()
                        .or(self.glass_top_downscale_effect.as_ref());
                    let bot_blur_eff = self
                        .glass_bot_blur_effect
                        .as_ref()
                        .or(self.blur_effect.as_ref());
                    let bot_vib_eff = self
                        .glass_bot_vibrancy_effect
                        .as_ref()
                        .or(self.glass_vibrancy_effect.as_ref());
                    if let (Some(ref bsnap), Some(ref bhblur), Some(down), Some(blur)) = (
                        &self.glass_bot_snap,
                        &self.glass_bot_blurred,
                        bot_down_eff,
                        bot_blur_eff,
                    ) {
                        let sy_bot = (bot_half_h as f32) / (bot_copy_h.max(1) as f32);
                        let down_xf = mat3x2_bytes(Matrix3x2 {
                            M11: sx_to_half,
                            M12: 0.0,
                            M21: 0.0,
                            M22: sy_bot,
                            M31: 0.0,
                            M32: 0.0,
                        });
                        down.SetInput(0, bsnap, true);
                        let _ = down.SetValue(
                            D2D1_2DAFFINETRANSFORM_PROP_TRANSFORM_MATRIX.0 as u32,
                            D2D1_PROPERTY_TYPE_MATRIX_3X2,
                            &down_xf,
                        );

                        self.dc.SetTarget(bhblur);
                        self.dc.SetDpi(96.0, 96.0);
                        self.dc.SetTransform(&Matrix3x2::identity());
                        if let Ok(down_out) = down.GetOutput() {
                            blur.SetInput(0, &down_out, true);
                            let _ = blur.SetValue(
                                D2D1_GAUSSIANBLUR_PROP_STANDARD_DEVIATION.0 as u32,
                                D2D1_PROPERTY_TYPE_FLOAT,
                                &sigma_half.to_le_bytes(),
                            );
                            let _ = blur.SetValue(
                                D2D1_GAUSSIANBLUR_PROP_OPTIMIZATION.0 as u32,
                                D2D1_PROPERTY_TYPE_UINT32,
                                &opt.to_le_bytes(),
                            );
                            let _ = blur.SetValue(
                                D2D1_GAUSSIANBLUR_PROP_BORDER_MODE.0 as u32,
                                D2D1_PROPERTY_TYPE_UINT32,
                                &border_mode.to_le_bytes(),
                            );
                            let final_bot = if let (Some(vib), Ok(b_out)) =
                                (bot_vib_eff, blur.GetOutput())
                            {
                                vib.SetInput(0, &b_out, true);
                                let _ = vib.SetValue(
                                    D2D1_COLORMATRIX_PROP_COLOR_MATRIX.0 as u32,
                                    D2D1_PROPERTY_TYPE_BLOB,
                                    &vib_mat,
                                );
                                vib.GetOutput().ok().or(Some(b_out))
                            } else {
                                blur.GetOutput().ok()
                            };
                            if let Some(img) = final_bot {
                                let (xl, xr) = bot_span;
                                let blur_l = ((xl as f32) * sx_to_half - blur_margin_half)
                                    .floor()
                                    .max(0.0);
                                let blur_r = ((xr as f32) * sx_to_half + blur_margin_half)
                                    .ceil()
                                    .min(half_w as f32);
                                if blur_r > blur_l + 1.0 {
                                    let bot_img_rc = D2D_RECT_F {
                                        left: blur_l,
                                        top: 0.0,
                                        right: blur_r,
                                        bottom: bot_half_h as f32,
                                    };
                                    self.dc.DrawImage(
                                        &img,
                                        Some(&pt2(blur_l, 0.0)),
                                        Some(&bot_img_rc),
                                        D2D1_INTERPOLATION_MODE_LINEAR,
                                        windows::Win32::Graphics::Direct2D::Common::D2D1_COMPOSITE_MODE_SOURCE_COPY,
                                    );
                                }
                                did_blur_pass = true;
                            }
                        }
                    }
                }

                if did_blur_pass {
                    self.bump_stat(|st| st.glass_snapshot_blurs += 1);
                    self.glass_snapshot_write_gen = self.glass_snapshot_write_gen.wrapping_add(1);
                    self.glass_strip_top_px = if raw_top_px > 0 { raw_top_px } else { 0 };
                    self.glass_strip_bot_px = if raw_bot_h > 0 { raw_bot_px } else { self.height_px };
                    self.glass_copy_top_px = copy_top_px;
                    self.glass_copy_bot_px = copy_bot_px;
                    self.glass_cache_w_px = self.width_px;
                    self.glass_cache_h_px = self.height_px;
                    self.glass_cache_dpi_q = dpi_q;
                    self.glass_cache_lyrics_sheet = self.in_lyrics_transition_sheet;
                    self.glass_cache_surface_style = style;
                    self.glass_cache_frosted_res_q = frosted_res_q;
                    if draw_top {
                        self.glass_cache_valid_top = true;
                        self.glass_cache_top_px = raw_top_px;
                        self.glass_cache_top_x_spans_px = self.glass_top_x_spans_px;
                        self.glass_cache_top_x_span_count = self.glass_top_x_span_count;
                    }
                    if draw_bot {
                        self.glass_cache_valid_bot = true;
                        self.glass_cache_bot_px = raw_bot_px;
                        self.glass_cache_bot_x_span_px = self.glass_bot_x_span_px;
                    }
                    self.glass_snapshot_strip_mode = true;
                    self.glass_snapshot_active = true;
                }
            } else if let (
                Some(ref snap_bmp),
                Some(ref blurred_snap),
                Some(ref down),
                Some(ref blur),
            ) = (
                &self.glass_frame_snapshot,
                &self.glass_blurred_snapshot,
                &self.glass_top_downscale_effect,
                &self.blur_effect,
            ) {
                let half_rc = D2D_RECT_F {
                    left: 0.0,
                    top: 0.0,
                    right: half_w as f32,
                    bottom: half_h as f32,
                };
                let sy_full = (half_h as f32) / (self.height_px.max(1) as f32);
                let down_xf = mat3x2_bytes(Matrix3x2 {
                    M11: sx_to_half,
                    M12: 0.0,
                    M21: 0.0,
                    M22: sy_full,
                    M31: 0.0,
                    M32: 0.0,
                });
                down.SetInput(0, snap_bmp, true);
                let _ = down.SetValue(
                    D2D1_2DAFFINETRANSFORM_PROP_TRANSFORM_MATRIX.0 as u32,
                    D2D1_PROPERTY_TYPE_MATRIX_3X2,
                    &down_xf,
                );

                self.dc.SetTarget(blurred_snap);
                self.dc.SetDpi(96.0, 96.0);
                self.dc.SetTransform(&Matrix3x2::identity());
                if let Ok(down_out) = down.GetOutput() {
                    blur.SetInput(0, &down_out, true);
                    let _ = blur.SetValue(
                        D2D1_GAUSSIANBLUR_PROP_STANDARD_DEVIATION.0 as u32,
                        D2D1_PROPERTY_TYPE_FLOAT,
                        &sigma_half.to_le_bytes(),
                    );
                    let _ = blur.SetValue(
                        D2D1_GAUSSIANBLUR_PROP_OPTIMIZATION.0 as u32,
                        D2D1_PROPERTY_TYPE_UINT32,
                        &opt.to_le_bytes(),
                    );
                    let _ = blur.SetValue(
                        D2D1_GAUSSIANBLUR_PROP_BORDER_MODE.0 as u32,
                        D2D1_PROPERTY_TYPE_UINT32,
                        &border_mode.to_le_bytes(),
                    );
                    let final_blur = if let (Some(ref vib), Ok(b_out)) =
                        (&self.glass_vibrancy_effect, blur.GetOutput())
                    {
                        vib.SetInput(0, &b_out, true);
                        let _ = vib.SetValue(
                            D2D1_COLORMATRIX_PROP_COLOR_MATRIX.0 as u32,
                            D2D1_PROPERTY_TYPE_BLOB,
                            &vib_mat,
                        );
                        vib.GetOutput().ok().or(Some(b_out))
                    } else {
                        blur.GetOutput().ok()
                    };
                    if let Some(img) = final_blur {
                        self.bump_stat(|st| st.glass_snapshot_blurs += 1);
                        self.glass_snapshot_write_gen = self.glass_snapshot_write_gen.wrapping_add(1);
                        self.dc.DrawImage(
                            &img,
                            Some(&pt2(0.0, 0.0)),
                            Some(&half_rc),
                            D2D1_INTERPOLATION_MODE_LINEAR,
                            windows::Win32::Graphics::Direct2D::Common::D2D1_COMPOSITE_MODE_SOURCE_COPY,
                        );
                        self.glass_snapshot_strip_mode = false;
                        self.glass_snapshot_active = true;
                        did_blur_pass = true;
                    }
                }
            }

            // Direct2D 1.1 requires a Flush barrier between drawing into an offscreen target
            // (`thblur`/`bhblur`/`blurred_snap`) and reading it back via an `ID2D1Effect`
            // (`glass_bg_scale_effect -> DisplacementMap -> ImageBrush`) within the same frame.
            // One single Flush here covers BOTH top and bottom strips with zero frame lag!
            if did_blur_pass {
                self.flush_dc();
            }

            // Restore active render target, DPI, transform, and any suspended R4 dirty clip
            self.dc.SetTarget(&active_tgt);
            let main_dpi = 96.0 * self.dpi_scale;
            self.dc.SetDpi(main_dpi, main_dpi);
            self.dc.SetTransform(&saved_xf);
            self.resume_dirty_clip();
        }

        if self.glass_snapshot_active {
            if self.glass_snapshot_strip_mode {
                if need_top_gpu {
                    self.ensure_glass_batch_bounded_top(draw_top);
                }
                if need_bot_gpu {
                    self.ensure_glass_batch_bounded_bot(draw_bot);
                }
            } else {
                self.ensure_glass_batch_bounded_bg(draw_full);
            }
        }
    }

    pub fn end_glass_backdrop_snapshot(&mut self) {
        self.glass_snapshot_active = false;
        self.glass_snapshot_strip_mode = false;
        self.glass_gpu_snapshot_ready = false;
        self.glass_strip_top_px = 0;
        self.glass_strip_bot_px = 0;
        self.glass_top_solid_bg = None;
        self.glass_top_x_spans_px = [(0, 0); 2];
        self.glass_top_x_span_count = 0;
        self.glass_bot_x_span_px = None;
        self.glass_effect_cursor = 0;
        self.glass_effect_overflow_used = false;
        unsafe {
            if let Some(ref b) = self.glass_image_brush {
                b.SetImage(None::<&ID2D1Image>);
            }
        }
    }

    /// Evaluates the C2-continuous quintic Hermite (`6u^5 - 15u^4 + 10u^3`) continuous-curvature
    /// squircle SDF convex glass lens normalized displacement `(dx, dy)` in `[-1.0, 1.0]` at
    /// centered coordinates `(px, py)`.
    #[inline]
    pub(in crate::d2d_renderer) fn eval_sdf_glass_lens_offset(
        px: f32,
        py: f32,
        bx: f32,
        by: f32,
        r: f32,
        bezel_w: f32,
        inv_bezel: f32,
    ) -> (f32, f32) {
        let hx = bx + r;
        let hy = by + r;
        let sdf = crate::liquid_glass_gpu::eval_continuous_squircle_sdf(px, py, hx, hy, r);
        let d_edge = (-sdf).max(0.0);
        if d_edge >= bezel_w {
            return (0.0, 0.0);
        }

        let k_soft = (hx.min(hy) * 0.08).clamp(1.5, 12.0);
        let eps = 0.5_f32;
        let gx = crate::liquid_glass_gpu::eval_continuous_squircle_sdf_soft(
            px + eps,
            py,
            hx,
            hy,
            r,
            k_soft,
        ) - crate::liquid_glass_gpu::eval_continuous_squircle_sdf_soft(
            px - eps,
            py,
            hx,
            hy,
            r,
            k_soft,
        );
        let gy = crate::liquid_glass_gpu::eval_continuous_squircle_sdf_soft(
            px,
            py + eps,
            hx,
            hy,
            r,
            k_soft,
        ) - crate::liquid_glass_gpu::eval_continuous_squircle_sdf_soft(
            px,
            py - eps,
            hx,
            hy,
            r,
            k_soft,
        );
        let len = gx.hypot(gy).max(1e-5);
        let (nx, ny) = (gx / len, gy / len);

        let u = (1.0 - d_edge * inv_bezel).clamp(0.0, 1.0);
        // C2 quintic smootherstep (zero 1st & 2nd derivative at core boundary -> zero seam on 4K HiDPI!)
        let quintic = u * u * u * (u * (u * 6.0 - 15.0) + 10.0);
        let mag = quintic * (0.24 + 0.76 * u * u);
        // Convex perimeter bends viewing rays INWARD along -normal
        (-mag * nx, -mag * ny)
    }

    /// Generates an IEEE-754 16-bit float (`DXGI_FORMAT_R16G16B16A16_FLOAT`, `[R=dx, G=dy, B=0.5, A=1.0]`)
    /// SDF convex glass lens displacement map with zero 8-bit staircase banding even on 4K 200% HiDPI!
    pub fn generate_liquid_glass_sdf_displacement_map_f16(
        map_w: u32,
        map_h: u32,
        rect_w: f32,
        rect_h: f32,
        radius: f32,
    ) -> Vec<u16> {
        let mw = map_w.max(2);
        let mh = map_h.max(2);
        let rw = rect_w.max(2.0);
        let rh = rect_h.max(2.0);
        let hx = rw * 0.5;
        let hy = rh * 0.5;
        let r = radius.clamp(0.0, hx.min(hy));
        let bx = (hx - r).max(0.0);
        let by = (hy - r).max(0.0);
        let bezel_w = (rw.min(rh) * 0.24).clamp(6.0, 42.0).min(hx.min(hy).max(1.0));
        let inv_bezel = 1.0 / bezel_w.max(1.0);

        const HALF_05: u16 = 0x3800; // exact 0.5 in IEEE-754 binary16
        const HALF_10: u16 = 0x3C00; // exact 1.0 in IEEE-754 binary16

        let mut data = vec![0u16; (mw * mh * 4) as usize];
        for iy in 0..mh {
            let py = ((iy as f32 + 0.5) / (mh as f32)) * rh - hy;
            for ix in 0..mw {
                let px = ((ix as f32 + 0.5) / (mw as f32)) * rw - hx;
                let (dx_norm, dy_norm) =
                    Self::eval_sdf_glass_lens_offset(px, py, bx, by, r, bezel_w, inv_bezel);
                let idx = ((iy * mw + ix) * 4) as usize;
                data[idx] = f32_to_f16_bits((0.5 + dx_norm * 0.5).clamp(0.0, 1.0));
                data[idx + 1] = f32_to_f16_bits((0.5 + dy_norm * 0.5).clamp(0.0, 1.0));
                data[idx + 2] = HALF_05;
                data[idx + 3] = HALF_10;
            }
        }
        data
    }

    /// Generates an analytical C2 quintic SDF convex glass lens displacement map in BGRA8 layout
    /// (`[B, G=dy, R=dx, A=255]`) with 4×4 Bayer dithering on the bezel (fallback when FP16 is unavailable).
    pub fn generate_liquid_glass_sdf_displacement_map(
        map_w: u32,
        map_h: u32,
        rect_w: f32,
        rect_h: f32,
        radius: f32,
    ) -> Vec<u8> {
        const BAYER4: [f32; 16] = [
            0.0 / 16.0, 8.0 / 16.0, 2.0 / 16.0, 10.0 / 16.0,
            12.0 / 16.0, 4.0 / 16.0, 14.0 / 16.0, 6.0 / 16.0,
            3.0 / 16.0, 11.0 / 16.0, 1.0 / 16.0, 9.0 / 16.0,
            15.0 / 16.0, 7.0 / 16.0, 13.0 / 16.0, 5.0 / 16.0,
        ];
        let mw = map_w.max(2);
        let mh = map_h.max(2);
        let rw = rect_w.max(2.0);
        let rh = rect_h.max(2.0);
        let hx = rw * 0.5;
        let hy = rh * 0.5;
        let r = radius.clamp(0.0, hx.min(hy));
        let bx = (hx - r).max(0.0);
        let by = (hy - r).max(0.0);
        let bezel_w = (rw.min(rh) * 0.24).clamp(6.0, 42.0).min(hx.min(hy).max(1.0));
        let inv_bezel = 1.0 / bezel_w.max(1.0);

        let mut pixels = vec![0u8; (mw * mh * 4) as usize];
        for iy in 0..mh {
            let py = ((iy as f32 + 0.5) / (mh as f32)) * rh - hy;
            let by_idx = ((iy & 3) * 4) as usize;
            for ix in 0..mw {
                let px = ((ix as f32 + 0.5) / (mw as f32)) * rw - hx;
                let (dx_norm, dy_norm) =
                    Self::eval_sdf_glass_lens_offset(px, py, bx, by, r, bezel_w, inv_bezel);
                let dither = if dx_norm != 0.0 || dy_norm != 0.0 {
                    (BAYER4[by_idx + ((ix & 3) as usize)] - 0.5) / 255.0
                } else {
                    0.0
                };
                let r_u8 = ((0.5 + dx_norm * 0.5 + dither) * 255.0)
                    .round()
                    .clamp(0.0, 255.0) as u8;
                let g_u8 = ((0.5 + dy_norm * 0.5 + dither) * 255.0)
                    .round()
                    .clamp(0.0, 255.0) as u8;
                let idx = ((iy * mw + ix) * 4) as usize;
                pixels[idx] = 128;
                pixels[idx + 1] = g_u8;
                pixels[idx + 2] = r_u8;
                pixels[idx + 3] = 255;
            }
        }
        pixels
    }

    /// Returns a cached GPU `ID2D1Bitmap1` SDF displacement map in unified `96.0 DPI` physical-pixel
    /// space (prefers 16-bit float `DXGI_FORMAT_R16G16B16A16_FLOAT` with automatic BGRA8 fallback,
    /// LRU-bounded at 32 entries, keyed by quantized physical pixel `(w_px, h_px, rad_px)`).
    pub(in crate::d2d_renderer) fn ensure_glass_displacement_map(
        &mut self,
        rw_px: f32,
        rh_px: f32,
        rad_px: f32,
    ) -> Option<(ID2D1Bitmap1, u32, u32)> {
        let w_q = ((rw_px / 4.0).round() as u16).clamp(8, 2048);
        let h_q = ((rh_px / 4.0).round() as u16).clamp(8, 2048);
        let r_q = ((rad_px / 2.0).round() as u16).clamp(0, 1024);
        let key = (w_q, h_q, r_q);

        if let Some(hit) = self.glass_disp_maps.get_touch(&key).cloned() {
            return Some(hit);
        }

        let map_w = (rw_px.round() as u32).clamp(64, 512);
        let map_h = (rh_px.round() as u32).clamp(64, 320);
        let q_rw = (w_q as f32) * 4.0;
        let q_rh = (h_q as f32) * 4.0;
        let q_rad = (r_q as f32) * 2.0;

        unsafe {
            // Try 16-bit half-float displacement map first (zero 8-bit banding on 4K 200% HiDPI!)
            let f16_data = Self::generate_liquid_glass_sdf_displacement_map_f16(
                map_w, map_h, q_rw, q_rh, q_rad,
            );
            let props_f16 = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_R16G16B16A16_FLOAT,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                bitmapOptions: D2D1_BITMAP_OPTIONS_NONE,
                colorContext: std::mem::ManuallyDrop::new(None),
            };
            let bmp = self
                .dc
                .CreateBitmap(
                    D2D_SIZE_U {
                        width: map_w,
                        height: map_h,
                    },
                    Some(f16_data.as_ptr() as *const c_void),
                    map_w * 8,
                    &props_f16,
                )
                .or_else(|_| {
                    // Fallback: smooth Bayer-dithered BGRA8
                    let u8_data = Self::generate_liquid_glass_sdf_displacement_map(
                        map_w, map_h, q_rw, q_rh, q_rad,
                    );
                    let props_u8 = D2D1_BITMAP_PROPERTIES1 {
                        pixelFormat: D2D1_PIXEL_FORMAT {
                            format: DXGI_FORMAT_B8G8R8A8_UNORM,
                            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                        },
                        dpiX: 96.0,
                        dpiY: 96.0,
                        bitmapOptions: D2D1_BITMAP_OPTIONS_NONE,
                        colorContext: std::mem::ManuallyDrop::new(None),
                    };
                    self.dc.CreateBitmap(
                        D2D_SIZE_U {
                            width: map_w,
                            height: map_h,
                        },
                        Some(u8_data.as_ptr() as *const c_void),
                        map_w * 4,
                        &props_u8,
                    )
                })
                .ok()?;

            let entry = (bmp, map_w, map_h);
            self.glass_disp_maps.insert(key, entry.clone(), 32);
            self.gpu_staging_dirty = true;
            Some(entry)
        }
    }

    /// Ultra-Fast HiDPI-Exact iPadOS 26 Liquid Glass Optical Refraction Pipeline:
    /// - Executes 100% in unified `96.0 DPI` physical-pixel space (Input 0, Input 1, AND `dc` DPI
    ///   all match identically -> ZERO HiDPI tear seam or discontinuity on 125%–300% displays!).
    /// - When `begin_glass_backdrop_snapshot` is active, samples the single pre-blurred half-res
    ///   snapshot with ZERO Gaussian blurs, ZERO ColorMatrix passes, and ZERO flushes — just ONE
    ///   fast `CLSID_D2D1DisplacementMap` pass using our FP16 C2 quintic SDF lens!
    /// - When called outside a batch snapshot (popovers/context menus), captures a tight local
    ///   region in `96.0 DPI` physical pixels with single-pass crystal blur + single-pass lens.
    pub(in crate::d2d_renderer) fn create_glass_effect_slot(&self) -> Option<GlassEffectSlot> {
        unsafe {
            let disp_xform = self.dc.CreateEffect(&CLSID_D2D12DAffineTransform).ok()?;
            let interp = (D2D1_2DAFFINETRANSFORM_INTERPOLATION_MODE_LINEAR.0 as u32).to_le_bytes();
            let bmode = (D2D1_BORDER_MODE_HARD.0 as u32).to_le_bytes();
            let _ = disp_xform.SetValue(
                D2D1_2DAFFINETRANSFORM_PROP_INTERPOLATION_MODE.0 as u32,
                D2D1_PROPERTY_TYPE_ENUM,
                &interp,
            );
            let _ = disp_xform.SetValue(
                D2D1_2DAFFINETRANSFORM_PROP_BORDER_MODE.0 as u32,
                D2D1_PROPERTY_TYPE_ENUM,
                &bmode,
            );

            let disp_border = self.dc.CreateEffect(&CLSID_D2D1Border).ok()?;
            let clamp_mode = (D2D1_BORDER_EDGE_MODE_CLAMP.0 as u32).to_le_bytes();
            let _ = disp_border.SetValue(
                D2D1_BORDER_PROP_EDGE_MODE_X.0 as u32,
                D2D1_PROPERTY_TYPE_ENUM,
                &clamp_mode,
            );
            let _ = disp_border.SetValue(
                D2D1_BORDER_PROP_EDGE_MODE_Y.0 as u32,
                D2D1_PROPERTY_TYPE_ENUM,
                &clamp_mode,
            );
            let xform_out = disp_xform.GetOutput().ok()?;
            disp_border.SetInput(0, &xform_out, true);

            let disp_g = self.dc.CreateEffect(&CLSID_D2D1DisplacementMap).ok()?;
            let cx = (D2D1_CHANNEL_SELECTOR_R.0 as u32).to_le_bytes();
            let cy = (D2D1_CHANNEL_SELECTOR_G.0 as u32).to_le_bytes();
            let _ = disp_g.SetValue(
                D2D1_DISPLACEMENTMAP_PROP_X_CHANNEL_SELECT.0 as u32,
                D2D1_PROPERTY_TYPE_ENUM,
                &cx,
            );
            let _ = disp_g.SetValue(
                D2D1_DISPLACEMENTMAP_PROP_Y_CHANNEL_SELECT.0 as u32,
                D2D1_PROPERTY_TYPE_ENUM,
                &cy,
            );
            let border_out = disp_border.GetOutput().ok()?;
            disp_g.SetInput(1, &border_out, true);
            let output = disp_g.GetOutput().ok()?;

            Some(GlassEffectSlot {
                disp_xform,
                disp_border,
                disp_g,
                output,
                bound_bg_ptr: 0,
                bound_disp_ptr: 0,
                last_xf_bytes: [0u8; 24],
                last_scale_bytes: [0u8; 4],
                state_valid: false,
            })
        }
    }

    /// Lightweight Gaussian-blurred frosted glass backdrop composite for rebuilt `UiSurfaceStyle::FrostedGlass`:
    /// reuses the single shared half-res blurred strip captured once per dirty frame (0 `PushLayer`,
    /// 0 displacement map, 0 heavy optical refraction shader, 0 per-button re-blurring!).
    /// Outside batch strips (floating popovers/context menus), captures once into `glass_local_half_blurred`.
    pub(in crate::d2d_renderer) fn draw_frosted_backdrop_only(
        &mut self,
        rect: RectF,
        radius: f32,
        opacity: f32,
    ) -> bool {
        let op = opacity.clamp(0.0, 1.0);
        if rect.w <= 2.0 || rect.h <= 2.0 || op <= 0.004 || self.blur_effect.is_none() {
            return false;
        }
        if self.width_px < 4 || self.height_px < 4 {
            return false;
        }
        let s = self.dpi_scale.max(1.0);
        let rad = radius.min(rect.w * 0.5).min(rect.h * 0.5).max(0.0);
        let rx_px = rect.x * s;
        let ry_px = rect.y * s;
        let rw_px = (rect.w * s).max(2.0);
        let rh_px = (rect.h * s).max(2.0);
        let rad_px = rad * s;

        // Solid-canvas top-bar fast path: Gaussian blur of a uniform solid canvas is that exact color!
        if self.glass_snapshot_active && (ry_px + rh_px) <= (self.glass_strip_top_px as f32) + 2.0 {
            if let Some(solid_bg) = self.glass_top_solid_bg {
                let frosted_base = solid_bg.with_alpha(solid_bg.a * op);
                self.fill_rounded_rect(rect, rad, frosted_base);
                self.bump_stat(|st| st.glass_solid_fastpath_draws += 1);
                return true;
            }
        }

        // Identify which shared pre-blurred half-res strip covers `rect` (0 = local fallback, 1 = top, 2 = bot, 3 = full)
        let batch_region: u8 = if !self.glass_snapshot_active {
            0
        } else if self.glass_snapshot_strip_mode {
            if self.glass_strip_top_px > 0 && (ry_px + rh_px) <= (self.glass_strip_top_px as f32) + 2.0 {
                let x_ok = if self.glass_top_x_span_count > 0 {
                    let n = (self.glass_top_x_span_count as usize).min(2);
                    self.glass_top_x_spans_px[..n]
                        .iter()
                        .any(|&(l, r)| rx_px >= (l as f32) - 2.0 && (rx_px + rw_px) <= (r as f32) + 2.0)
                } else {
                    true
                };
                if x_ok && self.glass_top_blurred.is_some() && self.glass_bg_scale_effect.is_some() {
                    1
                } else {
                    0
                }
            } else if self.glass_strip_bot_px < self.height_px
                && ry_px >= (self.glass_strip_bot_px as f32) - 2.0
            {
                let x_ok = if let Some((bl, br)) = self.glass_bot_x_span_px {
                    rx_px >= (bl as f32) - 2.0 && (rx_px + rw_px) <= (br as f32) + 2.0
                } else {
                    true
                };
                if x_ok && self.glass_bot_blurred.is_some() && self.glass_bot_bg_scale_effect.is_some() {
                    2
                } else {
                    0
                }
            } else {
                0
            }
        } else if self.glass_blurred_snapshot.is_some()
            && self.glass_bg_scale_effect.is_some()
            && self.glass_half_w > 0
            && self.glass_half_h > 0
        {
            3
        } else {
            0
        };

        match batch_region {
            1 if self.glass_batch_bounded_top.is_none() => self.ensure_glass_batch_bounded_top(false),
            2 if self.glass_batch_bounded_bot.is_none() => self.ensure_glass_batch_bounded_bot(false),
            3 if self.glass_batch_bounded_bg.is_none() => self.ensure_glass_batch_bounded_bg(false),
            _ => {}
        }

        unsafe {
            let (frosted_img, src_ox_px, src_oy_px, used_batch) = if batch_region != 0 {
                let bounded_opt = match batch_region {
                    1 => self.glass_batch_bounded_top.clone(),
                    2 => self.glass_batch_bounded_bot.clone(),
                    _ => self.glass_batch_bounded_bg.clone(),
                };
                let Some(bounded) = bounded_opt else {
                    return false;
                };
                (bounded, rx_px, ry_px, true)
            } else {
                // Tight local resolution-scaled Gaussian blur for floating popovers/menus outside strip snapshot
                let pad_px = (18.0 * s).ceil();
                let px_l = ((rx_px - pad_px).floor() as i32)
                    .clamp(0, self.width_px as i32 - 1) as u32;
                let px_t = ((ry_px - pad_px).floor() as i32)
                    .clamp(0, self.height_px as i32 - 1) as u32;
                let px_r = ((rx_px + rw_px + pad_px).ceil() as i32)
                    .clamp(px_l as i32, self.width_px as i32) as u32;
                let px_b = ((ry_px + rh_px + pad_px).ceil() as i32)
                    .clamp(px_t as i32, self.height_px as i32) as u32;
                if px_r <= px_l + 1 || px_b <= px_t + 1 {
                    return false;
                }
                let cap_w = px_r - px_l;
                let cap_h = px_b - px_t;
                let frost_scale = self.frosted_glass_resolution_clamped();
                let loc_half_w = ((cap_w as f32) * frost_scale)
                    .round()
                    .clamp(12.0, cap_w.max(12) as f32) as u32;
                let loc_half_h = ((cap_h as f32) * frost_scale)
                    .round()
                    .clamp(12.0, cap_h.max(12) as f32) as u32;

                let Some(active_tgt) = self.active_draw_target().cloned() else {
                    return false;
                };
                if self.glass_capture_bmp.is_none()
                    || cap_w > self.glass_cap_w
                    || cap_h > self.glass_cap_h
                {
                    let alloc_w = ((cap_w + 63) & !63).clamp(128, self.width_px.max(128));
                    let alloc_h = ((cap_h + 63) & !63).clamp(64, self.height_px.max(64));
                    let alpha_mode = if self.premultiplied_swapchain {
                        D2D1_ALPHA_MODE_PREMULTIPLIED
                    } else {
                        D2D1_ALPHA_MODE_IGNORE
                    };
                    let props = D2D1_BITMAP_PROPERTIES1 {
                        pixelFormat: D2D1_PIXEL_FORMAT {
                            format: DXGI_FORMAT_B8G8R8A8_UNORM,
                            alphaMode: alpha_mode,
                        },
                        dpiX: 96.0,
                        dpiY: 96.0,
                        bitmapOptions: D2D1_BITMAP_OPTIONS_NONE,
                        colorContext: std::mem::ManuallyDrop::new(None),
                    };
                    if let Ok(bmp) = self.dc.CreateBitmap(
                        D2D_SIZE_U {
                            width: alloc_w,
                            height: alloc_h,
                        },
                        None,
                        0,
                        &props,
                    ) {
                        self.glass_cap_w = alloc_w;
                        self.glass_cap_h = alloc_h;
                        self.glass_capture_bmp = Some(bmp);
                        self.gpu_staging_dirty = true;
                    }
                }
                if self.glass_local_half_blurred.is_none()
                    || self.glass_local_half_w != loc_half_w
                    || self.glass_local_half_h != loc_half_h
                {
                    let half_props = D2D1_BITMAP_PROPERTIES1 {
                        pixelFormat: D2D1_PIXEL_FORMAT {
                            format: DXGI_FORMAT_B8G8R8A8_UNORM,
                            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                        },
                        dpiX: 96.0,
                        dpiY: 96.0,
                        bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET,
                        colorContext: std::mem::ManuallyDrop::new(None),
                    };
                    if let Ok(hblur) = self.dc.CreateBitmap(
                        D2D_SIZE_U {
                            width: loc_half_w,
                            height: loc_half_h,
                        },
                        None,
                        0,
                        &half_props,
                    ) {
                        self.glass_local_half_w = loc_half_w;
                        self.glass_local_half_h = loc_half_h;
                        self.glass_local_half_blurred = Some(hblur);
                        self.gpu_staging_dirty = true;
                    }
                }
                let Some(ref cap_bmp) = self.glass_capture_bmp else {
                    return false;
                };
                if cap_w > self.glass_cap_w || cap_h > self.glass_cap_h {
                    return false;
                }
                self.flush_dc();
                self.glass_local_fallback_pending_flush.set(false);
                self.bump_stat(|st| st.glass_snapshot_flushes += 1);
                let src_u = D2D_RECT_U {
                    left: px_l,
                    top: px_t,
                    right: px_r,
                    bottom: px_b,
                };
                let dst_pt = D2D_POINT_2U { x: 0, y: 0 };
                if cap_bmp
                    .CopyFromBitmap(Some(&dst_pt), &active_tgt, Some(&src_u))
                    .is_err()
                {
                    return false;
                }
                let (Some(ref blur), Some(ref hblur), Some(ref loc_scale), Some(ref loc_down), Some(ref crop)) = (
                    &self.blur_effect,
                    &self.glass_local_half_blurred,
                    &self.glass_local_scale_effect,
                    &self.glass_local_downscale_effect,
                    &self.glass_crop_effect,
                ) else {
                    return false;
                };
                let mut saved_xf_loc = Matrix3x2::identity();
                self.dc.GetTransform(&mut saved_xf_loc);
                self.suspend_dirty_clip();
                loc_scale.SetInput(0, None::<&ID2D1Image>, true);
                if let Some(ref brd) = self.glass_local_border_effect {
                    brd.SetInput(0, None::<&ID2D1Image>, true);
                }
                crop.SetInput(0, cap_bmp, true);
                let cb = vec4_bytes([0.0, 0.0, cap_w as f32, cap_h as f32]);
                let _ = crop.SetValue(
                    D2D1_CROP_PROP_RECT.0 as u32,
                    D2D1_PROPERTY_TYPE_VECTOR4,
                    &cb,
                );
                let down_xf = mat3x2_bytes(Matrix3x2 {
                    M11: (loc_half_w as f32) / (cap_w as f32),
                    M12: 0.0,
                    M21: 0.0,
                    M22: (loc_half_h as f32) / (cap_h as f32),
                    M31: 0.0,
                    M32: 0.0,
                });
                if let Ok(cropped) = crop.GetOutput() {
                    loc_down.SetInput(0, &cropped, true);
                } else {
                    loc_down.SetInput(0, cap_bmp, true);
                }
                let _ = loc_down.SetValue(
                    D2D1_2DAFFINETRANSFORM_PROP_TRANSFORM_MATRIX.0 as u32,
                    D2D1_PROPERTY_TYPE_MATRIX_3X2,
                    &down_xf,
                );
                self.dc.SetTarget(hblur);
                self.dc.SetDpi(96.0, 96.0);
                self.dc.SetTransform(&Matrix3x2::identity());
                let sigma_half = self.frosted_d2d_sigma_scaled(s);
                let opt = D2D1_GAUSSIANBLUR_OPTIMIZATION_SPEED.0 as u32;
                let border_mode = D2D1_BORDER_MODE_HARD.0 as u32;
                if let Ok(down_out) = loc_down.GetOutput() {
                    blur.SetInput(0, &down_out, true);
                    let _ = blur.SetValue(
                        D2D1_GAUSSIANBLUR_PROP_STANDARD_DEVIATION.0 as u32,
                        D2D1_PROPERTY_TYPE_FLOAT,
                        &sigma_half.to_le_bytes(),
                    );
                    let _ = blur.SetValue(
                        D2D1_GAUSSIANBLUR_PROP_OPTIMIZATION.0 as u32,
                        D2D1_PROPERTY_TYPE_UINT32,
                        &opt.to_le_bytes(),
                    );
                    let _ = blur.SetValue(
                        D2D1_GAUSSIANBLUR_PROP_BORDER_MODE.0 as u32,
                        D2D1_PROPERTY_TYPE_UINT32,
                        &border_mode.to_le_bytes(),
                    );
                    self.bump_stat(|st| st.glass_snapshot_blurs += 1);
                    if let Ok(b_out) = blur.GetOutput() {
                        let half_rc = D2D_RECT_F {
                            left: 0.0,
                            top: 0.0,
                            right: loc_half_w as f32,
                            bottom: loc_half_h as f32,
                        };
                        self.dc.DrawImage(
                            &b_out,
                            Some(&pt2(0.0, 0.0)),
                            Some(&half_rc),
                            D2D1_INTERPOLATION_MODE_LINEAR,
                            windows::Win32::Graphics::Direct2D::Common::D2D1_COMPOSITE_MODE_SOURCE_COPY,
                        );
                    }
                }
                self.flush_dc();
                self.dc.SetTarget(&active_tgt);
                let main_dpi = 96.0 * s;
                self.dc.SetDpi(main_dpi, main_dpi);
                self.dc.SetTransform(&saved_xf_loc);
                self.resume_dirty_clip();

                let up_xf = mat3x2_bytes(Matrix3x2 {
                    M11: (cap_w as f32) / (loc_half_w as f32),
                    M12: 0.0,
                    M21: 0.0,
                    M22: (cap_h as f32) / (loc_half_h as f32),
                    M31: 0.0,
                    M32: 0.0,
                });
                loc_scale.SetInput(0, hblur, true);
                let cubic_b =
                    (D2D1_2DAFFINETRANSFORM_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC.0 as u32)
                        .to_le_bytes();
                let _ = loc_scale.SetValue(
                    D2D1_2DAFFINETRANSFORM_PROP_INTERPOLATION_MODE.0 as u32,
                    D2D1_PROPERTY_TYPE_ENUM,
                    &cubic_b,
                );
                let _ = loc_scale.SetValue(
                    D2D1_2DAFFINETRANSFORM_PROP_TRANSFORM_MATRIX.0 as u32,
                    D2D1_PROPERTY_TYPE_MATRIX_3X2,
                    &up_xf,
                );
                let Ok(scaled) = loc_scale.GetOutput() else {
                    return false;
                };
                let bounded = if let Some(ref brd) = self.glass_local_border_effect {
                    brd.SetInput(0, &scaled, true);
                    brd.GetOutput().unwrap_or(scaled)
                } else {
                    scaled
                };
                (bounded, rx_px - (px_l as f32), ry_px - (px_t as f32), false)
            };

            let rect_px_f = RectF::new(rx_px, ry_px, rw_px, rh_px);
            let src_rc = D2D_RECT_F {
                left: src_ox_px,
                top: src_oy_px,
                right: src_ox_px + rw_px,
                bottom: src_oy_px + rh_px,
            };
            if self.glass_image_brush.is_none() {
                let ib_props = D2D1_IMAGE_BRUSH_PROPERTIES {
                    sourceRectangle: src_rc,
                    extendModeX: D2D1_EXTEND_MODE_CLAMP,
                    extendModeY: D2D1_EXTEND_MODE_CLAMP,
                    interpolationMode: D2D1_INTERPOLATION_MODE_LINEAR,
                };
                if let Ok(ib) = self.dc.CreateImageBrush(&frosted_img, &ib_props, None) {
                    self.glass_image_brush = Some(ib);
                }
            }

            let mut saved_xf = Matrix3x2::identity();
            self.dc.GetTransform(&mut saved_xf);
            let xf_px = Matrix3x2 {
                M11: saved_xf.M11,
                M12: saved_xf.M12,
                M21: saved_xf.M21,
                M22: saved_xf.M22,
                M31: saved_xf.M31 * s,
                M32: saved_xf.M32 * s,
            };
            self.dc.SetDpi(96.0, 96.0);
            self.dc.SetTransform(&xf_px);

            let ok = if let Some(img_brush) = self.glass_image_brush.clone() {
                img_brush.SetImage(&frosted_img);
                img_brush.SetSourceRectangle(&src_rc);
                img_brush.SetExtendModeX(D2D1_EXTEND_MODE_CLAMP);
                img_brush.SetExtendModeY(D2D1_EXTEND_MODE_CLAMP);
                img_brush.SetInterpolationMode(D2D1_INTERPOLATION_MODE_LINEAR);
                img_brush.SetOpacity(op);
                img_brush.SetTransform(&Matrix3x2::translation(rx_px, ry_px));
                self.fill_continuous_rounded_rect_with_brush(rect_px_f, rad_px, &img_brush);
                true
            } else {
                false
            };

            let main_dpi = 96.0 * s;
            self.dc.SetDpi(main_dpi, main_dpi);
            self.dc.SetTransform(&saved_xf);
            if ok && !used_batch {
                self.glass_local_fallback_pending_flush.set(true);
            }
            ok
        }
    }

    pub(in crate::d2d_renderer) fn draw_liquid_glass_backdrop_only(
        &mut self,
        rect: RectF,
        radius: f32,
        sigma: f32,
        _core_zoom: f32,
        _unused_dispersion: bool,
    ) -> bool {
        if rect.w <= 2.0 || rect.h <= 2.0 || self.blur_effect.is_none() {
            return false;
        }
        let blend = self.glass_refraction_blend.clamp(0.0, 1.0);
        if blend <= 0.01 {
            return false;
        }
        if self.width_px < 4 || self.height_px < 4 {
            return false;
        }

        let s = self.dpi_scale.max(1.0);
        let rad = radius.min(rect.w * 0.5).min(rect.h * 0.5).max(0.0);
        let rx_px = rect.x * s;
        let ry_px = rect.y * s;
        let rw_px = (rect.w * s).max(2.0);
        let rh_px = (rect.h * s).max(2.0);
        let rad_px = rad * s;

        // Solid-BG_PRIMARY (+ tb_guard_a scrim) top-bar fast path: exact CPU vibrancy (`sat=1.26, con=1.03, lift=0.012`),
        // skipping snapshot copy, blur, displacement, and ImageBrush/PushLayer completely!
        if self.glass_snapshot_active && (ry_px + rh_px) <= (self.glass_strip_top_px as f32) + 2.0 {
            if let Some(solid_bg) = self.glass_top_solid_bg {
                let lum = 0.2126 * solid_bg.r + 0.7152 * solid_bg.g + 0.0722 * solid_bg.b;
                let vib_ch = |c: f32| -> f32 {
                    ((c * 1.26 + (1.0 - 1.26) * lum) * 1.03 + 0.012).clamp(0.0, 1.0)
                };
                let vib_col = Color {
                    r: vib_ch(solid_bg.r),
                    g: vib_ch(solid_bg.g),
                    b: vib_ch(solid_bg.b),
                    a: solid_bg.a * blend,
                };
                if rad >= rect.w.min(rect.h) * 0.49 && (rect.w - rect.h).abs() < 2.0 {
                    self.fill_circle(rect.center_x(), rect.center_y(), rect.w * 0.5, vib_col);
                } else {
                    self.fill_rounded_rect(rect, rad, vib_col);
                }
                self.bump_stat(|st| st.glass_solid_fastpath_draws += 1);
                return true;
            }
        }

        let disp_map = self.ensure_glass_displacement_map(rw_px, rh_px, rad_px);

        // Identify which pre-blurred batch snapshot image covers `rect` (0 = none, 1 = top strip, 2 = bot strip, 3 = full)
        let batch_region: u8 = if !self.glass_snapshot_active {
            0
        } else if self.glass_snapshot_strip_mode {
            if self.glass_strip_top_px > 0 && (ry_px + rh_px) <= (self.glass_strip_top_px as f32) + 2.0 {
                let x_ok = if self.glass_top_x_span_count > 0 {
                    let n = (self.glass_top_x_span_count as usize).min(2);
                    self.glass_top_x_spans_px[..n]
                        .iter()
                        .any(|&(l, r)| rx_px >= (l as f32) - 2.0 && (rx_px + rw_px) <= (r as f32) + 2.0)
                } else {
                    true
                };
                if x_ok && self.glass_top_blurred.is_some() && self.glass_bg_scale_effect.is_some() {
                    1
                } else {
                    0
                }
            } else if self.glass_strip_bot_px < self.height_px
                && ry_px >= (self.glass_strip_bot_px as f32) - 2.0
            {
                let x_ok = if let Some((bl, br)) = self.glass_bot_x_span_px {
                    rx_px >= (bl as f32) - 2.0 && (rx_px + rw_px) <= (br as f32) + 2.0
                } else {
                    true
                };
                if x_ok
                    && self.glass_bot_blurred.is_some()
                    && self.glass_bot_bg_scale_effect.is_some()
                {
                    2
                } else {
                    0
                }
            } else {
                0
            }
        } else if self.glass_blurred_snapshot.is_some()
            && self.glass_bg_scale_effect.is_some()
            && self.glass_half_w > 0
            && self.glass_half_h > 0
        {
            3
        } else {
            0
        };
        let use_batch_snapshot = batch_region != 0;

        match batch_region {
            1 if self.glass_batch_bounded_top.is_none() => self.ensure_glass_batch_bounded_top(false),
            2 if self.glass_batch_bounded_bot.is_none() => self.ensure_glass_batch_bounded_bot(false),
            3 if self.glass_batch_bounded_bg.is_none() => self.ensure_glass_batch_bounded_bg(false),
            _ => {}
        }

        unsafe {
            let (bounded_bg_img, disp_ox_px, disp_oy_px) = if use_batch_snapshot {
                let bounded_opt = match batch_region {
                    1 => self.glass_batch_bounded_top.clone(),
                    2 => self.glass_batch_bounded_bot.clone(),
                    _ => self.glass_batch_bounded_bg.clone(),
                };
                let Some(bounded) = bounded_opt else {
                    return false;
                };
                (bounded, rx_px, ry_px)
            } else {
                // Tight local 0.5x downsampled capture for popovers / context menus drawn outside snapshot
                // (4x fewer blur pixels & 1 flush instead of 2!)
                let pad_px = (20.0 * s).ceil();
                let px_l = ((rx_px - pad_px).floor() as i32)
                    .clamp(0, self.width_px as i32 - 1) as u32;
                let px_t = ((ry_px - pad_px).floor() as i32)
                    .clamp(0, self.height_px as i32 - 1) as u32;
                let px_r = ((rx_px + rw_px + pad_px).ceil() as i32)
                    .clamp(px_l as i32, self.width_px as i32) as u32;
                let px_b = ((ry_px + rh_px + pad_px).ceil() as i32)
                    .clamp(px_t as i32, self.height_px as i32) as u32;
                if px_r <= px_l + 1 || px_b <= px_t + 1 {
                    return false;
                }
                let cap_w = px_r - px_l;
                let cap_h = px_b - px_t;
                let loc_half_w = (cap_w / 2).max(16);
                let loc_half_h = (cap_h / 2).max(16);

                let Some(active_tgt) = self.active_draw_target().cloned() else {
                    return false;
                };
                if self.glass_capture_bmp.is_none()
                    || cap_w > self.glass_cap_w
                    || cap_h > self.glass_cap_h
                {
                    let alloc_w = ((cap_w + 63) & !63).clamp(128, self.width_px.max(128));
                    let alloc_h = ((cap_h + 63) & !63).clamp(64, self.height_px.max(64));
                    let alpha_mode = if self.premultiplied_swapchain {
                        D2D1_ALPHA_MODE_PREMULTIPLIED
                    } else {
                        D2D1_ALPHA_MODE_IGNORE
                    };
                    let props = D2D1_BITMAP_PROPERTIES1 {
                        pixelFormat: D2D1_PIXEL_FORMAT {
                            format: DXGI_FORMAT_B8G8R8A8_UNORM,
                            alphaMode: alpha_mode,
                        },
                        dpiX: 96.0,
                        dpiY: 96.0,
                        bitmapOptions: D2D1_BITMAP_OPTIONS_NONE,
                        colorContext: std::mem::ManuallyDrop::new(None),
                    };
                    if let Ok(bmp) = self.dc.CreateBitmap(
                        D2D_SIZE_U {
                            width: alloc_w,
                            height: alloc_h,
                        },
                        None,
                        0,
                        &props,
                    ) {
                        self.glass_cap_w = alloc_w;
                        self.glass_cap_h = alloc_h;
                        self.glass_capture_bmp = Some(bmp);
                        self.gpu_staging_dirty = true;
                    }
                }
                if self.glass_local_half_blurred.is_none()
                    || self.glass_local_half_w != loc_half_w
                    || self.glass_local_half_h != loc_half_h
                {
                    let half_props = D2D1_BITMAP_PROPERTIES1 {
                        pixelFormat: D2D1_PIXEL_FORMAT {
                            format: DXGI_FORMAT_B8G8R8A8_UNORM,
                            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                        },
                        dpiX: 96.0,
                        dpiY: 96.0,
                        bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET,
                        colorContext: std::mem::ManuallyDrop::new(None),
                    };
                    let hsz = D2D_SIZE_U {
                        width: loc_half_w,
                        height: loc_half_h,
                    };
                    if let Ok(hblur) = self.dc.CreateBitmap(hsz, None, 0, &half_props) {
                        self.glass_local_half_w = loc_half_w;
                        self.glass_local_half_h = loc_half_h;
                        self.glass_local_half_blurred = Some(hblur);
                        self.gpu_staging_dirty = true;
                    }
                }
                let Some(ref cap_bmp) = self.glass_capture_bmp else {
                    return false;
                };
                if cap_w > self.glass_cap_w || cap_h > self.glass_cap_h {
                    return false;
                }
                self.flush_dc();
                self.glass_local_fallback_pending_flush.set(false);
                self.bump_stat(|st| st.glass_snapshot_flushes += 1);
                let src_u = D2D_RECT_U {
                    left: px_l,
                    top: px_t,
                    right: px_r,
                    bottom: px_b,
                };
                let dst_pt = D2D_POINT_2U { x: 0, y: 0 };
                if cap_bmp
                    .CopyFromBitmap(Some(&dst_pt), &active_tgt, Some(&src_u))
                    .is_err()
                {
                    return false;
                }

                let Some(ref blur) = self.blur_effect else {
                    return false;
                };
                let sigma_px = ((sigma * 0.22).clamp(3.2, 4.8) * s).clamp(3.2, 16.0);
                let opt = D2D1_GAUSSIANBLUR_OPTIMIZATION_SPEED.0 as u32;
                let border_mode = D2D1_BORDER_MODE_HARD.0 as u32;
                let vib_mat = mat5x4_bytes(Self::build_glass_vibrancy_matrix(1.26, 1.03, 0.012));

                let core_img: Option<ID2D1Image> = if let (
                    Some(ref hblur),
                    Some(ref loc_scale),
                    Some(ref loc_down),
                    Some(ref crop),
                ) = (
                    &self.glass_local_half_blurred,
                    &self.glass_local_scale_effect,
                    &self.glass_local_downscale_effect,
                    &self.glass_crop_effect,
                ) {
                    let mut saved_xf_loc = Matrix3x2::identity();
                    self.dc.GetTransform(&mut saved_xf_loc);
                    self.suspend_dirty_clip();

                    // Detach downstream upscale/border before binding `hblur` as render target
                    loc_scale.SetInput(0, None::<&ID2D1Image>, true);
                    if let Some(ref brd) = self.glass_local_border_effect {
                        brd.SetInput(0, None::<&ID2D1Image>, true);
                    }

                    // 1. Single-pass 0.5x crop -> downscale -> GaussianBlur -> vibrancy into `hblur`
                    // (4x fewer blur pixels, zero intermediate RT!)
                    crop.SetInput(0, cap_bmp, true);
                    let cb = vec4_bytes([0.0, 0.0, cap_w as f32, cap_h as f32]);
                    let _ = crop.SetValue(
                        D2D1_CROP_PROP_RECT.0 as u32,
                        D2D1_PROPERTY_TYPE_VECTOR4,
                        &cb,
                    );
                    let down_xf = mat3x2_bytes(Matrix3x2 {
                        M11: (loc_half_w as f32) / (cap_w as f32),
                        M12: 0.0,
                        M21: 0.0,
                        M22: (loc_half_h as f32) / (cap_h as f32),
                        M31: 0.0,
                        M32: 0.0,
                    });
                    if let Ok(cropped_img) = crop.GetOutput() {
                        loc_down.SetInput(0, &cropped_img, true);
                    } else {
                        loc_down.SetInput(0, cap_bmp, true);
                    }
                    let _ = loc_down.SetValue(
                        D2D1_2DAFFINETRANSFORM_PROP_TRANSFORM_MATRIX.0 as u32,
                        D2D1_PROPERTY_TYPE_MATRIX_3X2,
                        &down_xf,
                    );

                    let half_rc = D2D_RECT_F {
                        left: 0.0,
                        top: 0.0,
                        right: loc_half_w as f32,
                        bottom: loc_half_h as f32,
                    };
                    self.dc.SetTarget(hblur);
                    self.dc.SetDpi(96.0, 96.0);
                    self.dc.SetTransform(&Matrix3x2::identity());
                    let sigma_half = (sigma_px * 0.5).clamp(1.6, 8.0);
                    if let Ok(down_out) = loc_down.GetOutput() {
                        blur.SetInput(0, &down_out, true);
                        let _ = blur.SetValue(
                            D2D1_GAUSSIANBLUR_PROP_STANDARD_DEVIATION.0 as u32,
                            D2D1_PROPERTY_TYPE_FLOAT,
                            &sigma_half.to_le_bytes(),
                        );
                        let _ = blur.SetValue(
                            D2D1_GAUSSIANBLUR_PROP_OPTIMIZATION.0 as u32,
                            D2D1_PROPERTY_TYPE_UINT32,
                            &opt.to_le_bytes(),
                        );
                        let _ = blur.SetValue(
                            D2D1_GAUSSIANBLUR_PROP_BORDER_MODE.0 as u32,
                            D2D1_PROPERTY_TYPE_UINT32,
                            &border_mode.to_le_bytes(),
                        );
                        self.bump_stat(|st| st.glass_snapshot_blurs += 1);
                        let blurred_half = if let (Some(ref vib), Ok(b_out)) =
                            (&self.glass_vibrancy_effect, blur.GetOutput())
                        {
                            vib.SetInput(0, &b_out, true);
                            let _ = vib.SetValue(
                                D2D1_COLORMATRIX_PROP_COLOR_MATRIX.0 as u32,
                                D2D1_PROPERTY_TYPE_BLOB,
                                &vib_mat,
                            );
                            vib.GetOutput().ok().or(Some(b_out))
                        } else {
                            blur.GetOutput().ok()
                        };
                        if let Some(ref b_img) = blurred_half {
                            self.dc.DrawImage(
                                b_img,
                                Some(&pt2(0.0, 0.0)),
                                Some(&half_rc),
                                D2D1_INTERPOLATION_MODE_LINEAR,
                                windows::Win32::Graphics::Direct2D::Common::D2D1_COMPOSITE_MODE_SOURCE_COPY,
                            );
                        }
                    }
                    // Commit `hblur` before `loc_scale` (ID2D1Effect) reads it on `active_tgt`!
                    self.flush_dc();

                    self.dc.SetTarget(&active_tgt);
                    let main_dpi = 96.0 * s;
                    self.dc.SetDpi(main_dpi, main_dpi);
                    self.dc.SetTransform(&saved_xf_loc);
                    self.resume_dirty_clip();

                    // 2. Hardware bilinear upscale back to `(cap_w, cap_h)` via isolated `glass_local_scale_effect`
                    let up_xf = Matrix3x2 {
                        M11: (cap_w as f32) / (loc_half_w as f32),
                        M12: 0.0,
                        M21: 0.0,
                        M22: (cap_h as f32) / (loc_half_h as f32),
                        M31: 0.0,
                        M32: 0.0,
                    };
                    loc_scale.SetInput(0, hblur, true);
                    let xf_b = mat3x2_bytes(up_xf);
                    let _ = loc_scale.SetValue(
                        D2D1_2DAFFINETRANSFORM_PROP_TRANSFORM_MATRIX.0 as u32,
                        D2D1_PROPERTY_TYPE_MATRIX_3X2,
                        &xf_b,
                    );
                    loc_scale.GetOutput().ok()
                } else {
                    // Fallback full-res path if local half targets couldn't be allocated
                    let blur_input_img: ID2D1Image = if let Some(ref crop) = self.glass_crop_effect {
                        crop.SetInput(0, cap_bmp, true);
                        let cb = vec4_bytes([0.0, 0.0, cap_w as f32, cap_h as f32]);
                        let _ = crop.SetValue(
                            D2D1_CROP_PROP_RECT.0 as u32,
                            D2D1_PROPERTY_TYPE_VECTOR4,
                            &cb,
                        );
                        crop.GetOutput().unwrap_or_else(|_| cap_bmp.cast().unwrap())
                    } else {
                        cap_bmp.cast().unwrap()
                    };
                    blur.SetInput(0, &blur_input_img, true);
                    let _ = blur.SetValue(
                        D2D1_GAUSSIANBLUR_PROP_STANDARD_DEVIATION.0 as u32,
                        D2D1_PROPERTY_TYPE_FLOAT,
                        &sigma_px.to_le_bytes(),
                    );
                    let _ = blur.SetValue(
                        D2D1_GAUSSIANBLUR_PROP_OPTIMIZATION.0 as u32,
                        D2D1_PROPERTY_TYPE_UINT32,
                        &opt.to_le_bytes(),
                    );
                    let _ = blur.SetValue(
                        D2D1_GAUSSIANBLUR_PROP_BORDER_MODE.0 as u32,
                        D2D1_PROPERTY_TYPE_UINT32,
                        &border_mode.to_le_bytes(),
                    );
                    self.bump_stat(|st| st.glass_snapshot_blurs += 1);
                    if let (Some(ref vib), Ok(blur_out)) =
                        (&self.glass_vibrancy_effect, blur.GetOutput())
                    {
                        vib.SetInput(0, &blur_out, true);
                        let _ = vib.SetValue(
                            D2D1_COLORMATRIX_PROP_COLOR_MATRIX.0 as u32,
                            D2D1_PROPERTY_TYPE_BLOB,
                            &vib_mat,
                        );
                        vib.GetOutput().ok().or(Some(blur_out))
                    } else {
                        blur.GetOutput().ok()
                    }
                };
                let Some(core_img) = core_img else {
                    return false;
                };
                // Isolate fallback border effect from batch `self.glass_border_effect`!
                let bounded: ID2D1Image = if let Some(ref brd) = self.glass_local_border_effect {
                    brd.SetInput(0, &core_img, true);
                    brd.GetOutput().unwrap_or(core_img)
                } else {
                    core_img
                };
                (bounded, rx_px - (px_l as f32), ry_px - (px_t as f32))
            };

            // Single ultra-fast FP16 SDF displacement pass (all in 96.0 DPI physical pixels!)
            let final_img: ID2D1Image = if let Some((ref disp_bmp, map_w, map_h)) = disp_map {
                let map_xf = Matrix3x2 {
                    M11: rw_px / (map_w as f32).max(1.0),
                    M12: 0.0,
                    M21: 0.0,
                    M22: rh_px / (map_h as f32).max(1.0),
                    M31: disp_ox_px,
                    M32: disp_oy_px,
                };
                let xf_bytes = mat3x2_bytes(map_xf);
                let bezel_w_dip = (rect.w.min(rect.h) * 0.24).clamp(6.0, 20.0);
                let max_deflect_px = (bezel_w_dip * 0.90).clamp(5.5, 16.0) * s * blend;
                let disp_scale_px = max_deflect_px * 2.0;
                let scale_bytes = disp_scale_px.to_le_bytes();

                let mut pooled_out: Option<ID2D1Image> = None;
                if use_batch_snapshot {
                    if self.glass_effect_cursor == self.glass_effect_pool.len()
                        && self.glass_effect_pool.len() < GLASS_EFFECT_POOL_SIZE
                    {
                        if let Some(new_slot) = self.create_glass_effect_slot() {
                            self.glass_effect_pool.push(new_slot);
                        }
                    }
                    if self.glass_effect_cursor < self.glass_effect_pool.len() {
                        let slot = &mut self.glass_effect_pool[self.glass_effect_cursor];
                        self.glass_effect_cursor += 1;
                        let bg_ptr = bounded_bg_img.as_raw() as usize;
                        let disp_ptr = disp_bmp.as_raw() as usize;
                        let mut rebinds = 0u32;
                        if !slot.state_valid || slot.bound_disp_ptr != disp_ptr {
                            slot.disp_xform.SetInput(0, disp_bmp, true);
                            slot.bound_disp_ptr = disp_ptr;
                            rebinds += 1;
                        }
                        if !slot.state_valid || slot.last_xf_bytes != xf_bytes {
                            let _ = slot.disp_xform.SetValue(
                                D2D1_2DAFFINETRANSFORM_PROP_TRANSFORM_MATRIX.0 as u32,
                                D2D1_PROPERTY_TYPE_MATRIX_3X2,
                                &xf_bytes,
                            );
                            slot.last_xf_bytes = xf_bytes;
                            rebinds += 1;
                        }
                        if !slot.state_valid || slot.bound_bg_ptr != bg_ptr {
                            slot.disp_g.SetInput(0, &bounded_bg_img, true);
                            slot.bound_bg_ptr = bg_ptr;
                            rebinds += 1;
                        }
                        if !slot.state_valid || slot.last_scale_bytes != scale_bytes {
                            let _ = slot.disp_g.SetValue(
                                D2D1_DISPLACEMENTMAP_PROP_SCALE.0 as u32,
                                D2D1_PROPERTY_TYPE_FLOAT,
                                &scale_bytes,
                            );
                            slot.last_scale_bytes = scale_bytes;
                            rebinds += 1;
                        }
                        slot.state_valid = true;
                        pooled_out = Some(slot.output.clone());
                        if rebinds > 0 {
                            self.bump_stat(|st| st.glass_effect_rebinds += rebinds);
                        }
                    }
                }

                if let Some(out) = pooled_out {
                    out
                } else if let (Some(ref xform), Some(ref disp_g)) =
                    (&self.glass_disp_xform_effect, &self.glass_disp_g_effect)
                {
                    if use_batch_snapshot {
                        if self.glass_effect_overflow_used || self.glass_local_fallback_pending_flush.get() {
                            let _ = self.dc.Flush(None, None);
                            self.glass_local_fallback_pending_flush.set(false);
                            self.bump_stat(|st| st.glass_snapshot_flushes += 1);
                        }
                        self.glass_effect_overflow_used = true;
                    }
                    xform.SetInput(0, disp_bmp, true);
                    let _ = xform.SetValue(
                        D2D1_2DAFFINETRANSFORM_PROP_TRANSFORM_MATRIX.0 as u32,
                        D2D1_PROPERTY_TYPE_MATRIX_3X2,
                        &xf_bytes,
                    );
                    if let Ok(disp_aligned) = xform.GetOutput() {
                        // Edge-clamp Input 1 so sub-pixel perimeter sampling NEVER sees (0,0,0,0) tear!
                        let disp_clamped: ID2D1Image =
                            if let Some(ref d_brd) = self.glass_disp_border_effect {
                                d_brd.SetInput(0, &disp_aligned, true);
                                d_brd.GetOutput().unwrap_or(disp_aligned)
                            } else {
                                disp_aligned
                            };
                        disp_g.SetInput(0, &bounded_bg_img, true);
                        disp_g.SetInput(1, &disp_clamped, true);
                        let _ = disp_g.SetValue(
                            D2D1_DISPLACEMENTMAP_PROP_SCALE.0 as u32,
                            D2D1_PROPERTY_TYPE_FLOAT,
                            &scale_bytes,
                        );
                        self.bump_stat(|st| st.glass_effect_rebinds += 3);
                        disp_g.GetOutput().unwrap_or(bounded_bg_img)
                    } else {
                        bounded_bg_img
                    }
                } else {
                    bounded_bg_img
                }
            } else {
                bounded_bg_img
            };

            let rect_px = D2D_RECT_F {
                left: rx_px,
                top: ry_px,
                right: rx_px + rw_px,
                bottom: ry_px + rh_px,
            };
            let rect_px_f = RectF::new(rx_px, ry_px, rw_px, rh_px);
            let src_disp_rc = D2D_RECT_F {
                left: disp_ox_px,
                top: disp_oy_px,
                right: disp_ox_px + rw_px,
                bottom: disp_oy_px + rh_px,
            };

            if self.glass_image_brush.is_none() {
                let ib_props = D2D1_IMAGE_BRUSH_PROPERTIES {
                    sourceRectangle: src_disp_rc,
                    extendModeX: D2D1_EXTEND_MODE_CLAMP,
                    extendModeY: D2D1_EXTEND_MODE_CLAMP,
                    interpolationMode: D2D1_INTERPOLATION_MODE_LINEAR,
                };
                if let Ok(ib) = self.dc.CreateImageBrush(&final_img, &ib_props, None) {
                    self.glass_image_brush = Some(ib);
                }
            }

            // Switch temporarily to 96.0 DPI physical pixel space (preserving any active transform!)
            let mut saved_xf = Matrix3x2::identity();
            self.dc.GetTransform(&mut saved_xf);
            let xf_px = Matrix3x2 {
                M11: saved_xf.M11,
                M12: saved_xf.M12,
                M21: saved_xf.M21,
                M22: saved_xf.M22,
                M31: saved_xf.M31 * s,
                M32: saved_xf.M32 * s,
            };
            self.dc.SetDpi(96.0, 96.0);
            self.dc.SetTransform(&xf_px);

            if let Some(img_brush) = self.glass_image_brush.clone() {
                img_brush.SetImage(&final_img);
                img_brush.SetSourceRectangle(&src_disp_rc);
                img_brush.SetExtendModeX(D2D1_EXTEND_MODE_CLAMP);
                img_brush.SetExtendModeY(D2D1_EXTEND_MODE_CLAMP);
                img_brush.SetInterpolationMode(D2D1_INTERPOLATION_MODE_LINEAR);
                img_brush.SetOpacity(blend);
                img_brush.SetTransform(&Matrix3x2::translation(rx_px, ry_px));
                self.fill_continuous_rounded_rect_with_brush(rect_px_f, rad_px, &img_brush);
            } else if let Some((unit_geom, qw, qh)) =
                self.get_or_create_unit_squircle_geometry(rw_px, rh_px, rad_px)
            {
                let mask_xf = squircle::unit_squircle_to_rect_matrix(rect_px_f, qw, qh);
                let layer_params = D2D1_LAYER_PARAMETERS1 {
                    contentBounds: rect_px,
                    geometricMask: std::mem::ManuallyDrop::new(Some(unit_geom.into())),
                    maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                    maskTransform: mask_xf,
                    opacity: blend,
                    opacityBrush: std::mem::ManuallyDrop::new(None),
                    layerOptions: D2D1_LAYER_OPTIONS1_NONE,
                };
                self.dc.PushLayer(&layer_params, None);
                self.dc.DrawImage(
                    &final_img,
                    Some(&pt2(rx_px, ry_px)),
                    Some(&src_disp_rc),
                    D2D1_INTERPOLATION_MODE_LINEAR,
                    D2D1_COMPOSITE_MODE_SOURCE_OVER,
                );
                self.dc.PopLayer();
                let _ = std::mem::ManuallyDrop::into_inner(layer_params.geometricMask);
                self.bump_stat(|st| st.glass_push_layers += 1);
            } else {
                let main_dpi = 96.0 * s;
                self.dc.SetDpi(main_dpi, main_dpi);
                self.dc.SetTransform(&saved_xf);
                return false;
            }

            let main_dpi = 96.0 * s;
            self.dc.SetDpi(main_dpi, main_dpi);
            self.dc.SetTransform(&saved_xf);

            if !use_batch_snapshot {
                // Defer flushing until another local fallback / overflow draw reuses the shared local effects
                // (or until EndDraw), cutting single-popover flushes from 2 down to 1!
                self.glass_local_fallback_pending_flush.set(true);
            }
            true
        }
    }

    /// Renders one Liquid Glass surface through our native D3D11 HLSL engine into the shared
    /// DXGI/D2D tile atlas and composites it via `dc.DrawBitmap` in `96.0 DPI` physical-pixel
    /// space (honoring active D2D transforms, dirty clips, and opacity layers with 0 PushLayers).
    pub(in crate::d2d_renderer) fn try_draw_gpu_liquid_glass_surface(
        &mut self,
        mut params: GlassSurfaceParams,
        composite_opacity: f32,
    ) -> bool {
        if self.liquid_glass_gpu.is_none()
            || self.in_lyrics_transition_sheet
            || self.width_px < 4
            || self.height_px < 4
            || params.rect_px.w <= 2.0
            || params.rect_px.h <= 2.0
        {
            return false;
        }

        let s = self.dpi_scale.max(1.0);
        let rx_px = params.rect_px.x;
        let ry_px = params.rect_px.y;
        let rw_px = params.rect_px.w;
        let rh_px = params.rect_px.h;

        // 1. Solid top-bar fast path (zero snapshot copy, zero mip pyramid blur, zero texture reads!)
        let slot: GlassBackdropSlot = if self.glass_snapshot_active
            && (ry_px + rh_px) <= (self.glass_strip_top_px as f32) + 2.0
            && self.glass_top_solid_bg.is_some()
        {
            params.solid_bg = self.glass_top_solid_bg;
            self.bump_stat(|st| st.glass_solid_fastpath_draws += 1);
            GlassBackdropSlot::SolidColor
        } else if self.glass_snapshot_active && self.glass_gpu_snapshot_ready {
            if self.glass_snapshot_strip_mode {
                // Strip pyramids only cover the padded X-span ROI, so surfaces outside the
                // declared spans fall back to a local capture (same rule as the D2D path).
                let top_x_ok = if self.glass_top_x_span_count > 0 {
                    let n = (self.glass_top_x_span_count as usize).min(2);
                    self.glass_top_x_spans_px[..n].iter().any(|&(l, r)| {
                        rx_px >= (l as f32) - 2.0 && (rx_px + rw_px) <= (r as f32) + 2.0
                    })
                } else {
                    true
                };
                let bot_x_ok = match self.glass_bot_x_span_px {
                    Some((bl, br)) => {
                        rx_px >= (bl as f32) - 2.0 && (rx_px + rw_px) <= (br as f32) + 2.0
                    }
                    None => true,
                };
                let top_ok = self.glass_strip_top_px > 0
                    && top_x_ok
                    && (ry_px + rh_px) <= (self.glass_strip_top_px as f32) + 2.0
                    && self
                        .liquid_glass_gpu
                        .as_ref()
                        .map(|g| g.has_slot(GlassBackdropSlot::TopStrip))
                        .unwrap_or(false);
                let bot_ok = self.glass_strip_bot_px < self.height_px
                    && bot_x_ok
                    && ry_px >= (self.glass_strip_bot_px as f32) - 2.0
                    && self
                        .liquid_glass_gpu
                        .as_ref()
                        .map(|g| g.has_slot(GlassBackdropSlot::BottomStrip))
                        .unwrap_or(false);
                if top_ok {
                    GlassBackdropSlot::TopStrip
                } else if bot_ok {
                    GlassBackdropSlot::BottomStrip
                } else {
                    GlassBackdropSlot::LocalRegion
                }
            } else if self
                .liquid_glass_gpu
                .as_ref()
                .map(|g| g.has_slot(GlassBackdropSlot::FullWindow))
                .unwrap_or(false)
            {
                GlassBackdropSlot::FullWindow
            } else {
                GlassBackdropSlot::LocalRegion
            }
        } else {
            GlassBackdropSlot::LocalRegion
        };

        // 2. Local capture fallback for popovers / context menus / floating sidebar / modals
        if slot == GlassBackdropSlot::LocalRegion {
            let Some(active_tgt) = self.active_draw_target().cloned() else {
                return false;
            };
            let pad_px = (28.0 * s).ceil();
            let px_l = ((rx_px - pad_px).floor() as i32).clamp(0, self.width_px as i32 - 1) as u32;
            let px_t = ((ry_px - pad_px).floor() as i32).clamp(0, self.height_px as i32 - 1) as u32;
            let px_r =
                ((rx_px + rw_px + pad_px).ceil() as i32).clamp(px_l as i32, self.width_px as i32)
                    as u32;
            let px_b =
                ((ry_px + rh_px + pad_px).ceil() as i32).clamp(px_t as i32, self.height_px as i32)
                    as u32;
            if px_r <= px_l + 1 || px_b <= px_t + 1 {
                return false;
            }
            let cap_w = px_r - px_l;
            let cap_h = px_b - px_t;
            self.flush_dc();
            self.glass_local_fallback_pending_flush.set(false);
            self.bump_stat(|st| st.glass_snapshot_flushes += 1);
            let ok = if let Some(ref mut gpu) = self.liquid_glass_gpu {
                gpu.set_dpi_scale(s);
                gpu.capture_and_build_pyramid_ex(
                    GlassBackdropSlot::LocalRegion,
                    &active_tgt,
                    px_l,
                    px_t,
                    cap_w,
                    cap_h,
                    params.frosted_only,
                )
            } else {
                false
            };
            if !ok {
                return false;
            }
            self.bump_stat(|st| st.glass_snapshot_blurs += 1);
        }

        // 3. Render HLSL Liquid Glass into a disjoint tile of the shared DXGI/D2D atlas
        let tile = {
            let cur_seq = self.dc_flush_seq.get();
            let first = match self.liquid_glass_gpu.as_mut() {
                Some(gpu) => gpu.render_surface(&self.dc, slot, &params, cur_seq),
                None => return false,
            };
            match first {
                Ok(t) => t,
                Err(GlassRenderError::AtlasFull) => {
                    self.flush_dc();
                    let next_seq = self.dc_flush_seq.get();
                    match self.liquid_glass_gpu.as_mut() {
                        Some(gpu) => match gpu.render_surface(&self.dc, slot, &params, next_seq) {
                            Ok(t) => t,
                            Err(_) => return false,
                        },
                        None => return false,
                    }
                }
                Err(GlassRenderError::Unavailable) => return false,
            }
        };

        let Some(atlas_bmp) = self
            .liquid_glass_gpu
            .as_ref()
            .and_then(|g| g.atlas_bitmap().cloned())
        else {
            return false;
        };

        // 4. Composite tile in 96.0 DPI physical-pixel space (preserving active parent transform!)
        unsafe {
            let mut saved_xf = Matrix3x2::identity();
            self.dc.GetTransform(&mut saved_xf);
            let xf_px = Matrix3x2 {
                M11: saved_xf.M11,
                M12: saved_xf.M12,
                M21: saved_xf.M21,
                M22: saved_xf.M22,
                M31: saved_xf.M31 * s,
                M32: saved_xf.M32 * s,
            };
            self.dc.SetDpi(96.0, 96.0);
            self.dc.SetTransform(&xf_px);
            let dst_rc = to_d2d_rect(tile.dst_px);
            let src_rc = to_d2d_rect(tile.src_px);
            self.dc.DrawBitmap(
                &atlas_bmp,
                Some(&dst_rc),
                composite_opacity.clamp(0.0, 1.0),
                D2D1_INTERPOLATION_MODE_LINEAR,
                Some(&src_rc),
                None,
            );
            let main_dpi = 96.0 * s;
            self.dc.SetDpi(main_dpi, main_dpi);
            self.dc.SetTransform(&saved_xf);
        }
        true
    }

    /// Authentic Liquid Glass Surface powered by native D3D11 HLSL optics (WebGL Apple Liquid
    /// Glass V2 edge capture, continuous superellipse normals, adaptive contrast hairline + Cocos
    /// RGB chromatic dispersion & strictly vertical top/bottom specular highlights), with transparent
    /// D2D fallback.
    /// Directional optical bezel modeled on `LiquidGlassDeliverable`:
    /// subtle dark side contour (`nx^2` rim) plus luminous top/bottom vertical specular rim
    /// (`ny^2` rim) and soft top inward luminance feather. Shared across all Liquid Glass surfaces.
    pub(in crate::d2d_renderer) fn draw_lgd_directional_bezel(
        &mut self,
        rect: RectF,
        rad: f32,
        opacity: f32,
        is_button: bool,
    ) {
        let op = opacity.clamp(0.0, 1.0);
        if op <= 0.004 || rect.w <= 4.0 || rect.h <= 4.0 {
            return;
        }
        let scale = if is_button { 0.78 } else { 1.0 };
        let side_dark = if self.light_mode {
            Color::rgba(15, 20, 32, 0.085 * op * scale)
        } else {
            Color::rgba(0, 0, 0, 0.30 * op * scale)
        };
        self.stroke_rounded_rect(rect, rad, side_dark, if is_button { 1.0 } else { 1.15 });

        let inset = if is_button { 0.75 } else { 0.85 };
        let inner = rect.inset(inset, inset);
        let irad = (rad - inset).max(0.0);
        if inner.w <= 4.0 || inner.h <= 4.0 {
            return;
        }
        let top_bright = if self.light_mode {
            Color::rgba(255, 255, 255, 0.74 * op * scale)
        } else {
            Color::rgba(255, 255, 255, 0.34 * op * scale)
        };
        let mid_fade = if self.light_mode {
            Color::rgba(255, 255, 255, 0.05 * op)
        } else {
            Color::rgba(255, 255, 255, 0.02 * op)
        };
        let bot_bright = if self.light_mode {
            Color::rgba(255, 255, 255, 0.48 * op * scale)
        } else {
            Color::rgba(255, 255, 255, 0.22 * op * scale)
        };

        let mid_y = inner.center_y();
        let top_half = RectF::new(
            rect.x - 2.0,
            rect.y - 2.0,
            rect.w + 4.0,
            (mid_y - rect.y) + 2.0,
        );
        self.push_clip(top_half);
        let top_span = (inner.h * 0.28).clamp(8.0, if is_button { 22.0 } else { 54.0 });
        if let Some(grad) = self.get_or_create_linear_grad_2stop(
            inner.x,
            inner.y,
            inner.x,
            inner.y + top_span,
            top_bright,
            mid_fade,
        ) {
            unsafe {
                self.stroke_continuous_rounded_rect_with_brush(
                    inner,
                    irad,
                    &grad,
                    if is_button { 1.05 } else { 1.25 },
                );
            }
        }
        if !is_button {
            let feather = inner.inset(1.2, 1.2);
            if feather.w > 6.0 && feather.h > 6.0 {
                if let Some(grad) = self.get_or_create_linear_grad_2stop(
                    feather.x,
                    feather.y,
                    feather.x,
                    feather.y + 14.0,
                    Color::rgba(
                        255,
                        255,
                        255,
                        if self.light_mode { 0.22 * op } else { 0.11 * op },
                    ),
                    Color::rgba(255, 255, 255, 0.0),
                ) {
                    unsafe {
                        self.stroke_continuous_rounded_rect_with_brush(
                            feather,
                            (irad - 1.2).max(0.0),
                            &grad,
                            2.2,
                        );
                    }
                }
            }
        }
        self.pop_clip();

        let bot_half = RectF::new(
            rect.x - 2.0,
            mid_y,
            rect.w + 4.0,
            (rect.bottom() - mid_y) + 2.0,
        );
        self.push_clip(bot_half);
        let bot_span = (inner.h * 0.25).clamp(7.0, if is_button { 18.0 } else { 46.0 });
        if let Some(grad) = self.get_or_create_linear_grad_2stop(
            inner.x,
            inner.bottom(),
            inner.x,
            inner.bottom() - bot_span,
            bot_bright,
            mid_fade,
        ) {
            unsafe {
                self.stroke_continuous_rounded_rect_with_brush(
                    inner,
                    irad,
                    &grad,
                    if is_button { 0.95 } else { 1.15 },
                );
            }
        }
        self.pop_clip();
    }

    /// Draws a LiquidGlassDeliverable-styled floating popover capsule using the unified Liquid Glass pipeline.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_liquid_glass_more_popover(
        &mut self,
        rect: RectF,
        radius: f32,
        opacity: f32,
        shadow_scale: f32,
        blur_boost: f32,
        reduce_transparency: bool,
    ) {
        let op = if opacity.is_finite() {
            opacity.clamp(0.0, 1.0)
        } else {
            1.0
        };
        if rect.w <= 2.0 || rect.h <= 2.0 || op <= 0.004 {
            return;
        }
        let rad = radius.min(rect.w * 0.5).min(rect.h * 0.5).max(0.0);
        let fill_tint = if self.light_mode {
            Color::rgba(246, 247, 252, 0.72)
        } else {
            Color::rgba(52, 53, 59, 0.56)
        };
        let base_rim = if self.light_mode {
            Color::rgba(255, 255, 255, 0.65)
        } else {
            Color::rgba(255, 255, 255, 0.22)
        };
        let style = self.resolve_surface_style(reduce_transparency);
        self.draw_liquid_glass_ex(
            rect,
            rad,
            18.0,
            fill_tint,
            base_rim,
            op,
            shadow_scale,
            blur_boost,
            reduce_transparency,
        );
        // When Solid/Frosted fallback was used, still keep the subtle directional bezel for popovers.
        if style != UiSurfaceStyle::LiquidGlass {
            self.draw_lgd_directional_bezel(rect, rad, op, false);
        }
    }

    pub fn draw_liquid_glass(
        &mut self,
        rect: RectF,
        radius: f32,
        sigma: f32,
        tint: Color,
        rim_color: Color,
        reduce_transparency: bool,
    ) {
        let fade_op = if rim_color.a < Theme::GLASS_RIM_LIGHT.a * 0.97 {
            (rim_color.a / Theme::GLASS_RIM_LIGHT.a.max(0.01)).clamp(0.0, 1.0)
        } else {
            1.0
        };
        let norm_tint = if fade_op < 0.99 {
            tint.with_alpha((tint.a / fade_op.max(0.05)).clamp(0.14, 0.92))
        } else {
            tint
        };
        let norm_rim = if fade_op < 0.99 {
            Theme::GLASS_RIM_LIGHT
        } else {
            rim_color
        };
        let sh_scale = self.glass_shadow_scale;
        self.draw_liquid_glass_ex(
            rect,
            radius,
            sigma,
            norm_tint,
            norm_rim,
            fade_op,
            sh_scale,
            0.0,
            reduce_transparency,
        );
    }

    /// Extended Liquid Glass Surface for lively spring-animated popovers, context menus, and modals.
    /// Pass screen-space morphed `rect` & `radius` so live GPU refraction captures underlying pixels
    /// 1:1 with zero stretch artifacts.
    ///
    /// - `opacity`: unified surface fade (`0.0..=1.0`)
    /// - `shadow_scale`: dynamic elevation shadow scale (`0.0..=1.5`)
    /// - `blur_boost`: optional extra blur/frost bloom in DIPs (`0.0..=12.0`, e.g. `(1-t)^1.5 * 8.0`)
    #[allow(clippy::too_many_arguments)]
    pub fn draw_liquid_glass_ex(
        &mut self,
        rect: RectF,
        radius: f32,
        sigma: f32,
        tint: Color,
        rim_color: Color,
        opacity: f32,
        shadow_scale: f32,
        blur_boost: f32,
        reduce_transparency: bool,
    ) {
        let fade_op = if opacity.is_finite() {
            opacity.clamp(0.0, 1.0)
        } else {
            1.0
        };
        if rect.w <= 1.0 || rect.h <= 1.0 || fade_op <= 0.004 {
            return;
        }
        let rad = radius.min(rect.w * 0.5).min(rect.h * 0.5).max(0.0);
        let sh_s = if shadow_scale.is_finite() {
            shadow_scale.clamp(0.0, 1.5)
        } else {
            1.0
        };
        let style = self.resolve_surface_style(reduce_transparency);
        if style == UiSurfaceStyle::Solid
            || (self.blur_effect.is_none() && self.liquid_glass_gpu.is_none())
            || self.target_bitmap.is_none()
        {
            if self.light_mode {
                if rad > 2.0 && sh_s > 0.01 {
                    self.draw_light_ambient_shadow(rect, rad, 0.0, 0.0, fade_op * sh_s * 0.72);
                }
                let fill = Theme::bg_elevated().with_alpha(fade_op);
                self.fill_rounded_rect(rect, rad, fill);
                let ir = rect.inset(1.0, 1.0);
                if ir.w > 4.0 && ir.h > 4.0 {
                    self.stroke_rounded_rect(
                        ir,
                        (rad - 1.0).max(0.0),
                        Color::rgba(255, 255, 255, 0.55 * fade_op),
                        1.0,
                    );
                }
                self.stroke_rounded_rect(rect, rad, self.solid_outer_rim_color(fade_op), 1.1);
            } else {
                if rad > 2.0 && sh_s > 0.01 {
                    self.draw_exterior_glass_shadow(
                        rect,
                        rad,
                        0.18 * sh_s * fade_op,
                        0.08 * sh_s * fade_op,
                        2.8 * (0.45 + 0.55 * sh_s),
                    );
                }
                let fill = Theme::bg_elevated().lerp(Theme::bg_tertiary(), 0.25).with_alpha(fade_op);
                self.fill_rounded_rect(rect, rad, fill);
                let ir = rect.inset(1.0, 1.0);
                if ir.w > 4.0 && ir.h > 4.0 {
                    self.stroke_rounded_rect(
                        ir,
                        (rad - 1.0).max(0.0),
                        Color::rgba(255, 255, 255, 0.09 * fade_op),
                        1.0,
                    );
                }
                self.stroke_rounded_rect(rect, rad, self.solid_outer_rim_color(fade_op), 1.1);
            }
            return;
        }

        if style == UiSurfaceStyle::FrostedGlass {
            if self.liquid_glass_gpu.is_some() {
                let s = self.dpi_scale.max(1.0);
                let glaze_base = if self.light_mode {
                    Theme::bg_elevated().with_alpha(self.frosted_fill_alpha(0.95, 0.0))
                } else {
                    Theme::bg_elevated()
                        .lerp(Theme::bg_tertiary(), 0.25)
                        .with_alpha(self.frosted_fill_alpha(0.92, 0.0))
                };
                let params = GlassSurfaceParams {
                    rect_px: RectF::new(
                        rect.x * s,
                        rect.y * s,
                        (rect.w * s).max(2.0),
                        (rect.h * s).max(2.0),
                    ),
                    radius_px: rad * s,
                    dpr: s,
                    sigma_dip: sigma.max(14.0),
                    tint: glaze_base,
                    rim_mul: 1.0,
                    refraction_blend: 0.0,
                    hover_t: 0.0,
                    press_t: 0.0,
                    caustic_px: (rect.center_x() * s, rect.center_y() * s),
                    caustic_strength: 0.0,
                    shadow_close_a: 0.0,
                    shadow_far_a: 0.0,
                    shadow_dy_dip: 0.0,
                    is_button: false,
                    is_prominent_light: false,
                    solid_bg: None,
                    blur_boost: blur_boost.clamp(0.0, 1.5),
                    tuning: self.glass_tuning,
                    light_mode: self.light_mode,
                    frosted_only: true,
                };
                if self.try_draw_gpu_liquid_glass_surface(params, fade_op) {
                    return;
                }
            }
            let frosted_drawn = self.draw_frosted_backdrop_only(rect, rad, fade_op);
            let glaze_base = if self.light_mode {
                let c = Theme::bg_elevated();
                let a = if frosted_drawn {
                    self.frosted_fill_alpha(1.0, 0.0)
                } else {
                    self.frosted_fill_alpha(1.0, 0.24).clamp(0.40, 0.97)
                };
                c.with_alpha(a * fade_op)
            } else {
                let c = Theme::bg_elevated().lerp(Theme::bg_tertiary(), 0.25);
                let a = if frosted_drawn {
                    self.frosted_fill_alpha(0.95, 0.0)
                } else {
                    self.frosted_fill_alpha(0.95, 0.24).clamp(0.38, 0.97)
                };
                c.with_alpha(a * fade_op)
            };
            let glaze = match self.glass_tuning.user_tint {
                Some(t) => t.glaze_color(glaze_base),
                None => glaze_base,
            };
            self.fill_rounded_rect(rect, rad, glaze);
            let br = rect.inset(0.5, 0.5);
            if br.w > 2.0 && br.h > 2.0 {
                self.stroke_rounded_rect(
                    br,
                    (rad - 0.5).max(0.0),
                    self.frosted_outer_rim_color(fade_op),
                    1.0,
                );
            }
            return;
        }

        let blend = self.glass_refraction_blend.clamp(0.0, 1.0);
        if blend > 0.01 && self.liquid_glass_gpu.is_some() {
            let s = self.dpi_scale.max(1.0);
            let rim_mul = (rim_color.a / 0.44).clamp(0.75, 1.25);
            // Light Mode: soft diffused ambient (bottom-edge peak ~8.5%) instead of Dark Mode's
            // deeper ~35% elevation, so white pills/popovers stay airy (`materials.md`).
            let (sh_close, sh_far, sh_dy) = if rad > 2.0 && sh_s > 0.01 {
                if self.light_mode {
                    (0.035 * sh_s, 0.050 * sh_s, 2.6 * (0.45 + 0.55 * sh_s))
                } else {
                    (0.24 * sh_s, 0.11 * sh_s, 3.6 * (0.45 + 0.55 * sh_s))
                }
            } else {
                (0.0, 0.0, 0.0)
            };
            let params = GlassSurfaceParams {
                rect_px: RectF::new(
                    rect.x * s,
                    rect.y * s,
                    (rect.w * s).max(2.0),
                    (rect.h * s).max(2.0),
                ),
                radius_px: rad * s,
                dpr: s,
                sigma_dip: sigma,
                tint,
                rim_mul,
                refraction_blend: blend,
                hover_t: 0.0,
                press_t: 0.0,
                caustic_px: (rect.center_x() * s, rect.center_y() * s),
                caustic_strength: 0.0,
                shadow_close_a: sh_close,
                shadow_far_a: sh_far,
                shadow_dy_dip: sh_dy,
                is_button: false,
                is_prominent_light: false,
                solid_bg: None,
                blur_boost: if blur_boost.is_finite() {
                    blur_boost.clamp(0.0, 12.0)
                } else {
                    0.0
                },
                tuning: self.glass_tuning,
                light_mode: self.light_mode,
                frosted_only: false,
            };
            if self.try_draw_gpu_liquid_glass_surface(params, fade_op) {
                self.draw_lgd_directional_bezel(rect, rad, fade_op, false);
                self.record_live_glass_rect(rect);
                return;
            }
        }

        let refracted_drawn = if blend > 0.01 {
            self.draw_liquid_glass_backdrop_only(rect, rad, sigma, fade_op, false)
        } else {
            false
        };
        if refracted_drawn {
            self.record_live_glass_rect(rect);
            if self.light_mode && rad > 2.0 && sh_s > 0.01 {
                self.draw_light_ambient_shadow(rect, rad, 0.0, 0.0, fade_op * sh_s);
            } else if !self.light_mode && rad > 2.0 && sh_s > 0.01 {
                self.draw_exterior_glass_shadow(
                    rect,
                    rad,
                    0.24 * sh_s * fade_op,
                    0.11 * sh_s * fade_op,
                    3.6 * (0.45 + 0.55 * sh_s),
                );
            }
        }

        // Frosted translucent fallback target used smoothly during 250ms adaptive degradation (`blend -> 0.0`)
        let tint = match self.glass_tuning.user_tint {
            Some(t) => t.glaze_color(tint),
            None => tint,
        };
        let (frost_top, frost_bot) = if self.light_mode {
            (
                tint.lerp(Color::rgb(252, 252, 255), 0.45)
                    .with_alpha(tint.a.clamp(0.76, 0.90) * fade_op),
                tint.lerp(Color::rgb(242, 244, 249), 0.45)
                    .with_alpha((tint.a + 0.08).clamp(0.82, 0.94) * fade_op),
            )
        } else {
            (
                tint.lerp(Color::rgb(24, 26, 34), 0.45)
                    .with_alpha(tint.a.clamp(0.68, 0.84) * fade_op),
                tint.lerp(Color::rgb(14, 16, 22), 0.45)
                    .with_alpha((tint.a + 0.10).clamp(0.76, 0.90) * fade_op),
            )
        };

        if refracted_drawn {
            let base_a = tint.a.clamp(0.15, 0.78);
            let crystal_top = tint.with_alpha((base_a * 0.82).clamp(0.12, 0.74) * fade_op);
            let crystal_bot = tint.with_alpha((base_a * 1.12).clamp(0.18, 0.84) * fade_op);
            let (top_glaze, bot_glaze) = if blend >= 0.995 {
                (crystal_top, crystal_bot)
            } else {
                let t = 1.0 - blend;
                (crystal_top.lerp(frost_top, t), crystal_bot.lerp(frost_bot, t))
            };
            self.fill_linear_gradient_rect(
                rect,
                rad,
                rect.x,
                rect.y,
                rect.x,
                rect.bottom(),
                top_glaze,
                bot_glaze,
            );
        } else if blend <= 0.01 {
            if self.light_mode && rad > 2.0 && sh_s > 0.01 {
                self.draw_light_ambient_shadow(rect, rad, 0.0, 0.0, fade_op * sh_s);
            } else if !self.light_mode && rad > 2.0 && sh_s > 0.01 {
                self.fill_rounded_rect(
                    RectF::new(rect.x - 1.0, rect.y + 3.0, rect.w + 2.0, rect.h + 2.0),
                    (rad + 1.0).min(rect.h * 0.5 + 1.0),
                    Color::rgba(0, 0, 0, 0.20 * sh_s * fade_op),
                );
            }
            self.fill_linear_gradient_rect(
                rect,
                rad,
                rect.x,
                rect.y,
                rect.x,
                rect.bottom(),
                frost_top,
                frost_bot,
            );
        } else {
            let fb = if self.light_mode {
                Color::rgb(248, 248, 251)
            } else {
                Theme::GLASS_OPAQUE_FALLBACK
            };
            self.fill_rounded_rect(rect, rad, fb.with_alpha(fb.a * fade_op));
        }

        // Unified LiquidGlassDeliverable directional bezel + vertical specular rim across all Liquid Glass panels
        let rim_op = (rim_color.a / 0.44).clamp(0.75, 1.25) * fade_op;
        self.draw_vertical_glass_rim(rect, rad, 0.0, rim_op, 0.22 * fade_op);
        self.draw_lgd_directional_bezel(rect, rad, fade_op, false);
    }

    // ========================================================================
    // Zero-Banding GPU Dithered Backdrops (Sidebar, Album Expand, Cover Shadow & Custom Bg)
    // ========================================================================

    pub(in crate::d2d_renderer) fn draw_dithered_surface_to_rect(
        &mut self,
        slot: DitherSurfaceSlot,
        dst_rect: RectF,
        params: DitherAmbientParams,
    ) -> bool {
        if self.liquid_glass_gpu.is_none() || dst_rect.w <= 0.5 || dst_rect.h <= 0.5 {
            return false;
        }
        let (bmp, used_w, used_h) = {
            let cur_seq = self.dc_flush_seq.get();
            let first = match self.liquid_glass_gpu.as_mut() {
                Some(gpu) => gpu.render_dithered_ambient(&self.dc, slot, &params, cur_seq),
                None => return false,
            };
            match first {
                Ok(b) => b,
                Err(GlassRenderError::AtlasFull) => {
                    self.flush_dc();
                    let next_seq = self.dc_flush_seq.get();
                    match self.liquid_glass_gpu.as_mut() {
                        Some(gpu) => {
                            match gpu.render_dithered_ambient(&self.dc, slot, &params, next_seq) {
                                Ok(b) => b,
                                Err(_) => return false,
                            }
                        }
                        None => return false,
                    }
                }
                Err(GlassRenderError::Unavailable) => return false,
            }
        };

        let s = self.dpi_scale.max(1.0);
        unsafe {
            let mut saved_xf = Matrix3x2::identity();
            self.dc.GetTransform(&mut saved_xf);
            let is_axis_unscaled = (saved_xf.M11 - 1.0).abs() < 1e-4
                && saved_xf.M12.abs() < 1e-4
                && saved_xf.M21.abs() < 1e-4
                && (saved_xf.M22 - 1.0).abs() < 1e-4;
            let xf_px = Matrix3x2 {
                M11: saved_xf.M11,
                M12: saved_xf.M12,
                M21: saved_xf.M21,
                M22: saved_xf.M22,
                M31: saved_xf.M31 * s,
                M32: saved_xf.M32 * s,
            };
            self.dc.SetDpi(96.0, 96.0);
            self.dc.SetTransform(&xf_px);
            let dst_x = (dst_rect.x * s).floor();
            let dst_y = (dst_rect.y * s).floor();
            let dst_rc = D2D_RECT_F {
                left: dst_x,
                top: dst_y,
                right: dst_x + (params.width_px as f32),
                bottom: dst_y + (params.height_px as f32),
            };
            let interp = if is_axis_unscaled {
                D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR
            } else {
                D2D1_INTERPOLATION_MODE_LINEAR
            };
            // High-watermark backing: sample only the logical `(0, 0, used_w, used_h)` region.
            let src_rc = D2D_RECT_F {
                left: 0.0,
                top: 0.0,
                right: used_w as f32,
                bottom: used_h as f32,
            };
            self.dc
                .DrawBitmap(&bmp, Some(&dst_rc), 1.0, interp, Some(&src_rc), None);
            let main_dpi = 96.0 * s;
            self.dc.SetDpi(main_dpi, main_dpi);
            self.dc.SetTransform(&saved_xf);
        }
        true
    }

    /// Renders a single-pass 32-bit float HLSL + zero-mean IGN TPDF spatial-dithered frosted
    /// sidebar composite at exact 1:1 physical pixels, clipping with the cached unit squircle
    /// geometric mask when `rad > 0.25`. Repeated frames with unchanged inputs hit the cached
    /// `BGRA8_UNORM` surface in `LiquidGlassGpu` with 0 D3D11 draw calls.
    pub(in crate::d2d_renderer) fn draw_dithered_sidebar_composite_to_rect(
        &mut self,
        dst_rect: RectF,
        rad: f32,
        params: &SidebarCompositeParams,
        reflect_bmp: Option<&ID2D1Bitmap1>,
        alloc_gen: u64,
    ) -> bool {
        if self.liquid_glass_gpu.is_none() || dst_rect.w <= 0.5 || dst_rect.h <= 0.5 {
            return false;
        }
        let squircle_mask = if rad > 0.25 {
            let Some((unit_geom, qw, qh)) =
                self.get_or_create_unit_squircle_geometry(dst_rect.w, dst_rect.h, rad)
            else {
                return false;
            };
            let Ok(geo_mask) = unit_geom.cast::<ID2D1Geometry>() else {
                return false;
            };
            let mask_xf = squircle::unit_squircle_to_rect_matrix(dst_rect, qw, qh);
            Some((geo_mask, mask_xf))
        } else {
            None
        };

        let (bmp, used_w, used_h) = {
            let cur_seq = self.dc_flush_seq.get();
            let first = match self.liquid_glass_gpu.as_mut() {
                Some(gpu) => gpu.render_dithered_sidebar_composite_from_bmp(
                    &self.dc,
                    params,
                    reflect_bmp,
                    alloc_gen,
                    cur_seq,
                ),
                None => return false,
            };
            match first {
                Ok(b) => b,
                Err(GlassRenderError::AtlasFull) => {
                    self.flush_dc();
                    let next_seq = self.dc_flush_seq.get();
                    match self.liquid_glass_gpu.as_mut() {
                        Some(gpu) => match gpu.render_dithered_sidebar_composite_from_bmp(
                            &self.dc,
                            params,
                            reflect_bmp,
                            alloc_gen,
                            next_seq,
                        ) {
                            Ok(b) => b,
                            Err(_) => return false,
                        },
                        None => return false,
                    }
                }
                Err(GlassRenderError::Unavailable) => return false,
            }
        };

        let s = self.dpi_scale.max(1.0);
        unsafe {
            let mut layer_params_opt: Option<D2D1_LAYER_PARAMETERS1> = None;
            if let Some((geo_mask, mask_xf)) = squircle_mask {
                let lp = D2D1_LAYER_PARAMETERS1 {
                    contentBounds: to_d2d_rect(dst_rect),
                    geometricMask: std::mem::ManuallyDrop::new(Some(geo_mask)),
                    maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                    maskTransform: mask_xf,
                    opacity: 1.0,
                    opacityBrush: std::mem::ManuallyDrop::new(None),
                    layerOptions: D2D1_LAYER_OPTIONS1_NONE,
                };
                self.dc.PushLayer(&lp, None);
                layer_params_opt = Some(lp);
            }

            let mut saved_xf = Matrix3x2::identity();
            self.dc.GetTransform(&mut saved_xf);
            let is_axis_unscaled = (saved_xf.M11 - 1.0).abs() < 1e-4
                && saved_xf.M12.abs() < 1e-4
                && saved_xf.M21.abs() < 1e-4
                && (saved_xf.M22 - 1.0).abs() < 1e-4;
            let xf_px = Matrix3x2 {
                M11: saved_xf.M11,
                M12: saved_xf.M12,
                M21: saved_xf.M21,
                M22: saved_xf.M22,
                M31: saved_xf.M31 * s,
                M32: saved_xf.M32 * s,
            };
            self.dc.SetDpi(96.0, 96.0);
            self.dc.SetTransform(&xf_px);
            let dst_x = (dst_rect.x * s).floor();
            let dst_y = (dst_rect.y * s).floor();
            let dst_rc = D2D_RECT_F {
                left: dst_x,
                top: dst_y,
                right: dst_x + (used_w as f32),
                bottom: dst_y + (used_h as f32),
            };
            let interp = if is_axis_unscaled {
                D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR
            } else {
                D2D1_INTERPOLATION_MODE_LINEAR
            };
            let src_rc = D2D_RECT_F {
                left: 0.0,
                top: 0.0,
                right: used_w as f32,
                bottom: used_h as f32,
            };
            self.dc
                .DrawBitmap(&bmp, Some(&dst_rc), 1.0, interp, Some(&src_rc), None);
            let main_dpi = 96.0 * s;
            self.dc.SetDpi(main_dpi, main_dpi);
            self.dc.SetTransform(&saved_xf);

            if let Some(lp) = layer_params_opt {
                self.dc.PopLayer();
                let _ = std::mem::ManuallyDrop::into_inner(lp.geometricMask);
                let _ = std::mem::ManuallyDrop::into_inner(lp.opacityBrush);
            }
        }
        true
    }

    /// Renders a general zero-banding 32-bit float HLSL + IGN TPDF spatial-dithered ambient
    /// gradient backdrop with up to 4 smooth Gaussian orbs.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_dithered_ambient_backdrop(
        &mut self,
        area: RectF,
        base_top: Color,
        base_bot: Color,
        orbs: [(f32, f32, f32, f32, Color, f32); 4],
        top_sheen_h: f32,
        top_sheen_a: f32,
    ) {
        if area.w <= 1.0 || area.h <= 1.0 {
            return;
        }
        let s = self.dpi_scale.max(1.0);
        let w_px = (area.w * s).ceil().clamp(2.0, 4096.0) as u32;
        let h_px = (area.h * s).ceil().clamp(2.0, 4096.0) as u32;
        let mut orb_pos_rad = [[0.0f32; 4]; 4];
        let mut orb_col = [Color::rgba(0, 0, 0, 0.0); 4];
        for (i, &(nx, ny, rx_n, ry_n, col, a)) in orbs.iter().enumerate() {
            orb_pos_rad[i] = [
                nx * (w_px as f32),
                ny * (h_px as f32),
                (rx_n * (w_px as f32)).max(0.0),
                (ry_n * (h_px as f32)).max(0.0),
            ];
            orb_col[i] = col.with_alpha(a.clamp(0.0, 1.0));
        }
        let params = DitherAmbientParams {
            width_px: w_px,
            height_px: h_px,
            mode: 0,
            dpr: s,
            base_top,
            base_bot,
            orb_pos_rad,
            orb_col,
            top_sheen_h_px: top_sheen_h.max(0.0) * s,
            top_sheen_alpha: top_sheen_a.clamp(0.0, 0.5),
            dither_amp_lsb: 1.25,
            global_alpha: 1.0,
            origin_geom_px: [0.0; 4],
            expand_params: [0.0; 4],
        };
        if self.draw_dithered_surface_to_rect(DitherSurfaceSlot::AmbientExpand, area, params) {
            return;
        }
        self.fill_linear_gradient_rect(
            area,
            0.0,
            area.x,
            area.y,
            area.x,
            area.bottom(),
            base_top,
            base_bot,
        );
    }

    /// Zero-banding Left Sidebar Backdrop (`左边侧栏零色阶`):
    /// evaluates base tone + dual organic album-hue ambient glows + subtle top sheen in 32-bit
    /// float HLSL with zero-mean IGN Triangular-PDF spatial dithering at exact 1:1 physical pixels
    /// (cached by content hash -> 0 GPU cost on steady/sliding frames!) + crisp right hairline.
    pub fn draw_dithered_sidebar_backdrop(
        &mut self,
        sb: RectF,
        base_color: Color,
        palette_top: Color,
        palette_bottom: Color,
    ) {
        self.draw_dithered_sidebar_backdrop_ex(sb, base_color, palette_top, palette_bottom, true);
    }

    /// Variant of `draw_dithered_sidebar_backdrop` that optionally skips the right hairline divider
    /// so the docked sidebar backdrop can sit at Z=0 beneath a full-window expanding album-color sheet
    /// while the sidebar's UI foreground and crisp hairline float cleanly on top.
    pub fn draw_dithered_sidebar_backdrop_ex(
        &mut self,
        sb: RectF,
        base_color: Color,
        palette_top: Color,
        palette_bottom: Color,
        draw_hairline: bool,
    ) {
        if sb.w <= 1.0 || sb.h <= 1.0 {
            return;
        }
        let s = self.dpi_scale.max(1.0);
        let w_px = (sb.w * s).ceil().clamp(2.0, 4096.0) as u32;
        let h_px = (sb.h * s).ceil().clamp(2.0, 4096.0) as u32;
        let wf = w_px as f32;
        let hf = h_px as f32;
        let base_top = base_color.with_alpha(1.0);
        let base_bot = if self.light_mode {
            base_color.lerp(Color::rgb(236, 236, 242), 0.30).with_alpha(1.0)
        } else {
            base_color.lerp(Color::rgb(12, 11, 15), 0.16).with_alpha(1.0)
        };
        let (orb0_a, orb1_a, sheen_a) = if self.light_mode {
            (0.075, 0.055, 0.0)
        } else {
            (0.14, 0.11, 0.036)
        };

        let sb_global_alpha = if self.surface_style == UiSurfaceStyle::FrostedGlass {
            self.frosted_fill_alpha(1.0, 0.0)
        } else {
            1.0
        };
        let params = DitherAmbientParams {
            width_px: w_px,
            height_px: h_px,
            mode: 0,
            dpr: s,
            base_top,
            base_bot,
            orb_pos_rad: [
                [wf * 0.20, hf * 0.14, wf * 1.25, hf * 0.42],
                [wf * 0.85, hf * 0.82, wf * 1.18, hf * 0.44],
                [0.0; 4],
                [0.0; 4],
            ],
            orb_col: [
                palette_top.with_alpha(orb0_a),
                palette_bottom.with_alpha(orb1_a),
                Color::rgba(0, 0, 0, 0.0),
                Color::rgba(0, 0, 0, 0.0),
            ],
            top_sheen_h_px: 88.0 * s,
            top_sheen_alpha: sheen_a,
            dither_amp_lsb: 1.25,
            global_alpha: sb_global_alpha,
            origin_geom_px: [0.0; 4],
            expand_params: [0.0; 4],
        };

        if !self.draw_dithered_surface_to_rect(DitherSurfaceSlot::Sidebar, sb, params) {
            self.fill_rect(sb, base_color.with_alpha(base_color.a * sb_global_alpha));
            self.push_clip(sb);
            self.fill_radial_glow(
                sb.x + sb.w * 0.20,
                sb.y + sb.h * 0.14,
                sb.w * 1.15,
                sb.h * 0.38,
                palette_top.with_alpha(orb0_a * 0.85),
                palette_top.with_alpha(0.0),
            );
            self.fill_radial_glow(
                sb.x + sb.w * 0.85,
                sb.y + sb.h * 0.82,
                sb.w * 1.10,
                sb.h * 0.40,
                palette_bottom.with_alpha(orb1_a * 0.82),
                palette_bottom.with_alpha(0.0),
            );
            self.pop_clip();
        }
        if draw_hairline {
            self.draw_line(
                sb.right() - 0.5,
                sb.y,
                sb.right() - 0.5,
                sb.bottom(),
                if self.light_mode {
                    Color::rgba(0, 0, 0, 0.08)
                } else {
                    Color::rgba(255, 255, 255, 0.12)
                },
                1.0,
            );
        }
    }

    /// Computes downscale divisor, downsampled Gaussian blur sigma, and D2D blur optimization
    /// mode for `draw_frosted_sidebar_with_right_reflection` based on `VisualRenderTier`.
    #[inline]
    pub fn sidebar_reflect_tier_params(render_tier: VisualRenderTier, dpi_scale: f32) -> (f32, f32, u32) {
        let s = if dpi_scale.is_finite() {
            dpi_scale.clamp(1.0, 4.0)
        } else {
            1.0
        };
        match render_tier {
            VisualRenderTier::Eco => (
                8.0,
                (56.0 * s / 8.0).clamp(6.5, 14.0),
                D2D1_GAUSSIANBLUR_OPTIMIZATION_SPEED.0 as u32,
            ),
            VisualRenderTier::Balanced => (
                5.0,
                (54.0 * s / 5.0).clamp(10.0, 18.0),
                D2D1_GAUSSIANBLUR_OPTIMIZATION_SPEED.0 as u32,
            ),
            VisualRenderTier::Lossless => (
                4.0,
                (54.0 * s / 4.0).clamp(10.0, 18.0),
                D2D1_GAUSSIANBLUR_OPTIMIZATION_BALANCED.0 as u32,
            ),
        }
    }

    /// Resolves effective sidebar blur `(down_div, sigma_down, blur_opt)`, scaling by
    /// `self.frosted_glass_resolution` (`0.25..=1.00`, default `0.50`) when `FrostedGlass` is active.
    #[inline]
    pub(in crate::d2d_renderer) fn sidebar_blur_params(
        &self,
        render_tier: VisualRenderTier,
        dpi_scale: f32,
    ) -> (f32, f32, u32) {
        let (base_div, base_sigma, base_opt) =
            Self::sidebar_reflect_tier_params(render_tier, dpi_scale);
        if self.surface_style != UiSurfaceStyle::FrostedGlass {
            return (base_div, base_sigma, base_opt);
        }
        let s = if dpi_scale.is_finite() {
            dpi_scale.clamp(1.0, 4.0)
        } else {
            1.0
        };
        let res = self.frosted_glass_resolution_clamped();
        let rel = res / DEFAULT_FROSTED_GLASS_RESOLUTION;
        let down_div = (base_div / rel).clamp(1.25, 16.0);
        // Keep perceptual world-space sidebar blur radius constant (~54 DIP) while `down_div`
        // controls internal frosted buffer fineness.
        let world_sigma = 54.0 * s;
        let sigma_down = (world_sigma / down_div).clamp(3.0, 32.0);
        let opt = if res >= 0.75 {
            D2D1_GAUSSIANBLUR_OPTIMIZATION_BALANCED.0 as u32
        } else {
            base_opt
        };
        (down_div, sigma_down, opt)
    }

    /// Resolves isotropic downsampled sidebar reflection dimensions `(down_w, down_h, eff_sigma)`
    /// with minimum resolution floors (`48.min(cap_w) × 64.min(cap_h)`) so coarse tiers (`Eco`)
    /// retain smooth horizontal fidelity while keeping world-space Gaussian blur sigma invariant.
    #[inline]
    pub(in crate::d2d_renderer) fn resolve_sidebar_downscale(
        cap_w: u32,
        cap_h: u32,
        down_div: f32,
        sigma_down: f32,
        max_down_w: f32,
        max_down_h: f32,
    ) -> (u32, u32, f32) {
        let cw = cap_w.max(1) as f32;
        let ch = cap_h.max(1) as f32;
        let max_w = max_down_w.max(1.0);
        let max_h = max_down_h.max(1.0);
        let min_w = cw.min(48.0).min(max_w);
        let min_h = ch.min(64.0).min(max_h);
        let base_div = down_div.max(1.0);
        let eff_div = base_div
            .min((cw / min_w.max(1.0)).max(1.0))
            .min((ch / min_h.max(1.0)).max(1.0))
            .max(1.0);
        let down_w = (cw / eff_div).ceil().clamp(min_w, max_w) as u32;
        let down_h = (ch / eff_div).ceil().clamp(min_h, max_h) as u32;
        let world_sigma = sigma_down * base_div;
        let eff_sigma = (world_sigma / eff_div).clamp(3.0, 48.0);
        (down_w, down_h, eff_sigma)
    }

    /// Allocates a premultiplied D2D render-target bitmap for sidebar reflection/frost passes,
    /// preferring `DXGI_FORMAT_R16G16B16A16_FLOAT` whenever supported by `self.dc` (falling back
    /// to `DXGI_FORMAT_B8G8R8A8_UNORM` on legacy GPUs). When `share_d3d11_srv` is `true`, wraps a
    /// `BIND_RENDER_TARGET | BIND_SHADER_RESOURCE` `ID3D11Texture2D` via
    /// `CreateBitmapFromDxgiSurface` so `LiquidGlassGpu` samples it directly with zero copies.
    fn create_sidebar_target_bitmap(
        &self,
        w: u32,
        h: u32,
        share_d3d11_srv: bool,
    ) -> Option<ID2D1Bitmap1> {
        use windows::Win32::Graphics::Direct3D11::{
            D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_TEXTURE2D_DESC,
            D3D11_USAGE_DEFAULT,
        };
        use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT;

        unsafe {
            let supports_fp16 = self
                .dc
                .IsDxgiFormatSupported(DXGI_FORMAT_R16G16B16A16_FLOAT)
                .as_bool();
            let formats: &[DXGI_FORMAT] = if supports_fp16 {
                &[DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_FORMAT_B8G8R8A8_UNORM]
            } else {
                &[DXGI_FORMAT_B8G8R8A8_UNORM]
            };
            for &fmt in formats {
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
                if share_d3d11_srv {
                    let desc = D3D11_TEXTURE2D_DESC {
                        Width: w,
                        Height: h,
                        MipLevels: 1,
                        ArraySize: 1,
                        Format: fmt,
                        SampleDesc: DXGI_SAMPLE_DESC {
                            Count: 1,
                            Quality: 0,
                        },
                        Usage: D3D11_USAGE_DEFAULT,
                        BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0)
                            as u32,
                        CPUAccessFlags: 0,
                        MiscFlags: 0,
                    };
                    let mut tex_opt: Option<ID3D11Texture2D> = None;
                    if self
                        .d3d_device
                        .CreateTexture2D(&desc, None, Some(&mut tex_opt))
                        .is_ok()
                    {
                        if let Some(tex) = tex_opt {
                            if let Ok(surface) = tex.cast::<IDXGISurface>() {
                                if let Ok(bmp) =
                                    self.dc.CreateBitmapFromDxgiSurface(&surface, Some(&props))
                                {
                                    return Some(bmp);
                                }
                            }
                        }
                    }
                }
                if let Ok(bmp) = self.dc.CreateBitmap(
                    D2D_SIZE_U {
                        width: w,
                        height: h,
                    },
                    None,
                    0,
                    &props,
                ) {
                    return Some(bmp);
                }
            }
            None
        }
    }

    fn ensure_sidebar_cap_bmp(&mut self, cap_w: u32, cap_h: u32) {
        let want_premul = self.premultiplied_swapchain || self.in_lyrics_transition_sheet;
        if self.sidebar_reflect_cap_bmp.is_some()
            && cap_w <= self.sidebar_reflect_cap_w
            && cap_h <= self.sidebar_reflect_cap_h
            && self.sidebar_reflect_cap_premul == want_premul
        {
            return;
        }
        let alloc_w = ((cap_w + 31) & !31).clamp(64, self.width_px.max(64));
        let alloc_h = ((cap_h + 31) & !31).clamp(64, self.height_px.max(64));
        let alpha_mode = if want_premul {
            D2D1_ALPHA_MODE_PREMULTIPLIED
        } else {
            D2D1_ALPHA_MODE_IGNORE
        };
        let props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: alpha_mode,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            bitmapOptions: D2D1_BITMAP_OPTIONS_NONE,
            colorContext: std::mem::ManuallyDrop::new(None),
        };
        unsafe {
            if let Ok(bmp) = self.dc.CreateBitmap(
                D2D_SIZE_U {
                    width: alloc_w,
                    height: alloc_h,
                },
                None,
                0,
                &props,
            ) {
                self.sidebar_reflect_cap_bmp = Some(bmp);
                self.sidebar_reflect_cap_w = alloc_w;
                self.sidebar_reflect_cap_h = alloc_h;
                self.sidebar_reflect_cap_premul = want_premul;
                self.gpu_staging_dirty = true;
            }
        }
    }

    fn ensure_sidebar_down_bmp(&mut self, down_w: u32, down_h: u32) {
        if self.sidebar_reflect_down_bmp.is_some()
            && self.sidebar_reflect_down_w == down_w
            && self.sidebar_reflect_down_h == down_h
        {
            return;
        }
        unsafe {
            if let Some(ref blur) = self.sidebar_reflect_blur_effect {
                blur.SetInput(0, None::<&ID2D1Image>, true);
            }
            if let Some(ref vib) = self.sidebar_reflect_vibrancy_effect {
                vib.SetInput(0, None::<&ID2D1Image>, true);
            }
        }
        if let Some(dbmp) = self.create_sidebar_target_bitmap(down_w, down_h, false) {
            self.sidebar_reflect_down_bmp = Some(dbmp);
            self.sidebar_reflect_down_w = down_w;
            self.sidebar_reflect_down_h = down_h;
            self.gpu_staging_dirty = true;
        }
    }

    fn ensure_sidebar_baked_bmp(&mut self, down_w: u32, down_h: u32) {
        if self.sidebar_reflect_baked_bmp.is_some()
            && self.sidebar_reflect_baked_w == down_w
            && self.sidebar_reflect_baked_h == down_h
        {
            return;
        }
        if let Some(bbmp) = self.create_sidebar_target_bitmap(down_w, down_h, true) {
            self.sidebar_reflect_baked_bmp = Some(bbmp);
            self.sidebar_reflect_baked_w = down_w;
            self.sidebar_reflect_baked_h = down_h;
            self.sidebar_reflect_baked_alloc_gen =
                self.sidebar_reflect_baked_alloc_gen.wrapping_add(1).max(1);
            self.sidebar_reflect_baked_key = None;
            self.gpu_staging_dirty = true;
        }
    }

    /// Computes `(base_top, base_bot, top_sheen_alpha, base_alpha)` for the docked frosted sidebar
    /// base gradient so Z=0 pre-fills during `album_bg_expand` match `Standard` mode 1:1.
    #[inline]
    pub(in crate::d2d_renderer) fn frosted_sidebar_base_colors(
        &self,
        is_light: bool,
        frosted_tint: Color,
        reduce_transparency: bool,
    ) -> (Color, Color, f32, f32) {
        let (base_top, base_bot, top_sheen_a) = if is_light {
            (
                frosted_tint.lerp(Color::rgb(255, 255, 255), 0.30).with_alpha(1.0),
                frosted_tint.lerp(Color::rgb(230, 232, 240), 0.22).with_alpha(1.0),
                0.085f32,
            )
        } else {
            (
                frosted_tint.lerp(Color::rgb(42, 41, 48), 0.18).with_alpha(1.0),
                frosted_tint.lerp(Color::rgb(16, 15, 20), 0.20).with_alpha(1.0),
                0.034f32,
            )
        };
        let sb_base_alpha =
            if !reduce_transparency && self.surface_style == UiSurfaceStyle::FrostedGlass {
                self.frosted_fill_alpha(1.0, 0.0)
            } else {
                1.0
            };
        (base_top, base_bot, top_sheen_a, sb_base_alpha)
    }

    /// Draws ONLY the docked frosted sidebar base gradient (no reflection, no hairline) so it can
    /// sit at Z=0 beneath a full-window expanding/retracting album color wave while matching
    /// [`Self::draw_frosted_sidebar_with_right_reflection_cached`] seamlessly at `expand_t == 0.0`.
    pub fn draw_frosted_sidebar_base_only(
        &mut self,
        sb_rect: RectF,
        is_light: bool,
        frosted_tint: Color,
    ) {
        if !sb_rect.w.is_finite()
            || !sb_rect.h.is_finite()
            || sb_rect.w <= 1.0
            || sb_rect.h <= 1.0
            || sb_rect.right() <= 0.5
        {
            return;
        }
        let s = self.dpi_scale.max(1.0);
        let (base_top, base_bot, top_sheen_a, sb_base_alpha) =
            self.frosted_sidebar_base_colors(is_light, frosted_tint, false);
        let w_px = (sb_rect.w * s).ceil().clamp(2.0, 4096.0) as u32;
        let h_px = (sb_rect.h * s).ceil().clamp(2.0, 4096.0) as u32;
        let params = DitherAmbientParams {
            width_px: w_px,
            height_px: h_px,
            mode: 0,
            dpr: s,
            base_top,
            base_bot,
            orb_pos_rad: [[0.0; 4]; 4],
            orb_col: [Color::rgba(0, 0, 0, 0.0); 4],
            top_sheen_h_px: 96.0 * s,
            top_sheen_alpha: top_sheen_a,
            dither_amp_lsb: 1.25,
            global_alpha: sb_base_alpha,
            origin_geom_px: [0.0; 4],
            expand_params: [0.0; 4],
        };
        if !self.draw_dithered_surface_to_rect(DitherSurfaceSlot::Sidebar, sb_rect, params) {
            self.fill_linear_gradient_rect(
                sb_rect,
                0.0,
                sb_rect.x,
                sb_rect.y,
                sb_rect.x,
                sb_rect.bottom(),
                base_top.with_alpha(sb_base_alpha),
                base_bot.with_alpha(sb_base_alpha),
            );
        }
    }

    /// Renders an authentic iPadOS 26 frosted-glass (`毛玻璃`) sidebar that smoothly reflects
    /// ambient color and light from the already-rendered right-hand content immediately adjacent
    /// to `sb_rect` — 100% GPU-only (zero CPU readback, zero per-frame allocations after warm-up).
    #[allow(clippy::too_many_arguments)]
    pub fn draw_frosted_sidebar_with_right_reflection(
        &mut self,
        sb_rect: RectF,
        sample_strip_w: f32,
        is_light: bool,
        frosted_tint: Color,
        reduce_transparency: bool,
        render_tier: VisualRenderTier,
        is_floating_card: bool,
        corner_radius: f32,
    ) {
        self.draw_frosted_sidebar_with_right_reflection_cached(
            sb_rect,
            sample_strip_w,
            is_light,
            frosted_tint,
            reduce_transparency,
            render_tier,
            is_floating_card,
            corner_radius,
            None,
        );
    }

    /// Cached variant of [`Self::draw_frosted_sidebar_with_right_reflection`].
    /// When `right_content_fp` is `Some(fp)` and matches the previously baked reflection texture
    /// (same right-strip bounds, DPI, theme, render tier, and right-hand content fingerprint),
    /// skips `flush_dc()`, `CopyFromBitmap`, downsampling, `GaussianBlur`, and `ColorMatrix`,
    /// compositing the pre-baked mirrored+masked reflection directly with zero `PushLayer`!
    #[allow(clippy::too_many_arguments)]
    pub fn draw_frosted_sidebar_with_right_reflection_cached(
        &mut self,
        sb_rect: RectF,
        sample_strip_w: f32,
        is_light: bool,
        frosted_tint: Color,
        reduce_transparency: bool,
        render_tier: VisualRenderTier,
        is_floating_card: bool,
        corner_radius: f32,
        right_content_fp: Option<u64>,
    ) {
        self.draw_frosted_sidebar_with_right_reflection_ex(
            sb_rect,
            sample_strip_w,
            is_light,
            frosted_tint,
            reduce_transparency,
            render_tier,
            is_floating_card,
            corner_radius,
            right_content_fp,
            false,
        );
    }

    /// Extended variant of [`Self::draw_frosted_sidebar_with_right_reflection_cached`].
    /// When `preserve_underlay` is `true` (used during `album_bg_expand` open/settled/close),
    /// skips painting the Step-2 base gradient so the full-window expanding/retracting album color
    /// wave drawn at Z=0 sweeps cleanly across `sb_rect`, while keeping live right-content
    /// reflection, translucent diffusion glaze, and right-edge hairline continuously intact.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_frosted_sidebar_with_right_reflection_ex(
        &mut self,
        sb_rect: RectF,
        sample_strip_w: f32,
        is_light: bool,
        frosted_tint: Color,
        reduce_transparency: bool,
        render_tier: VisualRenderTier,
        is_floating_card: bool,
        corner_radius: f32,
        right_content_fp: Option<u64>,
        preserve_underlay: bool,
    ) {
        if !sb_rect.w.is_finite()
            || !sb_rect.h.is_finite()
            || sb_rect.w <= 1.0
            || sb_rect.h <= 1.0
            || sb_rect.right() <= 0.5
        {
            return;
        }
        let s = self.dpi_scale.max(1.0);
        // Skip all GPU capture/blur/draw work when an active partial dirty clip strictly
        // excludes the sidebar (e.g., settled-Home MiniPlayer progress ticks).
        let sb_l_px = (sb_rect.x * s).floor() as i32;
        let sb_t_px = (sb_rect.y * s).floor() as i32;
        let sb_r_px = (sb_rect.right() * s).ceil() as i32;
        let sb_b_px = (sb_rect.bottom() * s).ceil() as i32;
        let clipped_out = {
            let ds = self.dirty_state.borrow();
            ds.active_dirty_clip_pushed
                && ds.active_dirty_clip_px.is_some_and(|c| {
                    c.right <= sb_l_px
                        || c.left >= sb_r_px
                        || c.bottom <= sb_t_px
                        || c.top >= sb_b_px
                })
        };
        if clipped_out {
            return;
        }

        let rad = if is_floating_card && corner_radius.is_finite() {
            clamp_continuous_radius(sb_rect.w, sb_rect.h, corner_radius.max(0.0))
        } else {
            0.0
        };
        let hairline_col = if is_light {
            Color::rgba(0, 0, 0, 0.09)
        } else {
            Color::rgba(255, 255, 255, 0.11)
        };

        // Fast path when Reduce Transparency is active: clean opaque fill + hairline, 0 extra passes.
        if reduce_transparency {
            let opaque = frosted_tint.with_alpha(1.0);
            if rad > 0.25 {
                self.fill_rounded_rect(sb_rect, rad, opaque);
                self.stroke_rounded_rect(sb_rect, rad, hairline_col, 1.0);
            } else {
                self.fill_rect(sb_rect, opaque);
                self.draw_line(
                    sb_rect.right() - 0.5,
                    sb_rect.y,
                    sb_rect.right() - 0.5,
                    sb_rect.bottom(),
                    hairline_col,
                    1.0,
                );
            }
            return;
        }

        // 1. Sample vertical strip of already-rendered right-hand content adjacent to `sb_rect`
        //    into a cached downsampled GPU bitmap, then bake blur + vibrancy + horizontal mirror +
        //    left-to-right gradient fade into `sidebar_reflect_baked_bmp` (`down_w × down_h`).
        //    When `right_content_fp` matches the cached key, skip ALL GPU capture/blur/flush work!
        let strip_w_dip = if sample_strip_w.is_finite() {
            sample_strip_w.clamp(64.0, 180.0)
        } else {
            160.0
        };
        let src_x_px = ((sb_rect.right() * s).round() as i32).clamp(0, self.width_px as i32) as u32;
        let src_y_px = ((sb_rect.y * s).floor() as i32).clamp(0, self.height_px as i32) as u32;
        let src_r_px = (((sb_rect.right() + strip_w_dip) * s).ceil() as i32)
            .clamp(src_x_px as i32, self.width_px as i32) as u32;
        let src_b_px =
            ((sb_rect.bottom() * s).ceil() as i32).clamp(src_y_px as i32, self.height_px as i32)
                as u32;
        let cap_w = src_r_px.saturating_sub(src_x_px);
        let cap_h = src_b_px.saturating_sub(src_y_px);

        let (raw_down_div, raw_sigma_down, _) = self.sidebar_blur_params(render_tier, s);
        let (max_down_w, max_down_h) = if self.surface_style == UiSurfaceStyle::FrostedGlass {
            (512.0, 1024.0)
        } else {
            (256.0, 512.0)
        };
        let (down_w, down_h, sigma_down) = Self::resolve_sidebar_downscale(
            cap_w,
            cap_h,
            raw_down_div,
            raw_sigma_down,
            max_down_w,
            max_down_h,
        );
        // Always use BALANCED Gaussian blur optimization for the cached sidebar reflection to avoid
        // SPEED mode's coarse directional/box approximation stripes (idle cost stays 0 when cached).
        let blur_opt = D2D1_GAUSSIANBLUR_OPTIMIZATION_BALANCED.0 as u32;

        let (base_top, base_bot, top_sheen_a, sb_base_alpha) =
            self.frosted_sidebar_base_colors(is_light, frosted_tint, reduce_transparency);
        let frosted_sb_active =
            !reduce_transparency && self.surface_style == UiSurfaceStyle::FrostedGlass;
        let peak_alpha = if is_light { 0.30f32 } else { 0.44f32 };
        let f32_key = |v: f32| if v == 0.0 { 0u32 } else { v.to_bits() };

        let desired_cache_key = right_content_fp.map(|fp| SidebarReflectBakedKey {
            fp,
            src_x_px,
            src_y_px,
            cap_w,
            cap_h,
            down_w,
            down_h,
            is_light,
            render_tier: render_tier.as_u8(),
            surface_style: self.surface_style.as_u8(),
            sb_base_alpha_bits: f32_key(sb_base_alpha),
            frosted_res_bits: f32_key(self.frosted_glass_resolution_clamped()),
            frosted_tint_bits: [
                f32_key(frosted_tint.r),
                f32_key(frosted_tint.g),
                f32_key(frosted_tint.b),
                f32_key(frosted_tint.a),
            ],
        });
        let baked_cache_hit = desired_cache_key.is_some()
            && self.sidebar_reflect_baked_key == desired_cache_key
            && self.sidebar_reflect_baked_bmp.is_some()
            && self.sidebar_reflect_baked_w == down_w
            && self.sidebar_reflect_baked_h == down_h;

        let mut reflection_ready = baked_cache_hit;
        if baked_cache_hit {
            self.bump_stat(|st| st.sidebar_reflect_cache_hits += 1);
        } else {
            let active_tgt_opt = self.active_draw_target().cloned();
            if cap_w >= 4
                && cap_h >= 4
                && self.sidebar_reflect_blur_effect.is_some()
                && (self.liquid_glass_gpu.is_some() || self.sidebar_reflect_mask_brush.is_some())
            {
                if let Some(active_tgt) = active_tgt_opt {
                    self.ensure_sidebar_cap_bmp(cap_w, cap_h);
                    let use_single_pass_downscale = self.sidebar_reflect_crop_effect.is_some()
                        && self.sidebar_reflect_down_effect.is_some();
                    if !use_single_pass_downscale {
                        self.ensure_sidebar_down_bmp(down_w, down_h);
                    }
                    self.ensure_sidebar_baked_bmp(down_w, down_h);

                    unsafe {
                        if let (Some(cap_bmp), Some(baked_bmp), Some(blur)) = (
                            self.sidebar_reflect_cap_bmp.clone(),
                            self.sidebar_reflect_baked_bmp.clone(),
                            self.sidebar_reflect_blur_effect.clone(),
                        ) {
                            let down_bmp_opt = self.sidebar_reflect_down_bmp.clone();
                            let crop_opt = self.sidebar_reflect_crop_effect.clone();
                            let down_eff_opt = self.sidebar_reflect_down_effect.clone();
                            if cap_w <= self.sidebar_reflect_cap_w
                                && cap_h <= self.sidebar_reflect_cap_h
                                && ((crop_opt.is_some() && down_eff_opt.is_some())
                                    || down_bmp_opt.is_some())
                            {
                                // Commit already-drawn right-hand content before GPU strip copy.
                                self.flush_dc();
                                let src_u = D2D_RECT_U {
                                    left: src_x_px,
                                    top: src_y_px,
                                    right: src_r_px,
                                    bottom: src_b_px,
                                };
                                let dst_pt = D2D_POINT_2U { x: 0, y: 0 };
                                if cap_bmp
                                    .CopyFromBitmap(Some(&dst_pt), &active_tgt, Some(&src_u))
                                    .is_ok()
                                {
                                    blur.SetInput(0, None::<&ID2D1Image>, true);
                                    if let Some(ref vib) = self.sidebar_reflect_vibrancy_effect {
                                        vib.SetInput(0, None::<&ID2D1Image>, true);
                                    }
                                    let mut saved_xf = Matrix3x2::identity();
                                    self.dc.GetTransform(&mut saved_xf);
                                    self.suspend_dirty_clip();

                                    let down_rc = D2D_RECT_F {
                                        left: 0.0,
                                        top: 0.0,
                                        right: down_w as f32,
                                        bottom: down_h as f32,
                                    };
                                    // Single-pass FP16 GPU effect chain `cap_bmp -> Crop ->
                                    // 2DAffineTransform(downscale) -> GaussianBlur -> ColorMatrix
                                    // -> baked_bmp` (unmasked; full-res smooth mask + TPDF dither
                                    // are applied in FP32 by `HLSL_PS_SIDEBAR_COMPOSITE`).
                                    if let (Some(ref crop), Some(ref down_eff)) =
                                        (&crop_opt, &down_eff_opt)
                                    {
                                        crop.SetInput(0, &cap_bmp, true);
                                        let cb = vec4_bytes([0.0, 0.0, cap_w as f32, cap_h as f32]);
                                        let _ = crop.SetValue(
                                            D2D1_CROP_PROP_RECT.0 as u32,
                                            D2D1_PROPERTY_TYPE_VECTOR4,
                                            &cb,
                                        );
                                        let down_xf = mat3x2_bytes(Matrix3x2 {
                                            M11: (down_w as f32) / (cap_w.max(1) as f32),
                                            M12: 0.0,
                                            M21: 0.0,
                                            M22: (down_h as f32) / (cap_h.max(1) as f32),
                                            M31: 0.0,
                                            M32: 0.0,
                                        });
                                        if let Ok(cropped) = crop.GetOutput() {
                                            down_eff.SetInput(0, &cropped, true);
                                        } else {
                                            down_eff.SetInput(0, &cap_bmp, true);
                                        }
                                        let _ = down_eff.SetValue(
                                            D2D1_2DAFFINETRANSFORM_PROP_TRANSFORM_MATRIX.0 as u32,
                                            D2D1_PROPERTY_TYPE_MATRIX_3X2,
                                            &down_xf,
                                        );
                                        if let Ok(down_out) = down_eff.GetOutput() {
                                            blur.SetInput(0, &down_out, true);
                                        } else if let Some(ref dbmp) = down_bmp_opt {
                                            blur.SetInput(0, dbmp, true);
                                        }
                                    } else if let Some(ref down_bmp) = down_bmp_opt {
                                        self.dc.SetTarget(down_bmp);
                                        self.dc.SetDpi(96.0, 96.0);
                                        self.dc.SetTransform(&Matrix3x2::identity());
                                        let clear_c = to_d2d_color(frosted_tint.with_alpha(1.0));
                                        self.dc.Clear(Some(&clear_c));
                                        let cap_src_rc = D2D_RECT_F {
                                            left: 0.0,
                                            top: 0.0,
                                            right: cap_w as f32,
                                            bottom: cap_h as f32,
                                        };
                                        self.dc.DrawBitmap(
                                            &cap_bmp,
                                            Some(&down_rc),
                                            1.0,
                                            D2D1_INTERPOLATION_MODE_LINEAR,
                                            Some(&cap_src_rc),
                                            None,
                                        );
                                        self.flush_dc();
                                        blur.SetInput(0, down_bmp, true);
                                    }
                                    let border_mode = D2D1_BORDER_MODE_HARD.0 as u32;
                                    let _ = blur.SetValue(
                                        D2D1_GAUSSIANBLUR_PROP_STANDARD_DEVIATION.0 as u32,
                                        D2D1_PROPERTY_TYPE_FLOAT,
                                        &sigma_down.to_le_bytes(),
                                    );
                                    let _ = blur.SetValue(
                                        D2D1_GAUSSIANBLUR_PROP_OPTIMIZATION.0 as u32,
                                        D2D1_PROPERTY_TYPE_UINT32,
                                        &blur_opt.to_le_bytes(),
                                    );
                                    let _ = blur.SetValue(
                                        D2D1_GAUSSIANBLUR_PROP_BORDER_MODE.0 as u32,
                                        D2D1_PROPERTY_TYPE_UINT32,
                                        &border_mode.to_le_bytes(),
                                    );
                                    let reflect_img: Option<ID2D1Image> =
                                        if let Ok(blur_out) = blur.GetOutput() {
                                            if let Some(ref vib) =
                                                self.sidebar_reflect_vibrancy_effect
                                            {
                                                let (sat, contrast) =
                                                    if is_light { (1.26, 1.00) } else { (1.38, 1.06) };
                                                let vmat = mat5x4_bytes(
                                                    Self::build_glass_vibrancy_matrix(
                                                        sat, contrast, 0.0,
                                                    ),
                                                );
                                                vib.SetInput(0, &blur_out, true);
                                                let _ = vib.SetValue(
                                                    D2D1_COLORMATRIX_PROP_COLOR_MATRIX.0 as u32,
                                                    D2D1_PROPERTY_TYPE_BLOB,
                                                    &vmat,
                                                );
                                                vib.GetOutput().ok().or(Some(blur_out))
                                            } else {
                                                Some(blur_out)
                                            }
                                        } else {
                                            None
                                        };

                                    if let Some(reflect_img) = reflect_img {
                                        self.dc.SetTarget(&baked_bmp);
                                        self.dc.SetDpi(96.0, 96.0);
                                        self.dc.SetTransform(&Matrix3x2::identity());
                                        let clear_zero = D2D1_COLOR_F {
                                            r: 0.0,
                                            g: 0.0,
                                            b: 0.0,
                                            a: 0.0,
                                        };
                                        self.dc.Clear(Some(&clear_zero));
                                        self.dc.DrawImage(
                                            &reflect_img,
                                            Some(&pt2(0.0, 0.0)),
                                            Some(&down_rc),
                                            D2D1_INTERPOLATION_MODE_LINEAR,
                                            D2D1_COMPOSITE_MODE_SOURCE_OVER,
                                        );
                                        self.flush_dc();
                                        self.sidebar_reflect_baked_gen =
                                            self.sidebar_reflect_baked_gen.wrapping_add(1).max(1);
                                        self.sidebar_reflect_baked_key = desired_cache_key;
                                        self.bump_stat(|st| st.sidebar_reflect_captures += 1);
                                        reflection_ready = true;
                                    }

                                    self.dc.SetTarget(&active_tgt);
                                    let main_dpi = 96.0 * s;
                                    self.dc.SetDpi(main_dpi, main_dpi);
                                    self.dc.SetTransform(&saved_xf);
                                    self.resume_dirty_clip();
                                }
                            }
                        }
                    }
                }
            }
        }

        // 2-4. Single-pass 32-bit float HLSL + zero-mean IGN TPDF spatial-dithered sidebar
        //      composite: base gradient (when `!preserve_underlay`) + mirrored & smoothly masked
        //      FP16 reflection + top diffusion glaze. Cached in `LiquidGlassGpu` so repeated
        //      frames execute a single `DrawBitmap` with 0 D3D11 work!
        let refl_draw_op = if frosted_sb_active {
            (1.22 - 0.65 * sb_base_alpha).clamp(0.40, 1.0)
        } else {
            1.0
        };
        let glaze_col = if frosted_sb_active {
            frosted_tint.with_alpha(if is_light {
                (0.24 * sb_base_alpha).clamp(0.05, 0.30)
            } else {
                (0.30 * sb_base_alpha).clamp(0.06, 0.36)
            })
        } else if is_light {
            frosted_tint.with_alpha(0.14)
        } else {
            frosted_tint.with_alpha(0.18)
        };

        let dw_f = down_w.max(1) as f32;
        let dh_f = down_h.max(1) as f32;
        let u0 = (dw_f * 0.20).min(dw_f - 1.5).max(0.5);
        let u1 = (dw_f - 0.5).max(u0 + 0.5).min(dw_f);
        let v0 = 0.5f32.min(dh_f * 0.1);
        let v1 = (dh_f - 0.5).max(v0 + 0.5).min(dh_f);
        let crop_uv = [u0 / dw_f, v0 / dh_f, u1 / dw_f, v1 / dh_f];

        let w_px = (sb_rect.w * s).ceil().clamp(2.0, 4096.0) as u32;
        let h_px = (sb_rect.h * s).ceil().clamp(2.0, 4096.0) as u32;
        let refl_bmp_for_gpu = if reflection_ready {
            self.sidebar_reflect_baked_bmp.clone()
        } else {
            None
        };
        let comp_params = SidebarCompositeParams {
            width_px: w_px,
            height_px: h_px,
            mode: 0,
            reflect_gen: if refl_bmp_for_gpu.is_some() {
                self.sidebar_reflect_baked_gen
            } else {
                0
            },
            base_top,
            base_bot,
            top_sheen_h_px: 96.0 * s,
            top_sheen_alpha: top_sheen_a,
            sb_base_alpha,
            peak_alpha,
            refl_draw_op,
            glaze_col,
            dither_amp_lsb: 1.25,
            preserve_underlay,
            is_mirror: true,
            crop_uv,
        };
        let alloc_gen = self.sidebar_reflect_baked_alloc_gen;
        let drew_composite = self.draw_dithered_sidebar_composite_to_rect(
            sb_rect,
            rad,
            &comp_params,
            refl_bmp_for_gpu.as_ref(),
            alloc_gen,
        );

        if !drew_composite {
            if !preserve_underlay {
                self.fill_linear_gradient_rect(
                    sb_rect,
                    rad,
                    sb_rect.x,
                    sb_rect.y,
                    sb_rect.x,
                    sb_rect.bottom(),
                    base_top.with_alpha(sb_base_alpha),
                    base_bot.with_alpha(sb_base_alpha),
                );
            }
            if reflection_ready {
                if let (Some(baked_bmp), Some(mask_brush)) = (
                    self.sidebar_reflect_baked_bmp.clone(),
                    self.sidebar_reflect_mask_brush.clone(),
                ) {
                    let geo_mask = if rad > 0.25 {
                        self.get_or_create_unit_squircle_geometry(sb_rect.w, sb_rect.h, rad)
                            .and_then(|(g, qw, qh)| {
                                Some((
                                    g.cast::<ID2D1Geometry>().ok()?,
                                    squircle::unit_squircle_to_rect_matrix(sb_rect, qw, qh),
                                ))
                            })
                    } else {
                        None
                    };
                    if rad <= 0.25 || geo_mask.is_some() {
                        unsafe {
                            let dst_rc = to_d2d_rect(sb_rect);
                            mask_brush.SetStartPoint(pt2(sb_rect.x, sb_rect.y));
                            mask_brush.SetEndPoint(pt2(sb_rect.right(), sb_rect.y));
                            mask_brush.SetOpacity(1.0);
                            let (gmask, mxf) = match geo_mask {
                                Some((g, m)) => (Some(g), m),
                                None => (None, Matrix3x2::identity()),
                            };
                            let layer_params = D2D1_LAYER_PARAMETERS1 {
                                contentBounds: dst_rc,
                                geometricMask: std::mem::ManuallyDrop::new(gmask),
                                maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                                maskTransform: mxf,
                                opacity: (peak_alpha * refl_draw_op).clamp(0.0, 1.0),
                                opacityBrush: std::mem::ManuallyDrop::new(Some(
                                    mask_brush.cast().unwrap(),
                                )),
                                layerOptions: D2D1_LAYER_OPTIONS1_NONE,
                            };
                            self.dc.PushLayer(&layer_params, None);
                            let mut saved_xf = Matrix3x2::identity();
                            self.dc.GetTransform(&mut saved_xf);
                            let mx = sb_rect.x + sb_rect.right();
                            let mirror_xf = Matrix3x2 {
                                M11: -saved_xf.M11,
                                M12: -saved_xf.M12,
                                M21: saved_xf.M21,
                                M22: saved_xf.M22,
                                M31: mx * saved_xf.M11 + saved_xf.M31,
                                M32: mx * saved_xf.M12 + saved_xf.M32,
                            };
                            self.dc.SetTransform(&mirror_xf);
                            let src_rc = D2D_RECT_F {
                                left: u0,
                                top: v0,
                                right: u1,
                                bottom: v1,
                            };
                            // Use LINEAR (never HIGH_QUALITY_CUBIC) on the fallback path to avoid
                            // cubic ringing overshoot on quantized 8-bit targets and keep the
                            // heavily Gaussian-blurred FP16 field smooth.
                            self.dc.DrawBitmap(
                                &baked_bmp,
                                Some(&dst_rc),
                                1.0,
                                D2D1_INTERPOLATION_MODE_LINEAR,
                                Some(&src_rc),
                                None,
                            );
                            self.dc.SetTransform(&saved_xf);
                            self.dc.PopLayer();
                            let _ = std::mem::ManuallyDrop::into_inner(layer_params.geometricMask);
                            let _ = std::mem::ManuallyDrop::into_inner(layer_params.opacityBrush);
                        }
                    }
                }
            }
            if rad > 0.25 {
                self.fill_rounded_rect(sb_rect, rad, glaze_col);
            } else {
                self.fill_rect(sb_rect, glaze_col);
            }
        }

        if rad > 0.25 {
            let card_rim = if is_light {
                Color::rgba(0, 0, 0, 0.10)
            } else {
                Color::rgba(255, 255, 255, 0.16)
            };
            self.stroke_rounded_rect(sb_rect, rad, card_rim, 1.0);
        } else {
            if is_light {
                // Subtle frosted inner highlight + crisp hairline separator
                self.draw_line(
                    sb_rect.right() - 1.5,
                    sb_rect.y,
                    sb_rect.right() - 1.5,
                    sb_rect.bottom(),
                    Color::rgba(255, 255, 255, 0.42),
                    1.0,
                );
            }
            self.draw_line(
                sb_rect.right() - 0.5,
                sb_rect.y,
                sb_rect.right() - 0.5,
                sb_rect.bottom(),
                hairline_col,
                1.0,
            );
        }
    }

    /// Renders a translucent frosted-glass sidebar overlay directly on top of an already-drawn
    /// full-window custom background (`0..win_w × 0..win_h`).
    ///
    /// - For `CustomMedia` with Liquid Glass enabled (`!reduce_transparency && allow_live_blur`),
    ///   samples and GPU-blurs the exact background pixels underneath `sb_rect` (reusing the
    ///   existing downsampled sidebar GPU targets with zero new allocations) so the custom
    ///   background flows continuously behind the sidebar with frosted vibrancy and WCAG AA contrast.
    /// - For `SolidColor` or during mid-slide opacity layers, composites a calibrated translucent
    ///   frost veil + crisp right-edge hairline so toggling/resizing the sidebar never shifts or
    ///   re-crops the custom background.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_frosted_custom_bg_sidebar(
        &mut self,
        sb_rect: RectF,
        is_light: bool,
        frosted_tint: Color,
        reduce_transparency: bool,
        render_tier: VisualRenderTier,
        is_solid_custom_bg: bool,
        allow_live_blur: bool,
    ) {
        if !sb_rect.w.is_finite()
            || !sb_rect.h.is_finite()
            || sb_rect.w <= 1.0
            || sb_rect.h <= 1.0
            || sb_rect.right() <= 0.5
        {
            return;
        }
        let win_w = self.logical_width();
        let win_h = self.logical_height();
        let vx0 = sb_rect.x.clamp(0.0, win_w);
        let vy0 = sb_rect.y.clamp(0.0, win_h);
        let vx1 = sb_rect.right().clamp(0.0, win_w);
        let vy1 = sb_rect.bottom().clamp(0.0, win_h);
        if vx1 - vx0 <= 1.0 || vy1 - vy0 <= 1.0 {
            return;
        }
        let vis_rect = RectF::new(vx0, vy0, vx1 - vx0, vy1 - vy0);
        let s = self.dpi_scale.max(1.0);

        let sb_l_px = (vis_rect.x * s).floor() as i32;
        let sb_t_px = (vis_rect.y * s).floor() as i32;
        let sb_r_px = (vis_rect.right() * s).ceil() as i32;
        let sb_b_px = (vis_rect.bottom() * s).ceil() as i32;
        let clipped_out = {
            let ds = self.dirty_state.borrow();
            ds.active_dirty_clip_pushed
                && ds.active_dirty_clip_px.is_some_and(|c| {
                    c.right <= sb_l_px
                        || c.left >= sb_r_px
                        || c.bottom <= sb_t_px
                        || c.top >= sb_b_px
                })
        };
        if clipped_out {
            return;
        }

        let hairline_col = if is_light {
            Color::rgba(0, 0, 0, 0.09)
        } else {
            Color::rgba(255, 255, 255, 0.14)
        };

        if reduce_transparency {
            let scrim = if is_solid_custom_bg {
                frosted_tint.with_alpha(if is_light { 0.72 } else { 0.76 })
            } else if is_light {
                Color::rgba(244, 246, 250, 0.84)
            } else {
                Color::rgba(20, 20, 26, 0.84)
            };
            self.fill_rect(vis_rect, scrim);
            self.draw_line(
                sb_rect.right() - 0.5,
                vis_rect.y,
                sb_rect.right() - 0.5,
                vis_rect.bottom(),
                hairline_col,
                1.0,
            );
            return;
        }

        let mut drew_live_blur = false;
        if !is_solid_custom_bg
            && allow_live_blur
            && self.glass_refraction_blend > 0.05
            && self.sidebar_reflect_blur_effect.is_some()
        {
            let src_x_px = (sb_l_px.max(0) as u32).min(self.width_px);
            let src_y_px = (sb_t_px.max(0) as u32).min(self.height_px);
            let src_r_px = (sb_r_px.max(0) as u32).clamp(src_x_px, self.width_px);
            let src_b_px = (sb_b_px.max(0) as u32).clamp(src_y_px, self.height_px);
            let cap_w = src_r_px.saturating_sub(src_x_px);
            let cap_h = src_b_px.saturating_sub(src_y_px);
            if cap_w >= 4 && cap_h >= 4 {
                if let Some(active_tgt) = self.active_draw_target().cloned() {
                    let (raw_down_div, raw_sigma_down, _) =
                        self.sidebar_blur_params(render_tier, s);
                    let (max_down_w, max_down_h) =
                        if self.surface_style == UiSurfaceStyle::FrostedGlass {
                            (512.0, 1024.0)
                        } else {
                            (256.0, 512.0)
                        };
                    let (down_w, down_h, sigma_down) = Self::resolve_sidebar_downscale(
                        cap_w,
                        cap_h,
                        raw_down_div,
                        raw_sigma_down,
                        max_down_w,
                        max_down_h,
                    );
                    let blur_opt = D2D1_GAUSSIANBLUR_OPTIMIZATION_BALANCED.0 as u32;
                    self.ensure_sidebar_cap_bmp(cap_w, cap_h);
                    self.ensure_sidebar_down_bmp(down_w, down_h);
                    self.ensure_sidebar_baked_bmp(down_w, down_h);

                    unsafe {
                        if let (
                            Some(cap_bmp),
                            Some(down_bmp),
                            Some(baked_bmp),
                            Some(blur),
                        ) = (
                            self.sidebar_reflect_cap_bmp.clone(),
                            self.sidebar_reflect_down_bmp.clone(),
                            self.sidebar_reflect_baked_bmp.clone(),
                            self.sidebar_reflect_blur_effect.clone(),
                        ) {
                            if cap_w <= self.sidebar_reflect_cap_w
                                && cap_h <= self.sidebar_reflect_cap_h
                            {
                                self.flush_dc();
                                let src_u = D2D_RECT_U {
                                    left: src_x_px,
                                    top: src_y_px,
                                    right: src_r_px,
                                    bottom: src_b_px,
                                };
                                let dst_pt = D2D_POINT_2U { x: 0, y: 0 };
                                if cap_bmp
                                    .CopyFromBitmap(Some(&dst_pt), &active_tgt, Some(&src_u))
                                    .is_ok()
                                {
                                    blur.SetInput(0, None::<&ID2D1Image>, true);
                                    if let Some(ref vib) = self.sidebar_reflect_vibrancy_effect {
                                        vib.SetInput(0, None::<&ID2D1Image>, true);
                                    }
                                    let mut saved_xf = Matrix3x2::identity();
                                    self.dc.GetTransform(&mut saved_xf);
                                    self.suspend_dirty_clip();

                                    self.dc.SetTarget(&down_bmp);
                                    self.dc.SetDpi(96.0, 96.0);
                                    self.dc.SetTransform(&Matrix3x2::identity());
                                    let down_rc = D2D_RECT_F {
                                        left: 0.0,
                                        top: 0.0,
                                        right: down_w as f32,
                                        bottom: down_h as f32,
                                    };
                                    let cap_src_rc = D2D_RECT_F {
                                        left: 0.0,
                                        top: 0.0,
                                        right: cap_w as f32,
                                        bottom: cap_h as f32,
                                    };
                                    self.dc.DrawBitmap(
                                        &cap_bmp,
                                        Some(&down_rc),
                                        1.0,
                                        D2D1_INTERPOLATION_MODE_MULTI_SAMPLE_LINEAR,
                                        Some(&cap_src_rc),
                                        None,
                                    );
                                    self.flush_dc();

                                    blur.SetInput(0, &down_bmp, true);
                                    let frost_sigma = (sigma_down * 0.72).clamp(2.5, 28.0);
                                    let border_mode = D2D1_BORDER_MODE_HARD.0 as u32;
                                    let _ = blur.SetValue(
                                        D2D1_GAUSSIANBLUR_PROP_STANDARD_DEVIATION.0 as u32,
                                        D2D1_PROPERTY_TYPE_FLOAT,
                                        &frost_sigma.to_le_bytes(),
                                    );
                                    let _ = blur.SetValue(
                                        D2D1_GAUSSIANBLUR_PROP_OPTIMIZATION.0 as u32,
                                        D2D1_PROPERTY_TYPE_UINT32,
                                        &blur_opt.to_le_bytes(),
                                    );
                                    let _ = blur.SetValue(
                                        D2D1_GAUSSIANBLUR_PROP_BORDER_MODE.0 as u32,
                                        D2D1_PROPERTY_TYPE_UINT32,
                                        &border_mode.to_le_bytes(),
                                    );
                                    let frost_img: Option<ID2D1Image> =
                                        if let Ok(blur_out) = blur.GetOutput() {
                                            if let Some(ref vib) =
                                                self.sidebar_reflect_vibrancy_effect
                                            {
                                                let (sat, contrast) = if is_light {
                                                    (1.14, 1.00)
                                                } else {
                                                    (1.20, 1.03)
                                                };
                                                let vmat = mat5x4_bytes(
                                                    Self::build_glass_vibrancy_matrix(
                                                        sat, contrast, 0.0,
                                                    ),
                                                );
                                                vib.SetInput(0, &blur_out, true);
                                                let _ = vib.SetValue(
                                                    D2D1_COLORMATRIX_PROP_COLOR_MATRIX.0 as u32,
                                                    D2D1_PROPERTY_TYPE_BLOB,
                                                    &vmat,
                                                );
                                                vib.GetOutput().ok().or(Some(blur_out))
                                            } else {
                                                Some(blur_out)
                                            }
                                        } else {
                                            None
                                        };

                                    if let Some(frost_img) = frost_img {
                                        self.dc.SetTarget(&baked_bmp);
                                        self.dc.SetDpi(96.0, 96.0);
                                        self.dc.SetTransform(&Matrix3x2::identity());
                                        let clear_zero = D2D1_COLOR_F {
                                            r: 0.0,
                                            g: 0.0,
                                            b: 0.0,
                                            a: 0.0,
                                        };
                                        self.dc.Clear(Some(&clear_zero));
                                        self.dc.DrawImage(
                                            &frost_img,
                                            Some(&pt2(0.0, 0.0)),
                                            Some(&down_rc),
                                            D2D1_INTERPOLATION_MODE_LINEAR,
                                            D2D1_COMPOSITE_MODE_SOURCE_OVER,
                                        );
                                        self.flush_dc();
                                        self.sidebar_reflect_baked_gen =
                                            self.sidebar_reflect_baked_gen.wrapping_add(1).max(1);
                                        self.sidebar_reflect_baked_key = None;
                                        drew_live_blur = true;
                                    }

                                    self.dc.SetTarget(&active_tgt);
                                    let main_dpi = 96.0 * s;
                                    self.dc.SetDpi(main_dpi, main_dpi);
                                    self.dc.SetTransform(&saved_xf);
                                    self.resume_dirty_clip();
                                }
                            }
                        }
                    }
                }
            }
        }

        // Translucent frosted glass diffusion veil preserving WCAG AA contrast while letting
        // the full-window custom background flow seamlessly underneath the sidebar.
        let (veil_top, veil_bot) = if self.surface_style == UiSurfaceStyle::FrostedGlass {
            let op = self.frosted_fill_alpha(1.0, 0.0);
            let (ta, ba) = if is_solid_custom_bg {
                ((op * 0.72).clamp(0.12, 0.94), (op * 0.84).clamp(0.14, 0.96))
            } else if drew_live_blur {
                ((op * 0.92).clamp(0.14, 0.95), (op * 1.04).clamp(0.16, 0.97))
            } else {
                ((op * 0.98).clamp(0.15, 0.96), (op * 1.08).clamp(0.18, 0.97))
            };
            if is_light {
                (
                    Color::rgba(248, 250, 253, ta),
                    Color::rgba(238, 242, 248, ba),
                )
            } else {
                (
                    Color::rgba(16, 17, 23, ta),
                    Color::rgba(11, 12, 17, ba),
                )
            }
        } else if is_solid_custom_bg {
            if is_light {
                (
                    Color::rgba(255, 255, 255, 0.42),
                    Color::rgba(238, 242, 248, 0.50),
                )
            } else {
                (
                    Color::rgba(16, 17, 23, 0.34),
                    Color::rgba(9, 10, 14, 0.44),
                )
            }
        } else if drew_live_blur {
            if is_light {
                (
                    Color::rgba(248, 250, 253, 0.58),
                    Color::rgba(238, 242, 248, 0.66),
                )
            } else {
                (
                    Color::rgba(16, 17, 23, 0.52),
                    Color::rgba(11, 12, 17, 0.60),
                )
            }
        } else if is_light {
            (
                Color::rgba(246, 248, 252, 0.64),
                Color::rgba(238, 242, 248, 0.70),
            )
        } else {
            (
                Color::rgba(16, 17, 23, 0.58),
                Color::rgba(11, 12, 17, 0.66),
            )
        };
        let veil_top = match self.glass_tuning.user_tint {
            Some(t) => t.glaze_color(veil_top),
            None => veil_top,
        };
        let veil_bot = match self.glass_tuning.user_tint {
            Some(t) => t.glaze_color(veil_bot),
            None => veil_bot,
        };
        let sheen_h = 88.0f32.min(vis_rect.h);
        let sheen_a = if sheen_h > 4.0 {
            if is_light { 0.14 } else { 0.045 }
        } else {
            0.0
        };
        let w_px = (vis_rect.w * s).ceil().clamp(2.0, 4096.0) as u32;
        let h_px = (vis_rect.h * s).ceil().clamp(2.0, 4096.0) as u32;
        let blur_bmp_for_gpu = if drew_live_blur {
            self.sidebar_reflect_baked_bmp.clone()
        } else {
            None
        };
        let comp_params = SidebarCompositeParams {
            width_px: w_px,
            height_px: h_px,
            mode: 1,
            reflect_gen: if blur_bmp_for_gpu.is_some() {
                self.sidebar_reflect_baked_gen
            } else {
                0
            },
            base_top: veil_top,
            base_bot: veil_bot,
            top_sheen_h_px: sheen_h * s,
            top_sheen_alpha: sheen_a,
            sb_base_alpha: 1.0,
            peak_alpha: 1.0,
            refl_draw_op: 1.0,
            glaze_col: Color::rgba(0, 0, 0, 0.0),
            dither_amp_lsb: 1.25,
            preserve_underlay: false,
            is_mirror: false,
            crop_uv: [0.0, 0.0, 1.0, 1.0],
        };
        let alloc_gen = self.sidebar_reflect_baked_alloc_gen;
        let drew_composite = self.draw_dithered_sidebar_composite_to_rect(
            vis_rect,
            0.0,
            &comp_params,
            blur_bmp_for_gpu.as_ref(),
            alloc_gen,
        );
        if !drew_composite {
            if let Some(ref baked_bmp) = blur_bmp_for_gpu {
                unsafe {
                    let dst_rc = to_d2d_rect(vis_rect);
                    self.dc.DrawBitmap(
                        baked_bmp,
                        Some(&dst_rc),
                        1.0,
                        D2D1_INTERPOLATION_MODE_LINEAR,
                        None,
                        None,
                    );
                }
            }
            self.fill_linear_gradient_rect(
                vis_rect,
                0.0,
                vis_rect.x,
                vis_rect.y,
                vis_rect.x,
                vis_rect.bottom(),
                veil_top,
                veil_bot,
            );
            // Whisper-soft top glass sheen + crisp right-edge separator
            if sheen_h > 4.0 {
                self.fill_linear_gradient_rect(
                    RectF::new(vis_rect.x, vis_rect.y, vis_rect.w, sheen_h),
                    0.0,
                    vis_rect.x,
                    vis_rect.y,
                    vis_rect.x,
                    vis_rect.y + sheen_h,
                    Color::rgba(255, 255, 255, sheen_a),
                    Color::rgba(255, 255, 255, 0.0),
                );
            }
        }
        if is_light {
            self.draw_line(
                sb_rect.right() - 1.5,
                vis_rect.y,
                sb_rect.right() - 1.5,
                vis_rect.bottom(),
                Color::rgba(255, 255, 255, 0.40),
                1.0,
            );
        }
        self.draw_line(
            sb_rect.right() - 0.5,
            vis_rect.y,
            sb_rect.right() - 0.5,
            vis_rect.bottom(),
            hairline_col,
            1.0,
        );
    }

    /// Derives WCAG-AAA velvet album-detail backdrop colors `(velvet_top, velvet_bot, luminous_glow, sidebar_tint)`
    /// from an album's 4-quadrant palette, calibrated to iPadOS 26 Apple Music (preserves hue,
    /// boosts chromatic saturation `S ∈ [0.52, 0.94]`, clamps base lightness into velvet band
    /// `L ∈ [0.095, 0.165]`, and cleanly handles neutral/monochrome covers).
    pub fn derive_album_backdrop_colors(palette: &[Color; 4]) -> (Color, Color, Color, Color) {
        fn rgb_to_hsl(c: Color) -> (f32, f32, f32) {
            let r = c.r.clamp(0.0, 1.0);
            let g = c.g.clamp(0.0, 1.0);
            let b = c.b.clamp(0.0, 1.0);
            let mx = r.max(g).max(b);
            let mn = r.min(g).min(b);
            let l = (mx + mn) * 0.5;
            let d = mx - mn;
            if d < 1e-4 {
                return (0.0, 0.0, l);
            }
            let s = d / (1.0 - (2.0 * l - 1.0).abs()).max(1e-4);
            let mut h = if (mx - r).abs() < 1e-5 {
                ((g - b) / d) % 6.0
            } else if (mx - g).abs() < 1e-5 {
                (b - r) / d + 2.0
            } else {
                (r - g) / d + 4.0
            };
            h *= 60.0;
            if h < 0.0 {
                h += 360.0;
            }
            (h, s.clamp(0.0, 1.0), l.clamp(0.0, 1.0))
        }

        fn hsl_to_color(h_deg: f32, s: f32, l: f32) -> Color {
            let h = h_deg.rem_euclid(360.0) / 360.0;
            let s = s.clamp(0.0, 1.0);
            let l = l.clamp(0.0, 1.0);
            if s <= 1e-4 {
                return Color { r: l, g: l, b: l, a: 1.0 };
            }
            let q = if l < 0.5 { l * (1.0 + s) } else { l + s - l * s };
            let p = 2.0 * l - q;
            let chan = |mut t: f32| -> f32 {
                if t < 0.0 { t += 1.0; }
                if t > 1.0 { t -= 1.0; }
                if t < 1.0 / 6.0 {
                    p + (q - p) * 6.0 * t
                } else if t < 0.5 {
                    q
                } else if t < 2.0 / 3.0 {
                    p + (q - p) * (2.0 / 3.0 - t) * 6.0
                } else {
                    p
                }
            };
            Color {
                r: chan(h + 1.0 / 3.0).clamp(0.0, 1.0),
                g: chan(h).clamp(0.0, 1.0),
                b: chan(h - 1.0 / 3.0).clamp(0.0, 1.0),
                a: 1.0,
            }
        }

        let mut best_idx = 0usize;
        let mut best_score = -1.0f32;
        let mut hsls = [(0.0f32, 0.0f32, 0.0f32); 4];
        for (i, &c) in palette.iter().enumerate() {
            let (h, s, l) = rgb_to_hsl(c);
            hsls[i] = (h, s, l);
            let score = s * (1.0 - (l - 0.48).abs() * 0.55);
            if score > best_score {
                best_score = score;
                best_idx = i;
            }
        }
        let (h0, s0, l0) = hsls[best_idx];
        if s0 < 0.08 {
            // Neutral monochrome album cover (matches Top 25 Shanghai `#3D3A3D -> #292629`)
            return (
                Color::rgb(52, 49, 54),
                Color::rgb(30, 28, 33),
                Color::rgb(74, 70, 78),
                Color::rgb(38, 40, 46),
            );
        }

        // Secondary distinct hue for rich lower/accent glow
        let mut sec_idx = (best_idx + 1) % 4;
        let mut sec_score = -1.0f32;
        for (i, &(h, s, l)) in hsls.iter().enumerate() {
            if i == best_idx {
                continue;
            }
            let h_diff = ((h - h0 + 540.0) % 360.0 - 180.0).abs() / 180.0;
            let sc = s * (0.65 + 0.35 * h_diff) * (1.0 - (l - 0.5).abs() * 0.4);
            if sc > sec_score {
                sec_score = sc;
                sec_idx = i;
            }
        }
        let (h1, s1, _) = hsls[sec_idx];

        let s_velvet = (s0 * 1.25).clamp(0.52, 0.94);
        let l_top = (0.095 + l0 * 0.095).clamp(0.105, 0.165);
        let l_bot = (l_top * 0.72).clamp(0.072, 0.125);
        let s_glow = if s1 >= 0.12 {
            (s1 * 1.15).clamp(0.48, 0.92)
        } else {
            (s_velvet * 0.90).clamp(0.45, 0.88)
        };
        let h_glow = if s1 >= 0.12 { h1 } else { h0 };
        let l_glow = (l_top + 0.090).clamp(0.185, 0.275);
        let l_sb = (l_top + 0.028).clamp(0.115, 0.195);
        let s_sb = (s_velvet * 0.78).clamp(0.36, 0.82);

        (
            hsl_to_color(h0, s_velvet, l_top),
            hsl_to_color(h0, s_velvet * 0.90, l_bot),
            hsl_to_color(h_glow, s_glow, l_glow),
            hsl_to_color(h0, s_sb, l_sb),
        )
    }

    /// Computes the exact expanding rounded-rectangle sheet geometry `(sheet_rect, corner_radius_dip)`
    /// shared by `draw_album_expand_color_backdrop` and `ContainerDetail` content clipping so the
    /// detail content and expanding album-color sheet ALWAYS stay 100% pixel-aligned.
    pub fn compute_album_expand_sheet_rect(
        area: RectF,
        origin_rect: RectF,
        expand_t: f32,
    ) -> (RectF, f32) {
        let t = if expand_t.is_finite() {
            expand_t.clamp(0.0, 1.0)
        } else {
            1.0
        };
        let sx0 = origin_rect.x + (area.x - origin_rect.x) * t;
        let sy0 = origin_rect.y + (area.y - origin_rect.y) * t;
        let sw = (origin_rect.w + (area.w - origin_rect.w) * t).max(8.0);
        let sh = (origin_rect.h + (area.h - origin_rect.h) * t).max(8.0);
        let r_dip = if t < 0.25 {
            14.0 + 12.0 * (t / 0.25)
        } else {
            let u = ((t - 0.72) / 0.26).clamp(0.0, 1.0);
            let smooth = u * u * (3.0 - 2.0 * u);
            26.0 * (1.0 - smooth)
        };
        (RectF::new(sx0, sy0, sw, sh), r_dip)
    }

    /// Renders a zero-banding GPU-dithered expanding album-color velvet backdrop that emerges
    /// from behind `origin_rect` (clicked album cover) and expands smoothly into `area`, matching
    /// iPadOS 26 Apple Music's Zoom Transition (rounded sheet `r: 14 -> 26 -> 0 DIP`, velvet base
    /// `L ∈ [0.095, 0.165]`, luminous cover/header radial glow, zero 8-bit banding!).
    pub fn draw_album_expand_color_backdrop(
        &mut self,
        area: RectF,
        origin_rect: RectF,
        expand_t: f32,
        palette: [Color; 4],
        alpha: f32,
    ) {
        if area.w <= 1.0 || area.h <= 1.0 || !expand_t.is_finite() || !alpha.is_finite() {
            return;
        }
        let t = expand_t.clamp(0.0, 1.0);
        let sm_alpha = {
            let u = (t / 0.26).clamp(0.0, 1.0);
            u * u * (3.0 - 2.0 * u)
        };
        let eff_alpha = (alpha.clamp(0.0, 1.0) * sm_alpha).clamp(0.0, 1.0);
        if eff_alpha <= 0.002 || t <= 0.002 {
            return;
        }

        let (sheet, r_dip) = Self::compute_album_expand_sheet_rect(area, origin_rect, t);

        let (velvet_top, velvet_bot, lum_glow, _) = Self::derive_album_backdrop_colors(&palette);
        let (base_top, base_bot, orb0, orb1, orb2, sheen_a) = if self.light_mode {
            // Apple Music Light Mode: crisp airy pastel wash tinted gently by album hue
            // so `#1D1D1F` ink keeps >= 11:1 contrast across the entire Detail & Sidebar canvas.
            let white = Color::rgb(255, 255, 255);
            let soft_top = white.lerp(palette[0], 0.14).lerp(white, 0.20);
            let soft_bot = Color::rgb(248, 248, 252).lerp(palette[1], 0.06);
            let pastel_0 = white.lerp(palette[0], 0.22).with_alpha(0.38);
            let pastel_1 = white.lerp(palette[1], 0.18).with_alpha(0.26);
            let pastel_2 = white.lerp(palette[2], 0.14).with_alpha(0.18);
            (soft_top, soft_bot, pastel_0, pastel_1, pastel_2, 0.0)
        } else {
            (
                velvet_top,
                velvet_bot,
                lum_glow.with_alpha(0.46),
                lum_glow.lerp(palette[1], 0.28).with_alpha(0.32),
                velvet_top.lerp(palette[2], 0.22).with_alpha(0.22),
                0.028,
            )
        };

        let s = self.dpi_scale.max(1.0);
        let w_px = (area.w * s).ceil().clamp(2.0, 4096.0) as u32;
        let h_px = (area.h * s).ceil().clamp(2.0, 4096.0) as u32;
        let sheet_cx_px = (sheet.center_x() - area.x) * s;
        let sheet_cy_px = (sheet.center_y() - area.y) * s;
        let sheet_hw_px = (sheet.w * 0.5) * s;
        let sheet_hh_px = (sheet.h * 0.5) * s;
        let sheet_max_px = (sheet.w.max(sheet.h)) * s;

        let params = DitherAmbientParams {
            width_px: w_px,
            height_px: h_px,
            mode: 1,
            dpr: s,
            base_top,
            base_bot,
            orb_pos_rad: [
                // Primary luminous glow radiating around the hero album cover region
                [
                    sheet_cx_px - sheet_hw_px * 0.36 * t,
                    sheet_cy_px - sheet_hh_px * 0.38 * t,
                    sheet_max_px * 0.64,
                    sheet_max_px * 0.58,
                ],
                // Secondary warm/accent lower bloom (matches iPadOS C-Pop `#81173D` lower depth)
                [
                    sheet_cx_px + sheet_hw_px * 0.28 * t,
                    sheet_cy_px + sheet_hh_px * 0.52 * t,
                    sheet_max_px * 0.68,
                    sheet_max_px * 0.56,
                ],
                // Subtle upper-right harmonic counterbalance
                [
                    sheet_cx_px + sheet_hw_px * 0.62 * t,
                    sheet_cy_px - sheet_hh_px * 0.44 * t,
                    sheet_max_px * 0.52,
                    sheet_max_px * 0.48,
                ],
                [0.0; 4],
            ],
            orb_col: [orb0, orb1, orb2, Color::rgba(0, 0, 0, 0.0)],
            top_sheen_h_px: 120.0 * s,
            top_sheen_alpha: sheen_a,
            dither_amp_lsb: 1.25,
            global_alpha: eff_alpha,
            origin_geom_px: [sheet_cx_px, sheet_cy_px, sheet_hw_px, sheet_hh_px],
            expand_params: [
                t,
                r_dip * s,
                if self.surface_style == UiSurfaceStyle::FrostedGlass {
                    1.0
                } else {
                    0.0
                },
                0.0,
            ],
        };

        if self.draw_dithered_surface_to_rect(DitherSurfaceSlot::AmbientExpand, area, params) {
            return;
        }
        // Graceful D2D fallback
        self.fill_linear_gradient_rect(
            sheet,
            r_dip,
            sheet.x,
            sheet.y,
            sheet.x,
            sheet.bottom(),
            base_top.with_alpha(eff_alpha),
            base_bot.with_alpha(eff_alpha),
        );
    }

    /// Renders an airy, exact rounded-rectangle SDF elevation shadow via HLSL + IGN TPDF dither
    /// (zero oversized circular black halo, zero 8-bit banding!). Calibrated to iPadOS 26 Lyrics
    /// cover shadow profile (`peak ~10%` below cover bottom, `0%` above top edge, `0%` by 22 DIP).
    pub fn draw_soft_cover_shadow(
        &mut self,
        cover_rect: RectF,
        corner_radius: f32,
        offset_y_dip: f32,
        spread_dip: f32,
        alpha: f32,
    ) {
        if self.surface_style == UiSurfaceStyle::FrostedGlass {
            return;
        }
        if cover_rect.w <= 2.0 || cover_rect.h <= 2.0 || alpha <= 0.002 {
            return;
        }
        let spread = spread_dip.clamp(4.0, 32.0);
        let off_y = offset_y_dip.clamp(0.0, 24.0);
        let pad = (spread * 2.4).ceil().clamp(14.0, 48.0);
        // Slightly inset shadow core horizontally so top edge has ~0% dark halo while bottom lifts softly
        let sh_rect = RectF::new(
            cover_rect.x + 2.0,
            cover_rect.y + off_y,
            (cover_rect.w - 4.0).max(2.0),
            (cover_rect.h - 2.0).max(2.0),
        );
        let dst = RectF::new(
            sh_rect.x - pad,
            sh_rect.y - pad,
            sh_rect.w + pad * 2.0,
            sh_rect.h + pad * 2.0,
        );
        let s = self.dpi_scale.max(1.0);
        let w_px = (dst.w * s).ceil().clamp(4.0, 4096.0) as u32;
        let h_px = (dst.h * s).ceil().clamp(4.0, 4096.0) as u32;

        let eff_alpha = if self.light_mode { alpha * 0.45 } else { alpha };
        let params = DitherAmbientParams {
            width_px: w_px,
            height_px: h_px,
            mode: 2,
            dpr: s,
            base_top: Color::rgba(0, 0, 0, 0.0),
            base_bot: Color::rgba(0, 0, 0, 0.0),
            orb_pos_rad: [[0.0; 4]; 4],
            orb_col: [Color::rgba(0, 0, 0, 0.0); 4],
            top_sheen_h_px: pad * s,
            top_sheen_alpha: 0.0,
            dither_amp_lsb: 1.0,
            global_alpha: eff_alpha.clamp(0.0, 0.45),
            origin_geom_px: [
                (sh_rect.center_x() - dst.x) * s,
                (sh_rect.center_y() - dst.y) * s,
                (sh_rect.w * 0.5) * s,
                (sh_rect.h * 0.5) * s,
            ],
            expand_params: [0.0, corner_radius.max(0.0) * s, spread * s, 0.0],
        };

        if self.draw_dithered_surface_to_rect(DitherSurfaceSlot::CoverShadow, dst, params) {
            return;
        }
        self.fill_radial_glow(
            cover_rect.center_x(),
            cover_rect.center_y() + off_y,
            cover_rect.w * 0.56,
            cover_rect.h * 0.54,
            Color::rgba(0, 0, 0, (eff_alpha * 0.85).clamp(0.0, 0.25)),
            Color::rgba(0, 0, 0, 0.0),
        );
    }
}

#[cfg(test)]
mod sidebar_banding_tests {
    use super::*;
    use windows::core::{w, PCWSTR};
    use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassW, CS_HREDRAW, CS_VREDRAW,
        WNDCLASSW, WS_EX_NOREDIRECTIONBITMAP, WS_POPUP,
    };

    struct BandingMetrics {
        median_std_y: f64,
        median_detrended_std_y: f64,
        max_col_jump: f64,
        mean_luma_left: f64,
        mean_luma_right: f64,
    }

    fn measure_sidebar_banding(
        bgra: &[u8],
        stride_w: u32,
        x_start: u32,
        x_end: u32,
        y_start: u32,
        y_end: u32,
    ) -> BandingMetrics {
        let mut col_means = Vec::with_capacity((x_end - x_start) as usize);
        let mut col_stds = Vec::with_capacity((x_end - x_start) as usize);
        let mut col_detrended_stds = Vec::with_capacity((x_end - x_start) as usize);
        let n = (y_end - y_start) as f64;
        let t_mean = (n - 1.0) * 0.5;
        let t_var: f64 = (0..(y_end - y_start))
            .map(|k| {
                let d = k as f64 - t_mean;
                d * d
            })
            .sum::<f64>()
            .max(1e-9);

        for x in x_start..x_end {
            let mut vals = Vec::with_capacity((y_end - y_start) as usize);
            let mut sum = 0.0f64;
            for y in y_start..y_end {
                let i = ((y * stride_w + x) * 4) as usize;
                let b = bgra[i] as f64;
                let g = bgra[i + 1] as f64;
                let r = bgra[i + 2] as f64;
                let luma = 0.2126 * r + 0.7152 * g + 0.0722 * b;
                vals.push(luma);
                sum += luma;
            }
            let mean = sum / n;
            let var = vals.iter().map(|&v| (v - mean) * (v - mean)).sum::<f64>() / n;
            let cov: f64 = vals
                .iter()
                .enumerate()
                .map(|(k, &v)| (k as f64 - t_mean) * (v - mean))
                .sum();
            let slope = cov / t_var;
            let dvar: f64 = vals
                .iter()
                .enumerate()
                .map(|(k, &v)| {
                    let fit = mean + slope * (k as f64 - t_mean);
                    (v - fit) * (v - fit)
                })
                .sum::<f64>()
                / n;
            col_means.push(mean);
            col_stds.push(var.sqrt());
            col_detrended_stds.push(dvar.sqrt());
        }
        col_stds.sort_by(|a, b| a.total_cmp(b));
        col_detrended_stds.sort_by(|a, b| a.total_cmp(b));
        let mid = col_stds.len() / 2;
        let max_col_jump = col_means
            .windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0.0f64, f64::max);
        BandingMetrics {
            median_std_y: col_stds[mid],
            median_detrended_std_y: col_detrended_stds[mid],
            max_col_jump,
            mean_luma_left: col_means.first().copied().unwrap_or(0.0),
            mean_luma_right: col_means.last().copied().unwrap_or(0.0),
        }
    }

    fn draw_realistic_cards(r: &mut D2DRenderer, is_light: bool) {
        if is_light {
            r.fill_rounded_rect(RectF::new(268.0, 28.0, 260.0, 112.0), 14.0, Color::rgb(138, 92, 198));
            r.fill_rounded_rect(RectF::new(244.0, 170.0, 290.0, 380.0), 14.0, Color::rgb(78, 128, 212));
            r.fill_rounded_rect(RectF::new(268.0, 584.0, 260.0, 196.0), 14.0, Color::rgb(218, 118, 52));
        } else {
            r.fill_rounded_rect(RectF::new(268.0, 28.0, 260.0, 112.0), 14.0, Color::rgb(148, 86, 218));
            r.fill_rounded_rect(RectF::new(244.0, 170.0, 290.0, 380.0), 14.0, Color::rgb(46, 152, 228));
            r.fill_rounded_rect(RectF::new(268.0, 584.0, 260.0, 196.0), 14.0, Color::rgb(232, 132, 54));
        }
    }

    fn blit_boosted_strip(
        dst: &mut [u8],
        dst_w: usize,
        dst_x0: usize,
        src: &[u8],
        src_w: usize,
        strip_w: usize,
        h: usize,
        gain: f32,
    ) {
        let mut sum_r = 0.0f64;
        let mut sum_g = 0.0f64;
        let mut sum_b = 0.0f64;
        let count = ((strip_w - 4) * (h - 200)) as f64;
        for y in 100..(h - 100) {
            for x in 2..(strip_w - 2) {
                let i = (y * src_w + x) * 4;
                sum_b += src[i] as f64;
                sum_g += src[i + 1] as f64;
                sum_r += src[i + 2] as f64;
            }
        }
        let mr = (sum_r / count) as f32;
        let mg = (sum_g / count) as f32;
        let mb = (sum_b / count) as f32;
        for y in 0..h {
            for x in 0..strip_w {
                let si = (y * src_w + x) * 4;
                let di = (y * dst_w + dst_x0 + x) * 4;
                dst[di] = (128.0 + (src[si] as f32 - mb) * gain).clamp(0.0, 255.0).round() as u8;
                dst[di + 1] =
                    (128.0 + (src[si + 1] as f32 - mg) * gain).clamp(0.0, 255.0).round() as u8;
                dst[di + 2] =
                    (128.0 + (src[si + 2] as f32 - mr) * gain).clamp(0.0, 255.0).round() as u8;
                dst[di + 3] = 255;
            }
        }
    }

    #[test]
    fn sidebar_frosted_glass_zero_banding_fp16_and_tpdf_dither_proof() {
        // 1. Verify backward-compatible `sidebar_reflect_tier_params` & isotropic downscale floor
        let (eco_div, eco_sig, _) =
            D2DRenderer::sidebar_reflect_tier_params(VisualRenderTier::Eco, 1.0);
        assert_eq!(eco_div, 8.0);
        let (dw, dh, eff_sig) =
            D2DRenderer::resolve_sidebar_downscale(168, 820, eco_div, eco_sig, 256.0, 512.0);
        assert_eq!(dw, 48, "Eco tier must keep at least 48 horizontal texels");
        assert!(dh >= 200, "Eco tier must scale down_h isotropically, got {dh}");
        assert!(
            ((eff_sig * (168.0 / dw as f32)) - (eco_sig * eco_div)).abs() < 2.0,
            "World-space blur sigma must stay invariant after floor clamping: eff_sig={eff_sig}"
        );

        // 2. Spin up real 1280x820 offscreen D2D/D3D11 renderer
        unsafe extern "system" fn wnd_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
            DefWindowProcW(h, m, w, l)
        }
        let com_ok = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok() };
        let hwnd = unsafe {
            let hinst: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
            let cls = w!("AMLightSidebarBandingQaHost");
            let wc = WNDCLASSW {
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(wnd_proc),
                hInstance: hinst,
                lpszClassName: cls,
                ..Default::default()
            };
            let _ = RegisterClassW(&wc);
            CreateWindowExW(
                WS_EX_NOREDIRECTIONBITMAP,
                cls,
                PCWSTR(w!("AM Light Sidebar Banding QA").as_ptr()),
                WS_POPUP,
                0,
                0,
                1280,
                820,
                None,
                None,
                Some(hinst),
                None,
            )
            .expect("CreateWindowExW for sidebar banding QA")
        };

        const W: u32 = 1280;
        const H: u32 = 820;
        let sb_rect = RectF::new(0.0, 0.0, 240.0, H as f32);
        let mut renderer = D2DRenderer::new(hwnd, W, H, 1.0).expect("D2DRenderer::new");
        let proof_dir = std::env::var("AM_LIGHT_SIDEBAR_PROOF_DIR")
            .ok()
            .map(std::path::PathBuf::from);
        if let Some(ref d) = proof_dir {
            let _ = std::fs::create_dir_all(d);
        }

        let dark_tint = Theme::SIDEBAR_GLASS;
        let light_tint = Color::rgb(242, 242, 247);

        let run_reflect_case = |r: &mut D2DRenderer,
                                label: &str,
                                is_light: bool,
                                style: UiSurfaceStyle,
                                tier: VisualRenderTier,
                                fp: u64,
                                png_name: Option<&str>|
         -> (Vec<u8>, BandingMetrics) {
            r.set_light_mode(is_light);
            r.set_surface_style(style);
            r.set_frosted_glass_opacity(DEFAULT_FROSTED_GLASS_OPACITY);
            r.set_frosted_glass_resolution(DEFAULT_FROSTED_GLASS_RESOLUTION);
            r.begin_draw(if is_light {
                Color::rgb(248, 249, 252)
            } else {
                Theme::BG_PRIMARY
            });
            draw_realistic_cards(r, is_light);
            r.draw_frosted_sidebar_with_right_reflection_ex(
                sb_rect,
                168.0,
                is_light,
                if is_light { light_tint } else { dark_tint },
                false,
                tier,
                false,
                0.0,
                Some(fp),
                false,
            );
            r.end_draw_and_present(false);
            assert_eq!(r.total_d2d_end_draw_errors(), 0, "{label}: end_draw error");
            if let (Some(ref d), Some(name)) = (&proof_dir, png_name) {
                r.save_backbuffer_to_png(&d.join(name))
                    .unwrap_or_else(|e| panic!("save {name}: {e}"));
            }
            let (bw, _bh, bgra) = r.readback_backbuffer_bgra().expect("readback");
            let m = measure_sidebar_banding(&bgra, bw, 40, 220, 280, 440);
            eprintln!(
                "[sidebar-banding {label}] median_std_y={:.3} detrended_std_y={:.3} max_col_jump={:.3} luma_40={:.1} luma_219={:.1}",
                m.median_std_y, m.median_detrended_std_y, m.max_col_jump, m.mean_luma_left, m.mean_luma_right
            );
            (bgra, m)
        };

        // Case 1: Dark Mode + Eco Tier + FrostedGlass (worst-case vertical stripes)
        let (px_df, m_df) = run_reflect_case(
            &mut renderer,
            "dark_eco_frosted",
            false,
            UiSurfaceStyle::FrostedGlass,
            VisualRenderTier::Eco,
            0x1001,
            Some("sb_dark_eco_frosted_1280x820.png"),
        );
        // Confirm FP16 baked target when supported by the D2D device context
        unsafe {
            if renderer
                .dc
                .IsDxgiFormatSupported(DXGI_FORMAT_R16G16B16A16_FLOAT)
                .as_bool()
            {
                let bmp = renderer
                    .sidebar_reflect_baked_bmp
                    .as_ref()
                    .expect("baked bmp");
                assert_eq!(
                    bmp.GetPixelFormat().format,
                    DXGI_FORMAT_R16G16B16A16_FLOAT,
                    "sidebar_reflect_baked_bmp must use FP16 when supported"
                );
            }
        }
        // Cache hit verification on identical second frame (0 captures, 1 hit)
        let (px_df2, _) = run_reflect_case(
            &mut renderer,
            "dark_eco_frosted_cached",
            false,
            UiSurfaceStyle::FrostedGlass,
            VisualRenderTier::Eco,
            0x1001,
            None,
        );
        let st_hit = renderer.frame_stats();
        assert_eq!(st_hit.sidebar_reflect_captures, 0);
        assert_eq!(st_hit.sidebar_reflect_cache_hits, 1);
        assert_eq!(px_df, px_df2, "cached composite must match freshly baked frame bit-for-bit");

        // Changing opacity with same fp must invalidate the baked cache key and never serve stale pixels
        renderer.set_frosted_glass_opacity(0.32);
        renderer.begin_draw(Theme::BG_PRIMARY);
        draw_realistic_cards(&mut renderer, false);
        renderer.draw_frosted_sidebar_with_right_reflection_ex(
            sb_rect,
            168.0,
            false,
            dark_tint,
            false,
            VisualRenderTier::Eco,
            false,
            0.0,
            Some(0x1001),
            false,
        );
        renderer.end_draw_and_present(false);
        assert_eq!(renderer.frame_stats().sidebar_reflect_cache_hits, 0);
        assert_eq!(renderer.frame_stats().sidebar_reflect_captures, 1);
        renderer.set_frosted_glass_opacity(DEFAULT_FROSTED_GLASS_OPACITY);

        // Case 2: Dark Mode + Eco Tier + LiquidGlass
        let (px_dl, m_dl) = run_reflect_case(
            &mut renderer,
            "dark_eco_liquid",
            false,
            UiSurfaceStyle::LiquidGlass,
            VisualRenderTier::Eco,
            0x1002,
            Some("sb_dark_eco_liquid_1280x820.png"),
        );

        // Case 3: Light Mode + Eco Tier + FrostedGlass
        let (px_lf, m_lf) = run_reflect_case(
            &mut renderer,
            "light_eco_frosted",
            true,
            UiSurfaceStyle::FrostedGlass,
            VisualRenderTier::Eco,
            0x1003,
            Some("sb_light_eco_frosted_1280x820.png"),
        );

        // Also smoke Balanced, Lossless, preserve_underlay, and floating squircle card
        for &(tier, preserve, floating, fp) in &[
            (VisualRenderTier::Balanced, false, false, 0x2001u64),
            (VisualRenderTier::Lossless, false, false, 0x2002u64),
            (VisualRenderTier::Eco, true, false, 0x2003u64),
            (VisualRenderTier::Eco, false, true, 0x2004u64),
        ] {
            renderer.set_light_mode(false);
            renderer.set_surface_style(UiSurfaceStyle::FrostedGlass);
            renderer.begin_draw(Color::rgb(18, 48, 42));
            draw_realistic_cards(&mut renderer, false);
            renderer.draw_frosted_sidebar_with_right_reflection_ex(
                if floating {
                    RectF::new(10.0, 10.0, 224.0, (H - 20) as f32)
                } else {
                    sb_rect
                },
                168.0,
                false,
                dark_tint,
                false,
                tier,
                floating,
                if floating { 18.0 } else { 0.0 },
                Some(fp),
                preserve,
            );
            renderer.end_draw_and_present(false);
            assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
        }

        // Case 4: Custom-bg smooth horizontal gradient behind frosted sidebar
        renderer.set_light_mode(false);
        renderer.set_surface_style(UiSurfaceStyle::FrostedGlass);
        renderer.set_frosted_glass_opacity(0.45);
        renderer.set_glass_refraction_blend(1.0);
        renderer.begin_draw(Theme::BG_PRIMARY);
        renderer.fill_linear_gradient_rect(
            RectF::new(0.0, 0.0, W as f32, H as f32),
            0.0,
            0.0,
            0.0,
            420.0,
            0.0,
            Color::rgb(24, 28, 44),
            Color::rgb(78, 124, 178),
        );
        renderer.draw_frosted_custom_bg_sidebar(
            sb_rect,
            false,
            dark_tint,
            false,
            VisualRenderTier::Eco,
            false,
            true,
        );
        renderer.end_draw_and_present(false);
        assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
        let (bw_cb, _, px_cb) = renderer.readback_backbuffer_bgra().expect("readback custom bg");
        let m_cb = measure_sidebar_banding(&px_cb, bw_cb, 40, 220, 280, 440);
        eprintln!(
            "[sidebar-banding custom_bg_eco_frosted] median_std_y={:.3} detrended_std_y={:.3} max_col_jump={:.3} luma_40={:.1} luma_219={:.1}",
            m_cb.median_std_y, m_cb.median_detrended_std_y, m_cb.max_col_jump, m_cb.mean_luma_left, m_cb.mean_luma_right
        );

        for (label, m) in [
            ("dark_eco_frosted", &m_df),
            ("dark_eco_liquid", &m_dl),
            ("light_eco_frosted", &m_lf),
            ("custom_bg_eco_frosted", &m_cb),
        ] {
            assert!(
                (0.15..=1.5).contains(&m.median_detrended_std_y),
                "{label}: expected sub-LSB vertical dither variation in [0.15, 1.5], got detrended={:.3} raw={:.3}",
                m.median_detrended_std_y,
                m.median_std_y
            );
            assert!(
                m.max_col_jump < 0.75,
                "{label}: vertical staircase column-mean jump must stay < 0.75 LSB, got {:.3}",
                m.max_col_jump
            );
        }

        if let Some(ref d) = proof_dir {
            let mut compare = vec![0u8; (W as usize) * (H as usize) * 4];
            for px in compare.chunks_exact_mut(4) {
                px[0] = 24;
                px[1] = 22;
                px[2] = 22;
                px[3] = 255;
            }
            for (idx, src) in [&px_df, &px_dl, &px_lf, &px_cb].iter().enumerate() {
                let x0 = 64 + idx * (240 + 64);
                blit_boosted_strip(&mut compare, W as usize, x0, src, W as usize, 240, H as usize, 4.0);
            }
            renderer
                .write_bgra_to_png(
                    W,
                    H,
                    &compare,
                    &d.join("sb_banding_contrast_boost_compare_1280x820.png"),
                )
                .expect("save sb_banding_contrast_boost_compare_1280x820.png");
        }

        drop(renderer);
        unsafe {
            let _ = DestroyWindow(hwnd);
            if com_ok {
                CoUninitialize();
            }
        }
    }
}
