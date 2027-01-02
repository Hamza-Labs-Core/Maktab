//! Local file lifecycle, stale-save guards, overwrite conflict redirection, failed-close
//! abortion, multi-file queuing, and worker-crash recovery tests (`S01-01`).

use maktab_protocol::web::{
    LocalFormat, WebEngine, WebErrorCode, DEFAULT_SESSION_MEMORY_ALLOWANCE,
};
use maktab_web::a11y::{FocusTarget, LivePoliteness};
use maktab_web::files::{
    sanitize_download_name, sha256_bytes, FileStamp, LocalSource, PickerMode, PreservationFlags,
    SaveDestination, SaveIntent, SaveOutcome, WritableSink,
};
use maktab_web::locale::Locale;
use maktab_web::session::{
    InMemorySessionPort, Phase, PreparedSave, SessionPort, SessionSupervisor,
};

struct FakeWritableSink {
    written: Vec<u8>,
    fail_write: Option<WebErrorCode>,
    fail_close: Option<WebErrorCode>,
    aborted: bool,
    closed: bool,
    stamp: Option<FileStamp>,
}

impl FakeWritableSink {
    fn new() -> Self {
        Self {
            written: Vec::new(),
            fail_write: None,
            fail_close: None,
            aborted: false,
            closed: false,
            stamp: None,
        }
    }
}

impl WritableSink for FakeWritableSink {
    fn current_stamp(&mut self) -> Result<FileStamp, WebErrorCode> {
        self.stamp.ok_or(WebErrorCode::Permission)
    }

    fn write_all(&mut self, bytes: &[u8]) -> Result<(), WebErrorCode> {
        if let Some(err) = self.fail_write {
            return Err(err);
        }
        self.written.extend_from_slice(bytes);
        Ok(())
    }

    fn close(&mut self) -> Result<FileStamp, WebErrorCode> {
        if let Some(err) = self.fail_close {
            return Err(err);
        }
        self.closed = true;
        Ok(FileStamp::from_bytes(&self.written, 1_700_000_999))
    }

    fn abort(&mut self) {
        self.aborted = true;
        self.written.clear();
    }
}

struct TrappingPort {
    trap_on_export: bool,
    restarts: u32,
    fail_restart: bool,
    stale_ack: bool,
}

impl SessionPort for TrappingPort {
    fn open(&mut self, _engine: WebEngine, _source: &LocalSource) -> Result<(), WebErrorCode> {
        Ok(())
    }

    fn export(&mut self, _intent: &SaveIntent, draft: &[u8]) -> Result<Vec<u8>, WebErrorCode> {
        if self.trap_on_export {
            return Err(WebErrorCode::Trap);
        }
        Ok(draft.to_vec())
    }

    fn restart(
        &mut self,
        generation: u32,
        _source: &LocalSource,
        draft: &[u8],
    ) -> Result<u32, WebErrorCode> {
        self.restarts += 1;
        assert!(!draft.is_empty());
        if self.fail_restart {
            return Err(WebErrorCode::Trap);
        }
        Ok(if self.stale_ack {
            generation - 1
        } else {
            generation
        })
    }
}

#[test]
fn sha256_matches_nist_vectors_and_unchanged_download_is_byte_identical() {
    let empty_digest = sha256_bytes(b"");
    assert_eq!(
        empty_digest,
        [
            0xe3, 0xb0, 0xc4, 0x42, 0x98, 0xfc, 0x1c, 0x14, 0x9a, 0xfb, 0xf4, 0xc8, 0x99, 0x6f,
            0xb9, 0x24, 0x27, 0xae, 0x41, 0xe4, 0x64, 0x9b, 0x93, 0x4c, 0xa4, 0x95, 0x99, 0x1b,
            0x78, 0x52, 0xb8, 0x55
        ]
    );
    let abc_digest = sha256_bytes(b"abc");
    assert_eq!(
        abc_digest,
        [
            0xba, 0x78, 0x16, 0xbf, 0x8f, 0x01, 0xcf, 0xea, 0x41, 0x41, 0x40, 0xde, 0x5d, 0xae,
            0x22, 0x23, 0xb0, 0x03, 0x61, 0xa3, 0x96, 0x17, 0x7a, 0x9c, 0xb4, 0x10, 0xff, 0x61,
            0xf2, 0x00, 0x15, 0xad
        ]
    );

    let raw_pdf = b"%PDF-1.7\n1 0 obj\n<<>>\nendobj\n%%EOF\n";
    let mut sup =
        SessionSupervisor::mount(InMemorySessionPort::default(), Some(Locale::En), &["en"]);
    let src = LocalSource::from_bytes(
        "signed.pdf",
        raw_pdf,
        1_700_000_000,
        PickerMode::Fsa,
        true,
        DEFAULT_SESSION_MEMORY_ALLOWANCE,
    )
    .unwrap();
    sup.enqueue_sources([src]).unwrap();

    // Unchanged export returns the exact original bytes without invoking the writer port.
    let prepared = sup.prepare_save(SaveDestination::DownloadFallback);
    match prepared {
        PreparedSave::DownloadOffered {
            ticket,
            filename,
            mime_type,
            bytes,
        } => {
            assert_eq!(filename, "signed.pdf");
            assert_eq!(mime_type, "application/pdf");
            assert_eq!(bytes, raw_pdf);
            assert_eq!(sup.port().export_count, 0);
            assert!(sup.complete_save(
                ticket,
                SaveOutcome::DownloadOffered {
                    filename,
                    mime_type,
                    byte_len: bytes.len()
                }
            ));
            assert_eq!(sup.last_announcement().unwrap().message, "Download offered");
        }
        other => panic!("expected DownloadOffered, got {other:?}"),
    }
}

