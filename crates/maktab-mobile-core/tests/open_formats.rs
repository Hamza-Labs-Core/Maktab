mod support;
use maktab_mobile::{DocumentSource, EngineKind};
use support::Host;

#[test]
fn presentation_and_drawing_have_open_format_exports() {
    let host = Host::new(true);
    for (kind, ext) in [(EngineKind::Shara2e7, "odp"), (EngineKind::Rosoom, "svg")] {
        let file = host.sample(kind, false).export_as(ext.into()).unwrap();
        let reopened = host
            .runtime
            .open_document(DocumentSource::Staged { id: file.id }, None)
            .unwrap();
        assert_eq!(reopened.info().engine, kind);
        assert_eq!(reopened.info().file_extension, ext);
    }
}

#[test]
fn export_choices_pair_the_actual_extension_and_media_type() {
    let host = Host::new(true);
    let session = host
        .runtime
        .open_document(
            DocumentSource::Typed {
                id: host.stage(b"first\tsecond\n1\t2"),
                extension: "tsv".into(),
            },
            None,
        )
        .unwrap();
    let formats = session.info().exports;
    assert_eq!(formats[0].suffix, "tsv");
    assert_eq!(formats[0].mime, "text/tab-separated-values");
    assert!(formats
        .iter()
        .any(|f| f.suffix == "ods" && f.mime == "application/vnd.oasis.opendocument.spreadsheet"));
    assert!(!formats.iter().any(|f| f.suffix == "odt"));
}
