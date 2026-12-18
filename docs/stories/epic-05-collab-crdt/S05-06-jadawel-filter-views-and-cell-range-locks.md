# S05-06 · Jadawel per-user Filter Views and cell/range protection

## Metadata

| Field | Value |
|---|---|
| Epic | 05 · Local-first real-time collaboration and Office parity |
| Status | Implementation plan · P0 |
| Depends on | S05-05, S05-02 admission fence and current role/group resolution |
| Targets | Leptos + WASM worker, Slint cloud, SwiftUI, Compose, regional server |
| Contract | [Epic 5 design](../../system-design/05-collab-crdt-system-design.md) · [Master](../../spec/00-master-platform-spec.md) · [Office parity](../../spec/02-collab-and-docusign-parity.md) |

## User Story

**EN** As a team member, I can filter and sort a sheet privately or share a named view. As an owner, I can protect approved cells even when an editor reconnects with old permissions.

**AR** <span lang="ar" dir="rtl">بصفتي عضوًا في الفريق، أريد فرز الورقة وتصفيتها في عرض خاص أو مشاركة عرض مُسمّى. وبصفتي مالكًا، أريد حماية الخلايا المعتمدة حتى عند عودة محرّر بصلاحيات قديمة.</span>

## Affected Crates/Files

Planned Maktab paths are relative to the workspace root. External engine paths are read-only evidence.

