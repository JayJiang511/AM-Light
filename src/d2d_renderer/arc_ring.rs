use super::*;
use windows::Win32::Graphics::Direct2D::{
    D2D1_ARC_SEGMENT, D2D1_ARC_SIZE_LARGE, D2D1_ARC_SIZE_SMALL, D2D1_SWEEP_DIRECTION_CLOCKWISE,
};

/// Geometric classification of a circular progress ring arc starting at 12 o'clock (`-PI/2`)
/// and sweeping clockwise in Direct2D DIP coordinates (+X right, +Y down).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ProgressArcKind {
    /// Zero or negligible progress (`clamped <= 0.001`), or invalid center/radius.
    Empty,
    /// Open clockwise circular arc from `start` to `end` with rounded caps.
    Arc {
        start: (f32, f32),
        end: (f32, f32),
        sweep_rad: f32,
        is_large_arc: bool,
    },
    /// Complete 360-degree ring (`clamped >= 0.999`), drawn via `stroke_circle` to avoid
    /// degenerate zero-length arc endpoints.
    FullCircle,
}

/// Deterministic geometry descriptor returned by [`eval_progress_arc_geometry`] and
/// [`eval_indeterminate_arc_geometry`] for rendering and unit testing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ProgressArcGeometry {
    pub cx: f32,
    pub cy: f32,
    pub radius: f32,
    pub clamped_progress: f32,
    pub kind: ProgressArcKind,
}

/// Evaluates clockwise circular arc geometry starting from 12 o'clock (`-PI / 2`) for
/// `progress` clamped to `0.0..=1.0`.
///
/// - Non-finite inputs or `radius <= 0.0` resolve safely to [`ProgressArcKind::Empty`].
/// - `progress <= 0.001` resolves to [`ProgressArcKind::Empty`].
/// - `progress >= 0.999` resolves to [`ProgressArcKind::FullCircle`].
/// - Intermediate values sweep clockwise in Direct2D coordinates (`+X` right, `+Y` down)
///   with `is_large_arc = clamped > 0.5`.
pub fn eval_progress_arc_geometry(
    cx: f32,
    cy: f32,
    radius: f32,
    progress: f32,
) -> ProgressArcGeometry {
    if !cx.is_finite() || !cy.is_finite() || !radius.is_finite() || radius <= 0.0 {
        return ProgressArcGeometry {
            cx: if cx.is_finite() { cx } else { 0.0 },
            cy: if cy.is_finite() { cy } else { 0.0 },
            radius: 0.0,
            clamped_progress: 0.0,
            kind: ProgressArcKind::Empty,
        };
    }
    let clamped = if progress.is_finite() {
        progress.clamp(0.0, 1.0)
    } else {
        0.0
    };
    if clamped <= 0.001 {
        return ProgressArcGeometry {
            cx,
            cy,
            radius,
            clamped_progress: clamped,
            kind: ProgressArcKind::Empty,
        };
    }
    if clamped >= 0.999 {
        return ProgressArcGeometry {
            cx,
            cy,
            radius,
            clamped_progress: clamped,
            kind: ProgressArcKind::FullCircle,
        };
    }

    let start_angle = -PI * 0.5;
    let sweep_rad = clamped * 2.0 * PI;
    let end_angle = start_angle + sweep_rad;
    let start = (cx, cy - radius);
    let end = (cx + radius * end_angle.cos(), cy + radius * end_angle.sin());
    ProgressArcGeometry {
        cx,
        cy,
        radius,
        clamped_progress: clamped,
        kind: ProgressArcKind::Arc {
            start,
            end,
            sweep_rad,
            is_large_arc: clamped > 0.5,
        },
    }
}

/// Evaluates an indeterminate clockwise orbital arc for playback loading states.
///
/// - When `reduce_motion` is true, returns a calm static 28% arc anchored at 12 o'clock.
/// - Otherwise rotates smoothly clockwise according to `phase` (0.0..1.0 per revolution) with
///   a gentle 26%..32% breathing sweep length.
pub fn eval_indeterminate_arc_geometry(
    cx: f32,
    cy: f32,
    radius: f32,
    phase: f32,
    reduce_motion: bool,
) -> ProgressArcGeometry {
    if !cx.is_finite() || !cy.is_finite() || !radius.is_finite() || radius <= 0.0 {
        return ProgressArcGeometry {
            cx: if cx.is_finite() { cx } else { 0.0 },
            cy: if cy.is_finite() { cy } else { 0.0 },
            radius: 0.0,
            clamped_progress: 0.0,
            kind: ProgressArcKind::Empty,
        };
    }
    if reduce_motion {
        return eval_progress_arc_geometry(cx, cy, radius, 0.28);
    }
    let p = if phase.is_finite() {
        phase.rem_euclid(1.0)
    } else {
        0.0
    };
    let frac = 0.26 + 0.06 * (p * 2.0 * PI).sin().abs();
    let start_angle = -PI * 0.5 + p * 2.0 * PI;
    let sweep_rad = frac * 2.0 * PI;
    let end_angle = start_angle + sweep_rad;
    let start = (
        cx + radius * start_angle.cos(),
        cy + radius * start_angle.sin(),
    );
    let end = (cx + radius * end_angle.cos(), cy + radius * end_angle.sin());
    ProgressArcGeometry {
        cx,
        cy,
        radius,
        clamped_progress: frac,
        kind: ProgressArcKind::Arc {
            start,
            end,
            sweep_rad,
            is_large_arc: false,
        },
    }
}

