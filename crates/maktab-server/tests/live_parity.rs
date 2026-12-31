//! Real TCP, RFC 6455 and restricted PostgreSQL logins. Only the test connector
//! uses NoTls, since CI's disposable postgres service has no certificate.
#![cfg(not(target_arch = "wasm32"))]

#[path = "../src/bin/maktab-server/live.rs"]
mod live;
#[path = "../src/bin/maktab-server/ws.rs"]
mod ws;

use maktab_collab::{
    engine::{EngineCapabilities, EngineConfig},
    open_engine,
};
use maktab_crypto::{
    base64url_encode, blob::WorkspaceBlobKeys, KeyPurpose, OsRandom, RegionalKeyring, SecretBytes,
    SecureRandom,
};
use maktab_protocol::{
    auth::{AuthEnvironment, ClientId},
    collab::{
        decode_frame, encode_frame, ActionSource, Codec, Digest, FrameBody, HelloPayload, Intent,
        LocalOrigin, OfferMetadata, PeerId,
    },
    drive::DriveScope,
    ActorId, DocumentId, DocumentRole, HomeRegion, KeyId, TenantId, WorkspaceId,
};
use maktab_server::{
    collab::RoomCipherKey,
    db::{APP_SERVICE_ROLE, COLLAB_SERVICE_ROLE, DRIVE_APP_SERVICE_ROLE},
    http::origin::RegionalSite,
};
use postgres::{Client, NoTls};
use serde_json::{json, Value};
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpStream},
    sync::Arc,
    time::{Duration, Instant},
};
use uuid::Uuid;

const HOST: &str = "eu.maktab.qa.hamzalabs.dev";
const OWNER: u8 = 11;
const EDITOR: u8 = 12;
const VIEWER: u8 = 13;
const COMMENTER: u8 = 14;

fn request(
    addr: SocketAddr,
    actor: u8,
    path: &str,
    body: Option<Value>,
    protocol: &str,
) -> (u16, BufReader<TcpStream>) {
    let socket = TcpStream::connect(addr).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let method = if body.is_some() { "POST" } else { "GET" };
    let data = body.map(|v| v.to_string()).unwrap_or_default();
    let headers = if protocol.is_empty() {
        "Connection: close".to_string()
    } else {
        format!("Upgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Protocol: {protocol}")
    };
    let token = base64url_encode(&[actor; 32]);
    let mut io = BufReader::new(socket);
    write!(io.get_mut(),"{method} {path} HTTP/1.1\r\nHost: {HOST}\r\nOrigin: https://{HOST}\r\nCookie: __Host-maktab_session={token}\r\n{headers}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{data}",data.len()).unwrap();
    let mut head = String::new();
    while !head.ends_with("\r\n\r\n") {
        assert_ne!(io.read_line(&mut head).unwrap(), 0);
    }
    let status = head.split_whitespace().nth(1).unwrap().parse().unwrap();
    if status == 101 {
        assert!(head.contains("s3pPLMBiTxaQ9kYGzzhZRbK+xOo="));
        assert!(head.contains(protocol));
    }
    (status, io)
}
#[track_caller]
fn http(addr: SocketAddr, actor: u8, path: &str, body: Option<Value>, status: u16) -> Vec<u8> {
    let (actual, io) = request(addr, actor, path, body, "");
    let mut bytes = Vec::new();
    io.take(1_048_577).read_to_end(&mut bytes).unwrap();
    assert!(bytes.len() <= 1_048_576);
    // Request paths can contain identifiers and responses can contain session data.
    assert_eq!(actual, status, "unexpected HTTP status");
    bytes
}
fn read(io: &mut BufReader<TcpStream>) -> Vec<u8> {
    let mut header = [0; 2];
    io.read_exact(&mut header).unwrap();
    assert_eq!(header[0], 0x82);
    assert!(header[1] < 128);
    let len = match header[1] {
        126 => {
            io.read_exact(&mut header).unwrap();
            u16::from_be_bytes(header) as usize
        }
        127 => {
            let mut n = [0; 8];
            io.read_exact(&mut n).unwrap();
            u64::from_be_bytes(n) as usize
        }
        n => n as usize,
    };
    assert!(len <= 1_048_576 + 36);
    let mut data = vec![0; len];
    io.read_exact(&mut data).unwrap();
    data
}
fn send(io: &mut BufReader<TcpStream>, id: DocumentId, seq: u32, body: FrameBody) {
    let epoch = if matches!(body, FrameBody::Hello(_)) {
        0
    } else {
        1
    };
    let bytes = encode_frame(id, epoch, seq, &body).unwrap();
    let mut out = vec![0x82];
    if bytes.len() < 126 {
        out.push(128 + bytes.len() as u8);
    } else {
        out.push(254);
        out.extend(u16::try_from(bytes.len()).unwrap().to_be_bytes());
    }
    let mask = OsRandom.generate(4).unwrap();
    out.extend(&mask);
    out.extend(bytes.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]));
    io.get_mut().write_all(&out).unwrap();
}

