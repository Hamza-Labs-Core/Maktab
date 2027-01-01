//! The server's reader of original DOCX files against the reader that the browser and the
//! Worker run. Node runs the real `live-files.mjs`, so no expectation is copied by hand.
//! Node 22 is needed; without it these tests fail, they are not skipped.
#![cfg(not(target_arch = "wasm32"))]

use maktab_collab::preservation::{
    inventory::SandboxBudgets,
    zip_sandbox::{build_zip_archive, read_zip_entries},
};
use maktab_protocol::collab::Digest;
use maktab_server::drive::native_review::{
    inspect_docx, verify_docx, NativeReviewError, MAX_BYTES, MAX_NODES,
};
use serde_json::{json, Value};
use std::{path::Path, process::Command};

const W: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
const TYPES: &str = r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="XML" ContentType="application/xml"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/></Types>"#;
const ROOT: &str = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="r1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="/word/document.xml"/></Relationships>"#;

/// Everything that the browser's reader says about these files, in their order.
fn browser(files: &[Vec<u8>]) -> Vec<Value> {
    let dir = tempfile::tempdir().unwrap();
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/support/native_review.mjs");
    let mut node = Command::new("node");
    node.arg(script);
    for (i, bytes) in files.iter().enumerate() {
        let path = dir.path().join(format!("{i}.docx"));
        std::fs::write(&path, bytes).unwrap();
        node.arg(path);
    }
    let output = node.output().expect("these tests need Node 22");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let found: Vec<Value> = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(found.len(), files.len());
    found
}

fn digest(hex: &Value) -> Digest {
    let hex = hex.as_str().unwrap();
    assert_eq!(hex.len(), 64);
    let mut out = [0; 32];
    for (i, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).unwrap();
    }
    Digest(out)
}

fn document(body: &str) -> String {
    format!(r#"<w:document xmlns:w="{W}"><w:body>{body}</w:body></w:document>"#)
}

fn package(document: &str, more: &[(&str, &str)]) -> Vec<u8> {
    let mut parts = vec![
        ("word/document.xml", document.as_bytes()),
        ("_rels/.rels", ROOT.as_bytes()),
        ("[Content_Types].xml", TYPES.as_bytes()),
    ];
    parts.extend(more.iter().map(|(name, text)| (*name, text.as_bytes())));
    build_zip_archive(&parts).unwrap()
}

fn word(body: &str) -> Vec<u8> {
    package(&document(body), &[])
}

fn links(body: &str) -> String {
    format!(
        r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{body}</Relationships>"#
    )
}

/// The document after both readers gave the same bytes and digests.
fn agree(name: &str, bytes: &[u8], browser: &Value) -> Value {
    let expected = browser["document"]
        .as_str()
        .unwrap_or_else(|| panic!("{name}: the browser refused it: {browser}"));
    let review = inspect_docx(bytes).unwrap_or_else(|error| panic!("{name}: {error}"));
    assert_eq!(
        std::str::from_utf8(&review.document).unwrap(),
        expected,
        "{name}"
    );
    let (source, manifest) = (digest(&browser["source"]), digest(&browser["manifest"]));
    assert!(review.source == source, "{name}: source digest");
    assert!(review.manifest == manifest, "{name}: manifest digest");
    verify_docx(bytes, source, manifest).unwrap();
    serde_json::from_str(expected).unwrap()
}

#[test]
fn real_english_and_arabic_files_read_as_in_the_browser() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    // How many there are was counted with lxml, as in workers/cloud-server/tests/files.test.ts.
    let samples = [
        ("tests/web/fixtures/desktop/Loom Yard.docx", [10, 2, 13]),
        ("tests/web/fixtures/desktop/دار الخزف.docx", [10, 2, 17]),
        ("bench/office/results/arabic-26.8.3/audit.docx", [11, 1, 4]),
    ];
    let files: Vec<_> = samples
        .iter()
        .map(|(path, _)| std::fs::read(root.join(path)).unwrap())
        .collect();
    let found = browser(&files);
    let mut documents = Vec::new();
    for (((path, counts), bytes), browser) in samples.iter().zip(&files).zip(&found) {
        let doc = agree(path, bytes, browser);
        for (kind, count) in ["paragraph", "table", "cell"].iter().zip(counts) {
            let nodes = doc["nodes"].as_array().unwrap();
            assert_eq!(
                nodes.iter().filter(|n| n["kind"] == *kind).count(),
                *count,
                "{path}: {kind}"
            );
        }
        documents.push(doc);
    }
    let heading = &documents[1]["nodes"][1];
    assert_eq!(heading["text"], "مبيعات الربع الثالث 2027");
    assert_eq!(heading["attrs"], json!({"dir":"rtl","style":"Heading1"}));
    assert_eq!(heading["runs"][0]["marks"], json!({"bold":"true"}));
}

