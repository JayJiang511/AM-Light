#![cfg(target_os = "windows")]
//! Shared DirectWrite whole-line shaping + zero-clip glyph-cluster `DrawGlyphRun` rendering.
//!
//! Used as the single source of truth by both `lyrics_view` (main pass + glow emission bake)
//! and `desktop_lyrics`. Shaping runs **once** when a line's `IDWriteTextLayout` is built or
//! invalidated (font, size, width, or letter-spacing change) — never per frame.
//!
//! Because `IDWriteTextLayout::Draw` preserves line wrapping, alignment, `SetCharacterSpacing`,
//! pair kerning, ligatures, font fallback, and BiDi ordering, submitting contiguous glyph ranges
//! via `ID2D1RenderTarget::DrawGlyphRun` without vertical rectangular `PushAxisAlignedClip`
//! slices eliminates slicing/gaps/ghosting on overhanging pairs (e.g. `You`, `To`, `Wave`, `fi`,
//! italic/custom fonts, and `Compact`/`Tighter` letter spacing) while keeping zero-copy,
//! zero-heap-allocation per-frame draws.

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::mem::ManuallyDrop;
use std::ops::Range;

use windows::core::{implement, IUnknown, IUnknownImpl, Interface, Ref, Result as WinResult, BOOL};
use windows::Win32::Graphics::Direct2D::Common::{D2D1_COLOR_F, D2D_RECT_F};
use windows::Win32::Graphics::Direct2D::{
    ID2D1Brush, ID2D1RenderTarget, ID2D1SolidColorBrush, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
    D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT, D2D1_DRAW_TEXT_OPTIONS_NO_SNAP,
};
use windows::Win32::Graphics::DirectWrite::{
    IDWriteFactory, IDWriteFactory2, IDWriteFontFace, IDWriteInlineObject,
    IDWritePixelSnapping_Impl, IDWriteTextLayout, IDWriteTextRenderer, IDWriteTextRenderer_Impl,
    DWRITE_FONT_METRICS, DWRITE_GLYPH_OFFSET, DWRITE_GLYPH_RUN, DWRITE_GLYPH_RUN_DESCRIPTION,
    DWRITE_HIT_TEST_METRICS, DWRITE_MATRIX, DWRITE_MEASURING_MODE, DWRITE_MEASURING_MODE_NATURAL,
    DWRITE_STRIKETHROUGH, DWRITE_UNDERLINE,
};
use windows_numerics::Vector2;

/// An atomic grapheme/ligature cluster within a [`ShapedGlyphRun`].
///
/// Ligatures (`fi`, `fl`), surrogate pairs, and base + combining marks share a single
/// `GlyphCluster` so they always transform and float together without tearing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GlyphCluster {
    pub glyph_range: Range<usize>,
    pub u16_start: u32,
    pub u16_len: u32,
    pub is_color_glyph: bool,
}

/// One shaped DirectWrite glyph run stored in Structure-of-Arrays (SoA) layout so any contiguous
/// `glyph_range` can be submitted directly to `DrawGlyphRun` with zero copies and zero heap
/// allocations per frame.
#[derive(Clone, Debug)]
pub struct ShapedGlyphRun {
    pub font_face: IDWriteFontFace,
    pub font_em_size: f32,
    pub ascent: f32,
    pub descent: f32,
    pub is_sideways: bool,
    pub bidi_level: u8,
    pub baseline_origin: (f32, f32),
    pub glyph_ids: Vec<u16>,
    pub advances: Vec<f32>,
    /// Empty when DirectWrite supplied a null `glyphOffsets` pointer (treated as all-zero).
    pub offsets: Vec<DWRITE_GLYPH_OFFSET>,
    /// Cumulative advance prefix sum of length `glyph_ids.len() + 1`.
    /// Increases for LTR (`bidi_level % 2 == 0`) and decreases for RTL (`bidi_level % 2 == 1`).
    pub x_offsets: Vec<f32>,
    pub clusters: Vec<GlyphCluster>,
}

impl ShapedGlyphRun {
    #[inline]
    pub fn is_rtl(&self) -> bool {
        (self.bidi_level & 1) == 1
    }

