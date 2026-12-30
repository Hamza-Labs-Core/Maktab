//! Immutable encrypted checkpoints, browser genesis and current-only output.
use super::*;
use collab::{
    CheckpointBlobStore, CheckpointCutKind, CheckpointDownloadRequest, CollabPayloadKind, RoomRow,
};
use maktab_collab::{
    adapters::live::project, engine::EngineConfig, identity::mint_entity_id, open_engine,
};
use maktab_protocol::collab::{ActionSource, Codec, CollabError, Cut, Digest, Intent, LocalOrigin};
use std::{fs, io::Write};

pub(super) struct Files(pub PathBuf);
impl Files {
    fn path(&self, handle: &str) -> PathBuf {
        self.0.join(hex(&sha256(handle.as_bytes())))
    }
}
impl CheckpointBlobStore for Files {
    fn put_immutable(&self, handle: &str, bytes: &[u8]) -> std::result::Result<(), CollabError> {
        let path = self.path(handle);
        let temp = self.0.join(
            uuid()
                .map_err(|_| CollabError::EntropyUnavailable)?
                .to_string(),
        );
        let mut file = fs::File::create_new(&temp).map_err(|_| CollabError::StorageFailed)?;
        let put = file
            .write_all(bytes)
            .and_then(|()| file.sync_all())
            .and_then(|()| fs::hard_link(&temp, &path));
        drop(file);
        let _ = fs::remove_file(&temp);
        if put.is_err() && self.get(handle)?.as_deref() != Some(bytes) {
            return Err(CollabError::StorageFailed);
        }
        #[cfg(unix)]
        fs::File::open(&self.0)
            .and_then(|dir| dir.sync_all())
            .map_err(|_| CollabError::StorageFailed)?;
        Ok(())
    }
    fn get(&self, handle: &str) -> std::result::Result<Option<Vec<u8>>, CollabError> {
        match fs::read(self.path(handle)) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            _ => Err(CollabError::StorageFailed),
        }
    }
    fn delete_staged(&self, handle: &str) -> std::result::Result<(), CollabError> {
        match fs::remove_file(self.path(handle)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(CollabError::StorageFailed),
            _ => Ok(()),
        }
    }
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Source {
    app: Surface,
    revision: Option<String>,
    nodes: Vec<Node>,
}
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Node {
    #[serde(rename = "ref")]
    reference: String,
    parent: Option<String>,
    kind: String,
    #[serde(default)]
    attrs: BTreeMap<String, String>,
    #[serde(default)]
    text: String,
    #[serde(default)]
    runs: Vec<maktab_collab::semantic::RichTextRun>,
}

pub(super) fn surface(doc: &SemanticDoc) -> Result<Surface> {
    let name = doc.metadata.get("app").ok_or(INVALID)?;
    Surface::ALL
        .into_iter()
        .find(|s| s.name() == name)
        .ok_or(INVALID)
}

pub(super) fn validate(doc: &SemanticDoc, limit: usize) -> std::result::Result<(), WireErrorCode> {
    let app = surface(doc).map_err(|_| WireErrorCode::Protected)?;
    let mut size = 0;
    let mut cells = 0;
    for node in project(app, doc) {
        let n = &doc.nodes[&node.target];
        let parent = n
            .parent
            .and_then(|p| doc.nodes.get(&p))
            .map_or("", |n| n.node_kind.as_str());
        if !matches!(
            (app, parent, n.node_kind.as_str()),
            (Surface::Nosos, "", "paragraph" | "table")
                | (Surface::Nosos, "table", "cell")
                | (Surface::Jadawel, "", "sheet")
                | (Surface::Shara2e7, "", "slide")
                | (Surface::Shara2e7, "slide", "shape")
                | (Surface::Rosoom, "", "page")
                | (Surface::Rosoom, "page", "node" | "connector")
                | (Surface::Wathaeq, "", "page")
                | (Surface::Wathaeq, "page", "highlight" | "note" | "comment")
        ) {
            return Err(WireErrorCode::Protected);
        }
        size += node.text.len();
        for (k, v) in &n.attrs {
            if app == Surface::Jadawel && k.starts_with("c:") {
                cells += 1;
            } else if !matches!(
                k.as_str(),
                "ref"
                    | "name"
                    | "dir"
                    | "align"
                    | "style"
                    | "list"
                    | "row"
                    | "col"
                    | "hidden"
                    | "shape"
                    | "line"
                    | "route"
                    | "at"
                    | "size"
                    | "angle"
                    | "fill"
                    | "stroke"
                    | "color"
                    | "from"
                    | "to"
                    | "areas"
            ) {
                return Err(WireErrorCode::Protected);
            }
            size += k.len() + v.len();
        }
    }
    if size > limit.min(25_000_000) || cells > 100_000 || doc.nodes.len() > 50_000 {
        return Err(WireErrorCode::BudgetExceeded);
    }
    Ok(())
}

