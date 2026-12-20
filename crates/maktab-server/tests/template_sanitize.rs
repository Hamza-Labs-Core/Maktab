//! The template cleaner: nothing hidden, removed or personal may be published, and what is
//! shown must survive with its formatting.

#[path = "support/template_files.rs"]
mod files;

use files::{docx, docx_with, part, pptx, slide, unzip, xlsx, zip, ONE_SHEET, P, W, X};
use maktab_protocol::drive::ItemKind;
use maktab_server::drive::templates::sanitize_template_bytes;
use serde_json::{json, Value};

const SECRET: &str = "SECRET9";

fn clean(kind: ItemKind, raw: &[u8]) -> Vec<u8> {
    sanitize_template_bytes(kind, raw, None, None).expect("the file is clean enough to publish")
}

/// Clean `raw`, which must carry the secret, and check that no part or part name still does.
fn cleared(what: &str, kind: ItemKind, raw: &[u8]) -> Vec<u8> {
    let has = |bytes: &[u8]| {
        String::from_utf8_lossy(bytes)
            .to_lowercase()
            .contains(&SECRET.to_lowercase())
    };
    assert!(has(raw), "{what}: the fixture does not carry the secret");
    let out = clean(kind, raw);
    assert!(
        !has(&out),
        "{what}: leaked\n{}",
        String::from_utf8_lossy(&out)
    );
    out
}

fn refused(what: &str, kind: ItemKind, raw: &[u8]) {
    assert!(
        sanitize_template_bytes(kind, raw, None, None).is_err(),
        "{what}: must be refused"
    );
}

const PUBLIC_ROW: &str = r#"<sheetData><row r="1"><c r="A1" t="s"><v>0</v></c></row></sheetData>"#;
const SECRET_ROW: &str = r#"<sheetData><row r="1"><c r="A1" t="s"><v>1</v></c></row></sheetData>"#;

fn two_sheets(second: &str, rest: &str) -> String {
    format!(
        r#"<sheets><sheet name="Public" sheetId="1" r:id="rId1"/><sheet {second} sheetId="2" r:id="rId2"/></sheets>{rest}"#
    )
}

// --------------------------------------------------------------------------- Excel

