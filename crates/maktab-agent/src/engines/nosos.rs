//! Word documents (`.docx`) with the Nosos engine.
use super::{
    byte_at, decode, encode, invalid, is_arabic, locked, missing, not_kept, reads_rtl, too_large,
    unit, unreadable, unsupported, Hits, Reply,
};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use maktab_protocol::agents::{
    hex_color, parse_hex_color, shorten, AgentError, AgentErrorCode, Axis, ChangeEffect,
    CommentTarget, DocumentItem, EngineEdit, NososMutation, NososSeed, NososStylePatch,
    NososStyleTarget, PartRange, RevertStep, SeedList, SeedParagraph, StylePatch, TargetPath,
    UnitChange, UnitDigest, OUTLINE_CHARS,
};
use nosos_core::{
    edit::{DocPos, DocRange, EditSession, ParaFormatPatch, Pitch, RunFormatPatch},
    write::write_docx,
    Block, Border, BorderStyle, Cell, Change, Document, ErrorKind, Format, Paragraph, Run,
};
use serde::{Deserialize, Serialize};
use std::fmt::Write as _;
use std::sync::Arc;

/// Most blocks one style change may cover, because each keeps its old look.
const MAX_STYLED: usize = 500;

/// What undo needs to put a place back.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Before {
    /// The old text of a paragraph with one look.
    Text(String),
    /// Whole old blocks.
    Blocks(Snapshot),
    /// The old paragraphs of a table cell.
    Cell(Snapshot),
}

/// Blocks as a small document of their own.
#[derive(Serialize, Deserialize)]
struct Snapshot {
    docx: String,
    blocks: usize,
    /// The list and level of each paragraph, in order.
    lists: Vec<(String, usize)>,
}

fn failed(message: &'static str) -> AgentError {
    match nosos_core::error_kind(message) {
        ErrorKind::Limit => too_large(),
        _ => unsupported("the document can't take this change"),
    }
}

fn open(bytes: &[u8]) -> Reply<Document> {
    nosos_core::parse(bytes).map_err(|message| match nosos_core::error_kind(message) {
        ErrorKind::Limit => too_large(),
        _ => unreadable(),
    })
}

/// Open for writing. The second value says whether the file records changes; an agent's change
/// is recorded by Maktab instead, so the switch is off while it is made.
fn open_to_edit(bytes: &[u8]) -> Reply<(Document, bool)> {
    let mut doc = open(bytes)?;
    if doc.editing_restricted() || doc.is_signed() {
        return Err(locked("the document is protected or signed"));
    }
    if doc.incomplete() {
        return Err(too_large());
    }
    let tracked = std::mem::take(&mut doc.track_changes);
    Ok((doc, tracked))
}

/// Write, read back and compare.
fn save(mut doc: Document, tracked: bool) -> Reply<Vec<u8>> {
    doc.track_changes = tracked;
    let bytes = write_docx(&doc).map_err(failed)?;
    let back = open(&bytes)?;
    let texts = |doc: &Document| doc.blocks.iter().map(block_text).collect::<Vec<_>>();
    if texts(&doc) == texts(&back) {
        Ok(bytes)
    } else {
        Err(not_kept())
    }
}

fn with_session<T>(
    doc: &mut Document,
    act: impl FnOnce(&mut EditSession) -> Result<T, &'static str>,
) -> Reply<T> {
    let mut session = EditSession::from_document(std::mem::take(doc));
    let done = act(&mut session).map_err(failed);
    *doc = session.document().clone();
    done
}

/// The words a reader sees, without list markers and deleted text.
fn paragraph_text(paragraph: &Paragraph) -> String {
    paragraph
        .runs
        .iter()
        .filter(|r| !r.format.generated_marker && r.format.change != Some(Change::Deletion))
        .map(|r| r.text.as_str())
        .collect()
}

fn cell_text(cell: &Cell) -> String {
    let paragraphs: Vec<String> = cell.paragraphs.iter().map(paragraph_text).collect();
    paragraphs.join("\n")
}

fn block_text(block: &Block) -> String {
    match block {
        Block::Paragraph(paragraph) => paragraph_text(paragraph),
        Block::Table(rows) => {
            let rows = rows.iter().map(|row| {
                let cells: Vec<String> = row.iter().map(cell_text).collect();
                cells.join("\t")
            });
            format!("\u{1}{}", rows.collect::<Vec<_>>().join("\n"))
        }
        Block::Break => "\u{c}".to_owned(),
    }
}

fn marker_len(paragraph: &Paragraph) -> usize {
    let marks = paragraph.runs.iter();
    marks
        .take_while(|r| r.format.generated_marker)
        .map(|r| r.text.len())
        .sum()
}

/// Tracked changes of a person stay a person's to settle.
fn settled(paragraph: &Paragraph) -> Reply<()> {
    if paragraph.runs.iter().any(|r| r.format.change.is_some()) {
        Err(locked("this text has tracked changes or comments in it"))
    } else {
        Ok(())
    }
}

/// Whether a paragraph can live in a document of its own.
fn portable(paragraph: &Paragraph) -> bool {
    !paragraph.format.undrawn
        && paragraph.format.graphics.is_none()
        && paragraph.runs.iter().all(|r| {
            let f = &r.format;
            r.picture.is_none()
                && f.object == 0
                && f.control == 0
                && f.simple_field == 0
                && f.complex_field == 0
                && f.field.is_none()
                && f.reference.is_none()
                && f.note.is_none()
                && f.equation.is_none()
                && f.ruby.is_none()
                && f.change.is_none()
                && !f.hidden
                && !f.comment_reference
        })
}

