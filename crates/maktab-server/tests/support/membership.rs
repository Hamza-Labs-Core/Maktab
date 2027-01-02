//! Synthetic, offline-only membership recovery on disposable PostgreSQL primaries.
use super::share_db::{actor, guest_row, member_row, now_unix, run_tx, scope, TestDb};
use maktab_protocol::{
    auth::UnixTime, drive::DriveScope, drive_gateway::BlobRegion, ActorId, HomeRegion,
};
use maktab_server::clock::ManualClock;
use maktab_server::drive::acl::{AclAuthority, IdentityFence, MemberRow, ShareOrgPolicy};
use maktab_server::drive::gateway::{ObjectLockedLedgerSink, RevocationLedgerSink};
use maktab_server::drive::pg::membership::{MembershipLedger, Restriction};
use maktab_server::drive::DriveError;
use postgres::Client;
use std::{fs, sync::Arc};
use tempfile::TempDir;
use uuid::Uuid;

const HISTORY: Uuid = Uuid::from_u128(912);
const END: UnixTime = UnixTime(4_102_444_800);
const A: ActorId = ActorId(Uuid::from_u128(101));
const B: ActorId = ActorId(Uuid::from_u128(102));
const C: ActorId = ActorId(Uuid::from_u128(103));
const D: ActorId = ActorId(Uuid::from_u128(104));

struct Fixture {
    owner: Client,
    app: Client,
    admin: Client,
    db: TestDb,
    dir: TempDir,
    scope: DriveScope,
    ledger: MembershipLedger,
}

impl Fixture {
    fn new(name: &str, region: HomeRegion) -> Option<Self> {
        let db = TestDb::create(name)?;
        let mut owner = db.connect_superuser();
        let scope = DriveScope {
            region,
            ..scope(17, 29)
        };
        owner
            .execute(
                "INSERT INTO organizations(tenant_id) VALUES ($1)",
                &[&scope.tenant_id.0],
            )
            .unwrap();
        owner
            .execute(
                "INSERT INTO workspaces(tenant_id,workspace_id,home_region,quota_bytes)
            VALUES ($1,$2,$3,1000000)",
                &[&scope.tenant_id.0, &scope.workspace_id.0, &region.as_str()],
            )
            .unwrap();
        for actor in [A, B, C, D] {
            owner
                .execute(
                    "INSERT INTO workspace_members(tenant_id,workspace_id,principal_id,kind)
                SELECT tenant_id,workspace_id,$1,'member' FROM workspaces",
                    &[&actor.0],
                )
                .unwrap();
        }
        owner
            .execute(
                "UPDATE workspace_members SET expires_at=to_timestamp(4102445800.25)
            WHERE principal_id=$1",
                &[&D.0],
            )
            .unwrap();
        owner
            .batch_execute(
                "CREATE TEMP TABLE original AS TABLE workspace_members;
            CREATE TEMP TABLE workspace_backup AS TABLE workspaces;",
            )
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let ledger = MembershipLedger::provision(dir.path(), scope, HISTORY).unwrap();
        Some(Self {
            owner,
            app: db.connect_app().0,
            admin: db.connect_admin_role().0,
            db,
            dir,
            scope,
            ledger,
        })
    }

    fn restore(&mut self) {
        self.owner
            .batch_execute(
                "BEGIN;
            DELETE FROM drive_ledger_applied;
            DELETE FROM workspace_members;
            DELETE FROM workspaces;
            INSERT INTO workspaces SELECT * FROM workspace_backup;
            INSERT INTO workspace_members SELECT * FROM original;
            COMMIT;",
            )
            .unwrap();
    }

    fn tenure(&mut self, actor: ActorId) -> Uuid {
        self.owner
            .query_one(
                "SELECT tenure FROM workspace_members WHERE principal_id=$1",
                &[&actor.0],
            )
            .unwrap()
            .get(0)
    }

    fn restrict(&mut self, actor: ActorId, change: Restriction) -> Result<[u8; 32], DriveError> {
        let tenure = self.tenure(actor);
        self.ledger
            .revoke_membership(&mut self.admin, actor, tenure, change)
    }

    fn reopen(&mut self) {
        self.ledger =
            MembershipLedger::open(self.dir.path(), self.scope, HISTORY, self.ledger.head())
                .unwrap();
    }

