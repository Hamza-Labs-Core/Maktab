//! Diagnostics are sealed, bounded, and say nothing about a document.

mod support;

use maktab_mobile::log::{EncryptedLog, LogScope};
use maktab_mobile::session::EditRequest;
use maktab_mobile::{DocumentSource, EngineKind};
use maktab_protocol::mobile::LOG_FILES_PER_SCOPE;
use std::path::Path;
use support::{settled, Host};

const KEY: [u8; 32] = [3; 32];

fn files(folder: &Path) -> Vec<(String, u64)> {
    let mut files: Vec<_> = std::fs::read_dir(folder)
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            let name = entry.file_name().into_string().unwrap();
            (name, entry.metadata().unwrap().len())
        })
        .collect();
    files.sort();
    files
}

#[test]
fn files_rotate_under_their_limit_and_open_only_with_the_key() {
    for scope in [LogScope::Host, LogScope::ShareExtension] {
        let folder = tempfile::tempdir().unwrap();
        let log = EncryptedLog::open(folder.path(), &KEY, scope).unwrap();
        let line = "x".repeat(900);
        let count = scope.limit() * 5 / 900;
        for number in 0..count {
            log.append(format!("{number} {line}").as_bytes());
        }
        let records = log.read();
        assert_eq!(log.dropped(), 0);
        let last = &records[records.len() - 1];
        assert!(last.starts_with(&format!("{} ", count - 1)));
        assert!((records.len() as u64) < count);
        // In order and without a gap.
        let first: u64 = records[0].split(' ').next().unwrap().parse().unwrap();
        for (at, record) in records.iter().enumerate() {
            assert!(record.starts_with(&format!("{} ", first + at as u64)));
        }
        let files = files(folder.path());
        assert_eq!(files.len(), LOG_FILES_PER_SCOPE);
        assert!(files.iter().all(|(_, size)| *size <= scope.limit()));
        for (name, _) in &files {
            let raw = std::fs::read(folder.path().join(name)).unwrap();
            assert!(!raw.windows(8).any(|window| window == b"xxxxxxxx"));
        }
        drop(log);
        let other = EncryptedLog::open(folder.path(), &[4; 32], scope).unwrap();
        assert!(other.read().is_empty());
    }
}

#[test]
fn a_torn_write_costs_only_itself() {
    let folder = tempfile::tempdir().unwrap();
    let path = LogScope::Host.path(folder.path(), 0);
    let log = EncryptedLog::open(folder.path(), &KEY, LogScope::Host).unwrap();
    log.append(b"one");
    log.flush();
    log.append(b"two");
    log.flush();
    drop(log);
    let whole = std::fs::read(&path).unwrap();
    std::fs::write(&path, &whole[..whole.len() - 5]).unwrap();
    let log = EncryptedLog::open(folder.path(), &KEY, LogScope::Host).unwrap();
    log.append(b"three");
    assert_eq!(log.read(), ["one", "three"]);
    drop(log);
    // One changed bit in the first frame, and nothing after it is believed.
    let mut forged = std::fs::read(&path).unwrap();
    forged[60] ^= 1;
    std::fs::write(&path, &forged).unwrap();
    let log = EncryptedLog::open(folder.path(), &KEY, LogScope::Host).unwrap();
    assert!(log.read().is_empty());
}

#[test]
fn records_that_do_not_fit_are_dropped() {
    let folder = tempfile::tempdir().unwrap();
    let log = EncryptedLog::open(folder.path(), &KEY, LogScope::Host).unwrap();
    log.append(&[b'x'; 5_000]);
    log.append(b"two\nlines");
    assert_eq!(log.dropped(), 2);
    assert!(log.read().is_empty());
}

/// Everything a session does, with a mark in every place that must not be recorded.
#[test]
fn a_whole_session_leaves_no_content_in_its_diagnostics() {
    let host = Host::new(true);
    let session = host.sample(EngineKind::Nosos, true);
    settled(&session);
    let block = session.edit_blocks(0, 1).unwrap().remove(0);
    let edit = EditRequest {
        target: block.target,
        base_revision: 0,
        start_utf16: 0,
        end_utf16: 0,
        text: "CANARY نص سري".into(),
        ime: true,
    };
    let edited = session.apply_edit(edit);
    let _refused = host.runtime.open_document(
        DocumentSource::Staged {
            id: "CANARY-CANARY-CANARY".into(),
        },
        None,
    );
    support::draw(&session, 0, 500, (0, 0, 200, 200), 1);
    session.close();
    let records = host.runtime.diagnostics();
    let text = records.join("\n");
    for name in ["runtime.start", "mobile.open", "tile.render", "ime.commit"] {
        assert!(
            text.contains(&format!("\"n\":\"{name}\"")),
            "{name}: {text}"
        );
    }
    assert!(text.contains("\"outcome\":\"saved\"") || edited.is_err());
    let folder = host.folder.path().to_str().unwrap();
    for mark in [
        "CANARY",
        "نص",
        "staging",
        folder,
        ".docx",
        "http",
        "maktab.hamzalabs",
    ] {
        assert!(!text.contains(mark), "{mark}");
    }
    for record in &records {
        let value: serde_json::Value = serde_json::from_str(record).unwrap();
        let fields = value.as_object().unwrap();
        assert!(fields.values().all(|value| match value {
            serde_json::Value::String(text) => text.len() <= 48 && text.is_ascii(),
            serde_json::Value::Number(_) | serde_json::Value::Bool(_) => true,
            _ => false,
        }));
    }
    let _still_there = host.runtime.budget();
}
