//! Drive both recovery paths through the public bridge and the encrypted SQLite journal.
mod support;

use maktab_crypto::base64url_decode;
use maktab_mobile::session::EditRequest;
use maktab_mobile::text_window::EditTarget;
use maktab_mobile::{DocumentSource, EngineKind, MobileError, MobileSession};
use maktab_protocol::collab::{decode_frame, encode_frame, FrameBody};
use maktab_protocol::ActorId;
use support::Host;
use uuid::Uuid;

const DOC: &str = "03112334-0000-4000-8000-d28d968f8044";
const HOME: &str = "me.maktab.hamzalabs.dev";

// Shared with the two native suites. An empty Loro snapshot and live-wire.mjs frames.
fn fixture(name: &str) -> Vec<u8> {
    let encoded = include_str!("../../../tests/fixtures/collab/mobile.txt")
        .lines()
        .filter_map(|line| line.split_once(' '))
        .find(|(key, _)| *key == name)
        .unwrap()
        .1;
    base64url_decode(encoded).unwrap()
}

fn open(host: &Host, engine: EngineKind) -> std::sync::Arc<MobileSession> {
    host.runtime
        .open_document(
            DocumentSource::Sample {
                engine,
                arabic: false,
            },
            Some(DOC.into()),
        )
        .unwrap()
}

fn metadata(receipts: serde_json::Value) -> Vec<Vec<u8>> {
    vec![serde_json::to_vec(&serde_json::json!({"snapshot":maktab_crypto::base64url_encode(&fixture("snapshot2")),"receipts":receipts})).unwrap()]
}

fn edit(s: &MobileSession, target: EditTarget, text: &str) {
    s.apply_edit(EditRequest {
        target,
        base_revision: s.info().revision,
        start_utf16: 0,
        end_utf16: 0,
        text: text.into(),
        ime: false,
    })
    .unwrap();
}

fn converge(s: &MobileSession, epoch: u32, count: usize) {
    let hello = decode_frame(&s.sync_connect(HOME.into(), 100).unwrap(), None).unwrap();
    assert_eq!(hello.header.epoch, epoch);
    let FrameBody::Hello(body) = hello.body else {
        panic!()
    };
    assert_eq!(body.last_lsn, 7);
    let step = s
        .sync_receive(fixture(&format!("welcome{epoch}")), 101)
        .unwrap();
    assert_eq!(step.send.len(), count * 2);
    let (pairs, rem) = step.send.as_chunks::<2>();
    assert!(rem.is_empty());
    for (idx, pair) in pairs.iter().enumerate() {
        let mut offer = decode_frame(&pair[0], None).unwrap();
        assert_eq!(offer.header.epoch, epoch);
        let FrameBody::Offer(meta) = &mut offer.body else {
            panic!()
        };
        assert_eq!(meta.base.epoch, epoch);
        meta.actor = Some(ActorId(Uuid::from_u128(21)));
        meta.lsn = Some(8 + idx as u64);
        let seq = 2 + 2 * idx as u32;
        let update = decode_frame(&pair[1], None).unwrap();
        for (number, body) in [(seq, offer.body), (seq + 1, update.body)] {
            let frame = encode_frame(hello.header.doc_id, epoch, number, &body).unwrap();
            s.sync_receive(frame, 110 + u64::from(number)).unwrap();
        }
    }
    let report = s.save_report().unwrap().unwrap();
    assert_eq!(report.outbox, 0);
    assert!(report.synced);
}