    fn reconcile(&mut self) -> Result<(), DriveError> {
        self.ledger.reconcile_membership(
            &mut self.app,
            &mut self.admin,
            actor(77).actor_id,
            now_unix(),
        )
    }

    fn check(&mut self, sql: &str) {
        assert!(
            self.owner.query_one(sql, &[]).unwrap().get::<_, bool>(0),
            "{sql}"
        );
    }
}

#[test]
fn all_homes_recover_the_exact_prefix_without_blob_storage() {
    for (name, region) in [
        ("membership_ksa", HomeRegion::MeKsa),
        ("membership_eu", HomeRegion::Eu),
        ("membership_us", HomeRegion::Us),
    ] {
        let Some(mut f) = Fixture::new(name, region) else {
            return;
        };
        let old = f.tenure(A);
        let member = f.tenure(C);
        let expiry = f.tenure(D);
        let first = f.restrict(A, Restriction::Remove).unwrap();
        f.owner
            .batch_execute("CREATE TEMP TABLE first_id AS TABLE drive_ledger_applied;")
            .unwrap();
        f.restrict(B, Restriction::Deactivate).unwrap();
        f.restrict(
            C,
            Restriction::ToGuest {
                shorten_to: Some(END),
            },
        )
        .unwrap();
        f.restrict(D, Restriction::Ends(END)).unwrap();
        assert_ne!(member, f.tenure(C));
        assert_eq!(expiry, f.tenure(D));
        assert!(f.restrict(D, Restriction::Ends(END.plus(1))).is_err());
        assert!(MembershipLedger::open(f.dir.path(), f.scope, HISTORY, first).is_err());
        f.owner.batch_execute("DELETE FROM drive_ledger_applied WHERE entry_id IN (SELECT entry_id FROM first_id)").unwrap();
        assert!(f.reconcile().is_err(), "non-prefix");
        f.restore();
        f.reopen();
        f.reconcile().unwrap();
        f.reconcile().unwrap();
        f.check(
            "SELECT NOT reconcile_pending AND acl_epoch > 5
            AND restore_generation <> '00000000-0000-0000-0000-000000000000' FROM workspaces",
        );
        f.check("SELECT count(*)=5 AND NOT bool_or(audit_pending) FROM drive_ledger_applied");
        f.check(
            "SELECT count(*)=4 AND bool_and(region=(SELECT home_region FROM workspaces))
            FROM drive_audit_events WHERE event_code='drive.epoch_reconcile'",
        );
        f.check("SELECT NOT EXISTS (SELECT FROM drive_grant_epochs)");
        f.check(
            "SELECT count(*)=3 AND count(*) FILTER (WHERE NOT active)=1
            AND count(*) FILTER (WHERE kind='guest' AND expires_at=to_timestamp(4102444800))=1
            AND count(*) FILTER (WHERE kind='member' AND expires_at=to_timestamp(4102444800))=1
            FROM workspace_members",
        );
        // Applied removal plus a genuine later enrollment survives. The
        // original tenure restored alongside its applied ID is rejected.
        f.owner
            .execute(
                "INSERT INTO workspace_members(tenant_id,workspace_id,principal_id,kind)
            SELECT tenant_id,workspace_id,$1,'member' FROM workspaces",
                &[&A.0],
            )
            .unwrap();
        let fresh = f.tenure(A);
        assert_ne!(old, fresh);
        assert!(f
            .ledger
            .revoke_membership(&mut f.admin, A, old, Restriction::Remove)
            .is_err());
        f.reconcile().unwrap();
        assert_eq!(f.tenure(A), fresh);
        f.owner
            .execute(
                "UPDATE workspace_members SET tenure=$1 WHERE principal_id=$2",
                &[&old, &A.0],
            )
            .unwrap();
        assert!(f.reconcile().is_err());
    }
}

