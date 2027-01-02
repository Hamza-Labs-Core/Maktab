//! PostgreSQL 18 non-superuser owner, migration idempotency, and `SECURITY DEFINER`
//! cross-tenant / cross-workspace / cross-account isolation security tests.
//!
//! Proves:
//! 1. Applying every migration in `MIGRATIONS` order as a non-superuser owner (with
//!    `CREATEROLE CREATEDB BYPASSRLS`) succeeds, and re-applying them is a safe no-op
//!    that verifies checksums without re-opening grants or recreating dropped overloads.
//! 2. `public.schema_migrations` has forced RLS and is inaccessible to runtime logins.
//! 3. The server's role-posture checks refuse the owner login (`BYPASSRLS` / `CREATEROLE` /
//!    database owner) so the server can never run as the migration owner.
//! 4. Every `SECURITY DEFINER` function in `public` pins `search_path=pg_catalog, public, pg_temp`,
//!    and ONLY `search_chunks_match` and `search_chunks_suggest` are owned by a `BYPASSRLS` /
//!    `SUPERUSER` role (required for GIN index plans on non-`LEAKPROOF` `@@`/`<<%` operators).
//! 5. Through those owner-owned `BYPASSRLS` `SECURITY DEFINER` functions (`search_chunks_match`,
//!    `search_chunks_suggest`) AND directly on tables AND through `NOBYPASSRLS` `SECURITY DEFINER`
//!    helpers, one account, workspace, or tenant can NEVER read or modify another's data.
//! 6. Transaction-local `SET LOCAL ROLE` + `set_config(..., true)` leaves zero session state
//!    after transaction end (safe under PgBouncer transaction pooling).
//! 7. `0906` through `0914` install over existing accounts as that owner: they change
//!    no identity or membership, bind nobody and grant no runtime role table access.
//!
//! When `MAKTAB_REQUIRE_POSTGRES=1` (CI) a missing `DATABASE_URL` fails; elsewhere skipped.

#![cfg(not(target_arch = "wasm32"))]

#[path = "support/search_db.rs"]
mod search_db;

use maktab_crypto::{OsRandom, SecureRandom};
use maktab_protocol::drive::{ItemId, ItemKind};
use maktab_protocol::search::SearchRequest;
use maktab_protocol::sharing::ShareRole;
use maktab_protocol::HomeRegion;
use maktab_server::db::{
    RolePosture, APP_SERVICE_ROLE, BEGIN_APP_TRANSACTION_SQL, DRIVE_APP_SERVICE_ROLE,
    PIN_DRIVE_SEARCH_PATH_SQL, RUNTIME_ROLE_POSTURE_SQL, SET_DRIVE_APP_ROLE_SQL,
};
use maktab_server::drive::acl::{AclSubject, IdentityFence, MemberRow, Standing};
use maktab_server::drive::pg::{apply_all_migrations, verify_runtime_login_role, PgDriveTx};
use maktab_server::drive::tree::{BootstrapWorkspace, CreateItem};
use maktab_server::drive::DriveDbRole;
use maktab_server::MIGRATIONS;
use postgres::{Client, NoTls};
use search_db::{actor, scope, SearchWorld};
use std::collections::BTreeSet;
use uuid::Uuid;

fn role_posture(client: &mut Client, service_role: &str) -> RolePosture {
    let row = client
        .query_one(RUNTIME_ROLE_POSTURE_SQL, &[&service_role])
        .expect("query runtime role posture");
    RolePosture {
        login_privileged: row.get(0),
        login_inherits: row.get(1),
        member_of: row.get(2),
        disallowed_grants: row.get(3),
        direct_grants: row.get(4),
        login_owns: row.get(5),
        service_privileged: row.get(6),
        service_memberships: row.get(7),
        service_owns: row.get(8),
    }
}

