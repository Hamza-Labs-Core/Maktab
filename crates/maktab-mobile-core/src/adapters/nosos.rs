//! Word documents.
//!
//! Nosos paints a page from a list of items in points. For a tile the items that touch it are
//! moved to its origin and painted on a page as large as the tile. Shaping happened when the
//! page was laid out, so a word that crosses an edge is the same word on both sides.

use super::{extent_for, from_message, trim_bleed, BlockEdit, DocumentEngine, Raster};
use crate::error::MobileError;
use crate::studio::{StudioCommand, TextAlign, TextList, TextLook, TextStyle};
use crate::text_window::{checked_range, EditBlock, EditTarget};
use crate::tiles::{scale_of, PixelRect, Rounding, Surface};
use maktab_protocol::web::LocalFormat;
use nosos_core::edit::{list_kind, DocPos, DocRange, EditSession, ParaFormatPatch, RunFormatPatch};
use nosos_core::{
    error_kind, Block, DocumentLayout, ErrorKind, Item, Page, Paragraph, PathCommand, Rect,
};
use nosos_text::TabLeader;
use std::sync::atomic::AtomicBool;

/// Pages laid out in one idle step.
const PAGES_PER_STEP: usize = 8;
/// How far a line, a border or an accent can reach over its own box, in points.
const REACH: f32 = 8.0;

fn fault(message: &'static str) -> MobileError {
    match error_kind(message) {
        ErrorKind::Limit => MobileError::BudgetExceeded,
        ErrorKind::Corrupt | ErrorKind::Unsupported => MobileError::Unsupported,
        _ => from_message(message),
    }
}

pub(super) struct NososEngine {
    format: LocalFormat,
    session: EditSession,
    layout: DocumentLayout,
    /// A page of our own to paint tiles from. Only the engine can make one.
    canvas: Page,
}

impl NososEngine {
    pub(super) fn open(bytes: &[u8], format: LocalFormat) -> Result<Self, MobileError> {
        let session = if matches!(format, LocalFormat::PlainText | LocalFormat::Markdown) {
            let text = std::str::from_utf8(bytes).map_err(|_| MobileError::Unsupported)?;
            if text.lines().take(50001).count() > 50000 {
                return Err(MobileError::BudgetExceeded);
            }
            let blocks = text
                .trim_start_matches('\u{feff}')
                .split('\n')
                .map(|line| {
                    let line = line.trim_end_matches('\r');
                    let mut p = nosos_core::Paragraph::default();
                    p.runs.push(nosos_core::Run {
                        text: line.to_owned(),
                        format: Default::default(),
                        picture: None,
                    });
                    Block::Paragraph(Box::new(p))
                })
                .collect();
            EditSession::from_document(nosos_core::Document {
                blocks,
                ..Default::default()
            })
        } else {
            EditSession::open(bytes).map_err(fault)?
        };
        let layout = first_page(&session)?;
        let blank = EditSession::new_blank(false);
        let mut canvas = nosos_core::layout(blank.document())
            .map_err(fault)?
            .into_iter()
            .next()
            .ok_or(MobileError::Internal)?;
        canvas.items.clear();
        Ok(Self {
            format,
            session,
            layout,
            canvas,
        })
    }

    fn paragraph(&self, block: u32) -> Option<EditBlock> {
        let index = block as usize;
        let Some(Block::Paragraph(paragraph)) = self.session.document().blocks.get(index) else {
            return None;
        };
        let text = self.session.paragraph_text(index)?;
        let declared = paragraph.format.bidi.unwrap_or(paragraph.format.rtl);
        Some(EditBlock::paragraph(block, text, declared))
    }

    fn model(&self, block: u32) -> Option<&Paragraph> {
        match self.session.document().blocks.get(block as usize)? {
            Block::Paragraph(paragraph) => Some(paragraph),
            _ => None,
        }
    }

    fn lay_out(&mut self) -> Result<(), MobileError> {
        self.layout = first_page(&self.session)?;
        Ok(())
    }
}