impl Store {
    pub(super) fn create(&self, actor: ActorId, bytes: &[u8]) -> Result<Response> {
        let Source {
            app,
            nodes,
            revision,
        } = serde_json::from_slice(bytes).map_err(|_| INVALID)?;
        if nodes.is_empty()
            || nodes.len() > 50_000
            || revision
                .as_ref()
                .is_some_and(|s| s.len() != 64 || !s.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            return Err(INVALID);
        }
        let scope = self.scope(uuid()?);
        let doc_id = scope.doc_id;
        let manifest = Digest(sha256(bytes));
        let peer = PeerId(1);
        let codec = Codec::LoroV1;
        let mut engine = open_engine(
            EngineConfig {
                doc_id,
                codec,
                schema: 1,
                epoch: 1,
                peer,
                manifest,
            },
            CAPS,
        )
        .map_err(|_| BUSY)?;
        let origin = LocalOrigin {
            doc_id,
            account_id: actor,
            peer,
            action_group: uuid()?,
            source: ActionSource::Import,
            role: DocumentRole::Owner,
        };
        let mut apply = |intent| {
            engine
                .transact(origin, intent)
                .map(|_| ())
                .map_err(|_| INVALID)
        };
        apply(Intent::SetMetadata {
            key: "app".into(),
            value: Some(app.name().into()),
        })?;
        if let Some(revision) = revision {
            apply(Intent::SetMetadata {
                key: "revision".into(),
                value: Some(revision),
            })?;
        }
        let mut ids = BTreeMap::new();
        for node in &nodes {
            if node.reference.is_empty()
                || ids
                    .insert(
                        node.reference.clone(),
                        mint_entity_id(doc_id, manifest, &node.reference),
                    )
                    .is_some()
            {
                return Err(INVALID);
            }
        }
        let mut placed = BTreeSet::new();
        for mut node in nodes {
            let id = ids[&node.reference];
            let parent = match node.parent {
                Some(p) if placed.contains(&p) => Some(ids[&p]),
                Some(_) => return Err(INVALID),
                None => None,
            };
            placed.insert(node.reference.clone());
            node.attrs.insert("ref".into(), node.reference);
            for k in ["from", "to"] {
                if let Some(v) = node.attrs.get_mut(k) {
                    if let Some(end) = ids.get(v) {
                        *v = end.0.to_string();
                    }
                }
            }
            apply(Intent::CreateNode {
                id,
                parent,
                index: None,
                node_kind: node.kind,
                attrs: node.attrs,
            })?;
            if !node.text.is_empty() {
                apply(Intent::TextInsert {
                    target: id,
                    pos: 0,
                    text: node.text,
                })?;
            }
            let mut start = 0;
            for run in node.runs {
                let end = start + run.text.chars().count() as u32;
                for (key, value) in run.marks {
                    apply(Intent::TextMark {
                        target: id,
                        start,
                        end,
                        key,
                        value,
                    })?;
                }
                start = end;
            }
        }
        validate(&engine.project().map_err(|_| INVALID)?, 25_000_000).map_err(|e| {
            if e == WireErrorCode::BudgetExceeded {
                LIMIT
            } else {
                INVALID
            }
        })?;
        let cp = engine.checkpoint(Cut::Full).map_err(|_| BUSY)?;
        let cp_id = uuid()?;
        let record = self.drive(actor, |tx| {
            if !tx.live_create(doc_id.0, actor, app.name(), &manifest.0, bytes.len() as i64)? {
                return Err(LIMIT);
            }
            collab::upload_and_verify_checkpoint(
                &Files(self.cfg.root.clone()),
                &self.cfg.key,
                &OsRandom,
                scope,
                cp_id,
                0,
                &cp,
                BTreeMap::new(),
                CheckpointCutKind::Full,
            )
            .map_err(|_| BUSY)
        })?;
        let mut conn = self.client(db::COLLAB_SERVICE_ROLE)?;
        let sealed = collab::seal_collab_payload(
            &self.cfg.key,
            &OsRandom,
            scope.tenant_id,
            scope.workspace_id,
            doc_id,
            1,
            1,
            CollabPayloadKind::GenesisManifest,
            bytes,
        )
        .map_err(|_| BUSY)?;
        let mut tx = conn.transaction()?;
        tx.batch_execute(db::BEGIN_COLLAB_TRANSACTION_SQL)?;
        tx.query_one("SELECT set_config('maktab.tenant_id',$1,true), set_config('maktab.workspace_id',$2,true),set_config('maktab.region',$3,true)",
            &[&scope.tenant_id.0.to_string(),&scope.workspace_id.0.to_string(),&scope.region.as_str()])?;
        tx.execute("INSERT INTO collab_manifests(tenant_id,workspace_id,doc_id,manifest_digest,live_digest,manifest_ver,baseline_digest,manifest_json,dek_id,encrypted_manifest)
            VALUES($1,$2,$3,$4,$4,1,$5,'{\"sealed\":true,\"version\":1}',$6,$7)",
            &[&scope.tenant_id.0,&scope.workspace_id.0,&doc_id.0,&manifest.0.as_slice(),&record.digest.0.as_slice(),&self.cfg.key.dek_id.0,&sealed])?;
        tx.commit()?;
        let wal = PostgresRoomWalStore::new(conn);
        wal.create_room(
            RoomRow {
                scope,
                codec,
                schema: 1,
                epoch: 1,
                head_lsn: 0,
                floor_lsn: 0,
                checkpoint_id: Some(cp_id),
                prev_checkpoint_id: None,
                manifest_digest: manifest,
                acl_generation: 1,
                restore_generation: Uuid::nil(),
                policy_rev: 1,
                writer_fence: 0,
                lease_owner: None,
                lease_until_ms: None,
                restore_fenced: false,
                is_vault: false,
                trashed: false,
            },
            record,
        )?;
        Ok(json_reply(201, json!({"id":doc_id.0})))
    }
}

