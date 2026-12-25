//! Draws only what changed in a picture with every pixel of a 4K or 8K screen.

use maktab_protocol::web::frame::Viewport;
use maktab_protocol::web::scene::{RedrawnArea, MAX_REDRAWN_AREAS};
use rosoom_core::{Box2, Page};
use rosoom_render::{LocalText, Parts};

/// Thin lines are moved to whole pixels, and the edges of others reach into the next one.
const ASIDE: f64 = 3.0;
/// The areas are made of squares of one of these sizes: small ones have less in them that did
/// not change, and large ones are fewer.
const SQUARES: [u32; 4] = [64, 128, 256, 512];
/// The frame is at least so wide, if there is enough to put in it.
const ROOM: u32 = 2048;

/// Left, top, width and height in a picture.
pub type Area = [u32; 4];

/// The areas of the picture `view` that hold `places` of its page. None of them has a pixel of
/// another one, and places far from each other are not in one. `None`: they are too many, or
/// have more than `most` pixels together.
pub fn areas(places: &[Box2], view: Viewport, scale: f32, most: u32) -> Option<Vec<Area>> {
    let scale = f64::from(scale);
    let side = |at: f32, len: f32, from: i32, size: u32| {
        let start = f64::from(at) * scale - f64::from(from);
        let end = start + f64::from(len) * scale;
        let inside = |at: f64| at.clamp(0.0, f64::from(size)) as u32;
        inside((start - ASIDE).floor())..inside((end + ASIDE).ceil())
    };
    let boxes: Vec<_> = places
        .iter()
        .map(|p| {
            (
                side(p.x, p.w, view.x, view.w),
                side(p.y, p.h, view.y, view.h),
            )
        })
        .filter(|(x, y)| !x.is_empty() && !y.is_empty())
        .collect();
    SQUARES
        .into_iter()
        .find_map(|square| in_squares(&boxes, view, square))
        .filter(|areas| {
            let pixels = areas.iter().map(|[_, _, w, h]| u64::from(w * h));
            pixels.sum::<u64>() <= u64::from(most)
        })
}

type Span = std::ops::Range<u32>;

fn in_squares(boxes: &[(Span, Span)], view: Viewport, square: u32) -> Option<Vec<Area>> {
    let (columns, rows) = (view.w.div_ceil(square), view.h.div_ceil(square));
    let mut taken = vec![false; columns as usize * rows as usize];
    for (x, y) in boxes {
        for row in y.start / square..y.end.div_ceil(square) {
            let start = (row * columns) as usize;
            let part = x.start / square..x.end.div_ceil(square);
            taken[start + part.start as usize..start + part.end as usize].fill(true);
        }
    }
    // Rows of squares side by side, and those of the same width below each other as one.
    let mut found: Vec<(Span, Span)> = Vec::new();
    for (row, line) in (0..rows).zip(taken.chunks_exact(columns.max(1) as usize)) {
        let mut from = 0;
        for part in line.chunk_by(|a, b| a == b) {
            let x = from..from + part.len() as u32;
            from = x.end;
            if !part[0] {
                continue;
            }
            match found.iter_mut().find(|(of, y)| *of == x && y.end == row) {
                Some((_, y)) => y.end += 1,
                None => found.push((x, row..row + 1)),
            }
            if found.len() > MAX_REDRAWN_AREAS {
                return None;
            }
        }
    }
    let pixels = |of: Span, size: u32| {
        let start = of.start * square;
        (start, (of.end * square).min(size) - start)
    };
    let area = |(x, y): (Span, Span)| {
        let ((x, w), (y, h)) = (pixels(x, view.w), pixels(y, view.h));
        [x, y, w, h]
    };
    Some(found.into_iter().map(area).collect())
}

/// A place in one frame of at most `most` pixels for each of `areas`, and the size of it.
pub fn side_by_side(mut areas: Vec<Area>, most: u32) -> Option<(Vec<RedrawnArea>, (u32, u32))> {
    areas.sort_by_key(|[_, _, w, h]| std::cmp::Reverse((*h, *w)));
    let room = areas.iter().map(|area| area[2]).max()?.max(ROOM);
    let (mut left, mut top, mut high, mut wide) = (0, 0, 0, 0);
    let placed = areas
        .into_iter()
        .map(|[x, y, w, h]| {
            if left + w > room {
                (left, top) = (0, top + high);
                high = 0;
            }
            let from = (left, top);
            left += w;
            high = high.max(h);
            wide = wide.max(left);
            RedrawnArea { x, y, w, h, from }
        })
        .collect();
    let size = (wide, top + high);
    (u64::from(size.0) * u64::from(size.1) <= u64::from(most)).then_some((placed, size))
}

