# S06-07 — Sharing limits and Stop sharing

| Field | Plan |
|---|---|
| Epic | 6 · Sharing and collaboration |
| Status | Server and native SDK in review · P0 |
| Dependencies | S06-01, S06-02, S05-02 |
| Design | [Sharing only](../../spec/03-sharing-only.md) |

## User story

**EN** — As a document owner, I want to share a file from my computer and take it back later, always keeping my own copy.

**AR** — بصفتي مالك المستند، أريد أن أشارك ملفًا من جهازي وأن أوقف مشاركته لاحقًا، مع الاحتفاظ دائمًا بنسختي.

## Design

- The server counts a person's shared documents and refuses the eleventh in the same transaction that creates it, so two devices sharing at the same moment cannot both pass. A shared document is a live document item owned by that person with a committed version. Trashed items and signing records do not count.
- The size limit is checked when the upload is reserved and again against the bytes received.
- Limits come from server settings. The refusal carries the limit, so apps never hard-code it.
- **Stop sharing:** the owner's app downloads the latest sealed version, writes it safely to disk and checks its digest. Only then does it ask the server to stop. The server revokes invites, links and open editing sessions and moves the item to the Trash in one transaction. The existing 30-day purge deletes it.
- If the owner's device cannot save the file, sharing continues and the app says why.

## Tests and acceptance

- [x] Two simultaneous shares at 9 documents leave exactly 10.
- [x] 25 MB is accepted. One byte more is refused before it is stored.
- [x] Documents shared with me, trashed documents and signing records do not count.
- [x] Lowering a limit removes nothing and blocks only new sharing.
- [x] Stop sharing with a full disk, a lost connection or a crash at any step never leaves the owner without the latest version.
- [x] After Stop sharing, old links, invites and open editors lose access at once.
- [x] Sharing again within 30 days works, and earlier links stay off.
- [x] Every message exists in Arabic and English.

## Implementation and checks

Sharing starts disabled. The server reads document and byte limits from
`sharing_settings`. The initial file limit is 25,000,000 bytes. The original
file is measured separately from the other parts of a version.

The native SDK requires a new destination. It syncs the copy, publishes it
without overwriting an existing file and checks the bytes read back from
disk. If the server reply is lost, keep the local file and check the sharing
status. A newer document revision leaves sharing active.
Live rooms stay shared until a trusted publisher binds the original file's
digest to the current room epoch and log position. No runtime role can
publish this evidence yet. Upload metadata cannot supply it.

The restore ledger records Stop sharing separately from the move to Trash.
Recovery reapplies the access changes before the workspace opens again.

- `sharing_limits` covers simultaneous first versions, count exclusions,
  lowered settings, upload boundaries, rollback, stale saves, session fencing
  and restoring a document without restoring earlier grants.
- `crash_replay` checks that two editor sockets close on revocation.
- The native SDK's `shared_document` tests inject save errors, interruptions
  and lost replies and check messages in both languages.
