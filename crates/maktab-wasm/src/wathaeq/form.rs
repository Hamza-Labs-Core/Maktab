//! Forms, cropping, adding pages of another PDF and redaction.
//!
//! These changes reach into the pages themselves, and pages are drawn from the parsed
//! file. So each one writes the file anew and opens the result, and the state before it is
//! kept whole for Undo. Page slots keep their identities across that.

use super::slots::{derive_slot_id, SlotTable};
use super::tiles::map_wathaeq_error;
use super::{web_wathaeq_limits, CachedPagePreflight, WathaeqSession};
use crate::fonts::sha256;
use maktab_protocol::web::frame::Op;
use maktab_protocol::web::pdf::{CropKey, PageSlotId, PartialReason, SlotRect};
use maktab_protocol::web::studio::{
    clipped, FieldFault, FieldKind, FieldView, FormView, StudioAsk, StudioEdit, StudioView,
    MAX_FIELD_TEXT_BYTES, MAX_IMPORT_BYTES, MAX_STUDIO_CHOICES, MAX_STUDIO_ITEMS,
    MAX_STUDIO_NAME_BYTES, MAX_STUDIO_TEXT_BYTES,
};
use maktab_protocol::web::WebErrorCode;
use std::sync::{Arc, OnceLock};
use wathaeq_core::{
    Document, EditSession, Error as WathaeqError, FieldKind as CoreKind, FieldProblem, FieldValue,
    FormField, PageLabelRange, Rect, RedactArea, RedactError, RedactOptions, SaveMode,
};

/// Most earlier files that are kept for Undo, and most bytes of them.
const MAX_KEPT: usize = 24;
const MAX_KEPT_BYTES: usize = 96 * 1024 * 1024;

/// The file and everything known about it, as it was before a change.
pub(super) struct Kept {
    document: Arc<Document>,
    labels: Vec<PageLabelRange>,
    edit_session: Option<EditSession>,
    slots: SlotTable,
    doc_partial_reasons: Vec<PartialReason>,
    page_preflight: Vec<OnceLock<CachedPagePreflight>>,
    page_image_only: Vec<OnceLock<bool>>,
    trail: [u8; 32],
}

/// Files before and after the open one, and a PDF that is still arriving.
#[derive(Default)]
pub(super) struct Rewrites {
    undo: Vec<Kept>,
    redo: Vec<Kept>,
    incoming: Vec<u8>,
    /// Stands for the changes that led to this file.
    trail: [u8; 32],
}

impl Rewrites {
    pub(super) fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub(super) fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// Something else was changed, so nothing can be done again.
    pub(super) fn forget_redo(&mut self) {
        self.redo.clear();
    }

    pub(super) fn write_fingerprint(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.trail);
        out.extend_from_slice(&(self.undo.len() as u32).to_le_bytes());
        out.extend_from_slice(&(self.redo.len() as u32).to_le_bytes());
        out.extend_from_slice(&(self.incoming.len() as u64).to_le_bytes());
    }
}

fn len_of(document: &Document) -> usize {
    document.raw_pdf().data().as_ref().len()
}

const fn kind_of(kind: CoreKind) -> FieldKind {
    match kind {
        CoreKind::Text => FieldKind::Text,
        CoreKind::CheckBox => FieldKind::CheckBox,
        CoreKind::Radio => FieldKind::Radio,
        CoreKind::List => FieldKind::List,
        CoreKind::Combo => FieldKind::Combo,
    }
}

const fn fault_of(problem: &FieldProblem) -> FieldFault {
    match problem {
        FieldProblem::ReadOnly => FieldFault::ReadOnly,
        FieldProblem::Date(_) => FieldFault::Date,
        FieldProblem::Number => FieldFault::Number,
        FieldProblem::Digits(_) => FieldFault::Digits,
        FieldProblem::Letter(_) => FieldFault::Letter,
        FieldProblem::TooLong(_) => FieldFault::TooLong,
    }
}