#[test]
fn a_failed_commit_and_interrupted_replay_keep_the_whole_restriction() {
    let Some(mut f) = Fixture::new("membership_crash", HomeRegion::MeKsa) else {
        return;
    };
    let before = f.ledger.head();
    let tenure = f.tenure(A);
    f.owner
        .batch_execute(
            "CREATE FUNCTION interrupt_recovery() RETURNS trigger LANGUAGE plpgsql
        AS $$ BEGIN RAISE EXCEPTION 'synthetic crash'; END $$;
        CREATE CONSTRAINT TRIGGER stop_commit AFTER INSERT ON drive_ledger_applied
        DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION interrupt_recovery()",
        )
        .unwrap();
    assert!(f
        .restrict(
            A,
            Restriction::ToGuest {
                shorten_to: Some(END)
            }
        )
        .is_err());
    assert_ne!(before, f.ledger.head());
    assert_eq!(tenure, f.tenure(A));
    f.check("SELECT NOT EXISTS (SELECT FROM drive_ledger_applied)");
    f.reopen();
    assert!(f.restrict(B, Restriction::Remove).is_err());
    f.owner
        .batch_execute(
            "DROP TRIGGER stop_commit ON drive_ledger_applied;
        CREATE TRIGGER stop_admin BEFORE UPDATE ON workspace_members
        FOR EACH ROW EXECUTE FUNCTION interrupt_recovery()",
        )
        .unwrap();
    assert!(f.reconcile().is_err());
    f.check("SELECT reconcile_pending AND (SELECT count(*)=1 FROM drive_ledger_applied) FROM workspaces");
    assert_eq!(tenure, f.tenure(A));
    f.owner
        .batch_execute(
            "DROP TRIGGER stop_admin ON workspace_members;
        CREATE TRIGGER stop_audit BEFORE INSERT ON drive_audit_events
        FOR EACH ROW EXECUTE FUNCTION interrupt_recovery()",
        )
        .unwrap();
    f.reopen();
    assert!(f.reconcile().is_err());
    f.check("SELECT reconcile_pending AND (SELECT count(*)=2 FROM drive_ledger_applied WHERE audit_pending) FROM workspaces");
    f.check("SELECT count(*)=1 FROM workspace_members WHERE kind='guest' AND expires_at=to_timestamp(4102444800)");
    let guest = f.tenure(A);
    assert_ne!(tenure, guest);
    f.owner
        .batch_execute("DROP TRIGGER stop_audit ON drive_audit_events")
        .unwrap();
    f.reopen();
    f.reconcile().unwrap();
    assert_eq!(f.tenure(A), guest);
    f.check("SELECT count(*)=1 FROM drive_audit_events");
    f.owner
        .execute(
            "UPDATE workspace_members SET kind='member' WHERE principal_id=$1",
            &[&A.0],
        )
        .unwrap();
    assert_ne!(guest, f.tenure(A));
    f.reconcile().unwrap();
}

#[test]
fn missing_damaged_and_misplaced_evidence_never_advances_the_snapshot() {
    let Some(mut f) = Fixture::new("membership_files", HomeRegion::Us) else {
        return;
    };
    let root = f.dir.path().to_owned();
    let other = DriveScope {
        region: HomeRegion::MeKsa,
        ..f.scope
    };
    let vacant = tempfile::tempdir().unwrap();
    let mut wrong = MembershipLedger::provision(vacant.path(), other, HISTORY).unwrap();
    let tenure = f.tenure(A);
    assert!(wrong
        .revoke_membership(&mut f.admin, A, tenure, Restriction::Remove)
        .is_err());
    assert!(MembershipLedger::provision(&root, f.scope, HISTORY).is_err());
    let mut stale = MembershipLedger::open(&root, f.scope, HISTORY, f.ledger.head()).unwrap();
    f.restrict(A, Restriction::ToGuest { shorten_to: None })
        .unwrap();
    let guest = f.tenure(A);
    assert!(stale
        .revoke_membership(&mut f.admin, A, guest, Restriction::Remove)
        .is_err());
    f.restrict(A, Restriction::Deactivate).unwrap();
    let head = f.restrict(A, Restriction::Remove).unwrap();
    assert!(MembershipLedger::open(&root, other, HISTORY, head).is_err());
    assert!(MembershipLedger::open(&root, f.scope, Uuid::from_u128(999), head).is_err());
    assert!(MembershipLedger::open(
        &root,
        DriveScope {
            workspace_id: scope(17, 30).workspace_id,
            ..f.scope
        },
        HISTORY,
        head
    )
    .is_err());
    assert!(MembershipLedger::open(
        &root,
        DriveScope {
            tenant_id: scope(18, 29).tenant_id,
            ..f.scope
        },
        HISTORY,
        head
    )
    .is_err());
    f.restore();
    for name in ["manifest", "00000000000000000002", "00000000000000000003"] {
        let path = root.join(name);
        let bytes = fs::read(&path).unwrap();
        fs::remove_file(&path).unwrap();
        assert!(f.reconcile().is_err());
        assert!(MembershipLedger::open(&root, f.scope, HISTORY, head).is_err());
        fs::write(&path, b"{}").unwrap();
        assert!(f.reconcile().is_err());
        fs::write(&path, &bytes).unwrap();
    }
    // Syntactically valid tampering is still rejected by the pinned digest.
    let tail = root.join("00000000000000000003");
    let bytes = fs::read_to_string(&tail).unwrap();
    let edited = bytes.replace("\"epoch\":4", "\"epoch\":5");
    assert_ne!(bytes, edited);
    fs::write(&tail, edited).unwrap();
    assert!(MembershipLedger::open(&root, f.scope, HISTORY, head).is_err());
    fs::write(&tail, bytes).unwrap();
    let bad = root.join("unknown");
    std::os::unix::fs::symlink(root.join("manifest"), &bad).unwrap();
    assert!(f.reconcile().is_err());
    fs::remove_file(bad).unwrap();
    f.check("SELECT acl_epoch=1 AND NOT reconcile_pending FROM workspaces");
    f.reconcile().unwrap();
    assert!(f
        .owner
        .query_opt(
            "SELECT 1 FROM workspace_members WHERE principal_id=$1",
            &[&A.0]
        )
        .unwrap()
        .is_none());
}

