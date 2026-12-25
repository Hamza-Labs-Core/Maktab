# 09 — Document history and agents

**Status** Proposed design for [spec 04](../spec/04-live-documents-history-and-agents.md). It builds on [05 — Collaboration](05-collab-crdt-system-design.md) and [06 — Sharing](06-drive-sharing-search-design.md) and replaces the parts listed in section 1. Code facts were read at commit `dff005c` on 2026-12-25. Check them again before starting. Numbers marked *proposed* are server settings to tune with measurements.

## 1. What changes from the earlier designs

| Earlier | Now | Why |
|---|---|---|
| Compaction removes log rows covered by a checkpoint (`CompactionConfig::prune_covered_hot_rows` defaults to `true`) | Rows are removed only after they are in a verified pack | The rows hold the author, time and intent. The engine snapshot does not hold the server-checked author. Pruning today loses that for good |
| A shallow transition may drop old history of a room | Never for the stored history. Shallow exports are only for sending a document to someone who may not see its history | The history only grows |
| Each version stores four objects: original, snapshot, manifest, projection (`versions` in `0601_drive.sql`) | An automatic version is a position in the log and stores nothing | R2 charges per write |
| Comments live only in their own tables (S06-04) | Each comment action is also an entry in the document's one ordered log. The tables become a view of it | One history |
| `ActionSource::Bot` is the only sign of an agent | The entry names the agent and the person | Attribution and undo per agent |
| `LocalOrigin::can_write` allows only owner and editor | Rights are checked per kind of change | Commenters add entries too |

## 2. The parts

```text
 web editors      desktop apps         connected agents        outside edits of the file
      \               |                 (MCP, API)                    |
       \              |                      |                file watcher + differ
        +-------------+----------+-----------+------------------------+
                                 |  typed intents, grouped
                     room (one writer per document)
           rights per kind · author set by server · limits · loop check
                                 |
                PostgreSQL: recent log, receipts, projections
                 |                       |                    |
        packs in R2 (older log)   checkpoint in R2      access record
          one object each        (quick opening)      (hash-linked)
```

## 3. The log entry

`collab_changes` stays the ordered log, one `lsn` per document. A migration adds, for every row:

| Column | Meaning |
|---|---|
| `kind` | `content`, `style`, `comment`, `suggestion`, `version`, `restore`, `undo`, `import` |
| `agent_id` | the agent, or null for a person. `actor_id` is always the person |
| `action_group` | one user action, used for undo and for the timeline |
| `refers_to_lsn` | what an undo or restore refers to |
| `caused_by_lsn` | the newest entry an agent had read when it made this change |

- The server derives `kind` from the validated effects, not from what the client says. A compound change with several kinds is refused unless the writer has the right to all of them, and is stored under the most restricted kind.
- `actor_id` and `agent_id` come from the session or the agent's grant. A client field naming a person is ignored and counted.
- Entries carry old and new values where the intent alone doesn't: `SetAttr`, `TextMark`, `TextUnmark`, `ListSet`, `SetMetadata`. The room fills the old value in from its state while it holds the writer lock.
- **Append only.** The service role has `INSERT` and `SELECT` on the log. Moving rows to packs is done by one security-definer function that checks the pack row first. A trigger refuses `UPDATE` and every other `DELETE`.

### Rights per kind

| | Owner, editor | Commenter | Viewer | Agent |
|---|---|---|---|---|
| Content, style | yes | no | no | if granted *edit* |
| Suggest | yes | no | no | if granted *suggest* or *edit* |
| Accept or reject | yes | no | no | never |
| Comment, reply | yes | yes | no | if granted *comment* or more |
| Resolve | yes | own threads | no | own threads |
| Name, restore | yes | no | no | never |

An agent's rights are the smaller of its grant and its person's rights now, checked again for every batch.

### Grouping

