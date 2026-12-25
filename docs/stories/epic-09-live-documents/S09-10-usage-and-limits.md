# S09-10 — Usage counts and limits

| Field | Plan |
|---|---|
| Epic | 9 · Live documents, history and agents |
| Status | Ready to build, not started |
| Needs first | S09-01 |
| Spec and design | [Spec 04](../../spec/04-live-documents-history-and-agents.md) · [Design 09](../../system-design/09-document-history-and-agents-design.md), section 10 |

## User story

**EN** — As the owner of the service, I want to know what use costs, and stop runaway agents without hurting people.

**AR** — بصفتي مالك الخدمة، أريد أن أعرف تكلفة الاستخدام وأن أوقف الوكلاء الخارجين عن السيطرة دون الإضرار بالمستخدمين.

## Where

- `crates/maktab-server/src/usage/` and a migration
- `crates/maktab-server/src/middleware/limits.rs` and `rate_buckets`
- `crates/maktab-server/src/collab/room.rs`: two queues

New paths are proposals. Check the current code before starting.

## Steps

1. Count per account and day. Numbers only.
2. Rooms, connections, message rates and sizes (#69). This story owns that issue.
3. Separate queues for people and agents.
4. The limits from the design, as server settings.
5. Loop check, pause and resume.
6. A monthly cost report from the counts and the current prices.
7. Compare it with the real bills after one month and correct spec 04.

## Tests to write first

- A thousand agent changes at once: a person's letter still appears within the usual time.
- Two agents that answer each other are paused, and a person's edits continue.
- Slowing never loses an accepted change.
- Counts equal the number of real R2 calls in a test run.
- No content or name in the counts.

## Done when

- [ ] An agent on a loop can't cost more than its daily limit.
- [ ] The cost of one user can be read from the counts.
- [ ] Every message exists in Arabic and English, and every new screen works right to left, by keyboard, with a screen reader, and in light and dark.
- [ ] All tests pass in GitHub Actions, and an independent review finds nothing that blocks it.
