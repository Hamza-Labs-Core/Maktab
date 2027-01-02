//! HTTP and RFC 6455 as the server speaks them, over streams that stay in this process, and
//! restricted PostgreSQL logins. Only the test connector
//! uses NoTls, since CI's disposable postgres service has no certificate.
#![cfg(not(target_arch = "wasm32"))]

#[path = "../src/bin/maktab-server/live.rs"]
mod live;
#[path = "../src/bin/maktab-server/ws.rs"]
mod ws;

use maktab_collab::{
    engine::{CollabEngine, EngineCapabilities, EngineConfig},
    open_engine,
};
use maktab_crypto::{
    base64url_encode, blob::WorkspaceBlobKeys, KeyPurpose, OsRandom, RegionalKeyring, SecretBytes,
    SecureRandom,
};
use maktab_protocol::{
    auth::{AuthEnvironment, ClientId},
    collab::{
        decode_frame, encode_frame, ActionSource, Batch, Codec, Digest, FrameBody, HelloPayload,
        Intent, LocalOrigin, OfferMetadata, PeerId,
    },
    drive::DriveScope,
    ActorId, DocumentId, DocumentRole, HomeRegion, KeyId, TenantId, WorkspaceId,
};
use maktab_server::{
    collab::RoomCipherKey,
    db::{
        APP_SERVICE_ROLE, AUDIT_SIGNER_SERVICE_ROLE, COLLAB_SERVICE_ROLE, DRIVE_APP_SERVICE_ROLE,
        IDENTITY_RESTORE_SERVICE_ROLE,
    },
    http::origin::RegionalSite,
};
use postgres::{Client, NoTls};
use serde_json::{json, Value};
use std::{
    io::{BufRead, BufReader, Read, Write},
    path::Path,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, LazyLock,
    },
    time::{Duration, Instant, SystemTime},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, DuplexStream},
    sync::mpsc,
    time::timeout,
};
use uuid::Uuid;

const HOST: &str = "eu.maktab.qa.hamzalabs.dev";
const OWNER: u8 = 11;
const EDITOR: u8 = 12;
const VIEWER: u8 = 13;
const COMMENTER: u8 = 14;
/// Signs in with the provider of the organization, once there is one.
const EMPLOYEE: u8 = 15;
/// Signs in there as well, and is called what the commenter is called at our provider.
const NAMESAKE: u8 = 16;
const PROVIDER: &str = "https://login.example.org/tenant";
/// A browser that nobody has signed in with.
const NOBODY: u8 = 99;

/// The running server. Whoever wants to connect hands it one end of a stream.
struct Server {
    runtime: tokio::runtime::Runtime,
    door: mpsc::UnboundedSender<DuplexStream>,
}
impl Server {
    fn connect(&self) -> Stream {
        // As much as a socket holds for somebody who does not read.
        let (io, theirs) = tokio::io::duplex(1 << 20);
        self.door.send(theirs).unwrap();
        BufReader::new(Wire {
            io,
            runtime: self.runtime.handle().clone(),
        })
    }
    fn stop(self) {
        self.runtime.shutdown_timeout(Duration::from_secs(10));
    }
}

/// Where the server takes its connections from.
struct Door(mpsc::UnboundedReceiver<DuplexStream>);
impl axum::serve::Listener for Door {
    type Io = DuplexStream;
    type Addr = ();
    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        match self.0.recv().await {
            Some(io) => (io, ()),
            None => std::future::pending().await,
        }
    }
    fn local_addr(&self) -> std::io::Result<Self::Addr> {
        Ok(())
    }
}

