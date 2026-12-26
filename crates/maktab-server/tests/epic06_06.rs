//! Exercise real regional transactions, receipts and the encrypted queue.
#![cfg(not(target_arch = "wasm32"))]
#[path = "support/share_db.rs"]
mod share_db;
use maktab_crypto::{blob::WorkspaceBlobKeys, OsRandom, SecretBytes};
use maktab_protocol::{
    acl::Permissions,
    drive::{DriveErrorCode as Code, VersionId},
    export::{Destination, SharePdf},
};
use maktab_server::drive::{exports::*, pg::PgDriveTx, DriveError};
use share_db::World;

struct Policy(bool);
impl ExportPolicy for Policy {
    fn check(&self, _: &mut PgDriveTx<'_>, r: Request, _: bool) -> Result<(), DriveError> {
        if !self.0 && r.body.destination == Destination::Sign {
            return Err(Code::Forbidden.into());
        }
        Ok(())
    }
}
#[test]
fn regional_job_replay_ownership_revocation_and_cancel() {
    let Some(w) = World::new("pdf_export") else {
        return;
    };
    let s = w.sc;
    let actor = w.owner.actor_id;
    let source = w.file(w.root, "private-canary");
    let version = w.upload_version(source, b"private-canary");
    let keys = WorkspaceBlobKeys::derive_from_regional_root(
        s.region,
        s.tenant_id,
        s.workspace_id,
        &SecretBytes::new(vec![7; 32]),
    )
    .unwrap();
    let service = Exports {
        acl: &w.authority,
        keys: &keys,
        rng: &OsRandom,
        policy: &Policy(false),
    };
    let (mut client, login) = w.db.connect_app();
    macro_rules! tx {
        () => {
            PgDriveTx::begin_as(&mut client, &login, s, actor).unwrap()
        };
    }
    let r = Request {
        actor,
        source,
        version,
        op: w.op(),
        body: SharePdf {
            destination: Destination::Drive,
            folder: w.root,
            reviewed_version: version,
        },
    };
    let mut changed = r;
    changed.body.reviewed_version = VersionId(w.fresh());
    assert_eq!(
        service.enqueue(tx!(), changed).err().unwrap().code,
        Code::Conflict
    );
    changed = r;
    changed.body.destination = Destination::Sign;
    assert_eq!(
        service.enqueue(tx!(), changed).err().unwrap().code,
        Code::Forbidden
    );
    assert_eq!(w.queued("pdf.render"), 0);
    let id = service.enqueue(tx!(), r).unwrap().id;
    assert_eq!(service.enqueue(tx!(), r).unwrap().id, id);
    assert_eq!(w.queued("pdf.render"), 1);
    changed.body.destination = Destination::Wathaeq;
    assert_eq!(
        service.enqueue(tx!(), changed).err().unwrap().code,
        Code::IdempotencyConflict
    );
    let other = w.add_member(812);
    assert_eq!(
        service
            .status(tx!(), other.actor_id, id)
            .err()
            .unwrap()
            .code,
        Code::NotFound
    );
    service.cancel(tx!(), actor, id, w.op()).unwrap();
    assert_eq!(service.status(tx!(), actor, id).unwrap().state, "cancelled");
    w.set_ceiling(Permissions::ALL.without(Permissions::EXPORT));
    assert!(service.enqueue(tx!(), r).is_err());
    assert!(service.status(tx!(), actor, id).is_err());
    assert_eq!(w.queued("pdf.render"), 1);
}
struct Reader(VersionId);
impl ProjectionReader for Reader {
    fn read(
        &self,
        _: maktab_protocol::drive::DriveScope,
        version: &maktab_server::drive::VersionRow,
    ) -> Result<maktab_collab::print::Projection, DriveError> {
        use maktab_collab::print::{Line, Page, Paint, Projection};
        assert_eq!(version.version_id, self.0);
        Ok(Projection::Nosos {
            pages: vec![Page {
                width: 612,
                height: 792,
                objects: vec![Paint::Text(Line {
                    x: 30.,
                    baseline: 50.,
                    width: 500.,
                    size: 14,
                    text: "private-canary".into(),
                })],
            }],
            truncated: false,
        })
    }
}
#[test]
fn reviewed_version_survives_new_head_and_scanner_replay() {
    publish("pdf_scanner", Destination::Wathaeq);
}
#[test]
fn lost_sign_ack_recovers_one_draft() {
    publish("pdf_draft", Destination::Sign);
}
struct LostAck {
    calls: std::cell::Cell<u8>,
    id: uuid::Uuid,
    digest: [u8; 32],
    output: Output,
    draft: uuid::Uuid,
}
impl DraftIntake for LostAck {
    fn create_or_recover(&self, input: DraftInput) -> Result<uuid::Uuid, DriveError> {
        assert_eq!(input.job, self.id);
        assert_eq!(input.sha256, self.digest);
        assert!(input.output == self.output);
        assert_eq!(input.pages, 1);
        self.calls.set(self.calls.get() + 1);
        if self.calls.get() == 1 {
            return Err(Code::Unavailable.into());
        }
        Ok(self.draft)
    }
}
fn publish(suffix: &str, destination: Destination) {
    use maktab_protocol::drive::BlobPurpose;
    use maktab_server::upload::pg::{JobResult, PgIntake};
    use share_db::intake::{connect_scanner, CleanSandbox, CleanScanner};
    use storage::{PdfStorage, Publication};
    let Some(w) = World::new(suffix) else {
        return;
    };
    let s = w.sc;
    let actor = w.owner.actor_id;
    let source = w.file(w.root, "input");
    let version = w.upload_version(source, b"reviewed");
    let uploader = w.uploader();
    let service = Exports {
        acl: &w.authority,
        keys: uploader.blobs.keys(),
        rng: &OsRandom,
        policy: &Policy(true),
    };
    let (mut client, login) = w.db.connect_app();
    macro_rules! tx {
        () => {
            PgDriveTx::begin_as(&mut client, &login, s, actor).unwrap()
        };
    }
    let request = Request {
        actor,
        source,
        version,
        op: w.op(),
        body: SharePdf {
            destination,
            folder: w.root,
            reviewed_version: version,
        },
    };
    let id = service.enqueue(tx!(), request).unwrap().id;
    w.upload_version(source, b"changed");
    let work = service.freeze(tx!(), actor, id, &Reader(version)).unwrap();
    let rendered = work
        .render(
            include_bytes!("../../maktab-collab/tests/fonts/NotoNaskhArabic.ttf"),
            &std::sync::atomic::AtomicBool::new(false),
        )
        .unwrap();
    let intake = PgIntake {
        blobs: &uploader.blobs,
        scanner: &CleanScanner(s.region),
        sandbox: &CleanSandbox(s.region),
        rng: &OsRandom,
    };
    let store = PdfStorage {
        blobs: &uploader.blobs,
        quota: &uploader.quota,
        intake: &intake,
    };
    let Publication::Pending(upload) = store
        .advance(&service, &mut client, &login, &rendered)
        .unwrap()
    else {
        panic!("published before scanning")
    };
    let (mut worker, scanner) = connect_scanner(&mut client);
    assert!(matches!(
        intake
            .run_one(&mut client, &login, &mut worker, &scanner, s, upload)
            .unwrap(),
        JobResult::Published { .. }
    ));
    let Publication::Ready(output) = store
        .advance(&service, &mut client, &login, &rendered)
        .unwrap()
    else {
        panic!("scan incomplete")
    };
    let Publication::Ready(replay) = store
        .advance(&service, &mut client, &login, &rendered)
        .unwrap()
    else {
        panic!("duplicate upload")
    };
    assert!(output == replay);
    if destination == Destination::Sign {
        let intake = LostAck {
            calls: std::cell::Cell::new(0),
            id,
            digest: rendered.pdf().sha256(),
            output,
            draft: w.fresh(),
        };
        assert_eq!(
            service
                .draft(&mut client, &login, actor, id, &intake)
                .unwrap_err()
                .code,
            Code::Unavailable
        );
        let progress = service.status(tx!(), actor, id).unwrap();
        assert_eq!(progress.state, "handoff");
        assert!(progress.output == Some(output));
        for _ in 0..2 {
            assert_eq!(
                service
                    .draft(&mut client, &login, actor, id, &intake)
                    .unwrap(),
                intake.draft
            )
        }
        assert_eq!(intake.calls.get(), 2);
    }
    assert_eq!(service.status(tx!(), actor, id).unwrap().state, "done");
    assert_eq!(
        service.cancel(tx!(), actor, id, w.op()).unwrap_err().code,
        Code::Conflict
    );
    let bytes = w
        .app(|tx| {
            uploader.blobs.read_version_blob(
                tx,
                actor,
                output.item,
                output.version,
                BlobPurpose::Original,
            )
        })
        .unwrap();
    assert!(bytes.expose() == rendered.pdf().bytes());
    assert_eq!(
        w.queued("pdf.draft"),
        i64::from(destination == Destination::Sign)
    );
}

#[test]
fn export_logs_exclude_content_and_unknown_codes() {
    let dir = tempfile::tempdir().unwrap();
    let subscriber = maktab_telemetry::subscriber(maktab_telemetry::TelemetryConfig {
        log_dir: dir.path().to_owned(),
    })
    .unwrap();
    tracing::subscriber::with_default(subscriber, || {
        tracing::info!(name:"export.publish",page_count=2u64,destination="drive",outcome="ok",content="private-canary");
        tracing::info!(name:"sign.draft",destination="private-canary",engine_revision="private-canary",digest="private-canary");
    });
    let logs = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|entry| std::fs::read_to_string(entry.unwrap().path()).unwrap())
        .collect::<String>();
    assert!(
        logs.contains("export.publish") && logs.contains("drive") && logs.contains("page_count")
    );
    assert!(!logs.contains("private-canary"));
}