fn paragraphs(blocks: &[Block]) -> Vec<&Paragraph> {
    let mut all = Vec::new();
    for block in blocks {
        match block {
            Block::Paragraph(paragraph) => all.push(&**paragraph),
            Block::Table(rows) => {
                all.extend(rows.iter().flatten().flat_map(|cell| &cell.paragraphs));
            }
            Block::Break => {}
        }
    }
    all
}

/// Forget where a paragraph was in the file it came from.
fn detach(paragraph: &mut Paragraph) {
    let clean = |f: &mut Format| {
        f.source = 0;
        f.inner = 0;
        f.run = 0;
        f.anchors = None;
        f.bookmarks = None;
        f.under = None;
    };
    clean(&mut paragraph.format);
    paragraph.format.restyled = !paragraph.format.style_id.is_empty();
    paragraph.runs.retain(|r| !r.format.generated_marker);
    for run in &mut paragraph.runs {
        clean(&mut run.format);
        run.format.restyled = !run.format.char_style.is_empty();
    }
}

/// Every paragraph, those in tables too, in the order of [`paragraphs`].
fn paragraphs_mut(blocks: &mut [Block]) -> Vec<&mut Paragraph> {
    let mut all = Vec::new();
    for block in blocks {
        match block {
            Block::Paragraph(paragraph) => all.push(&mut **paragraph),
            Block::Table(rows) => {
                for cell in rows.iter_mut().flatten() {
                    cell.origin = Default::default();
                    all.extend(cell.paragraphs.iter_mut());
                }
            }
            Block::Break => {}
        }
    }
    all
}

/// Keep blocks as a small document, or `None` when that would lose something.
fn snapshot(doc: &Document, blocks: &[Block]) -> Option<Snapshot> {
    let all = paragraphs(blocks);
    if blocks.iter().any(|b| matches!(b, Block::Break)) || !all.iter().all(|p| portable(p)) {
        return None;
    }
    let lists = all
        .iter()
        .map(|p| (p.format.list.to_string(), p.format.level))
        .collect();
    let mut small = EditSession::new_blank(false).document().clone();
    small.blocks = blocks.to_vec();
    for paragraph in paragraphs_mut(&mut small.blocks) {
        detach(paragraph);
        paragraph.format.list = Arc::default();
    }
    // A table needs a paragraph after it.
    small.blocks.push(Block::Paragraph(Box::default()));
    small.styles = doc.styles.clone();
    small.directed_runs = doc.directed_runs;
    let bytes = write_docx(&small).ok()?;
    let back = nosos_core::parse(&bytes).ok()?;
    let same = back.blocks.len() >= blocks.len()
        && blocks
            .iter()
            .zip(&back.blocks)
            .all(|(old, new)| block_text(old) == block_text(new));
    same.then(|| Snapshot {
        docx: STANDARD.encode(bytes),
        blocks: blocks.len(),
        lists,
    })
}

/// The blocks of a snapshot, with the list and level each paragraph had.
fn restore(snapshot: &Snapshot) -> Reply<Vec<Block>> {
    let lost = || AgentError::new(AgentErrorCode::NotReversible);
    let bytes = STANDARD.decode(&snapshot.docx).map_err(|_| lost())?;
    let mut blocks = open(&bytes)?.blocks;
    if blocks.len() < snapshot.blocks {
        return Err(lost());
    }
    blocks.truncate(snapshot.blocks);
    for paragraph in paragraphs_mut(&mut blocks) {
        detach(paragraph);
    }
    for block in &mut blocks {
        // A paragraph of the body gets its list from the editor, which numbers it again.
        if matches!(block, Block::Table(_)) {
            name_lists(paragraphs_mut(std::slice::from_mut(block)), &snapshot.lists);
        }
    }
    Ok(blocks)
}

fn name_lists(paragraphs: Vec<&mut Paragraph>, lists: &[(String, usize)]) {
    for (paragraph, (list, level)) in paragraphs.into_iter().zip(lists) {
        paragraph.format.list = list.as_str().into();
        paragraph.format.level = *level;
    }
}

/// Put paragraphs back in the lists they were in.
fn relist(doc: &mut Document, at: usize, blocks: &[Block], snapshot: &Snapshot) -> Reply<()> {
    let mut lists = snapshot.lists.iter();
    for (offset, block) in blocks.iter().enumerate() {
        let count = paragraphs(std::slice::from_ref(block)).len();
        let own: Vec<_> = lists.by_ref().take(count).collect();
        if let (Block::Paragraph(_), Some((list, level))) = (block, own.first()) {
            if !list.is_empty() && list != "0" {
                let patch = ParaFormatPatch {
                    list: Some(list.as_str().into()),
                    level: Some(*level),
                    ..ParaFormatPatch::default()
                };
                let block = at + offset;
                with_session(doc, |s| s.apply_paragraph_format(block, block, &patch))?;
            }
        }
    }
    Ok(())
}

/// Whether every word of a paragraph has the same look, so old text alone restores it.
fn uniform(paragraph: &Paragraph) -> bool {
    let mut looks = paragraph
        .runs
        .iter()
        .filter(|r| !r.format.generated_marker)
        .map(|r| run_look(&r.format));
    let first = looks.next();
    first.is_some() && looks.all(|look| Some(look) == first)
}

fn insert_blocks(doc: &mut Document, at: usize, blocks: Vec<Block>) {
    let count = blocks.len();
    doc.blocks.splice(at..at, blocks);
    for (end, _) in &mut doc.sections {
        if *end >= at {
            *end += count;
        }
    }
}

fn remove_blocks(doc: &mut Document, at: usize, count: usize) {
    doc.blocks.drain(at..at + count);
    for (end, _) in &mut doc.sections {
        if *end >= at + count {
            *end -= count;
        } else if *end > at {
            *end = at;
        }
    }
    doc.sections.retain(|(end, _)| *end > 0);
}

