//! Points by distance along a curve: where a curve is, and which way it
//! runs, a given length from its start.
//!
//! Lines and arcs (and polylines of them, bulges included) are closed forms.
//! Ellipses, splines and Bézier paths have no closed form for their length:
//! it is integrated to about ten digits, and the point is then exactly on
//! the curve.

use crate::construct::bulge_arc;
use crate::types::Shape;
use kurbo::{CubicBez, ParamCurve, ParamCurveDeriv, PathSeg, Point, Vec2};
use std::f64::consts::{PI, TAU};

/// A curve that can be walked by length.
#[derive(Debug, Clone)]
pub struct Along {
    /// The pieces in order, each with the length from the curve's start to
    /// the piece's end. None is empty.
    pieces: Vec<(Piece, f64)>,
    /// The curve ends where it starts.
    pub closed: bool,
}

#[derive(Debug, Clone)]
enum Piece {
    Line {
        from: Point,
        direction: Vec2,
    },
    Arc {
        center: Point,
        radius: f64,
        start: f64,
        /// 1 counter-clockwise, -1 clockwise.
        turn: f64,
    },
    /// A stretch of parameters short enough for one step of integration.
    Smooth {
        curve: Smooth,
        from: f64,
        to: f64,
    },
}

/// A curve given by a parameter.
#[derive(Debug, Clone)]
enum Smooth {
    /// `center + a cos t + b sin t`.
    Ellipse {
        center: Point,
        a: Vec2,
        b: Vec2,
    },
    Cubic(CubicBez),
    Spline(std::sync::Arc<Spline>),
}

#[derive(Debug)]
struct Spline {
    degree: usize,
    knots: Vec<f64>,
    points: Vec<Point>,
    /// The derivative: a spline of one degree less, on `knots` without its
    /// first and last.
    slopes: Vec<Point>,
}

impl Smooth {
    fn point(&self, t: f64) -> Point {
        match self {
            Smooth::Ellipse { center, a, b } => *center + *a * t.cos() + *b * t.sin(),
            Smooth::Cubic(c) => c.eval(t),
            Smooth::Spline(s) => crate::tessellate::de_boor_eval(s.degree, &s.knots, &s.points, t),
        }
    }

    fn slope(&self, t: f64) -> Vec2 {
        match self {
            Smooth::Ellipse { a, b, .. } => *b * t.cos() - *a * t.sin(),
            Smooth::Cubic(c) => c.deriv().eval(t).to_vec2(),
            Smooth::Spline(s) => {
                let knots = &s.knots[1..s.knots.len() - 1];
                crate::tessellate::de_boor_eval(s.degree - 1, knots, &s.slopes, t).to_vec2()
            }
        }
    }

    /// Length from parameter `a` to `b`: Gauss-Legendre with eight points.
    fn length(&self, a: f64, b: f64) -> f64 {
        const X: [(f64, f64); 4] = [
            (0.183_434_642_495_649_8, 0.362_683_783_378_362),
            (0.525_532_409_916_329, 0.313_706_645_877_887_3),
            (0.796_666_477_413_626_7, 0.222_381_034_453_374_48),
            (0.960_289_856_497_536_3, 0.101_228_536_290_376_26),
        ];
        let (mid, half) = (0.5 * (a + b), 0.5 * (b - a));
        half * X
            .iter()
            .map(|(x, w)| {
                w * (self.slope(mid - half * x).hypot() + self.slope(mid + half * x).hypot())
            })
            .sum::<f64>()
    }
}

/// Collects pieces.
#[derive(Default)]
struct Builder {
    pieces: Vec<(Piece, f64)>,
    length: f64,
}

impl Builder {
    fn push(&mut self, piece: Piece, length: f64) {
        if length > 0.0 {
            self.length += length;
            self.pieces.push((piece, self.length));
        }
    }

    fn line(&mut self, a: Point, b: Point) {
        let d = b - a;
        let length = d.hypot();
        if length > 0.0 {
            let direction = d / length;
            self.push(Piece::Line { from: a, direction }, length);
        }
    }

