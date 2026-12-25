# S09-16 — Closing an account, holds, and removal required by law

| Field | Plan |
|---|---|
| Epic | 9 · Live documents, history and agents |
| Status | Ready to build, not started |
| Needs first | S09-12, S09-15 |
| Spec and design | [Spec 04](../../spec/04-live-documents-history-and-agents.md) · [Design 09](../../system-design/09-document-history-and-agents-design.md), section 12 |

## User story

**EN** — As a user, I want to close my account and have my documents removed, without harming documents that belong to others.

**AR** — بصفتي مستخدمًا، أريد إغلاق حسابي وإزالة مستنداتي دون الإضرار بمستندات الآخرين.

## Where

- `crates/maktab-server/src/drive/{trash,sharing}.rs`
- `RetentionHoldChecker` and its tables
- Account page on the web

New paths are proposals. Check the current code before starting.

## Steps

1. Get legal advice first: what must be removed, what must be kept, and for how long.
2. Close an account: list what will be deleted, offer downloads, then put the person's own documents on the 30-day path.
3. In other people's documents, their changes and comments stay. Decide with legal advice whether their name is shown or replaced.
4. Set and end a hold, by a named role only, with a reason, and an entry in the access record.
5. Remove a whole document at once when the law requires it, with a second person's approval and an entry in the access record.

## Tests to write first

- Closing an account leaves documents shared by others intact.
- A document on hold survives account closing and the 30 days, and is purged when the hold ends.
- No path removes a part of a history.
- One person alone can't remove a document for legal reasons.

## Done when

- [ ] A person can close their account without writing to anyone.
- [ ] Every hold and removal can be explained from the access record.
- [ ] Every message exists in Arabic and English, and every new screen works right to left, by keyboard, with a screen reader, and in light and dark.
- [ ] All tests pass in GitHub Actions, and an independent review finds nothing that blocks it.
