# S09-04 — Web editors: edit together

| Field | Plan |
|---|---|
| Epic | 9 · Live documents, history and agents |
| Status | Ready to build, not started |
| Needs first | S09-01, S09-10 (#69), S05-03, S05-04 to S05-07 for the app, and a server that is online |
| Spec and design | [Spec 04](../../spec/04-live-documents-history-and-agents.md) · [Design 09](../../system-design/09-document-history-and-agents-design.md), sections 2 to 5 |

## User story

**EN** — As someone invited to a document, I want to edit with others in my browser and see them as they type.

**AR** — بصفتي شخصًا مدعوًّا إلى مستند، أريد أن أحرر مع الآخرين في متصفحي وأن أراهم وهم يكتبون.

## Where

- `crates/maktab-web/src/{session,worker_host}.rs` and each app's folder
- `crates/maktab-collab/src/`: one adapter per app
- `crates/maktab-server/src/http/`: the live connection. No route for it was found at `dff005c`

New paths are proposals. Check the current code before starting.

## Steps

1. Check that the limits of S09-10 (#69) are on.
2. Send commenters and viewers only what design section 5 allows: snapshot, replay, broadcast and answers to requests for missing changes. Until this passes, only owners and editors can join a live room.
3. Connect Nosos first, then Jadawel, Shara2e7, Rosoom, and Wathaeq for comments and pages.
4. Show people, cursors and selections. Dragging is live, and only its end is a change.
5. Show the state in words: saved on this device, saved, offline, no longer shared.
6. Merge after a break. Keep what can't be merged as a separate copy.
7. More than 100 editors: later ones watch.

Each app is its own pull request and can be released on its own.

## Tests to write first

- Three browsers type in the same Arabic paragraph, with one cut off for ten minutes, and end the same.
- Typing with an input method while others change the same line never loses or moves letters.
- Access is taken away during an edit: nothing more is received or accepted.
- The server restarts during typing: nothing marked as saved is missing.
- Search every byte sent to a commenter and a viewer for text deleted before they opened it, also after a long break, with two people editing at once, and after a change from editor to viewer.
- A commenter's comment lands on the same words for an editor, also while others type.
- The 101st editor is told why they can only watch, and gets in when a place is free.
- The strict content security policy and the launcher size limit still hold.

## Done when

- [ ] People can edit each of the five document types together in Chromium, Firefox and Safari's engine.
- [ ] The page never says "saved" before the server has it.
- [ ] Every message exists in Arabic and English, and every new screen works right to left, by keyboard, with a screen reader, and in light and dark.
- [ ] All tests pass in GitHub Actions, and an independent review finds nothing that blocks it.