    /// An arc from angle `start` through `sweep` (negative: clockwise).
    fn arc(&mut self, center: Point, radius: f64, start: f64, sweep: f64) {
        let piece = Piece::Arc {
            center,
            radius,
            start,
            turn: sweep.signum(),
        };
        self.push(piece, radius * sweep.abs());
    }

    /// Split a stretch until integrating it in one step and in two agrees.
    fn smooth(&mut self, curve: &Smooth, from: f64, to: f64, depth: u32) {
        let mid = 0.5 * (from + to);
        let halves = curve.length(from, mid) + curve.length(mid, to);
        if depth == 0 || (curve.length(from, to) - halves).abs() <= 1e-11 * (self.length + halves) {
            let curve = curve.clone();
            self.push(Piece::Smooth { curve, from, to }, halves);
        } else {
            self.smooth(curve, from, mid, depth - 1);
            self.smooth(curve, mid, to, depth - 1);
        }
    }
}

/// Most times a stretch is halved.
const DEPTH: u32 = 20;

/// The sweep from `start` to `end` counter-clockwise, in (0, 2 pi].
fn sweep(start: f64, end: f64) -> f64 {
    let s = end - start;
    (if s < 0.0 { s + TAU } else { s }).min(TAU)
}

impl Along {
    /// The curve a shape draws. Lines, polylines and splines run from their
    /// first point to their last; circles, arcs and ellipses run
    /// counter-clockwise, a circle from its rightmost point.
    pub fn of(shape: &Shape) -> Result<Along, String> {
        let mut b = Builder::default();
        let closed = match shape {
            Shape::Line(l) => {
                b.line(l.p0, l.p1);
                false
            }
            Shape::Circle(c) => {
                b.arc(c.center, c.radius, 0.0, TAU);
                true
            }
            Shape::Arc {
                center,
                radius,
                start_angle,
                end_angle,
            } => {
                let sweep = sweep(*start_angle, *end_angle);
                b.arc(*center, *radius, *start_angle, sweep);
                sweep >= TAU - 1e-12
            }
            Shape::Polyline { points, closed } => {
                for w in points.windows(2) {
                    b.line(w[0], w[1]);
                }
                if let (true, Some(first), Some(last)) = (*closed, points.first(), points.last()) {
                    b.line(*last, *first);
                }
                *closed
            }
            Shape::LwPolyline { vertices, closed } => {
                let n = vertices.len();
                let count = if *closed { n } else { n.saturating_sub(1) };
                for i in 0..count {
                    let (from, to) = (&vertices[i], &vertices[(i + 1) % n]);
                    match bulge_arc(from.point, to.point, from.bulge) {
                        Some((c, r, a0, a1)) => {
                            let (start, turn) = if from.bulge > 0.0 {
                                (a0, 1.0)
                            } else {
                                (a1, -1.0)
                            };
                            b.arc(c, r, start, turn * 4.0 * from.bulge.abs().atan());
                        }
                        None => b.line(from.point, to.point),
                    }
                }
                *closed
            }
            Shape::Ellipse {
                center,
                major_axis,
                minor_ratio,
                start_param,
                end_param,
            } => {
                let a = Vec2::new(major_axis.0, major_axis.1);
                let curve = Smooth::Ellipse {
                    center: *center,
                    a,
                    b: Vec2::new(-a.y, a.x) * *minor_ratio,
                };
                let sweep = sweep(*start_param, *end_param);
                let quarters = (sweep / (0.5 * PI)).ceil().max(1.0) as u32;
                for i in 0..quarters {
                    let at = |i: u32| start_param + sweep * i as f64 / quarters as f64;
                    b.smooth(&curve, at(i), at(i + 1), DEPTH);
                }
                sweep >= TAU - 1e-12
            }
            Shape::Spline {
                degree,
                knots,
                control_points,
                closed,
            } => {
                let spline = Spline::new(*degree, knots, control_points)?;
                let (degree, n) = (spline.degree, control_points.len());
                let curve = Smooth::Spline(std::sync::Arc::new(spline));
                // Between knots the curve is one polynomial.
                for w in knots[degree..=n].windows(2) {
                    if w[1] > w[0] {
                        b.smooth(&curve, w[0], w[1], DEPTH);
                    }
                }
                *closed
            }
            Shape::CurvePath { path, closed } => {
                let moves = |e: &&kurbo::PathEl| matches!(e, kurbo::PathEl::MoveTo(_));
                if path.elements().iter().filter(moves).count() > 1 {
                    return Err("it is made of several separate curves".into());
                }
                let mut end = None;
                for seg in path.segments() {
                    match seg {
                        PathSeg::Line(l) => b.line(l.p0, l.p1),
                        PathSeg::Quad(q) => b.smooth(&Smooth::Cubic(q.raise()), 0.0, 1.0, DEPTH),
                        PathSeg::Cubic(c) => b.smooth(&Smooth::Cubic(c), 0.0, 1.0, DEPTH),
                    }
                    end = Some(seg.end());
                }
                if let (true, Some(a), Some(z)) = (*closed, path.segments().next(), end) {
                    b.line(z, a.start());
                }
                *closed
            }
            Shape::SolidFill { .. }
            | Shape::BlockInsert { .. }
            | Shape::Text { .. }
            | Shape::MText { .. } => return Err("it is not a curve".into()),
        };
        if !(b.length.is_finite() && b.length > 0.0) {
            return Err("it has no length".into());
        }
        Ok(Along {
            pieces: b.pieces,
            closed,
        })
    }

