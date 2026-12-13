//! Apple continuous-curvature rounded rectangle (`kCACornerCurveContinuous` / Figma
//! `cornerSmoothing = 0.60`) geometry engine and bounded LRU cache for Direct2D.
//!
//! Each corner (when not a sharp rectangle or exact circle) is constructed from 3 cubic
//! Bézier segments:
//! 1. An incoming G2-continuous shoulder cubic departing the straight edge at
//!    `p = min(1.528665 * r, half_side)` with curvature `κ = 0` and meeting the central arc
//!    at exact curvature `κ = 1 / r_arc`.
//! 2. A central circular core arc of radius `r_arc` sweeping `β = 90° * (1 - s_eff)`
//!    (matching Apple CoreGraphics' apex curvature `κ(45°) ≈ 1.073 / r` at `s_eff = 0.60`).
//! 3. An outgoing G2-continuous shoulder cubic symmetrically returning to `κ = 0` at `p`.
//!
//! As `r -> half_side = 0.5 * min(w, h)`, `s_eff` tapers smoothly to `0`, transitioning
//! capsules/pills cleanly to exact circular endcaps with zero pinch or kink.

use super::*;
use std::f32::consts::SQRT_2;

/// Apple CoreGraphics / PaintCode continuous-corner shoulder reach multiplier (`p = 1.528665 * r`).
pub const APPLE_CONTINUOUS_SHOULDER_MULT: f32 = 1.528665;
/// Standard Apple iOS / macOS / Figma `cornerSmoothing` factor (`0.60`).
pub const APPLE_CONTINUOUS_SMOOTHING: f32 = 0.60;
/// Core arc radius tightening coefficient per unit `s_eff` (`1 - 0.11333333 * 0.60 = 0.932`,
/// matching Apple CoreGraphics `kCACornerCurveContinuous` apex curvature `κ ≈ 1.073 / r`).
pub const APPLE_CONTINUOUS_ARC_FULLNESS: f32 = 0.11333333;
/// Exact 90° quarter-circle cubic Bézier handle ratio (`4/3 * tan(π/8)`).
const QUARTER_CIRCLE_KAPPA: f32 = 0.552_284_75;

/// Bounded LRU capacity for cached unit-origin `(0, 0, qw, qh)` continuous-corner geometries.
pub(in crate::d2d_renderer) const SQUIRCLE_GEOM_CACHE_CAP: usize = 256;
/// Bounded LRU capacity for cached unit-origin asymmetric continuous-corner geometries.
pub(in crate::d2d_renderer) const ASYMMETRIC_SQUIRCLE_GEOM_CACHE_CAP: usize = 64;

/// One cubic Bézier segment in `(x, y)` coordinates (`c1`, `c2`, `end`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CubicSeg2D {
    pub c1: (f32, f32),
    pub c2: (f32, f32),
    pub end: (f32, f32),
}

