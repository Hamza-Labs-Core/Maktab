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
