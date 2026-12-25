# S09-15 — Nightly backups and a monthly restore test

| Field | Plan |
|---|---|
| Epic | 9 · Live documents, history and agents |
| Status | Ready to build, not started |
| Needs first | A server that is online |
| Spec and design | [Spec 04](../../spec/04-live-documents-history-and-agents.md) · [Design 09](../../system-design/09-document-history-and-agents-design.md), section 12, and [spec 03](../../spec/03-sharing-only.md) |

## User story

**EN** — As someone who trusts Maktab with a document, I want it to survive any failure.

**AR** — بصفتي شخصًا يأتمن تطبيقات مكتب على مستنده، أريد ألّا يضيع المستند مهما حدث من أعطال.

## Where

- `docs/runbooks/`
- `crates/maktab-server/src/auth/pg_restore.rs` and the restore ledger
- A scheduled job outside the server

New paths are proposals. Check the current code before starting.

## Steps

1. Back up the database every night, encrypted, to a place outside the database provider.
2. Copy changed R2 objects every night. Compare the cost of the storage classes first (spec 05).
3. Remove backups when they reach the stated age.
4. Raise an alert when a backup is missing, too small or too old.
5. Restore every month to a throwaway database: open documents, compare digests, repeat purges.
6. Write down how long a full restore takes.

## Tests to write first

- A backup from before a purge, a rights change and a Stop sharing: after the restore all three are applied before anyone can open a document.
- A database backup and an R2 copy from different nights still fit together, or the difference is reported.
- A failed or missing backup raises the alert.
- A backup can't be read without its key, and the key isn't stored beside it.

## Done when

- [ ] One full restore has passed, and its time is written down.
- [ ] The next restore tests run and report without anyone remembering them.
- [ ] Every message exists in Arabic and English, and every new screen works right to left, by keyboard, with a screen reader, and in light and dark.
- [ ] All tests pass in GitHub Actions, and an independent review finds nothing that blocks it.