/// Pure-Rust geometric representation of a continuous-curvature rounded rectangle path
/// around `[rect.x .. rect.x + rect.w] × [rect.y .. rect.y + rect.h]` (clockwise winding).
#[derive(Clone, Debug, PartialEq)]
pub enum ContinuousRectPath {
    /// Sharp rectangle (`r <= 0.25`).
    Rect(RectF),
    /// Exact circle (`w ≈ h` and `r >= 0.495 * min(w, h)`), 4 exact quarter-circle cubics.
    Circle {
        start: (f32, f32),
        cubics: [CubicSeg2D; 4],
    },
    /// Continuous-curvature rounded rectangle or capsule: alternating straight edges and
    /// 1- or 3-cubic corners.
    Path {
        start: (f32, f32),
        commands: Vec<PathCmd2D>,
        shoulder_p: f32,
        effective_smoothing: f32,
        arc_radius: f32,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PathCmd2D {
    Line((f32, f32)),
    Cubic(CubicSeg2D),
}

/// Clamps corner radius cleanly to `[0.0, 0.5 * min(w, h)]`, guarding against NaN/Inf.
#[inline]
pub fn clamp_continuous_radius(w: f32, h: f32, radius: f32) -> f32 {
    if !w.is_finite() || !h.is_finite() || !radius.is_finite() || w <= 0.0 || h <= 0.0 {
        return 0.0;
    }
    radius.clamp(0.0, 0.5 * w.min(h))
}

/// Returns `true` when `(w, h, r)` represents an exact circle (square buttons, avatars, dots)
/// that must stay strictly circular rather than squircle-warped.
#[inline]
pub fn is_exact_circle_rect(w: f32, h: f32, r: f32) -> bool {
    let min_side = w.min(h);
    min_side > 0.0 && (w - h).abs() <= 1.0 && r >= 0.495 * min_side
}

/// Quantizes `(w, h, r)` to `(w_q, h_q, r_q)` at `0.5 DIP` size / `0.25 DIP` radius precision,
/// returning `(cache_key, qw, qh, qrad)` with `qw, qh > 0` and `qrad <= 0.5 * min(qw, qh)`.
#[inline]
pub fn quantize_squircle_key(w: f32, h: f32, r: f32) -> ((u16, u16, u16), f32, f32, f32) {
    let w_q = (w * 2.0).round().clamp(1.0, u16::MAX as f32) as u16;
    let h_q = (h * 2.0).round().clamp(1.0, u16::MAX as f32) as u16;
    let qw = (w_q as f32) * 0.5;
    let qh = (h_q as f32) * 0.5;
    let r_clamped = clamp_continuous_radius(qw, qh, r);
    let r_q = (r_clamped * 4.0).round().clamp(0.0, u16::MAX as f32) as u16;
    let qrad = ((r_q as f32) * 0.25).min(0.5 * qw.min(qh));
    ((w_q, h_q, r_q), qw, qh, qrad)
}

/// Computes the exact affine transform mapping a cached unit-origin `(0, 0, qw, qh)` geometry
/// onto target `rect`, using pure translation when quantized dimensions already match.
#[inline]
pub(in crate::d2d_renderer) fn unit_squircle_to_rect_matrix(
    rect: RectF,
    qw: f32,
    qh: f32,
) -> Matrix3x2 {
    let sx = if (rect.w - qw).abs() <= 0.001 || qw <= 0.0 {
        1.0
    } else {
        rect.w / qw
    };
    let sy = if (rect.h - qh).abs() <= 0.001 || qh <= 0.0 {
        1.0
    } else {
        rect.h / qh
    };
    Matrix3x2 {
        M11: sx,
        M12: 0.0,
        M21: 0.0,
        M22: sy,
        M31: rect.x,
        M32: rect.y,
    }
}

/// Computes the pure-Rust Apple continuous-curvature path description for `rect` and `radius`.
pub fn build_continuous_rounded_rect_path(rect: RectF, radius: f32) -> ContinuousRectPath {
    let w = rect.w.max(0.0);
    let h = rect.h.max(0.0);
    let r = clamp_continuous_radius(w, h, radius);

    if r <= 0.25 {
        return ContinuousRectPath::Rect(rect);
    }

    if is_exact_circle_rect(w, h, r) {
        let rx = w * 0.5;
        let ry = h * 0.5;
        let cx = rect.x + rx;
        let cy = rect.y + ry;
        let kx = rx * QUARTER_CIRCLE_KAPPA;
        let ky = ry * QUARTER_CIRCLE_KAPPA;
        return ContinuousRectPath::Circle {
            start: (cx, rect.y),
            cubics: [
                // Top -> Right
                CubicSeg2D {
                    c1: (cx + kx, rect.y),
                    c2: (rect.x + w, cy - ky),
                    end: (rect.x + w, cy),
                },
                // Right -> Bottom
                CubicSeg2D {
                    c1: (rect.x + w, cy + ky),
                    c2: (cx + kx, rect.y + h),
                    end: (cx, rect.y + h),
                },
                // Bottom -> Left
                CubicSeg2D {
                    c1: (cx - kx, rect.y + h),
                    c2: (rect.x, cy + ky),
                    end: (rect.x, cy),
                },
                // Left -> Top
                CubicSeg2D {
                    c1: (rect.x, cy - ky),
                    c2: (cx - kx, rect.y),
                    end: (cx, rect.y),
                },
            ],
        };
    }

    let half_side = 0.5 * w.min(h);
    let p_raw = APPLE_CONTINUOUS_SHOULDER_MULT * r;
    let p = p_raw.min(half_side);
    let taper = if p_raw > half_side {
        let span = (p_raw - r).max(1e-6);
        ((half_side - r) / span).clamp(0.0, 1.0)
    } else {
        1.0
    };
    let s_eff = APPLE_CONTINUOUS_SMOOTHING * taper;

    // Local corner coordinates (u, v) where (0, 0) is the sharp corner vertex,
    // +u runs back along the incoming edge and +v runs forward along the outgoing edge.
    let (local_cubics, arc_radius): (Vec<CubicSeg2D>, f32) = if s_eff <= 1e-4 {
        // Exact circular 90° endcap (capsules/pills where r == half_side).
        let k = r * (1.0 - QUARTER_CIRCLE_KAPPA);
        (
            vec![CubicSeg2D {
                c1: (k, 0.0),
                c2: (0.0, k),
                end: (0.0, r),
            }],
            r,
        )
    } else {
        let theta = (PI * 0.25) * s_eff;
        let beta = (PI * 0.5) * (1.0 - s_eff);
        let r_arc = r * (1.0 - APPLE_CONTINUOUS_ARC_FULLNESS * s_eff);
        let sin_t = theta.sin();
        let cos_t = theta.cos();
        let tan_half_t = (theta * 0.5).tan();

        let p1_u = r_arc * (1.0 - sin_t);
        let p1_v = r_arc * (1.0 - cos_t);
        let d_tan = r_arc * tan_half_t;
        let c2_u = r_arc * (1.0 - tan_half_t);

        // Exact G2 curvature continuity at P1: κ_shoulder(1) = 2*b*sin(θ)/(3*d_tan²) = 1/r_arc.
        let avail = (p - c2_u).max(0.0);
        let b_g2 = (1.5 * d_tan * d_tan / (r_arc * sin_t).max(1e-6)).min(avail * 0.5);
        let c1_u = c2_u + b_g2;

        // Central circular core arc of radius r_arc spanning β from P1 to P2 = (p1_v, p1_u).
        let k_arc = (4.0 / 3.0) * (beta * 0.25).tan() * r_arc;
        let c3_u = p1_u - k_arc * cos_t;
        let c3_v = p1_v + k_arc * sin_t;
        let c4_u = c3_v;
        let c4_v = c3_u;

        (
            vec![
                // 1. Incoming G2 shoulder: (p, 0) -> P1
                CubicSeg2D {
                    c1: (c1_u, 0.0),
                    c2: (c2_u, 0.0),
                    end: (p1_u, p1_v),
                },
                // 2. Central circular core arc: P1 -> P2
                CubicSeg2D {
                    c1: (c3_u, c3_v),
                    c2: (c4_u, c4_v),
                    end: (p1_v, p1_u),
                },
                // 3. Outgoing G2 shoulder: P2 -> (0, p)
                CubicSeg2D {
                    c1: (0.0, c2_u),
                    c2: (0.0, c1_u),
                    end: (0.0, p),
                },
            ],
            r_arc,
        )
    };

    let x0 = rect.x;
    let y0 = rect.y;
    let x1 = rect.x + w;
    let y1 = rect.y + h;

    let mut commands = Vec::with_capacity(4 + 4 * local_cubics.len());
    let start = (x0 + p, y0);

    let emit_corner = |cmds: &mut Vec<PathCmd2D>, map: &dyn Fn(f32, f32) -> (f32, f32)| {
        for seg in &local_cubics {
            cmds.push(PathCmd2D::Cubic(CubicSeg2D {
                c1: map(seg.c1.0, seg.c1.1),
                c2: map(seg.c2.0, seg.c2.1),
                end: map(seg.end.0, seg.end.1),
            }));
        }
    };

    // Top straight edge -> Top-Right corner
    if w > 2.0 * p + 1e-4 {
        commands.push(PathCmd2D::Line((x1 - p, y0)));
    }
    emit_corner(&mut commands, &|u, v| (x1 - u, y0 + v));

    // Right straight edge -> Bottom-Right corner
    if h > 2.0 * p + 1e-4 {
        commands.push(PathCmd2D::Line((x1, y1 - p)));
    }
    emit_corner(&mut commands, &|u, v| (x1 - v, y1 - u));

    // Bottom straight edge -> Bottom-Left corner
    if w > 2.0 * p + 1e-4 {
        commands.push(PathCmd2D::Line((x0 + p, y1)));
    }
    emit_corner(&mut commands, &|u, v| (x0 + u, y1 - v));

    // Left straight edge -> Top-Left corner (closes cleanly back at `start`)
    if h > 2.0 * p + 1e-4 {
        commands.push(PathCmd2D::Line((x0, y0 + p)));
    }
    emit_corner(&mut commands, &|u, v| (x0 + v, y0 + u));

    ContinuousRectPath::Path {
        start,
        commands,
        shoulder_p: p,
        effective_smoothing: s_eff,
        arc_radius,
    }
}

/// Clamps 4 independent corner radii `[tl, tr, br, bl]` proportionally so adjacent corners never
/// overlap along any edge (matching CSS Border-Radius / CoreGraphics rules), guarding against NaN.
#[inline]
pub fn clamp_asymmetric_radii(w: f32, h: f32, radii: [f32; 4]) -> [f32; 4] {
    if !w.is_finite() || !h.is_finite() || w <= 0.0 || h <= 0.0 {
        return [0.0; 4];
    }
    let mut r = [0.0f32; 4];
    for i in 0..4 {
        r[i] = if radii[i].is_finite() {
            radii[i].max(0.0)
        } else {
            0.0
        };
    }
    let mut scale = 1.0f32;
    let pairs = [
        (r[0] + r[1], w),
        (r[1] + r[2], h),
        (r[2] + r[3], w),
        (r[3] + r[0], h),
    ];
    for (sum, side) in pairs {
        if sum > side && sum > 1e-6 {
            scale = scale.min(side / sum);
        }
    }
    if scale < 1.0 {
        for v in &mut r {
            *v *= scale;
        }
    }
    r
}

/// Quantizes `(w, h, [tl, tr, br, bl])` at `0.5 DIP` size / `0.25 DIP` radius precision.
#[inline]
pub fn quantize_asymmetric_squircle_key(
    w: f32,
    h: f32,
    radii: [f32; 4],
) -> ((u16, u16, u16, u16, u16, u16), f32, f32, [f32; 4]) {
    let w_q = (w * 2.0).round().clamp(1.0, u16::MAX as f32) as u16;
    let h_q = (h * 2.0).round().clamp(1.0, u16::MAX as f32) as u16;
    let qw = (w_q as f32) * 0.5;
    let qh = (h_q as f32) * 0.5;
    let clamped = clamp_asymmetric_radii(qw, qh, radii);
    let mut rq = [0u16; 4];
    let mut qrad = [0.0f32; 4];
    for i in 0..4 {
        rq[i] = (clamped[i] * 4.0).round().clamp(0.0, u16::MAX as f32) as u16;
        qrad[i] = (rq[i] as f32) * 0.25;
    }
    let qrad = clamp_asymmetric_radii(qw, qh, qrad);
    ((w_q, h_q, rq[0], rq[1], rq[2], rq[3]), qw, qh, qrad)
}

/// Computes per-corner local cubic segments `(p, cubics)` for a single continuous-curvature corner
/// with radius `r` and available shoulder budget `max_p` (`max_p >= r`).
fn build_single_continuous_corner(r: f32, max_p: f32) -> (f32, Vec<CubicSeg2D>) {
    if r <= 0.25 {
        return (0.0, Vec::new());
    }
    let max_p = max_p.max(r);
    let p_raw = APPLE_CONTINUOUS_SHOULDER_MULT * r;
    let p = p_raw.min(max_p);
    let taper = if p_raw > max_p {
        let span = (p_raw - r).max(1e-6);
        ((max_p - r) / span).clamp(0.0, 1.0)
    } else {
        1.0
    };
    let s_eff = APPLE_CONTINUOUS_SMOOTHING * taper;
    if s_eff <= 1e-4 {
        let k = r * (1.0 - QUARTER_CIRCLE_KAPPA);
        return (
            r,
            vec![CubicSeg2D {
                c1: (k, 0.0),
                c2: (0.0, k),
                end: (0.0, r),
            }],
        );
    }
    let theta = (PI * 0.25) * s_eff;
    let beta = (PI * 0.5) * (1.0 - s_eff);
    let r_arc = r * (1.0 - APPLE_CONTINUOUS_ARC_FULLNESS * s_eff);
    let sin_t = theta.sin();
    let cos_t = theta.cos();
    let tan_half_t = (theta * 0.5).tan();

    let p1_u = r_arc * (1.0 - sin_t);
    let p1_v = r_arc * (1.0 - cos_t);
    let d_tan = r_arc * tan_half_t;
    let c2_u = r_arc * (1.0 - tan_half_t);

    let avail = (p - c2_u).max(0.0);
    let b_g2 = (1.5 * d_tan * d_tan / (r_arc * sin_t).max(1e-6)).min(avail * 0.5);
    let c1_u = c2_u + b_g2;

    let k_arc = (4.0 / 3.0) * (beta * 0.25).tan() * r_arc;
    let c3_u = p1_u - k_arc * cos_t;
    let c3_v = p1_v + k_arc * sin_t;
    let c4_u = c3_v;
    let c4_v = c3_u;

    (
        p,
        vec![
            CubicSeg2D {
                c1: (c1_u, 0.0),
                c2: (c2_u, 0.0),
                end: (p1_u, p1_v),
            },
            CubicSeg2D {
                c1: (c3_u, c3_v),
                c2: (c4_u, c4_v),
                end: (p1_v, p1_u),
            },
            CubicSeg2D {
                c1: (0.0, c2_u),
                c2: (0.0, c1_u),
                end: (0.0, p),
            },
        ],
    )
}

/// Computes the pure-Rust Apple continuous-curvature path description for `rect` with independent
/// corner radii `[tl, tr, br, bl]` (clockwise winding).
pub fn build_asymmetric_continuous_rounded_rect_path(
    rect: RectF,
    radii: [f32; 4],
) -> ContinuousRectPath {
    let w = rect.w.max(0.0);
    let h = rect.h.max(0.0);
    let r = clamp_asymmetric_radii(w, h, radii);
    let max_r = r[0].max(r[1]).max(r[2]).max(r[3]);
    let min_r = r[0].min(r[1]).min(r[2]).min(r[3]);
    if max_r <= 0.25 {
        return ContinuousRectPath::Rect(rect);
    }
    if (max_r - min_r) <= 0.125 {
        return build_continuous_rounded_rect_path(rect, r[0]);
    }

    // Allocate non-overlapping shoulder budgets along each edge proportionally to corner radii.
    let edge_budget = |ra: f32, rb: f32, len: f32| -> (f32, f32) {
        let sum = ra + rb;
        if sum <= 1e-5 {
            (0.0, 0.0)
        } else {
            (len * (ra / sum), len * (rb / sum))
        }
    };
    let (top_l, top_r) = edge_budget(r[0], r[1], w);
    let (right_t, right_b) = edge_budget(r[1], r[2], h);
    let (bot_r, bot_l) = edge_budget(r[2], r[3], w);
    let (left_b, left_t) = edge_budget(r[3], r[0], h);

    let (p_tl, cub_tl) = build_single_continuous_corner(r[0], top_l.min(left_t));
    let (p_tr, cub_tr) = build_single_continuous_corner(r[1], top_r.min(right_t));
    let (p_br, cub_br) = build_single_continuous_corner(r[2], right_b.min(bot_r));
    let (p_bl, cub_bl) = build_single_continuous_corner(r[3], bot_l.min(left_b));

    let x0 = rect.x;
    let y0 = rect.y;
    let x1 = rect.x + w;
    let y1 = rect.y + h;

    let mut commands = Vec::with_capacity(4 + cub_tl.len() + cub_tr.len() + cub_br.len() + cub_bl.len());
    let start = (x0 + p_tl, y0);

    let emit_corner = |cmds: &mut Vec<PathCmd2D>, cubics: &[CubicSeg2D], map: &dyn Fn(f32, f32) -> (f32, f32)| {
        for seg in cubics {
            cmds.push(PathCmd2D::Cubic(CubicSeg2D {
                c1: map(seg.c1.0, seg.c1.1),
                c2: map(seg.c2.0, seg.c2.1),
                end: map(seg.end.0, seg.end.1),
            }));
        }
    };

    // Top straight edge -> Top-Right corner
    if w > p_tl + p_tr + 1e-4 {
        commands.push(PathCmd2D::Line((x1 - p_tr, y0)));
    }
    emit_corner(&mut commands, &cub_tr, &|u, v| (x1 - u, y0 + v));

    // Right straight edge -> Bottom-Right corner
    if h > p_tr + p_br + 1e-4 {
        commands.push(PathCmd2D::Line((x1, y1 - p_br)));
    }
    emit_corner(&mut commands, &cub_br, &|u, v| (x1 - v, y1 - u));

    // Bottom straight edge -> Bottom-Left corner
    if w > p_br + p_bl + 1e-4 {
        commands.push(PathCmd2D::Line((x0 + p_bl, y1)));
    }
    emit_corner(&mut commands, &cub_bl, &|u, v| (x0 + u, y1 - v));

    // Left straight edge -> Top-Left corner
    if h > p_bl + p_tl + 1e-4 {
        commands.push(PathCmd2D::Line((x0, y0 + p_tl)));
    }
    emit_corner(&mut commands, &cub_tl, &|u, v| (x0 + v, y0 + u));

    ContinuousRectPath::Path {
        start,
        commands,
        shoulder_p: p_tl.max(p_tr).max(p_br).max(p_bl),
        effective_smoothing: APPLE_CONTINUOUS_SMOOTHING,
        arc_radius: max_r,
    }
}

/// Builds an `ID2D1PathGeometry` for `rect` and independent corner radii `[tl, tr, br, bl]`.
pub(in crate::d2d_renderer) unsafe fn build_asymmetric_continuous_rounded_rect_geometry_at(
    factory: &ID2D1Factory1,
    rect: RectF,
    radii: [f32; 4],
) -> Option<ID2D1PathGeometry> {
    if !rect.w.is_finite() || !rect.h.is_finite() || rect.w <= 0.0 || rect.h <= 0.0 {
        return None;
    }
    let geom = factory.CreatePathGeometry().ok()?;
    let sink = geom.Open().ok()?;
    match build_asymmetric_continuous_rounded_rect_path(rect, radii) {
        ContinuousRectPath::Rect(r) => {
            sink.BeginFigure(pt2(r.x, r.y), D2D1_FIGURE_BEGIN_FILLED);
            sink.AddLine(pt2(r.x + r.w, r.y));
            sink.AddLine(pt2(r.x + r.w, r.y + r.h));
            sink.AddLine(pt2(r.x, r.y + r.h));
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        }
        ContinuousRectPath::Circle { start, cubics } => {
            sink.BeginFigure(pt2(start.0, start.1), D2D1_FIGURE_BEGIN_FILLED);
            for seg in cubics {
                sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                    point1: pt2(seg.c1.0, seg.c1.1),
                    point2: pt2(seg.c2.0, seg.c2.1),
                    point3: pt2(seg.end.0, seg.end.1),
                });
            }
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        }
        ContinuousRectPath::Path {
            start, commands, ..
        } => {
            sink.BeginFigure(pt2(start.0, start.1), D2D1_FIGURE_BEGIN_FILLED);
            for cmd in commands {
                match cmd {
                    PathCmd2D::Line((x, y)) => sink.AddLine(pt2(x, y)),
                    PathCmd2D::Cubic(seg) => sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                        point1: pt2(seg.c1.0, seg.c1.1),
                        point2: pt2(seg.c2.0, seg.c2.1),
                        point3: pt2(seg.end.0, seg.end.1),
                    }),
                }
            }
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        }
    }
    sink.Close().ok()?;
    Some(geom.into())
}

