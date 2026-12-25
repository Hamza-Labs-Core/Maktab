//! How a page that is wider than a phone is shown on it.
//!
//! A document opens fitted: whole lines are in view. Two fingers make it larger, and there is
//! a way back. Nothing here changes the document. Lengths of the page are document pixels,
//! lengths of the view are CSS pixels.

/// Letters are read well from here on. Before they are drawn smaller than this, the margins
/// of the page go out of view.
const READS: f64 = 0.75;

/// Room beside the text once the margins are out of view.
const PAD: f64 = 8.0;

/// The largest a page gets.
const MOST: f64 = 3.0;

/// Most pixels the engine draws for a page of a phone: as many as it keeps for the next time.
/// More would be drawn anew at every step of scrolling, and far more not at all. The edges of
/// a page that is no whole number of pixels are taken off.
const PAGE_PIXELS: f64 = 32.0 * 1024.0 * 1024.0 / 4.0 * 0.998;

/// How many pixels a page is drawn with at most for each of its own, along one side. What is
/// shown larger is stretched. No side gets longer than the engine takes either.
pub fn most_scale(across: [u32; 4]) -> f64 {
    let pixels = f64::from(across[3].max(1));
    (PAGE_PIXELS / pixels).sqrt().min(3.8)
}

/// The part of the page that is in view across, and how large it is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Fit {
    /// CSS pixels for each pixel of the document.
    pub zoom: f64,
    /// What of the page is at the left edge of the view.
    pub left: f64,
    /// Someone made it larger, or the caret took it aside.
    pub moved: bool,
    /// Zoom and left edge of the fitted page.
    home: (f64, f64),
    /// Where the text starts and ends.
    text: [f64; 2],
    page: f64,
    width: f64,
}

// None of the numbers is ever NaN: they come from whole numbers and from places on the screen.
impl Eq for Fit {}

impl Default for Fit {
    /// The page has room, as on a computer.
    fn default() -> Self {
        Self {
            zoom: 1.0,
            left: 0.0,
            moved: false,
            home: (1.0, 0.0),
            text: [0.0; 2],
            page: 0.0,
            width: 0.0,
        }
    }
}

impl Fit {
    /// The fitted page. `across` is the width of the page, and where its text starts and ends.
    pub fn new(across: [u32; 4], width: f64) -> Self {
        let [page, start, end, _] = across.map(f64::from);
        if width <= 0.0 || page <= width {
            return Self::default();
        }
        let whole = width / page;
        let text = (width - 2.0 * PAD) / (end - start).max(1.0);
        let zoom = READS.clamp(whole, text.max(whole));
        let mut fit = Self {
            zoom,
            text: [start, end],
            page,
            width,
            ..Self::default()
        };
        fit = fit.at((start + end - width / zoom) / 2.0);
        fit.home = (zoom, fit.left);
        fit
    }

    /// The page is wider than its view.
    pub fn is_narrow(self) -> bool {
        self.page > 0.0
    }

    /// The same page in a view of another width, as after a phone was turned. What was fitted
    /// stays fitted.
    pub fn refit(self, across: [u32; 4], width: f64) -> Self {
        let new = Self::new(across, width);
        let same = new.text == self.text && new.home == self.home;
        if same && (new.page, new.width) == (self.page, self.width) {
            return self;
        }
        if !self.moved || self.zoom <= new.zoom || !new.is_narrow() {
            return new;
        }
        Self {
            zoom: self.zoom,
            moved: true,
            ..new
        }
        .at(self.left)
    }

    fn at(self, left: f64) -> Self {
        let most = (self.page - self.width / self.zoom).max(0.0);
        Self {
            left: left.clamp(0.0, most),
            ..self
        }
    }

    pub fn fitted(self) -> Self {
        Self {
            zoom: self.home.0,
            left: self.home.1,
            moved: false,
            ..self
        }
    }

    /// Two fingers went from around `from` to around `to`, `factor` times as far apart. The
    /// page stays under them. `top` is the first line of the view, before and after.
    pub fn pinch(self, factor: f64, from: [f64; 2], to: [f64; 2], top: f64) -> (Self, f64) {
        let zoom = (self.zoom * factor).clamp(self.home.0, MOST);
        let top = (top + from[1] / self.zoom - to[1] / zoom).max(0.0);
        if zoom <= self.home.0 * 1.01 {
            return (self.fitted(), top);
        }
        let left = self.left + from[0] / self.zoom - to[0] / zoom;
        let larger = Self {
            zoom,
            moved: true,
            ..self
        };
        (larger.at(left), top)
    }

    /// How large it gets without two fingers: the size of the paper, or more where that is
    /// hardly larger.
    fn next(self) -> f64 {
        (self.home.0 * 1.5).max(1.0)
    }

    /// Larger without two fingers, around the caret that is `at` this place of the view.
    pub fn larger(self, at: [f64; 2], top: f64) -> (Self, f64) {
        self.pinch(self.next() / self.zoom, at, at, top)
    }

    /// The same without a caret: the side of the page is in view where its lines begin.
    ///
    /// `lines` is where those of the text in view start and end. The text of a narrower page
    /// can start elsewhere than that of the widest. A title in the middle, or a line set in a
    /// little, does not take the view away from where the others start.
    pub fn larger_aside(self, rtl: bool, lines: Option<[f64; 2]>) -> Self {
        let zoom = self.next();
        let room = self.width / zoom;
        let (side, inward) = if rtl {
            (self.text[1], -1.0)
        } else {
            (self.text[0], 1.0)
        };
        let far = |x: f64| (x - side) * inward;
        let other = |lines: &[f64; 2]| {
            let [start, end] = lines.map(far);
            start < 0.0 || start > room / 4.0 && end > room - PAD / zoom
        };
        let start = lines.filter(other).map_or(side, |lines| lines[0]);
        let edge = start - inward * PAD / zoom;
        let left = if rtl { edge - room } else { edge };
        let larger = Self {
            zoom,
            moved: true,
            ..self
        };
        larger.at(left)
    }

    /// Move across by pixels of the document. The fitted page stays where it is.
    pub fn pan(self, by: f64) -> Self {
        if self.moved {
            self.at(self.left + by)
        } else {
            self
        }
    }

    /// The part of the page in view.
    pub fn seen(self) -> [f64; 2] {
        [self.left, self.left + self.width / self.zoom]
    }

    /// Bring what is at `x` into view, if it is not.
    pub fn show(self, x: f64) -> Self {
        let [left, right] = self.seen();
        let room = PAD / 2.0 / self.zoom;
        let by = (x + room - right).max(0.0) + (x - room - left).min(0.0);
        let shown = self.at(left + by);
        Self {
            moved: self.moved || shown.left != left,
            ..shown
        }
    }
}
