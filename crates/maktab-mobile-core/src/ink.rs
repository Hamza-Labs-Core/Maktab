//! Pencil, stylus and finger strokes as cubic Bézier curves.
//!
//! The fitter takes samples as they arrive and never goes back over the whole stroke: a curve
//! that still fits grows, and one that no longer fits is closed at the last point it reached.
//! Predicted points never come here. The host draws them in a layer of their own.

use crate::error::{guard, lock, MobileError};
use std::sync::Mutex;

/// Most samples of one stroke.
pub const MAX_SAMPLES: usize = 16_384;
/// Most points one curve is fitted to, so that one more point always costs the same.
const MAX_SEGMENT_POINTS: usize = 64;
/// Rounds of finding better parameters before a curve is given up.
const REFINEMENTS: usize = 4;
/// A corner is kept as a corner when a smooth joint would be this much worse than allowed.
const SMOOTH_TOLERANCE: f64 = 2.0;
/// Largest coordinate of any surface.
const MAX_COORDINATE: f32 = 1.0e7;

/// One real input sample, in units of the surface with its page rotation applied.
#[derive(Clone, Copy, Debug, PartialEq, uniffi::Record)]
pub struct InkSample {
    pub x: f32,
    pub y: f32,
    /// 0 to 1. A finger or a mouse reports 0.5.
    pub pressure: f32,
    /// Radians between the pen and the line that stands on the paper: 0 is upright.
    pub tilt: f32,
    /// Clock of the input event, which never runs backwards.
    pub timestamp_ms: u64,
}

/// A cubic curve with the width of the line at both ends.
#[derive(Clone, Copy, Debug, PartialEq, uniffi::Record)]
pub struct InkCurve {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
    pub x2: f32,
    pub y2: f32,
    pub x3: f32,
    pub y3: f32,
    pub width_start: f32,
    pub width_end: f32,
}

/// What a frame has to draw: curves that will not change any more, and the one still open.
#[derive(Clone, Debug, Default, PartialEq, uniffi::Record)]
pub struct InkUpdate {
    /// Closed since the last update.
    pub settled: Vec<InkCurve>,
    /// Replaces the open curve of the last update.
    pub open: Option<InkCurve>,
}

/// A finished stroke.
#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct InkStroke {
    pub curves: Vec<InkCurve>,
    /// 0xRRGGBB.
    pub color: u32,
}

impl InkStroke {
    /// Refuse a stroke that no fitter could have made.
    pub(crate) fn check(&self) -> Result<(), MobileError> {
        if self.curves.is_empty() || self.color > 0xff_ffff {
            return Err(MobileError::Unsupported);
        }
        if self.curves.len() > MAX_SAMPLES {
            return Err(MobileError::BudgetExceeded);
        }
        let sound = self.curves.iter().all(|curve| {
            [
                curve.x0, curve.y0, curve.x1, curve.y1, curve.x2, curve.y2, curve.x3, curve.y3,
            ]
            .iter()
            .all(|value| value.is_finite() && value.abs() <= MAX_COORDINATE)
                && [curve.width_start, curve.width_end]
                    .iter()
                    .all(|width| width.is_finite() && *width > 0.0 && *width <= 1000.0)
        });
        if sound {
            Ok(())
        } else {
            Err(MobileError::Unsupported)
        }
    }
}

type Point = [f64; 2];

fn sub(a: Point, b: Point) -> Point {
    [a[0] - b[0], a[1] - b[1]]
}

fn dot(a: Point, b: Point) -> f64 {
    a[0] * b[0] + a[1] * b[1]
}

fn along(from: Point, direction: Point, length: f64) -> Point {
    [
        from[0] + direction[0] * length,
        from[1] + direction[1] * length,
    ]
}

fn unit(vector: Point) -> Option<Point> {
    let length = dot(vector, vector).sqrt();
    (length > 1.0e-9).then(|| [vector[0] / length, vector[1] / length])
}

/// The point of a curve at `t`.
fn at(curve: &[Point; 4], t: f64) -> Point {
    let s = 1.0 - t;
    let weights = [s * s * s, 3.0 * s * s * t, 3.0 * s * t * t, t * t * t];
    let axis = |axis: usize| {
        curve
            .iter()
            .zip(weights)
            .map(|(point, weight)| point[axis] * weight)
            .sum()
    };
    [axis(0), axis(1)]
}