/// Evaluates the exact distance from the sharp corner vertex `(0, 0)` along the 45° diagonal
/// to the continuous-curvature corner boundary for `(w, h, radius)` (for math/SDF parity tests).
pub fn continuous_corner_diagonal_inset(w: f32, h: f32, radius: f32) -> f32 {
    let r = clamp_continuous_radius(w, h, radius);
    if r <= 0.25 {
        return 0.0;
    }
    if is_exact_circle_rect(w, h, r) {
        return r * (SQRT_2 - 1.0);
    }
    let half_side = 0.5 * w.min(h);
    let p_raw = APPLE_CONTINUOUS_SHOULDER_MULT * r;
    let taper = if p_raw > half_side {
        let span = (p_raw - r).max(1e-6);
        ((half_side - r) / span).clamp(0.0, 1.0)
    } else {
        1.0
    };
    let s_eff = APPLE_CONTINUOUS_SMOOTHING * taper;
    let r_arc = r * (1.0 - APPLE_CONTINUOUS_ARC_FULLNESS * s_eff);
    // At 45°, u = v = r_arc * (1 - sqrt(2)/2), so Euclidean distance from (0,0) is sqrt(2)*u = r_arc*(sqrt(2)-1).
    r_arc * (SQRT_2 - 1.0)
}

