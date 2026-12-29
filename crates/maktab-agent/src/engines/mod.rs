//! The five document engines behind one byte-buffer interface.
//!
//! Every write is read back with the engine before it is returned, and undone once on a copy.
//! A file that the engine can't read back the same way is refused, so a document is never
//! damaged quietly.
use maktab_protocol::{
    agents::{
        AgentError, AgentErrorCode, CommentTarget, ContentMutation, DocumentEngine, DocumentItem,
        DocumentSeed, EngineEdit, PartRange, RevertStep, SearchHit, StylePatch, TargetPath,
        UnitDigest, WathaeqMutation,
    },
    search::{find_literal_byte_ranges, fold_query},
    AppType,
};
use serde::{de::DeserializeOwned, Serialize};
use sha2::{Digest, Sha256};

mod jadawel;
mod nosos;
mod rosoom;
mod shara2e7;
mod wathaeq;

pub(crate) type Reply<T> = Result<T, AgentError>;

/// Files above this size are not opened.
pub(crate) const MAX_FILE_BYTES: usize = 64 * 1024 * 1024;
/// Documents with more places than this are watched as a whole.
const MAX_UNITS: usize = 20_000;

/// SHA-256 of a byte string.
pub fn sha256(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

pub(crate) fn invalid(hint: &'static str) -> AgentError {
    AgentError::hinted(AgentErrorCode::InvalidRequest, hint)
}

pub(crate) fn unsupported(hint: &'static str) -> AgentError {
    AgentError::hinted(AgentErrorCode::Unsupported, hint)
}

pub(crate) fn missing(hint: &'static str) -> AgentError {
    AgentError::hinted(AgentErrorCode::NotFound, hint)
}

pub(crate) fn locked(hint: &'static str) -> AgentError {
    AgentError::hinted(AgentErrorCode::Locked, hint)
}

pub(crate) fn unreadable() -> AgentError {
    AgentErrorCode::Unreadable.into()
}

pub(crate) fn too_large() -> AgentError {
    AgentErrorCode::TooLarge.into()
}

/// The written file doesn't hold what was asked for.
pub(crate) fn not_kept() -> AgentError {
    unsupported("the file format can't keep this change")
}

/// Turn a restore payload into text.
pub(crate) fn encode<T: Serialize>(before: &T) -> Reply<String> {
    serde_json::to_string(before).map_err(|_| AgentErrorCode::Internal.into())
}

/// Read a restore payload that this engine wrote.
pub(crate) fn decode<T: DeserializeOwned>(step: &RevertStep) -> Reply<T> {
    step.before
        .as_deref()
        .and_then(|before| serde_json::from_str(before).ok())
        .ok_or_else(|| AgentErrorCode::NotReversible.into())
}

/// A short digest of what a place holds.
pub(crate) fn unit(target: TargetPath, look: &str) -> UnitDigest {
    let digest = sha256(look.as_bytes());
    UnitDigest {
        target,
        digest: maktab_protocol::agents::hex(&digest[..12]),
        also: Vec::new(),
    }
}

/// The byte position of a character, or `None` after the end.
pub(crate) fn byte_at(text: &str, character: u32) -> Option<usize> {
    let mut places = text.char_indices().map(|(at, _)| at).chain([text.len()]);
    places.nth(character as usize)
}

/// Whether a text reads from right to left, from its first letter.
pub(crate) fn reads_rtl(text: &str) -> Option<bool> {
    text.chars().find(|c| c.is_alphabetic()).map(is_arabic)
}

pub(crate) fn is_arabic(c: char) -> bool {
    matches!(c,
        '\u{0590}'..='\u{08FF}' | '\u{FB1D}'..='\u{FDFF}' | '\u{FE70}'..='\u{FEFF}')
}

/// Collects search results. Arabic marks, letter variants, digits and Latin case don't matter.
pub(crate) struct Hits {
    query: String,
    limit: usize,
    pub(crate) found: Vec<SearchHit>,
}

impl Hits {
    fn new(query: &str, limit: usize) -> Self {
        Self {
            query: fold_query(query).unwrap_or_default(),
            limit,
            found: Vec::new(),
        }
    }

    pub(crate) fn full(&self) -> bool {
        self.found.len() >= self.limit
    }

    pub(crate) fn look_in(&mut self, target: &TargetPath, text: &str) {
        if self.query.is_empty() || self.full() || text.is_empty() {
            return;
        }
        let left = self.limit - self.found.len();
        for range in find_literal_byte_ranges(text, &self.query, left) {
            let before = &text[..range.start];
            let start = before.chars().count();
            let length = text[range.start..range.end].chars().count();
            let from = before.char_indices().rev().nth(39).map_or(0, |(at, _)| at);
            let to = text[range.end..]
                .char_indices()
                .nth(40)
                .map_or(text.len(), |(at, _)| range.end + at);
            self.found.push(SearchHit {
                target: target.clone(),
                start_char: start as u32,
                end_char: (start + length) as u32,
                snippet: text[from..to].to_owned(),
            });
        }
    }
}

/// The engines compiled into this build. It has no state.
#[derive(Clone, Copy, Debug, Default)]
pub struct EngineDispatcher;

/// Register the workspace's Latin, Arabic, symbol and emoji fonts once before shaping text.
fn ensure_fonts() {
    static DONE: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    DONE.get_or_init(|| {
        const CARLITO_REGULAR: &[u8] =
            include_bytes!("../../../maktab-mobile-core/assets/fonts/Carlito-Regular.ttf");
        const CARLITO_BOLD: &[u8] =
            include_bytes!("../../../maktab-mobile-core/assets/fonts/Carlito-Bold.ttf");
        const NASKH: &[u8] =
            include_bytes!("../../../maktab-mobile-core/assets/fonts/NotoNaskhArabic.ttf");
        const SIGNS: &[u8] =
            include_bytes!("../../../maktab-mobile-core/assets/fonts/NotoSansSymbols2.ttf");
        const EMOJI: &[u8] =
            include_bytes!("../../../maktab-mobile-core/assets/fonts/NotoEmoji.ttf");
        const BULLETS: &[u8] =
            include_bytes!("../../../maktab-mobile-core/assets/fonts/NososSymbols.ttf");
        let faces: [(&str, u16, &[u8]); 7] = [
            ("Carlito", 400, CARLITO_REGULAR),
            ("Carlito", 700, CARLITO_BOLD),
            ("Noto Naskh Arabic", 400, NASKH),
            ("Noto Naskh Arabic", 700, NASKH),
            ("Noto Sans Symbols 2", 400, SIGNS),
            ("Noto Emoji", 400, EMOJI),
            ("Nosos Symbols", 400, BULLETS),
        ];
        let registry = shara2e7_core::FontRegistry::default();
        for (family, weight, data) in faces {
            let _ = registry.register(family, weight, false, data, 0);
        }
    });
}

fn sized(bytes: &[u8]) -> Reply<()> {
    ensure_fonts();
    if bytes.is_empty() {
        Err(unreadable())
    } else if bytes.len() > MAX_FILE_BYTES {
        Err(too_large())
    } else {
        Ok(())
    }
}

/// Undo an edit once on a copy. A change that doesn't come back exactly loses its restore
/// data, and then the shared core only takes it as a suggestion.
fn tried(app: AppType, bytes: &[u8], mut edit: EngineEdit) -> Reply<EngineEdit> {
    sized(&edit.bytes)?;
    let steps: Vec<RevertStep> = edit
        .changes
        .iter()
        .rev()
        .map(|change| RevertStep {
            refers_to_lsn: 0,
            target: change.target.clone(),
            span: change.span,
            effect: change.effect,
            before: change.before.clone(),
            shifts: Vec::new(),
        })
        .collect();
    let back = revert_steps(app, &edit.bytes, &steps).and_then(|back| units_of(app, &back));
    if back.ok() != Some(units_of(app, bytes)?) {
        for change in &mut edit.changes {
            change.before = None;
            change.shifts.clear();
        }
    }
    Ok(edit)
}

fn revert_steps(app: AppType, bytes: &[u8], steps: &[RevertStep]) -> Reply<Vec<u8>> {
    match app {
        AppType::Nosos => nosos::revert(bytes, steps),
        AppType::Jadawel => jadawel::revert(bytes, steps),
        AppType::Shara2e7 => shara2e7::revert(bytes, steps),
        AppType::Rosoom => rosoom::revert(bytes, steps),
        AppType::Wathaeq => wathaeq::revert(bytes, steps),
    }
}

fn units_of(app: AppType, bytes: &[u8]) -> Reply<Vec<UnitDigest>> {
    match app {
        AppType::Nosos => nosos::units(bytes),
        AppType::Jadawel => jadawel::units(bytes),
        AppType::Shara2e7 => shara2e7::units(bytes),
        AppType::Rosoom => rosoom::units(bytes),
        AppType::Wathaeq => wathaeq::units(bytes),
    }
}

fn other_app<T>() -> Reply<T> {
    Err(invalid("the change is for another app"))
}

impl DocumentEngine for EngineDispatcher {
    fn for_format(&self, format: &'static str) -> Option<Box<dyn DocumentEngine>> {
        Some(Box::new(FormatDispatcher(format)))
    }
    fn create(&self, seed: &DocumentSeed) -> Reply<Vec<u8>> {
        ensure_fonts();
        let bytes = match seed {
            DocumentSeed::Nosos(seed) => nosos::create(seed),
            DocumentSeed::Jadawel(seed) => jadawel::create(seed),
            DocumentSeed::Shara2e7(seed) => shara2e7::create(seed),
            DocumentSeed::Rosoom(seed) => rosoom::create(seed),
            DocumentSeed::Wathaeq(seed) => wathaeq::create(seed),
        }?;
        sized(&bytes)?;
        Ok(bytes)
    }

    fn outline(&self, app: AppType, bytes: &[u8]) -> Reply<Vec<DocumentItem>> {
        sized(bytes)?;
        match app {
            AppType::Nosos => nosos::outline(bytes),
            AppType::Jadawel => jadawel::outline(bytes),
            AppType::Shara2e7 => shara2e7::outline(bytes),
            AppType::Rosoom => rosoom::outline(bytes),
            AppType::Wathaeq => wathaeq::outline(bytes),
        }
    }

    fn read(&self, app: AppType, bytes: &[u8], part: &PartRange) -> Reply<Vec<DocumentItem>> {
        sized(bytes)?;
        match app {
            AppType::Nosos => nosos::read(bytes, part),
            AppType::Jadawel => jadawel::read(bytes, part),
            AppType::Shara2e7 => shara2e7::read(bytes, part),
            AppType::Rosoom => rosoom::read(bytes, part),
            AppType::Wathaeq => wathaeq::read(bytes, part),
        }
    }

    fn search(
        &self,
        app: AppType,
        bytes: &[u8],
        query: &str,
        limit: usize,
    ) -> Reply<Vec<SearchHit>> {
        sized(bytes)?;
        let mut hits = Hits::new(query, limit);
        match app {
            AppType::Nosos => nosos::search(bytes, &mut hits),
            AppType::Jadawel => jadawel::search(bytes, &mut hits),
            AppType::Shara2e7 => shara2e7::search(bytes, &mut hits),
            AppType::Rosoom => rosoom::search(bytes, &mut hits),
            AppType::Wathaeq => wathaeq::search(bytes, &mut hits),
        }?;
        Ok(hits.found)
    }

    fn change(&self, app: AppType, bytes: &[u8], change: &ContentMutation) -> Reply<EngineEdit> {
        sized(bytes)?;
        let edit = match (app, change) {
            (AppType::Nosos, ContentMutation::Nosos(edit)) => nosos::change(bytes, edit),
            (AppType::Jadawel, ContentMutation::Jadawel(edit)) => jadawel::change(bytes, edit),
            (AppType::Shara2e7, ContentMutation::Shara2e7(edit)) => shara2e7::change(bytes, edit),
            (AppType::Rosoom, ContentMutation::Rosoom(edit)) => rosoom::change(bytes, edit),
            (AppType::Wathaeq, ContentMutation::Wathaeq(edit)) => wathaeq::change(bytes, edit),
            _ => other_app(),
        }?;
        tried(app, bytes, edit)
    }

    fn style(&self, app: AppType, bytes: &[u8], style: &StylePatch) -> Reply<EngineEdit> {
        sized(bytes)?;
        let edit = match (app, style) {
            (AppType::Nosos, StylePatch::Nosos(patch)) => nosos::style(bytes, patch),
            (AppType::Jadawel, StylePatch::Jadawel(patch)) => jadawel::style(bytes, patch),
            (AppType::Shara2e7, StylePatch::Shara2e7(patch)) => shara2e7::style(bytes, patch),
            (AppType::Rosoom, StylePatch::Rosoom(patch)) => rosoom::style(bytes, patch),
            (AppType::Wathaeq, StylePatch::Wathaeq(patch)) => wathaeq::style(bytes, patch),
            _ => other_app(),
        }?;
        tried(app, bytes, edit)
    }

    fn revert(&self, app: AppType, bytes: &[u8], steps: &[RevertStep]) -> Reply<Vec<u8>> {
        sized(bytes)?;
        let bytes = revert_steps(app, bytes, steps)?;
        sized(&bytes)?;
        Ok(bytes)
    }

    fn locate(&self, app: AppType, bytes: &[u8], target: &CommentTarget) -> Reply<TargetPath> {
        sized(bytes)?;
        match app {
            AppType::Nosos => nosos::locate(bytes, target),
            AppType::Jadawel => jadawel::locate(bytes, target),
            AppType::Shara2e7 => shara2e7::locate(bytes, target),
            AppType::Rosoom => rosoom::locate(bytes, target),
            AppType::Wathaeq => wathaeq::locate(bytes, target),
        }
    }

    fn units(&self, app: AppType, bytes: &[u8]) -> Reply<Option<Vec<UnitDigest>>> {
        sized(bytes)?;
        let units = units_of(app, bytes)?;
        Ok((units.len() <= MAX_UNITS).then_some(units))
    }
}

#[test]
fn text_dispatch_reopens_without_an_office_suffix() {
    let bytes = b"hello canary";
    let engine = FormatDispatcher("txt");
    let outline = engine.outline(AppType::Nosos, bytes).unwrap();
    assert_eq!(outline[0].text, "hello canary");
    assert_eq!(
        engine
            .search(AppType::Nosos, bytes, "canary", 10)
            .unwrap()
            .len(),
        1
    );
}

/// Keep the native editing and undo implementation. The workspace hashes only the
/// actual persisted container, never the intermediate engine package.
pub(crate) struct FormatDispatcher(pub(crate) &'static str);

impl FormatDispatcher {
    #[tracing::instrument(skip_all)]
    fn decode<'a>(&self, bytes: &'a [u8]) -> Reply<std::borrow::Cow<'a, [u8]>> {
        if !bytes.is_empty() || !matches!(self.0, "txt" | "md") {
            sized(bytes)?;
        }
        let native = match self.0 {
            "md" | "txt" => nosos::text_package(bytes, self.0 == "md")?,
            "csv" | "tsv" | "ods" => jadawel::package(bytes, self.0)?,
            "svg" | "odg" | "fodg" => rosoom::package(bytes, self.0)?,
            "xfdf" => wathaeq::annotation_package(bytes)?,
            _ => return Ok(std::borrow::Cow::Borrowed(bytes)),
        };
        sized(&native)?;
        Ok(std::borrow::Cow::Owned(native))
    }

    #[tracing::instrument(skip_all)]
    fn encode(&self, bytes: Vec<u8>) -> Reply<Vec<u8>> {
        let saved = match self.0 {
            "md" | "txt" | "odt" => nosos::converted(&bytes, self.0)?,
            "csv" | "tsv" | "ods" => jadawel::converted(&bytes, self.0)?,
            "odp" => shara2e7::converted(&bytes)?,
            "odg" | "fodg" | "svg" => rosoom::converted(&bytes, self.0)?,
            "xfdf" => wathaeq::annotations(&bytes)?,
            _ => return Ok(bytes),
        };
        let reopened = self.decode(&saved)?;
        let f = maktab_protocol::web::LocalFormat::from_extension(self.0).ok_or_else(unreadable)?;
        EngineDispatcher.outline(f.engine().to_app_type(), &reopened)?;
        tracing::info!(name:"agent.export",format=f.as_str());
        Ok(saved)
    }
}