    pub fn length(&self) -> f64 {
        self.pieces.last().map_or(0.0, |p| p.1)
    }

    /// The point `distance` along the curve and the unit direction it runs
    /// in there. At a corner the direction is that of the piece after it. A
    /// distance past either end goes on around a closed curve and stops at
    /// the end of an open one.
    pub fn at(&self, distance: f64) -> (Point, Vec2) {
        let length = self.length();
        let s = if self.closed && !(0.0..=length).contains(&distance) {
            distance.rem_euclid(length)
        } else {
            distance.clamp(0.0, length)
        };
        let i = self
            .pieces
            .partition_point(|p| p.1 <= s)
            .min(self.pieces.len() - 1);
        let before = if i == 0 { 0.0 } else { self.pieces[i - 1].1 };
        let (piece, end) = &self.pieces[i];
        piece.at(s - before, end - before)
    }
}

impl Piece {
    /// The point and direction `s` into this piece of length `length`.
    fn at(&self, s: f64, length: f64) -> (Point, Vec2) {
        match self {
            Piece::Line { from, direction } => (*from + *direction * s, *direction),
            Piece::Arc {
                center,
                radius,
                start,
                turn,
            } => {
                let (sin, cos) = (start + turn * s / radius).sin_cos();
                (
                    *center + Vec2::new(cos, sin) * *radius,
                    Vec2::new(-sin, cos) * *turn,
                )
            }
            Piece::Smooth { curve, from, to } => {
                // Newton's method on the length, kept inside the piece.
                let (mut lo, mut hi) = (*from, *to);
                let mut t = from + (to - from) * (s / length);
                for _ in 0..40 {
                    let error = curve.length(*from, t) - s;
                    if error.abs() <= 1e-12 * length {
                        break;
                    }
                    if error > 0.0 {
                        hi = t;
                    } else {
                        lo = t;
                    }
                    let next = t - error / curve.slope(t).hypot();
                    t = if next > lo && next < hi {
                        next
                    } else {
                        0.5 * (lo + hi)
                    };
                }
                let slope = curve.slope(t);
                let speed = slope.hypot();
                let direction = if speed > 0.0 {
                    slope / speed
                } else {
                    // A cusp: the way it goes on average.
                    let chord = curve.point(*to) - curve.point(*from);
                    chord / chord.hypot().max(f64::MIN_POSITIVE)
                };
                (curve.point(t), direction)
            }
        }
    }
}