/// Builds an `ID2D1PathGeometry` for `rect` and `radius` using Apple continuous-curvature corners.
pub(in crate::d2d_renderer) unsafe fn build_continuous_rounded_rect_geometry_at(
    factory: &ID2D1Factory1,
    rect: RectF,
    radius: f32,
) -> Option<ID2D1PathGeometry> {
    if !rect.w.is_finite() || !rect.h.is_finite() || rect.w <= 0.0 || rect.h <= 0.0 {
        return None;
    }
    let geom = factory.CreatePathGeometry().ok()?;
    let sink = geom.Open().ok()?;
    match build_continuous_rounded_rect_path(rect, radius) {
        ContinuousRectPath::Rect(r) => {
            sink.BeginFigure(pt2(r.x, r.y), D2D1_FIGURE_BEGIN_FILLED);
            sink.AddLine(pt2(r.x + r.w, r.y));
            sink.AddLine(pt2(r.x + r.w, r.y + r.h));
            sink.AddLine(pt2(r.x, r.y + r.h));
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        }
        ContinuousRectPath::Circle { start, cubics } => {
            sink.BeginFigure(pt2(start.0, start.1), D2D1_FIGURE_BEGIN_FILLED);
            for seg in cubics {
                sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                    point1: pt2(seg.c1.0, seg.c1.1),
                    point2: pt2(seg.c2.0, seg.c2.1),
                    point3: pt2(seg.end.0, seg.end.1),
                });
            }
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        }
        ContinuousRectPath::Path {
            start, commands, ..
        } => {
            sink.BeginFigure(pt2(start.0, start.1), D2D1_FIGURE_BEGIN_FILLED);
            for cmd in commands {
                match cmd {
                    PathCmd2D::Line((x, y)) => sink.AddLine(pt2(x, y)),
                    PathCmd2D::Cubic(seg) => sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                        point1: pt2(seg.c1.0, seg.c1.1),
                        point2: pt2(seg.c2.0, seg.c2.1),
                        point3: pt2(seg.end.0, seg.end.1),
                    }),
                }
            }
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        }
    }
    sink.Close().ok()?;
    Some(geom.into())
}

