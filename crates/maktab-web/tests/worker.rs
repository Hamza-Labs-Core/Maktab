//! S01-02 shell side: the worker supervisor driven against the real dispatcher, the
//! font pack cache, the recovery journal and the frame ledger.
//!
//! Every fixture is synthetic. The supervisor and the loader are sans-I/O, so this
//! file plays the host: it "spawns" a dispatcher per generation and delivers posts.
#![cfg(not(target_arch = "wasm32"))]

#[path = "../../maktab-wasm/tests/support/mod.rs"]
mod support;

// Each binary uses a different subset of the shared fixtures.
#[allow(dead_code, unused_imports)]
mod shared {
    include!("shared/worker.rs");
}
use maktab_protocol::web::frame::{Op, ParagraphFormat, SpanChange, SpanEdit};
use maktab_protocol::web::line::LineAsk;
use maktab_protocol::web::scene::{
    text_sum, SceneOp, SceneRequest, SceneTarget, TextPlace, TypeJoin, TypedText,
};
use maktab_web::supervisor::{EDIT_WATCHDOG_MS_PER_KB, MAX_UNDRAWN_EDITS};
use shared::*;

#[test]
fn a_blank_document_boots_installs_fonts_opens_and_presents_one_frame() {
    let mut rig = Rig::new(WebEngine::Nosos);
    let actions = rig.sup.set_viewport(view(320, 96));
    rig.run(actions);
    assert!(
        rig.posts.is_empty(),
        "nothing is sent before a worker exists"
    );

    let actions = rig.sup.start(DocSource::Blank { rtl: true });
    rig.run(actions);

    assert_eq!(rig.sup.stage(), Stage::Ready);
    assert_eq!(rig.spawned, [1]);
    assert_eq!(rig.pack_requests, [PackId::Base]);
    assert_eq!(
        rig.statuses,
        [
            EngineStatus::LoadingFonts,
            EngineStatus::Opening,
            EngineStatus::Ready
        ]
    );
    // Handshake first, then the pack, then the document. Only the pack is transferred.
    let kinds: Vec<&str> = rig
        .posts
        .iter()
        .map(|(request, _)| request.name())
        .collect();
    assert_eq!(kinds[..3], ["hello", "install", "new"]);
    assert_eq!(
        rig.posts.iter().filter(|(_, attached)| *attached).count(),
        1
    );
    let caps = rig.sup.caps().unwrap();
    assert_eq!(caps.engine, WebEngine::Nosos);
    assert_eq!(caps.pixel, PixelMode::StraightRgba8);

    assert_eq!(rig.drawn.len(), 1);
    let (frame, dx, dy) = rig.drawn[0];
    assert_eq!((frame.w, frame.h, dx, dy), (320, 96, 0, 0));
    assert_eq!(rig.sup.ledger().presented(), 1);
    assert_eq!(rig.sup.ledger().live(), 0);
    assert_eq!(rig.dispatcher().live_leases(), 0, "the lease was returned");
    assert!(rig.patches >= 1, "semantics are described once ready");
}

#[test]
fn a_bitmap_capable_pair_negotiates_bitmap_frames() {
    let mut rig = Rig::new(WebEngine::Nosos);
    rig.bitmap = true;
    rig.sup = WorkerSupervisor::new(
        WebEngine::Nosos,
        WORKER_PATH.to_owned(),
        vec![rig.base.key],
        SESSION,
        true,
    );
    let actions = rig.sup.set_viewport(view(64, 32));
    rig.run(actions);
    let actions = rig.sup.start(DocSource::Blank { rtl: false });
    rig.run(actions);
    assert_eq!(rig.sup.caps().unwrap().pixel, PixelMode::Bitmap);
    assert_eq!(rig.drawn.len(), 1);
    assert_eq!(rig.drawn[0].0.mode, PixelMode::Bitmap);
}

#[test]
fn an_opened_file_is_transferred_as_a_copy_and_kept_for_recovery() {
    let mut rig = Rig::new(WebEngine::Nosos);
    let bytes: Rc<[u8]> = Rc::from(format!("{SENTINEL}\nسطر").as_bytes());
    let actions = rig.sup.start(DocSource::Bytes {
        format: LocalFormat::PlainText,
        bytes: bytes.clone(),
    });
    rig.run(actions);
    assert_eq!(rig.sup.stage(), Stage::Ready);
    assert!(rig.sup.meta().unwrap().editable);
    assert!(matches!(
        rig.posts[2],
        (
            Request::Open {
                format: LocalFormat::PlainText,
                ..
            },
            true
        )
    ));

    rig.fault(Fault::WorkerError);
    assert_eq!(rig.sup.stage(), Stage::Ready);
    assert_eq!(rig.spawned, [1, 2]);
    // The retained original is still whole after the first worker consumed its copy.
    assert_eq!(&*bytes, format!("{SENTINEL}\nسطر").as_bytes());
    let bundle = rig.sup.recovery_copy().unwrap();
    assert!(bundle
        .windows(SENTINEL.len())
        .any(|window| window == SENTINEL.as_bytes()));
}

#[test]
fn only_one_edit_is_outstanding_and_acknowledgements_arrive_in_order() {
    let mut rig = Rig::ready();
    rig.hold = true;
    rig.edit(insert(0, "a"));
    rig.edit(insert(1, "b"));
    rig.edit(insert(2, "c"));
    let held_applies = rig
        .held
        .iter()
        .filter(|action| {
            matches!(action, HostAction::Post { header, .. }
                if matches!(Envelope::<Request>::decode(header).unwrap().body, Request::Apply(_)))
        })
        .count();
    assert_eq!(
        held_applies, 1,
        "later edits wait for the first acknowledgement"
    );
    assert!(rig.sup.has_edit_in_flight());
    assert_eq!(rig.sup.rev(), 0);

    rig.release();
    assert_eq!(rig.applies(), 3);
    assert_eq!(rig.sup.rev(), 3);
    assert_eq!(rig.sup.journal().len(), 3);
    let revisions: Vec<u32> = rig
        .sup
        .journal()
        .entries()
        .iter()
        .map(|entry| entry.next)
        .collect();
    assert_eq!(revisions, [1, 2, 3]);
    assert_eq!(
        rig.dispatcher().document().fingerprint(),
        Some(rig.sup.fingerprint())
    );
    assert!(!rig.sup.has_edit_in_flight());
}

#[test]
fn a_trap_after_acknowledgement_restarts_once_and_replays_to_the_same_state() {
    let mut rig = Rig::ready();
    rig.edit(insert(0, "مرحبا"));
    rig.edit(insert(0, "A12 "));
    let (rev, fingerprint) = (rig.sup.rev(), rig.sup.fingerprint());
    assert_eq!(rev, 2);

    rig.fault(Fault::WorkerError);

    assert_eq!(rig.spawned, [1, 2]);
    assert_eq!(rig.terminated, [1]);
    assert_eq!(rig.sup.generation(), 2);
    assert_eq!(rig.sup.stage(), Stage::Ready);
    assert_eq!(rig.sup.rev(), rev);
    assert_eq!(rig.sup.fingerprint(), fingerprint);
    assert_eq!(rig.dispatcher().document().fingerprint(), Some(fingerprint));
    assert_eq!(rig.dispatcher().rev(), rev);
    assert!(rig.sup.drafts().is_empty());
    assert!(rig.statuses.contains(&EngineStatus::Recovering));
    assert_eq!(rig.statuses.last(), Some(&EngineStatus::Ready));

    // Editing continues on the recovered state.
    rig.edit(insert(0, "x"));
    assert_eq!(rig.sup.rev(), 3);
}

#[test]
fn a_trap_before_acknowledgement_keeps_the_edit_as_a_pending_draft() {
    let mut rig = Rig::ready();
    rig.hold = true;
    rig.edit(insert(0, "draft"));
    rig.edit(insert(5, " more"));
    rig.hold = false;
    rig.held.clear();

    rig.fault(Fault::WorkerError);

    assert_eq!(rig.sup.stage(), Stage::Ready);
    assert_eq!(rig.sup.rev(), 0, "an unacknowledged edit is never replayed");
    assert!(rig.sup.journal().is_empty());
    assert_eq!(rig.sup.journal().remaining(), JOURNAL_CAP_BYTES);
    assert_eq!(rig.sup.drafts().len(), 2);
    // New edits wait until the drafts are retried or discarded, so order is kept.
    assert_eq!(rig.sup.edit(insert(0, "z")), Err(WebErrorCode::Conflict));

    let actions = rig.sup.retry_drafts();
    rig.run(actions);
    assert!(rig.sup.drafts().is_empty());
    assert_eq!(rig.sup.rev(), 2);
    assert_eq!(rig.sup.journal().len(), 2);
}

#[test]
fn drafts_recovered_while_the_new_worker_starts_are_sent_once_it_is_ready() {
    let mut rig = Rig::ready();
    rig.hold = true;
    rig.edit(insert(0, "draft"));
    rig.hold = false;
    rig.held.clear();

    let restart = rig.sup.fault(rig.sup.generation(), Fault::WorkerError);
    assert_ne!(rig.sup.stage(), Stage::Ready);
    assert_eq!(rig.sup.drafts().len(), 1);
    // The user presses "Recover edits" at once.
    let recover = rig.sup.retry_drafts();
    assert!(rig.sup.drafts().is_empty());
    rig.run(restart);
    rig.run(recover);
    assert_eq!(rig.sup.stage(), Stage::Ready);
    assert_eq!(rig.sup.rev(), 1);
    assert_eq!(rig.dispatcher().rev(), 1);
    assert_eq!(rig.sup.journal().len(), 1);
}

#[test]
fn an_ambiguous_acknowledgement_is_never_applied_twice() {
    let mut rig = Rig::ready();
    rig.drop_replies = true;
    rig.edit(insert(0, "once"));
    // The worker committed the edit, but the shell never heard back.
    assert_eq!(rig.dispatcher().rev(), 1);
    assert_eq!(rig.sup.rev(), 0);
    rig.drop_replies = false;

    rig.fault(Fault::Watchdog);
    assert_eq!(rig.sup.stage(), Stage::Ready);
    assert_eq!(
        rig.dispatcher().rev(),
        0,
        "the new worker starts from the original"
    );
    assert_eq!(rig.sup.drafts().len(), 1);

    let actions = rig.sup.retry_drafts();
    rig.run(actions);
    assert_eq!(rig.sup.rev(), 1);
    assert_eq!(rig.dispatcher().rev(), 1);
    assert_eq!(rig.sup.journal().len(), 1);
}

#[test]
fn a_second_fault_in_the_same_episode_stops_and_waits_for_an_explicit_retry() {
    let mut rig = Rig::ready();
    rig.edit(insert(0, "kept"));
    let fingerprint = rig.sup.fingerprint();

    rig.fault(Fault::WorkerError);
    assert_eq!(rig.sup.stage(), Stage::Ready);
    rig.fault(Fault::WorkerError);

    assert_eq!(rig.sup.stage(), Stage::Failed);
    assert_eq!(rig.sup.status(), EngineStatus::Stopped(WebErrorCode::Trap));
    assert_eq!(rig.spawned, [1, 2], "no restart loop");
    assert_eq!(rig.terminated, [1, 2]);
    assert!(rig.worker.is_none());
    assert_eq!(rig.sup.journal().len(), 1, "acknowledged edits are kept");
    assert_eq!(rig.sup.edit(insert(0, "no")), Err(WebErrorCode::Conflict));

    let actions = rig.sup.retry();
    rig.run(actions);
    assert_eq!(rig.spawned, [1, 2, 3]);
    assert_eq!(rig.sup.stage(), Stage::Ready);
    assert_eq!(rig.sup.fingerprint(), fingerprint);
}

#[test]
fn an_acknowledged_edit_ends_the_fault_episode() {
    let mut rig = Rig::ready();
    rig.fault(Fault::WorkerError);
    rig.edit(insert(0, "progress"));
    rig.fault(Fault::WorkerError);
    assert_eq!(rig.sup.stage(), Stage::Ready);
    assert_eq!(rig.spawned, [1, 2, 3]);
    assert_eq!(rig.sup.rev(), 1);

    // The restart budget is bounded: after it is used up, even a fresh episode stops
    // and waits for an explicit retry.
    assert_eq!(MAX_AUTO_RESTARTS, 2);
    rig.edit(insert(0, "more"));
    rig.fault(Fault::WorkerError);
    assert_eq!(rig.sup.stage(), Stage::Failed);
    assert_eq!(rig.spawned, [1, 2, 3]);
    let actions = rig.sup.retry();
    rig.run(actions);
    assert_eq!(rig.sup.stage(), Stage::Ready);
    assert_eq!(rig.sup.rev(), 2);
    rig.fault(Fault::WorkerError);
    assert_eq!(rig.sup.stage(), Stage::Ready, "a retry renews the budget");
}

#[test]
fn a_worker_that_traps_on_its_second_tile_stops_instead_of_looping() {
    let mut rig = Rig::ready();
    rig.trap_on_paint = Some(2);
    // Two tiles: one full 4 MP tile and one more row.
    let actions = rig.sup.set_viewport(view(2048, 2049));
    rig.run(actions);

    assert_eq!(rig.sup.stage(), Stage::Failed);
    assert_eq!(rig.sup.status(), EngineStatus::Stopped(WebErrorCode::Trap));
    assert_eq!(rig.spawned, [1, 2], "one automatic restart, then stop");
    assert_eq!(
        rig.drawn.len(),
        2,
        "each generation presented its first tile before it trapped"
    );
}

#[test]
fn a_presented_frame_does_not_end_the_fault_episode() {
    let mut rig = Rig::ready();
    let actions = rig.sup.set_viewport(view(64, 32));
    rig.run(actions);
    rig.fault(Fault::WorkerError);
    assert_eq!(rig.sup.stage(), Stage::Ready);
    assert_eq!(rig.drawn.len(), 2, "the recovered worker repainted");
    rig.fault(Fault::WorkerError);
    assert_eq!(rig.sup.stage(), Stage::Failed);
    assert_eq!(rig.spawned, [1, 2]);
}

#[test]
fn an_oversized_text_edit_is_refused_whole_or_sent_as_bounded_parts() {
    let mut rig = Rig::new(WebEngine::Nosos);
    let actions = rig.sup.start(DocSource::Bytes {
        format: LocalFormat::PlainText,
        bytes: Rc::from("one".as_bytes()),
    });
    rig.run(actions);
    // Two bytes per character, two bytes over the per-command limit.
    let big = "ع".repeat(MAX_COMMAND_TEXT_BYTES / 2 + 1);
    let before = rig.applies();
    assert_eq!(rig.sup.edit(insert(3, &big)), Err(WebErrorCode::Limit));
    assert_eq!(
        rig.applies(),
        before,
        "nothing oversized reaches the worker"
    );
    assert!(rig.sup.is_settled());

    let parts = split_text_edit(
        TextEdit {
            block: 0,
            start: 1,
            end: 3,
            text: big.clone(),
        },
        MAX_COMMAND_TEXT_BYTES,
    );
    assert_eq!(parts.len(), 2);
    assert!(parts
        .iter()
        .all(|part| part.text.len() <= MAX_COMMAND_TEXT_BYTES));
    assert_eq!((parts[0].start, parts[0].end), (1, 3));
    assert_eq!(parts[1].start as usize, 1 + parts[0].text.len());
    assert_eq!(parts[1].start, parts[1].end);
    let joined: String = parts.iter().map(|part| part.text.as_str()).collect();
    assert_eq!(joined, big);
    // An odd limit never cuts a character in half.
    let odd = split_text_edit(
        TextEdit {
            block: 0,
            start: 0,
            end: 0,
            text: "عربي".to_owned(),
        },
        5,
    );
    let lengths: Vec<usize> = odd.iter().map(|part| part.text.len()).collect();
    assert_eq!(lengths, [4, 4]);
    // A small edit stays one edit.
    let Command::Text(small) = insert(0, "x") else {
        unreachable!()
    };
    assert_eq!(split_text_edit(small.clone(), 5), [small]);

    // The parts are queued together and acknowledged in order.
    let commands: Vec<Command> = parts.into_iter().map(Command::Text).collect();
    let actions = rig.sup.edit_all(commands).unwrap();
    rig.run(actions);
    assert!(rig.rejected.is_empty());
    assert_eq!(rig.sup.rev(), 2);
    assert!(rig.sup.is_settled());
    let actions = rig.sup.export(LocalFormat::PlainText).unwrap();
    rig.run(actions);
    assert_eq!(rig.exported, [format!("o{big}").into_bytes()]);

    // A group that does not fit is refused whole.
    let too_many = vec![insert(0, "x"); 65];
    assert_eq!(rig.sup.edit_all(too_many), Err(WebErrorCode::Limit));
    assert!(rig.sup.is_settled());
}

#[test]
fn a_checkpoint_reopens_from_the_shell_text_with_an_empty_journal() {
    let mut rig = Rig::ready();
    rig.edit(insert(0, "kept"));
    // The shell can always tell what text the worker holds from the journal.
    assert_eq!(replay_text("", rig.sup.journal()).as_deref(), Some("kept"));
    assert_eq!(
        replay_text("ab", rig.sup.journal()).as_deref(),
        Some("keptab")
    );
    // An edit is still in flight when the checkpoint is taken. Its text is already
    // part of the shell text the checkpoint reopens from.
    rig.hold = true;
    rig.edit(insert(4, "!"));
    assert!(!rig.sup.is_idle());
    assert_eq!(rig.sup.journal().len(), 1);
    rig.hold = false;
    rig.held.clear();

    let source = DocSource::Bytes {
        format: LocalFormat::PlainText,
        bytes: Rc::from("kept!".as_bytes()),
    };
    let actions = rig.sup.start(source);
    rig.run(actions);
    assert_eq!(rig.sup.stage(), Stage::Ready);
    assert_eq!(rig.sup.generation(), 2);
    assert_eq!(rig.sup.rev(), 0);
    assert!(rig.sup.is_settled());
    assert!(rig.sup.journal().is_empty());
    assert_eq!(rig.sup.journal().remaining(), JOURNAL_CAP_BYTES);
    let actions = rig.sup.export(LocalFormat::PlainText).unwrap();
    rig.run(actions);
    assert_eq!(rig.exported, [b"kept!".to_vec()]);

    // Pending drafts can be dropped instead of sent again.
    rig.hold = true;
    rig.edit(insert(5, "?"));
    rig.hold = false;
    rig.held.clear();
    rig.fault(Fault::WorkerError);
    assert_eq!(rig.sup.drafts().len(), 1);
    rig.sup.discard_drafts();
    assert!(rig.sup.is_settled());
    rig.edit(insert(0, "new "));
    assert_eq!(rig.sup.rev(), 1);
}

