# S09-02 — History packs, checkpoints and the write budget

| Field | Plan |
|---|---|
| Epic | 9 · Live documents, history and agents |
| Status | Ready to build, not started |
| Needs first | S09-01 |
| Spec and design | [Spec 04](../../spec/04-live-documents-history-and-agents.md) · [Design 09](../../system-design/09-document-history-and-agents-design.md), section 4 |

## User story

**EN** — As the owner of a long-lived document, I want its whole history kept without the document getting slow.

**AR** — بصفتي مالك مستند قديم، أريد الاحتفاظ بسجله كاملًا دون أن يصبح المستند بطيئًا.

## Where

- `crates/maktab-server/src/collab/{packs,compactor,checkpoint}.rs` and a migration for `history_packs`
- `crates/maktab-server/src/storage/`: one counted path for every R2 write
- `fuzz/`: pack reader

New paths are proposals. Check the current code before starting.

## Steps

1. Measure bytes per entry first (design section 14) and set the pack sizes from it. Compare the table's columns with the pack format in a test.
2. Write and read pack format 1. Keep readers for every format forever, with sample files in the tests.
3. Seal, verify, then remove rows in one transaction. Replace `collab_prune_covered_changes` with the new pack function. Never grant the old one again, because it doesn't check for a pack.
4. Put snapshot, sidecar and manifest in one object.
5. Merge small packs. Thin checkpoints. Collect unreferenced objects.
6. Write the normal file copy when the last person leaves.
7. Count every R2 write by reason.

## Tests to write first

- Stop the server at every step of sealing and merging. Afterwards every entry exists exactly once.
- Rebuild the document from packs alone and compare with the live one.
- Merge packs and encrypt them again: the entry chain is unchanged. Change one byte in a pack, remove a pack, swap two packs: each is detected, and the document still opens from its checkpoint.
- An hour of nonstop edits writes exactly the planned number of objects.
- An unchanged document writes nothing.
- 1 million changes: opening time and memory stay within a limit set from the first measurement.
- A pack that expands too much is refused.

## Done when

- [ ] Pruning removes only rows that are in a verified pack.
- [ ] The recent log of an idle document stays within its size limit.
- [ ] The measured cost per change is written in `docs/spikes/` and spec 04 is corrected with it.
- [ ] Every message exists in Arabic and English, and every new screen works right to left, by keyboard, with a screen reader, and in light and dark.
- [ ] All tests pass in GitHub Actions, and an independent review finds nothing that blocks it.
