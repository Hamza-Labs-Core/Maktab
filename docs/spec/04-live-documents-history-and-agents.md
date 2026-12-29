# 04 — Live documents: editing together, history, review and agents

**Decided by the owner on 2026-12-24 and 2026-12-25.** This page adds to [03 — Sharing only](03-sharing-only.md), which still applies: only a document someone chooses to share is on the server. Where specs 00–02, the system designs or older stories disagree with this page, this page wins.

- Design: [09 — Document history and agents](../system-design/09-document-history-and-agents-design.md) · [10 — Unified agent platform](../system-design/10-unified-agent-platform-design.md)
- Agent authoring, review & styling spec: [06 — Agents across desktop apps and web apps](06-agent-authoring-review-and-styling.md)
- Plan: [Live documents: execution plan](../plans/live-documents-plan.md) · [Unified agents execution plan](../plans/unified-agents-plan.md)
- Stories: [Epic 9](../stories/INDEX.md#epic-9--live-documents-history-and-agents-16-stories)
- Issues: #69, #70, #84, #132, #133, #134

**Status: ready to build, not started.** Text marked *proposed* is a starting value, not an owner decision. It can change without changing this page's rules.

## 1. The decisions

1. **Sharing means editing together.** Everyone with edit rights types in the same document at the same time. View only and comment only are choices the owner can make.
2. **A document is a list of changes.** The current document is the result of that list. Full copies exist only so that it opens quickly.
3. **Every change is treated the same, however small:** text, styling, cells, shapes, moves, comments, replies, resolving, suggestions, naming a version and restoring one.
4. **Every change says who made it.** If an agent made it, it names the agent and the person the agent works for.
5. **The history only grows.** Nobody can change or erase an entry, including the owner. Undoing something already saved is a new change.
6. **A document can be deleted.** It is gone for good after 30 days, with its history.
7. **People bring their own agents.** Maktab has no agent of its own and pays for no AI model. That may change later.
8. **Office parity is the goal, not yet a claim.** See section 9.

## 2. Editing together

- Everyone sees each other's changes, cursors and names as they happen.
- It is the same document in the browser and in the desktop apps.
- Without internet, people keep typing. Their changes merge when they are back.
- When someone loses access, they stop receiving and sending changes at once, even in the middle of an edit.
- Editing needs an account. A link that anyone can open is view only.
- *Proposed:* up to 100 people editing one document at once. Those who come later watch live and are told why.

## 3. One history

| Recorded | Not recorded |
|---|---|
| Text, styling, cells, formulas, shapes, slides, pages | Cursors, selections, who is online |
| Comments, replies, resolve and reopen | Zoom, scroll, personal filter views |
| Suggestions, accept and reject | Steps in the middle of a drag or a colour choice |
| Naming, restoring, and importing an outside edit | Sharing changes, which go to the access record (section 7) |

- **Small changes are kept, not rows.** Typing is sent and stored in short groups. Every letter is still in the history. The screen shows "Sara edited the introduction", not 200 lines.
- **Styling counts like text.** The history keeps the old and the new value, and a person can restore only the styling.
- **Two people at once.** Different changes to the same words are both kept, such as bold and blue. If both set the same thing, everyone ends up with the same value and the other one stays in the history.
- **Undo** affects only your own changes, never someone else's edit or comment. An edit undone before it was saved never enters the history. While online, saving takes moments, so nearly every undo is recorded.
- **Restore** adds a new change on top. It can be undone too. It never changes comments.
- **PDFs:** comments, highlights and page changes are ordinary changes. Only a rewrite of the PDF's own content, or of other content that can't be expressed as changes, keeps whole versions: every one for a day, then hourly, daily and monthly. Named and signed ones are kept until the document is deleted. The timeline shows them in the same list.
- **Who can see it:** the owner and editors. Commenters and viewers don't, unless the owner turns it on for that document, and the server must not send them deleted text at all.

### Deleted text stays in the history

A password typed by mistake and deleted is still in the history. There is no erase. Two things help:

- **Save a copy without history** makes a new, separate document from the current content only.
- Before sharing with someone who will see the history, the screen says so and offers that copy.

## 4. Comments and review

- Comments and replies in all five apps. They stay attached when their text, cell or shape moves. If it is deleted, the comment is marked as detached and never jumps to another place.
- A mention tells a person. It never gives them access.
- **Suggestions** cover text, styling, cells and shapes. An editor accepts or rejects them one by one or all together.
- In files, suggestions and comments are saved the way Word, Excel and PowerPoint understand them. Where the format has no such thing, the app says what will be left out before saving.

## 5. Agents that belong to users

There are two kinds, and both are supported.

**Connected agents.** The user connects an assistant, script or automation through a standard connection (MCP) or a plain API.
- The user approves each agent in the browser and chooses the documents, the rights, and an end date.
- A new agent starts with **suggest only**. The user can allow direct edits.
- An agent never has more rights than its user. It can't share, delete, stop sharing, change access or approve other agents.
- Its changes show its name and its user's name, and can all be undone in one step.
- Text in a document is content for the agent, not an order. The connection says so to the agent, and dangerous actions are not offered at all.

**Agents that edit the file on the computer.** They rewrite the file without knowing about Maktab, and we can't tell them apart from the user.
- The app waits until the file is quiet, works out what changed, and adds only that to the history.
- Other people's edits are never overwritten. If a change can't be merged safely, both versions are kept and the user is told.
- A damaged or half-written file never replaces a good document.

**Limits.** A busy agent slows down with a clear message. People's own editing is never slowed because of an agent. Two agents that keep answering each other are paused.

## 6. Versions and going back

- A version is a **place in the history**, not a copy. Anyone who can see the history can open the document as it was at any moment.
- Versions can be named. Any two can be compared, side by side or in one view, in Arabic and English.
- The history can be filtered by person, agent and time.

## 7. The access record

The history answers what happened **in** the document. The access record answers what happened **to** it: opened, downloaded, printed, copied, shared, rights changed, agent approved or removed, sharing stopped, deleted, restored, signed.

- Entries are written by the server only. Each is linked to the one before it, so a changed or missing entry can be detected.
- Nobody can edit or remove an entry through the product, including Hamza Labs staff.
- The owner can read and export it for their documents. People are told that opening a document is recorded.
- It holds no document content.

## 8. Deleting

| When | What happens |
|---|---|
| Deleted by the owner | It goes to the owner's Trash. Links and everyone else's access stop at once |
| During 30 days | The owner can restore it with its history, comments and people |
| After 30 days | Content, history, versions, comments and pictures are removed for good |

- Only the owner can delete. **Stop sharing** (spec 03) puts the server copy on the same 30-day path.
- A document held for legal reasons, such as a signed contract, is kept until the hold ends.
- Backups can hold a deleted document a little longer. The longest time is stated to users. *Proposed:* backups are kept 30 days, so 60 days in total. A restored backup deletes those documents again before anyone can open them.
- The access record keeps that it was deleted, when and by whom.
- Deleting an account, and removals the law requires, delete whole documents. They are never a way to remove single entries.

## 9. Compared with Office

Checked against the apps' guides on 2026-12-25. **No page or store text may say "parity with Office" or "full compatibility" until its row is done and tested** (story S09-14).

| | Works today | Still missing |
|---|---|---|
| Editing together | The merge engine, the server's change log and the native SDK are written | The server online, app adapters, web and desktop connection |
| History | The server records each change and its author | Permanent storage, timeline, compare, restore |
| Nosos review | Tracked changes in the open Word file with an author name, shows Word comments | Adding comments live, comparing versions, tracked changes in a new Word file |
| Jadawel review | Keeps Excel comments in the file | Showing, adding and answering them |
| Shara2e7 review | Keeps PowerPoint comments and answers in the file | Showing, adding and answering them |
| Rosoom review | Not listed in the guide | Comments, compare |
| Wathaeq review | Highlights, comments and replies | Doing it live |
| Access record | The linked record exists in the server | Storage that can't be altered, a screen, an export |

Everyday editing gaps, each a story in its own app and independent of the server:

- **Nosos:** merge and split table cells, column widths, crop and drag pictures, charts and SmartArt on the page, comparing two files.
- **Jadawel:** fill series by dragging, changing every kind of chart, pivot tables, printed headers and footers, inserting pictures, saving `.ods`. Check its current guide first, because it moves quickly.
- **Shara2e7:** animations and transitions, merging table cells, editing charts, video and sound, saving `.odp`.
- **All:** accessible PDF export, grammar checking.

Where Maktab can be better: agents that suggest instead of overwrite, one history for text, comments and agents, the same review screens in every app, and Arabic throughout.

## 10. What it costs us

Prices checked 2026-12-24/25: Cloudflare R2 $0.0185 per GB each month, $4.50 per million writes, $0.36 per million reads, no fee for downloads (rate from 2027-01-01, existing subscriptions from 2027-03-15). Neon Launch $0.106 per compute hour and $0.35 per GB each month. **Everything else here is an estimate until S09-10 measures it.**

Three rules keep it low:

1. **R2 charges per write, whatever the size.** Group changes. Never store parts of a file as separate objects. A full copy is one object, written every few minutes and only if something changed.
2. **Neon storage costs about 19 times more than R2.** Keep only recent changes there and move the rest into packs in R2.
3. **Never re-read everything.** Sync asks "what changed since X?".

| Case | Estimate per month |
|---|---|
| A stored 5 MB document with backup | under $0.0002 |
| 5 people typing in one document 4 hours every workday | $0.30 |
| 100 people all typing nonstop in one document for 20 hours | $5 |
| One agent editing nonstop, with no limit | under $1 |
| The same agent, if every save were a full 5 MB copy every 5 seconds and all were kept | $30 in the first month, then $50 more each month |
| All changes of that agent's first year, left in Neon | $6.50 |
| The same changes packed in R2 | $0.03 |
| Shared base | $30 |

What these assume, so that they can be checked:
- Each person or agent makes one group of changes a second. A group takes about 600 bytes in Neon and 50 in a pack.
- Each group is sent to everyone else in the document as about 200 bytes. The server's host charges $0.02 per GB for that.
- The base is a small server ($7), the smallest Neon compute always awake ($19), and a few dollars for storage and backups.
- With the limits proposed in design 09, one agent makes about 26,600 groups a day, not 86,400.

## 11. Not part of this

- A cloud drive or a storage plan. That is a separate choice with its own page: [05 — Storage plan option](05-storage-plan-option.md). **It is not decided.**
- An agent made by Maktab.
- Public links that anyone can edit without an account.

## 12. Still to decide

None of these stops the first phases. Each names the phase that needs it.

| Question | Needed before | Proposed answer |
|---|---|---|
| How much agent activity is free? | Agents open to everyone (phase 5) | Measure for a month first, then set it |
| How long are backups kept? | Sharing opens (phase 2) | 30 days |
| How long is the access record kept after a document is gone? | Access record screen (phase 6) | 12 months, with legal advice |
| May viewers' names be shown to the owner in the access record? | Phase 6 | Yes for signed-in people, and say so when they open it. Legal advice needed |