#[test]
fn stale_save_completion_never_clears_newer_dirty_revision() {
    let mut sup =
        SessionSupervisor::mount(InMemorySessionPort::default(), Some(Locale::En), &["en"]);
    let src = LocalSource::from_bytes(
        "notes.txt",
        b"v0",
        10,
        PickerMode::Input,
        false,
        DEFAULT_SESSION_MEMORY_ALLOWANCE,
    )
    .unwrap();
    sup.enqueue_sources([src]).unwrap();

    // Edit to rev 1 and begin saving rev 1.
    assert_eq!(sup.record_edit(b"v1".to_vec()), Ok(1));
    let PreparedSave::ReadyToWrite { ticket, bytes } = sup.prepare_save(SaveDestination::SaveCopy)
    else {
        panic!("expected ReadyToWrite");
    };
    assert_eq!(bytes, b"v1");

    // User makes a newer edit (rev 2) before rev 1 finishes closing on disk.
    assert_eq!(sup.record_edit(b"v2".to_vec()), Ok(2));

    let mut sink = FakeWritableSink::new();
    let outcome = sup.finish_writable_save(ticket, &bytes, &mut sink);
    assert!(matches!(outcome, SaveOutcome::Written(_)));
    assert!(sink.closed);
    // Rev 1 was saved, but rev 2 is still dirty!
    assert_eq!(sup.state().saved, 1);
    assert_eq!(sup.state().rev, 2);
    assert!(sup.state().is_dirty());
}

#[test]
fn download_fallback_retains_unconfirmed_dirty_work() {
    let mut sup =
        SessionSupervisor::mount(InMemorySessionPort::default(), Some(Locale::Ar), &["ar"]);
    let src = LocalSource::from_bytes(
        "تَقْرِير Q4 ٢٠٢٦.txt",
        b"v0",
        10,
        PickerMode::Input,
        false,
        DEFAULT_SESSION_MEMORY_ALLOWANCE,
    )
    .unwrap();
    sup.enqueue_sources([src]).unwrap();
    sup.record_edit(b"v1-edited".to_vec()).unwrap();

    let PreparedSave::DownloadOffered {
        ticket,
        filename,
        mime_type,
        bytes,
    } = sup.prepare_save(SaveDestination::DownloadFallback)
    else {
        panic!("expected DownloadOffered");
    };
    assert!(sup.complete_save(
        ticket,
        SaveOutcome::DownloadOffered {
            filename,
            mime_type,
            byte_len: bytes.len(),
        }
    ));
    assert!(sup.state().is_dirty());
    assert_eq!(sup.last_announcement().unwrap().message, "التنزيل متاح");
    sup.request_close().unwrap();
    assert!(sup.pending_close());
    assert!(sup.command_context(false).modal_open);
    sup.cancel_replace_dirty();
    assert_eq!(sup.draft_bytes(), b"v1-edited");
    sup.request_close().unwrap();
    sup.confirm_replace_dirty().unwrap();
    assert_eq!(sup.state().phase, Phase::Closed);
}

