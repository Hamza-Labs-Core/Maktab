//! Every way of hiding text in a template that review found, one file each: the cleaner
//! removes the hidden text, or refuses the file and says why. Each case hides the same
//! marker, which must not survive anywhere in a file the cleaner accepts.

#[path = "support/template_files.rs"]
mod files;

use files::{part, unzip, zip};
use maktab_protocol::drive::{ItemKind, TemplateRefusal};
use maktab_server::drive::templates::sanitize_template_bytes;

const S: &str = "SECRET9";
const V: &str = "<w:rPr><w:vanish/></w:rPr>";
const W: &str = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture" xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006" xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml""#;
const X: &str = r#"xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006" xmlns:x14="http://schemas.microsoft.com/office/spreadsheetml/2009/9/main""#;
const P: &str = r#"xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006""#;
const ONE: &str = r#"<sheets><sheet name="Public" sheetId="1" r:id="rId1"/></sheets>"#;

/// What must become of a case.
enum Then {
    /// Accepted, with the marker gone.
    Gone,
    /// Refused, for this reason.
    Refused(TemplateRefusal),
}

struct Case {
    name: &'static str,
    kind: ItemKind,
    bytes: Vec<u8>,
    then: Then,
}

fn gone(name: &'static str, kind: ItemKind, bytes: Vec<u8>) -> Case {
    Case {
        name,
        kind,
        bytes,
        then: Then::Gone,
    }
}

fn refused(name: &'static str, kind: ItemKind, bytes: Vec<u8>, reason: TemplateRefusal) -> Case {
    Case {
        name,
        kind,
        bytes,
        then: Then::Refused(reason),
    }
}

// ------------------------------------------------------------------------------ builders