#[test]
fn a_recovery_copy_includes_text_that_was_never_sent() {
    let mut rig = Rig::new(WebEngine::Nosos);
    let actions = rig.sup.start(DocSource::Bytes {
        format: LocalFormat::PlainText,
        bytes: Rc::from("one".as_bytes()),
    });
    rig.run(actions);
    rig.edit(insert(3, " two"));
    // A draft: sent, then lost with the worker.
    rig.hold = true;
    rig.edit(insert(7, " three"));
    rig.hold = false;
    rig.held.clear();
    rig.fault(Fault::WorkerError);
    assert_eq!(rig.sup.drafts().len(), 1);

    let handed = replay_text("one", rig.sup.journal())
        .and_then(|text| apply_text_ops(text, rig.sup.drafts()));
    assert_eq!(handed.as_deref(), Some("one two three"));
    // The shell text moved on, but the edit was never queued.
    let unsent = diff_edit("one two three", "one two three UNSENT_TAIL", 0).unwrap();

    let plain = rig.sup.recovery_copy().unwrap();
    assert_eq!(rig.sup.recovery_copy_with(None).unwrap(), plain);
    let has = |bundle: &[u8], needle: &str| {
        bundle
            .windows(needle.len())
            .any(|window| window == needle.as_bytes())
    };
    assert!(has(&plain, " three"));
    assert!(!has(&plain, "UNSENT_TAIL"));

    let full = rig.sup.recovery_copy_with(Some(unsent)).unwrap();
    assert!(has(&full, " three"));
    assert!(has(&full, "UNSENT_TAIL"));
    let header: serde_json::Value =
        serde_json::from_slice(&full[..full.iter().position(|b| *b == b'\n').unwrap()]).unwrap();
    assert_eq!(header["acknowledged"], 1);
    assert_eq!(header["pending"], 2);
    // The unsent edit comes after the draft, and taking the copy changes nothing.
    let at = |needle: &str| {
        full.windows(needle.len())
            .position(|window| window == needle.as_bytes())
            .unwrap()
    };
    assert!(at("UNSENT_TAIL") > at(" three"));
    assert_eq!(rig.sup.drafts().len(), 1);
    assert_eq!(rig.sup.recovery_copy().unwrap(), plain);
}

#[test]
fn a_trap_during_replay_stops_without_looping() {
    let mut rig = Rig::ready();
    rig.edit(insert(0, "kept"));
    rig.hold = true;
    rig.fault(Fault::WorkerError);
    assert_eq!(rig.sup.generation(), 2);
    assert_ne!(rig.sup.stage(), Stage::Ready);

    rig.fault(Fault::WorkerError);
    assert_eq!(rig.sup.stage(), Stage::Failed);
    assert_eq!(rig.spawned, [1, 2]);
    assert_eq!(rig.sup.journal().len(), 1);
    assert!(rig.sup.recovery_copy().is_some());
}

#[test]
fn a_replay_that_does_not_reproduce_the_acknowledged_state_is_refused() {
    let mut rig = Rig::ready();
    rig.edit(insert(0, "kept"));
    rig.tamper = true;
    rig.fault(Fault::WorkerError);

    assert_eq!(rig.sup.stage(), Stage::Failed);
    assert_eq!(
        rig.sup.status(),
        EngineStatus::Stopped(WebErrorCode::Conflict)
    );
    assert!(rig.worker.is_none(), "a diverged worker is terminated");
    assert_eq!(rig.sup.journal().len(), 1);
}

#[test]
fn the_watchdog_restarts_a_silent_worker_and_ignores_answered_requests() {
    let mut rig = Rig::ready();
    rig.edit(insert(0, "a"));
    let (generation, answered, ms) = *rig.watches.last().unwrap();
    assert_eq!(ms, EDIT_WATCHDOG_MS);
    // The request was answered, so its timer does nothing when it fires.
    assert!(rig.sup.timed_out(SESSION, generation, answered).is_empty());
    assert_eq!(rig.spawned, [1]);

    rig.drop_replies = true;
    rig.edit(insert(1, "b"));
    rig.drop_replies = false;
    let (generation, silent, _) = *rig.watches.last().unwrap();

    // A hidden tab is throttled: the timer is re-armed instead of killing the worker.
    let actions = rig.sup.set_visible(false);
    rig.run(actions);
    let rearmed = rig.sup.timed_out(SESSION, generation, silent);
    assert_eq!(
        rearmed,
        [HostAction::Watch {
            generation,
            request: silent,
            ms: EDIT_WATCHDOG_MS
        }]
    );
    let actions = rig.sup.set_visible(true);
    rig.run(actions);

    let actions = rig.sup.timed_out(SESSION, generation, silent);
    rig.run(actions);
    assert_eq!(rig.spawned, [1, 2]);
    assert_eq!(rig.sup.stage(), Stage::Ready);
    assert_eq!(rig.sup.rev(), 1);
    assert_eq!(rig.sup.drafts().len(), 1);
    // A timer of the old generation is ignored.
    assert!(rig.sup.timed_out(SESSION, generation, silent).is_empty());
}

#[test]
fn a_timer_of_the_document_closed_before_does_not_restart_the_next_one() {
    let mut rig = Rig::ready();
    rig.drop_replies = true;
    rig.edit(insert(0, "a"));
    rig.drop_replies = false;
    let (generation, request, _) = *rig.watches.last().unwrap();

    // The same generation and request numbers, waiting for an answer in this session.
    let mut previous = SESSION;
    previous[0] ^= 1;
    assert!(rig.sup.timed_out(previous, generation, request).is_empty());
    assert_eq!(rig.sup.stage(), Stage::Ready);
    assert!(rig.sup.has_edit_in_flight());
    assert!(!rig.sup.timed_out(SESSION, generation, request).is_empty());
}

#[test]
fn a_worker_that_never_boots_trips_the_boot_watchdog() {
    let mut rig = Rig::new(WebEngine::Nosos);
    rig.hold = true;
    let actions = rig.sup.start(DocSource::Blank { rtl: false });
    rig.run(actions);
    let (generation, request, _) = rig.watches[0];
    assert_eq!((generation, request), (1, 0));
    let actions = rig.sup.timed_out(SESSION, generation, request);
    rig.run(actions);
    assert_eq!(rig.spawned, [1, 2]);
    let actions = rig.sup.timed_out(SESSION, 2, 0);
    rig.run(actions);
    assert_eq!(rig.sup.stage(), Stage::Failed);
    assert_eq!(
        rig.sup.status(),
        EngineStatus::Stopped(WebErrorCode::TimedOut)
    );
}

#[test]
fn replies_of_a_stale_generation_or_a_foreign_session_are_closed_and_ignored() {
    let mut rig = Rig::ready();
    rig.edit(insert(0, "a"));
    rig.fault(Fault::WorkerError);
    let before = (rig.sup.rev(), rig.sup.fingerprint(), rig.sup.outstanding());

    let frame = Reply::Frame(FrameMeta {
        lease: 9,
        x: 0,
        y: 0,
        w: 4,
        h: 4,
        stride: 16,
        partial: false,
        mode: PixelMode::Bitmap,
    });
    let envelope = |session: [u8; 16], generation: u32| Envelope {
        v: PROTOCOL_VERSION,
        session,
        generation,
        request: 1,
        rev: 0,
        view: 0,
        body: frame.clone(),
    };
    // Posted by the terminated worker before it died.
    let stale = envelope(SESSION, 1).encode().unwrap();
    assert_eq!(
        rig.sup.reply(1, &stale, Arrived::Bitmap),
        [HostAction::Discard]
    );
    // Addressed to the live generation, but stamped with the old one.
    assert_eq!(
        rig.sup.reply(2, &stale, Arrived::Bitmap),
        [HostAction::Discard]
    );
    let foreign = envelope([9; 16], 2).encode().unwrap();
    assert_eq!(
        rig.sup.reply(2, &foreign, Arrived::Bitmap),
        [HostAction::Discard]
    );

    assert_eq!(rig.sup.generation(), 2);
    assert_eq!(rig.sup.stage(), Stage::Ready);
    assert_eq!(
        before,
        (rig.sup.rev(), rig.sup.fingerprint(), rig.sup.outstanding())
    );
}

#[test]
fn a_garbled_reply_or_a_wrong_attachment_invalidates_the_generation() {
    let mut rig = Rig::ready();
    let actions = rig.sup.reply(1, SENTINEL.as_bytes(), Arrived::None);
    rig.run(actions);
    assert_eq!(rig.spawned, [1, 2], "an undecodable header is a fault");
    assert_eq!(rig.sup.stage(), Stage::Ready);

    // A frame header without its attachment, on a fresh episode.
    rig.edit(insert(0, "a"));
    rig.hold = true;
    let actions = rig.sup.set_viewport(view(8, 8));
    rig.run(actions);
    let paint = rig
        .held
        .iter()
        .find_map(|action| match action {
            HostAction::Post { header, .. } => {
                let envelope = Envelope::<Request>::decode(header).unwrap();
                matches!(envelope.body, Request::Paint(_)).then_some(envelope)
            }
            _ => None,
        })
        .expect("a paint was requested");
    let reply = paint
        .head()
        .with(Reply::Frame(FrameMeta {
            lease: 1,
            x: 0,
            y: 0,
            w: 8,
            h: 8,
            stride: 32,
            partial: false,
            mode: PixelMode::StraightRgba8,
        }))
        .encode()
        .unwrap();
    rig.hold = false;
    rig.held.clear();
    let actions = rig.sup.reply(2, &reply, Arrived::None);
    rig.run(actions);
    assert_eq!(rig.spawned, [1, 2, 3]);
    // The forged frame was never drawn. The recovered worker painted the view itself.
    assert_eq!(rig.drawn.len(), 1);
    assert_eq!(rig.sup.ledger().presented(), 1);
}

#[test]
fn a_trap_while_exporting_fails_the_export_and_recovers() {
    let mut rig = Rig::ready();
    rig.edit(insert(0, "saved"));
    let actions = rig.sup.export(LocalFormat::Docx).unwrap();
    rig.run(actions);
    assert_eq!(rig.export_failed, [WebErrorCode::UnsafeExport]);

    rig.hold = true;
    let actions = rig.sup.export(LocalFormat::Docx).unwrap();
    rig.run(actions);
    rig.hold = false;
    rig.held.clear();
    rig.fault(Fault::WorkerError);
    assert_eq!(
        rig.export_failed,
        [WebErrorCode::UnsafeExport, WebErrorCode::Trap]
    );
    assert_eq!(rig.sup.stage(), Stage::Ready);
    assert_eq!(rig.sup.rev(), 1);
}

#[test]
fn a_text_document_exports_its_bytes_as_one_transferred_buffer() {
    let mut rig = Rig::new(WebEngine::Nosos);
    let actions = rig.sup.start(DocSource::Bytes {
        format: LocalFormat::PlainText,
        bytes: Rc::from("one".as_bytes()),
    });
    rig.run(actions);
    rig.edit(insert(3, " two"));
    let actions = rig.sup.export(LocalFormat::PlainText).unwrap();
    rig.run(actions);
    assert_eq!(rig.exported, [b"one two".to_vec()]);
}

fn bullets() -> Command {
    Command::Span(SpanEdit {
        from: (0, 0),
        to: (0, 0),
        change: SpanChange::Paragraph(ParagraphFormat::Bullets),
    })
}

/// A worker of this release that was built before paragraphs could be set still opens and edits
/// documents. It is only never asked to set one.
#[test]
fn a_worker_from_before_paragraphs_were_set_is_used_without_it() {
    let rig = Rig::ready();
    assert!(rig.sup.sets_paragraphs());
    assert_eq!(
        rig.posts
            .iter()
            .filter(|(post, _)| post.name() == "hello")
            .count(),
        1
    );

    let mut rig = Rig::new(WebEngine::Nosos);
    rig.no_paragraphs = true;
    let actions = rig.sup.start(DocSource::Blank { rtl: true });
    rig.run(actions);
    assert_eq!(rig.sup.stage(), Stage::Ready);
    assert_eq!(rig.spawned, [1], "the same worker is asked again");
    let plain = release_tag(WEB_RELEASE);
    let greeted: Vec<[u8; 32]> = rig
        .posts
        .iter()
        .filter_map(|(post, _)| match post {
            Request::Hello { release, .. } => Some(*release),
            _ => None,
        })
        .collect();
    assert_eq!(greeted, [paragraphs_tag(plain), plain]);
    assert!(!rig.sup.sets_paragraphs());
    assert_eq!(rig.sup.edit(bullets()), Err(WebErrorCode::Unsupported));
    rig.edit(insert(0, "text"));
    assert_eq!(rig.sup.rev(), 1);
    // Without such an edit it can also bring the document back.
    rig.fault(Fault::WorkerError);
    assert_eq!(rig.sup.stage(), Stage::Ready);
    assert_eq!(rig.sup.rev(), 1);

    // The other engines are greeted without it.
    for engine in [WebEngine::Jadawel, WebEngine::Shara2e7] {
        let own = engine_release(engine, plain);
        let mut rig = Rig::new(engine);
        let actions = rig.sup.start(DocSource::Blank { rtl: false });
        rig.run(actions);
        assert!(matches!(rig.posts[0].0, Request::Hello { release, .. } if release == own));
        assert!(!rig.sup.sets_paragraphs());
    }
}

/// A worker of sheets of this release that does not say which results may be out of date
/// describes a sheet in a way that this shell cannot read. It never receives the document,
/// and the edits wait for one that can bring it back.
#[test]
fn a_worker_from_before_old_results_never_receives_the_sheet() {
    let mut rig = Rig::new(WebEngine::Jadawel);
    rig.no_old_results = true;
    let actions = rig.sup.start(DocSource::Bytes {
        format: LocalFormat::Xlsx,
        bytes: Rc::from(SENTINEL.as_bytes()),
    });
    rig.run(actions);
    let stopped = EngineStatus::Stopped(WebErrorCode::BadVersion);
    assert_eq!(rig.sup.status(), stopped);
    assert_eq!(rig.spawned, [1], "version skew is not retried by itself");
    let sent: Vec<&str> = rig.posts.iter().map(|(post, _)| post.name()).collect();
    assert_eq!(sent, ["hello"], "the document stays here");

    // Nothing else is wrong: a worker that knows them opens the same document.
    rig.no_old_results = false;
    let actions = rig.sup.retry();
    rig.run(actions);
    assert_eq!(rig.sup.stage(), Stage::Ready);

    // The same after a worker stopped.
    rig.no_old_results = true;
    let before = rig.posts.len();
    rig.fault(Fault::WorkerError);
    assert_eq!(rig.sup.status(), stopped);
    let sent: Vec<&str> = rig.posts[before..]
        .iter()
        .map(|(post, _)| post.name())
        .collect();
    assert_eq!(sent, ["hello"]);
    assert!(rig.sup.recovery_copy().is_some());
}

/// A document in which paragraphs were set is not given to such a worker, which could not do
/// that again. Nothing is lost: it goes on with a worker that can.
#[test]
fn set_paragraphs_are_kept_from_a_worker_that_does_not_know_them() {
    let mut rig = Rig::ready();
    rig.edit(insert(0, "text"));
    rig.hold = true;
    rig.edit(bullets());
    rig.hold = false;
    rig.held.clear();
    rig.no_paragraphs = true;
    let before = rig.posts.len();
    rig.fault(Fault::WorkerError);
    assert_eq!(
        rig.sup.status(),
        EngineStatus::Stopped(WebErrorCode::BadVersion)
    );
    let sent: Vec<&str> = rig.posts[before..]
        .iter()
        .map(|(post, _)| post.name())
        .collect();
    assert_eq!(sent, ["hello"], "the document stays here");
    assert_eq!(rig.sup.journal().len(), 1);
    assert_eq!(rig.sup.drafts().len(), 1);
    assert!(rig.sup.recovery_copy().is_some());

    rig.no_paragraphs = false;
    let actions = rig.sup.retry();
    rig.run(actions);
    assert_eq!(rig.sup.stage(), Stage::Ready);
    assert_eq!(rig.sup.rev(), 1);
    assert_eq!(rig.sup.drafts().len(), 1);
}

/// Deliver only the oldest of the posts that are held back. What follows from it is held too.
fn deliver_one(rig: &mut Rig) {
    let Some(HostAction::Post {
        generation,
        header,
        attachment,
    }) = rig.held.pop_front()
    else {
        panic!("a post is held back");
    };
    rig.deliver(generation, &header, attachment.as_deref());
}

/// The edits that were posted to workers, in order.
fn applied(rig: &Rig) -> Vec<Command> {
    let edits = rig.posts.iter().filter_map(|(post, _)| match post {
        Request::Apply(op) => Some(op.command.clone()),
        _ => None,
    });
    edits.collect()
}

/// After a crash the next worker turns out not to set paragraphs. From the moment it is greeted
/// plainly, before it has answered, no such edit is taken, and what is typed then still goes in.
/// That stays so while yet another worker starts, until one says that it sets them.
#[test]
fn no_paragraph_is_set_between_the_plain_greeting_and_its_answer() {
    let mut rig = Rig::ready();
    rig.edit(insert(0, "text"));
    rig.no_paragraphs = true;
    rig.hold = true;
    rig.fault(Fault::WorkerError);
    deliver_one(&mut rig);
    assert_eq!(rig.sup.stage(), Stage::Handshaking);
    assert_eq!(rig.held.len(), 1, "the plain greeting is on its way");
    assert!(rig.sup.caps().is_none());
    assert!(!rig.sup.sets_paragraphs(), "the toolbar says so already");
    assert_eq!(rig.sup.edit(bullets()), Err(WebErrorCode::Unsupported));
    rig.edit(insert(4, "s"));
    rig.release();
    assert_eq!(rig.sup.stage(), Stage::Ready);
    assert!(rig.sup.drafts().is_empty() && rig.sup.is_idle());
    let (first, second) = (insert(0, "text"), insert(4, "s"));
    assert_eq!(
        applied(&rig),
        [first.clone(), first.clone(), second.clone()],
        "the first again after the crash, then what was typed"
    );

    // The one after it can, which is known only once it has answered.
    rig.no_paragraphs = false;
    rig.hold = true;
    rig.fault(Fault::WorkerError);
    assert!(!rig.sup.sets_paragraphs());
    assert_eq!(rig.sup.edit(bullets()), Err(WebErrorCode::Unsupported));
    rig.release();
    assert_eq!(rig.sup.stage(), Stage::Ready);
    assert!(rig.sup.sets_paragraphs());
    rig.edit(bullets());
    let sent = applied(&rig);
    assert_eq!(sent[3..], [first, second, bullets()]);
}

