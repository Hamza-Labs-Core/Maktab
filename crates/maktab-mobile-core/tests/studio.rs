//! Changes that are more than typing, on each of the five engines: done, taken back, done
//! again, saved into the file and still there after the app was ended.

mod support;

use maktab_mobile::ink::{InkFitter, InkSample, InkStroke};
use maktab_mobile::session::{EditRequest, StudioReceipt};
use maktab_mobile::studio::{
    ArrangeWay, CellArea, FieldIssue, FieldType, FillWay, FormFieldInfo, FormInfo, LayerInfo,
    ObjectKind, SlideObject, TextAlign, TextList, TextLook, TextStyle,
};
use maktab_mobile::text_window::EditTarget;
use maktab_mobile::{
    DocumentSource, EngineKind, MobileError, MobileRuntime, MobileSession, StudioCommand,
};
use maktab_protocol::collab::{decode_frame, encode_frame, FrameBody, OfferMetadata};
use maktab_protocol::{ActorId, DocumentId};
use shara2e7_core::{
    diagram::{Family, Node, SmartArt},
    edit::{DeckSession, ElementKind},
    write::write_pptx_bytes,
    Box2,
};
use std::sync::Arc;
use support::{config, draw, settled, Host};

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

/// The document as it is saved, opened as a file of its own.
fn saved(host: &Host, session: &MobileSession) -> Arc<MobileSession> {
    let copy = session.export_document().unwrap();
    let opened = host.open_staged(&copy.id).unwrap();
    settled(&opened);
    opened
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

/// The number of the paragraph with these words in it.
fn paragraph(session: &MobileSession, words: &str) -> u32 {
    let blocks = session.edit_blocks(0, 200).unwrap();
    let block = blocks.iter().find(|block| block.text.contains(words));
    match block.expect("the paragraph").target {
        EditTarget::Paragraph { block } => block,
        EditTarget::Cell { .. } => panic!("not a paragraph"),
    }
}

fn look(session: &MobileSession, words: &str) -> TextLook {
    let block = paragraph(session, words);
    session.text_look(block, 0, 0).unwrap()
}

const BODY: &str = "Weekend classes";
const HEADING: &str = "Booking highlights";
const ITEM: &str = "The new Saturday session";
const QUOTE: &str = "Trial a Sunday class";

#[test]
fn the_look_of_a_letter_is_changed_taken_back_and_saved() {
    let host = Host::new(true);
    let session = host.sample(EngineKind::Nosos, false);
    assert!(settled(&session).studio);
    let words = [BODY, HEADING, ITEM, QUOTE];
    let looks = |session: &MobileSession| words.map(|words| look(session, words));
    let before = looks(&session);
    assert!(!before[0].bold && before[0].heading == 0);
    assert_eq!(before[1].heading, 2);

    let [body, heading, item, quote] = words.map(|words| paragraph(&session, words));
    let mut count = 0;
    for style in [
        TextStyle::Bold,
        TextStyle::Italic,
        TextStyle::Underline,
        TextStyle::Strikethrough,
    ] {
        change(
            &session,
            StudioCommand::StyleText {
                block: body,
                start_utf16: 0,
                end_utf16: 0,
                style,
                on: true,
            },
        );
        count += 1;
    }
    for command in [
        StudioCommand::AlignText {
            block: body,
            align: TextAlign::Center,
        },
        StudioCommand::SetHeading {
            block: heading,
            level: 0,
        },
        StudioCommand::ListText {
            block: item,
            list: TextList::Numbered,
        },
        StudioCommand::DirectText {
            block: quote,
            rtl: true,
        },
    ] {
        change(&session, command);
        count += 1;
    }
    let after = looks(&session);
    let [body_look, heading_look, item_look, quote_look] = after;
    assert!(body_look.bold && body_look.italic);
    assert!(body_look.underline && body_look.strikethrough);
    assert_eq!(body_look.align, TextAlign::Center);
    assert_eq!(heading_look.heading, 0);
    assert_eq!(item_look.list, TextList::Numbered);
    assert!(quote_look.rtl);

    undo(&session, count);
    assert_eq!(looks(&session), before);
    assert!(!session.edit_history().unwrap().can_undo);
    assert_eq!(session.undo_edit().unwrap_err(), MobileError::Stale);
    redo(&session, count);
    assert_eq!(looks(&session), after);
    assert_eq!(session.redo_edit().unwrap_err(), MobileError::Stale);

    assert_eq!(looks(&saved(&host, &session)), after);
}

#[test]
fn a_part_of_a_paragraph_has_a_look_of_its_own() {
    let host = Host::new(true);
    let session = host.sample(EngineKind::Nosos, true);
    settled(&session);
    let target = EditTarget::Paragraph { block: 2 };
    put_text(&session, target, "سلام 😀 للجميع");
    let style = |start_utf16, end_utf16| StudioCommand::StyleText {
        block: 2,
        start_utf16,
        end_utf16,
        style: TextStyle::Bold,
        on: true,
    };
    // Between the two halves of the face.
    assert_eq!(refused(&session, style(0, 6)), MobileError::Unsupported);
    assert_eq!(refused(&session, style(4, 1)), MobileError::Unsupported);
    change(&session, style(0, 4));
    let bold = |start, end| session.text_look(2, start, end).unwrap().bold;
    assert!(bold(0, 4) && !bold(8, 14) && !bold(0, 0));
    assert!(session.text_look(2, 0, 0).unwrap().rtl);
    // The same again changes nothing, and is no step of undo.
    let same = session
        .apply_studio(style(0, 4), session.info().revision)
        .unwrap();
    assert!(!same.changed);
    undo(&session, 1);
    assert!(!bold(0, 4));
    // The typed text is one step too.
    undo(&session, 1);
    assert!(!session.edit_block(target).unwrap().text.contains("سلام 😀"));
    redo(&session, 2);
    assert!(bold(0, 4));
    assert_eq!(session.edit_block(target).unwrap().text, "سلام 😀 للجميع");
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

fn typed(session: &MobileSession, row: u32, col: u32) -> String {
    session.edit_block(cell(row, col)).unwrap().text
}

/// What a row of the sheet comes to.
fn values(host: &Host, session: &MobileSession, row: u32) -> Vec<String> {
    let table = session.export_as("csv".into()).unwrap();
    let table = String::from_utf8(host.staged(&table.id)).unwrap();
    let line = table.lines().nth(row as usize).unwrap_or_default();
    line.split(',').map(str::to_owned).collect()
}

#[test]
fn cells_are_filled_with_series_and_with_formulas_that_move_along() {
    let host = Host::new(true);
    let session = host.sample(EngineKind::Jadawel, true);
    assert!(settled(&session).studio);
    put_text(&session, cell(ROW, 1), "2");
    put_text(&session, cell(ROW + 1, 1), "4");
    put_text(&session, cell(ROW, 2), "=B201*10");

    let fill = |area, way| StudioCommand::FillCells { area, way };
    change(
        &session,
        fill(area(ROW, 1, ROW + 3, 1), FillWay::SeriesDown { seeds: 2 }),
    );
    assert_eq!(typed(&session, ROW + 2, 1), "6");
    assert_eq!(typed(&session, ROW + 3, 1), "8");
    change(&session, fill(area(ROW, 2, ROW + 3, 2), FillWay::Down));
    assert_eq!(typed(&session, ROW + 3, 2), "=B204*10");
    assert_eq!(values(&host, &session, ROW + 3)[1..3], ["8", "80"]);
    change(&session, fill(area(ROW + 1, 2, ROW + 1, 3), FillWay::Right));
    assert_eq!(typed(&session, ROW + 1, 3), "=C202*10");
    assert_eq!(values(&host, &session, ROW + 1)[1..4], ["4", "40", "400"]);

    // A formula that was filled in follows what is typed later.
    put_text(&session, cell(ROW + 1, 1), "5");
    assert_eq!(values(&host, &session, ROW + 1)[1..4], ["5", "50", "500"]);
    undo(&session, 1);
    assert_eq!(values(&host, &session, ROW + 1)[1..4], ["4", "40", "400"]);
    undo(&session, 3);
    assert_eq!(typed(&session, ROW + 2, 1), "");
    assert_eq!(typed(&session, ROW + 3, 2), "");
    redo(&session, 3);
    assert_eq!(typed(&session, ROW + 1, 3), "=C202*10");

    let copy = saved(&host, &session);
    assert_eq!(typed(&copy, ROW + 3, 1), "8");
    assert_eq!(typed(&copy, ROW + 3, 2), "=B204*10");

    // The same after the app was ended, where the formulas are read from the journal.
    session.close();
    drop(session);
    let host = host.restart();
    let session = host.sample(EngineKind::Jadawel, true);
    assert!(!settled(&session).partial);
    assert_eq!(typed(&session, ROW + 3, 1), "8");
    assert_eq!(values(&host, &session, ROW + 1)[1..4], ["4", "40", "400"]);
}

#[test]
fn areas_that_cannot_be_filled_are_refused() {
    let host = Host::new(true);
    let session = host.sample(EngineKind::Jadawel, false);
    settled(&session);
    let fill = |area, way| StudioCommand::FillCells { area, way };
    for (command, error) in [
        (
            fill(area(5, 1, 5, 1), FillWay::Down),
            MobileError::Unsupported,
        ),
        (
            fill(area(5, 1, 4, 1), FillWay::Down),
            MobileError::Unsupported,
        ),
        (
            fill(area(5, 1, 7, 1), FillWay::SeriesDown { seeds: 3 }),
            MobileError::Unsupported,
        ),
        (
            fill(area(5, 1, 7, 1), FillWay::SeriesDown { seeds: 0 }),
            MobileError::Unsupported,
        ),
        (
            fill(area(0, 0, 60_000, 0), FillWay::Down),
            MobileError::BudgetExceeded,
        ),
        (
            fill(area(1_048_570, 0, 1_048_580, 0), FillWay::Down),
            MobileError::Unsupported,
        ),
        (
            fill(
                CellArea {
                    sheet: 9,
                    ..area(1, 1, 2, 1)
                },
                FillWay::Down,
            ),
            MobileError::Stale,
        ),
        (StudioCommand::ClearForm, MobileError::Unsupported),
    ] {
        assert_eq!(refused(&session, command), error);
    }
    assert!(!session.edit_history().unwrap().can_undo);
}

/// The slide numbers that are written on the slides, in the order of the slides.
fn slide_marks(session: &MobileSession) -> Vec<String> {
    (0..session.info().surfaces.len() as u32)
        .map(|slide| {
            let objects = session.slide_objects(slide).unwrap();
            let mark = objects.iter().find(|object| object.text.contains(" / 06"));
            mark.map_or_else(String::new, |mark| mark.text[..2].to_owned())
        })
        .collect()
}

/// The first bar of the chart on this slide. A box with text is as high as its text.
fn bar(session: &MobileSession, slide: u32) -> SlideObject {
    let objects = session.slide_objects(slide).unwrap();
    let bar = objects.iter().find(|o| o.text.is_empty() && o.width > 50.0);
    bar.expect("a bar").clone()
}

fn close_to(object: &SlideObject, place: [f32; 4]) -> bool {
    let is = [object.x, object.y, object.width, object.height];
    is.iter().zip(place).all(|(a, b)| (a - b).abs() < 1.0)
}

#[test]
fn slides_are_moved_copied_and_deleted_and_objects_are_placed() {
    let host = Host::new(true);
    let session = host.sample(EngineKind::Shara2e7, false);
    assert!(settled(&session).studio);
    let order = ["01", "02", "03", "04", "05", "06"];
    assert_eq!(slide_marks(&session), order);

    change(&session, StudioCommand::MoveSlide { from: 0, to: 2 });
    assert_eq!(slide_marks(&session), ["02", "03", "01", "04", "05", "06"]);
    change(&session, StudioCommand::DuplicateSlide { slide: 2 });
    let copied = ["02", "03", "01", "01", "04", "05", "06"];
    assert_eq!(slide_marks(&session), copied);
    change(&session, StudioCommand::DeleteSlide { slide: 0 });
    assert_eq!(slide_marks(&session), ["03", "01", "01", "04", "05", "06"]);

    let before = bar(&session, 1);
    let place = [
        before.x + 12.0,
        before.y + 8.0,
        before.width * 1.25,
        before.height * 1.5,
    ];
    let [x, y, width, height] = place;
    change(
        &session,
        StudioCommand::PlaceObject {
            slide: 1,
            object: before.object,
            x,
            y,
            width,
            height,
        },
    );
    assert!(close_to(&bar(&session, 1), place));
    // The copy of the slide is a slide of its own.
    let old = [before.x, before.y, before.width, before.height];
    assert!(close_to(&bar(&session, 2), old));

    let copy = saved(&host, &session);
    assert_eq!(copy.info().file_extension, "pptx");
    assert_eq!(slide_marks(&copy), slide_marks(&session));
    assert!(close_to(&bar(&copy, 1), place));

    undo(&session, 2);
    assert_eq!(slide_marks(&session), copied);
    undo(&session, 2);
    assert_eq!(slide_marks(&session), order);
    assert!(close_to(&bar(&session, 0), old));
    redo(&session, 4);
    assert!(close_to(&bar(&session, 1), place));

    session.close();
    drop(session);
    let host = host.restart();
    let session = host.sample(EngineKind::Shara2e7, false);
    assert!(!settled(&session).partial);
    assert_eq!(slide_marks(&session), ["03", "01", "01", "04", "05", "06"]);
    assert!(close_to(&bar(&session, 1), place));
}

fn stroke() -> InkStroke {
    let fitter = InkFitter::new(0.25, 2.0, 0x7c3aed).unwrap();
    let samples = (0..=20u16)
        .map(|step| InkSample {
            x: 60.0 + f32::from(step) * 9.0,
            y: 80.0 + f32::from(step % 5) * 4.0,
            pressure: 0.5,
            tilt: 0.2,
            timestamp_ms: u64::from(step) * 4,
        })
        .collect();
    fitter.append(samples).unwrap();
    fitter.finish().unwrap()
}

#[test]
fn a_pen_stroke_stays_on_its_slide() {
    let host = Host::new(true);
    let session = host.sample(EngineKind::Shara2e7, true);
    settled(&session);
    let id = "6f1c0f5e-9f0e-4b53-8f0a-333333333333";
    session.commit_ink_stroke(1, id.into(), stroke()).unwrap();
    let on = |session: &MobileSession| -> Vec<usize> {
        (0..session.info().surfaces.len() as u32)
            .map(|slide| session.ink_strokes(slide).unwrap().len())
            .collect()
    };
    assert_eq!(on(&session), [0, 1, 0, 0, 0, 0]);
    change(&session, StudioCommand::MoveSlide { from: 1, to: 4 });
    assert_eq!(on(&session), [0, 0, 0, 0, 1, 0]);
    change(&session, StudioCommand::DeleteSlide { slide: 0 });
    assert_eq!(on(&session), [0, 0, 0, 1, 0]);
    change(&session, StudioCommand::DeleteSlide { slide: 3 });
    assert_eq!(on(&session), [0, 0, 0, 0]);
    undo(&session, 1);
    assert_eq!(on(&session), [0, 0, 0, 1, 0]);
    undo(&session, 2);
    assert_eq!(on(&session), [0, 1, 0, 0, 0, 0]);
    redo(&session, 1);
    session.close();
    drop(session);
    let host = host.restart();
    let session = host.sample(EngineKind::Shara2e7, true);
    settled(&session);
    assert_eq!(on(&session), [0, 0, 0, 0, 1, 0]);
}

fn layer(name: &str, hidden: bool, locked: bool) -> LayerInfo {
    LayerInfo {
        name: name.into(),
        hidden,
        locked,
        items: 0,
    }
}

/// The layers of the first page without their counts.
fn layers(session: &MobileSession) -> Vec<LayerInfo> {
    let layers = session.layers(0).unwrap().into_iter();
    layers
        .map(|layer| LayerInfo { items: 0, ..layer })
        .collect()
}

fn change_layer(layer: u32, name: &str, hidden: bool, locked: bool) -> StudioCommand {
    StudioCommand::ChangeLayer {
        page: 0,
        layer,
        name: name.into(),
        hidden,
        locked,
    }
}

#[test]
fn layers_of_a_diagram_are_added_hidden_and_locked_and_shapes_are_arranged() {
    let host = Host::new(true);
    let session = host.sample(EngineKind::Rosoom, false);
    assert!(settled(&session).studio);
    let (stages, lines) = ("Contract stages", "Flow connectors");
    let first = [layer(stages, false, false), layer(lines, false, false)];
    assert_eq!(layers(&session), first);
    assert!(session.layers(0).unwrap()[0].items >= 9);
    let picture = |generation| draw(&session, 0, 500, (0, 0, 420, 300), generation).rgba;
    let shown = picture(1);

    let add = |name: &str| StudioCommand::AddLayer {
        page: 0,
        name: name.into(),
    };
    assert_eq!(refused(&session, add("  ")), MobileError::Unsupported);
    change(&session, add("مراجعة"));
    change(&session, change_layer(0, stages, true, false));
    assert!(picture(2) != shown);
    change(&session, change_layer(1, lines, false, true));
    let after = [
        layer(stages, true, false),
        layer(lines, false, true),
        layer("مراجعة", false, false),
    ];
    assert_eq!(layers(&session), after);
    assert_eq!(
        refused(&session, change_layer(7, "x", false, false)),
        MobileError::Stale
    );
    let copy = saved(&host, &session);
    assert_eq!(copy.info().file_extension, "drawio");
    assert_eq!(layers(&copy), after);

    undo(&session, 2);
    assert!(picture(3) == shown, "a hidden layer moves nothing else");
    change(
        &session,
        StudioCommand::ArrangeShapes {
            page: 0,
            way: ArrangeWay::RightToLeft,
        },
    );
    assert_eq!(session.redo_edit().unwrap_err(), MobileError::Stale);
    let arranged = settled(&session).surfaces;
    session.close();
    drop(session);
    let host = host.restart();
    let session = host.sample(EngineKind::Rosoom, false);
    assert_eq!(settled(&session).surfaces, arranged);
    assert_eq!(layers(&session).len(), 3);
}

/// Two shapes with a line between them, on two layers.
const DIAGRAM: &str = r##"<mxfile><diagram name="Orders"><mxGraphModel pageWidth="850" pageHeight="600"><root>
<mxCell id="0"/><mxCell id="1" parent="0" value="Base"/><mxCell id="2" parent="0" value="Review"/>
<mxCell id="a" parent="1" vertex="1" value="Order" style="rounded=0;fillColor=#FFFFFF;strokeColor=#0D7377;">
<mxGeometry x="60" y="60" width="140" height="60" as="geometry"/></mxCell>
<mxCell id="b" parent="2" vertex="1" value="Invoice" style="rounded=0;fillColor=#FFFFFF;strokeColor=#0D7377;">
<mxGeometry x="340" y="60" width="140" height="60" as="geometry"/></mxCell>
<mxCell id="c" parent="1" edge="1" source="a" target="b" style="strokeColor=#0D7377;">
<mxGeometry relative="1" as="geometry"/></mxCell>
</root></mxGraphModel></diagram></mxfile>"##;

#[test]
fn a_visio_file_is_opened_changed_and_saved_again() {
    let host = Host::new(true);
    let diagram = host.open_staged(&host.stage(DIAGRAM.as_bytes())).unwrap();
    let file = diagram.export_as("vsdx".into()).unwrap();
    assert!(host.staged(&file.id).starts_with(b"PK"));
    let visio = host.open_staged(&file.id).unwrap();
    let info = settled(&visio);
    assert_eq!(info.engine, EngineKind::Rosoom);
    assert_eq!(info.file_extension, "vsdx");
    assert!(info.studio && !info.partial);
    assert!(draw(&visio, 0, 500, (0, 0, 300, 150), 1).ink() > 100);
    let names = |session: &MobileSession| -> Vec<String> {
        layers(session).into_iter().map(|l| l.name).collect()
    };
    assert!(names(&visio).contains(&"Review".to_owned()));
    change(
        &visio,
        StudioCommand::AddLayer {
            page: 0,
            name: "Archive".into(),
        },
    );
    let expected = names(&visio);
    let again = saved(&host, &visio);
    assert_eq!(again.info().file_extension, "vsdx");
    for name in expected {
        assert!(names(&again).contains(&name), "{name}");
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

#[test]
fn a_form_is_filled_in_taken_back_and_saved() {
    let host = Host::new(true);
    let original = form();
    let session = host.open_staged(&host.stage(&original)).unwrap();
    let info = settled(&session);
    // The words of a page are not typed over, but its form is filled in.
    assert!(info.studio && !info.editable);
    let empty = session.form_fields().unwrap();
    assert_eq!(
        (empty.fields.len(), empty.missing, empty.more),
        (6, 1, false)
    );
    let (_, name) = field(&empty, "Full name");
    assert_eq!((name.kind, name.page), (FieldType::Text, Some(0)));
    assert!(name.required && name.free_text && !name.read_only);
    let (agree, tick) = field(&empty, "agree");
    assert_eq!(
        (tick.kind, tick.marked, tick.buttons),
        (FieldType::CheckBox, None, 1)
    );
    let (_, city) = field(&empty, "city");
    assert_eq!((city.kind, city.text.as_str()), (FieldType::Combo, "Dubai"));
    assert_eq!(city.options, ["Dubai", "Cairo"]);
    let (days, list) = field(&empty, "days");
    assert!(list.kind == FieldType::ItemList && list.multiple);

    let before = draw(&session, 0, 1_000, (0, 0, 400, 200), 1);
    change(&session, answer(&session, "Full name", "Sara Ahmed"));
    settled(&session);
    let after = draw(&session, 0, 1_000, (0, 0, 400, 200), 2);
    assert!(before.rgba != after.rgba, "the answer is on the page");
    change(&session, answer(&session, "city", "Cairo"));
    change(
        &session,
        StudioCommand::MarkBox {
            field: agree,
            button: Some(0),
        },
    );
    change(
        &session,
        StudioCommand::ChooseItems {
            field: days,
            items: vec![0, 2],
        },
    );
    let filled = session.form_fields().unwrap();
    assert_eq!(filled.missing, 0);
    assert_eq!(field(&filled, "Full name").1.text, "Sara Ahmed");
    assert_eq!(field(&filled, "city").1.text, "Cairo");
    assert_eq!(field(&filled, "agree").1.marked, Some(0));
    assert_eq!(field(&filled, "days").1.items, [0, 2]);

    // Everything that was in the file is still at its beginning, signatures too.
    let copy = session.export_document().unwrap();
    assert!(host.staged(&copy.id).starts_with(&original));
    assert_eq!(saved(&host, &session).form_fields().unwrap(), filled);

    undo(&session, 4);
    assert_eq!(session.form_fields().unwrap(), empty);
    redo(&session, 4);
    assert_eq!(session.form_fields().unwrap(), filled);
    change(&session, StudioCommand::ClearForm);
    assert_eq!(session.form_fields().unwrap().missing, 1);
    undo(&session, 1);

    session.close();
    drop(session);
    let host = host.restart();
    let session = host.open_staged(&host.stage(&original)).unwrap();
    assert!(!settled(&session).partial);
    assert_eq!(session.form_fields().unwrap(), filled);
}

#[test]
fn a_field_says_why_it_does_not_take_a_text() {
    let host = Host::new(true);
    let session = host.open_staged(&host.stage(&form())).unwrap();
    settled(&session);
    let form = session.form_fields().unwrap();
    let issue = |label: &str, text: &str| {
        let at = field(&form, label).0;
        session.check_field(at, text.into()).unwrap()
    };
    assert_eq!(issue("Full name", "Sara"), None);
    assert_eq!(issue("Full name", "سارة"), Some(FieldIssue::Letter));
    assert_eq!(issue("code", "1234"), Some(FieldIssue::TooLong));
    assert_eq!(issue("locked", "other"), Some(FieldIssue::ReadOnly));
    for (label, text) in [("Full name", "سارة"), ("code", "1234"), ("locked", "other")] {
        refused(&session, answer(&session, label, text));
    }
    let (days, _) = field(&form, "days");
    let (name, _) = field(&form, "Full name");
    for command in [
        StudioCommand::ChooseItems {
            field: days,
            items: vec![7],
        },
        StudioCommand::MarkBox {
            field: name,
            button: Some(0),
        },
    ] {
        assert_eq!(refused(&session, command), MobileError::Unsupported);
    }
    let gone = StudioCommand::FillText {
        field: 99,
        text: "x".into(),
    };
    assert_eq!(refused(&session, gone), MobileError::Stale);
    assert_eq!(session.form_fields().unwrap(), form);
}

#[test]
fn documents_without_such_changes_say_so() {
    let host = Host::new(true);
    // The sample agreement has no form.
    let agreement = host.sample(EngineKind::Wathaeq, true);
    assert!(!settled(&agreement).studio);
    assert_eq!(
        refused(&agreement, StudioCommand::ClearForm),
        MobileError::Unsupported
    );
    let source = DocumentSource::Typed {
        id: host.stage(b"plain words\n"),
        extension: "txt".into(),
    };
    let note = host.runtime.open_document(source, None).unwrap();
    assert!(!settled(&note).studio);
    let slanted = StudioCommand::StyleText {
        block: 0,
        start_utf16: 0,
        end_utf16: 0,
        style: TextStyle::Italic,
        on: true,
    };
    assert_eq!(refused(&note, slanted.clone()), MobileError::Unsupported);

    let letter = host.sample(EngineKind::Nosos, false);
    settled(&letter);
    assert_eq!(letter.layers(0).unwrap_err(), MobileError::Unsupported);
    assert_eq!(
        letter.slide_objects(0).unwrap_err(),
        MobileError::Unsupported
    );
    assert_eq!(letter.form_fields().unwrap_err(), MobileError::Unsupported);
    change(&letter, slanted.clone());
    // Made on a document that has changed since.
    assert_eq!(
        letter.apply_studio(slanted, 0).unwrap_err(),
        MobileError::Stale
    );
}

#[test]
fn a_change_that_cannot_be_kept_is_not_made() {
    let folder = tempfile::tempdir().unwrap();
    let mut config = config(folder.path(), true);
    config.device_key = None;
    let runtime = MobileRuntime::new(config).unwrap();
    let source = DocumentSource::Sample {
        engine: EngineKind::Nosos,
        arabic: false,
    };
    let session = runtime.open_document(source, None).unwrap();
    assert!(!settled(&session).studio);
    let block = paragraph(&session, BODY);
    let before = session.text_look(block, 0, 0).unwrap();
    let center = StudioCommand::AlignText {
        block,
        align: TextAlign::Center,
    };
    assert_eq!(refused(&session, center), MobileError::KeyLocked);
    assert_eq!(session.text_look(block, 0, 0).unwrap(), before);
}

/// Its slide can only be shown as a picture, because the file does not say what its parts are.
const FLAT: &[u8] = include_bytes!("../../../tests/web/fixtures/flattened.pptx");

#[test]
fn a_presentation_that_would_become_pictures_is_only_shown() {
    let host = Host::new(true);
    let session = host.open_staged(&host.stage(FLAT)).unwrap();
    let info = settled(&session);
    assert_eq!(info.engine, EngineKind::Shara2e7);
    // All of it is read, and none of it can be changed.
    assert!(!info.partial && !info.studio && !info.editable);
    assert_eq!(
        refused(&session, StudioCommand::DuplicateSlide { slide: 0 }),
        MobileError::Unsupported
    );
    assert!(!session.edit_history().unwrap().can_undo);
    let copy = session.export_document().unwrap();
    assert_eq!(host.staged(&copy.id), FLAT);

    let deck = host.sample(EngineKind::Shara2e7, false);
    assert!(settled(&deck).studio);
}

fn sample(engine: EngineKind) -> DocumentSource {
    DocumentSource::Sample {
        engine,
        arabic: false,
    }
}

/// Changes that were kept for `before` are made again on `after`, which lacks their place.
fn assert_incomplete(host: &Host, session: &MobileSession, format: &str, command: StudioCommand) {
    let info = settled(session);
    assert!(info.partial, "the reader is told");
    assert!(!info.studio && !info.editable);
    assert_eq!(refused(session, command), MobileError::Partial);
    assert_eq!(session.undo_edit().unwrap_err(), MobileError::Partial);
    assert_eq!(session.redo_edit().unwrap_err(), MobileError::Partial);
    let history = session.edit_history().unwrap();
    assert!(!history.can_undo && !history.can_redo);
    // Nothing is drawn on it either, and no stroke is taken away.
    let ink = session.ink_strokes(0).unwrap();
    let new = "2f0d3a86-5b1c-4c7e-a9d4-444444444444";
    let known = ink.first().map_or(new, |placed| placed.id.as_str());
    assert_eq!(
        session
            .commit_ink_stroke(0, new.into(), stroke())
            .unwrap_err(),
        MobileError::Partial
    );
    assert_eq!(
        session.undo_ink_stroke(known.into()).unwrap_err(),
        MobileError::Partial
    );
    assert_eq!(session.ink_strokes(0).unwrap(), ink);
    // Neither in its own format nor in another one.
    let staging = host.folder.path().join("staging");
    let files = || std::fs::read_dir(&staging).unwrap().count();
    let before = files();
    assert_eq!(session.export_document().unwrap_err(), MobileError::Partial);
    assert_eq!(
        session.export_as(format.into()).unwrap_err(),
        MobileError::Partial
    );
    assert_eq!(files(), before);
}

#[test]
fn a_step_that_cannot_be_made_again_never_leaves_an_incomplete_copy() {
    const NUMBER: &str = "7d3f1c52-8a64-4f0e-9b1d-2c5e6a7b8c90";
    let host = Host::new(true);
    let short = host.sample(EngineKind::Shara2e7, false);
    let slides = settled(&short).surfaces.len();
    for _ in 1..slides {
        change(&short, StudioCommand::DeleteSlide { slide: 0 });
    }
    let short = short.export_document().unwrap().id;

    let open = |source| {
        host.runtime
            .open_document(source, Some(NUMBER.into()))
            .unwrap()
    };
    let whole = open(sample(EngineKind::Shara2e7));
    settled(&whole);
    change(&whole, StudioCommand::MoveSlide { from: 5, to: 1 });
    whole.close();
    drop(whole);
    // On its own file the step is made again.
    let again = open(sample(EngineKind::Shara2e7));
    assert!(!settled(&again).partial);
    again.export_document().unwrap();
    again.close();
    drop(again);
    // The other file has no slide 5.
    let session = open(DocumentSource::Staged { id: short });
    assert_incomplete(
        &host,
        &session,
        "odp",
        StudioCommand::DuplicateSlide { slide: 0 },
    );
}

#[test]
fn a_typed_text_without_its_paragraph_never_leaves_an_incomplete_copy() {
    const NUMBER: &str = "0b9d6e14-35c7-4a2f-8e60-91f2d3c4b5a6";
    let host = Host::new(true);
    let open = |source| {
        host.runtime
            .open_document(source, Some(NUMBER.into()))
            .unwrap()
    };
    let letter = open(sample(EngineKind::Nosos));
    settled(&letter);
    let block = paragraph(&letter, QUOTE);
    assert!(block > 2);
    put_text(&letter, EditTarget::Paragraph { block }, "Trial it in June");
    letter.close();
    drop(letter);
    let note = open(DocumentSource::Typed {
        id: host.stage(b"plain words\n"),
        extension: "txt".into(),
    });
    let info = settled(&note);
    assert!(info.partial && !info.editable);
    assert_eq!(note.export_document().unwrap_err(), MobileError::Partial);
    assert_eq!(
        note.export_as("docx".into()).unwrap_err(),
        MobileError::Partial
    );
}

/// A presentation of which the texts can be changed too.
fn deck(host: &Host) -> Vec<u8> {
    let deck = host.sample(EngineKind::Shara2e7, false);
    settled(&deck);
    let odp = deck.export_as("odp".into()).unwrap();
    host.staged(&odp.id)
}

/// SmartArt is one object of its slide. Its labels are no texts that can be typed in, so the
/// numbers of the texts after it stay what they are.
#[test]
fn smartart_is_an_object_and_no_text_of_the_presentation() {
    let host = Host::new(true);
    let odp = deck(&host);
    let opened = shara2e7_core::open(&odp).unwrap();
    let (mut deck, _) =
        DeckSession::import(&opened, |_| unreachable!("no slide becomes a picture")).unwrap();
    let open = |deck: &DeckSession| {
        let file = write_pptx_bytes(deck).unwrap();
        let session = host.open_staged(&host.stage(&file)).unwrap();
        assert!(settled(&session).studio);
        session
    };
    let before = open(&deck);
    let labels = ["Director", "Sales", "الدعم"];
    let nodes = labels.map(|label| Node::new(label, 0)).to_vec();
    let art = SmartArt::new(Family::Process, nodes, false).unwrap();
    let place = Box2::new(300.0, 200.0, 400.0, 160.0);
    deck.add_element(0, place, ElementKind::SmartArt(art))
        .unwrap();
    let session = open(&deck);

    let objects = session.slide_objects(0).unwrap();
    let (diagram, others) = objects.split_last().unwrap();
    assert_eq!(others, before.slide_objects(0).unwrap());
    assert_eq!(diagram.kind, ObjectKind::Other);
    assert_eq!(diagram.text, labels.join("\n"));
    assert!(close_to(diagram, [300.0, 200.0, 400.0, 160.0]));
    let texts = all_texts(&before);
    assert!(!texts.is_empty());
    assert_eq!(all_texts(&session), texts);

    let command = StudioCommand::PlaceObject {
        slide: 0,
        object: diagram.object,
        x: 340.0,
        y: 220.0,
        width: 300.0,
        height: 120.0,
    };
    change(&session, command);
    let moved = |session: &MobileSession| {
        let object = session.slide_objects(0).unwrap().pop().unwrap();
        assert_eq!(object.text, diagram.text);
        assert!(close_to(&object, [340.0, 220.0, 300.0, 120.0]));
        assert_eq!(all_texts(session), texts);
    };
    moved(&session);
    moved(&saved(&host, &session));
}

/// The number of the last slide.
fn last_slide(session: &MobileSession) -> u32 {
    let info = settled(session);
    assert!(info.editable && info.studio && !info.partial);
    info.surfaces.len() as u32 - 1
}

/// The longest text of the last slide.
fn last_text(session: &MobileSession) -> EditTarget {
    let objects = session.slide_objects(last_slide(session)).unwrap();
    let words = objects.iter().map(|object| &object.text);
    let words = words.max_by_key(|text| text.len()).unwrap();
    let blocks: Vec<_> = (0..5)
        .flat_map(|page| session.edit_blocks(page * 200, 200).unwrap())
        .collect();
    let block = blocks
        .iter()
        .rev()
        .find(|b| b.text.trim().starts_with(words));
    block.expect("a text").target
}

/// The text of a deleted slide has no place any more, and that is no loss.
#[test]
fn a_deleted_slide_takes_its_typed_text_with_it() {
    let host = Host::new(true);
    let odp = deck(&host);
    let session = host.open_staged(&host.stage(&odp)).unwrap();
    let slide = last_slide(&session);
    put_text(&session, last_text(&session), "Gone");
    change(&session, StudioCommand::DeleteSlide { slide });
    session.close();
    drop(session);
    let host = host.restart();
    let session = host.open_staged(&host.stage(&odp)).unwrap();
    let info = settled(&session);
    assert_eq!(info.surfaces.len() as u32, slide);
    assert!(!info.partial && info.studio);
    session.export_document().unwrap();
}

/// No slide was deleted, so a text without a place is a change that is lost.
#[test]
fn a_typed_text_is_not_lost_in_a_shorter_presentation() {
    const NUMBER: &str = "5c8e2b71-0d4f-4e93-b6a2-d17f3a9c0e54";
    const STROKE: &str = "6f1c0f5e-9f0e-4b53-8f0a-555555555555";
    let host = Host::new(true);
    let odp = deck(&host);
    let short = host.open_staged(&host.stage(&odp)).unwrap();
    for slide in (1..=last_slide(&short)).rev() {
        change(&short, StudioCommand::DeleteSlide { slide });
    }
    let short = short.export_document().unwrap().id;

    let open = |id| {
        host.runtime
            .open_document(DocumentSource::Staged { id }, Some(NUMBER.into()))
            .unwrap()
    };
    let whole = open(host.stage(&odp));
    let target = last_text(&whole);
    put_text(&whole, target, "Kept");
    whole.commit_ink_stroke(0, STROKE.into(), stroke()).unwrap();
    whole.close();
    drop(whole);
    let session = open(short);
    assert_eq!(settled(&session).surfaces.len(), 1);
    assert_eq!(session.ink_strokes(0).unwrap().len(), 1);
    assert_incomplete(
        &host,
        &session,
        "pptx",
        StudioCommand::DuplicateSlide { slide: 0 },
    );
    session.close();
    drop(session);

    // Nothing of it is gone from the device.
    let again = open(host.stage(&odp));
    assert!(!settled(&again).partial);
    assert_eq!(again.edit_block(target).unwrap().text, "Kept");
    again.undo_ink_stroke(STROKE.into()).unwrap();
    assert!(again.ink_strokes(0).unwrap().is_empty());
}

/// What was typed on a copy of a slide goes when the copy is taken back, and comes back with it.
#[test]
fn a_typed_text_follows_its_slide_through_undo() {
    let host = Host::new(true);
    let odp = deck(&host);
    let open = |host: &Host| host.open_staged(&host.stage(&odp)).unwrap();
    let session = open(&host);
    let slide = last_slide(&session);
    let first = last_text(&session);
    change(&session, StudioCommand::DuplicateSlide { slide });
    let copy = last_text(&session);
    assert!(copy != first);
    put_text(&session, copy, "On the copy");
    undo(&session, 2);
    assert!(session.edit_block(copy).is_err());
    session.close();
    drop(session);

    // The document is as it came, and can still be changed.
    let host = host.restart();
    let session = open(&host);
    assert_eq!(last_slide(&session), slide);
    session.export_document().unwrap();
    change(&session, StudioCommand::DuplicateSlide { slide });
    put_text(&session, copy, "On the copy");
    undo(&session, 2);
    redo(&session, 2);
    // A deleted slide that comes back has its text again.
    change(&session, StudioCommand::DeleteSlide { slide: slide + 1 });
    undo(&session, 1);
    assert_eq!(session.edit_block(copy).unwrap().text, "On the copy");
    session.close();
    drop(session);

    let host = host.restart();
    let session = open(&host);
    assert_eq!(last_slide(&session), slide + 1);
    assert_eq!(session.edit_block(copy).unwrap().text, "On the copy");
}

/// The document that the frames of `mobile.txt` are for.
const SHARED: &str = "03112334-0000-4000-8000-d28d968f8044";

/// The server: the changes of all phones in the order in which they came.
#[derive(Default)]
struct Relay(Vec<(OfferMetadata, Vec<u8>)>);

/// A phone with the shared document, on a line to the relay.
struct Phone {
    session: Arc<MobileSession>,
    document: DocumentId,
    /// Number of the last frame that was sent to it.
    frames: u32,
    /// Changes of the relay that it has.
    heard: usize,
}

fn shared(host: &Host, bytes: &[u8]) -> Arc<MobileSession> {
    let source = DocumentSource::Staged {
        id: host.stage(bytes),
    };
    host.runtime
        .open_document(source, Some(SHARED.into()))
        .unwrap()
}

impl Phone {
    fn new(host: &Host, bytes: &[u8]) -> Self {
        let session = shared(host, bytes);
        settled(&session);
        session
            .sync_connect(host.runtime.document_host(), 1)
            .unwrap();
        let frames = include_str!("../../../tests/fixtures/collab/mobile.txt");
        let welcome = frames
            .lines()
            .find_map(|line| line.strip_prefix("welcome1 "));
        let welcome = maktab_crypto::base64url_decode(welcome.unwrap()).unwrap();
        let mut welcome = decode_frame(&welcome, None).unwrap();
        let FrameBody::Welcome(hello) = &mut welcome.body else {
            panic!("not a welcome");
        };
        // Nobody has changed anything yet.
        (hello.head_lsn, hello.floor_lsn) = (0, 0);
        let mut phone = Self {
            session,
            document: welcome.header.doc_id,
            frames: 0,
            heard: 0,
        };
        phone.hear(&welcome.body);
        phone
    }

    fn hear(&mut self, body: &FrameBody) {
        self.frames += 1;
        let frame = encode_frame(self.document, 1, self.frames, body).unwrap();
        self.session.sync_receive(frame, 2).unwrap();
    }

    /// Send what waits on this phone.
    fn send(&self, relay: &mut Relay) {
        let sent = self.session.sync_tick(2).unwrap().send;
        let (pairs, rest) = sent.as_chunks::<2>();
        assert!(rest.is_empty());
        for [offer, update] in pairs {
            let body = |frame: &[u8]| decode_frame(frame, Some(self.document)).unwrap().body;
            let (FrameBody::Offer(mut offer), FrameBody::Update(update)) =
                (body(offer), body(update))
            else {
                panic!("not a change");
            };
            // A phone offers a change until it comes back.
            if relay.0.iter().all(|(known, _)| known.op_id != offer.op_id) {
                offer.lsn = Some(relay.0.len() as u64 + 1);
                offer.actor = Some(ActorId(uuid::Uuid::from_u128(21)));
                relay.0.push((offer, update));
            }
        }
    }

    /// Take what the relay has for this phone.
    fn take(&mut self, relay: &Relay) {
        for (offer, update) in &relay.0[self.heard..] {
            self.hear(&FrameBody::Offer(offer.clone()));
            self.hear(&FrameBody::Update(update.clone()));
        }
        self.heard = relay.0.len();
    }
}

/// The reader is told that a text is lost, now and after the app was ended. No copy is made.
fn assert_warned(host: Host, phone: Phone, bytes: &[u8]) {
    let again = StudioCommand::DuplicateSlide { slide: 0 };
    assert_incomplete(&host, &phone.session, "pptx", again.clone());
    let shown = (all_texts(&phone.session), inked(&phone.session));
    phone.session.close();
    drop(phone);
    let host = host.restart();
    let session = shared(&host, bytes);
    assert_incomplete(&host, &session, "pptx", again);
    assert_eq!((all_texts(&session), inked(&session)), shown);
}

/// Nobody is told anything, and each of `words` is there once: now, after the app was ended and
/// in the copy that is saved.
fn assert_kept(host: Host, phone: Phone, bytes: &[u8], words: &[&str]) {
    let shown = (all_texts(&phone.session), inked(&phone.session));
    let check = |host: &Host, session: &MobileSession| {
        let info = settled(session);
        assert!(!info.partial && info.studio && info.editable);
        assert_eq!((all_texts(session), inked(session)), shown);
        let copy = saved(host, session);
        for words in words {
            assert_eq!(numbers(&copy, words).len(), 1, "{words}");
        }
    };
    check(&host, &phone.session);
    phone.session.close();
    drop(phone);
    let host = host.restart();
    check(&host, &shared(&host, bytes));
}

/// Every text of the presentation, by its number.
fn all_texts(session: &MobileSession) -> Vec<String> {
    (0..5)
        .flat_map(|page| session.edit_blocks(page * 200, 200).unwrap())
        .map(|block| block.text)
        .collect()
}

/// The numbers of the texts that are exactly `words`.
fn numbers(session: &MobileSession, words: &str) -> Vec<u32> {
    let texts = (0..).zip(all_texts(session));
    let same = texts.filter(|(_, text)| text == words);
    same.map(|(number, _)| number).collect()
}

/// The longest text of a slide that no other slide has, and its number.
fn text_on(session: &MobileSession, slide: u32) -> (u32, String) {
    let texts = all_texts(session);
    let objects = session.slide_objects(slide).unwrap();
    let mut words: Vec<_> = objects.into_iter().map(|object| object.text).collect();
    words.sort_by_key(|text| std::cmp::Reverse(text.len()));
    let only = words.iter().find_map(|words| {
        let mut found = (0..).zip(&texts).filter(|(_, text)| text.trim() == words);
        let first = found.next()?;
        found.next().is_none().then_some(first)
    });
    let (number, text) = only.expect("a text of its own");
    (number, text.clone())
}

fn type_at(session: &MobileSession, block: u32, text: &str) {
    put_text(session, EditTarget::Paragraph { block }, text);
}

/// The slides with a pen stroke.
fn inked(session: &MobileSession) -> Vec<u32> {
    (0..session.info().surfaces.len() as u32)
        .filter(|slide| !session.ink_strokes(*slide).unwrap().is_empty())
        .collect()
}

/// Two phones with the same presentation, and what goes between them.
struct Pair {
    hosts: [Host; 2],
    mine: Phone,
    theirs: Phone,
    relay: Relay,
}

impl Pair {
    fn new(bytes: &[u8]) -> Self {
        let hosts = [Host::new(true), Host::new(true)];
        let mine = Phone::new(&hosts[0], bytes);
        let theirs = Phone::new(&hosts[1], bytes);
        Self {
            hosts,
            mine,
            theirs,
            relay: Relay::default(),
        }
    }

    /// Give each phone the changes of the other one.
    fn share(&mut self) {
        self.theirs.send(&mut self.relay);
        self.mine.send(&mut self.relay);
        self.mine.take(&self.relay);
        self.theirs.take(&self.relay);
        assert_eq!(
            all_texts(&self.mine.session),
            all_texts(&self.theirs.session)
        );
        assert_eq!(inked(&self.mine.session), inked(&self.theirs.session));
    }

    /// My phone sends what it did, and the other one takes it. I hear nothing.
    fn tell(&mut self) {
        self.mine.send(&mut self.relay);
        self.theirs.take(&self.relay);
    }

    fn assert_warned(self, bytes: &[u8]) {
        let [mine, theirs] = self.hosts;
        assert_warned(mine, self.mine, bytes);
        assert_warned(theirs, self.theirs, bytes);
    }

    fn assert_kept(self, bytes: &[u8], words: &[&str]) {
        let [mine, theirs] = self.hosts;
        assert_kept(mine, self.mine, bytes, words);
        assert_kept(theirs, self.theirs, bytes, words);
    }
}

/// What gives the slides after the second one, and the texts on them, other numbers.
const SLIDE_CHANGES: [StudioCommand; 3] = [
    StudioCommand::DuplicateSlide { slide: 1 },
    StudioCommand::MoveSlide { from: 1, to: 3 },
    StudioCommand::DeleteSlide { slide: 1 },
];
const THEIR_STROKE: &str = "6f1c0f5e-9f0e-4b53-8f0a-666666666666";

/// Somebody types on a copied slide and has not heard yet that the copy was taken back.
#[test]
fn a_late_text_on_a_copy_that_was_taken_back_is_never_hidden() {
    let hosts = [Host::new(true), Host::new(true)];
    let odp = deck(&hosts[0]);
    let mut mine = Phone::new(&hosts[0], &odp);
    let mut theirs = Phone::new(&hosts[1], &odp);
    let mut relay = Relay::default();
    let slide = last_slide(&mine.session);
    let first = last_text(&mine.session);
    put_text(&mine.session, first, "Mine");
    change(&mine.session, StudioCommand::DuplicateSlide { slide });
    let copy = last_text(&mine.session);
    assert!(copy != first);
    mine.send(&mut relay);
    mine.take(&relay);
    // Its own changes coming back are no reason to forget how to undo them.
    assert!(mine.session.edit_history().unwrap().can_undo);
    theirs.take(&relay);
    assert_eq!(last_slide(&theirs.session), slide + 1);

    put_text(&theirs.session, copy, "Theirs");
    theirs.send(&mut relay);
    undo(&mine.session, 1);
    assert!(!mine.session.info().partial);
    mine.send(&mut relay);
    mine.take(&relay);
    theirs.take(&relay);
    // The text before the copy could still be taken back, and that must not hide the other one.
    let [mine_host, their_host] = hosts;
    assert_warned(mine_host, mine, &odp);
    assert_warned(their_host, theirs, &odp);
}

/// The same with a text that both of them typed in.
#[test]
fn a_change_of_a_text_that_waits_for_its_copy_is_never_hidden() {
    let hosts = [Host::new(true), Host::new(true)];
    let odp = deck(&hosts[0]);
    let mut mine = Phone::new(&hosts[0], &odp);
    let mut theirs = Phone::new(&hosts[1], &odp);
    let mut relay = Relay::default();
    let slide = last_slide(&mine.session);
    change(&mine.session, StudioCommand::DuplicateSlide { slide });
    let copy = last_text(&mine.session);
    put_text(&mine.session, copy, "Mine");
    mine.send(&mut relay);
    mine.take(&relay);
    theirs.take(&relay);
    assert_eq!(theirs.session.edit_block(copy).unwrap().text, "Mine");

    put_text(&theirs.session, copy, "Mine and theirs");
    theirs.send(&mut relay);
    undo(&mine.session, 2);
    assert!(!mine.session.info().partial);
    mine.take(&relay);
    let [mine_host, _] = hosts;
    assert_warned(mine_host, mine, &odp);
}

/// When nobody else typed there, taking the copy back is no loss for anybody.
#[test]
fn a_copy_that_was_taken_back_is_gone_on_the_other_phone_too() {
    let hosts = [Host::new(true), Host::new(true)];
    let odp = deck(&hosts[0]);
    let mut mine = Phone::new(&hosts[0], &odp);
    let mut theirs = Phone::new(&hosts[1], &odp);
    let mut relay = Relay::default();
    let slide = last_slide(&mine.session);
    change(&mine.session, StudioCommand::DuplicateSlide { slide });
    put_text(&mine.session, last_text(&mine.session), "Mine");
    mine.send(&mut relay);
    theirs.take(&relay);
    assert_eq!(last_slide(&theirs.session), slide + 1);
    undo(&mine.session, 2);
    mine.send(&mut relay);
    mine.take(&relay);
    theirs.take(&relay);
    for phone in [&mine, &theirs] {
        assert_eq!(last_slide(&phone.session), slide);
        phone.session.export_document().unwrap();
    }
}

/// In the middle of a presentation a number that was a text of a copied, moved or deleted slide
/// is the text of another slide as soon as that is taken back. A change that comes late is never
/// typed there.
#[test]
fn a_late_text_never_lands_on_another_slide() {
    let odp = deck(&Host::new(true));
    for command in SLIDE_CHANGES {
        let mut pair = Pair::new(&odp);
        let before = all_texts(&pair.mine.session);
        let (_, copied) = text_on(&pair.mine.session, 1);
        change(&pair.mine.session, command.clone());
        pair.share();
        let theirs = &pair.theirs.session;
        let at = match command {
            // The text of the copy, not the one that it was copied from.
            StudioCommand::DuplicateSlide { .. } => numbers(theirs, &copied)[1],
            _ => text_on(theirs, 1).0,
        };
        let other = before.get(at as usize).expect("a text of another slide");
        assert_ne!(*other, all_texts(theirs)[at as usize]);

        type_at(theirs, at, "Theirs");
        undo(&pair.mine.session, 1);
        assert!(!pair.mine.session.info().partial);
        assert_eq!(all_texts(&pair.mine.session), before);
        pair.share();
        assert_eq!(all_texts(&pair.mine.session), before);
        assert_eq!(all_texts(&pair.theirs.session), before);
        pair.assert_warned(&odp);
    }
}

/// A stroke on a copy in the middle that was taken back is not drawn on the slide after it.
#[test]
fn a_late_stroke_never_lands_on_another_slide() {
    let odp = deck(&Host::new(true));
    let mut pair = Pair::new(&odp);
    let copy = StudioCommand::DuplicateSlide { slide: 1 };
    change(&pair.mine.session, copy.clone());
    pair.share();
    // What was drawn here goes to the slide that was copied, on both phones.
    let mine = "6f1c0f5e-9f0e-4b53-8f0a-777777777777";
    let session = &pair.mine.session;
    session.commit_ink_stroke(2, mine.into(), stroke()).unwrap();
    pair.share();
    assert_eq!(inked(&pair.theirs.session), [2]);
    undo(&pair.mine.session, 1);
    pair.share();
    assert_eq!(inked(&pair.theirs.session), [1]);
    assert!(!pair.mine.session.info().partial && !pair.theirs.session.info().partial);

    change(&pair.mine.session, copy);
    pair.share();
    let theirs = &pair.theirs.session;
    theirs
        .commit_ink_stroke(2, THEIR_STROKE.into(), stroke())
        .unwrap();
    undo(&pair.mine.session, 1);
    pair.share();
    assert_eq!(inked(&pair.mine.session), [1]);
    pair.assert_warned(&odp);
}

/// Somebody who has not heard yet that slides were copied, moved or deleted types and draws on
/// the slides as they were. That is no reason to warn: it belongs to the slide it was made on.
#[test]
fn a_text_from_before_a_slide_change_follows_its_slide() {
    let odp = deck(&Host::new(true));
    for (command, slide) in SLIDE_CHANGES.into_iter().zip([3, 1, 1]) {
        let mut pair = Pair::new(&odp);
        let theirs = &pair.theirs.session;
        let (block, text) = text_on(theirs, 2);
        type_at(theirs, block, "Theirs");
        theirs
            .commit_ink_stroke(2, THEIR_STROKE.into(), stroke())
            .unwrap();
        change(&pair.mine.session, command);
        let mut expected = all_texts(&pair.mine.session);
        let at = numbers(&pair.mine.session, &text)[0];
        assert_ne!(at, block);
        expected[at as usize] = "Theirs".into();
        pair.share();
        assert_eq!(all_texts(&pair.mine.session), expected);
        assert_eq!(inked(&pair.mine.session), [slide]);
        pair.assert_kept(&odp, &["Theirs"]);
    }
}

/// One phone changes a slide while the other one copies it and changes the copy.
#[test]
fn a_slide_and_its_copy_are_changed_at_the_same_time() {
    let odp = deck(&Host::new(true));
    let mut pair = Pair::new(&odp);
    let (block, text) = text_on(&pair.theirs.session, 1);
    type_at(&pair.theirs.session, block, "Theirs");
    let mine = &pair.mine.session;
    change(mine, StudioCommand::DuplicateSlide { slide: 1 });
    let copy = numbers(mine, &text)[1];
    type_at(mine, copy, "Mine");
    let mut expected = all_texts(mine);
    expected[block as usize] = "Theirs".into();
    pair.share();
    assert_eq!(all_texts(&pair.mine.session), expected);
    pair.assert_kept(&odp, &["Theirs", "Mine"]);
}

/// Both typed in the same text, one of them on the slides as they were before. Only one of the
/// two can be shown.
#[test]
fn the_same_text_changed_before_and_after_a_slide_change_is_told() {
    let odp = deck(&Host::new(true));
    let mut pair = Pair::new(&odp);
    let (block, text) = text_on(&pair.theirs.session, 2);
    type_at(&pair.theirs.session, block, "Theirs");
    let mine = &pair.mine.session;
    change(mine, StudioCommand::MoveSlide { from: 1, to: 3 });
    type_at(mine, numbers(mine, &text)[0], "Mine");
    pair.share();
    pair.assert_warned(&odp);
}

/// Two slide changes that do not know of each other: the numbers of one mean nothing to the
/// other. Both phones show the same, and say that it is not everything.
#[test]
fn slide_changes_at_the_same_time_are_told_on_both_phones() {
    let odp = deck(&Host::new(true));
    let mut pair = Pair::new(&odp);
    change(
        &pair.mine.session,
        StudioCommand::MoveSlide { from: 1, to: 3 },
    );
    change(
        &pair.theirs.session,
        StudioCommand::DeleteSlide { slide: 2 },
    );
    pair.share();
    pair.assert_warned(&odp);
}

/// When each phone knows what the other one did, nothing is lost and nobody is warned.
#[test]
fn slides_in_the_middle_and_their_texts_are_changed_by_turns() {
    let odp = deck(&Host::new(true));
    let mut pair = Pair::new(&odp);
    let whole = |pair: &mut Pair| {
        pair.share();
        assert!(!pair.mine.session.info().partial && !pair.theirs.session.info().partial);
    };
    let (_, copied) = text_on(&pair.mine.session, 1);
    change(
        &pair.mine.session,
        StudioCommand::DuplicateSlide { slide: 1 },
    );
    whole(&mut pair);
    let copy = numbers(&pair.theirs.session, &copied)[1];
    type_at(&pair.theirs.session, copy, "On the copy");
    whole(&mut pair);
    change(
        &pair.mine.session,
        StudioCommand::MoveSlide { from: 2, to: 4 },
    );
    whole(&mut pair);
    let next = text_on(&pair.theirs.session, 2).0;
    type_at(&pair.theirs.session, next, "On the next one");
    whole(&mut pair);

    let before = all_texts(&pair.mine.session);
    change(&pair.mine.session, StudioCommand::DeleteSlide { slide: 1 });
    let last = text_on(&pair.mine.session, 2).0;
    type_at(&pair.mine.session, last, "After the deleted one");
    let after = all_texts(&pair.mine.session);
    whole(&mut pair);
    undo(&pair.mine.session, 2);
    whole(&mut pair);
    assert_eq!(all_texts(&pair.theirs.session), before);
    redo(&pair.mine.session, 2);
    whole(&mut pair);
    assert_eq!(all_texts(&pair.theirs.session), after);
    pair.assert_kept(
        &odp,
        &["On the copy", "On the next one", "After the deleted one"],
    );
}

/// What was typed on a copy is taken back by somebody who has not heard that the slide it was
/// copied from is another one now. The copy then has the text of that slide, on a phone that
/// heard every change by itself as on one that opens the document after them.
#[test]
fn a_text_on_a_copy_that_is_taken_back_leaves_the_text_of_the_slide() {
    let odp = deck(&Host::new(true));
    let mut pair = Pair::new(&odp);
    let (block, text) = text_on(&pair.mine.session, 1);
    type_at(&pair.theirs.session, block, "Theirs");
    let mine = &pair.mine.session;
    change(mine, StudioCommand::DuplicateSlide { slide: 1 });
    let copy = numbers(mine, &text)[1];
    type_at(mine, copy, "Mine");
    pair.tell();
    assert_eq!(numbers(&pair.theirs.session, "Theirs"), [block]);
    assert_eq!(numbers(&pair.theirs.session, "Mine"), [copy]);

    undo(&pair.mine.session, 1);
    pair.tell();
    assert_eq!(numbers(&pair.theirs.session, "Theirs"), [block, copy]);
    assert!(numbers(&pair.theirs.session, &text).is_empty());
    pair.share();
    assert_eq!(numbers(&pair.mine.session, "Theirs"), [block, copy]);
    pair.assert_kept(&odp, &[]);
}

/// Both type the same words, one of them after a slide change that the other one has not heard
/// of. That hides nothing, until one of them goes on typing.
#[test]
fn a_conflict_that_comes_with_a_later_change_is_told() {
    let odp = deck(&Host::new(true));
    let mut pair = Pair::new(&odp);
    let (block, text) = text_on(&pair.mine.session, 2);
    type_at(&pair.theirs.session, block, "Same");
    let mine = &pair.mine.session;
    change(mine, StudioCommand::MoveSlide { from: 1, to: 3 });
    let at = numbers(mine, &text)[0];
    type_at(mine, at, "Same");
    pair.tell();
    assert_eq!(numbers(&pair.theirs.session, "Same"), [at]);
    assert!(!pair.theirs.session.info().partial);
    pair.theirs.session.export_document().unwrap();

    type_at(&pair.mine.session, at, "Mine");
    pair.tell();
    assert!(pair.theirs.session.info().partial);
    pair.share();
    pair.assert_warned(&odp);
}

/// The same, but whoever goes on typing has the words of both on the screen.
#[test]
fn a_change_of_words_that_both_typed_is_no_conflict() {
    let odp = deck(&Host::new(true));
    let mut pair = Pair::new(&odp);
    let (block, text) = text_on(&pair.mine.session, 2);
    type_at(&pair.theirs.session, block, "Same");
    let mine = &pair.mine.session;
    change(mine, StudioCommand::MoveSlide { from: 1, to: 3 });
    let at = numbers(mine, &text)[0];
    type_at(mine, at, "Same");
    pair.share();
    type_at(&pair.theirs.session, at, "Later");
    pair.share();
    assert_eq!(numbers(&pair.mine.session, "Later"), [at]);
    undo(&pair.theirs.session, 1);
    pair.share();
    assert_eq!(numbers(&pair.mine.session, "Same"), [at]);
    redo(&pair.theirs.session, 1);
    pair.share();
    pair.assert_kept(&odp, &["Later"]);
}

/// A slide and its copy are typed in, and the text that both had before was changed too. In
/// which order that is heard makes no difference.
#[test]
fn a_copy_is_kept_when_the_slide_it_was_copied_from_is_typed_in_again() {
    let odp = deck(&Host::new(true));
    let mut pair = Pair::new(&odp);
    let (block, text) = text_on(&pair.mine.session, 1);
    type_at(&pair.theirs.session, block, "Theirs");
    let copy = StudioCommand::DuplicateSlide { slide: 1 };
    change(&pair.mine.session, copy);
    pair.tell();
    type_at(&pair.theirs.session, block, "Theirs again");
    let copy = numbers(&pair.mine.session, &text)[1];
    type_at(&pair.mine.session, copy, "Mine");
    pair.tell();
    assert!(!pair.theirs.session.info().partial);
    pair.share();
    pair.assert_kept(&odp, &["Theirs again", "Mine"]);
}

/// A text that has no slide any more is told. When its writer takes it back, nothing is missing.
#[test]
fn a_warning_ends_when_the_late_text_is_taken_back() {
    let odp = deck(&Host::new(true));
    let mut pair = Pair::new(&odp);
    let (_, text) = text_on(&pair.mine.session, 1);
    change(
        &pair.mine.session,
        StudioCommand::DuplicateSlide { slide: 1 },
    );
    pair.share();
    let copy = numbers(&pair.theirs.session, &text)[1];
    type_at(&pair.theirs.session, copy, "Theirs");
    pair.theirs.send(&mut pair.relay);
    undo(&pair.mine.session, 1);
    pair.mine.take(&pair.relay);
    assert!(pair.mine.session.info().partial);

    undo(&pair.theirs.session, 1);
    pair.theirs.send(&mut pair.relay);
    pair.mine.take(&pair.relay);
    assert!(!pair.mine.session.info().partial);
    pair.share();
    pair.assert_kept(&odp, &[]);
}

/// Cells are filled by somebody who has not heard of a number in one of them. What was filled in
/// is what they saw, on every phone.
#[test]
fn cells_are_filled_with_what_was_there_when_they_were_filled() {
    let host = Host::new(true);
    let sheet = host.sample(EngineKind::Jadawel, true);
    settled(&sheet);
    let book = host.staged(&sheet.export_document().unwrap().id);
    let mut pair = Pair::new(&book);
    put_text(&pair.mine.session, cell(ROW, 1), "2");
    pair.share();
    put_text(&pair.theirs.session, cell(ROW, 2), "7");
    let fill = StudioCommand::FillCells {
        area: area(ROW, 1, ROW + 2, 2),
        way: FillWay::Down,
    };
    change(&pair.mine.session, fill);
    pair.share();
    for session in [&pair.mine.session, &pair.theirs.session] {
        assert_eq!(typed(session, ROW + 2, 1), "2");
        assert_eq!(typed(session, ROW, 2), "7");
        assert_eq!(typed(session, ROW + 2, 2), "");
    }
    pair.assert_kept(&book, &[]);
}
