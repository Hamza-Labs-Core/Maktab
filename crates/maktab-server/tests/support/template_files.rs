//! Test fixture: small Word, Excel and PowerPoint packages, and a ZIP reader to look inside
//! a cleaned one.

#![allow(dead_code)]

pub const W: &str = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture""#;
pub const X: &str = r#"xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships""#;
pub const P: &str = r#"xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships""#;

pub fn crc32(data: &[u8]) -> u32 {
    let mut c: u32 = 0xFFFF_FFFF;
    for &b in data {
        c ^= u32::from(b);
        for _ in 0..8 {
            c = (c >> 1) ^ (0xEDB8_8320 & (c & 1).wrapping_neg());
        }
    }
    !c
}

pub fn zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut directory = Vec::new();
    for &(name, data) in entries {
        let offset = out.len() as u32;
        let size = (data.len() as u32).to_le_bytes();
        let mut common = Vec::new();
        common.extend_from_slice(&[20, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        common.extend_from_slice(&crc32(data).to_le_bytes());
        common.extend_from_slice(&size);
        common.extend_from_slice(&size);
        common.extend_from_slice(&(name.len() as u16).to_le_bytes());
        common.extend_from_slice(&[0, 0]);
        out.extend_from_slice(b"PK\x03\x04");
        out.extend_from_slice(&common);
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(data);
        directory.extend_from_slice(b"PK\x01\x02\x14\x00");
        directory.extend_from_slice(&common);
        directory.extend_from_slice(&[0; 10]);
        directory.extend_from_slice(&offset.to_le_bytes());
        directory.extend_from_slice(name.as_bytes());
    }
    let offset = out.len() as u32;
    let count = (entries.len() as u16).to_le_bytes();
    out.extend_from_slice(&directory);
    out.extend_from_slice(b"PK\x05\x06\0\0\0\0");
    out.extend_from_slice(&count);
    out.extend_from_slice(&count);
    out.extend_from_slice(&(directory.len() as u32).to_le_bytes());
    out.extend_from_slice(&offset.to_le_bytes());
    out.extend_from_slice(&[0, 0]);
    out
}

/// Names and bytes of a package written without compression.
pub fn unzip(raw: &[u8]) -> Vec<(String, Vec<u8>)> {
    let mut out = Vec::new();
    let mut at = 0;
    let number = |at: usize| u32::from_le_bytes(raw[at..at + 4].try_into().unwrap()) as usize;
    while raw[at..].starts_with(b"PK\x03\x04") {
        let size = number(at + 18);
        let name = usize::from(u16::from_le_bytes([raw[at + 26], raw[at + 27]]));
        let data = at + 30 + name;
        out.push((
            String::from_utf8(raw[at + 30..data].to_vec()).unwrap(),
            raw[data..data + size].to_vec(),
        ));
        at = data + size;
    }
    out
}

pub fn part(raw: &[u8], name: &str) -> String {
    let parts = unzip(raw);
    let found = parts.iter().find(|(n, _)| n == name);
    let names: Vec<_> = parts.iter().map(|(n, _)| n).collect();
    String::from_utf8(
        found
            .unwrap_or_else(|| panic!("no {name} in {names:?}"))
            .1
            .clone(),
    )
    .unwrap()
}

/// A relationships part. Each entry is ID, type, target, and whether it is external.
pub fn rels(entries: &[(&str, &str, &str)]) -> String {
    let body: String = entries
        .iter()
        .map(|(id, kind, target)| {
            let mode = if target.contains("://") {
                r#" TargetMode="External""#
            } else {
                ""
            };
            format!(
                r#"<Relationship Id="{id}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/{kind}" Target="{target}"{mode}/>"#
            )
        })
        .collect();
    format!(
        r#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{body}</Relationships>"#
    )
}

/// A Word file with this body and these styles, and any further parts.
pub fn docx_with(
    body: &str,
    styles: &str,
    links: &[(&str, &str, &str)],
    more: &[(&str, &[u8])],
) -> Vec<u8> {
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

pub fn docx(body: &str, styles: &str) -> Vec<u8> {
    docx_with(body, styles, &[], &[])
}

/// An Excel file. `workbook` is everything inside `<workbook>`; each sheet is everything
/// inside `<worksheet>` and is `rId1`, `rId2` and so on.
pub fn xlsx(workbook: &str, sheets: &[&str], strings: &[&str], styles: &str) -> Vec<u8> {
    let workbook = format!("<workbook {X}>{workbook}</workbook>");
    let strings: String = strings
        .iter()
        .map(|s| format!("<si><t>{s}</t></si>"))
        .collect();
    let strings = format!("<sst {X}>{strings}</sst>");
    let styles = format!("<styleSheet {X}>{styles}</styleSheet>");
    let sheets: Vec<(String, String, String)> = sheets
        .iter()
        .enumerate()
        .map(|(at, body)| {
            (
                format!("rId{}", at + 1),
                format!("worksheets/sheet{}.xml", at + 1),
                format!("<worksheet {X}>{body}</worksheet>"),
            )
        })
        .collect();
    let mut links: Vec<(&str, &str, &str)> = vec![
        ("s1", "sharedStrings", "sharedStrings.xml"),
        ("s2", "styles", "styles.xml"),
    ];
    for (id, target, _) in &sheets {
        links.push((id, "worksheet", target));
    }
    let rels = rels(&links);
    let names: Vec<String> = sheets.iter().map(|(_, t, _)| format!("xl/{t}")).collect();
    let mut entries: Vec<(&str, &[u8])> = vec![
        ("xl/workbook.xml", workbook.as_bytes()),
        ("xl/_rels/workbook.xml.rels", rels.as_bytes()),
        ("xl/sharedStrings.xml", strings.as_bytes()),
        ("xl/styles.xml", styles.as_bytes()),
    ];
    for ((_, _, body), name) in sheets.iter().zip(&names) {
        entries.push((name, body.as_bytes()));
    }
    zip(&entries)
}

pub const ONE_SHEET: &str = r#"<sheets><sheet name="Public" sheetId="1" r:id="rId1"/></sheets>"#;

/// A PowerPoint file. Each slide is a complete `<p:sld>` element.
pub fn pptx(slides: &[String]) -> Vec<u8> {
    let list: String = (1..=slides.len())
        .map(|n| format!(r#"<p:sldId id="{}" r:id="rId{n}"/>"#, 255 + n))
        .collect();
    let presentation = format!(
        r#"<p:presentation {P}><p:sldIdLst>{list}</p:sldIdLst><p:sldSz cx="12192000" cy="6858000"/><p:notesSz cx="6858000" cy="9144000"/></p:presentation>"#
    );
    let names: Vec<(String, String)> = (1..=slides.len())
        .map(|n| (format!("rId{n}"), format!("slides/slide{n}.xml")))
        .collect();
    let links: Vec<(&str, &str, &str)> = names
        .iter()
        .map(|(id, target)| (id.as_str(), "slide", target.as_str()))
        .collect();
    let rels = rels(&links);
    let files: Vec<String> = names.iter().map(|(_, t)| format!("ppt/{t}")).collect();
    let mut entries: Vec<(&str, &[u8])> = vec![
        ("ppt/presentation.xml", presentation.as_bytes()),
        ("ppt/_rels/presentation.xml.rels", rels.as_bytes()),
    ];
    for (name, slide) in files.iter().zip(slides) {
        entries.push((name, slide.as_bytes()));
    }
    zip(&entries)
}

/// A slide with one text box. `attrs` go on `<p:sld>` and `props` on the shape.
pub fn slide(text: &str, attrs: &str, props: &str) -> String {
    format!(
        r#"<p:sld {P} {attrs}><p:cSld><p:spTree><p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/><p:sp><p:nvSpPr><p:cNvPr id="2" name="Title 1" {props}/><p:cNvSpPr/><p:nvPr><p:ph type="title"/></p:nvPr></p:nvSpPr><p:spPr/><p:txBody><a:bodyPr/><a:p><a:r><a:rPr lang="en-US" sz="3200" b="1"/><a:t>{text}</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld></p:sld>"#
    )
}
