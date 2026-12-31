//! PDF. The engine draws regions itself, bleed included.
//!
//! A filled field is written behind the bytes that were there, so the file as it was before is
//! the beginning of the file as it is now. That is how a change is taken back.

use super::{DocumentEngine, Raster};
use crate::error::MobileError;
use crate::pixels::premultiply;
use crate::studio::{clipped, FieldIssue, FieldType, FormFieldInfo, FormInfo, StudioCommand};
use crate::tiles::{scale_of, PixelRect, Rounding, Surface};
use maktab_protocol::mobile::{MIB, TILE_BLEED_PX};
use std::collections::BTreeMap;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use wathaeq_core::{
    Document, EditSession, Error, FieldKind, FieldProblem, FieldValue, FormField, Limits,
    PreflightReport, SaveMode,
};
use wathaeq_render::{
    region_page_dimensions, region_preflight, render_region_checked_with_preflight, RegionPx,
    RenderCache, RenderOptions,
};

/// Preflight reports kept, one for each page in view.
const MAX_REPORTS: usize = 8;
/// Most fields of a form in one answer.
const MAX_FIELDS: usize = 1_024;
/// Most choices of one field.
const MAX_OPTIONS: usize = 512;
/// Longest name of a field or a choice, in bytes.
const MAX_LABEL: usize = 512;
/// Most changes that are kept for undo.
const MAX_STEPS: usize = 100;

/// The strict profile of untrusted files with the memory of a phone. A larger picture is
/// left out, and the tile says that it is partial.
pub(crate) fn mobile_limits() -> Limits {
    Limits {
        max_input_bytes: crate::source::MAX_INPUT_BYTES as usize,
        max_stream_bytes: (24 * MIB) as usize,
        max_total_decompressed_bytes: (64 * MIB) as usize,
        max_image_pixels: 8_000_000,
        max_render_pixels: 1_048_576,
        max_stand_in_bytes: (16 * MIB) as usize,
        ..Limits::attachment()
    }
    .clamped()
}

pub(crate) fn fault(error: &Error) -> MobileError {
    match error {
        Error::InputTooLarge { .. } | Error::BudgetExceeded(_) => MobileError::BudgetExceeded,
        Error::PasswordRequired | Error::CertificateRequired { .. } => MobileError::KeyLocked,
        Error::PageOutOfBounds { .. } => MobileError::Stale,
        Error::Cancelled => MobileError::Cancelled,
        _ => MobileError::Unsupported,
    }
}

pub(super) struct WathaeqEngine {
    document: Arc<Document>,
    /// The file as it is now. It starts with the file that was opened.
    bytes: Vec<u8>,
    /// It has a form, and the author lets others fill it in.
    fillable: bool,
    /// How much of [`Self::bytes`] was opened. Signatures cover exactly that.
    opened: usize,
    /// How long the file was before each change.
    before: Vec<usize>,
    /// What was cut off by undo, the last cut at the end.
    after: Vec<Vec<u8>>,
    reports: BTreeMap<u32, PreflightReport>,
}

fn read(bytes: &[u8]) -> Result<Arc<Document>, MobileError> {
    let document = Document::open(bytes.to_vec(), mobile_limits()).map_err(|e| fault(&e))?;
    Ok(Arc::new(document))
}

/// Text is drawn with the fonts of the file, or with those every reader has. Letters that these
/// do not have are refused, because nobody would see them.
fn no_font() -> Arc<[u8]> {
    Arc::from([])
}

const fn issue_of(problem: &FieldProblem) -> FieldIssue {
    match problem {
        FieldProblem::ReadOnly => FieldIssue::ReadOnly,
        FieldProblem::Date(_) => FieldIssue::Date,
        FieldProblem::Number => FieldIssue::Number,
        FieldProblem::Digits(_) => FieldIssue::Digits,
        FieldProblem::Letter(_) => FieldIssue::Letter,
        FieldProblem::TooLong(_) => FieldIssue::TooLong,
    }
}