- The client sends typing after 300 ms of quiet, 1 s in any case, or 1 KB, whichever comes first (*proposed*). Another kind of change, moving to another place, or leaving the field ends the group.
- "Saved on device" still follows the local journal at once. Grouping never delays that.
- A drag, resize or colour picker sends live presence, then one entry at the end.

## 4. Where the bytes are

| Tier | Holds | Written |
|---|---|---|
| Room memory | The open document | — |
| PostgreSQL | The recent log | On every group. This is the durable save |
| R2 **checkpoint** | Engine snapshot, sidecar and manifest **in one object** | Every 5 minutes or 500 groups if changed, and when the last person leaves (*proposed*) |
| R2 **pack** | A closed range of log entries | See below |
| R2 **file copy** | The normal Word, Excel, PowerPoint, diagram or PDF file | When the last person leaves, at most once an hour while open, and on request |
| R2 **asset** | A picture, once per content hash and workspace | When added |

The file copy opens without Maktab or Loro. It is what protects people if the engine is ever replaced.

### Packs

```sql
CREATE TABLE history_packs (
  tenant_id uuid NOT NULL, workspace_id uuid NOT NULL, doc_id uuid NOT NULL,
  pack_id uuid NOT NULL,
  first_lsn bigint NOT NULL, last_lsn bigint NOT NULL,
  entries bigint NOT NULL, byte_len bigint NOT NULL,
  prev_digest bytea, digest bytea NOT NULL CHECK (octet_length(digest) = 32),
  dek_id uuid NOT NULL, blob_handle text COLLATE "C" NOT NULL,
  format smallint NOT NULL, sealed_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (tenant_id, workspace_id, doc_id, pack_id),
  UNIQUE (tenant_id, workspace_id, doc_id, first_lsn),
  CHECK (first_lsn >= 1 AND last_lsn >= first_lsn),
  CHECK (entries = last_lsn - first_lsn + 1)
);
```

- **Format 1:** header, then entries by column (lsn, time, author, agent, kind, group, references, intent, raw), compressed with zstd, then encrypted with the document key. An index at the end maps time and author to blocks, so the timeline can read a range of the object instead of all of it.
- **When:** the log tail is over 1 MB, or it is over 64 KB and older than 7 days (*proposed*). Below 64 KB it stays in PostgreSQL. One R2 write costs about as much as keeping 13 KB in Neon for a month, so tiny packs would cost more than they save.
- **Merge:** when a document has more than 32 packs under 4 MB, join them into one. Write and verify the new pack, switch the rows in one transaction, then delete the old objects.
- **Order of work:** freeze the range, write, read back, check digest and the chain to the previous pack, insert the row and remove the log rows in one transaction. A crash at any step leaves either the rows or the pack, never neither. Collect unreferenced objects later.
- **Holes are errors.** `first_lsn` must be one more than the last pack's `last_lsn`. A missing or changed pack stops packing for that document and raises an alert. The document still opens from its checkpoint.
- **Receipts** keep only what retries need. Packs keep every `op_id`, so an old change can't be added again.

### Opening

Latest checkpoint, then the log after it. If the checkpoint is damaged, use the previous one, then packs. Never replay from the start in normal use.

### Any moment in the past

Take the nearest checkpoint at or before the moment, then replay packs and log up to it. Checkpoints are thinned to keep this quick: all for a day, hourly for a week, daily for 90 days, monthly after (*proposed*). A thinned checkpoint loses no history. Named versions always keep theirs.

### Write budget

For any run: `writes = checkpoints + packs + file copies + new assets`, plus one nightly backup write for each changed object. A test counts them. Nothing else may write to R2.

## 5. What a person without history rights receives

**This is the easiest place to leak.** A full engine snapshot contains deleted text.

- Owners and editors receive full snapshots. Commenters and viewers receive a shallow one, cut at the moment they open the document.
- Later updates contain only what changed while they were watching.
- After a break longer than the updates kept for them, they get a new shallow snapshot, not the missing range.
- Changing someone from editor to viewer resets their session and asks the app to replace its local copy. What they already received can't be taken back, and the screen says so.
- **Spike before building:** prove that Loro's shallow export contains no deleted text, author or key from before the cut, for text, lists, maps and trees, and that a shallow viewer can follow a room with full history without raising its epoch. If it can't, send viewers a rendered or file projection instead.