/// A paragraph set before the next worker has said anything, and a letter typed behind it, wait
/// for a worker that can do both. The one that cannot gets neither them nor the document.
#[test]
fn paragraphs_set_while_a_worker_starts_wait_for_one_that_sets_them() {
    let mut rig = Rig::ready();
    rig.edit(insert(0, "text"));
    rig.no_paragraphs = true;
    rig.hold = true;
    rig.fault(Fault::WorkerError);
    rig.edit(bullets());
    rig.edit(insert(4, "s"));
    let before = rig.posts.len();
    rig.release();
    assert_eq!(
        rig.sup.status(),
        EngineStatus::Stopped(WebErrorCode::BadVersion)
    );
    let sent = rig.posts[before..].iter().map(|(post, _)| post.name());
    assert_eq!(sent.collect::<Vec<_>>(), ["hello"]);
    let kept = |rig: &Rig| -> Vec<Command> {
        let drafts = rig.sup.drafts().iter();
        drafts.map(|op| op.command.clone()).collect()
    };
    assert_eq!(kept(&rig), [bullets(), insert(4, "s")]);

    rig.no_paragraphs = false;
    let actions = rig.sup.retry();
    rig.run(actions);
    assert_eq!(rig.sup.stage(), Stage::Ready);
    assert!(rig.sup.sets_paragraphs());
    assert_eq!(
        kept(&rig),
        [bullets(), insert(4, "s")],
        "they are asked about"
    );
    let actions = rig.sup.retry_drafts();
    rig.run(actions);
    assert_eq!(
        applied(&rig)[..3],
        [insert(0, "text"), insert(0, "text"), bullets()]
    );
}

#[test]
fn a_skewed_worker_release_never_receives_the_document() {
    let mut rig = Rig::new(WebEngine::Nosos);
    rig.worker_release = "0.1.0-s01-01";
    let actions = rig.sup.start(DocSource::Bytes {
        format: LocalFormat::PlainText,
        bytes: Rc::from(SENTINEL.as_bytes()),
    });
    rig.run(actions);
    assert_eq!(rig.sup.stage(), Stage::Failed);
    assert_eq!(
        rig.sup.status(),
        EngineStatus::Stopped(WebErrorCode::BadVersion)
    );
    assert_eq!(
        rig.spawned,
        [1],
        "version skew is not retried automatically"
    );
    assert!(rig.pack_requests.is_empty());
    assert!(rig.posts.iter().all(|(_, attached)| !attached));
}

#[test]
fn a_missing_base_pack_stops_with_the_input_intact_and_can_be_retried() {
    let mut rig = Rig::new(WebEngine::Nosos);
    rig.auto_fonts = false;
    let actions = rig.sup.start(DocSource::Bytes {
        format: LocalFormat::PlainText,
        bytes: Rc::from("kept".as_bytes()),
    });
    rig.run(actions);
    assert_eq!(rig.sup.status(), EngineStatus::LoadingFonts);
    assert!(
        rig.posts.iter().all(|(_, attached)| !attached),
        "the document is not sent before fonts are installed"
    );

    let actions = rig.sup.pack_failed(PackId::Base, WebErrorCode::MissingFont);
    rig.run(actions);
    assert_eq!(rig.sup.status(), EngineStatus::FontsUnavailable);
    assert_eq!(rig.sup.stage(), Stage::Failed);
    assert_eq!(rig.spawned, [1], "a font failure is not a worker fault");

    rig.auto_fonts = true;
    let actions = rig.sup.retry();
    rig.run(actions);
    assert_eq!(rig.sup.stage(), Stage::Ready);
    let actions = rig.sup.export(LocalFormat::PlainText).unwrap();
    rig.run(actions);
    assert_eq!(rig.exported, [b"kept".to_vec()]);
}

#[test]
fn a_corrupt_pack_is_refused_by_the_worker_and_fails_closed() {
    let mut rig = Rig::new(WebEngine::Nosos);
    rig.auto_fonts = false;
    let actions = rig.sup.start(DocSource::Blank { rtl: true });
    rig.run(actions);
    let mut corrupt = rig.base.compressed.clone();
    corrupt[5] ^= 0x40;
    let actions = rig.sup.pack_loaded(PackId::Base, corrupt.into());
    rig.run(actions);
    assert_eq!(rig.sup.status(), EngineStatus::FontsUnavailable);
    assert!(!rig
        .posts
        .iter()
        .any(|(request, _)| matches!(request, Request::New { .. })));
}

#[test]
fn an_edit_that_cannot_be_journaled_is_never_sent() {
    let mut rig = Rig::new(WebEngine::Nosos);
    rig.sup = WorkerSupervisor::new(
        WebEngine::Nosos,
        WORKER_PATH.to_owned(),
        vec![rig.base.key],
        SESSION,
        false,
    )
    .with_journal(Journal::new(Journal::cost(&op(0, "ok")) + 50));
    let actions = rig.sup.start(DocSource::Blank { rtl: true });
    rig.run(actions);

    let before = rig.applies();
    assert_eq!(
        rig.sup.edit(insert(0, &"x".repeat(100))),
        Err(WebErrorCode::Limit)
    );
    assert_eq!(rig.applies(), before);
    rig.edit(insert(0, "ok"));
    assert_eq!(rig.sup.rev(), 1);
    assert!(rig.sup.journal().used() > 0);
    // A command of another engine family is refused before it is queued.
    assert_eq!(
        rig.sup
            .edit(Command::Pdf(maktab_protocol::web::frame::PdfEdit::Rotate(
                vec![maktab_protocol::web::pdf::PageSlotId([0; 16])],
                90
            ))),
        Err(WebErrorCode::Unsupported)
    );
}

#[test]
fn a_refused_edit_leaves_the_document_and_the_journal_unchanged() {
    let mut rig = Rig::ready();
    rig.edit(insert(0, "ab"));
    // Byte 9 is past the end of the block, so the worker refuses it atomically.
    rig.edit(insert(9, "x"));
    assert_eq!(rig.rejected, [WebErrorCode::Conflict]);
    assert_eq!(rig.sup.rev(), 1);
    assert_eq!(rig.sup.journal().len(), 1);
    assert!(!rig.sup.has_edit_in_flight());
    rig.edit(insert(2, "c"));
    assert_eq!(rig.sup.rev(), 2);
}

#[test]
fn a_stale_frame_is_closed_its_lease_returned_and_the_newest_view_painted() {
    let mut rig = Rig::ready();
    rig.hold = true;
    let actions = rig.sup.set_viewport(view(64, 32));
    rig.run(actions);
    let actions = rig.sup.set_viewport(view(96, 48));
    rig.run(actions);
    let actions = rig.sup.set_viewport(view(128, 64));
    rig.run(actions);
    assert!(rig.sup.is_painting());

    rig.release();

    assert!(!rig.sup.is_painting());
    assert_eq!(
        rig.discarded, 1,
        "the frame of the superseded view is closed"
    );
    assert_eq!(rig.drawn.len(), 1, "intermediate views are collapsed");
    assert_eq!((rig.drawn[0].0.w, rig.drawn[0].0.h), (128, 64));
    assert_eq!(rig.sup.ledger().presented(), 1);
    assert_eq!(rig.sup.ledger().discarded(), 1);
    assert_eq!(rig.sup.ledger().live(), 0);
    assert_eq!(rig.dispatcher().live_leases(), 0);
}

#[test]
fn a_page_drawn_while_the_next_letters_are_typed_is_shown_and_drawn_again() {
    let mut rig = Rig::ready();
    let actions = rig.sup.set_viewport(view(64, 32));
    rig.run(actions);
    let before = rig.drawn.len();
    rig.hold = true;
    for (at, letter) in ["a", "b", "c", "d"].into_iter().enumerate() {
        rig.edit(insert(at as u32, letter));
    }
    rig.release();
    // Dropped, nothing would be seen until the typing stops.
    assert_eq!(rig.discarded, 0);
    assert!(rig.drawn.len() > before);
    assert_eq!(rig.sup.rev(), 4);
    assert!(rig.sup.is_settled());
    assert_eq!(rig.dispatcher().live_leases(), 0);
}

#[test]
fn a_hidden_tab_paints_nothing_until_it_is_visible_again() {
    let mut rig = Rig::ready();
    let actions = rig.sup.set_visible(false);
    rig.run(actions);
    let actions = rig.sup.set_viewport(view(64, 32));
    rig.run(actions);
    rig.edit(insert(0, "hidden"));
    assert!(rig.drawn.is_empty());
    let actions = rig.sup.set_visible(true);
    rig.run(actions);
    assert_eq!(rig.drawn.len(), 1);
}

#[test]
fn frames_orphaned_by_a_restart_are_abandoned_not_released() {
    let mut rig = Rig::ready();
    let actions = rig.sup.set_viewport(view(64, 32));
    rig.run(actions);
    assert_eq!(rig.drawn.len(), 1);
    rig.fault(Fault::WorkerError);
    assert_eq!(rig.sup.ledger().live(), 0);
    assert_eq!(rig.drawn.len(), 2, "the recovered worker repaints the view");
    assert_eq!(rig.dispatcher().live_leases(), 0);
}

#[test]
fn closing_terminates_the_worker_and_drops_everything() {
    let mut rig = Rig::ready();
    rig.edit(insert(0, SENTINEL));
    let actions = rig.sup.close();
    rig.run(actions);
    assert_eq!(rig.sup.stage(), Stage::Idle);
    assert_eq!(rig.terminated, [1]);
    assert!(rig.worker.is_none());
    assert!(rig.sup.journal().is_empty());
    assert!(rig.sup.recovery_copy().is_none());
    assert!(rig.sup.fault(1, Fault::WorkerError).is_empty());
}

#[test]
fn text_differences_are_single_edits_on_cluster_boundaries() {
    assert_eq!(diff_edit("same", "same", 0), None);
    let edit = diff_edit("", "مرحبا", 3).unwrap();
    assert_eq!((edit.block, edit.start, edit.end), (3, 0, 0));
    assert_eq!(edit.text, "مرحبا");

    // The two strings share the first byte of a two-byte character.
    let edit = diff_edit("aب", "aت", 0).unwrap();
    assert_eq!((edit.start, edit.end, edit.text.as_str()), (1, 3, "ت"));

    let edit = diff_edit("hello world", "hello brave world", 0).unwrap();
    assert_eq!((edit.start, edit.end, edit.text.as_str()), (6, 6, "brave "));
    let edit = diff_edit("aaa", "aa", 0).unwrap();
    assert_eq!((edit.end - edit.start, edit.text.as_str()), (1, ""));
    // A line ending is one cluster, so it is replaced whole.
    let edit = diff_edit("a\r\nb", "a\nb", 0).unwrap();
    assert_eq!((edit.start, edit.end, edit.text.as_str()), (1, 3, "\n"));

    for (old, new) in [
        ("abc", "abXc"),
        ("نص عربي", "نص A12 عربي ٣٤"),
        ("abab", "ab"),
        ("x", ""),
    ] {
        let edit = diff_edit(old, new, 0).unwrap();
        let mut applied = old.to_owned();
        applied.replace_range(edit.start as usize..edit.end as usize, &edit.text);
        assert_eq!(applied, new);
    }
}

// --- recovery journal -------------------------------------------------------------

fn op(id: u8, text: &str) -> maktab_protocol::web::frame::Op {
    maktab_protocol::web::frame::Op {
        id: [id; 16],
        command: insert(0, text),
    }
}

#[test]
fn only_acknowledged_moves_and_tables_survive_a_worker_restart() {
    use maktab_protocol::web::sheet::{
        CellRef, CivilDate, GridEdit, GridRange, SheetId, SheetRange,
    };
    let source = SheetRange {
        sheet: SheetId(1),
        range: GridRange::spanning((0, 0), (1, 1)),
    };
    let command = Command::Grid(GridEdit::MoveRange {
        source,
        at: CellRef::new(1, 5, 0),
        before: [9; 32],
        date: CivilDate::new(2026, 6, 15).unwrap(),
    });
    let table = Command::Grid(GridEdit::CreateTable {
        source,
        header_row: true,
        before: [9; 32],
        date: CivilDate::new(2026, 6, 15).unwrap(),
    });
    for (edit, acknowledged) in [
        (&command, true),
        (&command, false),
        (&table, true),
        (&table, false),
    ] {
        let mut rig = Rig::new(WebEngine::Jadawel);
        let actions = rig.sup.start(DocSource::Blank { rtl: true });
        rig.run(actions);
        rig.hold = !acknowledged;
        rig.edit(edit.clone());
        let announcements = usize::from(acknowledged && edit == &table);
        assert_eq!(rig.tables_created, announcements);
        rig.hold = false;
        rig.held.clear();
        rig.fault(Fault::WorkerError);
        assert_eq!(rig.tables_created, announcements);
        assert_eq!(rig.sup.stage(), Stage::Ready);
        assert_eq!(rig.sup.rev(), u32::from(acknowledged));
        assert_eq!(rig.dispatcher().rev(), rig.sup.rev());
        assert!(rig.sup.drafts().is_empty());
        assert_eq!(rig.sup.journal().len(), usize::from(acknowledged));
    }

    // Use up automatic recovery, then lose the move acknowledgement. Retry must
    // replay just the earlier edit, with no move left for a later draft retry.
    let mut rig = Rig::new(WebEngine::Jadawel);
    let actions = rig.sup.start(DocSource::Blank { rtl: true });
    rig.run(actions);
    let prior = Command::Grid(GridEdit::SetInput {
        at: CellRef::new(1, 0, 0),
        raw: "prior".into(),
        date: CivilDate::new(2026, 6, 15).unwrap(),
    });
    rig.edit(prior.clone());
    let fingerprint = rig.sup.fingerprint();
    rig.fault(Fault::WorkerError);
    assert_eq!(rig.sup.stage(), Stage::Ready);
    rig.drop_replies = true;
    rig.edit(command);
    assert_eq!(rig.dispatcher().rev(), 2);
    rig.drop_replies = false;
    rig.fault(Fault::WorkerError);
    assert_eq!(rig.sup.status(), EngineStatus::Stopped(WebErrorCode::Trap));
    assert!(rig.statuses.last().unwrap().invalidates_sheet());
    assert!(rig.sup.drafts().is_empty());
    let actions = rig.sup.retry();
    rig.run(actions);
    assert_eq!(rig.sup.stage(), Stage::Ready);
    assert_eq!(rig.sup.fingerprint(), fingerprint);
    assert_eq!(rig.dispatcher().rev(), 1);
    assert_eq!(rig.sup.journal().len(), 1);
    assert_eq!(rig.sup.journal().entries()[0].op.command, prior);
}

#[test]
fn one_paste_is_reserved_retried_and_replayed_as_one_operation() {
    use maktab_protocol::web::sheet::{CellRef, CivilDate, GridEdit};
    use maktab_web::supervisor::CALC_WATCHDOG_MS;
    let text = "مرحبا\t=1+1\n".repeat(2048);
    let bytes = text.capacity();
    let command = Command::Grid(GridEdit::Paste {
        at: CellRef::new(1, 3, 4),
        text,
        date: CivilDate::new(2026, 12, 25).unwrap(),
    });
    let op = Op {
        id: [9; 16],
        command,
    };
    let cost = std::mem::size_of::<Entry>() + bytes;
    assert_eq!(Journal::cost(&op), cost);
    assert_eq!(
        Journal::new(cost - 1).reserve(&op),
        Err(WebErrorCode::Limit)
    );

    for acknowledged in [true, false] {
        let mut rig = Rig::new(WebEngine::Jadawel);
        let actions = rig.sup.start(DocSource::Blank { rtl: true });
        rig.run(actions);
        rig.hold = !acknowledged;
        let start = rig.watches.len();
        rig.edit(op.command.clone());
        rig.hold = false;
        rig.held.clear();
        let restart = rig.watches.len();
        assert!(rig.watches[start..restart]
            .iter()
            .any(|&(_, _, ms)| ms == CALC_WATCHDOG_MS));
        rig.fault(Fault::WorkerError);
        assert_eq!(rig.sup.stage(), Stage::Ready);
        if !acknowledged {
            assert!(rig.sup.journal().is_empty());
            assert_eq!(rig.sup.drafts().len(), 1);
            assert_eq!(rig.sup.drafts()[0].command, op.command);
            let actions = rig.sup.retry_drafts();
            rig.run(actions);
        }
        assert_eq!(rig.sup.rev(), 1);
        assert_eq!(rig.sup.journal().len(), 1);
        assert_eq!(rig.sup.journal().entries()[0].op.command, op.command);
        assert_eq!(rig.applies(), if acknowledged { 2 } else { 1 });
        assert!(rig.watches[restart..]
            .iter()
            .any(|&(generation, _, ms)| generation == 2 && ms == CALC_WATCHDOG_MS));
        assert_eq!(rig.dispatcher().rev(), 1);
        assert!(rig.sup.drafts().is_empty());
    }
}

#[test]
fn the_journal_reserves_before_send_and_never_exceeds_its_cap() {
    let first = op(1, "abcd");
    // An entry costs its struct plus the heap of its text, not its wire size.
    let bytes = Journal::cost(&first);
    assert_eq!(bytes, std::mem::size_of::<Entry>() + 4);
    assert!(Journal::cost(&op(9, "")) >= std::mem::size_of::<Entry>());
    let mut journal = Journal::new(bytes * 2);
    assert_eq!(journal.remaining(), bytes * 2);

    let reserved = journal.reserve(&first).unwrap();
    assert_eq!(reserved, bytes);
    let second = journal.reserve(&op(2, "abcd")).unwrap();
    assert_eq!(journal.reserve(&op(3, "abcd")), Err(WebErrorCode::Limit));
    assert!(journal.needs_checkpoint());

    journal.release(second);
    journal.commit(
        reserved,
        Entry {
            op: first.clone(),
            next: 1,
            fingerprint: [7; 32],
        },
    );
    assert_eq!(
        (journal.len(), journal.used(), journal.remaining()),
        (1, bytes, bytes)
    );
    assert!(journal.reserve(&op(4, "abcd")).is_ok());

    journal.clear();
    assert!(journal.is_empty());
    assert_eq!(journal.remaining(), bytes * 2);
    assert_eq!(Journal::default().remaining(), JOURNAL_CAP_BYTES);
}

