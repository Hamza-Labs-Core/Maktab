# S09-06 — Comments and replies in every app

| Field | Plan |
|---|---|
| Epic | 9 · Live documents, history and agents |
| Status | Ready to build, not started |
| Needs first | S09-01 and S06-04. S09-04 for the app on the web, S09-05 on the desktop. The desktop part for files needs nothing |
| Spec and design | [Spec 04](../../spec/04-live-documents-history-and-agents.md) · [Design 09](../../system-design/09-document-history-and-agents-design.md), section 3 |

## User story

**EN** — As a reviewer, I want to comment and get answers in any document, and have comments stay with what they are about.

**AR** — بصفتي مراجعًا، أريد أن أعلّق وأن أتلقى الردود في أي مستند، وأن تبقى التعليقات مرتبطة بموضعها.

## Where

- `crates/maktab-server/src/drive/comments.rs` and S06-04's tables, filled from the log
- `crates/maktab-collab/src/anchors.rs`
- Web panel, shared Slint panel
- Jadawel and Shara2e7 cores: read and write Excel and PowerPoint comments

New paths are proposals. Check the current code before starting.

## Steps

1. Make each comment action a log entry. Fill the tables from the log in the same transaction.
2. Desktop first, without a server: show, add, answer and resolve comments in Jadawel and Shara2e7 files. This part can start today.
3. Show the same panel in all apps.
4. Tell people who were mentioned, at once in the app and grouped by mail.

## Tests to write first

- Rebuild the comment tables from the log: identical.
- Move, copy, sort and delete the text, row or shape: the comment follows or is marked as detached.
- Excel and PowerPoint open the saved file and show the same comments, answers and names. Both kinds of Excel comments are covered.
- A mention of someone without access shares nothing.
- Undo by one person leaves the other person's comment.

## Done when

- [ ] All five apps show, add, answer and resolve comments.
- [ ] A file sent to an Office user shows them too.
- [ ] Every message exists in Arabic and English, and every new screen works right to left, by keyboard, with a screen reader, and in light and dark.
- [ ] All tests pass in GitHub Actions, and an independent review finds nothing that blocks it.