#[test]
fn overwrite_checks_permission_source_change_and_aborts_on_failed_close() {
    let mut sup =
        SessionSupervisor::mount(InMemorySessionPort::default(), Some(Locale::En), &["en"]);
    let src = LocalSource::from_bytes(
        "report.txt",
        b"initial",
        100,
        PickerMode::Fsa,
        true,
        DEFAULT_SESSION_MEMORY_ALLOWANCE,
    )
    .unwrap();
    let original_stamp = src.stamp;
    sup.enqueue_sources([src]).unwrap();
    sup.record_edit(b"edited".to_vec()).unwrap();

    // 1. Permission revoked -> Failed(Permission), zero export, still dirty.
    let denied = sup.prepare_save(SaveDestination::OverwriteOriginal {
        current_on_disk: original_stamp,
        permission_granted: false,
    });
    assert_eq!(
        denied,
        PreparedSave::Outcome(SaveOutcome::Failed(WebErrorCode::Permission))
    );
    assert!(sup.state().is_dirty());

    // 2. External disk change (mtime or digest mismatch) -> redirected to Save a copy.
    let changed_stamp = FileStamp::from_bytes(b"externally modified", 200);
    let conflict = sup.prepare_save(SaveDestination::OverwriteOriginal {
        current_on_disk: changed_stamp,
        permission_granted: true,
    });
    assert_eq!(
        conflict,
        PreparedSave::Outcome(SaveOutcome::RedirectedToCopy)
    );
    assert!(sup.state().is_dirty());

    // 3. Matching stamp + permission, but sink close fails -> abort() called, remains dirty.
    let PreparedSave::ReadyToWrite { ticket, bytes } =
        sup.prepare_save(SaveDestination::OverwriteOriginal {
            current_on_disk: original_stamp,
            permission_granted: true,
        })
    else {
        panic!("expected ReadyToWrite");
    };
    let mut failing_sink = FakeWritableSink::new();
    failing_sink.stamp = Some(original_stamp);
    failing_sink.fail_close = Some(WebErrorCode::Permission);
    let outcome = sup.finish_writable_save(ticket, &bytes, &mut failing_sink);
    assert_eq!(outcome, SaveOutcome::Failed(WebErrorCode::Permission));
    assert!(failing_sink.aborted);
    assert!(!failing_sink.closed);
    assert_eq!(sup.state().saved, 0);
    assert!(sup.state().is_dirty());
}

#[test]
fn picker_cancellation_and_multi_file_drop_queue_protect_dirty_work() {
    let mut sup =
        SessionSupervisor::mount(InMemorySessionPort::default(), Some(Locale::En), &["en"]);
    let file_a = LocalSource::from_bytes(
        "first.txt",
        b"alpha",
        1,
        PickerMode::Drop,
        false,
        DEFAULT_SESSION_MEMORY_ALLOWANCE,
    )
    .unwrap();
    let file_b = LocalSource::from_bytes(
        "second.txt",
        b"beta",
        2,
        PickerMode::Drop,
        false,
        DEFAULT_SESSION_MEMORY_ALLOWANCE,
    )
    .unwrap();

    // Dropping two files opens the first and queues the second independently.
    sup.enqueue_sources([file_a, file_b]).unwrap();
    assert_eq!(sup.active_source().unwrap().display_name, "first.txt");
    assert_eq!(sup.queued_len(), 1);

    // Picker cancellation returns to Phase::Ready with zero data loss.
    sup.record_edit(b"alpha-dirty".to_vec()).unwrap();
    let prev = sup.begin_pick();
    assert_eq!(sup.state().phase, Phase::Picking);
    sup.cancel_pick(prev, PickerMode::Fsa);
    assert_eq!(sup.state().phase, Phase::Ready);
    assert_eq!(sup.draft_bytes(), b"alpha-dirty");

    // Enqueuing a third file while dirty prompts instead of overwriting current work.
    let file_c = LocalSource::from_bytes(
        "third.txt",
        b"gamma",
        3,
        PickerMode::Input,
        false,
        DEFAULT_SESSION_MEMORY_ALLOWANCE,
    )
    .unwrap();
    sup.enqueue_sources([file_c]).unwrap();
    assert!(sup.pending_replace().is_some());
    assert_eq!(sup.active_source().unwrap().display_name, "first.txt");
    assert_eq!(
        sup.focus().active(),
        Some(FocusTarget::DirtyPromptCancelButton)
    );

    // Confirming opens the queued file in a new independent session.
    let old_session = sup.state().session;
    sup.confirm_replace_dirty().unwrap();
    assert_ne!(sup.state().session, old_session);
    assert_eq!(sup.active_source().unwrap().display_name, "second.txt");
    assert_eq!(sup.draft_bytes(), b"beta");
    sup.request_close().unwrap();
    assert_eq!(sup.queued_len(), 1);
    sup.activate_next().unwrap();
    assert_eq!(sup.draft_bytes(), b"gamma");
    assert!(!sup.state().is_dirty());
}

