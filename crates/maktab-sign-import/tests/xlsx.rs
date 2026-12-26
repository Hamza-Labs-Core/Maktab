use maktab_sign_import::{preview, Format};
use std::io::{Cursor, Write};
use zip::{write::SimpleFileOptions, ZipWriter};
fn package(cell: &str, state: &str, target: &str) -> Vec<u8> {
    let ns = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
    let rel = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let package = "http://schemas.openxmlformats.org/package/2006/relationships";
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    for (name,body) in [
("[Content_Types].xml",r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/></Types>"#.to_owned()),
("_rels/.rels",format!(r#"<Relationships xmlns="{package}"><Relationship Id="rId1" Type="{rel}/officeDocument" Target="xl/workbook.xml"/></Relationships>"#)),
("xl/workbook.xml",format!(r#"<workbook xmlns="{ns}" xmlns:r="{rel}"><sheets><sheet name="Data" state="{state}" sheetId="1" r:id="rId1"/></sheets></workbook>"#)),
("xl/_rels/workbook.xml.rels",format!(r#"<Relationships xmlns="{package}"><Relationship Id="rId1" Type="{rel}/worksheet" Target="{target}"/></Relationships>"#)),
("xl/worksheets/sheet1.xml",format!(r#"<worksheet xmlns="{ns}"><sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>email</t></is></c><c r="B1" t="inlineStr"><is><t>locale</t></is></c></row><row r="2"><c r="A2" t="inlineStr">{cell}</c><c r="B2" t="inlineStr"><is><t>ar</t></is></c></row></sheetData></worksheet>"#))]{
zip.start_file(name,SimpleFileOptions::default()).unwrap();
zip.write_all(body.as_bytes()).unwrap();
}
    zip.finish().unwrap().into_inner()
}
#[test]
fn preflight() {
    let text = "<is><t>a@example.org</t></is>";
    let sheet = "worksheets/sheet1.xml";
    let valid = package(text, "visible", sheet);
    assert!(preview(&valid, Format::Xlsx).is_ok());
    assert!(preview(&valid, Format::Csv).is_err());
    for cell in [
        r#"<f t="shared" si="1"/><v>1</v>"#,
        r#"<f t="array">1</f><v>1</v>"#,
        "<v>1</v>",
        "<f>1</f>",
    ] {
        assert!(preview(&package(cell, "visible", sheet), Format::Xlsx).is_err());
    }
    assert!(preview(&package(text, "hidden", sheet), Format::Xlsx).is_err());
    assert!(preview(
        &package(text, "visible", "https://invalid.example"),
        Format::Xlsx
    )
    .is_err());
    let mut ambiguous = valid;
    let end = ambiguous.len() - 22;
    ambiguous[end + 8] += 1;
    ambiguous[end + 10] += 1;
    assert!(preview(&ambiguous, Format::Xlsx).is_err());
}