fn places(items: &[usize]) -> Vec<u16> {
    items
        .iter()
        .filter_map(|item| u16::try_from(*item).ok())
        .take(MAX_STUDIO_CHOICES)
        .collect()
}

fn field_view(field: &FormField) -> FieldView {
    let kind = kind_of(field.kind);
    let options = match kind {
        // One empty text for each box, since the boxes have no names.
        FieldKind::CheckBox | FieldKind::Radio => {
            vec![String::new(); field.widgets.len().min(MAX_STUDIO_CHOICES)]
        }
        _ => field
            .options
            .iter()
            .take(MAX_STUDIO_CHOICES)
            .map(|option| clipped(option, MAX_STUDIO_NAME_BYTES))
            .collect(),
    };
    FieldView {
        kind,
        label: clipped(&field.label, MAX_STUDIO_NAME_BYTES),
        text: clipped(&field.text, MAX_FIELD_TEXT_BYTES),
        on: field.on.and_then(|on| u16::try_from(on).ok()),
        items: places(&field.items),
        options,
        required: field.required,
        read_only: field.read_only,
        multiline: field.multiline,
        multiple: field.multiple,
        page: field
            .widgets
            .iter()
            .find_map(|widget| widget.page)
            .and_then(|page| u32::try_from(page).ok()),
    }
}

/// Bytes of text one field adds to a reply.
fn weight(field: &FieldView) -> usize {
    let options: usize = field.options.iter().map(|option| option.len() + 4).sum();
    field.label.len() + field.text.len() + options + 2 * field.items.len() + 32
}

/// No font crosses to this worker for forms. Text is drawn with the fonts of the file, or
/// with the one every reader has, and other letters are refused.
fn no_font() -> Arc<[u8]> {
    Arc::from([])
}

fn redact_code(error: &RedactError) -> WebErrorCode {
    match error {
        RedactError::Nothing => WebErrorCode::Conflict,
        RedactError::TooLarge => WebErrorCode::Limit,
        RedactError::Other(error) => map_wathaeq_error(error),
        // Unreadable, not drawn or unsure: nobody can say that everything was removed, so
        // nothing is done. The same goes for a reason that is not known here yet.
        _ => WebErrorCode::UnsafeExport,
    }
}

impl WathaeqSession {
    /// Stands for the pages and how each is cropped. Marked areas are parts of a cropped page,
    /// so with another stamp the same numbers are another place. Turning pages or giving them
    /// another order moves nothing on them, and leaves it as it is.
    fn stamp(&self) -> u64 {
        let (Some(document), Some(slots)) = (&self.document, &self.slots) else {
            return 0;
        };
        slots.live().iter().fold(0, |all, slot| {
            let crop = Self::effective_crop_key(document, slot.source_page as usize);
            let CropKey {
                x0_q,
                y0_q,
                x1_q,
                y1_q,
            } = crop;
            let mut page = slot.id.0.to_vec();
            for edge in [x0_q, y0_q, x1_q, y1_q] {
                page.extend_from_slice(&edge.to_le_bytes());
            }
            let [a, b, c, d, e, f, g, h, ..] = sha256(&page);
            all ^ u64::from_le_bytes([a, b, c, d, e, f, g, h])
        })
    }

