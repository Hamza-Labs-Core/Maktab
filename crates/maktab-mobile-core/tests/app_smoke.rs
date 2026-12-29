//! One process per profile so peak RSS and global pixel leases belong to this run.
#![cfg(not(target_arch = "wasm32"))]
mod support;

use maktab_mobile::{demo, runtime::outstanding_leases, DocumentSource, EngineKind, MobileSession};
use maktab_protocol::mobile::HOST_CEILING_BYTES;
use std::sync::atomic::{AtomicUsize, Ordering};
use support::{draw, settled, Host};

fn check_view(host: &Host, session: &MobileSession, kind: EngineKind, suffix: &str) {
    let info = settled(session);
    assert_eq!(info.engine, kind);
    assert_eq!(info.file_extension, suffix);
    let page = draw(session, 0, 750, (0, 0, 512, 512), 1);
    assert!(page.width > 0 && page.height > 0);
    assert_eq!(outstanding_leases(), 0);
    session.close();
    assert_eq!(outstanding_leases(), 0);
    let memory = host.runtime.budget();
    assert!(memory.peak_bytes > 0 && memory.peak_bytes <= HOST_CEILING_BYTES);
    assert_eq!(
        (memory.model_bytes, memory.tile_bytes, memory.scratch_bytes),
        (0, 0, 0)
    );
}

// XFDF is a PDF annotation sidecar. Import it, re-export the marks and render the
// updated PDF through the same staged-file and pixel APIs as the native clients.
fn annotated_pdf() -> Vec<u8> {
    use wathaeq_core::{marks::exchange, EditSession, Limits, SaveMode};
    let mut pdf = EditSession::open(
        demo::bytes(EngineKind::Wathaeq, false).to_vec(),
        Limits::default(),
    )
    .unwrap();
    let xfdf = br#"<xfdf xmlns="http://ns.adobe.com/xfdf/"><annots><text page="0" rect="40,40,60,60"><contents>canary</contents></text></annots></xfdf>"#;
    assert_eq!(exchange::import(&mut pdf, xfdf).unwrap(), 1);
    let (marks, partial) = pdf.marks();
    assert!(!partial);
    let saved = exchange::export(&marks, false).unwrap();
    assert!(saved.windows(5).any(|w| w == b"<xfdf"));
    pdf.save_bytes(SaveMode::Incremental).unwrap()
}

#[test]
fn render_all_formats_and_release_every_lease() {
    use EngineKind::*;
    // A panic contained at the FFI boundary still makes this smoke test fail.
    static PANICS: AtomicUsize = AtomicUsize::new(0);
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        PANICS.fetch_add(1, Ordering::Relaxed);
        previous(info);
    }));
    if let Ok(profile) = std::env::var("MAKTAB_SMOKE_PROFILE") {
        assert_eq!(cfg!(debug_assertions), profile == "debug");
    }
    let host = Host::new(true);
    for (kind, suffix) in [
        (Nosos, "docx"),
        (Jadawel, "xlsx"),
        (Shara2e7, "pptx"),
        (Rosoom, "drawio"),
        (Wathaeq, "pdf"),
    ] {
        let session = host.sample(kind, false);
        let deck = (kind == Shara2e7).then(|| session.export_as("odp".into()).unwrap());
        check_view(&host, &session, kind, suffix);
        if let Some(file) = deck {
            check_view(&host, &host.open_staged(&file.id).unwrap(), kind, "odp");
        }
    }
    let pdf = annotated_pdf();
    let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="160" height="100">
        <rect x="8" y="8" width="96" height="50" aria-label="Start"/>
    </svg>"#;
    for (kind, suffix, bytes, exports) in [
        (Nosos, "md", "# عنوان\nCanary".as_bytes(), &["odt"][..]),
        (Nosos, "txt", b"Canary", &[]),
        (Jadawel, "csv", b"Item,Count\nOne,1", &["ods"]),
        (Jadawel, "tsv", b"Item\tCount\nOne\t1", &[]),
        (Rosoom, "svg", svg.as_slice(), &["odg", "fodg"]),
        (Wathaeq, "pdf", pdf.as_slice(), &[]),
    ] {
        let source = DocumentSource::Typed {
            id: host.stage(bytes),
            extension: suffix.into(),
        };
        let session = host.runtime.open_document(source, None).unwrap();
        let copies: Vec<_> = exports
            .iter()
            .map(|&ext| (ext, session.export_as(ext.into()).unwrap()))
            .collect();
        check_view(&host, &session, kind, suffix);
        for (ext, file) in copies {
            check_view(&host, &host.open_staged(&file.id).unwrap(), kind, ext);
        }
    }
    host.runtime.close();
    assert_eq!(outstanding_leases(), 0);
    assert_eq!(PANICS.load(Ordering::Relaxed), 0);
    #[cfg(target_os = "linux")]
    {
        let status = std::fs::read_to_string("/proc/self/status").unwrap();
        let kib = status
            .lines()
            .find_map(|line| line.strip_prefix("VmHWM:"))
            .and_then(|value| value.split_whitespace().next())
            .and_then(|s| s.parse::<u64>().ok())
            .expect("missing peak RSS");
        assert!(
            kib > 1024 && kib <= HOST_CEILING_BYTES / 1024,
            "peak RSS {kib} KiB"
        );
    }
}
