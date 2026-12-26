//! Device pixels in the viewport, PDF user space at the output boundary.
use super::fields::Rect;
#[derive(Clone, Copy)]
pub struct Viewport {
    pub crop: [f64; 4],
    pub rotation: u16,
    pub zoom: f64,
    pub device_scale: f64,
    pub user_unit: f64,
    /// Scroll offset relative to the page origin, in device pixels.
    pub scroll: [f64; 2],
}
impl Viewport {
    fn size(self) -> Option<(f64, f64)> {
        let [l, b, r, t] = self.crop;
        let k = self.zoom * self.device_scale * self.user_unit;
        let (w, h) = ((r - l) * k, (t - b) * k);
        ([self.zoom, self.device_scale, self.user_unit, w, h]
            .iter()
            .all(|v| v.is_finite() && *v > 0.)
            && self.scroll.iter().all(|v| v.is_finite())
            && matches!(self.rotation, 0 | 90 | 180 | 270))
        .then_some((w, h))
    }
    fn transform(self, rect: [f64; 4], inverse: bool) -> Option<[f64; 4]> {
        let (w, h) = self.size()?;
        let [a, b, c, d] = rect;
        if !rect.iter().all(|x| x.is_finite()) || a >= c || b >= d {
            return None;
        }
        let [sx, sy] = self.scroll;
        let mut out = [
            f64::INFINITY,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::NEG_INFINITY,
        ];
        for (x, y) in [(a, b), (a, d), (c, b), (c, d)] {
            let (u, v) = if inverse {
                let (x, y) = (x + sx, y + sy);
                let (i, j) = match self.rotation {
                    90 => (y, h - x),
                    180 => (w - x, h - y),
                    270 => (w - y, x),
                    _ => (x, y),
                };
                (i / w, j / h)
            } else {
                let (i, j) = (x * w, y * h);
                let (x, y) = match self.rotation {
                    90 => (h - j, i),
                    180 => (w - i, h - j),
                    270 => (j, w - i),
                    _ => (i, j),
                };
                (x - sx, y - sy)
            };
            if !u.is_finite() || !v.is_finite() {
                return None;
            }
            out = [out[0].min(u), out[1].min(v), out[2].max(u), out[3].max(v)];
        }
        Some(out)
    }
    pub fn place(self, edges: [f64; 4]) -> Option<Rect> {
        let f = self.transform(edges, true)?;
        if f.iter().any(|x| !(0.0..=1.0).contains(x)) {
            return None;
        }
        let [x, y, r, b] = f.map(|n| (n * 1e6).round() as u32);
        let rect = Rect([x, y, r - x, b - y]);
        self.project(rect)?
            .iter()
            .zip(edges)
            .all(|(a, b)| (a - b).abs() <= 1.)
            .then_some(rect)
    }
    pub fn project(self, rect: Rect) -> Option<[f64; 4]> {
        self.transform(rect.edges()?, false)
    }
    pub fn pdf(self, rect: Rect) -> Option<[f64; 4]> {
        self.size()?;
        let [l, b, r, t] = self.crop;
        let [x, y, u, v] = rect.edges()?;
        Some([
            l + x * (r - l),
            t - v * (t - b),
            l + u * (r - l),
            t - y * (t - b),
        ])
    }
}
#[test]
fn crop_rotation_and_scale() {
    for rotation in [0, 90, 180, 270] {
        for zoom in [0.25, 1., 3.7] {
            let v = Viewport {
                crop: [-20., 30., 480., 1030.],
                rotation,
                zoom,
                device_scale: 2.,
                user_unit: 1.5,
                scroll: [21., 43.],
            };
            let r = Rect([100000, 200000, 300000, 400000]);
            assert_eq!(v.place(v.project(r).unwrap()), Some(r));
            assert_eq!(v.pdf(r), Some([30., 430., 180., 830.]));
            assert!(v.place([f64::NAN, 0., 2., 3.]).is_none());
            assert!(v.place([-999., 0., 2., 3.]).is_none());
        }
    }
}
