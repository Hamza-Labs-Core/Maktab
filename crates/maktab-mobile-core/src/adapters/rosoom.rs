//! Diagrams. The engine draws pictures that are shown side by side itself.

#[path = "../../../open-formats/drawing.rs"]
mod drawing;
use super::BlockEdit;
use super::{from_message, DocumentEngine, Raster};
use crate::error::MobileError;
use crate::pixels::{premultiply_channel, BYTES_PER_PIXEL};
use crate::text_window::{EditBlock, EditTarget};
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
    session: Option<DiagramSession>,
    format: maktab_protocol::web::LocalFormat,
    partial: bool,
    sheets: Vec<Sheet>,
}

impl RosoomEngine {
    pub(super) fn open(
        bytes: &[u8],
        format: maktab_protocol::web::LocalFormat,
    ) -> Result<Self, MobileError> {
        use maktab_protocol::web::LocalFormat;
        let mut partial = false;
        let session = match format {
            LocalFormat::Odg | LocalFormat::Fodg => {
                let (session, omitted) =
                    DiagramSession::from_odg(bytes).map_err(|e| from_message(&e.to_string()))?;
                partial = !omitted.is_empty();
                Some(session)
            }
            LocalFormat::Svg => drawing::editable_svg(bytes, true),
            _ => {
                Some(DiagramSession::from_drawio(bytes).map_err(|e| from_message(&e.to_string()))?)
            }
        };
        let pages = if let Some(s) = &session {
            (0..s.pages().len())
                .map(|index| {
                    s.shown_page(index)
                        .lower()
                        .map_err(|e| from_message(&e.to_string()))
                })
                .collect::<Result<Vec<_>, _>>()?
        } else {
            rosoom_core::parse(bytes)
                .map_err(|e| from_message(&e.to_string()))?
                .pages
        };
        let mut sheets = Vec::with_capacity(pages.len());
        for mut page in pages {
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
        Ok(Self {
            session,
            format,
            partial,
            sheets,
        })
    }
}

impl DocumentEngine for RosoomEngine {
    fn truncated(&self) -> bool {
        self.partial
    }

    fn editable(&self) -> bool {
        !self.partial
            && self
                .session
                .as_ref()
                .is_some_and(|s| !s.locked() && !s.import_simplified())
    }

    fn blocks(&self, first: u32, limit: u32) -> Vec<EditBlock> {
        let Some(session) = &self.session else {
            return Vec::new();
        };
        session
            .pages()
            .iter()
            .flat_map(|p| &p.nodes)
            .enumerate()
            .skip(first as usize)
            .take(limit as usize)
            .map(|(i, node)| {
                EditBlock::paragraph(i as u32, node.label.clone(), node.rtl.unwrap_or(false))
            })
            .collect()
    }

    fn block(&self, target: EditTarget) -> Option<EditBlock> {
        let EditTarget::Paragraph { block } = target else {
            return None;
        };
        self.blocks(block, 1).pop()
    }

    fn apply(&mut self, edit: &BlockEdit) -> Result<(), MobileError> {
        let BlockEdit::Paragraph {
            block,
            start,
            end,
            text,
        } = edit
        else {
            return Err(MobileError::Unsupported);
        };
        let session = self.session.as_mut().ok_or(MobileError::Unsupported)?;
        let (page, node) = session
            .pages()
            .iter()
            .enumerate()
            .flat_map(|(i, p)| p.nodes.iter().map(move |n| (i, n)))
            .nth(*block as usize)
            .ok_or(MobileError::Stale)?;
        if node.locked {
            return Err(MobileError::Unsupported);
        }
        let mut label = node.label.clone();
        label.replace_range(*start..*end, text);
        session
            .set_node_label(page, node.id, label, None)
            .map_err(|_| MobileError::Unsupported)?;
        let Ok(mut updated) = session.shown_page(page).lower() else {
            session.undo();
            return Err(MobileError::Unsupported);
        };
        updated.background = None;
        self.sheets[page].page = updated;
        Ok(())
    }

    fn revert(&mut self) -> Result<(), MobileError> {
        let session = self.session.as_mut().ok_or(MobileError::Internal)?;
        if !session.undo() {
            return Err(MobileError::Internal);
        }
        for (index, sheet) in self.sheets.iter_mut().enumerate() {
            sheet.page = session
                .shown_page(index)
                .lower()
                .map_err(|_| MobileError::Internal)?;
            sheet.page.background = None;
        }
        Ok(())
    }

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
        self.export_as(self.format)
    }

    fn export_as(&self, format: maktab_protocol::web::LocalFormat) -> Result<Vec<u8>, MobileError> {
        use maktab_protocol::web::LocalFormat;
        let session = self.session.as_ref().ok_or(MobileError::Unsupported)?;
        match format {
            LocalFormat::Odg | LocalFormat::Fodg => {
                drawing::odg(session, format == LocalFormat::Fodg)
            }
            LocalFormat::Svg => drawing::svg(session),
            LocalFormat::Drawio => write_drawio(session).ok().map(String::into_bytes),
            _ => None,
        }
        .ok_or(MobileError::Unsupported)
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
