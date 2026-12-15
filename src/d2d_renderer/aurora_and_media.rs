use super::*;

/// Cache key for the 30 Hz composited (upscaled + dithered) aurora output bitmap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::d2d_renderer) struct AuroraCacheKey {
    /// Bumped on every write into `lyrics_mesh_out_bmp` (artwork mesh bake or fallback bake).
    content_gen: u64,
    dst_w_px: u32,
    dst_h_px: u32,
    pipeline: LyricsAuroraPipeline,
    /// `crop_src` quantized to 1/16 px.
    crop_q: [i32; 4],
}

/// Physical-pixel `B8G8R8A8_UNORM` cache surface holding the exact D2D FP16 upscaled + TPDF
/// dithered aurora frame between 30 Hz bakes.
struct AuroraOutputCache {
    bmp: ID2D1Bitmap1,
    w: u32,
    h: u32,
}

/// Encapsulated lossless 30 Hz output cache owned by the aurora/lyrics rendering subsystem.
/// Decoupled from `VisualRenderTier` so lyrics aurora and active glow always render at full v0.3.0
/// fidelity regardless of the Liquid Glass visual render tier.
pub(in crate::d2d_renderer) struct AuroraOptState {
    pub(in crate::d2d_renderer) cache_valid: bool,
    cache: Option<AuroraOutputCache>,
    cache_key: Option<AuroraCacheKey>,
    /// Bumped whenever `lyrics_mesh_out_bmp` content changes (never reset, so stale keys never match).
    content_gen: u64,
    /// Per active-glow-slot emission scale (always `1.0`).
    glow_slot_scale: [f32; 2],
    /// Diagnostics (cumulative): cache blits and D2D-graph cache renders.
    pub(in crate::d2d_renderer) stat_cache_blits: u64,
    pub(in crate::d2d_renderer) stat_cache_renders_d2d: u64,
}

impl Default for AuroraOptState {
    fn default() -> Self {
        Self {
            cache_valid: false,
            cache: None,
            cache_key: None,
            content_gen: 0,
            glow_slot_scale: [1.0; 2],
            stat_cache_blits: 0,
            stat_cache_renders_d2d: 0,
        }
    }
}

impl AuroraOptState {
    /// Drops the cached composited aurora bitmap.
    pub(in crate::d2d_renderer) fn reset(&mut self) {
        self.cache_valid = false;
        self.cache = None;
        self.cache_key = None;
        self.content_gen = self.content_gen.wrapping_add(1);
    }

    /// Marks `lyrics_mesh_out_bmp` content as changed (new 30 Hz bake).
    #[inline]
    pub(in crate::d2d_renderer) fn note_mesh_written(&mut self) {
        self.content_gen = self.content_gen.wrapping_add(1);
        self.cache_valid = false;
    }

    #[inline]
    pub(in crate::d2d_renderer) fn glow_slot_scale(&self, slot: usize) -> f32 {
        self.glow_slot_scale.get(slot).copied().unwrap_or(1.0)
    }

    #[inline]
    pub(in crate::d2d_renderer) fn set_glow_slot_scale(&mut self, slot: usize, scale: f32) {
        if let Some(s) = self.glow_slot_scale.get_mut(slot) {
            *s = scale;
        }
    }

    #[cfg(test)]
    pub(in crate::d2d_renderer) fn cached_output_dims(&self) -> Option<(u32, u32)> {
        self.cache.as_ref().map(|c| (c.w, c.h))
    }
}

impl D2DRenderer {
    /// Composites the aurora mesh (`out_bmp` cropped by `crop_src`) through the lossless 30 Hz
    /// output cache: on frames between 30 Hz bakes the already D2D FP16-upscaled + TPDF-dithered
    /// physical-pixel bitmap is blitted 1:1 with `D2D1_PRIMITIVE_BLEND_COPY` (zero effect graph,
    /// pixel-identical to v0.3.0 across all `VisualRenderTier` values).
    pub(in crate::d2d_renderer) unsafe fn composite_lyrics_mesh_cached(
        &mut self,
        out_bmp: &ID2D1Bitmap1,
        win_rect: RectF,
        crop_src: D2D_RECT_F,
    ) {
        if win_rect.w <= 0.5 || win_rect.h <= 0.5 {
            return;
        }
        let mut dpi_x = 96.0f32;
        let mut dpi_y = 96.0f32;
        self.dc.GetDpi(&mut dpi_x, &mut dpi_y);
        let sx = (dpi_x / 96.0).max(0.5);
        let sy = (dpi_y / 96.0).max(0.5);
        let dst_x = (win_rect.x * sx).round();
        let dst_y = (win_rect.y * sy).round();
        let w_f = (win_rect.w * sx).round().max(1.0);
        let h_f = (win_rect.h * sy).round().max(1.0);
        if w_f > 8192.0 || h_f > 8192.0 {
            self.composite_lyrics_mesh_dithered(out_bmp, win_rect, crop_src);
            return;
        }
        let (w, h) = (w_f as u32, h_f as u32);
        let q = |v: f32| (v * 16.0).round() as i32;
        let key = AuroraCacheKey {
            content_gen: self.aurora_opt.content_gen,
            dst_w_px: w,
            dst_h_px: h,
            pipeline: self.lyrics_aurora_pipeline,
            crop_q: [
                q(crop_src.left),
                q(crop_src.top),
                q(crop_src.right),
                q(crop_src.bottom),
            ],
        };
        let hit = self.aurora_opt.cache_valid
            && self.aurora_opt.cache_key == Some(key)
            && self.aurora_opt.cache.is_some();
        if !hit && !self.render_aurora_output_cache(out_bmp, key, crop_src) {
            self.aurora_opt.cache_valid = false;
            self.composite_lyrics_mesh_dithered(out_bmp, win_rect, crop_src);
            return;
        }
        let Some(cache_bmp) = self.aurora_opt.cache.as_ref().map(|c| c.bmp.clone()) else {
            self.composite_lyrics_mesh_dithered(out_bmp, win_rect, crop_src);
            return;
        };

        let mut orig_xform = Matrix3x2::identity();
        self.dc.GetTransform(&mut orig_xform);
        let orig_blend = self.dc.GetPrimitiveBlend();
        self.dc.SetDpi(96.0, 96.0);
        self.dc.SetTransform(&Matrix3x2::identity());
        self.dc.SetPrimitiveBlend(D2D1_PRIMITIVE_BLEND_COPY);
        let dst_rc = D2D_RECT_F {
            left: dst_x,
            top: dst_y,
            right: dst_x + w_f,
            bottom: dst_y + h_f,
        };
        self.dc.DrawBitmap(
            &cache_bmp,
            Some(&dst_rc),
            1.0,
            D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
            None,
            None,
        );
        self.dc.SetPrimitiveBlend(orig_blend);
        self.dc.SetDpi(dpi_x, dpi_y);
        self.dc.SetTransform(&orig_xform);
        self.aurora_opt.stat_cache_blits = self.aurora_opt.stat_cache_blits.wrapping_add(1);
    }

    /// (Re)allocates the physical-pixel `BGRA8` cache surface for the 30 Hz D2D aurora output.
    unsafe fn ensure_aurora_output_cache(&mut self, w: u32, h: u32) -> bool {
        if self
            .aurora_opt
            .cache
            .as_ref()
            .is_some_and(|c| c.w == w && c.h == h)
        {
            return true;
        }
        self.aurora_opt.cache = None;
        self.aurora_opt.cache_key = None;
        self.aurora_opt.cache_valid = false;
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
        self.aurora_opt.cache = self
            .dc
            .CreateBitmap(D2D_SIZE_U { width: w, height: h }, None, 0, &props)
            .ok()
            .map(|bmp| AuroraOutputCache { bmp, w, h });
        self.gpu_staging_dirty = true;
        self.aurora_opt.cache.is_some()
    }

    /// Re-renders the composited aurora cache for `key` via the original v0.3.0 FP16 D2D
    /// upscale + 1:1 physical-pixel TPDF dither graph.
    unsafe fn render_aurora_output_cache(
        &mut self,
        out_bmp: &ID2D1Bitmap1,
        key: AuroraCacheKey,
        crop_src: D2D_RECT_F,
    ) -> bool {
        let (w, h) = (key.dst_w_px, key.dst_h_px);
        if !self.ensure_aurora_output_cache(w, h) {
            return false;
        }
        let Some(cache_bmp) = self.aurora_opt.cache.as_ref().map(|c| c.bmp.clone()) else {
            return false;
        };

        let mut dpi_x = 96.0f32;
        let mut dpi_y = 96.0f32;
        self.dc.GetDpi(&mut dpi_x, &mut dpi_y);
        let mut orig_xform = Matrix3x2::identity();
        self.dc.GetTransform(&mut orig_xform);
        self.suspend_dirty_clip();
        self.dc.SetTarget(&cache_bmp);
        self.dc.SetDpi(96.0, 96.0);
        self.dc.SetTransform(&Matrix3x2::identity());
        self.dc.Clear(Some(&D2D1_COLOR_F {
            r: 0.0,
            g: 0.0,
            b: 0.0,
            a: 1.0,
        }));
        self.composite_lyrics_mesh_dithered(
            out_bmp,
            RectF::new(0.0, 0.0, w as f32, h as f32),
            crop_src,
        );
        if let Some(main_tgt) = self.active_draw_target() {
            self.dc.SetTarget(main_tgt);
        }
        self.dc.SetDpi(dpi_x, dpi_y);
        self.dc.SetTransform(&Matrix3x2::identity());
        self.resume_dirty_clip();
        self.dc.SetDpi(dpi_x, dpi_y);
        self.dc.SetTransform(&orig_xform);
        self.aurora_opt.cache_key = Some(key);
        self.aurora_opt.cache_valid = true;
        self.aurora_opt.stat_cache_renders_d2d =
            self.aurora_opt.stat_cache_renders_d2d.wrapping_add(1);
        true
    }
}

impl D2DRenderer {
    /// Rebuilt Apple Music dynamic flowing aurora ("流光", `free_blur = true`) and deep atmospheric
    /// creamy bokeh ("柔焦", `free_blur = false`) background renderer on a `384x384` FP16 GPU surface.
    /// Uses a full-bleed overscaled anchor cover + 3 smooth 5-stop radial-feathered orbiting cover
    /// currents + 4 organic drifting palette orbs + Rec.709 vibrancy & dark contrast veil folded into
    /// a single FP16 ColorMatrix + `QUALITY` Gaussian blur + 1:1 physical-pixel TPDF spatial dithering.
    /// Must be called at layer depth 0!
    pub fn draw_lyrics_artwork_mesh_bg(
        &mut self,
        win_rect: RectF,
        artwork_key: Option<&str>,
        phase: f32,
        bass_energy: f32,
        palette: &[Color; 4],
        free_blur: bool,
    ) -> bool {
        if self.target_bitmap.is_none() || self.mesh_blur_effect.is_none() {
            return false;
        }
        let art_bmp = artwork_key.and_then(|k| {
            let stem = crate::viz_support::artwork_canonical_stem(k);
            let art = self
                .hero_cache
                .get(&stem)
                .or_else(|| self.thumb_cache.get(&stem))?;
            self.touch_art_entry(art);
            Some((art.bitmap.clone(), art.width as f32, art.height as f32))
        });
        let Some((cov_bmp, aw, ah)) = art_bmp else {
            return false;
        };
        let stem = artwork_key
            .map(crate::viz_support::artwork_canonical_stem)
            .unwrap_or_default();

        let use_fp16 = self.use_fp16_aurora();
        // Always render full 384x384 FP16 (or 320x320 Legacy) mesh regardless of `VisualRenderTier`.
        let mesh_f: f32 = self.lyrics_aurora_mesh_dim() as f32;
        let half_f: f32 = mesh_f * 0.5;
        let scale_f: f32 = mesh_f / 320.0;
        let crop_inset: f32 = if use_fp16 { 20.0 } else { 16.0 };
        let veil_alpha = if free_blur { 0.24f32 } else { 0.34f32 };

        unsafe {
            let (ready, need_alloc) = self.ensure_lyrics_mesh_surfaces();
            if !ready {
                return false;
            }

            // Always run the 30 Hz aurora timer (matching v0.3.0: paused / reduce-motion never
            // freeze the flowing lyrics aurora).
            let timer_due = self
                .mesh_last_bake_at
                .map(|t| t.elapsed() >= std::time::Duration::from_millis(33))
                .unwrap_or(true);
            let need_rebake = need_alloc
                || self.mesh_last_art_stem != stem
                || self.mesh_last_free_blur != free_blur
                || self.mesh_last_pipeline != self.lyrics_aurora_pipeline
                || timer_due;

            let (Some(src_bmp), Some(out_bmp), Some(blur)) = (
                self.lyrics_mesh_bmp.clone(),
                self.lyrics_mesh_out_bmp.clone(),
                self.mesh_blur_effect.clone(),
            ) else {
                return false;
            };
            let (src_bmp, out_bmp, blur) = (&src_bmp, &out_bmp, &blur);

            if need_rebake {
                self.mesh_last_fallback_bake_at = None;
                self.suspend_dirty_clip();
                self.dc.SetTarget(src_bmp);
                self.dc.SetDpi(96.0, 96.0);
                self.dc.SetTransform(&Matrix3x2::identity());

                let base = palette[0]
                    .lerp(palette[2], 0.40)
                    .lerp(Color::rgb(10, 10, 16), 0.44);
                self.dc.Clear(Some(&to_d2d_color(base)));

                let full_mesh_rc = D2D_RECT_F {
                    left: 0.0,
                    top: 0.0,
                    right: mesh_f,
                    bottom: mesh_f,
                };
                let cov_dst = D2D_RECT_F {
                    left: 0.0,
                    top: 0.0,
                    right: aw,
                    bottom: ah,
                };
                let hw = aw * 0.5;
                let hh = ah * 0.5;
                let breath = 1.0 + bass_energy * 0.10;

                // Layer 1: Full-bleed overscaled anchor cover so all 4 edges stay outside canvas
                {
                    let ang = phase * 0.14;
                    let (sa, ca) = ang.sin_cos();
                    let draw_sz = 560.0 * scale_f * breath;
                    let sx = draw_sz / aw.max(1.0);
                    let sy = draw_sz / ah.max(1.0);
                    let m11 = sx * ca;
                    let m12 = sx * sa;
                    let m21 = -sy * sa;
                    let m22 = sy * ca;
                    let cx = half_f + (phase * 0.21).sin() * (24.0 * scale_f);
                    let cy = half_f + (phase * 0.17).cos() * (20.0 * scale_f);
                    self.dc.SetTransform(&Matrix3x2 {
                        M11: m11,
                        M12: m12,
                        M21: m21,
                        M22: m22,
                        M31: cx - hw * m11 - hh * m21,
                        M32: cy - hw * m12 - hh * m22,
                    });
                    self.dc.DrawBitmap(
                        &cov_bmp,
                        Some(&cov_dst),
                        0.92,
                        D2D1_INTERPOLATION_MODE_LINEAR,
                        None,
                        None,
                    );
                }

                // Layer 2: 3 counter-orbiting cover currents masked by radial opacity gradient
                let feather_opt = if use_fp16 {
                    self.mesh_feather_brush.as_ref()
                } else {
                    self.mesh_feather_brush_legacy
                        .as_ref()
                        .or(self.mesh_feather_brush.as_ref())
                };
                if let Some(feather) = feather_opt {
                    let currents = [
                        (
                            half_f + (phase * 0.28).cos() * (76.0 * scale_f),
                            half_f + (phase * 0.22).sin() * (68.0 * scale_f),
                            -phase * 0.25 + 1.1,
                            370.0 * scale_f * breath,
                            148.0 * scale_f,
                            132.0 * scale_f,
                            if free_blur { 0.86f32 } else { 0.78f32 },
                        ),
                        (
                            half_f + (phase * 0.23 + 2.1).sin() * (82.0 * scale_f),
                            half_f + (phase * 0.31 + 0.8).cos() * (74.0 * scale_f),
                            phase * 0.21 + 2.6,
                            356.0 * scale_f,
                            142.0 * scale_f,
                            154.0 * scale_f,
                            if free_blur { 0.80 } else { 0.72 },
                        ),
                        (
                            half_f + (phase * 0.19 + 4.2).cos() * (68.0 * scale_f),
                            half_f + (phase * 0.26 + 3.4).sin() * (76.0 * scale_f),
                            -phase * 0.18 + 4.3,
                            384.0 * scale_f * breath,
                            152.0 * scale_f,
                            138.0 * scale_f,
                            if free_blur { 0.74 } else { 0.66 },
                        ),
                    ];
                    for (ox, oy, ang, draw_sz, rx, ry, alpha) in currents {
                        self.dc.SetTransform(&Matrix3x2::identity());
                        feather.SetOpacity(alpha);
                        feather.SetTransform(&Matrix3x2 {
                            M11: rx,
                            M12: 0.0,
                            M21: 0.0,
                            M22: ry,
                            M31: ox,
                            M32: oy,
                        });
                        if let Ok(opacity_brush) = feather.cast() {
                            let lp = D2D1_LAYER_PARAMETERS1 {
                                contentBounds: full_mesh_rc,
                                geometricMask: std::mem::ManuallyDrop::new(None),
                                maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                                maskTransform: Matrix3x2::identity(),
                                opacity: 1.0,
                                opacityBrush: std::mem::ManuallyDrop::new(Some(opacity_brush)),
                                layerOptions: D2D1_LAYER_OPTIONS1_NONE,
                            };
                            self.dc.PushLayer(&lp, None);

                            let (sa, ca) = ang.sin_cos();
                            let sx = draw_sz / aw.max(1.0);
                            let sy = draw_sz / ah.max(1.0);
                            let m11 = sx * ca;
                            let m12 = sx * sa;
                            let m21 = -sy * sa;
                            let m22 = sy * ca;
                            self.dc.SetTransform(&Matrix3x2 {
                                M11: m11,
                                M12: m12,
                                M21: m21,
                                M22: m22,
                                M31: ox - hw * m11 - hh * m21,
                                M32: oy - hw * m12 - hh * m22,
                            });
                            self.dc.DrawBitmap(
                                &cov_bmp,
                                Some(&cov_dst),
                                1.0,
                                D2D1_INTERPOLATION_MODE_LINEAR,
                                None,
                                None,
                            );
                            self.dc.SetTransform(&Matrix3x2::identity());
                            self.dc.PopLayer();
                            let _ = std::mem::ManuallyDrop::into_inner(lp.opacityBrush);
                        }
                    }
                }

                // Layer 3: 4 organic drifting palette color orbs
                self.dc.SetTransform(&Matrix3x2::identity());
                let orb_a = if free_blur { 0.46f32 } else { 0.38f32 };
                let orbs = [
                    (
                        half_f + (phase * 0.31).sin() * (112.0 * scale_f),
                        half_f + (phase * 0.23).cos() * (98.0 * scale_f),
                        182.0 * scale_f * breath,
                        152.0 * scale_f,
                        palette[0],
                        orb_a,
                    ),
                    (
                        half_f + (phase * 0.27 + 1.8).cos() * (118.0 * scale_f),
                        half_f + (phase * 0.34 + 0.9).sin() * (104.0 * scale_f),
                        164.0 * scale_f,
                        190.0 * scale_f * breath,
                        palette[1],
                        orb_a * 0.92,
                    ),
                    (
                        half_f + (phase * 0.21 + 3.4).sin() * (106.0 * scale_f),
                        half_f + (phase * 0.29 + 2.5).cos() * (114.0 * scale_f),
                        196.0 * scale_f,
                        162.0 * scale_f,
                        palette[2],
                        orb_a * 0.88,
                    ),
                    (
                        half_f + (phase * 0.35 + 4.9).cos() * (96.0 * scale_f),
                        half_f + (phase * 0.19 + 4.1).sin() * (108.0 * scale_f),
                        174.0 * scale_f * breath,
                        178.0 * scale_f,
                        palette[3],
                        orb_a * 0.84,
                    ),
                ];
                for (ox, oy, rx, ry, col, a) in orbs {
                    self.fill_aurora_radial_orb(ox, oy, rx, ry, col, a);
                }

                // Step B: Commit `src_bmp` (30 Hz only) before vibrancy + BALANCED GaussianBlur
                self.flush_dc();
                let clear_bg = if use_fp16 {
                    base.lerp(Color::rgb(7, 7, 12), veil_alpha)
                } else {
                    base
                };
                self.dc.SetTarget(out_bmp);
                self.dc.SetDpi(96.0, 96.0);
                self.dc.SetTransform(&Matrix3x2::identity());
                self.dc.Clear(Some(&to_d2d_color(clear_bg)));

                let mut veil_folded = false;
                let blur_input_opt: Option<ID2D1Image> = if let Some(ref vib) =
                    self.mesh_vibrancy_effect
                {
                    vib.SetInput(0, src_bmp, true);
                    let mb = if use_fp16 {
                        if free_blur {
                            mat5x4_bytes(Self::build_aurora_vibrancy_veil_matrix(
                                1.44, 1.06, 0.010, veil_alpha,
                            ))
                        } else {
                            mat5x4_bytes(Self::build_aurora_vibrancy_veil_matrix(
                                1.38, 1.03, 0.005, veil_alpha,
                            ))
                        }
                    } else if free_blur {
                        mat5x4_bytes(Self::build_glass_vibrancy_matrix(1.44, 1.06, 0.010))
                    } else {
                        mat5x4_bytes(Self::build_glass_vibrancy_matrix(1.38, 1.03, 0.005))
                    };
                    let _ = vib.SetValue(
                        D2D1_COLORMATRIX_PROP_COLOR_MATRIX.0 as u32,
                        D2D1_PROPERTY_TYPE_BLOB,
                        &mb,
                    );
                    if let Ok(out) = vib.GetOutput() {
                        veil_folded = use_fp16;
                        Some(out)
                    } else {
                        src_bmp.cast().ok()
                    }
                } else {
                    src_bmp.cast().ok()
                };
                let Some(blur_input) = blur_input_opt else {
                    if let Some(main_tgt) = self.active_draw_target() {
                        self.dc.SetTarget(main_tgt);
                        let dpi = 96.0 * self.dpi_scale;
                        self.dc.SetDpi(dpi, dpi);
                    }
                    self.dc.SetTransform(&Matrix3x2::identity());
                    self.resume_dirty_clip();
                    return false;
                };

                // Use BALANCED optimization in both pipelines: keeps full FP16 precision in
                // HighPrecision (zero banding) while cutting 30 Hz blur ALU ~15x-40x on iGPUs.
                let sigma = if free_blur {
                    18.0f32 * scale_f
                } else {
                    38.0f32 * scale_f
                };
                blur.SetInput(0, &blur_input, true);
                let _ = blur.SetValue(
                    D2D1_GAUSSIANBLUR_PROP_STANDARD_DEVIATION.0 as u32,
                    D2D1_PROPERTY_TYPE_FLOAT,
                    &sigma.to_le_bytes(),
                );
                let opt = D2D1_GAUSSIANBLUR_OPTIMIZATION_BALANCED.0 as u32;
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
                if let Ok(blurred_img) = blur.GetOutput() {
                    self.dc.DrawImage(
                        &blurred_img,
                        Some(&pt2(0.0, 0.0)),
                        Some(&full_mesh_rc),
                        D2D1_INTERPOLATION_MODE_LINEAR,
                        D2D1_COMPOSITE_MODE_SOURCE_OVER,
                    );
                }
                if use_fp16 {
                    if !veil_folded {
                        self.fill_rect(
                            RectF::new(0.0, 0.0, mesh_f, mesh_f),
                            Color::rgba(7, 7, 12, veil_alpha),
                        );
                    }
                    self.flush_dc();
                }

                // Restore active draw target (main backbuffer or lyrics transition sheet)
                if let Some(main_tgt) = self.active_draw_target() {
                    self.dc.SetTarget(main_tgt);
                    let dpi = 96.0 * self.dpi_scale;
                    self.dc.SetDpi(dpi, dpi);
                }
                self.dc.SetTransform(&Matrix3x2::identity());
                self.resume_dirty_clip();
                self.mesh_last_bake_at = Some(std::time::Instant::now());
                self.mesh_last_art_stem = stem;
                self.mesh_last_free_blur = free_blur;
                self.mesh_last_pipeline = self.lyrics_aurora_pipeline;
                self.mesh_aurora_bake_seq = self.mesh_aurora_bake_seq.wrapping_add(1);
                self.aurora_opt.note_mesh_written();
            }

            // Step C: HighPrecision = FP16 linear upscale + 1:1 TPDF dither;
            //         Legacy        = zero-effect direct DrawBitmap(LINEAR) + dark veil.
            let crop_src = D2D_RECT_F {
                left: crop_inset,
                top: crop_inset,
                right: mesh_f - crop_inset,
                bottom: mesh_f - crop_inset,
            };
            if use_fp16 {
                self.composite_lyrics_mesh_cached(out_bmp, win_rect, crop_src);
            } else {
                self.dc.DrawBitmap(
                    out_bmp,
                    Some(&to_d2d_rect(win_rect)),
                    1.0,
                    D2D1_INTERPOLATION_MODE_LINEAR,
                    Some(&crop_src),
                    None,
                );
                self.fill_rect(win_rect, Color::rgba(7, 7, 12, veil_alpha));
            }
        }
        true
    }

