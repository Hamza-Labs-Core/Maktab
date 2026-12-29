//! Diagrams. The engine draws pictures that are shown side by side itself.

use super::{from_message, DocumentEngine, Raster};
use crate::error::MobileError;
use crate::pixels::{premultiply_channel, BYTES_PER_PIXEL};
use crate::tiles::{scale_of, PixelRect, Rounding, Surface};
use rosoom_core::edit::DiagramSession;
use rosoom_core::write::write_drawio;
use rosoom_core::{Page, Transform};
use rosoom_render::{drawio_bounds, render_tile, LocalText};
use std::sync::atomic::{AtomicBool, Ordering};

/// Paper around the drawing, in its own units.
const MARGIN: f32 = 24.0;
const WHITE: [u8; 4] = [255; 4];

struct Sheet {
    page: Page,
    /// Where the drawing starts. A diagram may use negative coordinates.
    origin: (f32, f32),
    size: (f32, f32),
    paper: [u8; 4],
}

pub(super) struct RosoomEngine {
    session: DiagramSession,
    sheets: Vec<Sheet>,
}

impl RosoomEngine {
    pub(super) fn open(bytes: &[u8]) -> Result<Self, MobileError> {
        let session =
            DiagramSession::from_drawio(bytes).map_err(|e| from_message(&e.to_string()))?;
        let mut sheets = Vec::with_capacity(session.pages().len());
        for index in 0..session.pages().len() {
            let mut page = session
                .shown_page(index)
                .lower()
                .map_err(|e| from_message(&e.to_string()))?;
            // Painted under every tile here, also outside the page.
            let paper = page.background.take().unwrap_or(WHITE);
            let ink = drawio_bounds(&page, &LocalText);
            let (origin, size) = match ink {
                Some(ink) => (
                    // Whole units keep the lines of a drawing on the pixels they were on.
                    ((ink.left() - MARGIN).floor(), (ink.top() - MARGIN).floor()),
                    (
                        (ink.width() + 2.0 * MARGIN).ceil() + 1.0,
                        (ink.height() + 2.0 * MARGIN).ceil() + 1.0,
                    ),
                ),
                None => ((0.0, 0.0), (page.width.max(1.0), page.height.max(1.0))),
            };
            sheets.push(Sheet {
                page,
                origin,
                size,
                paper,
            });
        }
        if sheets.is_empty() {
            return Err(MobileError::Unsupported);
        }
        Ok(Self { session, sheets })
    }
}

impl DocumentEngine for RosoomEngine {
    fn surfaces(&self) -> Vec<Surface> {
        self.sheets
            .iter()
            .map(|sheet| {
                Surface::page(
                    f64::from(sheet.size.0),
                    f64::from(sheet.size.1),
                    Rounding::Up,
                    false,
                )
            })
            .collect()
    }

    fn render(
        &mut self,
        surface: u32,
        zoom_milli: u32,
        _size: (u32, u32),
        rect: PixelRect,
        cancel: &AtomicBool,
    ) -> Result<Raster, MobileError> {
        let sheet = self
            .sheets
            .get(surface as usize)
            .ok_or(MobileError::Stale)?;
        let scale = scale_of(zoom_milli);
        // The start of the drawing is put on a whole pixel, so that all tiles of a zoom differ
        // only by whole pixels, as the renderer asks for.
        let shift = |origin: f32, at: u32| -((origin * scale).round() + at as f32);
        let transform = Transform::from_row(
            scale,
            0.0,
            0.0,
            scale,
            shift(sheet.origin.0, rect.x),
            shift(sheet.origin.1, rect.y),
        );
        let drawn = render_tile(
            &sheet.page,
            rect.width,
            rect.height,
            transform,
            &LocalText,
            &|| cancel.load(Ordering::Relaxed),
            true,
        )
        .map_err(|e| from_message(&e.to_string()))?;
        if (drawn.pixmap.width(), drawn.pixmap.height()) != (rect.width, rect.height) {
            return Err(MobileError::Internal);
        }
        let mut rgba = drawn.pixmap.data().to_vec();
        lay_on(&mut rgba, sheet.paper);
        Ok(Raster {
            width: rect.width,
            height: rect.height,
            rgba,
            partial: drawn.partial,
        })
    }

    fn export(&self) -> Result<Vec<u8>, MobileError> {
        write_drawio(&self.session)
            .map(String::into_bytes)
            .map_err(|e| from_message(&e.to_string()))
    }
}

/// Put premultiplied pixels on paper of one colour, which is always opaque.
fn lay_on(rgba: &mut [u8], paper: [u8; 4]) {
    for pixel in rgba.as_chunks_mut::<BYTES_PER_PIXEL>().0 {
        let through = u8::MAX - pixel[3];
        if through == 0 {
            continue;
        }
        for (channel, under) in pixel[..3].iter_mut().zip(paper) {
            *channel = channel.saturating_add(premultiply_channel(under, through));
        }
        pixel[3] = u8::MAX;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_drawing_on_paper_is_opaque() {
        let mut pixels = [0, 0, 0, 0, 64, 0, 0, 128, 10, 20, 30, 255];
        lay_on(&mut pixels, WHITE);
        assert_eq!(
            pixels,
            [255, 255, 255, 255, 191, 127, 127, 255, 10, 20, 30, 255]
        );
    }
}