/// Word joins neighbouring tables, and a document ends with a paragraph.
fn well_formed(doc: &Document) -> bool {
    let table = |block: &Block| matches!(block, Block::Table(_));
    !doc.blocks.is_empty()
        && !doc.blocks.last().is_some_and(table)
        && !doc.blocks.windows(2).any(|pair| pair.iter().all(table))
}

fn paragraph_at(doc: &Document, at: u32) -> Reply<&Paragraph> {
    match doc.blocks.get(at as usize) {
        Some(Block::Paragraph(paragraph)) => Ok(paragraph),
        Some(_) => Err(invalid("this block isn't a paragraph")),
        None => Err(missing("there is no such paragraph")),
    }
}

/// The block and size of the table with this number.
fn table_at(doc: &Document, table: u32) -> Reply<(usize, &Vec<Vec<Cell>>)> {
    doc.blocks
        .iter()
        .enumerate()
        .filter_map(|(at, block)| match block {
            Block::Table(rows) => Some((at, rows)),
            _ => None,
        })
        .nth(table as usize)
        .ok_or_else(|| missing("there is no such table"))
}

fn block_path(at: usize) -> TargetPath {
    TargetPath::new(Axis::Block, at as u32)
}

fn cell_path(block: usize, row: usize, col: usize) -> TargetPath {
    block_path(block)
        .at(Axis::Row, row as u32)
        .at(Axis::Col, col as u32)
}

/// Replace the text of a paragraph between two byte positions. Text that stays keeps its look.
fn replace_text(doc: &mut Document, at: usize, from: usize, to: usize, text: &str) -> Reply<()> {
    let Some(Block::Paragraph(paragraph)) = doc.blocks.get(at) else {
        return Err(missing("there is no such paragraph"));
    };
    let mark = marker_len(paragraph);
    let own = paragraph_text(paragraph);
    let old = &own[from..to];
    let head: usize = old
        .chars()
        .zip(text.chars())
        .take_while(|(a, b)| a == b)
        .map(|(c, _)| c.len_utf8())
        .sum();
    let tail: usize = old[head..]
        .chars()
        .rev()
        .zip(text[head..].chars().rev())
        .take_while(|(a, b)| a == b)
        .map(|(c, _)| c.len_utf8())
        .sum();
    let range = DocRange {
        anchor: DocPos::new(at, mark + from + head),
        focus: DocPos::new(at, mark + to - tail),
    };
    let new = &text[head..text.len() - tail];
    with_session(doc, |s| s.replace_selection(range, new, None).map(|_| ()))
}

fn one_line(text: &str) -> Reply<()> {
    if text.contains(['\n', '\r']) {
        Err(invalid("this text must be one paragraph"))
    } else {
        Ok(())
    }
}

fn changed_text(
    doc: &mut Document,
    at: u32,
    from: usize,
    to: usize,
    text: &str,
) -> Reply<Vec<UnitChange>> {
    one_line(text)?;
    let paragraph = paragraph_at(doc, at)?;
    settled(paragraph)?;
    let own = paragraph_text(paragraph);
    if &own[from..to] == text {
        return Ok(Vec::new());
    }
    let place = at as usize;
    let before = if uniform(paragraph) {
        Some(Before::Text(own))
    } else {
        snapshot(doc, &doc.blocks[place..=place]).map(Before::Blocks)
    };
    replace_text(doc, place, from, to, text)?;
    let mut change = UnitChange::new(block_path(place), ChangeEffect::Changed);
    if let Some(before) = before {
        change = change.with_before(encode(&before)?);
    }
    Ok(vec![change])
}

fn empty_paragraph(rtl: bool, like: Option<&Paragraph>) -> Block {
    Block::Paragraph(Box::new(Paragraph {
        format: Format {
            spacing: like.map_or([None; 3], |p| p.format.spacing),
            bidi: Some(rtl),
            rtl,
            ..Format::default()
        },
        runs: Vec::new(),
    }))
}

/// A body paragraph near `at`, for the spacing of new text.
fn neighbour(doc: &Document, at: usize) -> Option<&Paragraph> {
    let before = doc.blocks[..at.min(doc.blocks.len())].iter().rev();
    before.chain(&doc.blocks).find_map(|block| match block {
        Block::Paragraph(paragraph) if paragraph.format.heading == 0 => Some(&**paragraph),
        _ => None,
    })
}

fn direction(doc: &Document, text: &str) -> bool {
    reads_rtl(text)
        .or(doc.section.rtl)
        .unwrap_or_else(|| text.chars().any(is_arabic))
}

/// Insert paragraphs before block `at`, one for each line.
fn insert_text(
    doc: &mut Document,
    at: usize,
    text: &str,
    heading: Option<u8>,
    rtl: Option<bool>,
) -> Reply<usize> {
    if heading.is_some_and(|level| level > 6) {
        return Err(invalid("heading levels are 0 to 6"));
    }
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let lines: Vec<&str> = text.split('\n').collect();
    for (offset, line) in lines.iter().enumerate() {
        let rtl = rtl.unwrap_or_else(|| direction(doc, line));
        let block = empty_paragraph(rtl, neighbour(doc, at));
        insert_blocks(doc, at + offset, vec![block]);
    }
    let last = at + lines.len() - 1;
    with_session(doc, |s| {
        for (offset, line) in lines.iter().enumerate() {
            let start = DocPos::new(at + offset, 0);
            let range = DocRange {
                anchor: start,
                focus: start,
            };
            if !line.is_empty() {
                s.replace_selection(range, line, None)?;
            }
        }
        if let Some(level) = heading.filter(|level| *level > 0) {
            let patch = ParaFormatPatch {
                heading: Some(level),
                ..ParaFormatPatch::default()
            };
            s.apply_paragraph_format(at, last, &patch)?;
        }
        Ok(())
    })?;
    Ok(lines.len())
}