    /// Returns the sorted `(left, right)` advance bounds of `glyph_range` in layout-local DIPs.
    #[inline]
    pub fn span_x_bounds(&self, glyph_range: &Range<usize>) -> (f32, f32) {
        if self.x_offsets.is_empty() {
            return (self.baseline_origin.0, self.baseline_origin.0);
        }
        let max_idx = self.x_offsets.len() - 1;
        let g0 = glyph_range.start.min(max_idx);
        let g1 = glyph_range.end.min(max_idx);
        let a = self.baseline_origin.0 + self.x_offsets[g0];
        let b = self.baseline_origin.0 + self.x_offsets[g1];
        (a.min(b), a.max(b))
    }

    /// Returns the sorted `(left, right)` advance bounds of `cluster` in layout-local DIPs.
    #[inline]
    pub fn cluster_x_bounds(&self, cluster: &GlyphCluster) -> (f32, f32) {
        self.span_x_bounds(&cluster.glyph_range)
    }

    /// Approximate vertical visual center of this run in layout-local DIPs.
    #[inline]
    pub fn visual_center_y(&self) -> f32 {
        self.baseline_origin.1 - self.ascent + (self.ascent + self.descent) * 0.5
    }

    /// Generous horizontal overhang margin (for negative kerning arms and italic slant).
    #[inline]
    pub fn overhang_margin(&self) -> f32 {
        (self.font_em_size * 0.28).clamp(4.0, 20.0)
    }
}

/// Complete shaped representation of a single `IDWriteTextLayout`.
#[derive(Clone, Debug, Default)]
pub struct ShapedLyricLine {
    pub runs: Vec<ShapedGlyphRun>,
}

/// Builds the cumulative advance prefix sum of length `advances.len() + 1`.
/// Positive for LTR, negative for RTL (matching DirectWrite's `DrawGlyphRun` baseline origin).
pub fn compute_x_offsets(advances: &[f32], is_rtl: bool) -> Vec<f32> {
    let mut out = Vec::with_capacity(advances.len() + 1);
    let mut acc = 0.0f32;
    let sign = if is_rtl { -1.0f32 } else { 1.0f32 };
    out.push(0.0);
    for &adv in advances {
        acc += sign * adv;
        out.push(acc);
    }
    out
}

#[inline]
fn is_combining_mark_u16(cu: u16) -> bool {
    matches!(
        cu,
        0x0300..=0x036F // Combining Diacritical Marks
            | 0x0483..=0x0489 // Cyrillic combining
            | 0x0591..=0x05BD
            | 0x05BF
            | 0x05C1..=0x05C2
            | 0x05C4..=0x05C5
            | 0x05C7
            | 0x0610..=0x061A // Arabic combining
            | 0x064B..=0x065F
            | 0x0670
            | 0x06D6..=0x06DC
            | 0x06DF..=0x06E4
            | 0x06E7..=0x06E8
            | 0x06EA..=0x06ED
            | 0x1AB0..=0x1AFF // Combining Diacritical Marks Extended
            | 0x1DC0..=0x1DFF // Combining Diacritical Marks Supplement
            | 0x20D0..=0x20FF // Combining Diacritical Marks for Symbols
            | 0xFE00..=0xFE0F // Variation Selectors
            | 0xFE20..=0xFE2F // Combining Half Marks
    )
}