#[test]
fn migrations_are_rerun_safe_owner_is_rejected_and_secdef_catalog_is_pinned() {
    let Some(world) = SearchWorld::new("pg18_sec_catalog") else {
        return;
    };
    let mut owner = world.db.connect_superuser();

    // 1. Re-running `apply_all_migrations` on an already-migrated database succeeds cleanly.
    apply_all_migrations(&mut owner).expect("rerunning apply_all_migrations must be safe");
    let recorded: i64 = owner
        .query_one("SELECT count(*) FROM public.schema_migrations", &[])
        .expect("count schema_migrations")
        .get(0);
    assert_eq!(recorded as usize, MIGRATIONS.len());

    // 2. Dropped pre-ledger overloads (0402/0609) did NOT return on rerun, and revoked grants
    //    (0609 web_sessions UPDATE, 0610 auth_restore_fence EXECUTE) stayed revoked.
    let old_overloads: i64 = owner
        .query_one(
            "SELECT count(*) FROM pg_catalog.pg_proc p \
               JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace \
              WHERE n.nspname = 'public' \
                AND p.oid::regprocedure::text IN ( \
                    'auth_rotate_refresh(bytea,bytea,bytea)', \
                    'auth_revoke_device(uuid,uuid)', \
                    'auth_revoke_sessions_for_sid(text,bytea)', \
                    'auth_revoke_families_for_sid(bytea)', \
                    'auth_restore_lift(timestamp with time zone,uuid[])' \
                )",
            &[],
        )
        .expect("check dropped overloads")
        .get(0);
    assert_eq!(
        old_overloads, 0,
        "dropped overloads must not reappear on migration rerun"
    );

    let app_can_revoke_session_directly: bool = owner
        .query_one(
            "SELECT pg_catalog.has_column_privilege('maktab_app', 'public.web_sessions', 'revoked_at', 'UPDATE')",
            &[],
        )
        .expect("check web_sessions column priv")
        .get(0);
    assert!(
        !app_can_revoke_session_directly,
        "maktab_app must not regain direct UPDATE on web_sessions.revoked_at after rerun"
    );

    let app_can_fence: bool = owner
        .query_one(
            "SELECT pg_catalog.has_function_privilege('maktab_app', 'public.auth_restore_fence()', 'EXECUTE')",
            &[],
        )
        .expect("check auth_restore_fence priv")
        .get(0);
    assert!(
        !app_can_fence,
        "maktab_app must not regain EXECUTE on auth_restore_fence() after rerun"
    );

    // 3. `schema_migrations` has FORCE RLS and is completely closed to runtime roles.
    let (rls, force_rls): (bool, bool) = {
        let row = owner
            .query_one(
                "SELECT relrowsecurity, relforcerowsecurity \
                   FROM pg_catalog.pg_class \
                  WHERE oid = 'public.schema_migrations'::pg_catalog.regclass",
                &[],
            )
            .expect("schema_migrations rls");
        (row.get(0), row.get(1))
    };
    assert!(rls && force_rls, "schema_migrations must have FORCE RLS");
    let (mut app, _) = world.db.connect_app();
    let mut tx = app.transaction().expect("begin");
    tx.batch_execute(SET_DRIVE_APP_ROLE_SQL).expect("set role");
    tx.execute(PIN_DRIVE_SEARCH_PATH_SQL, &[]).expect("pin");
    assert!(
        tx.query("SELECT * FROM public.schema_migrations", &[])
            .is_err(),
        "runtime role must not read public.schema_migrations"
    );
    drop(tx);

    // 4. Server posture checks MUST refuse the owner login (never run the server as owner).
    assert!(
        role_posture(&mut owner, APP_SERVICE_ROLE)
            .verify(APP_SERVICE_ROLE)
            .is_err(),
        "RolePosture::verify must reject the migration owner for maktab_app"
    );
    assert!(
        role_posture(&mut owner, DRIVE_APP_SERVICE_ROLE)
            .verify(DRIVE_APP_SERVICE_ROLE)
            .is_err(),
        "RolePosture::verify must reject the migration owner for maktab_drive_app"
    );
    assert!(
        verify_runtime_login_role(&mut owner, DriveDbRole::App).is_err(),
        "verify_runtime_login_role must reject the migration owner"
    );

    // 5. Audit EVERY `SECURITY DEFINER` function in `public`:
    //    - Every single one MUST pin `search_path=pg_catalog, public, pg_temp`.
    //    - ONLY `search_chunks_match` and `search_chunks_suggest` may be owned by a
    //      `BYPASSRLS` or `SUPERUSER` role; every other SECURITY DEFINER function must be
    //      owned by a dedicated `NOLOGIN NOSUPERUSER NOBYPASSRLS` definer role.
    let rows = owner
        .query(
            "SELECT p.oid::regprocedure::text, \
                    r.rolname::text, \
                    r.rolsuper, \
                    r.rolbypassrls, \
                    r.rolcanlogin, \
                    coalesce(p.proconfig, '{}'::text[]) @> ARRAY['search_path=pg_catalog, public, pg_temp'] \
               FROM pg_catalog.pg_proc p \
               JOIN pg_catalog.pg_roles r ON r.oid = p.proowner \
               JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace \
              WHERE n.nspname = 'public' AND p.prosecdef \
              ORDER BY 1",
            &[],
        )
        .expect("query SECURITY DEFINER catalog");
    assert!(!rows.is_empty(), "expected SECURITY DEFINER functions");

    let mut owner_owned = BTreeSet::new();
    for row in rows {
        let sig: String = row.get(0);
        let fn_owner: String = row.get(1);
        let is_super: bool = row.get(2);
        let is_bypass: bool = row.get(3);
        let can_login: bool = row.get(4);
        let pinned_path: bool = row.get(5);
        assert!(
            pinned_path,
            "SECURITY DEFINER function {sig} (owner {fn_owner}) must pin search_path = pg_catalog, public, pg_temp"
        );
        if is_super || is_bypass {
            owner_owned.insert(sig);
        } else {
            assert!(
                !can_login,
                "definer role {fn_owner} for {sig} must be NOLOGIN"
            );
        }
    }

    let expected_owner_owned: BTreeSet<String> = [
        String::from("search_chunks_match(uuid[],text,text,integer,boolean,text,text)"),
        String::from("search_chunks_suggest(uuid[],text,integer)"),
    ]
    .into_iter()
    .collect();
    assert_eq!(
        owner_owned, expected_owner_owned,
        "unexpected BYPASSRLS/SUPERUSER-owned SECURITY DEFINER functions"
    );

    // 6. Verify FORCE RLS is enabled on every tenant/workspace table in `public`.
    let unforced: Vec<String> = owner
        .query(
            "SELECT c.relname::text \
               FROM pg_catalog.pg_class c \
               JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
              WHERE n.nspname = 'public' AND c.relkind = 'r' \
                AND c.relname <> 'drive_grant_epochs' \
                AND c.relname <> 'drive_blob_nonces' \
                AND (NOT c.relrowsecurity OR NOT c.relforcerowsecurity) \
              ORDER BY 1",
            &[],
        )
        .expect("query FORCE RLS tables")
        .into_iter()
        .map(|r| r.get(0))
        .collect();
    assert!(
        unforced.is_empty(),
        "tables missing ENABLE + FORCE ROW LEVEL SECURITY: {unforced:?}"
    );
}