fn table_block(doc: &Document, rows: &[Vec<String>]) -> Reply<Block> {
    let cols = rows.first().map_or(0, Vec::len);
    if cols == 0 || cols > 63 || rows.len() > 500 || rows.iter().any(|row| row.len() != cols) {
        return Err(invalid("a table needs rows of the same length"));
    }
    let line = Border {
        color: [180, 180, 180],
        width: 0.5,
        space: 0.,
        style: BorderStyle::Single,
    };
    let sample = rows.iter().flatten().find_map(|text| reads_rtl(text));
    let mirrored = sample.or(doc.section.rtl).unwrap_or(false);
    let cell = |column: usize, text: &String| {
        let rtl = reads_rtl(text).unwrap_or(mirrored);
        let paragraph = |line: &str| Paragraph {
            format: Format {
                bidi: Some(rtl),
                rtl,
                ..Format::default()
            },
            runs: if line.is_empty() {
                Vec::new()
            } else {
                vec![Run {
                    text: line.to_owned(),
                    format: Format {
                        rtl,
                        ..Format::default()
                    },
                    picture: None,
                }]
            },
        };
        Cell {
            column,
            mirrored,
            span: 1,
            rows: 1,
            border: Some(line.color),
            sides: [Some(line); 4],
            paragraphs: text.split('\n').map(paragraph).collect(),
            ..Cell::default()
        }
    };
    let rows = rows
        .iter()
        .map(|row| {
            row.iter()
                .enumerate()
                .map(|(c, text)| cell(c, text))
                .collect()
        })
        .collect();
    Ok(Block::Table(rows))
}

/// Insert a table before block `at`, with a paragraph after it at the end of the document.
fn insert_table(doc: &mut Document, at: usize, rows: &[Vec<String>]) -> Reply<usize> {
    let mut blocks = vec![table_block(doc, rows)?];
    if at == doc.blocks.len() {
        let rtl = doc.section.rtl.unwrap_or(false);
        blocks.push(empty_paragraph(rtl, neighbour(doc, at)));
    }
    let count = blocks.len();
    insert_blocks(doc, at, blocks);
    if well_formed(doc) {
        Ok(count)
    } else {
        Err(invalid("put a paragraph between two tables"))
    }
}

pub(super) fn create(seed: &NososSeed) -> Reply<Vec<u8>> {
    let texts = seed.paragraphs.iter().flat_map(|p| {
        let runs = p.runs.iter().map(|r| r.text.as_str());
        runs.chain([p.text.as_str()])
    });
    let cells = seed.tables.iter().flat_map(|t| &t.rows).flatten();
    let rtl = seed
        .paragraphs
        .iter()
        .find_map(|p| p.rtl)
        .or_else(|| texts.chain(cells.map(String::as_str)).find_map(reads_rtl))
        .unwrap_or(false);
    if seed.paragraphs.len() > 5_000 || seed.tables.len() > 200 {
        return Err(too_large());
    }
    let mut doc = EditSession::new_blank(rtl).document().clone();
    let mut at = 0;
    for paragraph in &seed.paragraphs {
        at += seed_paragraph(&mut doc, at, paragraph)?;
    }
    for table in &seed.tables {
        if at > 0 && matches!(doc.blocks[at - 1], Block::Table(_)) {
            insert_blocks(&mut doc, at, vec![empty_paragraph(rtl, None)]);
            at += 1;
        }
        let block = table_block(&doc, &table.rows)?;
        insert_blocks(&mut doc, at, vec![block]);
        at += 1;
    }
    // The blank document's own paragraph stays only where it is needed.
    if at > 0 && !matches!(doc.blocks[at - 1], Block::Table(_)) {
        remove_blocks(&mut doc, at, 1);
    }
    save(doc, false)
}

fn seed_paragraph(doc: &mut Document, at: usize, seed: &SeedParagraph) -> Reply<usize> {
    let text: String = if seed.runs.is_empty() {
        seed.text.clone()
    } else {
        seed.runs.iter().map(|r| r.text.as_str()).collect()
    };
    let count = insert_text(doc, at, &text, Some(seed.heading_level), seed.rtl)?;
    if count == 1 {
        let mut from = 0;
        for run in &seed.runs {
            let range = DocRange {
                anchor: DocPos::new(at, from),
                focus: DocPos::new(at, from + run.text.len()),
            };
            from += run.text.len();
            let on = |set: bool| set.then_some(true);
            let patch = RunFormatPatch {
                bold: on(run.bold),
                italic: on(run.italic),
                underline: on(run.underline),
                ..RunFormatPatch::default()
            };
            with_session(doc, |s| s.apply_run_format(range, &patch))?;
        }
    }
    if let Some(list) = seed.list {
        let patch = ParaFormatPatch {
            list: Some(match list {
                SeedList::Bullet => "bullet".into(),
                SeedList::Number => "decimal".into(),
            }),
            ..ParaFormatPatch::default()
        };
        with_session(doc, |s| {
            s.apply_paragraph_format(at, at + count - 1, &patch)
        })?;
    }
    Ok(count)
}