## 6. Undo, restore, copy

- **Undo** creates an inverse change with `kind = undo` and `refers_to_lsn`. `UndoStep` already does this per action group. A group still only in the local journal is dropped instead. If it was already sent, treat it as saved.
- **Undo an agent's work** builds one inverse for all its groups in a document, oldest dependency last. Parts that people changed since are kept, listed, and left for the user.
- **Restore** works out the difference between now and then and applies it as one group. It doesn't start a new epoch, so other people keep editing. The epoch reset in S06-05 stays for incompatible schemas only.
- **Restore only styling** applies the same difference limited to `style`.
- **Save a copy without history** exports the current content into a new document with new ids and key. It takes no comments, suggestions, authors or earlier names, and cleans the file's own metadata. A test searches the bytes for deleted text.

## 7. Timeline

`GET /v1/workspaces/{w}/items/{i}/history?before=&author=&agent=&kind=` returns pages of groups: author, agent, time range, kinds, place, short text in the reader's language. Neighbouring groups by one author in one place within 10 minutes are shown as one row that opens.

`GET …/history/{lsn}/document` gives a read-only view of that moment. Compare is S06-05's algorithm with two positions instead of two stored versions.

## 8. Connected agents

```sql
CREATE TABLE agent_grants (
  tenant_id uuid NOT NULL, workspace_id uuid NOT NULL,
  agent_id uuid NOT NULL, owner_id uuid NOT NULL,
  display_name text NOT NULL CHECK (length(btrim(display_name)) BETWEEN 1 AND 80),
  client_id text NOT NULL,
  mode text NOT NULL CHECK (mode IN ('read','comment','suggest','edit')),
  created_at timestamptz NOT NULL DEFAULT now(),
  expires_at timestamptz NOT NULL, revoked_at timestamptz,
  PRIMARY KEY (tenant_id, workspace_id, agent_id)
);
CREATE TABLE agent_grant_documents (
  tenant_id uuid NOT NULL, workspace_id uuid NOT NULL,
  agent_id uuid NOT NULL, doc_id uuid NOT NULL,
  PRIMARY KEY (tenant_id, workspace_id, agent_id, doc_id)
);
```

- **Signing in:** OAuth 2.1 with PKCE through `auth.hamzalabs.dev`, as MCP's authorization describes. Check the current MCP specification when starting, because it still changes. Scripts can use a key that the user creates, shown once, stored as a hash, with the same grant and an end date.
- **Default:** suggest, chosen documents only, 90 days (*proposed*).
- **One core, two doors.** MCP tools and the REST API call the same typed operations, which become ordinary intents in the room. There is no second way to write.

| Tool | Notes |
|---|---|
| `list_documents` | granted ones only |
| `read_outline`, `read_part`, `search` | headings, ranges, cells, slides, shapes. Returns ids and the `lsn` it read at |
| `suggest_change`, `apply_change` | names the ids and the `lsn`. Refused with the current text if that part changed since |
| `add_comment`, `reply` | |
| `read_history` | only if its person may see it |
| `undo_my_changes` | its own only |

- **Not offered:** share, change access, delete, stop sharing, accept suggestions, manage agents.
- **Hostile text in documents:** results mark document text as content from other people. That lowers the risk but does not remove it, so safety rests on the narrow grant, suggest by default, and the missing tools.
- **Revoking** closes the agent's sessions and refuses its next change.

## 9. Files changed outside the app

For a shared document whose owner keeps a local file (S07-01, S07-04, S07-05).