#[test]
fn compaction_and_reset_preserve_offline_and_in_flight_edits_across_restart() {
    for epoch in [1, 2] {
        let host = Host::new(true);
        let s = open(&host, EngineKind::Jadawel);
        let cell = EditTarget::Cell {
            sheet: 0,
            row: 200,
            col: 1,
        };
        edit(&s, cell, "17");
        s.sync_connect(HOME.into(), 1).unwrap();
        let frame = if epoch == 1 { "snapshot1" } else { "reset" };
        let step = s.sync_receive(fixture(frame), 2).unwrap();
        let request = step.recovery.unwrap();
        assert_eq!((request.epoch, request.revision), (epoch, 7));
        assert_eq!(
            request.checkpoint_path,
            format!("/v1/live/{DOC}/checkpoint")
        );
        assert_eq!(request.queries.len(), usize::from(epoch == 2));
        let second = EditTarget::Cell {
            sheet: 0,
            row: 201,
            col: 1,
        };
        edit(&s, second, "25");
        let replies = if epoch == 2 {
            metadata(serde_json::json!([0]))
        } else {
            vec![]
        };
        s.sync_apply_checkpoint(HOME.into(), request.ticket, replies, fixture("bytes"), 3)
            .unwrap();
        s.sync_disconnect().unwrap();
        assert_eq!(s.save_report().unwrap().unwrap().outbox, 2);
        s.close();
        drop(s);
        let host = host.restart();
        let s = open(&host, EngineKind::Jadawel);
        assert_eq!(s.edit_block(cell).unwrap().text, "17");
        assert_eq!(s.edit_block(second).unwrap().text, "25");
        converge(&s, epoch, 2);
    }
}

#[test]
fn invalid_reset_or_stale_completion_never_replaces_the_journal() {
    let host = Host::new(true);
    let s = open(&host, EngineKind::Nosos);
    let target = s
        .edit_blocks(0, 20)
        .unwrap()
        .into_iter()
        .find(|b| b.text.len() > 3)
        .unwrap()
        .target;
    edit(&s, target, "offline ");
    s.sync_connect(HOME.into(), 1).unwrap();
    let request = s
        .sync_receive(fixture("reset"), 2)
        .unwrap()
        .recovery
        .unwrap();
    let apply = |host: &str, receipts, body| {
        s.sync_apply_checkpoint(host.into(), request.ticket, metadata(receipts), body, 4)
    };
    assert_eq!(
        apply(
            "us.maktab.hamzalabs.dev",
            serde_json::json!([0]),
            fixture("bytes")
        ),
        Err(MobileError::PermissionLost)
    );
    assert!(apply(HOME, serde_json::json!([]), fixture("bytes")).is_err());
    let mut corrupt = fixture("bytes");
    corrupt[0] ^= 1;
    assert!(apply(HOME, serde_json::json!([0]), corrupt).is_err());
    s.sync_disconnect().unwrap();
    assert_eq!(
        apply(HOME, serde_json::json!([0]), fixture("bytes")),
        Err(MobileError::Stale)
    );
    assert_eq!(s.save_report().unwrap().unwrap().outbox, 1);
    assert!(s.edit_block(target).unwrap().text.starts_with("offline "));
}

#[test]
fn reset_from_welcome_replays_ink_only_once() {
    use maktab_mobile::ink::{InkFitter, InkSample};
    let host = Host::new(true);
    let s = open(&host, EngineKind::Wathaeq);
    support::settled(&s);
    let fitter = InkFitter::new(0.25, 2.0, 0x7c3aed).unwrap();
    fitter
        .append(
            (0..=20u16)
                .map(|n| InkSample {
                    x: 50.0 + f32::from(n),
                    y: 60.0,
                    pressure: 0.3,
                    tilt: 0.2,
                    timestamp_ms: u64::from(n) * 4,
                })
                .collect(),
        )
        .unwrap();
    let id = "6f1c0f5e-9f0e-4b53-8f0a-111111111111";
    s.commit_ink_stroke(0, id.into(), fitter.finish().unwrap())
        .unwrap();
    s.sync_connect(HOME.into(), 1).unwrap();
    let ticket = s
        .sync_receive(fixture("welcome2"), 2)
        .unwrap()
        .recovery
        .unwrap()
        .ticket;
    s.sync_apply_checkpoint(
        HOME.into(),
        ticket,
        metadata(serde_json::json!([0])),
        fixture("bytes"),
        3,
    )
    .unwrap();
    s.sync_disconnect().unwrap();
    converge(&s, 2, 1);
    assert_eq!(s.ink_strokes(0).unwrap()[0].id, id);
    assert_eq!(s.ink_strokes(0).unwrap().len(), 1);
}