fn field_info(field: &FormField) -> FormFieldInfo {
    let place = |at: usize| u32::try_from(at).ok();
    let options = field.options.iter().take(MAX_OPTIONS);
    FormFieldInfo {
        kind: match field.kind {
            FieldKind::Text => FieldType::Text,
            FieldKind::CheckBox => FieldType::CheckBox,
            FieldKind::Radio => FieldType::Radio,
            FieldKind::List => FieldType::ItemList,
            FieldKind::Combo => FieldType::Combo,
        },
        label: clipped(&field.label, MAX_LABEL),
        text: field.text.clone(),
        marked: field.on.and_then(place),
        buttons: field.widgets.len() as u32,
        items: field.items.iter().copied().filter_map(place).collect(),
        options: options.map(|text| clipped(text, MAX_LABEL)).collect(),
        required: field.required,
        read_only: field.read_only,
        multiline: field.multiline,
        multiple: field.multiple,
        free_text: field.kind == FieldKind::Text || field.editable,
        page: field.widgets.iter().find_map(|w| w.page).and_then(place),
    }
}

impl WathaeqEngine {
    pub(super) fn open(bytes: Vec<u8>) -> Result<Self, MobileError> {
        let document = read(&bytes)?;
        if document.page_count() == 0 {
            return Err(MobileError::Unsupported);
        }
        let mut engine = Self {
            document,
            fillable: false,
            opened: bytes.len(),
            bytes,
            before: Vec::new(),
            after: Vec::new(),
            reports: BTreeMap::new(),
        };
        let session = engine.session();
        engine.fillable = !session.fill_notice().is_refusal() && !session.form().fields.is_empty();
        Ok(engine)
    }

    fn session(&self) -> EditSession {
        EditSession::from_document(Arc::clone(&self.document), self.bytes.clone())
    }

    /// Show `bytes` instead of the file as it is.
    fn show(&mut self, bytes: Vec<u8>) -> Result<(), MobileError> {
        self.document = read(&bytes)?;
        self.bytes = bytes;
        self.reports.clear();
        Ok(())
    }
}

/// Put `value` into the field at place `at`. `false` when it is there already.
fn fill(session: &mut EditSession, at: u32, value: FieldValue) -> Result<bool, MobileError> {
    let form = session.form();
    let field = form.fields.get(at as usize).ok_or(MobileError::Stale)?;
    // The engine takes these as they are, so they are looked at first.
    let fits = match &value {
        FieldValue::Text(_) => matches!(field.kind, FieldKind::Text | FieldKind::Combo),
        FieldValue::On(on) => {
            matches!(field.kind, FieldKind::CheckBox | FieldKind::Radio)
                && on.is_none_or(|on| on < field.widgets.len())
        }
        FieldValue::Items(items) => {
            field.kind == FieldKind::List
                && items.iter().all(|item| *item < field.options.len())
                && (field.multiple || items.len() <= 1)
        }
    };
    if !fits {
        return Err(MobileError::Unsupported);
    }
    session
        .fill_field(field.id, value, &no_font())
        .map_err(|e| fault(&e))?
        .map_err(|_| MobileError::Unsupported)
}

impl DocumentEngine for WathaeqEngine {
    fn surfaces(&self) -> Vec<Surface> {
        (0..self.document.page_count())
            .filter_map(|page| self.document.page_info(page).ok())
            .map(|page| {
                Surface::page(
                    f64::from(page.width),
                    f64::from(page.height),
                    Rounding::Nearest,
                    false,
                )
            })
            .collect()
    }

    fn truncated(&self) -> bool {
        self.document.total_pages() > self.document.page_count()
    }

    fn render(
        &mut self,
        surface: u32,
        zoom_milli: u32,
        size: (u32, u32),
        rect: PixelRect,
        cancel: &AtomicBool,
    ) -> Result<Raster, MobileError> {
        let page = surface as usize;
        let scale = scale_of(zoom_milli);
        let (width, height, clamped) =
            region_page_dimensions(&self.document, page, scale, 0).map_err(|e| fault(&e))?;
        if clamped || (width, height) != size {
            // The grid of the host would not be the grid of the engine.
            return Err(MobileError::BudgetExceeded);
        }
        if !self.reports.contains_key(&surface) {
            let report = region_preflight(&self.document, page, cancel).map_err(|e| fault(&e))?;
            while self.reports.len() >= MAX_REPORTS {
                self.reports.pop_first();
            }
            self.reports.insert(surface, report);
        }
        let report = &self.reports[&surface];
        let region = RegionPx {
            left: rect.x,
            top: rect.y,
            width: rect.width,
            height: rect.height,
            bleed: TILE_BLEED_PX as u8,
        };
        // Decoded pictures and fonts go when the tile is done: a cache that outlives it would
        // hold memory that no permit counts.
        let cache = RenderCache::new();
        let drawn = render_region_checked_with_preflight(
            &self.document,
            page,
            scale,
            RenderOptions::default(),
            region,
            report,
            cancel,
            &cache,
        )
        .map_err(|e| fault(&e))?;
        if (drawn.width, drawn.height) != (rect.width, rect.height) {
            return Err(MobileError::Internal);
        }
        let mut rgba = drawn.rgba;
        premultiply(&mut rgba);
        Ok(Raster {
            width: drawn.width,
            height: drawn.height,
            rgba,
            partial: drawn.partial,
        })
    }