#[test]
fn worker_crash_during_save_opens_zero_writables_retains_dirty_rev_and_restarts_once() {
    let port = TrappingPort {
        trap_on_export: true,
        restarts: 0,
        fail_restart: false,
        stale_ack: false,
    };
    let mut sup = SessionSupervisor::mount(port, Some(Locale::En), &["en"]);
    let src = LocalSource::from_bytes(
        "draft.txt",
        b"original",
        10,
        PickerMode::Fsa,
        true,
        DEFAULT_SESSION_MEMORY_ALLOWANCE,
    )
    .unwrap();
    sup.enqueue_sources([src]).unwrap();
    sup.record_edit(b"important local edit".to_vec()).unwrap();
    let pre_crash_gen = sup.state().generation;

    // Trap after save target selection: no writable returned, dirty rev retained,
    // exactly one restart requested, focus directed to recovery actions.
    let res = sup.prepare_save(SaveDestination::SaveCopy);
    assert_eq!(
        res,
        PreparedSave::Outcome(SaveOutcome::Failed(WebErrorCode::Trap))
    );
    assert_eq!(sup.state().phase, Phase::Recovering);
    assert_eq!(sup.state().rev, 1);
    assert_eq!(sup.state().saved, 0);
    assert!(sup.state().is_dirty());
    assert_eq!(sup.draft_bytes(), b"important local edit");
    assert_eq!(sup.port().restarts, 1);
    assert_eq!(
        sup.focus().active(),
        Some(FocusTarget::RecoveryRestartButton)
    );
    assert_eq!(
        sup.last_announcement().unwrap().politeness,
        LivePoliteness::Assertive
    );

    // Stale completion from pre-crash generation is ignored.
    let stale_ticket = maktab_web::session::SaveTicket {
        session: sup.state().session,
        generation: pre_crash_gen,
        intent: SaveIntent {
            session: sup.state().session,
            rev: 1,
            format: LocalFormat::PlainText,
            destination: SaveDestination::SaveCopy,
        },
    };
    assert!(!sup.complete_save(
        stale_ticket,
        SaveOutcome::Written(FileStamp::from_bytes(b"x", 1))
    ));
    assert!(sup.state().is_dirty());

    // Further writes are suspended until recovery completes.
    assert_eq!(
        sup.prepare_save(SaveDestination::SaveCopy),
        PreparedSave::Outcome(SaveOutcome::Failed(WebErrorCode::Trap))
    );
    assert_eq!(sup.port().restarts, 1);

    // Verified recovery restores Phase::Ready and announces restoration.
    let current_gen = sup.state().generation;
    assert!(!sup.mark_session_recovered(pre_crash_gen));
    assert!(sup.mark_session_recovered(current_gen));
    assert_eq!(sup.state().phase, Phase::Ready);
    assert_eq!(sup.last_announcement().unwrap().message, "Edits restored");
}

#[test]
fn preservation_guard_blocks_lossy_or_signature_breaking_edited_export() {
    let mut sup =
        SessionSupervisor::mount(InMemorySessionPort::default(), Some(Locale::En), &["en"]);
    let mut src = LocalSource::from_bytes(
        "certified.txt",
        b"original",
        10,
        PickerMode::Fsa,
        true,
        DEFAULT_SESSION_MEMORY_ALLOWANCE,
    )
    .unwrap();
    src.preservation = PreservationFlags {
        has_active_signatures: true,
        ..PreservationFlags::default()
    };
    sup.enqueue_sources([src]).unwrap();
    sup.record_edit(b"modified".to_vec()).unwrap();

    assert_eq!(
        sup.prepare_save(SaveDestination::SaveCopy),
        PreparedSave::Outcome(SaveOutcome::Failed(WebErrorCode::UnsafeExport))
    );

    assert_eq!(
        sanitize_download_name("draft.MD", LocalFormat::PlainText),
        "draft.MD"
    );
    assert_eq!(
        sanitize_download_name("draft.md", LocalFormat::Docx),
        "draft.md.docx"
    );
    assert_eq!(
        sanitize_download_name("../bad:name?.txt", LocalFormat::PlainText),
        "bad_name_.txt"
    );
    assert_eq!(
        sanitize_download_name("تَقْرِير Q4 ٢٠٢٦", LocalFormat::Docx),
        "تَقْرِير Q4 ٢٠٢٦.docx"
    );
}