fn assert_reset_finished(s: &MobileSession) {
    s.sync_disconnect().unwrap();
    let report = s.save_report().unwrap().unwrap();
    assert_eq!(report.outbox, 0);
    assert_eq!(report.label_en, "Saved on device");
    assert!(!report.synced);
    converge(s, 2, 0);
}

#[test]
fn empty_outbox_leaves_recovery_on_disconnect() {
    let host = Host::new(true);
    let s = open(&host, EngineKind::Nosos);
    s.sync_connect(HOME.into(), 1).unwrap();
    let plan = s
        .sync_receive(fixture("reset"), 2)
        .unwrap()
        .recovery
        .unwrap();
    s.sync_apply_checkpoint(
        HOME.into(),
        plan.ticket,
        metadata(serde_json::json!([])),
        fixture("bytes"),
        3,
    )
    .unwrap();
    assert_reset_finished(&s);
}

#[test]
fn receipt_and_covering_checkpoint_finish_recovery_without_resending() {
    use maktab_collab::engine::{EngineCapabilities, EngineConfig};
    use maktab_protocol::collab::{Codec, Cut, Digest, PeerId, COLLAB_SCHEMA_VERSION};
    use maktab_protocol::mobile::RecoveryPage;
    let host = Host::new(true);
    let s = open(&host, EngineKind::Jadawel);
    let cell = EditTarget::Cell {
        sheet: 0,
        row: 200,
        col: 1,
    };
    edit(&s, cell, "17");

    // Simulate an accepted edit whose ACK never reached the phone.
    s.sync_connect(HOME.into(), 1).unwrap();
    let mut welcome = decode_frame(&fixture("welcome1"), None).unwrap();
    let doc = welcome.header.doc_id;
    let FrameBody::Welcome(w) = &mut welcome.body else {
        panic!()
    };
    w.head_lsn = 0;
    w.floor_lsn = 0;
    let sent = s
        .sync_receive(encode_frame(doc, 1, 1, &welcome.body).unwrap(), 2)
        .unwrap()
        .send;
    let FrameBody::Update(raw) = decode_frame(&sent[1], Some(doc)).unwrap().body else {
        panic!()
    };
    s.sync_disconnect().unwrap();
    let mut server = maktab_collab::open_engine(
        EngineConfig {
            doc_id: doc,
            codec: Codec::LoroV1,
            schema: COLLAB_SCHEMA_VERSION,
            epoch: 1,
            peer: PeerId(1),
            manifest: Digest([7; 32]),
        },
        EngineCapabilities {
            loro_enabled: true,
            yrs_enabled: false,
        },
    )
    .unwrap();
    assert!(!server.import(&raw).unwrap().pending);
    let cp = server.checkpoint(Cut::Full).unwrap();
    let FrameBody::Snapshot(mut snap) =
        decode_frame(&fixture("snapshot2"), Some(doc)).unwrap().body
    else {
        panic!()
    };
    snap.stamp = cp.at;
    snap.stamp.epoch = 2;
    snap.manifest = cp.manifest;
    snap.size = cp.snapshot.len() as u64;
    snap.digest = Digest(maktab_crypto::sha256(&cp.snapshot));
    let frame = encode_frame(doc, 2, 1, &FrameBody::Snapshot(snap)).unwrap();
    let page = RecoveryPage {
        snapshot: maktab_crypto::base64url_encode(&frame),
        receipts: vec![5],
    };
    s.sync_connect(HOME.into(), 3).unwrap();
    let plan = s
        .sync_receive(fixture("reset"), 4)
        .unwrap()
        .recovery
        .unwrap();
    s.sync_apply_checkpoint(
        HOME.into(),
        plan.ticket,
        vec![serde_json::to_vec(&page).unwrap()],
        cp.snapshot,
        5,
    )
    .unwrap();
    assert_reset_finished(&s);
    assert_eq!(s.edit_block(cell).unwrap().text, "17");
}
