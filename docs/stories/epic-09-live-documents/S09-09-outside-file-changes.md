# S09-09 — Files changed by other programs

| Field | Plan |
|---|---|
| Epic | 9 · Live documents, history and agents |
| Status | Ready to build, not started |
| Needs first | S09-05 for the app, S09-01 |
| Spec and design | [Spec 04](../../spec/04-live-documents-history-and-agents.md) · [Design 09](../../system-design/09-document-history-and-agents-design.md), section 9 |

## User story

**EN** — As someone whose tools rewrite my files, I want those changes merged without harming what others wrote.

**AR** — بصفتي شخصًا تعيد أدواته كتابة ملفاته، أريد دمج تلك التغييرات دون الإضرار بما كتبه الآخرون.

## Where

- `crates/maktab-sdk/src/outside/{watch,settle,merge}.rs`
- Each app's core: compare two parsed files

New paths are proposals. Check the current code before starting.

## Steps

1. Collect 100 real rewrites: Word, Excel, PowerPoint, LibreOffice and common scripts. Use made-up content only.
2. Wait until the file is quiet, and ignore the app's own saves.
3. Compare with the version the app last wrote, never with the live document.
4. Turn the difference into changes, and merge.
5. When unsure, keep both and ask.
6. Write back only when the file is quiet.

## Tests to write first

- A program rewrites the file every second for ten minutes while two people type: no text of theirs is lost, and the number of saved groups is small.
- Half a file, an empty file, a locked file, a wrong format: the document doesn't change.
- The app's own save never comes back as an edit.
- A rewrite that deletes most of the content is kept apart and asked about.
- Two programs answering each other are paused.
- Large ZIP-based files parse only the changed parts.

## Done when

- [ ] The merge rate over the 100 rewrites is written down, and every failure keeps both versions.
- [ ] No outside program can overwrite another person's work.
- [ ] Every message exists in Arabic and English, and every new screen works right to left, by keyboard, with a screen reader, and in light and dark.
- [ ] All tests pass in GitHub Actions, and an independent review finds nothing that blocks it.