/// The paragraph has right-to-left letters, but the file does not say so. Word lays it out from
/// the left then, so the side where it begins to be read is the right one.
fn is_undeclared_rtl(paragraph: &Paragraph) -> bool {
    let mut letters = paragraph.runs.iter().flat_map(|run| run.text.chars());
    paragraph.format.bidi.is_none()
        && letters.find(|c| c.is_alphabetic()).is_some_and(|c| {
            matches!(c, '\u{590}'..='\u{8ff}' | '\u{fb1d}'..='\u{fdff}' | '\u{fe70}'..='\u{fefc}')
        })
}

fn align_of(paragraph: &Paragraph) -> TextAlign {
    let turned = is_undeclared_rtl(paragraph);
    match &*paragraph.format.align {
        "center" => TextAlign::Center,
        "both" | "justify" | "distribute" => TextAlign::Justify,
        "end" => TextAlign::End,
        "right" if !turned => TextAlign::End,
        "left" if turned => TextAlign::End,
        _ => TextAlign::Start,
    }
}

fn first_page(session: &EditSession) -> Result<DocumentLayout, MobileError> {
    let mut layout = DocumentLayout::new(session.document(), false).map_err(fault)?;
    layout.ensure_page(session.document(), 0).map_err(fault)?;
    if layout.pages().is_empty() {
        return Err(MobileError::Unsupported);
    }
    Ok(layout)
}

impl DocumentEngine for NososEngine {
    fn surfaces(&self) -> Vec<Surface> {
        let rtl = self.session.document().section.rtl.unwrap_or(false);
        self.layout
            .pages()
            .iter()
            .map(|page| {
                Surface::page(
                    f64::from(page.width),
                    f64::from(page.height),
                    Rounding::Up,
                    rtl,
                )
            })
            .collect()
    }

    fn complete(&self) -> bool {
        self.layout.is_finished()
    }

    fn truncated(&self) -> bool {
        self.session.document().truncated || self.layout.layout_stopped()
    }

    fn advance(&mut self) -> Result<bool, MobileError> {
        if self.layout.is_finished() {
            return Ok(false);
        }
        let target = self.layout.pages().len() + PAGES_PER_STEP;
        self.layout
            .ensure_page(self.session.document(), target)
            .map_err(fault)?;
        if self.layout.is_finished() {
            // Page totals inside the text are only right once every page is known.
            self.layout
                .ensure_all(self.session.document())
                .map_err(fault)?;
        }
        Ok(true)
    }

    fn render(
        &mut self,
        surface: u32,
        zoom_milli: u32,
        size: (u32, u32),
        rect: PixelRect,
        cancel: &AtomicBool,
    ) -> Result<Raster, MobileError> {
        let page = self
            .layout
            .page(surface as usize)
            .ok_or(MobileError::Stale)?;
        let scale = scale_of(zoom_milli);
        let bled = rect.with_bleed(size);
        let origin = [bled.x as f32 / scale, bled.y as f32 / scale];
        self.canvas.width = extent_for(page.width - origin[0], scale, bled.width);
        self.canvas.height = extent_for(page.height - origin[1], scale, bled.height);
        let view = Rect {
            x: origin[0],
            y: origin[1],
            w: self.canvas.width,
            h: self.canvas.height,
        };
        self.canvas.items.clear();
        for item in &page.items {
            move_item(item, view, page.width, &mut self.canvas.items);
        }
        let drawn = nosos_render::render_checked(&self.canvas, scale, cancel).map_err(fault);
        self.canvas.items.clear();
        let drawn = drawn?;
        trim_bleed(
            drawn.pixmap.data(),
            (drawn.pixmap.width(), drawn.pixmap.height()),
            bled,
            rect,
            drawn.partial || page.undrawn,
        )
    }

    fn editable(&self) -> bool {
        self.session.ensure_editable().is_ok()
    }

    fn blocks(&self, first: u32, limit: u32) -> Vec<EditBlock> {
        let count = self.session.document().blocks.len();
        (first..u32::try_from(count).unwrap_or(u32::MAX))
            .filter_map(|block| self.paragraph(block))
            .take(limit as usize)
            .collect()
    }