fn start(config: live::Config, db: live::Connections) -> (SocketAddr, tokio::runtime::Runtime) {
    // A restart must stop upgraded sockets and room workers as well as the listener.
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let addr = runtime.block_on(async {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let rooms = live::RoomRegistry::new(config, db);
        let router = axum::Router::new().fallback(move |req: axum::extract::Request| {
            let rooms = rooms.clone();
            async move { rooms.serve(req).await }
        });
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        addr
    });
    (addr, runtime)
}

fn drop_database(admin: &mut Client) {
    // The database owner cannot terminate the service logins. PostgreSQL may
    // still be processing disconnects after the room workers have returned.
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let idle: bool = admin
            .query_one(
                "SELECT NOT EXISTS (SELECT FROM pg_catalog.pg_stat_activity
                 WHERE datname = 'maktab_live_parity')",
                &[],
            )
            .unwrap()
            .get(0);
        if idle {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "live database sessions did not drain"
        );
        std::thread::sleep(Duration::from_millis(25));
    }
    admin
        .batch_execute("DROP DATABASE IF EXISTS maktab_live_parity")
        .unwrap();
}

// Responses come from TCP. Only the two generated UUID fields and the
// numeric receipt vary. Check the entire envelope against locally encoded JSON.
fn response_uuid(bytes: &[u8], prefix: &str) -> Uuid {
    std::str::from_utf8(bytes)
        .ok()
        .and_then(|text| text.split_once(prefix))
        .and_then(|(_, tail)| tail.split_once('"'))
        .filter(|(id, _)| id.len() == 36)
        .and_then(|(id, _)| Uuid::parse_str(id).ok())
        .expect("missing or invalid response UUID")
}

#[track_caller]
fn assert_response(bytes: &[u8], expected: Value) {
    // Compare the complete message without dumping either side on failure.
    assert!(
        bytes == expected.to_string().as_bytes(),
        "unexpected response body"
    );
}