/// Fit one curve to `points` with these directions at its ends. Returns it with the largest
/// squared distance to a point. After P. J. Schneider, Graphics Gems, 1990.
fn fit(points: &[Point], first: Point, last: Point) -> ([Point; 4], f64) {
    let start = points[0];
    let end = points[points.len() - 1];
    let chord = dot(sub(end, start), sub(end, start)).sqrt();
    if points.len() == 2 {
        let third = chord / 3.0;
        let curve = [
            start,
            along(start, first, third),
            along(end, last, third),
            end,
        ];
        return (curve, 0.0);
    }
    let mut parameters = Vec::with_capacity(points.len());
    let mut length = 0.0;
    parameters.push(0.0);
    for pair in points.windows(2) {
        let step = sub(pair[1], pair[0]);
        length += dot(step, step).sqrt();
        parameters.push(length);
    }
    for parameter in &mut parameters {
        *parameter /= length;
    }
    let mut best: Option<([Point; 4], f64)> = None;
    for _ in 0..REFINEMENTS {
        let curve = solve(points, &parameters, first, last, chord);
        let error = points
            .iter()
            .zip(&parameters)
            .map(|(point, t)| {
                let away = sub(at(&curve, *t), *point);
                dot(away, away)
            })
            .fold(0.0, f64::max);
        if best.as_ref().is_none_or(|(_, least)| error < *least) {
            best = Some((curve, error));
        }
        for (point, t) in points.iter().zip(&mut parameters) {
            *t = nearer(&curve, *point, *t);
        }
    }
    best.unwrap_or(([start, start, end, end], f64::MAX))
}

/// The lengths of both handles by least squares.
fn solve(
    points: &[Point],
    parameters: &[f64],
    first: Point,
    last: Point,
    chord: f64,
) -> [Point; 4] {
    let start = points[0];
    let end = points[points.len() - 1];
    let mut c = [[0.0f64; 2]; 2];
    let mut x = [0.0f64; 2];
    for (point, t) in points.iter().zip(parameters) {
        let s = 1.0 - t;
        let (b1, b2) = (3.0 * s * s * t, 3.0 * s * t * t);
        let a = [[first[0] * b1, first[1] * b1], [last[0] * b2, last[1] * b2]];
        c[0][0] += dot(a[0], a[0]);
        c[0][1] += dot(a[0], a[1]);
        c[1][1] += dot(a[1], a[1]);
        let rest = sub(*point, at(&[start, start, end, end], *t));
        x[0] += dot(a[0], rest);
        x[1] += dot(a[1], rest);
    }
    c[1][0] = c[0][1];
    let determinant = c[0][0] * c[1][1] - c[1][0] * c[0][1];
    let third = chord / 3.0;
    let (mut left, mut right) = (third, third);
    if determinant.abs() > 1.0e-12 {
        let one = (x[0] * c[1][1] - x[1] * c[0][1]) / determinant;
        let two = (c[0][0] * x[1] - c[1][0] * x[0]) / determinant;
        // Handles that point backwards or far away make loops between two samples.
        let sane = |handle: f64| handle > chord * 1.0e-6 && handle < chord * 4.0;
        if sane(one) && sane(two) {
            (left, right) = (one, two);
        }
    }
    [
        start,
        along(start, first, left),
        along(end, last, right),
        end,
    ]
}

/// One Newton step to the parameter where the curve is closest to `point`.
fn nearer(curve: &[Point; 4], point: Point, t: f64) -> f64 {
    let s = 1.0 - t;
    let hop = |a: usize| sub(curve[a + 1], curve[a]);
    let (h0, h1, h2) = (hop(0), hop(1), hop(2));
    let first = |axis: usize| 3.0 * (s * s * h0[axis] + 2.0 * s * t * h1[axis] + t * t * h2[axis]);
    let second = |axis: usize| 6.0 * (s * (h1[axis] - h0[axis]) + t * (h2[axis] - h1[axis]));
    let away = sub(at(curve, t), point);
    let d1 = [first(0), first(1)];
    let d2 = [second(0), second(1)];
    let below = dot(d1, d1) + dot(away, d2);
    if below.abs() < 1.0e-12 {
        return t;
    }
    (t - dot(away, d1) / below).clamp(0.0, 1.0)
}