#[test]
fn excel_shared_text_of_hidden_sheets_and_rows_is_gone() {
    let j = ItemKind::Jadawel;
    for state in [
        r#"state="hidden""#,
        r#"state='hidden'"#,
        r#"state="veryHidden""#,
        r#"state="anythingElse""#,
    ] {
        let book = two_sheets(&format!(r#"name="Salaries" {state}"#), "");
        let out = cleared(
            state,
            j,
            &xlsx(&book, &[PUBLIC_ROW, SECRET_ROW], &["Visible", SECRET], ""),
        );
        let text = String::from_utf8_lossy(&out);
        assert!(text.contains("Visible") && !text.contains("Salaries"));
    }
    for hidden in [
        r#"hidden="1""#,
        r#"hidden="true""#,
        r#"hidden = 'true'"#,
        r#"ht="0" customHeight="1""#,
    ] {
        let sheet = format!(
            r#"<sheetData><row r="1"><c r="A1" t="s"><v>1</v></c></row><row r="2" {hidden}><c r="A2" t="s"><v>0</v></c></row><row r="3"><c r="A3" t="s"><v>2</v></c></row></sheetData>"#
        );
        let out = cleared(
            hidden,
            j,
            &xlsx(ONE_SHEET, &[&sheet], &[SECRET, "First", "Last"], ""),
        );
        // The table is rebuilt, and the cells point at their own text again.
        let strings = part(&out, "xl/sharedStrings.xml");
        assert!(strings.contains("<si><t>First</t></si><si><t>Last</t></si>"));
        let sheet = part(&out, "xl/worksheets/sheet1.xml");
        assert!(sheet.contains(r#"<c r="A1" t="s"><v>0</v></c>"#));
        assert!(sheet.contains(r#"<c r="A3" t="s"><v>1</v></c>"#));
    }
}

#[test]
fn excel_hidden_columns_lose_their_cells() {
    for hidden in [
        r#"hidden="1""#,
        r#"hidden="true""#,
        r#"width="0" customWidth="1""#,
    ] {
        for (from, to) in [(2, 2), (2, 16384)] {
            let sheet = format!(
                r#"<cols><col min="1" max="1" width="20"/><col min="{from}" max="{to}" {hidden}/></cols><sheetData><row r="1"><c r="A1"><v>7</v></c><c r="B1" t="str"><v>{SECRET}</v></c></row><row r="2"><c><v>8</v></c><c t="inlineStr"><is><t>{SECRET}</t></is></c></row></sheetData>"#
            );
            let out = cleared(
                hidden,
                ItemKind::Jadawel,
                &xlsx(ONE_SHEET, &[&sheet], &[], ""),
            );
            let sheet = part(&out, "xl/worksheets/sheet1.xml");
            assert!(sheet.contains("<v>7</v>") && sheet.contains("<v>8</v>"));
            assert!(sheet.contains(r#"width="20""#) && !sheet.contains("hidden"));
        }
    }
}

#[test]
fn excel_names_and_formulas_do_not_mention_removed_sheets() {
    let names = format!(
        r#"<definedNames><definedName name="pay">'{SECRET} Pay'!$A$1</definedName><definedName name="twice">pay*2</definedName><definedName name="note" hidden="1">"{SECRET}"</definedName><definedName name="local" localSheetId="1">"{SECRET}"</definedName><definedName name="Total" comment="{SECRET}">Public!$A$1</definedName></definedNames>"#
    );
    let book = two_sheets(&format!(r#"name="{SECRET} Pay" state="hidden""#), &names);
    let sheet = format!(
        r#"<sheetData><row r="1"><c r="A1"><f>'{SECRET} Pay'!A1+1</f><v>41</v></c><c r="B1"><f>twice+1</f><v>42</v></c><c r="C1"><f>SUM(A1:B1)</f><v>83</v></c><c r="D1"><f>'C:\[{SECRET}.xlsx]S'!A1</f><v>84</v></c></row></sheetData><conditionalFormatting sqref="A1"><cfRule type="expression" priority="1"><formula>'{SECRET} Pay'!A1&gt;1</formula></cfRule></conditionalFormatting><dataValidations><dataValidation type="list" sqref="A1"><formula1>'{SECRET} Pay'!A1:A9</formula1></dataValidation><dataValidation type="list" sqref="B1"><formula1>"Yes,No"</formula1></dataValidation></dataValidations>"#
    );
    let out = cleared(
        "names",
        ItemKind::Jadawel,
        &xlsx(&book, &[&sheet, SECRET_ROW], &["a", "b"], ""),
    );
    let workbook = part(&out, "xl/workbook.xml");
    assert!(workbook.contains(r#"<definedName name="Total">Public!$A$1</definedName>"#));
    assert!(!workbook.contains("pay") && !workbook.contains("twice"));
    let sheet = part(&out, "xl/worksheets/sheet1.xml");
    for value in ["41", "42", "83", "84"] {
        assert!(sheet.contains(&format!("<v>{value}</v>")), "{value} stays");
    }
    assert!(sheet.contains("<f>SUM(A1:B1)</f>") && !sheet.contains("twice"));
    assert!(sheet.contains("Yes,No") && !sheet.contains("cfRule"));
}

#[test]
fn excel_cells_whose_format_shows_nothing_are_gone() {
    let styles = r#"<numFmts count="1"><numFmt numFmtId="170" formatCode=";;;"/></numFmts><cellXfs><xf numFmtId="0"/><xf numFmtId="170" applyNumberFormat="1"/><xf numFmtId="0"><protection hidden="1"/></xf></cellXfs>"#;
    let sheet = format!(
        r#"<sheetData><row r="1"><c r="A1" s="0"><v>5</v></c><c r="B1" s="1" t="str"><v>{SECRET}</v></c><c r="C1" s="2"><f>LEN("{SECRET}")</f><v>7</v></c></row></sheetData>"#
    );
    let out = cleared(
        "blank format",
        ItemKind::Jadawel,
        &xlsx(ONE_SHEET, &[&sheet], &[], styles),
    );
    let sheet = part(&out, "xl/worksheets/sheet1.xml");
    assert!(sheet.contains("<v>5</v>") && sheet.contains("<v>7</v>"));
}

#[test]
fn excel_people_and_places_in_the_workbook_are_gone() {
    let book = format!(
        r#"<fileSharing userName="{SECRET}"/><workbookPr codeName="{SECRET}"/><mc:AlternateContent xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006"><mc:Choice Requires="x15"><x15ac:absPath url="C:\{SECRET}" xmlns:x15ac="http://schemas.microsoft.com/office/spreadsheetml/2010/11/ac"/></mc:Choice></mc:AlternateContent>{ONE_SHEET}<customWorkbookViews><customWorkbookView name="{SECRET}"/></customWorkbookViews>"#
    );
    let sheet = format!(
        r#"{PUBLIC_ROW}<scenarios><scenario name="x" user="{SECRET}"/></scenarios><autoFilter ref="A1:A2"><filterColumn colId="0"><filters><filter val="{SECRET}"/></filters></filterColumn></autoFilter><hyperlinks><hyperlink ref="A1" display="{SECRET}"/></hyperlinks>"#
    );
    cleared(
        "workbook people",
        ItemKind::Jadawel,
        &xlsx(&book, &[&sheet], &["Visible"], ""),
    );
}

// --------------------------------------------------------------------------- Word

#[test]
fn word_revisions_leave_no_text_and_no_names() {
    let n = ItemKind::Nosos;
    let by = format!(r#"w:id="1" w:author="{SECRET}" w:date="2026-01-01T00:00:00Z""#);
    let deleted = format!(
        r#"<w:del {by}><w:r><w:delText>{SECRET}</w:delText></w:r><w:r><w:t>{SECRET}</w:t></w:r></w:del>"#
    );
    for (what, body) in [
        (
            "tracked move",
            format!(
                r#"<w:p><w:moveFromRangeStart {by} w:name="move1"/><w:moveFrom {by}><w:r><w:t>{SECRET}</w:t></w:r></w:moveFrom><w:moveFromRangeEnd w:id="1"/><w:moveToRangeStart {by} w:name="move1"/><w:moveTo {by}><w:r><w:t>Visible</w:t></w:r></w:moveTo><w:moveToRangeEnd w:id="1"/></w:p>"#
            ),
        ),
        (
            "tracked cells",
            format!(
                r#"<w:tbl><w:tr><w:tc><w:tcPr><w:cellIns {by}/></w:tcPr><w:p><w:r><w:t>Visible</w:t></w:r></w:p></w:tc><w:tc><w:tcPr><w:cellDel {by}/></w:tcPr><w:p><w:r><w:t>{SECRET}</w:t></w:r></w:p></w:tc></w:tr><w:tr><w:trPr><w:del {by}/></w:trPr><w:tc><w:p><w:r><w:t>{SECRET}</w:t></w:r></w:p></w:tc></w:tr><w:tr><w:trPr><w:hidden/></w:trPr><w:tc><w:p><w:r><w:t>{SECRET}</w:t></w:r></w:p></w:tc></w:tr></w:tbl>"#
            ),
        ),
        (
            "tracked text and formatting",
            format!(
                r#"<w:p><w:pPr><w:rPr><w:ins {by}/></w:rPr><w:pPrChange {by}><w:pPr/></w:pPrChange></w:pPr>{deleted}<w:ins {by}><w:r><w:rPr><w:b/><w:rPrChange {by}><w:rPr/></w:rPrChange></w:rPr><w:t>Visible</w:t></w:r></w:ins></w:p>"#
            ),
        ),
        (
            "comments, permissions, controls and fields",
            format!(
                r#"<w:p><w:commentRangeStart w:id="1"/><w:permStart w:id="2" w:ed="{SECRET}"/><w:bookmarkStart w:id="3" w:name="{SECRET}"/><w:sdt><w:sdtPr><w:alias w:val="{SECRET}"/><w:tag w:val="{SECRET}"/></w:sdtPr><w:sdtContent><w:r><w:t>Visible</w:t></w:r></w:sdtContent></w:sdt><w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText>HYPERLINK "https://{SECRET}"</w:instrText></w:r><w:r><w:fldChar w:fldCharType="end"/></w:r><w:hyperlink w:anchor="{SECRET}" w:tooltip="{SECRET}"><w:r><w:t> link</w:t></w:r></w:hyperlink></w:p>"#
            ),
        ),
    ] {
        let out = cleared(what, n, &docx(&body, ""));
        let text = part(&out, "word/document.xml");
        assert!(text.contains("<w:t>Visible</w:t>"), "{what}: {text}");
        assert!(!text.contains("author") && !text.contains("2026-01-01"));
    }
}

#[test]
fn word_text_hidden_by_any_style_is_gone() {
    let n = ItemKind::Nosos;
    let run =
        |props: &str, text: &str| format!(r#"<w:r><w:rPr>{props}</w:rPr><w:t>{text}</w:t></w:r>"#);
    let character = r#"<w:style w:type="character" w:styleId="H"><w:rPr><w:vanish/></w:rPr></w:style><w:style w:type="character" w:styleId="H2"><w:basedOn w:val="H"/></w:style><w:style w:type="character" w:styleId="H3"><w:basedOn w:val="H2"/><w:rPr><w:b/></w:rPr></w:style>"#;
    for (what, body, styles) in [
        ("direct", run("<w:vanish/>", SECRET), ""),
        ("on", run(r#"<w:vanish w:val="on"/>"#, SECRET), ""),
        (
            "special",
            run(r#"<w:specVanish w:val='true'/>"#, SECRET),
            "",
        ),
        ("style", run(r#"<w:rStyle w:val="H"/>"#, SECRET), character),
        (
            "inherited",
            run(r#"<w:rStyle w:val="H3"/>"#, SECRET),
            character,
        ),
        (
            "paragraph style",
            format!(
                r#"</w:p><w:p><w:pPr><w:pStyle w:val="P"/></w:pPr>{}</w:p><w:p>"#,
                run("", SECRET)
            ),
            r#"<w:style w:type="paragraph" w:styleId="P"><w:rPr><w:vanish/></w:rPr></w:style>"#,
        ),
        (
            "table style",
            format!(
                r#"</w:p><w:tbl><w:tblPr><w:tblStyle w:val="T"/></w:tblPr><w:tr><w:tc><w:p>{}</w:p></w:tc></w:tr></w:tbl><w:p>"#,
                run("", SECRET)
            ),
            r#"<w:style w:type="table" w:styleId="T"><w:tblStylePr w:type="firstRow"><w:rPr><w:vanish/></w:rPr></w:tblStylePr></w:style>"#,
        ),
    ] {
        let body = format!("<w:p>{}{body}</w:p>", run("<w:b/>", "Visible"));
        let out = cleared(what, n, &docx(&body, styles));
        assert!(
            part(&out, "word/document.xml").contains("Visible"),
            "{what}"
        );
        assert!(!part(&out, "word/styles.xml").contains("vanish"), "{what}");
    }

    // Text hidden only in the web layout is printed and shown on the page: it stays.
    let body = format!("<w:p>{}</w:p>", run("<w:webHidden/>", "Printed"));
    let text = part(&clean(n, &docx(&body, "")), "word/document.xml");
    assert!(
        text.contains("Printed") && !text.contains("webHidden"),
        "{text}"
    );

    // The default paragraph style and the document defaults apply without being named.
    for styles in [
        r#"<w:style w:type="paragraph" w:default="1" w:styleId="N"><w:rPr><w:vanish/></w:rPr></w:style>"#,
        r#"<w:docDefaults><w:rPrDefault><w:rPr><w:vanish/></w:rPr></w:rPrDefault></w:docDefaults>"#,
    ] {
        let body = format!(
            "<w:p>{}{}</w:p>",
            run(r#"<w:vanish w:val="0"/>"#, "Visible"),
            run("", SECRET)
        );
        let out = cleared("default", n, &docx(&body, styles));
        assert!(part(&out, "word/document.xml").contains("Visible"));
    }
}

/// The smallest picture of each kind, with a secret in every place that may carry one.
fn photo(kind: &str) -> Vec<u8> {
    let secret = SECRET.as_bytes();
    let chunk = |name: &[u8; 4], body: &[u8]| {
        let mut tagged = name.to_vec();
        tagged.extend_from_slice(body);
        let mut out = (body.len() as u32).to_be_bytes().to_vec();
        out.extend_from_slice(&tagged);
        out.extend_from_slice(&files::crc32(&tagged).to_be_bytes());
        out
    };
    let segment = |marker: u8, body: &[u8]| {
        let mut out = vec![0xFF, marker];
        out.extend_from_slice(&(body.len() as u16 + 2).to_be_bytes());
        out.extend_from_slice(body);
        out
    };
    let riff = |name: &[u8; 4], body: &[u8]| {
        let mut out = name.to_vec();
        out.extend_from_slice(&(body.len() as u32).to_le_bytes());
        out.extend_from_slice(body);
        if body.len() % 2 == 1 {
            out.push(0);
        }
        out
    };
    match kind {
        "png" => [
            b"\x89PNG\r\n\x1a\n".to_vec(),
            chunk(b"IHDR", &[0, 0, 0, 1, 0, 0, 0, 1, 8, 2, 0, 0, 0]),
            chunk(b"tEXt", secret),
            chunk(b"eXIf", secret),
            chunk(b"iTXt", secret),
            chunk(b"IDAT", b"pixels"),
            chunk(b"IEND", b""),
            secret.to_vec(),
        ]
        .concat(),
        "jpeg" => [
            vec![0xFF, 0xD8],
            segment(0xE0, b"JFIF\0\x01\x01\0\0\x48\0\x48\x01\x01SECRET9"),
            segment(0xE1, b"Exif\0\0GPS SECRET9"),
            segment(0xE1, b"http://ns.adobe.com/xap/1.0/\0SECRET9"),
            segment(0xED, secret),
            segment(0xFE, secret),
            segment(0xDB, &[7; 65]),
            segment(0xDA, b"scan"),
            b"pix\xFF\x00els".to_vec(),
            vec![0xFF, 0xD9],
            secret.to_vec(),
        ]
        .concat(),
        "gif" => [
            b"GIF89a\x01\0\x01\0\x80\0\0\0\0\0\xFF\xFF\xFF".to_vec(),
            b"\x21\xFE\x07SECRET9\0".to_vec(),
            b"\x21\xFF\x0BXMP DataXMP\x07SECRET9\0".to_vec(),
            b"\x2C\0\0\0\0\x01\0\x01\0\0\x02\x06pixels\0".to_vec(),
            b"\x3B".to_vec(),
            secret.to_vec(),
        ]
        .concat(),
        _ => {
            let body = [
                b"WEBP".to_vec(),
                riff(b"VP8X", &[0x2C, 0, 0, 0, 0, 0, 0, 0, 0, 0]),
                riff(b"VP8 ", b"pixels"),
                riff(b"EXIF", secret),
                riff(b"XMP ", secret),
            ]
            .concat();
            let mut out = b"RIFF".to_vec();
            out.extend_from_slice(&(body.len() as u32).to_le_bytes());
            out.extend_from_slice(&body);
            out
        }
    }
}

fn picture(props: &str) -> String {
    format!(
        r#"<w:r><w:drawing><wp:inline><wp:extent cx="914400" cy="914400"/><wp:docPr id="1" {props}/><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/picture"><pic:pic><pic:nvPicPr><pic:cNvPr id="4" {props}/><pic:cNvPicPr/></pic:nvPicPr><pic:blipFill><a:blip r:embed="pic7"/><a:stretch><a:fillRect/></a:stretch></pic:blipFill><pic:spPr/></pic:pic></a:graphicData></a:graphic></wp:inline></w:drawing></w:r>"#
    )
}

#[test]
fn pictures_keep_their_descriptions_and_lose_file_names_and_photo_data() {
    let n = ItemKind::Nosos;
    let described = format!(r#"name="{SECRET}.jpg" descr="A red flower" title="{SECRET}""#);
    for kind in ["png", "jpeg", "gif", "webp"] {
        let image = photo(kind);
        let file = format!("word/media/{SECRET}.{kind}");
        let target = format!("media/{SECRET}.{kind}");
        let out = cleared(
            kind,
            n,
            &docx_with(
                &format!("<w:p>{}</w:p>", picture(&described)),
                "",
                &[("pic7", "image", &target)],
                &[(&file, &image)],
            ),
        );
        let pictures: Vec<_> = unzip(&out)
            .into_iter()
            .filter(|(name, _)| name.starts_with("word/media/"))
            .collect();
        assert_eq!(pictures.len(), 1, "{kind}: the picture itself stays");
        assert_eq!(pictures[0].0, format!("word/media/image1.{kind}"));
        let mut pixels = pictures[0].1.windows(3).filter(|w| *w == b"pix");
        assert!(pixels.next().is_some(), "{kind}: pixels stay");
        assert!(part(&out, "word/_rels/document.xml.rels").contains("word/media/image1"));
        // What the picture shows stays, for people who can't see it.
        let text = part(&out, "word/document.xml");
        assert_eq!(text.matches(r#"descr="A red flower""#).count(), 2, "{text}");
    }

    // A description that is only a file name or a path says nothing of the picture.
    for descr in [format!("{SECRET}.png"), format!(r"C:\Users\{SECRET}\a.png")] {
        let out = cleared(
            "file name as description",
            n,
            &docx_with(
                &format!(
                    "<w:p>{}</w:p>",
                    picture(&format!(r#"name="x" descr="{descr}""#))
                ),
                "",
                &[("pic7", "image", "media/a.png")],
                &[("word/media/a.png", &photo("png"))],
            ),
        );
        assert!(!part(&out, "word/document.xml").contains("descr"));
    }

    // A picture too small to see is a dot: it goes.
    let dot = picture(r#"name="x""#).replace(r#"cx="914400" cy="914400""#, r#"cx="9" cy="9""#);
    let out = clean(
        n,
        &docx_with(
            &format!("<w:p>{dot}</w:p>"),
            "",
            &[("pic7", "image", "media/a.png")],
            &[("word/media/a.png", &photo("png"))],
        ),
    );
    assert!(!unzip(&out).iter().any(|(name, _)| name.contains("media")));

    // A hidden picture goes, and its file with it.
    let hidden = format!("<w:p>{}</w:p>", picture(r#"name="x" hidden="true""#));
    let image = [photo("png"), SECRET.as_bytes().to_vec()].concat();
    let out = cleared(
        "hidden picture",
        n,
        &docx_with(
            &hidden,
            "",
            &[("pic7", "image", "media/a.png")],
            &[("word/media/a.png", &image)],
        ),
    );
    assert!(!unzip(&out).iter().any(|(name, _)| name.contains("media")));

    refused(
        "a picture format that cannot be cleaned",
        n,
        &docx_with(
            &format!("<w:p>{}</w:p>", picture(r#"name="x""#)),
            "",
            &[("pic7", "image", "media/a.emf")],
            &[("word/media/a.emf", b"\x01\0\0\0 metafile")],
        ),
    );
}

// --------------------------------------------------------------------------- PowerPoint

#[test]
fn powerpoint_hidden_slides_and_shapes_are_gone() {
    let p = ItemKind::Shara2e7;
    for show in [r#"show="0""#, r#"show="false""#, "show='false'"] {
        let out = cleared(
            show,
            p,
            &pptx(&[slide(SECRET, show, ""), slide("Visible", "", "")]),
        );
        assert!(part(&out, "ppt/slides/slide1.xml").contains("<a:t>Visible</a:t>"));
        let slides = unzip(&out)
            .iter()
            .filter(|(name, _)| name.starts_with("ppt/slides/slide"))
            .count();
        assert_eq!(slides, 1);
    }
    for hidden in [r#"hidden="1""#, r#"hidden="true""#] {
        cleared(
            hidden,
            p,
            &pptx(&[slide("Visible", "", ""), slide(SECRET, "", hidden)]),
        );
    }
    let group = format!(
        r#"<p:sld {P}><p:cSld><p:spTree><p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/><p:grpSp><p:nvGrpSpPr><p:cNvPr id="2" name="g" hidden="1"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/><p:sp><p:nvSpPr><p:cNvPr id="3" name="t"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr><p:spPr/><p:txBody><a:bodyPr/><a:p><a:r><a:t>{SECRET}</a:t></a:r></a:p></p:txBody></p:sp></p:grpSp></p:spTree></p:cSld></p:sld>"#
    );
    cleared("hidden group", p, &pptx(&[group]));
    cleared(
        "shape description",
        p,
        &pptx(&[slide("Visible", "", &format!(r#"descr="{SECRET}""#))]),
    );
}

// --------------------------------------------------------------------------- Maktab JSON

fn json_cleared(what: &str, kind: ItemKind, value: &Value) -> Value {
    serde_json::from_slice(&cleared(what, kind, value.to_string().as_bytes())).unwrap()
}

#[test]
fn json_hidden_lines_lose_their_cells() {
    for (specs, size, at) in [
        ("column_specs", "width", "B1"),
        ("row_specs", "height", "A2"),
    ] {
        for hidden in [
            json!({"index": 1, "hidden": true}),
            json!({"index": 1, "hidden": 1}),
            json!({"index": 1, "hidden": "true"}),
            json!({"index": 1, size: 0}),
        ] {
            let book = json!({"sheets": [{
                "id": "s", "name": "n",
                "cells": [
                    {"ref": "A1", "value": "Visible"},
                    {"ref": at, "value": SECRET},
                    {"value": SECRET},
                ],
                specs: [{"index": 0, size: 9}, hidden],
            }]});
            let out = json_cleared(specs, ItemKind::Jadawel, &book);
            let sheet = &out["sheets"][0];
            assert_eq!(sheet["cells"], json!([{"ref": "A1", "value": "Visible"}]));
            assert_eq!(sheet[specs], json!([{"index": 0, size: 9}]));
        }
    }
    let book = json!({"sheets": [
        {"id": "a", "name": "Public", "cells": [{"ref": "A1", "value": 3, "formula": format!("={SECRET}!A1")}]},
        {"id": "b", "name": SECRET, "state": "hidden", "cells": []},
    ]});
    let out = json_cleared("formula", ItemKind::Jadawel, &book);
    assert_eq!(
        out["sheets"][0]["cells"],
        json!([{"ref": "A1", "value": 3}])
    );
}

#[test]
fn json_paragraph_text_is_said_again_from_its_runs() {
    let document = json!({"paragraphs": [
        {"text": format!("Keep {SECRET}this"), "runs": [
            {"text": "Keep ", "bold": true},
            {"text": SECRET, "change": "delete"},
            {"text": "this", "change": "insert"},
        ]},
        {"text": SECRET, "change": "deleted"},
        {"text": "Plain"},
    ]});
    let out = json_cleared("runs", ItemKind::Nosos, &document);
    assert_eq!(
        out["paragraphs"],
        json!([
            {"text": "Keep this", "runs": [{"text": "Keep ", "bold": true}, {"text": "this"}]},
            {"text": "Plain"},
        ])
    );
}

#[test]
fn json_styles_and_themes_keep_only_settings() {
    let document = json!({
        "styles": {
            "author": SECRET, "size": 11,
            "heading1": {"bold": true, "author": SECRET},
            "clause": {"color": "#112233"},
            "SECRET9": {"bold": true},
        },
        "paragraphs": [{"text": "a", "style": "clause"}],
    });
    let out = json_cleared("styles", ItemKind::Nosos, &document);
    assert_eq!(
        out["styles"],
        json!({"size": 11, "heading1": {"bold": true}, "clause": {"color": "#112233"}})
    );
    let deck =
        json!({"theme": {"name": SECRET, "author": SECRET, "primary": "#2E6BC6"}, "slides": []});
    let out = json_cleared("theme", ItemKind::Shara2e7, &deck);
    assert_eq!(out["theme"], json!({"primary": "#2E6BC6"}));
}

// --------------------------------------------------------------------------- Diagrams

#[test]
fn diagrams_lose_hidden_layers_people_and_custom_data() {
    let diagram = format!(
        r##"<mxfile host="{SECRET}" modified="2026-01-01" agent="{SECRET}"><diagram name="المراجعة"><mxGraphModel pageWidth="900"><root><mxCell id="0"/><mxCell id="1" parent="0"/><mxCell id="2" parent="0" value="{SECRET}" visible="0"/><mxCell id="3" parent="2" value="{SECRET}" vertex="1"/><mxCell id="4" parent="1" vertex="1" value="&lt;b onclick=&quot;{SECRET}&quot;&gt;Visible&lt;/b&gt;&lt;!-- {SECRET} --&gt;" style="rounded=1;fillColor=#CDEFE5;link=https://{SECRET};fontSize=19"><mxGeometry x="1" y="2" width="3" height="4" as="geometry"/></mxCell><object id="5" label="Labelled" owner="{SECRET}"><mxCell parent="1" vertex="1"/></object><mxCell id="6" parent="1" edge="1" source="4" target="3"/></root></mxGraphModel></diagram></mxfile>"##
    );
    let out = cleared("diagram", ItemKind::Rosoom, diagram.as_bytes());
    let text = String::from_utf8(out).unwrap();
    for kept in [
        "المراجعة",
        "&lt;b&gt;Visible&lt;/b&gt;",
        "rounded=1;fillColor=#CDEFE5;fontSize=19;",
        r#"<mxGeometry x="1" y="2" width="3" height="4" as="geometry"/>"#,
        r#"value="Labelled""#,
        r#"source="4""#,
    ] {
        assert!(text.contains(kept), "{kept} missing in {text}");
    }
    for label in [
        "&lt;script&gt;x&lt;/script&gt;",
        "&lt;span style=&quot;display:none&quot;&gt;x&lt;/span&gt;",
        "&lt;img src=x&gt;",
    ] {
        let bad = format!(
            r#"<mxfile><diagram><mxGraphModel><root><mxCell id="1" value="{label}"/></root></mxGraphModel></diagram></mxfile>"#
        );
        refused(label, ItemKind::Rosoom, bad.as_bytes());
    }
}

// --------------------------------------------------------------------------- Controls

#[test]
fn normal_content_and_formatting_survive() {
    // Word: text in two directions, a style, a table, a list and section settings.
    let body = r#"<w:p w:rsidR="00AA"><w:pPr><w:pStyle w:val="Heading1"/><w:bidi/><w:jc w:val="center"/></w:pPr><w:r><w:rPr><w:rFonts w:ascii="Alexandria" w:cs="Alexandria"/><w:b/><w:color w:val="2E6BC6"/><w:sz w:val="32"/><w:rtl/></w:rPr><w:t xml:space="preserve">البند الأول </w:t></w:r></w:p><w:tbl><w:tblPr><w:tblStyle w:val="Grid"/><w:bidiVisual/></w:tblPr><w:tblGrid><w:gridCol w:w="4000"/></w:tblGrid><w:tr><w:tc><w:tcPr><w:shd w:val="clear" w:fill="EEEEEE"/></w:tcPr><w:p><w:r><w:t>5 &lt; 7 &amp; "cell"</w:t></w:r></w:p></w:tc></w:tr></w:tbl><w:sectPr><w:headerReference w:type="default" r:id="h1"/><w:pgSz w:w="11906" w:h="16838"/></w:sectPr>"#;
    let styles = r#"<w:style w:type="paragraph" w:styleId="Heading1"><w:name w:val="heading 1"/><w:rPr><w:b/></w:rPr></w:style>"#;
    // A letterhead: its header keeps its text and its link.
    let header = format!(
        r#"<w:hdr {W}><w:p><w:r><w:t>Letterhead Co</w:t></w:r><w:hyperlink r:id="site"><w:r><w:t>https://example.org/</w:t></w:r></w:hyperlink></w:p></w:hdr>"#
    );
    let header_links = files::rels(&[("site", "hyperlink", "https://example.org/")]);
    let out = clean(
        ItemKind::Nosos,
        &docx_with(
            body,
            styles,
            &[("h1", "header", "header1.xml")],
            &[
                ("word/header1.xml", header.as_bytes()),
                ("word/_rels/header1.xml.rels", header_links.as_bytes()),
            ],
        ),
    );
    let top = part(&out, "word/header1.xml");
    assert!(
        top.contains("Letterhead Co") && top.contains("<w:hyperlink r:id="),
        "{top}"
    );
    assert!(part(&out, "word/_rels/header1.xml.rels").contains("https://example.org/"));
    let text = part(&out, "word/document.xml");
    assert!(
        text.contains(r#"<w:headerReference w:type="default" r:id="#),
        "{text}"
    );
    for kept in [
        r#"<w:pStyle w:val="Heading1"/><w:bidi/><w:jc w:val="center"/>"#,
        r#"<w:b/><w:color w:val="2E6BC6"/><w:sz w:val="32"/><w:rtl/>"#,
        r#"<w:t xml:space="preserve">البند الأول </w:t>"#,
        r#"<w:shd w:val="clear" w:fill="EEEEEE"/>"#,
        r#"5 &lt; 7 &amp; "cell""#,
        r#"<w:pgSz w:w="11906" w:h="16838"/>"#,
    ] {
        assert!(text.contains(kept), "{kept} missing in {text}");
    }
    assert!(part(&out, "word/styles.xml").contains(r#"<w:name w:val="heading 1"/>"#));
    assert!(part(&out, "_rels/.rels").contains("word/document.xml"));
    assert!(part(&out, "[Content_Types].xml").contains("/word/styles.xml"));

    // Excel: shared and rich text, number formats, widths, merged cells and shared formulas.
    let styles = r##"<numFmts><numFmt numFmtId="164" formatCode="#,##0 &quot;SAR&quot;"/></numFmts><fonts><font><b/><sz val="12"/><name val="Alexandria"/></font></fonts><cellXfs><xf numFmtId="0"/><xf numFmtId="164" fontId="0" applyNumberFormat="1"/></cellXfs>"##;
    let sheet = r#"<sheetViews><sheetView rightToLeft="1" workbookViewId="0"/></sheetViews><cols><col min="1" max="2" width="18"/></cols><sheetData><row r="1" ht="24"><c r="A1" t="s"><v>1</v></c></row><row r="2"><c r="B2" s="1"><f t="shared" ref="B2:B3" si="0">A2*2</f><v>250000</v></c></row><row r="3"><c r="B3" s="1"><f t="shared" si="0"/><v>6</v></c></row></sheetData><mergeCells><mergeCell ref="A1:B1"/></mergeCells>"#;
    let out = clean(
        ItemKind::Jadawel,
        &xlsx(ONE_SHEET, &[sheet], &["unused", "الميزانية"], styles),
    );
    let text = part(&out, "xl/worksheets/sheet1.xml");
    for kept in [
        r#"rightToLeft="1""#,
        r#"width="18""#,
        r#"ht="24""#,
        r#"<f t="shared" ref="B2:B3" si="0">A2*2</f>"#,
        r#"<f t="shared" si="0"></f><v>6</v>"#,
        r#"<mergeCell ref="A1:B1"/>"#,
    ] {
        assert!(text.contains(kept), "{kept} missing in {text}");
    }
    assert!(part(&out, "xl/styles.xml").contains(r##"formatCode="#,##0 &quot;SAR&quot;""##));
    let strings = part(&out, "xl/sharedStrings.xml");
    assert!(strings.contains("الميزانية") && !strings.contains("unused"));

    // PowerPoint: text, size and placeholders.
    let out = clean(ItemKind::Shara2e7, &pptx(&[slide("الرؤية", "", "")]));
    let text = part(&out, "ppt/slides/slide1.xml");
    assert!(text.contains(r#"<a:rPr lang="en-US" sz="3200" b="1"/><a:t>الرؤية</a:t>"#));
    assert!(text.contains(r#"<p:ph type="title"/>"#));
    assert!(part(&out, "ppt/presentation.xml").contains(r#"cx="12192000""#));

    // A cleaned file cleans to itself.
    assert_eq!(clean(ItemKind::Shara2e7, &out), out);
}

#[test]
fn anything_unknown_is_refused() {
    let n = ItemKind::Nosos;
    let deep = format!("{}{}", "<w:sdt>".repeat(400), "</w:sdt>".repeat(400));
    for (what, raw) in [
        ("unknown element", docx("<w:unheardOf/>", "")),
        ("unknown attribute", docx(r#"<w:p w:unheardOf="1"/>"#, "")),
        ("unknown vocabulary", docx(r#"<x:y xmlns:x="urn:x"/>"#, "")),
        ("stray text", docx("<w:p>text</w:p>", "")),
        ("undeclared prefix", docx("<q:p/>", "")),
        ("damaged XML", docx("<w:p>", "")),
        ("deep nesting", docx(&deep, "")),
        (
            "odd boolean",
            docx(
                r#"<w:p><w:r><w:rPr><w:vanish w:val="maybe"/></w:rPr><w:t>x</w:t></w:r></w:p>"#,
                "",
            ),
        ),
        (
            "unknown relationship",
            docx_with("<w:p/>", "", &[("z", "unheardOf", "z.xml")], &[]),
        ),
        (
            "document type",
            zip(&[(
                "word/document.xml",
                format!(r#"<!DOCTYPE d [<!ENTITY e "x">]><w:document {W}/>"#).as_bytes(),
            )]),
        ),
        ("empty package", zip(&[("word/other.xml", b"<a/>")])),
    ] {
        refused(what, n, &raw);
    }
    let sheet = format!("<worksheet {X}/>");
    refused(
        "wrong package",
        ItemKind::Jadawel,
        &zip(&[("xl/workbook.xml", sheet.as_bytes())]),
    );
    refused("a PDF", ItemKind::Wathaeq, b"%PDF-1.7");
}
