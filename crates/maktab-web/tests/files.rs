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
}

impl FakeWritableSink {
    fn new() -> Self {
        Self {
            written: Vec::new(),
            fail_write: None,
            fail_close: None,
            aborted: false,
            closed: false,
        }
    }
}

impl WritableSink for FakeWritableSink {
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

    fn restart(&mut self) -> Result<(), WebErrorCode> {
        self.restarts += 1;
        Ok(())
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
        expected: original_stamp,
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
        expected: original_stamp,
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
            expected: original_stamp,
            current_on_disk: original_stamp,
            permission_granted: true,
        })
    else {
        panic!("expected ReadyToWrite");
    };
    let mut failing_sink = FakeWritableSink::new();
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
    assert!(!sup.state().is_dirty());
}

#[test]
fn worker_crash_during_save_opens_zero_writables_retains_dirty_rev_and_restarts_once() {
    let port = TrappingPort {
        trap_on_export: true,
        restarts: 0,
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
        "certified.pdf",
        b"%PDF-1.7\n%%EOF\n",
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
        sanitize_download_name("../bad:name?.txt", LocalFormat::PlainText),
        "bad_name_.txt"
    );
    assert_eq!(
        sanitize_download_name("تَقْرِير Q4 ٢٠٢٦", LocalFormat::Docx),
        "تَقْرِير Q4 ٢٠٢٦.docx"
    );
}