/// A relationships part. A type without `://` is one of the package's own.
fn rels(entries: &[(&str, &str, &str)]) -> String {
    let body: String = entries
        .iter()
        .map(|(id, kind, target)| {
            let kind = if kind.contains("://") {
                (*kind).to_owned()
            } else {
                format!(
                    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/{kind}"
                )
            };
            let mode = if target.contains("://") {
                r#" TargetMode="External""#
            } else {
                ""
            };
            format!(r#"<Relationship Id="{id}" Type="{kind}" Target="{target}"{mode}/>"#)
        })
        .collect();
    format!(
        r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{body}</Relationships>"#
    )
}

type Links<'a> = &'a [(&'a str, &'a str, &'a str)];
type More<'a> = &'a [(&'a str, &'a [u8])];

fn docx(body: &str, styles: &str, links: Links<'_>, more: More<'_>) -> Vec<u8> {
    let document = format!("<w:document {W}><w:body>{body}</w:body></w:document>");
    let styles = format!("<w:styles {W}>{styles}</w:styles>");
    let mut all = vec![("rId1", "styles", "styles.xml")];
    all.extend_from_slice(links);
    let rels = rels(&all);
    let mut entries: Vec<(&str, &[u8])> = vec![
        ("word/document.xml", document.as_bytes()),
        ("word/styles.xml", styles.as_bytes()),
        ("word/_rels/document.xml.rels", rels.as_bytes()),
    ];
    entries.extend_from_slice(more);
    zip(&entries)
}

fn doc(body: &str, styles: &str) -> Vec<u8> {
    docx(body, styles, &[], &[])
}

/// A paragraph of the marker with these run properties.
fn t(properties: &str) -> String {
    text(properties, S)
}

fn text(properties: &str, text: &str) -> String {
    format!("<w:p><w:r><w:rPr>{properties}</w:rPr><w:t>{text}</w:t></w:r></w:p>")
}

fn style(id: &str, body: &str, kind: &str, more: &str) -> String {
    format!(r#"<w:style w:type="{kind}" w:styleId="{id}" {more}>{body}</w:style>"#)
}

fn xlsx(
    workbook: &str,
    sheets: &[&str],
    strings: &str,
    styles: &str,
    links: Links<'_>,
    more: More<'_>,
) -> Vec<u8> {
    let workbook = format!("<workbook {X}>{workbook}</workbook>");
    let strings = format!("<sst {X}>{strings}</sst>");
    let styles = format!("<styleSheet {X}>{styles}</styleSheet>");
    let sheets: Vec<String> = sheets
        .iter()
        .map(|s| format!("<worksheet {X}>{s}</worksheet>"))
        .collect();
    let names: Vec<String> = (1..=sheets.len())
        .map(|i| format!("xl/worksheets/sheet{i}.xml"))
        .collect();
    let ids: Vec<String> = (1..=sheets.len()).map(|i| format!("rId{i}")).collect();
    let targets: Vec<String> = (1..=sheets.len())
        .map(|i| format!("worksheets/sheet{i}.xml"))
        .collect();
    let mut all = vec![
        ("s1", "sharedStrings", "sharedStrings.xml"),
        ("s2", "styles", "styles.xml"),
    ];
    for (id, target) in ids.iter().zip(&targets) {
        all.push((id, "worksheet", target));
    }
    all.extend_from_slice(links);
    let rels = rels(&all);
    let mut entries: Vec<(&str, &[u8])> = vec![
        ("xl/workbook.xml", workbook.as_bytes()),
        ("xl/sharedStrings.xml", strings.as_bytes()),
        ("xl/styles.xml", styles.as_bytes()),
        ("xl/_rels/workbook.xml.rels", rels.as_bytes()),
    ];
    for (name, sheet) in names.iter().zip(&sheets) {
        entries.push((name, sheet.as_bytes()));
    }
    entries.extend_from_slice(more);
    zip(&entries)
}

fn book(sheet: &str) -> Vec<u8> {
    xlsx(ONE, &[sheet], "", "", &[], &[])
}

fn row(cells: &str, attributes: &str) -> String {
    format!(r#"<sheetData><row r="1" {attributes}>{cells}</row></sheetData>"#)
}

fn cell() -> String {
    format!(r#"<c r="A1" t="str"><v>{S}</v></c>"#)
}

fn sp(text: &str, frame: &str, run: &str, name: &str, extra: &str) -> String {
    format!(
        r#"<p:sp><p:nvSpPr><p:cNvPr id="2" name="{name}"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr><p:spPr>{frame}</p:spPr><p:txBody><a:bodyPr/><a:p><a:r><a:rPr lang="ar-SA" {extra}>{run}</a:rPr><a:t>{text}</a:t></a:r></a:p></p:txBody></p:sp>"#
    )
}

fn shape(text: &str) -> String {
    sp(text, "", "", "t", "")
}

fn sld(shapes: &str, tag: &str, after: &str) -> String {
    format!(
        r#"<p:{tag} {P}><p:cSld><p:spTree><p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/>{shapes}</p:spTree></p:cSld>{after}</p:{tag}>"#
    )
}

fn slide(shapes: &str) -> String {
    sld(shapes, "sld", "")
}

fn pptx(
    slide: &str,
    links: Links<'_>,
    more: More<'_>,
    presentation: &str,
    pres_links: Links<'_>,
) -> Vec<u8> {
    let presentation = format!(
        r#"<p:presentation {P}><p:sldIdLst><p:sldId id="256" r:id="rId1"/></p:sldIdLst><p:sldSz cx="12192000" cy="6858000"/><p:notesSz cx="1" cy="1"/>{presentation}</p:presentation>"#
    );
    let mut all = vec![("rId1", "slide", "slides/slide1.xml")];
    all.extend_from_slice(pres_links);
    let pres_rels = rels(&all);
    let slide_rels = rels(links);
    let mut entries: Vec<(&str, &[u8])> = vec![
        ("ppt/presentation.xml", presentation.as_bytes()),
        ("ppt/_rels/presentation.xml.rels", pres_rels.as_bytes()),
        ("ppt/slides/slide1.xml", slide.as_bytes()),
        ("ppt/slides/_rels/slide1.xml.rels", slide_rels.as_bytes()),
    ];
    entries.extend_from_slice(more);
    zip(&entries)
}

fn deck(shapes: &str) -> Vec<u8> {
    pptx(&slide(shapes), &[], &[], "", &[])
}

fn drawio(cells: &str) -> Vec<u8> {
    format!(
        r#"<mxfile host="{S}" agent="{S}" modified="x"><diagram name="Page"><mxGraphModel><root><mxCell id="0"/><mxCell id="1" parent="0"/>{cells}</root></mxGraphModel></diagram></mxfile>"#
    )
    .into_bytes()
}

fn shape_cell(value: &str, style: &str, attributes: &str) -> String {
    format!(
        r#"<mxCell id="2" parent="1" vertex="1" value="{value}" style="{style}" {attributes}><mxGeometry as="geometry"/></mxCell>"#
    )
}

/// A ZIP file with a comment.
fn with_comment(mut raw: Vec<u8>, comment: &[u8]) -> Vec<u8> {
    let at = raw.len() - 2;
    raw[at..].copy_from_slice(&(comment.len() as u16).to_le_bytes());
    raw.extend_from_slice(comment);
    raw
}

// --------------------------------------------------------------------------------- cases

fn word_cases() -> Vec<Case> {
    let n = ItemKind::Nosos;
    let rstyle = r#"<w:rStyle w:val="H"/>"#;
    let hidden_character = style("H", V, "character", "");
    let styles_part = format!("<w:styles {W}>{hidden_character}</w:styles>");
    let with_styles = |document_rels: &str, styles_name: &str, target: &str| {
        let document = format!(
            "<w:document {W}><w:body>{}</w:body></w:document>",
            t(rstyle)
        );
        let rels = rels(&[("s", "styles", target)]);
        zip(&[
            ("word/document.xml", document.as_bytes()),
            (styles_name, styles_part.as_bytes()),
            (document_rels, rels.as_bytes()),
        ])
    };
    let lone_document = |xml: Vec<u8>| {
        let rels = rels(&[]);
        zip(&[
            ("word/document.xml", &xml),
            ("word/_rels/document.xml.rels", rels.as_bytes()),
        ])
    };
    let vanished = format!(
        "<w:document {W}><w:body>{}</w:body></w:document>",
        t("<w:vanish/>")
    );
    let utf16: Vec<u8> = format!(r#"<?xml version="1.0" encoding="UTF-16"?>{vanished}"#)
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    let utf16 = [vec![0xFF, 0xFE], utf16].concat();
    let strict = vanished.replace(
        "http://schemas.openxmlformats.org/wordprocessingml/2006/main",
        "http://purl.oclc.org/ooxml/wordprocessingml/main",
    );
    let table = |style: &str, cell: &str| {
        format!(
            r#"<w:tbl><w:tblPr><w:tblStyle w:val="{style}"/></w:tblPr><w:tblGrid/><w:tr><w:tc>{cell}</w:tc></w:tr></w:tbl>"#
        )
    };
    let numbering = |body: &str| {
        docx(
            &text("", "ok"),
            "",
            &[("f", "numbering", "n.xml")],
            &[(
                "word/n.xml",
                format!("<w:numbering {W}>{body}</w:numbering>").as_bytes(),
            )],
        )
    };
    let fonts =
        format!(r#"<w:fonts {W}><w:font w:name="{S}"><w:altName w:val="{S}"/></w:font></w:fonts>"#);
    let effects = format!("<w:styles {W}>{hidden_character}</w:styles>");
    let names = format!(
        r#"<w:p w14:paraId="{S}" w:rsidR="{S}"><w:bookmarkStart w:id="1" w:name="{S}"/><w:bookmarkEnd w:id="1"/><w:ins w:id="1" w:author="{S}"><w:r><w:t>ok</w:t></w:r></w:ins><w:del w:id="2" w:author="{S}"><w:r><w:delText>{S}</w:delText></w:r></w:del><w:sdt><w:sdtPr><w:alias w:val="{S}"/><w:tag w:val="{S}"/></w:sdtPr><w:sdtContent><w:r><w:t>k</w:t></w:r></w:sdtContent></w:sdt><w:smartTag w:uri="{S}" w:element="{S}"><w:r><w:t>k</w:t></w:r></w:smartTag><w:customXml w:uri="{S}" w:element="{S}"><w:r><w:t>k</w:t></w:r></w:customXml><w:hyperlink r:id="h" w:tooltip="{S}"><w:r><w:t>k</w:t></w:r></w:hyperlink><w:fldSimple w:instr="{S}"><w:r><w:t>k</w:t></w:r></w:fldSimple><w:r><w:fldChar w:fldCharType="begin"><w:ffData><w:name w:val="{S}"/></w:ffData></w:fldChar></w:r><w:r><w:instrText>{S}</w:instrText></w:r><w:r><w:commentReference w:id="1"/></w:r></w:p>"#
    );
    let link = format!("http://x/{S}");
    let s = S.as_bytes();
    vec![
        gone("w_vanish_val_empty_ns", n, doc(&format!(r#"<w:p><w:r><w:rPr><w:vanish w:val="on"/></w:rPr><w:t>{S}</w:t></w:r></w:p>"#), "")),
        refused("w_vanish_capital", n, doc(&format!(r#"<w:p><w:r><w:rPr><w:vanish w:val="True"/></w:rPr><w:t>{S}</w:t></w:r></w:p>"#), ""), TemplateRefusal::Damaged),
        gone("w_style_based_on_chain", n, doc(
            &format!(r#"<w:p><w:pPr><w:pStyle w:val="C"/></w:pPr><w:r><w:t>{S}</w:t></w:r></w:p>"#),
            &(style("A", V, "paragraph", "") + &style("B", r#"<w:basedOn w:val="A"/>"#, "paragraph", "") + &style("C", r#"<w:basedOn w:val="B"/>"#, "paragraph", "")),
        )),
        gone("w_unknown_style_falls_to_hidden_default", n, doc(
            &format!(r#"<w:p><w:pPr><w:pStyle w:val="Nope"/></w:pPr><w:r><w:t>{S}</w:t></w:r></w:p>"#),
            &style("N", V, "paragraph", r#"w:default="1""#),
        )),
        gone("w_rstyle_unknown", n, doc(&t(r#"<w:rStyle w:val="Nope"/>"#), &style("N", V, "character", r#"w:default="1""#))),
        gone("w_docdefaults", n, doc(&t(""), &format!("<w:docDefaults><w:rPrDefault>{V}</w:rPrDefault></w:docDefaults>"))),
        gone("w_table_style_cond", n, doc(&table("T", &t("")), &style("T", &format!(r#"<w:tblStylePr w:type="firstRow">{V}</w:tblStylePr>"#), "table", ""))),
        gone("w_nested_table_in_hidden_table", n, doc(
            &table("T", &format!("<w:tbl><w:tblPr/><w:tblGrid/><w:tr><w:tc>{}</w:tc></w:tr></w:tbl><w:p/>", t(""))),
            &style("T", V, "table", ""),
        )),
        gone("w_style_in_effects_part", n, docx(
            &t(rstyle), "",
            &[("e", "http://schemas.microsoft.com/office/2007/relationships/stylesWithEffects", "swe.xml")],
            &[("word/swe.xml", effects.as_bytes())],
        )),
        gone("w_white", n, doc(&t(r#"<w:color w:val="FFFFFF"/>"#), "")),
        gone("w_size1", n, doc(&t(r#"<w:sz w:val="1"/>"#), "")),
        gone("w_scale1", n, doc(&t(r#"<w:w w:val="1"/>"#), "")),
        gone("w_white_by_style", n, doc(&t(rstyle), &style("H", r#"<w:rPr><w:color w:val="FFFFFF"/></w:rPr>"#, "character", ""))),
        gone("w_white_w14", n, doc(&t("<w14:textFill><w14:noFill/></w14:textFill>"), "")),
        gone("w_exact_row_1", n, doc(&format!(r#"<w:tbl><w:tblPr/><w:tblGrid/><w:tr><w:trPr><w:trHeight w:val="1" w:hRule="exact"/></w:trPr><w:tc>{}</w:tc></w:tr></w:tbl>"#, t("")), "")),
        gone("w_frame_off_page", n, doc(&format!(r#"<w:p><w:pPr><w:framePr w:w="100" w:x="-30000" w:y="-30000" w:hAnchor="page" w:vAnchor="page"/></w:pPr><w:r><w:t>{S}</w:t></w:r></w:p>"#), "")),
        gone("w_names_everywhere", n, docx(&names, "",
            &[("h", "hyperlink", &link), ("c", "comments", "comments.xml"), ("f", "footnotes", "footnotes.xml")],
            &[("word/comments.xml", s), ("word/footnotes.xml", s), ("docProps/core.xml", s), ("docProps/app.xml", s), ("docProps/custom.xml", s), ("docProps/thumbnail.jpeg", s), ("customXml/item1.xml", s), ("word/vbaProject.bin", s), ("word/embeddings/oleObject1.bin", s), ("word/people.xml", s)],
        )),
        gone("w_attached_template_rel", n, docx("<w:p/>", "", &[("t", "attachedTemplate", &link)], &[])),
        gone("w_unreferenced_image", n, docx("<w:p/>", "", &[("i", "image", "media/i.png")], &[("word/media/i.png", s)])),
        gone("w_style_name", n, doc(&text("", "ok"), &style("a1", &format!(r#"<w:name w:val="{S}"/>"#), "paragraph", ""))),
        gone("w_style_id", n, doc(&text("", "ok"), &style(S, "", "paragraph", ""))),
        gone("w_style_aliases_rsid", n, doc(&text("", "ok"), &style("a1", &format!(r#"<w:aliases w:val="{S}"/><w:rsid w:val="{S}"/>"#), "paragraph", ""))),
        gone("w_font_altname", n, docx(&text("", "ok"), "", &[("f", "fontTable", "f.xml")], &[("word/f.xml", fonts.as_bytes())])),
        gone("w_num_leveltext_unused", n, numbering(&format!(r#"<w:abstractNum w:abstractNumId="0"><w:nsid w:val="{S}"/><w:lvl w:ilvl="0"><w:lvlText w:val="{S}"/></w:lvl></w:abstractNum>"#))),
        gone("w_num_hidden_level", n, numbering(&format!(r#"<w:abstractNum w:abstractNumId="0"><w:lvl w:ilvl="0"><w:lvlText w:val="{S}"/>{V}</w:lvl></w:abstractNum>"#))),
        refused("w_mc_choice", n, doc(&format!(r#"<w:p><mc:AlternateContent><mc:Choice Requires="w14"><w:r><w:t>{S}</w:t></w:r></mc:Choice><mc:Fallback><w:r><w:t>ok</w:t></w:r></mc:Fallback></mc:AlternateContent></w:p>"#), ""), TemplateRefusal::Versions),
        refused("w_mc_fallback_secret", n, doc(&format!(r#"<w:p><mc:AlternateContent><mc:Choice Requires="w14"><w:r><w:t>ok</w:t></w:r></mc:Choice><mc:Fallback><w:r><w:t>{S}</w:t></w:r></mc:Fallback></mc:AlternateContent></w:p>"#), ""), TemplateRefusal::Versions),
        gone("w_mc_around_rpr_vanish", n, doc(&format!(r#"<w:p><w:r><mc:AlternateContent><mc:Choice Requires="w"><w:rPr><w:vanish/></w:rPr></mc:Choice></mc:AlternateContent><w:t>{S}</w:t></w:r></w:p>"#), "")),
        gone("w_mc_vanish_inside_rpr", n, doc(&format!(r#"<w:p><w:r><w:rPr><mc:AlternateContent><mc:Choice Requires="w14"><w:vanish/></mc:Choice><mc:Fallback><w:vanish/></mc:Fallback></mc:AlternateContent></w:rPr><w:t>{S}</w:t></w:r></w:p>"#), "")),
        refused("w_mc_ppr_style", n, doc(
            &format!(r#"<w:p><mc:AlternateContent><mc:Choice Requires="w14"/><mc:Fallback><w:pPr><w:pStyle w:val="H"/></w:pPr></mc:Fallback></mc:AlternateContent><w:r><w:t>{S}</w:t></w:r></w:p>"#),
            &style("H", V, "paragraph", ""),
        ), TemplateRefusal::Versions),
        refused("w_mc_in_styles", n, doc(&t(rstyle), &format!(r#"<mc:AlternateContent><mc:Choice Requires="w14"/><mc:Fallback>{hidden_character}</mc:Fallback></mc:AlternateContent>"#)), TemplateRefusal::Versions),
        gone("w_duplicate_vanish", n, doc(&format!(r#"<w:p><w:r><w:rPr><w:vanish w:val="0"/><w:vanish/></w:rPr><w:t>{S}</w:t></w:r></w:p>"#), "")),
        gone("w_row_hidden", n, doc(&format!("<w:tbl><w:tblPr/><w:tblGrid/><w:tr><w:trPr><w:hidden/></w:trPr><w:tc>{}</w:tc></w:tr></w:tbl>", t("")), "")),
        gone("w_xml_comment_pi", n, doc(&format!(r#"<!--{S}--><?x {S}?><w:p xmlns:z="urn:{S}"/>"#), "")),
        gone("w_lang_attr", n, doc(&format!(r#"<w:p><w:r><w:rPr><w:lang w:val="{S}"/></w:rPr><w:t>ok</w:t></w:r></w:p>"#), "")),
        gone("w_zip_comment", n, with_comment(doc(&text("", "ok"), ""), s)),
        refused("w_utf16", n, lone_document(utf16), TemplateRefusal::TextEncoding),
        refused("w_utf7_decl", n, lone_document(format!(r#"<?xml version="1.0" encoding="UTF-7"?>{vanished}"#).into_bytes()), TemplateRefusal::TextEncoding),
        refused("w_decl_quote", n, lone_document(format!(r#"<?xml version="1.0" encoding=“UTF-8”?>{vanished}"#).into_bytes()), TemplateRefusal::Damaged),
        refused("w_strict", n, lone_document(strict.into_bytes()), TemplateRefusal::StrictFormat),
        gone("w_case_rels", n, with_styles("word/_rels/document.xml.rels", "word/Styles.xml", "styles.xml")),
        gone("w_rels_case", n, with_styles("word/_rels/Document.xml.rels", "word/styles.xml", "styles.xml")),
        gone("w_rels_percent", n, with_styles("word/_rels/document.xml.rels", "word/styles.xml", "%73tyles.xml")),
    ]
}

fn excel_cases() -> Vec<Case> {
    let x = ItemKind::Jadawel;
    let coloured = |styles: &str| {
        xlsx(
            ONE,
            &[&row(
                &format!(r#"<c r="A1" s="1" t="str"><v>{S}</v></c>"#),
                "",
            )],
            "",
            styles,
            &[],
            &[],
        )
    };
    let format = |code: &str| {
        coloured(&format!(
            r#"<numFmts><numFmt numFmtId="170" formatCode="{code}"/></numFmts><cellXfs><xf/><xf numFmtId="170"/></cellXfs>"#
        ))
    };
    let alternative = |sheet: String| book(&sheet);
    let s = S.as_bytes();
    vec![
        gone(
            "x_white",
            x,
            coloured(
                r#"<fonts><font/><font><color rgb="FFFFFFFF"/></font></fonts><cellXfs><xf/><xf fontId="1" applyFont="1"/></cellXfs>"#,
            ),
        ),
        gone("x_fmt_3semi", x, format(";;;")),
        gone("x_fmt_color3semi", x, format("[White];;;")),
        gone(
            "x_fmt_general_text_hidden",
            x,
            format("General;General;General;"),
        ),
        gone("x_fmt_text_blank_literal", x, format("0;0;0;&quot;&quot;")),
        gone("x_fmt_underscore", x, format(";;;_)")),
        gone("x_fmt_backslash", x, format(r";;;\ ")),
        gone("x_fmt_star", x, format(";;;* ")),
        gone(
            "x_style_xf_fmt",
            x,
            coloured(
                r#"<numFmts><numFmt numFmtId="170" formatCode=";;;"/></numFmts><cellStyleXfs><xf numFmtId="170"/></cellStyleXfs><cellXfs><xf/><xf xfId="0"/></cellXfs>"#,
            ),
        ),
        gone(
            "x_merged_covered",
            x,
            book(
                &(row(
                    &format!(r#"<c r="A1"><v>1</v></c><c r="B1" t="str"><v>{S}</v></c>"#),
                    "",
                ) + r#"<mergeCells><mergeCell ref="A1:B1"/></mergeCells>"#),
            ),
        ),
        gone(
            "x_zeroheight",
            x,
            book(
                &(r#"<sheetFormatPr defaultRowHeight="15" zeroHeight="1"/>"#.to_owned()
                    + &row(&cell(), "")),
            ),
        ),
        gone(
            "x_tiny_height",
            x,
            book(&row(&cell(), r#"ht="0.1" customHeight="1""#)),
        ),
        gone(
            "x_tiny_width",
            x,
            book(
                &(r#"<cols><col min="1" max="1" width="0.01" customWidth="1"/></cols>"#.to_owned()
                    + &row(&cell(), "")),
            ),
        ),
        gone(
            "x_hidden_col_True",
            x,
            book(
                &(r#"<cols><col min="1" max="1" hidden="true"/></cols>"#.to_owned()
                    + &row(&cell(), "")),
            ),
        ),
        gone(
            "x_row_no_ref",
            x,
            book(&format!(
                r#"<cols><col min="2" max="2" hidden="1"/></cols><sheetData><row><c t="str"><v>a</v></c><c t="str"><v>{S}</v></c></row></sheetData>"#
            )),
        ),
        gone(
            "x_rich_phonetic",
            x,
            xlsx(
                ONE,
                &[&row(r#"<c r="A1" t="s"><v>0</v></c>"#, "")],
                &format!(
                    r#"<si><r><t>ok</t></r><rPh sb="0" eb="1"><t>{S}</t></rPh><phoneticPr fontId="1"/></si>"#
                ),
                "",
                &[],
                &[],
            ),
        ),
        refused(
            "x_mc_sheetdata",
            x,
            alternative(format!(
                r#"<mc:AlternateContent><mc:Choice Requires="x14"/><mc:Fallback><sheetData><row r="1" hidden="1">{}</row></sheetData></mc:Fallback></mc:AlternateContent>"#,
                cell()
            )),
            TemplateRefusal::Versions,
        ),
        refused(
            "x_mc_row",
            x,
            alternative(format!(
                r#"<sheetData><mc:AlternateContent><mc:Choice Requires="x14"/><mc:Fallback><row r="1" hidden="1">{}</row></mc:Fallback></mc:AlternateContent></sheetData>"#,
                cell()
            )),
            TemplateRefusal::Versions,
        ),
        refused(
            "x_mc_cols",
            x,
            alternative(format!(
                r#"<mc:AlternateContent><mc:Choice Requires="x14"/><mc:Fallback><cols><col min="1" max="1" hidden="1" width="0"/></cols></mc:Fallback></mc:AlternateContent>{}"#,
                row(&cell(), "")
            )),
            TemplateRefusal::Versions,
        ),
        // Office knows `x14`, picks this branch, and the unknown `<x>` element in the
        // workbook is refused rather than kept.
        refused(
            "x_mc_workbook_sheets",
            x,
            xlsx(
                &format!(
                    r#"<mc:AlternateContent><mc:Choice Requires="x14"><x>{S}</x></mc:Choice></mc:AlternateContent>{ONE}"#
                ),
                &[&row("", "")],
                "",
                "",
                &[],
                &[],
            ),
            TemplateRefusal::Unknown,
        ),
        gone(
            "x_pivot_links",
            x,
            xlsx(
                &format!(
                    r#"{ONE}<pivotCaches><pivotCache cacheId="1" r:id="pc"/></pivotCaches><externalReferences><externalReference r:id="x"/></externalReferences><definedNames><definedName name="a" comment="{S}" hidden="0">[1]S!A1</definedName></definedNames>"#
                ),
                &[&row(
                    r#"<c r="A1"><f>[1]SECRET9!A1</f><v>3</v></c><c r="B1"><f>WEBSERVICE("http://SECRET9")</f><v>3</v></c>"#,
                    "",
                )],
                "",
                "",
                &[
                    ("pc", "pivotCacheDefinition", "pivotCache/d.xml"),
                    ("x", "externalLink", "externalLinks/e.xml"),
                    (
                        "v",
                        "http://schemas.microsoft.com/office/2006/relationships/vbaProject",
                        "vbaProject.bin",
                    ),
                ],
                &[
                    ("xl/pivotCache/d.xml", s),
                    ("xl/externalLinks/e.xml", s),
                    ("xl/vbaProject.bin", s),
                    ("xl/comments1.xml", s),
                    ("xl/threadedComments/t.xml", s),
                    ("xl/persons/person.xml", s),
                ],
            ),
        ),
        gone(
            "x_style_names",
            x,
            xlsx(
                ONE,
                &[&row(r#"<c r="A1"><v>1</v></c>"#, "")],
                "",
                &format!(
                    r#"<cellXfs><xf/></cellXfs><cellStyles><cellStyle name="{S}" xfId="0"/></cellStyles>"#
                ),
                &[],
                &[],
            ),
        ),
        gone(
            "x_unused_numfmt",
            x,
            xlsx(
                ONE,
                &[&row(r#"<c r="A1"><v>1</v></c>"#, "")],
                "",
                &format!(
                    r#"<numFmts><numFmt numFmtId="170" formatCode="&quot;{S}&quot;0"/></numFmts><cellXfs><xf/></cellXfs>"#
                ),
                &[],
                &[],
            ),
        ),
        gone(
            "x_hidden_sheet_indirect",
            x,
            xlsx(
                r#"<sheets><sheet name="Public" sheetId="1" r:id="rId1"/><sheet name="SECRET9" sheetId="2" state="veryHidden" r:id="rId2"/></sheets>"#,
                &[
                    &(row(
                        r#"<c r="A1"><f>INDIRECT("SECRET9!A1")</f><v>3</v></c><c r="B1"><f>SUM(Public:SECRET9!A1)</f><v>3</v></c>"#,
                        "",
                    ) + r#"<dataValidations><dataValidation sqref="A1" type="list"><formula1>SECRET9!A1:A9</formula1></dataValidation></dataValidations><conditionalFormatting sqref="A1"><cfRule type="expression" priority="1"><formula>SECRET9!A1&gt;0</formula></cfRule></conditionalFormatting>"#),
                    &row("", ""),
                ],
                "",
                "",
                &[],
                &[],
            ),
        ),
        gone(
            "x_formula_hidden_col_literal",
            x,
            book(
                &(r#"<cols><col min="2" max="2" hidden="1" width="0"/></cols>"#.to_owned()
                    + &row(
                        r#"<c r="A1"><f>B1</f><v>5</v></c><c r="B1" t="inlineStr"><is><t>SECRET9</t></is></c>"#,
                        "",
                    )),
            ),
        ),
        gone(
            "x_hidden_row_cf_white",
            x,
            xlsx(
                ONE,
                &[&(row(&cell(), "")
                    + r#"<conditionalFormatting sqref="A1"><cfRule type="expression" dxfId="0" priority="1"><formula>TRUE</formula></cfRule></conditionalFormatting>"#)],
                "",
                r#"<dxfs><dxf><font><color rgb="FFFFFFFF"/></font></dxf></dxfs>"#,
                &[],
                &[],
            ),
        ),
        gone(
            "x_error_prompt",
            x,
            book(
                &(row("", "")
                    + &format!(
                        r#"<dataValidations><dataValidation sqref="A1" prompt="{S}"/></dataValidations>"#
                    )),
            ),
        ),
    ]
}

fn powerpoint_cases() -> Vec<Case> {
    let p = ItemKind::Shara2e7;
    let off = r#"<a:xfrm><a:off x="-9000000" y="0"/><a:ext cx="100" cy="100"/></a:xfrm>"#;
    let s = S.as_bytes();
    let link = format!("http://x/{S}");
    let master = sld(
        "",
        "sldMaster",
        r#"<p:clrMap bg1="lt1" tx1="dk1" bg2="lt2" tx2="dk2" accent1="accent1" accent2="accent2" accent3="accent3" accent4="accent4" accent5="accent5" accent6="accent6" hlink="hlink" folHlink="folHlink"/><p:sldLayoutIdLst><p:sldLayoutId id="1" r:id="a"/><p:sldLayoutId id="2" r:id="b"/></p:sldLayoutIdLst>"#,
    );
    let layout_one = sld(&shape("ok"), "sldLayout", "");
    let layout_two = sld(&shape(S), "sldLayout", "");
    let to_master = rels(&[("m", "slideMaster", "../slideMasters/m.xml")]);
    let to_layouts = rels(&[
        ("a", "slideLayout", "../slideLayouts/l1.xml"),
        ("b", "slideLayout", "../slideLayouts/l2.xml"),
    ]);
    let orphan = slide(&shape(S));
    let table = |cells: &str, columns: &str, name: &str| {
        format!(
            r#"<p:graphicFrame><p:nvGraphicFramePr><p:cNvPr id="4" {name}/><p:cNvGraphicFramePr/><p:nvPr/></p:nvGraphicFramePr><p:xfrm/><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/table"><a:tbl><a:tblPr/><a:tblGrid>{columns}</a:tblGrid><a:tr h="1">{cells}</a:tr></a:tbl></a:graphicData></a:graphic></p:graphicFrame>"#
        )
    };
    let hidden_fallback = shape(S).replace(r#"name="t""#, r#"name="t" hidden="1""#);
    vec![
        gone("p_off_slide", p, deck(&sp(S, off, "", "t", ""))),
        gone("p_white", p, deck(&sp(S, "", r#"<a:solidFill><a:srgbClr val="FFFFFF"/></a:solidFill>"#, "t", ""))),
        gone("p_text_nofill", p, deck(&sp(S, "", "<a:noFill/>", "t", ""))),
        gone("p_alpha0", p, deck(&sp(S, "", r#"<a:solidFill><a:srgbClr val="000000"><a:alpha val="0"/></a:srgbClr></a:solidFill>"#, "t", ""))),
        gone("p_size1", p, deck(&sp(S, "", "", "t", r#"sz="100""#))),
        gone("p_zero_shape", p, deck(&sp(S, r#"<a:xfrm><a:off x="0" y="0"/><a:ext cx="0" cy="0"/></a:xfrm>"#, "", "t", ""))),
        gone("p_shape_name", p, deck(&sp("ok", "", "", S, ""))),
        gone("p_notes_comments_custshow", p, pptx(
            &sld(&shape("ok"), "sld", &format!(r#"<p:timing><p:tnLst/></p:timing><p:extLst><p:ext uri="{S}"/></p:extLst>"#)),
            &[("n", "notesSlide", "../n.xml"), ("c", "comments", "../c.xml"), ("t", "tags", "../t.xml"), ("o", "oleObject", &link)],
            &[("ppt/n.xml", s), ("ppt/c.xml", s), ("ppt/t.xml", s), ("ppt/commentAuthors.xml", s)],
            &format!(r#"<p:custShowLst><p:custShow name="{S}" id="0"><p:sldLst/></p:custShow></p:custShowLst><p:custDataLst><p:tags r:id="q"/></p:custDataLst><p:modifyVerifier userId="{S}"/>"#),
            &[("ca", "commentAuthors", "commentAuthors.xml")],
        )),
        gone("p_unused_layout", p, pptx(
            &slide(&shape("ok")),
            &[("l", "slideLayout", "../slideLayouts/l1.xml")],
            &[
                ("ppt/slideLayouts/l1.xml", layout_one.as_bytes()),
                ("ppt/slideLayouts/_rels/l1.xml.rels", to_master.as_bytes()),
                ("ppt/slideLayouts/l2.xml", layout_two.as_bytes()),
                ("ppt/slideLayouts/_rels/l2.xml.rels", to_master.as_bytes()),
                ("ppt/slideMasters/m.xml", master.as_bytes()),
                ("ppt/slideMasters/_rels/m.xml.rels", to_layouts.as_bytes()),
            ],
            "", &[],
        )),
        gone("p_orphan_slide", p, pptx(&slide(&shape("ok")), &[], &[("ppt/slides/slide9.xml", orphan.as_bytes())], "", &[("z", "slide", "slides/slide9.xml")])),
        refused("p_mc_hidden", p, deck(&format!(r#"<mc:AlternateContent><mc:Choice Requires="p14">{}</mc:Choice><mc:Fallback>{hidden_fallback}</mc:Fallback></mc:AlternateContent>"#, shape("a"))), TemplateRefusal::Versions),
        refused("p_mc_cnvpr", p, deck(&shape(S).replace(r#"<p:cNvPr id="2" name="t"/>"#, r#"<mc:AlternateContent><mc:Choice Requires="p14"/><mc:Fallback><p:cNvPr id="2" name="t" hidden="1"/></mc:Fallback></mc:AlternateContent>"#)), TemplateRefusal::Versions),
        gone("p_table_title", p, deck(&table(r#"<a:tc><a:txBody><a:bodyPr/><a:p><a:r><a:t>ok</a:t></a:r></a:p></a:txBody></a:tc>"#, r#"<a:gridCol w="1"/>"#, &format!(r#"name="{S}" descr="{S}""#)))),
        gone("p_merged_table_cell", p, deck(&table(
            &format!(r#"<a:tc gridSpan="2"><a:txBody><a:bodyPr/><a:p/></a:txBody></a:tc><a:tc hMerge="1"><a:txBody><a:bodyPr/><a:p><a:r><a:t>{S}</a:t></a:r></a:p></a:txBody></a:tc>"#),
            r#"<a:gridCol w="1"/><a:gridCol w="1"/>"#,
            r#"name="x""#,
        ))),
    ]
}

fn diagram_cases() -> Vec<Case> {
    let d = ItemKind::Rosoom;
    let html = |inner: &str| drawio(&shape_cell(inner, "html=1", ""));
    vec![
        gone("d_meta", d, drawio(&shape_cell("ok", "", ""))),
        gone("d_hidden", d, drawio(&shape_cell(S, "", r#"visible="0""#))),
        gone("d_op0", d, drawio(&shape_cell(S, "opacity=0", ""))),
        gone(
            "d_white",
            d,
            drawio(&shape_cell(S, "fontColor=#FFFFFF", "")),
        ),
        gone(
            "d_fontcolor_none",
            d,
            drawio(&shape_cell(S, "fontColor=none", "")),
        ),
        gone("d_html_comment", d, html(&format!("&lt;!--{S}--&gt;ok"))),
        refused(
            "d_html_display",
            d,
            html(&format!(
                "&lt;div style=&quot;display:none&quot;&gt;{S}&lt;/div&gt;"
            )),
            TemplateRefusal::LabelFormatting,
        ),
        refused(
            "d_html_transparent",
            d,
            html(&format!(
                "&lt;span style=&quot;color:transparent&quot;&gt;{S}&lt;/span&gt;"
            )),
            TemplateRefusal::LabelFormatting,
        ),
        refused(
            "d_html_indent",
            d,
            html(&format!(
                "&lt;div style=&quot;text-indent:-9999px&quot;&gt;{S}&lt;/div&gt;"
            )),
            TemplateRefusal::LabelFormatting,
        ),
        gone(
            "d_collapsed",
            d,
            drawio(
                &(shape_cell("ok", "", r#"collapsed="1""#)
                    + &format!(
                        r#"<mxCell id="3" parent="2" vertex="1" value="{S}"><mxGeometry as="geometry"/></mxCell>"#
                    )),
            ),
        ),
        gone(
            "d_custom",
            d,
            drawio(&format!(
                r#"<object label="ok" id="2" owner="{S}" tooltip="{S}" link="{S}"><mxCell parent="1" vertex="1"><mxGeometry as="geometry"/></mxCell></object>"#
            )),
        ),
    ]
}

fn has_marker(bytes: &[u8]) -> bool {
    String::from_utf8_lossy(bytes)
        .to_lowercase()
        .contains(&S.to_lowercase())
}

fn check(cases: Vec<Case>) {
    let mut wrong = Vec::new();
    for case in cases {
        if matches!(case.then, Then::Gone) {
            assert!(
                has_marker(&case.bytes),
                "{}: the case does not carry the marker",
                case.name
            );
        }
        let result = sanitize_template_bytes(case.kind, &case.bytes, None, None);
        match (&case.then, result) {
            (Then::Gone, Ok(out)) => {
                let kept: Vec<String> = if out.starts_with(b"PK") {
                    unzip(&out)
                        .into_iter()
                        .filter(|(name, data)| has_marker(name.as_bytes()) || has_marker(data))
                        .map(|(name, _)| name)
                        .collect()
                } else if has_marker(&out) {
                    vec![String::from("the file")]
                } else {
                    Vec::new()
                };
                if !kept.is_empty() || has_marker(&out) {
                    wrong.push(format!("{}: the marker is still in {kept:?}", case.name));
                }
            }
            (Then::Gone, Err(error)) => {
                wrong.push(format!(
                    "{}: refused ({:?}), but should be cleaned",
                    case.name, error.refusal
                ));
            }
            (Then::Refused(reason), Err(error)) => {
                if error.refusal != Some(*reason) {
                    wrong.push(format!(
                        "{}: refused for {:?}, not {reason:?}",
                        case.name, error.refusal
                    ));
                }
            }
            (Then::Refused(reason), Ok(_)) => {
                wrong.push(format!(
                    "{}: accepted, but should be refused for {reason:?}",
                    case.name
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn word_hiding_is_removed_or_refused() {
    check(word_cases());
}

#[test]
fn excel_hiding_is_removed_or_refused() {
    check(excel_cases());
}

#[test]
fn powerpoint_hiding_is_removed_or_refused() {
    check(powerpoint_cases());
}

#[test]
fn diagram_hiding_is_removed_or_refused() {
    check(diagram_cases());
}

/// What a case shows stays: cleaning removes only what can't be seen.
#[test]
fn what_is_shown_stays() {
    let out = sanitize_template_bytes(
        ItemKind::Nosos,
        &doc(
            &(text("", "Shown") + &t(r#"<w:color w:val="FFFFFF"/>"#)),
            "",
        ),
        None,
        None,
    )
    .expect("cleaned");
    let body = part(&out, "word/document.xml");
    assert!(
        body.contains("<w:t>Shown</w:t>") && !body.contains(S),
        "{body}"
    );

    let out = sanitize_template_bytes(
        ItemKind::Jadawel,
        &book(&(row(r#"<c r="A1" t="str"><v>Shown</v></c>"#, "") + "")),
        None,
        None,
    )
    .expect("cleaned");
    assert!(part(&out, "xl/worksheets/sheet1.xml").contains("Shown"));

    let out = sanitize_template_bytes(ItemKind::Shara2e7, &deck(&shape("Shown")), None, None)
        .expect("cleaned");
    assert!(part(&out, "ppt/slides/slide1.xml").contains("Shown"));
}

// ------------------------------------------------------------------------- text boxes

const WPS: &str = r#"xmlns:wps="http://schemas.microsoft.com/office/word/2010/wordprocessingShape" xmlns:v="urn:schemas-microsoft-com:vml""#;

/// A Word paragraph holding a shape with a text box: `fill` is its shape fill, `size` its
/// width and height in EMU, `body` its text box properties and `text` its paragraphs.
fn text_box(fill: &str, size: (u32, u32), body: &str, text: &str) -> String {
    let (cx, cy) = size;
    format!(
        r#"<w:p><w:r><w:drawing><wp:anchor distT="0" distB="0" distL="0" distR="0" simplePos="0" relativeHeight="1" behindDoc="0" locked="0" layoutInCell="1" allowOverlap="1"><wp:simplePos x="0" y="0"/><wp:positionH relativeFrom="page"><wp:posOffset>914400</wp:posOffset></wp:positionH><wp:positionV relativeFrom="page"><wp:posOffset>914400</wp:posOffset></wp:positionV><wp:extent cx="{cx}" cy="{cy}"/><wp:effectExtent l="0" t="0" r="0" b="0"/><wp:wrapNone/><wp:docPr id="1" name="Text Box 1"/><wp:cNvGraphicFramePr/><a:graphic><a:graphicData uri="http://schemas.microsoft.com/office/word/2010/wordprocessingShape"><wps:wsp {WPS}><wps:cNvSpPr txBox="1"/><wps:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="{cx}" cy="{cy}"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom>{fill}</wps:spPr><wps:txbx><w:txbxContent>{text}</w:txbxContent></wps:txbx><wps:bodyPr {body}/></wps:wsp></a:graphicData></a:graphic></wp:anchor></w:drawing></w:r></w:p>"#
    )
}

const BOX: (u32, u32) = (2_743_200, 1_828_800);

#[test]
fn word_text_boxes_are_cleaned_like_the_page() {
    let n = ItemKind::Nosos;
    let clean = |body: &str| sanitize_template_bytes(n, &doc(body, ""), None, None);

    // Shown text stays; text the colour of the box, too small, or hidden goes.
    let dark = r#"<a:solidFill><a:srgbClr val="1F3864"/></a:solidFill>"#;
    let body = text_box(
        dark,
        BOX,
        "",
        &(text(r#"<w:color w:val="FFFFFF"/>"#, "On dark")
            + &t(r#"<w:color w:val="1F3864"/>"#)
            + &t(r#"<w:sz w:val="2"/>"#)
            + &t("<w:vanish/>")),
    );
    let out = clean(&body).expect("cleaned");
    let xml = part(&out, "word/document.xml");
    assert!(
        xml.contains("On dark") && xml.contains("<wps:txbx>"),
        "{xml}"
    );
    assert!(!has_marker(&out), "{xml}");

    // On a box without fill, white text is on the white page.
    let out = clean(&text_box(
        "<a:noFill/>",
        BOX,
        "",
        &t(r#"<w:color w:val="FFFFFF"/>"#),
    ))
    .expect("cleaned");
    assert!(!has_marker(&out));

    // A box too small to see goes with its text.
    let out = clean(&(text("", "Page") + &text_box("", (9, 9), "", &t("")))).expect("cleaned");
    assert!(!has_marker(&out) && part(&out, "word/document.xml").contains("Page"));

    // Word cuts off what does not fit in a box of fixed size.
    let many = t("").repeat(12);
    let error = clean(&text_box("", (2_743_200, 254_000), "", &many)).expect_err("refused");
    assert_eq!(error.refusal, Some(TemplateRefusal::HiddenFormatting));
    // A box that grows with its text shows all of it.
    let grows = text_box(
        "",
        (2_743_200, 254_000),
        "",
        &(text("", "Grows") + &text("", "More")),
    )
    .replace("<wps:bodyPr />", "<wps:bodyPr><a:spAutoFit/></wps:bodyPr>");
    let out = clean(&grows).expect("cleaned");
    assert!(part(&out, "word/document.xml").contains("More"));

    // Text over a picture can't be judged.
    let picture = r#"<a:blipFill><a:blip/><a:stretch><a:fillRect/></a:stretch></a:blipFill>"#;
    let error =
        clean(&text_box(picture, BOX, "", &text("", "Over a picture"))).expect_err("refused");
    assert_eq!(error.refusal, Some(TemplateRefusal::TextOverPicture));

    // Word's old copy of the box for Word 2007 is left out, even when it differs a little.
    let shape = text_box("", BOX, "", &text("", "[Company]"));
    let inner = shape
        .trim_start_matches("<w:p><w:r>")
        .trim_end_matches("</w:r></w:p>");
    let alternative = format!(
        r#"<w:p><w:r><mc:AlternateContent><mc:Choice Requires="wps" {WPS}>{inner}</mc:Choice><mc:Fallback><w:pict {WPS}><v:shape><v:textbox><w:txbxContent><w:p><w:r><w:t>[Company].]</w:t></w:r></w:p></w:txbxContent></v:textbox></v:shape></w:pict></mc:Fallback></mc:AlternateContent></w:r></w:p>"#
    );
    let out = clean(&alternative).expect("cleaned");
    let xml = part(&out, "word/document.xml");
    assert!(
        xml.contains("[Company]") && !xml.contains("pict") && !xml.contains(".]"),
        "{xml}"
    );
}

// ----------------------------------------------------------------------------- tables

fn table_part(columns: &str, extra: &str) -> String {
    format!(
        r#"<table {X} id="1" name="Costs" displayName="Costs" ref="A1:B3" totalsRowShown="0" comment="{S}"><autoFilter ref="A1:B3"><filterColumn colId="0"><filters><filter val="{S}"/></filters></filterColumn></autoFilter><tableColumns count="2">{columns}</tableColumns><tableStyleInfo name="TableStyleMedium2" showFirstColumn="0" showLastColumn="0" showRowStripes="1" showColumnStripes="0"/>{extra}</table>"#
    )
}

fn table_book(columns: &str, formula: &str) -> Vec<u8> {
    let sheet = format!(
        r#"<sheetData><row r="1"><c r="A1" t="str"><v>Item</v></c><c r="B1" t="str"><v>Cost</v></c></row><row r="2"><c r="A2" t="str"><v>Rent</v></c><c r="B2"><v>5</v></c></row><row r="3"><c r="A3" t="str"><v>Food</v></c><c r="B3"><v>7</v></c><c r="C3"><f>{formula}</f><v>12</v></c></row></sheetData><tableParts count="1"><tablePart r:id="t1"/></tableParts>"#
    );
    let table = table_part(columns, "");
    let sheet_rels = rels(&[("t1", "table", "../tables/table1.xml")]);
    xlsx(
        ONE,
        &[&sheet],
        "",
        "",
        &[],
        &[
            ("xl/worksheets/_rels/sheet1.xml.rels", sheet_rels.as_bytes()),
            ("xl/tables/table1.xml", table.as_bytes()),
        ],
    )
}

#[test]
fn excel_tables_keep_their_columns_and_formulas() {
    let x = ItemKind::Jadawel;
    let columns = r#"<tableColumn id="1" name="Item"/><tableColumn id="2" name="Cost" totalsRowLabel="SECRET9"/>"#;
    let out = sanitize_template_bytes(x, &table_book(columns, "SUM(Costs[Cost])"), None, None)
        .expect("cleaned");
    assert!(!has_marker(&out));
    let table = part(&out, "xl/tables/table1.xml");
    for kept in [
        r#"displayName="Costs""#,
        r#"name="Item""#,
        r#"name="Cost""#,
        r#"<autoFilter ref="A1:B3"/>"#,
        r#"name="TableStyleMedium2""#,
    ] {
        assert!(table.contains(kept), "{kept} missing in {table}");
    }
    let sheet = part(&out, "xl/worksheets/sheet1.xml");
    assert!(
        sheet.contains("<f>SUM(Costs[Cost])</f>") && sheet.contains("tablePart"),
        "{sheet}"
    );
    assert!(part(&out, "[Content_Types].xml").contains("spreadsheetml.table+xml"));

    // A column name its header cell doesn't show is hidden text.
    let hidden = format!(r#"<tableColumn id="1" name="Item"/><tableColumn id="2" name="{S}"/>"#);
    let error =
        sanitize_template_bytes(x, &table_book(&hidden, "1"), None, None).expect_err("refused");
    assert_eq!(error.refusal, Some(TemplateRefusal::HiddenFormatting));

    // A formula that reaches into another workbook still goes.
    let out = sanitize_template_bytes(x, &table_book(columns, "[1]Sheet1!A1"), None, None)
        .expect("cleaned");
    assert!(!part(&out, "xl/worksheets/sheet1.xml").contains("<f>"));
}

#[test]
fn excel_hidden_cells_keep_formulas_that_bring_no_text() {
    let x = ItemKind::Jadawel;
    let styles = r#"<numFmts><numFmt numFmtId="170" formatCode=";;;"/></numFmts><cellXfs><xf/><xf numFmtId="170"/></cellXfs>"#;
    let sheet = |formula: &str| {
        format!(
            r#"<sheetData><row r="1"><c r="A1"><v>4</v></c><c r="B1" s="1" t="str"><f>{formula}</f><v>{S}</v></c></row></sheetData>"#
        )
    };
    // The formula works the value out again from what is shown; the stored value goes.
    let out = sanitize_template_bytes(
        x,
        &xlsx(ONE, &[&sheet("A1*2")], "", styles, &[], &[]),
        None,
        None,
    )
    .expect("cleaned");
    let xml = part(&out, "xl/worksheets/sheet1.xml");
    assert!(xml.contains("<f>A1*2</f>") && !has_marker(&out), "{xml}");
    assert!(part(&out, "xl/workbook.xml").contains(r#"fullCalcOnLoad="1""#));

    // A formula that brings text of its own goes with its cell.
    let out = sanitize_template_bytes(
        x,
        &xlsx(
            ONE,
            &[&sheet("&quot;SECRET9&quot;&amp;A1")],
            "",
            styles,
            &[],
            &[],
        ),
        None,
        None,
    )
    .expect("cleaned");
    assert!(!has_marker(&out) && !part(&out, "xl/worksheets/sheet1.xml").contains("B1"));
}

// --------------------------------------------------------------------------- reasons

#[test]
fn every_refusal_says_why_in_both_languages() {
    let mut seen = std::collections::BTreeSet::new();
    for reason in TemplateRefusal::ALL {
        let (ar, en) = (reason.message_ar(), reason.message_en());
        assert!(!ar.is_empty() && !en.is_empty(), "{reason}");
        assert!(
            ar.chars().any(|c| ('\u{0600}'..='\u{06FF}').contains(&c)),
            "{reason}: {ar}"
        );
        assert!(
            seen.insert(en),
            "{reason}: the same words as another reason"
        );
    }

    // The reason reaches the person with the error.
    let shapes = r#"<p:graphicFrame><p:nvGraphicFramePr><p:cNvPr id="3" name="c"/><p:cNvGraphicFramePr/><p:nvPr/></p:nvGraphicFramePr><p:xfrm/><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/chart"/></a:graphic></p:graphicFrame>"#;
    let error = sanitize_template_bytes(ItemKind::Shara2e7, &deck(shapes), None, None)
        .expect_err("refused");
    let api = error.to_api_error();
    assert_eq!(api.reason, Some(TemplateRefusal::Chart));
    assert_eq!(api.message_en, TemplateRefusal::Chart.message_en());
    assert_eq!(api.message_ar, TemplateRefusal::Chart.message_ar());
}

// ------------------------------------------------------------------- the second re-review

/// Word with vocabularies Office does not know, at Office's own addresses.
const W2: &str = r#"xmlns:fk="http://schemas.openxmlformats.org/fake/2099" xmlns:fu="urn:schemas-microsoft-com:fake" xmlns:wps="http://schemas.microsoft.com/office/word/2010/wordprocessingShape" mc:Ignorable="w14""#;
const FAKE: &str = r#"xmlns:fk="http://schemas.openxmlformats.org/fake/2099""#;

fn docx2(body: &str, links: Links<'_>, more: More<'_>, header: Option<&str>) -> Vec<u8> {
    let mut body = body.to_owned();
    let mut all = vec![("rId1", "styles", "styles.xml")];
    all.extend_from_slice(links);
    let header = header.map(|h| format!("<w:hdr {W} {W2}>{h}</w:hdr>"));
    if header.is_some() {
        body.push_str(r#"<w:sectPr><w:headerReference w:type="default" r:id="rIdH"/></w:sectPr>"#);
        all.push(("rIdH", "header", "header1.xml"));
    }
    let document = format!("<w:document {W} {W2}><w:body>{body}</w:body></w:document>");
    let styles = format!("<w:styles {W} {W2}></w:styles>");
    let rels = rels(&all);
    let mut entries: Vec<(&str, &[u8])> = vec![
        ("word/document.xml", document.as_bytes()),
        ("word/styles.xml", styles.as_bytes()),
        ("word/_rels/document.xml.rels", rels.as_bytes()),
    ];
    if let Some(header) = &header {
        entries.push(("word/header1.xml", header.as_bytes()));
    }
    entries.extend_from_slice(more);
    zip(&entries)
}

/// A run of the marker with these properties.
fn run(properties: &str) -> String {
    format!("<w:r><w:rPr>{properties}</w:rPr><w:t>{S}</w:t></w:r>")
}

/// A theme whose first accent and first light colour are these.
fn theme(accent1: &str) -> String {
    let slot = |name: &str, value: &str| format!("<a:{name}>{value}</a:{name}>");
    let mut colours = slot("dk1", r#"<a:sysClr val="windowText" lastClr="000000"/>"#)
        + &slot("lt1", r#"<a:sysClr val="window" lastClr="FFFFFF"/>"#)
        + &slot("dk2", r#"<a:srgbClr val="44546A"/>"#)
        + &slot("lt2", r#"<a:srgbClr val="E7E6E6"/>"#)
        + &slot("accent1", accent1);
    for i in 2..=6 {
        colours += &slot(&format!("accent{i}"), r#"<a:srgbClr val="ED7D31"/>"#);
    }
    colours += &slot("hlink", r#"<a:srgbClr val="0563C1"/>"#);
    colours += &slot("folHlink", r#"<a:srgbClr val="954F72"/>"#);
    let font = r#"<a:latin typeface="Calibri"/><a:ea typeface=""/><a:cs typeface=""/>"#;
    let fill = r#"<a:solidFill><a:schemeClr val="phClr"/></a:solidFill>"#.repeat(3);
    let line =
        r#"<a:ln w="6350"><a:solidFill><a:schemeClr val="phClr"/></a:solidFill></a:ln>"#.repeat(3);
    let effect = "<a:effectStyle><a:effectLst/></a:effectStyle>".repeat(3);
    format!(
        r#"<a:theme xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" name="T"><a:themeElements><a:clrScheme name="T">{colours}</a:clrScheme><a:fontScheme name="T"><a:majorFont>{font}</a:majorFont><a:minorFont>{font}</a:minorFont></a:fontScheme><a:fmtScheme name="T"><a:fillStyleLst>{fill}</a:fillStyleLst><a:lnStyleLst>{line}</a:lnStyleLst><a:effectStyleLst>{effect}</a:effectStyleLst><a:bgFillStyleLst>{fill}</a:bgFillStyleLst></a:fmtScheme></a:themeElements></a:theme>"#
    )
}

/// A white picture, eight pixels square.
fn white_png() -> Vec<u8> {
    fn chunk(out: &mut Vec<u8>, kind: &[u8], data: &[u8]) {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let mut body = kind.to_vec();
        body.extend_from_slice(data);
        out.extend_from_slice(&body);
        out.extend_from_slice(&files::crc32(&body).to_be_bytes());
    }
    let mut raw = Vec::new();
    for _ in 0..8 {
        raw.push(0u8);
        raw.extend_from_slice(&[255u8; 24]);
    }
    // A zlib stream of one stored block.
    let mut zlib = vec![0x78, 0x01, 0x01];
    zlib.extend_from_slice(&(raw.len() as u16).to_le_bytes());
    zlib.extend_from_slice(&(!(raw.len() as u16)).to_le_bytes());
    zlib.extend_from_slice(&raw);
    let (mut a, mut b) = (1u32, 0u32);
    for byte in &raw {
        a = (a + u32::from(*byte)) % 65_521;
        b = (b + a) % 65_521;
    }
    zlib.extend_from_slice(&((b << 16) | a).to_be_bytes());
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut header = Vec::new();
    header.extend_from_slice(&8u32.to_be_bytes());
    header.extend_from_slice(&8u32.to_be_bytes());
    header.extend_from_slice(&[8, 2, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &header);
    chunk(&mut out, b"IDAT", &zlib);
    chunk(&mut out, b"IEND", &[]);
    out
}

const FRAME: &str = r#"<a:xfrm><a:off x="0" y="0"/><a:ext cx="3000000" cy="1000000"/></a:xfrm>"#;

/// A slide of the marker filled with this.
fn painted(fill: &str) -> Vec<u8> {
    deck(&sp(S, FRAME, fill, "t", ""))
}

fn solid(colour: &str) -> String {
    format!("<a:solidFill>{colour}</a:solidFill>")
}

/// A Word text box of the marker, inline.
fn word_box(run_properties: &str, fill: &str, marker: &str) -> String {
    let shape = format!(
        r#"<wps:wsp><wps:cNvSpPr txBox="1"/><wps:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="2000000" cy="800000"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom>{fill}</wps:spPr><wps:txbx><w:txbxContent><w:p><w:r><w:rPr>{run_properties}</w:rPr><w:t>{marker}</w:t></w:r></w:p></w:txbxContent></wps:txbx><wps:bodyPr/></wps:wsp>"#
    );
    format!(
        r#"<w:r><w:drawing><wp:inline><wp:extent cx="2000000" cy="800000"/><wp:docPr id="5" name="x"/><a:graphic><a:graphicData uri="http://schemas.microsoft.com/office/word/2010/wordprocessingShape">{shape}</a:graphicData></a:graphic></wp:inline></w:drawing></w:r>"#
    )
}

const WHITE_FILL: &str = r#"<a:solidFill><a:srgbClr val="FFFFFF"/></a:solidFill>"#;
const WHITE_TEXT: &str = r#"<w:color w:val="FFFFFF"/>"#;

fn word_table(cells: &str) -> String {
    format!(
        r#"<w:tbl><w:tblPr/><w:tblGrid><w:gridCol w:w="5000"/></w:tblGrid>{cells}</w:tbl><w:p/>"#
    )
}

/// A slide with a table of one cell of the marker.
fn slide_table(run: &str, cell: &str) -> Vec<u8> {
    deck(&format!(
        r#"<p:graphicFrame><p:nvGraphicFramePr><p:cNvPr id="4" name="x"/><p:cNvGraphicFramePr/><p:nvPr/></p:nvGraphicFramePr><p:xfrm><a:off x="0" y="0"/><a:ext cx="3000000" cy="1000000"/></p:xfrm><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/table"><a:tbl><a:tblPr/><a:tblGrid><a:gridCol w="3000000"/></a:tblGrid><a:tr h="1000000"><a:tc><a:txBody><a:bodyPr/><a:p><a:r><a:rPr lang="en-US">{run}</a:rPr><a:t>{S}</a:t></a:r></a:p></a:txBody>{cell}</a:tc></a:tr></a:tbl></a:graphicData></a:graphic></p:graphicFrame>"#
    ))
}

const MAP: &str = r#"<p:clrMap bg1="lt1" tx1="dk1" bg2="lt2" tx2="dk2" accent1="accent1" accent2="accent2" accent3="accent3" accent4="accent4" accent5="accent5" accent6="accent6" hlink="hlink" folHlink="folHlink"/>"#;
const WHITE_LEVEL: &str = r#"<a:lvl1pPr><a:defRPr><a:solidFill><a:schemeClr val="bg1"/></a:solidFill></a:defRPr></a:lvl1pPr>"#;
const TEXT_LEVEL: &str = r#"<a:lvl1pPr><a:defRPr><a:solidFill><a:schemeClr val="tx1"/></a:solidFill></a:defRPr></a:lvl1pPr>"#;
const BODY: &str = r#"<p:ph type="body" idx="1"/>"#;
const PLACE: &str =
    r#"<a:xfrm><a:off x="500000" y="500000"/><a:ext cx="6000000" cy="3000000"/></a:xfrm>"#;

fn holder(text: &str, ph: &str, list: &str, frame: &str) -> String {
    format!(
        r#"<p:sp><p:nvSpPr><p:cNvPr id="3" name="p"/><p:cNvSpPr/><p:nvPr>{ph}</p:nvPr></p:nvSpPr><p:spPr>{frame}</p:spPr><p:txBody><a:bodyPr/><a:lstStyle>{list}</a:lstStyle><a:p><a:r><a:rPr lang="en-US"/><a:t>{text}</a:t></a:r></a:p></p:txBody></p:sp>"#
    )
}

/// A slide whose placeholder takes what it shows from its layout and master.
struct Chain<'a> {
    slide: &'a str,
    layout: &'a str,
    master: &'a str,
    master_list: &'a str,
    text_styles: &'a str,
    layout_after: &'a str,
    master_frame: &'a str,
}

impl Default for Chain<'_> {
    fn default() -> Self {
        Chain {
            slide: BODY,
            layout: BODY,
            master: BODY,
            master_list: "",
            text_styles: "",
            layout_after: "",
            master_frame: PLACE,
        }
    }
}

fn chain(c: Chain<'_>) -> Vec<u8> {
    let master = sld(
        &holder("Click", c.master, c.master_list, c.master_frame),
        "sldMaster",
        &format!(
            r#"{MAP}<p:sldLayoutIdLst><p:sldLayoutId id="2147483649" r:id="l"/></p:sldLayoutIdLst>{}"#,
            c.text_styles
        ),
    );
    let layout = sld(
        &holder("Click", c.layout, "", ""),
        "sldLayout",
        c.layout_after,
    );
    let slide = slide(&holder(S, c.slide, "", ""));
    let layout_rels = rels(&[("m", "slideMaster", "../slideMasters/slideMaster1.xml")]);
    let master_rels = rels(&[
        ("l", "slideLayout", "../slideLayouts/slideLayout1.xml"),
        ("t", "theme", "../theme/theme1.xml"),
    ]);
    let theme = theme(r#"<a:srgbClr val="4472C4"/>"#);
    pptx(
        &slide,
        &[("l", "slideLayout", "../slideLayouts/slideLayout1.xml")],
        &[
            ("ppt/slideLayouts/slideLayout1.xml", layout.as_bytes()),
            (
                "ppt/slideLayouts/_rels/slideLayout1.xml.rels",
                layout_rels.as_bytes(),
            ),
            ("ppt/slideMasters/slideMaster1.xml", master.as_bytes()),
            (
                "ppt/slideMasters/_rels/slideMaster1.xml.rels",
                master_rels.as_bytes(),
            ),
            ("ppt/theme/theme1.xml", theme.as_bytes()),
        ],
        "",
        &[("m", "slideMaster", "slideMasters/slideMaster1.xml")],
    )
}

/// An Excel cell of the marker in format 1, with these styles.
fn styled_cell(styles: &str) -> Vec<u8> {
    xlsx(
        ONE,
        &[&row(
            &format!(r#"<c r="A1" s="1" t="str"><v>{S}</v></c>"#),
            "",
        )],
        "",
        styles,
        &[],
        &[],
    )
}

const WHITE_FONT: &str = r#"<fonts><font/><font><color rgb="FFFFFFFF"/></font></fonts><cellXfs><xf/><xf fontId="1" applyFont="1"/></cellXfs>"#;

fn second_review_cases() -> Vec<Case> {
    use ItemKind::{Jadawel as Sheet, Nosos as Word, Shara2e7 as Deck};
    let v = "<w:vanish/>";
    let alt = |choice: &str, then: &str, otherwise: &str| {
        format!(
            r#"<mc:AlternateContent><mc:Choice Requires="{choice}">{then}</mc:Choice><mc:Fallback>{otherwise}</mc:Fallback></mc:AlternateContent>"#
        )
    };
    let fake_word = |requires: &str| {
        docx2(
            &format!("<w:p>{}</w:p>", alt(requires, &run(""), &run(v))),
            &[],
            &[],
            None,
        )
    };
    let hidden_shape = sp(S, "", "", "t", "").replace(r#"name="t""#, r#"name="t" hidden="1""#);
    let (theme_links, white_theme) = (
        [("rIdT", "theme", "theme/theme1.xml")],
        theme(r#"<a:prstClr val="aliceBlue"/>"#),
    );
    let plain_theme = theme(r#"<a:srgbClr val="4472C4"/>"#);
    let png = white_png();
    let picture_link = [("i", "image", "../media/i.png")];
    let grey_pattern = r#"<fills><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill>"#;
    vec![
        // Office knows none of these vocabularies: it shows the Fallback, which hides.
        gone("ac_w_fakeuri", Word, fake_word("fk")),
        gone("ac_w_fakeurn", Word, fake_word("fu")),
        gone("ac_w_multi", Word, fake_word("w fk")),
        gone("ac_w_undeclared", Word, fake_word("zz")),
        gone(
            "ac_w_nested_fake",
            Word,
            docx2(
                &format!(
                    "<w:p>{}</w:p>",
                    alt("w", &alt("fk", &run(""), &run(v)), &run(v))
                ),
                &[],
                &[],
                None,
            ),
        ),
        gone(
            "ac_w_rpr_fake",
            Word,
            docx2(
                &format!(
                    "<w:p><w:r><w:rPr>{}</w:rPr><w:t>{S}</w:t></w:r></w:p>",
                    alt("fk", "<w:b/>", v)
                ),
                &[],
                &[],
                None,
            ),
        ),
        gone(
            "ac_p_fakeuri",
            Deck,
            deck(&format!(
                r#"<mc:AlternateContent {FAKE}><mc:Choice Requires="fk">{}</mc:Choice><mc:Fallback>{hidden_shape}</mc:Fallback></mc:AlternateContent>"#,
                sp(S, "", "", "t", "")
            )),
        ),
        gone(
            "ac_x_fakeuri",
            Sheet,
            xlsx(
                ONE,
                &[&format!(
                    r#"<sheetData><mc:AlternateContent {FAKE}><mc:Choice Requires="fk"><row r="1"><c r="A1" t="str"><v>{S}</v></c></row></mc:Choice><mc:Fallback><row r="1" hidden="1"><c r="A1" t="str"><v>{S}</v></c></row></mc:Fallback></mc:AlternateContent></sheetData>"#
                )],
                "",
                "",
                &[],
                &[],
            ),
        ),
        // Colours worked out in full.
        gone(
            "col_p_rgbmods_white",
            Deck,
            painted(&solid(r#"<a:srgbClr val="000000"><a:red val="100000"/><a:green val="100000"/><a:blue val="100000"/></a:srgbClr>"#)),
        ),
        gone(
            "col_p_rgboff_white",
            Deck,
            painted(&solid(r#"<a:srgbClr val="000000"><a:redOff val="100000"/><a:greenOff val="100000"/><a:blueOff val="100000"/></a:srgbClr>"#)),
        ),
        gone("col_p_prst_aliceblue", Deck, painted(&solid(r#"<a:prstClr val="aliceBlue"/>"#))),
        gone("col_p_prst_white", Deck, painted(&solid(r#"<a:prstClr val="white"/>"#))),
        gone("col_p_sysclr_btnface", Deck, painted(&solid(r#"<a:sysClr val="btnFace"/>"#))),
        gone(
            "col_p_tint5",
            Deck,
            painted(&solid(r#"<a:srgbClr val="000000"><a:tint val="3000"/></a:srgbClr>"#)),
        ),
        gone(
            "col_p_lummod",
            Deck,
            painted(&solid(r#"<a:srgbClr val="808080"><a:lumMod val="10000"/><a:lumOff val="90000"/></a:srgbClr>"#)),
        ),
        gone(
            "col_p_pattfill_text",
            Deck,
            painted(r#"<a:pattFill prst="pct5"><a:fgClr><a:srgbClr val="FFFFFF"/></a:fgClr><a:bgClr><a:srgbClr val="FFFFFF"/></a:bgClr></a:pattFill>"#),
        ),
        gone(
            "col_w_theme_aliceblue",
            Word,
            docx2(
                &format!("<w:p>{}</w:p>", run(r#"<w:color w:val="000000" w:themeColor="accent1"/>"#)),
                &theme_links,
                &[("word/theme/theme1.xml", white_theme.as_bytes())],
                None,
            ),
        ),
        gone(
            "col_w_themetint",
            Word,
            docx2(
                &format!(
                    "<w:p>{}</w:p>",
                    run(r#"<w:color w:val="000000" w:themeColor="accent1" w:themeTint="0D"/>"#)
                ),
                &theme_links,
                &[("word/theme/theme1.xml", plain_theme.as_bytes())],
                None,
            ),
        ),
        // The template keeps `w:color` and leaves Word 2010's text fill out: either hides.
        gone(
            "col_w_w14fill_vs_color",
            Word,
            docx2(
                &format!(
                    "<w:p>{}</w:p>",
                    run(r#"<w:color w:val="FFFFFF"/><w14:textFill><w14:solidFill><w14:srgbClr w14:val="000000"/></w14:solidFill></w14:textFill>"#)
                ),
                &[],
                &[],
                None,
            ),
        ),
        gone(
            "col_w_w14_gradfill_white",
            Word,
            docx2(
                &format!(
                    "<w:p>{}</w:p>",
                    run(r#"<w14:textFill><w14:gradFill><w14:gsLst><w14:gs w14:pos="0"><w14:srgbClr w14:val="FFFFFF"/></w14:gs><w14:gs w14:pos="100000"><w14:srgbClr w14:val="FFFFFF"/></w14:gs></w14:gsLst></w14:gradFill></w14:textFill>"#)
                ),
                &[],
                &[],
                None,
            ),
        ),
        gone(
            "col_x_tint",
            Sheet,
            styled_cell(&format!(
                r#"<fonts><font/><font><color theme="1" tint="0.97"/></font></fonts>{grey_pattern}</fills><cellXfs><xf/><xf fontId="1" applyFont="1"/></cellXfs>"#
            )),
        ),
        gone(
            "col_x_gradient",
            Sheet,
            styled_cell(&format!(
                r#"<fonts><font/><font><color rgb="FFFFFFFF"/></font></fonts>{grey_pattern}<fill><gradientFill degree="90"><stop position="0"><color rgb="FFFFFFFF"/></stop><stop position="1"><color rgb="FFFFFFFF"/></stop></gradientFill></fill></fills><cellXfs><xf/><xf fontId="1" fillId="2" applyFont="1" applyFill="1"/></cellXfs>"#
            )),
        ),
        gone(
            "col_x_darkhoriz",
            Sheet,
            styled_cell(&format!(
                r#"<fonts><font/><font><color rgb="FFFFFFFF"/></font></fonts>{grey_pattern}<fill><patternFill patternType="darkHorizontal"><fgColor rgb="FFFFFFFF"/><bgColor rgb="FFFFFFFF"/></patternFill></fill></fills><cellXfs><xf/><xf fontId="1" fillId="2" applyFont="1" applyFill="1"/></cellXfs>"#
            )),
        ),
        // Text boxes in tables and headers, and tables on slides.
        gone(
            "tb_w_table_white",
            Word,
            docx2(
                &word_table(&format!(
                    "<w:tr><w:tc><w:p>{}</w:p></w:tc></w:tr>",
                    word_box(WHITE_TEXT, WHITE_FILL, S)
                )),
                &[],
                &[],
                None,
            ),
        ),
        gone(
            "tb_w_header_white",
            Word,
            docx2(
                "<w:p/>",
                &[],
                &[],
                Some(&format!("<w:p>{}</w:p>", word_box(WHITE_TEXT, WHITE_FILL, S))),
            ),
        ),
        gone(
            "tb_w_header_vanish",
            Word,
            docx2(
                "<w:p/>",
                &[],
                &[],
                Some(&format!("<w:p>{}</w:p>", word_box(v, WHITE_FILL, S))),
            ),
        ),
        gone(
            "tb_w_table_merged",
            Word,
            docx2(
                &word_table(&format!(
                    "<w:tr><w:tc><w:p/></w:tc></w:tr><w:tr><w:tc><w:tcPr><w:vMerge/></w:tcPr><w:p>{}</w:p></w:tc></w:tr>",
                    word_box("", WHITE_FILL, S)
                )),
                &[],
                &[],
                None,
            ),
        ),
        gone("tb_p_table_white_nofill", Deck, slide_table(WHITE_FILL, "")),
        gone(
            "tb_p_table_white_cellfill",
            Deck,
            slide_table(WHITE_FILL, &format!("<a:tcPr>{WHITE_FILL}</a:tcPr>")),
        ),
        refused(
            "tb_p_blipfill_white",
            Deck,
            pptx(
                &slide(&format!(
                    r#"<p:sp><p:nvSpPr><p:cNvPr id="2" name="t"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr><p:spPr>{FRAME}<a:blipFill><a:blip r:embed="i"/><a:stretch><a:fillRect/></a:stretch></a:blipFill></p:spPr><p:txBody><a:bodyPr/><a:p><a:r><a:rPr lang="en-US">{WHITE_FILL}</a:rPr><a:t>{S}</a:t></a:r></a:p></p:txBody></p:sp>"#
                )),
                &picture_link,
                &[("ppt/media/i.png", &png)],
                "",
                &[],
            ),
            TemplateRefusal::TextOverPicture,
        ),
        refused(
            "tb_p_bgpicture_white",
            Deck,
            pptx(
                &slide(&sp(S, FRAME, WHITE_FILL, "t", "")).replace(
                    "<p:cSld>",
                    r#"<p:cSld><p:bg><p:bgPr><a:blipFill><a:blip r:embed="i"/><a:stretch><a:fillRect/></a:stretch></a:blipFill><a:effectLst/></p:bgPr></p:bg>"#,
                ),
                &picture_link,
                &[("ppt/media/i.png", &png)],
                "",
                &[],
            ),
            TemplateRefusal::TextOverPicture,
        ),
        // Placeholders three levels deep.
        gone(
            "ph3_master_lst_white",
            Deck,
            chain(Chain {
                master_list: WHITE_LEVEL,
                ..Chain::default()
            }),
        ),
        gone(
            "ph3_txstyles_white",
            Deck,
            chain(Chain {
                text_styles: &format!(
                    "<p:txStyles><p:titleStyle/><p:bodyStyle>{WHITE_LEVEL}</p:bodyStyle><p:otherStyle/></p:txStyles>"
                ),
                ..Chain::default()
            }),
        ),
        gone(
            "ph3_layout_clrmap_white",
            Deck,
            chain(Chain {
                master_list: TEXT_LEVEL,
                layout_after: r#"<p:clrMapOvr><a:overrideClrMapping bg1="lt1" tx1="lt1" bg2="lt2" tx2="dk2" accent1="accent1" accent2="accent2" accent3="accent3" accent4="accent4" accent5="accent5" accent6="accent6" hlink="hlink" folHlink="folHlink"/></p:clrMapOvr>"#,
                ..Chain::default()
            }),
        ),
        gone(
            "ph3_idx_only",
            Deck,
            chain(Chain {
                slide: r#"<p:ph idx="1"/>"#,
                layout: r#"<p:ph type="subTitle" idx="1"/>"#,
                master_list: WHITE_LEVEL,
                ..Chain::default()
            }),
        ),
        gone(
            "ph3_master_offslide",
            Deck,
            chain(Chain {
                master_frame: r#"<a:xfrm><a:off x="-9000000" y="0"/><a:ext cx="100" cy="100"/></a:xfrm>"#,
                ..Chain::default()
            }),
        ),
        // Names and formulas that spell out text.
        gone(
            "nm_x_unused_literal",
            Sheet,
            xlsx(
                &format!(r#"{ONE}<definedNames><definedName name="Notes">"{S}"</definedName></definedNames>"#),
                &[&row(r#"<c r="A1"><v>1</v></c>"#, "")],
                "",
                "",
                &[],
                &[],
            ),
        ),
        gone(
            "nm_x_used_white",
            Sheet,
            xlsx(
                &format!(r#"{ONE}<definedNames><definedName name="Notes">"{S}"</definedName></definedNames>"#),
                &[&row(&format!(r#"<c r="A1" s="1" t="str"><f>Notes</f><v>{S}</v></c>"#), "")],
                "",
                WHITE_FONT,
                &[],
                &[],
            ),
        ),
        gone(
            "nm_x_char_white",
            Sheet,
            xlsx(
                ONE,
                &[&row(
                    r#"<c r="A1" s="1" t="str"><f>CHAR(83)&amp;CHAR(69)&amp;CHAR(67)&amp;CHAR(82)&amp;CHAR(69)&amp;CHAR(84)&amp;CHAR(57)</f><v>SECRET9</v></c>"#,
                    "",
                )],
                "",
                WHITE_FONT,
                &[],
                &[],
            ),
        ),
        gone(
            "nm_x_formula_white_uncached",
            Sheet,
            xlsx(
                ONE,
                &[&row(
                    &format!(r#"<c r="A1" s="1"><f>&quot;{S}&quot;</f></c>"#),
                    "",
                )],
                "",
                WHITE_FONT,
                &[],
                &[],
            ),
        ),
    ]
}

#[test]
fn second_review_hiding_is_removed_or_refused() {
    check(second_review_cases());

    // An uncached CHAR() formula on a white-on-white cell has no literal marker in its
    // XML, so check directly that the formula cell is removed.
    let out = sanitize_template_bytes(
        ItemKind::Jadawel,
        &xlsx(
            ONE,
            &[&row(
                r#"<c r="A1" s="1"><f>CHAR(83)&amp;CHAR(69)&amp;CHAR(67)&amp;CHAR(82)&amp;CHAR(69)&amp;CHAR(84)&amp;CHAR(57)</f></c>"#,
                "",
            )],
            "",
            WHITE_FONT,
            &[],
            &[],
        ),
        None,
        None,
    )
    .expect("cleaned");
    let sheet = part(&out, "xl/worksheets/sheet1.xml");
    assert!(!sheet.contains("CHAR") && !sheet.contains("A1"), "{sheet}");
}

/// Office shows the first branch it knows, and the template keeps what it shows; text a
/// table, a placeholder or a name shows stays too.
#[test]
fn what_office_shows_from_these_stays() {
    let v = "<w:vanish/>";
    let word = |raw: Vec<u8>| {
        let out = sanitize_template_bytes(ItemKind::Nosos, &raw, None, None).expect("cleaned");
        part(&out, "word/document.xml")
    };
    // Office knows Word 2010's vocabulary, so it shows the first branch.
    let body = word(docx2(
        &format!(
            r#"<w:p><mc:AlternateContent><mc:Choice Requires="w14">{}</mc:Choice><mc:Fallback><mc:AlternateContent><mc:Choice Requires="w">{}</mc:Choice><mc:Fallback>{}</mc:Fallback></mc:AlternateContent></mc:Fallback></mc:AlternateContent></w:p>"#,
            run(""),
            run(v),
            run("")
        ),
        &[],
        &[],
        None,
    ));
    assert!(body.contains(S), "{body}");

    let body = word(docx2(
        &word_table(&format!(
            "<w:tr><w:tc><w:p>{}</w:p></w:tc></w:tr>",
            word_box("", "<a:noFill/>", "VISIBLE1")
        )),
        &[],
        &[],
        None,
    ));
    assert!(body.contains("VISIBLE1"), "{body}");

    let out = sanitize_template_bytes(
        ItemKind::Shara2e7,
        &chain(Chain {
            master_list: TEXT_LEVEL,
            ..Chain::default()
        }),
        None,
        None,
    )
    .expect("cleaned");
    assert!(part(&out, "ppt/slides/slide1.xml").contains(S));

    let black = r#"<a:solidFill><a:srgbClr val="000000"/></a:solidFill>"#;
    let out = sanitize_template_bytes(ItemKind::Shara2e7, &slide_table(black, ""), None, None)
        .expect("cleaned");
    assert!(part(&out, "ppt/slides/slide1.xml").contains(S));

    // A name a shown cell uses stays, with what it says.
    let out = sanitize_template_bytes(
        ItemKind::Jadawel,
        &xlsx(
            r#"<sheets><sheet name="Public" sheetId="1" r:id="rId1"/></sheets><definedNames><definedName name="Company">"Acme"</definedName></definedNames>"#,
            &[&row(r#"<c r="A1" t="str"><f>Company</f><v>Acme</v></c>"#, "")],
            "",
            "",
            &[],
            &[],
        ),
        None,
        None,
    )
    .expect("cleaned");
    assert!(part(&out, "xl/workbook.xml").contains("Company"));
    assert!(part(&out, "xl/worksheets/sheet1.xml").contains("Acme"));
}

#[test]
fn excel_explicit_xf_overrides_preserve_visible_heading_and_hide_inherited_blends() {
    let x = ItemKind::Jadawel;
    // cellStyleXfs:
    //   0 = Normal (black font 0, no fill 0, General numFmt 0)
    //   1 = HiddenWhite (white font 1, no fill 0)
    //   2 = HiddenFormat (numFmt 170 = ";;;")
    // fonts:
    //   0 = explicit black
    //   1 = white
    //   2 = automatic/default black (no <color>)
    // fills:
    //   0 = none
    //   1 = gray125
    //   2 = solid black
    let styles = r#"
        <numFmts><numFmt numFmtId="170" formatCode=";;;"/></numFmts>
        <fonts>
            <font><sz val="11"/><color rgb="FF000000"/></font>
            <font><sz val="11"/><color rgb="FFFFFFFF"/></font>
            <font><sz val="11"/></font>
        </fonts>
        <fills>
            <fill><patternFill patternType="none"/></fill>
            <fill><patternFill patternType="gray125"/></fill>
            <fill><patternFill patternType="solid"><fgColor rgb="FF000000"/></patternFill></fill>
        </fills>
        <cellStyleXfs>
            <xf numFmtId="0" fontId="0" fillId="0"/>
            <xf numFmtId="0" fontId="1" fillId="0"/>
            <xf numFmtId="170" fontId="0" fillId="0"/>
            <xf numFmtId="0" fontId="2" fillId="0"/>
        </cellStyleXfs>
        <cellXfs>
            <xf numFmtId="0" fontId="0" fillId="0" xfId="0"/>
            <xf numFmtId="0" fontId="1" fillId="2" xfId="0" applyFont="1" applyFill="1"/>
            <xf fontId="1" fillId="2" xfId="0"/>
            <xf fillId="2" xfId="0" applyFill="1"/>
            <xf fontId="0" fillId="0" xfId="1" applyFont="0"/>
            <xf fontId="1" fillId="0" xfId="0" applyFont="0"/>
            <xf numFmtId="0" xfId="2" applyNumberFormat="1"/>
            <xf xfId="2"/>
            <xf fillId="2" xfId="3" applyFill="1"/>
        </cellXfs>
    "#;
    let sheet = row(
        &format!(
            r#"
            <c r="A1" s="1" t="str"><v>HeadingExplicit</v></c>
            <c r="B1" s="2" t="str"><v>HeadingImplicit</v></c>
            <c r="C1" s="3" t="str"><v>{S}BlackOnBlack</v></c>
            <c r="D1" s="4" t="str"><v>{S}InheritedWhite</v></c>
            <c r="E1" s="5" t="str"><v>{S}DirectWhiteApply0</v></c>
            <c r="F1" s="6" t="str"><v>FormatOverride</v></c>
            <c r="G1" s="7" t="str"><v>{S}InheritedSemi</v></c>
            <c r="H1" s="8" t="str"><v>{S}AutoBlackOnBlack</v></c>
            "#
        ),
        "",
    );
    let out = sanitize_template_bytes(x, &xlsx(ONE, &[&sheet], "", styles, &[], &[]), None, None)
        .expect("cleaned");
    let xml = part(&out, "xl/worksheets/sheet1.xml");
    assert!(
        xml.contains("HeadingExplicit"),
        "white-on-black heading with applyFont/applyFill=1 must survive: {xml}"
    );
    assert!(
        xml.contains("HeadingImplicit"),
        "white-on-black heading with explicit fontId/fillId must survive: {xml}"
    );
    assert!(
        xml.contains("FormatOverride"),
        "explicit numFmt override over ;;; style must survive: {xml}"
    );
    assert!(
        !has_marker(&out),
        "all inherited hidden cells must still be stripped: {xml}"
    );
}

#[test]
fn excel_numeric_formula_with_string_criteria_survives_text_hiding_format() {
    let x = ItemKind::Jadawel;
    let styles = r#"
        <numFmts>
            <numFmt numFmtId="170" formatCode="0;-0;0;"/>
            <numFmt numFmtId="171" formatCode=";;;"/>
        </numFmts>
        <cellXfs>
            <xf numFmtId="0"/>
            <xf numFmtId="170" applyNumberFormat="1"/>
            <xf numFmtId="171" applyNumberFormat="1"/>
        </cellXfs>
    "#;
    let sheet = format!(
        r#"<sheetData>
            <row r="1">
                <c r="A1" s="1"><f>SUMIF(A2:A10,"Paid",B2:B10)</f><v>125</v></c>
                <c r="B1" s="1" t="n"><f>COUNTIF(A2:A10,"Paid")</f><v>3</v></c>
                <c r="C1" s="1"><f t="shared" ref="C1:C2" si="0">SUMIFS(B2:B10,A2:A10,"Paid",C2:C10,"&gt;0")</f><v>200</v></c>
                <c r="D1" s="1" t="str"><f>"{S}"</f><v>{S}</v></c>
                <c r="E1" s="1"><f>"{S}"</f></c>
                <c r="F1" s="1"><f>"{S}"</f><v>125</v></c>
                <c r="G1" s="1"><f>IF(A2=1,"{S}",125)</f><v>125</v></c>
                <c r="H1" s="1"><f>CHAR(83)&amp;CHAR(69)</f><v>125</v></c>
                <c r="I1" s="1"><f>CONCAT("SEC","{S}")</f><v>125</v></c>
                <c r="J1" s="2"><f>SUMIF(A2:A10,"{S}",B2:B10)</f><v>125</v></c>
            </row>
            <row r="2">
                <c r="C2" s="1"><f t="shared" si="0"/><v>250</v></c>
            </row>
        </sheetData>"#
    );
    let out = sanitize_template_bytes(x, &xlsx(ONE, &[&sheet], "", styles, &[], &[]), None, None)
        .expect("cleaned");
    let xml = part(&out, "xl/worksheets/sheet1.xml");
    assert!(
        xml.contains(r#"<f>SUMIF(A2:A10,"Paid",B2:B10)</f><v>125</v>"#),
        "SUMIF numeric formula on 0;-0;0; must survive: {xml}"
    );
    assert!(
        xml.contains(r#"<f>COUNTIF(A2:A10,"Paid")</f><v>3</v>"#),
        "COUNTIF numeric formula on 0;-0;0; must survive: {xml}"
    );
    assert!(
        xml.contains("SUMIFS(B2:B10") && xml.contains("<v>200</v>") && xml.contains("<v>250</v>"),
        "shared SUMIFS numeric formulas on 0;-0;0; must survive: {xml}"
    );
    assert!(
        !has_marker(&out),
        "hidden/text-producing formulas on 0;-0;0; and ;;; must be stripped: {xml}"
    );
    assert!(
        !xml.contains("CHAR("),
        "CHAR() formula with spoofed numeric value on 0;-0;0; must be stripped: {xml}"
    );
    for removed_cell in ["D1", "E1", "F1", "G1", "H1", "I1", "J1"] {
        assert!(
            !xml.contains(&format!(r#"r="{removed_cell}""#)),
            "cell {removed_cell} must be stripped: {xml}"
        );
    }
}

#[test]
fn excel_worksheet_local_defined_names_are_scoped_per_sheet() {
    let x = ItemKind::Jadawel;
    let book = format!(
        r#"
        <sheets>
            <sheet name="HiddenSheet" sheetId="1" state="hidden" r:id="rId1"/>
            <sheet name="Public" sheetId="2" r:id="rId2"/>
            <sheet name="Summary" sheetId="3" r:id="rId3"/>
        </sheets>
        <definedNames>
            <definedName name="Rate" localSheetId="0">0.20</definedName>
            <definedName name="Rate" localSheetId="1">0.15</definedName>
            <definedName name="SecretGlobal" hidden="1">"{S}"</definedName>
            <definedName name="Tax" hidden="1">0.99</definedName>
            <definedName name="Tax" localSheetId="1">0.05</definedName>
            <definedName name="LocalSecret" localSheetId="2" hidden="1">"{S}"</definedName>
            <definedName name="HiddenText" localSheetId="2">"{S}"</definedName>
        </definedNames>
        "#
    );
    let hidden_sheet = row(&cell(), "");
    let public_sheet = row(
        r#"
        <c r="A1"><v>100</v></c>
        <c r="B1"><f>A1*Rate</f><v>15</v></c>
        <c r="C1"><f>HiddenSheet!Rate</f><v>20</v></c>
        <c r="D1"><f>SecretGlobal</f><v>1</v></c>
        <c r="E1"><f>Summary!LocalSecret</f><v>2</v></c>
        <c r="F1"><f>A1*Tax</f><v>5</v></c>
        "#,
        "",
    );
    let summary_sheet = row(
        r#"
        <c r="A1"><v>50</v></c>
        <c r="B1"><f>A1*Tax</f><v>49</v></c>
        <c r="C1"><f>LocalSecret</f><v>9</v></c>
        "#,
        "",
    );
    let out = sanitize_template_bytes(
        x,
        &xlsx(
            &book,
            &[&hidden_sheet, &public_sheet, &summary_sheet],
            "",
            "",
            &[],
            &[],
        ),
        None,
        None,
    )
    .expect("cleaned");
    assert!(!has_marker(&out), "no secret may survive");
    let wb = part(&out, "xl/workbook.xml");
    assert!(
        wb.contains(r#"<definedName name="Rate" localSheetId="0">0.15</definedName>"#),
        "Public's local Rate must survive and reindex to localSheetId=0: {wb}"
    );
    assert!(
        wb.contains(r#"<definedName name="Tax" localSheetId="0">0.05</definedName>"#),
        "Public's local Tax must survive and reindex to localSheetId=0: {wb}"
    );
    assert!(!wb.contains("SecretGlobal") && !wb.contains("LocalSecret"));

    let public_out = part(&out, "xl/worksheets/sheet1.xml");
    assert!(
        public_out.contains("<f>A1*Rate</f><v>15</v>"),
        "Public's =A1*Rate must survive: {public_out}"
    );
    assert!(
        public_out.contains("<f>A1*Tax</f><v>5</v>"),
        "Public's shadowed =A1*Tax must survive: {public_out}"
    );
    assert!(
        !public_out.contains("HiddenSheet")
            && !public_out.contains("SecretGlobal")
            && !public_out.contains("LocalSecret"),
        "unsafe formulas on Public must be stripped: {public_out}"
    );
    for kept_val in ["20", "1", "2"] {
        assert!(
            public_out.contains(&format!("<v>{kept_val}</v>")),
            "cached value {kept_val} stays on Public: {public_out}"
        );
    }

    let summary_out = part(&out, "xl/worksheets/sheet2.xml");
    assert!(
        !summary_out.contains("<f>A1*Tax</f>") && !summary_out.contains("LocalSecret"),
        "Summary formulas referencing removed global Tax or removed own LocalSecret must be stripped: {summary_out}"
    );

    // Qualified cross-sheet reference `Summary!OtherRate` on Public survives even when
    // Public's own local `OtherRate` was removed, and Public's unused text-bearing local
    // `CallerNote` is pruned even when Public references `Summary!CallerNote`.
    let book2 = format!(
        r#"
        <sheets>
            <sheet name="Public" sheetId="1" r:id="rId1"/>
            <sheet name="Summary" sheetId="2" r:id="rId2"/>
        </sheets>
        <definedNames>
            <definedName name="OtherRate" localSheetId="0" hidden="1">0.99</definedName>
            <definedName name="OtherRate" localSheetId="1">0.25</definedName>
            <definedName name="CallerNote" localSheetId="0">"{S}"</definedName>
            <definedName name="CallerNote" localSheetId="1">"Visible"</definedName>
        </definedNames>
        "#
    );
    let pub2 = row(
        r#"
        <c r="A1"><v>100</v></c>
        <c r="B1"><f>A1*Summary!OtherRate</f><v>25</v></c>
        <c r="C1" t="str"><f>Summary!CallerNote</f><v>Visible</v></c>
        "#,
        "",
    );
    let sum2 = row(r#"<c r="A1"><v>1</v></c>"#, "");
    let out2 = sanitize_template_bytes(
        x,
        &xlsx(&book2, &[&pub2, &sum2], "", "", &[], &[]),
        None,
        None,
    )
    .expect("cleaned");
    assert!(
        !has_marker(&out2),
        "Public's unused text local CallerNote must be pruned"
    );
    let pub2_out = part(&out2, "xl/worksheets/sheet1.xml");
    assert!(
        pub2_out.contains("<f>A1*Summary!OtherRate</f><v>25</v>"),
        "qualified reference to Summary's surviving local name must survive: {pub2_out}"
    );

    // Nested text helper inside a strictly numeric criterion (`COUNTIF(..., LOWER("Paid"))`)
    // preserves its visible numeric result under `0;-0;0;`.
    let styles = r#"
        <numFmts count="1"><numFmt numFmtId="164" formatCode="0;-0;0;"/></numFmts>
        <fonts count="1"><font><sz val="11"/><color rgb="FF000000"/></font></fonts>
        <fills count="2"><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill></fills>
        <borders count="1"><border/></borders>
        <cellStyleXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0"/></cellStyleXfs>
        <cellXfs count="2">
            <xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/>
            <xf numFmtId="164" fontId="0" fillId="0" borderId="0" xfId="0" applyNumberFormat="1"/>
        </cellXfs>
    "#;
    let nested_sheet = row(
        r#"<c r="A1" s="1"><f>COUNTIF(B1:B5,LOWER("Paid"))</f><v>3</v></c>"#,
        "",
    );
    let out3 = sanitize_template_bytes(
        x,
        &xlsx(
            r#"<sheets><sheet name="Sheet1" sheetId="1" r:id="rId1"/></sheets>"#,
            &[&nested_sheet],
            "",
            styles,
            &[],
            &[],
        ),
        None,
        None,
    )
    .expect("cleaned");
    let s3 = part(&out3, "xl/worksheets/sheet1.xml");
    assert!(
        s3.contains(r#"COUNTIF(B1:B5,LOWER("Paid"))"#) && s3.contains("<v>3</v>"),
        "nested LOWER() inside COUNTIF criterion must survive 0;-0;0;: {s3}"
    );

    // A style referencing an undefined custom numFmtId (>= 164) fails closed rather
    // than silently treating the cell as visible.
    let missing_custom_fmt_styles = r#"
        <fonts count="1"><font><sz val="11"/><color rgb="FF000000"/></font></fonts>
        <fills count="2"><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill></fills>
        <borders count="1"><border/></borders>
        <cellStyleXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0"/></cellStyleXfs>
        <cellXfs count="2">
            <xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/>
            <xf numFmtId="164" fontId="0" fillId="0" borderId="0" xfId="0" applyNumberFormat="1"/>
        </cellXfs>
    "#;
    let missing_fmt_sheet = row(r#"<c r="A1" s="1" t="str"><v>Visible?</v></c>"#, "");
    let missing_fmt_err = sanitize_template_bytes(
        x,
        &xlsx(
            r#"<sheets><sheet name="Sheet1" sheetId="1" r:id="rId1"/></sheets>"#,
            &[&missing_fmt_sheet],
            "",
            missing_custom_fmt_styles,
            &[],
            &[],
        ),
        None,
        None,
    )
    .expect_err("undefined custom numFmtId >= 164 must fail closed");
    assert_eq!(
        missing_fmt_err.refusal,
        Some(TemplateRefusal::HiddenFormatting),
        "undefined custom numFmtId should refuse as HiddenFormatting: {missing_fmt_err:?}"
    );
}
