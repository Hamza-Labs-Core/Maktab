# S09-13 — My documents, and safe public links

| Field | Plan |
|---|---|
| Epic | 9 · Live documents, history and agents |
| Status | Ready to build, not started |
| Needs first | S09-12 and #132 for the list. S04-05, S06-02 and S06-07 for public links |
| Spec and design | [Spec 04](../../spec/04-live-documents-history-and-agents.md) · [Design 09](../../system-design/09-document-history-and-agents-design.md), sections 7, 10 and 13 |

## User story

**EN** — As a user, I want one list of what I share and what is shared with me, and links I can post anywhere safely.

**AR** — بصفتي مستخدمًا، أريد قائمة واحدة بما أشاركه وما يُشارك معي، وروابط يمكنني نشرها في أي مكان بأمان.

## Where

- `crates/maktab-server/src/drive/{sharing,links}.rs`
- `workers/edge-gateway/`
- Web and shared Slint list

New paths are proposals. Check the current code before starting.

## Steps

1. The list as described in #132, with the Trash of S09-12.
2. Public links: view only, with an end date, and a cached copy that refreshes.
3. A "Report" button, a queue to handle reports, and removal within a stated time. The owner of the service must name who does this.
4. A separate web address for content from the public, so that a bad file can't harm the address of the apps.
5. Scan uploaded files (S04-05), and lower limits for new accounts.
6. Open public links last.

## Tests to write first

- A right taken away disappears from the list at once.
- A public link shows no history, comments, names or other versions.
- A link opened a million times costs only cached reads. Test the arithmetic at a smaller size.
- A removed document stops at every cache within the stated time.
- Files can't run scripts on the address of the apps.

## Done when

- [ ] The list is the same on the web and in every desktop app.
- [ ] Public links are off until reports are handled by a named person.
- [ ] Every message exists in Arabic and English, and every new screen works right to left, by keyboard, with a screen reader, and in light and dark.
- [ ] All tests pass in GitHub Actions, and an independent review finds nothing that blocks it.