    fn trim(&mut self) {
        self.reports.clear();
    }

    fn original(&self) -> Option<&[u8]> {
        self.bytes.get(..self.opened)
    }

    fn export(&self) -> Result<Vec<u8>, MobileError> {
        Ok(self.bytes.clone())
    }

    fn has_studio(&self) -> bool {
        self.fillable
    }

    fn run(&mut self, command: &StudioCommand) -> Result<bool, MobileError> {
        if !self.fillable {
            return Err(MobileError::Unsupported);
        }
        let mut session = self.session();
        let changed = match command {
            StudioCommand::FillText { field, text } => {
                fill(&mut session, *field, FieldValue::Text(text.clone()))?
            }
            StudioCommand::MarkBox { field, button } => {
                let on = button.map(|button| button as usize);
                fill(&mut session, *field, FieldValue::On(on))?
            }
            StudioCommand::ChooseItems { field, items } => {
                let items = items.iter().map(|item| *item as usize).collect();
                fill(&mut session, *field, FieldValue::Items(items))?
            }
            StudioCommand::ClearForm => session.clear_form(&no_font()).map_err(|e| fault(&e))?,
            _ => return Err(MobileError::Unsupported),
        };
        if !changed {
            return Ok(false);
        }
        let written = session
            .save_bytes(SaveMode::Incremental)
            .map_err(|e| fault(&e))?;
        if written.len() as u64 > crate::source::MAX_INPUT_BYTES {
            return Err(MobileError::BudgetExceeded);
        }
        if !written.starts_with(&self.bytes) {
            return Err(MobileError::Unsupported);
        }
        let length = self.bytes.len();
        self.show(written)?;
        if self.before.len() >= MAX_STEPS {
            self.before.remove(0);
        }
        self.before.push(length);
        self.after.clear();
        Ok(true)
    }

    fn undo(&mut self) -> Result<(), MobileError> {
        let length = *self.before.last().ok_or(MobileError::Internal)?;
        let rest = self.bytes[length..].to_vec();
        self.show(self.bytes[..length].to_vec())?;
        self.before.pop();
        self.after.push(rest);
        Ok(())
    }

    fn redo(&mut self) -> Result<(), MobileError> {
        let rest = self.after.last().ok_or(MobileError::Internal)?;
        let length = self.bytes.len();
        let bytes = [self.bytes.as_slice(), rest].concat();
        self.show(bytes)?;
        self.after.pop();
        self.before.push(length);
        Ok(())
    }

    fn form(&self) -> Result<FormInfo, MobileError> {
        let form = self.session().form();
        let missing = form.fields.iter().filter(|f| f.required && f.is_empty());
        Ok(FormInfo {
            missing: missing.count() as u32,
            more: form.fields.len() > MAX_FIELDS,
            fields: form
                .fields
                .iter()
                .take(MAX_FIELDS)
                .map(field_info)
                .collect(),
        })
    }

    fn check_field(&self, field: u32, text: &str) -> Result<Option<FieldIssue>, MobileError> {
        let session = self.session();
        let form = session.form();
        let known = form.fields.get(field as usize).ok_or(MobileError::Stale)?;
        let value = FieldValue::Text(text.to_owned());
        match session.check_field(known.id, &value, &no_font()) {
            Ok(answer) => Ok(answer.err().as_ref().map(issue_of)),
            Err(Error::NoTextWriting) => Ok(Some(FieldIssue::Letter)),
            Err(error) => Err(fault(&error)),
        }
    }
}