impl D2DRenderer {
    /// Returns a cached unit-origin `(0, 0, qw, qh)` continuous-curvature `ID2D1PathGeometry`
    /// plus its quantized `(qw, qh)` dimensions (0 COM allocations on steady-state LRU hits!).
    pub(in crate::d2d_renderer) fn get_or_create_unit_squircle_geometry(
        &self,
        w: f32,
        h: f32,
        radius: f32,
    ) -> Option<(ID2D1PathGeometry, f32, f32)> {
        if !w.is_finite() || !h.is_finite() || w <= 0.0 || h <= 0.0 {
            return None;
        }
        let (key, qw, qh, qrad) = quantize_squircle_key(w, h, radius);
        if let Some(hit) = self.squircle_geom_cache.borrow_mut().get_touch(&key).cloned() {
            return Some((hit, qw, qh));
        }
        let geom = unsafe {
            build_continuous_rounded_rect_geometry_at(
                &self.d2d_factory,
                RectF::new(0.0, 0.0, qw, qh),
                qrad,
            )?
        };
        self.squircle_geom_builds
            .set(self.squircle_geom_builds.get().saturating_add(1));
        self.squircle_geom_cache
            .borrow_mut()
            .insert(key, geom.clone(), SQUIRCLE_GEOM_CACHE_CAP);
        Some((geom, qw, qh))
    }