impl Spline {
    fn new(degree: i32, knots: &[f64], points: &[Point]) -> Result<Spline, String> {
        let p = usize::try_from(degree).unwrap_or(0);
        if p == 0 || points.len() <= p || knots.len() != points.len() + p + 1 {
            return Err("its knots and control points do not fit together".into());
        }
        let slopes = points
            .windows(2)
            .enumerate()
            .map(|(i, w)| {
                let span = knots[i + p + 1] - knots[i + 1];
                let k = if span > 0.0 { p as f64 / span } else { 0.0 };
                ((w[1] - w[0]) * k).to_point()
            })
            .collect();
        Ok(Spline {
            degree: p,
            knots: knots.to_vec(),
            points: points.to_vec(),
            slopes,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::LwVertex;
    use kurbo::{BezPath, Circle, Line};
    use std::f64::consts::FRAC_PI_2;

    fn close(got: (Point, Vec2), point: (f64, f64), direction: (f64, f64), tol: f64) {
        let (p, d) = got;
        assert!(
            (p - Point::from(point)).hypot() < tol && (d - Vec2::from(direction)).hypot() < tol,
            "got {p:?} {d:?}, want {point:?} {direction:?}"
        );
    }

    #[test]
    fn a_line() {
        let a = Along::of(&Shape::Line(Line::new((1.0, 2.0), (4.0, 6.0)))).unwrap();
        assert_eq!((a.length(), a.closed), (5.0, false));
        close(a.at(2.5), (2.5, 4.0), (0.6, 0.8), 1e-15);
        // Past the ends of an open curve: the ends.
        close(a.at(-1.0), (1.0, 2.0), (0.6, 0.8), 1e-15);
        close(a.at(9.0), (4.0, 6.0), (0.6, 0.8), 1e-15);
    }

    #[test]
    fn circles_and_arcs() {
        let (r, l) = (3.0, TAU * 3.0);
        let a = Along::of(&Shape::Circle(Circle::new((1.0, 1.0), r))).unwrap();
        assert!((a.length() - l).abs() < 1e-14 && a.closed);
        for k in -2..6 {
            let t = k as f64 * 0.7;
            let want = (1.0 + r * t.cos(), 1.0 + r * t.sin());
            close(a.at(r * t), want, (-t.sin(), t.cos()), 1e-13);
        }
        // Across the start: from 270 to 45 degrees.
        let arc = Shape::Arc {
            center: Point::ORIGIN,
            radius: 2.0,
            start_angle: 1.5 * PI,
            end_angle: 0.25 * PI,
        };
        let a = Along::of(&arc).unwrap();
        assert!((a.length() - 1.5 * PI).abs() < 1e-14 && !a.closed);
        close(a.at(PI), (2.0, 0.0), (0.0, 1.0), 1e-14);
    }

    #[test]
    fn a_polyline_with_corners_and_bulges() {
        let v = |x: f64, y: f64, bulge: f64| LwVertex {
            point: Point::new(x, y),
            bulge,
        };
        // East 10, a left half circle of radius 5, west 10, a right quarter
        // circle of radius 4.
        let quarter = -(PI / 8.0).tan();
        let shape = Shape::LwPolyline {
            vertices: vec![
                v(0.0, 0.0, 0.0),
                v(10.0, 0.0, 1.0),
                v(10.0, 10.0, 0.0),
                v(0.0, 10.0, quarter),
                v(-4.0, 14.0, 0.0),
            ],
            closed: false,
        };
        let a = Along::of(&shape).unwrap();
        assert!((a.length() - (20.0 + 5.0 * PI + 2.0 * PI)).abs() < 1e-12);
        close(a.at(4.0), (4.0, 0.0), (1.0, 0.0), 1e-12);
        close(a.at(10.0 + 2.5 * PI), (15.0, 5.0), (0.0, 1.0), 1e-12);
        close(a.at(15.0 + 5.0 * PI), (5.0, 10.0), (-1.0, 0.0), 1e-12);
        let half = 0.5 * FRAC_PI_2;
        close(
            a.at(20.0 + 5.0 * PI + 4.0 * half),
            (-4.0 * half.sin(), 14.0 - 4.0 * half.cos()),
            (-half.cos(), half.sin()),
            1e-12,
        );

        // A closed square: the corner belongs to the side after it, and the
        // length runs on around it.
        let square = Shape::Polyline {
            points: [(0.0, 0.0), (2.0, 0.0), (2.0, 2.0), (0.0, 2.0)]
                .map(Point::from)
                .to_vec(),
            closed: true,
        };
        let a = Along::of(&square).unwrap();
        assert_eq!((a.length(), a.closed), (8.0, true));
        close(a.at(2.0), (2.0, 0.0), (0.0, 1.0), 1e-15);
        close(a.at(7.0), (0.0, 1.0), (0.0, -1.0), 1e-15);
        close(a.at(8.5), (0.5, 0.0), (1.0, 0.0), 1e-15);
        close(a.at(-0.5), (0.0, 0.5), (0.0, -1.0), 1e-15);
    }

    #[test]
    fn an_ellipse() {
        let ellipse = |ratio: f64| Shape::Ellipse {
            center: Point::new(5.0, 0.0),
            major_axis: (0.0, 4.0),
            minor_ratio: ratio,
            start_param: 0.0,
            end_param: TAU,
        };
        // A circle written as an ellipse.
        let a = Along::of(&ellipse(1.0)).unwrap();
        assert!((a.length() - 8.0 * PI).abs() < 1e-9 && a.closed);
        close(a.at(2.0 * PI), (1.0, 0.0), (0.0, -1.0), 1e-9);
        // Half axes 4 and 1: 4 a E(m), m = 1 - 1/16; E from tables.
        let a = Along::of(&ellipse(0.25)).unwrap();
        assert!(
            (a.length() - 17.156_843_550_313_66).abs() < 1e-9,
            "{}",
            a.length()
        );
        // By symmetry a quarter of the length is the end of the minor axis.
        close(a.at(a.length() / 4.0), (4.0, 0.0), (0.0, -1.0), 1e-8);
    }

    #[test]
    fn a_parabola_as_spline_and_as_path() {
        // y = x^2 from 0 to 1: length sqrt(5)/2 + asinh(2)/4.
        let want = 5f64.sqrt() / 2.0 + 2f64.asinh() / 4.0;
        let controls = [(0.0, 0.0), (0.5, 0.0), (1.0, 1.0)].map(Point::from);
        let spline = Shape::Spline {
            degree: 2,
            knots: vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
            control_points: controls.to_vec(),
            closed: false,
        };
        let mut path = BezPath::new();
        path.move_to(controls[0]);
        path.quad_to(controls[1], controls[2]);
        let path = Shape::CurvePath {
            path,
            closed: false,
        };
        for shape in [spline, path] {
            let a = Along::of(&shape).unwrap();
            assert!((a.length() - want).abs() < 1e-10, "{}", a.length());
            // Length to x: x sqrt(1 + 4x^2) / 2 + asinh(2x) / 4.
            let x = 0.3f64;
            let n = (1.0 + 4.0 * x * x).sqrt();
            let s = x * n / 2.0 + (2.0 * x).asinh() / 4.0;
            close(a.at(s), (x, x * x), (1.0 / n, 2.0 * x / n), 1e-9);
            close(a.at(want), (1.0, 1.0), (0.2f64.sqrt(), 0.8f64.sqrt()), 1e-9);
        }
    }

    #[test]
    fn a_spline_through_points_keeps_its_speed() {
        let pts = [(0.0, 0.0), (40.0, 30.0), (90.0, -10.0), (160.0, 20.0)].map(Point::from);
        let (degree, knots, control_points) = crate::spline::interpolate(&pts, 3).unwrap();
        let a = Along::of(&Shape::Spline {
            degree: degree as i32,
            knots,
            control_points,
            closed: false,
        })
        .unwrap();
        // Steps of equal length are 0.01 apart along the curve: the chord is
        // shorter by less than s^3 k^2 / 24.
        let n = (a.length() / 0.01) as usize;
        for i in 0..n {
            let (p, d) = a.at(i as f64 * 0.01);
            let (q, _) = a.at((i + 1) as f64 * 0.01);
            assert!(((q - p).hypot() - 0.01).abs() < 1e-7);
            assert!((d.hypot() - 1.0).abs() < 1e-12);
        }
    }

    #[test]
    fn what_has_no_length_is_refused() {
        let dot = Shape::Line(Line::new((1.0, 1.0), (1.0, 1.0)));
        assert!(Along::of(&dot).unwrap_err().contains("no length"));
        let text = Shape::Text {
            text: "a".into(),
            position: Point::ORIGIN,
            height: 1.0,
            rotation: 0.0,
        };
        assert!(Along::of(&text).unwrap_err().contains("not a curve"));
    }
}