    fn block(&self, target: EditTarget) -> Option<EditBlock> {
        match target {
            EditTarget::Paragraph { block } => self.paragraph(block),
            EditTarget::Cell { .. } => None,
        }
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
        let block = *block as usize;
        let range = DocRange::new(DocPos::new(block, *start), DocPos::new(block, *end));
        // Every edit is a step of its own, also when the next one follows right after it.
        self.session.break_typing_coalesce();
        if text.is_empty() {
            self.session.delete_range(range).map_err(fault)?;
        } else {
            self.session
                .replace_selection(range, text, None)
                .map_err(fault)?;
        }
        self.lay_out()
    }

    fn has_studio(&self) -> bool {
        // Plain text has no place for a look.
        !matches!(self.format, LocalFormat::PlainText | LocalFormat::Markdown) && self.editable()
    }

    fn run(&mut self, command: &StudioCommand) -> Result<bool, MobileError> {
        if !self.has_studio() {
            return Err(MobileError::Unsupported);
        }
        let (StudioCommand::StyleText { block, .. }
        | StudioCommand::SetHeading { block, .. }
        | StudioCommand::AlignText { block, .. }
        | StudioCommand::ListText { block, .. }
        | StudioCommand::DirectText { block, .. }) = command
        else {
            return Err(MobileError::Unsupported);
        };
        let paragraph = self.model(*block).ok_or(MobileError::Stale)?;
        let at = *block as usize;
        let mut patch = ParaFormatPatch::default();
        let before = self.session.revision();
        match command {
            StudioCommand::StyleText {
                start_utf16,
                end_utf16,
                style,
                on,
                ..
            } => {
                let text = self.session.paragraph_text(at).ok_or(MobileError::Stale)?;
                let (start, end) = if start_utf16 == end_utf16 {
                    (0, text.len())
                } else {
                    checked_range(&text, *start_utf16, *end_utf16)?
                };
                let mut look = RunFormatPatch::default();
                match style {
                    TextStyle::Bold => look.bold = Some(*on),
                    TextStyle::Italic => look.italic = Some(*on),
                    TextStyle::Underline => look.underline = Some(*on),
                    TextStyle::Strikethrough => look.strike = Some(*on),
                }
                let range = DocRange::new(DocPos::new(at, start), DocPos::new(at, end));
                self.session.apply_run_format(range, &look).map_err(fault)?;
            }
            StudioCommand::ListText { list, .. } => {
                let kind = match list {
                    TextList::Plain => "",
                    TextList::Bulleted => "bullet",
                    TextList::Numbered => "decimal",
                };
                if list_kind(self.session.document(), paragraph) == kind {
                    return Ok(false);
                }
                self.session.set_list(at, at, kind).map_err(fault)?;
            }
            StudioCommand::SetHeading { level, .. } => patch.heading = Some(*level),
            StudioCommand::DirectText { rtl, .. } => patch.rtl = Some(*rtl),
            StudioCommand::AlignText { align, .. } => {
                let turned = is_undeclared_rtl(paragraph);
                let side = match align {
                    TextAlign::Center => "center",
                    TextAlign::Justify => "both",
                    TextAlign::Start if turned => "right",
                    TextAlign::End if turned => "left",
                    TextAlign::Start => "left",
                    TextAlign::End => "right",
                };
                patch.align = Some(side.into());
            }
            _ => return Err(MobileError::Unsupported),
        }
        if !patch.is_empty() {
            self.session
                .apply_paragraph_format(at, at, &patch)
                .map_err(fault)?;
        }
        if self.session.revision() == before {
            return Ok(false);
        }
        self.lay_out()?;
        Ok(true)
    }

    fn undo(&mut self) -> Result<(), MobileError> {
        if !self.session.undo() {
            return Err(MobileError::Internal);
        }
        self.lay_out()
    }

    fn redo(&mut self) -> Result<(), MobileError> {
        if !self.session.redo() {
            return Err(MobileError::Internal);
        }
        self.lay_out()
    }

