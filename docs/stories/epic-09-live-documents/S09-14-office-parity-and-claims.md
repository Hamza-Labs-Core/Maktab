# S09-14 — Office parity: what is true, and what we may say

| Field | Plan |
|---|---|
| Epic | 9 · Live documents, history and agents |
| Status | Ready to build, not started |
| Needs first | None |
| Spec and design | [Spec 04](../../spec/04-live-documents-history-and-agents.md) · [Design 09](../../system-design/09-document-history-and-agents-design.md), and only section 9 of the spec matters here |

## User story

**EN** — As someone choosing an office suite, I want to know exactly what works before I switch.

**AR** — بصفتي شخصًا يختار حزمة مكتبية، أريد أن أعرف ما الذي يعمل بالضبط قبل أن أنتقل إليها.

## Where

- `docs/parity/`: one table for each app
- `scripts/site/check.py`: a check on claims
- The apps' own repositories: one issue for each gap

New paths are proposals. Check the current code before starting.

## Steps

1. For each app, list what people use most in Word, Excel, PowerPoint, Visio and Acrobat. For each: works, partly, kept in the file, missing. Link the test or the guide page that proves it.
2. File an issue for each gap in the app's own repository, in the order people need them.
3. Build the everyday gaps in spec 04, section 9, alongside the server work.
4. Make the website check refuse "parity" and "full compatibility" wording that no table row supports.

## Tests to write first

- The check fails on a page with an unsupported claim, in English and in Arabic.
- Every "works" row has a link that exists.

## Done when

- [ ] Each app has a table that matches its latest release.
- [ ] The website says nothing the tables don't support.
- [ ] Every message exists in Arabic and English, and every new screen works right to left, by keyboard, with a screen reader, and in light and dark.
- [ ] All tests pass in GitHub Actions, and an independent review finds nothing that blocks it.