/// The end of a client. It waits like a blocking socket with a time limit.
struct Wire {
    io: DuplexStream,
    runtime: tokio::runtime::Handle,
}
type Stream = BufReader<Wire>;
const PATIENCE: Duration = Duration::from_secs(10);
impl Read for Wire {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let io = &mut self.io;
        self.runtime
            .block_on(async { timeout(PATIENCE, io.read(buf)).await? })
    }
}
impl Write for Wire {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let io = &mut self.io;
        self.runtime
            .block_on(async { timeout(PATIENCE, io.write(buf)).await? })
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn request(
    addr: &Server,
    actor: u8,
    path: &str,
    body: Option<Value>,
    protocol: &str,
) -> (u16, Stream) {
    let (status, _, io) = talk(addr, actor, path, body, protocol);
    (status, io)
}
/// As [`request`], with the head of the answer.
fn talk(
    addr: &Server,
    actor: u8,
    path: &str,
    body: Option<Value>,
    protocol: &str,
) -> (u16, String, Stream) {
    talk_as(addr, actor, path, body, protocol, None)
}
/// The same for a request that is meant for one account.
fn talk_as(
    addr: &Server,
    actor: u8,
    path: &str,
    body: Option<Value>,
    protocol: &str,
    meant: Option<&str>,
) -> (u16, String, Stream) {
    let method = if body.is_some() { "POST" } else { "GET" };
    let data = body.map(|v| v.to_string()).unwrap_or_default();
    let meant = meant.map_or_else(String::new, |name| format!("live-actor: {name}\r\n"));
    let headers = if protocol.is_empty() {
        format!("{meant}Connection: close")
    } else {
        format!("Upgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Protocol: {protocol}")
    };
    let token = base64url_encode(&[actor; 32]);
    let mut io = addr.connect();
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
    (status, head, io)
}
#[track_caller]
fn http(addr: &Server, actor: u8, path: &str, body: Option<Value>, status: u16) -> Vec<u8> {
    let (actual, io) = request(addr, actor, path, body, "");
    let mut bytes = Vec::new();
    io.take(1_048_577).read_to_end(&mut bytes).unwrap();
    assert!(bytes.len() <= 1_048_576);
    // Request paths can contain identifiers and responses can contain session data.
    assert_eq!(actual, status, "unexpected HTTP status");
    bytes
}
/// The whole answer, read as JSON.
#[track_caller]
fn ask(addr: &Server, actor: u8, path: &str, body: Option<Value>, status: u16) -> Value {
    serde_json::from_slice(&http(addr, actor, path, body, status)).unwrap()
}
/// The next binary message. What an editor is told in words comes in between.
fn read(io: &mut Stream) -> Vec<u8> {
    loop {
        if let (false, data) = message(io) {
            return data;
        }
    }
}
/// The next message, and whether it is text.
fn message(io: &mut Stream) -> (bool, Vec<u8>) {
    let mut header = [0; 2];
    io.read_exact(&mut header).unwrap();
    assert!(matches!(header[0], 0x81 | 0x82));
    let text = header[0] == 0x81;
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
    (text, data)
}
fn send(io: &mut Stream, id: DocumentId, seq: u32, body: FrameBody) {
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

fn start(config: live::Config, db: live::Connections) -> Server {
    // A restart must stop upgraded sockets and room workers as well as the listener.
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let (door, connections) = mpsc::unbounded_channel();
    runtime.block_on(async {
        let rooms = live::RoomRegistry::new(config, db);
        let router = axum::Router::new().fallback(move |req: axum::extract::Request| {
            let rooms = rooms.clone();
            async move { rooms.serve(req).await }
        });
        tokio::spawn(async move { axum::serve(Door(connections), router).await.unwrap() });
    });
    Server { runtime, door }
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

// Responses come as bytes. Only the two generated UUID fields and the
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

fn ready(reader: &mut Stream, rev: u64) {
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
    addr: &Server,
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

    let projection = http(addr, COMMENTER, &path("projection"), None, 200);
    let target = response_uuid(&projection, r#""id":""#);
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

/// What others see of somebody in one document.
fn handle(id: Uuid, actor: u8) -> String {
    let hash = maktab_crypto::sha256(format!("{id}user{actor}").as_bytes());
    hash[..6].iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Asks to end the session that `name` names, with the cookie of `actor`.
fn sign_out(addr: &Server, actor: Option<u8>, name: Option<&str>) -> (u16, String) {
    let cookie = actor.map_or_else(String::new, |actor| {
        let token = base64url_encode(&[actor; 32]);
        format!("Cookie: __Host-maktab_session={token}\r\n")
    });
    let name = name.map_or_else(String::new, |name| format!("live-session: {name}\r\n"));
    let mut io = addr.connect();
    write!(io.get_mut(), "POST /v1/live/signout HTTP/1.1\r\nHost: {HOST}\r\nOrigin: https://{HOST}\r\n{cookie}{name}Connection: close\r\nContent-Length: 0\r\n\r\n").unwrap();
    let mut answer = String::new();
    io.read_to_string(&mut answer).unwrap();
    let status = answer.split_whitespace().nth(1).unwrap().parse().unwrap();
    (status, answer.to_ascii_lowercase())
}

/// Two accounts that their providers call the same are two people: in their names, their
/// comments and their drafts. The older name of one is worth something only while nobody shares it.
fn namesakes_are_separate(addr: &Server, owner: &mut Client, keys: &RegionalKeyring) {
    let tenant = Uuid::from_u128(1);
    let actor = Uuid::from_u128(u128::from(NAMESAKE));
    let mac = keys.mac(KeyPurpose::SessionHandle, &[&[NAMESAKE; 32]]);
    owner
        .batch_execute(&format!(
            "INSERT INTO identities(id,iss,sub) VALUES ('{actor}','{PROVIDER}','user{COMMENTER}');
             INSERT INTO org_members(tenant_id,actor_id,role,status)
                VALUES ('{tenant}','{actor}','member','active');
             INSERT INTO workspace_members(tenant_id,workspace_id,principal_id,kind)
                VALUES ('{tenant}','{}','{actor}','member');
             INSERT INTO organization_logins(tenant_id,issuer,client_id,enabled)
                VALUES ('{tenant}','{PROVIDER}','maktab',true)",
            Uuid::from_u128(2)
        ))
        .unwrap();
    owner
        .execute(
            "INSERT INTO web_sessions(handle_mac,session_id,tenant_id,actor_id,issuer,sid_mac,csrf_mac,assurance,auth_time,binding_ver,idle_until,absolute_until)
             VALUES ($1,$2,$3,$4,$5,$1,$1,2,now(),1,now()+interval '30 minutes',now()+interval '1 hour')",
            &[
                &mac.as_bytes().as_slice(),
                &Uuid::from_u128(100 + u128::from(NAMESAKE)),
                &tenant,
                &actor,
                &PROVIDER,
            ],
        )
        .unwrap();

    // With a provider of the organization, only the operator is left of our accounts.
    let create = json!({"app":"nosos","nodes":[{"ref":"p","kind":"paragraph","text":"canary"}]});
    let created = http(addr, COMMENTER, "/v1/live", Some(create), 201);
    let id = response_uuid(&created, r#""id":""#);
    let path = |leaf: &str| format!("/v1/live/{id}/{leaf}");
    let invite = |person: u8, role: &str| {
        let body =
            json!({"subject":format!("user{person}"),"role":role,"expires":4102444800000_i64});
        http(addr, COMMENTER, &path("invite"), Some(body), 200);
    };
    invite(COMMENTER, "commenter");
    invite(EMPLOYEE, "commenter");
    // The status, the account that the answer names, and what it says.
    let meant = |actor: u8, leaf: &str, body: Option<Value>, name: Option<&str>| {
        let (status, head, mut io) = talk_as(addr, actor, &path(leaf), body, "", name);
        let named = head
            .lines()
            .find_map(|line| line.strip_prefix("live-actor: "))
            .map(str::to_owned);
        let mut bytes = Vec::new();
        io.read_to_end(&mut bytes).unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap_or_default();
        (status, named, body)
    };
    let name = |actor: u8| {
        let (status, named, room) = meant(actor, "room", None, None);
        assert_eq!(status, 200);
        assert_eq!(room["bound"], json!(named));
        // What browsers from before go by is as it was.
        let person = if actor == NAMESAKE { COMMENTER } else { actor };
        assert_eq!(room["actor"], handle(id, person));
        // Only of the employee does that name say who it is.
        assert_eq!(room["sole"], json!(actor == EMPLOYEE));
        named.unwrap()
    };
    let (ours, theirs, employee) = (name(COMMENTER), name(NAMESAKE), name(EMPLOYEE));
    assert_eq!(ours, handle(id, COMMENTER));
    assert_ne!(ours, theirs);
    assert_ne!(employee, handle(id, EMPLOYEE));

    // Nobody is taken for the other, in either direction, nor by the name that both had.
    let target = meant(COMMENTER, "projection", None, None).2["nodes"][0]["id"].clone();
    let note = |op: u128, text: &str| {
        json!({"id":Uuid::from_u128(op),"kind":"comment","text":text,
            "anchor":{"target":target,"start":0,"end":0}})
    };
    for (actor, wrong) in [(NAMESAKE, &ours), (COMMENTER, &theirs)] {
        for body in [None, Some(note(3000, "not in another name"))] {
            let leaf = if body.is_some() { "comments" } else { "room" };
            let (status, named, answer) = meant(actor, leaf, body, Some(wrong));
            assert_eq!((status, &answer["error"]), (412, &json!("actor")));
            assert_ne!(named.as_ref(), Some(wrong));
        }
    }
    let room = |name: &str| path(&format!("room?actor={name}"));
    assert_eq!(
        request(addr, NAMESAKE, &room(&ours), None, "maktab.live.v1").0,
        412
    );
    assert_eq!(
        request(addr, NAMESAKE, &room(&theirs), None, "maktab.live.v1").0,
        101
    );

    // A comment belongs to the one who wrote it. The other gets no receipt for it, and cannot
    // settle it without the right to edit.
    let first = note(3001, "of ours");
    let sent = meant(COMMENTER, "comments", Some(first.clone()), Some(&ours));
    assert_eq!(sent.0, 200);
    assert_eq!(
        meant(COMMENTER, "comments", Some(first.clone()), Some(&ours)),
        sent
    );
    assert_eq!(
        meant(NAMESAKE, "comments", Some(first), Some(&theirs)).0,
        403
    );
    let second = note(3002, "of theirs");
    assert_eq!(
        meant(NAMESAKE, "comments", Some(second.clone()), Some(&theirs)).0,
        200
    );
    assert_eq!(
        meant(NAMESAKE, "comments", Some(second.clone()), Some(&theirs)).0,
        200
    );
    let settle = |op: u128, thread: u128| json!({"id":Uuid::from_u128(op),"kind":"resolve","thread":Uuid::from_u128(thread),"resolved":true});
    assert_eq!(
        meant(NAMESAKE, "comments", Some(settle(3003, 3001)), None).0,
        403
    );
    assert_eq!(
        meant(NAMESAKE, "comments", Some(settle(3004, 3002)), None).0,
        200
    );
    let shown = meant(COMMENTER, "projection", None, None).2;
    let threads = shown["threads"].as_array().unwrap();
    let by: Vec<&Value> = threads.iter().map(|thread| &thread["actor"]).collect();
    assert_eq!(by, [&json!(ours), &json!(theirs)]);
    // The number of an account stays on the server.
    assert!(!shown.to_string().contains(&actor.to_string()));

    // A comment from before, when only the name was kept. Whoever has it alone is its writer.
    // Otherwise nobody can tell: that is no receipt, and no loss of the right to be here.
    let older = note(3005, "of the employee");
    assert_eq!(
        meant(EMPLOYEE, "comments", Some(older.clone()), None).0,
        200
    );
    for (op, person) in [(3005_u128, EMPLOYEE), (3002, COMMENTER)] {
        let op = Uuid::from_u128(op).to_string();
        let changed = owner
            .execute(
                "UPDATE live_documents SET policy=jsonb_set(policy,ARRAY['remarks',$2::text],to_jsonb($3::text))
                 WHERE doc_id=$1",
                &[&id, &op, &handle(id, person)],
            )
            .unwrap();
        assert_eq!(changed, 1);
    }
    assert_eq!(meant(EMPLOYEE, "comments", Some(older), None).0, 200);
    for who in [NAMESAKE, COMMENTER] {
        let (status, _, answer) = meant(who, "comments", Some(second.clone()), None);
        assert_eq!((status, &answer["error"]), (409, &json!("writer")));
    }
    // So is the older name in a request: of the employee it is taken, and of no one else.
    let former = handle(id, EMPLOYEE);
    let (status, named, _) = meant(EMPLOYEE, "room", None, Some(&former));
    assert_eq!((status, named), (200, Some(employee)));

    // Drafts: each has a key of their own, and a request for the other's gets none.
    invite(COMMENTER, "editor");
    let key = |actor: u8, name: &str| meant(actor, "recovery/key", Some(json!({})), Some(name));
    let (mine, other) = (key(COMMENTER, &ours), key(NAMESAKE, &theirs));
    assert_eq!((mine.0, other.0), (200, 200));
    for part in ["generation", "material"] {
        assert_ne!(mine.2[part], other.2[part]);
    }
    assert_eq!(
        (&mine.2["sole"], &other.2["sole"]),
        (&json!(false), &json!(false))
    );
    assert_eq!(key(NAMESAKE, &ours).0, 412);
    assert_eq!(key(COMMENTER, &theirs).0, 412);
    // A browser from before those keys names nobody, and would take what was kept under the name
    // that both have for its own. It gets none, with an answer that makes it try again later and
    // delete nothing. The keys that others have got stay as they are.
    for who in [COMMENTER, NAMESAKE] {
        let (status, _, answer) = meant(who, "recovery/key", Some(json!({})), None);
        assert_eq!((status, &answer["error"]), (409, &json!("writer")));
        assert!(answer["material"].is_null(), "no key comes with it");
    }
    assert!(key(COMMENTER, &ours).2 == mine.2, "the same key again");
    assert!(key(NAMESAKE, &theirs).2 == other.2, "the same key again");
    // For whoever has the name alone nothing changes, whether they are named or not.
    invite(EMPLOYEE, "editor");
    let (status, _, alone) = meant(EMPLOYEE, "recovery/key", Some(json!({})), None);
    assert_eq!((status, &alone["sole"]), (200, &json!(true)));
    assert_eq!(alone["actor"], json!(former));
    assert!(key(EMPLOYEE, &former).2 == alone, "one key for one account");

    // Versions and conflicts: a request for the other one reads and writes nothing.
    let mut writer = Writer::join(addr, COMMENTER, id, PeerId(71));
    let doc = writer.engine.project().unwrap();
    let change = Intent::TextInsert {
        target: *doc.nodes.keys().next().unwrap(),
        pos: 6,
        text: " one".to_owned(),
    };
    let change = writer.write(change);
    let rev = writer.send(&change);
    let changes = [
        ("versions", json!({"label":"Draft"})),
        (
            "restore",
            json!({"id":operation(40),"rev":0,"expected":rev}),
        ),
        (
            "settle",
            json!({"id":operation(41),"target":target,"cell":"c:0:0","lost":"=1","kept":"=2",
                "written":rev,"restore":true}),
        ),
    ];
    let list = || meant(COMMENTER, "versions", None, Some(&ours));
    let page = || meant(COMMENTER, "projection", None, Some(&ours));
    let before = (list(), page());
    assert_eq!((before.0 .0, before.1 .0), (200, 200));
    for (actor, wrong) in [(NAMESAKE, &ours), (COMMENTER, &theirs)] {
        let writes = changes.iter().map(|(leaf, body)| (*leaf, Some(body)));
        for (leaf, body) in writes.chain([("versions", None), ("conflicts", None)]) {
            let (status, _, answer) = meant(actor, leaf, body.cloned(), Some(wrong));
            assert_eq!((status, &answer["error"]), (412, &json!("actor")));
        }
    }
    // To be the right one gives nobody a right that they do not have.
    invite(EMPLOYEE, "commenter");
    for (leaf, body) in &changes {
        let refused = meant(EMPLOYEE, leaf, Some(body.clone()), Some(&former));
        assert_eq!(refused.0, 403);
    }
    assert_eq!(list(), before.0);
    assert_eq!(page(), before.1);
    let (status, _, answer) = meant(
        NAMESAKE,
        "versions",
        Some(changes[0].1.clone()),
        Some(&theirs),
    );
    assert_eq!((status, answer), (200, json!({"rev":rev})));
    assert_eq!(list().2["versions"][0]["actor"], json!(theirs));
    let (status, _, answer) = meant(
        COMMENTER,
        "restore",
        Some(changes[1].1.clone()),
        Some(&ours),
    );
    assert_eq!((status, answer), (200, json!({"rev":rev+1})));
    assert_eq!(page().2["nodes"][0]["text"], "canary");

    // Who has access, and the end of sharing: for the owner that was meant, or not at all.
    let employee = format!("user{EMPLOYEE}");
    let until = 4102444800000_i64;
    let sharing = [
        (
            "invite",
            json!({"subject":employee,"role":"viewer","expires":until}),
        ),
        ("link", json!({"expires":until})),
        ("access", json!({"history":true})),
        ("revoke", json!({"subject":employee})),
        ("stop", json!({"savedRev":rev + 1})),
    ];
    let share = |actor: u8, leaf: &str, body: &Value, name: &str| {
        let (status, _, answer) = meant(actor, leaf, Some(body.clone()), Some(name));
        (status, answer)
    };
    let access = || {
        let (status, _, answer) = meant(COMMENTER, "access", None, Some(&ours));
        assert_eq!(status, 200);
        answer
    };
    let role = |access: &Value| {
        let mut people = access["people"].as_array().unwrap().iter();
        people
            .find(|person| person["subject"] == json!(employee))
            .map(|person| person["role"].clone())
    };
    let before = access();
    assert_eq!(role(&before), Some(json!("commenter")));
    for (leaf, body) in &sharing {
        for (actor, wrong) in [(NAMESAKE, &ours), (COMMENTER, &theirs)] {
            let (status, answer) = share(actor, leaf, body, wrong);
            assert_eq!((status, &answer["error"]), (412, &json!("actor")));
        }
        assert_eq!(share(NAMESAKE, leaf, body, &theirs).0, 403);
    }
    assert_eq!(access(), before);
    for (leaf, body) in &sharing {
        let (status, answer) = share(COMMENTER, leaf, body, &ours);
        assert_eq!(status, 200, "{leaf}");
        match *leaf {
            "invite" => assert_eq!(role(&access()), Some(json!("viewer"))),
            "link" => {
                assert_eq!(access()["links"][0]["link"], answer["link"]);
                let link = json!({"link":answer["link"]});
                assert_eq!(share(NAMESAKE, "revoke", &link, &ours).0, 412);
                assert_eq!(access()["links"].as_array().unwrap().len(), 1);
                assert_eq!(share(COMMENTER, "revoke", &link, &ours).0, 200);
                assert_eq!(access()["links"], json!([]));
            }
            "access" => assert_eq!(access()["history"], json!(true)),
            "revoke" => assert_eq!(role(&access()), None),
            _ => assert_ne!(meant(COMMENTER, "room", None, Some(&ours)).0, 200),
        }
    }

    // Each session has a name of its own. The one that is named ends, and no other, although both
    // accounts have the same subject.
    let session = |actor: u8| {
        let (status, head, mut io) = talk(addr, actor, "/v1/live", None, "");
        let name = head
            .lines()
            .find_map(|line| line.strip_prefix("live-session: "))
            .map(str::to_owned);
        let mut bytes = Vec::new();
        io.read_to_end(&mut bytes).unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        (status, name, body["subject"].clone())
    };
    let (one, two) = (session(COMMENTER), session(NAMESAKE));
    assert_eq!((one.0, two.0), (200, 200));
    assert_eq!(one.2, two.2);
    let (stays, goes) = (one.1.unwrap(), two.1.unwrap());
    assert_ne!(stays, goes);
    // Nobody gets in with it, and nothing that the database keeps can be read from it.
    assert_ne!(goes, base64url_encode(&[NAMESAKE; 32]));
    assert_ne!(goes, base64url_encode(mac.as_bytes()));
    for (cookie, name, refused) in [
        (Some(NAMESAKE), None, 400),
        (Some(NAMESAKE), Some("x"), 400),
        (None, Some(goes.as_str()), 401),
        (Some(COMMENTER), Some(goes.as_str()), 412),
        (Some(NAMESAKE), Some(stays.as_str()), 412),
    ] {
        let (status, answer) = sign_out(addr, cookie, name);
        assert_eq!(status, refused);
        assert!(!answer.contains("set-cookie"));
    }
    assert_eq!((session(COMMENTER).0, session(NAMESAKE).0), (200, 200));
    // Once or twice: the browser may not have heard the first answer. Its cookie is not touched,
    // because a newer one may be there when this arrives.
    for _ in 0..2 {
        let (status, answer) = sign_out(addr, Some(NAMESAKE), Some(&goes));
        assert_eq!(status, 204);
        assert!(!answer.contains("set-cookie"));
        assert_eq!((session(COMMENTER).0, session(NAMESAKE).0), (200, 401));
    }

    owner
        .batch_execute("DELETE FROM organization_logins")
        .unwrap();
}

/// The next message of this kind, whatever else comes before it.
fn notice(reader: &mut Stream, kind: &str) -> Value {
    loop {
        let message: Value = serde_json::from_slice(&read(reader)).unwrap();
        if message["kind"] == kind {
            return message;
        }
    }
}

/// Somebody who writes with an engine of their own, as the browser does.
struct Writer {
    stream: Stream,
    engine: Box<dyn CollabEngine>,
    origin: LocalOrigin,
    seq: u32,
    sent: u64,
    /// What was said in words, and not looked at yet.
    heard: Vec<Value>,
}
impl Writer {
    fn join(addr: &Server, actor: u8, id: Uuid, peer: PeerId) -> Self {
        let doc = DocumentId(id);
        let room = format!("/v1/live/{id}/room");
        let (status, mut stream) = request(addr, actor, &room, None, "maktab.collab.v1");
        assert_eq!(status, 101);
        send(&mut stream, doc, 1, hello_as(peer));
        let welcome = decode_frame(&read(&mut stream), Some(doc)).unwrap().body;
        assert!(matches!(welcome, FrameBody::Welcome(_)));
        let FrameBody::Snapshot(snap) = decode_frame(&read(&mut stream), Some(doc)).unwrap().body
        else {
            panic!("missing snapshot")
        };
        let checkpoint = format!("/v1/live/{id}/checkpoint");
        let snapshot = http(addr, actor, &checkpoint, None, 200);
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
        let origin = LocalOrigin {
            doc_id: doc,
            account_id: ActorId(Uuid::from_u128(u128::from(actor))),
            peer,
            action_group: Uuid::from_u128(21),
            source: ActionSource::UserEdit,
            role: DocumentRole::Editor,
        };
        Self {
            stream,
            engine,
            origin,
            seq: 1,
            sent: 0,
            heard: Vec::new(),
        }
    }

    /// The next frame of the document, if there is one before the next word.
    fn listen(&mut self) -> Option<FrameBody> {
        let (text, data) = message(&mut self.stream);
        if text {
            self.heard.push(serde_json::from_slice(&data).unwrap());
            return None;
        }
        let frame = decode_frame(&data, Some(self.origin.doc_id)).unwrap();
        Some(frame.body)
    }

    /// The next word of this kind, whatever else comes before it.
    fn hears(&mut self, kind: &str) -> Value {
        loop {
            if let Some(at) = self.heard.iter().position(|word| word["kind"] == kind) {
                return self.heard.remove(at);
            }
            self.listen();
        }
    }

    /// Take in every change up to this revision. The room sends one's own back as well, after
    /// the answer to them, and the offer before a change tells which one it is.
    fn follow(&mut self, rev: u64) {
        let mut lsn = None;
        // Far more than there are words and changes, so that a broken room ends the test.
        for _ in 0..1000 {
            match self.listen() {
                Some(FrameBody::Offer(offer)) => lsn = offer.lsn,
                Some(FrameBody::Update(raw)) => {
                    self.engine.import(&raw).unwrap();
                    if lsn.take() == Some(rev) {
                        return;
                    }
                }
                _ => {}
            }
        }
        panic!("revision {rev} did not come");
    }

    fn write(&mut self, intent: Intent) -> Batch {
        self.engine.transact(self.origin, intent).unwrap()
    }

    /// Send a change and return the revision it became.
    fn send(&mut self, batch: &Batch) -> u64 {
        self.sent += 1;
        let offer = OfferMetadata::from_parts(
            batch.op_id,
            batch.peer,
            batch.base.clone(),
            serde_json::to_vec(&batch.intent).unwrap(),
            batch.raw.len(),
            Digest(maktab_crypto::sha256(&batch.raw)),
            1,
        )
        .unwrap()
        .with_peer_counter(self.sent);
        let doc = self.origin.doc_id;
        for body in [
            FrameBody::Offer(offer),
            FrameBody::Update(batch.raw.clone()),
        ] {
            self.seq += 1;
            send(&mut self.stream, doc, self.seq, body);
        }
        loop {
            match self.listen() {
                Some(FrameBody::Ack(ack)) if ack.op_id == batch.op_id => return ack.lsn,
                Some(FrameBody::Error(_)) => panic!("change refused"),
                // What somebody else wrote, or a word.
                _ => {}
            }
        }
    }
}

fn operation(n: u128) -> Uuid {
    Uuid::from_u128(0x7000 + n)
}
const EXPIRES: i64 = 4_102_444_800_000;

/// A request about what a browser keeps for later, with the generation that it knows.
fn keep(
    addr: &Server,
    actor: u8,
    (method, path): (&str, &str),
    (origin, generation): (&str, &str),
    data: &[u8],
) -> (u16, Vec<u8>) {
    let token = base64url_encode(&[actor; 32]);
    let mut io = addr.connect();
    write!(io.get_mut(),"{method} {path} HTTP/1.1\r\nHost: {HOST}\r\nOrigin: {origin}\r\nCookie: __Host-maktab_session={token}\r\nConnection: close\r\nRecovery-Generation: {generation}\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\n\r\n",data.len()).unwrap();
    io.get_mut().write_all(data).unwrap();
    let mut head = String::new();
    while !head.ends_with("\r\n\r\n") {
        assert_ne!(io.read_line(&mut head).unwrap(), 0);
    }
    assert!(head
        .to_ascii_lowercase()
        .contains("cache-control: no-store"));
    let mut body = Vec::new();
    io.take(1_048_577).read_to_end(&mut body).unwrap();
    (
        head.split_whitespace().nth(1).unwrap().parse().unwrap(),
        body,
    )
}

/// A fourth document: what an editor has not sent yet is kept for them alone, and only for as
/// long as they may edit.
fn drafts_belong_to_one_grant(addr: &Server, root: &Path) {
    let create = json!({"app":"nosos","nodes":[{"ref":"p","kind":"paragraph","text":"canary"}]});
    let created = http(addr, OWNER, "/v1/live", Some(create), 201);
    let id = response_uuid(&created, r#""id":""#);
    let path = |leaf: &str| format!("/v1/live/{id}/{leaf}");
    let site = format!("https://{HOST}");
    let invite = |role: &str| {
        let body = json!({"subject":format!("user{EDITOR}"),"role":role,"expires":EXPIRES});
        http(addr, OWNER, &path("invite"), Some(body), 200);
    };
    let call = |actor: u8, method: &str, leaf: &str, generation: &str, data: &[u8]| {
        keep(
            addr,
            actor,
            (method, &path(leaf)),
            (&site, generation),
            data,
        )
    };
    let key = |actor: u8| -> Value {
        let (status, body) = call(actor, "POST", "recovery/key", "", b"");
        assert_eq!(status, 200);
        serde_json::from_slice(&body).unwrap()
    };
    invite("editor");
    let mine = key(EDITOR);
    // Do not dump the recovery material when an assertion fails.
    assert!(mine == key(EDITOR), "the same grant has the same key");
    assert_eq!(mine["actor"], handle(id, EDITOR));
    assert_eq!(mine["material"].as_str().unwrap().len(), 64);
    let owners = key(OWNER);
    assert!(mine["material"] != owners["material"]);
    let generation = mine["generation"].as_str().unwrap();

    let copy = format!("recovery/{}", operation(900));
    let sealed = [&[1_u8][..], &[7; 100]].concat();
    let status = |actor: u8, method: &str, generation: &str, data: &[u8]| {
        call(actor, method, &copy, generation, data).0
    };
    assert_eq!(status(EDITOR, "GET", generation, b""), 404);
    assert_eq!(status(EDITOR, "PUT", generation, &sealed), 200);
    assert_eq!(
        call(EDITOR, "GET", &copy, generation, b""),
        (200, sealed.clone())
    );
    let listed = |actor: u8| ask(addr, actor, &path("recovery"), None, 200)["branches"].take();
    assert_eq!(listed(EDITOR), json!([operation(900)]));
    // Nobody else has it, not even the owner of the document, and nobody without an account.
    assert_eq!(listed(OWNER), json!([]));
    assert_eq!(status(OWNER, "GET", generation, b""), 404);
    assert_eq!(status(OWNER, "PUT", generation, &sealed), 403);
    assert_eq!(status(VIEWER, "GET", generation, b""), 403);
    assert_eq!(status(NOBODY, "GET", generation, b""), 401);
    // Not from another site, not for another generation, and nothing that is not sealed.
    for origin in ["https://app.maktab.hamzalabs.dev", "null"] {
        let (status, _) = keep(
            addr,
            EDITOR,
            ("PUT", &path(&copy)),
            (origin, generation),
            &sealed,
        );
        assert_eq!(status, 403);
    }
    assert_eq!(status(EDITOR, "PUT", "", &sealed), 403);
    let other = operation(901).to_string();
    assert_eq!(status(EDITOR, "DELETE", &other, b""), 403);
    assert_eq!(status(EDITOR, "PUT", generation, &[1; 28]), 400);
    assert_eq!(status(EDITOR, "PUT", generation, &[2; 100]), 400);

    // A longer invitation is the same grant.
    invite("editor");
    assert!(key(EDITOR) == mine);
    // Without the right to edit everything is gone, and the next grant does not bring it back.
    let files = root.join("recovery").join(id.to_string());
    let person = files.join(Uuid::from_u128(u128::from(EDITOR)).to_string());
    assert!(person.exists());
    invite("viewer");
    assert!(!person.exists());
    assert_eq!(status(EDITOR, "GET", generation, b""), 403);
    assert_eq!(call(EDITOR, "POST", "recovery/key", "", b"").0, 403);
    invite("editor");
    let again = key(EDITOR);
    assert_ne!(again["generation"], mine["generation"]);
    assert!(again["material"] != mine["material"]);
    assert_eq!(listed(EDITOR), json!([]));
    assert_eq!(status(EDITOR, "PUT", generation, &sealed), 403);
    let generation = again["generation"].as_str().unwrap();
    assert_eq!(status(EDITOR, "PUT", generation, &sealed), 200);
    assert_eq!(status(EDITOR, "DELETE", generation, b""), 200);
    assert_eq!(status(EDITOR, "DELETE", generation, b""), 200);
    assert_eq!(listed(EDITOR), json!([]));
    assert_eq!(status(EDITOR, "PUT", generation, &sealed), 200);
    http(addr, OWNER, &path("stop"), Some(json!({"savedRev":0})), 200);
    assert!(!files.exists());
    assert_eq!(status(EDITOR, "GET", generation, b""), 403);
}

fn expire_invitation(owner: &mut Client, document: Uuid, editor: Uuid) {
    let sql = "UPDATE live_documents SET policy=jsonb_set(
                   jsonb_set(policy,ARRAY['direct',$2::text,'expires'],'1',false),
                   ARRAY['expires',$2::text],'1',false)
               WHERE doc_id=$1";
    let changed = owner
        .execute(sql, &[&document, &editor.to_string()])
        .unwrap();
    assert_eq!(changed, 1);
}

/// A fifth document: a grant that runs out by itself leaves nothing that counts against the
/// others, and what belongs to a grant that holds is never removed.
fn drafts_end_when_a_grant_runs_out(addr: &Server, root: &Path, owner: &mut Client) {
    let create = json!({"app":"nosos","nodes":[{"ref":"p","kind":"paragraph","text":"canary"}]});
    let created = http(addr, OWNER, "/v1/live", Some(create), 201);
    let id = response_uuid(&created, r#""id":""#);
    let path = |leaf: &str| format!("/v1/live/{id}/{leaf}");
    let site = format!("https://{HOST}");
    let invite = || {
        let body = json!({"subject":format!("user{EDITOR}"),"role":"editor","expires":EXPIRES});
        http(addr, OWNER, &path("invite"), Some(body), 200);
    };
    let key = |actor: u8| {
        let path = path("recovery/key");
        let (status, body) = keep(addr, actor, ("POST", &path), (&site, ""), b"");
        assert_eq!(status, 200);
        let answer: Value = serde_json::from_slice(&body).unwrap();
        answer["generation"].as_str().unwrap().to_owned()
    };
    let copy = operation(910);
    let sealed = [&[1_u8][..], &[7; 100]].concat();
    let put = |actor: u8, generation: &str| {
        let path = path(&format!("recovery/{copy}"));
        keep(addr, actor, ("PUT", &path), (&site, generation), &sealed).0
    };
    let editor = Uuid::from_u128(u128::from(EDITOR));
    let person = root
        .join("recovery")
        .join(id.to_string())
        .join(editor.to_string());
    let files = |generation: &str| std::fs::read_dir(person.join(generation)).unwrap().count();
    let generations = |owner: &mut Client| -> Value {
        let sql = "SELECT (SELECT jsonb_object_agg(key,value->'generation')
                 FROM jsonb_each(policy->'recovery'))::text FROM live_documents WHERE doc_id=$1";
        let text: String = owner.query_one(sql, &[&id]).unwrap().get(0);
        serde_json::from_str(&text).unwrap()
    };

    invite();
    let (mine, owners) = (key(EDITOR), key(OWNER));
    assert_eq!(put(EDITOR, &mine), 200);
    // As many copies as a document may have.
    for n in 1..32 {
        let name = operation(1000 + n).to_string();
        std::fs::write(person.join(&mine).join(name), &sealed).unwrap();
    }
    assert_eq!(put(OWNER, &owners), 429);
    assert_eq!(files(&mine), 32, "the grant still holds");

    // Its time is over, and nobody took it back.
    expire_invitation(owner, id, editor);
    assert_eq!(put(EDITOR, &mine), 403);
    assert_eq!(put(OWNER, &owners), 200);
    assert!(!person.exists());
    let actor = Uuid::from_u128(u128::from(OWNER)).to_string();
    assert_eq!(generations(owner), json!({&actor:owners}));

    // The next grant begins with nothing, and what comes after does not touch it.
    invite();
    let again = key(EDITOR);
    assert_ne!(again, mine);
    assert_eq!(put(EDITOR, &mine), 403);
    assert_eq!(put(EDITOR, &again), 200);
    assert_eq!(put(OWNER, &owners), 200);
    assert_eq!(files(&again), 1);

    // Nobody may edit who is no member of the workspace at the moment.
    let mut member = |active: bool| {
        let sql = "UPDATE workspace_members SET active=$2 WHERE principal_id=$1";
        assert_eq!(owner.execute(sql, &[&editor, &active]).unwrap(), 1);
    };
    member(false);
    assert_eq!(put(OWNER, &owners), 200);
    assert!(!person.exists());
    member(true);
    assert_ne!(key(EDITOR), again);

    // Generations of people who are gone do not use up those that a document may have.
    let crowd = "UPDATE live_documents SET policy=jsonb_set(policy,'{recovery}',
            (SELECT jsonb_object_agg(gen_random_uuid()::text,gen_random_uuid()::text)
             FROM generate_series(1,1024)))
         WHERE doc_id=$1";
    assert_eq!(owner.execute(crowd, &[&id]).unwrap(), 1);
    let last = key(EDITOR);
    assert_eq!(generations(owner), json!({editor.to_string():last}));
    http(addr, OWNER, &path("stop"), Some(json!({"savedRev":0})), 200);
}

/// A sixth document: what was kept needs the right to edit without a break. Nobody asks for
/// anything during the breaks here, so nothing else can have cleared it.
fn drafts_need_an_unbroken_right(addr: &Server, root: &Path, owner: &mut Client) {
    let create = json!({"app":"nosos","nodes":[{"ref":"p","kind":"paragraph","text":"canary"}]});
    let created = http(addr, OWNER, "/v1/live", Some(create), 201);
    let id = response_uuid(&created, r#""id":""#);
    let path = |leaf: &str| format!("/v1/live/{id}/{leaf}");
    let site = format!("https://{HOST}");
    let invite = |expires: i64| {
        let body = json!({"subject":format!("user{EDITOR}"),"role":"editor","expires":expires});
        http(addr, OWNER, &path("invite"), Some(body), 200);
    };
    let key = |actor: u8| {
        let path = path("recovery/key");
        let (status, body) = keep(addr, actor, ("POST", &path), (&site, ""), b"");
        assert_eq!(status, 200);
        serde_json::from_slice::<Value>(&body).unwrap()
    };
    let name = |key: &Value| key["generation"].as_str().unwrap().to_owned();
    let copy = operation(920);
    let sealed = [&[1_u8][..], &[7; 100]].concat();
    let call = |actor: u8, method: &str, key: &Value| {
        let path = path(&format!("recovery/{copy}"));
        let data: &[u8] = if method == "PUT" { &sealed } else { b"" };
        keep(addr, actor, (method, &path), (&site, &name(key)), data)
    };
    let listed = |actor: u8| ask(addr, actor, &path("recovery"), None, 200)["branches"].take();
    let folder = |actor: u8, key: &Value| {
        root.join("recovery")
            .join(id.to_string())
            .join(Uuid::from_u128(u128::from(actor)).to_string())
            .join(name(key))
    };
    let holds = |actor: u8, known: &Value, why: &str| {
        assert!(&key(actor) == known, "{why}");
        assert_eq!(call(actor, "GET", known), (200, sealed.clone()), "{why}");
    };

    invite(EXPIRES);
    let (mut mine, owners) = (key(EDITOR), key(OWNER));
    assert_eq!(call(EDITOR, "PUT", &mine).0, 200);
    assert_eq!(call(OWNER, "PUT", &owners).0, 200);

    // An invitation that is really longer, before the first one is over.
    let later = EXPIRES + 86_400_000;
    invite(later);
    let sql = "SELECT (policy->'expires'->>$2::text)::bigint FROM live_documents WHERE doc_id=$1";
    let editor = Uuid::from_u128(u128::from(EDITOR));
    let ends: i64 = owner
        .query_one(sql, &[&id, &editor.to_string()])
        .unwrap()
        .get(0);
    assert_eq!(ends, later);
    holds(EDITOR, &mine, "a longer invitation");

    // The owner takes back what they have themselves. They own the document all the same.
    let body = json!({"subject":format!("user{OWNER}")});
    http(addr, OWNER, &path("revoke"), Some(body), 200);
    holds(OWNER, &owners, "the owner revoked themselves");
    holds(EDITOR, &mine, "the owner revoked themselves");

    // The membership has an end now, and then a later one. That is no break.
    let mut member = |set: &str| {
        let sql = format!("UPDATE workspace_members SET {set} WHERE principal_id=$1");
        assert_eq!(owner.execute(&sql, &[&editor]).unwrap(), 1);
    };
    member("expires_at=clock_timestamp()+interval '1 hour'");
    member("expires_at=clock_timestamp()+interval '2 hours'");
    holds(EDITOR, &mine, "a longer membership");

    let mut ended = |why: &str| {
        // Also for a page that does not ask for a new key first.
        assert_eq!(listed(EDITOR), json!([]), "{why}");
        assert_eq!(call(EDITOR, "GET", &mine).0, 404, "{why}");
        assert_eq!(call(EDITOR, "PUT", &mine).0, 403, "{why}");
        assert_eq!(call(EDITOR, "DELETE", &mine).0, 403, "{why}");
        let next = key(EDITOR);
        assert_ne!(next["generation"], mine["generation"], "{why}");
        assert!(next["material"] != mine["material"], "{why}");
        assert!(!folder(EDITOR, &mine).exists(), "{why}");
        assert_eq!(call(EDITOR, "GET", &next).0, 404, "{why}");
        assert_eq!(call(EDITOR, "PUT", &next).0, 200, "{why}");
        mine = next;
        holds(OWNER, &owners, why);
    };
    member("active=false");
    member("active=true");
    ended("suspended and active again");
    member("expires_at=clock_timestamp()+interval '200 milliseconds'");
    std::thread::sleep(Duration::from_millis(400));
    member("expires_at=NULL");
    ended("the membership ran out and was renewed");
    for status in ["suspended", "active"] {
        let sql = "UPDATE org_members SET status=$2 WHERE actor_id=$1";
        assert_eq!(owner.execute(sql, &[&editor, &status]).unwrap(), 1);
    }
    ended("the account was suspended and is active again");
    expire_invitation(owner, id, editor);
    invite(later);
    ended("the invitation ran out and was renewed");
    http(addr, OWNER, &path("stop"), Some(json!({"savedRev":0})), 200);
}

/// A seventh document: an account that the organization suspended or removed leaves nothing that
/// counts against the others, also when it is active again before anybody asked for anything.
/// It is always somebody else's request here that clears it.
fn drafts_of_a_suspended_account_count_for_nobody(addr: &Server, root: &Path, owner: &mut Client) {
    let create = json!({"app":"nosos","nodes":[{"ref":"p","kind":"paragraph","text":"canary"}]});
    let created = http(addr, OWNER, "/v1/live", Some(create), 201);
    let id = response_uuid(&created, r#""id":""#);
    let path = |leaf: &str| format!("/v1/live/{id}/{leaf}");
    let site = format!("https://{HOST}");
    let invite = |actor: u8, role: &str| {
        let body = json!({"subject":format!("user{actor}"),"role":role,"expires":EXPIRES});
        http(addr, OWNER, &path("invite"), Some(body), 200);
    };
    let key = |actor: u8| {
        let path = path("recovery/key");
        let (status, body) = keep(addr, actor, ("POST", &path), (&site, ""), b"");
        assert_eq!(status, 200);
        let answer: Value = serde_json::from_slice(&body).unwrap();
        answer["generation"].as_str().unwrap().to_owned()
    };
    let copy = operation(930);
    let sealed = [&[1_u8][..], &[7; 100]].concat();
    let call = |actor: u8, method: &str, generation: &str| {
        let path = path(&format!("recovery/{copy}"));
        let data: &[u8] = if method == "PUT" { &sealed } else { b"" };
        keep(addr, actor, (method, &path), (&site, generation), data).0
    };
    let editor = Uuid::from_u128(u128::from(EDITOR));
    let person = root
        .join("recovery")
        .join(id.to_string())
        .join(editor.to_string());

    // The same person is active in another organization all the time. That is no right here.
    let other = Uuid::from_u128(0x930);
    owner
        .batch_execute(&format!(
            "INSERT INTO org_identity_bindings(tenant_id,org_handle,region,environment,identity_mode,enabled)
                 VALUES ('{other}','elsewhere','eu','qa','default_hamza_sso',true);
             INSERT INTO org_members(tenant_id,actor_id,role,status)
                 VALUES ('{other}','{editor}','member','active')"
        ))
        .unwrap();
    invite(EDITOR, "editor");
    let owners = key(OWNER);
    let actor = Uuid::from_u128(u128::from(OWNER)).to_string();
    let only_owner = json!({&actor:owners});
    let cases: [(&[&str], &str); 5] = [
        (&["suspended"], "PUT"),
        (&["removed"], "key"),
        (&["suspended", "active"], "PUT"),
        (&["suspended", "active"], "key"),
        (&["removed", "active"], "invite"),
    ];
    for (statuses, request) in cases {
        let why = format!("{statuses:?}, then {request}");
        let mine = key(EDITOR);
        assert_eq!(call(EDITOR, "PUT", &mine), 200, "{why}");
        // As many copies as a document may have. They count for as long as the account does.
        for n in 1..32 {
            let name = operation(1000 + n).to_string();
            std::fs::write(person.join(&mine).join(name), &sealed).unwrap();
        }
        assert_eq!(call(OWNER, "PUT", &owners), 429, "{why}");
        let files = std::fs::read_dir(person.join(&mine)).unwrap().count();
        assert_eq!(files, 32, "{why}");

        for &status in statuses {
            let sql = "UPDATE org_members SET status=$2 WHERE actor_id=$1 AND tenant_id<>$3";
            let changed = owner.execute(sql, &[&editor, &status, &other]).unwrap();
            assert!(changed == 1, "expected one membership change");
        }
        match request {
            "PUT" => assert_eq!(call(OWNER, "PUT", &owners), 200, "{why}"),
            "key" => assert_eq!(key(OWNER), owners, "{why}"),
            _ => invite(VIEWER, "viewer"),
        }
        assert!(!person.exists(), "{why}");
        let sql = "SELECT (SELECT jsonb_object_agg(key,value->'generation')
                 FROM jsonb_each(policy->'recovery'))::text FROM live_documents WHERE doc_id=$1";
        let left: String = owner.query_one(sql, &[&id]).unwrap().get(0);
        let left: Value = serde_json::from_str(&left).unwrap();
        assert_eq!(left, only_owner, "{why}");
        assert_eq!(call(OWNER, "PUT", &owners), 200, "{why}");

        // Back again, with nothing of what there was.
        let sql = "UPDATE org_members SET status='active' WHERE actor_id=$1 AND status<>'active'";
        owner.execute(sql, &[&editor]).unwrap();
        let listed = ask(addr, EDITOR, &path("recovery"), None, 200)["branches"].take();
        assert_eq!(listed, json!([]), "{why}");
        assert_eq!(call(EDITOR, "GET", &mine), 404, "{why}");
        assert_eq!(call(EDITOR, "PUT", &mine), 403, "{why}");
        let next = key(EDITOR);
        assert_ne!(next, mine, "{why}");
        assert_eq!(call(EDITOR, "GET", &next), 404, "{why}");
        // What they keep from now on stays when somebody else asks.
        assert_eq!(call(EDITOR, "PUT", &next), 200, "{why}");
        assert_eq!(call(OWNER, "PUT", &owners), 200, "{why}");
        assert_eq!(call(EDITOR, "GET", &next), 200, "{why}");
    }
    http(addr, OWNER, &path("stop"), Some(json!({"savedRev":0})), 200);
    owner
        .batch_execute(&format!(
            "DELETE FROM org_members WHERE tenant_id='{other}';
             DELETE FROM org_identity_bindings WHERE tenant_id='{other}'"
        ))
        .unwrap();
}

/// A third document: grants by name next to those by link, versions and mentions.
fn grants_versions_and_mentions(addr: &Server) {
    let create = json!({"app":"nosos","nodes":[{"ref":"p","kind":"paragraph","text":"canary"}]});
    let created = http(addr, OWNER, "/v1/live", Some(create), 201);
    let id = response_uuid(&created, r#""id":""#);
    let path = |leaf: &str| format!("/v1/live/{id}/{leaf}");
    let give = |actor: u8, role: &str| {
        let body = json!({"subject":format!("user{actor}"),"role":role,"expires":EXPIRES});
        http(addr, OWNER, &path("invite"), Some(body), 200);
    };
    let role = |actor: u8| ask(addr, actor, &path("room"), None, 200)["role"].take();
    give(EDITOR, "editor");
    give(VIEWER, "viewer");

    // A link to edit lifts whoever is signed in, and takes with it only what it gave.
    let body = json!({"role":"editor","expires":EXPIRES});
    let link = ask(addr, OWNER, &path("link"), Some(body), 200);
    let url = link["url"].as_str().unwrap();
    let secret = url.rsplit('/').next().unwrap().to_owned();
    let share = format!("/s/{secret}");
    for actor in [VIEWER, COMMENTER] {
        let entered = ask(addr, actor, &share, Some(json!({})), 200);
        assert_eq!(entered, json!({"id":id}));
        assert_eq!(role(actor), "editor");
    }
    let entered = ask(addr, NOBODY, &share, Some(json!({})), 200);
    assert_eq!(entered["offered"], "editor");
    let access = ask(addr, OWNER, &path("access"), None, 200);
    assert_eq!(access["history"], false);
    assert_eq!(
        access["links"],
        json!([{"link":link["link"],"role":"editor","expires":EXPIRES,"pass":false}])
    );
    let person = |actor: u8| {
        let mut people = access["people"].as_array().unwrap().iter();
        people
            .find(|person| person["subject"] == format!("user{actor}"))
            .unwrap()
    };
    assert_eq!(person(VIEWER)["link"], link["link"]);
    assert!(person(EDITOR).get("link").is_none());
    assert!(!access.to_string().contains(&secret));
    http(addr, EDITOR, &path("access"), None, 403);
    http(addr, OWNER, &path("revoke"), Some(json!({})), 400);
    let body = json!({"link":link["link"]});
    http(addr, OWNER, &path("revoke"), Some(body), 200);
    assert_eq!(role(VIEWER), "viewer");
    assert_eq!(role(EDITOR), "editor");
    http(addr, COMMENTER, &path("room"), None, 403);
    http(addr, COMMENTER, &share, Some(json!({})), 403);
    give(COMMENTER, "commenter");

    // The owner decides whether readers see earlier versions. Whoever is here hears of it.
    let room = ask(addr, VIEWER, &path("room"), None, 200);
    assert_eq!(
        (&room["history"], &room["account"]),
        (&json!(false), &json!(true))
    );
    http(addr, VIEWER, &path("versions"), None, 403);
    let (status, mut reader) = request(addr, VIEWER, &path("room"), None, "maktab.live.v1");
    assert_eq!(status, 101);
    ready(&mut reader, 0);
    http(
        addr,
        OWNER,
        &path("access"),
        Some(json!({"history":1})),
        400,
    );
    http(
        addr,
        EDITOR,
        &path("access"),
        Some(json!({"history":true})),
        403,
    );
    http(
        addr,
        OWNER,
        &path("access"),
        Some(json!({"history":true})),
        200,
    );
    let told = notice(&mut reader, "policy");
    assert_eq!(told["history"], true);
    assert!(told["policy_rev"].as_u64() > room["policy_rev"].as_u64());

    let mut editor = Writer::join(addr, EDITOR, id, PeerId(41));
    let target = *editor
        .engine
        .project()
        .unwrap()
        .nodes
        .keys()
        .next()
        .unwrap();
    for (rev, (pos, text)) in (1..).zip([(6, " one"), (10, " two")]) {
        let text = text.to_owned();
        let change = editor.write(Intent::TextInsert { target, pos, text });
        assert_eq!(editor.send(&change), rev);
    }
    let name = json!({"label":" First draft ","rev":1});
    http(addr, VIEWER, &path("versions"), Some(name.clone()), 403);
    let named = ask(addr, EDITOR, &path("versions"), Some(name), 200);
    assert_eq!(named, json!({"rev":1}));
    for body in [
        json!({"label":" "}),
        json!({"label":"a","rev":3}),
        json!({"label":"a","x":1}),
    ] {
        http(addr, EDITOR, &path("versions"), Some(body), 400);
    }
    let list = ask(addr, VIEWER, &path("versions"), None, 200);
    assert_eq!((&list["head"], &list["before"]), (&json!(2), &Value::Null));
    let versions = list["versions"].as_array().unwrap();
    assert_eq!(versions.len(), 2);
    assert_eq!(versions[0]["label"], "First draft");
    assert_eq!(versions[0]["actor"], handle(id, EDITOR));
    assert_eq!(versions[1], json!({"rev":0,"kind":"original"}));
    for (rev, text) in [(0, "canary"), (1, "canary one"), (2, "canary one two")] {
        let page = ask(
            addr,
            VIEWER,
            &path(&format!("versions?rev={rev}")),
            None,
            200,
        );
        assert_eq!((&page["rev"], &page["head"]), (&json!(rev), &json!(2)));
        assert_eq!(page["nodes"][0]["text"], text);
    }
    for (query, status) in [
        ("rev=3", 400),
        ("rev=x", 400),
        ("rev=", 400),
        ("rev=1&before=2", 403),
        ("label=x", 403),
    ] {
        http(
            addr,
            EDITOR,
            &path(&format!("versions?{query}")),
            None,
            status,
        );
    }

    // Going back is refused to whoever has not seen the last change.
    let back = |op: u128, rev: u64, expected: u64| {
        Some(json!({"id":operation(op),"rev":rev,"expected":expected}))
    };
    let restore = path("restore");
    http(addr, VIEWER, &restore, back(1, 1, 2), 403);
    http(addr, EDITOR, &restore, back(1, 3, 2), 400);
    let refused = ask(addr, EDITOR, &restore, back(1, 1, 1), 409);
    assert_eq!(refused, json!({"error":"changed","head":2}));
    let done = ask(addr, EDITOR, &restore, back(1, 1, 2), 200);
    assert_eq!(done, json!({"rev":3}));
    // The same request again changes nothing. Somebody else's number is not theirs to use.
    assert_eq!(ask(addr, EDITOR, &restore, back(1, 1, 2), 200), done);
    http(addr, OWNER, &restore, back(1, 1, 3), 403);
    let same = ask(addr, EDITOR, &restore, back(2, 3, 3), 409);
    assert_eq!(same, json!({"error":"unchanged"}));
    let page = ask(addr, VIEWER, &path("projection"), None, 200);
    assert_eq!(page["nodes"][0]["text"], "canary one");
    let list = ask(addr, OWNER, &path("versions"), None, 200);
    let revs = |list: &Value| -> Vec<(u64, String)> {
        let versions = list["versions"].as_array().unwrap().iter();
        versions
            .map(|v| {
                let kind = v["kind"].as_str().unwrap().to_owned();
                (v["rev"].as_u64().unwrap(), kind)
            })
            .collect()
    };
    let all = [(3, "restore"), (2, "auto"), (1, "named"), (0, "original")]
        .map(|(rev, kind)| (rev, kind.to_owned()));
    assert_eq!(revs(&list), all);
    assert_eq!(list["versions"][0]["restoredFrom"], 1);
    let older = ask(addr, OWNER, &path("versions?before=2"), None, 200);
    assert_eq!(revs(&older), all[2..]);

    // Who may be here, without a word of who they are elsewhere.
    let people = ask(addr, EDITOR, &path("people"), None, 200);
    assert!(!people.to_string().contains("user"));
    let mut found: Vec<(String, bool, bool)> = people["people"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| {
            let handle = p["handle"].as_str().unwrap().to_owned();
            (handle, p["you"] == true, p["online"] == true)
        })
        .collect();
    found.sort();
    let mut expected = [
        (handle(id, OWNER), false, false),
        (handle(id, EDITOR), true, true),
        (handle(id, VIEWER), false, true),
        (handle(id, COMMENTER), false, false),
    ];
    expected.sort();
    assert_eq!(found, expected);
    http(addr, VIEWER, &path("people"), None, 403);

    // A mention reaches a reader who is here, and waits for one who is not.
    let (first, second) = (operation(10), operation(11));
    let comment = json!({"id":first,"kind":"comment","text":format!("@user{VIEWER} look"),
        "anchor":{"target":target,"start":0,"end":0}});
    http(addr, COMMENTER, &path("comments"), Some(comment), 200);
    let called = notice(&mut reader, "mention");
    assert_eq!(
        called,
        json!({"kind":"mention","thread":first,"comment":first})
    );
    let reply = json!({"id":second,"kind":"reply","thread":first,"text":format!("@user{VIEWER}")});
    http(addr, EDITOR, &path("comments"), Some(reply), 200);
    let called = notice(&mut reader, "mention");
    assert_eq!(
        called,
        json!({"kind":"mention","thread":first,"comment":second})
    );
    let unread =
        |actor: u8, query: &str| ask(addr, actor, &path(&format!("mentions{query}")), None, 200);
    let both = [
        json!({"thread":first,"comment":second}),
        json!({"thread":first,"comment":first}),
    ];
    let page = |mentions: &[Value]| json!({"mentions":mentions,"nextCursor":null});
    assert_eq!(unread(VIEWER, ""), page(&both));
    assert_eq!(unread(EDITOR, ""), page(&[]));
    assert_eq!(unread(VIEWER, &format!("?cursor=1_{first}")), page(&[]));
    http(addr, VIEWER, &path("mentions?cursor=1"), None, 400);
    let read = Some(json!({"comment":first}));
    let seen = ask(addr, VIEWER, &path("mentions"), read, 200);
    assert_eq!(seen, json!({"ok":true}));
    assert_eq!(unread(VIEWER, ""), page(&both[..1]));
    http(addr, NOBODY, &path("mentions"), None, 403);

    // Whoever writes hears of comments and mentions too, at once and in words, for the frames
    // of the document say nothing of them.
    let mut host = Writer::join(addr, OWNER, id, PeerId(42));
    let (third, fourth) = (operation(12), operation(13));
    let comment = json!({"id":third,"kind":"comment",
        "text":format!("@user{OWNER} @user{EDITOR} here"),
        "anchor":{"target":target,"start":0,"end":0}});
    http(addr, COMMENTER, &path("comments"), Some(comment), 200);
    let reply = json!({"id":fourth,"kind":"reply","thread":third,"text":format!("@user{OWNER}")});
    let comments = |actor: u8| ask(addr, actor, &path("comments"), None, 200)["threads"].take();
    for (writer, actor) in [(&mut host, OWNER), (&mut editor, EDITOR)] {
        while writer.hears("comments")["rev"] != 3 {}
        let called = json!({"kind":"mention","thread":third,"comment":third});
        assert_eq!(writer.hears("mention"), called);
        assert_eq!(comments(actor)[1]["id"], json!(third));
    }
    http(addr, COMMENTER, &path("comments"), Some(reply), 200);
    for (writer, actor) in [(&mut host, OWNER), (&mut editor, EDITOR)] {
        while writer.hears("comments")["rev"] != 4 {}
        assert_eq!(comments(actor)[1]["replies"][0]["id"], json!(fourth));
    }
    let called = json!({"kind":"mention","thread":third,"comment":fourth});
    assert_eq!(host.hears("mention"), called);
    // Everybody hears each of them once. Nothing is left over for the answers after it.
    for (writer, rev) in [(&mut host, 4), (&mut editor, 5)] {
        let text = "x".to_owned();
        let change = writer.write(Intent::TextInsert {
            target,
            pos: 0,
            text,
        });
        assert_eq!(writer.send(&change), rev);
        http(addr, OWNER, &path("room"), None, 200);
        assert_eq!(writer.heard, [] as [Value; 0]);
    }
}

/// A sheet in which two people write the same cells at the same time.
fn cells_written_at_once(addr: &Server, owner: &mut Client) {
    let create = json!({"app":"jadawel","nodes":[{"ref":"s","kind":"sheet",
        "attrs":{"name":"One","c:0:0":"1","c:1:0":"1"}}]});
    let created = http(addr, OWNER, "/v1/live", Some(create), 201);
    let id = response_uuid(&created, r#""id":""#);
    let path = |leaf: &str| format!("/v1/live/{id}/{leaf}");
    for (actor, role) in [(EDITOR, "editor"), (VIEWER, "viewer")] {
        let body = json!({"subject":format!("user{actor}"),"role":role,"expires":EXPIRES});
        http(addr, OWNER, &path("invite"), Some(body), 200);
    }
    let mut one = Writer::join(addr, OWNER, id, PeerId(51));
    let mut two = Writer::join(addr, EDITOR, id, PeerId(52));
    let (status, mut reader) = request(addr, VIEWER, &path("room"), None, "maktab.live.v1");
    assert_eq!(status, 101);
    ready(&mut reader, 0);
    let target = *one.engine.project().unwrap().nodes.keys().next().unwrap();
    let cell = |key: &str, value: &str| Intent::SetAttr {
        id: target,
        key: key.to_owned(),
        value: Some(value.to_owned()),
    };
    let open = |actor: u8| ask(addr, actor, &path("conflicts"), None, 200)["cellConflicts"].take();
    assert_eq!(open(EDITOR), json!([]));
    let mut theirs = Vec::new();
    for key in ["c:0:0", "c:1:0"] {
        let mine = one.write(cell(key, "=2"));
        let other = two.write(cell(key, "=3"));
        one.send(&mine);
        two.send(&other);
        theirs.push(other);
    }
    let found = open(EDITOR);
    assert_eq!(found.as_array().unwrap().len(), 2);
    // The newest one first.
    let (later, first) = (&found[0], &found[1]);
    assert_eq!(
        (&later["cell"], &first["cell"]),
        (&json!("c:1:0"), &json!("c:0:0"))
    );
    assert_eq!(first["target"], json!(target));
    assert_eq!(first["actor"], handle(id, EDITOR));
    let values = |clash: &Value| {
        let mut both = [clash["lost"].clone(), clash["kept"].clone()];
        both.sort_by_key(Value::to_string);
        both
    };
    assert_eq!(values(first), [json!("=2"), json!("=3")]);
    http(addr, VIEWER, &path("conflicts"), None, 403);

    let settle = |op: u128, clash: &Value, kept: &Value, restore: bool| {
        Some(
            json!({"id":operation(op),"target":target,"cell":clash["cell"],
            "lost":clash["lost"],"kept":kept,"written":clash["written"],"restore":restore}),
        )
    };
    // In the name of the one it is meant for, or not at all.
    let named = |actor: u8| {
        let body = settle(20, first, &first["kept"], true);
        let name = handle(id, EDITOR);
        let (status, _, mut io) = talk_as(addr, actor, &path("settle"), body, "", Some(&name));
        let mut bytes = Vec::new();
        io.read_to_end(&mut bytes).unwrap();
        (status, serde_json::from_slice::<Value>(&bytes).unwrap())
    };
    assert_eq!(named(OWNER), (412, json!({"error":"actor"})));
    assert_eq!(open(EDITOR), found);
    let (status, done) = named(EDITOR);
    assert_eq!(
        (status, &done),
        (200, &json!({"rev":5,"undo":operation(20)}))
    );
    let again = settle(20, first, &first["kept"], true);
    assert_eq!(ask(addr, EDITOR, &path("settle"), again, 200), done);
    let late = settle(21, first, &first["kept"], true);
    let refused = ask(addr, OWNER, &path("settle"), late, 409);
    assert_eq!(refused, json!({"error":"settled"}));
    // Everybody who is here stops asking about it.
    for writer in [&mut one, &mut two] {
        writer.hears("conflicts");
    }
    notice(&mut reader, "conflicts");

    // Somebody wrote a third value since. What was on the screen before decides nothing.
    for batch in &theirs {
        one.engine.import(&batch.raw).unwrap();
    }
    let newer = one.write(cell("c:1:0", "=4"));
    one.send(&newer);
    let stale = settle(22, later, &later["kept"], true);
    let refused = ask(addr, EDITOR, &path("settle"), stale, 409);
    assert_eq!(refused, json!({"error":"changed"}));
    let page = ask(addr, VIEWER, &path("projection"), None, 200);
    assert_eq!(page["nodes"][0]["attrs"]["c:0:0"], first["lost"]);
    assert_eq!(page["nodes"][0]["attrs"]["c:1:0"], "=4");
    // Then the cell reads again as it did on that screen. It is another change all the same,
    // and the other value may not go over it, nor the question away unseen.
    let read = later["kept"].as_str().unwrap();
    let back = one.write(cell("c:1:0", read));
    one.send(&back);
    for (op, restore) in [(24, true), (25, false)] {
        let stale = settle(op, later, &later["kept"], restore);
        let refused = ask(addr, EDITOR, &path("settle"), stale, 409);
        assert_eq!(refused, json!({"error":"changed"}));
    }
    let page = ask(addr, VIEWER, &path("projection"), None, 200);
    assert_eq!(page["nodes"][0]["attrs"]["c:1:0"], read);
    let found = open(EDITOR);
    let fresh = &found[0];
    assert_eq!(
        (&fresh["lost"], &fresh["replaced"]),
        (&later["lost"], &json!(true))
    );
    assert!(fresh["written"].as_u64() > later["written"].as_u64());
    let over = settle(26, fresh, &json!(read), true);
    http(addr, EDITOR, &path("settle"), over, 409);
    let mut unnamed = settle(27, fresh, &json!(read), false).unwrap();
    unnamed.as_object_mut().unwrap().remove("written");
    http(addr, EDITOR, &path("settle"), Some(unnamed), 400);

    // To keep what is there writes nothing, so it has to be said to everybody.
    let keep = settle(23, fresh, &json!(read), false);
    http(addr, EDITOR, &path("settle"), keep.clone(), 200);
    http(addr, EDITOR, &path("settle"), keep, 409);
    for writer in [&mut one, &mut two] {
        writer.hears("conflicts");
    }
    notice(&mut reader, "conflicts");
    assert_eq!(open(OWNER), json!([]));

    // What was put back is undone by whoever did it, and other cells have nothing to do with it.
    let undo = |op: u128, done: u128, key: &str| {
        Some(json!({"id":operation(op),"undo":operation(done),"target":target,"cell":key}))
    };
    let held = |key: &str| {
        ask(addr, VIEWER, &path("projection"), None, 200)["nodes"][0]["attrs"][key].take()
    };
    for (actor, done, key, status) in [
        (OWNER, 20, "c:0:0", 403),
        (VIEWER, 20, "c:0:0", 403),
        (EDITOR, 29, "c:0:0", 409),
        (EDITOR, 20, "c:1:0", 409),
        (EDITOR, 20, "name", 409),
    ] {
        http(addr, actor, &path("settle"), undo(30, done, key), status);
    }
    let mut guessed = undo(30, 20, "c:0:0").unwrap();
    guessed["value"] = json!("=9");
    http(addr, EDITOR, &path("settle"), Some(guessed), 400);
    assert_eq!(held("c:0:0"), first["lost"]);
    let undone = ask(addr, EDITOR, &path("settle"), undo(31, 20, "c:0:0"), 200);
    assert_eq!(held("c:0:0"), first["kept"]);
    // The answer may get lost. Another request is about a change that is over.
    let again = ask(addr, EDITOR, &path("settle"), undo(31, 20, "c:0:0"), 200);
    assert_eq!(again, undone);
    // It names the writer of that alone, which is nobody who is here.
    let peer = undone["by"]["peer"].as_u64().unwrap();
    assert!(peer > 1 && ![51, 52].contains(&peer));
    let over = ask(addr, EDITOR, &path("settle"), undo(32, 20, "c:0:0"), 409);
    assert_eq!(over, json!({"error":"changed"}));
    // No other number undoes anything: not that of the undoing, and not that of an edit that is
    // still what its cell has, whether it wrote the cell first or not.
    let over = ask(addr, EDITOR, &path("settle"), undo(32, 31, "c:0:0"), 409);
    assert_eq!(over, json!({"error":"changed"}));
    assert_eq!(held("c:0:0"), first["kept"]);
    for value in ["=8", "=9"] {
        let edit = two.write(cell("c:4:0", value));
        two.send(&edit);
        let mut body = undo(32, 20, "c:4:0").unwrap();
        body["undo"] = json!(edit.op_id.0);
        let over = ask(addr, EDITOR, &path("settle"), Some(body), 409);
        assert_eq!(over, json!({"error":"changed"}));
        assert_eq!(held("c:4:0"), value);
    }

    // Somebody writes the cell after it was put back, without having seen that: another value, and
    // then the same one again. Whatever the cell shows by then, it is not the change of before.
    for (at, (key, same)) in [("c:2:0", false), ("c:3:0", true)].into_iter().enumerate() {
        let mine = one.write(cell(key, "=5"));
        let other = two.write(cell(key, "=6"));
        one.send(&mine);
        two.send(&other);
        let clash = open(EDITOR)[0].take();
        assert_eq!(clash["cell"], key);
        let restored = 33 + 2 * at as u128;
        let body = settle(restored, &clash, &clash["kept"], true);
        let made = ask(addr, EDITOR, &path("settle"), body, 200);
        assert_eq!(made["undo"], json!(operation(restored)));
        let newer = one.write(cell(key, "=7"));
        one.send(&newer);
        if same {
            let back = one.write(cell(key, clash["lost"].as_str().unwrap()));
            one.send(&back);
        }
        let now = held(key);
        let body = undo(restored + 1, restored, key);
        let refused = ask(addr, EDITOR, &path("settle"), body, 409);
        assert_eq!(refused, json!({"error":"changed"}));
        assert_eq!(held(key), now);
    }

    // The value could not be put back, and the same number is used once more. Nobody writes to
    // another document in the meantime.
    for (key, op, reused) in [("c:5:0", 40, true), ("c:6:0", 42, false)] {
        let mine = one.write(cell(key, "=5"));
        let other = two.write(cell(key, "=6"));
        one.send(&mine);
        let head = two.send(&other);
        let clash = open(EDITOR)[0].take();
        assert_eq!(clash["cell"], key);
        owner
            .batch_execute(&format!(
                "CREATE FUNCTION parity_settle() RETURNS trigger LANGUAGE plpgsql AS $$
                 BEGIN RAISE EXCEPTION 'stopped'; END $$;
                 CREATE TRIGGER parity_settle BEFORE INSERT ON collab_changes FOR EACH ROW
                 WHEN (NEW.lsn={}) EXECUTE FUNCTION parity_settle()",
                head + 1
            ))
            .unwrap();
        let body = || settle(op, &clash, &clash["kept"], true);
        http(addr, EDITOR, &path("settle"), body(), 503);
        owner
            .batch_execute(
                "DROP TRIGGER parity_settle ON collab_changes; DROP FUNCTION parity_settle()",
            )
            .unwrap();
        assert_eq!(held(key), clash["kept"]);
        if reused {
            // A version is brought back under it, which changes just this cell.
            let body = json!({"id":operation(op),"rev":head - 2,"expected":head});
            let made = ask(addr, EDITOR, &path("restore"), Some(body), 200);
            assert_eq!(made, json!({"rev":head + 1}));
            assert_eq!(held(key), Value::Null);
            let refused = ask(addr, EDITOR, &path("settle"), undo(op + 1, op, key), 409);
            assert_eq!(refused, json!({"error":"changed"}));
            assert_eq!(held(key), Value::Null);
        } else {
            // The same request again is what it was, and can be undone.
            let made = ask(addr, EDITOR, &path("settle"), body(), 200);
            assert_eq!(made, json!({"rev":head + 1,"undo":operation(op)}));
            assert_eq!(held(key), clash["lost"]);
            ask(addr, EDITOR, &path("settle"), undo(op + 1, op, key), 200);
            assert_eq!(held(key), clash["kept"]);
        }
    }

    // The editor writes in a cell before they see their own undoing, and loses to it by the clock.
    // That goes on top of it, unless anybody has written there since.
    let grant = || ask(addr, EDITOR, &path("recovery/key"), Some(json!({})), 200);
    let (mine, owners) = (
        grant()["generation"].take(),
        ask(addr, OWNER, &path("recovery/key"), Some(json!({})), 200)["generation"].take(),
    );
    let settling = path("settle");
    let page = || ask(addr, VIEWER, &path("projection"), None, 200);
    let mut last = None;
    for (at, newer) in [None, Some("=9"), Some("same")].into_iter().enumerate() {
        let (op, key) = (60 + 10 * at as u128, format!("c:{}:0", 7 + at));
        let key = key.as_str();
        let theirs = one.write(cell(key, "=5"));
        let other = two.write(cell(key, "=6"));
        one.send(&theirs);
        two.send(&other);
        let clash = open(EDITOR)[0].take();
        assert_eq!(clash["cell"], key);
        let body = settle(op, &clash, &clash["kept"], true);
        ask(addr, EDITOR, &settling, body, 200);
        ask(addr, EDITOR, &settling, undo(op + 1, op, key), 200);
        let late = two.write(cell(key, "=7"));
        let mut head = two.send(&late);
        assert_eq!(held(key), clash["kept"]);
        let recover = |number: u128, over: &[u128], value: Value| {
            let over: Vec<Uuid> = over.iter().copied().map(operation).collect();
            json!({"id":operation(number),"over":over,"target":target,"cell":key,
                "value":value,"grant":mine})
        };
        let whole = recover(op + 2, &[op + 1], json!("=7"));
        if let Some(newer) = newer {
            // Somebody who has all of it writes, and then perhaps what was there again.
            let mut seen = Writer::join(addr, OWNER, id, PeerId(53 + at as u64));
            // The checkpoint that they begin with is older. Without the changes after it theirs would
            // lose to the undoing by the clock as well, and then that is still what the cell has.
            seen.follow(head);
            let change = seen.write(cell(key, "=9"));
            head = seen.send(&change);
            assert_eq!(held(key), "=9");
            if newer == "same" {
                let back = seen.write(cell(key, clash["kept"].as_str().unwrap()));
                head = seen.send(&back);
            }
            let now = held(key);
            // Whoever is refused hears which state of the document it is about.
            let refused = ask(addr, EDITOR, &settling, Some(whole), 409);
            assert_eq!(refused, json!({"error":"changed","rev":head}));
            // What they wanted to have there is there, though somebody else wrote it. Nothing is wrong.
            let same = recover(op + 3, &[op + 1], now.clone());
            let done = ask(addr, EDITOR, &settling, Some(same), 200);
            assert_eq!(done, json!({"rev":head}));
            assert_eq!(held(key), now);
            // Nothing was written: the next change has the next number.
            let next = seen.write(cell("c:20:0", newer));
            assert_eq!(seen.send(&next), head + 1);
            continue;
        }
        for (name, wrong, status) in [
            ("grant", json!(operation(9)), 409),
            ("grant", owners.clone(), 409),
            ("over", json!([operation(op + 9)]), 409),
            // No undoing: what was put back, an edit of their own and one of somebody else.
            ("over", json!([operation(op)]), 409),
            ("over", json!([late.op_id.0]), 409),
            ("over", json!([theirs.op_id.0]), 409),
            ("cell", json!("c:30:0"), 409),
            ("over", json!([]), 400),
            ("cell", json!("name"), 400),
            ("value", json!(7), 400),
            ("grant", Value::Null, 400),
            ("lost", json!("x"), 400),
        ] {
            let mut body = whole.clone();
            body[name] = wrong;
            let refused = ask(addr, EDITOR, &settling, Some(body), status);
            // Only whoever has the grant hears which revision the refusal is about.
            let want = match (name, status) {
                (_, 400) => json!({"error":"invalid"}),
                ("grant", _) => json!({"error":"changed"}),
                _ => json!({"error":"changed","rev":head}),
            };
            assert_eq!(refused, want);
        }
        // The grant of the owner is a good one, but the undoing is the editor's.
        let mut body = whole.clone();
        body["grant"] = owners.clone();
        let refused = ask(addr, OWNER, &settling, Some(body), 409);
        assert_eq!(refused, json!({"error":"changed","rev":head}));
        let refused = ask(addr, VIEWER, &settling, Some(whole.clone()), 403);
        assert_eq!(refused, json!({"error":"denied"}));
        assert_eq!(held(key), clash["kept"]);
        // There is no room for it in the document, and then the request itself is too long. That one
        // never gets to the document, so nobody can say which revision it was about. Neither writes
        // anything: below, the same number makes the next revision.
        let before = page();
        owner
            .batch_execute("UPDATE sharing_settings SET file_bytes=1")
            .unwrap();
        let full = ask(addr, EDITOR, &settling, Some(whole.clone()), 413);
        owner
            .batch_execute("UPDATE sharing_settings SET file_bytes=DEFAULT")
            .unwrap();
        assert_eq!(full, json!({"error":"limit","rev":head}));
        assert_eq!(page(), before);
        let mut long = whole.clone();
        long["value"] = json!("7".repeat(65_536));
        let refused = ask(addr, EDITOR, &settling, Some(long), 413);
        assert_eq!(refused, json!({"error":"limit"}));
        assert_eq!(page(), before);
        // Once, also if the answer gets lost. What is somebody else's in the list changes nothing.
        let mut whole = whole;
        whole["over"] = json!([theirs.op_id.0, operation(op + 1)]);
        for _ in 0..2 {
            let done = ask(addr, EDITOR, &settling, Some(whole.clone()), 200);
            assert_eq!(done, json!({"rev":head + 1}));
            assert_eq!(held(key), "=7");
        }
        // The cell has it from there now. What was written over that in turn says so.
        let stale = recover(op + 3, &[op + 1], Value::Null);
        http(addr, EDITOR, &settling, Some(stale), 409);
        let next = recover(op + 3, &[op + 1, op + 2], Value::Null);
        let done = ask(addr, EDITOR, &settling, Some(next), 200);
        assert_eq!(done, json!({"rev":head + 2}));
        assert_eq!(held(key), Value::Null);
        last = Some((key.to_owned(), recover(op + 4, &[op + 3], json!("=8"))));
    }

    // A value goes over the undoing itself, and over no other change of its number or its writer.
    let recover = |number: u128, over: &[Uuid], key: &str| {
        Some(
            json!({"id":operation(number),"over":over,"target":target,"cell":key,
            "value":"=7","grant":mine}),
        )
    };
    let refused = |over: &[Uuid], key: &str| {
        let before = page();
        let answer = ask(addr, EDITOR, &settling, recover(99, over, key), 409);
        assert_eq!(answer["error"], "changed");
        assert!(answer["rev"].is_u64());
        assert_eq!(page(), before);
    };
    // Over one connection somebody writes one cell after the other, and one of them away and back.
    let sent = [
        ("c:10:0", "=1"),
        ("c:11:0", "=1"),
        ("c:11:0", "=2"),
        ("c:11:0", "=1"),
    ]
    .map(|(key, value)| {
        let edit = two.write(cell(key, value));
        two.send(&edit);
        edit.op_id.0
    });
    for made in sent {
        refused(&[made], "c:11:0");
    }
    refused(&sent, "c:11:0");
    // The undoing could not be written, and its number is used once more. Nobody writes to another
    // document in the meantime.
    for (key, op, reused) in [("c:12:0", 90, true), ("c:13:0", 94, false)] {
        let theirs = one.write(cell(key, "=5"));
        let other = two.write(cell(key, "=6"));
        one.send(&theirs);
        let head = two.send(&other);
        let clash = open(EDITOR)[0].take();
        assert_eq!(clash["cell"], key);
        let body = settle(op, &clash, &clash["kept"], true);
        let made = ask(addr, EDITOR, &settling, body, 200);
        assert_eq!(made["rev"], json!(head + 1));
        owner
            .batch_execute(&format!(
                "CREATE FUNCTION parity_undo() RETURNS trigger LANGUAGE plpgsql AS $$
                 BEGIN RAISE EXCEPTION 'stopped'; END $$;
                 CREATE TRIGGER parity_undo BEFORE INSERT ON collab_changes FOR EACH ROW
                 WHEN (NEW.lsn={}) EXECUTE FUNCTION parity_undo()",
                head + 2
            ))
            .unwrap();
        http(addr, EDITOR, &settling, undo(op + 1, op, key), 503);
        owner
            .batch_execute(
                "DROP TRIGGER parity_undo ON collab_changes; DROP FUNCTION parity_undo()",
            )
            .unwrap();
        let undone = [operation(op + 1)];
        assert_eq!(held(key), clash["lost"]);
        refused(&undone, key);
        if reused {
            // A version that is brought back gets it, and writes this cell.
            let body = json!({"id":undone[0],"rev":head - 2,"expected":head + 1});
            let made = ask(addr, EDITOR, &path("restore"), Some(body), 200);
            assert_eq!(made, json!({"rev":head + 2}));
            assert_eq!(held(key), Value::Null);
            refused(&undone, key);
        } else {
            // Asked again it is the undoing, as it would have been at first.
            ask(addr, EDITOR, &settling, undo(op + 1, op, key), 200);
            assert_eq!(held(key), clash["kept"]);
            let body = recover(op + 2, &undone, key);
            let made = ask(addr, EDITOR, &settling, body, 200);
            assert_eq!(made, json!({"rev":head + 3}));
            assert_eq!(held(key), "=7");
        }
    }

    // What they deliberately write again is newer than a request that is still on its way, also if
    // the cell reads like that already. Each of them may arrive twice.
    for (key, op, clear) in [("c:14:0", 110, false), ("c:15:0", 120, true)] {
        let theirs = one.write(cell(key, "=5"));
        let other = two.write(cell(key, "=6"));
        one.send(&theirs);
        two.send(&other);
        let clash = open(EDITOR)[0].take();
        assert_eq!(clash["cell"], key);
        let body = settle(op, &clash, &clash["kept"], true);
        ask(addr, EDITOR, &settling, body, 200);
        let made = ask(addr, EDITOR, &settling, undo(op + 1, op, key), 200);
        let mut head = made["rev"].as_u64().unwrap();
        let write = |number: u128, over: &[u128], value: &Value| {
            let over: Vec<Uuid> = over.iter().copied().map(operation).collect();
            let mut body = recover(number, &over, key).unwrap();
            body["value"] = value.clone();
            Some(body)
        };
        let (mut over, mut want) = (vec![op + 1], clash["kept"].clone());
        if clear {
            want = Value::Null;
            let done = ask(addr, EDITOR, &settling, write(op + 2, &over, &want), 200);
            head += 1;
            assert_eq!(done, json!({"rev":head}));
            over.push(op + 2);
        }
        assert_eq!(held(key), want);
        let late = write(op + 3, &over, &json!("=7"));
        over.push(op + 3);
        let newest = write(op + 4, &over, &want);
        head += 1;
        for _ in 0..2 {
            let done = ask(addr, EDITOR, &settling, newest.clone(), 200);
            assert_eq!(done, json!({"rev":head}));
            let refused = ask(addr, EDITOR, &settling, late.clone(), 409);
            assert_eq!(refused, json!({"error":"changed","rev":head}));
            assert_eq!(held(key), want);
        }
    }

    // It ends with the grant. Another one is not the one that it was written under.
    let (key, body) = last.unwrap();
    for role in ["viewer", "editor"] {
        let grant = json!({"subject":format!("user{EDITOR}"),"role":role,"expires":EXPIRES});
        http(addr, OWNER, &path("invite"), Some(grant), 200);
        let (status, error) = if role == "viewer" {
            (403, "denied")
        } else {
            (409, "changed")
        };
        let refused = ask(addr, EDITOR, &settling, Some(body.clone()), status);
        assert_eq!(refused, json!({ "error": error }));
        assert_eq!(held(&key), Value::Null);
    }
    let again = grant()["generation"].take();
    assert!(again != mine);
    let mut body = body;
    body["grant"] = again;
    ask(addr, EDITOR, &settling, Some(body), 200);
    assert_eq!(held(&key), "=8");
}

/// A document whose earlier version takes several changes to bring back. All of them are
/// written or none, and the list of versions has it even if it could not be written with them.
fn restores_whole_or_not_at_all(addr: &Server, owner: &mut Client) {
    const PART: usize = 30_000;
    let create = json!({"app":"nosos","nodes":[{"ref":"p","kind":"paragraph","text":"canary"}]});
    let created = http(addr, OWNER, "/v1/live", Some(create), 201);
    let id = response_uuid(&created, r#""id":""#);
    let path = |leaf: &str| format!("/v1/live/{id}/{leaf}");
    for (actor, role) in [(EDITOR, "editor"), (VIEWER, "viewer")] {
        let body = json!({"subject":format!("user{actor}"),"role":role,"expires":EXPIRES});
        http(addr, OWNER, &path("invite"), Some(body), 200);
    }
    let mut one = Writer::join(addr, OWNER, id, PeerId(61));
    let target = *one.engine.project().unwrap().nodes.keys().next().unwrap();
    for rev in 1..=3 {
        let text = "x".repeat(PART);
        let change = one.write(Intent::TextInsert {
            target,
            pos: 0,
            text,
        });
        assert_eq!(one.send(&change), rev);
    }
    let back = |op: u128, rev: u64, expected: u64| {
        Some(json!({"id":operation(op),"rev":rev,"expected":expected}))
    };
    let restore = path("restore");
    let done = ask(addr, EDITOR, &restore, back(30, 0, 3), 200);
    assert_eq!(done, json!({"rev":4}));
    one.follow(4);
    let text = |actor: u8| {
        let mut page = ask(addr, actor, &path("projection"), None, 200);
        let text = page["nodes"][0]["text"].take();
        (page["rev"].as_u64().unwrap(), text)
    };
    assert_eq!(text(VIEWER), (4, json!("canary")));
    let versions = || ask(addr, OWNER, &path("versions"), None, 200)["versions"].take();

    // The second of its changes cannot be written. Then the first one never was. Nobody writes
    // to another document in the meantime.
    owner
        .batch_execute(
            "CREATE FUNCTION parity_stop() RETURNS trigger LANGUAGE plpgsql AS $$
             BEGIN RAISE EXCEPTION 'stopped'; END $$;
             CREATE TRIGGER parity_stop BEFORE INSERT ON collab_changes FOR EACH ROW
             WHEN (NEW.lsn=6) EXECUTE FUNCTION parity_stop()",
        )
        .unwrap();
    let kept = versions();
    http(addr, EDITOR, &restore, back(31, 3, 4), 503);
    assert_eq!(text(VIEWER), (4, json!("canary")));
    assert_eq!(versions(), kept);
    let mut written = |table: &str| -> i64 {
        let sql = format!("SELECT count(*) FROM {table} WHERE doc_id=$1");
        owner.query_one(&sql, &[&id]).unwrap().get(0)
    };
    assert_eq!(
        (written("collab_changes"), written("collab_receipts")),
        (4, 4)
    );
    owner
        .batch_execute("DROP TRIGGER parity_stop ON collab_changes; DROP FUNCTION parity_stop()")
        .unwrap();

    // The same request again, and now all of it is there. Whoever is here gets it once.
    let done = ask(addr, EDITOR, &restore, back(31, 3, 4), 200);
    let rev = done["rev"].as_u64().unwrap();
    assert!(rev > 5, "it takes more than one change");
    one.follow(rev);
    let whole = "x".repeat(3 * PART) + "canary";
    let read = |one: &Writer| one.engine.project().unwrap().plain_text(target);
    assert!(read(&one).is_some_and(|text| text == whole));
    assert!(text(VIEWER) == (rev, json!(whole)), "another version");
    let newest = versions()[0].take();
    assert_eq!(
        (&newest["rev"], &newest["kind"], &newest["restoredFrom"]),
        (&json!(rev), &json!("restore"), &json!(3))
    );

    // The document is written and the list is not. The next one who can puts it right.
    owner
        .batch_execute(&format!(
            "CREATE FUNCTION parity_forget() RETURNS trigger LANGUAGE plpgsql SECURITY DEFINER
             SET search_path = pg_catalog, public, pg_temp AS $$
             BEGIN
                 IF (SELECT head_lsn FROM collab_rooms WHERE doc_id=NEW.doc_id)>{rev} THEN
                     RAISE EXCEPTION 'stopped';
                 END IF;
                 RETURN NEW;
             END $$;
             CREATE TRIGGER parity_forget BEFORE UPDATE OF history ON live_documents FOR EACH ROW
             EXECUTE FUNCTION parity_forget()"
        ))
        .unwrap();
    let done = ask(addr, EDITOR, &restore, back(32, 4, rev), 200);
    assert_eq!(done, json!({"rev":rev + 1}));
    assert_eq!(text(VIEWER), (rev + 1, json!("canary")));
    assert_eq!(versions()[0]["rev"], json!(rev));
    http(addr, EDITOR, &restore, back(32, 4, rev), 503);
    owner
        .batch_execute(
            "DROP TRIGGER parity_forget ON live_documents; DROP FUNCTION parity_forget()",
        )
        .unwrap();
    assert_eq!(ask(addr, EDITOR, &restore, back(32, 4, rev), 200), done);
    assert_eq!(text(VIEWER), (rev + 1, json!("canary")));
    let newest = versions()[0].take();
    assert_eq!(
        (&newest["rev"], &newest["kind"], &newest["restoredFrom"]),
        (&json!(rev + 1), &json!("restore"), &json!(4))
    );
}

/// A room is kept for a while after its last request, and its lease may end before that. The
/// next request opens it again from the log. Nobody who was connected goes on in it, and a
/// lease that somebody else has by now stays with them.
fn a_room_left_alone_outlives_its_lease(
    owner: &mut Client,
    config: &live::Config,
    db: &live::Connections,
) {
    // Only this scenario's workers see this clock. A slow database or a
    // paused worker must never turn a six-second advance into an eviction.
    static BASE: LazyLock<Instant> = LazyLock::new(Instant::now);
    static AHEAD: AtomicU64 = AtomicU64::new(0);
    let advance = |seconds| AHEAD.fetch_add(seconds, Ordering::SeqCst);
    let config = live::Config {
        now: || *BASE + Duration::from_secs(AHEAD.load(Ordering::SeqCst)),
        ..config.clone()
    };
    let server = start(config.clone(), db.clone());
    let create = json!({"app":"nosos","nodes":[{"ref":"p","kind":"paragraph","text":"canary"}]});
    let created = http(&server, OWNER, "/v1/live", Some(create), 201);
    let id = response_uuid(&created, r#""id":""#);
    let path = |leaf: &str| format!("/v1/live/{id}/{leaf}");
    let body = json!({"subject":format!("user{VIEWER}"),"role":"viewer","expires":EXPIRES});
    http(&server, OWNER, &path("invite"), Some(body), 200);
    let mut writer = Writer::join(&server, OWNER, id, PeerId(71));
    let target = *writer
        .engine
        .project()
        .unwrap()
        .nodes
        .keys()
        .next()
        .unwrap();
    let change = writer.write(Intent::TextInsert {
        target,
        pos: 0,
        text: "blue ".to_owned(),
    });
    assert_eq!(writer.send(&change), 1);
    drop(writer);
    server.stop();

    // The number of the lease, who has it, and how far the log goes.
    let lease = |owner: &mut Client| -> (i64, Option<Uuid>, i64) {
        let sql = "SELECT writer_fence,lease_owner,head_lsn FROM collab_rooms WHERE doc_id=$1";
        let row = owner.query_one(sql, &[&id]).unwrap();
        (row.get(0), row.get(1), row.get(2))
    };
    let until = |owner: &mut Client, end: &str| -> SystemTime {
        let sql = "UPDATE collab_rooms SET lease_until=now()+$2::text::interval
                   WHERE doc_id=$1 RETURNING lease_until";
        owner.query_one(sql, &[&id, &end]).unwrap().get(0)
    };
    let deadline = |owner: &mut Client| -> SystemTime {
        owner
            .query_one(
                "SELECT lease_until FROM collab_rooms WHERE doc_id=$1",
                &[&id],
            )
            .unwrap()
            .get(0)
    };
    let page = |server: &Server| {
        let mut page = ask(server, VIEWER, &path("projection"), None, 200);
        let text = page["nodes"][0]["text"].take();
        (text, page["threads"].as_array().unwrap().len())
    };

    // Nobody is connected to this one, so that there are only requests.
    until(owner, "-1 second");
    let one = start(config.clone(), db.clone());
    assert_eq!(page(&one), (json!("blue canary"), 0));
    let first = lease(owner);
    assert_eq!(first.2, 1);

    // The first request after that is answered, and what it writes is written once.
    until(owner, "-1 second");
    advance(6);
    let comment = json!({"id":operation(70),"kind":"comment","text":"note",
        "anchor":{"target":target,"start":0,"end":0}});
    let receipt = http(&one, OWNER, &path("comments"), Some(comment.clone()), 200);
    let second = lease(owner);
    assert_eq!((second.0, second.2), (first.0 + 1, 1));
    assert_ne!(second.1, first.1);
    let again = http(&one, OWNER, &path("comments"), Some(comment), 200);
    assert!(again == receipt, "comment retry changed the receipt");
    assert_eq!(page(&one), (json!("blue canary"), 1));
    // A renewal replaces the sentinel with the usual shorter lease. Skipping
    // renewal entirely would also leave the fence, owner and log unchanged.
    let sentinel = until(owner, "1 hour");
    advance(6);
    assert_eq!(page(&one), (json!("blue canary"), 1));
    assert_eq!(lease(owner), second);
    assert!(deadline(owner) < sentinel);

    // A fresh connection can reopen an idle room. An existing socket closes
    // when that lease ends and cannot take a new one.
    until(owner, "-1 second");
    advance(6);
    let (status, mut reader) = request(&one, VIEWER, &path("room"), None, "maktab.live.v1");
    assert_eq!(status, 101);
    notice(&mut reader, "ready");
    let third = lease(owner);
    assert_eq!((third.0, third.2), (first.0 + 2, 1));
    until(owner, "-1 second");
    advance(6);
    let mut closed = [0; 4];
    reader.read_exact(&mut closed).unwrap();
    assert_eq!(closed, [0x88, 2, 3, 243]);
    assert_eq!(lease(owner), third);
    assert_eq!(page(&one), (json!("blue canary"), 1));
    assert_eq!(lease(owner).0, first.0 + 3);

    // Another server has the document by now. This one does not take it back.
    until(owner, "-1 second");
    let two = start(config, db.clone());
    assert_eq!(page(&two), (json!("blue canary"), 1));
    let theirs = lease(owner);
    assert_eq!(theirs.0, first.0 + 4);
    until(owner, "1 hour");
    advance(6);
    http(&one, VIEWER, &path("projection"), None, 503);
    let (status, _) = request(&one, VIEWER, &path("room"), None, "maktab.live.v1");
    assert_eq!(status, 503);
    assert_eq!(lease(owner), theirs);
    assert_eq!(page(&two), (json!("blue canary"), 1));
    assert_eq!(lease(owner), theirs);
    drop(reader);
    one.stop();

    // Keep the database lease live so a cold open cannot look like a
    // renewal. At 14 seconds the cached owner can still renew. At exactly
    // 15 seconds since that use the room is gone and a new owner is refused.
    let sentinel = until(owner, "1 hour");
    advance(14);
    assert_eq!(page(&two), (json!("blue canary"), 1));
    assert_eq!(lease(owner), theirs);
    assert!(deadline(owner) < sentinel);
    let sentinel = until(owner, "1 hour");
    advance(15);
    http(&two, VIEWER, &path("projection"), None, 503);
    assert_eq!(lease(owner), theirs);
    assert_eq!(deadline(owner), sentinel);
    two.stop();
}

/// How the organization signs in, its audit log, and what a link is worth when only its own
/// accounts may come in. The third document is not needed any more.
fn organization_and_audit(addr: &Server, owner: &mut Client, entries: &Path) {
    const SETTINGS: &str = "/v1/live/organization";
    let assurance = |owner: &mut Client, actor: u8, level: i16| {
        let id = Uuid::from_u128(u128::from(actor));
        let sql = "UPDATE web_sessions SET assurance=$2 WHERE actor_id=$1";
        assert_eq!(owner.execute(sql, &[&id, &level]).unwrap(), 1);
    };
    for path in [SETTINGS, "/v1/audit", "/v1/live/audit"] {
        http(addr, NOBODY, path, None, 401);
        http(addr, NOBODY, &format!("{path}?tenant=1"), None, 403);
    }
    let shown = ask(addr, EDITOR, SETTINGS, None, 200);
    assert_eq!(shown, json!({"handle":"parity","admin":false}));
    http(addr, EDITOR, SETTINGS, Some(json!({"clientId":"x"})), 403);
    http(addr, EDITOR, "/v1/audit", None, 403);

    let admin = Uuid::from_u128(u128::from(OWNER));
    owner
        .execute(
            "UPDATE org_members SET role='admin' WHERE actor_id=$1",
            &[&admin],
        )
        .unwrap();
    // With a second factor only: the way on is to sign in again.
    let refused = ask(addr, OWNER, "/v1/audit", None, 403);
    assert_eq!(refused, json!({"error":"mfa"}));
    let refused = ask(addr, OWNER, SETTINGS, Some(json!({"clientId":"x"})), 403);
    assert_eq!(refused, json!({"error":"mfa"}));
    assurance(owner, OWNER, 3);
    let log = ask(addr, OWNER, "/v1/audit", None, 200);
    let records = log["records"].as_array().unwrap();
    assert_eq!(records[0]["seq"], 1);
    assert_eq!(log["head"]["seq"], records.last().unwrap()["seq"]);
    for event in ["acl_change", "revocation", "audit_read"] {
        assert!(records.iter().any(|r| r["event"] == event), "{event}");
    }
    // It tells of documents without naming one, and the hash finds the one whose id is known.
    let ids: Vec<Uuid> = owner
        .query("SELECT doc_id FROM live_documents", &[])
        .unwrap()
        .iter()
        .map(|row| row.get(0))
        .collect();
    let text = log.to_string();
    assert!(ids.iter().all(|id| !text.contains(&id.to_string())));
    let named = |id: &Uuid| {
        let hash = maktab_crypto::sha256(id.to_string().as_bytes());
        let name = Uuid::from_slice(&hash[..16]).unwrap();
        records.iter().any(|r| r["target"] == json!(name))
    };
    assert!(ids.iter().any(named));
    let last = records.last().unwrap()["seq"].as_u64().unwrap();
    let rest = ask(
        addr,
        OWNER,
        &format!("/v1/live/audit?after={last}"),
        None,
        200,
    );
    assert_eq!(rest["records"].as_array().unwrap().len(), 1);

    // An admin sees the settings. Only whoever runs the service names the provider.
    let shown = ask(addr, OWNER, SETTINGS, None, 200);
    assert_eq!(
        shown,
        json!({"handle":"parity","issuer":null,"clientId":null,"domains":null,
            "admins":["user11"],"enabled":false,"secret":false,"mfa":true,"admin":true})
    );
    let settings = json!({"handle":"parity","issuer":PROVIDER,"clientId":"maktab"});
    let refused = ask(addr, OWNER, SETTINGS, Some(settings), 403);
    assert_eq!(refused, json!({"error":"operator","field":"issuer"}));
    // The commenter runs the service.
    let shown = ask(addr, COMMENTER, SETTINGS, None, 200);
    assert_eq!(shown, json!({"handle":null,"operator":true,"mfa":false}));
    let asked = format!("{SETTINGS}?handle=parity");
    http(addr, COMMENTER, &asked, None, 403);
    assurance(owner, COMMENTER, 3);
    assert_eq!(ask(addr, COMMENTER, &asked, None, 200)["operator"], true);
    http(
        addr,
        COMMENTER,
        &format!("{SETTINGS}?handle=other"),
        None,
        404,
    );
    http(addr, OWNER, &format!("{SETTINGS}?handle=other"), None, 403);
    for (change, status, field) in [
        (json!({"issuer":"http://login.example.org"}), 400, "issuer"),
        (
            json!({"issuer":"https://auth.qa.hamzalabs.dev"}),
            400,
            "issuer",
        ),
        (json!({"clientId":""}), 400, "clientId"),
        (json!({"domains":["example"]}), 400, "domains"),
        (json!({"admins":["user12"]}), 400, "admins"),
        (json!({"enabled":true}), 409, "enabled"),
        // Nothing answers there, so there is nobody to sign in with.
        (
            json!({"issuer":"https://login.invalid/tenant"}),
            422,
            "issuer",
        ),
    ] {
        let mut body = json!({"handle":"parity","issuer":PROVIDER,"clientId":"maktab"});
        for (key, value) in change.as_object().unwrap() {
            body[key] = value.clone();
        }
        let refused = ask(addr, COMMENTER, SETTINGS, Some(body), status);
        assert_eq!(refused["field"], field, "{change}");
    }
    http(addr, COMMENTER, SETTINGS, Some(json!({"secret":"x"})), 400);

    let tenant = Uuid::from_u128(1);
    owner
        .execute(
            "INSERT INTO organization_logins(tenant_id,issuer,client_id,enabled)
             VALUES ($1,$2,'maktab',false)",
            &[&tenant, &PROVIDER],
        )
        .unwrap();
    let change = json!({"clientId":"next","domains":["EXAMPLE.org"],"admins":["user11"]});
    let saved = ask(addr, OWNER, SETTINGS, Some(change), 200);
    assert_eq!(
        (&saved["clientId"], &saved["issuer"]),
        (&json!("next"), &json!(PROVIDER))
    );
    assert_eq!(saved["domains"], json!(["example.org"]));
    assert_eq!(ask(addr, OWNER, SETTINGS, None, 200), saved);

    // Signing in. What comes back without a beginning ends there, and so does its cookie.
    http(addr, NOBODY, "/v1/live/login?org=parity", None, 403);
    http(addr, NOBODY, "/v1/live/login?org=other", None, 403);
    http(addr, NOBODY, "/v1/live/login?next=x", None, 403);
    for query in ["", "?state=x&code=y", "?error=access_denied"] {
        let path = format!("/v1/live/callback{query}");
        let (status, head, _) = talk(addr, NOBODY, &path, None, "");
        assert_eq!(status, 400);
        let head = head.to_ascii_lowercase();
        assert!(head.contains("set-cookie: __host-maktab_login=;") && head.contains("max-age=0"));
    }

    // A link leads anybody to a document until the organization signs in by itself.
    let create = json!({"app":"nosos","nodes":[{"ref":"p","kind":"paragraph","text":"x"}]});
    let created = http(addr, OWNER, "/v1/live", Some(create), 201);
    let id = response_uuid(&created, r#""id":""#);
    let body = Some(json!({"expires":EXPIRES}));
    let link = ask(addr, OWNER, &format!("/v1/live/{id}/link"), body, 200);
    let url = link["url"].as_str().unwrap();
    let share = format!("/s/{}", url.rsplit('/').next().unwrap());
    let enter = |actor: u8| {
        let (status, head, _) = talk(addr, actor, &share, Some(json!({})), "");
        (status, head.contains("__Host-live_"))
    };
    assert_eq!(enter(NOBODY), (200, true));
    let enabled = |owner: &mut Client, value: bool| {
        owner
            .execute("UPDATE organization_logins SET enabled=$1", &[&value])
            .unwrap();
    };
    enabled(owner, true);
    // Neither strangers nor accounts from elsewhere get in, nor any proof that they were here.
    assert_eq!(enter(NOBODY), (403, false));
    assert_eq!(enter(VIEWER), (403, false));
    let room = format!("/v1/live/{id}/room");
    http(addr, VIEWER, &room, None, 403);
    assert_eq!(enter(EMPLOYEE), (200, false));
    let came = ask(addr, EMPLOYEE, &room, None, 200);
    assert_eq!(
        (&came["role"], &came["account"]),
        (&json!("viewer"), &json!(true))
    );

    // Switched off, all sessions of before end. Not without an entry of it outside the
    // database, nor without a record of it in the log, and neither says so of what failed.
    let state = |owner: &mut Client| -> (bool, i64, i64) {
        let row = owner
            .query_one(
                "SELECT o.enabled,b.binding_ver,(SELECT count(*) FROM audit_entries
                    WHERE event_code='binding' AND outcome='success')
                 FROM organization_logins o JOIN org_identity_bindings b USING (tenant_id)",
                &[],
            )
            .unwrap();
        (row.get(0), row.get(1), row.get(2))
    };
    let kept = || std::fs::read_dir(entries).unwrap().count();
    let off = || Some(json!({"enabled":false}));
    let before = state(owner);
    assert_eq!((before.0, before.1, kept()), (true, 1, 0));
    let away = entries.with_file_name("away");
    std::fs::rename(entries, &away).unwrap();
    http(addr, COMMENTER, SETTINGS, off(), 503);
    std::fs::rename(&away, entries).unwrap();
    assert_eq!((state(owner), kept()), (before, 0));
    for (written, table) in [
        ("UPDATE", "organization_logins"),
        ("INSERT", "audit_entries"),
    ] {
        owner
            .batch_execute(&format!(
                "CREATE FUNCTION parity_stop() RETURNS trigger LANGUAGE plpgsql AS $$
                 BEGIN RAISE EXCEPTION 'stopped'; END $$;
                 CREATE TRIGGER parity_stop BEFORE {written} ON {table} FOR EACH ROW
                 EXECUTE FUNCTION parity_stop()"
            ))
            .unwrap();
        http(addr, COMMENTER, SETTINGS, off(), 503);
        owner
            .batch_execute(&format!(
                "DROP TRIGGER parity_stop ON {table}; DROP FUNCTION parity_stop()"
            ))
            .unwrap();
        assert_eq!((state(owner), kept()), (before, 0), "{table}");
    }
    let saved = ask(addr, COMMENTER, SETTINGS, off(), 200);
    assert_eq!(saved["enabled"], false);
    assert_eq!((state(owner), kept()), ((false, 2, before.2 + 1), 1));
    // The record names who did it, and the entry it goes with.
    let entry = std::fs::read_dir(entries).unwrap().next().unwrap();
    let entry = entry.unwrap().file_name().into_string().unwrap();
    let recorded: i64 = owner
        .query_one(
            "SELECT count(*) FROM audit_entries WHERE event_code='binding' AND region='eu'
             AND actor_id=$1 AND target_id=$2 AND op_id=$3",
            &[
                &Uuid::from_u128(u128::from(COMMENTER)),
                &Uuid::nil(),
                &Uuid::parse_str(&entry).unwrap(),
            ],
        )
        .unwrap()
        .get(0);
    assert_eq!(recorded, 1);
    http(addr, COMMENTER, SETTINGS, None, 401);

    // A restore brings back the binding and a provider that signs people in, and nobody has
    // told the server. The entry ends the sessions of then once more.
    owner
        .batch_execute(
            "UPDATE org_identity_bindings SET binding_ver=1;
             UPDATE organization_logins SET binding_ver=0,enabled=true;
             DELETE FROM auth_ledger_applied",
        )
        .unwrap();
    http(addr, EMPLOYEE, &room, None, 403);
    http(addr, COMMENTER, SETTINGS, None, 401);
    assert_eq!(state(owner).1, 2);
    // The settings are from before as well. Until an operator has seen to them the shared
    // sign-in stays closed too, even if they say that it is open.
    owner
        .batch_execute("UPDATE web_sessions SET binding_ver=2")
        .unwrap();
    enabled(owner, false);
    assert_eq!(enter(NOBODY), (403, false));
    let refused = ask(addr, OWNER, SETTINGS, Some(json!({"clientId":"x"})), 403);
    assert_eq!(refused, json!({"error":"operator","field":"issuer"}));
    http(addr, COMMENTER, SETTINGS, off(), 200);
    assert_eq!((state(owner), kept()), ((false, 2, before.2 + 2), 1));
    assert_eq!(enter(NOBODY), (200, true));
    http(addr, EMPLOYEE, &room, None, 403);
}

/// A database that comes back from a backup is brought up to the ledger as the server starts,
/// and until then nobody gets in.
fn restores_are_reconciled_at_startup(
    config: &live::Config,
    db: &live::Connections,
    owner: &mut Client,
    entries: &Path,
) {
    // Whether it is fenced, the version of the binding, and the sessions that are left.
    let state = |owner: &mut Client| -> (bool, i64, i64) {
        let row = owner
            .query_one(
                "SELECT reconcile_pending,(SELECT binding_ver FROM org_identity_bindings),
                    (SELECT count(*) FROM web_sessions WHERE revoked_at IS NULL)
                 FROM auth_restore_state",
                &[],
            )
            .unwrap();
        (row.get(0), row.get(1), row.get(2))
    };
    let (_, version, sessions) = state(owner);
    assert!(version > 1 && sessions > 0);

    // Nobody noticed the restore. What the database lacks is made again before anybody asks.
    owner
        .batch_execute(
            "UPDATE org_identity_bindings SET binding_ver=1;
             UPDATE web_sessions SET binding_ver=1;
             DELETE FROM auth_ledger_applied",
        )
        .unwrap();
    let server = start(config.clone(), db.clone());
    let deadline = Instant::now() + Duration::from_secs(10);
    while state(owner) != (false, version, sessions) {
        assert!(Instant::now() < deadline, "not reconciled at startup");
        std::thread::sleep(Duration::from_millis(25));
    }
    http(&server, OWNER, "/v1/live", None, 401);
    server.stop();

    // The restore was noticed, and the database is fenced. Neither a server without the login
    // for it nor one without the ledger can say what it lacks, so both stay closed.
    owner
        .batch_execute(&format!(
            "UPDATE auth_restore_state SET reconcile_pending=true;
             UPDATE web_sessions SET binding_ver={version}"
        ))
        .unwrap();
    let all = db.clone();
    let less: live::Connections = Arc::new(move |role| {
        let known = role != IDENTITY_RESTORE_SERVICE_ROLE;
        known.then(|| all(role)).flatten()
    });
    let server = start(config.clone(), less);
    http(&server, OWNER, "/v1/live", None, 503);
    server.stop();
    let away = entries.with_file_name("away");
    std::fs::rename(entries, &away).unwrap();
    let server = start(config.clone(), db.clone());
    http(&server, OWNER, "/v1/live", None, 503);
    assert_eq!(state(owner), (true, version, sessions));
    // With the ledger the same server goes on. Everybody signs in again.
    std::fs::rename(&away, entries).unwrap();
    http(&server, OWNER, "/v1/live", None, 401);
    assert_eq!(state(owner), (false, version, 0));
    server.stop();
}

fn fixture() -> Value {
    serde_json::from_str(include_str!("live_parity.json")).unwrap()
}

fn hello() -> FrameBody {
    hello_as(PeerId(31))
}

fn hello_as(peer: PeerId) -> FrameBody {
    FrameBody::Hello(HelloPayload {
        codec: Codec::LoroV1,
        schema: 1,
        peer,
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
        AUDIT_SIGNER_SERVICE_ROLE,
        IDENTITY_RESTORE_SERVICE_ROLE,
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
    for n in [OWNER, EDITOR, VIEWER, COMMENTER, EMPLOYEE] {
        let actor = Uuid::from_u128(u128::from(n));
        let issuer = if n == EMPLOYEE {
            PROVIDER
        } else {
            "https://auth.qa.hamzalabs.dev"
        };
        owner.batch_execute(&format!("INSERT INTO identities(id,iss,sub) VALUES ('{actor}','{issuer}','user{n}');
 INSERT INTO org_members(tenant_id,actor_id,role,status) VALUES ('{tenant}','{actor}','member','active');
 INSERT INTO workspace_members(tenant_id,workspace_id,principal_id,kind) VALUES ('{tenant}','{workspace}','{actor}','member')")).unwrap();
        let mac = keys.mac(KeyPurpose::SessionHandle, &[&[n; 32]]);
        owner.execute("INSERT INTO web_sessions(handle_mac,session_id,tenant_id,actor_id,issuer,sid_mac,csrf_mac,assurance,auth_time,binding_ver,idle_until,absolute_until)
 VALUES ($1,$2,$3,$4,$5,$1,$1,2,now(),1,now()+interval '30 minutes',now()+interval '1 hour')",&[&mac.as_bytes().as_slice(),&Uuid::from_u128(100+u128::from(n)),&tenant,&actor,&issuer]).unwrap();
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
        operators: vec![format!("user{COMMENTER}")],
        organization_secret: None,
        now: Instant::now,
    };
    let server = start(config.clone(), db.clone());
    let addr = &server;
    let create = json!({"app":"nosos","nodes":[{"ref":"p","kind":"paragraph","text":"canary"}]});
    // A ledger that is not mounted is not an empty one.
    http(addr, OWNER, "/v1/live", Some(create.clone()), 503);
    let entries = dir.path().join("identity-revocations");
    std::fs::create_dir(&entries).unwrap();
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
    let connect = |addr: &Server| {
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
    server.stop();
    // Simulate the previous writer's lease expiring after a crash.
    owner
        .batch_execute("UPDATE collab_rooms SET lease_until=now()-interval '1 second'")
        .unwrap();
    let server = start(config.clone(), db.clone());
    let addr = &server;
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
    grants_versions_and_mentions(addr);
    cells_written_at_once(addr, &mut owner);
    drafts_belong_to_one_grant(addr, dir.path());
    drafts_end_when_a_grant_runs_out(addr, dir.path(), &mut owner);
    drafts_need_an_unbroken_right(addr, dir.path(), &mut owner);
    drafts_of_a_suspended_account_count_for_nobody(addr, dir.path(), &mut owner);
    restores_whole_or_not_at_all(addr, &mut owner);
    a_room_left_alone_outlives_its_lease(&mut owner, &config, &db);
    namesakes_are_separate(addr, &mut owner, &config.keys);
    organization_and_audit(addr, &mut owner, &entries);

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
    server.stop();
    // A DB restore can lose the stop and its receipt but not the independent ledger.
    owner
        .batch_execute(
            "DELETE FROM drive_ledger_applied;
        UPDATE drive_items SET trashed_at=NULL,purge_after=NULL WHERE trashed_at IS NOT NULL",
        )
        .unwrap();
    let server = start(config.clone(), db.clone());
    http(&server, OWNER, &path("room"), None, 503);
    assert!(owner
        .query_one("SELECT reconcile_pending FROM workspaces", &[])
        .unwrap()
        .get::<_, bool>(0));
    server.stop();
    restores_are_reconciled_at_startup(&config, &db, &mut owner, &entries);
    drop(owner);
    drop_database(&mut admin);
}
