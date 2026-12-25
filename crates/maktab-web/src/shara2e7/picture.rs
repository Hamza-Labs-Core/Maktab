//! How large the picture of a slide has to be to look sharp where it is shown.

use maktab_protocol::web::scene::MAX_SLIDE_LONG_EDGE;

/// The smallest picture that is asked for.
const MIN_LONG_EDGE: u32 = 320;

/// The long edge, in the screen's own pixels, of a slide with the proportions `slide` that is
/// shown as large as fits in `room` (CSS pixels). Nothing for a place that is not laid out.
pub fn long_edge(room: (f64, f64), slide: (f64, f64), pixel_ratio: f64) -> Option<u32> {
    let scale = (room.0 / slide.0).min(room.1 / slide.1);
    let ratio = if pixel_ratio.is_finite() && pixel_ratio > 0.0 {
        pixel_ratio
    } else {
        1.0
    };
    let edge = slide.0.max(slide.1) * scale * ratio;
    (edge.is_finite() && edge > 0.0)
        .then(|| (edge.round() as u32).clamp(MIN_LONG_EDGE, MAX_SLIDE_LONG_EDGE))
}

#[cfg(target_arch = "wasm32")]
pub use browser::shown_long_edge;

#[cfg(target_arch = "wasm32")]
mod browser {
    use super::long_edge;
    use web_sys::{Element, Window};

    /// The long edge the slide needs in the places it is on now: the editor's page, or while
    /// presenting the console, the view in this window and the audience's own window. One
    /// picture serves them all, so the largest counts.
    pub fn shown_long_edge(
        presenting: bool,
        slide: (f32, f32),
        audience: Option<&Window>,
    ) -> Option<u32> {
        let window = web_sys::window()?;
        let document = window.document()?;
        let slide = (f64::from(slide.0), f64::from(slide.1));
        let ratio = window.device_pixel_ratio();
        let room = |el: Element| (f64::from(el.client_width()), f64::from(el.client_height()));
        if !presenting {
            // The page has the slide's proportions already, but for a rounded pixel.
            let page = room(document.get_element_by_id("engineCanvas")?);
            return long_edge(page, page, ratio);
        }
        let here = ["presenterCurrentCanvas", "inlineAudienceCanvas"]
            .into_iter()
            .filter_map(|id| document.get_element_by_id(id)?.parent_element())
            .filter_map(|frame| long_edge(room(frame), slide, ratio));
        let there = audience.and_then(|w| {
            let side = |v: Result<wasm_bindgen::JsValue, _>| v.ok()?.as_f64();
            let room = (side(w.inner_width())?, side(w.inner_height())?);
            long_edge(room, slide, w.device_pixel_ratio())
        });
        here.chain(there).max()
    }
}

#[cfg(test)]
mod tests {
    use super::long_edge;

    #[test]
    fn a_slide_is_asked_for_in_the_pixels_it_covers() {
        const WIDE: (f64, f64) = (960.0, 540.0);
        const OLD: (f64, f64) = (720.0, 540.0);
        for (room, slide, ratio, want) in [
            // The editor's page on a plain, a dense and a very dense screen.
            (WIDE, WIDE, 1.0, Some(960)),
            (WIDE, WIDE, 1.5, Some(1440)),
            (WIDE, WIDE, 2.0, Some(1920)),
            (WIDE, WIDE, 3.0, Some(2048)),
            ((812.0, 457.0), (812.0, 457.0), 1.25, Some(1015)),
            // A whole screen: the slide touches two of its edges.
            ((1920.0, 1080.0), WIDE, 1.0, Some(1920)),
            ((1920.0, 1080.0), OLD, 1.0, Some(1440)),
            ((1024.0, 1366.0), WIDE, 1.0, Some(1024)),
            ((3840.0, 2160.0), WIDE, 1.0, Some(2048)),
            // A slide higher than wide.
            ((1920.0, 1080.0), (540.0, 960.0), 1.0, Some(1080)),
            // Never too small to read, and nothing where nothing is shown.
            ((90.0, 51.0), WIDE, 1.0, Some(320)),
            ((0.0, 0.0), (0.0, 0.0), 1.0, None),
            ((0.0, 1080.0), WIDE, 1.0, None),
            (WIDE, WIDE, f64::NAN, Some(960)),
            (WIDE, WIDE, 0.0, Some(960)),
        ] {
            assert_eq!(
                long_edge(room, slide, ratio),
                want,
                "{room:?} {slide:?} {ratio}"
            );
        }
    }
}