/// The items of a document. Each table also gets its number.
fn items(doc: &Document, from: usize, to: usize, full: bool) -> Vec<DocumentItem> {
    let mut items = Vec::new();
    let mut table = 0;
    for (at, block) in doc.blocks.iter().enumerate() {
        let wanted = (from..=to).contains(&at);
        match block {
            Block::Paragraph(paragraph) if wanted => {
                let text = paragraph_text(paragraph);
                let text = if full {
                    text
                } else {
                    shorten(&text, OUTLINE_CHARS)
                };
                let heading = paragraph.format.heading;
                let kind = if heading > 0 { "heading" } else { "paragraph" };
                let mut item = DocumentItem::new(block_path(at), kind, text);
                item.level = heading;
                items.push(item);
            }
            Block::Table(rows) => {
                if wanted {
                    let first = rows.first().map_or_else(Vec::new, |row| {
                        row.iter().map(cell_text).collect::<Vec<_>>()
                    });
                    let text = shorten(&first.join(" | "), OUTLINE_CHARS);
                    let mut item = DocumentItem::new(block_path(at), "table", text);
                    item.id = Some(table);
                    let cols = rows.iter().map(Vec::len).max().unwrap_or(0);
                    item.size = Some((rows.len() as f32, cols as f32));
                    items.push(item);
                    if full {
                        for (r, row) in rows.iter().enumerate() {
                            for (c, cell) in row.iter().enumerate() {
                                let path = cell_path(at, r, c);
                                items.push(DocumentItem::new(path, "cell", cell_text(cell)));
                            }
                        }
                    }
                }
                table += 1;
            }
            Block::Break if wanted => items.push(DocumentItem::new(block_path(at), "break", "")),
            _ => {}
        }
    }
    items
}

pub(super) fn outline(bytes: &[u8]) -> Reply<Vec<DocumentItem>> {
    let doc = open(bytes)?;
    Ok(items(&doc, 0, usize::MAX, false))
}

pub(super) fn read(bytes: &[u8], part: &PartRange) -> Reply<Vec<DocumentItem>> {
    let PartRange::Blocks {
        start_block,
        end_block,
    } = part
    else {
        return Err(invalid("read a range of blocks from this document"));
    };
    let doc = open(bytes)?;
    Ok(items(
        &doc,
        *start_block as usize,
        *end_block as usize,
        true,
    ))
}

pub(super) fn search(bytes: &[u8], hits: &mut Hits) -> Reply<()> {
    let doc = open(bytes)?;
    for (at, block) in doc.blocks.iter().enumerate() {
        match block {
            Block::Paragraph(paragraph) => {
                hits.look_in(&block_path(at), &paragraph_text(paragraph));
            }
            Block::Table(rows) => {
                for (r, row) in rows.iter().enumerate() {
                    for (c, cell) in row.iter().enumerate() {
                        hits.look_in(&cell_path(at, r, c), &cell_text(cell));
                    }
                }
            }
            Block::Break => {}
        }
    }
    Ok(())
}

pub(super) fn locate(bytes: &[u8], target: &CommentTarget) -> Reply<TargetPath> {
    let CommentTarget::Text {
        block_index,
        start_char,
        end_char,
    } = target
    else {
        return Err(invalid("comment on text in this document"));
    };
    let doc = open(bytes)?;
    let Some(block) = doc.blocks.get(*block_index as usize) else {
        return Err(missing("there is no such block"));
    };
    let length = block_text(block).chars().count() as u32;
    if start_char > end_char || *end_char > length {
        return Err(invalid("the characters are outside the text"));
    }
    Ok(block_path(*block_index as usize))
}

pub(super) fn change(bytes: &[u8], edit: &NososMutation) -> Reply<EngineEdit> {
    let (mut doc, tracked) = open_to_edit(bytes)?;
    let changes = match edit {
        NososMutation::InsertParagraph {
            index,
            text,
            heading_level,
            rtl,
        } => {
            let at = *index as usize;
            if at > doc.blocks.len() {
                return Err(missing("the place is after the end"));
            }
            let count = insert_text(&mut doc, at, text, *heading_level, *rtl)?;
            vec![UnitChange::new(block_path(at), ChangeEffect::Created).moving(count as u32)]
        }
        NososMutation::ReplaceParagraphText {
            block_index,
            expected_snippet,
            new_text,
        } => {
            let own = paragraph_text(paragraph_at(&doc, *block_index)?);
            if expected_snippet
                .as_ref()
                .is_some_and(|snippet| !own.contains(snippet.as_str()))
            {
                return Err(invalid("the paragraph doesn't hold expected_snippet"));
            }
            changed_text(&mut doc, *block_index, 0, own.len(), new_text)?
        }
        NososMutation::ReplaceSpan {
            block_index,
            start_char,
            end_char,
            new_text,
        } => {
            let own = paragraph_text(paragraph_at(&doc, *block_index)?);
            let (Some(from), Some(to)) = (byte_at(&own, *start_char), byte_at(&own, *end_char))
            else {
                return Err(invalid("the characters are outside the text"));
            };
            if from > to {
                return Err(invalid("the start is after the end"));
            }
            changed_text(&mut doc, *block_index, from, to, new_text)?
        }
        NososMutation::DeleteParagraph { block_index } => {
            settled(paragraph_at(&doc, *block_index)?)?;
            let at = *block_index as usize;
            let before = snapshot(&doc, &doc.blocks[at..=at]);
            remove_blocks(&mut doc, at, 1);
            if !well_formed(&doc) {
                return Err(invalid("a paragraph is needed here"));
            }
            let mut change = UnitChange::new(block_path(at), ChangeEffect::Removed).moving(1);
            if let Some(before) = before {
                change = change.with_before(encode(&Before::Blocks(before))?);
            }
            vec![change]
        }
        NososMutation::InsertTable { index, rows } => {
            let at = *index as usize;
            if at > doc.blocks.len() {
                return Err(missing("the place is after the end"));
            }
            let count = insert_table(&mut doc, at, rows)?;
            vec![UnitChange::new(block_path(at), ChangeEffect::Created).moving(count as u32)]
        }
        NososMutation::SetTableCell {
            table_index,
            row,
            col,
            text,
        } => {
            let (block, rows) = table_at(&doc, *table_index)?;
            let (row, col) = (*row as usize, *col as usize);
            let Some(cell) = rows.get(row).and_then(|cells| cells.get(col)) else {
                return Err(missing("there is no such cell"));
            };
            cell.paragraphs.iter().try_for_each(settled)?;
            if cell_text(cell) == *text {
                Vec::new()
            } else {
                one_line(text)?;
                let before = cell_snapshot(&doc, cell);
                with_session(&mut doc, |s| s.set_cell_text(block, row, col, text))?;
                vec![cell_change(block, row, col, before)?]
            }
        }
    };
    Ok(EngineEdit {
        bytes: save(doc, tracked)?,
        changes,
        before_style: None,
    })
}