    fn text_look(&self, block: u32, start: u32, end: u32) -> Result<TextLook, MobileError> {
        let paragraph = self.model(block).ok_or(MobileError::Stale)?;
        let text = self.session.paragraph_text(block as usize);
        let text = text.ok_or(MobileError::Stale)?;
        let (start, end) = if start == end {
            (0, text.len())
        } else {
            checked_range(&text, start, end)?
        };
        let runs = || {
            let mut at = 0;
            paragraph.runs.iter().filter(move |run| {
                let from = at;
                at += run.text.len();
                from < end && at > start && !run.text.is_empty() && !run.format.generated_marker
            })
        };
        let some = runs().next().is_some();
        let format = &paragraph.format;
        Ok(TextLook {
            bold: some && runs().all(|run| run.format.bold),
            italic: some && runs().all(|run| run.format.italic),
            underline: some && runs().all(|run| run.format.underline),
            strikethrough: some && runs().all(|run| run.format.strike),
            heading: format.heading,
            align: align_of(paragraph),
            list: match list_kind(self.session.document(), paragraph) {
                "" => TextList::Plain,
                "bullet" => TextList::Bulleted,
                _ => TextList::Numbered,
            },
            rtl: format.bidi.unwrap_or(format.rtl) || is_undeclared_rtl(paragraph),
        })
    }

    fn export(&self) -> Result<Vec<u8>, MobileError> {
        self.export_as(self.format)
    }

    fn export_as(&self, format: LocalFormat) -> Result<Vec<u8>, MobileError> {
        use nosos_core::write::{export_text, write_docx, write_odt, ExportFormat};
        let doc = self.session.document();
        if doc.editing_restricted() || doc.is_signed() || doc.incomplete() {
            return Err(MobileError::Unsupported);
        }
        match format {
            LocalFormat::Odt => write_odt(doc),
            LocalFormat::Markdown if self.format != LocalFormat::Markdown => {
                export_text(doc, ExportFormat::Markdown).map(String::into_bytes)
            }
            LocalFormat::PlainText | LocalFormat::Markdown => {
                export_text(doc, ExportFormat::PlainText).map(String::into_bytes)
            }
            _ => write_docx(doc),
        }
        .map_err(fault)
    }
}

fn shifted(rect: Rect, view: Rect) -> Rect {
    Rect {
        x: rect.x - view.x,
        y: rect.y - view.y,
        ..rect
    }
}

fn touches(rect: Rect, view: Rect) -> bool {
    rect.x <= view.x + view.w + REACH
        && rect.x + rect.w >= view.x - REACH
        && rect.y <= view.y + view.h + REACH
        && rect.y + rect.h >= view.y - REACH
}

/// The box around some points.
fn around(points: impl IntoIterator<Item = [f32; 2]>) -> Option<Rect> {
    let mut points = points.into_iter();
    let first = points.next()?;
    let (low, high) = points.fold((first, first), |(low, high), [x, y]| {
        (
            [low[0].min(x), low[1].min(y)],
            [high[0].max(x), high[1].max(y)],
        )
    });
    Some(Rect {
        x: low[0],
        y: low[1],
        w: high[0] - low[0],
        h: high[1] - low[1],
    })
}