#[test]
fn binary_formats_are_copy_only_and_text_rejects_invalid_utf8() {
    use LocalFormat::*;
    for format in [PlainText, Markdown, Csv, Tsv, Svg, MaktabDiagram] {
        assert!(format.supports_plain_text_editing());
    }
    let invalid = [b'a'; 64].into_iter().chain([255]).collect::<Vec<_>>();
    let mut invalid_svg = invalid.clone();
    invalid_svg[..5].copy_from_slice(b"<svg ");
    for format in LocalFormat::ALL {
        let bytes: &[u8] = match format {
            Pdf => b"%PDF-1.7\n",
            PlainText | Markdown | Csv | Tsv => &invalid,
            Svg => &invalid_svg,
            Fodg => b"<office:document/>",
            Drawio => b"<mxfile/>",
            Xfdf => b"<xfdf/>",
            Docx | Odt | Xlsx | Ods | Pptx | Odp | MaktabDiagram | Odg | Vsdx => {
                b"PK\x03\x04original"
            }
        };
        let mut sup = SessionSupervisor::mount(InMemorySessionPort::default(), None, &["en"]);
        let src = LocalSource::from_bytes(
            &format!("x.{}", format.extension()),
            bytes,
            1,
            PickerMode::Input,
            false,
            1024,
        )
        .unwrap();
        sup.enqueue_sources([src]).unwrap();
        assert!(!sup.editable());
        assert_eq!(
            sup.record_edit(b"text".to_vec()),
            Err(WebErrorCode::UnsafeExport)
        );
        let PreparedSave::ReadyToWrite { bytes: copy, .. } =
            sup.prepare_save(SaveDestination::SaveCopy)
        else {
            panic!("expected original")
        };
        assert_eq!(copy, bytes);
        assert_eq!(sup.port().export_count, 0);
    }
}

#[test]
fn overwrite_rechecks_the_retained_identity_and_updates_stamp_despite_new_edits() {
    let mut sup = SessionSupervisor::mount(InMemorySessionPort::default(), None, &["en"]);
    let mut src =
        LocalSource::from_bytes("x.txt", b"old", 10, PickerMode::Fsa, false, 1024).unwrap();
    let dest = SaveDestination::OverwriteOriginal {
        current_on_disk: src.stamp,
        permission_granted: true,
    };
    sup.enqueue_sources([src.clone()]).unwrap();
    assert_eq!(
        sup.prepare_save(dest),
        PreparedSave::Outcome(SaveOutcome::Failed(WebErrorCode::Permission))
    );
    src.has_writable_handle = true;
    sup.enqueue_sources([src.clone()]).unwrap();
    sup.record_edit(b"new".to_vec()).unwrap();
    for change in [
        FileStamp::from_bytes(b"OLD", 10),
        FileStamp::from_bytes(b"old", 11),
        FileStamp::from_bytes(b"old!", 10),
    ] {
        let PreparedSave::ReadyToWrite { ticket, bytes } = sup.prepare_save(dest) else {
            panic!("expected export")
        };
        let mut sink = FakeWritableSink::new();
        sink.stamp = Some(change);
        assert_eq!(
            sup.finish_writable_save(ticket, &bytes, &mut sink),
            SaveOutcome::RedirectedToCopy
        );
        assert!(sink.written.is_empty() && !sink.closed);
    }
    let PreparedSave::ReadyToWrite { ticket, bytes } = sup.prepare_save(dest) else {
        panic!("expected export")
    };
    sup.record_edit(b"newer".to_vec()).unwrap();
    let mut sink = FakeWritableSink::new();
    sink.stamp = Some(src.stamp);
    let SaveOutcome::Written(stamp) = sup.finish_writable_save(ticket, &bytes, &mut sink) else {
        panic!("expected write")
    };
    assert_eq!(sup.active_source().unwrap().stamp, stamp);
    assert_eq!(sup.state().saved, 1);
    assert!(sup.state().is_dirty());
    assert_eq!(
        sup.prepare_save(dest),
        PreparedSave::Outcome(SaveOutcome::RedirectedToCopy)
    );
}

