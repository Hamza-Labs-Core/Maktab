# Live documents: execution plan

**Status: saved for when its time comes. Not started** (written 2026-12-25). It carries out [spec 04](../spec/04-live-documents-history-and-agents.md) with [design 09](../system-design/09-document-history-and-agents-design.md) and the [Epic 9 stories](../stories/INDEX.md#epic-9--live-documents-history-and-agents-16-stories).

## Start here

1. Read spec 04. Its decisions are the owner's and are not up for debate while building.
2. Check that the facts are still true. They were read at commit `dff005c`:
   - [ ] `CompactionConfig::prune_covered_hot_rows` still defaults to `true` in `crates/maktab-server/src/collab/compactor.rs`.
   - [ ] `collab_changes` in `0803_collab_log.sql` has no agent column.
   - [ ] `crates/maktab-collab/src/` has no adapter for any app.
   - [ ] No HTTP route opens a live room.
   - [ ] R2, Neon and MCP: current prices and specification.
3. Correct the design where they changed, in the same pull request as the first story.
4. Take the first story whose needs are met. One story is one or more pull requests, never half a story left on.

## When to start

| Work | Starts when |
|---|---|
| **Lane B**, needs no server | Any time |
| Phase 0 and 1 | Any time. The server program was merged on 2026-12-25 (#128) |
| Phase 2 | The owner has chosen a server host and approved its monthly cost |
| Everything later | The gate of the phase before it is passed |

## Lane A — with the server, in this order

### Phase 0 — Nothing can be lost
- [ ] S09-01 step 1: stop pruning log rows. **Must be merged before any real document is shared.**
- [ ] #70: recovery tracking survives a restart.
- [ ] Measurement 1 for database rows, with a prototype for packs; measurement 2 with a generated document; and the clean projection spike (design, section 14).

**Gate:** the measurements are written in `docs/spikes/`, and the design is corrected with them.

### Phase 1 — The history
- [ ] S09-01 One ordered history
- [ ] S09-02 History packs and write budget
- [ ] S09-10 Usage counts and limits, with #69

**Gate:** a document with 1 million changes is rebuilt exactly from packs, after stopping the server at every step. R2 writes equal the planned number.

### Phase 2 — Editing together, invited people only
- [ ] S05-03 Presence, then the adapter of each app (S05-04 to S05-07)
- [ ] S09-04 Nosos in the browser, then the other apps
- [ ] S09-06 Comments on the web, with S06-04
- [ ] S09-03 step 7 only: copy without history, and the warning before sharing
- [ ] S09-15 Backups and restore test
- [ ] S09-12 Delete and 30 days, with #84
- [ ] S09-13 the "My documents" list only (#132)
- [ ] Measurement 3: server memory and traffic with 5, 25 and 100 people

**Gate, before anyone outside is invited:** the search for deleted text in everything sent to viewers and commenters finds nothing, every point of #84 is done, a restore test passed on this version, limits hold under load, a security review found nothing open, and the privacy text says what is stored, where and for how long.

### Phase 3 — Desktop
- [ ] S07-01 to S07-03, then S07-04 and S07-05 for each app
- [ ] S09-05 Jadawel and Wathaeq, then Nosos, Shara2e7, Rosoom
- [ ] S09-06 Comments live on the desktop
- [ ] S09-16 Closing an account, holds and removal required by law, before sharing opens to everyone

**Gate for each app:** desktop and browser edit the same document through a lost connection. Without an account the app makes no request. Before sharing opens to everyone, S09-16 is done.

### Phase 4 — History people can use, and review
- [ ] S06-05 Compare, then S09-03 Timeline, compare and restore
- [ ] S09-07 Suggestions for each app

**Gate:** every moment of a test document can be shown and restored while others type, and the search for deleted text still finds nothing.

### Phase 5 — Agents
- [ ] S04-02 Native sign in
- [ ] S09-08 Connected agents, at first for a few people the owner chooses
- [ ] S09-09 Files changed by other programs
- [ ] One month of real counts, then the owner sets the free allowance

**Gate, before it opens to everyone:** a review by someone who tries to make an agent do what it must not.

### Phase 6 — For companies and the public
- [ ] S04-05 Real signing key and locked storage
- [ ] S09-11 Access record, with legal advice
- [ ] S09-13 Public links, once a named person handles reports

## Lane B — without the server, at the same time

- [ ] S09-14 Parity tables and the check on claims. **First**, because it orders the rest.
- [ ] S09-06 desktop part: comments in Jadawel and Shara2e7 files
- [ ] S09-07 desktop part: tracked changes in a new Word file from Nosos
- [ ] S09-09 step 1: collect real rewrites as test files
- [ ] Everyday editing gaps in spec 04, section 9, one issue each in the app's repository

## What depends on what

Each story's "Needs first" line is the full list. The main path:

```text
S09-01 ──► S09-02 ──► S09-12 ──► S09-13 list
   │          │           └────► S09-16 (also S09-15)
   │          └─────► S09-03 (with S06-05)
   ├─────► S09-10 (#69) ──► S09-04 per app ──► S09-05 ──► S09-09
   │                           ├──► S09-06 web
   │                           └──► S09-07 ──► S09-08 (also S09-10, S04-02)
   └─────► S09-11 (also S04-05)
server online ──► S09-15 ──► S09-12 step 5
S09-14 needs nothing.   S09-13 public links come last.
Invite people: S09-01, 02, 04, 06 web, 10, 12, 13 list, 15, and S09-03 step 7.
```

## The owner's part

| What | Before |
|---|---|
| Choose the server host and approve the monthly cost | Phase 2 |
| OK for each command on the real database | Every time |
| Accept how long backups are kept | Phase 2 |
| Set the free agent allowance | End of phase 5 |
| Legal advice on closing accounts, holds and the names left in others' documents | End of phase 3 |
| Legal advice on the access record and viewers' names | Phase 6 |
| Name who handles reports of bad public links | Phase 6 |
| Any storage plan ([spec 05](../spec/05-storage-plan-option.md)) | Only if wanted. Nothing here waits for it |

## Rules for every story

- Tests first. Build, lint and test in GitHub Actions. No test or check is removed, skipped, loosened or run less often.
- Each part stays switched off on the server until its gate is passed, and can be switched off again without losing documents.
- Changes to the database only add, until every running server knows the new form.
- Independent review for every pull request. For S09-01, 02, 03, 04, 08, 09, 11, 12, 15 and 16 it includes trying to lose data or see something forbidden.
- Commands on the real database are shown to the owner first, with what they do and cost.
- No document content, names or links in logs, issues, screenshots or test files.
- When a story is done, update its status, the tables in spec 04 and the guide pages, in both languages.