/// Converts a DirectWrite `clusterMap` into contiguous, non-overlapping [`GlyphCluster`] entries
/// covering `0..glyph_count`.
///
/// When `text_utf16` is provided, trailing non-spacing combining marks (e.g. `e` + `\u{0301}`)
/// that a legacy font mapped to a separate glyph index are folded into the preceding cluster so
/// accents never detach while floating.
pub fn build_clusters_from_map(
    text_pos: u32,
    string_len: u32,
    cluster_map: Option<&[u16]>,
    text_utf16: Option<&[u16]>,
    glyph_count: usize,
) -> Vec<GlyphCluster> {
    if glyph_count == 0 {
        return Vec::new();
    }
    let Some(map) = cluster_map.filter(|m| !m.is_empty()) else {
        if string_len as usize == glyph_count {
            return (0..glyph_count)
                .map(|g| GlyphCluster {
                    glyph_range: g..g + 1,
                    u16_start: text_pos + g as u32,
                    u16_len: 1,
                    is_color_glyph: false,
                })
                .collect();
        }
        return vec![GlyphCluster {
            glyph_range: 0..glyph_count,
            u16_start: text_pos,
            u16_len: string_len,
            is_color_glyph: false,
        }];
    };

    // Collect distinct monotonic cluster starts `(rel_u16_start, rel_u16_len, g_start)`.
    let mut raw: Vec<(u32, u32, usize)> = Vec::with_capacity(glyph_count.min(map.len()));
    for (i, &g_idx_raw) in map.iter().enumerate() {
        let g_start = (g_idx_raw as usize).min(glyph_count.saturating_sub(1));
        if let Some(last) = raw.last_mut() {
            // Merge equal cluster-map entries (ligatures, surrogate pairs, shaped combining marks)
            // and guard against any malformed non-monotonic decrease.
            if g_start <= last.2 {
                last.1 += 1;
                continue;
            }
            // Also keep explicit combining marks / variation selectors attached to their base.
            if let Some(u16s) = text_utf16 {
                if u16s.get(i).copied().is_some_and(is_combining_mark_u16) {
                    last.1 += 1;
                    continue;
                }
            }
        }
        raw.push((i as u32, 1, g_start));
    }

    if raw.is_empty() {
        return vec![GlyphCluster {
            glyph_range: 0..glyph_count,
            u16_start: text_pos,
            u16_len: string_len,
            is_color_glyph: false,
        }];
    }
    // Ensure full glyph coverage starting at 0.
    raw[0].2 = 0;

    let mut out: Vec<GlyphCluster> = Vec::with_capacity(raw.len());
    for k in 0..raw.len() {
        let (rel_start, rel_len, g_start) = raw[k];
        let g_end = if k + 1 < raw.len() {
            raw[k + 1].2.max(g_start)
        } else {
            glyph_count
        };
        if g_end <= g_start {
            if let Some(prev) = out.last_mut() {
                prev.u16_len = prev.u16_len.saturating_add(rel_len);
            }
            continue;
        }
        out.push(GlyphCluster {
            glyph_range: g_start..g_end,
            u16_start: text_pos.saturating_add(rel_start),
            u16_len: rel_len,
            is_color_glyph: false,
        });
    }

    if out.is_empty() {
        out.push(GlyphCluster {
            glyph_range: 0..glyph_count,
            u16_start: text_pos,
            u16_len: string_len,
            is_color_glyph: false,
        });
    } else if let Some(last) = out.last_mut() {
        last.glyph_range.end = glyph_count;
    }
    out
}

#[inline]
unsafe fn borrow_font_face(font_face: &IDWriteFontFace) -> ManuallyDrop<Option<IDWriteFontFace>> {
    // SAFETY: `IDWriteFontFace` is a transparent non-null COM interface wrapper; borrowing it
    // inside `ManuallyDrop` avoids AddRef/Release while `&ShapedGlyphRun` stays alive for the
    // synchronous DirectWrite/Direct2D call. Never call `ManuallyDrop::drop` on the result.
    let copied: IDWriteFontFace = std::mem::transmute_copy(font_face);
    ManuallyDrop::new(Some(copied))
}

#[inline]
unsafe fn make_sub_glyph_run(
    run: &ShapedGlyphRun,
    glyph_range: &Range<usize>,
) -> Option<DWRITE_GLYPH_RUN> {
    let g0 = glyph_range.start;
    let g1 = glyph_range.end.min(run.glyph_ids.len());
    if g1 <= g0 || g1 > run.advances.len() {
        return None;
    }
    let offsets_ptr = if run.offsets.len() == run.glyph_ids.len() {
        run.offsets[g0..g1].as_ptr()
    } else {
        std::ptr::null()
    };
    Some(DWRITE_GLYPH_RUN {
        fontFace: borrow_font_face(&run.font_face),
        fontEmSize: run.font_em_size,
        glyphCount: (g1 - g0) as u32,
        glyphIndices: run.glyph_ids[g0..g1].as_ptr(),
        glyphAdvances: run.advances[g0..g1].as_ptr(),
        glyphOffsets: offsets_ptr,
        isSideways: run.is_sideways.into(),
        bidiLevel: run.bidi_level as u32,
    })
}