#[test]
fn bypassrls_owner_secdef_functions_and_direct_queries_enforce_strict_isolation() {
    let Some(world) = SearchWorld::new("pg18_sec_isol") else {
        return;
    };

    // Workspace 1 (Tenant 1, me-ksa): Alice (owner) has a private secret document;
    // Bob (member, no grant on Alice's doc) has his own document.
    let alice = world.owner;
    let bob = world.add_member(0x000B_0B01);
    let (alice_doc, _, _) = world.create_doc(
        world.root,
        ItemKind::Nosos,
        "تقرير سري أليس alpha_secret_token",
        vec![SearchWorld::simple_block(
            ItemKind::Nosos,
            "الميزانية السرية أليس alpha_secret_token_991",
        )],
        None,
        false,
        true,
    );
    let (bob_doc, _, _) = world.create_doc(
        world.root,
        ItemKind::Nosos,
        "ملاحظات بوب bob_public_note",
        vec![SearchWorld::simple_block(
            ItemKind::Nosos,
            "محتوى بوب bob_public_note_222",
        )],
        None,
        false,
        true,
    );
    world.grant(
        bob_doc,
        AclSubject::User(bob.actor_id),
        ShareRole::Editor,
        false,
    );

    // Sibling workspace 2 in Tenant 1 (me-ksa), and foreign workspace in Tenant 2 (me-ksa).
    let ws2_scope = scope(
        world.sc.tenant_id.0.as_u128(),
        0x0000_0302,
        HomeRegion::MeKsa,
    );
    let t2_scope = scope(0x6300_0002, 0x0000_0301, HomeRegion::MeKsa);
    let carol = actor(0xCA201);
    let dave = actor(0xDA7E1);
    let ws2_root = ItemId(world.fresh());
    let t2_root = ItemId(world.fresh());

    for (sc, root_id, owner_actor) in [(ws2_scope, ws2_root, carol), (t2_scope, t2_root, dave)] {
        let (mut admin_client, admin_verified) = world.db.connect_admin();
        let mut tx = PgDriveTx::begin(&mut admin_client, &admin_verified, sc, false)
            .expect("begin admin bootstrap");
        world
            .tree
            .bootstrap_workspace(
                &mut tx.scoped(),
                BootstrapWorkspace {
                    root_id,
                    owner_id: owner_actor.actor_id,
                    root_name: String::from("root"),
                    quota_bytes: 16 * 1024 * 1024,
                    vault: false,
                },
            )
            .expect("bootstrap secondary workspace");
        IdentityFence::put_member(
            &mut tx.scoped(),
            &world.authority,
            owner_actor.actor_id,
            MemberRow {
                standing: Standing::Member,
                active: true,
                expires_at: None,
            },
        )
        .expect("register owner");
        tx.commit().expect("commit secondary workspace");
    }

    // Create a file & search chunk in ws2_scope and t2_scope via owner fixture so we have
    // real rows in sibling workspace and foreign tenant to attack through `search_chunks_match`
    // and `search_chunks_suggest`.
    let ws2_doc = ItemId(world.fresh());
    let t2_doc = ItemId(world.fresh());
    let ws2_ver = Uuid::from_u128(0xAA02_0001);
    let t2_ver = Uuid::from_u128(0xAA03_0001);
    {
        let (mut app_client, app_verified) = world.db.connect_app();
        for (sc, root_id, doc_id, owner_actor) in [
            (ws2_scope, ws2_root, ws2_doc, carol),
            (t2_scope, t2_root, t2_doc, dave),
        ] {
            let mut tx = PgDriveTx::begin(&mut app_client, &app_verified, sc, true)
                .expect("begin secondary app tx");
            world
                .tree
                .create_item(
                    &mut tx.scoped(),
                    CreateItem {
                        actor_id: owner_actor.actor_id,
                        op_id: world.op(),
                        item_id: doc_id,
                        parent_id: root_id,
                        kind: ItemKind::Nosos,
                        name: String::from("foreign_secret_doc"),
                        vault: false,
                    },
                )
                .expect("create secondary item");
            tx.commit().expect("commit secondary item");
        }
    }

    // Seed version + search_chunks rows in ws2 and t2 (owner fixture).
    {
        let mut owner = world.db.connect_superuser();
        for (sc, doc_id, ver_id, owner_actor, token) in [
            (ws2_scope, ws2_doc, ws2_ver, carol, "sibling_ws2_secret_777"),
            (t2_scope, t2_doc, t2_ver, dave, "foreign_t2_secret_888"),
        ] {
            let blob = [0x42u8; 32];
            let salt = [0x43u8; 32];
            let mac = [0x44u8; 32];
            let dig = [0x45u8; 32];
            let dek = world.fresh();
            let obj = world.fresh();
            let op = world.fresh();
            let mut tx = owner.transaction().expect("seed tx");
            tx.batch_execute(
                "ALTER TABLE versions DISABLE TRIGGER versions_quarantine_gate; \
                 ALTER TABLE blobs DISABLE TRIGGER blobs_guarded;",
            )
            .expect("disable user triggers for seed");
            tx.execute(
                "INSERT INTO workspace_keys (tenant_id, workspace_id, dek_id, generation, kek_ref, kek_version, wrapped_dek) \
                 VALUES ($1, $2, $3, 1, 'kms://me-ksa/cranl-ksa/test', 1, $4)",
                &[&sc.tenant_id.0, &sc.workspace_id.0, &dek, &vec![0xabu8; 60]],
            )
            .expect("seed key");
            tx.execute(
                "INSERT INTO write_reservations (tenant_id, workspace_id, item_id, object_id, version, purpose, dek_id, salt, chunk_count, total_len) \
                 VALUES ($1, $2, $3, $4, 1, 1, $5, $6, 1, 10)",
                &[
                    &sc.tenant_id.0,
                    &sc.workspace_id.0,
                    &doc_id.0,
                    &obj,
                    &dek,
                    &salt.as_slice(),
                ],
            )
            .expect("seed res");
            tx.execute(
                "INSERT INTO blobs (tenant_id, workspace_id, blob_id, object_id, dek_id, key_version, salt, \
                                    purpose, object_version, storage_mac, size_bytes, state, item_id, \
                                    encryption_mode, purpose_code, schema_ver, sealed_digest) \
                 VALUES ($1, $2, $3, $4, $5, 1, $6, 'original', 1, $7, 10, 'ready', $8, 'standard', 1, 1, $9)",
                &[
                    &sc.tenant_id.0,
                    &sc.workspace_id.0,
                    &blob.as_slice(),
                    &obj,
                    &dek,
                    &salt.as_slice(),
                    &mac.as_slice(),
                    &doc_id.0,
                    &dig.as_slice(),
                ],
            )
            .expect("seed blob");
            tx.execute(
                "INSERT INTO versions (tenant_id, workspace_id, item_id, version_id, seq, author_id, op_id, \
                                       frontier, kind, original, snapshot, manifest, projection) \
                 VALUES ($1, $2, $3, $4, 1, $5, $6, '\\x00', 'import', $7, $7, $7, $7)",
                &[
                    &sc.tenant_id.0,
                    &sc.workspace_id.0,
                    &doc_id.0,
                    &ver_id,
                    &owner_actor.actor_id.0,
                    &op,
                    &blob.as_slice(),
                ],
            )
            .expect("seed version");
            tx.execute(
                "INSERT INTO search_chunks (tenant_id, workspace_id, item_id, version_id, part, field, \
                                            locator, original_text, ar_light, folded, normalizer_rev, source_revision) \
                 VALUES ($1, $2, $3, $4, 0, 'title', '{}'::jsonb, $5, $5, $5, 1, 1)",
                &[&sc.tenant_id.0, &sc.workspace_id.0, &doc_id.0, &ver_id, &token],
            )
            .expect("seed search chunk");
            tx.batch_execute(
                "ALTER TABLE versions ENABLE TRIGGER versions_quarantine_gate; \
                 ALTER TABLE blobs ENABLE TRIGGER blobs_guarded;",
            )
            .expect("re-enable user triggers");
            tx.commit().expect("commit seed");
        }
    }

    let (mut app, _) = world.db.connect_app();
    let all_items = vec![alice_doc.0, bob_doc.0, ws2_doc.0, t2_doc.0];

    // Helper: invoke BOTH owner-owned BYPASSRLS SECURITY DEFINER functions directly as maktab_drive_app.
    let probe_secdef = |client: &mut Client,
                        tenant: Option<Uuid>,
                        ws: Option<Uuid>,
                        region: Option<&str>,
                        items: &[Uuid],
                        token: &str|
     -> (usize, usize) {
        let mut tx = client.transaction().expect("begin probe tx");
        tx.batch_execute(SET_DRIVE_APP_ROLE_SQL).expect("set role");
        tx.execute(PIN_DRIVE_SEARCH_PATH_SQL, &[]).expect("pin");
        let t_s = tenant.map(|u| u.to_string()).unwrap_or_default();
        let w_s = ws.map(|u| u.to_string()).unwrap_or_default();
        let r_s = region.unwrap_or_default();
        tx.query_one(
            "SELECT pg_catalog.set_config('maktab.tenant_id', $1, true), \
                    pg_catalog.set_config('maktab.workspace_id', $2, true), \
                    pg_catalog.set_config('maktab.region', $3, true)",
            &[&t_s, &w_s, &r_s],
        )
        .expect("bind");
        let matched = tx
            .query(
                "SELECT item_id FROM public.search_chunks_match($1, $2, $2, 1, true, NULL, NULL)",
                &[&items, &token],
            )
            .expect("search_chunks_match")
            .len();
        let suggested = tx
            .query(
                "SELECT item_id FROM public.search_chunks_suggest($1, $2, 1)",
                &[&items, &token],
            )
            .expect("search_chunks_suggest")
            .len();
        tx.commit().expect("commit");
        (matched, suggested)
    };

    // A. Unscoped call returns 0 rows even when passing EVERY item_id across all tenants/workspaces.
    assert_eq!(
        probe_secdef(&mut app, None, None, None, &all_items, "alpha_secret_token"),
        (0, 0),
        "unscoped call to owner-owned SECURITY DEFINER search helpers must return 0 rows"
    );

    // B. Wrong region returns 0 rows.
    assert_eq!(
        probe_secdef(
            &mut app,
            Some(world.sc.tenant_id.0),
            Some(world.sc.workspace_id.0),
            Some("eu"),
            &all_items,
            "alpha_secret_token"
        ),
        (0, 0),
        "wrong region must return 0 rows"
    );

    // C. Bound to Tenant 1 Workspace 1: CANNOT read sibling workspace 2's or Tenant 2's chunks
    //    even when passing ws2_doc and t2_doc explicitly in p_items!
    assert_eq!(
        probe_secdef(
            &mut app,
            Some(world.sc.tenant_id.0),
            Some(world.sc.workspace_id.0),
            Some("me-ksa"),
            &[ws2_doc.0, t2_doc.0],
            "sibling_ws2_secret_777"
        ),
        (0, 0),
        "workspace 1 must not read sibling workspace 2 chunks via owner-owned SECURITY DEFINER"
    );
    assert_eq!(
        probe_secdef(
            &mut app,
            Some(world.sc.tenant_id.0),
            Some(world.sc.workspace_id.0),
            Some("me-ksa"),
            &[ws2_doc.0, t2_doc.0],
            "foreign_t2_secret_888"
        ),
        (0, 0),
        "tenant 1 must not read tenant 2 chunks via owner-owned SECURITY DEFINER"
    );

    // D. Bound to Tenant 2 Workspace 1: CANNOT read Tenant 1's chunks, CAN read its own.
    assert_eq!(
        probe_secdef(
            &mut app,
            Some(t2_scope.tenant_id.0),
            Some(t2_scope.workspace_id.0),
            Some("me-ksa"),
            &[alice_doc.0, bob_doc.0, ws2_doc.0],
            "alpha_secret_token"
        ),
        (0, 0),
        "tenant 2 must not read tenant 1 chunks"
    );
    assert_eq!(
        probe_secdef(
            &mut app,
            Some(t2_scope.tenant_id.0),
            Some(t2_scope.workspace_id.0),
            Some("me-ksa"),
            &[t2_doc.0],
            "foreign_t2_secret_888"
        ),
        (1, 1),
        "tenant 2 can read its own chunk"
    );

    // E. Within the SAME workspace (Tenant 1 Workspace 1), Bob (another account) CANNOT read
    //    Alice's unshared secret document through SearchService (which computes permitted_items
    //    under FORCE RLS before calling search_chunks_match / search_chunks_suggest).
    let alice_hits = world
        .app(|tx| {
            world.search.search(
                tx,
                &alice,
                &SearchRequest {
                    q: String::from("alpha_secret_token"),
                    app: None,
                    folder: None,
                    limit: Some(10),
                    cursor: None,
                },
            )
        })
        .expect("alice search");
    assert_eq!(alice_hits.hits.len(), 1, "Alice must find her own document");

    let bob_hits = world
        .app(|tx| {
            world.search.search(
                tx,
                &bob,
                &SearchRequest {
                    q: String::from("alpha_secret_token"),
                    app: None,
                    folder: None,
                    limit: Some(10),
                    cursor: None,
                },
            )
        })
        .expect("bob search");
    assert!(
        bob_hits.hits.is_empty(),
        "Bob must not see Alice's unshared document in search results"
    );
    assert!(
        bob_hits.suggestion.is_none(),
        "Bob must not get suggestions from Alice's unshared document"
    );

    let bob_sugg = world
        .app(|tx| {
            world.search.search(
                tx,
                &bob,
                &SearchRequest {
                    q: String::from("alpha_secrt_tokn"),
                    app: None,
                    folder: None,
                    limit: Some(10),
                    cursor: None,
                },
            )
        })
        .expect("bob typo search");
    assert!(
        bob_sugg.hits.is_empty() && bob_sugg.suggestion.is_none(),
        "Bob must not see Alice's unshared document in fuzzy hits or suggestions"
    );

    // F. Direct table reads & writes across tenant/workspace boundaries fail closed under FORCE RLS.
    {
        let mut tx = app.transaction().expect("begin cross-write tx");
        tx.batch_execute(SET_DRIVE_APP_ROLE_SQL).expect("set role");
        tx.execute(PIN_DRIVE_SEARCH_PATH_SQL, &[]).expect("pin");
        tx.query_one(
            "SELECT pg_catalog.set_config('maktab.tenant_id', $1, true), \
                    pg_catalog.set_config('maktab.workspace_id', $2, true), \
                    pg_catalog.set_config('maktab.region', 'me-ksa', true)",
            &[
                &world.sc.tenant_id.0.to_string(),
                &world.sc.workspace_id.0.to_string(),
            ],
        )
        .expect("bind t1/w1");

        // Direct SELECT sees 0 rows from ws2 and t2.
        let foreign_items: i64 = tx
            .query_one(
                "SELECT count(*) FROM public.drive_items WHERE item_id IN ($1, $2)",
                &[&ws2_doc.0, &t2_doc.0],
            )
            .expect("select foreign items")
            .get(0);
        assert_eq!(foreign_items, 0);

        let foreign_chunks: i64 = tx
            .query_one(
                "SELECT count(*) FROM public.search_chunks WHERE item_id IN ($1, $2)",
                &[&ws2_doc.0, &t2_doc.0],
            )
            .expect("select foreign chunks")
            .get(0);
        assert_eq!(foreign_chunks, 0);

        // Direct UPDATE against foreign workspace/tenant updates 0 rows.
        let updated = tx
            .execute(
                "UPDATE public.drive_items SET name = 'pwned' WHERE item_id IN ($1, $2)",
                &[&ws2_doc.0, &t2_doc.0],
            )
            .expect("update foreign items");
        assert_eq!(updated, 0);

        // Direct DELETE against foreign search_chunks deletes 0 rows.
        let deleted = tx
            .execute(
                "DELETE FROM public.search_chunks WHERE item_id IN ($1, $2)",
                &[&ws2_doc.0, &t2_doc.0],
            )
            .expect("delete foreign chunks");
        assert_eq!(deleted, 0);

        // Direct INSERT into foreign workspace/tenant fails WITH CHECK (42501).
        let mut sp = tx.savepoint("cross_insert").expect("savepoint");
        assert!(
            sp.execute(
                "INSERT INTO public.search_chunks \
                    (tenant_id, workspace_id, item_id, version_id, part, field, locator, \
                     original_text, ar_light, folded, normalizer_rev, source_revision) \
                 VALUES ($1, $2, $3, $4, 1, 'body', '{}'::jsonb, 'x', 'x', 'x', 1, 1)",
                &[
                    &t2_scope.tenant_id.0,
                    &t2_scope.workspace_id.0,
                    &t2_doc.0,
                    &t2_ver
                ],
            )
            .is_err(),
            "cross-tenant INSERT must fail RLS WITH CHECK"
        );
        sp.rollback().expect("rollback savepoint");
        tx.commit().expect("commit");
    }

    // G. Transaction-local pooling safety: after COMMIT above, the SAME pooled connection
    //    carries ZERO role elevation and ZERO leaked `maktab.*` settings.
    let (cur_user, leaked_tenant, leaked_ws, leaked_region): (String, String, String, String) = {
        let row = app
            .query_one(
                "SELECT current_user::text, \
                        coalesce(pg_catalog.current_setting('maktab.tenant_id', true), ''), \
                        coalesce(pg_catalog.current_setting('maktab.workspace_id', true), ''), \
                        coalesce(pg_catalog.current_setting('maktab.region', true), '')",
                &[],
            )
            .expect("check post-tx connection state");
        (row.get(0), row.get(1), row.get(2), row.get(3))
    };
    assert_eq!(cur_user, search_db::APP_LOGIN);
    assert!(
        leaked_tenant.is_empty(),
        "maktab.tenant_id leaked across tx"
    );
    assert!(leaked_ws.is_empty(), "maktab.workspace_id leaked across tx");
    assert!(leaked_region.is_empty(), "maktab.region leaked across tx");
    assert!(
        app.query("SELECT 1 FROM public.drive_items", &[]).is_err(),
        "bare pooled login must hold zero privileges between transactions"
    );

    // H. Cross-tenant isolation through identity SECURITY DEFINER functions (maktab_preauth).
    let mut owner = world.db.connect_superuser();
    let app_id_login = "maktab_test_pg18_sec_id_login";
    let pw: String = OsRandom
        .generate(16)
        .expect("pw")
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let db_name: String = owner
        .query_one("SELECT current_database()", &[])
        .unwrap()
        .get(0);
    owner
        .batch_execute(&format!(
            "DO $$ BEGIN \
                 CREATE ROLE {app_id_login} LOGIN NOINHERIT NOSUPERUSER NOBYPASSRLS; \
             EXCEPTION WHEN duplicate_object OR unique_violation THEN NULL; END $$; \
             ALTER ROLE {app_id_login} LOGIN NOINHERIT NOBYPASSRLS PASSWORD '{pw}'; \
             GRANT maktab_app TO {app_id_login} WITH INHERIT FALSE, SET TRUE; \
             GRANT CONNECT ON DATABASE {db_name} TO {app_id_login};"
        ))
        .expect("provision identity test login");

    let t_a = world.fresh();
    let t_b = world.fresh();
    let a_a = world.fresh();
    let a_b = world.fresh();
    let handle_b = [0x99u8; 32];
    let sid_b = [0x88u8; 32];
    let csrf_b = [0x77u8; 32];
    owner
        .execute(
            "INSERT INTO org_identity_bindings (tenant_id, org_handle, region, environment, identity_mode, enabled) \
             VALUES ($1, 'sec-a', 'me-ksa', 'qa', 'default_hamza_sso', true), \
                    ($2, 'sec-b', 'me-ksa', 'qa', 'default_hamza_sso', true)",
            &[&t_a, &t_b],
        )
        .expect("insert bindings");
    owner
        .execute(
            "INSERT INTO identities (id, iss, sub) \
             VALUES ($1, 'https://auth.qa.hamzalabs.dev', 'sec-a-sub'), \
                    ($2, 'https://auth.qa.hamzalabs.dev', 'sec-b-sub')",
            &[&a_a, &a_b],
        )
        .expect("insert identities");
    owner
        .execute(
            "INSERT INTO org_members (tenant_id, actor_id, role, status) \
             VALUES ($1, $2, 'member', 'active'), ($3, $4, 'member', 'active')",
            &[&t_a, &a_a, &t_b, &a_b],
        )
        .expect("insert members");
    owner
        .execute(
            "INSERT INTO web_sessions (handle_mac, session_id, tenant_id, actor_id, issuer, \
                 sid_mac, csrf_mac, assurance, auth_time, binding_ver, idle_until, absolute_until) \
             VALUES ($1, gen_random_uuid(), $2, $3, 'https://auth.qa.hamzalabs.dev', \
                 $4, $5, 2, now(), 1, now() + interval '1 hour', now() + interval '2 hours')",
            &[
                &handle_b.as_slice(),
                &t_b,
                &a_b,
                &sid_b.as_slice(),
                &csrf_b.as_slice(),
            ],
        )
        .expect("insert session b");

    let base = search_db::base_database_url().unwrap();
    let after_scheme = base
        .strip_prefix("postgres://")
        .or_else(|| base.strip_prefix("postgresql://"))
        .unwrap();
    let (_, host_and_db) = after_scheme.split_once('@').unwrap();
    let (host_port, _) = host_and_db.rsplit_once('/').unwrap();
    let id_url = format!("postgres://{app_id_login}:{pw}@{host_port}/{db_name}");
    let mut id_client = Client::connect(&id_url, NoTls).expect("connect id login");
    role_posture(&mut id_client, APP_SERVICE_ROLE)
        .verify(APP_SERVICE_ROLE)
        .expect("id login posture");

    // Bound to Tenant A: CANNOT revoke Tenant B's session, membership, or binding!
    {
        let mut tx = id_client.transaction().expect("begin id tx");
        tx.batch_execute(BEGIN_APP_TRANSACTION_SQL)
            .expect("app preamble");
        tx.query_one(
            "SELECT pg_catalog.set_config('maktab.tenant_id', $1, true)",
            &[&t_a.to_string()],
        )
        .expect("bind t_a");
        let entry = world.fresh();
        let revoked_sessions: i64 = tx
            .query_one(
                "SELECT count(*) FROM auth_revoke_session($1, $2)",
                &[&handle_b.as_slice(), &entry],
            )
            .expect("revoke session b from t_a")
            .get(0);
        assert_eq!(revoked_sessions, 0);
        let ended_member: bool = tx
            .query_one(
                "SELECT auth_end_membership($1, $2, 'removed', $3)",
                &[&t_b, &a_b, &world.fresh()],
            )
            .expect("end member b from t_a")
            .get(0);
        assert!(!ended_member);
        let lowered_binding: bool = tx
            .query_one(
                "SELECT auth_lower_binding($1, 9, false, $2)",
                &[&t_b, &world.fresh()],
            )
            .expect("lower binding b from t_a")
            .get(0);
        assert!(!lowered_binding);
        tx.commit().expect("commit");
    }

    // Confirm Tenant B's session, membership, and binding are completely untouched.
    let intact: bool = owner
        .query_one(
            "SELECT EXISTS (SELECT 1 FROM web_sessions WHERE handle_mac = $1 AND revoked_at IS NULL) \
                AND EXISTS (SELECT 1 FROM org_members WHERE tenant_id = $2 AND actor_id = $3 AND status = 'active') \
                AND EXISTS (SELECT 1 FROM org_identity_bindings WHERE tenant_id = $2 AND binding_ver = 1 AND enabled)",
            &[&handle_b.as_slice(), &t_b, &a_b],
        )
        .expect("verify tenant b intact")
        .get(0);
    assert!(intact, "Tenant B identity state must remain untouched");
}

