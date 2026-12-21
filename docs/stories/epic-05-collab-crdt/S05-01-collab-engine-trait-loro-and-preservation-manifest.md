# S05-01 · CollabEngine, Loro and the preservation manifest

## Metadata

| Field | Value |
|---|---|
| Epic | 05 · Local-first real-time collaboration and Office parity |
| Status | Implementation plan · P0 |
| Depends on | S00-01 and S00-02 foundations, S00-03 engine verdict before activation |
| Targets | Leptos + WASM worker, Slint cloud, SwiftUI, Compose, regional server |
| Contract | [Epic 5 design](../../system-design/05-collab-crdt-system-design.md) · [Master](../../spec/00-master-platform-spec.md) · [Office parity](../../spec/02-collab-and-docusign-parity.md) |

## User Story

**EN** As a document owner, I can edit offline and undo my own work while retaining my colleagues’ edits and the original file’s unsupported features.

**AR** <span lang="ar" dir="rtl">بصفتي مالك المستند، أريد تحريره دون اتصال والتراجع عن تعديلاتي وحدها مع الحفاظ على تعديلات زملائي وخصائص الملف الأصلي غير المدعومة.</span>

## Affected Crates/Files

Planned Maktab paths are relative to the workspace root. External engine paths are read-only evidence.

- `crates/maktab-collab/src/{lib,engine,identity,undo,semantic}.rs` and `src/engine/{loro,yrs}.rs` for engine adapters and peer lifecycle.
- `crates/maktab-collab/src/preservation/{manifest,inventory,projection,verify}.rs` and `crates/maktab-protocol/src/collab/types.rs` for domain contracts.
- `crates/maktab-sdk/src/collab/document.rs` for serialized ownership. `crates/maktab-server/src/collab/genesis.rs` for immutable imports.
- `crates/maktab-collab/tests/{engine_contract,native_preservation,selective_undo}.rs`, `fuzz/fuzz_targets/manifest.rs` and `spikes/crdt-bench/`.

## Concrete Technical Design

### 1. Define the actor boundary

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

Serialize every method in the SDK worker or room actor. `LocalOrigin` binds document, account, unique peer, action group and source. Allocate persistent peers per exclusive local writer and commit counters atomically with journal entries. Never clone a live peer. Mint entity UUIDs once at import or creation and carry them across epochs. Return typed `WrongCodec, StaleEpoch, MissingBase, BlockedUndo, UnsafeProjection` errors. No engine handles cross the worker or FFI boundary.

### 2. Implement two isolated codecs