#[inline]
fn span_baseline_origin(
    run: &ShapedGlyphRun,
    g0: usize,
    line_origin: (f32, f32),
) -> Vector2 {
    let off = run.x_offsets.get(g0).copied().unwrap_or(0.0);
    if run.is_sideways {
        Vector2 {
            X: line_origin.0 + run.baseline_origin.0,
            Y: line_origin.1 + run.baseline_origin.1 + off,
        }
    } else {
        Vector2 {
            X: line_origin.0 + run.baseline_origin.0 + off,
            Y: line_origin.1 + run.baseline_origin.1,
        }
    }
}

#[implement(IDWriteTextRenderer)]
struct GlyphCollector {
    dwrite2: Option<IDWriteFactory2>,
    runs: RefCell<Vec<ShapedGlyphRun>>,
    inline_depth: Cell<u8>,
}

impl IDWritePixelSnapping_Impl for GlyphCollector_Impl {
    fn IsPixelSnappingDisabled(&self, _clientdrawingcontext: *const c_void) -> WinResult<BOOL> {
        Ok(true.into())
    }

    fn GetCurrentTransform(
        &self,
        _clientdrawingcontext: *const c_void,
        transform: *mut DWRITE_MATRIX,
    ) -> WinResult<()> {
        if !transform.is_null() {
            unsafe {
                *transform = DWRITE_MATRIX {
                    m11: 1.0,
                    m12: 0.0,
                    m21: 0.0,
                    m22: 1.0,
                    dx: 0.0,
                    dy: 0.0,
                };
            }
        }
        Ok(())
    }

    fn GetPixelsPerDip(&self, _clientdrawingcontext: *const c_void) -> WinResult<f32> {
        Ok(1.0)
    }
}

impl IDWriteTextRenderer_Impl for GlyphCollector_Impl {
    fn DrawGlyphRun(
        &self,
        _clientdrawingcontext: *const c_void,
        baselineoriginx: f32,
        baselineoriginy: f32,
        _measuringmode: DWRITE_MEASURING_MODE,
        glyphrun: *const DWRITE_GLYPH_RUN,
        glyphrundescription: *const DWRITE_GLYPH_RUN_DESCRIPTION,
        _clientdrawingeffect: Ref<IUnknown>,
    ) -> WinResult<()> {
        if glyphrun.is_null() {
            return Ok(());
        }
        unsafe {
            let gr = &*glyphrun;
            let count = gr.glyphCount as usize;
            if count == 0 || gr.glyphIndices.is_null() {
                return Ok(());
            }
            let Some(font_face) = (*gr.fontFace).clone() else {
                return Ok(());
            };
            let glyph_ids = std::slice::from_raw_parts(gr.glyphIndices, count).to_vec();
            let advances = if gr.glyphAdvances.is_null() {
                vec![0.0f32; count]
            } else {
                std::slice::from_raw_parts(gr.glyphAdvances, count).to_vec()
            };
            let offsets = if gr.glyphOffsets.is_null() {
                Vec::new()
            } else {
                std::slice::from_raw_parts(gr.glyphOffsets, count).to_vec()
            };
            let is_sideways = gr.isSideways.as_bool();
            let bidi_level = (gr.bidiLevel.min(u8::MAX as u32)) as u8;
            let is_rtl = (bidi_level & 1) == 1;
            let x_offsets = compute_x_offsets(&advances, is_rtl);

            let (text_pos, string_len, cluster_map, text_utf16) =
                if let Some(desc) = glyphrundescription.as_ref() {
                    let slen = desc.stringLength as usize;
                    let cmap = if slen > 0 && !desc.clusterMap.is_null() {
                        Some(std::slice::from_raw_parts(desc.clusterMap, slen))
                    } else {
                        None
                    };
                    let u16s = if slen > 0 && !desc.string.0.is_null() {
                        Some(std::slice::from_raw_parts(desc.string.0, slen))
                    } else {
                        None
                    };
                    (desc.textPosition, desc.stringLength, cmap, u16s)
                } else {
                    (0, 0, None, None)
                };

            let mut metrics = DWRITE_FONT_METRICS::default();
            font_face.GetMetrics(&mut metrics);
            let du = (metrics.designUnitsPerEm as f32).max(1.0);
            let ascent = (metrics.ascent as f32 / du) * gr.fontEmSize;
            let descent = (metrics.descent as f32 / du) * gr.fontEmSize;

            let clusters =
                build_clusters_from_map(text_pos, string_len, cluster_map, text_utf16, count);

            let mut shaped = ShapedGlyphRun {
                font_face,
                font_em_size: gr.fontEmSize,
                ascent,
                descent,
                is_sideways,
                bidi_level,
                baseline_origin: (baselineoriginx, baselineoriginy),
                glyph_ids,
                advances,
                offsets,
                x_offsets,
                clusters,
            };

            // Fast run-level color-font probe: non-emoji runs return DWRITE_E_NOCOLOR once with
            // zero per-cluster calls. Only color runs inspect individual clusters.
            if let Some(ref f2) = self.dwrite2 {
                let run_has_color = f2
                    .TranslateColorGlyphRun(
                        0.0,
                        0.0,
                        glyphrun,
                        None,
                        DWRITE_MEASURING_MODE_NATURAL,
                        None,
                        0,
                    )
                    .is_ok();
                if run_has_color {
                    for c_idx in 0..shaped.clusters.len() {
                        let range = shaped.clusters[c_idx].glyph_range.clone();
                        if let Some(sub) = make_sub_glyph_run(&shaped, &range) {
                            let is_color = f2
                                .TranslateColorGlyphRun(
                                    0.0,
                                    0.0,
                                    &sub,
                                    None,
                                    DWRITE_MEASURING_MODE_NATURAL,
                                    None,
                                    0,
                                )
                                .is_ok();
                            shaped.clusters[c_idx].is_color_glyph = is_color;
                        }
                    }
                }
            }

            self.runs.borrow_mut().push(shaped);
        }
        Ok(())
    }