#[test]
fn the_recovery_bundle_is_length_delimited_and_holds_original_and_operations() {
    let source = DocSource::Bytes {
        format: LocalFormat::PlainText,
        bytes: Rc::from("original".as_bytes()),
    };
    let mut journal = Journal::default();
    let acknowledged = op(1, "ack");
    let reserved = journal.reserve(&acknowledged).unwrap();
    journal.commit(
        reserved,
        Entry {
            op: acknowledged.clone(),
            next: 1,
            fingerprint: [0; 32],
        },
    );
    let draft = op(2, "draft");
    let bundle = recovery_bundle(&source, &journal, std::slice::from_ref(&draft));

    let split = bundle.iter().position(|byte| *byte == b'\n').unwrap();
    let previous = serde_json::json!({
        "acknowledged": 1,
        "format": "plain_text",
        "originalBytes": 8,
        "pending": 1,
        "release": maktab_protocol::web::frame::WEB_RELEASE,
        "rtl": false,
        "version": 2,
        "worker": "",
    });
    assert_eq!(&bundle[..split], previous.to_string().as_bytes());
    let header: serde_json::Value = serde_json::from_slice(&bundle[..split]).unwrap();
    assert_eq!(header["version"], 2);
    assert_eq!(header["release"], maktab_protocol::web::frame::WEB_RELEASE);
    assert_eq!(header["format"], "plain_text");
    assert_eq!(header["originalBytes"], 8);
    assert_eq!(header["acknowledged"], 1);
    assert_eq!(header["pending"], 1);
    let mut rest = &bundle[split + 1..];
    assert_eq!(&rest[..8], b"original");
    rest = &rest[8..];
    for expected in [acknowledged.to_bytes(), draft.to_bytes()] {
        let len = u32::from_le_bytes(rest[..4].try_into().unwrap()) as usize;
        assert_eq!(&rest[4..4 + len], expected.as_slice());
        rest = &rest[4 + len..];
    }
    assert!(rest.is_empty());

    let blank = recovery_bundle(&DocSource::Blank { rtl: true }, &Journal::default(), &[]);
    assert!(blank.ends_with(b"\n"));
}

// --- frame ledger -----------------------------------------------------------------

fn frame(lease: u32, w: u32, h: u32) -> FrameMeta {
    FrameMeta {
        lease,
        x: 0,
        y: 0,
        w,
        h,
        stride: w.wrapping_mul(4),
        partial: false,
        mode: PixelMode::StraightRgba8,
    }
}

#[test]
fn the_ledger_enforces_credits_cache_and_single_release() {
    let mut ledger = FrameLedger::default();
    assert_eq!(ledger.credits(), FRAME_CREDITS);
    ledger.admit(&frame(1, 10, 10)).unwrap();
    assert_eq!(ledger.admit(&frame(1, 10, 10)), Err(WebErrorCode::BadFrame));
    ledger.admit(&frame(2, 10, 10)).unwrap();
    assert_eq!(ledger.admit(&frame(3, 10, 10)), Err(WebErrorCode::Limit));
    assert_eq!(ledger.live_bytes(), 800);

    assert!(ledger.settle(1, true));
    assert!(!ledger.settle(1, true), "a lease is returned exactly once");
    assert!(ledger.settle(2, false));
    assert_eq!(
        (ledger.presented(), ledger.discarded(), ledger.live()),
        (1, 1, 0)
    );

    assert_eq!(ledger.admit(&frame(4, 0, 10)), Err(WebErrorCode::Limit));
    assert_eq!(
        ledger.admit(&frame(4, 4096, 4096)),
        Err(WebErrorCode::Limit)
    );
    assert_eq!(
        ledger.admit(&frame(4, u32::MAX, u32::MAX)),
        Err(WebErrorCode::Limit)
    );

    let mut small = FrameLedger::new(9, 500);
    assert_eq!(
        small.credits(),
        FRAME_CREDITS,
        "credits are clamped to the shell limit"
    );
    small.admit(&frame(1, 10, 10)).unwrap();
    assert_eq!(small.admit(&frame(2, 10, 10)), Err(WebErrorCode::Limit));
    assert_eq!(small.abandon(), 1);
    assert_eq!(small.live(), 0);
    assert_eq!(MAX_FRAME_CACHE_BYTES, 32 * 1024 * 1024);
}

#[test]
fn tiles_cover_the_viewport_without_overlap_or_seams() {
    let whole = view(100, 250);
    let tiles = plan_tiles(whole, 100 * 100);
    assert_eq!(tiles.len(), 3);
    let mut top = 0;
    for tile in &tiles {
        assert_eq!((tile.x, tile.w, tile.scale), (0, 100, whole.scale));
        assert_eq!(tile.y, top);
        assert!(tile.w * tile.h <= 100 * 100);
        top += tile.h as i32;
    }
    assert_eq!(top, 250);
    assert_eq!(plan_tiles(whole, 100 * 250), [whole]);
    assert!(
        plan_tiles(whole, 99).is_empty(),
        "a row wider than a tile cannot be split"
    );
    assert!(plan_tiles(view(0, 10), 100).is_empty());
}

// --- release manifest and font pack cache -----------------------------------------

#[test]
fn the_manifest_pins_workers_and_packs_to_listed_hashed_assets() {
    let pack = base_pack();
    let parsed = manifest(&pack);
    assert_eq!(parsed.worker(WebEngine::Nosos), Some(WORKER_PATH));
    assert_eq!(parsed.worker(WebEngine::Jadawel), None);
    assert_eq!(parsed.pack(PackId::Base).unwrap().key, pack.key);
    assert_eq!(parsed.pack(PackId::Emoji), None);
    assert_eq!(parsed.sha256, MANIFEST_SHA);
    assert_eq!((PACK_DATABASE, PACK_STORE), ("maktab-fonts-v1", "packs"));

    let good = pack_path(&pack.key);
    let parse = |json: String| ReleaseManifest::parse(&json, MANIFEST_SHA);
    assert_eq!(
        parse(manifest_json(&pack.key, "0.1.0-s01-01", &good)),
        Err(WebErrorCode::BadVersion)
    );
    assert_eq!(
        ReleaseManifest::parse(&manifest_json(&pack.key, WEB_RELEASE, &good), "nothex"),
        Err(WebErrorCode::BadFrame)
    );
    assert_eq!(parse(SENTINEL.to_owned()), Err(WebErrorCode::BadFrame));
    for path in [
        "/assets/pack-base.000000000000.bin".to_owned(),
        good.replace("pack-base", "pack-emoji"),
        format!("https://fonts.example{good}"),
        format!("{good}?range=0600-06FF"),
        good.replace("/assets/", "/assets/../"),
    ] {
        assert_eq!(
            parse(manifest_json(&pack.key, WEB_RELEASE, &path)),
            Err(WebErrorCode::BadFrame),
            "{path}"
        );
    }
    // A worker entry must be a hashed asset that the manifest itself lists.
    for worker in [
        "/assets/worker-nosos.js",
        "/assets/worker-jadawel.0123456789ab.js",
        "//evil.example/w.js",
    ] {
        let json = manifest_json(&pack.key, WEB_RELEASE, &good).replace(
            &format!("\"nosos\":\"{WORKER_PATH}\""),
            &format!("\"nosos\":\"{worker}\""),
        );
        assert_eq!(parse(json), Err(WebErrorCode::BadFrame), "{worker}");
    }
    let unknown = manifest_json(&pack.key, WEB_RELEASE, &good).replace(
        "\"workers\":{",
        "\"workers\":{\"other\":\"/assets/worker-other.0123456789ab.js\",",
    );
    assert_eq!(parse(unknown), Err(WebErrorCode::BadFrame));
}

fn cold(loader: &mut PackLoader, pack: &BuiltPack) -> Vec<LoadAction> {
    let key = pack.key.cache_key();
    assert_eq!(
        loader.request(PackId::Base),
        [LoadAction::ReadCache {
            id: PackId::Base,
            key
        }]
    );
    loader.cache_read(PackId::Base, Ok(None))
}

#[test]
fn a_cold_pack_is_fetched_verified_stored_and_then_served_from_memory() {
    let pack = base_pack();
    assert!(verify_pack(&pack.key, &pack.compressed).is_ok());
    let mut loader = PackLoader::new(&manifest(&pack));
    assert_eq!(
        cold(&mut loader, &pack),
        [LoadAction::Fetch {
            id: PackId::Base,
            path: pack_path(&pack.key),
            bypass_cache: false
        }]
    );
    let actions = loader.fetched(PackId::Base, Ok(pack.compressed.clone()));
    let bytes: Rc<[u8]> = pack.compressed.clone().into();
    assert_eq!(
        actions,
        [
            LoadAction::Put {
                id: PackId::Base,
                key: pack.key.cache_key(),
                bytes: bytes.clone()
            },
            LoadAction::Deliver {
                id: PackId::Base,
                bytes: bytes.clone(),
                source: PackSource::Network,
                waiters: 1
            }
        ]
    );
    assert_eq!(loader.in_flight(), 0);
    assert_eq!(loader.held(PackId::Base), Some(hex(&pack.key.br_sha256)));
    // A second session in the same tab makes no storage or network request.
    assert_eq!(
        loader.request(PackId::Base),
        [LoadAction::Deliver {
            id: PackId::Base,
            bytes,
            source: PackSource::Memory,
            waiters: 1
        }]
    );
}

#[test]
fn a_warm_cache_hit_is_rehashed_and_makes_no_network_request() {
    let pack = base_pack();
    let mut loader = PackLoader::new(&manifest(&pack));
    loader.request(PackId::Base);
    let actions = loader.cache_read(PackId::Base, Ok(Some(pack.compressed.clone())));
    assert!(matches!(
        actions.as_slice(),
        [LoadAction::Deliver {
            source: PackSource::Cache,
            waiters: 1,
            ..
        }]
    ));
}

#[test]
fn concurrent_requests_share_one_read_and_one_fetch() {
    let pack = base_pack();
    let mut loader = PackLoader::new(&manifest(&pack));
    assert_eq!(loader.request(PackId::Base).len(), 1);
    assert!(loader.request(PackId::Base).is_empty());
    assert!(loader.request(PackId::Base).is_empty());
    assert_eq!(loader.in_flight(), 1);
    assert_eq!(loader.cache_read(PackId::Base, Ok(None)).len(), 1);
    let actions = loader.fetched(PackId::Base, Ok(pack.compressed.clone()));
    assert!(matches!(
        actions.last(),
        Some(LoadAction::Deliver { waiters: 3, .. })
    ));
}

#[test]
fn a_corrupt_cache_entry_is_evicted_and_refetched_once_past_the_http_cache() {
    let pack = base_pack();
    let mut loader = PackLoader::new(&manifest(&pack));
    loader.request(PackId::Base);
    let mut corrupt = pack.compressed.clone();
    corrupt[4] ^= 1;
    assert_eq!(
        verify_pack(&pack.key, &corrupt),
        Err(WebErrorCode::CorruptPack)
    );
    assert_eq!(
        verify_pack(&pack.key, &pack.compressed[1..]),
        Err(WebErrorCode::CorruptPack)
    );
    assert_eq!(
        loader.cache_read(PackId::Base, Ok(Some(corrupt.clone()))),
        [
            LoadAction::Evict {
                key: pack.key.cache_key()
            },
            LoadAction::Fetch {
                id: PackId::Base,
                path: pack_path(&pack.key),
                bypass_cache: true
            }
        ]
    );
    // Still corrupt after the single bypassing retry: fail closed, do not loop.
    assert_eq!(
        loader.fetched(PackId::Base, Ok(corrupt)),
        [LoadAction::Fail {
            id: PackId::Base,
            code: WebErrorCode::CorruptPack,
            waiters: 1
        }]
    );
    assert_eq!(loader.in_flight(), 0);
    assert_eq!(loader.held(PackId::Base), None);

    // A later retry starts over and succeeds with good bytes.
    loader.request(PackId::Base);
    loader.cache_read(PackId::Base, Ok(None));
    let actions = loader.fetched(PackId::Base, Ok(pack.compressed.clone()));
    assert!(matches!(actions.last(), Some(LoadAction::Deliver { .. })));
}

#[test]
fn corrupt_network_bytes_are_retried_once_with_cache_bypass() {
    let pack = base_pack();
    let mut loader = PackLoader::new(&manifest(&pack));
    cold(&mut loader, &pack);
    assert_eq!(
        loader.fetched(PackId::Base, Ok(b"truncated".to_vec())),
        [LoadAction::Fetch {
            id: PackId::Base,
            path: pack_path(&pack.key),
            bypass_cache: true
        }]
    );
    let actions = loader.fetched(PackId::Base, Ok(pack.compressed.clone()));
    assert!(matches!(
        actions.last(),
        Some(LoadAction::Deliver {
            source: PackSource::Network,
            ..
        })
    ));
}

#[test]
fn an_offline_cold_start_fails_with_a_missing_font_and_stores_nothing() {
    let pack = base_pack();
    let mut loader = PackLoader::new(&manifest(&pack));
    cold(&mut loader, &pack);
    assert_eq!(
        loader.fetched(PackId::Base, Err(WebErrorCode::MissingFont)),
        [LoadAction::Fail {
            id: PackId::Base,
            code: WebErrorCode::MissingFont,
            waiters: 1
        }]
    );
    assert_eq!(loader.held(PackId::Base), None);
    // Only packs of the pinned manifest can be asked for at all.
    assert_eq!(
        loader.request(PackId::Emoji),
        [LoadAction::Fail {
            id: PackId::Emoji,
            code: WebErrorCode::MissingFont,
            waiters: 1
        }]
    );
}

#[test]
fn denied_storage_falls_back_to_memory_for_this_tab() {
    let pack = base_pack();
    let mut loader = PackLoader::new(&manifest(&pack));
    loader.request(PackId::Base);
    assert!(loader.persistent());
    let actions = loader.cache_read(PackId::Base, Err(WebErrorCode::Permission));
    assert!(matches!(
        actions.as_slice(),
        [LoadAction::Fetch {
            bypass_cache: false,
            ..
        }]
    ));
    assert!(!loader.persistent());
    let actions = loader.fetched(PackId::Base, Ok(pack.compressed.clone()));
    assert!(
        matches!(actions.as_slice(), [LoadAction::Deliver { .. }]),
        "nothing is written when storage is unavailable"
    );
    assert!(matches!(
        loader.request(PackId::Base).as_slice(),
        [LoadAction::Deliver {
            source: PackSource::Memory,
            ..
        }]
    ));
}

#[test]
fn a_full_cache_prunes_inactive_packs_once_then_stays_in_memory() {
    let pack = base_pack();
    let mut loader = PackLoader::new(&manifest(&pack));
    cold(&mut loader, &pack);
    loader.fetched(PackId::Base, Ok(pack.compressed.clone()));

    let actions = loader.put_failed(PackId::Base);
    assert!(matches!(
        actions.as_slice(),
        [LoadAction::Prune { keep }, LoadAction::Put { .. }] if *keep == [pack.key.cache_key()]
    ));
    assert!(loader.persistent());
    assert!(loader.put_failed(PackId::Base).is_empty());
    assert!(!loader.persistent());
    assert!(loader.put_failed(PackId::Base).is_empty());
    assert!(
        loader.held(PackId::Base).is_some(),
        "the session keeps its fonts"
    );
}

#[test]
fn a_long_insertion_is_cut_between_grapheme_clusters() {
    // A letter with two marks is six bytes and one cluster. A family emoji is
    // twenty-five bytes and one cluster.
    let marked = "\u{645}\u{651}\u{64E}";
    let family = "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}\u{200D}\u{1F466}";
    assert_eq!((marked.len(), family.len()), (6, 25));
    let text = format!("{marked}{marked}{family}{marked}ab");
    for limit in [25, 26, 30, 31, 36, 37, 40, 44] {
        let parts = split_text_edit(
            TextEdit {
                block: 2,
                start: 4,
                end: 9,
                text: text.clone(),
            },
            limit,
        );
        assert!(parts.len() > 1, "limit {limit}");
        let joined: String = parts.iter().map(|part| part.text.as_str()).collect();
        assert_eq!(joined, text, "limit {limit}");
        let (mut at, mut offset) = (4, 0);
        for (index, part) in parts.iter().enumerate() {
            assert_eq!(part.block, 2);
            assert_eq!(part.start, at, "limit {limit}");
            // Only the first part replaces the old range.
            assert_eq!(part.end, if index == 0 { 9 } else { at });
            assert!(!part.text.is_empty() && part.text.len() <= limit);
            at += part.text.len() as u32;
            offset += part.text.len();
            // Every cut is a caret stop of the whole text.
            assert!(
                maktab_web::graphemes::is_boundary(&text, offset),
                "limit {limit}: cut inside a cluster at {offset}"
            );
        }
    }
    // A single cluster larger than the limit is cut between characters, never
    // inside one, so the edit still goes through.
    let parts = split_text_edit(
        TextEdit {
            block: 0,
            start: 0,
            end: 0,
            text: family.to_owned(),
        },
        8,
    );
    assert!(parts.len() > 1);
    assert!(parts.iter().all(|part| part.text.len() <= 8));
    let joined: String = parts.iter().map(|part| part.text.as_str()).collect();
    assert_eq!(joined, family);
}