#[test]
fn an_unrelated_fence_or_tenure_is_never_consumed() {
    let Some(mut f) = Fixture::new("membership_scope", HomeRegion::Eu) else {
        return;
    };
    f.restrict(B, Restriction::Remove).unwrap();
    f.restore();
    f.owner
        .batch_execute(
            "INSERT INTO drive_ledger_applied(tenant_id, workspace_id)
        SELECT tenant_id,workspace_id FROM workspaces",
        )
        .unwrap();
    assert!(f.reconcile().is_err());
    f.restore();
    f.owner
        .batch_execute("UPDATE workspaces SET reconcile_pending=true")
        .unwrap();
    assert!(f.reconcile().is_err());
    f.check("SELECT reconcile_pending FROM workspaces");
    f.restore();
    f.owner
        .execute(
            "UPDATE workspace_members SET tenure=gen_random_uuid() WHERE principal_id=$1",
            &[&B.0],
        )
        .unwrap();
    let replacement = f.tenure(B);
    assert!(f.reconcile().is_err());
    assert_eq!(replacement, f.tenure(B));
    f.check("SELECT reconcile_pending FROM workspaces");
}

#[test]
fn ksa_refuses_the_legacy_writer_even_if_the_caller_commits_and_both_blob_sinks_exist() {
    let Some(mut f) = Fixture::new("membership_roles", HomeRegion::MeKsa) else {
        return;
    };
    let (mut admin, login) = f.db.connect_admin_role();
    let eu = Arc::new(ObjectLockedLedgerSink::new(BlobRegion::Eu));
    let us = Arc::new(ObjectLockedLedgerSink::new(BlobRegion::Us));
    let authority = AclAuthority::new(
        Arc::new(ManualClock::new(now_unix())),
        ShareOrgPolicy::default(),
    )
    .with_revocation_ledger(eu.clone())
    .with_revocation_ledger(us.clone());
    for row in [
        guest_row(),
        MemberRow {
            active: false,
            ..member_row()
        },
        MemberRow {
            expires_at: Some(END),
            ..member_row()
        },
    ] {
        assert!(
            run_tx(&mut admin, &login, f.scope, |tx| IdentityFence::put_member(
                tx, &authority, A, row
            ))
            .is_err()
        );
    }
    assert!(run_tx(&mut admin, &login, f.scope, |tx| {
        IdentityFence::remove_member(tx, &authority, A)
    })
    .is_err());
    assert!(
        run_tx(&mut admin, &login, f.scope, |tx| IdentityFence::put_member(
            tx,
            &authority,
            D,
            MemberRow {
                expires_at: Some(END.plus(1000)),
                ..member_row()
            }
        ))
        .is_err()
    );
    f.check("SELECT acl_epoch=1 AND NOT EXISTS (SELECT FROM drive_ledger_applied) FROM workspaces");
    let tenure = f.tenure(A);
    assert!(f
        .ledger
        .revoke_membership(&mut f.app, A, tenure, Restriction::Remove)
        .is_err());
    assert!(f
        .ledger
        .revoke_membership(&mut f.owner, A, tenure, Restriction::Remove)
        .is_err());
    f.check("SELECT NOT has_column_privilege('maktab_drive_app','workspace_members','kind','UPDATE')
        AND NOT has_column_privilege('maktab_drive_admin','workspace_members','tenure','UPDATE')
        AND NOT has_function_privilege('maktab_drive_admin','drive_reconcile_fence(uuid,uuid)','EXECUTE')
        AND NOT has_table_privilege('maktab_identity_restore','drive_ledger_applied','SELECT')
        AND NOT has_table_privilege('maktab_preauth','drive_ledger_applied','SELECT')");
    f.restrict(A, Restriction::Remove).unwrap();
    f.restore();
    assert!(f
        .ledger
        .reconcile_membership(&mut f.admin, &mut f.app, B, now_unix())
        .is_err());
    f.reconcile().unwrap();
    assert!(eu.read_all().unwrap().is_empty() && us.read_all().unwrap().is_empty());
}

#[test]
fn partial_backup_preserves_reenrollment_and_an_already_shorter_expiry() {
    let Some(mut f) = Fixture::new("membership_prefix", HomeRegion::Eu) else {
        return;
    };
    f.restrict(A, Restriction::Remove).unwrap();
    f.owner
        .execute(
            "INSERT INTO workspace_members(tenant_id,workspace_id,principal_id,kind)
        SELECT tenant_id,workspace_id,$1,'member' FROM workspaces",
            &[&A.0],
        )
        .unwrap();
    let fresh = f.tenure(A);
    f.owner
        .batch_execute(
            "CREATE TEMP TABLE prefix_ids AS TABLE drive_ledger_applied;
        CREATE TEMP TABLE prefix_members AS TABLE workspace_members;",
        )
        .unwrap();
    f.restrict(D, Restriction::Ends(END)).unwrap();
    f.restrict(C, Restriction::Deactivate).unwrap();
    f.restore();
    f.owner
        .batch_execute(
            "UPDATE workspaces SET acl_epoch=2;
        INSERT INTO drive_ledger_applied SELECT * FROM prefix_ids;
        DELETE FROM workspace_members;
        INSERT INTO workspace_members SELECT * FROM prefix_members;
        UPDATE workspace_members SET expires_at=to_timestamp(4102444799.75)
            WHERE expires_at IS NOT NULL;",
        )
        .unwrap();
    f.reconcile().unwrap();
    assert_eq!(fresh, f.tenure(A));
    f.check(
        "SELECT count(*)=1 FROM workspace_members WHERE expires_at=to_timestamp(4102444799.75)",
    );
    f.check("SELECT count(*)=2 FROM drive_audit_events");
    f.check("SELECT count(*)=1 FROM workspace_members WHERE NOT active");
    f.restrict(A, Restriction::Remove).unwrap();
    f.reconcile().unwrap();
}

#[test]
fn a_gap_between_outstanding_tenures_keeps_the_fence_closed() {
    let Some(mut f) = Fixture::new("membership_gap", HomeRegion::Us) else {
        return;
    };
    let original = f.tenure(B);
    f.restrict(B, Restriction::ToGuest { shorten_to: None })
        .unwrap();
    // The later removal refers to a promotion absent in this backup.
    f.owner
        .execute(
            "UPDATE workspace_members SET kind='member' WHERE principal_id=$1",
            &[&B.0],
        )
        .unwrap();
    f.restrict(B, Restriction::Remove).unwrap();
    f.restore();
    assert!(f.reconcile().is_err());
    assert_eq!(original, f.tenure(B));
    f.check("SELECT reconcile_pending FROM workspaces");
}

#[test]
fn a_later_removal_follows_a_replayed_guest_across_original_and_replayed_backups() {
    let Some(mut f) = Fixture::new("membership_repeated", HomeRegion::Eu) else {
        return;
    };
    f.restrict(A, Restriction::ToGuest { shorten_to: None })
        .unwrap();
    let original_guest = f.tenure(A);
    f.owner
        .batch_execute(
            "CREATE TEMP TABLE guest_members AS TABLE workspace_members;
        CREATE TEMP TABLE guest_ids AS TABLE drive_ledger_applied;",
        )
        .unwrap();
    f.restore();
    f.reopen();
    f.reconcile().unwrap();
    let replayed_guest = f.tenure(A);
    assert_ne!(original_guest, replayed_guest);
    f.owner
        .batch_execute(
            "CREATE TEMP TABLE replay_members AS TABLE workspace_members;
        CREATE TEMP TABLE replay_ids AS TABLE drive_ledger_applied;
        CREATE TEMP TABLE replay_workspace AS TABLE workspaces;",
        )
        .unwrap();
    f.restrict(B, Restriction::Deactivate).unwrap();
    f.restrict(A, Restriction::Remove).unwrap();

    // The same second restriction must work from the pre-demotion backup,
    // the original guest snapshot and the guest produced by a previous replay.
    for prefix in [
        "",
        "UPDATE workspaces SET acl_epoch=2;
         DELETE FROM workspace_members;
         INSERT INTO workspace_members SELECT * FROM guest_members;
         INSERT INTO drive_ledger_applied SELECT * FROM guest_ids;",
        "DELETE FROM workspace_members;
         DELETE FROM workspaces;
         INSERT INTO workspaces SELECT * FROM replay_workspace;
         INSERT INTO workspace_members SELECT * FROM replay_members;
         INSERT INTO drive_ledger_applied SELECT * FROM replay_ids;",
    ] {
        f.restore();
        if !prefix.is_empty() {
            f.owner.batch_execute(prefix).unwrap();
        }
        f.reopen();
        f.reconcile().unwrap();
        f.reconcile().unwrap();
        f.check("SELECT NOT reconcile_pending FROM workspaces");
        f.check(
            "SELECT count(*)=3 AND count(*) FILTER (WHERE NOT active)=1 FROM workspace_members",
        );
        assert!(f
            .owner
            .query_opt(
                "SELECT 1 FROM workspace_members WHERE principal_id=$1",
                &[&A.0]
            )
            .unwrap()
            .is_none());
    }
    // Merely looking like a guest is insufficient evidence of continuity.
    f.restore();
    f.owner
        .batch_execute(
            "UPDATE workspaces SET acl_epoch=2;
        DELETE FROM workspace_members;
        INSERT INTO workspace_members SELECT * FROM guest_members;
        INSERT INTO drive_ledger_applied SELECT * FROM guest_ids;
        UPDATE workspace_members SET tenure=gen_random_uuid() WHERE kind='guest';",
        )
        .unwrap();
    let unrelated = f.tenure(A);
    assert!(f.reconcile().is_err());
    assert_eq!(unrelated, f.tenure(A));
    f.check("SELECT reconcile_pending FROM workspaces");
}

#[test]
fn failed_demotion_commit_then_replay_and_new_restrictions_survive_the_oldest_backup() {
    let Some(mut f) = Fixture::new("membership_rollback_chain", HomeRegion::MeKsa) else {
        return;
    };
    f.owner
        .batch_execute(
            "CREATE FUNCTION stop_write() RETURNS trigger LANGUAGE plpgsql
        AS $$ BEGIN RAISE EXCEPTION 'reject commit after append'; END $$;
        CREATE CONSTRAINT TRIGGER stop_write AFTER INSERT ON drive_ledger_applied
        DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION stop_write()",
        )
        .unwrap();
    let before = f.ledger.head();
    assert!(f
        .restrict(
            C,
            Restriction::ToGuest {
                shorten_to: Some(END)
            }
        )
        .is_err());
    assert_ne!(before, f.ledger.head());
    f.check("SELECT NOT EXISTS (SELECT FROM drive_ledger_applied)");
    f.owner
        .batch_execute("DROP TRIGGER stop_write ON drive_ledger_applied")
        .unwrap();
    f.reopen();
    f.reconcile().unwrap();
    let guest = f.tenure(C);
    f.restrict(C, Restriction::Deactivate).unwrap();
    f.restore();
    f.reopen();
    f.reconcile().unwrap();
    assert_ne!(guest, f.tenure(C));
    f.check(
        "SELECT count(*)=1 FROM workspace_members WHERE kind='guest' AND NOT active
             AND expires_at=to_timestamp(4102444800)",
    );
    f.restrict(C, Restriction::Remove).unwrap();
    f.restore();
    f.reopen();
    f.reconcile().unwrap();
    f.check("SELECT count(*)=3 AND bool_and(active AND kind='member') FROM workspace_members");
    f.check("SELECT NOT reconcile_pending FROM workspaces");
}

#[test]
fn expiry_limits_are_local_to_the_recorded_tenure_before_and_after_replay() {
    use super::share_db::try_tx;
    for (name, region) in [
        ("membership_renew_ksa", HomeRegion::MeKsa),
        ("membership_renew_us", HomeRegion::Us),
    ] {
        let Some(mut f) = Fixture::new(name, region) else {
            return;
        };
        let authority = AclAuthority::new(
            Arc::new(ManualClock::new(now_unix())),
            ShareOrgPolicy::default(),
        );
        let (mut admin, login) = f.db.connect_admin_role();
        let sc = f.scope;
        let mut put = |actor, row| {
            try_tx(&mut admin, &login, sc, |tx| {
                IdentityFence::put_member(tx, &authority, actor, row)
            })
        };
        f.restrict(A, Restriction::Ends(END)).unwrap();
        f.restrict(
            B,
            Restriction::ToGuest {
                shorten_to: Some(END),
            },
        )
        .unwrap();
        for restored in [false, true] {
            if restored {
                f.restore();
                f.reopen();
                f.reconcile().unwrap();
            }
            for (actor, base) in [(A, member_row()), (B, guest_row())] {
                let tenure = f.tenure(actor);
                for expires_at in [Some(END.plus(100)), None] {
                    let err = put(actor, MemberRow { expires_at, ..base }).unwrap_err();
                    assert_eq!(err.code, maktab_protocol::drive::DriveErrorCode::Conflict);
                    assert_eq!(f.tenure(actor), tenure);
                }
            }
            f.check("SELECT count(*)=2 FROM workspace_members WHERE expires_at=to_timestamp(4102444800)");
            f.reconcile().unwrap();
        }
        // An unrelated unbroken membership can still be extended and cleared.
        let d = f.tenure(D);
        for expires_at in [Some(END.plus(2000)), None] {
            put(
                D,
                MemberRow {
                    expires_at,
                    ..member_row()
                },
            )
            .unwrap();
            assert_eq!(d, f.tenure(D));
        }
        f.restrict(C, Restriction::Remove).unwrap();
        f.restrict(A, Restriction::Deactivate).unwrap();
        f.restrict(B, Restriction::Remove).unwrap();
        f.reconcile().unwrap();
        f.check("SELECT count(*)=2 AND count(*) FILTER (WHERE active)=1 FROM workspace_members");
        // A later, genuinely new tenure is not subject to the expired limit.
        let inactive = f.tenure(A);
        put(A, member_row()).unwrap();
        assert_ne!(inactive, f.tenure(A));
        f.reconcile().unwrap();
    }
}

#[test]
fn missing_outcome_or_changed_expiry_evidence_cannot_authorize_a_new_write() {
    let Some(mut f) = Fixture::new("membership_limit_tamper", HomeRegion::MeKsa) else {
        return;
    };
    f.restrict(
        A,
        Restriction::ToGuest {
            shorten_to: Some(END),
        },
    )
    .unwrap();
    let head = f.ledger.head();
    f.restore();
    f.reconcile().unwrap();
    f.owner
        .batch_execute("CREATE TEMP TABLE intact AS TABLE drive_ledger_applied;")
        .unwrap();
    for change in [
        "UPDATE drive_ledger_applied SET membership_after=NULL WHERE membership_limit IS NOT NULL",
        "UPDATE drive_ledger_applied SET membership_after=gen_random_uuid() WHERE membership_limit IS NOT NULL",
        "UPDATE drive_ledger_applied SET membership_limit=membership_limit+1 WHERE membership_limit IS NOT NULL",
        // Simulate a damaged snapshot with intact receipt IDs but a wider end.
        "ALTER TABLE workspace_members DISABLE TRIGGER workspace_member_tenure;
         UPDATE workspace_members SET expires_at=NULL WHERE kind='guest';
         ALTER TABLE workspace_members ENABLE TRIGGER workspace_member_tenure",
    ] {
        f.owner.batch_execute(change).unwrap();
        assert!(f.reconcile().is_err(), "{change}");
        assert!(f.restrict(B, Restriction::Remove).is_err());
        assert_eq!(f.ledger.head(), head);
        f.owner.batch_execute("DELETE FROM drive_ledger_applied;
            INSERT INTO drive_ledger_applied SELECT * FROM intact;").unwrap();
    }
}