    /// Renders the fallback Lyrics aurora background (used while artwork is missing/loading).
    /// HighPrecision uses 30 Hz gated FP16 offscreen + 1:1 TPDF dither; Legacy draws directly
    /// onto the active target with zero offscreen effects.
    pub fn draw_lyrics_fallback_aurora_bg(
        &mut self,
        win_rect: RectF,
        phase: f32,
        bass_energy: f32,
        palette: &[Color; 4],
        free_blur: bool,
    ) {
        let base_bg = palette[0].lerp(Color::rgb(8, 8, 12), 0.72);
        let veil_alpha = if free_blur { 0.24f32 } else { 0.34f32 };
        let w = win_rect.w.max(1.0);
        let h = win_rect.h.max(1.0);
        let max_wh = w.max(h);
        let p = phase;
        let breath = 1.0 + bass_energy * 0.18;
        let radius_mul = if free_blur { 0.56f32 } else { 0.88f32 };

        let orbs = [
            (
                0.24 + 0.16 * (p * 0.7).cos(),
                0.28 + 0.18 * (p * 0.5).sin(),
                0.62 * radius_mul * breath,
                palette[0],
                0.76f32,
            ),
            (
                0.76 + 0.15 * (p * 0.55 + 1.4).sin(),
                0.24 + 0.16 * (p * 0.8 + 0.7).cos(),
                0.58 * radius_mul,
                palette[1],
                0.68f32,
            ),
            (
                0.32 + 0.18 * (p * 0.45 + 2.3).sin(),
                0.78 + 0.14 * (p * 0.65).cos(),
                0.64 * radius_mul * breath,
                palette[2],
                0.64f32,
            ),
            (
                0.74 + 0.14 * (p * 0.6 + 3.8).cos(),
                0.76 + 0.16 * (p * 0.5 + 1.9).sin(),
                0.56 * radius_mul,
                palette[3],
                0.62f32,
            ),
        ];

        if self.use_fp16_aurora() && self.target_bitmap.is_some() {
            // Matches `ensure_lyrics_mesh_surfaces` (always 384x384 in FP16).
            let mesh_f: f32 = self.lyrics_aurora_mesh_dim() as f32;
            unsafe {
                let (ready, need_alloc) = self.ensure_lyrics_mesh_surfaces();
                if ready {
                    let need_fb_bake = need_alloc
                        || !self.mesh_last_art_stem.is_empty()
                        || self.mesh_last_free_blur != free_blur
                        || self.mesh_last_pipeline != self.lyrics_aurora_pipeline
                        || self
                            .mesh_last_fallback_bake_at
                            .map(|t| t.elapsed() >= std::time::Duration::from_millis(33))
                            .unwrap_or(true);
                    if let Some(out_bmp) = self.lyrics_mesh_out_bmp.clone() {
                        let out_bmp = &out_bmp;
                        if need_fb_bake {
                            // Invalidate artwork mesh cache tags since `out_bmp` now holds fallback orbs;
                            // preserve `mesh_aurora_bake_seq` semantics strictly for artwork mesh bakes.
                            self.mesh_last_art_stem.clear();
                            self.mesh_last_bake_at = None;
                            self.mesh_last_free_blur = free_blur;
                            self.mesh_last_pipeline = self.lyrics_aurora_pipeline;

                            self.suspend_dirty_clip();
                            self.dc.SetTarget(out_bmp);
                            self.dc.SetDpi(96.0, 96.0);
                            self.dc.SetTransform(&Matrix3x2::identity());
                            self.dc.Clear(Some(&to_d2d_color(base_bg)));

                            let sx_m = mesh_f / w;
                            let sy_m = mesh_f / h;
                            for (nx, ny, r_mul, col, alpha) in orbs {
                                let ox = nx * mesh_f;
                                let oy = ny * mesh_f;
                                let rx = max_wh * r_mul * sx_m;
                                let ry = max_wh * r_mul * 0.92 * sy_m;
                                self.fill_aurora_radial_orb(ox, oy, rx, ry, col, alpha);
                            }
                            // Apply contrast veil in FP16 before dithering to 8-bit backbuffer
                            self.fill_rect(
                                RectF::new(0.0, 0.0, mesh_f, mesh_f),
                                Color::rgba(7, 7, 12, veil_alpha),
                            );
                            self.flush_dc();

                            if let Some(main_tgt) = self.active_draw_target() {
                                self.dc.SetTarget(main_tgt);
                                let dpi = 96.0 * self.dpi_scale;
                                self.dc.SetDpi(dpi, dpi);
                            }
                            self.dc.SetTransform(&Matrix3x2::identity());
                            self.resume_dirty_clip();
                            self.mesh_last_fallback_bake_at = Some(std::time::Instant::now());
                            self.aurora_opt.note_mesh_written();
                        }

                        let full_rc = D2D_RECT_F {
                            left: 0.0,
                            top: 0.0,
                            right: mesh_f,
                            bottom: mesh_f,
                        };
                        self.composite_lyrics_mesh_cached(out_bmp, win_rect, full_rc);
                        return;
                    }
                }
            }
        }

        // Legacy / non-FP16 direct backbuffer path (zero offscreen effect overhead)
        self.fill_rect(win_rect, base_bg);
        for (nx, ny, r_mul, col, alpha) in orbs {
            let ox = win_rect.x + w * nx;
            let oy = win_rect.y + h * ny;
            let orad = max_wh * r_mul;
            self.fill_aurora_radial_orb(ox, oy, orad, orad * 0.92, col, alpha);
        }
        self.fill_rect(win_rect, Color::rgba(7, 7, 12, veil_alpha));
    }

    // ========================================================================
    // Bounded Off-Thread WIC Artwork Decoder, Canonical Stem Cache & Fade-In
    // ========================================================================

    /// Right-sized decode ceiling for an artwork usage tier (`SmallThumb=128`, `Card=384/256`,
    /// `Hero=720/512`, `LyricsUncompressed=1400`). Using `720` for Hero matches Apple Music's
    /// native `720x720bb.jpg` 1:1 so WIC skips the Fant scaler completely!
    #[inline]
    pub fn decode_dim_for_tier(tier: ArtworkSizeTier, aggressive_mem: bool) -> u32 {
        match tier {
            ArtworkSizeTier::SmallThumb => 128,
            ArtworkSizeTier::Card => {
                if aggressive_mem {
                    256
                } else {
                    384
                }
            }
            ArtworkSizeTier::Hero => {
                if aggressive_mem {
                    512
                } else {
                    720
                }
            }
            ArtworkSizeTier::LyricsUncompressed => MAX_UNCOMPRESSED_HERO_DECODE_DIM,
        }
    }

    /// Resolves the hero decode pixel ceiling, honoring an explicit `max_dim_override` (clamped up
    /// to [`MAX_UNCOMPRESSED_HERO_DECODE_DIM`] = `1400`) for uncompressed Lyrics covers while
    /// keeping the default `Hero` ceiling at `720` (`512` in aggressive mode) for all other callers.
    #[inline]
    pub fn resolve_hero_decode_dim(&self, max_dim_override: Option<u32>) -> u32 {
        match max_dim_override {
            Some(dim) if dim > 0 => dim.clamp(256, MAX_UNCOMPRESSED_HERO_DECODE_DIM),
            _ => Self::decode_dim_for_tier(ArtworkSizeTier::Hero, self.aggressive_memory_release),
        }
    }

    /// Computes a right-sized physical decode dimension (`128` / `256` / `384` / `512` / `720`)
    /// from the logical DIP slot size and current monitor DPI scale.
    #[inline]
    pub fn recommended_artwork_decode_dim(&self, target_dip: f32, hero_res: bool) -> u32 {
        if hero_res {
            Self::decode_dim_for_tier(ArtworkSizeTier::Hero, self.aggressive_memory_release)
        } else {
            let px = (target_dip.max(16.0) * self.dpi_scale.max(1.0)).ceil() as u32;
            if px <= 128 {
                128
            } else if px <= 256 || self.aggressive_memory_release {
                256
            } else {
                384
            }
        }
    }

    /// Thread-safe background CPU WIC decode using a named [`ArtworkSizeTier`].
    pub fn decode_artwork_pixels_for_tier(
        bytes: &[u8],
        tier: ArtworkSizeTier,
        aggressive_mem: bool,
    ) -> Option<DecodedArtworkCpu> {
        Self::decode_artwork_pixels_cpu(bytes, Self::decode_dim_for_tier(tier, aggressive_mem))
    }