#[test]
fn paragraph_edits_and_carets_are_refused_cleanly_by_an_engine_without_them() {
    use maktab_protocol::web::frame::DocEdit;
    use maktab_protocol::web::frame::{CaretAsk, CaretRequest};

    let mut rig = Rig::ready();
    let before = rig.sup.fingerprint();
    let everything = CaretRequest {
        cell: None,
        band: [0, 0],
        ask: CaretAsk::All,
    };
    let actions = rig.sup.caret(everything.clone(), 1);
    rig.run(actions);
    assert_eq!(rig.carets, 0);
    assert_eq!(rig.caret_failed, [WebErrorCode::Unsupported]);
    assert!(matches!(rig.posts.last(), Some((Request::Caret(_), false))));

    // A structural edit the engine does not have is refused and never journaled.
    rig.edit(Command::Doc(DocEdit::Split {
        block: 0,
        offset: 0,
    }));
    rig.edit(Command::Doc(DocEdit::Undo));
    assert_eq!(
        rig.rejected,
        [WebErrorCode::Unsupported, WebErrorCode::Unsupported]
    );
    assert_eq!(rig.sup.rev(), 0);
    assert_eq!(rig.sup.fingerprint(), before);
    assert!(rig.sup.journal().is_empty());
    assert!(rig.sup.is_settled());

    // Nothing is asked of a worker that is not ready.
    let mut cold = Rig::new(WebEngine::Nosos);
    assert!(cold.sup.caret(everything, 1).is_empty());
}

#[test]
fn a_new_document_in_a_format_asks_the_engine_to_create_it() {
    let mut rig = Rig::new(WebEngine::Nosos);
    let actions = rig.sup.start(DocSource::New {
        format: LocalFormat::Docx,
        rtl: true,
    });
    rig.run(actions);
    assert!(rig.posts.iter().any(|(request, attached)| matches!(
        request,
        Request::Create {
            format: LocalFormat::Docx,
            rtl: true
        }
    ) && !attached));
    // The test engine writes no DOCX, so it says so and nothing is shown as ready.
    assert!(matches!(
        rig.statuses.last(),
        Some(EngineStatus::Stopped(_))
    ));
    // The recovery copy of a document that has no original is still well formed.
    assert!(rig.sup.recovery_copy().is_some());
}

#[test]
fn nodes_are_described_again_only_after_the_edits_typed_behind_a_partial_patch() {
    let describes = |rig: &Rig| {
        rig.posts
            .iter()
            .filter(|(request, _)| matches!(request, Request::Describe(_)))
            .count()
    };
    let mut rig = Rig::ready();
    let before = describes(&rig);
    // A paragraph too long for one node comes back as a partial patch.
    let long = "a".repeat(maktab_protocol::web::patch::MAX_NODE_TEXT_BYTES + 100);
    rig.edit(insert(0, &long));
    assert_eq!(describes(&rig), before + 1);

    // With an edit typed behind it, the description waits for that one too.
    rig.hold = true;
    rig.edit(insert(0, "b"));
    rig.edit(insert(1, "c"));
    rig.release();
    assert_eq!(rig.applies(), 3);
    assert_eq!(describes(&rig), before + 2);
    // None between the two edits: the one description comes after the last of them.
    let kinds: Vec<char> = rig
        .posts
        .iter()
        .filter_map(|(request, _)| match request {
            Request::Apply(_) => Some('a'),
            Request::Describe(_) => Some('d'),
            _ => None,
        })
        .collect();
    assert_eq!(kinds[kinds.len() - 3..], ['a', 'a', 'd'], "{kinds:?}");
    assert!(rig.rejected.is_empty());
}

#[test]
fn non_wathaeq_engines_schedule_paint_and_present_frames_after_open() {
    for engine in [
        WebEngine::Nosos,
        WebEngine::Jadawel,
        WebEngine::Rosoom,
        WebEngine::Shara2e7,
    ] {
        let mut rig = Rig::new(engine);
        let actions = rig.sup.start(DocSource::Blank { rtl: false });
        rig.run(actions);
        assert_eq!(rig.sup.stage(), Stage::Ready);
        let actions = rig.sup.set_viewport(view(320, 96));
        rig.run(actions);
        assert!(
            rig.posts
                .iter()
                .any(|(req, _)| matches!(req, Request::Paint(_))),
            "{engine:?} must schedule Request::Paint after open"
        );
        assert_eq!(rig.drawn.len(), 1, "{engine:?} must draw one frame");
        assert_eq!(rig.sup.ledger().presented(), 1);
        assert_eq!(rig.sup.ledger().live(), 0);
    }

    let mut rig = Rig::new(WebEngine::Nosos);
    let actions = rig.sup.start(DocSource::Bytes {
        format: LocalFormat::PlainText,
        bytes: Rc::from(b"Hello Maktab".as_slice()),
    });
    rig.run(actions);
    let actions = rig.sup.set_viewport(view(320, 96));
    rig.run(actions);
    assert!(rig
        .posts
        .iter()
        .any(|(req, _)| matches!(req, Request::Paint(_))));
    assert_eq!(rig.sup.ledger().presented(), 1);
    assert_eq!(rig.sup.ledger().live(), 0);
}

#[test]
fn a_refused_sheet_jump_is_reported_so_held_keys_can_go_on() {
    use maktab_protocol::web::sheet::{GridNavDirection, SheetId};

    let mut rig = Rig::new(WebEngine::Jadawel);
    let actions = rig.sup.start(DocSource::Blank { rtl: false });
    rig.run(actions);
    assert_eq!(rig.sup.stage(), Stage::Ready);
    assert!(rig.nav_failed.is_empty());

    // This worker refuses every sheet request without stopping.
    let actions = rig
        .sup
        .sheet_find_edge(SheetId(0), 0, 0, GridNavDirection::Down, false, 3, 7);
    rig.run(actions);
    let actions =
        rig.sup
            .sheet_extend_selection(SheetId(0), (0, 0), (0, 0), GridNavDirection::Down, 3, 8);
    rig.run(actions);

    assert_eq!(rig.nav_failed, [(true, 3, 7), (true, 3, 8)]);
    assert_eq!(rig.sup.stage(), Stage::Ready);
    assert_eq!(rig.spawned.len(), 1);
}

#[test]
fn an_edit_in_a_sheet_is_drawn_once_after_the_sheet_is_known() {
    use maktab_protocol::web::frame::{SheetEdit, Viewport};

    let mut rig = Rig::new(WebEngine::Jadawel);
    let mut view = Viewport {
        x: 0,
        y: 0,
        w: 40,
        h: 30,
        scale: Viewport::UNIT_SCALE,
        font_epoch: 0,
    };
    let actions = rig.sup.set_viewport(view);
    rig.run(actions);
    let actions = rig.sup.start(DocSource::Blank { rtl: false });
    rig.run(actions);
    assert!(!rig.sup.is_painting());

    // Two edits, the second before the first one is done, while the canvas changes too. Then
    // the view after them. The worker refuses views; that is an answer too.
    let grid = maktab_web::jadawel::grid::JadawelGridState::default().to_viewport();
    let (paints, drawn, discarded) = (rig.paints, rig.drawn.len(), rig.discarded);
    rig.hold = true;
    for row in 0..2 {
        rig.edit(Command::Sheet(SheetEdit {
            sheet: 0,
            row,
            col: 0,
            input: "7".into(),
        }));
        view.h += 1;
        let actions = rig.sup.set_viewport(view);
        rig.run(actions);
    }
    let actions = rig.sup.sheet_sync_viewport(grid);
    rig.run(actions);
    assert!(rig.sup.is_painting(), "the picture shown is not the newest");
    rig.release();
    assert_eq!(rig.sup.rev(), 2);
    assert_eq!(rig.paints - paints, 1);
    assert_eq!(rig.drawn.len() - drawn, 1);
    assert_eq!(rig.discarded, discarded);
    assert_eq!(rig.drawn.last().map(|(frame, ..)| frame.h), Some(view.h));
    assert!(!rig.sup.is_painting());

    // Moving is drawn at once, as before.
    rig.hold = true;
    let actions = rig.sup.sheet_sync_viewport(grid);
    rig.run(actions);
    assert_eq!(rig.held.len(), 2, "the view and the picture");
    rig.release();
    assert_eq!(rig.paints - paints, 2);
}

#[test]
fn a_save_pressed_right_after_typing_waits_for_the_edits_and_includes_them() {
    let mut rig = Rig::new(WebEngine::Nosos);
    let actions = rig.sup.start(DocSource::Bytes {
        format: LocalFormat::PlainText,
        bytes: Rc::from("one".as_bytes()),
    });
    rig.run(actions);
    rig.hold = true;
    rig.edit(insert(3, " two"));
    rig.edit(insert(7, " three"));
    assert_eq!(
        rig.sup.export(LocalFormat::PlainText).unwrap_err(),
        WebErrorCode::Conflict
    );
    assert!(rig
        .sup
        .export_when_idle(LocalFormat::PlainText)
        .unwrap()
        .is_empty());
    rig.release();
    assert_eq!(rig.exported, [b"one two three".to_vec()]);
    assert!(rig.export_failed.is_empty());

    // With nothing in the way it starts at once, and only one file comes out of each.
    let actions = rig.sup.export_when_idle(LocalFormat::PlainText).unwrap();
    rig.run(actions);
    assert_eq!(rig.exported.len(), 2);

    // A refused edit fails the save that waited for it instead of leaving it hanging.
    rig.hold = true;
    rig.edit(insert(99, "x"));
    rig.sup.export_when_idle(LocalFormat::PlainText).unwrap();
    rig.release();
    assert_eq!(rig.rejected, [WebErrorCode::Conflict]);
    assert_eq!(rig.export_failed, [WebErrorCode::Conflict]);
    assert_eq!(rig.exported.len(), 2);
}

#[test]
fn editing_tools_that_do_not_load_are_reported_and_a_slide_failure_names_its_slide() {
    // The test engine has no scene, so it refuses both requests.
    let mut rig = Rig::new(WebEngine::Shara2e7);
    let actions = rig.sup.start(DocSource::Blank { rtl: false });
    rig.run(actions);
    rig.inspect_failed.clear();
    let actions = rig.sup.scene_inspect();
    rig.run(actions);
    assert_eq!(rig.inspect_failed.len(), 1);
    let actions = rig.sup.scene_slide_detail(42);
    rig.run(actions);
    assert_eq!(rig.slide_failed.len(), 1);
    assert_eq!(rig.slide_failed[0].0, 42);
    assert_eq!(rig.sup.stage(), Stage::Ready, "the document stays open");
}

#[test]
fn scene_text_that_is_too_long_is_refused_before_it_is_sent() {
    use maktab_protocol::web::scene::{SceneOp, SceneTarget};
    let mut rig = Rig::new(WebEngine::Rosoom);
    let actions = rig.sup.start(DocSource::Blank { rtl: false });
    rig.run(actions);
    let label = SceneOp::Label {
        target: SceneTarget::Node { page: 0, node: 1 },
        text: "x".repeat(1 << 20),
        rtl: None,
    };
    assert_eq!(
        rig.sup.edit(Command::SceneOp(label)).unwrap_err(),
        WebErrorCode::Limit
    );
    assert_eq!(rig.applies(), 0);
    assert_eq!(rig.sup.stage(), Stage::Ready);
}

#[test]
fn a_diagram_paints_its_open_page_and_asks_for_another_by_number() {
    let mut rig = Rig::new(WebEngine::Rosoom);
    let actions = rig.sup.start(DocSource::Blank { rtl: false });
    rig.run(actions);
    let actions = rig.sup.set_viewport(view(320, 96));
    rig.run(actions);
    let render_pages = |rig: &Rig| -> Vec<u32> {
        rig.posts
            .iter()
            .filter_map(|(req, _)| match req {
                Request::Scene(SceneRequest::RenderPage { page, .. }) => Some(*page),
                _ => None,
            })
            .collect()
    };
    // The first page is painted as the worker opened it.
    assert!(rig
        .posts
        .iter()
        .any(|(req, _)| matches!(req, Request::Paint(_))));
    assert!(render_pages(&rig).is_empty());

    // Another page is asked for by number, once.
    let actions = rig.sup.set_scene_page(1);
    rig.run(actions);
    let pages = render_pages(&rig);
    assert!(
        !pages.is_empty() && pages.iter().all(|p| *p == 1),
        "{pages:?}"
    );
    // The same page again asks for nothing more.
    assert!(rig.sup.set_scene_page(1).is_empty());
}

#[test]
fn a_refused_scene_edit_requests_a_fresh_inspect() {
    use maktab_protocol::web::scene::{SceneDelta, SceneOp, SceneTarget};
    for engine in [WebEngine::Rosoom, WebEngine::Shara2e7] {
        let mut rig = Rig::new(engine);
        let actions = rig.sup.start(DocSource::Blank { rtl: false });
        rig.run(actions);
        let inspects_before = rig
            .posts
            .iter()
            .filter(|(req, _)| matches!(req, Request::Scene(SceneRequest::Inspect)))
            .count();
        // TestAdapter refuses SceneOp edits, triggering Reply::Failed -> EditRejected.
        let op = SceneOp::Move {
            target: SceneTarget::Node { page: 0, node: 1 },
            delta: SceneDelta::new(20.0, 10.0).unwrap(),
        };
        rig.edit(Command::SceneOp(op));
        assert_eq!(rig.rejected.len(), 1, "{engine:?} should emit EditRejected");
        let inspects_after = rig
            .posts
            .iter()
            .filter(|(req, _)| matches!(req, Request::Scene(SceneRequest::Inspect)))
            .count();
        assert_eq!(
            inspects_after,
            inspects_before + 1,
            "{engine:?} must request fresh SceneRequest::Inspect after EditRejected"
        );
    }
}

/// What was dragged is refused in the end: the page is drawn as it really is.
#[test]
fn a_refused_drag_is_taken_off_the_page() {
    use maktab_protocol::web::scene::{SceneDelta, SceneTrial};
    let mut rig = Rig::new(WebEngine::Rosoom);
    let actions = rig.sup.start(DocSource::Blank { rtl: false });
    rig.run(actions);
    let actions = rig.sup.set_viewport(view(320, 96));
    rig.run(actions);
    let op = SceneOp::Move {
        target: SceneTarget::Node { page: 0, node: 1 },
        delta: SceneDelta::new(20.0, 10.0).unwrap(),
    };
    rig.hold = true;
    let actions = rig.sup.scene_try(Some(SceneTrial::Edit(op.clone())));
    rig.run(actions);
    rig.edit(Command::SceneOp(op));
    let actions = rig.sup.scene_try(None);
    rig.run(actions);
    let (posts, drawn) = (rig.posts.len(), rig.drawn.len());
    assert_eq!(
        rig.held.len(),
        2,
        "no page is asked for while it is unclear"
    );
    rig.release();
    assert_eq!(rig.rejected.len(), 1);
    let paints = rig.posts[posts..]
        .iter()
        .filter(|(request, _)| matches!(request, Request::Paint(_)));
    assert_eq!(paints.count(), 1);
    assert_eq!(rig.drawn.len(), drawn + 1);
}

/// The picture of a drag that could not be drawn is asked for once more, although the hand
/// rests, and then not again until it moves.
#[test]
fn a_refused_picture_of_a_drag_is_asked_for_once_more() {
    use maktab_protocol::web::scene::{SceneDelta, SceneTrial};
    let mut rig = Rig::new(WebEngine::Rosoom);
    let actions = rig.sup.start(DocSource::Blank { rtl: false });
    rig.run(actions);
    let actions = rig.sup.set_viewport(view(320, 96));
    rig.run(actions);
    let asked = |rig: &Rig| {
        let tries = |request: &Request| {
            matches!(
                request,
                Request::Scene(SceneRequest::RenderPage { trial: Some(_), .. })
            )
        };
        rig.posts
            .iter()
            .filter(|(request, _)| tries(request))
            .count()
    };
    // This worker draws no drag at all.
    for (moves, times) in [(20.0, 2), (30.0, 4)] {
        let op = SceneOp::Move {
            target: SceneTarget::Node { page: 0, node: 1 },
            delta: SceneDelta::new(moves, 10.0).unwrap(),
        };
        let actions = rig.sup.scene_try(Some(SceneTrial::Edit(op)));
        rig.run(actions);
        assert_eq!(asked(&rig), times);
    }
}

/// The handles are asked for when a connector is selected, after every edit, and again of a
/// new worker. While the worker is busy only the newest question waits.
#[test]
fn the_handles_of_a_connector_are_asked_for_when_they_can_have_changed() {
    use maktab_protocol::web::frame::SceneEdit;
    let mut rig = Rig::new(WebEngine::Rosoom);
    let actions = rig.sup.start(DocSource::Blank { rtl: false });
    rig.run(actions);
    let asked = |rig: &Rig| {
        let lines = |request: &Request| match request {
            Request::Scene(SceneRequest::Line(ask)) => Some((ask.edge, ask.pixel)),
            _ => None,
        };
        let asked = rig.posts.iter().filter_map(|(request, _)| lines(request));
        asked.collect::<Vec<_>>()
    };
    let select = |rig: &mut Rig, line: Option<(u64, u32)>| {
        let actions = rig.sup.scene_line(line.map(|(edge, pixel)| LineAsk {
            page: 0,
            edge,
            pixel,
            focus: None,
            drag: None,
        }));
        rig.run(actions);
    };
    // The document of this rig takes no other edits of a scene.
    let moved = |dx| Command::Scene(SceneEdit { node: 1, dx, dy: 0 });
    select(&mut rig, Some((9, 1)));
    select(&mut rig, Some((9, 1)));
    assert_eq!(asked(&rig), [(9, 1)]);
    rig.edit(moved(1));
    assert_eq!(asked(&rig), [(9, 1); 2]);
    let actions = rig.sup.fault(rig.sup.generation(), Fault::WorkerError);
    rig.run(actions);
    assert_eq!(asked(&rig), [(9, 1); 3]);
    select(&mut rig, None);
    rig.edit(moved(2));
    assert_eq!(asked(&rig).len(), 3);
    // Selected again it is asked for again: it may be elsewhere by now.
    select(&mut rig, Some((9, 1)));
    assert_eq!(asked(&rig).len(), 4);

    rig.hold = true;
    for pixel in [2, 3, 4] {
        select(&mut rig, Some((9, pixel)));
    }
    rig.release();
    assert_eq!(asked(&rig)[4..], [(9, 2), (9, 4)]);

    // Behind edits that are still to be sent it waits, and is asked once they are.
    rig.hold = true;
    rig.edit(moved(3));
    rig.edit(moved(4));
    select(&mut rig, Some((9, 5)));
    assert_eq!(asked(&rig).len(), 6);
    rig.release();
    assert_eq!(asked(&rig)[6..], [(9, 5)]);
    assert!(rig.rejected.is_empty());
}