/// The pixels of `areas` of the picture `view` in a frame of `size`, premultiplied. They are the
/// ones that `render_tile` gives for the same place. `None` when one cannot be drawn, or
/// `go_on` says no before the next one.
pub fn draw(
    page: &Page,
    view: Viewport,
    scale: f32,
    areas: &[RedrawnArea],
    size: (u32, u32),
    mut go_on: impl FnMut() -> bool,
) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let row = size.0 as usize * 4;
    out.try_reserve_exact(row * size.1 as usize).ok()?;
    out.resize(row * size.1 as usize, 0);
    let parts = Parts::of(page).beside_others(true);
    for area in areas {
        if !go_on() {
            return None;
        }
        // Each one alone: given together, the box around all of them would be drawn.
        let place = (
            view.x.checked_add_unsigned(area.x)?,
            view.y.checked_add_unsigned(area.y)?,
            area.w,
            area.h,
        );
        let drawn = parts.draw(place, &[place], scale, &LocalText).ok()?;
        let wide = area.w as usize * 4;
        let start = area.from.1 as usize * row + area.from.0 as usize * 4;
        for (to, from) in out[start..]
            .chunks_mut(row)
            .zip(drawn.data().chunks_exact(wide))
        {
            to[..wide].copy_from_slice(from);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const VIEW: Viewport = Viewport {
        x: -100,
        y: 50,
        w: 7000,
        h: 3000,
        scale: 2 * Viewport::UNIT_SCALE,
        font_epoch: 1,
    };

    fn has(areas: &[Area], x: u32, y: u32) -> usize {
        let inside = |[l, t, w, h]: &&Area| (*l..l + w).contains(&x) && (*t..t + h).contains(&y);
        areas.iter().filter(inside).count()
    }

    #[test]
    fn places_far_apart_have_areas_of_their_own() {
        // At pixels 300 to 340 and 6100 to 6140 from the left.
        let places = [
            Box2::new(100.0, 75.0, 20.0, 10.0),
            Box2::new(3000.0, 1475.0, 20.0, 10.0),
        ];
        let areas = areas(&places, VIEW, 2.0, 1 << 22).unwrap();
        assert_eq!(areas.len(), 2);
        assert!(areas.iter().all(|[_, _, w, h]| w * h <= 128 * 128));
        assert_eq!((has(&areas, 297, 97), has(&areas, 342, 122)), (1, 1));
        assert_eq!((has(&areas, 6101, 2901), has(&areas, 3000, 1500)), (1, 0));
    }

    #[test]
    fn a_slanted_line_takes_little_more_than_itself_and_no_pixel_twice() {
        let places: Vec<_> = (0..70u8)
            .map(|i| f32::from(i) * 40.0)
            .map(|at| Box2::new(at, 25.0 + at / 2.0, 44.0, 24.0))
            .collect();
        let found = areas(&places, VIEW, 2.0, 1 << 22).unwrap();
        assert!(found.len() <= MAX_REDRAWN_AREAS);
        // The last place ends 69 * 40 + 44 from the left of the page, with 2 pixels to each.
        for at in 0..2 * (69 * 40 + 44) {
            assert_eq!(has(&found, 100 + at, at / 2 + 2), 1, "{at}");
        }
        // The line is only the middle of them. Their corners are there too.
        for i in 0..70 {
            let (left, top) = (100 + i * 80, i * 40);
            for (x, y) in [(0, 0), (87, 0), (0, 47), (87, 47)] {
                assert_eq!(has(&found, left + x, top + y), 1, "{i}: {x}, {y}");
            }
        }
        let pixels: u32 = found.iter().map(|[_, _, w, h]| w * h).sum();
        assert!(pixels < 2_000_000, "{pixels}");
        assert!(found
            .iter()
            .all(|[x, y, w, h]| x + w <= VIEW.w && y + h <= VIEW.h));
        assert_eq!(areas(&places, VIEW, 2.0, pixels - 1), None);

        let (placed, size) = side_by_side(found.clone(), 1 << 22).unwrap();
        assert_eq!(placed.len(), found.len());
        for (i, a) in placed.iter().enumerate() {
            assert!(a.fits((VIEW.w, VIEW.h), size));
            for b in &placed[..i] {
                let apart = |a: u32, w: u32, b: u32, v: u32| a + w <= b || b + v <= a;
                assert!(apart(a.from.0, a.w, b.from.0, b.w) || apart(a.from.1, a.h, b.from.1, b.h));
            }
        }
        assert_eq!(side_by_side(found, pixels / 2), None);
    }

    #[test]
    fn what_is_not_in_the_picture_is_not_drawn() {
        let aside = Box2::new(-500.0, 100.0, 40.0, 40.0);
        assert_eq!(areas(&[aside], VIEW, 2.0, 1 << 22), Some(Vec::new()));
        let all = Box2::new(-500.0, -500.0, 9000.0, 9000.0);
        assert_eq!(areas(&[all], VIEW, 2.0, 1 << 22), None);
    }
}
