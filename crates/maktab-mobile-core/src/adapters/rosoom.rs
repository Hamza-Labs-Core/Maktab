//! Diagrams. The engine draws pictures that are shown side by side itself.

#[path = "../../../open-formats/drawing.rs"]
mod drawing;
use super::BlockEdit;
use super::{from_message, DocumentEngine, Raster};
use crate::error::MobileError;
use crate::pixels::{premultiply_channel, BYTES_PER_PIXEL};
use crate::studio::{ArrangeWay, LayerInfo, StudioCommand};
use crate::text_window::{EditBlock, EditTarget};
use crate::tiles::{scale_of, PixelRect, Rounding, Surface};
use rosoom_core::edit::{DiagramSession, Layer};
use rosoom_core::layout::Layout;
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

/// Most layers of one page.
const MAX_LAYERS: usize = 256;

pub(super) struct RosoomEngine {
    session: Option<DiagramSession>,
    format: maktab_protocol::web::LocalFormat,
    partial: bool,
    sheets: Vec<Sheet>,
    /// The Visio file that was opened. A copy keeps what only Visio knows about it.
    package: Vec<u8>,
}

/// Put a page on its paper. With the sheet it had before, it stays where it was as long as the
/// drawing has room there: a hidden layer must not move everything else.
fn sheet_of(mut page: Page, before: Option<&Sheet>) -> Sheet {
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
    let fits = before.filter(|old| {
        ink.is_none()
            || (old.origin.0 <= origin.0
                && old.origin.1 <= origin.1
                && old.origin.0 + old.size.0 >= origin.0 + size.0
                && old.origin.1 + old.size.1 >= origin.1 + size.1)
    });
    let (origin, size) = fits.map_or((origin, size), |old| (old.origin, old.size));
    Sheet {
        page,
        origin,
        size,
        paper,
    }
}

const fn layout_of(way: ArrangeWay) -> Layout {
    match way {
        ArrangeWay::TopDown => Layout::TopDown,
        ArrangeWay::LeftToRight => Layout::LeftToRight,
        ArrangeWay::RightToLeft => Layout::RightToLeft,
        ArrangeWay::Tree => Layout::Tree,
        ArrangeWay::Organization => Layout::Organization,
        ArrangeWay::Circle => Layout::Circle,
        ArrangeWay::Organic => Layout::Organic,
        ArrangeWay::MindMap => Layout::MindMap,
        ArrangeWay::Compact => Layout::Compact,
    }
}

impl RosoomEngine {
    pub(super) fn open(
        bytes: &[u8],
        format: maktab_protocol::web::LocalFormat,
    ) -> Result<Self, MobileError> {
        use maktab_protocol::web::LocalFormat;
        let mut partial = false;
        let mut package = Vec::new();
        let session = match format {
            LocalFormat::Vsdx => {
                let parsed = rosoom_core::parse(bytes).map_err(|e| from_message(&e.to_string()))?;
                partial = !parsed.unshown.is_empty() || !parsed.external.is_empty();
                package = bytes.to_vec();
                // The converter asks for a picture only for a shape it cannot take over. Such
                // a file is shown as it is, and not changed.
                DiagramSession::convert_visio(parsed.pages.iter(), true, |_, _| {
                    Err(std::io::Error::other("unsupported").into())
                })
                .ok()
            }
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
        let sheets: Vec<_> = pages.into_iter().map(|page| sheet_of(page, None)).collect();
        if sheets.is_empty() {
            return Err(MobileError::Unsupported);
        }
        Ok(Self {
            session,
            format,
            partial,
            sheets,
            package,
        })
    }

    /// Show the pages as they are in the session.
    fn redraw(&mut self) -> Result<(), MobileError> {
        let session = self.session.as_ref().ok_or(MobileError::Internal)?;
        let pages = (0..session.pages().len())
            .map(|index| session.shown_page(index).lower())
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| from_message(&e.to_string()))?;
        let old = &self.sheets;
        let sheets: Vec<_> = pages
            .into_iter()
            .enumerate()
            .map(|(at, page)| sheet_of(page, old.get(at)))
            .collect();
        self.sheets = sheets;
        Ok(())
    }

    fn step(&mut self, again: bool) -> Result<(), MobileError> {
        let session = self.session.as_mut().ok_or(MobileError::Internal)?;
        let done = if again {
            session.redo()
        } else {
            session.undo()
        };
        if !done {
            return Err(MobileError::Internal);
        }
        self.redraw()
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

    fn has_studio(&self) -> bool {
        self.editable()
    }

    fn run(&mut self, command: &StudioCommand) -> Result<bool, MobileError> {
        if !self.editable() {
            return Err(MobileError::Unsupported);
        }
        let session = self.session.as_mut().ok_or(MobileError::Unsupported)?;
        let before = session.revision();
        let done = match command {
            StudioCommand::AddLayer { page, name } => {
                let at = *page as usize;
                let shown = session.pages().get(at).ok_or(MobileError::Stale)?;
                let count = shown.layers.len();
                if count >= MAX_LAYERS {
                    return Err(MobileError::BudgetExceeded);
                }
                let layer = Layer {
                    name: name.trim().to_owned(),
                    hidden: false,
                    locked: false,
                };
                session.change_layer(at, count, layer)
            }
            StudioCommand::ChangeLayer {
                page,
                layer,
                name,
                hidden,
                locked,
            } => {
                let (at, index) = (*page as usize, *layer as usize);
                let shown = session.pages().get(at).ok_or(MobileError::Stale)?;
                let next = Layer {
                    name: name.clone(),
                    hidden: *hidden,
                    locked: *locked,
                };
                if *shown.layers.get(index).ok_or(MobileError::Stale)? == next {
                    return Ok(false);
                }
                session.change_layer(at, index, next)
            }
            StudioCommand::ArrangeShapes { page, way } => {
                let at = *page as usize;
                if at >= session.pages().len() {
                    return Err(MobileError::Stale);
                }
                session.arrange_nodes(at, layout_of(*way), &[]).map(|_| ())
            }
            _ => return Err(MobileError::Unsupported),
        };
        done.map_err(|e| from_message(&e.to_string()))?;
        if session.revision() == before {
            return Ok(false);
        }
        if let Err(error) = self.redraw() {
            if let Some(session) = &mut self.session {
                session.undo();
            }
            return Err(error);
        }
        Ok(true)
    }

    fn undo(&mut self) -> Result<(), MobileError> {
        self.step(false)
    }

    fn redo(&mut self) -> Result<(), MobileError> {
        self.step(true)
    }

    fn layers(&self, page: u32) -> Result<Vec<LayerInfo>, MobileError> {
        let session = self.session.as_ref().ok_or(MobileError::Unsupported)?;
        let pages = session.pages();
        let page = pages.get(page as usize).ok_or(MobileError::Stale)?;
        let layers = page.layers.iter().enumerate().take(MAX_LAYERS);
        Ok(layers
            .map(|(at, layer)| {
                let nodes = page.nodes.iter().filter(|node| node.layer == at).count();
                let edges = page.edges.iter().filter(|edge| edge.layer == at).count();
                LayerInfo {
                    name: layer.name.clone(),
                    hidden: layer.hidden,
                    locked: layer.locked,
                    items: (nodes + edges) as u32,
                }
            })
            .collect())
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
            LocalFormat::Vsdx if !self.partial && !session.import_simplified() => {
                let original = (self.format == format).then_some(self.package.as_slice());
                session.write_vsdx(original).ok()
            }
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
