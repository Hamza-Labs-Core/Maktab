# Epic 5 · Local-first collaboration and Office parity

> **Changed 2026-12-25 — [design 09](09-document-history-and-agents-design.md), section 1.** Log rows are pruned only after they are in a verified pack, stored history is never cut, comments are log entries outside the engine, and viewers never receive a shallow export.

**Status** Proposed implementation contract for `maktab-collab`. The [master specification](../spec/00-master-platform-spec.md), [residency rules](../spec/01-ksa-me-residency-compliance.md) and [parity specification, Part A](../spec/02-collab-and-docusign-parity.md) govern this plan. Header assignments, thresholds, conflict policies and module names below are proposed v1 decisions. No benchmark results or feature availability are assumed.

## 1. What a user can rely on

An edit renders locally without a round trip. “Saved on device” follows a durable local transaction. “Synced” means the home-region server committed that specific batch. Peers converge after receiving the same accepted changes. A disconnected device can keep working on cached documents. A revoked, conflicting or unmergeable branch stays separate from shared history, with recovery subject to access and retention policy. Presence can disappear without changing the document.

A clean export returns the exact original bytes. On changed files the exporter either preserves unsupported features, identifies the precise edit it cannot represent, or offers a separately named, explicitly approved derivative. It never replaces the source with a flattened approximation.

### Boundaries and data flow

```text
Leptos DOM + app worker  |  Slint cloud  |  SwiftUI / Compose via mobile-core
              typed intent ↓                       ↑ semantic patch
  maktab-sdk document actor → maktab-collab engine + app adapter → native projection
        ↕ durable journal                       ↕ ephemeral presence
  maktab-protocol over regional WSS → axum room actor → isolated validation fork
                                     ↕                        ↓
                             regional fan-out       PostgreSQL log + outbox
                                                         ↕
                                         encrypted regional checkpoint store
```

- `maktab-protocol` owns bounded wire types, capability bits, IDs, error codes and ACL DTOs. Keep the codec independent of UI, socket runtime and engine crates. `maktab-collab` implements deterministic domain commands, import/export plans and semantic validation. `maktab-sdk` owns reconnect, storage, origin handling and one writable document actor per replica. Workers exchange patches and dirty regions. No UI lock spans a network await.
- `maktab-server` loads a room on demand from the last verified checkpoint plus log tail. Single writer per document with a database fence, idle eviction after flush, and bounded queues. Remote relays replay committed rows by LSN after gaps. Redis is replaceable for online routing and presence. PostgreSQL remains authoritative for admitted writes, permissions, counters and history.
- Use same-region authenticated ingress with host-only session + Origin check on web, short-lived native DPoP-bound credentials at upgrade, renewal before expiry, no secrets in URLs. Resolve tenant, workspace, home, membership, link generation, role and peer binding on the server. Enforce workspace-scoped composite keys, PostgreSQL RLS, sandboxed network-free parsers, TLS and envelope encryption with regional keys. Only anonymous static code goes through the global shell. For `me-ksa` use direct `me.` ingress and domestic identity overrides where required.
- Standard managed documents support validated collaboration. A server-blind Private Vault cannot support plaintext semantic enforcement here. Disable server-validated shared rooms for opaque content unless a separately approved protocol can enforce these invariants. View-only watermarked links receive server-rendered tiles only, without raw CRDT state, source bytes, presence feed or editable offline cache.

## 2. Engine contract and ownership

The following Rust sketches share a domain error type. LocalOrigin is issued by the SDK and binds account, document, peer, action group and source. A logical entity gets an immutable UUID persisted in the import map or minted once at creation. Replicas use unique engine peer IDs per writer, with exclusive local leases and persisted counters. A cloned profile or second writer must allocate a fresh peer. Neither a peer number nor a wall clock proves authorship.

```rust
enum Codec { LoroV1, YrsV1 }
struct Stamp { codec: Codec, schema: u16, epoch: u32, vector: Vec<u8>, frontier: Vec<u8> }
struct Checkpoint { at: Stamp, snapshot: Vec<u8>, pending: Option<Vec<u8>>, manifest: Digest }
struct Batch { op_id: Uuid, peer: PeerId, base: Stamp, intent: Intent, raw: Vec<u8> }
struct Applied { at: Stamp, effects: EffectSet, pending: bool, changed: Vec<EntityId> }
enum Cut { Full, Shallow { frontier: Vec<u8> } }
trait CollabEngine {
    fn stamp(&self) -> Stamp;
    fn transact(&mut self, origin: LocalOrigin, intent: Intent) -> Result<Batch>;
    fn import(&mut self, raw: &[u8]) -> Result<Applied>;
    fn delta(&mut self, since: &Stamp) -> Result<Vec<u8>>;
    fn checkpoint(&mut self, cut: Cut) -> Result<Checkpoint>;
    fn restore(&mut self, cp: &Checkpoint) -> Result<()>;
    fn project(&self) -> Result<SemanticDoc>;
    fn undo(&mut self, origin: LocalOrigin) -> Result<Batch>;
    fn redo(&mut self, origin: LocalOrigin) -> Result<Batch>;
}
```