/// Add `item`, moved so that the corner of `view` is the origin, if it can touch `view`.
fn move_item(item: &Item, view: Rect, page_width: f32, out: &mut Vec<Item>) {
    let point = |p: [f32; 2]| [p[0] - view.x, p[1] - view.y];
    match item {
        Item::Glyphs {
            turn,
            origin,
            glyphs,
            color,
        } => {
            // No letter is wider or higher than a few times its size.
            let reach = glyphs
                .iter()
                .map(|glyph| {
                    glyph.size * glyph.fit.max(1.0) * glyph.width_factor.max(1.0) * 3.0
                        + glyph.y.abs()
                })
                .fold(REACH, f32::max);
            let along = around(glyphs.iter().flat_map(|glyph| {
                let end = glyph.x + glyph.advance;
                // Turned text runs down or up from the same origin.
                match turn {
                    nosos_core::table::Turn::Horizontal => [
                        [origin[0] + glyph.x, origin[1]],
                        [origin[0] + end, origin[1]],
                    ],
                    nosos_core::table::Turn::Down => [
                        [origin[0], origin[1] + glyph.x],
                        [origin[0], origin[1] + end],
                    ],
                    nosos_core::table::Turn::Up => [
                        [origin[0], origin[1] - glyph.x],
                        [origin[0], origin[1] - end],
                    ],
                }
            }));
            let Some(along) = along else { return };
            let ink = Rect {
                x: along.x - reach,
                y: along.y - reach,
                w: along.w + 2.0 * reach,
                h: along.h + 2.0 * reach,
            };
            if touches(ink, view) {
                out.push(Item::Glyphs {
                    turn: *turn,
                    origin: point(*origin),
                    glyphs: glyphs.clone(),
                    color: *color,
                });
            }
        }
        Item::Rect(rect, color) => {
            if touches(*rect, view) {
                out.push(Item::Rect(shifted(*rect, view), *color));
            }
        }
        Item::Highlight(rect, color) => {
            if touches(*rect, view) {
                out.push(Item::Highlight(shifted(*rect, view), *color));
            }
        }
        Item::Line(from, to, color) => {
            if around([*from, *to]).is_some_and(|rect| touches(rect, view)) {
                out.push(Item::Line(point(*from), point(*to), *color));
            }
        }
        Item::TextLine(from, to, color) => {
            if around([*from, *to]).is_some_and(|rect| touches(rect, view)) {
                out.push(Item::TextLine(point(*from), point(*to), *color));
            }
        }
        Item::Leader(gap, baseline, leader, color) => {
            // The engine starts the pattern at the edge of the page it paints on. Here that is
            // the edge of a tile, so the marks are placed as on the whole page instead.
            let mut mark = |from: f32, to: f32, y: f32| {
                let line = [[from, y], [to, y]];
                if around(line).is_some_and(|rect| touches(rect, view)) {
                    out.push(Item::Line(point(line[0]), point(line[1]), *color));
                }
            };
            let (length, step, y) = match leader {
                TabLeader::Solid => {
                    if gap.end > gap.start + 1.0 {
                        mark(gap.start + 1.0, gap.end, *baseline);
                    }
                    return;
                }
                TabLeader::Dot => (0.9, 3.4, baseline - 0.6),
                TabLeader::Hyphen => (2.9, 4.0, baseline - 3.0),
            };
            let mut at = gap.start.max(0.0) + 1.0;
            let end = gap.end.min(page_width);
            if at + 2.0 * step + length > end {
                return;
            }
            while at + length <= end {
                mark(at, at + length, y);
                at += step;
            }
        }
        Item::Image(rect, data) => {
            if touches(*rect, view) {
                out.push(Item::Image(shifted(*rect, view), data.clone()));
            }
        }
        Item::Adjusted(rect, data, effects) => {
            if touches(*rect, view) {
                out.push(Item::Adjusted(
                    shifted(*rect, view),
                    data.clone(),
                    effects.clone(),
                ));
            }
        }
        Item::Path {
            commands,
            fill,
            stroke,
        } => {
            let ends = commands.iter().flat_map(|command| match *command {
                PathCommand::MoveTo(a) | PathCommand::LineTo(a) => vec![a],
                PathCommand::CubicTo(a, b, c) => vec![a, b, c],
                PathCommand::Close => Vec::new(),
            });
            let wide = stroke.as_ref().map_or(0.0, |stroke| stroke.width);
            let near = around(ends).is_some_and(|rect| {
                touches(
                    Rect {
                        x: rect.x - wide,
                        y: rect.y - wide,
                        w: rect.w + 2.0 * wide,
                        h: rect.h + 2.0 * wide,
                    },
                    view,
                )
            });
            if near {
                let commands = commands
                    .iter()
                    .map(|command| match *command {
                        PathCommand::MoveTo(a) => PathCommand::MoveTo(point(a)),
                        PathCommand::LineTo(a) => PathCommand::LineTo(point(a)),
                        PathCommand::CubicTo(a, b, c) => {
                            PathCommand::CubicTo(point(a), point(b), point(c))
                        }
                        PathCommand::Close => PathCommand::Close,
                    })
                    .collect();
                out.push(Item::Path {
                    commands,
                    fill: *fill,
                    stroke: stroke.clone(),
                });
            }
        }
        Item::Placeholder(rect) => {
            if touches(*rect, view) {
                out.push(Item::Placeholder(shifted(*rect, view)));
            }
        }
        // Hit targets. They paint nothing.
        Item::Drawing(..) | Item::Link(..) => {}
    }
}