#[test]
fn switching_diagram_page_and_viewport_together_renders_once_without_discard() {
    let mut rig = Rig::new(WebEngine::Rosoom);
    let actions = rig.sup.start(DocSource::Blank { rtl: false });
    rig.run(actions);
    let panned = Viewport {
        x: 200,
        y: 150,
        w: 320,
        h: 96,
        scale: Viewport::UNIT_SCALE,
        font_epoch: 0,
    };
    let actions = rig.sup.set_scene_view(0, panned);
    rig.run(actions);
    assert_eq!(rig.drawn.len(), 1);
    assert_eq!(rig.discarded, 0);

    // Switch to page 1 with pan reset to (0, 0) in one call while holding replies so an
    // old two-step (set_scene_page then set_viewport) sequence would have rendered twice.
    rig.hold = true;
    let origin = Viewport {
        x: 0,
        y: 0,
        ..panned
    };
    let actions = rig.sup.set_scene_view(1, origin);
    rig.run(actions);
    rig.release();

    let render_pages: Vec<(u32, i32, i32)> = rig
        .posts
        .iter()
        .filter_map(|(req, _)| match req {
            Request::Scene(SceneRequest::RenderPage { page, x, y, .. }) => Some((*page, *x, *y)),
            _ => None,
        })
        .collect();
    assert_eq!(render_pages, [(1, 0, 0)]);
    assert_eq!(rig.discarded, 0);
}

#[test]
fn slide_detail_host_action_preserves_worker_envelope_revision() {
    use maktab_protocol::web::scene::{SceneReply, SlideDetail};
    let mut rig = Rig::new(WebEngine::Shara2e7);
    let actions = rig.sup.start(DocSource::Blank { rtl: false });
    rig.run(actions);

    rig.hold = true;
    let actions = rig.sup.scene_slide_detail(11);
    rig.run(actions);
    let Some(HostAction::Post {
        generation, header, ..
    }) = rig.held.pop_front()
    else {
        panic!("expected held SlideDetail post");
    };
    let req = Envelope::<Request>::decode(&header).unwrap();
    let detail = SlideDetail {
        id: 11,
        index: 0,
        hidden: false,
        rtl: false,
        title: String::new(),
        notes: String::new(),
        shapes: Vec::new(),
    };
    let reply_header = Envelope {
        v: PROTOCOL_VERSION,
        session: SESSION,
        generation,
        request: req.request,
        rev: 7,
        view: req.view,
        body: Reply::Scene(SceneReply::SlideDetail(detail.clone())),
    }
    .encode()
    .unwrap();
    let out = rig.sup.reply(generation, &reply_header, Arrived::None);
    assert_eq!(out, [HostAction::SceneSlideDetail { rev: 7, detail }]);
}

#[test]
fn a_restarted_worker_is_told_again_which_text_the_caret_is_in() {
    use maktab_protocol::web::scene::SceneTarget;
    let mut rig = Rig::new(WebEngine::Rosoom);
    let actions = rig.sup.start(DocSource::Blank { rtl: false });
    rig.run(actions);
    let asked = |rig: &Rig| -> Vec<Option<SceneTarget>> {
        rig.posts
            .iter()
            .filter_map(|(req, _)| match req {
                Request::Scene(SceneRequest::EditText(target)) => Some(*target),
                _ => None,
            })
            .collect()
    };
    assert!(asked(&rig).is_empty());
    let target = Some(SceneTarget::Node { page: 0, node: 1 });
    let actions = rig.sup.scene_edit_text(target);
    rig.run(actions);
    assert_eq!(asked(&rig), [target]);
    assert!(
        rig.sup.scene_edit_text(target).is_empty(),
        "the same text is told once"
    );

    rig.fault(Fault::WorkerError);
    assert_eq!(asked(&rig), [target, target]);

    let actions = rig.sup.scene_edit_text(None);
    rig.run(actions);
    assert_eq!(asked(&rig), [target, target, None]);
}

/// Deliver the posts that are held back one at a time, with `check` after each.
fn deliver_each(rig: &mut Rig, mut check: impl FnMut(&Rig)) {
    while let Some(action) = rig.held.pop_front() {
        let HostAction::Post {
            generation,
            header,
            attachment,
        } = action
        else {
            panic!("only posts are held back");
        };
        rig.deliver(generation, &header, attachment.as_deref());
        check(rig);
    }
}

#[test]
fn a_left_text_is_called_drawn_only_when_the_page_has_its_last_edit() {
    use maktab_protocol::web::frame::SceneEdit;
    use maktab_protocol::web::scene::{SceneOp, SceneTarget};
    let mut rig = Rig::new(WebEngine::Rosoom);
    let actions = rig.sup.start(DocSource::Blank { rtl: false });
    rig.run(actions);
    let actions = rig.sup.set_viewport(view(320, 96));
    rig.run(actions);
    assert_eq!(rig.text_drawn, [1], "a new page holds nothing back");

    let actions = rig
        .sup
        .scene_edit_text(Some(SceneTarget::Node { page: 0, node: 1 }));
    rig.run(actions);
    rig.text_drawn.clear();
    let edit = |dx| Command::Scene(SceneEdit { node: 1, dx, dy: 0 });
    let actions = rig.sup.set_viewport(view(330, 96));
    rig.run(actions);
    assert!(rig.text_drawn.is_empty(), "it is said once");

    // The caret leaves while a page is on its way and three edits are not in it yet.
    rig.hold = true;
    let actions = rig.sup.set_viewport(view(340, 96));
    rig.run(actions);
    for dx in [1, 2, 3] {
        rig.edit(edit(dx));
    }
    let actions = rig.sup.scene_edit_text(None);
    rig.run(actions);
    let before = rig.drawn.len();
    let mut answers = 0;
    deliver_each(&mut rig, |rig| {
        answers += 1;
        assert!(
            rig.text_drawn.is_empty() || rig.sup.is_idle(),
            "after {answers} answers an edit is still missing on the page"
        );
    });
    assert_eq!(rig.applies(), 3);
    assert_eq!(rig.text_drawn.len(), 1);
    assert!(rig.text_drawn[0] > before);
    assert_eq!(rig.text_drawn[0], rig.drawn.len());

    // An edit that is refused changes no page, and does not hold the answer back.
    let target = Some(SceneTarget::Node { page: 0, node: 2 });
    let actions = rig.sup.scene_edit_text(target);
    rig.run(actions);
    rig.edit(Command::SceneOp(SceneOp::Label {
        target: SceneTarget::Node { page: 0, node: 2 },
        text: "refused".to_owned(),
        rtl: None,
    }));
    let actions = rig.sup.scene_edit_text(None);
    rig.run(actions);
    deliver_each(&mut rig, |_| {});
    assert_eq!(rig.rejected.len(), 1);
    assert_eq!(rig.text_drawn.len(), 2);

    // Neither does a worker that is lost with an edit on its way.
    rig.hold = false;
    let actions = rig.sup.scene_edit_text(target);
    rig.run(actions);
    rig.hold = true;
    rig.edit(edit(4));
    let actions = rig.sup.scene_edit_text(None);
    rig.run(actions);
    rig.held.clear();
    rig.hold = false;
    let before = rig.text_drawn.len();
    rig.fault(Fault::WorkerError);
    assert_eq!(rig.text_drawn.len(), before + 1);
}

/// What hides the old text on the page goes away then. It would stay for good.
#[test]
fn a_left_text_that_cannot_be_drawn_is_told_of() {
    let slide = Some(SceneTarget::Shape { slide: 1, shape: 1 });
    let node = Some(SceneTarget::Node { page: 0, node: 1 });
    for (engine, target) in [(WebEngine::Rosoom, node), (WebEngine::Shara2e7, slide)] {
        let mut rig = Rig::new(engine);
        let actions = rig.sup.start(DocSource::Blank { rtl: false });
        rig.run(actions);
        let edit_text = |rig: &mut Rig, target| {
            let actions = rig.sup.scene_edit_text(target);
            rig.run(actions);
            std::mem::take(&mut rig.text_not_drawn)
        };

        // The picture is refused for good. On a slide it is asked for twice before.
        rig.refuse_pictures = true;
        let actions = if engine == WebEngine::Rosoom {
            rig.sup.set_viewport(view(320, 96))
        } else {
            rig.sup.scene_render_slide(1, 960, false)
        };
        rig.run(actions);
        edit_text(&mut rig, target);
        rig.text_drawn.clear();
        assert_eq!(edit_text(&mut rig, None), 1, "{engine:?}");
        assert!(rig.text_drawn.is_empty(), "{engine:?}");

        // The worker stops before it answers. Once it has stopped, leaving a text says so too.
        edit_text(&mut rig, target);
        rig.hold = true;
        assert_eq!(edit_text(&mut rig, None), 0, "a picture is on its way");
        rig.fault(Fault::WorkerError);
        assert_eq!(rig.text_not_drawn, 0, "a new worker draws it");
        rig.fault(Fault::WorkerError);
        assert!(matches!(
            rig.statuses.last(),
            Some(EngineStatus::Stopped(_))
        ));
        assert_eq!(std::mem::take(&mut rig.text_not_drawn), 1, "{engine:?}");
        edit_text(&mut rig, target);
        assert_eq!(edit_text(&mut rig, None), 1, "{engine:?}");
    }
}

#[test]
fn the_first_text_typed_brings_the_fonts_the_engine_draws_with() {
    use maktab_protocol::web::scene::SceneTarget;
    let mut rig = Rig::new(WebEngine::Shara2e7);
    let actions = rig.sup.start(DocSource::Blank { rtl: false });
    rig.run(actions);
    assert!(rig.faces.is_empty(), "a deck that is only read needs none");
    for shape in [1, 2] {
        let actions = rig
            .sup
            .scene_edit_text(Some(SceneTarget::Shape { slide: 1, shape }));
        rig.run(actions);
    }
    let fonts = [
        (FaceFamily::Carlito, support::latin_font()),
        (FaceFamily::NotoNaskhArabic, support::arabic_font()),
    ];
    assert_eq!(rig.faces, fonts, "each is sent once, byte for byte");
}

/// `letter` typed at the end of `now` in node `node`.
fn letter(node: u64, now: &str, letter: &str, join: TypeJoin) -> TypedText {
    TypedText {
        place: TextPlace::On(SceneTarget::Node { page: 0, node }),
        base: text_sum(now),
        start: now.len() as u32,
        end: now.len() as u32,
        text: letter.to_owned(),
        rtl: None,
        join,
        steps: 1,
    }
}

#[test]
fn typing_on_a_diagram_is_sent_again_after_a_fault_and_other_edits_wait() {
    let ready = || {
        let mut rig = Rig::new(WebEngine::Rosoom);
        let actions = rig.sup.start(DocSource::Blank { rtl: false });
        rig.run(actions);
        assert_eq!(rig.sup.stage(), Stage::Ready);
        rig
    };
    let typed = |now, text| Command::SceneOp(SceneOp::Type(letter(1, now, text, TypeJoin::New)));

    let mut rig = ready();
    rig.hold = true;
    rig.edit(typed("", "a"));
    rig.edit(typed("a", "b"));
    rig.hold = false;
    rig.held.clear();
    let applies = rig.applies();
    rig.fault(Fault::WorkerError);
    assert!(
        rig.sup.drafts().is_empty(),
        "nobody has to ask for the text"
    );
    // This worker knows no diagrams and refuses, which shows that it was asked.
    assert_eq!(rig.applies(), applies + 1);
    assert_eq!(rig.rejected.len(), 1);
    assert_eq!(
        rig.sup.take_refused().len(),
        2,
        "in the order they were typed"
    );

    // A second fault stops: the text is kept, and no file is saved without it.
    let mut rig = ready();
    rig.fault(Fault::WorkerError);
    rig.hold = true;
    rig.edit(typed("", "a"));
    rig.hold = false;
    rig.held.clear();
    rig.fault(Fault::WorkerError);
    assert_eq!(rig.sup.stage(), Stage::Failed);
    assert_eq!(rig.sup.drafts().len(), 1);
    let actions = rig.sup.retry();
    rig.run(actions);
    assert_eq!(rig.sup.stage(), Stage::Ready);
    assert_eq!(
        rig.sup.export_when_idle(LocalFormat::Drawio),
        Err(WebErrorCode::Conflict)
    );

    // Another edit among them does not name what it was made to, so it waits to be asked
    // for, and what was typed after it waits too.
    let mut rig = ready();
    rig.hold = true;
    rig.edit(typed("", "a"));
    rig.edit(Command::SceneOp(SceneOp::Undo));
    rig.edit(typed("", "b"));
    rig.hold = false;
    rig.held.clear();
    rig.fault(Fault::WorkerError);
    assert_eq!(rig.sup.drafts().len(), 3);
    assert_eq!(
        rig.sup.export_when_idle(LocalFormat::Drawio),
        Err(WebErrorCode::Conflict)
    );
}

/// Put an accepted edit in `journal`. The state is the text, for a document that has only
/// that.
fn log_typed(journal: &mut Journal, edit: &TypedText, now: &mut String, next: u32) {
    let state = |text: &str| {
        let mut state = [0; 32];
        state[..4].copy_from_slice(&text_sum(text).to_le_bytes());
        state
    };
    let op = Op {
        id: [next as u8; 16],
        command: Command::SceneOp(SceneOp::Type(edit.clone())),
    };
    let reserved = journal.reserve(&op).expect("room for one more letter");
    let before = state(now);
    *now = edit.apply(now).unwrap();
    let fingerprint = state(now);
    journal.record(
        reserved,
        Entry {
            op,
            next,
            fingerprint,
        },
        before,
    );
}

#[test]
fn a_day_of_typing_fits_in_the_journal_one_entry_for_each_visit() {
    const VISITS: usize = 600;
    const LETTERS: usize = 200;
    let mut journal = Journal::default();
    let mut texts = [String::new(), String::new()];
    let mut rev = 0;
    for visit in 0..VISITS {
        let node = visit % 2;
        let text = &mut texts[node];
        let key = ["م", "e"][visit / 2 % 2];
        for i in 0..LETTERS {
            // The first key of a visit replaces the old text. Now and then one is wrong.
            let mut edit = letter(node as u64, text, key, TypeJoin::Run);
            if i == 0 {
                edit.start = 0;
                edit.join = TypeJoin::New;
            } else if i % 50 == 49 {
                edit.start -= key.len() as u32;
                edit.text.clear();
            }
            rev += 1;
            log_typed(&mut journal, &edit, text, rev);
        }
    }
    const { assert!(VISITS * LETTERS > 100_000) };
    assert_eq!(journal.len(), VISITS);
    assert!(journal.used() < JOURNAL_CAP_BYTES / 8, "{}", journal.used());
    assert!(!journal.needs_checkpoint());

    // Replayed, the log gives the same texts and revision, a visit at a time.
    let mut again = [String::new(), String::new()];
    let mut at = 0;
    for entry in journal.entries() {
        let Command::SceneOp(SceneOp::Type(edit)) = &entry.op.command else {
            panic!("only typing");
        };
        let TextPlace::On(SceneTarget::Node { node, .. }) = edit.place else {
            panic!("only nodes");
        };
        let text = &mut again[node as usize];
        *text = edit.apply(text).unwrap();
        at += edit.steps;
        assert_eq!(edit.join, TypeJoin::New, "an undo step of its own");
        assert_eq!(at, entry.next);
    }
    assert_eq!((again, at), (texts, rev));
}

#[test]
fn the_journal_joins_only_what_replays_the_same() {
    let mut journal = Journal::default();
    let mut now = "Plan".to_owned();
    let mut next = 0;
    let mut log = |journal: &mut Journal, edit: TypedText| {
        next += 1;
        log_typed(journal, &edit, &mut now, next);
        journal.len()
    };
    assert_eq!(log(&mut journal, letter(1, "Plan", "s", TypeJoin::New)), 1);
    assert_eq!(log(&mut journal, letter(1, "Plans", "!", TypeJoin::Run)), 1);
    // Another place in the text, then a new visit.
    let mut step = letter(1, "Plans!", "A ", TypeJoin::Step);
    (step.start, step.end) = (0, 0);
    assert_eq!(log(&mut journal, step), 2);
    assert_eq!(
        log(&mut journal, letter(1, "A Plans!", "x", TypeJoin::New)),
        3
    );
    // Typed and taken back: a Redo is left, so both edits stay.
    let mut back = letter(1, "A Plans!x", "", TypeJoin::Run);
    back.start -= 1;
    assert_eq!(log(&mut journal, back), 4);
}

/// A deck is asked what its file would lose before it is saved. When the worker breaks or
/// does not know, the user is told that nothing was saved.
#[test]
fn a_save_whose_question_is_not_answered_is_told() {
    for breaks in [true, false] {
        let mut rig = Rig::ready();
        rig.hold = breaks;
        let ask = rig.sup.losses_when_idle(LocalFormat::Pptx, false).unwrap();
        rig.run(ask);
        if breaks {
            assert!(rig.export_failed.is_empty(), "still on its way");
            rig.hold = false;
            rig.fault(Fault::WorkerError);
            assert_eq!(rig.export_failed, [WebErrorCode::Trap]);
        } else {
            // This engine has no decks.
            assert_eq!(rig.export_failed.len(), 1);
        }
        assert!(rig.exported.is_empty());
        assert_eq!(rig.sup.stage(), Stage::Ready);
    }
}

/// Two saves that wait for the same edit are two files. When the edit is refused, or the
/// document is closed before it is made, both are told to have failed.
#[test]
fn every_save_that_waits_for_an_edit_ends_in_a_file_or_a_message() {
    const FORMATS: [LocalFormat; 2] = [LocalFormat::PlainText, LocalFormat::Docx];
    let waiting_in = |formats: [LocalFormat; 2], edit: Command| {
        // The test engine writes only the format it opened, and only if that is text.
        let mut rig = Rig::new(WebEngine::Nosos);
        let actions = rig.sup.start(DocSource::Bytes {
            format: LocalFormat::PlainText,
            bytes: Rc::from("".as_bytes()),
        });
        rig.run(actions);
        rig.hold = true;
        rig.edit(edit);
        for format in formats {
            assert!(rig.sup.export_when_idle(format).unwrap().is_empty());
        }
        assert!(rig.sup.is_saving());
        rig
    };
    let waiting = |edit| waiting_in(FORMATS, edit);
    // The save that cannot be written takes the other one with it neither before nor after.
    for formats in [FORMATS, [FORMATS[1], FORMATS[0]]] {
        let mut rig = waiting_in(formats, insert(0, "both"));
        rig.release();
        let failed = &rig.export_failed;
        assert_eq!(rig.exported, [b"both".to_vec()], "{formats:?}: {failed:?}");
        // This engine writes text only, and says so.
        assert_eq!(rig.export_failed, [WebErrorCode::UnsafeExport]);
        assert!(!rig.sup.is_saving());
    }

    let mut rig = waiting(insert(99, "x"));
    rig.release();
    assert_eq!(rig.export_failed, [WebErrorCode::Conflict; 2]);
    assert!(rig.exported.is_empty());

    let mut rig = waiting(insert(0, "closed"));
    let actions = rig.sup.close();
    rig.run(actions);
    assert_eq!(rig.export_failed, [WebErrorCode::Cancelled; 2]);
    assert!(rig.exported.is_empty());
    assert!(!rig.sup.is_saving());
}