    fn DrawUnderline(
        &self,
        _clientdrawingcontext: *const c_void,
        _baselineoriginx: f32,
        _baselineoriginy: f32,
        _underline: *const DWRITE_UNDERLINE,
        _clientdrawingeffect: Ref<IUnknown>,
    ) -> WinResult<()> {
        Ok(())
    }

    fn DrawStrikethrough(
        &self,
        _clientdrawingcontext: *const c_void,
        _baselineoriginx: f32,
        _baselineoriginy: f32,
        _strikethrough: *const DWRITE_STRIKETHROUGH,
        _clientdrawingeffect: Ref<IUnknown>,
    ) -> WinResult<()> {
        Ok(())
    }

    fn DrawInlineObject(
        &self,
        clientdrawingcontext: *const c_void,
        originx: f32,
        originy: f32,
        inlineobject: Ref<IDWriteInlineObject>,
        issideways: BOOL,
        isrighttoleft: BOOL,
        clientdrawingeffect: Ref<IUnknown>,
    ) -> WinResult<()> {
        // Forward inline trimming signs (e.g. desktop lyrics ellipsis) back into `DrawGlyphRun`.
        let depth = self.inline_depth.get();
        if depth >= 2 {
            return Ok(());
        }
        if let Some(obj) = inlineobject.as_ref() {
            let renderer = self.as_interface::<IDWriteTextRenderer>();
            self.inline_depth.set(depth + 1);
            let _ = unsafe {
                obj.Draw(
                    Some(clientdrawingcontext),
                    &*renderer,
                    originx,
                    originy,
                    issideways.as_bool(),
                    isrighttoleft.as_bool(),
                    clientdrawingeffect.as_ref(),
                )
            };
            self.inline_depth.set(depth);
        }
        Ok(())
    }
}

