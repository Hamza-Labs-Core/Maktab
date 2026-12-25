# S09-07 — Suggest, accept and reject, styling included

| Field | Plan |
|---|---|
| Epic | 9 · Live documents, history and agents |
| Status | Ready to build, not started |
| Needs first | S09-01, S09-04 for the app, S05-04 |
| Spec and design | [Spec 04](../../spec/04-live-documents-history-and-agents.md) · [Design 09](../../system-design/09-document-history-and-agents-design.md), section 3 |

## User story

**EN** — As a careful editor, I want to suggest changes that someone else accepts or rejects.

**AR** — بصفتي محررًا حريصًا، أريد أن أقترح تغييرات يقبلها غيري أو يرفضها.

## Where

- `crates/maktab-collab/src/suggest/`
- Nosos core: write tracked changes into a new Word file
- Web and Slint review bar

New paths are proposals. Check the current code before starting.

## Steps

1. Nosos, desktop: write tracked changes in a new Word file. This part needs no server and can start today.
2. Suggest text, styling, lists and tables in Nosos.
3. Suggest cells and formats in Jadawel, shapes and text in Shara2e7 and Rosoom.
4. Accept or reject one, one person's, or all.
5. Before saving to a format that can't hold suggestions, say what is left out and offer a choice.

## Tests to write first

- Accept and reject give the same result in any order that doesn't conflict.
- Someone edits inside a suggestion: both survive.
- A styling suggestion becomes a tracked formatting change in Word.
- Word opens the file, and accepting all there gives the same text as in Nosos.
- An agent can't accept its own or any suggestion.

## Done when

- [ ] Suggestions work in Nosos, Jadawel, Shara2e7 and Rosoom.
- [ ] Tracked changes survive going to Word and back.
- [ ] Every message exists in Arabic and English, and every new screen works right to left, by keyboard, with a screen reader, and in light and dark.
- [ ] All tests pass in GitHub Actions, and an independent review finds nothing that blocks it.