/// Diagrams, slides and sheets wait for the bold font before they are laid out, other
/// documents do not load it, and a missing one keeps nobody from opening a file.
#[test]
fn the_bold_font_comes_before_a_diagram_deck_or_sheet_is_opened() {
    use maktab_protocol::web::scene::SceneTarget;
    let bold = support::pack(
        PackId::Weights,
        1,
        &[support::FaceSpec {
            weight: 700,
            ..support::face(FaceFamily::Carlito, support::latin_font())
        }],
    );
    let opened = |posts: &[(Request, bool)]| {
        posts
            .iter()
            .filter(|(request, _)| matches!(request, Request::New { .. } | Request::Install(_)))
            .map(|(request, _)| matches!(request, Request::New { .. }))
            .collect::<Vec<_>>()
    };
    for (engine, there, packs) in [
        (
            WebEngine::Shara2e7,
            true,
            vec![PackId::Base, PackId::Weights],
        ),
        (WebEngine::Rosoom, true, vec![PackId::Base, PackId::Weights]),
        (
            WebEngine::Shara2e7,
            false,
            vec![PackId::Base, PackId::Weights],
        ),
        (
            WebEngine::Jadawel,
            true,
            vec![PackId::Base, PackId::Weights],
        ),
        (
            WebEngine::Jadawel,
            false,
            vec![PackId::Base, PackId::Weights],
        ),
        (WebEngine::Nosos, true, vec![PackId::Base]),
    ] {
        let mut rig = Rig::new(engine);
        rig.sup = WorkerSupervisor::new(
            engine,
            WORKER_PATH.to_owned(),
            vec![rig.base.key, bold.key],
            SESSION,
            false,
        );
        rig.weights = there.then(|| bold.clone());
        let actions = rig.sup.start(DocSource::Blank { rtl: false });
        rig.run(actions);
        assert_eq!(rig.sup.stage(), Stage::Ready, "{engine:?} {there}");
        assert_eq!(rig.pack_requests, packs, "{engine:?} {there}");
        let installs = if packs.len() == 2 && there { 2 } else { 1 };
        let mut order = vec![false; installs];
        order.push(true);
        assert_eq!(opened(&rig.posts), order, "{engine:?} {there}");
        if engine != WebEngine::Shara2e7 {
            continue;
        }

        let target = Some(SceneTarget::Shape { slide: 1, shape: 1 });
        let actions = rig.sup.scene_edit_text(target);
        rig.run(actions);
        assert_eq!(rig.faces.len(), 2);
        assert_eq!(rig.bold_faces.len(), usize::from(there));

        // A worker that takes over lays the document out as the one before it did, even
        // when the bold font can no longer be loaded, or only now can be.
        rig.weights = (!there).then(|| bold.clone());
        rig.pack_requests.clear();
        rig.posts.clear();
        rig.fault(Fault::WorkerError);
        assert_eq!(rig.sup.stage(), Stage::Ready);
        assert_eq!(rig.pack_requests, [PackId::Base]);
        assert_eq!(opened(&rig.posts), order, "{engine:?} {there}");
    }
}

/// A diagram or deck of `Rig` that can have the bold font, not opened yet.
fn rig_with_bold() -> Rig {
    let bold = support::pack(
        PackId::Weights,
        1,
        &[support::FaceSpec {
            weight: 700,
            ..support::face(FaceFamily::Carlito, support::latin_font())
        }],
    );
    let mut rig = Rig::new(WebEngine::Shara2e7);
    rig.sup = WorkerSupervisor::new(
        WebEngine::Shara2e7,
        WORKER_PATH.to_owned(),
        vec![rig.base.key, bold.key],
        SESSION,
        false,
    );
    rig.weights = Some(bold);
    rig
}

#[test]
fn a_bold_font_that_stalls_does_not_keep_a_deck_from_opening() {
    let mut rig = rig_with_bold();
    rig.stalled_weights = true;
    let actions = rig.sup.start(DocSource::Blank { rtl: false });
    rig.run(actions);
    assert_eq!(rig.sup.stage(), Stage::Installing);
    let (generation, request, _) = *rig
        .watches
        .iter()
        .find(|(.., ms)| *ms == BOLD_WAIT_MS)
        .expect("the wait has a limit");
    let actions = rig.sup.timed_out(SESSION, generation, request);
    rig.run(actions);
    assert_eq!(rig.sup.stage(), Stage::Ready);

    // What comes later is for the next document. This one keeps the letters it has.
    let posts = rig.posts.len();
    let bytes: Rc<[u8]> = rig.weights.as_ref().unwrap().compressed.clone().into();
    let actions = rig.sup.pack_loaded(PackId::Weights, bytes);
    assert!(actions.is_empty());
    rig.stalled_weights = false;
    rig.pack_requests.clear();
    rig.fault(Fault::WorkerError);
    assert_eq!(rig.sup.stage(), Stage::Ready);
    assert_eq!(rig.pack_requests, [PackId::Base]);
    let bold = |(request, _): &(Request, bool)| matches!(request, Request::Install(key) if key.id == PackId::Weights);
    assert!(!rig.posts[posts..].iter().any(bold));

    // With the font there in time, the limit changes nothing.
    let mut rig = rig_with_bold();
    let actions = rig.sup.start(DocSource::Blank { rtl: false });
    rig.run(actions);
    assert_eq!(rig.sup.stage(), Stage::Ready);
    let (generation, request, _) = *rig
        .watches
        .iter()
        .find(|(.., ms)| *ms == BOLD_WAIT_MS)
        .expect("the wait has a limit");
    assert!(rig.sup.timed_out(SESSION, generation, request).is_empty());
    assert_eq!(rig.sup.stage(), Stage::Ready);
}

/// Edits made to a document with bold letters are not done again in one without them.
#[test]
fn edits_are_kept_when_a_new_worker_refuses_the_bold_font() {
    use maktab_protocol::web::frame::SceneEdit;
    let mut rig = rig_with_bold();
    let actions = rig.sup.start(DocSource::Blank { rtl: false });
    rig.run(actions);
    rig.edit(Command::Scene(SceneEdit {
        node: 1,
        dx: 5,
        dy: 5,
    }));
    assert_eq!(rig.sup.rev(), 1);
    rig.refuse_weights = true;
    rig.fault(Fault::WorkerError);
    assert_eq!(rig.sup.status(), EngineStatus::FontsUnavailable);

    // The next try has it again, and everything is there.
    rig.refuse_weights = false;
    let actions = rig.sup.retry();
    rig.run(actions);
    assert_eq!(rig.sup.stage(), Stage::Ready);
    assert_eq!(rig.sup.rev(), 1);
}

/// A number typed into a sheet can widen its column, and a bold one needs another width.
#[test]
fn a_sheet_keeps_its_bold_font_for_a_new_worker_or_its_edits() {
    use maktab_protocol::web::frame::SheetEdit;
    let mut rig = rig_with_bold();
    let packs = vec![rig.base.key, rig.weights.as_ref().unwrap().key];
    rig.engine = WebEngine::Jadawel;
    rig.sup = WorkerSupervisor::new(
        WebEngine::Jadawel,
        WORKER_PATH.to_owned(),
        packs,
        SESSION,
        false,
    );
    let actions = rig.sup.start(DocSource::Blank { rtl: false });
    rig.run(actions);
    let number = |row| {
        Command::Sheet(SheetEdit {
            sheet: 0,
            row,
            col: 0,
            input: "1234567890".into(),
        })
    };
    rig.edit(number(0));
    assert_eq!(rig.sup.rev(), 1);

    // The font is no longer there to load. The bytes from before are used.
    let weights = rig.weights.take();
    rig.fault(Fault::WorkerError);
    assert_eq!((rig.sup.stage(), rig.sup.rev()), (Stage::Ready, 1));

    // The next worker does not take them. That is said, and nothing is lost. Without an edit
    // in between, a second crash would stop the document whatever the font does.
    rig.edit(number(1));
    rig.weights = weights;
    rig.refuse_weights = true;
    rig.fault(Fault::WorkerError);
    assert_eq!(rig.sup.status(), EngineStatus::FontsUnavailable);
    rig.refuse_weights = false;
    let actions = rig.sup.retry();
    rig.run(actions);
    assert_eq!((rig.sup.stage(), rig.sup.rev()), (Stage::Ready, 2));
}

/// A long text takes a slow machine longer than a letter, and so does what waits behind it. A
/// worker that says nothing is started again all the same.
#[test]
fn a_long_text_gives_the_worker_more_time_until_it_is_drawn() {
    let mut rig = Rig::ready();
    rig.drop_replies = true;
    rig.edit(insert(0, &"x".repeat(100 * 1024)));
    let (generation, request, ms) = *rig.watches.last().unwrap();
    assert_eq!(ms, EDIT_WATCHDOG_MS + 100 * EDIT_WATCHDOG_MS_PER_KB);
    // Asked for behind it, a page waits for the text too.
    let before = rig.watches.len();
    let actions = rig.sup.set_viewport(view(320, 96));
    rig.run(actions);
    assert!(rig.watches.len() > before);
    for (.., ms) in &rig.watches[before..] {
        assert_eq!(*ms, EDIT_WATCHDOG_MS + 100 * EDIT_WATCHDOG_MS_PER_KB);
    }
    rig.drop_replies = false;
    let actions = rig.sup.timed_out(SESSION, generation, request);
    rig.run(actions);
    assert_eq!(rig.spawned, [1, 2]);

    // Once it is drawn a letter has the time of a letter.
    let mut rig = Rig::ready();
    let actions = rig.sup.set_viewport(view(320, 96));
    rig.run(actions);
    rig.edit(insert(0, &"x".repeat(100 * 1024)));
    rig.edit(insert(0, "a"));
    assert_eq!(rig.watches.last().unwrap().2, EDIT_WATCHDOG_MS);
    // An undo or redo may put all of the long text in again.
    rig.edit(Command::Doc(maktab_protocol::web::frame::DocEdit::Redo));
    assert_eq!(
        rig.watches.last().unwrap().2,
        EDIT_WATCHDOG_MS + 100 * EDIT_WATCHDOG_MS_PER_KB
    );
}

/// While letters wait, the page is not drawn after each of them, only now and then and at the
/// end. One letter alone is drawn at once.
#[test]
fn a_page_is_not_drawn_for_every_letter_that_waits() {
    let mut rig = Rig::new(WebEngine::Nosos);
    let actions = rig.sup.set_viewport(view(64, 32));
    rig.run(actions);
    let actions = rig.sup.start(DocSource::Blank { rtl: false });
    rig.run(actions);
    let paints = rig.paints;
    rig.edit(insert(0, "x"));
    assert_eq!(rig.paints - paints, 1);

    let (paints, drawn) = (rig.paints, rig.drawn.len());
    rig.hold = true;
    for _ in 0..40 {
        rig.edit(insert(0, "x"));
    }
    // One message after the other, as a browser hands them over. `release` answers each before
    // the ones that were sent ahead of the answer: the edits would overtake the question for a
    // page, and the worker refuses a question older than the last one.
    let mut shown = vec![rig.sup.rev()];
    while let Some(action) = rig.held.pop_front() {
        let HostAction::Post {
            generation,
            header,
            attachment,
        } = action
        else {
            panic!("only posts are held");
        };
        let before = rig.drawn.len();
        rig.deliver(generation, &header, attachment.as_deref());
        if rig.drawn.len() > before {
            shown.push(rig.sup.rev());
        }
    }
    assert_eq!(rig.sup.rev(), 41);
    let count = rig.paints - paints;
    assert!((2..=8).contains(&count), "{count} pages for 40 letters");
    // Every page that was asked for is shown, the first ones while letters still wait.
    assert_eq!(rig.drawn.len() - drawn, count);
    assert_eq!(rig.discarded, 0);
    assert!(shown[1] < 41 && shown.last() == Some(&41), "{shown:?}");
    // The question itself is answered behind the edit that was sent before it.
    let most = MAX_UNDRAWN_EDITS + 2;
    assert!(
        shown.windows(2).all(|pair| pair[1] - pair[0] <= most),
        "{shown:?}"
    );
    assert!(!rig.sup.is_painting() && rig.sup.is_settled());
}

/// A diagram that is on screen, and rests on a screen with more pixels than one picture has.
fn resting_diagram() -> Rig {
    let mut rig = Rig::new(WebEngine::Rosoom);
    let actions = rig.sup.start(DocSource::Blank { rtl: false });
    rig.run(actions);
    let actions = rig.sup.set_sharp(Some(view(3000, 1500)));
    rig.run(actions);
    let actions = rig.sup.set_viewport(view(320, 96));
    rig.run(actions);
    assert!(!rig.drawn.is_empty() && rig.sharp.is_empty() && rig.rests > 0);
    rig
}

/// Its time to rest is over.
fn sharpen(rig: &mut Rig) {
    let actions = rig.sup.sharpen();
    rig.run(actions);
}

/// Each pixel of the picture came once, and it was shown with the last part only.
fn is_one_sharp_picture(rig: &Rig) {
    let of = rig.sup.sharp().unwrap();
    let ends: Vec<bool> = rig.sharp.iter().map(|part| part.3).collect();
    assert_eq!(ends, [false, false, false, true]);
    let covered: u32 = rig.sharp.iter().map(|(frame, ..)| frame.w * frame.h).sum();
    assert_eq!(covered, of.w * of.h);
    for (frame, dx, dy, _) in &rig.sharp {
        assert_eq!((frame.x - of.x, frame.y - of.y), (*dx, *dy));
    }
}

#[test]
fn a_diagram_that_rests_is_drawn_in_all_pixels_of_the_screen() {
    let mut rig = resting_diagram();
    let drawn = rig.drawn.len();
    sharpen(&mut rig);
    is_one_sharp_picture(&rig);
    assert_eq!(rig.drawn.len(), drawn, "the usual picture stays as it is");
    assert_eq!(rig.discarded, 0);
    // The same again asks for nothing.
    let rests = rig.rests;
    let of = rig.sup.sharp();
    assert!(rig.sup.set_sharp(of).is_empty());
    assert_eq!(rig.rests, rests);

    // Where one picture has all pixels there is nothing more to draw.
    let actions = rig.sup.set_sharp(None);
    rig.run(actions);
    let posts = rig.posts.len();
    sharpen(&mut rig);
    assert_eq!((rig.posts.len(), rig.rests), (posts, rests));
}

