//! History against the real regional role, with a deterministic sealed-room adapter.
#![cfg(not(target_arch = "wasm32"))]
#[path = "support/share_db.rs"]
mod share_db;
use maktab_collab::diff::{Entry, Projection};
use maktab_crypto::{blob::WorkspaceBlobKeys, OsRandom, SecretBytes};
use maktab_protocol::{
    auth::AuthEnvironment,
    drive::{DriveErrorCode, DriveScope},
    history::{Head, Locator, Page},
    ActorId,
};
use maktab_server::{
    drive::{
        history::{handle_history, History, HistoryAdapter, Staged},
        pg::PgDriveTx,
        DriveError, DriveItemRow, VersionRow,
    },
    http::{origin::RegionalSite, Method, RequestHead},
};
use share_db::World;
use std::cell::Cell;
use uuid::Uuid;

struct Room(Cell<i64>);
impl HistoryAdapter for Room {
    fn policy(
        &self,
        _: &mut PgDriveTx<'_>,
        _: ActorId,
        _: &DriveItemRow,
        restore: bool,
    ) -> Result<i64, DriveError> {
        if restore && self.0.get() < 0 {
            return Err(DriveErrorCode::Forbidden.into());
        }
        Ok(self.0.get())
    }
    fn readable(
        &self,
        _: &mut PgDriveTx<'_>,
        _: ActorId,
        _: &VersionRow,
    ) -> Result<(), DriveError> {
        Ok(())
    }
    fn preview(&self, _: DriveScope, _: ActorId, _: &VersionRow) -> Result<Vec<u8>, DriveError> {
        Ok(vec![])
    }
    fn stage(
        &self,
        _: &mut PgDriveTx<'_>,
        _: ActorId,
        _: &DriveItemRow,
        source: Option<&VersionRow>,
        _: &[u8],
    ) -> Result<Staged, DriveError> {
        // No live edits. Let History::append check the persisted head frontier.
        let mut published = source.unwrap().clone();
        published.frontier = vec![2];
        Ok(Staged {
            dirty: None,
            published,
        })
    }
    fn projection(
        &self,
        _: DriveScope,
        _: ActorId,
        v: &VersionRow,
        _: i64,
    ) -> Result<Projection, DriveError> {
        Ok(Projection {
            entries: (1..=101)
                .map(|i| Entry {
                    locator: Locator {
                        entity: Uuid::from_u128(i),
                        address: None,
                    },
                    parent: None,
                    value: Some(format!("canary {}", v.seq)),
                    formula: None,
                    format: None,
                    structure: None,
                    unavailable: false,
                    author: Some(v.author_id),
                })
                .collect(),
            incomplete: false,
        })
    }
}
#[test]
fn restore_is_append_only_and_pages_reauthorize() {
    let Some(w) = World::new("history") else {
        return;
    };
    let item = w.file(w.root, "history");
    let a = w.add_version(item);
    let _b = w.add_version(item);
    let c = w.add_version(item);
    let foreign = w.add_version(w.file(w.root, "other"));
    let actor = w.owner.actor_id;
    let keys = WorkspaceBlobKeys::derive_from_regional_root(
        w.sc.region,
        w.sc.tenant_id,
        w.sc.workspace_id,
        &SecretBytes::new(vec![42; 32]),
    )
    .unwrap();
    let room = Room(Cell::new(1));
    let history = History {
        acl: &w.authority,
        keys: &keys,
        rng: &OsRandom,
        adapter: &room,
    };
    let site = RegionalSite::new(AuthEnvironment::Production, w.sc.region).unwrap();
    let request = |method, path: &str| {
        RequestHead::new(
            method,
            format!(
                "/v1/workspaces/{}/items/{}/{path}",
                w.sc.workspace_id.0, item.0
            ),
        )
        .with_header("host", site.host())
        .with_header("origin", site.origin())
        .with_header("idempotency-key", w.fresh().to_string())
    };
    let send = |head: &RequestHead, body: &[u8]| {
        let (mut client, login) = w.db.connect_app();
        let tx = PgDriveTx::begin_as(&mut client, &login, w.sc, actor).unwrap();
        handle_history(&history, tx, &site, actor, head, body)
            .map(|(_, b)| b)
            .map_err(|(h, _)| h.status)
    };
    let mut db = w.db.connect_superuser();
    let revision: i64 = db
        .query_one(
            "SELECT revision FROM drive_items WHERE item_id=$1",
            &[&item.0],
        )
        .unwrap()
        .get(0);
    // Uploads cannot attest to a collaboration position. Preview the committed
    // head rather than trusting the frontier submitted by the upload fixture.
    let preview = request(Method::Get, &format!("versions/{}", c.0));
    let current: serde_json::Value = serde_json::from_slice(&send(&preview, b"").unwrap()).unwrap();
    assert_eq!(current["frontier"], serde_json::json!([]));
    let restore = || {
        request(Method::Post, &format!("versions/{}/restore", a.0))
            .with_header("if-match", format!("\"{revision}\""))
    };
    let stale = br#"{"expected_epoch":1,"expected_frontier":[1]}"#;
    assert_eq!(send(&restore(), stale), Err(409));

    let post = restore();
    let body = br#"{"expected_epoch":1,"expected_frontier":[]}"#;
    room.0.set(-1);
    assert_eq!(send(&post, body), Err(403));
    room.0.set(1);
    let bytes = send(&post, body).unwrap();
    assert_eq!(send(&post, body).unwrap(), bytes);
    let d: Head = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(
        (d.parent, d.restored_from, d.doc_epoch.0),
        (Some(c), Some(a), 1)
    );
    assert_ne!(d.head, a);
    let row=db.query_one("SELECT d.seq,d.original=a.original FROM versions d JOIN versions a ON a.version_id=d.restored_from WHERE d.version_id=$1",&[&d.head.0]).unwrap();
    assert_eq!(row.get::<_, i64>(0), 4);
    assert!(row.get::<_, bool>(1));
    let compare = request(Method::Post, "comparisons");
    let pair = |target| serde_json::to_vec(&serde_json::json!({"base":a,"target":target})).unwrap();
    assert_eq!(send(&compare, &pair(foreign)), Err(404));
    let response: serde_json::Value =
        serde_json::from_slice(&send(&compare, &pair(c)).unwrap()).unwrap();
    let id: Uuid = serde_json::from_value(response["comparison"].clone()).unwrap();
    let first = request(Method::Get, &format!("comparisons/{id}?mode=inline"));
    let queued: serde_json::Value = serde_json::from_slice(&send(&first, b"").unwrap()).unwrap();
    assert_eq!(
        queued,
        serde_json::json!({"comparison": id, "state": "queued"})
    );
    let (mut client, login) = w.db.connect_app();
    history
        .compute(&mut client, &login, w.sc, (actor, item, id))
        .unwrap();
    let page: Page = serde_json::from_slice(&send(&first, b"").unwrap()).unwrap();
    assert_eq!(page.hunks.len(), 100);
    let next = request(
        Method::Get,
        &format!(
            "comparisons/{id}?mode=side_by_side&cursor={}",
            page.next.unwrap()
        ),
    );
    let last: Page = serde_json::from_slice(&send(&next, b"").unwrap()).unwrap();
    assert_eq!(last.hunks.len(), 1);
    let forged = request(
        Method::Get,
        &format!("comparisons/{id}?mode=inline&cursor={}", "A".repeat(48)),
    );
    assert!(send(&forged, b"").is_err());
    let cipher: Vec<u8> = db
        .query_one(
            "SELECT result_cipher FROM comparisons WHERE comparison_id=$1",
            &[&id],
        )
        .unwrap()
        .get(0);
    assert!(!cipher.windows(6).any(|w| w == b"canary"));
    room.0.set(2);
    assert_eq!(send(&next, b""), Err(404));
    room.0.set(1);
    let cancel = request(Method::Delete, &format!("comparisons/{id}"));
    assert!(send(&cancel, b"").unwrap().is_empty());
    assert_eq!(send(&first, b""), Err(404));

    // The failed attempts and idempotent replay must not append audit records.
    let actions: Vec<String> = db
        .query(
            "SELECT event_code FROM drive_audit_events
              WHERE tenant_id=$1 AND workspace_id=$2 AND doc_id=$3 AND actor_id=$4
                AND event_code IN ('version_restore', 'diff_queued', 'diff_cancelled')
              ORDER BY seq",
            &[&w.sc.tenant_id.0, &w.sc.workspace_id.0, &item.0, &actor.0],
        )
        .unwrap()
        .into_iter()
        .map(|row| row.get(0))
        .collect();
    assert_eq!(
        actions,
        ["version_restore", "diff_queued", "diff_cancelled"]
    );
}