fn cell_snapshot(doc: &Document, cell: &Cell) -> Option<Snapshot> {
    let blocks: Vec<Block> = cell
        .paragraphs
        .iter()
        .map(|p| Block::Paragraph(Box::new(p.clone())))
        .collect();
    snapshot(doc, &blocks)
}

fn cell_change(
    block: usize,
    row: usize,
    col: usize,
    before: Option<Snapshot>,
) -> Reply<UnitChange> {
    let change = UnitChange::new(cell_path(block, row, col), ChangeEffect::Changed);
    match before {
        Some(before) => Ok(change.with_before(encode(&Before::Cell(before))?)),
        None => Ok(change),
    }
}

fn colour(text: &Option<String>) -> Reply<Option<Option<[u8; 3]>>> {
    match text.as_deref() {
        None => Ok(None),
        Some("none" | "auto") => Ok(Some(None)),
        Some(text) => match parse_hex_color(text) {
            Some(color) => Ok(Some(Some(color))),
            None => Err(invalid("colours are #RRGGBB")),
        },
    }
}

fn points(value: Option<f32>, from: f32, to: f32) -> Reply<Option<f32>> {
    match value {
        Some(value) if !(from..=to).contains(&value) => Err(invalid("a size is out of range")),
        value => Ok(value),
    }
}

fn run_patch(patch: &NososStylePatch) -> Reply<RunFormatPatch> {
    let font: Option<Arc<str>> = patch.font_family.as_deref().map(Into::into);
    if font.as_ref().is_some_and(|f| f.is_empty() || f.len() > 100) {
        return Err(invalid("the font name is empty or too long"));
    }
    Ok(RunFormatPatch {
        bold: patch.bold,
        italic: patch.italic,
        underline: patch.underline,
        strike: patch.strikethrough,
        cs_font: font.clone(),
        font,
        size: points(patch.font_size_pt, 1., 400.)?,
        color: colour(&patch.text_color_hex)?,
        highlight: colour(&patch.highlight_color_hex)?,
        ..RunFormatPatch::default()
    })
}

fn para_patch(patch: &NososStylePatch, text: &str) -> Reply<ParaFormatPatch> {
    if patch.heading_level.is_some_and(|level| level > 6) {
        return Err(invalid("heading levels are 0 to 6"));
    }
    Ok(ParaFormatPatch {
        heading: patch.heading_level,
        align: match patch.alignment.as_deref() {
            None => None,
            Some("start") => Some("start".into()),
            Some("end") => Some("end".into()),
            Some("center") => Some("center".into()),
            Some("justify") => Some("both".into()),
            Some(_) => return Err(invalid("alignment is start, center, end or justify")),
        },
        rtl: match patch.direction.as_deref() {
            None => None,
            Some("rtl") => Some(true),
            Some("ltr") => Some(false),
            Some("auto") => reads_rtl(text),
            Some(_) => return Err(invalid("direction is rtl, ltr or auto")),
        },
        line: points(patch.line_spacing, 0.5, 10.)?.map(Pitch::Lines),
        before: points(patch.space_before_pt, 0., 1000.)?,
        after: points(patch.space_after_pt, 0., 1000.)?,
        ..ParaFormatPatch::default()
    })
}

/// The old values of the fields a patch changes, where the document has them.
fn old_style(patch: &NososStylePatch, paragraph: &Paragraph, from: usize) -> StylePatch {
    let mut at = 0;
    let run = paragraph
        .runs
        .iter()
        .filter(|r| !r.format.generated_marker)
        .find(|r| {
            at += r.text.len();
            at > from
        });
    let format = &paragraph.format;
    let text = run.map_or(format, |r| &r.format);
    let hex = |color: Option<[u8; 3]>, none: &str| color.map_or_else(|| none.into(), hex_color);
    let mut old = NososStylePatch::new(patch.target.clone());
    old.bold = patch.bold.map(|_| text.bold);
    old.italic = patch.italic.map(|_| text.italic);
    old.underline = patch.underline.map(|_| text.underline);
    old.strikethrough = patch.strikethrough.map(|_| text.strike);
    old.font_family = patch
        .font_family
        .as_ref()
        .and((!text.font.is_empty()).then(|| text.font.to_string()));
    old.font_size_pt = patch.font_size_pt.and(text.size);
    old.text_color_hex = patch
        .text_color_hex
        .as_ref()
        .map(|_| hex(text.color, "auto"));
    old.highlight_color_hex = patch
        .highlight_color_hex
        .as_ref()
        .map(|_| hex(text.highlight, "none"));
    old.heading_level = patch.heading_level.map(|_| format.heading);
    old.alignment = patch.alignment.as_ref().map(|_| {
        match &*format.align {
            "center" => "center",
            "both" | "justify" | "distribute" => "justify",
            "end" | "right" | "physical-right" => "end",
            _ => "start",
        }
        .into()
    });
    old.direction = patch.direction.as_ref().map(|_| {
        if format.bidi.unwrap_or(format.rtl) {
            "rtl".into()
        } else {
            "ltr".into()
        }
    });
    old.line_spacing = patch.line_spacing.and(match Pitch::of(format) {
        Pitch::Lines(lines) => Some(lines),
        _ => None,
    });
    old.space_before_pt = patch
        .space_before_pt
        .map(|_| format.spacing[0].unwrap_or(0.));
    old.space_after_pt = patch
        .space_after_pt
        .map(|_| format.spacing[1].unwrap_or(0.));
    StylePatch::Nosos(old)
}