- `crates/maktab-collab/src/jadawel/{filter_view,sort,footprint,protection}.rs` and `crates/maktab-protocol/src/collab/sheet_policy.rs`.
- `crates/maktab-server/src/collab/{views,locks,admission}.rs`, `crates/maktab-server/migrations/*_sheet_policy.sql` and `crates/maktab-sdk/src/collab/{views,policy_cache}.rs`.
- `crates/maktab-web/src/jadawel/{views,protect}.rs`, `crates/maktab-slint/ui/sheet_policy.slint` and `crates/maktab-mobile-core/src/sheet_policy.rs`.
- `crates/maktab-server/tests/sheet_authorization.rs`, `crates/maktab-collab/tests/view_projection.rs` and `fuzz/fuzz_targets/sheet_footprint.rs`.
- Jadawel `12c0e94` [native sheet protection and merges](../../../../Jadawel/crates/jadawel-core/src/model.rs#L738). Retain native restrictions independently of workspace policies.

## Concrete Technical Design

### 1. Project private views without editing the sheet

```rust
struct FilterView { id: ViewId, sheet: SheetId, owner: UserId, rev: u64,
    name: String, predicates: Vec<(ColId, Predicate)>, order: Vec<SortKey>,
    collation: Version, audience: Audience }
struct Projection { visible: Vec<RowId>, ranks: Map<RowId, u32>, at: Stamp }
enum Scope { Sheet(SheetId), Cell(CellId), Range(StableRange) }
enum Principal { User(UserId), Role(RoleId), Group(GroupId) }
struct Lock { id: LockId, rev: u64, scope: Scope, allowed: Vec<Principal>, creator: UserId }
struct Footprint { before: Vec<Scope>, after: Vec<Scope>, structural: Vec<AxisEffect> }
trait Protection { fn authorize(&self, actor: &Claims, changes: &Footprint) -> Result<()>; }
```

- Compile a bounded typed predicate tree over stable columns, with explicit blank, error, number, date and text comparisons. Use versioned collation, explicit null order and RowId as final tie-break. Update indexes on canonical changes. A deleted column disables its predicate with a warning. Never retarget a neighbor.
- Keep active filters, sort, selection and scroll local per account, document, sheet and session. Preserve canonical row order, formula coordinates, other users’ cursors and workbook bytes. Project selections by RowId. Resolve paste destinations to a frozen list of visible IDs and preview hidden-row behavior. Abort if the displayed revision no longer matches. Use explicit user confirmation for operations including hidden rows.
- Save a private named definition in user-scoped encrypted storage. Publish an immutable shared revision via authenticated `SaveView{expected_rev,definition,audience}`. Verify document read access and sharing rights, scope audience to authorized members and require compare-and-swap for rename/delete. Concurrent edits return a diff or save-as-copy. Applying a shared definition forks local view state. Never broadcast predicates in presence. A view grants no additional data access.

### 2. Store policies outside writable CRDT state

```text
views(D, sheet_id, view_id, rev, owner, audience, encrypted_definition)
locks(D, sheet_id, lock_id, rev, scope_ids, creator, state)
lock_grants(D, sheet_id, lock_id, principal_type, principal_id)
rooms(D, policy_rev, acl_generation, writer_fence, head_lsn, ...)
```

D includes tenant, workspace and document in all keys, RLS and foreign keys. Owner/Editor with policy-management permission can submit `SetLock{expected_policy_rev,scope,allowed}` or `RemoveLock` to the regional service. Require existing scope administration and prevent an Editor from relaxing another owner’s protection or expanding their own rights. Owners can recover policy control. Lock the room row, validate current principal membership, increment policy_rev, audit and notify subscribers atomically. Policy updates require online confirmation. Preserve original native sheet protection. Never interpret access to a shared view as permission to unlock.

Use the same pure evaluator on client and server. First require document edit capability. For each applicable lock require at least one matching user, current group or role grant. All overlapping locks must authorize the action. Empty grants deny writes. Owner recovery is an explicit policy operation. Cell locking restricts writes only and does not hide readable data.

### 3. Validate complete effects at admission

1. The UI shows Protected / محمي with accessible reason and blocked commands. Offline use the most recent authenticated policy for provisional edits. If missing, keep affected areas read-only. Journal the revision and expected footprint with each intent.
2. For `maktab.collab.v1` OFFER + raw UPDATE, check the full decoded mutations against the declared command on its causal base. Stage on current head and derive affected source and destination cells, before/after positions, merges, array/spill owners, range boundaries and structural dependencies. Include clear, paste, fill, formatting, import, move, deletion, candidate resolution, undo and redo. Never rely on a client list or net visual diff.
3. A protected interval follows stable IDs, inherits inserts inside it and protects boundary expansion conservatively. Keep a durable membership set with boundary evidence. Require authorization for structure that changes coverage. Reject a split or deletion that would silently relax protection. Moving a protected member must retain its lock or fail. Dependent recalculation alone is not a cell write.
4. Under the room fence re-read membership, ACL generation, policy_rev and current head. Recompute after races. Reject the whole batch with `Protected` on denial, with no accepted WAL row, ACK or peer broadcast. Deliver a scoped reason and policy revision. Quarantine refused offline work and dependent suffix in a protected local branch, rebuild from accepted history and offer reviewed reapplication only if currently permitted.

## TDD & Convergence/Chaos/Fuzz Test Plan

Write failing unit, integration, golden and security tests first. Implement the smallest passing slice for each case, then refactor behind the public contract.

1. **Unit and golden.** Two users apply opposite filters and sorts. Verify identical canonical bytes and formula bindings, stable RowId ties and independent selection. Include `مُعْتَمَد ١٢ A3`, Arabic harakat, mixed bidi names, Arabic-Indic and ASCII digits, blanks and errors. Check private definition isolation and versioned sharing.
2. **Authorization matrix.** Exercise Owner, Editor, Commenter, Viewer and Signer with overlapping user/role/group grants. Test cross-workspace IDs, revoked groups, protected native sheets, hidden destinations, move across a boundary, merged and spilled ranges, formatting, undo and a client bypassing the UI.
3. **Convergence and chaos.** Partition three editors. Offline paste while another adds protection and another inserts rows. Deliver reordered and duplicated operations, race policy commit against append, then expire the writer lease. Compare accepted hashes, unchanged protected values, single audit transition and retained rejected branch.
4. **Fuzz.** Generate random structural operations, interval sets and filter ASTs. Compare optimized footprints against an exhaustive small-grid oracle and cached decisions against authoritative policy at the same revision. Fail closed on unknown effects.

Run only in GitHub Actions on Linux, macOS, Windows, wasm32, aarch64-apple-ios and aarch64-linux-android. Include Clippy, cargo-deny, fuzz and CodeQL. Keep a reproducible seed, synthetic fixture and minimized failing schedule for every convergence regression. No local Rust execution.

## Tracing & File Logging

Trace `sheet.view_apply`, `sheet.view_publish`, `policy.change`, `policy.validate` and `policy.reject` with policy revision, scope type, count and deny code. Write a separate regional audit event for policy changes. Never log predicates, names, cell addresses, group rosters or values.

Use structured `tracing` fields `request_id, tenant_id, workspace_id, doc_id, region, op_id` plus bounded outcome, duration and counts. Use daily rotating, access-controlled JSON files on native/server with bounded queues, drop counters, retention limits and shutdown flush. WASM uses only a sanitized host bridge. Assert that test canaries for content, passwords, OTPs, credentials, tokens, share capabilities and Vault keys never reach logs. Keep audit and telemetry in the workspace home region.

## Acceptance Criteria

- [ ] A private view never reorders the shared grid. Named views can be saved, shared, versioned, opened and revoked within the document ACL.
- [ ] Cell, range and sheet locks support user, role and group grants with deterministic overlap and structural inheritance.
- [ ] Client and server independently deny protected writes. A bypassed client, stale group or offline retry cannot bypass current locks.
- [ ] A rejected multi-cell operation changes no accepted cells. Recovery preserves eligible local work without weakening policy.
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
