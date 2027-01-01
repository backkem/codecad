//! Hatch lines: filling rings with a pattern of parallel lines, for DWG
//! hatch patterns and for `addHatch`. Exact line segments, clipped to the
//! rings; patterns too dense to be drawn are refused.

use crate::geo;
use crate::types::*;
use kurbo::{Line, Point};
use std::f64::consts::PI;

/// Clip a line (p0..p1) to a convex or concave polygon.
/// Returns segments of the line that are inside the polygon.
/// Generate parallel hatch fill lines clipped to a boundary polygon.
/// Returns Line shapes. `angle` in radians, `spacing` in drawing units.
pub(crate) fn generate_hatch_lines(boundary: &[Point], angle: f64, spacing: f64) -> Vec<Shape> {
    if boundary.len() < 3 || spacing <= 0.0 {
        return Vec::new();
    }

    let cos_a = angle.cos();
    let sin_a = angle.sin();

    let perp_dists: Vec<f64> = boundary
        .iter()
        .map(|p| -p.x * sin_a + p.y * cos_a)
        .collect();
    let min_d = perp_dists.iter().cloned().fold(f64::MAX, f64::min);
    let max_d = perp_dists.iter().cloned().fold(f64::MIN, f64::max);

    let (bx0, by0, bx1, by1) = geo::bounds_of(boundary);
    let diag = ((bx1 - bx0).powi(2) + (by1 - by0).powi(2)).sqrt();

    let mut shapes = Vec::new();
    let mut d = min_d + spacing;
    while d < max_d {
        let base = Point::new(-d * sin_a, d * cos_a);
        let dir = Point::new(cos_a, sin_a);
        let p0 = Point::new(base.x - diag * dir.x, base.y - diag * dir.y);
        let p1 = Point::new(base.x + diag * dir.x, base.y + diag * dir.y);

        for (ca, cb) in clip_line_to_polygon(p0, p1, boundary) {
            shapes.push(Shape::Line(Line::new(ca, cb)));
        }
        d += spacing;
    }
    shapes
}

/// Most line segments the pattern fill of one hatch boundary may
/// produce. AutoCAD's own limit for the same thing (the MaxHatch
/// setting) defaults to 100 000. Every count in a pattern fill comes from
/// values in the file (spacing, dash lengths, boundary size), so without
/// a limit a pattern that is small for its boundary asks for as many
/// segments as those values say: hundreds of millions, gigabytes.
pub const MAX_HATCH_SEGMENTS: usize = 100_000;

/// A hatch pattern fill that would exceed [`MAX_HATCH_SEGMENTS`].
/// `estimated` is the segment count the pattern asks for (infinite or NaN
/// for non-finite input).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HatchTooDense {
    pub estimated: f64,
}

impl std::fmt::Display for HatchTooDense {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "hatch pattern too dense: about {:.3e} segments, limit {}",
            self.estimated, MAX_HATCH_SEGMENTS
        )
    }
}

impl std::error::Error for HatchTooDense {}

/// Upper estimate of the segments [`generate_dwg_hatch_fill`] produces,
/// computed from the pattern and the boundary alone, before anything is
/// generated. Per line family: rows across the boundary times drawn
/// dashes along it. Concave boundaries can split a row into several
/// spans; the generator counts as it goes and stops at the limit too.
pub fn estimate_dwg_hatch_segments(
    boundary: &[Point],
    pattern: &acadrust::entities::HatchPattern,
    is_double: bool,
) -> f64 {
    if boundary.len() < 3 {
        return 0.0;
    }
    let mut total = 0.0;
    for pat_line in &pattern.lines {
        let (off_x, off_y) = (pat_line.offset.x, pat_line.offset.y);
        let (sin_a, cos_a) = pat_line.angle.sin_cos();
        let spacing = (-off_x * sin_a + off_y * cos_a).abs();
        // The same families the generator skips.
        if off_x.hypot(off_y) < 1e-6 || spacing < 1e-6 {
            continue;
        }
        let (across, along) = extents(boundary, cos_a, sin_a);
        let rows = across / spacing + 2.0;
        let per_row = if pat_line.dash_lengths.is_empty() {
            1.0
        } else {
            let pattern_len: f64 = pat_line.dash_lengths.iter().map(|d| d.abs()).sum();
            if pattern_len < 1e-6 {
                continue;
            }
            let drawn = pat_line.dash_lengths.iter().filter(|d| **d >= 0.0).count() as f64;
            (along / pattern_len + 1.0) * drawn
        };
        total += rows * per_row;
    }
    if is_double {
        if let Some(first) = pattern.lines.first() {
            let spacing = first.offset.y.abs();
            if spacing > 1e-6 {
                let (sin_a, cos_a) = (first.angle + PI / 2.0).sin_cos();
                total += extents(boundary, cos_a, sin_a).0 / spacing + 2.0;
            }
        }
    }
    total
}