#[derive(Debug, Default)]
struct Stroke {
    /// Points of the open curve. The first one is the end of the curve before.
    points: Vec<Point>,
    widths: Vec<f64>,
    /// Direction the open curve must start in.
    entry: Option<Point>,
    /// The best open curve so far, for all points but a newest one that broke it.
    settled: Vec<InkCurve>,
    /// Curves the host has already seen.
    shown: usize,
    samples: usize,
    last_time: u64,
    finished: bool,
}

/// Turns the samples of one stroke into curves while it is drawn.
#[derive(Debug, uniffi::Object)]
pub struct InkFitter {
    /// Largest distance between a sample and its curve, squared.
    tolerance: f64,
    width: f64,
    color: u32,
    stroke: Mutex<Stroke>,
}

#[uniffi::export]
impl InkFitter {
    /// `tolerance` and `width` in units of the surface, `color` as 0xRRGGBB.
    #[uniffi::constructor]
    pub fn new(
        tolerance: f32,
        width: f32,
        color: u32,
    ) -> Result<std::sync::Arc<Self>, MobileError> {
        let sound = |value: f32| value.is_finite() && value > 0.0 && value <= 100.0;
        if !sound(tolerance) || !sound(width) || color > 0xff_ffff {
            return Err(MobileError::Unsupported);
        }
        Ok(std::sync::Arc::new(Self {
            tolerance: f64::from(tolerance) * f64::from(tolerance),
            width: f64::from(width),
            color,
            stroke: Mutex::default(),
        }))
    }

    /// Add the samples of one input event, the historical ones first.
    pub fn append(&self, samples: Vec<InkSample>) -> Result<InkUpdate, MobileError> {
        guard("ink.append", || {
            let mut stroke = lock(&self.stroke);
            if stroke.finished {
                return Err(MobileError::Stale);
            }
            if stroke.samples + samples.len() > MAX_SAMPLES {
                return Err(MobileError::BudgetExceeded);
            }
            // Checked before anything is taken, so a refused event leaves the stroke whole.
            let mut time = stroke.last_time;
            for sample in &samples {
                let place = |value: f32| value.is_finite() && value.abs() <= MAX_COORDINATE;
                if !place(sample.x)
                    || !place(sample.y)
                    || !sample.pressure.is_finite()
                    || !sample.tilt.is_finite()
                    || sample.timestamp_ms < time
                {
                    return Err(MobileError::Unsupported);
                }
                time = sample.timestamp_ms;
            }
            for sample in &samples {
                self.add(&mut stroke, sample);
            }
            stroke.samples += samples.len();
            stroke.last_time = time;
            let open = self.open_curve(&stroke);
            let settled = stroke.settled[stroke.shown..].to_vec();
            stroke.shown = stroke.settled.len();
            Ok(InkUpdate { settled, open })
        })
    }

    /// Close the stroke. A tap becomes a dot.
    pub fn finish(&self) -> Result<InkStroke, MobileError> {
        guard("ink.finish", || {
            let mut stroke = lock(&self.stroke);
            if stroke.finished {
                return Err(MobileError::Stale);
            }
            if stroke.samples == 0 {
                return Err(MobileError::Unsupported);
            }
            stroke.finished = true;
            let open = self.open_curve(&stroke);
            let mut curves = std::mem::take(&mut stroke.settled);
            curves.extend(open);
            Ok(InkStroke {
                curves,
                color: self.color,
            })
        })
    }
}

impl InkFitter {
    /// A harder press and a flatter pen make a wider line.
    fn width_of(&self, sample: &InkSample) -> f64 {
        let pressure = f64::from(sample.pressure.clamp(0.0, 1.0));
        let lean = f64::from(sample.tilt.clamp(0.0, std::f32::consts::FRAC_PI_2));
        self.width * (0.4 + 1.2 * pressure) * (1.0 + 0.5 * lean.sin() * lean.sin())
    }