/// Shapes `layout` once via a thin `IDWriteTextRenderer` collector and returns the cached runs.
///
/// Must only be called when creating or rebuilding a cached layout — never inside a per-frame
/// draw loop.
pub fn shape_text_layout(
    layout: &IDWriteTextLayout,
    dwrite_factory: Option<&IDWriteFactory>,
) -> Option<ShapedLyricLine> {
    let dwrite2 = dwrite_factory.and_then(|f| f.cast::<IDWriteFactory2>().ok());
    let collector: IDWriteTextRenderer = GlyphCollector {
        dwrite2,
        runs: RefCell::new(Vec::new()),
        inline_depth: Cell::new(0),
    }
    .into();
    let ok = unsafe { layout.Draw(None, &collector, 0.0, 0.0) }.is_ok();
    if !ok {
        return None;
    }
    let impl_ref: &GlyphCollector = unsafe { windows::core::AsImpl::as_impl(&collector) };
    let runs = impl_ref.runs.take();
    if runs.is_empty() {
        return None;
    }
    Some(ShapedLyricLine { runs })
}

/// Single shared zero-clip glyph-span primitive for `lyrics_view` main pass, glow emission bake,
/// and `desktop_lyrics`.
///
/// Performs zero copies and zero heap allocations per call.
#[inline]
pub fn draw_glyph_span(
    rt: &ID2D1RenderTarget,
    run: &ShapedGlyphRun,
    glyph_range: Range<usize>,
    line_origin: (f32, f32),
    brush: &ID2D1Brush,
) {
    unsafe {
        let Some(raw_run) = make_sub_glyph_run(run, &glyph_range) else {
            return;
        };
        let origin = span_baseline_origin(run, glyph_range.start, line_origin);
        rt.DrawGlyphRun(origin, &raw_run, brush, DWRITE_MEASURING_MODE_NATURAL);
    }
}