/// Width of the boundary across and along direction (cos_a, sin_a).
/// Non-finite coordinates give a non-finite result.
fn extents(boundary: &[Point], cos_a: f64, sin_a: f64) -> (f64, f64) {
    let (mut a0, mut a1, mut b0, mut b1) = (f64::MAX, f64::MIN, f64::MAX, f64::MIN);
    for p in boundary {
        if !p.x.is_finite() || !p.y.is_finite() {
            return (f64::INFINITY, f64::INFINITY);
        }
        let across = -p.x * sin_a + p.y * cos_a;
        let along = p.x * cos_a + p.y * sin_a;
        a0 = a0.min(across);
        a1 = a1.max(across);
        b0 = b0.min(along);
        b1 = b1.max(along);
    }
    (a1 - a0, b1 - b0)
}

/// Generate fill lines for a DWG hatch pattern clipped to a boundary polygon.
///
/// Each HatchPatternLine defines a family of parallel lines:
/// - `angle`: direction of the lines (radians)
/// - `base_point`: origin for the line family
/// - `offset`: step from one row to the next (spacing plus stagger)
/// - `dash_lengths`: dash pattern (positive=draw, negative=gap, empty=solid)
///
/// A HATCH stores its pattern lines RESOLVED: the angle, base point,
/// offset and dash lengths already include the hatch's pattern angle and
/// pattern scale, which are kept only to describe how the lines were
/// made. Applying the scale again shrinks the pattern by the scale a
/// second time (a pattern at scale 0.01 came out 100 times denser in each
/// direction). `pattern_scale` sizes only the dot drawn for a zero-length
/// dash.
///
/// Fails, before generating anything, when the fill would exceed
/// [`MAX_HATCH_SEGMENTS`] (see [`estimate_dwg_hatch_segments`]).
pub fn generate_dwg_hatch_fill(
    boundary: &[Point],
    pattern: &acadrust::entities::HatchPattern,
    _pattern_angle: f64, // already baked into the per-line values
    pattern_scale: f64,  // already baked into the per-line values
    is_double: bool,
) -> Result<Vec<Shape>, HatchTooDense> {
    if boundary.len() < 3 {
        return Ok(Vec::new());
    }
    let estimated = estimate_dwg_hatch_segments(boundary, pattern, is_double);
    if estimated.is_nan() || estimated > MAX_HATCH_SEGMENTS as f64 {
        return Err(HatchTooDense { estimated });
    }
    // Hard limit while generating, for what the estimate cannot see
    // (rows split by a concave boundary, floating-point stalls in the
    // dash walk): segments pushed plus dash steps walked.
    let too_dense = Err(HatchTooDense {
        estimated: f64::INFINITY,
    });
    let mut work = 0usize;
    let max_work = 4 * MAX_HATCH_SEGMENTS;
    let dot_len = 0.5
        * if pattern_scale > 0.0 {
            pattern_scale
        } else {
            1.0
        };
    let (bx0, by0, bx1, by1) = geo::bounds_of(boundary);
    let diag = ((bx1 - bx0).powi(2) + (by1 - by0).powi(2)).sqrt();

    let mut shapes = Vec::new();

    for pat_line in &pattern.lines {
        let angle = pat_line.angle;

        let off_x = pat_line.offset.x;
        let off_y = pat_line.offset.y;
        let off_len = (off_x * off_x + off_y * off_y).sqrt();
        if off_len < 1e-6 {
            continue;
        }
        // Signed perpendicular step per row: project offset onto line normal.
        // Sign matters for mapping row indices to perpendicular distances.
        let cos_a = angle.cos();
        let sin_a = angle.sin();
        let signed_spacing = -off_x * sin_a + off_y * cos_a;
        if signed_spacing.abs() < 1e-6 {
            continue;
        }
        let base = Point::new(pat_line.base_point.x, pat_line.base_point.y);

        // Direction along the line and perpendicular
        let dir = Point::new(cos_a, sin_a);
        let perp = Point::new(-sin_a, cos_a);

        // Project boundary onto perpendicular to find range of parallel lines
        let perp_dists: Vec<f64> = boundary
            .iter()
            .map(|p| (p.x - base.x) * perp.x + (p.y - base.y) * perp.y)
            .collect();
        let min_d = perp_dists.iter().cloned().fold(f64::MAX, f64::min);
        let max_d = perp_dists.iter().cloned().fold(f64::MIN, f64::max);

        // Row N is at perpendicular distance N * signed_spacing from base.
        // Solve for row range: min_d <= N * signed_spacing <= max_d.
        // When signed_spacing < 0, the inequality flips.
        let a = min_d / signed_spacing;
        let b = max_d / signed_spacing;
        let row_start = a.min(b).floor() as i64;
        let row_end = a.max(b).ceil() as i64;

        let has_dashes = !pat_line.dash_lengths.is_empty();

        for row in row_start..=row_end {
            work += 1;
            if work > max_work {
                return too_dense;
            }
            // Step by the FULL offset vector for each row.
            // This naturally handles both spacing and stagger.
            let row_base = Point::new(base.x + row as f64 * off_x, base.y + row as f64 * off_y);

            // Extend line far enough to cross the entire boundary
            let p0 = Point::new(row_base.x - diag * dir.x, row_base.y - diag * dir.y);
            let p1 = Point::new(row_base.x + diag * dir.x, row_base.y + diag * dir.y);

            // Clip to boundary
            let clipped = clip_line_to_polygon(p0, p1, boundary);

            if !has_dashes {
                // Solid lines
                work += clipped.len();
                for (ca, cb) in clipped {
                    shapes.push(Shape::Line(Line::new(ca, cb)));
                }
            } else {
                // Dashed lines: break each clipped segment into dash sub-segments
                for (ca, cb) in clipped {
                    let seg_dx = cb.x - ca.x;
                    let seg_dy = cb.y - ca.y;
                    let seg_len = (seg_dx * seg_dx + seg_dy * seg_dy).sqrt();
                    if seg_len < 1e-6 {
                        continue;
                    }
                    let ux = seg_dx / seg_len;
                    let uy = seg_dy / seg_len;

                    // Compute dash phase: distance along line from row_base to clip start.
                    // The offset vector already includes any stagger (along-line shift),
                    // so the phase naturally aligns across rows.
                    let t_start = (ca.x - row_base.x) * dir.x + (ca.y - row_base.y) * dir.y;

                    // Total dash pattern length
                    let pattern_len: f64 = pat_line.dash_lengths.iter().map(|d| d.abs()).sum();
                    if pattern_len < 1e-6 {
                        continue;
                    }

                    // Phase: where in the pattern does this segment start?
                    let phase = ((t_start % pattern_len) + pattern_len) % pattern_len;

                    // Walk along the segment applying the dash pattern
                    let mut pos = 0.0_f64; // position along segment
                    let mut pat_pos = phase; // position within pattern

                    while pos < seg_len {
                        work += 1;
                        if work > max_work {
                            return too_dense;
                        }
                        // Find current dash element
                        let mut acc = 0.0;
                        let mut dash_idx = 0;
                        for (i, d) in pat_line.dash_lengths.iter().enumerate() {
                            let dl = d.abs();
                            if acc + dl > pat_pos {
                                dash_idx = i;
                                break;
                            }
                            acc += dl;
                            dash_idx = i + 1;
                        }
                        if dash_idx >= pat_line.dash_lengths.len() {
                            // Wrap around
                            pat_pos %= pattern_len;
                            continue;
                        }

                        let dash_val = pat_line.dash_lengths[dash_idx];
                        let dash_len = dash_val.abs();
                        let remaining_in_dash = dash_len - (pat_pos - acc);
                        let remaining_in_seg = seg_len - pos;
                        let step = remaining_in_dash.min(remaining_in_seg);

                        if dash_val >= 0.0 {
                            // Pen down: draw (0.0 = dot, treated as tiny segment)
                            let draw_len = if dash_val == 0.0 { dot_len } else { step };
                            let draw_len = draw_len.min(remaining_in_seg);
                            let sx = ca.x + pos * ux;
                            let sy = ca.y + pos * uy;
                            let ex = ca.x + (pos + draw_len) * ux;
                            let ey = ca.y + (pos + draw_len) * uy;
                            shapes.push(Shape::Line(Line::new(
                                Point::new(sx, sy),
                                Point::new(ex, ey),
                            )));
                        }
                        // else: pen up (gap), skip

                        pos += step;
                        pat_pos += step;
                        if pat_pos >= pattern_len {
                            pat_pos -= pattern_len;
                        }
                    }
                }
            }
        }
    }

    if is_double && !pattern.lines.is_empty() {
        let base_angle = pattern.lines[0].angle;
        let spacing = pattern.lines[0].offset.y.abs();
        if spacing > 1e-6 {
            let fill = generate_hatch_lines(boundary, base_angle + PI / 2.0, spacing);
            shapes.extend(fill);
        }
    }

    if shapes.len() > MAX_HATCH_SEGMENTS {
        return too_dense;
    }
    Ok(shapes)
}

