//! Spreadsheets.
//!
//! A sheet is one flat canvas in logical pixels: no headers, no selection and no frozen panes,
//! which would be painted into every tile. In a right-to-left sheet the first column is at the
//! physical right edge of the canvas.

use super::{extent_for, trim_bleed, BlockEdit, DocumentEngine, Raster};
use crate::error::MobileError;
use crate::studio::{FillWay, StudioCommand};
use crate::text_window::{EditBlock, EditTarget};
use crate::tiles::{scale_of, PixelRect, Rounding, Surface};
use jadawel_core::edit::series::{Mode, Series};
use jadawel_core::edit::{EditSession, FillDirection};
use jadawel_core::error::JadawelError;
use jadawel_core::layout::{GridLayout, Viewport};
use jadawel_core::model::{CellValue, MergedRange, MAX_EXCEL_COLS, MAX_EXCEL_ROWS};
use jadawel_core::parser::parse_bytes;
use jadawel_core::security::SecurityLimits;
use jadawel_core::text::is_rtl_text;
use jadawel_core::write::{write_delimited, write_xlsx, CsvExportOptions};
use jadawel_render::{NososShaper, PictureLimits, RenderTheme, Renderer};
use maktab_protocol::mobile::MIB;
use maktab_protocol::web::LocalFormat;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// An empty sheet still shows a piece of paper.
const MIN_SHEET: (f64, f64) = (320.0, 240.0);
/// Scales the renderer accepts. Beyond them the layout is zoomed.
const RENDER_SCALE: (f32, f32) = (0.5, 3.0);

/// Part of a pixel by which every tile is moved.
const OFF_THE_TIE: f64 = 0.03;
/// Layouts kept, one for each sheet in view.
const MAX_LAYOUTS: usize = 4;

fn limits() -> SecurityLimits {
    SecurityLimits {
        max_input_bytes: crate::source::MAX_INPUT_BYTES,
        max_entry_uncompressed_bytes: 24 * MIB,
        max_total_uncompressed_bytes: 48 * MIB,
        max_drawing_bytes: 16 * MIB,
        ..SecurityLimits::default()
    }
}

const PICTURES: PictureLimits = PictureLimits {
    max_pixels: 4_000_000,
    max_read_bytes: 16 * MIB,
    max_kept_bytes: 8 * MIB as usize,
};

fn fault(error: &JadawelError) -> MobileError {
    match error {
        JadawelError::SecurityLimit(_) => MobileError::BudgetExceeded,
        _ => MobileError::Unsupported,
    }
}

pub(super) struct JadawelEngine {
    format: LocalFormat,
    session: EditSession,
    /// Visible sheets only: the surface number is a place in this list.
    sheets: Vec<usize>,
    layouts: BTreeMap<usize, GridLayout>,
    sizes: Vec<(f64, f64)>,
    shaper: Arc<NososShaper>,
    renderer: Renderer,
    theme: RenderTheme,
}

impl JadawelEngine {
    pub(super) fn open(bytes: &[u8], format: LocalFormat) -> Result<Self, MobileError> {
        let workbook = parse_bytes(
            bytes,
            Some(&format!("workbook.{}", format.extension())),
            &limits(),
        )
        .map_err(|e| fault(&e))?;
        let sheets: Vec<usize> = workbook
            .sheets
            .iter()
            .enumerate()
            .filter(|(_, sheet)| sheet.is_visible())
            .map(|(index, _)| index)
            .collect();
        if sheets.is_empty() {
            return Err(MobileError::Unsupported);
        }
        let shaper = Arc::new(NososShaper::new());
        let mut session = EditSession::from_workbook(workbook);
        session.set_text_measurer(shaper.clone());
        let mut engine = Self {
            format,
            session,
            sheets,
            layouts: BTreeMap::new(),
            sizes: Vec::new(),
            shaper,
            renderer: Renderer::new().with_picture_limits(PICTURES),
            theme: RenderTheme::light(),
        };
        engine.measure()?;
        Ok(engine)
    }

    fn measure(&mut self) -> Result<(), MobileError> {
        self.layouts.clear();
        self.sizes.clear();
        for at in 0..self.sheets.len() {
            let layout = self.lay_out(self.sheets[at])?;
            self.sizes.push((
                layout.total_width().max(MIN_SHEET.0),
                layout.total_height().max(MIN_SHEET.1),
            ));
            if at < MAX_LAYOUTS {
                self.layouts.insert(self.sheets[at], layout);
            }
        }
        Ok(())
    }

