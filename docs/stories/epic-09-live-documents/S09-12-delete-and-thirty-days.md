# S09-12 — Delete, 30 days in Trash, then gone

| Field | Plan |
|---|---|
| Epic | 9 · Live documents, history and agents |
| Status | Ready to build, not started |
| Needs first | S09-02, S06-07, #84 |
| Spec and design | [Spec 04](../../spec/04-live-documents-history-and-agents.md) · [Design 09](../../system-design/09-document-history-and-agents-design.md), section 12 |

## User story

**EN** — As an owner, I want to delete a document, change my mind for 30 days, and know that it is really gone afterwards.

**AR** — بصفتي مالكًا، أريد حذف مستند مع إمكانية التراجع خلال 30 يومًا، وأن أكون متأكدًا من زواله نهائيًا بعدها.

## Where

- `crates/maktab-server/src/drive/trash.rs`
- `crates/maktab-server/src/collab/pg.rs`
- `docs/runbooks/`: backup and restore
- Trash in "My documents"

New paths are proposals. Check the current code before starting.

## Steps

1. Stop sharing and delete for documents that were edited live (#84).
2. Show the Trash with the date each document will be gone.
3. Extend the purge to everything new.
4. Destroy the key first. Make every step repeatable.
5. Nightly backups with a stated age, and purge again after a restore.
6. Tell users the longest time in plain words.

## Tests to write first

- After the purge, search the database and storage for the document's id: only the access record line is left.
- Restore a backup from before the purge: the document is gone before anyone can open it.
- Restore on day 29 with history, comments and people. Nothing on day 31.
- Stop the server at every step of the purge.
- A picture used by another document stays.
- A held document isn't purged.
- No function can delete part of a history.

## Done when

- [ ] Delete, restore and purge work for documents that were edited live.
- [ ] The monthly restore test includes a purged document.
- [ ] Every message exists in Arabic and English, and every new screen works right to left, by keyboard, with a screen reader, and in light and dark.
- [ ] All tests pass in GitHub Actions, and an independent review finds nothing that blocks it.