pub(crate) fn clip_line_to_polygon(p0: Point, p1: Point, polygon: &[Point]) -> Vec<(Point, Point)> {
    clip_line_to_rings(p0, p1, std::slice::from_ref(&polygon.to_vec()))
}

/// Clip the infinite line through p0, p1 against a region made of one or
/// more closed rings (outer boundary + holes, or several islands) using
/// the even-odd rule. Returns the inside spans ordered along p0->p1.
///
/// Crossings are counted with a half-open rule (an edge crosses when its
/// endpoints are strictly on opposite sides, with "on the line" treated as
/// below). That makes a scanline through a vertex count 0 or 2 crossings
/// for a touching corner and exactly 1 for a pass-through vertex, so no
/// de-duplication of intersection points is needed. Merging nearby
/// intersection parameters (the old approach) dropped one side of a pair
/// and mis-paired every following span, which lost scanlines around holes
/// and at corner-touching lines.
pub fn clip_line_to_rings(p0: Point, p1: Point, rings: &[Vec<Point>]) -> Vec<(Point, Point)> {
    let dx = p1.x - p0.x;
    let dy = p1.y - p0.y;
    let len2 = dx * dx + dy * dy;
    if len2 < 1e-24 {
        return Vec::new();
    }
    let len = len2.sqrt();
    // Unit normal of the scanline; side(q) = signed distance from the line.
    let (nx, ny) = (-dy / len, dx / len);
    let side = |q: Point| (q.x - p0.x) * nx + (q.y - p0.y) * ny;

    let mut ts = Vec::new();
    for ring in rings {
        let n = ring.len();
        if n < 3 {
            continue;
        }
        for i in 0..n {
            let a = ring[i];
            let b = ring[(i + 1) % n];
            let sa = side(a);
            let sb = side(b);
            if (sa > 0.0) == (sb > 0.0) {
                continue;
            }
            let f = sa / (sa - sb);
            let q = Point::new(a.x + (b.x - a.x) * f, a.y + (b.y - a.y) * f);
            ts.push(((q.x - p0.x) * dx + (q.y - p0.y) * dy) / len2);
        }
    }
    ts.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));

    let mut segments = Vec::new();
    for &[ta, tb] in ts.as_chunks::<2>().0 {
        if (tb - ta) * len <= 1e-9 {
            continue;
        }
        segments.push((
            Point::new(p0.x + ta * dx, p0.y + ta * dy),
            Point::new(p0.x + tb * dx, p0.y + tb * dy),
        ));
    }
    segments
}

