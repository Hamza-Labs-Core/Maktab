mod support;
use maktab_mobile::{EngineKind,DocumentSource};
use support::Host;

#[test]
fn presentation_and_drawing_have_open_format_exports() {
    let host=Host::new(true);
    for (kind,ext) in [(EngineKind::Shara2e7,"odp"),(EngineKind::Rosoom,"svg")] {
        let file=host.sample(kind,false).export_as(ext.into()).unwrap();
        let reopened=host.runtime.open_document(DocumentSource::Staged{id:file.id},None).unwrap();
        assert_eq!(reopened.info().engine,kind);
        assert_eq!(reopened.info().file_extension,ext);
    }
}
