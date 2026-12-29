//! S06-07. Database owner connections are fixture setup and assertions only.
#[path = "support/search_db.rs"]
mod search_db;
use maktab_protocol::{
    drive::{ItemId, ItemKind},
    shared_document::{SharingError as Error, StopSharing},
};
use maktab_server::{
    collab::RoomScope,
    drive::{
        blobs::ByteStream,
        quota::ReserveUpload,
        sharing::{Editors, Sharing},
        trash::RestoreItem,
    },
};
use search_db::SearchWorld;
use uuid::Uuid;

#[derive(Default)]
struct Sessions(Vec<RoomScope>);
impl Editors for Sessions {
    fn revoke(&mut self, room: RoomScope, _: u64, _: Uuid) {
        self.0.push(room)
    }
}
fn doc(w: &SearchWorld, name: &str) -> ItemId {
    w.create_doc(w.root, ItemKind::Nosos, name, vec![], None, false, false)
        .0
}
fn live(w: &SearchWorld) -> i64 {
    w.db.connect_superuser()
        .query_one(
            "SELECT live FROM sharing_counts WHERE owner_id=$1",
            &[&w.owner.actor_id.0],
        )
        .unwrap()
        .get(0)
}

#[test]
fn concurrent_first_heads_and_exclusions() {
    let Some(w) = SearchWorld::new("limit") else {
        return;
    };
    let mut fixture = w.db.connect_superuser();
    let posture = fixture
        .query_one(
            "SELECT bool_and(relrowsecurity AND relforcerowsecurity),
                bool_and(NOT has_table_privilege('maktab_drive_app',oid,'UPDATE')),
                bool_and(NOT has_table_privilege('maktab_drive_app',oid,'INSERT'))
           FROM pg_class WHERE oid IN ('public.sharing_counts'::regclass,
                                       'public.sharing_settings'::regclass)",
            &[],
        )
        .unwrap();
    for col in 0..3 {
        assert!(posture.get::<_, bool>(col));
    }
    assert!(!fixture
        .query_one(
            "SELECT has_table_privilege('maktab_drive_app','public.sharing_counts','SELECT')",
            &[],
        )
        .unwrap()
        .get::<_, bool>(0));
    let ids: Vec<_> = (0..12).map(|i| doc(&w, &format!("doc{i}"))).collect();
    fixture
        .execute(
            "UPDATE drive_items SET owner_id=$1 WHERE item_id=$2",
            &[&w.fresh(), &ids[11].0],
        )
        .unwrap();
    fixture.execute("INSERT INTO acl_entries SELECT tenant_id,workspace_id,item_id,'user',$1,1,false FROM drive_items WHERE item_id=$2",&[&w.owner.actor_id.0,&ids[11].0]).unwrap();
    fixture.execute("INSERT INTO sign_report VALUES ($1,gen_random_uuid(),1,decode(repeat('ab',32),'hex'),1,1,now(),now()+interval '1 day',gen_random_uuid())",&[&w.sc.workspace_id.0]).unwrap();
    fixture
        .execute(
            "UPDATE drive_items SET head_id=NULL WHERE item_id IN ($1,$2)",
            &[&ids[9].0, &ids[10].0],
        )
        .unwrap();
    assert_eq!(live(&w), 9);
    fixture
        .batch_execute("UPDATE sharing_settings SET enabled=true")
        .unwrap();
    let barrier = std::sync::Barrier::new(2);
    let sc = w.sc;
    let outcomes = std::thread::scope(|scope| {
        let handles: Vec<_> = ids[9..11]
            .iter()
            .map(|item| {
                let (mut client, _login) = w.db.connect_app();
                let barrier = &barrier;
                scope.spawn(move || {
                    let mut tx = search_db::intake::request_tx(&mut client, sc, None);
                    barrier.wait();
                    let result = tx.execute(
                        "UPDATE drive_items SET head_id =
                         (SELECT version_id FROM versions WHERE item_id=$1 LIMIT 1)
                      WHERE item_id=$1",
                        &[&item.0],
                    );
                    match result {
                        Ok(1) => {
                            tx.commit().unwrap();
                            true
                        }
                        Err(e) => {
                            let err = e.as_db_error().unwrap();
                            assert_eq!(err.code().code(), "MS001", "{err:?}");
                            assert_eq!(err.detail(), Some("10"));
                            false
                        }
                        _ => panic!("missing document"),
                    }
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().unwrap())
            .collect::<Vec<_>>()
    });
    assert_ne!(outcomes[0], outcomes[1]);
    assert_eq!(live(&w), 10);
    fixture
        .batch_execute("UPDATE sharing_settings SET documents=3")
        .unwrap();
    assert_eq!(live(&w), 10);
    let item = ids[0];
    fixture
        .execute(
            "UPDATE drive_items SET trashed_at=now() WHERE item_id=$1",
            &[&item.0],
        )
        .unwrap();
    assert_eq!(live(&w), 9);
    let err = w
        .app(|tx| {
            w.trash.restore(
                tx,
                RestoreItem {
                    actor_id: w.owner.actor_id,
                    op_id: w.op(),
                    item_id: item,
                    target_parent_id: None,
                },
            )
        })
        .unwrap_err()
        .to_api_error();
    assert_eq!(err.limit, Some(3));
    assert!(err.message_ar.contains('3') && err.message_en.contains('3'));
    assert_eq!(live(&w), 9);
}

#[test]
fn reservation_and_actual_bytes() {
    let Some(w) = SearchWorld::with_upload_policy(
        "size",
        maktab_protocol::HomeRegion::MeKsa,
        Default::default(),
        100_000_000,
        64 * 1024 * 1024,
    ) else {
        return;
    };
    let item = doc(&w, "size");
    let (mut client, login) = w.db.connect_app();
    use maktab_server::{
        drive::blobs::UploadLease,
        upload::pg::{NewIntake, PgIntake},
    };
    use search_db::intake::{fresh_digest, CleanSandbox, CleanScanner};
    let mut fixture = w.db.connect_superuser();
    fixture
        .batch_execute("UPDATE sharing_settings SET enabled=true")
        .unwrap();
    let cmd = ReserveUpload {
        actor_id: w.owner.actor_id,
        item_id: item,
        op_id: w.op(),
        max_bytes: 26_000_000,
        lease_ttl_secs: None,
    };
    let response = w.app(|tx| w.quota.reserve_upload(tx, cmd)).unwrap();
    let lease = UploadLease {
        actor_id: cmd.actor_id,
        item_id: item,
        op_id: cmd.op_id,
        reserved_bytes: cmd.max_bytes,
        expires_at: response.expires_at,
        vault: false,
    };
    let intake = PgIntake {
        blobs: &w.blobs,
        scanner: &CleanScanner(w.sc.region),
        sandbox: &CleanSandbox(w.sc.region),
        rng: &maktab_crypto::OsRandom,
    };
    let mut req = NewIntake {
        actor: cmd.actor_id,
        item_id: item,
        op_id: cmd.op_id,
        engine: maktab_protocol::upload::Engine::Nosos,
        declared_bytes: 25_000_001,
        key_digest: fresh_digest(),
        request_digest: fresh_digest(),
        request_id: w.fresh(),
    };
    let before = w.storage.len();
    assert_eq!(
        intake
            .reserve(&mut client, &login, w.sc, &req)
            .unwrap_err()
            .to_api_error()
            .limit,
        Some(25_000_000)
    );
    req.declared_bytes = 25_000_000;
    let upload = intake.reserve(&mut client, &login, w.sc, &req).unwrap();
    let mut receive = |body| intake.receive(&mut client, &login, w.sc, upload, &lease, body);
    assert_eq!(
        receive(ByteStream::from_chunks(vec![vec![1; 25_000_000], vec![2]]))
            .unwrap_err()
            .limit,
        Some(25_000_000)
    );
    fixture
        .batch_execute("UPDATE sharing_settings SET file_bytes=7")
        .unwrap();
    assert_eq!(
        receive(ByteStream::from_bytes(vec![1; 8]))
            .unwrap_err()
            .limit,
        Some(7)
    );
    assert_eq!(w.storage.len(), before);
    fixture
        .batch_execute("UPDATE sharing_settings SET file_bytes=25000000")
        .unwrap();
    receive(ByteStream::from_bytes(vec![1; 25_000_000])).unwrap();
    assert_eq!(w.storage.len(), before + 1);
}

#[test]
fn stop_revokes_and_restore_keeps_old_access_off() {
    let Some(w) = SearchWorld::new("stop") else {
        return;
    };
    let item = doc(&w, "stop");
    let mut settings = w.db.connect_superuser();
    assert_eq!(
        settings
            .query_one("SELECT trash_days FROM sharing_settings", &[])
            .unwrap()
            .get::<_, i32>(0),
        30
    );
    settings
        .execute("UPDATE sharing_settings SET trash_days=17", &[])
        .unwrap();
    // This fixture represents a future trusted publisher. No runtime role can insert it.
    let mut fixture = w.db.connect_superuser();
    fixture.batch_execute("UPDATE sharing_settings SET enabled=true;
INSERT INTO invites SELECT tenant_id,workspace_id,gen_random_uuid(),item_id,owner_id,decode(repeat('aa',32),'hex'),'x',decode(repeat('bb',32),'hex'),1,false,now()+interval '1 day',NULL,NULL FROM drive_items WHERE head_id IS NOT NULL;
INSERT INTO share_links(tenant_id,workspace_id,link_id,item_id,token_mac,audience,role,tiles_only,otp_required,expires_at,token_box) SELECT tenant_id,workspace_id,gen_random_uuid(),item_id,decode(repeat('ab',32),'hex'),'anyone',1,false,false,now()+interval '1 day',decode(repeat('ab',48),'hex') FROM drive_items WHERE head_id IS NOT NULL;
INSERT INTO link_sessions(tenant_id,workspace_id,session_mac,link_id,generation,expires_at) SELECT tenant_id,workspace_id,decode(repeat('ac',32),'hex'),link_id,1,expires_at FROM share_links;
INSERT INTO acl_entries SELECT tenant_id,workspace_id,item_id,'user',gen_random_uuid(),3,false FROM drive_items WHERE head_id IS NOT NULL").unwrap();
    let (mut client, login) = w.db.connect_app();
    let mut sessions = Sessions::default();
    let mut service = Sharing {
        client: &mut client,
        login: &login,
        scope: w.sc,
        actor: w.owner.actor_id,
        tree: &w.tree,
        blobs: &w.blobs,
        editors: &mut sessions,
    };
    fixture
        .batch_execute("UPDATE sharing_settings SET enabled=false")
        .unwrap();
    assert!(matches!(service.latest(item), Err(Error::Disabled)));
    fixture
        .batch_execute("UPDATE sharing_settings SET enabled=true")
        .unwrap();
    service.actor = maktab_protocol::ActorId(w.fresh());
    assert!(matches!(service.latest(item), Err(Error::Denied)));
    service.actor = w.owner.actor_id;
    let original = service.latest(item).unwrap();
    seed_room(&w, item);
    assert!(matches!(service.latest(item), Err(Error::Unpublished)));
    fixture
        .execute(
            "INSERT INTO sharing_publications
         SELECT tenant_id,workspace_id,item_id,head_id,1,0,$1 FROM drive_items WHERE item_id=$2",
            &[&original.seal.digest.as_slice(), &item.0],
        )
        .unwrap();
    fixture
        .batch_execute(
            "UPDATE sharing_publications SET original_sha256=decode(repeat('00',32),'hex')",
        )
        .unwrap();
    assert!(matches!(service.latest(item), Err(Error::Unpublished)));
    fixture
        .execute(
            "UPDATE sharing_publications SET original_sha256=$1",
            &[&original.seal.digest.as_slice()],
        )
        .unwrap();
    let copy = service.latest(item).unwrap();
    assert_eq!(copy.seal.room.unwrap().lsn, 0);
    assert_eq!(service.stop(original.seal), Err(Error::Changed));
    assert_eq!(maktab_crypto::sha256(&copy.bytes), copy.seal.digest);
    let mut stale = copy.seal;
    stale.digest[0] ^= 1;
    assert_eq!(service.stop(stale), Err(Error::Changed));
    fixture
        .execute(
            "UPDATE drive_items SET revision=revision+1 WHERE item_id=$1",
            &[&item.0],
        )
        .unwrap();
    assert_eq!(service.stop(copy.seal), Err(Error::Changed));
    assert_eq!(live(&w), 1);
    let current = service.latest(item).unwrap();
    // Fail the final lease update after all earlier revocations and Trash.
    fixture
        .batch_execute("ALTER TABLE collab_rooms ADD CONSTRAINT fail_fence CHECK (writer_fence=1)")
        .unwrap();
    assert_eq!(service.stop(current.seal), Err(Error::Unavailable));
    assert_eq!(live(&w), 1);
    for table in ["invites", "share_links", "link_sessions"] {
        let sql = format!("SELECT count(*) FROM {table} WHERE revoked_at IS NULL");
        assert_eq!(fixture.query_one(&sql, &[]).unwrap().get::<_, i64>(0), 1);
    }
    fixture
        .batch_execute("ALTER TABLE collab_rooms DROP CONSTRAINT fail_fence")
        .unwrap();
    service.stop(current.seal).unwrap();
    let fence = fixture.query_one(
        "SELECT writer_fence, lease_owner IS NULL AND lease_until IS NULL FROM collab_rooms WHERE doc_id=$1",
        &[&item.0],
    ).unwrap();
    assert_eq!(fence.get::<_, i64>(0), 2);
    assert!(fence.get::<_, bool>(1));
    assert_eq!(sessions.0.len(), 1);
    assert_eq!(sessions.0[0].doc_id.0, item.0);
    assert_eq!(live(&w), 0);
    assert!(fixture
        .query_one(
            "SELECT purge_after=trashed_at+interval '408 hours' FROM drive_items WHERE item_id=$1",
            &[&item.0]
        )
        .unwrap()
        .get::<_, bool>(0));
    w.app(|tx| {
        w.trash.restore(
            tx,
            RestoreItem {
                actor_id: w.owner.actor_id,
                op_id: w.op(),
                item_id: item,
                target_parent_id: None,
            },
        )
    })
    .unwrap();
    assert_eq!(live(&w), 1);
    for table in ["invites", "share_links", "link_sessions"] {
        assert_eq!(
            fixture
                .query_one(
                    &format!("SELECT count(*) FROM {table} WHERE revoked_at IS NOT NULL"),
                    &[]
                )
                .unwrap()
                .get::<_, i64>(0),
            1
        );
    }
    assert_eq!(
        fixture
            .query_one(
                "SELECT count(*) FROM acl_entries WHERE item_id=$1",
                &[&item.0]
            )
            .unwrap()
            .get::<_, i64>(0),
        0
    );
}

#[test]
fn nested_trash_counts_only_live_documents() {
    use maktab_server::drive::tree::{DriveTree, Trash};
    let Some(w) = SearchWorld::new("nested") else {
        return;
    };
    let parent = w.folder(w.root, "folder");
    let item = w
        .create_doc(
            parent,
            ItemKind::Nosos,
            "inside",
            vec![],
            None,
            false,
            false,
        )
        .0;
    w.db.connect_superuser()
        .batch_execute("UPDATE sharing_settings SET enabled=true")
        .unwrap();
    let trash = |item_id| {
        w.app(|tx| {
            w.tree.trash(
                tx,
                Trash {
                    actor_id: w.owner.actor_id,
                    op_id: w.op(),
                    item_id,
                },
            )
        })
        .unwrap()
    };
    assert_eq!(live(&w), 1);
    trash(parent);
    assert_eq!(live(&w), 0);
    w.app(|tx| {
        w.trash.restore(
            tx,
            RestoreItem {
                actor_id: w.owner.actor_id,
                op_id: w.op(),
                item_id: parent,
                target_parent_id: None,
            },
        )
    })
    .unwrap();
    assert_eq!(live(&w), 1);
    trash(item);
    trash(parent);
    assert_eq!(live(&w), 0);
}

fn seed_room(w: &SearchWorld, item: ItemId) {
    use maktab_protocol::{DocumentId, KeyId};
    use maktab_server::collab::{
        seal_collab_payload, CollabPayloadKind, RoomCipherKey, SEALED_MANIFEST_MARKER_JSON,
    };
    let sc = w.sc;
    let mut fixture = w.db.connect_superuser();
    let mut tx = fixture.transaction().unwrap();
    tx.query_one(
        "SELECT set_config('maktab.tenant_id',$1,true),set_config('maktab.workspace_id',$2,true),
                set_config('maktab.region',$3,true),set_config('maktab.actor_id',$4,true)",
        &[
            &sc.tenant_id.0.to_string(),
            &sc.workspace_id.0.to_string(),
            &sc.region.as_str(),
            &w.owner.actor_id.0.to_string(),
        ],
    )
    .unwrap();
    let source = w.fresh();
    let n=tx.execute(
        "INSERT INTO collab_sources (tenant_id,workspace_id,blob_id,native_kind,sha256,byte_len,storage_key,
                                    source_item_id,source_version_seq,source_upload_id,source_final_ref)
         SELECT tenant_id,workspace_id,$1,'docx',final_ref,128,'fixture',item_id,version,upload_id,final_ref
           FROM quarantine_uploads WHERE item_id=$2 AND state='published'",
        &[&source,&item.0],
    ).unwrap();
    assert_eq!(n, 1);
    let key = RoomCipherKey::new(sc.region, KeyId(w.fresh()), [5; 32]);
    let sealed = seal_collab_payload(
        &key,
        &maktab_crypto::OsRandom,
        sc.tenant_id,
        sc.workspace_id,
        DocumentId(item.0),
        1,
        1,
        CollabPayloadKind::GenesisManifest,
        b"{}",
    )
    .unwrap();
    tx.execute(
        "INSERT INTO collab_manifests (tenant_id,workspace_id,doc_id,manifest_digest,source_blob_id,
                                       manifest_ver,baseline_digest,manifest_json,dek_id,encrypted_manifest)
         SELECT tenant_id,workspace_id,source_item_id,sha256,blob_id,1,sha256,($2::text)::jsonb,$3,$4
           FROM collab_sources WHERE blob_id=$1",
        &[&source,&SEALED_MANIFEST_MARKER_JSON,&key.dek_id.0,&sealed],
    ).unwrap();
    tx.execute(
        "INSERT INTO collab_rooms (tenant_id,workspace_id,doc_id,home_region,codec,schema_ver,manifest_digest,
                                   writer_fence,lease_owner,lease_until)
         SELECT tenant_id,workspace_id,doc_id,$2,'loro_v1',1,manifest_digest,1,gen_random_uuid(),now()+interval '1 hour'
           FROM collab_manifests WHERE source_blob_id=$1",
        &[&source,&sc.region.as_str()],
    ).unwrap();
    tx.commit().unwrap();
}

#[test]
fn unsaved_live_edit_aborts_stop() {
    let Some(w) = SearchWorld::new("ahead") else {
        return;
    };
    let item = doc(&w, "live");

    let mut fixture = w.db.connect_superuser();
    fixture
        .batch_execute("UPDATE sharing_settings SET enabled=true")
        .unwrap();
    let (mut client, login) = w.db.connect_app();
    let mut sessions = Sessions::default();
    let mut service = Sharing {
        client: &mut client,
        login: &login,
        scope: w.sc,
        actor: w.owner.actor_id,
        tree: &w.tree,
        blobs: &w.blobs,
        editors: &mut sessions,
    };
    let copy = service.latest(item).unwrap();
    // Simulate a legacy upload that claimed position 1 while sealing position 0.
    let forged = [
        b"shared-v1".as_slice(),
        &1i32.to_be_bytes(),
        &1i64.to_be_bytes(),
    ]
    .concat();
    fixture
        .execute(
            "UPDATE versions SET frontier=$1 WHERE item_id=$2",
            &[&forged, &item.0],
        )
        .unwrap();
    seed_room(&w, item);
    assert_eq!(service.stop(copy.seal), Err(Error::Unpublished));
    fixture
        .batch_execute("UPDATE collab_rooms SET head_lsn=head_lsn+1")
        .unwrap();
    assert_eq!(service.stop(copy.seal), Err(Error::Unpublished));
    assert!(matches!(service.latest(item), Err(Error::Unpublished)));
    assert!(!fixture.query_one("SELECT has_table_privilege('maktab_drive_app','sharing_publications','INSERT') OR has_table_privilege('maktab_collab','sharing_publications','INSERT')",&[]).unwrap().get::<_,bool>(0));
    assert!(sessions.0.is_empty());
    assert_eq!(live(&w), 1);
}

#[test]
fn upgrade_counts_existing_documents_across_workspaces_without_bypass() {
    let Some(db) = search_db::TestDb::before_sharing("upgrade") else {
        return;
    };
    let mut fixture = db.connect_superuser();
    // Seed the prior schema with ten live heads and two uncommitted items.
    fixture.batch_execute("
    DO $$
    DECLARE t uuid := gen_random_uuid(); w uuid; root uuid; actor uuid:=gen_random_uuid();
        item uuid; v uuid; blob bytea;
    BEGIN
        INSERT INTO organizations(tenant_id) VALUES(t);
        FOR n IN 1..2 LOOP
            w:=gen_random_uuid(); root:=gen_random_uuid();
            INSERT INTO workspaces(tenant_id,workspace_id,home_region,quota_bytes)
                VALUES(t,w,'me-ksa',1000000);
            INSERT INTO drive_items(tenant_id,workspace_id,item_id,parent_id,kind,name,owner_id,encryption_mode)
                VALUES(t,w,root,NULL,'folder','root',actor,'standard');
            INSERT INTO item_ancestors VALUES(t,w,root,root,0);
            FOR j IN 1..6 LOOP
                item:=gen_random_uuid(); v:=gen_random_uuid();
                blob:=decode(repeat(md5(item::text),2),'hex');
                INSERT INTO drive_items(tenant_id,workspace_id,item_id,parent_id,kind,name,owner_id,encryption_mode)
                    VALUES(t,w,item,root,'nosos','doc'||j,actor,'vault');
                INSERT INTO item_ancestors VALUES(t,w,item,item,0),(t,w,root,item,1);
                INSERT INTO blobs(tenant_id,workspace_id,blob_id,object_id,purpose,object_version,
                    storage_mac,size_bytes,state,item_id,encryption_mode,purpose_code,schema_ver,sealed_digest)
                    VALUES(t,w,blob,gen_random_uuid(),'original',1,blob,10,'ready',item,'vault',1,1,blob);
                INSERT INTO versions(tenant_id,workspace_id,item_id,version_id,seq,author_id,op_id,
                    frontier,kind,original,snapshot,manifest,projection)
                    VALUES(t,w,item,v,1,actor,gen_random_uuid(),'','import',blob,blob,blob,blob);
                IF j<=5 THEN UPDATE drive_items SET head_id=v WHERE item_id=item; END IF;
            END LOOP;
        END LOOP;
    END $$;").unwrap();
    let role = format!("upgrade_{}", search_db::intake::fresh_uuid().simple());
    fixture
        .batch_execute(&format!(
            "CREATE ROLE {role} NOLOGIN NOINHERIT NOSUPERUSER NOBYPASSRLS CREATEROLE;
        GRANT {role} TO CURRENT_USER WITH SET TRUE;
        GRANT CREATE,USAGE ON SCHEMA public TO {role} WITH GRANT OPTION;
        GRANT maktab_collab_definer TO {role} WITH ADMIN TRUE, INHERIT FALSE, SET FALSE;
        GRANT SELECT ON workspaces TO {role};
        GRANT EXECUTE ON FUNCTION drive_scope(uuid,uuid) TO {role};
        ALTER TABLE drive_items OWNER TO {role};
        ALTER TABLE item_ancestors OWNER TO {role};
        ALTER TABLE blobs OWNER TO {role};
        ALTER TABLE versions OWNER TO {role};
        SET ROLE {role};"
        ))
        .unwrap();
    assert!(fixture
        .query_one(
            "SELECT row_security_active('drive_items') AND NOT EXISTS(SELECT 1 FROM drive_items)",
            &[]
        )
        .unwrap()
        .get::<_, bool>(0));
    let migration = maktab_server::MIGRATIONS
        .iter()
        .find(|m| m.id == "0804_sharing_limits")
        .unwrap();
    fixture.batch_execute(migration.sql).unwrap();
    assert!(!fixture
        .query_one(
            "SELECT EXISTS(SELECT 1 FROM drive_items) OR EXISTS(SELECT 1 FROM item_ancestors)",
            &[]
        )
        .unwrap()
        .get::<_, bool>(0));
    fixture
        .batch_execute("RESET ROLE; UPDATE sharing_settings SET enabled=true")
        .unwrap();
    let count = |c: &mut postgres::Client| {
        c.query_one("SELECT live FROM sharing_counts", &[])
            .unwrap()
            .get::<_, i64>(0)
    };
    assert_eq!(count(&mut fixture), 10);
    let row = fixture
        .query_one("SELECT tenant_id,workspace_id FROM workspaces LIMIT 1", &[])
        .unwrap();
    let sc = maktab_protocol::drive::DriveScope {
        tenant_id: maktab_protocol::TenantId(row.get(0)),
        workspace_id: maktab_protocol::WorkspaceId(row.get(1)),
        region: maktab_protocol::HomeRegion::MeKsa,
    };
    let (mut app, _) = db.connect_app();
    let mut tx = search_db::intake::request_tx(&mut app, sc, None);
    let err = tx
        .execute(
            "UPDATE drive_items i SET head_id=v.version_id FROM versions v
        WHERE i.item_id=v.item_id AND i.head_id IS NULL",
            &[],
        )
        .unwrap_err();
    assert_eq!(err.code().unwrap().code(), "MS001");
    tx.rollback().unwrap();
    let mut tx = search_db::intake::request_tx(&mut app, sc, None);
    assert_eq!(
        tx.execute(
            "UPDATE drive_items SET trashed_at=now() WHERE name IN ('doc1','doc2')",
            &[]
        )
        .unwrap(),
        2
    );
    tx.commit().unwrap();
    assert_eq!(count(&mut fixture), 8);
    // The database owner granted the schema privileges as pg_database_owner. While it also
    // inherits {role}, which holds their grant options, PostgreSQL revokes as {role} instead
    // and leaves them in place. A superuser always revokes as the schema's owner.
    fixture
        .batch_execute(&format!(
            "REASSIGN OWNED BY {role} TO CURRENT_USER; DROP OWNED BY {role};
             GRANT {role} TO CURRENT_USER WITH INHERIT FALSE;
             REVOKE ALL ON SCHEMA public FROM {role};"
        ))
        .unwrap();
    let left: Vec<String> = fixture
        .query(
            "SELECT a.grantee::regrole::text || ' ' || a.privilege_type
               FROM pg_namespace n, aclexplode(n.nspacl) a
              WHERE n.nspname='public' AND a.privilege_type='CREATE'
                AND a.grantee <> n.nspowner",
            &[],
        )
        .unwrap()
        .iter()
        .map(|row| row.get(0))
        .collect();
    assert!(
        left.is_empty(),
        "the upgrade left CREATE on public: {left:?}"
    );
    fixture.batch_execute(&format!("DROP ROLE {role}")).unwrap();
}