Use an actor-local trait object with no unconditional thread bounds. Serialize imports, exports, user transactions and undo. Commit one gesture, IME composition or resolution per batch. Record the pre-transaction stamp, issue typed operations and capture only that local delta. A failed write discards the scratch state. `EffectSet` contains all touched IDs, structural dependencies, marks, policy fields, native parts and tombstones, including effects invisible in the final projection. Stamps from other codecs, schemas or epochs fail before import.

**Primary** [Loro 1.21.1](https://docs.rs/loro/1.21.1/loro/struct.LoroDoc.html) uses `LoroDoc`, maps, text, movable lists and `LoroTree` for the logical MovableTree. Use `oplog_vv()` for applied history, frontier bytes for cut points, `ExportMode::updates` for deltas and `ImportStatus.pending` for buffered operations. Pending spans identify buffered operations. Request missing history using the applied vector. Treat import/export as transaction boundaries. Keep attached state for edits and separate read-only historical forks for diff.

**Fallback** [Yrs 0.28.2](https://docs.rs/yrs/0.28.2/yrs/) maps text/maps to Y types, origin-scoped undo, v1 state vectors, `encode_diff_v1` and `Update::decode_v1`. Preserve delete information in updates and full checkpoints. For ordered moves store immutable placement claims keyed by entity and unique operation, select the highest valid causal rank then peer/counter, break cycles by dropping the lowest-ranked edge to a recovery root, order siblings by fractional key and ID. Persist unresolved input bytes separately until dependencies apply. Unsupported shallow cuts return `UnsupportedCut`. Validate all fallback semantics with the S00-03 500k-cell spike and shared command corpus. Pin a codec at genesis. No mixed-engine room, opportunistic downgrade or byte translation. Migration freezes writes, retains old history, imports a neutral projection plus IDs, anchors, candidates, suggestions and manifest into a fresh epoch, compares semantic hashes and native fixtures, then publishes or rolls back.

**Undo** Scope UndoManager to local peer, account and document. Group typing by explicit capture breaks at selection, composition, mode and remote boundaries. Exclude import, bot, presence and policy origins. Revalidate inverse effects on current head and protect concurrently created descendants. If a direct undo would hide another author's work, emit a targeted compensation or report a blocked undo. Accepted decisions and ACL writes require dedicated commands. Reset invalid undo stacks on epoch/account change. Undo and redo travel as ordinary authorized batches.

## 3. Four-part lossless native preservation

| Artifact | Durable identity and contents | Authority |
|---|---|---|
| Immutable source artifact | workspace-scoped blob ID, SHA-256, length, native type and source revision | exact original ZIP, XML, CSV or PDF bytes, never rewritten |
| CRDT document | codec/schema/epoch, stable entity map, applied history and checkpoint | editable semantics, comments and overlays |
| Preservation manifest | versioned source binding, baseline native semantic hash, part/object inventory, relationship graph, source spans, opaque bytes by reference, import limitations, protected regions, serializer/font versions | defines what can safely change |
| Native projection | reproducible model keyed by source, manifest, frontier and export profile, with derived dirty and dependency sets | engine views and verified native output at a pinned version |

1. Store and verify source bytes before parsing. Sandbox parser with existing decompression, recursion and memory budgets. Inventory every part, content type, relationship, unknown namespace and extension, media, macro, signature, PDF object/revision and damaged region. Classify each as editable, passthrough, protected or blocking. Persist one canonical import and native-to-logical ID map transactionally. Peers restore that genesis, never independently mint IDs on open.
2. Compute native-visible semantic equality by canonical, ordered, typed comparison against the baseline, including tracked proposals, native-visible annotations, formulas and styles. Hashes accelerate comparison. Exclude clocks, presence, private views, recalculation caches and service-only threads. Never normalize authored Unicode. An edit undone back to the baseline qualifies. For same-format, same-profile unchanged export, stream the verified source directly and assert identical length and digest. Missing or corrupt source is an error.
3. For changes, expand touched entities through native ownership and relationship dependencies. Patch supported XML runs/subtrees or permitted PDF incremental objects only. Preserve unknown siblings, untouched entries, relationships, media and extension bytes. Reopen independently and check referential integrity, opaque digests, intended semantic changes, signature policy and render goldens. Reject ambiguous spans, unknown dependencies or protected modifications with a bilingual reason identifying the affected region. Never silently downgrade tracked changes or signatures.
4. Publish a new immutable revision with lineage, manifest and checkpoint pointer only after all checks pass. Retain prior inputs for history. An explicit derivative creates a separate Drive item with a loss report. Source replacement or incompatible remapping requires a new epoch.

## 4. Wire protocol

One binary WebSocket message carries one frame. Negotiate `maktab.collab.v1` over TLS at the workspace home host, one document per socket. Integer fields are unsigned big-endian, UUIDs are 16 network-order octets. Decode slices explicitly, never transmute a Rust struct.

| Offset | Bytes | Meaning |
|---:|---:|---|
| 0 | 2 | magic `4d 4b` (MK) |
| 2 | 1 | version 1 |
| 3 | 1 | kind below |
| 4 | 2 | flags, zero in v1 |
| 6 | 2 | header length 36 (`00 24`) |
| 8 | 16 | doc_id matching the route |
| 24 | 4 | epoch, 0 for initial discovery only |
| 28 | 4 | stream sequence, monotone per connection and direction |
| 32 | 4 | payload_len excluding header |

Total 2 + 1 + 1 + 2 + 2 + 16 + 4 + 4 + 4 = **36 bytes**. Reconnect before sequence wrap. Durable sequence `lsn:u64` is a per-document application log offset, independent of transport sequence, engine counters and PostgreSQL physical WAL positions.

| Kind (hex) | Direction | Body |
|---|---|---|
| 01 HELLO | C→S | CBOR {codec, schema, peer, vector, frontier, last_lsn, generation, capabilities} |
| 02 WELCOME | S→C | CBOR {session, codec, schema, head_lsn, floor_lsn, vector, generation, limits, heartbeat_ms} |
| 03 OFFER | both | CBOR {op_id, peer, base, intent, bytes, sha256, lsn?, actor?, policy_rev} |
| 04 UPDATE | both | raw committed Loro update bytes, or raw Yrs v1 for a Yrs document |
| 05 ACK | S→C | CBOR {op_id, lsn, sha256, vector} |
| 06 NEED | both | CBOR {after_lsn, vector, reason} |
| 07 SNAPSHOT | S→C | CBOR {checkpoint_id, at_lsn, stamp, digest, size, manifest, pending_digest?} |
| 08 RESET | S→C | CBOR {reason, current_epoch, checkpoint_id, floor_lsn} |
| 09 ERROR | S→C | CBOR {op_id?, code, retryable, policy_rev?} |
| 0a PRESENCE | both | CBOR {session, tick, focus, selection?, ghost?, viewport?, following?} |
| 0b PING / 0c PONG | both | CBOR {nonce} |

Control maps use deterministic CBOR, definite lengths and unique UTF-8 keys. An OFFER reserves the **very next** sequence for exactly one UPDATE in that direction. Serialize pairs without interleaving, check length and digest before decode, discard incomplete pairs on disconnect. Only server offers assign actor and LSN. Transfer checkpoints via an authenticated same-region streaming endpoint keyed by checkpoint_id, validating size, digest, scope, codec, epoch and manifest before atomic installation. No bearer URLs in frames.

Proposed limits are 64 KiB control, 4 KiB presence, 1 MiB raw update, 32 nested CBOR levels and bounded decoded operation, allocation and CPU budgets. Check lengths before allocation, reject text frames, duplicate keys, unknown kinds/flags, noncanonical maps, mismatched IDs and decompression overruns. Use blob references for large media. Split large imports into a staged version and activate atomically. Do not split a protected action into partially visible writes. Heartbeat every 10 seconds, reconnect after three missed responses with jittered exponential backoff capped at 30 seconds. Drop old presence first. Pause durable sends on a full receive window, then disconnect slow consumers for replay.

### Admission and synchronization

1. Authenticate and negotiate before joining. HELLO carries the **committed** local watermark and vector, separate from speculative edits. WELCOME binds session and current head. Subscribe at a fixed high-water mark, replay the contiguous tail through that mark, then drain newly buffered commits. If history is compacted, install SNAPSHOT first. Unsupported codec/schema returns `UpgradeRequired`. A gap requests NEED. Duplicate applied LSNs with identical identity are harmless.
2. Upload journal pairs in dependency order. Validate the session, workspace, epoch and request limits. Check receipts by document and op_id. Return the original ACK for an authorized identical retry. Reject ID reuse with a different actor, peer, base, intent or digest. Verify the claimed base is a known causal subset, local counters extend the bound peer contiguously and the batch contains only its authorized operations. A missing base yields NEED, never an ACK.
3. In a disposable fork at that base, replay the typed intent with bound actor, IDs and counters. Compare the complete normalized decoded operation stream, including deleted or shadowed writes, origin, causal dependencies, affected containers and value types. Reject opaque or additional effects. Import into another isolated current-head fork, recompute the full affected set, validate policy against both pre/post structures and run adapter invariants. No pending dependency may enter the committed head. If a codec cannot prove equivalence, disable its untrusted raw writes until a trusted command compiler can generate them. A UI declaration or visible diff alone is insufficient.
4. Lock the document row, verify lease fencing token, unchanged head/epoch, current ACL generation, group membership, policy revision and signature guard in one transaction. Revalidate after any race. Append log row, receipt and domain outbox entries, advance head, commit durably, then promote fork, ACK and broadcast including sender identity. If the actor dies between commit and publish, reload and replay the outbox. Duplicate notifications deduplicate by event ID.
5. Apply echoes to the committed mirror in LSN order. ACK marks a local op durable but never skips gaps. Keep replay material until a persisted mirror covers it. Rebuild speculative state over the mirror plus remaining admissible local batches. On `Denied`, `Protected` or `StaleEpoch`, isolate the refused batch and dependent suffix before rebuilding. Never attempt to subtract untrusted changes from a shared engine.

## 5. Durability, offline sync and epoch changes

Use `D = (tenant_id, workspace_id, doc_id)` in every primary or foreign key and each RLS policy. Bind workspace identity from authenticated context. Use immutable blob handles and authenticated encryption scoped to D, epoch, kind and sequence.

```text
rooms(D PK, home_region, codec, schema, epoch, head_lsn, floor_lsn, checkpoint_id,
      manifest_id, acl_generation, policy_rev, writer_fence)
changes(D, lsn, epoch, op_id, peer, actor, base, encrypted_intent, encrypted_raw, digest,
        policy_rev, committed_at, PK(D,lsn), UNIQUE(D,op_id))
receipts(D, op_id, actor, request_hash, epoch, lsn, ack_vector, PK(D,op_id))
checkpoints(D, checkpoint_id, epoch, at_lsn, stamp, blob, pending_blob?, manifest_id,
            digest, status, PK(D,checkpoint_id))
outbox(D, event_id, lsn, encrypted_event, dispatched_at?, PK(D,event_id))
```

Allocate `head_lsn + 1` under row lock with a conditional fence check. Retain receipts across log pruning for the retry horizon, then require snapshot reconciliation for older retries. Never reuse a document LSN across epochs. Keep durable peer high-water marks in checkpoint metadata. A trimmed op cannot be appended again under a fresh ID.

**Full compaction.** Start after 10,000 batches or 64 MiB of tail, configurable after benchmarks. Capture head H and a consistent frozen engine. Export `ExportMode::Snapshot` and `export_pending_updates()` without any intervening edit/import. Ordinary exports omit buffered remote updates. Save `Option<Vec<u8>>` atomically with the snapshot, clearing any older sidecar on None. Restore into a fresh engine, import snapshot then optional sidecar, compare stamps, pending coverage and semantic hash. The authoritative room expects None. Unexpected pending blocks publication and triggers dependency repair. A client checkpoint may legitimately contain Some. Persist local unacknowledged work independently.

Upload encrypted immutable objects, verify read-back, then compare-and-swap the pointer and floor for the captured epoch/fence, preserving rows above H. A failed CAS leaves a collectible staged blob. Archive history needed for named versions, diff, holds or recovery before pruning covered hot rows. Keep a previous verified checkpoint and sufficient tail for rollback. A corrupt checkpoint falls back to that pair or fails closed, never opens an empty room.

**Shallow transition.** Only under an explicit history-retention decision. Fence writes, drain in-flight commits, require no pending remote operations, archive a full old-epoch checkpoint plus required history and choose a valid common frontier F at or before H. Export `ExportMode::shallow_snapshot` at F and verify a fresh restore through H, including anchors, undo boundaries, preserved regions and causal floor. If any reference needs discarded history, remap and verify or abort. Atomically advance epoch and fence, publish the checkpoint and floor, then RESET every old session. A full checkpoint alone never increments the epoch. Abort before publication on any failed check.

**Reconnect and recovery.** Store per-account, region and document an encrypted committed checkpoint, sidecar, contiguous LSN, writer lease, peer counter and ordered outbox `(epoch, local_seq, op_id, base, intent, raw, digest, state)`. Native uses SQLite WAL with durable commits. Web uses one IndexedDB transaction for metadata and payload references, writing and verifying immutable OPFS objects before referencing them. Recover unreferenced files after crashes. Acknowledge local save only after storage completes. On quota exhaustion surface an unsaved state and prevent additional edits until storage recovers or an authorized copy is saved.

On startup restore the committed checkpoint, pending sidecar, contiguous remote tail and speculative local batches in that order. On epoch mismatch, preserve the old base and unsent journal as an access-controlled recovery branch before installing a new head with a fresh peer. Reconcile lost ACKs against receipts. Offer a reviewed semantic diff and reapply selected intents as new authorized operations with new IDs, or keep a permitted separate copy. **Never import pre-floor bytes into a shallow document.** Revocation closes sockets and locks or purges protected cached data per policy. No recovery path bypasses authorization.

## 6. Presence, selections and Follow Collaborator

Per authenticated session keep only the newest tick per channel in regional memory. Cap cursors and viewport samples at 5–10 Hz and active drag ghosts at 15–20 Hz, with an immediate end/cancel and a separate durable drop command. Coalesce while congested. Refresh idle leases every 5 seconds, expire after 15 seconds and remove on leave, revoke or epoch change. Never checkpoint, log coordinates, index or replay these events. The presence bar shows authorized avatar/name, stable color and symbol, platform badge and current surface. Generate accessible EN/AR labels, isolate mixed-direction names, and make every action keyboard and touch accessible.

| App | Selection and viewport focus |
|---|---|
| Nosos | block ID and sticky text boundaries with affinity, layout-relative offset |
| Jadawel | sheet and stable cell/range IDs plus advisory editing indicator |
| Shara2e7 | slide, shape IDs and transient transform |
| Rosoom | page, node/edge IDs and transient transform |
| Wathaeq | page slot, normalized pointer and annotation ID |

Click an avatar to enter `Following(session)`. Apply the leader's active surface, semantic focal point, normalized scroll offsets and zoom, clamped to the local viewport. Resolve against local layout after fonts, page or tile load. Ignore stale callbacks by binding a generation to each follow selection. A filtered-out target prompts the follower to reveal it locally. Do not change their saved view. Tag programmatic scroll as remote and suppress rebroadcast. Reject follow chains/cycles. A local wheel, touch scroll, pan, pinch, navigation or Escape cancels immediately before applying local input. Leave on permission loss, disconnect, expiry, deletion or epoch reset. Follow never changes local caret, editing mode, undo stack or file content.

## 7. Native schemas and merge rules

Use separate durable roots for app content, immutable provenance links, shared threads, suggestions and explicit conflict records. Server-managed ACLs, locks and signature verification live outside client-writable containers. Use stable IDs in all references, with one import map for native IDs. Keep tombstones or durable orphan evidence through compaction. Resolve concurrent moves through the engine's converged hierarchy, validate ancestry and surface detached nodes. Derive layout, indexes, routing and recalculation from accepted state. Never commit derived pixels, cursor positions or localized strings as authoritative structure.

### 7.1 Nosos · editing and tracked proposals

```text
blocks: MovableTree<BlockId, {kind, parent, attrs, text_ref, native_ref}>
texts[BlockId]: RichText<scalar, marks>
marks: {font, size, bold, italic, lang, bidi, rtl, cs, csFont, szCs, bCs, iCs, style}
suggestions[SuggestionId]: {author_id, timestamp, base, target, kind, native_id?, thread}
kind: Insert{gap, proposed_text, marks} | Delete{observed_run_ids, before}
    | Format{observed_run_ids, old_rPr, proposed_rPr}
decisions[SuggestionId]: {decision_id, reviewer, outcome, reviewed_base, applied_lsn}
```

Paragraphs, sections, table rows and cells have legal parent types. Use sticky boundaries backed by engine cursors, logical Unicode scalar offsets with explicit UTF-16 conversion, grapheme-safe UI selection and one commit per IME composition. Keep bidi overrides, authored harakat and original run properties. Preview mode and user direction are local. Ordinary insertions inherit agreed marks at boundaries, links and revision spans do not expand accidentally.

**Editing / تحرير**, **Suggesting / اقتراح**, **Viewing / عرض** operate within the ACL. Default Editor and Owner can write and propose. Only Editor/Owner decide. Commenters can reply. Suggesting creates immutable proposal nodes, leaving accepted text untouched. Use attributed inline additions, struck deletions, before/after formatting and margin cards linked to threads. Render in document order with stable ID tie-breaks. Bind imported author/date and raw revision IDs separately from authenticated authors. Never use timestamps to order decisions.

Accept checks pending state, observed text IDs and property preconditions under the room fence. Insert at the surviving gap, delete only observed text or replace only reviewed properties. Unseen concurrent insertions survive. Reject removes the proposal from projection while retaining audit and replies. Stale, orphaned or overlapping ambiguous proposals require review. Serialize competing decisions by conditional pending→terminal transition with one atomic content change, reject a losing opposite action and deduplicate retries. Accept All / Reject All freezes a reviewed list and applies it all-or-none. Later proposals remain pending.

Import `<w:ins>`, `<w:del>` with `<w:delText>` and `<w:rPrChange>` with old properties into attributed proposals. Project pending formatting as current proposed properties plus previous `w:rPr` inside `w:rPrChange`. Preserve author, date, unique native revision IDs, run splits, `xml:space`, namespace and unknown XML. Serialize accepted edits as ordinary runs, rejected edits as their prior content. Unsupported structural revisions and unrepresentable overlaps retain the save guard. Lift it for proven subsets only after parse→edit→save→reopen, external fixture and byte-preservation tests.

Evidence at Nosos `c478dc8` in [run model](../../../Nosos/nosos-core/src/lib.rs#L72), [revision detection](../../../Nosos/nosos-core/src/parse.rs#L380) and [lossy-save guard](../../../Nosos/nosos-core/src/write.rs#L191).

### 7.2 Jadawel · identities, formulas and policies

```text
sheets: MovableList<SheetId>
axes[SheetId]: {rows: MovableList<RowId>, cols: MovableList<ColId>, retired: IdSet}
cells[(SheetId,RowId,ColId)]: {writes: Map<OpId,Candidate>, styles, native_ref}
Candidate = {actor, observed_op_ids, literal | Formula{source, tokens, bindings}}
Binding = {byte_span, sheet_id, row_id, col_id, abs_row, abs_col, range_end?, affinity}
ranges[RangeId]: {owner, stable_bounds, kind: Merge|Array|Comment|NamedRange}
```

Represent unused axes as lazy deterministic ID runs scoped to the import, split around edits, allocate fresh IDs on insert, never reuse deleted IDs. Rank/select indexes map logical order to display A1 without materializing the empty grid. Preserve formula trivia, case, separators, quoted sheet names, string literals, errors and absolute flags. Bind only parsed reference tokens at the author's base. Render current A1 from identity after merges. Copy/fill adjusts relative components at copy time. Structural edits move even absolute references. Ambiguous external/structured tokens stay opaque and block unsafe rewrites.

Example: a formula `=$B2+"B2"` and a comment target original row R2. A inserts above R2 while B edits the formula offline. The reference becomes `$B3`, the string stays `"B2"` and the comment stays on R2. A deleted point reference becomes `#REF!`. Range interiors include insertions between surviving boundaries. Shrink deleted endpoints inward using retained membership and return `#REF!` for an empty range. Move merges as units, flag overlapping merges and reject partial array/spill edits. Never transfer ownership to an adjacent unrelated cell.

Store writes as immutable candidate entries. A write supersedes exactly the candidates observed at its causal base. Concurrent maxima remain visible as a conflict, even if one is a literal. Use a deterministic unresolved value for recalculation, show all candidates with attribution, and block native export/sign until resolved or an explicit derivative is selected. Resolution observes named maxima and records a new write. An unseen concurrent candidate survives. Advisory “editing” presence never grants a lock.

**Filter Views** keep per-session filter predicates and sort permutations over stable IDs in a separate private store. Use a pinned collation version, typed null/error order and RowId tie-break. Save private definitions under user scope. Share a named version through ACL-checked metadata. Applying it copies a local projection, never reorders canonical axes or changes formula bindings. Map visible selection to IDs before editing and show hidden-row paste scope.

**Protection** stores revisioned sheet, cell and bounded range policies with user, group and role grants outside the CRDT. Only authorized Editor/Owner operations can change policies, subject to delegation checks. Require document write access **and** permission from every matching policy. Always allow the owner a recovery path to administer policies. Expand the operation to before/after footprints including insertions inside protected intervals, deletes, moves, merges, arrays, fill, paste, formatting, undo and formula consequences that write cells. Use conservative boundary inheritance, never allow a move to unprotect data. Client previews denial offline. Server rechecks current policy atomically with admission and quarantines rejected work. Recalculation of dependent values is derived, never an ACL override.

Evidence at Jadawel `12c0e94` in [coordinate model](../../../Jadawel/crates/jadawel-core/src/model.rs#L571), [lexer](../../../Jadawel/crates/jadawel-core/src/formula/lexer.rs#L34) and [scoped reference shifts](../../../Jadawel/crates/jadawel-core/src/edit.rs#L2011).

### 7.3 Shara2e7 · slide and shape order

`slides: MovableList<SlideId>` owns ordered slides. Each slide has notes, theme/master references, a `MovableTree<ShapeId>` of groups, text and media shapes, and immutable native provenance. Store geometry as one fixed-point `Transform{x,y,w,h,rotation,flip_x,flip_y,pivot}` record. Concurrent drags select one complete record by causal order then stable peer/counter tie-break. Preserve losing transforms in version history. Preview movement via presence, commit one drop, cancel on deleted targets. Keep imported raster fallbacks protected at slide level, even when represented by a single editable-looking image. Permit safe reorder and external comments. Block flattening, replacement, shape edits and destructive conversion in both adapter and server unless explicitly creating a derivative.

Shara2e7 `2053a6d` exposes [editable slides](../../../Shara2e7/core/src/edit.rs#L694) and a [raster fallback](../../../Shara2e7/core/src/edit.rs#L780).

### 7.4 Rosoom · hierarchy and graph

`pages: MovableList<PageId>` owns a `MovableTree<NodeId>` per page. Keep edges in `Map<EdgeId,{from:(NodeId,PortId),to:(NodeId,PortId),style,label,manual_waypoints}>`. Graph cycles are valid while containment cycles are forbidden. Deleted endpoints leave an explicit dangling edge and orphan its dependent anchors until manual repair. Never snap to the closest node. Derive orthogonal paths from quantized world transforms, sorted obstacle IDs, stable port order, fixed clearance and a versioned grid. Minimize Manhattan length then bends then lexicographic point sequence. Use a bounded search and deterministic marked fallback, preserve explicit waypoints, and never sync automatic elbows.

Rosoom `85cd614` has [node/edge types](../../../Rosoom/rosoom-core/src/edit.rs#L703) and [orthogonal routing](../../../Rosoom/rosoom-core/src/edit.rs#L425). Validate pinned behavior across native and WASM before sharing derived paths.

### 7.5 Wathaeq · immutable PDF and overlay

`source = {blob, hash, revision}`. A `MovableList<PageSlotId>` indexes immutable PDF page object refs plus crop and rotation metadata. Repeated slots have independent identities. `annotations[AnnotationId]={slot, normalized_bbox, strokes, style, author, thread_id}` lives in a sidecar. Store coordinates in unrotated crop space, invert device transforms before writing, quantize bounds and reject invalid geometry. Reordering preserves anchors, removal orphans them. Keep thread-only actions outside the PDF unless explicitly materializing them.

The revision-aware verification service binds the exact source hash, revision chain, covered byte ranges, certification permissions, field locks and active signing-envelope freeze. Evaluate on open, mutation, admission and export. Invalid, unknown or stale proof blocks PDF modification. Preserve signed originals. Keep restricted review overlays separate and clearly labeled. Block signed page mutations and any prohibited annotation/field edits. Permit incremental writing only for a verifier-approved action, reverify all prior revisions and byte ranges, and publish a separate immutable revision. A completed or in-flight signing artifact never follows a moving collaboration head.

Wathaeq `8c2936d` has [summary status](../../../Wathaeq/wathaeq-core/src/security.rs#L4028), [incremental writer](../../../Wathaeq/wathaeq-core/src/writer.rs#L1258) and [PdfBuilder](../../../Wathaeq/wathaeq-core/src/writer.rs#L232).

## 8. Shared Office integration contracts

- **Threads.** `Thread{id, anchor, state, messages, revision}` with stable message IDs, author, mention IDs and resolve/reopen events. Nosos uses logical StickyIndex ranges with affinity. Jadawel uses sheet/row/column. Shara2e7 uses slide/shape. Rosoom uses page/node or page/edge. Wathaeq uses slot and normalized bbox. Deleted targets become `Orphaned{former_target, at_lsn}` until explicit authorized reattachment. Never infer a replacement by coordinates. Emit idempotent mention events transactionally. Notification service rechecks access, observes per-document mute and sends immediate in-app updates and five-minute batched regional email digests. Mentions never grant access.
- **Roles and links.** Owner and Editor edit, Commenter adds threads and replies, Viewer reads, Signer is independent. Share service validates restricted/workspace/anyone scope, expiry, passcode and email OTP before issuing a scoped room grant. A generation bump invalidates subscriptions, snapshot fetches, exports and retries. Reauthorize after reconnect. Respect independent download/print controls and tile-only delivery.
- **Versions.** Pin auto and named versions to source, manifest, checkpoint, tail boundary, schema and rendering dependencies. Resolve two authorized versions into isolated semantic projections. Compare by stable IDs and text spans, show inline or side-by-side bilingual redlines, distinguish move from replacement and formula text from computed values. Restore as a new head with parent and restored-from links, current locks and permissions, preserving all prior history. Use an epoch reset when lineage is incompatible.
- **PDF handoff.** Pin an authorized conflict-free version, render with the corresponding font pack through the shared Wathaeq PdfBuilder contract, verify page count and output digest, then offer Save to Drive, Open in Wathaeq or Send for Signature. Pin the exact immutable bytes and version in the signing envelope. Sharing, notification delivery, diff presentation and signing services consume these contracts in their owning epics.

## 9. Operations and validation

Use structured `tracing` spans with `request_id, tenant_id, workspace_id, doc_id, region, op_id` and bounded fields for codec, epoch, LSN, stage, result, elapsed milliseconds, queue depth, bytes, conflict counts and recovery reason. Record actor opens, validation, durable append, replay, checkpoint verification, compaction aborts, projection blocks, follow transitions and policy denials. Rotate restricted JSON files daily on native and server with region-local retention, bounded nonblocking queues, dropped-record metrics and shutdown flush. WASM emits redacted counters through the host bridge only. Audit decisions separately in tamper-evident regional storage. Never log content, names, anchors, coordinates, formulas, raw frames, credentials, OTPs, tokens, links, capabilities or Vault keys.

Alert on replay gaps, rising pending age, stalled outbox, checkpoint verification failures, abnormal denial rates, high ACK latency and storage exhaustion. Fence and reload suspect rooms from verified history. Pause pruning on inconsistency. Quarantine problematic inputs by opaque ID within their region. Roll out by codec/schema and app capability with read-only fallback for older clients. Disable new writes before rollback, retain journals and verified snapshots, never open a newer schema with a lossy reader.

Start with failing unit, integration, golden and security fixtures. Seed three or more replicas, partition them, reorder, duplicate, withhold then restore updates, crash at every storage boundary and compare canonical semantic hashes, orphan sets, permission outcomes and native exports after replay. Include Arabic harakat, mixed bidi, Arabic-Indic/ASCII digits, IME and accessibility in each app. Test maliciously malformed input with bounded fuzz harnesses and the S00-03 sparse 500k-cell spike. Run only in GitHub Actions on Linux, macOS, Windows, wasm32, aarch64-apple-ios and aarch64-linux-android with Clippy, cargo-deny, fuzz and CodeQL. No local Rust builds.

### Platform gates inherited from the master spec

Apply these eight checks to this change and its integration fixtures. Keep unrelated platform work in the owning epic.

1. Route Saudi regulated signing to domestic DGA-licensed infrastructure and Nafath. No foreign AATL substitution.
2. Open files separately in Shara2e7 and Rosoom. A second positional path can overwrite a file.
3. Keep signing keys with external custodians. Exclude the `cms 0.2.3` private-key builder pulling `rsa ^0.9.6` (RUSTSEC-2023-0071).
4. Use the approved CranL regional deployment or approved enterprise OCI/GCP/Azure placement. Exclude Fly.io GCC and unverified AWS Bahrain/UAE. Keep `me-ksa` data, Redis, backups, keys and logs in KSA, with Riyadh primary, Jeddah DR and domestic S3.
5. Gate the `tracing-appender 0.2.6` dependency itself off wasm32 in Wathaeq and Jadawel to exclude `symlink 0.1.0`.
6. Pin `nosos-text@c478dc8` and `rosoom-render@85cd614` consistently. Fetch versioned fonts on demand and keep the TTF bundle out of WASM.
7. Use RFC 8252 verified Universal Links/App Links, desktop `http://127.0.0.1:<ephemeral>/oauth/callback` or `dev.hamzalabs.maktab:/auth/callback` fallback. Never deliver OAuth tokens to `maktab://`.
8. Require bounded PDF tiles, streaming scan assembly and revision-aware cryptographic verification on mobile. A signature summary alone cannot authorize edits.

## 10. Delivery sequence

| Plan | Scope | Prerequisites |
|---|---|---|
| [S05-01](../stories/epic-05-collab-crdt/S05-01-collab-engine-trait-loro-and-preservation-manifest.md) | Engine, manifest and shared contracts | S00-01/02/03 |
| [S05-02](../stories/epic-05-collab-crdt/S05-02-binary-ws-protocol-wal-compaction-and-offline-journal.md) | Wire, durability and recovery | 01 and regional ACL/storage contracts |
| [S05-03](../stories/epic-05-collab-crdt/S05-03-presence-cursors-and-follow-collaborator-mode.md) | Presence and follow | 02 and surface resolvers |
| [S05-04](../stories/epic-05-collab-crdt/S05-04-nosos-crdt-adapter-and-live-suggesting-track-changes.md) | Nosos and revisions | 01–03 |
| [S05-05](../stories/epic-05-collab-crdt/S05-05-jadawel-stable-axis-crdt-and-bound-formulas.md) | Jadawel grid and formulas | 01–03 |
| [S05-06](../stories/epic-05-collab-crdt/S05-06-jadawel-filter-views-and-cell-range-locks.md) | Filter views and protection | 05 and authorization service |
| [S05-07](../stories/epic-05-collab-crdt/S05-07-shara2e7-rosoom-wathaeq-crdt-adapters.md) | Slides, diagrams and PDF | 01–03 and signature verifier for signed writes |

Each adapter ships only when its gate passes independently. Unsupported native features stay protected throughout rollout.