/// Parallel hatch lines over a region (outer ring + holes, even-odd).
/// Lines are anchored at multiples of `spacing` from the origin so that
/// adjacent hatched regions line up. `angle` in radians.
pub fn hatch_lines_for_rings(
    rings: &[Vec<Point>],
    angle: f64,
    spacing: f64,
) -> Vec<(Point, Point)> {
    let all: Vec<Point> = rings.iter().flatten().copied().collect();
    if all.len() < 3 || spacing <= 0.0 || !spacing.is_finite() {
        return Vec::new();
    }
    let (cos_a, sin_a) = (angle.cos(), angle.sin());
    let perp: Vec<f64> = all.iter().map(|p| -p.x * sin_a + p.y * cos_a).collect();
    let min_d = perp.iter().cloned().fold(f64::MAX, f64::min);
    let max_d = perp.iter().cloned().fold(f64::MIN, f64::max);
    let (bx0, by0, bx1, by1) = geo::bounds_of(&all);
    let diag = ((bx1 - bx0).powi(2) + (by1 - by0).powi(2)).sqrt() + 1.0;
    // Centre of the region projected on the hatch direction, so the scan
    // segment always spans the whole region.
    let along_c = ((bx0 + bx1) / 2.0) * cos_a + ((by0 + by1) / 2.0) * sin_a;

    let mut out = Vec::new();
    let mut k = (min_d / spacing).floor() as i64;
    if (k as f64) * spacing <= min_d + 1e-9 * spacing {
        k += 1;
    }
    // Safety valve against absurd spacing/size ratios.
    let max_lines = 200_000;
    let mut count = 0;
    loop {
        let d = k as f64 * spacing;
        if d >= max_d - 1e-9 * spacing || count > max_lines {
            break;
        }
        let base = Point::new(-d * sin_a + along_c * cos_a, d * cos_a + along_c * sin_a);
        let a = Point::new(base.x - diag * cos_a, base.y - diag * sin_a);
        let b = Point::new(base.x + diag * cos_a, base.y + diag * sin_a);
        out.extend(clip_line_to_rings(a, b, rings));
        k += 1;
        count += 1;
    }
    out
}

