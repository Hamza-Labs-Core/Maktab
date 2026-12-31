#![cfg(feature = "cloud")]
#![deny(unsafe_code)]
use maktab_desktop::pilot::*;
use maktab_protocol::{
    drive::{ItemId, VersionId},
    DocumentId, HomeRegion, OperationId,
};
use maktab_sdk::mirror::{Error, Grant, Mirror, Scope, SyncState};
use uuid::Uuid;

fn scope() -> Scope {
    Scope {
        environment: "prod".into(),
        domain: "shared".into(),
        issuer: "issuer".into(),
        account: Uuid::from_u128(1),
        tenant: Uuid::nil(),
        workspace: Uuid::from_u128(2),
        region: HomeRegion::MeKsa,
    }
}
fn open(path: &std::path::Path) -> Mirror {
    Mirror::open(
        path,
        &scope(),
        zeroize::Zeroizing::new([7; 32]),
        Grant::SharedUntil(50000),
        0,
    )
    .unwrap()
}
fn binding(host: Host) -> Binding {
    Binding {
        scope: scope_key(&scope()),
        item: ItemId(Uuid::from_u128(5)),
        host,
        doc: DocumentId(Uuid::from_u128(3)),
        account_gen: 1,
        instance: 2,
        epoch: 1,
        acl: 1,
        peer: 9,
        region: HomeRegion::MeKsa,
    }
}
fn edit() -> CommittedEdit {
    CommittedEdit {
        op: OperationId(Uuid::from_u128(4)),
        delta: b"canary".to_vec(),
        projection: vec![2],
        manifest: vec![3],
    }
}
#[test]
fn interrupted_pilot() {
    let Some(path) = std::env::var_os("MAKTAB_PILOT_CHILD") else {
        return;
    };
    let host = match std::env::var("MAKTAB_TEST_HOST").unwrap().as_str() {
        "pdf" => Host::Wathaeq,
        "sheet" => Host::Jadawel,
        "text" => Host::Nosos,
        "slides" => Host::Shara2e7,
        "diagram" => Host::Rosoom,
        _ => panic!(),
    };
    let mut db = open(std::path::Path::new(&path));
    let mut session = Session::attach(binding(host), Access::Editable, 0);
    session.capture(edit()).unwrap();
    session.flush(&mut db, 1).unwrap();
    let lease = db.acquire(2).unwrap();
    assert_eq!(db.claim(lease, 3).unwrap().unwrap().op, edit().op);
    std::process::exit(17);
}
#[test]
fn offline_restart_and_review() {
    for host in [
        Host::Jadawel,
        Host::Wathaeq,
        Host::Nosos,
        Host::Shara2e7,
        Host::Rosoom,
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mirror");
        let b = binding(host);
        let mut db = open(&dir.path().join("failed-write"));
        let mut session = Session::attach(b, Access::Editable, 0);
        session.capture(edit()).unwrap();
        assert!(!session.can_close());
        assert_eq!(session.flush(&mut db, 50000), Err(Error::Locked));
        assert!(!session.can_close());
        assert!(session.capture(edit()).is_err());
        session.flush(&mut db, 1).unwrap();
        assert!(session.can_close());
        drop(db);
        let mut child = std::process::Command::new(std::env::current_exe().unwrap());
        child
            .args(["--exact", "interrupted_pilot"])
            .env("MAKTAB_PILOT_CHILD", &path);
        child.env(
            "MAKTAB_TEST_HOST",
            match host {
                Host::Wathaeq => "pdf",
                Host::Jadawel => "sheet",
                Host::Nosos => "text",
                Host::Shara2e7 => "slides",
                Host::Rosoom => "diagram",
            },
        );
        assert_eq!(child.status().unwrap().code(), Some(17));
        let op = edit().op;
        let mut db = open(&path);
        let mut session = Session::resume(b, Access::Editable, &db, 1, 16000).unwrap();
        assert_eq!(session.projection(), Some([2].as_slice()));
        assert_ne!(db.state(b.doc, 16000).unwrap(), SyncState::Synced);
        session.suspend();
        assert!(session.projection().is_none());
        assert!(!session.can_edit());
        assert!(
            Session::resume(Binding { epoch: 2, ..b }, Access::Editable, &db, 1, 16000).is_err()
        );
        let mut session = Session::resume(b, Access::Editable, &db, 1, 16000).unwrap();
        let lease = db.acquire(16001).unwrap();
        assert_eq!(db.claim(lease, 16002).unwrap().unwrap().op, op);
        assert_eq!(db.state(b.doc, 16003).unwrap(), SyncState::Syncing);
        db.ack(lease, op, 16004).unwrap();
        let pdf = b"%PDF-1.7\ncanary".to_vec();
        let mut head = ReviewedHead::new(b, VersionId(Uuid::from_u128(8)), 8, &pdf);
        let mut permit = SignPermit {
            head,
            online: true,
            authorized: true,
            modification_allowed: true,
            assurance: Assurance::Acceptance,
        };
        let export = session.workbook_export(
            &db,
            16005,
            permit,
            ItemId(Uuid::from_u128(6)),
            OperationId(Uuid::from_u128(7)),
        );
        if host == Host::Jadawel {
            let request = export.unwrap();
            assert_eq!(request.body.reviewed_version, head.version);
            assert!(request.path.starts_with("/v1/workspaces/"));
        } else {
            assert!(export.is_err());
        }
        let preview = session.freeze(&db, 16005, permit, pdf).unwrap();
        #[cfg(feature = "pilot")]
        {
            use maktab_slint::reducer::{Effect, Model, Phase, State};
            let mut state = State::new(b.account_gen, b.instance);
            let model = Model {
                can_request: true,
                ..Default::default()
            };
            assert_eq!(
                state.apply(ui::snapshot(
                    &session,
                    1,
                    model,
                    db.state(b.doc, 16005),
                    Some(&preview)
                )),
                Effect::Render
            );
            assert_eq!(state.model().phase, Phase::Synced);
            assert_eq!(state.model().frozen_version, Some(8));
            state.apply(ui::snapshot(
                &session,
                2,
                Model::default(),
                Err(Error::Storage),
                Some(&preview),
            ));
            assert_eq!(state.model().phase, Phase::Recovery);
            assert!(state.model().frozen_version.is_none());
        }
        assert_eq!(preview.bytes(), b"%PDF-1.7\ncanary");
        permit.online = false;
        assert!(session.confirm(&db, 16006, permit, &preview).is_err());
        permit.online = true;
        head.version = VersionId(Uuid::from_u128(9));
        permit.head = head;
        assert!(session.confirm(&db, 16006, permit, &preview).is_err());
        permit.head.version = VersionId(Uuid::from_u128(8));
        let draft = session.confirm(&db, 16007, permit, &preview).unwrap();
        assert_eq!(draft.version, permit.head.version);
        assert!(session.confirm(&db, 16008, permit, &preview).is_err());
    }
}
#[test]
fn lazy_worker_drains_the_owned_commit() {
    use maktab_sdk::runtime::{CloudRuntime, StoreLane};
    use std::{sync::mpsc, time::Duration};
    let runtime = CloudRuntime::default();
    assert!(!runtime.started());
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mirror");
    let (send, recv) = mpsc::channel();
    assert!(runtime
        .try_submit(async move {
            let lane = StoreLane::open(move || {
                Mirror::open(
                    &path,
                    &scope(),
                    zeroize::Zeroizing::new([7; 32]),
                    Grant::SharedUntil(i64::MAX),
                    0,
                )
            })
            .await
            .unwrap();
            assert!(send.send(lane).is_ok());
        })
        .is_ok());
    let lane = recv.recv_timeout(Duration::from_secs(15)).unwrap();
    let mut session = Session::attach(binding(Host::Jadawel), Access::Editable, 0);
    session.capture(edit()).unwrap();
    let (send, recv) = mpsc::channel();
    session
        .enqueue(&runtime, lane, move |completion| {
            assert!(send.send(completion).is_ok())
        })
        .unwrap();
    assert!(!session.can_close());
    runtime.shutdown().unwrap();
    session
        .finish(recv.recv_timeout(Duration::from_secs(15)).unwrap())
        .unwrap();
    assert!(session.can_close());
    assert_eq!(open(&dir.path().join("mirror")).pending().unwrap(), 1);
}
#[test]
fn telemetry_pilot_child() {
    let Some(log_dir) = std::env::var_os("MAKTAB_PILOT_LOG_DIR") else {
        return;
    };
    let sink = maktab_telemetry::subscriber(maktab_telemetry::TelemetryConfig {
        log_dir: log_dir.into(),
    })
    .unwrap();
    tracing::subscriber::with_default(sink, || {
        let mut session = Session::attach(binding(Host::Jadawel), Access::Unsupported, 0);
        assert!(session.capture(edit()).is_err());
        tracing::info!(name:"pdf.anchor",password="canary",formula="canary",signer="canary",token="canary",url="canary",path="canary",cookie="canary",otp="canary",vault_key="canary",capability="canary");
    });
}
#[test]
fn telemetry_excludes_content_and_credentials() {
    // Tracing caches callsite interest process-wide; isolate the subscriber run
    // from parallel tests in this binary that invoke Session without a subscriber.
    let dir = tempfile::tempdir().unwrap();
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "telemetry_pilot_child"])
        .env("MAKTAB_PILOT_LOG_DIR", dir.path())
        .status()
        .unwrap();
    assert!(
        status.success(),
        "telemetry pilot child exited with {status}"
    );
    let logs = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|file| std::fs::read_to_string(file.unwrap().path()).unwrap())
        .collect::<String>();
    assert!(logs.contains("jadawel") && logs.contains("rejected"));
    assert!(!logs.contains("canary"));
}
#[test]
fn denied_windows_and_stale_callbacks() {
    let b = binding(Host::Wathaeq);
    for access in [
        Access::Locked,
        Access::Partial,
        Access::TilesOnly,
        Access::Unsupported,
        Access::ReadOnly,
    ] {
        let mut s = Session::attach(b, access, 0);
        assert!(s.capture(edit()).is_err());
    }
    let mut s = Session::attach(b, Access::Editable, 0);
    for stale in [
        Binding {
            account_gen: 2,
            ..b
        },
        Binding { instance: 3, ..b },
        Binding {
            region: HomeRegion::Eu,
            ..b
        },
        Binding { epoch: 2, ..b },
    ] {
        assert!(!s.apply_remote(stale, 1, vec![1]));
    }
    assert!(s.apply_remote(b, 1, vec![2]));
    assert!(!s.apply_remote(b, 1, vec![3]));
    assert!(s.can_close());
    assert_eq!(s.projection(), Some([2].as_slice()));
}