fn styled_block(doc: &Document, at: usize) -> Reply<UnitChange> {
    let change = UnitChange::new(block_path(at), ChangeEffect::Changed);
    match snapshot(doc, &doc.blocks[at..=at]) {
        Some(before) => Ok(change.with_before(encode(&Before::Blocks(before))?)),
        None => Ok(change),
    }
}

pub(super) fn style(bytes: &[u8], patch: &NososStylePatch) -> Reply<EngineEdit> {
    let (mut doc, tracked) = open_to_edit(bytes)?;
    let run = run_patch(patch)?;
    let mut changes = Vec::new();
    let mut before_style = None;
    match &patch.target {
        NososStyleTarget::ParagraphRange {
            start_block,
            end_block,
        } => {
            let (from, to) = (*start_block as usize, *end_block as usize);
            if from > to || to >= doc.blocks.len() {
                return Err(missing("there are no such paragraphs"));
            }
            if to - from >= MAX_STYLED {
                return Err(too_large());
            }
            for at in from..=to {
                let Block::Paragraph(paragraph) = &doc.blocks[at] else {
                    continue;
                };
                settled(paragraph)?;
                let para = para_patch(patch, &paragraph_text(paragraph))?;
                before_style.get_or_insert_with(|| old_style(patch, paragraph, 0));
                changes.push(styled_block(&doc, at)?);
                let length: usize = paragraph.runs.iter().map(|r| r.text.len()).sum();
                let range = DocRange {
                    anchor: DocPos::new(at, 0),
                    focus: DocPos::new(at, length),
                };
                with_session(&mut doc, |s| {
                    s.apply_run_format(range, &run)?;
                    s.apply_paragraph_format(at, at, &para)
                })?;
            }
            if changes.is_empty() {
                return Err(invalid("there is no paragraph in this range"));
            }
        }
        NososStyleTarget::TextSpan {
            block_index,
            start_char,
            end_char,
        } => {
            let paragraph = paragraph_at(&doc, *block_index)?;
            settled(paragraph)?;
            let text = paragraph_text(paragraph);
            let (Some(from), Some(to)) = (byte_at(&text, *start_char), byte_at(&text, *end_char))
            else {
                return Err(invalid("the characters are outside the text"));
            };
            if from >= to {
                return Err(invalid("the start is after the end"));
            }
            let para = para_patch(patch, &text)?;
            let at = *block_index as usize;
            before_style = Some(old_style(patch, paragraph, from));
            changes.push(styled_block(&doc, at)?);
            let mark = marker_len(paragraph);
            let range = DocRange {
                anchor: DocPos::new(at, mark + from),
                focus: DocPos::new(at, mark + to),
            };
            with_session(&mut doc, |s| {
                s.apply_run_format(range, &run)?;
                s.apply_paragraph_format(at, at, &para)
            })?;
        }
        NososStyleTarget::TableCells {
            table_index,
            start_row,
            start_col,
            end_row,
            end_col,
        } => {
            let (block, rows) = table_at(&doc, *table_index)?;
            let rows = rows.clone();
            for r in *start_row as usize..=*end_row as usize {
                for c in *start_col as usize..=*end_col as usize {
                    let Some(cell) = rows.get(r).and_then(|row| row.get(c)) else {
                        return Err(missing("there is no such cell"));
                    };
                    if changes.len() >= MAX_STYLED {
                        return Err(too_large());
                    }
                    cell.paragraphs.iter().try_for_each(settled)?;
                    if let Some(first) = cell.paragraphs.first() {
                        before_style.get_or_insert_with(|| old_style(patch, first, 0));
                    }
                    changes.push(cell_change(block, r, c, cell_snapshot(&doc, cell))?);
                    for (p, paragraph) in cell.paragraphs.iter().enumerate() {
                        let para = para_patch(patch, &paragraph_text(paragraph))?;
                        let length: usize = paragraph.runs.iter().map(|r| r.text.len()).sum();
                        let place = (block, Some((r, c, p)));
                        with_session(&mut doc, |s| {
                            if length > 0 {
                                s.format_cell_text(place, 0..length, &run)?;
                            }
                            if para.is_empty() {
                                Ok(())
                            } else {
                                s.format_cell_paragraph(place, &para)
                            }
                        })?;
                    }
                }
            }
            if changes.is_empty() {
                return Err(invalid("the start is after the end"));
            }
        }
    }
    Ok(EngineEdit {
        bytes: save(doc, tracked)?,
        changes,
        before_style,
    })
}