    /// The layout of a sheet as if nothing in it were frozen. The model keeps its panes, so an
    /// exported copy has them as before.
    fn lay_out(&self, sheet: usize) -> Result<GridLayout, MobileError> {
        let sheet = self
            .session
            .workbook()
            .sheets
            .get(sheet)
            .ok_or(MobileError::Stale)?;
        if sheet.freeze_panes == Default::default() {
            return Ok(GridLayout::for_sheet(sheet));
        }
        let mut loose = sheet.clone();
        loose.freeze_panes = Default::default();
        Ok(GridLayout::for_sheet(&loose))
    }

    /// A cell with what is typed to get it. A formula that its protected sheet hides gives its
    /// result instead, as the sheet shows it: nobody can type in such a sheet, so the result
    /// never takes the place of the formula.
    fn cell(&self, surface: u32, row: u32, col: u32) -> Option<EditBlock> {
        let index = *self.sheets.get(surface as usize)?;
        let workbook = self.session.workbook();
        let sheet = workbook.sheets.get(index)?;
        if row >= MAX_EXCEL_ROWS || col >= MAX_EXCEL_COLS {
            return None;
        }
        let text = sheet
            .get_cell(row, col)
            .map(|cell| {
                if sheet.hides_formula(workbook, cell) {
                    workbook.format_cell_value(&cell.value, cell.style_id)
                } else {
                    workbook.input_text(cell)
                }
            })
            .unwrap_or_default();
        let number = sheet
            .get_cell(row, col)
            .is_some_and(|cell| matches!(cell.value, CellValue::Number(_)));
        let rtl = !number && (is_rtl_text(&text) || (text.is_empty() && sheet.right_to_left));
        Some(EditBlock::cell(surface, row, col, text, rtl))
    }
}

impl DocumentEngine for JadawelEngine {
    fn surfaces(&self) -> Vec<Surface> {
        let sheets = &self.session.workbook().sheets;
        self.sheets
            .iter()
            .zip(&self.sizes)
            .map(|(index, (width, height))| Surface {
                width: *width,
                height: *height,
                rounding: Rounding::Up,
                rtl: sheets[*index].right_to_left,
                sheet: true,
            })
            .collect()
    }

    fn truncated(&self) -> bool {
        let workbook = self.session.workbook();
        !workbook.truncation_warnings.is_empty() || workbook.sheets.iter().any(|s| s.truncated)
    }

    fn render(
        &mut self,
        surface: u32,
        zoom_milli: u32,
        size: (u32, u32),
        rect: PixelRect,
        cancel: &AtomicBool,
    ) -> Result<Raster, MobileError> {
        let index = *self
            .sheets
            .get(surface as usize)
            .ok_or(MobileError::Stale)?;
        if !self.layouts.contains_key(&index) {
            let layout = self.lay_out(index)?;
            while self.layouts.len() >= MAX_LAYOUTS {
                self.layouts.pop_first();
            }
            self.layouts.insert(index, layout);
        }
        let layout = &self.layouts[&index];
        let workbook = self.session.workbook();
        let sheet = &workbook.sheets[index];
        let total = scale_of(zoom_milli);
        let scale = total.clamp(RENDER_SCALE.0, RENDER_SCALE.1);
        let zoom = total / scale;
        let bled = rect.with_bleed(size);
        let right = size.0 - (bled.x + bled.width);
        // The engine moves every line to a whole pixel. A line that is exactly between two of
        // them would go to one side in this tile and to the other side in the next one, so all
        // tiles are drawn a little away from such places.
        let scroll = |pixels: u32| (f64::from(pixels) + OFF_THE_TIE) / f64::from(total);
        let viewport = Viewport {
            width: extent_for(f32::MAX, scale, bled.width),
            height: extent_for(f32::MAX, scale, bled.height),
            // Columns are counted from the right in a right-to-left sheet.
            scroll_x: scroll(if sheet.right_to_left { right } else { bled.x }),
            scroll_y: scroll(bled.y),
            zoom,
            show_headers: false,
            // Text that runs over its cell goes on in the next tile.
            on_paper: true,
            selection: None,
            ..Viewport::default()
        };
        let list = layout.build_display_list(workbook, sheet, &viewport, &*self.shaper);
        if cancel.load(Ordering::Relaxed) {
            return Err(MobileError::Cancelled);
        }
        let drawn = self.renderer.render(&list, &self.theme, scale);
        trim_bleed(
            drawn.data(),
            (drawn.width(), drawn.height()),
            bled,
            rect,
            list.cells_truncated,
        )
    }

    fn trim(&mut self) {
        self.layouts.clear();
        self.shaper.clear_cache();
    }

    fn editable(&self) -> bool {
        self.session.ensure_editable().is_ok()
    }

