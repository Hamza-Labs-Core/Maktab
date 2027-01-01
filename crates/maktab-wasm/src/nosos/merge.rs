//! Mail merge: the letter is the open document, and the recipient list is only here.
//!
//! A merge field is ordinary text to the page, in the notation of the desktop app, and the
//! writer makes a Word field of it.

use super::{NososAdapter, Open};
use maktab_protocol::web::studio::{
    clipped, StudioAsk, StudioView, MAX_STUDIO_COLUMNS, MAX_STUDIO_NAME_BYTES,
};
use maktab_protocol::web::{LocalFormat, WebErrorCode};
use nosos_core::merge::{discover, letters, Place, Recipients};
use nosos_core::{Block, Paragraph};

const OPEN: &str = "⟦MERGEFIELD ";
const CLOSE: char = '⟧';

/// A recipient list, and its rows that are not empty.
pub(super) struct List {
    recipients: Recipients,
    rows: Vec<usize>,
}

fn merge_error(message: &str) -> WebErrorCode {
    match message {
        "mail merge limit" => WebErrorCode::Limit,
        // The letter has a field that the list has no column for.
        "unknown merge field" => WebErrorCode::Conflict,
        _ => WebErrorCode::Unsupported,
    }
}

/// Add a field that is not there yet. The writer finds a column whichever way its name is
/// written.
fn note_field(key: &str, used: &mut Vec<String>) {
    let is_new = !used.iter().any(|known| known.eq_ignore_ascii_case(key));
    if is_new && !key.is_empty() && key.len() <= MAX_STUDIO_NAME_BYTES {
        used.push(key.to_owned());
    }
}

fn note_fields(paragraph: &Paragraph, used: &mut Vec<String>) {
    let text = super::paragraph_text(paragraph);
    let mut rest = text.as_str();
    while let Some((_, tail)) = rest.split_once(OPEN) {
        let Some((key, after)) = tail.split_once(CLOSE) else {
            break;
        };
        rest = after;
        note_field(key, used);
    }
}

/// The merge fields of a letter, each once: those of the text in the order they come, then
/// those that only the headers and footers have.
fn fields_of(open: &Open) -> Vec<String> {
    let mut used = Vec::new();
    for block in &open.doc().blocks {
        match block {
            Block::Paragraph(paragraph) => note_fields(paragraph, &mut used),
            Block::Table(rows) => {
                for cell in rows.iter().flatten() {
                    for paragraph in &cell.paragraphs {
                        note_fields(paragraph, &mut used);
                    }
                }
            }
            _ => {}
        }
    }
    for key in open.aside_fields() {
        note_field(key, &mut used);
    }
    used.truncate(MAX_STUDIO_COLUMNS);
    used
}

impl Open {
    /// The merge fields of the headers and footers, as the writer of the letters finds them.
    /// Nothing here changes a header or a footer, and the panel asks after every letter that
    /// is typed, so the file is made for this only once.
    fn aside_fields(&self) -> &[String] {
        if self.format != LocalFormat::Docx {
            return &[];
        }
        if let Some(fields) = self.aside_fields.get() {
            return fields;
        }
        let Ok(letter) = self.saved() else {
            return &[];
        };
        self.aside_fields.get_or_init(|| {
            let found = discover(&letter).unwrap_or_default().into_iter();
            found
                .filter(|(_, places)| places.iter().any(|place| *place != Place::Body))
                .map(|(key, _)| key)
                .collect()
        })
    }
}

impl NososAdapter {
    pub(super) fn merge_ask(
        &mut self,
        ask: &StudioAsk,
        bytes: &[u8],
    ) -> Result<StudioView, WebErrorCode> {
        let open = self.rich.as_ref().ok_or(WebErrorCode::Unsupported)?;
        match *ask {
            StudioAsk::Merge => {}
            StudioAsk::Recipients { tabs, .. } => {
                let kind = if tabs { "tsv" } else { "csv" };
                let recipients = Recipients::read(bytes, kind).map_err(merge_error)?;
                let rows = recipients.matching("");
                self.recipients = Some(List { recipients, rows });
            }
            StudioAsk::Recipient { index, arabic } => {
                let list = self.recipients.as_ref().ok_or(WebErrorCode::Conflict)?;
                let row = *(list.rows.get(index as usize)).ok_or(WebErrorCode::Conflict)?;
                let values = list
                    .recipients
                    .headers
                    .iter()
                    .take(MAX_STUDIO_COLUMNS)
                    .map(|key| list.recipients.value(row, key, arabic))
                    .map(|value| value.map(|text| clipped(&text, MAX_STUDIO_NAME_BYTES)))
                    .collect::<Result<_, _>>()
                    .map_err(merge_error)?;
                return Ok(StudioView::Recipient { index, values });
            }
            _ => return Err(WebErrorCode::Unsupported),
        }
        let list = self.recipients.as_ref();
        Ok(StudioView::Merge {
            columns: list.map_or_else(Vec::new, |list| {
                let headers = list.recipients.headers.iter();
                headers.take(MAX_STUDIO_COLUMNS).cloned().collect()
            }),
            rows: list.map_or(0, |list| list.rows.len() as u32),
            used: fields_of(open),
        })
    }

    pub(super) fn merge_letters(
        &mut self,
        first: u32,
        count: u32,
        arabic: bool,
    ) -> Result<Vec<u8>, WebErrorCode> {
        let open = self.rich.as_ref().ok_or(WebErrorCode::Unsupported)?;
        // The letters are a Word document, like the letter itself.
        if open.format != LocalFormat::Docx || !open.editable {
            return Err(WebErrorCode::Unsupported);
        }
        let list = self.recipients.as_ref().ok_or(WebErrorCode::Conflict)?;
        let rows: Vec<usize> = list
            .rows
            .iter()
            .copied()
            .skip(first as usize)
            .take(count as usize)
            .collect();
        if rows.is_empty() {
            return Err(WebErrorCode::Conflict);
        }
        let letter = open.saved().map_err(|_| WebErrorCode::UnsafeExport)?;
        letters(&letter, &list.recipients, &rows, arabic).map_err(merge_error)
    }
}
