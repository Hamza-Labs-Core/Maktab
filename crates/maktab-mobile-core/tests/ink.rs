//! Fitted curves stay on the samples, joined end to end, however the samples arrive.

use maktab_mobile::ink::{InkCurve, InkFitter, InkSample, MAX_SAMPLES};
use maktab_mobile::MobileError;

const TOLERANCE: f32 = 0.5;

fn sample(x: f32, y: f32, at: u64) -> InkSample {
    InkSample {
        x,
        y,
        pressure: 0.5,
        tilt: 0.0,
        timestamp_ms: at,
    }
}

/// A line of handwriting: loops, dots and a sharp corner.
fn handwriting() -> Vec<InkSample> {
    let mut samples: Vec<InkSample> = (0..400u16)
        .map(|step| {
            let t = f32::from(step) / 20.0;
            let x = 100.0 + 12.0 * t + 9.0 * (t * 2.3).cos();
            let y = 200.0 + 14.0 * (t * 2.1).sin();
            sample(x, y, u64::from(step) * 4)
        })
        .collect();
    let last = samples[samples.len() - 1];
    for step in 1..=30u16 {
        let along = f32::from(step) * 2.0;
        samples.push(sample(
            last.x - along,
            last.y + 40.0 + along,
            1_600 + u64::from(step),
        ));
    }
    samples
}

fn point(curve: &InkCurve, t: f32) -> (f32, f32) {
    let s = 1.0 - t;
    let mix =
        |a, b, c, d| s * s * s * a + 3.0 * s * s * t * b + 3.0 * s * t * t * c + t * t * t * d;
    (
        mix(curve.x0, curve.x1, curve.x2, curve.x3),
        mix(curve.y0, curve.y1, curve.y2, curve.y3),
    )
}

fn distance(curves: &[InkCurve], at: &InkSample) -> f32 {
    curves
        .iter()
        .flat_map(|curve| (0..=100u8).map(|step| point(curve, f32::from(step) / 100.0)))
        .map(|(x, y)| ((x - at.x).powi(2) + (y - at.y).powi(2)).sqrt())
        .fold(f32::MAX, f32::min)
}

#[test]
fn curves_follow_the_pen_and_join() {
    let samples = handwriting();
    let fitter = InkFitter::new(TOLERANCE, 2.0, 0).unwrap();
    fitter.append(samples.clone()).unwrap();
    let stroke = fitter.finish().unwrap();
    assert!(stroke.curves.len() * 4 < samples.len(), "nothing was saved");
    for pair in stroke.curves.windows(2) {
        assert_eq!((pair[0].x3, pair[0].y3), (pair[1].x0, pair[1].y0));
        assert_eq!(pair[0].width_end, pair[1].width_start);
    }
    for at in &samples {
        let away = distance(&stroke.curves, at);
        assert!(away < TOLERANCE * 2.5, "{away} at {},{}", at.x, at.y);
    }
    let (first, last) = (samples[0], samples[samples.len() - 1]);
    let end = stroke.curves[stroke.curves.len() - 1];
    assert_eq!(
        (stroke.curves[0].x0, stroke.curves[0].y0),
        (first.x, first.y)
    );
    assert_eq!((end.x3, end.y3), (last.x, last.y));
}

#[test]
fn the_result_does_not_depend_on_how_samples_are_grouped() {
    let samples = handwriting();
    let whole = InkFitter::new(TOLERANCE, 2.0, 0).unwrap();
    whole.append(samples.clone()).unwrap();
    let whole = whole.finish().unwrap();
    for group in [1, 3, 17] {
        let fitter = InkFitter::new(TOLERANCE, 2.0, 0).unwrap();
        let mut shown = Vec::new();
        for part in samples.chunks(group) {
            let update = fitter.append(part.to_vec()).unwrap();
            shown.extend(update.settled);
            let open = update.open.unwrap();
            let newest = part[part.len() - 1];
            // What is on the screen ends under the pen.
            assert!((open.x3 - newest.x).hypot(open.y3 - newest.y) < 0.1);
        }
        let stroke = fitter.finish().unwrap();
        assert_eq!(stroke, whole);
        assert_eq!(shown[..], stroke.curves[..shown.len()]);
    }
}

#[test]
fn a_tap_is_a_dot_and_pressure_and_tilt_are_width() {
    let width = |pressure, tilt| {
        let fitter = InkFitter::new(TOLERANCE, 2.0, 0).unwrap();
        let mut tap = sample(5.0, 6.0, 1);
        tap.pressure = pressure;
        tap.tilt = tilt;
        // A pen at rest sends the same place again and again.
        fitter.append(vec![tap; 5]).unwrap();
        let stroke = fitter.finish().unwrap();
        assert_eq!(stroke.curves.len(), 1);
        let dot = stroke.curves[0];
        assert_eq!((dot.x0, dot.y0, dot.x3, dot.y3), (5.0, 6.0, 5.0, 6.0));
        dot.width_start
    };
    assert!(width(0.0, 0.0) > 0.0);
    assert!(width(0.2, 0.0) < width(0.9, 0.0));
    assert!(width(0.5, 0.0) < width(0.5, 1.2));
}

#[test]
fn a_bad_event_is_refused_whole() {
    let fitter = InkFitter::new(TOLERANCE, 2.0, 0).unwrap();
    fitter.append(vec![sample(1.0, 1.0, 10)]).unwrap();
    for bad in [
        sample(f32::NAN, 1.0, 11),
        sample(1.0, f32::INFINITY, 11),
        sample(1.0, 1.0, 9),
    ] {
        let refused = fitter.append(vec![sample(50.0, 50.0, 10), bad]);
        assert_eq!(refused.unwrap_err(), MobileError::Unsupported);
    }
    let too_many = vec![sample(1.0, 1.0, 10); MAX_SAMPLES];
    assert_eq!(
        fitter.append(too_many).unwrap_err(),
        MobileError::BudgetExceeded
    );
    let stroke = fitter.finish().unwrap();
    assert_eq!((stroke.curves[0].x3, stroke.curves[0].y3), (1.0, 1.0));
    assert_eq!(fitter.finish().unwrap_err(), MobileError::Stale);
    assert!(InkFitter::new(0.0, 2.0, 0).is_err());
    assert!(InkFitter::new(0.5, f32::NAN, 0).is_err());
    let empty = InkFitter::new(0.5, 1.0, 0).unwrap();
    assert_eq!(empty.finish().unwrap_err(), MobileError::Unsupported);
}
