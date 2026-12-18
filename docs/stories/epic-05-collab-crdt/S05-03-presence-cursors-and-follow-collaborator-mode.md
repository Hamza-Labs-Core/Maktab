# S05-03 · Presence, canvas cursors and Follow Collaborator

## Metadata

| Field | Value |
|---|---|
| Epic | 05 · Local-first real-time collaboration and Office parity |
| Status | Implementation plan · P0 |
| Depends on | S05-02, regional membership and app surface resolver interfaces |
| Targets | Leptos + WASM worker, Slint cloud, SwiftUI, Compose, regional server |
| Contract | [Epic 5 design](../../system-design/05-collab-crdt-system-design.md) · [Master](../../spec/00-master-platform-spec.md) · [Office parity](../../spec/02-collab-and-docusign-parity.md) |

## User Story

**EN** As a reviewer, I can find a teammate, follow their page and zoom during a walkthrough and return to independent navigation with one gesture.

**AR** <span lang="ar" dir="rtl">بصفتي مراجعًا، أريد متابعة صفحة زميلي ومستوى التكبير أثناء الشرح والعودة إلى التصفح المستقل بحركة واحدة.</span>

## Affected Crates/Files

Planned Maktab paths are relative to the workspace root. External engine paths are read-only evidence.

- `crates/maktab-protocol/src/collab/presence.rs`, `crates/maktab-server/src/collab/presence.rs` and `crates/maktab-sdk/src/collab/{presence,follow}.rs`.
- `crates/maktab-collab/src/anchors.rs` and `crates/maktab-wasm/src/viewport.rs` for app-specific projection.
- `crates/maktab-web/src/collab/presence.rs`, `crates/maktab-slint/ui/presence.slint`, `crates/maktab-mobile-core/src/presence.rs`, `apps/ios/Collab/PresenceBar.swift` and `apps/android/Collab/PresenceBar.kt`.
- `crates/maktab-sdk/tests/{presence_clock,follow}.rs` and `fuzz/fuzz_targets/presence.rs`.

## Concrete Technical Design

### 1. Encode stable focus and viewport samples

```rust
enum Focus {
    Text(BlockId, StickyIndex, StickyIndex),
    Cells(SheetId, CellId, CellId),
    Slides(SlideId, Vec<ShapeId>),
    Diagram(PageId, Vec<NodeOrEdge>),
    Pdf(PageSlotId, Option<AnnotationId>),
}
struct Viewport { focus: Focus, x_ppm: u32, y_ppm: u32, zoom_permille: u16 }
struct Presence { session: SessionId, tick: u64, focus: Focus, selection: Option<Selection>,
    ghost: Option<Drag>, viewport: Option<Viewport>, following: Option<SessionId> }
enum Follow { Independent, Following { leader: SessionId, generation: u64 } }
trait SurfaceResolver { fn locate(&self, v: &Viewport) -> Result<LocalViewport>; }
```

Use `maktab.collab.v1` kind `0x0a` after a 36-byte big-endian header with doc ID and epoch. Bound CBOR to 4 KiB, validate focus type, target visibility and normalized coordinates in 0..=1,000,000. Use monotonic per-session ticks with full replacement samples. Server binds identity and platform to the authenticated session. Derive display names and badges from authorized membership. Deny hidden surfaces, tile-only access and stale epochs.

### 2. Keep the channel ephemeral

- Publish cursors, editing-cell hints, selection and viewport at 5–10 Hz. Publish active Shara2e7/Rosoom drag ghosts at 15–20 Hz, including the latest cursor in the same sample. Send immediate terminal clear. Commit exactly one separate durable transform on drop. A cancelled drag changes nothing.
- Coalesce to newest per session. Ignore equal or older ticks. Expire ghosts after 500 ms without movement. Keep regional roster leases alive every 5 s and expire at 15 s by server receipt time. Publish leave immediately on revocation. After reconnect create a new session and discard old samples. Never queue presence offline or send it to WAL, snapshots, audit bodies, undo or exports.
- Render a top-right avatar stack with name, color plus non-color symbol, platform badge and active page, sheet or slide. Render Nosos caret/ranges with bidi affinity, Jadawel colored cell rectangles and soft editing indicator, slide/diagram selections and ghost outlines, PDF normalized pointers and annotation selection. Resolve IDs against current projection and hide missing anchors instead of guessing coordinates.