/// Extract the start/end points of an entity for connectivity checks.
pub(crate) fn entity_endpoints(shape: &Shape) -> Vec<Point> {
    match shape {
        Shape::Line(l) => vec![l.p0, l.p1],
        Shape::Arc {
            center,
            radius,
            start_angle,
            end_angle,
        } => {
            let p0 = Point::new(
                center.x + radius * start_angle.cos(),
                center.y + radius * start_angle.sin(),
            );
            let p1 = Point::new(
                center.x + radius * end_angle.cos(),
                center.y + radius * end_angle.sin(),
            );
            if geo::distance(p0, p1) > 1e-6 {
                vec![p0, p1]
            } else {
                vec![p0]
            }
        }
        Shape::Polyline { points, .. } => {
            let mut result = Vec::new();
            if let Some(first) = points.first() {
                result.push(*first);
            }
            if let Some(last) = points.last() {
                if result.is_empty() || geo::distance(result[0], *last) > 1e-6 {
                    result.push(*last);
                }
            }
            result
        }
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use acadrust::entities::{HatchPattern, HatchPatternLine};
    use acadrust::types::Vector2;

    fn rect(w: f64, h: f64) -> Vec<Point> {
        vec![
            Point::new(0.0, 0.0),
            Point::new(w, 0.0),
            Point::new(w, h),
            Point::new(0.0, h),
        ]
    }

    fn pattern(offset: (f64, f64), dashes: Vec<f64>) -> HatchPattern {
        HatchPattern {
            name: "T".to_string(),
            description: String::new(),
            lines: vec![HatchPatternLine {
                angle: 0.0,
                base_point: Vector2::new(0.0, 0.0),
                offset: Vector2::new(offset.0, offset.1),
                dash_lengths: dashes,
            }],
        }
    }

    /// A pattern tiny for its boundary: 60 x 30 units filled with rows
    /// 0.005 apart and dashes 0.003 long asks for over 10^8 segments. It
    /// must fail before generating, not allocate them.
    #[test]
    fn too_dense_pattern_fails_before_generating() {
        let pat = pattern((0.005, 0.005), vec![0.001, -0.002]);
        let boundary = rect(60.0, 30.0);
        let estimate = estimate_dwg_hatch_segments(&boundary, &pat, false);
        assert!(estimate > 1e8, "estimate {estimate}");
        let started = std::time::Instant::now();
        let err = generate_dwg_hatch_fill(&boundary, &pat, 0.0, 0.01, false).unwrap_err();
        assert!(err.estimated > MAX_HATCH_SEGMENTS as f64);
        assert!(started.elapsed().as_secs_f64() < 1.0);
    }

    /// Solid rows too dense, and a row index past i64 range.
    #[test]
    fn too_many_rows_fail() {
        let boundary = rect(1e6, 1e6);
        let pat = pattern((0.0, 1e-3), vec![]);
        assert!(generate_dwg_hatch_fill(&boundary, &pat, 0.0, 1.0, false).is_err());
        let far = rect(1e300, 1e300);
        let pat = pattern((0.0, 1e-5), vec![]);
        assert!(generate_dwg_hatch_fill(&far, &pat, 0.0, 1.0, false).is_err());
    }

    #[test]
    fn non_finite_boundary_fails() {
        let mut boundary = rect(10.0, 10.0);
        boundary[2] = Point::new(f64::NAN, 10.0);
        let pat = pattern((0.0, 1.0), vec![]);
        assert!(generate_dwg_hatch_fill(&boundary, &pat, 0.0, 1.0, false).is_err());
        boundary[2] = Point::new(f64::INFINITY, 10.0);
        assert!(generate_dwg_hatch_fill(&boundary, &pat, 0.0, 1.0, false).is_err());
    }

    /// The stored pattern lines already include the pattern scale. Rows 1
    /// apart over a 10 x 10 square (half a row off its edges) give 10 rows
    /// whatever the hatch's pattern_scale says; scaling again by 0.01 would
    /// ask for 1000.
    #[test]
    fn pattern_scale_is_not_applied_twice() {
        let boundary = rect(10.0, 10.0);
        let mut pat = pattern((0.0, 1.0), vec![]);
        pat.lines[0].base_point = Vector2::new(0.0, 0.5);
        for scale in [0.01, 1.0, 50.0] {
            let shapes = generate_dwg_hatch_fill(&boundary, &pat, 0.0, scale, false).unwrap();
            assert_eq!(shapes.len(), 10, "scale {scale}");
        }
        // Dashes too: 1 drawn, 1 gap along 10 units gives 5 dashes per row.
        pat.lines[0].dash_lengths = vec![1.0, -1.0];
        let shapes = generate_dwg_hatch_fill(&boundary, &pat, 0.0, 0.01, false).unwrap();
        assert_eq!(shapes.len(), 10 * 5);
        for s in &shapes {
            let Shape::Line(l) = s else {
                panic!("not a line")
            };
            assert!((l.length() - 1.0).abs() < 1e-9);
        }
    }

    /// On a convex boundary (one span per row) the estimate is an upper
    /// bound.
    #[test]
    fn estimate_bounds_what_is_generated() {
        let boundary = vec![
            Point::new(0.0, 0.0),
            Point::new(40.0, 0.0),
            Point::new(45.0, 20.0),
            Point::new(20.0, 35.0),
            Point::new(-5.0, 20.0),
        ];
        let mut pat = pattern((0.3, 0.7), vec![0.8, -0.4, 0.0, -0.4]);
        pat.lines.push(HatchPatternLine {
            angle: 1.0,
            base_point: Vector2::new(3.0, 1.0),
            offset: Vector2::new(-0.5, 0.9),
            dash_lengths: vec![],
        });
        let estimate = estimate_dwg_hatch_segments(&boundary, &pat, true);
        let shapes = generate_dwg_hatch_fill(&boundary, &pat, 0.0, 1.0, true).unwrap();
        assert!(!shapes.is_empty());
        assert!(
            shapes.len() as f64 <= estimate,
            "{} > {estimate}",
            shapes.len()
        );
    }
}
