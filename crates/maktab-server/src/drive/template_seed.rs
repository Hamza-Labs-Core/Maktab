//! The four curated bilingual templates of the gallery, as real documents.
//!
//! Suite templates have no earlier upload, and they get no exemption from upload
//! quarantine either. Their originals are written here, in the file format of their
//! engine, and then take the same road as a file a person uploads: intake, scan, publish.

use crate::drive::indexer::{BlockVisibility, ExtractableBlock, ProjectionDocument};
use crate::drive::template_sanitize::{package, sanitize_template_blob};
use crate::drive::DriveError;
use maktab_protocol::drive::{BlobPurpose, DriveErrorCode, ItemId, ItemKind};
use maktab_protocol::search::{SearchLocator, TemplateCategory};
use serde_json::json;
use uuid::Uuid;

/// Curated bilingual template definition seeded through the normal publish pipeline.
#[derive(Clone, Debug)]
pub struct CuratedTemplateSeed {
    pub category: TemplateCategory,
    pub app: ItemKind,
    pub source_file_name: &'static str,
    pub title_ar: &'static str,
    pub title_en: &'static str,
    pub description_ar: &'static str,
    pub description_en: &'static str,
    pub body_ar: &'static str,
    pub body_en: &'static str,
}

/// The four curated bilingual EN/AR examples required by S06-03: contract, budget, pitch
/// deck and flowchart.
pub const CURATED_TEMPLATES: &[CuratedTemplateSeed] = &[
    CuratedTemplateSeed {
        category: TemplateCategory::Contract,
        app: ItemKind::Nosos,
        source_file_name: "قالب عقد خدمات مهنية — Professional Services Contract.nosos",
        title_ar: "عقد خدمات مهنية",
        title_en: "Professional Services Contract",
        description_ar: "اتفاقية خدمات ثنائية اللغة تشمل نطاق العمل والمدفوعات والسرية.",
        description_en:
            "Bilingual services agreement covering scope, payment terms and confidentiality.",
        body_ar: "البند الأول: نطاق الخدمات المهنية والالتزامات التعاقدية بين الطرفين.",
        body_en: "Clause 1: Scope of professional services and mutual contractual obligations.",
    },
    CuratedTemplateSeed {
        category: TemplateCategory::Budget,
        app: ItemKind::Jadawel,
        source_file_name: "قالب ميزانية المشروع — Annual Project Budget.jadawel",
        title_ar: "ميزانية مشروع سنوية",
        title_en: "Annual Project Budget",
        description_ar: "جدول مالي منظم للإيرادات والمصروفات التشغيلية والتدفق النقدي.",
        description_en:
            "Structured financial workbook for revenue, operating expenses and cash flow.",
        body_ar: "البند المالي: إجمالي الميزانية المعتمدة للعام ٢٠٢٦ هو ٢٥٠٬٠٠٠ ريال.",
        body_en: "Budget line: Total approved fiscal 2026 operating budget is 250,000 SAR.",
    },
    CuratedTemplateSeed {
        category: TemplateCategory::PitchDeck,
        app: ItemKind::Shara2e7,
        source_file_name: "قالب العرض التقديمي — Project Pitch Deck.shara2e7",
        title_ar: "عرض تقديمي للمشروع",
        title_en: "Project Pitch Deck",
        description_ar: "شرائح عرض تنفيذية للمشكلة والحل وحجم السوق وخارطة الطريق.",
        description_en: "Executive slide deck for problem, solution, market sizing and roadmap.",
        body_ar: "الشريحة الأولى: الرؤية الاستراتيجية والفرصة السوقية في المنطقة.",
        body_en: "Slide 1: Strategic vision and regional market opportunity overview.",
    },
    CuratedTemplateSeed {
        category: TemplateCategory::Flowchart,
        app: ItemKind::Rosoom,
        source_file_name: "قالب مخطط التدفق — Process Workflow Flowchart.rosoom",
        title_ar: "مخطط تدفق إجراءات العمل",
        title_en: "Process Workflow Flowchart",
        description_ar: "مخطط مرئي لمراحل المراجعة والاعتماد والتنفيذ داخل الفريق.",
        description_en:
            "Visual diagram mapping review, approval and execution stages across teams.",
        body_ar: "العقدة الأولى: استلام الطلب، المراجعة الفنية، ثم الاعتماد النهائي.",
        body_en: "Node 1: Intake request, technical review and final sign-off.",
    },
];