/// Draws a single color-glyph / COLR emoji cluster without forcing the whole line to fall back.
///
/// Expands COLR layers via `IDWriteFactory2::TranslateColorGlyphRun` when available (scaling
/// palette alpha by `alpha_mul` so fading lines dim emoji cleanly). If `TranslateColorGlyphRun`
/// is unavailable or produces no layers, falls back to `DrawTextLayout` with a generous loose clip
/// around only that single cluster.
#[allow(clippy::too_many_arguments)]
pub fn draw_color_glyph_cluster(
    rt: &ID2D1RenderTarget,
    dwrite_factory: Option<&IDWriteFactory>,
    layout: Option<&IDWriteTextLayout>,
    run: &ShapedGlyphRun,
    cluster: &GlyphCluster,
    line_origin: (f32, f32),
    fallback_brush: Option<&ID2D1Brush>,
    fallback_color: D2D1_COLOR_F,
    scratch_solid: &ID2D1SolidColorBrush,
) {
    let a_mul = fallback_color.a.clamp(0.0, 1.0);
    if a_mul <= 0.001 || cluster.glyph_range.is_empty() {
        return;
    }
    unsafe {
        scratch_solid.SetColor(&fallback_color);
        let solid_ref: &ID2D1Brush = scratch_solid;
        let fb = fallback_brush.unwrap_or(solid_ref);

        // Prefer single-cluster `DrawTextLayout` with `ENABLE_COLOR_FONT` when a layout is
        // available so Windows 11 COLRv1 gradients (e.g. `Segoe UI Emoji` 🎵/🔥) and bitmap
        // color fonts (CBDT/SBIX) render with full fidelity instead of downgrading to flat COLRv0.
        // Only this single cluster is clipped (never the whole line), and horizontal padding is
        // kept narrow (`1.5 DIP`) so adjacent floating emoji clusters do not bleed into each other.
        if let Some(lay) = layout {
            if cluster.u16_len > 0 {
                let mut hit_buf = [DWRITE_HIT_TEST_METRICS::default(); 4];
                let mut actual = 0u32;
                let ok = lay
                    .HitTestTextRange(
                        cluster.u16_start,
                        cluster.u16_len,
                        line_origin.0,
                        line_origin.1,
                        Some(&mut hit_buf),
                        &mut actual,
                    )
                    .is_ok();
                if ok && actual > 0 {
                    let pad_x = 1.5f32;
                    let pad_y = 6.0f32;
                    let mut lo_x = f32::INFINITY;
                    let mut lo_y = f32::INFINITY;
                    let mut hi_x = f32::NEG_INFINITY;
                    let mut hi_y = f32::NEG_INFINITY;
                    for m in &hit_buf[..(actual as usize).min(hit_buf.len())] {
                        lo_x = lo_x.min(m.left);
                        lo_y = lo_y.min(m.top);
                        hi_x = hi_x.max(m.left + m.width);
                        hi_y = hi_y.max(m.top + m.height);
                    }
                    if lo_x.is_finite() && hi_x > lo_x {
                        rt.PushAxisAlignedClip(
                            &D2D_RECT_F {
                                left: lo_x - pad_x,
                                top: lo_y - pad_y,
                                right: hi_x + pad_x,
                                bottom: hi_y + pad_y,
                            },
                            D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                        );
                        rt.DrawTextLayout(
                            Vector2 {
                                X: line_origin.0,
                                Y: line_origin.1,
                            },
                            lay,
                            fb,
                            D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT
                                | D2D1_DRAW_TEXT_OPTIONS_NO_SNAP,
                        );
                        rt.PopAxisAlignedClip();
                        return;
                    }
                }
            }
        }

        // Layout-less COLRv0 expansion fallback via `IDWriteFactory2::TranslateColorGlyphRun`.
        if let Some(f2) = dwrite_factory.and_then(|f| f.cast::<IDWriteFactory2>().ok()) {
            if let Some(raw_run) = make_sub_glyph_run(run, &cluster.glyph_range) {
                let origin = span_baseline_origin(run, cluster.glyph_range.start, line_origin);
                if let Ok(enumerator) = f2.TranslateColorGlyphRun(
                    origin.X,
                    origin.Y,
                    &raw_run,
                    None,
                    DWRITE_MEASURING_MODE_NATURAL,
                    None,
                    0,
                ) {
                    let mut drew_layer = false;
                    while enumerator.MoveNext().unwrap_or(false.into()).as_bool() {
                        if let Ok(ptr) = enumerator.GetCurrentRun() {
                            if let Some(crun) = ptr.as_ref() {
                                let layer_origin = Vector2 {
                                    X: crun.baselineOriginX,
                                    Y: crun.baselineOriginY,
                                };
                                if crun.paletteIndex == 0xFFFF {
                                    scratch_solid.SetColor(&fallback_color);
                                    let solid_ref: &ID2D1Brush = scratch_solid;
                                    rt.DrawGlyphRun(
                                        layer_origin,
                                        &crun.glyphRun,
                                        fallback_brush.unwrap_or(solid_ref),
                                        DWRITE_MEASURING_MODE_NATURAL,
                                    );
                                } else {
                                    scratch_solid.SetColor(&D2D1_COLOR_F {
                                        r: crun.runColor.r,
                                        g: crun.runColor.g,
                                        b: crun.runColor.b,
                                        a: (crun.runColor.a * a_mul).clamp(0.0, 1.0),
                                    });
                                    let solid_ref: &ID2D1Brush = scratch_solid;
                                    rt.DrawGlyphRun(
                                        layer_origin,
                                        &crun.glyphRun,
                                        solid_ref,
                                        DWRITE_MEASURING_MODE_NATURAL,
                                    );
                                }
                                drew_layer = true;
                            }
                        }
                    }
                    scratch_solid.SetColor(&fallback_color);
                    if drew_layer {
                        return;
                    }
                }
            }
        }

        draw_glyph_span(rt, run, cluster.glyph_range.clone(), line_origin, fb);
    }
}