fn ready(reader: &mut BufReader<TcpStream>, rev: u64) {
    let bytes = read(reader);
    let session = response_uuid(&bytes, r#""session":""#);
    let expected = json!({"kind":"ready","session":session,"rev":rev,"waiting":false});
    assert_response(&bytes, expected);
}

/// Nothing in these deliveries needs the place of a comment.
struct NoAnchors;
impl maktab_server::drive::comments::AnchorAdapter for NoAnchors {
    fn resolve(
        &self,
        _: DriveScope,
        _: &maktab_server::drive::DriveItemRow,
        _: &maktab_protocol::comments::Binding,
    ) -> Result<maktab_protocol::comments::AnchorState, maktab_server::drive::DriveError> {
        Err(maktab_protocol::drive::DriveErrorCode::Unavailable.into())
    }
}

/// Everybody whom the notification worker would write to now.
fn deliver(config: &live::Config, db: &live::Connections) -> Vec<ActorId> {
    use maktab_server::drive::{
        acl::{AclAuthority, ShareOrgPolicy},
        comments::Discussions,
        pg::{verify_runtime_login_role, PgDriveTx},
        DriveDbRole,
    };
    let acl = AclAuthority::new(
        Arc::new(maktab_server::clock::SystemClock),
        ShareOrgPolicy::default(),
    );
    let service = Discussions {
        acl: &acl,
        keys: &config.outbox,
        rng: &OsRandom,
        adapter: &NoAnchors,
    };
    let mut client = db(DRIVE_APP_SERVICE_ROLE).unwrap();
    let login = verify_runtime_login_role(&mut client, DriveDbRole::App).unwrap();
    let mut out = Vec::new();
    loop {
        let system = ActorId(Uuid::nil());
        let tx = PgDriveTx::begin_as(&mut client, &login, config.scope, system).unwrap();
        let Some(claim) = service.claim(tx).unwrap() else {
            out.sort();
            return out;
        };
        let tx = PgDriveTx::begin_as(&mut client, &login, config.scope, system).unwrap();
        if let Some(delivery) = service.flush(tx, claim).unwrap() {
            assert!(!delivery.digest);
            out.push(delivery.recipient);
        }
    }
}

/// A second document: a mention reaches those who may read it, when it is written and again
/// when it is delivered, and a changed grant ends a connection that is open.
fn mentions_and_downgrades(
    addr: SocketAddr,
    owner: &mut Client,
    config: &live::Config,
    db: &live::Connections,
) {
    let create = json!({"app":"nosos","nodes":[{"ref":"p","kind":"paragraph","text":"canary"}]});
    let created = http(addr, OWNER, "/v1/live", Some(create), 201);
    let id = response_uuid(&created, r#""id":""#);
    let doc = DocumentId(id);
    let path = |leaf: &str| format!("/v1/live/{id}/{leaf}");
    let invite = |actor: u8, role: &str| {
        http(
            addr,
            OWNER,
            &path("invite"),
            Some(json!({"subject":format!("user{actor}"),"role":role,"expires":4102444800000_i64})),
            200,
        );
    };
    for (actor, role) in [
        (EDITOR, "editor"),
        (VIEWER, "viewer"),
        (COMMENTER, "commenter"),
    ] {
        invite(actor, role);
    }

    // The editor is in the room with the whole history when the grant becomes a viewer's.
    let (status, mut stream) = request(addr, EDITOR, &path("room"), None, "maktab.collab.v1");
    assert_eq!(status, 101);
    send(&mut stream, doc, 1, hello());
    for _ in 0..2 {
        decode_frame(&read(&mut stream), Some(doc)).unwrap();
    }
    invite(EDITOR, "viewer");
    let mut closed = [0; 4];
    stream.read_exact(&mut closed).unwrap();
    assert_eq!(closed, [0x88, 2, 15, 161], "a role change starts over");
    http(addr, EDITOR, &path("checkpoint"), None, 403);
    assert_eq!(
        request(addr, EDITOR, &path("room"), None, "maktab.collab.v1").0,
        403
    );
    http(
        addr,
        OWNER,
        &path("revoke"),
        Some(json!({"subject":format!("user{EDITOR}")})),
        200,
    );

    let projection: Value =
        serde_json::from_slice(&http(addr, COMMENTER, &path("projection"), None, 200)).unwrap();
    let target = &projection["nodes"][0]["id"];
    let mut hash = String::new();
    for byte in &maktab_crypto::sha256(format!("{id}user{OWNER}").as_bytes())[..6] {
        use std::fmt::Write as _;
        write!(&mut hash, "{byte:02x}").unwrap();
    }
    let comment = json!({
        "id":Uuid::from_u128(2000), "kind":"comment",
        "text":format!("@user{VIEWER} @user{VIEWER}, @{hash} @user{EDITOR} @user{COMMENTER} @user99"),
        "anchor":{"target":target,"start":0,"end":0}
    });
    let mut queued = || -> i64 {
        owner
            .query_one(
                "SELECT count(*) FROM outbox WHERE topic='mention.created'",
                &[],
            )
            .unwrap()
            .get(0)
    };
    assert_eq!(queued(), 0);
    let receipt = http(
        addr,
        COMMENTER,
        &path("comments"),
        Some(comment.clone()),
        200,
    );
    // The viewer and the owner. Not the writer, not the revoked editor, and no word of a stranger.
    assert_eq!(queued(), 2);
    assert!(!String::from_utf8(receipt).unwrap().contains("user"));
    http(addr, COMMENTER, &path("comments"), Some(comment), 200);
    assert_eq!(queued(), 2);
    http(
        addr,
        OWNER,
        &path("revoke"),
        Some(json!({"subject":format!("user{VIEWER}")})),
        200,
    );
    assert_eq!(
        deliver(config, db),
        [ActorId(Uuid::from_u128(u128::from(OWNER)))]
    );
}

fn fixture() -> Value {
    serde_json::from_str(include_str!("live_parity.json")).unwrap()
}

fn hello() -> FrameBody {
    FrameBody::Hello(HelloPayload {
        codec: Codec::LoroV1,
        schema: 1,
        peer: PeerId(31),
        vector: vec![0],
        frontier: vec![0],
        last_lsn: 0,
        generation: 0,
        capabilities: 0,
    })
}

#[test]
fn regional_revocations_are_write_once_and_survive_reopening() {
    use maktab_protocol::{
        auth::UnixTime, drive::ItemId, drive_gateway::BlobRegion, sharing::ShareRole,
    };
    use maktab_server::drive::{
        acl::{AclRevocation, AclSubject},
        gateway::{RevocationLedgerEntry, RevocationLedgerSink},
        pg::live::LiveLedger,
    };
    let dir = tempfile::tempdir().unwrap();
    let scope = DriveScope {
        tenant_id: TenantId(Uuid::from_u128(1)),
        workspace_id: WorkspaceId(Uuid::from_u128(2)),
        region: HomeRegion::Eu,
    };
    let item_id = ItemId(Uuid::from_u128(3));
    let subject = AclSubject::User(ActorId(Uuid::from_u128(4)));
    let open = || LiveLedger::new(scope, dir.path().to_owned());
    let mut entries = Vec::new();
    for (index, acl) in [
        AclRevocation::Grant {
            item_id,
            subject,
            kept: Some((ShareRole::Viewer, false)),
        },
        AclRevocation::Grant {
            item_id,
            subject,
            kept: None,
        },
        AclRevocation::SharingStopped { item_id },
    ]
    .into_iter()
    .enumerate()
    {
        let entry = RevocationLedgerEntry {
            entry_id: Uuid::from_u128(5 + index as u128),
            region: BlobRegion::Eu,
            tenant_id: scope.tenant_id,
            workspace_id: scope.workspace_id,
            doc_id: DocumentId(item_id.0),
            subject_id: acl.subject_id(scope),
            min_generation: 2 + index as u64,
            revoked_at: UnixTime(42),
            acl: Some(acl),
            items: vec![],
        };
        open().append_locked(&entry).unwrap();
        assert!(open().append_locked(&entry).is_err());
        entries.push(entry);
    }
    assert_eq!(open().read_all().unwrap(), entries);
    std::fs::write(dir.path().join("incomplete"), b"{").unwrap();
    assert!(open().read_all().is_err());
}

#[test]
fn browser_hello_bytes() {
    let fixture = fixture();
    let id = DocumentId(serde_json::from_value(fixture["doc"].clone()).unwrap());
    let bytes = encode_frame(id, 0, 1, &hello()).unwrap();
    let expected = fixture["hello"].as_str().unwrap();
    assert_eq!(bytes.len() * 2, expected.len());
    for (i, byte) in bytes.iter().enumerate() {
        assert_eq!(
            *byte,
            u8::from_str_radix(&expected[2 * i..2 * i + 2], 16).unwrap()
        );
    }
}

#[test]
fn share_edit_restart_replay_export_and_stop() {
    let Ok(url) = std::env::var("DATABASE_URL") else {
        assert_ne!(std::env::var("MAKTAB_REQUIRE_POSTGRES").as_deref(), Ok("1"));
        return;
    };
    let mut admin = Client::connect(&url, NoTls).unwrap();
    let name = "maktab_live_parity";
    admin
        .batch_execute("SELECT pg_advisory_lock(5568621401980123456)")
        .unwrap();
    drop_database(&mut admin);
    admin
        .batch_execute("CREATE DATABASE maktab_live_parity")
        .unwrap();
    let mut base = url.parse::<postgres::Config>().unwrap();
    base.dbname(name);
    let mut owner = base.connect(NoTls).unwrap();
    for m in maktab_server::MIGRATIONS {
        owner
            .batch_execute(m.sql)
            .unwrap_or_else(|e| panic!("{}: {e}", m.id));
    }
    let pass = base64url_encode(&OsRandom.generate(32).unwrap());
    for role in [
        APP_SERVICE_ROLE,
        DRIVE_APP_SERVICE_ROLE,
        COLLAB_SERVICE_ROLE,
    ] {
        let login = format!("parity_{role}");
        owner.batch_execute(&format!("DO $$ BEGIN IF NOT EXISTS(SELECT FROM pg_roles WHERE rolname='{login}') THEN CREATE ROLE {login} LOGIN NOINHERIT; END IF; END $$;
 ALTER ROLE {login} PASSWORD '{pass}'; GRANT {role} TO {login} WITH INHERIT FALSE, SET TRUE; GRANT CONNECT ON DATABASE {name} TO {login}")).unwrap();
    }
    admin
        .batch_execute("SELECT pg_advisory_unlock(5568621401980123456)")
        .unwrap();
    let tenant = Uuid::from_u128(1);
    let workspace = Uuid::from_u128(2);
    owner.batch_execute(&format!("BEGIN; UPDATE sharing_settings SET enabled=true;
 INSERT INTO organizations(tenant_id) VALUES ('{tenant}');
 INSERT INTO workspaces(tenant_id,workspace_id,home_region,quota_bytes) VALUES ('{tenant}','{workspace}','eu',1000000000);
 INSERT INTO org_identity_bindings(tenant_id,org_handle,region,environment,identity_mode,enabled) VALUES ('{tenant}','parity','eu','qa','default_hamza_sso',true);
 INSERT INTO drive_items(tenant_id,workspace_id,item_id,kind,name,owner_id,encryption_mode) VALUES ('{tenant}','{workspace}','{}','folder','Root','{}','standard');
 INSERT INTO item_ancestors(tenant_id,workspace_id,ancestor_id,descendant_id,depth)
 SELECT tenant_id,workspace_id,item_id,item_id,0 FROM drive_items WHERE parent_id IS NULL; COMMIT",Uuid::from_u128(3),Uuid::from_u128(11))).unwrap();
    let keys = Arc::new(
        RegionalKeyring::from_root(HomeRegion::Eu, &SecretBytes::from_slice(&[7; 32])).unwrap(),
    );
    for n in [OWNER, EDITOR, VIEWER, COMMENTER] {
        let actor = Uuid::from_u128(u128::from(n));
        owner.batch_execute(&format!("INSERT INTO identities(id,iss,sub) VALUES ('{actor}','https://auth.qa.hamzalabs.dev','user{n}');
 INSERT INTO org_members(tenant_id,actor_id,role,status) VALUES ('{tenant}','{actor}','member','active');
 INSERT INTO workspace_members(tenant_id,workspace_id,principal_id,kind) VALUES ('{tenant}','{workspace}','{actor}','member')")).unwrap();
        let mac = keys.mac(KeyPurpose::SessionHandle, &[&[n; 32]]);
        owner.execute("INSERT INTO web_sessions(handle_mac,session_id,tenant_id,actor_id,issuer,sid_mac,csrf_mac,assurance,auth_time,binding_ver,idle_until,absolute_until)
 VALUES ($1,$2,$3,$4,'https://auth.qa.hamzalabs.dev',$1,$1,2,now(),1,now()+interval '30 minutes',now()+interval '1 hour')",&[&mac.as_bytes().as_slice(),&Uuid::from_u128(100+u128::from(n)),&tenant,&actor]).unwrap();
    }
    let db: live::Connections = Arc::new(move |role| {
        base.clone()
            .user(&format!("parity_{role}"))
            .password(&pass)
            .connect(NoTls)
            .ok()
    });
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("revocations")).unwrap();
    let config = live::Config {
        site: RegionalSite::new(AuthEnvironment::Qa, HomeRegion::Eu).unwrap(),
        scope: DriveScope {
            tenant_id: TenantId(tenant),
            workspace_id: WorkspaceId(workspace),
            region: HomeRegion::Eu,
        },
        key: RoomCipherKey::new(HomeRegion::Eu, KeyId(Uuid::from_u128(4)), [5; 32]),
        root: dir.path().to_owned(),
        client: ClientId::configured("live-qa").unwrap(),
        secret: maktab_crypto::SecretString::new("test"),
        keys,
        outbox: Arc::new(
            WorkspaceBlobKeys::derive_from_regional_root(
                HomeRegion::Eu,
                TenantId(tenant),
                WorkspaceId(workspace),
                &SecretBytes::from_slice(&[7; 32]),
            )
            .unwrap(),
        ),
    };
    let (addr, server) = start(config.clone(), db.clone());
    let create = json!({"app":"nosos","nodes":[{"ref":"p","kind":"paragraph","text":"canary"}]});
    let created = http(addr, OWNER, "/v1/live", Some(create), 201);
    let id = response_uuid(&created, r#""id":""#);
    assert_response(&created, json!({"id":id}));
    let path = |leaf: &str| format!("/v1/live/{id}/{leaf}");
    for expires in [9_007_199_254_740_992_u64, 1 << 63, u64::MAX] {
        http(
            addr,
            OWNER,
            &path("invite"),
            Some(json!({"subject":"user12","role":"editor","expires":expires})),
            400,
        );
        http(
            addr,
            OWNER,
            &path("link"),
            Some(json!({"expires":expires})),
            400,
        );
        // A refused grant must leave no unusable bigint in the access query.
        http(addr, EDITOR, &path("room"), None, 403);
    }
    for (actor, role) in [
        (EDITOR, "editor"),
        (VIEWER, "viewer"),
        (COMMENTER, "commenter"),
    ] {
        http(
            addr,
            OWNER,
            &path("invite"),
            Some(json!({"subject":format!("user{actor}"),"role":role,"expires":4102444800000_i64})),
            200,
        );
    }
    assert_eq!(
        request(addr, VIEWER, &path("room"), None, "maktab.collab.v1").0,
        403
    );
    http(addr, VIEWER, &path("checkpoint"), None, 403);
    let doc = DocumentId(id);
    let peer = PeerId(31);
    let connect = |addr| {
        let (status, mut stream) = request(addr, EDITOR, &path("room"), None, "maktab.collab.v1");
        assert_eq!(status, 101);
        send(&mut stream, doc, 1, hello());
        assert!(matches!(
            decode_frame(&read(&mut stream), Some(doc)).unwrap().body,
            FrameBody::Welcome(_)
        ));
        let FrameBody::Snapshot(snap) = decode_frame(&read(&mut stream), Some(doc)).unwrap().body
        else {
            panic!("missing snapshot")
        };
        (stream, snap)
    };
    let (mut stream, snap) = connect(addr);
    let snapshot = http(addr, EDITOR, &path("checkpoint"), None, 200);
    assert!(
        snap.digest == Digest(maktab_crypto::sha256(&snapshot)),
        "checkpoint digest mismatch"
    );
    let mut engine = open_engine(
        EngineConfig {
            doc_id: doc,
            codec: Codec::LoroV1,
            schema: 1,
            epoch: 1,
            peer,
            manifest: snap.manifest,
        },
        EngineCapabilities {
            loro_enabled: true,
            yrs_enabled: false,
        },
    )
    .unwrap();
    engine.import(&snapshot).unwrap();
    let target = *engine.project().unwrap().nodes.keys().next().unwrap();
    let origin = LocalOrigin {
        doc_id: doc,
        account_id: ActorId(Uuid::from_u128(12)),
        peer,
        action_group: Uuid::from_u128(21),
        source: ActionSource::UserEdit,
        role: DocumentRole::Editor,
    };
    let edit = engine
        .transact(
            origin,
            Intent::TextDelete {
                target,
                pos: 0,
                len: 6,
            },
        )
        .unwrap();
    let offer = OfferMetadata::from_parts(
        edit.op_id,
        peer,
        edit.base,
        serde_json::to_vec(&edit.intent).unwrap(),
        edit.raw.len(),
        Digest(maktab_crypto::sha256(&edit.raw)),
        1,
    )
    .unwrap()
    .with_peer_counter(1);
    send(&mut stream, doc, 2, FrameBody::Offer(offer));
    send(&mut stream, doc, 3, FrameBody::Update(edit.raw.clone()));
    assert!(
        matches!(decode_frame(&read(&mut stream),Some(doc)).unwrap().body,FrameBody::Ack(a) if a.lsn==1)
    );
    drop(stream);
    server.shutdown_timeout(Duration::from_secs(10));
    // Simulate the previous writer's lease expiring after a crash.
    owner
        .batch_execute("UPDATE collab_rooms SET lease_until=now()-interval '1 second'")
        .unwrap();
    let (addr, server) = start(config.clone(), db.clone());
    let (mut stream, _) = connect(addr);
    assert!(matches!(
        decode_frame(&read(&mut stream), Some(doc)).unwrap().body,
        FrameBody::Offer(_)
    ));
    let replay = decode_frame(&read(&mut stream), Some(doc)).unwrap();
    assert!(
        replay.body == FrameBody::Update(edit.raw),
        "unexpected replay update"
    );
    let (status, mut reader) = request(addr, VIEWER, &path("room"), None, "maktab.live.v1");
    assert_eq!(status, 101);
    ready(&mut reader, 1);
    let projection = http(addr, VIEWER, &path("projection"), None, 200);
    let mut expected = fixture()["projection"].take();
    expected["nodes"][0]["id"] = json!(target);
    let nodes = json!([{"id":target,"parent":null,"after":null,"kind":"paragraph",
        "attrs":{"ref":"p"},"text":""}]);
    let view = |role: &str, rev: u64, threads: &[Value]| {
        json!({
            "app":"nosos","rev":rev,"role":role,"nodes":nodes,"threads":threads
        })
    };
    let viewer = view("viewer", 1, &[]);
    assert!(viewer == expected, "viewer fixture mismatch");
    assert_response(&projection, viewer);
    drop(reader);
    mentions_and_downgrades(addr, &mut owner, &config, &db);

    let mut actor = String::new();
    for byte in &maktab_crypto::sha256(format!("{id}user{COMMENTER}").as_bytes())[..6] {
        use std::fmt::Write as _;
        write!(&mut actor, "{byte:02x}").unwrap();
    }
    let mut threads = Vec::new();
    let mut rev = 1_u64;
    for n in 0..2_u64 {
        let op = Uuid::from_u128(1000 + u128::from(n));
        let comment = json!({
            "id":op, "kind":"comment", "text":"note",
            "anchor":{"target":target,"start":0,"end":0,"rev":rev}
        });
        let post = || {
            http(
                addr,
                COMMENTER,
                &path("comments"),
                Some(comment.clone()),
                200,
            )
        };
        let receipt = post();
        assert!(post() == receipt, "comment retry changed the receipt");
        rev = n + 2;
        assert_response(&receipt, json!({"rev":rev}));
        threads.push(json!({
            "id":op, "n":n, "actor":actor, "text":"note",
            "anchor":{"target":target,"start":0,"end":0},
            "detached":false,"resolved":false,"replies":[]
        }));
    }
    let comments = http(addr, COMMENTER, &path("projection"), None, 200);
    assert_response(&comments, view("commenter", rev, &threads));
    let (status, mut reader) = request(addr, VIEWER, &path("room"), None, "maktab.live.v1");
    assert_eq!(status, 101);
    ready(&mut reader, rev);
    let export = http(addr, OWNER, &path("projection"), None, 200);
    assert_response(&export, view("owner", 1, &threads));
    http(addr, OWNER, &path("stop"), Some(json!({"savedRev":0})), 409);
    http(addr, OWNER, &path("stop"), Some(json!({"savedRev":1})), 200);
    http(addr, EDITOR, &path("room"), None, 403);
    http(addr, VIEWER, &path("projection"), None, 403);
    let mut closed = [0; 4];
    reader.read_exact(&mut closed).unwrap();
    assert_eq!(closed, [0x88, 2, 15, 163]);
    drop((stream, reader));
    server.shutdown_timeout(Duration::from_secs(10));
    // A DB restore can lose the stop and its receipt but not the independent ledger.
    owner
        .batch_execute(
            "DELETE FROM drive_ledger_applied;
        UPDATE drive_items SET trashed_at=NULL,purge_after=NULL WHERE trashed_at IS NOT NULL",
        )
        .unwrap();
    let (addr, server) = start(config, db);
    http(addr, OWNER, &path("room"), None, 503);
    assert!(owner
        .query_one("SELECT reconcile_pending FROM workspaces", &[])
        .unwrap()
        .get::<_, bool>(0));
    server.shutdown_timeout(Duration::from_secs(10));
    drop(owner);
    drop_database(&mut admin);
}