1. Notice the change. Wait until size and time are unchanged for 2 s, at most 60 s under constant rewriting, and the file can be opened (*proposed*).
2. Skip it if the content hash equals what the app itself last wrote. This prevents our own save from coming back as an edit.
3. Parse with the app's engine, within its usual limits. If it fails, keep the document, wait for the next write, and say so after 60 s.
4. Compare with **the version the app last wrote to this file**, not with the live document. Match blocks by stored ids, then by content.
5. Turn the difference into intents based on that older position, and let the engine merge them. Record it as `import`, author the person, "changed outside Maktab".
6. If over half of the content would be removed, or matching is unsure, don't merge. Keep the outside file as a separate copy and ask.
7. Write the merged result back only after the file is quiet again.

For ZIP-based files, compare the parts first and parse only those that changed. Parts are never stored one by one.

## 10. Limits and loops

Starting values, all *proposed* server settings:

| | Limit | Over it |
|---|---|---|
| Editors in one document | 100 | join as a live viewer |
| Live viewers in one document | 500 | a copy that refreshes every 30 s |
| Groups from one person | 10 a second | the client groups more |
| Groups from one agent | 60 a minute, burst 120 | wait, with `Retry-After` |
| Agent groups per account | 20,000 a day | 6 a minute until the next day |
| Outside rewrites merged per file | 1 every 30 s | later ones are joined |

- People and agents have separate queues. When the server is busy, agents wait first.
- **Loop check:** if entries on the same part come from two agents in turn, each `caused_by` the other, 20 times without a person's change, pause both on that document and tell their people. One of them must resume it.
- A limit never drops an accepted change.

**Usage** is counted per account and day: groups, agent groups, bytes in the log, packs and copies, R2 reads and writes, room minutes, bytes sent. Counts only, no content.

## 11. Access record

`audit_entries`, `audit_head` and `audit_checkpoints` exist (`0606_quarantine_audit.sql`), with a hash linking each entry to the one before. Still needed:

- Events for open, download, print, copy, agent granted and revoked, history opened, copied without history, deleted, restored and purged. At most one "open" per person, document and hour.
- Signed checkpoints written to storage with a retention lock, so that a person with database access can't rewrite the past unnoticed. R2 bucket locks are a candidate. Test that an administrator token can't shorten the lock.
- An owner's view and an export with a small checker program that verifies the chain without our server.
- If writing the entry fails, sharing and access changes fail too. Opening a document continues, and the missing entry is queued and reported.

## 12. Deleting

`drive/trash.rs` and `TRASH_RETENTION_HOURS = 720` exist. The purge must now also remove log rows, receipts, packs, checkpoints, file copies, agent grants for the document, comment tables, search entries and assets no other document uses.

1. Close the room and refuse new sessions.
2. Record the purge in the restore ledger, so a restored backup repeats it before opening.
3. Destroy the document key, then delete rows and objects in small steps that can be repeated.
4. Check that nothing with the document's id is left, then write the one line in the access record.

Purge works only on whole documents. No function takes a range of the history.

## 13. Security checks

| Risk | Answer |
|---|---|
| Deleted text reaches a viewer | Section 5, with a byte search in tests |
| Forged author | Author comes from the session only |
| An agent goes beyond its person | Rights are compared again for every batch |
| An agent is tricked by text in a document | Narrow grant, suggest first, no dangerous tools |
| Someone rewrites the history in the database | Pack digests are chained, and their heads are included in the signed audit checkpoints |
| A crafted file or pack exhausts the server | Existing parser limits, plus limits on entries and expanded size per pack |
| Cost attack through a public link | View only, cached copy, limits per link |

## 14. What to measure first

These replace the estimates in spec 04. Record them in `docs/spikes/`.

1. Bytes per entry in PostgreSQL and in a pack, for an hour of typing, spreadsheet work, shape moves and a nonstop agent.
2. Time to open a document with 1 million changes, and to show one of its old moments.
3. Server memory and traffic with 5, 25 and 100 people in one document.
4. The shallow export spike of section 5.
5. Outside rewrites: how many of 100 real saves by Word, Excel, PowerPoint, LibreOffice and python tools merge correctly.