    fn add(&self, stroke: &mut Stroke, sample: &InkSample) {
        let point = [f64::from(sample.x), f64::from(sample.y)];
        let width = self.width_of(sample);
        if let Some(last) = stroke.points.last() {
            let step = sub(point, *last);
            // A pen at rest reports the same place many times. The widest press counts.
            if dot(step, step) < self.tolerance * 0.01 {
                if let Some(old) = stroke.widths.last_mut() {
                    *old = old.max(width);
                }
                return;
            }
        }
        stroke.points.push(point);
        stroke.widths.push(width);
        if stroke.points.len() < 3 {
            return;
        }
        let (_, error) = self.fit_open(stroke);
        if error <= self.tolerance && stroke.points.len() <= MAX_SEGMENT_POINTS {
            return;
        }
        self.settle(stroke);
    }

    fn fit_open(&self, stroke: &Stroke) -> ([Point; 4], f64) {
        let points = &stroke.points;
        let count = points.len();
        let first = stroke
            .entry
            .or_else(|| unit(sub(points[1], points[0])))
            .unwrap_or([1.0, 0.0]);
        let last = unit(sub(points[count - 2], points[count - 1])).unwrap_or([-1.0, 0.0]);
        fit(points, first, last)
    }

    /// Close the open curve one point before the newest, which starts the next one.
    fn settle(&self, stroke: &mut Stroke) {
        let count = stroke.points.len();
        let joint = count - 2;
        let done = &stroke.points[..=joint];
        let first = stroke
            .entry
            .or_else(|| unit(sub(done[1], done[0])))
            .unwrap_or([1.0, 0.0]);
        // The direction through the joint, from the points on both sides of it.
        let through = unit(sub(done[joint - 1], stroke.points[count - 1]));
        let smooth = through
            .map(|direction| (fit(done, first, direction), direction))
            .filter(|((_, error), _)| *error <= self.tolerance * SMOOTH_TOLERANCE);
        let (curve, entry) = match smooth {
            Some(((curve, _), direction)) => (curve, Some([-direction[0], -direction[1]])),
            None => {
                let last = unit(sub(done[joint - 1], done[joint])).unwrap_or([-1.0, 0.0]);
                (fit(done, first, last).0, None)
            }
        };
        let closed = to_curve(&curve, stroke.widths[0], stroke.widths[joint]);
        stroke.settled.push(closed);
        stroke.entry = entry;
        stroke.points.drain(..joint);
        stroke.widths.drain(..joint);
    }

    fn open_curve(&self, stroke: &Stroke) -> Option<InkCurve> {
        let start = *stroke.points.first()?;
        let last = stroke.points.len() - 1;
        if last == 0 {
            // Only for a tap: later on, the first point is the end of the curve before.
            return stroke
                .settled
                .is_empty()
                .then(|| to_curve(&[start; 4], stroke.widths[0], stroke.widths[0]));
        }
        let (curve, _) = self.fit_open(stroke);
        Some(to_curve(&curve, stroke.widths[0], stroke.widths[last]))
    }
}

fn to_curve(curve: &[Point; 4], width_start: f64, width_end: f64) -> InkCurve {
    let [a, b, c, d] = curve.map(|point| [point[0] as f32, point[1] as f32]);
    InkCurve {
        x0: a[0],
        y0: a[1],
        x1: b[0],
        y1: b[1],
        x2: c[0],
        y2: c[1],
        x3: d[0],
        y3: d[1],
        width_start: width_start as f32,
        width_end: width_end as f32,
    }
}

/// Points along the strokes, close enough that straight lines between them look like curves.
pub(crate) fn flatten(curves: &[InkCurve], spacing: f64) -> Vec<Point> {
    let mut points: Vec<Point> = Vec::new();
    for curve in curves {
        let shape = [
            [f64::from(curve.x0), f64::from(curve.y0)],
            [f64::from(curve.x1), f64::from(curve.y1)],
            [f64::from(curve.x2), f64::from(curve.y2)],
            [f64::from(curve.x3), f64::from(curve.y3)],
        ];
        if points.is_empty() {
            points.push(shape[0]);
        }
        let length: f64 = shape
            .windows(2)
            .map(|pair| {
                let step = sub(pair[1], pair[0]);
                dot(step, step).sqrt()
            })
            .sum();
        let steps = (length / spacing).ceil().clamp(1.0, 64.0) as u32;
        for step in 1..=steps {
            points.push(at(&shape, f64::from(step) / f64::from(steps)));
        }
    }
    points
}