pub(super) fn revert(bytes: &[u8], steps: &[RevertStep]) -> Reply<Vec<u8>> {
    let (mut doc, tracked) = open_to_edit(bytes)?;
    let lost = || AgentError::new(AgentErrorCode::NotReversible);
    for step in steps {
        let at = step.target.index(Axis::Block).ok_or_else(lost)? as usize;
        let span = step.span as usize;
        match step.effect {
            ChangeEffect::Created => {
                if at + span > doc.blocks.len() {
                    return Err(lost());
                }
                remove_blocks(&mut doc, at, span);
            }
            ChangeEffect::Removed => {
                let Before::Blocks(before) = decode(step)? else {
                    return Err(lost());
                };
                let blocks = restore(&before)?;
                if at > doc.blocks.len() {
                    return Err(lost());
                }
                insert_blocks(&mut doc, at, blocks.clone());
                relist(&mut doc, at, &blocks, &before)?;
            }
            _ => match decode::<Before>(step)? {
                Before::Text(text) => {
                    let length = paragraph_text(paragraph_at(&doc, at as u32)?).len();
                    replace_text(&mut doc, at, 0, length, &text)?;
                }
                Before::Blocks(before) => {
                    let blocks = restore(&before)?;
                    if at + blocks.len() > doc.blocks.len() {
                        return Err(lost());
                    }
                    doc.blocks.splice(at..at + blocks.len(), blocks.clone());
                    relist(&mut doc, at, &blocks, &before)?;
                }
                Before::Cell(before) => {
                    let row = step.target.index(Axis::Row).ok_or_else(lost)? as usize;
                    let col = step.target.index(Axis::Col).ok_or_else(lost)? as usize;
                    let Some(Block::Table(rows)) = doc.blocks.get_mut(at) else {
                        return Err(lost());
                    };
                    let cell = rows.get_mut(row).and_then(|cells| cells.get_mut(col));
                    let cell = cell.ok_or_else(lost)?;
                    let mut blocks = restore(&before)?;
                    name_lists(paragraphs_mut(&mut blocks), &before.lists);
                    cell.paragraphs = blocks
                        .into_iter()
                        .filter_map(|block| match block {
                            Block::Paragraph(paragraph) => Some(*paragraph),
                            _ => None,
                        })
                        .collect();
                }
            },
        }
    }
    if !well_formed(&doc) {
        return Err(lost());
    }
    save(doc, tracked)
}

fn run_look(f: &Format) -> String {
    format!(
        "{}{}{}{}|{}|{:?}|{:?}|{:?}|{:?}",
        u8::from(f.bold),
        u8::from(f.italic),
        u8::from(f.underline),
        u8::from(f.strike),
        f.font,
        f.size,
        f.color,
        f.highlight,
        f.link,
    )
}

fn paragraph_look(paragraph: &Paragraph) -> String {
    let f = &paragraph.format;
    let mut look = format!(
        "{}|{}|{:?}|{}|{}|{:?}",
        f.heading,
        f.align,
        f.bidi,
        !f.list.is_empty(),
        f.level,
        f.spacing,
    );
    let mut last = String::new();
    for run in paragraph.runs.iter().filter(|r| !r.format.generated_marker) {
        let next = run_look(&run.format);
        if next != last {
            let _ = write!(look, "\u{2}{next}\u{3}");
            last = next;
        }
        look.push_str(&run.text);
        if run.picture.is_some() {
            look.push('\u{fffc}');
        }
    }
    look
}

pub(super) fn units(bytes: &[u8]) -> Reply<Vec<UnitDigest>> {
    let doc = open(bytes)?;
    let mut units = Vec::new();
    for (at, block) in doc.blocks.iter().enumerate() {
        match block {
            Block::Paragraph(paragraph) => {
                units.push(unit(block_path(at), &paragraph_look(paragraph)));
            }
            Block::Table(rows) => {
                let mut whole = String::from("table");
                let mut cells = Vec::new();
                for (r, row) in rows.iter().enumerate() {
                    for (c, cell) in row.iter().enumerate() {
                        let looks: Vec<String> =
                            cell.paragraphs.iter().map(paragraph_look).collect();
                        let look = format!("{:?}|{}", cell.fill, looks.join("\u{4}"));
                        let _ = write!(whole, "\u{5}{r},{c}{look}");
                        cells.push(unit(cell_path(at, r, c), &look));
                    }
                }
                units.push(unit(block_path(at), &whole));
                units.append(&mut cells);
            }
            Block::Break => units.push(unit(block_path(at), "break")),
        }
    }
    Ok(units)
}

pub(super) fn text_package(bytes: &[u8], markdown: bool) -> Reply<Vec<u8>> {
    let source = std::str::from_utf8(bytes)
        .map_err(|_| unreadable())?
        .trim_start_matches('\u{feff}');
    if source.contains('\0') || source.lines().take(50001).count() > 50000 {
        return Err(too_large());
    }
    let mut doc = Document::default();
    let lines = source.replace("\r\n", "\n");
    for line in lines.split(if markdown && lines.contains("\n\n") {
        "\n\n"
    } else {
        "\n"
    }) {
        let mut paragraph = Paragraph::default();
        let mut text = line;
        if markdown {
            let hashes = line.bytes().take_while(|b| *b == b'#').count();
            if (1..=6).contains(&hashes) && line[hashes..].starts_with(' ') {
                paragraph.format.heading = hashes as u8;
                text = &line[hashes + 1..];
            } else if let Some(item) = line.strip_prefix("- ") {
                paragraph.format.list = "bullet".into();
                text = item;
            }
        }
        let mut format = Format::default();
        let mut part = String::new();
        let mut chars = text.chars().peekable();
        while let Some(c) = chars.next() {
            if markdown && c == '\\' {
                part.push(chars.next().unwrap_or(c));
            } else if markdown && c == '*' {
                if !part.is_empty() {
                    paragraph.runs.push(Run {
                        text: std::mem::take(&mut part),
                        format: format.clone(),
                        picture: None,
                    });
                }
                if chars.next_if_eq(&'*').is_some() {
                    format.bold = !format.bold;
                } else {
                    format.italic = !format.italic;
                }
            } else {
                part.push(c);
            }
        }
        paragraph.runs.push(Run {
            text: part,
            format,
            picture: None,
        });
        doc.blocks.push(Block::Paragraph(Box::new(paragraph)));
    }
    write_docx(&doc).map_err(failed)
}

pub(super) fn converted(bytes: &[u8], ext: &str) -> Reply<Vec<u8>> {
    use nosos_core::write::{export_text, write_odt, ExportFormat};
    let doc = open(bytes)?;
    if ext == "odt" {
        return write_odt(&doc).map_err(failed);
    }
    let format = if ext == "md" {
        ExportFormat::Markdown
    } else {
        ExportFormat::PlainText
    };
    export_text(&doc, format)
        .map(String::into_bytes)
        .map_err(failed)
}