    fn blocks(&self, first: u32, limit: u32) -> Vec<EditBlock> {
        let workbook = self.session.workbook();
        self.sheets
            .iter()
            .enumerate()
            .flat_map(|(surface, index)| {
                workbook.sheets[*index]
                    .cells
                    .keys()
                    .map(move |(row, col)| (surface as u32, *row, *col))
            })
            .filter_map(|(surface, row, col)| self.cell(surface, row, col))
            .filter(|cell| !cell.text.is_empty())
            .skip(first as usize)
            .take(limit as usize)
            .collect()
    }

    fn block(&self, target: EditTarget) -> Option<EditBlock> {
        match target {
            EditTarget::Paragraph { .. } => None,
            EditTarget::Cell { sheet, row, col } => self.cell(sheet, row, col),
        }
    }

    fn apply(&mut self, edit: &BlockEdit) -> Result<(), MobileError> {
        let BlockEdit::Cell {
            sheet,
            row,
            col,
            text,
        } = edit
        else {
            return Err(MobileError::Unsupported);
        };
        let index = *self.sheets.get(*sheet as usize).ok_or(MobileError::Stale)?;
        let model = &self.session.workbook().sheets[index];
        if model.protected || *row >= MAX_EXCEL_ROWS || *col >= MAX_EXCEL_COLS {
            return Err(MobileError::Unsupported);
        }
        // Typing on a merged cell goes to its first cell, never to a hidden one.
        let (row, col) = model
            .merged_cells
            .iter()
            .find(|merged| merged.contains(*row, *col))
            .map_or((*row, *col), |merged| (merged.start_row, merged.start_col));
        self.session
            .set_cell_input(index, row, col, text)
            .map_err(|e| fault(&e))?;
        self.measure()
    }

    fn has_studio(&self) -> bool {
        self.editable()
    }

    fn run(&mut self, command: &StudioCommand) -> Result<bool, MobileError> {
        let StudioCommand::FillCells { area, way } = command else {
            return Err(MobileError::Unsupported);
        };
        let sheet = *self
            .sheets
            .get(area.sheet as usize)
            .ok_or(MobileError::Stale)?;
        if self.session.workbook().sheets[sheet].protected
            || area.last_row >= MAX_EXCEL_ROWS
            || area.last_col >= MAX_EXCEL_COLS
        {
            return Err(MobileError::Unsupported);
        }
        let before = self.session.revision();
        let (row, col, last_row, last_col) =
            (area.first_row, area.first_col, area.last_row, area.last_col);
        let series = |rows: bool, seeds: u32| Series {
            rows,
            mode: Mode::Auto,
            step: 1.0,
            stop: None,
            friday_weekend: false,
            lists: "",
            seeds: Some(seeds as usize),
        };
        let range = MergedRange {
            start_row: row,
            start_col: col,
            end_row: last_row,
            end_col: last_col,
        };
        let session = &mut self.session;
        match *way {
            FillWay::Down => {
                session.fill_range(sheet, row, col, last_row, last_col, FillDirection::Down)
            }
            FillWay::Right => {
                session.fill_range(sheet, row, col, last_row, last_col, FillDirection::Right)
            }
            FillWay::SeriesDown { seeds } => {
                session.fill_series(sheet, range, &series(false, seeds))
            }
            FillWay::SeriesRight { seeds } => {
                session.fill_series(sheet, range, &series(true, seeds))
            }
        }
        .map_err(|e| fault(&e))?;
        if self.session.revision() == before {
            return Ok(false);
        }
        self.measure()?;
        Ok(true)
    }

    fn undo(&mut self) -> Result<(), MobileError> {
        if !self.session.undo() {
            return Err(MobileError::Internal);
        }
        self.measure()
    }

    fn redo(&mut self) -> Result<(), MobileError> {
        if !self.session.redo() {
            return Err(MobileError::Internal);
        }
        self.measure()
    }

    fn export(&self) -> Result<Vec<u8>, MobileError> {
        self.export_as(self.format)
    }

    fn export_as(&self, format: LocalFormat) -> Result<Vec<u8>, MobileError> {
        let wb = self.session.workbook();
        match format {
            LocalFormat::Ods => jadawel_core::write_ods(wb),
            LocalFormat::Csv | LocalFormat::Tsv if wb.sheets.len() == 1 => write_delimited(
                wb,
                0,
                CsvExportOptions {
                    delimiter: if format == LocalFormat::Tsv {
                        b'\t'
                    } else {
                        b','
                    },
                    neutralize_formula_injection: true,
                    ..Default::default()
                },
            ),
            LocalFormat::Xlsx => write_xlsx(wb),
            _ => return Err(MobileError::Unsupported),
        }
        .map_err(|e| fault(&e))
    }
}