    /// Returns a cached unit-origin `(0, 0, qw, qh)` asymmetric continuous-curvature
    /// `ID2D1PathGeometry` for `[tl, tr, br, bl]` (0 COM allocations on steady-state LRU hits!).
    pub(in crate::d2d_renderer) fn get_or_create_unit_asymmetric_squircle_geometry(
        &self,
        w: f32,
        h: f32,
        radii: [f32; 4],
    ) -> Option<(ID2D1PathGeometry, f32, f32)> {
        if !w.is_finite() || !h.is_finite() || w <= 0.0 || h <= 0.0 {
            return None;
        }
        let (key, qw, qh, qrad) = quantize_asymmetric_squircle_key(w, h, radii);
        if let Some(hit) = self
            .asymmetric_squircle_geom_cache
            .borrow_mut()
            .get_touch(&key)
            .cloned()
        {
            return Some((hit, qw, qh));
        }
        let geom = unsafe {
            build_asymmetric_continuous_rounded_rect_geometry_at(
                &self.d2d_factory,
                RectF::new(0.0, 0.0, qw, qh),
                qrad,
            )?
        };
        self.squircle_geom_builds
            .set(self.squircle_geom_builds.get().saturating_add(1));
        self.asymmetric_squircle_geom_cache
            .borrow_mut()
            .insert(key, geom.clone(), ASYMMETRIC_SQUIRCLE_GEOM_CACHE_CAP);
        Some((geom, qw, qh))
    }