    /// Thread-safe background CPU WIC decode + palette extraction (keeps UI thread 100% stutter-free!).
    /// Reuses a per-worker `thread_local!` `IWICImagingFactory` paired with an RAII `WicComGuard`
    /// that balances `CoInitializeEx` with `CoUninitialize` cleanly on worker thread exit (after
    /// `IWICImagingFactory` releases), skips Fant scaler when dimensions already fit, and omits
    /// dead alpha overwrite (`D2D1_ALPHA_MODE_IGNORE` ignores alpha on upload).
    pub fn decode_artwork_pixels_cpu(bytes: &[u8], max_dim: u32) -> Option<DecodedArtworkCpu> {
        if bytes.len() < 16 {
            return None;
        }
        struct WicComGuard {
            should_uninit: bool,
        }
        impl Drop for WicComGuard {
            fn drop(&mut self) {
                if self.should_uninit {
                    unsafe {
                        CoUninitialize();
                    }
                }
            }
        }
        struct ThreadLocalWic {
            // Field declaration order guarantees `factory` releases BEFORE `_com_guard` calls `CoUninitialize()`!
            factory: IWICImagingFactory,
            _com_guard: WicComGuard,
        }
        thread_local! {
            static WORKER_WIC: std::cell::RefCell<Option<ThreadLocalWic>> =
                const { std::cell::RefCell::new(None) };
        }
        unsafe {
            let wic: IWICImagingFactory = WORKER_WIC.with(|cell| {
                if let Some(ref existing) = *cell.borrow() {
                    return Some(existing.factory.clone());
                }
                let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
                let guard = WicComGuard {
                    should_uninit: hr.is_ok(),
                };
                let created: IWICImagingFactory =
                    CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
                let cloned = created.clone();
                *cell.borrow_mut() = Some(ThreadLocalWic {
                    factory: created,
                    _com_guard: guard,
                });
                Some(cloned)
            })?;
            let stream = SHCreateMemStream(Some(bytes))?;
            let decoder = wic
                .CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand)
                .ok()?;
            let frame = decoder.GetFrame(0).ok()?;
            let mut src_w = 0u32;
            let mut src_h = 0u32;
            frame.GetSize(&mut src_w, &mut src_h).ok()?;
            if src_w == 0 || src_h == 0 {
                return None;
            }

            let effective_max = max_dim.max(1);
            let scale = ((effective_max as f32) / (src_w.max(src_h) as f32)).min(1.0);
            let dst_w = ((src_w as f32 * scale).round() as u32).max(1);
            let dst_h = ((src_h as f32 * scale).round() as u32).max(1);

            let conv = wic.CreateFormatConverter().ok()?;
            conv.Initialize(
                &frame,
                &GUID_WICPixelFormat32bppBGRA,
                WICBitmapDitherTypeNone,
                None,
                0.0,
                WICBitmapPaletteTypeCustom,
            )
            .ok()?;

            let stride = dst_w * 4;
            let mut pixels = vec![0u8; (stride * dst_h) as usize];
            if dst_w == src_w && dst_h == src_h {
                conv.CopyPixels(std::ptr::null(), stride, &mut pixels).ok()?;
            } else {
                let scaler = wic.CreateBitmapScaler().ok()?;
                scaler
                    .Initialize(&conv, dst_w, dst_h, WICBitmapInterpolationModeFant)
                    .ok()?;
                scaler
                    .CopyPixels(std::ptr::null(), stride, &mut pixels)
                    .ok()?;
            }
            let palette = extract_quadrant_palette(&pixels, dst_w, dst_h);

            Some(DecodedArtworkCpu {
                pixels,
                width: dst_w,
                height: dst_h,
                palette,
            })
        }
    }

    #[inline]
    pub(in crate::d2d_renderer) fn touch_art_entry(&self, art: &CachedArtwork) {
        let next = self.art_lru_clock.get().wrapping_add(1);
        self.art_lru_clock.set(next);
        art.last_used.set(next);
    }

    pub fn has_artwork(&self, key: &str, hero_res: bool) -> bool {
        let stem = crate::viz_support::artwork_canonical_stem(key);
        if hero_res {
            self.hero_cache.contains_key(&stem)
        } else {
            self.thumb_cache.contains_key(&stem) || self.hero_cache.contains_key(&stem)
        }
    }

    /// Returns `true` when `key` is already cached with decoded dimension `>= min_dim` pixels.
    pub fn has_artwork_min_dim(&self, key: &str, hero_res: bool, min_dim: u32) -> bool {
        self.cached_artwork_max_dim(key, hero_res)
            .is_some_and(|dim| dim >= min_dim)
    }

    /// Alias of [`Self::has_artwork_min_dim`] for clarity when checking hero/uncompressed upgrades.
    #[inline]
    pub fn has_artwork_with_min_dim(&self, key: &str, hero: bool, min_dim: u32) -> bool {
        self.has_artwork_min_dim(key, hero, min_dim)
    }

    /// Returns the cached decoded `max(width, height)` pixel dimension for `key` (by canonical stem),
    /// or `None` if not present in the requested cache tier.
    pub fn cached_artwork_max_dim(&self, key: &str, hero_res: bool) -> Option<u32> {
        let stem = crate::viz_support::artwork_canonical_stem(key);
        let entry = if hero_res {
            self.hero_cache.get(&stem)
        } else {
            self.hero_cache
                .get(&stem)
                .or_else(|| self.thumb_cache.get(&stem))
        };
        entry.map(|c| c.decoded_max_dim)
    }

    pub fn has_fading_artwork(&self) -> bool {
        self.last_art_fade_at
            .is_some_and(|t| t.elapsed() < std::time::Duration::from_millis(200))
    }

    #[cfg(test)]
    pub fn remove_cached_thumb_for_test(&mut self, key: &str) -> bool {
        let stem = crate::viz_support::artwork_canonical_stem(key);
        self.thumb_cache.remove(&stem).is_some()
    }

    #[cfg(test)]
    pub fn is_thumb_fading_for_test(&self, key: &str) -> bool {
        let stem = crate::viz_support::artwork_canonical_stem(key);
        self.thumb_cache
            .get(&stem)
            .and_then(|c| c.fade_in_start)
            .is_some()
    }

    #[inline]
    pub fn artwork_upload_gen(&self) -> u64 {
        self.art_upload_gen
    }

    #[inline]
    pub fn has_active_motion_textures(&self) -> bool {
        !self.motion_textures.is_empty()
    }

    pub fn get_artwork_palette(&self, key: &str) -> Option<[Color; 4]> {
        let stem = crate::viz_support::artwork_canonical_stem(key);
        self.hero_cache
            .get(&stem)
            .or_else(|| self.thumb_cache.get(&stem))
            .map(|c| c.palette)
    }

    pub fn upload_decoded_artwork(
        &mut self,
        key: String,
        decoded_cpu: DecodedArtworkCpu,
        hero_res: bool,
    ) -> bool {
        let stem = crate::viz_support::artwork_canonical_stem(&key);
        let incoming_dim = decoded_cpu.width.max(decoded_cpu.height);

        // No-downgrade guard: never replace a sharper already-cached bitmap (e.g. 384px card or
        // 1400px uncompressed hero) with a smaller tier decode (e.g. 128px list thumb or 720px
        // standard hero) for the same canonical artwork stem!
        if !hero_res {
            if let Some(existing) = self.thumb_cache.get(&stem) {
                if existing.decoded_max_dim > incoming_dim {
                    self.touch_art_entry(existing);
                    return true;
                }
            }
        } else if let Some(existing) = self.hero_cache.get(&stem) {
            if existing.decoded_max_dim > incoming_dim {
                self.touch_art_entry(existing);
                return true;
            }
        }

        let already_visible =
            self.thumb_cache.contains_key(&stem) || self.hero_cache.contains_key(&stem);
        self.art_upload_gen = self.art_upload_gen.wrapping_add(1);
        let is_brand_new = self.seen_art_stems.insert(stem.clone()) && !already_visible;
        if self.seen_art_stems.len() > 4096 {
            let tc = &self.thumb_cache;
            let hc = &self.hero_cache;
            self.seen_art_stems
                .retain(|s| tc.contains_key(s) || hc.contains_key(s));
        }

        let stride = decoded_cpu.width * 4;
        let (bitmap, brush) = unsafe {
            let props = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_IGNORE,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                bitmapOptions: D2D1_BITMAP_OPTIONS_NONE,
                colorContext: std::mem::ManuallyDrop::new(None),
            };
            let Ok(bmp) = self.dc.CreateBitmap(
                D2D_SIZE_U {
                    width: decoded_cpu.width,
                    height: decoded_cpu.height,
                },
                Some(decoded_cpu.pixels.as_ptr() as *const c_void),
                stride,
                &props,
            ) else {
                return false;
            };
            let b_props = D2D1_BITMAP_BRUSH_PROPERTIES1 {
                extendModeX: D2D1_EXTEND_MODE_CLAMP,
                extendModeY: D2D1_EXTEND_MODE_CLAMP,
                interpolationMode: D2D1_INTERPOLATION_MODE_LINEAR,
            };
            let Ok(bbrush) = self.dc.CreateBitmapBrush(&bmp, Some(&b_props), None) else {
                return false;
            };
            (bmp, bbrush)
        };

        let now = std::time::Instant::now();
        if is_brand_new {
            self.last_art_fade_at = Some(now);
        }
        let stamp = self.art_lru_clock.get().wrapping_add(1);
        self.art_lru_clock.set(stamp);
        let cached = CachedArtwork {
            bitmap,
            brush,
            width: decoded_cpu.width,
            height: decoded_cpu.height,
            decoded_max_dim: incoming_dim,
            palette: decoded_cpu.palette,
            fade_in_start: is_brand_new.then_some(now),
            last_used: Cell::new(stamp),
        };

        if hero_res {
            let max_heroes = if self.aggressive_memory_release { 8 } else { 24 };
            if !self.hero_cache.contains_key(&stem) {
                while self.hero_cache.len() >= max_heroes {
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
            }
            if self.mesh_last_art_stem == stem {
                self.mesh_last_bake_at = None;
            }
            self.hero_cache.insert(stem, cached);
        } else {
            let max_thumbs = if self.aggressive_memory_release { 84 } else { 220 };
            if !self.thumb_cache.contains_key(&stem) {
                while self.thumb_cache.len() >= max_thumbs {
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
            }
            if self.mesh_last_art_stem == stem {
                self.mesh_last_bake_at = None;
            }
            self.thumb_cache.insert(stem, cached);
        }
        self.gpu_staging_dirty = true;
        true
    }

    pub fn insert_artwork_bytes(&mut self, key: String, bytes: &[u8], hero_res: bool) -> bool {
        self.insert_artwork_bytes_with_override(key, bytes, hero_res, None)
    }

    /// Decodes and uploads artwork bytes, honoring an optional `max_dim_override` (up to
    /// [`MAX_UNCOMPRESSED_HERO_DECODE_DIM`] = `1400` for uncompressed Lyrics covers) while keeping
    /// default `Hero` (`720`/`512`) and `Card` (`384`/`256`) ceilings unchanged when `None`.
    pub fn insert_artwork_bytes_with_override(
        &mut self,
        key: String,
        bytes: &[u8],
        hero_res: bool,
        max_dim_override: Option<u32>,
    ) -> bool {
        let max_dim = if hero_res {
            self.resolve_hero_decode_dim(max_dim_override)
        } else {
            match max_dim_override {
                Some(dim) if dim > 0 => dim.clamp(64, MAX_UNCOMPRESSED_HERO_DECODE_DIM),
                _ => Self::decode_dim_for_tier(ArtworkSizeTier::Card, self.aggressive_memory_release),
            }
        };
        self.insert_artwork_bytes_for_dim(key, bytes, hero_res, max_dim)
    }

    pub fn insert_artwork_bytes_for_dim(
        &mut self,
        key: String,
        bytes: &[u8],
        hero_res: bool,
        max_dim: u32,
    ) -> bool {
        let Some(decoded) =
            Self::decode_artwork_pixels_cpu(bytes, max_dim.clamp(64, MAX_UNCOMPRESSED_HERO_DECODE_DIM))
        else {
            return false;
        };
        self.upload_decoded_artwork(key, decoded, hero_res)
    }

    /// Returns a cached vertical alpha-fade linear gradient brush (`1.0 -> 0.0` with smooth
    /// falloff in `D2D1_GAMMA_1_0` + `CLAMP`) used as a `PushLayer` `opacityBrush` for Cover Flow
    /// mirror reflections (`0` COM allocations per frame after warm-up).
    pub(in crate::d2d_renderer) fn get_or_create_cover_flow_refl_mask(
        &self,
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
    ) -> Option<ID2D1LinearGradientBrush> {
        const KEY: (u8, u64) = (2u8, 0);
        unsafe {
            if let Some(brush) = self.linear_grad_cache.borrow_mut().get_touch(&KEY).cloned() {
                brush.SetStartPoint(pt2(x0, y0));
                brush.SetEndPoint(pt2(x1, y1));
                brush.SetOpacity(1.0);
                brush.SetTransform(&Matrix3x2::identity());
                return Some(brush);
            }
            let stop = |position: f32, a: f32| D2D1_GRADIENT_STOP {
                position,
                color: D2D1_COLOR_F {
                    r: 1.0,
                    g: 1.0,
                    b: 1.0,
                    a,
                },
            };
            let stops = [
                stop(0.00, 1.00),
                stop(0.24, 0.56),
                stop(0.54, 0.20),
                stop(0.82, 0.04),
                stop(1.00, 0.00),
            ];
            let coll = ID2D1RenderTarget::CreateGradientStopCollection(
                &self.dc,
                &stops,
                D2D1_GAMMA_1_0,
                D2D1_EXTEND_MODE_CLAMP,
            )
            .ok()?;
            let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                startPoint: pt2(x0, y0),
                endPoint: pt2(x1, y1),
            };
            let grad = self.dc.CreateLinearGradientBrush(&props, None, &coll).ok()?;
            self.linear_grad_cache
                .borrow_mut()
                .insert(KEY, grad.clone(), LINEAR_GRAD_CACHE_CAP);
            Some(grad)
        }
    }

    #[inline]
    fn cover_flow_sleeve_transform(rect: RectF, tilt_skew_y: f32, scale_x: f32) -> Matrix3x2 {
        let cx = rect.center_x();
        let sx = scale_x.clamp(0.35, 1.25);
        let sk = tilt_skew_y.clamp(-0.42, 0.42);
        Matrix3x2 {
            M11: sx,
            M12: sk,
            M21: 0.0,
            M22: 1.0,
            M31: cx * (1.0 - sx),
            M32: -cx * sk,
        }
    }

    /// Draws only the glossy inverted mirror reflection of a Cover Flow sleeve (Pass 1 of 2-pass
    /// Cover Flow rendering so translucent reflections never paint over adjacent opaque sleeves).
    /// Fades strictly to true transparency (`alpha -> 0.0`) via a `PushLayer` `opacityBrush` tilted
    /// parallel to the sleeve's bottom edge — zero opaque background-colored fade rectangles.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_cover_flow_sleeve_reflection(
        &self,
        art_url: Option<&str>,
        rect: RectF,
        tilt_skew_y: f32,
        scale_x: f32,
        dim_alpha: f32,
        reflection_alpha: f32,
        is_center: bool,
    ) {
        if rect.w <= 2.0 || rect.h <= 2.0 {
            return;
        }
        let refl_peak =
            (reflection_alpha * if self.light_mode { 0.34 } else { 0.46 }).clamp(0.0, 0.58);
        if refl_peak <= 0.015 {
            return;
        }
        let radius = if is_center { 12.0 } else { 9.0 };
        let sleeve_xf = Self::cover_flow_sleeve_transform(rect, tilt_skew_y, scale_x);
        let mut saved_xf = Matrix3x2::identity();
        unsafe {
            self.dc.GetTransform(&mut saved_xf);
        }
        let composed_sleeve_xf = mat3x2_mul(&sleeve_xf, &saved_xf);

        let refl_gap = 1.5;
        let refl_top = rect.bottom() + refl_gap;
        let refl_h = (rect.h * 0.42).clamp(24.0, rect.h);
        let refl_full_rect = RectF::new(rect.x, refl_top, rect.w, rect.h);
        let refl_bounds = RectF::new(rect.x - 1.0, refl_top - 1.0, rect.w + 2.0, refl_h + 2.0);
        unsafe {
            self.dc.SetTransform(&composed_sleeve_xf);
        }
        if let Some(mask_brush) = self.get_or_create_cover_flow_refl_mask(
            rect.x,
            refl_top,
            rect.x,
            refl_top + refl_h,
        ) {
            if let Ok(opacity_brush) = mask_brush.cast() {
                let cached_art = art_url
                    .filter(|u| !u.is_empty())
                    .and_then(|u| self.lookup_cached_artwork(u, is_center));
                let art_fade_mul = cached_art
                    .as_ref()
                    .and_then(|(_, art)| Self::artwork_fade_mul(art))
                    .unwrap_or(1.0);
                let layer_opacity = (refl_peak * art_fade_mul).clamp(0.0, 1.0);
                if layer_opacity > 0.005 {
                    unsafe {
                        let lp = D2D1_LAYER_PARAMETERS1 {
                            contentBounds: to_d2d_rect(refl_bounds),
                            geometricMask: std::mem::ManuallyDrop::new(None),
                            maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                            maskTransform: Matrix3x2::identity(),
                            opacity: layer_opacity,
                            opacityBrush: std::mem::ManuallyDrop::new(Some(opacity_brush)),
                            layerOptions: D2D1_LAYER_OPTIONS1_NONE,
                        };
                        self.dc.PushLayer(&lp, None);

                        if let Some((_, art)) = cached_art {
                            self.touch_art_entry(art);
                            let fw = (art.width as f32).max(1.0);
                            let fh = (art.height as f32).max(1.0);
                            let scale = (rect.w / fw).max(rect.h / fh);
                            let draw_w = fw * scale;
                            let draw_h = fh * scale;
                            let tx = rect.x + (rect.w - draw_w) * 0.5;
                            // Flip vertically so the exact bottom of the center-cropped cover
                            // aligns flush at `refl_top` right below the sleeve bottom edge.
                            let ty_refl = refl_top + (rect.h + draw_h) * 0.5;
                            art.brush.SetOpacity(1.0);
                            art.brush.SetTransform(&Matrix3x2 {
                                M11: scale,
                                M12: 0.0,
                                M21: 0.0,
                                M22: -scale,
                                M31: tx,
                                M32: ty_refl,
                            });
                            self.fill_continuous_rounded_rect_with_brush(
                                refl_full_rect,
                                radius,
                                &art.brush,
                            );
                        } else {
                            self.fill_rounded_rect(refl_full_rect, radius, Theme::bg_elevated());
                        }
                        if dim_alpha > 0.01 {
                            self.fill_rounded_rect(
                                refl_full_rect,
                                radius,
                                if self.light_mode {
                                    Color::rgba(
                                        255,
                                        255,
                                        255,
                                        (dim_alpha * 0.45).clamp(0.0, 0.50),
                                    )
                                } else {
                                    Color::rgba(6, 6, 10, (dim_alpha * 0.85).clamp(0.0, 0.80))
                                },
                            );
                        }
                        self.dc.PopLayer();
                        let _ = std::mem::ManuallyDrop::into_inner(lp.opacityBrush);
                    }
                }
            }
        }
        unsafe {
            self.dc.SetTransform(&saved_xf);
        }
    }

    /// Draws only the opaque 2.5D tilted album sleeve body (Pass 2 of 2-pass Cover Flow rendering).
    #[allow(clippy::too_many_arguments)]
    pub fn draw_cover_flow_sleeve_body(
        &self,
        art_url: Option<&str>,
        rect: RectF,
        tilt_skew_y: f32,
        scale_x: f32,
        dim_alpha: f32,
        is_center: bool,
    ) {
        if rect.w <= 2.0 || rect.h <= 2.0 {
            return;
        }
        let radius = if is_center { 12.0 } else { 9.0 };
        let sleeve_xf = Self::cover_flow_sleeve_transform(rect, tilt_skew_y, scale_x);
        let mut saved_xf = Matrix3x2::identity();
        unsafe {
            self.dc.GetTransform(&mut saved_xf);
            let composed_sleeve_xf = mat3x2_mul(&sleeve_xf, &saved_xf);
            self.dc.SetTransform(&composed_sleeve_xf);
        }
        let shadow_dx = if tilt_skew_y.abs() < 0.02 {
            0.0
        } else if tilt_skew_y > 0.0 {
            3.0
        } else {
            -3.0
        };
        let shadow_off = if is_center { 3.0 } else { 2.0 };
        self.fill_rounded_rect(
            RectF::new(
                rect.x + shadow_dx - if is_center { 2.0 } else { 1.0 },
                rect.y + shadow_off,
                rect.w + if is_center { 4.0 } else { 2.0 },
                rect.h,
            ),
            radius + 1.0,
            Color::rgba(
                0,
                0,
                0,
                if self.light_mode {
                    if is_center { 0.16 } else { 0.10 }
                } else if is_center {
                    0.42
                } else {
                    0.28
                },
            ),
        );
        let drew = art_url
            .filter(|u| !u.is_empty())
            .is_some_and(|u| self.draw_rounded_artwork(u, is_center, rect, radius, 1.0));
        if !drew {
            self.fill_rounded_rect(rect, radius, Theme::bg_elevated());
            self.draw_icon(
                SfIcon::Albums,
                rect.inset(rect.w * 0.32, rect.h * 0.32),
                Theme::text_muted(),
            );
        }
        if dim_alpha > 0.01 {
            self.fill_rounded_rect(
                rect,
                radius,
                if self.light_mode {
                    Color::rgba(255, 255, 255, (dim_alpha * 0.55).clamp(0.0, 0.55))
                } else {
                    Color::rgba(6, 6, 10, dim_alpha.clamp(0.0, 0.85))
                },
            );
        }
        self.stroke_rounded_rect(
            rect,
            radius,
            if self.light_mode {
                if is_center {
                    Color::rgba(0, 0, 0, 0.18)
                } else {
                    Color::rgba(0, 0, 0, 0.10)
                }
            } else if is_center {
                Color::rgba(255, 255, 255, 0.28)
            } else {
                Color::rgba(255, 255, 255, 0.12)
            },
            if is_center { 1.3 } else { 1.0 },
        );
        unsafe {
            self.dc.SetTransform(&saved_xf);
        }
    }

    /// Draws a classic Apple Cover Flow 2.5D tilted album sleeve with subtle side shading
    /// and a glossy inverted mirror reflection fading cleanly to true transparency (`alpha -> 0.0`).
    #[allow(clippy::too_many_arguments)]
    pub fn draw_cover_flow_sleeve(
        &self,
        art_url: Option<&str>,
        rect: RectF,
        tilt_skew_y: f32,
        scale_x: f32,
        dim_alpha: f32,
        reflection_alpha: f32,
        is_center: bool,
    ) {
        self.draw_cover_flow_sleeve_reflection(
            art_url,
            rect,
            tilt_skew_y,
            scale_x,
            dim_alpha,
            reflection_alpha,
            is_center,
        );
        self.draw_cover_flow_sleeve_body(art_url, rect, tilt_skew_y, scale_x, dim_alpha, is_center);
    }

    pub(in crate::d2d_renderer) fn lookup_cached_artwork(&self, key: &str, hero_res: bool) -> Option<(String, &CachedArtwork)> {
        let key = key.trim();
        if key.is_empty() {
            return None;
        }
        let stem = crate::viz_support::artwork_canonical_stem(key);
        let art = if hero_res {
            self.hero_cache
                .get(&stem)
                .or_else(|| self.thumb_cache.get(&stem))
        } else {
            self.thumb_cache
                .get(&stem)
                .or_else(|| self.hero_cache.get(&stem))
        }?;
        Some((stem, art))
    }

    #[inline]
    pub(in crate::d2d_renderer) fn artwork_fade_mul(art: &CachedArtwork) -> Option<f32> {
        let t0 = art.fade_in_start?;
        let u = (t0.elapsed().as_secs_f32() / 0.18).clamp(0.0, 1.0);
        if u < 0.999 {
            let inv = 1.0 - u;
            Some(0.08 + 0.92 * (1.0 - inv * inv * inv))
        } else {
            None
        }
    }

    pub(in crate::d2d_renderer) fn paint_cached_artwork_entry(
        &self,
        art: &CachedArtwork,
        rect: RectF,
        radius: f32,
        final_opacity: f32,
    ) {
        let final_opacity = final_opacity.clamp(0.0, 1.0);
        unsafe {
            // Uniform aspect-preserving center-crop cover fill (prevents stretching 1:1 covers into 16:9 heroes!)
            let fw = (art.width as f32).max(1.0);
            let fh = (art.height as f32).max(1.0);
            let scale = (rect.w / fw).max(rect.h / fh);
            let draw_w = fw * scale;
            let draw_h = fh * scale;
            let tx = rect.x + (rect.w - draw_w) * 0.5;
            let ty = rect.y + (rect.h - draw_h) * 0.5;
            art.brush.SetOpacity(final_opacity);
            art.brush.SetTransform(&Matrix3x2 {
                M11: scale,
                M12: 0.0,
                M21: 0.0,
                M22: scale,
                M31: tx,
                M32: ty,
            });

            self.fill_continuous_rounded_rect_with_brush(rect, radius, &art.brush);
        }
    }

    pub fn draw_rounded_artwork(
        &self,
        key: &str,
        hero_res: bool,
        rect: RectF,
        radius: f32,
        opacity: f32,
    ) -> bool {
        let Some((_, art)) = self.lookup_cached_artwork(key, hero_res) else {
            return false;
        };
        self.touch_art_entry(art);
        if rect.w <= 1.0 || rect.h <= 1.0 || opacity <= 0.001 {
            return true;
        }

        // Smooth 180ms cubic ease-out fade-in ONLY on brand-new unseen covers;
        // already-cached or resolution-upgraded covers render at full opacity with ZERO black frame!
        let fade_mul = if let Some(fm) = Self::artwork_fade_mul(art) {
            let placeholder_bg = if self.light_mode {
                Theme::LIGHT_BG_ELEVATED
            } else {
                Theme::BG_ELEVATED
            };
            self.fill_rounded_rect(rect, radius, placeholder_bg);
            fm
        } else {
            1.0
        };
        self.paint_cached_artwork_entry(art, rect, radius, opacity * fade_mul);
        true
    }

    /// Underlay-aware artwork renderer eliminating dark `Theme::BG_ELEVATED` flashes during
    /// non-AM album/playlist hero transitions (where card thumbnail and detail hero URLs have
    /// distinct CDN hosts or canonical stems).
    ///
    /// - If `primary` is cached and currently inside its 180ms `fade_in_start` window AND a
    ///   different-stem `fallback` is cached: draws `fallback` at full `opacity` underneath (with
    ///   NO dark `Theme::BG_ELEVATED` dip!) and crossfades `primary` smoothly on top.
    /// - If `primary` is not yet cached, falls back seamlessly to `fallback` at full `opacity`.
    /// - Returns `true` if either `primary` or `fallback` drew; returns `false` only when neither
    ///   is cached so the caller can render its placeholder.
    pub fn draw_rounded_artwork_with_underlay(
        &self,
        primary: Option<&str>,
        fallback: Option<&str>,
        hero_res: bool,
        rect: RectF,
        radius: f32,
        opacity: f32,
    ) -> bool {
        let prim_hit = primary.and_then(|p| self.lookup_cached_artwork(p, hero_res));
        let fb_hit = fallback.and_then(|fb| self.lookup_cached_artwork(fb, hero_res));

        if let Some((p_stem, p_art)) = prim_hit {
            self.touch_art_entry(p_art);
            if rect.w <= 1.0 || rect.h <= 1.0 || opacity <= 0.001 {
                return true;
            }
            if let Some(fade_mul) = Self::artwork_fade_mul(p_art) {
                if let Some((fb_stem, fb_art)) = fb_hit {
                    if fb_stem != p_stem {
                        self.touch_art_entry(fb_art);
                        // Paint cached fallback underlay at full opacity (skipping dark BG_ELEVATED!)
                        // and crossfade the newly-uploaded high-res primary seamlessly on top.
                        self.paint_cached_artwork_entry(fb_art, rect, radius, opacity);
                        self.paint_cached_artwork_entry(p_art, rect, radius, opacity * fade_mul);
                        return true;
                    }
                }
                let placeholder_bg = if self.light_mode {
                    Theme::LIGHT_BG_ELEVATED
                } else {
                    Theme::BG_ELEVATED
                };
                self.fill_rounded_rect(rect, radius, placeholder_bg);
                self.paint_cached_artwork_entry(p_art, rect, radius, opacity * fade_mul);
            } else {
                self.paint_cached_artwork_entry(p_art, rect, radius, opacity);
            }
            return true;
        }

        if let Some((_, fb_art)) = fb_hit {
            self.touch_art_entry(fb_art);
            if rect.w <= 1.0 || rect.h <= 1.0 || opacity <= 0.001 {
                return true;
            }
            let fade_mul = if let Some(fm) = Self::artwork_fade_mul(fb_art) {
                let placeholder_bg = if self.light_mode {
                    Theme::LIGHT_BG_ELEVATED
                } else {
                    Theme::BG_ELEVATED
                };
                self.fill_rounded_rect(rect, radius, placeholder_bg);
                fm
            } else {
                1.0
            };
            self.paint_cached_artwork_entry(fb_art, rect, radius, opacity * fade_mul);
            return true;
        }

        false
    }

    pub fn invalidate_motion_texture(&mut self, key: &str) {
        if self.motion_textures.remove(key).is_some() {
            self.gpu_staging_dirty = true;
        }
    }

    #[cfg(feature = "full-app")]
    pub(in crate::d2d_renderer) fn evict_motion_textures_if_full(&mut self, incoming_key: &str) {
        if self.motion_textures.contains_key(incoming_key) {
            return;
        }
        while self.motion_textures.len() >= MOTION_TEXTURE_LRU_CAP {
            if let Some(evict_k) = self
                .motion_textures
                .iter()
                .min_by_key(|(_, v)| v.last_used_frame)
                .map(|(k, _)| k.clone())
            {
                self.motion_textures.remove(&evict_k);
            } else {
                break;
            }
        }
    }

    /// Opacity-aware alias for [`D2DRenderer::draw_motion_artwork`] for smooth static-to-motion
    /// crossfades.
    #[cfg(feature = "full-app")]
    pub fn draw_motion_artwork_alpha(
        &mut self,
        frame: &crate::motion_art::MotionFrameSnapshot,
        rect: RectF,
        radius: f32,
        opacity: f32,
    ) -> bool {
        self.draw_motion_artwork(frame, rect, radius, opacity)
    }

    /// Returns how many DXVA ping-pong surface slots (0..=2) are currently cached for `key`.
    pub fn motion_dxgi_cached_slot_count(&self, key: &str) -> usize {
        self.motion_textures
            .get(key)
            .map(|e| e.dxgi_slots.iter().filter(|s| s.is_some()).count())
            .unwrap_or(0)
    }

    /// Zero-copy DXGI (`CreateBitmapFromDxgiSurface`, 2-slot ping-pong cache matching double-buffered
    /// DXVA `out_tex`) or target-resolution CPU-fallback (`CopyFromMemory`) renderer for
    /// `MotionFrameSnapshot` with a bounded 28-entry LRU cache, `LINEAR` aspect-fill scaling, and zero `PushLayer`.
    #[cfg(feature = "full-app")]
    pub fn draw_motion_artwork(
        &mut self,
        frame: &crate::motion_art::MotionFrameSnapshot,
        rect: RectF,
        radius: f32,
        opacity: f32,
    ) -> bool {
        let a = opacity.clamp(0.0, 1.0);
        if a <= 0.005 || rect.w <= 1.0 || rect.h <= 1.0 || frame.width == 0 || frame.height == 0 {
            return false;
        }

        self.motion_lru_clock = self.motion_lru_clock.wrapping_add(1);
        let touch_stamp = self.motion_lru_clock;
        let mut used_dxva = false;

        // 1. Zero-copy DXVA GPU surface path (check BEFORE `frame.bgra.len()` because DXVA frames
        //    intentionally leave `bgra` empty to avoid CPU RAM waste!).
        if let Some(ref dxgi_tex) = frame.dxgi_texture {
            let tex_ptr = dxgi_tex.as_raw() as usize;
            let mut hit_new_seq = false;
            let cache_hit = if let Some(entry) = self.motion_textures.get_mut(&frame.key) {
                let matched_idx = entry.dxgi_slots.iter().position(|slot_opt| {
                    slot_opt.as_ref().is_some_and(|s| {
                        s.dxgi_tex_ptr == tex_ptr
                            && s.width == frame.width
                            && s.height == frame.height
                    })
                });
                if let Some(idx) = matched_idx {
                    entry.active_dxgi_slot = Some(idx);
                    entry.dxgi_next_replace = 1 - idx;
                    entry.last_used_frame = touch_stamp;
                    if entry.cached_seq != frame.frame_seq {
                        entry.cached_seq = frame.frame_seq;
                        hit_new_seq = true;
                    }
                    true
                } else {
                    false
                }
            } else {
                false
            };

            if cache_hit {
                if hit_new_seq {
                    self.bump_stat(|st| st.motion_dxva_frames += 1);
                }
                used_dxva = true;
            } else {
                let wrapped = unsafe {
                    dxgi_tex.cast::<IDXGISurface>().ok().and_then(|surface| {
                        let make_props = |alpha_mode| D2D1_BITMAP_PROPERTIES1 {
                            pixelFormat: D2D1_PIXEL_FORMAT {
                                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                                alphaMode: alpha_mode,
                            },
                            dpiX: 96.0,
                            dpiY: 96.0,
                            bitmapOptions: D2D1_BITMAP_OPTIONS_NONE,
                            colorContext: std::mem::ManuallyDrop::new(None),
                        };
                        let bmp = self
                            .dc
                            .CreateBitmapFromDxgiSurface(
                                &surface,
                                Some(&make_props(D2D1_ALPHA_MODE_IGNORE)),
                            )
                            .or_else(|_| {
                                self.dc.CreateBitmapFromDxgiSurface(
                                    &surface,
                                    Some(&make_props(D2D1_ALPHA_MODE_PREMULTIPLIED)),
                                )
                            })
                            .ok()?;
                        let b_props = D2D1_BITMAP_BRUSH_PROPERTIES1 {
                            extendModeX: D2D1_EXTEND_MODE_CLAMP,
                            extendModeY: D2D1_EXTEND_MODE_CLAMP,
                            interpolationMode: D2D1_INTERPOLATION_MODE_LINEAR,
                        };
                        let bbrush = self.dc.CreateBitmapBrush(&bmp, Some(&b_props), None).ok()?;
                        Some((bmp, bbrush))
                    })
                };
                if let Some((bmp, bbrush)) = wrapped {
                    let new_slot = MotionDxgiSlot {
                        dxgi_tex_ptr: tex_ptr,
                        width: frame.width,
                        height: frame.height,
                        _bitmap: bmp,
                        brush: bbrush,
                        _dxgi_tex_keepalive: dxgi_tex.clone(),
                    };
                    if let Some(entry) = self.motion_textures.get_mut(&frame.key) {
                        // Prefer an empty slot first (for 2-slot ping-pong warmup), else replace the LRU slot
                        let target_idx = if entry.dxgi_slots[0].is_none() {
                            0
                        } else if entry.dxgi_slots[1].is_none() {
                            1
                        } else {
                            entry.dxgi_next_replace & 1
                        };
                        entry.dxgi_slots[target_idx] = Some(new_slot);
                        entry.active_dxgi_slot = Some(target_idx);
                        entry.dxgi_next_replace = 1 - target_idx;
                        entry.cpu_surface = None;
                        entry.cached_seq = frame.frame_seq;
                        entry.last_used_frame = touch_stamp;
                        entry.last_bgra_arc = None;
                    } else {
                        self.evict_motion_textures_if_full(&frame.key);
                        self.motion_textures.insert(
                            frame.key.clone(),
                            MotionTextureEntry {
                                dxgi_slots: [Some(new_slot), None],
                                dxgi_next_replace: 1,
                                active_dxgi_slot: Some(0),
                                cpu_surface: None,
                                cached_seq: frame.frame_seq,
                                last_used_frame: touch_stamp,
                                last_bgra_arc: None,
                            },
                        );
                    }
                    self.gpu_staging_dirty = true;
                    self.bump_stat(|st| st.motion_dxva_frames += 1);
                    used_dxva = true;
                }
            }
        }

        // 2. Target-resolution CPU fallback path (`CopyFromMemory` / initial `CreateBitmap` upload).
        if !used_dxva {
            let need_bytes = (frame.width as usize)
                .saturating_mul(frame.height as usize)
                .saturating_mul(4);
            if frame.bgra.len() < need_bytes {
                return false;
            }

            let need_recreate = self
                .motion_textures
                .get(&frame.key)
                .map(|entry| match entry.cpu_surface {
                    Some((_, _, w, h)) => w != frame.width || h != frame.height,
                    None => true,
                })
                .unwrap_or(true);

            if need_recreate {
                self.evict_motion_textures_if_full(&frame.key);
                unsafe {
                    let props = D2D1_BITMAP_PROPERTIES1 {
                        pixelFormat: D2D1_PIXEL_FORMAT {
                            format: DXGI_FORMAT_B8G8R8A8_UNORM,
                            alphaMode: D2D1_ALPHA_MODE_IGNORE,
                        },
                        dpiX: 96.0,
                        dpiY: 96.0,
                        bitmapOptions: D2D1_BITMAP_OPTIONS_NONE,
                        colorContext: std::mem::ManuallyDrop::new(None),
                    };
                    let Ok(bmp) = self.dc.CreateBitmap(
                        D2D_SIZE_U {
                            width: frame.width,
                            height: frame.height,
                        },
                        Some(frame.bgra.as_ptr() as *const c_void),
                        frame.width * 4,
                        &props,
                    ) else {
                        return false;
                    };
                    let b_props = D2D1_BITMAP_BRUSH_PROPERTIES1 {
                        extendModeX: D2D1_EXTEND_MODE_CLAMP,
                        extendModeY: D2D1_EXTEND_MODE_CLAMP,
                        interpolationMode: D2D1_INTERPOLATION_MODE_LINEAR,
                    };
                    let Ok(bbrush) = self.dc.CreateBitmapBrush(&bmp, Some(&b_props), None) else {
                        return false;
                    };
                    self.motion_textures.insert(
                        frame.key.clone(),
                        MotionTextureEntry {
                            dxgi_slots: [None, None],
                            dxgi_next_replace: 0,
                            active_dxgi_slot: None,
                            cpu_surface: Some((bmp, bbrush, frame.width, frame.height)),
                            cached_seq: frame.frame_seq,
                            last_used_frame: touch_stamp,
                            last_bgra_arc: Some(std::sync::Arc::clone(&frame.bgra)),
                        },
                    );
                    self.gpu_staging_dirty = true;
                    self.bump_stat(|st| {
                        st.motion_copy_from_memory_bytes += need_bytes as u64;
                        st.motion_cpu_fallback_frames += 1;
                    });
                }
            } else if let Some(entry) = self.motion_textures.get_mut(&frame.key) {
                entry.last_used_frame = touch_stamp;
                entry.dxgi_slots = [None, None];
                entry.active_dxgi_slot = None;
                let bgra_changed = !entry
                    .last_bgra_arc
                    .as_ref()
                    .is_some_and(|prev| std::sync::Arc::ptr_eq(prev, &frame.bgra));
                if entry.cached_seq != frame.frame_seq || bgra_changed {
                    if let Some((ref bmp, _, _, _)) = entry.cpu_surface {
                        unsafe {
                            let dst_u = D2D_RECT_U {
                                left: 0,
                                top: 0,
                                right: frame.width,
                                bottom: frame.height,
                            };
                            let _ = bmp.CopyFromMemory(
                                Some(&dst_u),
                                frame.bgra.as_ptr() as *const c_void,
                                frame.width * 4,
                            );
                        }
                    }
                    entry.cached_seq = frame.frame_seq;
                    entry.last_bgra_arc = Some(std::sync::Arc::clone(&frame.bgra));
                    self.bump_stat(|st| {
                        st.motion_copy_from_memory_bytes += need_bytes as u64;
                        st.motion_cpu_fallback_frames += 1;
                    });
                }
            }
        }

        let Some(entry) = self.motion_textures.get(&frame.key) else {
            return false;
        };
        let Some((brush, fw, fh)) = entry
            .active_dxgi_slot
            .and_then(|idx| entry.dxgi_slots[idx].as_ref())
            .map(|s| (&s.brush, (s.width as f32).max(1.0), (s.height as f32).max(1.0)))
            .or_else(|| {
                entry
                    .cpu_surface
                    .as_ref()
                    .map(|(_, b, w, h)| (b, (*w as f32).max(1.0), (*h as f32).max(1.0)))
            })
        else {
            return false;
        };
        let scale = (rect.w / fw).max(rect.h / fh);
        let draw_w = fw * scale;
        let draw_h = fh * scale;
        let tx = rect.x + (rect.w - draw_w) * 0.5;
        let ty = rect.y + (rect.h - draw_h) * 0.5;

        unsafe {
            brush.SetOpacity(a);
            brush.SetTransform(&Matrix3x2 {
                M11: scale,
                M12: 0.0,
                M21: 0.0,
                M22: scale,
                M31: tx,
                M32: ty,
            });
            self.fill_continuous_rounded_rect_with_brush(rect, radius, brush);
        }
        true
    }

    /// Uploads (or updates in-place via `CopyFromMemory`) a decoded BGRA8 video frame and draws it
    /// aspect-fit (letterboxed) inside `rect` using continuous-curvature squircle rounding (or crisp
    /// edges when `radius <= 0.0`). Returns the exact fitted video rectangle on screen.
    #[cfg(feature = "full-app")]
    pub fn draw_bgra_video_frame(
        &mut self,
        cache_key: &str,
        width: u32,
        height: u32,
        frame_seq: u64,
        bgra: &std::sync::Arc<Vec<u8>>,
        rect: RectF,
        radius: f32,
        opacity: f32,
    ) -> Option<RectF> {
        let a = opacity.clamp(0.0, 1.0);
        if a <= 0.005 || rect.w <= 1.0 || rect.h <= 1.0 || width == 0 || height == 0 {
            return None;
        }
        let need_bytes = (width as usize)
            .saturating_mul(height as usize)
            .saturating_mul(4);
        if bgra.len() < need_bytes {
            return None;
        }

        self.motion_lru_clock = self.motion_lru_clock.wrapping_add(1);
        let touch_stamp = self.motion_lru_clock;

        let need_recreate = self
            .motion_textures
            .get(cache_key)
            .map(|entry| match entry.cpu_surface {
                Some((_, _, w, h)) => w != width || h != height,
                None => true,
            })
            .unwrap_or(true);

        if need_recreate {
            self.evict_motion_textures_if_full(cache_key);
            unsafe {
                let props = D2D1_BITMAP_PROPERTIES1 {
                    pixelFormat: D2D1_PIXEL_FORMAT {
                        format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        alphaMode: D2D1_ALPHA_MODE_IGNORE,
                    },
                    dpiX: 96.0,
                    dpiY: 96.0,
                    bitmapOptions: D2D1_BITMAP_OPTIONS_NONE,
                    colorContext: std::mem::ManuallyDrop::new(None),
                };
                let Ok(bmp) = self.dc.CreateBitmap(
                    D2D_SIZE_U { width, height },
                    Some(bgra.as_ptr() as *const c_void),
                    width * 4,
                    &props,
                ) else {
                    return None;
                };
                let b_props = D2D1_BITMAP_BRUSH_PROPERTIES1 {
                    extendModeX: D2D1_EXTEND_MODE_CLAMP,
                    extendModeY: D2D1_EXTEND_MODE_CLAMP,
                    interpolationMode: D2D1_INTERPOLATION_MODE_LINEAR,
                };
                let Ok(bbrush) = self.dc.CreateBitmapBrush(&bmp, Some(&b_props), None) else {
                    return None;
                };
                self.motion_textures.insert(
                    cache_key.to_string(),
                    MotionTextureEntry {
                        dxgi_slots: [None, None],
                        dxgi_next_replace: 0,
                        active_dxgi_slot: None,
                        cpu_surface: Some((bmp, bbrush, width, height)),
                        cached_seq: frame_seq,
                        last_used_frame: touch_stamp,
                        last_bgra_arc: Some(std::sync::Arc::clone(bgra)),
                    },
                );
            }
        } else if let Some(entry) = self.motion_textures.get_mut(cache_key) {
            entry.last_used_frame = touch_stamp;
            let bgra_changed = !entry
                .last_bgra_arc
                .as_ref()
                .is_some_and(|prev| std::sync::Arc::ptr_eq(prev, bgra));
            if entry.cached_seq != frame_seq || bgra_changed {
                if let Some((ref bmp, _, _, _)) = entry.cpu_surface {
                    unsafe {
                        let dst_u = D2D_RECT_U {
                            left: 0,
                            top: 0,
                            right: width,
                            bottom: height,
                        };
                        let _ = bmp.CopyFromMemory(
                            Some(&dst_u),
                            bgra.as_ptr() as *const c_void,
                            width * 4,
                        );
                    }
                }
                entry.cached_seq = frame_seq;
                entry.last_bgra_arc = Some(std::sync::Arc::clone(bgra));
            }
        }

        let Some(entry) = self.motion_textures.get(cache_key) else {
            return None;
        };
        let Some((_, ref brush, fw_u, fh_u)) = entry.cpu_surface else {
            return None;
        };
        let fw = (fw_u as f32).max(1.0);
        let fh = (fh_u as f32).max(1.0);
        let scale = (rect.w / fw).min(rect.h / fh);
        let draw_w = fw * scale;
        let draw_h = fh * scale;
        let tx = rect.x + (rect.w - draw_w) * 0.5;
        let ty = rect.y + (rect.h - draw_h) * 0.5;
        let fit_rect = RectF::new(tx, ty, draw_w, draw_h);

        unsafe {
            brush.SetOpacity(a);
            brush.SetTransform(&Matrix3x2 {
                M11: scale,
                M12: 0.0,
                M21: 0.0,
                M22: scale,
                M31: tx,
                M32: ty,
            });
            if radius > 0.5 {
                self.fill_continuous_rounded_rect_with_brush(fit_rect, radius, brush);
            } else {
                let d2d_r = D2D_RECT_F {
                    left: fit_rect.x,
                    top: fit_rect.y,
                    right: fit_rect.right(),
                    bottom: fit_rect.bottom(),
                };
                self.dc.FillRectangle(&d2d_r, brush);
            }
        }
        Some(fit_rect)
    }

    /// Immediately releases a cached BGRA video frame GPU bitmap to reclaim VRAM on stage close.
    #[cfg(feature = "full-app")]
    pub fn release_video_frame_texture(&mut self, cache_key: &str) {
        self.invalidate_motion_texture(cache_key);
    }

    /// Real-time audio-reactive vertical equalizer bars (unified 5-bar symmetric style)
    /// for playing track covers and left sidebar `可视化` icon. Settles cleanly when silent/paused!
    pub fn draw_live_equalizer_bars(
        &self,
        rect: RectF,
        color: Color,
        levels: &[f32],
        symmetric_waveform: bool,
    ) {
        let n = levels.len();
        if n == 0 || rect.w <= 2.0 || rect.h <= 2.0 {
            return;
        }
        let cx = rect.center_x();
        let cy = rect.center_y();
        let s = rect.w.min(rect.h) * 0.5;
        let sw = (s * if n <= 4 { 0.28 } else { 0.21 }).clamp(1.5, 2.7);
        let span = s * if n <= 4 { 1.32 } else { 1.38 };
        let x0 = cx - span * 0.5;
        let step = if n > 1 { span / ((n - 1) as f32) } else { 0.0 };

        for (i, &lvl) in levels.iter().enumerate() {
            let bx = x0 + (i as f32) * step;
            let v = lvl.clamp(0.14, 1.0);
            if symmetric_waveform {
                // Sidebar `可视化` waveform glyph: symmetric around vertical center
                let hh = (s * 0.84 * v).max(1.1);
                self.draw_line(bx, cy - hh, bx, cy + hh, color, sw);
            } else {
                // Track cover playing indicator: anchored at bottom baseline, bouncing upward!
                let base_y = cy + s * 0.72;
                let bar_h = (s * 1.44 * v).max(2.2);
                self.draw_line(bx, base_y, bx, base_y - bar_h, color, sw);
            }
        }
    }

    // ========================================================================
    // Crisp Apple SF-Symbol-Inspired Vector Icon Primitives
    // ========================================================================

    /// Smoothly rotates a crisp disclosure chevron between right-pointing (`open_t = 0.0`)
    /// and down-pointing (`open_t = 1.0`) with zero COM geometry allocations!
    pub fn draw_chevron_morph(&self, rect: RectF, open_t: f32, color: Color) {
        let cx = rect.center_x();
        let cy = rect.center_y();
        let s = rect.w.min(rect.h) * 0.5;
        let sw = (s * 0.175).clamp(1.3, 2.0);
        let ang = open_t.clamp(0.0, 1.0) * (PI * 0.5);
        let (sa, ca) = ang.sin_cos();
        let rot = |lx: f32, ly: f32| -> (f32, f32) {
            (cx + lx * ca - ly * sa, cy + lx * sa + ly * ca)
        };
        let p0 = rot(-s * 0.22, -s * 0.46);
        let p1 = rot(s * 0.26, 0.0);
        let p2 = rot(-s * 0.22, s * 0.46);
        self.draw_line(p0.0, p0.1, p1.0, p1.1, color, sw);
        self.draw_line(p1.0, p1.1, p2.0, p2.1, color, sw);
    }

    pub fn draw_icon(&self, icon: SfIcon, rect: RectF, color: Color) {
        // Subtle 1px optical drop shadow behind bright glyphs over crystal-clear Liquid Glass
        // keeps icons sharp even over pure white album covers without muddying the glass!
        if color.a > 0.45
            && (color.r + color.g + color.b) > 1.75
            && self.is_point_on_live_glass(rect.center_x(), rect.center_y())
        {
            self.draw_icon_geom(
                icon,
                RectF::new(rect.x, rect.y + 1.0, rect.w, rect.h),
                Color::rgba(0, 0, 0, 0.45 * color.a),
            );
        }
        self.draw_icon_geom(icon, rect, color);
    }

    pub(in crate::d2d_renderer) fn build_icon_geom(&self, kind: IconGeomKind) -> Option<ID2D1PathGeometry> {
        unsafe {
            let geom = self.d2d_factory.CreatePathGeometry().ok()?;
            let sink = geom.Open().ok()?;
            let add_poly = |pts: &[(f32, f32)], filled: bool, closed: bool| {
                if pts.len() < 2 {
                    return;
                }
                sink.BeginFigure(
                    pt2(pts[0].0, pts[0].1),
                    if filled {
                        D2D1_FIGURE_BEGIN_FILLED
                    } else {
                        D2D1_FIGURE_BEGIN_HOLLOW
                    },
                );
                for &(x, y) in &pts[1..] {
                    sink.AddLine(pt2(x, y));
                }
                sink.EndFigure(if closed {
                    D2D1_FIGURE_END_CLOSED
                } else {
                    D2D1_FIGURE_END_OPEN
                });
            };

            match kind {
                IconGeomKind::RadioArcs => {
                    for r in [0.46f32, 0.78f32] {
                        for side in [-1.0f32, 1.0f32] {
                            let mut pts = [(0.0f32, 0.0f32); 9];
                            for (k, slot) in pts.iter_mut().enumerate() {
                                let ang = -0.68 + (k as f32 / 8.0) * 1.36;
                                let a = if side < 0.0 { PI - ang } else { ang };
                                *slot = (r * a.cos(), r * a.sin());
                            }
                            add_poly(&pts, false, false);
                        }
                    }
                }
                IconGeomKind::MicArc => {
                    let mut pts = [(0.0f32, 0.0f32); 9];
                    for (k, slot) in pts.iter_mut().enumerate() {
                        let a = (k as f32 / 8.0) * PI;
                        *slot = (0.50 * a.cos(), -0.10 + 0.50 * a.sin());
                    }
                    add_poly(&pts, false, false);
                }
                IconGeomKind::PersonShoulders => {
                    let mut pts = [(0.0f32, 0.0f32); 7];
                    for (k, slot) in pts.iter_mut().enumerate() {
                        let a = PI + (k as f32 / 6.0) * PI;
                        *slot = (0.42 * a.cos(), 0.54 + 0.34 * a.sin());
                    }
                    add_poly(&pts, false, false);
                }
                IconGeomKind::DownloadArrow => {
                    add_poly(&[(-0.26, 0.06), (0.0, 0.34), (0.26, 0.06)], false, false);
                }
                IconGeomKind::StarFill => {
                    let mut pts = [(0.0f32, 0.0f32); 10];
                    for (i, slot) in pts.iter_mut().enumerate() {
                        let r = if i % 2 == 0 { 0.72 } else { 0.30 };
                        let a = -PI * 0.5 + (i as f32) * (PI / 5.0);
                        *slot = (r * a.cos(), r * a.sin());
                    }
                    add_poly(&pts, true, true);
                }
                IconGeomKind::PlayFill => {
                    add_poly(&[(-0.42, -0.66), (0.66, 0.0), (-0.42, 0.66)], true, true);
                }
                IconGeomKind::PrevFill => {
                    add_poly(&[(-0.02, -0.52), (-0.76, 0.0), (-0.02, 0.52)], true, true);
                    add_poly(&[(0.72, -0.52), (-0.02, 0.0), (0.72, 0.52)], true, true);
                }
                IconGeomKind::NextFill => {
                    add_poly(&[(-0.72, -0.52), (0.02, 0.0), (-0.72, 0.52)], true, true);
                    add_poly(&[(0.02, -0.52), (0.76, 0.0), (0.02, 0.52)], true, true);
                }
                IconGeomKind::ShuffleStrokes => {
                    add_poly(
                        &[(-0.68, -0.36), (-0.18, -0.36), (0.22, 0.36), (0.66, 0.36)],
                        false,
                        false,
                    );
                    add_poly(
                        &[(-0.68, 0.36), (-0.18, 0.36), (0.22, -0.36), (0.66, -0.36)],
                        false,
                        false,
                    );
                    add_poly(&[(0.46, -0.56), (0.68, -0.36), (0.46, -0.16)], false, false);
                    add_poly(&[(0.46, 0.16), (0.68, 0.36), (0.46, 0.56)], false, false);
                }
                IconGeomKind::RepeatArrow => {
                    // Aligned cleanly to the top rail (`y = -0.56`) near top-right (`x = 0.29..0.46`)
                    // so the lower barb stays well clear of the center aperture for `RepeatOne`.
                    add_poly(&[(0.29, -0.73), (0.46, -0.56), (0.29, -0.39)], false, false);
                }
                IconGeomKind::RepeatOneDigit => {
                    // Single-pass round-joined SF-style sans-serif "1" (no overlapping DrawLine seam,
                    // >= 1.4px negative space from rails & arrow even at 15px @ 100% DPI).
                    add_poly(&[(-0.15, -0.07), (0.02, -0.21), (0.02, 0.21)], false, false);
                }
                IconGeomKind::TranslateStrokes => {
                    add_poly(&[(-0.36, -0.74), (-0.36, -0.56)], false, false);
                    add_poly(&[(-0.72, -0.50), (0.02, -0.50)], false, false);
                    add_poly(&[(-0.14, -0.48), (-0.34, -0.14), (-0.68, 0.10)], false, false);
                    add_poly(&[(-0.54, -0.38), (-0.32, -0.12), (-0.06, 0.06)], false, false);
                    add_poly(&[(0.02, 0.70), (0.36, -0.08), (0.70, 0.70)], false, false);
                    add_poly(&[(0.15, 0.42), (0.57, 0.42)], false, false);
                }
                IconGeomKind::CheckStroke => {
                    add_poly(&[(-0.52, 0.04), (-0.12, 0.46), (0.56, -0.42)], false, false);
                }
                IconGeomKind::SpeakerBodyFill => {
                    add_poly(
                        &[
                            (-0.64, -0.24),
                            (-0.32, -0.24),
                            (0.06, -0.58),
                            (0.06, 0.58),
                            (-0.32, 0.24),
                            (-0.64, 0.24),
                        ],
                        true,
                        true,
                    );
                }
                IconGeomKind::SpeakerWaveStroke => {
                    let mut pts = [(0.0f32, 0.0f32); 7];
                    for (k, slot) in pts.iter_mut().enumerate() {
                        let a = -0.65 + (k as f32 / 6.0) * 1.30;
                        *slot = (0.16 + 0.42 * a.cos(), 0.42 * a.sin());
                    }
                    add_poly(&pts, false, false);
                }
                IconGeomKind::FolderStroke => {
                    add_poly(
                        &[
                            (-0.72, -0.52),
                            (-0.18, -0.52),
                            (0.02, -0.30),
                            (0.72, -0.30),
                            (0.72, 0.56),
                            (-0.72, 0.56),
                        ],
                        false,
                        true,
                    );
                }
                IconGeomKind::RefreshArc => {
                    let mut pts = [(0.0f32, 0.0f32); 13];
                    for (k, slot) in pts.iter_mut().enumerate() {
                        let a = -PI * 0.75 + (k as f32 / 12.0) * (PI * 1.55);
                        *slot = (0.62 * a.cos(), 0.62 * a.sin());
                    }
                    add_poly(&pts, false, false);
                }
                IconGeomKind::SparklesFill => {
                    add_poly(
                        &[
                            (0.0, -0.74),
                            (0.18, -0.18),
                            (0.74, 0.0),
                            (0.18, 0.18),
                            (0.0, 0.74),
                            (-0.18, 0.18),
                            (-0.74, 0.0),
                            (-0.18, -0.18),
                        ],
                        true,
                        true,
                    );
                }
                IconGeomKind::WinRestoreBack => {
                    // Matches `back = (-0.32, -0.54, 0.86, 0.86)` and `front = (-0.54, -0.30, 0.86, 0.86)`
                    add_poly(
                        &[
                            (-0.32, -0.30),
                            (-0.32, -0.54),
                            (0.54, -0.54),
                            (0.54, 0.32),
                            (0.32, 0.32),
                        ],
                        false,
                        false,
                    );
                }
                IconGeomKind::NetEaseSwirl => {
                    // Signature NetEase Cloud Music treble-clef / vinyl swirl centered inside circular badge
                    let mut pts = Vec::with_capacity(28);
                    // Outer C-spiral around bottom/left/right
                    for i in 0..=16 {
                        let a = -0.32 * PI + (i as f32 / 16.0) * (1.42 * PI);
                        pts.push((0.50 * a.cos(), 0.08 + 0.48 * a.sin()));
                    }
                    // Sweep up into treble stem + top hook
                    pts.push((0.12, -0.56));
                    pts.push((0.36, -0.44));
                    pts.push((0.16, -0.18));
                    pts.push((0.02, 0.14));
                    pts.push((-0.14, 0.24));
                    pts.push((-0.24, 0.08));
                    pts.push((-0.10, -0.06));
                    add_poly(&pts, false, false);
                }
                IconGeomKind::UploadArrow => {
                    add_poly(&[(-0.32, -0.04), (0.0, -0.38), (0.32, -0.04)], false, false);
                }
                IconGeomKind::ListenTogetherPeople => {
                    // Foreground person rounded shoulder arch closed cleanly across the bottom
                    // (centered at x = +0.11, matching foreground head circle at (+0.11, -0.36), r = 0.30)
                    sink.BeginFigure(pt2(-0.53, 0.66), D2D1_FIGURE_BEGIN_HOLLOW);
                    sink.AddLine(pt2(-0.53, 0.44));
                    sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                        point1: pt2(-0.53, 0.08),
                        point2: pt2(-0.26, -0.05),
                        point3: pt2(0.11, -0.05),
                    });
                    sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                        point1: pt2(0.48, -0.05),
                        point2: pt2(0.75, 0.08),
                        point3: pt2(0.75, 0.44),
                    });
                    sink.AddLine(pt2(0.75, 0.66));
                    sink.EndFigure(D2D1_FIGURE_END_CLOSED);

                    // Background (left-rear) person: continuous open head C-arc -> neck pinch -> curved left shoulder
                    let bh_cx = -0.29f32;
                    let bh_cy = -0.36f32;
                    let bh_r = 0.265f32;
                    let a_start = -0.58 * PI;
                    let a_end = -1.42 * PI; // sweeps counter-clockwise through -PI (leftmost) to +0.58*PI
                    let steps = 14usize;
                    let p0 = (bh_cx + bh_r * a_start.cos(), bh_cy + bh_r * a_start.sin());
                    sink.BeginFigure(pt2(p0.0, p0.1), D2D1_FIGURE_BEGIN_HOLLOW);
                    for k in 1..=steps {
                        let a = a_start + (k as f32 / steps as f32) * (a_end - a_start);
                        sink.AddLine(pt2(bh_cx + bh_r * a.cos(), bh_cy + bh_r * a.sin()));
                    }
                    // Smooth left shoulder arc descending from the neck pinch, stopping slightly above front baseline
                    sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                        point1: pt2(-0.64, -0.09),
                        point2: pt2(-0.80, 0.05),
                        point3: pt2(-0.80, 0.25),
                    });
                    sink.AddLine(pt2(-0.80, 0.48));
                    sink.EndFigure(D2D1_FIGURE_END_OPEN);
                }
                IconGeomKind::HeartOutline => {
                    // Clean SF Symbols-style symmetric heart outline
                    sink.BeginFigure(pt2(0.0, -0.34), D2D1_FIGURE_BEGIN_HOLLOW);
                    sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                        point1: pt2(0.16, -0.76),
                        point2: pt2(0.74, -0.72),
                        point3: pt2(0.74, -0.18),
                    });
                    sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                        point1: pt2(0.74, 0.26),
                        point2: pt2(0.32, 0.50),
                        point3: pt2(0.0, 0.68),
                    });
                    sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                        point1: pt2(-0.32, 0.50),
                        point2: pt2(-0.74, 0.26),
                        point3: pt2(-0.74, -0.18),
                    });
                    sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                        point1: pt2(-0.74, -0.72),
                        point2: pt2(-0.16, -0.76),
                        point3: pt2(0.0, -0.34),
                    });
                    sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                }
                IconGeomKind::HeartbeatPulse => {
                    // Crisp inner ECG pulse waveform centered inside HeartOutline
                    add_poly(
                        &[
                            (-0.44, 0.02),
                            (-0.21, 0.02),
                            (-0.08, -0.22),
                            (0.08, 0.26),
                            (0.21, 0.02),
                            (0.44, 0.02),
                        ],
                        false,
                        false,
                    );
                }
                IconGeomKind::MusicNoteFill => {
                    // Single closed, non-self-intersecting beamed double eighth-note silhouette
                    // centered in `[-0.60, +0.60] x [-0.69, +0.69]` so translucent placeholder
                    // covers rasterize with uniform alpha and zero stem/notehead overlap.
                    sink.BeginFigure(pt2(-0.245, 0.3085), D2D1_FIGURE_BEGIN_FILLED);
                    // Left stem outer edge up to rounded top-left beam corner
                    sink.AddLine(pt2(-0.245, -0.45));
                    sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                        point1: pt2(-0.245, -0.495),
                        point2: pt2(-0.228, -0.515),
                        point3: pt2(-0.195, -0.521),
                    });
                    // Top slanted beam up to rounded top-right beam corner
                    sink.AddLine(pt2(0.550, -0.680));
                    sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                        point1: pt2(0.585, -0.687),
                        point2: pt2(0.600, -0.668),
                        point3: pt2(0.600, -0.630),
                    });
                    // Right stem outer edge straight down to right notehead rightmost tangent
                    sink.AddLine(pt2(0.600, 0.35));
                    // Right elliptical notehead clockwise (`cx=+0.35, cy=+0.35, rx=0.25, ry=0.20`)
                    sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                        point1: pt2(0.600, 0.460),
                        point2: pt2(0.488, 0.550),
                        point3: pt2(0.350, 0.550),
                    });
                    sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                        point1: pt2(0.212, 0.550),
                        point2: pt2(0.100, 0.460),
                        point3: pt2(0.100, 0.350),
                    });
                    sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                        point1: pt2(0.100, 0.240),
                        point2: pt2(0.212, 0.150),
                        point3: pt2(0.350, 0.150),
                    });
                    sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                        point1: pt2(0.390, 0.150),
                        point2: pt2(0.428, 0.156),
                        point3: pt2(0.455, 0.1685),
                    });
                    // Right stem inner edge up to underside of beam
                    sink.AddLine(pt2(0.455, -0.439));
                    // Underside of beam left to left stem inner edge
                    sink.AddLine(pt2(-0.100, -0.321));
                    // Left stem inner edge straight down to left notehead rightmost tangent
                    sink.AddLine(pt2(-0.100, 0.49));
                    // Left elliptical notehead clockwise (`cx=-0.35, cy=+0.49, rx=0.25, ry=0.20`)
                    sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                        point1: pt2(-0.100, 0.600),
                        point2: pt2(-0.212, 0.690),
                        point3: pt2(-0.350, 0.690),
                    });
                    sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                        point1: pt2(-0.488, 0.690),
                        point2: pt2(-0.600, 0.600),
                        point3: pt2(-0.600, 0.490),
                    });
                    sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                        point1: pt2(-0.600, 0.380),
                        point2: pt2(-0.488, 0.290),
                        point3: pt2(-0.350, 0.290),
                    });
                    sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                        point1: pt2(-0.310, 0.290),
                        point2: pt2(-0.272, 0.296),
                        point3: pt2(-0.245, 0.3085),
                    });
                    sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                }
                IconGeomKind::FullscreenEnter => {
                    // Opposing outward diagonal arrows (Apple SF Symbol `arrow.down.left.and.arrow.up.right`)
                    add_poly(&[(0.14, -0.56), (0.56, -0.56), (0.56, -0.14)], false, false);
                    add_poly(&[(0.12, -0.12), (0.54, -0.54)], false, false);
                    add_poly(&[(-0.14, 0.56), (-0.56, 0.56), (-0.56, 0.14)], false, false);
                    add_poly(&[(-0.12, 0.12), (-0.54, 0.54)], false, false);
                }
                IconGeomKind::FullscreenExit => {
                    // Opposing inward diagonal arrows (Apple SF Symbol `arrow.up.right.and.arrow.down.left`)
                    add_poly(&[(0.52, -0.14), (0.14, -0.14), (0.14, -0.52)], false, false);
                    add_poly(&[(0.60, -0.60), (0.16, -0.16)], false, false);
                    add_poly(&[(-0.52, 0.14), (-0.14, 0.14), (-0.14, 0.52)], false, false);
                    add_poly(&[(-0.60, 0.60), (-0.16, 0.16)], false, false);
                }
                IconGeomKind::HiResWaveMark => {
                    // 3 parallel calligraphic sine-wave ribbons matching the reference Hi-Res mark:
                    // wide graceful arches (`width : height ~= 1.46 : 1`), thin rising outer legs,
                    // bold sweeping ~55° descending S-ribbons, `WINDING` fill for crisp crossings.
                    sink.SetFillMode(D2D1_FILL_MODE_WINDING);
                    const SAMPLES: usize = 32;
                    for ox in [-0.38f32, 0.0f32, 0.38f32] {
                        let mut outer = [(0.0f32, 0.0f32); SAMPLES + 1];
                        let mut inner = [(0.0f32, 0.0f32); SAMPLES + 1];
                        let eval = |u: f32| -> (f32, f32, f32, f32, f32) {
                            let phase = 2.0 * PI * u;
                            let cx = -0.82 + 1.64 * u + ox;
                            let cy = -0.80 * phase.sin();
                            let tx = 1.64;
                            let ty = -0.80 * 2.0 * PI * phase.cos();
                            let inv_len = 1.0 / (tx * tx + ty * ty).sqrt().max(1e-4);
                            let nx = -ty * inv_len;
                            let ny = tx * inv_len;
                            let bell = (PI * u).sin().clamp(0.0, 1.0).powf(1.30);
                            let hw = 0.028 + 0.076 * bell;
                            (cx, cy, nx, ny, hw)
                        };
                        for k in 0..=SAMPLES {
                            let u = k as f32 / SAMPLES as f32;
                            let (cx, cy, nx, ny, hw) = eval(u);
                            outer[k] = (cx + nx * hw, cy + ny * hw);
                            inner[k] = (cx - nx * hw, cy - ny * hw);
                        }
                        let mut ribbon = Vec::with_capacity((SAMPLES + 1) * 2 + 4);
                        ribbon.extend_from_slice(&outer);
                        let (rx, ry, _, _, rhw) = eval(1.0);
                        ribbon.push((rx + rhw * 0.50, ry - rhw * 0.72));
                        for k in (0..=SAMPLES).rev() {
                            ribbon.push(inner[k]);
                        }
                        let (lx, ly, _, _, lhw) = eval(0.0);
                        ribbon.push((lx - lhw * 0.50, ly + lhw * 0.72));
                        add_poly(&ribbon, true, true);
                    }
                }
                IconGeomKind::MoonCrescent => {
                    // Clean outlined crescent moon opening toward top-right (matches Reference Image 1)
                    let r = 0.72f32;
                    let a_start = -0.54 * PI;
                    let a_end = -1.94 * PI;
                    let steps = 18usize;
                    let p0 = (r * a_start.cos(), r * a_start.sin());
                    sink.BeginFigure(pt2(p0.0, p0.1), D2D1_FIGURE_BEGIN_HOLLOW);
                    for k in 1..=steps {
                        let a = a_start + (k as f32 / steps as f32) * (a_end - a_start);
                        sink.AddLine(pt2(r * a.cos(), r * a.sin()));
                    }
                    sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                        point1: pt2(0.14, 0.28),
                        point2: pt2(-0.24, -0.10),
                        point3: pt2(p0.0, p0.1),
                    });
                    sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                }
                IconGeomKind::SparklesOutlineStar => {
                    // Hollow 4-point rounded sparkle star + top-right '+' glint (matches Reference Image 1)
                    let cx0 = -0.06f32;
                    let cy0 = 0.06f32;
                    sink.BeginFigure(pt2(cx0, -0.66), D2D1_FIGURE_BEGIN_HOLLOW);
                    sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                        point1: pt2(cx0 + 0.08, -0.14),
                        point2: pt2(cx0 + 0.14, cy0 - 0.08),
                        point3: pt2(0.58, cy0),
                    });
                    sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                        point1: pt2(cx0 + 0.14, cy0 + 0.08),
                        point2: pt2(cx0 + 0.08, 0.24),
                        point3: pt2(cx0, 0.74),
                    });
                    sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                        point1: pt2(cx0 - 0.08, 0.24),
                        point2: pt2(cx0 - 0.14, cy0 + 0.08),
                        point3: pt2(-0.70, cy0),
                    });
                    sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                        point1: pt2(cx0 - 0.14, cy0 - 0.08),
                        point2: pt2(cx0 - 0.08, -0.14),
                        point3: pt2(cx0, -0.66),
                    });
                    sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                    // Small top-right '+' glint
                    add_poly(&[(0.54, -0.72), (0.54, -0.36)], false, false);
                    add_poly(&[(0.36, -0.54), (0.72, -0.54)], false, false);
                }
                IconGeomKind::LayersStrokes => {
                    // 3 stacked frosted planes
                    add_poly(
                        &[(0.0, -0.68), (0.72, -0.32), (0.0, 0.04), (-0.72, -0.32)],
                        false,
                        true,
                    );
                    add_poly(&[(-0.72, 0.04), (0.0, 0.38), (0.72, 0.04)], false, false);
                    add_poly(&[(-0.72, 0.36), (0.0, 0.70), (0.72, 0.36)], false, false);
                }
            }

            sink.Close().ok()?;
            Some(geom.into())
        }
    }

    pub(in crate::d2d_renderer) fn get_or_create_icon_geom(&self, kind: IconGeomKind) -> Option<ID2D1PathGeometry> {
        if let Some(cached) = self.icon_geom_cache.borrow().get(&kind) {
            return Some(cached.clone());
        }
        let created = self.build_icon_geom(kind)?;
        self.icon_geom_cache
            .borrow_mut()
            .insert(kind, created.clone());
        Some(created)
    }

    pub(in crate::d2d_renderer) fn fill_cached_icon_geom(&self, kind: IconGeomKind, cx: f32, cy: f32, s: f32, color: Color) {
        if s <= 0.1 || color.a <= 0.001 {
            return;
        }
        let Some(geom) = self.get_or_create_icon_geom(kind) else {
            return;
        };
        unsafe {
            let mut saved_xf = Matrix3x2::identity();
            self.dc.GetTransform(&mut saved_xf);
            let xf = Matrix3x2 {
                M11: s * saved_xf.M11,
                M12: s * saved_xf.M12,
                M21: s * saved_xf.M21,
                M22: s * saved_xf.M22,
                M31: cx * saved_xf.M11 + cy * saved_xf.M21 + saved_xf.M31,
                M32: cx * saved_xf.M12 + cy * saved_xf.M22 + saved_xf.M32,
            };
            self.dc.SetTransform(&xf);
            self.dc.FillGeometry(&geom, self.brush(color), None);
            self.dc.SetTransform(&saved_xf);
        }
    }

    pub(in crate::d2d_renderer) fn stroke_cached_icon_geom(
        &self,
        kind: IconGeomKind,
        cx: f32,
        cy: f32,
        s: f32,
        color: Color,
        width: f32,
    ) {
        if s <= 0.1 || color.a <= 0.001 {
            return;
        }
        let Some(geom) = self.get_or_create_icon_geom(kind) else {
            return;
        };
        let unit_w = width / s.max(0.5);
        unsafe {
            let mut saved_xf = Matrix3x2::identity();
            self.dc.GetTransform(&mut saved_xf);
            let xf = Matrix3x2 {
                M11: s * saved_xf.M11,
                M12: s * saved_xf.M12,
                M21: s * saved_xf.M21,
                M22: s * saved_xf.M22,
                M31: cx * saved_xf.M11 + cy * saved_xf.M21 + saved_xf.M31,
                M32: cx * saved_xf.M12 + cy * saved_xf.M22 + saved_xf.M32,
            };
            self.dc.SetTransform(&xf);
            self.dc
                .DrawGeometry(&geom, self.brush(color), unit_w, &self.round_stroke);
            self.dc.SetTransform(&saved_xf);
        }
    }

    pub(in crate::d2d_renderer) fn draw_icon_geom(&self, icon: SfIcon, rect: RectF, color: Color) {
        let cx = rect.center_x();
        let cy = rect.center_y();
        let s = rect.w.min(rect.h) * 0.5;
        let sw = (s * 0.17).clamp(1.35, 2.1);

        match icon {
            SfIcon::House => {
                self.draw_line(cx - s * 0.78, cy - s * 0.02, cx, cy - s * 0.76, color, sw);
                self.draw_line(cx, cy - s * 0.76, cx + s * 0.78, cy - s * 0.02, color, sw);
                self.draw_line(cx - s * 0.56, cy - s * 0.10, cx - s * 0.56, cy + s * 0.72, color, sw);
                self.draw_line(cx - s * 0.56, cy + s * 0.72, cx + s * 0.56, cy + s * 0.72, color, sw);
                self.draw_line(cx + s * 0.56, cy + s * 0.72, cx + s * 0.56, cy - s * 0.10, color, sw);
            }
            SfIcon::Grid | SfIcon::PlaylistGrid => {
                let g = s * 0.68;
                let pad = s * 0.13;
                let cell = g - pad;
                for &(ox, oy) in &[
                    (cx - g, cy - g),
                    (cx + pad, cy - g),
                    (cx - g, cy + pad),
                    (cx + pad, cy + pad),
                ] {
                    self.stroke_rounded_rect(RectF::new(ox, oy, cell, cell), cell * 0.25, color, sw);
                }
            }
            SfIcon::Radio => {
                self.fill_circle(cx, cy, s * 0.18, color);
                self.stroke_cached_icon_geom(IconGeomKind::RadioArcs, cx, cy, s, color, sw);
            }
            SfIcon::Visualizer => {
                // Unified 5-bar symmetric Apple Music waveform glyph
                let bars = [0.38f32, 0.76, 1.0, 0.72, 0.42];
                let span = s * 1.38;
                let x0 = cx - span * 0.5;
                for (i, &h_mul) in bars.iter().enumerate() {
                    let bx = x0 + (i as f32 / 4.0) * span;
                    let hh = s * 0.78 * h_mul;
                    self.draw_line(bx, cy - hh, bx, cy + hh, color, sw * 1.15);
                }
            }
            SfIcon::Clock => {
                self.stroke_circle(cx, cy, s * 0.74, color, sw);
                self.draw_line(cx, cy - s * 0.42, cx, cy, color, sw);
                self.draw_line(cx, cy, cx + s * 0.30, cy + s * 0.18, color, sw);
            }
            SfIcon::Mic => {
                self.stroke_rounded_rect(
                    RectF::new(cx - s * 0.26, cy - s * 0.76, s * 0.52, s * 0.88),
                    s * 0.26,
                    color,
                    sw,
                );
                self.stroke_cached_icon_geom(IconGeomKind::MicArc, cx, cy, s, color, sw);
                self.draw_line(cx, cy + s * 0.40, cx, cy + s * 0.76, color, sw);
                self.draw_line(cx - s * 0.28, cy + s * 0.76, cx + s * 0.28, cy + s * 0.76, color, sw);
            }
            SfIcon::Albums => {
                self.stroke_rounded_rect(
                    RectF::new(cx - s * 0.62, cy - s * 0.44, s * 1.24, s * 1.18),
                    s * 0.20,
                    color,
                    sw,
                );
                self.draw_line(cx - s * 0.44, cy - s * 0.66, cx + s * 0.44, cy - s * 0.66, color, sw);
            }
            SfIcon::MusicNote => {
                self.fill_cached_icon_geom(IconGeomKind::MusicNoteFill, cx, cy, s, color);
            }
            SfIcon::PersonSquare => {
                self.stroke_rounded_rect(
                    RectF::new(cx - s * 0.68, cy - s * 0.68, s * 1.36, s * 1.36),
                    s * 0.26,
                    color,
                    sw,
                );
                self.fill_circle(cx, cy - s * 0.16, s * 0.24, color);
                self.stroke_cached_icon_geom(IconGeomKind::PersonShoulders, cx, cy, s, color, sw);
            }
            SfIcon::DownloadCircle => {
                self.stroke_circle(cx, cy, s * 0.74, color, sw);
                self.draw_line(cx, cy - s * 0.36, cx, cy + s * 0.32, color, sw);
                self.stroke_cached_icon_geom(IconGeomKind::DownloadArrow, cx, cy, s, color, sw);
            }
            SfIcon::Star => {
                self.fill_cached_icon_geom(IconGeomKind::StarFill, cx, cy, s, color);
            }
            SfIcon::Search => {
                let rc = s * 0.48;
                self.stroke_circle(cx - s * 0.12, cy - s * 0.12, rc, color, sw * 1.05);
                self.draw_line(
                    cx + s * 0.22,
                    cy + s * 0.22,
                    cx + s * 0.68,
                    cy + s * 0.68,
                    color,
                    sw * 1.15,
                );
            }
            SfIcon::ChevronLeft => {
                self.draw_line(cx + s * 0.24, cy - s * 0.54, cx - s * 0.28, cy, color, sw * 1.15);
                self.draw_line(cx - s * 0.28, cy, cx + s * 0.24, cy + s * 0.54, color, sw * 1.15);
            }
            SfIcon::ChevronRight => {
                self.draw_line(cx - s * 0.24, cy - s * 0.54, cx + s * 0.28, cy, color, sw * 1.15);
                self.draw_line(cx + s * 0.28, cy, cx - s * 0.24, cy + s * 0.54, color, sw * 1.15);
            }
            SfIcon::ChevronDown => {
                self.draw_line(cx - s * 0.46, cy - s * 0.18, cx, cy + s * 0.26, color, sw);
                self.draw_line(cx, cy + s * 0.26, cx + s * 0.46, cy - s * 0.18, color, sw);
            }
            SfIcon::SidebarLeft => {
                let r = RectF::new(cx - s * 0.72, cy - s * 0.56, s * 1.44, s * 1.12);
                self.stroke_rounded_rect(r, s * 0.22, color, sw);
                self.draw_line(r.x + r.w * 0.34, r.y, r.x + r.w * 0.34, r.bottom(), color, sw);
            }
            SfIcon::Play => {
                self.fill_cached_icon_geom(IconGeomKind::PlayFill, cx, cy, s, color);
            }
            SfIcon::Pause => {
                let bw = s * 0.34;
                let bh = s * 1.28;
                self.fill_rounded_rect(
                    RectF::new(cx - s * 0.48, cy - bh * 0.5, bw, bh),
                    bw * 0.32,
                    color,
                );
                self.fill_rounded_rect(
                    RectF::new(cx + s * 0.14, cy - bh * 0.5, bw, bh),
                    bw * 0.32,
                    color,
                );
            }
            SfIcon::Prev => {
                self.fill_cached_icon_geom(IconGeomKind::PrevFill, cx, cy, s, color);
            }
            SfIcon::Next => {
                self.fill_cached_icon_geom(IconGeomKind::NextFill, cx, cy, s, color);
            }
            SfIcon::Shuffle => {
                self.stroke_cached_icon_geom(IconGeomKind::ShuffleStrokes, cx, cy, s, color, sw);
            }
            SfIcon::Repeat => {
                let sw_rep = (s * 0.165).clamp(1.25, 2.0);
                let r = RectF::new(cx - s * 0.76, cy - s * 0.56, s * 1.52, s * 1.12);
                self.stroke_rounded_rect(r, s * 0.30, color, sw_rep);
                self.stroke_cached_icon_geom(IconGeomKind::RepeatArrow, cx, cy, s, color, sw_rep);
            }
            SfIcon::RepeatOne => {
                let sw_rep = (s * 0.165).clamp(1.25, 2.0);
                let r = RectF::new(cx - s * 0.76, cy - s * 0.56, s * 1.52, s * 1.12);
                self.stroke_rounded_rect(r, s * 0.30, color, sw_rep);
                self.stroke_cached_icon_geom(IconGeomKind::RepeatArrow, cx, cy, s, color, sw_rep);
                let sw1 = (s * 0.16).clamp(1.20, 1.95);
                self.stroke_cached_icon_geom(IconGeomKind::RepeatOneDigit, cx, cy, s, color, sw1);
            }
            SfIcon::Translate => {
                // Crisp Apple SF Symbols-style dual `文 / A` translation glyph (cached PathGeometry!)
                let sw_t = (sw * 0.92).clamp(1.25, 1.85);
                self.stroke_cached_icon_geom(IconGeomKind::TranslateStrokes, cx, cy, s, color, sw_t);
            }
            SfIcon::LyricsBubble => {
                let r = RectF::new(cx - s * 0.72, cy - s * 0.64, s * 1.44, s * 1.12);
                self.stroke_rounded_rect(r, s * 0.28, color, sw);
                self.fill_circle(cx - s * 0.22, cy - s * 0.08, s * 0.12, color);
                self.fill_circle(cx + s * 0.22, cy - s * 0.08, s * 0.12, color);
                self.draw_line(
                    cx - s * 0.24,
                    cy + s * 0.48,
                    cx - s * 0.44,
                    cy + s * 0.74,
                    color,
                    sw,
                );
            }
            SfIcon::QueueList => {
                for (i, y_off) in [-0.44f32, 0.0, 0.44].iter().enumerate() {
                    let y = cy + s * y_off;
                    self.fill_circle(cx - s * 0.58, y, s * 0.11, color);
                    let w_end = if i == 0 { 0.66 } else { 0.58 };
                    self.draw_line(cx - s * 0.28, y, cx + s * w_end, y, color, sw);
                }
            }
            SfIcon::MoreDots => {
                for x_off in [-0.52f32, 0.0, 0.52] {
                    self.fill_circle(cx + s * x_off, cy, s * 0.15, color);
                }
            }
            SfIcon::Plus => {
                self.draw_line(cx - s * 0.56, cy, cx + s * 0.56, cy, color, sw * 1.15);
                self.draw_line(cx, cy - s * 0.56, cx, cy + s * 0.56, color, sw * 1.15);
            }
            SfIcon::Check => {
                self.stroke_cached_icon_geom(IconGeomKind::CheckStroke, cx, cy, s, color, sw * 1.2);
            }
            SfIcon::Gear => {
                self.stroke_circle(cx, cy, s * 0.34, color, sw);
                for i in 0..8 {
                    let a = (i as f32) * (PI * 0.25);
                    self.draw_line(
                        cx + s * 0.48 * a.cos(),
                        cy + s * 0.48 * a.sin(),
                        cx + s * 0.74 * a.cos(),
                        cy + s * 0.74 * a.sin(),
                        color,
                        sw * 1.15,
                    );
                }
            }
            SfIcon::Speaker => {
                self.fill_cached_icon_geom(IconGeomKind::SpeakerBodyFill, cx, cy, s, color);
                self.stroke_cached_icon_geom(IconGeomKind::SpeakerWaveStroke, cx, cy, s, color, sw);
            }
            SfIcon::Folder => {
                self.stroke_cached_icon_geom(IconGeomKind::FolderStroke, cx, cy, s, color, sw);
            }
            SfIcon::Trash => {
                self.draw_line(
                    cx - s * 0.62,
                    cy - s * 0.44,
                    cx + s * 0.62,
                    cy - s * 0.44,
                    color,
                    sw,
                );
                self.stroke_rounded_rect(
                    RectF::new(cx - s * 0.46, cy - s * 0.40, s * 0.92, s * 1.06),
                    s * 0.14,
                    color,
                    sw,
                );
            }
            SfIcon::Refresh => {
                self.stroke_cached_icon_geom(IconGeomKind::RefreshArc, cx, cy, s, color, sw);
            }
            SfIcon::Sparkles => {
                self.fill_cached_icon_geom(IconGeomKind::SparklesFill, cx, cy, s, color);
            }
            SfIcon::WinMinimize => {
                self.draw_line(cx - s * 0.54, cy, cx + s * 0.54, cy, color, 1.35);
            }
            SfIcon::WinMaximize => {
                let b = RectF::new(cx - s * 0.50, cy - s * 0.50, s * 1.00, s * 1.00);
                self.stroke_rounded_rect(b, 2.0, color, 1.30);
            }
            SfIcon::WinRestore => {
                let front = RectF::new(cx - s * 0.54, cy - s * 0.30, s * 0.86, s * 0.86);
                self.stroke_cached_icon_geom(IconGeomKind::WinRestoreBack, cx, cy, s, color, 1.25);
                self.stroke_rounded_rect(front, 1.8, color, 1.25);
            }
            SfIcon::WinClose => {
                self.draw_line(
                    cx - s * 0.50,
                    cy - s * 0.50,
                    cx + s * 0.50,
                    cy + s * 0.50,
                    color,
                    1.40,
                );
                self.draw_line(
                    cx + s * 0.50,
                    cy - s * 0.50,
                    cx - s * 0.50,
                    cy + s * 0.50,
                    color,
                    1.40,
                );
            }
            SfIcon::FullscreenEnter => {
                let sw_fs = (s * 0.165).clamp(1.25, 1.85);
                self.stroke_cached_icon_geom(
                    IconGeomKind::FullscreenEnter,
                    cx,
                    cy,
                    s,
                    color,
                    sw_fs,
                );
            }
            SfIcon::FullscreenExit => {
                let sw_fs = (s * 0.165).clamp(1.25, 1.85);
                self.stroke_cached_icon_geom(
                    IconGeomKind::FullscreenExit,
                    cx,
                    cy,
                    s,
                    color,
                    sw_fs,
                );
            }
            SfIcon::MinimalMode => {
                // Crisp Apple-style compact mini-window / PiP glyph: outer frame + anchored inner mini square
                let outer = RectF::new(cx - s * 0.58, cy - s * 0.48, s * 1.16, s * 0.96);
                self.stroke_rounded_rect(outer, 2.2, color, 1.30);
                let inner = RectF::new(cx - s * 0.42, cy - s * 0.30, s * 0.42, s * 0.60);
                self.fill_rounded_rect(inner, 1.2, color.with_alpha(color.a * 0.88));
            }
            SfIcon::ExpandWindow => {
                // Crisp expand-out diagonal arrows inside frame (restore from Minimal Mode to full window)
                let outer = RectF::new(cx - s * 0.56, cy - s * 0.48, s * 1.12, s * 0.96);
                self.stroke_rounded_rect(outer, 2.2, color, 1.25);
                // Top-right outward arrow head + diagonal shaft
                let x0 = cx - s * 0.22;
                let y0 = cy + s * 0.18;
                let x1 = cx + s * 0.28;
                let y1 = cy - s * 0.22;
                self.draw_line(x0, y0, x1, y1, color, 1.35);
                self.draw_line(x1 - s * 0.24, y1, x1, y1, color, 1.35);
                self.draw_line(x1, y1, x1, y1 + s * 0.24, color, 1.35);
            }
            SfIcon::NetEaseCloud => {
                // Iconic NetEase Cloud Music circular badge (Red = free, Gold = VIP, Gray = unavailable)
                // with crisp white treble-swirl glyph inside!
                let rad = s * 0.90;
                self.fill_circle(cx, cy, rad, color);
                self.stroke_circle(cx, cy, rad, Color::rgba(255, 255, 255, 0.22 * color.a), 0.75);
                let glyph_col = Color::rgba(255, 255, 255, (color.a * 0.96).clamp(0.0, 1.0));
                let sw_ne = (s * 0.165).clamp(1.15, 1.85);
                self.stroke_cached_icon_geom(IconGeomKind::NetEaseSwirl, cx, cy, s, glyph_col, sw_ne);
            }
            SfIcon::UploadCloud => {
                self.stroke_circle(cx, cy, s * 0.74, color, sw);
                self.draw_line(cx, cy + s * 0.34, cx, cy - s * 0.32, color, sw);
                self.stroke_cached_icon_geom(IconGeomKind::UploadArrow, cx, cy, s, color, sw);
            }
            SfIcon::ListenTogetherPeople => {
                // Crisp dual-person outline icon: foreground head circle + rounded shoulder arch
                // paired with tucked left-rear open head arc & curved shoulder.
                let sw_p = (s * 0.165).clamp(1.30, 2.05);
                self.stroke_circle(cx + s * 0.11, cy - s * 0.36, s * 0.30, color, sw_p);
                self.stroke_cached_icon_geom(
                    IconGeomKind::ListenTogetherPeople,
                    cx,
                    cy,
                    s,
                    color,
                    sw_p,
                );
            }
            SfIcon::Heartbeat => {
                // Heart outline with subtle internal ECG waveform (NetEase 心动模式)
                let sw_h = (s * 0.165).clamp(1.30, 2.05);
                let sw_ecg = (sw_h * 0.86).clamp(1.15, 1.80);
                self.stroke_cached_icon_geom(IconGeomKind::HeartOutline, cx, cy, s, color, sw_h);
                self.stroke_cached_icon_geom(
                    IconGeomKind::HeartbeatPulse,
                    cx,
                    cy,
                    s,
                    color,
                    sw_ecg,
                );
            }
            SfIcon::Comment => {
                let body = RectF::new(cx - s * 0.76, cy - s * 0.66, s * 1.52, s * 1.10);
                self.stroke_rounded_rect(body, s * 0.32, color, sw);
                let base_y = body.bottom();
                self.draw_line(cx - s * 0.40, base_y, cx - s * 0.52, cy + s * 0.80, color, sw);
                self.draw_line(cx - s * 0.52, cy + s * 0.80, cx - s * 0.08, base_y, color, sw);
                self.draw_line(cx - s * 0.40, cy - s * 0.26, cx + s * 0.40, cy - s * 0.26, color, sw);
                self.draw_line(cx - s * 0.40, cy + s * 0.06, cx + s * 0.16, cy + s * 0.06, color, sw);
            }
            SfIcon::ThumbUp => {
                let sw_t = (sw * 0.9).clamp(1.15, 1.9);
                self.stroke_rounded_rect(
                    RectF::new(cx - s * 0.74, cy - s * 0.10, s * 0.30, s * 0.84),
                    s * 0.08,
                    color,
                    sw_t,
                );
                let pts = [
                    (-0.30f32, -0.06f32),
                    (-0.06, -0.60),
                    (0.06, -0.74),
                    (0.18, -0.62),
                    (0.12, -0.18),
                    (0.56, -0.18),
                    (0.70, -0.04),
                    (0.56, 0.62),
                    (0.44, 0.74),
                    (-0.30, 0.74),
                    (-0.30, -0.06),
                ];
                for w in pts.windows(2) {
                    self.draw_line(
                        cx + s * w[0].0,
                        cy + s * w[0].1,
                        cx + s * w[1].0,
                        cy + s * w[1].1,
                        color,
                        sw_t,
                    );
                }
            }
            SfIcon::Sun => {
                let sw_s = (s * 0.165).clamp(1.25, 1.95);
                self.stroke_circle(cx, cy, s * 0.32, color, sw_s);
                for i in 0..8 {
                    let a = (i as f32) * (PI * 0.25);
                    self.draw_line(
                        cx + s * 0.56 * a.cos(),
                        cy + s * 0.56 * a.sin(),
                        cx + s * 0.78 * a.cos(),
                        cy + s * 0.78 * a.sin(),
                        color,
                        sw_s,
                    );
                }
            }
            SfIcon::Moon => {
                let sw_m = (s * 0.165).clamp(1.25, 1.95);
                self.stroke_cached_icon_geom(IconGeomKind::MoonCrescent, cx, cy, s, color, sw_m);
            }
            SfIcon::SparklesOutline => {
                let sw_sp = (s * 0.155).clamp(1.20, 1.85);
                self.stroke_cached_icon_geom(
                    IconGeomKind::SparklesOutlineStar,
                    cx,
                    cy,
                    s,
                    color,
                    sw_sp,
                );
                self.stroke_circle(cx - s * 0.54, cy + s * 0.56, s * 0.12, color, sw_sp * 0.9);
            }
            SfIcon::Monitor => {
                let sw_mon = (s * 0.165).clamp(1.25, 1.90);
                let screen = RectF::new(cx - s * 0.74, cy - s * 0.58, s * 1.48, s * 0.96);
                self.stroke_rounded_rect(screen, s * 0.18, color, sw_mon);
                self.draw_line(cx, cy + s * 0.38, cx, cy + s * 0.66, color, sw_mon);
                self.draw_line(
                    cx - s * 0.36,
                    cy + s * 0.66,
                    cx + s * 0.36,
                    cy + s * 0.66,
                    color,
                    sw_mon,
                );
            }
            SfIcon::Layers => {
                let sw_l = (s * 0.155).clamp(1.20, 1.85);
                self.stroke_cached_icon_geom(IconGeomKind::LayersStrokes, cx, cy, s, color, sw_l);
            }
            SfIcon::SquareBox => {
                let sw_sq = (s * 0.165).clamp(1.25, 1.90);
                let box_r = RectF::new(cx - s * 0.62, cy - s * 0.62, s * 1.24, s * 1.24);
                self.stroke_rounded_rect(box_r, s * 0.28, color, sw_sq);
            }
            SfIcon::AlignLeft => {
                let sw_a = (s * 0.165).clamp(1.25, 1.90);
                self.draw_line(cx - s * 0.66, cy - s * 0.44, cx + s * 0.66, cy - s * 0.44, color, sw_a);
                self.draw_line(cx - s * 0.66, cy, cx + s * 0.24, cy, color, sw_a);
                self.draw_line(cx - s * 0.66, cy + s * 0.44, cx + s * 0.48, cy + s * 0.44, color, sw_a);
            }
            SfIcon::AlignCenter => {
                let sw_a = (s * 0.165).clamp(1.25, 1.90);
                self.draw_line(cx - s * 0.66, cy - s * 0.44, cx + s * 0.66, cy - s * 0.44, color, sw_a);
                self.draw_line(cx - s * 0.42, cy, cx + s * 0.42, cy, color, sw_a);
                self.draw_line(cx - s * 0.54, cy + s * 0.44, cx + s * 0.54, cy + s * 0.44, color, sw_a);
            }
            SfIcon::AlignRight => {
                let sw_a = (s * 0.165).clamp(1.25, 1.90);
                self.draw_line(cx - s * 0.66, cy - s * 0.44, cx + s * 0.66, cy - s * 0.44, color, sw_a);
                self.draw_line(cx - s * 0.24, cy, cx + s * 0.66, cy, color, sw_a);
                self.draw_line(cx - s * 0.48, cy + s * 0.44, cx + s * 0.66, cy + s * 0.44, color, sw_a);
            }
        }
        let _ = D2D_SIZE_F::default();
    }

    // ========================================================================
    // GPU-Uploaded Dynamic Waterfall Bitmap (Spek Spectrogram)
    // ========================================================================

    #[allow(clippy::too_many_arguments)]
    pub fn update_and_draw_waterfall(
        &mut self,
        plot_rect: RectF,
        bins_db: &[f32],
        low24_bins_db: Option<&[f32]>,
        nyquist_hz: f32,
        display_max_hz: f32,
        advance_col: bool,
        dt_sec: f32,
    ) {
        let w = (plot_rect.w.round() as u32).clamp(120, 960);
        let h = 256u32;
        let nyq = nyquist_hz.max(8_000.0);
        let disp_max = display_max_hz.clamp(8_000.0, nyq);

        if self.waterfall_bmp.is_none() || self.waterfall_w != w || self.waterfall_h != h {
            self.waterfall_w = w;
            self.waterfall_h = h;
            self.waterfall_head_col = 0;
            self.waterfall_scroll_acc = 0.0;
            self.waterfall_display_max_hz = disp_max;
            self.waterfall_pixels = vec![0u8; (w * h * 4) as usize];
            self.waterfall_col_buf = vec![0u8; (h * 4) as usize];
            // Initialize dark background `#06070C`
            for px in self.waterfall_pixels.chunks_exact_mut(4) {
                px[0] = 12; // B
                px[1] = 7;  // G
                px[2] = 6;  // R
                px[3] = 255;
            }
            unsafe {
                let props = D2D1_BITMAP_PROPERTIES1 {
                    pixelFormat: D2D1_PIXEL_FORMAT {
                        format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        alphaMode: D2D1_ALPHA_MODE_IGNORE,
                    },
                    dpiX: 96.0,
                    dpiY: 96.0,
                    bitmapOptions: D2D1_BITMAP_OPTIONS_NONE,
                    colorContext: std::mem::ManuallyDrop::new(None),
                };
                self.waterfall_bmp = self
                    .dc
                    .CreateBitmap(
                        D2D_SIZE_U { width: w, height: h },
                        Some(self.waterfall_pixels.as_ptr() as *const c_void),
                        w * 4,
                        &props,
                    )
                    .ok();
            }
        } else if (self.waterfall_display_max_hz - disp_max).abs() > 120.0 {
            // Smoothly remap existing ring-buffer waterfall rows when frequency axis auto-expands (24k -> 48k -> 96k)
            let old_max = self.waterfall_display_max_hz.max(8_000.0);
            let stride = (w * 4) as usize;
            let mut remapped = vec![0u8; (w * h * 4) as usize];
            for px in remapped.chunks_exact_mut(4) {
                px[0] = 12;
                px[1] = 7;
                px[2] = 6;
                px[3] = 255;
            }
            if disp_max > old_max {
                let ratio = (old_max / disp_max).clamp(0.05, 1.0);
                for new_row in 0..(h as usize) {
                    let freq_norm_new = 1.0 - (new_row as f32) / ((h - 1) as f32);
                    if freq_norm_new <= ratio {
                        let freq_norm_old = (freq_norm_new / ratio).clamp(0.0, 1.0);
                        let old_row =
                            (((1.0 - freq_norm_old) * ((h - 1) as f32)).round() as usize)
                                .min((h - 1) as usize);
                        let src0 = old_row * stride;
                        let dst0 = new_row * stride;
                        remapped[dst0..dst0 + stride]
                            .copy_from_slice(&self.waterfall_pixels[src0..src0 + stride]);
                    }
                }
            }
            self.waterfall_pixels = remapped;
            self.waterfall_display_max_hz = disp_max;
            if let Some(ref bmp) = self.waterfall_bmp {
                unsafe {
                    let dst = D2D_RECT_U {
                        left: 0,
                        top: 0,
                        right: w,
                        bottom: h,
                    };
                    let _ = bmp.CopyFromMemory(
                        Some(&dst),
                        self.waterfall_pixels.as_ptr() as *const c_void,
                        w * 4,
                    );
                }
            }
        }

        if advance_col && !bins_db.is_empty() {
            // O(1) Ring-buffer column upload (~1 KB per column instead of 983 KB full-frame upload = 960x lighter!)
            self.waterfall_scroll_acc += dt_sec.clamp(0.001, 0.05) * 92.0;
            let shift_cols = (self.waterfall_scroll_acc.floor() as usize)
                .min(6)
                .min(w as usize - 1);
            if shift_cols >= 1 {
                self.waterfall_scroll_acc -= shift_cols as f32;
                let stride = (w * 4) as usize;
                let use_low24 = disp_max <= 24_050.0
                    && low24_bins_db.is_some_and(|l| l.len() >= 64);
                let low_cap_hz = nyq.min(24_000.0);
                if self.waterfall_col_buf.len() != (h * 4) as usize {
                    self.waterfall_col_buf.resize((h * 4) as usize, 0);
                }
                for row in 0..(h as usize) {
                    let freq_hz = (1.0 - (row as f32) / ((h - 1) as f32)) * disp_max;
                    let db = if let Some(low) = low24_bins_db.filter(|_| use_low24) {
                        let pos = ((freq_hz / low_cap_hz.max(1.0)) * ((low.len() - 1) as f32))
                            .clamp(0.0, (low.len() - 1) as f32);
                        let i0 = pos.floor() as usize;
                        let i1 = (i0 + 1).min(low.len() - 1);
                        let frac = pos - (i0 as f32);
                        low[i0] + (low[i1] - low[i0]) * frac
                    } else {
                        let pos = ((freq_hz / nyq) * ((bins_db.len() - 1) as f32))
                            .clamp(0.0, (bins_db.len() - 1) as f32);
                        let i0 = pos.floor() as usize;
                        let i1 = (i0 + 1).min(bins_db.len() - 1);
                        let frac = pos - (i0 as f32);
                        bins_db[i0] + (bins_db[i1] - bins_db[i0]) * frac
                    };
                    let (r, g, b) = spek_thermal_rgb(db);
                    let cp = row * 4;
                    self.waterfall_col_buf[cp] = b;
                    self.waterfall_col_buf[cp + 1] = g;
                    self.waterfall_col_buf[cp + 2] = r;
                    self.waterfall_col_buf[cp + 3] = 255;
                }
                for _ in 0..shift_cols {
                    let col = self.waterfall_head_col % w;
                    let col_off = (col * 4) as usize;
                    for row in 0..(h as usize) {
                        let cp = row * 4;
                        let p = row * stride + col_off;
                        self.waterfall_pixels[p..p + 4]
                            .copy_from_slice(&self.waterfall_col_buf[cp..cp + 4]);
                    }
                    if let Some(ref bmp) = self.waterfall_bmp {
                        unsafe {
                            let dst = D2D_RECT_U {
                                left: col,
                                top: 0,
                                right: col + 1,
                                bottom: h,
                            };
                            let _ = bmp.CopyFromMemory(
                                Some(&dst),
                                self.waterfall_col_buf.as_ptr() as *const c_void,
                                4,
                            );
                        }
                    }
                    self.waterfall_head_col = (col + 1) % w;
                }
            }
        }

        if let Some(ref bmp) = self.waterfall_bmp {
            let head = self.waterfall_head_col % w;
            unsafe {
                if head == 0 {
                    self.dc.DrawBitmap(
                        bmp,
                        Some(&to_d2d_rect(plot_rect)),
                        1.0,
                        D2D1_INTERPOLATION_MODE_LINEAR,
                        None,
                        None,
                    );
                } else {
                    // Draw ring buffer in 2 seamless slices: oldest `[head..w]` on the left, newest `[0..head]` on the right!
                    let right_cols = (w - head) as f32;
                    let split_x = plot_rect.x + plot_rect.w * (right_cols / (w as f32));
                    let dst_l = D2D_RECT_F {
                        left: plot_rect.x,
                        top: plot_rect.y,
                        right: split_x,
                        bottom: plot_rect.bottom(),
                    };
                    let src_l = D2D_RECT_F {
                        left: head as f32,
                        top: 0.0,
                        right: w as f32,
                        bottom: h as f32,
                    };
                    let dst_r = D2D_RECT_F {
                        left: split_x,
                        top: plot_rect.y,
                        right: plot_rect.right(),
                        bottom: plot_rect.bottom(),
                    };
                    let src_r = D2D_RECT_F {
                        left: 0.0,
                        top: 0.0,
                        right: head as f32,
                        bottom: h as f32,
                    };
                    self.dc.DrawBitmap(
                        bmp,
                        Some(&dst_l),
                        1.0,
                        D2D1_INTERPOLATION_MODE_LINEAR,
                        Some(&src_l),
                        None,
                    );
                    self.dc.DrawBitmap(
                        bmp,
                        Some(&dst_r),
                        1.0,
                        D2D1_INTERPOLATION_MODE_LINEAR,
                        Some(&src_r),
                        None,
                    );
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw_bgra_surface(
        &mut self,
        slot: usize,
        width: u32,
        height: u32,
        bgra_premul: &[u8],
        dest: RectF,
        radius: f32,
        linear: bool,
        opacity: f32,
    ) {
        let a = if opacity.is_finite() {
            opacity.clamp(0.0, 1.0)
        } else {
            1.0
        };
        if width == 0 || height == 0 || dest.w <= 0.0 || dest.h <= 0.0 || a <= 0.001 {
            return;
        }
        let Some(row_bytes) = width.checked_mul(4) else {
            return;
        };
        let Some(total_bytes) = (row_bytes as usize).checked_mul(height as usize) else {
            return;
        };
        if bgra_premul.len() < total_bytes {
            return;
        }
        if self.viz_surfaces.len() <= slot {
            self.viz_surfaces.resize_with(slot + 1, || None);
        }
        let need_create = !matches!(
            self.viz_surfaces[slot],
            Some((w, h, _)) if w == width && h == height
        );
        if need_create {
            unsafe {
                let props = D2D1_BITMAP_PROPERTIES1 {
                    pixelFormat: D2D1_PIXEL_FORMAT {
                        format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                    },
                    dpiX: 96.0,
                    dpiY: 96.0,
                    bitmapOptions: D2D1_BITMAP_OPTIONS_NONE,
                    colorContext: std::mem::ManuallyDrop::new(None),
                };
                self.viz_surfaces[slot] = self
                    .dc
                    .CreateBitmap(
                        D2D_SIZE_U { width, height },
                        Some(bgra_premul.as_ptr() as *const c_void),
                        row_bytes,
                        &props,
                    )
                    .ok()
                    .map(|bmp| (width, height, bmp));
            }
        } else if let Some((_, _, ref bmp)) = self.viz_surfaces[slot] {
            unsafe {
                let _ = bmp.CopyFromMemory(
                    None,
                    bgra_premul.as_ptr() as *const c_void,
                    row_bytes,
                );
            }
        }
        let Some((_, _, ref bmp)) = self.viz_surfaces[slot] else {
            return;
        };
        self.draw_d2d_bitmap_interp(bmp, dest, radius, linear, a);
    }

    pub fn draw_d2d_bitmap(
        &mut self,
        bmp: &ID2D1Bitmap1,
        dest: RectF,
        radius: f32,
        opacity: f32,
    ) {
        self.draw_d2d_bitmap_interp(bmp, dest, radius, true, opacity);
    }

    pub fn draw_cloudy_backdrop(
        &mut self,
        dest: RectF,
        radius: f32,
        params: &crate::viz_shaders_gpu::VizBackdropParams,
    ) -> bool {
        if !dest.w.is_finite() || !dest.h.is_finite() || dest.w <= 1.0 || dest.h <= 1.0 {
            return false;
        }
        if self.viz_shaders_gpu.is_none() && !self.viz_shaders_gpu_failed {
            match crate::viz_shaders_gpu::VizShadersGpu::new(&self.d3d_device, &self.dc) {
                Ok(gpu) => self.viz_shaders_gpu = Some(gpu),
                Err(err) => {
                    crate::logger::warn("viz_gpu", &format!("VizShadersGpu init failed: {err}"));
                    self.viz_shaders_gpu_failed = true;
                    return false;
                }
            }
        }
        let dpi = if self.dpi_scale.is_finite() {
            self.dpi_scale.max(1.0)
        } else {
            1.0
        };
        let mut phys_w = (dest.w * dpi).round().max(64.0);
        let mut phys_h = (dest.h * dpi).round().max(64.0);
        let max_w = match params.preset {
            crate::viz_shaders_gpu::CloudyBackdropPreset::Silk
            | crate::viz_shaders_gpu::CloudyBackdropPreset::Pool => 960.0_f32,
            crate::viz_shaders_gpu::CloudyBackdropPreset::Latent => 1920.0_f32,
        };
        if phys_w > max_w {
            let scale = max_w / phys_w;
            phys_w = max_w;
            phys_h = (phys_h * scale).max(64.0);
        }
        let w_px = (phys_w.round() as u32).clamp(64, 1920);
        let h_px = (phys_h.round() as u32).clamp(64, 1080);

        let bmp_opt = {
            let Some(ref mut gpu) = self.viz_shaders_gpu else {
                return false;
            };
            gpu.render(&self.dc, w_px, h_px, params).cloned()
        };
        let Some(bmp) = bmp_opt else {
            return false;
        };
        self.draw_d2d_bitmap(&bmp, dest, radius, 1.0);
        true
    }

    pub(crate) fn resolve_audiolink_target_px(
        dest_w_dip: f32,
        dest_h_dip: f32,
        dpi_scale: f32,
        tier: VisualRenderTier,
        feature_level: D3D_FEATURE_LEVEL,
        is_warp: bool,
    ) -> (u32, u32) {
        let (max_w, max_h): (f32, f32) = if is_warp {
            (640.0, 360.0)
        } else if feature_level.0 < D3D_FEATURE_LEVEL_11_0.0 {
            match tier {
                VisualRenderTier::Eco => (720.0, 405.0),
                VisualRenderTier::Balanced | VisualRenderTier::Lossless => (854.0, 480.0),
            }
        } else {
            match tier {
                VisualRenderTier::Lossless => (1280.0, 720.0),
                VisualRenderTier::Balanced => (1024.0, 576.0),
                VisualRenderTier::Eco => (854.0, 480.0),
            }
        };
        let dpi = if dpi_scale.is_finite() {
            dpi_scale.max(1.0)
        } else {
            1.0
        };
        let phys_w = (dest_w_dip * dpi).round();
        let phys_h = (dest_h_dip * dpi).round();
        if !phys_w.is_finite() || !phys_h.is_finite() {
            return (max_w.round() as u32, max_h.round() as u32);
        }
        let raw_w = phys_w.max(64.0);
        let raw_h = phys_h.max(64.0);
        let scale = (max_w / raw_w).min(max_h / raw_h).min(1.0);
        let w_px = (raw_w * scale).round().clamp(64.0, max_w) as u32;
        let h_px = (raw_h * scale).round().clamp(64.0, max_h) as u32;
        (w_px, h_px)
    }

    #[inline]
    fn is_low_power_viz_gpu(&self) -> bool {
        self.visual_render_tier == VisualRenderTier::Eco
            || self.d3d_is_warp
            || self.d3d_feature_level.0 < D3D_FEATURE_LEVEL_11_0.0
    }

    fn capped_gpu_target_px(&self, dest: RectF, max_w: f32, max_h: f32) -> (u32, u32) {
        let dpi = if self.dpi_scale.is_finite() {
            self.dpi_scale.max(1.0)
        } else {
            1.0
        };
        let phys_w = (dest.w * dpi).round();
        let phys_h = (dest.h * dpi).round();
        if !phys_w.is_finite() || !phys_h.is_finite() {
            return (max_w.round() as u32, max_h.round() as u32);
        }
        let raw_w = phys_w.max(64.0);
        let raw_h = phys_h.max(64.0);
        let scale = (max_w / raw_w).min(max_h / raw_h).min(1.0);
        let w_px = (raw_w * scale).round().clamp(64.0, max_w) as u32;
        let h_px = (raw_h * scale).round().clamp(64.0, max_h) as u32;
        (w_px, h_px)
    }

    fn ensure_audiolink_gpu_nonblocking(
        &mut self,
        demo: crate::viz_audiolink_gpu::AudioLinkDemo,
    ) -> GpuShaderDrawOutcome {
        if self.audiolink_gpu.is_some() {
            return GpuShaderDrawOutcome::Ready;
        }
        if self.audiolink_gpu_failed {
            return GpuShaderDrawOutcome::Failed;
        }
        if !crate::viz_shader_cache::ShaderProfile::supports_sm4(self.d3d_feature_level) {
            crate::logger::warn(
                "viz_gpu",
                &format!(
                    "D3D11 feature level 0x{:X} < 10_0; AudioLink GPU shaders unavailable, using D2D fallback",
                    self.d3d_feature_level.0
                ),
            );
            self.audiolink_gpu_failed = true;
            return GpuShaderDrawOutcome::Failed;
        }

        let profile = self.audiolink_shader_profile;
        match crate::viz_audiolink_gpu::AudioLinkGpu::try_get_vs_bytecode_nonblocking_for_profile(
            profile,
        ) {
            crate::viz_shader_cache::ShaderCacheStatus::Ready(vs_bc) => {
                match crate::viz_audiolink_gpu::AudioLinkGpu::new_with_vs_bytecode_and_profile(
                    &self.d3d_device,
                    &self.dc,
                    &vs_bc,
                    profile,
                ) {
                    Ok(gpu) => {
                        self.audiolink_gpu = Some(gpu);
                        GpuShaderDrawOutcome::Ready
                    }
                    Err(err) => {
                        if let Some(fb) = profile.fallback_profile() {
                            crate::logger::warn(
                                "viz_gpu",
                                &format!(
                                    "AudioLinkGpu init failed with {profile:?} ({err}); downgrading to {fb:?}"
                                ),
                            );
                            self.audiolink_shader_profile = fb;
                            crate::viz_audiolink_gpu::AudioLinkGpu::enqueue_ps_compile_nonblocking_for_profile(demo, fb);
                            match crate::viz_audiolink_gpu::AudioLinkGpu::try_get_vs_bytecode_nonblocking_for_profile(fb) {
                                crate::viz_shader_cache::ShaderCacheStatus::Ready(fb_bc) => {
                                    match crate::viz_audiolink_gpu::AudioLinkGpu::new_with_vs_bytecode_and_profile(
                                        &self.d3d_device,
                                        &self.dc,
                                        &fb_bc,
                                        fb,
                                    ) {
                                        Ok(gpu) => {
                                            self.audiolink_gpu = Some(gpu);
                                            return GpuShaderDrawOutcome::Ready;
                                        }
                                        Err(fb_err) => {
                                            crate::logger::warn(
                                                "viz_gpu",
                                                &format!("AudioLinkGpu {fb:?} fallback init failed: {fb_err}"),
                                            );
                                        }
                                    }
                                }
                                crate::viz_shader_cache::ShaderCacheStatus::Compiling => {
                                    return GpuShaderDrawOutcome::Compiling;
                                }
                                crate::viz_shader_cache::ShaderCacheStatus::Failed(fb_err) => {
                                    crate::logger::warn(
                                        "viz_gpu",
                                        &format!("AudioLinkGpu {fb:?} VS compile failed: {fb_err}"),
                                    );
                                }
                            }
                        } else {
                            crate::logger::warn(
                                "viz_gpu",
                                &format!("AudioLinkGpu init failed: {err}"),
                            );
                        }
                        self.audiolink_gpu_failed = true;
                        GpuShaderDrawOutcome::Failed
                    }
                }
            }
            crate::viz_shader_cache::ShaderCacheStatus::Compiling => {
                crate::viz_audiolink_gpu::AudioLinkGpu::enqueue_ps_compile_nonblocking_for_profile(
                    demo, profile,
                );
                GpuShaderDrawOutcome::Compiling
            }
            crate::viz_shader_cache::ShaderCacheStatus::Failed(err) => {
                if let Some(fb) = profile.fallback_profile() {
                    crate::logger::warn(
                        "viz_gpu",
                        &format!(
                            "AudioLinkGpu VS compile failed with {profile:?} ({err}); downgrading to {fb:?}"
                        ),
                    );
                    self.audiolink_shader_profile = fb;
                    let _ = crate::viz_audiolink_gpu::AudioLinkGpu::try_get_vs_bytecode_nonblocking_for_profile(fb);
                    crate::viz_audiolink_gpu::AudioLinkGpu::enqueue_ps_compile_nonblocking_for_profile(demo, fb);
                    return GpuShaderDrawOutcome::Compiling;
                }
                crate::logger::warn(
                    "viz_gpu",
                    &format!("AudioLinkGpu VS compile failed: {err}"),
                );
                self.audiolink_gpu_failed = true;
                GpuShaderDrawOutcome::Failed
            }
        }
    }

    fn ensure_viz_shaders_gpu_nonblocking(
        &mut self,
        enqueue_backdrop: Option<crate::viz_shaders_gpu::CloudyBackdropPreset>,
    ) -> GpuShaderDrawOutcome {
        if self.viz_shaders_gpu.is_some() {
            return GpuShaderDrawOutcome::Ready;
        }
        if self.viz_shaders_gpu_failed {
            return GpuShaderDrawOutcome::Failed;
        }
        if !crate::viz_shader_cache::ShaderProfile::supports_sm4(self.d3d_feature_level) {
            crate::logger::warn(
                "viz_gpu",
                &format!(
                    "D3D11 feature level 0x{:X} < 10_0; VizShadersGpu unavailable",
                    self.d3d_feature_level.0
                ),
            );
            self.viz_shaders_gpu_failed = true;
            return GpuShaderDrawOutcome::Failed;
        }
        let enqueue_ps = |prof| {
            if let Some(preset) = enqueue_backdrop {
                crate::viz_shaders_gpu::VizShadersGpu::enqueue_backdrop_ps_nonblocking_for_profile(
                    preset, prof,
                );
            } else {
                crate::viz_shaders_gpu::VizShadersGpu::enqueue_osu_lazer_ps_nonblocking_for_profile(
                    prof,
                );
            }
        };

        let profile = self.viz_shaders_profile;
        match crate::viz_shaders_gpu::VizShadersGpu::try_get_vs_bytecode_nonblocking_for_profile(
            profile,
        ) {
            crate::viz_shader_cache::ShaderCacheStatus::Ready(vs_bc) => {
                match crate::viz_shaders_gpu::VizShadersGpu::new_with_vs_bytecode_and_profile(
                    &self.d3d_device,
                    &self.dc,
                    &vs_bc,
                    profile,
                ) {
                    Ok(gpu) => {
                        self.viz_shaders_gpu = Some(gpu);
                        GpuShaderDrawOutcome::Ready
                    }
                    Err(err) => {
                        if let Some(fb) = profile.fallback_profile() {
                            crate::logger::warn(
                                "viz_gpu",
                                &format!(
                                    "VizShadersGpu init failed with {profile:?} ({err}); downgrading to {fb:?}"
                                ),
                            );
                            self.viz_shaders_profile = fb;
                            enqueue_ps(fb);
                            match crate::viz_shaders_gpu::VizShadersGpu::try_get_vs_bytecode_nonblocking_for_profile(fb) {
                                crate::viz_shader_cache::ShaderCacheStatus::Ready(fb_bc) => {
                                    if let Ok(gpu) = crate::viz_shaders_gpu::VizShadersGpu::new_with_vs_bytecode_and_profile(
                                        &self.d3d_device,
                                        &self.dc,
                                        &fb_bc,
                                        fb,
                                    ) {
                                        self.viz_shaders_gpu = Some(gpu);
                                        return GpuShaderDrawOutcome::Ready;
                                    }
                                }
                                crate::viz_shader_cache::ShaderCacheStatus::Compiling => {
                                    return GpuShaderDrawOutcome::Compiling;
                                }
                                crate::viz_shader_cache::ShaderCacheStatus::Failed(_) => {}
                            }
                        } else {
                            crate::logger::warn("viz_gpu", &format!("VizShadersGpu init failed: {err}"));
                        }
                        self.viz_shaders_gpu_failed = true;
                        GpuShaderDrawOutcome::Failed
                    }
                }
            }
            crate::viz_shader_cache::ShaderCacheStatus::Compiling => {
                enqueue_ps(profile);
                GpuShaderDrawOutcome::Compiling
            }
            crate::viz_shader_cache::ShaderCacheStatus::Failed(err) => {
                if let Some(fb) = profile.fallback_profile() {
                    crate::logger::warn(
                        "viz_gpu",
                        &format!(
                            "VizShadersGpu VS compile failed with {profile:?} ({err}); downgrading to {fb:?}"
                        ),
                    );
                    self.viz_shaders_profile = fb;
                    let _ = crate::viz_shaders_gpu::VizShadersGpu::try_get_vs_bytecode_nonblocking_for_profile(fb);
                    enqueue_ps(fb);
                    return GpuShaderDrawOutcome::Compiling;
                }
                crate::logger::warn("viz_gpu", &format!("VizShadersGpu VS compile failed: {err}"));
                self.viz_shaders_gpu_failed = true;
                GpuShaderDrawOutcome::Failed
            }
        }
    }

    pub fn draw_osu_lazer_stage(
        &mut self,
        dest: RectF,
        radius: f32,
        params: &crate::viz_shaders_gpu::OsuLazerParams,
    ) -> bool {
        if !dest.w.is_finite() || !dest.h.is_finite() || dest.w <= 1.0 || dest.h <= 1.0 {
            return false;
        }
        if self.viz_shaders_gpu.is_none() && !self.viz_shaders_gpu_failed {
            match crate::viz_shaders_gpu::VizShadersGpu::new(&self.d3d_device, &self.dc) {
                Ok(gpu) => self.viz_shaders_gpu = Some(gpu),
                Err(err) => {
                    crate::logger::warn("viz_gpu", &format!("VizShadersGpu init failed: {err}"));
                    self.viz_shaders_gpu_failed = true;
                    return false;
                }
            }
        }
        let (max_w, max_h) = if self.d3d_is_warp {
            (720.0, 450.0)
        } else if self.is_low_power_viz_gpu() {
            (960.0, 600.0)
        } else {
            (1440.0, 900.0)
        };
        let (w_px, h_px) = self.capped_gpu_target_px(dest, max_w, max_h);
        let bmp_opt = {
            let Some(ref mut gpu) = self.viz_shaders_gpu else {
                return false;
            };
            gpu.render_osu_lazer(&self.dc, w_px, h_px, params).cloned()
        };
        if self.viz_shaders_gpu.as_ref().is_some_and(|g| g.is_device_lost()) {
            self.viz_shaders_gpu = None;
            self.viz_shaders_gpu_failed = true;
            return false;
        }
        let Some(bmp) = bmp_opt else {
            return false;
        };
        self.draw_d2d_bitmap(&bmp, dest, radius, 1.0);
        true
    }

    pub fn draw_audiolink_demo(
        &mut self,
        dest: RectF,
        radius: f32,
        demo: crate::viz_audiolink_gpu::AudioLinkDemo,
        bus: &crate::viz_audiolink_gpu::AudioLinkBus,
        time_sec: f32,
    ) -> bool {
        if !dest.w.is_finite() || !dest.h.is_finite() || dest.w <= 1.0 || dest.h <= 1.0 {
            return false;
        }
        if demo == crate::viz_audiolink_gpu::AudioLinkDemo::CurvedStage
            && self.audiolink_curved_stage_unavailable
        {
            return false;
        }
        if self.audiolink_gpu.is_none() && !self.audiolink_gpu_failed {
            match crate::viz_audiolink_gpu::AudioLinkGpu::new(&self.d3d_device, &self.dc) {
                Ok(gpu) => self.audiolink_gpu = Some(gpu),
                Err(err) => {
                    crate::logger::warn("viz_gpu", &format!("AudioLinkGpu init failed: {err}"));
                    self.audiolink_gpu_failed = true;
                    return false;
                }
            }
        }
        let (w_px, h_px) = Self::resolve_audiolink_target_px(
            dest.w,
            dest.h,
            self.dpi_scale,
            self.visual_render_tier,
            self.d3d_feature_level,
            self.d3d_is_warp,
        );
        let bmp_opt = {
            let Some(ref mut gpu) = self.audiolink_gpu else {
                return false;
            };
            gpu.render(&self.dc, w_px, h_px, demo, bus, time_sec).cloned()
        };
        if self.audiolink_gpu.as_ref().is_some_and(|g| g.is_device_lost()) {
            self.audiolink_gpu = None;
            self.audiolink_gpu_failed = true;
            return false;
        }
        let Some(bmp) = bmp_opt else {
            if demo == crate::viz_audiolink_gpu::AudioLinkDemo::CurvedStage {
                self.audiolink_curved_stage_unavailable = true;
            }
            return false;
        };
        self.draw_d2d_bitmap(&bmp, dest, radius, 1.0);
        true
    }

    /// Non-blocking AudioLink GPU draw: never runs `D3DCompile` on the UI thread.
    /// Returns [`GpuShaderDrawOutcome::Compiling`] while cold HLSL compiles asynchronously on the
    /// background shader worker, or [`GpuShaderDrawOutcome::Ready`] once composited at `opacity`.
    pub fn draw_audiolink_demo_nonblocking(
        &mut self,
        dest: RectF,
        radius: f32,
        demo: crate::viz_audiolink_gpu::AudioLinkDemo,
        bus: &crate::viz_audiolink_gpu::AudioLinkBus,
        time_sec: f32,
        opacity: f32,
    ) -> GpuShaderDrawOutcome {
        if !dest.w.is_finite() || !dest.h.is_finite() || dest.w <= 1.0 || dest.h <= 1.0 {
            return GpuShaderDrawOutcome::Failed;
        }
        if demo == crate::viz_audiolink_gpu::AudioLinkDemo::CurvedStage
            && self.audiolink_curved_stage_unavailable
        {
            return GpuShaderDrawOutcome::Failed;
        }
        let init_outcome = self.ensure_audiolink_gpu_nonblocking(demo);
        if init_outcome != GpuShaderDrawOutcome::Ready {
            return init_outcome;
        }
        let (w_px, h_px) = Self::resolve_audiolink_target_px(
            dest.w,
            dest.h,
            self.dpi_scale,
            self.visual_render_tier,
            self.d3d_feature_level,
            self.d3d_is_warp,
        );
        let low_power = self.is_low_power_viz_gpu();
        let status = {
            let Some(ref mut gpu) = self.audiolink_gpu else {
                return GpuShaderDrawOutcome::Failed;
            };
            gpu.render_nonblocking_with_quality(&self.dc, w_px, h_px, demo, bus, time_sec, low_power)
        };
        match status {
            crate::viz_audiolink_gpu::AudioLinkGpuRenderStatus::Ready(bmp) => {
                self.draw_d2d_bitmap(&bmp, dest, radius, opacity);
                GpuShaderDrawOutcome::Ready
            }
            crate::viz_audiolink_gpu::AudioLinkGpuRenderStatus::Compiling => {
                GpuShaderDrawOutcome::Compiling
            }
            crate::viz_audiolink_gpu::AudioLinkGpuRenderStatus::Failed => {
                if self.audiolink_gpu.as_ref().is_some_and(|g| g.is_device_lost()) {
                    self.audiolink_gpu = None;
                    self.audiolink_gpu_failed = true;
                }
                if demo == crate::viz_audiolink_gpu::AudioLinkDemo::CurvedStage {
                    self.audiolink_curved_stage_unavailable = true;
                }
                GpuShaderDrawOutcome::Failed
            }
        }
    }

    /// Non-blocking Cloudy/Folia backdrop draw (used by AudioLink `SilkBackdrop` demo).
    pub fn draw_cloudy_backdrop_nonblocking(
        &mut self,
        dest: RectF,
        radius: f32,
        params: &crate::viz_shaders_gpu::VizBackdropParams,
        opacity: f32,
    ) -> GpuShaderDrawOutcome {
        if !dest.w.is_finite() || !dest.h.is_finite() || dest.w <= 1.0 || dest.h <= 1.0 {
            return GpuShaderDrawOutcome::Failed;
        }
        let init_outcome = self.ensure_viz_shaders_gpu_nonblocking(Some(params.preset));
        if init_outcome != GpuShaderDrawOutcome::Ready {
            return init_outcome;
        }
        let dpi = if self.dpi_scale.is_finite() {
            self.dpi_scale.max(1.0)
        } else {
            1.0
        };
        let mut phys_w = (dest.w * dpi).round().max(64.0);
        let mut phys_h = (dest.h * dpi).round().max(64.0);
        let max_w = if self.d3d_is_warp {
            640.0_f32
        } else {
            match params.preset {
                crate::viz_shaders_gpu::CloudyBackdropPreset::Silk
                | crate::viz_shaders_gpu::CloudyBackdropPreset::Pool => {
                    if self.is_low_power_viz_gpu() {
                        768.0_f32
                    } else {
                        960.0_f32
                    }
                }
                crate::viz_shaders_gpu::CloudyBackdropPreset::Latent => {
                    if self.is_low_power_viz_gpu() {
                        1280.0_f32
                    } else {
                        1920.0_f32
                    }
                }
            }
        };
        if phys_w > max_w {
            let scale = max_w / phys_w;
            phys_w = max_w;
            phys_h = (phys_h * scale).max(64.0);
        }
        let w_px = (phys_w.round() as u32).clamp(64, 1920);
        let h_px = (phys_h.round() as u32).clamp(64, 1080);

        let status = {
            let Some(ref mut gpu) = self.viz_shaders_gpu else {
                return GpuShaderDrawOutcome::Failed;
            };
            gpu.render_nonblocking(&self.dc, w_px, h_px, params)
        };
        match status {
            crate::viz_shaders_gpu::VizShaderRenderStatus::Ready(bmp) => {
                self.draw_d2d_bitmap(&bmp, dest, radius, opacity);
                GpuShaderDrawOutcome::Ready
            }
            crate::viz_shaders_gpu::VizShaderRenderStatus::Compiling => {
                GpuShaderDrawOutcome::Compiling
            }
            crate::viz_shaders_gpu::VizShaderRenderStatus::Failed => {
                if self.viz_shaders_gpu.as_ref().is_some_and(|g| g.is_device_lost()) {
                    self.viz_shaders_gpu = None;
                    self.viz_shaders_gpu_failed = true;
                }
                GpuShaderDrawOutcome::Failed
            }
        }
    }

    /// Non-blocking osu!lazer stage draw.
    pub fn draw_osu_lazer_stage_nonblocking(
        &mut self,
        dest: RectF,
        radius: f32,
        params: &crate::viz_shaders_gpu::OsuLazerParams,
        opacity: f32,
    ) -> GpuShaderDrawOutcome {
        if !dest.w.is_finite() || !dest.h.is_finite() || dest.w <= 1.0 || dest.h <= 1.0 {
            return GpuShaderDrawOutcome::Failed;
        }
        let init_outcome = self.ensure_viz_shaders_gpu_nonblocking(None);
        if init_outcome != GpuShaderDrawOutcome::Ready {
            return init_outcome;
        }
        let (max_w, max_h) = if self.d3d_is_warp {
            (720.0, 450.0)
        } else if self.is_low_power_viz_gpu() {
            (960.0, 600.0)
        } else {
            (1440.0, 900.0)
        };
        let (w_px, h_px) = self.capped_gpu_target_px(dest, max_w, max_h);
        let status = {
            let Some(ref mut gpu) = self.viz_shaders_gpu else {
                return GpuShaderDrawOutcome::Failed;
            };
            gpu.render_osu_lazer_nonblocking(&self.dc, w_px, h_px, params)
        };
        match status {
            crate::viz_shaders_gpu::VizShaderRenderStatus::Ready(bmp) => {
                self.draw_d2d_bitmap(&bmp, dest, radius, opacity);
                GpuShaderDrawOutcome::Ready
            }
            crate::viz_shaders_gpu::VizShaderRenderStatus::Compiling => {
                GpuShaderDrawOutcome::Compiling
            }
            crate::viz_shaders_gpu::VizShaderRenderStatus::Failed => {
                if self.viz_shaders_gpu.as_ref().is_some_and(|g| g.is_device_lost()) {
                    self.viz_shaders_gpu = None;
                    self.viz_shaders_gpu_failed = true;
                }
                GpuShaderDrawOutcome::Failed
            }
        }
    }

    /// Drops `AudioLinkGpu` (DXGI render surface, `_AudioTexture`, pixel shaders) without touching
    /// `VizShadersGpu` or other visualizer bitmaps. Session-level `audiolink_curved_stage_unavailable`
    /// remains latched if the 3D stage failed earlier in this session.
    pub fn release_audiolink_gpu_only(&mut self) {
        if self.audiolink_gpu.take().is_some() {
            self.gpu_staging_dirty = true;
        }
    }

    /// Drops `VizShadersGpu` (Cloudy/Folia backdrop & osu!lazer shader engine + render surface).
    pub fn release_viz_shaders_gpu(&mut self) {
        if self.viz_shaders_gpu.take().is_some() {
            self.gpu_staging_dirty = true;
        }
    }

    #[inline]
    pub fn is_audiolink_curved_stage_unavailable(&self) -> bool {
        self.audiolink_curved_stage_unavailable
    }

    #[cfg(test)]
    pub fn force_audiolink_curved_stage_failed_for_test(&mut self) {
        self.audiolink_curved_stage_unavailable = true;
        if let Some(ref mut gpu) = self.audiolink_gpu {
            gpu.force_slot_failed_for_test(crate::viz_audiolink_gpu::AudioLinkDemo::CurvedStage);
        }
    }

    #[cfg(test)]
    pub fn force_audiolink_gpu_failed_for_test(&mut self) {
        self.audiolink_gpu = None;
        self.audiolink_gpu_failed = true;
        self.audiolink_curved_stage_unavailable = true;
    }

    /// Releases a specific CPU-uploaded visualizer BGRA bitmap slot (e.g. `SLOT_WMP_ALCHEMY`).
    pub fn release_viz_surface_slot(&mut self, slot: usize) {
        if let Some(entry) = self.viz_surfaces.get_mut(slot) {
            if entry.take().is_some() {
                self.gpu_staging_dirty = true;
            }
        }
    }

    /// Fully releases all AudioLink GPU/VRAM resources (`AudioLinkGpu`, WMP Alchemy surface,
    /// and in-RAM DXBC blob copies while preserving the persistent disk shader cache).
    pub fn release_audiolink_gpu_resources(&mut self) {
        self.release_audiolink_gpu_only();
        self.release_viz_surface_slot(2);
        crate::viz_shader_cache::clear_ram_cache();
    }

    /// Fully releases all Visualizer GPU/VRAM & staging resources on page leave, Lyrics overlay,
    /// Minimal Mode, or minimize (`AudioLinkGpu`, `VizShadersGpu`, `viz_surfaces`, `waterfall_bmp`,
    /// and RAM DXBC blob copies).
    pub fn release_visualizer_gpu_resources(&mut self) {
        self.release_audiolink_gpu_only();
        self.release_viz_shaders_gpu();
        if self.viz_surfaces.iter().any(|s| s.is_some()) {
            self.gpu_staging_dirty = true;
        }
        self.viz_surfaces.clear();
        self.viz_surfaces.shrink_to_fit();
        if self.waterfall_bmp.take().is_some() {
            self.gpu_staging_dirty = true;
        }
        self.waterfall_pixels.clear();
        self.waterfall_pixels.shrink_to_fit();
        self.waterfall_col_buf.clear();
        self.waterfall_col_buf.shrink_to_fit();
        self.waterfall_w = 0;
        self.waterfall_h = 0;
        crate::viz_shader_cache::clear_ram_cache();
    }

    #[inline]
    pub fn has_audiolink_gpu(&self) -> bool {
        self.audiolink_gpu.is_some()
    }

    #[inline]
    pub fn has_viz_shaders_gpu(&self) -> bool {
        self.viz_shaders_gpu.is_some()
    }

    #[inline]
    pub fn viz_surface_count(&self) -> usize {
        self.viz_surfaces.iter().filter(|s| s.is_some()).count()
    }

    fn draw_d2d_bitmap_interp(
        &self,
        bmp: &ID2D1Bitmap1,
        dest: RectF,
        radius: f32,
        linear: bool,
        opacity: f32,
    ) {
        let a = if opacity.is_finite() {
            opacity.clamp(0.0, 1.0)
        } else {
            1.0
        };
        if dest.w <= 0.0 || dest.h <= 0.0 || a <= 0.001 {
            return;
        }
        let clipped = if radius.is_finite() && radius > 0.5 {
            self.push_rounded_clip(dest, radius)
        } else {
            false
        };
        let interp = if linear {
            D2D1_INTERPOLATION_MODE_LINEAR
        } else {
            D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR
        };
        unsafe {
            self.dc.DrawBitmap(
                bmp,
                Some(&to_d2d_rect(dest)),
                a,
                interp,
                None,
                None,
            );
        }
        if clipped {
            self.pop_layer();
        }
    }
}

/// Spek high-contrast thermal LUT (-108 dBFS -> 0 dBFS)
pub(in crate::d2d_renderer) fn spek_thermal_rgb(db: f32) -> (u8, u8, u8) {
    pub(in crate::d2d_renderer) const STOPS: &[(f32, f32, f32, f32)] = &[
        (0.00, 6.0, 7.0, 12.0),
        (0.16, 24.0, 14.0, 58.0),
        (0.34, 88.0, 19.0, 112.0),
        (0.54, 190.0, 34.0, 76.0),
        (0.74, 246.0, 126.0, 29.0),
        (0.90, 253.0, 224.0, 72.0),
        (1.00, 255.0, 255.0, 255.0),
    ];
    let x = ((db + 106.0) / 104.0).clamp(0.0, 1.0);
    for k in 0..(STOPS.len() - 1) {
        let s0 = STOPS[k];
        let s1 = STOPS[k + 1];
        if x >= s0.0 && x <= s1.0 {
            let u = (x - s0.0) / (s1.0 - s0.0).max(1e-5);
            return (
                (s0.1 + (s1.1 - s0.1) * u) as u8,
                (s0.2 + (s1.2 - s0.2) * u) as u8,
                (s0.3 + (s1.3 - s0.3) * u) as u8,
            );
        }
    }
    (255, 255, 255)
}

/// Extracts 4 rich, vibrant colors from the 4 quadrants of an album cover for LyricsBlossom's flowing mesh!
pub(in crate::d2d_renderer) fn extract_quadrant_palette(bgra: &[u8], w: u32, h: u32) -> [Color; 4] {
    let default_pal = [
        Color::rgb(138, 36, 68),
        Color::rgb(42, 66, 128),
        Color::rgb(96, 38, 114),
        Color::rgb(28, 78, 96),
    ];
    if w < 4 || h < 4 || bgra.len() < (w * h * 4) as usize {
        return default_pal;
    }

    let hw = w / 2;
    let hh = h / 2;
    let quads = [(0, 0, hw, hh), (hw, 0, w, hh), (0, hh, hw, h), (hw, hh, w, h)];
    let mut out = default_pal;

    for (qi, &(x0, y0, x1, y1)) in quads.iter().enumerate() {
        let mut r_sum = 0.0f32;
        let mut g_sum = 0.0f32;
        let mut b_sum = 0.0f32;
        let mut w_sum = 0.0f32;

        let step_x = ((x1 - x0) / 8).max(1);
        let step_y = ((y1 - y0) / 8).max(1);
        let mut y = y0;
        while y < y1 {
            let mut x = x0;
            while x < x1 {
                let idx = ((y * w + x) * 4) as usize;
                let b = (bgra[idx] as f32) / 255.0;
                let g = (bgra[idx + 1] as f32) / 255.0;
                let r = (bgra[idx + 2] as f32) / 255.0;
                let mx = r.max(g).max(b);
                let mn = r.min(g).min(b);
                let sat = if mx > 0.02 { (mx - mn) / mx } else { 0.0 };
                let weight = 0.25 + sat * 2.2 + (1.0 - (mx - 0.55).abs()) * 0.5;
                r_sum += r * weight;
                g_sum += g * weight;
                b_sum += b * weight;
                w_sum += weight;
                x += step_x;
            }
            y += step_y;
        }
        if w_sum > 0.01 {
            let mut r = r_sum / w_sum;
            let mut g = g_sum / w_sum;
            let mut b = b_sum / w_sum;
            // Boost saturation mildly and keep luminance comfortable for white lyrics legibility (4.5:1+)
            let avg = (r + g + b) / 3.0;
            r = (avg + (r - avg) * 1.32).clamp(0.06, 0.72);
            g = (avg + (g - avg) * 1.32).clamp(0.06, 0.72);
            b = (avg + (b - avg) * 1.32).clamp(0.06, 0.72);
            out[qi] = Color { r, g, b, a: 1.0 };
        }
    }
    out
}

#[cfg(test)]
mod aurora_opt_tests {
    use super::*;
    use windows::core::{w, PCWSTR};
    use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassW, CS_HREDRAW, CS_VREDRAW,
        WNDCLASSW, WS_EX_NOREDIRECTIONBITMAP, WS_POPUP,
    };

    const ART_URL: &str = "https://example.com/aurora-tier-test-cover.jpg";

    fn make_host_window() -> HWND {
        unsafe extern "system" fn test_wnd_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
            DefWindowProcW(h, m, w, l)
        }
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let hinst: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
            let cls = w!("AMLightAuroraTierUnitTestHost");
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
                PCWSTR(w!("AM Light Aurora Tier Test").as_ptr()),
                WS_POPUP,
                0,
                0,
                480,
                360,
                None,
                None,
                Some(hinst),
                None,
            )
            .expect("CreateWindowExW for aurora tier test")
        }
    }

    fn palette() -> [Color; 4] {
        [
            Color::rgb(122, 32, 62),
            Color::rgb(36, 58, 118),
            Color::rgb(88, 34, 108),
            Color::rgb(24, 72, 92),
        ]
    }

    fn upload_art(renderer: &mut D2DRenderer) {
        let mut pixels = vec![0u8; 64 * 64 * 4];
        for y in 0..64u32 {
            for x in 0..64u32 {
                let idx = ((y * 64 + x) * 4) as usize;
                pixels[idx] = (x * 4) as u8;
                pixels[idx + 1] = (y * 4) as u8;
                pixels[idx + 2] = 180;
                pixels[idx + 3] = 255;
            }
        }
        assert!(renderer.upload_decoded_artwork(
            ART_URL.to_string(),
            DecodedArtworkCpu {
                pixels,
                width: 64,
                height: 64,
                palette: palette(),
            },
            true,
        ));
    }

    /// Draws one artwork aurora frame and returns the mean BGR of the backbuffer's aurora region.
    fn draw_art_frame(renderer: &mut D2DRenderer, phase: f32) -> [f64; 3] {
        let pal = palette();
        renderer.begin_draw(Color::rgb(10, 10, 14));
        assert!(renderer.draw_lyrics_artwork_mesh_bg(
            RectF::new(0.0, 0.0, 320.0, 240.0),
            Some(ART_URL),
            phase,
            0.2,
            &pal,
            true,
        ));
        unsafe {
            let (mut dx, mut dy) = (0.0f32, 0.0f32);
            renderer.dc.GetDpi(&mut dx, &mut dy);
            assert!((dx - 144.0).abs() < 0.1 && (dy - 144.0).abs() < 0.1);
            assert_eq!(renderer.dc.GetPrimitiveBlend(), D2D1_PRIMITIVE_BLEND_SOURCE_OVER);
            assert!(renderer.dc.EndDraw(None, None).is_ok());
        }
        let (bw, bh, px) = renderer
            .readback_backbuffer_bgra()
            .expect("readback aurora backbuffer");
        let mut sum = [0f64; 3];
        let mut n = 0f64;
        // Aurora covers physical (0,0)-(480,360) at 150% DPI; sample its interior.
        for y in (16..bh.min(344)).step_by(4) {
            for x in (16..bw.min(464)).step_by(4) {
                let i = ((y * bw + x) * 4) as usize;
                sum[0] += px[i] as f64;
                sum[1] += px[i + 1] as f64;
                sum[2] += px[i + 2] as f64;
                n += 1.0;
            }
        }
        [sum[0] / n, sum[1] / n, sum[2] / n]
    }

    #[test]
    fn lyrics_aurora_is_decoupled_from_visual_render_tier_and_keeps_v030_fidelity() {
        let hwnd = make_host_window();
        let mut renderer = D2DRenderer::new(hwnd, 480, 360, 1.5).expect("D2DRenderer::new");
        upload_art(&mut renderer);
        let fp16 = renderer.use_fp16_aurora();
        let expect_dim = if fp16 { 384 } else { 320 };
        let mut lossless_mean: Option<[f64; 3]> = None;

        for tier in VisualRenderTier::all() {
            renderer.set_visual_render_tier(tier);
            // Force a fresh 30 Hz timer window so each tier renders the exact same phase cleanly.
            renderer.mesh_last_bake_at = None;
            assert!(renderer.will_lyrics_aurora_rebake(Some(ART_URL), true));

            let seq0 = renderer.lyrics_aurora_bake_seq();
            let renders0 = renderer.aurora_opt.stat_cache_renders_d2d;
            let mean = draw_art_frame(&mut renderer, 0.8);
            assert_eq!(renderer.lyrics_aurora_bake_seq(), seq0 + 1, "{tier:?}");
            unsafe {
                let mesh = renderer.lyrics_mesh_bmp.as_ref().expect("mesh allocated");
                let out = renderer.lyrics_mesh_out_bmp.as_ref().expect("out allocated");
                assert_eq!(mesh.GetPixelSize().width, expect_dim, "{tier:?}");
                assert_eq!(out.GetPixelSize().height, expect_dim, "{tier:?}");
            }
            if fp16 {
                assert_eq!(
                    renderer.aurora_opt.cached_output_dims(),
                    Some((480, 360)),
                    "{tier:?} cache must be physical-pixel sized"
                );
                assert_eq!(renderer.aurora_opt.stat_cache_renders_d2d, renders0 + 1, "{tier:?}");
            }
            assert!(mean[0] + mean[1] + mean[2] > 30.0, "{tier:?} aurora must not be black");
            match tier {
                VisualRenderTier::Lossless => lossless_mean = Some(mean),
                _ => {
                    let reference = lossless_mean.expect("lossless reference");
                    for c in 0..3 {
                        assert!(
                            (mean[c] - reference[c]).abs() < 0.01,
                            "{tier:?} mean {mean:?} diverged from Lossless {reference:?}"
                        );
                    }
                }
            }

            // Switching visual render tier live must NOT drop or force-rebake lyrics aurora surfaces.
            let next_tier = match tier {
                VisualRenderTier::Lossless => VisualRenderTier::Eco,
                VisualRenderTier::Balanced => VisualRenderTier::Lossless,
                VisualRenderTier::Eco => VisualRenderTier::Balanced,
            };
            let seq_before_switch = renderer.lyrics_aurora_bake_seq();
            let blits_before = renderer.aurora_opt.stat_cache_blits;
            let renders_before = renderer.aurora_opt.stat_cache_renders_d2d;
            renderer.set_visual_render_tier(next_tier);
            assert!(!renderer.will_lyrics_aurora_rebake(Some(ART_URL), true));
            let cached_mean = draw_art_frame(&mut renderer, 0.8);
            assert_eq!(renderer.lyrics_aurora_bake_seq(), seq_before_switch);
            if fp16 {
                assert_eq!(renderer.aurora_opt.stat_cache_blits, blits_before + 1);
                assert_eq!(renderer.aurora_opt.stat_cache_renders_d2d, renders_before);
                for c in 0..3 {
                    assert!((cached_mean[c] - mean[c]).abs() < 0.01);
                }
            }
            renderer.set_visual_render_tier(tier);

            // After >= 33 ms elapses, aurora always rebakes smoothly (no pause freeze).
            std::thread::sleep(std::time::Duration::from_millis(40));
            assert!(renderer.will_lyrics_aurora_rebake(Some(ART_URL), true));
            let _ = draw_art_frame(&mut renderer, 1.6);
            assert_eq!(renderer.lyrics_aurora_bake_seq(), seq_before_switch + 1, "{tier:?}");
        }

        // Full frame + partial dirty-rect frame through real present path, then release cache.
        renderer.set_visual_render_tier(VisualRenderTier::Eco);
        let pal = palette();
        renderer.begin_draw(Color::rgb(10, 10, 14));
        assert!(renderer.draw_lyrics_artwork_mesh_bg(
            RectF::new(0.0, 0.0, 320.0, 240.0),
            Some(ART_URL),
            4.0,
            0.1,
            &pal,
            false,
        ));
        renderer.end_draw_and_present(false);
        let dirty_plan = DirtyFramePlan {
            dirty_rects_dip: vec![RectF::new(40.0, 40.0, 160.0, 120.0)],
            force_full: false,
        };
        let _ = renderer.begin_draw_dirty(Color::rgb(10, 10, 14), &dirty_plan);
        assert!(renderer.draw_lyrics_artwork_mesh_bg(
            RectF::new(0.0, 0.0, 320.0, 240.0),
            Some(ART_URL),
            4.2,
            0.1,
            &pal,
            false,
        ));
        renderer.end_draw_and_present(false);
        renderer.release_lyrics_gpu_surfaces();
        assert_eq!(renderer.aurora_opt.cached_output_dims(), None);
        assert_eq!(renderer.total_d2d_end_draw_errors(), 0);

        drop(renderer);
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
    }
}
