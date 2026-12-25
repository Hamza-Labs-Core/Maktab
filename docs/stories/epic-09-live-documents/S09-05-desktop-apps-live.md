# S09-05 — Desktop apps: edit together

| Field | Plan |
|---|---|
| Epic | 9 · Live documents, history and agents |
| Status | Ready to build, not started |
| Needs first | S09-04 for the same app, S07-01 to S07-03, and S07-04 or S07-05 for that app |
| Spec and design | [Spec 04](../../spec/04-live-documents-history-and-agents.md) · [Design 09](../../system-design/09-document-history-and-agents-design.md), sections 2, 4 and 9 |

## User story

**EN** — As a desktop user, I want to share from my app and edit with people who use the browser.

**AR** — بصفتي مستخدمًا لتطبيق سطح المكتب، أريد أن أشارك من تطبيقي وأن أحرر مع من يستخدمون المتصفح.

## Where

- `crates/maktab-sdk/`
- The shared kit (`Maktab-Kit`): sign in, share, people, state
- Nosos, Jadawel, Shara2e7, Rosoom, Wathaeq: the adapter from S09-04 and the share button

New paths are proposals. Check the current code before starting.

## Steps

1. Sign in through the browser (S07-02). Nobody needs an account for files they don't share.
2. Share, invite, copy link, change rights, stop sharing (S06-07).
3. Open a shared document from a link with `maktab://open/…`. The link has no secret in it, and the app asks the server for the rights.
4. Write the merged result back to the local file safely.
5. Start with Jadawel and Wathaeq, as in S07-04, then the others.

## Tests to write first

- Desktop and browser edit the same document with one of them offline.
- The local file always opens in Word, Excel or PowerPoint after a crash at any step.
- A full disk or a file that is open elsewhere never loses a change.
- A document that isn't shared makes no network request at all.

## Done when

- [ ] Each app can share, edit together and stop sharing on Windows, macOS and Linux.
- [ ] Apps without an account work exactly as before.
- [ ] Every message exists in Arabic and English, and every new screen works right to left, by keyboard, with a screen reader, and in light and dark.
- [ ] All tests pass in GitHub Actions, and an independent review finds nothing that blocks it.