#[cfg(feature = "pilot")]
#[test]
fn private_controller_stops_follow_before_presentation_or_edit() {
    use maktab_slint::geometry::*;
    use rollout::Controller;
    struct Native(Host);
    impl GeometryPort for Native {
        fn project(&self, anchor: StableAnchor) -> AnchorGeometry {
            AnchorGeometry::Visible(anchor.bounds)
        }
        fn navigate(&mut self, _: Viewport, peer: u64) -> FollowResult {
            assert_eq!(peer, 7);
            FollowResult::MovedRemotely
        }
    }
    impl rollout::Controller for Native {
        type Selection = u64;
        fn host(&self) -> Host {
            self.0
        }
        fn anchor(&self, target: u64) -> Option<StableAnchor> {
            Some(StableAnchor {
                kind: MarkerKind::SlideGhost,
                target,
                bounds: [0., 0., 1., 1.],
            })
        }
        fn viewport(&self) -> Viewport {
            Viewport {
                target: 1,
                zoom: 1.,
                scroll: [0., 0.],
            }
        }
    }
    for host in [Host::Nosos, Host::Shara2e7, Host::Rosoom] {
        let b = binding(host);
        let mut adapter = rollout::CloudDocumentAdapter::bind(
            Session::attach(b, Access::Editable, 0),
            Native(host),
        )
        .unwrap();
        let ticket = adapter.start(7, 1000).unwrap();
        let view = || Native(host).viewport();
        assert!(matches!(
            adapter.follow(ticket, 1, view()),
            FollowResult::MovedRemotely
        ));
        assert_eq!(adapter.ghost(10), host != Host::Nosos);
        assert!(!adapter.ghost(59));
        assert_eq!(adapter.ghost(70), host != Host::Nosos);
        adapter.presenting(true);
        if host == Host::Shara2e7 {
            assert!(adapter.start(7, 1000).is_none());
            assert!(matches!(
                adapter.follow(ticket, 2, view()),
                FollowResult::Ignored
            ));
        }
        assert!(adapter.apply_remote(b, 2, vec![1]));
        assert!(!adapter.apply_remote(b, 2, vec![2]));
        adapter.capture(edit()).unwrap();
        assert!(matches!(
            adapter.follow(ticket, 3, view()),
            FollowResult::Ignored
        ));
        adapter.session().suspend();
        assert!(adapter.viewport().is_none());
        assert!(adapter.anchor(1).is_none());
    }
}

