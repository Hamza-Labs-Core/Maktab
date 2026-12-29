//! Ten designed sample documents, one in English and one in Arabic for each engine, so the app
//! and its tests can open real files without a network, an account or a picker.

/// One of the five document engines.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, uniffi::Enum)]
pub enum EngineKind {
    /// PDF.
    Wathaeq,
    /// Word documents.
    Nosos,
    /// Spreadsheets.
    Jadawel,
    /// Presentations.
    Shara2e7,
    /// Diagrams.
    Rosoom,
}

impl EngineKind {
    pub const ALL: [Self; 5] = [
        Self::Nosos,
        Self::Jadawel,
        Self::Shara2e7,
        Self::Wathaeq,
        Self::Rosoom,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Wathaeq => "wathaeq",
            Self::Nosos => "nosos",
            Self::Jadawel => "jadawel",
            Self::Shara2e7 => "shara2e7",
            Self::Rosoom => "rosoom",
        }
    }
}

/// A sample as the home screen shows it.
#[derive(Clone, Debug, Eq, PartialEq, uniffi::Record)]
pub struct SampleDocument {
    pub engine: EngineKind,
    pub arabic: bool,
    pub title: String,
    pub detail: String,
    /// What a copy of it is called when it is exported.
    pub extension: String,
}

pub fn bytes(engine: EngineKind, arabic: bool) -> &'static [u8] {
    match (engine, arabic) {
        (EngineKind::Nosos, false) => include_bytes!("../assets/samples/document-en.docx"),
        (EngineKind::Nosos, true) => include_bytes!("../assets/samples/document-ar.docx"),
        (EngineKind::Jadawel, false) => include_bytes!("../assets/samples/workbook-en.xlsx"),
        (EngineKind::Jadawel, true) => include_bytes!("../assets/samples/workbook-ar.xlsx"),
        (EngineKind::Shara2e7, false) => include_bytes!("../assets/samples/slides-en.pptx"),
        (EngineKind::Shara2e7, true) => include_bytes!("../assets/samples/slides-ar.pptx"),
        (EngineKind::Wathaeq, false) => include_bytes!("../assets/samples/agreement-en.pdf"),
        (EngineKind::Wathaeq, true) => include_bytes!("../assets/samples/agreement-ar.pdf"),
        (EngineKind::Rosoom, false) => include_bytes!("../assets/samples/diagram-en.drawio"),
        (EngineKind::Rosoom, true) => include_bytes!("../assets/samples/diagram-ar.drawio"),
    }
}

pub(crate) fn describe(engine: EngineKind, arabic: bool) -> SampleDocument {
    let (title, detail, extension) = match (engine, arabic) {
        (EngineKind::Nosos, false) => ("Loom Yard", "Document", "docx"),
        (EngineKind::Nosos, true) => ("دار الخزف", "مستند", "docx"),
        (EngineKind::Jadawel, false) => ("Sales", "Workbook", "xlsx"),
        (EngineKind::Jadawel, true) => ("المبيعات", "مصنف", "xlsx"),
        (EngineKind::Shara2e7, false) => ("Tideline", "Presentation", "pptx"),
        (EngineKind::Shara2e7, true) => ("مرافئ", "عرض تقديمي", "pptx"),
        (EngineKind::Wathaeq, false) => ("Agreement", "PDF", "pdf"),
        (EngineKind::Wathaeq, true) => ("اتفاقية", "ملف PDF", "pdf"),
        (EngineKind::Rosoom, false) => ("Contract approval", "Diagram", "drawio"),
        (EngineKind::Rosoom, true) => ("اعتماد العقود", "مخطط", "drawio"),
    };
    SampleDocument {
        engine,
        arabic,
        title: title.into(),
        detail: detail.into(),
        extension: extension.into(),
    }
}