impl DocumentEngine for FormatDispatcher {
    fn create(&self, seed: &DocumentSeed) -> Reply<Vec<u8>> {
        self.encode(EngineDispatcher.create(seed)?)
    }
    fn outline(&self, app: AppType, bytes: &[u8]) -> Reply<Vec<DocumentItem>> {
        EngineDispatcher.outline(app, &self.decode(bytes)?)
    }
    fn read(&self, app: AppType, bytes: &[u8], part: &PartRange) -> Reply<Vec<DocumentItem>> {
        EngineDispatcher.read(app, &self.decode(bytes)?, part)
    }
    fn search(
        &self,
        app: AppType,
        bytes: &[u8],
        query: &str,
        limit: usize,
    ) -> Reply<Vec<SearchHit>> {
        EngineDispatcher.search(app, &self.decode(bytes)?, query, limit)
    }
    fn locate(&self, app: AppType, bytes: &[u8], target: &CommentTarget) -> Reply<TargetPath> {
        EngineDispatcher.locate(app, &self.decode(bytes)?, target)
    }
    fn units(&self, app: AppType, bytes: &[u8]) -> Reply<Option<Vec<UnitDigest>>> {
        EngineDispatcher.units(app, &self.decode(bytes)?)
    }
    fn change(&self, app: AppType, bytes: &[u8], change: &ContentMutation) -> Reply<EngineEdit> {
        if self.0 == "xfdf"
            && !matches!(
                change,
                ContentMutation::Wathaeq(WathaeqMutation::AddMarkupAnnotation { .. })
            )
        {
            return Err(not_kept());
        }
        let mut edit = EngineDispatcher.change(app, &self.decode(bytes)?, change)?;
        edit.bytes = self.encode(edit.bytes)?;
        Ok(edit)
    }
    fn style(&self, app: AppType, bytes: &[u8], style: &StylePatch) -> Reply<EngineEdit> {
        if matches!(self.0, "txt" | "csv" | "tsv") {
            return Err(unsupported("this format has no styles"));
        }
        let mut edit = EngineDispatcher.style(app, &self.decode(bytes)?, style)?;
        edit.bytes = self.encode(edit.bytes)?;
        Ok(edit)
    }
    fn revert(&self, app: AppType, bytes: &[u8], steps: &[RevertStep]) -> Reply<Vec<u8>> {
        self.encode(EngineDispatcher.revert(app, &self.decode(bytes)?, steps)?)
    }
}
