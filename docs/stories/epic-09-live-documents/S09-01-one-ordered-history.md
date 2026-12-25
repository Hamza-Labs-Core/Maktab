# S09-01 — One ordered history for every change

| Field | Plan |
|---|---|
| Epic | 9 · Live documents, history and agents |
| Status | Ready to build, not started |
| Needs first | S05-02, #70 |
| Spec and design | [Spec 04](../../spec/04-live-documents-history-and-agents.md) · [Design 09](../../system-design/09-document-history-and-agents-design.md), sections 1 and 3 |

## User story

**EN** — As someone who shares a document, I want every change recorded with who made it, so that I can trust what I see.

**AR** — بصفتي شخصًا يشارك مستندًا، أريد أن يُسجَّل كل تغيير مع اسم من أجراه، حتى أثق بما أراه.

## Where

- `crates/maktab-server/migrations/`: next free number, new columns on `collab_changes`, append-only trigger
- `crates/maktab-server/src/collab/{admission,wal,room,compactor}.rs`
- `crates/maktab-protocol/src/collab/types.rs`: change kinds, comment and suggestion intents
- `crates/maktab-sdk/src/collab/{document,sync}.rs`: grouping

New paths are proposals. Check the current code before starting.

## Steps

1. **First, on its own:** turn off pruning of log rows (`CompactionConfig::prune_covered_hot_rows`) in every configuration until S09-02 is done, and revoke `EXECUTE` on `collab_prune_covered_changes` from `maktab_collab`. Today the clean-up would delete what was changed for good. Tests that turn the option on themselves keep running against the in-memory store. List any PostgreSQL test this affects in the pull request.
2. Add the columns of design section 3. Rows from before are `content`.
3. Work out `kind` on the server from the validated effects. Store old values for styling and attributes.
4. Take the author from the session only. Replace `LocalOrigin::can_write` (SDK) and `AuthenticatedSession::can_write` (server, `collab/admission.rs`) with rights per kind.
5. Make the log append only for every runtime role, with a trigger as a second barrier.
6. Group typing in the SDK without delaying "Saved on device".
7. Extend the offer with `action_group`, `label` and `refers_to_lsn`, as a new protocol version. Label undo and name what it refers to. The server keeps refusing `UndoStep` on the wire.

## Tests to write first

- Each kind of change by each role: allowed or refused exactly as in the design's table.
- A client that sends another person's id is recorded under its own.
- A compound change that hides a text edit inside a comment is refused for a commenter.
- `UPDATE` and `DELETE` on the log fail for every runtime role, except through the two functions named in the design.
- A thousand letters typed quickly give far fewer rows, and every letter can be rebuilt.
- Bold and colour set at once by two people are both kept. Two colours end the same for everyone, and both are in the log.
- Undo of your change leaves another person's later edit in the same sentence.

## Done when

- [ ] No change can enter a document without an author set by the server.
- [ ] Text, styling, comments, suggestions, undo and restore all get a position in the same log.
- [ ] No code path removes a log row, except the purge of a whole document (S09-12).
- [ ] Every message exists in Arabic and English, and every new screen works right to left, by keyboard, with a screen reader, and in light and dark.
- [ ] All tests pass in GitHub Actions, and an independent review finds nothing that blocks it.