impl CuratedTemplateSeed {
    /// The four parts of the template's first version, in the order of a version.
    pub(super) fn parts(&self, item_id: ItemId, crdt_id: Uuid) -> Result<[Vec<u8>; 4], DriveError> {
        let block = |index, text: &str| ExtractableBlock {
            locator: locator(self.app, index),
            text: String::from(text),
            visibility: BlockVisibility::Visible,
        };
        let projection = ProjectionDocument::new(
            self.app,
            vec![block(1, self.body_ar), block(2, self.body_en)],
        )
        .to_json_bytes();
        let meta = json!({
            "category": self.category.as_str(),
            "title_ar": self.title_ar,
            "title_en": self.title_en,
        })
        .to_string()
        .into_bytes();
        // The cleaner completes the package and gives it its identities, as for any copy.
        let clean = |purpose, bytes: &[u8]| {
            sanitize_template_blob(self.app, purpose, bytes, Some(item_id), Some(crdt_id))
        };
        Ok([
            clean(BlobPurpose::Original, &self.original()?)?,
            clean(BlobPurpose::Snapshot, &meta)?,
            clean(BlobPurpose::Manifest, &meta)?,
            clean(BlobPurpose::Projection, &projection)?,
        ])
    }

    fn original(&self) -> Result<Vec<u8>, DriveError> {
        Ok(match self.app {
            ItemKind::Nosos => word(self.body_ar, self.body_en),
            ItemKind::Jadawel => sheet(self.body_ar, self.body_en),
            ItemKind::Shara2e7 => slides(self.body_ar, self.body_en),
            ItemKind::Rosoom => diagram(self.body_ar, self.body_en),
            _ => return Err(DriveError::new(DriveErrorCode::InvalidInput)),
        })
    }
}

fn locator(app: ItemKind, idx: u32) -> SearchLocator {
    match app {
        ItemKind::Nosos => SearchLocator::Nosos {
            block_id: format!("p-{idx}"),
        },
        ItemKind::Jadawel => SearchLocator::Jadawel {
            sheet_id: String::from("sheet-1"),
            cell: format!("A{idx}"),
        },
        ItemKind::Shara2e7 => SearchLocator::Shara2e7 {
            slide_id: format!("slide-{idx}"),
            shape_id: String::from("title-1"),
        },
        ItemKind::Rosoom => SearchLocator::Rosoom {
            node_id: format!("node-{idx}"),
        },
        ItemKind::Wathaeq => SearchLocator::Wathaeq { page: idx - 1 },
        ItemKind::File | ItemKind::Folder => SearchLocator::File { section: idx },
    }
}

const W: &str = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main""#;
const X: &str = r#"xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships""#;
const P: &str = r#"xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships""#;

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// A relationships part: ID, last segment of the type, target.
fn rels(links: &[(&str, &str, &str)]) -> String {
    let links: String = links
        .iter()
        .map(|(id, kind, target)| {
            format!(
                r#"<Relationship Id="{id}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/{kind}" Target="{target}"/>"#
            )
        })
        .collect();
    format!(
        r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{links}</Relationships>"#
    )
}

