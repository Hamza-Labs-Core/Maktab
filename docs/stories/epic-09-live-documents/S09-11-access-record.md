# S09-11 — Access record people can read and check

| Field | Plan |
|---|---|
| Epic | 9 · Live documents, history and agents |
| Status | Ready to build, not started |
| Needs first | S04-05, S09-01 |
| Spec and design | [Spec 04](../../spec/04-live-documents-history-and-agents.md) · [Design 09](../../system-design/09-document-history-and-agents-design.md), section 11 |

## User story

**EN** — As a document owner, I want to prove who opened, shared or changed the rights of my document.

**AR** — بصفتي مالك المستند، أريد أن أُثبت من فتح مستندي أو شاركه أو غيّر صلاحياته.

## Where

- `crates/maktab-server/src/audit/`
- Storage with a retention lock
- Owner's screen, export and a small checker program

New paths are proposals. Check the current code before starting.

## Steps

1. Settle the two open questions in spec 04, section 12, with legal advice.
2. Add the missing events.
3. Real signing key and locked storage in place of S04-05's stand-ins.
4. Link the history's chain to the signed checkpoints.
5. Screen, export and checker.
6. Tell people that opening is recorded.

## Tests to write first

- Change, remove or reorder an entry straight in the database: the checker finds it.
- Remove the newest entries: found from the signed checkpoint.
- An administrator tries to shorten the lock or delete a locked object: refused.
- If the record can't be written, sharing fails and opening continues with an alert.
- An owner sees only their own documents' record.

## Done when

- [ ] The export can be checked without our server.
- [ ] Nobody can edit an entry through the product.
- [ ] Every message exists in Arabic and English, and every new screen works right to left, by keyboard, with a screen reader, and in light and dark.
- [ ] All tests pass in GitHub Actions, and an independent review finds nothing that blocks it.
