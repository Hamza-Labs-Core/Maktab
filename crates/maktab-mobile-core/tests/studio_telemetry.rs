//! The diagnostics of changes that are more than typing.
//!
//! Alone in this file: all the hosts of a process share the place that its records go to, so a
//! host of another test would take them.

mod support;

use maktab_mobile::session::{EditRequest, StudioReceipt};
use maktab_mobile::studio::{CellArea, FillWay, FormFieldInfo, FormInfo};
use maktab_mobile::text_window::EditTarget;
use maktab_mobile::{EngineKind, MobileError, MobileSession, StudioCommand};
use support::{settled, Host};

/// Do one change on the document as it is now.
fn change(session: &MobileSession, command: StudioCommand) -> StudioReceipt {
    let revision = session.info().revision;
    let receipt = session.apply_studio(command, revision).unwrap();
    assert!(receipt.changed);
    assert_eq!(receipt.revision, revision + 1);
    assert_eq!(receipt.revision, session.info().revision);
    assert!(receipt.history.can_undo && !receipt.history.can_redo);
    receipt
}

fn refused(session: &MobileSession, command: StudioCommand) -> MobileError {
    let revision = session.info().revision;
    let error = session.apply_studio(command, revision).unwrap_err();
    assert_eq!(session.info().revision, revision);
    error
}

/// Take `count` changes back.
fn undo(session: &MobileSession, count: usize) {
    for _ in 0..count {
        assert!(session.undo_edit().unwrap().changed);
    }
}

fn redo(session: &MobileSession, count: usize) {
    for _ in 0..count {
        assert!(session.redo_edit().unwrap().changed);
    }
}

fn put_text(session: &MobileSession, target: EditTarget, text: &str) {
    let block = session.edit_block(target).unwrap();
    let edit = EditRequest {
        target,
        base_revision: session.info().revision,
        start_utf16: 0,
        end_utf16: block.text.encode_utf16().count() as u32,
        text: text.into(),
        ime: true,
    };
    session.apply_edit(edit).unwrap();
}

const ROW: u32 = 200;

fn cell(row: u32, col: u32) -> EditTarget {
    EditTarget::Cell { sheet: 0, row, col }
}

fn area(first_row: u32, first_col: u32, last_row: u32, last_col: u32) -> CellArea {
    CellArea {
        sheet: 0,
        first_row,
        first_col,
        last_row,
        last_col,
    }
}

/// One page with a field of every kind that a form asks with.
fn form() -> Vec<u8> {
    let widget = |rest: &str| format!("<< /Type /Annot /Subtype /Widget {rest} >>");
    let content = "BT /Helv 14 Tf 20 750 Td (Request) Tj ET";
    let refs = "[6 0 R 7 0 R 8 0 R 9 0 R 10 0 R 11 0 R]";
    let objects = [
        format!(
            "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields {refs} \
             /DA (/Helv 0 Tf 0 g) /DR << /Font << /Helv 5 0 R >> >> >> >>"
        ),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Annots {refs} \
             /Resources << /Font << /Helv 5 0 R >> >> /Contents 4 0 R >>"
        ),
        format!(
            "<< /Length {} >>\nstream\n{content}\nendstream",
            content.len()
        ),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".into(),
        widget("/FT /Tx /T (name) /TU (Full name) /Ff 2 /Rect [20 700 220 720]"),
        widget(
            "/FT /Btn /T (agree) /Rect [20 640 34 654] /AS /Off \
             /AP << /N << /Ja 5 0 R /Off 5 0 R >> >>",
        ),
        widget(
            "/FT /Ch /Ff 131072 /T (city) /V (dxb) /Rect [20 610 220 630] \
             /Opt [[(dxb) (Dubai)] [(cai) (Cairo)]]",
        ),
        widget(
            "/FT /Ch /Ff 2097152 /T (days) /Rect [20 540 120 600] \
             /Opt [(Sunday) (Monday) (Tuesday)]",
        ),
        widget("/FT /Tx /Ff 1 /T (locked) /V (fixed) /Rect [240 700 380 720]"),
        widget("/FT /Tx /MaxLen 3 /T (code) /Rect [240 670 380 690]"),
    ];
    let mut file = b"%PDF-1.7\n%\xE2\xE3\xCF\xD3\n".to_vec();
    let mut table = format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1);
    for (at, object) in objects.iter().enumerate() {
        table += &format!("{:010} 00000 n \n", file.len());
        file.extend(format!("{} 0 obj\n{object}\nendobj\n", at + 1).bytes());
    }
    let start = file.len();
    let size = objects.len() + 1;
    let end = format!("trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{start}\n%%EOF\n");
    file.extend(table.bytes().chain(end.bytes()));
    file
}

fn field(form: &FormInfo, label: &str) -> (u32, FormFieldInfo) {
    let at = form.fields.iter().position(|field| field.label == label);
    let at = at.expect("the field");
    (at as u32, form.fields[at].clone())
}

fn answer(session: &MobileSession, label: &str, text: &str) -> StudioCommand {
    StudioCommand::FillText {
        field: field(&session.form_fields().unwrap(), label).0,
        text: text.into(),
    }
}

/// The names of commands are in the diagnostics, and nothing that was put into them.
#[test]
fn diagnostics_tell_what_was_done_and_never_with_what() {
    let host = Host::new(true);
    let diagram = host.sample(EngineKind::Rosoom, true);
    settled(&diagram);
    change(
        &diagram,
        StudioCommand::AddLayer {
            page: 0,
            name: "CANARY طبقة".into(),
        },
    );
    undo(&diagram, 1);
    redo(&diagram, 1);
    let pdf = host.open_staged(&host.stage(&form())).unwrap();
    settled(&pdf);
    change(&pdf, answer(&pdf, "Full name", "CANARY Sara"));
    refused(&pdf, answer(&pdf, "Full name", "CANARY سارة"));
    let sheet = host.sample(EngineKind::Jadawel, true);
    settled(&sheet);
    put_text(&sheet, cell(ROW, 1), "CANARY");
    change(
        &sheet,
        StudioCommand::FillCells {
            area: area(ROW, 1, ROW + 2, 1),
            way: FillWay::Down,
        },
    );
    let records = host.runtime.diagnostics();
    let text = records.join("\n");
    assert!(text.contains("\"n\":\"studio.edit\""), "{text}");
    for kind in ["add_layer", "undo", "redo", "fill_text", "fill_cells"] {
        assert!(text.contains(&format!("\"{kind}\"")), "{kind}: {text}");
    }
    assert!(text.contains("\"outcome\":\"saved\""));
    for mark in ["CANARY", "طبقة", "Sara", "سارة", "Full name", ".pdf"] {
        assert!(!text.contains(mark), "{mark}");
    }
    // Neither is any of it readable in the journals. An open document keeps its journal locked,
    // and Windows lets nobody read it then.
    for session in [diagram, pdf, sheet] {
        session.close();
    }
    let folder = host.folder.path().join("state").join("journals");
    let mut files = 0;
    for entry in std::fs::read_dir(folder).unwrap() {
        let raw = std::fs::read(entry.unwrap().path()).unwrap();
        assert!(!raw.windows(6).any(|window| window == b"CANARY"));
        files += 1;
    }
    assert!(files >= 3, "one for each document");
}