/// One right-to-left paragraph and one left-to-right paragraph.
fn word(ar: &str, en: &str) -> Vec<u8> {
    let document = format!(
        r#"<w:document {W}><w:body><w:p><w:pPr><w:bidi/></w:pPr><w:r><w:rPr><w:rtl/><w:lang w:bidi="ar-SA"/></w:rPr><w:t>{}</w:t></w:r></w:p><w:p><w:r><w:rPr><w:lang w:val="en-US"/></w:rPr><w:t>{}</w:t></w:r></w:p><w:sectPr><w:pgSz w:w="11906" w:h="16838"/><w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440" w:header="708" w:footer="708" w:gutter="0"/></w:sectPr></w:body></w:document>"#,
        escape(ar),
        escape(en)
    );
    let styles = format!(
        r#"<w:styles {W}><w:docDefaults><w:rPrDefault><w:rPr><w:rFonts w:ascii="Arial" w:hAnsi="Arial" w:cs="Arial"/><w:sz w:val="24"/><w:szCs w:val="24"/></w:rPr></w:rPrDefault></w:docDefaults><w:style w:type="paragraph" w:default="1" w:styleId="Normal"><w:name w:val="Normal"/></w:style></w:styles>"#
    );
    package(&[
        ("word/document.xml", document),
        (
            "word/_rels/document.xml.rels",
            rels(&[("rId1", "styles", "styles.xml")]),
        ),
        ("word/styles.xml", styles),
    ])
}

/// One sheet with a line in each language.
fn sheet(ar: &str, en: &str) -> Vec<u8> {
    let workbook = format!(
        r#"<workbook {X}><sheets><sheet name="الميزانية Budget" sheetId="1" r:id="rId1"/></sheets></workbook>"#
    );
    let sheet = format!(
        r#"<worksheet {X}><sheetViews><sheetView rightToLeft="1" workbookViewId="0"/></sheetViews><cols><col min="1" max="1" width="80" customWidth="1"/></cols><sheetData><row r="1"><c r="A1" s="1" t="inlineStr"><is><t>{}</t></is></c></row><row r="2"><c r="A2" s="2" t="inlineStr"><is><t>{}</t></is></c></row></sheetData></worksheet>"#,
        escape(ar),
        escape(en)
    );
    let styles = format!(
        r#"<styleSheet {X}><fonts><font><sz val="11"/><name val="Arial"/></font></fonts><fills><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill></fills><borders><border><left/><right/><top/><bottom/><diagonal/></border></borders><cellStyleXfs><xf numFmtId="0" fontId="0" fillId="0" borderId="0"/></cellStyleXfs><cellXfs><xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/><xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0" applyAlignment="1"><alignment horizontal="right" readingOrder="2"/></xf><xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0" applyAlignment="1"><alignment horizontal="left" readingOrder="1"/></xf></cellXfs><cellStyles><cellStyle name="Normal" xfId="0" builtinId="0"/></cellStyles></styleSheet>"#
    );
    package(&[
        ("xl/workbook.xml", workbook),
        (
            "xl/_rels/workbook.xml.rels",
            rels(&[
                ("rId1", "worksheet", "worksheets/sheet1.xml"),
                ("rId2", "styles", "styles.xml"),
            ]),
        ),
        ("xl/worksheets/sheet1.xml", sheet),
        ("xl/styles.xml", styles),
    ])
}

const TREE: &str = r#"<p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="0" cy="0"/><a:chOff x="0" y="0"/><a:chExt cx="0" cy="0"/></a:xfrm></p:grpSpPr>"#;

/// The title box, placed by the master and filled on the slides.
fn title(place: &str, paragraph: &str) -> String {
    format!(
        r#"<p:sp><p:nvSpPr><p:cNvPr id="2" name="Title 1"/><p:cNvSpPr><a:spLocks noGrp="1"/></p:cNvSpPr><p:nvPr><p:ph type="title"/></p:nvPr></p:nvSpPr><p:spPr>{place}</p:spPr><p:txBody><a:bodyPr/><a:lstStyle/>{paragraph}</p:txBody></p:sp>"#
    )
}