#[test]
fn formatting_revisions_tables_and_part_order_read_as_in_the_browser() {
    let text = word(
        r#"<w:p><w:pPr><w:pStyle w:val="Title"/><w:bidi/><w:jc w:val="both"/><w:numPr><w:ilvl w:val="3"/><w:numId w:val="7"/></w:numPr></w:pPr>
          <w:r><w:rPr><w:b/><w:i w:val="0"/><w:u w:val="single"/></w:rPr><w:t>عنوان</w:t></w:r><w:r><w:rPr><w:b w:val="1"/><w:u w:val="double"/></w:rPr><w:t xml:space="preserve"> two </w:t></w:r><w:r><w:rPr><w:u w:val="none"/></w:rPr><w:t>plain</w:t></w:r></w:p>
        <w:p><w:pPr><w:bidi w:val="off"/><w:jc w:val="right"/><w:numPr><w:ilvl w:val="12"/></w:numPr></w:pPr><w:r><w:t>&lt;&quot;\&amp;&#9;&#xD;&#8232;&#x1F600;</w:t><w:tab/><w:br/><w:noBreakHyphen/><w:cr/><w:t><![CDATA[<raw>&amp;]]><!-- SECRET --> end</w:t></w:r></w:p>
        <w:p><w:pPr><w:jc w:val="start"/><w:numPr><w:numId w:val="0"/></w:numPr></w:pPr></w:p>"#,
    );
    let revisions = package(
        &document(
            r#"<w:p><w:r><w:t>kept</w:t></w:r><w:del w:id="1"><w:r><w:delText>SECRET</w:delText><w:t>SECRET</w:t></w:r></w:del><w:ins w:id="2"><w:r><w:t> new</w:t></w:r><w:del w:id="3"><w:r><w:t>SECRET</w:t></w:r></w:del></w:ins>
              <w:moveFrom w:id="4"><w:r><w:t>SECRET</w:t></w:r></w:moveFrom><w:moveTo w:id="5"><w:r><w:rPr><w:rPrChange w:id="6"><w:rPr><w:b/></w:rPr></w:rPrChange></w:rPr><w:t> moved</w:t></w:r></w:moveTo><w:r><w:instrText>SECRET</w:instrText></w:r><w:hyperlink><w:r><w:t> link</w:t></w:r></w:hyperlink></w:p>
            <w:sdt><w:sdtPr><w:alias w:val="SECRET"/></w:sdtPr><w:sdtContent><w:p><w:r><w:t>control</w:t></w:r></w:p></w:sdtContent></w:sdt><w:del><w:p><w:r><w:t>SECRET</w:t></w:r></w:p></w:del>"#,
        ),
        &[
            ("word/comments.xml", "<c>SECRET</c>"),
            ("docProps/core.xml", "<c>SECRET</c>"),
            ("word/a b.xml", "<a/>"),
            (
                "word/_rels/document.xml.rels",
                links(
                    r##"<Relationship Id="a" Type="x/comments" Target="comments.xml"/><Relationship Id="b" Type="x/hyperlink" Target="http://127.0.0.1:9/never" TargetMode="External"/><Relationship Id="c" Type="x/custom" Target="../word/./a%20b.xml#part"/>"##,
                )
                .as_str(),
            ),
        ],
    );
    let tables = word(
        r#"<w:tbl><w:tblPr/><w:tr><w:tc><w:tcPr><w:gridSpan w:val="2"/></w:tcPr><w:p><w:pPr><w:bidi/></w:pPr><w:r><w:rPr><w:b/></w:rPr><w:t>أ</w:t></w:r></w:p><w:p><w:r><w:rPr><w:b/></w:rPr><w:t>ب</w:t></w:r></w:p></w:tc><w:sdt><w:sdtContent><w:tc><w:p/></w:tc></w:sdtContent></w:sdt></w:tr>
          <w:tr><w:trPr><w:ins w:id="1"/></w:trPr><w:tc><w:p><w:del w:id="2"><w:r><w:t>SECRET</w:t></w:r></w:del></w:p></w:tc><w:tc><w:tcPr><w:gridSpan w:val="0"/></w:tcPr>
            <w:tbl><w:tr><w:tc><w:p><w:r><w:t>1</w:t></w:r></w:p><w:p><w:r><w:t>2</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:i/><w:t>3</w:t></w:r></w:p></w:tc></w:tr><w:tr><w:tc><w:p><w:r><w:t>4</w:t></w:r></w:p></w:tc></w:tr></w:tbl><w:p><w:r><w:t>5</w:t></w:r></w:p></w:tc><w:tc><w:p/></w:tc></w:tr></w:tbl><w:tbl/>"#,
    );
    // A byte order mark and Word's line break after the declaration, and names that sort
    // differently as UTF-8 and as UTF-16.
    let order = package(
        &format!(
            "\u{feff}<?xml version=\"1.0\" encoding=\"UTF-8\"?>\r\n{}",
            document("\r\n<w:p/>")
        ),
        &[
            ("word/\u{ff5e}.xml", "<a/>"),
            ("word/\u{1f600}.xml", "<a/>"),
            ("word/Z.xml", "<a/>"),
            ("word/empty/", ""),
        ],
    );
    let files = [text, revisions, tables, order];
    let found = browser(&files);
    let [text, revisions, tables, _]: [Value; 4] = ["text", "revisions", "tables", "order"]
        .into_iter()
        .zip(&files)
        .zip(&found)
        .map(|((name, bytes), browser)| agree(name, bytes, browser))
        .collect::<Vec<_>>()
        .try_into()
        .unwrap();

    for doc in [&text, &revisions, &tables] {
        assert!(!doc.to_string().contains("SECRET"));
    }
    assert_eq!(
        text["nodes"][0],
        json!({"ref":"0","kind":"paragraph","attrs":{"dir":"rtl","align":"justify","style":"Title","list":"3"},
            "text":"عنوان two plain","runs":[{"text":"عنوان two ","marks":{"bold":"true","underline":"true"}},{"text":"plain","marks":{}}]})
    );
    assert_eq!(
        text["nodes"][1]["text"],
        "<\"\\&\t\r\u{2028}\u{1f600}\t\n\u{2011}\n<raw>&amp; end"
    );
    assert_eq!(text["nodes"][1]["attrs"], json!({"align":"end","list":"0"}));
    assert_eq!(text["nodes"][2]["attrs"], json!({}));
    assert_eq!(revisions["nodes"][0]["text"], "kept new moved link");
    assert_eq!(revisions["nodes"][1]["text"], "control");
    assert_eq!(revisions["nodes"].as_array().unwrap().len(), 2);
    let cells: Vec<_> = tables["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| (n["ref"].as_str().unwrap(), n["text"].as_str()))
        .collect();
    assert_eq!(
        cells,
        [
            ("0", None),
            ("0.0.0", Some("أ\nب")),
            ("0.0.2", Some("")),
            ("0.1.0", Some("")),
            ("0.1.1", Some("1\n2\t3\n4\n5")),
            ("0.1.2", Some("")),
            ("1", None)
        ]
    );
    let order = inspect_docx(&files[3]).unwrap();
    assert_eq!(
        order.parts,
        [
            "[Content_Types].xml",
            "_rels/.rels",
            "word/Z.xml",
            "word/document.xml",
            "word/empty/",
            "word/\u{1f600}.xml",
            "word/\u{ff5e}.xml"
        ]
    );
}

#[test]
fn damaged_and_ambiguous_files_are_refused() {
    use NativeReviewError::{Ambiguous, TooLarge, Unreadable};
    let p = document("<w:p/>");
    let rels = |body: &str| {
        package(
            &p,
            &[("word/_rels/document.xml.rels", links(body).as_str())],
        )
    };
    let with = |types: &str, root: &str| {
        build_zip_archive(&[
            ("[Content_Types].xml", types.as_bytes()),
            ("_rels/.rels", root.as_bytes()),
            ("word/document.xml", p.as_bytes()),
        ])
        .unwrap()
    };
    let mut encrypted = word("<w:p/>");
    let index: Vec<_> = encrypted
        .windows(4)
        .enumerate()
        .filter(|(_, bytes)| bytes == b"PK\x01\x02")
        .map(|(at, _)| at)
        .collect();
    assert_eq!(index.len(), 3);
    for at in index {
        encrypted[at + 8] |= 1;
    }
    let mut comment = word("<w:p/>");
    let end = comment.len();
    comment[end - 2] = 1;
    comment.push(b'x');
    let mut cut = word("<w:p/>");
    cut.truncate(end - 1);

    // The name, the file, the error here, and whether the browser's reader refuses it too.
    let cases = [
        (
            "text file",
            b"not a package, only some text".to_vec(),
            Unreadable,
            true,
        ),
        ("cut short", cut, Ambiguous, true),
        ("encrypted", encrypted, Unreadable, true),
        (
            "macro document",
            with(
                &TYPES.replace(
                    "openxmlformats-officedocument.wordprocessingml.document.main",
                    "ms-word.document.macroEnabled.main",
                ),
                ROOT,
            ),
            Unreadable,
            true,
        ),
        (
            "no main part",
            with(
                TYPES,
                &ROOT.replace("/word/document.xml", "/word/missing.xml"),
            ),
            Unreadable,
            true,
        ),
        (
            "part without a type",
            package(&p, &[("word/x.bin", "x")]),
            Unreadable,
            true,
        ),
        (
            "missing target",
            rels(r#"<Relationship Id="a" Type="x/y" Target="missing.xml"/>"#),
            Unreadable,
            true,
        ),
        (
            "target outside",
            rels(r#"<Relationship Id="a" Type="x/y" Target="../../word/document.xml"/>"#),
            Unreadable,
            true,
        ),
        (
            "bad escape",
            rels(r#"<Relationship Id="a" Type="x/y" Target="a%zz.xml"/>"#),
            Unreadable,
            true,
        ),
        (
            "same id twice",
            rels(&r#"<Relationship Id="a" Type="x/y" Target="document.xml"/>"#.repeat(2)),
            Unreadable,
            true,
        ),
        ("damaged XML", word("<w:p></w:r>"), Unreadable, true),
        (
            "no body",
            package(&format!(r#"<w:document xmlns:w="{W}"/>"#), &[]),
            Unreadable,
            true,
        ),
        // The Worker refuses this one later, when it makes the shared document.
        ("empty body", word(""), Unreadable, false),
        (
            "document type",
            package(
                &format!(r#"<!DOCTYPE w:document [<!ENTITY x "SECRET">]>{p}"#),
                &[],
            ),
            Unreadable,
            false,
        ),
        (
            "nested too deeply",
            word(&format!(
                "{}<w:p/>{}",
                "<w:sdt>".repeat(200),
                "</w:sdt>".repeat(200)
            )),
            Unreadable,
            false,
        ),
        (
            "carriage return in a word",
            word("<w:p><w:r><w:t>a\r\nb</w:t></w:r></w:p>"),
            Ambiguous,
            false,
        ),
        (
            "line break in a value",
            word("<w:p><w:pPr><w:pStyle w:val=\"a\nb\"/></w:pPr></w:p>"),
            Ambiguous,
            false,
        ),
        (
            "other prefix",
            package(
                &format!(
                    r#"<x:document xmlns:x="{W}"><x:body><x:p><x:pPr><x:jc x:val="center"/></x:pPr></x:p></x:body></x:document>"#
                ),
                &[],
            ),
            Ambiguous,
            false,
        ),
        (
            "look-alike element",
            word(r#"<p xmlns="urn:other"/><w:p/>"#),
            Ambiguous,
            false,
        ),
        (
            "fractional span",
            word(
                r#"<w:tbl><w:tr><w:tc><w:tcPr><w:gridSpan w:val="1.5"/></w:tcPr><w:p/></w:tc></w:tr></w:tbl>"#,
            ),
            Ambiguous,
            false,
        ),
        ("archive comment", comment, Ambiguous, false),
        (
            "relationships of no part",
            package(&p, &[("word/_rels/Document.xml.rels", links("").as_str())]),
            Ambiguous,
            false,
        ),
        (
            "declaration without real quotes",
            package(&format!("<?xml version=\"1.0\" encoding=“UTF-8”?>{p}"), &[]),
            Unreadable,
            false,
        ),
        (
            "too many paragraphs",
            word(&"<w:p/>".repeat(MAX_NODES + 1)),
            TooLarge,
            false,
        ),
        (
            "unpacks to too much",
            package(&p, &[("word/pad.xml", " ".repeat(MAX_BYTES).as_str())]),
            TooLarge,
            true,
        ),
    ];
    let files: Vec<_> = cases.iter().map(|case| case.1.clone()).collect();
    for ((name, bytes, error, both), browser) in cases.iter().zip(browser(&files)) {
        assert_eq!(inspect_docx(bytes).unwrap_err(), *error, "{name}");
        assert_eq!(browser["refused"].is_string(), *both, "{name}: {browser}");
    }
    assert_eq!(inspect_docx(&vec![0; MAX_BYTES + 1]).unwrap_err(), TooLarge);
}

#[test]
fn only_the_announced_file_passes_and_nothing_shows_its_words() {
    let bytes = word("<w:p><w:r><w:t>SECRET</w:t></w:r></w:p>");
    let review = inspect_docx(&bytes).unwrap();
    assert!(!format!("{review:?}").contains("SECRET"));
    let (source, manifest) = (review.source, review.manifest);
    verify_docx(&bytes, source, manifest).unwrap();

    let other = word("<w:p><w:r><w:t>OTHER</w:t></w:r></w:p>");
    for (bytes, source, manifest) in [
        (&other, source, manifest),
        (&bytes, source, Digest::ZERO),
        (&bytes, Digest::ZERO, manifest),
    ] {
        let error = verify_docx(bytes, source, manifest).unwrap_err();
        assert_eq!(error, NativeReviewError::Mismatch);
    }
    // A true digest of another file does not carry this file's manifest.
    let other_source = inspect_docx(&other).unwrap().source;
    assert_eq!(
        verify_docx(&other, other_source, manifest).unwrap_err(),
        NativeReviewError::Mismatch
    );
}

/// A document with its styles.
fn styled(body: &str, styles: &str) -> Vec<u8> {
    package(
        &document(body),
        &[
            (
                "word/styles.xml",
                format!(r#"<w:styles xmlns:w="{W}">{styles}</w:styles>"#).as_str(),
            ),
            (
                "word/_rels/document.xml.rels",
                links(r#"<Relationship Id="s" Type="x/styles" Target="%73tyles.xml"/>"#).as_str(),
            ),
        ],
    )
}

const STYLES: &str = r#"<w:style w:type="paragraph" w:styleId="Hidden"><w:rPr><w:vanish/></w:rPr></w:style>
  <w:style w:type="paragraph" w:styleId="Child"><w:basedOn w:val="Hidden"/></w:style>
  <w:style w:type="paragraph" w:styleId="Shown"><w:basedOn w:val="Hidden"/><w:rPr><w:vanish w:val="0"/></w:rPr></w:style>
  <w:style w:type="character" w:styleId="Back"><w:basedOn w:val="Word"/><w:rPr><w:specVanish w:val="0"/></w:rPr></w:style>
  <w:style w:type="character" w:styleId="Word"><w:rPr><w:specVanish w:val="true"/></w:rPr></w:style>
  <w:style w:type="table" w:styleId="Table"><w:tblStylePr w:type="firstRow"><w:rPr><w:vanish/></w:rPr></w:tblStylePr></w:style>
  <w:style w:type="table" w:styleId="Row"><w:trPr><w:hidden/></w:trPr></w:style>"#;

#[test]
fn hidden_text_and_deleted_rows_are_refused() {
    let mut cases: Vec<(String, Vec<u8>)> = Vec::new();
    // Left to right and right to left, and between, before and after what is shown.
    for (bidi, shown, secret) in [("", "shown", "SECRET"), ("<w:bidi/>", "ظاهر", "سر")] {
        let run = |look: &str| format!("<w:r><w:rPr>{look}</w:rPr><w:t>{secret}</w:t></w:r>");
        let p = |style: &str, runs: &str| format!("<w:p><w:pPr>{style}{bidi}</w:pPr>{runs}</w:p>");
        let style = |id: &str| format!(r#"<w:pStyle w:val="{id}"/>"#);
        let ok = p("", &format!("<w:r><w:t>{shown}</w:t></w:r>"));
        let cell = |content: &str| format!("<w:tc>{content}</w:tc>");
        let table = |look: &str, row: &str, cells: &str| {
            format!("<w:tbl><w:tblPr>{look}</w:tblPr><w:tr>{row}{cells}</w:tr></w:tbl>")
        };
        let deleted = r#"<w:trPr><w:del w:id="1"/></w:trPr>"#;
        let hidden = p("", &run("<w:vanish/>"));
        let mut add = |name: &str, body: String| {
            cases.push((format!("{name} {bidi}"), styled(&body, STYLES)));
        };
        add("first", format!("{hidden}{ok}"));
        add("middle", format!("{ok}{hidden}{ok}"));
        add("last", format!("{ok}{hidden}"));
        add("only", hidden.clone());
        add("spec", p("", &run("<w:specVanish/>")));
        add("twice", p("", &run(r#"<w:vanish w:val="0"/><w:vanish/>"#)));
        add(
            "inserted",
            p("", &format!("<w:ins>{}</w:ins>", run("<w:vanish/>"))),
        );
        add("paragraph style", p(&style("Hidden"), &run("")));
        add("inherited style", p(&style("Child"), &run("")));
        add(
            "character style",
            p("", &run(r#"<w:rStyle w:val="Word"/>"#)),
        );
        // The standard lets these two styles show the words again. Readers differ, so they
        // are refused; only the run itself is believed.
        add("cleared by a paragraph style", p(&style("Shown"), &run("")));
        add(
            "cleared by a character style",
            p("", &run(r#"<w:rStyle w:val="Back"/>"#)),
        );
        add("cell", table("", "", &cell(&hidden)));
        let merge = |look: &str, content: &str| cell(&format!("<w:tcPr>{look}</w:tcPr>{content}"));
        let start = merge(r#"<w:vMerge w:val="restart"/>"#, &ok);
        for covered in [
            "<w:vMerge/>",
            r#"<w:vMerge w:val="continue"/>"#,
            "<w:hMerge/>",
            r#"<w:hMerge w:val="continue"/>"#,
            r#"<w:cellMerge w:id="1" w:vMerge="cont"/>"#,
        ] {
            let inner = table("", "", &cell(&ok));
            let words = merge(covered, &ok);
            add(
                covered,
                format!("<w:tbl><w:tr>{start}</w:tr><w:tr>{words}</w:tr></w:tbl>"),
            );
            add(
                &format!("table in {covered}"),
                table("", "", &merge(covered, &format!("{inner}<w:p/>"))),
            );
            add(
                &format!("{covered} in a table"),
                table("", "", &cell(&format!("{}<w:p/>", table("", "", &words)))),
            );
        }
        add(
            "table style",
            table(r#"<w:tblStyle w:val="Table"/>"#, "", &cell(&ok)),
        );
        add(
            "row style",
            table(r#"<w:tblStyle w:val="Row"/>"#, "", &cell(&ok)),
        );
        add(
            "hidden row",
            table("", "<w:trPr><w:hidden/></w:trPr>", &cell(&ok)),
        );
        add("deleted row", table("", deleted, &cell(&ok)));
        add("deleted empty row", table("", deleted, &cell("<w:p/>")));
        add(
            "deleted nested row",
            table(
                "",
                "",
                &cell(&format!("{}<w:p/>", table("", deleted, &cell(&ok)))),
            ),
        );
        add(
            "deleted cell",
            table(
                "",
                "",
                &cell(&format!(r#"<w:tcPr><w:cellDel w:id="1"/></w:tcPr>{ok}"#)),
            ),
        );
        add(
            "alternative",
            p(
                "",
                &format!(
                    r#"<w:r><mc:AlternateContent xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006"><mc:Choice Requires="w"><w:rPr><w:vanish/></w:rPr></mc:Choice></mc:AlternateContent><w:t>{secret}</w:t></w:r>"#
                ),
            ),
        );
        let defaults = "<w:docDefaults><w:rPrDefault><w:rPr><w:vanish/></w:rPr></w:rPrDefault></w:docDefaults>";
        cases.push((format!("defaults {bidi}"), styled(&ok, defaults)));
        let default = r#"<w:style w:type="paragraph" w:default="1" w:styleId="N"><w:rPr><w:vanish/></w:rPr></w:style>"#;
        cases.push((format!("default style {bidi}"), styled(&ok, default)));
    }

    // The real files, changed at the start and at the end.
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/web/fixtures/desktop");
    for name in ["Loom Yard.docx", "دار الخزف.docx"] {
        let bytes = std::fs::read(root.join(name)).unwrap();
        let entries = read_zip_entries(&bytes, SandboxBudgets::default()).unwrap();
        let main = entries
            .iter()
            .find(|entry| entry.name == "word/document.xml")
            .unwrap();
        let text = std::str::from_utf8(&main.bytes).unwrap();
        let look = |words: usize| text[..words].rfind("<w:rPr>").unwrap() + "<w:rPr>".len();
        let row = |at: usize| at + "<w:tr>".len();
        for (change, at, added) in [
            (
                "first words",
                look(text.find("<w:t>").unwrap()),
                "<w:vanish/>",
            ),
            (
                "last words",
                look(text.rfind("<w:t>").unwrap()),
                "<w:vanish/>",
            ),
            (
                "first row",
                row(text.find("<w:tr>").unwrap()),
                r#"<w:trPr><w:del w:id="9"/></w:trPr>"#,
            ),
            (
                "last row",
                row(text.rfind("<w:tr>").unwrap()),
                r#"<w:trPr><w:del w:id="9"/></w:trPr>"#,
            ),
        ] {
            let changed = format!("{}{added}{}", &text[..at], &text[at..]);
            let parts: Vec<_> = entries
                .iter()
                .map(|entry| {
                    let same = entry.name != main.name;
                    let bytes = if same {
                        &entry.bytes[..]
                    } else {
                        changed.as_bytes()
                    };
                    (entry.name.as_str(), bytes)
                })
                .collect();
            cases.push((
                format!("{name}: {change}"),
                build_zip_archive(&parts).unwrap(),
            ));
        }
    }

    // The browser's reader shows all of these, so there is no digest to agree on.
    let files: Vec<_> = cases.iter().map(|case| case.1.clone()).collect();
    for ((name, bytes), browser) in cases.iter().zip(browser(&files)) {
        assert!(browser["document"].is_string(), "{name}: {browser}");
        assert_eq!(
            inspect_docx(bytes).unwrap_err(),
            NativeReviewError::Unsupported,
            "{name}"
        );
    }
}

#[test]
fn hiding_that_changes_no_visible_word_is_accepted() {
    let body = r#"<w:p><w:pPr><w:rPr><w:vanish/></w:rPr></w:pPr><w:r><w:t>one</w:t></w:r><w:del><w:r><w:rPr><w:vanish/></w:rPr><w:t>SECRET</w:t></w:r></w:del><w:r><w:rPr><w:vanish/></w:rPr><w:instrText>SECRET</w:instrText></w:r></w:p>
      <w:p><w:pPr><w:pStyle w:val="Hidden"/></w:pPr><w:r><w:rPr><w:vanish w:val="off"/><w:webHidden/></w:rPr><w:t>two</w:t></w:r></w:p>
      <w:p><w:pPr><w:pStyle w:val="Child"/></w:pPr><w:r><w:rPr><w:vanish w:val="0"/></w:rPr><w:t>three</w:t></w:r><w:r><w:rPr><w:rStyle w:val="Word"/><w:vanish w:val="false"/><w:specVanish w:val="0"/></w:rPr><w:t>four</w:t></w:r></w:p>
      <w:p><w:pPr><w:pStyle w:val="Hidden"/></w:pPr></w:p>"#;
    // Cells that a merged cell covers, as Word writes them, also in a table in a cell.
    let merged = r#"<w:tbl><w:tr><w:tc><w:tcPr><w:vMerge w:val="restart"/></w:tcPr><w:p><w:r><w:t>أ</w:t></w:r></w:p></w:tc><w:tc><w:tcPr><w:hMerge w:val="restart"/></w:tcPr><w:p><w:r><w:t>b</w:t></w:r></w:p></w:tc><w:tc><w:tcPr><w:hMerge/></w:tcPr><w:p/></w:tc></w:tr>
      <w:tr><w:tc><w:tcPr><w:vMerge/></w:tcPr><w:p><w:pPr><w:bidi/></w:pPr><w:del><w:r><w:t>SECRET</w:t></w:r></w:del></w:p><w:p/></w:tc><w:tc><w:tbl><w:tr><w:tc><w:tcPr><w:vMerge w:val="restart"/></w:tcPr><w:p><w:r><w:t>c</w:t></w:r></w:p></w:tc></w:tr><w:tr><w:tc><w:tcPr><w:vMerge w:val="continue"/></w:tcPr><w:p/></w:tc></w:tr></w:tbl><w:p/></w:tc></w:tr></w:tbl>"#;
    let header = format!(
        r#"<w:hdr xmlns:w="{W}"><w:p><w:r><w:rPr><w:vanish/></w:rPr><w:t>SECRET</w:t></w:r></w:p></w:hdr>"#
    );
    // What is outside the body is in the file, but never in the shared document.
    let files = [
        styled(body, STYLES),
        word(merged),
        package(
            &document("<w:p/>"),
            &[("word/header1.xml", header.as_str())],
        ),
    ];
    for (bytes, browser) in files.iter().zip(browser(&files)) {
        let doc = agree("accepted", bytes, &browser);
        assert!(!doc.to_string().contains("SECRET"));
    }
}

#[test]
fn a_cell_with_very_many_runs_reads_as_in_the_browser() {
    let pair = "<w:r><w:rPr><w:b/></w:rPr><w:t>a</w:t></w:r><w:r><w:t>b</w:t></w:r>";
    let files = [word(&format!(
        "<w:tbl><w:tr><w:tc><w:p>{}</w:p></w:tc></w:tr></w:tbl>",
        pair.repeat(100_000)
    ))];
    let doc = agree("many runs", &files[0], &browser(&files)[0]);
    assert_eq!(doc["nodes"][1]["runs"].as_array().unwrap().len(), 200_000);
}

/// `workers/cloud-server/tests/files.test.ts` holds the same limits against the real model.
#[test]
fn places_and_style_names_stop_where_the_shared_document_does() {
    let wide = |span: &str| {
        word(&format!(
            r#"<w:tbl><w:tr><w:tc><w:tcPr><w:gridSpan w:val="{span}"/></w:tcPr><w:p/></w:tc><w:tc><w:p/></w:tc></w:tr></w:tbl>"#
        ))
    };
    let named = |name: String| {
        word(&format!(
            r#"<w:p><w:pPr><w:pStyle w:val="{name}"/></w:pPr></w:p>"#
        ))
    };
    let rows = |empty: usize| {
        word(&format!(
            "<w:tbl>{}<w:tr><w:tc><w:p/></w:tc></w:tr></w:tbl>",
            "<w:tr/>".repeat(empty)
        ))
    };
    let accepted = [
        wide("99999"),
        rows(99_999),
        named("س".repeat(1000)),
        named("\u{1f600}".repeat(500)),
    ];
    for (i, (bytes, browser)) in accepted.iter().zip(browser(&accepted)).enumerate() {
        agree(&format!("accepted {i}"), bytes, &browser);
    }
    for (i, bytes) in [
        wide("100000"),
        rows(100_000),
        named("س".repeat(1001)),
        named(format!("{}a", "\u{1f600}".repeat(500))),
    ]
    .iter()
    .enumerate()
    {
        assert_eq!(
            inspect_docx(bytes).unwrap_err(),
            NativeReviewError::TooLarge,
            "refused {i}"
        );
    }
    let empty_run = word(
        "<w:tbl><w:tr><w:tc><w:tbl/><w:p><w:r><w:rPr><w:b/></w:rPr><w:t>a</w:t></w:r></w:p></w:tc></w:tr></w:tbl>",
    );
    assert_eq!(
        inspect_docx(&empty_run).unwrap_err(),
        NativeReviewError::Unsupported
    );
}