#[cfg(feature = "pilot")]
#[test]
fn the_folder_host_waits_longer_after_failures_and_gives_the_lease_back() {
    use maktab_desktop::pilot::rollout::FolderHost;
    use maktab_sdk::mirror::folder::{Folder, Page, Phase, Remote, RemoteError, Stored, Upload};
    use std::{cell::Cell, io::Write, rc::Rc, time::Duration};
    struct Away(Rc<Cell<bool>>);
    impl Remote for Away {
        fn changes(&mut self, _: Option<&str>) -> Result<Page, RemoteError> {
            if self.0.get() {
                return Err(RemoteError::Offline);
            }
            Ok(Page {
                changes: Vec::new(),
                cursor: "0".into(),
                more: false,
            })
        }
        fn download(&mut self, _: ItemId, _: u64, _: &mut dyn Write) -> Result<(), RemoteError> {
            Err(RemoteError::Failed)
        }
        fn upload(
            &mut self,
            _: &Upload<'_>,
            _: &mut dyn FnMut() -> bool,
        ) -> Result<Stored, RemoteError> {
            Err(RemoteError::Failed)
        }
        fn remove(&mut self, _: OperationId, _: ItemId, _: u64) -> Result<(), RemoteError> {
            Err(RemoteError::Failed)
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("Drive");
    std::fs::create_dir(&root).unwrap();
    let away = Rc::new(Cell::new(true));
    let folder = Folder::new(root, "conflict copy");
    let mut host = FolderHost::new(open(&dir.path().join("mirror")), folder, Away(away.clone()));
    let mut waits = Vec::new();
    for _ in 0..7 {
        let report = host.run(&|| 1, &|| false).unwrap();
        assert_eq!(report.stopped, Some(RemoteError::Offline));
        waits.push(host.wait().as_secs());
    }
    assert_eq!(waits, [60, 120, 240, 480, 900, 900, 900]);
    assert_eq!(host.status(1).unwrap().phase, Phase::Offline);
    away.set(false);
    assert_eq!(host.run(&|| 1, &|| false).unwrap().stopped, None);
    assert_eq!(host.wait(), Duration::from_secs(30));
    assert_eq!(host.status(1).unwrap().phase, Phase::UpToDate);
    host.pause("", 1).unwrap();
    assert_eq!(host.status(1).unwrap().phase, Phase::Paused);
    host.resume("", 1).unwrap();
    assert_eq!(host.status(1).unwrap().phase, Phase::UpToDate);
}