    pub(super) fn form_ask(&mut self, ask: &StudioAsk) -> Result<StudioView, WebErrorCode> {
        if self.locked_bytes.is_some() {
            return Err(WebErrorCode::Permission);
        }
        let stamp = self.stamp();
        let (_, session) = self.editor()?;
        match ask {
            StudioAsk::Form => {
                let form = session.form();
                let missing = form.fields.iter().filter(|f| f.required && f.is_empty());
                let missing = missing.count() as u32;
                let mut left = MAX_STUDIO_TEXT_BYTES;
                let mut fields = Vec::new();
                for field in form.fields.iter().take(MAX_STUDIO_ITEMS) {
                    let view = field_view(field);
                    let Some(rest) = left.checked_sub(weight(&view)) else {
                        break;
                    };
                    left = rest;
                    fields.push(view);
                }
                Ok(StudioView::Form(FormView {
                    more: fields.len() < form.fields.len(),
                    fields,
                    missing,
                    adobe_only: form.adobe_only,
                    stamp,
                }))
            }
            StudioAsk::Check { field, draft, text } => {
                let form = session.form();
                let known = form.fields.get(usize::from(*field));
                let id = known.ok_or(WebErrorCode::Conflict)?.id;
                let value = FieldValue::Text(text.clone());
                let fault = match session.check_field(id, &value, &no_font()) {
                    Ok(Ok(())) => None,
                    Ok(Err(problem)) => Some(fault_of(&problem)),
                    Err(WathaeqError::NoTextWriting) => Some(FieldFault::Letter),
                    Err(error) => return Err(map_wathaeq_error(&error)),
                };
                Ok(StudioView::Checked {
                    field: *field,
                    draft: *draft,
                    fault,
                })
            }
            _ => Err(WebErrorCode::Unsupported),
        }
    }

    /// Do one change of the panel. Gives the pages that are gone after it. A refused
    /// change leaves the file as it was.
    pub(super) fn apply_studio(
        &mut self,
        op: &Op,
        edit: &StudioEdit,
    ) -> Result<Vec<u64>, WebErrorCode> {
        let slots = self.slots.as_ref().ok_or(WebErrorCode::Conflict)?;
        let mut pages: Vec<PageSlotId> = slots.live().iter().map(|slot| slot.id).collect();
        let bytes = match edit {
            StudioEdit::PagesAppend { first, last, bytes } => {
                if *first {
                    self.rewrites.incoming.clear();
                }
                let size = self.rewrites.incoming.len() + bytes.len();
                if size > MAX_IMPORT_BYTES || (!*first && self.rewrites.incoming.is_empty()) {
                    self.rewrites.incoming.clear();
                    return Err(WebErrorCode::Limit);
                }
                self.rewrites.incoming.extend_from_slice(bytes);
                if !*last {
                    return Ok(Vec::new());
                }
                let whole = std::mem::take(&mut self.rewrites.incoming);
                self.append(whole, &mut pages)?
            }
            StudioEdit::Redact { stamp, areas } => self.redacted(*stamp, areas)?,
            StudioEdit::PagesCrop {
                pages: chosen,
                edges,
            } => {
                let places = chosen
                    .iter()
                    .map(|id| pages.iter().position(|page| page == id))
                    .collect::<Option<Vec<usize>>>()
                    .ok_or(WebErrorCode::Conflict)?;
                let [left, top, right, bottom] = edges.map(|edge| f64::from(edge) / 1000.0);
                self.written(|session| {
                    session
                        .crop_pages_visual(&places, left, top, 1.0 - right, 1.0 - bottom, 0)
                        .map(|()| true)
                        .map_err(|error| map_wathaeq_error(&error))
                })?
            }
            StudioEdit::FormClear => self.written(|session| {
                session
                    .clear_form(&no_font())
                    .map_err(|error| map_wathaeq_error(&error))
            })?,
            StudioEdit::FieldText { field, text } => {
                self.filled(*field, FieldValue::Text(text.clone()))?
            }
            StudioEdit::FieldMark { field, button } => {
                self.filled(*field, FieldValue::On(button.map(usize::from)))?
            }
            StudioEdit::FieldItems { field, items } => {
                let items = items.iter().copied().map(usize::from).collect();
                self.filled(*field, FieldValue::Items(items))?
            }
            _ => return Err(WebErrorCode::Unsupported),
        };
        self.replace_file(bytes, pages, op)?;
        Ok(Vec::new())
    }

