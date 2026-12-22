# S06-08 — Big files in Bareed as expiring links

| Field | Plan |
|---|---|
| Epic | 6 · Sharing and collaboration |
| Status | Planned · P1 |
| Dependencies | S06-01, S06-02, S04-02 (signing in from a desktop app), S04-05 (file scanning) |
| Design | [Sharing only](../../spec/03-sharing-only.md) |

## User story

**EN** — As someone writing an email, I want to send a file that is too big to attach, and know when its link stops working.

**AR** — بصفتي كاتب رسالة، أريد إرسال ملف أكبر من أن يُرفق، وأن أعرف متى يتوقف رابطه.

## Design

- Bareed offers this only when the person is signed in to Maktab. Nothing is uploaded before they agree for that file, and mail keeps working without an account.
- Uploads go in parts, continue after a lost connection, and reserve space first, so 10 GB can never be exceeded by several uploads at once.
- The message holds a normal link with the file name, size and last day. Expiry is decided on the server, starting when the upload completes.
- At 30 days the link stops working and the file is deleted. The sender can delete it earlier and get the space back.
- Downloads are always saved as files, never shown as a page on our domain. A file that fails the scan is never served.

## Tests and acceptance

- [ ] Files up to 2 GB work. Larger ones are refused before uploading, with the reason.
- [ ] Parallel uploads never pass 10 GB in total. Cancelled and failed uploads free their space.
- [ ] An upload continues after the network drops and after Bareed restarts.
- [ ] A link works until its last moment, then shows a plain "expired" page. The stored file is gone after cleanup.
- [ ] Deleting a file early ends its link at once.
- [ ] Every message exists in Arabic and English.