#[test]
fn failed_restart_cannot_acknowledge_replay_but_can_download_lossless_bundle() {
    let port = TrappingPort {
        trap_on_export: true,
        restarts: 0,
        fail_restart: true,
        stale_ack: false,
    };
    let mut sup = SessionSupervisor::mount(port, None, &["en"]);
    let src =
        LocalSource::from_bytes("x.txt", b"original", 0, PickerMode::Input, false, 1024).unwrap();
    sup.enqueue_sources([src]).unwrap();
    assert!(sup.prepare_recovery_copy().is_err());
    sup.record_edit(b"draft\ntext".to_vec()).unwrap();
    assert_eq!(
        sup.prepare_save(SaveDestination::SaveCopy),
        PreparedSave::Outcome(SaveOutcome::Failed(WebErrorCode::Trap))
    );
    assert!(!sup.mark_session_recovered(sup.state().generation));
    let bundle = sup.prepare_recovery_copy().unwrap();
    let mut parts = bundle.splitn(2, |b| *b == b'\n');
    let raw = parts.next().unwrap();
    let previous = serde_json::json!({
        "draftBytes": 10,
        "format": "plain_text",
        "originalBytes": 8,
        "release": maktab_protocol::web::frame::WEB_RELEASE,
        "revision": sup.state().rev,
        "version": 1,
    });
    assert_eq!(raw, previous.to_string().as_bytes());
    let header: serde_json::Value = serde_json::from_slice(raw).unwrap();
    assert_eq!(header["originalBytes"], 8);
    assert_eq!(header["draftBytes"], 10);
    assert_eq!(parts.next().unwrap(), b"originaldraft\ntext");
    assert_eq!(sup.state().phase, Phase::Recovering);
    assert!(sup.state().is_dirty());
    assert_ne!(sup.last_announcement().unwrap().message, "Edits restored");
    assert_eq!(sup.port().restarts, 1);

    assert_eq!(sup.manual_restart(), Err(WebErrorCode::Trap));
    assert!(sup.restart_failed());
    assert_eq!(sup.port().restarts, 2);
    assert!(!sup.mark_session_recovered(sup.state().generation));
    assert_eq!(sup.state().phase, Phase::Recovering);
    assert_eq!(sup.focus().active(), Some(FocusTarget::RecoverySaveButton));
    let failure = sup.last_announcement().unwrap();
    assert_eq!(failure.politeness, LivePoliteness::Assertive);
    assert!(failure.message.contains("Save a recovery copy"));
    assert_eq!(sup.prepare_recovery_copy().unwrap(), bundle);

    sup.port_mut().fail_restart = false;
    sup.port_mut().stale_ack = true;
    assert_eq!(sup.manual_restart(), Err(WebErrorCode::Conflict));
    assert_eq!(sup.port().restarts, 3);
    let stale = sup.state().generation;
    assert!(!sup.mark_session_recovered(stale));
    sup.port_mut().stale_ack = false;
    let ack = sup.manual_restart().unwrap();
    assert!(!sup.restart_failed());
    assert_eq!(sup.state().phase, Phase::Recovering);
    assert!(!sup.mark_session_recovered(stale));
    assert!(sup.mark_session_recovered(ack));
    assert_eq!(sup.state().phase, Phase::Ready);
    assert!(sup.state().is_dirty());
    assert_eq!(sup.draft_bytes(), b"draft\ntext");
    assert_eq!(sup.manual_restart(), Err(WebErrorCode::Conflict));
    assert_eq!(sup.port().restarts, 4);
}

#[test]
fn blank_binary_drafts_cannot_export_empty_files_but_blank_text_can() {
    for (engine, name) in [
        (WebEngine::Wathaeq, "Document.pdf"),
        (WebEngine::Shara2e7, "Deck.pptx"),
    ] {
        let mut sup = SessionSupervisor::mount(InMemorySessionPort::default(), None, &["en"]);
        sup.launch_engine(engine, name).unwrap();
        for dest in [SaveDestination::SaveCopy, SaveDestination::DownloadFallback] {
            assert_eq!(
                sup.prepare_save(dest),
                PreparedSave::Outcome(SaveOutcome::Failed(WebErrorCode::UnsafeExport))
            );
        }
        assert_eq!(sup.state().phase, Phase::Ready);
        assert_eq!(sup.port().export_count, 0);
    }
    for (engine, name) in [
        (WebEngine::Nosos, "x.txt"),
        (WebEngine::Jadawel, "x.csv"),
        (WebEngine::Rosoom, "x.mktb"),
    ] {
        let mut sup = SessionSupervisor::mount(InMemorySessionPort::default(), None, &["en"]);
        sup.launch_engine(engine, name).unwrap();
        assert!(
            matches!(sup.prepare_save(SaveDestination::DownloadFallback),
            PreparedSave::DownloadOffered { filename, bytes, .. } if filename == name && bytes.is_empty())
        );
    }
}