    fn filled(&mut self, field: u16, value: FieldValue) -> Result<Vec<u8>, WebErrorCode> {
        self.written(|session| {
            let form = session.form();
            let known = form.fields.get(usize::from(field));
            let known = known.ok_or(WebErrorCode::Conflict)?;
            // The engine takes these as they are, so they are looked at first.
            let is_there = match &value {
                FieldValue::Text(_) => matches!(known.kind, CoreKind::Text | CoreKind::Combo),
                FieldValue::On(on) => {
                    matches!(known.kind, CoreKind::CheckBox | CoreKind::Radio)
                        && on.is_none_or(|on| on < known.widgets.len())
                }
                FieldValue::Items(items) => {
                    matches!(known.kind, CoreKind::List)
                        && items.iter().all(|item| *item < known.options.len())
                        && (known.multiple || items.len() <= 1)
                }
            };
            if !is_there {
                return Err(WebErrorCode::Conflict);
            }
            match session.fill_field(known.id, value, &no_font()) {
                Ok(Ok(changed)) => Ok(changed),
                Ok(Err(FieldProblem::ReadOnly)) => Err(WebErrorCode::Permission),
                Ok(Err(FieldProblem::TooLong(_))) => Err(WebErrorCode::Limit),
                Ok(Err(_)) => Err(WebErrorCode::Unsupported),
                Err(error) => Err(map_wathaeq_error(&error)),
            }
        })
    }

    /// The file with one more change. The session itself is left as it was.
    fn written(
        &mut self,
        change: impl FnOnce(&mut EditSession) -> Result<bool, WebErrorCode>,
    ) -> Result<Vec<u8>, WebErrorCode> {
        let (slots, session) = self.editor()?;
        if slots.can_redo() {
            // The engine forgets what can be done again with every change, and the new file may
            // still turn out to be too large. So the change is made in a copy.
            let now = session
                .save_bytes(SaveMode::Incremental)
                .and_then(|bytes| Document::open(bytes, web_wathaeq_limits()))
                .map_err(|error| map_wathaeq_error(&error))?;
            let mut copy = Self::new_edit_session(&Arc::new(now));
            if !change(&mut copy)? {
                return Err(WebErrorCode::Unchanged);
            }
            return copy
                .save_bytes(SaveMode::Incremental)
                .map_err(|error| map_wathaeq_error(&error));
        }
        if !change(session)? {
            return Err(WebErrorCode::Unchanged);
        }
        let bytes = session.save_bytes(SaveMode::Incremental);
        session.undo();
        bytes.map_err(|error| map_wathaeq_error(&error))
    }

    fn append(
        &mut self,
        bytes: Vec<u8>,
        pages: &mut Vec<PageSlotId>,
    ) -> Result<Vec<u8>, WebErrorCode> {
        // The same file can be added twice, and its pages are other pages then.
        let mut seed = sha256(&bytes).to_vec();
        seed.extend_from_slice(&self.rewrites.trail);
        seed.extend_from_slice(&(pages.len() as u64).to_le_bytes());
        let seed = sha256(&seed);
        let added = Document::open(bytes, web_wathaeq_limits())
            .map(Arc::new)
            .map_err(|error| map_wathaeq_error(&error))?;
        let count = added.page_count();
        let at = pages.len();
        let whole = self.written(|session| {
            session
                .insert_from_document(at, added, None)
                .map(|()| true)
                .map_err(|error| map_wathaeq_error(&error))
        })?;
        pages.extend((0..count).map(|page| derive_slot_id(&seed, page as u32)));
        Ok(whole)
    }

    /// The file without what is in these areas. They are removed together: when one cannot be,
    /// none is.
    fn redacted(
        &mut self,
        stamp: u64,
        areas: &[(PageSlotId, SlotRect)],
    ) -> Result<Vec<u8>, WebErrorCode> {
        // Marked on pages that were cropped in another way, these would be other places.
        if stamp != self.stamp() {
            return Err(WebErrorCode::Conflict);
        }
        let document = Arc::clone(self.document.as_ref().ok_or(WebErrorCode::Conflict)?);
        let (slots, session) = self.editor()?;
        let mut marked = Vec::with_capacity(areas.len());
        for (page, area) in areas {
            let index = slots.position_of(*page).ok_or(WebErrorCode::Conflict)?;
            let slot = slots.live()[index];
            let info = document
                .page_info(slot.source_page as usize)
                .map_err(|error| map_wathaeq_error(&error))?;
            let (width, height) = if slot.rotation % 180 == 0 {
                (info.width, info.height)
            } else {
                (info.height, info.width)
            };
            let turned = (info.rotation + slot.rotation) % 360;
            let (x0, y0, x1, y1) = area.rotated_unit(turned);
            marked.push(RedactArea {
                page: index,
                rect: Rect {
                    x: x0 as f32 * width,
                    y: y0 as f32 * height,
                    w: (x1 - x0) as f32 * width,
                    h: (y1 - y0) as f32 * height,
                },
            });
        }
        session
            .redact(&marked, &RedactOptions::default(), None)
            .map(|done| done.bytes)
            .map_err(|error| redact_code(&error))
    }