#[test]
fn regional_auth_bindings_install_over_existing_accounts_without_changing_them() {
    let Some(db) = search_db::TestDb::create("pg18_sec_bindings") else {
        return;
    };
    let mut owner = db.connect_superuser();
    // Back to the schema before 0906, with one actor in two tenants.
    owner
        .batch_execute(
            "BEGIN; \
             GRANT maktab_preauth, maktab_collab_definer, maktab_storage_definer TO CURRENT_USER WITH INHERIT FALSE, SET TRUE; \
             SET LOCAL ROLE maktab_preauth; \
             DROP FUNCTION public.auth_signout_applied_ids(uuid[], text[]); \
             DROP FUNCTION public.auth_record_signout(uuid, text); \
             DROP FUNCTION public.auth_org_transition(uuid, uuid, uuid, text, boolean); \
             DROP FUNCTION public.auth_lock_org_history(uuid, text, text, text, text, uuid[], uuid[], uuid[], uuid[], uuid[], bigint, bigint); \
             DROP FUNCTION public.auth_matches_regional_member(uuid, uuid, text, text, text, text, text, text, bigint, bigint, uuid[]); \
             DROP FUNCTION public.auth_lock_regional_removal(uuid, text, text, uuid, text, text, text, uuid, text); \
             DROP FUNCTION public.auth_matches_binding_scope(uuid, text, text, text, text); \
             DROP FUNCTION public.auth_has_regional_bindings(); \
             DROP FUNCTION public.auth_replay_regional_binding(uuid, uuid, text, text, text, uuid, text); \
             RESET ROLE; \
             SET LOCAL ROLE maktab_collab_definer; \
             DROP FUNCTION public.auth_workspace_member(uuid, uuid, text, uuid); \
             DROP FUNCTION public.auth_drive_members(uuid, uuid, text); \
             RESET ROLE; \
             SET LOCAL ROLE maktab_storage_definer; \
             DROP FUNCTION public.auth_drive_receipts(uuid, uuid, text); \
             DROP FUNCTION public.auth_lock_drive_workspace(uuid, uuid, text); \
             RESET ROLE; \
             REVOKE maktab_preauth, maktab_collab_definer, maktab_storage_definer FROM CURRENT_USER GRANTED BY CURRENT_USER; \
             DROP POLICY identities_lock_only ON public.identities; \
             REVOKE UPDATE (created_at) ON public.identities FROM maktab_preauth; \
             ALTER TABLE public.drive_ledger_applied DROP COLUMN membership_after, DROP COLUMN membership_limit, DROP COLUMN membership_checksum; \
             DROP TABLE public.regional_auth_bindings; \
             DROP TABLE public.auth_signout_applied; \
             INSERT INTO public.auth_ledger_applied (entry_id) \
             VALUES ('00000000-0000-0000-0000-0000000913e1'); \
             ALTER TABLE public.identities DROP CONSTRAINT identities_id_iss_sub_key; \
             DELETE FROM public.schema_migrations WHERE id IN \
                 ('0906_regional_auth_bindings', '0907_regional_binding_restore', '0908_identity_restore_scope', \
                  '0909_regional_removal_lock', '0910_regional_membership', '0911_regional_org_revocation', \
                  '0912_workspace_member_tenure', '0913_signout_receipts', '0914_regional_drive_history'); COMMIT; \
             INSERT INTO public.org_identity_bindings \
                 (tenant_id, org_handle, region, environment, identity_mode, enabled) \
             VALUES ('00000000-0000-0000-0000-0000000906a1', 'one', 'eu', 'qa', \
                     'default_hamza_sso', true), \
                    ('00000000-0000-0000-0000-0000000906a2', 'two', 'eu', 'qa', \
                     'default_hamza_sso', true); \
             INSERT INTO public.identities (id, iss, sub) \
             VALUES ('00000000-0000-0000-0000-0000000906b1', \
                     'https://auth.qa.hamzalabs.dev', 'person@example.test'); \
             INSERT INTO public.org_members (tenant_id, actor_id, role, status) \
             VALUES ('00000000-0000-0000-0000-0000000906a1', \
                     '00000000-0000-0000-0000-0000000906b1', 'owner', 'active'), \
                    ('00000000-0000-0000-0000-0000000906a2', \
                     '00000000-0000-0000-0000-0000000906b1', 'guest', 'suspended');",
        )
        .expect("prepare the schema before 0906");
    let accounts = |client: &mut Client| -> (String, String) {
        let row = client
            .query_one(
                "SELECT (SELECT jsonb_agg(to_jsonb(i) ORDER BY i.id)::text \
                           FROM public.identities i), \
                        (SELECT jsonb_agg(to_jsonb(m) ORDER BY m.tenant_id)::text \
                           FROM public.org_members m)",
                &[],
            )
            .expect("read accounts");
        (row.get(0), row.get(1))
    };
    let before = accounts(&mut owner);

    // The second run finds it recorded and changes nothing.
    for _ in 0..2 {
        apply_all_migrations(&mut owner).expect("apply 0906 through 0914");
        assert_eq!(accounts(&mut owner), before);
        let row = owner
            .query_one(
                "SELECT (SELECT count(*) FROM public.regional_auth_bindings), \
                        (SELECT count(*) FROM public.schema_migrations), \
                        (SELECT count(*) FROM pg_catalog.pg_roles r \
                          WHERE starts_with(r.rolname::text, 'maktab_') AND NOT r.rolcanlogin \
                            AND r.rolname <> 'maktab_preauth' \
                            AND (has_any_column_privilege(r.oid, \
                                     'public.regional_auth_bindings', \
                                     'SELECT, INSERT, UPDATE, REFERENCES') \
                                 OR has_table_privilege(r.oid, \
                                     'public.regional_auth_bindings', \
                                     'DELETE, TRUNCATE, TRIGGER'))), \
                        (SELECT count(*) FROM pg_catalog.pg_proc p \
                          WHERE p.pronamespace = 'public'::regnamespace \
                            AND p.proname IN ('auth_lock_org_history','auth_org_transition') \
                            AND p.proowner = 'maktab_preauth'::regrole AND p.prosecdef \
                            AND NOT has_function_privilege('maktab_identity_restore', p.oid, 'EXECUTE') \
                            AND NOT has_function_privilege('maktab_app', p.oid, 'EXECUTE')), \
                        NOT EXISTS (SELECT FROM public.auth_signout_applied) \
                            AND (SELECT array_agg(entry_id::text) = \
                                        ARRAY['00000000-0000-0000-0000-0000000913e1'] \
                                   FROM public.auth_ledger_applied)",
                &[],
            )
            .expect("read the installed schema");
        assert_eq!(row.get::<_, i64>(0), 0, "nobody is bound");
        assert_eq!(row.get::<_, i64>(1) as usize, MIGRATIONS.len());
        assert_eq!(row.get::<_, i64>(2), 0, "a service role has a privilege");
        assert_eq!(
            row.get::<_, i64>(3),
            2,
            "both organization checks stay private"
        );
        assert!(
            row.get::<_, bool>(4),
            "an older receipt was moved, copied or dropped"
        );
    }
}