- [Loro 1.21.1](https://docs.rs/loro/1.21.1/loro/struct.LoroDoc.html) is the primary. Capture applied `oplog_vv()` and frontiers before each gesture. Apply a validated intent to an isolated state, commit, export `ExportMode::updates` against its base and journal before publishing. Normalize imported operations into effects, including shadowed writes. Separate remote imports from local capture. For checkpoints freeze mutation, save snapshot and `export_pending_updates()` together, import the snapshot then optional pending bytes on restore. Reject shallow cuts with unresolved dependencies.
- [Yrs 0.28.2](https://docs.rs/yrs/0.28.2/yrs/) uses state vectors, v1 diffs, delete information and an origin-filtered undo stack. Emulate movable structures with immutable placement records containing stable parent, order key and causal rank. Replay placement records in `(rank, peer, counter)` order and resolve containment cycles by skipping any move that would close a cycle (leaving the node at its prior applied parent and order key). Order equal siblings by ID. Preserve unresolved inputs for replay. Return `UnsupportedCut` for shallow export.
- Gate activation on S00-03. Compare independent replicas within each engine and shared semantic fixtures across codecs. No wire mixing. Conversion requires an authorized frozen export, neutral semantic reimport with verified ID, anchor and manifest equality, retained old history and a new epoch.
- Scope UndoManager to local user and peer. Group one IME composition or gesture. Break capture on remote changes and mode switches. Exclude import, policy, presence and other peers. Invert only observed local effects. If a teammate inserted into a locally created parent, keep their content or refuse the inverse. Revalidate permissions, persist and broadcast undo/redo like any edit. Reset incompatible history on epoch or account change.

### 3. Build the four artifacts

```rust
struct Artifact { blob: BlobId, sha256: Digest, bytes: u64, kind: NativeKind }
struct Manifest { version: u16, source: Artifact, baseline: Digest,
    native_ids: IdMap, parts: Vec<Part>, serializer: Version, fonts: PackId }
struct Part { key: NativeRef, digest: Digest, deps: Vec<NativeRef>,
    owners: Vec<EntityId>, spans: Vec<SourceSpan>, policy: PartPolicy }
enum PartPolicy { Editable, CopyVerbatim, Protected, Block }
enum ExportPlan { Original(BlobId), Patch(Vec<NativeRef>), Blocked(Vec<Reason>) }
```

1. Persist immutable verified source bytes under a workspace-scoped key. Parse in a bounded offline sandbox. Inventory OOXML parts, relationships, unknown extensions, embedded objects and PDF revisions. Store a single CRDT genesis, its manifest and a pinned native projection. Refuse partial import publication.
2. Build the projection at a pinned frontier. Compare native-visible semantics to the baseline with canonical typed equality, preserving authored Unicode, stable identities and native proposal metadata. Ignore clocks, private views and presence. A same-format unchanged export, including edit then undo, streams the original and verifies length and digest.
3. Expand dirty owners through the dependency graph. Patch supported regions only, copy opaque data intact and independently reopen. Check intended semantics, opaque hashes, relationships, revision permissions and rendering. If uncertain, block replacement and offer only a separately approved derivative with a loss report. Publish a new immutable revision on success.
4. Expose `Batch` to S05-02 as CBOR OFFER metadata followed by one raw UPDATE in `maktab.collab.v1`. Keep the preservation manifest bound to the checkpoint outside client-writable roots.

## TDD & Convergence/Chaos/Fuzz Test Plan

Write failing unit, integration, golden and security tests first. Implement the smallest passing slice for each case, then refactor behind the public contract.

1. **Unit.** Round-trip vectors, checkpoints and stable IDs. Reject mismatched codecs, reused peers, schema drift, invalid ownership spans and missing sources. Verify typed failures leave the original actor unchanged.
2. **Golden.** Use DOCX revisions, XLSX extension parts, rasterized PPTX, diagram XML and signed PDF. Compare every byte on clean export and undo-to-clean. Change one safe part and assert untouched digests. Block a changed opaque dependency.
3. **Convergence.** Run three offline peers with reordered and duplicated moves, marks and text edits. Restore pending B before A from a checkpoint, deliver A and compare semantic hashes. Undo a local insertion around remote Arabic `عَقْد ١٢ A3`, preserving harakat and mixed bidi ordering. Redo after permission loss must fail.
4. **Chaos and fuzz.** Interrupt each genesis, journal and projection write. Fuzz manifest offsets, truncated updates, cyclic relationships, invalid UTF-16 boundaries and expansion budgets. No partially published output or unbounded allocation.
5. **Scale.** Record cold load, native peak RSS, WASM linear memory and snapshot size for 500k sparse cells plus 1,000 concurrent insert/edit operations. Attach S00-03 verdict before enabling a codec.

Run only in GitHub Actions on Linux, macOS, Windows, wasm32, aarch64-apple-ios and aarch64-linux-android. Include Clippy, cargo-deny, fuzz and CodeQL. Keep a reproducible seed, synthetic fixture and minimized failing schedule for every convergence regression. No local Rust execution.

## Tracing & File Logging

Instrument `collab.genesis`, `engine.commit`, `engine.import`, `engine.undo` and `preservation.verify` with codec, schema, epoch, pending count, changed-part count and export route. Never include native paths, text, hashes of user content or raw updates.

Use structured `tracing` fields `request_id, tenant_id, workspace_id, doc_id, region, op_id` plus bounded outcome, duration and counts. Use daily rotating, access-controlled JSON files on native/server with bounded queues, drop counters, retention limits and shutdown flush. WASM uses only a sanitized host bridge. Assert that test canaries for content, passwords, OTPs, credentials, tokens, share capabilities and Vault keys never reach logs. Keep audit and telemetry in the workspace home region.

## Acceptance Criteria

- [ ] Both codec adapters satisfy the common contract or remain disabled with an explicit capability error. A room never mixes codecs.
- [ ] Local undo and redo preserve concurrent content and respect current permissions.
- [ ] All five clean file families export byte-identically. Changed unsupported content is preserved or the export is blocked with a reason.
- [ ] A failed import, interrupted checkpoint or corrupt manifest cannot replace the last verified version.
- [ ] English LTR and Arabic RTL labels, errors and shortcuts are accessible across web, desktop and mobile. CI and log-redaction tests pass.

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