    /// Go on with `bytes`, whose pages are `pages`, and keep the file before it for Undo.
    fn replace_file(
        &mut self,
        bytes: Vec<u8>,
        pages: Vec<PageSlotId>,
        op: &Op,
    ) -> Result<(), WebErrorCode> {
        let next = Document::open(bytes, web_wathaeq_limits())
            .map_err(|error| map_wathaeq_error(&error))?;
        if next.page_count() != pages.len() || next.truncated() {
            return Err(WebErrorCode::Limit);
        }
        let mut trail = self.rewrites.trail.to_vec();
        trail.extend_from_slice(&op.to_bytes());
        let trail = sha256(&trail);
        let count = pages.len();
        let next = Kept {
            labels: wathaeq_core::read_page_labels(&next),
            document: Arc::new(next),
            edit_session: None,
            slots: SlotTable::of_pages(pages),
            doc_partial_reasons: self.doc_partial_reasons.clone(),
            page_preflight: (0..count).map(|_| OnceLock::new()).collect(),
            page_image_only: (0..count).map(|_| OnceLock::new()).collect(),
            trail,
        };
        let mut old = self.exchange(next).ok_or(WebErrorCode::Conflict)?;
        old.slots.forget_redo();
        self.rewrites.redo.clear();
        self.rewrites.undo.push(old);
        let mut held: usize = self
            .rewrites
            .undo
            .iter()
            .map(|kept| len_of(&kept.document))
            .sum();
        while self.rewrites.undo.len() > 1
            && (self.rewrites.undo.len() > MAX_KEPT || held > MAX_KEPT_BYTES)
        {
            held -= len_of(&self.rewrites.undo.remove(0).document);
        }
        Ok(())
    }

    /// Put another file in place of the open one, and give that back.
    fn exchange(&mut self, next: Kept) -> Option<Kept> {
        let document = self.document.replace(next.document)?;
        let slots = self.slots.replace(next.slots)?;
        // An editor without changes of its own is made again when it is needed. It holds
        // another copy of the file.
        let edit_session = std::mem::replace(&mut self.edit_session, next.edit_session)
            .filter(|session| session.is_dirty() || session.can_undo() || slots.can_redo());
        Some(Kept {
            document,
            labels: std::mem::replace(&mut self.labels, next.labels),
            edit_session,
            slots,
            doc_partial_reasons: std::mem::replace(
                &mut self.doc_partial_reasons,
                next.doc_partial_reasons,
            ),
            page_preflight: std::mem::replace(&mut self.page_preflight, next.page_preflight),
            page_image_only: std::mem::replace(&mut self.page_image_only, next.page_image_only),
            trail: std::mem::replace(&mut self.rewrites.trail, next.trail),
        })
    }

    /// Go back to the file before the open one, or on to the one after it.
    pub(super) fn turn_file(&mut self, back: bool) -> Result<(), WebErrorCode> {
        let stack = if back {
            &mut self.rewrites.undo
        } else {
            &mut self.rewrites.redo
        };
        let next = stack.pop().ok_or(WebErrorCode::Conflict)?;
        let old = self.exchange(next).ok_or(WebErrorCode::Conflict)?;
        if back {
            self.rewrites.redo.push(old);
        } else {
            self.rewrites.undo.push(old);
        }
        Ok(())
    }
}
