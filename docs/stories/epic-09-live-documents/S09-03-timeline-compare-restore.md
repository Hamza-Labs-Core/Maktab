# S09-03 — Timeline, compare, restore and copy without history

| Field | Plan |
|---|---|
| Epic | 9 · Live documents, history and agents |
| Status | Ready to build, not started |
| Needs first | S09-01, S09-02, S06-05. Step 7 needs only S09-01 and S09-04 |
| Spec and design | [Spec 04](../../spec/04-live-documents-history-and-agents.md) · [Design 09](../../system-design/09-document-history-and-agents-design.md), sections 5 to 7 |

## User story

**EN** — As an editor, I want to see who changed what, compare two moments and go back, without losing later work.

**AR** — بصفتي محررًا، أريد أن أرى من غيّر ماذا، وأن أقارن بين لحظتين وأن أعود إلى إحداهما دون فقدان العمل اللاحق.

## Where

- `crates/maktab-server/src/collab/history.rs` and its routes
- `crates/maktab-collab/src/diff/` from S06-05
- `crates/maktab-web/src/`: history panel
- Shared Slint kit: the same panel for the desktop apps

New paths are proposals. Check the current code before starting.

## Steps

1. Use the result of the clean projection spike from phase 0. Build the owner's switch that lets commenters or viewers see the history of one document.
2. List groups with filters for person, agent, time and kind.
3. Show the document at any moment, read only.
4. Compare two moments with the algorithm of S06-05.
5. Restore as one new group, for everything or only styling, while others keep editing.
6. Name a version.
7. Save a copy without history, and the warning before sharing. **This step is part of phase 2**, because invited editors see the whole history.

Versions are positions in the log. A named version keeps its checkpoint. Only signing, Stop sharing and whole versions of files that can't be expressed as changes write a `versions` row.

## Tests to write first

- Search every byte sent to a viewer and a commenter for text deleted before they opened it.
- The same after a long break, after a change from editor to viewer, and in the copy without history, including the file's own metadata.
- Restore while two people type: nothing they typed is lost.
- Undo a restore.
- A commenter asking for the history is refused, unless the owner allowed it.
- Arabic: letters with marks, mixed direction, and moved paragraphs compare correctly.

## Done when

- [ ] Any moment of a document can be opened, compared and restored. PDFs show their whole versions in the same list.
- [ ] Nobody without history rights receives deleted text.
- [ ] S06-05's own acceptance list passes with versions as positions.
- [ ] Every message exists in Arabic and English, and every new screen works right to left, by keyboard, with a screen reader, and in light and dark.
- [ ] All tests pass in GitHub Actions, and an independent review finds nothing that blocks it.