impl D2DRenderer {
    #[allow(clippy::too_many_arguments)]
    fn draw_circular_arc_segment(
        &self,
        start: (f32, f32),
        end: (f32, f32),
        radius: f32,
        is_large_arc: bool,
        stroke_w: f32,
        color: Color,
    ) {
        if !radius.is_finite() || radius <= 0.5 || !stroke_w.is_finite() || stroke_w <= 0.05 {
            return;
        }
        if color.a <= 0.002 {
            return;
        }
        unsafe {
            let Ok(geom) = self.d2d_factory.CreatePathGeometry() else {
                return;
            };
            let Ok(sink) = geom.Open() else {
                return;
            };
            sink.BeginFigure(pt2(start.0, start.1), D2D1_FIGURE_BEGIN_HOLLOW);
            let arc = D2D1_ARC_SEGMENT {
                point: pt2(end.0, end.1),
                size: D2D_SIZE_F {
                    width: radius,
                    height: radius,
                },
                rotationAngle: 0.0,
                sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
                arcSize: if is_large_arc {
                    D2D1_ARC_SIZE_LARGE
                } else {
                    D2D1_ARC_SIZE_SMALL
                },
            };
            sink.AddArc(&arc);
            sink.EndFigure(D2D1_FIGURE_END_OPEN);
            if sink.Close().is_ok() {
                self.dc
                    .DrawGeometry(&geom, self.brush(color), stroke_w, &self.round_stroke);
            }
        }
    }

    /// Draws a circular playback progress ring centered at `(cx, cy)` with radius `radius` and
    /// rounded stroke caps (`self.round_stroke`), sweeping clockwise from 12 o'clock (`-PI/2`).
    #[allow(clippy::too_many_arguments)]
    pub fn draw_circular_progress_ring(
        &self,
        cx: f32,
        cy: f32,
        radius: f32,
        stroke_w: f32,
        progress: f32,
        track_color: Color,
        active_color: Color,
    ) {
        if !cx.is_finite()
            || !cy.is_finite()
            || !radius.is_finite()
            || !stroke_w.is_finite()
            || radius <= 0.5
            || stroke_w <= 0.05
        {
            return;
        }
        if track_color.a > 0.002 {
            self.stroke_circle(cx, cy, radius, track_color, stroke_w);
        }
        if active_color.a <= 0.002 {
            return;
        }
        let geom = eval_progress_arc_geometry(cx, cy, radius, progress);
        match geom.kind {
            ProgressArcKind::Empty => {}
            ProgressArcKind::FullCircle => {
                self.stroke_circle(cx, cy, radius, active_color, stroke_w);
            }
            ProgressArcKind::Arc {
                start,
                end,
                is_large_arc,
                ..
            } => {
                self.draw_circular_arc_segment(start, end, radius, is_large_arc, stroke_w, active_color);
            }
        }
    }

    /// Draws an indeterminate rotating circular progress ring for buffering/loading states.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_circular_loading_ring(
        &self,
        cx: f32,
        cy: f32,
        radius: f32,
        stroke_w: f32,
        phase: f32,
        reduce_motion: bool,
        track_color: Color,
        active_color: Color,
    ) {
        if !cx.is_finite()
            || !cy.is_finite()
            || !radius.is_finite()
            || !stroke_w.is_finite()
            || radius <= 0.5
            || stroke_w <= 0.05
        {
            return;
        }
        if track_color.a > 0.002 {
            self.stroke_circle(cx, cy, radius, track_color, stroke_w);
        }
        if active_color.a <= 0.002 {
            return;
        }
        let geom = eval_indeterminate_arc_geometry(cx, cy, radius, phase, reduce_motion);
        if let ProgressArcKind::Arc {
            start,
            end,
            is_large_arc,
            ..
        } = geom.kind
        {
            self.draw_circular_arc_segment(start, end, radius, is_large_arc, stroke_w, active_color);
        }
    }
}