    /// Number of unit-origin continuous-curvature geometries currently cached in the LRU.
    pub fn squircle_geom_cache_len(&self) -> usize {
        self.squircle_geom_cache.borrow().len()
    }

    /// Cumulative count of continuous-curvature geometry builds (cache misses).
    pub fn squircle_geom_build_count(&self) -> u64 {
        self.squircle_geom_builds.get()
    }

    /// Resets the continuous-curvature geometry build counter (for steady-state hit tests).
    pub fn reset_squircle_geom_build_count(&self) {
        self.squircle_geom_builds.set(0);
    }

    /// Multiplies two row-vector Direct2D 3x2 affine matrices (`p * (a * b) == (p * a) * b`).
    #[inline]
    fn mul_mat3x2(a: Matrix3x2, b: Matrix3x2) -> Matrix3x2 {
        Matrix3x2 {
            M11: a.M11 * b.M11 + a.M12 * b.M21,
            M12: a.M11 * b.M12 + a.M12 * b.M22,
            M21: a.M21 * b.M11 + a.M22 * b.M21,
            M22: a.M21 * b.M12 + a.M22 * b.M22,
            M31: a.M31 * b.M11 + a.M32 * b.M21 + b.M31,
            M32: a.M31 * b.M12 + a.M32 * b.M22 + b.M32,
        }
    }

    /// Exact analytical inverse of the diagonal-scale + translation `unit_squircle_to_rect_matrix`.
    #[inline]
    fn inv_unit_squircle_matrix(xf: Matrix3x2) -> Matrix3x2 {
        let inv_sx = if xf.M11.abs() > 1e-6 { 1.0 / xf.M11 } else { 1.0 };
        let inv_sy = if xf.M22.abs() > 1e-6 { 1.0 / xf.M22 } else { 1.0 };
        Matrix3x2 {
            M11: inv_sx,
            M12: 0.0,
            M21: 0.0,
            M22: inv_sy,
            M31: -xf.M31 * inv_sx,
            M32: -xf.M32 * inv_sy,
        }
    }