pub(super) fn download(actor: &Actor, session: &AuthenticatedSession) -> Result<Response> {
    let row = actor.wal().load_room(session.scope)?.ok_or(DENIED)?;
    collab::authorize_session_for_room_at(session, &row, true, Some(SystemClock.now_ms()))?;
    let record = actor.active_checkpoint_record();
    let download = collab::serve_authenticated_checkpoint_download(
        &CheckpointDownloadRequest {
            scope: row.scope,
            request_region: session.request_region,
            checkpoint_id: record.checkpoint_id,
            expected_epoch: row.epoch,
            expected_codec: row.codec,
            expected_manifest: row.manifest_digest,
            expected_acl_generation: session.acl_generation,
            expected_restore_generation: session.restore_generation,
            current_acl_generation: row.acl_generation,
            current_restore_generation: row.restore_generation,
            restore_fenced: row.restore_fenced,
            tile_only: session.tile_only,
        },
        record,
        actor.blobs(),
        actor.cipher_key(),
        CAPS,
    )?;
    Ok(reply(
        200,
        "application/octet-stream",
        download.checkpoint.snapshot,
    ))
}

// Only reachable nodes and current runs enter the wire view. No checkpoint,
// operation, private view, detached text or arbitrary metadata is serialized.
pub(super) fn projection(
    doc: &SemanticDoc,
    role: DocumentRole,
    rev: u64,
    threads: Value,
) -> Result<Value> {
    let app = surface(doc)?;
    let mut visible = project(app, doc);
    visible.sort_by_key(|v| (v.parent, v.order));
    let mut last = BTreeMap::new();
    let mut nodes = Vec::new();
    for v in visible {
        let n = &doc.nodes[&v.target];
        let after = last.insert(v.parent, v.target);
        let mut node = json!({"id":v.target,"parent":v.parent,"after":after,"kind":n.node_kind,"attrs":n.attrs,"text":v.text});
        if let Some(runs) = doc
            .texts
            .get(&v.target)
            .filter(|runs| runs.iter().any(|r| !r.marks.is_empty()))
        {
            node["runs"] = json!(runs);
        }
        nodes.push(node);
    }
    let mut out = json!({"app":app,"rev":rev,"role":role,"nodes":nodes,"threads":threads});
    if let Some(revision) = doc.metadata.get("revision") {
        out["revision"] = json!(revision);
    }
    Ok(out)
}
