# Live documents: execution plan

**Status: saved for when its time comes. Not started** (written 2026-12-25). It carries out [spec 04](../spec/04-live-documents-history-and-agents.md) with [design 09](../system-design/09-document-history-and-agents-design.md) and the [Epic 9 stories](../stories/INDEX.md#epic-9--live-documents-history-and-agents-14-stories).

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
| Phase 0 and 1 | The server program (Maktab PR #128) is merged |
| Phase 2 | The owner has chosen a server host and approved its monthly cost |
| Everything later | The gate of the phase before it is passed |

## Lane A — with the server, in this order

### Phase 0 — Nothing can be lost
- [ ] S09-01 step 1: stop pruning log rows. **Must be merged before any real document is shared.**
- [ ] #70: recovery tracking survives a restart.
- [ ] Measurements 1 to 3 and the shallow export spike (design, section 14).

**Gate:** the measurements are written in `docs/spikes/`, and the design is corrected with them.

### Phase 1 — The history
- [ ] S09-01 One ordered history
- [ ] S09-02 History packs and write budget
- [ ] S09-10 Usage counts and limits, with #69

**Gate:** a document with 1 million changes is rebuilt exactly from packs, after stopping the server at every step. R2 writes equal the planned number.

### Phase 2 — Editing together, invited people only
- [ ] S09-04 Nosos in the browser, then the other apps
- [ ] S09-06 Comments
- [ ] S09-12 Delete and 30 days, with #84
- [ ] S09-13 the "My documents" list only (#132)
- [ ] Nightly backup and a first restore test that passed

**Gate, before anyone outside is invited:** every point of #84 is done, a restore test passed on this version, limits hold under load, a security review found nothing open, and the privacy text says what is stored, where and for how long.

### Phase 3 — Desktop
- [ ] S09-05 Jadawel and Wathaeq, then Nosos, Shara2e7, Rosoom

**Gate for each app:** desktop and browser edit the same document through a lost connection. Without an account the app makes no request.

### Phase 4 — History people can use, and review
- [ ] S09-03 Timeline, compare, restore, copy without history
- [ ] S09-07 Suggestions for each app

**Gate:** the search for deleted text in everything sent to viewers finds nothing.

### Phase 5 — Agents
- [ ] S09-08 Connected agents, at first for a few people the owner chooses
- [ ] S09-09 Files changed by other programs
- [ ] One month of real counts, then the owner sets the free allowance

**Gate, before it opens to everyone:** a review by someone who tries to make an agent do what it must not.

### Phase 6 — For companies and the public
- [ ] S09-11 Access record, with legal advice
- [ ] S09-13 Public links, once a named person handles reports

## Lane B — without the server, at the same time

- [ ] S09-14 Parity tables and the check on claims. **First**, because it orders the rest.
- [ ] S09-06 desktop part: comments in Jadawel and Shara2e7 files
- [ ] S09-07 desktop part: tracked changes in a new Word file from Nosos
- [ ] S09-09 step 1: collect real rewrites as test files
- [ ] Everyday editing gaps in spec 04, section 9, one issue each in the app's repository

## What depends on what

```text
#128 server ──► S09-01 ──► S09-02 ──► S09-12 ──┐
   │              │  └───► S09-10 (#69) ───────┤
   │              ├──────► S09-06 ─────────────┤
   │              └──────► S09-04 ─────────────┴──► invite people
   │                          ├──► S09-05 ──► S09-09
   │                          └──► S09-07 ──► S09-08
   └─► S04-05 audit ───────────────► S09-11
S09-02 ──► S09-03            S09-13 public links: last
```

## The owner's part

| What | Before |
|---|---|
| Choose the server host and approve the monthly cost | Phase 2 |
| OK for each command on the real database | Every time |
| Accept how long backups are kept | Phase 2 |
| Set the free agent allowance | End of phase 5 |
| Legal advice on the access record and viewers' names | Phase 6 |
| Name who handles reports of bad public links | Phase 6 |
| Any storage plan ([spec 05](../spec/05-storage-plan-option.md)) | Only if wanted. Nothing here waits for it |

## Rules for every story

- Tests first. Build, lint and test in GitHub Actions. No test or check is removed, skipped, loosened or run less often.
- Each part stays switched off on the server until its gate is passed, and can be switched off again without losing documents.
- Changes to the database only add, until every running server knows the new form.
- Independent review for every pull request. For S09-01, 02, 03, 08, 09, 11 and 12 it includes trying to lose data or see something forbidden.
- Commands on the real database are shown to the owner first, with what they do and cost.
- No document content, names or links in logs, issues, screenshots or test files.
- When a story is done, update its status, the tables in spec 04 and the guide pages, in both languages.
