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

/// What a canvas takes beside its pixels, counted in pixels: the engine looks for what lies in
/// it and lays out its texts again.
const CANVAS: u64 = 1 << 15;
/// The engine draws so much more on every side of a canvas, which nobody sees.
const MARGIN: u64 = 34;
/// It draws a canvas with a longer side in two parts. A copy of `SIDE` in rosoom-render, which
/// does not tell it. If that changes, the pixels stay the same and it only takes longer.
const LONGEST: u32 = 8000;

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

/// Which of `areas` are drawn together, and the place around them. Each canvas costs something
/// beside its pixels, so areas close to each other share one where that is less work, also for
/// what lies between them.
pub fn canvases(areas: &[RedrawnArea], most: u32) -> Vec<(Area, Vec<RedrawnArea>)> {
    let work = |[_, _, w, h]: Area| {
        let side = |of: u32| u64::from(of) + 2 * MARGIN;
        side(w) * side(h) + CANVAS
    };
    let around = |a: Area, b: Area| {
        let (x, y) = (a[0].min(b[0]), a[1].min(b[1]));
        let end = |i: usize| (a[i] + a[i + 2]).max(b[i] + b[i + 2]);
        [x, y, end(0) - x, end(1) - y]
    };
    let mut found: Vec<_> = areas
        .iter()
        .map(|a| ([a.x, a.y, a.w, a.h], vec![*a]))
        .collect();
    loop {
        // The two that save the most.
        let mut best: Option<(u64, usize, usize, Area)> = None;
        for (j, (b, _)) in found.iter().enumerate() {
            for (i, (a, _)) in found[..j].iter().enumerate() {
                let both = around(*a, *b);
                let [_, _, w, h] = both;
                if w.max(h) > LONGEST || u64::from(w) * u64::from(h) > u64::from(most) {
                    continue;
                }
                let saved = (work(*a) + work(*b)).saturating_sub(work(both));
                if saved > best.map_or(0, |(most, ..)| most) {
                    best = Some((saved, i, j, both));
                }
            }
        }
        let Some((_, i, j, both)) = best else {
            return found;
        };
        // `j` is behind `i`, which stays where it is.
        let (_, more) = found.swap_remove(j);
        found[i].0 = both;
        found[i].1.extend(more);
    }
}

/// The pixels of `areas` of the picture `view` in a frame of `size`, premultiplied. They are the
/// ones that `render_tile` gives for the same place. Only where a color is smoothed between
/// others, in a picture of pixels, a gradient or a hatch, a few can be one level of 255 aside:
/// the engine counts from the corner of the canvas there, however large that is.
///
/// No canvas has more than `most` pixels. `None` when one cannot be drawn, or `go_on` says no
/// before the next one.
pub fn draw(
    page: &Page,
    view: Viewport,
    scale: f32,
    areas: &[RedrawnArea],
    size: (u32, u32),
    most: u32,
    mut go_on: impl FnMut() -> bool,
) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let row = size.0 as usize * 4;
    out.try_reserve_exact(row * size.1 as usize).ok()?;
    out.resize(row * size.1 as usize, 0);
    let parts = Parts::of(page).beside_others(true);
    let place = |[x, y, w, h]: Area| {
        let left = view.x.checked_add_unsigned(x)?;
        Some((left, view.y.checked_add_unsigned(y)?, w, h))
    };
    for (canvas, areas) in canvases(areas, most) {
        if !go_on() {
            return None;
        }
        let places: Option<Vec<_>> = areas.iter().map(|a| place([a.x, a.y, a.w, a.h])).collect();
        let drawn = parts.draw(place(canvas)?, &places?, scale, &LocalText);
        let drawn = drawn.ok()?;
        let drawn_row = canvas[2] as usize * 4;
        for area in areas {
            let wide = area.w as usize * 4;
            let start = area.from.1 as usize * row + area.from.0 as usize * 4;
            let (left, top) = ((area.x - canvas[0]) as usize * 4, area.y - canvas[1]);
            let rows = drawn.data().chunks_exact(drawn_row).skip(top as usize);
            for (to, from) in out[start..].chunks_mut(row).zip(rows).take(area.h as usize) {
                to[..wide].copy_from_slice(&from[left..left + wide]);
            }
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
    fn areas_close_to_each_other_are_drawn_together() {
        let side_by_side = |areas: &[Area]| side_by_side(areas.to_vec(), 1 << 22).unwrap().0;
        let boxes = |areas: &[Area]| {
            let found = canvases(&side_by_side(areas), 1 << 22);
            // Each area is in one of them, and lies in its place.
            let mut held = 0;
            for ([x, y, w, h], inside) in &found {
                held += inside.len();
                assert!(inside
                    .iter()
                    .all(|a| a.x >= *x && a.y >= *y && a.x + a.w <= x + w && a.y + a.h <= y + h));
            }
            assert_eq!(held, areas.len());
            let mut boxes: Vec<_> = found.into_iter().map(|(at, _)| at).collect();
            boxes.sort_unstable();
            boxes
        };
        // The steps of a slanted line, and something far from them.
        let steps = [[0, 0, 128, 64], [64, 64, 128, 64], [128, 128, 128, 64]];
        assert_eq!(boxes(&steps), [[0, 0, 256, 192]]);
        let far = [[0, 0, 128, 64], [64, 64, 128, 64], [6000, 2000, 64, 64]];
        assert_eq!(boxes(&far), [[0, 0, 192, 128], [6000, 2000, 64, 64]]);
        // Two long bars that meet in a corner: between them is more than they have.
        let corner = [[0, 0, 2000, 64], [0, 64, 64, 1500]];
        assert_eq!(boxes(&corner).len(), 2);
        // Not more pixels at once than a frame may have.
        let large = [[0, 0, 2048, 1024], [0, 1024, 2048, 1024]];
        let found = canvases(&side_by_side(&large), 1 << 21);
        assert_eq!(found.len(), 2);
        assert_eq!(boxes(&large), [[0, 0, 2048, 2048]]);
        assert!(canvases(&[], 1 << 22).is_empty());
    }

    #[test]
    fn what_is_not_in_the_picture_is_not_drawn() {
        let aside = Box2::new(-500.0, 100.0, 40.0, 40.0);
        assert_eq!(areas(&[aside], VIEW, 2.0, 1 << 22), Some(Vec::new()));
        let all = Box2::new(-500.0, -500.0, 9000.0, 9000.0);
        assert_eq!(areas(&[all], VIEW, 2.0, 1 << 22), None);
    }
}