/// Draws a monochrome silhouette of a color-glyph cluster (for glow emission baking or outlines)
/// by expanding its COLR layers with `mask_brush` instead of palette colors.
pub fn draw_color_glyph_cluster_monochrome(
    rt: &ID2D1RenderTarget,
    dwrite_factory: Option<&IDWriteFactory>,
    run: &ShapedGlyphRun,
    cluster: &GlyphCluster,
    line_origin: (f32, f32),
    mask_brush: &ID2D1Brush,
) {
    if cluster.glyph_range.is_empty() {
        return;
    }
    unsafe {
        if let Some(f2) = dwrite_factory.and_then(|f| f.cast::<IDWriteFactory2>().ok()) {
            if let Some(raw_run) = make_sub_glyph_run(run, &cluster.glyph_range) {
                let origin = span_baseline_origin(run, cluster.glyph_range.start, line_origin);
                if let Ok(enumerator) = f2.TranslateColorGlyphRun(
                    origin.X,
                    origin.Y,
                    &raw_run,
                    None,
                    DWRITE_MEASURING_MODE_NATURAL,
                    None,
                    0,
                ) {
                    let mut drew = false;
                    while enumerator.MoveNext().unwrap_or(false.into()).as_bool() {
                        if let Ok(ptr) = enumerator.GetCurrentRun() {
                            if let Some(crun) = ptr.as_ref() {
                                rt.DrawGlyphRun(
                                    Vector2 {
                                        X: crun.baselineOriginX,
                                        Y: crun.baselineOriginY,
                                    },
                                    &crun.glyphRun,
                                    mask_brush,
                                    DWRITE_MEASURING_MODE_NATURAL,
                                );
                                drew = true;
                            }
                        }
                    }
                    if drew {
                        return;
                    }
                }
            }
        }
        draw_glyph_span(rt, run, cluster.glyph_range.clone(), line_origin, mask_brush);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clusters_ascii_one_to_one() {
        let cs = build_clusters_from_map(10, 3, Some(&[0, 1, 2]), None, 3);
        assert_eq!(cs.len(), 3);
        assert_eq!((cs[0].u16_start, cs[0].u16_len, cs[0].glyph_range.clone()), (10, 1, 0..1));
        assert_eq!((cs[1].u16_start, cs[1].u16_len, cs[1].glyph_range.clone()), (11, 1, 1..2));
        assert_eq!((cs[2].u16_start, cs[2].u16_len, cs[2].glyph_range.clone()), (12, 1, 2..3));
    }

    #[test]
    fn clusters_ligature_and_combining_mark_stay_atomic() {
        // `fi` ligature: 2 UTF-16 code units -> 1 glyph
        let lig = build_clusters_from_map(0, 2, Some(&[0, 0]), None, 1);
        assert_eq!(lig.len(), 1);
        assert_eq!((lig[0].u16_start, lig[0].u16_len, lig[0].glyph_range.clone()), (0, 2, 0..1));

        // Decomposed `e` + U+0301 mapped as one cluster -> 2 glyphs
        let comb_grouped = build_clusters_from_map(4, 2, Some(&[0, 0]), None, 2);
        assert_eq!(comb_grouped.len(), 1);
        assert_eq!(comb_grouped[0].glyph_range, 0..2);

        // Decomposed `e` + U+0301 mapped as [0, 1] by a legacy font -> folded together
        let u16s = [b'e' as u16, 0x0301u16, b'x' as u16];
        let comb_split = build_clusters_from_map(0, 3, Some(&[0, 1, 2]), Some(&u16s), 3);
        assert_eq!(comb_split.len(), 2);
        assert_eq!((comb_split[0].u16_start, comb_split[0].u16_len, comb_split[0].glyph_range.clone()), (0, 2, 0..2));
        assert_eq!((comb_split[1].u16_start, comb_split[1].u16_len, comb_split[1].glyph_range.clone()), (2, 1, 2..3));
    }

    #[test]
    fn clusters_handle_null_map_and_non_monotonic_guard() {
        let null_1to1 = build_clusters_from_map(2, 2, None, None, 2);
        assert_eq!(null_1to1.len(), 2);
        assert_eq!(null_1to1[1].u16_start, 3);

        let weird = build_clusters_from_map(0, 3, Some(&[0, 2, 1]), None, 3);
        assert_eq!(weird.len(), 2);
        assert_eq!(weird[0].glyph_range, 0..2);
        assert_eq!(weird[1].glyph_range, 2..3);
        assert_eq!(weird[1].u16_start, 1);
        assert_eq!(weird[1].u16_len, 2);
    }

    #[test]
    fn x_offsets_ltr_and_rtl_signs() {
        assert_eq!(compute_x_offsets(&[10.0, 7.5, 12.0], false), vec![0.0, 10.0, 17.5, 29.5]);
        assert_eq!(compute_x_offsets(&[10.0, 7.5, 12.0], true), vec![0.0, -10.0, -17.5, -29.5]);
    }
}