#[test]
fn cancelled_composition_and_trailing_input_keep_crlf_bytes_and_revision() {
    let original = b"one\r\ntwo\r\n";
    let mut sup = SessionSupervisor::mount(InMemorySessionPort::default(), None, &["en"]);
    let src =
        LocalSource::from_bytes("lines.txt", original, 0, PickerMode::Input, false, 1024).unwrap();
    sup.enqueue_sources([src]).unwrap();
    for _ in 0..2 {
        assert_eq!(sup.record_textarea_input("one\ntwo\n".into()), Ok(0));
    }
    assert_eq!(sup.state().rev, 0);
    assert_eq!(sup.draft_bytes(), original);
    let PreparedSave::DownloadOffered { ticket, bytes, .. } =
        sup.prepare_save(SaveDestination::DownloadFallback)
    else {
        panic!("expected original download");
    };
    assert_eq!(bytes, original);
    assert!(sup.complete_save(ticket, SaveOutcome::Cancelled));
    assert_eq!(sup.record_textarea_input("one\nchanged\n".into()), Ok(1));
    assert_eq!(sup.draft_bytes(), b"one\r\nchanged\r\n");
    assert!(sup.has_unsaved());
    assert_eq!(sup.record_textarea_input("one\ntwo\n".into()), Ok(2));
    assert!(!sup.has_unsaved());
    assert!(sup.at_original());
    assert_eq!(sup.draft_bytes(), original);
    assert_eq!(sup.active_source().unwrap().original_bytes, original);
}

#[test]
fn csv_worker_edits_take_precedence_over_the_original_text_draft() {
    let original = b"Item,Price\r\nBook,5\r\n";
    let mut sup = SessionSupervisor::mount(InMemorySessionPort::default(), None, &["en"]);
    let src =
        LocalSource::from_bytes("prices.csv", original, 0, PickerMode::Input, false, 1024).unwrap();
    sup.enqueue_sources([src]).unwrap();
    sup.record_worker_edit().unwrap();
    sup.worker_content_changed(true);
    assert_eq!(sup.draft_bytes(), original);
    assert!(!sup.at_original());
    assert!(sup.has_unsaved_work());
    sup.record_worker_edit().unwrap();
    sup.worker_content_changed(false);
    assert!(sup.at_original());
    assert!(!sup.has_unsaved_work());
}

#[test]
fn undo_restores_original_bom_and_mixed_endings_without_reusing_tickets() {
    let original = "\u{feff}one\r\ntwo\rthree\n".as_bytes();
    let mut sup = SessionSupervisor::mount(InMemorySessionPort::default(), None, &["en"]);
    let src =
        LocalSource::from_bytes("lines.md", original, 0, PickerMode::Input, false, 1024).unwrap();
    sup.enqueue_sources([src]).unwrap();
    let initial = sup.textarea_value();
    assert_eq!(initial, "one\ntwo\nthree\n");
    sup.record_textarea_input(format!("!{initial}")).unwrap();
    assert_eq!(sup.draft_bytes(), "\u{feff}!one\r\ntwo\rthree\n".as_bytes());
    sup.record_textarea_input(initial).unwrap();
    assert!(!sup.has_unsaved());
    assert_eq!(sup.state().rev, 2);
    let PreparedSave::DownloadOffered { bytes, .. } =
        sup.prepare_save(SaveDestination::DownloadFallback)
    else {
        panic!("expected exact download");
    };
    assert_eq!(bytes, original);
}

#[test]
fn admission_uses_both_engine_ceiling_and_remaining_session_bytes() {
    use maktab_protocol::web::detect_local_format;
    let prefix = [b'a'; 64];
    let max = WebEngine::Nosos.max_file_bytes();
    assert_eq!(
        detect_local_format(
            "notes.txt",
            &prefix,
            max + 1,
            DEFAULT_SESSION_MEMORY_ALLOWANCE
        ),
        Err(WebErrorCode::Limit)
    );
    assert_eq!(
        detect_local_format("notes.txt", &prefix, 1024, 1023),
        Err(WebErrorCode::Limit)
    );
    assert_eq!(
        detect_local_format("notes.txt", &prefix, 1024, 1024),
        Ok((WebEngine::Nosos, LocalFormat::PlainText))
    );
    assert_eq!(
        detect_local_format("notes.pdf", &prefix, 64, 1024),
        Err(WebErrorCode::Unsupported)
    );
}