/// Whatever changes while the parts come: none of them is shown, and once it rests again
/// all of them are asked for anew.
#[test]
fn a_change_throws_away_the_parts_of_a_sharp_picture() {
    use maktab_protocol::web::scene::{SceneDelta, SceneTrial};
    let edit = || SceneOp::Move {
        target: SceneTarget::Node { page: 0, node: 1 },
        delta: SceneDelta::new(20.0, 10.0).unwrap(),
    };
    type Change<'a> = &'a dyn Fn(&mut Rig) -> Vec<HostAction>;
    let changes: [(&str, Change<'_>); 7] = [
        ("an edit, which is refused", &|rig| {
            rig.sup.edit(Command::SceneOp(edit())).unwrap()
        }),
        ("another page", &|rig| rig.sup.set_scene_page(1)),
        ("another place", &|rig| {
            let at = |view| Viewport { x: 40, ..view };
            let mut actions = rig.sup.set_sharp(Some(at(view(3000, 1500))));
            actions.extend(rig.sup.set_viewport(at(view(320, 96))));
            actions
        }),
        (
            "a pixel of the screen, which is none of the usual picture",
            &|rig| {
                rig.sup.set_sharp(Some(Viewport {
                    x: 1,
                    ..view(3000, 1500)
                }))
            },
        ),
        ("another size, and the one before again", &|rig| {
            let of = rig.sup.sharp();
            let mut actions = rig.sup.set_sharp(Some(view(2900, 1500)));
            actions.extend(rig.sup.set_sharp(of));
            actions
        }),
        ("a hidden tab", &|rig| rig.sup.set_visible(false)),
        ("a drag", &|rig| {
            rig.sup.scene_try(Some(SceneTrial::Edit(edit())))
        }),
    ];
    for (what, change) in changes {
        let mut rig = resting_diagram();
        rig.hold = true;
        sharpen(&mut rig);
        assert_eq!(rig.held.len(), 1, "one part is asked for at a time");
        let actions = change(&mut rig);
        rig.run(actions);
        let (rests, discarded) = (rig.rests, rig.discarded);
        rig.release();
        assert!(rig.sharp.is_empty(), "{what}");
        assert!(rig.discarded > discarded, "{what}");
        assert!(rig.rests > rests, "{what}: it is asked for again");
        assert_eq!(rig.sup.stage(), Stage::Ready, "{what}");
        // Nothing sharp is drawn while something is dragged or nobody sees it.
        if matches!(what, "a drag" | "a hidden tab") {
            sharpen(&mut rig);
            assert!(rig.sharp.is_empty(), "{what}");
            let rests = rig.rests;
            let mut actions = rig.sup.scene_try(None);
            actions.extend(rig.sup.set_visible(true));
            rig.run(actions);
            assert!(rig.rests > rests, "{what}");
        }
        sharpen(&mut rig);
        is_one_sharp_picture(&rig);
    }
}

/// While an edit is on its way nothing sharp is asked for, but it is not forgotten.
#[test]
fn a_sharp_picture_waits_for_an_edit() {
    let mut rig = resting_diagram();
    rig.hold = true;
    rig.edit(Command::SceneOp(SceneOp::Undo));
    let (posts, rests) = (rig.held.len(), rig.rests);
    sharpen(&mut rig);
    assert_eq!((rig.held.len(), rig.rests), (posts, rests + 1));
    rig.release();
    sharpen(&mut rig);
    is_one_sharp_picture(&rig);
}

/// The worker cannot draw it: what is on screen stays, nobody hears of it and it is not
/// asked for again until something changes.
#[test]
fn a_sharp_picture_that_fails_changes_nothing() {
    let mut rig = resting_diagram();
    rig.refuse_pictures = true;
    let (statuses, rests) = (rig.statuses.len(), rig.rests);
    sharpen(&mut rig);
    assert!(rig.sharp.is_empty() && !rig.sup.is_painting());
    assert_eq!((rig.statuses.len(), rig.rests), (statuses, rests));
    assert_eq!(rig.sup.stage(), Stage::Ready);
    rig.refuse_pictures = false;
    sharpen(&mut rig);
    is_one_sharp_picture(&rig);

    // A worker that ends over something else has a successor that draws them too.
    rig.sharp.clear();
    rig.fault(Fault::WorkerError);
    assert_eq!(rig.sup.stage(), Stage::Ready);
    sharpen(&mut rig);
    is_one_sharp_picture(&rig);
}

/// The worker does not finish a part of a sharp picture in time, or ends over it. The
/// document can do without: it gets no more of them, keeps the edit that waited behind, and
/// has the restarts it had.
#[test]
fn a_sharp_picture_never_stops_the_editor() {
    let undo = || Command::SceneOp(SceneOp::Undo);
    for crash_first in [false, true] {
        let mut rig = resting_diagram();
        let mut faults = [crash_first, !crash_first].into_iter();
        // One while it is drawn, which does not count.
        rig.hold = true;
        sharpen(&mut rig);
        let (generation, request, _) = *rig.watches.last().unwrap();
        rig.edit(undo());
        let behind = rig.watches.last().unwrap().2;
        assert!(
            behind >= 2 * EDIT_WATCHDOG_MS,
            "it has its time after the part"
        );
        rig.held.clear();
        rig.hold = false;
        let mut fail = |rig: &mut Rig, request| {
            let generation = rig.sup.generation();
            let actions = if faults.next().unwrap() {
                rig.sup.fault(generation, Fault::WorkerError)
            } else {
                rig.sup.timed_out(SESSION, generation, request)
            };
            assert!(!actions.is_empty());
            rig.run(actions);
            assert_eq!(rig.sup.stage(), Stage::Ready);
        };
        fail(&mut rig, request);
        assert!(rig.sup.generation() > generation);
        assert!(rig.sup.drafts().is_empty(), "nobody has to send it again");
        assert_eq!(
            (rig.applies(), rig.rejected.len()),
            (1, 1),
            "it was sent anew"
        );

        // No more of them, whatever changes.
        let posts = rig.posts.len();
        let actions = rig.sup.set_sharp(Some(view(2900, 1500)));
        rig.run(actions);
        sharpen(&mut rig);
        assert_eq!(rig.posts.len(), posts);
        assert!(rig.sharp.is_empty());

        // The other kind over something else: the document still has its own restart.
        rig.hold = true;
        let actions = rig.sup.set_viewport(view(330, 96));
        rig.run(actions);
        let request = rig.watches.last().unwrap().1;
        rig.held.clear();
        rig.hold = false;
        fail(&mut rig, request);
        rig.edit(undo());
        assert_eq!(rig.applies(), 2, "it can be edited");
        assert_eq!(rig.sup.stage(), Stage::Ready);

        // Another document has its own.
        let actions = rig.sup.start(DocSource::Blank { rtl: false });
        rig.run(actions);
        sharpen(&mut rig);
        assert!(rig.sharp.last().is_some_and(|part| part.3));
    }
}

/// The shell cannot draw the parts: it tries once more, and then not for ever while nobody
/// does anything.
#[test]
fn a_sharp_picture_that_cannot_be_drawn_is_given_up() {
    let mut rig = resting_diagram();
    rig.fail_sharp = true;
    for again in [true, false] {
        let rests = rig.rests;
        sharpen(&mut rig);
        assert!(rig.sharp.is_empty());
        assert_eq!(rig.rests > rests, again);
    }
    let (posts, rests) = (rig.posts.len(), rig.rests);
    let actions = rig.sup.set_sharp(Some(view(2900, 1500)));
    rig.run(actions);
    sharpen(&mut rig);
    assert_eq!((rig.posts.len(), rig.rests), (posts, rests));
    assert_eq!(rig.sup.stage(), Stage::Ready);

    // Another document has its own two.
    let actions = rig.sup.start(DocSource::Blank { rtl: false });
    rig.run(actions);
    sharpen(&mut rig);
    assert!(rig.sharp.is_empty());
    rig.fail_sharp = false;
    sharpen(&mut rig);
    is_one_sharp_picture(&rig);
}

/// Like [`Rig::run`], but as between a page and its worker: what is sent together arrives
/// together, and only then is the first of it answered. Answered at once, the release of a
/// picture would overtake the saves sent with it, and the worker refuses what comes late.
fn run_in_order(rig: &mut Rig, actions: Vec<HostAction>) {
    rig.hold = true;
    rig.run(actions);
    while let Some(sent) = rig.held.pop_front() {
        let HostAction::Post {
            generation,
            header,
            attachment,
        } = sent
        else {
            panic!("only what is sent is held: {sent:?}");
        };
        rig.deliver(generation, &header, attachment.as_deref());
    }
    rig.hold = false;
}

/// The worker fails over a part of a sharp picture while saves wait behind it. They had no
/// part in that: the next worker gets each of them once and in their order.
#[test]
fn a_save_behind_a_sharp_picture_is_made_all_the_same() {
    const FORMATS: [LocalFormat; 2] = [LocalFormat::Svg, LocalFormat::MaktabDiagram];
    for (crash, asks) in [(false, false), (false, true), (true, false), (true, true)] {
        let mut rig = resting_diagram();
        rig.hold = true;
        sharpen(&mut rig);
        let (generation, part, _) = *rig.watches.last().unwrap();
        for format in FORMATS {
            let save = if asks {
                rig.sup.losses_when_idle(format, true)
            } else {
                rig.sup.export_when_idle(format)
            };
            rig.run(save.unwrap());
        }
        rig.held.clear();
        let posts = rig.posts.len();
        let actions = if crash {
            rig.sup.fault(generation, Fault::WorkerError)
        } else {
            rig.sup.timed_out(SESSION, generation, part)
        };
        assert!(rig.sup.is_saving());
        run_in_order(&mut rig, actions);
        assert_eq!(rig.sup.stage(), Stage::Ready);
        if asks {
            // The user is asked about one after the other, and wants both.
            for format in FORMATS {
                let save = rig.sup.export_when_idle(format).unwrap();
                run_in_order(&mut rig, save);
            }
        }

        let sent: Vec<_> = rig.posts[posts..]
            .iter()
            .filter_map(|(request, _)| match request {
                Request::Export(format) => Some(Some(*format)),
                Request::Scene(SceneRequest::Losses { rtl: true }) => Some(None),
                _ => None,
            })
            .collect();
        let [first, second] = FORMATS.map(Some);
        if asks {
            assert_eq!(sent, [None, first, None, second]);
        } else {
            assert_eq!(sent, [first, second]);
        }
        // The test engine writes only the format it opened, and says so to the other one.
        assert_eq!(rig.exported.len(), 1);
        assert_eq!(rig.export_failed, [WebErrorCode::UnsafeExport]);
        assert!(!rig.sup.is_saving());
    }
}

/// What was drawn of a sharp picture is gone: the part on its way is not shown, and all of
/// them come after the next picture.
#[test]
fn a_sharp_picture_whose_canvas_is_given_back_is_drawn_anew() {
    let mut rig = resting_diagram();
    rig.hold = true;
    sharpen(&mut rig);
    rig.sup.drop_sharp(false);
    rig.release();
    assert!(rig.sharp.is_empty());
    sharpen(&mut rig);
    is_one_sharp_picture(&rig);
}

/// A diagram that rests, with its sharp picture on screen.
fn sharp_diagram() -> Rig {
    let mut rig = resting_diagram();
    sharpen(&mut rig);
    is_one_sharp_picture(&rig);
    assert!(!rig.sup.usual_is_old());
    rig
}

/// The sharp pictures that were asked for: on which each builds, its own number, and
/// whether it is of a drag.
fn redraws(rig: &Rig) -> Vec<(u32, u32, bool)> {
    let asked = rig.posts.iter().filter_map(|(request, _)| match request {
        Request::Scene(SceneRequest::Redraw(ask)) => {
            Some((ask.base, ask.picture, ask.trial.is_some()))
        }
        _ => None,
    });
    asked.collect()
}

/// The edit of a diagram that the test engine knows.
fn nudge() -> Command {
    Command::Scene(maktab_protocol::web::frame::SceneEdit {
        node: 1,
        dx: 10,
        dy: 0,
    })
}

fn dragged_by(x: f32) -> Option<maktab_protocol::web::scene::SceneTrial> {
    use maktab_protocol::web::scene::{SceneDelta, SceneTrial};
    Some(SceneTrial::Edit(SceneOp::Move {
        target: SceneTarget::Node { page: 0, node: 1 },
        delta: SceneDelta::new(x, 10.0).unwrap(),
    }))
}

/// Edits and drags are drawn into the sharp picture, one on top of the other. The usual one
/// is not drawn for them, and there is no softer picture in between.
#[test]
fn what_changes_in_a_sharp_picture_is_drawn_into_it() {
    let mut rig = sharp_diagram();
    let (drawn, rests) = (rig.drawn.len(), rig.rests);
    rig.edit(nudge());
    rig.edit(nudge());
    assert_eq!(redraws(&rig), [(1, 2, false), (2, 3, false)]);
    for x in [20.0, 30.0] {
        let actions = rig.sup.scene_try(dragged_by(x));
        rig.run(actions);
    }
    let actions = rig.sup.scene_try(None);
    rig.run(actions);
    let asked = redraws(&rig);
    assert_eq!(asked[2..], [(3, 4, true), (4, 5, true), (5, 6, false)]);
    assert_eq!(rig.patched.len(), 5);
    assert!(rig.patched.iter().all(|areas| areas.len() == 1));
    assert!(rig.sup.usual_is_old());
    assert_eq!((rig.drawn.len(), rig.rests), (drawn, rests));
    // It is as sharp as it gets.
    let posts = rig.posts.len();
    sharpen(&mut rig);
    assert_eq!((rig.posts.len(), rig.discarded), (posts, 0));
}

/// Of the steps of a drag only the newest waits. One that comes too late is not shown, and
/// the next one builds on what is on screen.
#[test]
fn a_late_step_of_a_drag_is_left_out_of_a_sharp_picture() {
    let mut rig = sharp_diagram();
    rig.hold = true;
    for x in [20.0, 30.0, 40.0] {
        let actions = rig.sup.scene_try(dragged_by(x));
        rig.run(actions);
    }
    assert_eq!(rig.held.len(), 1, "the others wait");
    rig.release();
    assert_eq!(redraws(&rig), [(1, 2, true), (2, 3, true)]);
    let newest = rig
        .posts
        .iter()
        .rev()
        .find_map(|(request, _)| match request {
            Request::Scene(SceneRequest::Redraw(ask)) => Some(ask.trial.as_deref().cloned()),
            _ => None,
        });
    assert_eq!(newest, Some(dragged_by(40.0)));

    // It is given up while a step is on its way.
    rig.hold = true;
    let actions = rig.sup.scene_try(dragged_by(50.0));
    rig.run(actions);
    let actions = rig.sup.scene_try(None);
    rig.run(actions);
    let discarded = rig.discarded;
    rig.release();
    assert_eq!(rig.discarded, discarded + 1);
    assert_eq!(redraws(&rig)[2..], [(3, 4, true), (3, 5, false)]);
    assert!(rig.sup.is_idle() && !rig.sup.is_painting());
}

/// The usual picture comes when the sharp one is not enough: the worker cannot draw into it,
/// the shell cannot, it was given back or has another place. Then it gets sharp again.
#[test]
fn a_sharp_picture_that_cannot_be_kept_gives_way_to_the_usual_one() {
    type Loss<'a> = &'a dyn Fn(&mut Rig);
    let forgotten = |rig: &mut Rig| {
        rig.hold = true;
        rig.edit(nudge());
        // The edit is answered, and the picture after it is not.
        let Some(HostAction::Post {
            generation, header, ..
        }) = rig.held.pop_front()
        else {
            panic!("an edit is sent");
        };
        rig.deliver(generation, &header, None);
        let asked = rig.held.drain(..).find_map(|action| {
            let HostAction::Post { header, .. } = action else {
                return None;
            };
            let request = Envelope::<Request>::decode(&header).unwrap();
            matches!(request.body, Request::Scene(SceneRequest::Redraw(_))).then_some(request)
        });
        rig.hold = false;
        let none = Reply::Scene(maktab_protocol::web::scene::SceneReply::Redrawn(None));
        let reply = asked.unwrap().head().with(none).encode().unwrap();
        let actions = rig.sup.reply(generation, &reply, Arrived::None);
        rig.run(actions);
    };
    let losses: [(&str, Loss<'_>); 5] = [
        ("the worker knows it no more", &forgotten),
        ("the worker refuses", &|rig| {
            // Once: the usual one is not refused.
            rig.hold = true;
            let actions = rig.sup.scene_try(dragged_by(20.0));
            rig.run(actions);
            let actions = rig.sup.scene_try(None);
            rig.run(actions);
            rig.refuse_pictures = true;
            let Some(HostAction::Post {
                generation, header, ..
            }) = rig.held.pop_front()
            else {
                panic!("a picture is asked for");
            };
            rig.deliver(generation, &header, None);
            rig.refuse_pictures = false;
            rig.release();
        }),
        ("the shell cannot draw", &|rig| {
            rig.fail_sharp = true;
            rig.edit(nudge());
            rig.fail_sharp = false;
        }),
        ("a hidden tab", &|rig| {
            let actions = rig.sup.set_visible(false);
            rig.run(actions);
            let posts = rig.posts.len();
            let actions = rig.sup.drop_sharp(false);
            rig.run(actions);
            assert_eq!(rig.posts.len(), posts, "nobody sees it");
            let actions = rig.sup.set_visible(true);
            rig.run(actions);
        }),
        ("another place on the screen", &|rig| {
            let at = Viewport {
                x: 1,
                ..view(3000, 1500)
            };
            let actions = rig.sup.set_sharp(Some(at));
            rig.run(actions);
            // The usual one has the same place as before.
            let actions = rig.sup.set_viewport(view(320, 96));
            rig.run(actions);
        }),
    ];
    for (what, lose) in losses {
        let mut rig = sharp_diagram();
        rig.edit(nudge());
        assert!(rig.sup.usual_is_old(), "{what}");
        rig.sharp.clear();
        let (drawn, rests) = (rig.drawn.len(), rig.rests);
        lose(&mut rig);
        assert_eq!(rig.drawn.len(), drawn + 1, "{what}");
        assert!(!rig.sup.usual_is_old() && !rig.sup.is_painting(), "{what}");
        assert!(rig.rests > rests, "{what}");
        sharpen(&mut rig);
        is_one_sharp_picture(&rig);
        // The next change is drawn into the new one.
        let patched = rig.patched.len();
        rig.edit(nudge());
        assert_eq!(rig.patched.len(), patched + 1, "{what}");
        assert_eq!(rig.sup.stage(), Stage::Ready, "{what}");
    }
}

/// The first edit is on its way into a sharp picture, which gets another place on the screen,
/// and then the worker refuses it. The usual picture shows the edit.
#[test]
fn an_edit_that_is_refused_in_a_sharp_picture_that_moved_is_seen() {
    let mut rig = sharp_diagram();
    rig.sharp.clear();
    let drawn = rig.drawn.len();
    rig.hold = true;
    rig.edit(nudge());
    let deliver_held = |rig: &mut Rig| {
        for action in std::mem::take(&mut rig.held) {
            let HostAction::Post {
                generation, header, ..
            } = action
            else {
                panic!("only posts are held");
            };
            rig.deliver(generation, &header, None);
        }
    };
    deliver_held(&mut rig);
    assert_eq!(rig.sup.rev(), 1);
    assert!(!rig.sup.usual_is_old(), "nothing is drawn of it yet");

    let at = Viewport {
        x: 1,
        ..view(3000, 1500)
    };
    let actions = rig.sup.set_sharp(Some(at));
    rig.run(actions);
    // The usual one has the same place as before.
    let actions = rig.sup.set_viewport(view(320, 96));
    rig.run(actions);
    rig.refuse_pictures = true;
    deliver_held(&mut rig);
    rig.refuse_pictures = false;
    assert_eq!(redraws(&rig).len(), 1, "it was refused");
    assert_eq!(rig.drawn.len(), drawn);
    rig.release();
    assert_eq!(rig.drawn.len(), drawn + 1);
    assert!(rig.sup.is_idle() && !rig.sup.is_painting());
    sharpen(&mut rig);
    is_one_sharp_picture(&rig);
}

/// A worker that does not finish in time over a sharp picture is started again, as often as
/// before, and the usual picture has everything.
#[test]
fn a_change_that_hangs_in_a_sharp_picture_does_not_stop_the_editor() {
    let mut rig = sharp_diagram();
    rig.hold = true;
    let actions = rig.sup.scene_try(dragged_by(20.0));
    rig.run(actions);
    let (generation, request, _) = *rig.watches.last().unwrap();
    rig.edit(nudge());
    rig.held.clear();
    rig.hold = false;
    let drawn = rig.drawn.len();
    let actions = rig.sup.timed_out(SESSION, generation, request);
    run_in_order(&mut rig, actions);
    assert_eq!(rig.sup.stage(), Stage::Ready);
    assert!(rig.sup.drafts().is_empty() && rig.sup.is_idle());
    assert!(rig.rejected.is_empty(), "{:?}", rig.rejected);
    assert_eq!(rig.sup.rev(), 1);
    assert!(rig.drawn.len() > drawn && !rig.sup.usual_is_old());
    // The restart it has for something else is still there.
    rig.fault(Fault::WorkerError);
    assert_eq!(rig.sup.stage(), Stage::Ready);
}