### 3. Implement Follow / متابعة

1. Enter on avatar click, keyboard activation or touch. Bind the leader session and generation. Display “Following / تتابع” with a visible Stop / إيقاف control. Announce state changes to assistive technology without reading every position. Isolate mixed-direction names.
2. Resolve leader page/sheet/slide, semantic focal anchor, scroll fraction and zoom against current fonts, filtering, rotation and viewport size. Clamp zoom to local limits. Defer until layout is ready. Ignore stale callbacks. A hidden row offers a temporary local reveal, never a shared filter mutation.
3. Suppress rebroadcast and input cancellation for programmatic motion tagged with the matching generation. Prevent follow chains by rejecting an already-following leader and leaving if the leader starts following. Keep selection, edit mode and local undo untouched.
4. Handle user scroll and pan before the next render. Cancel synchronously, increment generation and apply the local gesture. Also stop on pinch, explicit navigation, Escape, leader disappearance, revoked access, deleted target or epoch reset. A late frame cannot recapture the viewport.

## TDD & Convergence/Chaos/Fuzz Test Plan

Write failing unit, integration, golden and security tests first. Implement the smallest passing slice for each case, then refactor behind the public contract.

1. **Unit and golden.** Use a fake clock and 120 Hz input to verify both rate bands, idle TTL, ghost clear and coalescing. Golden-test a mixed bidi Arabic `مُرَاجَعَة A١2` caret with harakat, different fonts, zoom, rotated PDF and RTL sheets on desktop and touch.
2. **Convergence.** Reorder and duplicate ticks while three peers merge offline document edits. Only the latest valid session sample remains. Removed anchors never jump. Compare durable hashes, WAL count and undo depth against a run with presence disabled.
3. **Chaos.** Simulate lost terminal clear, regional fan-out loss, leader switching devices, scroll during deferred layout, mutual follow and immediate revoke. Assert same-frame cancellation and eventual empty roster without reconnect replay.
4. **Fuzz and security.** Bound IDs, spoofed sessions, stale epochs, invalid geometry, oversized selection vectors and unknown surfaces. Assert no unauthorized visibility or persistent payload.

Run only in GitHub Actions on Linux, macOS, Windows, wasm32, aarch64-apple-ios and aarch64-linux-android. Include Clippy, cargo-deny, fuzz and CodeQL. Keep a reproducible seed, synthetic fixture and minimized failing schedule for every convergence regression. No local Rust execution.

## Tracing & File Logging

Count `presence.join`, `presence.expire`, `presence.coalesce` and `follow.transition` using sampled aggregate rates and exit codes. Generate local operation IDs for transitions. Never log samples, avatar names, viewport positions, selected IDs or cursor paths.

Use structured `tracing` fields `request_id, tenant_id, workspace_id, doc_id, region, op_id` plus bounded outcome, duration and counts. Use daily rotating, access-controlled JSON files on native/server with bounded queues, drop counters, retention limits and shutdown flush. WASM uses only a sanitized host bridge. Assert that test canaries for content, passwords, OTPs, credentials, tokens, share capabilities and Vault keys never reach logs. Keep audit and telemetry in the workspace home region.

## Acceptance Criteria

- [ ] All five apps show the correct platform, active surface, selection and accessible identity cue.
- [ ] Cursor and drag rates stay within the configured bands during sustained input. Presence loss has zero effect on committed state.
- [ ] Selecting a collaborator follows their surface, zoom and scroll across screen sizes. Any local scroll or pan exits immediately.
- [ ] Late samples, stale callbacks, cyclic follows and disconnected sessions cannot move a released viewport.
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