#[test]
fn failed_replacement_during_recovery_preserves_recovering_phase() {
    struct FailOpenOnReplacement {
        fail_open: bool,
    }

    impl SessionPort for FailOpenOnReplacement {
        fn open(&mut self, _engine: WebEngine, _source: &LocalSource) -> Result<(), WebErrorCode> {
            if self.fail_open {
                return Err(WebErrorCode::Trap);
            }
            Ok(())
        }

        fn export(&mut self, _intent: &SaveIntent, _draft: &[u8]) -> Result<Vec<u8>, WebErrorCode> {
            Err(WebErrorCode::Trap)
        }

        fn restart(
            &mut self,
            _generation: u32,
            _source: &LocalSource,
            _draft: &[u8],
        ) -> Result<u32, WebErrorCode> {
            Err(WebErrorCode::Trap)
        }
    }

    let mut sup = SessionSupervisor::mount(
        FailOpenOnReplacement { fail_open: false },
        Some(Locale::En),
        &["en"],
    );
    let src = LocalSource::from_bytes("a.txt", b"orig", 1, PickerMode::Input, false, 1024).unwrap();
    sup.enqueue_sources([src]).unwrap();
    sup.record_edit(b"unsaved-work".to_vec()).unwrap();
    assert_eq!(
        sup.prepare_save(SaveDestination::SaveCopy),
        PreparedSave::Outcome(SaveOutcome::Failed(WebErrorCode::Trap))
    );
    assert_eq!(sup.state().phase, Phase::Recovering);
    assert!(sup.restart_failed());

    // Attempting to replace with another document whose open() fails must keep Phase::Recovering.
    sup.port_mut().fail_open = true;
    let next =
        LocalSource::from_bytes("b.txt", b"other", 2, PickerMode::Input, false, 1024).unwrap();
    sup.enqueue_sources([next]).unwrap();
    assert!(sup.pending_replace().is_some());
    assert_eq!(sup.confirm_replace_dirty(), Err(WebErrorCode::Trap));

    assert_eq!(sup.state().phase, Phase::Recovering);
    assert!(sup.state().is_dirty());
    assert_eq!(sup.draft_bytes(), b"unsaved-work");
    assert_eq!(sup.focus().active(), Some(FocusTarget::RecoverySaveButton));
    assert_eq!(
        sup.record_edit(b"blocked".to_vec()),
        Err(WebErrorCode::Conflict)
    );
    assert_eq!(
        sup.prepare_save(SaveDestination::SaveCopy),
        PreparedSave::Outcome(SaveOutcome::Failed(WebErrorCode::Trap))
    );
    assert!(!sup.mark_session_recovered(sup.state().generation));
    assert!(sup.prepare_recovery_copy().is_ok());
}

#[test]
fn an_edited_deck_or_diagram_asks_before_it_is_closed_or_replaced() {
    for (engine, name) in [
        (WebEngine::Shara2e7, "Deck.pptx"),
        (WebEngine::Rosoom, "Diagram.drawio"),
    ] {
        let mut sup = SessionSupervisor::mount(InMemorySessionPort::default(), None, &["en"]);
        // Nothing to lose before an open document.
        sup.set_scene_unsaved(true);
        assert!(!sup.has_unsaved(), "{name}");
        sup.launch_engine(engine, name).unwrap();
        assert!(!sup.has_unsaved(), "{name}");

        // An edit on the slide or the diagram never reaches the text draft, yet counts.
        sup.set_scene_unsaved(true);
        assert!(sup.has_unsaved(), "{name}");
        assert!(sup.command_context(false).is_dirty, "{name}");
        assert_eq!(sup.close_document(false), Err(WebErrorCode::Conflict));
        sup.request_close().unwrap();
        assert!(sup.pending_close(), "{name}: closing asks first");
        sup.cancel_replace_dirty();
        assert!(sup.active_source().is_some(), "{name}");

        // Opening another file asks too, and keeps the edited one when told to.
        let other = LocalSource::from_bytes(
            "other.txt",
            b"other",
            4,
            PickerMode::Input,
            false,
            DEFAULT_SESSION_MEMORY_ALLOWANCE,
        )
        .unwrap();
        sup.enqueue_sources([other]).unwrap();
        assert!(
            sup.pending_replace().is_some(),
            "{name}: replacing asks first"
        );
        sup.cancel_replace_dirty();
        assert_eq!(sup.active_source().unwrap().display_name, name);

        // Saved, it closes without asking.
        sup.set_scene_unsaved(false);
        assert!(!sup.has_unsaved(), "{name}");
        sup.request_close().unwrap();
        assert!(!sup.pending_close(), "{name}");
        assert!(sup.active_source().is_none(), "{name}");
    }
}

#[test]
fn incomplete_ods_needs_a_confirmed_excel_copy() {
    let open = |bytes: &[u8]| {
        LocalSource::from_bytes("table.ods", bytes, 1, PickerMode::Input, false, 4096).unwrap()
    };
    assert!(open(b"PK\x03\x04content.xml").needs_excel_copy());
    // A literal in document content does not constitute a manifest.
    assert!(open(b"PK\x03\x04content.xml META-INF/manifest.xml").needs_excel_copy());
    let mut header = [0u8; 30];
    header[..4].copy_from_slice(b"PK\x03\x04");
    header[26] = 21;
    assert!(!open(&[&header[..], b"META-INF/manifest.xml"].concat()).needs_excel_copy());
    assert!(!LocalSource::blank(WebEngine::Jadawel, "table.ods").needs_excel_copy());
}