    /// Fills a continuous-curvature rounded rectangle with any positioned brush (gradient,
    /// artwork bitmap brush, radial caustic, or image brush) using DC transform + inverse brush
    /// transform (`0` COM allocations per draw, pixel-identical gradient/bitmap alignment!).
    pub(in crate::d2d_renderer) unsafe fn fill_continuous_rounded_rect_with_brush<B>(
        &self,
        rect: RectF,
        radius: f32,
        brush: B,
    ) where
        B: windows::core::Param<windows::Win32::Graphics::Direct2D::ID2D1Brush>,
    {
        if !rect.w.is_finite() || !rect.h.is_finite() || rect.w <= 0.0 || rect.h <= 0.0 {
            return;
        }
        let rad = clamp_continuous_radius(rect.w, rect.h, radius);
        if rad <= 0.25 {
            self.dc.FillRectangle(&to_d2d_rect(rect), brush);
            return;
        }
        if is_exact_circle_rect(rect.w, rect.h, rad) {
            let el = D2D1_ELLIPSE {
                point: pt2(rect.x + rect.w * 0.5, rect.y + rect.h * 0.5),
                radiusX: rect.w * 0.5,
                radiusY: rect.h * 0.5,
            };
            self.dc.FillEllipse(&el, brush);
            return;
        }
        let Some((unit_geom, qw, qh)) =
            self.get_or_create_unit_squircle_geometry(rect.w, rect.h, rad)
        else {
            return;
        };
        let xf = unit_squircle_to_rect_matrix(rect, qw, qh);
        let brush_param = brush.param();
        let brush_ref = brush_param.borrow();
        if let Some(b_ref) = brush_ref.as_ref() {
            let mut prev_dc_xf = Matrix3x2::identity();
            self.dc.GetTransform(&mut prev_dc_xf);
            let mut prev_brush_xf = Matrix3x2::identity();
            b_ref.GetTransform(&mut prev_brush_xf);
            let inv_xf = Self::inv_unit_squircle_matrix(xf);
            let dc_xf = Self::mul_mat3x2(xf, prev_dc_xf);
            let b_xf = Self::mul_mat3x2(prev_brush_xf, inv_xf);
            self.dc.SetTransform(&dc_xf);
            b_ref.SetTransform(&b_xf);
            self.dc.FillGeometry(&unit_geom, b_ref, None);
            b_ref.SetTransform(&prev_brush_xf);
            self.dc.SetTransform(&prev_dc_xf);
        } else if let Ok(tgeom) = self.d2d_factory.CreateTransformedGeometry(&unit_geom, &xf) {
            self.dc.FillGeometry(&tgeom, brush_ref.as_ref(), None);
        }
    }

    /// Strokes a continuous-curvature rounded rectangle with any positioned brush (linear/radial
    /// gradient rim or gleam). Uses zero-COM-allocation DC + inverse brush transforms whenever
    /// unit-scaled (~99% of calls), falling back to `CreateTransformedGeometry` only on non-unit
    /// scale so stroke width stays strictly uniform.
    pub(in crate::d2d_renderer) unsafe fn stroke_continuous_rounded_rect_with_brush<B>(
        &self,
        rect: RectF,
        radius: f32,
        brush: B,
        stroke_width: f32,
    ) where
        B: windows::core::Param<windows::Win32::Graphics::Direct2D::ID2D1Brush>,
    {
        if !rect.w.is_finite()
            || !rect.h.is_finite()
            || rect.w <= 0.0
            || rect.h <= 0.0
            || stroke_width <= 0.0
        {
            return;
        }
        let rad = clamp_continuous_radius(rect.w, rect.h, radius);
        if rad <= 0.25 {
            self.dc
                .DrawRectangle(&to_d2d_rect(rect), brush, stroke_width, &self.round_stroke);
            return;
        }
        if is_exact_circle_rect(rect.w, rect.h, rad) {
            let el = D2D1_ELLIPSE {
                point: pt2(rect.x + rect.w * 0.5, rect.y + rect.h * 0.5),
                radiusX: rect.w * 0.5,
                radiusY: rect.h * 0.5,
            };
            self.dc
                .DrawEllipse(&el, brush, stroke_width, &self.round_stroke);
            return;
        }
        let Some((unit_geom, qw, qh)) =
            self.get_or_create_unit_squircle_geometry(rect.w, rect.h, rad)
        else {
            return;
        };
        let xf = unit_squircle_to_rect_matrix(rect, qw, qh);
        let is_unit_scale = (xf.M11 - 1.0).abs() <= 0.002 && (xf.M22 - 1.0).abs() <= 0.002;
        let brush_param = brush.param();
        let brush_ref = brush_param.borrow();
        if is_unit_scale {
            if let Some(b_ref) = brush_ref.as_ref() {
                let mut prev_dc_xf = Matrix3x2::identity();
                self.dc.GetTransform(&mut prev_dc_xf);
                let mut prev_brush_xf = Matrix3x2::identity();
                b_ref.GetTransform(&mut prev_brush_xf);
                let inv_xf = Self::inv_unit_squircle_matrix(xf);
                let dc_xf = Self::mul_mat3x2(xf, prev_dc_xf);
                let b_xf = Self::mul_mat3x2(prev_brush_xf, inv_xf);
                self.dc.SetTransform(&dc_xf);
                b_ref.SetTransform(&b_xf);
                self.dc
                    .DrawGeometry(&unit_geom, b_ref, stroke_width, &self.round_stroke);
                b_ref.SetTransform(&prev_brush_xf);
                self.dc.SetTransform(&prev_dc_xf);
                return;
            }
        }
        if let Ok(tgeom) = self.d2d_factory.CreateTransformedGeometry(&unit_geom, &xf) {
            self.dc
                .DrawGeometry(&tgeom, brush_ref.as_ref(), stroke_width, &self.round_stroke);
        }
    }
}