/// A slide for each language, on one master and one layout.
fn slides(ar: &str, en: &str) -> Vec<u8> {
    let slide = |properties: &str, language: &str, text: &str| {
        let paragraph = format!(
            r#"<a:p>{properties}<a:r><a:rPr lang="{language}"/><a:t>{}</a:t></a:r></a:p>"#,
            escape(text)
        );
        format!(
            r#"<p:sld {P}><p:cSld><p:spTree>{TREE}{}</p:spTree></p:cSld><p:clrMapOvr><a:masterClrMapping/></p:clrMapOvr></p:sld>"#,
            title("", &paragraph)
        )
    };
    let empty = r#"<a:p><a:endParaRPr lang="en-US"/></a:p>"#;
    let place = r#"<a:xfrm><a:off x="838200" y="2286000"/><a:ext cx="10515600" cy="2286000"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom>"#;
    let presentation = format!(
        r#"<p:presentation {P}><p:sldMasterIdLst><p:sldMasterId id="2147483648" r:id="rId1"/></p:sldMasterIdLst><p:sldIdLst><p:sldId id="256" r:id="rId2"/><p:sldId id="257" r:id="rId3"/></p:sldIdLst><p:sldSz cx="12192000" cy="6858000"/><p:notesSz cx="6858000" cy="9144000"/></p:presentation>"#
    );
    let master = format!(
        r#"<p:sldMaster {P}><p:cSld><p:bg><p:bgPr><a:solidFill><a:schemeClr val="bg1"/></a:solidFill><a:effectLst/></p:bgPr></p:bg><p:spTree>{TREE}{}</p:spTree></p:cSld><p:clrMap bg1="lt1" tx1="dk1" bg2="lt2" tx2="dk2" accent1="accent1" accent2="accent2" accent3="accent3" accent4="accent4" accent5="accent5" accent6="accent6" hlink="hlink" folHlink="folHlink"/><p:sldLayoutIdLst><p:sldLayoutId id="2147483649" r:id="rId1"/></p:sldLayoutIdLst><p:txStyles><p:titleStyle><a:lvl1pPr><a:defRPr sz="3600"><a:solidFill><a:schemeClr val="tx1"/></a:solidFill><a:latin typeface="+mj-lt"/><a:cs typeface="+mj-cs"/></a:defRPr></a:lvl1pPr></p:titleStyle><p:bodyStyle/><p:otherStyle/></p:txStyles></p:sldMaster>"#,
        title(place, empty)
    );
    let layout = format!(
        r#"<p:sldLayout {P} type="titleOnly"><p:cSld name="Title Only"><p:spTree>{TREE}{}</p:spTree></p:cSld><p:clrMapOvr><a:masterClrMapping/></p:clrMapOvr></p:sldLayout>"#,
        title("", empty)
    );
    let colors: String = [
        ("dk1", "000000"),
        ("lt1", "FFFFFF"),
        ("dk2", "1F3A5F"),
        ("lt2", "EEF2F7"),
        ("accent1", "2E6BC6"),
        ("accent2", "1F8A70"),
        ("accent3", "C9822B"),
        ("accent4", "8A4FBF"),
        ("accent5", "B83B5E"),
        ("accent6", "5B6770"),
        ("hlink", "2E6BC6"),
        ("folHlink", "8A4FBF"),
    ]
    .iter()
    .map(|(name, value)| format!(r#"<a:{name}><a:srgbClr val="{value}"/></a:{name}>"#))
    .collect();
    let fonts = r#"<a:latin typeface="Arial"/><a:ea typeface=""/><a:cs typeface="Arial"/>"#;
    let fill = r#"<a:solidFill><a:schemeClr val="phClr"/></a:solidFill>"#.repeat(3);
    let line = |w| {
        format!(
            r#"<a:ln w="{w}"><a:solidFill><a:schemeClr val="phClr"/></a:solidFill><a:prstDash val="solid"/></a:ln>"#
        )
    };
    let effect = "<a:effectStyle><a:effectLst/></a:effectStyle>".repeat(3);
    let theme = format!(
        r#"<a:theme xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" name="Maktab"><a:themeElements><a:clrScheme name="Maktab">{colors}</a:clrScheme><a:fontScheme name="Maktab"><a:majorFont>{fonts}</a:majorFont><a:minorFont>{fonts}</a:minorFont></a:fontScheme><a:fmtScheme name="Maktab"><a:fillStyleLst>{fill}</a:fillStyleLst><a:lnStyleLst>{}{}{}</a:lnStyleLst><a:effectStyleLst>{effect}</a:effectStyleLst><a:bgFillStyleLst>{fill}</a:bgFillStyleLst></a:fmtScheme></a:themeElements></a:theme>"#,
        line(6350),
        line(12700),
        line(19050)
    );
    let to_layout = rels(&[("rId1", "slideLayout", "../slideLayouts/slideLayout1.xml")]);
    package(&[
        ("ppt/presentation.xml", presentation),
        (
            "ppt/_rels/presentation.xml.rels",
            rels(&[
                ("rId1", "slideMaster", "slideMasters/slideMaster1.xml"),
                ("rId2", "slide", "slides/slide1.xml"),
                ("rId3", "slide", "slides/slide2.xml"),
                ("rId4", "theme", "theme/theme1.xml"),
            ]),
        ),
        ("ppt/slideMasters/slideMaster1.xml", master),
        (
            "ppt/slideMasters/_rels/slideMaster1.xml.rels",
            rels(&[
                ("rId1", "slideLayout", "../slideLayouts/slideLayout1.xml"),
                ("rId2", "theme", "../theme/theme1.xml"),
            ]),
        ),
        ("ppt/slideLayouts/slideLayout1.xml", layout),
        (
            "ppt/slideLayouts/_rels/slideLayout1.xml.rels",
            rels(&[("rId1", "slideMaster", "../slideMasters/slideMaster1.xml")]),
        ),
        (
            "ppt/slides/slide1.xml",
            slide(r#"<a:pPr algn="r" rtl="1"/>"#, "ar-SA", ar),
        ),
        ("ppt/slides/_rels/slide1.xml.rels", to_layout.clone()),
        ("ppt/slides/slide2.xml", slide("", "en-US", en)),
        ("ppt/slides/_rels/slide2.xml.rels", to_layout),
        ("ppt/theme/theme1.xml", theme),
    ])
}

/// Two boxes and the arrow between them.
fn diagram(ar: &str, en: &str) -> Vec<u8> {
    let node = |id: &str, y: u32, text: &str| {
        format!(
            r##"<mxCell id="{id}" value="{}" style="rounded=1;whiteSpace=wrap;html=1;fillColor=#E8F0FB;strokeColor=#2E6BC6;" vertex="1" parent="1"><mxGeometry x="80" y="{y}" width="360" height="90" as="geometry"/></mxCell>"##,
            escape(text)
        )
    };
    format!(
        r#"<mxfile><diagram name="مخطط Flowchart"><mxGraphModel grid="1" page="1" pageWidth="827" pageHeight="1169"><root><mxCell id="0"/><mxCell id="1" parent="0"/>{}{}<mxCell id="edge-1" style="endArrow=block;html=1;" edge="1" parent="1" source="node-1" target="node-2"><mxGeometry relative="1" as="geometry"/></mxCell></root></mxGraphModel></diagram></mxfile>"#,
        node("node-1", 60, ar),
        node("node-2", 220, en)
    )
    .into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::worker::budgets::accepts_signature;
    use maktab_protocol::upload::Engine;

    #[test]
    fn every_curated_template_is_a_real_file_with_both_languages() {
        assert_eq!(CURATED_TEMPLATES.len(), 4);
        for seed in CURATED_TEMPLATES {
            let item = ItemId(Uuid::from_u128(7));
            let parts = seed.parts(item, Uuid::from_u128(8)).expect("build");
            // Building twice gives the same bytes, so an interrupted seeding can go on.
            assert_eq!(parts, seed.parts(item, Uuid::from_u128(8)).unwrap());
            let original = &parts[0];
            let engine = Engine::from_code(seed.app.as_str()).expect("an engine");
            assert!(accepts_signature(engine, original), "{}", seed.title_en);
            let text = String::from_utf8_lossy(original);
            assert!(text.contains(seed.body_ar) && text.contains(seed.body_en));
        }
    }
}
